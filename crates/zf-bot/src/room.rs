//! `RoomManager` / `RoomModerator`：站内多 Bot 协作群聊、飞书真实拉群双向桥接、
//! 全局入站汇聚去重、回声抑制、人与 Bot 对等 `@提及`、显式委托与 `max_bot_hops` 防循环调度器。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use uuid::Uuid;
use zf_contracts::bot::{
    ActionItemRecord, AutonomyDecision, BotConfig, CollaborationRoomRecord, RiskLevel,
    RoomBlackboard, RoomMemberRecord, RoomMentionRef, RoomMessageReaction, RoomMessageRecord,
};
use zf_contracts::prompts::{
    render_prompt_with_home, BotRoomContextVm, BotRoomMemberVm, BotRoomMessageVm, PromptTemplate,
};
use zf_contracts::zeroflow_channel::types::{InboundEvent, MentionTarget};
use zf_host::ZeroFlowZpfHost;
use zf_store::{ActionItemFilter, ChannelAccountRecord, Store};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::channel::ChannelEventEmitter;
use crate::executor::{
    has_saved_session, run_bot_turn_with_delta, BotDeltaCallback, BotTurnRequest,
};
use crate::memory::resolve_prompt_home;
use crate::policy::BotPolicyGuard;
use crate::registry::BotManager;

/// 跨主机协作群聊远程 Bot 调用器接口（由宿主层 `HostHub` 注入实现）。
#[async_trait::async_trait]
pub trait RemoteBotInvoker: Send + Sync {
    /// 调用指定远端主机上的 Bot 执行一轮群聊发言并返回回复正文；
    /// `display_message` 用于在远端 Bot 会话线程落库简洁可读的触发文本，避免暴露完整系统模板。
    async fn invoke_remote_bot(
        &self,
        host_id: &str,
        bot_id: &str,
        scope: &str,
        prompt: &str,
        display_message: Option<&str>,
    ) -> Result<String, String>;
}

/// 构造群聊 Bot 成员 ID：本机保持裸 `bot_id` 兼容旧数据，远端使用 `${host_id}::${bot_id}`。
pub fn format_room_bot_member_id(host_id: &str, bot_id: &str) -> String {
    let h = host_id.trim();
    let b = bot_id.trim();
    if h.is_empty() || h == "local" {
        b.to_string()
    } else {
        format!("{h}::{b}")
    }
}

/// 解析群聊 Bot 成员 ID 为 `(host_id, bot_id)`：
/// - 不含 `::` 的存量成员视为本机 `("local", member_id)`，保持 100% 向后兼容；
/// - 含 `::` 时按首个 `::` 拆分，若任一侧为空则显式报错，绝不静默回退 `"local"`。
pub fn parse_room_bot_member_id(member_id: &str) -> Result<(String, String), String> {
    let trimmed = member_id.trim();
    if trimmed.is_empty() {
        return Err("群聊 Bot 成员 ID 不能为空".into());
    }
    if let Some((host, bot)) = trimmed.split_once("::") {
        let h = host.trim();
        let b = bot.trim();
        if h.is_empty() || b.is_empty() {
            return Err(format!(
                "非法跨机 Bot 成员标识 `{trimmed}`：主机 ID 与 Bot ID 均不能为空"
            ));
        }
        // 严格校验远端主机 ID，拒绝含换行、Shell 元字符或前导 `-` 的畸形标识
        zf_contracts::bot::validate_target_host_id(h)
            .map_err(|e| format!("非法跨机 Bot 成员标识 `{trimmed}`：{e}"))?;
        Ok((h.to_string(), b.to_string()))
    } else {
        Ok(("local".to_string(), trimmed.to_string()))
    }
}

/// 判断群聊 Bot 成员 ID 是否指向非本机远端助手。
pub fn is_remote_bot_member_id(member_id: &str) -> bool {
    parse_room_bot_member_id(member_id).is_ok_and(|(h, _)| h != "local")
}

/// 为远端群成员构造内存虚拟 `BotConfig`，以便统一复用 `@提及`、显示名解析与跳数护栏逻辑。
fn make_remote_bot_stub(
    member_id: &str,
    host_id: &str,
    bot_id: &str,
    display_name: Option<&str>,
) -> BotConfig {
    let name = display_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("{bot_id}@{host_id}"));
    let mut cfg = BotConfig::new_blank("remote-stub", name);
    cfg.id = member_id.to_string();
    cfg
}

/// 群聊触发 Bot 的上下文模式与来源元数据。
struct RoomTriggerContext {
    target_bot_id: String,
    mode: &'static str,
    from_bot_name: Option<String>,
    trigger_sender_label: String,
    hop_depth: u32,
    text: String,
    reply_to_id: Option<String>,
}

/// 待执行的群聊 Bot 接力任务快照（供 `tokio::spawn` 异步执行）。
struct PendingRoomRelay {
    room: CollaborationRoomRecord,
    members: Vec<RoomMemberRecord>,
    bot_configs: HashMap<String, BotConfig>,
    contact_names: HashMap<String, String>,
    accounts: HashMap<String, ChannelAccountRecord>,
    queue: VecDeque<RoomTriggerContext>,
}

/// 站内主人成员固定 ID 与默认显示称呼。
pub const OWNER_MEMBER_ID: &str = "owner";
const OWNER_DISPLAY_NAME_UI: &str = "我";
const OWNER_DISPLAY_NAME_PROMPT: &str = "主人";

/// 创建协作群聊的输入载荷（同时支持站内多 Bot 群与真实拉飞书群）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateRoomInput {
    pub name: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub bot_ids: Vec<String>,
    /// 外部真实同事 ID（如飞书 `open_id` 列表）。
    #[serde(default)]
    pub member_ids: Vec<String>,
    #[serde(default)]
    pub primary_bot_id: Option<String>,
    #[serde(default)]
    pub linked_workspace_id: Option<String>,
    #[serde(default)]
    pub linked_flow_id: Option<String>,
    /// 若指定外部主账号 ID（如 `feishu-main`），则同步调用飞书建群 API 创建真实群聊。
    #[serde(default)]
    pub external_account_id: Option<String>,
    #[serde(default)]
    pub max_bot_hops: Option<u32>,
    /// 群聊头像（`mark:` / `seal:` / 图片地址）。
    #[serde(default)]
    pub avatar: Option<String>,
    /// 可选 Bot 成员显示名映射（主要用于远端主机 Bot 首次入群时保留友好名）。
    #[serde(default)]
    pub bot_display_names: HashMap<String, String>,
}

/// 群聊详情视图（含共享黑板、成员列表、近期消息与活跃行动项）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomDetailView {
    pub room: CollaborationRoomRecord,
    pub members: Vec<RoomMemberRecord>,
    pub recent_messages: Vec<RoomMessageRecord>,
    pub active_actions: Vec<ActionItemRecord>,
}

/// 在群内发言后的结果（含新增用户消息与被触发 Bot 的回复列表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomSendResult {
    pub posted: RoomMessageRecord,
    pub bot_replies: Vec<RoomMessageRecord>,
}

/// 显式 Bot → Bot 委托结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomDelegateResult {
    pub room_id: String,
    pub from_bot_id: String,
    pub target_bot_id: String,
    pub hop_depth: u32,
    pub reply_message: RoomMessageRecord,
}

/// 站内多 Bot 群聊与外部 IM 群双向桥接管理器。
pub struct RoomManager {
    store: Store,
    bots: Arc<BotManager>,
    zpf_host: Arc<ZeroFlowZpfHost>,
    /// 记录本宿主已发出到外部 IM 的消息 ID（用于回声抑制，杜绝多 Bot 互相触发）。
    outbound_msg_ids: RwLock<HashSet<String>>,
    /// 宿主事件广播回调（向桌面端推送 `zeroflow://room-messages-updated`）。
    event_emitter: RwLock<Option<ChannelEventEmitter>>,
    /// 跨主机 Bot 调用器（由桌面端 `HostHub` 注入，支撑远端 Bot 参与群聊发言）。
    remote_bot_invoker: RwLock<Option<Arc<dyn RemoteBotInvoker>>>,
}

impl RoomManager {
    pub fn new(store: Store, bots: Arc<BotManager>, zpf_host: Arc<ZeroFlowZpfHost>) -> Self {
        Self {
            store,
            bots,
            zpf_host,
            outbound_msg_ids: RwLock::new(HashSet::new()),
            event_emitter: RwLock::new(None),
            remote_bot_invoker: RwLock::new(None),
        }
    }

    /// 绑定事件广播器，在群消息落库后实时推送到桌面端 UI（驱动实时刷新与未读红泡）。
    pub async fn set_event_emitter(&self, emitter: ChannelEventEmitter) {
        *self.event_emitter.write().await = Some(emitter);
    }

    /// 注入跨主机 Bot 调用器，使群聊中的远端复合成员（`${host_id}::${bot_id}`）可通过 `HostHub` 透明路由。
    pub async fn set_remote_bot_invoker(&self, invoker: Arc<dyn RemoteBotInvoker>) {
        *self.remote_bot_invoker.write().await = Some(invoker);
    }

    async fn emit_room_updated(&self, room_id: &str, msg: Option<&RoomMessageRecord>) {
        let emitter_opt = self.event_emitter.read().await.clone();
        let Some(em) = emitter_opt else {
            return;
        };
        let payload = if let Some(m) = msg {
            let preview: String = m.content.trim().chars().take(80).collect();
            serde_json::json!({
                "room_id": room_id,
                "message_id": m.id,
                "sender_kind": m.sender_kind,
                "sender_id": m.sender_id,
                "mentions_owner": mention_refs_include_owner(&m.mentions),
                "mentions": m.mentions,
                "content_preview": preview,
                "created_at": m.created_at,
            })
        } else {
            serde_json::json!({ "room_id": room_id })
        };
        em("zeroflow://room-messages-updated", payload);
    }

    async fn emit_bot_messages_updated(&self, bot_id: &str, session_scope: &str) {
        let emitter_opt = self.event_emitter.read().await.clone();
        if let Some(em) = emitter_opt {
            em(
                "zeroflow://bot-messages-updated",
                serde_json::json!({
                    "bot_id": bot_id,
                    "session_scope": session_scope,
                }),
            );
        }
    }

    async fn emit_room_stream_delta(&self, payload: serde_json::Value) {
        let emitter_opt = self.event_emitter.read().await.clone();
        if let Some(em) = emitter_opt {
            em("zeroflow://room-stream-delta", payload);
        }
    }

    /// 幂等更新群消息上的 Bot 状态表情回复（`working` / `done` / `error`），并广播 `reaction_only` 刷新事件避免误计未读。
    async fn set_message_reaction(
        &self,
        room_id: &str,
        message_id: &str,
        bot_id: &str,
        bot_name: &str,
        emoji: &str,
        status: &str,
    ) {
        let reaction = RoomMessageReaction {
            emoji: emoji.to_string(),
            actor_kind: "bot".to_string(),
            actor_id: bot_id.to_string(),
            actor_name: bot_name.to_string(),
            status: status.to_string(),
            created_at: Utc::now().to_rfc3339(),
        };
        if let Ok(Some(_updated)) = self
            .store
            .upsert_room_message_reaction(room_id, message_id, &reaction)
        {
            let emitter_opt = self.event_emitter.read().await.clone();
            if let Some(em) = emitter_opt {
                em(
                    "zeroflow://room-messages-updated",
                    serde_json::json!({
                        "room_id": room_id,
                        "message_id": message_id,
                        "reaction_only": true,
                    }),
                );
            }
        }
    }

    pub async fn record_outbound_message(&self, msg_id: &str) {
        let trimmed = msg_id.trim();
        if trimmed.is_empty() {
            return;
        }
        let mut guard = self.outbound_msg_ids.write().await;
        if guard.len() > 8192 {
            guard.clear();
        }
        guard.insert(trimmed.to_string());
    }

    pub async fn is_known_outbound_message(&self, msg_id: &str) -> bool {
        let trimmed = msg_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.outbound_msg_ids.read().await.contains(trimmed)
    }

    /// 加载群成员、Bot 配置与外部联系人显示名映射（确保旧群聊兜底包含 `human:owner`）。
    fn load_room_directory(
        &self,
        room_id: &str,
        fallback_joined_at: &str,
    ) -> (
        Vec<RoomMemberRecord>,
        HashMap<String, BotConfig>,
        HashMap<String, String>,
        HashMap<String, ChannelAccountRecord>,
    ) {
        let mut members = self.store.list_room_members(room_id).unwrap_or_default();
        let contacts_list = self.store.list_channel_contacts(None, 200).unwrap_or_default();
        let mut contact_names: HashMap<String, String> = HashMap::new();
        for c in contacts_list {
            let disp = c.display_name.trim();
            if !disp.is_empty() {
                contact_names
                    .entry(c.external_user_id)
                    .or_insert_with(|| disp.to_string());
            }
        }
        let accounts: HashMap<String, ChannelAccountRecord> = self
            .store
            .list_channel_accounts()
            .unwrap_or_default()
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect();

        let mut bot_configs: HashMap<String, BotConfig> = HashMap::new();
        let has_owner = members
            .iter()
            .any(|m| m.member_kind == "human" && m.member_id == OWNER_MEMBER_ID);
        if !has_owner {
            members.insert(
                0,
                RoomMemberRecord {
                    room_id: room_id.to_string(),
                    member_kind: "human".into(),
                    member_id: OWNER_MEMBER_ID.into(),
                    display_name: Some(OWNER_DISPLAY_NAME_UI.into()),
                    external_id: None,
                    bound_account_id: None,
                    joined_at: fallback_joined_at.to_string(),
                },
            );
        }

        for m in &mut members {
            if m.member_kind == "bot" {
                match parse_room_bot_member_id(&m.member_id) {
                    Ok((host_id, bot_id)) if host_id != "local" => {
                        let stub = make_remote_bot_stub(
                            &m.member_id,
                            &host_id,
                            &bot_id,
                            m.display_name.as_deref(),
                        );
                        m.display_name = Some(stub.name.clone());
                        bot_configs.insert(m.member_id.clone(), stub);
                    }
                    Ok((_, bot_id)) => {
                        if let Ok(cfg) = self.bots.get_bot_config(&bot_id) {
                            m.display_name = Some(cfg.name.clone());
                            bot_configs.insert(m.member_id.clone(), cfg);
                        } else if m.display_name.is_none() {
                            m.display_name = Some(m.member_id.clone());
                        }
                    }
                    Err(_) => {
                        if m.display_name.is_none() {
                            m.display_name = Some(m.member_id.clone());
                        }
                    }
                }
            } else if m.member_id == OWNER_MEMBER_ID {
                m.display_name = Some(OWNER_DISPLAY_NAME_UI.into());
            } else if let Some(name) = contact_names
                .get(&m.member_id)
                .or_else(|| m.external_id.as_ref().and_then(|eid| contact_names.get(eid)))
            {
                m.display_name = Some(name.clone());
            } else if m.display_name.is_none() {
                m.display_name = Some(m.member_id.clone());
            }
        }

        (members, bot_configs, contact_names, accounts)
    }

    /// 创建协作群聊；默认将站内人类 `owner` 一并加入成员列表，实现人与 Bot 对等。
    /// 当传入 `external_account_id` 时同步拉起真实飞书群并邀请其他成员机器人。
    pub async fn create_room(&self, input: CreateRoomInput) -> Result<RoomDetailView, String> {
        if input.name.trim().is_empty() {
            return Err("群聊名称不能为空".into());
        }
        let now = Utc::now().to_rfc3339();
        let room_id = format!("room-{}", &Uuid::new_v4().simple().to_string()[..10]);
        let primary_bot_id = input
            .primary_bot_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| input.bot_ids.first().cloned());

        let mut linked_flow_ids = Vec::new();
        if let Some(fid) = input.linked_flow_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            linked_flow_ids.push(fid.to_string());
        }

        let mut external_channel_kind: Option<String> = None;
        let mut external_account_id: Option<String> = None;
        let mut external_chat_id: Option<String> = None;
        let mut partial_warning: Option<String> = None;

        let accounts = self.store.list_channel_accounts().unwrap_or_default();
        let acc_map: HashMap<String, ChannelAccountRecord> =
            accounts.into_iter().map(|a| (a.id.clone(), a)).collect();

        let mut member_records: Vec<RoomMemberRecord> = vec![RoomMemberRecord {
            room_id: room_id.clone(),
            member_kind: "human".into(),
            member_id: OWNER_MEMBER_ID.into(),
            display_name: Some(OWNER_DISPLAY_NAME_UI.into()),
            external_id: None,
            bound_account_id: None,
            joined_at: now.clone(),
        }];
        let mut other_bot_app_ids: Vec<String> = Vec::new();
        let mut bot_display_names: Vec<String> = Vec::new();

        for bid in &input.bot_ids {
            let b_trim = bid.trim();
            if b_trim.is_empty() {
                continue;
            }
            let (host_id, raw_bot_id) = parse_room_bot_member_id(b_trim)?;
            if host_id != "local" {
                let member_key = format_room_bot_member_id(&host_id, &raw_bot_id);
                let disp = input
                    .bot_display_names
                    .get(b_trim)
                    .or_else(|| input.bot_display_names.get(&member_key))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("{raw_bot_id}@{host_id}"));
                bot_display_names.push(disp.clone());
                member_records.push(RoomMemberRecord {
                    room_id: room_id.clone(),
                    member_kind: "bot".into(),
                    member_id: member_key,
                    display_name: Some(disp),
                    external_id: None,
                    bound_account_id: None,
                    joined_at: now.clone(),
                });
                continue;
            }
            let cfg = self.bots.get_bot_config(&raw_bot_id)?;
            let bound_acc = cfg
                .channel_bindings
                .iter()
                .find(|cb| cb.is_primary)
                .or_else(|| cfg.channel_bindings.first())
                .map(|cb| cb.account_id.clone());
            let ext_id = bound_acc
                .as_ref()
                .and_then(|aid| acc_map.get(aid))
                .and_then(|a| a.bot_external_id.clone());

            if let Some(ref primary_acc_id) = input.external_account_id {
                if bound_acc.as_deref() != Some(primary_acc_id.as_str()) {
                    if let Some(aid) = bound_acc.as_ref() {
                        if let Some(a) = acc_map.get(aid) {
                            if !a.app_id.trim().is_empty() {
                                other_bot_app_ids.push(a.app_id.clone());
                            }
                        }
                    }
                }
            }

            bot_display_names.push(cfg.name.clone());
            member_records.push(RoomMemberRecord {
                room_id: room_id.clone(),
                member_kind: "bot".into(),
                member_id: cfg.id,
                display_name: Some(cfg.name),
                external_id: ext_id,
                bound_account_id: bound_acc,
                joined_at: now.clone(),
            });
        }

        for uid in &input.member_ids {
            let u_trim = uid.trim();
            if u_trim.is_empty() || u_trim == OWNER_MEMBER_ID {
                continue;
            }
            member_records.push(RoomMemberRecord {
                room_id: room_id.clone(),
                member_kind: "human".into(),
                member_id: u_trim.to_string(),
                display_name: None,
                external_id: Some(u_trim.to_string()),
                bound_account_id: None,
                joined_at: now.clone(),
            });
        }

        if let Some(ext_acc_id) = input
            .external_account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let acc = acc_map
                .get(ext_acc_id)
                .ok_or_else(|| format!("未找到外部通道账号 `{ext_acc_id}`"))?;

            if let Some(pbid) = primary_bot_id.as_deref() {
                if let Ok(cfg) = self.bots.get_bot_config(pbid) {
                    let check = BotPolicyGuard::evaluate_and_audit(
                        &self.store,
                        &cfg,
                        "create_external_group",
                        Some(RiskLevel::L2),
                        input.linked_workspace_id.as_deref(),
                        input.linked_flow_id.as_deref(),
                        Some(&room_id),
                        &format!(
                            "建群 `{}`，成员 {} 人，其他机器人 {} 个",
                            input.name,
                            input.member_ids.len(),
                            other_bot_app_ids.len()
                        ),
                    )?;
                    if check.decision == AutonomyDecision::Deny {
                        return Err(check.reason);
                    }
                }
            }

            let adapter = self
                .zpf_host
                .channel_adapter(&acc.kind)
                .map_err(|e| e.to_string())?;
            let desc = if input.goal.trim().is_empty() {
                None
            } else {
                Some(input.goal.trim().to_string())
            };
            match adapter
                .create_group(
                    acc.id.clone(),
                    input.name.trim().to_string(),
                    input.member_ids.clone(),
                    other_bot_app_ids.clone(),
                    desc,
                    InvokeOpts::default(),
                )
                .await
            {
                Ok(WitResult::Ok(chat_id)) => {
                    external_channel_kind = Some(acc.kind.clone());
                    external_account_id = Some(acc.id.clone());
                    external_chat_id = Some(chat_id.clone());

                    let opening = format!(
                        "【ZeroFlow 协作群已创建】\n主题：{}\n目标：{}\n关联工作流：{}\n成员助手：{}",
                        input.name.trim(),
                        if input.goal.trim().is_empty() { "（未指定）" } else { input.goal.trim() },
                        if linked_flow_ids.is_empty() { "（未绑定）".to_string() } else { linked_flow_ids.join(", ") },
                        bot_display_names.join("、"),
                    );
                    if let Ok(WitResult::Ok(mid)) = adapter
                        .send_message(
                            acc.id.clone(),
                            chat_id,
                            serde_json::json!({ "text": opening }).to_string(),
                            InvokeOpts::default(),
                        )
                        .await
                    {
                        self.record_outbound_message(&mid).await;
                    }
                }
                Ok(WitResult::Err(err)) => {
                    partial_warning = Some(format!("本地协作群已创建，但外部建群失败：{err}"));
                }
                Err(e) => {
                    partial_warning = Some(format!("本地协作群已创建，但调用外部建群异常：{e}"));
                }
            }
        }

        let room = CollaborationRoomRecord {
            id: room_id.clone(),
            name: input.name.trim().to_string(),
            topic: input.topic.trim().to_string(),
            blackboard: RoomBlackboard {
                goal: input.goal.trim().to_string(),
                linked_workspace_id: input.linked_workspace_id,
                linked_flow_ids,
                notes: Vec::new(),
            },
            primary_bot_id,
            external_channel_kind,
            external_account_id,
            external_chat_id,
            max_bot_hops: input.max_bot_hops.unwrap_or(3).max(1),
            archived: false,
            created_at: now.clone(),
            avatar: input
                .avatar
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        };
        self.store
            .upsert_room(&room)
            .map_err(|e| format!("保存协作群聊失败: {e}"))?;
        for m in &member_records {
            let _ = self.store.upsert_room_member(m);
        }

        let sys_text = if let Some(w) = partial_warning {
            format!("群聊「{}」已建立。提示：{w}", room.name)
        } else {
            format!("群聊「{}」已建立。", room.name)
        };
        let sys_msg = RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room_id.clone(),
            sender_kind: "system".into(),
            sender_id: "system".into(),
            external_message_id: None,
            reply_to_id: None,
            hop_depth: 0,
            content: sys_text,
            mentions: Vec::new(),
            reactions: Vec::new(),
            card_state_json: None,
            created_at: now,
        };
        let _ = self.store.insert_room_message(&sys_msg);
        self.emit_room_updated(&room_id, Some(&sys_msg)).await;

        self.get_room_detail(&room_id)
    }

    pub fn list_rooms(&self, include_archived: bool) -> Result<Vec<CollaborationRoomRecord>, String> {
        self.store
            .list_rooms(include_archived)
            .map_err(|e| format!("查询协作群聊列表失败: {e}"))
    }

    pub fn get_room_detail(&self, room_id: &str) -> Result<RoomDetailView, String> {
        let room = self
            .store
            .get_room(room_id)
            .map_err(|e| format!("查询群聊失败: {e}"))?
            .ok_or_else(|| format!("群聊 `{room_id}` 不存在"))?;
        let (members, _, _, _) = self.load_room_directory(room_id, &room.created_at);
        let recent_messages = self.store.list_room_messages(room_id, 50).unwrap_or_default();
        let active_actions = self
            .store
            .list_action_items(&ActionItemFilter {
                room_id: Some(room_id.to_string()),
                active_only: true,
                ..Default::default()
            })
            .unwrap_or_default();
        Ok(RoomDetailView {
            room,
            members,
            recent_messages,
            active_actions,
        })
    }

    pub fn list_messages(&self, room_id: &str, limit: usize) -> Result<Vec<RoomMessageRecord>, String> {
        self.store
            .list_room_messages(room_id, limit.clamp(1, 200))
            .map_err(|e| format!("查询群消息失败: {e}"))
    }

    /// 更新协作群聊共享黑板（目标、关联工作流 ID 与共识笔记）。
    pub fn update_blackboard(
        &self,
        room_id: &str,
        blackboard: RoomBlackboard,
    ) -> Result<RoomDetailView, String> {
        let exists = self
            .store
            .get_room(room_id)
            .map_err(|e| format!("查询群聊失败: {e}"))?
            .is_some();
        if !exists {
            return Err(format!("群聊 `{room_id}` 不存在"));
        }
        self.store
            .update_room_blackboard(room_id, blackboard)
            .map_err(|e| format!("更新群共享黑板失败: {e}"))?;
        self.get_room_detail(room_id)
    }

    /// 更新群聊头像。空字符串视为恢复默认（按群 ID 稳定取一枚群印）。
    pub fn set_avatar(
        &self,
        room_id: &str,
        avatar: Option<String>,
    ) -> Result<RoomDetailView, String> {
        let mut room = self
            .store
            .get_room(room_id)
            .map_err(|e| format!("查询群聊失败: {e}"))?
            .ok_or_else(|| format!("群聊 `{room_id}` 不存在"))?;
        room.avatar = avatar
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.store
            .upsert_room(&room)
            .map_err(|e| format!("更新群聊头像失败: {e}"))?;
        self.get_room_detail(room_id)
    }

    pub async fn invite_members(
        &self,
        room_id: &str,
        bot_ids: &[String],
        member_ids: &[String],
        bot_display_names: Option<&HashMap<String, String>>,
    ) -> Result<RoomDetailView, String> {
        let room = self
            .store
            .get_room(room_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("群聊 `{room_id}` 不存在"))?;
        let now = Utc::now().to_rfc3339();
        let accounts = self.store.list_channel_accounts().unwrap_or_default();
        let acc_map: HashMap<String, ChannelAccountRecord> =
            accounts.into_iter().map(|a| (a.id.clone(), a)).collect();

        let mut add_bot_app_ids = Vec::new();
        for bid in bot_ids {
            let b_trim = bid.trim();
            if b_trim.is_empty() {
                continue;
            }
            let (host_id, raw_bot_id) = parse_room_bot_member_id(b_trim)?;
            if host_id != "local" {
                let member_key = format_room_bot_member_id(&host_id, &raw_bot_id);
                let disp = bot_display_names
                    .and_then(|map| map.get(b_trim).or_else(|| map.get(&member_key)))
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("{raw_bot_id}@{host_id}"));
                self.store
                    .upsert_room_member(&RoomMemberRecord {
                        room_id: room_id.to_string(),
                        member_kind: "bot".into(),
                        member_id: member_key,
                        display_name: Some(disp),
                        external_id: None,
                        bound_account_id: None,
                        joined_at: now.clone(),
                    })
                    .map_err(|e| e.to_string())?;
                continue;
            }
            let cfg = self.bots.get_bot_config(&raw_bot_id)?;
            let bound_acc = cfg
                .channel_bindings
                .iter()
                .find(|cb| cb.is_primary)
                .or_else(|| cfg.channel_bindings.first())
                .map(|cb| cb.account_id.clone());
            let ext_id = bound_acc
                .as_ref()
                .and_then(|aid| acc_map.get(aid))
                .and_then(|a| a.bot_external_id.clone());
            if let Some(aid) = bound_acc.as_ref() {
                if let Some(a) = acc_map.get(aid) {
                    if !a.app_id.trim().is_empty() {
                        add_bot_app_ids.push(a.app_id.clone());
                    }
                }
            }
            self.store
                .upsert_room_member(&RoomMemberRecord {
                    room_id: room_id.to_string(),
                    member_kind: "bot".into(),
                    member_id: cfg.id,
                    display_name: Some(cfg.name),
                    external_id: ext_id,
                    bound_account_id: bound_acc,
                    joined_at: now.clone(),
                })
                .map_err(|e| e.to_string())?;
        }
        for uid in member_ids {
            let u_trim = uid.trim();
            if u_trim.is_empty() {
                continue;
            }
            self.store
                .upsert_room_member(&RoomMemberRecord {
                    room_id: room_id.to_string(),
                    member_kind: "human".into(),
                    member_id: u_trim.to_string(),
                    display_name: None,
                    external_id: Some(u_trim.to_string()),
                    bound_account_id: None,
                    joined_at: now.clone(),
                })
                .map_err(|e| e.to_string())?;
        }

        if let (Some(kind), Some(acc_id), Some(chat_id)) = (
            room.external_channel_kind.as_deref(),
            room.external_account_id.as_deref(),
            room.external_chat_id.as_deref(),
        ) {
            if let Ok(adapter) = self.zpf_host.channel_adapter(kind) {
                let _ = adapter
                    .manage_group_members(
                        acc_id.to_string(),
                        chat_id.to_string(),
                        member_ids.to_vec(),
                        add_bot_app_ids,
                        Vec::new(),
                        InvokeOpts::default(),
                    )
                    .await;
            }
        }
        self.get_room_detail(room_id)
    }

    pub async fn kick_members(
        &self,
        room_id: &str,
        bot_ids: &[String],
        member_ids: &[String],
    ) -> Result<RoomDetailView, String> {
        let room = self
            .store
            .get_room(room_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("群聊 `{room_id}` 不存在"))?;
        for bid in bot_ids {
            let _ = self.store.remove_room_member(room_id, "bot", bid.trim());
        }
        for uid in member_ids {
            let _ = self.store.remove_room_member(room_id, "human", uid.trim());
        }
        if let (Some(kind), Some(acc_id), Some(chat_id)) = (
            room.external_channel_kind.as_deref(),
            room.external_account_id.as_deref(),
            room.external_chat_id.as_deref(),
        ) {
            if !member_ids.is_empty() {
                if let Ok(adapter) = self.zpf_host.channel_adapter(kind) {
                    let _ = adapter
                        .manage_group_members(
                            acc_id.to_string(),
                            chat_id.to_string(),
                            Vec::new(),
                            Vec::new(),
                            member_ids.to_vec(),
                            InvokeOpts::default(),
                        )
                        .await;
                }
            }
        }
        self.get_room_detail(room_id)
    }

    pub fn bind_external_chat(
        &self,
        room_id: &str,
        account_id: &str,
        external_chat_id: &str,
    ) -> Result<RoomDetailView, String> {
        let acc = self
            .store
            .get_channel_account(account_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("通道账号 `{account_id}` 不存在"))?;
        self.store
            .bind_room_external_chat(room_id, &acc.kind, &acc.id, external_chat_id)
            .map_err(|e| e.to_string())?;
        self.get_room_detail(room_id)
    }

    pub async fn archive_room(
        &self,
        room_id: &str,
        archive_external: bool,
    ) -> Result<CollaborationRoomRecord, String> {
        let room = self
            .store
            .set_room_archived(room_id, true)
            .map_err(|e| e.to_string())?;
        if archive_external {
            if let (Some(kind), Some(acc_id), Some(chat_id)) = (
                room.external_channel_kind.as_deref(),
                room.external_account_id.as_deref(),
                room.external_chat_id.as_deref(),
            ) {
                if let Ok(adapter) = self.zpf_host.channel_adapter(kind) {
                    let _ = adapter
                        .archive_group(acc_id.to_string(), chat_id.to_string(), InvokeOpts::default())
                        .await;
                }
            }
        }
        Ok(room)
    }

    /// 在群内发送消息（人与 Bot 角色对等，默认同步等待全部 Bot 接力完成，供 CLI 与单元测试复用）。
    pub async fn send_message(
        &self,
        room_id: &str,
        sender_kind: &str,
        sender_id: &str,
        text: &str,
        hop_depth: u32,
        external_message_id: Option<String>,
        trigger_bots: bool,
    ) -> Result<RoomSendResult, String> {
        let (posted, pending_relay) = self
            .prepare_and_post_message(
                room_id,
                sender_kind,
                sender_id,
                text,
                hop_depth,
                external_message_id,
                trigger_bots,
            )
            .await?;
        let bot_replies = if let Some(relay) = pending_relay {
            let mut queue = relay.queue;
            self.run_bot_relay_queue(
                &relay.room,
                &relay.members,
                &relay.bot_configs,
                &relay.contact_names,
                &relay.accounts,
                &mut queue,
            )
            .await
        } else {
            Vec::new()
        };
        Ok(RoomSendResult {
            posted,
            bot_replies,
        })
    }

    /// 桌面端友好入口：支持 `async_bots = true` 时立即落库用户消息并贴上 `👀` reaction 返回，
    /// 后台异步运行 Bot 流式输出与接力队列。
    #[allow(clippy::too_many_arguments)]
    pub async fn send_message_async(
        self: &Arc<Self>,
        room_id: &str,
        sender_kind: &str,
        sender_id: &str,
        text: &str,
        hop_depth: u32,
        external_message_id: Option<String>,
        trigger_bots: bool,
        async_bots: bool,
    ) -> Result<RoomSendResult, String> {
        let (posted, pending_relay) = self
            .prepare_and_post_message(
                room_id,
                sender_kind,
                sender_id,
                text,
                hop_depth,
                external_message_id,
                trigger_bots,
            )
            .await?;
        let Some(relay) = pending_relay else {
            return Ok(RoomSendResult {
                posted,
                bot_replies: Vec::new(),
            });
        };
        if async_bots {
            let mgr = Arc::clone(self);
            tokio::spawn(async move {
                let mut queue = relay.queue;
                let _ = mgr
                    .run_bot_relay_queue(
                        &relay.room,
                        &relay.members,
                        &relay.bot_configs,
                        &relay.contact_names,
                        &relay.accounts,
                        &mut queue,
                    )
                    .await;
            });
            return Ok(RoomSendResult {
                posted,
                bot_replies: Vec::new(),
            });
        }
        let mut queue = relay.queue;
        let bot_replies = self
            .run_bot_relay_queue(
                &relay.room,
                &relay.members,
                &relay.bot_configs,
                &relay.contact_names,
                &relay.accounts,
                &mut queue,
            )
            .await;
        Ok(RoomSendResult {
            posted,
            bot_replies,
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_and_post_message(
        &self,
        room_id: &str,
        sender_kind: &str,
        sender_id: &str,
        text: &str,
        hop_depth: u32,
        external_message_id: Option<String>,
        trigger_bots: bool,
    ) -> Result<(RoomMessageRecord, Option<PendingRoomRelay>), String> {
        let room = self
            .store
            .get_room(room_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("群聊 `{room_id}` 不存在"))?;
        if room.archived {
            return Err(format!("群聊 `{room_id}` 已归档，不能继续发言"));
        }

        let (members, bot_configs, contact_names, accounts) =
            self.load_room_directory(room_id, &room.created_at);
        let mentions = resolve_room_mentions(&members, &bot_configs, &contact_names, &[], text);

        let mut posted = RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room_id.to_string(),
            sender_kind: sender_kind.to_string(),
            sender_id: sender_id.to_string(),
            external_message_id: external_message_id.clone(),
            reply_to_id: None,
            hop_depth,
            content: text.to_string(),
            mentions,
            reactions: Vec::new(),
            card_state_json: None,
            created_at: Utc::now().to_rfc3339(),
        };

        // 如果是 Bot 发言且桥接了外部飞书群，则优先用该 Bot 绑定的专属飞书账号发送（并替换为显示名称）
        if sender_kind == "bot" && external_message_id.is_none() {
            let outbound_text =
                replace_internal_mentions_with_names(text, &members, &bot_configs, &contact_names);
            if let Some(ext_mid) = self
                .mirror_bot_message_to_external(&room, sender_id, &outbound_text)
                .await
            {
                posted.external_message_id = Some(ext_mid);
            }
        }
        self.store
            .insert_room_message(&posted)
            .map_err(|e| format!("写入群消息失败: {e}"))?;
        self.emit_room_updated(room_id, Some(&posted)).await;

        if !(trigger_bots && matches!(sender_kind, "human" | "bot")) {
            return Ok((posted, None));
        }

        let mut queue: VecDeque<RoomTriggerContext> = VecDeque::new();

        if sender_kind == "human" {
            let sender_label = if sender_id == OWNER_MEMBER_ID {
                OWNER_DISPLAY_NAME_PROMPT.to_string()
            } else {
                contact_names
                    .get(sender_id)
                    .cloned()
                    .unwrap_or_else(|| sender_id.to_string())
            };
            let targets = select_target_bots(
                &room,
                &members,
                &bot_configs,
                &accounts,
                &[],
                text,
                false,
            );
            // 仅对本条消息内去重，允许后续轮次 Bot 之间相互 @ 接力
            let mut dedup: HashSet<String> = HashSet::new();
            for tid in targets {
                if dedup.insert(tid.clone()) {
                    queue.push_back(RoomTriggerContext {
                        target_bot_id: tid,
                        mode: "message",
                        from_bot_name: None,
                        trigger_sender_label: sender_label.clone(),
                        hop_depth,
                        text: text.to_string(),
                        reply_to_id: Some(posted.id.clone()),
                    });
                }
            }
        } else {
            // Bot 主动发言：严禁走主 Bot 兜底，仅对显式 @ 到的其他 Bot 在护栏内发起接力
            let explicit_targets =
                select_explicit_bot_mentions(&members, &bot_configs, &accounts, &[], text);
            self.enqueue_bot_relay_targets(
                &room,
                sender_id,
                &explicit_targets,
                &bot_configs,
                hop_depth,
                text,
                Some(posted.id.clone()),
                &mut queue,
            )
            .await;
        }

        if queue.is_empty() {
            return Ok((posted, None));
        }

        // 在启动任何异步推理之前，立即为首批命中的全部目标 Bot 贴上 👀（working）反应，反馈已开始处理
        for task in &queue {
            let bot_name = bot_configs
                .get(&task.target_bot_id)
                .map(|c| c.name.as_str())
                .unwrap_or(task.target_bot_id.as_str());
            let rx = RoomMessageReaction {
                emoji: "👀".to_string(),
                actor_kind: "bot".to_string(),
                actor_id: task.target_bot_id.clone(),
                actor_name: bot_name.to_string(),
                status: "working".to_string(),
                created_at: Utc::now().to_rfc3339(),
            };
            posted.reactions.push(rx);
            self.set_message_reaction(
                room_id,
                &posted.id,
                &task.target_bot_id,
                bot_name,
                "👀",
                "working",
            )
            .await;
        }

        Ok((
            posted,
            Some(PendingRoomRelay {
                room,
                members,
                bot_configs,
                contact_names,
                accounts,
                queue,
            }),
        ))
    }

    /// 显式 Bot → Bot 委托接力（强制校验 `allow_delegate_out/in` 与 `max_bot_hops` 硬上限）。
    pub async fn delegate_bot(
        &self,
        room_id: &str,
        from_bot_id: &str,
        target_bot_id: &str,
        brief: &str,
        current_hop_depth: u32,
    ) -> Result<RoomDelegateResult, String> {
        let room = self
            .store
            .get_room(room_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("群聊 `{room_id}` 不存在"))?;
        let (members, bot_configs, contact_names, _) =
            self.load_room_directory(room_id, &room.created_at);
        let resolve_cfg = |id: &str| -> Result<BotConfig, String> {
            if let Some(existing) = bot_configs.get(id) {
                return Ok(existing.clone());
            }
            let (host_id, raw_bot_id) = parse_room_bot_member_id(id)?;
            if host_id == "local" {
                self.bots.get_bot_config(&raw_bot_id)
            } else {
                Ok(make_remote_bot_stub(id, &host_id, &raw_bot_id, None))
            }
        };
        let from_cfg = resolve_cfg(from_bot_id)?;
        let target_cfg = resolve_cfg(target_bot_id)?;

        if !from_cfg.group_policy.allow_delegate_out {
            return Err(format!("Bot `{}` 的 group_policy.allow_delegate_out 已关闭", from_cfg.name));
        }
        if !target_cfg.group_policy.allow_delegate_in {
            return Err(format!("Bot `{}` 的 group_policy.allow_delegate_in 已关闭", target_cfg.name));
        }

        let next_hop = current_hop_depth + 1;
        let max_allowed = room.max_bot_hops.min(target_cfg.group_policy.max_bot_hops);
        if next_hop > max_allowed {
            let notice = format!(
                "@{} 已触发防循环保护：「{}」→「{}」委托深度（{next_hop}）超出上限（{max_allowed}），已收敛交回你处理。",
                OWNER_DISPLAY_NAME_PROMPT, from_cfg.name, target_cfg.name
            );
            self.post_moderator_notice(&room, notice.clone(), next_hop)
                .await;
            return Err(notice);
        }

        let reply_message = self
            .invoke_bot_in_room(
                &room,
                &members,
                &bot_configs,
                &contact_names,
                target_bot_id,
                "delegate",
                Some(from_cfg.name.as_str()),
                Some(from_cfg.name.as_str()),
                brief,
                next_hop,
                None,
            )
            .await?;

        Ok(RoomDelegateResult {
            room_id: room_id.to_string(),
            from_bot_id: from_bot_id.to_string(),
            target_bot_id: target_bot_id.to_string(),
            hop_depth: next_hop,
            reply_message,
        })
    }

    /// 供 `ChannelGateway` 调用：将已去重的外部群聊入站事件统一接入 `CollaborationRoom`。
    pub async fn handle_external_inbound_event(
        &self,
        room: &CollaborationRoomRecord,
        ev: &InboundEvent,
    ) -> Result<(), String> {
        if let Some(mid) = ev.message_id.as_deref() {
            if self.is_known_outbound_message(mid).await {
                return Ok(());
            }
        }
        if ev.sender_is_bot {
            return Ok(());
        }

        let (members, bot_configs, contact_names, accounts) =
            self.load_room_directory(&room.id, &room.created_at);
        let mentions =
            resolve_room_mentions(&members, &bot_configs, &contact_names, &ev.mentions, &ev.text);

        let posted = RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room.id.clone(),
            sender_kind: "human".into(),
            sender_id: ev
                .sender_name
                .clone()
                .unwrap_or_else(|| ev.sender_id.clone()),
            external_message_id: ev.message_id.clone(),
            reply_to_id: ev.reply_to_message_id.clone(),
            hop_depth: 0,
            content: ev.text.clone(),
            mentions,
            reactions: Vec::new(),
            card_state_json: None,
            created_at: Utc::now().to_rfc3339(),
        };
        self.store
            .insert_room_message(&posted)
            .map_err(|e| e.to_string())?;
        self.emit_room_updated(&room.id, Some(&posted)).await;

        let targets =
            select_target_bots(room, &members, &bot_configs, &accounts, &ev.mentions, &ev.text, true);
        let sender_label = ev
            .sender_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| ev.sender_id.clone());
        let mut dedup: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<RoomTriggerContext> = VecDeque::new();
        for bot_id in targets {
            if dedup.insert(bot_id.clone()) {
                let bot_name = bot_configs
                    .get(&bot_id)
                    .map(|c| c.name.as_str())
                    .unwrap_or(bot_id.as_str());
                self.set_message_reaction(&room.id, &posted.id, &bot_id, bot_name, "👀", "working")
                    .await;
                queue.push_back(RoomTriggerContext {
                    target_bot_id: bot_id,
                    mode: "message",
                    from_bot_name: None,
                    trigger_sender_label: sender_label.clone(),
                    hop_depth: 0,
                    text: ev.text.clone(),
                    reply_to_id: Some(posted.id.clone()),
                });
            }
        }
        let _ = self
            .run_bot_relay_queue(room, &members, &bot_configs, &contact_names, &accounts, &mut queue)
            .await;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_bot_relay_queue(
        &self,
        room: &CollaborationRoomRecord,
        members: &[RoomMemberRecord],
        bot_configs: &HashMap<String, BotConfig>,
        contact_names: &HashMap<String, String>,
        accounts: &HashMap<String, ChannelAccountRecord>,
        queue: &mut VecDeque<RoomTriggerContext>,
    ) -> Vec<RoomMessageRecord> {
        let mut replies = Vec::new();
        // 整条接力链总步数护栏（避免多 Bot 互相扇出失控），同时允许正常 A -> B -> A 接力
        let max_total_steps = (room.max_bot_hops.max(1) as usize).saturating_mul(4).max(8);
        let mut steps = 0usize;
        while let Some(task) = queue.pop_front() {
            if steps >= max_total_steps {
                let notice = format!(
                    "@{} 已触发防循环保护：本轮接力总步数已达上限（{max_total_steps}），已收敛交回你处理。",
                    OWNER_DISPLAY_NAME_PROMPT
                );
                self.post_moderator_notice(room, notice, task.hop_depth).await;
                break;
            }
            steps += 1;
            let Ok(reply_msg) = self
                .invoke_bot_in_room(
                    room,
                    members,
                    bot_configs,
                    contact_names,
                    &task.target_bot_id,
                    task.mode,
                    task.from_bot_name.as_deref(),
                    Some(task.trigger_sender_label.as_str()),
                    &task.text,
                    task.hop_depth,
                    task.reply_to_id,
                )
                .await
            else {
                continue;
            };
            let explicit_next = select_explicit_bot_mentions(
                members,
                bot_configs,
                accounts,
                &[],
                &reply_msg.content,
            );
            if !explicit_next.is_empty() {
                self.enqueue_bot_relay_targets(
                    room,
                    &task.target_bot_id,
                    &explicit_next,
                    bot_configs,
                    task.hop_depth,
                    &reply_msg.content,
                    Some(reply_msg.id.clone()),
                    queue,
                )
                .await;
            }
            replies.push(reply_msg);
        }
        replies
    }

    #[allow(clippy::too_many_arguments)]
    async fn enqueue_bot_relay_targets(
        &self,
        room: &CollaborationRoomRecord,
        from_bot_id: &str,
        targets: &[String],
        bot_configs: &HashMap<String, BotConfig>,
        current_hop_depth: u32,
        trigger_text: &str,
        reply_to_id: Option<String>,
        queue: &mut VecDeque<RoomTriggerContext>,
    ) {
        let Some(from_cfg) = bot_configs.get(from_bot_id) else {
            return;
        };
        if !from_cfg.group_policy.allow_delegate_out {
            return;
        }
        let next_hop = current_hop_depth + 1;
        // 仅在单条消息内对目标去重，禁止自 @，跨轮互 @ 统一由 max_bot_hops 硬护栏收敛
        let mut dedup: HashSet<String> = HashSet::new();
        for tid in targets {
            if tid == from_bot_id || !dedup.insert(tid.clone()) {
                continue;
            }
            let Some(target_cfg) = bot_configs.get(tid) else {
                continue;
            };
            if !target_cfg.group_policy.allow_delegate_in {
                continue;
            }
            let max_allowed = room.max_bot_hops.min(target_cfg.group_policy.max_bot_hops);
            if next_hop > max_allowed {
                let notice = format!(
                    "@{} 已触发防循环保护：「{}」→「{}」接力深度（{next_hop}）超出上限（{max_allowed}），已收敛交回你处理。",
                    OWNER_DISPLAY_NAME_PROMPT, from_cfg.name, target_cfg.name
                );
                self.post_moderator_notice(room, notice, next_hop).await;
                continue;
            }
            if let Some(ref rid) = reply_to_id {
                self.set_message_reaction(
                    &room.id,
                    rid,
                    tid,
                    target_cfg.name.as_str(),
                    "👀",
                    "working",
                )
                .await;
            }
            queue.push_back(RoomTriggerContext {
                target_bot_id: tid.clone(),
                mode: "mention_relay",
                from_bot_name: Some(from_cfg.name.clone()),
                trigger_sender_label: from_cfg.name.clone(),
                hop_depth: next_hop,
                text: trigger_text.to_string(),
                reply_to_id: reply_to_id.clone(),
            });
        }
    }

    async fn post_moderator_notice(
        &self,
        room: &CollaborationRoomRecord,
        notice: String,
        hop_depth: u32,
    ) {
        let (members, bot_configs, contact_names, _) =
            self.load_room_directory(&room.id, &room.created_at);
        let mentions = resolve_room_mentions(&members, &bot_configs, &contact_names, &[], &notice);
        let sys_msg = RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room.id.clone(),
            sender_kind: "system".into(),
            sender_id: "moderator".into(),
            external_message_id: None,
            reply_to_id: None,
            hop_depth,
            content: notice,
            mentions,
            reactions: Vec::new(),
            card_state_json: None,
            created_at: Utc::now().to_rfc3339(),
        };
        let _ = self.store.insert_room_message(&sys_msg);
        self.emit_room_updated(&room.id, Some(&sys_msg)).await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn invoke_bot_in_room(
        &self,
        room: &CollaborationRoomRecord,
        members: &[RoomMemberRecord],
        bot_configs: &HashMap<String, BotConfig>,
        contact_names: &HashMap<String, String>,
        bot_id: &str,
        trigger_mode: &str,
        from_bot_name: Option<&str>,
        trigger_sender_label: Option<&str>,
        trigger_text: &str,
        hop_depth: u32,
        reply_to_id: Option<String>,
    ) -> Result<RoomMessageRecord, String> {
        let bot_name = bot_configs
            .get(bot_id)
            .map(|c| c.name.clone())
            .unwrap_or_else(|| bot_id.to_string());
        let session_scope = format!("room:{}", room.id);

        // 幂等保证被触发消息贴有 👀（working）反应（覆盖 delegate / 外部入站等入口）
        if let Some(ref rid) = reply_to_id {
            self.set_message_reaction(&room.id, rid, bot_id, &bot_name, "👀", "working")
                .await;
        }

        // 成员会话线程展示简洁的群聊触发文本，避免暴露完整系统提示词模板
        let readable_trigger =
            replace_internal_mentions_with_names(trigger_text, members, bot_configs, contact_names);
        let display_message = match from_bot_name {
            Some(from) => format!("[群聊 · {} · 来自 {}] {}", room.name, from, readable_trigger),
            None => format!("[群聊 · {}] {}", room.name, readable_trigger),
        };

        let context_prompt = self.build_room_context_prompt(
            room,
            members,
            bot_configs,
            contact_names,
            bot_id,
            trigger_mode,
            from_bot_name,
            trigger_sender_label,
            hop_depth,
            trigger_text,
            reply_to_id.as_deref(),
        );

        // 记录本轮开始前群内最新消息 ID，用于兜底检测 Bot 是否在回合内自行调了 `zf room send`
        let prev_last_msg_id = self
            .store
            .list_room_messages(&room.id, 1)
            .ok()
            .and_then(|v| v.last().map(|m| m.id.clone()));

        let (target_host_id, target_raw_bot_id) = match parse_room_bot_member_id(bot_id) {
            Ok(pair) => pair,
            Err(err) => {
                if let Some(ref rid) = reply_to_id {
                    self.set_message_reaction(&room.id, rid, bot_id, &bot_name, "⚠️", "error")
                        .await;
                }
                let err_msg = RoomMessageRecord {
                    id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
                    room_id: room.id.clone(),
                    sender_kind: "system".into(),
                    sender_id: "error".into(),
                    external_message_id: None,
                    reply_to_id: reply_to_id.clone(),
                    hop_depth,
                    content: format!("「{bot_name}」调用失败：{err}"),
                    mentions: Vec::new(),
                    reactions: Vec::new(),
                    card_state_json: Some(
                        serde_json::json!({
                            "kind": "error",
                            "bot_id": bot_id,
                            "bot_name": bot_name,
                        })
                        .to_string(),
                    ),
                    created_at: Utc::now().to_rfc3339(),
                };
                let _ = self.store.insert_room_message(&err_msg);
                self.emit_room_updated(&room.id, Some(&err_msg)).await;
                return Err(err);
            }
        };
        let is_remote = target_host_id != "local";

        let reply_text = if is_remote {
            self.emit_room_stream_delta(serde_json::json!({
                "room_id": room.id,
                "bot_id": bot_id,
                "bot_name": bot_name,
                "reply_to_id": reply_to_id,
                "phase": "started",
                "delta": "",
                "status_text": format!("正在经由 {target_host_id} 调用远端助手…"),
            }))
            .await;

            let invoker_opt = self.remote_bot_invoker.read().await.clone();
            let remote_res = match invoker_opt {
                Some(invoker) => {
                    invoker
                        .invoke_remote_bot(
                            &target_host_id,
                            &target_raw_bot_id,
                            &session_scope,
                            &context_prompt,
                            Some(display_message.as_str()),
                        )
                        .await
                }
                None => Err(format!(
                    "未注入跨机助手调用器，无法调度远端主机 `{target_host_id}` 上的助手 `{target_raw_bot_id}`"
                )),
            };

            match remote_res {
                Ok(reply) => reply,
                Err(err) => {
                    self.emit_room_stream_delta(serde_json::json!({
                        "room_id": room.id,
                        "bot_id": bot_id,
                        "bot_name": bot_name,
                        "reply_to_id": reply_to_id,
                        "phase": "error",
                        "delta": "",
                        "status_text": err,
                    }))
                    .await;
                    if let Some(ref rid) = reply_to_id {
                        self.set_message_reaction(&room.id, rid, bot_id, &bot_name, "⚠️", "error")
                            .await;
                    }
                    let err_msg = RoomMessageRecord {
                        id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
                        room_id: room.id.clone(),
                        sender_kind: "system".into(),
                        sender_id: "error".into(),
                        external_message_id: None,
                        reply_to_id: reply_to_id.clone(),
                        hop_depth,
                        content: format!("「{bot_name}」调用失败：{err}"),
                        mentions: Vec::new(),
                        reactions: Vec::new(),
                        card_state_json: Some(
                            serde_json::json!({
                                "kind": "error",
                                "bot_id": bot_id,
                                "bot_name": bot_name,
                                "host_id": target_host_id,
                            })
                            .to_string(),
                        ),
                        created_at: Utc::now().to_rfc3339(),
                    };
                    let _ = self.store.insert_room_message(&err_msg);
                    self.emit_room_updated(&room.id, Some(&err_msg)).await;
                    return Err(err);
                }
            }
        } else {
            self.emit_room_stream_delta(serde_json::json!({
                "room_id": room.id,
                "bot_id": bot_id,
                "bot_name": bot_name,
                "reply_to_id": reply_to_id,
                "phase": "started",
                "delta": "",
                "status_text": "正在思考…",
            }))
            .await;
            self.emit_bot_messages_updated(bot_id, &session_scope).await;

            let emitter_opt = self.event_emitter.read().await.clone();
            let delta_cb: Option<BotDeltaCallback> = emitter_opt.as_ref().map(|em| {
                let em_c = Arc::clone(em);
                let room_id_c = room.id.clone();
                let bot_id_c = bot_id.to_string();
                let bot_name_c = bot_name.clone();
                let reply_to_c = reply_to_id.clone();
                Arc::new(move |payload: serde_json::Value| {
                    // 同步转发给成员 1v1 的 room:<id> 会话线程
                    em_c("zeroflow://agent-delta", payload.clone());

                    let role = payload
                        .get("role")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    let content = payload
                        .get("content")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    let is_err = payload
                        .get("is_error")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);

                    let mapped = match role {
                        "thinking" => Some(("thinking", "", "正在思考…".to_string(), false)),
                        "tool_call" => {
                            let tool_name = payload
                                .get("tool_name")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or("工具");
                            // 进入工具调用时重置群聊流式正文缓冲，避免将工具前过渡旁白黏进最终气泡
                            Some(("tool", "", format!("正在执行：{tool_name}"), true))
                        }
                        "tool_result" => Some(("tool", "", "正在整理结果…".to_string(), false)),
                        "assistant" => Some(("delta", content, String::new(), false)),
                        "turn_end" => Some((if is_err { "error" } else { "done" }, "", String::new(), false)),
                        _ => None,
                    };

                    if let Some((phase, delta, status_text, reset_content)) = mapped {
                        em_c(
                            "zeroflow://room-stream-delta",
                            serde_json::json!({
                                "room_id": room_id_c,
                                "bot_id": bot_id_c,
                                "bot_name": bot_name_c,
                                "reply_to_id": reply_to_c,
                                "phase": phase,
                                "delta": delta,
                                "status_text": status_text,
                                "reset_content": reset_content,
                            }),
                        );
                    }
                }) as BotDeltaCallback
            });

            let turn_res = run_bot_turn_with_delta(
                &self.zpf_host,
                &self.store,
                &self.bots,
                BotTurnRequest {
                    bot_id: target_raw_bot_id.clone(),
                    message: context_prompt,
                    session_scope: session_scope.clone(),
                    profile: Some("group_triage".into()),
                    display_message: Some(display_message),
                    target_host_id: None,
                },
                delta_cb,
            )
            .await;

            let resp = match turn_res {
                Ok(r) => r,
                Err(err) => {
                    self.emit_room_stream_delta(serde_json::json!({
                        "room_id": room.id,
                        "bot_id": bot_id,
                        "bot_name": bot_name,
                        "reply_to_id": reply_to_id,
                        "phase": "error",
                        "delta": "",
                        "status_text": err,
                    }))
                    .await;
                    if let Some(ref rid) = reply_to_id {
                        self.set_message_reaction(&room.id, rid, bot_id, &bot_name, "⚠️", "error")
                            .await;
                    }
                    // 出错时同步落库群聊系统错误消息，让群内实时可见并弹出未读提醒
                    let err_msg = RoomMessageRecord {
                        id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
                        room_id: room.id.clone(),
                        sender_kind: "system".into(),
                        sender_id: "error".into(),
                        external_message_id: None,
                        reply_to_id: reply_to_id.clone(),
                        hop_depth,
                        content: format!("「{bot_name}」调用失败：{err}"),
                        mentions: Vec::new(),
                        reactions: Vec::new(),
                        card_state_json: Some(
                            serde_json::json!({
                                "kind": "error",
                                "bot_id": bot_id,
                                "bot_name": bot_name,
                            })
                            .to_string(),
                        ),
                        created_at: Utc::now().to_rfc3339(),
                    };
                    let _ = self.store.insert_room_message(&err_msg);
                    self.emit_room_updated(&room.id, Some(&err_msg)).await;
                    self.emit_bot_messages_updated(bot_id, &session_scope).await;
                    return Err(err);
                }
            };

            // 兜底防重：若 Bot 在本轮执行期间已通过 `zf room send` 主动向本群发过消息，则不再重复把过程汇报发成第二条
            let recent_after = self.store.list_room_messages(&room.id, 20).unwrap_or_default();
            if let Some(self_posted) =
                find_bot_self_posted_after(&recent_after, prev_last_msg_id.as_deref(), bot_id)
            {
                self.emit_room_stream_delta(serde_json::json!({
                    "room_id": room.id,
                    "bot_id": bot_id,
                    "bot_name": bot_name,
                    "reply_to_id": reply_to_id,
                    "phase": "done",
                    "delta": "",
                    "status_text": "",
                }))
                .await;
                if let Some(ref rid) = reply_to_id {
                    self.set_message_reaction(&room.id, rid, bot_id, &bot_name, "✅", "done")
                        .await;
                }
                self.emit_bot_messages_updated(bot_id, &session_scope).await;
                return Ok(self_posted.clone());
            }
            resp.reply
        };

        let mentions =
            resolve_room_mentions(members, bot_configs, contact_names, &[], &reply_text);
        let outbound_text = replace_internal_mentions_with_names(
            &reply_text,
            members,
            bot_configs,
            contact_names,
        );
        let ext_mid = self
            .mirror_bot_message_to_external(room, bot_id, &outbound_text)
            .await;

        let msg = RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room.id.clone(),
            sender_kind: "bot".into(),
            sender_id: bot_id.to_string(),
            external_message_id: ext_mid,
            reply_to_id: reply_to_id.clone(),
            hop_depth,
            content: reply_text,
            mentions,
            reactions: Vec::new(),
            card_state_json: None,
            created_at: Utc::now().to_rfc3339(),
        };
        self.store
            .insert_room_message(&msg)
            .map_err(|e| format!("写入 Bot 群回复失败: {e}"))?;
        self.emit_room_stream_delta(serde_json::json!({
            "room_id": room.id,
            "bot_id": bot_id,
            "bot_name": bot_name,
            "reply_to_id": reply_to_id,
            "phase": "done",
            "delta": "",
            "status_text": "",
        }))
        .await;
        self.emit_room_updated(&room.id, Some(&msg)).await;
        if let Some(ref rid) = reply_to_id {
            self.set_message_reaction(&room.id, rid, bot_id, &bot_name, "✅", "done")
                .await;
        }
        if !is_remote {
            self.emit_bot_messages_updated(bot_id, &session_scope).await;
        }
        Ok(msg)
    }

    async fn mirror_bot_message_to_external(
        &self,
        room: &CollaborationRoomRecord,
        bot_id: &str,
        text: &str,
    ) -> Option<String> {
        let (kind, chat_id) = (
            room.external_channel_kind.as_deref()?,
            room.external_chat_id.as_deref()?,
        );
        let bot_cfg = self.bots.get_bot_config(bot_id).ok()?;
        let own_account_id = bot_cfg
            .channel_bindings
            .iter()
            .find(|cb| cb.is_primary)
            .or_else(|| bot_cfg.channel_bindings.first())
            .map(|cb| cb.account_id.as_str());

        let (send_account_id, formatted) = if let Some(aid) = own_account_id {
            (aid, text.to_string())
        } else if let Some(fallback) = room.external_account_id.as_deref() {
            (fallback, format!("【{}】\n{text}", bot_cfg.name))
        } else {
            return None;
        };

        let adapter = self.zpf_host.channel_adapter(kind).ok()?;
        let payload = serde_json::json!({ "text": formatted }).to_string();
        if let Ok(WitResult::Ok(mid)) = adapter
            .send_message(
                send_account_id.to_string(),
                chat_id.to_string(),
                payload,
                InvokeOpts::default(),
            )
            .await
        {
            self.record_outbound_message(&mid).await;
            Some(mid)
        } else {
            None
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build_room_context_prompt(
        &self,
        room: &CollaborationRoomRecord,
        members: &[RoomMemberRecord],
        bot_configs: &HashMap<String, BotConfig>,
        contact_names: &HashMap<String, String>,
        bot_id: &str,
        trigger_mode: &str,
        from_bot_name: Option<&str>,
        trigger_sender_label: Option<&str>,
        hop_depth: u32,
        trigger_text: &str,
        reply_to_id: Option<&str>,
    ) -> String {
        let session_scope = format!("room:{}", room.id);
        let is_remote = is_remote_bot_member_id(bot_id);
        let is_followup = !is_remote && has_saved_session(&self.bots.bot_dir(bot_id), &session_scope);

        let member_vms: Vec<BotRoomMemberVm> = if is_followup {
            Vec::new()
        } else {
            members
                .iter()
                .map(|m| BotRoomMemberVm {
                    kind_label: if m.member_kind == "human" {
                        "人".to_string()
                    } else {
                        "助手".to_string()
                    },
                    display_name: member_prompt_display_name(m, bot_configs, contact_names),
                })
                .collect()
        };

        let raw_msgs = if is_followup {
            self.store
                .list_room_messages(&room.id, 30)
                .unwrap_or_default()
        } else {
            self.store
                .list_room_messages(&room.id, 10)
                .unwrap_or_default()
        };

        // 续聊时仅截取本 Bot 上次发言之后的新增消息，避免每次把整段历史重复塞进上下文
        let slice_start = if is_followup {
            raw_msgs
                .iter()
                .rposition(|m| m.sender_kind == "bot" && m.sender_id == bot_id)
                .map(|idx| idx + 1)
                .unwrap_or(0)
        } else {
            0
        };

        let recent_vms: Vec<BotRoomMessageVm> = raw_msgs[slice_start..]
            .iter()
            .filter(|m| {
                // 避免把当前触发消息本身与系统报错条重复注入
                if let Some(rid) = reply_to_id {
                    if m.id == rid {
                        return false;
                    }
                }
                !(m.sender_kind == "system" && m.sender_id == "error")
            })
            .map(|m| {
                let sender_label = match m.sender_kind.as_str() {
                    "human" if m.sender_id == OWNER_MEMBER_ID => {
                        OWNER_DISPLAY_NAME_PROMPT.to_string()
                    }
                    "human" => contact_names
                        .get(&m.sender_id)
                        .cloned()
                        .unwrap_or_else(|| m.sender_id.clone()),
                    "bot" => bot_configs
                        .get(&m.sender_id)
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| m.sender_id.clone()),
                    _ => "系统".to_string(),
                };
                BotRoomMessageVm {
                    sender_label,
                    content: m.content.clone(),
                }
            })
            .collect();

        let vm = BotRoomContextVm {
            room_name: room.name.clone(),
            goal: if is_followup {
                None
            } else {
                Some(room.blackboard.goal.trim())
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            },
            linked_flow_ids: if is_followup {
                Vec::new()
            } else {
                room.blackboard.linked_flow_ids.clone()
            },
            members: member_vms,
            recent_messages: recent_vms,
            trigger_mode: trigger_mode.to_string(),
            from_bot_name: from_bot_name.map(ToString::to_string),
            hop_depth,
            trigger_text: trigger_text.to_string(),
            is_followup,
            trigger_sender_label: trigger_sender_label.map(ToString::to_string),
        };

        let home = if is_remote {
            None
        } else {
            resolve_prompt_home(&self.bots.bot_dir(bot_id))
        };
        render_prompt_with_home(home.as_deref(), PromptTemplate::BotRoomContext, &vm).text
    }
}

/// 查找本轮开始（`prev_last_id`）之后由指定 Bot 主动落库到当前群的最新消息，防止 `zf room send` 与自动投递双重发言。
fn find_bot_self_posted_after<'a>(
    messages: &'a [RoomMessageRecord],
    prev_last_id: Option<&str>,
    bot_id: &str,
) -> Option<&'a RoomMessageRecord> {
    let slice = match prev_last_id {
        Some(prev_id) => match messages.iter().rposition(|m| m.id == prev_id) {
            Some(idx) => &messages[idx + 1..],
            None => messages,
        },
        None => messages,
    };
    slice
        .iter()
        .rev()
        .find(|m| m.sender_kind == "bot" && m.sender_id == bot_id)
}

/// 生成供 LLM 上下文使用的成员友好显示名称（主人统一称作「主人」，避免模型困惑「我」指谁）。
fn member_prompt_display_name(
    member: &RoomMemberRecord,
    bot_configs: &HashMap<String, BotConfig>,
    contact_names: &HashMap<String, String>,
) -> String {
    if member.member_kind == "human" {
        if member.member_id == OWNER_MEMBER_ID {
            return OWNER_DISPLAY_NAME_PROMPT.to_string();
        }
        return member
            .display_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| contact_names.get(&member.member_id).cloned())
            .or_else(|| {
                member
                    .external_id
                    .as_ref()
                    .and_then(|eid| contact_names.get(eid).cloned())
            })
            .unwrap_or_else(|| member.member_id.clone());
    }
    bot_configs
        .get(&member.member_id)
        .map(|c| c.name.clone())
        .or_else(|| member.display_name.clone().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| member.member_id.clone())
}

/// 生成供 UI / 外部消息展示的成员友好显示名称（`owner` 显示为「我」）。
fn member_ui_display_name(
    member: &RoomMemberRecord,
    bot_configs: &HashMap<String, BotConfig>,
    contact_names: &HashMap<String, String>,
) -> String {
    if member.member_kind == "human" && member.member_id == OWNER_MEMBER_ID {
        return OWNER_DISPLAY_NAME_UI.to_string();
    }
    member_prompt_display_name(member, bot_configs, contact_names)
}

/// 判断给定结构化提及列表中是否包含站内人类 `owner`。
pub fn mention_refs_include_owner(mentions: &[RoomMentionRef]) -> bool {
    mentions
        .iter()
        .any(|m| m.kind == "human" && m.id == OWNER_MEMBER_ID)
}

/// 校验 `@` 左侧字符边界，防止邮箱地址（如 `foo@bar.com`）被误判为提及。
fn is_valid_mention_left_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => !(c.is_ascii_alphanumeric() || c == '_' || c == '.'),
    }
}

/// 校验 `@别名` 右侧字符边界：ASCII 别名防止前缀撞名（如 `@bot-a` 误命中 `@bot-ab`）。
fn is_valid_mention_right_boundary(alias: &str, next: Option<char>) -> bool {
    let last_is_ascii_word = alias
        .chars()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !last_is_ascii_word {
        return true;
    }
    match next {
        None => true,
        Some(c) => !(c.is_ascii_alphanumeric() || c == '_' || c == '-'),
    }
}

/// 判断文本中是否包含受边界保护的 `@alias` 提及（先精确匹配，未命中再做 ASCII 大小写不敏感匹配）。
fn text_mentions_alias(text: &str, alias: &str) -> bool {
    let trimmed = alias.trim();
    if trimmed.is_empty() {
        return false;
    }
    let needle = format!("@{trimmed}");
    let mut search_from = 0usize;
    while let Some(rel_idx) = text[search_from..].find(&needle) {
        let abs_start = search_from + rel_idx;
        let prev = text[..abs_start].chars().next_back();
        let abs_end = abs_start + needle.len();
        let next = text[abs_end..].chars().next();
        if is_valid_mention_left_boundary(prev) && is_valid_mention_right_boundary(trimmed, next) {
            return true;
        }
        search_from = abs_start + '@'.len_utf8();
    }

    if trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
        let text_lower = text.to_lowercase();
        let needle_lower = needle.to_lowercase();
        let mut cursor = 0usize;
        while let Some(rel_idx) = text_lower[cursor..].find(&needle_lower) {
            let abs_start = cursor + rel_idx;
            let prev = text_lower[..abs_start].chars().next_back();
            let abs_end = abs_start + needle_lower.len();
            let next = text_lower[abs_end..].chars().next();
            if is_valid_mention_left_boundary(prev)
                && is_valid_mention_right_boundary(trimmed, next)
            {
                return true;
            }
            cursor = abs_start + '@'.len_utf8();
        }
    }
    false
}

/// 收集某成员可用于 `@` 匹配的全部别名（显示名称、ID、外部 ID 及 owner 别名）。
fn member_mention_aliases(
    member: &RoomMemberRecord,
    bot_configs: &HashMap<String, BotConfig>,
    contact_names: &HashMap<String, String>,
) -> Vec<String> {
    let mut aliases = Vec::new();
    let mut push_unique = |val: &str| {
        let t = val.trim();
        if !t.is_empty() && !aliases.iter().any(|x: &String| x == t) {
            aliases.push(t.to_string());
        }
    };
    if member.member_kind == "human" && member.member_id == OWNER_MEMBER_ID {
        push_unique(OWNER_DISPLAY_NAME_UI);
        push_unique(OWNER_DISPLAY_NAME_PROMPT);
        push_unique(OWNER_MEMBER_ID);
    } else if member.member_kind == "bot" {
        if let Some(cfg) = bot_configs.get(&member.member_id) {
            push_unique(&cfg.name);
            push_unique(&cfg.id);
            if let Ok((host_id, raw_bot_id)) = parse_room_bot_member_id(&member.member_id) {
                if host_id != "local" {
                    push_unique(&format!("{raw_bot_id}@{host_id}"));
                }
            }
        } else {
            if let Some(name) = member.display_name.as_deref() {
                push_unique(name);
            }
            push_unique(&member.member_id);
        }
        if let Some(eid) = member.external_id.as_deref() {
            push_unique(eid);
        }
    } else {
        let disp = member_prompt_display_name(member, bot_configs, contact_names);
        push_unique(&disp);
        push_unique(&member.member_id);
        if let Some(eid) = member.external_id.as_deref() {
            push_unique(eid);
        }
    }
    aliases
}

/// 纯函数：解析消息中显式 `@` 到的全部群成员（同时覆盖人类与 Bot，统一返回显示名称）。
pub fn resolve_room_mentions(
    members: &[RoomMemberRecord],
    bot_configs: &HashMap<String, BotConfig>,
    contact_names: &HashMap<String, String>,
    explicit_mentions: &[MentionTarget],
    text: &str,
) -> Vec<RoomMentionRef> {
    let mut out: Vec<RoomMentionRef> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    let mut push_ref = |m: &RoomMemberRecord| {
        let key = (m.member_kind.clone(), m.member_id.clone());
        if seen.insert(key) {
            out.push(RoomMentionRef {
                kind: m.member_kind.clone(),
                id: m.member_id.clone(),
                display_name: member_ui_display_name(m, bot_configs, contact_names),
            });
        }
    };

    // 1. 优先命中外部 IM 平台的结构化 @mentions
    for target in explicit_mentions {
        if target.is_all {
            continue;
        }
        for m in members {
            let hit_ext = m.external_id.as_deref() == Some(target.id.as_str())
                || m.member_id == target.id;
            let hit_name = target.name.as_deref().is_some_and(|n| {
                member_mention_aliases(m, bot_configs, contact_names)
                    .iter()
                    .any(|a| a == n)
            });
            if hit_ext || hit_name {
                push_ref(m);
            }
        }
    }

    // 2. 扫描消息文本中的 `@显示名称` / `@ID` / `@主人` / `@我`（按别名长度降序避免前缀误匹配）
    let mut alias_pairs: Vec<(String, &RoomMemberRecord)> = Vec::new();
    for m in members {
        for alias in member_mention_aliases(m, bot_configs, contact_names) {
            alias_pairs.push((alias, m));
        }
    }
    alias_pairs.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
    for (alias, m) in alias_pairs {
        if text_mentions_alias(text, &alias) {
            push_ref(m);
        }
    }
    out
}

/// 纯函数：将出站外部群聊消息中的 `@bot_id` / `@owner` 等内部 ID 替换为成员友好显示名称。
pub fn replace_internal_mentions_with_names(
    text: &str,
    members: &[RoomMemberRecord],
    bot_configs: &HashMap<String, BotConfig>,
    contact_names: &HashMap<String, String>,
) -> String {
    let mut pairs: Vec<(String, String)> = Vec::new();
    for m in members {
        let display = if m.member_kind == "human" && m.member_id == OWNER_MEMBER_ID {
            OWNER_DISPLAY_NAME_PROMPT.to_string()
        } else {
            member_prompt_display_name(m, bot_configs, contact_names)
        };
        if m.member_id != display {
            pairs.push((m.member_id.clone(), display.clone()));
        }
        if let Some(eid) = m.external_id.as_deref() {
            if !eid.trim().is_empty() && eid != display {
                pairs.push((eid.to_string(), display.clone()));
            }
        }
    }
    pairs.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));

    let mut result = text.to_string();
    for (raw_id, display) in pairs {
        let needle = format!("@{raw_id}");
        let replacement = format!("@{display}");
        let mut rebuilt = String::with_capacity(result.len());
        let mut cursor = 0usize;
        while let Some(rel) = result[cursor..].find(&needle) {
            let abs_start = cursor + rel;
            let abs_end = abs_start + needle.len();
            let prev = result[..abs_start].chars().next_back();
            let next = result[abs_end..].chars().next();
            if is_valid_mention_left_boundary(prev) && is_valid_mention_right_boundary(&raw_id, next)
            {
                rebuilt.push_str(&result[cursor..abs_start]);
                rebuilt.push_str(&replacement);
                cursor = abs_end;
            } else {
                let step = '@'.len_utf8();
                rebuilt.push_str(&result[cursor..abs_start + step]);
                cursor = abs_start + step;
            }
        }
        rebuilt.push_str(&result[cursor..]);
        result = rebuilt;
    }
    result
}

/// 纯函数：仅返回消息中被显式 `@` 点名的 Bot 列表（不走主 Bot 兜底，供 Bot→Bot 接力使用）。
pub fn select_explicit_bot_mentions(
    members: &[RoomMemberRecord],
    bot_configs: &HashMap<String, BotConfig>,
    accounts: &HashMap<String, ChannelAccountRecord>,
    mentions: &[MentionTarget],
    text: &str,
) -> Vec<String> {
    if !mentions.is_empty() && mentions.iter().all(|m| m.is_all) {
        return Vec::new();
    }

    let bot_members: Vec<&RoomMemberRecord> = members
        .iter()
        .filter(|m| m.member_kind == "bot" && bot_configs.contains_key(&m.member_id))
        .collect();
    if bot_members.is_empty() {
        return Vec::new();
    }

    let mut matched: Vec<String> = Vec::new();
    for mention in mentions {
        if mention.is_all {
            continue;
        }
        for m in &bot_members {
            let ext_id = m.external_id.as_deref().or_else(|| {
                m.bound_account_id
                    .as_ref()
                    .and_then(|aid| accounts.get(aid))
                    .and_then(|a| a.bot_external_id.as_deref())
            });
            let hit_id = ext_id.is_some() && ext_id == Some(mention.id.as_str());
            let hit_name = mention.name.as_deref().is_some_and(|n| {
                bot_configs
                    .get(&m.member_id)
                    .is_some_and(|c| c.name == n || c.id == n)
            });
            if (hit_id || hit_name) && !matched.contains(&m.member_id) {
                matched.push(m.member_id.clone());
            }
        }
    }
    if !matched.is_empty() {
        return matched;
    }

    // 文本内按别名长度降序匹配显式 `@显示名称` / `@bot_id`（带边界保护）
    let mut alias_pairs: Vec<(String, String)> = Vec::new();
    for m in &bot_members {
        if let Some(cfg) = bot_configs.get(&m.member_id) {
            alias_pairs.push((cfg.name.clone(), cfg.id.clone()));
            if cfg.id != cfg.name {
                alias_pairs.push((cfg.id.clone(), cfg.id.clone()));
            }
            if let Ok((host_id, raw_bot_id)) = parse_room_bot_member_id(&cfg.id) {
                if host_id != "local" {
                    alias_pairs.push((format!("{raw_bot_id}@{host_id}"), cfg.id.clone()));
                }
            }
        }
    }
    alias_pairs.sort_by(|a, b| b.0.chars().count().cmp(&a.0.chars().count()));
    for (alias, bot_id) in alias_pairs {
        if text_mentions_alias(text, &alias) && !matched.contains(&bot_id) {
            matched.push(bot_id);
        }
    }
    matched
}

/// 纯函数：根据 `@all` 过滤、显式 `@mention` 与主 Bot 策略精准选择本条人类消息的响应 Bot，杜绝群起抢答。
pub fn select_target_bots(
    room: &CollaborationRoomRecord,
    members: &[RoomMemberRecord],
    bot_configs: &HashMap<String, BotConfig>,
    accounts: &HashMap<String, ChannelAccountRecord>,
    mentions: &[MentionTarget],
    text: &str,
    _is_external: bool,
) -> Vec<String> {
    if !mentions.is_empty() && mentions.iter().all(|m| m.is_all) {
        return Vec::new();
    }

    let explicit = select_explicit_bot_mentions(members, bot_configs, accounts, mentions, text);
    if !explicit.is_empty() {
        return explicit;
    }

    // 若文本显式 @ 了人类成员（未同时 @ 任何 bot），仍然按默认策略决定是否交由主 Bot 响应
    let bot_members: Vec<&RoomMemberRecord> = members
        .iter()
        .filter(|m| m.member_kind == "bot" && bot_configs.contains_key(&m.member_id))
        .collect();
    if bot_members.is_empty() {
        return Vec::new();
    }

    // 未显式点名 Bot 时：只路由给主 Bot 或首个 `respond_when == "open"` 的 Bot，禁止群起抢答
    if let Some(primary) = room.primary_bot_id.as_deref() {
        if bot_configs.contains_key(primary) {
            return vec![primary.to_string()];
        }
    }
    for m in &bot_members {
        if let Some(cfg) = bot_configs.get(&m.member_id) {
            if cfg.group_policy.respond_when == "open" {
                return vec![cfg.id.clone()];
            }
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::bot::BotConfig;

    #[test]
    fn select_target_bots_filters_all_and_prevents_pile_on() {
        let now = Utc::now().to_rfc3339();
        let room = CollaborationRoomRecord {
            id: "r1".into(),
            name: "测试群".into(),
            topic: String::new(),
            blackboard: RoomBlackboard::default(),
            primary_bot_id: Some("bot-a".into()),
            external_channel_kind: Some("feishu".into()),
            external_account_id: Some("acc-a".into()),
            external_chat_id: Some("oc_1".into()),
            max_bot_hops: 3,
            archived: false,
            created_at: now.clone(),
            avatar: None,
        };
        let members = vec![
            RoomMemberRecord {
                room_id: "r1".into(),
                member_kind: "human".into(),
                member_id: "owner".into(),
                display_name: Some("我".into()),
                external_id: None,
                bound_account_id: None,
                joined_at: now.clone(),
            },
            RoomMemberRecord {
                room_id: "r1".into(),
                member_kind: "bot".into(),
                member_id: "bot-a".into(),
                display_name: Some("助手A".into()),
                external_id: Some("ou_a".into()),
                bound_account_id: Some("acc-a".into()),
                joined_at: now.clone(),
            },
            RoomMemberRecord {
                room_id: "r1".into(),
                member_kind: "bot".into(),
                member_id: "bot-b".into(),
                display_name: Some("助手B".into()),
                external_id: Some("ou_b".into()),
                bound_account_id: Some("acc-b".into()),
                joined_at: now,
            },
        ];
        let mut cfgs = HashMap::new();
        cfgs.insert("bot-a".into(), BotConfig::new_blank("bot-a", "助手A"));
        cfgs.insert("bot-b".into(), BotConfig::new_blank("bot-b", "助手B"));
        let accs = HashMap::new();

        // @all 必须返回空
        let all = vec![MentionTarget {
            id: "all".into(),
            name: Some("所有人".into()),
            is_bot: false,
            is_all: true,
        }];
        assert!(select_target_bots(&room, &members, &cfgs, &accs, &all, "@_all 公告", true).is_empty());

        // 显式 @bot-b 只命中 bot-b
        let mb = vec![MentionTarget {
            id: "ou_b".into(),
            name: Some("助手B".into()),
            is_bot: true,
            is_all: false,
        }];
        assert_eq!(
            select_target_bots(&room, &members, &cfgs, &accs, &mb, "帮忙评审", true),
            vec!["bot-b".to_string()]
        );

        // 文本 @显示名称 只命中对应 bot，且不误伤邮箱
        assert_eq!(
            select_target_bots(&room, &members, &cfgs, &accs, &[], "@助手B 看下这个问题", false),
            vec!["bot-b".to_string()]
        );
        assert!(select_explicit_bot_mentions(&members, &cfgs, &accs, &[], "发邮件给 test@bot-a.com").is_empty());

        // 未点名时只路由给 primary_bot_id
        assert_eq!(
            select_target_bots(&room, &members, &cfgs, &accs, &[], "今天进度如何", false),
            vec!["bot-a".to_string()]
        );

        // resolve_room_mentions 能同时识别人类（@主人 / @owner / @我）与助手（@助手B / @bot-a）
        let contacts = HashMap::new();
        let refs = resolve_room_mentions(&members, &cfgs, &contacts, &[], "@主人 请确认，@助手B 同步补充");
        assert!(mention_refs_include_owner(&refs));
        assert!(refs.iter().any(|r| r.kind == "bot" && r.id == "bot-b" && r.display_name == "助手B"));
        assert_eq!(
            replace_internal_mentions_with_names("@owner 请和 @bot-b 确认", &members, &cfgs, &contacts),
            "@主人 请和 @助手B 确认"
        );
    }

    #[tokio::test]
    async fn room_delegate_enforces_max_bot_hops_and_echo_suppression() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("room.db")).unwrap();
        let bots = Arc::new(BotManager::new(dir.path().join("bots"), store.clone()).unwrap());
        let zpf_rt = dir.path().join("zpf_rt");
        let builtins = dir.path().join("builtins");
        std::fs::create_dir_all(&zpf_rt).unwrap();
        std::fs::create_dir_all(&builtins).unwrap();
        let zpf_host = Arc::new(
            ZeroFlowZpfHost::boot_with_options(
                &zpf_rt,
                &builtins,
                zf_host::HostBootOptions {
                    market_dir: Some(dir.path().join("market")),
                    plugins_dir: Some(dir.path().join("plugins")),
                    bundled_plugins_dir: None,
                    autoload_dynamic_plugins: false,
                },
                &[],
            )
            .await
            .unwrap(),
        );
        let mgr = RoomManager::new(store.clone(), Arc::clone(&bots), zpf_host);

        bots.create_bot(crate::registry::CreateBotInput {
            id: "alpha".into(),
            name: "Alpha 助手".into(),
            ..Default::default()
        })
        .unwrap();
        bots.create_bot(crate::registry::CreateBotInput {
            id: "beta".into(),
            name: "Beta 助手".into(),
            ..Default::default()
        })
        .unwrap();

        let detail = mgr
            .create_room(CreateRoomInput {
                name: "协同群".into(),
                goal: "验证委托上限".into(),
                bot_ids: vec!["alpha".into(), "beta".into()],
                max_bot_hops: Some(2),
                ..Default::default()
            })
            .await
            .unwrap();

        // 建群后人类 owner 与 Bot 应作为对等成员同时在册，并填充 display_name
        assert!(detail
            .members
            .iter()
            .any(|m| m.member_kind == "human" && m.member_id == "owner" && m.display_name.as_deref() == Some("我")));
        assert!(detail
            .members
            .iter()
            .any(|m| m.member_kind == "bot" && m.member_id == "alpha" && m.display_name.as_deref() == Some("Alpha 助手")));

        // Bot 发言 @主人 应写入结构化 mentions
        let sent = mgr
            .send_message(
                &detail.room.id,
                "bot",
                "alpha",
                "@主人 方案已就绪，请帮忙确认。",
                0,
                None,
                false,
            )
            .await
            .unwrap();
        assert!(mention_refs_include_owner(&sent.posted.mentions));

        // 回声抑制登记与命中
        assert!(!mgr.is_known_outbound_message("om_out_1").await);
        mgr.record_outbound_message("om_out_1").await;
        assert!(mgr.is_known_outbound_message("om_out_1").await);

        // 超过 max_bot_hops 必须硬拒绝并记录系统收敛提示（且 @主人 提醒）
        let err = mgr
            .delegate_bot(&detail.room.id, "alpha", "beta", "继续接力", 2)
            .await
            .unwrap_err();
        assert!(err.contains("防循环保护"));
        let msgs = mgr.list_messages(&detail.room.id, 10).unwrap();
        assert!(msgs
            .iter()
            .any(|m| m.sender_id == "moderator" && mention_refs_include_owner(&m.mentions)));

        // 更新群共享黑板后应可立即读回最新内容
        let updated = mgr
            .update_blackboard(
                &detail.room.id,
                RoomBlackboard {
                    goal: "验证黑板在线更新".into(),
                    linked_workspace_id: Some("ws-demo".into()),
                    linked_flow_ids: vec!["flow-1".into(), "flow-2".into()],
                    notes: vec!["达成发布共识".into()],
                },
            )
            .unwrap();
        assert_eq!(updated.room.blackboard.goal, "验证黑板在线更新");
        assert_eq!(updated.room.blackboard.linked_flow_ids, vec!["flow-1", "flow-2"]);
        assert_eq!(updated.room.blackboard.notes, vec!["达成发布共识"]);

        // 校验英文别名大小写不敏感与 Markdown 粗体包裹的 @提及
        let (members, bot_configs, contact_names, accounts) =
            mgr.load_room_directory(&detail.room.id, &detail.room.created_at);
        assert_eq!(
            select_explicit_bot_mentions(&members, &bot_configs, &accounts, &[], "**@BETA** 请看下"),
            vec!["beta".to_string()]
        );

        // 校验 Bot 之间 A -> B -> A 可正常接力（不再被永久 visited 拦住），直到超过 max_bot_hops 才收敛
        let mut queue: VecDeque<RoomTriggerContext> = VecDeque::new();
        mgr.enqueue_bot_relay_targets(
            &detail.room,
            "alpha",
            &["beta".to_string()],
            &bot_configs,
            0,
            "@Beta 帮忙复核",
            None,
            &mut queue,
        )
        .await;
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].target_bot_id, "beta");
        assert_eq!(queue[0].hop_depth, 1);

        // 下一跳 B -> A (hop=1 -> hop=2 <= max_bot_hops=2) 仍可入队接力
        mgr.enqueue_bot_relay_targets(
            &detail.room,
            "beta",
            &["alpha".to_string()],
            &bot_configs,
            1,
            "@Alpha 复核完成",
            None,
            &mut queue,
        )
        .await;
        assert_eq!(queue.len(), 2);
        assert_eq!(queue[1].target_bot_id, "alpha");
        assert_eq!(queue[1].hop_depth, 2);

        // 校验续聊增量上下文：当 alpha 已有 room:<id> 持久会话时，只注入它上次发言后的新增消息
        let sess_path = bots.bot_dir("alpha").join("runtime").join("sessions.json");
        std::fs::create_dir_all(sess_path.parent().unwrap()).unwrap();
        let scope_key = format!("room:{}", detail.room.id);
        std::fs::write(
            &sess_path,
            serde_json::json!({ scope_key: "sid-alpha-001" }).to_string(),
        )
        .unwrap();
        let t0 = chrono::Utc::now() + chrono::Duration::seconds(10);
        store
            .insert_room_message(&RoomMessageRecord {
                id: "m-old".into(),
                room_id: detail.room.id.clone(),
                sender_kind: "human".into(),
                sender_id: "owner".into(),
                external_message_id: None,
                reply_to_id: None,
                hop_depth: 0,
                content: "这是很早之前的旧消息".into(),
                mentions: vec![],
                reactions: vec![],
                card_state_json: None,
                created_at: t0.to_rfc3339(),
            })
            .unwrap();
        store
            .insert_room_message(&RoomMessageRecord {
                id: "m-alpha-prev".into(),
                room_id: detail.room.id.clone(),
                sender_kind: "bot".into(),
                sender_id: "alpha".into(),
                external_message_id: None,
                reply_to_id: None,
                hop_depth: 0,
                content: "我上次的回复".into(),
                mentions: vec![],
                reactions: vec![],
                card_state_json: None,
                created_at: (t0 + chrono::Duration::seconds(1)).to_rfc3339(),
            })
            .unwrap();
        store
            .insert_room_message(&RoomMessageRecord {
                id: "m-beta-new".into(),
                room_id: detail.room.id.clone(),
                sender_kind: "bot".into(),
                sender_id: "beta".into(),
                external_message_id: None,
                reply_to_id: None,
                hop_depth: 1,
                content: "这是 alpha 上次发言后的新增讨论".into(),
                mentions: vec![],
                reactions: vec![],
                card_state_json: None,
                created_at: (t0 + chrono::Duration::seconds(2)).to_rfc3339(),
            })
            .unwrap();
        store
            .insert_room_message(&RoomMessageRecord {
                id: "m-trigger".into(),
                room_id: detail.room.id.clone(),
                sender_kind: "human".into(),
                sender_id: "owner".into(),
                external_message_id: None,
                reply_to_id: None,
                hop_depth: 0,
                content: "@Alpha 继续跟进".into(),
                mentions: vec![],
                reactions: vec![],
                card_state_json: None,
                created_at: (t0 + chrono::Duration::seconds(3)).to_rfc3339(),
            })
            .unwrap();

        let inc_prompt = mgr.build_room_context_prompt(
            &updated.room,
            &members,
            &bot_configs,
            &contact_names,
            "alpha",
            "message",
            None,
            Some("主人"),
            0,
            "@Alpha 继续跟进",
            Some("m-trigger"),
        );
        assert!(!inc_prompt.contains("这是很早之前的旧消息"));
        assert!(!inc_prompt.contains("群聊协作规范"));
        assert!(inc_prompt.contains("这是 alpha 上次发言后的新增讨论"));
        assert_eq!(inc_prompt.matches("@Alpha 继续跟进").count(), 1);

        // 校验防重复投递辅助函数：只命中 prev_last_id 之后同 Bot 主动写入的消息
        let all_msgs = store.list_room_messages(&detail.room.id, 30).unwrap();
        assert!(find_bot_self_posted_after(&all_msgs, Some("m-trigger"), "alpha").is_none());
        assert!(find_bot_self_posted_after(&all_msgs, Some("m-old"), "alpha")
            .is_some_and(|m| m.id == "m-alpha-prev"));
        assert!(find_bot_self_posted_after(&all_msgs, Some("m-alpha-prev"), "alpha").is_none());
        assert!(find_bot_self_posted_after(&all_msgs, Some("m-alpha-prev"), "beta")
            .is_some_and(|m| m.id == "m-beta-new"));
    }

    #[tokio::test]
    async fn cross_host_room_member_routes_via_remote_invoker_and_never_falls_back() {
        struct MockRemoteInvoker {
            reply: Result<String, String>,
            captured: Arc<tokio::sync::Mutex<Vec<(String, String, String, String, Option<String>)>>>,
        }

        #[async_trait::async_trait]
        impl RemoteBotInvoker for MockRemoteInvoker {
            async fn invoke_remote_bot(
                &self,
                host_id: &str,
                bot_id: &str,
                scope: &str,
                prompt: &str,
                display_message: Option<&str>,
            ) -> Result<String, String> {
                self.captured.lock().await.push((
                    host_id.to_string(),
                    bot_id.to_string(),
                    scope.to_string(),
                    prompt.to_string(),
                    display_message.map(ToString::to_string),
                ));
                self.reply.clone()
            }
        }

        // 畸形复合成员 ID 必须被拒绝（含空侧、前导 `-`、换行与 Shell 元字符）
        assert!(parse_room_bot_member_id("::ops").is_err());
        assert!(parse_room_bot_member_id("ssh:dev::").is_err());
        assert!(parse_room_bot_member_id("-oProxyCommand=id::ops").is_err());
        assert!(parse_room_bot_member_id("ssh:dev;rm -rf /::ops").is_err());
        assert!(parse_room_bot_member_id("ssh:dev\nwhoami::ops").is_err());
        assert_eq!(
            parse_room_bot_member_id("local-bot").unwrap(),
            ("local".to_string(), "local-bot".to_string())
        );
        assert_eq!(
            parse_room_bot_member_id("ssh:prod-dev::ops-bot").unwrap(),
            ("ssh:prod-dev".to_string(), "ops-bot".to_string())
        );

        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("cross-room.db")).unwrap();
        let bots = Arc::new(BotManager::new(dir.path().join("bots"), store.clone()).unwrap());
        let zpf_rt = dir.path().join("zpf_rt");
        let builtins = dir.path().join("builtins");
        std::fs::create_dir_all(&zpf_rt).unwrap();
        std::fs::create_dir_all(&builtins).unwrap();
        let zpf_host = Arc::new(
            ZeroFlowZpfHost::boot_with_options(
                &zpf_rt,
                &builtins,
                zf_host::HostBootOptions {
                    market_dir: Some(dir.path().join("market")),
                    plugins_dir: Some(dir.path().join("plugins")),
                    bundled_plugins_dir: None,
                    autoload_dynamic_plugins: false,
                },
                &[],
            )
            .await
            .unwrap(),
        );
        let mgr = RoomManager::new(store.clone(), Arc::clone(&bots), zpf_host);
        bots.create_bot(crate::registry::CreateBotInput {
            id: "alpha".into(),
            name: "本机协调助手".into(),
            ..Default::default()
        })
        .unwrap();

        let mut display_names = HashMap::new();
        display_names.insert("ssh:prod-dev::ops-bot".into(), "远端运维助手".into());
        let detail = mgr
            .create_room(CreateRoomInput {
                name: "跨机联调群".into(),
                bot_ids: vec!["alpha".into(), "ssh:prod-dev::ops-bot".into()],
                bot_display_names: display_names,
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(detail.members.iter().any(|m| {
            m.member_kind == "bot"
                && m.member_id == "ssh:prod-dev::ops-bot"
                && m.display_name.as_deref() == Some("远端运维助手")
        }));

        // 1. 未注入 invoker 时必须报错并写入系统错误消息，绝不回退本机
        let sent_no_invoker = mgr
            .send_message(
                &detail.room.id,
                "human",
                "owner",
                "@远端运维助手 检查远端服务",
                0,
                None,
                true,
            )
            .await
            .unwrap();
        assert!(sent_no_invoker.bot_replies.is_empty());
        let msgs_after_missing = mgr.list_messages(&detail.room.id, 20).unwrap();
        assert!(msgs_after_missing
            .iter()
            .any(|m| m.sender_kind == "system" && m.sender_id == "error" && m.content.contains("未注入跨机助手调用器")));

        // 2. 注入 mock invoker 后透明路由至远端主机并落库复合 sender_id
        let captured = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        mgr.set_remote_bot_invoker(Arc::new(MockRemoteInvoker {
            reply: Ok("远端服务健康，CPU 占用 18%".into()),
            captured: Arc::clone(&captured),
        }))
        .await;

        let sent_ok = mgr
            .send_message(
                &detail.room.id,
                "human",
                "owner",
                "@ops-bot@ssh:prod-dev 汇报当前负载",
                0,
                None,
                true,
            )
            .await
            .unwrap();
        assert_eq!(sent_ok.bot_replies.len(), 1);
        assert_eq!(sent_ok.bot_replies[0].sender_id, "ssh:prod-dev::ops-bot");
        assert!(sent_ok.bot_replies[0].content.contains("CPU 占用 18%"));
        let calls = captured.lock().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "ssh:prod-dev");
        assert_eq!(calls[0].1, "ops-bot");
        assert_eq!(calls[0].2, format!("room:{}", detail.room.id));
        assert!(calls[0].3.contains("汇报当前负载"));
        assert!(
            calls[0]
                .4
                .as_deref()
                .is_some_and(|dm| dm.contains("[群聊 · 跨机联调群]") && dm.contains("汇报当前负载")),
            "display_message 必须透传精简群聊文本: {:?}",
            calls[0].4
        );
        drop(calls);

        // 2.5 验证 invite_members 邀请远端成员时持久化 bot_display_names
        let mut invite_names = HashMap::new();
        invite_names.insert("pair:gpu-01::trainer".into(), "GPU 训练助手".into());
        let after_invite = mgr
            .invite_members(
                &detail.room.id,
                &["pair:gpu-01::trainer".into()],
                &[],
                Some(&invite_names),
            )
            .await
            .unwrap();
        assert!(after_invite.members.iter().any(|m| {
            m.member_kind == "bot"
                && m.member_id == "pair:gpu-01::trainer"
                && m.display_name.as_deref() == Some("GPU 训练助手")
        }));

        // 3. 远端离线报错时记录错误条，绝不回退本机
        mgr.set_remote_bot_invoker(Arc::new(MockRemoteInvoker {
            reply: Err("HOST_OFFLINE: 远端主机未连接".into()),
            captured: Arc::clone(&captured),
        }))
        .await;
        let sent_offline = mgr
            .send_message(
                &detail.room.id,
                "human",
                "owner",
                "@远端运维助手 再查一次",
                0,
                None,
                true,
            )
            .await
            .unwrap();
        assert!(sent_offline.bot_replies.is_empty());
        let msgs_offline = mgr.list_messages(&detail.room.id, 30).unwrap();
        assert!(msgs_offline
            .iter()
            .any(|m| m.sender_kind == "system" && m.sender_id == "error" && m.content.contains("HOST_OFFLINE")));
    }
}

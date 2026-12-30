//! `RoomManager` / `RoomModerator`：站内多 Bot 协作群聊、飞书真实拉群双向桥接、
//! 全局入站汇聚去重、回声抑制、显式委托与 `max_bot_hops` 防循环调度器。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use uuid::Uuid;
use zf_contracts::bot::{
    ActionItemRecord, AutonomyDecision, BotConfig, CollaborationRoomRecord, RiskLevel,
    RoomBlackboard, RoomMemberRecord, RoomMessageRecord,
};
use zf_contracts::zeroflow_channel::types::{InboundEvent, MentionTarget};
use zf_host::ZeroFlowZpfHost;
use zf_store::{ActionItemFilter, ChannelAccountRecord, Store};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::executor::{run_bot_turn, BotTurnRequest};
use crate::policy::BotPolicyGuard;
use crate::registry::BotManager;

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
}

impl RoomManager {
    pub fn new(store: Store, bots: Arc<BotManager>, zpf_host: Arc<ZeroFlowZpfHost>) -> Self {
        Self {
            store,
            bots,
            zpf_host,
            outbound_msg_ids: RwLock::new(HashSet::new()),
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

    /// 创建协作群聊；当传入 `external_account_id` 时同步拉起真实飞书群并邀请其他成员机器人。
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

        // 若需要真实拉起外部飞书群，收集各成员 Bot 对应的飞书 app_id
        let mut external_channel_kind: Option<String> = None;
        let mut external_account_id: Option<String> = None;
        let mut external_chat_id: Option<String> = None;
        let mut partial_warning: Option<String> = None;

        // 预加载机器人配置与绑定账号
        let accounts = self.store.list_channel_accounts().unwrap_or_default();
        let acc_map: HashMap<String, ChannelAccountRecord> =
            accounts.into_iter().map(|a| (a.id.clone(), a)).collect();

        let mut member_records: Vec<RoomMemberRecord> = Vec::new();
        let mut other_bot_app_ids: Vec<String> = Vec::new();

        for bid in &input.bot_ids {
            let b_trim = bid.trim();
            if b_trim.is_empty() {
                continue;
            }
            let cfg = self.bots.get_bot_config(b_trim)?;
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

            member_records.push(RoomMemberRecord {
                room_id: room_id.clone(),
                member_kind: "bot".into(),
                member_id: cfg.id,
                external_id: ext_id,
                bound_account_id: bound_acc,
                joined_at: now.clone(),
            });
        }

        for uid in &input.member_ids {
            let u_trim = uid.trim();
            if u_trim.is_empty() {
                continue;
            }
            member_records.push(RoomMemberRecord {
                room_id: room_id.clone(),
                member_kind: "human".into(),
                member_id: u_trim.to_string(),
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

            // 若有主 Bot，则走 BotPolicyGuard 记录审计（绝不绕过护栏）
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

                    // 向新建飞书群发送开场置顶说明卡片
                    let opening = format!(
                        "【ZeroFlow 协作群已创建】\n主题：{}\n目标：{}\n关联工作流：{}\n成员助手：{}",
                        input.name.trim(),
                        if input.goal.trim().is_empty() { "（未指定）" } else { input.goal.trim() },
                        if linked_flow_ids.is_empty() { "（未绑定）".to_string() } else { linked_flow_ids.join(", ") },
                        input.bot_ids.join(", "),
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
        };
        self.store
            .upsert_room(&room)
            .map_err(|e| format!("保存协作群聊失败: {e}"))?;
        for m in &member_records {
            let _ = self.store.upsert_room_member(m);
        }

        // 记录系统开场消息（若有外部建群警告一并留痕）
        let sys_text = if let Some(w) = partial_warning {
            format!("群聊「{}」已建立。提示：{w}", room.name)
        } else {
            format!("群聊「{}」已建立。", room.name)
        };
        let _ = self.store.insert_room_message(&RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room_id.clone(),
            sender_kind: "system".into(),
            sender_id: "system".into(),
            external_message_id: None,
            reply_to_id: None,
            hop_depth: 0,
            content: sys_text,
            card_state_json: None,
            created_at: now,
        });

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
        let members = self.store.list_room_members(room_id).unwrap_or_default();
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

    pub async fn invite_members(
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
            let cfg = self.bots.get_bot_config(b_trim)?;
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

    /// 在群内发送消息（人类发言默认触发路由到的群内 Bot 回复；Bot 发言优先用各自飞书账号同步外部群）。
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
        let room = self
            .store
            .get_room(room_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("群聊 `{room_id}` 不存在"))?;
        if room.archived {
            return Err(format!("群聊 `{room_id}` 已归档，不能继续发言"));
        }

        let mut posted = RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room_id.to_string(),
            sender_kind: sender_kind.to_string(),
            sender_id: sender_id.to_string(),
            external_message_id: external_message_id.clone(),
            reply_to_id: None,
            hop_depth,
            content: text.to_string(),
            card_state_json: None,
            created_at: Utc::now().to_rfc3339(),
        };

        // 如果是 Bot 发言且桥接了外部飞书群，则优先用该 Bot 绑定的专属飞书账号发送（独立头像）
        if sender_kind == "bot" && external_message_id.is_none() {
            if let Some(ext_mid) = self.mirror_bot_message_to_external(&room, sender_id, text).await {
                posted.external_message_id = Some(ext_mid);
            }
        }
        self.store
            .insert_room_message(&posted)
            .map_err(|e| format!("写入群消息失败: {e}"))?;

        let mut bot_replies = Vec::new();
        if trigger_bots && sender_kind == "human" {
            let targets = self.resolve_targets_for_room(&room, &[], text, false);
            for target_bot_id in targets {
                if let Ok(reply_msg) = self
                    .invoke_bot_in_room(&room, &target_bot_id, text, 0, Some(posted.id.clone()))
                    .await
                {
                    bot_replies.push(reply_msg);
                }
            }
        }

        Ok(RoomSendResult {
            posted,
            bot_replies,
        })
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
        let from_cfg = self.bots.get_bot_config(from_bot_id)?;
        let target_cfg = self.bots.get_bot_config(target_bot_id)?;

        if !from_cfg.group_policy.allow_delegate_out {
            return Err(format!("Bot `{from_bot_id}` 的 group_policy.allow_delegate_out 已关闭"));
        }
        if !target_cfg.group_policy.allow_delegate_in {
            return Err(format!("Bot `{target_bot_id}` 的 group_policy.allow_delegate_in 已关闭"));
        }

        let next_hop = current_hop_depth + 1;
        let max_allowed = room.max_bot_hops.min(target_cfg.group_policy.max_bot_hops);
        if next_hop > max_allowed {
            let notice = format!(
                "已触发防循环保护：Bot `{from_bot_id}` → `{target_bot_id}` 委托深度（{next_hop}）超出上限（{max_allowed}），已收敛交回人类处理。"
            );
            let _ = self.store.insert_room_message(&RoomMessageRecord {
                id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
                room_id: room_id.to_string(),
                sender_kind: "system".into(),
                sender_id: "moderator".into(),
                external_message_id: None,
                reply_to_id: None,
                hop_depth: next_hop,
                content: notice.clone(),
                card_state_json: None,
                created_at: Utc::now().to_rfc3339(),
            });
            return Err(notice);
        }

        let prompt = format!("来自群内助手 `{from_bot_id}` 的委托（hop={next_hop}）：\n{brief}");
        let reply_message = self
            .invoke_bot_in_room(&room, target_bot_id, &prompt, next_hop, None)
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
            card_state_json: None,
            created_at: Utc::now().to_rfc3339(),
        };
        self.store
            .insert_room_message(&posted)
            .map_err(|e| e.to_string())?;

        let targets = self.resolve_targets_for_room(room, &ev.mentions, &ev.text, true);
        for bot_id in targets {
            let _ = self
                .invoke_bot_in_room(room, &bot_id, &ev.text, 0, Some(posted.id.clone()))
                .await;
        }
        Ok(())
    }

    async fn invoke_bot_in_room(
        &self,
        room: &CollaborationRoomRecord,
        bot_id: &str,
        trigger_text: &str,
        hop_depth: u32,
        reply_to_id: Option<String>,
    ) -> Result<RoomMessageRecord, String> {
        let context_prompt = self.build_room_context_prompt(room, trigger_text);
        let resp = run_bot_turn(
            &self.zpf_host,
            &self.store,
            &self.bots,
            BotTurnRequest {
                bot_id: bot_id.to_string(),
                message: context_prompt,
                session_scope: format!("room:{}", room.id),
                profile: Some("group_triage".into()),
            },
        )
        .await?;

        let ext_mid = self
            .mirror_bot_message_to_external(room, bot_id, &resp.reply)
            .await;

        let msg = RoomMessageRecord {
            id: format!("msg-{}", &Uuid::new_v4().simple().to_string()[..10]),
            room_id: room.id.clone(),
            sender_kind: "bot".into(),
            sender_id: bot_id.to_string(),
            external_message_id: ext_mid,
            reply_to_id,
            hop_depth,
            content: resp.reply,
            card_state_json: None,
            created_at: Utc::now().to_rfc3339(),
        };
        self.store
            .insert_room_message(&msg)
            .map_err(|e| format!("写入 Bot 群回复失败: {e}"))?;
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

    fn build_room_context_prompt(&self, room: &CollaborationRoomRecord, trigger_text: &str) -> String {
        let mut buf = format!(
            "你正在协作群聊「{}」（room_id={}）中参与讨论。\n",
            room.name, room.id
        );
        if !room.blackboard.goal.trim().is_empty() {
            buf.push_str(&format!("- 群目标：{}\n", room.blackboard.goal.trim()));
        }
        if !room.blackboard.linked_flow_ids.is_empty() {
            buf.push_str(&format!(
                "- 关联工作流：{}\n",
                room.blackboard.linked_flow_ids.join(", ")
            ));
        }
        let recent = self.store.list_room_messages(&room.id, 10).unwrap_or_default();
        if !recent.is_empty() {
            buf.push_str("\n## 近期群聊上下文\n");
            for m in recent {
                buf.push_str(&format!("[{}:{}] {}\n", m.sender_kind, m.sender_id, m.content));
            }
        }
        buf.push_str(&format!("\n## 当前需回应的消息\n{trigger_text}"));
        buf
    }

    fn resolve_targets_for_room(
        &self,
        room: &CollaborationRoomRecord,
        mentions: &[MentionTarget],
        text: &str,
        is_external: bool,
    ) -> Vec<String> {
        let members = self.store.list_room_members(&room.id).unwrap_or_default();
        let mut bot_configs: HashMap<String, BotConfig> = HashMap::new();
        for m in &members {
            if m.member_kind == "bot" {
                if let Ok(cfg) = self.bots.get_bot_config(&m.member_id) {
                    if cfg.enabled {
                        bot_configs.insert(cfg.id.clone(), cfg);
                    }
                }
            }
        }
        let accounts: HashMap<String, ChannelAccountRecord> = self
            .store
            .list_channel_accounts()
            .unwrap_or_default()
            .into_iter()
            .map(|a| (a.id.clone(), a))
            .collect();
        select_target_bots(room, &members, &bot_configs, &accounts, mentions, text, is_external)
    }
}

/// 纯函数：根据 `@all` 过滤、显式 `@mention` 与主 Bot 策略精准选择本条消息的响应 Bot，杜绝群起抢答。
pub fn select_target_bots(
    room: &CollaborationRoomRecord,
    members: &[RoomMemberRecord],
    bot_configs: &HashMap<String, BotConfig>,
    accounts: &HashMap<String, ChannelAccountRecord>,
    mentions: &[MentionTarget],
    text: &str,
    _is_external: bool,
) -> Vec<String> {
    // 1. 若仅 @所有人，直接忽略，避免广播消息误唤醒全部机器人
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

    // 2. 精确匹配外部平台的 @mention（通过 bot_external_id 或显示名）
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
            let hit_name = mention
                .name
                .as_deref()
                .is_some_and(|n| {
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

    // 3. 文本内显式 `@bot_id` 或 `@Bot名称` 匹配（站内与飞书通用兜底）
    for m in &bot_members {
        if let Some(cfg) = bot_configs.get(&m.member_id) {
            if text.contains(&format!("@{}", cfg.id)) || text.contains(&format!("@{}", cfg.name)) {
                matched.push(cfg.id.clone());
            }
        }
    }
    if !matched.is_empty() {
        return matched;
    }

    // 4. 未显式点名时：只路由给主 Bot 或首个 `respond_when == "open"` 的 Bot，禁止群起抢答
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
        };
        let members = vec![
            RoomMemberRecord {
                room_id: "r1".into(),
                member_kind: "bot".into(),
                member_id: "bot-a".into(),
                external_id: Some("ou_a".into()),
                bound_account_id: Some("acc-a".into()),
                joined_at: now.clone(),
            },
            RoomMemberRecord {
                room_id: "r1".into(),
                member_kind: "bot".into(),
                member_id: "bot-b".into(),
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

        // 文本 @bot-a 只命中 bot-a
        assert_eq!(
            select_target_bots(&room, &members, &cfgs, &accs, &[], "@bot-a 总结一下", false),
            vec!["bot-a".to_string()]
        );

        // 未点名时只路由给 primary_bot_id
        assert_eq!(
            select_target_bots(&room, &members, &cfgs, &accs, &[], "今天进度如何", false),
            vec!["bot-a".to_string()]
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
            name: "Alpha".into(),
            ..Default::default()
        })
        .unwrap();
        bots.create_bot(crate::registry::CreateBotInput {
            id: "beta".into(),
            name: "Beta".into(),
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

        // 回声抑制登记与命中
        assert!(!mgr.is_known_outbound_message("om_out_1").await);
        mgr.record_outbound_message("om_out_1").await;
        assert!(mgr.is_known_outbound_message("om_out_1").await);

        // 超过 max_bot_hops 必须硬拒绝并记录系统收敛提示
        let err = mgr
            .delegate_bot(&detail.room.id, "alpha", "beta", "继续接力", 2)
            .await
            .unwrap_err();
        assert!(err.contains("防循环保护"));
        let msgs = mgr.list_messages(&detail.room.id, 10).unwrap();
        assert!(msgs.iter().any(|m| m.sender_id == "moderator"));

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
    }
}

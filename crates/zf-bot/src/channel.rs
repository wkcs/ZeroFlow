//! `ChannelGateway`：多外部 IM 通道账号连接池、安全配对门禁、入站全局去重路由与审批卡片双端同步闭环。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};
use uuid::Uuid;
use zf_contracts::bot::{DmPolicy, GroupAccessPolicy};
use zf_contracts::model::{ApprovalPayload, ApprovalVerdict};
use zf_contracts::zeroflow_channel::types::{ChatKind, InboundEvent, UserSummary};
use zf_host::ZeroFlowZpfHost;
use zf_store::{
    ApprovalRecord, ChannelAccountRecord, ChannelContactRecord, ChannelPairingRecord, Store,
};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::executor::{run_bot_turn_with_delta, BotDeltaCallback, BotTurnRequest};
use crate::registry::BotManager;
use crate::room::RoomManager;
use crate::secrets::{SecretVault, VAULT_SECRET_PREFIX};

/// IM 通道插件支持的区域选项（供前端动态渲染下拉）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelRegionOption {
    pub value: String,
    pub label: String,
}

/// 已发现的 IM 通道插件描述符（完全由 `zeroflow:channel@1.0.0` 插件动态驱动，不硬编码特定平台）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPluginInfo {
    pub plugin_id: String,
    pub kind: String,
    pub display_name: String,
    pub description: String,
    pub loaded: bool,
    pub state: String,
    pub app_id_label: String,
    pub app_id_placeholder: String,
    pub secret_label: String,
    pub secret_placeholder: String,
    pub regions: Vec<ChannelRegionOption>,
}

/// 新增或更新外部通道账号的输入载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertChannelAccountInput {
    pub id: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    pub display_name: String,
    #[serde(default = "default_region")]
    pub region: String,
    #[serde(default = "default_transport")]
    pub transport: String,
    pub app_id: String,
    /// 可选密钥引用（例如 `env:VAR_NAME` 或 `vault:<key>`）；留空时由 `app_secret` 加密托管或保留原有密钥。
    #[serde(default)]
    pub secret_ref: String,
    /// 直接传入的明文密钥：写入后立即通过 `SecretVault`（AES-256-GCM）加密落盘，绝不写入 SQLite。
    #[serde(default)]
    pub app_secret: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_kind() -> String {
    "feishu".to_string()
}

fn default_region() -> String {
    "feishu".to_string()
}

fn default_transport() -> String {
    "websocket".to_string()
}

fn default_true() -> bool {
    true
}

/// 飞书交互卡片按钮点击后解析出的审批裁决请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedCardApprovalAction {
    pub flow_id: String,
    pub approval_id: String,
    pub action: String, // "approve" | "reject" | "option"
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option_label: Option<String>,
}

/// 审批提交回调（由 `WorkbenchBackend` 注入，避免 `zf-bot` 循环依赖 `zf-workbench`）。
#[async_trait]
pub trait ApprovalSubmitCallback: Send + Sync {
    async fn submit_approval(
        &self,
        flow_id: &str,
        approval_id: &str,
        verdict: ApprovalVerdict,
        actor: &str,
    ) -> Result<(), String>;
}

/// 已投递到外部 IM 通道的审批卡片追踪信息（用于桌面端/飞书双端同步原地更新）。
#[derive(Debug, Clone)]
struct SentApprovalCard {
    account_id: String,
    channel_kind: String,
    message_id: String,
    title: String,
    summary: String,
}

struct ActiveChannelSession {
    /// 每次建立连接分配单调递增代次，防止旧监听任务退出时误覆写新连接状态。
    generation: u64,
    cancel_task: tokio::task::JoinHandle<()>,
}

/// 宿主事件广播回调（将入站消息更新与流式思考推送给桌面端 UI）。
pub type ChannelEventEmitter = Arc<dyn Fn(&str, serde_json::Value) + Send + Sync>;

/// 多通道账号长连接网关（按 `account_id` 完全隔离，单账号异常互不影响）。
pub struct ChannelGateway {
    store: Store,
    bots: Arc<BotManager>,
    zpf_host: Arc<ZeroFlowZpfHost>,
    secrets: SecretVault,
    next_session_gen: AtomicU64,
    sessions: RwLock<HashMap<String, ActiveChannelSession>>,
    /// 记录 `approval_id -> 已发送的外部卡片列表`，用于双端同步原地更新。
    sent_cards: RwLock<HashMap<String, Vec<SentApprovalCard>>>,
    approval_cb: RwLock<Option<Arc<dyn ApprovalSubmitCallback>>>,
    event_emitter: RwLock<Option<ChannelEventEmitter>>,
    /// 每个 `(channel_kind, chat_id)` 一把异步锁，保证入站消息 FIFO 串行处理。
    chat_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    rooms: RwLock<Option<Arc<RoomManager>>>,
}

impl ChannelGateway {
    pub fn new(store: Store, bots: Arc<BotManager>, zpf_host: Arc<ZeroFlowZpfHost>) -> Self {
        let secrets_dir = bots
            .bots_root()
            .parent()
            .unwrap_or_else(|| bots.bots_root())
            .join("secrets");
        Self {
            store,
            bots,
            zpf_host,
            secrets: SecretVault::new(secrets_dir),
            next_session_gen: AtomicU64::new(1),
            sessions: RwLock::new(HashMap::new()),
            sent_cards: RwLock::new(HashMap::new()),
            approval_cb: RwLock::new(None),
            event_emitter: RwLock::new(None),
            chat_locks: Mutex::new(HashMap::new()),
            rooms: RwLock::new(None),
        }
    }

    pub async fn set_event_emitter(&self, emitter: ChannelEventEmitter) {
        *self.event_emitter.write().await = Some(emitter);
    }

    pub fn secrets(&self) -> &SecretVault {
        &self.secrets
    }

    /// 列出宿主中已发现的全部 `category == "channel"` 插件描述符（彻底解耦特定 IM 平台）。
    pub fn list_channel_plugins(&self) -> Vec<ChannelPluginInfo> {
        let mut out = Vec::new();
        for p in self.zpf_host.list_plugins() {
            if p.category != "channel" {
                continue;
            }
            let kind = p
                .attributes
                .get("channel")
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| p.name.clone());
            let display_name = p
                .attributes
                .get("display_name")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| kind.clone());
            let (def_id_label, def_id_ph, def_sec_label, def_sec_ph, def_regions) = match kind.as_str() {
                "feishu" => (
                    "App ID",
                    "cli_xxxxxxxxxx",
                    "App Secret",
                    "粘贴飞书 App Secret",
                    vec![
                        ChannelRegionOption {
                            value: "feishu".into(),
                            label: "飞书（中国大陆）".into(),
                        },
                        ChannelRegionOption {
                            value: "lark".into(),
                            label: "Lark（国际版）".into(),
                        },
                    ],
                ),
                "dingtalk" => (
                    "Client ID / AppKey",
                    "dingxxxxxxxx",
                    "Client Secret / AppSecret",
                    "粘贴钉钉密钥",
                    vec![ChannelRegionOption {
                        value: "default".into(),
                        label: "默认区域".into(),
                    }],
                ),
                "wecom" => (
                    "Corp ID / Bot ID",
                    "wwxxxxxxxx",
                    "Secret / Token",
                    "粘贴企业微信密钥",
                    vec![ChannelRegionOption {
                        value: "default".into(),
                        label: "默认区域".into(),
                    }],
                ),
                _ => (
                    "App ID / Bot ID",
                    "输入通道应用或机器人 ID",
                    "App Secret / Token",
                    "粘贴通道密钥（ZeroFlow 自动加密保存）",
                    vec![ChannelRegionOption {
                        value: "default".into(),
                        label: "默认区域".into(),
                    }],
                ),
            };
            let regions = p
                .attributes
                .get("regions")
                .map(|raw| {
                    raw.split(',')
                        .filter_map(|item| {
                            let t = item.trim();
                            if t.is_empty() {
                                return None;
                            }
                            let (v, l) = t.split_once(':').unwrap_or((t, t));
                            Some(ChannelRegionOption {
                                value: v.trim().to_string(),
                                label: l.trim().to_string(),
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|v| !v.is_empty())
                .unwrap_or(def_regions);

            out.push(ChannelPluginInfo {
                plugin_id: p.name.clone(),
                kind,
                display_name,
                description: p.description.clone(),
                loaded: p.loaded,
                state: p.state.clone(),
                app_id_label: p
                    .attributes
                    .get("app_id_label")
                    .cloned()
                    .unwrap_or_else(|| def_id_label.into()),
                app_id_placeholder: p
                    .attributes
                    .get("app_id_placeholder")
                    .cloned()
                    .unwrap_or_else(|| def_id_ph.into()),
                secret_label: p
                    .attributes
                    .get("secret_label")
                    .cloned()
                    .unwrap_or_else(|| def_sec_label.into()),
                secret_placeholder: p
                    .attributes
                    .get("secret_placeholder")
                    .cloned()
                    .unwrap_or_else(|| def_sec_ph.into()),
                regions,
            });
        }
        out
    }

    pub async fn set_room_manager(&self, rooms: Arc<RoomManager>) {
        *self.rooms.write().await = Some(rooms);
    }

    pub async fn set_approval_callback(&self, cb: Arc<dyn ApprovalSubmitCallback>) {
        *self.approval_cb.write().await = Some(cb);
    }

    async fn chat_lock(&self, key: &str) -> Arc<Mutex<()>> {
        let mut map = self.chat_locks.lock().await;
        map.entry(key.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// 生成传递给通道插件的账号配置 JSON；对 `vault:` 引用仅在内存中解密，不落盘、不回传前端。
    fn account_config_json(&self, acc: &ChannelAccountRecord) -> Result<String, String> {
        let mut obj = serde_json::json!({
            "app_id": acc.app_id,
            "region": acc.region,
        });
        if acc.secret_ref.trim().starts_with(VAULT_SECRET_PREFIX) {
            let plaintext = self.secrets.resolve_ref(&acc.secret_ref)?;
            obj["app_secret"] = serde_json::Value::String(plaintext);
        } else {
            obj["secret_ref"] = serde_json::Value::String(acc.secret_ref.clone());
        }
        Ok(obj.to_string())
    }

    // ------------------------------------------------------------
    // 账号管理
    // ------------------------------------------------------------

    pub fn list_accounts(&self) -> Result<Vec<ChannelAccountRecord>, String> {
        self.store
            .list_channel_accounts()
            .map_err(|e| format!("查询通道账号列表失败: {e}"))
    }

    pub fn upsert_account(
        &self,
        input: UpsertChannelAccountInput,
    ) -> Result<ChannelAccountRecord, String> {
        let id = input.id.trim();
        if id.is_empty() {
            return Err("通道账号 ID 不能为空".into());
        }
        if input.app_id.trim().is_empty() {
            return Err("app_id 不能为空".into());
        }
        let existing = self
            .store
            .get_channel_account(id)
            .map_err(|e| format!("读取通道账号失败: {e}"))?;
        let resolved_secret_ref = if let Some(secret) = input
            .app_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            // 直接传入的 App Secret 写入 ZeroFlow 内置加密保险箱，数据库仅存不透明 vault: 引用
            self.secrets
                .set(&format!("channel:{id}:app_secret"), secret)?
        } else if !input.secret_ref.trim().is_empty() {
            input.secret_ref.trim().to_string()
        } else if let Some(prev) = existing
            .as_ref()
            .map(|e| e.secret_ref.trim())
            .filter(|s| !s.is_empty())
        {
            prev.to_string()
        } else {
            return Err("请填写通道密钥（将由 ZeroFlow 内置保险箱加密保存）".into());
        };
        let rec = ChannelAccountRecord {
            id: id.to_string(),
            kind: input.kind.trim().to_ascii_lowercase(),
            display_name: if input.display_name.trim().is_empty() {
                id.to_string()
            } else {
                input.display_name.trim().to_string()
            },
            region: input.region.trim().to_ascii_lowercase(),
            transport: input.transport.trim().to_ascii_lowercase(),
            app_id: input.app_id.trim().to_string(),
            secret_ref: resolved_secret_ref,
            bot_external_id: existing.as_ref().and_then(|e| e.bot_external_id.clone()),
            enabled: input.enabled,
            status: existing
                .as_ref()
                .map(|e| e.status.clone())
                .unwrap_or_else(|| "disconnected".into()),
            last_error: None,
            updated_at: Utc::now().to_rfc3339(),
            bound_bot_id: existing.as_ref().and_then(|e| e.bound_bot_id.clone()),
            bound_bot_name: existing.as_ref().and_then(|e| e.bound_bot_name.clone()),
        };
        self.store
            .upsert_channel_account(&rec)
            .map_err(|e| format!("保存通道账号失败: {e}"))?;
        Ok(rec)
    }

    pub async fn remove_account(&self, account_id: &str) -> Result<(), String> {
        let _ = self.disconnect_account(account_id).await;
        if let Ok(Some(existing)) = self.store.get_channel_account(account_id) {
            if let Some(vault_key) = existing
                .secret_ref
                .trim()
                .strip_prefix(VAULT_SECRET_PREFIX)
            {
                let _ = self.secrets.delete(vault_key);
            }
        }
        self.store
            .delete_channel_account(account_id)
            .map_err(|e| format!("删除通道账号失败: {e}"))
    }

    /// 调用通道插件探测凭据有效性，并回写 `bot_external_id` 与状态。
    pub async fn test_account(&self, account_id: &str) -> Result<ChannelAccountRecord, String> {
        let mut acc = self
            .store
            .get_channel_account(account_id)
            .map_err(|e| format!("读取通道账号失败: {e}"))?
            .ok_or_else(|| format!("通道账号 `{account_id}` 不存在"))?;
        let adapter = self
            .zpf_host
            .channel_adapter(&acc.kind)
            .map_err(|e| e.to_string())?;
        let cfg_json = self.account_config_json(&acc)?;
        match adapter
            .probe_account(acc.id.clone(), cfg_json, InvokeOpts::default())
            .await
        {
            Ok(WitResult::Ok(st)) => {
                acc.bot_external_id = st.bot_external_id;
                acc.last_error = None;
                acc.status = if self.sessions.read().await.contains_key(account_id) {
                    "connected".into()
                } else {
                    "ready".into()
                };
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                Ok(acc)
            }
            Ok(WitResult::Err(err)) => {
                acc.last_error = Some(err.clone());
                acc.status = "error".into();
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                Err(err)
            }
            Err(e) => {
                let msg = format!("调用通道插件探测失败: {e}");
                acc.last_error = Some(msg.clone());
                acc.status = "error".into();
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                Err(msg)
            }
        }
    }

    /// 为指定账号建立独立长连接，并启动入站事件路由任务。
    pub async fn connect_account(self: &Arc<Self>, account_id: &str) -> Result<ChannelAccountRecord, String> {
        let mut acc = self
            .store
            .get_channel_account(account_id)
            .map_err(|e| format!("读取通道账号失败: {e}"))?
            .ok_or_else(|| format!("通道账号 `{account_id}` 不存在"))?;

        // 若已存在旧连接先优雅断开
        let _ = self.disconnect_account(account_id).await;

        let adapter = self
            .zpf_host
            .channel_adapter(&acc.kind)
            .map_err(|e| e.to_string())?;
        let cfg_json = self.account_config_json(&acc)?;
        let session = match tokio::time::timeout(
            std::time::Duration::from_secs(20),
            adapter.connect(acc.id.clone(), cfg_json, InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(WitResult::Ok(s))) => s,
            Ok(Ok(WitResult::Err(err))) => {
                acc.status = "error".into();
                acc.last_error = Some(err.clone());
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                return Err(err);
            }
            Ok(Err(e)) => {
                let msg = format!("建立通道长连接失败: {e}");
                acc.status = "error".into();
                acc.last_error = Some(msg.clone());
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                return Err(msg);
            }
            Err(_) => {
                let msg = "建立通道长连接超时（20s）".to_string();
                acc.status = "error".into();
                acc.last_error = Some(msg.clone());
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                return Err(msg);
            }
        };

        if let Ok(st) = session.status(InvokeOpts::default()).await {
            if st.bot_external_id.is_some() {
                acc.bot_external_id = st.bot_external_id;
            }
        }

        let mut stream = match tokio::time::timeout(
            std::time::Duration::from_secs(20),
            session.events(InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                let msg = format!("打开通道事件流失败: {e}");
                let _ = session.disconnect(InvokeOpts::default()).await;
                acc.status = "error".into();
                acc.last_error = Some(msg.clone());
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                return Err(msg);
            }
            Err(_) => {
                let msg = "打开通道事件流超时（20s，请检查飞书长连接订阅与网络）".to_string();
                let _ = session.disconnect(InvokeOpts::default()).await;
                acc.status = "error".into();
                acc.last_error = Some(msg.clone());
                acc.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&acc);
                return Err(msg);
            }
        };

        acc.status = "connected".into();
        acc.last_error = None;
        acc.updated_at = Utc::now().to_rfc3339();
        let _ = self.store.upsert_channel_account(&acc);

        let gw = Arc::clone(self);
        let acc_id = acc.id.clone();
        let my_gen = self.next_session_gen.fetch_add(1, Ordering::Relaxed);
        let task = tokio::spawn(async move {
            while let Some(item) = stream.recv().await {
                if let Ok(ev) = item {
                    let gw_c = Arc::clone(&gw);
                    let err_acc_id = acc_id.clone();
                    tokio::spawn(async move {
                        if let Err(err) = gw_c.handle_inbound_event(ev).await {
                            eprintln!("[channel:{err_acc_id}] 处理入站消息失败: {err}");
                            if let Ok(Some(mut rec)) = gw_c.store.get_channel_account(&err_acc_id) {
                                rec.last_error = Some(err);
                                rec.updated_at = Utc::now().to_rfc3339();
                                let _ = gw_c.store.upsert_channel_account(&rec);
                            }
                        }
                    });
                }
            }
            let _ = session.disconnect(InvokeOpts::default()).await;
            // 仅当当前仍是同一代次连接时才移除记录并回写 disconnected，避免重连竞态覆盖新连接状态
            let mut should_mark_disconnected = false;
            {
                let mut sessions = gw.sessions.write().await;
                if matches!(sessions.get(&acc_id), Some(cur) if cur.generation == my_gen) {
                    sessions.remove(&acc_id);
                    should_mark_disconnected = true;
                }
            }
            if should_mark_disconnected {
                if let Ok(Some(mut rec)) = gw.store.get_channel_account(&acc_id) {
                    if rec.status == "connected" {
                        rec.status = "disconnected".into();
                        rec.updated_at = Utc::now().to_rfc3339();
                        let _ = gw.store.upsert_channel_account(&rec);
                    }
                }
            }
        });

        self.sessions.write().await.insert(
            acc.id.clone(),
            ActiveChannelSession {
                generation: my_gen,
                cancel_task: task,
            },
        );

        Ok(acc)
    }

    pub async fn disconnect_account(&self, account_id: &str) -> Result<(), String> {
        if let Some(active) = self.sessions.write().await.remove(account_id) {
            active.cancel_task.abort();
        }
        if let Ok(Some(mut acc)) = self.store.get_channel_account(account_id) {
            acc.status = "disconnected".into();
            acc.updated_at = Utc::now().to_rfc3339();
            let _ = self.store.upsert_channel_account(&acc);
        }
        Ok(())
    }

    pub async fn connect_enabled_accounts(self: &Arc<Self>) {
        if let Ok(accounts) = self.store.list_channel_accounts() {
            for acc in accounts {
                if acc.enabled {
                    let _ = self.connect_account(&acc.id).await;
                }
            }
        }
    }

    // ------------------------------------------------------------
    // 配对管理
    // ------------------------------------------------------------

    pub fn list_pairings(&self, pending_only: bool) -> Result<Vec<ChannelPairingRecord>, String> {
        self.store
            .list_channel_pairings(pending_only)
            .map_err(|e| format!("查询配对列表失败: {e}"))
    }

    pub fn resolve_pairing(
        &self,
        code: &str,
        approved: bool,
    ) -> Result<ChannelPairingRecord, String> {
        self.store
            .resolve_channel_pairing(code, approved)
            .map_err(|e| format!("处理配对请求失败: {e}"))
    }

    // ------------------------------------------------------------
    // 入站路由：去重 + 回声抑制 + 配对门禁 + 卡片回调
    // ------------------------------------------------------------

    pub async fn handle_inbound_event(&self, ev: InboundEvent) -> Result<(), String> {
        // 1. 过滤所有机器人自己发出的消息与已知己方出站消息 ID（防回声死循环）
        if ev.sender_is_bot {
            return Ok(());
        }
        // 无论访问策略为何，先记录真实互动联系人（供 Bot 主动联系时查询 open_id / chat_id）
        if !ev.sender_id.trim().is_empty() && !ev.chat_id.trim().is_empty() {
            let chat_kind_str = match ev.chat_kind {
                ChatKind::Direct => "direct",
                ChatKind::Group => "group",
                ChatKind::Thread => "thread",
            };
            let _ = self.store.upsert_channel_contact(&ChannelContactRecord {
                account_id: ev.account_id.clone(),
                external_user_id: ev.sender_id.clone(),
                external_chat_id: ev.chat_id.clone(),
                chat_kind: chat_kind_str.to_string(),
                display_name: ev.sender_name.clone().unwrap_or_default(),
                last_seen_at: Utc::now().to_rfc3339(),
            });
        }
        let rooms_opt = self.rooms.read().await.clone();
        if let (Some(rooms), Some(mid)) = (rooms_opt.as_ref(), ev.message_id.as_deref()) {
            if rooms.is_known_outbound_message(mid).await {
                return Ok(());
            }
        }

        // 2. 全局入站去重键（多机器人同群防重复触发）
        let dedup_id = ev
            .message_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&ev.event_id);
        let dedup_key = format!("{}:{}:{}", ev.channel_kind, ev.chat_id, dedup_id);
        let is_card = ev.card_action_json.is_some();
        let dedup_full = if is_card {
            format!("{dedup_key}:card:{}", ev.event_id)
        } else {
            dedup_key
        };
        let mentions_json = serde_json::to_string(
            &ev.mentions
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".into());
        let first = self
            .store
            .try_record_inbound_dedup(
                &dedup_full,
                &ev.channel_kind,
                &ev.chat_id,
                dedup_id,
                &ev.account_id,
                None,
                &mentions_json,
            )
            .unwrap_or(true);
        if !first {
            return Ok(());
        }

        // 3. 交互卡片回调优先走审批闭环
        if let Some(card_json) = ev.card_action_json.as_deref() {
            return self.handle_card_action(&ev, card_json).await;
        }

        // 4. 按群 `(channel_kind, chat_id)` FIFO 串行处理
        let lock = self
            .chat_lock(&format!("{}:{}", ev.channel_kind, ev.chat_id))
            .await;
        let _guard = lock.lock().await;

        // 4.5 若该外部群已桥接至本地 CollaborationRoom，则统一交由 RoomManager 调度（支持多飞书机器人同群）
        if matches!(ev.chat_kind, ChatKind::Group | ChatKind::Thread) {
            if let Some(rooms) = rooms_opt.as_ref() {
                if let Ok(Some(room)) = self
                    .store
                    .find_room_by_external_chat(&ev.channel_kind, &ev.chat_id)
                {
                    return rooms.handle_external_inbound_event(&room, &ev).await;
                }
            }
        }

        // 查找绑定了该 `account_id` 的启用 Bot
        let Some((bot_cfg, binding)) = self.find_bound_bot(&ev.account_id) else {
            return Ok(());
        };
        let acc = self
            .store
            .get_channel_account(&ev.account_id)
            .ok()
            .flatten();

        // 5. 访问门禁（私聊配对 / 群聊白名单 + @mention + 过滤 @all）
        match ev.chat_kind {
            ChatKind::Direct => match binding.dm_policy {
                DmPolicy::Disabled => return Ok(()),
                DmPolicy::Open => {}
                DmPolicy::Allowlist => {
                    if !binding.allowed_users.iter().any(|u| u == &ev.sender_id) {
                        return Ok(());
                    }
                }
                DmPolicy::Pairing => {
                    let allowed = binding.allowed_users.iter().any(|u| u == &ev.sender_id)
                        || self
                            .store
                            .is_channel_user_approved(&ev.account_id, &ev.sender_id)
                            .unwrap_or(false);
                    if !allowed {
                        let code = generate_pairing_code();
                        let now = Utc::now();
                        let _ = self.store.create_channel_pairing(&ChannelPairingRecord {
                            code: code.clone(),
                            account_id: ev.account_id.clone(),
                            external_user_id: ev.sender_id.clone(),
                            display_name: ev
                                .sender_name
                                .clone()
                                .unwrap_or_else(|| ev.sender_id.clone()),
                            status: "pending".into(),
                            expires_at: (now + ChronoDuration::hours(24)).to_rfc3339(),
                            created_at: now.to_rfc3339(),
                        });
                        let reply_text = format!(
                            "你好，首次私聊需要配对授权。\n你的配对码：{code}\n请在 ZeroFlow 桌面端「设置 → IM 通道与配对」中批准，或运行：\nzf channel pairing approve {code}"
                        );
                        let _ = self
                            .send_text_reply(&ev.channel_kind, &ev.account_id, &ev.chat_id, ev.message_id.as_deref(), &reply_text)
                            .await;
                        return Ok(());
                    }
                }
            },
            ChatKind::Group | ChatKind::Thread => {
                if !should_handle_group_message(
                    binding.group_policy,
                    &binding.allowed_chats,
                    binding.require_mention_in_group,
                    binding.ignore_mention_all,
                    &ev.chat_id,
                    acc.as_ref().and_then(|a| a.bot_external_id.as_deref()),
                    &ev.mentions,
                ) {
                    return Ok(());
                }
            }
        }

        // 6. 执行 Bot 对话并原路回复（同时向桌面端实时广播思考/工具增量与消息刷新事件）
        let session_scope = match ev.chat_kind {
            ChatKind::Direct => format!("dm:{}:{}", ev.channel_kind, ev.sender_id),
            ChatKind::Group => format!("group:{}:{}", ev.channel_kind, ev.chat_id),
            ChatKind::Thread => {
                // 话题消息优先按根消息 ID 隔离，确保同一群内的不同话题互不混排
                let tid = ev
                    .reply_to_message_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        ev.message_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("main");
                format!("thread:{}:{}:{}", ev.channel_kind, ev.chat_id, tid)
            }
        };
        let emitter_opt = self.event_emitter.read().await.clone();
        if let Some(ref em) = emitter_opt {
            em(
                "zeroflow://bot-messages-updated",
                serde_json::json!({
                    "bot_id": bot_cfg.id,
                    "session_scope": session_scope,
                }),
            );
        }
        let delta_cb: Option<BotDeltaCallback> = emitter_opt.as_ref().map(|em| {
            let em_c = Arc::clone(em);
            Arc::new(move |payload: serde_json::Value| {
                em_c("zeroflow://agent-delta", payload);
            }) as BotDeltaCallback
        });
        let resp = run_bot_turn_with_delta(
            &self.zpf_host,
            &self.store,
            &self.bots,
            BotTurnRequest {
                bot_id: bot_cfg.id.clone(),
                message: ev.text.clone(),
                session_scope: session_scope.clone(),
                profile: Some("interactive".into()),
                display_message: None,
                target_host_id: None,
            },
            delta_cb,
        )
        .await;
        if let Some(ref em) = emitter_opt {
            em(
                "zeroflow://bot-messages-updated",
                serde_json::json!({
                    "bot_id": bot_cfg.id,
                    "session_scope": session_scope,
                }),
            );
        }

        let reply_text = match resp {
            Ok(r) => r.reply,
            Err(e) => format!("处理消息时遇到错误：{e}"),
        };
        if let Err(err) = self
            .send_text_reply(
                &ev.channel_kind,
                &ev.account_id,
                &ev.chat_id,
                ev.message_id.as_deref(),
                &reply_text,
            )
            .await
        {
            eprintln!(
                "[channel:{}] 回复飞书消息失败（chat={}）: {err}",
                ev.account_id, ev.chat_id
            );
            if let Ok(Some(mut rec)) = self.store.get_channel_account(&ev.account_id) {
                rec.last_error = Some(format!("回复消息失败: {err}"));
                rec.updated_at = Utc::now().to_rfc3339();
                let _ = self.store.upsert_channel_account(&rec);
            }
            return Err(format!("回复消息失败: {err}"));
        }
        Ok(())
    }

    async fn handle_card_action(&self, ev: &InboundEvent, card_json: &str) -> Result<(), String> {
        let Some(parsed) = parse_approval_card_action(card_json) else {
            return Ok(());
        };
        let Some(cb) = self.approval_cb.read().await.clone() else {
            return Err("未挂载审批提交回调".into());
        };
        let verdict = match parsed.action.as_str() {
            "approve" => ApprovalVerdict::Approve {
                summary: Some(format!("已在飞书卡片中由 {} 批准", ev.sender_id)),
                resolve_open_blockers: false,
            },
            "reject" => ApprovalVerdict::Deny {
                reason: "已在飞书卡片中驳回".into(),
            },
            "option" => ApprovalVerdict::Answered {
                answers: serde_json::json!({
                    "selected": parsed.option_label.clone().unwrap_or_default(),
                    "source": "feishu_card",
                    "operator": ev.sender_id,
                }),
                notes: std::collections::BTreeMap::new(),
            },
            _ => return Ok(()),
        };

        let actor = format!("feishu:{}", ev.sender_id);
        let submit_res = cb
            .submit_approval(&parsed.flow_id, &parsed.approval_id, verdict, &actor)
            .await;
        match submit_res {
            Ok(()) => {
                let summary = match parsed.action.as_str() {
                    "approve" => format!("已由 {actor} 批准"),
                    "reject" => format!("已由 {actor} 驳回"),
                    _ => format!(
                        "已由 {actor} 选择「{}」",
                        parsed.option_label.unwrap_or_default()
                    ),
                };
                self.mark_approval_cards_resolved(&parsed.approval_id, &summary)
                    .await;
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// 确保目标账号在当前进程的通道插件客户端池中已初始化（无 daemon 的 CLI 直发也可无缝复用）。
    async fn ensure_account_client_ready(
        &self,
        account_id: &str,
    ) -> Result<ChannelAccountRecord, String> {
        let acc = self
            .store
            .get_channel_account(account_id)
            .map_err(|e| format!("读取通道账号失败: {e}"))?
            .ok_or_else(|| format!("通道账号 `{account_id}` 不存在"))?;
        if self.sessions.read().await.contains_key(account_id) {
            return Ok(acc);
        }
        let adapter = self
            .zpf_host
            .channel_adapter(&acc.kind)
            .map_err(|e| e.to_string())?;
        let cfg_json = self.account_config_json(&acc)?;
        match adapter
            .probe_account(acc.id.clone(), cfg_json, InvokeOpts::default())
            .await
        {
            Ok(WitResult::Ok(_)) => Ok(acc),
            Ok(WitResult::Err(err)) => Err(format!("初始化通道账号 `{account_id}` 失败: {err}")),
            Err(e) => Err(format!("调用通道插件初始化失败: {e}")),
        }
    }

    /// 主动向指定外部用户（`ou_...`）或群（`oc_...`）发送纯文本消息。
    pub async fn send_direct_message(
        &self,
        account_id: &str,
        target_id: &str,
        text: &str,
    ) -> Result<String, String> {
        let target = target_id.trim();
        let body = text.trim();
        if target.is_empty() {
            return Err("目标 ID（--to）不能为空（支持 ou_ 私聊或 oc_ 群聊）".into());
        }
        if body.is_empty() {
            return Err("消息内容不能为空".into());
        }
        let acc = self.ensure_account_client_ready(account_id).await?;
        let adapter = self
            .zpf_host
            .channel_adapter(&acc.kind)
            .map_err(|e| e.to_string())?;
        let payload = serde_json::json!({ "text": body }).to_string();
        match adapter
            .send_message(
                acc.id.clone(),
                target.to_string(),
                payload,
                InvokeOpts::default(),
            )
            .await
        {
            Ok(WitResult::Ok(mid)) => Ok(mid),
            Ok(WitResult::Err(err)) => Err(err),
            Err(e) => Err(format!("发送通道消息失败: {e}")),
        }
    }

    /// 通过通道插件检索外部通讯录用户（如按姓名或邮箱查飞书 `open_id`）。
    pub async fn lookup_users(
        &self,
        account_id: &str,
        query: &str,
    ) -> Result<Vec<UserSummary>, String> {
        let acc = self.ensure_account_client_ready(account_id).await?;
        let adapter = self
            .zpf_host
            .channel_adapter(&acc.kind)
            .map_err(|e| e.to_string())?;
        match adapter
            .lookup_users(
                acc.id.clone(),
                query.trim().to_string(),
                InvokeOpts::default(),
            )
            .await
        {
            Ok(WitResult::Ok(users)) => Ok(users),
            Ok(WitResult::Err(err)) => Err(err),
            Err(e) => Err(format!("查询通道用户失败: {e}")),
        }
    }

    /// 查询最近互动过的外部 IM 联系人列表。
    pub fn list_contacts(
        &self,
        account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ChannelContactRecord>, String> {
        self.store
            .list_channel_contacts(account_id, limit)
            .map_err(|e| format!("查询联系人列表失败: {e}"))
    }

    async fn send_text_reply(
        &self,
        channel_kind: &str,
        account_id: &str,
        chat_id: &str,
        reply_to_msg_id: Option<&str>,
        text: &str,
    ) -> Result<String, String> {
        let adapter = self
            .zpf_host
            .channel_adapter(channel_kind)
            .map_err(|e| e.to_string())?;
        let payload = serde_json::json!({ "text": text }).to_string();
        if let Some(mid) = reply_to_msg_id.filter(|s| !s.is_empty()) {
            if let Ok(WitResult::Ok(id)) = adapter
                .reply_message(account_id.to_string(), mid.to_string(), payload.clone(), InvokeOpts::default())
                .await
            {
                return Ok(id);
            }
        }
        match adapter
            .send_message(account_id.to_string(), chat_id.to_string(), payload, InvokeOpts::default())
            .await
        {
            Ok(WitResult::Ok(id)) => Ok(id),
            Ok(WitResult::Err(e)) => Err(e),
            Err(e) => Err(e.to_string()),
        }
    }

    // ------------------------------------------------------------
    // 审批卡片双向推送与同步更新
    // ------------------------------------------------------------

    /// 向订阅了该工作流事件的绑定 Bot 所关联的飞书会话投递审批交互卡片，并自动幂等生成 `WaitingHuman` 行动项。
    pub async fn dispatch_approval_cards(&self, approval: &ApprovalRecord, workspace_name: &str) {
        let (title, summary) = approval_title_and_summary(approval);
        let now = Utc::now().to_rfc3339();
        let _ = self.store.upsert_action_item(&zf_contracts::bot::ActionItemRecord {
            id: format!("gate-{}", approval.approval_id),
            title: format!("[审批] {title}"),
            description: summary,
            priority: zf_contracts::bot::ActionPriority::P1,
            status: zf_contracts::bot::ActionItemStatus::WaitingHuman,
            owner_kind: "human".into(),
            owner_ref: "owner".into(),
            creator_bot_id: None,
            source: "flow_gate".into(),
            linked_workspace_id: None,
            linked_flow_id: Some(approval.flow_id.clone()),
            linked_room_id: None,
            linked_external_chat_id: None,
            due_at: None,
            next_followup_at: None,
            last_nudged_at: None,
            created_at: now.clone(),
            updated_at: now,
        });

        let card = build_approval_feishu_card(approval, workspace_name);
        let card_str = serde_json::to_string(&card).unwrap_or_default();
        let bots = self.bots.list_bots(None, true).unwrap_or_default();
        for summary in bots {
            let Ok(cfg) = self.bots.get_bot_config(&summary.id) else {
                continue;
            };
            // 检查是否有匹配的 supervisor 工作流绑定与 notify_target
            let targets: Vec<String> = cfg
                .workflow_bindings
                .iter()
                .filter(|wb| {
                    wb.enabled
                        && wb.mode == zf_contracts::bot::BotWorkflowBindingMode::Supervisor
                        && (wb.workflow_id == "*" || wb.workflow_id == approval.flow_id)
                })
                .filter_map(|wb| wb.notify_target.clone())
                .collect();

            for target in targets {
                // 目标格式: `channel:<account_id>:<chat_id>`
                let parts: Vec<&str> = target.splitn(3, ':').collect();
                if parts.len() != 3 || parts[0] != "channel" {
                    continue;
                }
                let account_id = parts[1];
                let chat_id = parts[2];
                let Ok(Some(acc)) = self.store.get_channel_account(account_id) else {
                    continue;
                };
                let Ok(adapter) = self.zpf_host.channel_adapter(&acc.kind) else {
                    continue;
                };
                if let Ok(WitResult::Ok(message_id)) = adapter
                    .send_message(
                        account_id.to_string(),
                        chat_id.to_string(),
                        card_str.clone(),
                        InvokeOpts::default(),
                    )
                    .await
                {
                    let (title, sum) = approval_title_and_summary(approval);
                    self.sent_cards
                        .write()
                        .await
                        .entry(approval.approval_id.clone())
                        .or_default()
                        .push(SentApprovalCard {
                            account_id: account_id.to_string(),
                            channel_kind: acc.kind.clone(),
                            message_id,
                            title,
                            summary: sum,
                        });
                }
            }
        }
    }

    /// 审批在桌面端或飞书任意一端处理后，原地更新所有关联的飞书交互卡片并自动消项对应行动项。
    pub async fn mark_approval_cards_resolved(&self, approval_id: &str, verdict_summary: &str) {
        let _ = self.store.update_action_item_status(
            &format!("gate-{approval_id}"),
            zf_contracts::bot::ActionItemStatus::Done,
            Some(verdict_summary),
        );
        let cards = self.sent_cards.write().await.remove(approval_id);
        let Some(cards) = cards else {
            return;
        };
        for c in cards {
            let Ok(adapter) = self.zpf_host.channel_adapter(&c.channel_kind) else {
                continue;
            };
            let resolved_card =
                build_approval_resolved_card(&c.title, &c.summary, verdict_summary);
            let _ = adapter
                .update_message(
                    c.account_id,
                    c.message_id,
                    resolved_card.to_string(),
                    InvokeOpts::default(),
                )
                .await;
        }
    }

    fn find_bound_bot(
        &self,
        account_id: &str,
    ) -> Option<(
        zf_contracts::bot::BotConfig,
        zf_contracts::bot::BotChannelBindingConfig,
    )> {
        let list = self.bots.list_bots(None, true).ok()?;
        for summary in list {
            if let Ok(cfg) = self.bots.get_bot_config(&summary.id) {
                if let Some(binding) = cfg
                    .channel_bindings
                    .iter()
                    .find(|b| b.account_id == account_id)
                    .cloned()
                {
                    return Some((cfg, binding));
                }
            }
        }
        None
    }
}

/// 纯函数：判断群聊消息是否通过访问策略、`@all` 过滤与 `@mention` 门禁。
pub fn should_handle_group_message(
    policy: GroupAccessPolicy,
    allowed_chats: &[String],
    require_mention: bool,
    ignore_mention_all: bool,
    chat_id: &str,
    bot_external_id: Option<&str>,
    mentions: &[zf_contracts::zeroflow_channel::types::MentionTarget],
) -> bool {
    match policy {
        GroupAccessPolicy::Disabled => return false,
        GroupAccessPolicy::Allowlist => {
            if !allowed_chats.is_empty() && !allowed_chats.iter().any(|c| c == chat_id) {
                return false;
            }
        }
        GroupAccessPolicy::Open => {}
    }

    if ignore_mention_all && mentions.iter().any(|m| m.is_all) && mentions.len() == 1 {
        return false;
    }

    if require_mention {
        let hit_self = match bot_external_id.filter(|s| !s.is_empty()) {
            Some(bid) => mentions.iter().any(|m| !m.is_all && m.id == bid),
            None => mentions.iter().any(|m| !m.is_all),
        };
        if !hit_self {
            return false;
        }
    }

    true
}

fn generate_pairing_code() -> String {
    let raw = Uuid::new_v4().as_u128();
    format!("{:06}", raw % 1_000_000)
}

fn approval_title_and_summary(approval: &ApprovalRecord) -> (String, String) {
    match &approval.payload {
        ApprovalPayload::Question {
            title,
            prompt,
            questions,
            ..
        } => {
            let t = if title.trim().is_empty() {
                "需要你的确认（提问）".to_string()
            } else {
                title.clone()
            };
            let s = if !prompt.trim().is_empty() {
                prompt.clone()
            } else if let Some(first_q) = questions.first() {
                first_q.question.clone()
            } else {
                "请在 ZeroFlow 或卡片中选择处理方式".to_string()
            };
            (t, s)
        }
        ApprovalPayload::Permission {
            title,
            action,
            resource,
            reason,
            ..
        } => (
            if title.trim().is_empty() {
                "高风险操作权限申请".into()
            } else {
                title.clone()
            },
            format!("动作：{action}\n对象：{resource}\n原因：{reason}"),
        ),
        ApprovalPayload::PlanGate { title, summary, .. } => (
            if title.trim().is_empty() {
                "计划展开门禁审批".into()
            } else {
                title.clone()
            },
            summary.clone(),
        ),
        ApprovalPayload::ArtifactReview {
            title,
            artifact_key,
            patchset_version,
            ..
        } => (
            if title.trim().is_empty() {
                "产物评审门禁".into()
            } else {
                title.clone()
            },
            format!("待评审交付件：{artifact_key} (v{patchset_version})"),
        ),
        ApprovalPayload::GraphPatch { title, reason, .. } => (
            if title.trim().is_empty() {
                "运行期热改图审批".into()
            } else {
                title.clone()
            },
            reason.clone(),
        ),
    }
}

/// 构造飞书交互式审批卡片 JSON。
pub fn build_approval_feishu_card(
    approval: &ApprovalRecord,
    workspace_name: &str,
) -> serde_json::Value {
    let (title, summary) = approval_title_and_summary(approval);
    let mut actions = vec![
        serde_json::json!({
            "tag": "button",
            "text": { "tag": "plain_text", "content": "批准通过" },
            "type": "primary",
            "value": {
                "kind": "zf_approval",
                "flow_id": approval.flow_id,
                "approval_id": approval.approval_id,
                "action": "approve"
            }
        }),
        serde_json::json!({
            "tag": "button",
            "text": { "tag": "plain_text", "content": "驳回" },
            "type": "danger",
            "value": {
                "kind": "zf_approval",
                "flow_id": approval.flow_id,
                "approval_id": approval.approval_id,
                "action": "reject"
            }
        }),
    ];

    if let ApprovalPayload::Question { questions, .. } = &approval.payload {
        if let Some(first_q) = questions.first() {
            actions.clear();
            for opt in first_q.options.iter().take(4) {
                actions.push(serde_json::json!({
                    "tag": "button",
                    "text": { "tag": "plain_text", "content": opt.label },
                    "type": "default",
                    "value": {
                        "kind": "zf_approval",
                        "flow_id": approval.flow_id,
                        "approval_id": approval.approval_id,
                        "action": "option",
                        "option_label": opt.label
                    }
                }));
            }
        }
    }

    serde_json::json!({
        "config": { "wide_screen_mode": true },
        "header": {
            "template": "blue",
            "title": {
                "tag": "plain_text",
                "content": format!("[ZeroFlow · {workspace_name}] {title}")
            }
        },
        "elements": [
            {
                "tag": "div",
                "text": {
                    "tag": "lark_md",
                    "content": format!("**Flow**: `{}`\n**节点**: `{}`\n{}", approval.flow_id, approval.node_key, summary)
                }
            },
            {
                "tag": "action",
                "actions": actions
            }
        ]
    })
}

/// 构造已处理态飞书卡片 JSON（双端同步原地更新）。
pub fn build_approval_resolved_card(
    title: &str,
    summary: &str,
    verdict_summary: &str,
) -> serde_json::Value {
    serde_json::json!({
        "config": { "wide_screen_mode": true },
        "header": {
            "template": "green",
            "title": {
                "tag": "plain_text",
                "content": format!("[已处理] {title}")
            }
        },
        "elements": [
            {
                "tag": "div",
                "text": {
                    "tag": "lark_md",
                    "content": format!("{summary}\n\n**处理结果**：{verdict_summary}")
                }
            }
        ]
    })
}

/// 解析飞书 `card.action.trigger` 中的 `action` JSON。
pub fn parse_approval_card_action(card_action_json: &str) -> Option<ParsedCardApprovalAction> {
    let val: serde_json::Value = serde_json::from_str(card_action_json).ok()?;
    let v = &val["value"];
    if v["kind"].as_str() != Some("zf_approval") {
        return None;
    }
    Some(ParsedCardApprovalAction {
        flow_id: v["flow_id"].as_str()?.to_string(),
        approval_id: v["approval_id"].as_str()?.to_string(),
        action: v["action"].as_str()?.to_string(),
        option_label: v["option_label"].as_str().map(ToString::to_string),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::model::{ApprovalKind, ApprovalStatus};
    use zf_contracts::zeroflow_channel::types::MentionTarget;

    #[test]
    fn group_policy_filters_mention_all_and_enforces_mention_self() {
        let all_mention = vec![MentionTarget {
            id: "all".into(),
            name: Some("所有人".into()),
            is_bot: false,
            is_all: true,
        }];
        assert!(!should_handle_group_message(
            GroupAccessPolicy::Allowlist,
            &["oc_1".into()],
            true,
            true,
            "oc_1",
            Some("ou_bot_a"),
            &all_mention,
        ));

        let other_bot = vec![MentionTarget {
            id: "ou_bot_b".into(),
            name: Some("Bot B".into()),
            is_bot: true,
            is_all: false,
        }];
        assert!(!should_handle_group_message(
            GroupAccessPolicy::Allowlist,
            &["oc_1".into()],
            true,
            true,
            "oc_1",
            Some("ou_bot_a"),
            &other_bot,
        ));

        let self_mention = vec![MentionTarget {
            id: "ou_bot_a".into(),
            name: Some("Bot A".into()),
            is_bot: true,
            is_all: false,
        }];
        assert!(should_handle_group_message(
            GroupAccessPolicy::Allowlist,
            &["oc_1".into()],
            true,
            true,
            "oc_1",
            Some("ou_bot_a"),
            &self_mention,
        ));
    }

    #[test]
    fn approval_card_build_and_action_roundtrip() {
        let apr = ApprovalRecord {
            approval_id: "apr_42".into(),
            flow_id: "flow_1".into(),
            node_key: "implement".into(),
            kind: ApprovalKind::Permission,
            status: ApprovalStatus::Pending,
            payload: ApprovalPayload::Permission {
                title: "权限申请".into(),
                action: "git:push".into(),
                resource: "origin/main".into(),
                reason: "发布版本".into(),
                is_destructive: None,
                allow_session_grant: None,
                subagent_id: None,
                subagent_title: None,
                plan_markdown: None,
                source: None,
            },
            verdict: None,
            resume_session_id: None,
            created_at: "2026-12-30T00:00:00Z".into(),
            resolved_at: None,
        };
        let card = build_approval_feishu_card(&apr, "ZeroFlow");
        assert!(card["header"]["title"]["content"]
            .as_str()
            .unwrap()
            .contains("ZeroFlow"));
        let btn_val = &card["elements"][1]["actions"][0]["value"];
        let action_json = serde_json::json!({ "value": btn_val }).to_string();
        let parsed = parse_approval_card_action(&action_json).unwrap();
        assert_eq!(parsed.flow_id, "flow_1");
        assert_eq!(parsed.approval_id, "apr_42");
        assert_eq!(parsed.action, "approve");

        let resolved = build_approval_resolved_card("权限申请", "push", "已批准");
        assert_eq!(resolved["header"]["template"], "green");
    }

    #[tokio::test]
    async fn channel_gateway_encrypts_app_secret_in_vault_and_cleans_on_remove() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("channel.db")).unwrap();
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
        let gw = ChannelGateway::new(store.clone(), bots, zpf_host);

        let raw_secret = "feishu_direct_secret_xyz987";
        let acc = gw
            .upsert_account(UpsertChannelAccountInput {
                id: "bot-ops-feishu".into(),
                kind: "feishu".into(),
                display_name: "Ops Bot".into(),
                region: "feishu".into(),
                transport: "websocket".into(),
                app_id: "cli_test_001".into(),
                secret_ref: String::new(),
                app_secret: Some(raw_secret.into()),
                enabled: true,
            })
            .unwrap();
        assert_eq!(acc.secret_ref, "vault:channel:bot-ops-feishu:app_secret");
        assert!(!acc.secret_ref.contains(raw_secret));

        // 留空 app_secret 与 secret_ref 更新名称时，必须保留原加密密钥
        let updated = gw
            .upsert_account(UpsertChannelAccountInput {
                id: "bot-ops-feishu".into(),
                kind: "feishu".into(),
                display_name: "Ops Bot v2".into(),
                region: "lark".into(),
                transport: "websocket".into(),
                app_id: "cli_test_001".into(),
                secret_ref: String::new(),
                app_secret: None,
                enabled: true,
            })
            .unwrap();
        assert_eq!(updated.secret_ref, "vault:channel:bot-ops-feishu:app_secret");

        // 内存构造插件配置 JSON 时能正确解密还原明文
        let cfg_json = gw.account_config_json(&updated).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&cfg_json).unwrap();
        assert_eq!(parsed["app_secret"], raw_secret);
        assert_eq!(parsed["region"], "lark");

        // 删除账号时同步清理保险箱密文
        gw.remove_account("bot-ops-feishu").await.unwrap();
        assert_eq!(
            gw.secrets()
                .get("channel:bot-ops-feishu:app_secret")
                .unwrap(),
            None
        );
    }
}

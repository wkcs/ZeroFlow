//! ZeroFlow 飞书 / Lark 多机器人全双工通道插件 (`zeroflow.channel/adapter@1.0.0`)。
//!
//! 关键特性：
//! - **多账号独立连接池**：每个 `account_id` 拥有独立的 `FeishuApiClient`（独立 Token 缓存）
//!   与独立的 WebSocket 长连接任务、心跳保活及指数退避重连，单账号故障绝不波及其他账号；
//! - **零公网配置**：通过纯 Rust `pbbp2.Frame` Protobuf 协议直连飞书官方长连接；
//! - **标准化入站事件**：完整解析 `im.message.receive_v1`（含 `mentions`、`@all` 识别、文本提取）
//!   与 `card.action.trigger`（交互卡片按钮回调）。

pub mod client;
pub mod pbbp2;

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use tokio::sync::{watch, Mutex, RwLock};
use tokio_tungstenite::tungstenite::Message;
use zf_contracts::zeroflow_channel::adapter::{
    self, Adapter, AdapterServer, ChannelSession, ChannelSessionResource,
};
use zf_contracts::zeroflow_channel::types::{
    ChannelCapabilities, ChatKind, ConnectionStatus, InboundEvent, MentionTarget, UserSummary,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

use crate::client::{FeishuAccountConfig, FeishuApiClient, WsEndpointInfo};
use crate::pbbp2::{Frame, METHOD_CONTROL, METHOD_DATA};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn channel_log_path() -> PathBuf {
    if let Ok(home) = std::env::var("ZEROFLOW_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("logs").join("channel.log");
        }
    }
    if let Some(user_home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        return PathBuf::from(user_home)
            .join(".zeroflow")
            .join("logs")
            .join("channel.log");
    }
    std::env::temp_dir().join("zeroflow").join("channel.log")
}

/// 写入脱敏的飞书长连接诊断日志（同时输出 stderr 与 `$ZEROFLOW_HOME/logs/channel.log`，绝不记录密钥）。
fn log_channel(account_id: &str, msg: &str) {
    let ts = chrono::Utc::now().to_rfc3339();
    let line = format!("[{ts}] [feishu:{account_id}] {msg}");
    eprintln!("{line}");
    let path = channel_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{line}");
    }
}

/// PBBP2 分片重组缓存条目（按 `message_id` 聚合 `sum` 片数据，超 60 秒自动清理）。
struct FragmentBuffer {
    total: usize,
    parts: HashMap<usize, Vec<u8>>,
    created_at: Instant,
}

#[derive(Default)]
struct FrameAssembler {
    buffers: HashMap<String, FragmentBuffer>,
}

impl FrameAssembler {
    /// 输入一帧数据帧，若未分片或已集齐全部 `sum` 分片则返回完整 payload。
    fn push(&mut self, frame: &Frame) -> Option<Vec<u8>> {
        let now = Instant::now();
        self.buffers
            .retain(|_, b| now.duration_since(b.created_at) < Duration::from_secs(60));

        let sum = frame
            .header("sum")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(1);
        if sum <= 1 {
            return Some(frame.payload.clone());
        }
        let seq = frame
            .header("seq")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let msg_id = frame
            .header("message_id")
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("seq-{}", frame.seq_id));

        let entry = self
            .buffers
            .entry(msg_id.clone())
            .or_insert_with(|| FragmentBuffer {
                total: sum,
                parts: HashMap::new(),
                created_at: now,
            });
        entry.total = sum;
        entry.parts.insert(seq, frame.payload.clone());
        if entry.parts.len() < entry.total {
            return None;
        }
        let finished = self.buffers.remove(&msg_id)?;
        let mut combined = Vec::new();
        for idx in 0..finished.total {
            if let Some(chunk) = finished.parts.get(&idx) {
                combined.extend_from_slice(chunk);
            } else {
                return None;
            }
        }
        Some(combined)
    }
}

/// 进程级多账号 HTTP 客户端池（跨 `connect` / `send_message` / `update_message` 等调用复用）。
fn account_pool() -> &'static RwLock<HashMap<String, FeishuApiClient>> {
    static POOL: OnceLock<RwLock<HashMap<String, FeishuApiClient>>> = OnceLock::new();
    POOL.get_or_init(|| RwLock::new(HashMap::new()))
}

async fn get_client(account_id: &str) -> std::result::Result<FeishuApiClient, String> {
    let guard = account_pool().read().await;
    guard
        .get(account_id)
        .cloned()
        .ok_or_else(|| format!("飞书账号 `{account_id}` 尚未连接或未初始化"))
}

/// 单个飞书账号的长连接会话句柄。
struct FeishuSessionHandle {
    account_id: String,
    api: FeishuApiClient,
    status: Arc<RwLock<ConnectionStatus>>,
    shutdown_tx: watch::Sender<bool>,
    /// 建连阶段预检通过的 WS 端点信息，供 `events()` 首连直接复用避免重复请求。
    initial_ws_info: Mutex<Option<WsEndpointInfo>>,
}

#[zpf_sdk::async_trait]
impl ChannelSessionResource for FeishuSessionHandle {
    async fn events(&self, tx: TypedSender<InboundEvent>) -> Result<()> {
        let account_id = self.account_id.clone();
        let api = self.api.clone();
        let status = Arc::clone(&self.status);
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let mut preloaded_ws = self.initial_ws_info.lock().await.take();

        // 直接在 ZPF 流回调内驱动长连接与重连循环，确保服务端流保持开启；
        // 首次 WebSocket 握手成功后必须立即调用 `tx.accept()`，否则调用方 `session.events().await` 会无限等待首条事件！
        let mut backoff_secs = 2u64;
        let mut accepted = false;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let ws_info = if let Some(info) = preloaded_ws.take() {
                backoff_secs = info.reconnect_interval_secs.min(60).max(2);
                info
            } else {
                match api.fetch_ws_endpoint().await {
                    Ok(info) => {
                        backoff_secs = info.reconnect_interval_secs.min(60).max(2);
                        info
                    }
                    Err(e) => {
                        {
                            let mut st = status.write().await;
                            st.connected = false;
                            st.last_error = Some(e.clone());
                            st.updated_at_ms = now_ms();
                        }
                        if !accepted {
                            return Err(Error::internal(format!("获取飞书长连接端点失败: {e}")));
                        }
                        tokio::select! {
                            _ = shutdown_rx.changed() => break,
                            _ = tx.closed() => break,
                            _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        }
                        backoff_secs = (backoff_secs * 2).min(60);
                        continue;
                    }
                }
            };

            let service_id = parse_service_id_from_url(&ws_info.url).unwrap_or(0);
            let ws_res = tokio::time::timeout(
                Duration::from_secs(15),
                tokio_tungstenite::connect_async(&ws_info.url),
            )
            .await;
            let (ws_stream, _) = match ws_res {
                Ok(Ok(pair)) => pair,
                Ok(Err(e)) => {
                    let msg = format!("连接飞书 WebSocket 失败: {e}");
                    {
                        let mut st = status.write().await;
                        st.connected = false;
                        st.last_error = Some(msg.clone());
                        st.updated_at_ms = now_ms();
                    }
                    if !accepted {
                        return Err(Error::internal(msg));
                    }
                    tokio::select! {
                        _ = shutdown_rx.changed() => break,
                        _ = tx.closed() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(60);
                    continue;
                }
                Err(_) => {
                    let msg = "连接飞书 WebSocket 超时（15s）".to_string();
                    {
                        let mut st = status.write().await;
                        st.connected = false;
                        st.last_error = Some(msg.clone());
                        st.updated_at_ms = now_ms();
                    }
                    if !accepted {
                        return Err(Error::internal(msg));
                    }
                    tokio::select! {
                        _ = shutdown_rx.changed() => break,
                        _ = tx.closed() => break,
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                    }
                    backoff_secs = (backoff_secs * 2).min(60);
                    continue;
                }
            };

            {
                let mut st = status.write().await;
                st.connected = true;
                st.last_error = None;
                st.updated_at_ms = now_ms();
            }
            log_channel(&account_id, &format!("WebSocket 长连接已建立（service_id={service_id}）"));

            if !accepted {
                // 关键修复：显式接受长订阅流，让宿主 `session.events().await` 立即完成返回
                tx.accept();
                accepted = true;
            }

            let (mut ws_write, mut ws_read) = ws_stream.split();
            let mut ping_interval =
                tokio::time::interval(Duration::from_secs(ws_info.ping_interval_secs));
            let mut seq: u64 = 1;
            let mut channel_closed = false;
            let mut assembler = FrameAssembler::default();

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            log_channel(&account_id, "收到主动断开信号，正在关闭 WebSocket");
                            let _ = ws_write.close().await;
                            channel_closed = true;
                            break;
                        }
                    }
                    _ = tx.closed() => {
                        log_channel(&account_id, "宿主已停止消费事件流，正在关闭 WebSocket");
                        let _ = ws_write.close().await;
                        channel_closed = true;
                        break;
                    }
                    _ = ping_interval.tick() => {
                        let ping = Frame::ping(service_id, seq);
                        seq += 1;
                        if ws_write.send(Message::Binary(ping.encode().into())).await.is_err() {
                            log_channel(&account_id, "发送心跳 ping 失败，准备重连");
                            break;
                        }
                    }
                    msg = ws_read.next() => {
                        let Some(msg_res) = msg else {
                            log_channel(&account_id, "WebSocket 读取流已结束，准备重连");
                            break;
                        };
                        let Ok(msg) = msg_res else {
                            log_channel(&account_id, "WebSocket 读取消息异常，准备重连");
                            break;
                        };
                        match msg {
                            Message::Ping(payload) => {
                                let _ = ws_write.send(Message::Pong(payload)).await;
                            }
                            Message::Binary(bin) => {
                                let frame = match Frame::decode(&bin) {
                                    Ok(f) => f,
                                    Err(e) => {
                                        log_channel(&account_id, &format!("解码 PBBP2 帧失败（len={}）: {e}", bin.len()));
                                        continue;
                                    }
                                };
                                let ftype = frame.header("type").unwrap_or("-");
                                if frame.method == METHOD_CONTROL {
                                    continue;
                                }
                                if frame.method == METHOD_DATA {
                                    let sum = frame.header("sum").unwrap_or("1");
                                    let seq_h = frame.header("seq").unwrap_or("0");
                                    log_channel(
                                        &account_id,
                                        &format!(
                                            "收到数据帧 method={} type={} sum={sum} seq={seq_h} payload_len={}",
                                            frame.method,
                                            ftype,
                                            frame.payload.len()
                                        ),
                                    );
                                    // 立即回 ACK 防止飞书重发
                                    let ack = frame.ack_ok(None);
                                    if let Err(e) = ws_write.send(Message::Binary(ack.encode().into())).await {
                                        log_channel(&account_id, &format!("发送 ACK 失败: {e}"));
                                    }

                                    let Some(assembled_payload) = assembler.push(&frame) else {
                                        log_channel(&account_id, &format!("分片尚未集齐（sum={sum}, seq={seq_h}），等待后续分片"));
                                        continue;
                                    };
                                    let mut full_frame = frame.clone();
                                    full_frame.payload = assembled_payload;
                                    if let Some(mut ev) = parse_feishu_frame_to_event(&account_id, &full_frame) {
                                        // 按需缓存解析真实用户名（私聊）或群名称（群聊/话题），失败静默降级绝不阻断收消息
                                        if ev.card_action_json.is_none() && ev.sender_name.is_none() {
                                            ev.sender_name = match ev.chat_kind {
                                                ChatKind::Direct => api.resolve_user_name(&ev.sender_id).await,
                                                ChatKind::Group | ChatKind::Thread => api.resolve_chat_name(&ev.chat_id).await,
                                            };
                                        }
                                        log_channel(
                                            &account_id,
                                            &format!(
                                                "解析入站事件成功 event_id={} chat_id={} sender={} text_len={}",
                                                ev.event_id,
                                                ev.chat_id,
                                                ev.sender_id,
                                                ev.text.chars().count()
                                            ),
                                        );
                                        if tx.send(&ev).await.is_err() {
                                            log_channel(&account_id, "向宿主推送入站事件失败，流已关闭");
                                            channel_closed = true;
                                            break;
                                        }
                                    } else {
                                        let preview = String::from_utf8_lossy(&full_frame.payload);
                                        let snippet: String = preview.chars().take(180).collect();
                                        log_channel(&account_id, &format!("跳过非消息/无法解析事件 type={ftype} snippet={snippet}"));
                                    }
                                }
                            }
                            Message::Close(reason) => {
                                log_channel(&account_id, &format!("服务端关闭 WebSocket: {reason:?}"));
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            {
                let mut st = status.write().await;
                st.connected = false;
                st.updated_at_ms = now_ms();
            }

            if channel_closed || *shutdown_rx.borrow() {
                break;
            }
            tokio::select! {
                _ = shutdown_rx.changed() => break,
                _ = tx.closed() => break,
                _ = tokio::time::sleep(Duration::from_secs(ws_info.reconnect_interval_secs.max(2))) => {}
            }
        }

        let _ = tx.end();
        Ok(())
    }

    async fn status(&self) -> Result<ConnectionStatus> {
        Ok(self.status.read().await.clone())
    }

    async fn disconnect(&self) -> Result<WitResult<(), String>> {
        let _ = self.shutdown_tx.send(true);
        let mut st = self.status.write().await;
        st.connected = false;
        st.updated_at_ms = now_ms();
        Ok(WitResult::Ok(()))
    }
}

struct FeishuAdapterImpl {
    ctx: HostContext,
}

#[zpf_sdk::async_trait]
impl Adapter for FeishuAdapterImpl {
    async fn capabilities(&self) -> Result<ChannelCapabilities> {
        Ok(ChannelCapabilities {
            supports_long_connection: true,
            supports_interactive_cards: true,
            supports_streaming_update: true,
            supports_group_management: true,
            supports_user_lookup: true,
            supports_file_transfer: false,
            supports_multi_bot_in_group: true,
        })
    }

    async fn connect(
        &self,
        account_id: String,
        config_json: String,
    ) -> Result<WitResult<ChannelSession, String>> {
        let cfg: FeishuAccountConfig = match serde_json::from_str(&config_json) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(format!("解析飞书账号配置失败: {e}"))),
        };
        let api = match FeishuApiClient::new(cfg) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };

        // 先探测机器人信息拿 open_id 与应用名（用于 @mention 精确归属）；凭据无效直接失败
        let bot_info = match api.probe_bot_info().await {
            Ok(info) => info,
            Err(e) => {
                self.ctx.log(
                    LogLevel::Warn,
                    &format!("[feishu:{account_id}] 探测机器人信息失败: {e}"),
                );
                return Ok(WitResult::Err(format!("探测飞书机器人信息失败: {e}")));
            }
        };

        // 预检长连接 WS 端点，确认飞书开放平台已启用长连接模式且凭据合法
        let ws_info = match api.fetch_ws_endpoint().await {
            Ok(info) => info,
            Err(e) => {
                self.ctx.log(
                    LogLevel::Warn,
                    &format!("[feishu:{account_id}] 获取飞书长连接端点失败: {e}"),
                );
                return Ok(WitResult::Err(format!(
                    "获取飞书长连接端点失败（请确认后台已开启「长连接」订阅）: {e}"
                )));
            }
        };

        account_pool()
            .write()
            .await
            .insert(account_id.clone(), api.clone());

        let (shutdown_tx, _) = watch::channel(false);
        let status = Arc::new(RwLock::new(ConnectionStatus {
            account_id: account_id.clone(),
            connected: false,
            bot_external_id: Some(bot_info.open_id),
            bot_display_name: Some(bot_info.app_name),
            last_error: None,
            updated_at_ms: now_ms(),
        }));

        let session = ChannelSession::local(FeishuSessionHandle {
            account_id,
            api,
            status,
            shutdown_tx,
            initial_ws_info: Mutex::new(Some(ws_info)),
        });
        Ok(WitResult::Ok(session))
    }

    async fn probe_account(
        &self,
        account_id: String,
        config_json: String,
    ) -> Result<WitResult<ConnectionStatus, String>> {
        let cfg: FeishuAccountConfig = match serde_json::from_str(&config_json) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(format!("解析飞书账号配置失败: {e}"))),
        };
        let api = match FeishuApiClient::new(cfg) {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api.probe_bot_info().await {
            Ok(info) => {
                account_pool()
                    .write()
                    .await
                    .insert(account_id.clone(), api);
                Ok(WitResult::Ok(ConnectionStatus {
                    account_id,
                    connected: true,
                    bot_external_id: Some(info.open_id),
                    bot_display_name: Some(info.app_name),
                    last_error: None,
                    updated_at_ms: now_ms(),
                }))
            }
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn send_message(
        &self,
        account_id: String,
        chat_id: String,
        content_json: String,
    ) -> Result<WitResult<String, String>> {
        let api = match get_client(&account_id).await {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api.send_message(&chat_id, &content_json).await {
            Ok(id) => Ok(WitResult::Ok(id)),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn update_message(
        &self,
        account_id: String,
        message_id: String,
        content_json: String,
    ) -> Result<WitResult<(), String>> {
        let api = match get_client(&account_id).await {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api.update_message(&message_id, &content_json).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn reply_message(
        &self,
        account_id: String,
        reply_to_message_id: String,
        content_json: String,
    ) -> Result<WitResult<String, String>> {
        let api = match get_client(&account_id).await {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api.reply_message(&reply_to_message_id, &content_json).await {
            Ok(id) => Ok(WitResult::Ok(id)),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn create_group(
        &self,
        account_id: String,
        name: String,
        member_ids: Vec<String>,
        bot_app_ids: Vec<String>,
        description: Option<String>,
    ) -> Result<WitResult<String, String>> {
        let api = match get_client(&account_id).await {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api
            .create_group(&name, &member_ids, &bot_app_ids, description.as_deref())
            .await
        {
            Ok(chat_id) => Ok(WitResult::Ok(chat_id)),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn manage_group_members(
        &self,
        account_id: String,
        chat_id: String,
        add_user_ids: Vec<String>,
        add_bot_app_ids: Vec<String>,
        remove_ids: Vec<String>,
    ) -> Result<WitResult<(), String>> {
        let api = match get_client(&account_id).await {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api
            .manage_group_members(&chat_id, &add_user_ids, &add_bot_app_ids, &remove_ids)
            .await
        {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn archive_group(
        &self,
        account_id: String,
        chat_id: String,
    ) -> Result<WitResult<(), String>> {
        let api = match get_client(&account_id).await {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api.archive_group(&chat_id).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn lookup_users(
        &self,
        account_id: String,
        query: String,
    ) -> Result<WitResult<Vec<UserSummary>, String>> {
        let api = match get_client(&account_id).await {
            Ok(c) => c,
            Err(e) => return Ok(WitResult::Err(e)),
        };
        match api.lookup_users(&query).await {
            Ok(users) => Ok(WitResult::Ok(users)),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }
}

/// 从飞书长连接 URL 查询参数中解析 `service_id`。
pub fn parse_service_id_from_url(url: &str) -> Option<i32> {
    let query = url.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "service_id" {
                return v.parse::<i32>().ok();
            }
        }
    }
    None
}

/// 将飞书 `pbbp2.Frame` 解析为平台无关的 `InboundEvent`（支持消息接收与交互卡片回调）。
pub fn parse_feishu_frame_to_event(account_id: &str, frame: &Frame) -> Option<InboundEvent> {
    let payload: serde_json::Value = serde_json::from_slice(&frame.payload).ok()?;
    let event_type = payload["header"]["event_type"]
        .as_str()
        .or_else(|| frame.header("type"))
        .unwrap_or("");
    let event_id = payload["header"]["event_id"]
        .as_str()
        .or_else(|| frame.header("message_id"))
        .unwrap_or("")
        .to_string();

    if event_type == "im.message.receive_v1" {
        let event = &payload["event"];
        let msg = &event["message"];
        let chat_id = msg["chat_id"].as_str()?.to_string();
        let message_id = msg["message_id"].as_str().map(ToString::to_string);
        let chat_kind = match msg["chat_type"].as_str().unwrap_or("p2p") {
            "group" => ChatKind::Group,
            "topic_group" => ChatKind::Thread,
            _ => ChatKind::Direct,
        };
        let sender_id = event["sender"]["sender_id"]["open_id"]
            .as_str()
            .or_else(|| event["sender"]["sender_id"]["user_id"].as_str())
            .unwrap_or("")
            .to_string();
        let sender_is_bot = event["sender"]["sender_type"].as_str() == Some("app");

        let mut mentions = Vec::new();
        if let Some(arr) = msg["mentions"].as_array() {
            for m in arr {
                let id = m["id"]["open_id"]
                    .as_str()
                    .or_else(|| m["id"]["user_id"].as_str())
                    .unwrap_or("")
                    .to_string();
                let key = m["key"].as_str().unwrap_or("");
                let name = m["name"].as_str().map(ToString::to_string);
                let is_all = key == "@_all"
                    || id == "all"
                    || name.as_deref() == Some("所有人")
                    || name.as_deref() == Some("all");
                mentions.push(MentionTarget {
                    id,
                    name,
                    is_bot: false,
                    is_all,
                });
            }
        }

        let text = extract_feishu_message_text(msg["content"].as_str().unwrap_or(""));
        let ts = msg["create_time"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or_else(now_ms);
        let reply_to = msg["parent_id"].as_str().map(ToString::to_string);

        return Some(InboundEvent {
            event_id: if event_id.is_empty() {
                format!("evt-{}", message_id.clone().unwrap_or_default())
            } else {
                event_id
            },
            account_id: account_id.to_string(),
            channel_kind: "feishu".to_string(),
            chat_id,
            message_id,
            chat_kind,
            sender_id,
            sender_name: None,
            sender_is_bot,
            mentions,
            text,
            attachments: Vec::new(),
            card_action_json: None,
            reply_to_message_id: reply_to,
            timestamp_ms: ts,
        });
    }

    if event_type == "card.action.trigger" {
        let event = &payload["event"];
        let chat_id = event["context"]["open_chat_id"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let message_id = event["context"]["open_message_id"]
            .as_str()
            .map(ToString::to_string);
        let sender_id = event["operator"]["open_id"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let action_json = serde_json::to_string(&event["action"]).ok()?;

        return Some(InboundEvent {
            event_id: if event_id.is_empty() {
                format!("card-{}", now_ms())
            } else {
                event_id
            },
            account_id: account_id.to_string(),
            channel_kind: "feishu".to_string(),
            chat_id,
            message_id,
            chat_kind: ChatKind::Group,
            sender_id,
            sender_name: None,
            sender_is_bot: false,
            mentions: Vec::new(),
            text: String::new(),
            attachments: Vec::new(),
            card_action_json: Some(action_json),
            reply_to_message_id: None,
            timestamp_ms: now_ms(),
        });
    }

    None
}

fn extract_feishu_message_text(content_json: &str) -> String {
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(content_json) {
        if let Some(t) = val["text"].as_str() {
            return t.trim().to_string();
        }
        // 支持飞书富文本 `post` 消息提取纯文本段落
        let post_content = val["content"]
            .as_array()
            .or_else(|| val["zh_cn"]["content"].as_array())
            .or_else(|| val["en_us"]["content"].as_array());
        if let Some(paragraphs) = post_content {
            let mut lines = Vec::new();
            for para in paragraphs {
                if let Some(elems) = para.as_array() {
                    let mut buf = String::new();
                    for el in elems {
                        if let Some(t) = el["text"].as_str() {
                            buf.push_str(t);
                        } else if let Some(u) = el["user_name"].as_str() {
                            buf.push('@');
                            buf.push_str(u);
                        }
                    }
                    let trimmed = buf.trim();
                    if !trimmed.is_empty() {
                        lines.push(trimmed.to_string());
                    }
                }
            }
            if !lines.is_empty() {
                return lines.join("\n");
            }
        }
    }
    content_json.trim().to_string()
}

pub struct FeishuChannelPlugin {
    server: AdapterServer<FeishuAdapterImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for FeishuChannelPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        ctx.register(adapter::INTERFACE, &adapter::register_attributes())?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, FeishuAdapterImpl { ctx: ctx.clone() }),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::normalize_outbound_content;

    #[test]
    fn parse_message_and_mention_all_and_card_action() {
        let msg_payload = serde_json::json!({
            "header": {
                "event_id": "ev_001",
                "event_type": "im.message.receive_v1"
            },
            "event": {
                "sender": {
                    "sender_id": { "open_id": "ou_alice" },
                    "sender_type": "user"
                },
                "message": {
                    "message_id": "om_999",
                    "chat_id": "oc_group_1",
                    "chat_type": "group",
                    "content": r#"{"text":"@_all 大家好"}"#,
                    "mentions": [
                        { "key": "@_all", "id": { "open_id": "all" }, "name": "所有人" }
                    ],
                    "create_time": "1700000000000"
                }
            }
        });
        let frame = Frame {
            seq_id: 1,
            method: METHOD_DATA,
            payload: serde_json::to_vec(&msg_payload).unwrap(),
            ..Default::default()
        };
        let ev = parse_feishu_frame_to_event("feishu-alpha", &frame).unwrap();
        assert_eq!(ev.account_id, "feishu-alpha");
        assert_eq!(ev.chat_kind, ChatKind::Group);
        assert_eq!(ev.message_id.as_deref(), Some("om_999"));
        assert_eq!(ev.sender_id, "ou_alice");
        assert!(!ev.sender_is_bot);
        assert_eq!(ev.mentions.len(), 1);
        assert!(ev.mentions[0].is_all);

        let card_payload = serde_json::json!({
            "header": {
                "event_id": "ev_card_1",
                "event_type": "card.action.trigger"
            },
            "event": {
                "operator": { "open_id": "ou_owner" },
                "context": {
                    "open_chat_id": "oc_owner_dm",
                    "open_message_id": "om_card_1"
                },
                "action": {
                    "tag": "button",
                    "value": {
                        "kind": "zf_approval",
                        "approval_id": "apr_1",
                        "verdict": "approve"
                    }
                }
            }
        });
        let card_frame = Frame {
            seq_id: 2,
            method: METHOD_DATA,
            payload: serde_json::to_vec(&card_payload).unwrap(),
            ..Default::default()
        };
        let card_ev = parse_feishu_frame_to_event("feishu-alpha", &card_frame).unwrap();
        assert!(card_ev.card_action_json.is_some());
        assert_eq!(card_ev.message_id.as_deref(), Some("om_card_1"));
    }

    #[test]
    fn outbound_content_and_service_id_parsing() {
        let (t1, c1) = normalize_outbound_content("你好");
        assert_eq!(t1, "text");
        assert!(c1.contains("你好"));

        let card = serde_json::json!({ "header": { "title": { "tag": "plain_text", "content": "审批" } }, "elements": [] });
        let (t2, _) = normalize_outbound_content(&card.to_string());
        assert_eq!(t2, "interactive");

        assert_eq!(
            parse_service_id_from_url("wss://msg-frontier.feishu.cn/ws/v2?service_id=33554678&ticket=abc"),
            Some(33554678)
        );
    }

    #[test]
    fn account_config_supports_feishu_and_lark_and_env_secret() {
        std::env::set_var("ZF_TEST_FEISHU_SECRET_UNIT", "sec_123");
        let cfg = FeishuAccountConfig {
            app_id: "cli_123".into(),
            app_secret: None,
            secret_ref: Some("env:ZF_TEST_FEISHU_SECRET_UNIT".into()),
            region: "lark".into(),
            base_url: None,
        };
        assert_eq!(cfg.base_url(), "https://open.larksuite.com");
        assert_eq!(cfg.resolve_secret().unwrap(), "sec_123");
        std::env::remove_var("ZF_TEST_FEISHU_SECRET_UNIT");
    }
}

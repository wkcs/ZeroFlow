//! ACP v3 长驻热会话内核（`AcpWarmSession`），统一支撑 `opencode`、`agy`、`qoder`、`dsh`、`grok-build` 等 ACP 插件。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, ForkRequest, ForkResult, InteractionMode, McpServerSpec,
    McpTransport, OptionPatch, OptionUpdateOutcome, OptionValue, PermissionEnforcement,
    PermissionModeDescriptor, PermissionReply, PermissionReplyDecision, QueueDeliveryMode,
    RewindRequest, RewindResult, SessionHealth, SideQuestionRequest, SideQuestionResult,
    TextChunkEvent, ToolFinishedEvent, ToolPolicySpec, ToolStartedEvent, TurnDiffEvent,
    TurnRequest, TurnTerminalEvent,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;

use crate::acp::{
    available_models_contains, build_prompt_blocks, find_effort_config_option,
    find_model_config_option, is_method_not_found_error, select_acp_auto_auth_method,
    to_acp_mcp_servers, write_json_line, AcpOpenGuard, AcpToolCallState, PendingState, RpcError,
    ScopeCleanup,
};
use crate::acp_modes::{
    build_acp_permission_result, check_acp_tool_policy_hard_deny, extract_acp_options_from_config,
    extract_acp_permission_modes, extract_acp_permission_request, find_mode_config_option,
    has_native_modes_block, resolve_acp_permission_modes_with_fallback,
};
use crate::acp_subagent::{parse_available_commands_update, AcpSubagentTracker};
use crate::acp_v3_native::{
    extract_acp_usage_update, extract_legacy_context_usage, extract_legacy_usage_update,
    AcpDialectHooks, MessageFingerprintTracker, TurnDiffAccumulator,
};
use crate::proc::{configure_isolated_command, kill_process_tree, process_group_has_descendants};

/// 打开长驻 ACP v3 热会话的启动配置。
pub struct AcpWarmConfig {
    pub binary: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub runtime_name: String,
    pub mcp_servers: Vec<McpServerSpec>,
    pub tool_policy: ToolPolicySpec,
    pub resume_session_id: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_mode: Option<String>,
    pub interaction_mode: InteractionMode,
    pub extra_options: Vec<OptionValue>,
    pub system_prompt: Option<String>,
    pub prepend_system_prompt_on_first_turn: bool,
    pub around_session_open: Option<AcpOpenGuard>,
    pub launch_only_modes: Vec<PermissionModeDescriptor>,
    pub launched_with_restart_only_mode: Option<String>,
    pub effort_requires_restart_if_unsupported_live: bool,
    /// 插件附带的受管资源守卫（如 `OverlayGuard` / `FallbackStageGuard`），确保子进程彻底退出后才释放。
    pub resource_guard: Option<Box<dyn Send + Sync>>,
    /// 运行时方言钩子（压缩、并发 steer、fork/rewind 与工具 Diff 提取）。
    pub dialect: AcpDialectHooks,
}

/// 组合单轮发送给 ACP 的提示词（首轮按需注入系统指令，后续轮次按需拼接增量系统提醒）。
pub fn compose_turn_prompt(
    system_prompt: Option<&str>,
    system_note: Option<&str>,
    prompt: &str,
    is_first_turn: bool,
    prepend_system_prompt: bool,
) -> String {
    let mut sections = Vec::new();
    if is_first_turn && prepend_system_prompt {
        if let Some(sys) = system_prompt.map(str::trim).filter(|s| !s.is_empty()) {
            sections.push(format!("[System Instructions]\n{sys}"));
        }
    }
    if let Some(note) = system_note.map(str::trim).filter(|s| !s.is_empty()) {
        sections.push(format!("[System Note]\n{note}"));
    }
    if sections.is_empty() {
        prompt.to_string()
    } else {
        sections.push(format!("[User Task]\n{prompt}"));
        sections.join("\n\n")
    }
}

/// 统一事件出口中枢：持唯一 `UnboundedSender`，确保 `SessionEnded` 至多发射一次且关闭后立刻终止 `events()` 泵。
pub struct EventHub {
    tx: std::sync::Mutex<Option<mpsc::UnboundedSender<AgentEvent>>>,
}

impl EventHub {
    pub fn new() -> (Arc<Self>, mpsc::UnboundedReceiver<AgentEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                tx: std::sync::Mutex::new(Some(tx)),
            }),
            rx,
        )
    }

    pub fn emit(&self, ev: AgentEvent) {
        if let Some(tx) = self.tx.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(ev);
        }
    }

    pub fn end_session(&self, reason: Option<String>) {
        let tx = self.tx.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(tx) = tx {
            let _ = tx.send(AgentEvent::SessionEnded(reason));
        }
    }
}

/// 将事件接收通道桥接至 ZPF `TypedSender`：
/// - 进程内 loopback（`AgentSession::local`）须后台 spawn 以防调用方同步 await `events()` 死锁；
/// - ZPF 真实跨边界流（`open_stream`）须 `out.accept()` 后保持 future 存活至流结束，避免 `finish_provider` 提前补发 `End`。
pub async fn pump_event_receiver_to_typed_sender(
    rx: mpsc::UnboundedReceiver<AgentEvent>,
    out: TypedSender<AgentEvent>,
) {
    let is_loopback = out.max_frame_size() == usize::MAX;
    out.accept();
    let pump = async move {
        let mut rx = rx;
        loop {
            tokio::select! {
                biased;
                _ = out.closed() => break,
                maybe_ev = rx.recv() => {
                    let Some(ev) = maybe_ev else {
                        break;
                    };
                    if out.send(&ev).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = out.end();
    };

    if is_loopback {
        tokio::spawn(pump);
    } else {
        pump.await;
    }
}

pub(crate) struct ActiveTurnState {
    pub(crate) turn_id: String,
    pub(crate) interrupted: bool,
    pub(crate) force_killed: bool,
    pub(crate) in_flight_prompts: u32,
    pub(crate) pending_error: Option<String>,
    pub(crate) any_interrupted: bool,
}

/// 统一会话互斥活动态：串行门控 `start_turn`、`compact_native` 与 `rewind_native`，彻底消除 `busy` 与活跃轮次竞态。
#[derive(Default)]
pub(crate) enum SessionActivity {
    #[default]
    Idle,
    Turn(ActiveTurnState),
    TurnFinishing,
    Compacting,
    Rewinding,
}

struct PendingPermissionEntry {
    turn_id: String,
    tx: oneshot::Sender<PermissionReply>,
}

#[derive(Debug, Clone)]
pub(crate) enum TurnOutcome {
    Completed { interrupted: bool },
    Failed { error: String, interrupted: bool },
}

/// 将新响应中的 `configOptions` / `modes` / `models` 字段增量合并到缓存的 `open_payload` 中，
/// 避免 `session/set_config_option` 返回精简载荷时抹除 `session/new` 原有的 `modes` 块。
fn merge_open_payload(dst: &mut Value, incoming: &Value) {
    let Some(inc_obj) = incoming.as_object() else {
        return;
    };
    if !dst.is_object() {
        *dst = Value::Object(serde_json::Map::new());
    }
    if let Some(dst_obj) = dst.as_object_mut() {
        for (k, v) in inc_obj {
            if !v.is_null() {
                dst_obj.insert(k.clone(), v.clone());
            }
        }
    }
}

/// 进程与协议状态共享内核（供后台 stdout 读循环、轮次监听任务与 `AgentSessionResource` 方法安全共用）。
pub(crate) struct AcpWarmCore {
    pub(crate) runtime_name: String,
    pub(crate) cwd: String,
    tool_policy: ToolPolicySpec,
    pub(crate) dialect: AcpDialectHooks,
    pub(crate) session_id: Mutex<Option<String>>,
    pub(crate) mcp_servers_json: Mutex<Vec<Value>>,
    pub(crate) stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Mutex<Option<Child>>,
    pub(crate) pending_rpc: Arc<Mutex<PendingState>>,
    next_rpc_id: AtomicU64,
    next_turn_seq: AtomicU64,
    next_perm_seq: AtomicU64,
    pub(crate) hub: Arc<EventHub>,
    suppress_session_updates: AtomicBool,
    steering_supported: AtomicBool,
    has_native_modes: AtomicBool,
    pub(crate) dynamic_compact_enabled: AtomicBool,
    pub(crate) cached_context_window: AtomicU64,
    pub(crate) last_used_tokens: AtomicU64,
    pub(crate) compacting_rpc_id: AtomicU64,
    pub(crate) alive: AtomicBool,
    pub(crate) busy: AtomicBool,
    pub(crate) closing: AtomicBool,
    pub(crate) activity: std::sync::Mutex<SessionActivity>,
    pending_permissions: Mutex<HashMap<String, PendingPermissionEntry>>,
    pending_permission_count: AtomicU32,
    subagent_tracker: std::sync::Mutex<AcpSubagentTracker>,
    tool_states: std::sync::Mutex<HashMap<String, AcpToolCallState>>,
    pub(crate) fingerprint_tracker: std::sync::Mutex<MessageFingerprintTracker>,
    pub(crate) diff_accumulator: std::sync::Mutex<TurnDiffAccumulator>,
    open_payload: Mutex<Value>,
    permission_modes: Mutex<Vec<PermissionModeDescriptor>>,
    current_mode: Mutex<Option<String>>,
    current_model: Mutex<Option<String>>,
    current_effort: Mutex<Option<String>>,
    launch_only_modes: Vec<PermissionModeDescriptor>,
    launched_with_restart_only_mode: Option<String>,
    effort_requires_restart_if_unsupported_live: bool,
    system_prompt: Option<String>,
    prepend_system_prompt_on_first_turn: bool,
    close_gate: Mutex<()>,
    resource_guard: std::sync::Mutex<Option<Box<dyn Send + Sync>>>,
}

impl AcpWarmCore {
    fn current_turn_id(&self) -> String {
        let act = self.activity.lock().unwrap_or_else(|e| e.into_inner());
        match &*act {
            SessionActivity::Turn(t) => t.turn_id.clone(),
            _ => String::new(),
        }
    }

    pub(crate) async fn register_rpc_waiter(
        &self,
    ) -> std::result::Result<(u64, oneshot::Receiver<std::result::Result<Value, RpcError>>), String>
    {
        let mut state = self.pending_rpc.lock().await;
        if state.closed {
            return Err(state
                .close_reason
                .clone()
                .unwrap_or_else(|| "ACP 通道已关闭".to_string()));
        }
        let id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        state.waiters.insert(id, tx);
        Ok((id, rx))
    }

    pub(crate) async fn rpc_call(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcError> {
        let (id, rx) = self
            .register_rpc_waiter()
            .await
            .map_err(RpcError::Transport)?;
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = write_json_line(&self.stdin, &payload).await {
            self.pending_rpc.lock().await.waiters.remove(&id);
            return Err(RpcError::Transport(err));
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(RpcError::Transport(format!(
                "ACP RPC `{method}` 响应通道关闭"
            ))),
            Err(_) => {
                self.pending_rpc.lock().await.waiters.remove(&id);
                Err(RpcError::Transport(format!("ACP RPC `{method}` 超时")))
            }
        }
    }

    async fn send_session_cancel(&self) {
        let sid = self.session_id.lock().await.clone();
        if let Some(sid) = sid {
            let note = json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": sid }
            });
            let _ = write_json_line(&self.stdin, &note).await;
        }
    }

    /// 撤回指定轮次（或全部）挂起中的双向权限审批，并自动唤醒对应 waiter 向 ACP 回传 `cancelled`。
    async fn withdraw_pending_permissions(&self, only_turn_id: Option<&str>) {
        let removed: Vec<String> = {
            let mut map = self.pending_permissions.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, entry)| {
                    only_turn_id.is_none_or(|tid| entry.turn_id == tid)
                })
                .map(|(k, _)| k.clone())
                .collect();
            for k in &keys {
                if map.remove(k).is_some() {
                    let _ = self.pending_permission_count.try_update(
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                        |v| Some(v.saturating_sub(1)),
                    );
                }
            }
            keys
        };
        for req_id in removed {
            self.hub.emit(AgentEvent::PermissionWithdrawn(req_id));
        }
    }

    /// 原子收口当前活跃轮次（保证单轮只发射一次终态事件，且 `activity=Idle` 与 `busy=false` 先于终态事件生效）。
    pub(crate) async fn finish_active_turn(
        &self,
        expected_turn_id: Option<&str>,
        outcome: TurnOutcome,
    ) {
        let taken = {
            let mut guard = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            let matches = match (&*guard, expected_turn_id) {
                (SessionActivity::Turn(cur), Some(tid)) => cur.turn_id == tid,
                (SessionActivity::Turn(_), None) => true,
                _ => false,
            };
            if matches {
                match std::mem::replace(&mut *guard, SessionActivity::TurnFinishing) {
                    SessionActivity::Turn(t) => Some(t),
                    _ => None,
                }
            } else {
                None
            }
        };
        let Some(turn) = taken else {
            return;
        };

        self.withdraw_pending_permissions(Some(&turn.turn_id)).await;

        let (interrupted, failed, error_msg) = match outcome {
            TurnOutcome::Completed { interrupted } => {
                (interrupted || turn.interrupted || turn.force_killed, false, None)
            }
            TurnOutcome::Failed { error, interrupted } => {
                let is_int = interrupted || turn.interrupted || turn.force_killed;
                if is_int {
                    (true, false, None)
                } else {
                    (false, true, Some(error))
                }
            }
        };

        let orphan_events = {
            let mut tracker = self
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.finalize_turn_orphans(&turn.turn_id, interrupted, failed)
        };
        for ev in orphan_events {
            self.hub.emit(ev);
        }

        self.tool_states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        // 在同一 activity 互斥锁内先归位 Idle 与 busy=false，再发射终态事件，确保零竞态
        {
            let mut guard = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*guard, SessionActivity::TurnFinishing) {
                *guard = SessionActivity::Idle;
                self.busy.store(false, Ordering::SeqCst);
            }
        }

        if let Some(err) = error_msg {
            self.hub.emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                turn_id: turn.turn_id,
                summary: None,
                error: Some(err),
                interrupted,
            }));
        } else {
            self.hub.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                turn_id: turn.turn_id,
                summary: None,
                error: None,
                interrupted,
            }));
        }
    }

    async fn apply_session_model(
        &self,
        session_id: &str,
        model: &str,
    ) -> std::result::Result<(), String> {
        let open_payload = self.open_payload.lock().await.clone();
        if let Some((config_id, current_val, contains_in_cfg)) =
            find_model_config_option(&open_payload, model)
        {
            if current_val.as_deref() == Some(model) {
                *self.current_model.lock().await = Some(model.to_string());
                return Ok(());
            }
            let only_in_available =
                !contains_in_cfg && available_models_contains(&open_payload, model);
            if !only_in_available {
                match self
                    .rpc_call(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": config_id,
                            "value": model,
                        }),
                        Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) => {
                        if let Some((_, updated_val, _)) = find_model_config_option(&res, model) {
                            if let Some(actual) = updated_val.as_deref() {
                                if actual != model {
                                    self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                                        "acp_model_mismatch:requested={model},actual={actual}"
                                    )));
                                }
                            }
                        }
                        if !res.is_null() {
                            let mut payload_guard = self.open_payload.lock().await;
                            merge_open_payload(&mut payload_guard, &res);
                            self.update_context_window_from_payload(&payload_guard, Some(model));
                        }
                        *self.current_model.lock().await = Some(model.to_string());
                        return Ok(());
                    }
                    Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {}
                    Err(RpcError::Server(msg)) => {
                        return Err(format!("切换 ACP 模型 `{model}` 失败: {msg}"));
                    }
                    Err(RpcError::Transport(err)) => return Err(err),
                }
            }
        }

        match self
            .rpc_call(
                "session/set_model",
                json!({ "sessionId": session_id, "modelId": model }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(res) => {
                if !res.is_null() {
                    let mut payload_guard = self.open_payload.lock().await;
                    merge_open_payload(&mut payload_guard, &res);
                    self.update_context_window_from_payload(&payload_guard, Some(model));
                }
                *self.current_model.lock().await = Some(model.to_string());
                Ok(())
            }
            Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {
                match self
                    .rpc_call(
                        "session/set_config_option",
                        json!({
                            "sessionId": session_id,
                            "configId": "model",
                            "value": model,
                        }),
                        Duration::from_secs(10),
                    )
                    .await
                {
                    Ok(res) => {
                        if !res.is_null() {
                            let mut payload_guard = self.open_payload.lock().await;
                            merge_open_payload(&mut payload_guard, &res);
                        }
                        *self.current_model.lock().await = Some(model.to_string());
                        Ok(())
                    }
                    Err(RpcError::Server(fallback_msg)) => {
                        self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                            "acp_set_model_unsupported:{model}:{fallback_msg}"
                        )));
                        Ok(())
                    }
                    Err(RpcError::Transport(err)) => Err(err),
                }
            }
            Err(RpcError::Server(msg)) => {
                self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                    "acp_set_model_failed:{model}:{msg}"
                )));
                Ok(())
            }
            Err(RpcError::Transport(err)) => Err(err),
        }
    }

    async fn apply_session_effort(
        &self,
        session_id: &str,
        effort: &str,
    ) -> std::result::Result<bool, String> {
        let config_payload = self.open_payload.lock().await.clone();
        let Some((config_id, current_val)) = find_effort_config_option(&config_payload) else {
            if self.effort_requires_restart_if_unsupported_live {
                if self.current_effort.lock().await.as_deref() == Some(effort) {
                    return Ok(true);
                }
                return Ok(false);
            }
            self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                "acp_effort_unsupported:{effort}"
            )));
            return Ok(true);
        };
        if current_val.as_deref() == Some(effort) {
            *self.current_effort.lock().await = Some(effort.to_string());
            return Ok(true);
        }
        match self
            .rpc_call(
                "session/set_config_option",
                json!({
                    "sessionId": session_id,
                    "configId": config_id,
                    "value": effort,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(res) => {
                if let Some((_, updated_val)) = find_effort_config_option(&res) {
                    if let Some(actual) = updated_val.as_deref() {
                        if actual != effort {
                            self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                                "acp_effort_mismatch:requested={effort},actual={actual}"
                            )));
                        }
                    }
                }
                if !res.is_null() {
                    let mut payload_guard = self.open_payload.lock().await;
                    merge_open_payload(&mut payload_guard, &res);
                }
                *self.current_effort.lock().await = Some(effort.to_string());
                Ok(true)
            }
            Err(RpcError::Server(msg)) => {
                Err(format!("设置 ACP 思考等级 `{effort}` 失败: {msg}"))
            }
            Err(RpcError::Transport(err)) => Err(err),
        }
    }

    /// 清除当前思考等级覆盖：优先按 `configOptions` 声明的默认值重置，缺失时尝试 `null`，
    /// 服务端不支持实时重置时诚实返回 `Ok(false)` 交由上层平滑重启会话。
    async fn apply_clear_session_effort(
        &self,
        session_id: &str,
    ) -> std::result::Result<bool, String> {
        let config_payload = self.open_payload.lock().await.clone();
        let Some((config_id, _)) = find_effort_config_option(&config_payload) else {
            let had_effort = self.current_effort.lock().await.is_some();
            if self.effort_requires_restart_if_unsupported_live && had_effort {
                return Ok(false);
            }
            *self.current_effort.lock().await = None;
            return Ok(true);
        };
        let reset_val = config_payload
            .get("configOptions")
            .and_then(Value::as_array)
            .and_then(|arr| arr.iter().find(|o| o.get("id").and_then(Value::as_str) == Some(config_id.as_str())))
            .and_then(|opt| {
                opt.get("defaultValue")
                    .or_else(|| opt.get("default_value"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| Value::String(s.to_string()))
                    .or_else(|| {
                        opt.get("options").and_then(Value::as_array).and_then(|choices| {
                            ["default", "auto", "none"].iter().find_map(|candidate| {
                                choices.iter().find_map(|c| {
                                    let v = c.get("value").and_then(Value::as_str)?.trim();
                                    v.eq_ignore_ascii_case(candidate)
                                        .then(|| Value::String(v.to_string()))
                                })
                            })
                        })
                    })
            })
            .unwrap_or(Value::Null);

        match self
            .rpc_call(
                "session/set_config_option",
                json!({
                    "sessionId": session_id,
                    "configId": config_id,
                    "value": reset_val,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(res) => {
                if !res.is_null() {
                    let mut payload_guard = self.open_payload.lock().await;
                    merge_open_payload(&mut payload_guard, &res);
                }
                *self.current_effort.lock().await = None;
                Ok(true)
            }
            Err(RpcError::Server(_)) => Ok(false),
            Err(RpcError::Transport(err)) => Err(err),
        }
    }

    /// 按序向 ACP 会话下发扩展 `configOptions`（强制剥离 `__zf_*` 合成 UI 选项）。
    async fn apply_session_extra_options(
        &self,
        session_id: &str,
        raw_options: &[OptionValue],
        strict: bool,
    ) -> std::result::Result<(), String> {
        let normalized: Vec<OptionValue> = raw_options
            .iter()
            .map(|extra| OptionValue {
                id: extra.id.trim().to_string(),
                value: extra.value.trim().to_string(),
            })
            .filter(|extra| !extra.id.is_empty() && !extra.value.is_empty())
            .collect();
        // 必须先 trim 再按 `__zf_` 前缀过滤，避免带前导空白的合成选项穿透下发。
        let filtered = zf_contracts::model_catalog::strip_synthetic_extra_options(&normalized);
        for extra in filtered {
            let cid = extra.id.as_str();
            let val = extra.value.as_str();
            match self
                .rpc_call(
                    "session/set_config_option",
                    json!({
                        "sessionId": session_id,
                        "configId": cid,
                        "value": val,
                    }),
                    Duration::from_secs(10),
                )
                .await
            {
                Ok(res) => {
                    if !res.is_null() {
                        let mut payload_guard = self.open_payload.lock().await;
                        merge_open_payload(&mut payload_guard, &res);
                    }
                }
                Err(RpcError::Server(msg)) if strict => {
                    return Err(format!("设置 ACP 选项 `{cid}={val}` 失败: {msg}"));
                }
                Err(RpcError::Transport(err)) if strict => {
                    return Err(err);
                }
                Err(_) => {}
            }
        }
        Ok(())
    }

    fn is_restart_only_mode(&self, mode_id: &str) -> bool {
        self.launch_only_modes
            .iter()
            .any(|m| m.requires_restart && m.id == mode_id)
    }

    /// 切换权限模式：返回 `Ok(OptionUpdateOutcome)`，遇到启动参数独占模式时返回 `RequiresRestart` 而不强杀当前会话。
    async fn apply_session_mode(
        &self,
        session_id: &str,
        target_mode: &str,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        let current = self.current_mode.lock().await.clone();
        if current.as_deref() == Some(target_mode) {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }

        // 启动参数独占模式切入或切出均必须平滑重启底层进程
        if self.is_restart_only_mode(target_mode)
            || (self.launched_with_restart_only_mode.is_some()
                && self.launched_with_restart_only_mode.as_deref() != Some(target_mode))
        {
            return Ok(OptionUpdateOutcome::RequiresRestart);
        }

        if !self.has_native_modes.load(Ordering::SeqCst) {
            // 网关兜底模式（ask / accept-edits / full-access）由 ZeroFlow 的 PermissionGateway
            // 在 PermissionRequested 回调层强制执行；硬性 tool_policy 拒绝则在适配器层立即 fail-closed 拦截。
            *self.current_mode.lock().await = Some(target_mode.to_string());
            return Ok(OptionUpdateOutcome::AppliedLive);
        }

        let payload = self.open_payload.lock().await.clone();
        if let Some((config_id, _)) = find_mode_config_option(&payload) {
            match self
                .rpc_call(
                    "session/set_config_option",
                    json!({
                        "sessionId": session_id,
                        "configId": config_id,
                        "value": target_mode,
                    }),
                    Duration::from_secs(10),
                )
                .await
            {
                Ok(res) => {
                    if !res.is_null() {
                        let mut payload_guard = self.open_payload.lock().await;
                        merge_open_payload(&mut payload_guard, &res);
                    }
                    *self.current_mode.lock().await = Some(target_mode.to_string());
                    return Ok(OptionUpdateOutcome::AppliedLive);
                }
                Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {}
                Err(RpcError::Server(msg)) => {
                    return Err(format!("切换 ACP 权限模式 `{target_mode}` 失败: {msg}"));
                }
                Err(RpcError::Transport(err)) => return Err(err),
            }
        }

        if has_native_modes_block(&payload) {
            match self
                .rpc_call(
                    "session/set_mode",
                    json!({
                        "sessionId": session_id,
                        "modeId": target_mode,
                    }),
                    Duration::from_secs(10),
                )
                .await
            {
                Ok(_) => {
                    *self.current_mode.lock().await = Some(target_mode.to_string());
                    return Ok(OptionUpdateOutcome::AppliedLive);
                }
                Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {
                    self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                        "acp_set_mode_unsupported:{target_mode}"
                    )));
                    *self.current_mode.lock().await = Some(target_mode.to_string());
                    return Ok(OptionUpdateOutcome::ApplyOnNextTurn);
                }
                Err(RpcError::Server(msg)) => {
                    return Err(format!("切换 ACP 权限模式 `{target_mode}` 失败: {msg}"));
                }
                Err(RpcError::Transport(err)) => return Err(err),
            }
        }

        *self.current_mode.lock().await = Some(target_mode.to_string());
        Ok(OptionUpdateOutcome::AppliedLive)
    }

    async fn resolve_plan_mode_id(&self) -> Option<String> {
        let modes = self.permission_modes.lock().await;
        modes.iter().find(|m| m.is_plan).map(|m| m.id.clone())
    }

    async fn resolve_default_non_plan_mode_id(&self) -> Option<String> {
        let modes = self.permission_modes.lock().await;
        modes
            .iter()
            .find(|m| !m.is_plan && m.rank == 1)
            .or_else(|| modes.iter().find(|m| !m.is_plan))
            .map(|m| m.id.clone())
    }

    /// 串行化彻底关闭子进程树、回收挂起审批与未决 RPC，并在子进程 100% 退出后释放插件资源守卫。
    async fn shutdown_all(&self, end_reason: Option<String>, send_cancel: bool) {
        let _gate = self.close_gate.lock().await;
        self.closing.store(true, Ordering::SeqCst);

        if send_cancel && self.alive.load(Ordering::SeqCst) {
            let _ = tokio::time::timeout(Duration::from_millis(300), self.send_session_cancel())
                .await;
        }

        self.withdraw_pending_permissions(None).await;

        let stdin_cleared = tokio::time::timeout(Duration::from_millis(200), async {
            *self.stdin.lock().await = None;
        })
        .await
        .is_ok();

        let child = self.child.lock().await.take();
        if let Some(mut child) = child {
            kill_process_tree(&mut child).await;
        }
        self.alive.store(false, Ordering::SeqCst);

        if !stdin_cleared {
            *self.stdin.lock().await = None;
        }

        self.pending_rpc
            .lock()
            .await
            .close_and_drain("ACP 会话已主动关闭".to_string());

        self.finish_active_turn(
            None,
            TurnOutcome::Completed { interrupted: true },
        )
        .await;

        self.hub.end_session(end_reason);

        // 仅在子进程树彻底退出后才销毁 Overlay / 临时目录守卫，严禁提前删除运行中子进程的配置目录
        let guard = self
            .resource_guard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(guard);
    }
}

async fn handle_v3_session_update(core: &Arc<AcpWarmCore>, params: &Value) {
    let Some(update) = params.get("update") else {
        return;
    };
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    let turn_id = core.current_turn_id();

    match kind {
        "available_commands_update" => {
            let cmds = parse_available_commands_update(update);
            core.update_compact_availability_from_commands(&cmds);
            core.hub.emit(AgentEvent::CommandsUpdated(cmds));
        }
        "subagent_update" | "subagent" | "subagent_lifecycle" => {
            let events = {
                let mut tracker = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                tracker.handle_subagent_update(update, &turn_id)
            };
            for ev in events {
                core.hub.emit(ev);
            }
        }
        "config_option_update" | "available_modes_update" | "current_mode_update" => {
            let (native_modes, cur_mode) = extract_acp_permission_modes(
                update,
                &core.launch_only_modes,
                PermissionEnforcement::Hybrid,
            );
            let options = extract_acp_options_from_config(update);
            if update.get("configOptions").is_some() || update.get("modes").is_some() {
                let mut payload_guard = core.open_payload.lock().await;
                merge_open_payload(&mut payload_guard, update);
            }
            if !native_modes.is_empty() {
                core.has_native_modes.store(true, Ordering::SeqCst);
                let (merged, _) = resolve_acp_permission_modes_with_fallback(
                    native_modes,
                    cur_mode.clone(),
                    &core.launch_only_modes,
                );
                *core.permission_modes.lock().await = merged.clone();
                if let Some(m) = cur_mode {
                    *core.current_mode.lock().await = Some(m);
                }
                core.hub.emit(AgentEvent::PermissionModesUpdated(merged));
            } else if let Some(cur) = update
                .get("currentModeId")
                .or_else(|| update.get("modeId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
            {
                *core.current_mode.lock().await = Some(cur);
            }
            if !options.is_empty() {
                core.hub.emit(AgentEvent::OptionsUpdated(options));
            }
        }
        "agent_message_chunk" => {
            if let Some(t) = update.pointer("/content/text").and_then(Value::as_str) {
                let (subagent_id, pre_ev) = {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.resolve_child_event_subagent(params, update, &turn_id)
                };
                if let Some(ev) = pre_ev {
                    core.hub.emit(ev);
                }
                core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                    turn_id,
                    subagent_id,
                    delta: t.to_string(),
                }));
            }
        }
        "agent_thought_chunk" => {
            if let Some(t) = update.pointer("/content/text").and_then(Value::as_str) {
                let (subagent_id, pre_ev) = {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.resolve_child_event_subagent(params, update, &turn_id)
                };
                if let Some(ev) = pre_ev {
                    core.hub.emit(ev);
                }
                core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                    turn_id,
                    subagent_id,
                    delta: t.to_string(),
                }));
            }
        }
        "tool_call" | "tool_call_update" => {
            let (subagent_id, pre_ev) = {
                let mut tracker = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                tracker.resolve_child_event_subagent(params, update, &turn_id)
            };
            if let Some(ev) = pre_ev {
                core.hub.emit(ev);
            }

            let cid = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("tool")
                .to_string();
            let mut to_emit = Vec::new();
            {
                let mut states = core.tool_states.lock().unwrap_or_else(|e| e.into_inner());
                let entry = states.entry(cid.clone()).or_default();
                entry.merge_update(update);

                let status = entry.status.as_deref().unwrap_or("");
                let is_terminal = matches!(status, "completed" | "failed");
                let ready_to_start = if kind == "tool_call" {
                    status != "pending"
                        || entry.has_meaningful_input()
                        || entry.has_distinct_title()
                } else {
                    is_terminal
                        || status == "in_progress"
                        || entry.has_meaningful_input()
                        || entry.has_distinct_title()
                };

                if !entry.started_emitted && ready_to_start {
                    let spec = entry.format_tool_spec();
                    to_emit.push(AgentEvent::ToolStarted(ToolStartedEvent {
                        turn_id: turn_id.clone(),
                        subagent_id: subagent_id.clone(),
                        call_id: cid.clone(),
                        spec_json: spec,
                    }));
                    entry.started_emitted = true;
                }

                if is_terminal && !entry.finished_emitted {
                    let is_err = status == "failed";
                    let out = entry.format_tool_output(is_err);
                    to_emit.push(AgentEvent::ToolFinished(ToolFinishedEvent {
                        turn_id: turn_id.clone(),
                        subagent_id,
                        call_id: cid.clone(),
                        is_error: is_err,
                        output: out,
                    }));
                    entry.finished_emitted = true;
                    states.remove(&cid);
                }
            }
            for ev in to_emit {
                core.hub.emit(ev);
            }
            if let Some(extractor) = core.dialect.extract_tool_diff {
                let entries = extractor(update);
                if !entries.is_empty() {
                    let maybe_diff = core
                        .diff_accumulator
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .merge_entries(&turn_id, entries);
                    if let Some(diff_ev) = maybe_diff {
                        core.hub.emit(AgentEvent::TurnDiff(diff_ev));
                    }
                }
            }
        }
        "usage_update" => {
            if let Some(snap) =
                extract_acp_usage_update(update, params.get("_meta"), core.fallback_context_window())
            {
                core.record_context_usage(snap);
            }
        }
        "x.ai/models/update" => {
            let cur_model = core.current_model.lock().await.clone();
            core.update_context_window_from_payload(update, cur_model.as_deref());
            if let Some(snap) =
                extract_acp_usage_update(update, params.get("_meta"), core.fallback_context_window())
            {
                core.record_context_usage(snap);
            }
        }
        "usage" => {
            let (usage, maybe_ctx) = extract_legacy_usage_update(update);
            core.hub.emit(AgentEvent::Usage(usage));
            if let Some(snap) = maybe_ctx {
                core.record_context_usage(snap);
            }
        }
        "context_usage" => {
            if let Some(snap) = extract_legacy_context_usage(update) {
                core.record_context_usage(snap);
            }
        }
        _ => {}
    }

    // 兼容 Grok 等通过任意 session/update._meta.totalTokens 透传上下文占用的方言
    if !matches!(kind, "usage_update" | "usage" | "context_usage" | "x.ai/models/update")
        && (params.get("_meta").is_some() || update.get("_meta").is_some())
    {
        if let Some(snap) =
            extract_acp_usage_update(update, params.get("_meta"), core.fallback_context_window())
        {
            core.record_context_usage(snap);
        }
    }
}

/// 长驻 ACP v3 热会话对象，直接实现 `zeroflow:runtime@3.0.0` 的 `AgentSessionResource`。
pub struct AcpWarmSession {
    core: Arc<AcpWarmCore>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
}

impl AcpWarmSession {
    /// 启动 ACP 子进程、完成握手建连并保持热态等待后续任意多轮 `start_turn`。
    pub async fn open(mut cfg: AcpWarmConfig) -> std::result::Result<Self, String> {
        let resource_guard = cfg.resource_guard.take();
        let around_open = cfg.around_session_open.take();

        let mut cmd = Command::new(&cfg.binary);
        cmd.args(&cfg.args)
            .current_dir(&cfg.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &cfg.env {
            cmd.env(k, v);
        }
        cmd.env("ZF_RUNTIME", &cfg.runtime_name);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                drop(resource_guard);
                return Err(format!(
                    "启动 ACP 进程 `{}` 失败: {e}",
                    cfg.binary.display()
                ));
            }
        };
        let Some(stdin) = child.stdin.take() else {
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("ACP stdin 不可用".into());
        };
        let Some(stdout) = child.stdout.take() else {
            drop(stdin);
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("ACP stdout 不可用".into());
        };
        let stderr = child.stderr.take();

        let stderr_tail: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(8)));
        let stderr_task = stderr.map(|stderr_pipe| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr_pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut buf = tail.lock().await;
                    if buf.len() >= 8 {
                        buf.pop_front();
                    }
                    buf.push_back(trimmed.to_string());
                }
            })
        });

        let (hub, event_rx) = EventHub::new();
        let initial_window = cfg.dialect.model_context_window_hint.unwrap_or(0);
        let initial_compact = cfg.dialect.effective_compact_policy().initial_enabled();
        let core = Arc::new(AcpWarmCore {
            runtime_name: cfg.runtime_name.clone(),
            cwd: cfg.cwd.display().to_string(),
            tool_policy: cfg.tool_policy.clone(),
            dialect: cfg.dialect.clone(),
            session_id: Mutex::new(None),
            mcp_servers_json: Mutex::new(Vec::new()),
            stdin: Arc::new(Mutex::new(Some(stdin))),
            child: Mutex::new(Some(child)),
            pending_rpc: Arc::new(Mutex::new(PendingState::new())),
            next_rpc_id: AtomicU64::new(1),
            next_turn_seq: AtomicU64::new(1),
            next_perm_seq: AtomicU64::new(1),
            hub,
            suppress_session_updates: AtomicBool::new(false),
            steering_supported: AtomicBool::new(false),
            has_native_modes: AtomicBool::new(false),
            dynamic_compact_enabled: AtomicBool::new(initial_compact),
            cached_context_window: AtomicU64::new(initial_window),
            last_used_tokens: AtomicU64::new(0),
            compacting_rpc_id: AtomicU64::new(0),
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            activity: std::sync::Mutex::new(SessionActivity::Idle),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(AcpSubagentTracker::new()),
            tool_states: std::sync::Mutex::new(HashMap::new()),
            fingerprint_tracker: std::sync::Mutex::new(MessageFingerprintTracker::default()),
            diff_accumulator: std::sync::Mutex::new(TurnDiffAccumulator::default()),
            open_payload: Mutex::new(Value::Null),
            permission_modes: Mutex::new(Vec::new()),
            current_mode: Mutex::new(cfg.launched_with_restart_only_mode.clone()),
            current_model: Mutex::new(None),
            current_effort: Mutex::new(
                cfg.reasoning_effort
                    .as_deref()
                    .map(str::trim)
                    .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
                    .map(ToString::to_string),
            ),
            launch_only_modes: cfg.launch_only_modes.clone(),
            launched_with_restart_only_mode: cfg.launched_with_restart_only_mode.clone(),
            effort_requires_restart_if_unsupported_live: cfg
                .effort_requires_restart_if_unsupported_live,
            system_prompt: cfg.system_prompt.clone(),
            prepend_system_prompt_on_first_turn: cfg.prepend_system_prompt_on_first_turn,
            close_gate: Mutex::new(()),
            resource_guard: std::sync::Mutex::new(resource_guard),
        });

        // 启动常驻 stdout 读循环：分发 RPC 响应、`session/update` 通知与双向挂起 `session/request_permission`
        let reader_core = Arc::clone(&core);
        let reader_stderr = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let has_method = val.get("method").and_then(Value::as_str).is_some();
                let id_opt = val.get("id").and_then(Value::as_u64);

                if !has_method {
                    if let Some(id) = id_opt {
                        // 在读取下一条 stdout 通知前原子清除压缩期标记，确保压缩完成后的首条新 usage_update 零竞态恢复
                        let _ = reader_core.compacting_rpc_id.compare_exchange(
                            id,
                            0,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        );
                        let waiter = reader_core.pending_rpc.lock().await.waiters.remove(&id);
                        if let Some(tx) = waiter {
                            if let Some(err) = val.get("error").filter(|v| !v.is_null()) {
                                let msg = err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("ACP RPC 返回错误")
                                    .to_string();
                                let _ = tx.send(Err(RpcError::Server(msg)));
                            } else {
                                let _ = tx.send(Ok(
                                    val.get("result").cloned().unwrap_or(Value::Null),
                                ));
                            }
                        }
                    }
                    continue;
                }

                let method = val["method"].as_str().unwrap_or("");
                let params = val.get("params").cloned().unwrap_or(Value::Null);
                let req_id_opt = val.get("id").filter(|v| !v.is_null()).cloned();

                if method == "session/update" {
                    let is_metadata_update = params
                        .pointer("/update/sessionUpdate")
                        .and_then(Value::as_str)
                        .is_some_and(|k| {
                            matches!(
                                k,
                                "available_commands_update"
                                    | "config_option_update"
                                    | "available_modes_update"
                                    | "current_mode_update"
                                    | "x.ai/models/update"
                            )
                        });
                    if is_metadata_update
                        || !reader_core.suppress_session_updates.load(Ordering::SeqCst)
                    {
                        handle_v3_session_update(&reader_core, &params).await;
                    }
                } else if method == "x.ai/models/update" {
                    let cur_model = reader_core.current_model.lock().await.clone();
                    reader_core.update_context_window_from_payload(&params, cur_model.as_deref());
                    if !reader_core.suppress_session_updates.load(Ordering::SeqCst) {
                        if let Some(snap) = extract_acp_usage_update(
                            &params,
                            params.get("_meta"),
                            reader_core.fallback_context_window(),
                        ) {
                            reader_core.record_context_usage(snap);
                        }
                    }
                } else if method == "session/request_permission" {
                    if let Some(rpc_req_id) = req_id_opt {
                        let options = params
                            .get("options")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        // 先在适配器层执行硬性 tool_policy fail-closed 拦截，命中时直接拒绝且不上报 PermissionRequested
                        if let Some(deny_reason) =
                            check_acp_tool_policy_hard_deny(&params, &reader_core.tool_policy)
                        {
                            let result_val = build_acp_permission_result(
                                &PermissionReply {
                                    decision: PermissionReplyDecision::Deny,
                                    feedback: Some(deny_reason),
                                    updated_input_json: None,
                                },
                                &options,
                            );
                            let stdin_for_perm = Arc::clone(&reader_core.stdin);
                            tokio::spawn(async move {
                                let reply_frame = json!({
                                    "jsonrpc": "2.0",
                                    "id": rpc_req_id,
                                    "result": result_val,
                                });
                                let _ = write_json_line(&stdin_for_perm, &reply_frame).await;
                            });
                            continue;
                        }

                        let turn_id = reader_core.current_turn_id();
                        let (subagent_id, pre_ev) = {
                            let mut tracker = reader_core
                                .subagent_tracker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner());
                            let tc = params.get("toolCall").unwrap_or(&Value::Null);
                            tracker.resolve_child_event_subagent(&params, tc, &turn_id)
                        };
                        if let Some(ev) = pre_ev {
                            reader_core.hub.emit(ev);
                        }

                        let perm_id = format!(
                            "acp-perm-{}",
                            reader_core.next_perm_seq.fetch_add(1, Ordering::SeqCst)
                        );
                        let perm_event = extract_acp_permission_request(
                            perm_id.clone(),
                            turn_id.clone(),
                            subagent_id,
                            &params,
                        );

                        let (ptx, prx) = oneshot::channel::<PermissionReply>();
                        {
                            let mut map = reader_core.pending_permissions.lock().await;
                            map.insert(
                                perm_id.clone(),
                                PendingPermissionEntry {
                                    turn_id,
                                    tx: ptx,
                                },
                            );
                            // 必须在发射 PermissionRequested 之前递增计数，避免调用方立即 health_check 看到 0
                            reader_core
                                .pending_permission_count
                                .fetch_add(1, Ordering::SeqCst);
                        }
                        reader_core
                            .hub
                            .emit(AgentEvent::PermissionRequested(perm_event));

                        let stdin_for_perm = Arc::clone(&reader_core.stdin);
                        tokio::spawn(async move {
                            let result_val = match prx.await {
                                Ok(reply) => build_acp_permission_result(&reply, &options),
                                Err(_) => json!({ "outcome": { "outcome": "cancelled" } }),
                            };
                            let reply_frame = json!({
                                "jsonrpc": "2.0",
                                "id": rpc_req_id,
                                "result": result_val,
                            });
                            let _ = write_json_line(&stdin_for_perm, &reply_frame).await;
                        });
                    }
                } else if let Some(req_id) = req_id_opt {
                    let stdin_for_err = Arc::clone(&reader_core.stdin);
                    tokio::spawn(async move {
                        let reply = json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "error": {
                                "code": -32601,
                                "message": "Method not found",
                            }
                        });
                        let _ = write_json_line(&stdin_for_err, &reply).await;
                    });
                }
            }

            if let Some(task) = stderr_task {
                let _ = tokio::time::timeout(Duration::from_millis(80), task).await;
            }

            reader_core.alive.store(false, Ordering::SeqCst);
            let tail_lines: Vec<String> = reader_stderr.lock().await.iter().cloned().collect();
            let reason = if tail_lines.is_empty() {
                "ACP 进程已退出或输出通道关闭".to_string()
            } else {
                format!(
                    "ACP 进程已退出或输出通道关闭（stderr: {}）",
                    tail_lines.join(" | ")
                )
            };
            reader_core
                .pending_rpc
                .lock()
                .await
                .close_and_drain(reason.clone());
            reader_core.withdraw_pending_permissions(None).await;

            if !reader_core.closing.load(Ordering::SeqCst) {
                reader_core
                    .finish_active_turn(
                        None,
                        TurnOutcome::Failed {
                            error: reason.clone(),
                            interrupted: false,
                        },
                    )
                    .await;
                reader_core.hub.end_session(Some(reason));
            }
        });

        let session = Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        };

        if let Err(err) = session.handshake(cfg, around_open).await {
            session.core.shutdown_all(Some(err.clone()), false).await;
            return Err(err);
        }

        Ok(session)
    }

    async fn handshake(
        &self,
        cfg: AcpWarmConfig,
        around_session_open: Option<AcpOpenGuard>,
    ) -> std::result::Result<(), String> {
        let init_result = self
            .core
            .rpc_call(
                "initialize",
                json!({
                    "protocolVersion": 1,
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false
                    }
                }),
                Duration::from_secs(20),
            )
            .await
            .map_err(RpcError::into_message)?;

        let steering_supported = init_result
            .pointer("/_meta/steering/supported")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        self.core
            .steering_supported
            .store(steering_supported, Ordering::SeqCst);

        if let Some(auth_method_id) = select_acp_auto_auth_method(&init_result, &cfg.env) {
            let _ = self
                .core
                .rpc_call(
                    "authenticate",
                    json!({ "methodId": auth_method_id }),
                    Duration::from_secs(15),
                )
                .await;
        }

        let mcp_caps = init_result.pointer("/agentCapabilities/mcpCapabilities");
        let allow_http = mcp_caps
            .and_then(|c| c.get("http"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let allow_sse = mcp_caps
            .and_then(|c| c.get("sse"))
            .and_then(Value::as_bool)
            .unwrap_or(mcp_caps.is_none());
        let filtered_mcps: Vec<McpServerSpec> = cfg
            .mcp_servers
            .iter()
            .filter(|srv| match srv.transport {
                McpTransport::Stdio => true,
                McpTransport::Http => allow_http,
                McpTransport::Sse => allow_sse,
            })
            .cloned()
            .collect();
        let mcp_arr = to_acp_mcp_servers(&filtered_mcps);
        *self.core.mcp_servers_json.lock().await = mcp_arr.clone();

        let open_result: std::result::Result<(String, Value), String> = {
            let _cleanup = match around_session_open {
                Some(hook) => Some(ScopeCleanup(Some(hook(&cfg.cwd)?))),
                None => None,
            };
            if let Some(rsid) = cfg
                .resume_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                self.core
                    .suppress_session_updates
                    .store(true, Ordering::SeqCst);
                let res = self
                    .core
                    .rpc_call(
                        "session/load",
                        json!({
                            "sessionId": rsid,
                            "cwd": cfg.cwd.display().to_string(),
                            "mcpServers": mcp_arr,
                        }),
                        Duration::from_secs(30),
                    )
                    .await;
                self.core
                    .suppress_session_updates
                    .store(false, Ordering::SeqCst);
                match res {
                    Ok(v) => {
                        let sid = v
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .unwrap_or(rsid)
                            .to_string();
                        Ok((sid, v))
                    }
                    Err(RpcError::Server(msg)) => {
                        Err(format!("ACP session/load 恢复会话 `{rsid}` 失败: {msg}"))
                    }
                    Err(RpcError::Transport(err)) => Err(err),
                }
            } else {
                let v = self
                    .core
                    .rpc_call(
                        "session/new",
                        json!({
                            "cwd": cfg.cwd.display().to_string(),
                            "mcpServers": mcp_arr,
                        }),
                        Duration::from_secs(30),
                    )
                    .await
                    .map_err(RpcError::into_message)?;
                let sid = v
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "ACP session/new 未返回 sessionId".to_string())?
                    .to_string();
                Ok((sid, v))
            }
        };
        let (bound_session_id, open_payload) = open_result?;

        *self.core.session_id.lock().await = Some(bound_session_id.clone());
        *self.core.open_payload.lock().await = open_payload.clone();
        self.core
            .update_context_window_from_payload(&open_payload, cfg.model.as_deref());

        // 提取原生权限模式列表（无原生列表时回退网关可真实强制的 ask / accept-edits / full-access）
        let (native_modes, native_current) = extract_acp_permission_modes(
            &open_payload,
            &self.core.launch_only_modes,
            PermissionEnforcement::Hybrid,
        );
        let has_native = !native_modes.is_empty();
        self.core
            .has_native_modes
            .store(has_native, Ordering::SeqCst);
        let (modes, default_mode) = resolve_acp_permission_modes_with_fallback(
            native_modes,
            native_current.clone(),
            &self.core.launch_only_modes,
        );
        let native_current_is_rank4 = native_current
            .as_deref()
            .and_then(|cur| modes.iter().find(|m| m.id == cur))
            .is_some_and(|m| m.rank == 4);
        let explicit_permission_mode = cfg
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty());
        let safe_convergence_mode = if explicit_permission_mode.is_none()
            && cfg.interaction_mode != InteractionMode::Plan
            && native_current_is_rank4
        {
            default_mode
                .as_deref()
                .filter(|def_id| Some(*def_id) != native_current.as_deref())
                .map(ToString::to_string)
        } else {
            None
        };
        *self.core.permission_modes.lock().await = modes.clone();
        if self.core.launched_with_restart_only_mode.is_none() {
            *self.core.current_mode.lock().await =
                native_current.clone().or_else(|| default_mode.clone());
        }

        self.core
            .hub
            .emit(AgentEvent::SessionBound(bound_session_id.clone()));
        if !modes.is_empty() {
            self.core.hub.emit(AgentEvent::PermissionModesUpdated(modes));
        }
        let options = extract_acp_options_from_config(&open_payload);
        if !options.is_empty() {
            self.core.hub.emit(AgentEvent::OptionsUpdated(options));
        }

        // 应用初始模型、思考等级、权限模式与额外选项
        if let Some(model) = cfg
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            self.core
                .apply_session_model(&bound_session_id, model)
                .await?;
        }
        if let Some(effort) = cfg
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            let _ = self
                .core
                .apply_session_effort(&bound_session_id, effort)
                .await?;
        }

        let initial_mode = match explicit_permission_mode {
            Some(m) => Some(m.to_string()),
            None if cfg.interaction_mode == InteractionMode::Plan => {
                self.core.resolve_plan_mode_id().await
            }
            None => safe_convergence_mode,
        };
        if let Some(mode_id) = initial_mode {
            if self.core.launched_with_restart_only_mode.as_deref() != Some(mode_id.as_str())
                && !self.core.is_restart_only_mode(&mode_id)
            {
                match self
                    .core
                    .apply_session_mode(&bound_session_id, &mode_id)
                    .await
                {
                    Ok(OptionUpdateOutcome::RequiresRestart) => {
                        self.core.hub.emit(AgentEvent::CapabilityDegraded(format!(
                            "acp_initial_mode_requires_restart:{mode_id}"
                        )));
                    }
                    Err(err) => {
                        self.core.hub.emit(AgentEvent::CapabilityDegraded(format!(
                            "acp_initial_mode_failed:{mode_id}:{err}"
                        )));
                    }
                    Ok(OptionUpdateOutcome::AppliedLive | OptionUpdateOutcome::ApplyOnNextTurn) => {}
                }
            }
        }

        let _ = self
            .core
            .apply_session_extra_options(&bound_session_id, &cfg.extra_options, false)
            .await;

        Ok(())
    }

    pub async fn bound_session_id(&self) -> Option<String> {
        self.core.session_id.lock().await.clone()
    }

    pub fn supports_steering(&self) -> bool {
        self.core.steering_supported.load(Ordering::SeqCst) || self.core.dialect.prompt_steers
    }

    pub async fn permission_modes(&self) -> Vec<PermissionModeDescriptor> {
        self.core.permission_modes.lock().await.clone()
    }

    #[cfg(all(test, unix))]
    pub(crate) fn core_for_test(&self) -> &Arc<AcpWarmCore> {
        &self.core
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for AcpWarmSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
        let rx_opt = self.event_rx.lock().await.take();
        if let Some(rx) = rx_opt {
            pump_event_receiver_to_typed_sender(rx, out).await;
        } else {
            out.accept();
            let _ = out.end();
        }
        Ok(())
    }

    async fn start_turn(
        &self,
        turn: TurnRequest,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err(format!(
                "{} ACP 会话已关闭",
                self.core.runtime_name
            )));
        }
        let Some(sid) = self.core.session_id.lock().await.clone() else {
            return Ok(WitResult::Err("ACP 会话尚未绑定 sessionId".into()));
        };

        // 与 compact / rewind 共享同一 activity 互斥态，确保单会话一次仅允许一项活跃操作
        let turn_num = self.core.next_turn_seq.fetch_add(1, Ordering::SeqCst);
        let turn_id = format!("acp-turn-{turn_num}");
        {
            let mut act = self
                .core
                .activity
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match &*act {
                SessionActivity::Idle => {}
                SessionActivity::Turn(_) | SessionActivity::TurnFinishing => {
                    return Ok(WitResult::Err(
                        "当前已有进行中的 ACP 轮次，请等待结束或使用 steer".into(),
                    ));
                }
                SessionActivity::Compacting => {
                    return Ok(WitResult::Err(
                        "当前正在执行会话压缩，请等待压缩完成后再发送消息".into(),
                    ));
                }
                SessionActivity::Rewinding => {
                    return Ok(WitResult::Err(
                        "当前正在执行会话回退，请等待完成后再发送消息".into(),
                    ));
                }
            }
            *act = SessionActivity::Turn(ActiveTurnState {
                turn_id: turn_id.clone(),
                interrupted: false,
                force_killed: false,
                in_flight_prompts: 1,
                pending_error: None,
                any_interrupted: false,
            });
            self.core.busy.store(true, Ordering::SeqCst);
        }

        let rollback_turn = || {
            let mut act = self
                .core
                .activity
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if matches!(&*act, SessionActivity::Turn(cur) if cur.turn_id == turn_id) {
                *act = SessionActivity::Idle;
                self.core.busy.store(false, Ordering::SeqCst);
            }
        };

        // 若本轮提供单轮覆写项，在发送 prompt 前尝试即时应用
        if let Some(model) = turn
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            if let Err(err) = self.core.apply_session_model(&sid, model).await {
                rollback_turn();
                return Ok(WitResult::Err(err));
            }
        }
        if let Some(effort) = turn
            .reasoning_effort_override
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            if let Err(err) = self.core.apply_session_effort(&sid, effort).await {
                rollback_turn();
                return Ok(WitResult::Err(err));
            }
        }
        let target_mode_override = if let Some(mode) = turn
            .permission_mode_override
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            Some(mode.to_string())
        } else if let Some(imode) = turn.interaction_mode_override {
            match imode {
                InteractionMode::Plan => self.core.resolve_plan_mode_id().await,
                InteractionMode::Default => {
                    let cur_is_plan = {
                        let cur = self.core.current_mode.lock().await.clone();
                        let modes = self.core.permission_modes.lock().await;
                        cur.as_deref()
                            .and_then(|id| modes.iter().find(|m| m.id == id))
                            .is_some_and(|m| m.is_plan)
                    };
                    if cur_is_plan {
                        self.core.resolve_default_non_plan_mode_id().await
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        };
        if let Some(mode_id) = target_mode_override {
            match self.core.apply_session_mode(&sid, &mode_id).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Ok(WitResult::Err(format!(
                        "切换权限模式 `{mode_id}` 需要重启会话（启动参数独占模式）"
                    )));
                }
                Err(err) => {
                    rollback_turn();
                    return Ok(WitResult::Err(err));
                }
                Ok(OptionUpdateOutcome::AppliedLive | OptionUpdateOutcome::ApplyOnNextTurn) => {}
            }
        }
        if !turn.extra_options_override.is_empty() {
            if let Err(err) = self
                .core
                .apply_session_extra_options(&sid, &turn.extra_options_override, true)
                .await
            {
                rollback_turn();
                return Ok(WitResult::Err(err));
            }
        }

        // 若在等待 apply_session_* 期间已收到中断/关闭信号，直接收口并不再发送 session/prompt
        let pre_interrupted = {
            let act = self
                .core
                .activity
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match &*act {
                SessionActivity::Turn(cur) if cur.turn_id == turn_id => {
                    cur.interrupted || cur.force_killed
                }
                _ => true,
            }
        };
        if pre_interrupted {
            self.core
                .finish_active_turn(
                    Some(&turn_id),
                    TurnOutcome::Completed { interrupted: true },
                )
                .await;
            return Ok(WitResult::Ok(turn_id));
        }

        {
            let mut tracker = self
                .core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.reset_for_new_turn();
        }
        self.core
            .tool_states
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.core
            .diff_accumulator
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_turn();

        let composed = compose_turn_prompt(
            self.core.system_prompt.as_deref(),
            turn.system_note.as_deref(),
            &turn.prompt,
            turn_num == 1,
            self.core.prepend_system_prompt_on_first_turn,
        );
        let prompt_for_cp = composed.clone();
        let prompt_blocks = build_prompt_blocks(composed, turn.attachments);

        let (rpc_id, rx) = match self.core.register_rpc_waiter().await {
            Ok(pair) => pair,
            Err(err) => {
                rollback_turn();
                return Ok(WitResult::Err(err));
            }
        };

        self.core.hub.emit(AgentEvent::TurnStarted(turn_id.clone()));

        let payload = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": prompt_blocks,
            }
        });
        if let Err(err) = write_json_line(&self.core.stdin, &payload).await {
            self.core.pending_rpc.lock().await.waiters.remove(&rpc_id);
            self.core
                .finish_active_turn(
                    Some(&turn_id),
                    TurnOutcome::Failed {
                        error: err.clone(),
                        interrupted: false,
                    },
                )
                .await;
            return Ok(WitResult::Err(err));
        }

        if self.core.dialect.rewind_via_agy_fork_meta || self.core.dialect.fork_rpc_method.is_some()
        {
            let cp = self
                .core
                .fingerprint_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record(&turn_id, &prompt_for_cp);
            self.core.hub.emit(AgentEvent::CheckpointRecorded(cp));
        }

        let core_for_watch = Arc::clone(&self.core);
        let tid_for_watch = turn_id.clone();
        tokio::spawn(async move {
            let outcome = match rx.await {
                Ok(Ok(val)) => {
                    let stop_reason = val
                        .get("stopReason")
                        .or_else(|| val.get("stop_reason"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let interrupted = matches!(
                        stop_reason.to_ascii_lowercase().as_str(),
                        "cancelled" | "canceled" | "interrupted" | "aborted"
                    );
                    TurnOutcome::Completed { interrupted }
                }
                Ok(Err(err)) => TurnOutcome::Failed {
                    error: err.into_message(),
                    interrupted: false,
                },
                Err(_) => TurnOutcome::Failed {
                    error: "ACP 通道意外关闭".into(),
                    interrupted: false,
                },
            };
            core_for_watch
                .complete_prompt_in_turn(&tid_for_watch, outcome)
                .await;
        });

        Ok(WitResult::Ok(turn_id))
    }

    async fn steer_turn(
        &self,
        turn_id: String,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let Some(sid) = self.core.session_id.lock().await.clone() else {
            return Ok(WitResult::Err("ACP 会话尚未绑定 sessionId".into()));
        };
        if self.core.dialect.prompt_steers {
            return Ok(self
                .core
                .steer_via_prompt(sid, turn_id, message, attachments)
                .await);
        }
        if !self.core.steering_supported.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("当前 ACP 服务端不支持回合内 steering".into()));
        }
        let prompt_blocks = build_prompt_blocks(message, attachments);
        match self
            .core
            .rpc_call(
                "_session/steering",
                json!({ "sessionId": sid, "prompt": prompt_blocks }),
                Duration::from_secs(15),
            )
            .await
        {
            Ok(v) => match v.get("outcome").and_then(Value::as_str) {
                Some("injected") => Ok(WitResult::Ok(())),
                Some("promptRequired") => Ok(WitResult::Err("当前无活跃回合可注入 steering".into())),
                other => Ok(WitResult::Err(format!(
                    "ACP steering 返回未知 outcome: {}",
                    other.unwrap_or("<missing>")
                ))),
            },
            Err(err) => Ok(WitResult::Err(err.into_message())),
        }
    }

    async fn interrupt_turn(
        &self,
        turn_id: String,
        force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        {
            let mut act = self
                .core
                .activity
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !turn_id.is_empty() {
                match &mut *act {
                    SessionActivity::Turn(cur) if cur.turn_id == turn_id => {
                        cur.interrupted = true;
                        if force {
                            cur.force_killed = true;
                        }
                    }
                    // 陈旧或不匹配的 turn_id 必须直接忽略，避免误撤回/误杀新轮次或空闲热会话
                    _ => return Ok(WitResult::Ok(())),
                }
            } else if let SessionActivity::Turn(cur) = &mut *act {
                cur.interrupted = true;
                if force {
                    cur.force_killed = true;
                }
            }
        }

        if force {
            // 第二段强制终止：整树回收进程组并确定性收口当前轮次与挂起审批
            self.core
                .shutdown_all(Some("force_interrupted".into()), false)
                .await;
            return Ok(WitResult::Ok(()));
        }

        // 第一段优雅中断：撤回阻塞中的权限审批并发送 ACP `session/cancel`，保持子进程存活
        let filter_tid = (!turn_id.is_empty()).then_some(turn_id.as_str());
        self.core.withdraw_pending_permissions(filter_tid).await;
        self.core.send_session_cancel().await;
        Ok(WitResult::Ok(()))
    }

    async fn respond_permission(
        &self,
        request_id: String,
        reply: PermissionReply,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let entry = {
            let mut map = self.core.pending_permissions.lock().await;
            let taken = map.remove(&request_id);
            if taken.is_some() {
                let _ = self.core.pending_permission_count.try_update(
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                    |v| Some(v.saturating_sub(1)),
                );
            }
            taken
        };
        if let Some(entry) = entry {
            let _ = entry.tx.send(reply);
            Ok(WitResult::Ok(()))
        } else {
            Ok(WitResult::Err(format!("未找到待审批权限请求: {request_id}")))
        }
    }

    async fn respond_user_input(
        &self,
        _request_id: String,
        _answers_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err(
            "当前 ACP 协议未启用原生用户输入回调通道".into(),
        ))
    }

    async fn update_options(
        &self,
        patch: OptionPatch,
    ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("ACP 会话已关闭，无法更新选项".into()));
        }
        let Some(sid) = self.core.session_id.lock().await.clone() else {
            return Ok(WitResult::Err("ACP 会话尚未绑定 sessionId".into()));
        };

        let mut outcome = OptionUpdateOutcome::AppliedLive;

        // 1. 先检查权限模式/Plan 切换是否命中启动参数独占模式（需重启）
        let target_mode = patch
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| match patch.interaction_mode {
                Some(InteractionMode::Plan) => Some("__plan__".to_string()),
                Some(InteractionMode::Default) => Some("__default__".to_string()),
                None => None,
            });

        if let Some(mode_req) = target_mode {
            let resolved_mode = if mode_req == "__plan__" {
                self.core.resolve_plan_mode_id().await
            } else if mode_req == "__default__" {
                let cur_is_plan = {
                    let cur = self.core.current_mode.lock().await.clone();
                    let modes = self.core.permission_modes.lock().await;
                    cur.as_deref()
                        .and_then(|id| modes.iter().find(|m| m.id == id))
                        .is_some_and(|m| m.is_plan)
                };
                if cur_is_plan {
                    self.core.resolve_default_non_plan_mode_id().await
                } else {
                    None
                }
            } else {
                Some(mode_req)
            };

            if let Some(mode_id) = resolved_mode {
                match self.core.apply_session_mode(&sid, &mode_id).await {
                    Ok(OptionUpdateOutcome::RequiresRestart) => {
                        return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                    }
                    Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                        outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                    }
                    Ok(OptionUpdateOutcome::AppliedLive) => {}
                    Err(e) => return Ok(WitResult::Err(e)),
                }
            }
        }

        // 2. 热切模型
        if let Some(model) = patch
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            if let Err(e) = self.core.apply_session_model(&sid, model).await {
                return Ok(WitResult::Err(e));
            }
        }

        // 3. 热切或清除思考等级
        if let Some(effort) = patch
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            match self.core.apply_session_effort(&sid, effort).await {
                Ok(true) => {}
                Ok(false) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Err(e) => return Ok(WitResult::Err(e)),
            }
        } else if patch.clear_reasoning_effort {
            match self.core.apply_clear_session_effort(&sid).await {
                Ok(true) => {}
                Ok(false) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Err(e) => return Ok(WitResult::Err(e)),
            }
        }

        // 4. 其余泛化 configOptions（自动剥离 __zf_* 合成 UI 选项）
        let _ = self
            .core
            .apply_session_extra_options(&sid, &patch.extra_options, false)
            .await;

        Ok(WitResult::Ok(outcome))
    }

    async fn compact(
        &self,
        instructions: Option<String>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(self.core.compact_native(instructions).await)
    }

    async fn stop_subagent(
        &self,
        subagent_id: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let active = self
            .core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_active(&subagent_id);
        if !active {
            return Ok(WitResult::Err(format!("未找到活跃子代理: {subagent_id}")));
        }
        let Some(sid) = self.core.session_id.lock().await.clone() else {
            return Ok(WitResult::Err("ACP 会话尚未绑定 sessionId".into()));
        };
        match self
            .core
            .rpc_call(
                "_session/stop_subagent",
                json!({ "sessionId": sid, "subagentId": subagent_id }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => Ok(WitResult::Ok(())),
            Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => Ok(WitResult::Err(
                "当前 ACP 服务端不支持单独终止子代理".into(),
            )),
            Err(err) => Ok(WitResult::Err(err.into_message())),
        }
    }

    async fn fork(&self, req: ForkRequest) -> zpf_sdk::Result<WitResult<ForkResult, String>> {
        Ok(self.core.fork_native(req).await)
    }

    async fn rewind(
        &self,
        req: RewindRequest,
    ) -> zpf_sdk::Result<WitResult<RewindResult, String>> {
        Ok(self.core.rewind_native(req).await)
    }

    async fn enqueue_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err(format!(
            "{} 当前不支持原生跟进队列",
            self.core.runtime_name
        )))
    }

    async fn configure_queue(
        &self,
        _steering_mode: Option<QueueDeliveryMode>,
        _followup_mode: Option<QueueDeliveryMode>,
        _clear: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err(format!(
            "{} 当前不支持原生队列策略配置",
            self.core.runtime_name
        )))
    }

    async fn set_auto_compaction(&self, _enabled: bool) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err(format!(
            "{} 当前不支持自动压缩开关",
            self.core.runtime_name
        )))
    }

    async fn ask_side_question(
        &self,
        _req: SideQuestionRequest,
    ) -> zpf_sdk::Result<WitResult<SideQuestionResult, String>> {
        Ok(WitResult::Err(format!(
            "{} 当前不支持原生支线问答",
            self.core.runtime_name
        )))
    }

    async fn get_session_diff(
        &self,
    ) -> zpf_sdk::Result<WitResult<Option<TurnDiffEvent>, String>> {
        Ok(self.core.get_session_diff_native())
    }

    async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
        let pid_opt = {
            let mut guard = self.core.child.lock().await;
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(_)) => {
                        *guard = None;
                        self.core.alive.store(false, Ordering::SeqCst);
                        None
                    }
                    Ok(None) => child.id(),
                    Err(_) => None,
                },
                None => None,
            }
        };
        let alive = pid_opt.is_some()
            && self.core.alive.load(Ordering::SeqCst)
            && !self.core.closing.load(Ordering::SeqCst);
        let busy = self.core.busy.load(Ordering::SeqCst);
        let pending_permission_count = self.core.pending_permission_count.load(Ordering::SeqCst);
        let has_parked = self
            .core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_parked_subagents();
        let has_descendants = if alive && !busy {
            match pid_opt {
                Some(pid) => process_group_has_descendants(pid).await,
                None => false,
            }
        } else {
            false
        };

        Ok(SessionHealth {
            alive,
            busy,
            has_active_background_work: has_parked || has_descendants,
            pending_permission_count,
        })
    }

    async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
        self.core.shutdown_all(Some("closed".into()), true).await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.core.shutdown_all(Some("released".into()), true).await;
    }
}

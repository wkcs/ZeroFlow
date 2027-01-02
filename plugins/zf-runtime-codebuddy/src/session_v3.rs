//! CodeBuddy v3 长驻 `stream-json` 多轮热会话：
//! 彻底清除危险的盲放 `control_request` 与硬编码 `bypassPermissions`，
//! 接入双向 `PermissionRequested` -> `respond_permission` 审批闭环、硬性 `tool_policy` 前置拦截与嵌套 Subagent 归因。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::model_catalog::strip_synthetic_extra_options;
use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, ForkRequest, ForkResult, InteractionMode, OptionPatch,
    OptionUpdateOutcome, OptionValue, PermissionReply, PermissionReplyDecision, QueueDeliveryMode,
    RewindRequest, RewindResult, SessionHealth, SessionOpenSpec, SideQuestionRequest,
    SideQuestionResult, SlashCommandDescriptor, TextChunkEvent, TokenUsage, ToolPolicySpec,
    TurnDiffEvent, TurnRequest, TurnTerminalEvent, UserInputRequestEvent,
};
use zf_runtime_kit::acp_v3::{pump_event_receiver_to_typed_sender, EventHub};
use zf_runtime_kit::command_scan::classify_slash_command_kind;
use zf_runtime_kit::proc::{
    configure_isolated_command, kill_process_tree, process_group_has_descendants,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;

use crate::permissions::{
    build_codebuddy_permission_control_response, build_deny_control_response,
    build_error_control_response, build_permission_request_event,
    build_user_input_control_response, check_tool_policy_hard_deny, validate_updated_input_json,
    CODEBUDDY_MODE_DEFAULT, CODEBUDDY_MODE_PLAN,
};
use crate::subagent::CodeBuddySubagentTracker;
use crate::{
    build_codebuddy_user_line, parse_codebuddy_message_events, prepare_codebuddy_launch,
    CodeBuddyResourcesGuard,
};

struct PendingControlRpc {
    closed: bool,
    close_reason: Option<String>,
    waiters: HashMap<String, oneshot::Sender<std::result::Result<Value, String>>>,
}

impl PendingControlRpc {
    fn new() -> Self {
        Self {
            closed: false,
            close_reason: None,
            waiters: HashMap::new(),
        }
    }

    fn close_and_drain(&mut self, reason: String) {
        self.closed = true;
        self.close_reason = Some(reason.clone());
        for (_, tx) in self.waiters.drain() {
            let _ = tx.send(Err(reason.clone()));
        }
    }
}

struct ActiveTurnState {
    turn_id: String,
    interrupted: bool,
    force_killed: bool,
    pending_results: usize,
    streamed_text_by_scope: HashMap<Option<String>, bool>,
    streamed_thinking_by_scope: HashMap<Option<String>, bool>,
}

impl ActiveTurnState {
    fn new(turn_id: String) -> Self {
        Self {
            turn_id,
            interrupted: false,
            force_killed: false,
            pending_results: 1,
            streamed_text_by_scope: HashMap::new(),
            streamed_thinking_by_scope: HashMap::new(),
        }
    }
}

struct PendingPermissionEntry {
    turn_id: String,
    tx: oneshot::Sender<PermissionReply>,
}

struct PendingUserInputEntry {
    turn_id: String,
    tx: oneshot::Sender<String>,
}

enum TurnOutcome {
    Completed {
        summary: Option<String>,
        interrupted: bool,
    },
    Failed {
        error: String,
        interrupted: bool,
    },
}

struct CodeBuddyWarmCore {
    tool_policy: ToolPolicySpec,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Mutex<Option<Child>>,
    pending_control: Arc<Mutex<PendingControlRpc>>,
    next_ctrl_seq: AtomicU64,
    next_turn_seq: AtomicU64,
    next_perm_seq: AtomicU64,
    next_input_seq: AtomicU64,
    hub: Arc<EventHub>,
    alive: AtomicBool,
    busy: AtomicBool,
    closing: AtomicBool,
    bound_session_id: std::sync::Mutex<Option<String>>,
    active_turn: std::sync::Mutex<Option<ActiveTurnState>>,
    pending_permissions: Mutex<HashMap<String, PendingPermissionEntry>>,
    pending_user_inputs: Mutex<HashMap<String, PendingUserInputEntry>>,
    pending_permission_count: AtomicU32,
    subagent_tracker: std::sync::Mutex<CodeBuddySubagentTracker>,
    current_mode: Mutex<String>,
    last_non_plan_mode: Mutex<String>,
    current_model: Mutex<Option<String>>,
    current_effort: Mutex<Option<String>>,
    close_gate: Mutex<()>,
    resource_guard: std::sync::Mutex<Option<CodeBuddyResourcesGuard>>,
}

impl CodeBuddyWarmCore {
    fn current_turn_id(&self) -> String {
        self.active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| t.turn_id.clone())
            .unwrap_or_default()
    }

    fn bind_session_id_if_changed(&self, sid: &str) {
        let trimmed = sid.trim();
        if trimmed.is_empty() {
            return;
        }
        let should_emit = {
            let mut guard = self
                .bound_session_id
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if guard.as_deref() == Some(trimmed) {
                false
            } else {
                *guard = Some(trimmed.to_string());
                true
            }
        };
        if should_emit {
            self.hub.emit(AgentEvent::SessionBound(trimmed.to_string()));
        }
    }

    async fn write_stdin_json(&self, payload: &Value) -> std::result::Result<(), String> {
        let mut bytes =
            serde_json::to_vec(payload).map_err(|e| format!("序列化 CodeBuddy JSON 失败: {e}"))?;
        bytes.push(b'\n');
        self.write_stdin_bytes(&bytes).await
    }

    async fn write_stdin_bytes(&self, bytes: &[u8]) -> std::result::Result<(), String> {
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err("CodeBuddy stdin 管道已关闭".to_string());
        };
        stdin
            .write_all(bytes)
            .await
            .map_err(|e| format!("写入 CodeBuddy stdin 失败: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("刷新 CodeBuddy stdin 失败: {e}"))?;
        Ok(())
    }

    async fn send_control_request(
        &self,
        request_body: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, String> {
        let req_id = format!(
            "zf-cb-ctrl-{}",
            self.next_ctrl_seq.fetch_add(1, Ordering::SeqCst)
        );
        let rx = {
            let mut pending = self.pending_control.lock().await;
            if pending.closed {
                return Err(pending
                    .close_reason
                    .clone()
                    .unwrap_or_else(|| "CodeBuddy 控制通道已关闭".to_string()));
            }
            let (tx, rx) = oneshot::channel();
            pending.waiters.insert(req_id.clone(), tx);
            rx
        };
        let frame = json!({
            "type": "control_request",
            "request_id": req_id,
            "request": request_body,
        });
        if let Err(err) = self.write_stdin_json(&frame).await {
            self.pending_control.lock().await.waiters.remove(&req_id);
            return Err(err);
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("CodeBuddy control_response 通道关闭".into()),
            Err(_) => {
                self.pending_control.lock().await.waiters.remove(&req_id);
                Err("等待 CodeBuddy control_response 超时".into())
            }
        }
    }

    fn decrement_pending_perm_count(&self) {
        let _ = self
            .pending_permission_count
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            });
    }

    async fn withdraw_pending_interactions(&self, only_turn_id: Option<&str>) {
        let removed_perms: Vec<String> = {
            let mut map = self.pending_permissions.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| only_turn_id.is_none_or(|tid| e.turn_id == tid))
                .map(|(k, _)| k.clone())
                .collect();
            for k in &keys {
                if map.remove(k).is_some() {
                    self.decrement_pending_perm_count();
                }
            }
            keys
        };
        for req_id in removed_perms {
            self.hub.emit(AgentEvent::PermissionWithdrawn(req_id));
        }

        let removed_inputs: Vec<String> = {
            let mut map = self.pending_user_inputs.lock().await;
            let keys: Vec<String> = map
                .iter()
                .filter(|(_, e)| only_turn_id.is_none_or(|tid| e.turn_id == tid))
                .map(|(k, _)| k.clone())
                .collect();
            for k in &keys {
                if map.remove(k).is_some() {
                    self.decrement_pending_perm_count();
                }
            }
            keys
        };
        for req_id in removed_inputs {
            self.hub.emit(AgentEvent::PermissionWithdrawn(req_id));
        }
    }

    async fn finish_active_turn(&self, expected_turn_id: Option<&str>, outcome: TurnOutcome) {
        let taken = {
            let mut guard = self.active_turn.lock().unwrap_or_else(|e| e.into_inner());
            let matches = match (guard.as_ref(), expected_turn_id) {
                (Some(cur), Some(tid)) => cur.turn_id == tid,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if matches {
                guard.take()
            } else {
                None
            }
        };
        let Some(turn) = taken else {
            return;
        };

        self.withdraw_pending_interactions(Some(&turn.turn_id)).await;

        let (summary, error_msg, interrupted) = match outcome {
            TurnOutcome::Completed {
                summary,
                interrupted,
            } => (summary, None, interrupted || turn.interrupted || turn.force_killed),
            TurnOutcome::Failed { error, interrupted } => {
                let is_int = interrupted || turn.interrupted || turn.force_killed;
                if is_int {
                    (None, None, true)
                } else {
                    (None, Some(error), false)
                }
            }
        };

        let orphan_events = {
            let mut tracker = self
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.finalize_turn_orphans(&turn.turn_id, interrupted, error_msg.is_some())
        };
        for ev in orphan_events {
            self.hub.emit(ev);
        }

        // 先置 busy=false 再发终态事件，消除 health_check 竞态
        self.busy.store(false, Ordering::SeqCst);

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
                summary,
                error: None,
                interrupted,
            }));
        }
    }

    async fn apply_mode_live(
        &self,
        mode_id: &str,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        if self.current_mode.lock().await.as_str() == mode_id {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        match self
            .send_control_request(
                json!({ "subtype": "set_permission_mode", "mode": mode_id }),
                Duration::from_secs(5),
            )
            .await
        {
            Ok(_) => {
                *self.current_mode.lock().await = mode_id.to_string();
                if mode_id != CODEBUDDY_MODE_PLAN {
                    *self.last_non_plan_mode.lock().await = mode_id.to_string();
                }
                Ok(OptionUpdateOutcome::AppliedLive)
            }
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    Err(err)
                } else {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                }
            }
        }
    }

    async fn apply_model_live(
        &self,
        model: &str,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        if self.current_model.lock().await.as_deref() == Some(model) {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        match self
            .send_control_request(
                json!({ "subtype": "set_model", "model": model }),
                Duration::from_secs(5),
            )
            .await
        {
            Ok(_) => {
                *self.current_model.lock().await = Some(model.to_string());
                Ok(OptionUpdateOutcome::AppliedLive)
            }
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    Err(err)
                } else {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                }
            }
        }
    }

    async fn apply_effort_live(
        &self,
        effort: &str,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        if self.current_effort.lock().await.as_deref() == Some(effort) {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        match self
            .send_control_request(
                json!({
                    "subtype": "apply_flag_settings",
                    "settings": { "effortLevel": effort }
                }),
                Duration::from_secs(5),
            )
            .await
        {
            Ok(_) => {
                *self.current_effort.lock().await = Some(effort.to_string());
                Ok(OptionUpdateOutcome::AppliedLive)
            }
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    Err(err)
                } else {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                }
            }
        }
    }

    /// 清除当前会话思考等级覆盖：下发 `apply_flag_settings { effortLevel: null }`，不支持则返回 `RequiresRestart`。
    async fn apply_clear_effort_live(
        &self,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        match self
            .send_control_request(
                json!({
                    "subtype": "apply_flag_settings",
                    "settings": { "effortLevel": Value::Null }
                }),
                Duration::from_secs(5),
            )
            .await
        {
            Ok(_) => {
                *self.current_effort.lock().await = None;
                Ok(OptionUpdateOutcome::AppliedLive)
            }
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    Err(err)
                } else {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                }
            }
        }
    }

    /// 下发泛化扩展选项（先 trim 再剥离 `__zf_*` 合成选项，并将 `"true"`/`"false"` 转为 JSON 布尔值）。
    async fn apply_extra_options_live(
        &self,
        raw_options: &[OptionValue],
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        if raw_options.is_empty() {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        let normalized: Vec<OptionValue> = raw_options
            .iter()
            .map(|opt| OptionValue {
                id: opt.id.trim().to_string(),
                value: opt.value.trim().to_string(),
            })
            .filter(|opt| !opt.id.is_empty() && !opt.value.is_empty())
            .collect();
        let filtered = strip_synthetic_extra_options(&normalized);
        if filtered.is_empty() {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }

        let mut settings_map = serde_json::Map::new();
        for opt in filtered {
            let val = match opt.value.to_ascii_lowercase().as_str() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => Value::String(opt.value),
            };
            settings_map.insert(opt.id, val);
        }

        match self
            .send_control_request(
                json!({
                    "subtype": "apply_flag_settings",
                    "settings": Value::Object(settings_map),
                }),
                Duration::from_secs(5),
            )
            .await
        {
            Ok(_) => Ok(OptionUpdateOutcome::AppliedLive),
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    Err(err)
                } else {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                }
            }
        }
    }

    async fn shutdown_all(&self, end_reason: Option<String>, graceful_eof: bool) {
        let _gate = self.close_gate.lock().await;
        self.closing.store(true, Ordering::SeqCst);

        self.withdraw_pending_interactions(None).await;

        let stdin_closed = tokio::time::timeout(Duration::from_millis(200), async {
            *self.stdin.lock().await = None;
        })
        .await
        .is_ok();

        let child_opt = self.child.lock().await.take();
        if let Some(mut child) = child_opt {
            if graceful_eof {
                if tokio::time::timeout(Duration::from_millis(400), child.wait())
                    .await
                    .is_err()
                {
                    kill_process_tree(&mut child).await;
                }
            } else {
                kill_process_tree(&mut child).await;
            }
        }
        self.alive.store(false, Ordering::SeqCst);

        if !stdin_closed {
            *self.stdin.lock().await = None;
        }

        self.pending_control
            .lock()
            .await
            .close_and_drain("CodeBuddy 会话已关闭".into());

        self.finish_active_turn(
            None,
            TurnOutcome::Completed {
                summary: None,
                interrupted: true,
            },
        )
        .await;

        self.hub.end_session(end_reason);

        // 仅在子进程彻底退出后释放 CODEBUDDY_CONFIG_DIR Overlay 与临时目录
        let guard = self
            .resource_guard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(guard);
    }
}

/// 解析 CodeBuddy `system/init` 帧内下发的斜杠命令列表（兼容对象数组与字符串数组），并执行 `mcp_prompt` 归类。
fn parse_codebuddy_init_commands(v: &Value) -> Vec<SlashCommandDescriptor> {
    let raw_arr = v
        .get("commands")
        .or_else(|| v.get("slash_commands"))
        .or_else(|| v.get("slashCommands"))
        .and_then(Value::as_array);
    let Some(items) = raw_arr else {
        return Vec::new();
    };

    let mut out: Vec<SlashCommandDescriptor> = Vec::new();
    let mut index_by_key = HashMap::<String, usize>::new();
    for item in items {
        let (raw_name, description, argument_hint, source, aliases, raw_kind) = match item {
            Value::String(s) => (s.as_str(), None, None, Some("init".to_string()), Vec::new(), Some("command")),
            Value::Object(map) => {
                let Some(n) = map.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let desc = map
                    .get("menuDescription")
                    .or_else(|| map.get("description"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let hint = map
                    .get("argumentHint")
                    .or_else(|| map.get("argument_hint"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let src = map
                    .get("source")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| {
                        Some(
                            if map.get("builtin").and_then(Value::as_bool).unwrap_or(false) {
                                "builtin"
                            } else {
                                "init"
                            }
                            .to_string(),
                        )
                    });
                let aliases = map
                    .get("aliases")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(|s| s.trim().trim_start_matches('/').to_string())
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let kind = map.get("kind").and_then(Value::as_str);
                (n, desc, hint, src, aliases, kind)
            }
            _ => continue,
        };

        let name = raw_name.trim().trim_start_matches('/').trim().to_string();
        if name.is_empty() || name.starts_with("__") {
            continue;
        }
        let kind = classify_slash_command_kind(&name, source.as_deref(), raw_kind);
        let key = name.to_ascii_lowercase();
        let desc_obj = SlashCommandDescriptor {
            name,
            description,
            argument_hint,
            kind,
            aliases,
            insert_only: false,
            source,
        };
        if let Some(&idx) = index_by_key.get(&key) {
            if out[idx].description.is_none() && desc_obj.description.is_some() {
                out[idx].description = desc_obj.description;
            }
            if out[idx].argument_hint.is_none() && desc_obj.argument_hint.is_some() {
                out[idx].argument_hint = desc_obj.argument_hint;
            }
        } else {
            index_by_key.insert(key, out.len());
            out.push(desc_obj);
        }
    }
    out
}

async fn handle_inbound_control_request(core: &Arc<CodeBuddyWarmCore>, v: &Value) {
    let Some(cli_req_id) = v
        .get("request_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
    else {
        return;
    };
    let request = v.get("request").unwrap_or(&Value::Null);
    let subtype = request
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or("can_use_tool");

    if !matches!(subtype, "can_use_tool" | "permission_request" | "") {
        let err_frame = build_error_control_response(
            &cli_req_id,
            &format!("不支持的 CodeBuddy control_request subtype: {subtype}"),
        );
        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let _ = core_clone.write_stdin_json(&err_frame).await;
        });
        return;
    }

    let tool_name = request
        .get("tool_name")
        .or_else(|| request.get("toolName"))
        .or_else(|| v.get("tool_name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string();
    let tool_input = request
        .get("input")
        .or_else(|| request.get("tool_input"))
        .or_else(|| request.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));

    // 1. 先执行硬性 tool_policy 拦截（绝不再无条件盲放 allow！）
    if let Some(deny_reason) =
        check_tool_policy_hard_deny(&tool_name, &tool_input, &core.tool_policy)
    {
        let deny_frame = build_deny_control_response(&cli_req_id, &deny_reason, false);
        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let _ = core_clone.write_stdin_json(&deny_frame).await;
        });
        return;
    }

    let turn_id = core.current_turn_id();
    let parent_tool_use_id = v
        .get("parent_tool_use_id")
        .or_else(|| request.get("parent_tool_use_id"))
        .or_else(|| request.get("parentToolUseId"))
        .and_then(Value::as_str);
    let (subagent_id, pre_events) = {
        let mut tracker = core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tracker.resolve_parent_tool_use_id(parent_tool_use_id, &turn_id)
    };
    for ev in pre_events {
        core.hub.emit(ev);
    }

    // 2. AskUserQuestion 走 UserInputRequested 双向通道
    if tool_name.eq_ignore_ascii_case("AskUserQuestion") {
        let input_req_id = format!(
            "cb-input-{}",
            core.next_input_seq.fetch_add(1, Ordering::SeqCst)
        );
        let (tx, rx) = oneshot::channel::<String>();
        {
            let mut map = core.pending_user_inputs.lock().await;
            map.insert(
                input_req_id.clone(),
                PendingUserInputEntry {
                    turn_id: turn_id.clone(),
                    tx,
                },
            );
            core.pending_permission_count
                .fetch_add(1, Ordering::SeqCst);
        }
        core.hub
            .emit(AgentEvent::UserInputRequested(UserInputRequestEvent {
                request_id: input_req_id,
                turn_id,
                subagent_id,
                payload_json: tool_input.to_string(),
            }));

        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let frame = match rx.await {
                Ok(answers_json) => {
                    build_user_input_control_response(&cli_req_id, &tool_input, &answers_json)
                }
                Err(_) => build_deny_control_response(&cli_req_id, "用户输入请求已取消", false),
            };
            let _ = core_clone.write_stdin_json(&frame).await;
        });
        return;
    }

    // 3. 常规工具权限 / ExitPlanMode Plan 审批走 PermissionRequested -> respond_permission
    let suggestions = request
        .get("permission_suggestions")
        .or_else(|| request.get("suggestions"))
        .or_else(|| request.get("updatedPermissions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let perm_id = format!(
        "cb-perm-{}",
        core.next_perm_seq.fetch_add(1, Ordering::SeqCst)
    );
    let perm_event = build_permission_request_event(
        perm_id.clone(),
        turn_id.clone(),
        subagent_id,
        &tool_name,
        request,
        &tool_input,
        &suggestions,
    );

    let (tx, rx) = oneshot::channel::<PermissionReply>();
    {
        let mut map = core.pending_permissions.lock().await;
        map.insert(perm_id.clone(), PendingPermissionEntry { turn_id, tx });
        core.pending_permission_count
            .fetch_add(1, Ordering::SeqCst);
    }
    core.hub.emit(AgentEvent::PermissionRequested(perm_event));

    let core_clone = Arc::clone(core);
    tokio::spawn(async move {
        let frame = match rx.await {
            Ok(reply) => build_codebuddy_permission_control_response(
                &cli_req_id,
                &tool_name,
                &tool_input,
                &suggestions,
                &reply,
            ),
            Err(_) => build_deny_control_response(&cli_req_id, "权限审批已取消", true),
        };
        let _ = core_clone.write_stdin_json(&frame).await;
    });
}

async fn handle_stdout_json_line(core: &Arc<CodeBuddyWarmCore>, v: &Value, raw_trimmed: &str) {
    if let Some(sid) = v.get("session_id").and_then(Value::as_str) {
        core.bind_session_id_if_changed(sid);
    }

    let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
    match ev_type {
        "control_response" => {
            let req_id = v
                .pointer("/response/request_id")
                .or_else(|| v.get("request_id"))
                .and_then(Value::as_str)
                .map(ToString::to_string);
            if let Some(rid) = req_id {
                let waiter = core.pending_control.lock().await.waiters.remove(&rid);
                if let Some(tx) = waiter {
                    let subtype = v
                        .pointer("/response/subtype")
                        .and_then(Value::as_str)
                        .unwrap_or("success");
                    if subtype == "error" {
                        let msg = v
                            .pointer("/response/error")
                            .or_else(|| v.pointer("/response/message"))
                            .and_then(Value::as_str)
                            .unwrap_or("CodeBuddy control_request 返回错误")
                            .to_string();
                        let _ = tx.send(Err(msg));
                    } else {
                        let inner = v
                            .pointer("/response/response")
                            .cloned()
                            .unwrap_or(Value::Null);
                        let _ = tx.send(Ok(inner));
                    }
                }
            }
        }
        "control_request" => {
            handle_inbound_control_request(core, v).await;
        }
        "error" => {
            let err_msg = v
                .pointer("/error/message")
                .or_else(|| v.get("message"))
                .or_else(|| v.get("error"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| raw_trimmed.to_string());
            core.finish_active_turn(
                None,
                TurnOutcome::Failed {
                    error: err_msg,
                    interrupted: false,
                },
            )
            .await;
        }
        "system" => {
            let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
            let turn_id = core.current_turn_id();
            match subtype {
                "init" => {
                    let cmds = parse_codebuddy_init_commands(v);
                    if !cmds.is_empty() {
                        core.hub.emit(AgentEvent::CommandsUpdated(cmds));
                    }
                }
                "task_started" => {
                    let evs = {
                        let mut tracker = core
                            .subagent_tracker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        tracker.handle_task_started(v, &turn_id)
                    };
                    for ev in evs {
                        core.hub.emit(ev);
                    }
                }
                "task_progress" => {
                    let evs = {
                        let mut tracker = core
                            .subagent_tracker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        tracker.handle_task_progress(v, &turn_id)
                    };
                    for ev in evs {
                        core.hub.emit(ev);
                    }
                }
                "task_notification" | "task_completed" | "task_finished" | "task_stopped"
                | "task_failed" => {
                    let evs = {
                        let mut tracker = core
                            .subagent_tracker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        tracker.handle_task_notification(v, &turn_id)
                    };
                    for ev in evs {
                        core.hub.emit(ev);
                    }
                }
                _ => {}
            }
        }
        "stream_event" => {
            let turn_id = core.current_turn_id();
            let parent_tool_use_id = v.get("parent_tool_use_id").and_then(Value::as_str);
            let (subagent_id, pre_events) = {
                let mut tracker = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                tracker.resolve_parent_tool_use_id(parent_tool_use_id, &turn_id)
            };
            for ev in pre_events {
                core.hub.emit(ev);
            }

            if let Some(ev) = v.get("event") {
                let inner = ev.get("type").and_then(Value::as_str).unwrap_or("");
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let scope = subagent_id.clone();
                if inner == "message_start" {
                    if let Some(cur) = active.as_mut() {
                        cur.streamed_text_by_scope.insert(scope.clone(), false);
                        cur.streamed_thinking_by_scope.insert(scope, false);
                    }
                } else if inner == "content_block_delta" {
                    if let Some(delta) = ev.get("delta") {
                        match delta.get("type").and_then(Value::as_str) {
                            Some("text_delta") => {
                                if let Some(txt) = delta
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    if let Some(cur) = active.as_mut() {
                                        cur.streamed_text_by_scope.insert(scope, true);
                                    }
                                    drop(active);
                                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                                        turn_id,
                                        subagent_id,
                                        delta: txt.to_string(),
                                    }));
                                }
                            }
                            Some("thinking_delta") => {
                                if let Some(th) = delta
                                    .get("thinking")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    if let Some(cur) = active.as_mut() {
                                        cur.streamed_thinking_by_scope.insert(scope, true);
                                    }
                                    drop(active);
                                    core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                                        turn_id,
                                        subagent_id,
                                        delta: th.to_string(),
                                    }));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        "user" | "assistant" => {
            let turn_id = core.current_turn_id();
            let parent_tool_use_id = v.get("parent_tool_use_id").and_then(Value::as_str);
            let (subagent_id, pre_events) = {
                let mut tracker = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                tracker.resolve_parent_tool_use_id(parent_tool_use_id, &turn_id)
            };
            for ev in pre_events {
                core.hub.emit(ev);
            }

            if ev_type == "assistant" {
                if let Some(arr) = v.pointer("/message/content").and_then(Value::as_array) {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    for block in arr {
                        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                            if zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS
                                .iter()
                                .any(|t| t.eq_ignore_ascii_case(name))
                            {
                                if let Some(cid) = block.get("id").and_then(Value::as_str) {
                                    let inp = block.get("input").unwrap_or(&Value::Null);
                                    tracker.register_subagent_tool_call(cid, parent_tool_use_id, inp);
                                }
                            }
                        }
                    }
                }
            }

            let (mut streamed_text, mut streamed_thinking) = {
                let active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let scope = subagent_id.clone();
                (
                    active
                        .as_ref()
                        .and_then(|c| c.streamed_text_by_scope.get(&scope))
                        .copied()
                        .unwrap_or(false),
                    active
                        .as_ref()
                        .and_then(|c| c.streamed_thinking_by_scope.get(&scope))
                        .copied()
                        .unwrap_or(false),
                )
            };

            let parsed = parse_codebuddy_message_events(
                ev_type,
                v,
                &turn_id,
                subagent_id.as_deref(),
                &mut streamed_text,
                &mut streamed_thinking,
            );
            {
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(cur) = active.as_mut() {
                    cur.streamed_text_by_scope
                        .insert(subagent_id.clone(), streamed_text);
                    cur.streamed_thinking_by_scope
                        .insert(subagent_id.clone(), streamed_thinking);
                }
            }
            for ev in parsed {
                let post_subagent = if let AgentEvent::ToolFinished(ref tf) = ev {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.handle_tool_result(&tf.call_id, tf.is_error, &tf.output, &turn_id)
                } else {
                    None
                };
                core.hub.emit(ev);
                if let Some(sub_ev) = post_subagent {
                    core.hub.emit(sub_ev);
                }
            }
        }
        "result" => {
            if let Some(u) = v.get("usage") {
                core.hub.emit(AgentEvent::Usage(TokenUsage {
                    input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                    output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                    cache_read_tokens: u
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                }));
            }
            let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
            let result_interrupted = v
                .get("interrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || matches!(
                    subtype.to_ascii_lowercase().as_str(),
                    "interrupted" | "cancelled" | "canceled" | "aborted"
                );
            let is_err = !result_interrupted
                && (v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
                    || subtype.starts_with("error"));
            let summary = v
                .get("result")
                .and_then(Value::as_str)
                .map(ToString::to_string);

            if result_interrupted {
                core.finish_active_turn(
                    None,
                    TurnOutcome::Completed {
                        summary,
                        interrupted: true,
                    },
                )
                .await;
                return;
            }
            if is_err {
                let msg = summary.unwrap_or_else(|| "CodeBuddy 执行返回错误".into());
                core.finish_active_turn(
                    None,
                    TurnOutcome::Failed {
                        error: msg,
                        interrupted: false,
                    },
                )
                .await;
                return;
            }

            let has_more = {
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let Some(cur) = active.as_mut() else {
                    return;
                };
                if cur.interrupted {
                    false
                } else {
                    cur.pending_results = cur.pending_results.saturating_sub(1);
                    if cur.pending_results > 0 {
                        cur.streamed_text_by_scope.clear();
                        cur.streamed_thinking_by_scope.clear();
                        true
                    } else {
                        false
                    }
                }
            };
            if has_more {
                return;
            }

            // 仅收口当前轮次，保持子进程与 stdin 存活承接下一轮 start_turn
            core.finish_active_turn(
                None,
                TurnOutcome::Completed {
                    summary,
                    interrupted: false,
                },
            )
            .await;
        }
        _ => {}
    }
}

pub struct CodeBuddyWarmSession {
    core: Arc<CodeBuddyWarmCore>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
}

impl CodeBuddyWarmSession {
    pub async fn open(spec: SessionOpenSpec, binary: PathBuf) -> std::result::Result<Self, String> {
        let launch = prepare_codebuddy_launch(&spec)?;
        let resource_guard = launch.resources;

        let mut cmd = Command::new(&binary);
        configure_isolated_command(&mut cmd);
        cmd.current_dir(&spec.cwd)
            .args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                drop(resource_guard);
                return Err(format!("启动 `codebuddy` 失败: {e}"));
            }
        };
        let Some(stdin) = child.stdin.take() else {
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("codebuddy stdin 管道不可用".into());
        };
        let Some(stdout) = child.stdout.take() else {
            drop(stdin);
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("codebuddy stdout 管道不可用".into());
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

        let initial_mode = launch.effective_permission_mode.clone();
        let last_non_plan = if initial_mode == CODEBUDDY_MODE_PLAN {
            CODEBUDDY_MODE_DEFAULT.to_string()
        } else {
            initial_mode.clone()
        };
        let initial_model = (!spec.model.trim().is_empty() && spec.model != "default")
            .then(|| spec.model.trim().to_string());
        let initial_effort = spec
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
            .map(ToString::to_string);

        let (hub, event_rx) = EventHub::new();
        let core = Arc::new(CodeBuddyWarmCore {
            tool_policy: spec.tool_policy.clone(),
            stdin: Arc::new(Mutex::new(Some(stdin))),
            child: Mutex::new(Some(child)),
            pending_control: Arc::new(Mutex::new(PendingControlRpc::new())),
            next_ctrl_seq: AtomicU64::new(1),
            next_turn_seq: AtomicU64::new(1),
            next_perm_seq: AtomicU64::new(1),
            next_input_seq: AtomicU64::new(1),
            hub,
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            bound_session_id: std::sync::Mutex::new(None),
            active_turn: std::sync::Mutex::new(None),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(CodeBuddySubagentTracker::new()),
            current_mode: Mutex::new(initial_mode),
            last_non_plan_mode: Mutex::new(last_non_plan),
            current_model: Mutex::new(initial_model),
            current_effort: Mutex::new(initial_effort),
            close_gate: Mutex::new(()),
            resource_guard: std::sync::Mutex::new(Some(resource_guard)),
        });

        let reader_core = Arc::clone(&core);
        let reader_stderr = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                handle_stdout_json_line(&reader_core, &v, trimmed).await;
            }

            if let Some(task) = stderr_task {
                let _ = tokio::time::timeout(Duration::from_millis(80), task).await;
            }

            reader_core.alive.store(false, Ordering::SeqCst);
            let tail_lines: Vec<String> = reader_stderr.lock().await.iter().cloned().collect();
            let reason = if tail_lines.is_empty() {
                "CodeBuddy 进程已退出或输出通道关闭".to_string()
            } else {
                format!("CodeBuddy 进程已退出（stderr: {}）", tail_lines.join(" | "))
            };
            reader_core
                .pending_control
                .lock()
                .await
                .close_and_drain(reason.clone());
            reader_core.withdraw_pending_interactions(None).await;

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

        Ok(Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        })
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for CodeBuddyWarmSession {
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

    async fn start_turn(&self, turn: TurnRequest) -> zpf_sdk::Result<WitResult<String, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("CodeBuddy 会话已关闭".into()));
        }

        let turn_num = self.core.next_turn_seq.fetch_add(1, Ordering::SeqCst);
        let turn_id = format!("codebuddy-turn-{turn_num}");
        {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active.is_some() {
                return Ok(WitResult::Err(
                    "当前已有进行中的 CodeBuddy 轮次，请等待结束或使用 steer".into(),
                ));
            }
            *active = Some(ActiveTurnState::new(turn_id.clone()));
            self.core.busy.store(true, Ordering::SeqCst);
        }

        let rollback_turn = || {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active.as_ref().is_some_and(|cur| cur.turn_id == turn_id) {
                *active = None;
                self.core.busy.store(false, Ordering::SeqCst);
            }
        };

        if let Some(model) = turn
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            match self.core.apply_model_live(model).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Ok(WitResult::Err(format!(
                        "切换 CodeBuddy 模型 `{model}` 需要重启会话"
                    )));
                }
                Err(e) => {
                    rollback_turn();
                    return Ok(WitResult::Err(e));
                }
                Ok(_) => {}
            }
        }
        if let Some(effort) = turn
            .reasoning_effort_override
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            match self.core.apply_effort_live(effort).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Ok(WitResult::Err(format!(
                        "切换 CodeBuddy 思考等级 `{effort}` 需要重启会话"
                    )));
                }
                Err(e) => {
                    rollback_turn();
                    return Ok(WitResult::Err(e));
                }
                Ok(_) => {}
            }
        }
        let target_mode = if let Some(m) = turn
            .permission_mode_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(m.to_string())
        } else if let Some(imode) = turn.interaction_mode_override {
            match imode {
                InteractionMode::Plan => Some(CODEBUDDY_MODE_PLAN.to_string()),
                InteractionMode::Default => {
                    if self.core.current_mode.lock().await.as_str() == CODEBUDDY_MODE_PLAN {
                        Some(self.core.last_non_plan_mode.lock().await.clone())
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        };
        if let Some(mode_id) = target_mode {
            match self.core.apply_mode_live(&mode_id).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Ok(WitResult::Err(format!(
                        "切换 CodeBuddy 权限模式 `{mode_id}` 需要重启会话"
                    )));
                }
                Err(e) => {
                    rollback_turn();
                    return Ok(WitResult::Err(e));
                }
                Ok(_) => {}
            }
        }
        if !turn.extra_options_override.is_empty() {
            match self
                .core
                .apply_extra_options_live(&turn.extra_options_override)
                .await
            {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Ok(WitResult::Err("切换 CodeBuddy 扩展选项需要重启会话".into()));
                }
                Err(e) => {
                    rollback_turn();
                    return Ok(WitResult::Err(e));
                }
                Ok(_) => {}
            }
        }

        let pre_interrupted = {
            let active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match active.as_ref() {
                Some(cur) if cur.turn_id == turn_id => cur.interrupted || cur.force_killed,
                _ => true,
            }
        };
        if pre_interrupted {
            self.core
                .finish_active_turn(
                    Some(&turn_id),
                    TurnOutcome::Completed {
                        summary: None,
                        interrupted: true,
                    },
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

        let composed_prompt = match turn
            .system_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(note) => format!("[System Note]\n{note}\n\n{}", turn.prompt),
            None => turn.prompt,
        };
        let bytes = build_codebuddy_user_line(&composed_prompt, &turn.attachments);

        self.core.hub.emit(AgentEvent::TurnStarted(turn_id.clone()));

        if let Err(err) = self.core.write_stdin_bytes(&bytes).await {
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

        Ok(WitResult::Ok(turn_id))
    }

    async fn steer_turn(
        &self,
        turn_id: String,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("CodeBuddy 会话已关闭".into()));
        }
        // 先在持锁期间预注册 pending_results，避免写入 stdin 后、重获锁前 result 先到引发提前收口
        let target_turn_id = {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(cur) = active.as_mut() else {
                return Ok(WitResult::Err("当前无进行中的 CodeBuddy 轮次可注入 steer".into()));
            };
            if !turn_id.is_empty() && cur.turn_id != turn_id {
                return Ok(WitResult::Err(format!(
                    "steer_turn 的 turn_id `{turn_id}` 与当前活跃轮次 `{}` 不匹配",
                    cur.turn_id
                )));
            }
            cur.pending_results += 1;
            cur.turn_id.clone()
        };
        let bytes = build_codebuddy_user_line(&message, &attachments);
        if let Err(err) = self.core.write_stdin_bytes(&bytes).await {
            if let Some(cur) = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_mut()
            {
                if cur.turn_id == target_turn_id {
                    cur.pending_results = cur.pending_results.saturating_sub(1);
                }
            }
            return Ok(WitResult::Err(err));
        }
        Ok(WitResult::Ok(()))
    }

    async fn interrupt_turn(
        &self,
        turn_id: String,
        force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !turn_id.is_empty() {
                match active.as_mut() {
                    Some(cur) if cur.turn_id == turn_id => {
                        cur.interrupted = true;
                        if force {
                            cur.force_killed = true;
                        }
                    }
                    _ => return Ok(WitResult::Ok(())),
                }
            } else if let Some(cur) = active.as_mut() {
                cur.interrupted = true;
                if force {
                    cur.force_killed = true;
                }
            }
        }

        if force {
            self.core
                .shutdown_all(Some("force_interrupted".into()), false)
                .await;
            return Ok(WitResult::Ok(()));
        }

        let filter_tid = (!turn_id.is_empty()).then_some(turn_id.as_str());
        self.core.withdraw_pending_interactions(filter_tid).await;
        let _ = self
            .core
            .send_control_request(json!({ "subtype": "interrupt" }), Duration::from_secs(2))
            .await;
        Ok(WitResult::Ok(()))
    }

    async fn respond_permission(
        &self,
        request_id: String,
        reply: PermissionReply,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        if matches!(
            reply.decision,
            PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession
        ) {
            if let Err(err) = validate_updated_input_json(reply.updated_input_json.as_deref()) {
                return Ok(WitResult::Err(err));
            }
        }
        let entry = {
            let mut map = self.core.pending_permissions.lock().await;
            let taken = map.remove(&request_id);
            if taken.is_some() {
                self.core.decrement_pending_perm_count();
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
        request_id: String,
        answers_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let entry = {
            let mut map = self.core.pending_user_inputs.lock().await;
            let taken = map.remove(&request_id);
            if taken.is_some() {
                self.core.decrement_pending_perm_count();
            }
            taken
        };
        if let Some(entry) = entry {
            let _ = entry.tx.send(answers_json);
            Ok(WitResult::Ok(()))
        } else {
            Ok(WitResult::Err(format!("未找到待回答的用户输入请求: {request_id}")))
        }
    }

    async fn update_options(
        &self,
        patch: OptionPatch,
    ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("CodeBuddy 会话已关闭，无法更新选项".into()));
        }

        let target_mode = patch
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| match patch.interaction_mode {
                Some(InteractionMode::Plan) => Some(CODEBUDDY_MODE_PLAN.to_string()),
                Some(InteractionMode::Default) => Some("__exit_plan__".to_string()),
                None => None,
            });
        if let Some(raw_target) = target_mode {
            let resolved = if raw_target == "__exit_plan__" {
                if self.core.current_mode.lock().await.as_str() == CODEBUDDY_MODE_PLAN {
                    Some(self.core.last_non_plan_mode.lock().await.clone())
                } else {
                    None
                }
            } else {
                Some(raw_target)
            };
            if let Some(mode_id) = resolved {
                match self.core.apply_mode_live(&mode_id).await {
                    Ok(OptionUpdateOutcome::RequiresRestart) => {
                        return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                    }
                    Err(e) => return Ok(WitResult::Err(e)),
                    Ok(_) => {}
                }
            }
        }

        if let Some(model) = patch
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            match self.core.apply_model_live(model).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Err(e) => return Ok(WitResult::Err(e)),
                Ok(_) => {}
            }
        }

        if let Some(effort) = patch
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            match self.core.apply_effort_live(effort).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Err(e) => return Ok(WitResult::Err(e)),
                Ok(_) => {}
            }
        } else if patch.clear_reasoning_effort {
            match self.core.apply_clear_effort_live().await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Err(e) => return Ok(WitResult::Err(e)),
                Ok(_) => {}
            }
        }

        match self.core.apply_extra_options_live(&patch.extra_options).await {
            Ok(OptionUpdateOutcome::RequiresRestart) => {
                return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
            }
            Err(e) => return Ok(WitResult::Err(e)),
            Ok(_) => {}
        }

        Ok(WitResult::Ok(OptionUpdateOutcome::AppliedLive))
    }

    async fn compact(
        &self,
        _instructions: Option<String>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持原生会话压缩".into()))
    }

    async fn stop_subagent(&self, _subagent_id: String) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err(
            "CodeBuddy 当前不支持单独终止子代理".into(),
        ))
    }

    async fn fork(&self, _req: ForkRequest) -> zpf_sdk::Result<WitResult<ForkResult, String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持原生会话分叉".into()))
    }

    async fn rewind(&self, _req: RewindRequest) -> zpf_sdk::Result<WitResult<RewindResult, String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持原生会话回退".into()))
    }

    async fn enqueue_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持原生跟进队列".into()))
    }

    async fn configure_queue(
        &self,
        _steering_mode: Option<QueueDeliveryMode>,
        _followup_mode: Option<QueueDeliveryMode>,
        _clear: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持原生队列策略配置".into()))
    }

    async fn set_auto_compaction(&self, _enabled: bool) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持自动压缩开关".into()))
    }

    async fn ask_side_question(
        &self,
        _req: SideQuestionRequest,
    ) -> zpf_sdk::Result<WitResult<SideQuestionResult, String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持原生支线问答".into()))
    }

    async fn get_session_diff(&self) -> zpf_sdk::Result<WitResult<Option<TurnDiffEvent>, String>> {
        Ok(WitResult::Err("CodeBuddy 当前不支持原生会话 Diff 查询".into()))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn new_session_for_test(turn_id: &str) -> CodeBuddyWarmSession {
        let (hub, event_rx) = EventHub::new();
        let core = Arc::new(CodeBuddyWarmCore {
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            stdin: Arc::new(Mutex::new(None)),
            child: Mutex::new(None),
            pending_control: Arc::new(Mutex::new(PendingControlRpc::new())),
            next_ctrl_seq: AtomicU64::new(1),
            next_turn_seq: AtomicU64::new(1),
            next_perm_seq: AtomicU64::new(1),
            next_input_seq: AtomicU64::new(1),
            hub,
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(true),
            closing: AtomicBool::new(false),
            bound_session_id: std::sync::Mutex::new(None),
            active_turn: std::sync::Mutex::new(Some(ActiveTurnState::new(turn_id.to_string()))),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(CodeBuddySubagentTracker::new()),
            current_mode: Mutex::new(CODEBUDDY_MODE_DEFAULT.to_string()),
            last_non_plan_mode: Mutex::new(CODEBUDDY_MODE_DEFAULT.to_string()),
            current_model: Mutex::new(None),
            current_effort: Mutex::new(None),
            close_gate: Mutex::new(()),
            resource_guard: std::sync::Mutex::new(None),
        });
        CodeBuddyWarmSession {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        }
    }

    #[tokio::test]
    async fn codebuddy_steer_turn_preregisters_before_write_and_rolls_back_on_error() {
        let session = Arc::new(new_session_for_test("cb-turn-1"));
        let stdin_guard = session.core.stdin.lock().await;

        let s_clone = Arc::clone(&session);
        let task = tokio::spawn(async move {
            s_clone
                .steer_turn("cb-turn-1".into(), "followup".into(), vec![])
                .await
                .unwrap()
        });

        let mut observed = false;
        for _ in 0..200 {
            let pending = session
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .unwrap()
                .pending_results;
            if pending == 2 {
                observed = true;
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(observed, "steer_turn 必须在调用 write_stdin_bytes 前预注册 pending_results");

        // 释放 stdin 锁，由于 stdin 为 None，写入必然失败并回滚计数
        drop(stdin_guard);
        let res = task.await.unwrap();
        assert!(matches!(res, WitResult::Err(_)));
        let pending_after = session
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .unwrap()
            .pending_results;
        assert_eq!(pending_after, 1, "写入失败后必须精确回滚 pending_results");
    }

    #[tokio::test]
    async fn codebuddy_respond_permission_rejects_invalid_updated_input_and_keeps_pending() {
        let session = new_session_for_test("cb-turn-1");
        let (tx, mut rx) = oneshot::channel();
        {
            let mut map = session.core.pending_permissions.lock().await;
            map.insert(
                "cb-perm-1".into(),
                PendingPermissionEntry {
                    turn_id: "cb-turn-1".into(),
                    tx,
                },
            );
            session
                .core
                .pending_permission_count
                .fetch_add(1, Ordering::SeqCst);
        }

        let bad_syntax = session
            .respond_permission(
                "cb-perm-1".into(),
                PermissionReply {
                    decision: PermissionReplyDecision::AllowOnce,
                    feedback: None,
                    updated_input_json: Some("{bad".into()),
                },
            )
            .await
            .unwrap();
        assert!(matches!(bad_syntax, WitResult::Err(msg) if msg.contains("updated_input_json 不是合法 JSON")));
        assert!(session.core.pending_permissions.lock().await.contains_key("cb-perm-1"));
        assert_eq!(session.core.pending_permission_count.load(Ordering::SeqCst), 1);
        assert!(matches!(rx.try_recv(), Err(oneshot::error::TryRecvError::Empty)));

        let non_object = session
            .respond_permission(
                "cb-perm-1".into(),
                PermissionReply {
                    decision: PermissionReplyDecision::AllowSession,
                    feedback: None,
                    updated_input_json: Some("[1,2]".into()),
                },
            )
            .await
            .unwrap();
        assert!(matches!(non_object, WitResult::Err(msg) if msg.contains("updated_input_json 不是合法 JSON")));
        assert!(session.core.pending_permissions.lock().await.contains_key("cb-perm-1"));

        let ok = session
            .respond_permission(
                "cb-perm-1".into(),
                PermissionReply {
                    decision: PermissionReplyDecision::AllowOnce,
                    feedback: None,
                    updated_input_json: Some(r#"{"command":"echo ok"}"#.into()),
                },
            )
            .await
            .unwrap();
        assert!(matches!(ok, WitResult::Ok(())));
        assert!(!session.core.pending_permissions.lock().await.contains_key("cb-perm-1"));
        assert_eq!(session.core.pending_permission_count.load(Ordering::SeqCst), 0);
        assert!(rx.try_recv().is_ok());
    }
}

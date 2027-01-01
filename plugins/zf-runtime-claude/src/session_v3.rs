//! Claude Code v3 长驻流式输入热会话（`--input-format stream-json --output-format stream-json`）。
//! 跨轮保持子进程与 stdin 存活，支持双向 `control_request` 实时审批、`AskUserQuestion`、
//! 阶梯热切 `update_options`、双段式中断、`compact`、`stop_subagent` 与嵌套 Subagent 乱序帧纠偏。

use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, ContextUsageSnapshot, InteractionMode, OptionPatch,
    OptionUpdateOutcome, PermissionModeDescriptor, PermissionReply, PermissionReplyDecision,
    SessionHealth, SessionOpenSpec,
    TextChunkEvent, TokenUsage, ToolPolicySpec, TurnRequest, TurnTerminalEvent,
    UserInputRequestEvent,
};
use zf_runtime_kit::acp_v3::{pump_event_receiver_to_typed_sender, EventHub};
use zf_runtime_kit::proc::{
    configure_isolated_command, kill_process_tree, process_group_has_descendants, SemVer,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;

use crate::permissions::{
    build_claude_permission_control_response, build_deny_control_response,
    build_error_control_response, build_permission_request_event, build_permission_mode_ladder,
    build_user_input_control_response, check_tool_policy_hard_deny, current_process_is_root_uid,
    has_is_sandbox_enabled, read_claude_settings_value, resolve_claude_permission_modes,
    validate_updated_input_json, CLAUDE_MODE_BYPASS, CLAUDE_MODE_DEFAULT, CLAUDE_MODE_PLAN,
};
use crate::subagent::ClaudeSubagentTracker;
use crate::{
    build_claude_stream_json_user_line, parse_claude_initialize_commands,
    parse_claude_message_events, prepare_claude_launch, rewrite_claude_skill_slash,
    strip_ansi_codes, FallbackStageGuard,
};

/// 支持通过 `apply_flag_settings` 运行期热切 `effortLevel` 的最低 Claude CLI 版本门限。
const MIN_LIVE_EFFORT_VERSION: (u64, u64, u64) = (2, 1, 0);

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
    outstanding_prompts: HashSet<String>,
    use_result_uuid_accounting: Option<bool>,
    saw_local_or_compact_output: bool,
    streamed_text_by_scope: HashMap<Option<String>, bool>,
    streamed_thinking_by_scope: HashMap<Option<String>, bool>,
    /// 若本轮由 `compact()` 触发，完成后通过此 oneshot 唤醒调用方。
    compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
}

impl ActiveTurnState {
    fn new(
        turn_id: String,
        prompt_uuid: String,
        compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
    ) -> Self {
        let mut outstanding_prompts = HashSet::new();
        outstanding_prompts.insert(prompt_uuid);
        Self {
            turn_id,
            interrupted: false,
            force_killed: false,
            pending_results: 1,
            outstanding_prompts,
            use_result_uuid_accounting: None,
            saw_local_or_compact_output: false,
            streamed_text_by_scope: HashMap::new(),
            streamed_thinking_by_scope: HashMap::new(),
            compact_done_tx,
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

#[derive(Debug, Clone)]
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

struct ClaudeWarmCore {
    tool_policy: ToolPolicySpec,
    root_blocks_bypass: bool,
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
    cli_version: std::sync::Mutex<Option<SemVer>>,
    active_turn: std::sync::Mutex<Option<ActiveTurnState>>,
    pending_permissions: Mutex<HashMap<String, PendingPermissionEntry>>,
    pending_user_inputs: Mutex<HashMap<String, PendingUserInputEntry>>,
    pending_permission_count: AtomicU32,
    subagent_tracker: std::sync::Mutex<ClaudeSubagentTracker>,
    permission_modes: Mutex<Vec<PermissionModeDescriptor>>,
    current_mode: Mutex<String>,
    last_non_plan_mode: Mutex<String>,
    current_model: Mutex<Option<String>>,
    current_effort: Mutex<Option<String>>,
    close_gate: Mutex<()>,
    resource_guard: std::sync::Mutex<Option<FallbackStageGuard>>,
}

impl ClaudeWarmCore {
    fn current_turn_id(&self) -> String {
        self.active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| t.turn_id.clone())
            .unwrap_or_default()
    }

    async fn write_stdin_json(&self, payload: &Value) -> std::result::Result<(), String> {
        let mut bytes =
            serde_json::to_vec(payload).map_err(|e| format!("序列化 Claude JSON 失败: {e}"))?;
        bytes.push(b'\n');
        self.write_stdin_bytes(&bytes).await
    }

    async fn write_stdin_bytes(&self, bytes: &[u8]) -> std::result::Result<(), String> {
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err("Claude stdin 管道已关闭".to_string());
        };
        stdin
            .write_all(bytes)
            .await
            .map_err(|e| format!("写入 Claude stdin 失败: {e}"))?;
        stdin
            .flush()
            .await
            .map_err(|e| format!("刷新 Claude stdin 失败: {e}"))?;
        Ok(())
    }

    async fn send_control_request(
        &self,
        request_body: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, String> {
        let req_id = format!(
            "zf-ctrl-{}",
            self.next_ctrl_seq.fetch_add(1, Ordering::SeqCst)
        );
        let rx = {
            let mut pending = self.pending_control.lock().await;
            if pending.closed {
                return Err(pending
                    .close_reason
                    .clone()
                    .unwrap_or_else(|| "Claude 控制通道已关闭".to_string()));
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
            Ok(Err(_)) => Err("Claude control_response 通道已关闭".to_string()),
            Err(_) => {
                self.pending_control.lock().await.waiters.remove(&req_id);
                Err("等待 Claude control_response 超时".to_string())
            }
        }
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

    fn decrement_pending_perm_count(&self) {
        let _ = self
            .pending_permission_count
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            });
    }

    /// 撤回指定轮次（或全部）挂起的权限审批与用户输入请求，并自动唤醒阻塞回包任务避免子进程死锁。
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

    /// 原子收口当前活跃轮次：撤回挂起交互、收口非 parked 孤儿子代理、`busy=false` 先于终态事件发射，
    /// 同时保持子进程与 stdin 存活以承接下一轮。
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
        let Some(mut turn) = taken else {
            return;
        };

        self.withdraw_pending_interactions(Some(&turn.turn_id)).await;

        let (summary, error_msg, interrupted) = match outcome {
            TurnOutcome::Completed {
                summary,
                interrupted,
            } => {
                let effective_summary = if summary.as_deref().is_some_and(|s| !s.trim().is_empty())
                {
                    summary
                } else if turn.saw_local_or_compact_output {
                    None
                } else {
                    summary
                };
                (
                    effective_summary,
                    None,
                    interrupted || turn.interrupted || turn.force_killed,
                )
            }
            TurnOutcome::Failed { error, interrupted } => {
                let is_int = interrupted || turn.interrupted || turn.force_killed;
                if is_int {
                    (None, None, true)
                } else {
                    (None, Some(error), false)
                }
            }
        };

        let failed = error_msg.is_some();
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

        // 先置 busy=false 再发射终态事件，保证调用方收到 TurnCompleted 后立即 health_check 零竞态
        self.busy.store(false, Ordering::SeqCst);

        if let Some(done_tx) = turn.compact_done_tx.take() {
            let _ = match &error_msg {
                Some(e) => done_tx.send(Err(e.clone())),
                None if interrupted => done_tx.send(Err("会话压缩已中断".into())),
                None => done_tx.send(Ok(())),
            };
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
                summary,
                error: None,
                interrupted,
            }));
        }
    }

    /// 阶梯式热切 Claude 原生权限模式：
    /// 1. 优先尝试 `set_permission_mode`；
    /// 2. 若底层 CLI 不支持该 subtype，尝试 `apply_flag_settings`；均不支持则返回 `RequiresRestart`；
    /// 3. 若因启动参数限制（如未启用 `--allow-dangerously-skip-permissions`）拒绝，返回 `RequiresRestart`；
    /// 4. 若被组织/策略拒绝，沿阶梯尝试更低安全秩模式并发射 `CapabilityDegraded` + `PermissionModesUpdated`。
    async fn apply_permission_mode_stepped(
        &self,
        requested: &str,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        let target = requested.trim();
        if target.is_empty() {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        if self.current_mode.lock().await.as_str() == target {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }

        let available = self.permission_modes.lock().await.clone();
        let mut ladder = build_permission_mode_ladder(target, &available);
        let mut rejected_modes: Vec<String> = Vec::new();
        if self.root_blocks_bypass && ladder.iter().any(|m| m == CLAUDE_MODE_BYPASS) {
            ladder.retain(|m| m != CLAUDE_MODE_BYPASS);
            rejected_modes.push(CLAUDE_MODE_BYPASS.to_string());
        }
        let stepped_from_start = !rejected_modes.is_empty();

        for (idx, candidate) in ladder.iter().enumerate() {
            let res = self
                .send_control_request(
                    json!({
                        "subtype": "set_permission_mode",
                        "mode": candidate,
                    }),
                    Duration::from_secs(10),
                )
                .await;

            match res {
                Ok(_) => {
                    *self.current_mode.lock().await = candidate.clone();
                    if candidate != CLAUDE_MODE_PLAN {
                        *self.last_non_plan_mode.lock().await = candidate.clone();
                    }
                    if idx > 0 || stepped_from_start {
                        self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                            "claude_permission_mode_stepped_down:requested={target},applied={candidate}"
                        )));
                        if !rejected_modes.is_empty() {
                            let mut modes = self.permission_modes.lock().await;
                            modes.retain(|m| !rejected_modes.iter().any(|r| r == &m.id));
                            let snapshot = modes.clone();
                            drop(modes);
                            self.hub.emit(AgentEvent::PermissionModesUpdated(snapshot));
                        }
                    }
                    return Ok(OptionUpdateOutcome::AppliedLive);
                }
                Err(err) => {
                    if !self.alive.load(Ordering::SeqCst) {
                        return Err(err);
                    }
                    let lower = err.to_ascii_lowercase();
                    if lower.contains("allow-dangerously-skip-permissions")
                        || lower.contains("restart")
                    {
                        return Ok(OptionUpdateOutcome::RequiresRestart);
                    }
                    if is_unsupported_control_error(&lower) {
                        // 回退尝试 `apply_flag_settings` 热更新 `permissions.defaultMode`
                        let flag_res = self
                            .send_control_request(
                                json!({
                                    "subtype": "apply_flag_settings",
                                    "settings": {
                                        "permissions": {
                                            "defaultMode": candidate,
                                        }
                                    }
                                }),
                                Duration::from_secs(10),
                            )
                            .await;
                        match flag_res {
                            Ok(_) => {
                                *self.current_mode.lock().await = candidate.clone();
                                if candidate != CLAUDE_MODE_PLAN {
                                    *self.last_non_plan_mode.lock().await = candidate.clone();
                                }
                                return Ok(OptionUpdateOutcome::AppliedLive);
                            }
                            Err(_) => return Ok(OptionUpdateOutcome::RequiresRestart),
                        }
                    }
                    // 策略拒绝：记录被拒模式并沿阶梯继续尝试更保守模式
                    rejected_modes.push(candidate.clone());
                }
            }
        }

        Ok(OptionUpdateOutcome::RequiresRestart)
    }

    async fn apply_model_live(&self, model: &str) -> std::result::Result<OptionUpdateOutcome, String> {
        let trimmed = model.trim();
        if trimmed.is_empty() || trimmed == "default" {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        if self.current_model.lock().await.as_deref() == Some(trimmed) {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        match self
            .send_control_request(
                json!({
                    "subtype": "set_model",
                    "model": trimmed,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => {
                *self.current_model.lock().await = Some(trimmed.to_string());
                Ok(OptionUpdateOutcome::AppliedLive)
            }
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    return Err(err);
                }
                let lower = err.to_ascii_lowercase();
                if is_unsupported_control_error(&lower) || lower.contains("restart") {
                    Ok(OptionUpdateOutcome::RequiresRestart)
                } else {
                    self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                        "claude_set_model_requires_restart:{trimmed}:{err}"
                    )));
                    Ok(OptionUpdateOutcome::RequiresRestart)
                }
            }
        }
    }

    async fn apply_effort_live(
        &self,
        effort: &str,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        let trimmed = effort.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        if self.current_effort.lock().await.as_deref() == Some(trimmed) {
            return Ok(OptionUpdateOutcome::AppliedLive);
        }
        // 按已知 CLI 版本门限判断：低于 2.1.0 的旧版 Claude CLI 不支持在线热切 effortLevel
        if let Some(ver) = *self.cli_version.lock().unwrap_or_else(|e| e.into_inner()) {
            if !ver.at_least(
                MIN_LIVE_EFFORT_VERSION.0,
                MIN_LIVE_EFFORT_VERSION.1,
                MIN_LIVE_EFFORT_VERSION.2,
            ) {
                return Ok(OptionUpdateOutcome::RequiresRestart);
            }
        }
        match self
            .send_control_request(
                json!({
                    "subtype": "apply_flag_settings",
                    "settings": {
                        "effortLevel": trimmed,
                    }
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => {
                *self.current_effort.lock().await = Some(trimmed.to_string());
                Ok(OptionUpdateOutcome::AppliedLive)
            }
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    return Err(err);
                }
                Ok(OptionUpdateOutcome::RequiresRestart)
            }
        }
    }

    /// 串行化彻底关闭子进程树、回收挂起交互与未决控制请求，并仅在子进程彻底退出后释放暂存目录守卫。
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
            .close_and_drain("Claude 会话已关闭".to_string());

        self.finish_active_turn(
            None,
            TurnOutcome::Completed {
                summary: None,
                interrupted: true,
            },
        )
        .await;

        self.hub.end_session(end_reason);

        // 严禁在子进程存活期释放 stage_dir / settings / mcp 配置文件
        let guard = self
            .resource_guard
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(guard);
    }
}

fn is_unsupported_control_error(lower: &str) -> bool {
    lower.contains("unsupported")
        || lower.contains("unknown")
        || lower.contains("not found")
        || lower.contains("not implemented")
        || lower.contains("unrecognized")
}

/// 从 `result` 帧的 `modelUsage` 或显式上下文字段提取 `ContextUsageSnapshot`。
fn extract_context_usage(v: &Value) -> Option<ContextUsageSnapshot> {
    if let Some(mu) = v.get("modelUsage").and_then(Value::as_object) {
        let mut max_window = 0u64;
        let mut input_total = 0u64;
        let mut output_total = 0u64;
        let mut cache_read = 0u64;
        let mut cache_write = 0u64;
        for entry in mu.values() {
            let win = entry
                .get("contextWindow")
                .or_else(|| entry.get("context_window"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if win > max_window {
                max_window = win;
            }
            input_total = input_total.saturating_add(
                entry
                    .get("inputTokens")
                    .or_else(|| entry.get("input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            output_total = output_total.saturating_add(
                entry
                    .get("outputTokens")
                    .or_else(|| entry.get("output_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            cache_read = cache_read.saturating_add(
                entry
                    .get("cacheReadInputTokens")
                    .or_else(|| entry.get("cache_read_input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            cache_write = cache_write.saturating_add(
                entry
                    .get("cacheCreationInputTokens")
                    .or_else(|| entry.get("cache_creation_input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
        }
        if max_window > 0 {
            let used = input_total
                .saturating_add(output_total)
                .saturating_add(cache_read)
                .saturating_add(cache_write);
            return Some(ContextUsageSnapshot {
                used_tokens: used,
                context_window: max_window,
                auto_compact_window: None,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                breakdown_json: None,
            });
        }
    }

    let ctx_win = v
        .get("contextWindow")
        .or_else(|| v.get("context_window"))
        .and_then(Value::as_u64)
        .filter(|&w| w > 0)?;
    let usage = v.get("usage");
    let input = usage
        .and_then(|u| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read = usage
        .and_then(|u| u.get("cache_read_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = usage
        .and_then(|u| u.get("cache_creation_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let used = v
        .get("usedTokens")
        .or_else(|| v.get("used_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or_else(|| {
            input
                .saturating_add(output)
                .saturating_add(cache_read)
                .saturating_add(cache_write)
        });
    Some(ContextUsageSnapshot {
        used_tokens: used,
        context_window: ctx_win,
        auto_compact_window: v
            .get("autoCompactWindow")
            .or_else(|| v.get("auto_compact_window"))
            .and_then(Value::as_u64),
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        breakdown_json: None,
    })
}

async fn handle_inbound_control_request(core: &Arc<ClaudeWarmCore>, v: &Value) {
    let Some(claude_req_id) = v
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
        .unwrap_or("");

    if !matches!(subtype, "can_use_tool" | "permission_request") {
        let err_frame = build_error_control_response(
            &claude_req_id,
            &format!("不支持的 control_request subtype: {subtype}"),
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

    // 1. 先执行硬性 tool_policy 拦截（fail-closed，命中直接拒绝且不上报交互卡片）
    if let Some(deny_reason) =
        check_tool_policy_hard_deny(&tool_name, &tool_input, &core.tool_policy)
    {
        let deny_frame = build_deny_control_response(&claude_req_id, &deny_reason, false);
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

    // 2. AskUserQuestion 走 UserInputRequested / respond_user_input 通道
    if tool_name.eq_ignore_ascii_case("AskUserQuestion") {
        let input_req_id = format!(
            "claude-input-{}",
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
                    build_user_input_control_response(&claude_req_id, &tool_input, &answers_json)
                }
                Err(_) => build_deny_control_response(&claude_req_id, "用户输入请求已取消", false),
            };
            let _ = core_clone.write_stdin_json(&frame).await;
        });
        return;
    }

    // 3. 常规工具权限 / ExitPlanMode Plan 审批走 PermissionRequested / respond_permission 通道
    let suggestions = request
        .get("permission_suggestions")
        .or_else(|| request.get("suggestions"))
        .or_else(|| request.get("updatedPermissions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let perm_id = format!(
        "claude-perm-{}",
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
        map.insert(
            perm_id.clone(),
            PendingPermissionEntry {
                turn_id,
                tx,
            },
        );
        // 必须在发射 PermissionRequested 之前递增计数，防止调用方立刻 health_check 读到 0
        core.pending_permission_count
            .fetch_add(1, Ordering::SeqCst);
    }
    core.hub.emit(AgentEvent::PermissionRequested(perm_event));

    let core_clone = Arc::clone(core);
    tokio::spawn(async move {
        let frame = match rx.await {
            Ok(reply) => build_claude_permission_control_response(
                &claude_req_id,
                &tool_name,
                &tool_input,
                &suggestions,
                &reply,
            ),
            Err(_) => build_deny_control_response(&claude_req_id, "权限审批已取消", true),
        };
        let _ = core_clone.write_stdin_json(&frame).await;
    });
}

async fn handle_stdout_json_line(core: &Arc<ClaudeWarmCore>, v: &Value, raw_trimmed: &str) {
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
                            .unwrap_or("Claude control_request 返回错误")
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
                "status" => {
                    if v.get("status").and_then(Value::as_str) == Some("compacting") {
                        core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                            turn_id,
                            subagent_id: None,
                            delta: "正在压缩 Claude Code 会话上下文...\n".to_string(),
                        }));
                    }
                }
                "compact_boundary" => {
                    let trigger = v
                        .pointer("/compact_metadata/trigger")
                        .and_then(Value::as_str)
                        .unwrap_or("manual");
                    let pre_tokens = v
                        .pointer("/compact_metadata/pre_tokens")
                        .and_then(Value::as_u64);
                    let msg = match pre_tokens {
                        Some(tok) => format!(
                            "已完成会话上下文压缩（触发方式: {trigger}，压缩前约 {tok} tokens）。\n"
                        ),
                        None => format!("已完成会话上下文压缩（触发方式: {trigger}）。\n"),
                    };
                    if let Some(cur) = core
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        cur.saw_local_or_compact_output = true;
                    }
                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id,
                        subagent_id: None,
                        delta: msg,
                    }));
                }
                "local_command_output" => {
                    if let Some(raw_content) = v.get("content").and_then(Value::as_str) {
                        let cleaned = strip_ansi_codes(raw_content).trim().to_string();
                        if !cleaned.is_empty() {
                            if let Some(cur) = core
                                .active_turn
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .as_mut()
                            {
                                cur.saw_local_or_compact_output = true;
                            }
                            core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                                turn_id,
                                subagent_id: None,
                                delta: format!("{cleaned}\n"),
                            }));
                        }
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
                let inner_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let scope = subagent_id.clone();
                if inner_type == "message_start" {
                    if let Some(cur) = active.as_mut() {
                        cur.streamed_text_by_scope.insert(scope.clone(), false);
                        cur.streamed_thinking_by_scope.insert(scope, false);
                    }
                } else if inner_type == "content_block_start" {
                    let already_thinking = active
                        .as_ref()
                        .and_then(|c| c.streamed_thinking_by_scope.get(&scope))
                        .copied()
                        .unwrap_or(false);
                    if ev.pointer("/content_block/type").and_then(Value::as_str) == Some("thinking")
                        && already_thinking
                    {
                        drop(active);
                        core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                            turn_id,
                            subagent_id,
                            delta: "\n\n".to_string(),
                        }));
                    }
                } else if inner_type == "content_block_delta" {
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

            // 若 assistant 调用了 Agent/Task 等原生子代理工具，先登记元数据与父子链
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

            let (parsed_events, saw_local_out) = parse_claude_message_events(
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
                    if saw_local_out {
                        cur.saw_local_or_compact_output = true;
                    }
                }
            }

            for ev in parsed_events {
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
            if let Some(ctx_snap) = extract_context_usage(v) {
                core.hub.emit(AgentEvent::ContextUsage(ctx_snap));
            }

            let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
            let errors_joined: Option<String> = v
                .get("errors")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToString::to_string))
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|s| !s.trim().is_empty());
            let result_interrupted = v
                .get("interrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || matches!(
                    subtype.to_ascii_lowercase().as_str(),
                    "interrupted" | "cancelled" | "canceled" | "aborted"
                );
            let is_error = !result_interrupted
                && (v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
                    || subtype.starts_with("error")
                    || errors_joined.is_some());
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

            if is_error {
                let fail_msg = summary
                    .filter(|s| !s.trim().is_empty())
                    .or(errors_joined)
                    .unwrap_or_else(|| {
                        if subtype.is_empty() {
                            "Claude Code 执行返回错误".into()
                        } else {
                            format!("Claude Code 执行失败 ({subtype})")
                        }
                    });
                core.finish_active_turn(
                    None,
                    TurnOutcome::Failed {
                        error: fail_msg,
                        interrupted: false,
                    },
                )
                .await;
                return;
            }

            // 判断本轮内通过 steer_turn 追加的消息是否已全部随本 result 回显：
            // 若仍有未消费的 steer 消息则保持本轮继续等待后续 result，否则结束本轮并保持进程存活。
            let (has_more_in_turn, need_sep_turn_id) = {
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let Some(cur) = active.as_mut() else {
                    return;
                };
                if cur.interrupted {
                    (false, None)
                } else {
                    let result_uuids: Option<Vec<String>> = v
                        .get("user_message_uuids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|u| u.as_str().map(ToString::to_string))
                                .collect()
                        });
                    let use_uuid = match cur.use_result_uuid_accounting {
                        Some(flag) => flag,
                        None => {
                            let matched = result_uuids.as_ref().is_some_and(|arr| {
                                arr.iter().any(|u| cur.outstanding_prompts.contains(u))
                            });
                            cur.use_result_uuid_accounting = Some(matched);
                            matched
                        }
                    };
                    let more = if use_uuid {
                        if let Some(arr) = result_uuids.as_ref() {
                            for u in arr {
                                cur.outstanding_prompts.remove(u);
                            }
                        }
                        !cur.outstanding_prompts.is_empty()
                    } else {
                        cur.pending_results = cur.pending_results.saturating_sub(1);
                        cur.pending_results > 0
                    };
                    if more {
                        let had_text = cur
                            .streamed_text_by_scope
                            .get(&None)
                            .copied()
                            .unwrap_or(false);
                        cur.streamed_text_by_scope.clear();
                        cur.streamed_thinking_by_scope.clear();
                        (true, had_text.then(|| cur.turn_id.clone()))
                    } else {
                        (false, None)
                    }
                }
            };

            if has_more_in_turn {
                if let Some(tid) = need_sep_turn_id {
                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: tid,
                        subagent_id: None,
                        delta: "\n\n".to_string(),
                    }));
                }
                return;
            }

            // 仅收口当前轮次（发射 TurnCompleted 并置 busy=false），保持子进程与 stdin 存活！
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

/// 长驻 Claude Code v3 热会话对象，实现 `zeroflow:runtime@3.0.0` 的 `AgentSessionResource`。
pub struct ClaudeWarmSession {
    core: Arc<ClaudeWarmCore>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
}

impl ClaudeWarmSession {
    /// 启动常驻 `claude` stream-json 子进程并初始化控制通道。
    pub async fn open(spec: SessionOpenSpec, binary: String) -> std::result::Result<Self, String> {
        let launch = prepare_claude_launch(&spec)?;
        let resource_guard = FallbackStageGuard(launch.fallback_stage_dir.clone());
        let is_root = current_process_is_root_uid();
        let settings_val = read_claude_settings_value(&spec.env);
        let (initial_modes, _) =
            resolve_claude_permission_modes(None, settings_val.as_ref(), &spec.env, is_root);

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
                return Err(format!("启动 `claude` 失败: {e}"));
            }
        };

        let Some(stdin) = child.stdin.take() else {
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("claude stdin 管道不可用".into());
        };
        let Some(stdout) = child.stdout.take() else {
            drop(stdin);
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("claude stdout 管道不可用".into());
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
        let last_non_plan = if initial_mode == CLAUDE_MODE_PLAN {
            CLAUDE_MODE_DEFAULT.to_string()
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

        let root_blocks_bypass = is_root && !has_is_sandbox_enabled(&spec.env);
        let (hub, event_rx) = EventHub::new();
        let core = Arc::new(ClaudeWarmCore {
            tool_policy: spec.tool_policy.clone(),
            root_blocks_bypass,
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
            cli_version: std::sync::Mutex::new(None),
            active_turn: std::sync::Mutex::new(None),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(ClaudeSubagentTracker::new()),
            permission_modes: Mutex::new(initial_modes),
            current_mode: Mutex::new(initial_mode),
            last_non_plan_mode: Mutex::new(last_non_plan),
            current_model: Mutex::new(initial_model),
            current_effort: Mutex::new(initial_effort),
            close_gate: Mutex::new(()),
            resource_guard: std::sync::Mutex::new(Some(resource_guard)),
        });

        // 启动常驻 stdout 读循环：绝不因单轮 `result` 退出，持续服务多轮对话与双向控制帧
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
                "Claude Code 进程已退出或输出通道关闭".to_string()
            } else {
                format!(
                    "Claude Code 进程已退出（stderr: {}）",
                    tail_lines.join(" | ")
                )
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

        // 发起轻量控制面 initialize 握手：采集真实版本、命令与可用权限模式（旧版 CLI 若返回错误则静默跳过）
        if let Ok(init_resp) = core
            .send_control_request(json!({ "subtype": "initialize" }), Duration::from_secs(5))
            .await
        {
            if let Some(ver_raw) = init_resp.get("claude_code_version").and_then(Value::as_str) {
                if let Some(parsed) = SemVer::parse(ver_raw) {
                    *core.cli_version.lock().unwrap_or_else(|e| e.into_inner()) = Some(parsed);
                }
            }
            if let Some(sid) = init_resp.get("session_id").and_then(Value::as_str) {
                core.bind_session_id_if_changed(sid);
            }
            let (resolved_modes, _) = resolve_claude_permission_modes(
                Some(&init_resp),
                settings_val.as_ref(),
                &spec.env,
                is_root,
            );
            if !resolved_modes.is_empty() {
                *core.permission_modes.lock().await = resolved_modes.clone();
                core.hub
                    .emit(AgentEvent::PermissionModesUpdated(resolved_modes));
            }
            let cmds = parse_claude_initialize_commands(
                init_resp
                    .get("commands")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice),
            );
            if !cmds.is_empty() {
                core.hub.emit(AgentEvent::CommandsUpdated(cmds));
            }
        }

        // 若进程在握手阶段已意外死亡，立即清理并返回错误
        if !core.alive.load(Ordering::SeqCst) {
            core.shutdown_all(Some("Claude 会话启动后意外退出".into()), false)
                .await;
            return Err("Claude Code 会话启动后意外退出".to_string());
        }

        Ok(Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        })
    }

    async fn start_turn_internal(
        &self,
        turn: TurnRequest,
        compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
    ) -> std::result::Result<String, String> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Err("Claude Code 会话已关闭".into());
        }

        let turn_num = self.core.next_turn_seq.fetch_add(1, Ordering::SeqCst);
        let turn_id = format!("claude-turn-{turn_num}");
        let prompt_uuid = uuid::Uuid::new_v4().to_string();

        {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active.is_some() {
                return Err("当前已有进行中的 Claude 轮次，请等待结束或使用 steer".into());
            }
            *active = Some(ActiveTurnState::new(
                turn_id.clone(),
                prompt_uuid.clone(),
                compact_done_tx,
            ));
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

        // 应用单轮级覆写项（模型 / 思考等级 / 权限模式 / Plan）
        if let Some(model) = turn
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            match self.core.apply_model_live(model).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Err(format!("切换 Claude 模型 `{model}` 需要重启会话"));
                }
                Err(e) => {
                    rollback_turn();
                    return Err(e);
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
                    return Err(format!("切换 Claude 思考等级 `{effort}` 需要重启会话"));
                }
                Err(e) => {
                    rollback_turn();
                    return Err(e);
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
                InteractionMode::Plan => Some(CLAUDE_MODE_PLAN.to_string()),
                InteractionMode::Default => {
                    if self.core.current_mode.lock().await.as_str() == CLAUDE_MODE_PLAN {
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
            match self.core.apply_permission_mode_stepped(&mode_id).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Err(format!("切换 Claude 权限模式 `{mode_id}` 需要重启会话"));
                }
                Err(e) => {
                    rollback_turn();
                    return Err(e);
                }
                Ok(_) => {}
            }
        }

        // 若等待选项更新期间收到中断信号，立即收口并不再下发消息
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
            return Ok(turn_id);
        }

        {
            let mut tracker = self
                .core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.reset_for_new_turn();
        }

        let rewritten = rewrite_claude_skill_slash(&turn.prompt);
        let composed_prompt = match turn
            .system_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(note) => format!("[System Note]\n{note}\n\n{rewritten}"),
            None => rewritten.into_owned(),
        };
        let payload = build_claude_stream_json_user_line(
            &composed_prompt,
            &turn.attachments,
            &prompt_uuid,
            None,
        );

        self.core.hub.emit(AgentEvent::TurnStarted(turn_id.clone()));

        if let Err(err) = self.core.write_stdin_bytes(&payload).await {
            self.core
                .finish_active_turn(
                    Some(&turn_id),
                    TurnOutcome::Failed {
                        error: err.clone(),
                        interrupted: false,
                    },
                )
                .await;
            return Err(err);
        }

        Ok(turn_id)
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for ClaudeWarmSession {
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
        match self.start_turn_internal(turn, None).await {
            Ok(tid) => Ok(WitResult::Ok(tid)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn steer_turn(
        &self,
        turn_id: String,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Claude Code 会话已关闭".into()));
        }
        let followup_uuid = uuid::Uuid::new_v4().to_string();
        // 先在持锁期间预注册计数与 prompt UUID，防止写完 stdin 后、重获锁前 result 先到引发提前收口
        let target_turn_id = {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(cur) = active.as_mut() else {
                return Ok(WitResult::Err("当前无进行中的 Claude 轮次可注入 steer".into()));
            };
            if !turn_id.is_empty() && cur.turn_id != turn_id {
                return Ok(WitResult::Err(format!(
                    "steer_turn 的 turn_id `{turn_id}` 与当前活跃轮次 `{}` 不匹配",
                    cur.turn_id
                )));
            }
            cur.pending_results += 1;
            cur.outstanding_prompts.insert(followup_uuid.clone());
            cur.turn_id.clone()
        };

        let payload = build_claude_stream_json_user_line(
            &message,
            &attachments,
            &followup_uuid,
            Some("next"),
        );
        if let Err(err) = self.core.write_stdin_bytes(&payload).await {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(cur) = active.as_mut() {
                if cur.turn_id == target_turn_id
                    && cur.outstanding_prompts.remove(&followup_uuid)
                {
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
                    // 陈旧或不匹配的 turn_id 必须直接忽略，避免误杀新轮次或空闲热会话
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

        // 第一段优雅中断：撤回挂起交互并发送 control_request interrupt，保持热会话存活
        let filter_tid = (!turn_id.is_empty()).then_some(turn_id.as_str());
        self.core.withdraw_pending_interactions(filter_tid).await;

        let ctrl_res = self
            .core
            .send_control_request(json!({ "subtype": "interrupt" }), Duration::from_secs(2))
            .await;
        if let Err(err) = ctrl_res {
            // 若旧版 CLI 不支持 interrupt control_request，在 Unix 下尝试发送 SIGINT 作为优雅降级
            if is_unsupported_control_error(&err.to_ascii_lowercase()) {
                #[cfg(unix)]
                {
                    if let Some(pid) = self
                        .core
                        .child
                        .lock()
                        .await
                        .as_ref()
                        .and_then(Child::id)
                        .and_then(|p| i32::try_from(p).ok())
                        .filter(|&p| p > 1)
                    {
                        extern "C" {
                            fn kill(pid: i32, sig: i32) -> i32;
                        }
                        unsafe {
                            let _ = kill(pid, 2); // SIGINT
                        }
                    }
                }
            }
        }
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
            return Ok(WitResult::Err("Claude Code 会话已关闭，无法更新选项".into()));
        }

        let mut outcome = OptionUpdateOutcome::AppliedLive;

        // 1. 权限模式 / Plan 模式阶梯热切
        let target_mode = patch
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| match patch.interaction_mode {
                Some(InteractionMode::Plan) => Some(CLAUDE_MODE_PLAN.to_string()),
                Some(InteractionMode::Default) => Some("__exit_plan__".to_string()),
                None => None,
            });
        if let Some(raw_target) = target_mode {
            let resolved = if raw_target == "__exit_plan__" {
                if self.core.current_mode.lock().await.as_str() == CLAUDE_MODE_PLAN {
                    Some(self.core.last_non_plan_mode.lock().await.clone())
                } else {
                    None
                }
            } else {
                Some(raw_target)
            };
            if let Some(mode_id) = resolved {
                match self.core.apply_permission_mode_stepped(&mode_id).await {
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
            match self.core.apply_model_live(model).await {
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

        // 3. 热切思考等级（按 CLI 版本与 apply_flag_settings 响应判定 AppliedLive 或 RequiresRestart）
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
                Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                    outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                }
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Err(e) => return Ok(WitResult::Err(e)),
            }
        }

        // 4. 泛化扩展选项（尝试 apply_flag_settings）
        if !patch.extra_options.is_empty() {
            let mut settings_map = serde_json::Map::new();
            for opt in &patch.extra_options {
                let id = opt.id.trim();
                let val = opt.value.trim();
                if !id.is_empty() && !val.is_empty() {
                    settings_map.insert(id.to_string(), Value::String(val.to_string()));
                }
            }
            if !settings_map.is_empty() {
                if self
                    .core
                    .send_control_request(
                        json!({
                            "subtype": "apply_flag_settings",
                            "settings": Value::Object(settings_map),
                        }),
                        Duration::from_secs(10),
                    )
                    .await
                    .is_err()
                {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
            }
        }

        Ok(WitResult::Ok(outcome))
    }

    async fn compact(&self, instructions: Option<String>) -> zpf_sdk::Result<WitResult<(), String>> {
        let prompt = match instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(inst) => format!("/compact {inst}"),
            None => "/compact".to_string(),
        };
        let (tx, rx) = oneshot::channel();
        let req = TurnRequest {
            prompt,
            attachments: Vec::new(),
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };
        if let Err(err) = self.start_turn_internal(req, Some(tx)).await {
            return Ok(WitResult::Err(err));
        }
        match rx.await {
            Ok(Ok(())) => Ok(WitResult::Ok(())),
            Ok(Err(err)) => Ok(WitResult::Err(err)),
            Err(_) => Ok(WitResult::Err("会话压缩过程中连接中断".into())),
        }
    }

    async fn stop_subagent(&self, subagent_id: String) -> zpf_sdk::Result<WitResult<(), String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Claude Code 会话已关闭".into()));
        }
        let resolved_id = {
            let tracker = self
                .core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.resolve_active_subagent_id(&subagent_id)
        };
        let Some(target_id) = resolved_id else {
            return Ok(WitResult::Err(format!("未找到活跃子代理: {subagent_id}")));
        };

        match self
            .core
            .send_control_request(
                json!({
                    "subtype": "stop_task",
                    "task_id": target_id,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => {
                let turn_id = self.core.current_turn_id();
                let finish_ev = {
                    let mut tracker = self
                        .core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.mark_stopped(&target_id, &turn_id)
                };
                if let Some(ev) = finish_ev {
                    self.core.hub.emit(ev);
                }
                Ok(WitResult::Ok(()))
            }
            Err(err) => Ok(WitResult::Err(format!(
                "停止 Claude 子代理 `{target_id}` 失败: {err}"
            ))),
        }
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

/// 生成被动探测阶段专用的隔离空配置目录（禁用用户 MCP 与全部用户 Hooks），返回 `(guard, empty_mcp_path, passive_settings_path)`。
pub(crate) fn prepare_passive_probe_stage(
) -> std::result::Result<(FallbackStageGuard, std::path::PathBuf, std::path::PathBuf), String> {
    let dir = std::env::temp_dir().join(format!(
        "zf-claude-probe-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("创建被动探测临时目录失败: {e}"))?;
    let guard = FallbackStageGuard(Some(dir.clone()));
    let empty_mcp = dir.join("empty-mcp.json");
    let passive_settings = dir.join("passive-settings.json");
    crate::write_stage_file_0600(&empty_mcp, br#"{"mcpServers":{}}"#)?;
    crate::write_stage_file_0600(
        &passive_settings,
        br#"{"disableAllHooks":true,"hooks":{}}"#,
    )?;
    Ok((guard, empty_mcp, passive_settings))
}

#[cfg(test)]
impl ClaudeWarmSession {
    pub(crate) fn new_for_unit_test(
        turn_id: &str,
        prompt_uuid: &str,
        compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
    ) -> Self {
        let (hub, event_rx) = EventHub::new();
        let core = Arc::new(ClaudeWarmCore {
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            root_blocks_bypass: false,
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
            cli_version: std::sync::Mutex::new(None),
            active_turn: std::sync::Mutex::new(Some(ActiveTurnState::new(
                turn_id.to_string(),
                prompt_uuid.to_string(),
                compact_done_tx,
            ))),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(ClaudeSubagentTracker::new()),
            permission_modes: Mutex::new(Vec::new()),
            current_mode: Mutex::new(CLAUDE_MODE_DEFAULT.to_string()),
            last_non_plan_mode: Mutex::new(CLAUDE_MODE_DEFAULT.to_string()),
            current_model: Mutex::new(None),
            current_effort: Mutex::new(None),
            close_gate: Mutex::new(()),
            resource_guard: std::sync::Mutex::new(None),
        });
        Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        }
    }

    pub(crate) fn stdin_lock(&self) -> Arc<Mutex<Option<ChildStdin>>> {
        Arc::clone(&self.core.stdin)
    }

    pub(crate) fn active_turn_accounting(&self) -> Option<(usize, HashSet<String>)> {
        self.core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| (t.pending_results, t.outstanding_prompts.clone()))
    }

    pub(crate) async fn insert_pending_permission_for_test(
        &self,
        req_id: &str,
        turn_id: &str,
    ) -> oneshot::Receiver<PermissionReply> {
        let (tx, rx) = oneshot::channel();
        let mut map = self.core.pending_permissions.lock().await;
        map.insert(
            req_id.to_string(),
            PendingPermissionEntry {
                turn_id: turn_id.to_string(),
                tx,
            },
        );
        self.core
            .pending_permission_count
            .fetch_add(1, Ordering::SeqCst);
        rx
    }

    pub(crate) async fn has_pending_permission_for_test(&self, req_id: &str) -> (bool, u32) {
        let exists = self.core.pending_permissions.lock().await.contains_key(req_id);
        let count = self.core.pending_permission_count.load(Ordering::SeqCst);
        (exists, count)
    }

    pub(crate) async fn finish_active_turn_interrupted_for_test(&self, summary: Option<String>) {
        self.core
            .finish_active_turn(
                None,
                TurnOutcome::Completed {
                    summary,
                    interrupted: true,
                },
            )
            .await;
    }

    pub(crate) fn mark_active_turn_interrupted_for_test(&self) {
        if let Some(cur) = self
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            cur.interrupted = true;
        }
    }

    pub(crate) async fn finish_active_turn_completed_for_test(&self, summary: Option<String>) {
        self.core
            .finish_active_turn(
                None,
                TurnOutcome::Completed {
                    summary,
                    interrupted: false,
                },
            )
            .await;
    }
}

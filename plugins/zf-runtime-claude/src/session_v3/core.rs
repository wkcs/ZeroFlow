//! Claude Code v3 热会话核心状态与在线控制操作（权限阶梯热切、模型/思考等级/`fastMode` 热更新与优雅关停）。

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin};
use tokio::sync::{oneshot, Mutex};
use zf_contracts::model_catalog::strip_synthetic_extra_options;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CompactionPhase, CompactionStatusEvent, ContextUsageSnapshot, OptionUpdateOutcome,
    OptionValue, PermissionModeDescriptor, PermissionReply, ToolPolicySpec, TurnTerminalEvent,
};
use zf_runtime_kit::acp_v3::EventHub;
use zf_runtime_kit::proc::{kill_process_tree, SemVer};

use crate::permissions::{
    build_permission_mode_ladder, CLAUDE_MODE_BYPASS, CLAUDE_MODE_PLAN,
};
use crate::subagent::ClaudeSubagentTracker;
use crate::FallbackStageGuard;

/// 支持通过 `apply_flag_settings` 运行期热切 `effortLevel` 的最低 Claude CLI 版本门限。
pub(super) const MIN_LIVE_EFFORT_VERSION: (u64, u64, u64) = (2, 1, 0);

pub(super) struct PendingControlRpc {
    pub(super) closed: bool,
    pub(super) close_reason: Option<String>,
    pub(super) waiters: HashMap<String, oneshot::Sender<std::result::Result<Value, String>>>,
}

impl PendingControlRpc {
    pub(super) fn new() -> Self {
        Self {
            closed: false,
            close_reason: None,
            waiters: HashMap::new(),
        }
    }

    pub(super) fn close_and_drain(&mut self, reason: String) {
        self.closed = true;
        self.close_reason = Some(reason.clone());
        for (_, tx) in self.waiters.drain() {
            let _ = tx.send(Err(reason.clone()));
        }
    }
}

pub(super) struct ActiveTurnState {
    pub(super) turn_id: String,
    pub(super) interrupted: bool,
    pub(super) force_killed: bool,
    pub(super) pending_results: usize,
    pub(super) outstanding_prompts: HashSet<String>,
    pub(super) use_result_uuid_accounting: Option<bool>,
    pub(super) saw_local_or_compact_output: bool,
    pub(super) saw_compaction_terminal: bool,
    pub(super) is_compact_turn: bool,
    pub(super) compaction_error: Option<String>,
    pub(super) streamed_text_by_scope: HashMap<Option<String>, bool>,
    pub(super) streamed_thinking_by_scope: HashMap<Option<String>, bool>,
    /// 若本轮由 `compact()` 触发，完成后通过此 oneshot 唤醒调用方。
    pub(super) compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
}

impl ActiveTurnState {
    pub(super) fn new(
        turn_id: String,
        prompt_uuid: String,
        compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
    ) -> Self {
        let mut outstanding_prompts = HashSet::new();
        outstanding_prompts.insert(prompt_uuid);
        let is_compact_turn = compact_done_tx.is_some();
        Self {
            turn_id,
            interrupted: false,
            force_killed: false,
            pending_results: 1,
            outstanding_prompts,
            use_result_uuid_accounting: None,
            saw_local_or_compact_output: false,
            saw_compaction_terminal: false,
            is_compact_turn,
            compaction_error: None,
            streamed_text_by_scope: HashMap::new(),
            streamed_thinking_by_scope: HashMap::new(),
            compact_done_tx,
        }
    }
}

pub(super) struct PendingPermissionEntry {
    pub(super) turn_id: String,
    pub(super) tx: oneshot::Sender<PermissionReply>,
}

pub(super) struct PendingUserInputEntry {
    pub(super) turn_id: String,
    pub(super) tx: oneshot::Sender<String>,
}

#[derive(Debug, Clone)]
pub(super) enum TurnOutcome {
    Completed {
        summary: Option<String>,
        interrupted: bool,
    },
    Failed {
        error: String,
        interrupted: bool,
    },
}

pub(super) struct ClaudeWarmCore {
    pub(super) binary: String,
    pub(super) cwd: String,
    pub(super) launch_env: Vec<(String, String)>,
    pub(super) initial_resume_session_id: Option<String>,
    pub(super) file_checkpointing_enabled: bool,
    pub(super) tool_policy: ToolPolicySpec,
    pub(super) root_blocks_bypass: bool,
    pub(super) stdin: Arc<Mutex<Option<ChildStdin>>>,
    pub(super) child: Mutex<Option<Child>>,
    pub(super) pending_control: Arc<Mutex<PendingControlRpc>>,
    pub(super) next_ctrl_seq: AtomicU64,
    pub(super) next_turn_seq: AtomicU64,
    pub(super) next_perm_seq: AtomicU64,
    pub(super) next_input_seq: AtomicU64,
    pub(super) hub: Arc<EventHub>,
    pub(super) alive: AtomicBool,
    pub(super) busy: AtomicBool,
    pub(super) finishing_turn: AtomicBool,
    pub(super) rewinding: AtomicBool,
    pub(super) closing: AtomicBool,
    pub(super) bound_session_id: std::sync::Mutex<Option<String>>,
    pub(super) cli_version: std::sync::Mutex<Option<SemVer>>,
    pub(super) cached_auto_compact_window: std::sync::Mutex<Option<u64>>,
    pub(super) last_context_window: AtomicU64,
    pub(super) last_context_usage: std::sync::Mutex<Option<ContextUsageSnapshot>>,
    pub(super) context_epoch: AtomicU64,
    pub(super) last_refresh_epoch: AtomicU64,
    pub(super) supports_get_context_usage: AtomicBool,
    pub(super) recorded_checkpoints: std::sync::Mutex<HashSet<String>>,
    pub(super) active_turn: std::sync::Mutex<Option<ActiveTurnState>>,
    pub(super) pending_permissions: Mutex<HashMap<String, PendingPermissionEntry>>,
    pub(super) pending_user_inputs: Mutex<HashMap<String, PendingUserInputEntry>>,
    pub(super) pending_permission_count: AtomicU32,
    pub(super) subagent_tracker: std::sync::Mutex<ClaudeSubagentTracker>,
    pub(super) permission_modes: Mutex<Vec<PermissionModeDescriptor>>,
    pub(super) current_mode: Mutex<String>,
    pub(super) last_non_plan_mode: Mutex<String>,
    pub(super) current_model: Mutex<Option<String>>,
    pub(super) current_effort: Mutex<Option<String>>,
    pub(super) close_gate: Mutex<()>,
    pub(super) resource_guard: std::sync::Mutex<Option<FallbackStageGuard>>,
}

impl ClaudeWarmCore {
    pub(super) fn current_turn_id(&self) -> String {
        self.active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| t.turn_id.clone())
            .unwrap_or_default()
    }

    pub(super) async fn write_stdin_json(&self, payload: &Value) -> std::result::Result<(), String> {
        let mut bytes =
            serde_json::to_vec(payload).map_err(|e| format!("序列化 Claude JSON 失败: {e}"))?;
        bytes.push(b'\n');
        self.write_stdin_bytes(&bytes).await
    }

    pub(super) async fn write_stdin_bytes(&self, bytes: &[u8]) -> std::result::Result<(), String> {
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

    pub(super) async fn send_control_request(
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

    pub(super) fn bind_session_id_if_changed(&self, sid: &str) {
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

    /// 返回当前已绑定的 Claude 原生会话 ID；若尚未收到运行期 `session_id` 则回退至启动时的 `resume_session_id`。
    pub(super) fn effective_session_id(&self) -> Option<String> {
        self.bound_session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .or_else(|| self.initial_resume_session_id.clone())
    }

    pub(super) fn cached_auto_compact_window(&self) -> Option<u64> {
        *self
            .cached_auto_compact_window
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn set_cached_auto_compact_window(&self, window: u64) {
        if window == 0 {
            return;
        }
        *self
            .cached_auto_compact_window
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(window);
    }

    pub(super) fn last_context_usage_snapshot(&self) -> Option<ContextUsageSnapshot> {
        self.last_context_usage
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(super) fn set_last_context_usage_snapshot(&self, snap: ContextUsageSnapshot) {
        if snap.context_window > 0 {
            self.last_context_window
                .store(snap.context_window, Ordering::SeqCst);
        }
        *self
            .last_context_usage
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(snap);
    }

    /// 清除压缩/回退前已过期的上下文用量快照（保留模型窗口上限 `last_context_window`），避免继承旧 `cache_*_tokens`。
    pub(super) fn clear_last_context_usage_snapshot(&self) {
        *self
            .last_context_usage
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub(super) fn last_context_window(&self) -> Option<u64> {
        let w = self.last_context_window.load(Ordering::SeqCst);
        (w > 0).then_some(w)
    }

    pub(super) fn current_context_epoch(&self) -> u64 {
        self.context_epoch.load(Ordering::SeqCst)
    }

    /// 递增上下文用量世代号（新轮次、压缩或回退时调用，用于丢弃异步在途的过期 `get_context_usage` 响应）。
    pub(super) fn bump_context_epoch(&self) -> u64 {
        self.context_epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// 去重登记已捕获的用户消息检查点 UUID；仅首次出现返回 `true`。
    pub(super) fn record_checkpoint_once(&self, uuid: &str) -> bool {
        let trimmed = uuid.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.recorded_checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(trimmed.to_string())
    }

    pub(super) fn decrement_pending_perm_count(&self) {
        let _ = self
            .pending_permission_count
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            });
    }

    /// 撤回指定轮次（或全部）挂起的权限审批与用户输入请求，并自动唤醒阻塞回包任务避免子进程死锁。
    pub(super) async fn withdraw_pending_interactions(&self, only_turn_id: Option<&str>) {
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
    /// 在 `active_turn` 同一锁下置位/复位 `finishing_turn`，防止 `.await` 窗口内与 `RewindOpGuard` 发生 `busy` 覆写竞态。
    pub(super) async fn finish_active_turn(
        &self,
        expected_turn_id: Option<&str>,
        outcome: TurnOutcome,
    ) {
        struct FinishingTurnGuard<'a> {
            core: &'a ClaudeWarmCore,
            released: bool,
        }

        impl<'a> FinishingTurnGuard<'a> {
            fn release_now(mut self) {
                self.release_inner();
                self.released = true;
            }

            fn release_inner(&self) {
                let guard = self
                    .core
                    .active_turn
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                self.core.finishing_turn.store(false, Ordering::SeqCst);
                if guard.is_none() && !self.core.rewinding.load(Ordering::SeqCst) {
                    self.core.busy.store(false, Ordering::SeqCst);
                }
            }
        }

        impl Drop for FinishingTurnGuard<'_> {
            fn drop(&mut self) {
                if !self.released {
                    self.release_inner();
                }
            }
        }

        let taken = {
            let mut guard = self.active_turn.lock().unwrap_or_else(|e| e.into_inner());
            let matches = match (guard.as_ref(), expected_turn_id) {
                (Some(cur), Some(tid)) => cur.turn_id == tid,
                (Some(_), None) => true,
                (None, _) => false,
            };
            if matches {
                self.finishing_turn.store(true, Ordering::SeqCst);
                guard.take()
            } else {
                None
            }
        };
        let Some(mut turn) = taken else {
            return;
        };
        let finishing_guard = FinishingTurnGuard {
            core: self,
            released: false,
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

        // 先在 active_turn 锁下原子复位 finishing_turn 并在无新轮次/无回退时置 busy=false，再发射终态事件
        finishing_guard.release_now();

        if let Some(done_tx) = turn.compact_done_tx.take() {
            let compact_err = error_msg.clone().or_else(|| turn.compaction_error.clone());
            if !turn.saw_compaction_terminal {
                let comp_ev = match &compact_err {
                    Some(e) => CompactionStatusEvent {
                        phase: CompactionPhase::Failed,
                        summary: None,
                        error: Some(e.clone()),
                        pre_tokens: None,
                        post_tokens: None,
                    },
                    None if interrupted => CompactionStatusEvent {
                        phase: CompactionPhase::Failed,
                        summary: None,
                        error: Some("会话压缩已中断".into()),
                        pre_tokens: None,
                        post_tokens: None,
                    },
                    None => CompactionStatusEvent {
                        phase: CompactionPhase::Completed,
                        summary: summary.clone(),
                        error: None,
                        pre_tokens: None,
                        post_tokens: None,
                    },
                };
                self.hub.emit(AgentEvent::CompactionStatus(comp_ev));
            }
            let _ = match compact_err {
                Some(e) => done_tx.send(Err(e)),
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
    pub(super) async fn apply_permission_mode_stepped(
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

    pub(super) async fn apply_model_live(
        &self,
        model: &str,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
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

    fn supports_live_effort_version(&self) -> bool {
        if let Some(ver) = *self.cli_version.lock().unwrap_or_else(|e| e.into_inner()) {
            return ver.at_least(
                MIN_LIVE_EFFORT_VERSION.0,
                MIN_LIVE_EFFORT_VERSION.1,
                MIN_LIVE_EFFORT_VERSION.2,
            );
        }
        true
    }

    pub(super) async fn apply_effort_live(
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
        if !self.supports_live_effort_version() {
            return Ok(OptionUpdateOutcome::RequiresRestart);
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

    /// 清除当前会话思考等级覆盖：下发 `apply_flag_settings { effortLevel: null }`，不支持则返回 `RequiresRestart`。
    pub(super) async fn apply_clear_effort_live(
        &self,
    ) -> std::result::Result<OptionUpdateOutcome, String> {
        if !self.supports_live_effort_version() {
            return Ok(OptionUpdateOutcome::RequiresRestart);
        }
        match self
            .send_control_request(
                json!({
                    "subtype": "apply_flag_settings",
                    "settings": {
                        "effortLevel": Value::Null,
                    }
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => {
                *self.current_effort.lock().await = None;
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

    /// 下发泛化扩展选项（先 trim 再剥离 `__zf_*` 合成选项，并将 `fast_mode` 映射为 `fastMode` 布尔值）。
    pub(super) async fn apply_extra_options_live(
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
            let key = match opt.id.as_str() {
                "fast_mode" | "fastMode" => "fastMode",
                other => other,
            };
            let json_val = match opt.value.to_ascii_lowercase().as_str() {
                "true" => Value::Bool(true),
                "false" => Value::Bool(false),
                _ => Value::String(opt.value),
            };
            settings_map.insert(key.to_string(), json_val);
        }

        match self
            .send_control_request(
                json!({
                    "subtype": "apply_flag_settings",
                    "settings": Value::Object(settings_map),
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => Ok(OptionUpdateOutcome::AppliedLive),
            Err(err) => {
                if !self.alive.load(Ordering::SeqCst) {
                    return Err(err);
                }
                Ok(OptionUpdateOutcome::RequiresRestart)
            }
        }
    }

    /// 串行化彻底关闭子进程树、回收挂起交互与未决控制请求，并仅在子进程彻底退出后释放暂存目录守卫。
    pub(super) async fn shutdown_all(&self, end_reason: Option<String>, graceful_eof: bool) {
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

pub(super) fn is_unsupported_control_error(lower: &str) -> bool {
    lower.contains("unsupported")
        || lower.contains("unknown")
        || lower.contains("not found")
        || lower.contains("not implemented")
        || lower.contains("unrecognized")
}

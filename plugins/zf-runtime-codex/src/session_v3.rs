//! OpenAI Codex v3 长驻多会话复用热会话（基于 `SharedAppServer`）：
//! 支持多轮复用、按轮生效的 `ApplyOnNextTurn` 动态选项更新（含细粒度 Full Access 与正交 Plan）、
//! 真实双向 `requestApproval` / `requestUserInput` 桥接（零污染回包）、
//! `collabAgentToolCall` + 非主 `threadId` 嵌套子代理及双段式中断。

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::model_catalog::SYNTHETIC_OPTION_PREFIX;
use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, CompactionPhase, CompactionStatusEvent, ContextUsageSnapshot,
    EnvPair, ForkRequest, ForkResult, InteractionMode, OptionPatch, OptionUpdateOutcome,
    OptionValue, PermissionReply, QueueDeliveryMode, RewindRequest, RewindResult, SessionHealth,
    SessionOpenSpec, SideQuestionRequest, SideQuestionResult, TextChunkEvent, TokenUsage,
    ToolFinishedEvent, ToolPolicySpec, ToolStartedEvent, TurnDiffEvent, TurnRequest,
    TurnTerminalEvent, UserInputRequestEvent,
};
use zf_runtime_kit::acp_v3::{pump_event_receiver_to_typed_sender, EventHub};
use zf_runtime_kit::proc::process_group_has_descendants;
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;

use crate::permissions::{
    build_codex_approval_response, build_codex_permission_request_event,
    build_codex_thread_request, build_codex_turn_params, build_codex_user_input_cancel_response,
    build_codex_user_input_response, check_codex_tool_policy_hard_deny,
    is_codex_approval_request_method, is_codex_user_input_request_method,
};
use crate::shared_server::{
    global_shared_server_pool, RoutedServerFrame, SharedAppServerPool, SharedServerLease,
};
use crate::subagent::{CodexSubagentTracker, CollabPhase};
use crate::{
    build_codex_user_inputs, default_codex_slash_commands, extract_codex_file_change_output,
    extract_codex_file_change_spec, extract_codex_item_output, extract_codex_item_spec,
    is_codex_file_change_kind, load_codex_handoff_inject_file, merge_codex_slash_commands,
    parse_codex_skills_list, parse_codex_slash_action, rewrite_codex_skill_tokens,
    scan_codex_local_prompts, CodexHandoffInjectFile, CodexSlashAction,
};

pub(crate) struct ActiveTurnState {
    pub(crate) turn_id: String,
    pub(crate) codex_turn_id: Option<String>,
    pub(crate) interrupted: bool,
    pub(crate) force_killed: bool,
    pub(crate) streamed_agent_text: bool,
    pub(crate) last_error: Option<String>,
    pub(crate) is_compact_turn: bool,
    pub(crate) saw_compaction_terminal: bool,
    pub(crate) compact_done_tx: Option<oneshot::Sender<Result<(), String>>>,
}

impl ActiveTurnState {
    fn new(
        turn_id: String,
        compact_done_tx: Option<oneshot::Sender<Result<(), String>>>,
        is_compact_turn: bool,
    ) -> Self {
        Self {
            turn_id,
            codex_turn_id: None,
            interrupted: false,
            force_killed: false,
            streamed_agent_text: false,
            last_error: None,
            is_compact_turn,
            saw_compaction_terminal: false,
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
pub(crate) enum TurnOutcome {
    Completed {
        summary: Option<String>,
        interrupted: bool,
    },
    Failed {
        error: String,
        interrupted: bool,
    },
}

struct SessionOptionsState {
    model: Option<String>,
    reasoning_effort: Option<String>,
    service_tier: Option<String>,
    permission_mode: Option<String>,
    interaction_mode: InteractionMode,
}

/// 从扩展选项列表中提取 `service_tier` 覆写值（先 `trim` 再过滤 `__zf_*` 合成选项）。
/// 返回 `None` 表示未指定；`Some(None)` 表示显式清空/重置为 `"default"`；`Some(Some(v))` 表示设置具体档位。
fn extract_service_tier_override(extra_options: &[OptionValue]) -> Option<Option<String>> {
    let mut result = None;
    for opt in extra_options {
        let id = opt.id.trim();
        if id.is_empty() || id.starts_with(SYNTHETIC_OPTION_PREFIX) {
            continue;
        }
        if id.eq_ignore_ascii_case("service_tier") {
            let val = opt.value.trim();
            if val.is_empty() || val.eq_ignore_ascii_case("default") {
                result = Some(None);
            } else {
                result = Some(Some(val.to_ascii_lowercase()));
            }
        }
    }
    result
}

const MAX_RETIRED_CODEX_TURN_IDS: usize = 256;

struct RetiredTurnIds {
    set: HashSet<String>,
    order: VecDeque<String>,
}

impl RetiredTurnIds {
    fn new() -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
        }
    }

    fn insert(&mut self, tid: &str) {
        let trimmed = tid.trim();
        if trimmed.is_empty() || !self.set.insert(trimmed.to_string()) {
            return;
        }
        self.order.push_back(trimmed.to_string());
        while self.order.len() > MAX_RETIRED_CODEX_TURN_IDS {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
            }
        }
    }

    fn contains(&self, tid: &str) -> bool {
        self.set.contains(tid.trim())
    }
}

pub(crate) struct CodexWarmCore {
    pub(crate) cwd: String,
    tool_policy: ToolPolicySpec,
    pub(crate) primary_thread_id: String,
    pub(crate) lease: SharedServerLease,
    pub(crate) hub: Arc<EventHub>,
    pub(crate) alive: AtomicBool,
    pub(crate) busy: AtomicBool,
    pub(crate) finishing_turn: AtomicBool,
    pub(crate) rewinding: AtomicBool,
    pub(crate) closing: AtomicBool,
    next_turn_seq: AtomicU64,
    next_perm_seq: AtomicU64,
    next_input_seq: AtomicU64,
    options: Mutex<SessionOptionsState>,
    handoff_inject: Mutex<Option<CodexHandoffInjectFile>>,
    pub(crate) active_turn: std::sync::Mutex<Option<ActiveTurnState>>,
    retired_codex_turn_ids: std::sync::Mutex<RetiredTurnIds>,
    emitted_compaction_turn_ids: std::sync::Mutex<RetiredTurnIds>,
    latest_turn_diff: std::sync::Mutex<Option<TurnDiffEvent>>,
    recorded_checkpoints: std::sync::Mutex<HashSet<String>>,
    pub(crate) pending_revert: std::sync::Mutex<Option<oneshot::Sender<Result<Value, String>>>>,
    pending_permissions: Mutex<HashMap<String, PendingPermissionEntry>>,
    pending_user_inputs: Mutex<HashMap<String, PendingUserInputEntry>>,
    pending_permission_count: AtomicU32,
    subagent_tracker: std::sync::Mutex<CodexSubagentTracker>,
    close_gate: Mutex<()>,
}

/// 轮次收尾期守卫：确保 `finish_active_turn` 异步清理期间阻断新轮次/回退交错，并在退出或取消时原子复位 `finishing_turn` 与 `busy`。
struct CodexFinishingTurnGuard<'a> {
    core: &'a CodexWarmCore,
    released: bool,
}

impl<'a> CodexFinishingTurnGuard<'a> {
    fn release_now(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        let active = self
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        self.core.finishing_turn.store(false, Ordering::SeqCst);
        if active.is_none() && !self.core.rewinding.load(Ordering::SeqCst) {
            self.core.busy.store(false, Ordering::SeqCst);
        }
    }
}

impl Drop for CodexFinishingTurnGuard<'_> {
    fn drop(&mut self) {
        self.release_now();
    }
}

impl CodexWarmCore {
    pub(crate) fn retire_codex_turn_id(&self, ctid: &str) {
        self.retired_codex_turn_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(ctid);
    }

    pub(crate) fn mark_compaction_turn_emitted(&self, ctid: &str) -> bool {
        let trimmed = ctid.trim();
        if trimmed.is_empty() {
            return true;
        }
        let mut guard = self
            .emitted_compaction_turn_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if guard.contains(trimmed) {
            return false;
        }
        guard.insert(trimmed);
        true
    }

    pub(crate) fn set_latest_turn_diff(&self, diff: Option<TurnDiffEvent>) {
        *self
            .latest_turn_diff
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = diff;
    }

    pub(crate) fn latest_turn_diff(&self) -> Option<TurnDiffEvent> {
        self.latest_turn_diff
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub(crate) fn record_checkpoint_once(&self, checkpoint_id: &str) -> bool {
        let trimmed = checkpoint_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        self.recorded_checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(trimmed.to_string())
    }

    pub(crate) fn clear_recorded_checkpoints(&self) {
        self.recorded_checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn fail_pending_revert(&self, reason: &str) {
        let waiter = self
            .pending_revert
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(tx) = waiter {
            let _ = tx.send(Err(reason.to_string()));
        }
    }

    fn is_codex_turn_retired(&self, ctid: &str) -> bool {
        self.retired_codex_turn_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(ctid)
    }

    fn current_turn_id(&self) -> String {
        self.active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| t.turn_id.clone())
            .unwrap_or_default()
    }

    fn decrement_pending_perm_count(&self) {
        let _ = self
            .pending_permission_count
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_sub(1))
            });
    }

    /// 撤回指定轮次（或全部）挂起的权限审批与用户输入等待者，自动释放阻塞任务回复 cancel 避免服务端死锁。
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

    /// 原子收口当前活跃轮次：撤回挂起审批、收口非 parked 孤儿子代理、先复位 `finishing_turn`/`busy` 再发射终态事件。
    pub(crate) async fn finish_active_turn(
        &self,
        expected_turn_id: Option<&str>,
        outcome: TurnOutcome,
    ) {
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
        let mut finishing_guard = CodexFinishingTurnGuard {
            core: self,
            released: false,
        };

        if let Some(ctid) = turn.codex_turn_id.as_deref() {
            self.lease.unregister_turn(ctid);
            self.retire_codex_turn_id(ctid);
        }
        self.withdraw_pending_interactions(Some(&turn.turn_id)).await;

        let (summary, error_msg, interrupted) = match outcome {
            TurnOutcome::Completed {
                summary,
                interrupted,
            } => (
                summary,
                None,
                interrupted || turn.interrupted || turn.force_killed,
            ),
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

        // 先在 active_turn 锁下原子复位 finishing_turn 并收敛 busy，保证调用方收到终态后 health_check 零竞态
        finishing_guard.release_now();

        if turn.is_compact_turn && !turn.saw_compaction_terminal {
            if let Some(ctid) = turn.codex_turn_id.as_deref() {
                let _ = self.mark_compaction_turn_emitted(ctid);
            }
            let comp_ev = match &error_msg {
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
                    error: Some("Codex 上下文压缩已中断".into()),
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

        if let Some(done_tx) = turn.compact_done_tx.take() {
            let _ = match &error_msg {
                Some(e) => done_tx.send(Err(e.clone())),
                None if interrupted => done_tx.send(Err("Codex 上下文压缩已中断".into())),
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

    async fn shutdown_session(&self, end_reason: Option<String>) {
        let _gate = self.close_gate.lock().await;
        if self.closing.swap(true, Ordering::SeqCst) {
            return;
        }
        self.alive.store(false, Ordering::SeqCst);

        // 仅当本会话存在活跃轮次（而非仅回退中）且进程仍存活时，先发短超时 turn/interrupt 再释放租约
        let active_turn_codex_tid = self
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| t.codex_turn_id.clone());
        self.fail_pending_revert("Codex 热会话已关闭，回退已中断");
        if self.lease.server().is_alive() {
            if let Some(active_codex_tid) = active_turn_codex_tid {
                let mut params = json!({ "threadId": self.primary_thread_id });
                if let Some(ctid) = active_codex_tid {
                    params["turnId"] = json!(ctid);
                }
                let _ = self
                    .lease
                    .server()
                    .send_rpc_request("turn/interrupt", params, Duration::from_millis(400))
                    .await;
            }
        }

        self.finish_active_turn(
            None,
            TurnOutcome::Completed {
                summary: None,
                interrupted: true,
            },
        )
        .await;
        self.withdraw_pending_interactions(None).await;
        self.lease.unregister_thread(&self.primary_thread_id);
        self.hub.end_session(end_reason);
        // 释放共享租约（若为最后一条租约，内部会先强杀进程树再释放 Overlay）
        self.lease.release().await;
    }
}

/// 从通知/请求参数中提取所属 `threadId`（未提供时默认归属主线程）。
fn extract_frame_thread_id<'a>(params: &'a Value, primary_thread_id: &'a str) -> &'a str {
    for ptr in [
        "/threadId",
        "/thread_id",
        "/thread/id",
        "/turn/threadId",
        "/turn/thread_id",
        "/item/threadId",
        "/item/thread_id",
        "/conversationId",
    ] {
        if let Some(s) = params
            .pointer(ptr)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return s;
        }
    }
    primary_thread_id
}

fn extract_frame_parent_thread_id(params: &Value) -> Option<&str> {
    for ptr in [
        "/parentThreadId",
        "/parent_thread_id",
        "/thread/parentThreadId",
        "/thread/parent_thread_id",
        "/thread/source/subAgent/thread_spawn/parent_thread_id",
        "/thread/source/subAgent/threadSpawn/parentThreadId",
    ] {
        if let Some(s) = params
            .pointer(ptr)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

async fn run_session_frame_loop(
    core: Arc<CodexWarmCore>,
    mut rx: mpsc::UnboundedReceiver<RoutedServerFrame>,
) {
    while let Some(frame) = rx.recv().await {
        if core.closing.load(Ordering::SeqCst) {
            break;
        }
        match frame {
            RoutedServerFrame::Notification { method, params } => {
                handle_server_notification(&core, &method, &params).await;
            }
            RoutedServerFrame::Request {
                rpc_id,
                method,
                params,
            } => {
                handle_server_request(&core, rpc_id, &method, &params).await;
            }
            RoutedServerFrame::ServerClosed { reason } => {
                core.alive.store(false, Ordering::SeqCst);
                core.fail_pending_revert(&reason);
                core.finish_active_turn(
                    None,
                    TurnOutcome::Failed {
                        error: reason.clone(),
                        interrupted: false,
                    },
                )
                .await;
                core.withdraw_pending_interactions(None).await;
                core.hub.end_session(Some(reason));
                break;
            }
        }
    }
}

fn extract_frame_turn_id(params: &Value) -> Option<&str> {
    for ptr in ["/turn/id", "/turnId", "/turn_id", "/item/turnId", "/item/turn_id"] {
        if let Some(s) = params
            .pointer(ptr)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

async fn handle_server_notification(core: &Arc<CodexWarmCore>, method: &str, params: &Value) {
    let frame_tid = extract_frame_thread_id(params, &core.primary_thread_id);
    let frame_codex_turn_id = extract_frame_turn_id(params);
    let is_child = frame_tid != core.primary_thread_id;

    // 丢弃已退休主轮次迟到的 turn/*、item/*、error 等通知，避免在 codex_turn_id == None 窗口误收口或污染新轮次；
    // 豁免 thread/reverted（可能携带历史锚点 turnId）与 thread/compacted（由独立去重表防重复，不因退休 turnId 吞掉）
    if !is_child && !matches!(method, "thread/reverted" | "thread/compacted") {
        if let Some(ctid) = frame_codex_turn_id {
            if core.is_codex_turn_retired(ctid) {
                return;
            }
        }
    }

    let primary_turn_id = core.current_turn_id();

    let subagent_id: Option<String> = if is_child {
        core.lease.register_thread(frame_tid);
        let parent_tid = extract_frame_parent_thread_id(params);
        let title = params
            .pointer("/thread/title")
            .or_else(|| params.pointer("/thread/nickname"))
            .and_then(Value::as_str);
        let pre_evs = {
            let mut tracker = core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.ensure_child_thread(frame_tid, parent_tid, &primary_turn_id, title)
        };
        for ev in pre_evs {
            core.hub.emit(ev);
        }
        Some(frame_tid.to_string())
    } else {
        None
    };

    match method {
        "thread/started" => {
            // 子线程已通过上方 ensure_child_thread 发出 SubagentStarted；主线程保持原绑定不变
        }
        "turn/started" => {
            if let Some(ctid) = params
                .pointer("/turn/id")
                .or_else(|| params.get("turnId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if is_child {
                    core.subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .set_child_active_turn(frame_tid, Some(ctid.to_string()));
                } else {
                    core.lease.register_turn(ctid);
                    if let Some(cur) = core
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        cur.codex_turn_id = Some(ctid.to_string());
                    }
                    crate::native_ops::handle_turn_started_checkpoint(core, ctid, &primary_turn_id);
                }
            }
        }
        "turn/diff/updated" => {
            if !is_child {
                crate::native_ops::handle_turn_diff_updated(core, params, &primary_turn_id);
            }
        }
        "thread/compacted" => {
            if !is_child {
                crate::native_ops::handle_thread_compacted(core, params, frame_codex_turn_id).await;
            }
        }
        "thread/reverted" => {
            if !is_child {
                crate::native_ops::handle_thread_reverted(core, params);
            }
        }
        "item/agentMessage/delta" => {
            if let Some(d) = params.get("delta").and_then(Value::as_str) {
                if !d.is_empty() {
                    if !is_child {
                        if let Some(cur) = core
                            .active_turn
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_mut()
                        {
                            cur.streamed_agent_text = true;
                        }
                    }
                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: primary_turn_id,
                        subagent_id,
                        delta: d.to_string(),
                    }));
                }
            }
        }
        "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
            if let Some(d) = params.get("delta").and_then(Value::as_str) {
                if !d.is_empty() {
                    core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                        turn_id: primary_turn_id,
                        subagent_id,
                        delta: d.to_string(),
                    }));
                }
            }
        }
        "item/started" | "item/updated" => {
            let Some(item) = params.get("item") else {
                return;
            };
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("tool");
            if kind == "collabAgentToolCall" {
                let phase = if method == "item/started" {
                    CollabPhase::Started
                } else {
                    CollabPhase::Updated
                };
                let (new_threads, evs) = {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.handle_collab_tool_item(phase, item, Some(frame_tid), &primary_turn_id)
                };
                for child_tid in new_threads {
                    core.lease.register_thread(&child_tid);
                }
                for ev in evs {
                    core.hub.emit(ev);
                }
                return;
            }
            if method == "item/updated" {
                return;
            }

            let cid = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("item")
                .to_string();
            let spec_opt = if kind == "contextCompaction" {
                if !is_child {
                    let is_manual_compact = core
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .is_some_and(|cur| cur.is_compact_turn);
                    if !is_manual_compact {
                        core.hub
                            .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                                phase: CompactionPhase::Started,
                                summary: None,
                                error: None,
                                pre_tokens: None,
                                post_tokens: None,
                            }));
                    }
                }
                Some("context_compaction:正在压缩 Codex 会话上下文...".to_string())
            } else if is_codex_file_change_kind(kind) {
                Some(
                    extract_codex_file_change_spec(item)
                        .unwrap_or_else(|| "file_change".to_string()),
                )
            } else if kind != "agentMessage" && kind != "reasoning" && kind != "userMessage" {
                Some(extract_codex_item_spec(kind, item))
            } else {
                None
            };

            if let Some(spec_json) = spec_opt {
                if let Some(ref child_sid) = subagent_id {
                    let upd = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .record_tool_started(child_sid, &primary_turn_id, &spec_json);
                    if let Some(ev) = upd {
                        core.hub.emit(ev);
                    }
                }
                core.hub.emit(AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: primary_turn_id,
                    subagent_id,
                    call_id: cid,
                    spec_json,
                }));
            }
        }
        "item/completed" => {
            let Some(item) = params.get("item") else {
                return;
            };
            let kind = item.get("type").and_then(Value::as_str).unwrap_or("tool");
            if kind == "collabAgentToolCall" {
                let (new_threads, evs) = {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.handle_collab_tool_item(
                        CollabPhase::Completed,
                        item,
                        Some(frame_tid),
                        &primary_turn_id,
                    )
                };
                for child_tid in new_threads {
                    core.lease.register_thread(&child_tid);
                }
                for ev in evs {
                    core.hub.emit(ev);
                }
                return;
            }

            let cid = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("item")
                .to_string();
            if kind == "contextCompaction" {
                core.hub.emit(AgentEvent::ToolFinished(ToolFinishedEvent {
                    turn_id: primary_turn_id.clone(),
                    subagent_id,
                    call_id: cid,
                    is_error: false,
                    output: "已完成上下文压缩".into(),
                }));
                let need_summary = {
                    let mut guard = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                    match guard.as_mut() {
                        Some(cur) if !cur.streamed_agent_text => {
                            cur.streamed_agent_text = true;
                            true
                        }
                        _ => false,
                    }
                };
                if need_summary {
                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: primary_turn_id,
                        subagent_id: None,
                        delta: "Codex 会话上下文已压缩完成。\n".into(),
                    }));
                }
            } else if kind == "exitedReviewMode" {
                if let Some(review_txt) = item
                    .get("review")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    let should_emit = {
                        let mut guard =
                            core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                        match guard.as_mut() {
                            Some(cur) if !cur.streamed_agent_text => {
                                cur.streamed_agent_text = true;
                                true
                            }
                            _ => false,
                        }
                    };
                    if should_emit {
                        core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                            turn_id: primary_turn_id,
                            subagent_id,
                            delta: review_txt.to_string(),
                        }));
                    }
                }
            } else if is_codex_file_change_kind(kind) {
                let status_s = item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                let is_err = status_s == "failed" || status_s == "declined";
                let output = extract_codex_file_change_output(item)
                    .unwrap_or_else(|| status_s.to_string());
                core.hub.emit(AgentEvent::ToolFinished(ToolFinishedEvent {
                    turn_id: primary_turn_id,
                    subagent_id,
                    call_id: cid,
                    is_error: is_err,
                    output,
                }));
            } else if kind != "agentMessage" && kind != "reasoning" && kind != "userMessage" {
                let status_s = item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("completed");
                let has_err_field = item.get("error").is_some_and(|v| !v.is_null());
                let is_err = status_s == "failed" || status_s == "declined" || has_err_field;
                let output = extract_codex_item_output(kind, item, status_s);
                core.hub.emit(AgentEvent::ToolFinished(ToolFinishedEvent {
                    turn_id: primary_turn_id,
                    subagent_id,
                    call_id: cid,
                    is_error: is_err,
                    output,
                }));
            }
        }
        "thread/tokenUsage/updated" => {
            let in_t = params
                .pointer("/tokenUsage/last/inputTokens")
                .or_else(|| params.pointer("/tokenUsage/total/inputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let out_t = params
                .pointer("/tokenUsage/last/outputTokens")
                .or_else(|| params.pointer("/tokenUsage/total/outputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cached = params
                .pointer("/tokenUsage/last/cachedInputTokens")
                .or_else(|| params.pointer("/tokenUsage/total/cachedInputTokens"))
                .and_then(Value::as_u64)
                .unwrap_or(0);

            if is_child {
                if let Some(ev) = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record_usage(frame_tid, &primary_turn_id, in_t, out_t)
                {
                    core.hub.emit(ev);
                }
            } else {
                core.hub.emit(AgentEvent::Usage(TokenUsage {
                    input_tokens: in_t,
                    output_tokens: out_t,
                    cache_read_tokens: cached,
                }));
                let ctx_window = params
                    .pointer("/tokenUsage/modelContextWindow")
                    .or_else(|| params.pointer("/tokenUsage/contextWindow"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if ctx_window > 0 {
                    let used = params
                        .pointer("/tokenUsage/total/totalTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or_else(|| in_t.saturating_add(out_t));
                    core.hub.emit(AgentEvent::ContextUsage(ContextUsageSnapshot {
                        used_tokens: used,
                        context_window: ctx_window,
                        auto_compact_window: None,
                        cache_read_tokens: cached,
                        cache_write_tokens: 0,
                        breakdown_json: None,
                    }));
                }
            }
        }
        "turn/completed" => {
            let status_s = params
                .pointer("/turn/status")
                .and_then(Value::as_str)
                .unwrap_or("completed");
            let completed_codex_tid = params
                .pointer("/turn/id")
                .or_else(|| params.get("turnId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let err_txt = params
                .pointer("/turn/error/message")
                .or_else(|| params.pointer("/turn/error/codexErrorInfo"))
                .and_then(Value::as_str)
                .map(ToString::to_string);

            if is_child {
                if let Some(ev) = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .handle_child_turn_completed(frame_tid, status_s, err_txt, &primary_turn_id)
                {
                    core.hub.emit(ev);
                }
                return;
            }

            // 防止陈旧/已强杀轮次迟到的 turn/completed 误收口后续新轮次（含 codex_turn_id 尚未回填的窗口）
            let matched_local_tid = {
                let mut guard = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let Some(cur) = guard.as_mut() else {
                    if let Some(ev_ctid) = completed_codex_tid {
                        core.retire_codex_turn_id(ev_ctid);
                    }
                    return;
                };
                if let Some(ev_ctid) = completed_codex_tid {
                    if core.is_codex_turn_retired(ev_ctid) {
                        return;
                    }
                    if let Some(active_ctid) = cur.codex_turn_id.as_deref() {
                        if active_ctid != ev_ctid {
                            return;
                        }
                    } else {
                        cur.codex_turn_id = Some(ev_ctid.to_string());
                    }
                }
                cur.turn_id.clone()
            };
            // 若 turn/completed 先于 turn/start 响应到达，cur.codex_turn_id 仍为 None，必须同时把 ev_ctid 记为已退休
            if let Some(ev_ctid) = completed_codex_tid {
                core.lease.unregister_turn(ev_ctid);
                core.retire_codex_turn_id(ev_ctid);
            }

            let outcome = match status_s {
                "completed" => TurnOutcome::Completed {
                    summary: None,
                    interrupted: false,
                },
                "interrupted" | "cancelled" | "canceled" => TurnOutcome::Completed {
                    summary: None,
                    interrupted: true,
                },
                _ => {
                    let fallback = core
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .and_then(|t| t.last_error.clone());
                    let msg = err_txt
                        .or(fallback)
                        .unwrap_or_else(|| format!("Codex 回合未正常完成（status={status_s}）"));
                    TurnOutcome::Failed {
                        error: msg,
                        interrupted: false,
                    }
                }
            };
            core.finish_active_turn(Some(&matched_local_tid), outcome)
                .await;
        }
        "error" => {
            let err_txt = params
                .pointer("/error/message")
                .or_else(|| params.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("Codex 报告运行错误");
            if !is_child {
                if let Some(cur) = core
                    .active_turn
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                {
                    cur.last_error = Some(err_txt.to_string());
                }
            }
            core.hub.emit(AgentEvent::Warning(err_txt.to_string()));
        }
        _ => {}
    }
}

async fn handle_server_request(
    core: &Arc<CodexWarmCore>,
    rpc_id: Value,
    method: &str,
    params: &Value,
) {
    let frame_tid = extract_frame_thread_id(params, &core.primary_thread_id);
    let primary_turn_id = core.current_turn_id();

    let subagent_id: Option<String> = if frame_tid != core.primary_thread_id {
        core.lease.register_thread(frame_tid);
        let parent_tid = extract_frame_parent_thread_id(params);
        let pre_evs = {
            let mut tracker = core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.ensure_child_thread(frame_tid, parent_tid, &primary_turn_id, None)
        };
        for ev in pre_evs {
            core.hub.emit(ev);
        }
        Some(frame_tid.to_string())
    } else {
        None
    };

    // 1. 双向实时权限审批桥接（彻底清除机械 decline！）
    if is_codex_approval_request_method(method) {
        if let Some(deny_reason) =
            check_codex_tool_policy_hard_deny(method, params, &core.tool_policy)
        {
            let core_clone = Arc::clone(core);
            tokio::spawn(async move {
                let _ = core_clone
                    .lease
                    .server()
                    .send_rpc_result(
                        rpc_id,
                        json!({
                            "decision": "decline",
                            "reason": deny_reason,
                        }),
                    )
                    .await;
            });
            return;
        }

        let req_id = format!(
            "codex-perm-{}",
            core.next_perm_seq.fetch_add(1, Ordering::SeqCst)
        );
        let ev = build_codex_permission_request_event(
            req_id.clone(),
            primary_turn_id.clone(),
            subagent_id.clone(),
            method,
            params,
        );

        let (tx, rx) = oneshot::channel::<PermissionReply>();
        {
            let mut map = core.pending_permissions.lock().await;
            map.insert(
                req_id,
                PendingPermissionEntry {
                    turn_id: primary_turn_id.clone(),
                    tx,
                },
            );
            core.pending_permission_count
                .fetch_add(1, Ordering::SeqCst);
        }

        if let Some(ref child_sid) = subagent_id {
            if let Some(wait_ev) = core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .mark_waiting(child_sid, &primary_turn_id)
            {
                core.hub.emit(wait_ev);
            }
        }
        core.hub.emit(AgentEvent::PermissionRequested(ev));

        let core_clone = Arc::clone(core);
        let child_for_resume = subagent_id;
        let tid_for_resume = primary_turn_id;
        tokio::spawn(async move {
            let result_payload = match rx.await {
                Ok(reply) => build_codex_approval_response(&reply),
                Err(_) => json!({ "decision": "cancel" }),
            };
            if let Some(child_sid) = child_for_resume {
                if let Some(run_ev) = core_clone
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mark_running(&child_sid, &tid_for_resume)
                {
                    core_clone.hub.emit(run_ev);
                }
            }
            let _ = core_clone
                .lease
                .server()
                .send_rpc_result(rpc_id, result_payload)
                .await;
        });
        return;
    }

    // 2. 双向实时用户输入 / MCP Elicitation 桥接
    if is_codex_user_input_request_method(method) {
        let req_id = format!(
            "codex-input-{}",
            core.next_input_seq.fetch_add(1, Ordering::SeqCst)
        );
        let (tx, rx) = oneshot::channel::<String>();
        {
            let mut map = core.pending_user_inputs.lock().await;
            map.insert(
                req_id.clone(),
                PendingUserInputEntry {
                    turn_id: primary_turn_id.clone(),
                    tx,
                },
            );
            core.pending_permission_count
                .fetch_add(1, Ordering::SeqCst);
        }

        if let Some(ref child_sid) = subagent_id {
            if let Some(wait_ev) = core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .mark_waiting(child_sid, &primary_turn_id)
            {
                core.hub.emit(wait_ev);
            }
        }

        core.hub
            .emit(AgentEvent::UserInputRequested(UserInputRequestEvent {
                request_id: req_id,
                turn_id: primary_turn_id.clone(),
                subagent_id: subagent_id.clone(),
                payload_json: params.to_string(),
            }));

        let core_clone = Arc::clone(core);
        let method_owned = method.to_string();
        tokio::spawn(async move {
            let result_payload = match rx.await {
                Ok(answers_json) => build_codex_user_input_response(&method_owned, &answers_json),
                Err(_) => build_codex_user_input_cancel_response(&method_owned),
            };
            if let Some(child_sid) = subagent_id {
                if let Some(run_ev) = core_clone
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mark_running(&child_sid, &primary_turn_id)
                {
                    core_clone.hub.emit(run_ev);
                }
            }
            let _ = core_clone
                .lease
                .server()
                .send_rpc_result(rpc_id, result_payload)
                .await;
        });
        return;
    }

    // 3. 未知服务端请求立即返回 -32601，防止阻塞共享进程
    let core_clone = Arc::clone(core);
    let method_owned = method.to_string();
    tokio::spawn(async move {
        let _ = core_clone
            .lease
            .server()
            .send_rpc_error(
                rpc_id,
                -32601,
                &format!("Unsupported Codex server request method: {method_owned}"),
            )
            .await;
    });
}

/// Codex v3 长驻热会话（基于 `SharedAppServer` 复用池）。
pub struct CodexWarmSession {
    core: Arc<CodexWarmCore>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
}

impl CodexWarmSession {
    #[cfg(all(test, unix))]
    pub(crate) fn core_for_test(&self) -> Arc<CodexWarmCore> {
        Arc::clone(&self.core)
    }

    pub async fn open(spec: SessionOpenSpec, binary: String) -> Result<Self, String> {
        Self::open_with_pool(spec, binary, global_shared_server_pool()).await
    }

    pub async fn open_with_pool(
        spec: SessionOpenSpec,
        binary: String,
        pool: Arc<SharedAppServerPool>,
    ) -> Result<Self, String> {
        let (lease, frame_rx) = pool.acquire(&binary, &spec).await?;

        let (thread_method, thread_params) = build_codex_thread_request(&spec);
        let thread_resp = match lease
            .server()
            .send_rpc_request(thread_method, thread_params, Duration::from_secs(20))
            .await
        {
            Ok(v) => v,
            Err(err) => {
                lease.release().await;
                return Err(format!("Codex `{thread_method}` 失败: {err}"));
            }
        };

        let Some(thread_id) = thread_resp
            .pointer("/thread/id")
            .or_else(|| thread_resp.get("threadId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
        else {
            lease.release().await;
            return Err("Codex thread 响应未包含有效 thread.id".into());
        };

        lease.register_thread(&thread_id);
        let (hub, event_rx) = EventHub::new();
        if lease.skills_extra_roots_degraded() {
            hub.emit(AgentEvent::CapabilityDegraded(
                "codex_skills_extra_roots_unsupported".into(),
            ));
        }
        hub.emit(AgentEvent::SessionBound(thread_id.clone()));

        let handoff_inject = load_codex_handoff_inject_file(&spec.stage_dir);
        let initial_model = (!spec.model.trim().is_empty() && spec.model.trim() != "default")
            .then(|| spec.model.trim().to_string());
        let initial_effort = spec
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
            .map(ToString::to_string);
        let initial_perm_mode = spec
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let initial_service_tier = extract_service_tier_override(&spec.extra_options).flatten();
        let refresh_cwd = spec.cwd.clone();
        let refresh_env: Vec<EnvPair> = spec.env.clone();

        let core = Arc::new(CodexWarmCore {
            cwd: spec.cwd,
            tool_policy: spec.tool_policy,
            primary_thread_id: thread_id.clone(),
            lease,
            hub,
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            finishing_turn: AtomicBool::new(false),
            rewinding: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            next_turn_seq: AtomicU64::new(1),
            next_perm_seq: AtomicU64::new(1),
            next_input_seq: AtomicU64::new(1),
            options: Mutex::new(SessionOptionsState {
                model: initial_model,
                reasoning_effort: initial_effort,
                service_tier: initial_service_tier,
                permission_mode: initial_perm_mode,
                interaction_mode: spec.interaction_mode,
            }),
            handoff_inject: Mutex::new(handoff_inject),
            active_turn: std::sync::Mutex::new(None),
            retired_codex_turn_ids: std::sync::Mutex::new(RetiredTurnIds::new()),
            emitted_compaction_turn_ids: std::sync::Mutex::new(RetiredTurnIds::new()),
            latest_turn_diff: std::sync::Mutex::new(None),
            recorded_checkpoints: std::sync::Mutex::new(HashSet::new()),
            pending_revert: std::sync::Mutex::new(None),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(CodexSubagentTracker::new(thread_id)),
            close_gate: Mutex::new(()),
        });

        tokio::spawn(run_session_frame_loop(Arc::clone(&core), frame_rx));

        // 会话初始化后异步读取最新技能/MCP Prompts 并合并本地 `.codex/prompts`，发射 CommandsUpdated。
        let cmd_core = Arc::clone(&core);
        tokio::spawn(async move {
            let skills_params = if !refresh_cwd.trim().is_empty() {
                json!({ "cwds": [refresh_cwd] })
            } else {
                json!({})
            };
            let skills = cmd_core
                .lease
                .server()
                .send_rpc_request("skills/list", skills_params, Duration::from_secs(2))
                .await
                .map(|val| parse_codex_skills_list(&val))
                .unwrap_or_default();
            if cmd_core.closing.load(Ordering::SeqCst) {
                return;
            }
            let primary = merge_codex_slash_commands(default_codex_slash_commands(), skills);
            let local_prompts = scan_codex_local_prompts(Some(&refresh_cwd), &refresh_env);
            let merged = merge_codex_slash_commands(primary, local_prompts);
            if !merged.is_empty() {
                cmd_core.hub.emit(AgentEvent::CommandsUpdated(merged));
            }
        });

        Ok(Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        })
    }

    async fn start_turn_internal(
        &self,
        turn: TurnRequest,
        compact_done_tx: Option<oneshot::Sender<Result<(), String>>>,
        force_compact: bool,
    ) -> Result<String, String> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Err("Codex 热会话已关闭".into());
        }

        let slash_action = if force_compact {
            CodexSlashAction::Compact
        } else {
            parse_codex_slash_action(&turn.prompt, !turn.attachments.is_empty())
        };
        let is_compact_turn = matches!(slash_action, CodexSlashAction::Compact);

        let local_turn_id = format!(
            "codex-turn-{}",
            self.core.next_turn_seq.fetch_add(1, Ordering::SeqCst)
        );
        {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
                return Err("Codex 热会话已关闭".into());
            }
            if active.is_some() || self.core.finishing_turn.load(Ordering::SeqCst) {
                return Err("Codex 当前仍有进行中的轮次，请等待完成或先中断".into());
            }
            if self.core.rewinding.load(Ordering::SeqCst) {
                return Err("Codex 当前正在执行回退操作，请等待完成后再发起新轮次".into());
            }
            *active = Some(ActiveTurnState::new(
                local_turn_id.clone(),
                compact_done_tx,
                is_compact_turn,
            ));
            self.core.busy.store(true, Ordering::SeqCst);
        }
        self.core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .reset_for_new_turn();
        self.core
            .hub
            .emit(AgentEvent::TurnStarted(local_turn_id.clone()));

        let rpc_res = match slash_action {
            CodexSlashAction::Compact => {
                self.core
                    .hub
                    .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                        phase: CompactionPhase::Started,
                        summary: None,
                        error: None,
                        pre_tokens: None,
                        post_tokens: None,
                    }));
                self.core
                    .lease
                    .server()
                    .send_rpc_request(
                        "thread/compact/start",
                        json!({ "threadId": self.core.primary_thread_id }),
                        Duration::from_secs(20),
                    )
                    .await
            }
            CodexSlashAction::Review { instructions } => {
                let target = match instructions {
                    Some(inst) => json!({
                        "type": "custom",
                        "instructions": inst
                    }),
                    None => json!({ "type": "uncommittedChanges" }),
                };
                self.core
                    .lease
                    .server()
                    .send_rpc_request(
                        "review/start",
                        json!({
                            "threadId": self.core.primary_thread_id,
                            "target": target,
                            "delivery": "inline"
                        }),
                        Duration::from_secs(20),
                    )
                    .await
            }
            CodexSlashAction::NormalTurn => {
                // 首次普通轮次按需尝试跨运行时交接 `thread/inject_items`，不支持时降级到 fallback_prompt
                let handoff_opt = self.core.handoff_inject.lock().await.take();
                let base_prompt = if let Some(hf) = handoff_opt {
                    let inject_res = self
                        .core
                        .lease
                        .server()
                        .send_rpc_request(
                            "thread/inject_items",
                            json!({
                                "threadId": self.core.primary_thread_id,
                                "items": hf.items,
                            }),
                            Duration::from_secs(15),
                        )
                        .await;
                    if inject_res.is_err() {
                        self.core.hub.emit(AgentEvent::CapabilityDegraded(
                            "codex_thread_inject_items_unsupported".into(),
                        ));
                        if hf.fallback_prompt.is_empty() {
                            turn.prompt.clone()
                        } else {
                            hf.fallback_prompt
                        }
                    } else if hf.user_prompt.is_empty() {
                        turn.prompt.clone()
                    } else {
                        hf.user_prompt
                    }
                } else {
                    turn.prompt.clone()
                };

                let composed_prompt = match turn
                    .system_note
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    Some(note) => format!("[System Note]\n{note}\n\n{base_prompt}"),
                    None => base_prompt,
                };
                let rewritten = rewrite_codex_skill_tokens(&composed_prompt);
                let input_items = build_codex_user_inputs(&rewritten, &turn.attachments);

                let (
                    eff_model,
                    eff_effort,
                    eff_service_tier,
                    eff_perm_mode,
                    eff_interaction_mode,
                ) = {
                    let opts = self.core.options.lock().await;
                    let tier = extract_service_tier_override(&turn.extra_options_override)
                        .unwrap_or_else(|| opts.service_tier.clone());
                    (
                        turn.model_override
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .or_else(|| opts.model.clone()),
                        turn.reasoning_effort_override
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .or_else(|| opts.reasoning_effort.clone()),
                        tier,
                        turn.permission_mode_override
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .or_else(|| opts.permission_mode.clone()),
                        turn.interaction_mode_override
                            .unwrap_or(opts.interaction_mode),
                    )
                };

                let turn_params = build_codex_turn_params(
                    &self.core.primary_thread_id,
                    &self.core.cwd,
                    input_items,
                    eff_model.as_deref(),
                    eff_effort.as_deref(),
                    eff_service_tier.as_deref(),
                    eff_perm_mode.as_deref(),
                    eff_interaction_mode,
                    &self.core.tool_policy,
                );
                self.core
                    .lease
                    .server()
                    .send_rpc_request("turn/start", turn_params, Duration::from_secs(20))
                    .await
            }
        };

        match rpc_res {
            Ok(resp) => {
                if let Some(ctid) = resp
                    .pointer("/turn/id")
                    .or_else(|| resp.get("turnId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let should_record_cp = {
                        let mut active = self
                            .core
                            .active_turn
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        if let Some(cur) = active.as_mut() {
                            if cur.turn_id == local_turn_id {
                                if !self.core.is_codex_turn_retired(ctid) {
                                    cur.codex_turn_id = Some(ctid.to_string());
                                    self.core.lease.register_turn(ctid);
                                    !cur.is_compact_turn
                                } else {
                                    false
                                }
                            } else {
                                self.core.retire_codex_turn_id(ctid);
                                false
                            }
                        } else {
                            self.core.retire_codex_turn_id(ctid);
                            false
                        }
                    };
                    if should_record_cp {
                        crate::native_ops::handle_turn_started_checkpoint(
                            &self.core,
                            ctid,
                            &local_turn_id,
                        );
                    }
                }
                Ok(local_turn_id)
            }
            Err(err) => {
                let err_msg = err.message;
                self.core
                    .finish_active_turn(
                        Some(&local_turn_id),
                        TurnOutcome::Failed {
                            error: err_msg.clone(),
                            interrupted: false,
                        },
                    )
                    .await;
                Err(err_msg)
            }
        }
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for CodexWarmSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
        let rx_opt = self.event_rx.lock().await.take();
        let Some(rx) = rx_opt else {
            out.accept();
            let _ = out.end();
            return Ok(());
        };
        pump_event_receiver_to_typed_sender(rx, out).await;
        Ok(())
    }

    async fn start_turn(&self, turn: TurnRequest) -> zpf_sdk::Result<WitResult<String, String>> {
        match self.start_turn_internal(turn, None, false).await {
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
        let codex_turn_id = {
            let guard = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(cur) if turn_id.is_empty() || cur.turn_id == turn_id => {
                    cur.codex_turn_id.clone()
                }
                _ => return Ok(WitResult::Err("Codex 当前无匹配活跃轮次，无法实时插入".into())),
            }
        };
        let Some(expected_turn_id) = codex_turn_id else {
            return Ok(WitResult::Err(
                "Codex 当前回合尚未就绪，暂无法实时插入".into(),
            ));
        };

        let rewritten = rewrite_codex_skill_tokens(&message);
        let input_items = build_codex_user_inputs(&rewritten, &attachments);
        match self
            .core
            .lease
            .server()
            .send_rpc_request(
                "turn/steer",
                json!({
                    "threadId": self.core.primary_thread_id,
                    "expectedTurnId": expected_turn_id,
                    "input": input_items,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => Ok(WitResult::Ok(())),
            Err(err) => Ok(WitResult::Err(err.message)),
        }
    }

    async fn interrupt_turn(
        &self,
        turn_id: String,
        force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let (matched_local_id, codex_tid) = {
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
                        (cur.turn_id.clone(), cur.codex_turn_id.clone())
                    }
                    // 陈旧或不匹配的 turn_id 严格忽略，避免误杀新轮次或空闲热会话
                    _ => return Ok(WitResult::Ok(())),
                }
            } else if let Some(cur) = active.as_mut() {
                cur.interrupted = true;
                if force {
                    cur.force_killed = true;
                }
                (cur.turn_id.clone(), cur.codex_turn_id.clone())
            } else {
                return Ok(WitResult::Ok(()));
            }
        };

        self.core
            .withdraw_pending_interactions(Some(&matched_local_id))
            .await;

        let mut params = json!({ "threadId": self.core.primary_thread_id });
        if let Some(ctid) = codex_tid {
            params["turnId"] = json!(ctid);
        }

        if force {
            let _ = self
                .core
                .lease
                .server()
                .send_rpc_request("turn/interrupt", params, Duration::from_millis(300))
                .await;
            self.core
                .finish_active_turn(
                    Some(&matched_local_id),
                    TurnOutcome::Completed {
                        summary: None,
                        interrupted: true,
                    },
                )
                .await;
            // 仅当本会话独占共享进程时强杀进程树，避免伤害同池其他并发会话
            if self.core.lease.force_kill_if_sole_lease().await {
                self.core.alive.store(false, Ordering::SeqCst);
                self.core
                    .hub
                    .end_session(Some("force_interrupted".into()));
            }
            return Ok(WitResult::Ok(()));
        }

        // 第一段优雅中断：发送 turn/interrupt，保持热会话与共享进程存活
        let _ = self
            .core
            .lease
            .server()
            .send_rpc_request("turn/interrupt", params, Duration::from_secs(5))
            .await;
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
            Ok(WitResult::Err(format!(
                "未找到待回答的用户输入请求: {request_id}"
            )))
        }
    }

    async fn update_options(
        &self,
        patch: OptionPatch,
    ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Codex 热会话已关闭，无法更新选项".into()));
        }

        let mut opts = self.core.options.lock().await;
        if let Some(m) = patch
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "default")
        {
            opts.model = Some(m.to_string());
        }
        if let Some(eff) = patch.reasoning_effort.as_deref().map(str::trim) {
            if eff.is_empty() || eff.eq_ignore_ascii_case("default") {
                opts.reasoning_effort = None;
            } else {
                opts.reasoning_effort = Some(eff.to_string());
            }
        } else if patch.clear_reasoning_effort {
            opts.reasoning_effort = None;
        }
        if let Some(tier_override) = extract_service_tier_override(&patch.extra_options) {
            opts.service_tier = tier_override;
        }
        if let Some(pm) = patch
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            opts.permission_mode = Some(pm.to_string());
        }
        if let Some(im) = patch.interaction_mode {
            opts.interaction_mode = im;
        }
        // Codex 按每轮 turn/start 下发模型/思考/权限/Plan，零重启下轮生效
        Ok(WitResult::Ok(OptionUpdateOutcome::ApplyOnNextTurn))
    }

    async fn compact(
        &self,
        instructions: Option<String>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        if instructions
            .as_deref()
            .map(str::trim)
            .is_some_and(|s| !s.is_empty())
        {
            return Ok(WitResult::Err(
                "Codex 原生 thread/compact/start 不支持自定义压缩指令".into(),
            ));
        }
        let (tx, rx) = oneshot::channel();
        let req = TurnRequest {
            prompt: "/compact".into(),
            attachments: Vec::new(),
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };
        if let Err(err) = self.start_turn_internal(req, Some(tx), true).await {
            return Ok(WitResult::Err(err));
        }
        match rx.await {
            Ok(Ok(())) => Ok(WitResult::Ok(())),
            Ok(Err(err)) => Ok(WitResult::Err(err)),
            Err(_) => Ok(WitResult::Err("Codex 上下文压缩过程中连接中断".into())),
        }
    }

    async fn stop_subagent(&self, subagent_id: String) -> zpf_sdk::Result<WitResult<(), String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Codex 热会话已关闭".into()));
        }
        let (resolved_id, child_turn_id) = {
            let tracker = self
                .core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(rid) = tracker.resolve_active_subagent_id(&subagent_id) else {
                return Ok(WitResult::Err(format!("未找到活跃子代理: {subagent_id}")));
            };
            let ctid = tracker.active_turn_id_for_child(&rid);
            (rid, ctid)
        };

        let mut params = json!({ "threadId": resolved_id });
        if let Some(ctid) = child_turn_id {
            params["turnId"] = json!(ctid);
        }
        match self
            .core
            .lease
            .server()
            .send_rpc_request("turn/interrupt", params, Duration::from_secs(10))
            .await
        {
            Ok(_) => {
                let primary_tid = self.core.current_turn_id();
                let finish_ev = self
                    .core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mark_stopped(&resolved_id, &primary_tid);
                if let Some(ev) = finish_ev {
                    self.core.hub.emit(ev);
                }
                Ok(WitResult::Ok(()))
            }
            Err(err) => Ok(WitResult::Err(format!(
                "停止 Codex 子代理 `{resolved_id}` 失败: {}",
                err.message
            ))),
        }
    }

    async fn fork(&self, req: ForkRequest) -> zpf_sdk::Result<WitResult<ForkResult, String>> {
        match crate::native_ops::fork_session(&self.core, req).await {
            Ok(res) => Ok(WitResult::Ok(res)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn rewind(&self, req: RewindRequest) -> zpf_sdk::Result<WitResult<RewindResult, String>> {
        match crate::native_ops::rewind_session(&self.core, req).await {
            Ok(res) => Ok(WitResult::Ok(res)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn enqueue_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("Codex 当前不支持原生跟进队列".into()))
    }

    async fn configure_queue(
        &self,
        _steering_mode: Option<QueueDeliveryMode>,
        _followup_mode: Option<QueueDeliveryMode>,
        _clear: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("Codex 当前不支持原生队列策略配置".into()))
    }

    async fn set_auto_compaction(&self, _enabled: bool) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("Codex 当前不支持自动压缩开关".into()))
    }

    async fn ask_side_question(
        &self,
        _req: SideQuestionRequest,
    ) -> zpf_sdk::Result<WitResult<SideQuestionResult, String>> {
        Ok(WitResult::Err(
            "Codex 不支持独立原生支线问答 RPC，请通过编排层临时分叉（ephemeral-fork）执行".into(),
        ))
    }

    async fn get_session_diff(&self) -> zpf_sdk::Result<WitResult<Option<TurnDiffEvent>, String>> {
        match crate::native_ops::get_session_diff(&self.core) {
            Ok(diff) => Ok(WitResult::Ok(diff)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
        let alive = self.core.alive.load(Ordering::SeqCst)
            && !self.core.closing.load(Ordering::SeqCst)
            && self.core.lease.probe_alive().await;
        if !alive {
            self.core.alive.store(false, Ordering::SeqCst);
        }
        let busy = self.core.busy.load(Ordering::SeqCst);
        let pending_permission_count = self.core.pending_permission_count.load(Ordering::SeqCst);
        let has_parked = self
            .core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_parked_subagents();
        let has_descendants = if alive && !busy && self.core.lease.lease_count() <= 1 {
            match self.core.lease.child_pid() {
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
        self.core.shutdown_session(Some("closed".into())).await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.core.shutdown_session(Some("released".into())).await;
    }
}

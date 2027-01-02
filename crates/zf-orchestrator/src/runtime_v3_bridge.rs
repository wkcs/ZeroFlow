//! 运行时 v3 会话执行桥接辅助模块：
//! 收口热会话池复用、轻量单轮短命调用、并发中断与事件流消费，避免 `orchestrator.rs` 膨胀。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use tokio::sync::watch;
use zf_contracts::zeroflow_runtime::adapter::{AdapterClient, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, CompactionPhase, CompactionStatusEvent, ContextUsageSnapshot,
    FileDiffEntry, PermissionReply, PermissionReplyDecision, SessionOpenSpec, TurnDiffEvent,
    TurnRequest,
};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::orchestrator::{parse_tool_spec, RecordedToolCall, RecordedWorkEntry};
use crate::session_pool::{
    compute_stage_fingerprint, AppliedSessionOptions, PoolEventSubscription, PooledSessionHandle,
    SessionOpenAttachments, SessionPoolKey, WarmSessionPool,
};
use crate::watchdog::drain_events_with_watchdog_cancelable;

/// 复用普通对话与工作流节点共用的 v3 主回合事件累加器（收敛流式文本、思考、工具、用量与终态）。
pub(crate) struct TurnStreamAccumulator {
    pub reply: String,
    pub final_summary: Option<String>,
    pub thinking_buf: String,
    pub thinking_started_at: Option<Instant>,
    pub thinking_ended_at: Option<Instant>,
    pub active_work_thinking_started: Option<Instant>,
    pub recorded_tools: Vec<RecordedToolCall>,
    pub recorded_work: Vec<RecordedWorkEntry>,
    pub recorded_events: Vec<(String, String)>,
    pub tool_start_times: HashMap<String, Instant>,
    pub vendor_session_id: Option<String>,
    pub saw_completed: bool,
    pub runtime_failure: Option<String>,
    pub turn_interrupted: bool,
    pub session_ended: bool,
    pub input_tokens: u64,
    pub last_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    /// 本轮观测到的最新原生上下文占用快照。
    pub latest_context_usage: Option<ContextUsageSnapshot>,
    /// 本轮捕获到的原生检查点列表（按 checkpoint_id 去重更新）。
    pub checkpoints: Vec<CheckpointRef>,
    /// 本轮捕获到的原生轮次/会话 Diff 事件列表。
    pub turn_diffs: Vec<TurnDiffEvent>,
    record_events: bool,
}

/// 将 `CompactionPhase` 规范映射为前后端统一的 kebab/snake 枚举串。
pub(crate) fn compaction_phase_str(phase: CompactionPhase) -> &'static str {
    match phase {
        CompactionPhase::Started => "started",
        CompactionPhase::Delta => "delta",
        CompactionPhase::Completed => "completed",
        CompactionPhase::Failed => "failed",
    }
}

/// 将 `ContextUsageSnapshot` 序列化为带 UTC 时间戳的流式 JSON 载荷。
pub(crate) fn serialize_context_usage_delta(snap: &ContextUsageSnapshot, updated_at: &str) -> String {
    serde_json::json!({
        "used_tokens": snap.used_tokens,
        "context_window": snap.context_window,
        "auto_compact_window": snap.auto_compact_window,
        "cache_read_tokens": snap.cache_read_tokens,
        "cache_write_tokens": snap.cache_write_tokens,
        "breakdown_json": snap.breakdown_json,
        "updated_at": updated_at,
    })
    .to_string()
}

/// 将 `FileDiffEntry` 列表序列化为标准化 JSON 数组（同时用于流式 delta 与 `turn_diffs.files_json`）。
pub(crate) fn serialize_file_diff_entries_value(files: &[FileDiffEntry]) -> serde_json::Value {
    serde_json::Value::Array(
        files
            .iter()
            .map(|f| {
                serde_json::json!({
                    "path": f.path,
                    "old_path": f.old_path,
                    "status": f.status,
                    "unified_diff": f.unified_diff,
                    "additions": f.additions,
                    "deletions": f.deletions,
                })
            })
            .collect(),
    )
}

/// 将 `TurnDiffEvent` 序列化为带 UTC 时间戳的流式 JSON 载荷。
pub(crate) fn serialize_turn_diff_delta(diff: &TurnDiffEvent, updated_at: &str) -> String {
    serde_json::json!({
        "turn_id": diff.turn_id,
        "unified_diff": diff.unified_diff,
        "files": serialize_file_diff_entries_value(&diff.files),
        "is_cumulative": diff.is_cumulative,
        "updated_at": updated_at,
    })
    .to_string()
}

/// 将 `CompactionStatusEvent` 序列化为带 UTC 时间戳的流式 JSON 载荷。
pub(crate) fn serialize_compaction_status_delta(
    st: &CompactionStatusEvent,
    updated_at: &str,
) -> String {
    serde_json::json!({
        "phase": compaction_phase_str(st.phase),
        "summary": st.summary,
        "error": st.error,
        "pre_tokens": st.pre_tokens,
        "post_tokens": st.post_tokens,
        "updated_at": updated_at,
    })
    .to_string()
}

impl TurnStreamAccumulator {
    pub fn new(initial_vendor_sid: Option<String>, record_events: bool) -> Self {
        Self {
            reply: String::new(),
            final_summary: None,
            thinking_buf: String::new(),
            thinking_started_at: None,
            thinking_ended_at: None,
            active_work_thinking_started: None,
            recorded_tools: Vec::new(),
            recorded_work: Vec::new(),
            recorded_events: Vec::new(),
            tool_start_times: HashMap::new(),
            vendor_session_id: initial_vendor_sid,
            saw_completed: false,
            runtime_failure: None,
            turn_interrupted: false,
            session_ended: false,
            input_tokens: 0,
            last_input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            latest_context_usage: None,
            checkpoints: Vec::new(),
            turn_diffs: Vec::new(),
            record_events,
        }
    }

    fn close_active_thinking_duration(&mut self) {
        if let Some(RecordedWorkEntry::Thinking { duration_s, .. }) = self.recorded_work.last_mut()
        {
            if duration_s.is_none() {
                if let Some(st) = self.active_work_thinking_started.take() {
                    *duration_s = Some(st.elapsed().as_secs_f64());
                }
            }
        }
    }

    pub fn push_system_note<F>(&mut self, msg: String, is_error: bool, event_role: &str, emit: &F)
    where
        F: Fn(&str, Option<String>, Option<String>, Option<String>, Option<bool>, String),
    {
        self.recorded_work.push(RecordedWorkEntry::System {
            id: format!("sys-{}", self.recorded_work.len() + 1),
            content: msg.clone(),
            is_error,
        });
        emit("system", None, None, None, Some(is_error), msg.clone());
        if self.record_events {
            self.recorded_events.push((event_role.to_string(), msg));
        }
    }

    /// 消费单条通用 v3 `AgentEvent`（仅处理主回合事件，子代理嵌套帧留由后续任务独立路由）。
    /// 若 `expected_turn_id` 非空，携有不同非空 `turn_id` 的跨回合陈旧事件会在修改状态前被丢弃。
    pub fn handle_common_event<F>(&mut self, expected_turn_id: &str, ev: &AgentEvent, emit: &F)
    where
        F: Fn(&str, Option<String>, Option<String>, Option<String>, Option<bool>, String),
    {
        if crate::watchdog::is_mismatched_turn_event(ev, expected_turn_id) {
            return;
        }
        match ev {
            AgentEvent::SessionBound(sid) => {
                self.vendor_session_id = Some(sid.clone());
            }
            AgentEvent::ThinkingDelta(chunk) if chunk.subagent_id.is_none() => {
                let t = &chunk.delta;
                if self.thinking_started_at.is_none() {
                    self.thinking_started_at = Some(Instant::now());
                }
                self.thinking_buf.push_str(t);
                if let Some(RecordedWorkEntry::Thinking { content, .. }) =
                    self.recorded_work.last_mut()
                {
                    content.push_str(t);
                } else {
                    self.active_work_thinking_started = Some(Instant::now());
                    self.recorded_work.push(RecordedWorkEntry::Thinking {
                        id: format!("th-{}", self.recorded_work.len() + 1),
                        content: t.clone(),
                        duration_s: None,
                    });
                }
                emit("thinking", None, None, None, None, t.clone());
                if self.record_events {
                    self.recorded_events.push(("thinking".into(), t.clone()));
                }
            }
            AgentEvent::TextDelta(chunk) if chunk.subagent_id.is_none() => {
                let t = &chunk.delta;
                if self.thinking_started_at.is_some() && self.thinking_ended_at.is_none() {
                    self.thinking_ended_at = Some(Instant::now());
                }
                self.close_active_thinking_duration();
                self.reply.push_str(t);
                if let Some(RecordedWorkEntry::Text { content, .. }) = self.recorded_work.last_mut()
                {
                    content.push_str(t);
                } else {
                    self.recorded_work.push(RecordedWorkEntry::Text {
                        id: format!("txt-{}", self.recorded_work.len() + 1),
                        content: t.clone(),
                    });
                }
                emit("assistant", None, None, None, None, t.clone());
                if self.record_events {
                    self.recorded_events.push(("assistant".into(), t.clone()));
                }
            }
            AgentEvent::ToolStarted(ev) if ev.subagent_id.is_none() => {
                let (cid, spec) = (&ev.call_id, &ev.spec_json);
                self.close_active_thinking_duration();
                let (kind, title, target_str, input_str) = parse_tool_spec(spec);
                self.tool_start_times.insert(cid.clone(), Instant::now());
                let tc = RecordedToolCall {
                    id: cid.clone(),
                    kind,
                    title: title.clone(),
                    target: target_str.clone(),
                    input: input_str.clone(),
                    status: "running".into(),
                    duration_ms: None,
                    output: None,
                };
                self.recorded_tools.push(tc.clone());
                self.recorded_work.push(RecordedWorkEntry::Tool { tool: tc });
                let display_target = target_str.unwrap_or_else(|| spec.clone());
                emit(
                    "tool_call",
                    Some(cid.clone()),
                    Some(title),
                    input_str,
                    None,
                    display_target,
                );
                if self.record_events {
                    self.recorded_events
                        .push(("tool_call".into(), format!("{cid}: {spec}")));
                }
            }
            AgentEvent::ToolFinished(ev) if ev.subagent_id.is_none() => {
                let (cid, is_err, out) = (&ev.call_id, ev.is_error, &ev.output);
                let dur_ms = self
                    .tool_start_times
                    .remove(cid.as_str())
                    .map(|t| t.elapsed().as_millis() as u64);
                let full_out = out.clone();
                let status = if is_err { "error" } else { "done" }.to_string();
                if let Some(tc) = self.recorded_tools.iter_mut().rev().find(|t| t.id == *cid) {
                    tc.status = status.clone();
                    tc.duration_ms = dur_ms;
                    if !full_out.trim().is_empty() {
                        tc.output = Some(full_out.clone());
                    }
                }
                if let Some(RecordedWorkEntry::Tool { tool: tc }) = self
                    .recorded_work
                    .iter_mut()
                    .rev()
                    .find(|w| matches!(w, RecordedWorkEntry::Tool { tool } if tool.id == *cid))
                {
                    tc.status = status;
                    tc.duration_ms = dur_ms;
                    if !full_out.trim().is_empty() {
                        tc.output = Some(full_out.clone());
                    }
                }
                emit(
                    "tool_result",
                    Some(cid.clone()),
                    None,
                    None,
                    Some(is_err),
                    full_out,
                );
                if self.record_events {
                    self.recorded_events
                        .push(("tool_result".into(), format!("{cid} (err={is_err}): {out}")));
                }
            }
            AgentEvent::SubagentStarted(ev) => {
                // 主对话仅记录轻量引用元数据，绝不把子代理内部思考/工具正文混入主通道
                let replace_id = ev
                    .replaces_provisional_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != ev.subagent_id);
                let canon_idx = self.recorded_work.iter().position(|w| {
                    matches!(
                        w,
                        RecordedWorkEntry::Subagent { subagent_id, .. } if subagent_id == &ev.subagent_id
                    )
                });
                let prov_idx = replace_id.and_then(|p| {
                    self.recorded_work.iter().position(|w| {
                        matches!(
                            w,
                            RecordedWorkEntry::Subagent { subagent_id, .. } if subagent_id == p
                        )
                    })
                });
                match (canon_idx, prov_idx) {
                    (Some(mut c_idx), Some(p_idx)) => {
                        // 临时与规范条目同时存在时原地去重合并，保留较大工具计数与已终态
                        let prov = self.recorded_work.remove(p_idx);
                        if p_idx < c_idx {
                            c_idx -= 1;
                        }
                        if let (
                            RecordedWorkEntry::Subagent {
                                title,
                                role_label,
                                model_id,
                                status,
                                tool_calls_count,
                                ..
                            },
                            RecordedWorkEntry::Subagent {
                                title: prov_title,
                                role_label: prov_role,
                                model_id: prov_model,
                                status: prov_status,
                                tool_calls_count: prov_cnt,
                                ..
                            },
                        ) = (&mut self.recorded_work[c_idx], prov)
                        {
                            *tool_calls_count = (*tool_calls_count).max(prov_cnt);
                            let canon_terminal =
                                matches!(status.as_str(), "completed" | "failed" | "stopped");
                            let prov_terminal =
                                matches!(prov_status.as_str(), "completed" | "failed" | "stopped");
                            if !canon_terminal && prov_terminal {
                                *status = prov_status;
                            }
                            if !ev.title.trim().is_empty() {
                                *title = ev.title.clone();
                            } else if title.trim().is_empty() && !prov_title.trim().is_empty() {
                                *title = prov_title;
                            }
                            if ev.role_label.is_some() {
                                *role_label = ev.role_label.clone();
                            } else if role_label.is_none() {
                                *role_label = prov_role;
                            }
                            if ev.model_id.is_some() {
                                *model_id = ev.model_id.clone();
                            } else if model_id.is_none() {
                                *model_id = prov_model;
                            }
                        }
                    }
                    (Some(idx), None) | (None, Some(idx)) => {
                        if let RecordedWorkEntry::Subagent {
                            subagent_id,
                            title,
                            role_label,
                            model_id,
                            ..
                        } = &mut self.recorded_work[idx]
                        {
                            *subagent_id = ev.subagent_id.clone();
                            if !ev.title.trim().is_empty() {
                                *title = ev.title.clone();
                            }
                            if ev.role_label.is_some() {
                                *role_label = ev.role_label.clone();
                            }
                            if ev.model_id.is_some() {
                                *model_id = ev.model_id.clone();
                            }
                        }
                    }
                    (None, None) => {
                        self.recorded_work.push(RecordedWorkEntry::Subagent {
                            subagent_id: ev.subagent_id.clone(),
                            title: ev.title.clone(),
                            role_label: ev.role_label.clone(),
                            model_id: ev.model_id.clone(),
                            status: "running".to_string(),
                            tool_calls_count: 0,
                        });
                    }
                }
            }
            AgentEvent::SubagentUpdated(ev) => {
                let status_str = crate::subagent_tracker::subagent_status_str(ev.status);
                if let Some(RecordedWorkEntry::Subagent {
                    title,
                    model_id,
                    status,
                    tool_calls_count,
                    ..
                }) = self.recorded_work.iter_mut().find(|w| {
                    matches!(
                        w,
                        RecordedWorkEntry::Subagent { subagent_id, .. } if subagent_id == &ev.subagent_id
                    )
                }) {
                    let already_terminal =
                        matches!(status.as_str(), "completed" | "failed" | "stopped");
                    let next_terminal =
                        matches!(status_str, "completed" | "failed" | "stopped");
                    if already_terminal && !next_terminal {
                        return;
                    }
                    if !already_terminal {
                        *status = status_str.to_string();
                    }
                    if let Some(ref t) = ev.title {
                        if !t.trim().is_empty() {
                            *title = t.clone();
                        }
                    }
                    if ev.model_id.is_some() {
                        *model_id = ev.model_id.clone();
                    }
                    if let Some(cnt) = ev.tool_calls_count {
                        *tool_calls_count = (*tool_calls_count).max(cnt);
                    }
                }
            }
            AgentEvent::SubagentFinished(ev) => {
                let status_str = crate::subagent_tracker::subagent_status_str(ev.status);
                if let Some(RecordedWorkEntry::Subagent {
                    status,
                    tool_calls_count,
                    ..
                }) = self.recorded_work.iter_mut().find(|w| {
                    matches!(
                        w,
                        RecordedWorkEntry::Subagent { subagent_id, .. } if subagent_id == &ev.subagent_id
                    )
                }) {
                    // 终态单调性守卫：已处于 completed / failed / stopped 的记录绝不被迟到完成帧覆写或复活
                    let already_terminal =
                        matches!(status.as_str(), "completed" | "failed" | "stopped");
                    if !already_terminal {
                        *status = status_str.to_string();
                    }
                    if let Some(cnt) = ev.tool_calls_count {
                        *tool_calls_count = (*tool_calls_count).max(cnt);
                    }
                }
            }
            AgentEvent::ToolStarted(ev) if ev.subagent_id.is_some() => {
                if let Some(sid) = ev.subagent_id.as_deref() {
                    if let Some(RecordedWorkEntry::Subagent {
                        status,
                        tool_calls_count,
                        ..
                    }) = self.recorded_work.iter_mut().find(|w| {
                        matches!(
                            w,
                            RecordedWorkEntry::Subagent { subagent_id, .. } if subagent_id == sid
                        )
                    }) {
                        if !matches!(status.as_str(), "completed" | "failed" | "stopped") {
                            *tool_calls_count = tool_calls_count.saturating_add(1);
                        }
                    }
                }
            }
            AgentEvent::Usage(u) => {
                self.last_input_tokens = self.last_input_tokens.max(u.input_tokens);
                self.input_tokens = self.input_tokens.saturating_add(u.input_tokens);
                self.output_tokens = self.output_tokens.saturating_add(u.output_tokens);
                self.cache_read_tokens = self.cache_read_tokens.saturating_add(u.cache_read_tokens);
            }
            AgentEvent::ContextUsage(snap) => {
                self.latest_context_usage = Some(snap.clone());
                self.last_input_tokens = self.last_input_tokens.max(snap.used_tokens);
                let now = Utc::now().to_rfc3339();
                emit(
                    "context_usage",
                    None,
                    None,
                    None,
                    None,
                    serialize_context_usage_delta(snap, &now),
                );
            }
            AgentEvent::CheckpointRecorded(cp) => {
                if let Some(existing) = self
                    .checkpoints
                    .iter_mut()
                    .find(|c| c.checkpoint_id == cp.checkpoint_id)
                {
                    *existing = cp.clone();
                } else {
                    self.checkpoints.push(cp.clone());
                }
            }
            AgentEvent::TurnDiff(diff) => {
                if let Some(existing) = self
                    .turn_diffs
                    .iter_mut()
                    .find(|d| d.turn_id == diff.turn_id)
                {
                    *existing = diff.clone();
                } else {
                    self.turn_diffs.push(diff.clone());
                }
                let now = Utc::now().to_rfc3339();
                emit(
                    "turn_diff",
                    None,
                    None,
                    None,
                    None,
                    serialize_turn_diff_delta(diff, &now),
                );
            }
            AgentEvent::CompactionStatus(st) => {
                let now = Utc::now().to_rfc3339();
                emit(
                    "compaction_status",
                    None,
                    None,
                    None,
                    Some(st.phase == CompactionPhase::Failed),
                    serialize_compaction_status_delta(st, &now),
                );
            }
            AgentEvent::Warning(w) => {
                self.push_system_note(format!("[WARN] {w}"), false, "system", emit);
            }
            AgentEvent::TurnCompleted(done) => {
                self.saw_completed = true;
                self.final_summary = done.summary.clone();
                if done.interrupted {
                    self.turn_interrupted = true;
                }
            }
            AgentEvent::TurnFailed(fail) => {
                if fail.interrupted {
                    self.turn_interrupted = true;
                }
                let f = fail
                    .error
                    .clone()
                    .unwrap_or_else(|| "运行时回合失败".to_string());
                self.runtime_failure = Some(f.clone());
                self.push_system_note(format!("[FAILED] {f}"), true, "system", emit);
            }
            AgentEvent::SessionEnded(reason) => {
                self.session_ended = true;
                if !self.saw_completed && self.runtime_failure.is_none() && !self.turn_interrupted {
                    if let Some(f) = reason {
                        self.runtime_failure = Some(f.clone());
                        self.push_system_note(format!("[FAILED] {f}"), true, "system", emit);
                    }
                }
            }
            _ => {}
        }
    }

    /// 将 `recorded_work` 中非终态且非 `parked` 的子代理引用条目收口为 `final_status`，
    /// 防止主对话落库元数据停留在 `"running"` / `"waiting"`。
    pub fn finalize_orphaned_subagents(&mut self, final_status: &str) {
        for entry in &mut self.recorded_work {
            if let RecordedWorkEntry::Subagent { status, .. } = entry {
                if !matches!(status.as_str(), "completed" | "failed" | "stopped" | "parked") {
                    *status = final_status.to_string();
                }
            }
        }
    }

    pub fn ensure_final_summary_text_entry(&mut self) {
        if let Some(final_txt) = self
            .final_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            let has_text_entry = self.recorded_work.iter().any(|w| {
                matches!(w, RecordedWorkEntry::Text { content, .. } if !content.trim().is_empty())
            });
            if !has_text_entry {
                self.recorded_work.push(RecordedWorkEntry::Text {
                    id: format!("txt-{}", self.recorded_work.len() + 1),
                    content: final_txt.to_string(),
                });
            }
        }
    }

    pub fn thinking_duration_s(&self) -> Option<f64> {
        self.thinking_started_at.map(|st| {
            let end = self.thinking_ended_at.unwrap_or_else(Instant::now);
            end.saturating_duration_since(st).as_secs_f64()
        })
    }
}

/// 正在运行的回合会话句柄（供 `ActiveFlowRuns` 执行精确的 `steer_turn` 与 `interrupt_turn`）。
#[derive(Clone)]
pub(crate) struct ActiveSessionRef {
    pub session: Arc<AgentSession>,
    pub turn_id: String,
}

/// 轻量单轮短命调用（如会话标题总结、跨运行时交接简报提炼）的结果。
pub(crate) struct EphemeralTurnOutput {
    pub text: String,
    pub final_summary: Option<String>,
    pub runtime_failure: Option<String>,
}

/// 无头/非编排会话对运行时实时权限请求与用户追问的快速 fail-closed 响应（异步直调，上限 3s）。
/// 返回 `true` 表示事件已作为交互请求消费并回复。
pub async fn reject_headless_interaction_async(
    session: &AgentSession,
    ev: &AgentEvent,
    perm_feedback: &str,
    input_reason: &str,
) -> bool {
    match ev {
        AgentEvent::PermissionRequested(perm_ev) => {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                session.respond_permission(
                    perm_ev.request_id.clone(),
                    PermissionReply {
                        decision: PermissionReplyDecision::Deny,
                        feedback: Some(perm_feedback.to_string()),
                        updated_input_json: None,
                    },
                    InvokeOpts::default(),
                ),
            )
            .await;
            true
        }
        AgentEvent::UserInputRequested(ui_ev) => {
            let payload = serde_json::json!({
                "dismissed": true,
                "reason": input_reason,
            })
            .to_string();
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                session.respond_user_input(ui_ev.request_id.clone(), payload, InvokeOpts::default()),
            )
            .await;
            true
        }
        _ => false,
    }
}

/// 在同步事件流回调中非阻塞触发无头 fail-closed 权限/追问回复，避免无头调用方死锁至超时。
/// 返回 `true` 表示已派发后台回复任务。
pub fn spawn_reject_headless_interaction(
    session: &Arc<AgentSession>,
    ev: &AgentEvent,
    perm_feedback: &'static str,
    input_reason: &'static str,
) -> bool {
    match ev {
        AgentEvent::PermissionRequested(perm_ev) => {
            let sess = Arc::clone(session);
            let req_id = perm_ev.request_id.clone();
            tokio::spawn(async move {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    sess.respond_permission(
                        req_id,
                        PermissionReply {
                            decision: PermissionReplyDecision::Deny,
                            feedback: Some(perm_feedback.to_string()),
                            updated_input_json: None,
                        },
                        InvokeOpts::default(),
                    ),
                )
                .await;
            });
            true
        }
        AgentEvent::UserInputRequested(ui_ev) => {
            let sess = Arc::clone(session);
            let req_id = ui_ev.request_id.clone();
            let payload = serde_json::json!({
                "dismissed": true,
                "reason": input_reason,
            })
            .to_string();
            tokio::spawn(async move {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    sess.respond_user_input(req_id, payload, InvokeOpts::default()),
                )
                .await;
            });
            true
        }
        _ => false,
    }
}

/// 并发优雅/强制中断一组活跃回合会话（每个会话上限 3s，避免单点卡死拖慢取消）。
pub(crate) async fn interrupt_active_sessions_concurrently(
    sessions: Vec<ActiveSessionRef>,
    force: bool,
) {
    if sessions.is_empty() {
        return;
    }
    let mut join_set = tokio::task::JoinSet::new();
    for active in sessions {
        join_set.spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                active
                    .session
                    .interrupt_turn(active.turn_id, force, InvokeOpts::default()),
            )
            .await;
        });
    }
    while join_set.join_next().await.is_some() {}
}

/// 执行一次不入热池的轻量单轮调用（标题总结 / 交接简报提炼），完成后立即关闭底层会话。
pub(crate) async fn run_ephemeral_single_turn(
    adapter: &AdapterClient,
    open_spec: SessionOpenSpec,
    turn_req: TurnRequest,
    open_timeout: Duration,
    total_deadline: tokio::time::Instant,
) -> Result<Option<EphemeralTurnOutput>, String> {
    let session = Arc::new(
        match tokio::time::timeout(
            open_timeout,
            adapter.open_session(open_spec, InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(WitResult::Ok(s))) => s,
            Ok(Ok(WitResult::Err(err))) => return Err(err),
            Ok(Err(err)) => return Err(err.to_string()),
            Err(_) => return Ok(None),
        },
    );

    // 取消安全回收守卫：即使外部调用 Future 被取消或早退，也会在 Drop 中后台触发临时会话 close()，零资源泄漏
    struct EphemeralCloseGuard {
        session: Option<Arc<AgentSession>>,
    }
    impl Drop for EphemeralCloseGuard {
        fn drop(&mut self) {
            if let Some(sess) = self.session.take() {
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let _ = tokio::time::timeout(
                            Duration::from_secs(2),
                            sess.close(InvokeOpts::default()),
                        )
                        .await;
                    });
                }
            }
        }
    }
    let mut close_guard = EphemeralCloseGuard {
        session: Some(Arc::clone(&session)),
    };

    let rx = match tokio::time::timeout_at(
        total_deadline,
        session.events(InvokeOpts::default()),
    )
    .await
    {
        Ok(Ok(rx)) => rx,
        Ok(Err(err)) => {
            close_guard.session = None;
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                session.close(InvokeOpts::default()),
            )
            .await;
            return Err(err.to_string());
        }
        Err(_) => {
            close_guard.session = None;
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                session.close(InvokeOpts::default()),
            )
            .await;
            return Ok(None);
        }
    };

    let turn_id = match tokio::time::timeout_at(
        total_deadline,
        session.start_turn(turn_req, InvokeOpts::default()),
    )
    .await
    {
        Ok(Ok(WitResult::Ok(tid))) => tid,
        Ok(Ok(WitResult::Err(err))) => {
            close_guard.session = None;
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                session.close(InvokeOpts::default()),
            )
            .await;
            return Err(err);
        }
        Ok(Err(err)) => {
            close_guard.session = None;
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                session.close(InvokeOpts::default()),
            )
            .await;
            return Err(err.to_string());
        }
        Err(_) => {
            close_guard.session = None;
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                session.close(InvokeOpts::default()),
            )
            .await;
            return Ok(None);
        }
    };

    let mut text = String::new();
    let mut final_summary: Option<String> = None;
    let mut runtime_failure: Option<String> = None;
    let (_cancel_tx, cancel_rx) = watch::channel(false);
    let drain = drain_events_with_watchdog_cancelable(
        &session,
        &turn_id,
        rx,
        cancel_rx,
        |ev| match ev {
            AgentEvent::TextDelta(chunk) if chunk.subagent_id.is_none() => {
                text.push_str(&chunk.delta);
            }
            AgentEvent::PermissionRequested(_) | AgentEvent::UserInputRequested(_) => {
                // 无头后台辅助回合立即 fail-closed 拒绝交互审批与追问，防止运行时死锁
                spawn_reject_headless_interaction(
                    &session,
                    ev,
                    "后台辅助回合不支持交互式权限审批",
                    "后台辅助回合不支持交互式追问",
                );
            }
            AgentEvent::TurnCompleted(done) => {
                if let Some(s) = &done.summary {
                    final_summary = Some(s.clone());
                }
            }
            AgentEvent::TurnFailed(fail) => {
                runtime_failure = Some(
                    fail.error
                        .clone()
                        .unwrap_or_else(|| "轻量单轮调用失败".to_string()),
                );
            }
            AgentEvent::SessionEnded(reason) => {
                if final_summary.is_none() && runtime_failure.is_none() {
                    if let Some(r) = reason {
                        runtime_failure = Some(r.clone());
                    }
                }
            }
            _ => {}
        },
    );
    let drained = tokio::time::timeout_at(total_deadline, drain).await;
    if !matches!(drained, Ok(Ok(()))) {
        let _ = tokio::time::timeout(
            Duration::from_secs(3),
            session.interrupt_turn(turn_id, true, InvokeOpts::default()),
        )
        .await;
        close_guard.session = None;
        let _ = tokio::time::timeout(
            Duration::from_secs(2),
            session.close(InvokeOpts::default()),
        )
        .await;
        return Ok(None);
    }

    close_guard.session = None;
    let _ = tokio::time::timeout(
        Duration::from_secs(2),
        session.close(InvokeOpts::default()),
    )
    .await;

    Ok(Some(EphemeralTurnOutput {
        text,
        final_summary,
        runtime_failure,
    }))
}

/// 热会话回合 RAII 守卫：确保即使调用方 Future 被 `timeout`/`select!` 取消或 panic，
/// 也会同步释放热池 `busy` 槽位并在后台安全中止与关闭旧会话，杜绝槽位泄漏。
pub(crate) struct PooledTurnGuard {
    warm_pool: Arc<WarmSessionPool>,
    pub handle: PooledSessionHandle,
    pub turn_id: String,
    finished: bool,
}

impl PooledTurnGuard {
    pub async fn finalize(mut self, evict: bool) {
        self.finished = true;
        finalize_pooled_turn(&self.warm_pool, &self.handle, evict).await;
    }
}

impl Drop for PooledTurnGuard {
    fn drop(&mut self) {
        if !self.finished {
            self.warm_pool.cancel_and_evict_generation_in_drop(
                &self.handle.key,
                self.handle.generation,
                Some(self.turn_id.clone()),
            );
        }
    }
}

/// 从 `WarmSessionPool` 复用或冷启会话，先订阅共享事件流，再发起 `start_turn`。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_and_start_pooled_turn(
    warm_pool: &Arc<WarmSessionPool>,
    adapter: &AdapterClient,
    pool_key: SessionPoolKey,
    open_spec: SessionOpenSpec,
    turn_req: TurnRequest,
    token_id: Option<String>,
    stage_dir: Option<std::path::PathBuf>,
    resource_guard: Option<Arc<dyn Send + Sync>>,
) -> Result<(PooledTurnGuard, PoolEventSubscription), String> {
    // 1. 校验厂商会话 ID 兼容性：防止 FreshFullHandoff / /clear 误复用旧厂商会话导致时间倒流
    warm_pool
        .evict_if_session_mismatch(&pool_key, open_spec.resume_session_id.as_deref())
        .await;

    // 2. 若热槽位已存在空闲会话且模型/思考/权限等动态选项变化，先尝试 update_options 热切
    let _ = warm_pool
        .sync_spec_options_if_idle(&pool_key, &open_spec)
        .await;

    let fingerprint = compute_stage_fingerprint(&open_spec);
    let attachments = SessionOpenAttachments {
        initial_bound_session_id: open_spec.resume_session_id.clone(),
        token_id,
        stage_dir,
        applied_options: Some(AppliedSessionOptions::from_open_spec(&open_spec)),
        resource_guard,
    };

    let handle = warm_pool
        .acquire_or_open_with_attachments(pool_key.clone(), fingerprint, attachments, async move {
            match adapter
                .open_session(open_spec, InvokeOpts::default())
                .await
            {
                Ok(WitResult::Ok(session)) => Ok(session),
                Ok(WitResult::Err(err)) => Err(err),
                Err(err) => Err(err.to_string()),
            }
        })
        .await?;

    // 3. 必须在 start_turn 之前订阅共享事件泵，确保零丢失早到帧；用局部 RAII 守卫保护 start_turn 取消安全
    struct StartRollback<'a> {
        pool: &'a WarmSessionPool,
        key: SessionPoolKey,
        generation: u64,
        armed: bool,
    }
    impl Drop for StartRollback<'_> {
        fn drop(&mut self) {
            if self.armed {
                self.pool
                    .cancel_and_evict_generation_in_drop(&self.key, self.generation, None);
            }
        }
    }
    let mut rollback = StartRollback {
        pool: warm_pool,
        key: handle.key.clone(),
        generation: handle.generation,
        armed: true,
    };

    let event_sub = handle.subscribe_events();
    let turn_id = match handle
        .session
        .start_turn(turn_req, InvokeOpts::default())
        .await
    {
        Ok(WitResult::Ok(tid)) => tid,
        Ok(WitResult::Err(err)) => {
            rollback.armed = false;
            warm_pool.evict_generation(&handle.key, handle.generation).await;
            return Err(err);
        }
        Err(err) => {
            rollback.armed = false;
            warm_pool.evict_generation(&handle.key, handle.generation).await;
            return Err(err.to_string());
        }
    };
    rollback.armed = false;

    warm_pool.mark_turn_started(&handle.key, handle.generation, turn_id.clone());
    let guard = PooledTurnGuard {
        warm_pool: Arc::clone(warm_pool),
        handle,
        turn_id,
        finished: false,
    };
    Ok((guard, event_sub))
}

/// 根据回合终态收口热会话池槽位：
/// - 正常完成且底层流健康 -> 归还空闲槽位（若期间挂起 `pending_restart` 自动重建回收）；
/// - 中断、断流、解码失败或零副作用失败 -> 摘除并关闭旧句柄，确保下次重试/对话干净重启。
pub(crate) async fn finalize_pooled_turn(
    warm_pool: &WarmSessionPool,
    handle: &PooledSessionHandle,
    evict: bool,
) {
    if evict || handle.is_stream_ended() {
        warm_pool
            .evict_generation(&handle.key, handle.generation)
            .await;
    } else {
        warm_pool
            .finish_turn(&handle.key, handle.generation, Instant::now())
            .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{TextChunkEvent, ToolStartedEvent, TurnTerminalEvent};

    #[test]
    fn accumulator_ignores_mismatched_turn_events() {
        let mut acc = TurnStreamAccumulator::new(None, true);
        let emitted = std::cell::RefCell::new(Vec::new());
        let emit = |role: &str,
                    _call_id: Option<String>,
                    _name: Option<String>,
                    _input: Option<String>,
                    _is_err: Option<bool>,
                    content: String| {
            emitted.borrow_mut().push((role.to_string(), content));
        };
        acc.handle_common_event(
            "turn-2",
            &AgentEvent::TextDelta(TextChunkEvent {
                turn_id: "turn-1".into(),
                subagent_id: None,
                delta: "stale-text".into(),
            }),
            &emit,
        );
        acc.handle_common_event(
            "turn-2",
            &AgentEvent::ToolStarted(ToolStartedEvent {
                turn_id: "turn-1".into(),
                subagent_id: None,
                call_id: "c-stale".into(),
                spec_json: "Read:a.rs".into(),
            }),
            &emit,
        );
        acc.handle_common_event(
            "turn-2",
            &AgentEvent::TurnFailed(TurnTerminalEvent {
                turn_id: "turn-1".into(),
                summary: None,
                error: Some("stale-err".into()),
                interrupted: false,
            }),
            &emit,
        );
        assert!(acc.reply.is_empty());
        assert!(acc.recorded_tools.is_empty());
        assert!(acc.runtime_failure.is_none());
        assert!(emitted.borrow().is_empty());

        acc.handle_common_event(
            "turn-2",
            &AgentEvent::TextDelta(TextChunkEvent {
                turn_id: "turn-2".into(),
                subagent_id: None,
                delta: "fresh-text".into(),
            }),
            &emit,
        );
        assert_eq!(acc.reply, "fresh-text");
        assert_eq!(emitted.borrow().len(), 1);
    }

    #[test]
    fn finalize_orphaned_subagents_and_deduplicates_provisional_merge_and_blocks_downgrade() {
        use zf_contracts::zeroflow_runtime::types::{
            SubagentFinishedEvent, SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent,
        };

        let mut acc = TurnStreamAccumulator::new(None, false);
        let emit = |_: &str,
                    _: Option<String>,
                    _: Option<String>,
                    _: Option<String>,
                    _: Option<bool>,
                    _: String| {};

        // 1. 构造同时存在的临时条目 prov-1（2 次工具）和规范条目 canon-1（1 次工具）
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::SubagentStarted(SubagentStartedEvent {
                subagent_id: "prov-1".into(),
                turn_id: "turn-1".into(),
                parent_subagent_id: None,
                parent_call_id: None,
                title: "临时标题".into(),
                description: None,
                role_label: Some("scout".into()),
                model_id: None,
                reasoning_effort: None,
                replaces_provisional_id: None,
            }),
            &emit,
        );
        for cid in ["tc-p1", "tc-p2"] {
            acc.handle_common_event(
                "turn-1",
                &AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("prov-1".into()),
                    call_id: cid.into(),
                    spec_json: "Read:a.rs".into(),
                }),
                &emit,
            );
        }
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::SubagentStarted(SubagentStartedEvent {
                subagent_id: "canon-1".into(),
                turn_id: "turn-1".into(),
                parent_subagent_id: None,
                parent_call_id: None,
                title: "规范标题".into(),
                description: None,
                role_label: None,
                model_id: Some("model-x".into()),
                reasoning_effort: None,
                replaces_provisional_id: None,
            }),
            &emit,
        );
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::ToolStarted(ToolStartedEvent {
                turn_id: "turn-1".into(),
                subagent_id: Some("canon-1".into()),
                call_id: "tc-c1".into(),
                spec_json: "Read:b.rs".into(),
            }),
            &emit,
        );

        // 2. 携带 replaces_provisional_id 的 SubagentStarted 去重合并两者
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::SubagentStarted(SubagentStartedEvent {
                subagent_id: "canon-1".into(),
                turn_id: "turn-1".into(),
                parent_subagent_id: None,
                parent_call_id: None,
                title: "合并标题".into(),
                description: None,
                role_label: None,
                model_id: None,
                reasoning_effort: None,
                replaces_provisional_id: Some("prov-1".into()),
            }),
            &emit,
        );
        assert_eq!(acc.recorded_work.len(), 1);
        match &acc.recorded_work[0] {
            RecordedWorkEntry::Subagent {
                subagent_id,
                title,
                role_label,
                model_id,
                tool_calls_count,
                ..
            } => {
                assert_eq!(subagent_id, "canon-1");
                assert_eq!(title, "合并标题");
                assert_eq!(role_label.as_deref(), Some("scout"));
                assert_eq!(model_id.as_deref(), Some("model-x"));
                assert_eq!(*tool_calls_count, 2);
            }
            other => panic!("unexpected entry: {other:?}"),
        }

        // 3. 终态后迟到的 SubagentUpdated(Running) 与 ToolStarted 不得倒退状态或增加计数
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: "canon-1".into(),
                turn_id: "turn-1".into(),
                status: SubagentStatus::Completed,
                summary: None,
                error: None,
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: Some(2),
            }),
            &emit,
        );
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                subagent_id: "canon-1".into(),
                turn_id: "turn-1".into(),
                status: SubagentStatus::Running,
                title: None,
                current_action: None,
                model_id: None,
                reasoning_effort: None,
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: Some(10),
            }),
            &emit,
        );
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::ToolStarted(ToolStartedEvent {
                turn_id: "turn-1".into(),
                subagent_id: Some("canon-1".into()),
                call_id: "tc-late".into(),
                spec_json: "Read:late.rs".into(),
            }),
            &emit,
        );
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: "canon-1".into(),
                turn_id: "turn-1".into(),
                status: SubagentStatus::Parked,
                summary: None,
                error: None,
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: None,
            }),
            &emit,
        );
        acc.handle_common_event(
            "turn-1",
            &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: "canon-1".into(),
                turn_id: "turn-1".into(),
                status: SubagentStatus::Failed,
                summary: None,
                error: Some("late".into()),
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: None,
            }),
            &emit,
        );
        match &acc.recorded_work[0] {
            RecordedWorkEntry::Subagent {
                status,
                tool_calls_count,
                ..
            } => {
                assert_eq!(status, "completed");
                assert_eq!(*tool_calls_count, 2);
            }
            other => panic!("unexpected entry: {other:?}"),
        }

        // 4. finalize_orphaned_subagents 仅收口 running / waiting，保留 parked 与 completed
        for (sid, st) in [
            ("sub-run", None),
            ("sub-wait", Some(SubagentStatus::Waiting)),
            ("sub-park", Some(SubagentStatus::Parked)),
        ] {
            acc.handle_common_event(
                "turn-1",
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: sid.into(),
                    turn_id: "turn-1".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: sid.into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            &emit,
            );
            if let Some(status) = st {
                acc.handle_common_event(
                    "turn-1",
                    &AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                        subagent_id: sid.into(),
                        turn_id: "turn-1".into(),
                        status,
                        title: None,
                        current_action: None,
                        model_id: None,
                        reasoning_effort: None,
                        input_tokens: None,
                        output_tokens: None,
                        tool_calls_count: None,
                    }),
                    &emit,
                );
            }
        }
        acc.finalize_orphaned_subagents("stopped");
        let status_of = |id: &str| {
            acc.recorded_work
                .iter()
                .find_map(|w| match w {
                    RecordedWorkEntry::Subagent {
                        subagent_id,
                        status,
                        ..
                    } if subagent_id == id => Some(status.as_str()),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(status_of("canon-1"), "completed");
        assert_eq!(status_of("sub-run"), "stopped");
        assert_eq!(status_of("sub-wait"), "stopped");
        assert_eq!(status_of("sub-park"), "parked");
    }
}

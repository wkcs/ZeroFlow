//! 一等公民原生 Subagent 状态追踪器（`SubagentTracker`）：
//! - 将运行时的 `SubagentStarted` / `SubagentUpdated` / `SubagentFinished` 与携带 `subagent_id` 的
//!   嵌套思考/文本/工具事件投影至 `subagent_runs` 与独立 `transcript_items(channel="subagent:<id>")`，
//!   绝不污染主 `channel="orchestrator"`；
//! - 支持乱序帧懒建临时记录与 `replaces_provisional_id` 事务级原地合并（含子代理通道与嵌套子父关系）；
//! - 联动实时权限审批的 `waiting` ↔ `running` 状态，以及 `PermissionWithdrawn` / `SessionEnded` /
//!   回合终态下的孤儿收口（严格保留 `parked` 子代理）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use chrono::Utc;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, SubagentFinishedEvent, SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent,
    TextChunkEvent, ToolFinishedEvent, ToolStartedEvent,
};
use zf_store::{NewTranscriptItem, Store, StoreError, SubagentRunRecord};

use crate::orchestrator::{parse_tool_spec, AgentDeltaCallback, AgentStreamDelta};
use crate::permission_gateway::PermissionGateway;

/// 处理单条运行时事件时附带的编排上下文。
#[derive(Clone, Default)]
pub struct SubagentEventContext<'a> {
    pub flow_id: &'a str,
    pub channel: &'a str,
    pub node_key: &'a str,
    pub turn_id: &'a str,
    pub runtime_id: &'a str,
    pub model_id: Option<&'a str>,
    pub session_generation: Option<u64>,
    pub on_delta: Option<&'a AgentDeltaCallback>,
}

/// 单个子代理尚未刷盘的流式文本/思考缓冲与进行中工具计时表。
#[derive(Default)]
struct SubagentStreamBuffer {
    thinking_buf: String,
    text_buf: String,
    open_tools: HashMap<String, Instant>,
    runtime_id: String,
    model_id: Option<String>,
}

#[derive(Default)]
struct TrackerInner {
    runs: HashMap<(String, String), SubagentRunRecord>,
    streams: HashMap<(String, String), SubagentStreamBuffer>,
}

/// 一等公民原生子代理状态追踪器。
#[derive(Clone)]
pub struct SubagentTracker {
    store: Store,
    permission_gateway: Option<Arc<PermissionGateway>>,
    inner: Arc<StdMutex<TrackerInner>>,
}

/// 将 WIT v3 `SubagentStatus` 规范映射为数据库与前端状态字符串。
pub fn subagent_status_str(status: SubagentStatus) -> &'static str {
    match status {
        SubagentStatus::Running => "running",
        SubagentStatus::Waiting => "waiting",
        SubagentStatus::Parked => "parked",
        SubagentStatus::Completed => "completed",
        SubagentStatus::Failed => "failed",
        SubagentStatus::Stopped => "stopped",
    }
}

fn is_terminal_subagent_status(status: &str) -> bool {
    matches!(status, "completed" | "failed" | "stopped")
}

fn non_empty(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn non_empty_opt(raw: Option<&str>) -> Option<String> {
    raw.and_then(non_empty).map(ToString::to_string)
}

fn subagent_channel_name(subagent_id: &str) -> String {
    format!("subagent:{subagent_id}")
}

fn build_lifecycle_delta(
    flow_id: &str,
    channel: &str,
    node_key: &str,
    runtime_id: &str,
    model_id: Option<String>,
    action: &str,
    replaces_provisional_id: Option<&str>,
    rec: &SubagentRunRecord,
) -> AgentStreamDelta {
    let mut payload = serde_json::json!({
        "action": action,
        "subagent_id": rec.subagent_id,
        "parent_turn_id": rec.parent_turn_id,
        "parent_subagent_id": rec.parent_subagent_id,
        "parent_call_id": rec.parent_call_id,
        "runtime_id": rec.runtime_id,
        "model_id": rec.model_id,
        "reasoning_effort": rec.reasoning_effort,
        "title": rec.title,
        "description": rec.description,
        "role_label": rec.role_label,
        "status": rec.status,
        "current_action": rec.current_action,
        "summary": rec.summary,
        "error": rec.error,
        "input_tokens": rec.input_tokens,
        "output_tokens": rec.output_tokens,
        "tool_calls_count": rec.tool_calls_count,
        "started_at": rec.started_at,
        "updated_at": rec.updated_at,
        "finished_at": rec.finished_at,
    });
    if let Some(prov) = replaces_provisional_id.and_then(non_empty) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("replaces_provisional_id".into(), serde_json::json!(prov));
        }
    }
    AgentStreamDelta {
        flow_id: flow_id.to_string(),
        channel: if channel.is_empty() {
            "orchestrator".to_string()
        } else {
            channel.to_string()
        },
        node_key: if node_key.is_empty() {
            "_orchestrator".to_string()
        } else {
            node_key.to_string()
        },
        role: "subagent_lifecycle".to_string(),
        runtime_id: if runtime_id.is_empty() {
            rec.runtime_id.clone()
        } else {
            runtime_id.to_string()
        },
        model_id: model_id.or_else(|| rec.model_id.clone()),
        call_id: rec.parent_call_id.clone(),
        tool_name: Some(rec.title.clone()),
        tool_input: None,
        is_error: Some(rec.status == "failed"),
        content: payload.to_string(),
        subagent_id: Some(rec.subagent_id.clone()),
    }
}

fn emit_deltas(cb: Option<&AgentDeltaCallback>, deltas: Vec<AgentStreamDelta>) {
    if let Some(f) = cb {
        for d in deltas {
            f(d);
        }
    }
}

impl SubagentTracker {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            permission_gateway: None,
            inner: Arc::new(StdMutex::new(TrackerInner::default())),
        }
    }

    pub fn with_permission_gateway(mut self, gateway: Arc<PermissionGateway>) -> Self {
        self.permission_gateway = Some(gateway);
        self
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    /// 便捷入口：以默认编排上下文处理单条运行时 `AgentEvent`。
    /// 返回 `Ok(true)` 表示该事件属于子代理专属流（主累加器不应将其混入主对话正文/工具列表）；
    /// 回合终态/会话结束等共享事件返回 `Ok(false)` 以便主累加器继续收敛主回合。
    pub fn handle_event(&self, flow_id: &str, event: &AgentEvent) -> Result<bool, StoreError> {
        let ctx = SubagentEventContext {
            flow_id,
            channel: "orchestrator",
            node_key: "_orchestrator",
            turn_id: "",
            runtime_id: "",
            model_id: None,
            session_generation: None,
            on_delta: None,
        };
        self.handle_event_with_context(&ctx, "", event)
    }

    /// 完整上下文入口：消费子代理生命周期事件、带 `subagent_id` 的流式帧以及终态/撤回联动。
    /// 若 `expected_turn_id` 非空，携有不同非空 `turn_id` 的跨回合陈旧事件会在修改状态前被丢弃。
    pub fn handle_event_with_context(
        &self,
        ctx: &SubagentEventContext<'_>,
        expected_turn_id: &str,
        event: &AgentEvent,
    ) -> Result<bool, StoreError> {
        if crate::watchdog::is_mismatched_turn_event(event, expected_turn_id) {
            return Ok(false);
        }
        match event {
            AgentEvent::SubagentStarted(ev) => {
                let deltas = self.handle_subagent_started(ctx, ev)?;
                emit_deltas(ctx.on_delta, deltas);
                Ok(true)
            }
            AgentEvent::SubagentUpdated(ev) => {
                let deltas = self.handle_subagent_updated(ctx, ev)?;
                emit_deltas(ctx.on_delta, deltas);
                Ok(true)
            }
            AgentEvent::SubagentFinished(ev) => {
                let deltas = self.handle_subagent_finished(ctx, ev)?;
                emit_deltas(ctx.on_delta, deltas);
                Ok(true)
            }
            AgentEvent::ThinkingDelta(chunk) if chunk.subagent_id.is_some() => {
                let deltas = self.handle_child_text_chunk(ctx, chunk, true)?;
                emit_deltas(ctx.on_delta, deltas);
                Ok(true)
            }
            AgentEvent::TextDelta(chunk) if chunk.subagent_id.is_some() => {
                let deltas = self.handle_child_text_chunk(ctx, chunk, false)?;
                emit_deltas(ctx.on_delta, deltas);
                Ok(true)
            }
            AgentEvent::ToolStarted(ev) if ev.subagent_id.is_some() => {
                let deltas = self.handle_child_tool_started(ctx, ev)?;
                emit_deltas(ctx.on_delta, deltas);
                Ok(true)
            }
            AgentEvent::ToolFinished(ev) if ev.subagent_id.is_some() => {
                let deltas = self.handle_child_tool_finished(ctx, ev)?;
                emit_deltas(ctx.on_delta, deltas);
                Ok(true)
            }
            AgentEvent::PermissionWithdrawn(req_id) => {
                if let Some(gw) = &self.permission_gateway {
                    let withdrawn = gw.withdraw_for_request_id(ctx.flow_id, req_id);
                    for summary in withdrawn {
                        if let Some(sid) = summary.subagent_id.as_deref() {
                            let _ = self.restore_running_after_approval(
                                ctx.flow_id,
                                sid,
                                ctx.on_delta,
                            );
                        }
                    }
                }
                Ok(false)
            }
            AgentEvent::TurnCompleted(done) => {
                let tid = non_empty(&done.turn_id).or_else(|| non_empty(ctx.turn_id));
                let err = done.interrupted.then_some("父回合已被中断");
                let _ = self.finalize_turn_orphans(ctx.flow_id, tid, "stopped", err, ctx.on_delta)?;
                Ok(false)
            }
            AgentEvent::TurnFailed(fail) => {
                let tid = non_empty(&fail.turn_id).or_else(|| non_empty(ctx.turn_id));
                let err = fail
                    .error
                    .as_deref()
                    .and_then(non_empty)
                    .or(Some("父回合执行失败"));
                let _ = self.finalize_turn_orphans(ctx.flow_id, tid, "failed", err, ctx.on_delta)?;
                Ok(false)
            }
            AgentEvent::SessionEnded(reason) => {
                // 1. 先刷新全部子代理内存缓冲，避免崩溃丢失已接收的思考/回答片段
                self.flush_flow(ctx.flow_id)?;
                // 2. 同步撤回该会话所有未决权限审批卡，杜绝幽灵审批卡残留
                if let Some(gw) = &self.permission_gateway {
                    if let Some(gen) = ctx.session_generation {
                        let _ = gw.withdraw_for_session_sync(ctx.flow_id, gen);
                    } else {
                        let _ = gw.withdraw_for_flow_sync(ctx.flow_id);
                    }
                }
                // 3. 确定性收口非 parked 孤儿子代理（崩溃按 failed，正常关闭按 stopped，严格保留 parked）
                let (status, err_msg) = match reason.as_deref().and_then(non_empty) {
                    Some(msg) => ("failed", Some(msg)),
                    None => ("stopped", Some("运行时会话已结束")),
                };
                let _ = self.finalize_turn_orphans(ctx.flow_id, None, status, err_msg, ctx.on_delta)?;
                Ok(false)
            }
            _ => Ok(false),
        }
    }

    /// 查询指定子代理当前标题（优先命中内存缓存，未命中时回查 SQLite）。
    pub fn subagent_title(&self, flow_id: &str, subagent_id: &str) -> Option<String> {
        let key = (flow_id.to_string(), subagent_id.to_string());
        if let Some(rec) = self
            .inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .runs
            .get(&key)
        {
            if !rec.title.trim().is_empty() {
                return Some(rec.title.clone());
            }
        }
        self.store
            .list_subagent_runs(flow_id)
            .ok()?
            .into_iter()
            .find(|r| r.subagent_id == subagent_id)
            .map(|r| r.title)
            .filter(|t| !t.trim().is_empty())
    }

    /// 查询指定子代理是否在指定会话中处于活跃运行/等待态（供 Steer 前台保护观测）。
    pub fn list_active_subagent_ids(&self, flow_id: &str) -> Vec<String> {
        self.store
            .list_subagent_runs(flow_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| matches!(r.status.as_str(), "running" | "waiting"))
            .map(|r| r.subagent_id)
            .collect()
    }

    /// 子代理发起人工权限或用户输入请求时，将其状态从 `running` 标记为 `waiting` 并广播增量。
    pub fn mark_waiting_for_approval(
        &self,
        flow_id: &str,
        subagent_id: &str,
        action: Option<&str>,
        on_delta: Option<&AgentDeltaCallback>,
    ) -> Result<bool, StoreError> {
        let delta = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(rec) = self.load_or_cached_run(&mut guard, flow_id, subagent_id)? else {
                return Ok(false);
            };
            if is_terminal_subagent_status(&rec.status) || rec.status == "parked" {
                return Ok(false);
            }
            rec.status = "waiting".to_string();
            if let Some(act) = action.and_then(non_empty) {
                rec.current_action = Some(act.to_string());
            }
            rec.updated_at = Utc::now().to_rfc3339();
            let snapshot = rec.clone();
            self.store.upsert_subagent_run(&snapshot)?;
            build_lifecycle_delta(
                flow_id,
                "orchestrator",
                "_orchestrator",
                &snapshot.runtime_id,
                snapshot.model_id.clone(),
                "updated",
                None,
                &snapshot,
            )
        };
        emit_deltas(on_delta, vec![delta]);
        Ok(true)
    }

    /// 审批裁决或撤回完成后，仅当子代理仍处于 `waiting` 态时恢复为 `running`（绝不倒退终态记录）。
    pub fn restore_running_after_approval(
        &self,
        flow_id: &str,
        subagent_id: &str,
        on_delta: Option<&AgentDeltaCallback>,
    ) -> Result<bool, StoreError> {
        let delta = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(rec) = self.load_or_cached_run(&mut guard, flow_id, subagent_id)? else {
                return Ok(false);
            };
            if rec.status != "waiting" {
                return Ok(false);
            }
            rec.status = "running".to_string();
            rec.updated_at = Utc::now().to_rfc3339();
            let snapshot = rec.clone();
            self.store.upsert_subagent_run(&snapshot)?;
            build_lifecycle_delta(
                flow_id,
                "orchestrator",
                "_orchestrator",
                &snapshot.runtime_id,
                snapshot.model_id.clone(),
                "updated",
                None,
                &snapshot,
            )
        };
        emit_deltas(on_delta, vec![delta]);
        Ok(true)
    }

    /// 手动停止单个子代理（允许停止 `running` / `waiting` / `parked`，已终态幂等返回 `false`）。
    pub fn mark_subagent_stopped(
        &self,
        flow_id: &str,
        subagent_id: &str,
        reason: Option<&str>,
        on_delta: Option<&AgentDeltaCallback>,
    ) -> Result<bool, StoreError> {
        let delta = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            self.flush_subagent_locked(&mut guard, flow_id, subagent_id)?;
            let Some(rec) = self.load_or_cached_run(&mut guard, flow_id, subagent_id)? else {
                return Ok(false);
            };
            if is_terminal_subagent_status(&rec.status) {
                return Ok(false);
            }
            let now = Utc::now().to_rfc3339();
            rec.status = "stopped".to_string();
            rec.current_action = None;
            if let Some(err) = reason.and_then(non_empty) {
                if rec.error.is_none() {
                    rec.error = Some(err.to_string());
                }
            }
            rec.updated_at = now.clone();
            rec.finished_at = Some(now);
            let snapshot = rec.clone();
            self.store.upsert_subagent_run(&snapshot)?;
            build_lifecycle_delta(
                flow_id,
                "orchestrator",
                "_orchestrator",
                &snapshot.runtime_id,
                snapshot.model_id.clone(),
                "finished",
                None,
                &snapshot,
            )
        };
        emit_deltas(on_delta, vec![delta]);
        Ok(true)
    }

    /// 将指定子代理内存中的思考/文本缓冲原子刷盘至 `transcript_items(channel="subagent:<id>")`。
    pub fn flush_subagent(&self, flow_id: &str, subagent_id: &str) -> Result<(), StoreError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.flush_subagent_locked(&mut guard, flow_id, subagent_id)
    }

    /// 将指定会话下全部子代理的内存缓冲刷盘（在读取列表、回合收口或会话退出前调用）。
    pub fn flush_flow(&self, flow_id: &str) -> Result<(), StoreError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<String> = guard
            .streams
            .keys()
            .filter(|(fid, _)| fid == flow_id)
            .map(|(_, sid)| sid.clone())
            .collect();
        for sid in ids {
            self.flush_subagent_locked(&mut guard, flow_id, &sid)?;
        }
        Ok(())
    }

    /// 收口指定会话（或指定父回合）下全部孤儿原生子代理（仅影响 `running` 与 `waiting`，绝不触碰 `parked`）。
    pub fn finalize_turn_orphans(
        &self,
        flow_id: &str,
        turn_id: Option<&str>,
        status: &str,
        error: Option<&str>,
        on_delta: Option<&AgentDeltaCallback>,
    ) -> Result<usize, StoreError> {
        let norm_turn = turn_id.and_then(non_empty);
        let norm_err = error.and_then(non_empty);

        let (affected, deltas) = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            // 先把匹配子代理的内存流缓冲刷盘
            let flush_ids: Vec<String> = guard
                .streams
                .keys()
                .filter(|(fid, sid)| {
                    if fid != flow_id {
                        return false;
                    }
                    match norm_turn {
                        Some(tid) => guard
                            .runs
                            .get(&(fid.clone(), sid.clone()))
                            .is_none_or(|r| r.parent_turn_id == tid),
                        None => true,
                    }
                })
                .map(|(_, sid)| sid.clone())
                .collect();
            for sid in flush_ids {
                self.flush_subagent_locked(&mut guard, flow_id, &sid)?;
            }

            let affected = self
                .store
                .finalize_orphaned_subagents(flow_id, norm_turn, status, norm_err)?;

            let mut deltas = Vec::new();
            if affected > 0 {
                // 从存储回读权威终态并刷新缓存，确保对内存缓存和前端广播完全一致
                let now = Utc::now().to_rfc3339();
                for ((fid, _), rec) in guard.runs.iter_mut() {
                    if fid != flow_id {
                        continue;
                    }
                    if norm_turn.is_some_and(|tid| rec.parent_turn_id != tid) {
                        continue;
                    }
                    if matches!(rec.status.as_str(), "running" | "waiting") {
                        rec.status = status.to_string();
                        rec.current_action = None;
                        if let Some(e) = norm_err {
                            if rec.error.is_none() {
                                rec.error = Some(e.to_string());
                            }
                        }
                        rec.updated_at = now.clone();
                        if rec.finished_at.is_none() {
                            rec.finished_at = Some(now.clone());
                        }
                        deltas.push(build_lifecycle_delta(
                            flow_id,
                            "orchestrator",
                            "_orchestrator",
                            &rec.runtime_id,
                            rec.model_id.clone(),
                            "finished",
                            None,
                            rec,
                        ));
                    }
                }
            }
            (affected, deltas)
        };

        emit_deltas(on_delta, deltas);
        Ok(affected)
    }

    pub fn list_runs(&self, flow_id: &str) -> Result<Vec<SubagentRunRecord>, StoreError> {
        self.flush_flow(flow_id)?;
        self.store.list_subagent_runs(flow_id)
    }

    fn load_or_cached_run<'a>(
        &self,
        guard: &'a mut TrackerInner,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<Option<&'a mut SubagentRunRecord>, StoreError> {
        let key = (flow_id.to_string(), subagent_id.to_string());
        if !guard.runs.contains_key(&key) {
            if let Some(found) = self
                .store
                .list_subagent_runs(flow_id)?
                .into_iter()
                .find(|r| r.subagent_id == subagent_id)
            {
                guard.runs.insert(key.clone(), found);
            }
        }
        Ok(guard.runs.get_mut(&key))
    }

    fn ensure_run_locked<'a>(
        &self,
        guard: &'a mut TrackerInner,
        ctx: &SubagentEventContext<'_>,
        subagent_id: &str,
        event_turn_id: &str,
    ) -> Result<&'a mut SubagentRunRecord, StoreError> {
        let key = (ctx.flow_id.to_string(), subagent_id.to_string());
        if !guard.runs.contains_key(&key) {
            if let Some(found) = self
                .store
                .list_subagent_runs(ctx.flow_id)?
                .into_iter()
                .find(|r| r.subagent_id == subagent_id)
            {
                guard.runs.insert(key.clone(), found);
            } else {
                let turn_id = non_empty(event_turn_id)
                    .or_else(|| non_empty(ctx.turn_id))
                    .unwrap_or("turn");
                let mut rec = SubagentRunRecord::new_running(
                    subagent_id,
                    ctx.flow_id,
                    turn_id,
                    ctx.runtime_id,
                    "子代理",
                );
                rec.model_id = ctx.model_id.map(ToString::to_string);
                self.store.upsert_subagent_run(&rec)?;
                guard.runs.insert(key.clone(), rec);
            }
        }
        Ok(guard.runs.get_mut(&key).unwrap())
    }

    fn flush_thinking_locked(
        &self,
        guard: &mut TrackerInner,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<(), StoreError> {
        let key = (flow_id.to_string(), subagent_id.to_string());
        let (thinking, rt, model) = {
            let Some(buf) = guard.streams.get_mut(&key) else {
                return Ok(());
            };
            if buf.thinking_buf.is_empty() {
                return Ok(());
            }
            (
                std::mem::take(&mut buf.thinking_buf),
                buf.runtime_id.clone(),
                buf.model_id.clone(),
            )
        };
        let channel = subagent_channel_name(subagent_id);
        let rt_opt = non_empty(&rt);
        self.store.append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: &channel,
            node_key: None,
            attempt: 1,
            role: "thinking",
            runtime_id: rt_opt,
            model_id: model.as_deref(),
            content: &thinking,
            metadata: serde_json::json!({ "subagent_id": subagent_id }),
        })?;
        Ok(())
    }

    fn flush_text_locked(
        &self,
        guard: &mut TrackerInner,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<(), StoreError> {
        let key = (flow_id.to_string(), subagent_id.to_string());
        let (text, rt, model) = {
            let Some(buf) = guard.streams.get_mut(&key) else {
                return Ok(());
            };
            if buf.text_buf.is_empty() {
                return Ok(());
            }
            (
                std::mem::take(&mut buf.text_buf),
                buf.runtime_id.clone(),
                buf.model_id.clone(),
            )
        };
        let channel = subagent_channel_name(subagent_id);
        let rt_opt = non_empty(&rt);
        self.store.append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: &channel,
            node_key: None,
            attempt: 1,
            role: "assistant",
            runtime_id: rt_opt,
            model_id: model.as_deref(),
            content: &text,
            metadata: serde_json::json!({ "subagent_id": subagent_id }),
        })?;
        Ok(())
    }

    fn flush_subagent_locked(
        &self,
        guard: &mut TrackerInner,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<(), StoreError> {
        self.flush_thinking_locked(guard, flow_id, subagent_id)?;
        self.flush_text_locked(guard, flow_id, subagent_id)?;
        Ok(())
    }

    fn handle_subagent_started(
        &self,
        ctx: &SubagentEventContext<'_>,
        ev: &SubagentStartedEvent,
    ) -> Result<Vec<AgentStreamDelta>, StoreError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let now = Utc::now().to_rfc3339();
        let turn_id = non_empty(&ev.turn_id)
            .or_else(|| non_empty(ctx.turn_id))
            .unwrap_or("turn");
        let title = non_empty(&ev.title).unwrap_or("子代理").to_string();
        let mut rec = SubagentRunRecord {
            subagent_id: ev.subagent_id.clone(),
            flow_id: ctx.flow_id.to_string(),
            parent_turn_id: turn_id.to_string(),
            parent_subagent_id: non_empty_opt(ev.parent_subagent_id.as_deref()),
            parent_call_id: non_empty_opt(ev.parent_call_id.as_deref()),
            runtime_id: ctx.runtime_id.to_string(),
            model_id: non_empty_opt(ev.model_id.as_deref())
                .or_else(|| ctx.model_id.map(ToString::to_string)),
            reasoning_effort: non_empty_opt(ev.reasoning_effort.as_deref()),
            title,
            description: non_empty_opt(ev.description.as_deref()),
            role_label: non_empty_opt(ev.role_label.as_deref()),
            status: "running".to_string(),
            current_action: None,
            summary: None,
            error: None,
            input_tokens: 0,
            output_tokens: 0,
            tool_calls_count: 0,
            started_at: now.clone(),
            updated_at: now,
            finished_at: None,
        };

        let replaces_prov = non_empty_opt(ev.replaces_provisional_id.as_deref());
        let action = if let Some(ref prov_id) = replaces_prov {
            // 先把临时子代理内存流缓冲落盘至 subagent:<prov_id>，再由单事务原子迁移到 subagent:<canonical_id>
            self.flush_subagent_locked(&mut guard, ctx.flow_id, prov_id)?;
            let prov_key = (ctx.flow_id.to_string(), prov_id.clone());
            let canon_key = (ctx.flow_id.to_string(), ev.subagent_id.clone());

            if prov_id != &ev.subagent_id {
                if let Some(prov_buf) = guard.streams.remove(&prov_key) {
                    let target_buf = guard.streams.entry(canon_key.clone()).or_default();
                    for (cid, started) in prov_buf.open_tools {
                        target_buf.open_tools.entry(cid).or_insert(started);
                    }
                    if target_buf.runtime_id.is_empty() {
                        target_buf.runtime_id = prov_buf.runtime_id;
                    }
                    if target_buf.model_id.is_none() {
                        target_buf.model_id = prov_buf.model_id;
                    }
                }
                if let Some(prov_rec) = guard.runs.remove(&prov_key) {
                    if rec.runtime_id.is_empty() {
                        rec.runtime_id = prov_rec.runtime_id;
                    }
                    rec.tool_calls_count = rec.tool_calls_count.max(prov_rec.tool_calls_count);
                    rec.input_tokens = rec.input_tokens.max(prov_rec.input_tokens);
                    rec.output_tokens = rec.output_tokens.max(prov_rec.output_tokens);
                    if prov_rec.started_at < rec.started_at {
                        rec.started_at = prov_rec.started_at;
                    }
                }
                // 同步内存缓存中挂在临时 ID 下的嵌套子代理父引用
                for ((fid, sid), child) in guard.runs.iter_mut() {
                    if fid == ctx.flow_id
                        && sid != &ev.subagent_id
                        && child.parent_subagent_id.as_deref() == Some(prov_id.as_str())
                    {
                        child.parent_subagent_id = Some(ev.subagent_id.clone());
                    }
                }
            }

            self.store
                .merge_provisional_subagent(ctx.flow_id, prov_id, &rec)?;
            // 回读事务合并后的权威记录，保证内存缓存与数据库完全一致
            if let Some(authoritative) = self
                .store
                .list_subagent_runs(ctx.flow_id)?
                .into_iter()
                .find(|r| r.subagent_id == ev.subagent_id)
            {
                rec = authoritative;
            }
            guard.runs.insert(canon_key, rec.clone());
            "merged"
        } else {
            let key = (ctx.flow_id.to_string(), ev.subagent_id.clone());
            if let Some(existing) = guard.runs.get(&key) {
                if !existing.started_at.is_empty() && existing.started_at < rec.started_at {
                    rec.started_at = existing.started_at.clone();
                }
                rec.tool_calls_count = rec.tool_calls_count.max(existing.tool_calls_count);
                rec.input_tokens = rec.input_tokens.max(existing.input_tokens);
                rec.output_tokens = rec.output_tokens.max(existing.output_tokens);
                if rec.current_action.is_none() {
                    rec.current_action = existing.current_action.clone();
                }
                if rec.runtime_id.is_empty() {
                    rec.runtime_id = existing.runtime_id.clone();
                }
                if is_terminal_subagent_status(&existing.status) {
                    rec.status = existing.status.clone();
                    rec.finished_at = existing.finished_at.clone();
                }
            }
            self.store.upsert_subagent_run(&rec)?;
            guard.runs.insert(key, rec.clone());
            "started"
        };

        let buf = guard
            .streams
            .entry((ctx.flow_id.to_string(), ev.subagent_id.clone()))
            .or_default();
        if !rec.runtime_id.is_empty() {
            buf.runtime_id = rec.runtime_id.clone();
        }
        if rec.model_id.is_some() {
            buf.model_id = rec.model_id.clone();
        }

        let delta = build_lifecycle_delta(
            ctx.flow_id,
            ctx.channel,
            ctx.node_key,
            ctx.runtime_id,
            rec.model_id.clone(),
            action,
            replaces_prov.as_deref(),
            &rec,
        );
        Ok(vec![delta])
    }

    fn handle_subagent_updated(
        &self,
        ctx: &SubagentEventContext<'_>,
        ev: &SubagentUpdatedEvent,
    ) -> Result<Vec<AgentStreamDelta>, StoreError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let status_str = subagent_status_str(ev.status);
        if is_terminal_subagent_status(status_str) || status_str == "parked" {
            self.flush_subagent_locked(&mut guard, ctx.flow_id, &ev.subagent_id)?;
        }
        let rec = self.ensure_run_locked(&mut guard, ctx, &ev.subagent_id, &ev.turn_id)?;
        let already_terminal = is_terminal_subagent_status(&rec.status);
        // 一旦子代理进入终态（completed / failed / stopped），绝不接受迟到的 running / waiting / parked 倒退更新
        if already_terminal && !is_terminal_subagent_status(status_str) {
            return Ok(Vec::new());
        }
        let now = Utc::now().to_rfc3339();
        if !already_terminal {
            rec.status = status_str.to_string();
        }
        if let Some(title) = non_empty_opt(ev.title.as_deref()) {
            rec.title = title;
        }
        if !already_terminal {
            if let Some(action) = non_empty_opt(ev.current_action.as_deref()) {
                rec.current_action = Some(action);
            } else if status_str == "parked" || is_terminal_subagent_status(status_str) {
                rec.current_action = None;
            }
        }
        if let Some(m) = non_empty_opt(ev.model_id.as_deref()) {
            rec.model_id = Some(m);
        }
        if let Some(e) = non_empty_opt(ev.reasoning_effort.as_deref()) {
            rec.reasoning_effort = Some(e);
        }
        if let Some(inp) = ev.input_tokens {
            rec.input_tokens = rec.input_tokens.max(inp);
        }
        if let Some(out) = ev.output_tokens {
            rec.output_tokens = rec.output_tokens.max(out);
        }
        if let Some(cnt) = ev.tool_calls_count {
            rec.tool_calls_count = rec.tool_calls_count.max(cnt);
        }
        rec.updated_at = now.clone();
        if is_terminal_subagent_status(status_str) && rec.finished_at.is_none() {
            rec.finished_at = Some(now);
        } else if !already_terminal && status_str == "parked" {
            rec.finished_at = None;
        }
        let snapshot = rec.clone();
        self.store.upsert_subagent_run(&snapshot)?;

        let delta = build_lifecycle_delta(
            ctx.flow_id,
            ctx.channel,
            ctx.node_key,
            ctx.runtime_id,
            snapshot.model_id.clone(),
            "updated",
            None,
            &snapshot,
        );
        Ok(vec![delta])
    }

    fn handle_subagent_finished(
        &self,
        ctx: &SubagentEventContext<'_>,
        ev: &SubagentFinishedEvent,
    ) -> Result<Vec<AgentStreamDelta>, StoreError> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.flush_subagent_locked(&mut guard, ctx.flow_id, &ev.subagent_id)?;

        let rec = self.ensure_run_locked(&mut guard, ctx, &ev.subagent_id, &ev.turn_id)?;
        let already_terminal = is_terminal_subagent_status(&rec.status);
        let now = Utc::now().to_rfc3339();
        let raw_status = subagent_status_str(ev.status);
        let final_status = match raw_status {
            "completed" | "failed" | "stopped" | "parked" => raw_status,
            _ => {
                if ev.error.as_deref().and_then(non_empty).is_some() {
                    "failed"
                } else {
                    "completed"
                }
            }
        };
        // 终态单调性守卫：已处于 completed / failed / stopped 的记录不得被迟到的 SubagentFinished 覆写状态、摘要/错误或重复发出完成事件
        if !already_terminal {
            rec.status = final_status.to_string();
            rec.current_action = None;
            if let Some(s) = non_empty_opt(ev.summary.as_deref()) {
                rec.summary = Some(s);
            }
            if let Some(e) = non_empty_opt(ev.error.as_deref()) {
                rec.error = Some(e);
            }
            if final_status == "parked" {
                rec.finished_at = None;
            } else if rec.finished_at.is_none() {
                rec.finished_at = Some(now.clone());
            }
        }
        if let Some(inp) = ev.input_tokens {
            rec.input_tokens = rec.input_tokens.max(inp);
        }
        if let Some(out) = ev.output_tokens {
            rec.output_tokens = rec.output_tokens.max(out);
        }
        if let Some(cnt) = ev.tool_calls_count {
            rec.tool_calls_count = rec.tool_calls_count.max(cnt);
        }
        rec.updated_at = now;
        let snapshot = rec.clone();
        self.store.upsert_subagent_run(&snapshot)?;

        if already_terminal {
            return Ok(Vec::new());
        }

        let delta = build_lifecycle_delta(
            ctx.flow_id,
            ctx.channel,
            ctx.node_key,
            ctx.runtime_id,
            snapshot.model_id.clone(),
            "finished",
            None,
            &snapshot,
        );
        Ok(vec![delta])
    }

    fn handle_child_text_chunk(
        &self,
        ctx: &SubagentEventContext<'_>,
        chunk: &TextChunkEvent,
        is_thinking: bool,
    ) -> Result<Vec<AgentStreamDelta>, StoreError> {
        let Some(sid) = chunk.subagent_id.as_deref().and_then(non_empty) else {
            return Ok(Vec::new());
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (rt_id, model_id) = {
            let rec = self.ensure_run_locked(&mut guard, ctx, sid, &chunk.turn_id)?;
            (
                if !ctx.runtime_id.is_empty() {
                    ctx.runtime_id.to_string()
                } else {
                    rec.runtime_id.clone()
                },
                rec.model_id
                    .clone()
                    .or_else(|| ctx.model_id.map(ToString::to_string)),
            )
        };
        // 角色切换边界先把另一类缓冲刷盘，确保时间线顺序精确还原
        if is_thinking {
            self.flush_text_locked(&mut guard, ctx.flow_id, sid)?;
        } else {
            self.flush_thinking_locked(&mut guard, ctx.flow_id, sid)?;
        }
        let buf = guard
            .streams
            .entry((ctx.flow_id.to_string(), sid.to_string()))
            .or_default();
        buf.runtime_id = rt_id.clone();
        buf.model_id = model_id.clone();
        if is_thinking {
            buf.thinking_buf.push_str(&chunk.delta);
        } else {
            buf.text_buf.push_str(&chunk.delta);
        }

        let delta = AgentStreamDelta {
            flow_id: ctx.flow_id.to_string(),
            channel: subagent_channel_name(sid),
            node_key: if ctx.node_key.is_empty() {
                "_orchestrator".to_string()
            } else {
                ctx.node_key.to_string()
            },
            role: if is_thinking { "thinking" } else { "assistant" }.to_string(),
            runtime_id: rt_id,
            model_id,
            call_id: None,
            tool_name: None,
            tool_input: None,
            is_error: None,
            content: chunk.delta.clone(),
            subagent_id: Some(sid.to_string()),
        };
        Ok(vec![delta])
    }

    fn handle_child_tool_started(
        &self,
        ctx: &SubagentEventContext<'_>,
        ev: &ToolStartedEvent,
    ) -> Result<Vec<AgentStreamDelta>, StoreError> {
        let Some(sid) = ev.subagent_id.as_deref().and_then(non_empty) else {
            return Ok(Vec::new());
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.flush_subagent_locked(&mut guard, ctx.flow_id, sid)?;

        let (kind, title, target_str, input_str) = parse_tool_spec(&ev.spec_json);
        let display_target = target_str
            .clone()
            .unwrap_or_else(|| ev.spec_json.clone());

        let (snapshot, is_terminal) = {
            let rec = self.ensure_run_locked(&mut guard, ctx, sid, &ev.turn_id)?;
            let terminal = is_terminal_subagent_status(&rec.status);
            // 已终态子代理不再递增 tool_calls_count 或覆盖 current_action，防止迟到工具帧污染卡片终态
            if !terminal {
                rec.tool_calls_count = rec.tool_calls_count.saturating_add(1);
                rec.current_action = Some(title.clone());
                rec.updated_at = Utc::now().to_rfc3339();
                self.store.upsert_subagent_run(rec)?;
            }
            (rec.clone(), terminal)
        };

        let rt_id = if !ctx.runtime_id.is_empty() {
            ctx.runtime_id.to_string()
        } else {
            snapshot.runtime_id.clone()
        };
        let model_id = snapshot
            .model_id
            .clone()
            .or_else(|| ctx.model_id.map(ToString::to_string));

        let buf = guard
            .streams
            .entry((ctx.flow_id.to_string(), sid.to_string()))
            .or_default();
        buf.runtime_id = rt_id.clone();
        buf.model_id = model_id.clone();
        buf.open_tools.insert(ev.call_id.clone(), Instant::now());

        let channel = subagent_channel_name(sid);
        self.store.append_transcript_item(&NewTranscriptItem {
            flow_id: ctx.flow_id,
            channel: &channel,
            node_key: None,
            attempt: 1,
            role: "tool_call",
            runtime_id: non_empty(&rt_id),
            model_id: model_id.as_deref(),
            content: &display_target,
            metadata: serde_json::json!({
                "subagent_id": sid,
                "call_id": ev.call_id,
                "kind": kind,
                "tool_name": title,
                "target": target_str,
                "input": input_str,
                "spec_json": ev.spec_json,
            }),
        })?;

        let tool_delta = AgentStreamDelta {
            flow_id: ctx.flow_id.to_string(),
            channel,
            node_key: if ctx.node_key.is_empty() {
                "_orchestrator".to_string()
            } else {
                ctx.node_key.to_string()
            },
            role: "tool_call".to_string(),
            runtime_id: rt_id.clone(),
            model_id: model_id.clone(),
            call_id: Some(ev.call_id.clone()),
            tool_name: Some(title),
            tool_input: input_str,
            is_error: None,
            content: display_target,
            subagent_id: Some(sid.to_string()),
        };
        if is_terminal {
            Ok(vec![tool_delta])
        } else {
            let lifecycle_delta = build_lifecycle_delta(
                ctx.flow_id,
                ctx.channel,
                ctx.node_key,
                &rt_id,
                model_id,
                "updated",
                None,
                &snapshot,
            );
            Ok(vec![tool_delta, lifecycle_delta])
        }
    }

    fn handle_child_tool_finished(
        &self,
        ctx: &SubagentEventContext<'_>,
        ev: &ToolFinishedEvent,
    ) -> Result<Vec<AgentStreamDelta>, StoreError> {
        let Some(sid) = ev.subagent_id.as_deref().and_then(non_empty) else {
            return Ok(Vec::new());
        };
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let (rt_id, model_id) = {
            let rec = self.ensure_run_locked(&mut guard, ctx, sid, &ev.turn_id)?;
            (
                if !ctx.runtime_id.is_empty() {
                    ctx.runtime_id.to_string()
                } else {
                    rec.runtime_id.clone()
                },
                rec.model_id
                    .clone()
                    .or_else(|| ctx.model_id.map(ToString::to_string)),
            )
        };
        let duration_ms = guard
            .streams
            .get_mut(&(ctx.flow_id.to_string(), sid.to_string()))
            .and_then(|b| b.open_tools.remove(&ev.call_id))
            .map(|st| st.elapsed().as_millis() as u64);

        let channel = subagent_channel_name(sid);
        self.store.append_transcript_item(&NewTranscriptItem {
            flow_id: ctx.flow_id,
            channel: &channel,
            node_key: None,
            attempt: 1,
            role: "tool_result",
            runtime_id: non_empty(&rt_id),
            model_id: model_id.as_deref(),
            content: &ev.output,
            metadata: serde_json::json!({
                "subagent_id": sid,
                "call_id": ev.call_id,
                "is_error": ev.is_error,
                "duration_ms": duration_ms,
            }),
        })?;

        let delta = AgentStreamDelta {
            flow_id: ctx.flow_id.to_string(),
            channel,
            node_key: if ctx.node_key.is_empty() {
                "_orchestrator".to_string()
            } else {
                ctx.node_key.to_string()
            },
            role: "tool_result".to_string(),
            runtime_id: rt_id,
            model_id,
            call_id: Some(ev.call_id.clone()),
            tool_name: None,
            tool_input: None,
            is_error: Some(ev.is_error),
            content: ev.output.clone(),
            subagent_id: Some(sid.to_string()),
        };
        Ok(vec![delta])
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex as StdMutex};

    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        SubagentFinishedEvent, SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent,
        TextChunkEvent, ToolFinishedEvent, ToolStartedEvent, TurnTerminalEvent,
    };
    use zf_engine::ApprovalHub;
    use zf_store::{FlowRecord, NewTranscriptItem, Store, WorkspaceRecord};

    use crate::orchestrator::AgentStreamDelta;
    use crate::permission_gateway::{
        GatewayPermissionRequest, GatewaySessionKind, PermissionGateway, PermissionRequestSource,
    };

    fn setup_store() -> (tempfile::TempDir, Store, String) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("zf.db")).unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        let ws = WorkspaceRecord {
            id: "ws-1".into(),
            name: "ws".into(),
            root_path: dir.path().display().to_string(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 3,
            skills: Vec::new(),
            mcps: Vec::new(),
            hooks: Vec::new(),
            cli_tools: Vec::new(),
            env: std::collections::BTreeMap::new(),
            worktree_config: Default::default(),
            created_at: now.clone(),
        };
        store.upsert_workspace(&ws).unwrap();
        let flow_id = "flow-sub-1".to_string();
        store
            .insert_flow(&FlowRecord {
                flow_id: flow_id.clone(),
                workspace_id: "ws-1".into(),
                workflow_id: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_ID.into(),
                workflow_name: "对话".into(),
                workflow_version: "1".into(),
                status: "running".into(),
                workflow_yaml: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_YAML.into(),
                inputs_json: "{}".into(),
                created_at: now.clone(),
                updated_at: now,
                ..Default::default()
            })
            .unwrap();
        (dir, store, flow_id)
    }

    #[test]
    fn routes_subagent_stream_to_isolated_channel_without_polluting_orchestrator() {
        let (_dir, store, flow_id) = setup_store();
        store
            .append_transcript_item(&NewTranscriptItem {
                flow_id: &flow_id,
                channel: "orchestrator",
                node_key: None,
                attempt: 1,
                role: "human",
                runtime_id: Some("claude-code"),
                model_id: None,
                content: "帮我分析代码",
                metadata: serde_json::json!({}),
            })
            .unwrap();

        let tracker = SubagentTracker::new(store.clone());
        let deltas: Arc<StdMutex<Vec<AgentStreamDelta>>> = Arc::new(StdMutex::new(Vec::new()));
        let deltas_cb = Arc::clone(&deltas);
        let cb: AgentDeltaCallback = Arc::new(move |d| {
            deltas_cb.lock().unwrap().push(d);
        });
        let ctx = SubagentEventContext {
            flow_id: &flow_id,
            channel: "orchestrator",
            node_key: "_orchestrator",
            turn_id: "turn-1",
            runtime_id: "claude-code",
            model_id: Some("claude-sonnet-4-5"),
            session_generation: Some(1),
            on_delta: Some(&cb),
        };

        assert!(tracker
            .handle_event_with_context(
                &ctx,
                "turn-1",
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "sub-1".into(),
                    turn_id: "turn-1".into(),
                    parent_subagent_id: None,
                    parent_call_id: Some("call-agent-1".into()),
                    title: "检索架构文档".into(),
                    description: Some("分析模块边界".into()),
                    role_label: Some("Explore".into()),
                    model_id: Some("claude-haiku-4-5".into()),
                    reasoning_effort: Some("medium".into()),
                    replaces_provisional_id: None,
                }),
            )
            .unwrap());

        assert!(tracker
            .handle_event_with_context(
                &ctx,
                "turn-1",
                &AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("sub-1".into()),
                    call_id: "tc-1".into(),
                    spec_json: r#"{"tool":"Read","path":"src/lib.rs"}"#.into(),
                }),
            )
            .unwrap());

        assert!(tracker
            .handle_event_with_context(
                &ctx,
                "turn-1",
                &AgentEvent::ToolFinished(ToolFinishedEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("sub-1".into()),
                    call_id: "tc-1".into(),
                    is_error: false,
                    output: "pub mod tracker;".into(),
                }),
            )
            .unwrap());

        assert!(tracker
            .handle_event_with_context(
                &ctx,
                "turn-1",
                &AgentEvent::ThinkingDelta(TextChunkEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("sub-1".into()),
                    delta: "先确认入口结构".into(),
                }),
            )
            .unwrap());

        assert!(tracker
            .handle_event_with_context(
                &ctx,
                "turn-1",
                &AgentEvent::TextDelta(TextChunkEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("sub-1".into()),
                    delta: "已完成分析".into(),
                }),
            )
            .unwrap());

        assert!(tracker
            .handle_event_with_context(
                &ctx,
                "turn-1",
                &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: "sub-1".into(),
                    turn_id: "turn-1".into(),
                    status: SubagentStatus::Completed,
                    summary: Some("结构清晰".into()),
                    error: None,
                    input_tokens: Some(1200),
                    output_tokens: Some(300),
                    tool_calls_count: Some(1),
                }),
            )
            .unwrap());

        // 1. subagent_runs 聚合计数与状态精确落库
        let runs = store.list_subagent_runs(&flow_id).unwrap();
        assert_eq!(runs.len(), 1);
        let run = &runs[0];
        assert_eq!(run.subagent_id, "sub-1");
        assert_eq!(run.status, "completed");
        assert_eq!(run.tool_calls_count, 1);
        assert_eq!(run.input_tokens, 1200);
        assert_eq!(run.output_tokens, 300);
        assert_eq!(run.summary.as_deref(), Some("结构清晰"));
        assert!(run.finished_at.is_some());

        // 2. 子流完整落盘到 channel="subagent:sub-1"
        let sub_items = store
            .list_transcript_items(&flow_id, Some("subagent:sub-1"), None)
            .unwrap();
        let roles: Vec<&str> = sub_items.iter().map(|i| i.role.as_str()).collect();
        assert!(roles.contains(&"tool_call"), "缺少 tool_call: {roles:?}");
        assert!(roles.contains(&"tool_result"), "缺少 tool_result: {roles:?}");
        assert!(roles.contains(&"thinking"), "缺少 thinking: {roles:?}");
        assert!(roles.contains(&"assistant"), "缺少 assistant: {roles:?}");

        // 3. 主 channel="orchestrator" 零污染（仍只有初始 human 一条）
        let main_items = store
            .list_transcript_items(&flow_id, Some("orchestrator"), None)
            .unwrap();
        assert_eq!(main_items.len(), 1);
        assert_eq!(main_items[0].role, "human");

        // 4. 实时增量携带 subagent_id 且发射了 subagent_lifecycle 事件
        let emitted = deltas.lock().unwrap();
        assert!(emitted.iter().any(|d| d.role == "subagent_lifecycle"
            && d.subagent_id.as_deref() == Some("sub-1")
            && d.content.contains("sub-1")));
        assert!(emitted.iter().any(|d| d.role == "thinking"
            && d.channel == "subagent:sub-1"
            && d.subagent_id.as_deref() == Some("sub-1")));
    }

    #[test]
    fn merges_provisional_subagent_in_place_including_transcript_and_counts() {
        let (_dir, store, flow_id) = setup_store();
        let tracker = SubagentTracker::new(store.clone());

        // 乱序帧先于规范 SubagentStarted 到达（先有临时 ID 的工具与思考）
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "prov-42".into(),
                    turn_id: "turn-1".into(),
                    parent_subagent_id: None,
                    parent_call_id: Some("call-42".into()),
                    title: "临时子代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap();
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("prov-42".into()),
                    call_id: "tc-prov-1".into(),
                    spec_json: r#"{"tool":"Grep","pattern":"Subagent"}"#.into(),
                }),
            )
            .unwrap();
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::ThinkingDelta(TextChunkEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("prov-42".into()),
                    delta: "临时思考内容".into(),
                }),
            )
            .unwrap();

        // 规范 ID 到达并替换 prov-42
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "canon-42".into(),
                    turn_id: "turn-1".into(),
                    parent_subagent_id: None,
                    parent_call_id: Some("call-42".into()),
                    title: "代码安全审查".into(),
                    description: Some("检查权限边界".into()),
                    role_label: Some("reviewer".into()),
                    model_id: Some("claude-sonnet-4-5".into()),
                    reasoning_effort: Some("high".into()),
                    replaces_provisional_id: Some("prov-42".into()),
                }),
            )
            .unwrap();

        let runs = store.list_subagent_runs(&flow_id).unwrap();
        assert_eq!(runs.len(), 1, "临时子代理应被原地合并删除: {runs:?}");
        assert_eq!(runs[0].subagent_id, "canon-42");
        assert_eq!(runs[0].title, "代码安全审查");
        assert_eq!(runs[0].tool_calls_count, 1, "合并后应保留临时期的工具计数");

        // 临时通道应已迁移清空，全部记录归入 canon-42 通道
        assert!(store
            .list_transcript_items(&flow_id, Some("subagent:prov-42"), None)
            .unwrap()
            .is_empty());
        let canon_items = store
            .list_transcript_items(&flow_id, Some("subagent:canon-42"), None)
            .unwrap();
        assert!(canon_items.iter().any(|i| i.role == "tool_call"));
        assert!(canon_items
            .iter()
            .any(|i| i.role == "thinking" && i.content.contains("临时思考内容")));
    }

    #[tokio::test]
    async fn session_ended_crash_withdraws_pending_approvals_and_finalizes_non_parked_subagents() {
        let (dir, store, flow_id) = setup_store();
        let hub = ApprovalHub::new(store.clone());
        let gateway = Arc::new(PermissionGateway::new(store.clone(), hub));
        let tracker =
            SubagentTracker::new(store.clone()).with_permission_gateway(Arc::clone(&gateway));

        let ctx = SubagentEventContext {
            flow_id: &flow_id,
            channel: "orchestrator",
            node_key: "_orchestrator",
            turn_id: "turn-crash",
            runtime_id: "claude-code",
            model_id: None,
            session_generation: Some(7),
            on_delta: None,
        };

        // 1. 启动两个子代理：一个保持 running，一个进入 parked
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-crash",
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "sub-running".into(),
                    turn_id: "turn-crash".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: "运行中子代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap();
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-crash",
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "sub-parked".into(),
                    turn_id: "turn-crash".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: "停泊常驻子代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap();
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-crash",
                &AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                    subagent_id: "sub-parked".into(),
                    turn_id: "turn-crash".into(),
                    status: SubagentStatus::Parked,
                    title: None,
                    current_action: None,
                    model_id: None,
                    reasoning_effort: None,
                    input_tokens: None,
                    output_tokens: None,
                    tool_calls_count: None,
                }),
            )
            .unwrap();

        // 2. 在 generation=7 上挂起一条待审权限卡（事件驱动等待卡片就绪，无 sleep）
        let (opened_tx, opened_rx) = tokio::sync::oneshot::channel();
        let opened_tx_slot = Arc::new(StdMutex::new(Some(opened_tx)));
        let gw_wait = Arc::clone(&gateway);
        let fid_wait = flow_id.clone();
        let ws_root: PathBuf = dir.path().to_path_buf();
        let wait_handle = tokio::spawn(async move {
            let req = GatewayPermissionRequest {
                flow_id: fid_wait,
                node_key: "_orchestrator".into(),
                source: PermissionRequestSource::NativeCallback,
                session_kind: GatewaySessionKind::PlainChat,
                permission_rank: 1,
                is_plan_mode: false,
                workspace_root: ws_root,
                workflow_lock: None,
                request_id: Some("req-crash-1".into()),
                turn_id: Some("turn-crash".into()),
                session_generation: Some(7),
                resume_session_id: None,
                subagent_id: Some("sub-running".into()),
                subagent_title: Some("运行中子代理".into()),
                tool_name: "Bash".into(),
                tool_kind: "bash".into(),
                title: "执行构建".into(),
                arguments_json: r#"{"command":"cargo check"}"#.into(),
                command: Some("cargo check".into()),
                target_paths: Vec::new(),
                plan_markdown: None,
                reason: None,
                resource_override: None,
                headless: false,
                force_human_approval: false,
                bypass_session_grants: false,
            };
            let on_opened = move |summary: &crate::permission_gateway::PendingPermissionSummary| {
                if let Some(tx) = opened_tx_slot.lock().unwrap().take() {
                    let _ = tx.send(summary.approval_id.clone());
                }
            };
            gw_wait
                .evaluate_and_wait_with_notifier(req, Some(&on_opened))
                .await
        });

        let approval_id = opened_rx.await.unwrap();
        assert_eq!(gateway.list_pending(&flow_id).len(), 1);

        // 3. 收到 SessionEnded(Some("crash"))
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-crash",
                &AgentEvent::SessionEnded(Some("crash".into())),
            )
            .unwrap();

        // 挂起审批卡应立即同步撤回，且等待方收到 Cancel
        assert!(gateway.list_pending(&flow_id).is_empty());
        let outcome = wait_handle.await.unwrap();
        assert!(matches!(
            outcome,
            crate::permission_gateway::PermissionGatewayOutcome::Cancel { .. }
        ));
        let rec = store.get_approval(&approval_id).unwrap();
        assert_eq!(rec.status, zf_contracts::model::ApprovalStatus::Cancelled);

        // 非 parked 子代理收口为 failed，parked 子代理完好保留
        let runs = store.list_subagent_runs(&flow_id).unwrap();
        let running_rec = runs.iter().find(|r| r.subagent_id == "sub-running").unwrap();
        let parked_rec = runs.iter().find(|r| r.subagent_id == "sub-parked").unwrap();
        assert_eq!(running_rec.status, "failed");
        assert_eq!(running_rec.error.as_deref(), Some("crash"));
        assert_eq!(parked_rec.status, "parked");
        assert!(parked_rec.finished_at.is_none());
    }

    #[test]
    fn approval_waiting_toggle_and_turn_completion_preserve_parked_and_terminal_states() {
        let (_dir, store, flow_id) = setup_store();
        let tracker = SubagentTracker::new(store.clone());

        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "sub-wait".into(),
                    turn_id: "turn-9".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: "待审批子代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap();

        assert!(tracker
            .mark_waiting_for_approval(&flow_id, "sub-wait", Some("确认 Bash 命令"), None)
            .unwrap());
        assert_eq!(
            store.list_subagent_runs(&flow_id).unwrap()[0].status,
            "waiting"
        );
        assert!(tracker
            .restore_running_after_approval(&flow_id, "sub-wait", None)
            .unwrap());
        assert_eq!(
            store.list_subagent_runs(&flow_id).unwrap()[0].status,
            "running"
        );

        // 回合完成时，未显式结束的 running 子代理确定性收口为 stopped，不再回退
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::TurnCompleted(TurnTerminalEvent {
                    turn_id: "turn-9".into(),
                    summary: Some("完成".into()),
                    error: None,
                    interrupted: false,
                }),
            )
            .unwrap();
        assert_eq!(
            store.list_subagent_runs(&flow_id).unwrap()[0].status,
            "stopped"
        );
        assert!(!tracker
            .restore_running_after_approval(&flow_id, "sub-wait", None)
            .unwrap());
    }

    #[test]
    fn out_of_order_tool_before_started_and_nested_child_reparent_on_provisional_merge() {
        let (_dir, store, flow_id) = setup_store();
        let tracker = SubagentTracker::new(store.clone());

        // 1. 极端乱序：先收到 prov-p 的工具事件（尚无 SubagentStarted），再收到挂在 prov-p 下的嵌套子代理 child-1
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: "turn-ooo".into(),
                    subagent_id: Some("prov-p".into()),
                    call_id: "tc-ooo".into(),
                    spec_json: r#"{"tool":"Read","path":"Cargo.toml"}"#.into(),
                }),
            )
            .unwrap();
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "child-1".into(),
                    turn_id: "turn-ooo".into(),
                    parent_subagent_id: Some("prov-p".into()),
                    parent_call_id: None,
                    title: "嵌套孙代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap();

        // 2. 规范父子代理到达并替换 prov-p
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "canon-p".into(),
                    turn_id: "turn-ooo".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: "规范父代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: Some("prov-p".into()),
                }),
            )
            .unwrap();

        let runs = store.list_subagent_runs(&flow_id).unwrap();
        assert_eq!(runs.len(), 2);
        let parent = runs.iter().find(|r| r.subagent_id == "canon-p").unwrap();
        let child = runs.iter().find(|r| r.subagent_id == "child-1").unwrap();
        assert_eq!(parent.tool_calls_count, 1);
        assert_eq!(child.parent_subagent_id.as_deref(), Some("canon-p"));
        assert!(store
            .list_transcript_items(&flow_id, Some("subagent:prov-p"), None)
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .list_transcript_items(&flow_id, Some("subagent:canon-p"), None)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn drops_mismatched_turn_events_and_never_downgrades_terminal_subagent() {
        let (_dir, store, flow_id) = setup_store();
        let tracker = SubagentTracker::new(store.clone());
        let ctx = SubagentEventContext {
            flow_id: &flow_id,
            channel: "orchestrator",
            node_key: "_orchestrator",
            turn_id: "turn-2",
            runtime_id: "claude-code",
            model_id: None,
            session_generation: Some(1),
            on_delta: None,
        };

        // 1. 携带不同 turn_id 的陈旧事件必须全部被丢弃，不创建任何记录
        assert!(!tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "sub-stale".into(),
                    turn_id: "turn-1".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: "陈旧子代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap());
        assert!(!tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("sub-stale".into()),
                    call_id: "tc-stale".into(),
                    spec_json: r#"{"tool":"Read","path":"a.rs"}"#.into(),
                }),
            )
            .unwrap());
        assert!(!tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::TextDelta(TextChunkEvent {
                    turn_id: "turn-1".into(),
                    subagent_id: Some("sub-stale".into()),
                    delta: "stale".into(),
                }),
            )
            .unwrap());
        assert!(store.list_subagent_runs(&flow_id).unwrap().is_empty());

        // 2. 正常启动并结束 sub-term
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "sub-term".into(),
                    turn_id: "turn-2".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: "终态子代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap();
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: "turn-2".into(),
                    subagent_id: Some("sub-term".into()),
                    call_id: "tc-1".into(),
                    spec_json: r#"{"tool":"Read","path":"lib.rs"}"#.into(),
                }),
            )
            .unwrap();
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: "sub-term".into(),
                    turn_id: "turn-2".into(),
                    status: SubagentStatus::Completed,
                    summary: Some("done".into()),
                    error: None,
                    input_tokens: None,
                    output_tokens: None,
                    tool_calls_count: Some(1),
                }),
            )
            .unwrap();

        // 3. 终态后到达迟到的 Running / Waiting 更新及 ToolStarted，不得倒退状态或递增工具数/覆盖 current_action
        let upd_running = tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                    subagent_id: "sub-term".into(),
                    turn_id: "turn-2".into(),
                    status: SubagentStatus::Running,
                    title: None,
                    current_action: Some("迟到动作".into()),
                    model_id: None,
                    reasoning_effort: None,
                    input_tokens: None,
                    output_tokens: None,
                    tool_calls_count: Some(9),
                }),
            )
            .unwrap();
        assert!(upd_running);
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                    subagent_id: "sub-term".into(),
                    turn_id: "turn-2".into(),
                    status: SubagentStatus::Waiting,
                    title: None,
                    current_action: Some("迟到等待".into()),
                    model_id: None,
                    reasoning_effort: None,
                    input_tokens: None,
                    output_tokens: None,
                    tool_calls_count: None,
                }),
            )
            .unwrap();
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-2",
                &AgentEvent::ToolStarted(ToolStartedEvent {
                    turn_id: "turn-2".into(),
                    subagent_id: Some("sub-term".into()),
                    call_id: "tc-late".into(),
                    spec_json: r#"{"tool":"Bash","command":"echo late"}"#.into(),
                }),
            )
            .unwrap();

        let run = store
            .list_subagent_runs(&flow_id)
            .unwrap()
            .into_iter()
            .find(|r| r.subagent_id == "sub-term")
            .unwrap();
        assert_eq!(run.status, "completed");
        assert_eq!(run.tool_calls_count, 1);
        assert_eq!(run.current_action, None);
    }

    #[test]
    fn subagent_finished_preserves_terminal_status_and_finished_at() {
        let (_dir, store, flow_id) = setup_store();
        let tracker = SubagentTracker::new(store.clone());

        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: "sub-mono".into(),
                    turn_id: "turn-mono".into(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: "可停止子代理".into(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }),
            )
            .unwrap();

        // 1. 用户手动停止子代理进入终态 stopped 并落盘 finished_at
        tracker
            .handle_event(
                &flow_id,
                &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: "sub-mono".into(),
                    turn_id: "turn-mono".into(),
                    status: SubagentStatus::Stopped,
                    summary: None,
                    error: None,
                    input_tokens: Some(10),
                    output_tokens: Some(5),
                    tool_calls_count: Some(2),
                }),
            )
            .unwrap();
        let stopped_rec = store
            .list_subagent_runs(&flow_id)
            .unwrap()
            .into_iter()
            .find(|r| r.subagent_id == "sub-mono")
            .unwrap();
        assert_eq!(stopped_rec.status, "stopped");
        let original_finished_at = stopped_rec
            .finished_at
            .clone()
            .expect("stopped 终态必须记录 finished_at");

        // 2. 迟到的 SubagentFinished(Completed) 与 SubagentFinished(Parked) 均不得覆写 status / summary / finished_at，也不得重复发出 finished 增量
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<AgentStreamDelta>::new()));
        let captured_clone = captured.clone();
        let on_delta_cb: std::sync::Arc<dyn Fn(AgentStreamDelta) + Send + Sync> =
            std::sync::Arc::new(move |d: AgentStreamDelta| {
                captured_clone.lock().unwrap().push(d);
            });
        let ctx = SubagentEventContext {
            flow_id: &flow_id,
            channel: "orchestrator",
            node_key: "_orchestrator",
            turn_id: "turn-mono",
            runtime_id: "claude-code",
            model_id: None,
            session_generation: None,
            on_delta: Some(&on_delta_cb),
        };
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-mono",
                &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: "sub-mono".into(),
                    turn_id: "turn-mono".into(),
                    status: SubagentStatus::Completed,
                    summary: Some("迟到完成摘要".into()),
                    error: Some("迟到错误".into()),
                    input_tokens: Some(20),
                    output_tokens: Some(10),
                    tool_calls_count: Some(3),
                }),
            )
            .unwrap();
        tracker
            .handle_event_with_context(
                &ctx,
                "turn-mono",
                &AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: "sub-mono".into(),
                    turn_id: "turn-mono".into(),
                    status: SubagentStatus::Parked,
                    summary: None,
                    error: None,
                    input_tokens: None,
                    output_tokens: None,
                    tool_calls_count: None,
                }),
            )
            .unwrap();
        assert!(
            captured.lock().unwrap().is_empty(),
            "终态记录收到迟到 SubagentFinished 不得重复发射 finished delta"
        );

        let after_rec = store
            .list_subagent_runs(&flow_id)
            .unwrap()
            .into_iter()
            .find(|r| r.subagent_id == "sub-mono")
            .unwrap();
        assert_eq!(
            after_rec.status, "stopped",
            "已停止子代理不得被迟到的 Completed/Parked 完成帧覆盖或复活"
        );
        assert_eq!(
            after_rec.finished_at.as_deref(),
            Some(original_finished_at.as_str()),
            "终态 finished_at 必须保持单调不可重置"
        );
        assert!(
            after_rec.summary.is_none() && after_rec.error.is_none(),
            "终态记录不得被迟到帧覆写 summary 或 error"
        );
    }
}

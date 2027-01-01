//! OpenAI Codex 嵌套 Subagent 状态追踪：
//! 监听 `collabAgentToolCall` 与非主 `threadId` 事件流，维护 `parent_thread_id -> child_thread_id`
//! 归属（8 层防环）、重复唤醒计数、乱序临时 ID 原地合并（`replaces_provisional_id`）及轮次孤儿收口。

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, SubagentFinishedEvent, SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent,
};

/// 嵌套 Subagent 最大父子链深度（防自环与防递归失控）。
pub const MAX_SUBAGENT_NESTING_DEPTH: usize = 8;

/// `collabAgentToolCall` 条目的生命周期阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollabPhase {
    Started,
    Updated,
    Completed,
}

#[derive(Debug, Clone)]
struct TrackedCodexSubagent {
    status: SubagentStatus,
    turn_id: String,
    parent_subagent_id: Option<String>,
    tool_calls_count: u32,
    wake_count: u32,
}

/// 跟踪单条 Codex 会话下的所有嵌套 Subagent（`collabAgentToolCall` + 非主 `threadId`）。
#[derive(Debug)]
pub struct CodexSubagentTracker {
    primary_thread_id: String,
    entries: HashMap<String, TrackedCodexSubagent>,
    /// `collab item.id` -> 尚未获得规范 child threadId 时生成的临时 `prov-<call_id>`
    provisional_by_call_id: HashMap<String, String>,
    /// 已替换合并的 `prov_id` -> 规范 `child_thread_id`
    replaced_provisional_to_canonical: HashMap<String, String>,
    /// 子线程当前活跃的 Codex `turnId`（供 `stop_subagent` 发送 `turn/interrupt`）
    child_active_turn_id: HashMap<String, String>,
}

fn is_terminal(status: SubagentStatus) -> bool {
    matches!(
        status,
        SubagentStatus::Completed | SubagentStatus::Failed | SubagentStatus::Stopped
    )
}

fn parse_agent_status(raw: Option<&str>) -> SubagentStatus {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "waiting" | "waiting_permission" | "waiting_input" | "blocked" => SubagentStatus::Waiting,
        "parked" | "idle" | "sleeping" | "background" => SubagentStatus::Parked,
        "completed" | "complete" | "done" | "succeeded" | "success" => SubagentStatus::Completed,
        "errored" | "failed" | "fail" | "error" | "notfound" => SubagentStatus::Failed,
        "shutdown" | "closed" | "stopped" | "cancelled" | "canceled" | "interrupted" => {
            SubagentStatus::Stopped
        }
        _ => SubagentStatus::Running,
    }
}

fn pick_str<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = val
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

fn extract_receiver_thread_ids(item: &Value) -> Vec<String> {
    let mut ids = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !ids.iter().any(|x| x == trimmed) {
            ids.push(trimmed.to_string());
        }
    };

    if let Some(arr) = item
        .get("receiverThreadIds")
        .or_else(|| item.get("receiver_thread_ids"))
        .and_then(Value::as_array)
    {
        for v in arr {
            if let Some(s) = v.as_str() {
                push(s);
            }
        }
    }
    for key in [
        "receiverThreadId",
        "receiver_thread_id",
        "childThreadId",
        "child_thread_id",
        "agentThreadId",
        "agent_thread_id",
        "targetThreadId",
    ] {
        if let Some(s) = item.get(key).and_then(Value::as_str) {
            push(s);
        }
    }
    if let Some(states) = item
        .get("agentsStates")
        .or_else(|| item.get("agents_states"))
        .and_then(Value::as_object)
    {
        for k in states.keys() {
            push(k);
        }
    }
    ids
}

impl CodexSubagentTracker {
    pub fn new(primary_thread_id: String) -> Self {
        Self {
            primary_thread_id,
            entries: HashMap::new(),
            provisional_by_call_id: HashMap::new(),
            replaced_provisional_to_canonical: HashMap::new(),
            child_active_turn_id: HashMap::new(),
        }
    }

    /// 判断给定 `thread_id` 是否属于子代理线程（非空且不等于主线程）。
    pub fn is_child_thread(&self, thread_id: &str) -> bool {
        let trimmed = thread_id.trim();
        !trimmed.is_empty() && trimmed != self.primary_thread_id
    }

    /// 是否持有处于 `Parked` 停泊态的后台子代理。
    pub fn has_parked_subagents(&self) -> bool {
        self.entries
            .values()
            .any(|e| e.status == SubagentStatus::Parked)
    }

    /// 返回指定子代理的唤醒次数（初次启动计 1，每次 `sendInput`/`resumeAgent` 递增）。
    pub fn wake_count(&self, child_thread_id: &str) -> u32 {
        self.entries
            .get(child_thread_id)
            .map(|e| e.wake_count)
            .unwrap_or(0)
    }

    /// 解析实际可停止的活跃子代理 ID（支持旧 provisional ID 重定向至规范 ID）。
    pub fn resolve_active_subagent_id(&self, raw_id: &str) -> Option<String> {
        let mut cur = raw_id.trim();
        let mut hops = 0usize;
        while let Some(next) = self.replaced_provisional_to_canonical.get(cur) {
            if hops >= MAX_SUBAGENT_NESTING_DEPTH {
                break;
            }
            cur = next.as_str();
            hops += 1;
        }
        self.entries
            .get(cur)
            .filter(|e| !is_terminal(e.status))
            .map(|_| cur.to_string())
    }

    /// 记录或清空子线程当前活跃的 Codex `turnId`。
    pub fn set_child_active_turn(&mut self, child_thread_id: &str, child_turn_id: Option<String>) {
        let tid = child_thread_id.trim();
        if tid.is_empty() {
            return;
        }
        match child_turn_id.filter(|s| !s.trim().is_empty()) {
            Some(ctid) => {
                self.child_active_turn_id.insert(tid.to_string(), ctid);
            }
            None => {
                self.child_active_turn_id.remove(tid);
            }
        }
    }

    /// 查询子线程当前活跃的 Codex `turnId`。
    pub fn active_turn_id_for_child(&self, child_thread_id: &str) -> Option<String> {
        self.child_active_turn_id.get(child_thread_id).cloned()
    }

    /// 跨轮次清理已终结条目，保留常驻 `Parked` 子代理及其映射。
    pub fn reset_for_new_turn(&mut self) {
        self.entries.retain(|_, v| v.status == SubagentStatus::Parked);
        self.provisional_by_call_id
            .retain(|_, sid| self.entries.contains_key(sid));
        self.replaced_provisional_to_canonical
            .retain(|_, sid| self.entries.contains_key(sid));
        self.child_active_turn_id
            .retain(|tid, _| self.entries.contains_key(tid));
    }

    /// 校验父子嵌套链安全性（防自环、防环路、最大深度 ≤ 8）。
    fn validate_parent_subagent(
        &self,
        child_sid: &str,
        candidate_parent: Option<&str>,
    ) -> Option<String> {
        let raw_parent = candidate_parent?.trim();
        if raw_parent.is_empty() || raw_parent == self.primary_thread_id {
            return None;
        }
        let parent = self
            .replaced_provisional_to_canonical
            .get(raw_parent)
            .map(String::as_str)
            .unwrap_or(raw_parent);
        if parent == child_sid || !self.entries.contains_key(parent) {
            return None;
        }
        let mut visited = HashSet::new();
        visited.insert(child_sid);
        let mut cur = Some(parent);
        let mut depth = 1usize;
        while let Some(node) = cur {
            if depth >= MAX_SUBAGENT_NESTING_DEPTH {
                return None;
            }
            if !visited.insert(node) {
                return None;
            }
            cur = self
                .entries
                .get(node)
                .and_then(|e| e.parent_subagent_id.as_deref());
            depth += 1;
        }
        Some(parent.to_string())
    }

    /// 确保非主子线程已在追踪表中注册；若首次观测则发射 `SubagentStarted`。
    pub fn ensure_child_thread(
        &mut self,
        child_thread_id: &str,
        parent_thread_id: Option<&str>,
        primary_turn_id: &str,
        title: Option<&str>,
    ) -> Vec<AgentEvent> {
        let cid = child_thread_id.trim();
        if !self.is_child_thread(cid) {
            return Vec::new();
        }
        if self.entries.contains_key(cid) {
            return Vec::new();
        }

        let mut events = Vec::new();
        if let Some(pid) = parent_thread_id.map(str::trim).filter(|p| self.is_child_thread(p)) {
            if pid != cid && !self.entries.contains_key(pid) {
                events.extend(self.ensure_child_thread(pid, None, primary_turn_id, None));
            }
        }
        let safe_parent = self.validate_parent_subagent(cid, parent_thread_id);
        self.entries.insert(
            cid.to_string(),
            TrackedCodexSubagent {
                status: SubagentStatus::Running,
                turn_id: primary_turn_id.to_string(),
                parent_subagent_id: safe_parent.clone(),
                tool_calls_count: 0,
                wake_count: 1,
            },
        );
        events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: cid.to_string(),
            turn_id: primary_turn_id.to_string(),
            parent_subagent_id: safe_parent,
            parent_call_id: None,
            title: title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(cid)
                .to_string(),
            description: None,
            role_label: None,
            model_id: None,
            reasoning_effort: None,
            replaces_provisional_id: None,
        }));
        events
    }

    /// 处理 `collabAgentToolCall` 条目（`item/started` / `item/updated` / `item/completed`），
    /// 返回 `(需要向 SharedAppServer 注册路由的新 child threadId 列表, 需发射的 AgentEvent 列表)`。
    pub fn handle_collab_tool_item(
        &mut self,
        phase: CollabPhase,
        item: &Value,
        sender_thread_id: Option<&str>,
        primary_turn_id: &str,
    ) -> (Vec<String>, Vec<AgentEvent>) {
        let mut new_threads = Vec::new();
        let mut events = Vec::new();

        let call_id = pick_str(item, &["id", "callId", "call_id"]).map(ToString::to_string);
        let tool = pick_str(item, &["tool", "action", "name"])
            .unwrap_or("spawnAgent")
            .to_ascii_lowercase();
        let sender_tid = pick_str(item, &["senderThreadId", "sender_thread_id", "parentThreadId"])
            .or(sender_thread_id);

        if let Some(st) = sender_tid.filter(|s| self.is_child_thread(s)) {
            if !self.entries.contains_key(st) {
                events.extend(self.ensure_child_thread(st, None, primary_turn_id, None));
                new_threads.push(st.to_string());
            }
        }

        let receiver_ids = extract_receiver_thread_ids(item);
        let title_from_item = pick_str(
            item,
            &["title", "nickname", "agentNickname", "agent_nickname", "role", "agentRole"],
        )
        .map(ToString::to_string);
        let description = pick_str(item, &["prompt", "description", "task"]).map(ToString::to_string);
        let role_label = pick_str(item, &["role", "agentRole", "agent_role", "subagentType"])
            .map(ToString::to_string);
        let model_id = pick_str(item, &["model", "modelId", "model_id"]).map(ToString::to_string);
        let reasoning_effort =
            pick_str(item, &["reasoningEffort", "reasoning_effort", "effort"]).map(ToString::to_string);

        // 若 started 阶段尚未分配 receiverThreadIds，则先创建 provisional 子代理等待后续原地合并
        if receiver_ids.is_empty() {
            if matches!(phase, CollabPhase::Started)
                && (tool.contains("spawn") || tool.contains("agent"))
            {
                if let Some(cid) = call_id.as_deref() {
                    if !self.provisional_by_call_id.contains_key(cid) {
                        let prov_id = format!("prov-{cid}");
                        let safe_parent = self.validate_parent_subagent(&prov_id, sender_tid);
                        self.provisional_by_call_id
                            .insert(cid.to_string(), prov_id.clone());
                        self.entries.insert(
                            prov_id.clone(),
                            TrackedCodexSubagent {
                                status: SubagentStatus::Running,
                                turn_id: primary_turn_id.to_string(),
                                parent_subagent_id: safe_parent.clone(),
                                tool_calls_count: 0,
                                wake_count: 1,
                            },
                        );
                        events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                            subagent_id: prov_id,
                            turn_id: primary_turn_id.to_string(),
                            parent_subagent_id: safe_parent,
                            parent_call_id: Some(cid.to_string()),
                            title: title_from_item
                                .clone()
                                .or_else(|| {
                                    description
                                        .as_deref()
                                        .map(|d| d.chars().take(60).collect::<String>())
                                })
                                .unwrap_or_else(|| format!("Subagent ({cid})")),
                            description: description.clone(),
                            role_label: role_label.clone(),
                            model_id: model_id.clone(),
                            reasoning_effort: reasoning_effort.clone(),
                            replaces_provisional_id: None,
                        }));
                    }
                }
            }
            return (new_threads, events);
        }

        let agents_states = item
            .get("agentsStates")
            .or_else(|| item.get("agents_states"))
            .and_then(Value::as_object);
        let is_close_tool = tool.contains("close");
        let is_wakeup_tool = tool.contains("send") || tool.contains("resume");

        for (idx, child_tid) in receiver_ids.iter().enumerate() {
            if !self.is_child_thread(child_tid) {
                continue;
            }
            if !new_threads.iter().any(|t| t == child_tid) {
                new_threads.push(child_tid.clone());
            }

            let state_entry = agents_states.and_then(|m| m.get(child_tid));
            let state_status_raw = state_entry
                .and_then(|s| pick_str(s, &["status", "state"]));
            let state_message = state_entry
                .and_then(|s| pick_str(s, &["message", "summary", "error"]))
                .map(ToString::to_string);

            if !self.entries.contains_key(child_tid) {
                // 首个 receiver 可合并此 call_id 对应的 provisional 占位条目
                let replaces_prov = if idx == 0 {
                    call_id
                        .as_deref()
                        .and_then(|cid| self.provisional_by_call_id.remove(cid))
                        .filter(|pid| self.entries.contains_key(pid))
                } else {
                    None
                };

                let mut inherited_parent = None;
                if let Some(prov_id) = replaces_prov.as_deref() {
                    if let Some(old) = self.entries.remove(prov_id) {
                        inherited_parent = old.parent_subagent_id;
                    }
                    self.replaced_provisional_to_canonical
                        .insert(prov_id.to_string(), child_tid.clone());
                    for entry in self.entries.values_mut() {
                        if entry.parent_subagent_id.as_deref() == Some(prov_id) {
                            entry.parent_subagent_id = Some(child_tid.clone());
                        }
                    }
                }

                let safe_parent = self.validate_parent_subagent(
                    child_tid,
                    sender_tid.or(inherited_parent.as_deref()),
                );
                self.entries.insert(
                    child_tid.clone(),
                    TrackedCodexSubagent {
                        status: SubagentStatus::Running,
                        turn_id: primary_turn_id.to_string(),
                        parent_subagent_id: safe_parent.clone(),
                        tool_calls_count: 0,
                        wake_count: 1,
                    },
                );
                events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: child_tid.clone(),
                    turn_id: primary_turn_id.to_string(),
                    parent_subagent_id: safe_parent,
                    parent_call_id: call_id.clone(),
                    title: title_from_item
                        .clone()
                        .or_else(|| {
                            description
                                .as_deref()
                                .map(|d| d.chars().take(60).collect::<String>())
                        })
                        .unwrap_or_else(|| child_tid.clone()),
                    description: description.clone(),
                    role_label: role_label.clone(),
                    model_id: model_id.clone(),
                    reasoning_effort: reasoning_effort.clone(),
                    replaces_provisional_id: replaces_prov,
                }));
            } else if is_wakeup_tool && matches!(phase, CollabPhase::Started) {
                if let Some(entry) = self.entries.get_mut(child_tid) {
                    entry.wake_count = entry.wake_count.saturating_add(1);
                    if !is_terminal(entry.status) {
                        entry.status = SubagentStatus::Running;
                        entry.turn_id = primary_turn_id.to_string();
                        events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                            subagent_id: child_tid.clone(),
                            turn_id: primary_turn_id.to_string(),
                            status: SubagentStatus::Running,
                            title: None,
                            current_action: description.clone(),
                            model_id: None,
                            reasoning_effort: None,
                            input_tokens: None,
                            output_tokens: None,
                            tool_calls_count: Some(entry.tool_calls_count),
                        }));
                    }
                }
            }

            if is_close_tool && matches!(phase, CollabPhase::Completed) {
                if let Some(ev) = self.mark_stopped(child_tid, primary_turn_id) {
                    events.push(ev);
                }
                continue;
            }

            if let Some(raw_st) = state_status_raw {
                let st = parse_agent_status(Some(raw_st));
                if let Some(entry) = self.entries.get_mut(child_tid) {
                    if !is_terminal(entry.status) {
                        entry.status = st;
                        if is_terminal(st) {
                            self.child_active_turn_id.remove(child_tid);
                            events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                                subagent_id: child_tid.clone(),
                                turn_id: primary_turn_id.to_string(),
                                status: st,
                                summary: (st == SubagentStatus::Completed)
                                    .then(|| state_message.clone())
                                    .flatten(),
                                error: (st == SubagentStatus::Failed)
                                    .then(|| state_message.clone())
                                    .flatten(),
                                input_tokens: None,
                                output_tokens: None,
                                tool_calls_count: Some(entry.tool_calls_count),
                            }));
                        } else if st != SubagentStatus::Running || state_message.is_some() {
                            events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                                subagent_id: child_tid.clone(),
                                turn_id: primary_turn_id.to_string(),
                                status: st,
                                title: None,
                                current_action: state_message,
                                model_id: None,
                                reasoning_effort: None,
                                input_tokens: None,
                                output_tokens: None,
                                tool_calls_count: Some(entry.tool_calls_count),
                            }));
                        }
                    }
                }
            }
        }

        (new_threads, events)
    }

    /// 记录子线程内工具启动，递增计数并发射 `SubagentUpdated`。
    pub fn record_tool_started(
        &mut self,
        child_thread_id: &str,
        primary_turn_id: &str,
        action: &str,
    ) -> Option<AgentEvent> {
        let entry = self.entries.get_mut(child_thread_id)?;
        if is_terminal(entry.status) {
            return None;
        }
        entry.tool_calls_count = entry.tool_calls_count.saturating_add(1);
        entry.status = SubagentStatus::Running;
        Some(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
            subagent_id: child_thread_id.to_string(),
            turn_id: primary_turn_id.to_string(),
            status: SubagentStatus::Running,
            title: None,
            current_action: Some(action.chars().take(120).collect()),
            model_id: None,
            reasoning_effort: None,
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: Some(entry.tool_calls_count),
        }))
    }

    /// 将子线程标记为等待人工审批/输入（`Waiting`）。
    pub fn mark_waiting(
        &mut self,
        child_thread_id: &str,
        primary_turn_id: &str,
    ) -> Option<AgentEvent> {
        let entry = self.entries.get_mut(child_thread_id)?;
        if is_terminal(entry.status) || entry.status == SubagentStatus::Waiting {
            return None;
        }
        entry.status = SubagentStatus::Waiting;
        Some(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
            subagent_id: child_thread_id.to_string(),
            turn_id: primary_turn_id.to_string(),
            status: SubagentStatus::Waiting,
            title: None,
            current_action: None,
            model_id: None,
            reasoning_effort: None,
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: Some(entry.tool_calls_count),
        }))
    }

    /// 审批回包后将子线程从 `Waiting` 恢复为 `Running`。
    pub fn mark_running(
        &mut self,
        child_thread_id: &str,
        primary_turn_id: &str,
    ) -> Option<AgentEvent> {
        let entry = self.entries.get_mut(child_thread_id)?;
        if entry.status != SubagentStatus::Waiting {
            return None;
        }
        entry.status = SubagentStatus::Running;
        Some(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
            subagent_id: child_thread_id.to_string(),
            turn_id: primary_turn_id.to_string(),
            status: SubagentStatus::Running,
            title: None,
            current_action: None,
            model_id: None,
            reasoning_effort: None,
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: Some(entry.tool_calls_count),
        }))
    }

    /// 记录子线程 Token 用量更新。
    pub fn record_usage(
        &mut self,
        child_thread_id: &str,
        primary_turn_id: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Option<AgentEvent> {
        let entry = self.entries.get(child_thread_id)?;
        if is_terminal(entry.status) {
            return None;
        }
        Some(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
            subagent_id: child_thread_id.to_string(),
            turn_id: primary_turn_id.to_string(),
            status: entry.status,
            title: None,
            current_action: None,
            model_id: None,
            reasoning_effort: None,
            input_tokens: Some(input_tokens),
            output_tokens: Some(output_tokens),
            tool_calls_count: Some(entry.tool_calls_count),
        }))
    }

    /// 处理子线程 `turn/completed` 通知并确定性收口子代理。
    pub fn handle_child_turn_completed(
        &mut self,
        child_thread_id: &str,
        status_s: &str,
        error: Option<String>,
        primary_turn_id: &str,
    ) -> Option<AgentEvent> {
        self.child_active_turn_id.remove(child_thread_id);
        let entry = self.entries.get_mut(child_thread_id)?;
        if is_terminal(entry.status) {
            return None;
        }
        let status = match status_s.trim().to_ascii_lowercase().as_str() {
            "completed" | "complete" | "done" => SubagentStatus::Completed,
            "interrupted" | "cancelled" | "canceled" | "stopped" => SubagentStatus::Stopped,
            _ => SubagentStatus::Failed,
        };
        entry.status = status;
        let tid = if !primary_turn_id.is_empty() {
            primary_turn_id.to_string()
        } else {
            entry.turn_id.clone()
        };
        Some(AgentEvent::SubagentFinished(SubagentFinishedEvent {
            subagent_id: child_thread_id.to_string(),
            turn_id: tid,
            status,
            summary: None,
            error: (status == SubagentStatus::Failed).then_some(error).flatten(),
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: Some(entry.tool_calls_count),
        }))
    }

    /// 幂等地将指定子代理标记为 `Stopped`。
    pub fn mark_stopped(&mut self, subagent_id: &str, primary_turn_id: &str) -> Option<AgentEvent> {
        let resolved = self.resolve_active_subagent_id(subagent_id)?;
        self.child_active_turn_id.remove(&resolved);
        let entry = self.entries.get_mut(&resolved)?;
        if is_terminal(entry.status) {
            return None;
        }
        entry.status = SubagentStatus::Stopped;
        let tid = if !primary_turn_id.is_empty() {
            primary_turn_id.to_string()
        } else {
            entry.turn_id.clone()
        };
        Some(AgentEvent::SubagentFinished(SubagentFinishedEvent {
            subagent_id: resolved,
            turn_id: tid,
            status: SubagentStatus::Stopped,
            summary: None,
            error: None,
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: Some(entry.tool_calls_count),
        }))
    }

    /// 父轮次结束/失败/中断时确定性收口本轮内全部非终态、非 `Parked` 的孤儿子代理。
    pub fn finalize_turn_orphans(
        &mut self,
        primary_turn_id: &str,
        interrupted: bool,
        failed: bool,
    ) -> Vec<AgentEvent> {
        let terminal_status = if interrupted {
            SubagentStatus::Stopped
        } else if failed {
            SubagentStatus::Failed
        } else {
            SubagentStatus::Stopped
        };
        let mut orphan_ids: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, e)| {
                (primary_turn_id.is_empty() || e.turn_id == primary_turn_id)
                    && !is_terminal(e.status)
                    && e.status != SubagentStatus::Parked
            })
            .map(|(id, _)| id.clone())
            .collect();
        orphan_ids.sort();

        let mut events = Vec::with_capacity(orphan_ids.len());
        for sid in orphan_ids {
            self.child_active_turn_id.remove(&sid);
            let tool_calls = if let Some(entry) = self.entries.get_mut(&sid) {
                entry.status = terminal_status;
                entry.tool_calls_count
            } else {
                0
            };
            events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: sid,
                turn_id: primary_turn_id.to_string(),
                status: terminal_status,
                summary: None,
                error: (terminal_status == SubagentStatus::Failed)
                    .then(|| "父轮次异常结束，子代理已收口".into()),
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: Some(tool_calls),
            }));
        }
        events
    }
}

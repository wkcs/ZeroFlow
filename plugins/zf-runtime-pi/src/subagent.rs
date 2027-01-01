//! Pi Coding Agent `pi-subagents` 结构化事件解析与子代理生命周期追踪：
//! 支持 `PI_SUBAGENT_ASYNC_JSON` Widget/消息载荷与 `subagent` 工具调用生命周期，
//! 维护 8 层防环嵌套树、乱序临时 ID 原地合并（`replaces_provisional_id`）及轮次孤儿收口。

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, SubagentFinishedEvent, SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent,
};

/// `pi-subagents` 结构化异步事件前缀标记。
pub const PI_SUBAGENT_ASYNC_MARKER: &str = "PI_SUBAGENT_ASYNC_JSON:";

/// 嵌套 Subagent 最大父子链深度。
pub const MAX_SUBAGENT_NESTING_DEPTH: usize = 8;

#[derive(Debug, Clone)]
struct TrackedPiSubagent {
    status: SubagentStatus,
    turn_id: String,
    parent_subagent_id: Option<String>,
}

/// 跟踪单个 Pi RPC 热会话内 `pi-subagents` 发射的全部子代理状态。
#[derive(Debug, Default)]
pub struct PiSubagentTracker {
    entries: HashMap<String, TrackedPiSubagent>,
    /// `toolCallId` -> 尚未收到规范 runId 时的 provisional ID（`prov-<toolCallId>`）
    provisional_by_call_id: HashMap<String, String>,
    /// `toolCallId` -> 已合并绑定的规范 subagent ID
    canonical_by_call_id: HashMap<String, String>,
    /// `prov_id` -> `canonical_id`
    replaced_provisional_to_canonical: HashMap<String, String>,
}

fn is_terminal(status: SubagentStatus) -> bool {
    matches!(
        status,
        SubagentStatus::Completed | SubagentStatus::Failed | SubagentStatus::Stopped
    )
}

fn parse_pi_subagent_status(raw: Option<&str>) -> SubagentStatus {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "waiting" | "waiting_permission" | "waiting_input" | "blocked" => SubagentStatus::Waiting,
        "parked" | "idle" | "background" | "async" | "queued" => SubagentStatus::Parked,
        "completed" | "complete" | "done" | "succeeded" | "success" => SubagentStatus::Completed,
        "failed" | "fail" | "error" | "errored" => SubagentStatus::Failed,
        "stopped" | "cancelled" | "canceled" | "aborted" | "interrupted" => SubagentStatus::Stopped,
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

/// 判断工具名是否属于 `pi-subagents` 扩展触发的子代理调用工具。
pub fn is_pi_subagent_tool_name(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "subagent" | "pi_subagent" | "run_subagent" | "spawn_subagent" | "subagents"
    )
}

impl PiSubagentTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn has_parked_subagents(&self) -> bool {
        self.entries
            .values()
            .any(|e| e.status == SubagentStatus::Parked)
    }

    pub fn reset_for_new_turn(&mut self) {
        self.entries.retain(|_, v| v.status == SubagentStatus::Parked);
        self.provisional_by_call_id
            .retain(|_, sid| self.entries.contains_key(sid));
        self.canonical_by_call_id
            .retain(|_, sid| self.entries.contains_key(sid));
        self.replaced_provisional_to_canonical
            .retain(|_, sid| self.entries.contains_key(sid));
    }

    fn validate_parent_subagent(
        &self,
        child_sid: &str,
        candidate_parent: Option<&str>,
    ) -> Option<String> {
        let raw_parent = candidate_parent?.trim();
        if raw_parent.is_empty() {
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

    /// 处理 Pi `tool_execution_start` 中的 `subagent` 工具调用，生成临时或显式子代理条目。
    pub fn handle_tool_start(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        args: &Value,
        turn_id: &str,
    ) -> Vec<AgentEvent> {
        if !is_pi_subagent_tool_name(tool_name) {
            return Vec::new();
        }
        let cid = tool_call_id.trim();
        if cid.is_empty() {
            return Vec::new();
        }

        // 支持 parallel `tasks` 数组形式
        if let Some(tasks) = args.get("tasks").and_then(Value::as_array) {
            let mut events = Vec::new();
            for (idx, item) in tasks.iter().enumerate() {
                let sub_id = pick_str(item, &["runId", "subagentId", "id"])
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("prov-{cid}-{idx}"));
                if self.entries.contains_key(&sub_id) {
                    continue;
                }
                if idx == 0 && sub_id.starts_with("prov-") {
                    self.provisional_by_call_id
                        .insert(cid.to_string(), sub_id.clone());
                }
                self.entries.insert(
                    sub_id.clone(),
                    TrackedPiSubagent {
                        status: SubagentStatus::Running,
                        turn_id: turn_id.to_string(),
                        parent_subagent_id: None,
                    },
                );
                let title = pick_str(item, &["title", "agent", "name", "task"])
                    .unwrap_or(&sub_id)
                    .to_string();
                events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: sub_id,
                    turn_id: turn_id.to_string(),
                    parent_subagent_id: None,
                    parent_call_id: Some(cid.to_string()),
                    title,
                    description: pick_str(item, &["task", "prompt", "description"])
                        .map(ToString::to_string),
                    role_label: pick_str(item, &["agent", "role"]).map(ToString::to_string),
                    model_id: pick_str(item, &["model"]).map(ToString::to_string),
                    reasoning_effort: pick_str(item, &["thinking", "reasoningEffort"])
                        .map(ToString::to_string),
                    replaces_provisional_id: None,
                }));
            }
            return events;
        }

        let explicit_id = pick_str(args, &["runId", "subagentId", "id"]);
        let sub_id = match explicit_id {
            Some(id) => {
                self.canonical_by_call_id
                    .insert(cid.to_string(), id.to_string());
                id.to_string()
            }
            None => {
                let prov = format!("prov-{cid}");
                self.provisional_by_call_id
                    .insert(cid.to_string(), prov.clone());
                prov
            }
        };

        if self.entries.contains_key(&sub_id) {
            return Vec::new();
        }
        let parent_hint = pick_str(args, &["parentId", "parentSubagentId", "parent_subagent_id"]);
        let safe_parent = self.validate_parent_subagent(&sub_id, parent_hint);

        self.entries.insert(
            sub_id.clone(),
            TrackedPiSubagent {
                status: SubagentStatus::Running,
                turn_id: turn_id.to_string(),
                parent_subagent_id: safe_parent.clone(),
            },
        );
        let title = pick_str(args, &["title", "agent", "name", "task"])
            .unwrap_or(&sub_id)
            .to_string();
        vec![AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: sub_id,
            turn_id: turn_id.to_string(),
            parent_subagent_id: safe_parent,
            parent_call_id: Some(cid.to_string()),
            title,
            description: pick_str(args, &["task", "prompt", "description"]).map(ToString::to_string),
            role_label: pick_str(args, &["agent", "role"]).map(ToString::to_string),
            model_id: pick_str(args, &["model"]).map(ToString::to_string),
            reasoning_effort: pick_str(args, &["thinking", "reasoningEffort"])
                .map(ToString::to_string),
            replaces_provisional_id: None,
        })]
    }

    /// 处理 Pi `tool_execution_update` 中的进度与内嵌 `PI_SUBAGENT_ASYNC_JSON` 载荷。
    pub fn handle_tool_update(
        &mut self,
        _tool_call_id: &str,
        tool_name: &str,
        partial_result: &Value,
        turn_id: &str,
    ) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if let Some(details) = partial_result.get("details") {
            events.extend(self.handle_async_json_payload(details, turn_id));
        }
        if let Some(text) = extract_text_from_value(partial_result) {
            events.extend(self.handle_structured_text_or_widget(&text, turn_id));
        }
        let _ = tool_name;
        events
    }

    /// 处理 Pi `tool_execution_end` 中的 `subagent` 收口结果（或后台 async `Parked`）。
    pub fn handle_tool_end(
        &mut self,
        tool_call_id: &str,
        tool_name: &str,
        is_error: bool,
        result: &Value,
        turn_id: &str,
    ) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if let Some(details) = result.get("details") {
            events.extend(self.handle_async_json_payload(details, turn_id));
        }
        let text = extract_text_from_value(result).unwrap_or_default();
        if !text.is_empty() {
            events.extend(self.handle_structured_text_or_widget(&text, turn_id));
        }

        if !is_pi_subagent_tool_name(tool_name) {
            return events;
        }
        let cid = tool_call_id.trim();
        let tracked_id = self
            .canonical_by_call_id
            .get(cid)
            .or_else(|| self.provisional_by_call_id.get(cid))
            .cloned();
        let Some(sid) = tracked_id else {
            return events;
        };

        let is_async_bg = result
            .pointer("/details/async")
            .or_else(|| result.get("async"))
            .and_then(Value::as_bool)
            == Some(true);

        if let Some(entry) = self.entries.get_mut(&sid) {
            if is_terminal(entry.status) || entry.status == SubagentStatus::Parked {
                return events;
            }
            if is_async_bg && !is_error {
                entry.status = SubagentStatus::Parked;
                events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                    subagent_id: sid,
                    turn_id: turn_id.to_string(),
                    status: SubagentStatus::Parked,
                    title: None,
                    current_action: None,
                    model_id: None,
                    reasoning_effort: None,
                    input_tokens: None,
                    output_tokens: None,
                    tool_calls_count: None,
                }));
            } else {
                let st = if is_error {
                    SubagentStatus::Failed
                } else {
                    SubagentStatus::Completed
                };
                entry.status = st;
                let trimmed = text.trim();
                events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: sid,
                    turn_id: turn_id.to_string(),
                    status: st,
                    summary: (!is_error && !trimmed.is_empty()).then(|| trimmed.to_string()),
                    error: (is_error && !trimmed.is_empty()).then(|| trimmed.to_string()),
                    input_tokens: None,
                    output_tokens: None,
                    tool_calls_count: None,
                }));
            }
        }
        events
    }

    /// 扫描 Widget / 文本消息中的全部 `PI_SUBAGENT_ASYNC_JSON:<json>` 载荷并映射为标准 `Subagent*` 事件。
    pub fn handle_structured_text_or_widget(&mut self, text: &str, turn_id: &str) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        for line in text.lines() {
            let Some(pos) = line.find(PI_SUBAGENT_ASYNC_MARKER) else {
                continue;
            };
            let json_part = line[pos + PI_SUBAGENT_ASYNC_MARKER.len()..].trim();
            if json_part.is_empty() {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(json_part) {
                events.extend(self.handle_async_json_payload(&val, turn_id));
            }
        }
        events
    }

    /// 解析单个或批量 `pi-subagents` JSON 结构对象。
    pub fn handle_async_json_payload(&mut self, payload: &Value, turn_id: &str) -> Vec<AgentEvent> {
        if let Some(arr) = payload
            .get("runs")
            .or_else(|| payload.get("subagents"))
            .or_else(|| payload.get("results"))
            .and_then(Value::as_array)
        {
            let mut out = Vec::new();
            for item in arr {
                out.extend(self.handle_single_run_object(item, turn_id));
            }
            return out;
        }
        self.handle_single_run_object(payload, turn_id)
    }

    fn handle_single_run_object(&mut self, obj: &Value, turn_id: &str) -> Vec<AgentEvent> {
        let Some(run_id) = pick_str(obj, &["runId", "subagentId", "subagent_id", "id"]) else {
            return Vec::new();
        };
        let tool_call_id = pick_str(obj, &["toolCallId", "tool_call_id", "callId", "call_id"]);
        let parent_hint = pick_str(
            obj,
            &["parentId", "parent_id", "parentSubagentId", "parent_subagent_id"],
        );
        let event_kind = pick_str(obj, &["event", "type"])
            .unwrap_or("")
            .to_ascii_lowercase();
        let status_raw = pick_str(obj, &["status", "state"]).or(match event_kind.as_str() {
            "completed" | "finished" | "done" => Some("completed"),
            "failed" | "error" => Some("failed"),
            "stopped" | "cancelled" | "aborted" => Some("stopped"),
            "parked" | "background" => Some("parked"),
            "waiting" => Some("waiting"),
            _ => Some("running"),
        });
        let status = parse_pi_subagent_status(status_raw);

        let usage = obj.get("usage");
        let input_tokens = usage
            .and_then(|u| u.get("input").or_else(|| u.get("inputTokens")).or_else(|| u.get("input_tokens")))
            .or_else(|| obj.get("inputTokens"))
            .and_then(Value::as_u64);
        let output_tokens = usage
            .and_then(|u| u.get("output").or_else(|| u.get("outputTokens")).or_else(|| u.get("output_tokens")))
            .or_else(|| obj.get("outputTokens"))
            .and_then(Value::as_u64);
        let tool_calls_count = obj
            .get("toolCalls")
            .or_else(|| obj.get("tool_calls_count"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());

        let mut events = Vec::new();

        if !self.entries.contains_key(run_id) {
            let replaces_prov = tool_call_id
                .and_then(|cid| self.provisional_by_call_id.remove(cid))
                .filter(|pid| self.entries.contains_key(pid));

            let mut inherited_parent = None;
            if let Some(prov_id) = replaces_prov.as_deref() {
                if let Some(old) = self.entries.remove(prov_id) {
                    inherited_parent = old.parent_subagent_id;
                }
                self.replaced_provisional_to_canonical
                    .insert(prov_id.to_string(), run_id.to_string());
                for entry in self.entries.values_mut() {
                    if entry.parent_subagent_id.as_deref() == Some(prov_id) {
                        entry.parent_subagent_id = Some(run_id.to_string());
                    }
                }
            }

            let safe_parent = self.validate_parent_subagent(
                run_id,
                parent_hint.or(inherited_parent.as_deref()),
            );

            if let Some(cid) = tool_call_id {
                self.canonical_by_call_id
                    .insert(cid.to_string(), run_id.to_string());
            }
            self.entries.insert(
                run_id.to_string(),
                TrackedPiSubagent {
                    status: SubagentStatus::Running,
                    turn_id: turn_id.to_string(),
                    parent_subagent_id: safe_parent.clone(),
                },
            );

            let title = pick_str(obj, &["title", "agent", "name", "task"])
                .unwrap_or(run_id)
                .to_string();
            events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                subagent_id: run_id.to_string(),
                turn_id: turn_id.to_string(),
                parent_subagent_id: safe_parent,
                parent_call_id: tool_call_id.map(ToString::to_string),
                title,
                description: pick_str(obj, &["task", "description", "prompt"])
                    .map(ToString::to_string),
                role_label: pick_str(obj, &["agent", "role"]).map(ToString::to_string),
                model_id: pick_str(obj, &["model", "modelId"]).map(ToString::to_string),
                reasoning_effort: pick_str(obj, &["thinking", "reasoningEffort"])
                    .map(ToString::to_string),
                replaces_provisional_id: replaces_prov,
            }));

            if !is_terminal(status) && status == SubagentStatus::Running {
                return events;
            }
        }

        if let Some(entry) = self.entries.get_mut(run_id) {
            if is_terminal(entry.status) {
                return events;
            }
            entry.status = status;
            if is_terminal(status) {
                events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: run_id.to_string(),
                    turn_id: turn_id.to_string(),
                    status,
                    summary: pick_str(obj, &["summary", "result", "output"])
                        .map(ToString::to_string),
                    error: pick_str(obj, &["error", "errorMessage"]).map(ToString::to_string),
                    input_tokens,
                    output_tokens,
                    tool_calls_count,
                }));
            } else {
                events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                    subagent_id: run_id.to_string(),
                    turn_id: turn_id.to_string(),
                    status,
                    title: pick_str(obj, &["title"]).map(ToString::to_string),
                    current_action: pick_str(obj, &["currentAction", "current_action", "action"])
                        .map(ToString::to_string),
                    model_id: pick_str(obj, &["model", "modelId"]).map(ToString::to_string),
                    reasoning_effort: pick_str(obj, &["thinking", "reasoningEffort"])
                        .map(ToString::to_string),
                    input_tokens,
                    output_tokens,
                    tool_calls_count,
                }));
            }
        }
        events
    }

    /// 轮次结束/失败/中断时确定性收口全部非终态且非 `Parked` 的孤儿子代理。
    pub fn finalize_turn_orphans(
        &mut self,
        turn_id: &str,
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
                (turn_id.is_empty() || e.turn_id == turn_id)
                    && !is_terminal(e.status)
                    && e.status != SubagentStatus::Parked
            })
            .map(|(id, _)| id.clone())
            .collect();
        orphan_ids.sort();

        let mut events = Vec::with_capacity(orphan_ids.len());
        for sid in orphan_ids {
            if let Some(entry) = self.entries.get_mut(&sid) {
                entry.status = terminal_status;
            }
            events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: sid,
                turn_id: turn_id.to_string(),
                status: terminal_status,
                summary: None,
                error: (terminal_status == SubagentStatus::Failed)
                    .then(|| "父轮次异常结束，子代理已收口".into()),
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: None,
            }));
        }
        events
    }
}

fn extract_text_from_value(val: &Value) -> Option<String> {
    if let Some(s) = val.as_str() {
        return (!s.trim().is_empty()).then(|| s.to_string());
    }
    if let Some(arr) = val.get("content").and_then(Value::as_array) {
        let parts: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .filter(|s| !s.trim().is_empty())
            .collect();
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    None
}

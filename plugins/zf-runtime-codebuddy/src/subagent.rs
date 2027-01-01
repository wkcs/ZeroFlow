//! CodeBuddy 嵌套 Subagent 状态追踪（`parent_tool_use_id` 归因、8 层防环、乱序 provisional 合并与孤儿收口）。

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, SubagentFinishedEvent, SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent,
};

pub const MAX_SUBAGENT_NESTING_DEPTH: usize = 8;

#[derive(Debug, Clone)]
struct TrackedSubagent {
    status: SubagentStatus,
    turn_id: String,
    parent_subagent_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct PendingToolCallMeta {
    title: Option<String>,
    description: Option<String>,
    role_label: Option<String>,
    model_id: Option<String>,
    parent_tool_use_id: Option<String>,
}

#[derive(Debug, Default)]
pub struct CodeBuddySubagentTracker {
    entries: HashMap<String, TrackedSubagent>,
    provisional_by_tool_use: HashMap<String, String>,
    canonical_by_tool_use: HashMap<String, String>,
    tool_use_parent: HashMap<String, String>,
    tool_call_meta: HashMap<String, PendingToolCallMeta>,
}

fn is_terminal(status: SubagentStatus) -> bool {
    matches!(
        status,
        SubagentStatus::Completed | SubagentStatus::Failed | SubagentStatus::Stopped
    )
}

fn parse_status(raw: Option<&str>) -> SubagentStatus {
    match raw
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "waiting" | "waiting_permission" | "blocked" => SubagentStatus::Waiting,
        "parked" | "idle" | "background" => SubagentStatus::Parked,
        "completed" | "complete" | "done" | "succeeded" | "success" => SubagentStatus::Completed,
        "failed" | "fail" | "error" => SubagentStatus::Failed,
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

impl CodeBuddySubagentTracker {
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
        self.provisional_by_tool_use
            .retain(|_, sid| self.entries.contains_key(sid));
        self.canonical_by_tool_use
            .retain(|_, sid| self.entries.contains_key(sid));
        self.tool_use_parent.clear();
        self.tool_call_meta.clear();
    }

    fn can_link_tool_use_parent(&self, child: &str, parent: &str) -> bool {
        if child == parent {
            return false;
        }
        let mut visited = HashSet::new();
        visited.insert(child);
        let mut cur = Some(parent);
        let mut depth = 1usize;
        while let Some(node) = cur {
            if depth >= MAX_SUBAGENT_NESTING_DEPTH {
                return false;
            }
            if !visited.insert(node) {
                return false;
            }
            cur = self.tool_use_parent.get(node).map(String::as_str);
            depth += 1;
        }
        true
    }

    fn validate_parent_subagent(&self, child_sid: &str, candidate: Option<&str>) -> Option<String> {
        let parent = candidate?.trim();
        if parent.is_empty() || parent == child_sid || !self.entries.contains_key(parent) {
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

    pub fn register_subagent_tool_call(
        &mut self,
        tool_use_id: &str,
        parent_tool_use_id: Option<&str>,
        input: &Value,
    ) {
        let tid = tool_use_id.trim();
        if tid.is_empty() {
            return;
        }
        let valid_parent = parent_tool_use_id
            .map(str::trim)
            .filter(|p| !p.is_empty() && *p != tid)
            .filter(|p| self.can_link_tool_use_parent(tid, p));
        if let Some(p) = valid_parent {
            self.tool_use_parent.insert(tid.to_string(), p.to_string());
        }
        self.tool_call_meta.insert(
            tid.to_string(),
            PendingToolCallMeta {
                title: pick_str(input, &["description", "title", "name"]).map(ToString::to_string),
                description: pick_str(input, &["prompt", "description"]).map(ToString::to_string),
                role_label: pick_str(input, &["subagent_type", "role", "agent_type"])
                    .map(ToString::to_string),
                model_id: pick_str(input, &["model"]).map(ToString::to_string),
                parent_tool_use_id: valid_parent.map(ToString::to_string),
            },
        );
    }

    pub fn resolve_parent_tool_use_id(
        &mut self,
        parent_tool_use_id: Option<&str>,
        turn_id: &str,
    ) -> (Option<String>, Vec<AgentEvent>) {
        let Some(call_id) = parent_tool_use_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return (None, Vec::new());
        };
        self.ensure_subagent_for_tool_use(call_id, turn_id, 0)
    }

    fn ensure_subagent_for_tool_use(
        &mut self,
        tool_use_id: &str,
        turn_id: &str,
        recursion_depth: usize,
    ) -> (Option<String>, Vec<AgentEvent>) {
        if let Some(canonical) = self.canonical_by_tool_use.get(tool_use_id) {
            return (Some(canonical.clone()), Vec::new());
        }
        if let Some(prov) = self.provisional_by_tool_use.get(tool_use_id) {
            return (Some(prov.clone()), Vec::new());
        }

        let mut pre_events = Vec::new();
        let meta = self.tool_call_meta.get(tool_use_id).cloned();
        let outer_parent_call = self
            .tool_use_parent
            .get(tool_use_id)
            .cloned()
            .or_else(|| meta.as_ref().and_then(|m| m.parent_tool_use_id.clone()));

        let parent_subagent_id = if recursion_depth + 1 < MAX_SUBAGENT_NESTING_DEPTH {
            if let Some(outer_call) = outer_parent_call.as_deref() {
                if outer_call != tool_use_id {
                    let (psid, pevs) =
                        self.ensure_subagent_for_tool_use(outer_call, turn_id, recursion_depth + 1);
                    pre_events.extend(pevs);
                    psid
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let prov_id = format!("prov-{tool_use_id}");
        let safe_parent = self.validate_parent_subagent(&prov_id, parent_subagent_id.as_deref());

        self.provisional_by_tool_use
            .insert(tool_use_id.to_string(), prov_id.clone());
        self.entries.insert(
            prov_id.clone(),
            TrackedSubagent {
                status: SubagentStatus::Running,
                turn_id: turn_id.to_string(),
                parent_subagent_id: safe_parent.clone(),
            },
        );

        let title = meta
            .as_ref()
            .and_then(|m| m.title.clone())
            .unwrap_or_else(|| format!("Subagent ({tool_use_id})"));
        pre_events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: prov_id.clone(),
            turn_id: turn_id.to_string(),
            parent_subagent_id: safe_parent,
            parent_call_id: Some(tool_use_id.to_string()),
            title,
            description: meta.as_ref().and_then(|m| m.description.clone()),
            role_label: meta.as_ref().and_then(|m| m.role_label.clone()),
            model_id: meta.as_ref().and_then(|m| m.model_id.clone()),
            reasoning_effort: None,
            replaces_provisional_id: None,
        }));
        (Some(prov_id), pre_events)
    }

    pub fn handle_task_started(&mut self, v: &Value, turn_id: &str) -> Vec<AgentEvent> {
        let Some(task_id) = pick_str(v, &["task_id", "agent_id", "subagent_id", "id"]) else {
            return Vec::new();
        };
        if self.entries.contains_key(task_id) {
            return Vec::new();
        }
        let tool_use_id = pick_str(v, &["tool_use_id", "parent_call_id", "call_id"]);
        let explicit_parent_call = pick_str(v, &["parent_tool_use_id"]);
        let explicit_parent_task = pick_str(v, &["parent_task_id", "parent_subagent_id"]);

        if let (Some(tuid), Some(pcall)) = (tool_use_id, explicit_parent_call) {
            if self.can_link_tool_use_parent(tuid, pcall) {
                self.tool_use_parent
                    .insert(tuid.to_string(), pcall.to_string());
            }
        }

        let mut events = Vec::new();
        let outer_parent_call = explicit_parent_call
            .map(ToString::to_string)
            .or_else(|| tool_use_id.and_then(|t| self.tool_use_parent.get(t).cloned()))
            .or_else(|| {
                tool_use_id
                    .and_then(|t| self.tool_call_meta.get(t))
                    .and_then(|m| m.parent_tool_use_id.clone())
            });

        let raw_parent = if let Some(pt) = explicit_parent_task {
            if !self.entries.contains_key(pt) && pt != task_id {
                self.entries.insert(
                    pt.to_string(),
                    TrackedSubagent {
                        status: SubagentStatus::Running,
                        turn_id: turn_id.to_string(),
                        parent_subagent_id: None,
                    },
                );
                events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: pt.to_string(),
                    turn_id: turn_id.to_string(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: pt.to_string(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }));
            }
            Some(pt.to_string())
        } else if let Some(pcall) = outer_parent_call.as_deref() {
            if Some(pcall) != tool_use_id {
                let (psid, pevs) = self.ensure_subagent_for_tool_use(pcall, turn_id, 0);
                events.extend(pevs);
                psid
            } else {
                None
            }
        } else {
            None
        };

        let replaces_provisional_id = tool_use_id
            .and_then(|tuid| self.provisional_by_tool_use.remove(tuid))
            .filter(|pid| self.entries.contains_key(pid));
        let mut inherited_parent = None;
        if let Some(prov_id) = replaces_provisional_id.as_deref() {
            if let Some(old) = self.entries.remove(prov_id) {
                inherited_parent = old.parent_subagent_id;
            }
            for entry in self.entries.values_mut() {
                if entry.parent_subagent_id.as_deref() == Some(prov_id) {
                    entry.parent_subagent_id = Some(task_id.to_string());
                }
            }
        }

        let effective_parent = self.validate_parent_subagent(
            task_id,
            raw_parent.as_deref().or(inherited_parent.as_deref()),
        );
        if let Some(tuid) = tool_use_id {
            self.canonical_by_tool_use
                .insert(tuid.to_string(), task_id.to_string());
        }
        self.entries.insert(
            task_id.to_string(),
            TrackedSubagent {
                status: SubagentStatus::Running,
                turn_id: turn_id.to_string(),
                parent_subagent_id: effective_parent.clone(),
            },
        );

        let meta = tool_use_id.and_then(|t| self.tool_call_meta.get(t));
        let title = pick_str(v, &["description", "title", "name"])
            .map(ToString::to_string)
            .or_else(|| meta.and_then(|m| m.title.clone()))
            .unwrap_or_else(|| task_id.to_string());

        events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: task_id.to_string(),
            turn_id: turn_id.to_string(),
            parent_subagent_id: effective_parent,
            parent_call_id: tool_use_id.map(ToString::to_string),
            title,
            description: pick_str(v, &["prompt", "description"])
                .map(ToString::to_string)
                .or_else(|| meta.and_then(|m| m.description.clone())),
            role_label: pick_str(v, &["task_type", "subagent_type", "role"])
                .map(ToString::to_string)
                .or_else(|| meta.and_then(|m| m.role_label.clone())),
            model_id: pick_str(v, &["model", "model_id"])
                .map(ToString::to_string)
                .or_else(|| meta.and_then(|m| m.model_id.clone())),
            reasoning_effort: pick_str(v, &["reasoning_effort", "effort"]).map(ToString::to_string),
            replaces_provisional_id,
        }));
        events
    }

    /// 处理 `system` `subtype == "task_progress"` 进度帧：默认保持 `Running`，绝不提前收口为终态。
    pub fn handle_task_progress(&mut self, v: &Value, turn_id: &str) -> Vec<AgentEvent> {
        let Some(task_id) = pick_str(v, &["task_id", "agent_id", "subagent_id", "id"])
            .map(ToString::to_string)
            .or_else(|| {
                pick_str(v, &["tool_use_id"]).and_then(|t| {
                    self.canonical_by_tool_use
                        .get(t)
                        .or_else(|| self.provisional_by_tool_use.get(t))
                        .cloned()
                })
            })
        else {
            return Vec::new();
        };
        let mut events = Vec::new();
        if !self.entries.contains_key(&task_id) {
            events.extend(self.handle_task_started(v, turn_id));
        }
        let status = parse_status(pick_str(v, &["status", "state"]));
        if let Some(entry) = self.entries.get_mut(&task_id) {
            if is_terminal(entry.status) {
                return events;
            }
            entry.status = status;
            if !turn_id.is_empty() {
                entry.turn_id = turn_id.to_string();
            }
        }
        events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
            subagent_id: task_id,
            turn_id: turn_id.to_string(),
            status,
            title: pick_str(v, &["description", "title"]).map(ToString::to_string),
            current_action: pick_str(v, &["last_tool_name", "current_action"])
                .map(ToString::to_string),
            model_id: None,
            reasoning_effort: None,
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: None,
        }));
        events
    }

    pub fn handle_task_notification(&mut self, v: &Value, turn_id: &str) -> Vec<AgentEvent> {
        let Some(task_id) = pick_str(v, &["task_id", "agent_id", "subagent_id", "id"])
            .map(ToString::to_string)
            .or_else(|| {
                pick_str(v, &["tool_use_id"]).and_then(|t| {
                    self.canonical_by_tool_use
                        .get(t)
                        .or_else(|| self.provisional_by_tool_use.get(t))
                        .cloned()
                })
            })
        else {
            return Vec::new();
        };
        let mut events = Vec::new();
        if !self.entries.contains_key(&task_id) {
            events.extend(self.handle_task_started(v, turn_id));
        }
        let default_status = match pick_str(v, &["subtype"])
            .map(|s| s.to_ascii_lowercase())
            .as_deref()
        {
            Some("task_failed") => "failed",
            Some("task_stopped") => "stopped",
            _ => "completed",
        };
        let status = parse_status(pick_str(v, &["status", "state"]).or(Some(default_status)));
        if let Some(entry) = self.entries.get_mut(&task_id) {
            if is_terminal(entry.status) {
                return events;
            }
            entry.status = status;
        }
        if is_terminal(status) {
            events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: task_id,
                turn_id: turn_id.to_string(),
                status,
                summary: pick_str(v, &["summary", "result"]).map(ToString::to_string),
                error: pick_str(v, &["error"]).map(ToString::to_string),
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: None,
            }));
        } else {
            events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                subagent_id: task_id,
                turn_id: turn_id.to_string(),
                status,
                title: pick_str(v, &["description", "title"]).map(ToString::to_string),
                current_action: pick_str(v, &["last_tool_name", "current_action"])
                    .map(ToString::to_string),
                model_id: None,
                reasoning_effort: None,
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: None,
            }));
        }
        events
    }

    pub fn handle_tool_result(
        &mut self,
        tool_use_id: &str,
        is_error: bool,
        output: &str,
        turn_id: &str,
    ) -> Option<AgentEvent> {
        let sid = self
            .canonical_by_tool_use
            .get(tool_use_id)
            .or_else(|| self.provisional_by_tool_use.get(tool_use_id))
            .cloned()?;
        let entry = self.entries.get_mut(&sid)?;
        if is_terminal(entry.status) || entry.status == SubagentStatus::Parked {
            return None;
        }
        let status = if is_error {
            SubagentStatus::Failed
        } else {
            SubagentStatus::Completed
        };
        entry.status = status;
        let trimmed = output.trim();
        Some(AgentEvent::SubagentFinished(SubagentFinishedEvent {
            subagent_id: sid,
            turn_id: turn_id.to_string(),
            status,
            summary: (!is_error && !trimmed.is_empty()).then(|| trimmed.to_string()),
            error: (is_error && !trimmed.is_empty()).then(|| trimmed.to_string()),
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: None,
        }))
    }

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
                e.turn_id == turn_id && !is_terminal(e.status) && e.status != SubagentStatus::Parked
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
                    .then(|| "父轮次异常结束，子代理已收口".to_string()),
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: None,
            }));
        }
        events
    }
}

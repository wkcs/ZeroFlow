//! Claude Code 嵌套 Subagent 状态追踪、乱序临时 ID 原地合并（`replaces_provisional_id`）、
//! 8 层防环父子表与轮次孤儿收口。

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, SubagentFinishedEvent, SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent,
};

/// 嵌套 Subagent 最大父子链深度（防环与防恶意递归上限）。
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
    run_in_background: bool,
}

/// 跟踪单个 Claude 热会话内的原生 Subagent 嵌套树、乱序 provisional 映射与生命周期。
#[derive(Debug, Default)]
pub struct ClaudeSubagentTracker {
    entries: HashMap<String, TrackedSubagent>,
    /// `tool_use_id` -> 临时 `prov-*` ID
    provisional_by_tool_use: HashMap<String, String>,
    /// `tool_use_id` -> 规范 `task_id` / `subagent_id`
    canonical_by_tool_use: HashMap<String, String>,
    /// 已被合并替换的 `prov_id` -> `canonical_id`（用于 `stop_subagent` 等后续引用重定向）
    replaced_provisional_to_canonical: HashMap<String, String>,
    /// `child_tool_use_id` -> `parent_tool_use_id`（记录嵌套调用结构）
    tool_use_parent: HashMap<String, String>,
    /// `Agent`/`Task` `tool_use` 块携带的标题、角色、模型等元数据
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
        "waiting" | "waiting_permission" | "waiting_input" | "blocked" => SubagentStatus::Waiting,
        "parked" | "idle" | "background" | "sleeping" => SubagentStatus::Parked,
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

impl ClaudeSubagentTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否持有处于 `Parked` 停泊态的后台子代理（供 `health_check().has_active_background_work` 使用）。
    pub fn has_parked_subagents(&self) -> bool {
        self.entries
            .values()
            .any(|e| e.status == SubagentStatus::Parked)
    }

    /// 解析实际可停止的活跃子代理 ID（若传入已被替换的 provisional ID，自动重定向到规范 ID）。
    pub fn resolve_active_subagent_id(&self, raw_id: &str) -> Option<String> {
        let mut cur = raw_id;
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

    /// 将指定子代理幂等地标记为 `Stopped`；若已处终态则返回 `None` 避免重复发射终态事件。
    pub fn mark_stopped(&mut self, subagent_id: &str, turn_id: &str) -> Option<AgentEvent> {
        let resolved = self.resolve_active_subagent_id(subagent_id)?;
        let entry = self.entries.get_mut(&resolved)?;
        if is_terminal(entry.status) {
            return None;
        }
        entry.status = SubagentStatus::Stopped;
        let tid = if !turn_id.is_empty() {
            turn_id.to_string()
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
            tool_calls_count: None,
        }))
    }

    /// 跨轮次清理已终结条目，保留常驻 `Parked` 子代理及其映射。
    pub fn reset_for_new_turn(&mut self) {
        self.entries.retain(|_, v| v.status == SubagentStatus::Parked);
        self.provisional_by_tool_use
            .retain(|_, sid| self.entries.contains_key(sid));
        self.canonical_by_tool_use
            .retain(|_, sid| self.entries.contains_key(sid));
        self.replaced_provisional_to_canonical
            .retain(|_, sid| self.entries.contains_key(sid));
        self.tool_use_parent.clear();
        self.tool_call_meta.clear();
    }

    /// 记录 `assistant` 帧中出现的 `Agent`/`Task` `tool_use` 元数据与父子调用链（防环防超深）。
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

        let title = pick_str(input, &["description", "title", "name"]).map(ToString::to_string);
        let description = pick_str(input, &["prompt", "description"]).map(ToString::to_string);
        let role_label =
            pick_str(input, &["subagent_type", "role", "agent_type"]).map(ToString::to_string);
        let model_id = pick_str(input, &["model"]).map(ToString::to_string);
        let run_in_background = input
            .get("run_in_background")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        self.tool_call_meta.insert(
            tid.to_string(),
            PendingToolCallMeta {
                title,
                description,
                role_label,
                model_id,
                parent_tool_use_id: valid_parent.map(ToString::to_string),
                run_in_background,
            },
        );
    }

    /// 校验在 `tool_use_parent` 中建立 `child -> parent` 是否构成环路或超出 8 层深度上限。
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

    /// 校验在 `entries` 中将 `child_sid` 挂载到 `parent_sid` 下是否安全（防自环、防环路、深度 ≤ 8）。
    fn validate_parent_subagent(&self, child_sid: &str, candidate_parent: Option<&str>) -> Option<String> {
        let parent = candidate_parent?.trim();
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

    /// 为携带 `parent_tool_use_id` 的流式帧/工具帧/权限请求解析归属的 `subagent_id`。
    /// 若该 `parent_tool_use_id` 对应的 `task_started` 尚未到达，则先生成临时 `prov-<id>` 并发射
    /// 前置 `SubagentStarted`，待规范 ID 到达后再通过 `replaces_provisional_id` 原地合并。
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

    /// 解析 `system` `subtype == "task_started"` 帧：如存在乱序临时 ID 则原地合并并重指向子项。
    pub fn handle_task_started(&mut self, v: &Value, turn_id: &str) -> Vec<AgentEvent> {
        let Some(task_id) = pick_str(v, &["task_id", "agent_id", "subagent_id", "id"]) else {
            return Vec::new();
        };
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

        // 若已经追踪过该规范 task_id，仅更新非终态字段而不重复发 Started
        if self.entries.contains_key(task_id) {
            return events;
        }

        // 解析父 Subagent ID：优先显式 parent_task_id，其次由 parent_tool_use_id 或 tool_use_parent 链解析
        let outer_parent_call = explicit_parent_call
            .map(ToString::to_string)
            .or_else(|| tool_use_id.and_then(|t| self.tool_use_parent.get(t).cloned()))
            .or_else(|| {
                tool_use_id
                    .and_then(|t| self.tool_call_meta.get(t))
                    .and_then(|m| m.parent_tool_use_id.clone())
            });

        let raw_parent_sid = if let Some(pt) = explicit_parent_task {
            let resolved_pt = self
                .replaced_provisional_to_canonical
                .get(pt)
                .map(String::as_str)
                .unwrap_or(pt);
            if !self.entries.contains_key(resolved_pt) && resolved_pt != task_id {
                self.entries.insert(
                    resolved_pt.to_string(),
                    TrackedSubagent {
                        status: SubagentStatus::Running,
                        turn_id: turn_id.to_string(),
                        parent_subagent_id: None,
                    },
                );
                events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: resolved_pt.to_string(),
                    turn_id: turn_id.to_string(),
                    parent_subagent_id: None,
                    parent_call_id: None,
                    title: resolved_pt.to_string(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                }));
            }
            Some(resolved_pt.to_string())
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

        // 检查是否存在待原地合并的乱序 provisional ID
        let replaces_provisional_id = tool_use_id
            .and_then(|tuid| self.provisional_by_tool_use.remove(tuid))
            .filter(|pid| self.entries.contains_key(pid));

        let mut inherited_parent = None;
        if let Some(prov_id) = replaces_provisional_id.as_deref() {
            if let Some(old) = self.entries.remove(prov_id) {
                inherited_parent = old.parent_subagent_id;
            }
            self.replaced_provisional_to_canonical
                .insert(prov_id.to_string(), task_id.to_string());
            // 将所有挂在旧 provisional 下的子孙条目重指向规范 task_id
            for entry in self.entries.values_mut() {
                if entry.parent_subagent_id.as_deref() == Some(prov_id) {
                    entry.parent_subagent_id = Some(task_id.to_string());
                }
            }
        }

        let effective_parent = self.validate_parent_subagent(
            task_id,
            raw_parent_sid.as_deref().or(inherited_parent.as_deref()),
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
        let description = pick_str(v, &["prompt", "description"])
            .map(ToString::to_string)
            .or_else(|| meta.and_then(|m| m.description.clone()));
        let role_label = pick_str(v, &["task_type", "subagent_type", "role_label", "role"])
            .map(ToString::to_string)
            .or_else(|| meta.and_then(|m| m.role_label.clone()));
        let model_id = pick_str(v, &["model", "model_id"])
            .map(ToString::to_string)
            .or_else(|| meta.and_then(|m| m.model_id.clone()));
        let reasoning_effort =
            pick_str(v, &["reasoning_effort", "effort"]).map(ToString::to_string);

        events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: task_id.to_string(),
            turn_id: turn_id.to_string(),
            parent_subagent_id: effective_parent,
            parent_call_id: tool_use_id.map(ToString::to_string),
            title,
            description,
            role_label,
            model_id,
            reasoning_effort,
            replaces_provisional_id,
        }));

        events
    }

    /// 解析 `system` `subtype == "task_progress"` 帧并更新子代理运行态/用量。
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

        let usage = v.get("usage");
        let input_tokens = usage
            .and_then(|u| u.get("input_tokens").or_else(|| u.get("total_tokens")))
            .and_then(Value::as_u64);
        let output_tokens = usage
            .and_then(|u| u.get("output_tokens"))
            .and_then(Value::as_u64);
        let tool_calls_count = usage
            .and_then(|u| u.get("tool_uses").or_else(|| u.get("tool_calls_count")))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());

        events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
            subagent_id: task_id,
            turn_id: turn_id.to_string(),
            status,
            title: pick_str(v, &["description", "title"]).map(ToString::to_string),
            current_action: pick_str(v, &["last_tool_name", "current_action", "action"])
                .map(ToString::to_string),
            model_id: pick_str(v, &["model", "model_id"]).map(ToString::to_string),
            reasoning_effort: pick_str(v, &["reasoning_effort", "effort"]).map(ToString::to_string),
            input_tokens,
            output_tokens,
            tool_calls_count,
        }));
        events
    }

    /// 解析 `system` `subtype == "task_notification"` 等终态/停泊态帧。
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

        let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
        let inferred_status = pick_str(v, &["status", "state"]).or(match subtype {
            "task_completed" | "task_finished" => Some("completed"),
            "task_failed" => Some("failed"),
            "task_stopped" => Some("stopped"),
            _ => Some("completed"),
        });
        let status = parse_status(inferred_status);

        if let Some(entry) = self.entries.get_mut(&task_id) {
            if is_terminal(entry.status) {
                return events;
            }
            entry.status = status;
        }

        let usage = v.get("usage");
        let input_tokens = usage
            .and_then(|u| u.get("input_tokens").or_else(|| u.get("total_tokens")))
            .and_then(Value::as_u64);
        let output_tokens = usage
            .and_then(|u| u.get("output_tokens"))
            .and_then(Value::as_u64);
        let tool_calls_count = usage
            .and_then(|u| u.get("tool_uses").or_else(|| u.get("tool_calls_count")))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok());

        if is_terminal(status) {
            events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: task_id,
                turn_id: turn_id.to_string(),
                status,
                summary: pick_str(v, &["summary", "result", "output"]).map(ToString::to_string),
                error: pick_str(v, &["error", "error_message"]).map(ToString::to_string),
                input_tokens,
                output_tokens,
                tool_calls_count,
            }));
        } else {
            events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                subagent_id: task_id,
                turn_id: turn_id.to_string(),
                status,
                title: pick_str(v, &["description", "title"]).map(ToString::to_string),
                current_action: pick_str(v, &["summary", "current_action"])
                    .map(ToString::to_string),
                model_id: None,
                reasoning_effort: None,
                input_tokens,
                output_tokens,
                tool_calls_count,
            }));
        }
        events
    }

    /// 当主/父会话收到 `Agent`/`Task` 对应的 `tool_result` 时，若该子代理未标记为后台停泊且未终结，
    /// 则确定性收口为 `Completed`/`Failed`（兼容不发 `task_notification` 的旧版 CLI）。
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
        let is_bg = self
            .tool_call_meta
            .get(tool_use_id)
            .is_some_and(|m| m.run_in_background);
        let entry = self.entries.get_mut(&sid)?;
        if is_terminal(entry.status) || entry.status == SubagentStatus::Parked {
            return None;
        }
        if is_bg && !is_error {
            entry.status = SubagentStatus::Parked;
            return Some(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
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

    /// 轮次结束/失败/中断时确定性收口本轮内所有非终态且非 `Parked` 的孤儿子代理。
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

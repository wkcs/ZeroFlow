//! ACP v3 `session/update` 扩展解析：`subagent_update`（含嵌套、乱序临时 ID 合并与 `parked` 态）
//! 及 `available_commands_update`。

use std::collections::HashMap;

use serde_json::Value;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, SlashCommandDescriptor, SubagentFinishedEvent, SubagentStartedEvent,
    SubagentStatus, SubagentUpdatedEvent,
};

#[derive(Debug, Clone)]
struct TrackedSubagent {
    status: SubagentStatus,
    turn_id: String,
}

/// 跟踪单个 ACP 会话内的原生 Subagent 生命周期、嵌套关系与乱序临时 ID 映射。
#[derive(Debug, Default)]
pub struct AcpSubagentTracker {
    entries: HashMap<String, TrackedSubagent>,
    provisional_by_parent_call: HashMap<String, String>,
    canonical_by_parent_call: HashMap<String, String>,
}

fn is_terminal(status: SubagentStatus) -> bool {
    matches!(
        status,
        SubagentStatus::Completed | SubagentStatus::Failed | SubagentStatus::Stopped
    )
}

fn parse_subagent_status(raw: Option<&str>) -> SubagentStatus {
    match raw.map(str::trim).unwrap_or("").to_ascii_lowercase().as_str() {
        "waiting" | "waiting_permission" | "waiting_input" | "blocked" => SubagentStatus::Waiting,
        "parked" | "idle" | "background" | "sleeping" => SubagentStatus::Parked,
        "completed" | "complete" | "done" | "succeeded" | "success" => SubagentStatus::Completed,
        "failed" | "fail" | "error" => SubagentStatus::Failed,
        "stopped" | "cancelled" | "canceled" | "aborted" | "interrupted" => {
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

fn pick_meta_str<'a>(params: &'a Value, update: &'a Value, keys: &[&str]) -> Option<&'a str> {
    pick_str(update, keys)
        .or_else(|| {
            update
                .get("_meta")
                .and_then(|m| pick_str(m, keys))
        })
        .or_else(|| {
            params
                .get("_meta")
                .and_then(|m| pick_str(m, keys))
        })
}

impl AcpSubagentTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 是否持有处于 `Parked` 停泊态的常驻后台子代理（供 `health_check().has_active_background_work` 使用）。
    pub fn has_parked_subagents(&self) -> bool {
        self.entries
            .values()
            .any(|e| e.status == SubagentStatus::Parked)
    }

    /// 指定子代理当前是否处于未终结状态。
    pub fn is_active(&self, subagent_id: &str) -> bool {
        self.entries
            .get(subagent_id)
            .is_some_and(|e| !is_terminal(e.status))
    }

    /// 跨轮次清理已终结的子代理条目，保留跨轮次常驻的 `Parked` 子代理。
    pub fn reset_for_new_turn(&mut self) {
        self.entries.retain(|_, v| v.status == SubagentStatus::Parked);
        self.provisional_by_parent_call.clear();
        self.canonical_by_parent_call
            .retain(|_, sid| self.entries.contains_key(sid));
    }

    /// 为子事件（文本、思考、工具、权限请求）解析归属的 `subagent_id`。
    /// 若事件早于 `subagent_update` 到达且仅携带 `parentCallId` / `parentToolUseId`，
    /// 则创建临时 ID 并发出前置 `SubagentStarted` 供后续规范 ID 原地合并。
    pub fn resolve_child_event_subagent(
        &mut self,
        params: &Value,
        update: &Value,
        turn_id: &str,
    ) -> (Option<String>, Option<AgentEvent>) {
        if let Some(sid) = pick_meta_str(params, update, &["subagentId", "subagent_id"]) {
            if !self.entries.contains_key(sid) {
                self.entries.insert(
                    sid.to_string(),
                    TrackedSubagent {
                        status: SubagentStatus::Running,
                        turn_id: turn_id.to_string(),
                    },
                );
                let parent_call_id = pick_meta_str(
                    params,
                    update,
                    &["parentCallId", "parent_call_id", "parentToolUseId", "parent_tool_use_id"],
                )
                .map(ToString::to_string);
                if let Some(pc) = parent_call_id.as_deref() {
                    self.canonical_by_parent_call
                        .insert(pc.to_string(), sid.to_string());
                }
                let ev = AgentEvent::SubagentStarted(SubagentStartedEvent {
                    subagent_id: sid.to_string(),
                    turn_id: turn_id.to_string(),
                    parent_subagent_id: pick_meta_str(
                        params,
                        update,
                        &["parentSubagentId", "parent_subagent_id"],
                    )
                    .filter(|pid| self.entries.contains_key(*pid))
                    .map(ToString::to_string),
                    parent_call_id,
                    title: sid.to_string(),
                    description: None,
                    role_label: None,
                    model_id: None,
                    reasoning_effort: None,
                    replaces_provisional_id: None,
                });
                return (Some(sid.to_string()), Some(ev));
            }
            return (Some(sid.to_string()), None);
        }

        let parent_call_id = pick_meta_str(
            params,
            update,
            &[
                "parentCallId",
                "parent_call_id",
                "parentToolUseId",
                "parent_tool_use_id",
            ],
        );
        if let Some(call_id) = parent_call_id {
            if let Some(canonical) = self.canonical_by_parent_call.get(call_id) {
                return (Some(canonical.clone()), None);
            }
            if let Some(prov) = self.provisional_by_parent_call.get(call_id) {
                return (Some(prov.clone()), None);
            }
            let prov_id = format!("prov-{call_id}");
            self.provisional_by_parent_call
                .insert(call_id.to_string(), prov_id.clone());
            self.entries.insert(
                prov_id.clone(),
                TrackedSubagent {
                    status: SubagentStatus::Running,
                    turn_id: turn_id.to_string(),
                },
            );
            let ev = AgentEvent::SubagentStarted(SubagentStartedEvent {
                subagent_id: prov_id.clone(),
                turn_id: turn_id.to_string(),
                parent_subagent_id: None,
                parent_call_id: Some(call_id.to_string()),
                title: format!("Subagent ({call_id})"),
                description: None,
                role_label: None,
                model_id: None,
                reasoning_effort: None,
                replaces_provisional_id: None,
            });
            return (Some(prov_id), Some(ev));
        }

        (None, None)
    }

    /// 解析 ACP `subagent_update` 通知并发射 `SubagentStarted` / `SubagentUpdated` / `SubagentFinished`。
    pub fn handle_subagent_update(&mut self, update: &Value, turn_id: &str) -> Vec<AgentEvent> {
        let Some(subagent_id) = pick_str(update, &["subagentId", "subagent_id", "id"]) else {
            return Vec::new();
        };
        let status = parse_subagent_status(pick_str(update, &["status", "state"]));
        let parent_subagent_id = pick_str(update, &["parentSubagentId", "parent_subagent_id"])
            .or_else(|| {
                update
                    .get("_meta")
                    .and_then(|m| pick_str(m, &["parentSubagentId", "parent_subagent_id"]))
            })
            .filter(|pid| *pid != subagent_id)
            .map(ToString::to_string);
        let parent_call_id = pick_str(
            update,
            &[
                "parentCallId",
                "parent_call_id",
                "parentToolUseId",
                "parent_tool_use_id",
            ],
        )
        .or_else(|| {
            update.get("_meta").and_then(|m| {
                pick_str(
                    m,
                    &[
                        "parentCallId",
                        "parent_call_id",
                        "parentToolUseId",
                        "parent_tool_use_id",
                    ],
                )
            })
        })
        .map(ToString::to_string);

        let title = pick_str(update, &["title", "name"]).map(ToString::to_string);
        let description = pick_str(update, &["description"]).map(ToString::to_string);
        let role_label = pick_str(update, &["roleLabel", "role_label", "role"]).map(ToString::to_string);
        let model_id = pick_str(update, &["modelId", "model_id", "model"]).map(ToString::to_string);
        let reasoning_effort =
            pick_str(update, &["reasoningEffort", "reasoning_effort", "effort"])
                .map(ToString::to_string);
        let current_action =
            pick_str(update, &["currentAction", "current_action", "action"]).map(ToString::to_string);
        let summary = pick_str(update, &["summary", "result"]).map(ToString::to_string);
        let error = pick_str(update, &["error", "errorMessage"]).map(ToString::to_string);
        let input_tokens = update
            .get("inputTokens")
            .or_else(|| update.get("input_tokens"))
            .and_then(Value::as_u64);
        let output_tokens = update
            .get("outputTokens")
            .or_else(|| update.get("output_tokens"))
            .and_then(Value::as_u64);
        let tool_calls_count = update
            .get("toolCallsCount")
            .or_else(|| update.get("tool_calls_count"))
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok());

        let mut events = Vec::new();

        if !self.entries.contains_key(subagent_id) {
            // 若父子代理声明早于父自身到达，先补发父代理启动事件，保证契约拓扑合法
            if let Some(pid) = parent_subagent_id.as_deref() {
                if !self.entries.contains_key(pid) {
                    self.entries.insert(
                        pid.to_string(),
                        TrackedSubagent {
                            status: SubagentStatus::Running,
                            turn_id: turn_id.to_string(),
                        },
                    );
                    events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                        subagent_id: pid.to_string(),
                        turn_id: turn_id.to_string(),
                        parent_subagent_id: None,
                        parent_call_id: None,
                        title: pid.to_string(),
                        description: None,
                        role_label: None,
                        model_id: None,
                        reasoning_effort: None,
                        replaces_provisional_id: None,
                    }));
                }
            }

            // 识别需原地替换的乱序临时 ID
            let explicit_prov = pick_str(
                update,
                &["replacesProvisionalId", "replaces_provisional_id"],
            )
            .filter(|pid| self.entries.contains_key(*pid))
            .map(ToString::to_string);
            let call_prov = parent_call_id
                .as_deref()
                .and_then(|cid| self.provisional_by_parent_call.remove(cid))
                .filter(|pid| self.entries.contains_key(pid));
            let replaces_provisional_id = explicit_prov.or(call_prov);
            if let Some(prov_id) = replaces_provisional_id.as_deref() {
                self.entries.remove(prov_id);
                self.provisional_by_parent_call
                    .retain(|_, v| v != prov_id);
            }

            if let Some(cid) = parent_call_id.as_deref() {
                self.canonical_by_parent_call
                    .insert(cid.to_string(), subagent_id.to_string());
            }
            self.entries.insert(
                subagent_id.to_string(),
                TrackedSubagent {
                    status,
                    turn_id: turn_id.to_string(),
                },
            );

            events.push(AgentEvent::SubagentStarted(SubagentStartedEvent {
                subagent_id: subagent_id.to_string(),
                turn_id: turn_id.to_string(),
                parent_subagent_id,
                parent_call_id,
                title: title.clone().unwrap_or_else(|| subagent_id.to_string()),
                description,
                role_label,
                model_id: model_id.clone(),
                reasoning_effort: reasoning_effort.clone(),
                replaces_provisional_id,
            }));

            if is_terminal(status) {
                events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                    subagent_id: subagent_id.to_string(),
                    turn_id: turn_id.to_string(),
                    status,
                    summary,
                    error,
                    input_tokens,
                    output_tokens,
                    tool_calls_count,
                }));
            } else if status != SubagentStatus::Running
                || current_action.is_some()
                || input_tokens.is_some()
                || output_tokens.is_some()
                || tool_calls_count.is_some()
            {
                events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                    subagent_id: subagent_id.to_string(),
                    turn_id: turn_id.to_string(),
                    status,
                    title,
                    current_action,
                    model_id,
                    reasoning_effort,
                    input_tokens,
                    output_tokens,
                    tool_calls_count,
                }));
            }
            return events;
        }

        if let Some(entry) = self.entries.get_mut(subagent_id) {
            if !is_terminal(status) && !turn_id.is_empty() {
                entry.turn_id = turn_id.to_string();
            }
            entry.status = status;
        }

        if is_terminal(status) {
            events.push(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                subagent_id: subagent_id.to_string(),
                turn_id: turn_id.to_string(),
                status,
                summary,
                error,
                input_tokens,
                output_tokens,
                tool_calls_count,
            }));
        } else {
            events.push(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                subagent_id: subagent_id.to_string(),
                turn_id: turn_id.to_string(),
                status,
                title,
                current_action,
                model_id,
                reasoning_effort,
                input_tokens,
                output_tokens,
                tool_calls_count,
            }));
        }

        events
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
                error: if terminal_status == SubagentStatus::Failed {
                    Some("父轮次异常结束，子代理已收口".into())
                } else {
                    None
                },
                input_tokens: None,
                output_tokens: None,
                tool_calls_count: None,
            }));
        }
        events
    }
}

/// 解析 ACP `available_commands_update` 通知为 `SlashCommandDescriptor` 列表。
pub fn parse_available_commands_update(update: &Value) -> Vec<SlashCommandDescriptor> {
    let Some(arr) = update
        .get("availableCommands")
        .or_else(|| update.get("available_commands"))
        .or_else(|| update.get("commands"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for item in arr {
        let Some(raw_name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|s| s.trim_start_matches('/'))
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(raw_name.to_ascii_lowercase()) {
            continue;
        }
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let argument_hint = item
            .pointer("/input/hint")
            .or_else(|| item.get("argumentHint"))
            .or_else(|| item.get("argument_hint"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let source = item
            .get("source")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("acp")
            .to_string();
        let raw_kind = item.get("kind").and_then(Value::as_str);
        let kind = crate::command_scan::classify_slash_command_kind(
            raw_name,
            Some(&source),
            raw_kind,
        );
        let mut aliases = Vec::new();
        if let Some(arr_aliases) = item.get("aliases").and_then(Value::as_array) {
            for a in arr_aliases {
                if let Some(s) = a
                    .as_str()
                    .map(str::trim)
                    .map(|s| s.trim_start_matches('/'))
                    .filter(|s| !s.is_empty())
                {
                    if !s.eq_ignore_ascii_case(raw_name)
                        && !aliases.iter().any(|old: &String| old.eq_ignore_ascii_case(s))
                    {
                        aliases.push(s.to_string());
                    }
                }
            }
        } else if let Some(single) = item
            .get("aliases")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|s| s.trim_start_matches('/'))
            .filter(|s| !s.is_empty())
        {
            if !single.eq_ignore_ascii_case(raw_name) {
                aliases.push(single.to_string());
            }
        }
        let insert_only = item
            .get("insertOnly")
            .or_else(|| item.get("insert_only"))
            .and_then(Value::as_bool)
            .unwrap_or_else(|| {
                crate::command_scan::detect_insert_only_template("", argument_hint.as_deref())
            });
        out.push(SlashCommandDescriptor {
            name: raw_name.to_string(),
            description,
            argument_hint,
            kind,
            source: Some(source),
            aliases,
            insert_only,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tracker_merges_provisional_id_and_finalizes_non_parked_orphans() {
        let mut tracker = AcpSubagentTracker::new();
        let params = json!({});
        let child_msg = json!({
            "sessionUpdate": "agent_message_chunk",
            "_meta": { "parentCallId": "call-1" }
        });
        let (sid, ev) = tracker.resolve_child_event_subagent(&params, &child_msg, "t1");
        assert_eq!(sid.as_deref(), Some("prov-call-1"));
        assert!(matches!(ev, Some(AgentEvent::SubagentStarted(_))));

        let canonical_events = tracker.handle_subagent_update(
            &json!({
                "subagentId": "sub-real",
                "parentCallId": "call-1",
                "title": "Worker",
                "status": "running"
            }),
            "t1",
        );
        assert!(canonical_events.iter().any(|e| matches!(
            e,
            AgentEvent::SubagentStarted(s)
                if s.subagent_id == "sub-real"
                    && s.replaces_provisional_id.as_deref() == Some("prov-call-1")
        )));

        let parked_events = tracker.handle_subagent_update(
            &json!({
                "subagentId": "sub-parked",
                "title": "Watcher",
                "status": "parked"
            }),
            "t1",
        );
        assert!(parked_events.iter().any(|e| matches!(
            e,
            AgentEvent::SubagentUpdated(u)
                if u.subagent_id == "sub-parked" && u.status == SubagentStatus::Parked
        )));
        assert!(tracker.has_parked_subagents());

        let orphans = tracker.finalize_turn_orphans("t1", false, false);
        assert_eq!(orphans.len(), 1);
        assert!(matches!(
            &orphans[0],
            AgentEvent::SubagentFinished(f)
                if f.subagent_id == "sub-real" && f.status == SubagentStatus::Stopped
        ));
    }

    #[test]
    fn reactivated_parked_subagent_updates_turn_id_for_orphan_finalization() {
        let mut tracker = AcpSubagentTracker::new();
        let _ = tracker.handle_subagent_update(
            &json!({
                "subagentId": "sub-watch",
                "title": "Watcher",
                "status": "parked"
            }),
            "t1",
        );
        assert!(tracker.finalize_turn_orphans("t1", false, false).is_empty());

        let reactivated = tracker.handle_subagent_update(
            &json!({
                "subagentId": "sub-watch",
                "status": "running"
            }),
            "t2",
        );
        assert!(reactivated.iter().any(|e| matches!(
            e,
            AgentEvent::SubagentUpdated(u)
                if u.subagent_id == "sub-watch"
                    && u.turn_id == "t2"
                    && u.status == SubagentStatus::Running
        )));

        assert!(tracker.finalize_turn_orphans("t1", false, true).is_empty());
        let orphans_t2 = tracker.finalize_turn_orphans("t2", false, true);
        assert_eq!(orphans_t2.len(), 1);
        assert!(matches!(
            &orphans_t2[0],
            AgentEvent::SubagentFinished(f)
                if f.subagent_id == "sub-watch"
                    && f.turn_id == "t2"
                    && f.status == SubagentStatus::Failed
        ));
    }

    #[test]
    fn parses_available_commands_update_and_strips_leading_slash() {
        let cmds = parse_available_commands_update(&json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [
                { "name": "/review", "description": "Code review", "aliases": ["/rv", "rev", "review"], "input": { "hint": "{{target}}" } },
                { "name": "review", "description": "duplicate ignored" },
                { "name": "fix", "description": "Auto fix" },
                { "name": "mcp:github:pr", "description": "PR prompt", "source": "mcp" }
            ]
        }));
        assert_eq!(cmds.len(), 3);
        assert_eq!(cmds[0].name, "review");
        assert_eq!(cmds[0].argument_hint.as_deref(), Some("{{target}}"));
        assert_eq!(cmds[0].aliases, vec!["rv", "rev"]);
        assert!(cmds[0].insert_only);
        assert_eq!(cmds[0].kind, "command");
        assert_eq!(cmds[1].name, "fix");
        assert!(!cmds[1].insert_only);
        assert_eq!(cmds[2].name, "mcp:github:pr");
        assert_eq!(cmds[2].kind, "mcp_prompt");
    }
}

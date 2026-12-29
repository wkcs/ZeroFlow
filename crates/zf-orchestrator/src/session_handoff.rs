//! 共享双轨会话交接引擎（`session_handoff`）。
//!
//! 为总编排（`orchestrator`）、工作流节点（`subagent`）与 Studio Copilot 提供统一的：
//! 1. 多通道历史记录归一化（跳过 `/clear` 边界前条目、`runtime_switch` 分割线与 `thinking`）；
//! 2. 32 KiB 严格 UTF-8 字节预算的分段裁剪算法（安全隔离外壳 + 状态头 + 配对工具证据 + 精选对话正文）；
//! 3. 双轨渐进披露只读快照落盘（`<stage_dir>/handoff-transcript.md`，POSIX `0o600` 原子写入）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};
use zf_store::{HandoffReason, TranscriptItemRecord};

/// 交接对话条目中表示人类用户的标准角色标识。
pub const HANDOFF_ROLE_HUMAN: &str = "human";
/// 交接对话条目中表示智能体助手的标准角色标识。
pub const HANDOFF_ROLE_ASSISTANT: &str = "assistant";

/// 内联交接块中用于延迟替换为规范化快照绝对路径的占位符。
pub const HANDOFF_SNAPSHOT_PATH_PLACEHOLDER: &str = "{{ZF_HANDOFF_SNAPSHOT_PATH}}";

/// 内联交接块总字节预算上限（32 KiB）。
pub const HANDOFF_TOTAL_MAX_BYTES: usize = 32 * 1024;
/// 结构化状态头字节预算上限（3 KiB）。
pub const STATE_HEADER_MAX_BYTES: usize = 3 * 1024;
/// 配对工具证据独立字节预算上限（8 KiB）。
pub const TOOL_EVIDENCE_MAX_BYTES: usize = 8 * 1024;
/// 单条消息正文字节预算上限（8 KiB）。
pub const SINGLE_MSG_MAX_BYTES: usize = 8 * 1024;
/// 单条工具调用入参预览字节上限（1 KiB）。
pub const TOOL_INPUT_MAX_BYTES: usize = 1024;
/// 单条工具调用输出预览字节上限（2 KiB）。
pub const TOOL_OUTPUT_MAX_BYTES: usize = 2048;
/// 快照文件中单条工具输出封顶字节数（64 KiB）。
pub const SNAPSHOT_TOOL_OUTPUT_MAX_BYTES: usize = 64 * 1024;
/// 快照文件总大小封顶字节数（4 MiB）。
pub const SNAPSHOT_TOTAL_MAX_BYTES: usize = 4 * 1024 * 1024;

/// 归一化后的单条配对工具调用证据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffToolEvidence {
    pub call_id: Option<String>,
    pub name: String,
    pub input_preview: String,
    pub output_preview: Option<String>,
    pub is_error: bool,
}

/// 归一化后的单轮会话历史条目（按时间正序排列）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffTurn {
    pub seq: i64,
    pub role: String,
    pub text: String,
    pub attachments: Vec<String>,
    pub tools: Vec<HandoffToolEvidence>,
    pub runtime_id: Option<String>,
}

/// 写入 `context-manifest.json` 的交接审计元数据。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestHandoffInfo {
    pub mode: String,
    pub from_runtime: Option<String>,
    pub reason: String,
    pub inline_bytes: usize,
    pub tool_evidence_count: usize,
    pub truncated: bool,
    pub snapshot_path: Option<String>,
}

/// 第一阶段纯计算产出的待落盘交接载荷。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedHandoffPayload {
    pub inline_template: String,
    pub snapshot_markdown: Option<String>,
    pub manifest_info: ManifestHandoffInfo,
}

/// 构建双轨交接载荷的输入参数。
#[derive(Debug, Clone)]
pub struct BuildHandoffInput<'a> {
    pub mode: &'a str,
    pub from_runtime: Option<&'a str>,
    pub to_runtime: &'a str,
    pub reason: HandoffReason,
    pub state_header: Option<&'a str>,
    pub turns: &'a [HandoffTurn],
    pub allow_snapshot_file: bool,
}

/// 向下取整到不超过 `idx` 的合法 UTF-8 字符边界。
fn floor_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx;
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// 向上取整到不小于 `idx` 的合法 UTF-8 字符边界。
fn ceil_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

/// 按 UTF-8 字节上限对字符串做首尾双向摘录，绝不在多字节字符中间切分。
pub fn excerpt_head_tail_utf8(input: &str, max_bytes: usize) -> (String, bool) {
    if input.len() <= max_bytes {
        return (input.to_string(), false);
    }
    if max_bytes == 0 {
        return (String::new(), true);
    }

    let worst_marker = format!("\n…[已省略 {} 字节]…\n", input.len());
    if max_bytes <= worst_marker.len() + 2 {
        let end = floor_char_boundary(input, max_bytes);
        return (input[..end].to_string(), true);
    }

    let avail = max_bytes - worst_marker.len();
    let head_budget = (avail * 60) / 100;
    let tail_budget = avail - head_budget;

    let head_end = floor_char_boundary(input, head_budget);
    let tail_start_raw = input.len().saturating_sub(tail_budget);
    let mut tail_start = ceil_char_boundary(input, tail_start_raw);
    if tail_start < head_end {
        tail_start = head_end;
    }

    let kept_bytes = head_end + (input.len() - tail_start);
    let omitted = input.len().saturating_sub(kept_bytes);
    let marker = format!("\n…[已省略 {omitted} 字节]…\n");
    let out = format!("{}{}{}", &input[..head_end], marker, &input[tail_start..]);
    if out.len() <= max_bytes {
        (out, true)
    } else {
        let end = floor_char_boundary(input, max_bytes);
        (input[..end].to_string(), true)
    }
}

/// 判断一条记录是否为会话硬边界（`/clear` 或回退边界）。
pub fn is_session_boundary_item(item: &TranscriptItemRecord) -> bool {
    if item.metadata_json.is_empty() || item.metadata_json == "{}" {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(&item.metadata_json)
        .ok()
        .and_then(|v| v.get("session_boundary").and_then(|b| b.as_bool()))
        == Some(true)
}

/// 判断一条记录是否为运行时切换分割线。
pub fn is_runtime_switch_item(item: &TranscriptItemRecord) -> bool {
    if item.metadata_json.is_empty() || item.metadata_json == "{}" {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(&item.metadata_json)
        .ok()
        .and_then(|v| v.get("runtime_switch").cloned())
        .is_some_and(|v| !v.is_null())
}

fn parse_metadata(raw: &str) -> serde_json::Value {
    if raw.is_empty() || raw == "{}" {
        return serde_json::Value::Null;
    }
    serde_json::from_str(raw).unwrap_or(serde_json::Value::Null)
}

fn extract_attachments(meta: &serde_json::Value) -> Vec<String> {
    let Some(arr) = meta.get("attachments").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            let name = entry
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let path = entry
                .get("path")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match (name, path) {
                (Some(n), Some(p)) => Some(format!("{n} ({p})")),
                (Some(n), None) => Some(n.to_string()),
                (None, Some(p)) => Some(p.to_string()),
                (None, None) => None,
            }
        })
        .collect()
}

fn json_value_to_preview(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn extract_orchestrator_tools(meta: &serde_json::Value) -> Vec<HandoffToolEvidence> {
    let mut tools = Vec::new();
    let mut seen_call_ids: HashSet<String> = HashSet::new();

    if let Some(arr) = meta.get("tool_calls").and_then(|v| v.as_array()) {
        for item in arr {
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .trim()
                .to_string();
            let call_id = item
                .get("call_id")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(cid) = call_id.as_ref() {
                seen_call_ids.insert(cid.clone());
            }
            let input_preview = item
                .get("input")
                .or_else(|| item.get("input_preview"))
                .map(json_value_to_preview)
                .unwrap_or_default();
            let output_preview = item
                .get("output")
                .or_else(|| item.get("output_preview"))
                .map(json_value_to_preview)
                .filter(|s| !s.is_empty());
            let is_error = item
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            tools.push(HandoffToolEvidence {
                call_id,
                name,
                input_preview,
                output_preview,
                is_error,
            });
        }
    }

    if let Some(arr) = meta.get("work_entries").and_then(|v| v.as_array()) {
        for item in arr {
            let kind = item
                .get("kind")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if kind.eq_ignore_ascii_case("thinking") {
                continue;
            }
            let call_id = item
                .get("call_id")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(cid) = call_id.as_ref() {
                if seen_call_ids.contains(cid) {
                    continue;
                }
                seen_call_ids.insert(cid.clone());
            }
            let Some(name) = item
                .get("name")
                .or_else(|| item.get("tool"))
                .or_else(|| item.get("title"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let input_preview = item
                .get("input")
                .or_else(|| item.get("detail"))
                .map(json_value_to_preview)
                .unwrap_or_default();
            let output_preview = item
                .get("output")
                .or_else(|| item.get("result"))
                .map(json_value_to_preview)
                .filter(|s| !s.is_empty());
            let is_error = item
                .get("is_error")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            tools.push(HandoffToolEvidence {
                call_id,
                name: name.to_string(),
                input_preview,
                output_preview,
                is_error,
            });
        }
    }

    tools
}

/// 归一化总编排通道历史记录，返回 `(turns, latest_prior_transcript_id)`。
pub fn normalize_orchestrator_transcript(items: &[TranscriptItemRecord]) -> (Vec<HandoffTurn>, i64) {
    let start = items
        .iter()
        .rposition(is_session_boundary_item)
        .map(|idx| idx + 1)
        .unwrap_or(0);

    let mut turns = Vec::new();
    let mut latest_id: i64 = 0;
    // 追踪尚未被已交付回复结算的普通 human 条目；若紧随其后的是失败系统提示，则不推进水位
    let mut pending_human_id: Option<i64> = None;

    for item in &items[start..] {
        if is_session_boundary_item(item) || is_runtime_switch_item(item) {
            continue;
        }
        if item.role.eq_ignore_ascii_case("thinking") {
            continue;
        }

        let meta = parse_metadata(&item.metadata_json);
        let text = item.content.trim().to_string();
        let attachments = if item.role == "human" {
            extract_attachments(&meta)
        } else {
            Vec::new()
        };
        let tools = if item.role == "assistant" {
            extract_orchestrator_tools(&meta)
        } else {
            Vec::new()
        };

        if text.is_empty() && attachments.is_empty() && tools.is_empty() {
            continue;
        }

        let is_error_system = item.role == "system"
            && (meta.get("is_error").and_then(|v| v.as_bool()) == Some(true)
                || meta.get("exit_status").and_then(|v| v.as_str()) == Some("failed"));
        let is_steered_human = item.role == "human"
            && meta.get("steered").and_then(|v| v.as_bool()) == Some(true);

        if is_error_system {
            // 失败轮次不推进水位，并撤销对应的未结算 human 水位
            pending_human_id = None;
        } else if item.role == "human" && !is_steered_human {
            if let Some(prev_hid) = pending_human_id.replace(item.id) {
                latest_id = latest_id.max(prev_hid);
            }
        } else {
            if let Some(hid) = pending_human_id.take() {
                latest_id = latest_id.max(hid);
            }
            latest_id = latest_id.max(item.id);
        }

        turns.push(HandoffTurn {
            seq: item.id,
            role: item.role.clone(),
            text,
            attachments,
            tools,
            runtime_id: item.runtime_id.clone(),
        });
    }

    if let Some(hid) = pending_human_id {
        latest_id = latest_id.max(hid);
    }

    (turns, latest_id)
}

/// 解析 `subagent` 通道的 `tool_call` 正文：`<cid>: <name> <input>` 或 `<cid>: <spec>`。
fn parse_subagent_tool_call(content: &str) -> HandoffToolEvidence {
    let trimmed = content.trim();
    let (call_id, rest) = match trimmed.split_once(':') {
        Some((cid, after)) => {
            let cid = cid.trim();
            let cid_opt = if cid.is_empty() {
                None
            } else {
                Some(cid.to_string())
            };
            (cid_opt, after.trim())
        }
        None => (None, trimmed),
    };

    let (name, input_preview) = match rest.split_once(char::is_whitespace) {
        Some((n, inp)) => (n.trim().to_string(), inp.trim().to_string()),
        None => (
            if rest.is_empty() {
                "tool".to_string()
            } else {
                rest.to_string()
            },
            String::new(),
        ),
    };

    HandoffToolEvidence {
        call_id,
        name,
        input_preview,
        output_preview: None,
        is_error: false,
    }
}

/// 解析 `subagent` 通道的 `tool_result` 正文：`<cid> (err=<bool>): <out>`。
fn parse_subagent_tool_result(content: &str) -> (Option<String>, bool, String) {
    let trimmed = content.trim();
    if let Some((head, out)) = trimmed.split_once(':') {
        let head = head.trim();
        let out = out.trim().to_string();
        if let Some((cid_part, err_part)) = head.split_once("(err=") {
            let cid = cid_part.trim();
            let is_error = err_part
                .trim_end_matches(')')
                .trim()
                .eq_ignore_ascii_case("true");
            return (
                if cid.is_empty() {
                    None
                } else {
                    Some(cid.to_string())
                },
                is_error,
                out,
            );
        }
        let cid = if head.is_empty() {
            None
        } else {
            Some(head.to_string())
        };
        return (cid, false, out);
    }
    (None, false, trimmed.to_string())
}

/// 归一化工作流子节点通道历史记录，返回 `(turns, latest_prior_transcript_id)`。
pub fn normalize_subagent_transcript(items: &[TranscriptItemRecord]) -> (Vec<HandoffTurn>, i64) {
    let start = items
        .iter()
        .rposition(is_session_boundary_item)
        .map(|idx| idx + 1)
        .unwrap_or(0);

    let mut turns: Vec<HandoffTurn> = Vec::new();
    let mut pending_tools: Vec<HandoffToolEvidence> = Vec::new();
    let mut pending_tools_seq: i64 = 0;
    let mut pending_tools_runtime: Option<String> = None;
    // 记录 call_id -> (turn_index, tool_index) 以便已挂载工具也能接收后续 result
    let mut call_index_in_turns: HashMap<String, (usize, usize)> = HashMap::new();
    // 记录 call_id -> pending_tools 中的索引
    let mut call_index_in_pending: HashMap<String, usize> = HashMap::new();
    let mut latest_id: i64 = 0;

    let flush_pending_as_turn = |pending: &mut Vec<HandoffToolEvidence>,
                                 pending_seq: &mut i64,
                                 pending_rt: &mut Option<String>,
                                 pending_map: &mut HashMap<String, usize>,
                                 turns: &mut Vec<HandoffTurn>,
                                 turns_map: &mut HashMap<String, (usize, usize)>| {
        if pending.is_empty() {
            return;
        }
        let turn_idx = turns.len();
        let tools = std::mem::take(pending);
        let seq = std::mem::take(pending_seq);
        let runtime_id = pending_rt.take();
        pending_map.clear();
        for (t_idx, tool) in tools.iter().enumerate() {
            if let Some(cid) = tool.call_id.as_ref() {
                turns_map.insert(cid.clone(), (turn_idx, t_idx));
            }
        }
        turns.push(HandoffTurn {
            seq,
            role: "assistant".into(),
            text: String::new(),
            attachments: Vec::new(),
            tools,
            runtime_id,
        });
    };

    for item in &items[start..] {
        if is_session_boundary_item(item) || is_runtime_switch_item(item) {
            continue;
        }
        if item.role.eq_ignore_ascii_case("thinking") {
            continue;
        }

        match item.role.as_str() {
            "tool_call" => {
                latest_id = latest_id.max(item.id);
                pending_tools_seq = pending_tools_seq.max(item.id);
                if item.runtime_id.is_some() {
                    pending_tools_runtime = item.runtime_id.clone();
                }
                let ev = parse_subagent_tool_call(&item.content);
                if let Some(cid) = ev.call_id.as_ref() {
                    call_index_in_pending.insert(cid.clone(), pending_tools.len());
                }
                pending_tools.push(ev);
            }
            "tool_result" => {
                latest_id = latest_id.max(item.id);
                let (cid_opt, is_error, output) = parse_subagent_tool_result(&item.content);
                if let Some(cid) = cid_opt.as_ref() {
                    if let Some(&p_idx) = call_index_in_pending.get(cid) {
                        let ev = &mut pending_tools[p_idx];
                        ev.is_error = is_error;
                        ev.output_preview = Some(output);
                        pending_tools_seq = pending_tools_seq.max(item.id);
                        if item.runtime_id.is_some() {
                            pending_tools_runtime = item.runtime_id.clone();
                        }
                        continue;
                    }
                    if let Some(&(turn_idx, tool_idx)) = call_index_in_turns.get(cid) {
                        let ev = &mut turns[turn_idx].tools[tool_idx];
                        ev.is_error = is_error;
                        ev.output_preview = Some(output);
                        continue;
                    }
                }
                pending_tools_seq = pending_tools_seq.max(item.id);
                if item.runtime_id.is_some() {
                    pending_tools_runtime = item.runtime_id.clone();
                }
                pending_tools.push(HandoffToolEvidence {
                    call_id: cid_opt,
                    name: "tool_result".into(),
                    input_preview: String::new(),
                    output_preview: Some(output),
                    is_error,
                });
            }
            "assistant" => {
                let text = item.content.trim().to_string();
                let meta = parse_metadata(&item.metadata_json);
                let mut tools = std::mem::take(&mut pending_tools);
                pending_tools_seq = 0;
                pending_tools_runtime = None;
                call_index_in_pending.clear();
                tools.extend(extract_orchestrator_tools(&meta));
                if text.is_empty() && tools.is_empty() {
                    continue;
                }
                latest_id = latest_id.max(item.id);
                let turn_idx = turns.len();
                for (t_idx, tool) in tools.iter().enumerate() {
                    if let Some(cid) = tool.call_id.as_ref() {
                        call_index_in_turns.insert(cid.clone(), (turn_idx, t_idx));
                    }
                }
                turns.push(HandoffTurn {
                    seq: item.id,
                    role: "assistant".into(),
                    text,
                    attachments: Vec::new(),
                    tools,
                    runtime_id: item.runtime_id.clone(),
                });
            }
            _ => {
                let text = item.content.trim().to_string();
                let meta = parse_metadata(&item.metadata_json);
                let attachments = if item.role == "human" {
                    extract_attachments(&meta)
                } else {
                    Vec::new()
                };
                if text.is_empty() && attachments.is_empty() {
                    continue;
                }
                flush_pending_as_turn(
                    &mut pending_tools,
                    &mut pending_tools_seq,
                    &mut pending_tools_runtime,
                    &mut call_index_in_pending,
                    &mut turns,
                    &mut call_index_in_turns,
                );
                let is_error_system = item.role == "system"
                    && (meta.get("is_error").and_then(|v| v.as_bool()) == Some(true)
                        || meta.get("exit_status").and_then(|v| v.as_str()) == Some("failed"));
                if !is_error_system {
                    latest_id = latest_id.max(item.id);
                }
                turns.push(HandoffTurn {
                    seq: item.id,
                    role: item.role.clone(),
                    text,
                    attachments,
                    tools: Vec::new(),
                    runtime_id: item.runtime_id.clone(),
                });
            }
        }
    }

    if !pending_tools.is_empty() {
        flush_pending_as_turn(
            &mut pending_tools,
            &mut pending_tools_seq,
            &mut pending_tools_runtime,
            &mut call_index_in_pending,
            &mut turns,
            &mut call_index_in_turns,
        );
    }

    (turns, latest_id)
}

fn is_human_role(role: &str) -> bool {
    matches!(role, HANDOFF_ROLE_HUMAN | "user")
}

fn role_label(role: &str) -> &str {
    match role {
        HANDOFF_ROLE_HUMAN | "user" => "用户",
        HANDOFF_ROLE_ASSISTANT => "助手",
        "system" => "系统",
        "tool" => "工具",
        "approval_result" => "审批裁决",
        other => other,
    }
}

fn format_tool_evidence_line(ev: &HandoffToolEvidence) -> (String, bool) {
    let mut truncated = false;
    let (inp, inp_trunc) = excerpt_head_tail_utf8(&ev.input_preview, TOOL_INPUT_MAX_BYTES);
    truncated |= inp_trunc;

    let mut line = format!("- 工具 `{}`", ev.name);
    if let Some(cid) = ev.call_id.as_deref() {
        line.push_str(&format!(" ({cid})"));
    }
    if ev.is_error {
        line.push_str(" [错误]");
    }
    if !inp.trim().is_empty() {
        line.push_str(&format!("\n  入参: {}", inp.trim()));
    }
    if let Some(out_raw) = ev.output_preview.as_deref() {
        if !out_raw.trim().is_empty() {
            let (out, out_trunc) = excerpt_head_tail_utf8(out_raw, TOOL_OUTPUT_MAX_BYTES);
            truncated |= out_trunc;
            line.push_str(&format!("\n  输出: {}", out.trim()));
        }
    }
    (line, truncated)
}

fn build_snapshot_markdown(input: &BuildHandoffInput<'_>) -> String {
    let mut md = String::new();
    md.push_str("# ZeroFlow 会话历史完整快照（只读）\n\n");
    md.push_str(&format!(
        "- 交接模式: `{}`\n- 来源运行时: `{}` -> 目标运行时: `{}`\n- 交接原因: `{}`\n\n",
        input.mode,
        input.from_runtime.unwrap_or("unknown"),
        input.to_runtime,
        input.reason.as_str()
    ));

    if let Some(header) = input.state_header.map(str::trim).filter(|s| !s.is_empty()) {
        md.push_str("## 结构化状态摘要\n\n");
        md.push_str(header);
        md.push_str("\n\n");
    }

    md.push_str("## 完整对话与工具记录\n\n");
    for (idx, turn) in input.turns.iter().enumerate() {
        let mut block = String::new();
        block.push_str(&format!(
            "### #{} [{}]{}\n\n",
            idx + 1,
            role_label(&turn.role),
            turn.runtime_id
                .as_deref()
                .map(|r| format!(" ({r})"))
                .unwrap_or_default()
        ));
        if !turn.text.trim().is_empty() {
            block.push_str(turn.text.trim());
            block.push_str("\n\n");
        }
        if !turn.attachments.is_empty() {
            block.push_str("附件:\n");
            for att in &turn.attachments {
                block.push_str(&format!("- {att}\n"));
            }
            block.push('\n');
        }
        if !turn.tools.is_empty() {
            block.push_str("工具调用:\n");
            for ev in &turn.tools {
                block.push_str(&format!("- `{}`", ev.name));
                if let Some(cid) = ev.call_id.as_deref() {
                    block.push_str(&format!(" ({cid})"));
                }
                if ev.is_error {
                    block.push_str(" [错误]");
                }
                block.push('\n');
                if !ev.input_preview.trim().is_empty() {
                    block.push_str(&format!("  入参: {}\n", ev.input_preview.trim()));
                }
                if let Some(out_raw) = ev.output_preview.as_deref() {
                    if !out_raw.trim().is_empty() {
                        let (out, _) =
                            excerpt_head_tail_utf8(out_raw, SNAPSHOT_TOOL_OUTPUT_MAX_BYTES);
                        block.push_str(&format!("  输出: {}\n", out.trim()));
                    }
                }
            }
            block.push('\n');
        }

        if md.len() + block.len() > SNAPSHOT_TOTAL_MAX_BYTES {
            let remaining = SNAPSHOT_TOTAL_MAX_BYTES.saturating_sub(md.len());
            if remaining > 64 {
                let (part, _) = excerpt_head_tail_utf8(&block, remaining);
                md.push_str(&part);
            }
            break;
        }
        md.push_str(&block);
    }

    md
}

/// 普通对话（非工作流模式）跨运行时交接的内联字节预算：仅携带用户/助手正文，不注入任何 ZeroFlow 协议文本。
pub const PLAIN_CHAT_HANDOFF_MAX_BYTES: usize = 16 * 1024;

/// 构建普通对话跨运行时交接块：按时间顺序渲染此前的用户/助手正文与附件路径，
/// 优先保留最近轮次，超出预算时省略更早轮次并标注省略数量。
///
/// 与 `build_handoff_payload` 不同，此处不包含状态头、工具证据、快照文件与 ZeroFlow 安全外壳，
/// 仅以一句中性说明 + 对话正文的形式作为新运行时的上下文。
pub fn build_plain_chat_handoff_block(
    turns: &[HandoffTurn],
    from_runtime: Option<&str>,
    budget_bytes: usize,
) -> Option<String> {
    let mut blocks: Vec<String> = Vec::new();
    for turn in turns {
        let text = turn.text.trim();
        let mut body = String::new();
        if !text.is_empty() {
            body.push_str(text);
        }
        if !turn.attachments.is_empty() {
            if !body.is_empty() {
                body.push('\n');
            }
            for att in &turn.attachments {
                body.push_str(&format!("- 附件：{att}\n"));
            }
            body = body.trim_end().to_string();
        }
        if body.is_empty() {
            continue;
        }
        let role_label = if turn.role == HANDOFF_ROLE_HUMAN {
            "用户"
        } else {
            "助手"
        };
        blocks.push(format!("【{role_label}】\n{body}"));
    }
    if blocks.is_empty() {
        return None;
    }

    let from_label = from_runtime.unwrap_or("上一运行时");
    let header_len = zf_contracts::prompts::render_prompt(
        zf_contracts::prompts::PromptTemplate::CrossRuntimeHandoff,
        &zf_contracts::prompts::CrossRuntimeHandoffVm {
            mode: "plain_chat".into(),
            from_label: from_label.to_string(),
            omitted_turns: 0,
            body: String::new(),
            ..Default::default()
        },
    )
    .text
    .len()
        + 2;
    let separator = "\n\n";

    // 从最新轮次向前装入预算，保证最近上下文优先
    let mut kept_latest_first: Vec<&str> = Vec::new();
    let mut used = header_len;
    for block in blocks.iter().rev() {
        let cost = block.len() + if kept_latest_first.is_empty() { 0 } else { separator.len() };
        if used + cost > budget_bytes {
            break;
        }
        used += cost;
        kept_latest_first.push(block.as_str());
    }

    // 按时间顺序渲染保留轮次，并在前面标注被省略的更早轮次数量
    let render = |kept: &[&str]| -> String {
        let omitted = blocks.len() - kept.len();
        zf_contracts::prompts::render_prompt(
            zf_contracts::prompts::PromptTemplate::CrossRuntimeHandoff,
            &zf_contracts::prompts::CrossRuntimeHandoffVm {
                mode: "plain_chat".into(),
                from_label: from_label.to_string(),
                omitted_turns: omitted,
                body: kept.join(separator),
                ..Default::default()
            },
        )
        .text
    };

    let mut kept: Vec<&str> = kept_latest_first;
    kept.reverse();
    let mut out = render(&kept);
    // 省略标注与分隔符也占用预算：若整体超限，从最早保留轮次起逐轮丢弃
    while out.len() > budget_bytes && kept.len() > 1 {
        kept.remove(0);
        out = render(&kept);
    }
    if out.len() > budget_bytes || kept.is_empty() {
        // 仅剩最新一轮（或无任何完整轮次）仍超预算：对最新一轮做首尾摘录，保证至少携带部分上下文
        let omitted_earlier = blocks.len() - 1;
        let prefix = zf_contracts::prompts::render_prompt(
            zf_contracts::prompts::PromptTemplate::CrossRuntimeHandoff,
            &zf_contracts::prompts::CrossRuntimeHandoffVm {
                mode: "plain_chat".into(),
                from_label: from_label.to_string(),
                omitted_turns: omitted_earlier,
                body: String::new(),
                ..Default::default()
            },
        )
        .text;
        let latest = kept.last().copied().unwrap_or_else(|| blocks[blocks.len() - 1].as_str());
        let avail = budget_bytes.saturating_sub(prefix.len() + 2);
        let (excerpt, _) = excerpt_head_tail_utf8(latest, avail);
        out = format!("{prefix}\n\n{excerpt}");
    }
    Some(out)
}

/// 基于预算约束构建双轨交接载荷。
pub fn build_handoff_payload(input: &BuildHandoffInput<'_>) -> Option<PreparedHandoffPayload> {
    let trimmed_header = input.state_header.map(str::trim).filter(|s| !s.is_empty());
    if input.turns.is_empty() && trimmed_header.is_none() {
        return None;
    }

    let from_label = input.from_runtime.unwrap_or("previous-runtime");
    let shell_overhead = zf_contracts::prompts::render_prompt(
        zf_contracts::prompts::PromptTemplate::CrossRuntimeHandoff,
        &zf_contracts::prompts::CrossRuntimeHandoffVm {
            mode: "dual_track".into(),
            from_label: from_label.to_string(),
            to_runtime: input.to_runtime.to_string(),
            reason: input.reason.as_str().to_string(),
            body: String::new(),
            snapshot_hint: None,
            ..Default::default()
        },
    )
    .text
    .len()
        + 4;
    let snapshot_reserve = if input.allow_snapshot_file { 340 } else { 0 };

    let mut any_truncated = false;

    // 1. 状态头（上限 STATE_HEADER_MAX_BYTES）
    let header_block = if let Some(h) = trimmed_header {
        let header_prefix = "### 当前状态摘要\n";
        let max_inner = STATE_HEADER_MAX_BYTES.saturating_sub(header_prefix.len() + 2);
        let (body, t) = excerpt_head_tail_utf8(h, max_inner);
        any_truncated |= t;
        format!("{header_prefix}{body}\n\n")
    } else {
        String::new()
    };

    // 2. 配对工具证据（独立预算 TOOL_EVIDENCE_MAX_BYTES，从最新往回收集）
    let mut selected_tools: BTreeMap<(usize, usize), String> = BTreeMap::new();
    let mut tool_bytes_used: usize = 0;
    let mut total_tool_count: usize = 0;
    for (t_idx, turn) in input.turns.iter().enumerate().rev() {
        for (ev_idx, ev) in turn.tools.iter().enumerate().rev() {
            total_tool_count += 1;
            let (formatted, ev_trunc) = format_tool_evidence_line(ev);
            // 预留每条工具的换行与组间空行开销（2 字节）
            let cost = formatted.len() + 2;
            if tool_bytes_used + cost <= TOOL_EVIDENCE_MAX_BYTES {
                any_truncated |= ev_trunc;
                tool_bytes_used += cost;
                selected_tools.insert((t_idx, ev_idx), formatted);
            } else {
                any_truncated = true;
            }
        }
    }
    let tool_evidence_count = selected_tools.len();
    if tool_evidence_count < total_tool_count {
        any_truncated = true;
    }

    // 3. 计算正文剩余预算（总预算扣除安全外壳、状态头、工具证据与可能的快照指引预留）
    let section_title = "### 历史对话与工具证据\n";
    let fixed_overhead =
        shell_overhead + header_block.len() + section_title.len() + snapshot_reserve;
    let body_budget = HANDOFF_TOTAL_MAX_BYTES
        .saturating_sub(fixed_overhead)
        .saturating_sub(tool_bytes_used);

    // 4. 优先级 0 锁定：首条 human + 最新 human + 最新 assistant
    let first_human = input.turns.iter().position(|t| is_human_role(&t.role));
    let latest_human = input.turns.iter().rposition(|t| is_human_role(&t.role));
    let latest_assistant = input
        .turns
        .iter()
        .rposition(|t| t.role == HANDOFF_ROLE_ASSISTANT);

    let mut priority_order: Vec<usize> = Vec::new();
    let mut seen_idx: HashSet<usize> = HashSet::new();
    for opt_idx in [first_human, latest_human, latest_assistant] {
        if let Some(idx) = opt_idx {
            if seen_idx.insert(idx) {
                priority_order.push(idx);
            }
        }
    }
    // 优先级 1：从最新往回填入其余中间轮次
    for idx in (0..input.turns.len()).rev() {
        if seen_idx.insert(idx) {
            priority_order.push(idx);
        }
    }

    let mut selected_bodies: BTreeMap<usize, String> = BTreeMap::new();
    let mut body_bytes_used: usize = 0;

    for (rank, &turn_idx) in priority_order.iter().enumerate() {
        let turn = &input.turns[turn_idx];
        let mut raw_body = String::new();
        if !turn.text.trim().is_empty() {
            raw_body.push_str(turn.text.trim());
        }
        if !turn.attachments.is_empty() {
            if !raw_body.is_empty() {
                raw_body.push('\n');
            }
            raw_body.push_str(&format!("附件: {}", turn.attachments.join(", ")));
        }
        if raw_body.is_empty() {
            continue;
        }

        let turn_prefix = format!("[{}]\n", role_label(&turn.role));
        let remaining = body_budget.saturating_sub(body_bytes_used);
        if remaining <= turn_prefix.len() + 16 {
            any_truncated = true;
            continue;
        }

        let is_priority_zero = rank < 3
            && (Some(turn_idx) == first_human
                || Some(turn_idx) == latest_human
                || Some(turn_idx) == latest_assistant);

        let max_for_this = SINGLE_MSG_MAX_BYTES.min(remaining.saturating_sub(turn_prefix.len() + 2));
        if raw_body.len() <= max_for_this {
            let rendered = format!("{turn_prefix}{raw_body}\n\n");
            body_bytes_used += rendered.len();
            selected_bodies.insert(turn_idx, rendered);
        } else if is_priority_zero || max_for_this >= 96 {
            let (excerpted, t) = excerpt_head_tail_utf8(&raw_body, max_for_this);
            any_truncated |= t;
            let rendered = format!("{turn_prefix}{excerpted}\n\n");
            body_bytes_used += rendered.len();
            selected_bodies.insert(turn_idx, rendered);
        } else {
            any_truncated = true;
        }
    }

    // 检查是否有包含正文的轮次被省略
    for (idx, turn) in input.turns.iter().enumerate() {
        let has_body = !turn.text.trim().is_empty() || !turn.attachments.is_empty();
        if has_body && !selected_bodies.contains_key(&idx) {
            any_truncated = true;
            break;
        }
    }

    // 5. 按原始时间正序（turn_idx 升序）组装正文与配对工具证据
    let mut body_buf = String::new();
    if !header_block.is_empty() {
        body_buf.push_str(&header_block);
    }
    if !selected_bodies.is_empty() || !selected_tools.is_empty() {
        body_buf.push_str("### 历史对话与工具证据\n");
        let mut tools_by_turn: BTreeMap<usize, Vec<&String>> = BTreeMap::new();
        for ((t_idx, _ev_idx), line) in &selected_tools {
            tools_by_turn.entry(*t_idx).or_default().push(line);
        }
        for idx in 0..input.turns.len() {
            if let Some(body) = selected_bodies.get(&idx) {
                body_buf.push_str(body);
            }
            if let Some(t_lines) = tools_by_turn.get(&idx) {
                for line in t_lines {
                    body_buf.push_str(line);
                    body_buf.push('\n');
                }
                body_buf.push('\n');
            }
        }
    }

    let (snapshot_hint_opt, snapshot_markdown) = if any_truncated && input.allow_snapshot_file {
        (
            Some(HANDOFF_SNAPSHOT_PATH_PLACEHOLDER.to_string()),
            Some(build_snapshot_markdown(input)),
        )
    } else {
        (None, None)
    };
    let inline = zf_contracts::prompts::render_prompt(
        zf_contracts::prompts::PromptTemplate::CrossRuntimeHandoff,
        &zf_contracts::prompts::CrossRuntimeHandoffVm {
            mode: "dual_track".into(),
            from_label: from_label.to_string(),
            to_runtime: input.to_runtime.to_string(),
            reason: input.reason.as_str().to_string(),
            body: body_buf.trim().to_string(),
            snapshot_hint: snapshot_hint_opt,
            ..Default::default()
        },
    )
    .text;

    let manifest_info = ManifestHandoffInfo {
        mode: input.mode.to_string(),
        from_runtime: input.from_runtime.map(str::to_string),
        reason: input.reason.as_str().to_string(),
        inline_bytes: inline.len(),
        tool_evidence_count,
        truncated: any_truncated,
        snapshot_path: None,
    };

    Some(PreparedHandoffPayload {
        inline_template: inline,
        snapshot_markdown,
        manifest_info,
    })
}

/// 将交接载荷在 `stage_dir` 中落盘（仅当存在快照时原子写入 `0o600` 文件）并替换占位符路径。
pub fn materialize_handoff_in_stage_dir(
    payload: &PreparedHandoffPayload,
    stage_dir: &Path,
) -> std::io::Result<(String, ManifestHandoffInfo)> {
    let mut info = payload.manifest_info.clone();

    let Some(snapshot_md) = payload.snapshot_markdown.as_deref() else {
        info.inline_bytes = payload.inline_template.len();
        info.snapshot_path = None;
        return Ok((payload.inline_template.clone(), info));
    };

    fs::create_dir_all(stage_dir)?;
    let uid = &uuid::Uuid::new_v4().simple().to_string()[..8];
    let tmp_path = stage_dir.join(format!("handoff-transcript.md.tmp.{uid}"));
    let final_path = stage_dir.join("handoff-transcript.md");

    {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)?
        };
        #[cfg(not(unix))]
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(snapshot_md.as_bytes())?;
        file.sync_all()?;
    }

    fs::rename(&tmp_path, &final_path)?;

    let canonical = fs::canonicalize(&final_path).unwrap_or(final_path);
    let canonical_str = canonical.display().to_string();
    let final_text = payload
        .inline_template
        .replace(HANDOFF_SNAPSHOT_PATH_PLACEHOLDER, &canonical_str);

    info.snapshot_path = Some(canonical_str);
    info.inline_bytes = final_text.len();

    Ok((final_text, info))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_item(
        id: i64,
        channel: &str,
        role: &str,
        runtime_id: Option<&str>,
        content: &str,
        metadata: serde_json::Value,
    ) -> TranscriptItemRecord {
        TranscriptItemRecord {
            id,
            flow_id: "flow-1".into(),
            channel: channel.into(),
            node_key: if channel == "subagent" {
                Some("node-a".into())
            } else {
                None
            },
            attempt: 1,
            role: role.into(),
            runtime_id: runtime_id.map(str::to_string),
            model_id: None,
            content: content.into(),
            metadata_json: metadata.to_string(),
            created_at: "2026-12-27T12:00:00Z".into(),
        }
    }

    #[test]
    fn excerpt_head_tail_utf8_respects_multibyte_char_boundaries_and_budget() {
        let text = "中文多字节安全边界测试：零流工作台交接引擎。".repeat(80);
        for limit in [0usize, 1, 7, 16, 48, 128, 512] {
            let (out, truncated) = excerpt_head_tail_utf8(&text, limit);
            assert!(
                out.len() <= limit,
                "limit={limit} 时输出字节 {} 超出上限",
                out.len()
            );
            assert!(truncated, "超长文本在 limit={limit} 时必须标记 truncated");
        }
        let short = "短中文";
        let (out, truncated) = excerpt_head_tail_utf8(short, 64);
        assert_eq!(out, short);
        assert!(!truncated);
    }

    fn plain_turn(seq: i64, role: &str, text: &str) -> HandoffTurn {
        HandoffTurn {
            seq,
            role: role.into(),
            text: text.into(),
            attachments: Vec::new(),
            tools: Vec::new(),
            runtime_id: None,
        }
    }

    #[test]
    fn plain_chat_handoff_block_renders_turns_in_order_without_zeroflow_wording() {
        let mut att = plain_turn(1, HANDOFF_ROLE_HUMAN, "你好");
        att.attachments.push("/tmp/a.png".into());
        let turns = vec![
            att,
            plain_turn(2, HANDOFF_ROLE_ASSISTANT, "你好，有什么可以帮你？"),
            plain_turn(3, "thinking", ""),
            plain_turn(4, HANDOFF_ROLE_HUMAN, "继续"),
        ];
        let block = build_plain_chat_handoff_block(&turns, Some("qoder"), PLAIN_CHAT_HANDOFF_MAX_BYTES)
            .expect("存在正文时必须生成交接块");
        assert!(block.contains("来自 `qoder`"));
        assert!(block.contains("【用户】\n你好\n- 附件：/tmp/a.png"));
        assert!(block.contains("【助手】\n你好，有什么可以帮你？"));
        assert!(block.contains("【用户】\n继续"));
        let first = block.find("你好\n").unwrap();
        let second = block.find("继续").unwrap();
        assert!(first < second, "轮次必须按时间顺序排列");
        assert!(!block.contains("ZeroFlow"));
        assert!(!block.contains("安全说明"));
    }

    #[test]
    fn plain_chat_handoff_block_keeps_latest_turns_and_marks_omitted_ones() {
        let text = "内容".repeat(40);
        let turns: Vec<HandoffTurn> = (1..=6)
            .map(|i| plain_turn(i, HANDOFF_ROLE_HUMAN, &format!("第 {i} 轮 {text}")))
            .collect();
        let block_len = format!("【用户】\n第 1 轮 {text}").len();
        let header_len = build_plain_chat_handoff_block(&turns[..1], None, usize::MAX)
            .unwrap()
            .find("\n\n")
            .unwrap()
            + 2;
        // 预算刚好装下「省略标注 + 最后两轮」，验证标注与分隔符的预算占用也被正确计入
        let marker_len = "（更早的 4 轮已省略）\n\n".len();
        let budget = header_len + marker_len + block_len * 2 + 2;
        let block = build_plain_chat_handoff_block(&turns, None, budget).unwrap();
        assert!(block.len() <= budget, "输出必须不超过预算（实际 {} / 预算 {}）", block.len(), budget);
        assert!(block.contains("已省略"));
        assert!(!block.contains("第 4 轮"), "预算不足时必须省略更早轮次");
        assert!(block.contains("第 5 轮"));
        assert!(block.contains("第 6 轮"));
        assert!(block.ends_with(&format!("第 6 轮 {text}")));
    }

    #[test]
    fn plain_chat_handoff_block_excerpts_oversized_latest_turn_and_skips_empty_turns() {
        assert!(build_plain_chat_handoff_block(&[], Some("codex"), 1024).is_none());
        let blanks = vec![plain_turn(1, HANDOFF_ROLE_HUMAN, "   "), plain_turn(2, HANDOFF_ROLE_ASSISTANT, "")];
        assert!(build_plain_chat_handoff_block(&blanks, None, 1024).is_none());

        let huge = "很长".repeat(4000);
        let turns = vec![
            plain_turn(1, HANDOFF_ROLE_HUMAN, "早期问题"),
            plain_turn(2, HANDOFF_ROLE_ASSISTANT, &huge),
        ];
        let budget = 512usize;
        let block = build_plain_chat_handoff_block(&turns, None, budget).unwrap();
        assert!(block.len() <= budget, "摘录后必须不超过预算");
        assert!(block.contains("已省略"));
        assert!(block.ends_with("很长") || block.contains("…[已省略"));
    }

    #[test]
    fn normalize_orchestrator_transcript_skips_boundary_switch_thinking_and_keeps_tools() {
        let items = vec![
            make_item(1, "orchestrator", "human", None, "旧会话需求", serde_json::json!({})),
            make_item(
                2,
                "orchestrator",
                "system",
                None,
                "会话已清空",
                serde_json::json!({"session_boundary": true}),
            ),
            make_item(
                3,
                "orchestrator",
                "human",
                Some("claude-code"),
                "请帮我检查部署脚本",
                serde_json::json!({
                    "attachments": [
                        {"name": "deploy.sh", "path": "/tmp/deploy.sh"}
                    ]
                }),
            ),
            make_item(
                4,
                "orchestrator",
                "system",
                None,
                "已切换运行时",
                serde_json::json!({"runtime_switch": {"from": "claude-code", "to": "codex"}}),
            ),
            make_item(
                5,
                "orchestrator",
                "thinking",
                Some("claude-code"),
                "内部思考内容不应泄露",
                serde_json::json!({}),
            ),
            make_item(
                6,
                "orchestrator",
                "assistant",
                Some("claude-code"),
                "已检查完成，发现一处权限问题。",
                serde_json::json!({
                    "tool_calls": [
                        {
                            "call_id": "tc-1",
                            "name": "Read",
                            "input": "{\"path\":\"deploy.sh\"}",
                            "output": "chmod 777 /tmp/a",
                            "is_error": false
                        }
                    ],
                    "work_entries": [
                        {"kind": "thinking", "text": "隐藏思考"},
                        {"kind": "tool", "name": "Bash", "input": "sh -n deploy.sh", "output": "ok", "is_error": false}
                    ]
                }),
            ),
        ];

        let (turns, latest_id) = normalize_orchestrator_transcript(&items);
        assert_eq!(latest_id, 6);
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].role, "human");
        assert_eq!(turns[0].text, "请帮我检查部署脚本");
        assert_eq!(turns[0].attachments.len(), 1);
        assert!(turns[0].attachments[0].contains("deploy.sh"));
        assert_eq!(turns[1].role, "assistant");
        assert_eq!(turns[1].tools.len(), 2);
        assert_eq!(turns[1].tools[0].name, "Read");
        assert_eq!(turns[1].tools[1].name, "Bash");
    }

    #[test]
    fn normalize_subagent_transcript_pairs_tool_calls_and_results_by_call_id() {
        let items = vec![
            make_item(10, "subagent", "human", Some("codex"), "修复构建错误", serde_json::json!({})),
            make_item(
                11,
                "subagent",
                "tool_call",
                Some("codex"),
                "call-42: Bash {\"cmd\":\"cargo test\"}",
                serde_json::json!({}),
            ),
            make_item(
                12,
                "subagent",
                "tool_result",
                Some("codex"),
                "call-42 (err=true): error[E0425]: cannot find value",
                serde_json::json!({}),
            ),
            make_item(
                13,
                "subagent",
                "thinking",
                Some("codex"),
                "思考中...",
                serde_json::json!({}),
            ),
            make_item(
                14,
                "subagent",
                "assistant",
                Some("codex"),
                "已定位到缺失导入并修复。",
                serde_json::json!({}),
            ),
        ];

        let (turns, latest_id) = normalize_subagent_transcript(&items);
        assert_eq!(latest_id, 14);
        let all_tools: Vec<&HandoffToolEvidence> =
            turns.iter().flat_map(|t| t.tools.iter()).collect();
        assert_eq!(all_tools.len(), 1);
        assert_eq!(all_tools[0].call_id.as_deref(), Some("call-42"));
        assert_eq!(all_tools[0].name, "Bash");
        assert!(all_tools[0].is_error);
        assert!(all_tools[0]
            .output_preview
            .as_deref()
            .unwrap_or("")
            .contains("E0425"));
    }

    #[test]
    fn build_handoff_payload_preserves_anchors_chronological_order_and_budget_on_long_history() {
        let mut turns = Vec::new();
        turns.push(HandoffTurn {
            seq: 1,
            role: "human".into(),
            text: "首条原始需求：重构认证模块并保持向后兼容。".into(),
            attachments: vec![],
            tools: vec![],
            runtime_id: Some("claude-code".into()),
        });
        for i in 2..=30 {
            let role = if i % 2 == 0 { "assistant" } else { "human" };
            turns.push(HandoffTurn {
                seq: i,
                role: role.into(),
                text: format!("第 {i} 轮讨论内容：{}", "详细技术实现与上下文说明。".repeat(90)),
                attachments: vec![],
                tools: if role == "assistant" {
                    vec![HandoffToolEvidence {
                        call_id: Some(format!("c-{i}")),
                        name: "Bash".into(),
                        input_preview: format!("cargo test --test suite_{i}"),
                        output_preview: Some(format!("suite_{i} 输出：{}", "ok ".repeat(120))),
                        is_error: false,
                    }]
                } else {
                    vec![]
                },
                runtime_id: Some("claude-code".into()),
            });
        }
        turns.push(HandoffTurn {
            seq: 31,
            role: "human".into(),
            text: "最新用户指令：请验证 token 刷新边界条件。".into(),
            attachments: vec![],
            tools: vec![],
            runtime_id: Some("claude-code".into()),
        });
        turns.push(HandoffTurn {
            seq: 32,
            role: "assistant".into(),
            text: "最新助手回复：已完成初步检查，准备补充单测。".into(),
            attachments: vec![],
            tools: vec![HandoffToolEvidence {
                call_id: Some("c-32".into()),
                name: "Edit".into(),
                input_preview: "src/auth.rs".into(),
                output_preview: Some("updated 12 lines".into()),
                is_error: false,
            }],
            runtime_id: Some("claude-code".into()),
        });

        let payload = build_handoff_payload(&BuildHandoffInput {
            mode: "cross_runtime_handoff",
            from_runtime: Some("claude-code"),
            to_runtime: "codex",
            reason: HandoffReason::ManualSwitch,
            state_header: Some("已完成节点: spec, design"),
            turns: &turns,
            allow_snapshot_file: true,
        })
        .expect("长对话必须生成交接载荷");

        assert!(payload.manifest_info.truncated);
        assert!(payload.snapshot_markdown.is_some());
        assert!(payload.inline_template.len() <= HANDOFF_TOTAL_MAX_BYTES);
        assert!(payload
            .inline_template
            .contains(HANDOFF_SNAPSHOT_PATH_PLACEHOLDER));

        let pos_first = payload
            .inline_template
            .find("首条原始需求：重构认证模块并保持向后兼容。")
            .expect("必须强制保留首条原始需求");
        let pos_latest_human = payload
            .inline_template
            .find("最新用户指令：请验证 token 刷新边界条件。")
            .expect("必须强制保留最新用户消息");
        let pos_latest_assistant = payload
            .inline_template
            .find("最新助手回复：已完成初步检查，准备补充单测。")
            .expect("必须强制保留最新助手回复");
        assert!(
            pos_first < pos_latest_human && pos_latest_human < pos_latest_assistant,
            "输出必须按原始时间正序排列"
        );
        assert!(payload.manifest_info.tool_evidence_count >= 1);
    }

    #[test]
    fn short_history_does_not_truncate_or_write_snapshot_file() {
        let turns = vec![
            HandoffTurn {
                seq: 1,
                role: "human".into(),
                text: "你好，帮我看看 README".into(),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
            },
            HandoffTurn {
                seq: 2,
                role: "assistant".into(),
                text: "README 结构清晰，没有明显问题。".into(),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
            },
        ];

        let payload = build_handoff_payload(&BuildHandoffInput {
            mode: "cross_runtime_handoff",
            from_runtime: Some("claude-code"),
            to_runtime: "codex",
            reason: HandoffReason::ManualSwitch,
            state_header: None,
            turns: &turns,
            allow_snapshot_file: true,
        })
        .expect("短对话应生成交接载荷");

        assert!(!payload.manifest_info.truncated);
        assert!(payload.snapshot_markdown.is_none());
        assert!(!payload
            .inline_template
            .contains(HANDOFF_SNAPSHOT_PATH_PLACEHOLDER));

        let tmp = tempfile::tempdir().unwrap();
        let (final_text, info) = materialize_handoff_in_stage_dir(&payload, tmp.path()).unwrap();
        assert_eq!(final_text, payload.inline_template);
        assert!(info.snapshot_path.is_none());
        assert!(!tmp.path().join("handoff-transcript.md").exists());
    }

    #[test]
    fn materialize_handoff_writes_0600_snapshot_and_replaces_placeholder() {
        let turns = vec![
            HandoffTurn {
                seq: 1,
                role: "human".into(),
                text: "超长上下文测试。".repeat(3000),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
            },
            HandoffTurn {
                seq: 2,
                role: "assistant".into(),
                text: "已收到并处理。".into(),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
            },
        ];

        let payload = build_handoff_payload(&BuildHandoffInput {
            mode: "cross_runtime_handoff",
            from_runtime: Some("claude-code"),
            to_runtime: "codex",
            reason: HandoffReason::FallbackRetry,
            state_header: Some("上次失败原因：rate limit"),
            turns: &turns,
            allow_snapshot_file: true,
        })
        .expect("超长单条消息应触发裁剪");

        assert!(payload.manifest_info.truncated);
        let tmp = tempfile::tempdir().unwrap();
        let (final_text, info) = materialize_handoff_in_stage_dir(&payload, tmp.path()).unwrap();

        let snap_file = tmp.path().join("handoff-transcript.md");
        assert!(snap_file.is_file());
        assert!(!final_text.contains(HANDOFF_SNAPSHOT_PATH_PLACEHOLDER));
        let canonical = std::fs::canonicalize(&snap_file).unwrap();
        let canonical_str = canonical.display().to_string();
        assert_eq!(info.snapshot_path.as_deref(), Some(canonical_str.as_str()));
        assert!(final_text.contains(&canonical_str));
        assert_eq!(info.inline_bytes, final_text.len());

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&snap_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "快照文件权限必须为 0o600，实际为 {mode:o}");
        }
    }

    #[test]
    fn normalize_orchestrator_transcript_ignores_failed_turn_when_computing_watermark() {
        let items = vec![
            make_item(
                1,
                "orchestrator",
                "human",
                Some("stub-a"),
                "第一轮需求",
                serde_json::json!({}),
            ),
            make_item(
                2,
                "orchestrator",
                "assistant",
                Some("stub-a"),
                "第一轮已完成",
                serde_json::json!({}),
            ),
            make_item(
                3,
                "orchestrator",
                "system",
                None,
                "已切换运行时",
                serde_json::json!({"runtime_switch": {"from": "stub-a", "to": "stub-b"}}),
            ),
            make_item(
                4,
                "orchestrator",
                "human",
                Some("stub-b"),
                "第二轮尝试切到 stub-b",
                serde_json::json!({}),
            ),
            make_item(
                5,
                "orchestrator",
                "system",
                Some("stub-b"),
                "stub-b 启动失败",
                serde_json::json!({"is_error": true}),
            ),
        ];

        let (_turns, latest_id) = normalize_orchestrator_transcript(&items);
        assert_eq!(
            latest_id, 2,
            "失败切换轮次（human + is_error system）不得推进 latest_prior_transcript_id 水位"
        );
    }
}

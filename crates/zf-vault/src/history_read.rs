//! 跨运行时按需历史回查分页引擎（供 IPC `history.read` 与 `zf history read` 共用）。
//!
//! 设计原则：
//! - 严格以最新一条 `session_boundary`（`/clear`）为纪元起点，不泄漏上一纪元记录；
//! - 跳过 `runtime_switch` 分割线、`thinking` 及非报错系统提示，仅返回高信号真实对话与可选工具证据；
//! - 工具证据兼容真实 `RecordedToolCall` 与嵌套 `RecordedWorkEntry::Tool`（`entry_kind: "tool"`）结构，
//!   同时兼容旧扁平格式与 `subagent` 通道的 `tool_call` / `tool_result` 记录；
//! - 所有长正文均按 UTF-8 字符边界切片，支持 `text_offset` 续读与 `after_seq` 游标分页。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use zf_store::TranscriptItemRecord;

/// 默认单页返回记录数。
pub const DEFAULT_HISTORY_LIMIT: usize = 10;
/// 单页最大返回记录数上限。
pub const MAX_HISTORY_LIMIT: usize = 50;
/// 单条消息正文默认最大字符数。
pub const DEFAULT_MAX_CHARS_PER_ITEM: usize = 4_000;
/// 单条消息正文允许设置的最小字符数。
pub const MIN_MAX_CHARS_PER_ITEM: usize = 200;
/// 单条消息正文允许设置的最大字符数。
pub const MAX_MAX_CHARS_PER_ITEM: usize = 20_000;
/// 单条工具输入摘要字符上限。
const TOOL_INPUT_PREVIEW_MAX_CHARS: usize = 512;
/// 单条工具输出摘要字符上限。
const TOOL_OUTPUT_PREVIEW_MAX_CHARS: usize = 1_024;

/// 历史回查分页查询参数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryReadQuery {
    /// 仅返回 `seq > after_seq` 的记录（用于游标向后翻页）。
    #[serde(default)]
    pub after_seq: Option<i64>,
    /// 单页最多返回条数（缺省 10，夹紧到 `[1, 50]`）。
    #[serde(default)]
    pub limit: Option<usize>,
    /// 是否附带每轮的工具调用摘要。
    #[serde(default)]
    pub include_tools: bool,
    /// 单条消息正文最大字符数（缺省 4000，夹紧到 `[200, 20000]`）。
    #[serde(default)]
    pub max_chars_per_item: Option<usize>,
    /// 单条超长正文的起始字符偏移（按 UTF-8 字符计）。
    #[serde(default)]
    pub text_offset: usize,
    /// 可选关键词过滤（大小写不敏感，匹配正文、附件及工具信息）。
    #[serde(default)]
    pub keyword: Option<String>,
}

/// 精简后的工具调用证据摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryReadToolSummary {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub is_error: bool,
    pub input_preview: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_preview: Option<String>,
}

/// 单条规范化历史回查记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryReadItem {
    pub seq: i64,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub created_at: String,
    #[serde(default)]
    pub interrupted: bool,
    pub text: String,
    pub total_chars: usize,
    pub text_offset: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_text_offset: Option<usize>,
    pub truncated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<HistoryReadToolSummary>,
}

/// 历史回查分页响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryReadPage {
    pub scope_key: String,
    pub channel: String,
    pub total_in_epoch: usize,
    pub total_matching: usize,
    pub returned: usize,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_after_seq: Option<i64>,
    pub items: Vec<HistoryReadItem>,
}

struct NormalizedEntry {
    seq: i64,
    role: String,
    runtime_id: Option<String>,
    model_id: Option<String>,
    created_at: String,
    interrupted: bool,
    text: String,
    attachments: Vec<String>,
    tools: Vec<HistoryReadToolSummary>,
}

fn parse_metadata(raw: &str) -> serde_json::Value {
    if raw.is_empty() || raw == "{}" {
        return serde_json::Value::Null;
    }
    serde_json::from_str(raw).unwrap_or(serde_json::Value::Null)
}

fn is_session_boundary(meta: &serde_json::Value) -> bool {
    meta.get("session_boundary").and_then(|v| v.as_bool()) == Some(true)
}

fn is_runtime_switch(meta: &serde_json::Value) -> bool {
    meta.get("runtime_switch").is_some_and(|v| !v.is_null())
}

fn non_empty_str<'a>(v: Option<&'a serde_json::Value>) -> Option<&'a str> {
    v.and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn json_value_to_preview(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// 按 UTF-8 字符边界截取 `[offset, offset + max_chars)`，返回 `(切片, 总字符数, 是否截断, 下一页偏移)`。
fn slice_utf8_chars(text: &str, offset: usize, max_chars: usize) -> (String, usize, bool, Option<usize>) {
    let total_chars = text.chars().count();
    let start = offset.min(total_chars);
    let end = start.saturating_add(max_chars).min(total_chars);
    let sliced: String = text.chars().skip(start).take(end - start).collect();
    if end < total_chars {
        (sliced, total_chars, true, Some(end))
    } else {
        (sliced, total_chars, false, None)
    }
}

fn truncate_chars_simple(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn extract_attachments(meta: &serde_json::Value) -> Vec<String> {
    let Some(arr) = meta.get("attachments").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            let name = non_empty_str(entry.get("name"));
            let path = non_empty_str(entry.get("path"));
            match (name, path) {
                (Some(n), Some(p)) => Some(format!("{n} ({p})")),
                (Some(n), None) => Some(n.to_string()),
                (None, Some(p)) => Some(p.to_string()),
                (None, None) => None,
            }
        })
        .collect()
}

fn parse_tool_object(item: &serde_json::Value) -> Option<(Option<String>, HistoryReadToolSummary)> {
    let name = non_empty_str(item.get("title"))
        .or_else(|| non_empty_str(item.get("name")))
        .or_else(|| non_empty_str(item.get("tool")))
        .unwrap_or("tool")
        .to_string();
    let call_id = non_empty_str(item.get("id"))
        .or_else(|| non_empty_str(item.get("call_id")))
        .map(ToString::to_string);
    let kind = non_empty_str(item.get("kind")).map(|s| s.to_ascii_lowercase());
    let target = non_empty_str(item.get("target")).map(ToString::to_string);
    let raw_input = item
        .get("input")
        .or_else(|| item.get("arguments"))
        .or_else(|| item.get("input_preview"))
        .or_else(|| item.get("detail"))
        .map(json_value_to_preview)
        .unwrap_or_default();
    let raw_output = item
        .get("output")
        .or_else(|| item.get("output_preview"))
        .or_else(|| item.get("result"))
        .map(json_value_to_preview)
        .filter(|s| !s.trim().is_empty());
    let is_error = item
        .get("status")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("error") || s.eq_ignore_ascii_case("failed"))
        || item
            .get("is_error")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

    let input_preview = truncate_chars_simple(raw_input.trim(), TOOL_INPUT_PREVIEW_MAX_CHARS);
    let output_preview = raw_output
        .as_deref()
        .map(|s| truncate_chars_simple(s.trim(), TOOL_OUTPUT_PREVIEW_MAX_CHARS));

    Some((
        call_id,
        HistoryReadToolSummary {
            name,
            kind,
            target,
            is_error,
            input_preview,
            output_preview,
        },
    ))
}

fn extract_tools_from_metadata(meta: &serde_json::Value) -> Vec<HistoryReadToolSummary> {
    let mut tools = Vec::new();
    let mut seen_call_ids: HashSet<String> = HashSet::new();

    if let Some(arr) = meta.get("tool_calls").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some((cid, summary)) = parse_tool_object(item) {
                if let Some(id) = cid {
                    if !seen_call_ids.insert(id) {
                        continue;
                    }
                }
                tools.push(summary);
            }
        }
    }

    if let Some(arr) = meta.get("work_entries").and_then(|v| v.as_array()) {
        for item in arr {
            // 优先匹配真实 `RecordedWorkEntry` 的 `entry_kind` 标签
            if let Some(entry_kind) = non_empty_str(item.get("entry_kind")) {
                if entry_kind.eq_ignore_ascii_case("tool") {
                    if let Some(tool_obj) = item.get("tool") {
                        if let Some((cid, summary)) = parse_tool_object(tool_obj) {
                            if let Some(id) = cid {
                                if !seen_call_ids.insert(id) {
                                    continue;
                                }
                            }
                            tools.push(summary);
                        }
                    }
                }
                continue;
            }
            // 兼容旧扁平格式（`type == "tool"` 或自带工具字段）
            let ty = non_empty_str(item.get("type"))
                .or_else(|| non_empty_str(item.get("kind")))
                .unwrap_or("");
            if ty.eq_ignore_ascii_case("thinking") {
                continue;
            }
            let tool_obj = if ty.eq_ignore_ascii_case("tool") {
                item.get("tool").unwrap_or(item)
            } else {
                item
            };
            if non_empty_str(tool_obj.get("name"))
                .or_else(|| non_empty_str(tool_obj.get("tool")))
                .or_else(|| non_empty_str(tool_obj.get("title")))
                .is_none()
            {
                continue;
            }
            if let Some((cid, summary)) = parse_tool_object(tool_obj) {
                if let Some(id) = cid {
                    if !seen_call_ids.insert(id) {
                        continue;
                    }
                }
                tools.push(summary);
            }
        }
    }

    tools
}

fn is_error_system_item(meta: &serde_json::Value) -> bool {
    meta.get("is_error").and_then(|v| v.as_bool()) == Some(true)
        || meta.get("exit_status").and_then(|v| v.as_str()) == Some("failed")
}

fn parse_subagent_tool_call(content: &str) -> HistoryReadToolSummary {
    let trimmed = content.trim();
    let rest = match trimmed.split_once(':') {
        Some((_, after)) => after.trim(),
        None => trimmed,
    };
    let (name, input_raw) = match rest.split_once(char::is_whitespace) {
        Some((n, inp)) => (n.trim().trim_end_matches(':').to_string(), inp.trim()),
        None => (
            if rest.is_empty() {
                "tool".to_string()
            } else {
                rest.trim_end_matches(':').to_string()
            },
            "",
        ),
    };
    HistoryReadToolSummary {
        name,
        kind: None,
        target: None,
        is_error: false,
        input_preview: truncate_chars_simple(input_raw, TOOL_INPUT_PREVIEW_MAX_CHARS),
        output_preview: None,
    }
}

fn parse_subagent_tool_result(content: &str) -> HistoryReadToolSummary {
    let trimmed = content.trim();
    let (head, out_raw) = trimmed.split_once(':').unwrap_or(("", trimmed));
    let is_error = head.contains("err=true");
    HistoryReadToolSummary {
        name: "tool_result".to_string(),
        kind: None,
        target: None,
        is_error,
        input_preview: String::new(),
        output_preview: Some(truncate_chars_simple(
            out_raw.trim(),
            TOOL_OUTPUT_PREVIEW_MAX_CHARS,
        )),
    }
}

fn normalize_entries(raw_items: &[TranscriptItemRecord]) -> Vec<NormalizedEntry> {
    let parsed: Vec<(&TranscriptItemRecord, serde_json::Value)> = raw_items
        .iter()
        .map(|it| (it, parse_metadata(&it.metadata_json)))
        .collect();

    let start = parsed
        .iter()
        .rposition(|(_, meta)| is_session_boundary(meta))
        .map(|idx| idx + 1)
        .unwrap_or(0);

    let mut entries = Vec::new();
    for (item, meta) in &parsed[start..] {
        if is_session_boundary(meta) || is_runtime_switch(meta) {
            continue;
        }
        if item.role.eq_ignore_ascii_case("thinking") {
            continue;
        }

        let role_lower = item.role.to_ascii_lowercase();
        let text = item.content.trim().to_string();
        let attachments = if role_lower == "human" || role_lower == "user" {
            extract_attachments(meta)
        } else {
            Vec::new()
        };
        let mut tools = extract_tools_from_metadata(meta);

        // 跳过非报错且无工具副作用的系统提示消息
        if role_lower == "system" && !is_error_system_item(meta) && tools.is_empty() {
            continue;
        }

        // subagent 通道的独立 tool_call / tool_result 行
        let display_text = match role_lower.as_str() {
            "tool_call" => {
                if tools.is_empty() {
                    tools.push(parse_subagent_tool_call(&text));
                }
                text
            }
            "tool_result" => {
                if tools.is_empty() {
                    tools.push(parse_subagent_tool_result(&text));
                }
                text
            }
            "tool" => text,
            _ => text,
        };

        if display_text.is_empty() && attachments.is_empty() && tools.is_empty() {
            continue;
        }

        let interrupted = meta
            .get("interrupted")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        entries.push(NormalizedEntry {
            seq: item.id,
            role: item.role.clone(),
            runtime_id: item.runtime_id.clone(),
            model_id: item.model_id.clone(),
            created_at: item.created_at.clone(),
            interrupted,
            text: display_text,
            attachments,
            tools,
        });
    }

    entries
}

fn entry_matches_keyword(entry: &NormalizedEntry, keyword_lower: &str) -> bool {
    if entry.text.to_lowercase().contains(keyword_lower) {
        return true;
    }
    if entry
        .attachments
        .iter()
        .any(|a| a.to_lowercase().contains(keyword_lower))
    {
        return true;
    }
    entry.tools.iter().any(|t| {
        t.name.to_lowercase().contains(keyword_lower)
            || t.target
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(keyword_lower))
            || t.input_preview.to_lowercase().contains(keyword_lower)
            || t.output_preview
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(keyword_lower))
    })
}

/// 对原始 `transcript_items` 执行纪元隔离、规范化过滤、关键词匹配、游标分页与 UTF-8 安全切片。
pub fn query_transcript_history(
    scope_key: &str,
    channel: &str,
    raw_items: &[TranscriptItemRecord],
    query: &HistoryReadQuery,
) -> HistoryReadPage {
    let limit = query
        .limit
        .unwrap_or(DEFAULT_HISTORY_LIMIT)
        .clamp(1, MAX_HISTORY_LIMIT);
    let max_chars = query
        .max_chars_per_item
        .unwrap_or(DEFAULT_MAX_CHARS_PER_ITEM)
        .clamp(MIN_MAX_CHARS_PER_ITEM, MAX_MAX_CHARS_PER_ITEM);
    let keyword_lower = query
        .keyword
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_lowercase());

    let epoch_entries = normalize_entries(raw_items);
    let total_in_epoch = epoch_entries.len();

    let matching: Vec<&NormalizedEntry> = epoch_entries
        .iter()
        .filter(|e| match keyword_lower.as_deref() {
            Some(kw) => entry_matches_keyword(e, kw),
            None => true,
        })
        .collect();
    let total_matching = matching.len();

    let after_seq = query.after_seq.unwrap_or(0);
    let mut page_candidates: Vec<&NormalizedEntry> = matching
        .into_iter()
        .filter(|e| e.seq > after_seq)
        .collect();
    let has_more = page_candidates.len() > limit;
    page_candidates.truncate(limit);

    let items: Vec<HistoryReadItem> = page_candidates
        .into_iter()
        .map(|e| {
            let (text, total_chars, truncated, next_text_offset) =
                slice_utf8_chars(&e.text, query.text_offset, max_chars);
            HistoryReadItem {
                seq: e.seq,
                role: e.role.clone(),
                runtime_id: e.runtime_id.clone(),
                model_id: e.model_id.clone(),
                created_at: e.created_at.clone(),
                interrupted: e.interrupted,
                text,
                total_chars,
                text_offset: query.text_offset.min(total_chars),
                next_text_offset,
                truncated,
                attachments: e.attachments.clone(),
                tools: if query.include_tools {
                    e.tools.clone()
                } else {
                    Vec::new()
                },
            }
        })
        .collect();

    let returned = items.len();
    let next_after_seq = if has_more {
        items.last().map(|i| i.seq)
    } else {
        None
    };

    HistoryReadPage {
        scope_key: scope_key.to_string(),
        channel: channel.to_string(),
        total_in_epoch,
        total_matching,
        returned,
        has_more,
        next_after_seq,
        items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_item(id: i64, role: &str, content: &str, metadata: serde_json::Value) -> TranscriptItemRecord {
        TranscriptItemRecord {
            id,
            flow_id: "flow-1".into(),
            channel: "orchestrator".into(),
            node_key: None,
            attempt: 1,
            role: role.into(),
            runtime_id: Some("rt-a".into()),
            model_id: Some("model-1".into()),
            content: content.into(),
            metadata_json: metadata.to_string(),
            created_at: "2026-12-30T00:00:00Z".into(),
        }
    }

    #[test]
    fn epoch_isolation_and_noise_filtering() {
        let raw = vec![
            mk_item(1, "human", "旧纪元消息", serde_json::json!({})),
            mk_item(2, "assistant", "旧纪元回复", serde_json::json!({})),
            mk_item(
                3,
                "system",
                "新会话",
                serde_json::json!({ "session_boundary": true }),
            ),
            mk_item(
                4,
                "system",
                "切换分割线",
                serde_json::json!({ "runtime_switch": { "from_runtime": "rt-a", "to_runtime": "rt-b" } }),
            ),
            mk_item(5, "thinking", "内部思考", serde_json::json!({})),
            mk_item(6, "system", "普通系统通知", serde_json::json!({})),
            mk_item(7, "human", "新纪元需求", serde_json::json!({})),
            mk_item(
                8,
                "system",
                "运行时调用失败",
                serde_json::json!({ "is_error": true }),
            ),
        ];

        let page = query_transcript_history("_orchestrator", "orchestrator", &raw, &HistoryReadQuery::default());
        assert_eq!(page.total_in_epoch, 2);
        assert_eq!(page.items.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![7, 8]);
    }

    #[test]
    fn pagination_cursor_works() {
        let raw: Vec<_> = (1..=5)
            .map(|i| mk_item(i, if i % 2 == 1 { "human" } else { "assistant" }, &format!("msg-{i}"), serde_json::json!({})))
            .collect();

        let p1 = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                limit: Some(2),
                ..Default::default()
            },
        );
        assert_eq!(p1.total_matching, 5);
        assert_eq!(p1.returned, 2);
        assert!(p1.has_more);
        assert_eq!(p1.next_after_seq, Some(2));
        assert_eq!(p1.items.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![1, 2]);

        let p2 = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                after_seq: p1.next_after_seq,
                limit: Some(2),
                ..Default::default()
            },
        );
        assert_eq!(p2.items.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![3, 4]);
        assert!(p2.has_more);
        assert_eq!(p2.next_after_seq, Some(4));

        let p3 = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                after_seq: p2.next_after_seq,
                limit: Some(2),
                ..Default::default()
            },
        );
        assert_eq!(p3.items.iter().map(|i| i.seq).collect::<Vec<_>>(), vec![5]);
        assert!(!p3.has_more);
        assert_eq!(p3.next_after_seq, None);
    }

    #[test]
    fn utf8_char_offset_slicing_is_safe() {
        let text = "中文测试ABC".repeat(60); // 7 * 60 = 420 chars
        let raw = vec![mk_item(1, "assistant", &text, serde_json::json!({}))];

        let p1 = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                max_chars_per_item: Some(200),
                text_offset: 0,
                ..Default::default()
            },
        );
        assert_eq!(p1.items[0].total_chars, 420);
        assert_eq!(p1.items[0].text.chars().count(), 200);
        assert!(p1.items[0].truncated);
        assert_eq!(p1.items[0].next_text_offset, Some(200));

        let p2 = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                max_chars_per_item: Some(200),
                text_offset: 200,
                ..Default::default()
            },
        );
        assert_eq!(p2.items[0].text.chars().count(), 200);
        assert_eq!(p2.items[0].next_text_offset, Some(400));

        let p3 = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                max_chars_per_item: Some(200),
                text_offset: 400,
                ..Default::default()
            },
        );
        assert_eq!(p3.items[0].text.chars().count(), 20);
        assert!(!p3.items[0].truncated);
        assert_eq!(p3.items[0].next_text_offset, None);
    }

    #[test]
    fn extracts_recorded_tools_and_filters_by_keyword() {
        let raw = vec![
            mk_item(
                1,
                "assistant",
                "已修改配置",
                serde_json::json!({
                    "tool_calls": [{
                        "id": "call-1",
                        "title": "Edit",
                        "kind": "edit",
                        "target": "src/auth.rs",
                        "input": { "path": "src/auth.rs" },
                        "status": "completed",
                        "output": "ok"
                    }],
                    "work_entries": [
                        {
                            "entry_kind": "tool",
                            "tool": {
                                "id": "call-1",
                                "title": "Edit",
                                "kind": "edit",
                                "target": "src/auth.rs"
                            }
                        },
                        {
                            "entry_kind": "tool",
                            "tool": {
                                "id": "call-2",
                                "title": "Bash",
                                "kind": "command",
                                "input": "cargo test --auth",
                                "status": "failed",
                                "output": "assertion failed: token_expired"
                            }
                        },
                        {
                            "entry_kind": "thinking",
                            "text": "should skip"
                        }
                    ]
                }),
            ),
            mk_item(2, "human", "继续处理前端样式", serde_json::json!({})),
        ];

        let page = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                include_tools: true,
                keyword: Some("token_expired".into()),
                ..Default::default()
            },
        );
        assert_eq!(page.total_in_epoch, 2);
        assert_eq!(page.total_matching, 1);
        assert_eq!(page.items[0].seq, 1);
        assert_eq!(page.items[0].tools.len(), 2);
        assert_eq!(page.items[0].tools[0].name, "Edit");
        assert!(page.items[0].tools[1].is_error);
        assert_eq!(page.items[0].tools[1].name, "Bash");

        let without_tools = query_transcript_history(
            "_orchestrator",
            "orchestrator",
            &raw,
            &HistoryReadQuery {
                include_tools: false,
                keyword: Some("token_expired".into()),
                ..Default::default()
            },
        );
        assert!(without_tools.items[0].tools.is_empty());
    }
}

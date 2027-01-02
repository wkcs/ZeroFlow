//! Claude Code v3 `stream-json` 协议帧解码、双向审批控制请求分发、上下文用量提取与命令归类。

use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::oneshot;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, CompactionPhase, CompactionStatusEvent, ContextUsageSnapshot,
    PermissionReply, SlashCommandDescriptor, TextChunkEvent, TokenUsage, UserInputRequestEvent,
};
use zf_runtime_kit::command_scan::classify_slash_command_kind;

use crate::permissions::{
    build_claude_permission_control_response, build_deny_control_response,
    build_error_control_response, build_permission_request_event,
    build_user_input_control_response, check_tool_policy_hard_deny,
};
use crate::{parse_claude_initialize_commands, parse_claude_message_events, strip_ansi_codes};

use super::core::{
    ClaudeWarmCore, PendingPermissionEntry, PendingUserInputEntry, TurnOutcome,
};

/// 从显式 `autoCompact` / `auto_compact` 专用子对象内提取自动压缩阈值（允许短键 `window` / `threshold` / `tokens`）。
fn extract_from_auto_compact_object(obj: &serde_json::Map<String, Value>) -> Option<u64> {
    for key in [
        "window",
        "threshold",
        "tokens",
        "autoCompactWindow",
        "auto_compact_window",
        "autoCompactThreshold",
        "auto_compact_threshold",
        "autoCompactTokens",
        "auto_compact_tokens",
    ] {
        if let Some(w) = obj.get(key).and_then(Value::as_u64).filter(|&w| w > 0) {
            return Some(w);
        }
    }
    None
}

/// 仅从 CLI 真实上报的 JSON 字段提取自动压缩阈值（`auto_compact_window`），绝不硬编码编造默认比例，
/// 且严禁将通用 `context` / `contextUsage` 对象的泛型 `window` / `tokens` 误判为自动压缩阈值。
pub(super) fn extract_auto_compact_window(v: &Value) -> Option<u64> {
    const DIRECT_KEYS: [&str; 6] = [
        "autoCompactWindow",
        "auto_compact_window",
        "autoCompactThreshold",
        "auto_compact_threshold",
        "autoCompactTokens",
        "auto_compact_tokens",
    ];
    for key in DIRECT_KEYS {
        if let Some(w) = v.get(key).and_then(Value::as_u64).filter(|&w| w > 0) {
            return Some(w);
        }
    }
    for dedicated_key in ["autoCompact", "auto_compact"] {
        if let Some(obj) = v.get(dedicated_key).and_then(Value::as_object) {
            if let Some(w) = extract_from_auto_compact_object(obj) {
                return Some(w);
            }
        }
    }
    for context_key in ["context", "contextUsage", "context_usage"] {
        if let Some(obj) = v.get(context_key).and_then(Value::as_object) {
            for key in DIRECT_KEYS {
                if let Some(w) = obj.get(key).and_then(Value::as_u64).filter(|&w| w > 0) {
                    return Some(w);
                }
            }
            for dedicated_key in ["autoCompact", "auto_compact"] {
                if let Some(sub) = obj.get(dedicated_key).and_then(Value::as_object) {
                    if let Some(w) = extract_from_auto_compact_object(sub) {
                        return Some(w);
                    }
                }
            }
        }
    }
    if let Some(mu) = v.get("modelUsage").and_then(Value::as_object) {
        for entry in mu.values() {
            for key in DIRECT_KEYS {
                if let Some(w) = entry.get(key).and_then(Value::as_u64).filter(|&w| w > 0) {
                    return Some(w);
                }
            }
            for dedicated_key in ["autoCompact", "auto_compact"] {
                if let Some(sub) = entry.get(dedicated_key).and_then(Value::as_object) {
                    if let Some(w) = extract_from_auto_compact_object(sub) {
                        return Some(w);
                    }
                }
            }
        }
    }
    None
}

/// 从 `result` 或 `get_context_usage` 响应提取结构化分项明细 JSON（如 `breakdown` / `categories`）。
pub(super) fn extract_context_breakdown_json(v: &Value) -> Option<String> {
    if let Some(bd) = v.get("breakdown") {
        let non_empty = match bd {
            Value::Object(map) => !map.is_empty(),
            Value::Array(arr) => !arr.is_empty(),
            _ => false,
        };
        if non_empty {
            return serde_json::to_string(bd).ok();
        }
    }
    let mut summary = serde_json::Map::new();
    for key in ["categories", "mcpTools", "memoryFiles", "agents", "sections"] {
        if let Some(val) = v.get(key) {
            let non_empty = match val {
                Value::Array(arr) => !arr.is_empty(),
                Value::Object(map) => !map.is_empty(),
                _ => false,
            };
            if non_empty {
                summary.insert(key.to_string(), val.clone());
            }
        }
    }
    if summary.is_empty() {
        None
    } else {
        serde_json::to_string(&Value::Object(summary)).ok()
    }
}

/// 从 `result` 帧的 `modelUsage` 或显式上下文字段提取 `ContextUsageSnapshot`，
/// 并透传缓存的真实 `auto_compact_window`（未上报时保持 `None`，绝不编造默认比例）。
pub(super) fn extract_context_usage_with_cache(
    v: &Value,
    cached_auto_compact_window: Option<u64>,
) -> Option<ContextUsageSnapshot> {
    let auto_compact_window = extract_auto_compact_window(v).or(cached_auto_compact_window);
    let breakdown_json = extract_context_breakdown_json(v);

    if let Some(mu) = v.get("modelUsage").and_then(Value::as_object) {
        let mut max_window = 0u64;
        let mut input_total = 0u64;
        let mut output_total = 0u64;
        let mut cache_read = 0u64;
        let mut cache_write = 0u64;
        for entry in mu.values() {
            let win = entry
                .get("contextWindow")
                .or_else(|| entry.get("context_window"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if win > max_window {
                max_window = win;
            }
            input_total = input_total.saturating_add(
                entry
                    .get("inputTokens")
                    .or_else(|| entry.get("input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            output_total = output_total.saturating_add(
                entry
                    .get("outputTokens")
                    .or_else(|| entry.get("output_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            cache_read = cache_read.saturating_add(
                entry
                    .get("cacheReadInputTokens")
                    .or_else(|| entry.get("cache_read_input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
            cache_write = cache_write.saturating_add(
                entry
                    .get("cacheCreationInputTokens")
                    .or_else(|| entry.get("cache_creation_input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
        }
        if max_window > 0 {
            let used = input_total
                .saturating_add(output_total)
                .saturating_add(cache_read)
                .saturating_add(cache_write);
            return Some(ContextUsageSnapshot {
                used_tokens: used,
                context_window: max_window,
                auto_compact_window,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                breakdown_json,
            });
        }
    }

    let ctx_win = v
        .get("contextWindow")
        .or_else(|| v.get("context_window"))
        .and_then(Value::as_u64)
        .filter(|&w| w > 0)?;
    let usage = v.get("usage");
    let input = usage
        .and_then(|u| u.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output = usage
        .and_then(|u| u.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read = usage
        .and_then(|u| u.get("cache_read_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write = usage
        .and_then(|u| u.get("cache_creation_input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let used = v
        .get("usedTokens")
        .or_else(|| v.get("used_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or_else(|| {
            input
                .saturating_add(output)
                .saturating_add(cache_read)
                .saturating_add(cache_write)
        });
    Some(ContextUsageSnapshot {
        used_tokens: used,
        context_window: ctx_win,
        auto_compact_window,
        cache_read_tokens: cache_read,
        cache_write_tokens: cache_write,
        breakdown_json,
    })
}

/// 判断 `user` 帧是否为真实顶层用户消息文件检查点（排除 `tool_result`、`isMeta`、`isSynthetic` 与子代理帧）。
fn extract_user_checkpoint_uuid(v: &Value, parent_tool_use_id: Option<&str>) -> Option<String> {
    if parent_tool_use_id.is_some() {
        return None;
    }
    if v.get("isMeta").and_then(Value::as_bool).unwrap_or(false)
        || v.get("isSynthetic")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || v.get("sourceToolUseID")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    {
        return None;
    }
    if let Some(arr) = v.pointer("/message/content").and_then(Value::as_array) {
        if arr
            .iter()
            .any(|blk| blk.get("type").and_then(Value::as_str) == Some("tool_result"))
        {
            return None;
        }
    }
    v.get("uuid")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// 从 `system/init` 帧中解析命令列表（兼容对象数组与字符串数组），并统一执行 `mcp_prompt` 归类。
fn parse_system_init_commands(v: &Value) -> Vec<SlashCommandDescriptor> {
    if let Some(arr) = v.get("commands").and_then(Value::as_array) {
        if arr.iter().any(Value::is_object) {
            return parse_claude_initialize_commands(Some(arr.as_slice()));
        }
        let mut out = Vec::new();
        for item in arr {
            let Some(raw) = item.as_str() else {
                continue;
            };
            let name = raw.trim().trim_start_matches('/').trim();
            if name.is_empty() || name.starts_with("__") {
                continue;
            }
            out.push(SlashCommandDescriptor {
                name: name.to_string(),
                description: None,
                argument_hint: None,
                kind: classify_slash_command_kind(name, Some("init"), Some("command")),
                aliases: Vec::new(),
                insert_only: false,
                source: Some("init".to_string()),
            });
        }
        return out;
    }
    if let Some(arr) = v.get("slash_commands").and_then(Value::as_array) {
        let mut out = Vec::new();
        for item in arr {
            let Some(raw) = item.as_str() else {
                continue;
            };
            let name = raw.trim().trim_start_matches('/').trim();
            if name.is_empty() || name.starts_with("__") {
                continue;
            }
            out.push(SlashCommandDescriptor {
                name: name.to_string(),
                description: None,
                argument_hint: None,
                kind: classify_slash_command_kind(name, Some("init"), Some("command")),
                aliases: Vec::new(),
                insert_only: false,
                source: Some("init".to_string()),
            });
        }
        return out;
    }
    Vec::new()
}

pub(super) async fn handle_inbound_control_request(core: &Arc<ClaudeWarmCore>, v: &Value) {
    let Some(claude_req_id) = v
        .get("request_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
    else {
        return;
    };
    let request = v.get("request").unwrap_or(&Value::Null);
    let subtype = request
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or("");

    if !matches!(subtype, "can_use_tool" | "permission_request") {
        let err_frame = build_error_control_response(
            &claude_req_id,
            &format!("不支持的 control_request subtype: {subtype}"),
        );
        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let _ = core_clone.write_stdin_json(&err_frame).await;
        });
        return;
    }

    let tool_name = request
        .get("tool_name")
        .or_else(|| request.get("toolName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string();
    let tool_input = request
        .get("input")
        .or_else(|| request.get("tool_input"))
        .or_else(|| request.get("arguments"))
        .cloned()
        .unwrap_or_else(|| json!({}));

    // 1. 先执行硬性 tool_policy 拦截（fail-closed，命中直接拒绝且不上报交互卡片）
    if let Some(deny_reason) =
        check_tool_policy_hard_deny(&tool_name, &tool_input, &core.tool_policy)
    {
        let deny_frame = build_deny_control_response(&claude_req_id, &deny_reason, false);
        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let _ = core_clone.write_stdin_json(&deny_frame).await;
        });
        return;
    }

    let turn_id = core.current_turn_id();
    let parent_tool_use_id = v
        .get("parent_tool_use_id")
        .or_else(|| request.get("parent_tool_use_id"))
        .or_else(|| request.get("parentToolUseId"))
        .and_then(Value::as_str);

    let (subagent_id, pre_events) = {
        let mut tracker = core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        tracker.resolve_parent_tool_use_id(parent_tool_use_id, &turn_id)
    };
    for ev in pre_events {
        core.hub.emit(ev);
    }

    // 2. AskUserQuestion 走 UserInputRequested / respond_user_input 通道
    if tool_name.eq_ignore_ascii_case("AskUserQuestion") {
        let input_req_id = format!(
            "claude-input-{}",
            core.next_input_seq.fetch_add(1, Ordering::SeqCst)
        );
        let (tx, rx) = oneshot::channel::<String>();
        {
            let mut map = core.pending_user_inputs.lock().await;
            map.insert(
                input_req_id.clone(),
                PendingUserInputEntry {
                    turn_id: turn_id.clone(),
                    tx,
                },
            );
            core.pending_permission_count
                .fetch_add(1, Ordering::SeqCst);
        }
        core.hub
            .emit(AgentEvent::UserInputRequested(UserInputRequestEvent {
                request_id: input_req_id,
                turn_id,
                subagent_id,
                payload_json: tool_input.to_string(),
            }));

        let core_clone = Arc::clone(core);
        tokio::spawn(async move {
            let frame = match rx.await {
                Ok(answers_json) => {
                    build_user_input_control_response(&claude_req_id, &tool_input, &answers_json)
                }
                Err(_) => build_deny_control_response(&claude_req_id, "用户输入请求已取消", false),
            };
            let _ = core_clone.write_stdin_json(&frame).await;
        });
        return;
    }

    // 3. 常规工具权限 / ExitPlanMode Plan 审批走 PermissionRequested / respond_permission 通道
    let suggestions = request
        .get("permission_suggestions")
        .or_else(|| request.get("suggestions"))
        .or_else(|| request.get("updatedPermissions"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let perm_id = format!(
        "claude-perm-{}",
        core.next_perm_seq.fetch_add(1, Ordering::SeqCst)
    );
    let perm_event = build_permission_request_event(
        perm_id.clone(),
        turn_id.clone(),
        subagent_id,
        &tool_name,
        request,
        &tool_input,
        &suggestions,
    );

    let (tx, rx) = oneshot::channel::<PermissionReply>();
    {
        let mut map = core.pending_permissions.lock().await;
        map.insert(perm_id.clone(), PendingPermissionEntry { turn_id, tx });
        // 必须在发射 PermissionRequested 之前递增计数，防止调用方立刻 health_check 读到 0
        core.pending_permission_count
            .fetch_add(1, Ordering::SeqCst);
    }
    core.hub.emit(AgentEvent::PermissionRequested(perm_event));

    let core_clone = Arc::clone(core);
    tokio::spawn(async move {
        let frame = match rx.await {
            Ok(reply) => build_claude_permission_control_response(
                &claude_req_id,
                &tool_name,
                &tool_input,
                &suggestions,
                &reply,
            ),
            Err(_) => build_deny_control_response(&claude_req_id, "权限审批已取消", true),
        };
        let _ = core_clone.write_stdin_json(&frame).await;
    });
}

pub(super) async fn handle_stdout_json_line(
    core: &Arc<ClaudeWarmCore>,
    v: &Value,
    raw_trimmed: &str,
) {
    if let Some(sid) = v.get("session_id").and_then(Value::as_str) {
        core.bind_session_id_if_changed(sid);
    }

    let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
    match ev_type {
        "control_response" => {
            let req_id = v
                .pointer("/response/request_id")
                .or_else(|| v.get("request_id"))
                .and_then(Value::as_str)
                .map(ToString::to_string);
            if let Some(rid) = req_id {
                let waiter = core.pending_control.lock().await.waiters.remove(&rid);
                if let Some(tx) = waiter {
                    let subtype = v
                        .pointer("/response/subtype")
                        .and_then(Value::as_str)
                        .unwrap_or("success");
                    if subtype == "error" {
                        let msg = v
                            .pointer("/response/error")
                            .or_else(|| v.pointer("/response/message"))
                            .and_then(Value::as_str)
                            .unwrap_or("Claude control_request 返回错误")
                            .to_string();
                        let _ = tx.send(Err(msg));
                    } else {
                        let inner = v
                            .pointer("/response/response")
                            .cloned()
                            .unwrap_or(Value::Null);
                        let _ = tx.send(Ok(inner));
                    }
                }
            }
        }
        "control_request" => {
            handle_inbound_control_request(core, v).await;
        }
        "error" => {
            let err_msg = v
                .pointer("/error/message")
                .or_else(|| v.get("message"))
                .or_else(|| v.get("error"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| raw_trimmed.to_string());
            core.finish_active_turn(
                None,
                TurnOutcome::Failed {
                    error: err_msg,
                    interrupted: false,
                },
            )
            .await;
        }
        "system" => {
            let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
            let turn_id = core.current_turn_id();
            match subtype {
                "init" => {
                    if let Some(acw) = extract_auto_compact_window(v) {
                        core.set_cached_auto_compact_window(acw);
                    }
                    let cmds = parse_system_init_commands(v);
                    if !cmds.is_empty() {
                        core.hub.emit(AgentEvent::CommandsUpdated(cmds));
                    }
                }
                "task_started" => {
                    let evs = {
                        let mut tracker = core
                            .subagent_tracker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        tracker.handle_task_started(v, &turn_id)
                    };
                    for ev in evs {
                        core.hub.emit(ev);
                    }
                }
                "task_progress" => {
                    let evs = {
                        let mut tracker = core
                            .subagent_tracker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        tracker.handle_task_progress(v, &turn_id)
                    };
                    for ev in evs {
                        core.hub.emit(ev);
                    }
                }
                "task_notification" | "task_completed" | "task_finished" | "task_stopped"
                | "task_failed" => {
                    let evs = {
                        let mut tracker = core
                            .subagent_tracker
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        tracker.handle_task_notification(v, &turn_id)
                    };
                    for ev in evs {
                        core.hub.emit(ev);
                    }
                }
                "status" => {
                    if v.get("status").and_then(Value::as_str) == Some("compacting") {
                        let pre_tokens = v
                            .pointer("/compact_metadata/pre_tokens")
                            .or_else(|| v.pointer("/compact_metadata/preTokens"))
                            .or_else(|| v.get("pre_tokens"))
                            .or_else(|| v.get("preTokens"))
                            .and_then(Value::as_u64);
                        core.hub
                            .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                                phase: CompactionPhase::Started,
                                summary: None,
                                error: None,
                                pre_tokens,
                                post_tokens: None,
                            }));
                    }
                }
                "compact_boundary" => {
                    let trigger = v
                        .pointer("/compact_metadata/trigger")
                        .or_else(|| v.get("trigger"))
                        .and_then(Value::as_str)
                        .unwrap_or("manual");
                    let pre_tokens = v
                        .pointer("/compact_metadata/pre_tokens")
                        .or_else(|| v.pointer("/compact_metadata/preTokens"))
                        .or_else(|| v.get("pre_tokens"))
                        .or_else(|| v.get("preTokens"))
                        .and_then(Value::as_u64);
                    let post_tokens = v
                        .pointer("/compact_metadata/post_tokens")
                        .or_else(|| v.pointer("/compact_metadata/postTokens"))
                        .or_else(|| v.get("post_tokens"))
                        .or_else(|| v.get("postTokens"))
                        .and_then(Value::as_u64);
                    let err_msg = v
                        .pointer("/compact_metadata/error")
                        .or_else(|| v.get("error"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .or_else(|| {
                            v.get("is_error")
                                .and_then(Value::as_bool)
                                .filter(|&b| b)
                                .map(|_| "Claude Code 上下文压缩失败".to_string())
                        });
                    let explicit_summary = v
                        .pointer("/compact_metadata/summary")
                        .or_else(|| v.get("summary"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    let summary = explicit_summary.or_else(|| {
                        Some(match pre_tokens {
                            Some(tok) => format!(
                                "已完成会话上下文压缩（触发方式: {trigger}，压缩前约 {tok} tokens）"
                            ),
                            None => format!("已完成会话上下文压缩（触发方式: {trigger}）"),
                        })
                    });
                    if let Some(cur) = core
                        .active_turn
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_mut()
                    {
                        cur.saw_local_or_compact_output = true;
                        cur.saw_compaction_terminal = true;
                        if let Some(ref err) = err_msg {
                            cur.compaction_error = Some(err.clone());
                        }
                    }
                    let comp_ev = if let Some(err) = err_msg {
                        CompactionStatusEvent {
                            phase: CompactionPhase::Failed,
                            summary: None,
                            error: Some(err),
                            pre_tokens,
                            post_tokens,
                        }
                    } else {
                        // 压缩成功边界：清除压缩前缓存的旧上下文用量快照并推进世代，避免后续刷新继承过期 cache tokens
                        core.clear_last_context_usage_snapshot();
                        core.bump_context_epoch();
                        CompactionStatusEvent {
                            phase: CompactionPhase::Completed,
                            summary,
                            error: None,
                            pre_tokens,
                            post_tokens,
                        }
                    };
                    core.hub.emit(AgentEvent::CompactionStatus(comp_ev));
                }
                "local_command_output" => {
                    if let Some(raw_content) = v.get("content").and_then(Value::as_str) {
                        let cleaned = strip_ansi_codes(raw_content).trim().to_string();
                        if !cleaned.is_empty() {
                            if let Some(cur) = core
                                .active_turn
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .as_mut()
                            {
                                cur.saw_local_or_compact_output = true;
                            }
                            core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                                turn_id,
                                subagent_id: None,
                                delta: format!("{cleaned}\n"),
                            }));
                        }
                    }
                }
                _ => {
                    if v.get("status").and_then(Value::as_str) == Some("compacting") {
                        let pre_tokens = v
                            .pointer("/compact_metadata/pre_tokens")
                            .or_else(|| v.get("pre_tokens"))
                            .or_else(|| v.get("preTokens"))
                            .and_then(Value::as_u64);
                        core.hub
                            .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                                phase: CompactionPhase::Started,
                                summary: None,
                                error: None,
                                pre_tokens,
                                post_tokens: None,
                            }));
                    }
                }
            }
        }
        "stream_event" => {
            let turn_id = core.current_turn_id();
            let parent_tool_use_id = v.get("parent_tool_use_id").and_then(Value::as_str);
            let (subagent_id, pre_events) = {
                let mut tracker = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                tracker.resolve_parent_tool_use_id(parent_tool_use_id, &turn_id)
            };
            for ev in pre_events {
                core.hub.emit(ev);
            }

            if let Some(ev) = v.get("event") {
                let inner_type = ev.get("type").and_then(Value::as_str).unwrap_or("");
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let scope = subagent_id.clone();
                if inner_type == "message_start" {
                    if let Some(cur) = active.as_mut() {
                        cur.streamed_text_by_scope.insert(scope.clone(), false);
                        cur.streamed_thinking_by_scope.insert(scope, false);
                    }
                } else if inner_type == "content_block_start" {
                    let already_thinking = active
                        .as_ref()
                        .and_then(|c| c.streamed_thinking_by_scope.get(&scope))
                        .copied()
                        .unwrap_or(false);
                    if ev.pointer("/content_block/type").and_then(Value::as_str) == Some("thinking")
                        && already_thinking
                    {
                        drop(active);
                        core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                            turn_id,
                            subagent_id,
                            delta: "\n\n".to_string(),
                        }));
                    }
                } else if inner_type == "content_block_delta" {
                    if let Some(delta) = ev.get("delta") {
                        match delta.get("type").and_then(Value::as_str) {
                            Some("text_delta") => {
                                if let Some(txt) = delta
                                    .get("text")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    if let Some(cur) = active.as_mut() {
                                        cur.streamed_text_by_scope.insert(scope, true);
                                    }
                                    drop(active);
                                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                                        turn_id,
                                        subagent_id,
                                        delta: txt.to_string(),
                                    }));
                                }
                            }
                            Some("thinking_delta") => {
                                if let Some(th) = delta
                                    .get("thinking")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                                {
                                    if let Some(cur) = active.as_mut() {
                                        cur.streamed_thinking_by_scope.insert(scope, true);
                                    }
                                    drop(active);
                                    core.hub.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                                        turn_id,
                                        subagent_id,
                                        delta: th.to_string(),
                                    }));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        "user" | "assistant" => {
            let turn_id = core.current_turn_id();
            let parent_tool_use_id = v.get("parent_tool_use_id").and_then(Value::as_str);
            let (subagent_id, pre_events) = {
                let mut tracker = core
                    .subagent_tracker
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                tracker.resolve_parent_tool_use_id(parent_tool_use_id, &turn_id)
            };
            for ev in pre_events {
                core.hub.emit(ev);
            }

            // 若 assistant 调用了 Agent/Task 等原生子代理工具，先登记元数据与父子链
            if ev_type == "assistant" {
                if let Some(arr) = v.pointer("/message/content").and_then(Value::as_array) {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    for block in arr {
                        if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                            let name = block.get("name").and_then(Value::as_str).unwrap_or("");
                            if zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS
                                .iter()
                                .any(|t| t.eq_ignore_ascii_case(name))
                            {
                                if let Some(cid) = block.get("id").and_then(Value::as_str) {
                                    let inp = block.get("input").unwrap_or(&Value::Null);
                                    tracker.register_subagent_tool_call(
                                        cid,
                                        parent_tool_use_id,
                                        inp,
                                    );
                                }
                            }
                        }
                    }
                }
            }

            let (mut streamed_text, mut streamed_thinking) = {
                let active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let scope = subagent_id.clone();
                (
                    active
                        .as_ref()
                        .and_then(|c| c.streamed_text_by_scope.get(&scope))
                        .copied()
                        .unwrap_or(false),
                    active
                        .as_ref()
                        .and_then(|c| c.streamed_thinking_by_scope.get(&scope))
                        .copied()
                        .unwrap_or(false),
                )
            };

            let (parsed_events, saw_local_out) = parse_claude_message_events(
                ev_type,
                v,
                &turn_id,
                subagent_id.as_deref(),
                &mut streamed_text,
                &mut streamed_thinking,
            );

            // 捕获顶层人类 user 帧真实 `uuid` 作为原生文件检查点锚点（过滤空 turn_id 与 /compact 内部轮次）
            let is_compact_turn = core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|cur| cur.is_compact_turn);
            if ev_type == "user"
                && !saw_local_out
                && !turn_id.trim().is_empty()
                && !is_compact_turn
            {
                if let Some(cp_uuid) = extract_user_checkpoint_uuid(v, parent_tool_use_id) {
                    if core.record_checkpoint_once(&cp_uuid) {
                        core.hub.emit(AgentEvent::CheckpointRecorded(CheckpointRef {
                            checkpoint_id: cp_uuid.clone(),
                            turn_id: turn_id.clone(),
                            user_message_id: Some(cp_uuid),
                            fingerprint: None,
                            occurrence: None,
                            includes_files: core.file_checkpointing_enabled,
                        }));
                    }
                }
            }

            {
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(cur) = active.as_mut() {
                    cur.streamed_text_by_scope
                        .insert(subagent_id.clone(), streamed_text);
                    cur.streamed_thinking_by_scope
                        .insert(subagent_id.clone(), streamed_thinking);
                    if saw_local_out {
                        cur.saw_local_or_compact_output = true;
                    }
                }
            }

            for ev in parsed_events {
                let post_subagent = if let AgentEvent::ToolFinished(ref tf) = ev {
                    let mut tracker = core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.handle_tool_result(&tf.call_id, tf.is_error, &tf.output, &turn_id)
                } else {
                    None
                };
                core.hub.emit(ev);
                if let Some(sub_ev) = post_subagent {
                    core.hub.emit(sub_ev);
                }
            }
        }
        "result" => {
            if let Some(u) = v.get("usage") {
                core.hub.emit(AgentEvent::Usage(TokenUsage {
                    input_tokens: u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0),
                    output_tokens: u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0),
                    cache_read_tokens: u
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                }));
            }
            let mut needs_usage_breakdown = false;
            if let Some(acw) = extract_auto_compact_window(v) {
                core.set_cached_auto_compact_window(acw);
            }
            if let Some(ctx_snap) =
                extract_context_usage_with_cache(v, core.cached_auto_compact_window())
            {
                needs_usage_breakdown = ctx_snap.breakdown_json.is_none();
                core.set_last_context_usage_snapshot(ctx_snap.clone());
                core.hub.emit(AgentEvent::ContextUsage(ctx_snap));
            }

            let subtype = v.get("subtype").and_then(Value::as_str).unwrap_or("");
            let errors_joined: Option<String> = v
                .get("errors")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToString::to_string))
                        .collect::<Vec<_>>()
                        .join("; ")
                })
                .filter(|s| !s.trim().is_empty());
            let result_interrupted = v
                .get("interrupted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || matches!(
                    subtype.to_ascii_lowercase().as_str(),
                    "interrupted" | "cancelled" | "canceled" | "aborted"
                );
            let is_error = !result_interrupted
                && (v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
                    || subtype.starts_with("error")
                    || errors_joined.is_some());
            let summary = v
                .get("result")
                .and_then(Value::as_str)
                .map(ToString::to_string);

            if result_interrupted {
                core.finish_active_turn(
                    None,
                    TurnOutcome::Completed {
                        summary,
                        interrupted: true,
                    },
                )
                .await;
                return;
            }

            if is_error {
                let fail_msg = summary
                    .filter(|s| !s.trim().is_empty())
                    .or(errors_joined)
                    .unwrap_or_else(|| {
                        if subtype.is_empty() {
                            "Claude Code 执行返回错误".into()
                        } else {
                            format!("Claude Code 执行失败 ({subtype})")
                        }
                    });
                core.finish_active_turn(
                    None,
                    TurnOutcome::Failed {
                        error: fail_msg,
                        interrupted: false,
                    },
                )
                .await;
                return;
            }

            // 判断本轮内通过 steer_turn 追加的消息是否已全部随本 result 回显：
            // 若仍有未消费的 steer 消息则保持本轮继续等待后续 result，否则结束本轮并保持进程存活。
            let (has_more_in_turn, need_sep_turn_id) = {
                let mut active = core.active_turn.lock().unwrap_or_else(|e| e.into_inner());
                let Some(cur) = active.as_mut() else {
                    return;
                };
                if cur.interrupted {
                    (false, None)
                } else {
                    let result_uuids: Option<Vec<String>> = v
                        .get("user_message_uuids")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|u| u.as_str().map(ToString::to_string))
                                .collect()
                        });
                    let use_uuid = match cur.use_result_uuid_accounting {
                        Some(flag) => flag,
                        None => {
                            let matched = result_uuids.as_ref().is_some_and(|arr| {
                                arr.iter().any(|u| cur.outstanding_prompts.contains(u))
                            });
                            cur.use_result_uuid_accounting = Some(matched);
                            matched
                        }
                    };
                    let more = if use_uuid {
                        if let Some(arr) = result_uuids.as_ref() {
                            for u in arr {
                                cur.outstanding_prompts.remove(u);
                            }
                        }
                        !cur.outstanding_prompts.is_empty()
                    } else {
                        cur.pending_results = cur.pending_results.saturating_sub(1);
                        cur.pending_results > 0
                    };
                    if more {
                        let had_text = cur
                            .streamed_text_by_scope
                            .get(&None)
                            .copied()
                            .unwrap_or(false);
                        cur.streamed_text_by_scope.clear();
                        cur.streamed_thinking_by_scope.clear();
                        (true, had_text.then(|| cur.turn_id.clone()))
                    } else {
                        (false, None)
                    }
                }
            };

            if has_more_in_turn {
                if let Some(tid) = need_sep_turn_id {
                    core.hub.emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: tid,
                        subagent_id: None,
                        delta: "\n\n".to_string(),
                    }));
                }
                return;
            }

            // 判断本轮是否为 /compact 内部轮次（避免与 mod.rs::compact 双路重复刷新 get_context_usage）
            let is_compact_turn = core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|cur| cur.is_compact_turn);

            // 仅收口当前轮次（发射 TurnCompleted 并置 busy=false），保持子进程与 stdin 存活！
            core.finish_active_turn(
                None,
                TurnOutcome::Completed {
                    summary,
                    interrupted: false,
                },
            )
            .await;

            // 若非 compact 轮次、result 未包含上下文分项明细且 CLI 支持 get_context_usage，则按当前世代异步补充查询
            if !is_compact_turn
                && needs_usage_breakdown
                && core.supports_get_context_usage.load(Ordering::SeqCst)
                && core.alive.load(Ordering::SeqCst)
                && !core.closing.load(Ordering::SeqCst)
            {
                let refresh_core = Arc::clone(core);
                let expected_epoch = core.current_context_epoch();
                tokio::spawn(async move {
                    super::native_ops::refresh_context_usage_if_supported(
                        &refresh_core,
                        expected_epoch,
                    )
                    .await;
                });
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_v3::ClaudeWarmSession;
    use zf_contracts::zeroflow_runtime::types::CompactionPhase;

    fn drain_events(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<AgentEvent>,
    ) -> Vec<AgentEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = rx.try_recv() {
            out.push(ev);
        }
        out
    }

    #[tokio::test]
    async fn parses_init_auto_compact_window_and_compaction_boundary_events() {
        let session = ClaudeWarmSession::new_for_unit_test("t-proto-1", "u-proto-1", None);
        let mut rx = session.event_rx.lock().await.take().unwrap();

        // 1. system/init 上报真实 autoCompactThreshold，并在后续 result 发射 ContextUsage 时透出
        let init_frame = json!({
            "type": "system",
            "subtype": "init",
            "session_id": "sid-init-1",
            "autoCompactThreshold": 160000
        });
        handle_stdout_json_line(&session.core, &init_frame, &init_frame.to_string()).await;

        let result_frame = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "done",
            "modelUsage": {
                "claude-sonnet-4-5": {
                    "inputTokens": 40000,
                    "outputTokens": 2000,
                    "cacheReadInputTokens": 1000,
                    "cacheCreationInputTokens": 500,
                    "contextWindow": 200000
                }
            },
            "user_message_uuids": ["u-proto-1"]
        });
        handle_stdout_json_line(&session.core, &result_frame, &result_frame.to_string()).await;

        let evs = drain_events(&mut rx);
        let ctx = evs
            .iter()
            .find_map(|e| match e {
                AgentEvent::ContextUsage(s) => Some(s),
                _ => None,
            })
            .expect("result 帧应发射 ContextUsage");
        assert_eq!(ctx.context_window, 200_000);
        assert_eq!(
            ctx.auto_compact_window,
            Some(160_000),
            "应透传 system/init 上报的真实 autoCompactThreshold"
        );

        // 2. system status: "compacting" -> CompactionStatus(Started)
        let compacting_frame = json!({
            "type": "system",
            "subtype": "status",
            "status": "compacting"
        });
        handle_stdout_json_line(
            &session.core,
            &compacting_frame,
            &compacting_frame.to_string(),
        )
        .await;

        // 3. system subtype: "compact_boundary" -> CompactionStatus(Completed)
        let boundary_frame = json!({
            "type": "system",
            "subtype": "compact_boundary",
            "compact_metadata": {
                "trigger": "auto",
                "pre_tokens": 158000,
                "post_tokens": 24000
            }
        });
        handle_stdout_json_line(
            &session.core,
            &boundary_frame,
            &boundary_frame.to_string(),
        )
        .await;

        let comp_evs: Vec<_> = drain_events(&mut rx)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::CompactionStatus(st) => Some(st),
                _ => None,
            })
            .collect();
        assert_eq!(
            comp_evs.len(),
            2,
            "应按序发射 Started 与 Completed 两条 CompactionStatus: {comp_evs:?}"
        );
        assert_eq!(comp_evs[0].phase, CompactionPhase::Started);
        assert_eq!(comp_evs[1].phase, CompactionPhase::Completed);
        assert_eq!(comp_evs[1].pre_tokens, Some(158_000));
        assert_eq!(comp_evs[1].post_tokens, Some(24_000));

        // 4. 未上报 autoCompactThreshold 的会话，ContextUsage.auto_compact_window 必须为 None（严禁编造）
        let session_plain = ClaudeWarmSession::new_for_unit_test("t-proto-2", "u-proto-2", None);
        let mut rx_plain = session_plain.event_rx.lock().await.take().unwrap();
        let plain_result = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "ok",
            "modelUsage": {
                "claude-sonnet-4-5": {
                    "inputTokens": 1000,
                    "outputTokens": 200,
                    "contextWindow": 200000
                }
            },
            "user_message_uuids": ["u-proto-2"]
        });
        handle_stdout_json_line(
            &session_plain.core,
            &plain_result,
            &plain_result.to_string(),
        )
        .await;
        let plain_evs = drain_events(&mut rx_plain);
        let plain_ctx = plain_evs
            .iter()
            .find_map(|e| match e {
                AgentEvent::ContextUsage(s) => Some(s),
                _ => None,
            })
            .expect("应发射 ContextUsage");
        assert_eq!(
            plain_ctx.auto_compact_window, None,
            "未上报阈值时严禁编造默认 auto_compact_window"
        );

        // 5. 验证 snake_case `auto_compact_window` 与 `compact_boundary` 失败态发射 CompactionPhase::Failed
        let init_snake = json!({
            "type": "system",
            "subtype": "init",
            "auto_compact_window": 175000
        });
        handle_stdout_json_line(&session_plain.core, &init_snake, &init_snake.to_string()).await;
        assert_eq!(session_plain.core.cached_auto_compact_window(), Some(175_000));

        let failed_boundary = json!({
            "type": "system",
            "subtype": "compact_boundary",
            "is_error": true,
            "error": "compaction quota exceeded"
        });
        handle_stdout_json_line(
            &session_plain.core,
            &failed_boundary,
            &failed_boundary.to_string(),
        )
        .await;
        let failed_evs: Vec<_> = drain_events(&mut rx_plain)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::CompactionStatus(st) => Some(st),
                _ => None,
            })
            .collect();
        assert_eq!(failed_evs.len(), 1);
        assert_eq!(failed_evs[0].phase, CompactionPhase::Failed);
        assert_eq!(
            failed_evs[0].error.as_deref(),
            Some("compaction quota exceeded")
        );
    }

    #[tokio::test]
    async fn captures_user_message_uuid_as_file_checkpoint() {
        let session = ClaudeWarmSession::new_for_unit_test("t-cp-1", "u-cp-1", None);
        let mut rx = session.event_rx.lock().await.take().unwrap();

        // 1. 合法顶层用户消息帧（带 uuid）-> CheckpointRecorded { includes_files: true }
        let user_frame = json!({
            "type": "user",
            "uuid": "550e8400-e29b-41d4-a716-446655440000",
            "parent_tool_use_id": null,
            "message": {
                "role": "user",
                "content": [{ "type": "text", "text": "重构模块" }]
            }
        });
        handle_stdout_json_line(&session.core, &user_frame, &user_frame.to_string()).await;

        // 重复相同 uuid 不得重复发射
        handle_stdout_json_line(&session.core, &user_frame, &user_frame.to_string()).await;

        // 2. tool_result / isMeta / 子代理 user 帧不得误发射 CheckpointRecorded
        let tool_res_frame = json!({
            "type": "user",
            "uuid": "uuid-tool-res",
            "message": {
                "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": "call-1", "content": "ok" }]
            }
        });
        handle_stdout_json_line(&session.core, &tool_res_frame, &tool_res_frame.to_string()).await;

        let meta_frame = json!({
            "type": "user",
            "uuid": "uuid-meta",
            "isMeta": true,
            "message": {
                "role": "user",
                "content": [{ "type": "text", "text": "skill injection" }]
            }
        });
        handle_stdout_json_line(&session.core, &meta_frame, &meta_frame.to_string()).await;

        let subagent_user_frame = json!({
            "type": "user",
            "uuid": "uuid-subagent",
            "parent_tool_use_id": "toolu_parent_99",
            "message": {
                "role": "user",
                "content": [{ "type": "text", "text": "subtask prompt" }]
            }
        });
        handle_stdout_json_line(
            &session.core,
            &subagent_user_frame,
            &subagent_user_frame.to_string(),
        )
        .await;

        let checkpoints: Vec<_> = drain_events(&mut rx)
            .into_iter()
            .filter_map(|e| match e {
                AgentEvent::CheckpointRecorded(cp) => Some(cp),
                _ => None,
            })
            .collect();
        assert_eq!(
            checkpoints.len(),
            1,
            "仅顶层用户消息 uuid 应发射唯一一次 CheckpointRecorded: {checkpoints:?}"
        );
        assert_eq!(
            checkpoints[0].checkpoint_id,
            "550e8400-e29b-41d4-a716-446655440000"
        );
        assert_eq!(checkpoints[0].turn_id, "t-cp-1");
        assert_eq!(
            checkpoints[0].user_message_id.as_deref(),
            Some("550e8400-e29b-41d4-a716-446655440000")
        );
        assert!(checkpoints[0].fingerprint.is_none());
        assert!(checkpoints[0].occurrence.is_none());
        assert!(checkpoints[0].includes_files);

        // 3. 空 turn_id（无活跃轮次）不得误发 CheckpointRecorded
        let idle_session = ClaudeWarmSession::new_for_unit_test("t-idle", "u-idle", None);
        let mut idle_rx = idle_session.event_rx.lock().await.take().unwrap();
        idle_session.finish_active_turn_completed_for_test(None).await;
        let _ = drain_events(&mut idle_rx);
        let idle_user = json!({
            "type": "user",
            "uuid": "uuid-idle-replay",
            "message": { "role": "user", "content": [{ "type": "text", "text": "replay" }] }
        });
        handle_stdout_json_line(&idle_session.core, &idle_user, &idle_user.to_string()).await;
        let idle_cps: Vec<_> = drain_events(&mut idle_rx)
            .into_iter()
            .filter(|e| matches!(e, AgentEvent::CheckpointRecorded(_)))
            .collect();
        assert!(idle_cps.is_empty(), "无活跃轮次（空 turn_id）不得发射 CheckpointRecorded");

        // 4. /compact 内部轮次不得误发 CheckpointRecorded
        let (cmp_tx, _cmp_rx) = oneshot::channel();
        let cmp_session =
            ClaudeWarmSession::new_for_unit_test("t-compact-cp", "u-compact-cp", Some(cmp_tx));
        let mut cmp_rx = cmp_session.event_rx.lock().await.take().unwrap();
        let cmp_user = json!({
            "type": "user",
            "uuid": "uuid-compact-internal",
            "message": { "role": "user", "content": [{ "type": "text", "text": "/compact" }] }
        });
        handle_stdout_json_line(&cmp_session.core, &cmp_user, &cmp_user.to_string()).await;
        let cmp_cps: Vec<_> = drain_events(&mut cmp_rx)
            .into_iter()
            .filter(|e| matches!(e, AgentEvent::CheckpointRecorded(_)))
            .collect();
        assert!(cmp_cps.is_empty(), "/compact 内部轮次不得发射 CheckpointRecorded");
    }

    #[test]
    fn extract_auto_compact_window_ignores_generic_context_window_and_tokens() {
        // 反例：通用 context / contextUsage / context_usage 中的泛型 window / tokens / threshold 不得误判为自动压缩阈值
        assert_eq!(
            extract_auto_compact_window(&json!({ "context": { "window": 200000, "tokens": 50000 } })),
            None
        );
        assert_eq!(
            extract_auto_compact_window(&json!({ "contextUsage": { "window": 200000, "threshold": 100000 } })),
            None
        );
        assert_eq!(
            extract_auto_compact_window(&json!({ "context_usage": { "window": 200000, "tokens": 40000 } })),
            None
        );

        // 正例：仅专用 autoCompact / auto_compact 对象或显式 autoCompact* 键可命中
        assert_eq!(
            extract_auto_compact_window(&json!({ "autoCompact": { "window": 157000 } })),
            Some(157_000)
        );
        assert_eq!(
            extract_auto_compact_window(&json!({ "context": { "autoCompact": { "threshold": 155000 } } })),
            Some(155_000)
        );
        assert_eq!(
            extract_auto_compact_window(&json!({ "context": { "autoCompactThreshold": 156000 } })),
            Some(156_000)
        );
    }

    #[tokio::test]
    async fn compact_boundary_error_propagates_failure_to_compact_waiter() {
        let (done_tx, done_rx) = oneshot::channel();
        let session = ClaudeWarmSession::new_for_unit_test("t-cmp-err", "u-cmp-err", Some(done_tx));
        let mut rx = session.event_rx.lock().await.take().unwrap();

        let err_boundary = json!({
            "type": "system",
            "subtype": "compact_boundary",
            "is_error": true,
            "error": "compaction rejected by policy"
        });
        handle_stdout_json_line(&session.core, &err_boundary, &err_boundary.to_string()).await;

        // 即使后续 result 帧未标 is_error，compact() 仍必须收到失败错误而非误报成功
        let ok_result = json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "result": "",
            "user_message_uuids": ["u-cmp-err"]
        });
        handle_stdout_json_line(&session.core, &ok_result, &ok_result.to_string()).await;

        let res = done_rx.await.unwrap();
        assert!(
            matches!(res, Err(ref msg) if msg.contains("compaction rejected by policy")),
            "compact_boundary 错误必须传播给 compact() 调用方: {res:?}"
        );
        let evs = drain_events(&mut rx);
        assert!(evs.iter().any(|e| matches!(
            e,
            AgentEvent::CompactionStatus(st)
                if st.phase == CompactionPhase::Failed
                    && st.error.as_deref() == Some("compaction rejected by policy")
        )));
    }
}

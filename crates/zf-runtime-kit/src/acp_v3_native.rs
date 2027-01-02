//! ACP v3 原生会话能力与方言钩子模块（`AcpDialectHooks`）。
//! 集中封装标准 `usage_update`、`x.ai/models/update`、消息指纹与出现次数追踪、
//! Agy `_meta.jetbrains.air.fork` 构造、Grok 工具 Diff 提取及 `/compact` / `rewind` 校验，
//! 保持 `acp_v3.rs` 主连接内核精简可控。

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use similar::{ChangeTag, TextDiff};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, CheckpointRef, CompactionPhase, CompactionStatusEvent,
    ContextUsageSnapshot, FileDiffEntry, ForkRequest, ForkResult, RewindAction, RewindRequest,
    RewindResult, SlashCommandDescriptor, TokenUsage, TurnDiffEvent,
};
use zpf_codec::WitResult;

use crate::acp::{
    build_prompt_blocks, extract_context_window, is_method_not_found_error, write_json_line,
    RpcError,
};
use crate::acp_v3::{AcpWarmCore, ActiveTurnState, SessionActivity, TurnOutcome};
use crate::diff_parser::parse_unified_diff;

/// 从 ACP `tool_call` / `tool_call_update` 载荷提取结构化文件变更列表的函数签名。
pub type ToolDiffExtractor = fn(&Value) -> Vec<FileDiffEntry>;

/// ACP 原生 `/compact` 门控策略：确保运行期执行门禁与各插件能力声明严格一致，
/// 杜绝未声明压缩能力的插件被服务端命令广播绕过。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AcpCompactPolicy {
    /// 严禁通过 `/compact` 执行压缩，忽略一切 `available_commands_update`（OpenCode 3A / DSH 3A）。
    #[default]
    Disabled,
    /// 始终允许通过 `/compact` 执行压缩（Grok）。
    Always,
    /// 默认允许（可由 `probe` 结果初始化）；收到非空 `available_commands_update` 不含 `compact` 时实时降级（Agy）。
    DefaultEnabledUnlessOmitted { initial_enabled: bool },
    /// 仅按 `available_commands_update` 实时判定（可由 `probe` 结果初始化），每次命令更新实时覆盖（Qoder）。
    DynamicCommandOnly { initial_enabled: bool },
}

impl AcpCompactPolicy {
    pub(crate) fn initial_enabled(self) -> bool {
        match self {
            Self::Disabled => false,
            Self::Always => true,
            Self::DefaultEnabledUnlessOmitted { initial_enabled }
            | Self::DynamicCommandOnly { initial_enabled } => initial_enabled,
        }
    }
}

/// ACP v3 运行时方言钩子配置（全部字段默认关闭，保证未声明能力的运行时零误触发）。
#[derive(Clone, Default, Debug)]
pub struct AcpDialectHooks {
    /// 压缩进行期间忽略过期的 `usage_update`（Agy 专用）。
    pub ignore_usage_during_compaction: bool,
    /// 运行中收到 `steer_turn` 时直接向活动会话发送并发 `session/prompt`（Agy 专用）。
    pub prompt_steers: bool,
    /// 是否默认支持通过 `/compact [instructions]` 在 `session/prompt` 通道触发压缩（兼容字段；若同时指定了非 `Disabled` 的 `compact_policy` 则以后者为准）。
    pub compact_via_slash: bool,
    /// 精细化 `/compact` 门控策略（优先于 `compact_via_slash`）。
    pub compact_policy: AcpCompactPolicy,
    /// 通过 `/compact` 触发压缩时是否允许附带自定义指令。
    pub compact_supports_instructions: bool,
    /// 原生分叉 RPC 方法名（如 `Some("session/fork")` / `Some("x.ai/session/fork")`；`None` 表示不支持）。
    pub fork_rpc_method: Option<&'static str>,
    /// 是否通过 Agy `_meta.jetbrains.air.fork` 扩展 `session/fork` 执行仅历史回退（`HistoryOnly`）。
    pub rewind_via_agy_fork_meta: bool,
    /// 可选工具载荷原生 Diff 提取器（如 Grok 工具 diff）。
    pub extract_tool_diff: Option<ToolDiffExtractor>,
    /// 可选模型上下文窗口兜底值（当 ACP 仅上报总 token 而未上报窗口上限时使用）。
    pub model_context_window_hint: Option<u64>,
}

impl AcpDialectHooks {
    /// 解析当前生效的 `/compact` 门控策略。
    pub fn effective_compact_policy(&self) -> AcpCompactPolicy {
        match self.compact_policy {
            AcpCompactPolicy::Disabled if self.compact_via_slash => AcpCompactPolicy::Always,
            policy => policy,
        }
    }
}

/// 生成用户消息文本的确定性 BLAKE3 截断指纹（32 字符十六进制），供 Agy 按消息点分叉/回退锚定。
pub fn compute_message_fingerprint(text: &str) -> String {
    let hex = blake3::hash(text.as_bytes()).to_hex();
    hex[..32].to_string()
}

/// 每会话用户消息指纹出现次数追踪器：
/// 按轮次顺序保存 `(turn_id, fingerprint)`，在 Agy 历史回退后精确裁切目标点及之后记录并重算 `counts`。
#[derive(Default)]
pub(crate) struct MessageFingerprintTracker {
    history: Vec<(String, String)>,
    counts: HashMap<String, u32>,
}

impl MessageFingerprintTracker {
    pub(crate) fn record(&mut self, turn_id: &str, text: &str) -> CheckpointRef {
        let fp = compute_message_fingerprint(text);
        let entry = self.counts.entry(fp.clone()).or_insert(0);
        let occurrence = *entry;
        *entry = entry.saturating_add(1);
        self.history.push((turn_id.to_string(), fp.clone()));
        CheckpointRef {
            checkpoint_id: turn_id.to_string(),
            turn_id: turn_id.to_string(),
            user_message_id: Some(turn_id.to_string()),
            fingerprint: Some(fp),
            occurrence: Some(occurrence),
            includes_files: false,
        }
    }

    /// 回退至 `target` 锚点成功后，裁切该锚点及其之后所有记录并重算各指纹出现次数。
    pub(crate) fn truncate_from_checkpoint(&mut self, target: &CheckpointRef) {
        let target_ids = [
            Some(target.turn_id.as_str()),
            Some(target.checkpoint_id.as_str()),
            target.user_message_id.as_deref(),
        ];
        let cut_idx = self
            .history
            .iter()
            .position(|(tid, _)| {
                target_ids
                    .iter()
                    .flatten()
                    .any(|id| !id.trim().is_empty() && tid == id)
            })
            .or_else(|| {
                let fp = target.fingerprint.as_deref()?.trim();
                if fp.is_empty() {
                    return None;
                }
                let want_occ = target.occurrence.unwrap_or(0);
                let mut seen = 0u32;
                self.history.iter().position(|(_, h_fp)| {
                    if h_fp == fp {
                        if seen == want_occ {
                            return true;
                        }
                        seen = seen.saturating_add(1);
                    }
                    false
                })
            });

        if let Some(idx) = cut_idx {
            self.history.truncate(idx);
            self.counts.clear();
            for (_, fp) in &self.history {
                let entry = self.counts.entry(fp.clone()).or_insert(0);
                *entry = entry.saturating_add(1);
            }
        }
    }
}

/// 构造 Agy 按消息点分叉/回退所需的 `_meta` 载荷：
/// `{"jetbrains.air.fork": {"version": 1, "messageId": ..., "messageFingerprint": ..., "messageOccurrence": ...}}`。
pub fn build_agy_fork_meta(cp: &CheckpointRef) -> Value {
    let message_id = cp
        .user_message_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(cp.checkpoint_id.as_str());
    let mut fork_obj = serde_json::Map::new();
    fork_obj.insert("version".into(), json!(1));
    fork_obj.insert("messageId".into(), json!(message_id));
    if let Some(fp) = cp
        .fingerprint
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        fork_obj.insert("messageFingerprint".into(), json!(fp));
    }
    if let Some(occ) = cp.occurrence {
        fork_obj.insert("messageOccurrence".into(), json!(occ));
    }
    json!({
        "jetbrains.air.fork": Value::Object(fork_obj),
    })
}

/// 构造 ACP `session/fork` 或 `x.ai/session/fork` 的 JSON-RPC 请求参数。
pub(crate) fn build_acp_fork_params(
    session_id: &str,
    cwd: &str,
    mcp_servers: &[Value],
    checkpoint: Option<&CheckpointRef>,
    use_agy_fork_meta: bool,
) -> Value {
    let mut params = serde_json::Map::new();
    params.insert("sessionId".into(), json!(session_id));
    params.insert("cwd".into(), json!(cwd));
    params.insert("mcpServers".into(), Value::Array(mcp_servers.to_vec()));
    if let Some(cp) = checkpoint {
        if use_agy_fork_meta {
            params.insert("_meta".into(), build_agy_fork_meta(cp));
        } else if !cp.checkpoint_id.trim().is_empty() {
            params.insert("_meta".into(), json!({ "checkpointId": cp.checkpoint_id }));
        }
    }
    Value::Object(params)
}

/// 从 `session/fork` / `x.ai/session/fork` 响应中提取新分叉会话 ID。
pub(crate) fn extract_fork_session_id(result: &Value) -> Option<String> {
    result
        .get("sessionId")
        .or_else(|| result.get("session_id"))
        .or_else(|| result.get("id"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// 校验 ACP `rewind` 请求：严格拒绝不支持回退、两阶段暂存动作或 `revert_files=true` 伪造能力。
pub(crate) fn validate_acp_rewind_request(
    dialect: &AcpDialectHooks,
    runtime_name: &str,
    req: &RewindRequest,
) -> std::result::Result<CheckpointRef, String> {
    if !dialect.rewind_via_agy_fork_meta {
        return Err(format!("{runtime_name} 当前不支持原生会话回退"));
    }
    if req.action != RewindAction::Apply {
        return Err(format!(
            "{runtime_name} 不支持两阶段暂存回退操作（{:?}）",
            req.action
        ));
    }
    if req.revert_files {
        return Err(format!(
            "{runtime_name} 原生回退仅支持回退对话历史，不支持回滚工作区文件"
        ));
    }
    let Some(cp) = req.checkpoint.clone() else {
        return Err("执行原生历史回退必须提供有效的 checkpoint 锚点".into());
    };
    if cp.checkpoint_id.trim().is_empty()
        && cp
            .user_message_id
            .as_deref()
            .map(str::trim)
            .is_none_or(str::is_empty)
    {
        return Err("checkpoint 锚点缺少有效的消息标识".into());
    }
    Ok(cp)
}

/// 判断探测或动态下发的斜杠命令列表中是否包含原生 `compact` 命令（排除纯文本模板 `insert_only`）。
pub fn has_compact_slash_command(commands: &[SlashCommandDescriptor]) -> bool {
    commands.iter().any(|c| {
        !c.insert_only
            && c.name
                .trim()
                .trim_start_matches('/')
                .eq_ignore_ascii_case("compact")
    })
}

/// 构造原生 `/compact [instructions]` 命令文本，并在不支持自定义指令时直接拒绝。
pub(crate) fn build_compact_slash_prompt(
    instructions: Option<&str>,
    supports_instructions: bool,
    runtime_name: &str,
) -> std::result::Result<String, String> {
    let cleaned = instructions.map(str::trim).filter(|s| !s.is_empty());
    match cleaned {
        Some(_) if !supports_instructions => {
            Err(format!("{runtime_name} 原生会话压缩不支持附加自定义指令"))
        }
        Some(inst) => Ok(format!("/compact {inst}")),
        None => Ok("/compact".to_string()),
    }
}

fn lookup_u64_in_sources(sources: &[Option<&Value>], keys: &[&str]) -> Option<u64> {
    for src in sources.iter().flatten() {
        for key in keys {
            if let Some(v) = src.get(*key).and_then(Value::as_u64) {
                return Some(v);
            }
        }
    }
    None
}

fn lookup_val_in_sources<'a>(sources: &[Option<&'a Value>], keys: &[&str]) -> Option<&'a Value> {
    for src in sources.iter().flatten() {
        for key in keys {
            if let Some(v) = src.get(*key).filter(|val| !val.is_null()) {
                return Some(v);
            }
        }
    }
    None
}

/// 从 `session/new`、`session/set_model` 或 `x.ai/models/update` 载荷中提取当前模型的上下文窗口大小。
pub fn extract_model_context_window_update(
    payload: &Value,
    current_model: Option<&str>,
) -> Option<u64> {
    let direct_keys = [
        "contextWindow",
        "totalContextTokens",
        "context_window",
        "total_context_tokens",
        "maxContextTokens",
    ];
    let direct = lookup_u64_in_sources(
        &[
            Some(payload),
            payload.get("model"),
            payload.get("currentModel"),
            payload.get("_meta"),
        ],
        &direct_keys,
    )
    .filter(|&v| v > 0);
    if direct.is_some() {
        return direct;
    }

    let wanted_model = current_model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            payload
                .pointer("/models/currentModelId")
                .or_else(|| payload.get("currentModelId"))
                .or_else(|| payload.get("modelId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        });

    let arrays = [
        payload.pointer("/models/availableModels").and_then(Value::as_array),
        payload.get("availableModels").and_then(Value::as_array),
        payload.get("models").and_then(Value::as_array),
    ];
    let mut fallback_first: Option<u64> = None;
    for arr in arrays.into_iter().flatten() {
        for item in arr {
            let win = lookup_u64_in_sources(&[Some(item)], &direct_keys)
                .filter(|&v| v > 0)
                .or_else(|| {
                    let w = u64::from(extract_context_window(item));
                    (w > 0).then_some(w)
                });
            let Some(win) = win else {
                continue;
            };
            let item_id = item
                .get("modelId")
                .or_else(|| item.get("id"))
                .or_else(|| item.get("value"))
                .and_then(Value::as_str)
                .map(str::trim);
            if let Some(target) = wanted_model {
                if item_id == Some(target) {
                    return Some(win);
                }
            }
            if fallback_first.is_none()
                || item
                    .get("isDefault")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                fallback_first = Some(win);
            }
        }
    }
    fallback_first
}

/// 解析标准 ACP `usage_update`（含 `used`/`size`/`cost`、`_meta['codebuddy.ai/usageByCategory']`、
/// `_meta.totalTokens`）以及 `x.ai/models/update` 的上下文占用快照。
pub fn extract_acp_usage_update(
    update: &Value,
    meta: Option<&Value>,
    fallback_window: Option<u64>,
) -> Option<ContextUsageSnapshot> {
    let update_meta = update.get("_meta");
    let meta_only_sources = [update_meta, meta];
    let all_sources = [Some(update), update_meta, meta];
    let meta_sources = [update_meta, meta, Some(update)];

    let session_update = update.get("sessionUpdate").and_then(Value::as_str);
    let is_usage_update = session_update == Some("usage_update");
    let is_models_update = session_update == Some("x.ai/models/update");

    // 仅标准 `usage_update` 允许扫描 `update` 顶层泛型短键 `used`/`size`；
    // 非 `usage_update` 通知严禁扫描 `update` 顶层泛型短键，防止文件字节数等无关字段污染 `cached_context_window`。
    let used_opt = if is_usage_update {
        lookup_u64_in_sources(
            &all_sources,
            &[
                "used",
                "usedTokens",
                "used_tokens",
                "totalTokens",
                "total_tokens",
            ],
        )
    } else {
        lookup_u64_in_sources(
            &meta_only_sources,
            &[
                "used",
                "usedTokens",
                "used_tokens",
                "totalTokens",
                "total_tokens",
            ],
        )
        .or_else(|| {
            lookup_u64_in_sources(
                &[Some(update)],
                &["usedTokens", "used_tokens", "totalTokens", "total_tokens"],
            )
        })
    };

    let window_from_payload = if is_usage_update {
        lookup_u64_in_sources(
            &all_sources,
            &[
                "size",
                "contextWindow",
                "context_window",
                "totalContextTokens",
                "total_context_tokens",
            ],
        )
        .filter(|&w| w > 0)
        .or_else(|| extract_model_context_window_update(update, None))
    } else {
        lookup_u64_in_sources(
            &meta_only_sources,
            &[
                "size",
                "contextWindow",
                "context_window",
                "totalContextTokens",
                "total_context_tokens",
            ],
        )
        .filter(|&w| w > 0)
        .or_else(|| {
            if is_models_update || session_update.is_none() {
                extract_model_context_window_update(update, None)
            } else {
                lookup_u64_in_sources(
                    &[Some(update)],
                    &[
                        "contextWindow",
                        "context_window",
                        "totalContextTokens",
                        "total_context_tokens",
                    ],
                )
                .filter(|&w| w > 0)
            }
        })
    };

    let category_meta = if is_usage_update {
        lookup_val_in_sources(&meta_sources, &["codebuddy.ai/usageByCategory"])
    } else {
        lookup_val_in_sources(&meta_only_sources, &["codebuddy.ai/usageByCategory"])
    };
    let raw_breakdown = if is_usage_update {
        lookup_val_in_sources(&all_sources, &["breakdown"])
    } else {
        lookup_val_in_sources(&meta_only_sources, &["breakdown"])
    };
    let cost_val = if is_usage_update {
        lookup_val_in_sources(&all_sources, &["cost"])
    } else {
        lookup_val_in_sources(&meta_only_sources, &["cost"])
    };

    // 避免普通文本/工具通知在不含任何用量信号时误发射 0 占用快照
    if !is_usage_update && used_opt.is_none() && category_meta.is_none() {
        return None;
    }
    if is_usage_update
        && used_opt.is_none()
        && window_from_payload.is_none()
        && category_meta.is_none()
    {
        return None;
    }

    let context_window = window_from_payload.or_else(|| fallback_window.filter(|&w| w > 0))?;
    let used_tokens = used_opt.unwrap_or(0);

    let extra_sources: &[Option<&Value>] = if is_usage_update {
        &all_sources
    } else {
        &meta_only_sources
    };
    let auto_compact_window = lookup_u64_in_sources(
        extra_sources,
        &["autoCompactWindow", "auto_compact_window"],
    );
    let cache_read_tokens = lookup_u64_in_sources(
        extra_sources,
        &["cacheReadTokens", "cache_read_tokens"],
    )
    .unwrap_or(0);
    let cache_write_tokens = lookup_u64_in_sources(
        extra_sources,
        &["cacheWriteTokens", "cache_write_tokens"],
    )
    .unwrap_or(0);

    let breakdown_json = build_breakdown_json(category_meta, raw_breakdown, cost_val);

    Some(ContextUsageSnapshot {
        used_tokens,
        context_window,
        auto_compact_window,
        cache_read_tokens,
        cache_write_tokens,
        breakdown_json,
    })
}

fn build_breakdown_json(
    category_meta: Option<&Value>,
    raw_breakdown: Option<&Value>,
    cost_val: Option<&Value>,
) -> Option<String> {
    if let Some(cat) = category_meta {
        if let Some(cost) = cost_val {
            if let Some(obj) = cat.as_object() {
                let mut merged = obj.clone();
                merged.entry("cost".to_string()).or_insert_with(|| cost.clone());
                return Some(Value::Object(merged).to_string());
            }
            return Some(json!({ "categories": cat, "cost": cost }).to_string());
        }
        return Some(cat.to_string());
    }
    if let Some(bd) = raw_breakdown {
        if let Some(cost) = cost_val {
            if let Some(obj) = bd.as_object() {
                let mut merged = obj.clone();
                merged.entry("cost".to_string()).or_insert_with(|| cost.clone());
                return Some(Value::Object(merged).to_string());
            }
        }
        return Some(bd.to_string());
    }
    cost_val.map(|c| json!({ "cost": c }).to_string())
}

/// 兼容解析历史 ACP `"usage"` 通知，返回标准 `TokenUsage` 与可选 `ContextUsageSnapshot`。
pub(crate) fn extract_legacy_usage_update(
    update: &Value,
) -> (TokenUsage, Option<ContextUsageSnapshot>) {
    let input_tokens = update
        .get("inputTokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = update
        .get("outputTokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = update
        .get("cacheReadTokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let usage = TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
    };
    let ctx = update
        .get("contextWindow")
        .or_else(|| update.get("totalContextTokens"))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)
        .map(|ctx_win| {
            let used = update
                .get("usedTokens")
                .and_then(Value::as_u64)
                .unwrap_or(input_tokens.saturating_add(output_tokens));
            let cache_write_tokens = update
                .get("cacheWriteTokens")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            ContextUsageSnapshot {
                used_tokens: used,
                context_window: ctx_win,
                auto_compact_window: update.get("autoCompactWindow").and_then(Value::as_u64),
                cache_read_tokens,
                cache_write_tokens,
                breakdown_json: None,
            }
        });
    (usage, ctx)
}

/// 兼容解析历史 ACP `"context_usage"` 通知。
pub(crate) fn extract_legacy_context_usage(update: &Value) -> Option<ContextUsageSnapshot> {
    let context_window = update
        .get("contextWindow")
        .or_else(|| update.get("context_window"))
        .and_then(Value::as_u64)
        .filter(|&v| v > 0)?;
    let used_tokens = update
        .get("usedTokens")
        .or_else(|| update.get("used_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    Some(ContextUsageSnapshot {
        used_tokens,
        context_window,
        auto_compact_window: update
            .get("autoCompactWindow")
            .or_else(|| update.get("auto_compact_window"))
            .and_then(Value::as_u64),
        cache_read_tokens: update
            .get("cacheReadTokens")
            .or_else(|| update.get("cache_read_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        cache_write_tokens: update
            .get("cacheWriteTokens")
            .or_else(|| update.get("cache_write_tokens"))
            .and_then(Value::as_u64)
            .unwrap_or(0),
        breakdown_json: update.get("breakdown").map(|v| v.to_string()),
    })
}

/// 由旧/新文本内容生成标准 unified diff 与精确增删行统计。
fn build_file_diff_from_texts(
    path: &str,
    old_text: Option<&str>,
    new_text: Option<&str>,
) -> FileDiffEntry {
    let status = match (old_text, new_text) {
        (None, _) => "added",
        (Some(_), None) => "deleted",
        (Some(_), Some(_)) => "modified",
    };
    let old_s = old_text.unwrap_or("");
    let new_s = new_text.unwrap_or("");
    let diff = TextDiff::from_lines(old_s, new_s);

    let (from_hdr, to_hdr) = match status {
        "added" => ("/dev/null".to_string(), format!("b/{path}")),
        "deleted" => (format!("a/{path}"), "/dev/null".to_string()),
        _ => (format!("a/{path}"), format!("b/{path}")),
    };
    let mut unified_diff = format!("diff --git a/{path} b/{path}\n");
    if status == "added" {
        unified_diff.push_str("new file mode 100644\n");
    } else if status == "deleted" {
        unified_diff.push_str("deleted file mode 100644\n");
    }
    let hunk_body = diff
        .unified_diff()
        .context_radius(3)
        .header(&from_hdr, &to_hdr)
        .to_string();
    unified_diff.push_str(&hunk_body);

    let mut additions = 0u32;
    let mut deletions = 0u32;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => additions = additions.saturating_add(1),
            ChangeTag::Delete => deletions = deletions.saturating_add(1),
            ChangeTag::Equal => {}
        }
    }

    FileDiffEntry {
        path: path.to_string(),
        old_path: None,
        status: status.to_string(),
        unified_diff,
        additions,
        deletions,
    }
}

fn extract_single_grok_diff_item(item: &Value) -> Vec<FileDiffEntry> {
    let Some(obj) = item.as_object() else {
        return Vec::new();
    };
    if let Some(raw_diff) = obj
        .get("unifiedDiff")
        .or_else(|| obj.get("unified_diff"))
        .or_else(|| obj.get("diff"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let parsed = parse_unified_diff(raw_diff);
        if !parsed.is_empty() {
            return parsed;
        }
    }

    let is_diff_type = obj.get("type").and_then(Value::as_str) == Some("diff");
    let has_text_pair = obj.contains_key("oldText")
        || obj.contains_key("newText")
        || obj.contains_key("old_text")
        || obj.contains_key("new_text");
    if !is_diff_type && !has_text_pair {
        return Vec::new();
    }

    let Some(path) = obj
        .get("path")
        .or_else(|| obj.get("filePath"))
        .or_else(|| obj.get("file_path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };

    let old_text = obj
        .get("oldText")
        .or_else(|| obj.get("old_text"))
        .and_then(Value::as_str);
    let new_text = obj
        .get("newText")
        .or_else(|| obj.get("new_text"))
        .and_then(Value::as_str);

    if old_text.is_none() && new_text.is_none() {
        return Vec::new();
    }

    vec![build_file_diff_from_texts(path, old_text, new_text)]
}

/// 从 Grok ACP 工具事件载荷提取原生文件变更（支持 `content[]` 中 `type: "diff"`、`diffs[]` 及单对象；
/// `oldText: null` 自动映射为 `"added"` 并生成标准 unified diff 与增删行统计）。
pub fn extract_grok_tool_diff(payload: &Value) -> Vec<FileDiffEntry> {
    let mut out = Vec::new();
    if let Some(items) = payload.get("content").and_then(Value::as_array) {
        for item in items {
            out.extend(extract_single_grok_diff_item(item));
        }
    }
    for array_ptr in ["/diffs", "/rawOutput/diffs", "/rawOutput/content"] {
        if let Some(items) = payload.pointer(array_ptr).and_then(Value::as_array) {
            for item in items {
                out.extend(extract_single_grok_diff_item(item));
            }
        }
    }
    if out.is_empty() {
        out.extend(extract_single_grok_diff_item(payload));
    }
    out
}

/// 轮次与会话级原生 Diff 聚合缓存器：按 `path` 去重更新并缓存最新快照供 `get_session_diff()` 查询。
#[derive(Default)]
pub(crate) struct TurnDiffAccumulator {
    turn_files: Vec<FileDiffEntry>,
    latest: Option<TurnDiffEvent>,
}

impl TurnDiffAccumulator {
    pub(crate) fn reset_turn(&mut self) {
        self.turn_files.clear();
    }

    pub(crate) fn merge_entries(
        &mut self,
        turn_id: &str,
        entries: Vec<FileDiffEntry>,
    ) -> Option<TurnDiffEvent> {
        if entries.is_empty() {
            return None;
        }
        let mut changed = false;
        for entry in entries {
            if let Some(existing) = self.turn_files.iter_mut().find(|f| f.path == entry.path) {
                if existing.status != entry.status
                    || existing.unified_diff != entry.unified_diff
                    || existing.additions != entry.additions
                    || existing.deletions != entry.deletions
                {
                    *existing = entry;
                    changed = true;
                }
            } else {
                self.turn_files.push(entry);
                changed = true;
            }
        }
        if !changed {
            return None;
        }

        let combined = self
            .turn_files
            .iter()
            .map(|f| f.unified_diff.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let ev = TurnDiffEvent {
            turn_id: turn_id.to_string(),
            unified_diff: (!combined.is_empty()).then_some(combined),
            files: self.turn_files.clone(),
            is_cumulative: false,
        };
        self.latest = Some(ev.clone());
        Some(ev)
    }

    pub(crate) fn latest_snapshot(&self) -> Option<TurnDiffEvent> {
        self.latest.clone()
    }

    pub(crate) fn clear_all(&mut self) {
        self.turn_files.clear();
        self.latest = None;
    }
}

impl ActiveTurnState {
    /// 归并并发 `prompt_steers` 中先到达的 prompt 终态，杜绝先到错误或中断被后到成功应答吞没。
    pub(crate) fn merge_outcome(&mut self, outcome: TurnOutcome) {
        match outcome {
            TurnOutcome::Completed { interrupted } => {
                if interrupted {
                    self.any_interrupted = true;
                }
            }
            TurnOutcome::Failed { error, interrupted } => {
                if interrupted {
                    self.any_interrupted = true;
                } else if self.pending_error.is_none() {
                    self.pending_error = Some(error);
                }
            }
        }
    }

    /// 按已归并状态计算轮次最终终态。
    pub(crate) fn aggregated_outcome(&self) -> TurnOutcome {
        let user_interrupted = self.interrupted || self.force_killed;
        if let Some(err) = self.pending_error.clone() {
            if user_interrupted {
                TurnOutcome::Completed { interrupted: true }
            } else {
                TurnOutcome::Failed {
                    error: err,
                    interrupted: false,
                }
            }
        } else {
            TurnOutcome::Completed {
                interrupted: user_interrupted || self.any_interrupted,
            }
        }
    }
}

/// 将 3.2.0 原生控制流（并发 `prompt_steers`、`/compact` 状态机、`fork`、`rewind`、
/// `get_session_diff` 与上下文占用记录）集中挂在 `AcpWarmCore` 上，保持 `acp_v3.rs` 精简可控。
impl AcpWarmCore {
    pub(crate) fn update_compact_availability_from_commands(
        &self,
        cmds: &[SlashCommandDescriptor],
    ) {
        match self.dialect.effective_compact_policy() {
            AcpCompactPolicy::Disabled | AcpCompactPolicy::Always => {}
            AcpCompactPolicy::DefaultEnabledUnlessOmitted { .. } => {
                if !cmds.is_empty() {
                    self.dynamic_compact_enabled
                        .store(has_compact_slash_command(cmds), Ordering::SeqCst);
                }
            }
            AcpCompactPolicy::DynamicCommandOnly { .. } => {
                self.dynamic_compact_enabled
                    .store(has_compact_slash_command(cmds), Ordering::SeqCst);
            }
        }
    }

    pub(crate) fn is_compact_allowed(&self) -> bool {
        match self.dialect.effective_compact_policy() {
            AcpCompactPolicy::Disabled => false,
            AcpCompactPolicy::Always => true,
            AcpCompactPolicy::DefaultEnabledUnlessOmitted { .. }
            | AcpCompactPolicy::DynamicCommandOnly { .. } => {
                self.dynamic_compact_enabled.load(Ordering::SeqCst)
            }
        }
    }

    pub(crate) fn should_ignore_usage_now(&self) -> bool {
        self.dialect.ignore_usage_during_compaction
            && self.compacting_rpc_id.load(Ordering::SeqCst) != 0
    }

    pub(crate) fn fallback_context_window(&self) -> Option<u64> {
        let cached = self.cached_context_window.load(Ordering::SeqCst);
        if cached > 0 {
            Some(cached)
        } else {
            self.dialect.model_context_window_hint.filter(|&w| w > 0)
        }
    }

    pub(crate) fn update_context_window_from_payload(
        &self,
        payload: &Value,
        current_model: Option<&str>,
    ) {
        if let Some(win) = extract_model_context_window_update(payload, current_model) {
            self.cached_context_window.store(win, Ordering::SeqCst);
        }
    }

    pub(crate) fn record_context_usage(&self, snap: ContextUsageSnapshot) {
        if snap.context_window > 0 {
            self.cached_context_window
                .store(snap.context_window, Ordering::SeqCst);
        }
        if self.should_ignore_usage_now() {
            return;
        }
        self.last_used_tokens
            .store(snap.used_tokens, Ordering::SeqCst);
        self.hub.emit(AgentEvent::ContextUsage(snap));
    }

    /// 归并在途 `session/prompt` 终态并递减计数（支撑 Agy 并发 `prompt_steers`），
    /// 仅在最后一个在途请求结束时以聚合终态收口轮次，绝不吞噬先到的错误或中断。
    pub(crate) async fn complete_prompt_in_turn(&self, turn_id: &str, outcome: TurnOutcome) {
        let final_outcome = {
            let mut guard = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            match &mut *guard {
                SessionActivity::Turn(cur) if cur.turn_id == turn_id => {
                    cur.merge_outcome(outcome);
                    cur.in_flight_prompts = cur.in_flight_prompts.saturating_sub(1);
                    if cur.in_flight_prompts == 0 {
                        Some(cur.aggregated_outcome())
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(agg) = final_outcome {
            self.finish_active_turn(Some(turn_id), agg).await;
        }
    }

    /// 回退未成功发出的并发 steer prompt 计数；若主 prompt 已先结束导致计数归零，
    /// 立即按主 prompt 留存的聚合终态收口轮次，避免 `activity`/`busy` 永久卡死。
    async fn rollback_steer_prompt(&self, turn_id: &str) {
        let final_outcome = {
            let mut guard = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            match &mut *guard {
                SessionActivity::Turn(cur) if cur.turn_id == turn_id => {
                    cur.in_flight_prompts = cur.in_flight_prompts.saturating_sub(1);
                    if cur.in_flight_prompts == 0 {
                        Some(cur.aggregated_outcome())
                    } else {
                        None
                    }
                }
                _ => None,
            }
        };
        if let Some(agg) = final_outcome {
            self.finish_active_turn(Some(turn_id), agg).await;
        }
    }

    /// Agy `prompt_steers` 路线：向活动会话发送并发 `session/prompt` 而不走 `_session/steering`。
    pub(crate) async fn steer_via_prompt(
        self: &Arc<Self>,
        sid: String,
        turn_id: String,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> WitResult<(), String> {
        if !self.alive.load(Ordering::SeqCst) || self.closing.load(Ordering::SeqCst) {
            return WitResult::Err(format!("{} ACP 会话已关闭", self.runtime_name));
        }
        let active_tid = {
            let mut guard = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            let SessionActivity::Turn(cur) = &mut *guard else {
                return WitResult::Err("当前无活跃回合可注入 steering".into());
            };
            if !turn_id.is_empty() && cur.turn_id != turn_id {
                return WitResult::Err("指定 turn_id 与当前活跃回合不匹配".into());
            }
            cur.in_flight_prompts = cur.in_flight_prompts.saturating_add(1);
            cur.turn_id.clone()
        };
        let (rpc_id, rx) = match self.register_rpc_waiter().await {
            Ok(pair) => pair,
            Err(err) => {
                self.rollback_steer_prompt(&active_tid).await;
                return WitResult::Err(err);
            }
        };
        let prompt_blocks = build_prompt_blocks(message, attachments);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "session/prompt",
            "params": { "sessionId": sid, "prompt": prompt_blocks }
        });
        if let Err(err) = write_json_line(&self.stdin, &payload).await {
            self.pending_rpc.lock().await.waiters.remove(&rpc_id);
            self.rollback_steer_prompt(&active_tid).await;
            return WitResult::Err(err);
        }
        let core_watch = Arc::clone(self);
        tokio::spawn(async move {
            let outcome = match rx.await {
                Ok(Ok(val)) => {
                    let stop = val
                        .get("stopReason")
                        .or_else(|| val.get("stop_reason"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let interrupted = matches!(
                        stop.to_ascii_lowercase().as_str(),
                        "cancelled" | "canceled" | "interrupted" | "aborted"
                    );
                    TurnOutcome::Completed { interrupted }
                }
                Ok(Err(err)) => TurnOutcome::Failed {
                    error: err.into_message(),
                    interrupted: false,
                },
                Err(_) => TurnOutcome::Failed {
                    error: "ACP 通道意外关闭".into(),
                    interrupted: false,
                },
            };
            core_watch.complete_prompt_in_turn(&active_tid, outcome).await;
        });
        WitResult::Ok(())
    }

    /// 通过原生 `/compact [instructions]` 在 `session/prompt` 通道触发压缩并发射 `CompactionStatus`。
    pub(crate) async fn compact_native(
        &self,
        instructions: Option<String>,
    ) -> WitResult<(), String> {
        if !self.is_compact_allowed() {
            return WitResult::Err(format!("{} 当前不支持 ACP 原生会话压缩", self.runtime_name));
        }
        let prompt_text = match build_compact_slash_prompt(
            instructions.as_deref(),
            self.dialect.compact_supports_instructions,
            &self.runtime_name,
        ) {
            Ok(p) => p,
            Err(e) => return WitResult::Err(e),
        };
        if !self.alive.load(Ordering::SeqCst) || self.closing.load(Ordering::SeqCst) {
            return WitResult::Err(format!("{} ACP 会话已关闭", self.runtime_name));
        }
        let Some(sid) = self.session_id.lock().await.clone() else {
            return WitResult::Err("ACP 会话尚未绑定 sessionId".into());
        };
        {
            let mut act = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            match &*act {
                SessionActivity::Idle => {
                    *act = SessionActivity::Compacting;
                    self.busy.store(true, Ordering::SeqCst);
                }
                SessionActivity::Turn(_) | SessionActivity::TurnFinishing => {
                    return WitResult::Err("当前有进行中的轮次，无法执行会话压缩".into());
                }
                SessionActivity::Compacting => {
                    return WitResult::Err("当前已有进行中的会话压缩，请等待完成".into());
                }
                SessionActivity::Rewinding => {
                    return WitResult::Err("当前正在执行会话回退，无法执行会话压缩".into());
                }
            }
        }
        struct CompactGuard<'a> {
            core: &'a AcpWarmCore,
            rpc_id: u64,
        }
        impl Drop for CompactGuard<'_> {
            fn drop(&mut self) {
                if self.rpc_id != 0 {
                    let _ = self.core.compacting_rpc_id.compare_exchange(
                        self.rpc_id,
                        0,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    );
                }
                let mut act = self.core.activity.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(*act, SessionActivity::Compacting) {
                    *act = SessionActivity::Idle;
                    self.core.busy.store(false, Ordering::SeqCst);
                }
            }
        }
        let mut guard = CompactGuard {
            core: self,
            rpc_id: 0,
        };
        let (rpc_id, rx) = match self.register_rpc_waiter().await {
            Ok(pair) => pair,
            Err(err) => return WitResult::Err(err),
        };
        let pre_tokens = {
            let v = self.last_used_tokens.load(Ordering::SeqCst);
            (v > 0).then_some(v)
        };
        guard.rpc_id = rpc_id;
        self.compacting_rpc_id.store(rpc_id, Ordering::SeqCst);
        self.hub
            .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                phase: CompactionPhase::Started,
                summary: None,
                error: None,
                pre_tokens,
                post_tokens: None,
            }));

        let payload = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": build_prompt_blocks(prompt_text, Vec::new()),
            }
        });
        let rpc_res = if let Err(err) = write_json_line(&self.stdin, &payload).await {
            self.pending_rpc.lock().await.waiters.remove(&rpc_id);
            Err(RpcError::Transport(err))
        } else {
            match tokio::time::timeout(Duration::from_secs(180), rx).await {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err(RpcError::Transport("ACP 压缩响应通道关闭".into())),
                Err(_) => {
                    self.pending_rpc.lock().await.waiters.remove(&rpc_id);
                    Err(RpcError::Transport("ACP /compact 执行超时".into()))
                }
            }
        };
        drop(guard);

        match rpc_res {
            Ok(val) => {
                let summary = val
                    .get("summary")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let post_tokens = val
                    .get("postTokens")
                    .or_else(|| val.get("post_tokens"))
                    .or_else(|| val.get("used"))
                    .or_else(|| val.get("usedTokens"))
                    .and_then(Value::as_u64);
                self.hub
                    .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                        phase: CompactionPhase::Completed,
                        summary,
                        error: None,
                        pre_tokens,
                        post_tokens,
                    }));
                WitResult::Ok(())
            }
            Err(err) => {
                if let RpcError::Server(ref msg) = err {
                    if is_method_not_found_error(msg) {
                        self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                            "acp_compact_unsupported:{msg}"
                        )));
                    }
                }
                let msg = err.into_message();
                self.hub
                    .emit(AgentEvent::CompactionStatus(CompactionStatusEvent {
                        phase: CompactionPhase::Failed,
                        summary: None,
                        error: Some(msg.clone()),
                        pre_tokens,
                        post_tokens: None,
                    }));
                WitResult::Err(msg)
            }
        }
    }

    /// 原生会话分叉（支持标准 `session/fork` 与 Grok `x.ai/session/fork`，遇到 MethodNotFound 发射降级事件）。
    pub(crate) async fn fork_native(&self, req: ForkRequest) -> WitResult<ForkResult, String> {
        let Some(method) = self.dialect.fork_rpc_method else {
            return WitResult::Err(format!("{} 当前不支持原生会话分叉", self.runtime_name));
        };
        if !self.alive.load(Ordering::SeqCst) || self.closing.load(Ordering::SeqCst) {
            return WitResult::Err(format!("{} ACP 会话已关闭", self.runtime_name));
        }
        let Some(sid) = self.session_id.lock().await.clone() else {
            return WitResult::Err("ACP 会话尚未绑定 sessionId".into());
        };
        let mcp_arr = self.mcp_servers_json.lock().await.clone();
        let params = build_acp_fork_params(
            &sid,
            &self.cwd,
            &mcp_arr,
            req.at_checkpoint.as_ref(),
            self.dialect.rewind_via_agy_fork_meta,
        );
        match self.rpc_call(method, params, Duration::from_secs(30)).await {
            Ok(res) => match extract_fork_session_id(&res) {
                Some(new_sid) => WitResult::Ok(ForkResult {
                    session_id: new_sid,
                    ephemeral: req.ephemeral,
                }),
                None => WitResult::Err(format!("ACP {method} 未返回新 sessionId")),
            },
            Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {
                self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                    "acp_fork_unsupported:{method}:{msg}"
                )));
                WitResult::Err(format!("{} 当前版本不支持 {method}: {msg}", self.runtime_name))
            }
            Err(err) => WitResult::Err(err.into_message()),
        }
    }

    /// 原生历史回退（仅 Agy `rewind_via_agy_fork_meta` 路线；严格拒绝 `revert_files=true`、两阶段暂存动作与忙态回退）。
    pub(crate) async fn rewind_native(
        &self,
        req: RewindRequest,
    ) -> WitResult<RewindResult, String> {
        let cp = match validate_acp_rewind_request(&self.dialect, &self.runtime_name, &req) {
            Ok(cp) => cp,
            Err(err) => return WitResult::Err(err),
        };
        if !self.alive.load(Ordering::SeqCst) || self.closing.load(Ordering::SeqCst) {
            return WitResult::Err(format!("{} ACP 会话已关闭", self.runtime_name));
        }
        let Some(sid) = self.session_id.lock().await.clone() else {
            return WitResult::Err("ACP 会话尚未绑定 sessionId".into());
        };
        {
            let mut act = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            match &*act {
                SessionActivity::Idle => {
                    *act = SessionActivity::Rewinding;
                    self.busy.store(true, Ordering::SeqCst);
                }
                SessionActivity::Turn(_) | SessionActivity::TurnFinishing => {
                    return WitResult::Err(
                        "当前有进行中的轮次，请先中止或等待完成后再执行会话回退".into(),
                    );
                }
                SessionActivity::Compacting => {
                    return WitResult::Err(
                        "当前正在执行会话压缩，请等待压缩完成后再执行会话回退".into(),
                    );
                }
                SessionActivity::Rewinding => {
                    return WitResult::Err("当前已有进行中的会话回退，请等待完成".into());
                }
            }
        }
        struct RewindGuard<'a>(&'a AcpWarmCore);
        impl Drop for RewindGuard<'_> {
            fn drop(&mut self) {
                let mut act = self.0.activity.lock().unwrap_or_else(|e| e.into_inner());
                if matches!(*act, SessionActivity::Rewinding) {
                    *act = SessionActivity::Idle;
                    self.0.busy.store(false, Ordering::SeqCst);
                }
            }
        }
        let _rewind_guard = RewindGuard(self);

        let method = self.dialect.fork_rpc_method.unwrap_or("session/fork");
        let mcp_arr = self.mcp_servers_json.lock().await.clone();
        let params = build_acp_fork_params(&sid, &self.cwd, &mcp_arr, Some(&cp), true);
        match self.rpc_call(method, params, Duration::from_secs(30)).await {
            Ok(res) => match extract_fork_session_id(&res) {
                Some(new_sid) => {
                    *self.session_id.lock().await = Some(new_sid.clone());
                    self.fingerprint_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .truncate_from_checkpoint(&cp);
                    self.diff_accumulator
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .clear_all();
                    self.hub.emit(AgentEvent::SessionBound(new_sid.clone()));
                    WitResult::Ok(RewindResult {
                        new_session_id: Some(new_sid),
                        files_reverted: false,
                        staged: false,
                        reverted_files: Vec::new(),
                        summary: None,
                    })
                }
                None => WitResult::Err(format!("ACP {method} 回退未返回新 sessionId")),
            },
            Err(RpcError::Server(msg)) if is_method_not_found_error(&msg) => {
                self.hub.emit(AgentEvent::CapabilityDegraded(format!(
                    "acp_rewind_unsupported:{method}:{msg}"
                )));
                WitResult::Err(msg)
            }
            Err(err) => WitResult::Err(err.into_message()),
        }
    }

    /// 返回当前会话缓存的原生工具 Diff 快照（未挂载 `extract_tool_diff` 时直接返回 Err）。
    pub(crate) fn get_session_diff_native(&self) -> WitResult<Option<TurnDiffEvent>, String> {
        if self.dialect.extract_tool_diff.is_none() {
            return WitResult::Err(format!(
                "{} 当前不支持原生会话 Diff 查询",
                self.runtime_name
            ));
        }
        let snap = self
            .diff_accumulator
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .latest_snapshot();
        WitResult::Ok(snap)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_fingerprint_is_deterministic_and_distinct() {
        let fp1 = compute_message_fingerprint("refactor store");
        let fp2 = compute_message_fingerprint("refactor store");
        let fp3 = compute_message_fingerprint("refactor engine");
        assert_eq!(fp1, fp2);
        assert_ne!(fp1, fp3);
        assert_eq!(fp1.len(), 32);
    }

    #[test]
    fn build_agy_fork_meta_matches_jetbrains_air_v1_schema() {
        let cp = CheckpointRef {
            checkpoint_id: "turn-2".into(),
            turn_id: "turn-2".into(),
            user_message_id: Some("msg-2".into()),
            fingerprint: Some("abcdef0123456789".into()),
            occurrence: Some(2),
            includes_files: false,
        };
        let meta = build_agy_fork_meta(&cp);
        assert_eq!(meta["jetbrains.air.fork"]["version"], 1);
        assert_eq!(meta["jetbrains.air.fork"]["messageId"], "msg-2");
        assert_eq!(
            meta["jetbrains.air.fork"]["messageFingerprint"],
            "abcdef0123456789"
        );
        assert_eq!(meta["jetbrains.air.fork"]["messageOccurrence"], 2);
    }

    #[test]
    fn extract_acp_usage_update_handles_xai_models_and_category_meta() {
        let update = json!({
            "sessionUpdate": "usage_update",
            "used": 4200,
            "size": 128000,
            "_meta": {
                "codebuddy.ai/usageByCategory": {"system": 1200, "messages": 3000}
            }
        });
        let snap = extract_acp_usage_update(&update, None, None).unwrap();
        assert_eq!(snap.used_tokens, 4200);
        assert_eq!(snap.context_window, 128000);
        assert!(snap.breakdown_json.unwrap().contains("\"system\":1200"));

        let models_update = json!({
            "models": [
                {"modelId": "grok-4.6", "totalContextTokens": 262144}
            ]
        });
        assert_eq!(
            extract_model_context_window_update(&models_update, Some("grok-4.6")),
            Some(262144)
        );
    }

    #[test]
    fn extract_grok_tool_diff_classifies_added_modified_and_deleted() {
        let payload = json!({
            "content": [
                {"type": "diff", "path": "a.rs", "oldText": null, "newText": "fn a() {}\n"},
                {"type": "diff", "path": "b.rs", "oldText": "old\n", "newText": "new1\nnew2\n"},
                {"type": "diff", "path": "c.rs", "oldText": "gone\n", "newText": null}
            ]
        });
        let diffs = extract_grok_tool_diff(&payload);
        assert_eq!(diffs.len(), 3);
        assert_eq!(diffs[0].status, "added");
        assert_eq!((diffs[0].additions, diffs[0].deletions), (1, 0));
        assert_eq!(diffs[1].status, "modified");
        assert_eq!((diffs[1].additions, diffs[1].deletions), (2, 1));
        assert_eq!(diffs[2].status, "deleted");
        assert_eq!((diffs[2].additions, diffs[2].deletions), (0, 1));
    }

    #[test]
    fn non_usage_update_never_scans_top_level_size_or_used() {
        let tool_with_meta = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-1",
            "size": 4096,
            "used": 128,
            "cost": 999,
            "_meta": { "totalTokens": 24000 }
        });
        let snap = extract_acp_usage_update(&tool_with_meta, None, Some(131072)).unwrap();
        assert_eq!(snap.used_tokens, 24000);
        assert_eq!(snap.context_window, 131072);
        assert!(
            snap.breakdown_json.is_none(),
            "非 usage_update 不得把顶层无关 cost 字段塞入 breakdown_json"
        );

        let tool_without_meta = json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-2",
            "size": 4096,
            "used": 128
        });
        assert!(
            extract_acp_usage_update(&tool_without_meta, None, Some(131072)).is_none(),
            "不含 _meta 用量信号的非 usage_update 不得误触发 ContextUsage"
        );
    }

    #[test]
    fn fingerprint_tracker_truncates_and_recounts_after_rewind() {
        let mut tracker = MessageFingerprintTracker::default();
        let cp1 = tracker.record("t1", "alpha");
        let cp2 = tracker.record("t2", "alpha");
        let cp3 = tracker.record("t3", "beta");
        assert_eq!(cp1.occurrence, Some(0));
        assert_eq!(cp2.occurrence, Some(1));
        assert_eq!(cp3.occurrence, Some(0));

        tracker.truncate_from_checkpoint(&cp2);
        let cp4 = tracker.record("t4", "alpha");
        let cp5 = tracker.record("t5", "beta");
        assert_eq!(cp4.occurrence, Some(1), "回退裁切 t2 后重发 alpha 序号必须归位为 1");
        assert_eq!(cp5.occurrence, Some(0), "回退裁切 t3 后重发 beta 序号必须归位为 0");
    }

    #[test]
    fn active_turn_state_merges_concurrent_prompt_error_and_interrupt() {
        let mut st_err = ActiveTurnState {
            turn_id: "t1".into(),
            interrupted: false,
            force_killed: false,
            in_flight_prompts: 2,
            pending_error: None,
            any_interrupted: false,
        };
        st_err.merge_outcome(TurnOutcome::Failed {
            error: "boom".into(),
            interrupted: false,
        });
        st_err.merge_outcome(TurnOutcome::Completed { interrupted: false });
        assert!(matches!(
            st_err.aggregated_outcome(),
            TurnOutcome::Failed { ref error, interrupted: false } if error == "boom"
        ));

        let mut st_int = ActiveTurnState {
            turn_id: "t2".into(),
            interrupted: false,
            force_killed: false,
            in_flight_prompts: 2,
            pending_error: None,
            any_interrupted: false,
        };
        st_int.merge_outcome(TurnOutcome::Completed { interrupted: true });
        st_int.merge_outcome(TurnOutcome::Completed { interrupted: false });
        assert!(matches!(
            st_int.aggregated_outcome(),
            TurnOutcome::Completed { interrupted: true }
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn steer_via_prompt_write_and_waiter_failures_recover_active_turn_and_busy() {
        use std::os::unix::fs::PermissionsExt;
        use zf_contracts::zeroflow_runtime::types::{InteractionMode, ToolPolicySpec};
        use crate::acp_v3::{AcpWarmConfig, AcpWarmSession};

        let tmp = tempfile::tempdir().unwrap();
        let fake = tmp.path().join("fake-acp-steer-write-fail");
        std::fs::write(
            &fake,
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"s-wf"}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        let make_warm = || {
            let cfg = AcpWarmConfig {
                binary: fake.clone(),
                args: vec![],
                cwd: tmp.path().to_path_buf(),
                env: vec![],
                runtime_name: "test-steer-fail".into(),
                mcp_servers: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
                model: None,
                reasoning_effort: None,
                permission_mode: None,
                interaction_mode: InteractionMode::Default,
                extra_options: vec![],
                system_prompt: None,
                prepend_system_prompt_on_first_turn: false,
                around_session_open: None,
                launch_only_modes: vec![],
                launched_with_restart_only_mode: None,
                effort_requires_restart_if_unsupported_live: false,
                resource_guard: None,
                dialect: AcpDialectHooks {
                    prompt_steers: true,
                    ..AcpDialectHooks::default()
                },
            };
            AcpWarmSession::open(cfg)
        };

        // 1) write_json_line 失败路径：主 prompt 已留存错误且计数降至 0，steer 写失败后必须立即收口而非卡死
        let warm1 = make_warm().await.unwrap();
        let core1 = Arc::clone(warm1.core_for_test());
        let sess1 = zf_contracts::zeroflow_runtime::adapter::AgentSession::local(warm1);
        let mut rx1 = sess1.events(zpf_sdk::InvokeOpts::default()).await.unwrap();
        {
            *core1.stdin.lock().await = None;
            let mut act = core1.activity.lock().unwrap();
            *act = SessionActivity::Turn(ActiveTurnState {
                turn_id: "t-write-fail".into(),
                interrupted: false,
                force_killed: false,
                in_flight_prompts: 0,
                pending_error: Some("primary failed first".into()),
                any_interrupted: false,
            });
            core1.busy.store(true, Ordering::SeqCst);
        }
        let res1 = core1
            .steer_via_prompt("s-wf".into(), "t-write-fail".into(), "steer".into(), vec![])
            .await;
        assert!(matches!(res1, WitResult::Err(_)), "写管道失败必须返回 Err");
        assert!(!core1.busy.load(Ordering::SeqCst), "写失败后 busy 不得卡死为 true");
        assert!(matches!(*core1.activity.lock().unwrap(), SessionActivity::Idle));
        let mut saw_primary_err = false;
        while let Ok(Some(Ok(ev))) =
            tokio::time::timeout(Duration::from_secs(2), rx1.recv()).await
        {
            if let AgentEvent::TurnFailed(f) = ev {
                if f.turn_id == "t-write-fail" && f.error.as_deref() == Some("primary failed first")
                {
                    saw_primary_err = true;
                    break;
                }
            }
        }
        assert!(saw_primary_err, "写失败归零时必须按主 prompt 留存终态发射 TurnFailed");
        let _ = sess1.close(zpf_sdk::InvokeOpts::default()).await;

        // 2) register_rpc_waiter 失败路径：同样按主 prompt 留存终态收口且不卡死
        let warm2 = make_warm().await.unwrap();
        let core2 = Arc::clone(warm2.core_for_test());
        let sess2 = zf_contracts::zeroflow_runtime::adapter::AgentSession::local(warm2);
        let mut rx2 = sess2.events(zpf_sdk::InvokeOpts::default()).await.unwrap();
        {
            core2
                .pending_rpc
                .lock()
                .await
                .close_and_drain("closed for test".into());
            let mut act = core2.activity.lock().unwrap();
            *act = SessionActivity::Turn(ActiveTurnState {
                turn_id: "t-waiter-fail".into(),
                interrupted: false,
                force_killed: false,
                in_flight_prompts: 0,
                pending_error: None,
                any_interrupted: true,
            });
            core2.busy.store(true, Ordering::SeqCst);
        }
        let res2 = core2
            .steer_via_prompt("s-wf".into(), "t-waiter-fail".into(), "steer".into(), vec![])
            .await;
        assert!(matches!(res2, WitResult::Err(_)), "register_rpc_waiter 失败必须返回 Err");
        assert!(!core2.busy.load(Ordering::SeqCst), "waiter 失败后 busy 不得卡死为 true");
        assert!(matches!(*core2.activity.lock().unwrap(), SessionActivity::Idle));
        let mut saw_primary_int = false;
        while let Ok(Some(Ok(ev))) =
            tokio::time::timeout(Duration::from_secs(2), rx2.recv()).await
        {
            if let AgentEvent::TurnCompleted(c) = ev {
                if c.turn_id == "t-waiter-fail" && c.interrupted {
                    saw_primary_int = true;
                    break;
                }
            }
        }
        assert!(saw_primary_int, "waiter 失败归零时必须按主 prompt 留存终态发射 interrupted=true");
        let _ = sess2.close(zpf_sdk::InvokeOpts::default()).await;
    }
}

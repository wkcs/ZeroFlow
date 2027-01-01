//! 统一运行时会话绑定状态机（`session_binding`）。
//!
//! 负责为总编排、节点与编排助手等会话作用域提供跨运行时切换决策、
//! 原生句柄隔离与失效、切换分隔线去重、老会话句柄懒推导及跨运行时选项清洗。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zf_contracts::zeroflow_runtime::types::RuntimeCapability;
use zf_store::{
    HandoffReason, PendingRuntimeHandoff, RuntimeHandleEntry, SessionRuntimeBindingRecord, Store,
};

/// Delta 增量恢复允许的最大缺席有效轮次数（超过则直接全量重建）。
pub const DELTA_MAX_GAP_TURNS: usize = 12;
/// Delta 增量恢复允许的目标原生会话最大历史上下文占用率百分比（严格小于 70%）。
pub const DELTA_MAX_CONTEXT_USAGE_RATIO_PCT: u64 = 70;
/// Delta 增量恢复允许的目标原生句柄最大存活时长（24 小时）。
pub const DELTA_MAX_HANDLE_AGE_SECS: i64 = 24 * 60 * 60;

/// 单次会话启动时的运行时句柄与上下文决策（四分支混合自适应状态机）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLaunchDecision {
    /// 目标运行时存在且与最新 transcript 同步的原生句柄，可直接续聊（含空切回环 Bounce-Back）。
    NativeResume { vendor_session_id: String },
    /// 尚无历史上下文（冷启动），直接以全新原生会话启动。
    FreshColdStart,
    /// `A→B→C→A` 安全增量回切：复用目标运行时旧原生句柄，仅补齐缺席区间增量上下文与文件变更警报。
    DeltaResumeHandoff {
        vendor_session_id: String,
        from_seq: i64,
        from_runtime: Option<String>,
        from_model: Option<String>,
        intervening_runtimes: Vec<String>,
        reason: HandoffReason,
        should_write_divider: bool,
    },
    /// 需要冷启动全新原生会话并执行全量精选上下文交接。
    CrossRuntimeHandoff {
        from_runtime: Option<String>,
        from_model: Option<String>,
        reason: HandoffReason,
        should_write_divider: bool,
    },
}

/// 用户可控的跨运行时交接策略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffStrategy {
    /// 默认混合自适应：切回原运行时满足门禁走 Delta 增量补课，否则结构化全量交接。
    #[default]
    Auto,
    /// 切换前由轻量无工具模型提炼高密度中文交接简报（失败/超时自动静默降级为 Auto）。
    Briefing,
    /// 全新上下文切换：不携带前序历史、不复用旧原生句柄。
    Fresh,
}

impl HandoffStrategy {
    /// 将可选字符串参数解析为交接策略（未识别值统一回落 `Auto`）。
    pub fn parse_opt(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("briefing") => Self::Briefing,
            Some("fresh") => Self::Fresh,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Briefing => "briefing",
            Self::Fresh => "fresh",
        }
    }
}

/// 供 `resolve_session_launch_v2` 判定 Delta 安全门槛的可选运行时与缺席区间上下文。
#[derive(Debug, Clone, Default)]
pub struct SessionLaunchOptions {
    /// 目标运行时是否支持原生 `resume`（`RuntimeCapability.supports_resume`）。
    pub target_supports_resume: bool,
    /// 目标模型上下文窗口大小（Tokens），用于 70% 占用率门槛校验。
    pub target_context_window: Option<u32>,
    /// 当前目标运行时账号/端点指纹，防换号后串用旧原生会话。
    pub target_account_fingerprint: Option<String>,
    /// 当前作用域对应的 Agent 角色 ID，防角色人格变更后误走 Delta/Native Resume。
    pub target_agent_id: Option<String>,
    /// 缺席区间 `(synced_transcript_id, latest_prior_transcript_id]` 内有效轮次计数。
    pub gap_turn_count: usize,
    /// 缺席区间内真正参与推进的中间运行时有序去重列表（如 `["stub-b", "stub-c"]`）。
    pub intervening_runtimes: Vec<String>,
    /// 可选当前时间覆盖（仅测试用于验证 24h TTL 门槛）。
    pub now_rfc3339: Option<String>,
    /// 用户本次请求选择的交接策略（默认 `Auto`）。
    pub strategy: HandoffStrategy,
}

/// 判断两个可选指纹/标识是否兼容：仅当两者均有非空值时要求严格相等。
fn opt_id_compatible(stored: Option<&str>, current: Option<&str>) -> bool {
    match (clean_opt(stored), clean_opt(current)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

/// 提交本轮运行时会话绑定时附带的扩展元信息。
#[derive(Debug, Clone, Default)]
pub struct CommitSessionMeta {
    pub input_tokens: Option<u64>,
    pub account_fingerprint: Option<String>,
    pub agent_id: Option<String>,
}

/// 历史旧版会话中懒推导出的厂商句柄提示。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyHandleHint {
    pub vendor_session_id: String,
    pub inferred_runtime_id: Option<String>,
    pub inferred_model_id: Option<String>,
}

fn clean_opt(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn empty_binding(flow_id: &str, scope_key: &str, now: &str) -> SessionRuntimeBindingRecord {
    SessionRuntimeBindingRecord {
        flow_id: flow_id.to_string(),
        scope_key: scope_key.to_string(),
        active_runtime_id: None,
        active_model_id: None,
        context_epoch: 0,
        handles: BTreeMap::new(),
        pending_handoff: None,
        updated_at: now.to_string(),
    }
}

/// 兼容旧签名的会话启动决策函数（委托给 `resolve_session_launch_v2`，默认关闭 Delta 复用）。
pub fn resolve_session_launch(
    binding: Option<&SessionRuntimeBindingRecord>,
    legacy_hint: Option<&LegacyHandleHint>,
    target_runtime: &str,
    target_model: Option<&str>,
    latest_prior_transcript_id: i64,
    default_reason: HandoffReason,
) -> SessionLaunchDecision {
    resolve_session_launch_v2(
        binding,
        legacy_hint,
        target_runtime,
        target_model,
        latest_prior_transcript_id,
        default_reason,
        &SessionLaunchOptions::default(),
    )
}

/// 四分支混合自适应会话启动决策函数：
/// 1. `latest_prior_transcript_id <= 0` → `FreshColdStart`
/// 2. 目标句柄存在、水位同步且账号/角色兼容 → `NativeResume`（含无损空切 Bounce-Back）
/// 3. 目标句柄存在但落后于水位，且满足 5 条安全门槛 → `DeltaResumeHandoff`（`A→B→C→A` 增量补课）
/// 4. 其余情况 → `CrossRuntimeHandoff`（全量重建交接）
pub fn resolve_session_launch_v2(
    binding: Option<&SessionRuntimeBindingRecord>,
    legacy_hint: Option<&LegacyHandleHint>,
    target_runtime: &str,
    _target_model: Option<&str>,
    latest_prior_transcript_id: i64,
    default_reason: HandoffReason,
    opts: &SessionLaunchOptions,
) -> SessionLaunchDecision {
    // 1. 尚无任何历史消息时直接冷启动，避免无意义的上下文交接。
    if latest_prior_transcript_id <= 0 {
        return SessionLaunchDecision::FreshColdStart;
    }

    // 1.5 用户显式选择 `Fresh` 且确实发生跨运行时切换时，跳过 Delta / 旧句柄复用，直接进入全新重建分支；
    //     若仍处于同一活跃运行时，则无视残留策略并保持正常续聊，避免连续多轮意外失忆。
    let active_rt = binding.and_then(|b| b.active_runtime_id.as_deref());
    let is_runtime_switch = match active_rt {
        Some(active) => active != target_runtime,
        None => legacy_hint
            .and_then(|h| h.inferred_runtime_id.as_deref())
            .is_some_and(|inferred| inferred != target_runtime),
    };
    if opts.strategy == HandoffStrategy::Fresh && is_runtime_switch {
        let (from_runtime, from_model, reason, should_write_divider) =
            resolve_handoff_meta(binding, target_runtime, default_reason);
        return SessionLaunchDecision::CrossRuntimeHandoff {
            from_runtime,
            from_model,
            reason,
            should_write_divider,
        };
    }

    // 2. 检查目标运行时在当前绑定中的原生句柄（严格校验账号指纹与 Agent 角色兼容性）。
    if let Some(entry) = binding.and_then(|b| b.handles.get(target_runtime)) {
        let sid = entry.vendor_session_id.trim();
        let account_ok = opt_id_compatible(
            entry.account_fingerprint.as_deref(),
            opts.target_account_fingerprint.as_deref(),
        );
        let agent_ok = opt_id_compatible(entry.agent_id.as_deref(), opts.target_agent_id.as_deref());

        if !sid.is_empty() && account_ok && agent_ok {
            if entry.synced_transcript_id >= latest_prior_transcript_id {
                return SessionLaunchDecision::NativeResume {
                    vendor_session_id: sid.to_string(),
                };
            }

            // 3. 安全 Delta 增量回切判定（A→B→C→A）：必须同时满足全部 5 条安全门槛。
            let age_ok = opts
                .now_rfc3339
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&chrono::Utc))
                .or_else(|| Some(chrono::Utc::now()))
                .and_then(|now_dt| {
                    chrono::DateTime::parse_from_rfc3339(&entry.bound_at)
                        .ok()
                        .map(|bound_dt| {
                            let age = now_dt
                                .signed_duration_since(bound_dt.with_timezone(&chrono::Utc))
                                .num_seconds();
                            age <= DELTA_MAX_HANDLE_AGE_SECS
                        })
                })
                .unwrap_or(false);
            let gap_ok = opts.gap_turn_count > 0 && opts.gap_turn_count <= DELTA_MAX_GAP_TURNS;
            let usage_ok = match (entry.last_input_tokens, opts.target_context_window) {
                (Some(tokens), Some(win)) if tokens > 0 && win > 0 => {
                    tokens.saturating_mul(100)
                        < (win as u64).saturating_mul(DELTA_MAX_CONTEXT_USAGE_RATIO_PCT)
                }
                _ => true,
            };

            if entry.synced_transcript_id > 0
                && opts.target_supports_resume
                && age_ok
                && gap_ok
                && usage_ok
            {
                let (from_runtime, from_model, reason, should_write_divider) =
                    resolve_handoff_meta(binding, target_runtime, default_reason);
                return SessionLaunchDecision::DeltaResumeHandoff {
                    vendor_session_id: sid.to_string(),
                    from_seq: entry.synced_transcript_id,
                    from_runtime,
                    from_model,
                    intervening_runtimes: opts.intervening_runtimes.clone(),
                    reason,
                    should_write_divider,
                };
            }
        }
    }

    // 4. 若尚无绑定记录但存在旧版会话句柄提示，按推导出的运行时决定复用或安全迁移。
    if binding.is_none() {
        if let Some(hint) = legacy_hint {
            let sid = hint.vendor_session_id.trim();
            if hint.inferred_runtime_id.as_deref() == Some(target_runtime) && !sid.is_empty() {
                return SessionLaunchDecision::NativeResume {
                    vendor_session_id: sid.to_string(),
                };
            }
            return SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: hint.inferred_runtime_id.clone(),
                from_model: hint.inferred_model_id.clone(),
                reason: HandoffReason::LegacySessionMigrated,
                should_write_divider: hint.inferred_runtime_id.as_deref() != Some(target_runtime),
            };
        }
    }

    // 5. 需要执行跨运行时全量重建交接。
    let (from_runtime, from_model, reason, should_write_divider) =
        resolve_handoff_meta(binding, target_runtime, default_reason);
    SessionLaunchDecision::CrossRuntimeHandoff {
        from_runtime,
        from_model,
        reason,
        should_write_divider,
    }
}

/// 解析跨运行时切换时的来源运行时、模型、原因及防重分割线标识。
fn resolve_handoff_meta(
    binding: Option<&SessionRuntimeBindingRecord>,
    target_runtime: &str,
    default_reason: HandoffReason,
) -> (Option<String>, Option<String>, HandoffReason, bool) {
    let pending = binding.and_then(|b| b.pending_handoff.as_ref());
    // 若 pending_handoff 的目标不是当前要切往的运行时（例如 A→B→C(fail)→A），
    // 说明真正推进过历史的是 binding.active_runtime_id（B），而非未消费的 pending.from_runtime。
    let from_runtime = match pending {
        Some(p) if p.to_runtime == target_runtime => Some(p.from_runtime.clone()),
        Some(p) if p.from_runtime != target_runtime => binding
            .and_then(|b| b.active_runtime_id.clone())
            .or_else(|| Some(p.from_runtime.clone())),
        _ => binding.and_then(|b| b.active_runtime_id.clone()),
    };
    let from_model = match pending {
        Some(p) if p.to_runtime == target_runtime => p.from_model.clone(),
        _ => binding.and_then(|b| b.active_model_id.clone()),
    };
    let reason = match (default_reason, pending) {
        (HandoffReason::ManualSwitch, Some(p)) if p.to_runtime == target_runtime => p.reason,
        _ => default_reason,
    };
    let divider_already_written =
        pending.is_some_and(|p| p.to_runtime == target_runtime && p.divider_written);
    let should_write_divider = !divider_already_written
        && (from_runtime.as_deref() != Some(target_runtime)
            || reason == HandoffReason::NativeResumeFailed);
    (from_runtime, from_model, reason, should_write_divider)
}

/// 兼容旧签名的会话提交函数。
pub fn apply_commit_session_turn(
    existing: Option<SessionRuntimeBindingRecord>,
    flow_id: &str,
    scope_key: &str,
    target_runtime: &str,
    target_model: Option<&str>,
    vendor_session_id: Option<&str>,
    turn_end_transcript_id: i64,
) -> SessionRuntimeBindingRecord {
    apply_commit_session_turn_with_meta(
        existing,
        flow_id,
        scope_key,
        target_runtime,
        target_model,
        vendor_session_id,
        turn_end_transcript_id,
        &CommitSessionMeta::default(),
    )
}

/// 在本轮对话成功结束后，提交新的活跃运行时、原生句柄、同步水位及扩展元信息，并清空待消费交接。
#[allow(clippy::too_many_arguments)]
pub fn apply_commit_session_turn_with_meta(
    existing: Option<SessionRuntimeBindingRecord>,
    flow_id: &str,
    scope_key: &str,
    target_runtime: &str,
    target_model: Option<&str>,
    vendor_session_id: Option<&str>,
    turn_end_transcript_id: i64,
    meta: &CommitSessionMeta,
) -> SessionRuntimeBindingRecord {
    let now = chrono::Utc::now().to_rfc3339();
    let mut record = existing.unwrap_or_else(|| empty_binding(flow_id, scope_key, &now));

    let runtime_changed = record.active_runtime_id.as_deref() != Some(target_runtime);
    if runtime_changed || record.context_epoch == 0 {
        record.context_epoch = record.context_epoch.saturating_add(1);
    }

    let cleaned_model = clean_opt(target_model);
    record.flow_id = flow_id.to_string();
    record.scope_key = scope_key.to_string();
    record.active_runtime_id = Some(target_runtime.to_string());
    record.active_model_id = cleaned_model.clone();
    record.pending_handoff = None;
    record.updated_at = now.clone();

    // 若本轮未返回新的 vendor_session_id，但目标运行时已有非空句柄，则保留原句柄并前推同步水位。
    let prev_entry = record.handles.get(target_runtime).cloned();
    let resolved_sid = clean_opt(vendor_session_id).or_else(|| {
        prev_entry
            .as_ref()
            .map(|h| h.vendor_session_id.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });

    if let Some(sid) = resolved_sid {
        let same_sid = prev_entry
            .as_ref()
            .is_some_and(|h| h.vendor_session_id == sid);
        let last_input_tokens = meta
            .input_tokens
            .filter(|&v| v > 0)
            .or_else(|| if same_sid { prev_entry.as_ref().and_then(|h| h.last_input_tokens) } else { None });
        let account_fingerprint = clean_opt(meta.account_fingerprint.as_deref()).or_else(|| {
            if same_sid {
                prev_entry.as_ref().and_then(|h| h.account_fingerprint.clone())
            } else {
                None
            }
        });
        let agent_id = clean_opt(meta.agent_id.as_deref()).or_else(|| {
            if same_sid {
                prev_entry.as_ref().and_then(|h| h.agent_id.clone())
            } else {
                None
            }
        });

        record.handles.insert(
            target_runtime.to_string(),
            RuntimeHandleEntry {
                vendor_session_id: sid,
                synced_transcript_id: turn_end_transcript_id,
                model_id: cleaned_model,
                bound_at: now,
                last_input_tokens,
                account_fingerprint,
                agent_id,
            },
        );
    }

    record
}

/// 清除指定运行时已失效的原生句柄，返回是否实际移除了条目。
pub fn apply_invalidate_runtime_handle(
    binding: &mut SessionRuntimeBindingRecord,
    runtime_id: &str,
) -> bool {
    let removed = binding.handles.remove(runtime_id).is_some();
    if removed {
        binding.updated_at = chrono::Utc::now().to_rfc3339();
    }
    removed
}

/// 在消息回退（`revert_orchestrator_turn`）后精准修剪 `SessionRuntimeBindingRecord`：
/// - 若回退后当前纪元已无残留对话（`last_active_runtime.is_none()`），清空全部句柄并置空活跃运行时；
/// - 否则仅移除「同步水位落在回退点及之后（`synced_transcript_id >= delete_from_id`）」
///   或「在被删区间内被触碰过（`tainted_runtimes.contains(rt)`）」的受污染句柄，
///   安全保留停留在回退点之前且未被污染的其他运行时原生句柄（避免回退第 2 轮误伤第 1 轮句柄导致切回退化为全量重发）。
pub fn apply_prune_handles_on_revert(
    existing: Option<SessionRuntimeBindingRecord>,
    flow_id: &str,
    scope_key: &str,
    delete_from_id: i64,
    tainted_runtimes: &std::collections::HashSet<String>,
    last_active_runtime: Option<String>,
    last_active_model: Option<String>,
) -> SessionRuntimeBindingRecord {
    let now = chrono::Utc::now().to_rfc3339();
    let mut record = existing.unwrap_or_else(|| {
        let mut r = empty_binding(flow_id, scope_key, &now);
        r.context_epoch = 1;
        r
    });
    record.flow_id = flow_id.to_string();
    record.scope_key = scope_key.to_string();
    record.pending_handoff = None;

    match last_active_runtime {
        None => {
            record.handles.clear();
            record.active_runtime_id = None;
            record.active_model_id = None;
            record.context_epoch = record.context_epoch.saturating_add(1);
        }
        Some(rt) => {
            let prev_active = record.active_runtime_id.clone();
            let mut had_removed = false;
            record.handles.retain(|handle_rt, entry| {
                let keep = entry.synced_transcript_id > 0
                    && entry.synced_transcript_id < delete_from_id
                    && !tainted_runtimes.contains(handle_rt.as_str());
                if !keep {
                    had_removed = true;
                }
                keep
            });
            record.active_runtime_id = Some(rt);
            record.active_model_id = last_active_model;
            if had_removed || prev_active != record.active_runtime_id {
                record.context_epoch = record.context_epoch.saturating_add(1);
            }
        }
    }

    record.updated_at = now;
    record
}

/// 记录本次跨运行时交接分隔线已写入，防止同目标失败重试时重复写入分隔线。
#[allow(clippy::too_many_arguments)]
pub fn apply_mark_divider_written(
    existing: Option<SessionRuntimeBindingRecord>,
    flow_id: &str,
    scope_key: &str,
    from_runtime: &str,
    from_model: Option<&str>,
    to_runtime: &str,
    to_model: Option<&str>,
    reason: HandoffReason,
) -> SessionRuntimeBindingRecord {
    let now = chrono::Utc::now().to_rfc3339();
    let mut record = existing.unwrap_or_else(|| empty_binding(flow_id, scope_key, &now));
    record.flow_id = flow_id.to_string();
    record.scope_key = scope_key.to_string();
    record.pending_handoff = Some(PendingRuntimeHandoff {
        from_runtime: from_runtime.to_string(),
        from_model: clean_opt(from_model),
        to_runtime: to_runtime.to_string(),
        to_model: clean_opt(to_model),
        reason,
        switched_at: now.clone(),
        divider_written: true,
    });
    record.updated_at = now;
    record
}

/// 从历史 `agent_sessions` 与 `transcript_items` 懒推导旧版会话句柄对应的运行时与模型。
pub fn infer_legacy_handle_for_scope(
    store: &Store,
    flow_id: &str,
    scope_key: &str,
    channel: &str,
    legacy_session_id: Option<&str>,
) -> Option<LegacyHandleHint> {
    let sid = clean_opt(legacy_session_id)?;

    let mut inferred_runtime_id: Option<String> = None;
    let mut inferred_model_id: Option<String> = None;

    // 1. 优先从最近的 agent_sessions 记录推导运行时与模型。
    if let Ok(Some(sess)) = store.latest_agent_session_for_node(flow_id, scope_key) {
        let rt = sess.runtime_id.trim();
        let vendor_matches = clean_opt(sess.vendor_session_id.as_deref())
            .is_none_or(|v| v == sid);
        if !rt.is_empty() && vendor_matches {
            inferred_runtime_id = Some(rt.to_string());
            inferred_model_id = clean_opt(sess.model_id.as_deref());
        }
    }

    // 2. 回退到 transcript_items 中最新一条带 runtime_id 的 assistant 消息。
    if inferred_runtime_id.is_none() {
        let node_filter = (scope_key != "_orchestrator").then_some(scope_key);
        if let Ok(items) = store.list_transcript_items(flow_id, Some(channel), node_filter) {
            if let Some(item) = items.iter().rev().find(|item| {
                item.role == "assistant" && clean_opt(item.runtime_id.as_deref()).is_some()
            }) {
                inferred_runtime_id = clean_opt(item.runtime_id.as_deref());
                inferred_model_id = clean_opt(item.model_id.as_deref());
            }
        }
    }

    Some(LegacyHandleHint {
        vendor_session_id: sid,
        inferred_runtime_id,
        inferred_model_id,
    })
}

/// 跨运行时切换时清洗模型与推理强度选项，避免把旧运行时模型或不支持的参数透传给目标运行时。
pub fn sanitize_cross_runtime_options(
    switched_runtime: bool,
    explicit_model_override: Option<&str>,
    target_default_model: Option<&str>,
    current_model: Option<String>,
    current_effort: Option<String>,
    target_caps: &RuntimeCapability,
) -> (Option<String>, Option<String>) {
    let model = if let Some(explicit) = clean_opt(explicit_model_override) {
        Some(explicit)
    } else if switched_runtime {
        clean_opt(target_default_model)
    } else {
        clean_opt(current_model.as_deref()).or_else(|| clean_opt(target_default_model))
    };

    let effort = if target_caps.supports_reasoning_effort {
        clean_opt(current_effort.as_deref())
    } else {
        None
    };

    (model, effort)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        HookCapabilities, RuntimeCapability, SkillDeliveryMode, TransportMode,
    };

    fn make_binding(active_rt: &str, handles: Vec<(&str, &str, i64)>) -> SessionRuntimeBindingRecord {
        let mut map = BTreeMap::new();
        for (rt, sid, synced) in handles {
            map.insert(
                rt.to_string(),
                RuntimeHandleEntry {
                    vendor_session_id: sid.to_string(),
                    synced_transcript_id: synced,
                    model_id: None,
                    bound_at: "2026-12-27T00:00:00Z".into(),
                    last_input_tokens: None,
                    account_fingerprint: None,
                    agent_id: None,
                },
            );
        }
        SessionRuntimeBindingRecord {
            flow_id: "f1".into(),
            scope_key: "_orchestrator".into(),
            active_runtime_id: Some(active_rt.into()),
            active_model_id: Some("m-old".into()),
            context_epoch: 1,
            handles: map,
            pending_handoff: None,
            updated_at: "2026-12-27T00:00:00Z".into(),
        }
    }

    #[test]
    fn namespace_isolation_never_reuses_other_runtime_handle() {
        let binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "codex",
            Some("gpt-5.3-codex"),
            30,
            HandoffReason::ManualSwitch,
        );
        assert_eq!(
            dec,
            SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: Some("claude-code".into()),
                from_model: Some("m-old".into()),
                reason: HandoffReason::ManualSwitch,
                should_write_divider: true,
            }
        );
    }

    #[test]
    fn bounce_back_before_consumption_reuses_original_native_handle() {
        let mut binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        binding.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: "claude-code".into(),
            from_model: Some("m-old".into()),
            to_runtime: "codex".into(),
            to_model: Some("gpt-5.3-codex".into()),
            reason: HandoffReason::ManualSwitch,
            switched_at: "2026-12-27T00:01:00Z".into(),
            divider_written: false,
        });
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "claude-code",
            Some("m-old"),
            30,
            HandoffReason::ManualSwitch,
        );
        assert_eq!(
            dec,
            SessionLaunchDecision::NativeResume {
                vendor_session_id: "cl-1".into()
            }
        );
    }

    #[test]
    fn switching_back_after_progress_triggers_handoff_no_time_travel() {
        let binding = make_binding(
            "codex",
            vec![("claude-code", "cl-1", 30), ("codex", "cx-2", 42)],
        );
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "claude-code",
            Some("claude-sonnet-4-5"),
            42,
            HandoffReason::ManualSwitch,
        );
        assert!(matches!(
            dec,
            SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: Some(ref fr),
                should_write_divider: true,
                ..
            } if fr == "codex"
        ));
    }

    #[test]
    fn retry_same_target_after_failure_does_not_duplicate_divider() {
        let mut binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        binding.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: "claude-code".into(),
            from_model: Some("m-old".into()),
            to_runtime: "codex".into(),
            to_model: Some("gpt-5.3-codex".into()),
            reason: HandoffReason::ManualSwitch,
            switched_at: "2026-12-27T00:01:00Z".into(),
            divider_written: true,
        });
        let dec = resolve_session_launch(
            Some(&binding),
            None,
            "codex",
            Some("gpt-5.3-codex"),
            30,
            HandoffReason::ManualSwitch,
        );
        assert_eq!(
            dec,
            SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: Some("claude-code".into()),
                from_model: Some("m-old".into()),
                reason: HandoffReason::ManualSwitch,
                should_write_divider: false,
            }
        );
    }

    #[test]
    fn legacy_hint_reuses_same_runtime_and_handoffs_different_or_unknown_runtime() {
        let same = LegacyHandleHint {
            vendor_session_id: "old-cl".into(),
            inferred_runtime_id: Some("claude-code".into()),
            inferred_model_id: None,
        };
        assert_eq!(
            resolve_session_launch(
                None,
                Some(&same),
                "claude-code",
                None,
                10,
                HandoffReason::ManualSwitch
            ),
            SessionLaunchDecision::NativeResume {
                vendor_session_id: "old-cl".into()
            }
        );
        assert!(matches!(
            resolve_session_launch(
                None,
                Some(&same),
                "codex",
                None,
                10,
                HandoffReason::ManualSwitch
            ),
            SessionLaunchDecision::CrossRuntimeHandoff {
                reason: HandoffReason::LegacySessionMigrated,
                ..
            }
        ));
        let unknown = LegacyHandleHint {
            vendor_session_id: "mystery-id".into(),
            inferred_runtime_id: None,
            inferred_model_id: None,
        };
        assert!(matches!(
            resolve_session_launch(
                None,
                Some(&unknown),
                "codex",
                None,
                10,
                HandoffReason::ManualSwitch
            ),
            SessionLaunchDecision::CrossRuntimeHandoff {
                reason: HandoffReason::LegacySessionMigrated,
                ..
            }
        ));
    }

    #[test]
    fn commit_session_turn_updates_handle_and_clears_pending_handoff() {
        let mut binding = make_binding("claude-code", vec![("claude-code", "cl-1", 30)]);
        binding.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: "claude-code".into(),
            from_model: Some("m-old".into()),
            to_runtime: "codex".into(),
            to_model: Some("gpt-5.3-codex".into()),
            reason: HandoffReason::ManualSwitch,
            switched_at: "2026-12-27T00:01:00Z".into(),
            divider_written: true,
        });
        let committed = apply_commit_session_turn(
            Some(binding),
            "f1",
            "_orchestrator",
            "codex",
            Some("gpt-5.3-codex"),
            Some("cx-new"),
            45,
        );
        assert_eq!(committed.active_runtime_id.as_deref(), Some("codex"));
        assert!(committed.pending_handoff.is_none());
        assert_eq!(committed.handles["codex"].vendor_session_id, "cx-new");
        assert_eq!(committed.handles["codex"].synced_transcript_id, 45);
        assert_eq!(committed.handles["claude-code"].synced_transcript_id, 30);
    }

    #[test]
    fn sanitize_options_clears_stale_model_and_unsupported_effort() {
        let caps_no_effort = RuntimeCapability {
            transport: TransportMode::Acp,
            supports_resume: true,
            supports_fork: false,
            supports_followup: true,
            steering: zf_contracts::zeroflow_runtime::types::SteeringMode::None,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: false,
            supports_compact: false,
            supports_compact_instructions: false,
            supports_context_usage: false,
            supports_orthogonal_plan: false,
            supports_native_subagents: false,
            supports_stop_subagent: false,
            supports_live_option_update: false,
            supports_live_permission_callback: false,
            supports_user_input_callback: false,
            skill_delivery: SkillDeliveryMode::PromptIndexOnly,
            instructions_each_start: false,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: false,
            },
        };
        let (model, effort) = sanitize_cross_runtime_options(
            true,
            None,
            Some("opencode-default"),
            Some("claude-sonnet-4-5".into()),
            Some("high".into()),
            &caps_no_effort,
        );
        assert_eq!(model.as_deref(), Some("opencode-default"));
        assert_eq!(effort, None);
    }

    #[test]
    fn a_b_c_a_within_safety_gates_uses_delta_resume_handoff() {
        let mut binding = make_binding(
            "rt-c",
            vec![("rt-a", "sa-1", 5), ("rt-b", "sb-1", 8), ("rt-c", "sc-1", 11)],
        );
        binding.handles.get_mut("rt-a").unwrap().last_input_tokens = Some(28_000);
        binding.handles.get_mut("rt-a").unwrap().account_fingerprint = Some("acc-a".into());
        binding.handles.get_mut("rt-a").unwrap().agent_id = Some("worker".into());
        let opts = SessionLaunchOptions {
            target_supports_resume: true,
            target_context_window: Some(200_000),
            target_account_fingerprint: Some("acc-a".into()),
            target_agent_id: Some("worker".into()),
            gap_turn_count: 6,
            intervening_runtimes: vec!["rt-b".into(), "rt-c".into()],
            now_rfc3339: Some("2026-12-27T01:00:00Z".into()),
            strategy: HandoffStrategy::Auto,
        };
        let dec = resolve_session_launch_v2(
            Some(&binding),
            None,
            "rt-a",
            Some("m-a"),
            11,
            HandoffReason::ManualSwitch,
            &opts,
        );
        assert_eq!(
            dec,
            SessionLaunchDecision::DeltaResumeHandoff {
                vendor_session_id: "sa-1".into(),
                from_seq: 5,
                from_runtime: Some("rt-c".into()),
                from_model: Some("m-old".into()),
                intervening_runtimes: vec!["rt-b".into(), "rt-c".into()],
                reason: HandoffReason::ManualSwitch,
                should_write_divider: true,
            }
        );
    }

    #[test]
    fn delta_gates_reject_full_window_large_gap_expired_handle_account_or_agent_change() {
        let mut binding = make_binding("rt-c", vec![("rt-a", "sa-1", 5), ("rt-c", "sc-1", 11)]);
        binding.handles.get_mut("rt-a").unwrap().last_input_tokens = Some(140_000);
        binding.handles.get_mut("rt-a").unwrap().account_fingerprint = Some("acc-1".into());
        binding.handles.get_mut("rt-a").unwrap().agent_id = Some("coder".into());

        // 1. 占用率 >= 70%（140k / 200k = 70%）必须拦截回落全量交接
        let base_opts = SessionLaunchOptions {
            target_supports_resume: true,
            target_context_window: Some(200_000),
            target_account_fingerprint: Some("acc-1".into()),
            target_agent_id: Some("coder".into()),
            gap_turn_count: 4,
            intervening_runtimes: vec!["rt-c".into()],
            now_rfc3339: Some("2026-12-27T01:00:00Z".into()),
            strategy: HandoffStrategy::Auto,
        };
        assert!(matches!(
            resolve_session_launch_v2(Some(&binding), None, "rt-a", None, 11, HandoffReason::ManualSwitch, &base_opts),
            SessionLaunchDecision::CrossRuntimeHandoff { .. }
        ));

        // 2. 降到 60k 但缺席轮次 > 12 必须拦截
        binding.handles.get_mut("rt-a").unwrap().last_input_tokens = Some(60_000);
        let mut gap_opts = base_opts.clone();
        gap_opts.gap_turn_count = 13;
        assert!(matches!(
            resolve_session_launch_v2(Some(&binding), None, "rt-a", None, 11, HandoffReason::ManualSwitch, &gap_opts),
            SessionLaunchDecision::CrossRuntimeHandoff { .. }
        ));

        // 3. 句柄超过 24 小时必须拦截
        let mut ttl_opts = base_opts.clone();
        ttl_opts.now_rfc3339 = Some("2026-12-28T00:00:01Z".into());
        assert!(matches!(
            resolve_session_launch_v2(Some(&binding), None, "rt-a", None, 11, HandoffReason::ManualSwitch, &ttl_opts),
            SessionLaunchDecision::CrossRuntimeHandoff { .. }
        ));

        // 4. 账号指纹变更必须拦截（含 Bounce-Back 同水位场景！）
        let mut acc_opts = base_opts.clone();
        acc_opts.target_account_fingerprint = Some("acc-2".into());
        assert!(matches!(
            resolve_session_launch_v2(Some(&binding), None, "rt-a", None, 5, HandoffReason::ManualSwitch, &acc_opts),
            SessionLaunchDecision::CrossRuntimeHandoff { .. }
        ));

        // 5. Agent 角色 ID 变更必须拦截
        let mut agent_opts = base_opts;
        agent_opts.target_agent_id = Some("reviewer".into());
        assert!(matches!(
            resolve_session_launch_v2(Some(&binding), None, "rt-a", None, 11, HandoffReason::ManualSwitch, &agent_opts),
            SessionLaunchDecision::CrossRuntimeHandoff { .. }
        ));
    }

    #[test]
    fn a_b_c_empty_bounce_back_to_a_reuses_native_handle() {
        let mut binding = make_binding("rt-a", vec![("rt-a", "sa-1", 5)]);
        binding.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: "rt-a".into(),
            from_model: None,
            to_runtime: "rt-c".into(),
            to_model: None,
            reason: HandoffReason::ManualSwitch,
            switched_at: "2026-12-27T00:02:00Z".into(),
            divider_written: false,
        });
        let opts = SessionLaunchOptions {
            target_supports_resume: true,
            now_rfc3339: Some("2026-12-27T00:03:00Z".into()),
            ..Default::default()
        };
        assert_eq!(
            resolve_session_launch_v2(Some(&binding), None, "rt-a", None, 5, HandoffReason::ManualSwitch, &opts),
            SessionLaunchDecision::NativeResume {
                vendor_session_id: "sa-1".into()
            }
        );
    }

    #[test]
    fn fresh_strategy_skips_delta_on_switch_but_keeps_same_runtime_resume() {
        let binding = make_binding("rt-b", vec![("rt-a", "sa-1", 5), ("rt-b", "sb-1", 10)]);
        let opts = SessionLaunchOptions {
            target_supports_resume: true,
            gap_turn_count: 5,
            intervening_runtimes: vec!["rt-b".into()],
            now_rfc3339: Some("2026-12-27T00:05:00Z".into()),
            strategy: HandoffStrategy::Fresh,
            ..Default::default()
        };
        // 跨运行时切回 rt-a：即使满足 Delta 全部门槛，Fresh 仍强制走 CrossRuntimeHandoff（调用方将跳过历史注入）
        assert!(matches!(
            resolve_session_launch_v2(Some(&binding), None, "rt-a", None, 10, HandoffReason::ManualSwitch, &opts),
            SessionLaunchDecision::CrossRuntimeHandoff {
                from_runtime: Some(ref fr),
                should_write_divider: true,
                ..
            } if fr == "rt-b"
        ));
        // 同运行时继续 rt-b：双重防呆，忽视 Fresh 保持 NativeResume
        assert_eq!(
            resolve_session_launch_v2(Some(&binding), None, "rt-b", None, 10, HandoffReason::ManualSwitch, &opts),
            SessionLaunchDecision::NativeResume {
                vendor_session_id: "sb-1".into()
            }
        );
    }

    #[test]
    fn prune_handles_on_revert_preserves_clean_prior_runtime_handle() {
        let binding = make_binding("rt-b", vec![("rt-a", "sa-1", 10), ("rt-b", "sb-1", 20)]);
        let tainted: std::collections::HashSet<String> =
            ["rt-b".to_string()].into_iter().collect();
        let pruned = apply_prune_handles_on_revert(
            Some(binding),
            "flow-1",
            "_orchestrator",
            15,
            &tainted,
            Some("rt-a".into()),
            Some("m-a".into()),
        );
        assert_eq!(pruned.active_runtime_id.as_deref(), Some("rt-a"));
        assert_eq!(pruned.active_model_id.as_deref(), Some("m-a"));
        assert!(pruned.handles.contains_key("rt-a"));
        assert!(!pruned.handles.contains_key("rt-b"));
        assert_eq!(pruned.handles["rt-a"].vendor_session_id, "sa-1");
        assert_eq!(pruned.context_epoch, 2);
    }

    #[test]
    fn prune_handles_on_revert_invalidates_tainted_same_runtime_handle() {
        let binding = make_binding("rt-a", vec![("rt-a", "sa-1", 10)]);
        let tainted: std::collections::HashSet<String> =
            ["rt-a".to_string()].into_iter().collect();
        let pruned = apply_prune_handles_on_revert(
            Some(binding),
            "flow-1",
            "_orchestrator",
            11,
            &tainted,
            Some("rt-a".into()),
            Some("m-a".into()),
        );
        assert_eq!(pruned.active_runtime_id.as_deref(), Some("rt-a"));
        assert!(!pruned.handles.contains_key("rt-a"));
        assert_eq!(pruned.context_epoch, 2);
    }

    #[test]
    fn prune_handles_on_revert_clears_all_when_epoch_emptied() {
        let binding = make_binding("rt-b", vec![("rt-a", "sa-1", 10), ("rt-b", "sb-1", 20)]);
        let tainted: std::collections::HashSet<String> =
            ["rt-a".to_string(), "rt-b".to_string()].into_iter().collect();
        let pruned = apply_prune_handles_on_revert(
            Some(binding),
            "flow-1",
            "_orchestrator",
            1,
            &tainted,
            None,
            None,
        );
        assert!(pruned.handles.is_empty());
        assert_eq!(pruned.active_runtime_id, None);
        assert_eq!(pruned.active_model_id, None);
        assert_eq!(pruned.context_epoch, 2);
    }
}

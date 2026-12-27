//! 统一运行时会话绑定状态机（`session_binding`）。
//!
//! 负责为总编排、节点与编排助手等会话作用域提供跨运行时切换决策、
//! 原生句柄隔离与失效、切换分隔线去重、老会话句柄懒推导及跨运行时选项清洗。

use std::collections::BTreeMap;

use zf_contracts::zeroflow_runtime::types::RuntimeCapability;
use zf_store::{
    HandoffReason, PendingRuntimeHandoff, RuntimeHandleEntry, SessionRuntimeBindingRecord, Store,
};

/// 单次会话启动时的运行时句柄与上下文决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLaunchDecision {
    /// 目标运行时存在且与最新 transcript 同步的原生句柄，可直接续聊。
    NativeResume { vendor_session_id: String },
    /// 尚无历史上下文（冷启动），直接以全新原生会话启动。
    FreshColdStart,
    /// 需要跨运行时（或失效句柄）上下文交接。
    CrossRuntimeHandoff {
        from_runtime: Option<String>,
        from_model: Option<String>,
        reason: HandoffReason,
        should_write_divider: bool,
    },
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

/// 根据当前绑定记录、旧版句柄提示及目标运行时，决定本次会话的启动策略。
pub fn resolve_session_launch(
    binding: Option<&SessionRuntimeBindingRecord>,
    legacy_hint: Option<&LegacyHandleHint>,
    target_runtime: &str,
    _target_model: Option<&str>,
    latest_prior_transcript_id: i64,
    default_reason: HandoffReason,
) -> SessionLaunchDecision {
    // 1. 优先检查目标运行时在当前绑定中是否存在且已同步至最新 transcript 水位的原生句柄。
    if let Some(entry) = binding.and_then(|b| b.handles.get(target_runtime)) {
        let sid = entry.vendor_session_id.trim();
        if !sid.is_empty() && entry.synced_transcript_id >= latest_prior_transcript_id {
            return SessionLaunchDecision::NativeResume {
                vendor_session_id: sid.to_string(),
            };
        }
    }

    // 2. 若尚无绑定记录但存在旧版会话句柄提示，按推导出的运行时决定复用或安全迁移。
    if binding.is_none() {
        if let Some(hint) = legacy_hint {
            let sid = hint.vendor_session_id.trim();
            if hint.inferred_runtime_id.as_deref() == Some(target_runtime) && !sid.is_empty() {
                return SessionLaunchDecision::NativeResume {
                    vendor_session_id: sid.to_string(),
                };
            }
            if latest_prior_transcript_id > 0 {
                return SessionLaunchDecision::CrossRuntimeHandoff {
                    from_runtime: hint.inferred_runtime_id.clone(),
                    from_model: hint.inferred_model_id.clone(),
                    reason: HandoffReason::LegacySessionMigrated,
                    should_write_divider: hint.inferred_runtime_id.as_deref()
                        != Some(target_runtime),
                };
            }
        }
    }

    // 3. 尚无任何历史消息时直接冷启动，避免无意义的上下文交接。
    if latest_prior_transcript_id <= 0 {
        return SessionLaunchDecision::FreshColdStart;
    }

    // 4. 需要执行跨运行时（或失效句柄恢复）上下文交接。
    let pending = binding.and_then(|b| b.pending_handoff.as_ref());
    let from_runtime = pending
        .map(|p| p.from_runtime.clone())
        .or_else(|| binding.and_then(|b| b.active_runtime_id.clone()));
    let from_model = if let Some(p) = pending {
        p.from_model.clone()
    } else {
        binding.and_then(|b| b.active_model_id.clone())
    };
    let reason = match (default_reason, pending) {
        (HandoffReason::ManualSwitch, Some(p)) => p.reason,
        _ => default_reason,
    };
    let divider_already_written =
        pending.is_some_and(|p| p.to_runtime == target_runtime && p.divider_written);
    let should_write_divider = !divider_already_written
        && (from_runtime.as_deref() != Some(target_runtime)
            || reason == HandoffReason::NativeResumeFailed);

    SessionLaunchDecision::CrossRuntimeHandoff {
        from_runtime,
        from_model,
        reason,
        should_write_divider,
    }
}

/// 在本轮对话成功结束后，提交新的活跃运行时、原生句柄与同步水位，并清空待消费交接。
pub fn apply_commit_session_turn(
    existing: Option<SessionRuntimeBindingRecord>,
    flow_id: &str,
    scope_key: &str,
    target_runtime: &str,
    target_model: Option<&str>,
    vendor_session_id: Option<&str>,
    turn_end_transcript_id: i64,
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
    let resolved_sid = clean_opt(vendor_session_id).or_else(|| {
        record
            .handles
            .get(target_runtime)
            .map(|h| h.vendor_session_id.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    });

    if let Some(sid) = resolved_sid {
        record.handles.insert(
            target_runtime.to_string(),
            RuntimeHandleEntry {
                vendor_session_id: sid,
                synced_transcript_id: turn_end_transcript_id,
                model_id: cleaned_model,
                bound_at: now,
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
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: false,
            supports_compact: false,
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
}

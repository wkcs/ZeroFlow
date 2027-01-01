//! 运行时 v3 能力强校验与权限模式“只窄不宽”收敛策略。

use std::collections::BTreeSet;

use zf_contracts::zeroflow_runtime::types::{PermissionModeDescriptor, RuntimeInfo};

/// 校验运行时上报的 `RuntimeInfo`，防止虚标能力、重复权限模式 ID 或非法安全秩。
pub fn validate_runtime_info(info: &RuntimeInfo) -> Result<(), Vec<String>> {
    let mut errs = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for mode in &info.permission_modes {
        if mode.id.trim().is_empty() {
            errs.push("permission_modes 存在空模式 ID".to_string());
        } else if mode.id != mode.id.trim() {
            errs.push(format!(
                "permission_modes 存在含首尾空白的模式 ID: {:?}",
                mode.id
            ));
        } else if !seen_ids.insert(mode.id.as_str()) {
            errs.push(format!("permission_modes 存在重复模式 ID: {}", mode.id));
        }
        if !(1..=4).contains(&mode.rank) {
            errs.push(format!(
                "permission_modes[{}] 的 rank 非法: {}（仅允许 1..=4）",
                mode.id, mode.rank
            ));
        }
    }

    if let Some(raw_default) = info.default_permission_mode.as_deref() {
        if raw_default != raw_default.trim() {
            errs.push(format!(
                "default_permission_mode `{raw_default}` 不得包含首尾空白"
            ));
        } else if !raw_default.is_empty() && !seen_ids.contains(raw_default) {
            errs.push(format!(
                "default_permission_mode `{raw_default}` 未在 permission_modes 中声明"
            ));
        }
    }

    if info.capabilities.supports_stop_subagent && !info.capabilities.supports_native_subagents {
        errs.push(
            "能力虚标: supports_stop_subagent=true 但 supports_native_subagents=false".to_string(),
        );
    }
    if info.capabilities.supports_compact_instructions && !info.capabilities.supports_compact {
        errs.push(
            "能力虚标: supports_compact_instructions=true 但 supports_compact=false".to_string(),
        );
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}

/// 校验运行时上报的 `RuntimeInfo`，失败时返回带 `runtime_id` 上下文的错误消息。
pub fn validate_runtime_info_message(runtime_id: &str, info: &RuntimeInfo) -> Result<(), String> {
    validate_runtime_info(info).map_err(|errs| {
        format!(
            "Runtime `{runtime_id}` 未通过 v3 能力强校验: {}",
            errs.join("; ")
        )
    })
}

/// 跨运行时切换或父→子代理继承时，按安全秩选择“只窄不宽”的目标原生权限模式 ID。
pub fn select_narrowest_permission_mode(
    target_modes: &[PermissionModeDescriptor],
    source_rank: u8,
    source_is_plan: bool,
    preferred_id: Option<&str>,
) -> Option<String> {
    if target_modes.is_empty() {
        return None;
    }

    if source_is_plan {
        // 源为 Plan 模式时：优先命中不宽于源秩的目标 Plan 模式，否则 fail-closed 收敛到 rank 1，再退回最小秩项。
        let plan_match = preferred_id
            .and_then(|pref| {
                target_modes
                    .iter()
                    .find(|m| m.is_plan && m.id == pref && m.rank <= source_rank)
            })
            .or_else(|| {
                target_modes
                    .iter()
                    .filter(|m| m.is_plan && m.rank <= source_rank)
                    .max_by_key(|m| m.rank)
            });
        if let Some(m) = plan_match {
            return Some(m.id.clone());
        }
        if let Some(m) = target_modes
            .iter()
            .find(|m| m.rank == 1 && !m.is_plan)
            .or_else(|| target_modes.iter().find(|m| m.rank == 1))
        {
            return Some(m.id.clone());
        }
        return target_modes
            .iter()
            .min_by_key(|m| (m.rank, !m.is_plan))
            .map(|m| m.id.clone());
    }

    if let Some(pref) = preferred_id {
        if let Some(m) = target_modes
            .iter()
            .find(|m| m.id == pref && m.rank <= source_rank)
        {
            return Some(m.id.clone());
        }
    }

    // 优先取 rank <= source_rank 中的最大秩项；同秩时优先非 Plan 模式，避免无意切入 Plan。
    if let Some(m) = target_modes
        .iter()
        .filter(|m| m.rank <= source_rank)
        .max_by_key(|m| (m.rank, !m.is_plan))
    {
        return Some(m.id.clone());
    }

    target_modes
        .iter()
        .min_by_key(|m| (m.rank, m.is_plan))
        .map(|m| m.id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        HookCapabilities, PermissionEnforcement, RuntimeCapability, SkillDeliveryMode,
        SteeringMode, TransportMode,
    };

    fn mode(id: &str, rank: u8, is_plan: bool) -> PermissionModeDescriptor {
        PermissionModeDescriptor {
            id: id.into(),
            label: id.into(),
            description: None,
            rank,
            is_plan,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        }
    }

    fn sample_runtime_info() -> RuntimeInfo {
        RuntimeInfo {
            id: "claude".into(),
            display_name: "Claude Code".into(),
            cli_version: Some("1.0.0".into()),
            binary_path: Some("/usr/local/bin/claude".into()),
            online: true,
            authenticated: true,
            account_label: None,
            status_message: None,
            capabilities: RuntimeCapability {
                transport: TransportMode::NativeStream,
                supports_resume: true,
                supports_fork: false,
                supports_followup: true,
                steering: SteeringMode::InjectLive,
                supports_mcp: true,
                supports_tool_policy: true,
                supports_reasoning_effort: true,
                supports_compact: true,
                supports_compact_instructions: true,
                supports_context_usage: true,
                supports_orthogonal_plan: false,
                supports_native_subagents: true,
                supports_stop_subagent: true,
                supports_live_option_update: true,
                supports_live_permission_callback: true,
                supports_user_input_callback: true,
                skill_delivery: SkillDeliveryMode::NativeRoots,
                instructions_each_start: true,
                hooks: HookCapabilities {
                    pre_tool_use: true,
                    post_tool_use: true,
                    session_start: true,
                    pre_compact: true,
                },
            },
            permission_modes: vec![
                mode("default", 1, false),
                mode("acceptEdits", 2, false),
                mode("plan", 1, true),
                mode("auto", 3, false),
                mode("bypassPermissions", 4, false),
            ],
            default_permission_mode: Some("default".into()),
            models: vec![],
            slash_commands: vec![],
        }
    }

    #[test]
    fn accepts_valid_runtime_info() {
        let info = sample_runtime_info();
        assert!(validate_runtime_info(&info).is_ok());
    }

    #[test]
    fn rejects_invalid_permission_rank_and_duplicate_mode_ids() {
        let mut info = sample_runtime_info();
        info.permission_modes.push(PermissionModeDescriptor {
            id: "default".into(),
            label: "Dup".into(),
            description: None,
            rank: 5, // 非法秩（仅允许 1..=4）
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        });
        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("rank")));
        assert!(errs.iter().any(|e| e.contains("重复")));
    }

    #[test]
    fn rejects_rank_zero_and_missing_default_mode_and_inflated_capabilities() {
        let mut info = sample_runtime_info();
        info.permission_modes.push(mode("zero", 0, false));
        info.default_permission_mode = Some("nonexistent".into());
        info.capabilities.supports_native_subagents = false;
        info.capabilities.supports_stop_subagent = true;
        info.capabilities.supports_compact = false;
        info.capabilities.supports_compact_instructions = true;

        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("rank") && e.contains("zero")));
        assert!(errs.iter().any(|e| e.contains("default_permission_mode")));
        assert!(errs.iter().any(|e| e.contains("supports_stop_subagent")));
        assert!(errs
            .iter()
            .any(|e| e.contains("supports_compact_instructions")));
    }

    #[test]
    fn rejects_empty_permission_mode_id() {
        let mut info = sample_runtime_info();
        info.permission_modes.push(mode("   ", 1, false));
        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("空")));
    }

    #[test]
    fn rejects_whitespace_padded_mode_id_and_default_mode() {
        let mut info = sample_runtime_info();
        info.permission_modes.push(mode(" custom ", 2, false));
        info.default_permission_mode = Some(" default ".into());
        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("首尾空白") && e.contains("custom")));
        assert!(errs
            .iter()
            .any(|e| e.contains("default_permission_mode") && e.contains("首尾空白")));
    }

    #[test]
    fn narrows_permission_mode_without_ever_widening() {
        let target = vec![
            mode("read-only", 1, false),
            mode("workspace-write", 2, false),
            mode("full-access", 4, false),
        ];
        // rank 3 (Claude auto) 切到无 rank 3 的目标，只能向下收敛到 rank 2，绝不放大到 rank 4
        assert_eq!(
            select_narrowest_permission_mode(&target, 3, false, Some("auto")).as_deref(),
            Some("workspace-write")
        );
        // 源为 Plan 模式，若目标无 Plan 模式则 fail-closed 收敛到 rank 1
        assert_eq!(
            select_narrowest_permission_mode(&target, 1, true, Some("plan")).as_deref(),
            Some("read-only")
        );
    }

    #[test]
    fn selects_preferred_only_when_not_wider_and_prefers_plan_when_source_is_plan() {
        let target = vec![
            mode("default", 1, false),
            mode("plan", 1, true),
            mode("acceptEdits", 2, false),
            mode("auto", 3, false),
        ];
        // 同名且不宽于源秩 -> 保留
        assert_eq!(
            select_narrowest_permission_mode(&target, 2, false, Some("acceptEdits")).as_deref(),
            Some("acceptEdits")
        );
        // 同名但比源秩更宽 -> 拒绝放大，向下收敛
        assert_eq!(
            select_narrowest_permission_mode(&target, 1, false, Some("auto")).as_deref(),
            Some("default")
        );
        // 源为 Plan -> 优先命中目标 is_plan=true
        assert_eq!(
            select_narrowest_permission_mode(&target, 2, true, Some("acceptEdits")).as_deref(),
            Some("plan")
        );
        // 空列表返回 None
        assert_eq!(
            select_narrowest_permission_mode(&[], 2, false, Some("default")),
            None
        );
        // 源秩低于目标最小秩 -> 回退最小秩项
        let high_only = vec![mode("edits", 2, false), mode("full", 4, false)];
        assert_eq!(
            select_narrowest_permission_mode(&high_only, 1, false, None).as_deref(),
            Some("edits")
        );
    }
}

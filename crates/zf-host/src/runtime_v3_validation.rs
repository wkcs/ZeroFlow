//! 运行时 v3 能力强校验与权限模式“只窄不宽”收敛策略。

use std::collections::{BTreeMap, BTreeSet};

use zf_contracts::zeroflow_runtime::types::{
    ModelDescriptor, OptionKind, PermissionModeDescriptor, RewindSupport, RuntimeInfo,
    SideQuestionMode, SlashCommandDescriptor, SteeringMode,
};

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
    if info.capabilities.supports_staged_rewind && info.capabilities.rewind == RewindSupport::None {
        errs.push("能力虚标: supports_staged_rewind=true 但 rewind=none".to_string());
    }
    if info.capabilities.side_question == SideQuestionMode::EphemeralFork
        && !info.capabilities.supports_fork
    {
        errs.push("能力虚标: side_question=ephemeral-fork 但 supports_fork=false".to_string());
    }
    if info.capabilities.supports_queue_mode
        && !info.capabilities.supports_native_followup_queue
        && info.capabilities.steering == SteeringMode::None
    {
        errs.push(
            "能力虚标: supports_queue_mode=true 但 supports_native_followup_queue=false 且 steering=none"
                .to_string(),
        );
    }

    validate_models(&info.models, &mut errs);
    validate_slash_commands(&info.slash_commands, &mut errs);

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}

/// 判断选项值是否处于该选项的合法取值集合内（Boolean 允许 `"true"` / `"false"` 或显式 choice 值）。
fn is_valid_option_value(kind: OptionKind, choices: &BTreeSet<&str>, value: &str) -> bool {
    match kind {
        OptionKind::Select => choices.contains(value),
        OptionKind::Boolean => matches!(value, "true" | "false") || choices.contains(value),
    }
}

/// 校验模型列表、默认思考等级以及同模型动态选项和冲突引用完整性。
fn validate_models(models: &[ModelDescriptor], errs: &mut Vec<String>) {
    let mut seen_model_ids = BTreeSet::new();
    for model in models {
        let model_id = model.id.as_str();
        if model_id.trim().is_empty() {
            errs.push("models 存在空模型 ID".to_string());
        } else if model_id != model_id.trim() {
            errs.push(format!("models 存在含首尾空白的模型 ID: {:?}", model_id));
        } else if !seen_model_ids.insert(model_id) {
            errs.push(format!("models 存在重复模型 ID: {model_id}"));
        }

        if let Some(raw_effort) = model.default_reasoning_effort.as_deref() {
            if raw_effort.trim().is_empty() {
                errs.push(format!(
                    "models[{model_id}] 的 default_reasoning_effort 不得为空"
                ));
            } else if raw_effort != raw_effort.trim() {
                errs.push(format!(
                    "models[{model_id}] 的 default_reasoning_effort `{raw_effort}` 不得包含首尾空白"
                ));
            } else if model.supported_reasoning_efforts.is_empty() {
                errs.push(format!(
                    "models[{model_id}] 的 supported_reasoning_efforts 为空时，default_reasoning_effort `{raw_effort}` 必须为 None"
                ));
            } else if !model
                .supported_reasoning_efforts
                .iter()
                .any(|e| e.eq_ignore_ascii_case(raw_effort))
            {
                errs.push(format!(
                    "models[{model_id}] 的 default_reasoning_effort `{raw_effort}` 未在 supported_reasoning_efforts 中声明"
                ));
            }
        }

        // 第一遍收集同模型合法选项 ID 与值集合，支持 conflicts_with 前向引用后置选项。
        let mut declared_options: BTreeMap<&str, (OptionKind, BTreeSet<&str>)> = BTreeMap::new();
        for opt in &model.options {
            let opt_id = opt.id.as_str();
            if opt_id.trim().is_empty() {
                errs.push(format!("models[{model_id}].options 存在空选项 ID"));
                continue;
            }
            if opt_id != opt_id.trim() {
                errs.push(format!(
                    "models[{model_id}].options 存在含首尾空白的选项 ID: {:?}",
                    opt_id
                ));
            }
            if opt.kind == OptionKind::Select && opt.choices.is_empty() {
                errs.push(format!(
                    "models[{model_id}].options[{opt_id}] 为 select 类型但 choices 为空"
                ));
            }
            if declared_options.contains_key(opt_id) {
                errs.push(format!(
                    "models[{model_id}].options 存在重复选项 ID: {opt_id}"
                ));
                continue;
            }
            let choice_values: BTreeSet<&str> =
                opt.choices.iter().map(|c| c.value.as_str()).collect();
            declared_options.insert(opt_id, (opt.kind, choice_values));
        }

        // 第二遍校验 current_value 与 conflicts_with 引用的选项 ID 和取值合法性。
        for opt in &model.options {
            let opt_id = opt.id.as_str();
            let opt_choices: BTreeSet<&str> =
                opt.choices.iter().map(|c| c.value.as_str()).collect();
            if let Some(cur) = opt.current_value.as_deref() {
                if !is_valid_option_value(opt.kind, &opt_choices, cur) {
                    errs.push(format!(
                        "models[{model_id}].options[{opt_id}] 的 current_value `{cur}` 不在合法值集合内"
                    ));
                }
            }
            for choice in &opt.choices {
                for conflict in &choice.conflicts_with {
                    let target_id = conflict.option_id.as_str();
                    match declared_options.get(target_id) {
                        None => errs.push(format!(
                            "models[{model_id}].options[{opt_id}].conflicts_with 引用了未声明的选项 `{target_id}`"
                        )),
                        Some((target_kind, target_choices)) => {
                            if !is_valid_option_value(
                                *target_kind,
                                target_choices,
                                conflict.value.as_str(),
                            ) {
                                errs.push(format!(
                                    "models[{model_id}].options[{opt_id}].conflicts_with 引用了 `{target_id}` 的非法值 `{}`",
                                    conflict.value
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 校验斜杠命令名与别名非空，且规范化别名不得与命令名或同命令其他别名重复。
fn validate_slash_commands(commands: &[SlashCommandDescriptor], errs: &mut Vec<String>) {
    for cmd in commands {
        let norm_name = cmd
            .name
            .trim()
            .trim_start_matches('/')
            .trim()
            .to_ascii_lowercase();
        if norm_name.is_empty() {
            errs.push(format!("slash_commands 存在空命令名: {:?}", cmd.name));
        }
        let mut seen_aliases = BTreeSet::new();
        for alias in &cmd.aliases {
            let norm_alias = alias
                .trim()
                .trim_start_matches('/')
                .trim()
                .to_ascii_lowercase();
            if norm_alias.is_empty() {
                errs.push(format!(
                    "slash_commands[{}] 存在空别名: {:?}",
                    cmd.name, alias
                ));
            } else if !norm_name.is_empty() && norm_alias == norm_name {
                errs.push(format!(
                    "slash_commands[{}] 的别名 {:?} 与命令名重复",
                    cmd.name, alias
                ));
            } else if !seen_aliases.insert(norm_alias) {
                errs.push(format!(
                    "slash_commands[{}] 存在重复别名: {:?}",
                    cmd.name, alias
                ));
            }
        }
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

/// 为运行时插件安装失败错误追加契约版本不匹配重编提示，方便定位未重建的动态库。
pub fn decorate_runtime_plugin_install_err(
    plugin_name: &str,
    interfaces: &[String],
    err: impl std::fmt::Display,
) -> String {
    let msg = err.to_string();
    let is_runtime_plugin = interfaces.iter().any(|i| i.starts_with("zeroflow.runtime/"));
    let maybe_version_mismatch = msg.contains("zeroflow.runtime")
        || msg.contains("contract")
        || msg.contains("version")
        || msg.contains("incompatible")
        || msg.contains("mismatch")
        || msg.contains("不兼容")
        || msg.contains("版本");
    let hint = if is_runtime_plugin && maybe_version_mismatch {
        "（可能是插件契约版本与宿主不一致，请重新运行 `node scripts/build-plugins.mjs`）"
    } else {
        ""
    };
    format!("向 ZPF 内核安装插件 `{plugin_name}` 失败: {msg}{hint}")
}

const EXPECTED_RUNTIME_ADAPTER_INTERFACE: &str = "zeroflow.runtime/adapter@3.2.0";

/// 判断已安装插件是否对应目标 `runtime_id`（显式声明非空 `runtime` 属性时以该属性为准，不再回退插件名）。
fn plugin_matches_runtime_id(plugin: &crate::zpf_host::PluginDescriptor, runtime_id: &str) -> bool {
    if let Some(attr) = plugin
        .attributes
        .get("runtime")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        return attr == runtime_id;
    }
    plugin
        .name
        .strip_prefix("zf.runtime.")
        .is_some_and(|suffix| {
            !suffix.is_empty()
                && (suffix == runtime_id
                    || runtime_id
                        .strip_prefix(suffix)
                        .is_some_and(|rest| rest.starts_with('-')))
        })
}

/// 为运行时适配器查找失败错误补充旧契约版本诊断，覆盖 `@3.0.0` 插件进入 Active 后 lookup 失败的场景。
pub fn decorate_runtime_adapter_lookup_err(
    runtime_id: &str,
    plugins: &[crate::zpf_host::PluginDescriptor],
    err: impl std::fmt::Display,
) -> String {
    if let Some((plugin, outdated_iface)) = plugins.iter().find_map(|p| {
        if !plugin_matches_runtime_id(p, runtime_id) {
            return None;
        }
        let iface = p.interfaces.iter().find(|i| {
            i.starts_with("zeroflow.runtime/adapter@")
                && i.as_str() != EXPECTED_RUNTIME_ADAPTER_INTERFACE
        })?;
        Some((p, iface))
    }) {
        return format!(
            "查找 Runtime `{runtime_id}` 失败：已安装插件 `{}` 声明的契约接口为 `{outdated_iface}`，与宿主要求的 `zeroflow:runtime@3.2.0` 不一致，请运行 `node scripts/build-plugins.mjs` 重新构建插件: {err}",
            plugin.name
        );
    }
    format!("查找 Runtime `{runtime_id}` 失败（请确认对应运行时插件已动态加载）: {err}")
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
        AuthState, AuthStatus, HookCapabilities, OptionChoice, OptionConflict, OptionDescriptor,
        OptionRole, PermissionEnforcement, RewindSupport, RuntimeCapability, SideQuestionMode,
        SkillDeliveryMode, SteeringMode, TransportMode,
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
            auth: AuthStatus {
                state: AuthState::Authenticated,
                account_label: None,
                auth_method: None,
                login_hint: None,
            },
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
                rewind: RewindSupport::None,
                supports_staged_rewind: false,
                side_question: SideQuestionMode::None,
                supports_turn_diff: false,
                supports_auto_compaction_toggle: false,
                supports_native_followup_queue: false,
                supports_queue_mode: false,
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
    fn rejects_inflated_v3_2_capabilities() {
        let mut info = sample_runtime_info();
        info.capabilities.rewind = RewindSupport::None;
        info.capabilities.supports_staged_rewind = true;
        info.capabilities.supports_fork = false;
        info.capabilities.side_question = SideQuestionMode::EphemeralFork;
        info.capabilities.supports_native_followup_queue = false;
        info.capabilities.steering = SteeringMode::None;
        info.capabilities.supports_queue_mode = true;

        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("supports_staged_rewind")));
        assert!(errs.iter().any(|e| e.contains("side_question")));
        assert!(errs.iter().any(|e| e.contains("supports_queue_mode")));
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

    fn sample_model(id: &str) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            display_name: id.into(),
            context_window: 200_000,
            description: None,
            is_default: false,
            default_reasoning_effort: None,
            supported_reasoning_efforts: vec![],
            options: vec![],
        }
    }

    #[test]
    fn rejects_duplicate_model_ids_and_invalid_default_effort() {
        let mut info = sample_runtime_info();
        let mut m1 = sample_model("model-a");
        m1.supported_reasoning_efforts = vec!["low".into(), "high".into()];
        m1.default_reasoning_effort = Some("extreme".into());
        let mut m2 = sample_model("model-a");
        m2.default_reasoning_effort = Some("low".into()); // 无支持列表时不允许非 None 默认思考等级
        info.models = vec![m1, m2, sample_model("   ")];

        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("model-a") && e.contains("重复")));
        assert!(errs.iter().any(|e| e.contains("models") && e.contains("空")));
        assert!(errs
            .iter()
            .any(|e| e.contains("default_reasoning_effort") && e.contains("extreme")));
        assert!(errs
            .iter()
            .any(|e| e.contains("default_reasoning_effort") && e.contains("supported_reasoning_efforts")));
    }

    #[test]
    fn accepts_case_insensitive_default_effort_match() {
        let mut info = sample_runtime_info();
        let mut m = sample_model("model-ci");
        m.supported_reasoning_efforts = vec!["Low".into(), "High".into()];
        m.default_reasoning_effort = Some("high".into());
        info.models = vec![m];
        assert!(validate_runtime_info(&info).is_ok());
    }

    #[test]
    fn rejects_duplicate_option_ids_empty_select_and_dangling_conflict_ref() {
        let mut info = sample_runtime_info();
        let mut m = sample_model("model-opt");
        m.options = vec![
            OptionDescriptor {
                id: "speed".into(),
                label: "Speed".into(),
                kind: OptionKind::Select,
                role: OptionRole::Speed,
                choices: vec![OptionChoice {
                    value: "fast".into(),
                    label: "Fast".into(),
                    description: None,
                    conflicts_with: vec![
                        OptionConflict {
                            option_id: "missing_opt".into(),
                            value: "x".into(),
                        },
                        OptionConflict {
                            option_id: "thinking".into(),
                            value: "maybe".into(),
                        },
                    ],
                }],
                current_value: Some("turbo".into()),
                idle_only: false,
            },
            OptionDescriptor {
                id: "speed".into(),
                label: "Speed Dup".into(),
                kind: OptionKind::Select,
                role: OptionRole::Speed,
                choices: vec![],
                current_value: None,
                idle_only: false,
            },
            OptionDescriptor {
                id: "thinking".into(),
                label: "Thinking".into(),
                kind: OptionKind::Boolean,
                role: OptionRole::Reasoning,
                choices: vec![],
                current_value: Some("yes".into()),
                idle_only: false,
            },
        ];
        info.models = vec![m];

        let errs = validate_runtime_info(&info).unwrap_err();
        assert!(errs.iter().any(|e| e.contains("speed") && e.contains("重复")));
        assert!(errs.iter().any(|e| e.contains("speed") && e.contains("choices")));
        assert!(errs.iter().any(|e| e.contains("turbo") && e.contains("current_value")));
        assert!(errs.iter().any(|e| e.contains("missing_opt") && e.contains("conflicts_with")));
        assert!(errs.iter().any(|e| e.contains("thinking") && e.contains("maybe")));
        assert!(errs.iter().any(|e| e.contains("thinking") && e.contains("yes")));
    }

    #[test]
    fn rejects_empty_slash_command_name() {
        let mut info = sample_runtime_info();
        info.slash_commands = ["///  ", " / ", " // "]
            .into_iter()
            .map(|name| SlashCommandDescriptor {
                name: name.into(),
                description: None,
                argument_hint: None,
                kind: "command".into(),
                source: Some("builtin".into()),
                aliases: vec![],
                insert_only: false,
            })
            .collect();
        let errs = validate_runtime_info(&info).unwrap_err();
        assert_eq!(errs.len(), 3);
        assert!(errs.iter().all(|e| e.contains("slash_commands") && e.contains("空")));
    }

    #[test]
    fn rejects_empty_and_duplicate_slash_command_aliases() {
        let mut info = sample_runtime_info();
        info.slash_commands = vec![SlashCommandDescriptor {
            name: "/review".into(),
            description: None,
            argument_hint: None,
            kind: "command".into(),
            source: Some("project".into()),
            aliases: vec!["   ".into(), " / ".into(), "REVIEW".into(), "rv".into(), "/RV".into()],
            insert_only: false,
        }];
        let errs = validate_runtime_info(&info).unwrap_err();
        assert_eq!(errs.len(), 4);
        assert!(errs.iter().filter(|e| e.contains("空别名")).count() == 2);
        assert!(errs.iter().any(|e| e.contains("与命令名重复") && e.contains("REVIEW")));
        assert!(errs.iter().any(|e| e.contains("重复别名") && e.contains("/RV")));
    }

    #[test]
    fn plugin_matches_runtime_id_respects_explicit_runtime_attribute() {
        let explicit_other = sample_plugin(
            "zf.runtime.claude",
            Some("custom-claude"),
            "zeroflow.runtime/adapter@3.0.0",
        );
        // 显式声明 runtime 属性且非空时，不得回退插件名约定误匹配 claude / claude-code
        assert!(!plugin_matches_runtime_id(&explicit_other, "claude"));
        assert!(!plugin_matches_runtime_id(&explicit_other, "claude-code"));
        assert!(plugin_matches_runtime_id(&explicit_other, "custom-claude"));

        // runtime 属性为空白时允许回退插件名约定
        let blank_attr = sample_plugin(
            "zf.runtime.claude",
            Some("   "),
            "zeroflow.runtime/adapter@3.0.0",
        );
        assert!(plugin_matches_runtime_id(&blank_attr, "claude-code"));
    }

    fn sample_plugin(
        name: &str,
        runtime_attr: Option<&str>,
        iface: &str,
    ) -> crate::zpf_host::PluginDescriptor {
        let mut attributes = BTreeMap::new();
        if let Some(rt) = runtime_attr {
            attributes.insert("runtime".into(), rt.into());
        }
        crate::zpf_host::PluginDescriptor {
            name: name.into(),
            version: "0.4.0".into(),
            state: "Active".into(),
            tier: "normal".into(),
            removable: true,
            loaded: true,
            source_dir: None,
            error: None,
            category: "runtime_adapter".into(),
            description: String::new(),
            interfaces: vec![iface.into()],
            attributes,
            origin: None,
            loader: None,
            trust_level: None,
            spec: None,
        }
    }

    #[test]
    fn decorates_runtime_plugin_install_err_with_rebuild_hint_only_for_version_mismatch() {
        let rt_ifaces = vec!["zeroflow.runtime/adapter@3.0.0".to_string()];
        let mismatch = decorate_runtime_plugin_install_err(
            "zf.runtime.claude",
            &rt_ifaces,
            "contract version mismatch",
        );
        assert!(mismatch.contains("node scripts/build-plugins.mjs"));

        let unrelated = decorate_runtime_plugin_install_err(
            "zf.runtime.claude",
            &rt_ifaces,
            "permission denied",
        );
        assert!(!unrelated.contains("node scripts/build-plugins.mjs"));

        let non_rt = decorate_runtime_plugin_install_err(
            "zf.market.local",
            &["zeroflow.market/registry-source@1.0.0".to_string()],
            "contract version mismatch",
        );
        assert!(!non_rt.contains("node scripts/build-plugins.mjs"));
    }

    #[test]
    fn decorates_runtime_adapter_lookup_err_for_stale_contract_and_missing_plugin() {
        let plugins = vec![
            sample_plugin("zf.runtime.codex", Some("codex"), "zeroflow.runtime/adapter@3.1.0"),
            sample_plugin("zf.runtime.claude", None, "zeroflow.runtime/adapter@3.0.0"),
            sample_plugin("zf.runtime.pi", Some("pi"), "zeroflow.runtime/adapter@3.2.0"),
        ];

        // 1. 按 runtime 属性命中旧版 @3.1.0 插件
        let stale_codex = decorate_runtime_adapter_lookup_err("codex", &plugins, "not found");
        assert!(stale_codex.contains("zf.runtime.codex"));
        assert!(stale_codex.contains("zeroflow.runtime/adapter@3.1.0"));
        assert!(stale_codex.contains("zeroflow:runtime@3.2.0"));
        assert!(stale_codex.contains("node scripts/build-plugins.mjs"));

        // 2. 按插件名约定 zf.runtime.claude 命中 claude-code
        let stale_claude = decorate_runtime_adapter_lookup_err("claude-code", &plugins, "not found");
        assert!(stale_claude.contains("zf.runtime.claude"));
        assert!(stale_claude.contains("zeroflow.runtime/adapter@3.0.0"));

        // 3. 真正缺失（且不会把 zf.runtime.codex 误匹配给 code）
        let missing = decorate_runtime_adapter_lookup_err("code", &plugins, "not found");
        assert!(missing.contains("请确认对应运行时插件已动态加载"));
        assert!(!missing.contains("node scripts/build-plugins.mjs"));

        // 4. 接口已是 @3.2.0 时不误报为旧版契约
        let current = decorate_runtime_adapter_lookup_err("pi", &plugins, "not found");
        assert!(current.contains("请确认对应运行时插件已动态加载"));
        assert!(!current.contains("node scripts/build-plugins.mjs"));
    }
}

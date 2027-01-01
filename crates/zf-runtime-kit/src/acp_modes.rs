//! ACP v3 原生权限模式提取、网关兜底模式声明与零污染审批回传映射。

use std::collections::BTreeSet;

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::types::{
    ModelDescriptor, OptionChoice, OptionDescriptor, OptionKind, OptionRole,
    PermissionEnforcement, PermissionModeDescriptor, PermissionReply, PermissionReplyDecision,
    PermissionRequestEvent, ToolPolicySpec,
};

use crate::acp::{extract_acp_shell_command, is_file_write_tool_call, is_shell_tool_call};

/// 当 ACP 服务端未返回原生权限模式列表时，仅声明由 ZeroFlow 统一 `PermissionGateway`
/// 在 `PermissionRequested` 回调层强制执行的 3 档兜底模式（硬性 `tool_policy` 拒绝在适配器层立即 fail-closed 拦截，
/// 绝不虚标无能力支撑的 `auto` 或 `plan`）。
pub fn acp_gateway_fallback_permission_modes() -> Vec<PermissionModeDescriptor> {
    vec![
        PermissionModeDescriptor {
            id: "ask".into(),
            label: "Ask".into(),
            description: None,
            rank: 1,
            is_plan: false,
            enforcement: PermissionEnforcement::AcpCallback,
            requires_restart: false,
        },
        PermissionModeDescriptor {
            id: "accept-edits".into(),
            label: "Accept Edits".into(),
            description: None,
            rank: 2,
            is_plan: false,
            enforcement: PermissionEnforcement::AcpCallback,
            requires_restart: false,
        },
        PermissionModeDescriptor {
            id: "full-access".into(),
            label: "Full Access".into(),
            description: None,
            rank: 4,
            is_plan: false,
            enforcement: PermissionEnforcement::AcpCallback,
            requires_restart: false,
        },
    ]
}

fn normalize_mode_token(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .replace(['_', ' '], "-")
}

/// 判定 ACP `session/request_permission` 是否命中硬性 `tool_policy` 拒绝规则（fail-closed，零自动放行）。
/// 命中时返回拒绝原因；未命中时返回 `None`，交由后续 Hook 或 ZeroFlow `PermissionGateway` 裁决。
pub fn check_acp_tool_policy_hard_deny(params: &Value, policy: &ToolPolicySpec) -> Option<String> {
    let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
    let tool_name = tool_call
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let tool_title = tool_call
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let tool_kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let raw_input = tool_call
        .get("rawInput")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let zf_bin_trimmed = policy.zf_bin_path.trim();
    let zf_bin_opt = (!zf_bin_trimmed.is_empty()).then_some(zf_bin_trimmed);

    let is_shell =
        is_shell_tool_call(tool_title, tool_kind) || is_shell_tool_call(tool_name, tool_kind);
    if !policy.allow_shell && is_shell {
        let fallback_title = if !tool_title.is_empty() {
            tool_title
        } else {
            tool_name
        };
        let is_valid_zf_only = extract_acp_shell_command(&raw_input, fallback_title)
            .is_some_and(|cmd| zf_contracts::hook_rules::shell_is_zf_only_command(&cmd, zf_bin_opt));
        if !is_valid_zf_only {
            return Some("工具策略禁止执行非 zf Shell 命令".to_string());
        }
    }

    let is_write = is_file_write_tool_call(tool_title, tool_kind)
        || is_file_write_tool_call(tool_name, tool_kind);
    if !policy.allow_file_write && is_write {
        return Some("工具策略禁止文件写入或修改".to_string());
    }

    if policy.disallowed_tools.iter().any(|d| {
        (!tool_name.is_empty() && d.eq_ignore_ascii_case(tool_name))
            || (!tool_title.is_empty() && d.eq_ignore_ascii_case(tool_title))
            || (!tool_kind.is_empty() && d.eq_ignore_ascii_case(tool_kind))
    }) {
        return Some("工具已被 tool_policy 显式禁用".to_string());
    }

    None
}

/// 根据原生模式 ID/标签推断内部安全秩（1..=4）与是否代表 Plan 模式。
/// 严格遵循 fail-closed 原则：先识别保守 / rank 1 信号，再匹配显式 rank 4/2/3；
/// 无法识别的新模式一律收敛至 `rank = 1`。
pub fn infer_permission_mode_rank(id: &str, label: &str) -> (u8, bool) {
    let norm_id = normalize_mode_token(id);
    let norm_label = normalize_mode_token(label);

    let is_plan = norm_id == "plan"
        || norm_id == "plan-mode"
        || norm_id.starts_with("plan-")
        || norm_id.ends_with("-plan")
        || norm_label == "plan"
        || norm_label == "plan-mode";
    if is_plan {
        return (1, true);
    }

    // 先检查保守 / rank 1 指示词，避免 `ask-before-edit`、`Read-only Code Review`、`Ask Agent` 等被误判升权
    let is_conservative = [
        "plan",
        "spec",
        "ask",
        "read-only",
        "readonly",
        "review",
        "default",
        "dontask",
        "dont-ask",
        "safe",
        "strict",
        "normal",
    ]
    .iter()
    .any(|kw| norm_id.contains(kw) || norm_label.contains(kw));
    if is_conservative {
        return (1, false);
    }

    let is_rank4 = [
        "bypass",
        "dangerously-skip",
        "skip-permissions",
        "full-access",
        "yolo",
        "always-approve",
        "unrestricted",
        "allow-all",
        "trust-all",
    ]
    .iter()
    .any(|kw| norm_id.contains(kw) || norm_label.contains(kw));
    if is_rank4 {
        return (4, false);
    }

    // 仅匹配显式 accept-edits / workspace-write 局部编辑放行标识，严禁宽泛匹配 edit/code/build/agent；
    // 必须先于 rank 3 检查，避免 `auto-edit` 被误判为智能审校 `auto`
    let is_rank2 = [
        "accept-edits",
        "acceptedits",
        "auto-edit",
        "autoedit",
        "workspace-write",
        "workspacewrite",
        "auto-low",
        "auto-medium",
    ]
    .iter()
    .any(|kw| norm_id.contains(kw) || norm_label.contains(kw));
    if is_rank2 {
        return (2, false);
    }

    let is_rank3 = norm_id == "auto"
        || norm_label == "auto"
        || norm_id.contains("auto-review")
        || norm_id.contains("autonomous")
        || norm_id.contains("smart")
        || norm_label.contains("auto-review");
    if is_rank3 {
        return (3, false);
    }

    (1, false)
}

fn collect_mode_config_choices(
    items: &[Value],
    default_enforcement: PermissionEnforcement,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<PermissionModeDescriptor>,
) {
    for item in items {
        if let Some(nested) = item.get("options").and_then(Value::as_array) {
            collect_mode_config_choices(nested, default_enforcement, seen, out);
            continue;
        }
        let Some(id) = item
            .get("value")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if !seen.insert(id.to_string()) {
            continue;
        }
        let label = item
            .get("name")
            .or_else(|| item.get("label"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let (rank, is_plan) = infer_permission_mode_rank(id, &label);
        out.push(PermissionModeDescriptor {
            id: id.to_string(),
            label,
            description,
            rank,
            is_plan,
            enforcement: default_enforcement,
            requires_restart: false,
        });
    }
}

/// 从 ACP `session/new` / `session/load` / `config_option_update` 载荷中提取原生权限模式列表与当前模式 ID。
/// 100% 保留原厂 `id` 与 `label`，不做任何统一改名。
pub fn extract_acp_permission_modes(
    payload: &Value,
    launch_only_modes: &[PermissionModeDescriptor],
    default_enforcement: PermissionEnforcement,
) -> (Vec<PermissionModeDescriptor>, Option<String>) {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut current_mode: Option<String> = None;

    // 1. 解析标准 `modes.availableModes` / `modes.available_modes`
    if let Some(modes_obj) = payload.get("modes") {
        if let Some(cur) = modes_obj
            .get("currentModeId")
            .or_else(|| modes_obj.get("current_mode_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            current_mode = Some(cur.to_string());
        }
        if let Some(arr) = modes_obj
            .get("availableModes")
            .or_else(|| modes_obj.get("available_modes"))
            .and_then(Value::as_array)
        {
            for item in arr {
                let Some(id) = item
                    .get("id")
                    .or_else(|| item.get("modeId"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                if !seen.insert(id.to_string()) {
                    continue;
                }
                let label = item
                    .get("name")
                    .or_else(|| item.get("label"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id)
                    .to_string();
                let description = item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let (rank, is_plan) = infer_permission_mode_rank(id, &label);
                out.push(PermissionModeDescriptor {
                    id: id.to_string(),
                    label,
                    description,
                    rank,
                    is_plan,
                    enforcement: default_enforcement,
                    requires_restart: false,
                });
            }
        }
    }

    // 2. 解析 `configOptions[category == "mode" || id == "mode"]`
    if let Some(cfg_opts) = payload.get("configOptions").and_then(Value::as_array) {
        if let Some(mode_opt) = cfg_opts
            .iter()
            .find(|o| o.get("category").and_then(Value::as_str) == Some("mode"))
            .or_else(|| {
                cfg_opts
                    .iter()
                    .find(|o| o.get("id").and_then(Value::as_str) == Some("mode"))
            })
        {
            if current_mode.is_none() {
                current_mode = mode_opt
                    .get("currentValue")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            if let Some(options) = mode_opt.get("options").and_then(Value::as_array) {
                collect_mode_config_choices(options, default_enforcement, &mut seen, &mut out);
            }
        }
    }

    // 若提取到的原生模式与插件声明的启动参数独占模式同名，则强制标为 requires_restart=true
    for mode in &mut out {
        if let Some(launch) = launch_only_modes.iter().find(|l| l.id == mode.id) {
            mode.requires_restart = true;
            mode.rank = launch.rank;
        }
    }

    (out, current_mode)
}

/// 将探测得到的原生模式与插件启动参数独占模式合并，仅在缺失原生列表时补齐网关兜底模式。
/// 同时保证 `default_permission_mode` 必然命中返回列表且绝不默认指向 rank 4 危险全放行模式。
pub fn resolve_acp_permission_modes_with_fallback(
    native_modes: Vec<PermissionModeDescriptor>,
    native_default: Option<String>,
    launch_only_modes: &[PermissionModeDescriptor],
) -> (Vec<PermissionModeDescriptor>, Option<String>) {
    let mut modes = if native_modes.is_empty() {
        acp_gateway_fallback_permission_modes()
    } else {
        native_modes
    };

    for launch in launch_only_modes {
        if let Some(existing) = modes.iter_mut().find(|m| m.id == launch.id) {
            existing.requires_restart = true;
            existing.rank = launch.rank;
        } else {
            modes.push(launch.clone());
        }
    }

    let safe_native_default = native_default
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|id| modes.iter().find(|m| m.id == id && m.rank < 4))
        .map(|m| m.id.clone());

    let default_mode = safe_native_default
        .or_else(|| {
            modes
                .iter()
                .find(|m| m.rank == 1 && !m.is_plan)
                .map(|m| m.id.clone())
        })
        .or_else(|| {
            modes
                .iter()
                .find(|m| m.rank <= 2 && !m.is_plan)
                .map(|m| m.id.clone())
        })
        .or_else(|| modes.first().map(|m| m.id.clone()));

    (modes, default_mode)
}

/// 在 `configOptions` 中定位 `category == "mode"` 或 `id == "mode"` 的配置项。
pub fn find_mode_config_option(result: &Value) -> Option<(String, Option<String>)> {
    let options = result.get("configOptions").and_then(Value::as_array)?;
    let opt = options
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("mode"))
        .or_else(|| {
            options
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("mode"))
        })?;
    let id = opt.get("id").and_then(Value::as_str)?.trim();
    if id.is_empty() {
        return None;
    }
    let current = opt
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    Some((id.to_string(), current))
}

/// 判断响应载荷是否携带标准 ACP `modes` 块。
pub fn has_native_modes_block(result: &Value) -> bool {
    result.get("modes").is_some_and(Value::is_object)
}

fn collect_option_choices(items: &[Value], out: &mut Vec<OptionChoice>) {
    for item in items {
        if let Some(nested) = item.get("options").and_then(Value::as_array) {
            collect_option_choices(nested, out);
            continue;
        }
        let Some(value) = item
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|c| c.value == value) {
            continue;
        }
        let label = item
            .get("name")
            .or_else(|| item.get("label"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(value)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(OptionChoice {
            value: value.to_string(),
            label,
            description,
            conflicts_with: Vec::new(),
        });
    }
}

/// 从 ACP `configOptions` 提取泛化选项描述符列表（排除 `model` 主模型项，保留思考等级、模式与扩展选项）。
pub fn extract_acp_options_from_config(result: &Value) -> Vec<OptionDescriptor> {
    let Some(cfg_opts) = result.get("configOptions").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for opt in cfg_opts {
        let Some(id) = opt
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let cat = opt.get("category").and_then(Value::as_str).unwrap_or("");
        if cat == "model" || id == "model" {
            continue;
        }
        let role = match cat {
            "thought_level" | "effort" | "reasoning" => OptionRole::Reasoning,
            "mode" => OptionRole::Mode,
            "speed" => OptionRole::Speed,
            _ if matches!(id, "effort" | "reasoning" | "thought_level") => OptionRole::Reasoning,
            _ if id == "mode" => OptionRole::Mode,
            _ => OptionRole::Other,
        };
        let label = opt
            .get("name")
            .or_else(|| opt.get("label"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let current_value = opt
            .get("currentValue")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut choices = Vec::new();
        if let Some(arr) = opt.get("options").and_then(Value::as_array) {
            collect_option_choices(arr, &mut choices);
        }
        let kind = if opt.get("type").and_then(Value::as_str) == Some("boolean") {
            OptionKind::Boolean
        } else {
            OptionKind::Select
        };
        out.push(OptionDescriptor {
            id: id.to_string(),
            label,
            kind,
            role,
            choices,
            current_value,
            idle_only: false,
        });
    }
    out
}

/// 从 ACP 模型条目提取上下文窗口大小（兼容驼峰、下划线及 `_meta` 多种字段路径）。
pub fn extract_context_window(item: &Value) -> u32 {
    item.get("contextWindow")
        .or_else(|| item.get("context_window"))
        .or_else(|| item.get("maxContextTokens"))
        .or_else(|| item.get("max_context_tokens"))
        .or_else(|| item.pointer("/_meta/totalContextTokens"))
        .or_else(|| item.pointer("/_meta/contextWindow"))
        .or_else(|| item.pointer("/_meta/context_window"))
        .or_else(|| item.pointer("/_meta/maxContextTokens"))
        .or_else(|| item.pointer("/_meta/max_context_tokens"))
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

/// 从 ACP `configOptions` 提取可挂载至 `ModelDescriptor.options` 的扩展选项
/// （排除 `model`、`mode` 与 `thought_level|effort|reasoning` 主控项）。
pub(crate) fn extract_model_extra_options_from_config(result: &Value) -> Vec<OptionDescriptor> {
    extract_acp_options_from_config(result)
        .into_iter()
        .filter(|opt| {
            if opt.id == "model"
                || matches!(opt.role, OptionRole::Mode | OptionRole::Reasoning)
            {
                return false;
            }
            match opt.kind {
                OptionKind::Boolean => true,
                OptionKind::Select => !opt.choices.is_empty(),
            }
        })
        .collect()
}

/// 递归收集 ACP `configOptions[].options`（兼容扁平数组与按供应商分组的嵌套 `options`）。
fn collect_acp_config_model_options(
    items: &[Value],
    current_value: Option<&str>,
    default_effort: Option<&str>,
    supported_efforts: &[String],
    out: &mut Vec<ModelDescriptor>,
) {
    for item in items {
        if let Some(nested) = item.get("options").and_then(Value::as_array) {
            collect_acp_config_model_options(
                nested,
                current_value,
                default_effort,
                supported_efforts,
                out,
            );
            continue;
        }
        let Some(id) = item
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|existing| existing.id == id) {
            continue;
        }
        let display_name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name,
            context_window: extract_context_window(item),
            description,
            is_default: current_value == Some(id),
            default_reasoning_effort: default_effort.map(ToString::to_string),
            supported_reasoning_efforts: supported_efforts.to_vec(),
            options: Vec::new(),
        });
    }
}

/// 从 ACP `initialize` 或 `session/new` 响应中的 `availableModels` 块解析模型列表。
pub(crate) fn parse_acp_available_models_block(block: &Value) -> Vec<ModelDescriptor> {
    let current_id = block
        .get("currentModelId")
        .or_else(|| block.get("current_model_id"))
        .and_then(Value::as_str)
        .map(str::trim);
    let Some(arr) = block
        .get("availableModels")
        .or_else(|| block.get("available_models"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(id) = item
            .get("modelId")
            .or_else(|| item.get("id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if out.iter().any(|existing: &ModelDescriptor| existing.id == id) {
            continue;
        }
        let display_name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(id)
            .to_string();
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let context_window = extract_context_window(item);
        let default_reasoning_effort = item
            .pointer("/_meta/reasoningEffort")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let mut supported_reasoning_efforts = Vec::new();
        if let Some(eff_arr) = item
            .pointer("/_meta/reasoningEfforts")
            .and_then(Value::as_array)
        {
            for eff in eff_arr {
                let val = eff
                    .get("value")
                    .or_else(|| eff.get("id"))
                    .and_then(Value::as_str)
                    .or_else(|| eff.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(v) = val {
                    if !supported_reasoning_efforts.iter().any(|e| e == v) {
                        supported_reasoning_efforts.push(v.to_string());
                    }
                }
            }
        }
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name,
            context_window,
            description,
            is_default: current_id == Some(id),
            default_reasoning_effort,
            supported_reasoning_efforts,
            options: Vec::new(),
        });
    }
    out
}

/// 从 ACP `session/new` 响应的 `configOptions` 解析模型列表与思考等级。
pub(crate) fn parse_acp_config_options_catalog(result: &Value) -> (Vec<ModelDescriptor>, bool) {
    let Some(cfg_opts) = result.get("configOptions").and_then(Value::as_array) else {
        return (Vec::new(), false);
    };
    let (default_effort, supported_efforts) = cfg_opts
        .iter()
        .find(|o| {
            matches!(
                o.get("category").and_then(Value::as_str),
                Some("thought_level" | "effort" | "reasoning")
            )
        })
        .or_else(|| {
            cfg_opts.iter().find(|o| {
                matches!(
                    o.get("id").and_then(Value::as_str),
                    Some("effort" | "reasoning" | "thought_level")
                )
            })
        })
        .map(|effort_opt| {
            let def = effort_opt
                .get("currentValue")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let mut vals = Vec::new();
            if let Some(arr) = effort_opt.get("options").and_then(Value::as_array) {
                for item in arr {
                    if let Some(v) = item
                        .get("value")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !vals.iter().any(|e| e == v) {
                            vals.push(v.to_string());
                        }
                    }
                }
            }
            (def, vals)
        })
        .unwrap_or((None, Vec::new()));

    let Some(model_opt) = cfg_opts
        .iter()
        .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
        .or_else(|| {
            cfg_opts
                .iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
        })
    else {
        return (Vec::new(), !supported_efforts.is_empty());
    };
    let current_val = model_opt
        .get("currentValue")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(options) = model_opt.get("options").and_then(Value::as_array) else {
        return (Vec::new(), !supported_efforts.is_empty());
    };
    let mut models = Vec::new();
    collect_acp_config_model_options(
        options,
        current_val,
        default_effort.as_deref(),
        &supported_efforts,
        &mut models,
    );
    (models, !supported_efforts.is_empty())
}

/// 将 ACP `session/request_permission` 参数解析为标准 `PermissionRequestEvent`。
pub fn extract_acp_permission_request(
    request_id: String,
    turn_id: String,
    subagent_id: Option<String>,
    params: &Value,
) -> PermissionRequestEvent {
    let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
    let raw_title = tool_call
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let raw_name = tool_call
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let raw_kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let tool_name = if !raw_name.is_empty() {
        raw_name.to_string()
    } else if !raw_title.is_empty() {
        raw_title.to_string()
    } else if !raw_kind.is_empty() {
        raw_kind.to_string()
    } else {
        "tool".to_string()
    };
    let tool_kind = if !raw_kind.is_empty() {
        raw_kind.to_string()
    } else {
        "other".to_string()
    };
    let title = if !raw_title.is_empty() {
        raw_title.to_string()
    } else {
        tool_name.clone()
    };

    let raw_input = tool_call
        .get("rawInput")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let arguments_json = raw_input.to_string();

    let mut target_paths = Vec::new();
    let mut push_path = |p: &str| {
        let trimmed = p.trim();
        if !trimmed.is_empty() && !target_paths.iter().any(|x| x == trimmed) {
            target_paths.push(trimmed.to_string());
        }
    };
    if let Some(locs) = tool_call.get("locations").and_then(Value::as_array) {
        for loc in locs {
            if let Some(p) = loc.get("path").and_then(Value::as_str) {
                push_path(p);
            }
        }
    }
    if let Some(obj) = raw_input.as_object() {
        for key in [
            "path",
            "file_path",
            "filePath",
            "target_path",
            "targetPath",
            "file",
        ] {
            if let Some(p) = obj.get(key).and_then(Value::as_str) {
                push_path(p);
            }
        }
    }

    let is_exec = raw_kind.eq_ignore_ascii_case("execute")
        || matches!(
            tool_name.to_ascii_lowercase().as_str(),
            "bash" | "sh" | "zsh" | "shell" | "terminal" | "execute" | "run_command"
        );
    let command = if is_exec {
        extract_acp_shell_command(&raw_input, raw_title)
    } else {
        raw_input.as_object().and_then(|obj| {
            ["command", "cmd", "script", "CommandLine"]
                .iter()
                .find_map(|k| {
                    obj.get(*k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
        })
    };

    let plan_markdown = params
        .get("planMarkdown")
        .or_else(|| raw_input.get("plan"))
        .or_else(|| raw_input.get("plan_markdown"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let native_options_json = params
        .get("options")
        .map(|v| v.to_string())
        .unwrap_or_else(|| "[]".to_string());

    PermissionRequestEvent {
        request_id,
        turn_id,
        subagent_id,
        tool_name,
        tool_kind,
        title,
        arguments_json,
        target_paths,
        command,
        plan_markdown,
        native_options_json,
    }
}

/// 判断候选项是否属于会持久写脏外部 CLI 全局配置的 `*_always` 类别。
fn is_persistent_always_option(kind: &str, option_id: &str) -> bool {
    let k = kind.to_ascii_lowercase();
    let o = option_id.to_ascii_lowercase();
    k == "allow_always" || k == "reject_always" || k.contains("always") || o.contains("always")
}

/// 按零污染原则将用户 `PermissionReply` 翻译为 ACP `session/request_permission` JSON-RPC `result` 载荷。
/// - `AllowOnce` / `AllowSession`：始终优先匹配 `kind == "allow_once"`，严禁选择会写脏外部全局配置的 `allow_always`；
/// - `Deny`：优先匹配 `kind == "reject_once"`（禁选 `reject_always`），缺省退回 `cancelled`，并通过 `_meta.feedback` 透传纠偏意见；
/// - `Cancel`：返回 `{ "outcome": { "outcome": "cancelled" } }`。
pub fn build_acp_permission_result(reply: &PermissionReply, options: &[Value]) -> Value {
    match reply.decision {
        PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession => {
            let pick = options
                .iter()
                .find_map(|opt| {
                    let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
                    let oid = opt.get("optionId").and_then(Value::as_str).unwrap_or("");
                    (kind == "allow_once" && !oid.is_empty()).then(|| oid.to_string())
                })
                .or_else(|| {
                    options.iter().find_map(|opt| {
                        let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
                        let oid = opt.get("optionId").and_then(Value::as_str).unwrap_or("");
                        (kind.starts_with("allow")
                            && !oid.is_empty()
                            && !is_persistent_always_option(kind, oid))
                        .then(|| oid.to_string())
                    })
                })
                .unwrap_or_else(|| "allow_once".to_string());
            json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": pick,
                }
            })
        }
        PermissionReplyDecision::Deny => {
            let pick = options
                .iter()
                .find_map(|opt| {
                    let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
                    let oid = opt.get("optionId").and_then(Value::as_str).unwrap_or("");
                    (kind == "reject_once" && !oid.is_empty()).then(|| oid.to_string())
                })
                .or_else(|| {
                    options.iter().find_map(|opt| {
                        let kind = opt.get("kind").and_then(Value::as_str).unwrap_or("");
                        let oid = opt.get("optionId").and_then(Value::as_str).unwrap_or("");
                        (kind.starts_with("reject")
                            && !oid.is_empty()
                            && !is_persistent_always_option(kind, oid))
                        .then(|| oid.to_string())
                    })
                });
            let outcome = match pick {
                Some(oid) => json!({ "outcome": "selected", "optionId": oid }),
                None => json!({ "outcome": "cancelled" }),
            };
            if let Some(fb) = reply
                .feedback
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                json!({
                    "outcome": outcome,
                    "_meta": { "feedback": fb },
                })
            } else {
                json!({ "outcome": outcome })
            }
        }
        PermissionReplyDecision::Cancel => {
            json!({ "outcome": { "outcome": "cancelled" } })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_pollution_permission_reply_never_picks_allow_always() {
        let only_always = vec![json!({ "optionId": "always_ok", "kind": "allow_always" })];
        let res = build_acp_permission_result(
            &PermissionReply {
                decision: PermissionReplyDecision::AllowSession,
                feedback: None,
                updated_input_json: None,
            },
            &only_always,
        );
        assert_eq!(res["outcome"]["optionId"], "allow_once");

        let mixed = vec![
            json!({ "optionId": "always_ok", "kind": "allow_always" }),
            json!({ "optionId": "once_ok", "kind": "allow_once" }),
        ];
        let res2 = build_acp_permission_result(
            &PermissionReply {
                decision: PermissionReplyDecision::AllowSession,
                feedback: None,
                updated_input_json: None,
            },
            &mixed,
        );
        assert_eq!(res2["outcome"]["optionId"], "once_ok");
    }

    #[test]
    fn infer_rank_distinguishes_auto_edit_from_auto_and_plan() {
        assert_eq!(infer_permission_mode_rank("plan", "Plan"), (1, true));
        assert_eq!(infer_permission_mode_rank("default", "Default"), (1, false));
        assert_eq!(
            infer_permission_mode_rank("acceptEdits", "Accept Edits"),
            (2, false)
        );
        assert_eq!(
            infer_permission_mode_rank("accept_edits", "accept_edits"),
            (2, false)
        );
        assert_eq!(
            infer_permission_mode_rank("auto-edit", "Auto Edit"),
            (2, false)
        );
        assert_eq!(
            infer_permission_mode_rank("auto_edit", "autoedit"),
            (2, false)
        );
        assert_eq!(
            infer_permission_mode_rank("workspace_write", "Workspace Write"),
            (2, false)
        );
        assert_eq!(
            infer_permission_mode_rank("workspacewrite", "workspacewrite"),
            (2, false)
        );
        assert_eq!(infer_permission_mode_rank("auto-low", "Auto Low"), (2, false));
        assert_eq!(
            infer_permission_mode_rank("auto-medium", "Auto Medium"),
            (2, false)
        );
        assert_eq!(infer_permission_mode_rank("auto", "Auto"), (3, false));
        assert_eq!(
            infer_permission_mode_rank("dangerously-skip-permissions", "Skip"),
            (4, false)
        );
        assert_eq!(infer_permission_mode_rank("unknown-custom", "Custom"), (1, false));
    }

    #[test]
    fn infer_rank_is_fail_closed_for_conservative_and_broad_labels() {
        for (id, label) in [
            ("ask-before-edit", "Ask Before Edit"),
            ("review-code", "Read-only Code Review"),
            ("ask-agent", "Ask Agent"),
            ("dontAsk", "Don't Ask"),
            ("dont-ask", "Dont Ask"),
            ("spec", "Spec Mode"),
            ("safe", "Safe"),
            ("strict", "Strict"),
            ("normal", "Normal"),
            ("edit", "Edit"),
            ("code", "Code"),
            ("build", "Build"),
            ("agent", "Agent"),
        ] {
            assert_eq!(
                infer_permission_mode_rank(id, label),
                (1, false),
                "模式 `{id}` ({label}) 必须按 fail-closed 收敛为 rank=1"
            );
        }
    }
}

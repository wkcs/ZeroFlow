//! CodeBuddy 原生权限模式声明与解析、硬性 `tool_policy` 前置拦截及零污染双向 `control_request`/`control_response` 编解码。

use std::collections::BTreeSet;

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::types::{
    PermissionEnforcement, PermissionModeDescriptor, PermissionReply, PermissionReplyDecision,
    PermissionRequestEvent, ToolPolicySpec,
};
use zf_runtime_kit::acp_modes::infer_permission_mode_rank;

pub const CODEBUDDY_MODE_DEFAULT: &str = "default";
pub const CODEBUDDY_MODE_ACCEPT_EDITS: &str = "acceptEdits";
pub const CODEBUDDY_MODE_PLAN: &str = "plan";
pub const CODEBUDDY_MODE_BYPASS: &str = "bypassPermissions";

/// 构造 CodeBuddy 单个原生权限模式描述符（保留原厂名称，底层由原生模式 + ZeroFlow 网关双层护航）。
pub fn codebuddy_native_mode_descriptor(id: &str) -> PermissionModeDescriptor {
    match id {
        CODEBUDDY_MODE_DEFAULT => PermissionModeDescriptor {
            id: CODEBUDDY_MODE_DEFAULT.into(),
            label: "Default".into(),
            description: None,
            rank: 1,
            is_plan: false,
            enforcement: PermissionEnforcement::Hybrid,
            requires_restart: false,
        },
        CODEBUDDY_MODE_ACCEPT_EDITS => PermissionModeDescriptor {
            id: CODEBUDDY_MODE_ACCEPT_EDITS.into(),
            label: "Accept Edits".into(),
            description: None,
            rank: 2,
            is_plan: false,
            enforcement: PermissionEnforcement::Hybrid,
            requires_restart: false,
        },
        CODEBUDDY_MODE_PLAN => PermissionModeDescriptor {
            id: CODEBUDDY_MODE_PLAN.into(),
            label: "Plan".into(),
            description: None,
            rank: 1,
            is_plan: true,
            enforcement: PermissionEnforcement::Hybrid,
            requires_restart: false,
        },
        CODEBUDDY_MODE_BYPASS => PermissionModeDescriptor {
            id: CODEBUDDY_MODE_BYPASS.into(),
            label: "Bypass Permissions".into(),
            description: None,
            rank: 4,
            is_plan: false,
            enforcement: PermissionEnforcement::Hybrid,
            requires_restart: false,
        },
        "auto" => PermissionModeDescriptor {
            id: "auto".into(),
            label: "Auto".into(),
            description: None,
            rank: 3,
            is_plan: false,
            enforcement: PermissionEnforcement::Hybrid,
            requires_restart: false,
        },
        "dontAsk" => PermissionModeDescriptor {
            id: "dontAsk".into(),
            label: "Don't Ask".into(),
            description: None,
            rank: 1,
            is_plan: false,
            enforcement: PermissionEnforcement::Hybrid,
            requires_restart: false,
        },
        other => {
            let (rank, is_plan) = infer_permission_mode_rank(other, other);
            PermissionModeDescriptor {
                id: other.to_string(),
                label: other.to_string(),
                description: None,
                rank,
                is_plan,
                enforcement: PermissionEnforcement::Hybrid,
                requires_restart: false,
            }
        }
    }
}

/// CodeBuddy 默认暴露的 4 档原生权限模式（`default` / `acceptEdits` / `plan` / `bypassPermissions`），
/// 默认安全模式固定为 `"default"`（绝不默认使用 `bypassPermissions`）。
pub fn default_codebuddy_permission_modes() -> (Vec<PermissionModeDescriptor>, Option<String>) {
    let modes = vec![
        codebuddy_native_mode_descriptor(CODEBUDDY_MODE_DEFAULT),
        codebuddy_native_mode_descriptor(CODEBUDDY_MODE_ACCEPT_EDITS),
        codebuddy_native_mode_descriptor(CODEBUDDY_MODE_PLAN),
        codebuddy_native_mode_descriptor(CODEBUDDY_MODE_BYPASS),
    ];
    (modes, Some(CODEBUDDY_MODE_DEFAULT.into()))
}

/// 从 `codebuddy --help` 文本中被动解析 `--permission-mode` 支持的原生选项；
/// 若未匹配到有效列表则回退至标准 4 档原生模式。
pub fn parse_codebuddy_permission_modes_from_help(
    help_text: &str,
) -> (Vec<PermissionModeDescriptor>, Option<String>) {
    let Some(line) = help_text.lines().find(|l| l.contains("--permission-mode")) else {
        return default_codebuddy_permission_modes();
    };
    let Some(idx) = line.find("Choices:") else {
        return default_codebuddy_permission_modes();
    };
    let after = &line[idx + "Choices:".len()..];
    let slice = after.split('.').next().unwrap_or(after);

    let mut seen = BTreeSet::new();
    let mut parsed = Vec::new();
    for token in slice.split(',') {
        let id = token
            .trim()
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | '.'));
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            continue;
        }
        if seen.insert(id.to_string()) {
            parsed.push(codebuddy_native_mode_descriptor(id));
        }
    }

    if parsed.is_empty() {
        return default_codebuddy_permission_modes();
    }

    if !parsed.iter().any(|m| m.id == CODEBUDDY_MODE_DEFAULT) {
        parsed.insert(0, codebuddy_native_mode_descriptor(CODEBUDDY_MODE_DEFAULT));
    }

    // 保持常见排序：default -> acceptEdits -> plan -> auto -> bypassPermissions -> 其余原生项
    parsed.sort_by_key(|m| match m.id.as_str() {
        CODEBUDDY_MODE_DEFAULT => 0,
        CODEBUDDY_MODE_ACCEPT_EDITS => 1,
        CODEBUDDY_MODE_PLAN => 2,
        "auto" => 3,
        CODEBUDDY_MODE_BYPASS => 4,
        _ => 10,
    });

    (parsed, Some(CODEBUDDY_MODE_DEFAULT.into()))
}

fn is_shell_tool_name(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "bash" | "powershell" | "shell" | "sh" | "zsh" | "cmd" | "terminal" | "execute" | "run_command"
    )
}

fn is_file_write_tool_name(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "write_file"
            | "edit_file"
            | "replace_file_content"
            | "apply_patch"
            | "create_file"
            | "delete_file"
    )
}

fn classify_tool_kind(tool_name: &str) -> &'static str {
    let lower = tool_name.trim().to_ascii_lowercase();
    if lower == "exitplanmode" || lower == "enterplanmode" {
        "plan"
    } else if is_shell_tool_name(&lower) {
        "execute"
    } else if is_file_write_tool_name(&lower) {
        "edit"
    } else if matches!(
        lower.as_str(),
        "read" | "read_file" | "glob" | "grep" | "ls" | "list_dir"
    ) {
        "read"
    } else if matches!(lower.as_str(), "webfetch" | "websearch") {
        "network"
    } else if zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS
        .iter()
        .any(|t| t.eq_ignore_ascii_case(&lower))
    {
        "subagent"
    } else {
        "other"
    }
}

fn extract_command_from_input(input: &Value) -> Option<String> {
    let obj = input.as_object()?;
    for key in ["command", "cmd", "script", "CommandLine"] {
        if let Some(s) = obj
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

fn extract_target_paths(input: &Value, blocked_path: Option<&str>) -> Vec<String> {
    let mut paths = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !paths.iter().any(|p| p == trimmed) {
            paths.push(trimmed.to_string());
        }
    };
    if let Some(bp) = blocked_path {
        push(bp);
    }
    if let Some(obj) = input.as_object() {
        for key in [
            "file_path",
            "path",
            "target_file",
            "target_path",
            "filePath",
            "targetPath",
            "notebook_path",
            "new_path",
            "old_path",
            "file",
        ] {
            if let Some(s) = obj.get(key).and_then(Value::as_str) {
                push(s);
            }
        }
    }
    paths
}

fn extract_plan_markdown(request: &Value, tool_input: &Value) -> Option<String> {
    for candidate in [
        tool_input.get("plan"),
        tool_input.get("plan_markdown"),
        tool_input.get("planMarkdown"),
        tool_input.get("markdown"),
        tool_input.get("content"),
        request.get("plan_markdown"),
        request.get("plan"),
    ] {
        if let Some(s) = candidate
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.to_string());
        }
    }
    None
}

/// 在发射 `PermissionRequested` 前执行硬性 `tool_policy` 拒绝检查（fail-closed，零盲放）。
pub fn check_tool_policy_hard_deny(
    tool_name: &str,
    tool_input: &Value,
    policy: &ToolPolicySpec,
) -> Option<String> {
    let name = tool_name.trim();
    if policy
        .disallowed_tools
        .iter()
        .any(|d| !d.trim().is_empty() && d.trim().eq_ignore_ascii_case(name))
    {
        return Some(format!("工具 `{name}` 已被 tool_policy 显式禁用"));
    }

    if !policy.allow_file_write && is_file_write_tool_name(name) {
        return Some("工具策略禁止文件写入或修改".to_string());
    }

    if !policy.allow_shell && is_shell_tool_name(name) {
        let zf_bin_trimmed = policy.zf_bin_path.trim();
        let zf_bin_opt = (!zf_bin_trimmed.is_empty()).then_some(zf_bin_trimmed);
        let allowed_zf_only = extract_command_from_input(tool_input).is_some_and(|cmd| {
            zf_contracts::hook_rules::shell_is_zf_only_command(&cmd, zf_bin_opt)
        });
        if !allowed_zf_only {
            return Some("工具策略禁止执行非 zf Shell 命令".to_string());
        }
    }

    None
}

/// 将 CodeBuddy `control_request` 解析为标准 `PermissionRequestEvent`。
pub fn build_permission_request_event(
    request_id: String,
    turn_id: String,
    subagent_id: Option<String>,
    tool_name: &str,
    request: &Value,
    tool_input: &Value,
    suggestions: &[Value],
) -> PermissionRequestEvent {
    let tool_kind = classify_tool_kind(tool_name).to_string();
    let blocked_path = request.get("blocked_path").and_then(Value::as_str);
    let target_paths = extract_target_paths(tool_input, blocked_path);
    let command = extract_command_from_input(tool_input);
    let plan_markdown = if tool_name.eq_ignore_ascii_case("ExitPlanMode") {
        extract_plan_markdown(request, tool_input)
    } else {
        None
    };

    let title = tool_input
        .get("description")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            command
                .as_deref()
                .map(|c| format!("{tool_name}: {}", c.chars().take(80).collect::<String>()))
        })
        .or_else(|| target_paths.first().map(|p| format!("{tool_name}: {p}")))
        .unwrap_or_else(|| tool_name.to_string());

    PermissionRequestEvent {
        request_id,
        turn_id,
        subagent_id,
        tool_name: tool_name.to_string(),
        tool_kind,
        title,
        arguments_json: tool_input.to_string(),
        target_paths,
        command,
        plan_markdown,
        native_options_json: Value::Array(suggestions.to_vec()).to_string(),
    }
}

/// 递归将 `updatedPermissions` 中所有 `destination` 强改写为 `"session"`，防止污染外部配置。
pub fn rewrite_permissions_to_session_only(suggestions: &[Value], tool_name: &str) -> Vec<Value> {
    fn enforce_session_dest(val: &mut Value) {
        match val {
            Value::Object(map) => {
                if map.contains_key("destination")
                    || map.contains_key("type")
                    || map.contains_key("rules")
                {
                    map.insert("destination".into(), Value::String("session".into()));
                }
                for (k, v) in map.iter_mut() {
                    if k != "destination" {
                        enforce_session_dest(v);
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    enforce_session_dest(item);
                }
            }
            _ => {}
        }
    }

    if suggestions.is_empty() {
        if tool_name.eq_ignore_ascii_case("ExitPlanMode") || tool_name.trim().is_empty() {
            return Vec::new();
        }
        return vec![json!({
            "type": "addRules",
            "rules": [{ "toolName": tool_name }],
            "behavior": "allow",
            "destination": "session"
        })];
    }

    suggestions
        .iter()
        .cloned()
        .map(|mut item| {
            enforce_session_dest(&mut item);
            if let Some(obj) = item.as_object_mut() {
                obj.insert("destination".into(), Value::String("session".into()));
            }
            item
        })
        .collect()
}

/// 校验审批回包中的 `updated_input_json`；空串或 `None` 返回 `Ok(None)`，非法 JSON 或非对象返回错误（fail-closed）。
pub fn validate_updated_input_json(
    updated_input_json: Option<&str>,
) -> Result<Option<Value>, String> {
    let Some(raw) = updated_input_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let parsed = serde_json::from_str::<Value>(raw)
        .map_err(|_| "updated_input_json 不是合法 JSON".to_string())?;
    if !parsed.is_object() {
        return Err("updated_input_json 不是合法 JSON（需为对象）".to_string());
    }
    Ok(Some(parsed))
}

/// 构造回传给 CodeBuddy CLI 的零污染 `control_response`（含 fail-closed `updated_input_json` 校验）。
pub fn build_codebuddy_permission_control_response(
    cli_request_id: &str,
    tool_name: &str,
    original_input: &Value,
    suggestions: &[Value],
    reply: &PermissionReply,
) -> Value {
    let inner = match reply.decision {
        PermissionReplyDecision::AllowOnce => {
            let resolved_input = match validate_updated_input_json(reply.updated_input_json.as_deref()) {
                Ok(Some(v)) => v,
                Ok(None) => original_input.clone(),
                Err(err) => return build_deny_control_response(cli_request_id, &err, false),
            };
            json!({
                "behavior": "allow",
                "updatedInput": resolved_input,
            })
        }
        PermissionReplyDecision::AllowSession => {
            let resolved_input = match validate_updated_input_json(reply.updated_input_json.as_deref()) {
                Ok(Some(v)) => v,
                Ok(None) => original_input.clone(),
                Err(err) => return build_deny_control_response(cli_request_id, &err, false),
            };
            let updated_perms = rewrite_permissions_to_session_only(suggestions, tool_name);
            let mut obj = json!({
                "behavior": "allow",
                "updatedInput": resolved_input,
            });
            if !updated_perms.is_empty() {
                obj["updatedPermissions"] = Value::Array(updated_perms);
            }
            obj
        }
        PermissionReplyDecision::Deny => {
            let msg = match reply
                .feedback
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(fb) => format!("用户拒绝执行 `{tool_name}`：{fb}"),
                None => format!("用户拒绝执行 `{tool_name}`"),
            };
            json!({
                "behavior": "deny",
                "message": msg,
                "interrupt": false,
            })
        }
        PermissionReplyDecision::Cancel => json!({
            "behavior": "deny",
            "message": "权限审批已取消",
            "interrupt": true,
        }),
    };

    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": cli_request_id,
            "response": inner,
        }
    })
}

pub fn build_user_input_control_response(
    cli_request_id: &str,
    original_input: &Value,
    answers_json: &str,
) -> Value {
    let parsed_answers =
        serde_json::from_str::<Value>(answers_json).unwrap_or_else(|_| json!({ "raw": answers_json }));
    let mut updated = original_input.clone();
    if !updated.is_object() {
        updated = json!({});
    }
    if let Some(obj) = updated.as_object_mut() {
        if let Some(ans_field) = parsed_answers.get("answers") {
            obj.insert("answers".into(), ans_field.clone());
        } else {
            obj.insert("answers".into(), parsed_answers);
        }
    }
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": cli_request_id,
            "response": {
                "behavior": "allow",
                "updatedInput": updated,
            }
        }
    })
}

pub fn build_deny_control_response(cli_request_id: &str, message: &str, interrupt: bool) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": cli_request_id,
            "response": {
                "behavior": "deny",
                "message": message,
                "interrupt": interrupt,
            }
        }
    })
}

pub fn build_error_control_response(cli_request_id: &str, error_msg: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": cli_request_id,
            "error": error_msg,
        }
    })
}

//! Claude Code 原生权限模式探测、阶梯热切排序、硬策略前置拦截与零污染双向 `control_request`/`control_response` 编解码。

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::types::{
    EnvPair, PermissionEnforcement, PermissionModeDescriptor, PermissionReply,
    PermissionReplyDecision, PermissionRequestEvent, ToolPolicySpec,
};
use zf_runtime_kit::acp_modes::infer_permission_mode_rank;

/// Claude Code 原生权限模式常量（严格保留原厂 ID，绝不捏造改名）。
pub const CLAUDE_MODE_DEFAULT: &str = "default";
pub const CLAUDE_MODE_ACCEPT_EDITS: &str = "acceptEdits";
pub const CLAUDE_MODE_PLAN: &str = "plan";
pub const CLAUDE_MODE_AUTO: &str = "auto";
pub const CLAUDE_MODE_BYPASS: &str = "bypassPermissions";

/// 判断当前进程是否以 root（`euid == 0`）运行。
pub fn current_process_is_root_uid() -> bool {
    #[cfg(unix)]
    {
        extern "C" {
            fn geteuid() -> u32;
        }
        unsafe { geteuid() == 0 }
    }
    #[cfg(not(unix))]
    {
        false
    }
}

/// 检查环境变量列表（或当前进程环境）是否显式声明 `IS_SANDBOX=1`。
pub fn has_is_sandbox_enabled(env: &[EnvPair]) -> bool {
    if let Some(kv) = env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("IS_SANDBOX"))
    {
        return matches!(
            kv.value.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        );
    }
    std::env::var("IS_SANDBOX").ok().is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes"
        )
    })
}

/// 构造 Claude Code 单个原生权限模式描述符。
pub fn claude_native_mode_descriptor(id: &str) -> PermissionModeDescriptor {
    match id {
        CLAUDE_MODE_DEFAULT => PermissionModeDescriptor {
            id: CLAUDE_MODE_DEFAULT.into(),
            label: "Default".into(),
            description: None,
            rank: 1,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        CLAUDE_MODE_ACCEPT_EDITS => PermissionModeDescriptor {
            id: CLAUDE_MODE_ACCEPT_EDITS.into(),
            label: "Accept Edits".into(),
            description: None,
            rank: 2,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        CLAUDE_MODE_PLAN => PermissionModeDescriptor {
            id: CLAUDE_MODE_PLAN.into(),
            label: "Plan".into(),
            description: None,
            rank: 1,
            is_plan: true,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        CLAUDE_MODE_AUTO => PermissionModeDescriptor {
            id: CLAUDE_MODE_AUTO.into(),
            label: "Auto".into(),
            description: None,
            rank: 3,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        CLAUDE_MODE_BYPASS => PermissionModeDescriptor {
            id: CLAUDE_MODE_BYPASS.into(),
            label: "Bypass Permissions".into(),
            description: None,
            rank: 4,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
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
                enforcement: PermissionEnforcement::Native,
                requires_restart: false,
            }
        }
    }
}

/// 读取用户或组织级 Claude `settings.json`（只读，绝不修改原文件）。
pub fn read_claude_settings_value(env: &[EnvPair]) -> Option<Value> {
    let dir = env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("CLAUDE_CONFIG_DIR") && !kv.value.trim().is_empty())
        .map(|kv| PathBuf::from(kv.value.trim()))
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from))
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| PathBuf::from(h).join(".claude"))
        })?;
    let raw = std::fs::read_to_string(dir.join("settings.json")).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

pub(crate) fn is_disable_setting(val: Option<&Value>) -> bool {
    match val {
        Some(Value::String(s)) => matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "disable" | "disabled" | "true" | "on" | "1"
        ),
        Some(Value::Bool(b)) => *b,
        _ => false,
    }
}

/// 判断组织策略、用户设置或 `initialize` 响应是否禁用了 `bypassPermissions`。
fn is_bypass_disabled(init_payload: Option<&Value>, settings: Option<&Value>) -> bool {
    let settings_disabled = settings.is_some_and(|s| {
        is_disable_setting(s.get("disableBypassPermissionsMode"))
            || is_disable_setting(s.pointer("/permissions/disableBypassPermissionsMode"))
            || s.get("allowBypassPermissions").and_then(Value::as_bool) == Some(false)
    });
    let init_disabled = init_payload.is_some_and(|p| {
        is_disable_setting(p.get("disableBypassPermissionsMode"))
            || p.get("bypassPermissionsDisabled").and_then(Value::as_bool) == Some(true)
            || p.get("allowBypassPermissions").and_then(Value::as_bool) == Some(false)
    });
    settings_disabled || init_disabled
}

/// 判断组织策略、用户设置或 `initialize` 响应是否禁用了 `auto`。
fn is_auto_disabled(init_payload: Option<&Value>, settings: Option<&Value>) -> bool {
    let settings_disabled = settings.is_some_and(|s| {
        is_disable_setting(s.get("disableAutoMode"))
            || is_disable_setting(s.pointer("/permissions/disableAutoMode"))
            || s.get("autoModeEnabled").and_then(Value::as_bool) == Some(false)
            || s.pointer("/permissions/autoModeEnabled")
                .and_then(Value::as_bool)
                == Some(false)
    });
    let init_disabled = init_payload.is_some_and(|p| {
        is_disable_setting(p.get("disableAutoMode"))
            || p.get("autoModeDisabled").and_then(Value::as_bool) == Some(true)
            || p.get("autoModeAvailable").and_then(Value::as_bool) == Some(false)
            || p.get("autoModeEnabled").and_then(Value::as_bool) == Some(false)
    });
    settings_disabled || init_disabled
}

/// 从 `initialize` 响应中提取可选的显式原生权限模式列表。
fn extract_init_permission_modes(init_payload: &Value) -> Vec<PermissionModeDescriptor> {
    let raw_list = init_payload
        .get("availablePermissionModes")
        .or_else(|| init_payload.get("available_permission_modes"))
        .or_else(|| init_payload.get("permissionModes"))
        .or_else(|| init_payload.get("permission_modes"))
        .and_then(Value::as_array);
    let Some(arr) = raw_list else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in arr {
        let (id_opt, label_opt, desc_opt) = match item {
            Value::String(s) => (Some(s.trim()), None, None),
            Value::Object(obj) => {
                let id = obj
                    .get("id")
                    .or_else(|| obj.get("mode"))
                    .or_else(|| obj.get("value"))
                    .and_then(Value::as_str)
                    .map(str::trim);
                let label = obj
                    .get("label")
                    .or_else(|| obj.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let desc = obj
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                (id, label, desc)
            }
            _ => (None, None, None),
        };
        let Some(id) = id_opt.filter(|s| !s.is_empty()) else {
            continue;
        };
        // Claude CLI 将 `manual` 视作 `default` 的同义别称，归一化避免重复
        let canonical_id = if id == "manual" { CLAUDE_MODE_DEFAULT } else { id };
        if !seen.insert(canonical_id.to_string()) {
            continue;
        }
        let mut desc = claude_native_mode_descriptor(canonical_id);
        if let Some(lbl) = label_opt {
            if canonical_id == id {
                desc.label = lbl.to_string();
            }
        }
        if desc_opt.is_some() {
            desc.description = desc_opt;
        }
        out.push(desc);
    }
    out
}

/// 动态解析当前环境下 Claude Code 真实可用的原生权限模式列表与安全默认模式。
///
/// 规则：
/// 1. 保留原厂 ID 与展示名（`default`/`acceptEdits`/`plan`/`auto`/`bypassPermissions`）；
/// 2. 当 `is_root_uid && !IS_SANDBOX=1` 或组织策略禁用时过滤 `bypassPermissions`；
/// 3. 当组织策略/`initialize` 禁用或显式列表省略时过滤 `auto`；
/// 4. 默认权限模式始终收敛为安全的 `"default"`（绝不默认选 rank 4）。
pub fn resolve_claude_permission_modes(
    init_payload: Option<&Value>,
    settings: Option<&Value>,
    env: &[EnvPair],
    is_root_uid: bool,
) -> (Vec<PermissionModeDescriptor>, Option<String>) {
    let from_init = init_payload
        .map(extract_init_permission_modes)
        .unwrap_or_default();

    let mut modes = if !from_init.is_empty() {
        from_init
    } else {
        vec![
            claude_native_mode_descriptor(CLAUDE_MODE_DEFAULT),
            claude_native_mode_descriptor(CLAUDE_MODE_ACCEPT_EDITS),
            claude_native_mode_descriptor(CLAUDE_MODE_PLAN),
            claude_native_mode_descriptor(CLAUDE_MODE_AUTO),
            claude_native_mode_descriptor(CLAUDE_MODE_BYPASS),
        ]
    };

    // 始终保障 `default` 存在，作为 fail-closed 锚点
    if !modes.iter().any(|m| m.id == CLAUDE_MODE_DEFAULT) {
        modes.insert(0, claude_native_mode_descriptor(CLAUDE_MODE_DEFAULT));
    }

    let bypass_blocked =
        (is_root_uid && !has_is_sandbox_enabled(env)) || is_bypass_disabled(init_payload, settings);
    if bypass_blocked {
        modes.retain(|m| m.id != CLAUDE_MODE_BYPASS);
    }

    let auto_blocked = is_auto_disabled(init_payload, settings);
    if auto_blocked {
        modes.retain(|m| m.id != CLAUDE_MODE_AUTO);
    }

    let default_mode = modes
        .iter()
        .find(|m| m.id == CLAUDE_MODE_DEFAULT)
        .or_else(|| modes.iter().find(|m| m.rank == 1 && !m.is_plan))
        .or_else(|| modes.first())
        .map(|m| m.id.clone());

    (modes, default_mode)
}

/// 为权限模式热切构建阶梯尝试序列：优先尝试目标模式；若被策略拒绝，按严格更低安全秩向下收敛，
/// 避免直接失败或状态失配。
pub fn build_permission_mode_ladder(
    requested: &str,
    available_modes: &[PermissionModeDescriptor],
) -> Vec<String> {
    let target = requested.trim();
    if target.is_empty() {
        return Vec::new();
    }
    let req_desc = available_modes
        .iter()
        .find(|m| m.id == target)
        .cloned()
        .unwrap_or_else(|| claude_native_mode_descriptor(target));

    let mut ladder = vec![target.to_string()];
    if req_desc.is_plan || req_desc.rank <= 1 {
        if target != CLAUDE_MODE_DEFAULT {
            ladder.push(CLAUDE_MODE_DEFAULT.to_string());
        }
        return ladder;
    }

    let mut lower: Vec<&PermissionModeDescriptor> = available_modes
        .iter()
        .filter(|m| !m.is_plan && m.id != target && m.rank < req_desc.rank)
        .collect();
    lower.sort_by(|a, b| b.rank.cmp(&a.rank));
    for m in lower {
        if !ladder.iter().any(|x| x == &m.id) {
            ladder.push(m.id.clone());
        }
    }
    if !ladder.iter().any(|x| x == CLAUDE_MODE_DEFAULT) {
        ladder.push(CLAUDE_MODE_DEFAULT.to_string());
    }
    ladder
}

/// 判断工具名是否属于 Shell 命令执行类工具。
pub fn is_shell_tool_name(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "bash" | "powershell" | "shell" | "sh" | "zsh" | "cmd" | "terminal" | "execute" | "run_command"
    )
}

/// 判断工具名是否属于文件写入/修改类工具。
pub fn is_file_write_tool_name(tool_name: &str) -> bool {
    matches!(
        tool_name.trim().to_ascii_lowercase().as_str(),
        "edit"
            | "write"
            | "multiedit"
            | "notebookedit"
            | "write_file"
            | "edit_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "apply_patch"
            | "create_file"
            | "delete_file"
    )
}

/// 分类工具类型为前端与 `PermissionGateway` 统一使用的 `tool_kind`。
pub fn classify_tool_kind(tool_name: &str) -> &'static str {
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

/// 从工具入参 JSON 中提取命令行字符串。
pub fn extract_command_from_input(input: &Value) -> Option<String> {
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

/// 从工具入参 JSON 与可选 `blocked_path` 中提取全部去重后的目标路径。
pub fn extract_target_paths(input: &Value, blocked_path: Option<&str>) -> Vec<String> {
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

/// 在发射 `PermissionRequested` / `UserInputRequested` 前执行硬性 `tool_policy` 拒绝检查（fail-closed）。
/// 命中返回拒绝理由，未命中返回 `None`。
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

/// 从 `ExitPlanMode` 请求中提取计划 Markdown 正文。
pub fn extract_plan_markdown(request: &Value, tool_input: &Value) -> Option<String> {
    for candidate in [
        tool_input.get("plan"),
        tool_input.get("plan_markdown"),
        tool_input.get("planMarkdown"),
        tool_input.get("planContent"),
        tool_input.get("markdown"),
        tool_input.get("content"),
        request.get("plan_markdown"),
        request.get("planMarkdown"),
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

/// 将 Claude `control_request` (`can_use_tool`) 解析为标准 `PermissionRequestEvent`。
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
        .or_else(|| {
            target_paths
                .first()
                .map(|p| format!("{tool_name}: {p}"))
        })
        .unwrap_or_else(|| tool_name.to_string());

    let native_options_json = Value::Array(suggestions.to_vec()).to_string();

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
        native_options_json,
    }
}

/// 递归将任意 `updatedPermissions` 条目中的 `destination` 强改写为 `"session"`，
/// 杜绝外部 CLI 将会话审批持久化写入 `~/.claude/settings.json` 或项目文件。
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

/// 构造回传给 Claude CLI 的 `control_response` 帧（严格执行零污染、fail-closed 校验与拒绝反馈透传）。
pub fn build_claude_permission_control_response(
    claude_request_id: &str,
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
                Err(err) => return build_deny_control_response(claude_request_id, &err, false),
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
                Err(err) => return build_deny_control_response(claude_request_id, &err, false),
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
            "request_id": claude_request_id,
            "response": inner,
        }
    })
}

/// 构造 `AskUserQuestion` 用户输入回答的 `control_response` 帧。
pub fn build_user_input_control_response(
    claude_request_id: &str,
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
            "request_id": claude_request_id,
            "response": {
                "behavior": "allow",
                "updatedInput": updated,
            }
        }
    })
}

/// 构造通用拒绝或错误类的 `control_response` 帧。
pub fn build_deny_control_response(
    claude_request_id: &str,
    message: &str,
    interrupt: bool,
) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": claude_request_id,
            "response": {
                "behavior": "deny",
                "message": message,
                "interrupt": interrupt,
            }
        }
    })
}

/// 构造协议不支持时的错误 `control_response`，防止子进程永久阻塞等待回包。
pub fn build_error_control_response(claude_request_id: &str, error_msg: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": claude_request_id,
            "error": error_msg,
        }
    })
}

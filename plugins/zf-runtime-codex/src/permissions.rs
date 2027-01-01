//! OpenAI Codex 原生权限模式、`configRequirements` 裁剪、细粒度 Full Access（保留 MCP Elicitations）、
//! 正交 Plan `collaborationMode`、硬性 `tool_policy` 预检与零污染 `requestApproval`/`requestUserInput` 编解码。

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::types::{
    InteractionMode, PermissionEnforcement, PermissionModeDescriptor, PermissionReply,
    PermissionReplyDecision, PermissionRequestEvent, SessionOpenSpec, ToolPolicySpec,
};

/// Codex 原生策略模式常量（与 Codex 原厂策略语义严格对应）。
pub const CODEX_MODE_READ_ONLY: &str = "read-only";
pub const CODEX_MODE_WORKSPACE_WRITE: &str = "workspace-write";
pub const CODEX_MODE_AUTO_REVIEW: &str = "auto-review";
pub const CODEX_MODE_FULL_ACCESS: &str = "full-access";

/// 单轮解析后的 Codex 权限与沙箱策略配置。
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedCodexTurnPolicy {
    pub effective_mode: String,
    pub sandbox: &'static str,
    pub sandbox_policy: Value,
    pub approval_policy: Value,
    pub approvals_reviewer: &'static str,
}

/// 构造 Codex 单个原生权限模式描述符。
pub fn codex_native_mode_descriptor(id: &str) -> PermissionModeDescriptor {
    match id {
        CODEX_MODE_READ_ONLY => PermissionModeDescriptor {
            id: CODEX_MODE_READ_ONLY.into(),
            label: "Read Only".into(),
            description: None,
            rank: 1,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        CODEX_MODE_WORKSPACE_WRITE => PermissionModeDescriptor {
            id: CODEX_MODE_WORKSPACE_WRITE.into(),
            label: "Workspace Write".into(),
            description: None,
            rank: 2,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        CODEX_MODE_AUTO_REVIEW => PermissionModeDescriptor {
            id: CODEX_MODE_AUTO_REVIEW.into(),
            label: "Auto Review".into(),
            description: None,
            rank: 3,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        CODEX_MODE_FULL_ACCESS => PermissionModeDescriptor {
            id: CODEX_MODE_FULL_ACCESS.into(),
            label: "Full Access".into(),
            description: None,
            rank: 4,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
        other => PermissionModeDescriptor {
            id: other.to_string(),
            label: other.to_string(),
            description: None,
            rank: 1,
            is_plan: false,
            enforcement: PermissionEnforcement::Native,
            requires_restart: false,
        },
    }
}

/// 返回 Codex `full-access` 专用的细粒度 `approvalPolicy` 对象：
/// 保留 `mcp_elicitations: true`，严禁退化为吞掉 MCP 授权的 `"never"`。
pub fn codex_full_access_approval_policy() -> Value {
    json!({
        "mcp_elicitations": true,
        "request_permissions": false,
        "rules": false,
        "sandbox_approval": false,
        "skill_approval": false
    })
}

fn normalize_policy_token(raw: &str) -> String {
    raw.trim()
        .to_ascii_lowercase()
        .replace(['_', ' '], "-")
}

fn extract_str_array(root: &Value, keys: &[&str]) -> Option<Vec<String>> {
    for key in keys {
        if let Some(arr) = root.get(*key).and_then(Value::as_array) {
            let items: Vec<String> = arr
                .iter()
                .filter_map(|v| {
                    v.as_str().map(normalize_policy_token).or_else(|| {
                        // 允许对象形式的 approvalPolicy（如 granular 对象）
                        v.is_object().then(|| "granular".to_string())
                    })
                })
                .filter(|s| !s.is_empty())
                .collect();
            if !items.is_empty() {
                return Some(items);
            }
        }
    }
    None
}

/// 解析本机/MDM `configRequirements` 并裁剪 Codex 原生权限模式列表与安全默认模式。
pub fn resolve_codex_permission_modes(
    config_requirements: Option<&Value>,
) -> (Vec<PermissionModeDescriptor>, Option<String>) {
    let req_root = config_requirements.map(|v| v.get("requirements").unwrap_or(v));

    let mut modes = vec![
        codex_native_mode_descriptor(CODEX_MODE_READ_ONLY),
        codex_native_mode_descriptor(CODEX_MODE_WORKSPACE_WRITE),
        codex_native_mode_descriptor(CODEX_MODE_AUTO_REVIEW),
        codex_native_mode_descriptor(CODEX_MODE_FULL_ACCESS),
    ];

    if let Some(reqs) = req_root {
        if let Some(allowed_sandboxes) =
            extract_str_array(reqs, &["allowedSandboxModes", "allowed_sandbox_modes"])
        {
            let has_token = |tokens: &[&str]| {
                allowed_sandboxes
                    .iter()
                    .any(|s| tokens.iter().any(|t| s == t))
            };
            let allow_ro = has_token(&["read-only", "readonly"]);
            let allow_ww = has_token(&["workspace-write", "workspacewrite"]);
            let allow_full = has_token(&["danger-full-access", "dangerfullaccess", "full-access"]);

            if !allow_ro {
                modes.retain(|m| m.id != CODEX_MODE_READ_ONLY);
            }
            if !allow_ww {
                modes.retain(|m| {
                    m.id != CODEX_MODE_WORKSPACE_WRITE && m.id != CODEX_MODE_AUTO_REVIEW
                });
            }
            if !allow_full {
                modes.retain(|m| m.id != CODEX_MODE_FULL_ACCESS);
            }
        }

        if let Some(allowed_approvals) =
            extract_str_array(reqs, &["allowedApprovalPolicies", "allowed_approval_policies"])
        {
            let allows_full_granular = allowed_approvals
                .iter()
                .any(|a| matches!(a.as_str(), "never" | "granular" | "auto"));
            if !allows_full_granular {
                modes.retain(|m| m.id != CODEX_MODE_FULL_ACCESS);
            }
        }

        if let Some(allowed_reviewers) = extract_str_array(
            reqs,
            &["allowedApprovalsReviewers", "allowed_approvals_reviewers"],
        ) {
            let allows_auto_review = allowed_reviewers
                .iter()
                .any(|r| matches!(r.as_str(), "auto-review" | "autoreview" | "guardian-subagent"));
            if !allows_auto_review {
                modes.retain(|m| m.id != CODEX_MODE_AUTO_REVIEW);
            }
        }

        if reqs
            .get("allowDangerFullAccess")
            .or_else(|| reqs.get("allow_danger_full_access"))
            .or_else(|| reqs.get("allowFullAccess"))
            .and_then(Value::as_bool)
            == Some(false)
        {
            modes.retain(|m| m.id != CODEX_MODE_FULL_ACCESS);
        }

        if reqs
            .get("allowAutoReview")
            .or_else(|| reqs.get("allow_auto_review"))
            .and_then(Value::as_bool)
            == Some(false)
        {
            modes.retain(|m| m.id != CODEX_MODE_AUTO_REVIEW);
        }
    }

    // 兜底保障至少存在安全 rank-1 的 read-only 模式
    if modes.is_empty() {
        modes.push(codex_native_mode_descriptor(CODEX_MODE_READ_ONLY));
    }

    let default_mode = modes
        .iter()
        .find(|m| m.id == CODEX_MODE_WORKSPACE_WRITE)
        .or_else(|| modes.iter().find(|m| m.id == CODEX_MODE_READ_ONLY))
        .or_else(|| modes.iter().find(|m| m.rank == 1))
        .or_else(|| modes.first())
        .map(|m| m.id.clone());

    (modes, default_mode)
}

/// 解析 Codex 单轮权限与沙箱配置（`allow_file_write == false` 强制 fail-closed 收紧至 `read-only`）。
pub fn resolve_codex_turn_policy(
    permission_mode: Option<&str>,
    tool_policy: &ToolPolicySpec,
    cwd: &str,
) -> ResolvedCodexTurnPolicy {
    if !tool_policy.allow_file_write {
        return ResolvedCodexTurnPolicy {
            effective_mode: CODEX_MODE_READ_ONLY.into(),
            sandbox: "read-only",
            sandbox_policy: json!({ "type": "readOnly" }),
            approval_policy: json!("on-request"),
            approvals_reviewer: "user",
        };
    }

    let requested = permission_mode
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(CODEX_MODE_WORKSPACE_WRITE);

    match requested {
        CODEX_MODE_READ_ONLY => ResolvedCodexTurnPolicy {
            effective_mode: CODEX_MODE_READ_ONLY.into(),
            sandbox: "read-only",
            sandbox_policy: json!({ "type": "readOnly" }),
            approval_policy: json!("on-request"),
            approvals_reviewer: "user",
        },
        CODEX_MODE_WORKSPACE_WRITE => ResolvedCodexTurnPolicy {
            effective_mode: CODEX_MODE_WORKSPACE_WRITE.into(),
            sandbox: "workspace-write",
            sandbox_policy: json!({
                "type": "workspaceWrite",
                "writableRoots": [cwd]
            }),
            approval_policy: json!("on-request"),
            approvals_reviewer: "user",
        },
        CODEX_MODE_AUTO_REVIEW => ResolvedCodexTurnPolicy {
            effective_mode: CODEX_MODE_AUTO_REVIEW.into(),
            sandbox: "workspace-write",
            sandbox_policy: json!({
                "type": "workspaceWrite",
                "writableRoots": [cwd]
            }),
            approval_policy: json!("on-request"),
            approvals_reviewer: "auto_review",
        },
        CODEX_MODE_FULL_ACCESS => ResolvedCodexTurnPolicy {
            effective_mode: CODEX_MODE_FULL_ACCESS.into(),
            sandbox: "danger-full-access",
            sandbox_policy: json!({ "type": "dangerFullAccess" }),
            approval_policy: codex_full_access_approval_policy(),
            approvals_reviewer: "user",
        },
        // 无法识别的模式 ID 一律 fail-closed 收敛至 read-only
        _ => ResolvedCodexTurnPolicy {
            effective_mode: CODEX_MODE_READ_ONLY.into(),
            sandbox: "read-only",
            sandbox_policy: json!({ "type": "readOnly" }),
            approval_policy: json!("on-request"),
            approvals_reviewer: "user",
        },
    }
}

/// 构造正交 Plan 开关对应的 `collaborationMode` 字段（`plan` 或 `default`）。
pub fn build_codex_collaboration_mode(
    interaction_mode: InteractionMode,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Value {
    let mode_str = match interaction_mode {
        InteractionMode::Plan => "plan",
        InteractionMode::Default => "default",
    };
    let mut settings = serde_json::Map::new();
    if let Some(m) = model
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "default")
    {
        settings.insert("model".into(), Value::String(m.to_string()));
    }
    if let Some(eff) = reasoning_effort
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        settings.insert("reasoning_effort".into(), Value::String(eff.to_string()));
    }
    json!({
        "mode": mode_str,
        "settings": Value::Object(settings),
    })
}

/// 构造 `thread/start` 或 `thread/resume` 方法名与参数（绝不下发 `"approvalPolicy": "never"`）。
pub fn build_codex_thread_request(spec: &SessionOpenSpec) -> (&'static str, Value) {
    let resolved = resolve_codex_turn_policy(
        spec.permission_mode.as_deref(),
        &spec.tool_policy,
        &spec.cwd,
    );
    let resume_id = spec
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (method_name, mut params) = if let Some(rsid) = resume_id {
        let mut p = json!({
            "threadId": rsid,
            "cwd": spec.cwd,
            "approvalPolicy": resolved.approval_policy,
            "sandbox": resolved.sandbox,
            "approvalsReviewer": resolved.approvals_reviewer,
        });
        if !spec.system_prompt.trim().is_empty() {
            p["developerInstructions"] = json!(spec.system_prompt);
        }
        ("thread/resume", p)
    } else {
        (
            "thread/start",
            json!({
                "cwd": spec.cwd,
                "approvalPolicy": resolved.approval_policy,
                "sandbox": resolved.sandbox,
                "approvalsReviewer": resolved.approvals_reviewer,
                "developerInstructions": spec.system_prompt,
            }),
        )
    };

    let trimmed_model = spec.model.trim();
    if !trimmed_model.is_empty() && trimmed_model != "default" {
        params["model"] = json!(trimmed_model);
    }
    (method_name, params)
}

/// 构造单轮 `turn/start` 请求参数（含真实权限策略、正交 `collaborationMode` 与可选模型/思考/速度档位覆盖）。
#[allow(clippy::too_many_arguments)]
pub fn build_codex_turn_params(
    thread_id: &str,
    cwd: &str,
    input_items: Vec<Value>,
    model: Option<&str>,
    reasoning_effort: Option<&str>,
    service_tier: Option<&str>,
    permission_mode: Option<&str>,
    interaction_mode: InteractionMode,
    tool_policy: &ToolPolicySpec,
) -> Value {
    let resolved = resolve_codex_turn_policy(permission_mode, tool_policy, cwd);
    let collaboration_mode =
        build_codex_collaboration_mode(interaction_mode, model, reasoning_effort);

    let mut turn_params = json!({
        "threadId": thread_id,
        "cwd": cwd,
        "approvalPolicy": resolved.approval_policy,
        "sandboxPolicy": resolved.sandbox_policy,
        "approvalsReviewer": resolved.approvals_reviewer,
        "collaborationMode": collaboration_mode,
        "input": input_items,
    });

    if let Some(m) = model
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "default")
    {
        turn_params["model"] = json!(m);
    }
    if let Some(eff) = reasoning_effort
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        turn_params["effort"] = json!(eff);
    }
    if let Some(tier) = service_tier
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        turn_params["serviceTier"] = json!(tier);
    }
    turn_params
}

/// 提取 Codex `requestApproval` 载荷中的 Shell 命令文本（兼容字符串与数组格式）。
pub fn extract_codex_approval_command(params: &Value) -> Option<String> {
    let raw = params
        .get("command")
        .or_else(|| params.pointer("/parsedCmd/command"))
        .or_else(|| params.get("cmd"));
    match raw {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Some(Value::Array(arr)) => {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        _ => None,
    }
}

/// 从 Codex `requestApproval` 载荷中提取目标文件路径列表（去重）。
pub fn extract_codex_approval_paths(params: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !out.iter().any(|p| p == trimmed) {
            out.push(trimmed.to_string());
        }
    };

    for key in ["filePath", "file_path", "path", "grantRoot", "targetPath"] {
        if let Some(s) = params.get(key).and_then(Value::as_str) {
            push(s);
        }
    }
    if let Some(arr) = params.get("paths").and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                push(s);
            }
        }
    }
    if let Some(changes) = params.get("changes").and_then(Value::as_array) {
        for c in changes {
            if let Some(s) = c
                .get("path")
                .or_else(|| c.get("file_path"))
                .and_then(Value::as_str)
            {
                push(s);
            }
        }
    }
    if let Some(file_changes) = params.get("fileChanges").and_then(Value::as_object) {
        for k in file_changes.keys() {
            push(k);
        }
    }
    if let Some(fs_perms) = params
        .pointer("/permissions/fileSystem/write")
        .and_then(Value::as_array)
    {
        for item in fs_perms {
            if let Some(s) = item.as_str() {
                push(s);
            }
        }
    }
    out
}

fn classify_codex_approval_method(method: &str, params: &Value) -> (&'static str, &'static str) {
    let lower = method.to_ascii_lowercase();
    if lower.contains("commandexecution") || lower.contains("execcommand") {
        ("commandExecution", "execute")
    } else if lower.contains("filechange") || lower.contains("applypatch") {
        ("fileChange", "edit")
    } else if lower.contains("permissions") {
        ("permissions", "permissions")
    } else if let Some(tool) = params.get("tool").and_then(Value::as_str) {
        if tool.eq_ignore_ascii_case("bash") || tool.eq_ignore_ascii_case("shell") {
            ("commandExecution", "execute")
        } else {
            ("tool", "other")
        }
    } else {
        ("approval", "other")
    }
}

/// 在发射 `PermissionRequested` 前执行硬性 `tool_policy` 预检（fail-closed）：
/// 若命中 `disallowed_tools` / `!allow_shell` / `!allow_file_write`，返回拒绝原因直接回绝。
pub fn check_codex_tool_policy_hard_deny(
    method: &str,
    params: &Value,
    policy: &ToolPolicySpec,
) -> Option<String> {
    let (tool_name, tool_kind) = classify_codex_approval_method(method, params);
    let explicit_tool = params
        .get("tool")
        .or_else(|| params.get("toolName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    for candidate in [tool_name, explicit_tool, method] {
        if !candidate.is_empty()
            && policy
                .disallowed_tools
                .iter()
                .any(|d| !d.trim().is_empty() && d.trim().eq_ignore_ascii_case(candidate))
        {
            return Some(format!("工具 `{candidate}` 已被 tool_policy 显式禁用"));
        }
    }

    if !policy.allow_file_write {
        let requests_fs_write = tool_kind == "edit"
            || params
                .pointer("/permissions/fileSystem/write")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
        if requests_fs_write {
            return Some("工具策略禁止文件写入或修改".into());
        }
    }

    if !policy.allow_shell && tool_kind == "execute" {
        let zf_bin_trimmed = policy.zf_bin_path.trim();
        let zf_bin_opt = (!zf_bin_trimmed.is_empty()).then_some(zf_bin_trimmed);
        let allowed_zf = extract_codex_approval_command(params).is_some_and(|cmd| {
            zf_contracts::hook_rules::shell_is_zf_only_command(&cmd, zf_bin_opt)
        });
        if !allowed_zf {
            return Some("工具策略禁止执行非 zf Shell 命令".into());
        }
    }

    None
}

/// 将 Codex Server -> Client `requestApproval` 转为标准 `PermissionRequestEvent`。
pub fn build_codex_permission_request_event(
    request_id: String,
    turn_id: String,
    subagent_id: Option<String>,
    method: &str,
    params: &Value,
) -> PermissionRequestEvent {
    let (default_tool, tool_kind) = classify_codex_approval_method(method, params);
    let tool_name = params
        .get("tool")
        .or_else(|| params.get("toolName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_tool)
        .to_string();

    let command = extract_codex_approval_command(params);
    let target_paths = extract_codex_approval_paths(params);
    let title = params
        .get("reason")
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
        .unwrap_or_else(|| tool_name.clone());

    let native_options_json = params
        .get("availableDecisions")
        .or_else(|| params.get("options"))
        .cloned()
        .unwrap_or_else(|| json!(["accept", "decline", "cancel"]))
        .to_string();

    PermissionRequestEvent {
        request_id,
        turn_id,
        subagent_id,
        tool_name,
        tool_kind: tool_kind.to_string(),
        title,
        arguments_json: params.to_string(),
        target_paths,
        command,
        plan_markdown: None,
        native_options_json,
    }
}

/// 构造回传给 Codex App-Server 的零污染审批响应：
/// - `AllowOnce` 与 `AllowSession` 均只回传 `{ "decision": "accept" }`，绝不回传会写脏 `~/.codex/rules` 的 `acceptForSession`/`acceptWithExecpolicyAmendment`；
/// - `Deny(feedback)` 回传 `"decline"` 并附带反馈说明；
/// - `Cancel` 回传 `"cancel"`。
pub fn build_codex_approval_response(reply: &PermissionReply) -> Value {
    match reply.decision {
        PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession => {
            json!({ "decision": "accept" })
        }
        PermissionReplyDecision::Deny => {
            if let Some(fb) = reply
                .feedback
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                json!({
                    "decision": "decline",
                    "reason": fb,
                })
            } else {
                json!({ "decision": "decline" })
            }
        }
        PermissionReplyDecision::Cancel => {
            json!({ "decision": "cancel" })
        }
    }
}

/// 构造 Codex `requestUserInput` 或 `mcpServer/elicitation/request` 的回答载荷。
pub fn build_codex_user_input_response(method: &str, answers_json: &str) -> Value {
    let parsed = serde_json::from_str::<Value>(answers_json)
        .unwrap_or_else(|_| json!({ "raw": answers_json }));
    let lower = method.to_ascii_lowercase();
    if lower.contains("elicitation") {
        if parsed.get("action").is_some() {
            return parsed;
        }
        return json!({
            "action": "accept",
            "content": parsed,
        });
    }
    if parsed.get("answers").is_some() {
        parsed
    } else {
        json!({ "answers": parsed })
    }
}

/// 构造 Codex `requestUserInput` 或 `mcpServer/elicitation/request` 在中断/撤回时的取消载荷。
pub fn build_codex_user_input_cancel_response(method: &str) -> Value {
    if method.to_ascii_lowercase().contains("elicitation") {
        json!({ "action": "cancel" })
    } else {
        json!({ "answers": {} })
    }
}

/// 判断服务端发起的 JSON-RPC 方法是否为 Codex 审批请求。
pub fn is_codex_approval_request_method(method: &str) -> bool {
    let lower = method.to_ascii_lowercase();
    lower.ends_with("requestapproval")
        || lower == "applypatchapproval"
        || lower == "execcommandapproval"
}

/// 判断服务端发起的 JSON-RPC 方法是否为 Codex 用户输入 / MCP Elicitation 请求。
pub fn is_codex_user_input_request_method(method: &str) -> bool {
    let lower = method.to_ascii_lowercase();
    lower.ends_with("requestuserinput") || lower.contains("elicitation/request")
}

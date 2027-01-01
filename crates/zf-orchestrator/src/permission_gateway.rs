//! 三路合一实时权限审批网关（`PermissionGateway`）：
//! 统一收口以下三条权限请求路径并执行严格 5 步安全决策管线与四条安全铁律：
//! 1. Runtime 原生双向回调（`AgentEvent::PermissionRequested` -> `respond_permission`）
//! 2. 物理锁 Hook 阻塞挂起（`IpcCommand::HookPreTool` 的 `RequireApproval` 真实挂起）
//! 3. `zeroflow-ui` MCP `zf_permission_request` 兼容通道
//!
//! 四条安全铁律：
//! - 铁律 1（零污染外发）：即使用户选 `AllowSession`，回传外部 CLI 的 `outbound_decision` 永远降级为 `AllowOnce`，
//!   绝不污染 `~/.claude/settings.local.json` 或 `~/.codex/rules`。
//! - 铁律 2（高危与越界红线）：命中 `command_safety` 高危命令、越出工作区写（含软链逃逸）或 `.git/` 写入时，
//!   跳过 `rank <= 3` 与全部 `session_permission_grants` 自动放行，强制人工审批且 `allow_session_grant = false`。
//! - 铁律 3（并发批放行 + 反馈回传 + CAS 原子裁决 + 崩溃撤回）：`AllowSession` 落盘后即时批放行同会话匹配的非高危兄弟卡；
//!   所有 SQLite 审批状态流转走 `Store::try_resolve_approval_cas_typed`；进程退出/崩溃通过 `withdraw_for_session` 零残留清理幽灵卡；
//!   无人值守/无头模式命中人工审批时快速 fail-closed 拒绝。
//! - 铁律 4（Workflow 物理锁高于 `rank = 4`）：工作流节点内 `.zeroflow/` 只读、只读角色禁写、越出工作区写、禁写目录与敏感凭证保护
//!   一律在进入权限放行前直接 `Deny`，即使选中 `rank = 4` 全放行模式亦不可穿透。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::oneshot;
use zf_contracts::agent::{ShellMode, WriteScope};
use zf_contracts::command_safety::{
    is_destructive_command, is_path_within_workspace, is_safe_for_session_grant, touches_dot_git,
};
use zf_contracts::hook_rules::{
    evaluate_pre_tool, is_file_mutation_tool, is_shell_tool, path_str_is_within_dir,
    path_str_targets_rel_prefix, path_str_targets_zeroflow, shell_mutates_rel_prefix_in_workspace,
    PreToolRuleOptions, PreToolVerdict,
};
use zf_contracts::model::{ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict};
use zf_contracts::zeroflow_runtime::types::{
    PermissionReply, PermissionReplyDecision, PermissionRequestEvent,
};
use zf_engine::{ApprovalError, ApprovalHub, WaitOutcome};
use zf_store::{Store, StoreError};

/// 文件写/编辑工具可能携带目标路径的 JSON 字段名（与 `hook_rules.rs` 对齐，绝不扫描正文）。
const FILE_PATH_KEYS: &[&str] = &[
    "file_path",
    "path",
    "target_file",
    "target_path",
    "target",
    "dest",
    "destination",
    "src",
    "source",
    "new_path",
    "old_path",
    "notebook_path",
    "AbsolutePath",
    "TargetFile",
    "Path",
    "file",
    "filename",
];

/// 只读工具名（对目标路径不触发文件写入越界/高危拦截）。
const READONLY_TOOL_NAMES: &[&str] = &[
    "read",
    "read_file",
    "readfile",
    "view_file",
    "glob",
    "grep",
    "grep_search",
    "find_by_name",
    "ls",
    "list_dir",
    "listdir",
    "websearch",
    "webfetch",
    "todowrite",
    "toolsearch",
];

/// 权限网关错误类型。
#[derive(Debug, Error)]
pub enum PermissionGatewayError {
    #[error("存储错误: {0}")]
    Store(#[from] StoreError),
    #[error("审批中心错误: {0}")]
    Approval(#[from] ApprovalError),
    #[error("审批单 `{0}` 已处理或不存在（CAS 冲突）")]
    AlreadyResolved(String),
    #[error("审批单 `{approval_id}` 归属会话 `{actual_flow_id}`，与请求会话 `{requested_flow_id}` 不匹配")]
    FlowMismatch {
        approval_id: String,
        requested_flow_id: String,
        actual_flow_id: String,
    },
    #[error("参数无效: {0}")]
    InvalidInput(String),
}

/// 权限请求来源通道（三路合一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionRequestSource {
    NativeCallback,
    HookPreTool,
    McpPermissionRequest,
}

/// 会话类型（决定是否强制套用 Workflow 节点物理锁）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GatewaySessionKind {
    PlainChat,
    WorkflowNode,
}

/// Workflow 节点物理锁策略快照（铁律 4：绝对优先于 `rank = 4`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowPhysicalLock {
    pub readonly_zeroflow: bool,
    pub readonly_role: bool,
    pub protect_secrets: bool,
    pub allow_shell: bool,
    pub shell_mode: Option<ShellMode>,
    pub write_scope: Option<WriteScope>,
    pub stage_dir: Option<PathBuf>,
    pub allowed_write_paths: Vec<String>,
    pub forbidden_write_paths: Vec<String>,
    pub disallow_native_subagent: bool,
    pub enforce_workspace_bounds: bool,
    pub zf_bin: Option<String>,
}

impl Default for WorkflowPhysicalLock {
    fn default() -> Self {
        Self {
            readonly_zeroflow: true,
            readonly_role: false,
            protect_secrets: true,
            allow_shell: true,
            shell_mode: None,
            write_scope: None,
            stage_dir: None,
            allowed_write_paths: Vec::new(),
            forbidden_write_paths: Vec::new(),
            disallow_native_subagent: true,
            enforce_workspace_bounds: true,
            zf_bin: None,
        }
    }
}

/// 进入三路合一 `PermissionGateway` 的标准权限评估请求。
#[derive(Debug, Clone)]
pub struct GatewayPermissionRequest {
    pub flow_id: String,
    pub node_key: String,
    pub source: PermissionRequestSource,
    pub session_kind: GatewaySessionKind,
    /// 当前会话权限模式对应的内部安全秩（1..=4，未识别一律 fail-closed 为 1）。
    pub permission_rank: u8,
    pub is_plan_mode: bool,
    pub workspace_root: PathBuf,
    pub workflow_lock: Option<WorkflowPhysicalLock>,
    pub request_id: Option<String>,
    pub turn_id: Option<String>,
    pub session_generation: Option<u64>,
    pub resume_session_id: Option<String>,
    pub subagent_id: Option<String>,
    pub subagent_title: Option<String>,
    pub tool_name: String,
    pub tool_kind: String,
    pub title: String,
    pub arguments_json: String,
    pub command: Option<String>,
    pub target_paths: Vec<String>,
    pub plan_markdown: Option<String>,
    pub reason: Option<String>,
    /// 显式资源展示值（供 `zf_permission_request` 无损透传原 `resource` 字段）。
    pub resource_override: Option<String>,
    /// 为 `true` 时处于无人值守/无头模式，命中人工审批立即 fail-closed 拒绝而不阻塞。
    pub headless: bool,
    /// 为 `true` 时禁止凭 `permission_rank` 静默放行（例如 `tool:before` Hook 显式返回 `RequireApproval`）。
    pub force_human_approval: bool,
    /// 为 `true` 时跳过 `session_permission_grants` 自动放行（例如 `approval:before` 显式要求人工确认）。
    pub bypass_session_grants: bool,
}

impl GatewayPermissionRequest {
    /// 从 Runtime 原生 `PermissionRequestEvent` 构造网关请求。
    #[allow(clippy::too_many_arguments)]
    pub fn from_native_event(
        flow_id: impl Into<String>,
        node_key: impl Into<String>,
        session_kind: GatewaySessionKind,
        permission_rank: u8,
        is_plan_mode: bool,
        workspace_root: PathBuf,
        workflow_lock: Option<WorkflowPhysicalLock>,
        session_generation: Option<u64>,
        subagent_title: Option<String>,
        event: &PermissionRequestEvent,
    ) -> Self {
        Self {
            flow_id: flow_id.into(),
            node_key: node_key.into(),
            source: PermissionRequestSource::NativeCallback,
            session_kind,
            permission_rank,
            is_plan_mode,
            workspace_root,
            workflow_lock,
            request_id: Some(event.request_id.clone()),
            turn_id: Some(event.turn_id.clone()),
            session_generation,
            resume_session_id: None,
            subagent_id: event.subagent_id.clone(),
            subagent_title,
            tool_name: event.tool_name.clone(),
            tool_kind: event.tool_kind.clone(),
            title: event.title.clone(),
            arguments_json: event.arguments_json.clone(),
            command: event.command.clone(),
            target_paths: event.target_paths.clone(),
            plan_markdown: event.plan_markdown.clone(),
            reason: None,
            resource_override: None,
            headless: false,
            force_human_approval: false,
            bypass_session_grants: false,
        }
    }

    /// 从 `IpcCommand::HookPreTool` 的 `RequireApproval` 构造阻塞审批请求。
    #[allow(clippy::too_many_arguments)]
    pub fn from_hook_pre_tool(
        flow_id: impl Into<String>,
        node_key: impl Into<String>,
        session_kind: GatewaySessionKind,
        permission_rank: u8,
        is_plan_mode: bool,
        workspace_root: PathBuf,
        workflow_lock: Option<WorkflowPhysicalLock>,
        call_id: Option<String>,
        tool_name: impl Into<String>,
        arguments_json: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        let tool_name_s = tool_name.into();
        let args_s = arguments_json.into();
        let reason_s = reason.into();
        let command = if is_shell_tool(&tool_name_s) {
            extract_shell_command_from_args(&args_s)
        } else {
            None
        };
        let target_paths = if is_file_mutation_tool(&tool_name_s) {
            extract_file_paths_from_args(&args_s)
        } else {
            Vec::new()
        };
        let tool_kind = infer_tool_kind(&tool_name_s);
        let title = build_default_title(&tool_name_s, command.as_deref(), &target_paths);
        Self {
            flow_id: flow_id.into(),
            node_key: node_key.into(),
            source: PermissionRequestSource::HookPreTool,
            session_kind,
            permission_rank,
            is_plan_mode,
            workspace_root,
            workflow_lock,
            request_id: call_id,
            turn_id: None,
            session_generation: None,
            resume_session_id: None,
            subagent_id: None,
            subagent_title: None,
            tool_name: tool_name_s,
            tool_kind,
            title,
            arguments_json: args_s,
            command,
            target_paths,
            plan_markdown: None,
            reason: Some(reason_s),
            resource_override: None,
            headless: false,
            force_human_approval: true,
            bypass_session_grants: false,
        }
    }

    /// 从 `zeroflow-ui` MCP `zf_permission_request` 载荷构造网关请求。
    #[allow(clippy::too_many_arguments)]
    pub fn from_mcp_permission(
        flow_id: impl Into<String>,
        node_key: impl Into<String>,
        session_kind: GatewaySessionKind,
        permission_rank: u8,
        is_plan_mode: bool,
        workspace_root: PathBuf,
        workflow_lock: Option<WorkflowPhysicalLock>,
        resume_session_id: Option<String>,
        title: String,
        action: String,
        resource: String,
        reason: String,
        bypass_session_grants: bool,
    ) -> Self {
        let shell_like = is_shell_tool(&action)
            || action.eq_ignore_ascii_case("exec")
            || action.eq_ignore_ascii_case("shell.exec")
            || action.to_ascii_lowercase().contains("shell");
        let file_like = !shell_like && is_file_mutation_tool(&action);
        let command = shell_like.then(|| resource.clone());
        let target_paths = if file_like {
            vec![resource.clone()]
        } else {
            Vec::new()
        };
        let arguments_json = if shell_like {
            serde_json::json!({ "command": resource }).to_string()
        } else if file_like {
            serde_json::json!({ "file_path": resource }).to_string()
        } else {
            serde_json::json!({ "action": action, "resource": resource }).to_string()
        };
        let tool_kind = infer_tool_kind(&action);
        Self {
            flow_id: flow_id.into(),
            node_key: node_key.into(),
            source: PermissionRequestSource::McpPermissionRequest,
            session_kind,
            permission_rank,
            is_plan_mode,
            workspace_root,
            workflow_lock,
            request_id: None,
            turn_id: None,
            session_generation: None,
            resume_session_id,
            subagent_id: None,
            subagent_title: None,
            tool_name: action,
            tool_kind,
            title,
            arguments_json,
            command,
            target_paths,
            plan_markdown: None,
            reason: Some(reason),
            resource_override: Some(resource),
            headless: false,
            force_human_approval: true,
            bypass_session_grants,
        }
    }
}

/// 挂起中的待审卡片元数据摘要（保留子代理、高危标记、Plan 正文与授权键）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPermissionSummary {
    pub approval_id: String,
    pub flow_id: String,
    pub node_key: String,
    pub source: PermissionRequestSource,
    pub request_id: Option<String>,
    pub turn_id: Option<String>,
    pub session_generation: Option<u64>,
    pub subagent_id: Option<String>,
    pub subagent_title: Option<String>,
    pub tool_name: String,
    pub tool_kind: String,
    pub title: String,
    pub command: Option<String>,
    pub target_paths: Vec<String>,
    pub arguments_json: String,
    pub plan_markdown: Option<String>,
    pub reason: String,
    pub is_destructive: bool,
    pub destructive_reason: Option<String>,
    pub allow_session_grant: bool,
    pub grant_key: Option<String>,
    pub created_at: String,
}

/// 网关发出的审批生命周期事件（供桌面端/远端事件总线推送卡片与清理状态）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum PermissionGatewayEvent {
    Opened(PendingPermissionSummary),
    Resolved {
        flow_id: String,
        approval_id: String,
        outbound_decision: String,
        feedback: Option<String>,
        auto_approved: bool,
    },
    Withdrawn {
        flow_id: String,
        approval_id: String,
        session_generation: Option<u64>,
        reason: String,
    },
}

pub type PermissionGatewayEventCallback = Arc<dyn Fn(PermissionGatewayEvent) + Send + Sync>;

/// 单条等待方收到的最终裁决载荷（`outbound_decision` 严守铁律 1 零污染）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayDecision {
    pub approval_id: String,
    pub outbound_decision: PermissionReplyDecision,
    pub original_decision: PermissionReplyDecision,
    pub feedback: Option<String>,
    pub updated_input_json: Option<String>,
    pub auto_approved: bool,
    pub granted_key: Option<String>,
}

/// 步 1-3 的同步预评估结果（不挂起等待，直接区分硬拒绝、自动放行或需人工弹窗）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GatewayPreDecision {
    Allow {
        outbound_decision: PermissionReplyDecision,
        source: AutoApproveSource,
    },
    Deny(String),
    NeedsHuman {
        is_destructive: bool,
        destructive_reason: Option<String>,
        allow_session_grant: bool,
        grant_key: Option<String>,
        candidate_grant_keys: Vec<String>,
    },
}

/// 自动放行的判定来源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoApproveSource {
    SessionGrant,
    PermissionRank,
    PlainChatFullAccess,
}

/// `evaluate_and_wait` 的最终裁决输出。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PermissionGatewayOutcome {
    Allow {
        approval_id: Option<String>,
        outbound_decision: PermissionReplyDecision,
        updated_input_json: Option<String>,
        auto_approved: bool,
        auto_source: Option<AutoApproveSource>,
        recorded_grant_key: Option<String>,
    },
    Deny {
        approval_id: Option<String>,
        reason: String,
        feedback: Option<String>,
        by_physical_lock: bool,
        by_headless: bool,
    },
    Cancel {
        approval_id: Option<String>,
        reason: String,
    },
}

impl PermissionGatewayOutcome {
    /// 转换为 WIT v3 `PermissionReply`（铁律 1：放行路径恒为 `AllowOnce`）。
    pub fn to_permission_reply(&self) -> PermissionReply {
        match self {
            Self::Allow {
                outbound_decision,
                updated_input_json,
                ..
            } => PermissionReply {
                decision: match outbound_decision {
                    PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession => {
                        PermissionReplyDecision::AllowOnce
                    }
                    other => *other,
                },
                feedback: None,
                updated_input_json: updated_input_json.clone(),
            },
            Self::Deny {
                reason, feedback, ..
            } => PermissionReply {
                decision: PermissionReplyDecision::Deny,
                feedback: Some(feedback.clone().unwrap_or_else(|| reason.clone())),
                updated_input_json: None,
            },
            Self::Cancel { reason, .. } => PermissionReply {
                decision: PermissionReplyDecision::Cancel,
                feedback: Some(reason.clone()),
                updated_input_json: None,
            },
        }
    }
}

/// `resolve_human_verdict` 原子提交后的批处理回执。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedBatch {
    pub primary_approval_id: String,
    pub outbound_decision: PermissionReplyDecision,
    pub recorded_grant_key: Option<String>,
    pub auto_approved_siblings: Vec<String>,
}

/// 根据原生权限模式字符串推导内部安全秩 `1..=4`（未识别一律 fail-closed 返回 `1`）。
pub fn infer_permission_rank(permission_mode: Option<&str>) -> u8 {
    let Some(raw) = permission_mode.map(str::trim).filter(|s| !s.is_empty()) else {
        return 1;
    };
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "bypasspermissions"
        | "bypass_permissions"
        | "bypass-permissions"
        | "full-access"
        | "full_access"
        | "fullaccess"
        | "dangerously-skip-permissions"
        | "dangerously_skip_permissions"
        | "yolo" => 4,
        "auto" | "auto-review" | "auto_review" | "autoreview" => 3,
        "acceptedits"
        | "accept-edits"
        | "accept_edits"
        | "workspace-write"
        | "workspace_write"
        | "workspacewrite" => 2,
        _ => 1,
    }
}

fn extract_shell_command_from_args(args_json: &str) -> Option<String> {
    let trimmed = args_json.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        for key in ["command", "cmd", "CommandLine", "script", "input"] {
            if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                let s = s.trim();
                if !s.is_empty() {
                    return Some(s.to_string());
                }
            }
        }
        return None;
    }
    Some(trimmed.to_string())
}

fn collect_file_paths_from_value(val: &serde_json::Value, out: &mut Vec<String>) {
    let Some(obj) = val.as_object() else {
        return;
    };
    for key in FILE_PATH_KEYS {
        if let Some(s) = obj.get(*key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_string());
            }
        }
    }
    if let Some(arr) = obj.get("paths").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
            }
        }
    }
    if let Some(arr) = obj.get("edits").and_then(|v| v.as_array()) {
        for item in arr {
            collect_file_paths_from_value(item, out);
        }
    }
    for patch_key in ["patch", "diff", "input"] {
        if let Some(patch_str) = obj.get(patch_key).and_then(|v| v.as_str()) {
            for line in patch_str.lines() {
                let trimmed = line.trim();
                let target = trimmed
                    .strip_prefix("*** Update File:")
                    .or_else(|| trimmed.strip_prefix("*** Add File:"))
                    .or_else(|| trimmed.strip_prefix("*** Delete File:"))
                    .or_else(|| trimmed.strip_prefix("*** Move to:"))
                    .or_else(|| trimmed.strip_prefix("+++ "))
                    .or_else(|| trimmed.strip_prefix("--- "));
                if let Some(raw_path) = target {
                    let clean = raw_path
                        .trim()
                        .strip_prefix("a/")
                        .or_else(|| raw_path.trim().strip_prefix("b/"))
                        .unwrap_or(raw_path.trim());
                    if !clean.is_empty() && clean != "/dev/null" {
                        out.push(clean.to_string());
                    }
                }
            }
        }
    }
}

fn extract_file_paths_from_args(args_json: &str) -> Vec<String> {
    let mut out = Vec::new();
    let trimmed = args_json.trim();
    if trimmed.is_empty() {
        return out;
    }
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        collect_file_paths_from_value(&v, &mut out);
    }
    out
}

fn is_readonly_tool_name(tool_name: &str, tool_kind: &str) -> bool {
    let kind_l = tool_kind.trim().to_ascii_lowercase();
    if matches!(kind_l.as_str(), "read" | "search" | "list" | "readonly") {
        return true;
    }
    let bare = tool_name
        .rsplit("__")
        .next()
        .unwrap_or(tool_name)
        .trim()
        .to_ascii_lowercase();
    READONLY_TOOL_NAMES.contains(&bare.as_str())
}

fn is_shell_request(tool_name: &str, tool_kind: &str) -> bool {
    let kind_l = tool_kind.trim().to_ascii_lowercase();
    is_shell_tool(tool_name)
        || matches!(
            kind_l.as_str(),
            "bash" | "shell" | "exec" | "command" | "terminal"
        )
}

fn is_file_mutation_request(tool_name: &str, tool_kind: &str) -> bool {
    if is_shell_request(tool_name, tool_kind) || is_readonly_tool_name(tool_name, tool_kind) {
        return false;
    }
    let kind_l = tool_kind.trim().to_ascii_lowercase();
    is_file_mutation_tool(tool_name)
        || matches!(
            kind_l.as_str(),
            "edit" | "write" | "file_edit" | "file_write" | "delete" | "patch" | "move" | "rename"
        )
}

fn infer_tool_kind(tool_name: &str) -> String {
    if is_shell_tool(tool_name) {
        "bash".into()
    } else if is_file_mutation_tool(tool_name) {
        let lower = tool_name.to_ascii_lowercase();
        if lower.contains("edit") || lower.contains("patch") || lower.contains("replace") {
            "edit".into()
        } else {
            "write".into()
        }
    } else if is_readonly_tool_name(tool_name, "") {
        "read".into()
    } else {
        "tool".into()
    }
}

fn build_default_title(tool_name: &str, command: Option<&str>, target_paths: &[String]) -> String {
    let name = if tool_name.trim().is_empty() {
        "工具调用"
    } else {
        tool_name.trim()
    };
    if let Some(cmd) = command.map(str::trim).filter(|s| !s.is_empty()) {
        let preview: String = cmd.chars().take(64).collect();
        return format!("{name}: {preview}");
    }
    if let Some(first) = target_paths.first().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        return format!("{name}: {first}");
    }
    format!("权限确认: {name}")
}

fn normalized_effective_inputs(
    req: &GatewayPermissionRequest,
) -> (bool, bool, Option<String>, Vec<String>, String) {
    let is_shell = is_shell_request(&req.tool_name, &req.tool_kind);
    let is_file_mut = is_file_mutation_request(&req.tool_name, &req.tool_kind);
    let command = req
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            if is_shell {
                extract_shell_command_from_args(&req.arguments_json)
            } else {
                None
            }
        });

    let mut target_paths = Vec::new();
    for p in &req.target_paths {
        let trimmed = p.trim();
        if !trimmed.is_empty() && !target_paths.iter().any(|x| x == trimmed) {
            target_paths.push(trimmed.to_string());
        }
    }
    if is_file_mut || (!is_shell && !is_readonly_tool_name(&req.tool_name, &req.tool_kind)) {
        for p in extract_file_paths_from_args(&req.arguments_json) {
            if !target_paths.iter().any(|x| x == &p) {
                target_paths.push(p);
            }
        }
    }

    // 为 evaluate_pre_tool 准备完整 JSON 参数，避免原生事件只传 target_paths/command 时漏检
    let effective_args = {
        let trimmed = req.arguments_json.trim();
        let has_usable_json = !trimmed.is_empty()
            && trimmed != "{}"
            && serde_json::from_str::<serde_json::Value>(trimmed).is_ok();
        if has_usable_json {
            trimmed.to_string()
        } else if let Some(ref cmd) = command {
            serde_json::json!({ "command": cmd }).to_string()
        } else if !target_paths.is_empty() {
            serde_json::json!({
                "file_path": target_paths[0],
                "paths": target_paths,
            })
            .to_string()
        } else if trimmed.is_empty() {
            "{}".to_string()
        } else {
            trimmed.to_string()
        }
    };

    (is_shell, is_file_mut, command, target_paths, effective_args)
}

fn canonical_tool_token(tool_name: &str, tool_kind: &str) -> String {
    let trimmed = tool_name.trim();
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else {
        tool_kind.trim().to_string()
    }
}

fn decision_label(d: PermissionReplyDecision) -> &'static str {
    match d {
        PermissionReplyDecision::AllowOnce => "allow_once",
        PermissionReplyDecision::AllowSession => "allow_session",
        PermissionReplyDecision::Deny => "deny",
        PermissionReplyDecision::Cancel => "cancel",
    }
}

fn is_path_inside_stage(raw_path: &str, ws_root: &Path, stage_dir: Option<&Path>) -> bool {
    stage_dir.is_some_and(|stage| path_str_is_within_dir(raw_path, Some(ws_root), stage))
}

struct PendingEntry {
    summary: PendingPermissionSummary,
    node_key: String,
    bypass_session_grants: bool,
    candidate_grant_keys: Vec<String>,
    responder: oneshot::Sender<GatewayDecision>,
}

/// 异步等待被取消/丢弃时的 RAII 守卫：自动清理内存挂起条目并以 CAS 将未决审批标记为 `Cancelled`。
struct PendingWaitGuard {
    gateway: PermissionGateway,
    approval_id: String,
    flow_id: String,
    session_generation: Option<u64>,
    armed: bool,
}

impl PendingWaitGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingWaitGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _ = self
            .gateway
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.approval_id);
        let reason = "权限审批等待方已取消，自动撤回挂起审批".to_string();
        let verdict = ApprovalVerdict::Dismissed {
            reason: Some(reason.clone()),
        };
        if let Ok(true) = self.gateway.store.try_resolve_approval_cas_typed(
            &self.approval_id,
            ApprovalStatus::Cancelled,
            &verdict,
        ) {
            self.gateway.emit_event(PermissionGatewayEvent::Withdrawn {
                flow_id: self.flow_id.clone(),
                approval_id: self.approval_id.clone(),
                session_generation: self.session_generation,
                reason,
            });
        }
    }
}

/// 三路合一实时权限审批网关。
#[derive(Clone)]
pub struct PermissionGateway {
    store: Store,
    approval_hub: ApprovalHub,
    pending: Arc<StdMutex<HashMap<String, PendingEntry>>>,
    headless: bool,
    on_event: Arc<StdMutex<Option<PermissionGatewayEventCallback>>>,
    #[cfg(test)]
    test_dir: Option<Arc<tempfile::TempDir>>,
}

impl PermissionGateway {
    pub fn new(store: Store, approval_hub: ApprovalHub) -> Self {
        Self {
            store,
            approval_hub,
            pending: Arc::new(StdMutex::new(HashMap::new())),
            headless: false,
            on_event: Arc::new(StdMutex::new(None)),
            #[cfg(test)]
            test_dir: None,
        }
    }

    pub fn with_headless(mut self, headless: bool) -> Self {
        self.headless = headless;
        self
    }

    pub fn with_event_callback(self, cb: PermissionGatewayEventCallback) -> Self {
        self.set_event_callback(cb);
        self
    }

    /// 运行期挂载或替换权限审批生命周期事件回调（供 `OrchestratorService` 接入工作台事件总线）。
    pub fn set_event_callback(&self, cb: PermissionGatewayEventCallback) {
        if let Ok(mut guard) = self.on_event.lock() {
            *guard = Some(cb);
        }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn approval_hub(&self) -> &ApprovalHub {
        &self.approval_hub
    }

    fn emit_event(&self, ev: PermissionGatewayEvent) {
        let cb = self.on_event.lock().ok().and_then(|g| g.clone());
        if let Some(cb) = cb {
            cb(ev);
        }
    }

    /// 记录会话级零污染权限授权记忆（写入 SQLite `session_permission_grants`）。
    pub fn record_session_grant(
        &self,
        flow_id: &str,
        grant_key: &str,
        tool_name: &str,
    ) -> Result<(), PermissionGatewayError> {
        let gk = grant_key.trim();
        if gk.is_empty() {
            return Err(PermissionGatewayError::InvalidInput(
                "grant_key 不能为空".into(),
            ));
        }
        self.store
            .insert_session_permission_grant(flow_id, gk, tool_name, "session")?;
        Ok(())
    }

    /// 列出指定会话当前全部活跃挂起的待审卡片摘要。
    pub fn list_pending(&self, flow_id: &str) -> Vec<PendingPermissionSummary> {
        let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<_> = guard
            .values()
            .filter(|e| e.summary.flow_id == flow_id)
            .map(|e| e.summary.clone())
            .collect();
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        out
    }

    /// 查询单条挂起待审卡片的完整元数据摘要。
    pub fn get_pending(&self, approval_id: &str) -> Option<PendingPermissionSummary> {
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(approval_id)
            .map(|e| e.summary.clone())
    }

    /// 严格按顺序执行 5 步管线中的前 3 步：
    /// 1) 铁律 4：Workflow 节点物理锁绝对优先（高于 `rank = 4`）
    /// 2) 铁律 2：高危命令、越出工作区写（含软链逃逸）与 `.git/` 写入红线
    /// 3) 会话级授权查表与安全秩自动放行判定
    pub fn evaluate_immediate(&self, req: &GatewayPermissionRequest) -> GatewayPreDecision {
        let (is_shell, is_file_mut, command, target_paths, effective_args) =
            normalized_effective_inputs(req);

        // ── Step 1（铁律 4）：Workflow 节点物理锁绝对优先，绝不被 rank=4 穿透 ──
        if req.session_kind == GatewaySessionKind::WorkflowNode {
            let lock = req.workflow_lock.clone().unwrap_or_default();
            if let Some(reason) = self.check_workflow_physical_lock(
                req,
                &lock,
                is_shell,
                is_file_mut,
                command.as_deref(),
                &target_paths,
                &effective_args,
            ) {
                return GatewayPreDecision::Deny(reason);
            }
        }

        // ── Step 2（铁律 2）：高危命令 + 越界写（含软链逃逸）+ `.git/` 写红线 ──
        let stage_dir = req
            .workflow_lock
            .as_ref()
            .and_then(|l| l.stage_dir.as_deref());
        let mut destructive_reason: Option<String> = None;

        if let Some(ref cmd) = command {
            if let Some(reason) = is_destructive_command(cmd) {
                destructive_reason = Some(reason.to_string());
            } else if is_shell
                && shell_mutates_rel_prefix_in_workspace(cmd, Some(&req.workspace_root), ".git")
            {
                destructive_reason = Some("Shell 命令试图修改 `.git` 目录，禁止自动放行".into());
            }
        }

        let checks_write_paths = is_file_mut
            || (!is_shell
                && !is_readonly_tool_name(&req.tool_name, &req.tool_kind)
                && !target_paths.is_empty());
        if destructive_reason.is_none() && checks_write_paths {
            for raw_path in &target_paths {
                if touches_dot_git(&req.workspace_root, raw_path) {
                    destructive_reason =
                        Some(format!("写入受保护 `.git` 目录禁止自动放行: {raw_path}"));
                    break;
                }
                if !is_path_inside_stage(raw_path, &req.workspace_root, stage_dir)
                    && !is_path_within_workspace(&req.workspace_root, raw_path)
                {
                    destructive_reason = Some(format!(
                        "目标路径越出工作区边界（含符号链接展开），禁止自动放行: {raw_path}"
                    ));
                    break;
                }
            }
        }

        // 未能提取出真实命令的 Shell 调用或未能提取出目标路径的文件写调用：按 fail-closed 视作未验风险，
        // 禁止凭 session_permission_grants 或 rank<=3 自动放行，且禁止生成会话泛化授权。
        let unverified_mutation =
            (is_shell && command.is_none()) || (is_file_mut && target_paths.is_empty());
        if destructive_reason.is_none() && unverified_mutation {
            destructive_reason = Some(if is_shell {
                "无法解析 Shell 命令正文，已按 fail-closed 禁止自动放行".into()
            } else {
                "无法解析文件写入目标路径，已按 fail-closed 禁止自动放行".into()
            });
        }

        if destructive_reason.is_some() {
            // 仅在 PlainChat 且用户显式切至 rank=4 全放行原生模式时遵循全放行语义；
            // 其余全部（rank<=3、任意 session_permission_grants、WorkflowNode 全秩）强制人工弹窗且禁生成会话授权。
            if req.session_kind == GatewaySessionKind::PlainChat
                && req.permission_rank >= 4
                && !req.is_plan_mode
                && !req.force_human_approval
            {
                return GatewayPreDecision::Allow {
                    outbound_decision: PermissionReplyDecision::AllowOnce,
                    source: AutoApproveSource::PlainChatFullAccess,
                };
            }
            return GatewayPreDecision::NeedsHuman {
                is_destructive: true,
                destructive_reason,
                allow_session_grant: false,
                grant_key: None,
                candidate_grant_keys: Vec::new(),
            };
        }

        // Plan 退出审批恒需人类确认，绝不自动放行或生成会话泛化授权
        if req
            .plan_markdown
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
        {
            return GatewayPreDecision::NeedsHuman {
                is_destructive: false,
                destructive_reason: None,
                allow_session_grant: false,
                grant_key: None,
                candidate_grant_keys: Vec::new(),
            };
        }

        let canonical_tool = canonical_tool_token(&req.tool_name, &req.tool_kind);
        let (allow_session_grant, grant_key, candidate_grant_keys) =
            compute_grant_keys(is_shell, &canonical_tool, command.as_deref());

        // ── Step 3：session_permission_grants 查表与安全秩自动放行 ──
        if !req.bypass_session_grants
            && self
                .find_effective_session_grant(&req.flow_id, &req.node_key, &candidate_grant_keys)
                .is_some()
        {
            return GatewayPreDecision::Allow {
                outbound_decision: PermissionReplyDecision::AllowOnce,
                source: AutoApproveSource::SessionGrant,
            };
        }

        let effective_rank = if req.is_plan_mode {
            1
        } else {
            req.permission_rank.clamp(1, 4)
        };
        if !req.force_human_approval {
            if effective_rank >= 4 {
                let src = if req.session_kind == GatewaySessionKind::PlainChat {
                    AutoApproveSource::PlainChatFullAccess
                } else {
                    AutoApproveSource::PermissionRank
                };
                return GatewayPreDecision::Allow {
                    outbound_decision: PermissionReplyDecision::AllowOnce,
                    source: src,
                };
            }
            if effective_rank == 3 {
                return GatewayPreDecision::Allow {
                    outbound_decision: PermissionReplyDecision::AllowOnce,
                    source: AutoApproveSource::PermissionRank,
                };
            }
            if effective_rank == 2 && is_file_mut && !is_shell {
                return GatewayPreDecision::Allow {
                    outbound_decision: PermissionReplyDecision::AllowOnce,
                    source: AutoApproveSource::PermissionRank,
                };
            }
        }

        GatewayPreDecision::NeedsHuman {
            is_destructive: false,
            destructive_reason: None,
            allow_session_grant,
            grant_key,
            candidate_grant_keys,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_workflow_physical_lock(
        &self,
        req: &GatewayPermissionRequest,
        lock: &WorkflowPhysicalLock,
        is_shell: bool,
        is_file_mut: bool,
        command: Option<&str>,
        target_paths: &[String],
        effective_args: &str,
    ) -> Option<String> {
        let effective_write_scope = if lock.readonly_role {
            Some(WriteScope::None)
        } else {
            lock.write_scope
        };
        let rule_opts = PreToolRuleOptions {
            workspace_root: Some(req.workspace_root.clone()),
            disallow_native_ask: true,
            disallow_native_subagent: lock.disallow_native_subagent,
            readonly_zeroflow: lock.readonly_zeroflow,
            allow_shell: lock.allow_shell,
            zf_bin: lock.zf_bin.clone(),
            protect_secrets: lock.protect_secrets,
            forbidden_write_paths: lock.forbidden_write_paths.clone(),
            shell_mode: lock.shell_mode,
            write_scope: effective_write_scope,
            stage_dir: lock.stage_dir.clone(),
            allowed_write_paths: lock.allowed_write_paths.clone(),
            extra_denied_shell_patterns: Vec::new(),
        };

        if let PreToolVerdict::Deny(reason) =
            evaluate_pre_tool(&req.tool_name, effective_args, &rule_opts)
        {
            return Some(reason);
        }

        // 对结构化 target_paths 补充精确物理锁校验（防原生事件仅填充 target_paths 而不填 arguments_json）
        if is_file_mut {
            if lock.readonly_role || matches!(effective_write_scope, Some(WriteScope::None)) {
                return Some("工作流物理锁拦截：当前只读角色禁止执行任何文件写入或编辑操作。".into());
            }
            for raw_path in target_paths {
                let in_stage =
                    is_path_inside_stage(raw_path, &req.workspace_root, lock.stage_dir.as_deref());
                if lock.readonly_zeroflow
                    && !in_stage
                    && path_str_targets_zeroflow(raw_path, Some(&req.workspace_root))
                {
                    return Some(
                        "工作流物理锁拦截：`.zeroflow` 对所有 AI 严格只读，禁止写入或编辑（高于全放行权限模式）。"
                            .into(),
                    );
                }
                for prefix in &lock.forbidden_write_paths {
                    let clean = prefix.trim();
                    if !clean.is_empty()
                        && path_str_targets_rel_prefix(raw_path, Some(&req.workspace_root), clean)
                    {
                        return Some(format!(
                            "工作流物理锁拦截：禁止写入工作流禁写路径 `{clean}`（目标: {raw_path}）。"
                        ));
                    }
                }
                if lock.enforce_workspace_bounds
                    && !in_stage
                    && !is_path_within_workspace(&req.workspace_root, raw_path)
                {
                    return Some(format!(
                        "工作流物理锁拦截：目标路径 `{raw_path}` 越出工作区边界（含符号链接展开），禁止穿透。"
                    ));
                }
            }
        }

        if is_shell {
            if let Some(cmd) = command {
                let synth = serde_json::json!({ "command": cmd }).to_string();
                if let PreToolVerdict::Deny(reason) =
                    evaluate_pre_tool(&req.tool_name, &synth, &rule_opts)
                {
                    return Some(reason);
                }
            }
        }

        None
    }

    /// 评估权限请求并在需要人工裁决时阻塞等待，直至人工裁决、兄弟卡批放行或会话撤回。
    pub async fn evaluate_and_wait(&self, req: GatewayPermissionRequest) -> PermissionGatewayOutcome {
        self.evaluate_and_wait_with_notifier(req, None).await
    }

    /// 与 `evaluate_and_wait` 相同，在落盘审批单并进入挂起等待前先触发 `on_opened` 回调推送 UI。
    pub async fn evaluate_and_wait_with_notifier(
        &self,
        req: GatewayPermissionRequest,
        on_opened: Option<&(dyn Fn(&PendingPermissionSummary) + Send + Sync)>,
    ) -> PermissionGatewayOutcome {
        let pre = self.evaluate_immediate(&req);
        let (is_destructive, destructive_reason, allow_session_grant, grant_key, candidate_grant_keys) =
            match pre {
                GatewayPreDecision::Allow {
                    outbound_decision,
                    source,
                } => {
                    return PermissionGatewayOutcome::Allow {
                        approval_id: None,
                        outbound_decision: downgrade_allow_for_outbound(outbound_decision),
                        updated_input_json: None,
                        auto_approved: true,
                        auto_source: Some(source),
                        recorded_grant_key: None,
                    };
                }
                GatewayPreDecision::Deny(reason) => {
                    return PermissionGatewayOutcome::Deny {
                        approval_id: None,
                        reason,
                        feedback: None,
                        by_physical_lock: true,
                        by_headless: false,
                    };
                }
                GatewayPreDecision::NeedsHuman {
                    is_destructive,
                    destructive_reason,
                    allow_session_grant,
                    grant_key,
                    candidate_grant_keys,
                } => (
                    is_destructive,
                    destructive_reason,
                    allow_session_grant,
                    grant_key,
                    candidate_grant_keys,
                ),
            };

        let (_, _, command, target_paths, effective_args) = normalized_effective_inputs(&req);
        let display_reason = build_display_reason(&req, destructive_reason.as_deref());

        // 无人值守/无头模式快速 fail-closed，绝不永久挂死
        if req.headless || self.headless {
            return PermissionGatewayOutcome::Deny {
                approval_id: None,
                reason: format!(
                    "无人值守模式无法拉起人工权限审批，已按 fail-closed 拒绝：{display_reason}"
                ),
                feedback: None,
                by_physical_lock: false,
                by_headless: true,
            };
        }

        let (summary, rx) = match self.register_pending_approval(
            &req,
            command,
            target_paths,
            effective_args,
            display_reason,
            is_destructive,
            destructive_reason,
            allow_session_grant,
            grant_key.clone(),
            candidate_grant_keys.clone(),
        ) {
            Ok(pair) => pair,
            Err(err) => {
                return PermissionGatewayOutcome::Deny {
                    approval_id: None,
                    reason: format!("创建权限审批单失败，已按 fail-closed 拒绝：{err}"),
                    feedback: None,
                    by_physical_lock: false,
                    by_headless: false,
                };
            }
        };

        let approval_id = summary.approval_id.clone();
        let mut wait_guard = PendingWaitGuard {
            gateway: self.clone(),
            approval_id: approval_id.clone(),
            flow_id: req.flow_id.clone(),
            session_generation: req.session_generation,
            armed: true,
        };

        // TOCTOU 竞态闭合：登记挂起后立刻复查一次授权记忆，避免并发 AllowSession 擦肩而过留下卡死卡片
        if let Some(matched_key) = self.try_auto_approve_after_register(
            &req.flow_id,
            &approval_id,
            &summary.node_key,
            req.bypass_session_grants,
            is_destructive,
            allow_session_grant,
            summary.plan_markdown.is_none(),
            &candidate_grant_keys,
        ) {
            wait_guard.disarm();
            return PermissionGatewayOutcome::Allow {
                approval_id: Some(approval_id),
                outbound_decision: PermissionReplyDecision::AllowOnce,
                updated_input_json: None,
                auto_approved: true,
                auto_source: Some(AutoApproveSource::SessionGrant),
                recorded_grant_key: Some(matched_key),
            };
        }

        if self
            .store
            .get_approval(&approval_id)
            .is_ok_and(|rec| rec.status == ApprovalStatus::Pending)
        {
            self.emit_event(PermissionGatewayEvent::Opened(summary.clone()));
            if let Some(cb) = on_opened {
                cb(&summary);
            }
        }

        // 同时监听 PermissionGateway 直推通道与既有 ApprovalHub 通道（biased 优先 rx，消除竞态窗口）
        let decision = tokio::select! {
            biased;
            res = rx => {
                match res {
                    Ok(dec) => dec,
                    Err(_) => GatewayDecision {
                        approval_id: approval_id.clone(),
                        outbound_decision: PermissionReplyDecision::Cancel,
                        original_decision: PermissionReplyDecision::Cancel,
                        feedback: Some("权限审批等待通道已关闭".into()),
                        updated_input_json: None,
                        auto_approved: false,
                        granted_key: None,
                    },
                }
            }
            hub_res = self.approval_hub.wait_for_resolution(&approval_id) => {
                self.handle_legacy_hub_resolution(
                    &req.flow_id,
                    &summary.node_key,
                    &approval_id,
                    &req.tool_name,
                    is_destructive,
                    allow_session_grant,
                    grant_key.as_deref(),
                    hub_res,
                )
            }
        };
        wait_guard.disarm();

        match decision.outbound_decision {
            PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession => {
                PermissionGatewayOutcome::Allow {
                    approval_id: Some(decision.approval_id),
                    outbound_decision: PermissionReplyDecision::AllowOnce,
                    updated_input_json: decision.updated_input_json,
                    auto_approved: decision.auto_approved,
                    auto_source: decision
                        .auto_approved
                        .then_some(AutoApproveSource::SessionGrant),
                    recorded_grant_key: decision.granted_key,
                }
            }
            PermissionReplyDecision::Deny => {
                let reason = decision
                    .feedback
                    .clone()
                    .unwrap_or_else(|| "用户拒绝了该工具调用".into());
                PermissionGatewayOutcome::Deny {
                    approval_id: Some(decision.approval_id),
                    reason,
                    feedback: decision.feedback,
                    by_physical_lock: false,
                    by_headless: false,
                }
            }
            PermissionReplyDecision::Cancel => PermissionGatewayOutcome::Cancel {
                approval_id: Some(decision.approval_id),
                reason: decision
                    .feedback
                    .unwrap_or_else(|| "权限审批已取消".into()),
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn register_pending_approval(
        &self,
        req: &GatewayPermissionRequest,
        command: Option<String>,
        target_paths: Vec<String>,
        effective_args: String,
        display_reason: String,
        is_destructive: bool,
        destructive_reason: Option<String>,
        allow_session_grant: bool,
        grant_key: Option<String>,
        candidate_grant_keys: Vec<String>,
    ) -> Result<(PendingPermissionSummary, oneshot::Receiver<GatewayDecision>), PermissionGatewayError> {
        let title = if req.title.trim().is_empty() {
            build_default_title(&req.tool_name, command.as_deref(), &target_paths)
        } else {
            req.title.trim().to_string()
        };
        let action = canonical_tool_token(&req.tool_name, &req.tool_kind);
        let resource = req
            .resource_override
            .clone()
            .or_else(|| command.clone())
            .or_else(|| (!target_paths.is_empty()).then(|| target_paths.join(", ")))
            .unwrap_or_else(|| effective_args.clone());

        let source = match req.source {
            PermissionRequestSource::NativeCallback => "runtime_native",
            PermissionRequestSource::HookPreTool => "hook_pre_tool",
            PermissionRequestSource::McpPermissionRequest => "mcp",
        };
        let payload = ApprovalPayload::Permission {
            title: title.clone(),
            action: if action.is_empty() {
                "tool".into()
            } else {
                action
            },
            resource,
            reason: display_reason.clone(),
            is_destructive: Some(is_destructive),
            allow_session_grant: Some(allow_session_grant),
            subagent_id: req.subagent_id.clone(),
            subagent_title: req.subagent_title.clone(),
            plan_markdown: req.plan_markdown.clone(),
            source: Some(source.to_string()),
        };
        let node_key = normalize_node_key(&req.node_key);
        let apr = self.approval_hub.create_approval(
            &req.flow_id,
            node_key,
            ApprovalKind::Permission,
            payload,
            req.resume_session_id.as_deref(),
        )?;

        let summary = PendingPermissionSummary {
            approval_id: apr.approval_id.clone(),
            flow_id: req.flow_id.clone(),
            node_key: node_key.to_string(),
            source: req.source,
            request_id: req.request_id.clone(),
            turn_id: req.turn_id.clone(),
            session_generation: req.session_generation,
            subagent_id: req.subagent_id.clone(),
            subagent_title: req.subagent_title.clone(),
            tool_name: req.tool_name.clone(),
            tool_kind: req.tool_kind.clone(),
            title,
            command,
            target_paths,
            arguments_json: effective_args,
            plan_markdown: req.plan_markdown.clone(),
            reason: display_reason,
            is_destructive,
            destructive_reason,
            allow_session_grant,
            grant_key,
            created_at: apr.created_at,
        };

        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                apr.approval_id.clone(),
                PendingEntry {
                    summary: summary.clone(),
                    node_key: node_key.to_string(),
                    bypass_session_grants: req.bypass_session_grants,
                    candidate_grant_keys,
                    responder: tx,
                },
            );
        Ok((summary, rx))
    }

    fn find_effective_session_grant(
        &self,
        flow_id: &str,
        node_key: &str,
        candidate_grant_keys: &[String],
    ) -> Option<(String, ApprovalVerdict)> {
        let norm_node = normalize_node_key(node_key);
        for key in candidate_grant_keys {
            if self
                .store
                .has_session_permission_grant(flow_id, key)
                .unwrap_or(false)
            {
                return Some((key.clone(), ApprovalVerdict::AllowForFlow));
            }
            let scoped_key = node_scoped_grant_key(norm_node, key);
            if self
                .store
                .has_session_permission_grant(flow_id, &scoped_key)
                .unwrap_or(false)
            {
                return Some((scoped_key, ApprovalVerdict::AllowForNode));
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn try_auto_approve_after_register(
        &self,
        flow_id: &str,
        approval_id: &str,
        node_key: &str,
        bypass_session_grants: bool,
        is_destructive: bool,
        allow_session_grant: bool,
        is_not_plan: bool,
        candidate_grant_keys: &[String],
    ) -> Option<String> {
        if bypass_session_grants || is_destructive || !allow_session_grant || !is_not_plan {
            return None;
        }
        let (matched_key, matched_verdict) =
            self.find_effective_session_grant(flow_id, node_key, candidate_grant_keys)?;
        let Ok(true) = self.store.try_resolve_approval_cas_typed(
            approval_id,
            ApprovalStatus::Resolved,
            &matched_verdict,
        ) else {
            return None;
        };
        let _ = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(approval_id);
        Some(matched_key)
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_legacy_hub_resolution(
        &self,
        flow_id: &str,
        node_key: &str,
        approval_id: &str,
        tool_name: &str,
        is_destructive: bool,
        allow_session_grant: bool,
        grant_key: Option<&str>,
        hub_res: Result<WaitOutcome, ApprovalError>,
    ) -> GatewayDecision {
        let _ = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(approval_id);

        match hub_res {
            Ok(WaitOutcome::Resolved { verdict, .. }) => match verdict {
                ApprovalVerdict::AllowOnce | ApprovalVerdict::Approve { .. } => {
                    self.emit_event(PermissionGatewayEvent::Resolved {
                        flow_id: flow_id.to_string(),
                        approval_id: approval_id.to_string(),
                        outbound_decision: decision_label(PermissionReplyDecision::AllowOnce).into(),
                        feedback: None,
                        auto_approved: false,
                    });
                    GatewayDecision {
                        approval_id: approval_id.to_string(),
                        outbound_decision: PermissionReplyDecision::AllowOnce,
                        original_decision: PermissionReplyDecision::AllowOnce,
                        feedback: None,
                        updated_input_json: None,
                        auto_approved: false,
                        granted_key: None,
                    }
                }
                ApprovalVerdict::AllowForNode => {
                    let norm_node = normalize_node_key(node_key);
                    let mut recorded_grant = None;
                    if allow_session_grant && !is_destructive {
                        if let Some(gk) = grant_key {
                            let scoped_key = node_scoped_grant_key(norm_node, gk);
                            if self
                                .store
                                .insert_session_permission_grant(
                                    flow_id,
                                    &scoped_key,
                                    tool_name,
                                    "node",
                                )
                                .is_ok()
                            {
                                recorded_grant = Some(scoped_key);
                                let _ = self.batch_approve_matching_siblings_scoped(
                                    flow_id,
                                    approval_id,
                                    gk,
                                    Some(norm_node),
                                );
                            }
                        }
                    }
                    self.emit_event(PermissionGatewayEvent::Resolved {
                        flow_id: flow_id.to_string(),
                        approval_id: approval_id.to_string(),
                        outbound_decision: decision_label(PermissionReplyDecision::AllowOnce).into(),
                        feedback: None,
                        auto_approved: false,
                    });
                    GatewayDecision {
                        approval_id: approval_id.to_string(),
                        outbound_decision: PermissionReplyDecision::AllowOnce,
                        original_decision: PermissionReplyDecision::AllowSession,
                        feedback: None,
                        updated_input_json: None,
                        auto_approved: false,
                        granted_key: recorded_grant,
                    }
                }
                ApprovalVerdict::AllowForFlow => {
                    let mut recorded_grant = None;
                    if allow_session_grant && !is_destructive {
                        if let Some(gk) = grant_key {
                            if self
                                .store
                                .insert_session_permission_grant(flow_id, gk, tool_name, "session")
                                .is_ok()
                            {
                                recorded_grant = Some(gk.to_string());
                                let _ = self.batch_approve_matching_siblings(
                                    flow_id,
                                    approval_id,
                                    gk,
                                );
                            }
                        }
                    }
                    self.emit_event(PermissionGatewayEvent::Resolved {
                        flow_id: flow_id.to_string(),
                        approval_id: approval_id.to_string(),
                        outbound_decision: decision_label(PermissionReplyDecision::AllowOnce).into(),
                        feedback: None,
                        auto_approved: false,
                    });
                    GatewayDecision {
                        approval_id: approval_id.to_string(),
                        outbound_decision: PermissionReplyDecision::AllowOnce,
                        original_decision: PermissionReplyDecision::AllowSession,
                        feedback: None,
                        updated_input_json: None,
                        auto_approved: false,
                        granted_key: recorded_grant,
                    }
                }
                ApprovalVerdict::Deny { reason } => {
                    self.emit_event(PermissionGatewayEvent::Resolved {
                        flow_id: flow_id.to_string(),
                        approval_id: approval_id.to_string(),
                        outbound_decision: decision_label(PermissionReplyDecision::Deny).into(),
                        feedback: Some(reason.clone()),
                        auto_approved: false,
                    });
                    GatewayDecision {
                        approval_id: approval_id.to_string(),
                        outbound_decision: PermissionReplyDecision::Deny,
                        original_decision: PermissionReplyDecision::Deny,
                        feedback: Some(reason),
                        updated_input_json: None,
                        auto_approved: false,
                        granted_key: None,
                    }
                }
                ApprovalVerdict::Dismissed { reason } => {
                    let msg = reason.unwrap_or_else(|| "权限审批已取消".into());
                    self.emit_event(PermissionGatewayEvent::Withdrawn {
                        flow_id: flow_id.to_string(),
                        approval_id: approval_id.to_string(),
                        session_generation: None,
                        reason: msg.clone(),
                    });
                    GatewayDecision {
                        approval_id: approval_id.to_string(),
                        outbound_decision: PermissionReplyDecision::Cancel,
                        original_decision: PermissionReplyDecision::Cancel,
                        feedback: Some(msg),
                        updated_input_json: None,
                        auto_approved: false,
                        granted_key: None,
                    }
                }
                other => {
                    let msg = format!("不支持的权限审批裁决类型，已按 fail-closed 拒绝: {other:?}");
                    GatewayDecision {
                        approval_id: approval_id.to_string(),
                        outbound_decision: PermissionReplyDecision::Deny,
                        original_decision: PermissionReplyDecision::Deny,
                        feedback: Some(msg),
                        updated_input_json: None,
                        auto_approved: false,
                        granted_key: None,
                    }
                }
            },
            Err(_) => {
                let msg = "权限审批已被中断或取消".to_string();
                self.emit_event(PermissionGatewayEvent::Withdrawn {
                    flow_id: flow_id.to_string(),
                    approval_id: approval_id.to_string(),
                    session_generation: None,
                    reason: msg.clone(),
                });
                GatewayDecision {
                    approval_id: approval_id.to_string(),
                    outbound_decision: PermissionReplyDecision::Cancel,
                    original_decision: PermissionReplyDecision::Cancel,
                    feedback: Some(msg),
                    updated_input_json: None,
                    auto_approved: false,
                    granted_key: None,
                }
            }
        }
    }

    /// 人类提交权限审批裁决（CAS 原子落盘 + 铁律 1 零污染降级 + 铁律 3 兄弟卡并发批放行）。
    pub async fn resolve_human_verdict(
        &self,
        flow_id: &str,
        approval_id: &str,
        decision: PermissionReplyDecision,
        feedback: Option<String>,
    ) -> Result<ResolvedBatch, PermissionGatewayError> {
        self.resolve_human_verdict_with_input(flow_id, approval_id, decision, feedback, None)
            .await
    }

    /// 与 `resolve_human_verdict` 相同，额外支持携带 `updated_input_json` 参数改写。
    pub async fn resolve_human_verdict_with_input(
        &self,
        flow_id: &str,
        approval_id: &str,
        decision: PermissionReplyDecision,
        feedback: Option<String>,
        updated_input_json: Option<String>,
    ) -> Result<ResolvedBatch, PermissionGatewayError> {
        let clean_feedback = feedback
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let pending_meta = {
            let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(approval_id).map(|e| {
                (
                    e.summary.flow_id.clone(),
                    e.summary.tool_name.clone(),
                    e.summary.is_destructive,
                    e.summary.allow_session_grant,
                    e.summary.grant_key.clone(),
                )
            })
        };
        let (actual_flow_id, tool_name, is_destructive, allow_session_grant, grant_key) =
            match pending_meta {
                Some(meta) => meta,
                None => {
                    let rec = self.store.get_approval(approval_id).map_err(|e| match e {
                        StoreError::NotFound(_) => {
                            PermissionGatewayError::AlreadyResolved(approval_id.to_string())
                        }
                        other => PermissionGatewayError::Store(other),
                    })?;
                    (rec.flow_id, String::new(), true, false, None)
                }
            };

        if actual_flow_id != flow_id {
            return Err(PermissionGatewayError::FlowMismatch {
                approval_id: approval_id.to_string(),
                requested_flow_id: flow_id.to_string(),
                actual_flow_id,
            });
        }

        // 铁律 2 二次纵深防御：即使调用方强传 AllowSession，高危或禁泛化卡片绝不落盘会话授权
        let effective_grant = if decision == PermissionReplyDecision::AllowSession
            && allow_session_grant
            && !is_destructive
        {
            grant_key
        } else {
            None
        };

        let (target_status, approval_verdict) = match decision {
            PermissionReplyDecision::AllowOnce => {
                (ApprovalStatus::Resolved, ApprovalVerdict::AllowOnce)
            }
            PermissionReplyDecision::AllowSession => {
                if effective_grant.is_some() {
                    (ApprovalStatus::Resolved, ApprovalVerdict::AllowForFlow)
                } else {
                    (ApprovalStatus::Resolved, ApprovalVerdict::AllowOnce)
                }
            }
            PermissionReplyDecision::Deny => (
                ApprovalStatus::Resolved,
                ApprovalVerdict::Deny {
                    reason: clean_feedback
                        .clone()
                        .unwrap_or_else(|| "用户拒绝了该工具调用".into()),
                },
            ),
            PermissionReplyDecision::Cancel => (
                ApprovalStatus::Cancelled,
                ApprovalVerdict::Dismissed {
                    reason: clean_feedback.clone(),
                },
            ),
        };

        // 强类型 SQLite CAS 原子提交（杜绝并发双击与非规范 JSON 写入）
        let won = self.store.try_resolve_approval_cas_typed(
            approval_id,
            target_status,
            &approval_verdict,
        )?;
        if !won {
            return Err(PermissionGatewayError::AlreadyResolved(
                approval_id.to_string(),
            ));
        }

        // 铁律 1：外发回传决策始终降级为 AllowOnce（绝不让外部 CLI 写脏全局规则文件）
        let outbound_decision = downgrade_allow_for_outbound(decision);

        let grant_insert_res = if let Some(ref gk) = effective_grant {
            self.store
                .insert_session_permission_grant(flow_id, gk, &tool_name, "session")
        } else {
            Ok(())
        };
        let recorded_grant = if grant_insert_res.is_ok() {
            effective_grant.clone()
        } else {
            None
        };

        // 无论会话授权落盘是否异常，CAS 既已提交，必须立即唤醒主等待方，杜绝等待方永久挂死
        let primary_entry = self
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(approval_id);
        if let Some(entry) = primary_entry {
            let _ = entry.responder.send(GatewayDecision {
                approval_id: approval_id.to_string(),
                outbound_decision,
                original_decision: decision,
                feedback: clean_feedback.clone(),
                updated_input_json,
                auto_approved: false,
                granted_key: recorded_grant.clone(),
            });
        }
        self.emit_event(PermissionGatewayEvent::Resolved {
            flow_id: flow_id.to_string(),
            approval_id: approval_id.to_string(),
            outbound_decision: decision_label(outbound_decision).into(),
            feedback: clean_feedback,
            auto_approved: false,
        });
        grant_insert_res?;

        // 铁律 3：并发兄弟待审卡自动批放行（仅同 flow_id、非高危、非 Plan 且命中新授权键）
        let auto_approved_siblings = if let Some(ref gk) = recorded_grant {
            self.batch_approve_matching_siblings(flow_id, approval_id, gk)
        } else {
            Vec::new()
        };

        Ok(ResolvedBatch {
            primary_approval_id: approval_id.to_string(),
            outbound_decision,
            recorded_grant_key: recorded_grant,
            auto_approved_siblings,
        })
    }

    fn batch_approve_matching_siblings(
        &self,
        flow_id: &str,
        exclude_approval_id: &str,
        grant_key: &str,
    ) -> Vec<String> {
        self.batch_approve_matching_siblings_scoped(flow_id, exclude_approval_id, grant_key, None)
    }

    fn batch_approve_matching_siblings_scoped(
        &self,
        flow_id: &str,
        exclude_approval_id: &str,
        grant_key: &str,
        node_scope: Option<&str>,
    ) -> Vec<String> {
        let (target_verdict, recorded_key) = match node_scope {
            Some(nk) => (
                ApprovalVerdict::AllowForNode,
                node_scoped_grant_key(nk, grant_key),
            ),
            None => (ApprovalVerdict::AllowForFlow, grant_key.to_string()),
        };
        let candidate_ids: Vec<String> = {
            let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut ids: Vec<(String, String)> = guard
                .values()
                .filter(|e| {
                    e.summary.flow_id == flow_id
                        && e.summary.approval_id != exclude_approval_id
                        && !e.summary.is_destructive
                        && !e.bypass_session_grants
                        && e.summary.allow_session_grant
                        && e.summary.plan_markdown.is_none()
                        && node_scope.is_none_or(|nk| e.node_key == nk)
                        && e.candidate_grant_keys.iter().any(|k| k == grant_key)
                })
                .map(|e| (e.summary.created_at.clone(), e.summary.approval_id.clone()))
                .collect();
            ids.sort();
            ids.into_iter().map(|(_, id)| id).collect()
        };

        let mut approved = Vec::new();
        for sib_id in candidate_ids {
            let Ok(true) = self.store.try_resolve_approval_cas_typed(
                &sib_id,
                ApprovalStatus::Resolved,
                &target_verdict,
            ) else {
                continue;
            };
            let removed = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&sib_id);
            if let Some(entry) = removed {
                let _ = entry.responder.send(GatewayDecision {
                    approval_id: sib_id.clone(),
                    outbound_decision: PermissionReplyDecision::AllowOnce,
                    original_decision: PermissionReplyDecision::AllowSession,
                    feedback: None,
                    updated_input_json: None,
                    auto_approved: true,
                    granted_key: Some(recorded_key.clone()),
                });
            }
            self.emit_event(PermissionGatewayEvent::Resolved {
                flow_id: flow_id.to_string(),
                approval_id: sib_id.clone(),
                outbound_decision: decision_label(PermissionReplyDecision::AllowOnce).into(),
                feedback: None,
                auto_approved: true,
            });
            approved.push(sib_id);
        }
        approved
    }

    /// 底层会话崩溃或关闭时同步撤回指定 `(flow_id, session_generation)` 的全部挂起审批，
    /// 先拍快照再逐条尝试 CAS 置为 `Cancelled`，仅 CAS 获胜项才移除并发送撤回通知，避免覆盖并发已裁决结果。
    pub fn withdraw_for_session_sync(&self, flow_id: &str, session_generation: u64) -> Vec<String> {
        let candidate_ids: Vec<String> = {
            let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut ids: Vec<String> = guard
                .iter()
                .filter(|(_, e)| {
                    e.summary.flow_id == flow_id
                        && e.summary.session_generation == Some(session_generation)
                })
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            ids
        };

        let reason = format!(
            "运行时会话（generation={session_generation}）已退出，自动撤回未决权限审批"
        );
        self.finalize_withdrawals(flow_id, Some(session_generation), candidate_ids, reason)
            .into_iter()
            .map(|s| s.approval_id)
            .collect()
    }

    /// 底层会话崩溃或关闭时撤回指定 `(flow_id, session_generation)` 的全部挂起审批（异步兼容入口）。
    pub async fn withdraw_for_session(&self, flow_id: &str, session_generation: u64) -> Vec<String> {
        self.withdraw_for_session_sync(flow_id, session_generation)
    }

    /// 收到 Runtime 原生 `PermissionWithdrawn(request_id)` 时精确撤回匹配的挂起审批卡，
    /// 返回被实际撤回的卡片摘要列表（供调用方联动恢复子代理 `waiting -> running` 状态）。
    pub fn withdraw_for_request_id(
        &self,
        flow_id: &str,
        request_id: &str,
    ) -> Vec<PendingPermissionSummary> {
        let req_id = request_id.trim();
        if req_id.is_empty() {
            return Vec::new();
        }
        let candidate_ids: Vec<String> = {
            let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut ids: Vec<String> = guard
                .iter()
                .filter(|(_, e)| {
                    e.summary.flow_id == flow_id
                        && e.summary.request_id.as_deref() == Some(req_id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            ids
        };

        let reason = format!("运行时主动撤回权限请求（request_id={req_id}）");
        self.finalize_withdrawals(flow_id, None, candidate_ids, reason)
    }

    /// 会话整体中止时同步撤回指定 `flow_id` 下的全部活跃挂起审批。
    pub fn withdraw_for_flow_sync(&self, flow_id: &str) -> Vec<String> {
        let candidate_ids: Vec<String> = {
            let guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut ids: Vec<String> = guard
                .iter()
                .filter(|(_, e)| e.summary.flow_id == flow_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.sort();
            ids
        };

        let reason = "会话已中止，自动撤回未决权限审批".to_string();
        self.finalize_withdrawals(flow_id, None, candidate_ids, reason)
            .into_iter()
            .map(|s| s.approval_id)
            .collect()
    }

    /// 会话整体中止时撤回指定 `flow_id` 下的全部活跃挂起审批（异步兼容入口）。
    pub async fn withdraw_for_flow(&self, flow_id: &str) -> Vec<String> {
        self.withdraw_for_flow_sync(flow_id)
    }

    fn finalize_withdrawals(
        &self,
        flow_id: &str,
        session_generation: Option<u64>,
        candidate_ids: Vec<String>,
        reason: String,
    ) -> Vec<PendingPermissionSummary> {
        let mut withdrawn = Vec::with_capacity(candidate_ids.len());
        let verdict = ApprovalVerdict::Dismissed {
            reason: Some(reason.clone()),
        };
        for approval_id in candidate_ids {
            let Ok(true) = self.store.try_resolve_approval_cas_typed(
                &approval_id,
                ApprovalStatus::Cancelled,
                &verdict,
            ) else {
                continue;
            };
            let removed = self
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&approval_id);
            let mut effective_gen = session_generation;
            if let Some(entry) = removed {
                if effective_gen.is_none() {
                    effective_gen = entry.summary.session_generation;
                }
                let summary = entry.summary;
                let _ = entry.responder.send(GatewayDecision {
                    approval_id: approval_id.clone(),
                    outbound_decision: PermissionReplyDecision::Cancel,
                    original_decision: PermissionReplyDecision::Cancel,
                    feedback: Some(reason.clone()),
                    updated_input_json: None,
                    auto_approved: false,
                    granted_key: None,
                });
                withdrawn.push(summary);
            }
            self.emit_event(PermissionGatewayEvent::Withdrawn {
                flow_id: flow_id.to_string(),
                approval_id: approval_id.clone(),
                session_generation: effective_gen,
                reason: reason.clone(),
            });
        }
        withdrawn
    }
}

fn normalize_node_key(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "_orchestrator"
    } else {
        trimmed
    }
}

fn node_scoped_grant_key(node_key: &str, grant_key: &str) -> String {
    format!("node:{}:{grant_key}", normalize_node_key(node_key))
}

fn downgrade_allow_for_outbound(decision: PermissionReplyDecision) -> PermissionReplyDecision {
    match decision {
        PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession => {
            PermissionReplyDecision::AllowOnce
        }
        other => other,
    }
}

fn compute_grant_keys(
    is_shell: bool,
    canonical_tool: &str,
    command: Option<&str>,
) -> (bool, Option<String>, Vec<String>) {
    let mut candidates = Vec::new();
    if is_shell {
        let safe_cmd = command
            .map(str::trim)
            .filter(|cmd| !cmd.is_empty() && is_safe_for_session_grant(cmd));
        let primary = safe_cmd.map(|cmd| format!("cmd:{cmd}"));
        if let Some(ref pk) = primary {
            candidates.push(pk.clone());
        }
        if !canonical_tool.is_empty() {
            candidates.push(format!("tool:{canonical_tool}"));
            candidates.push(format!("tool:{canonical_tool}:all"));
        }
        (primary.is_some(), primary, candidates)
    } else if !canonical_tool.is_empty() {
        let primary = format!("tool:{canonical_tool}");
        candidates.push(primary.clone());
        candidates.push(format!("tool:{canonical_tool}:all"));
        (true, Some(primary), candidates)
    } else {
        (false, None, candidates)
    }
}

fn build_display_reason(
    req: &GatewayPermissionRequest,
    destructive_reason: Option<&str>,
) -> String {
    let base = req
        .reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match (destructive_reason, base) {
        (Some(dr), Some(br)) => format!("[高危红线] {dr}（{br}）"),
        (Some(dr), None) => format!("[高危红线] {dr}"),
        (None, Some(br)) => br.to_string(),
        (None, None) => {
            if req.plan_markdown.is_some() {
                "计划模式退出需人工确认".into()
            } else {
                format!(
                    "工具 `{}` 调用需人工确认",
                    canonical_tool_token(&req.tool_name, &req.tool_kind)
                )
            }
        }
    }
}

#[cfg(test)]
#[path = "permission_gateway_tests.rs"]
mod tests;

//! Tauri v2 前端 IPC Commands：单窗口 `HostHub` 统一多主机调度。
//!
//! 架构约定：
//! - 跨主机统一调用走 `host_rpc(host_id, method, params)`，严格隔离绝不回退 `local`；
//! - 主机管理、端口转发与跨机配置复制走 `hosts_*`；
//! - 全局工作区、工作流、审批、助手、工作树与看门狗视图走 `federated_*` 并发聚合；
//! - 既有本地命令（`list_workspaces`、`start_flow` 等）直连 `hub.local`，兼容 `desktop_backend_e2e.rs` 与存量调用。

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::task::JoinSet;
use zf_contracts::dsl::{AutonomyProfile, ResiliencePolicy};
use zf_contracts::model::{
    ApprovalVerdict, BatchWorktreeRemoveItem, BatchWorktreeRemoveResult, FlowMetricsSummary,
    GraphPatchOutcome, GraphPatchTx, InlineCommentThread, NotificationChannelRecord,
    NotificationTestResult, PackageFileContent, PackageFileEntry, PlaybookExportRequest,
    PlaybookExportResult, SessionWorktreeLaunchOption, StudioCopilotRequest, StudioCopilotResult,
    TimeTravelForkRequest, WatchdogHealthItem, WorkspaceBranchSnapshot, WorkspaceWorktreeConfig,
    WorktreeBranchAction, WorktreeCreateResult, WorktreeCreateSpec, WorktreeGlobalSettings,
    WorktreeInfo, WorktreeInspection, WorktreeMergeOutcome, WorktreeRecreateMode,
    WorktreeRemoveResult, WorktreeSetupState,
};
use zf_host::{extract_secret_fields, PluginDescriptor, SECRET_MASK};
use zf_market::CatalogEntry;
use zf_remote::manager::{check_active_flows_guard, ERR_HOST_OFFLINE};
use zf_remote::{
    ActiveForwardDto, HostConfigInput, HostEventEnvelope, HostInventoryDto, HostManager,
    HostRecord, HostStatusSnapshot, RemoteProbeResult, LOCAL_HOST_ID,
};
use zf_store::{
    AgentProfileRecord, AgentSessionRecord, ApprovalRecord, ArtifactVersionRecord, FlowRecord,
    NodeRecord, SharedMcpRecord, SharedSkillRecord, TranscriptItemRecord, WorkspaceRecord,
};
use zf_vault::VAULT_SECRET_PREFIX;
use zf_workbench::ports::ListeningPortDto;
use zf_workbench::protocol::dispatch_rpc;

pub use zf_workbench::service::{
    AgentProfileInput, ApplyPluginBundleInput, ArtifactPreviewDto, ChatAttachmentInput,
    ChatAttachmentPreviewDto, ConfigProvenanceItemDto, EffectiveNodeConfigDto,
    EffectiveNodeConfigInput, ExecuteOutcomeDto, ExecutePluginCommandInput,
    ExecutePluginCommandResultDto, ExportPluginBundleInput, ExportPluginBundleResultDto,
    FleetAuditBundleDto, FlowDetailDto, FlowOverviewDto, FlowRuntimeOptionsResultDto,
    FlowStageOverviewDto, FsDirListingDto, FsEntryDto, FsFileContentDto, FsSearchHitDto,
    HostInfoDto, InstallPluginServiceResult, InstallPluginSpecInput, InvokePluginUiActionInput,
    InvokePluginUiActionResultDto, MarketPublishParams, McpDiscoveredToolDto, McpTestResultDto,
    MergedConfigPreviewDto, ModelDescriptorDto, ModelOptionPreferenceDto, NodeOverrideInput, NotificationChannelInput,
    OptionChoiceDto, OptionConflictDto, OptionDescriptorDto, OptionValueDto, PermissionModeDto,
    PluginConfigViewDto, PluginUiAssetDto, PromptTemplateItemDto, RecoveryDto, RenderPluginUiInput,
    RuntimeCapabilityDto, RuntimeCommandsResultDto, RuntimeConfigInput, RuntimeInfoDto,
    RuntimePermissionResolveDto, RuntimeViewDto, SavePluginConfigInput, SaveSharedSkillInput,
    SharedMcpInput, SlashCommandDescriptorDto, SubagentRunDto, SwitchBundleProfileInput,
    SwitchWorkspaceBranchResultDto, TimeTravelForkOutcome, UpdateFlowRuntimeOptionsInput,
    WorkflowValidationDto, WorkspaceConfigInput,
};
pub use zf_workbench::terminal::{PtyOpenResultDto, PtyOutputEventDto};

use crate::state::HostHub;
use crate::CliHostAction;

/// 联邦聚合中单台远端主机 RPC 超时上限。
const FEDERATED_REMOTE_TIMEOUT: Duration = Duration::from_secs(4);

/// 统一主窗口上下文 DTO（单窗口架构固定为本地主窗 `main`，远程主机经 `hosts_*` 与 `host_rpc` 切换）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowContextDto {
    pub mode: String,
    pub window_label: String,
    pub target: Option<serde_json::Value>,
    pub status: HostStatusSnapshot,
    pub host_info: Option<HostInfoDto>,
}

/// 联邦跨机聚合条目包装：标记来源主机 ID（`local` / `ssh:...` / `wsl:...` / `pair:...`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostTagged<T> {
    pub host_id: String,
    pub item: T,
}

/// 联邦跨机聚合单机失败项（绝不阻断其余在线主机返回）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostErrorItem {
    pub host_id: String,
    pub error: String,
}

/// 联邦跨机聚合统一返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FederatedResult<T> {
    pub items: Vec<HostTagged<T>>,
    pub host_errors: Vec<HostErrorItem>,
}

/// 向主窗口广播统一 `zeroflow://host-event` 事件信封。
pub(crate) fn emit_host_event_to_main(app: &AppHandle, envelope: &HostEventEnvelope) {
    let target = if app.get_webview_window("main").is_some() {
        "main"
    } else if let Some(first) = app.webview_windows().keys().next().cloned() {
        let _ = app.emit_to(&first, "zeroflow://host-event", envelope);
        return;
    } else {
        return;
    };
    let _ = app.emit_to(target, "zeroflow://host-event", envelope);
}

/// 聚焦唯一主窗口 `"main"`，返回被聚焦的窗口标签。
pub(crate) fn focus_primary_local_window(app: &AppHandle) -> Option<String> {
    let target_label = if app.get_webview_window("main").is_some() {
        Some("main".to_string())
    } else {
        app.webview_windows().keys().next().cloned()
    };

    if let Some(ref label) = target_label {
        if let Some(win) = app.get_webview_window(label) {
            let _ = win.unminimize();
            let _ = win.show();
            let _ = win.set_focus();
            return Some(label.clone());
        }
    }
    None
}

/// 规范化 CLI `--remote-ssh` / `--remote-wsl` 入参：剥离可能已自带的大小写不敏感前缀，杜绝 `ssh:ssh:` 双前缀。
fn normalize_cli_host_arg(raw: &str, prefix: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    let stripped = if trimmed
        .get(..prefix.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
    {
        trimmed[prefix.len()..].trim()
    } else {
        trimmed
    };
    if stripped.is_empty() {
        return Err(format!("命令行远程主机参数不能为空（{raw}）"));
    }
    Ok(stripped.to_string())
}

/// 触发 CLI / 单实例远程连接或配对动作；若目标已存在配置或已被 SSH/WSL 发现，绝不吞错用临时记录覆盖。
pub(crate) async fn connect_cli_host_action(
    remote: &Arc<HostManager>,
    action: CliHostAction,
) -> Result<String, String> {
    match action {
        CliHostAction::ConnectSsh(raw_host) => {
            let clean = normalize_cli_host_arg(&raw_host, "ssh:")?;
            let host_id = format!("ssh:{}", clean.to_lowercase());
            match remote.connect(&host_id).await {
                Ok(_) => Ok(host_id),
                Err(err) => {
                    // 仅在 store 不存在且明确未在 SSH config 中发现时，才用正式临时构造函数直连
                    if remote.store().get(&host_id).is_none() && err.contains("未找到远程主机") {
                        let rec = HostRecord::new_ssh_ad_hoc(&clean, &clean);
                        remote.connect_target(rec).await.map(|_| host_id)
                    } else {
                        Err(err)
                    }
                }
            }
        }
        CliHostAction::ConnectWsl(raw_distro) => {
            let clean = normalize_cli_host_arg(&raw_distro, "wsl:")?;
            let host_id = format!("wsl:{clean}");
            match remote.connect(&host_id).await {
                Ok(_) => Ok(host_id),
                Err(err) => {
                    if remote.store().get(&host_id).is_none() && err.contains("未找到远程主机") {
                        let rec = HostRecord::new_wsl_ad_hoc(&clean);
                        remote.connect_target(rec).await.map(|_| host_id)
                    } else {
                        Err(err)
                    }
                }
            }
        }
        CliHostAction::PairAndConnect(uri) => {
            let saved = remote
                .add_paired_host(&uri, None)
                .await
                .map_err(|e| e.to_string())?;
            let host_id = saved.id;
            remote.connect(&host_id).await.map(|_| host_id)
        }
    }
}

/// 处理命令行或单实例唤醒传入的 `--remote-ssh` / `--remote-wsl` / `--pair` 动作，
/// 不再新开独立窗口，而是触发 `HostManager` 连接/配对并向主窗口广播聚焦事件。
pub(crate) async fn trigger_cli_host_action(app: &AppHandle, action: CliHostAction) {
    let Some(hub) = app.try_state::<HostHub>() else {
        return;
    };

    let result = connect_cli_host_action(&hub.remote, action).await;

    match result {
        Ok(host_id) => {
            let envelope = HostEventEnvelope {
                host_id: host_id.clone(),
                event: "zeroflow://focus-host".to_string(),
                payload: serde_json::json!({ "host_id": host_id }),
            };
            // 若前端尚未挂载首帧监听则先缓存一份，待其 drain 时回放，避免冷启动丢事件
            hub.push_pending_cli_event(envelope.clone());
            emit_host_event_to_main(app, &envelope);
        }
        Err(err) => {
            eprintln!("[ZeroFlow] CLI 远程连接/配对动作失败: {err}");
            let envelope = HostEventEnvelope {
                host_id: LOCAL_HOST_ID.to_string(),
                event: "zeroflow://host-action-error".to_string(),
                payload: serde_json::json!({ "error": err }),
            };
            hub.push_pending_cli_event(envelope.clone());
            emit_host_event_to_main(app, &envelope);
        }
    }
}

/// 宣告前端已挂载远程主机事件监听，并一次性取出冷启动期间缓存的 CLI 动作事件（FIFO）。
#[tauri::command]
pub fn hosts_drain_pending_cli_events(hub: State<'_, HostHub>) -> Vec<HostEventEnvelope> {
    hub.drain_pending_cli_events()
}

// ============================================================================
// 窗口上下文、统一多主机 RPC（host_rpc）与远程主机生命周期管理（hosts_*）
// ============================================================================

#[tauri::command]
pub async fn get_window_context(hub: State<'_, HostHub>) -> Result<WindowContextDto, String> {
    let host = hub.local.svc_host_info();
    let daemon_status = hub.local.daemon_status_dto().await;
    Ok(WindowContextDto {
        mode: "local".into(),
        window_label: "main".into(),
        target: None,
        status: HostStatusSnapshot::local_connected(host.clone(), Some(daemon_status)),
        host_info: Some(host),
    })
}

/// 统一跨主机 JSON-RPC 网关：`host_id == "local"` 路由至本机，其余严格路由至对应在线远端（绝不回退 `local`）。
#[tauri::command]
pub async fn host_rpc(
    hub: State<'_, HostHub>,
    host_id: String,
    method: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    hub.call_host(&host_id, &method, params).await
}

#[tauri::command]
pub async fn hosts_list_inventory(hub: State<'_, HostHub>) -> Result<HostInventoryDto, String> {
    Ok(hub.remote.list_inventory().await)
}

#[tauri::command]
pub fn hosts_save_ssh(
    hub: State<'_, HostHub>,
    input: HostConfigInput,
) -> Result<HostRecord, String> {
    hub.remote.save_ssh_or_wsl(input).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn hosts_pair_add(
    hub: State<'_, HostHub>,
    uri: String,
    name_override: Option<String>,
) -> Result<HostRecord, String> {
    hub.remote
        .add_paired_host(&uri, name_override.as_deref())
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn hosts_delete(hub: State<'_, HostHub>, host_id: String) -> Result<(), String> {
    hub.remote
        .delete_host(&host_id)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn hosts_connect(
    hub: State<'_, HostHub>,
    host_id: String,
) -> Result<HostStatusSnapshot, String> {
    hub.remote.connect(&host_id).await
}

#[tauri::command]
pub async fn hosts_disconnect(
    hub: State<'_, HostHub>,
    host_id: String,
) -> Result<HostStatusSnapshot, String> {
    hub.remote.disconnect(&host_id).await
}

#[tauri::command]
pub async fn hosts_reconnect_now(
    hub: State<'_, HostHub>,
    host_id: String,
) -> Result<HostStatusSnapshot, String> {
    hub.remote.reconnect_now(&host_id).await
}

#[tauri::command]
pub async fn hosts_test_connection(
    hub: State<'_, HostHub>,
    input: HostConfigInput,
) -> Result<RemoteProbeResult, String> {
    hub.remote.test_connection(&input).await
}

#[tauri::command]
pub async fn hosts_upgrade_remote(
    hub: State<'_, HostHub>,
    host_id: String,
    local_bin: Option<String>,
    force: Option<bool>,
) -> Result<serde_json::Value, String> {
    let bin_path = local_bin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from);
    hub.remote
        .upgrade_remote(&host_id, bin_path.as_deref(), force.unwrap_or(false))
        .await
}

#[tauri::command]
pub async fn hosts_rollback_remote(
    hub: State<'_, HostHub>,
    host_id: String,
) -> Result<serde_json::Value, String> {
    hub.remote.rollback_remote(&host_id).await
}

/// 统一执行本机或远端守护进程操作：`status` / `logs` / `restart` / `stop`（支持 `force` 与可选 `binary_path`）。
#[tauri::command]
pub async fn hosts_daemon_action(
    hub: State<'_, HostHub>,
    host_id: String,
    action: String,
    tail_lines: Option<usize>,
    force: Option<bool>,
    binary_path: Option<String>,
) -> Result<serde_json::Value, String> {
    let trimmed_host = host_id.trim();
    let normalized_action = action.trim().to_ascii_lowercase();
    let force_flag = force.unwrap_or(false);
    let clean_bin = binary_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if trimmed_host == LOCAL_HOST_ID {
        return match normalized_action.as_str() {
            "status" => dispatch_rpc(&hub.local, "daemon_status", serde_json::json!({})).await,
            "logs" => {
                let tail = tail_lines.unwrap_or(200).min(2000);
                dispatch_rpc(
                    &hub.local,
                    "daemon_logs",
                    serde_json::json!({ "tail_lines": tail }),
                )
                .await
            }
            "restart" => {
                if !force_flag {
                    let st = hub.local.daemon_status_dto().await;
                    check_active_flows_guard(
                        LOCAL_HOST_ID,
                        st.active_flows,
                        false,
                        "重启守护进程",
                    )?;
                }
                dispatch_rpc(
                    &hub.local,
                    "daemon_restart",
                    serde_json::json!({ "binary_path": clean_bin }),
                )
                .await
            }
            "stop" => {
                if !force_flag {
                    let st = hub.local.daemon_status_dto().await;
                    check_active_flows_guard(
                        LOCAL_HOST_ID,
                        st.active_flows,
                        false,
                        "停止守护进程",
                    )?;
                }
                dispatch_rpc(&hub.local, "daemon_stop", serde_json::json!({})).await
            }
            other => Err(format!(
                "不支持的守护进程操作 `{other}`（仅支持 status / logs / restart / stop）"
            )),
        };
    }

    hub.remote
        .daemon_action_with_binary(
            trimmed_host,
            &normalized_action,
            tail_lines,
            force_flag,
            clean_bin,
        )
        .await
}

#[tauri::command]
pub async fn hosts_list_ports(
    hub: State<'_, HostHub>,
    host_id: String,
) -> Result<Vec<ListeningPortDto>, String> {
    if host_id.trim() == LOCAL_HOST_ID {
        return hub
            .call_host_typed(LOCAL_HOST_ID, "ports_list", serde_json::json!({}))
            .await;
    }
    hub.remote.list_ports(&host_id).await
}

#[tauri::command]
pub async fn hosts_forward_port(
    hub: State<'_, HostHub>,
    host_id: String,
    remote_port: u16,
    local_port: Option<u16>,
    auto_restore: Option<bool>,
) -> Result<ActiveForwardDto, String> {
    hub.remote
        .start_port_forward(
            &host_id,
            remote_port,
            local_port,
            auto_restore.unwrap_or(true),
        )
        .await
}

#[tauri::command]
pub async fn hosts_stop_forward(
    hub: State<'_, HostHub>,
    host_id: String,
    rule_id: String,
) -> Result<(), String> {
    hub.remote.stop_port_forward(&host_id, &rule_id).await
}

#[tauri::command]
pub async fn hosts_list_port_forwards(
    hub: State<'_, HostHub>,
    host_id: Option<String>,
) -> Result<Vec<ActiveForwardDto>, String> {
    Ok(hub.remote.list_port_forwards(host_id.as_deref()).await)
}

// ============================================================================
// 跨机配置复制（严格剥离密钥 / 令牌 / 密码 / vault 引用，绝不落盘明文）
// ============================================================================

/// 判断配置键名是否属于敏感凭据字段。
fn is_secret_key(raw_key: &str) -> bool {
    let lower = raw_key.trim().to_ascii_lowercase();
    const SUBSTRINGS: &[&str] = &[
        "secret",
        "token",
        "password",
        "passwd",
        "credential",
        "private_key",
        "private-key",
        "privatekey",
        "api_key",
        "api-key",
        "apikey",
        "access_key",
        "access-key",
        "accesskey",
        "authkey",
        "signing_key",
        "signing-key",
        "client_cert",
        "client-cert",
        "clientcert",
        "connection_string",
        "connection-string",
        "connectionstring",
        "authorization",
        "cookie",
        "passphrase",
        "bearer",
        "pwd",
        "webhook",
        "dsn",
    ];
    if SUBSTRINGS.iter().any(|pat| lower.contains(pat)) {
        return true;
    }
    lower
        .split(['_', '-', '.'])
        .any(|seg| matches!(seg, "key" | "auth" | "pass" | "pat" | "ak" | "sk"))
}

/// 判断 HTTP 头名称是否属于敏感凭据头。
fn is_secret_http_header(raw_name: &str) -> bool {
    let lower = raw_name.trim().to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "x-api-key"
            | "api-key"
            | "cookie"
            | "set-cookie"
            | "x-auth-token"
            | "x-access-token"
            | "x-amz-security-token"
            | "private-token"
    ) || is_secret_key(&lower)
}

/// 判断字符串是否符合三段 base64url JWT 令牌形态（首段以 `eyJ` 开头）。
fn is_jwt_token(raw: &str) -> bool {
    let trimmed = raw
        .trim()
        .trim_matches(['"', '\'', '`', ',', ';', '(', ')', '[', ']']);
    if !trimmed.starts_with("eyJ") {
        return false;
    }
    let mut parts = trimmed.split('.');
    let (Some(h), Some(p), Some(s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let is_b64url = |seg: &str| {
        seg.len() >= 8
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    is_b64url(h) && is_b64url(p) && is_b64url(s)
}

/// 检测文本中是否嵌入含 userinfo 口令的连接串或 URL（`scheme://user:pass@host` / `redis://:pass@host`）。
fn contains_userinfo_password(raw: &str) -> bool {
    let mut rest = raw;
    while let Some(pos) = rest.find("://") {
        let after = &rest[pos + 3..];
        let auth_end = after
            .find(|c: char| matches!(c, '/' | '?' | '#' | ' ' | '\t' | '\n' | '\r' | '"' | '\'' | ')' | '>'))
            .unwrap_or(after.len());
        let authority = &after[..auth_end];
        if let Some((userinfo, _host)) = authority.rsplit_once('@') {
            if userinfo.contains(':') {
                return true;
            }
        }
        rest = after;
    }
    false
}

/// 边界安全检查小写文本中任意位置的 `bearer <token>`（防止首处短词绕过）。
fn has_bearer_secret(lower: &str) -> bool {
    lower.match_indices("bearer ").any(|(pos, _)| {
        let prev_ok = pos == 0
            || !lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if !prev_ok {
            return false;
        }
        let tail = lower[pos + "bearer ".len()..].trim_start();
        tail.chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '`' | ',' | ';'))
            .count()
            >= 6
    })
}

/// 边界安全检查小写文本中任意位置的常见令牌前缀（使用 `match_indices` 防止 `ask-` 等短前缀首命中绕过）。
fn has_token_prefix(lower: &str) -> bool {
    const TOKEN_PATTERNS: &[&str] = &[
        "sk-",
        "pk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "hf_",
        "npm_",
        "pypi-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "akia",
        "aiza",
    ];
    TOKEN_PATTERNS.iter().any(|pat| {
        lower.match_indices(pat).any(|(pos, _)| {
            let prev_ok = pos == 0
                || !lower[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            if !prev_ok {
                return false;
            }
            let tail = &lower[pos + pat.len()..];
            tail.chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .count()
                >= 6
        })
    })
}

/// 边界安全检查小写文本中是否嵌入了敏感 HTTP 头（如 `authorization:`、`x-api-key:`、`cookie:`）。
fn has_embedded_secret_header(lower: &str) -> bool {
    const HEADER_MARKS: &[&str] = &[
        "authorization:",
        "proxy-authorization:",
        "x-api-key:",
        "api-key:",
        "cookie:",
        "set-cookie:",
        "x-auth-token:",
        "x-access-token:",
        "x-amz-security-token:",
        "private-token:",
    ];
    HEADER_MARKS.iter().any(|mark| {
        lower.match_indices(mark).any(|(pos, _)| {
            pos == 0
                || !lower[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
        })
    })
}

/// 检查文本中是否嵌入了三段 base64url JWT（统一 `is_secret_string` 与 Markdown 扫描分词规则）。
fn has_embedded_jwt(value: &str) -> bool {
    value
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '=' | ':' | '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']'
                )
        })
        .any(is_jwt_token)
}

/// 判断字符串值是否包含 `vault:` 引用、密钥掩码、PEM 私钥、嵌入 JWT、含口令连接串、敏感头或常见明文凭据前缀。
fn is_secret_string(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains(&VAULT_SECRET_PREFIX.to_ascii_lowercase())
        || trimmed == SECRET_MASK
        || trimmed.contains("-----BEGIN ")
        || contains_userinfo_password(trimmed)
        || has_embedded_secret_header(&lower)
        || has_bearer_secret(&lower)
        || has_token_prefix(&lower)
        || has_embedded_jwt(trimmed)
    {
        return true;
    }
    const PREFIXES: &[&str] = &[
        "sk-",
        "pk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "hf_",
        "npm_",
        "pypi-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "aiza",
        "akia",
        "bearer ",
        "basic ",
    ];
    PREFIXES.iter().any(|p| lower.starts_with(p))
}

/// 递归清洗 JSON 值中的敏感键名与敏感字符串（`vault:`、掩码及常见令牌前缀）。
fn sanitize_json_value(
    val: serde_json::Value,
    prefix: &str,
    explicit_secret_fields: &HashSet<String>,
    skipped: &mut Vec<String>,
) -> Option<serde_json::Value> {
    match val {
        serde_json::Value::Object(map) => {
            let mut clean = serde_json::Map::new();
            for (k, v) in map {
                let path = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                if explicit_secret_fields.contains(&k) || is_secret_key(&k) {
                    skipped.push(path);
                    continue;
                }
                if let Some(sv) = sanitize_json_value(v, &path, explicit_secret_fields, skipped) {
                    clean.insert(k, sv);
                }
            }
            Some(serde_json::Value::Object(clean))
        }
        serde_json::Value::Array(arr) => {
            let mut clean = Vec::with_capacity(arr.len());
            for (idx, item) in arr.into_iter().enumerate() {
                let path = format!("{prefix}[{idx}]");
                if let Some(sv) = sanitize_json_value(item, &path, explicit_secret_fields, skipped)
                {
                    clean.push(sv);
                }
            }
            Some(serde_json::Value::Array(clean))
        }
        serde_json::Value::String(s) => {
            if is_secret_string(&s) {
                skipped.push(prefix.to_string());
                None
            } else {
                Some(serde_json::Value::String(s))
            }
        }
        other => Some(other),
    }
}

/// 清洗 MCP 字符串键值表（`env` / `headers`）。
fn sanitize_string_map(
    src: BTreeMap<String, String>,
    prefix: &str,
    skipped: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in src {
        if is_secret_key(&k) || is_secret_string(&v) {
            skipped.push(format!("{prefix}:{k}"));
            continue;
        }
        out.insert(k, v);
    }
    out
}

/// 判断单个 `--header` / `-H` 携带的 HTTP 头值是否敏感。
fn is_secret_header_arg(val: &str) -> bool {
    let trimmed = val.trim();
    if let Some((name, hval)) = trimmed.split_once(':') {
        is_secret_http_header(name) || is_secret_string(hval)
    } else {
        is_secret_string(trimmed)
    }
}

/// 判断单个 `--env` / `-e` 携带的环境变量值是否敏感。
fn is_secret_env_arg(val: &str) -> bool {
    let trimmed = val.trim();
    if let Some((key, eval)) = trimmed.split_once('=') {
        is_secret_key(key) || is_secret_string(eval)
    } else {
        is_secret_key(trimmed) || is_secret_string(trimmed)
    }
}

/// 清洗 MCP 启动参数（剥离 `--header`/`--headers`/`--add-header`/`-H`、`--env`/`--set-env`/`-e`、`-k`/`-p` 敏感选项及含 `vault:`/令牌/连接串特征的参数）。
fn sanitize_mcp_args(args: Vec<String>, prefix: &str, skipped: &mut Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let next = args.get(i + 1);

        // 1. --header / --headers / --add-header / -H
        if matches!(arg.as_str(), "--header" | "--headers" | "--add-header" | "-H") {
            if let Some(val) = next {
                if is_secret_header_arg(val) {
                    skipped.push(format!("{prefix}:header[{i}]"));
                    i += 2;
                    continue;
                }
                out.push(arg.clone());
                out.push(val.clone());
                i += 2;
                continue;
            }
            out.push(arg.clone());
            i += 1;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--header=")
            .or_else(|| arg.strip_prefix("--headers="))
            .or_else(|| arg.strip_prefix("--add-header="))
        {
            if is_secret_header_arg(val) {
                skipped.push(format!("{prefix}:header[{i}]"));
            } else {
                out.push(arg.clone());
            }
            i += 1;
            continue;
        }
        if arg.len() > 2 && arg.starts_with("-H") {
            let val = arg[2..].strip_prefix('=').unwrap_or(&arg[2..]);
            if is_secret_header_arg(val) {
                skipped.push(format!("{prefix}:header[{i}]"));
            } else {
                out.push(arg.clone());
            }
            i += 1;
            continue;
        }

        // 2. --env / --set-env / -e（含无 `=` 的 -e<NAME> 形态）
        if matches!(arg.as_str(), "--env" | "--set-env" | "-e") {
            if let Some(val) = next {
                if is_secret_env_arg(val) {
                    skipped.push(format!("{prefix}:env[{i}]"));
                    i += 2;
                    continue;
                }
                out.push(arg.clone());
                out.push(val.clone());
                i += 2;
                continue;
            }
            out.push(arg.clone());
            i += 1;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--env=")
            .or_else(|| arg.strip_prefix("--set-env="))
        {
            if is_secret_env_arg(val) {
                skipped.push(format!("{prefix}:env[{i}]"));
            } else {
                out.push(arg.clone());
            }
            i += 1;
            continue;
        }
        if arg.len() > 2 && arg.starts_with("-e") {
            let val = arg[2..].strip_prefix('=').unwrap_or(&arg[2..]);
            if is_secret_env_arg(val) {
                skipped.push(format!("{prefix}:env[{i}]"));
            } else {
                out.push(arg.clone());
            }
            // 无 `=` 的 `-e<NAME>` 与带 `=` 的 `-e<KEY=VAL>` 均仅占当前 1 个参数，绝不吞掉后续旗标
            i += 1;
            continue;
        }

        // 3. 拦截敏感短选项 -k / -p（及其贴合写法 -k=... / -p=... / -k<val> / -p<val>）
        if arg == "-k" || arg == "-p" {
            skipped.push(format!("{prefix}:{arg}"));
            if next.is_some_and(|v| !v.starts_with('-')) {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        if (arg.starts_with("-k=") || arg.starts_with("-p="))
            || ((arg.starts_with("-k") || arg.starts_with("-p")) && arg.len() > 2)
        {
            skipped.push(format!("{prefix}:arg[{i}]"));
            i += 1;
            continue;
        }

        // 4. --flag=value 形态（处理完毕后必须 continue，严禁穿透至步骤 5 误吞下一参数）
        if let Some((flag, val)) = arg.split_once('=') {
            let flag_key = flag.trim_start_matches('-');
            if is_secret_key(flag_key) || is_secret_string(val) {
                skipped.push(format!("{prefix}:{flag_key}"));
            } else {
                out.push(arg.clone());
            }
            i += 1;
            continue;
        }

        // 5. --secret-flag <next> 或下一参数本身命中凭据特征时，连同该选项整对剥离
        if arg.starts_with('-') {
            let flag_key = arg.trim_start_matches('-');
            if is_secret_key(flag_key) {
                skipped.push(format!("{prefix}:{arg}"));
                if next.is_some_and(|v| !v.starts_with('-')) {
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if next.is_some_and(|v| is_secret_string(v)) {
                skipped.push(format!("{prefix}:{arg}"));
                i += 2;
                continue;
            }
        }

        if is_secret_string(arg) {
            skipped.push(format!("{prefix}:arg[{i}]"));
            i += 1;
            continue;
        }

        out.push(arg.clone());
        i += 1;
    }
    out
}

/// 清洗 MCP URL（剥离 userinfo 密码、`vault:` 引用及敏感查询参数）。
fn sanitize_mcp_url(raw: Option<String>, prefix: &str, skipped: &mut Vec<String>) -> Option<String> {
    let url = raw?;
    if is_secret_string(&url) {
        skipped.push(format!("{prefix}:url"));
        return None;
    }
    let (without_frag, frag_opt) = match url.split_once('#') {
        Some((b, f)) => (b, Some(f)),
        None => (url.as_str(), None),
    };
    let (base_part, query_opt) = match without_frag.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (without_frag, None),
    };

    // 剥离 `scheme://user:pass@host` 中的 userinfo 凭据
    let clean_base = if let Some((scheme, rest)) = base_part.split_once("://") {
        let authority_end = rest.find('/').unwrap_or(rest.len());
        let (authority, path_rest) = rest.split_at(authority_end);
        if let Some((_, host_part)) = authority.rsplit_once('@') {
            skipped.push(format!("{prefix}:url.userinfo"));
            format!("{scheme}://{host_part}{path_rest}")
        } else {
            base_part.to_string()
        }
    } else {
        base_part.to_string()
    };

    let clean_query = query_opt.map(|q| {
        let kept: Vec<&str> = q
            .split('&')
            .filter(|pair| {
                if pair.is_empty() {
                    return false;
                }
                if let Some((k, v)) = pair.split_once('=') {
                    if is_secret_key(k) || is_secret_string(v) {
                        skipped.push(format!("{prefix}:url.query.{k}"));
                        return false;
                    }
                } else if is_secret_string(pair) {
                    skipped.push(format!("{prefix}:url.query"));
                    return false;
                }
                true
            })
            .collect();
        kept.join("&")
    });

    let mut rebuilt = clean_base;
    if let Some(q) = clean_query.filter(|s| !s.is_empty()) {
        rebuilt.push('?');
        rebuilt.push_str(&q);
    }
    if let Some(f) = frag_opt {
        rebuilt.push('#');
        rebuilt.push_str(f);
    }
    Some(rebuilt)
}

/// 剥离 Shell/Markdown 行首可选的 `export ` 或 `set ` 前缀（大小写不敏感，UTF-8 字符边界安全）。
fn strip_shell_assign_prefix(raw: &str) -> &str {
    let trimmed = raw
        .trim_start()
        .trim_start_matches(['-', '*', '`', '"', '\''])
        .trim_start();
    for prefix in ["export ", "set "] {
        if trimmed
            .get(..prefix.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(prefix))
        {
            return trimmed[prefix.len()..].trim_start();
        }
    }
    trimmed
}

/// 扫描并剔除 Markdown 文本中含 `vault:`、完整单行/多行 PEM 私钥块、JWT、含口令 URL、
/// 无键名 `Bearer`（全位置 `match_indices` 扫描）、常见令牌前缀或密钥赋值（含 `export ` / `set ` 前缀）的行。
fn sanitize_markdown_secrets(content: &str, prefix: &str, skipped: &mut Vec<String>) -> String {
    let mut kept = Vec::new();
    let mut in_pem_block = false;
    for (idx, line) in content.lines().enumerate() {
        if in_pem_block {
            skipped.push(format!("{prefix}:line:{}", idx + 1));
            if line.contains("-----END ") {
                in_pem_block = false;
            }
            continue;
        }
        if line.contains("-----BEGIN ") {
            skipped.push(format!("{prefix}:line:{}", idx + 1));
            if !line.contains("-----END ") {
                in_pem_block = true;
            }
            continue;
        }

        let lower = line.to_ascii_lowercase();
        let has_vault = lower.contains(&VAULT_SECRET_PREFIX.to_ascii_lowercase());
        let has_userinfo_url = contains_userinfo_password(line);
        let has_header = has_embedded_secret_header(&lower);
        let has_bearer = has_bearer_secret(&lower);
        let has_jwt = has_embedded_jwt(line);
        let has_token = has_token_prefix(&lower);
        let normalized_assign = strip_shell_assign_prefix(line);
        let has_secret_assign = normalized_assign
            .split_once('=')
            .or_else(|| normalized_assign.split_once(':'))
            .is_some_and(|(lhs, rhs)| {
                let k = lhs.trim().trim_matches(['"', '\'', '`']);
                let v = rhs.trim().trim_matches(['"', '\'', '`', ',', ';']);
                !k.contains(' ')
                    && is_secret_key(k)
                    && !v.is_empty()
                    && !v.starts_with('<')
                    && !v.starts_with("${")
                    && !v.starts_with('$')
                    && !v.eq_ignore_ascii_case("your_key_here")
                    && !v.eq_ignore_ascii_case("changeme")
                    && !v.eq_ignore_ascii_case("none")
                    && !v.eq_ignore_ascii_case("null")
                    && !v.eq_ignore_ascii_case("true")
                    && !v.eq_ignore_ascii_case("false")
            });

        if has_vault
            || has_userinfo_url
            || has_header
            || has_bearer
            || has_jwt
            || has_token
            || has_secret_assign
        {
            skipped.push(format!("{prefix}:line:{}", idx + 1));
            continue;
        }
        kept.push(line);
    }
    let mut joined = kept.join("\n");
    if content.ends_with('\n') && !joined.is_empty() {
        joined.push('\n');
    }
    joined
}

/// 判断 MCP 记录是否属于只读核心、内置或插件来源（禁止跨机覆盖写入）。
fn is_readonly_mcp(item: &SharedMcpRecord) -> bool {
    zf_contracts::is_core_mcp_id(&item.id)
        || item.source == "builtin"
        || item.source == "plugin"
        || item.plugin_id.is_some()
        || item.id.contains(':')
}

/// 判断 Skill 记录是否属于只读内置或插件来源（禁止跨机覆盖写入）。
fn is_readonly_skill(item: &SharedSkillRecord) -> bool {
    item.source == "builtin" || item.source == "plugin" || item.plugin_id.is_some()
}

/// 将源主机 MCP 记录剥离全部敏感字段后构造待写入目标主机的 `SharedMcpInput`。
fn sanitize_mcp_for_copy(item: SharedMcpRecord, skipped: &mut Vec<String>) -> SharedMcpInput {
    let prefix = format!("mcp:{}", item.id);
    let headers = sanitize_string_map(item.headers, &format!("{prefix}:header"), skipped);
    let env = sanitize_string_map(item.env, &format!("{prefix}:env"), skipped);
    let args = sanitize_mcp_args(item.args, &prefix, skipped);
    let url = sanitize_mcp_url(item.url, &prefix, skipped);
    SharedMcpInput {
        id: item.id,
        name: item.name,
        description: item.description,
        transport: item.transport,
        command: item.command,
        args,
        url,
        headers,
        env,
        enabled: item.enabled,
        tags: item.tags,
    }
}

/// 跨机配置复制核心逻辑（供 Tauri 命令与单元测试共同调用）。
pub(crate) async fn copy_host_config_inner(
    hub: &HostHub,
    from_host_id: &str,
    to_host_id: &str,
    kind: &str,
    ids: Option<Vec<String>>,
) -> Result<serde_json::Value, String> {
    let from = from_host_id.trim();
    let to = to_host_id.trim();
    if from.is_empty() || to.is_empty() {
        return Err("源主机与目标主机 ID 均不能为空".to_string());
    }
    if from == to {
        return Err("源主机与目标主机不能相同".to_string());
    }

    let normalized_kind = kind.trim().to_ascii_lowercase();
    if !matches!(
        normalized_kind.as_str(),
        "mcp" | "skills" | "prompts" | "plugin_config"
    ) {
        return Err(format!(
            "不支持的配置复制类型 `{normalized_kind}`（仅支持 mcp / skills / prompts / plugin_config）"
        ));
    }

    // 在任何分支或 ids 为空提前返回之前，强制前置校验源/目标主机在线（绝不静默回退或假成功）
    let connected = hub.remote.connected_host_ids();
    if from != LOCAL_HOST_ID && !connected.iter().any(|id| id == from) {
        return Err(format!(
            "{ERR_HOST_OFFLINE}: 源主机 `{from}` 未连接，无法读取配置"
        ));
    }
    if to != LOCAL_HOST_ID && !connected.iter().any(|id| id == to) {
        return Err(format!(
            "{ERR_HOST_OFFLINE}: 目标主机 `{to}` 未连接，无法复制配置"
        ));
    }

    let filter_ids: Option<HashSet<String>> = ids.map(|list| {
        list.into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    });
    if let Some(ref set) = filter_ids {
        if set.is_empty() {
            return Ok(serde_json::json!({
                "ok": true,
                "from_host_id": from,
                "to_host_id": to,
                "kind": normalized_kind,
                "copied_count": 0,
                "copied_ids": [],
                "skipped_secret_fields": [],
                "skipped_items": [],
                "errors": [],
                "skipped_secrets_notice": "未选择任何待复制条目；敏感字段与 vault 引用不会跨机复制。",
            }));
        }
    }

    let mut copied_ids: Vec<String> = Vec::new();
    let mut skipped_secret_fields: Vec<String> = Vec::new();
    let mut skipped_items: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    match normalized_kind.as_str() {
        "mcp" => {
            let items: Vec<SharedMcpRecord> = hub
                .call_host_typed(from, "list_shared_mcps", serde_json::json!({}))
                .await?;
            for item in items {
                let explicit = match filter_ids {
                    Some(ref set) => {
                        if !set.contains(&item.id) {
                            continue;
                        }
                        true
                    }
                    None => false,
                };
                if is_readonly_mcp(&item) {
                    if explicit {
                        skipped_items.push(format!("mcp:{}（只读内置或插件来源，已跳过）", item.id));
                    }
                    continue;
                }
                let item_id = item.id.clone();
                let input = sanitize_mcp_for_copy(item, &mut skipped_secret_fields);
                match hub
                    .call_host(
                        to,
                        "save_shared_mcp",
                        serde_json::json!({ "input": input }),
                    )
                    .await
                {
                    Ok(_) => copied_ids.push(item_id),
                    Err(e) => errors.push(format!("mcp `{item_id}` 复制失败：{e}")),
                }
            }
        }
        "skills" => {
            let items: Vec<SharedSkillRecord> = hub
                .call_host_typed(from, "list_shared_skills", serde_json::json!({}))
                .await?;
            for item in items {
                let explicit = match filter_ids {
                    Some(ref set) => {
                        if !set.contains(&item.id) {
                            continue;
                        }
                        true
                    }
                    None => false,
                };
                if is_readonly_skill(&item) {
                    if explicit {
                        skipped_items.push(format!(
                            "skill:{}（只读内置或插件来源，已跳过）",
                            item.id
                        ));
                    }
                    continue;
                }
                let content_md = sanitize_markdown_secrets(
                    &item.content_md,
                    &format!("skills:{}", item.id),
                    &mut skipped_secret_fields,
                );
                let input = SaveSharedSkillInput {
                    id: item.id.clone(),
                    name: item.name,
                    description: item.description,
                    content_md,
                    tags: item.tags,
                };
                match hub
                    .call_host(
                        to,
                        "save_shared_skill",
                        serde_json::json!({ "input": input }),
                    )
                    .await
                {
                    Ok(_) => copied_ids.push(item.id),
                    Err(e) => errors.push(format!("skill `{}` 复制失败：{e}", item.id)),
                }
            }
        }
        "prompts" => {
            let items: Vec<PromptTemplateItemDto> = hub
                .call_host_typed(from, "list_prompt_templates", serde_json::json!({}))
                .await?;
            for item in items {
                let matched = match filter_ids {
                    Some(ref set) => set.contains(&item.key) || set.contains(&item.rel_path),
                    None => item.has_user_override,
                };
                if !matched {
                    continue;
                }
                let clean_content = sanitize_markdown_secrets(
                    &item.active_content,
                    &format!("prompts:{}", item.rel_path),
                    &mut skipped_secret_fields,
                );
                match hub
                    .call_host(
                        to,
                        "save_prompt_template_override",
                        serde_json::json!({
                            "rel_path": item.rel_path,
                            "content": clean_content,
                        }),
                    )
                    .await
                {
                    Ok(_) => copied_ids.push(item.rel_path),
                    Err(e) => errors.push(format!("prompt `{}` 复制失败：{e}", item.rel_path)),
                }
            }
        }
        "plugin_config" => {
            let plugins: Vec<PluginDescriptor> = hub
                .call_host_typed(from, "list_plugins", serde_json::json!({}))
                .await?;
            for plugin in plugins {
                if let Some(ref set) = filter_ids {
                    if !set.contains(&plugin.name) {
                        continue;
                    }
                }
                let cfg: PluginConfigViewDto = match hub
                    .call_host_typed(
                        from,
                        "get_plugin_config",
                        serde_json::json!({ "plugin_name": plugin.name }),
                    )
                    .await
                {
                    Ok(c) => c,
                    Err(e) => {
                        if filter_ids.is_some() {
                            errors.push(format!("读取插件 `{}` 配置失败：{e}", plugin.name));
                        }
                        continue;
                    }
                };
                let mut explicit_secrets: HashSet<String> =
                    cfg.secret_fields_set.into_iter().collect();
                if let Some(schema) = cfg.settings_schema.as_ref() {
                    for f in extract_secret_fields(schema) {
                        explicit_secrets.insert(f);
                    }
                }
                let had_raw_values = !cfg.values.is_empty();
                let cleaned_val = sanitize_json_value(
                    serde_json::Value::Object(cfg.values),
                    &format!("plugin_config:{}", plugin.name),
                    &explicit_secrets,
                    &mut skipped_secret_fields,
                );
                let cleaned_map = match cleaned_val {
                    Some(serde_json::Value::Object(m)) => m,
                    _ => serde_json::Map::new(),
                };
                if cleaned_map.is_empty() {
                    if had_raw_values || !explicit_secrets.is_empty() {
                        skipped_items.push(plugin.name);
                    }
                    continue;
                }
                let input = SavePluginConfigInput {
                    plugin_name: plugin.name.clone(),
                    values: cleaned_map,
                };
                match hub
                    .call_host(
                        to,
                        "save_plugin_config",
                        serde_json::json!({ "input": input }),
                    )
                    .await
                {
                    Ok(_) => copied_ids.push(plugin.name),
                    Err(e) => errors.push(format!("plugin_config `{}` 复制失败：{e}", plugin.name)),
                }
            }
        }
        other => {
            return Err(format!(
                "不支持的配置复制类型 `{other}`（仅支持 mcp / skills / prompts / plugin_config）"
            ));
        }
    }

    let skipped_secrets_notice = if skipped_secret_fields.is_empty() {
        "本次复制已自动过滤密钥、令牌、密码及 vault 引用，未跨机传输任何明文凭据。".to_string()
    } else {
        format!(
            "已自动剥离 {} 项敏感字段/凭据引用（密钥、令牌、密码或 vault: 引用不会跨机复制），请前往目标主机手动重新录入。",
            skipped_secret_fields.len()
        )
    };

    Ok(serde_json::json!({
        "ok": errors.is_empty(),
        "from_host_id": from,
        "to_host_id": to,
        "kind": normalized_kind,
        "copied_count": copied_ids.len(),
        "copied_ids": copied_ids,
        "skipped_secret_fields": skipped_secret_fields,
        "skipped_items": skipped_items,
        "errors": errors,
        "skipped_secrets_notice": skipped_secrets_notice,
    }))
}

#[tauri::command]
pub async fn hosts_copy_config(
    hub: State<'_, HostHub>,
    from_host_id: String,
    to_host_id: String,
    kind: String,
    ids: Option<Vec<String>>,
) -> Result<serde_json::Value, String> {
    copy_host_config_inner(&hub, &from_host_id, &to_host_id, &kind, ids).await
}

// ============================================================================
// 联邦跨机并发聚合查询（每台远端超时 4s，单机失败写入 host_errors 不中断整体）
// ============================================================================

/// 对 `local` 与全部在线远端主机并发执行返回数组结果的 RPC 并汇总。
pub(crate) async fn run_federated_array_rpc<T>(
    hub: &HostHub,
    method: &'static str,
    params: serde_json::Value,
    remote_timeout: Duration,
) -> FederatedResult<T>
where
    T: DeserializeOwned + Send + 'static,
{
    let mut host_ids = vec![LOCAL_HOST_ID.to_string()];
    host_ids.extend(hub.remote.connected_host_ids());

    let mut join_set: JoinSet<(String, Result<Vec<T>, String>)> = JoinSet::new();
    for host_id in host_ids {
        let local = Arc::clone(&hub.local);
        let remote = Arc::clone(&hub.remote);
        let p = params.clone();
        join_set.spawn(async move {
            let rpc_res = if host_id == LOCAL_HOST_ID {
                dispatch_rpc(&local, method, p).await
            } else {
                match tokio::time::timeout(remote_timeout, remote.call(&host_id, method, p)).await {
                    Ok(res) => res,
                    Err(_) => Err(format!("查询主机 `{host_id}` 超时（{}s）", remote_timeout.as_secs())),
                }
            };
            let parsed = rpc_res.and_then(|val| {
                serde_json::from_value::<Vec<T>>(val)
                    .map_err(|e| format!("解析主机 `{host_id}` `{method}` 返回列表失败：{e}"))
            });
            (host_id, parsed)
        });
    }

    let mut items = Vec::new();
    let mut host_errors = Vec::new();
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((host_id, Ok(list))) => {
                for item in list {
                    items.push(HostTagged {
                        host_id: host_id.clone(),
                        item,
                    });
                }
            }
            Ok((host_id, Err(error))) => {
                host_errors.push(HostErrorItem { host_id, error });
            }
            Err(join_err) => {
                host_errors.push(HostErrorItem {
                    host_id: "unknown".to_string(),
                    error: format!("联邦聚合任务异常终止：{join_err}"),
                });
            }
        }
    }

    let sort_key = |id: &str| (id != LOCAL_HOST_ID, id.to_string());
    items.sort_by_key(|entry| sort_key(&entry.host_id));
    host_errors.sort_by_key(|entry| sort_key(&entry.host_id));

    FederatedResult { items, host_errors }
}

/// 联邦聚合工作树：每台主机先查询工作区列表，再汇总全部工作区下的 Git worktree（受整机超时保护）。
pub(crate) async fn run_federated_worktrees(
    hub: &HostHub,
    remote_timeout: Duration,
) -> FederatedResult<WorktreeInfo> {
    let mut host_ids = vec![LOCAL_HOST_ID.to_string()];
    host_ids.extend(hub.remote.connected_host_ids());

    let mut join_set: JoinSet<(String, Result<Vec<WorktreeInfo>, String>)> = JoinSet::new();
    for host_id in host_ids {
        let local = Arc::clone(&hub.local);
        let remote = Arc::clone(&hub.remote);
        join_set.spawn(async move {
            let fut = async {
                let ws_val = if host_id == LOCAL_HOST_ID {
                    dispatch_rpc(&local, "list_workspaces", serde_json::json!({})).await?
                } else {
                    remote
                        .call(&host_id, "list_workspaces", serde_json::json!({}))
                        .await?
                };
                let workspaces: Vec<WorkspaceRecord> = serde_json::from_value(ws_val)
                    .map_err(|e| format!("解析主机 `{host_id}` 工作区列表失败：{e}"))?;

                let mut seen_paths = HashSet::new();
                let mut collected = Vec::new();
                for ws in workspaces {
                    let params = serde_json::json!({ "workspace_id": ws.id });
                    let wt_res = if host_id == LOCAL_HOST_ID {
                        dispatch_rpc(&local, "list_workspace_worktrees", params).await
                    } else {
                        remote
                            .call(&host_id, "list_workspace_worktrees", params)
                            .await
                    };
                    // 单个非 Git 工作区报错时跳过，避免阻断同一主机其余合法工作区的 worktree 返回
                    if let Ok(wt_val) = wt_res {
                        if let Ok(list) = serde_json::from_value::<Vec<WorktreeInfo>>(wt_val) {
                            for wt in list {
                                if seen_paths.insert(wt.path.clone()) {
                                    collected.push(wt);
                                }
                            }
                        }
                    }
                }
                Ok(collected)
            };

            let res = if host_id == LOCAL_HOST_ID {
                fut.await
            } else {
                match tokio::time::timeout(remote_timeout, fut).await {
                    Ok(r) => r,
                    Err(_) => Err(format!("查询主机 `{host_id}` 工作树超时（{}s）", remote_timeout.as_secs())),
                }
            };
            (host_id, res)
        });
    }

    let mut items = Vec::new();
    let mut host_errors = Vec::new();
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((host_id, Ok(list))) => {
                for item in list {
                    items.push(HostTagged {
                        host_id: host_id.clone(),
                        item,
                    });
                }
            }
            Ok((host_id, Err(error))) => host_errors.push(HostErrorItem { host_id, error }),
            Err(join_err) => host_errors.push(HostErrorItem {
                host_id: "unknown".to_string(),
                error: format!("联邦工作树聚合任务异常终止：{join_err}"),
            }),
        }
    }

    let sort_key = |id: &str| (id != LOCAL_HOST_ID, id.to_string());
    items.sort_by_key(|entry| sort_key(&entry.host_id));
    host_errors.sort_by_key(|entry| sort_key(&entry.host_id));

    FederatedResult { items, host_errors }
}

#[tauri::command]
pub async fn federated_list_workspaces(
    hub: State<'_, HostHub>,
) -> Result<FederatedResult<WorkspaceRecord>, String> {
    Ok(run_federated_array_rpc(
        &hub,
        "list_workspaces",
        serde_json::json!({}),
        FEDERATED_REMOTE_TIMEOUT,
    )
    .await)
}

#[tauri::command]
pub async fn federated_list_flows(
    hub: State<'_, HostHub>,
) -> Result<FederatedResult<FlowOverviewDto>, String> {
    Ok(run_federated_array_rpc(
        &hub,
        "list_all_flows_overview",
        serde_json::json!({}),
        FEDERATED_REMOTE_TIMEOUT,
    )
    .await)
}

#[tauri::command]
pub async fn federated_list_approvals(
    hub: State<'_, HostHub>,
) -> Result<FederatedResult<ApprovalRecord>, String> {
    Ok(run_federated_array_rpc(
        &hub,
        "list_approvals",
        serde_json::json!({ "flow_id": null }),
        FEDERATED_REMOTE_TIMEOUT,
    )
    .await)
}

#[tauri::command]
pub async fn federated_list_assistants(
    hub: State<'_, HostHub>,
) -> Result<FederatedResult<zf_store::BotSummaryRecord>, String> {
    Ok(run_federated_array_rpc(
        &hub,
        "bot_list",
        serde_json::json!({ "tag": null, "enabled_only": false }),
        FEDERATED_REMOTE_TIMEOUT,
    )
    .await)
}

#[tauri::command]
pub async fn federated_list_worktrees(
    hub: State<'_, HostHub>,
) -> Result<FederatedResult<WorktreeInfo>, String> {
    Ok(run_federated_worktrees(&hub, FEDERATED_REMOTE_TIMEOUT).await)
}

#[tauri::command]
pub async fn federated_watchdog_health(
    hub: State<'_, HostHub>,
) -> Result<FederatedResult<WatchdogHealthItem>, String> {
    Ok(run_federated_array_rpc(
        &hub,
        "list_watchdog_health",
        serde_json::json!({}),
        FEDERATED_REMOTE_TIMEOUT,
    )
    .await)
}

// ============================================================================
// 基础本机信息、文件系统、终端与系统偏好命令（远端经 host_rpc 调用）
// ============================================================================

#[tauri::command]
pub async fn host_info(hub: State<'_, HostHub>) -> Result<HostInfoDto, String> {
    Ok(hub.local.svc_host_info())
}

#[tauri::command]
pub async fn fs_list_dir(
    hub: State<'_, HostHub>,
    path: Option<String>,
    include_files: Option<bool>,
    show_hidden: Option<bool>,
) -> Result<FsDirListingDto, String> {
    hub.local.svc_fs_list_dir(
        path.as_deref(),
        include_files.unwrap_or(false),
        show_hidden.unwrap_or(false),
    )
}

#[tauri::command]
pub async fn fs_read_file(
    hub: State<'_, HostHub>,
    path: String,
) -> Result<FsFileContentDto, String> {
    hub.local.svc_fs_read_file(&path)
}

#[tauri::command]
pub async fn fs_search_files(
    hub: State<'_, HostHub>,
    root_path: String,
    query: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<FsSearchHitDto>, String> {
    hub.local
        .svc_fs_search_files(&root_path, query.as_deref().unwrap_or_default(), limit.unwrap_or(40))
}

#[tauri::command]
pub async fn pty_open(
    hub: State<'_, HostHub>,
    session_id: String,
    cwd: String,
    cols: u16,
    rows: u16,
) -> Result<PtyOpenResultDto, String> {
    hub.local.svc_pty_open(&session_id, &cwd, cols, rows).await
}

#[tauri::command]
pub async fn pty_write(
    hub: State<'_, HostHub>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    hub.local.svc_pty_write(&session_id, &data).await
}

#[tauri::command]
pub async fn pty_resize(
    hub: State<'_, HostHub>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    hub.local.svc_pty_resize(&session_id, cols, rows).await
}

#[tauri::command]
pub async fn pty_close(hub: State<'_, HostHub>, session_id: String) -> Result<(), String> {
    hub.local.svc_pty_close(&session_id).await
}

/// 同步切换前端语言与 macOS 原生全局菜单栏文案。
#[tauri::command]
pub fn set_app_locale(app: AppHandle, locale: String) -> Result<(), String> {
    crate::menu::apply_app_menu(&app, &locale).map_err(|e| e.to_string())
}

/// 校验外部浏览器链接：仅允许 http/https，且不得包含空白或控制字符（防止协议注入）。
fn validate_external_url(url: &str) -> Result<&str, String> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return Err("仅支持打开 http/https 链接".into());
    }
    if trimmed.len() > 2048 || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("链接包含非法字符".into());
    }
    Ok(trimmed)
}

#[cfg(target_os = "macos")]
fn launch_system_browser(url: &str) -> std::io::Result<()> {
    std::process::Command::new("open")
        .arg(url)
        .spawn()
        .map(|_| ())
}

#[cfg(target_os = "windows")]
fn launch_system_browser(url: &str) -> std::io::Result<()> {
    // 统一走 hidden_command 自动附加 CREATE_NO_WINDOW，避免闪现黑色控制台窗口
    zf_vault::proc::hidden_command("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn()
        .map(|_| ())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn launch_system_browser(url: &str) -> std::io::Result<()> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .spawn()
        .map(|_| ())
}

/// 使用系统默认浏览器打开外部链接（供关于弹窗等项目主页链接调用）。
#[tauri::command]
pub fn open_external_url(url: String) -> Result<(), String> {
    let target = validate_external_url(&url)?;
    launch_system_browser(target).map_err(|e| format!("无法启动系统浏览器: {e}"))
}

// ============================================================================
// 核心本地工作台兼容命令（直连 hub.local；远端与多机统一经由 host_rpc 调用）
// ============================================================================

#[tauri::command]
pub async fn list_workspaces(
    hub: State<'_, HostHub>,
) -> Result<Vec<WorkspaceRecord>, String> {
    hub.local.svc_list_workspaces()
}

#[tauri::command]
pub async fn register_workspace(
    hub: State<'_, HostHub>,
    name: String,
    root_path: String,
) -> Result<WorkspaceRecord, String> {
    hub.local.svc_register_workspace(&name, &root_path)
}

#[tauri::command]
pub async fn delete_workspace(
    hub: State<'_, HostHub>,
    workspace_id: String,
) -> Result<(), String> {
    hub.local.svc_delete_workspace(&workspace_id).await
}

#[tauri::command]
pub async fn list_flows(
    hub: State<'_, HostHub>,
    workspace_id: String,
) -> Result<Vec<FlowRecord>, String> {
    hub.local.svc_list_flows(&workspace_id)
}

#[tauri::command]
pub async fn start_flow(
    hub: State<'_, HostHub>,
    workspace_id: String,
    workflow_yaml: String,
    inputs: serde_json::Value,
    flow_id: Option<String>,
    worktree: Option<SessionWorktreeLaunchOption>,
) -> Result<FlowRecord, String> {
    hub.local
        .svc_start_flow(&workspace_id, &workflow_yaml, inputs, flow_id, worktree)
        .await
}

/// 创建非工作流模式「普通对话」会话（直接透传给原生 Runtime，不注入 Agent / Skill / Hook / MCP）。
#[tauri::command]
pub async fn start_plain_chat(
    hub: State<'_, HostHub>,
    workspace_id: String,
    runtime_id: Option<String>,
    model_id: Option<String>,
    worktree: Option<SessionWorktreeLaunchOption>,
) -> Result<FlowRecord, String> {
    hub.local
        .svc_start_plain_chat(
            &workspace_id,
            runtime_id.as_deref(),
            model_id.as_deref(),
            worktree,
        )
        .await
}

#[tauri::command]
pub async fn get_flow_detail(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowDetailDto, String> {
    hub.local.svc_get_flow_detail(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn update_node_agent(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    agent_id: Option<String>,
) -> Result<NodeRecord, String> {
    hub
        .local
        .svc_update_node_agent(&workspace_id, &flow_id, &node_key, agent_id.as_deref())
        .await
}

#[tauri::command]
pub async fn dispatch_node(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
) -> Result<NodeRecord, String> {
    hub
        .local
        .svc_dispatch_node(&workspace_id, &flow_id, &node_key)
        .await
}

#[tauri::command]
pub async fn expand_dynamic_node(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    container_key: String,
) -> Result<NodeRecord, String> {
    hub
        .local
        .svc_expand_dynamic_node(&workspace_id, &flow_id, &container_key)
        .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn execute_node_with_runtime(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    brief: String,
    runtime_override: Option<String>,
    model_override: Option<String>,
    reasoning_effort: Option<String>,
) -> Result<ExecuteOutcomeDto, String> {
    hub
        .local
        .svc_execute_node_with_options(
            &workspace_id,
            &flow_id,
            &node_key,
            &brief,
            runtime_override.as_deref(),
            model_override.as_deref(),
            reasoning_effort.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn trigger_rework(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    target_node_key: String,
    reason: String,
) -> Result<NodeRecord, String> {
    hub
        .local
        .svc_trigger_rework(&workspace_id, &flow_id, &target_node_key, &reason)
        .await
}

#[tauri::command]
pub async fn recover_flow(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
) -> Result<RecoveryDto, String> {
    hub.local.svc_recover_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn archive_flow(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowRecord, String> {
    hub.local.svc_archive_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn unarchive_flow(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowRecord, String> {
    hub.local.svc_unarchive_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
pub async fn delete_flow(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
) -> Result<(), String> {
    hub.local.svc_delete_flow(&workspace_id, &flow_id).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn chat_orchestrator(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    message: String,
    attachments: Option<Vec<ChatAttachmentInput>>,
    runtime_override: Option<String>,
    model_override: Option<String>,
    reasoning_effort: Option<String>,
    handoff_mode: Option<String>,
) -> Result<TranscriptItemRecord, String> {
    let atts = attachments.unwrap_or_default();
    hub
        .local
        .svc_chat_orchestrator_with_handoff(
            &workspace_id,
            &flow_id,
            &message,
            &atts,
            runtime_override.as_deref(),
            model_override.as_deref(),
            reasoning_effort.as_deref(),
            handoff_mode.as_deref(),
        )
        .await
}

/// 校验并解析 Tauri 命令可选 `host_id`：`None` 或 `"local"` 走本机，其余严格路由远端，空白字符串报错绝不回退。
pub(crate) fn resolve_remote_host_target(host_id: Option<&str>) -> Result<Option<&str>, String> {
    let Some(raw) = host_id else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("{ERR_HOST_OFFLINE}: 主机 ID 不能为空"));
    }
    if trimmed == LOCAL_HOST_ID {
        Ok(None)
    } else {
        Ok(Some(trimmed))
    }
}

#[tauri::command]
pub async fn interrupt_orchestrator(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    force: Option<bool>,
    host_id: Option<String>,
) -> Result<Vec<String>, String> {
    let force_flag = force.unwrap_or(false);
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "interrupt_orchestrator",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "force": force_flag,
                }),
            )
            .await;
    }
    hub.local
        .svc_interrupt_orchestrator_with_force(&workspace_id, &flow_id, force_flag)
        .await
}

/// 更新会话级运行时动态选项（支持 `host_id` 本机/远端统一路由与显式 `null` 清空权限模式/思考等级）。
#[tauri::command]
pub async fn update_flow_runtime_options(
    hub: State<'_, HostHub>,
    input: UpdateFlowRuntimeOptionsInput,
    host_id: Option<String>,
) -> Result<FlowRuntimeOptionsResultDto, String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        let params = serde_json::to_value(&input)
            .map_err(|e| format!("序列化运行时选项入参失败: {e}"))?;
        return hub
            .call_host_typed(remote_id, "update_flow_runtime_options", params)
            .await;
    }
    hub.local.svc_update_flow_runtime_options(input).await
}

/// 提交三路合一实时权限审批裁决（支持 `host_id` 本机/远端统一路由）。
#[tauri::command]
pub async fn respond_runtime_permission(
    hub: State<'_, HostHub>,
    flow_id: String,
    approval_id: String,
    decision: String,
    feedback: Option<String>,
    host_id: Option<String>,
) -> Result<RuntimePermissionResolveDto, String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "respond_runtime_permission",
                serde_json::json!({
                    "flow_id": flow_id,
                    "approval_id": approval_id,
                    "decision": decision,
                    "feedback": feedback,
                }),
            )
            .await;
    }
    hub.local
        .svc_respond_runtime_permission(&flow_id, &approval_id, &decision, feedback.as_deref())
        .await
}

/// 列出指定会话的全部原生子代理执行记录（支持 `host_id` 本机/远端统一路由）。
#[tauri::command]
pub async fn list_subagent_runs(
    hub: State<'_, HostHub>,
    flow_id: String,
    host_id: Option<String>,
) -> Result<Vec<SubagentRunDto>, String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "list_subagent_runs",
                serde_json::json!({ "flow_id": flow_id }),
            )
            .await;
    }
    hub.local.svc_list_subagent_runs(&flow_id).await
}

/// 读取指定原生子代理独立子通道完整时间线（支持 `host_id` 本机/远端统一路由）。
#[tauri::command]
pub async fn get_subagent_transcript(
    hub: State<'_, HostHub>,
    flow_id: String,
    subagent_id: String,
    host_id: Option<String>,
) -> Result<Vec<TranscriptItemRecord>, String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        return hub
            .call_host_typed(
                remote_id,
                "get_subagent_transcript",
                serde_json::json!({
                    "flow_id": flow_id,
                    "subagent_id": subagent_id,
                }),
            )
            .await;
    }
    hub.local
        .svc_get_subagent_transcript(&flow_id, &subagent_id)
        .await
}

/// 定向停止指定原生子代理（支持 `host_id` 本机/远端统一路由）。
#[tauri::command]
pub async fn stop_subagent(
    hub: State<'_, HostHub>,
    flow_id: String,
    subagent_id: String,
    host_id: Option<String>,
) -> Result<(), String> {
    if let Some(remote_id) = resolve_remote_host_target(host_id.as_deref())? {
        let _: serde_json::Value = hub
            .call_host(
                remote_id,
                "stop_subagent",
                serde_json::json!({
                    "flow_id": flow_id,
                    "subagent_id": subagent_id,
                }),
            )
            .await?;
        return Ok(());
    }
    hub.local.svc_stop_subagent(&flow_id, &subagent_id).await
}

#[tauri::command]
pub async fn revert_orchestrator_turn(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    transcript_item_id: i64,
) -> Result<usize, String> {
    hub
        .local
        .svc_revert_orchestrator_turn(&workspace_id, &flow_id, transcript_item_id)
        .await
}

#[tauri::command]
pub async fn clear_orchestrator_session(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
) -> Result<TranscriptItemRecord, String> {
    hub
        .local
        .svc_clear_orchestrator_session(&workspace_id, &flow_id)
        .await
}

#[tauri::command]
pub async fn fork_orchestrator_turn(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    transcript_item_id: i64,
    new_title: Option<String>,
) -> Result<FlowRecord, String> {
    hub.local
        .svc_fork_orchestrator_turn_with_title(&workspace_id, &flow_id, transcript_item_id, new_title)
        .await
}

#[tauri::command]
pub async fn send_orchestrator_followup(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    message: String,
    attachments: Option<Vec<ChatAttachmentInput>>,
) -> Result<bool, String> {
    let atts = attachments.unwrap_or_default();
    hub
        .local
        .svc_send_orchestrator_followup_with_attachments(
            &workspace_id,
            &flow_id,
            &message,
            &atts,
        )
        .await
}

#[tauri::command]
pub async fn get_chat_attachment(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    relative_path: String,
) -> Result<ChatAttachmentPreviewDto, String> {
    hub
        .local
        .svc_get_chat_attachment(&workspace_id, &flow_id, &relative_path)
        .await
}

#[tauri::command]
pub async fn list_transcripts(
    hub: State<'_, HostHub>,
    flow_id: String,
    channel: Option<String>,
    node_key: Option<String>,
) -> Result<Vec<TranscriptItemRecord>, String> {
    hub
        .local
        .svc_list_transcripts(&flow_id, channel.as_deref(), node_key.as_deref())
}

#[tauri::command]
pub async fn list_agent_sessions(
    hub: State<'_, HostHub>,
    flow_id: String,
) -> Result<Vec<AgentSessionRecord>, String> {
    hub.local.svc_list_agent_sessions(&flow_id)
}

#[tauri::command]
pub async fn interrupt_node(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
) -> Result<NodeRecord, String> {
    hub
        .local
        .svc_interrupt_node(&workspace_id, &flow_id, &node_key)
        .await
}

#[tauri::command]
pub async fn send_agent_message(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    to_session: String,
    message: String,
) -> Result<serde_json::Value, String> {
    hub
        .local
        .svc_send_agent_message(&workspace_id, &flow_id, &to_session, &message)
        .await
}

#[tauri::command]
pub async fn list_artifacts(
    hub: State<'_, HostHub>,
    flow_id: String,
) -> Result<Vec<ArtifactVersionRecord>, String> {
    hub.local.svc_list_artifacts(&flow_id)
}

#[tauri::command]
pub async fn get_artifact_diff(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    from_version: Option<u32>,
    to_version: Option<u32>,
) -> Result<String, String> {
    hub
        .local
        .svc_get_artifact_diff(&workspace_id, &flow_id, &artifact_key, from_version, to_version)
        .await
}

#[tauri::command]
pub async fn get_artifact_content(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    version: Option<u32>,
) -> Result<String, String> {
    hub
        .local
        .svc_get_artifact_content(&workspace_id, &flow_id, &artifact_key, version)
        .await
}

#[tauri::command]
pub async fn get_artifact_preview(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    version: Option<u32>,
) -> Result<ArtifactPreviewDto, String> {
    hub
        .local
        .svc_get_artifact_preview(&workspace_id, &flow_id, &artifact_key, version)
        .await
}

#[tauri::command]
pub async fn list_approvals(
    hub: State<'_, HostHub>,
    flow_id: Option<String>,
) -> Result<Vec<ApprovalRecord>, String> {
    hub.local.svc_list_approvals(flow_id.as_deref())
}

#[tauri::command]
pub async fn submit_approval(
    hub: State<'_, HostHub>,
    workspace_id: String,
    approval_id: String,
    verdict: ApprovalVerdict,
) -> Result<ApprovalRecord, String> {
    hub
        .local
        .svc_submit_approval(&workspace_id, &approval_id, verdict)
        .await
}

#[tauri::command]
pub async fn list_review_threads(
    hub: State<'_, HostHub>,
    flow_id: String,
    artifact_key: Option<String>,
) -> Result<Vec<InlineCommentThread>, String> {
    hub
        .local
        .svc_list_review_threads(&flow_id, artifact_key.as_deref())
}

#[tauri::command]
pub async fn resolve_review_thread(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    thread_id: String,
) -> Result<InlineCommentThread, String> {
    hub
        .local
        .svc_resolve_review_thread(&workspace_id, &flow_id, &thread_id)
        .await
}

#[tauri::command]
pub async fn reopen_review_thread(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    thread_id: String,
) -> Result<InlineCommentThread, String> {
    hub
        .local
        .svc_reopen_review_thread(&workspace_id, &flow_id, &thread_id)
        .await
}

#[tauri::command]
pub async fn reply_review_thread(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    thread_id: String,
    body: String,
    author: Option<String>,
) -> Result<InlineCommentThread, String> {
    let resolved_author = author.unwrap_or_else(|| "human".into());
    hub
        .local
        .svc_reply_review_thread(
            &workspace_id,
            &flow_id,
            &thread_id,
            &resolved_author,
            &body,
        )
        .await
}

#[tauri::command]
pub async fn validate_workflow_yaml(
    hub: State<'_, HostHub>,
    yaml: String,
) -> Result<WorkflowValidationDto, String> {
    Ok(hub.local.svc_validate_workflow_yaml(&yaml))
}

#[tauri::command]
pub async fn market_search(
    hub: State<'_, HostHub>,
    query: String,
) -> Result<Vec<CatalogEntry>, String> {
    hub.local.svc_market_search(&query)
}

#[tauri::command]
pub async fn market_get_yaml(
    hub: State<'_, HostHub>,
    id: String,
    version: Option<String>,
) -> Result<String, String> {
    hub.local.svc_market_get_yaml(&id, version.as_deref())
}

#[tauri::command]
pub async fn market_get_layout(
    hub: State<'_, HostHub>,
    id: String,
    version: Option<String>,
) -> Result<Option<String>, String> {
    hub.local.svc_market_get_layout(&id, version.as_deref())
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn market_publish_from_yaml(
    hub: State<'_, HostHub>,
    id: String,
    name: String,
    version: String,
    description: String,
    tags: Vec<String>,
    workflow_yaml: String,
    layout_json: Option<String>,
) -> Result<CatalogEntry, String> {
    hub.local.svc_market_publish_from_yaml(MarketPublishParams {
            id: &id,
            name: &name,
            version: &version,
            description: &description,
            tags,
            workflow_yaml: &workflow_yaml,
            layout_json,
        })
}

#[tauri::command]
pub async fn market_delete_workflow(
    hub: State<'_, HostHub>,
    id: String,
    version: String,
) -> Result<(), String> {
    hub.local.svc_market_delete_workflow(&id, &version)
}

#[tauri::command]
pub async fn probe_runtimes(
    hub: State<'_, HostHub>,
) -> Result<Vec<RuntimeInfoDto>, String> {
    hub.local.svc_probe_runtimes().await
}

#[tauri::command]
pub async fn probe_runtime_commands(
    hub: State<'_, HostHub>,
    workspace_id: String,
    runtime_id: String,
    force_refresh: Option<bool>,
) -> Result<RuntimeCommandsResultDto, String> {
    let force = force_refresh.unwrap_or(false);
    hub
        .local
        .svc_probe_runtime_commands(&workspace_id, &runtime_id, force)
        .await
}

#[tauri::command]
pub async fn list_plugins(
    hub: State<'_, HostHub>,
) -> Result<Vec<PluginDescriptor>, String> {
    Ok(hub.local.svc_list_plugins())
}

#[tauri::command]
pub async fn load_plugin(
    hub: State<'_, HostHub>,
    name: String,
) -> Result<Vec<PluginDescriptor>, String> {
    hub.local.svc_load_plugin(&name).await
}

#[tauri::command]
pub async fn unload_plugin(
    hub: State<'_, HostHub>,
    name: String,
) -> Result<Vec<PluginDescriptor>, String> {
    hub.local.svc_unload_plugin(&name).await
}

#[tauri::command]
pub async fn install_plugin(
    hub: State<'_, HostHub>,
    source_dir: String,
) -> Result<Vec<PluginDescriptor>, String> {
    hub.local.svc_install_plugin(&source_dir).await
}

#[tauri::command]
pub async fn uninstall_plugin(
    hub: State<'_, HostHub>,
    name: String,
) -> Result<Vec<PluginDescriptor>, String> {
    hub.local.svc_uninstall_plugin(&name).await
}

/// 查询宿主当前生效的安全策略状态（本地或远端窗口均支持）。
#[tauri::command]
pub async fn get_security_policy_status(
    hub: State<'_, HostHub>,
) -> Result<zf_host::SecurityPolicyStatus, String> {
    Ok(hub.local.svc_get_security_policy_status())
}

/// 通过 ZPF v2 统一安装管线安装插件 Spec（参数名为 `req`，前端调用传 `{ req }`）。
#[tauri::command]
pub async fn install_plugin_spec(
    hub: State<'_, HostHub>,
    req: InstallPluginSpecInput,
) -> Result<InstallPluginServiceResult, String> {
    hub.local.svc_install_plugin_spec(req).await
}

/// 校验插件目录中的 `plugins.lock.json` 完整性。
#[tauri::command]
pub async fn verify_plugins_lock(
    hub: State<'_, HostHub>,
) -> Result<(), String> {
    hub.local.svc_verify_plugins_lock()
}

/// 列出全部或指定插件已注册的动态扩展点快照。
#[tauri::command]
pub async fn list_plugin_extensions(
    hub: State<'_, HostHub>,
    plugin_name: Option<String>,
) -> Result<Vec<zf_host::PluginExtensionSnapshot>, String> {
    Ok(hub
            .local
            .svc_list_plugin_extensions(plugin_name.as_deref()))
}

/// 获取指定插件的声明式设置 Schema 与脱敏配置值（不含任何 `x-secret` 明文）。
#[tauri::command]
pub async fn get_plugin_config(
    hub: State<'_, HostHub>,
    plugin_name: String,
) -> Result<PluginConfigViewDto, String> {
    hub.local.svc_get_plugin_config(&plugin_name)
}

/// 保存插件配置并尝试热推送给活跃插件（返回脱敏配置视图）。
#[tauri::command]
pub async fn save_plugin_config(
    hub: State<'_, HostHub>,
    input: SavePluginConfigInput,
) -> Result<PluginConfigViewDto, String> {
    hub.local.svc_save_plugin_config(input).await
}

/// 列出全部活跃插件声明的斜杠命令。
#[tauri::command]
pub async fn list_plugin_commands(
    hub: State<'_, HostHub>,
) -> Result<Vec<zf_host::IndexedCommand>, String> {
    Ok(hub.local.svc_list_plugin_commands())
}

/// 执行已注册的插件斜杠命令。
#[tauri::command]
pub async fn execute_plugin_command(
    hub: State<'_, HostHub>,
    input: ExecutePluginCommandInput,
) -> Result<ExecutePluginCommandResultDto, String> {
    hub.local.svc_execute_plugin_command(input).await
}

/// 列出全部活跃插件声明的自定义工作流节点。
#[tauri::command]
pub async fn list_plugin_workflow_nodes(
    hub: State<'_, HostHub>,
) -> Result<Vec<zf_host::IndexedWorkflowNode>, String> {
    Ok(hub.local.svc_list_plugin_workflow_nodes())
}

/// 按 `(order, plugin_name, slot_id)` 升序列出全部已索引的插件 UI 插槽（可选按 `kind` 过滤）。
#[tauri::command]
pub async fn list_plugin_ui_slots(
    hub: State<'_, HostHub>,
    kind: Option<String>,
) -> Result<Vec<zf_host::IndexedUiSlot>, String> {
    Ok(hub.local.svc_list_plugin_ui_slots(kind.as_deref()))
}

/// 渲染指定插件的 L1 声明式 UI 插槽并返回校验后的 JSON 对象。
#[tauri::command]
pub async fn render_plugin_declarative_ui(
    hub: State<'_, HostHub>,
    input: RenderPluginUiInput,
) -> Result<serde_json::Value, String> {
    hub.local.svc_render_plugin_declarative_ui(input).await
}

/// 调用指定插件 UI 插槽动作并返回结构化执行结果。
#[tauri::command]
pub async fn invoke_plugin_ui_action(
    hub: State<'_, HostHub>,
    input: InvokePluginUiActionInput,
) -> Result<InvokePluginUiActionResultDto, String> {
    hub.local.svc_invoke_plugin_ui_action(input).await
}

/// 列出已保存的全部 `zf.bundle` 环境组合包记录。
#[tauri::command]
pub async fn list_plugin_bundles(
    hub: State<'_, HostHub>,
) -> Result<Vec<zf_host::SavedBundleRecord>, String> {
    hub.local.svc_list_plugin_bundles()
}

/// 将当前宿主普通插件与脱敏非敏感配置导出为 `zf.bundle` TOML 配方。
#[tauri::command]
pub async fn export_plugin_bundle(
    hub: State<'_, HostHub>,
    input: ExportPluginBundleInput,
) -> Result<ExportPluginBundleResultDto, String> {
    hub.local.svc_export_plugin_bundle(input)
}

/// 按安全门禁应用 `zf.bundle` 组合包（支持权限审批与 Cargo 编译确认暂停态）。
#[tauri::command]
pub async fn apply_plugin_bundle(
    hub: State<'_, HostHub>,
    input: ApplyPluginBundleInput,
) -> Result<zf_host::BundleApplyOutcome, String> {
    hub.local.svc_apply_plugin_bundle(input).await
}

/// 在已保存组合包的不同 Profile 间热切换普通插件启停与非敏感配置覆盖。
#[tauri::command]
pub async fn switch_bundle_profile(
    hub: State<'_, HostHub>,
    input: SwitchBundleProfileInput,
) -> Result<zf_host::BundleSwitchOutcome, String> {
    hub.local.svc_switch_bundle_profile(input).await
}

#[tauri::command]
pub async fn list_runtime_configs(
    hub: State<'_, HostHub>,
) -> Result<Vec<RuntimeViewDto>, String> {
    hub.local.svc_list_runtime_configs()
}

#[tauri::command]
pub async fn scan_runtime(
    hub: State<'_, HostHub>,
    runtime_id: String,
) -> Result<RuntimeViewDto, String> {
    hub.local.svc_scan_runtime(&runtime_id).await
}

#[tauri::command]
pub async fn scan_local_runtimes(
    hub: State<'_, HostHub>,
) -> Result<Vec<RuntimeViewDto>, String> {
    hub.local.svc_scan_local_runtimes().await
}

#[tauri::command]
pub async fn save_runtime_config(
    hub: State<'_, HostHub>,
    input: RuntimeConfigInput,
) -> Result<RuntimeViewDto, String> {
    hub.local.svc_save_runtime_config(input).await
}

#[tauri::command]
pub async fn update_workspace_config(
    hub: State<'_, HostHub>,
    input: WorkspaceConfigInput,
) -> Result<WorkspaceRecord, String> {
    hub.local.svc_update_workspace_config(input)
}

#[tauri::command]
pub async fn list_agents(
    hub: State<'_, HostHub>,
) -> Result<Vec<AgentProfileRecord>, String> {
    hub.local.svc_list_agents()
}

#[tauri::command]
pub async fn save_agent(
    hub: State<'_, HostHub>,
    input: AgentProfileInput,
) -> Result<AgentProfileRecord, String> {
    hub.local.svc_save_agent(input)
}

#[tauri::command]
pub async fn delete_agent(
    hub: State<'_, HostHub>,
    id: String,
) -> Result<(), String> {
    hub.local.svc_delete_agent(&id)
}

#[tauri::command]
pub async fn reset_builtin_agent(
    hub: State<'_, HostHub>,
    id: String,
) -> Result<AgentProfileRecord, String> {
    hub.local.svc_reset_builtin_agent(&id)
}

#[tauri::command]
pub async fn preview_merged_agent_config(
    hub: State<'_, HostHub>,
    workspace_id: String,
    agent_id: String,
) -> Result<MergedConfigPreviewDto, String> {
    hub
        .local
        .svc_preview_merged_agent_config(&workspace_id, &agent_id)
}

#[tauri::command]
pub async fn list_shared_skills(
    hub: State<'_, HostHub>,
) -> Result<Vec<SharedSkillRecord>, String> {
    hub.local.svc_list_shared_skills()
}

#[tauri::command]
pub async fn import_skill_from_path(
    hub: State<'_, HostHub>,
    source_path: String,
) -> Result<SharedSkillRecord, String> {
    hub.local.svc_import_skill_from_path(&source_path)
}

#[tauri::command]
pub async fn delete_shared_skill(
    hub: State<'_, HostHub>,
    id: String,
) -> Result<(), String> {
    hub.local.svc_delete_shared_skill(&id)
}

#[tauri::command]
pub async fn scan_local_skills(
    hub: State<'_, HostHub>,
) -> Result<Vec<SharedSkillRecord>, String> {
    hub.local.svc_scan_local_skills()
}

#[tauri::command]
pub async fn list_shared_mcps(
    hub: State<'_, HostHub>,
) -> Result<Vec<SharedMcpRecord>, String> {
    hub.local.svc_list_shared_mcps()
}

#[tauri::command]
pub async fn save_shared_mcp(
    hub: State<'_, HostHub>,
    input: SharedMcpInput,
) -> Result<SharedMcpRecord, String> {
    hub.local.svc_save_shared_mcp(input)
}

#[tauri::command]
pub async fn delete_shared_mcp(
    hub: State<'_, HostHub>,
    id: String,
) -> Result<(), String> {
    hub.local.svc_delete_shared_mcp(&id)
}

#[tauri::command]
pub async fn scan_local_mcps(
    hub: State<'_, HostHub>,
) -> Result<Vec<SharedMcpRecord>, String> {
    hub.local.svc_scan_local_mcps()
}

#[tauri::command]
pub async fn list_all_flows_overview(
    hub: State<'_, HostHub>,
) -> Result<Vec<FlowOverviewDto>, String> {
    hub.local.svc_list_all_flows_overview().await
}

#[tauri::command]
pub async fn preview_effective_node_config(
    hub: State<'_, HostHub>,
    input: EffectiveNodeConfigInput,
) -> Result<EffectiveNodeConfigDto, String> {
    hub.local.svc_preview_effective_node_config(input)
}

#[tauri::command]
pub async fn save_shared_skill(
    hub: State<'_, HostHub>,
    input: SaveSharedSkillInput,
) -> Result<SharedSkillRecord, String> {
    hub.local.svc_save_shared_skill(input)
}

#[tauri::command]
pub async fn test_shared_mcp(
    hub: State<'_, HostHub>,
    input: SharedMcpInput,
) -> Result<McpTestResultDto, String> {
    hub.local.svc_test_shared_mcp(input).await
}

#[tauri::command]
pub async fn update_node_overrides(
    hub: State<'_, HostHub>,
    input: NodeOverrideInput,
) -> Result<NodeRecord, String> {
    hub.local.svc_update_node_overrides(input).await
}

#[tauri::command]
pub async fn apply_graph_patch_tx(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    patch: GraphPatchTx,
) -> Result<GraphPatchOutcome, String> {
    hub
        .local
        .svc_apply_graph_patch_tx(&workspace_id, &flow_id, patch)
        .await
}

#[tauri::command]
pub async fn propose_graph_patch(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    reason: String,
    patch: GraphPatchTx,
) -> Result<ApprovalRecord, String> {
    hub
        .local
        .svc_propose_graph_patch(&workspace_id, &flow_id, &node_key, &reason, patch)
        .await
}

#[tauri::command]
pub async fn update_flow_resilience(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    autonomy_profile: AutonomyProfile,
    resilience: ResiliencePolicy,
) -> Result<FlowRecord, String> {
    hub
        .local
        .svc_update_flow_resilience(&workspace_id, &flow_id, autonomy_profile, resilience)
        .await
}

#[tauri::command]
pub async fn list_watchdog_health(
    hub: State<'_, HostHub>,
) -> Result<Vec<WatchdogHealthItem>, String> {
    hub.local.svc_list_watchdog_health().await
}

#[tauri::command]
pub async fn get_metrics_summary(
    hub: State<'_, HostHub>,
    flow_id: Option<String>,
) -> Result<FlowMetricsSummary, String> {
    hub.local.svc_get_metrics_summary(flow_id.as_deref())
}

#[tauri::command]
pub async fn get_usage_summary(
    hub: State<'_, HostHub>,
    query: zf_usage::UsageSummaryQuery,
) -> Result<zf_usage::UsageSummaryPayload, String> {
    hub.local.svc_get_usage_summary(query)
}

#[tauri::command]
pub async fn get_usage_status(
    hub: State<'_, HostHub>,
) -> Result<zf_usage::UsageStatusPayload, String> {
    Ok(hub.local.svc_get_usage_status())
}

#[tauri::command]
pub async fn trigger_usage_scan(
    hub: State<'_, HostHub>,
    runtime_id: Option<String>,
    full_rebuild: Option<bool>,
) -> Result<zf_usage::UsageStatusPayload, String> {
    let rebuild = full_rebuild.unwrap_or(false);
    hub.local.svc_trigger_usage_scan(runtime_id, rebuild).await
}

#[tauri::command]
pub async fn save_usage_settings(
    hub: State<'_, HostHub>,
    settings: zf_usage::UsageSettings,
) -> Result<zf_usage::UsageStatusPayload, String> {
    hub.local.svc_save_usage_settings(settings)
}

#[tauri::command]
pub async fn export_usage_data(
    hub: State<'_, HostHub>,
    format: zf_usage::ExportFormat,
    query: zf_usage::UsageSummaryQuery,
) -> Result<String, String> {
    hub.local.svc_export_usage_data(format, query)
}

#[tauri::command]
pub async fn get_fleet_audit(
    hub: State<'_, HostHub>,
    workspace_id: Option<String>,
    workflow_id: Option<String>,
    model_id: Option<String>,
    template_version: Option<String>,
    category: Option<String>,
) -> Result<FleetAuditBundleDto, String> {
    hub
        .local
        .svc_get_fleet_audit(
            workspace_id.as_deref(),
            workflow_id.as_deref(),
            model_id.as_deref(),
            template_version.as_deref(),
            category.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn list_eval_cases(
    hub: State<'_, HostHub>,
    workflow_id: Option<String>,
) -> Result<Vec<zf_contracts::model::EvalCaseRecord>, String> {
    hub.local.svc_list_eval_cases(workflow_id.as_deref())
}

#[tauri::command]
pub async fn run_eval_suite(
    hub: State<'_, HostHub>,
    workspace_id: Option<String>,
    workflow_id: Option<String>,
    candidate_overlay_id: Option<String>,
) -> Result<zf_engine::observability::EvalSuiteReport, String> {
    hub
        .local
        .svc_run_eval_suite(
            workspace_id.as_deref(),
            workflow_id.as_deref(),
            candidate_overlay_id.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn list_prompt_templates(
    hub: State<'_, HostHub>,
) -> Result<Vec<PromptTemplateItemDto>, String> {
    hub.local.svc_list_prompt_templates()
}

#[tauri::command]
pub async fn save_prompt_template_override(
    hub: State<'_, HostHub>,
    rel_path: String,
    content: String,
) -> Result<PromptTemplateItemDto, String> {
    hub
            .local
            .svc_save_prompt_template_override(&rel_path, &content)
}

#[tauri::command]
pub async fn reset_prompt_template_override(
    hub: State<'_, HostHub>,
    rel_path: String,
) -> Result<PromptTemplateItemDto, String> {
    hub.local.svc_reset_prompt_template_override(&rel_path)
}

#[tauri::command]
pub async fn list_rsi_proposals(
    hub: State<'_, HostHub>,
    flow_id: Option<String>,
    status: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<zf_contracts::model::RsiProposalRecord>, String> {
    hub
        .local
        .svc_list_rsi_proposals(flow_id.as_deref(), status.as_deref(), limit)
}

#[tauri::command]
pub async fn transition_rsi_proposal(
    hub: State<'_, HostHub>,
    workspace_id: Option<String>,
    proposal_id: String,
    action: String,
    reason: Option<String>,
) -> Result<zf_contracts::model::RsiProposalRecord, String> {
    hub
        .local
        .svc_transition_rsi_proposal(
            workspace_id.as_deref(),
            &proposal_id,
            &action,
            reason.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn export_eval_from_incident(
    hub: State<'_, HostHub>,
    workspace_id: Option<String>,
    incident_id: String,
) -> Result<zf_contracts::model::EvalCaseRecord, String> {
    hub
        .local
        .svc_export_eval_from_incident(workspace_id.as_deref(), &incident_id)
        .await
}

#[tauri::command]
pub async fn replay_flow(
    hub: State<'_, HostHub>,
    workspace_id: Option<String>,
    flow_id: String,
) -> Result<zf_engine::observability::FlowReplayReport, String> {
    hub
        .local
        .svc_replay_flow(workspace_id.as_deref(), &flow_id)
        .await
}

#[tauri::command]
pub async fn get_project_harness_config(
    hub: State<'_, HostHub>,
    workspace_id: String,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    hub.local.svc_get_project_harness_config(&workspace_id)
}

#[tauri::command]
pub async fn save_project_harness_config(
    hub: State<'_, HostHub>,
    workspace_id: String,
    checks: std::collections::BTreeMap<String, String>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    hub
        .local
        .svc_save_project_harness_config(&workspace_id, checks)
}

#[tauri::command]
pub async fn list_workspace_worktrees(
    hub: State<'_, HostHub>,
    workspace_id: String,
) -> Result<Vec<WorktreeInfo>, String> {
    hub.local.svc_list_workspace_worktrees(&workspace_id)
}

#[tauri::command]
pub async fn list_all_worktrees(
    hub: State<'_, HostHub>,
    workspace_id: Option<String>,
    include_external: Option<bool>,
) -> Result<Vec<WorktreeInfo>, String> {
    let include_ext = include_external.unwrap_or(true);
    hub.local
        .svc_list_all_worktrees(workspace_id.as_deref(), include_ext)
}

#[tauri::command]
pub async fn list_workspace_branches(
    hub: State<'_, HostHub>,
    workspace_id: String,
) -> Result<WorkspaceBranchSnapshot, String> {
    hub.local.svc_list_workspace_branches(&workspace_id)
}

#[tauri::command]
pub async fn switch_workspace_branch(
    hub: State<'_, HostHub>,
    workspace_id: String,
    branch: String,
    create_new: Option<bool>,
) -> Result<SwitchWorkspaceBranchResultDto, String> {
    let create = create_new.unwrap_or(false);
    hub.local
        .svc_switch_workspace_branch(&workspace_id, &branch, create)
}

#[tauri::command]
pub async fn create_worktree(
    hub: State<'_, HostHub>,
    workspace_id: String,
    spec: WorktreeCreateSpec,
) -> Result<WorktreeCreateResult, String> {
    hub.local.svc_create_worktree(&workspace_id, spec)
}

#[tauri::command]
pub async fn inspect_worktree(
    hub: State<'_, HostHub>,
    workspace_id: String,
    worktree_path: String,
) -> Result<WorktreeInspection, String> {
    hub.local
        .svc_inspect_worktree(&workspace_id, &worktree_path)
        .await
}

#[tauri::command]
pub async fn remove_worktree_safe(
    hub: State<'_, HostHub>,
    workspace_id: String,
    worktree_path: String,
    branch_action: WorktreeBranchAction,
    force_remove_dir: Option<bool>,
) -> Result<WorktreeRemoveResult, String> {
    let force_dir = force_remove_dir.unwrap_or(false);
    hub.local
        .svc_remove_worktree_safe(&workspace_id, &worktree_path, branch_action, force_dir)
        .await
}

#[tauri::command]
pub async fn batch_remove_worktrees(
    hub: State<'_, HostHub>,
    items: Vec<BatchWorktreeRemoveItem>,
) -> Result<BatchWorktreeRemoveResult, String> {
    hub.local.svc_batch_remove_worktrees(items).await
}

#[tauri::command]
pub async fn recreate_session_worktree(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    mode: WorktreeRecreateMode,
) -> Result<FlowRecord, String> {
    hub.local
        .svc_recreate_session_worktree(&workspace_id, &flow_id, mode)
        .await
}

#[tauri::command]
pub async fn retry_worktree_setup(
    hub: State<'_, HostHub>,
    workspace_id: String,
    worktree_path: String,
) -> Result<WorktreeSetupState, String> {
    hub.local
        .svc_retry_worktree_setup(&workspace_id, &worktree_path)
}

#[tauri::command]
pub async fn get_worktree_setup_log(
    hub: State<'_, HostHub>,
    worktree_path: String,
) -> Result<WorktreeSetupState, String> {
    hub.local.svc_get_worktree_setup_log(&worktree_path)
}

#[tauri::command]
pub async fn get_workspace_worktree_config(
    hub: State<'_, HostHub>,
    workspace_id: String,
) -> Result<WorkspaceWorktreeConfig, String> {
    hub.local.svc_get_workspace_worktree_config(&workspace_id)
}

#[tauri::command]
pub async fn save_workspace_worktree_config(
    hub: State<'_, HostHub>,
    workspace_id: String,
    config: WorkspaceWorktreeConfig,
) -> Result<WorkspaceWorktreeConfig, String> {
    hub.local
        .svc_save_workspace_worktree_config(&workspace_id, config)
}

#[tauri::command]
pub async fn get_worktree_global_settings(
    hub: State<'_, HostHub>,
) -> Result<WorktreeGlobalSettings, String> {
    hub.local.svc_get_worktree_global_settings()
}

#[tauri::command]
pub async fn save_worktree_global_settings(
    hub: State<'_, HostHub>,
    settings: WorktreeGlobalSettings,
) -> Result<WorktreeGlobalSettings, String> {
    hub.local.svc_save_worktree_global_settings(settings)
}

#[tauri::command]
pub async fn open_path_in_file_manager(
    hub: State<'_, HostHub>,
    path: String,
) -> Result<(), String> {
    hub.local.svc_open_path_in_file_manager(&path)
}

#[tauri::command]
pub async fn merge_worktree(
    hub: State<'_, HostHub>,
    workspace_id: String,
    worktree_path: String,
    target_branch: String,
) -> Result<WorktreeMergeOutcome, String> {
    hub
        .local
        .svc_merge_worktree(&workspace_id, &worktree_path, &target_branch)
}

#[tauri::command]
pub async fn remove_worktree(
    hub: State<'_, HostHub>,
    workspace_id: String,
    worktree_path: String,
    force: bool,
) -> Result<(), String> {
    hub
        .local
        .svc_remove_worktree(&workspace_id, &worktree_path, force)
}

#[tauri::command]
pub async fn list_notification_channels(
    hub: State<'_, HostHub>,
) -> Result<Vec<NotificationChannelRecord>, String> {
    hub.local.svc_list_notification_channels()
}

#[tauri::command]
pub async fn save_notification_channel(
    hub: State<'_, HostHub>,
    input: NotificationChannelInput,
) -> Result<NotificationChannelRecord, String> {
    hub.local.svc_save_notification_channel(input)
}

#[tauri::command]
pub async fn delete_notification_channel(
    hub: State<'_, HostHub>,
    id: String,
) -> Result<(), String> {
    hub.local.svc_delete_notification_channel(&id)
}

#[tauri::command]
pub async fn test_notification_channel(
    hub: State<'_, HostHub>,
    id: String,
) -> Result<NotificationTestResult, String> {
    hub.local.svc_test_notification_channel(&id).await
}

// ============================================================================
// v4.0 M4: 时光机节点分叉、Run-to-Playbook、.zfw 包多文件资产编辑与 Studio Copilot
// ============================================================================

#[tauri::command]
pub async fn fork_flow_from_node(
    hub: State<'_, HostHub>,
    workspace_id: String,
    request: TimeTravelForkRequest,
) -> Result<TimeTravelForkOutcome, String> {
    hub
        .local
        .svc_fork_flow_from_node(&workspace_id, &request)
        .await
}

#[tauri::command]
pub async fn export_flow_as_playbook(
    hub: State<'_, HostHub>,
    workspace_id: String,
    flow_id: String,
    request: PlaybookExportRequest,
) -> Result<PlaybookExportResult, String> {
    hub
        .local
        .svc_export_flow_as_playbook(&workspace_id, &flow_id, &request)
        .await
}

#[tauri::command]
pub async fn market_list_package_files(
    hub: State<'_, HostHub>,
    id: String,
    version: String,
) -> Result<Vec<PackageFileEntry>, String> {
    hub.local.svc_market_list_package_files(&id, &version)
}

#[tauri::command]
pub async fn market_read_package_file(
    hub: State<'_, HostHub>,
    id: String,
    version: String,
    rel_path: String,
) -> Result<PackageFileContent, String> {
    hub
        .local
        .svc_market_read_package_file(&id, &version, &rel_path)
}

#[tauri::command]
pub async fn market_save_package_file(
    hub: State<'_, HostHub>,
    id: String,
    version: String,
    rel_path: String,
    content: String,
) -> Result<CatalogEntry, String> {
    hub
        .local
        .svc_market_save_package_file(&id, &version, &rel_path, &content)
}

#[tauri::command]
pub async fn market_delete_package_file(
    hub: State<'_, HostHub>,
    id: String,
    version: String,
    rel_path: String,
) -> Result<CatalogEntry, String> {
    hub
        .local
        .svc_market_delete_package_file(&id, &version, &rel_path)
}

#[tauri::command]
pub async fn studio_copilot_generate(
    hub: State<'_, HostHub>,
    request: StudioCopilotRequest,
) -> Result<StudioCopilotResult, String> {
    hub.local.svc_studio_copilot_generate(&request).await
}

#[tauri::command]
pub async fn studio_copilot_chat(
    hub: State<'_, HostHub>,
    request: zf_workbench::copilot::StudioCopilotChatRequest,
) -> Result<zf_workbench::copilot::StudioCopilotChatResponse, String> {
    hub.local.svc_studio_copilot_chat(&request).await
}

#[tauri::command]
pub async fn studio_copilot_get_state(
    hub: State<'_, HostHub>,
    session_id: Option<String>,
) -> Result<zf_workbench::copilot::StudioCopilotSessionSnapshot, String> {
    hub
        .local
        .svc_studio_copilot_get_state(session_id.as_deref())
        .await
}

#[tauri::command]
pub async fn studio_copilot_list_sessions(
    hub: State<'_, HostHub>,
    workflow_id: Option<String>,
) -> Result<Vec<zf_workbench::copilot::StudioCopilotSessionSummary>, String> {
    hub
        .local
        .svc_studio_copilot_list_sessions(workflow_id.as_deref())
        .await
}

#[tauri::command]
pub async fn studio_copilot_rename_session(
    hub: State<'_, HostHub>,
    session_id: String,
    title: String,
) -> Result<zf_workbench::copilot::StudioCopilotSessionSummary, String> {
    hub
        .local
        .svc_studio_copilot_rename_session(&session_id, &title)
        .await
}

#[tauri::command]
pub async fn studio_copilot_bind_workflow(
    hub: State<'_, HostHub>,
    session_id: String,
    workflow_id: String,
    workflow_name: Option<String>,
    entry_key: Option<String>,
    is_draft: Option<bool>,
) -> Result<zf_workbench::copilot::StudioCopilotSessionSummary, String> {
    let draft = is_draft.unwrap_or(false);
    hub
        .local
        .svc_studio_copilot_bind_workflow(
            &session_id,
            &workflow_id,
            workflow_name.as_deref(),
            entry_key.as_deref(),
            draft,
        )
        .await
}

#[tauri::command]
pub async fn studio_copilot_delete_session(
    hub: State<'_, HostHub>,
    session_id: String,
) -> Result<(), String> {
    hub
        .local
        .svc_studio_copilot_delete_session(&session_id)
        .await
}

#[tauri::command]
pub async fn studio_copilot_interrupt(
    hub: State<'_, HostHub>,
    session_id: String,
) -> Result<(), String> {
    hub.local.svc_studio_copilot_interrupt(&session_id).await
}

#[tauri::command]
pub async fn studio_copilot_reset(
    hub: State<'_, HostHub>,
    session_id: String,
) -> Result<(), String> {
    hub.local.svc_studio_copilot_reset(&session_id).await
}

#[tauri::command]
pub async fn studio_copilot_submit_approval(
    hub: State<'_, HostHub>,
    session_id: String,
    approval_id: String,
    verdict: zf_contracts::model::ApprovalVerdict,
) -> Result<zf_store::ApprovalRecord, String> {
    hub
        .local
        .svc_studio_copilot_submit_approval(&session_id, &approval_id, verdict)
}

#[tauri::command]
pub async fn asset_market_catalog(
    hub: State<'_, HostHub>,
    query: String,
) -> Result<zf_workbench::AssetMarketCatalogDto, String> {
    hub.local.svc_asset_market_catalog(&query)
}

#[tauri::command]
pub async fn list_asset_plugins(
    hub: State<'_, HostHub>,
) -> Result<Vec<zf_workbench::AssetPluginSummaryDto>, String> {
    hub.local.svc_list_asset_plugins()
}

#[tauri::command]
pub async fn import_asset_plugin(
    hub: State<'_, HostHub>,
    source_path: String,
    overwrite: bool,
) -> Result<zf_workbench::AssetPluginSummaryDto, String> {
    hub.local.svc_import_asset_plugin(&source_path, overwrite)
}

#[tauri::command]
pub async fn export_asset_plugin(
    hub: State<'_, HostHub>,
    plugin_id: String,
    output_path: String,
) -> Result<zf_workbench::AssetPluginExportResultDto, String> {
    hub
            .local
            .svc_export_asset_plugin(&plugin_id, &output_path)
}

#[tauri::command]
pub async fn export_custom_asset_plugin(
    hub: State<'_, HostHub>,
    input: zf_workbench::ExportCustomAssetPluginInput,
) -> Result<zf_workbench::AssetPluginExportResultDto, String> {
    hub.local.svc_export_custom_asset_plugin(input)
}

/// 将前端渲染好的导出图片（PNG 二进制以十六进制字符串传入）写入用户选择的本机路径。
/// 图片内容由前端画布即时生成，不依赖远端会话，始终保存在本机。
#[tauri::command]
pub fn save_export_image(path: String, data_hex: String) -> Result<String, String> {
    let target = path.trim();
    if target.is_empty() {
        return Err("导出路径不能为空".into());
    }
    let bytes = hex::decode(data_hex.trim()).map_err(|e| format!("解析导出图片数据失败：{e}"))?;
    if bytes.is_empty() {
        return Err("导出图片数据为空".into());
    }
    let target_path = std::path::Path::new(target);
    if let Some(parent) = target_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            std::fs::create_dir_all(parent).map_err(|e| format!("创建导出目录失败：{e}"))?;
        }
    }
    std::fs::write(target_path, &bytes).map_err(|e| format!("写入导出图片失败：{e}"))?;
    Ok(target.to_string())
}

#[tauri::command]
pub async fn toggle_asset_plugin(
    hub: State<'_, HostHub>,
    plugin_id: String,
    enabled: bool,
) -> Result<zf_workbench::AssetPluginSummaryDto, String> {
    hub.local.svc_toggle_asset_plugin(&plugin_id, enabled)
}

#[tauri::command]
pub async fn uninstall_asset_plugin(
    hub: State<'_, HostHub>,
    plugin_id: String,
) -> Result<(), String> {
    hub.local.svc_uninstall_asset_plugin(&plugin_id)
}

#[tauri::command]
pub async fn upsert_shared_template(
    hub: State<'_, HostHub>,
    input: zf_workbench::SharedTemplateInput,
) -> Result<zf_workbench::AssetTemplateDto, String> {
    hub.local.svc_upsert_shared_template(input)
}

#[tauri::command]
pub async fn delete_shared_template(
    hub: State<'_, HostHub>,
    id: String,
) -> Result<(), String> {
    hub.local.svc_delete_shared_template(&id)
}

#[tauri::command]
pub async fn import_template_from_path(
    hub: State<'_, HostHub>,
    source_path: String,
) -> Result<Vec<zf_workbench::AssetTemplateDto>, String> {
    hub.local.svc_import_template_from_path(&source_path)
}

// ============================================================================
// v8.0 M2：zf daemon / Bot 可组合助手 / ActionItem / IM 通道与配对桥接命令
// ============================================================================

#[tauri::command]
pub async fn daemon_status(
    hub: State<'_, HostHub>,
) -> Result<zf_workbench::daemon::DaemonStatusDto, String> {
    if let Some(ext) = zf_workbench::daemon::probe_status(&hub.local.data_dir).await {
        return Ok(ext);
    }
    Ok(hub.local.daemon_status_dto().await)
}

#[tauri::command]
pub async fn bot_list(
    hub: State<'_, HostHub>,
    tag: Option<String>,
    enabled_only: Option<bool>,
) -> Result<Vec<zf_store::BotSummaryRecord>, String> {
    let en = enabled_only.unwrap_or(false);
    hub.local.bots.list_bots(tag.as_deref(), en)
}

#[tauri::command]
pub async fn bot_show(
    hub: State<'_, HostHub>,
    bot_id: String,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.get_bot_detail(&bot_id)
}

#[tauri::command]
pub async fn bot_create(
    hub: State<'_, HostHub>,
    input: zf_bot::CreateBotInput,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.create_bot(input)
}

#[tauri::command]
pub async fn bot_update(
    hub: State<'_, HostHub>,
    config: zf_contracts::bot::BotConfig,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.update_bot_config(config)
}

#[tauri::command]
pub async fn bot_get_toml(
    hub: State<'_, HostHub>,
    bot_id: String,
) -> Result<serde_json::Value, String> {
    let _ = hub.local.bots.get_bot_config(&bot_id)?;
    let path = hub.local.bots.bot_toml_path(&bot_id);
    let content = std::fs::read_to_string(&path)
        .map_err(|e| format!("读取 bot.toml 失败: {e}"))?;
    Ok(serde_json::json!({
        "bot_id": bot_id,
        "path": path.display().to_string(),
        "content": content,
    }))
}

#[tauri::command]
pub async fn bot_update_toml(
    hub: State<'_, HostHub>,
    bot_id: String,
    content: String,
) -> Result<zf_bot::BotDetailView, String> {
    let parsed = zf_contracts::bot::parse_bot_toml(&content)?;
    if parsed.id != bot_id {
        return Err("bot.toml 中的 id 与当前助手不一致，禁止修改主键 ID".into());
    }
    hub.local.bots.update_bot_config(parsed)
}

#[tauri::command]
pub async fn bot_patch(
    hub: State<'_, HostHub>,
    bot_id: String,
    key: String,
    value: String,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.patch_bot_config(&bot_id, &key, &value)
}

#[tauri::command]
pub async fn bot_mode_set(
    hub: State<'_, HostHub>,
    bot_id: String,
    input: zf_bot::UpdateBotModeInput,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.update_bot_mode(&bot_id, input)
}

#[tauri::command]
pub async fn bot_clone(
    hub: State<'_, HostHub>,
    src_bot_id: String,
    new_bot_id: String,
    new_name: Option<String>,
) -> Result<zf_bot::BotDetailView, String> {
    hub
        .local
        .bots
        .clone_bot(&src_bot_id, &new_bot_id, new_name.as_deref())
}

#[tauri::command]
pub async fn bot_delete(
    hub: State<'_, HostHub>,
    bot_id: String,
    purge_memory: Option<bool>,
) -> Result<(), String> {
    let purge = purge_memory.unwrap_or(false);
    hub.local.bots.delete_bot(&bot_id, purge)
}

#[tauri::command]
pub async fn bot_set_enabled(
    hub: State<'_, HostHub>,
    bot_id: String,
    enabled: bool,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.set_enabled(&bot_id, enabled)
}

#[tauri::command]
pub async fn bot_bind_workflow(
    hub: State<'_, HostHub>,
    bot_id: String,
    binding: zf_contracts::bot::BotWorkflowBindingConfig,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.bind_workflow(&bot_id, binding)
}

#[tauri::command]
pub async fn bot_unbind_workflow(
    hub: State<'_, HostHub>,
    bot_id: String,
    binding_id: String,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.unbind_workflow(&bot_id, &binding_id)
}

#[tauri::command]
pub async fn bot_bind_channel(
    hub: State<'_, HostHub>,
    bot_id: String,
    account_id: String,
    dm_policy: Option<zf_contracts::bot::DmPolicy>,
    group_policy: Option<zf_contracts::bot::GroupAccessPolicy>,
    is_primary: Option<bool>,
) -> Result<zf_bot::BotDetailView, String> {
    let dm = dm_policy.unwrap_or_default();
    let gp = group_policy.unwrap_or_default();
    let primary = is_primary.unwrap_or(false);
    hub
            .local
            .bots
            .bind_channel(&bot_id, &account_id, dm, gp, primary)
}

#[tauri::command]
pub async fn bot_unbind_channel(
    hub: State<'_, HostHub>,
    bot_id: String,
    account_id: String,
) -> Result<zf_bot::BotDetailView, String> {
    hub.local.bots.unbind_channel(&bot_id, &account_id)
}

#[tauri::command]
pub async fn bot_memory_list(
    hub: State<'_, HostHub>,
    bot_id: String,
) -> Result<Vec<String>, String> {
    hub.local.bots.list_memory_files(&bot_id)
}

#[tauri::command]
pub async fn bot_memory_read(
    hub: State<'_, HostHub>,
    bot_id: String,
    file: String,
) -> Result<String, String> {
    hub.local.bots.read_memory_file(&bot_id, &file)
}

#[tauri::command]
pub async fn bot_memory_write(
    hub: State<'_, HostHub>,
    bot_id: String,
    file: String,
    content: String,
) -> Result<(), String> {
    hub.local.bots.write_memory_file(&bot_id, &file, &content)
}

#[tauri::command]
pub async fn bot_chat(
    hub: State<'_, HostHub>,
    req: zf_bot::BotTurnRequest,
) -> Result<zf_bot::BotTurnResponse, String> {
    let backend = Arc::clone(&hub.local);
    let cb: zf_bot::BotDeltaCallback = Arc::new(move |payload| {
        backend.emit_event("zeroflow://agent-delta", payload);
    });
    zf_bot::run_bot_turn_with_delta(
        &hub.local.zpf_host,
        &hub.local.store,
        &hub.local.bots,
        req,
        Some(cb),
    )
    .await
}

#[tauri::command]
pub async fn bot_messages(
    hub: State<'_, HostHub>,
    bot_id: String,
    session_scope: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<zf_store::BotMessageRecord>, String> {
    let scope = session_scope.unwrap_or_else(|| "desktop:main".to_string());
    let cap = limit.unwrap_or(200);
    hub
            .local
            .store
            .list_bot_messages(&bot_id, &scope, cap)
            .map_err(|e| format!("读取助手对话历史失败: {e}"))
}

#[tauri::command]
pub async fn bot_session_scopes(
    hub: State<'_, HostHub>,
    bot_id: String,
) -> Result<Vec<zf_store::BotSessionScopeSummary>, String> {
    hub
            .local
            .store
            .list_bot_session_scopes(&bot_id)
            .map_err(|e| format!("读取助手会话来源失败: {e}"))
}

#[tauri::command]
pub async fn bot_run_heartbeat(
    hub: State<'_, HostHub>,
    bot_id: String,
) -> Result<zf_bot::HeartbeatRunResult, String> {
    zf_bot::run_heartbeat(
        &hub.local.zpf_host,
        &hub.local.store,
        &hub.local.bots,
        &bot_id,
    )
    .await
}

#[tauri::command]
pub async fn bot_audit_list(
    hub: State<'_, HostHub>,
    bot_id: String,
    limit: Option<usize>,
) -> Result<Vec<zf_contracts::bot::BotAuditLogRecord>, String> {
    let lim = limit.unwrap_or(50);
    hub.local.bots.list_audit_logs(&bot_id, lim)
}

#[tauri::command]
pub async fn action_list(
    hub: State<'_, HostHub>,
    filter: Option<zf_store::ActionItemFilter>,
) -> Result<Vec<zf_contracts::bot::ActionItemRecord>, String> {
    let f = filter.unwrap_or_default();
    hub.local.bots.list_action_items(&f)
}

#[tauri::command]
pub async fn action_add(
    hub: State<'_, HostHub>,
    input: zf_bot::CreateActionItemInput,
) -> Result<zf_contracts::bot::ActionItemRecord, String> {
    hub.local.bots.create_action_item(input)
}

#[tauri::command]
pub async fn action_update(
    hub: State<'_, HostHub>,
    id: String,
    status: zf_contracts::bot::ActionItemStatus,
    note: Option<String>,
) -> Result<zf_contracts::bot::ActionItemRecord, String> {
    hub
        .local
        .bots
        .update_action_item_status(&id, status, note.as_deref())
}

#[tauri::command]
pub async fn action_done(
    hub: State<'_, HostHub>,
    id: String,
    note: Option<String>,
) -> Result<zf_contracts::bot::ActionItemRecord, String> {
    hub.local.bots.update_action_item_status(
            &id,
            zf_contracts::bot::ActionItemStatus::Done,
            note.as_deref(),
        )
}

#[tauri::command]
pub async fn channel_plugin_list(
    hub: State<'_, HostHub>,
) -> Result<Vec<zf_bot::ChannelPluginInfo>, String> {
    Ok(hub.local.channels.list_channel_plugins())
}

#[tauri::command]
pub async fn channel_account_list(
    hub: State<'_, HostHub>,
) -> Result<Vec<zf_store::ChannelAccountRecord>, String> {
    hub.local.channels.list_accounts()
}

#[tauri::command]
pub async fn channel_account_upsert(
    hub: State<'_, HostHub>,
    input: zf_bot::UpsertChannelAccountInput,
) -> Result<zf_store::ChannelAccountRecord, String> {
    hub.local.channels.upsert_account(input)
}

#[tauri::command]
pub async fn channel_account_remove(
    hub: State<'_, HostHub>,
    account_id: String,
) -> Result<(), String> {
    hub.local.channels.remove_account(&account_id).await
}

#[tauri::command]
pub async fn channel_account_test(
    hub: State<'_, HostHub>,
    account_id: String,
) -> Result<zf_store::ChannelAccountRecord, String> {
    hub.local.channels.test_account(&account_id).await
}

#[tauri::command]
pub async fn channel_account_connect(
    hub: State<'_, HostHub>,
    account_id: String,
) -> Result<zf_store::ChannelAccountRecord, String> {
    hub.local.channels.connect_account(&account_id).await
}

#[tauri::command]
pub async fn channel_account_disconnect(
    hub: State<'_, HostHub>,
    account_id: String,
) -> Result<(), String> {
    hub.local.channels.disconnect_account(&account_id).await
}

#[tauri::command]
pub async fn channel_pairing_list(
    hub: State<'_, HostHub>,
    pending_only: Option<bool>,
) -> Result<Vec<zf_store::ChannelPairingRecord>, String> {
    let pend = pending_only.unwrap_or(false);
    hub.local.channels.list_pairings(pend)
}

#[tauri::command]
pub async fn channel_pairing_approve(
    hub: State<'_, HostHub>,
    code: String,
) -> Result<zf_store::ChannelPairingRecord, String> {
    hub.local.channels.resolve_pairing(&code, true)
}

#[tauri::command]
pub async fn channel_pairing_reject(
    hub: State<'_, HostHub>,
    code: String,
) -> Result<zf_store::ChannelPairingRecord, String> {
    hub.local.channels.resolve_pairing(&code, false)
}

// ============================================================================
// v8.0 M3：CollaborationRoom 多 Bot 协作群聊与飞书真实拉群桥接命令
// ============================================================================

#[tauri::command]
pub async fn room_list(
    hub: State<'_, HostHub>,
    include_archived: Option<bool>,
) -> Result<Vec<zf_contracts::bot::CollaborationRoomRecord>, String> {
    let inc = include_archived.unwrap_or(false);
    hub.local.rooms.list_rooms(inc)
}

#[tauri::command]
pub async fn room_show(
    hub: State<'_, HostHub>,
    room_id: String,
) -> Result<zf_bot::RoomDetailView, String> {
    hub.local.rooms.get_room_detail(&room_id)
}

#[tauri::command]
pub async fn room_create(
    hub: State<'_, HostHub>,
    input: zf_bot::CreateRoomInput,
) -> Result<zf_bot::RoomDetailView, String> {
    hub.local.rooms.create_room(input).await
}

#[tauri::command]
pub async fn channel_contacts_list(
    hub: State<'_, HostHub>,
    account_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<zf_store::ChannelContactRecord>, String> {
    let lim = limit.unwrap_or(50);
    hub
            .local
            .channels
            .list_contacts(account_id.as_deref(), lim)
}

#[tauri::command]
pub async fn room_invite(
    hub: State<'_, HostHub>,
    room_id: String,
    bot_ids: Vec<String>,
    member_ids: Vec<String>,
    bot_display_names: Option<std::collections::HashMap<String, String>>,
) -> Result<zf_bot::RoomDetailView, String> {
    hub
        .local
        .rooms
        .invite_members(&room_id, &bot_ids, &member_ids, bot_display_names.as_ref())
        .await
}

#[tauri::command]
pub async fn room_kick(
    hub: State<'_, HostHub>,
    room_id: String,
    bot_ids: Vec<String>,
    member_ids: Vec<String>,
) -> Result<zf_bot::RoomDetailView, String> {
    hub
        .local
        .rooms
        .kick_members(&room_id, &bot_ids, &member_ids)
        .await
}

#[tauri::command]
pub async fn room_bind_external(
    hub: State<'_, HostHub>,
    room_id: String,
    account_id: String,
    external_chat_id: String,
) -> Result<zf_bot::RoomDetailView, String> {
    hub
        .local
        .rooms
        .bind_external_chat(&room_id, &account_id, &external_chat_id)
}

#[tauri::command]
pub async fn room_send(
    hub: State<'_, HostHub>,
    room_id: String,
    text: String,
    sender_kind: Option<String>,
    sender_id: Option<String>,
    trigger_bots: Option<bool>,
    async_bots: Option<bool>,
) -> Result<zf_bot::RoomSendResult, String> {
    let sk = sender_kind.unwrap_or_else(|| "human".into());
    let sid = sender_id.unwrap_or_else(|| "owner".into());
    let trig = trigger_bots.unwrap_or(true);
    let async_flag = async_bots.unwrap_or(false);
    hub
        .local
        .rooms
        .send_message_async(&room_id, &sk, &sid, &text, 0, None, trig, async_flag)
        .await
}

#[tauri::command]
pub async fn room_delegate(
    hub: State<'_, HostHub>,
    room_id: String,
    from_bot_id: String,
    target_bot_id: String,
    brief: String,
    current_hop_depth: Option<u32>,
) -> Result<zf_bot::RoomDelegateResult, String> {
    let hop = current_hop_depth.unwrap_or(0);
    hub
        .local
        .rooms
        .delegate_bot(&room_id, &from_bot_id, &target_bot_id, &brief, hop)
        .await
}

#[tauri::command]
pub async fn room_messages(
    hub: State<'_, HostHub>,
    room_id: String,
    limit: Option<usize>,
) -> Result<Vec<zf_contracts::bot::RoomMessageRecord>, String> {
    let lim = limit.unwrap_or(50);
    hub.local.rooms.list_messages(&room_id, lim)
}

#[tauri::command]
pub async fn room_archive(
    hub: State<'_, HostHub>,
    room_id: String,
    archive_external: Option<bool>,
) -> Result<zf_contracts::bot::CollaborationRoomRecord, String> {
    let ext = archive_external.unwrap_or(false);
    hub.local.rooms.archive_room(&room_id, ext).await
}

// ============================================================================
// v8.0 M4：工作流优化闭环与 Daemon 启停控制命令
// ============================================================================

#[tauri::command]
pub async fn bot_optimize_workflow(
    hub: State<'_, HostHub>,
    bot_id: String,
    workflow_id: String,
    instruction: Option<String>,
    current_yaml_override: Option<String>,
    runtime_id_override: Option<String>,
) -> Result<zf_workbench::bot_ops::WorkflowOptimizationReportDto, String> {
    hub
        .local
        .svc_bot_optimize_workflow(
            &bot_id,
            &workflow_id,
            instruction.as_deref(),
            current_yaml_override.as_deref(),
            runtime_id_override.as_deref(),
        )
        .await
}

#[tauri::command]
pub async fn daemon_start_background(
    hub: State<'_, HostHub>,
) -> Result<zf_workbench::daemon::DaemonStatusDto, String> {
    zf_workbench::daemon::spawn_daemon_background(
            &hub.local.data_dir,
            Some(&hub.local.builtins_root),
        )
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn daemon_stop(
    hub: State<'_, HostHub>,
) -> Result<(), String> {
    if let Ok(mut client) =
        zf_workbench::daemon::DaemonClient::connect(&hub.local.data_dir).await
    {
        let _ = client
            .call("daemon_shutdown", serde_json::json!({}))
            .await
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn room_set_avatar(
    hub: State<'_, HostHub>,
    room_id: String,
    avatar: Option<String>,
) -> Result<zf_bot::RoomDetailView, String> {
    hub.local.rooms.set_avatar(&room_id, avatar)
}

#[tauri::command]
pub async fn room_update_blackboard(
    hub: State<'_, HostHub>,
    room_id: String,
    blackboard: zf_contracts::bot::RoomBlackboard,
) -> Result<zf_bot::RoomDetailView, String> {
    hub.local.rooms.update_blackboard(&room_id, blackboard)
}

#[tauri::command]
pub async fn daemon_install_service(
    hub: State<'_, HostHub>,
    dry_run: Option<bool>,
) -> Result<zf_workbench::daemon::DaemonServiceInstallDto, String> {
    let dry = dry_run.unwrap_or(false);
    zf_workbench::daemon::install_daemon_service(&hub.local.data_dir, dry)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn daemon_uninstall_service(
    hub: State<'_, HostHub>,
    dry_run: Option<bool>,
) -> Result<zf_workbench::daemon::DaemonServiceInstallDto, String> {
    let dry = dry_run.unwrap_or(false);
    zf_workbench::daemon::uninstall_daemon_service(&hub.local.data_dir, dry)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::{save_export_image, validate_external_url};

    #[test]
    fn save_export_image_writes_png_bytes_to_target_path() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("nested").join("canvas.png");
        let saved = save_export_image(
            target.to_string_lossy().to_string(),
            "89504e470d0a1a0a".to_string(),
        )
        .unwrap();
        assert_eq!(saved, target.to_string_lossy());
        let bytes = std::fs::read(&target).unwrap();
        assert_eq!(bytes, vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    }

    #[test]
    fn save_export_image_rejects_invalid_input() {
        assert!(save_export_image("   ".to_string(), "00".to_string()).is_err());
        assert!(save_export_image("/tmp/zeroflow-invalid.png".to_string(), "zz".to_string()).is_err());
        assert!(save_export_image("/tmp/zeroflow-empty.png".to_string(), "".to_string()).is_err());
    }

    #[test]
    fn external_url_validation_accepts_http_and_https() {
        assert_eq!(
            validate_external_url(" https://github.com/wkcs/ZeroFlow ").unwrap(),
            "https://github.com/wkcs/ZeroFlow"
        );
        assert_eq!(
            validate_external_url("http://localhost:1420").unwrap(),
            "http://localhost:1420"
        );
    }

    #[test]
    fn external_url_validation_rejects_unsafe_input() {
        assert!(validate_external_url("javascript:alert(1)").is_err());
        assert!(validate_external_url("file:///etc/passwd").is_err());
        assert!(validate_external_url("https://example.com/a b").is_err());
        assert!(validate_external_url("https://example.com/\n@evil").is_err());
    }

    #[test]
    fn hosts_copy_config_helpers_strip_secrets_and_vault_refs() {
        use super::{
            is_readonly_mcp, is_readonly_skill, is_secret_key, is_secret_string,
            sanitize_json_value, sanitize_markdown_secrets, sanitize_mcp_args,
            sanitize_mcp_for_copy, sanitize_mcp_url, sanitize_string_map,
        };
        use std::collections::{BTreeMap, HashSet};

        // 1. 扩展敏感键名检测
        for k in [
            "OPENAI_API_KEY",
            "auth_token",
            "client-secret",
            "password",
            "accesskey",
            "privatekey",
            "authkey",
            "DB_DSN",
            "connection_string",
            "client_cert",
            "slack_webhook",
        ] {
            assert!(is_secret_key(k), "应识别敏感键名: {k}");
        }
        assert!(!is_secret_key("endpoint"));
        assert!(!is_secret_key("retries"));

        // 2. 扩展敏感值检测（vault / 令牌前缀 / 连接串 userinfo 口令 / PEM / JWT）
        for s in [
            "vault:plugin:ns:api_key",
            "sk-1234567890abcdef",
            "ghp_abcdef1234567890",
            "glpat-abcdef123456",
            "hf_abcdef123456",
            "npm_abcdef123456",
            "pypi-abcdef123456",
            "postgres://admin:supersecret@db.internal:5432/app",
            "redis://:redispass@127.0.0.1:6379/0",
            "mysql://root:pw@localhost/test",
            "mongodb://u:p@mongo.local/db",
            "https://user:pass@api.example.com/mcp",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature123456",
            "prefix Authorization: Bearer nestedsecret123",
            "note: raw jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature123456 tail",
            "ask-about sk-1234567890abcdef",
        ] {
            assert!(is_secret_string(s), "应识别敏感字符串: {s}");
        }
        assert!(!is_secret_string("https://api.example.com/v1"));
        assert!(!is_secret_string("https://example.com/user@domain"));
        assert!(!is_secret_string("task-12345678 discussion"));

        // 3. env / headers 清洗
        let mut skipped = Vec::new();
        let mut env = BTreeMap::new();
        env.insert("API_TOKEN".into(), "plain-secret-123".into());
        env.insert("CUSTOM_REF".into(), "vault:mcp:demo:token".into());
        env.insert("DB_URL".into(), "postgres://u:p@db/app".into());
        env.insert("LOG_LEVEL".into(), "info".into());
        let clean_env = sanitize_string_map(env, "mcp:demo:env", &mut skipped);
        assert_eq!(clean_env.get("LOG_LEVEL").map(String::as_str), Some("info"));
        assert!(!clean_env.contains_key("API_TOKEN"));
        assert!(!clean_env.contains_key("CUSTOM_REF"));
        assert!(!clean_env.contains_key("DB_URL"));

        // 4. MCP args 全面清洗（--header / -H / --env / -e / -k / -p / 贴合写法 / 含凭据连接串）
        let clean_args = sanitize_mcp_args(
            vec![
                "--port".into(),
                "8080".into(),
                "--header".into(),
                "Authorization: Bearer topsecret123".into(),
                "-H".into(),
                "X-API-Key: abcdef123".into(),
                "-HProxy-Authorization: Basic xyz".into(),
                "--header=Cookie: sid=secret".into(),
                "--header".into(),
                "Content-Type: application/json".into(),
                "--headers".into(),
                "Authorization: Bearer topsecret123".into(),
                "--add-header".into(),
                "Cookie: sid=123".into(),
                "--add-header=X-Auth-Token: tok123".into(),
                "--env".into(),
                "OPENAI_API_KEY=sk-1234567890".into(),
                "--set-env".into(),
                "SERVICE_TOKEN=abc123".into(),
                "--set-env=SAFE_SET=ok".into(),
                "-e".into(),
                "SAFE_MODE=true".into(),
                "-eAPI_KEY".into(),
                "--port".into(),
                "8080".into(),
                "--env=DATABASE_DSN=redis://:pwd@127.0.0.1:6379".into(),
                "-eDB_PASS=secret".into(),
                "-e=API_KEY=plain123".into(),
                "-e=API_KEY".into(),
                "-H=auth: plain123".into(),
                "-k".into(),
                "priv-val".into(),
                "-p".into(),
                "my-pass".into(),
                "-ptoken".into(),
                "--token=glpat-12345678".into(),
                "--custom".into(),
                "hf_1234567890".into(),
                "vault:secret:arg".into(),
            ],
            "mcp:demo",
            &mut skipped,
        );
        assert_eq!(
            clean_args,
            vec![
                "--port".to_string(),
                "8080".to_string(),
                "--header".to_string(),
                "Content-Type: application/json".to_string(),
                "--set-env=SAFE_SET=ok".to_string(),
                "-e".to_string(),
                "SAFE_MODE=true".to_string(),
                "--port".to_string(),
                "8080".to_string(),
            ]
        );

        let clean_url = sanitize_mcp_url(
            Some("https://example.com/mcp?api_key=abc&mode=fast#top".into()),
            "mcp:demo",
            &mut skipped,
        );
        assert_eq!(clean_url.as_deref(), Some("https://example.com/mcp?mode=fast#top"));
        assert!(sanitize_mcp_url(
            Some("https://user:pass@example.com/mcp".into()),
            "mcp:demo",
            &mut skipped,
        )
        .is_none());

        // 5. Markdown 全面清洗（export / set 前缀、多行与单行 PEM 私钥块、match_indices 首命中短前缀绕过、连接串、JWT、新令牌前缀）
        let md = [
            "正常说明",
            "export API_KEY=my-plain-key",
            "set DATABASE_DSN=safe-placeholder",
            "API_KEY=sk-1234567890abcdef",
            "ref: vault:skill:x",
            "curl -H 'Bearer secretvalue123'",
            "bearer info Bearer secretvalue123",
            "ask-about sk-1234567890abcdef",
            "connect redis://:pass@redis.internal:6379/0",
            "-----BEGIN RSA PRIVATE KEY-----",
            "MIIEowIBAAKCAQEAtestbase64line1",
            "MIIEowIBAAKCAQEAtestbase64line2",
            "-----END RSA PRIVATE KEY-----",
            "PEM后保留行",
            "-----BEGIN PRIVATE KEY-----INLINEKEY-----END PRIVATE KEY-----",
            "raw jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature123456 here",
            "glpat-abcdef1234",
            "hf_abcdef1234",
            "npm_abcdef1234",
            "pypi-abcdef1234",
            "保留行",
        ]
        .join("\n")
            + "\n";
        let clean_md = sanitize_markdown_secrets(&md, "skills:demo", &mut skipped);
        assert_eq!(clean_md, "正常说明\nPEM后保留行\n保留行\n");

        // 6. JSON 递归清洗
        let explicit: HashSet<String> = ["custom_cred".to_string()].into_iter().collect();
        let clean_json = sanitize_json_value(
            serde_json::json!({
                "endpoint": "https://api.example.com",
                "custom_cred": "hidden-value",
                "dsn": "postgres://u:p@h/db",
                "nested": {
                    "api_key": "should-drop",
                    "vault_ref": "vault:plugin:p:k",
                    "safe": 42
                },
                "list": ["ok", "npm_secret123456", "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.signature123456"]
            }),
            "plugin_config:demo",
            &explicit,
            &mut skipped,
        )
        .unwrap();
        assert_eq!(
            clean_json,
            serde_json::json!({
                "endpoint": "https://api.example.com",
                "nested": { "safe": 42 },
                "list": ["ok"]
            })
        );

        // 7. sanitize_mcp_for_copy 与只读来源识别
        let mcp_rec = zf_store::SharedMcpRecord {
            id: "demo-mcp".into(),
            name: "Demo".into(),
            description: "d".into(),
            transport: "stdio".into(),
            command: Some("node".into()),
            args: vec!["--header".into(), "X-API-Key: sec".into(), "--ok".into()],
            url: Some("postgres://u:p@h/db".into()),
            headers: [("Cookie".into(), "a=b".into())].into_iter().collect(),
            env: [("SAFE".into(), "1".into()), ("PASSWD".into(), "x".into())]
                .into_iter()
                .collect(),
            source: "user".into(),
            plugin_id: None,
            enabled: true,
            tags: vec![],
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert!(!is_readonly_mcp(&mcp_rec));
        let mut readonly_plugin_mcp = mcp_rec.clone();
        readonly_plugin_mcp.id = "plugin:demo".into();
        readonly_plugin_mcp.source = "plugin".into();
        readonly_plugin_mcp.plugin_id = Some("zf.demo".into());
        assert!(is_readonly_mcp(&readonly_plugin_mcp));
        let mut colon_mcp = mcp_rec.clone();
        colon_mcp.id = "ns:tool".into();
        assert!(is_readonly_mcp(&colon_mcp));
        let mut core_mcp = mcp_rec.clone();
        core_mcp.id = zf_contracts::CORE_UI_MCP_ID.into();
        assert!(is_readonly_mcp(&core_mcp));

        let sanitized_input = sanitize_mcp_for_copy(mcp_rec, &mut skipped);
        assert_eq!(sanitized_input.args, vec!["--ok".to_string()]);
        assert!(sanitized_input.url.is_none());
        assert!(sanitized_input.headers.is_empty());
        assert_eq!(sanitized_input.env.get("SAFE").map(String::as_str), Some("1"));
        assert!(!sanitized_input.env.contains_key("PASSWD"));

        let builtin_skill = zf_store::SharedSkillRecord {
            id: "zf-core".into(),
            name: "core".into(),
            description: String::new(),
            source: "builtin".into(),
            plugin_id: None,
            source_path: None,
            content_md: String::new(),
            tags: vec![],
            enabled: true,
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert!(is_readonly_skill(&builtin_skill));
        let mut plugin_skill = builtin_skill;
        plugin_skill.source = "plugin".into();
        assert!(is_readonly_skill(&plugin_skill));
        assert!(!skipped.is_empty());
    }

    #[tokio::test]
    async fn copy_host_config_rejects_same_host_and_offline_hosts_before_empty_ids() {
        use super::copy_host_config_inner;
        use crate::state::{HostHub, WorkbenchBackend};
        use std::sync::Arc;
        use zf_workbench::resolve_or_materialize_builtins_root;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = Arc::new(WorkbenchBackend::boot(data_dir, builtins).await.unwrap());
        let hub = HostHub::new(backend);

        // 同机复制必须被拒绝
        assert!(copy_host_config_inner(&hub, "local", "local", "mcp", None)
            .await
            .is_err());

        // 不支持的 kind 在入口立即报错
        assert!(copy_host_config_inner(&hub, "local", "ssh:offline", "unknown", None)
            .await
            .is_err());

        // 离线源主机即使 ids 为空也必须立即返回 HOST_OFFLINE
        let src_offline_err =
            copy_host_config_inner(&hub, "ssh:offline-src", "local", "mcp", Some(vec![]))
                .await
                .unwrap_err();
        assert!(
            src_offline_err.contains("HOST_OFFLINE"),
            "离线源主机必须返回 HOST_OFFLINE: {src_offline_err}"
        );

        // 离线目标主机即使 ids 为空也必须立即返回 HOST_OFFLINE
        let dst_offline_err =
            copy_host_config_inner(&hub, "local", "ssh:offline-dst", "mcp", Some(vec![]))
                .await
                .unwrap_err();
        assert!(
            dst_offline_err.contains("HOST_OFFLINE"),
            "离线目标主机必须返回 HOST_OFFLINE: {dst_offline_err}"
        );

        // 全量复制同样返回 HOST_OFFLINE，绝不回退 local 或返回假成功
        let full_offline_err = copy_host_config_inner(&hub, "local", "ssh:offline", "mcp", None)
            .await
            .unwrap_err();
        assert!(
            full_offline_err.contains("HOST_OFFLINE"),
            "离线目标主机全量复制必须返回 HOST_OFFLINE: {full_offline_err}"
        );

        hub.shutdown().await;
    }

    #[tokio::test]
    async fn cli_host_action_strips_prefix_and_never_swallows_saved_host_error() {
        use super::{connect_cli_host_action, normalize_cli_host_arg};
        use crate::CliHostAction;
        use zf_remote::{HostConfigInput, HostKind, HostManager};

        assert_eq!(
            normalize_cli_host_arg("ssh:Prod-Box", "ssh:").unwrap(),
            "Prod-Box"
        );
        assert_eq!(
            normalize_cli_host_arg("WSL:Ubuntu-24.04", "wsl:").unwrap(),
            "Ubuntu-24.04"
        );
        assert!(normalize_cli_host_arg("ssh:   ", "ssh:").is_err());

        let dir = tempfile::tempdir().unwrap();
        let mgr = HostManager::new(dir.path().to_path_buf());
        // 预先保存带自定义端口/用户的 SSH 主机配置
        let saved = mgr
            .save_ssh_or_wsl(HostConfigInput {
                id: None,
                kind: HostKind::Ssh,
                name: "Saved Prod".into(),
                ssh_host: Some("prod.example.internal".into()),
                ssh_user: Some("alice".into()),
                ssh_port: Some(2222),
                ssh_identity_file: None,
                ssh_proxy_jump: None,
                ssh_extra_args: Vec::new(),
                wsl_distro: None,
                wsl_user: None,
                remote_binary_path: None,
                local_server_binary: None,
                remote_data_dir: None,
                default_workspace_path: None,
                bootstrap_command: None,
                port_forwards: None,
            })
            .unwrap();
        // 传入带重复 ssh: 前缀的主机名，必须归一化并保留原配置
        let ok_id = connect_cli_host_action(
            &mgr,
            CliHostAction::ConnectSsh("SSH:prod.example.internal".into()),
        )
        .await
        .unwrap();
        assert_eq!(ok_id, saved.id);
        let reloaded = mgr.store().get(&saved.id).unwrap();
        assert_eq!(reloaded.ssh_user.as_deref(), Some("alice"));
        assert_eq!(reloaded.ssh_port, Some(2222));
        mgr.shutdown_all().await;
    }

    #[tokio::test]
    async fn federated_queries_return_local_items_and_isolate_offline_hosts() {
        use super::{run_federated_array_rpc, run_federated_worktrees};
        use crate::state::{HostHub, WorkbenchBackend};
        use std::sync::Arc;
        use std::time::Duration;
        use zf_workbench::resolve_or_materialize_builtins_root;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = Arc::new(WorkbenchBackend::boot(data_dir, builtins).await.unwrap());
        let ws_dir = dir.path().join("proj");
        std::fs::create_dir_all(&ws_dir).unwrap();
        backend
            .svc_register_workspace("LocalProj", &ws_dir.to_string_lossy())
            .unwrap();
        let hub = HostHub::new(backend);

        // 联邦查询工作区始终返回 local 标记条目
        let ws_res: super::FederatedResult<zf_store::WorkspaceRecord> = run_federated_array_rpc(
            &hub,
            "list_workspaces",
            serde_json::json!({}),
            Duration::from_secs(4),
        )
        .await;
        assert!(ws_res.items.iter().any(|t| t.host_id == "local" && t.item.name == "LocalProj"));
        assert!(ws_res.host_errors.is_empty());

        // 联邦工作树查询同样正常运行且不会因非 git 工作区崩溃
        let wt_res = run_federated_worktrees(&hub, Duration::from_secs(4)).await;
        assert!(wt_res.host_errors.is_empty());

        // 非数组 RPC 返回应被优雅归入 host_errors 而非 panic
        let bad_res: super::FederatedResult<zf_store::WorkspaceRecord> = run_federated_array_rpc(
            &hub,
            "host_info",
            serde_json::json!({}),
            Duration::from_secs(4),
        )
        .await;
        assert!(bad_res.items.is_empty());
        assert_eq!(bad_res.host_errors.len(), 1);
        assert_eq!(bad_res.host_errors[0].host_id, "local");

        hub.shutdown().await;
    }
}

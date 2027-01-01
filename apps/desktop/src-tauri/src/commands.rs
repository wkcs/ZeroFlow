//! Tauri v2 前端 IPC Commands：严格按调用窗口（`window.label()`）路由至本地工作台或对应 SSH/WSL 远端会话。

use std::sync::Arc;

use tauri::{AppHandle, Emitter, Manager, State, Window};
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
use zf_host::PluginDescriptor;
use zf_market::CatalogEntry;
use zf_store::{
    AgentProfileRecord, AgentSessionRecord, ApprovalRecord, ArtifactVersionRecord, FlowRecord,
    NodeRecord, SharedMcpRecord, SharedSkillRecord, TranscriptItemRecord, WorkspaceRecord,
};

pub use zf_workbench::service::{
    AgentProfileInput, ApplyPluginBundleInput, ArtifactPreviewDto, ChatAttachmentInput,
    ChatAttachmentPreviewDto, ConfigProvenanceItemDto, EffectiveNodeConfigDto,
    EffectiveNodeConfigInput, ExecuteOutcomeDto, ExecutePluginCommandInput,
    ExecutePluginCommandResultDto, ExportPluginBundleInput, ExportPluginBundleResultDto,
    FleetAuditBundleDto, FlowDetailDto, FlowOverviewDto, FlowStageOverviewDto, FsDirListingDto,
    FsEntryDto, FsFileContentDto, FsSearchHitDto, HostInfoDto, InstallPluginServiceResult,
    InstallPluginSpecInput, InvokePluginUiActionInput, InvokePluginUiActionResultDto,
    MarketPublishParams, McpDiscoveredToolDto, McpTestResultDto, MergedConfigPreviewDto,
    ModelDescriptorDto, NodeOverrideInput, NotificationChannelInput, PluginConfigViewDto,
    PluginUiAssetDto, PromptTemplateItemDto, RecoveryDto, RenderPluginUiInput,
    RuntimeCapabilityDto, RuntimeCommandsResultDto, RuntimeConfigInput, RuntimeInfoDto,
    RuntimeViewDto, SavePluginConfigInput, SaveSharedSkillInput, SharedMcpInput,
    SlashCommandDescriptorDto, SwitchBundleProfileInput, SwitchWorkspaceBranchResultDto,
    TimeTravelForkOutcome, WorkflowValidationDto, WorkspaceConfigInput,
};
pub use zf_workbench::terminal::{PtyOpenResultDto, PtyOutputEventDto};

use crate::remote::session::{RemoteSession, WindowEventEmitter};
use crate::remote::ssh_config::discover_ssh_config_hosts;
use crate::remote::transport::{find_local_server_binary, probe_remote};
use crate::remote::wsl::discover_wsl_distros;
use crate::remote::{
    OpenRemoteWindowDto, RemoteConnectionStatus, RemoteInventoryDto, RemoteOpenRequest,
    RemoteProbeResultDto, RemoteProfile, RemoteProfileInput, RemoteTarget, WindowContextDto,
};
use crate::state::{AppRouter, WindowBackend};

// ============================================================================
// 窗口上下文、远端主机发现与多窗口管理命令
// ============================================================================

#[tauri::command]
pub fn get_window_context(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<WindowContextDto, String> {
    let label = window.label().to_string();
    match router.resolve_backend(&label)? {
        WindowBackend::Local => {
            let host = router.local.svc_host_info();
            Ok(WindowContextDto {
                mode: "local".into(),
                window_label: label,
                target: None,
                status: RemoteConnectionStatus::local_connected(host.clone()),
                host_info: Some(host),
            })
        }
        WindowBackend::Remote(session) => {
            let status = session.status();
            let host_info = status.host_info.clone();
            Ok(WindowContextDto {
                mode: "remote".into(),
                window_label: label,
                target: Some(session.target()),
                status,
                host_info,
            })
        }
    }
}

#[tauri::command]
pub async fn host_info(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<HostInfoDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_host_info()),
        WindowBackend::Remote(sess) => sess.call_typed("host_info", serde_json::json!({})).await,
    }
}

#[tauri::command]
pub async fn fs_list_dir(
    window: Window,
    router: State<'_, AppRouter>,
    path: Option<String>,
    include_files: Option<bool>,
    show_hidden: Option<bool>,
) -> Result<FsDirListingDto, String> {
    let inc = include_files.unwrap_or(false);
    let hidden = show_hidden.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_fs_list_dir(path.as_deref(), inc, hidden),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "fs_list_dir",
                serde_json::json!({
                    "path": path,
                    "include_files": inc,
                    "show_hidden": hidden,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn fs_read_file(
    window: Window,
    router: State<'_, AppRouter>,
    path: String,
) -> Result<FsFileContentDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_fs_read_file(&path),
        WindowBackend::Remote(sess) => {
            sess.call_typed("fs_read_file", serde_json::json!({ "path": path }))
                .await
        }
    }
}

#[tauri::command]
pub async fn fs_search_files(
    window: Window,
    router: State<'_, AppRouter>,
    root_path: String,
    query: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<FsSearchHitDto>, String> {
    let q = query.unwrap_or_default();
    let lim = limit.unwrap_or(40);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_fs_search_files(&root_path, &q, lim),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "fs_search_files",
                serde_json::json!({
                    "root_path": root_path,
                    "query": q,
                    "limit": lim,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn pty_open(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
    cwd: String,
    cols: u16,
    rows: u16,
) -> Result<PtyOpenResultDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_pty_open(&session_id, &cwd, cols, rows).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "pty_open",
                serde_json::json!({
                    "session_id": session_id,
                    "cwd": cwd,
                    "cols": cols,
                    "rows": rows,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn pty_write(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
    data: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_pty_write(&session_id, &data).await,
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "pty_write",
                    serde_json::json!({ "session_id": session_id, "data": data }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn pty_resize(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_pty_resize(&session_id, cols, rows).await,
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "pty_resize",
                    serde_json::json!({
                        "session_id": session_id,
                        "cols": cols,
                        "rows": rows,
                    }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn pty_close(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_pty_close(&session_id).await,
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed("pty_close", serde_json::json!({ "session_id": session_id }))
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn remote_list_targets(
    router: State<'_, AppRouter>,
) -> Result<RemoteInventoryDto, String> {
    let saved_profiles = router.remote_store.list();
    let open_windows = router.list_open_remote_windows();
    let local_remote_bins_dir = router
        .local
        .data_dir
        .join("remote-bins")
        .display()
        .to_string();

    let (ssh_config_hosts, (wsl_supported, wsl_distros)) = tokio::task::spawn_blocking(|| {
        let ssh = discover_ssh_config_hosts();
        let wsl = discover_wsl_distros();
        (ssh, wsl)
    })
    .await
    .map_err(|e| format!("发现远端目标失败: {e}"))?;

    Ok(RemoteInventoryDto {
        saved_profiles,
        ssh_config_hosts,
        wsl_distros,
        wsl_supported,
        open_windows,
        local_remote_bins_dir,
    })
}

#[tauri::command]
pub fn remote_save_profile(
    router: State<'_, AppRouter>,
    input: RemoteProfileInput,
) -> Result<RemoteProfile, String> {
    router.remote_store.save(input).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn remote_delete_profile(router: State<'_, AppRouter>, id: String) -> Result<(), String> {
    router.remote_store.delete(&id).map_err(|e| e.to_string())
}

pub fn open_remote_window_internal(
    app: &AppHandle,
    router: &AppRouter,
    req: RemoteOpenRequest,
) -> Result<OpenRemoteWindowDto, String> {
    if !req.force_new_window {
        if let Some((existing_label, existing_sess)) =
            router.find_remote_window_by_target(&req.target.id)
        {
            if let Some(win) = app.get_webview_window(&existing_label) {
                let _ = win.unminimize();
                let _ = win.show();
                let _ = win.set_focus();
                return Ok(OpenRemoteWindowDto {
                    window_label: existing_label,
                    target: existing_sess.target(),
                    status: existing_sess.status(),
                    reused_existing: true,
                });
            }
            // 若底层窗口已不存在，清理残留映射后重新打开
            let _ = router.remove_window(&existing_label);
        }
    }

    let window_label = router.next_remote_window_label(req.target.kind);
    let title = req.target.window_title();
    let app_handle = app.clone();
    let emitter: WindowEventEmitter = Arc::new(move |label, event, payload| {
        let _ = app_handle.emit_to(label, event, payload);
    });
    let store_clone = Arc::clone(&router.remote_store);
    let on_connected = Some(Arc::new(move |target_id: &str| {
        store_clone.mark_connected(target_id);
    }) as Arc<dyn Fn(&str) + Send + Sync>);

    let session = RemoteSession::new(
        window_label.clone(),
        req.target.clone(),
        router.local.data_dir.clone(),
        emitter,
        on_connected,
    );

    // 必须先注册窗口映射，再创建 WebviewWindow，确保新窗口首帧 get_window_context 绝不会落回本地
    router.register_remote_window(window_label.clone(), Arc::clone(&session));

    if let Err(e) = crate::window_chrome::build_workbench_window(app, &window_label, &title) {
        let _ = router.remove_window(&window_label);
        return Err(format!("创建远端 ZeroFlow 窗口失败: {e}"));
    }

    Arc::clone(&session).start_connect();

    Ok(OpenRemoteWindowDto {
        window_label,
        target: req.target,
        status: session.status(),
        reused_existing: false,
    })
}

#[tauri::command]
pub async fn remote_open_window(
    app: AppHandle,
    req: RemoteOpenRequest,
) -> Result<OpenRemoteWindowDto, String> {
    // Windows WebView2 严禁在同步 IPC 回调（主 UI 线程）中创建新窗口，否则 CreateCoreWebView2Controller 重入死锁导致新窗口永久白屏（wry#583）
    tauri::async_runtime::spawn_blocking(move || {
        let router = app.state::<AppRouter>();
        open_remote_window_internal(&app, &router, req)
    })
    .await
    .map_err(|e| format!("创建远端 ZeroFlow 窗口任务失败: {e}"))?
}

#[tauri::command]
pub async fn remote_focus_window(app: AppHandle, window_label: String) -> Result<(), String> {
    let win = app
        .get_webview_window(&window_label)
        .ok_or_else(|| format!("窗口 `{window_label}` 已关闭"))?;
    let _ = win.unminimize();
    let _ = win.show();
    win.set_focus().map_err(|e| e.to_string())
}

/// 聚焦已存在的本地主窗口（优先 `"main"`），返回被聚焦的窗口标签。
pub(crate) fn focus_primary_local_window(app: &AppHandle) -> Option<String> {
    let target_label = if app.get_webview_window("main").is_some() {
        Some("main".to_string())
    } else if let Some(router) = app.try_state::<AppRouter>() {
        router.local_window_labels().into_iter().next()
    } else {
        None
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

/// 供远端窗口切回本地共用的窗口入口：严格保证全局仅允许一个本地窗口实例。
pub(crate) fn open_new_local_window_internal(app: &AppHandle) -> Result<String, String> {
    if let Some(existing) = focus_primary_local_window(app) {
        return Ok(existing);
    }
    let router = app.state::<AppRouter>();
    let label = "main".to_string();
    router.register_local_window(label.clone());
    if let Err(e) = crate::window_chrome::build_workbench_window(app, &label, "ZeroFlow") {
        let _ = router.remove_window(&label);
        return Err(format!("打开本地 ZeroFlow 窗口失败: {e}"));
    }
    Ok(label)
}

#[tauri::command]
pub async fn remote_open_local_window(app: AppHandle) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some(main_win) = app.get_webview_window("main") {
            let _ = main_win.unminimize();
            let _ = main_win.show();
            let _ = main_win.set_focus();
            return Ok("main".into());
        }
        open_new_local_window_internal(&app)
    })
    .await
    .map_err(|e| format!("打开本地 ZeroFlow 窗口任务失败: {e}"))?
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
    use std::os::windows::process::CommandExt;
    // CREATE_NO_WINDOW：避免拉起系统 URL 处理器时闪现控制台窗口
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .creation_flags(CREATE_NO_WINDOW)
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

#[tauri::command]
pub async fn remote_reconnect(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<RemoteConnectionStatus, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Err("当前为本地窗口，无需远端重连".into()),
        WindowBackend::Remote(sess) => Ok(sess.reconnect().await),
    }
}

#[tauri::command]
pub async fn remote_update_and_retry(
    window: Window,
    router: State<'_, AppRouter>,
    remote_binary_path: Option<String>,
    local_server_binary: Option<String>,
    bootstrap_command: Option<String>,
    allow_rustup_install: Option<bool>,
) -> Result<RemoteConnectionStatus, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Err("当前为本地窗口，不支持修改远端配置".into()),
        WindowBackend::Remote(sess) => Ok(sess
            .update_overrides_and_reconnect(
                remote_binary_path,
                local_server_binary,
                bootstrap_command,
                allow_rustup_install,
            )
            .await),
    }
}

#[tauri::command]
pub fn remote_get_status(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<RemoteConnectionStatus, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(RemoteConnectionStatus::local_connected(
            router.local.svc_host_info(),
        )),
        WindowBackend::Remote(sess) => Ok(sess.status()),
    }
}

#[tauri::command]
pub async fn remote_test_connection(
    router: State<'_, AppRouter>,
    target: RemoteTarget,
) -> Result<RemoteProbeResultDto, String> {
    match probe_remote(&target).await {
        Ok(p) => {
            let local_deploy =
                find_local_server_binary(&target, &router.local.data_dir, &p.os, &p.arch)
                    .map(|path| path.display().to_string());
            let has_local_src = crate::remote::installer::resolve_local_source_roots().is_some();
            let message = if let Some(ref bin) = p.zf_binary {
                format!(
                    "连接成功（{}@{} · {}/{}），已检测到远端 zf 服务：{}",
                    p.username, p.hostname, p.os, p.arch, bin
                )
            } else if let Some(ref local_bin) = local_deploy {
                format!(
                    "连接成功（{}@{} · {}/{}），打开窗口时将自动上传本地缓存二进制：{}",
                    p.username, p.hostname, p.os, p.arch, local_bin
                )
            } else if has_local_src && p.has_cargo && p.has_tar {
                format!(
                    "连接成功（{}@{} · {}/{}），打开窗口时将自动同步源码并在远端编译安装 zf（含本地缓存）",
                    p.username, p.hostname, p.os, p.arch
                )
            } else if has_local_src && target.kind == crate::remote::RemoteKind::Ssh && p.os == "linux" && cfg!(windows) {
                format!(
                    "连接成功（{}@{} · {}/{}），远端无 cargo，打开窗口时将自动尝试借用本机 WSL 编译并上传 zf",
                    p.username, p.hostname, p.os, p.arch
                )
            } else {
                format!(
                    "主机可达（{}@{} · {}/{}），打开窗口时可一键自动安装 Rust 并编译部署 zf",
                    p.username, p.hostname, p.os, p.arch
                )
            };
            Ok(RemoteProbeResultDto {
                reachable: true,
                os: Some(p.os),
                arch: Some(p.arch),
                hostname: Some(p.hostname),
                username: Some(p.username),
                home_dir: Some(p.home_dir),
                zf_binary: p.zf_binary,
                zf_version: p.zf_version,
                zf_protocol: p.zf_protocol,
                local_deploy_candidate: local_deploy,
                message,
                logs: p.raw_logs,
            })
        }
        Err(e) => Ok(RemoteProbeResultDto {
            reachable: false,
            os: None,
            arch: None,
            hostname: None,
            username: None,
            home_dir: None,
            zf_binary: None,
            zf_version: None,
            zf_protocol: None,
            local_deploy_candidate: None,
            message: e.to_string(),
            logs: Vec::new(),
        }),
    }
}

// ============================================================================
// 核心工作台命令（严格按窗口路由至本地或对应远端机器）
// ============================================================================

#[tauri::command]
pub async fn list_workspaces(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<WorkspaceRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_workspaces(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_workspaces", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn register_workspace(
    window: Window,
    router: State<'_, AppRouter>,
    name: String,
    root_path: String,
) -> Result<WorkspaceRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_register_workspace(&name, &root_path),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "register_workspace",
                serde_json::json!({ "name": name, "root_path": root_path }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn delete_workspace(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_delete_workspace(&workspace_id).await,
        WindowBackend::Remote(sess) => {
            sess.call(
                "delete_workspace",
                serde_json::json!({ "workspace_id": workspace_id }),
            )
            .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn list_flows(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
) -> Result<Vec<FlowRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_flows(&workspace_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_flows",
                serde_json::json!({ "workspace_id": workspace_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn start_flow(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    workflow_yaml: String,
    inputs: serde_json::Value,
    flow_id: Option<String>,
    worktree: Option<SessionWorktreeLaunchOption>,
) -> Result<FlowRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_start_flow(&workspace_id, &workflow_yaml, inputs, flow_id, worktree)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "start_flow",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "workflow_yaml": workflow_yaml,
                    "inputs": inputs,
                    "flow_id": flow_id,
                    "worktree": worktree,
                }),
            )
            .await
        }
    }
}

/// 创建非工作流模式「普通对话」会话（直接透传给原生 Runtime，不注入 Agent / Skill / Hook / MCP）。
#[tauri::command]
pub async fn start_plain_chat(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    runtime_id: Option<String>,
    model_id: Option<String>,
    worktree: Option<SessionWorktreeLaunchOption>,
) -> Result<FlowRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_start_plain_chat(
                    &workspace_id,
                    runtime_id.as_deref(),
                    model_id.as_deref(),
                    worktree,
                )
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "start_plain_chat",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "runtime_id": runtime_id,
                    "model_id": model_id,
                    "worktree": worktree,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_flow_detail(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowDetailDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_flow_detail(&workspace_id, &flow_id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_flow_detail",
                serde_json::json!({ "workspace_id": workspace_id, "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn update_node_agent(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    agent_id: Option<String>,
) -> Result<NodeRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_update_node_agent(&workspace_id, &flow_id, &node_key, agent_id.as_deref())
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "update_node_agent",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "node_key": node_key,
                    "agent_id": agent_id,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn dispatch_node(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
) -> Result<NodeRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_dispatch_node(&workspace_id, &flow_id, &node_key)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "dispatch_node",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "node_key": node_key,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn expand_dynamic_node(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    container_key: String,
) -> Result<NodeRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_expand_dynamic_node(&workspace_id, &flow_id, &container_key)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "expand_dynamic_node",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "container_key": container_key,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn execute_node_with_runtime(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    brief: String,
    runtime_override: Option<String>,
    model_override: Option<String>,
    reasoning_effort: Option<String>,
) -> Result<ExecuteOutcomeDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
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
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "execute_node_with_runtime",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "node_key": node_key,
                    "brief": brief,
                    "runtime_override": runtime_override,
                    "model_override": model_override,
                    "reasoning_effort": reasoning_effort,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn trigger_rework(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    target_node_key: String,
    reason: String,
) -> Result<NodeRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_trigger_rework(&workspace_id, &flow_id, &target_node_key, &reason)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "trigger_rework",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "target_node_key": target_node_key,
                    "reason": reason,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn recover_flow(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
) -> Result<RecoveryDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_recover_flow(&workspace_id, &flow_id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "recover_flow",
                serde_json::json!({ "workspace_id": workspace_id, "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn archive_flow(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_archive_flow(&workspace_id, &flow_id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "archive_flow",
                serde_json::json!({ "workspace_id": workspace_id, "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn unarchive_flow(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
) -> Result<FlowRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_unarchive_flow(&workspace_id, &flow_id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "unarchive_flow",
                serde_json::json!({ "workspace_id": workspace_id, "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn delete_flow(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_delete_flow(&workspace_id, &flow_id).await,
        WindowBackend::Remote(sess) => {
            sess.call(
                "delete_flow",
                serde_json::json!({ "workspace_id": workspace_id, "flow_id": flow_id }),
            )
            .await?;
            Ok(())
        }
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn chat_orchestrator(
    window: Window,
    router: State<'_, AppRouter>,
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
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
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
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "chat_orchestrator",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "message": message,
                    "attachments": atts,
                    "runtime_override": runtime_override,
                    "model_override": model_override,
                    "reasoning_effort": reasoning_effort,
                    "handoff_mode": handoff_mode,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn interrupt_orchestrator(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
) -> Result<Vec<String>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_interrupt_orchestrator(&workspace_id, &flow_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "interrupt_orchestrator",
                serde_json::json!({ "workspace_id": workspace_id, "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn revert_orchestrator_turn(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    transcript_item_id: i64,
) -> Result<usize, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_revert_orchestrator_turn(&workspace_id, &flow_id, transcript_item_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "revert_orchestrator_turn",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "transcript_item_id": transcript_item_id,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn clear_orchestrator_session(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
) -> Result<TranscriptItemRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_clear_orchestrator_session(&workspace_id, &flow_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "clear_orchestrator_session",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn fork_orchestrator_turn(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    transcript_item_id: i64,
) -> Result<FlowRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_fork_orchestrator_turn(&workspace_id, &flow_id, transcript_item_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "fork_orchestrator_turn",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "transcript_item_id": transcript_item_id,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn send_orchestrator_followup(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    message: String,
    attachments: Option<Vec<ChatAttachmentInput>>,
) -> Result<bool, String> {
    let atts = attachments.unwrap_or_default();
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_send_orchestrator_followup_with_attachments(
                    &workspace_id,
                    &flow_id,
                    &message,
                    &atts,
                )
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "send_orchestrator_followup",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "message": message,
                    "attachments": atts,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_chat_attachment(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    relative_path: String,
) -> Result<ChatAttachmentPreviewDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_get_chat_attachment(&workspace_id, &flow_id, &relative_path)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_chat_attachment",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "relative_path": relative_path,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_transcripts(
    window: Window,
    router: State<'_, AppRouter>,
    flow_id: String,
    channel: Option<String>,
    node_key: Option<String>,
) -> Result<Vec<TranscriptItemRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_list_transcripts(&flow_id, channel.as_deref(), node_key.as_deref())
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_transcripts",
                serde_json::json!({
                    "flow_id": flow_id,
                    "channel": channel,
                    "node_key": node_key,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_agent_sessions(
    window: Window,
    router: State<'_, AppRouter>,
    flow_id: String,
) -> Result<Vec<AgentSessionRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_agent_sessions(&flow_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_agent_sessions",
                serde_json::json!({ "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn interrupt_node(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
) -> Result<NodeRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_interrupt_node(&workspace_id, &flow_id, &node_key)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "interrupt_node",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "node_key": node_key,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn send_agent_message(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    to_session: String,
    message: String,
) -> Result<serde_json::Value, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_send_agent_message(&workspace_id, &flow_id, &to_session, &message)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call(
                "send_agent_message",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "to_session": to_session,
                    "message": message,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_artifacts(
    window: Window,
    router: State<'_, AppRouter>,
    flow_id: String,
) -> Result<Vec<ArtifactVersionRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_artifacts(&flow_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_artifacts", serde_json::json!({ "flow_id": flow_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn get_artifact_diff(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    from_version: Option<u32>,
    to_version: Option<u32>,
) -> Result<String, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_get_artifact_diff(&workspace_id, &flow_id, &artifact_key, from_version, to_version)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_artifact_diff",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "artifact_key": artifact_key,
                    "from_version": from_version,
                    "to_version": to_version,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_artifact_content(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    version: Option<u32>,
) -> Result<String, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_get_artifact_content(&workspace_id, &flow_id, &artifact_key, version)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_artifact_content",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "artifact_key": artifact_key,
                    "version": version,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_artifact_preview(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    artifact_key: String,
    version: Option<u32>,
) -> Result<ArtifactPreviewDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_get_artifact_preview(&workspace_id, &flow_id, &artifact_key, version)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_artifact_preview",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "artifact_key": artifact_key,
                    "version": version,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_approvals(
    window: Window,
    router: State<'_, AppRouter>,
    flow_id: Option<String>,
) -> Result<Vec<ApprovalRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_approvals(flow_id.as_deref()),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_approvals", serde_json::json!({ "flow_id": flow_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn submit_approval(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    approval_id: String,
    verdict: ApprovalVerdict,
) -> Result<ApprovalRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_submit_approval(&workspace_id, &approval_id, verdict)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "submit_approval",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "approval_id": approval_id,
                    "verdict": verdict,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_review_threads(
    window: Window,
    router: State<'_, AppRouter>,
    flow_id: String,
    artifact_key: Option<String>,
) -> Result<Vec<InlineCommentThread>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_list_review_threads(&flow_id, artifact_key.as_deref())
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_review_threads",
                serde_json::json!({ "flow_id": flow_id, "artifact_key": artifact_key }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn resolve_review_thread(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    thread_id: String,
) -> Result<InlineCommentThread, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_resolve_review_thread(&workspace_id, &flow_id, &thread_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "resolve_review_thread",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "thread_id": thread_id,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn reopen_review_thread(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    thread_id: String,
) -> Result<InlineCommentThread, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_reopen_review_thread(&workspace_id, &flow_id, &thread_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "reopen_review_thread",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "thread_id": thread_id,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn reply_review_thread(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    thread_id: String,
    body: String,
    author: Option<String>,
) -> Result<InlineCommentThread, String> {
    let resolved_author = author.unwrap_or_else(|| "human".into());
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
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
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "reply_review_thread",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "thread_id": thread_id,
                    "author": resolved_author,
                    "body": body,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn validate_workflow_yaml(
    window: Window,
    router: State<'_, AppRouter>,
    yaml: String,
) -> Result<WorkflowValidationDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_validate_workflow_yaml(&yaml)),
        WindowBackend::Remote(sess) => {
            sess.call_typed("validate_workflow_yaml", serde_json::json!({ "yaml": yaml }))
                .await
        }
    }
}

#[tauri::command]
pub async fn market_search(
    window: Window,
    router: State<'_, AppRouter>,
    query: String,
) -> Result<Vec<CatalogEntry>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_market_search(&query),
        WindowBackend::Remote(sess) => {
            sess.call_typed("market_search", serde_json::json!({ "query": query }))
                .await
        }
    }
}

#[tauri::command]
pub async fn market_get_yaml(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    version: Option<String>,
) -> Result<String, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_market_get_yaml(&id, version.as_deref()),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "market_get_yaml",
                serde_json::json!({ "id": id, "version": version }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn market_get_layout(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    version: Option<String>,
) -> Result<Option<String>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_market_get_layout(&id, version.as_deref()),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "market_get_layout",
                serde_json::json!({ "id": id, "version": version }),
            )
            .await
        }
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn market_publish_from_yaml(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    name: String,
    version: String,
    description: String,
    tags: Vec<String>,
    workflow_yaml: String,
    layout_json: Option<String>,
) -> Result<CatalogEntry, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_market_publish_from_yaml(MarketPublishParams {
            id: &id,
            name: &name,
            version: &version,
            description: &description,
            tags,
            workflow_yaml: &workflow_yaml,
            layout_json,
        }),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "market_publish_from_yaml",
                serde_json::json!({
                    "id": id,
                    "name": name,
                    "version": version,
                    "description": description,
                    "tags": tags,
                    "workflow_yaml": workflow_yaml,
                    "layout_json": layout_json,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn market_delete_workflow(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    version: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_market_delete_workflow(&id, &version),
        WindowBackend::Remote(sess) => {
            sess.call(
                "market_delete_workflow",
                serde_json::json!({ "id": id, "version": version }),
            )
            .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn probe_runtimes(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<RuntimeInfoDto>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_probe_runtimes().await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("probe_runtimes", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn probe_runtime_commands(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    runtime_id: String,
    force_refresh: Option<bool>,
) -> Result<RuntimeCommandsResultDto, String> {
    let force = force_refresh.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_probe_runtime_commands(&workspace_id, &runtime_id, force)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "probe_runtime_commands",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "runtime_id": runtime_id,
                    "force_refresh": force,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_plugins(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<PluginDescriptor>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_list_plugins()),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_plugins", serde_json::json!({})).await
        }
    }
}

#[tauri::command]
pub async fn load_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    name: String,
) -> Result<Vec<PluginDescriptor>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_load_plugin(&name).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("load_plugin", serde_json::json!({ "name": name }))
                .await
        }
    }
}

#[tauri::command]
pub async fn unload_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    name: String,
) -> Result<Vec<PluginDescriptor>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_unload_plugin(&name).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("unload_plugin", serde_json::json!({ "name": name }))
                .await
        }
    }
}

#[tauri::command]
pub async fn install_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    source_dir: String,
) -> Result<Vec<PluginDescriptor>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_install_plugin(&source_dir).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "install_plugin",
                serde_json::json!({ "source_dir": source_dir }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn uninstall_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    name: String,
) -> Result<Vec<PluginDescriptor>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_uninstall_plugin(&name).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("uninstall_plugin", serde_json::json!({ "name": name }))
                .await
        }
    }
}

/// 查询宿主当前生效的安全策略状态（本地或远端窗口均支持）。
#[tauri::command]
pub async fn get_security_policy_status(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<zf_host::SecurityPolicyStatus, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_get_security_policy_status()),
        WindowBackend::Remote(sess) => {
            sess.call_typed("get_security_policy_status", serde_json::json!({}))
                .await
        }
    }
}

/// 通过 ZPF v2 统一安装管线安装插件 Spec（参数名为 `req`，前端调用传 `{ req }`）。
#[tauri::command]
pub async fn install_plugin_spec(
    window: Window,
    router: State<'_, AppRouter>,
    req: InstallPluginSpecInput,
) -> Result<InstallPluginServiceResult, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_install_plugin_spec(req).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("install_plugin_spec", serde_json::json!({ "req": req }))
                .await
        }
    }
}

/// 校验插件目录中的 `plugins.lock.json` 完整性。
#[tauri::command]
pub async fn verify_plugins_lock(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_verify_plugins_lock(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("verify_plugins_lock", serde_json::json!({}))
                .await
        }
    }
}

/// 列出全部或指定插件已注册的动态扩展点快照。
#[tauri::command]
pub async fn list_plugin_extensions(
    window: Window,
    router: State<'_, AppRouter>,
    plugin_name: Option<String>,
) -> Result<Vec<zf_host::PluginExtensionSnapshot>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router
            .local
            .svc_list_plugin_extensions(plugin_name.as_deref())),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_plugin_extensions",
                serde_json::json!({ "plugin_name": plugin_name }),
            )
            .await
        }
    }
}

/// 获取指定插件的声明式设置 Schema 与脱敏配置值（不含任何 `x-secret` 明文）。
#[tauri::command]
pub async fn get_plugin_config(
    window: Window,
    router: State<'_, AppRouter>,
    plugin_name: String,
) -> Result<PluginConfigViewDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_plugin_config(&plugin_name),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_plugin_config",
                serde_json::json!({ "plugin_name": plugin_name }),
            )
            .await
        }
    }
}

/// 保存插件配置并尝试热推送给活跃插件（返回脱敏配置视图）。
#[tauri::command]
pub async fn save_plugin_config(
    window: Window,
    router: State<'_, AppRouter>,
    input: SavePluginConfigInput,
) -> Result<PluginConfigViewDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_plugin_config(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("save_plugin_config", serde_json::json!({ "input": input }))
                .await
        }
    }
}

/// 列出全部活跃插件声明的斜杠命令。
#[tauri::command]
pub async fn list_plugin_commands(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<zf_host::IndexedCommand>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_list_plugin_commands()),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_plugin_commands", serde_json::json!({}))
                .await
        }
    }
}

/// 执行已注册的插件斜杠命令。
#[tauri::command]
pub async fn execute_plugin_command(
    window: Window,
    router: State<'_, AppRouter>,
    input: ExecutePluginCommandInput,
) -> Result<ExecutePluginCommandResultDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_execute_plugin_command(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "execute_plugin_command",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

/// 列出全部活跃插件声明的自定义工作流节点。
#[tauri::command]
pub async fn list_plugin_workflow_nodes(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<zf_host::IndexedWorkflowNode>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_list_plugin_workflow_nodes()),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_plugin_workflow_nodes", serde_json::json!({}))
                .await
        }
    }
}

/// 按 `(order, plugin_name, slot_id)` 升序列出全部已索引的插件 UI 插槽（可选按 `kind` 过滤）。
#[tauri::command]
pub async fn list_plugin_ui_slots(
    window: Window,
    router: State<'_, AppRouter>,
    kind: Option<String>,
) -> Result<Vec<zf_host::IndexedUiSlot>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_list_plugin_ui_slots(kind.as_deref())),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_plugin_ui_slots",
                serde_json::json!({ "kind": kind }),
            )
            .await
        }
    }
}

/// 渲染指定插件的 L1 声明式 UI 插槽并返回校验后的 JSON 对象。
#[tauri::command]
pub async fn render_plugin_declarative_ui(
    window: Window,
    router: State<'_, AppRouter>,
    input: RenderPluginUiInput,
) -> Result<serde_json::Value, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_render_plugin_declarative_ui(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "render_plugin_declarative_ui",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

/// 调用指定插件 UI 插槽动作并返回结构化执行结果。
#[tauri::command]
pub async fn invoke_plugin_ui_action(
    window: Window,
    router: State<'_, AppRouter>,
    input: InvokePluginUiActionInput,
) -> Result<InvokePluginUiActionResultDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_invoke_plugin_ui_action(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "invoke_plugin_ui_action",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

/// 列出已保存的全部 `zf.bundle` 环境组合包记录。
#[tauri::command]
pub async fn list_plugin_bundles(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<zf_host::SavedBundleRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_plugin_bundles(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_plugin_bundles", serde_json::json!({}))
                .await
        }
    }
}

/// 将当前宿主普通插件与脱敏非敏感配置导出为 `zf.bundle` TOML 配方。
#[tauri::command]
pub async fn export_plugin_bundle(
    window: Window,
    router: State<'_, AppRouter>,
    input: ExportPluginBundleInput,
) -> Result<ExportPluginBundleResultDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_export_plugin_bundle(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "export_plugin_bundle",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

/// 按安全门禁应用 `zf.bundle` 组合包（支持权限审批与 Cargo 编译确认暂停态）。
#[tauri::command]
pub async fn apply_plugin_bundle(
    window: Window,
    router: State<'_, AppRouter>,
    input: ApplyPluginBundleInput,
) -> Result<zf_host::BundleApplyOutcome, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_apply_plugin_bundle(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("apply_plugin_bundle", serde_json::json!({ "input": input }))
                .await
        }
    }
}

/// 在已保存组合包的不同 Profile 间热切换普通插件启停与非敏感配置覆盖。
#[tauri::command]
pub async fn switch_bundle_profile(
    window: Window,
    router: State<'_, AppRouter>,
    input: SwitchBundleProfileInput,
) -> Result<zf_host::BundleSwitchOutcome, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_switch_bundle_profile(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "switch_bundle_profile",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_runtime_configs(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<RuntimeViewDto>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_runtime_configs(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_runtime_configs", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn scan_runtime(
    window: Window,
    router: State<'_, AppRouter>,
    runtime_id: String,
) -> Result<RuntimeViewDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_scan_runtime(&runtime_id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "scan_runtime",
                serde_json::json!({ "runtime_id": runtime_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn scan_local_runtimes(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<RuntimeViewDto>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_scan_local_runtimes().await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("scan_local_runtimes", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn save_runtime_config(
    window: Window,
    router: State<'_, AppRouter>,
    input: RuntimeConfigInput,
) -> Result<RuntimeViewDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_runtime_config(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("save_runtime_config", serde_json::json!({ "input": input }))
                .await
        }
    }
}

#[tauri::command]
pub async fn update_workspace_config(
    window: Window,
    router: State<'_, AppRouter>,
    input: WorkspaceConfigInput,
) -> Result<WorkspaceRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_update_workspace_config(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "update_workspace_config",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_agents(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<AgentProfileRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_agents(),
        WindowBackend::Remote(sess) => sess.call_typed("list_agents", serde_json::json!({})).await,
    }
}

#[tauri::command]
pub async fn save_agent(
    window: Window,
    router: State<'_, AppRouter>,
    input: AgentProfileInput,
) -> Result<AgentProfileRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_agent(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed("save_agent", serde_json::json!({ "input": input }))
                .await
        }
    }
}

#[tauri::command]
pub async fn delete_agent(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_delete_agent(&id),
        WindowBackend::Remote(sess) => {
            sess.call("delete_agent", serde_json::json!({ "id": id }))
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn reset_builtin_agent(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
) -> Result<AgentProfileRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_reset_builtin_agent(&id),
        WindowBackend::Remote(sess) => {
            sess.call_typed("reset_builtin_agent", serde_json::json!({ "id": id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn preview_merged_agent_config(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    agent_id: String,
) -> Result<MergedConfigPreviewDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_preview_merged_agent_config(&workspace_id, &agent_id)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "preview_merged_agent_config",
                serde_json::json!({ "workspace_id": workspace_id, "agent_id": agent_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_shared_skills(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<SharedSkillRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_shared_skills(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_shared_skills", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn import_skill_from_path(
    window: Window,
    router: State<'_, AppRouter>,
    source_path: String,
) -> Result<SharedSkillRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_import_skill_from_path(&source_path),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "import_skill_from_path",
                serde_json::json!({ "source_path": source_path }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn delete_shared_skill(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_delete_shared_skill(&id),
        WindowBackend::Remote(sess) => {
            sess.call("delete_shared_skill", serde_json::json!({ "id": id }))
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn scan_local_skills(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<SharedSkillRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_scan_local_skills(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("scan_local_skills", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn list_shared_mcps(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<SharedMcpRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_shared_mcps(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_shared_mcps", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn save_shared_mcp(
    window: Window,
    router: State<'_, AppRouter>,
    input: SharedMcpInput,
) -> Result<SharedMcpRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_shared_mcp(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed("save_shared_mcp", serde_json::json!({ "input": input }))
                .await
        }
    }
}

#[tauri::command]
pub async fn delete_shared_mcp(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_delete_shared_mcp(&id),
        WindowBackend::Remote(sess) => {
            sess.call("delete_shared_mcp", serde_json::json!({ "id": id }))
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn scan_local_mcps(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<SharedMcpRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_scan_local_mcps(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("scan_local_mcps", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn list_all_flows_overview(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<FlowOverviewDto>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_all_flows_overview().await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_all_flows_overview", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn preview_effective_node_config(
    window: Window,
    router: State<'_, AppRouter>,
    input: EffectiveNodeConfigInput,
) -> Result<EffectiveNodeConfigDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_preview_effective_node_config(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "preview_effective_node_config",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn save_shared_skill(
    window: Window,
    router: State<'_, AppRouter>,
    input: SaveSharedSkillInput,
) -> Result<SharedSkillRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_shared_skill(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed("save_shared_skill", serde_json::json!({ "input": input }))
                .await
        }
    }
}

#[tauri::command]
pub async fn test_shared_mcp(
    window: Window,
    router: State<'_, AppRouter>,
    input: SharedMcpInput,
) -> Result<McpTestResultDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_test_shared_mcp(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("test_shared_mcp", serde_json::json!({ "input": input }))
                .await
        }
    }
}

#[tauri::command]
pub async fn update_node_overrides(
    window: Window,
    router: State<'_, AppRouter>,
    input: NodeOverrideInput,
) -> Result<NodeRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_update_node_overrides(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "update_node_overrides",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn apply_graph_patch_tx(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    patch: GraphPatchTx,
) -> Result<GraphPatchOutcome, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_apply_graph_patch_tx(&workspace_id, &flow_id, patch)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "apply_graph_patch_tx",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "patch": patch,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn propose_graph_patch(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    node_key: String,
    reason: String,
    patch: GraphPatchTx,
) -> Result<ApprovalRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_propose_graph_patch(&workspace_id, &flow_id, &node_key, &reason, patch)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "propose_graph_patch",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "node_key": node_key,
                    "reason": reason,
                    "patch": patch,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn update_flow_resilience(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    autonomy_profile: AutonomyProfile,
    resilience: ResiliencePolicy,
) -> Result<FlowRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_update_flow_resilience(&workspace_id, &flow_id, autonomy_profile, resilience)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "update_flow_resilience",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "autonomy_profile": autonomy_profile,
                    "resilience": resilience,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_watchdog_health(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<WatchdogHealthItem>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_watchdog_health().await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_watchdog_health", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn get_metrics_summary(
    window: Window,
    router: State<'_, AppRouter>,
    flow_id: Option<String>,
) -> Result<FlowMetricsSummary, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_metrics_summary(flow_id.as_deref()),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_metrics_summary",
                serde_json::json!({ "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_usage_summary(
    window: Window,
    router: State<'_, AppRouter>,
    query: zf_usage::UsageSummaryQuery,
) -> Result<zf_usage::UsageSummaryPayload, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_usage_summary(query),
        WindowBackend::Remote(sess) => {
            sess.call_typed("get_usage_summary", serde_json::json!({ "query": query }))
                .await
        }
    }
}

#[tauri::command]
pub async fn get_usage_status(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<zf_usage::UsageStatusPayload, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.svc_get_usage_status()),
        WindowBackend::Remote(sess) => {
            sess.call_typed("get_usage_status", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn trigger_usage_scan(
    window: Window,
    router: State<'_, AppRouter>,
    runtime_id: Option<String>,
    full_rebuild: Option<bool>,
) -> Result<zf_usage::UsageStatusPayload, String> {
    let rebuild = full_rebuild.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_trigger_usage_scan(runtime_id, rebuild).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "trigger_usage_scan",
                serde_json::json!({
                    "runtime_id": runtime_id,
                    "full_rebuild": rebuild,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn save_usage_settings(
    window: Window,
    router: State<'_, AppRouter>,
    settings: zf_usage::UsageSettings,
) -> Result<zf_usage::UsageStatusPayload, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_usage_settings(settings),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "save_usage_settings",
                serde_json::json!({ "settings": settings }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn export_usage_data(
    window: Window,
    router: State<'_, AppRouter>,
    format: zf_usage::ExportFormat,
    query: zf_usage::UsageSummaryQuery,
) -> Result<String, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_export_usage_data(format, query),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "export_usage_data",
                serde_json::json!({
                    "format": format,
                    "query": query,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_fleet_audit(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: Option<String>,
    workflow_id: Option<String>,
    model_id: Option<String>,
    template_version: Option<String>,
    category: Option<String>,
) -> Result<FleetAuditBundleDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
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
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_fleet_audit",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "workflow_id": workflow_id,
                    "model_id": model_id,
                    "template_version": template_version,
                    "category": category,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_eval_cases(
    window: Window,
    router: State<'_, AppRouter>,
    workflow_id: Option<String>,
) -> Result<Vec<zf_contracts::model::EvalCaseRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_eval_cases(workflow_id.as_deref()),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_eval_cases",
                serde_json::json!({ "workflow_id": workflow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn run_eval_suite(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: Option<String>,
    workflow_id: Option<String>,
    candidate_overlay_id: Option<String>,
) -> Result<zf_engine::observability::EvalSuiteReport, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_run_eval_suite(
                    workspace_id.as_deref(),
                    workflow_id.as_deref(),
                    candidate_overlay_id.as_deref(),
                )
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "run_eval_suite",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "workflow_id": workflow_id,
                    "candidate_overlay_id": candidate_overlay_id,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_prompt_templates(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<PromptTemplateItemDto>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_prompt_templates(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_prompt_templates", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn save_prompt_template_override(
    window: Window,
    router: State<'_, AppRouter>,
    rel_path: String,
    content: String,
) -> Result<PromptTemplateItemDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .svc_save_prompt_template_override(&rel_path, &content),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "save_prompt_template_override",
                serde_json::json!({ "rel_path": rel_path, "content": content }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn reset_prompt_template_override(
    window: Window,
    router: State<'_, AppRouter>,
    rel_path: String,
) -> Result<PromptTemplateItemDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_reset_prompt_template_override(&rel_path),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "reset_prompt_template_override",
                serde_json::json!({ "rel_path": rel_path }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_rsi_proposals(
    window: Window,
    router: State<'_, AppRouter>,
    flow_id: Option<String>,
    status: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<zf_contracts::model::RsiProposalRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_list_rsi_proposals(flow_id.as_deref(), status.as_deref(), limit)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_rsi_proposals",
                serde_json::json!({ "flow_id": flow_id, "status": status, "limit": limit }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn transition_rsi_proposal(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: Option<String>,
    proposal_id: String,
    action: String,
    reason: Option<String>,
) -> Result<zf_contracts::model::RsiProposalRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_transition_rsi_proposal(
                    workspace_id.as_deref(),
                    &proposal_id,
                    &action,
                    reason.as_deref(),
                )
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "transition_rsi_proposal",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "proposal_id": proposal_id,
                    "action": action,
                    "reason": reason,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn export_eval_from_incident(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: Option<String>,
    incident_id: String,
) -> Result<zf_contracts::model::EvalCaseRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_export_eval_from_incident(workspace_id.as_deref(), &incident_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "export_eval_from_incident",
                serde_json::json!({ "workspace_id": workspace_id, "incident_id": incident_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn replay_flow(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: Option<String>,
    flow_id: String,
) -> Result<zf_engine::observability::FlowReplayReport, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_replay_flow(workspace_id.as_deref(), &flow_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "replay_flow",
                serde_json::json!({ "workspace_id": workspace_id, "flow_id": flow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_project_harness_config(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_project_harness_config(&workspace_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_project_harness_config",
                serde_json::json!({ "workspace_id": workspace_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn save_project_harness_config(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    checks: std::collections::BTreeMap<String, String>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_save_project_harness_config(&workspace_id, checks)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "save_project_harness_config",
                serde_json::json!({ "workspace_id": workspace_id, "checks": checks }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_workspace_worktrees(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
) -> Result<Vec<WorktreeInfo>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_workspace_worktrees(&workspace_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_workspace_worktrees",
                serde_json::json!({ "workspace_id": workspace_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_all_worktrees(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: Option<String>,
    include_external: Option<bool>,
) -> Result<Vec<WorktreeInfo>, String> {
    let include_ext = include_external.unwrap_or(true);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .svc_list_all_worktrees(workspace_id.as_deref(), include_ext),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_all_worktrees",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "include_external": include_ext,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_workspace_branches(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
) -> Result<WorkspaceBranchSnapshot, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_workspace_branches(&workspace_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "list_workspace_branches",
                serde_json::json!({ "workspace_id": workspace_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn switch_workspace_branch(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    branch: String,
    create_new: Option<bool>,
) -> Result<SwitchWorkspaceBranchResultDto, String> {
    let create = create_new.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .svc_switch_workspace_branch(&workspace_id, &branch, create),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "switch_workspace_branch",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "branch": branch,
                    "create_new": create,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn create_worktree(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    spec: WorktreeCreateSpec,
) -> Result<WorktreeCreateResult, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_create_worktree(&workspace_id, spec),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "create_worktree",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "spec": spec,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn inspect_worktree(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    worktree_path: String,
) -> Result<WorktreeInspection, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_inspect_worktree(&workspace_id, &worktree_path)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "inspect_worktree",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "worktree_path": worktree_path,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn remove_worktree_safe(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    worktree_path: String,
    branch_action: WorktreeBranchAction,
    force_remove_dir: Option<bool>,
) -> Result<WorktreeRemoveResult, String> {
    let force_dir = force_remove_dir.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_remove_worktree_safe(&workspace_id, &worktree_path, branch_action, force_dir)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "remove_worktree_safe",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "worktree_path": worktree_path,
                    "branch_action": branch_action,
                    "force_remove_dir": force_dir,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn batch_remove_worktrees(
    window: Window,
    router: State<'_, AppRouter>,
    items: Vec<BatchWorktreeRemoveItem>,
) -> Result<BatchWorktreeRemoveResult, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_batch_remove_worktrees(items).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "batch_remove_worktrees",
                serde_json::json!({ "items": items }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn recreate_session_worktree(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    mode: WorktreeRecreateMode,
) -> Result<FlowRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_recreate_session_worktree(&workspace_id, &flow_id, mode)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "recreate_session_worktree",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "mode": mode,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn retry_worktree_setup(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    worktree_path: String,
) -> Result<WorktreeSetupState, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .svc_retry_worktree_setup(&workspace_id, &worktree_path),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "retry_worktree_setup",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "worktree_path": worktree_path,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_worktree_setup_log(
    window: Window,
    router: State<'_, AppRouter>,
    worktree_path: String,
) -> Result<WorktreeSetupState, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_worktree_setup_log(&worktree_path),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_worktree_setup_log",
                serde_json::json!({ "worktree_path": worktree_path }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_workspace_worktree_config(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
) -> Result<WorkspaceWorktreeConfig, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_workspace_worktree_config(&workspace_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "get_workspace_worktree_config",
                serde_json::json!({ "workspace_id": workspace_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn save_workspace_worktree_config(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    config: WorkspaceWorktreeConfig,
) -> Result<WorkspaceWorktreeConfig, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .svc_save_workspace_worktree_config(&workspace_id, config),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "save_workspace_worktree_config",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "config": config,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn get_worktree_global_settings(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<WorktreeGlobalSettings, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_get_worktree_global_settings(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("get_worktree_global_settings", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn save_worktree_global_settings(
    window: Window,
    router: State<'_, AppRouter>,
    settings: WorktreeGlobalSettings,
) -> Result<WorktreeGlobalSettings, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_worktree_global_settings(settings),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "save_worktree_global_settings",
                serde_json::json!({ "settings": settings }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn open_path_in_file_manager(
    window: Window,
    router: State<'_, AppRouter>,
    path: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_open_path_in_file_manager(&path),
        WindowBackend::Remote(_) => Err("远端宿主不支持直接打开本地文件管理器".to_string()),
    }
}

#[tauri::command]
pub async fn merge_worktree(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    worktree_path: String,
    target_branch: String,
) -> Result<WorktreeMergeOutcome, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_merge_worktree(&workspace_id, &worktree_path, &target_branch)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "merge_worktree",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "worktree_path": worktree_path,
                    "target_branch": target_branch,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn remove_worktree(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    worktree_path: String,
    force: bool,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_remove_worktree(&workspace_id, &worktree_path, force)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "remove_worktree",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "worktree_path": worktree_path,
                    "force": force,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn list_notification_channels(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<NotificationChannelRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_notification_channels(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_notification_channels", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn save_notification_channel(
    window: Window,
    router: State<'_, AppRouter>,
    input: NotificationChannelInput,
) -> Result<NotificationChannelRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_save_notification_channel(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "save_notification_channel",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn delete_notification_channel(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_delete_notification_channel(&id),
        WindowBackend::Remote(sess) => {
            sess.call_typed("delete_notification_channel", serde_json::json!({ "id": id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn test_notification_channel(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
) -> Result<NotificationTestResult, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_test_notification_channel(&id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("test_notification_channel", serde_json::json!({ "id": id }))
                .await
        }
    }
}

// ============================================================================
// v4.0 M4: 时光机节点分叉、Run-to-Playbook、.zfw 包多文件资产编辑与 Studio Copilot
// ============================================================================

#[tauri::command]
pub async fn fork_flow_from_node(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    request: TimeTravelForkRequest,
) -> Result<TimeTravelForkOutcome, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_fork_flow_from_node(&workspace_id, &request)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "fork_flow_from_node",
                serde_json::json!({ "workspace_id": workspace_id, "request": request }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn export_flow_as_playbook(
    window: Window,
    router: State<'_, AppRouter>,
    workspace_id: String,
    flow_id: String,
    request: PlaybookExportRequest,
) -> Result<PlaybookExportResult, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_export_flow_as_playbook(&workspace_id, &flow_id, &request)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "export_flow_as_playbook",
                serde_json::json!({
                    "workspace_id": workspace_id,
                    "flow_id": flow_id,
                    "request": request,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn market_list_package_files(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    version: String,
) -> Result<Vec<PackageFileEntry>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_market_list_package_files(&id, &version),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "market_list_package_files",
                serde_json::json!({ "id": id, "version": version }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn market_read_package_file(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    version: String,
    rel_path: String,
) -> Result<PackageFileContent, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_market_read_package_file(&id, &version, &rel_path)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "market_read_package_file",
                serde_json::json!({ "id": id, "version": version, "rel_path": rel_path }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn market_save_package_file(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    version: String,
    rel_path: String,
    content: String,
) -> Result<CatalogEntry, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_market_save_package_file(&id, &version, &rel_path, &content)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "market_save_package_file",
                serde_json::json!({
                    "id": id,
                    "version": version,
                    "rel_path": rel_path,
                    "content": content,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn market_delete_package_file(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    version: String,
    rel_path: String,
) -> Result<CatalogEntry, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_market_delete_package_file(&id, &version, &rel_path)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "market_delete_package_file",
                serde_json::json!({ "id": id, "version": version, "rel_path": rel_path }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_generate(
    window: Window,
    router: State<'_, AppRouter>,
    request: StudioCopilotRequest,
) -> Result<StudioCopilotResult, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_studio_copilot_generate(&request).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "studio_copilot_generate",
                serde_json::json!({ "request": request }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_chat(
    window: Window,
    router: State<'_, AppRouter>,
    request: zf_workbench::copilot::StudioCopilotChatRequest,
) -> Result<zf_workbench::copilot::StudioCopilotChatResponse, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_studio_copilot_chat(&request).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "studio_copilot_chat",
                serde_json::json!({ "request": request }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_get_state(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: Option<String>,
) -> Result<zf_workbench::copilot::StudioCopilotSessionSnapshot, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_studio_copilot_get_state(session_id.as_deref())
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "studio_copilot_get_state",
                serde_json::json!({ "session_id": session_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_list_sessions(
    window: Window,
    router: State<'_, AppRouter>,
    workflow_id: Option<String>,
) -> Result<Vec<zf_workbench::copilot::StudioCopilotSessionSummary>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_studio_copilot_list_sessions(workflow_id.as_deref())
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "studio_copilot_list_sessions",
                serde_json::json!({ "workflow_id": workflow_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_rename_session(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
    title: String,
) -> Result<zf_workbench::copilot::StudioCopilotSessionSummary, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_studio_copilot_rename_session(&session_id, &title)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "studio_copilot_rename_session",
                serde_json::json!({ "session_id": session_id, "title": title }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_bind_workflow(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
    workflow_id: String,
    workflow_name: Option<String>,
    entry_key: Option<String>,
    is_draft: Option<bool>,
) -> Result<zf_workbench::copilot::StudioCopilotSessionSummary, String> {
    let draft = is_draft.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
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
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "studio_copilot_bind_workflow",
                serde_json::json!({
                    "session_id": session_id,
                    "workflow_id": workflow_id,
                    "workflow_name": workflow_name,
                    "entry_key": entry_key,
                    "is_draft": draft,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_delete_session(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_studio_copilot_delete_session(&session_id)
                .await
        }
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "studio_copilot_delete_session",
                    serde_json::json!({ "session_id": session_id }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_interrupt(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_studio_copilot_interrupt(&session_id).await,
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "studio_copilot_interrupt",
                    serde_json::json!({ "session_id": session_id }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_reset(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_studio_copilot_reset(&session_id).await,
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "studio_copilot_reset",
                    serde_json::json!({ "session_id": session_id }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn studio_copilot_submit_approval(
    window: Window,
    router: State<'_, AppRouter>,
    session_id: String,
    approval_id: String,
    verdict: zf_contracts::model::ApprovalVerdict,
) -> Result<zf_store::ApprovalRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .svc_studio_copilot_submit_approval(&session_id, &approval_id, verdict)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "studio_copilot_submit_approval",
                serde_json::json!({
                    "session_id": session_id,
                    "approval_id": approval_id,
                    "verdict": verdict,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn asset_market_catalog(
    window: Window,
    router: State<'_, AppRouter>,
    query: String,
) -> Result<zf_workbench::AssetMarketCatalogDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_asset_market_catalog(&query),
        WindowBackend::Remote(sess) => {
            sess.call_typed("asset_market_catalog", serde_json::json!({ "query": query }))
                .await
        }
    }
}

#[tauri::command]
pub async fn list_asset_plugins(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<zf_workbench::AssetPluginSummaryDto>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_list_asset_plugins(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("list_asset_plugins", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn import_asset_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    source_path: String,
    overwrite: bool,
) -> Result<zf_workbench::AssetPluginSummaryDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_import_asset_plugin(&source_path, overwrite),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "import_asset_plugin",
                serde_json::json!({ "source_path": source_path, "overwrite": overwrite }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn export_asset_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    plugin_id: String,
    output_path: String,
) -> Result<zf_workbench::AssetPluginExportResultDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .svc_export_asset_plugin(&plugin_id, &output_path),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "export_asset_plugin",
                serde_json::json!({ "plugin_id": plugin_id, "output_path": output_path }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn export_custom_asset_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    input: zf_workbench::ExportCustomAssetPluginInput,
) -> Result<zf_workbench::AssetPluginExportResultDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_export_custom_asset_plugin(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "export_custom_asset_plugin",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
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
    window: Window,
    router: State<'_, AppRouter>,
    plugin_id: String,
    enabled: bool,
) -> Result<zf_workbench::AssetPluginSummaryDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_toggle_asset_plugin(&plugin_id, enabled),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "toggle_asset_plugin",
                serde_json::json!({ "plugin_id": plugin_id, "enabled": enabled }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn uninstall_asset_plugin(
    window: Window,
    router: State<'_, AppRouter>,
    plugin_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_uninstall_asset_plugin(&plugin_id),
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "uninstall_asset_plugin",
                    serde_json::json!({ "plugin_id": plugin_id }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn upsert_shared_template(
    window: Window,
    router: State<'_, AppRouter>,
    input: zf_workbench::SharedTemplateInput,
) -> Result<zf_workbench::AssetTemplateDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_upsert_shared_template(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "upsert_shared_template",
                serde_json::json!({ "input": input }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn delete_shared_template(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_delete_shared_template(&id),
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed("delete_shared_template", serde_json::json!({ "id": id }))
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn import_template_from_path(
    window: Window,
    router: State<'_, AppRouter>,
    source_path: String,
) -> Result<Vec<zf_workbench::AssetTemplateDto>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.svc_import_template_from_path(&source_path),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "import_template_from_path",
                serde_json::json!({ "source_path": source_path }),
            )
            .await
        }
    }
}

// ============================================================================
// v8.0 M2：zf daemon / Bot 可组合助手 / ActionItem / IM 通道与配对桥接命令
// ============================================================================

#[tauri::command]
pub async fn daemon_status(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<zf_workbench::daemon::DaemonStatusDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            if let Some(ext) = zf_workbench::daemon::probe_status(&router.local.data_dir).await {
                return Ok(ext);
            }
            Ok(router.local.daemon_status_dto().await)
        }
        WindowBackend::Remote(sess) => sess.call_typed("daemon_status", serde_json::json!({})).await,
    }
}

#[tauri::command]
pub async fn bot_list(
    window: Window,
    router: State<'_, AppRouter>,
    tag: Option<String>,
    enabled_only: Option<bool>,
) -> Result<Vec<zf_store::BotSummaryRecord>, String> {
    let en = enabled_only.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.list_bots(tag.as_deref(), en),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_list",
                serde_json::json!({ "tag": tag, "enabled_only": en }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_show(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.get_bot_detail(&bot_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed("bot_show", serde_json::json!({ "bot_id": bot_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn bot_create(
    window: Window,
    router: State<'_, AppRouter>,
    input: zf_bot::CreateBotInput,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.create_bot(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed("bot_create", serde_json::to_value(input).map_err(|e| e.to_string())?)
                .await
        }
    }
}

#[tauri::command]
pub async fn bot_update(
    window: Window,
    router: State<'_, AppRouter>,
    config: zf_contracts::bot::BotConfig,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.update_bot_config(config),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_update",
                serde_json::json!({ "config": config }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_get_toml(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
) -> Result<serde_json::Value, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            let _ = router.local.bots.get_bot_config(&bot_id)?;
            let path = router.local.bots.bot_toml_path(&bot_id);
            let content = std::fs::read_to_string(&path)
                .map_err(|e| format!("读取 bot.toml 失败: {e}"))?;
            Ok(serde_json::json!({
                "bot_id": bot_id,
                "path": path.display().to_string(),
                "content": content,
            }))
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed("bot_get_toml", serde_json::json!({ "bot_id": bot_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn bot_update_toml(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    content: String,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            let parsed = zf_contracts::bot::parse_bot_toml(&content)?;
            if parsed.id != bot_id {
                return Err("bot.toml 中的 id 与当前助手不一致，禁止修改主键 ID".into());
            }
            router.local.bots.update_bot_config(parsed)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_update_toml",
                serde_json::json!({ "bot_id": bot_id, "content": content }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_patch(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    key: String,
    value: String,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.patch_bot_config(&bot_id, &key, &value),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_patch",
                serde_json::json!({ "bot_id": bot_id, "key": key, "value": value }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_mode_set(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    input: zf_bot::UpdateBotModeInput,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.update_bot_mode(&bot_id, input),
        WindowBackend::Remote(sess) => {
            let mut val = serde_json::to_value(input).map_err(|e| e.to_string())?;
            val["bot_id"] = serde_json::Value::String(bot_id);
            sess.call_typed("bot_mode_set", val).await
        }
    }
}

#[tauri::command]
pub async fn bot_clone(
    window: Window,
    router: State<'_, AppRouter>,
    src_bot_id: String,
    new_bot_id: String,
    new_name: Option<String>,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .bots
                .clone_bot(&src_bot_id, &new_bot_id, new_name.as_deref())
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_clone",
                serde_json::json!({
                    "src_bot_id": src_bot_id,
                    "new_bot_id": new_bot_id,
                    "new_name": new_name
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_delete(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    purge_memory: Option<bool>,
) -> Result<(), String> {
    let purge = purge_memory.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.delete_bot(&bot_id, purge),
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "bot_delete",
                    serde_json::json!({ "bot_id": bot_id, "purge_memory": purge }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn bot_set_enabled(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    enabled: bool,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.set_enabled(&bot_id, enabled),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_set_enabled",
                serde_json::json!({ "bot_id": bot_id, "enabled": enabled }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_bind_workflow(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    binding: zf_contracts::bot::BotWorkflowBindingConfig,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.bind_workflow(&bot_id, binding),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_bind_workflow",
                serde_json::json!({ "bot_id": bot_id, "binding": binding }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_unbind_workflow(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    binding_id: String,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.unbind_workflow(&bot_id, &binding_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_unbind_workflow",
                serde_json::json!({ "bot_id": bot_id, "binding_id": binding_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_bind_channel(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    account_id: String,
    dm_policy: Option<zf_contracts::bot::DmPolicy>,
    group_policy: Option<zf_contracts::bot::GroupAccessPolicy>,
    is_primary: Option<bool>,
) -> Result<zf_bot::BotDetailView, String> {
    let dm = dm_policy.unwrap_or_default();
    let gp = group_policy.unwrap_or_default();
    let primary = is_primary.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .bots
            .bind_channel(&bot_id, &account_id, dm, gp, primary),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_bind_channel",
                serde_json::json!({
                    "bot_id": bot_id,
                    "account_id": account_id,
                    "dm_policy": dm,
                    "group_policy": gp,
                    "is_primary": primary,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_unbind_channel(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    account_id: String,
) -> Result<zf_bot::BotDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.unbind_channel(&bot_id, &account_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_unbind_channel",
                serde_json::json!({ "bot_id": bot_id, "account_id": account_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_memory_list(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
) -> Result<Vec<String>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.list_memory_files(&bot_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed("bot_memory_list", serde_json::json!({ "bot_id": bot_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn bot_memory_read(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    file: String,
) -> Result<String, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.read_memory_file(&bot_id, &file),
        WindowBackend::Remote(sess) => {
            let v: serde_json::Value = sess
                .call_typed(
                    "bot_memory_read",
                    serde_json::json!({ "bot_id": bot_id, "file": file }),
                )
                .await?;
            Ok(v["content"].as_str().unwrap_or("").to_string())
        }
    }
}

#[tauri::command]
pub async fn bot_memory_write(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    file: String,
    content: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.write_memory_file(&bot_id, &file, &content),
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "bot_memory_write",
                    serde_json::json!({ "bot_id": bot_id, "file": file, "content": content }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn bot_chat(
    window: Window,
    router: State<'_, AppRouter>,
    req: zf_bot::BotTurnRequest,
) -> Result<zf_bot::BotTurnResponse, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            let backend = Arc::clone(&router.local);
            let cb: zf_bot::BotDeltaCallback = Arc::new(move |payload| {
                backend.emit_event("zeroflow://agent-delta", payload);
            });
            zf_bot::run_bot_turn_with_delta(
                &router.local.zpf_host,
                &router.local.store,
                &router.local.bots,
                req,
                Some(cb),
            )
            .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed("bot_chat", serde_json::to_value(req).map_err(|e| e.to_string())?)
                .await
        }
    }
}

#[tauri::command]
pub async fn bot_messages(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    session_scope: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<zf_store::BotMessageRecord>, String> {
    let scope = session_scope.unwrap_or_else(|| "desktop:main".to_string());
    let cap = limit.unwrap_or(200);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .store
            .list_bot_messages(&bot_id, &scope, cap)
            .map_err(|e| format!("读取助手对话历史失败: {e}")),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_messages",
                serde_json::json!({
                    "bot_id": bot_id,
                    "session_scope": scope,
                    "limit": cap,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn bot_session_scopes(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
) -> Result<Vec<zf_store::BotSessionScopeSummary>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .store
            .list_bot_session_scopes(&bot_id)
            .map_err(|e| format!("读取助手会话来源失败: {e}")),
        WindowBackend::Remote(sess) => {
            sess.call_typed("bot_session_scopes", serde_json::json!({ "bot_id": bot_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn bot_run_heartbeat(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
) -> Result<zf_bot::HeartbeatRunResult, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            zf_bot::run_heartbeat(
                &router.local.zpf_host,
                &router.local.store,
                &router.local.bots,
                &bot_id,
            )
            .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed("bot_run_heartbeat", serde_json::json!({ "bot_id": bot_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn bot_audit_list(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    limit: Option<usize>,
) -> Result<Vec<zf_contracts::bot::BotAuditLogRecord>, String> {
    let lim = limit.unwrap_or(50);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.list_audit_logs(&bot_id, lim),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_audit_list",
                serde_json::json!({ "bot_id": bot_id, "limit": lim }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn action_list(
    window: Window,
    router: State<'_, AppRouter>,
    filter: Option<zf_store::ActionItemFilter>,
) -> Result<Vec<zf_contracts::bot::ActionItemRecord>, String> {
    let f = filter.unwrap_or_default();
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.list_action_items(&f),
        WindowBackend::Remote(sess) => {
            sess.call_typed("action_list", serde_json::to_value(f).map_err(|e| e.to_string())?)
                .await
        }
    }
}

#[tauri::command]
pub async fn action_add(
    window: Window,
    router: State<'_, AppRouter>,
    input: zf_bot::CreateActionItemInput,
) -> Result<zf_contracts::bot::ActionItemRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.create_action_item(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed("action_add", serde_json::to_value(input).map_err(|e| e.to_string())?)
                .await
        }
    }
}

#[tauri::command]
pub async fn action_update(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    status: zf_contracts::bot::ActionItemStatus,
    note: Option<String>,
) -> Result<zf_contracts::bot::ActionItemRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .bots
                .update_action_item_status(&id, status, note.as_deref())
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "action_update",
                serde_json::json!({ "id": id, "status": status, "note": note }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn action_done(
    window: Window,
    router: State<'_, AppRouter>,
    id: String,
    note: Option<String>,
) -> Result<zf_contracts::bot::ActionItemRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.bots.update_action_item_status(
            &id,
            zf_contracts::bot::ActionItemStatus::Done,
            note.as_deref(),
        ),
        WindowBackend::Remote(sess) => {
            sess.call_typed("action_done", serde_json::json!({ "id": id, "note": note }))
                .await
        }
    }
}

#[tauri::command]
pub async fn channel_plugin_list(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<zf_bot::ChannelPluginInfo>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => Ok(router.local.channels.list_channel_plugins()),
        WindowBackend::Remote(sess) => {
            sess.call_typed("channel_plugin_list", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn channel_account_list(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<Vec<zf_store::ChannelAccountRecord>, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.list_accounts(),
        WindowBackend::Remote(sess) => {
            sess.call_typed("channel_account_list", serde_json::json!({}))
                .await
        }
    }
}

#[tauri::command]
pub async fn channel_account_upsert(
    window: Window,
    router: State<'_, AppRouter>,
    input: zf_bot::UpsertChannelAccountInput,
) -> Result<zf_store::ChannelAccountRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.upsert_account(input),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "channel_account_upsert",
                serde_json::to_value(input).map_err(|e| e.to_string())?,
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn channel_account_remove(
    window: Window,
    router: State<'_, AppRouter>,
    account_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.remove_account(&account_id).await,
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "channel_account_remove",
                    serde_json::json!({ "account_id": account_id }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn channel_account_test(
    window: Window,
    router: State<'_, AppRouter>,
    account_id: String,
) -> Result<zf_store::ChannelAccountRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.test_account(&account_id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "channel_account_test",
                serde_json::json!({ "account_id": account_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn channel_account_connect(
    window: Window,
    router: State<'_, AppRouter>,
    account_id: String,
) -> Result<zf_store::ChannelAccountRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.connect_account(&account_id).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "channel_account_connect",
                serde_json::json!({ "account_id": account_id }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn channel_account_disconnect(
    window: Window,
    router: State<'_, AppRouter>,
    account_id: String,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.disconnect_account(&account_id).await,
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed(
                    "channel_account_disconnect",
                    serde_json::json!({ "account_id": account_id }),
                )
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn channel_pairing_list(
    window: Window,
    router: State<'_, AppRouter>,
    pending_only: Option<bool>,
) -> Result<Vec<zf_store::ChannelPairingRecord>, String> {
    let pend = pending_only.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.list_pairings(pend),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "channel_pairing_list",
                serde_json::json!({ "pending_only": pend }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn channel_pairing_approve(
    window: Window,
    router: State<'_, AppRouter>,
    code: String,
) -> Result<zf_store::ChannelPairingRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.resolve_pairing(&code, true),
        WindowBackend::Remote(sess) => {
            sess.call_typed("channel_pairing_approve", serde_json::json!({ "code": code }))
                .await
        }
    }
}

#[tauri::command]
pub async fn channel_pairing_reject(
    window: Window,
    router: State<'_, AppRouter>,
    code: String,
) -> Result<zf_store::ChannelPairingRecord, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.channels.resolve_pairing(&code, false),
        WindowBackend::Remote(sess) => {
            sess.call_typed("channel_pairing_reject", serde_json::json!({ "code": code }))
                .await
        }
    }
}

// ============================================================================
// v8.0 M3：CollaborationRoom 多 Bot 协作群聊与飞书真实拉群桥接命令
// ============================================================================

#[tauri::command]
pub async fn room_list(
    window: Window,
    router: State<'_, AppRouter>,
    include_archived: Option<bool>,
) -> Result<Vec<zf_contracts::bot::CollaborationRoomRecord>, String> {
    let inc = include_archived.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.rooms.list_rooms(inc),
        WindowBackend::Remote(sess) => {
            sess.call_typed("room_list", serde_json::json!({ "include_archived": inc }))
                .await
        }
    }
}

#[tauri::command]
pub async fn room_show(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
) -> Result<zf_bot::RoomDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.rooms.get_room_detail(&room_id),
        WindowBackend::Remote(sess) => {
            sess.call_typed("room_show", serde_json::json!({ "room_id": room_id }))
                .await
        }
    }
}

#[tauri::command]
pub async fn room_create(
    window: Window,
    router: State<'_, AppRouter>,
    input: zf_bot::CreateRoomInput,
) -> Result<zf_bot::RoomDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.rooms.create_room(input).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed("room_create", serde_json::to_value(input).map_err(|e| e.to_string())?)
                .await
        }
    }
}

#[tauri::command]
pub async fn channel_contacts_list(
    window: Window,
    router: State<'_, AppRouter>,
    account_id: Option<String>,
    limit: Option<usize>,
) -> Result<Vec<zf_store::ChannelContactRecord>, String> {
    let lim = limit.unwrap_or(50);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router
            .local
            .channels
            .list_contacts(account_id.as_deref(), lim),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "channel_contacts_list",
                serde_json::json!({ "account_id": account_id, "limit": lim }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_invite(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    bot_ids: Vec<String>,
    member_ids: Vec<String>,
) -> Result<zf_bot::RoomDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .rooms
                .invite_members(&room_id, &bot_ids, &member_ids)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_invite",
                serde_json::json!({ "room_id": room_id, "bot_ids": bot_ids, "member_ids": member_ids }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_kick(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    bot_ids: Vec<String>,
    member_ids: Vec<String>,
) -> Result<zf_bot::RoomDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .rooms
                .kick_members(&room_id, &bot_ids, &member_ids)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_kick",
                serde_json::json!({ "room_id": room_id, "bot_ids": bot_ids, "member_ids": member_ids }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_bind_external(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    account_id: String,
    external_chat_id: String,
) -> Result<zf_bot::RoomDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .rooms
                .bind_external_chat(&room_id, &account_id, &external_chat_id)
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_bind_external",
                serde_json::json!({
                    "room_id": room_id,
                    "account_id": account_id,
                    "external_chat_id": external_chat_id
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_send(
    window: Window,
    router: State<'_, AppRouter>,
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
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .rooms
                .send_message_async(&room_id, &sk, &sid, &text, 0, None, trig, async_flag)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_send",
                serde_json::json!({
                    "room_id": room_id,
                    "sender_kind": sk,
                    "sender_id": sid,
                    "text": text,
                    "trigger_bots": trig,
                    "async_bots": async_flag,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_delegate(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    from_bot_id: String,
    target_bot_id: String,
    brief: String,
    current_hop_depth: Option<u32>,
) -> Result<zf_bot::RoomDelegateResult, String> {
    let hop = current_hop_depth.unwrap_or(0);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
                .local
                .rooms
                .delegate_bot(&room_id, &from_bot_id, &target_bot_id, &brief, hop)
                .await
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_delegate",
                serde_json::json!({
                    "room_id": room_id,
                    "from_bot_id": from_bot_id,
                    "target_bot_id": target_bot_id,
                    "brief": brief,
                    "current_hop_depth": hop,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_messages(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    limit: Option<usize>,
) -> Result<Vec<zf_contracts::bot::RoomMessageRecord>, String> {
    let lim = limit.unwrap_or(50);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.rooms.list_messages(&room_id, lim),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_messages",
                serde_json::json!({ "room_id": room_id, "limit": lim }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_archive(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    archive_external: Option<bool>,
) -> Result<zf_contracts::bot::CollaborationRoomRecord, String> {
    let ext = archive_external.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.rooms.archive_room(&room_id, ext).await,
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_archive",
                serde_json::json!({ "room_id": room_id, "archive_external": ext }),
            )
            .await
        }
    }
}

// ============================================================================
// v8.0 M4：工作流优化闭环与 Daemon 启停控制命令
// ============================================================================

#[tauri::command]
pub async fn bot_optimize_workflow(
    window: Window,
    router: State<'_, AppRouter>,
    bot_id: String,
    workflow_id: String,
    instruction: Option<String>,
    current_yaml_override: Option<String>,
    runtime_id_override: Option<String>,
) -> Result<zf_workbench::bot_ops::WorkflowOptimizationReportDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            router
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
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "bot_optimize_workflow",
                serde_json::json!({
                    "bot_id": bot_id,
                    "workflow_id": workflow_id,
                    "instruction": instruction,
                    "current_yaml_override": current_yaml_override,
                    "runtime_id_override": runtime_id_override,
                }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn daemon_start_background(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<zf_workbench::daemon::DaemonStatusDto, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => zf_workbench::daemon::spawn_daemon_background(
            &router.local.data_dir,
            Some(&router.local.builtins_root),
        )
        .await
        .map_err(|e| e.to_string()),
        WindowBackend::Remote(sess) => sess.call_typed("daemon_status", serde_json::json!({})).await,
    }
}

#[tauri::command]
pub async fn daemon_stop(
    window: Window,
    router: State<'_, AppRouter>,
) -> Result<(), String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            if let Ok(mut client) =
                zf_workbench::daemon::DaemonClient::connect(&router.local.data_dir).await
            {
                let _ = client
                    .call("daemon_shutdown", serde_json::json!({}))
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        WindowBackend::Remote(sess) => {
            let _: serde_json::Value = sess
                .call_typed("daemon_shutdown", serde_json::json!({}))
                .await?;
            Ok(())
        }
    }
}

#[tauri::command]
pub async fn room_set_avatar(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    avatar: Option<String>,
) -> Result<zf_bot::RoomDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.rooms.set_avatar(&room_id, avatar),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_set_avatar",
                serde_json::json!({ "room_id": room_id, "avatar": avatar }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn room_update_blackboard(
    window: Window,
    router: State<'_, AppRouter>,
    room_id: String,
    blackboard: zf_contracts::bot::RoomBlackboard,
) -> Result<zf_bot::RoomDetailView, String> {
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => router.local.rooms.update_blackboard(&room_id, blackboard),
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "room_update_blackboard",
                serde_json::json!({ "room_id": room_id, "blackboard": blackboard }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn daemon_install_service(
    window: Window,
    router: State<'_, AppRouter>,
    dry_run: Option<bool>,
) -> Result<zf_workbench::daemon::DaemonServiceInstallDto, String> {
    let dry = dry_run.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            zf_workbench::daemon::install_daemon_service(&router.local.data_dir, dry)
                .map_err(|e| e.to_string())
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "daemon_install_service",
                serde_json::json!({ "dry_run": dry }),
            )
            .await
        }
    }
}

#[tauri::command]
pub async fn daemon_uninstall_service(
    window: Window,
    router: State<'_, AppRouter>,
    dry_run: Option<bool>,
) -> Result<zf_workbench::daemon::DaemonServiceInstallDto, String> {
    let dry = dry_run.unwrap_or(false);
    match router.resolve_backend(window.label())? {
        WindowBackend::Local => {
            zf_workbench::daemon::uninstall_daemon_service(&router.local.data_dir, dry)
                .map_err(|e| e.to_string())
        }
        WindowBackend::Remote(sess) => {
            sess.call_typed(
                "daemon_uninstall_service",
                serde_json::json!({ "dry_run": dry }),
            )
            .await
        }
    }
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
}

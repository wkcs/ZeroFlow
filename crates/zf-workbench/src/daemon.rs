//! ZeroFlow v8.0 单例无头常驻守护进程（`zf daemon`）与多路客户端接入。
//!
//! 安全红线：
//! - 严禁监听任何 TCP/UDP 端口，仅通过用户级本地 IPC 通信：
//!   - Unix：`<data_dir>/daemon.sock`（权限 `0600`）
//!   - Windows：`\\.\pipe\zeroflow-daemon-<hash>`（SID DACL + `reject_remote_clients`）
//! - 后台自动拉起 daemon 统一经由 `zf_vault::proc::hidden_command`（Windows 无黑框）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::watch;
use zf_host::daemon_socket_endpoint;

use crate::assets::resolve_or_materialize_builtins_root;
use crate::protocol::{decode_wire_frame, encode_wire_frame, WireMessage, PROTOCOL_VERSION};
use crate::server::serve_io;
use crate::state::WorkbenchBackend;

/// 写入 `$ZF_HOME/daemon.json` 的运行态元数据。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonInfo {
    pub pid: u32,
    pub protocol: u32,
    pub version: String,
    pub data_dir: String,
    pub endpoint: String,
    pub started_at: String,
    pub os: String,
    pub arch: String,
}

/// 供 `daemon_status` RPC 与 `zf daemon status` CLI 返回的状态视图。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusDto {
    pub running: bool,
    pub pid: Option<u32>,
    pub protocol: u32,
    pub version: String,
    pub data_dir: String,
    pub endpoint: String,
    pub started_at: Option<String>,
    pub connected_clients: usize,
    pub bot_count: usize,
    pub enabled_bot_count: usize,
    pub os: String,
    pub arch: String,
}

/// 保存在 `WorkbenchBackend` 中的 daemon 运行态句柄。
pub struct DaemonRuntimeState {
    pub info: DaemonInfo,
    pub shutdown_tx: watch::Sender<bool>,
    pub connected_clients: Arc<AtomicUsize>,
}

pub fn daemon_pid_path(data_dir: &Path) -> PathBuf {
    data_dir.join("daemon.pid")
}

pub fn daemon_info_path(data_dir: &Path) -> PathBuf {
    data_dir.join("daemon.json")
}

pub fn daemon_log_path(data_dir: &Path) -> PathBuf {
    data_dir.join("logs").join("daemon.log")
}

fn cleanup_daemon_files(data_dir: &Path, endpoint: &str) {
    let _ = fs::remove_file(daemon_pid_path(data_dir));
    let _ = fs::remove_file(daemon_info_path(data_dir));
    #[cfg(not(windows))]
    {
        let _ = fs::remove_file(endpoint);
    }
    #[cfg(windows)]
    {
        let _ = endpoint;
    }
}

impl WorkbenchBackend {
    /// 统一挂载 Bot 后台服务（供 `zf daemon` 与桌面端 Local 模式复用）：
    /// - 始终注册飞书审批卡片回调 -> `svc_submit_approval` 双向闭环；
    /// - 仅当 `connect_channels == true` 时拉起已启用 IM 长连接池、Heartbeat/Cron 调度器与事件驱动触发器，
    ///   避免桌面端与独立运行的 `zf daemon` 双开抢占飞书 WS 长连接与重复执行例程。
    pub async fn start_bot_services(
        self: &Arc<Self>,
        connect_channels: bool,
        shutdown_rx: watch::Receiver<bool>,
    ) {
        struct BackendApprovalCallback {
            backend: std::sync::Weak<WorkbenchBackend>,
        }
        #[async_trait::async_trait]
        impl zf_bot::ApprovalSubmitCallback for BackendApprovalCallback {
            async fn submit_approval(
                &self,
                flow_id: &str,
                approval_id: &str,
                verdict: zf_contracts::model::ApprovalVerdict,
                _actor: &str,
            ) -> std::result::Result<(), String> {
                let Some(backend) = self.backend.upgrade() else {
                    return Err("宿主后端已关闭".into());
                };
                let flow = backend
                    .store
                    .get_flow(flow_id)
                    .map_err(|e| format!("查询流 `{flow_id}` 失败: {e}"))?;
                let _ = backend
                    .svc_submit_approval(&flow.workspace_id, approval_id, verdict)
                    .await?;
                Ok(())
            }
        }

        self.channels
            .set_approval_callback(Arc::new(BackendApprovalCallback {
                backend: Arc::downgrade(self),
            }))
            .await;

        let ev_backend = Arc::downgrade(self);
        self.channels
            .set_event_emitter(Arc::new(move |event, payload| {
                if let Some(b) = ev_backend.upgrade() {
                    b.emit_event(event, payload);
                }
            }))
            .await;

        let room_ev_backend = Arc::downgrade(self);
        self.rooms
            .set_event_emitter(Arc::new(move |event, payload| {
                if let Some(b) = room_ev_backend.upgrade() {
                    b.emit_event(event, payload);
                }
            }))
            .await;

        if !connect_channels {
            return;
        }

        let boot_channels = Arc::clone(&self.channels);
        tokio::spawn(async move {
            boot_channels.connect_enabled_accounts().await;
        });

        // 启动后台 Heartbeat 与 5 段 Cron Routine 调度器（随关停信号优雅退出）
        let scheduler = Arc::new(zf_bot::BotScheduler::new(
            self.store.clone(),
            Arc::clone(&self.bots),
            Arc::clone(&self.rooms),
            Arc::clone(&self.zpf_host),
        ));
        let sched_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            scheduler.run_loop(sched_rx).await;
        });

        // 挂载事件驱动触发器分发器，订阅 WorkbenchBackend 广播事件（随关停信号优雅退出）
        let event_dispatcher = Arc::new(zf_bot::EventTriggerDispatcher::new(
            self.store.clone(),
            Arc::clone(&self.bots),
            Arc::clone(&self.zpf_host),
        ));
        let mut ev_rx = self.subscribe_events();
        let mut ev_shutdown_rx = shutdown_rx;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = ev_shutdown_rx.changed() => {
                        if *ev_shutdown_rx.borrow() {
                            break;
                        }
                    }
                    recv = ev_rx.recv() => {
                        match recv {
                            Ok(ev) => {
                                event_dispatcher.handle_event(&ev.event, &ev.payload).await;
                            }
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        }
                    }
                }
            }
        });
    }
}

/// 在当前任务中启动单例 `zf daemon` 主循环并阻塞直至收到优雅关停信号。
pub async fn run_daemon(
    data_dir: PathBuf,
    builtins_root: Option<PathBuf>,
) -> Result<()> {
    fs::create_dir_all(&data_dir)?;
    let endpoint = daemon_socket_endpoint(&data_dir);

    // 探测是否已有活跃 daemon 实例在监听
    if probe_status(&data_dir).await.is_some() {
        return Err(anyhow!(
            "检测到 `{}` 下已有正在运行的 zf daemon（端点 `{endpoint}`）",
            data_dir.display()
        ));
    }

    // 清理异常退出遗留的死 socket / 元数据文件
    #[cfg(not(windows))]
    {
        let _ = fs::remove_file(&endpoint);
    }
    let _ = fs::remove_file(daemon_pid_path(&data_dir));
    let _ = fs::remove_file(daemon_info_path(&data_dir));

    if std::env::var_os("ZF_BIN").is_none() {
        if let Ok(exe) = std::env::current_exe() {
            std::env::set_var("ZF_BIN", exe);
        }
    }

    let resolved_builtins = match builtins_root {
        Some(p) => p,
        None => resolve_or_materialize_builtins_root(&data_dir)?,
    };

    let backend = Arc::new(WorkbenchBackend::boot(data_dir.clone(), resolved_builtins).await?);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    backend.start_bot_services(true, shutdown_rx.clone()).await;

    let connected_clients = Arc::new(AtomicUsize::new(0));

    let info = DaemonInfo {
        pid: std::process::id(),
        protocol: PROTOCOL_VERSION,
        version: env!("CARGO_PKG_VERSION").to_string(),
        data_dir: data_dir.display().to_string(),
        endpoint: endpoint.clone(),
        started_at: Utc::now().to_rfc3339(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    };

    backend
        .attach_daemon_runtime(DaemonRuntimeState {
            info: info.clone(),
            shutdown_tx: shutdown_tx.clone(),
            connected_clients: Arc::clone(&connected_clients),
        })
        .await;

    fs::write(daemon_pid_path(&data_dir), format!("{}\n", info.pid))?;
    fs::write(daemon_info_path(&data_dir), serde_json::to_string_pretty(&info)?)?;

    // 监听操作系统退出信号并转发到统一 shutdown watch
    let sig_tx = shutdown_tx.clone();
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        let _ = s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        let _ = sig_tx.send(true);
    });

    let serve_res = accept_loop(
        Arc::clone(&backend),
        &endpoint,
        shutdown_rx,
        Arc::clone(&connected_clients),
    )
    .await;

    backend.shutdown_shared().await;
    cleanup_daemon_files(&data_dir, &endpoint);
    serve_res
}

#[cfg(not(windows))]
async fn accept_loop(
    backend: Arc<WorkbenchBackend>,
    endpoint: &str,
    mut shutdown_rx: watch::Receiver<bool>,
    connected_clients: Arc<AtomicUsize>,
) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    if let Some(parent) = Path::new(endpoint).parent() {
        fs::create_dir_all(parent)?;
    }
    let listener = UnixListener::bind(endpoint)
        .with_context(|| format!("绑定 Unix Socket `{endpoint}` 失败"))?;
    // 严格限制仅当前 UID 可连接（0600）
    let _ = fs::set_permissions(endpoint, fs::Permissions::from_mode(0o600));

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            res = listener.accept() => {
                match res {
                    Ok((stream, _)) => {
                        let b = Arc::clone(&backend);
                        let cnt = Arc::clone(&connected_clients);
                        cnt.fetch_add(1, Ordering::Relaxed);
                        tokio::spawn(async move {
                            let (r, w) = tokio::io::split(stream);
                            let _ = serve_io(b, r, w).await;
                            cnt.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Err(e) => {
                        eprintln!("[zf-daemon] accept 异常: {e}");
                        break;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
async fn accept_loop(
    backend: Arc<WorkbenchBackend>,
    endpoint: &str,
    mut shutdown_rx: watch::Receiver<bool>,
    connected_clients: Arc<AtomicUsize>,
) -> Result<()> {
    let mut server = zf_host::create_secured_pipe(endpoint, true)
        .with_context(|| format!("创建 Windows Named Pipe `{endpoint}` 失败"))?;

    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            res = server.connect() => {
                if let Err(e) = res {
                    eprintln!("[zf-daemon] Named Pipe accept 异常: {e}");
                    break;
                }
                let conn = server;
                let b = Arc::clone(&backend);
                let cnt = Arc::clone(&connected_clients);
                cnt.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(async move {
                    let (r, w) = tokio::io::split(conn);
                    let _ = serve_io(b, r, w).await;
                    cnt.fetch_sub(1, Ordering::Relaxed);
                });
                server = zf_host::create_secured_pipe(endpoint, false)
                    .with_context(|| format!("续建 Windows Named Pipe `{endpoint}` 失败"))?;
            }
        }
    }
    Ok(())
}

/// 连接本地 `zf daemon` 的轻量异步 RPC 客户端。
pub struct DaemonClient {
    reader: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
    writer: Box<dyn AsyncWrite + Unpin + Send>,
    next_id: AtomicU64,
}

async fn open_raw_ipc(
    endpoint: &str,
) -> Result<(
    Box<dyn AsyncRead + Unpin + Send>,
    Box<dyn AsyncWrite + Unpin + Send>,
)> {
    #[cfg(windows)]
    {
        use tokio::net::windows::named_pipe::ClientOptions;
        let client = loop {
            match ClientOptions::new().open(endpoint) {
                Ok(c) => break c,
                Err(e) if e.raw_os_error() == Some(231) => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(e) => return Err(anyhow!("连接 Named Pipe `{endpoint}` 失败: {e}")),
            }
        };
        let (r, w) = tokio::io::split(client);
        Ok((Box::new(r), Box::new(w)))
    }
    #[cfg(not(windows))]
    {
        let stream = tokio::net::UnixStream::connect(endpoint)
            .await
            .with_context(|| format!("连接 Unix Socket `{endpoint}` 失败"))?;
        let (r, w) = tokio::io::split(stream);
        Ok((Box::new(r), Box::new(w)))
    }
}

impl DaemonClient {
    /// 连接指定 `data_dir` 对应的 `zf daemon` 并完成 `Ready` 握手。
    pub async fn connect(data_dir: &Path) -> Result<Self> {
        let endpoint = daemon_socket_endpoint(data_dir);
        let (r, w) = open_raw_ipc(&endpoint).await?;
        let mut reader = BufReader::new(r);
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .map_err(|_| anyhow!("等待 zf daemon Ready 握手超时"))??;
        if n == 0 {
            return Err(anyhow!("zf daemon 连接立即断开"));
        }
        match decode_wire_frame(&line) {
            Some(Ok(WireMessage::Ready { .. })) => Ok(Self {
                reader,
                writer: w,
                next_id: AtomicU64::new(1),
            }),
            Some(Ok(other)) => Err(anyhow!("期望 Ready 帧，收到: {other:?}")),
            Some(Err(e)) => Err(anyhow!("解析 Ready 帧失败: {e}")),
            None => Err(anyhow!("收到非法握手输出: {}", line.trim())),
        }
    }

    /// 发送单次 RPC 请求并等待对应 ID 的响应（自动跳过中间穿插的广播事件帧）。
    pub async fn call(&mut self, method: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let frame = encode_wire_frame(&WireMessage::Request {
            id,
            method: method.to_string(),
            params,
        })?;
        self.writer.write_all(&frame).await?;
        self.writer.flush().await?;

        let mut line = String::new();
        loop {
            line.clear();
            let n = self.reader.read_line(&mut line).await?;
            if n == 0 {
                return Err(anyhow!("zf daemon 连接已断开（等待 `{method}` 响应期间）"));
            }
            let Some(parsed) = decode_wire_frame(&line) else {
                continue;
            };
            match parsed? {
                WireMessage::Response {
                    id: resp_id,
                    ok,
                    result,
                    error,
                } if resp_id == id => {
                    if ok {
                        return Ok(result.unwrap_or(serde_json::Value::Null));
                    } else {
                        return Err(anyhow!(
                            "{}",
                            error.unwrap_or_else(|| "daemon 返回未知错误".into())
                        ));
                    }
                }
                WireMessage::Event { .. } | WireMessage::Pong { .. } => continue,
                _ => continue,
            }
        }
    }
}

/// 探测指定 `data_dir` 的 `zf daemon` 是否在线并返回实时状态快照。
pub async fn probe_status(data_dir: &Path) -> Option<DaemonStatusDto> {
    let mut client = DaemonClient::connect(data_dir).await.ok()?;
    let val = client
        .call("daemon_status", serde_json::json!({}))
        .await
        .ok()?;
    serde_json::from_value(val).ok()
}

/// 按优先级解析适合运行无头 `zf daemon` 的可执行文件路径：
/// 1. `ZF_BIN` 环境变量（非空且文件存在）；
/// 2. 当前可执行文件同目录下的 `zf` / `zf.exe`；
/// 3. 当前可执行文件本身就是 `zf` / `zf.exe`；
/// 4. 系统 `PATH` 中的 `zf` / `zf.exe`；
/// 5. 最终兜底 `current_exe()`（桌面端二进制已内置 `daemon` 无头分流，绝不开 GUI 窗口）。
pub fn resolve_daemon_binary() -> Result<PathBuf> {
    let bin_name = if cfg!(windows) { "zf.exe" } else { "zf" };
    if let Ok(explicit) = std::env::var("ZF_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Ok(p);
            }
        }
    }

    let current = std::env::current_exe().ok();
    if let Some(ref exe) = current {
        if let Some(parent) = exe.parent() {
            let sibling = parent.join(bin_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
        if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
            if name.eq_ignore_ascii_case("zf") || name.eq_ignore_ascii_case("zf.exe") {
                return Ok(exe.clone());
            }
        }
    }

    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    current.ok_or_else(|| anyhow!("无法定位 `zf` 可执行文件路径"))
}

/// 后台静默拉起 `zf daemon` 并等待 IPC 就绪（最长 10 秒）。
/// Windows 上强制通过 `zf_vault::proc::hidden_command` 启动，杜绝黑色控制台弹窗。
pub async fn spawn_daemon_background(
    data_dir: &Path,
    builtins_root: Option<&Path>,
) -> Result<DaemonStatusDto> {
    if let Some(status) = probe_status(data_dir).await {
        return Ok(status);
    }

    let zf_bin = resolve_daemon_binary()?;

    let log_path = daemon_log_path(data_dir);
    if let Some(parent) = log_path.parent() {
        fs::create_dir_all(parent)?;
    }
    let log_file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .with_context(|| format!("打开 daemon 日志文件 `{}` 失败", log_path.display()))?;
    let log_err = log_file.try_clone()?;

    let mut cmd = zf_vault::proc::hidden_command(&zf_bin.to_string_lossy());
    cmd.args([
        "daemon",
        "start",
        "--foreground",
        "--data-dir",
        &data_dir.display().to_string(),
    ]);
    if let Some(br) = builtins_root {
        cmd.args(["--builtins-root", &br.display().to_string()]);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));

    cmd.spawn()
        .with_context(|| format!("后台拉起 zf daemon 失败（bin={}）", zf_bin.display()))?;

    // 最长等待 10 秒直到本地 IPC 握手就绪
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(st) = probe_status(data_dir).await {
            return Ok(st);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(anyhow!(
                "后台启动 zf daemon 超时（10s），请检查日志 `{}`",
                log_path.display()
            ));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

/// 将当前进程 stdio 双向透传到本地 `zf daemon`（若未启动则自动后台拉起，供 `zf serve --attach` 使用）。
pub async fn attach_stdio_to_daemon(
    data_dir: PathBuf,
    builtins_root: Option<PathBuf>,
) -> Result<()> {
    if probe_status(&data_dir).await.is_none() {
        let _ = spawn_daemon_background(&data_dir, builtins_root.as_deref()).await?;
    }
    let endpoint = daemon_socket_endpoint(&data_dir);
    let (mut ipc_read, mut ipc_write) = open_raw_ipc(&endpoint).await?;
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();

    let c2s = tokio::io::copy(&mut stdin, &mut ipc_write);
    let s2c = tokio::io::copy(&mut ipc_read, &mut stdout);
    tokio::select! {
        r = c2s => { r?; }
        r = s2c => { r?; }
    }
    Ok(())
}

/// 跨平台系统开机自启服务安装/卸载结果 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonServiceInstallDto {
    pub platform: String,
    pub service_name: String,
    pub config_path: String,
    pub installed: bool,
    pub dry_run: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rendered_config: Option<String>,
}

/// 生成 macOS `launchd` LaunchAgent plist 模板。
pub fn render_launchd_plist(zf_bin: &Path, data_dir: &Path) -> String {
    let log_path = daemon_log_path(data_dir);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>io.zeroflow.daemon</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin}</string>
    <string>daemon</string>
    <string>start</string>
    <string>--foreground</string>
    <string>--data-dir</string>
    <string>{data}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        bin = zf_bin.display(),
        data = data_dir.display(),
        log = log_path.display()
    )
}

/// 生成 Linux `systemd --user` service unit 模板。
pub fn render_systemd_user_unit(zf_bin: &Path, data_dir: &Path) -> String {
    format!(
        r#"[Unit]
Description=ZeroFlow Headless Daemon (zf daemon)
After=network.target

[Service]
Type=simple
ExecStart="{bin}" daemon start --foreground --data-dir "{data}"
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
"#,
        bin = zf_bin.display(),
        data = data_dir.display()
    )
}

/// 生成 Windows 计划任务 XML 模板（登录触发、隐藏无窗口运行）。
pub fn render_windows_task_xml(zf_bin: &Path, data_dir: &Path) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers>
    <LogonTrigger><Enabled>true</Enabled></LogonTrigger>
  </Triggers>
  <Settings>
    <Hidden>true</Hidden>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <RestartOnFailure><Interval>PT1M</Interval><Count>3</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author">
    <Exec>
      <Command>{bin}</Command>
      <Arguments>daemon start --foreground --data-dir "{data}"</Arguments>
    </Exec>
  </Actions>
</Task>
"#,
        bin = zf_bin.display(),
        data = data_dir.display()
    )
}

fn user_home_fallback() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 安装用户级开机自启系统服务（支持 `dry_run = true` 仅预览配置内容与目标路径）。
pub fn install_daemon_service(data_dir: &Path, dry_run: bool) -> Result<DaemonServiceInstallDto> {
    let zf_bin = resolve_daemon_binary()?;
    #[cfg(not(target_os = "windows"))]
    let home = user_home_fallback();

    #[cfg(target_os = "macos")]
    let (platform, service_name, config_path, content) = (
        "macos",
        "io.zeroflow.daemon",
        home.join("Library/LaunchAgents/io.zeroflow.daemon.plist"),
        render_launchd_plist(&zf_bin, data_dir),
    );
    #[cfg(target_os = "linux")]
    let (platform, service_name, config_path, content) = (
        "linux",
        "zeroflow-daemon.service",
        home.join(".config/systemd/user/zeroflow-daemon.service"),
        render_systemd_user_unit(&zf_bin, data_dir),
    );
    #[cfg(target_os = "windows")]
    let (platform, service_name, config_path, content) = (
        "windows",
        "ZeroFlowDaemon",
        data_dir.join("zeroflow-daemon-task.xml"),
        render_windows_task_xml(&zf_bin, data_dir),
    );

    if dry_run {
        return Ok(DaemonServiceInstallDto {
            platform: platform.into(),
            service_name: service_name.into(),
            config_path: config_path.display().to_string(),
            installed: false,
            dry_run: true,
            message: "dry-run 预览完成，未写入系统服务".into(),
            rendered_config: Some(content),
        });
    }

    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::create_dir_all(data_dir.join("logs"))?;
    fs::write(&config_path, &content)?;

    #[cfg(target_os = "macos")]
    {
        let _ = zf_vault::proc::hidden_command("launchctl")
            .args(["unload", &config_path.display().to_string()])
            .status();
        let st = zf_vault::proc::hidden_command("launchctl")
            .args(["load", "-w", &config_path.display().to_string()])
            .status()?;
        if !st.success() {
            return Err(anyhow!("launchctl load 注册失败"));
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = zf_vault::proc::hidden_command("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
        let st = zf_vault::proc::hidden_command("systemctl")
            .args(["--user", "enable", "--now", service_name])
            .status()?;
        if !st.success() {
            return Err(anyhow!("systemctl --user enable --now 失败"));
        }
    }
    #[cfg(target_os = "windows")]
    {
        let st = zf_vault::proc::hidden_command("schtasks")
            .args([
                "/Create",
                "/TN",
                service_name,
                "/XML",
                &config_path.display().to_string(),
                "/F",
            ])
            .status()?;
        if !st.success() {
            return Err(anyhow!("schtasks 注册开机自启任务失败"));
        }
    }

    Ok(DaemonServiceInstallDto {
        platform: platform.into(),
        service_name: service_name.into(),
        config_path: config_path.display().to_string(),
        installed: true,
        dry_run: false,
        message: format!("已成功注册系统服务 `{service_name}`"),
        rendered_config: None,
    })
}

/// 卸载用户级开机自启系统服务（支持 `dry_run = true`）。
#[allow(unused_variables)]
pub fn uninstall_daemon_service(data_dir: &Path, dry_run: bool) -> Result<DaemonServiceInstallDto> {
    let home = user_home_fallback();
    #[cfg(target_os = "macos")]
    let (platform, service_name, config_path) = (
        "macos",
        "io.zeroflow.daemon",
        home.join("Library/LaunchAgents/io.zeroflow.daemon.plist"),
    );
    #[cfg(target_os = "linux")]
    let (platform, service_name, config_path) = (
        "linux",
        "zeroflow-daemon.service",
        home.join(".config/systemd/user/zeroflow-daemon.service"),
    );
    #[cfg(target_os = "windows")]
    let (platform, service_name, config_path) = (
        "windows",
        "ZeroFlowDaemon",
        data_dir.join("zeroflow-daemon-task.xml"),
    );

    if dry_run {
        return Ok(DaemonServiceInstallDto {
            platform: platform.into(),
            service_name: service_name.into(),
            config_path: config_path.display().to_string(),
            installed: false,
            dry_run: true,
            message: "dry-run 预览完成，未卸载系统服务".into(),
            rendered_config: None,
        });
    }

    #[cfg(target_os = "macos")]
    {
        if config_path.is_file() {
            let _ = zf_vault::proc::hidden_command("launchctl")
                .args(["unload", &config_path.display().to_string()])
                .status();
            let _ = fs::remove_file(&config_path);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = zf_vault::proc::hidden_command("systemctl")
            .args(["--user", "disable", "--now", service_name])
            .status();
        let _ = fs::remove_file(&config_path);
        let _ = zf_vault::proc::hidden_command("systemctl")
            .args(["--user", "daemon-reload"])
            .status();
    }
    #[cfg(target_os = "windows")]
    {
        let _ = zf_vault::proc::hidden_command("schtasks")
            .args(["/Delete", "/TN", service_name, "/F"])
            .status();
        let _ = fs::remove_file(&config_path);
    }

    Ok(DaemonServiceInstallDto {
        platform: platform.into(),
        service_name: service_name.into(),
        config_path: config_path.display().to_string(),
        installed: false,
        dry_run: false,
        message: format!("已卸载系统服务 `{service_name}`"),
        rendered_config: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_templates_render_correctly_for_all_platforms() {
        let bin = Path::new("/usr/local/bin/zf");
        let data = Path::new("/tmp/zf_home");

        let plist = render_launchd_plist(bin, data);
        assert!(plist.contains("io.zeroflow.daemon"));
        assert!(plist.contains("/usr/local/bin/zf"));
        assert!(plist.contains("/tmp/zf_home"));

        let unit = render_systemd_user_unit(bin, data);
        assert!(unit.contains("ExecStart="));
        assert!(unit.contains("Restart=on-failure"));

        let xml = render_windows_task_xml(bin, data);
        assert!(xml.contains("<Hidden>true</Hidden>"));
        assert!(xml.contains("LogonTrigger"));

        let dry = install_daemon_service(data, true).unwrap();
        assert!(dry.dry_run);
        assert!(!dry.installed);
        assert!(dry.rendered_config.is_some());
    }

    #[tokio::test]
    async fn daemon_multiplexed_clients_bot_action_and_graceful_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("daemon_home");

        let d_dir = data_dir.clone();
        let srv_task = tokio::spawn(async move {
            run_daemon(d_dir, None).await.unwrap();
        });

        // 等待 daemon 启动就绪
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            if probe_status(&data_dir).await.is_some() {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                panic!("daemon 未在 30s 内就绪");
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }

        // 同时建立两个并发客户端
        let mut c1 = DaemonClient::connect(&data_dir).await.unwrap();
        let mut c2 = DaemonClient::connect(&data_dir).await.unwrap();

        let status_val = c2
            .call("daemon_status", serde_json::json!({}))
            .await
            .unwrap();
        let status: DaemonStatusDto = serde_json::from_value(status_val).unwrap();
        assert!(status.running);
        assert!(status.connected_clients >= 2);

        // 客户端 1 创建 Bot 与 ActionItem
        let created_bot = c1
            .call(
                "bot_create",
                serde_json::json!({
                    "id": "ops-bot",
                    "name": "值守助手",
                    "description": "多客户端同步测试"
                }),
            )
            .await
            .unwrap();
        assert_eq!(created_bot["config"]["id"], "ops-bot");

        let created_act = c1
            .call(
                "action_add",
                serde_json::json!({
                    "title": "验证双客户端共享状态",
                    "priority": "p1"
                }),
            )
            .await
            .unwrap();
        let act_id = created_act["id"].as_str().unwrap().to_string();

        // 客户端 2 立即看到同一 Bot、写入并读取 SOUL.md、更新 ActionItem 为 done
        let list_val = c2.call("bot_list", serde_json::json!({})).await.unwrap();
        assert_eq!(list_val.as_array().unwrap().len(), 1);

        c2.call(
            "bot_memory_write",
            serde_json::json!({
                "bot_id": "ops-bot",
                "file": "SOUL.md",
                "content": "冷静客观。"
            }),
        )
        .await
        .unwrap();
        let mem = c1
            .call(
                "bot_memory_read",
                serde_json::json!({
                    "bot_id": "ops-bot",
                    "file": "SOUL.md"
                }),
            )
            .await
            .unwrap();
        assert_eq!(mem["content"], "冷静客观。");

        let done_act = c2
            .call(
                "action_done",
                serde_json::json!({
                    "id": act_id,
                    "note": "验收通过"
                }),
            )
            .await
            .unwrap();
        assert_eq!(done_act["status"], "done");

        // 客户端 2 请求优雅关停
        c2.call("daemon_shutdown", serde_json::json!({}))
            .await
            .unwrap();
        drop(c1);
        drop(c2);

        tokio::time::timeout(Duration::from_secs(10), srv_task)
            .await
            .expect("daemon 应在 10s 内优雅退出")
            .unwrap();

        assert!(!daemon_pid_path(&data_dir).exists());
        assert!(!daemon_info_path(&data_dir).exists());
    }

    #[test]
    fn resolve_daemon_binary_returns_existing_path() {
        let dir = tempfile::tempdir().unwrap();
        let fake_zf = dir
            .path()
            .join(if cfg!(windows) { "zf.exe" } else { "zf" });
        fs::write(&fake_zf, b"stub").unwrap();
        let prev = std::env::var_os("ZF_BIN");
        std::env::set_var("ZF_BIN", &fake_zf);
        let resolved = resolve_daemon_binary().unwrap();
        match prev {
            Some(v) => std::env::set_var("ZF_BIN", v),
            None => std::env::remove_var("ZF_BIN"),
        }
        assert_eq!(resolved, fake_zf);
    }
}

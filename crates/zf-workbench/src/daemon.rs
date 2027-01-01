//! ZeroFlow v8.0 单例无头常驻守护进程（`zf daemon`）与多路客户端接入。
//!
//! 安全红线：
//! - 严禁监听任何 TCP/UDP 端口，仅通过用户级本地 IPC 通信：
//!   - Unix：`<data_dir>/daemon.sock`（权限 `0600`）
//!   - Windows：`\\.\pipe\zeroflow-daemon-<hash>`（SID DACL + `reject_remote_clients`）
//! - 后台自动拉起 daemon 统一经由 `zf_vault::proc::hidden_command`（Windows 无黑框）。

use std::fs;
use std::io::{Read, Seek, SeekFrom};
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
    #[serde(default)]
    pub uptime_secs: u64,
    #[serde(default)]
    pub active_flows: usize,
    #[serde(default)]
    pub active_ptys: usize,
    #[serde(default)]
    pub binary_path: Option<String>,
    #[serde(default)]
    pub has_prev_backup: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_listener: Option<crate::remote_listener::RemoteAccessStatusDto>,
}

/// 供 `daemon_logs` RPC 返回的日志尾部快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonLogsDto {
    pub log_path: String,
    pub lines: Vec<String>,
    pub truncated: bool,
}

/// `daemon_logs` 单次允许返回的最大行数。
const MAX_DAEMON_LOG_TAIL_LINES: usize = 2000;
/// 读取超大 daemon 日志时仅截取末尾 4MB，避免内存峰值失控。
const MAX_DAEMON_LOG_READ_BYTES: u64 = 4 * 1024 * 1024;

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

/// 判断给定二进制同目录下是否存在回滚备份 `zf.prev`（Windows 同时兼容 `zf.exe.prev`）。
pub fn prev_backup_exists_for(bin: &Path) -> bool {
    // 裸相对路径（如 Path::new("zf")）的 parent() 为空串，需先 canonicalize 再取父目录
    let parent = match bin.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => match fs::canonicalize(bin) {
            Ok(canonical) => match canonical.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => return false,
            },
            Err(_) => return false,
        },
    };
    if parent.join("zf.prev").is_file() {
        return true;
    }
    #[cfg(windows)]
    {
        if parent.join("zf.exe.prev").is_file() {
            return true;
        }
    }
    false
}

/// 解析当前 daemon 可执行文件路径及同目录 `zf.prev` 回滚备份状态。
pub fn current_binary_backup_info() -> (Option<String>, bool) {
    let bin = resolve_daemon_binary()
        .ok()
        .or_else(|| std::env::current_exe().ok());
    let has_prev = bin.as_deref().map(prev_backup_exists_for).unwrap_or(false);
    (bin.map(|p| p.display().to_string()), has_prev)
}

/// 无副作用探测本地 IPC 端点是否存在（Unix 检查 socket 文件；Windows 使用 `WaitNamedPipeW` 探测命名管道）。
pub fn is_ipc_endpoint_present(endpoint: &str) -> bool {
    #[cfg(not(windows))]
    {
        Path::new(endpoint).exists()
    }
    #[cfg(windows)]
    {
        named_pipe_exists(endpoint)
    }
}

#[cfg(windows)]
fn named_pipe_exists(endpoint: &str) -> bool {
    use std::os::windows::ffi::OsStrExt;

    const ERROR_SEM_TIMEOUT: u32 = 121;
    const ERROR_FILE_NOT_FOUND: u32 = 2;

    extern "system" {
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn GetLastError() -> u32;
    }

    let wide: Vec<u16> = std::ffi::OsStr::new(endpoint)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        // WaitNamedPipeW(name, 0) 仅探测命名管道是否存在而不发起连接，零结构体假设且不扰动 connected_clients 计数
        if WaitNamedPipeW(wide.as_ptr(), 0) != 0 {
            return true;
        }
        match GetLastError() {
            // ERROR_SEM_TIMEOUT 表示管道存在但当前所有实例均忙
            ERROR_SEM_TIMEOUT => true,
            ERROR_FILE_NOT_FOUND => false,
            _ => false,
        }
    }
}

/// 快速判断 PID 是否仍存活（Unix 使用 `kill(pid, 0)`；Windows 使用 `OpenProcess` + `GetExitCodeProcess`）。
pub fn is_pid_alive(pid: u32) -> bool {
    #[cfg(unix)]
    {
        if pid == 0 || pid > i32::MAX as u32 {
            return false;
        }
        // 信号 0 仅探测进程是否存在，不会发送实际信号；EPERM 代表进程存在但属于其他权限域
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(windows)]
    {
        use std::ffi::c_void;

        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const STILL_ACTIVE: u32 = 259;
        const ERROR_ACCESS_DENIED: u32 = 5;

        extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> *mut c_void;
            fn GetExitCodeProcess(h_process: *mut c_void, lp_exit_code: *mut u32) -> i32;
            fn CloseHandle(h_object: *mut c_void) -> i32;
            fn GetLastError() -> u32;
        }

        if pid == 0 {
            return false;
        }
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return GetLastError() == ERROR_ACCESS_DENIED;
            }
            let mut exit_code: u32 = 0;
            let ok = GetExitCodeProcess(handle, &mut exit_code) != 0;
            let _ = CloseHandle(handle);
            ok && exit_code == STILL_ACTIVE
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        pid > 0
    }
}

/// 为常驻守护进程或脱离重启辅助进程配置跨平台脱离会话组标志。
fn configure_detached_daemon_command(cmd: &mut std::process::Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // 脱离父 SSH 会话与控制终端，避免 SSH 断连发送 SIGHUP 终止常驻 daemon
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        // 严禁与 DETACHED_PROCESS 组合：Win32 CreateProcess 文档规定 DETACHED_PROCESS 会忽略 CREATE_NO_WINDOW，
        // 从而导致 release 桌面端拉起控制台程序时弹出黑色命令行窗口
        cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
}

fn open_daemon_log_pair(data_dir: &Path) -> Result<(PathBuf, fs::File, fs::File)> {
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
    Ok((log_path, log_file, log_err))
}

/// Windows 脱离重启辅助 PowerShell 脚本：
/// - 使用原始字符串保留真实换行，避免行续接塌缩导致 PowerShell ParserError；
/// - 通过环境变量传递路径并按 MSVC CommandLineToArgvW 规则转义引号与尾随反斜杠；
/// - UseShellExecute = $false 且不开启 RedirectStandard* 时，.NET Framework 4.8 默认 bInheritHandles = true，
///   子进程直接继承父进程以追加模式打开的 daemon.log stdout/stderr 句柄，避免 Start-Process 覆盖或无法共用同文件，
///   同时设置 CreateNoWindow = $true 杜绝黑色命令行弹窗。
#[cfg(any(windows, test))]
const WINDOWS_RESTART_PS_SCRIPT: &str = r#"$pidNum = [int]$env:ZF_OLD_PID
$p = Get-Process -Id $pidNum -ErrorAction SilentlyContinue
if ($p) { try { $null = $p.WaitForExit(5000) } catch {} }
function Quote-Arg([string]$s) {
  if ($s -eq '') { return '""' }
  if ($s -notmatch '[\s"]') { return $s }
  $e = $s -replace '(\\*)"', '$1$1\"'
  $e = $e -replace '(\\+)$', '$1$1'
  return '"' + $e + '"'
}
$parts = @('daemon', 'start', '--foreground', '--data-dir', (Quote-Arg $env:ZF_DATA_DIR))
if ($env:ZF_BUILTINS_ROOT) { $parts += @('--builtins-root', (Quote-Arg $env:ZF_BUILTINS_ROOT)) }
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $env:ZF_TARGET_BIN
$psi.Arguments = ($parts -join ' ')
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
[System.Diagnostics.Process]::Start($psi) | Out-Null
"#;

/// 在独立脱离会话中拉起辅助进程，等待旧 daemon 退出（最长 5 秒）后再启动新实例。
fn spawn_daemon_restart_helper(
    old_pid: u32,
    target_bin: &Path,
    data_dir: &Path,
    builtins_root: Option<&Path>,
) -> Result<()> {
    let (_, log_file, log_err) = open_daemon_log_pair(data_dir)?;
    let target_bin_str = target_bin.display().to_string();
    let data_dir_str = data_dir.display().to_string();
    let builtins_root_str = builtins_root.map(|p| p.display().to_string());

    #[cfg(unix)]
    let mut cmd = {
        // 通过位置参数传递路径，杜绝 shell 字符串拼接注入；sleep 0.1 失败回退 1 秒时同步推进计数保持总等待约 5 秒
        let script = r#"old_pid="$1"; shift; i=0; while [ "$i" -lt 50 ] && kill -0 "$old_pid" 2>/dev/null; do sleep 0.1 2>/dev/null || { sleep 1; i=$((i + 9)); }; i=$((i + 1)); done; exec "$@""#;
        let mut c = zf_vault::proc::hidden_command("/bin/sh");
        c.args([
            "-c",
            script,
            "zf-daemon-restart",
            &old_pid.to_string(),
            &target_bin_str,
            "daemon",
            "start",
            "--foreground",
            "--data-dir",
            &data_dir_str,
        ]);
        if let Some(br) = builtins_root_str.as_deref() {
            c.args(["--builtins-root", br]);
        }
        c
    };

    #[cfg(windows)]
    let mut cmd = {
        let mut c = zf_vault::proc::hidden_command("powershell.exe");
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            WINDOWS_RESTART_PS_SCRIPT,
        ]);
        c.env("ZF_OLD_PID", old_pid.to_string())
            .env("ZF_TARGET_BIN", &target_bin_str)
            .env("ZF_DATA_DIR", &data_dir_str);
        if let Some(br) = builtins_root_str.as_deref() {
            c.env("ZF_BUILTINS_ROOT", br);
        } else {
            c.env_remove("ZF_BUILTINS_ROOT");
        }
        c
    };

    configure_detached_daemon_command(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::from(log_file))
        .stderr(Stdio::from(log_err));
    cmd.spawn().with_context(|| {
        format!(
            "拉起脱离会话的 daemon 重启辅助进程失败（bin={}）",
            target_bin.display()
        )
    })?;
    Ok(())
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

/// 决定 `daemon_restart` 拉起新进程时是否透传 `--builtins-root`：
/// - 若当前 `builtins_root` 正是 `<data_dir>/bundled_assets`（内嵌资产自动释放目录），返回 `None`，
///   确保升级后的新版 `zf` 启动时按新指纹重新释放内嵌的 `builtins/` 与 `official-plugins/`；
/// - 仅当 `builtins_root` 指向外部显式目录且存在时才透传。
fn resolve_restart_builtins_override<'a>(
    data_dir: &Path,
    builtins_root: &'a Path,
) -> Option<&'a Path> {
    if !builtins_root.is_dir() {
        return None;
    }
    let bundled_dir = data_dir.join("bundled_assets");
    let is_bundled = match (fs::canonicalize(builtins_root), fs::canonicalize(&bundled_dir)) {
        (Ok(a), Ok(b)) => a == b,
        _ => builtins_root == bundled_dir,
    };
    if is_bundled {
        None
    } else {
        Some(builtins_root)
    }
}

/// 延迟极短时间再广播关停信号，确保 RPC 响应帧先刷新回客户端后再退出 accept_loop。
fn schedule_deferred_shutdown(shutdown_tx: watch::Sender<bool>) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(60)).await;
        let _ = shutdown_tx.send(true);
    });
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

    /// 读取 `$ZF_HOME/logs/daemon.log` 末尾最多 `tail_lines` 行（上限 2000 行，文件不存在返回空列表）。
    pub fn svc_daemon_logs(&self, tail_lines: usize) -> Result<DaemonLogsDto, String> {
        let log_file = daemon_log_path(&self.data_dir);
        let log_path = log_file.display().to_string();
        if !log_file.is_file() {
            return Ok(DaemonLogsDto {
                log_path,
                lines: Vec::new(),
                truncated: false,
            });
        }

        let limit = tail_lines.min(MAX_DAEMON_LOG_TAIL_LINES);
        let mut file = fs::File::open(&log_file)
            .map_err(|e| format!("打开 daemon 日志失败（{}）: {e}", log_file.display()))?;
        let file_len = file
            .metadata()
            .map_err(|e| format!("读取 daemon 日志元信息失败（{}）: {e}", log_file.display()))?
            .len();

        let mut truncated_by_bytes = false;
        let mut buf = Vec::new();
        if file_len > MAX_DAEMON_LOG_READ_BYTES {
            truncated_by_bytes = true;
            file.seek(SeekFrom::End(-(MAX_DAEMON_LOG_READ_BYTES as i64)))
                .map_err(|e| format!("定位 daemon 日志尾部失败（{}）: {e}", log_file.display()))?;
        }
        file.read_to_end(&mut buf)
            .map_err(|e| format!("读取 daemon 日志失败（{}）: {e}", log_file.display()))?;

        let content = String::from_utf8_lossy(&buf);
        let mut all_lines: Vec<String> = content.lines().map(str::to_string).collect();
        // 按字节截断时丢弃首条可能被切半的残行
        if truncated_by_bytes && !all_lines.is_empty() {
            all_lines.remove(0);
        }

        let truncated = truncated_by_bytes || all_lines.len() > limit;
        let start = all_lines.len().saturating_sub(limit);
        let lines = all_lines[start..].to_vec();

        Ok(DaemonLogsDto {
            log_path,
            lines,
            truncated,
        })
    }

    /// 停止当前独立运行的 `zf daemon`（延后 60ms 向 `shutdown_tx` 发送关停信号，确保响应帧先送达客户端）。
    pub async fn svc_daemon_stop(&self) -> Result<serde_json::Value, String> {
        let Some((_, shutdown_tx)) = self.daemon_runtime_handle().await else {
            return Err("当前实例不是独立运行的 zf daemon".to_string());
        };
        schedule_deferred_shutdown(shutdown_tx);
        Ok(serde_json::json!({ "stopping": true }))
    }

    /// 在独立脱离进程中排队启动新 `zf daemon`（等待旧 PID 释放 IPC 后接管），随后延迟触发当前实例优雅退出。
    pub async fn svc_daemon_restart(
        &self,
        binary_path: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let Some((old_pid, shutdown_tx)) = self.daemon_runtime_handle().await else {
            return Err("当前实例不是独立运行的 zf daemon".to_string());
        };

        let target_bin = match binary_path.map(str::trim).filter(|s| !s.is_empty()) {
            Some(explicit) => {
                let raw_path = PathBuf::from(explicit);
                let canonical = fs::canonicalize(&raw_path)
                    .map_err(|_| format!("指定的重启二进制不存在：{}", raw_path.display()))?;
                let meta = fs::metadata(&canonical).map_err(|e| {
                    format!("读取重启二进制元信息失败（{}）: {e}", canonical.display())
                })?;
                if !meta.is_file() {
                    return Err(format!(
                        "指定的重启二进制不是普通文件：{}",
                        canonical.display()
                    ));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    if meta.permissions().mode() & 0o111 == 0 {
                        return Err(format!(
                            "指定的重启二进制缺少可执行权限：{}",
                            canonical.display()
                        ));
                    }
                }
                canonical
            }
            None => resolve_daemon_binary().map_err(|e| e.to_string())?,
        };

        let builtins_opt = resolve_restart_builtins_override(&self.data_dir, &self.builtins_root);
        spawn_daemon_restart_helper(old_pid, &target_bin, &self.data_dir, builtins_opt)
            .map_err(|e| e.to_string())?;

        // 辅助进程已在独立会话中等待旧进程退出，延后 60ms 触发退出以确保响应帧完整返回
        schedule_deferred_shutdown(shutdown_tx);

        Ok(serde_json::json!({
            "restarting": true,
            "old_pid": old_pid,
            "binary_path": target_bin.display().to_string(),
        }))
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
    if let Err(e) = backend.start_remote_listener_if_enabled().await {
        eprintln!("[zf-daemon] 启动远程 WSS 监听器失败: {e}");
    }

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

    let (log_path, log_file, log_err) = open_daemon_log_pair(data_dir)?;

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
    configure_detached_daemon_command(&mut cmd);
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

    #[tokio::test]
    async fn daemon_logs_returns_tail_and_marks_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir.clone(), builtins)
            .await
            .unwrap();

        let log_file = daemon_log_path(&data_dir);
        std::fs::create_dir_all(log_file.parent().unwrap()).unwrap();
        let lines: Vec<String> = (1..=30).map(|i| format!("line-{i}")).collect();
        std::fs::write(&log_file, lines.join("\n")).unwrap();

        let dto = backend.svc_daemon_logs(5).unwrap();
        assert!(dto.truncated);
        assert_eq!(
            dto.lines,
            vec!["line-26", "line-27", "line-28", "line-29", "line-30"]
        );

        let all = backend.svc_daemon_logs(100).unwrap();
        assert!(!all.truncated);
        assert_eq!(all.lines.len(), 30);
        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn pty_list_returns_active_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir, builtins).await.unwrap();
        assert!(backend.svc_pty_list().await.is_empty());
        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn daemon_logs_handles_missing_file_and_caps_at_2000() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir.clone(), builtins)
            .await
            .unwrap();

        // 文件不存在时返回空列表且不标记截断
        let empty = backend.svc_daemon_logs(50).unwrap();
        assert!(empty.lines.is_empty());
        assert!(!empty.truncated);

        // 超过 2000 行时严格截断到最后 2000 行
        let log_file = daemon_log_path(&data_dir);
        fs::create_dir_all(log_file.parent().unwrap()).unwrap();
        let lines: Vec<String> = (1..=2050).map(|i| format!("entry-{i}")).collect();
        fs::write(&log_file, lines.join("\n")).unwrap();

        let capped = backend.svc_daemon_logs(5000).unwrap();
        assert!(capped.truncated);
        assert_eq!(capped.lines.len(), 2000);
        assert_eq!(capped.lines.first().map(String::as_str), Some("entry-51"));
        assert_eq!(capped.lines.last().map(String::as_str), Some("entry-2050"));

        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn pty_list_and_daemon_ops_rpc_roundtrip() {
        use crate::protocol::dispatch_rpc;

        assert_eq!(PROTOCOL_VERSION, 2);

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let work_dir = dir.path().join("proj");
        fs::create_dir_all(&work_dir).unwrap();
        let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir.clone(), builtins)
            .await
            .unwrap();

        // 非 daemon 模式下 stop / restart 返回明确错误文案
        let stop_err = dispatch_rpc(&backend, "daemon_stop", serde_json::Value::Null)
            .await
            .unwrap_err();
        assert_eq!(stop_err, "当前实例不是独立运行的 zf daemon");
        let restart_err = dispatch_rpc(&backend, "daemon_restart", serde_json::Value::Null)
            .await
            .unwrap_err();
        assert_eq!(restart_err, "当前实例不是独立运行的 zf daemon");

        // 通过 daemon_logs RPC 验证缺省参数调用
        let logs_val = dispatch_rpc(&backend, "daemon_logs", serde_json::Value::Null)
            .await
            .unwrap();
        let logs_dto: DaemonLogsDto = serde_json::from_value(logs_val).unwrap();
        assert!(logs_dto.lines.is_empty());

        // 打开 PTY 后 pty_list 与 daemon_status.active_ptys 均应反映活跃会话
        let _opened = backend
            .svc_pty_open("s-test-1", &work_dir.display().to_string(), 80, 24)
            .await
            .unwrap();
        let list_val = dispatch_rpc(&backend, "pty_list", serde_json::json!({}))
            .await
            .unwrap();
        let items: Vec<crate::terminal::PtySessionSummaryDto> =
            serde_json::from_value(list_val).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].session_id, "s-test-1");
        assert!(items[0].alive);

        let st = backend.daemon_status_dto().await;
        assert_eq!(st.active_ptys, 1);
        assert_eq!(st.protocol, 2);

        backend.svc_pty_close("s-test-1").await.unwrap();
        assert!(backend.svc_pty_list().await.is_empty());

        backend.shutdown_shared().await;
    }

    #[cfg(unix)]
    fn dead_child_pid() -> u32 {
        let mut child = zf_vault::proc::hidden_command("/bin/sh")
            .args(["-c", "true"])
            .spawn()
            .expect("spawn short-lived child");
        let pid = child.id();
        let _ = child.wait().expect("wait short-lived child");
        pid
    }

    #[tokio::test]
    async fn daemon_stop_and_restart_trigger_shutdown_signal() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir.clone(), builtins)
            .await
            .unwrap();

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        backend
            .attach_daemon_runtime(DaemonRuntimeState {
                info: DaemonInfo {
                    pid: std::process::id(),
                    protocol: PROTOCOL_VERSION,
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    data_dir: data_dir.display().to_string(),
                    endpoint: daemon_socket_endpoint(&data_dir),
                    started_at: Utc::now().to_rfc3339(),
                    os: std::env::consts::OS.to_string(),
                    arch: std::env::consts::ARCH.to_string(),
                },
                shutdown_tx,
                connected_clients: Arc::new(AtomicUsize::new(1)),
            })
            .await;

        let missing_err = backend
            .svc_daemon_restart(Some(
                &dir.path().join("no-such-zf").display().to_string(),
            ))
            .await
            .unwrap_err();
        assert!(missing_err.contains("不存在"));
        assert!(!*shutdown_rx.borrow());

        // 目录路径不能作为重启二进制
        let dir_err = backend
            .svc_daemon_restart(Some(&dir.path().display().to_string()))
            .await
            .unwrap_err();
        assert!(dir_err.contains("不是普通文件"));
        assert!(!*shutdown_rx.borrow());

        // Unix 下无可执行权限的普通文件必须被拒绝且不触发关停
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let non_exec = dir.path().join("not-exec-zf");
            fs::write(&non_exec, b"#!/bin/sh\n").unwrap();
            fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
            let perm_err = backend
                .svc_daemon_restart(Some(&non_exec.display().to_string()))
                .await
                .unwrap_err();
            assert!(perm_err.contains("可执行权限"));
            assert!(!*shutdown_rx.borrow());
        }

        // svc_daemon_stop 应先返回响应，延迟 ~60ms 后才触发 shutdown_tx
        let stop_res = backend.svc_daemon_stop().await.unwrap();
        assert_eq!(stop_res, serde_json::json!({ "stopping": true }));
        assert!(!*shutdown_rx.borrow(), "关停信号应延后发送以免抢跑 RPC 响应帧");
        tokio::time::timeout(Duration::from_secs(2), shutdown_rx.changed())
            .await
            .expect("shutdown_tx 应在短延迟后触发")
            .unwrap();
        assert!(*shutdown_rx.borrow());

        backend.shutdown_shared().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn daemon_restart_spawns_detached_helper_and_signals_shutdown() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let builtins = crate::assets::resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir.clone(), builtins)
            .await
            .unwrap();

        let marker = dir.path().join("restarted.args");
        let marker_tmp = dir.path().join("restarted.args.tmp");
        let fake_bin = dir.path().join("fake-zf.sh");
        let script = format!(
            "#!/bin/sh\n\
sid=\"\"\n\
if command -v python3 >/dev/null 2>&1; then\n\
  sid=$(python3 -c 'import os; print(os.getsid(0))' 2>/dev/null)\n\
fi\n\
if [ -z \"$sid\" ]; then\n\
  sid=$(ps -o sid= -p $$ 2>/dev/null | grep -E '^[[:space:]]*[0-9]+[[:space:]]*$' | tr -d ' ')\n\
fi\n\
{{ printf 'SID=%s\\n' \"$sid\"; printf '%s\\n' \"$@\"; }} > \"{}\" && mv \"{}\" \"{}\"\n",
            marker_tmp.display(),
            marker_tmp.display(),
            marker.display(),
        );
        fs::write(&fake_bin, script).unwrap();
        fs::set_permissions(&fake_bin, fs::Permissions::from_mode(0o755)).unwrap();
        let canonical_fake_bin = fs::canonicalize(&fake_bin).unwrap();
        let dead_pid = dead_child_pid();

        // 传入刚退出的真实子进程 PID，使脱离辅助进程立即拉起桩脚本而无需空等 5 秒
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        backend
            .attach_daemon_runtime(DaemonRuntimeState {
                info: DaemonInfo {
                    pid: dead_pid,
                    protocol: PROTOCOL_VERSION,
                    version: env!("CARGO_PKG_VERSION").to_string(),
                    data_dir: data_dir.display().to_string(),
                    endpoint: daemon_socket_endpoint(&data_dir),
                    started_at: Utc::now().to_rfc3339(),
                    os: std::env::consts::OS.to_string(),
                    arch: std::env::consts::ARCH.to_string(),
                },
                shutdown_tx,
                connected_clients: Arc::new(AtomicUsize::new(0)),
            })
            .await;

        let res = backend
            .svc_daemon_restart(Some(&fake_bin.display().to_string()))
            .await
            .unwrap();
        assert_eq!(res["restarting"], serde_json::json!(true));
        assert_eq!(res["old_pid"], serde_json::json!(dead_pid));
        assert_eq!(
            res["binary_path"],
            serde_json::json!(canonical_fake_bin.display().to_string())
        );
        assert!(!*shutdown_rx.borrow(), "关停信号应延后发送以免抢跑 RPC 响应帧");
        tokio::time::timeout(Duration::from_secs(2), shutdown_rx.changed())
            .await
            .expect("shutdown_tx 应在短延迟后触发")
            .unwrap();
        assert!(*shutdown_rx.borrow());

        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !marker.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let recorded = fs::read_to_string(&marker).expect("重启辅助进程应原子写入标记文件");
        let lines: Vec<&str> = recorded.lines().collect();
        assert!(lines.len() >= 6, "标记内容不足: {lines:?}");
        if let Some(helper_sid) = lines[0]
            .strip_prefix("SID=")
            .and_then(|s| s.parse::<i32>().ok())
        {
            let parent_sid = unsafe { libc::getsid(0) };
            assert_ne!(
                helper_sid, parent_sid,
                "重启辅助进程应通过 setsid 拥有独立会话 ID"
            );
        }
        assert_eq!(
            &lines[1..6],
            &[
                "daemon",
                "start",
                "--foreground",
                "--data-dir",
                &data_dir.display().to_string()
            ]
        );

        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn daemon_stop_rpc_flushes_response_before_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("daemon_stop_home");

        let d_dir = data_dir.clone();
        let srv_task = tokio::spawn(async move {
            run_daemon(d_dir, None).await.unwrap();
        });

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

        let mut client = DaemonClient::connect(&data_dir).await.unwrap();
        let res = client
            .call("daemon_stop", serde_json::json!({}))
            .await
            .expect("daemon_stop RPC 应在进程退出前完整返回响应");
        assert_eq!(res, serde_json::json!({ "stopping": true }));
        drop(client);

        tokio::time::timeout(Duration::from_secs(10), srv_task)
            .await
            .expect("daemon 应在收到 daemon_stop 后 10s 内优雅退出")
            .unwrap();
        assert!(!daemon_pid_path(&data_dir).exists());
        assert!(!daemon_info_path(&data_dir).exists());
    }

    #[test]
    fn windows_restart_ps_script_is_well_formed() {
        let script = WINDOWS_RESTART_PS_SCRIPT;
        let open_braces = script.chars().filter(|&c| c == '{').count();
        let close_braces = script.chars().filter(|&c| c == '}').count();
        assert_eq!(open_braces, close_braces, "PowerShell 脚本花括号必须成对");
        let single_quotes = script.chars().filter(|&c| c == '\'').count();
        assert_eq!(single_quotes % 2, 0, "PowerShell 脚本单引号必须成对");

        // 确保每条语句独立成行，不存在行续接塌缩导致的 `} if` / `} $` 语法错误
        assert!(script.lines().count() >= 15);
        assert!(!script.contains("} if"), "不得将相邻语句塌缩为无分号单行");
        assert!(!script.contains("} $"), "不得将相邻语句塌缩为无分号单行");
        assert!(script.lines().any(|l| l.trim() == "if ($s -eq '') { return '\"\"' }"));
        assert!(script.lines().any(|l| l.trim() == "if ($s -notmatch '[\\s\"]') { return $s }"));
        assert!(script.lines().any(|l| l.trim() == "$e = $s -replace '(\\\\*)\"', '$1$1\\\"'"));
        assert!(script.lines().any(|l| l.trim() == "$e = $e -replace '(\\\\+)$', '$1$1'"));
        assert!(script.contains("WaitForExit(5000)"));
        assert!(script.contains("$psi.UseShellExecute = $false"));
        assert!(script.contains("$psi.CreateNoWindow = $true"));
        assert!(script.contains("Quote-Arg $env:ZF_DATA_DIR"));
        assert!(script.contains("Quote-Arg $env:ZF_BUILTINS_ROOT"));
    }

    #[test]
    fn server_info_json_for_reports_attach_backup_and_daemon_state() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        fs::create_dir_all(&data_dir).unwrap();

        // 裸相对路径（不存在）不应 panic 或误报
        assert!(!prev_backup_exists_for(Path::new("nonexistent-zf-bin")));

        let bin_dir = dir.path().join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let fake_zf = bin_dir.join("zf");
        fs::write(&fake_zf, b"bin").unwrap();
        assert!(!prev_backup_exists_for(&fake_zf));
        fs::write(bin_dir.join("zf.prev"), b"prev").unwrap();
        assert!(prev_backup_exists_for(&fake_zf));

        // 无 daemon.pid 时判定为未运行
        let cold = crate::server::server_info_json_for(Some(&data_dir));
        assert_eq!(cold["protocol"], serde_json::json!(2));
        assert_eq!(cold["target"], serde_json::json!(zf_host::host_target_triple()));
        assert_eq!(cold["supports_attach"], serde_json::json!(true));
        assert_eq!(cold["daemon_running"], serde_json::json!(false));
        assert!(cold["daemon_pid"].is_null());
        assert!(cold.get("binary_path").is_some());
        assert!(cold.get("has_prev_backup").is_some());

        // 伪造存活 PID + socket 存在态时判定为运行中
        let self_pid = std::process::id();
        fs::write(daemon_pid_path(&data_dir), format!("{self_pid}\n")).unwrap();
        let endpoint = daemon_socket_endpoint(&data_dir);
        #[cfg(unix)]
        {
            fs::write(&endpoint, b"").unwrap();
            let hot = crate::server::server_info_json_for(Some(&data_dir));
            assert_eq!(hot["daemon_running"], serde_json::json!(true));
            assert_eq!(hot["daemon_pid"], serde_json::json!(self_pid));

            // 使用真实已退出的子进程 PID，确保不会误报为运行中
            let dead_pid = dead_child_pid();
            fs::write(daemon_pid_path(&data_dir), format!("{dead_pid}\n")).unwrap();
            let stale = crate::server::server_info_json_for(Some(&data_dir));
            assert_eq!(stale["daemon_running"], serde_json::json!(false));
            assert!(stale["daemon_pid"].is_null());
        }
        #[cfg(windows)]
        {
            let _ = endpoint;
        }
    }

    #[test]
    fn resolve_restart_builtins_override_skips_auto_bundled_assets_dir() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let bundled = data_dir.join("bundled_assets");
        let custom = dir.path().join("custom_builtins");
        fs::create_dir_all(&bundled).unwrap();
        fs::create_dir_all(&custom).unwrap();

        assert_eq!(
            resolve_restart_builtins_override(&data_dir, &bundled),
            None,
            "自动释放目录 bundled_assets 不得跨升级透传，否则新版 zf 不会刷新内嵌官方插件"
        );
        assert_eq!(
            resolve_restart_builtins_override(&data_dir, &custom),
            Some(custom.as_path()),
            "外部显式 builtins 目录应正常透传"
        );
        assert_eq!(
            resolve_restart_builtins_override(&data_dir, &dir.path().join("missing")),
            None
        );
    }
}

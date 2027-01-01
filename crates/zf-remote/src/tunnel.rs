//! 双通道统一端口转发引擎（SSH `ControlMaster` / 独立 `ssh -N -L` + WSS 二进制多路复用隧道）。
//!
//! 核心职责：
//! - 统一以 `ActiveForwardDto` 对外暴露 SSH 与 WSS 端口转发状态与实际绑定端口；
//! - 本地端口传入 `0` 或被其他进程占用时，自动回退绑定 `127.0.0.1:0` 获取系统空闲端口；
//! - 强制回环目标校验（仅放行 `127.0.0.1` / `::1` / `localhost`），防止被滥用为内网跳板；
//! - Unix 存在存活 SSH `ControlMaster` 时走 `ssh -S <sock> -O forward` / `-O cancel`，
//!   Windows 或复用不可用时回退受控 `ssh -N -T -o ExitOnForwardFailure=yes -L ...`
//!   （`CREATE_NO_WINDOW` + `kill_on_drop(true)`）；
//! - WSS 转发在本地监听 `127.0.0.1:<local_port>`，将每个本地 TCP 连接多路复用至
//!   `WssTunnelBridge`（单帧最大 32 KiB），并在断开/停止时干净回收所有任务与端口。

use std::collections::HashMap;
use std::fmt;
use std::net::TcpListener as StdTcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::{ChildStderr, Command};
use tokio::sync::{watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use zf_workbench::remote_listener::{is_allowed_tunnel_target, TUNNEL_MAX_CHUNK_BYTES};

use crate::model::{HostKind, HostRecord, PortForwardRule, PortForwardStatus};
use crate::ssh_wsl::{build_ssh_base_args, ssh_destination};
use crate::wss_client::{WssTunnelBridge, ERR_PORT_FORWARD_DENIED};

#[cfg(unix)]
use crate::ssh_wsl::{control_socket_path, current_euid};

/// 默认远端转发回环主机地址。
const DEFAULT_REMOTE_LOOPBACK_HOST: &str = "127.0.0.1";
/// SSH ControlMaster `-O check` 探活超时（秒）。
#[cfg(unix)]
const SSH_CONTROL_CHECK_TIMEOUT_SECS: u64 = 3;
/// SSH ControlMaster `-O forward` 开启超时（秒）。
#[cfg(unix)]
const SSH_CONTROL_FORWARD_TIMEOUT_SECS: u64 = 8;
/// SSH ControlMaster `-O cancel` 取消超时（秒）。
#[cfg(unix)]
const SSH_CONTROL_CANCEL_TIMEOUT_SECS: u64 = 5;
/// 独立 `ssh -N -L` 进程启动就绪轮询最长等待窗口（毫秒）。
const SSH_SPAWN_READY_TIMEOUT_MS: u64 = 2000;
/// 独立 `ssh -N -L` 进程就绪探测轮询间隔（毫秒）。
const SSH_SPAWN_POLL_INTERVAL_MS: u64 = 50;
/// 独立 `ssh -N -L` 后台 `stderr` 环形缓冲保留上限（8 KiB），防止 `-v` 输出阻塞子进程管道。
const SSH_STDERR_RING_MAX_BYTES: usize = 8 * 1024;

/// 端口转发底层承载通道类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelVia {
    /// Unix 下复用 SSH `ControlMaster`（`ssh -O forward` / `-O cancel`）。
    SshControlMaster,
    /// 独立受控 `ssh -N -L` 转发子进程（Windows 或无可用 ControlMaster 时回退）。
    SshProcess,
    /// 基于已认证 WSS 会话的二进制多路复用隧道。
    Wss,
}

/// 统一跨通道活跃端口转发视图（供桌面端 UI / CLI / RPC 使用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveForwardDto {
    pub rule_id: String,
    pub host_id: String,
    pub remote_host: String,
    pub remote_port: u16,
    pub local_port: u16,
    pub status: PortForwardStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub auto_restore: bool,
    pub via: TunnelVia,
}

/// 启动或恢复端口转发时传入的底层通道目标。
#[derive(Clone)]
pub enum TunnelTarget {
    /// SSH 主机转发通道。
    Ssh {
        host: HostRecord,
        data_dir: PathBuf,
    },
    /// 已配对 WSS 主机二进制隧道桥。
    Wss { bridge: WssTunnelBridge },
}

/// 校验并规范化远端目标主机与端口（强制仅允许回环目标）。
pub fn validate_forward_target(remote_host: Option<&str>, remote_port: u16) -> Result<String> {
    if remote_port == 0 {
        bail!("远端转发目标端口不能为 0");
    }
    let normalized = remote_host
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_REMOTE_LOOPBACK_HOST);
    if !is_allowed_tunnel_target(normalized) {
        bail!(
            "{ERR_PORT_FORWARD_DENIED}: 安全策略拒绝转发远端目标 `{normalized}:{remote_port}`，仅允许回环地址 127.0.0.1 / ::1 / localhost"
        );
    }
    Ok(normalized.to_string())
}

/// 构造 OpenSSH `-L` 转发规格（`127.0.0.1:<local>:<remote_host>:<remote>`，IPv6 自动加方括号）。
pub fn format_ssh_local_forward_spec(
    local_port: u16,
    remote_host: &str,
    remote_port: u16,
) -> Result<String> {
    if local_port == 0 {
        bail!("SSH 本地转发端口不能为 0");
    }
    let checked_host = validate_forward_target(Some(remote_host), remote_port)?;
    let remote_host_expr = if checked_host == "::1" {
        "[::1]"
    } else {
        checked_host.as_str()
    };
    Ok(format!(
        "127.0.0.1:{local_port}:{remote_host_expr}:{remote_port}"
    ))
}

/// 构造独立受控 `ssh -N -T -o ExitOnForwardFailure=yes -L ...` 子进程参数列表。
///
/// 复用 `ssh_wsl::build_ssh_base_args` 的安全校验与保活/私钥/跳板机参数，同时剥离 `ControlMaster` 复用项
/// 确保子进程生命周期完全独立受控、关闭即释放本地端口。
pub fn build_ssh_standalone_forward_args(
    host: &HostRecord,
    data_dir: &Path,
    forward_spec: &str,
) -> Result<Vec<String>> {
    let base_args = build_ssh_base_args(host, data_dir, false)?;
    let destination = ssh_destination(host)?;

    let mut args = Vec::with_capacity(base_args.len() + 12);
    args.push("-N".to_string());
    args.push("-T".to_string());
    args.push("-o".to_string());
    args.push("ExitOnForwardFailure=yes".to_string());
    args.push("-o".to_string());
    args.push("ControlMaster=no".to_string());
    args.push("-o".to_string());
    args.push("ControlPath=none".to_string());

    // 过滤掉 base_args 中原有的 ControlMaster/ControlPath/ControlPersist 键值对
    let mut i = 0;
    while i < base_args.len() {
        if base_args[i] == "-o" && i + 1 < base_args.len() {
            let opt = &base_args[i + 1];
            if opt.starts_with("ControlMaster=")
                || opt.starts_with("ControlPath=")
                || opt.starts_with("ControlPersist=")
            {
                i += 2;
                continue;
            }
        }
        args.push(base_args[i].clone());
        i += 1;
    }

    args.push("-L".to_string());
    args.push(forward_spec.to_string());
    args.push("--".to_string());
    args.push(destination);
    Ok(args)
}

#[cfg(unix)]
fn build_ssh_control_cmd_args(
    sock_path: &Path,
    control_op: &str,
    forward_spec: &str,
    destination: &str,
) -> Vec<String> {
    vec![
        "-S".to_string(),
        sock_path.to_string_lossy().to_string(),
        "-O".to_string(),
        control_op.to_string(),
        "-L".to_string(),
        forward_spec.to_string(),
        "--".to_string(),
        destination.to_string(),
    ]
}

/// 绑定本地 `127.0.0.1` TCP 监听器：若请求端口为 `0` 或已被占用，自动回退至 `127.0.0.1:0` 分配系统空闲端口。
pub async fn bind_local_listener_with_fallback(requested_port: u16) -> Result<(TcpListener, u16)> {
    if requested_port != 0 {
        if let Ok(listener) = TcpListener::bind(("127.0.0.1", requested_port)).await {
            let actual = listener
                .local_addr()
                .context("读取已绑定本地端口失败")?
                .port();
            return Ok((listener, actual));
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .context("绑定本地随机空闲端口 127.0.0.1:0 失败")?;
    let actual = listener
        .local_addr()
        .context("读取系统分配的本地空闲端口失败")?
        .port();
    Ok((listener, actual))
}

/// 为 SSH 端口转发预选可用本地端口：若请求端口为 `0` 或已被占用，自动回退分配系统空闲端口。
pub fn allocate_local_port_with_fallback(requested_port: u16) -> Result<u16> {
    if requested_port != 0 {
        if let Ok(listener) = StdTcpListener::bind(("127.0.0.1", requested_port)) {
            let port = listener
                .local_addr()
                .context("读取本地试绑端口失败")?
                .port();
            drop(listener);
            return Ok(port);
        }
    }
    let listener = StdTcpListener::bind(("127.0.0.1", 0))
        .context("向系统申请本地空闲转发端口失败")?;
    let port = listener
        .local_addr()
        .context("读取系统分配的本地空闲端口失败")?
        .port();
    drop(listener);
    Ok(port)
}

fn is_port_conflict_stderr(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("address already in use")
        || lower.contains("cannot listen to port")
        || lower.contains("could not request local forwarding")
        || lower.contains("port forwarding failed")
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TunnelKey {
    host_id: String,
    rule_id: String,
}

enum ActiveTunnelBackend {
    #[cfg(unix)]
    SshControlMaster {
        sock_path: PathBuf,
        destination: String,
        forward_spec: String,
    },
    SshProcess {
        stop_tx: watch::Sender<bool>,
        supervisor: JoinHandle<()>,
    },
    Wss {
        stop_tx: watch::Sender<bool>,
        accept_task: JoinHandle<()>,
    },
}

impl ActiveTunnelBackend {
    async fn stop(self) {
        match self {
            #[cfg(unix)]
            ActiveTunnelBackend::SshControlMaster {
                sock_path,
                destination,
                forward_spec,
            } => {
                // 仅非 Windows 平台编译执行（cfg(not(windows)) / #[cfg(unix)]）
                let mut cmd = Command::new("ssh");
                cmd.args(build_ssh_control_cmd_args(
                    &sock_path,
                    "cancel",
                    &forward_spec,
                    &destination,
                ))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
                let _ = tokio::time::timeout(
                    Duration::from_secs(SSH_CONTROL_CANCEL_TIMEOUT_SECS),
                    cmd.status(),
                )
                .await;
            }
            ActiveTunnelBackend::SshProcess {
                stop_tx,
                mut supervisor,
            } => {
                let _ = stop_tx.send(true);
                if tokio::time::timeout(Duration::from_secs(3), &mut supervisor)
                    .await
                    .is_err()
                {
                    supervisor.abort();
                }
            }
            ActiveTunnelBackend::Wss {
                stop_tx,
                mut accept_task,
            } => {
                let _ = stop_tx.send(true);
                if tokio::time::timeout(Duration::from_secs(3), &mut accept_task)
                    .await
                    .is_err()
                {
                    accept_task.abort();
                }
            }
        }
    }
}

struct ActiveTunnelEntry {
    generation: u64,
    dto: ActiveForwardDto,
    backend: Option<ActiveTunnelBackend>,
}

#[derive(Default)]
struct TunnelRegistry {
    /// 全局停止纪元（`stop_all` 时递增，拦截任何在途 `start_forward` 复活僵尸转发）。
    global_stop_epoch: u64,
    /// 按主机隔离的停止纪元（`stop_for_host` / `stop_all` 时递增）。
    host_epochs: HashMap<String, u64>,
    /// 按 `(host_id, rule_id)` 跟踪的最新操作代际（每次 `start_forward` / `stop_forward` 递增）。
    key_generations: HashMap<TunnelKey, u64>,
    /// 当前登记的活跃或报错端口转发条目。
    entries: HashMap<TunnelKey, ActiveTunnelEntry>,
}

struct TunnelManagerInner {
    next_gen: AtomicU64,
    registry: AsyncMutex<TunnelRegistry>,
}

/// 跨通道（SSH / WSS）统一端口转发生命周期管理器（`Clone + Send + Sync`）。
#[derive(Clone)]
pub struct TunnelManager {
    inner: Arc<TunnelManagerInner>,
}

impl Default for TunnelManager {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for TunnelManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TunnelManager").finish()
    }
}

/// 无入侵检测本地 `127.0.0.1:<port>` 是否已被监听（仅通过本地 `bind` 是否返回 `AddrInUse`，零探包发往远端）。
fn is_local_port_bound_on_loopback(port: u16) -> bool {
    match StdTcpListener::bind(("127.0.0.1", port)) {
        Ok(listener) => {
            drop(listener);
            false
        }
        Err(err) => err.kind() == std::io::ErrorKind::AddrInUse,
    }
}

/// 持续异步排空 `ssh` 子进程 `stderr`（保留末尾最多 8 KiB），防止开启 `-v` 等日志选项时管道写满阻塞 `ssh`。
fn spawn_stderr_drain(mut stderr: ChildStderr) -> (Arc<StdMutex<Vec<u8>>>, JoinHandle<()>) {
    let tail_buf: Arc<StdMutex<Vec<u8>>> = Arc::new(StdMutex::new(Vec::new()));
    let buf_clone = Arc::clone(&tail_buf);
    let task = tokio::spawn(async move {
        let mut chunk = [0u8; 2048];
        loop {
            match stderr.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let mut guard = buf_clone.lock().unwrap_or_else(|p| p.into_inner());
                    guard.extend_from_slice(&chunk[..n]);
                    if guard.len() > SSH_STDERR_RING_MAX_BYTES {
                        let excess = guard.len() - SSH_STDERR_RING_MAX_BYTES;
                        guard.drain(..excess);
                    }
                }
            }
        }
    });
    (tail_buf, task)
}

fn read_stderr_tail(buf: &Arc<StdMutex<Vec<u8>>>) -> String {
    let guard = buf.lock().unwrap_or_else(|p| p.into_inner());
    String::from_utf8_lossy(&guard).trim().to_string()
}

#[cfg(unix)]
fn is_control_socket_alive(sock_path: &Path) -> bool {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};
    let Ok(meta) = std::fs::symlink_metadata(sock_path) else {
        return false;
    };
    !meta.file_type().is_symlink()
        && meta.file_type().is_socket()
        && meta.uid() == current_euid()
}

fn refresh_control_master_liveness_locked(reg: &mut TunnelRegistry, host_filter: Option<&str>) {
    #[cfg(unix)]
    {
        for (key, entry) in reg.entries.iter_mut() {
            if let Some(target_host) = host_filter {
                if key.host_id != target_host {
                    continue;
                }
            }
            let dead_ctl = matches!(
                &entry.backend,
                Some(ActiveTunnelBackend::SshControlMaster { sock_path, .. })
                    if !is_control_socket_alive(sock_path)
            );
            if dead_ctl {
                entry.dto.status = PortForwardStatus::Stopped;
                entry.dto.error = Some("SSH ControlMaster 控制套接字已失效，端口转发已停止".to_string());
                entry.backend = None;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (reg, host_filter);
    }
}

impl TunnelManager {
    /// 创建空的端口转发管理器实例。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(TunnelManagerInner {
                next_gen: AtomicU64::new(1),
                registry: AsyncMutex::new(TunnelRegistry::default()),
            }),
        }
    }

    /// 启动一条 SSH 端口转发规则。
    pub async fn start_ssh_forward(
        &self,
        host: &HostRecord,
        data_dir: &Path,
        rule: PortForwardRule,
        remote_host: Option<&str>,
    ) -> Result<ActiveForwardDto> {
        self.start_forward(
            &host.id,
            rule,
            remote_host,
            TunnelTarget::Ssh {
                host: host.clone(),
                data_dir: data_dir.to_path_buf(),
            },
        )
        .await
    }

    /// 启动一条 WSS 二进制隧道端口转发规则。
    pub async fn start_wss_forward(
        &self,
        host_id: &str,
        bridge: WssTunnelBridge,
        rule: PortForwardRule,
        remote_host: Option<&str>,
    ) -> Result<ActiveForwardDto> {
        self.start_forward(host_id, rule, remote_host, TunnelTarget::Wss { bridge })
            .await
    }

    /// 启动单条端口转发规则（同一 `(host_id, rule.id)` 若已存在则先无泄漏停止旧转发再重建）。
    ///
    /// 通过按主机停止纪元（`host_epochs` / `global_stop_epoch`）与单键代际（`key_generations`）
    /// 消除异步启动期间并发 `stop_for_host` / `stop_all` / `stop_forward` 造成的僵尸转发复活 TOCTOU。
    pub async fn start_forward(
        &self,
        host_id: &str,
        rule: PortForwardRule,
        remote_host: Option<&str>,
        target: TunnelTarget,
    ) -> Result<ActiveForwardDto> {
        self.start_forward_inner(host_id, rule, remote_host, target, None)
            .await
    }

    async fn start_forward_inner(
        &self,
        host_id: &str,
        rule: PortForwardRule,
        remote_host: Option<&str>,
        target: TunnelTarget,
        #[cfg_attr(not(test), allow(unused_variables))]
        test_after_launch_gate: Option<(
            tokio::sync::oneshot::Sender<u16>,
            tokio::sync::oneshot::Receiver<()>,
        )>,
    ) -> Result<ActiveForwardDto> {
        let host_id_trimmed = host_id.trim();
        let rule_id_trimmed = rule.id.trim();
        if host_id_trimmed.is_empty() {
            bail!("主机 ID 不能为空");
        }
        if rule_id_trimmed.is_empty() {
            bail!("转发规则 ID 不能为空");
        }
        let remote_host_norm = validate_forward_target(remote_host, rule.remote_port)?;

        let key = TunnelKey {
            host_id: host_id_trimmed.to_string(),
            rule_id: rule_id_trimmed.to_string(),
        };

        // 阶段 1：持锁登记本轮代际与当前停止纪元，并摘除旧条目
        let (generation, global_epoch, host_epoch, previous) = {
            let mut reg = self.inner.registry.lock().await;
            let gen = self.inner.next_gen.fetch_add(1, Ordering::Relaxed);
            let g_epoch = reg.global_stop_epoch;
            let h_epoch = *reg.host_epochs.get(&key.host_id).unwrap_or(&0);
            reg.key_generations.insert(key.clone(), gen);
            let prev = reg.entries.remove(&key);
            (gen, g_epoch, h_epoch, prev)
        };

        if let Some(prev) = previous {
            if let Some(backend) = prev.backend {
                backend.stop().await;
            }
        }

        // 阶段 2：锁外异步建立实际转发后端
        let (dto, backend) = match target {
            TunnelTarget::Ssh { host, data_dir } => {
                if host.kind != HostKind::Ssh {
                    bail!("主机 `{}` 不是 SSH 类型，无法建立 SSH 端口转发", host.name);
                }
                self.launch_ssh_tunnel(
                    &key,
                    generation,
                    &host,
                    &data_dir,
                    &rule,
                    &remote_host_norm,
                )
                .await?
            }
            TunnelTarget::Wss { bridge } => {
                self.launch_wss_tunnel(&key, generation, bridge, &rule, &remote_host_norm)
                    .await?
            }
        };

        #[cfg(test)]
        if let Some((ready_tx, proceed_rx)) = test_after_launch_gate {
            let _ = ready_tx.send(dto.local_port);
            let _ = proceed_rx.await;
        }

        // 阶段 3：重新加锁核验纪元与代际；若在启动期间已被停止或取代，立即回收刚创建的资源并报错
        let commit_result = {
            let mut reg = self.inner.registry.lock().await;
            let still_valid = reg.global_stop_epoch == global_epoch
                && *reg.host_epochs.get(&key.host_id).unwrap_or(&0) == host_epoch
                && reg.key_generations.get(&key).copied() == Some(generation);
            if !still_valid {
                Err(backend)
            } else {
                let replaced = reg.entries.insert(
                    key,
                    ActiveTunnelEntry {
                        generation,
                        dto: dto.clone(),
                        backend: Some(backend),
                    },
                );
                Ok(replaced)
            }
        };

        match commit_result {
            Ok(Some(old)) => {
                if let Some(old_backend) = old.backend {
                    old_backend.stop().await;
                }
                Ok(dto)
            }
            Ok(None) => Ok(dto),
            Err(stale_backend) => {
                stale_backend.stop().await;
                bail!("端口转发启动已取消：启动期间该规则已被停止或被新的启动请求取代")
            }
        }
    }

    /// 停止指定主机的单条端口转发规则（幂等：不存在时返回 `Ok(false)`，并递增该键代际以取消在途启动）。
    pub async fn stop_forward(&self, host_id: &str, rule_id: &str) -> Result<bool> {
        let key = TunnelKey {
            host_id: host_id.trim().to_string(),
            rule_id: rule_id.trim().to_string(),
        };
        let removed = {
            let mut reg = self.inner.registry.lock().await;
            let next_gen = self.inner.next_gen.fetch_add(1, Ordering::Relaxed);
            reg.key_generations.insert(key.clone(), next_gen);
            reg.entries.remove(&key)
        };
        match removed {
            Some(entry) => {
                if let Some(backend) = entry.backend {
                    backend.stop().await;
                }
                Ok(true)
            }
            None => Ok(false),
        }
    }

    /// 停止指定主机的全部端口转发规则（递增该主机停止纪元以拦截在途启动），返回实际停止的条数。
    pub async fn stop_for_host(&self, host_id: &str) -> usize {
        let target_host = host_id.trim();
        let drained: Vec<ActiveTunnelEntry> = {
            let mut reg = self.inner.registry.lock().await;
            let epoch = reg.host_epochs.entry(target_host.to_string()).or_insert(0);
            *epoch = epoch.wrapping_add(1);
            let keys: Vec<TunnelKey> = reg
                .entries
                .keys()
                .filter(|k| k.host_id == target_host)
                .cloned()
                .collect();
            let mut out = Vec::with_capacity(keys.len());
            for k in keys {
                if let Some(entry) = reg.entries.remove(&k) {
                    out.push(entry);
                }
            }
            out
        };
        let count = drained.len();
        for entry in drained {
            if let Some(backend) = entry.backend {
                backend.stop().await;
            }
        }
        count
    }

    /// 停止全部主机的所有端口转发规则（递增全局停止纪元以拦截在途启动，供 `HostManager::shutdown_all` 调用）。
    pub async fn stop_all(&self) {
        let drained: Vec<ActiveTunnelEntry> = {
            let mut reg = self.inner.registry.lock().await;
            reg.global_stop_epoch = reg.global_stop_epoch.wrapping_add(1);
            for epoch in reg.host_epochs.values_mut() {
                *epoch = epoch.wrapping_add(1);
            }
            reg.entries.drain().map(|(_, v)| v).collect()
        };
        for entry in drained {
            if let Some(backend) = entry.backend {
                backend.stop().await;
            }
        }
    }

    /// 查询指定主机的全部端口转发状态列表（刷新 SSH ControlMaster 存活态并按 `rule_id` 稳定排序）。
    pub async fn list_for_host(&self, host_id: &str) -> Vec<ActiveForwardDto> {
        let target_host = host_id.trim();
        let mut reg = self.inner.registry.lock().await;
        refresh_control_master_liveness_locked(&mut reg, Some(target_host));
        let mut list: Vec<ActiveForwardDto> = reg
            .entries
            .iter()
            .filter(|(k, _)| k.host_id == target_host)
            .map(|(_, v)| v.dto.clone())
            .collect();
        list.sort_by(|a, b| a.rule_id.cmp(&b.rule_id));
        list
    }

    /// 查询全部主机的所有端口转发状态列表（刷新 SSH ControlMaster 存活态并按 `host_id`、`rule_id` 稳定排序）。
    pub async fn list_all(&self) -> Vec<ActiveForwardDto> {
        let mut reg = self.inner.registry.lock().await;
        refresh_control_master_liveness_locked(&mut reg, None);
        let mut list: Vec<ActiveForwardDto> =
            reg.entries.values().map(|v| v.dto.clone()).collect();
        list.sort_by(|a, b| a.host_id.cmp(&b.host_id).then_with(|| a.rule_id.cmp(&b.rule_id)));
        list
    }

    /// 主机重连后自动重建全部 `auto_restore == true` 的端口转发规则。
    ///
    /// 单条规则失败不会中断其余规则恢复，而是以 `PortForwardStatus::Error` 记录错误便于界面展示；
    /// 若恢复过程中主机再次被 `stop_for_host` / `stop_all` 停止，则立即中止恢复且不写入僵尸条目。
    pub async fn restore_for_host(
        &self,
        host_id: &str,
        rules: &[PortForwardRule],
        target: TunnelTarget,
    ) -> Vec<ActiveForwardDto> {
        let host_id_trimmed = host_id.trim();
        self.stop_for_host(host_id_trimmed).await;

        let (restore_global_epoch, restore_host_epoch) = {
            let reg = self.inner.registry.lock().await;
            (
                reg.global_stop_epoch,
                *reg.host_epochs.get(host_id_trimmed).unwrap_or(&0),
            )
        };

        let default_via = match &target {
            TunnelTarget::Ssh { .. } => TunnelVia::SshProcess,
            TunnelTarget::Wss { .. } => TunnelVia::Wss,
        };

        let mut results = Vec::new();
        for rule in rules.iter().filter(|r| r.auto_restore) {
            {
                let reg = self.inner.registry.lock().await;
                if reg.global_stop_epoch != restore_global_epoch
                    || *reg.host_epochs.get(host_id_trimmed).unwrap_or(&0) != restore_host_epoch
                {
                    break;
                }
            }
            match self
                .start_forward(host_id_trimmed, rule.clone(), None, target.clone())
                .await
            {
                Ok(dto) => results.push(dto),
                Err(err) => {
                    let mut reg = self.inner.registry.lock().await;
                    if reg.global_stop_epoch != restore_global_epoch
                        || *reg.host_epochs.get(host_id_trimmed).unwrap_or(&0) != restore_host_epoch
                    {
                        break;
                    }
                    let err_dto = ActiveForwardDto {
                        rule_id: rule.id.clone(),
                        host_id: host_id_trimmed.to_string(),
                        remote_host: DEFAULT_REMOTE_LOOPBACK_HOST.to_string(),
                        remote_port: rule.remote_port,
                        local_port: rule.local_port,
                        status: PortForwardStatus::Error,
                        error: Some(err.to_string()),
                        auto_restore: rule.auto_restore,
                        via: default_via,
                    };
                    let key = TunnelKey {
                        host_id: host_id_trimmed.to_string(),
                        rule_id: rule.id.clone(),
                    };
                    let generation = self.inner.next_gen.fetch_add(1, Ordering::Relaxed);
                    reg.key_generations.insert(key.clone(), generation);
                    reg.entries.insert(
                        key,
                        ActiveTunnelEntry {
                            generation,
                            dto: err_dto.clone(),
                            backend: None,
                        },
                    );
                    results.push(err_dto);
                }
            }
        }
        results
    }

    async fn update_entry_status(
        &self,
        key: &TunnelKey,
        expected_gen: u64,
        status: PortForwardStatus,
        error: Option<String>,
    ) {
        let mut reg = self.inner.registry.lock().await;
        if let Some(entry) = reg.entries.get_mut(key) {
            if entry.generation == expected_gen {
                entry.dto.status = status;
                entry.dto.error = error;
            }
        }
    }

    async fn launch_ssh_tunnel(
        &self,
        key: &TunnelKey,
        generation: u64,
        host: &HostRecord,
        data_dir: &Path,
        rule: &PortForwardRule,
        remote_host: &str,
    ) -> Result<(ActiveForwardDto, ActiveTunnelBackend)> {
        let mut chosen_port = allocate_local_port_with_fallback(rule.local_port)?;

        // 1. Unix 上优先检测并使用存活的 ControlMaster（`ssh -S <sock> -O forward`）
        #[cfg(unix)]
        {
            if let Some((sock_path, destination)) =
                detect_live_control_master(host, data_dir).await
            {
                for attempt in 0..2 {
                    let forward_spec =
                        format_ssh_local_forward_spec(chosen_port, remote_host, rule.remote_port)?;
                    match run_ssh_control_forward(&sock_path, &forward_spec, &destination).await {
                        Ok(()) => {
                            let dto = ActiveForwardDto {
                                rule_id: key.rule_id.clone(),
                                host_id: key.host_id.clone(),
                                remote_host: remote_host.to_string(),
                                remote_port: rule.remote_port,
                                local_port: chosen_port,
                                status: PortForwardStatus::Active,
                                error: None,
                                auto_restore: rule.auto_restore,
                                via: TunnelVia::SshControlMaster,
                            };
                            let backend = ActiveTunnelBackend::SshControlMaster {
                                sock_path,
                                destination,
                                forward_spec,
                            };
                            return Ok((dto, backend));
                        }
                        Err(err_msg) if attempt == 0 && is_port_conflict_stderr(&err_msg) => {
                            chosen_port = allocate_local_port_with_fallback(0)?;
                            continue;
                        }
                        Err(_) => {
                            // ControlMaster 转发失败时自动回退至独立受控 `ssh -N -L` 子进程
                            break;
                        }
                    }
                }
            }
        }

        // 2. Windows 或 ControlMaster 不可用时拉起受控 `ssh -N -T -o ExitOnForwardFailure=yes -L ...`
        for attempt in 0..2 {
            let forward_spec =
                format_ssh_local_forward_spec(chosen_port, remote_host, rule.remote_port)?;
            let args = build_ssh_standalone_forward_args(host, data_dir, &forward_spec)?;

            let mut cmd = Command::new("ssh");
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            #[cfg(windows)]
            cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW);

            let mut child = cmd
                .spawn()
                .with_context(|| format!("拉起 SSH 端口转发子进程失败（{}）", host.display_address()))?;

            // 立即后台排空 stderr 防止 -v/-vvv 调试输出写满管道导致 ssh 阻塞
            let stderr_state = child.stderr.take().map(spawn_stderr_drain);

            // 就绪轮询窗口（最长 2000ms，每 50ms 探测进程提前退出或本地监听端口实际绑定就绪）
            let ready_deadline =
                tokio::time::Instant::now() + Duration::from_millis(SSH_SPAWN_READY_TIMEOUT_MS);
            let mut early_exit = None;
            loop {
                if let Ok(Some(exit_status)) = child.try_wait() {
                    early_exit = Some(exit_status);
                    break;
                }
                if is_local_port_bound_on_loopback(chosen_port) {
                    break;
                }
                let now = tokio::time::Instant::now();
                if now >= ready_deadline {
                    if let Ok(Some(exit_status)) = child.try_wait() {
                        early_exit = Some(exit_status);
                    }
                    break;
                }
                let step = Duration::from_millis(SSH_SPAWN_POLL_INTERVAL_MS)
                    .min(ready_deadline - now);
                tokio::time::sleep(step).await;
            }

            if let Some(exit_status) = early_exit {
                let stderr_text = if let Some((buf, drain_task)) = stderr_state {
                    let _ = tokio::time::timeout(Duration::from_millis(150), drain_task).await;
                    read_stderr_tail(&buf)
                } else {
                    String::new()
                };
                if attempt == 0 && is_port_conflict_stderr(&stderr_text) {
                    chosen_port = allocate_local_port_with_fallback(0)?;
                    continue;
                }
                let detail = if stderr_text.is_empty() {
                    format!("退出码 {:?}", exit_status.code())
                } else {
                    stderr_text
                };
                bail!("SSH 端口转发启动失败（{forward_spec}）：{detail}");
            }

            let (stop_tx, mut stop_rx) = watch::channel(false);
            let mgr = self.clone();
            let key_clone = key.clone();
            let supervisor = tokio::spawn(async move {
                let (stderr_buf, mut stderr_task) = match stderr_state {
                    Some((b, t)) => (Some(b), Some(t)),
                    None => (None, None),
                };
                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            let _ = child.start_kill();
                            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                        }
                    }
                    wait_res = child.wait() => {
                        if let Some(task) = stderr_task.take() {
                            let _ = tokio::time::timeout(Duration::from_millis(200), task).await;
                        }
                        let stderr_str = stderr_buf
                            .as_ref()
                            .map(read_stderr_tail)
                            .unwrap_or_default();
                        let msg = match wait_res {
                            Ok(st) if !stderr_str.is_empty() => {
                                format!("SSH 转发子进程已退出（{st}）：{stderr_str}")
                            }
                            Ok(st) => format!("SSH 转发子进程意外退出（{st}）"),
                            Err(e) => format!("等待 SSH 转发子进程失败: {e}"),
                        };
                        mgr.update_entry_status(
                            &key_clone,
                            generation,
                            PortForwardStatus::Error,
                            Some(msg),
                        )
                        .await;
                    }
                }
                if let Some(task) = stderr_task {
                    task.abort();
                }
            });

            let dto = ActiveForwardDto {
                rule_id: key.rule_id.clone(),
                host_id: key.host_id.clone(),
                remote_host: remote_host.to_string(),
                remote_port: rule.remote_port,
                local_port: chosen_port,
                status: PortForwardStatus::Active,
                error: None,
                auto_restore: rule.auto_restore,
                via: TunnelVia::SshProcess,
            };
            let backend = ActiveTunnelBackend::SshProcess {
                stop_tx,
                supervisor,
            };
            return Ok((dto, backend));
        }

        bail!("SSH 端口转发在重试分配空闲端口后仍启动失败")
    }

    async fn launch_wss_tunnel(
        &self,
        key: &TunnelKey,
        generation: u64,
        bridge: WssTunnelBridge,
        rule: &PortForwardRule,
        remote_host: &str,
    ) -> Result<(ActiveForwardDto, ActiveTunnelBackend)> {
        if bridge.is_closed() {
            bail!("底层 WSS 会话已断开，无法启动 WSS 端口转发");
        }

        let (listener, actual_local_port) =
            bind_local_listener_with_fallback(rule.local_port).await?;
        let (stop_tx, mut stop_rx) = watch::channel(false);

        let mgr = self.clone();
        let key_clone = key.clone();
        let remote_host_owned = remote_host.to_string();
        let remote_port = rule.remote_port;

        let accept_task = tokio::spawn(async move {
            let mut conn_closed_rx = bridge.subscribe_closed();
            let mut active_conns: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();

            loop {
                if *stop_rx.borrow() {
                    break;
                }
                if *conn_closed_rx.borrow() {
                    mgr.update_entry_status(
                        &key_clone,
                        generation,
                        PortForwardStatus::Reconnecting,
                        Some("底层 WSS 连接已断开，等待主机重连后恢复转发".to_string()),
                    )
                    .await;
                    break;
                }
                tokio::select! {
                    biased;
                    changed = stop_rx.changed() => {
                        if changed.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                    changed = conn_closed_rx.changed() => {
                        if changed.is_err() || *conn_closed_rx.borrow() {
                            mgr.update_entry_status(
                                &key_clone,
                                generation,
                                PortForwardStatus::Reconnecting,
                                Some("底层 WSS 连接已断开，等待主机重连后恢复转发".to_string()),
                            )
                            .await;
                            break;
                        }
                    }
                    // 优先于 listener.accept() 回收已结束的单连接转发任务，避免突发短连接洪峰导致回收饥饿
                    Some(_) = active_conns.join_next(), if !active_conns.is_empty() => {}
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((tcp_stream, _peer)) => {
                                let _ = tcp_stream.set_nodelay(true);
                                let b = bridge.clone();
                                let host = remote_host_owned.clone();
                                let rule_stop = stop_rx.clone();
                                active_conns.spawn(async move {
                                    pump_local_tcp_over_wss(
                                        tcp_stream,
                                        b,
                                        host,
                                        remote_port,
                                        rule_stop,
                                    )
                                    .await;
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }

            // 停止监听并优雅中止全部仍在运行的单连接转发子任务
            drop(listener);
            active_conns.abort_all();
            while active_conns.join_next().await.is_some() {}
        });

        let dto = ActiveForwardDto {
            rule_id: key.rule_id.clone(),
            host_id: key.host_id.clone(),
            remote_host: remote_host.to_string(),
            remote_port: rule.remote_port,
            local_port: actual_local_port,
            status: PortForwardStatus::Active,
            error: None,
            auto_restore: rule.auto_restore,
            via: TunnelVia::Wss,
        };
        let backend = ActiveTunnelBackend::Wss {
            stop_tx,
            accept_task,
        };
        Ok((dto, backend))
    }
}

/// 在单条本地 TCP 连接与一条 WSS 二进制隧道流之间执行全双工字节转发。
async fn pump_local_tcp_over_wss(
    tcp_stream: TcpStream,
    bridge: WssTunnelBridge,
    remote_host: String,
    remote_port: u16,
    mut rule_stop_rx: watch::Receiver<bool>,
) {
    let mut conn_closed_rx = bridge.subscribe_closed();
    // 订阅后立即直检，消除 check-then-subscribe TOCTOU
    if *rule_stop_rx.borrow() || *conn_closed_rx.borrow() {
        return;
    }

    let stream = tokio::select! {
        biased;
        changed = rule_stop_rx.changed() => {
            if changed.is_err() || *rule_stop_rx.borrow() {
                return;
            }
            return;
        }
        changed = conn_closed_rx.changed() => {
            if changed.is_err() || *conn_closed_rx.borrow() {
                return;
            }
            return;
        }
        res = bridge.open_stream(&remote_host, remote_port) => match res {
            Ok(s) => s,
            Err(_) => return,
        }
    };

    let (mut tunnel_reader, mut tunnel_writer) = stream.split();
    let (mut tcp_read, mut tcp_write) = tcp_stream.into_split();

    let mut read_buf = vec![0u8; TUNNEL_MAX_CHUNK_BYTES];
    let mut local_eof = false;
    let mut remote_closed = false;

    loop {
        if *rule_stop_rx.borrow() || *conn_closed_rx.borrow() {
            break;
        }

        tokio::select! {
            biased;
            changed = rule_stop_rx.changed() => {
                if changed.is_err() || *rule_stop_rx.borrow() {
                    break;
                }
            }
            changed = conn_closed_rx.changed() => {
                if changed.is_err() || *conn_closed_rx.borrow() {
                    break;
                }
            }
            chunk = tunnel_reader.recv_chunk() => {
                match chunk {
                    Some(data) => {
                        if tcp_write.write_all(&data).await.is_err() {
                            break;
                        }
                    }
                    None => {
                        remote_closed = true;
                        let _ = tcp_write.shutdown().await;
                        break;
                    }
                }
            }
            read_res = tcp_read.read(&mut read_buf), if !local_eof => {
                match read_res {
                    Ok(0) => {
                        // 本地客户端半关闭写方向：发送 TunnelFrame::HalfClose（透传 FIN 到远端回环服务），
                        // 绝不强行定时关闭读方向，保持持续接收远端完整响应直到服务端自然 EOF 发 Close。
                        local_eof = true;
                        if tunnel_writer.half_close().await.is_err() {
                            break;
                        }
                    }
                    Ok(n) => {
                        if tunnel_writer.send_chunk(&read_buf[..n]).await.is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }
    }

    if remote_closed {
        tunnel_writer.mark_remote_closed().await;
    } else {
        tunnel_writer.close_gracefully().await;
    }
}

#[cfg(unix)]
async fn detect_live_control_master(
    host: &HostRecord,
    data_dir: &Path,
) -> Option<(PathBuf, String)> {
    let sock = control_socket_path(data_dir, &host.id);
    if !is_control_socket_alive(&sock) {
        return None;
    }
    let destination = ssh_destination(host).ok()?;
    let mut cmd = Command::new("ssh");
    cmd.arg("-S")
        .arg(&sock)
        .args(["-O", "check", "--"])
        .arg(&destination)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let status = tokio::time::timeout(
        Duration::from_secs(SSH_CONTROL_CHECK_TIMEOUT_SECS),
        cmd.status(),
    )
    .await
    .ok()?
    .ok()?;
    if status.success() {
        Some((sock, destination))
    } else {
        None
    }
}

#[cfg(unix)]
async fn run_ssh_control_forward(
    sock_path: &Path,
    forward_spec: &str,
    destination: &str,
) -> std::result::Result<(), String> {
    let mut cmd = Command::new("ssh");
    cmd.args(build_ssh_control_cmd_args(
        sock_path,
        "forward",
        forward_spec,
        destination,
    ))
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let output = tokio::time::timeout(
        Duration::from_secs(SSH_CONTROL_FORWARD_TIMEOUT_SECS),
        cmd.output(),
    )
    .await
    .map_err(|_| "SSH ControlMaster 端口转发超时".to_string())?
    .map_err(|e| format!("执行 ssh -O forward 失败: {e}"))?;

    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use zf_workbench::remote_listener::{
        AccessScope, RemoteAccessConfigureInput,
    };
    use zf_workbench::WorkbenchBackend;

    use crate::model::PairingUri;
    use crate::wss_client::{connect_wss_session, pair_with_remote};

    fn make_rule(id: &str, remote_port: u16, local_port: u16, auto_restore: bool) -> PortForwardRule {
        PortForwardRule {
            id: id.to_string(),
            remote_port,
            local_port,
            label: Some(format!("Rule {id}")),
            auto_restore,
            created_at: None,
        }
    }

    #[test]
    fn forward_target_enforces_loopback_only_and_formats_ssh_spec() {
        assert_eq!(
            format_ssh_local_forward_spec(18080, "127.0.0.1", 5173).unwrap(),
            "127.0.0.1:18080:127.0.0.1:5173"
        );
        assert_eq!(
            format_ssh_local_forward_spec(18081, "localhost", 3000).unwrap(),
            "127.0.0.1:18081:localhost:3000"
        );
        assert_eq!(
            format_ssh_local_forward_spec(18082, "::1", 8080).unwrap(),
            "127.0.0.1:18082:[::1]:8080"
        );

        // 非回环目标必须被 PORT_FORWARD_DENIED 拦截
        for bad in ["192.168.1.5", "10.0.0.2", "127.0.0.2", "example.com"] {
            let err = validate_forward_target(Some(bad), 80).unwrap_err();
            assert!(
                err.to_string().contains(ERR_PORT_FORWARD_DENIED),
                "非回环目标 `{bad}` 必须返回 PORT_FORWARD_DENIED: {err}"
            );
        }
        assert!(validate_forward_target(Some("127.0.0.1"), 0).is_err());
    }

    #[test]
    fn standalone_ssh_forward_args_strip_control_master_and_preserve_security_flags() {
        let mut host = HostRecord::sample_ssh("dev", "10.0.0.8");
        host.ssh_user = Some("alice".into());
        host.ssh_port = Some(2222);
        host.ssh_identity_file = Some("/home/alice/.ssh/id_ed25519".into());
        host.ssh_proxy_jump = Some("bastion.internal".into());

        let dir = tempfile::tempdir().unwrap();
        let args = build_ssh_standalone_forward_args(
            &host,
            dir.path(),
            "127.0.0.1:15173:127.0.0.1:5173",
        )
        .unwrap();

        assert!(args.contains(&"-N".to_string()));
        assert!(args.contains(&"-T".to_string()));
        assert!(args
            .windows(2)
            .any(|w| w == ["-o", "ExitOnForwardFailure=yes"]));
        assert!(args.windows(2).any(|w| w == ["-o", "ControlMaster=no"]));
        assert!(args.windows(2).any(|w| w == ["-o", "ControlPath=none"]));
        assert!(!args.iter().any(|a| a == "ControlMaster=auto"));
        assert!(!args.iter().any(|a| a.starts_with("ControlPersist=")));
        assert!(args
            .windows(2)
            .any(|w| w == ["-L", "127.0.0.1:15173:127.0.0.1:5173"]));
        assert!(args.windows(2).any(|w| w == ["--", "alice@10.0.0.8"]));

        #[cfg(unix)]
        {
            let ctl_fwd = build_ssh_control_cmd_args(
                Path::new("/tmp/zf-ctl.sock"),
                "forward",
                "127.0.0.1:15173:127.0.0.1:5173",
                "alice@10.0.0.8",
            );
            assert_eq!(
                ctl_fwd,
                vec![
                    "-S",
                    "/tmp/zf-ctl.sock",
                    "-O",
                    "forward",
                    "-L",
                    "127.0.0.1:15173:127.0.0.1:5173",
                    "--",
                    "alice@10.0.0.8"
                ]
            );
            let ctl_cancel = build_ssh_control_cmd_args(
                Path::new("/tmp/zf-ctl.sock"),
                "cancel",
                "127.0.0.1:15173:127.0.0.1:5173",
                "alice@10.0.0.8",
            );
            assert_eq!(ctl_cancel[3], "cancel");
        }
    }

    #[tokio::test]
    async fn local_port_allocation_handles_zero_and_occupied_port_fallback() {
        // 1. local_port == 0 自动分配非零空闲端口
        let (listener0, port0) = bind_local_listener_with_fallback(0).await.unwrap();
        assert!(port0 > 0);

        // 2. 当目标端口已被占用时，自动回退至新的空闲端口
        let (listener_fallback, port_fallback) =
            bind_local_listener_with_fallback(port0).await.unwrap();
        assert!(port_fallback > 0);
        assert_ne!(
            port_fallback, port0,
            "占用端口必须自动回退至其他可用空闲端口"
        );

        // 3. SSH 侧同步端口预选同样在冲突时自动回退
        let ssh_port = allocate_local_port_with_fallback(port0).unwrap();
        assert!(ssh_port > 0);
        assert_ne!(ssh_port, port0);

        drop(listener_fallback);
        drop(listener0);
    }

    #[tokio::test]
    async fn live_loopback_wss_tunnel_manager_echo_multichunk_conflict_and_restore() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("zf_home");
        let empty_builtins = dir.path().join("builtins");
        fs::create_dir_all(&empty_builtins).unwrap();

        let backend = Arc::new(
            WorkbenchBackend::boot(data_dir, empty_builtins)
                .await
                .unwrap(),
        );
        backend.bind_remote_listener_backend();

        let status = backend
            .remote_listener
            .configure(RemoteAccessConfigureInput {
                enabled: Some(true),
                bind_addr: Some("127.0.0.1".into()),
                port: Some(0),
                access_scope: Some(AccessScope::LoopbackOnly),
                host_name: Some("Tunnel-Test-Host".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        let listen_port = status.active_port.unwrap();
        let spki = status.spki_sha256.clone().unwrap();

        let pairing = backend
            .remote_listener
            .create_pairing(Some(300))
            .await
            .unwrap();
        let uri = PairingUri::parse(&pairing.uri).unwrap();
        let (paired, connected_addr) = pair_with_remote(&uri, "Tunnel-Client").await.unwrap();

        let now = chrono::Utc::now().to_rfc3339();
        let host = HostRecord {
            id: format!("pair:{}", status.instance_id),
            kind: HostKind::Paired,
            name: "Tunnel-Test-Host".into(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: None,
            wsl_user: None,
            pair_instance_id: Some(status.instance_id.clone()),
            pair_spki_sha256: Some(spki),
            pair_device_id: Some(paired.device_id.clone()),
            pair_addrs: vec![format!("127.0.0.1:{listen_port}")],
            pair_url: None,
            last_reachable_addr: Some(connected_addr),
            credential_ref: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
            port_forwards: Vec::new(),
            last_connected_at: None,
            created_at: now.clone(),
            updated_at: now,
        };

        let session = connect_wss_session(&host, &paired.device_token)
            .await
            .unwrap();
        let bridge = session.tunnel_bridge();

        // 启动真实的远端回环多连接 Echo 服务器（支持连续多块与半关闭写完读回显）
        let echo_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        let echo_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = echo_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16 * 1024];
                    loop {
                        match sock.read(&mut buf).await {
                            Ok(0) | Err(_) => {
                                let _ = sock.shutdown().await;
                                break;
                            }
                            Ok(n) => {
                                if sock.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });

        let tunnel_mgr = TunnelManager::new();

        // 1. 预先占用一个本地端口，验证 TunnelManager 自动分配空闲端口并启动转发
        let busy_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let busy_port = busy_listener.local_addr().unwrap().port();

        let rule1 = make_rule("rule-echo", echo_port, busy_port, true);
        let active = tunnel_mgr
            .start_wss_forward(&host.id, bridge.clone(), rule1.clone(), None)
            .await
            .unwrap();
        assert_eq!(active.host_id, host.id);
        assert_eq!(active.rule_id, "rule-echo");
        assert_eq!(active.remote_port, echo_port);
        assert_eq!(active.status, PortForwardStatus::Active);
        assert_eq!(active.via, TunnelVia::Wss);
        assert_ne!(
            active.local_port, busy_port,
            "本地端口冲突时应自动回退到可用空闲端口"
        );
        drop(busy_listener);

        // 2. 通过本地转发端口发送跨多个 32 KiB 帧的大载荷（128 KiB）并验证字节逐位一致
        let payload: Vec<u8> = (0..(128 * 1024usize)).map(|i| ((i * 31) % 251) as u8).collect();
        let payload_len = payload.len();
        let mut client_sock = TcpStream::connect(("127.0.0.1", active.local_port))
            .await
            .unwrap();
        let (mut cli_r, mut cli_w) = client_sock.split();
        let write_payload = payload.clone();
        let write_fut = async move {
            cli_w.write_all(&write_payload).await.unwrap();
            cli_w.flush().await.unwrap();
        };
        let read_fut = async move {
            let mut got = vec![0u8; payload_len];
            cli_r.read_exact(&mut got).await.unwrap();
            got
        };
        let ((), echoed) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(write_fut, read_fut)
        })
        .await
        .expect("128 KiB 多块双向隧道回显不应超时");
        assert_eq!(echoed, payload, "经 WSS 二进制隧道转发的多块字节必须完全一致");
        drop(client_sock);

        // 2b. 半关闭写完即 shutdown + read_to_end 验证回包零截断
        let half_payload: Vec<u8> = (0..(64 * 1024usize)).map(|i| ((i * 17 + 5) % 251) as u8).collect();
        let half_len = half_payload.len();
        let mut half_sock = TcpStream::connect(("127.0.0.1", active.local_port))
            .await
            .unwrap();
        let (mut hr, mut hw) = half_sock.split();
        let hp_write = half_payload.clone();
        let half_write_fut = async move {
            hw.write_all(&hp_write).await.unwrap();
            hw.shutdown().await.unwrap();
        };
        let half_read_fut = async move {
            let mut got = vec![0u8; half_len];
            hr.read_exact(&mut got).await.unwrap();
            got
        };
        let ((), half_echoed) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(half_write_fut, half_read_fut)
        })
        .await
        .expect("半关闭场景下 64 KiB 双向回显不应超时或被提前切断");
        assert_eq!(half_echoed, half_payload);
        drop(half_sock);

        // 2c. 4 条并发 TCP 客户端同时复用同一转发规则与同一 WSS 连接，验证数据不串台
        let mut concurrent_tasks = Vec::new();
        for idx in 0..4u8 {
            let port = active.local_port;
            concurrent_tasks.push(tokio::spawn(async move {
                let data: Vec<u8> = (0..16384usize)
                    .map(|i| (i as u8).wrapping_add(idx.wrapping_mul(37)))
                    .collect();
                let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
                let (mut r, mut w) = sock.split();
                let send_buf = data.clone();
                let expected_len = data.len();
                let ((), recv_buf) = tokio::join!(
                    async move {
                        w.write_all(&send_buf).await.unwrap();
                        w.flush().await.unwrap();
                    },
                    async move {
                        let mut out = vec![0u8; expected_len];
                        r.read_exact(&mut out).await.unwrap();
                        out
                    }
                );
                assert_eq!(recv_buf, data, "并发隧道流 #{idx} 字节必须完整且互不串台");
            }));
        }
        for t in concurrent_tasks {
            tokio::time::timeout(Duration::from_secs(10), t)
                .await
                .unwrap()
                .unwrap();
        }

        // 3. 验证禁止转发非回环地址
        let bad_rule = make_rule("rule-evil", 80, 0, false);
        let denied = tunnel_mgr
            .start_wss_forward(&host.id, bridge.clone(), bad_rule, Some("192.168.1.1"))
            .await
            .unwrap_err();
        assert!(denied.to_string().contains(ERR_PORT_FORWARD_DENIED));

        // 4. 停止转发后端口被立即释放且列表清空
        assert!(tunnel_mgr.stop_forward(&host.id, "rule-echo").await.unwrap());
        assert!(tunnel_mgr.list_for_host(&host.id).await.is_empty());
        let rebind_check = TcpListener::bind(("127.0.0.1", active.local_port)).await;
        assert!(rebind_check.is_ok(), "停止 WSS 转发后本地监听端口应立即释放");
        drop(rebind_check);

        // 5. 测试 restore_for_host 仅恢复 auto_restore == true 的规则并正常连通
        let rules = vec![
            make_rule("rule-auto", echo_port, 0, true),
            make_rule("rule-manual", echo_port, 0, false),
        ];
        let restored = tunnel_mgr
            .restore_for_host(
                &host.id,
                &rules,
                TunnelTarget::Wss {
                    bridge: bridge.clone(),
                },
            )
            .await;
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].rule_id, "rule-auto");
        assert_eq!(restored[0].status, PortForwardStatus::Active);

        let mut check_sock = TcpStream::connect(("127.0.0.1", restored[0].local_port))
            .await
            .unwrap();
        check_sock.write_all(b"restored-ping").await.unwrap();
        let mut back = [0u8; 13];
        tokio::time::timeout(Duration::from_secs(5), check_sock.read_exact(&mut back))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&back, b"restored-ping");
        drop(check_sock);

        // 6. 模拟服务端吊销设备（4401 TOKEN_REVOKED）导致底层 WSS 断开：
        // 规则状态应自动转为 Reconnecting，且底层隧道流表彻底清空零泄漏
        let _ = backend
            .remote_listener
            .revoke_device(&paired.device_id)
            .await
            .unwrap();
        let mut saw_reconnecting = false;
        for _ in 0..40 {
            let list = tunnel_mgr.list_for_host(&host.id).await;
            if list.len() == 1 && list[0].status == PortForwardStatus::Reconnecting {
                saw_reconnecting = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            saw_reconnecting,
            "底层 WSS 因吊销断开后，活跃 WSS 转发规则应自动切换为 Reconnecting 状态"
        );
        assert_eq!(
            bridge.active_stream_count().await,
            0,
            "底层 WSS 断开后所有活跃隧道流必须全部清空零泄漏"
        );

        // 7. stop_for_host 清理全部规则
        assert_eq!(tunnel_mgr.stop_for_host(&host.id).await, 1);
        assert!(tunnel_mgr.list_all().await.is_empty());

        session.close();
        echo_task.abort();
        backend.shutdown_shared().await;
    }

    async fn boot_paired_wss_for_tunnel_test() -> (
        tempfile::TempDir,
        Arc<WorkbenchBackend>,
        HostRecord,
        crate::wss_client::WssSessionHandle,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("zf_home");
        let empty_builtins = dir.path().join("builtins");
        fs::create_dir_all(&empty_builtins).unwrap();

        let backend = Arc::new(
            WorkbenchBackend::boot(data_dir, empty_builtins)
                .await
                .unwrap(),
        );
        backend.bind_remote_listener_backend();

        let status = backend
            .remote_listener
            .configure(RemoteAccessConfigureInput {
                enabled: Some(true),
                bind_addr: Some("127.0.0.1".into()),
                port: Some(0),
                access_scope: Some(AccessScope::LoopbackOnly),
                host_name: Some("Tunnel-Reg-Host".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        let listen_port = status.active_port.unwrap();
        let spki = status.spki_sha256.clone().unwrap();

        let pairing = backend
            .remote_listener
            .create_pairing(Some(300))
            .await
            .unwrap();
        let uri = PairingUri::parse(&pairing.uri).unwrap();
        let (paired, connected_addr) = pair_with_remote(&uri, "Tunnel-Reg-Client").await.unwrap();

        let now = chrono::Utc::now().to_rfc3339();
        let host = HostRecord {
            id: format!("pair:{}", status.instance_id),
            kind: HostKind::Paired,
            name: "Tunnel-Reg-Host".into(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: None,
            wsl_user: None,
            pair_instance_id: Some(status.instance_id),
            pair_spki_sha256: Some(spki),
            pair_device_id: Some(paired.device_id),
            pair_addrs: vec![format!("127.0.0.1:{listen_port}")],
            pair_url: None,
            last_reachable_addr: Some(connected_addr),
            credential_ref: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
            port_forwards: Vec::new(),
            last_connected_at: None,
            created_at: now.clone(),
            updated_at: now,
        };
        let session = connect_wss_session(&host, &paired.device_token)
            .await
            .unwrap();
        (dir, backend, host, session)
    }

    #[tokio::test]
    async fn live_loopback_wss_half_close_delivers_slow_response_after_2_5s() {
        let (_dir, backend, host, session) = boot_paired_wss_for_tunnel_test().await;
        let bridge = session.tunnel_bridge();

        // 慢速回环服务端：完整读取客户端请求直到收到客户端 FIN（依赖 TunnelFrame::HalfClose 透传），
        // 随后故意延迟 2.5 秒再写回 48 KiB 响应并关闭连接，验证绝不会在 2 秒被误杀。
        let slow_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let slow_port = slow_listener.local_addr().unwrap().port();
        let expected_reply: Vec<u8> = (0..(48 * 1024usize)).map(|i| ((i * 29 + 7) % 251) as u8).collect();
        let reply_for_srv = expected_reply.clone();
        let srv_task = tokio::spawn(async move {
            let (mut sock, _) = slow_listener.accept().await.unwrap();
            let mut req_bytes = Vec::new();
            sock.read_to_end(&mut req_bytes).await.unwrap();
            assert_eq!(req_bytes, b"slow-query-with-fin");
            tokio::time::sleep(Duration::from_millis(2500)).await;
            sock.write_all(&reply_for_srv).await.unwrap();
            sock.shutdown().await.unwrap();
        });

        let tunnel_mgr = TunnelManager::new();
        let active = tunnel_mgr
            .start_wss_forward(
                &host.id,
                bridge,
                make_rule("rule-slow-half-close", slow_port, 0, true),
                None,
            )
            .await
            .unwrap();

        let mut client = TcpStream::connect(("127.0.0.1", active.local_port))
            .await
            .unwrap();
        client.write_all(b"slow-query-with-fin").await.unwrap();
        client.shutdown().await.unwrap();

        let mut got = Vec::new();
        tokio::time::timeout(Duration::from_secs(8), client.read_to_end(&mut got))
            .await
            .expect("等待 2.5s 慢速回环响应不应超时")
            .unwrap();
        assert_eq!(
            got, expected_reply,
            "半关闭后延迟 2.5s 才返回的慢速响应必须完整无截断送达"
        );

        let _ = srv_task.await;
        tunnel_mgr.stop_all().await;
        session.close();
        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn concurrent_start_forward_cancelled_by_stop_for_host_leaves_no_zombie() {
        let (_dir, backend, host, session) = boot_paired_wss_for_tunnel_test().await;
        let bridge = session.tunnel_bridge();
        let tunnel_mgr = TunnelManager::new();

        let (launched_tx, launched_rx) = tokio::sync::oneshot::channel::<u16>();
        let (proceed_tx, proceed_rx) = tokio::sync::oneshot::channel::<()>();

        let mgr_for_start = tunnel_mgr.clone();
        let host_id = host.id.clone();
        let bridge_for_start = bridge.clone();
        let start_handle = tokio::spawn(async move {
            mgr_for_start
                .start_forward_inner(
                    &host_id,
                    make_rule("rule-race", 5173, 0, true),
                    None,
                    TunnelTarget::Wss {
                        bridge: bridge_for_start,
                    },
                    Some((launched_tx, proceed_rx)),
                )
                .await
        });

        // 等到 start_forward 已在锁外绑定端口并即将提交前，并发执行 stop_for_host
        let bound_port = launched_rx.await.unwrap();
        assert!(is_local_port_bound_on_loopback(bound_port));

        let stopped = tunnel_mgr.stop_for_host(&host.id).await;
        assert_eq!(stopped, 0);

        // 放行 start_forward 进入提交阶段：必须检测到 host_epoch 变更而自毁并报错，绝不复活僵尸转发
        let _ = proceed_tx.send(());
        let start_res = start_handle.await.unwrap();
        assert!(
            start_res.is_err(),
            "被并发 stop_for_host 中断的在途 start_forward 必须返回取消错误"
        );
        assert!(
            tunnel_mgr.list_for_host(&host.id).await.is_empty(),
            "stop_for_host 之后绝不可残留僵尸转发条目"
        );
        assert!(
            !is_local_port_bound_on_loopback(bound_port),
            "被取消的在途转发必须立即释放刚绑定的本地端口 {bound_port}"
        );

        session.close();
        backend.shutdown_shared().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ssh_control_master_liveness_marks_entry_stopped_when_socket_disappears() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("ctl.sock");
        let unix_listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();

        let tunnel_mgr = TunnelManager::new();
        let key = TunnelKey {
            host_id: "ssh:demo".to_string(),
            rule_id: "r1".to_string(),
        };
        let dto = ActiveForwardDto {
            rule_id: "r1".to_string(),
            host_id: "ssh:demo".to_string(),
            remote_host: "127.0.0.1".to_string(),
            remote_port: 5173,
            local_port: 15173,
            status: PortForwardStatus::Active,
            error: None,
            auto_restore: true,
            via: TunnelVia::SshControlMaster,
        };
        {
            let mut reg = tunnel_mgr.inner.registry.lock().await;
            reg.entries.insert(
                key,
                ActiveTunnelEntry {
                    generation: 1,
                    dto,
                    backend: Some(ActiveTunnelBackend::SshControlMaster {
                        sock_path: sock_path.clone(),
                        destination: "alice@10.0.0.1".to_string(),
                        forward_spec: "127.0.0.1:15173:127.0.0.1:5173".to_string(),
                    }),
                },
            );
        }

        // ControlMaster 套接字存在时回报 Active
        let alive_list = tunnel_mgr.list_for_host("ssh:demo").await;
        assert_eq!(alive_list.len(), 1);
        assert_eq!(alive_list[0].status, PortForwardStatus::Active);

        // 移除 ControlMaster 套接字后，list_for_host 必须如实降级为 Stopped 而非继续谎报 Active
        drop(unix_listener);
        fs::remove_file(&sock_path).unwrap();

        let dead_list = tunnel_mgr.list_for_host("ssh:demo").await;
        assert_eq!(dead_list.len(), 1);
        assert_eq!(dead_list[0].status, PortForwardStatus::Stopped);
        assert!(dead_list[0].error.is_some());
    }

    #[test]
    fn local_port_bound_probe_reflects_listener_lifecycle() {
        let listener = StdTcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(is_local_port_bound_on_loopback(port));
        drop(listener);
        assert!(!is_local_port_bound_on_loopback(port));
    }
}

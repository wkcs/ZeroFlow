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
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;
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
/// 独立 `ssh -N -L` 进程启动即时健康检查窗口（毫秒）。
const SSH_SPAWN_HEALTH_WINDOW_MS: u64 = 180;
/// WSS 隧道中本地写半关闭（EOF）后等待远端回包静默自动收尾的宽限时长（秒）。
const WSS_HALF_CLOSE_IDLE_GRACE_SECS: u64 = 2;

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

struct TunnelManagerInner {
    next_gen: AtomicU64,
    entries: AsyncMutex<HashMap<TunnelKey, ActiveTunnelEntry>>,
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

impl TunnelManager {
    /// 创建空的端口转发管理器实例。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(TunnelManagerInner {
                next_gen: AtomicU64::new(1),
                entries: AsyncMutex::new(HashMap::new()),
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
    pub async fn start_forward(
        &self,
        host_id: &str,
        rule: PortForwardRule,
        remote_host: Option<&str>,
        target: TunnelTarget,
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

        // 若已有同规则活跃转发，先锁外干净停掉旧实例避免端口冲突与泄漏
        let previous = self.inner.entries.lock().await.remove(&key);
        if let Some(prev) = previous {
            if let Some(backend) = prev.backend {
                backend.stop().await;
            }
        }

        let generation = self.inner.next_gen.fetch_add(1, Ordering::Relaxed);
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

        let replaced = {
            let mut guard = self.inner.entries.lock().await;
            guard.insert(
                key,
                ActiveTunnelEntry {
                    generation,
                    dto: dto.clone(),
                    backend: Some(backend),
                },
            )
        };
        if let Some(old) = replaced {
            if let Some(old_backend) = old.backend {
                old_backend.stop().await;
            }
        }

        Ok(dto)
    }

    /// 停止指定主机的单条端口转发规则（幂等：不存在时返回 `Ok(false)`）。
    pub async fn stop_forward(&self, host_id: &str, rule_id: &str) -> Result<bool> {
        let key = TunnelKey {
            host_id: host_id.trim().to_string(),
            rule_id: rule_id.trim().to_string(),
        };
        let removed = self.inner.entries.lock().await.remove(&key);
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

    /// 停止指定主机的全部端口转发规则，返回实际停止的条数。
    pub async fn stop_for_host(&self, host_id: &str) -> usize {
        let target_host = host_id.trim();
        let drained: Vec<ActiveTunnelEntry> = {
            let mut guard = self.inner.entries.lock().await;
            let keys: Vec<TunnelKey> = guard
                .keys()
                .filter(|k| k.host_id == target_host)
                .cloned()
                .collect();
            let mut out = Vec::with_capacity(keys.len());
            for k in keys {
                if let Some(entry) = guard.remove(&k) {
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

    /// 停止全部主机的所有端口转发规则（供 `HostManager::shutdown_all` 调用）。
    pub async fn stop_all(&self) {
        let drained: Vec<ActiveTunnelEntry> = {
            let mut guard = self.inner.entries.lock().await;
            guard.drain().map(|(_, v)| v).collect()
        };
        for entry in drained {
            if let Some(backend) = entry.backend {
                backend.stop().await;
            }
        }
    }

    /// 查询指定主机的全部端口转发状态列表（按 `rule_id` 稳定排序）。
    pub async fn list_for_host(&self, host_id: &str) -> Vec<ActiveForwardDto> {
        let target_host = host_id.trim();
        let mut list: Vec<ActiveForwardDto> = self
            .inner
            .entries
            .lock()
            .await
            .iter()
            .filter(|(k, _)| k.host_id == target_host)
            .map(|(_, v)| v.dto.clone())
            .collect();
        list.sort_by(|a, b| a.rule_id.cmp(&b.rule_id));
        list
    }

    /// 查询全部主机的所有端口转发状态列表（按 `host_id`、`rule_id` 稳定排序）。
    pub async fn list_all(&self) -> Vec<ActiveForwardDto> {
        let mut list: Vec<ActiveForwardDto> = self
            .inner
            .entries
            .lock()
            .await
            .values()
            .map(|v| v.dto.clone())
            .collect();
        list.sort_by(|a, b| a.host_id.cmp(&b.host_id).then_with(|| a.rule_id.cmp(&b.rule_id)));
        list
    }

    /// 主机重连后自动重建全部 `auto_restore == true` 的端口转发规则。
    ///
    /// 单条规则失败不会中断其余规则恢复，而是以 `PortForwardStatus::Error` 记录错误便于界面展示。
    pub async fn restore_for_host(
        &self,
        host_id: &str,
        rules: &[PortForwardRule],
        target: TunnelTarget,
    ) -> Vec<ActiveForwardDto> {
        self.stop_for_host(host_id).await;

        let default_via = match &target {
            TunnelTarget::Ssh { .. } => TunnelVia::SshProcess,
            TunnelTarget::Wss { .. } => TunnelVia::Wss,
        };

        let mut results = Vec::new();
        for rule in rules.iter().filter(|r| r.auto_restore) {
            match self
                .start_forward(host_id, rule.clone(), None, target.clone())
                .await
            {
                Ok(dto) => results.push(dto),
                Err(err) => {
                    let err_dto = ActiveForwardDto {
                        rule_id: rule.id.clone(),
                        host_id: host_id.trim().to_string(),
                        remote_host: DEFAULT_REMOTE_LOOPBACK_HOST.to_string(),
                        remote_port: rule.remote_port,
                        local_port: rule.local_port,
                        status: PortForwardStatus::Error,
                        error: Some(err.to_string()),
                        auto_restore: rule.auto_restore,
                        via: default_via,
                    };
                    let key = TunnelKey {
                        host_id: host_id.trim().to_string(),
                        rule_id: rule.id.clone(),
                    };
                    let generation = self.inner.next_gen.fetch_add(1, Ordering::Relaxed);
                    self.inner.entries.lock().await.insert(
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
        let mut guard = self.inner.entries.lock().await;
        if let Some(entry) = guard.get_mut(key) {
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

            // 短窗口即时健康核验：捕获立刻失败的参数/认证/端口占用错误
            tokio::time::sleep(Duration::from_millis(SSH_SPAWN_HEALTH_WINDOW_MS)).await;
            if let Ok(Some(exit_status)) = child.try_wait() {
                let mut stderr_buf = Vec::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = tokio::time::timeout(
                        Duration::from_secs(1),
                        stderr.read_to_end(&mut stderr_buf),
                    )
                    .await;
                }
                let stderr_text = String::from_utf8_lossy(&stderr_buf).trim().to_string();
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
                let mut stderr = child.stderr.take();
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        let _ = child.start_kill();
                        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
                    }
                    wait_res = child.wait() => {
                        let mut err_buf = Vec::new();
                        if let Some(ref mut s) = stderr {
                            let _ = tokio::time::timeout(
                                Duration::from_millis(500),
                                s.read_to_end(&mut err_buf),
                            )
                            .await;
                        }
                        let stderr_str = String::from_utf8_lossy(&err_buf).trim().to_string();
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
                if *stop_rx.borrow() || *conn_closed_rx.borrow() {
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
                    // 持续回收已结束的单连接转发任务，防止长驻转发 JoinSet 累积元信息
                    Some(_) = active_conns.join_next(), if !active_conns.is_empty() => {}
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

    let stream = tokio::select! {
        biased;
        _ = rule_stop_rx.changed() => return,
        _ = conn_closed_rx.changed() => return,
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
    let mut half_close_deadline: Option<tokio::time::Instant> = None;

    loop {
        if *rule_stop_rx.borrow() || *conn_closed_rx.borrow() {
            break;
        }

        if let Some(deadline) = half_close_deadline {
            // 本地写方向已 EOF：继续接收远端回包，若在宽限窗口内持续无新回包则收尾关闭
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
                            half_close_deadline = Some(
                                tokio::time::Instant::now()
                                    + Duration::from_secs(WSS_HALF_CLOSE_IDLE_GRACE_SECS),
                            );
                        }
                        None => {
                            remote_closed = true;
                            let _ = tcp_write.shutdown().await;
                            break;
                        }
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let _ = tcp_write.shutdown().await;
                    break;
                }
            }
            continue;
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
                        // 本地写方向半关闭/EOF：保持继续读取远端回包（不阻塞在 Barrier），留短宽限窗口等待回显完整送达
                        local_eof = true;
                        half_close_deadline = Some(
                            tokio::time::Instant::now()
                                + Duration::from_secs(WSS_HALF_CLOSE_IDLE_GRACE_SECS),
                        );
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
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    let sock = control_socket_path(data_dir, &host.id);
    let meta = std::fs::symlink_metadata(&sock).ok()?;
    if meta.file_type().is_symlink()
        || !meta.file_type().is_socket()
        || meta.uid() != current_euid()
    {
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
}

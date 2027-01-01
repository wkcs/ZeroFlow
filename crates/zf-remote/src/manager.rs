//! 多机远程连接池（`HostManager`）、单机独立状态机、心跳保活、指数退避重连与统一事件总线。
//!
//! 架构与安全红线：
//! - 零 Tauri 依赖，供桌面端 `apps/desktop/src-tauri`（`HostHub`）与命令行 `crates/zf-cli` 共享；
//! - 每台远程主机维护独立 `ManagedHostSlot` 与单调递增 `epoch`，任何断开/重连/删除均立即失效旧纪元任务；
//! - **明确断开语义**：`disconnect()` / `shutdown_all()` 仅关闭本地附着通道（SSH/WSL 管道或 WSS 流）
//!   并停止本地端口转发，**绝不向远端发送 `shutdown` RPC**，确保远端 `zf daemon` 7×24 常驻；
//! - **指数退避重连**：`1s -> 2s -> 4s -> 8s -> 15s -> 30s`（±20% 抖动）；遇到 `AUTH_FAILED` /
//!   `TOKEN_REVOKED` / `SPKI_MISMATCH` / `INSTANCE_MISMATCH` / `PROTOCOL_MISMATCH` / `SERVER_BINARY_MISSING` /
//!   `DEPLOY_FAILED` / `BOOTSTRAP_FAILED` 立即停在 `Error` 不再循环重试；
//! - **严禁跨机静默回退**：目标主机离线或未知时，`call()` 必须返回含 `HOST_OFFLINE` 的明确错误；
//! - **Windows 无黑框红线**：本模块不直接调用 `Command::new`，所有子进程均委托 `ssh_wsl` / `deployer` / `discovery` / `tunnel`。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use chrono::Utc;
use ring::rand::{SecureRandom, SystemRandom};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio::task::JoinHandle;
use uuid::Uuid;
use zf_workbench::daemon::DaemonStatusDto;
use zf_workbench::ports::ListeningPortDto;
use zf_workbench::protocol::{decode_wire_frame, encode_wire_frame, WireMessage, PROTOCOL_VERSION};
use zf_workbench::HostInfoDto;

use crate::deployer::{
    self, expected_local_binary_path, find_local_server_binary, resolve_local_source_roots,
    LogCallback,
};
use crate::discovery::{discover_ssh_config_hosts, discover_wsl_distros};
use crate::model::{
    HostConfigInput, HostConnectionPhase, HostInventoryDto, HostKind, HostRecord,
    HostStatusSnapshot, PairingUri, PortForwardRule, RemoteProbeResult, LOCAL_HOST_ID,
};
use crate::ssh_wsl::{
    build_remote_shell_command, close_control_master, posix_shell_quote, probe_remote,
    spawn_remote_attach, validate_remote_binary_path,
};
use crate::store::HostConfigStore;
use crate::tunnel::{validate_forward_target, ActiveForwardDto, TunnelManager, TunnelTarget};
use crate::wss_client::{
    connect_wss_session, pair_with_remote, WssDisconnectReason, WssSessionControl,
    WssSessionHandle, WssTextSender, WssTunnelBridge, ERR_AUTH_FAILED, ERR_INSTANCE_MISMATCH,
    ERR_SPKI_MISMATCH, ERR_TOKEN_REVOKED,
};

/// 错误码哨兵：目标远程主机离线、未连接或不存在（严禁静默回退至其他主机）。
pub const ERR_HOST_OFFLINE: &str = "HOST_OFFLINE";
/// 错误码哨兵：远端线协议主版本与当前客户端不兼容。
pub const ERR_PROTOCOL_MISMATCH: &str = "PROTOCOL_MISMATCH";
/// 错误码哨兵：远端缺少可用 `zf` 二进制且无法自动部署。
pub const ERR_SERVER_BINARY_MISSING: &str = "SERVER_BINARY_MISSING";
/// 错误码哨兵：远端自动部署或原子升级上传校验失败。
pub const ERR_DEPLOY_FAILED: &str = "DEPLOY_FAILED";
/// 错误码哨兵：用户自定义远端初始化命令执行失败。
pub const ERR_BOOTSTRAP_FAILED: &str = "BOOTSTRAP_FAILED";
/// 错误码哨兵：远端存在活跃工作流，需要二次确认（`force=true`）后方可执行升级/重启/停止。
pub const ERR_CONFIRM_ACTIVE_FLOWS: &str = "CONFIRM_ACTIVE_FLOWS";
/// 错误码哨兵：远端网络或主机暂不可达（可自动重试）。
pub const ERR_UNREACHABLE: &str = "UNREACHABLE";
/// 错误码哨兵：远端就绪握手超时（可自动重试）。
pub const ERR_HANDSHAKE_TIMEOUT: &str = "HANDSHAKE_TIMEOUT";
/// 错误码哨兵：远端在完成握手前意外退出（可自动重试）。
pub const ERR_HANDSHAKE_FAILED: &str = "HANDSHAKE_FAILED";
/// 错误码哨兵：连续心跳超时触发重连。
pub const ERR_HEARTBEAT_TIMEOUT: &str = "HEARTBEAT_TIMEOUT";
/// 错误码哨兵：既有连接意外断开（EOF / 传输中断）。
pub const ERR_CONNECTION_CLOSED: &str = "CONNECTION_CLOSED";

/// 主机连接状态变更广播事件名。
pub const EVENT_HOST_STATUS: &str = "zeroflow://host-status";
/// 端口转发列表变更广播事件名。
pub const EVENT_PORT_FORWARDS_UPDATED: &str = "zeroflow://port-forwards-updated";

/// 指数退避重连基础阶梯（毫秒）：`1s -> 2s -> 4s -> 8s -> 15s -> 30s`。
const BACKOFF_SCHEDULE_MS: [u64; 6] = [1_000, 2_000, 4_000, 8_000, 15_000, 30_000];
/// 退避抖动比例（±20%）。
const BACKOFF_JITTER_RATIO: f64 = 0.20;
/// 心跳发送周期（秒）。
const HEARTBEAT_INTERVAL_SECS: u64 = 15;
/// 单次心跳响应超时（秒）。
const HEARTBEAT_TIMEOUT_SECS: u64 = 10;
/// 连续心跳超时触发断线重连的阈值次数。
const HEARTBEAT_MAX_MISSED: u32 = 2;
/// 单台主机内存状态日志保留上限。
const MAX_LOG_LINES: usize = 200;
/// SSH/WSL 附着后等待 `WireMessage::Ready` 的握手超时（秒）。
const ATTACH_READY_TIMEOUT_SECS: u64 = 30;
/// 升级重启后等待新版本重新握手就绪的健康检查窗口（秒）。
const UPGRADE_HEALTH_TIMEOUT_SECS: u64 = 15;
/// 远端经 SSH/WSL 兜底重启 `zf daemon` 命令超时（秒）。
const REMOTE_SHELL_RESTART_TIMEOUT_SECS: u64 = 20;
/// 升级重启检测到仍为旧 PID 时的重连退避间隔与剩余窗口安全余量。
const STALE_PID_RETRY_SLEEP: Duration = Duration::from_millis(350);
const STALE_PID_RETRY_MARGIN: Duration = Duration::from_millis(400);
/// 远端执行重启脚本前需清理的本地 ZeroFlow 环境变量列表（与 `ssh_wsl` 保持一致）。
const LOCAL_ZF_ENV_VARS: &str = "USERPROFILE ZEROFLOW_HOME ZEROFLOW_BUILTINS_ROOT ZEROFLOW_AGENTS_SKILLS_DIR ZEROFLOW_CONTRACTS_DIR ZF_BIN ZF_SOCKET ZF_RUN_TOKEN";
/// 广播事件总线默认缓冲容量。
const EVENT_BUS_CAPACITY: usize = 512;

/// 跨主机统一事件信封（附带来源主机 ID，供单窗口桌面端与 CLI 多路隔离路由）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostEventEnvelope {
    pub host_id: String,
    pub event: String,
    pub payload: serde_json::Value,
}

/// 主机连接状态变更事件载体（随 `zeroflow://host-status` 广播，序列化后与 `HostStatusSnapshot` 字段完全对齐）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostStatusEvent {
    #[serde(flatten)]
    pub status: HostStatusSnapshot,
}

impl HostStatusEvent {
    /// 从状态快照构造状态事件载体。
    pub fn new(status: HostStatusSnapshot) -> Self {
        Self { status }
    }

    /// 返回事件所属主机 ID。
    pub fn host_id(&self) -> &str {
        &self.status.host_id
    }

    /// 包装为统一 `HostEventEnvelope`（`event = "zeroflow://host-status"`）。
    pub fn into_envelope(self) -> HostEventEnvelope {
        let host_id = self.status.host_id.clone();
        let payload = serde_json::to_value(&self).unwrap_or(serde_json::Value::Null);
        HostEventEnvelope {
            host_id,
            event: EVENT_HOST_STATUS.to_string(),
            payload,
        }
    }
}

impl From<HostStatusSnapshot> for HostStatusEvent {
    fn from(status: HostStatusSnapshot) -> Self {
        Self::new(status)
    }
}

/// 计算指定重连次序的基础退避时长（毫秒）：
/// `attempt = 1 => 1000ms, 2 => 2000ms, 3 => 4000ms, 4 => 8000ms, 5 => 15000ms, >=6 => 30000ms`（`0` 归一化为首档 `1000ms`）。
pub fn base_backoff_ms(attempt: u32) -> u64 {
    let idx = (attempt.saturating_sub(1) as usize).min(BACKOFF_SCHEDULE_MS.len() - 1);
    BACKOFF_SCHEDULE_MS[idx]
}

/// 按给定归一化抖动因子（`jitter_unit` 钳制至 `[-1.0, 1.0]`，对应 ±20%）计算确定性退避毫秒数（便于单测边界验证）。
pub fn compute_backoff_ms_with_jitter(attempt: u32, jitter_unit: f64) -> u64 {
    let base = base_backoff_ms(attempt) as f64;
    let clamped = if jitter_unit.is_finite() {
        jitter_unit.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let factor = 1.0 + BACKOFF_JITTER_RATIO * clamped;
    (base * factor).round().max(1.0) as u64
}

/// 计算叠加 ±20% 随机抖动后的指数退避等待时长（毫秒）。
pub fn compute_backoff_ms(attempt: u32) -> u64 {
    let mut bytes = [0u8; 4];
    let rng = SystemRandom::new();
    if rng.fill(&mut bytes).is_err() {
        let u = Uuid::new_v4();
        bytes.copy_from_slice(&u.as_bytes()[..4]);
    }
    let ratio = u32::from_le_bytes(bytes) as f64 / (u32::MAX as f64);
    let jitter_unit = ratio * 2.0 - 1.0;
    compute_backoff_ms_with_jitter(attempt, jitter_unit)
}

/// 判断结构化错误码是否属于不可自动重连的致命错误（命中后停留在 `Error` 并停止后台重试）。
pub fn is_fatal_error_code(code: &str) -> bool {
    matches!(
        code.trim(),
        ERR_AUTH_FAILED
            | ERR_TOKEN_REVOKED
            | ERR_SPKI_MISMATCH
            | ERR_INSTANCE_MISMATCH
            | ERR_PROTOCOL_MISMATCH
            | ERR_SERVER_BINARY_MISSING
            | ERR_DEPLOY_FAILED
            | ERR_BOOTSTRAP_FAILED
    )
}

/// 将任意连接/握手错误文本归类为 `(结构化错误码, 是否致命不可自动重连)`。
pub fn classify_error_code(err_msg: &str) -> (&'static str, bool) {
    if err_msg.contains(ERR_TOKEN_REVOKED) {
        return (ERR_TOKEN_REVOKED, true);
    }
    if err_msg.contains(ERR_SPKI_MISMATCH) {
        return (ERR_SPKI_MISMATCH, true);
    }
    if err_msg.contains(ERR_INSTANCE_MISMATCH) {
        return (ERR_INSTANCE_MISMATCH, true);
    }
    if err_msg.contains(ERR_PROTOCOL_MISMATCH) {
        return (ERR_PROTOCOL_MISMATCH, true);
    }
    if err_msg.contains(ERR_SERVER_BINARY_MISSING) {
        return (ERR_SERVER_BINARY_MISSING, true);
    }
    if err_msg.contains(ERR_DEPLOY_FAILED) {
        return (ERR_DEPLOY_FAILED, true);
    }
    if err_msg.contains(ERR_BOOTSTRAP_FAILED) {
        return (ERR_BOOTSTRAP_FAILED, true);
    }
    if err_msg.contains(ERR_AUTH_FAILED) {
        return (ERR_AUTH_FAILED, true);
    }

    let lower = err_msg.to_ascii_lowercase();
    if lower.contains("permission denied")
        || lower.contains("publickey")
        || lower.contains("authentication failed")
        || lower.contains("host key verification failed")
        || lower.contains("offending")
    {
        return (ERR_AUTH_FAILED, true);
    }

    if err_msg.contains(ERR_HEARTBEAT_TIMEOUT) {
        return (ERR_HEARTBEAT_TIMEOUT, false);
    }
    if err_msg.contains(ERR_HANDSHAKE_TIMEOUT) {
        return (ERR_HANDSHAKE_TIMEOUT, false);
    }
    if err_msg.contains(ERR_HANDSHAKE_FAILED) {
        return (ERR_HANDSHAKE_FAILED, false);
    }
    (ERR_UNREACHABLE, false)
}

/// 比较远端版本与当前客户端版本，判断远端是否落后需要展示「可升级」提示。
pub fn is_upgrade_available(remote_version: Option<&str>, local_version: &str) -> bool {
    let Some(remote_raw) = remote_version.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let local_raw = local_version.trim();
    if local_raw.is_empty() {
        return false;
    }

    if let (Some(r), Some(l)) = (parse_semver_core(remote_raw), parse_semver_core(local_raw)) {
        match r.0.cmp(&l.0) {
            std::cmp::Ordering::Less => true,
            std::cmp::Ordering::Greater => false,
            // 主次修订号相同时，若远端是预发布版而本机是正式版，视为可升级
            std::cmp::Ordering::Equal => r.1 && !l.1,
        }
    } else {
        remote_raw.trim_start_matches('v') != local_raw.trim_start_matches('v')
    }
}

fn parse_semver_core(raw: &str) -> Option<((u64, u64, u64), bool)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next().unwrap_or(trimmed);
    let (core, has_pre) = match without_build.split_once('-') {
        Some((c, pre)) => (c, !pre.is_empty()),
        None => (without_build, false),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(((major, minor, patch), has_pre))
}

fn detect_local_client_name() -> String {
    if let Ok(name) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "ZeroFlow Desktop".to_string()
}

type PendingMap = Arc<AsyncMutex<HashMap<u64, oneshot::Sender<Result<serde_json::Value, String>>>>>;
type PongMap = Arc<AsyncMutex<HashMap<u64, oneshot::Sender<()>>>>;

/// 统一传输层出站帧发送通道（屏蔽 SSH/WSL stdio 与 WSS 文本帧底层差异）。
#[derive(Clone)]
enum OutboundChannel {
    Stdio(mpsc::Sender<WireMessage>),
    Wss(WssTextSender),
}

impl OutboundChannel {
    async fn send(&self, msg: WireMessage) -> Result<(), String> {
        match self {
            OutboundChannel::Stdio(tx) => tx
                .send(msg)
                .await
                .map_err(|_| "远端 RPC 发送通道已关闭".to_string()),
            OutboundChannel::Wss(tx) => tx.send(msg).await.map_err(|e| e.to_string()),
        }
    }
}

/// 单次连接建立失败信息（明确区分致命停机与可退避重连）。
struct ConnectFailure {
    code: &'static str,
    message: String,
    fatal: bool,
}

impl ConnectFailure {
    fn fatal(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fatal: true,
        }
    }

    fn retryable(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fatal: false,
        }
    }
}

/// 已建立会话在运行期间触发的断线事件。
#[derive(Debug, Clone)]
struct SessionDropEvent {
    code: &'static str,
    message: String,
    fatal: bool,
}

impl SessionDropEvent {
    fn fatal(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fatal: true,
        }
    }

    fn retryable(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            fatal: false,
        }
    }
}

/// 单台远端主机当前正在运行的活跃连接句柄。
struct ActiveHostConnection {
    epoch: u64,
    out_tx: OutboundChannel,
    pending: PendingMap,
    pongs: PongMap,
    wss_bridge: Option<WssTunnelBridge>,
    wss_control: Option<WssSessionControl>,
    ssh_child: Option<Arc<AsyncMutex<Option<tokio::process::Child>>>>,
    tasks: Vec<JoinHandle<()>>,
}

impl ActiveHostConnection {
    /// 彻底清理本地连接资源：**绝不向远端发送 `shutdown` RPC**，仅释放本地管道/WSS流/子进程与挂起 RPC。
    async fn teardown_local(mut self, reason: &str) {
        // 先关闭 WSS 控制句柄，促使其内部读写任务优雅退出并发送 CLIENT_CLOSED
        if let Some(control) = self.wss_control.take() {
            control.close();
        }
        // 中止所有本地读写、日志收集与心跳协程
        for task in self.tasks.drain(..) {
            task.abort();
        }
        // 仅终止本地 SSH/WSL attach 子进程（远端 zf daemon 已脱离会话组 7x24 常驻）
        if let Some(child_arc) = self.ssh_child.take() {
            if let Some(mut child) = child_arc.lock().await.take() {
                let _ = child.kill().await;
                let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            }
        }
        // 唤醒所有挂起中的 RPC 调用并清空心跳等待，避免调用方无限等待
        fail_all_pending(&self.pending, &self.pongs, reason).await;
    }
}

/// 立即唤醒并失败所有挂起中的 RPC 请求并清空心跳等待（用于 `reader_task` 退出或本地拆链）。
async fn fail_all_pending(pending: &PendingMap, pongs: &PongMap, reason: &str) {
    let mut pend = pending.lock().await;
    for (_, tx) in pend.drain() {
        let _ = tx.send(Err(reason.to_string()));
    }
    drop(pend);
    pongs.lock().await.clear();
}

impl Drop for ActiveHostConnection {
    /// 兜底防泄漏：即便监督协程在未调用 `teardown_local` 时被 `abort()`，
    /// 也会同步关闭 WSS 会话、中止全部子任务并终止本地 attach 子进程。
    fn drop(&mut self) {
        if let Some(control) = self.wss_control.take() {
            control.close();
        }
        for task in self.tasks.drain(..) {
            task.abort();
        }
        if let Some(child_arc) = self.ssh_child.take() {
            let killed_sync = match child_arc.try_lock() {
                Ok(mut guard) => {
                    if let Some(mut child) = guard.take() {
                        let _ = child.start_kill();
                    }
                    true
                }
                Err(_) => false,
            };
            if !killed_sync {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        if let Some(mut child) = child_arc.lock().await.take() {
                            let _ = child.kill().await;
                        }
                    });
                }
            }
        }
        if let Ok(mut pend) = self.pending.try_lock() {
            for (_, tx) in pend.drain() {
                let _ = tx.send(Err(format!("{ERR_HOST_OFFLINE}: 远端连接已释放")));
            }
        }
    }
}

/// 握手期间临时派生任务的取消安全守卫（被外层 `abort()` 时自动中止后台任务）。
struct AbortOnDropHandle(Option<JoinHandle<()>>);

impl AbortOnDropHandle {
    fn new(handle: JoinHandle<()>) -> Self {
        Self(Some(handle))
    }

    fn into_inner(mut self) -> JoinHandle<()> {
        self.0
            .take()
            .expect("AbortOnDropHandle 内部任务句柄已被取走")
    }
}

impl Drop for AbortOnDropHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            handle.abort();
        }
    }
}

/// 单台远端主机的独立状态槽位。
struct ManagedHostSlot {
    host_id: String,
    record: StdRwLock<HostRecord>,
    status: StdRwLock<HostStatusSnapshot>,
    /// 串行化状态写与广播发送，保证事件发射顺序与内存快照严格一致。
    status_emit_lock: StdMutex<()>,
    status_watch: watch::Sender<HostStatusSnapshot>,
    epoch: AtomicU64,
    allow_rustup_install: AtomicBool,
    active: AsyncMutex<Option<ActiveHostConnection>>,
    /// 当前后台连接/重连监督协程及其所属纪元 `(epoch, handle)`。
    supervisor_task: AsyncMutex<Option<(u64, JoinHandle<()>)>>,
    lifecycle_op_lock: AsyncMutex<()>,
}

impl ManagedHostSlot {
    fn new(record: HostRecord) -> Self {
        let initial = HostStatusSnapshot::disconnected(&record.id);
        let (status_watch, _) = watch::channel(initial.clone());
        Self {
            host_id: record.id.clone(),
            record: StdRwLock::new(record),
            status: StdRwLock::new(initial),
            status_emit_lock: StdMutex::new(()),
            status_watch,
            epoch: AtomicU64::new(0),
            allow_rustup_install: AtomicBool::new(false),
            active: AsyncMutex::new(None),
            supervisor_task: AsyncMutex::new(None),
            lifecycle_op_lock: AsyncMutex::new(()),
        }
    }

    fn snapshot(&self) -> HostStatusSnapshot {
        self.status.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn record_snapshot(&self) -> HostRecord {
        self.record.read().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn set_record(&self, record: HostRecord) {
        *self.record.write().unwrap_or_else(|p| p.into_inner()) = record;
    }

    fn update_status(
        &self,
        event_tx: &broadcast::Sender<HostEventEnvelope>,
        f: impl FnOnce(&mut HostStatusSnapshot),
    ) -> HostStatusSnapshot {
        let _emit_guard = self
            .status_emit_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let snapshot = {
            let mut guard = self.status.write().unwrap_or_else(|p| p.into_inner());
            f(&mut guard);
            guard.updated_at = Some(Utc::now().to_rfc3339());
            guard.clone()
        };
        let _ = self.status_watch.send(snapshot.clone());
        let _ = event_tx.send(HostStatusEvent::new(snapshot.clone()).into_envelope());
        snapshot
    }

    /// 仅当当前 `epoch == expected_epoch` 时原子更新状态并广播事件，防止旧纪元回调覆写新连接状态。
    fn update_status_if_epoch(
        &self,
        event_tx: &broadcast::Sender<HostEventEnvelope>,
        expected_epoch: u64,
        f: impl FnOnce(&mut HostStatusSnapshot),
    ) -> HostStatusSnapshot {
        let _emit_guard = self
            .status_emit_lock
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if self.epoch.load(Ordering::SeqCst) != expected_epoch {
            return self.snapshot();
        }
        let snapshot = {
            let mut guard = self.status.write().unwrap_or_else(|p| p.into_inner());
            f(&mut guard);
            guard.updated_at = Some(Utc::now().to_rfc3339());
            guard.clone()
        };
        let _ = self.status_watch.send(snapshot.clone());
        let _ = event_tx.send(HostStatusEvent::new(snapshot.clone()).into_envelope());
        snapshot
    }

    fn push_log(
        &self,
        event_tx: &broadcast::Sender<HostEventEnvelope>,
        line: impl Into<String>,
    ) {
        let msg = line.into();
        let _ = self.update_status(event_tx, |st| {
            st.logs.push(msg);
            if st.logs.len() > MAX_LOG_LINES {
                let drop_count = st.logs.len() - MAX_LOG_LINES;
                st.logs.drain(..drop_count);
            }
        });
    }
}

/// 取消安全守卫：若调用方在外层 `timeout` / `select!` 取消了 `HostManager::call()`，自动回收 `pending` 槽位防内存泄漏。
struct PendingRequestGuard {
    id: u64,
    pending: PendingMap,
    armed: bool,
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let removed_sync = match self.pending.try_lock() {
            Ok(mut guard) => {
                guard.remove(&self.id);
                true
            }
            Err(_) => false,
        };
        if !removed_sync {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let pending = Arc::clone(&self.pending);
                let id = self.id;
                handle.spawn(async move {
                    pending.lock().await.remove(&id);
                });
            }
        }
    }
}

/// 跨平台多机远程连接池与全生命周期管理器。
pub struct HostManager {
    data_dir: PathBuf,
    store: Arc<HostConfigStore>,
    tunnels: TunnelManager,
    slots: StdRwLock<HashMap<String, Arc<ManagedHostSlot>>>,
    event_tx: broadcast::Sender<HostEventEnvelope>,
    next_rpc_id: AtomicU64,
}

impl HostManager {
    /// 创建共享的 `HostManager` 实例（`data_dir` 通常为 `~/.zeroflow`）。
    pub fn new(data_dir: PathBuf) -> Arc<Self> {
        let store = Arc::new(HostConfigStore::new(&data_dir));
        let (event_tx, _) = broadcast::channel(EVENT_BUS_CAPACITY);
        Arc::new(Self {
            data_dir,
            store,
            tunnels: TunnelManager::new(),
            slots: StdRwLock::new(HashMap::new()),
            event_tx,
            next_rpc_id: AtomicU64::new(1),
        })
    }

    /// 返回当前数据根目录路径。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// 返回持久化主机配置与密钥保险箱存储句柄。
    pub fn store(&self) -> &Arc<HostConfigStore> {
        &self.store
    }

    /// 返回底层跨通道端口转发管理器句柄。
    pub fn tunnels(&self) -> &TunnelManager {
        &self.tunnels
    }

    /// 订阅全部远端主机的统一事件流（含 `zeroflow://host-status` 与远端工作台事件）。
    pub fn subscribe_events(&self) -> broadcast::Receiver<HostEventEnvelope> {
        self.event_tx.subscribe()
    }

    /// 查询完整主机清单：已保存主机、全部实时状态快照、自动发现的 `~/.ssh/config` 与 WSL 发行版及本地缓存目录。
    pub async fn list_inventory(&self) -> HostInventoryDto {
        let store = Arc::clone(&self.store);
        let (hosts, ssh_config_hosts, (wsl_supported, wsl_distros)) =
            tokio::task::spawn_blocking(move || {
                let hosts = store.list();
                let ssh_hosts = discover_ssh_config_hosts();
                let wsl = discover_wsl_distros();
                (hosts, ssh_hosts, wsl)
            })
            .await
            .unwrap_or_else(|_| (self.store.list(), Vec::new(), (false, Vec::new())));

        let mut seen_ids = HashSet::with_capacity(hosts.len());
        let mut statuses = Vec::with_capacity(hosts.len());
        for host in &hosts {
            seen_ids.insert(host.id.clone());
            statuses.push(self.get_status(&host.id));
        }

        // 同步纳入已连接但尚未持久化的临时发现主机槽位状态
        let extra_snapshots: Vec<HostStatusSnapshot> = {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            guard
                .iter()
                .filter(|(id, _)| !seen_ids.contains(*id))
                .map(|(_, slot)| slot.snapshot())
                .collect()
        };
        statuses.extend(extra_snapshots);

        HostInventoryDto {
            hosts,
            statuses,
            ssh_config_hosts,
            wsl_distros,
            wsl_supported,
            local_remote_bins_dir: self.data_dir.join("remote-bins").display().to_string(),
        }
    }

    /// 查询指定主机的当前实时连接状态快照（未知主机返回 `Disconnected` 默认快照）。
    pub fn get_status(&self, host_id: &str) -> HostStatusSnapshot {
        let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
        guard
            .get(host_id)
            .map(|slot| slot.snapshot())
            .unwrap_or_else(|| HostStatusSnapshot::disconnected(host_id))
    }

    /// 返回当前所有处于 `Connected` 状态的远程主机 ID（稳定排序）。
    pub fn connected_host_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            guard
                .iter()
                .filter(|(_, slot)| slot.snapshot().phase == HostConnectionPhase::Connected)
                .map(|(id, _)| id.clone())
                .collect()
        };
        ids.sort();
        ids
    }

    /// 设置指定 SSH/WSL 主机在缺失 `cargo` 时是否允许自动安装 minimal rustup。
    pub fn set_allow_rustup_install(&self, host_id: &str, allow: bool) {
        let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = guard.get(host_id) {
            slot.allow_rustup_install.store(allow, Ordering::SeqCst);
        }
    }

    /// 保存或更新 SSH / WSL 主机配置（若已有连接槽位则同步刷新其配置快照）。
    pub fn save_ssh_or_wsl(&self, input: HostConfigInput) -> Result<HostRecord> {
        let saved = self.store.save_ssh_or_wsl(input)?;
        let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
        if let Some(slot) = guard.get(&saved.id) {
            slot.set_record(saved.clone());
        }
        Ok(saved)
    }

    /// 解析 `zf://pair?...` 配对链接、执行 TLS 1.3 SPKI Pinning / WebPKI 配对握手并加密保存设备令牌至 `SecretVault`。
    ///
    /// 安全保证：明文 `device_token` 仅加密落盘于 `SecretVault`，`hosts.json` 零明文。
    pub async fn add_paired_host(
        &self,
        uri_str: &str,
        name_override: Option<&str>,
    ) -> Result<HostRecord> {
        let uri = PairingUri::parse(uri_str).map_err(|e| anyhow!("{e}"))?;
        let client_name = detect_local_client_name();
        let (paired, connected_addr) = pair_with_remote(&uri, &client_name).await?;

        let now = Utc::now().to_rfc3339();
        let host_id = format!("pair:{}", paired.instance_id.trim());
        let resolved_name = name_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| {
                let n = paired.host_name.trim();
                (!n.is_empty()).then(|| n.to_string())
            })
            .unwrap_or_else(|| uri.name.clone());

        let record = HostRecord {
            id: host_id.clone(),
            kind: HostKind::Paired,
            name: resolved_name,
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: None,
            wsl_user: None,
            pair_instance_id: Some(paired.instance_id),
            pair_spki_sha256: Some(uri.spki_sha256.to_ascii_lowercase()),
            pair_device_id: Some(paired.device_id),
            pair_addrs: uri.addrs,
            pair_url: uri.url,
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

        let saved = self.store.save_paired(record, &paired.device_token)?;
        {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            if let Some(slot) = guard.get(&saved.id) {
                slot.set_record(saved.clone());
            }
        }
        Ok(saved)
    }

    /// 删除指定远程主机：断开本地连接、停止端口转发、关闭 Unix SSH ControlMaster、移除 `hosts.json` 记录并清理 `SecretVault` 令牌。
    pub async fn delete_host(&self, host_id: &str) -> Result<()> {
        let trimmed = host_id.trim();
        if trimmed.is_empty() || trimmed == LOCAL_HOST_ID {
            bail!("不能删除保留主机标识 `{trimmed}`");
        }

        let record_for_ctl = self.store.get(trimmed).or_else(|| {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            guard.get(trimmed).map(|s| s.record_snapshot())
        });

        let _ = self.disconnect(trimmed).await;

        {
            let mut guard = self.slots.write().unwrap_or_else(|p| p.into_inner());
            guard.remove(trimmed);
        }

        if let Some(host) = record_for_ctl {
            if host.kind == HostKind::Ssh {
                close_control_master(&host, &self.data_dir).await;
            }
        }

        self.store.delete(trimmed)?;
        Ok(())
    }

    /// 启动或复用指定主机的后台连接状态机（支持已保存主机及自动发现的 `ssh:<alias>` / `wsl:<distro>`）。
    ///
    /// 若主机当前已连接或正在连接中，保持幂等直接返回当前快照；若处于退避休眠、错误或未连接态，则立即启动新连接。
    pub async fn connect(self: &Arc<Self>, host_id: &str) -> Result<HostStatusSnapshot, String> {
        let host = self.resolve_host_record(host_id).await?;
        self.connect_target(host).await
    }

    /// 以显式 `HostRecord` 启动或复用连接状态机（便于对未入库临时发现主机一键直连）。
    pub async fn connect_target(
        self: &Arc<Self>,
        host: HostRecord,
    ) -> Result<HostStatusSnapshot, String> {
        if host.kind == HostKind::Local || host.id.trim() == LOCAL_HOST_ID {
            return Err("本机 `local` 无需建立远程连接".to_string());
        }
        if host.id.trim().is_empty() {
            return Err("远程主机 ID 不能为空".to_string());
        }

        let slot = self.get_or_create_slot(host.clone());
        slot.set_record(host.clone());

        let mut sup_guard = slot.supervisor_task.lock().await;
        let current_epoch = slot.epoch.load(Ordering::SeqCst);
        let current = slot.snapshot();
        let sup_alive = sup_guard
            .as_ref()
            .is_some_and(|(sup_ep, h)| *sup_ep == current_epoch && !h.is_finished());
        if sup_alive
            && matches!(
                current.phase,
                HostConnectionPhase::Connected
                    | HostConnectionPhase::Connecting
                    | HostConnectionPhase::Probing
                    | HostConnectionPhase::Deploying
                    | HostConnectionPhase::Attaching
            )
        {
            return Ok(current);
        }

        // 递增纪元、中止旧监督任务并等待其完全退出后，再释放残留本地连接（绝不发送 shutdown RPC）
        let epoch = slot.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some((_, old_sup)) = sup_guard.take() {
            old_sup.abort();
            let _ = tokio::time::timeout(Duration::from_secs(2), old_sup).await;
        }
        if let Some(old_active) = slot.active.lock().await.take() {
            old_active
                .teardown_local(&format!("{ERR_HOST_OFFLINE}: 正在重新建立与主机 `{}` 的连接", host.id))
                .await;
        }

        let initial_snap = slot.update_status_if_epoch(&self.event_tx, epoch, |st| {
            st.phase = HostConnectionPhase::Connecting;
            st.message = format!("正在连接 {}…", host.display_address());
            st.error_code = None;
            st.recoverable = true;
            st.attempt = 0;
            st.next_retry_ms = None;
            st.logs.clear();
        });

        let mgr = Arc::clone(self);
        let slot_c = Arc::clone(&slot);
        let handle = tokio::spawn(async move {
            run_host_supervisor(mgr, slot_c, epoch).await;
        });
        *sup_guard = Some((epoch, handle));

        Ok(initial_snap)
    }

    /// 建立连接并阻塞等待直至主机进入 `Connected`、触发致命 `Error` 或超时（供 CLI 与 E2E 测试使用）。
    pub async fn connect_and_wait(
        self: &Arc<Self>,
        host_id: &str,
        timeout: Duration,
    ) -> Result<HostStatusSnapshot, String> {
        let _ = self.connect(host_id).await?;
        let slot = self
            .get_slot(host_id)
            .ok_or_else(|| format!("{ERR_HOST_OFFLINE}: 未找到主机 `{host_id}` 的连接槽位"))?;

        let mut watch_rx = slot.status_watch.subscribe();
        let deadline = tokio::time::Instant::now() + timeout;

        loop {
            let snap = slot.snapshot();
            match snap.phase {
                HostConnectionPhase::Connected => return Ok(snap),
                HostConnectionPhase::Error => return Err(format_status_error(&snap)),
                HostConnectionPhase::Disconnected => {
                    return Err(format!("{ERR_HOST_OFFLINE}: 主机 `{host_id}` 已断开连接"));
                }
                HostConnectionPhase::Connecting
                | HostConnectionPhase::Probing
                | HostConnectionPhase::Deploying
                | HostConnectionPhase::Attaching
                | HostConnectionPhase::Reconnecting => {}
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                let latest = slot.snapshot();
                return Err(format!(
                    "等待主机 `{host_id}` 连接就绪超时（{}s）：{}",
                    timeout.as_secs(),
                    format_status_error(&latest)
                ));
            }
            match tokio::time::timeout_at(deadline, watch_rx.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) => {
                    return Err(format!("{ERR_HOST_OFFLINE}: 主机 `{host_id}` 状态通道已关闭"));
                }
                Err(_) => {
                    let latest = slot.snapshot();
                    return Err(format!(
                        "等待主机 `{host_id}` 连接就绪超时（{}s）：{}",
                        timeout.as_secs(),
                        format_status_error(&latest)
                    ));
                }
            }
        }
    }

    /// 主动断开指定主机的本地连接与本地端口转发。
    ///
    /// **严格遵守常驻语义**：绝不向远端发送 `shutdown` RPC，仅关闭本地 attach 管道或 WSS 流，
    /// 确保远端 `zf daemon` 持续 7×24 运行。
    pub async fn disconnect(&self, host_id: &str) -> Result<HostStatusSnapshot, String> {
        let trimmed = host_id.trim();
        let slot_opt = self.get_slot(trimmed);
        let Some(slot) = slot_opt else {
            self.tunnels.stop_for_host(trimmed).await;
            return Ok(HostStatusSnapshot::disconnected(trimmed));
        };

        let snapshot = self
            .disconnect_slot(&slot, true, "已断开远程主机连接")
            .await;
        Ok(snapshot)
    }

    /// 立即重置并重连指定主机（打断退避休眠、清理可能僵死的 SSH ControlMaster 套接字后立刻重新建连）。
    pub async fn reconnect_now(
        self: &Arc<Self>,
        host_id: &str,
    ) -> Result<HostStatusSnapshot, String> {
        let host = self.resolve_host_record(host_id).await?;
        let slot = self.get_or_create_slot(host.clone());
        slot.set_record(host.clone());

        let _ = self
            .disconnect_slot(&slot, false, "正在重置并重新连接远程主机")
            .await;

        if host.kind == HostKind::Ssh {
            close_control_master(&host, &self.data_dir).await;
        }

        self.connect_target(host).await
    }

    /// 向指定在线远程主机发起 JSON-RPC 调用。
    ///
    /// **严禁跨机静默回退**：若目标主机未知、离线或尚未连接，立即返回包含 `HOST_OFFLINE` 的明确错误。
    pub async fn call(
        &self,
        host_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let trimmed = host_id.trim();
        let Some(slot) = self.get_slot(trimmed) else {
            return Err(format!("{ERR_HOST_OFFLINE}: 远端主机 `{trimmed}` 未连接"));
        };

        let (out_tx, pending) = {
            let guard = slot.active.lock().await;
            match guard.as_ref() {
                Some(active) => (active.out_tx.clone(), Arc::clone(&active.pending)),
                None => {
                    let st = slot.snapshot();
                    return Err(format!(
                        "{ERR_HOST_OFFLINE}: 远端主机 `{trimmed}` 当前不可用（{:?}：{}）",
                        st.phase, st.message
                    ));
                }
            }
        };

        self.send_rpc_on_channel(trimmed, &out_tx, &pending, method, params)
            .await
    }

    /// 向指定在线远程主机发起 JSON-RPC 调用并强类型反序列化响应。
    pub async fn call_typed<T: DeserializeOwned>(
        &self,
        host_id: &str,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T, String> {
        let val = self.call(host_id, method, params).await?;
        serde_json::from_value(val).map_err(|e| format!("解析远端 `{method}` 响应失败: {e}"))
    }

    /// 在不持久化配置的情况下探活 SSH / WSL 目标主机环境及远端 `zf` 兼容状态。
    pub async fn test_connection(&self, input: &HostConfigInput) -> Result<RemoteProbeResult, String> {
        if !matches!(input.kind, HostKind::Ssh | HostKind::Wsl) {
            return Err("连接测试仅支持 SSH 或 WSL 主机配置".to_string());
        }
        let temp_host = host_record_from_input(input)?;
        match probe_remote(&temp_host, &self.data_dir).await {
            Ok(probe) => {
                let candidate =
                    find_local_server_binary(&temp_host, &self.data_dir, &probe.os, &probe.arch)
                        .map(|p| p.display().to_string());
                let msg = if probe.zf_binary.is_some()
                    && probe.supports_attach
                    && probe.zf_protocol == Some(PROTOCOL_VERSION)
                {
                    if probe.daemon_running {
                        format!(
                            "连接成功：远端 zf（{}，protocol={}）兼容且守护进程运行中（PID {}）",
                            probe.zf_version.as_deref().unwrap_or("未知"),
                            PROTOCOL_VERSION,
                            probe.daemon_pid.unwrap_or(0)
                        )
                    } else {
                        format!(
                            "连接成功：已检测到兼容的远端 zf（{}，protocol={}）",
                            probe.zf_version.as_deref().unwrap_or("未知"),
                            PROTOCOL_VERSION
                        )
                    }
                } else if probe.zf_binary.is_some() {
                    format!(
                        "连接成功：检测到旧版远端 zf（version={}，protocol={}），建议升级至协议 v{}",
                        probe.zf_version.as_deref().unwrap_or("未知"),
                        probe.zf_protocol.unwrap_or(0),
                        PROTOCOL_VERSION
                    )
                } else if candidate.is_some() {
                    format!(
                        "连接成功（{}/{}）：远端未安装 zf，连接时将自动上传本机预编译二进制",
                        probe.os, probe.arch
                    )
                } else {
                    format!(
                        "连接成功（{}/{}）：远端尚未安装 zf，连接时将自动尝试部署或源码编译",
                        probe.os, probe.arch
                    )
                };
                Ok(probe.into_remote_probe_result(true, msg, candidate))
            }
            Err(err) => Ok(RemoteProbeResult {
                reachable: false,
                os: None,
                arch: None,
                hostname: None,
                username: None,
                home_dir: None,
                zf_binary: None,
                zf_version: None,
                zf_protocol: None,
                zf_build_id: None,
                supports_attach: false,
                daemon_running: false,
                daemon_pid: None,
                has_prev_backup: false,
                local_deploy_candidate: None,
                message: err.to_string(),
                logs: vec![format!("[ERROR] {err}")],
            }),
        }
    }

    /// 对远程 SSH / WSL 主机执行原子升级（`zf.new` 校验 → `zf.prev` 备份 → 原子替换 → `daemon_restart` → 15s 健康握手），
    /// 若新版本在 15 秒内握手失败则自动原子回滚 `zf.prev` 并恢复旧服务。
    pub async fn upgrade_remote(
        self: &Arc<Self>,
        host_id: &str,
        local_bin: Option<&Path>,
        force: bool,
    ) -> Result<serde_json::Value, String> {
        let host = self.resolve_host_record(host_id).await?;
        if !matches!(host.kind, HostKind::Ssh | HostKind::Wsl) {
            return Err(format!(
                "主机 `{}`（{:?}）不支持经由远程传输直接替换二进制，请在被控端本机升级或使用 SSH 通道",
                host.name, host.kind
            ));
        }

        let slot = self.get_or_create_slot(host.clone());
        let _op_guard = slot.lifecycle_op_lock.lock().await;

        // 1. 活跃工作流保护：若 active_flows > 0 且未显式 force，返回 CONFIRM_ACTIVE_FLOWS 要求二次确认
        let mut previous_pid: Option<u32> = None;
        if let Some(daemon_st) = self.query_daemon_status_best_effort(host_id).await {
            previous_pid = daemon_st.pid;
            check_active_flows_guard(&host.name, daemon_st.active_flows, force, "升级并重启守护进程")?;
        }

        // 2. 确定待上传的本地预编译二进制
        let resolved_bin = match local_bin {
            Some(p) => {
                if !p.is_file() {
                    return Err(format!("指定的本地二进制文件不存在：{}", p.display()));
                }
                p.to_path_buf()
            }
            None => {
                let snap = slot.snapshot();
                let (os, arch) = match (
                    snap.detected_os
                        .or_else(|| snap.host_info.as_ref().map(|h| h.os.clone())),
                    snap.detected_arch
                        .or_else(|| snap.host_info.as_ref().map(|h| h.arch.clone())),
                ) {
                    (Some(o), Some(a)) => (o, a),
                    _ => {
                        let probe = probe_remote(&host, &self.data_dir)
                            .await
                            .map_err(|e| format!("升级前探测远端平台失败：{e}"))?;
                        (probe.os, probe.arch)
                    }
                };
                find_local_server_binary(&host, &self.data_dir, &os, &arch).ok_or_else(|| {
                    format!(
                        "本机未找到适配 {os}/{arch} 的预编译 zf 二进制，请显式指定 local_bin 或放置于 {}",
                        expected_local_binary_path(&self.data_dir, &os, &arch).display()
                    )
                })?
            }
        };

        let log_cb = self.make_slot_log_callback(&slot);

        // 3. 流式上传、执行 `serve --info` 校验、备份 `zf.prev` 并原子替换 `zf`
        let deployed_path = deployer::upgrade_remote_binary_atomic(
            &host,
            &self.data_dir,
            &resolved_bin,
            &log_cb,
        )
        .await
        .map_err(|e| format!("{ERR_DEPLOY_FAILED}: {e}"))?;

        // 4. 触发远端以新二进制重启（在线优先走 daemon_restart RPC，离线/RPC 失败时走 SSH/WSL 重启脚本兜底）
        let old_pid = self
            .trigger_remote_daemon_restart(
                &host,
                &slot,
                &deployed_path,
                previous_pid,
                "Upgrade",
                &log_cb,
            )
            .await;

        // 5. 在 15 秒健康检查窗口内等待新连接完成 `Ready` 握手
        match self
            .wait_for_fresh_handshake_after_restart(
                host_id,
                old_pid,
                Duration::from_secs(UPGRADE_HEALTH_TIMEOUT_SECS),
            )
            .await
        {
            Ok(new_snap) => Ok(serde_json::json!({
                "ok": true,
                "host_id": host_id,
                "deployed_path": deployed_path,
                "remote_version": new_snap.remote_version,
                "remote_protocol": new_snap.remote_protocol,
                "daemon_status": new_snap.daemon_status,
                "rolled_back": false,
            })),
            Err(health_err) => {
                // 6. 健康检查失败：自动原子回滚 `zf.prev` 并强制重启恢复旧服务（即使 slot.active 为空也通过 SSH/WSL 替换异常进程）
                log_cb(format!(
                    "[Upgrade] 新版本在 {}s 健康检查窗口内未就绪（{health_err}），正在自动回滚至 zf.prev…",
                    UPGRADE_HEALTH_TIMEOUT_SECS
                ));
                match deployer::rollback_remote_binary_atomic(&host, &self.data_dir, &log_cb).await
                {
                    Ok(restored_path) => {
                        let rb_old_pid = self
                            .trigger_remote_daemon_restart(
                                &host,
                                &slot,
                                &restored_path,
                                None,
                                "Rollback",
                                &log_cb,
                            )
                            .await;
                        let recovery_note = match self
                            .wait_for_fresh_handshake_after_restart(
                                host_id,
                                rb_old_pid,
                                Duration::from_secs(10),
                            )
                            .await
                        {
                            Ok(old_snap) => format!(
                                "旧版本服务已恢复在线（version={}）",
                                old_snap.remote_version.as_deref().unwrap_or("未知")
                            ),
                            Err(rec_err) => format!("回滚后重连旧服务未能在 10s 内就绪：{rec_err}"),
                        };
                        Err(format!(
                            "升级后新版本在 {}s 内握手校验失败（{health_err}），已自动回滚至历史备份 `{restored_path}`：{recovery_note}",
                            UPGRADE_HEALTH_TIMEOUT_SECS
                        ))
                    }
                    Err(rb_err) => Err(format!(
                        "升级后新版本在 {}s 内握手校验失败（{health_err}），且自动回滚失败：{rb_err}",
                        UPGRADE_HEALTH_TIMEOUT_SECS
                    )),
                }
            }
        }
    }

    /// 手动将远程 SSH / WSL 主机的 `zf` 原子回滚至 `zf.prev` 并重启重连。
    pub async fn rollback_remote(
        self: &Arc<Self>,
        host_id: &str,
    ) -> Result<serde_json::Value, String> {
        let host = self.resolve_host_record(host_id).await?;
        if !matches!(host.kind, HostKind::Ssh | HostKind::Wsl) {
            return Err(format!(
                "主机 `{}`（{:?}）不支持经由远程传输执行二进制回滚",
                host.name, host.kind
            ));
        }

        let slot = self.get_or_create_slot(host.clone());
        let _op_guard = slot.lifecycle_op_lock.lock().await;
        let log_cb = self.make_slot_log_callback(&slot);

        let previous_pid = self
            .query_daemon_status_best_effort(host_id)
            .await
            .and_then(|d| d.pid);

        let restored_path =
            deployer::rollback_remote_binary_atomic(&host, &self.data_dir, &log_cb)
                .await
                .map_err(|e| format!("远端原子回滚失败：{e}"))?;

        let old_pid = self
            .trigger_remote_daemon_restart(
                &host,
                &slot,
                &restored_path,
                previous_pid,
                "Rollback",
                &log_cb,
            )
            .await;

        let new_snap = self
            .wait_for_fresh_handshake_after_restart(
                host_id,
                old_pid,
                Duration::from_secs(UPGRADE_HEALTH_TIMEOUT_SECS),
            )
            .await?;

        Ok(serde_json::json!({
            "ok": true,
            "host_id": host_id,
            "restored_path": restored_path,
            "remote_version": new_snap.remote_version,
            "remote_protocol": new_snap.remote_protocol,
            "daemon_status": new_snap.daemon_status,
        }))
    }

    /// 执行远端 `zf daemon` 运维操作：`status` | `logs` | `restart` | `stop`。
    pub async fn daemon_action(
        self: &Arc<Self>,
        host_id: &str,
        action: &str,
        tail_lines: Option<usize>,
        force: bool,
    ) -> Result<serde_json::Value, String> {
        self.daemon_action_with_binary(host_id, action, tail_lines, force, None)
            .await
    }

    /// 执行远端 `zf daemon` 运维操作，支持为 `restart` 指定可选 `binary_path`，
    /// 且在 `force == false` 时严格要求确认远端 `active_flows == 0`（无法获取状态时拒绝静默执行）。
    pub async fn daemon_action_with_binary(
        self: &Arc<Self>,
        host_id: &str,
        action: &str,
        tail_lines: Option<usize>,
        force: bool,
        binary_path: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let normalized = action.trim().to_ascii_lowercase();
        let clean_bin = binary_path.map(str::trim).filter(|s| !s.is_empty());
        match normalized.as_str() {
            "status" => {
                let val = self.call(host_id, "daemon_status", serde_json::json!({})).await?;
                if let Ok(dto) = serde_json::from_value::<DaemonStatusDto>(val.clone()) {
                    if let Some(slot) = self.get_slot(host_id) {
                        let _ = slot.update_status(&self.event_tx, |st| {
                            st.daemon_status = Some(dto);
                        });
                    }
                }
                Ok(val)
            }
            "logs" => {
                let tail = tail_lines.unwrap_or(200).min(2000);
                self.call(
                    host_id,
                    "daemon_logs",
                    serde_json::json!({ "tail_lines": tail }),
                )
                .await
            }
            "restart" => {
                if !self.connected_host_ids().iter().any(|id| id == host_id) {
                    return Err(format!(
                        "{ERR_HOST_OFFLINE}: 远端主机 `{host_id}` 未连接，无法重启守护进程"
                    ));
                }
                if !force {
                    let st = self.query_daemon_status_best_effort(host_id).await;
                    verify_daemon_active_flows(host_id, st.as_ref(), force, "重启守护进程")?;
                }
                let params = match clean_bin {
                    Some(bp) => serde_json::json!({ "binary_path": bp }),
                    None => serde_json::json!({}),
                };
                self.call(host_id, "daemon_restart", params).await
            }
            "stop" => {
                if !self.connected_host_ids().iter().any(|id| id == host_id) {
                    return Err(format!(
                        "{ERR_HOST_OFFLINE}: 远端主机 `{host_id}` 未连接，无法停止守护进程"
                    ));
                }
                if !force {
                    let st = self.query_daemon_status_best_effort(host_id).await;
                    verify_daemon_active_flows(host_id, st.as_ref(), force, "停止守护进程")?;
                }
                let val = self.call(host_id, "daemon_stop", serde_json::json!({})).await?;
                // 用户显式要求停止远端 daemon：立即断开本地连接，避免自动重连逻辑随即重新拉起 daemon
                let _ = self.disconnect(host_id).await;
                Ok(val)
            }
            other => Err(format!(
                "不支持的远端守护进程操作 `{other}`（仅支持 status / logs / restart / stop）"
            )),
        }
    }

    /// 列出指定在线远程主机的监听端口列表（经由远端 `ports_list` RPC）。
    pub async fn list_ports(&self, host_id: &str) -> Result<Vec<ListeningPortDto>, String> {
        self.call_typed::<Vec<ListeningPortDto>>(host_id, "ports_list", serde_json::json!({}))
            .await
    }

    /// 启动一条默认指向远端 `127.0.0.1:<remote_port>` 的端口转发（自动按主机类型选择 SSH 隧道或 WSS 二进制多路复用隧道）。
    pub async fn start_port_forward(
        &self,
        host_id: &str,
        remote_port: u16,
        local_port: Option<u16>,
        auto_restore: bool,
    ) -> Result<ActiveForwardDto, String> {
        self.start_port_forward_to(host_id, None, remote_port, local_port, auto_restore)
            .await
    }

    /// 启动一条可显式指定远端目标主机的端口转发（严格校验仅放行 `127.0.0.1` / `::1` / `localhost`）。
    pub async fn start_port_forward_to(
        &self,
        host_id: &str,
        remote_host: Option<&str>,
        remote_port: u16,
        local_port: Option<u16>,
        auto_restore: bool,
    ) -> Result<ActiveForwardDto, String> {
        let trimmed_id = host_id.trim();
        let _ = validate_forward_target(remote_host, remote_port).map_err(|e| e.to_string())?;

        let Some(slot) = self.get_slot(trimmed_id) else {
            return Err(format!(
                "{ERR_HOST_OFFLINE}: 远端主机 `{trimmed_id}` 未连接，无法建立端口转发"
            ));
        };

        let host = slot.record_snapshot();
        let (conn_epoch, target) = {
            let guard = slot.active.lock().await;
            let Some(active) = guard.as_ref() else {
                return Err(format!(
                    "{ERR_HOST_OFFLINE}: 远端主机 `{trimmed_id}` 未连接，无法建立端口转发"
                ));
            };
            let conn_epoch = active.epoch;
            let target = match host.kind {
                HostKind::Paired => {
                    let bridge = active.wss_bridge.clone().ok_or_else(|| {
                        format!(
                            "{ERR_HOST_OFFLINE}: 远端配对主机 `{trimmed_id}` 缺少活跃 WSS 隧道桥"
                        )
                    })?;
                    TunnelTarget::Wss { bridge }
                }
                HostKind::Ssh => TunnelTarget::Ssh {
                    host: host.clone(),
                    data_dir: self.data_dir.clone(),
                },
                HostKind::Wsl => {
                    return Err(
                        "WSL 发行版已与 Windows 本机共享 localhost 回环端口，无需额外建立端口转发"
                            .to_string(),
                    );
                }
                HostKind::Local => {
                    return Err("本机不支持建立远程端口转发".to_string());
                }
            };
            (conn_epoch, target)
        };

        let rule_id = format!("pf-{}", &Uuid::new_v4().simple().to_string()[..8]);
        let mut rule = PortForwardRule {
            id: rule_id,
            remote_port,
            local_port: local_port.unwrap_or(0),
            label: None,
            auto_restore,
            created_at: Some(Utc::now().to_rfc3339()),
        };

        let dto = self
            .tunnels
            .start_forward(trimmed_id, rule.clone(), remote_host, target)
            .await
            .map_err(|e| e.to_string())?;

        // 复核启动转发期间连接是否仍然存活且属于同一纪元，防止与 disconnect/delete_host 并发造成隧道与规则泄漏
        if !self.is_same_active_connection_epoch(&slot, conn_epoch).await {
            let _ = self.tunnels.stop_forward(trimmed_id, &rule.id).await;
            self.emit_port_forwards_updated(trimmed_id).await;
            return Err(format!(
                "{ERR_HOST_OFFLINE}: 启动端口转发期间主机 `{trimmed_id}` 已断开连接或被移除，已取消本次转发"
            ));
        }

        // 将 `auto_restore == true` 的规则回写实际分配的本地端口并持久化到 hosts.json，便于断线重连后自动恢复
        if auto_restore {
            rule.local_port = dto.local_port;
            if let Some(mut saved_host) = self.store.get(trimmed_id) {
                saved_host.port_forwards.retain(|r| r.id != rule.id);
                saved_host.port_forwards.push(rule);
                if let Ok(updated) = self
                    .store
                    .update_port_forwards(trimmed_id, saved_host.port_forwards)
                {
                    slot.set_record(updated);
                }
            } else {
                let mut rec = slot.record_snapshot();
                rec.port_forwards.retain(|r| r.id != rule.id);
                rec.port_forwards.push(rule);
                slot.set_record(rec);
            }
        }

        self.emit_port_forwards_updated(trimmed_id).await;
        Ok(dto)
    }

    /// 停止指定主机的单条端口转发规则，并从持久化 `port_forwards` 中移除对应规则。
    pub async fn stop_port_forward(&self, host_id: &str, rule_id: &str) -> Result<(), String> {
        let trimmed_id = host_id.trim();
        let trimmed_rule = rule_id.trim();
        self.tunnels
            .stop_forward(trimmed_id, trimmed_rule)
            .await
            .map_err(|e| e.to_string())?;

        if let Some(mut saved_host) = self.store.get(trimmed_id) {
            let before = saved_host.port_forwards.len();
            saved_host.port_forwards.retain(|r| r.id != trimmed_rule);
            if saved_host.port_forwards.len() != before {
                if let Ok(updated) = self
                    .store
                    .update_port_forwards(trimmed_id, saved_host.port_forwards)
                {
                    if let Some(slot) = self.get_slot(trimmed_id) {
                        slot.set_record(updated);
                    }
                }
            }
        } else if let Some(slot) = self.get_slot(trimmed_id) {
            let mut rec = slot.record_snapshot();
            rec.port_forwards.retain(|r| r.id != trimmed_rule);
            slot.set_record(rec);
        }

        self.emit_port_forwards_updated(trimmed_id).await;
        Ok(())
    }

    /// 查询活跃端口转发列表（传 `Some(host_id)` 仅返回该主机，传 `None` 返回全部主机）。
    pub async fn list_port_forwards(&self, host_id: Option<&str>) -> Vec<ActiveForwardDto> {
        match host_id {
            Some(id) => self.tunnels.list_for_host(id).await,
            None => self.tunnels.list_all().await,
        }
    }

    /// 优雅关闭全部本地远程连接与本地端口转发（用于桌面端/CLI 退出；**绝不向远端发送 `shutdown` RPC**）。
    pub async fn shutdown_all(&self) {
        let all_slots: Vec<Arc<ManagedHostSlot>> = {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            guard.values().cloned().collect()
        };

        for slot in all_slots {
            let _ = self
                .disconnect_slot(&slot, true, "客户端已关闭，本地远程连接已断开")
                .await;
        }
        self.tunnels.stop_all().await;
    }

    // ------------------------------------------------------------------
    // 内部辅助方法
    // ------------------------------------------------------------------

    fn get_slot(&self, host_id: &str) -> Option<Arc<ManagedHostSlot>> {
        let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
        guard.get(host_id).cloned()
    }

    fn get_or_create_slot(&self, host: HostRecord) -> Arc<ManagedHostSlot> {
        {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            if let Some(slot) = guard.get(&host.id) {
                return Arc::clone(slot);
            }
        }
        let mut guard = self.slots.write().unwrap_or_else(|p| p.into_inner());
        Arc::clone(
            guard
                .entry(host.id.clone())
                .or_insert_with(|| Arc::new(ManagedHostSlot::new(host))),
        )
    }

    async fn resolve_host_record(&self, host_id: &str) -> Result<HostRecord, String> {
        let trimmed = host_id.trim();
        if trimmed.is_empty() || trimmed == LOCAL_HOST_ID {
            return Err(format!("无效的远程主机标识 `{trimmed}`"));
        }

        if let Some(saved) = self.store.get(trimmed) {
            return Ok(saved);
        }
        if let Some(slot) = self.get_slot(trimmed) {
            return Ok(slot.record_snapshot());
        }

        // 支持直接连接自动发现的 `~/.ssh/config` 别名（`ssh:<alias>`）或 WSL 发行版（`wsl:<distro>`）
        if let Some(alias) = trimmed.strip_prefix("ssh:").filter(|s| !s.is_empty()) {
            let alias_owned = alias.to_string();
            let found = tokio::task::spawn_blocking(move || {
                discover_ssh_config_hosts().into_iter().find(|h| {
                    h.alias == alias_owned || h.alias.eq_ignore_ascii_case(&alias_owned)
                })
            })
            .await
            .ok()
            .flatten();

            if let Some(h) = found {
                let now = Utc::now().to_rfc3339();
                return Ok(HostRecord {
                    id: trimmed.to_string(),
                    kind: HostKind::Ssh,
                    name: h.alias.clone(),
                    ssh_host: Some(h.alias),
                    ssh_user: h.user,
                    ssh_port: h.port,
                    ssh_identity_file: h.identity_file,
                    ssh_proxy_jump: h.proxy_jump,
                    ssh_extra_args: Vec::new(),
                    wsl_distro: None,
                    wsl_user: None,
                    pair_instance_id: None,
                    pair_spki_sha256: None,
                    pair_device_id: None,
                    pair_addrs: Vec::new(),
                    pair_url: None,
                    last_reachable_addr: None,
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
                });
            }
        } else if let Some(distro) = trimmed.strip_prefix("wsl:").filter(|s| !s.is_empty()) {
            let distro_owned = distro.to_string();
            let found = tokio::task::spawn_blocking(move || {
                let (supported, list) = discover_wsl_distros();
                if !supported {
                    return None;
                }
                list.into_iter().find(|d| {
                    d.name == distro_owned || d.name.eq_ignore_ascii_case(&distro_owned)
                })
            })
            .await
            .ok()
            .flatten();

            if let Some(d) = found {
                let now = Utc::now().to_rfc3339();
                return Ok(HostRecord {
                    id: trimmed.to_string(),
                    kind: HostKind::Wsl,
                    name: d.name.clone(),
                    ssh_host: None,
                    ssh_user: None,
                    ssh_port: None,
                    ssh_identity_file: None,
                    ssh_proxy_jump: None,
                    ssh_extra_args: Vec::new(),
                    wsl_distro: Some(d.name),
                    wsl_user: None,
                    pair_instance_id: None,
                    pair_spki_sha256: None,
                    pair_device_id: None,
                    pair_addrs: Vec::new(),
                    pair_url: None,
                    last_reachable_addr: None,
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
                });
            }
        }

        Err(format!("{ERR_HOST_OFFLINE}: 未找到远程主机 `{trimmed}`，请先添加或配对该主机"))
    }

    /// 校验槽位仍注册于连接池且当前活跃连接仍属于预期 `conn_epoch`。
    async fn is_same_active_connection_epoch(
        &self,
        slot: &Arc<ManagedHostSlot>,
        conn_epoch: u64,
    ) -> bool {
        let slot_registered = self
            .get_slot(&slot.host_id)
            .is_some_and(|s| Arc::ptr_eq(&s, slot));
        if !slot_registered || slot.epoch.load(Ordering::SeqCst) != conn_epoch {
            return false;
        }
        slot.active
            .lock()
            .await
            .as_ref()
            .is_some_and(|a| a.epoch == conn_epoch)
    }

    async fn disconnect_slot(
        &self,
        slot: &Arc<ManagedHostSlot>,
        mark_disconnected: bool,
        reason: &str,
    ) -> HostStatusSnapshot {
        // 先递增 epoch 并捕获本轮断开纪元；若随后有新 connect/reconnect_now 接管，严禁拆新连接或覆写状态
        let target_epoch = slot.epoch.fetch_add(1, Ordering::SeqCst) + 1;

        {
            let mut sup_guard = slot.supervisor_task.lock().await;
            if slot.epoch.load(Ordering::SeqCst) != target_epoch {
                return slot.snapshot();
            }
            if let Some((_, sup)) = sup_guard.take() {
                sup.abort();
                let _ = tokio::time::timeout(Duration::from_secs(2), sup).await;
            }
        }

        // 仅拆除 epoch <= target_epoch 的旧连接，绝不误拆新纪元已建立的活跃连接
        let stale_active = {
            let mut guard = slot.active.lock().await;
            if guard.as_ref().is_some_and(|a| a.epoch <= target_epoch) {
                guard.take()
            } else {
                None
            }
        };
        if let Some(active) = stale_active {
            active
                .teardown_local(&format!("{ERR_HOST_OFFLINE}: {reason}"))
                .await;
        }

        if slot.epoch.load(Ordering::SeqCst) != target_epoch {
            return slot.snapshot();
        }
        self.tunnels.stop_for_host(&slot.host_id).await;
        if slot.epoch.load(Ordering::SeqCst) != target_epoch {
            return slot.snapshot();
        }
        self.emit_port_forwards_updated(&slot.host_id).await;

        if mark_disconnected {
            slot.update_status_if_epoch(&self.event_tx, target_epoch, |st| {
                st.phase = HostConnectionPhase::Disconnected;
                st.message = reason.to_string();
                st.error_code = None;
                st.recoverable = true;
                st.attempt = 0;
                st.next_retry_ms = None;
                st.daemon_status = None;
            })
        } else {
            slot.snapshot()
        }
    }

    /// 触发远端以指定二进制重启 `zf daemon`：在线优先走 `daemon_restart` RPC；
    /// 当 `slot.active` 为空或 RPC 失败且主机为 SSH/WSL 时，通过 `ssh_wsl::build_remote_shell_command`
    /// 直接在远端执行 `<binary_path> daemon restart`（含 `stop` 与 `daemon.pid` 兜底清理），确保异常旧进程被替换。
    async fn trigger_remote_daemon_restart(
        &self,
        host: &HostRecord,
        slot: &Arc<ManagedHostSlot>,
        binary_path: &str,
        fallback_old_pid: Option<u32>,
        log_prefix: &str,
        log_cb: &LogCallback,
    ) -> Option<u32> {
        let mut old_pid = fallback_old_pid;
        let mut rpc_succeeded = false;

        if slot.active.lock().await.is_some() {
            match tokio::time::timeout(
                Duration::from_secs(6),
                self.call(
                    &host.id,
                    "daemon_restart",
                    serde_json::json!({ "binary_path": binary_path }),
                ),
            )
            .await
            {
                Ok(Ok(val)) => {
                    if let Some(pid) = val.get("old_pid").and_then(|v| v.as_u64()) {
                        old_pid = Some(pid as u32);
                    }
                    log_cb(format!(
                        "[{log_prefix}] 已下发 daemon_restart，等待新版本守护进程拉起并重新握手…"
                    ));
                    // 等待远端 60ms 延迟退出生效，避免过早附着到正在退出的旧进程
                    tokio::time::sleep(Duration::from_millis(260)).await;
                    rpc_succeeded = true;
                }
                Ok(Err(e)) => {
                    log_cb(format!(
                        "[{log_prefix}] RPC daemon_restart 未成功（{e}），将通过 SSH/WSL 通道直接重启远端守护进程…"
                    ));
                }
                Err(_) => {
                    log_cb(format!(
                        "[{log_prefix}] RPC daemon_restart 超时，将通过 SSH/WSL 通道直接重启远端守护进程…"
                    ));
                }
            }
        }

        if !rpc_succeeded && matches!(host.kind, HostKind::Ssh | HostKind::Wsl) {
            log_cb(format!(
                "[{log_prefix}] 正在经由 SSH/WSL 通道执行远端守护进程重启（{binary_path}）…"
            ));
            match build_remote_daemon_restart_script(host, binary_path)
                .and_then(|script| build_remote_shell_command(host, &self.data_dir, &script))
            {
                Ok(mut cmd) => {
                    cmd.stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped())
                        .kill_on_drop(true);
                    match tokio::time::timeout(
                        Duration::from_secs(REMOTE_SHELL_RESTART_TIMEOUT_SECS),
                        cmd.output(),
                    )
                    .await
                    {
                        Ok(Ok(out)) => {
                            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                            if out.status.success() {
                                log_cb(format!(
                                    "[{log_prefix}] 远端守护进程已通过 SSH/WSL 通道重启完成"
                                ));
                            } else {
                                log_cb(format!(
                                    "[{log_prefix}] 远端 SSH/WSL 重启命令返回 {:?}（{stderr}），将继续重连校验",
                                    out.status.code()
                                ));
                            }
                        }
                        Ok(Err(e)) => {
                            log_cb(format!(
                                "[{log_prefix}] 执行远端 SSH/WSL 重启命令失败：{e}"
                            ));
                        }
                        Err(_) => {
                            log_cb(format!(
                                "[{log_prefix}] 远端 SSH/WSL 重启命令超时（{REMOTE_SHELL_RESTART_TIMEOUT_SECS}s）"
                            ));
                        }
                    }
                }
                Err(e) => {
                    log_cb(format!(
                        "[{log_prefix}] 构造远端 SSH/WSL 重启命令失败：{e}"
                    ));
                }
            }
        }

        old_pid
    }

    async fn send_rpc_on_channel(
        &self,
        host_id: &str,
        out_tx: &OutboundChannel,
        pending: &PendingMap,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let id = self.next_rpc_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        pending.lock().await.insert(id, tx);

        let mut guard = PendingRequestGuard {
            id,
            pending: Arc::clone(pending),
            armed: true,
        };

        if let Err(err) = out_tx
            .send(WireMessage::Request {
                id,
                method: method.to_string(),
                params,
            })
            .await
        {
            return Err(format!("{ERR_HOST_OFFLINE}: 发送远端 RPC `{method}` 失败：{err}"));
        }

        let resp = rx
            .await
            .map_err(|_| format!("{ERR_HOST_OFFLINE}: 远端主机 `{host_id}` 连接已断开，请求 `{method}` 已取消"))?;
        guard.armed = false;
        resp
    }

    async fn query_daemon_status_best_effort(&self, host_id: &str) -> Option<DaemonStatusDto> {
        let res = tokio::time::timeout(
            Duration::from_secs(5),
            self.call_typed::<DaemonStatusDto>(host_id, "daemon_status", serde_json::json!({})),
        )
        .await;
        match res {
            Ok(Ok(dto)) => Some(dto),
            _ => self
                .get_slot(host_id)
                .and_then(|s| s.snapshot().daemon_status),
        }
    }

    async fn wait_for_fresh_handshake_after_restart(
        self: &Arc<Self>,
        host_id: &str,
        old_pid: Option<u32>,
        timeout: Duration,
    ) -> Result<HostStatusSnapshot, String> {
        let deadline = tokio::time::Instant::now() + timeout;
        let _ = self.reconnect_now(host_id).await?;
        let slot = self
            .get_slot(host_id)
            .ok_or_else(|| format!("{ERR_HOST_OFFLINE}: 未找到主机 `{host_id}` 槽位"))?;

        let mut watch_rx = slot.status_watch.subscribe();
        loop {
            let snap = slot.snapshot();
            match snap.phase {
                HostConnectionPhase::Connected => {
                    let current_pid = snap.daemon_status.as_ref().and_then(|d| d.pid);
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    match evaluate_fresh_handshake_pid(
                        old_pid,
                        current_pid,
                        remaining,
                        STALE_PID_RETRY_MARGIN,
                    ) {
                        FreshHandshakeCheck::Ready => return Ok(snap),
                        FreshHandshakeCheck::WaitAndRetry => {
                            // 若极快重连恰好附着到尚未退出完毕的旧 daemon PID，稍等后再重新附着新进程
                            tokio::time::sleep(STALE_PID_RETRY_SLEEP).await;
                            let _ = self.reconnect_now(host_id).await;
                            watch_rx = slot.status_watch.subscribe();
                            continue;
                        }
                        FreshHandshakeCheck::StalePidTimeout => {
                            return Err(format!(
                                "等待远端服务重启切换进程超时（{}s）：远端 daemon PID 仍为旧进程 {:?}，新版本未接管服务",
                                timeout.as_secs(),
                                old_pid
                            ));
                        }
                    }
                }
                HostConnectionPhase::Error => {
                    return Err(format_status_error(&snap));
                }
                HostConnectionPhase::Disconnected => {
                    return Err(format!("{ERR_HOST_OFFLINE}: 主机 `{host_id}` 连接已中止"));
                }
                HostConnectionPhase::Connecting
                | HostConnectionPhase::Probing
                | HostConnectionPhase::Deploying
                | HostConnectionPhase::Attaching
                | HostConnectionPhase::Reconnecting => {}
            }

            let now = tokio::time::Instant::now();
            if now >= deadline {
                let latest = slot.snapshot();
                return Err(format!(
                    "等待远端服务重启后重新握手超时（{}s）：{}",
                    timeout.as_secs(),
                    format_status_error(&latest)
                ));
            }
            match tokio::time::timeout_at(deadline, watch_rx.changed()).await {
                Ok(Ok(())) => continue,
                Ok(Err(_)) => return Err(format!("{ERR_HOST_OFFLINE}: 主机状态通道已关闭")),
                Err(_) => {
                    let latest = slot.snapshot();
                    return Err(format!(
                        "等待远端服务重启后重新握手超时（{}s）：{}",
                        timeout.as_secs(),
                        format_status_error(&latest)
                    ));
                }
            }
        }
    }

    fn make_slot_log_callback(&self, slot: &Arc<ManagedHostSlot>) -> LogCallback {
        let slot_c = Arc::clone(slot);
        let event_tx = self.event_tx.clone();
        Arc::new(move |line: String| {
            slot_c.push_log(&event_tx, line);
        })
    }

    async fn emit_port_forwards_updated(&self, host_id: &str) {
        let list = self.tunnels.list_for_host(host_id).await;
        if let Ok(payload) = serde_json::to_value(list) {
            let _ = self.event_tx.send(HostEventEnvelope {
                host_id: host_id.to_string(),
                event: EVENT_PORT_FORWARDS_UPDATED.to_string(),
                payload,
            });
        }
    }
}

/// 重启后握手就绪判定结果（确保旧 PID 持续未退出直至超时窗口耗尽时绝不误判成功）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FreshHandshakeCheck {
    Ready,
    WaitAndRetry,
    StalePidTimeout,
}

/// 判定已连接状态快照是否完成了重启后的进程切换。
pub(crate) fn evaluate_fresh_handshake_pid(
    old_pid: Option<u32>,
    current_pid: Option<u32>,
    remaining: Duration,
    min_retry_margin: Duration,
) -> FreshHandshakeCheck {
    match old_pid {
        Some(prev) if current_pid == Some(prev) => {
            if remaining > min_retry_margin {
                FreshHandshakeCheck::WaitAndRetry
            } else {
                FreshHandshakeCheck::StalePidTimeout
            }
        }
        _ => FreshHandshakeCheck::Ready,
    }
}

/// 构造通过 SSH/WSL 通道在远端离线或无活跃 RPC 会话时重启 `zf daemon` 的 POSIX Shell 脚本。
///
/// 严格清理本地 ZeroFlow 环境变量、校验并安全转义二进制路径与 `--data-dir`；
/// 优先执行 `<bin> daemon restart`，若异常旧进程无法响应 IPC，则降级执行 `daemon stop` 并向 `daemon.pid` 发送 `SIGTERM` 释放 IPC 套接字。
pub fn build_remote_daemon_restart_script(
    host: &HostRecord,
    remote_zf_bin: &str,
) -> Result<String> {
    let trimmed_bin = remote_zf_bin.trim();
    let bin_line = if trimmed_bin == "$HOME/.zeroflow-server/bin/zf" {
        r#"BIN="$HOME/.zeroflow-server/bin/zf""#.to_string()
    } else {
        let validated = validate_remote_binary_path(Some(trimmed_bin))?
            .ok_or_else(|| anyhow!("远端二进制路径不能为空"))?;
        format!("BIN={}", posix_shell_quote(validated))
    };

    let (data_dir_setup, data_dir_flag) = match host
        .remote_data_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(dir) => {
            if dir.chars().any(char::is_control) {
                bail!("远端数据目录 (remote_data_dir) 不能包含控制字符");
            }
            if dir.starts_with('-') {
                bail!("远端数据目录 (remote_data_dir) 不能以 '-' 开头：{dir}");
            }
            let quoted = posix_shell_quote(dir);
            (
                format!(
                    r#"DATA_DIR={quoted}
case "$DATA_DIR" in
  "~/"*) DATA_DIR="$HOME/${{DATA_DIR#~/}}" ;;
esac"#
                ),
                r#" --data-dir "$DATA_DIR""#,
            )
        }
        None => (r#"DATA_DIR="$HOME/.zeroflow""#.to_string(), ""),
    };

    Ok(format!(
        r#"unset {LOCAL_ZF_ENV_VARS}
export PATH="$HOME/.zeroflow-server/bin:$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:$PATH"
{bin_line}
case "$BIN" in
  "~/"*) BIN="$HOME/${{BIN#~/}}" ;;
esac
{data_dir_setup}
if ! "$BIN" daemon restart{data_dir_flag}; then
  "$BIN" daemon stop{data_dir_flag} || true
  if [ -f "$DATA_DIR/daemon.pid" ]; then
    OLD_PID=$(tr -dc '0-9' < "$DATA_DIR/daemon.pid" 2>/dev/null || true)
    if [ -n "$OLD_PID" ] && kill -0 "$OLD_PID" 2>/dev/null; then
      kill -TERM "$OLD_PID" 2>/dev/null || true
      sleep 1
    fi
  fi
fi"#
    ))
}

/// 校验远端存在活跃工作流时是否需要二次确认（未传 `force = true` 时返回含 `CONFIRM_ACTIVE_FLOWS` 的错误）。
pub fn check_active_flows_guard(
    host_label: &str,
    active_flows: usize,
    force: bool,
    action_label: &str,
) -> Result<(), String> {
    if active_flows > 0 && !force {
        return Err(format!(
            "{ERR_CONFIRM_ACTIVE_FLOWS}: 远端主机 `{host_label}` 当前有 {active_flows} 个正在运行的工作流，请确认是否强制{action_label}"
        ));
    }
    Ok(())
}

/// 严格校验重启/停止守护进程前的活跃工作流状态：
/// 当 `force == false` 且无法获取远端 `daemon_status` 时（`None`），拒绝静默执行并要求显式 `force = true` 确认。
pub fn verify_daemon_active_flows(
    host_label: &str,
    status: Option<&DaemonStatusDto>,
    force: bool,
    action_label: &str,
) -> Result<(), String> {
    if force {
        return Ok(());
    }
    match status {
        Some(st) => check_active_flows_guard(host_label, st.active_flows, false, action_label),
        None => Err(format!(
            "{ERR_CONFIRM_ACTIVE_FLOWS}: 无法确认远端主机 `{host_label}` 当前活跃工作流数量，请确认后传入 force=true 再{action_label}"
        )),
    }
}

/// 格式化 `HostStatusSnapshot` 中的错误码与可读消息。
fn format_status_error(snap: &HostStatusSnapshot) -> String {
    match snap.error_code.as_deref() {
        Some(code) if !snap.message.contains(code) => format!("{code}: {}", snap.message),
        _ => snap.message.clone(),
    }
}

/// 从 `HostConfigInput` 构造用于连接测试的临时 `HostRecord`。
fn host_record_from_input(input: &HostConfigInput) -> Result<HostRecord, String> {
    let now = Utc::now().to_rfc3339();
    let id = input
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| match input.kind {
            HostKind::Ssh => {
                let h = input
                    .ssh_host
                    .as_deref()
                    .unwrap_or(&input.name)
                    .trim()
                    .to_lowercase();
                format!("ssh:{h}")
            }
            HostKind::Wsl => {
                let d = input
                    .wsl_distro
                    .as_deref()
                    .unwrap_or(&input.name)
                    .trim()
                    .to_string();
                format!("wsl:{d}")
            }
            HostKind::Local | HostKind::Paired => "invalid".to_string(),
        });

    if id.ends_with(':') || id == LOCAL_HOST_ID {
        return Err("主机地址或发行版名称不能为空".to_string());
    }

    Ok(HostRecord {
        id,
        kind: input.kind,
        name: if input.name.trim().is_empty() {
            input
                .ssh_host
                .clone()
                .or_else(|| input.wsl_distro.clone())
                .unwrap_or_else(|| "test-host".to_string())
        } else {
            input.name.trim().to_string()
        },
        ssh_host: input.ssh_host.clone(),
        ssh_user: input.ssh_user.clone(),
        ssh_port: input.ssh_port,
        ssh_identity_file: input.ssh_identity_file.clone(),
        ssh_proxy_jump: input.ssh_proxy_jump.clone(),
        ssh_extra_args: input.ssh_extra_args.clone(),
        wsl_distro: input.wsl_distro.clone(),
        wsl_user: input.wsl_user.clone(),
        pair_instance_id: None,
        pair_spki_sha256: None,
        pair_device_id: None,
        pair_addrs: Vec::new(),
        pair_url: None,
        last_reachable_addr: None,
        credential_ref: None,
        remote_binary_path: input.remote_binary_path.clone(),
        local_server_binary: input.local_server_binary.clone(),
        remote_data_dir: input.remote_data_dir.clone(),
        default_workspace_path: input.default_workspace_path.clone(),
        bootstrap_command: input.bootstrap_command.clone(),
        port_forwards: input.port_forwards.clone().unwrap_or_default(),
        last_connected_at: None,
        created_at: now.clone(),
        updated_at: now,
    })
}

/// 单次成功握手后的会话安装材料。
struct EstablishedSession {
    protocol: u32,
    host_info: HostInfoDto,
    connected_addr: Option<String>,
    remote_binary_used: Option<String>,
    active: ActiveHostConnection,
    drop_rx: mpsc::Receiver<SessionDropEvent>,
}

/// 单机后台监督协程：负责建连、Ready 现场恢复、断线检测、致命错误停机与指数退避重连循环。
async fn run_host_supervisor(
    mgr: Arc<HostManager>,
    slot: Arc<ManagedHostSlot>,
    epoch: u64,
) {
    let mut backoff_attempt: u32 = 0;

    loop {
        if slot.epoch.load(Ordering::SeqCst) != epoch {
            break;
        }

        // 每轮尝试均从存储加载最新配置（同步最新的端口转发规则、地址与配对凭据）
        let host = if let Some(fresh) = mgr.store.get(&slot.host_id) {
            slot.set_record(fresh.clone());
            fresh
        } else {
            slot.record_snapshot()
        };

        let establish_res = match host.kind {
            HostKind::Paired => establish_wss_session(&mgr, &slot, &host, epoch).await,
            HostKind::Ssh | HostKind::Wsl => {
                establish_ssh_wsl_session(&mgr, &slot, &host, epoch).await
            }
            HostKind::Local => Err(ConnectFailure::fatal(
                ERR_UNREACHABLE,
                "本机不支持建立远程连接",
            )),
        };

        if slot.epoch.load(Ordering::SeqCst) != epoch {
            if let Ok(est) = establish_res {
                est.active
                    .teardown_local("连接已取消")
                    .await;
            }
            break;
        }

        let failure_for_retry = match establish_res {
            Ok(mut established) => {
                // 校验线协议版本（主版本不兼容必须立即停在 Error，禁止循环重试）
                if established.protocol != PROTOCOL_VERSION {
                    let msg = format!(
                        "{ERR_PROTOCOL_MISMATCH}: 远端协议版本不兼容（远端 v{}，本地期望 v{PROTOCOL_VERSION}）",
                        established.protocol
                    );
                    established.active.teardown_local(&msg).await;
                    slot.push_log(&mgr.event_tx, format!("[ERROR] {msg}"));
                    transition_slot_to_fatal_error(
                        &mgr,
                        &slot,
                        epoch,
                        ERR_PROTOCOL_MISMATCH,
                        msg,
                    )
                    .await;
                    break;
                }

                // 在持锁状态下复核 epoch 后安装活跃连接，彻底杜绝 disconnect 并发竞态留下僵尸连接
                let out_tx = established.active.out_tx.clone();
                let pending = Arc::clone(&established.active.pending);
                let wss_bridge = established.active.wss_bridge.clone();
                let wss_control = established.active.wss_control.clone();
                let install_res = {
                    let mut guard = slot.active.lock().await;
                    if slot.epoch.load(Ordering::SeqCst) != epoch {
                        Err(established.active)
                    } else {
                        Ok(guard.replace(established.active))
                    }
                };
                match install_res {
                    Ok(Some(prev)) => prev.teardown_local("被新连接替代").await,
                    Ok(None) => {}
                    Err(stale) => {
                        stale.teardown_local("连接已取消").await;
                        break;
                    }
                }

                // Ready 后现场恢复：并发监听 drop_rx，一旦提前断线或收到 4401 TOKEN_REVOKED 立即中止初始化并不拉起端口转发
                let mut early_drop: Option<SessionDropEvent> = None;

                let daemon_status: Option<DaemonStatusDto> = tokio::select! {
                    biased;
                    maybe_drop = established.drop_rx.recv() => {
                        early_drop = Some(maybe_drop.unwrap_or_else(|| {
                            SessionDropEvent::retryable(
                                ERR_CONNECTION_CLOSED,
                                "初始化期间与远端主机的连接已断开",
                            )
                        }));
                        None
                    }
                    res = tokio::time::timeout(
                        Duration::from_secs(4),
                        mgr.send_rpc_on_channel(
                            &host.id,
                            &out_tx,
                            &pending,
                            "daemon_status",
                            serde_json::json!({}),
                        ),
                    ) => match res {
                        Ok(Ok(val)) => serde_json::from_value::<DaemonStatusDto>(val).ok(),
                        _ => None,
                    }
                };

                if early_drop.is_none() && slot.epoch.load(Ordering::SeqCst) == epoch {
                    if let Some(default_ws) = host
                        .default_workspace_path
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        let ws_name = default_ws
                            .trim_end_matches(['/', '\\'])
                            .rsplit(['/', '\\'])
                            .next()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("remote-project");
                        tokio::select! {
                            biased;
                            maybe_drop = established.drop_rx.recv() => {
                                early_drop = Some(maybe_drop.unwrap_or_else(|| {
                                    SessionDropEvent::retryable(
                                        ERR_CONNECTION_CLOSED,
                                        "初始化期间与远端主机的连接已断开",
                                    )
                                }));
                            }
                            _ = tokio::time::timeout(
                                Duration::from_secs(5),
                                mgr.send_rpc_on_channel(
                                    &host.id,
                                    &out_tx,
                                    &pending,
                                    "register_workspace",
                                    serde_json::json!({
                                        "name": ws_name,
                                        "root_path": default_ws,
                                    }),
                                ),
                            ) => {}
                        }
                    }
                }

                if early_drop.is_none() {
                    if let Ok(ev) = established.drop_rx.try_recv() {
                        early_drop = Some(ev);
                    }
                }

                // 仅在会话仍存活且纪元有效时恢复标记 `auto_restore == true` 的端口转发规则
                let has_auto_restore = host.port_forwards.iter().any(|r| r.auto_restore);
                if early_drop.is_none()
                    && has_auto_restore
                    && slot.epoch.load(Ordering::SeqCst) == epoch
                {
                    let target_opt = match host.kind {
                        HostKind::Paired => wss_bridge
                            .clone()
                            .map(|bridge| TunnelTarget::Wss { bridge }),
                        HostKind::Ssh => Some(TunnelTarget::Ssh {
                            host: host.clone(),
                            data_dir: mgr.data_dir.clone(),
                        }),
                        HostKind::Wsl | HostKind::Local => None,
                    };
                    if let Some(target) = target_opt {
                        let restored = tokio::select! {
                            biased;
                            maybe_drop = established.drop_rx.recv() => {
                                early_drop = Some(maybe_drop.unwrap_or_else(|| {
                                    SessionDropEvent::retryable(
                                        ERR_CONNECTION_CLOSED,
                                        "恢复端口转发期间与远端主机的连接已断开",
                                    )
                                }));
                                if slot.epoch.load(Ordering::SeqCst) == epoch {
                                    mgr.tunnels.stop_for_host(&host.id).await;
                                }
                                Vec::new()
                            }
                            list = mgr.tunnels.restore_for_host(&host.id, &host.port_forwards, target) => list,
                        };
                        if early_drop.is_none()
                            && slot.epoch.load(Ordering::SeqCst) == epoch
                            && !restored.is_empty()
                        {
                            slot.push_log(
                                &mgr.event_tx,
                                format!("[Tunnel] 已自动恢复 {} 条端口转发规则", restored.len()),
                            );
                            mgr.emit_port_forwards_updated(&host.id).await;
                        }
                    }
                }

                if slot.epoch.load(Ordering::SeqCst) != epoch {
                    teardown_slot_active_for_epoch(&slot, epoch, "连接已取消").await;
                    break;
                }

                if early_drop.is_none() {
                    if let Ok(ev) = established.drop_rx.try_recv() {
                        early_drop = Some(ev);
                    }
                }

                // 仅在确认会话存活后才写入 mark_connected / last_reachable_addr 并广播 Connected，避免虚报在线
                let drop_event = if let Some(early) = early_drop {
                    early
                } else {
                    let _ = mgr.store.mark_connected(&host.id);
                    if let Some(ref addr) = established.connected_addr {
                        let _ = mgr.store.update_last_reachable_addr(&host.id, addr);
                    }
                    backoff_attempt = 0;
                    let host_info = established.host_info;
                    let upgrade_available = is_upgrade_available(
                        Some(&host_info.zf_version),
                        env!("CARGO_PKG_VERSION"),
                    );
                    slot.push_log(
                        &mgr.event_tx,
                        format!(
                            "[Connected] 已连接 {}@{} ({}/{}), version={}, protocol={}",
                            host_info.username,
                            host_info.hostname,
                            host_info.os,
                            host_info.arch,
                            host_info.zf_version,
                            established.protocol
                        ),
                    );
                    let _ = slot.update_status_if_epoch(&mgr.event_tx, epoch, |st| {
                        st.phase = HostConnectionPhase::Connected;
                        st.message = format!("已连接 {}", host_info.hostname);
                        st.error_code = None;
                        st.recoverable = true;
                        st.attempt = 0;
                        st.next_retry_ms = None;
                        st.detected_os = Some(host_info.os.clone());
                        st.detected_arch = Some(host_info.arch.clone());
                        if let Some(ref used) = established.remote_binary_used {
                            st.remote_binary_used = Some(used.clone());
                        }
                        st.remote_protocol = Some(established.protocol);
                        st.remote_version = Some(host_info.zf_version.clone());
                        st.upgrade_available = upgrade_available;
                        st.host_info = Some(host_info);
                        st.daemon_status = daemon_status;
                    });

                    // 阻塞等待连接意外中断信号（读 EOF / WS Close / 4401 TOKEN_REVOKED / 连续 2 次心跳超时）
                    match established.drop_rx.recv().await {
                        Some(ev) => ev,
                        None => SessionDropEvent::retryable(
                            ERR_CONNECTION_CLOSED,
                            "与远端主机的连接已断开",
                        ),
                    }
                };

                // 复核 WSS 控制句柄上的权威吊销原因，防止并发断流掩盖 4401 TOKEN_REVOKED
                let drop_event = if let Some(ref ctrl) = wss_control {
                    if let Some(WssDisconnectReason::TokenRevoked(msg)) = ctrl.disconnect_reason() {
                        SessionDropEvent::fatal(ERR_TOKEN_REVOKED, msg)
                    } else {
                        drop_event
                    }
                } else {
                    drop_event
                };

                teardown_slot_active_for_epoch(
                    &slot,
                    epoch,
                    &format!("{ERR_HOST_OFFLINE}: {}", drop_event.message),
                )
                .await;

                if slot.epoch.load(Ordering::SeqCst) != epoch {
                    break;
                }

                if drop_event.fatal || is_fatal_error_code(drop_event.code) {
                    slot.push_log(&mgr.event_tx, format!("[ERROR] {}", drop_event.message));
                    transition_slot_to_fatal_error(
                        &mgr,
                        &slot,
                        epoch,
                        drop_event.code,
                        drop_event.message,
                    )
                    .await;
                    break;
                }

                slot.push_log(&mgr.event_tx, format!("[Disconnect] {}", drop_event.message));
                ConnectFailure::retryable(drop_event.code, drop_event.message)
            }
            Err(failure) => {
                if failure.fatal || is_fatal_error_code(failure.code) {
                    slot.push_log(&mgr.event_tx, format!("[ERROR] {}", failure.message));
                    transition_slot_to_fatal_error(
                        &mgr,
                        &slot,
                        epoch,
                        failure.code,
                        failure.message,
                    )
                    .await;
                    break;
                }
                slot.push_log(&mgr.event_tx, format!("[WARN] {}", failure.message));
                failure
            }
        };

        if slot.epoch.load(Ordering::SeqCst) != epoch {
            break;
        }

        // 进入指数退避重连状态：`1s -> 2s -> 4s -> 8s -> 15s -> 30s`（±20% 抖动）
        backoff_attempt = backoff_attempt.saturating_add(1);
        let delay_ms = compute_backoff_ms(backoff_attempt);
        let retry_secs = (delay_ms as f64) / 1000.0;
        let _ = slot.update_status_if_epoch(&mgr.event_tx, epoch, |st| {
            st.phase = HostConnectionPhase::Reconnecting;
            st.error_code = Some(failure_for_retry.code.to_string());
            st.recoverable = true;
            st.attempt = backoff_attempt;
            st.next_retry_ms = Some(delay_ms);
            st.daemon_status = None;
            st.message = format!(
                "{}（第 {} 次重连，{:.1}s 后重试）",
                failure_for_retry.message, backoff_attempt, retry_secs
            );
        });

        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
}

async fn transition_slot_to_fatal_error(
    mgr: &HostManager,
    slot: &Arc<ManagedHostSlot>,
    epoch: u64,
    code: &str,
    message: String,
) {
    // 必须先校验 epoch 再停止端口转发，防止旧纪元致命回调误清已被新连接重建的隧道
    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return;
    }
    mgr.tunnels.stop_for_host(&slot.host_id).await;
    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return;
    }
    mgr.emit_port_forwards_updated(&slot.host_id).await;
    let _ = slot.update_status_if_epoch(&mgr.event_tx, epoch, |st| {
        st.phase = HostConnectionPhase::Error;
        st.error_code = Some(code.to_string());
        st.recoverable = false;
        st.attempt = 0;
        st.next_retry_ms = None;
        st.daemon_status = None;
        st.message = message;
    });
}

async fn teardown_slot_active_for_epoch(slot: &Arc<ManagedHostSlot>, epoch: u64, reason: &str) {
    let taken = {
        let mut guard = slot.active.lock().await;
        if guard.as_ref().is_some_and(|a| a.epoch == epoch) {
            guard.take()
        } else {
            None
        }
    };
    if let Some(active) = taken {
        active.teardown_local(reason).await;
    }
}

/// 建立配对主机的 TLS 1.3 WSS 会话。
async fn establish_wss_session(
    mgr: &Arc<HostManager>,
    slot: &Arc<ManagedHostSlot>,
    host: &HostRecord,
    epoch: u64,
) -> std::result::Result<EstablishedSession, ConnectFailure> {
    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Connecting;
        st.message = format!("正在建立 TLS 1.3 WSS 连接（{}）…", host.display_address());
        st.error_code = None;
        st.next_retry_ms = None;
    });
    slot.push_log(
        &mgr.event_tx,
        format!("[WSS] 开始连接配对主机 {}（{}）", host.name, host.display_address()),
    );

    let token = match mgr.store.get_paired_token(&host.id) {
        Ok(Some(t)) if !t.trim().is_empty() => t,
        Ok(_) => {
            return Err(ConnectFailure::fatal(
                ERR_AUTH_FAILED,
                format!(
                    "{ERR_AUTH_FAILED}: 密钥保险箱中未找到主机 `{}` 的设备令牌，请重新配对",
                    host.name
                ),
            ));
        }
        Err(e) => {
            return Err(ConnectFailure::fatal(
                ERR_AUTH_FAILED,
                format!("{ERR_AUTH_FAILED}: 解密设备令牌失败：{e}"),
            ));
        }
    };

    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return Err(ConnectFailure::retryable(ERR_CONNECTION_CLOSED, "连接已取消"));
    }

    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Attaching;
        st.message = format!("正在执行 WSS 设备认证与协议握手（{}）…", host.display_address());
    });

    let session: WssSessionHandle = match connect_wss_session(host, &token).await {
        Ok(s) => s,
        Err(err) => {
            let text = err.to_string();
            let (code, fatal) = classify_error_code(&text);
            return Err(ConnectFailure {
                code,
                message: text,
                fatal,
            });
        }
    };

    let protocol = session.protocol;
    let host_info = session.host_info.clone();
    let connected_addr = session.connected_addr.clone();
    let (text_tx, mut text_rx, tunnel_bridge, control) = session.split();

    let out_tx = OutboundChannel::Wss(text_tx);
    let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let (drop_tx, drop_rx) = mpsc::channel::<SessionDropEvent>(4);

    // WSS 文本读协程：分发 RPC 响应、事件流与心跳 Pong，同时精准捕获 4401 TOKEN_REVOKED
    let reader_mgr = Arc::clone(mgr);
    let reader_slot = Arc::clone(slot);
    let reader_out = out_tx.clone();
    let reader_pending = Arc::clone(&pending);
    let reader_pongs = Arc::clone(&pongs);
    let reader_control = control.clone();
    let reader_drop_tx = drop_tx.clone();
    let reader_task = tokio::spawn(async move {
        loop {
            match text_rx.recv().await {
                Ok(Some(msg)) => {
                    dispatch_inbound_wire_message(
                        &reader_mgr,
                        &reader_slot,
                        &reader_out,
                        &reader_pending,
                        &reader_pongs,
                        msg,
                    )
                    .await;
                }
                Ok(None) => {
                    let (fail_msg, drop_ev) = match reader_control.disconnect_reason() {
                        Some(WssDisconnectReason::ClientClosed) => (
                            format!("{ERR_HOST_OFFLINE}: 本地已主动关闭 WSS 连接"),
                            None,
                        ),
                        Some(WssDisconnectReason::TokenRevoked(m)) => (
                            format!("{ERR_HOST_OFFLINE}: {m}"),
                            Some(SessionDropEvent::fatal(ERR_TOKEN_REVOKED, m)),
                        ),
                        Some(other) => {
                            let text = other.to_string();
                            (
                                format!("{ERR_HOST_OFFLINE}: {text}"),
                                Some(SessionDropEvent::retryable(ERR_CONNECTION_CLOSED, text)),
                            )
                        }
                        None => (
                            format!("{ERR_HOST_OFFLINE}: 远端 WSS 会话已关闭"),
                            Some(SessionDropEvent::retryable(
                                ERR_CONNECTION_CLOSED,
                                "远端 WSS 会话已关闭",
                            )),
                        ),
                    };
                    fail_all_pending(&reader_pending, &reader_pongs, &fail_msg).await;
                    if let Some(ev) = drop_ev {
                        let _ = reader_drop_tx.send(ev).await;
                    }
                    break;
                }
                Err(err) => {
                    let text = err.to_string();
                    let ev = match reader_control.disconnect_reason() {
                        Some(WssDisconnectReason::TokenRevoked(m)) => {
                            SessionDropEvent::fatal(ERR_TOKEN_REVOKED, m)
                        }
                        _ => {
                            let (code, fatal) = classify_error_code(&text);
                            if fatal {
                                SessionDropEvent::fatal(code, text)
                            } else {
                                SessionDropEvent::retryable(code, text)
                            }
                        }
                    };
                    let fail_msg = format!("{ERR_HOST_OFFLINE}: {}", ev.message);
                    fail_all_pending(&reader_pending, &reader_pongs, &fail_msg).await;
                    let _ = reader_drop_tx.send(ev).await;
                    break;
                }
            }
        }
    });

    let heartbeat_task = spawn_heartbeat_task(
        Arc::clone(mgr),
        Arc::clone(slot),
        epoch,
        out_tx.clone(),
        Arc::clone(&pongs),
        drop_tx,
    );

    Ok(EstablishedSession {
        protocol,
        host_info,
        connected_addr: Some(connected_addr),
        remote_binary_used: None,
        active: ActiveHostConnection {
            epoch,
            out_tx,
            pending,
            pongs,
            wss_bridge: Some(tunnel_bridge),
            wss_control: Some(control),
            ssh_child: None,
            tasks: vec![reader_task, heartbeat_task],
        },
        drop_rx,
    })
}

/// 建立 SSH / WSL 远端会话（探活 → 四级自动部署 → `zf serve --attach` 附着 → Ready 握手）。
async fn establish_ssh_wsl_session(
    mgr: &Arc<HostManager>,
    slot: &Arc<ManagedHostSlot>,
    host: &HostRecord,
    epoch: u64,
) -> std::result::Result<EstablishedSession, ConnectFailure> {
    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Probing;
        st.message = format!("正在探测远端环境（{}）…", host.display_address());
        st.error_code = None;
        st.next_retry_ms = None;
    });
    slot.push_log(
        &mgr.event_tx,
        format!(
            "[Remote] 开始连接 {:?} 主机：{}",
            host.kind,
            host.display_address()
        ),
    );

    // 1. 探测远端 OS/Arch 与已安装的 `zf`
    let mut probe = match probe_remote(host, &mgr.data_dir).await {
        Ok(p) => p,
        Err(e) => {
            let text = e.to_string();
            let (code, fatal) = classify_error_code(&text);
            return Err(ConnectFailure {
                code,
                message: text,
                fatal,
            });
        }
    };

    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return Err(ConnectFailure::retryable(ERR_CONNECTION_CLOSED, "连接已取消"));
    }

    for line in &probe.raw_logs {
        slot.push_log(&mgr.event_tx, line.clone());
    }
    slot.push_log(
        &mgr.event_tx,
        format!(
            "[Probe] 远端主机：{}@{} ({}/{}) HOME={}",
            probe.username, probe.hostname, probe.os, probe.arch, probe.home_dir
        ),
    );

    let expected_cache = expected_local_binary_path(&mgr.data_dir, &probe.os, &probe.arch);
    let local_sources = resolve_local_source_roots();
    let can_auto_rustup =
        probe.has_curl && probe.has_tar && local_sources.is_some() && !probe.has_cargo;

    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.detected_os = Some(probe.os.clone());
        st.detected_arch = Some(probe.arch.clone());
        st.checked_paths = probe.checked_paths.clone();
        st.expected_local_binary_path = Some(expected_cache.display().to_string());
        st.remote_has_cargo = probe.has_cargo;
        st.remote_has_curl = probe.has_curl;
        st.can_auto_install_rust = can_auto_rustup;
    });

    let log_cb = mgr.make_slot_log_callback(slot);

    // 2. 定位或四级自动部署远端 `zf`
    let remote_zf_bin = if let Some(bin) = probe.zf_binary.clone() {
        slot.push_log(
            &mgr.event_tx,
            format!(
                "[Probe] 发现远端 zf：{bin}（version={}, protocol={}, attach={}）",
                probe.zf_version.as_deref().unwrap_or("未知"),
                probe.zf_protocol.unwrap_or(0),
                probe.supports_attach
            ),
        );
        if probe.zf_protocol.is_some_and(|p| p != PROTOCOL_VERSION) || !probe.supports_attach {
            return Err(ConnectFailure::fatal(
                ERR_PROTOCOL_MISMATCH,
                format!(
                    "{ERR_PROTOCOL_MISMATCH}: 远端 zf（version={}, protocol={}, supports_attach={}）不支持常驻附着协议 v{}，请点击「一键升级」更新远端 zf",
                    probe.zf_version.as_deref().unwrap_or("未知"),
                    probe.zf_protocol.unwrap_or(0),
                    probe.supports_attach,
                    PROTOCOL_VERSION
                ),
            ));
        }
        bin
    } else if let Some(local_bin) =
        find_local_server_binary(host, &mgr.data_dir, &probe.os, &probe.arch)
    {
        let _ = slot.update_status(&mgr.event_tx, |st| {
            st.phase = HostConnectionPhase::Deploying;
            st.message = format!(
                "远端未检测到 zf，正在自动上传预编译二进制 {}…",
                local_bin.display()
            );
        });
        deployer::upgrade_remote_binary_atomic(host, &mgr.data_dir, &local_bin, &log_cb)
            .await
            .map_err(|e| ConnectFailure::fatal(ERR_DEPLOY_FAILED, format!("自动部署远端 zf 失败：{e}")))?
    } else if let Some(url_tpl) = std::env::var("ZEROFLOW_REMOTE_DOWNLOAD_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let _ = slot.update_status(&mgr.event_tx, |st| {
            st.phase = HostConnectionPhase::Deploying;
            st.message = "远端未检测到 zf，正在自动下载预编译二进制…".to_string();
        });
        let installed = deployer::download_binary_from_url_on_remote(
            host,
            &mgr.data_dir,
            &url_tpl,
            &probe.os,
            &probe.arch,
            &log_cb,
        )
        .await
        .map_err(|e| ConnectFailure::fatal(ERR_DEPLOY_FAILED, format!("自动下载远端 zf 失败：{e}")))?;
        let _ = deployer::pull_binary_to_local_cache(
            host,
            &mgr.data_dir,
            &installed,
            &probe.os,
            &probe.arch,
            &log_cb,
        )
        .await;
        installed
    } else if let Some(boot_cmd) = host
        .bootstrap_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let _ = slot.update_status(&mgr.event_tx, |st| {
            st.phase = HostConnectionPhase::Deploying;
            st.message = "正在远端执行自定义初始化命令…".to_string();
        });
        slot.push_log(&mgr.event_tx, format!("[Bootstrap] 执行：{boot_cmd}"));
        let logs = deployer::run_remote_bootstrap_command(host, &mgr.data_dir, boot_cmd)
            .await
            .map_err(|e| ConnectFailure::fatal(ERR_BOOTSTRAP_FAILED, e.to_string()))?;
        for l in logs {
            slot.push_log(&mgr.event_tx, l);
        }
        probe = probe_remote(host, &mgr.data_dir)
            .await
            .map_err(|e| ConnectFailure::fatal(ERR_SERVER_BINARY_MISSING, format!("初始化后复检远端失败：{e}")))?;
        let bin = probe.zf_binary.clone().ok_or_else(|| {
            ConnectFailure::fatal(
                ERR_SERVER_BINARY_MISSING,
                "初始化命令执行完成，但仍未检测到支持 `zf serve` 的二进制",
            )
        })?;
        if probe.zf_protocol.is_some_and(|p| p != PROTOCOL_VERSION) || !probe.supports_attach {
            return Err(ConnectFailure::fatal(
                ERR_PROTOCOL_MISMATCH,
                format!(
                    "{ERR_PROTOCOL_MISMATCH}: 初始化命令安装的 zf（version={}, protocol={}, supports_attach={}）不支持常驻附着协议 v{}",
                    probe.zf_version.as_deref().unwrap_or("未知"),
                    probe.zf_protocol.unwrap_or(0),
                    probe.supports_attach,
                    PROTOCOL_VERSION
                ),
            ));
        }
        bin
    } else if let Some((ref zf_root, ref zpf_root)) = local_sources {
        let allow_rustup = slot.allow_rustup_install.load(Ordering::SeqCst);
        if probe.has_tar && (probe.has_cargo || (allow_rustup && probe.has_curl)) {
            let msg = if probe.has_cargo {
                format!(
                    "远端 ({}/{}) 未安装 zf，正在自动同步源码并编译安装…",
                    probe.os, probe.arch
                )
            } else {
                format!(
                    "正在为远端 ({}/{}) 自动安装 Rust 工具链并编译部署 zf…",
                    probe.os, probe.arch
                )
            };
            let _ = slot.update_status(&mgr.event_tx, |st| {
                st.phase = HostConnectionPhase::Deploying;
                st.message = msg;
            });
            let installed = deployer::sync_and_build_on_remote(
                host,
                &mgr.data_dir,
                zf_root,
                zpf_root,
                allow_rustup && !probe.has_cargo,
                &log_cb,
            )
            .await
            .map_err(|e| {
                ConnectFailure::fatal(ERR_DEPLOY_FAILED, format!("自动编译安装远端 zf 失败：{e}"))
            })?;
            let _ = deployer::pull_binary_to_local_cache(
                host,
                &mgr.data_dir,
                &installed,
                &probe.os,
                &probe.arch,
                &log_cb,
            )
            .await;
            installed
        } else if host.kind == HostKind::Ssh && probe.os == "linux" && cfg!(windows) {
            let _ = slot.update_status(&mgr.event_tx, |st| {
                st.phase = HostConnectionPhase::Deploying;
                st.message = format!(
                    "远端 SSH ({}/{}) 缺少 cargo，正在检查能否借用本机 WSL 自动构建并上传 zf…",
                    probe.os, probe.arch
                );
            });
            if let Some(cached_bin) = deployer::try_build_via_local_wsl_for_linux_ssh(
                &mgr.data_dir,
                &probe.os,
                &probe.arch,
                zf_root,
                zpf_root,
                &log_cb,
            )
            .await
            {
                deployer::upgrade_remote_binary_atomic(host, &mgr.data_dir, &cached_bin, &log_cb)
                    .await
                    .map_err(|e| {
                        ConnectFailure::fatal(
                            ERR_DEPLOY_FAILED,
                            format!("上传 WSL 构建的 zf 失败：{e}"),
                        )
                    })?
            } else {
                return Err(ConnectFailure::fatal(
                    ERR_SERVER_BINARY_MISSING,
                    format!(
                        "远端主机（{}/{}）尚未安装 zf 且缺少 cargo 工具链（可启用自动安装 Rust 或上传本地预编译二进制）",
                        probe.os, probe.arch
                    ),
                ));
            }
        } else {
            return Err(ConnectFailure::fatal(
                ERR_SERVER_BINARY_MISSING,
                format!(
                    "远端主机（{}/{}）尚未安装 zf 且缺少 {} 工具链",
                    probe.os,
                    probe.arch,
                    if !probe.has_cargo { "cargo" } else { "tar" }
                ),
            ));
        }
    } else {
        return Err(ConnectFailure::fatal(
            ERR_SERVER_BINARY_MISSING,
            format!(
                "远端主机（{}/{}）尚未安装支持 `zf serve` 的二进制，且本机缓存目录 `{}` 中无对应平台产物",
                probe.os,
                probe.arch,
                expected_cache.display()
            ),
        ));
    };

    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return Err(ConnectFailure::retryable(ERR_CONNECTION_CLOSED, "连接已取消"));
    }

    // 3. 拉起远端 `zf serve --attach`（仅附着至常驻守护进程，断连不终止远端服务）
    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Attaching;
        st.remote_binary_used = Some(remote_zf_bin.clone());
        st.message = format!("正在附着远端 ZeroFlow 守护进程（{remote_zf_bin}）…");
    });
    slot.push_log(
        &mgr.event_tx,
        format!("[Attach] 启动附着通道：{remote_zf_bin} serve --attach"),
    );

    let mut child = spawn_remote_attach(host, &mgr.data_dir, &remote_zf_bin)
        .map_err(|e| ConnectFailure::retryable(ERR_UNREACHABLE, e.to_string()))?;

    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| ConnectFailure::retryable(ERR_HANDSHAKE_FAILED, "无法获取远端进程 stdin"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| ConnectFailure::retryable(ERR_HANDSHAKE_FAILED, "无法获取远端进程 stdout"))?;
    let child_stderr = child.stderr.take();

    let stderr_slot = Arc::clone(slot);
    let stderr_event_tx = mgr.event_tx.clone();
    let stderr_task = AbortOnDropHandle::new(tokio::spawn(async move {
        if let Some(stderr) = child_stderr {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if stderr_slot.epoch.load(Ordering::SeqCst) != epoch {
                            break;
                        }
                        let t = line.trim();
                        if !t.is_empty() {
                            stderr_slot.push_log(&stderr_event_tx, format!("[remote] {t}"));
                        }
                    }
                }
            }
        }
    }));

    // 4. 等待 `WireMessage::Ready` 握手帧（自动忽略 shell banner / MOTD 非协议行）
    let mut stdout_reader = BufReader::new(child_stdout);
    let ready_res = tokio::time::timeout(Duration::from_secs(ATTACH_READY_TIMEOUT_SECS), async {
        let mut line = String::new();
        loop {
            line.clear();
            let n = stdout_reader.read_line(&mut line).await?;
            if n == 0 {
                bail!("远端 `zf serve --attach` 在完成握手前已退出");
            }
            if let Some(parsed) = decode_wire_frame(&line) {
                match parsed {
                    Ok(WireMessage::Ready { protocol, host }) => return Ok((protocol, host)),
                    Ok(other) => {
                        slot.push_log(&mgr.event_tx, format!("[handshake] 收到非预期帧: {other:?}"));
                    }
                    Err(e) => {
                        slot.push_log(&mgr.event_tx, format!("[handshake] 协议帧解析失败: {e}"));
                    }
                }
            } else {
                let t = line.trim();
                if !t.is_empty() {
                    slot.push_log(&mgr.event_tx, format!("[shell] {t}"));
                }
            }
        }
    })
    .await;

    let (protocol, host_info) = match ready_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            let _ = child.kill().await;
            drop(stderr_task);
            return Err(ConnectFailure::retryable(ERR_HANDSHAKE_FAILED, e.to_string()));
        }
        Err(_) => {
            let _ = child.kill().await;
            drop(stderr_task);
            return Err(ConnectFailure::retryable(
                ERR_HANDSHAKE_TIMEOUT,
                format!("等待远端 ZeroFlow 服务就绪握手超时（{ATTACH_READY_TIMEOUT_SECS}s）"),
            ));
        }
    };

    // 5. 启动读写与心跳协程
    let stderr_handle = stderr_task.into_inner();
    let (stdio_tx, mut stdio_rx) = mpsc::channel::<WireMessage>(256);
    let out_tx = OutboundChannel::Stdio(stdio_tx);
    let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let child_arc = Arc::new(AsyncMutex::new(Some(child)));
    let (drop_tx, drop_rx) = mpsc::channel::<SessionDropEvent>(4);

    let writer_drop_tx = drop_tx.clone();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = stdio_rx.recv().await {
            if let Ok(frame) = encode_wire_frame(&msg) {
                if child_stdin.write_all(&frame).await.is_err()
                    || child_stdin.flush().await.is_err()
                {
                    let _ = writer_drop_tx
                        .send(SessionDropEvent::retryable(
                            ERR_CONNECTION_CLOSED,
                            "写入远端 SSH/WSL 附着管道失败，连接已中断",
                        ))
                        .await;
                    break;
                }
            }
        }
    });

    let reader_mgr = Arc::clone(mgr);
    let reader_slot = Arc::clone(slot);
    let reader_out = out_tx.clone();
    let reader_pending = Arc::clone(&pending);
    let reader_pongs = Arc::clone(&pongs);
    let reader_drop_tx = drop_tx.clone();
    let reader_task = tokio::spawn(async move {
        let mut line = String::new();
        loop {
            line.clear();
            match stdout_reader.read_line(&mut line).await {
                Ok(0) => {
                    let reason = "与远端 SSH/WSL 主机的附着连接已断开（EOF）";
                    fail_all_pending(
                        &reader_pending,
                        &reader_pongs,
                        &format!("{ERR_HOST_OFFLINE}: {reason}"),
                    )
                    .await;
                    let _ = reader_drop_tx
                        .send(SessionDropEvent::retryable(ERR_CONNECTION_CLOSED, reason))
                        .await;
                    break;
                }
                Err(e) => {
                    let reason = format!("读取远端 SSH/WSL 附着流失败：{e}");
                    fail_all_pending(
                        &reader_pending,
                        &reader_pongs,
                        &format!("{ERR_HOST_OFFLINE}: {reason}"),
                    )
                    .await;
                    let _ = reader_drop_tx
                        .send(SessionDropEvent::retryable(ERR_CONNECTION_CLOSED, reason))
                        .await;
                    break;
                }
                Ok(_) => match decode_wire_frame(&line) {
                    Some(Ok(msg)) => {
                        dispatch_inbound_wire_message(
                            &reader_mgr,
                            &reader_slot,
                            &reader_out,
                            &reader_pending,
                            &reader_pongs,
                            msg,
                        )
                        .await;
                    }
                    Some(Err(e)) => {
                        reader_slot.push_log(&reader_mgr.event_tx, format!("[rpc] 帧解析异常: {e}"));
                    }
                    None => {
                        let t = line.trim();
                        if !t.is_empty() {
                            reader_slot
                                .push_log(&reader_mgr.event_tx, format!("[remote stdout] {t}"));
                        }
                    }
                },
            }
        }
    });

    let heartbeat_task = spawn_heartbeat_task(
        Arc::clone(mgr),
        Arc::clone(slot),
        epoch,
        out_tx.clone(),
        Arc::clone(&pongs),
        drop_tx,
    );

    Ok(EstablishedSession {
        protocol,
        host_info,
        connected_addr: None,
        remote_binary_used: Some(remote_zf_bin),
        active: ActiveHostConnection {
            epoch,
            out_tx,
            pending,
            pongs,
            wss_bridge: None,
            wss_control: None,
            ssh_child: Some(child_arc),
            tasks: vec![writer_task, reader_task, stderr_handle, heartbeat_task],
        },
        drop_rx,
    })
}

/// 统一分发来自 SSH/WSL 或 WSS 的入站 `WireMessage`。
async fn dispatch_inbound_wire_message(
    mgr: &Arc<HostManager>,
    slot: &Arc<ManagedHostSlot>,
    out_tx: &OutboundChannel,
    pending: &PendingMap,
    pongs: &PongMap,
    msg: WireMessage,
) {
    match msg {
        WireMessage::Response {
            id,
            ok,
            result,
            error,
        } => {
            if let Some(tx) = pending.lock().await.remove(&id) {
                let res = if ok {
                    Ok(result.unwrap_or(serde_json::Value::Null))
                } else {
                    Err(error.unwrap_or_else(|| "远端 RPC 执行失败".to_string()))
                };
                let _ = tx.send(res);
            }
        }
        WireMessage::Event { event, payload } => {
            let _ = mgr.event_tx.send(HostEventEnvelope {
                host_id: slot.host_id.clone(),
                event,
                payload,
            });
        }
        WireMessage::Pong { id } => {
            if let Some(tx) = pongs.lock().await.remove(&id) {
                let _ = tx.send(());
            }
        }
        WireMessage::Ping { id } => {
            let tx_c = out_tx.clone();
            tokio::spawn(async move {
                let _ = tx_c.send(WireMessage::Pong { id }).await;
            });
        }
        WireMessage::Ready { .. } | WireMessage::Request { .. } => {}
    }
}

/// 周期心跳任务：每 15 秒发送 `WireMessage::Ping`，单次 10 秒超时，连续 2 次超时触发断线重连。
fn spawn_heartbeat_task(
    mgr: Arc<HostManager>,
    slot: Arc<ManagedHostSlot>,
    epoch: u64,
    out_tx: OutboundChannel,
    pongs: PongMap,
    drop_tx: mpsc::Sender<SessionDropEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // 消费首次立即触发的 tick，从 15 秒后开始首次探活
        interval.tick().await;
        let mut consecutive_misses: u32 = 0;

        loop {
            interval.tick().await;
            if slot.epoch.load(Ordering::SeqCst) != epoch {
                break;
            }
            let ping_id = mgr.next_rpc_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            pongs.lock().await.insert(ping_id, tx);

            if out_tx.send(WireMessage::Ping { id: ping_id }).await.is_err() {
                pongs.lock().await.remove(&ping_id);
                break;
            }

            match tokio::time::timeout(Duration::from_secs(HEARTBEAT_TIMEOUT_SECS), rx).await {
                Ok(Ok(())) => {
                    consecutive_misses = 0;
                }
                Ok(Err(_)) => {
                    // 会话已主动关闭或正在清理
                    break;
                }
                Err(_) => {
                    pongs.lock().await.remove(&ping_id);
                    consecutive_misses += 1;
                    slot.push_log(
                        &mgr.event_tx,
                        format!(
                            "[Heartbeat] 远端心跳响应超时（{consecutive_misses}/{HEARTBEAT_MAX_MISSED}）"
                        ),
                    );
                    if consecutive_misses >= HEARTBEAT_MAX_MISSED {
                        let _ = drop_tx
                            .send(SessionDropEvent::retryable(
                                ERR_HEARTBEAT_TIMEOUT,
                                format!(
                                    "{ERR_HEARTBEAT_TIMEOUT}: 远端心跳连续 {HEARTBEAT_MAX_MISSED} 次超时（每次 {HEARTBEAT_TIMEOUT_SECS}s），即将自动重连"
                                ),
                            ))
                            .await;
                        break;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_schedule_and_jitter_stay_within_bounds() {
        let expected_bases = [
            (0, 1_000),
            (1, 1_000),
            (2, 2_000),
            (3, 4_000),
            (4, 8_000),
            (5, 15_000),
            (6, 30_000),
            (7, 30_000),
            (99, 30_000),
        ];

        for (attempt, base) in expected_bases {
            assert_eq!(base_backoff_ms(attempt), base, "attempt={attempt}");
            assert_eq!(
                compute_backoff_ms_with_jitter(attempt, -1.0),
                base * 80 / 100
            );
            assert_eq!(compute_backoff_ms_with_jitter(attempt, 0.0), base);
            assert_eq!(
                compute_backoff_ms_with_jitter(attempt, 1.0),
                base * 120 / 100
            );
            // 越界抖动参数应安全钳制在 ±20% 内
            assert_eq!(
                compute_backoff_ms_with_jitter(attempt, -5.0),
                base * 80 / 100
            );
            assert_eq!(
                compute_backoff_ms_with_jitter(attempt, 5.0),
                base * 120 / 100
            );
            assert_eq!(compute_backoff_ms_with_jitter(attempt, f64::NAN), base);

            let min_bound = base * 80 / 100;
            let max_bound = base * 120 / 100;
            let mut distinct = HashSet::new();
            for _ in 0..120 {
                let sample = compute_backoff_ms(attempt);
                assert!(
                    (min_bound..=max_bound).contains(&sample),
                    "attempt={attempt} 抖动结果 {sample} 超出 [{min_bound}, {max_bound}]"
                );
                distinct.insert(sample);
            }
            assert!(
                distinct.len() > 1,
                "attempt={attempt} 退避抖动应具备随机离散度"
            );
        }
    }

    #[test]
    fn fatal_vs_retryable_error_classification_matches_policy() {
        let fatal_codes = [
            ERR_AUTH_FAILED,
            ERR_TOKEN_REVOKED,
            ERR_SPKI_MISMATCH,
            ERR_INSTANCE_MISMATCH,
            ERR_PROTOCOL_MISMATCH,
            ERR_SERVER_BINARY_MISSING,
            ERR_DEPLOY_FAILED,
            ERR_BOOTSTRAP_FAILED,
        ];
        for code in fatal_codes {
            assert!(
                is_fatal_error_code(code),
                "错误码 `{code}` 必须标记为致命（停止自动重连）"
            );
            let msg = format!("{code}: 测试错误信息");
            let (classified, is_fatal) = classify_error_code(&msg);
            assert_eq!(classified, code);
            assert!(is_fatal);
        }

        // OpenSSH 认证错误文案必须映射为致命 AUTH_FAILED
        for ssh_auth_err in [
            "alice@10.0.0.5: Permission denied (publickey,keyboard-interactive).",
            "Host key verification failed.",
            "Authentication failed for host",
        ] {
            let (code, fatal) = classify_error_code(ssh_auth_err);
            assert_eq!(code, ERR_AUTH_FAILED);
            assert!(fatal);
        }

        // 网络超时、连接被拒、心跳超时必须属于可自动重试错误
        for retryable in [
            "Connection refused (os error 61)",
            "TCP 连接失败: timed out",
            "HEARTBEAT_TIMEOUT: 连续 2 次超时",
            "HANDSHAKE_TIMEOUT: 等待握手超时",
        ] {
            let (code, fatal) = classify_error_code(retryable);
            assert!(!fatal, "`{retryable}` 应允许自动退避重连，却归类为致命 {code}");
            assert!(!is_fatal_error_code(code));
        }
    }

    #[test]
    fn version_upgrade_comparison_handles_semver_and_prerelease() {
        assert!(is_upgrade_available(Some("0.1.0"), "0.2.0"));
        assert!(is_upgrade_available(Some("0.1.0"), "0.1.1"));
        assert!(is_upgrade_available(Some("v0.1.0-alpha.1"), "0.1.0"));
        assert!(!is_upgrade_available(Some("0.1.0"), "0.1.0"));
        assert!(!is_upgrade_available(Some("v0.1.0"), "0.1.0"));
        assert!(!is_upgrade_available(Some("0.2.0"), "0.1.0"));
        assert!(!is_upgrade_available(Some("1.0.0"), "0.9.9"));
        assert!(!is_upgrade_available(None, "0.1.0"));
        assert!(!is_upgrade_available(Some("   "), "0.1.0"));
    }

    #[test]
    fn active_flows_guard_enforces_confirmation_unless_forced() {
        assert!(check_active_flows_guard("prod", 0, false, "升级").is_ok());
        assert!(check_active_flows_guard("prod", 3, true, "升级").is_ok());
        let err = check_active_flows_guard("prod", 2, false, "升级").unwrap_err();
        assert!(
            err.contains(ERR_CONFIRM_ACTIVE_FLOWS),
            "存在活跃流且未传 force 时必须返回 CONFIRM_ACTIVE_FLOWS，实际：{err}"
        );
    }

    #[test]
    fn host_status_event_serializes_flat_and_roundtrips() {
        let mut snap = HostStatusSnapshot::disconnected("pair:inst-1");
        snap.phase = HostConnectionPhase::Connected;
        snap.upgrade_available = true;
        snap.remote_protocol = Some(PROTOCOL_VERSION);

        let ev = HostStatusEvent::new(snap.clone());
        assert_eq!(ev.host_id(), "pair:inst-1");
        let envelope = ev.into_envelope();
        assert_eq!(envelope.host_id, "pair:inst-1");
        assert_eq!(envelope.event, EVENT_HOST_STATUS);

        let as_snapshot: HostStatusSnapshot =
            serde_json::from_value(envelope.payload.clone()).expect("应可直接反序列化为 HostStatusSnapshot");
        assert_eq!(as_snapshot.host_id, "pair:inst-1");
        assert_eq!(as_snapshot.phase, HostConnectionPhase::Connected);
        assert!(as_snapshot.upgrade_available);

        let as_event: HostStatusEvent =
            serde_json::from_value(envelope.payload).expect("应可直接反序列化为 HostStatusEvent");
        assert_eq!(as_event.status.host_id, "pair:inst-1");
    }

    #[test]
    fn fresh_handshake_pid_check_rejects_stale_pid_when_timeout_exhausted() {
        // 旧 PID 仍存活且剩余窗口充足 -> 继续等待重连
        assert_eq!(
            evaluate_fresh_handshake_pid(
                Some(4242),
                Some(4242),
                Duration::from_millis(1200),
                STALE_PID_RETRY_MARGIN,
            ),
            FreshHandshakeCheck::WaitAndRetry
        );

        // 旧 PID 仍存活但剩余窗口不足（<= 400ms 或归零）-> 必须判为 StalePidTimeout，绝不能误判 Ready
        for rem_ms in [400, 200, 50, 0] {
            assert_eq!(
                evaluate_fresh_handshake_pid(
                    Some(4242),
                    Some(4242),
                    Duration::from_millis(rem_ms),
                    STALE_PID_RETRY_MARGIN,
                ),
                FreshHandshakeCheck::StalePidTimeout,
                "remaining={rem_ms}ms 时旧 PID 未退出绝不能误判成功"
            );
        }

        // PID 已切换或无需比对旧 PID -> Ready
        assert_eq!(
            evaluate_fresh_handshake_pid(
                Some(4242),
                Some(9999),
                Duration::from_millis(0),
                STALE_PID_RETRY_MARGIN,
            ),
            FreshHandshakeCheck::Ready
        );
        assert_eq!(
            evaluate_fresh_handshake_pid(
                None,
                Some(4242),
                Duration::from_millis(0),
                STALE_PID_RETRY_MARGIN,
            ),
            FreshHandshakeCheck::Ready
        );
    }

    #[test]
    fn remote_daemon_restart_script_quotes_args_passes_data_dir_and_validates_paths() {
        let mut host = HostRecord::sample_ssh("prod", "10.0.0.5");
        let default_script =
            build_remote_daemon_restart_script(&host, "$HOME/.zeroflow-server/bin/zf").unwrap();
        assert!(default_script.contains("unset USERPROFILE ZEROFLOW_HOME"));
        assert!(default_script.contains(r#"BIN="$HOME/.zeroflow-server/bin/zf""#));
        assert!(default_script.contains(r#""$BIN" daemon restart"#));
        assert!(default_script.contains(r#""$BIN" daemon stop"#));
        assert!(default_script.contains(r#"DATA_DIR="$HOME/.zeroflow""#));
        assert!(!default_script.contains("--data-dir"));

        // 自定义带空格/引号路径与 --data-dir 必须经过 POSIX 单引号安全转义
        host.remote_data_dir = Some("~/zf data/node's".to_string());
        let custom_script =
            build_remote_daemon_restart_script(&host, "~/bin dir/zf").unwrap();
        assert!(custom_script.contains("BIN='~/bin dir/zf'"));
        assert!(custom_script.contains("DATA_DIR='~/zf data/node'\"'\"'s'"));
        assert!(custom_script.contains(r#""$BIN" daemon restart --data-dir "$DATA_DIR""#));
        assert!(custom_script.contains(r#""$BIN" daemon stop --data-dir "$DATA_DIR""#));

        // 非法远端二进制路径或带前导 '-' 的 data_dir 必须被拦截
        assert!(build_remote_daemon_restart_script(&host, "zf").is_err());
        assert!(build_remote_daemon_restart_script(&host, "-rf").is_err());
        host.remote_data_dir = Some("-oEvil".to_string());
        assert!(build_remote_daemon_restart_script(&host, "/usr/local/bin/zf").is_err());
    }

    #[tokio::test]
    async fn cross_epoch_fatal_error_and_disconnect_never_clobber_newer_connection() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HostManager::new(dir.path().to_path_buf());
        let host = HostRecord::sample_ssh("epoch-guard", "10.0.0.8");
        let slot = mgr.get_or_create_slot(host.clone());

        // 模拟新连接已在 epoch=2 建立在线会话
        slot.epoch.store(2, Ordering::SeqCst);
        let (tx, _rx) = mpsc::channel::<WireMessage>(8);
        let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
        let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));
        *slot.active.lock().await = Some(ActiveHostConnection {
            epoch: 2,
            out_tx: OutboundChannel::Stdio(tx),
            pending: Arc::clone(&pending),
            pongs: Arc::clone(&pongs),
            wss_bridge: None,
            wss_control: None,
            ssh_child: None,
            tasks: Vec::new(),
        });
        let _ = slot.update_status_if_epoch(&mgr.event_tx, 2, |st| {
            st.phase = HostConnectionPhase::Connected;
            st.message = "已连接 epoch=2".to_string();
        });

        // 1. 旧 epoch=1 触发致命错误或拆链，绝不能破坏 epoch=2 的活跃连接或覆盖 Connected 状态
        transition_slot_to_fatal_error(
            &mgr,
            &slot,
            1,
            ERR_TOKEN_REVOKED,
            "旧纪元错误不应生效".to_string(),
        )
        .await;
        teardown_slot_active_for_epoch(&slot, 1, "旧纪元拆链不应生效").await;
        assert_eq!(slot.snapshot().phase, HostConnectionPhase::Connected);
        assert!(slot.active.lock().await.is_some());
        assert!(mgr.is_same_active_connection_epoch(&slot, 2).await);
        assert!(!mgr.is_same_active_connection_epoch(&slot, 1).await);

        // 2. 真实测试 disconnect_slot 在等待 supervisor_task 锁期间被更高 epoch 接管：
        //    先持有 supervisor_task 锁，令 disconnect_slot 递增 epoch(2->3) 后阻塞在锁上；
        //    随后模拟新连接推进 epoch=4 并安装新连接与 Connected 状态，释放锁后验证 disconnect_slot 绝不误拆新连接与状态
        let held_sup = slot.supervisor_task.lock().await;
        let mgr_c = Arc::clone(&mgr);
        let slot_c = Arc::clone(&slot);
        let disc_task = tokio::spawn(async move {
            mgr_c
                .disconnect_slot(&slot_c, true, "过时断开不应覆写新连接")
                .await
        });
        // 等待 disconnect_slot 完成 fetch_add (epoch 变为 3) 并阻塞于 supervisor_task 锁
        let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while slot.epoch.load(Ordering::SeqCst) != 3 {
            assert!(tokio::time::Instant::now() < wait_deadline);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // 新连接接管 epoch=4
        slot.epoch.store(4, Ordering::SeqCst);
        let (tx4, _rx4) = mpsc::channel::<WireMessage>(8);
        *slot.active.lock().await = Some(ActiveHostConnection {
            epoch: 4,
            out_tx: OutboundChannel::Stdio(tx4),
            pending: Arc::new(AsyncMutex::new(HashMap::new())),
            pongs: Arc::new(AsyncMutex::new(HashMap::new())),
            wss_bridge: None,
            wss_control: None,
            ssh_child: None,
            tasks: Vec::new(),
        });
        let _ = slot.update_status_if_epoch(&mgr.event_tx, 4, |st| {
            st.phase = HostConnectionPhase::Connected;
            st.message = "已连接 epoch=4".to_string();
        });
        drop(held_sup);
        let _ = disc_task.await.unwrap();

        assert_eq!(slot.snapshot().phase, HostConnectionPhase::Connected);
        assert!(mgr.is_same_active_connection_epoch(&slot, 4).await);
        assert!(!mgr.is_same_active_connection_epoch(&slot, 2).await);

        // 3. 匹配当前 epoch=4 时，致命错误才应正常落盘为 Error
        transition_slot_to_fatal_error(
            &mgr,
            &slot,
            4,
            ERR_TOKEN_REVOKED,
            "当前纪元吊销生效".to_string(),
        )
        .await;
        let final_snap = slot.snapshot();
        assert_eq!(final_snap.phase, HostConnectionPhase::Error);
        assert_eq!(final_snap.error_code.as_deref(), Some(ERR_TOKEN_REVOKED));
        assert!(!final_snap.recoverable);
    }

    #[tokio::test]
    async fn fail_all_pending_wakes_inflight_rpcs_and_clears_pongs_immediately() {
        let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
        let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));

        let (rpc_tx1, rpc_rx1) = oneshot::channel();
        let (rpc_tx2, rpc_rx2) = oneshot::channel();
        let (pong_tx, pong_rx) = oneshot::channel();
        {
            let mut p = pending.lock().await;
            p.insert(1, rpc_tx1);
            p.insert(2, rpc_tx2);
        }
        pongs.lock().await.insert(99, pong_tx);

        fail_all_pending(&pending, &pongs, "HOST_OFFLINE: reader 提前 EOF").await;

        let err1 = rpc_rx1.await.unwrap().unwrap_err();
        let err2 = rpc_rx2.await.unwrap().unwrap_err();
        assert!(err1.contains(ERR_HOST_OFFLINE));
        assert!(err2.contains(ERR_HOST_OFFLINE));
        assert!(pong_rx.await.is_err(), "心跳等待应在连接退出时立即唤醒退出");
        assert!(pending.lock().await.is_empty());
        assert!(pongs.lock().await.is_empty());
    }

    #[tokio::test]
    async fn offline_host_call_and_forward_return_host_offline_without_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HostManager::new(dir.path().to_path_buf());

        // 1. 未知主机调用必须返回 HOST_OFFLINE
        let err = mgr
            .call("ssh:never-added", "list_workspaces", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            err.contains(ERR_HOST_OFFLINE),
            "未知离线主机调用必须含 HOST_OFFLINE，实际：{err}"
        );

        // 2. 已保存但未连接的主机同样必须返回 HOST_OFFLINE
        let saved = mgr
            .save_ssh_or_wsl(HostConfigInput {
                id: None,
                kind: HostKind::Ssh,
                name: "Offline Dev".into(),
                ssh_host: Some("10.255.255.1".into()),
                ssh_user: Some("alice".into()),
                ssh_port: Some(22),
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

        let err2 = mgr
            .call(&saved.id, "host_info", serde_json::json!({}))
            .await
            .unwrap_err();
        assert!(
            err2.contains(ERR_HOST_OFFLINE),
            "未连接主机调用必须含 HOST_OFFLINE，实际：{err2}"
        );

        let fwd_err = mgr
            .start_port_forward(&saved.id, 3000, None, true)
            .await
            .unwrap_err();
        assert!(
            fwd_err.contains(ERR_HOST_OFFLINE),
            "未连接主机启动端口转发必须含 HOST_OFFLINE，实际：{fwd_err}"
        );

        assert!(mgr.connected_host_ids().is_empty());
        assert_eq!(
            mgr.get_status(&saved.id).phase,
            HostConnectionPhase::Disconnected
        );

        let inv = mgr.list_inventory().await;
        assert_eq!(inv.hosts.len(), 1);
        assert_eq!(inv.hosts[0].id, saved.id);
        assert!(inv
            .statuses
            .iter()
            .any(|s| s.host_id == saved.id && s.phase == HostConnectionPhase::Disconnected));
        assert!(inv.local_remote_bins_dir.ends_with("remote-bins"));

        // 断开与 shutdown_all 在未连接态均应幂等无异常
        let disc = mgr.disconnect(&saved.id).await.unwrap();
        assert_eq!(disc.phase, HostConnectionPhase::Disconnected);
        mgr.shutdown_all().await;
    }

    #[tokio::test]
    async fn daemon_action_with_binary_refuses_silent_restart_when_status_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let mgr = HostManager::new(dir.path().to_path_buf());

        // 1. 纯函数校验：状态未知且未 force 时必须返回 CONFIRM_ACTIVE_FLOWS
        let unknown_err = verify_daemon_active_flows("ssh:dev", None, false, "重启守护进程")
            .unwrap_err();
        assert!(unknown_err.contains(ERR_CONFIRM_ACTIVE_FLOWS));
        assert!(verify_daemon_active_flows("ssh:dev", None, true, "重启守护进程").is_ok());

        // 2. active_flows > 0 且未 force 时拒绝；== 0 时放行
        let busy_dto = DaemonStatusDto {
            running: true,
            pid: Some(100),
            protocol: PROTOCOL_VERSION,
            version: "0.1.0".into(),
            data_dir: String::new(),
            endpoint: String::new(),
            started_at: None,
            connected_clients: 0,
            bot_count: 0,
            enabled_bot_count: 0,
            os: "linux".into(),
            arch: "x86_64".into(),
            uptime_secs: 10,
            active_flows: 2,
            active_ptys: 0,
            binary_path: None,
            has_prev_backup: false,
            remote_listener: None,
        };
        let busy_err =
            verify_daemon_active_flows("ssh:dev", Some(&busy_dto), false, "重启守护进程")
                .unwrap_err();
        assert!(busy_err.contains(ERR_CONFIRM_ACTIVE_FLOWS));
        let mut idle_dto = busy_dto;
        idle_dto.active_flows = 0;
        assert!(verify_daemon_active_flows("ssh:dev", Some(&idle_dto), false, "重启守护进程").is_ok());

        // 3. 端到端调用 daemon_action_with_binary：未连接主机直接返回 HOST_OFFLINE（不再误报活跃工作流确认）
        let res_err = mgr
            .daemon_action_with_binary(
                "ssh:offline-box",
                "restart",
                None,
                false,
                Some("/tmp/zf-new"),
            )
            .await
            .unwrap_err();
        assert!(
            res_err.contains(ERR_HOST_OFFLINE),
            "未连接主机调用 restart 必须先返回 HOST_OFFLINE，实际: {res_err}"
        );

        let stop_err = mgr
            .daemon_action_with_binary("ssh:offline-box", "stop", None, false, None)
            .await
            .unwrap_err();
        assert!(
            stop_err.contains(ERR_HOST_OFFLINE),
            "未连接主机调用 stop 必须先返回 HOST_OFFLINE，实际: {stop_err}"
        );

        // force=true 时同样返回 HOST_OFFLINE
        let forced_err = mgr
            .daemon_action_with_binary(
                "ssh:offline-box",
                "restart",
                None,
                true,
                Some("/tmp/zf-new"),
            )
            .await
            .unwrap_err();
        assert!(
            forced_err.contains(ERR_HOST_OFFLINE),
            "force=true 时应返回 HOST_OFFLINE，实际: {forced_err}"
        );
    }
}

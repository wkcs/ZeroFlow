//! 被控端默认关闭的 TLS 1.3 WSS 远程配对监听器、SPKI 指纹提取与二进制端口隧道。
//!
//! 安全红线：
//! - 默认配置 `enabled = false`，零开放端口；仅在用户显式启用后绑定监听端口；
//! - 强制 TLS 1.3 + 自签 ECDSA P-256 证书 + X.509 SPKI SHA-256 指纹固定；
//! - TCP `accept` 后、TLS 握手前立即按 `AccessScope` 校验来源 IP（含 IPv4-mapped IPv6 归一化）；
//! - 配对码与设备令牌哈希均采用 `ring::constant_time::verify_slices_are_equal` 恒定时间校验；
//! - 连续 5 次配对失败立即作废当前配对码并进入 30 秒冷却锁（`PAIRING_LOCKED`）；
//! - 服务端绝不落盘明文设备令牌，`$ZF_HOME/paired_devices.json` 仅保存 `token_sha256` 且设 Unix `0600` 权限；
//! - 设备吊销后立即切断其全部活跃 WSS 连接与隧道（WebSocket Close `4401` / `"TOKEN_REVOKED"`）；
//! - 二进制端口隧道 `OPEN` 仅放行回环目标（`127.0.0.1` / `::1` / `localhost`），文本 RPC/事件帧优先于二进制隧道帧。

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::fs;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, RwLock as StdRwLock, Weak};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use futures_util::{SinkExt, StreamExt};
use ring::rand::{SecureRandom, SystemRandom};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;

use crate::protocol::RPC_FRAME_PREFIX;
use crate::server::serve_io;
use crate::state::WorkbenchBackend;

/// 默认远程 WSS 监听端口。
pub const DEFAULT_REMOTE_LISTEN_PORT: u16 = 17860;
/// 默认配对码有效期（秒）。
pub const DEFAULT_PAIRING_TTL_SECS: u64 = 600;
/// 最小允许配对码有效期（秒）。
pub const MIN_PAIRING_TTL_SECS: u64 = 60;
/// 最大允许配对码有效期（秒）。
pub const MAX_PAIRING_TTL_SECS: u64 = 3600;
/// 连续配对失败触发锁定的阈值。
pub const PAIRING_MAX_FAILURES: u32 = 5;
/// 配对防爆破冷却锁定时长（秒）。
pub const PAIRING_LOCKOUT_SECS: u64 = 30;
/// 设备令牌已被吊销的 WebSocket 私有应用关闭码。
pub const WS_CLOSE_CODE_TOKEN_REVOKED: u16 = 4401;
/// 设备令牌已被吊销的关闭原因哨兵字符串。
pub const WS_CLOSE_REASON_TOKEN_REVOKED: &str = "TOKEN_REVOKED";
/// 二进制隧道单帧最大 TCP 数据载荷（32 KiB）。
pub const TUNNEL_MAX_CHUNK_BYTES: usize = 32 * 1024;
/// 单条二进制隧道流的发送背压队列帧数上限（8 × 32 KiB = 256 KiB）。
pub const TUNNEL_STREAM_QUEUE_FRAMES: usize = 8;
/// 单条 WSS 连接允许并发打开的最大隧道流数。
const MAX_TUNNEL_STREAMS_PER_CONN: usize = 128;
/// 二进制隧道控制帧（OPEN / OPEN_ERR）载荷上限（4 KiB）。
const MAX_TUNNEL_CONTROL_PAYLOAD_BYTES: usize = 4 * 1024;
/// TLS 握手超时（秒）。
const TLS_HANDSHAKE_TIMEOUT_SECS: u64 = 10;
/// 配对首帧接收超时（秒）。
const PAIR_HANDSHAKE_TIMEOUT_SECS: u64 = 15;
/// 目标回环 TCP 连接超时（秒）。
const TUNNEL_CONNECT_TIMEOUT_SECS: u64 = 5;
/// 单流写入背压超时（毫秒），防止慢速后端阻塞主 WS 读取循环。
const TUNNEL_WRITE_BACKPRESSURE_TIMEOUT_MS: u64 = 200;
/// WS 帧写入超时（秒），避免对端半开僵死导致写协程永驻。
const WS_WRITE_TIMEOUT_SECS: u64 = 10;
/// WS 断线后等待子任务优雅退出的最大时长（秒）。
const WS_DISCONNECT_CLEANUP_TIMEOUT_SECS: u64 = 2;
/// WS HTTP 升级阶段统一认证失败提示（不区分未知设备与错误令牌，防设备枚举）。
const AUTH_FAILED_UNIFIED_MSG: &str = "AUTH_FAILED: 认证失败";

const TUNNEL_OP_OPEN: u8 = 0x01;
const TUNNEL_OP_OPEN_OK: u8 = 0x02;
const TUNNEL_OP_OPEN_ERR: u8 = 0x03;
const TUNNEL_OP_DATA: u8 = 0x04;
const TUNNEL_OP_CLOSE: u8 = 0x05;
const TUNNEL_OP_HALF_CLOSE: u8 = 0x06;

/// 构造基于 `ring` 的 `rustls` 加密提供程序（全仓采用纯 Rust/ring 后端以避免 aws-lc-rs 的 C 工具链依赖）。
#[allow(deprecated)]
fn ring_crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// 确保当前进程已安装 `rustls 0.23` 的 `ring` 默认加密提供程序（幂等，避免重复安装报错或未安装 panic）。
pub fn ensure_rustls_crypto_provider() {
    let _ = ring_crypto_provider().install_default();
}

/// 允许接入被控端 WSS 监听器的来源网段策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AccessScope {
    /// 仅允许本机环回地址（`127.0.0.0/8`、`::1`），适用于本机反代转发场景。
    LoopbackOnly,
    /// 允许环回、RFC1918 私网、IPv6 Link-Local/ULA 与 Tailscale 网段（默认）。
    #[default]
    PrivateAndTailscale,
    /// 允许任意公网与私网来源（仍强制 TLS 1.3 + 配对码/设备令牌认证）。
    AllowPublic,
}

fn default_bind_addr() -> String {
    "0.0.0.0".to_string()
}

fn default_port() -> u16 {
    DEFAULT_REMOTE_LISTEN_PORT
}

fn default_host_name() -> String {
    detect_local_hostname()
}

fn generate_instance_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// 持久化于 `$ZF_HOME/remote_access.json` 的被控端远程访问配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteAccessConfig {
    /// 是否允许其他 ZeroFlow 客户端配对连接本机（默认 `false`，零开放端口）。
    #[serde(default)]
    pub enabled: bool,
    /// TCP 监听绑定地址（默认 `0.0.0.0`）。
    #[serde(default = "default_bind_addr")]
    pub bind_addr: String,
    /// TCP 监听端口（默认 `17860`，传 `0` 由系统分配空闲端口）。
    #[serde(default = "default_port")]
    pub port: u16,
    /// 来源 IP 网段访问守卫策略。
    #[serde(default)]
    pub access_scope: AccessScope,
    /// 可选外部反代公开访问地址（如 `wss://dev.example.com`）。
    #[serde(default)]
    pub advertised_url: Option<String>,
    /// 本机对外展示的主机名。
    #[serde(default = "default_host_name")]
    pub host_name: String,
    /// 本机实例唯一标识（UUID v7），用于客户端反代模式校验与防镜像克隆冲突。
    #[serde(default = "generate_instance_id")]
    pub instance_id: String,
}

impl Default for RemoteAccessConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            bind_addr: default_bind_addr(),
            port: default_port(),
            access_scope: AccessScope::PrivateAndTailscale,
            advertised_url: None,
            host_name: default_host_name(),
            instance_id: generate_instance_id(),
        }
    }
}

/// 反序列化双层 `Option<Option<T>>`，用于区分 JSON 中“未传字段”与“显式传 null 清空”。
fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// `remote_access_configure` RPC 的增量更新入参。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteAccessConfigureInput {
    #[serde(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    pub bind_addr: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub access_scope: Option<AccessScope>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub advertised_url: Option<Option<String>>,
    #[serde(default)]
    pub host_name: Option<String>,
}

/// 供 `remote_access_status` 与 `DaemonStatusDto` 返回的远程监听状态快照。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteAccessStatusDto {
    pub enabled: bool,
    pub listening: bool,
    pub bind_addr: String,
    pub port: u16,
    #[serde(default)]
    pub active_port: Option<u16>,
    pub access_scope: AccessScope,
    #[serde(default)]
    pub advertised_url: Option<String>,
    pub host_name: String,
    pub instance_id: String,
    #[serde(default)]
    pub spki_sha256: Option<String>,
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default)]
    pub paired_device_count: usize,
    #[serde(default)]
    pub online_device_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_pairing_expires_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

/// 供 `remote_access_create_pairing` 返回的一次性配对会话视图。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairingSessionDto {
    pub uri: String,
    pub short_code: String,
    pub spki_sha256: String,
    pub expires_at: String,
    pub addresses: Vec<String>,
}

/// 供 `remote_access_list_devices` 与 `remote_access_revoke_device` 返回的设备视图。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairedDeviceDto {
    pub device_id: String,
    pub device_name: String,
    pub client_os: String,
    pub client_arch: String,
    pub paired_at: String,
    #[serde(default)]
    pub last_seen_at: Option<String>,
    pub online: bool,
    #[serde(default)]
    pub revoked_at: Option<String>,
}

/// 持久化于 `$ZF_HOME/paired_devices.json` 的设备记录（严禁保存明文令牌）。
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PairedDeviceRecord {
    device_id: String,
    device_name: String,
    client_os: String,
    client_arch: String,
    token_sha256: String,
    paired_at: String,
    #[serde(default)]
    last_seen_at: Option<String>,
    #[serde(default)]
    revoked_at: Option<String>,
}

/// 加载或生成的自签 TLS 1.3 身份材料（`Debug` 实现自动脱敏私钥）。
#[derive(Clone)]
pub struct TlsIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub cert_pem: String,
    pub key_pem: String,
    pub spki_sha256: String,
}

impl fmt::Debug for TlsIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TlsIdentity")
            .field("cert_der_len", &self.cert_der.len())
            .field("spki_sha256", &self.spki_sha256)
            .finish()
    }
}

/// 二进制端口转发多路复用帧（`[op:1B][stream_id:4B BE][payload]`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelFrame {
    /// 打开远端回环 TCP 连接（`0x01`），载荷为 JSON `{"host": ..., "port": ...}`。
    Open {
        stream_id: u32,
        host: String,
        port: u16,
    },
    /// 目标回环 TCP 连接建立成功（`0x02`）。
    OpenOk { stream_id: u32 },
    /// 目标回环 TCP 连接被拒绝或失败（`0x03`），载荷为 UTF-8 错误信息。
    OpenErr { stream_id: u32, message: String },
    /// 原始 TCP 字节流分片（`0x04`），单帧上限 32 KiB。
    Data { stream_id: u32, payload: Vec<u8> },
    /// 全双工关闭指定隧道流（`0x05`）。
    Close { stream_id: u32 },
    /// 客户端写方向半关闭（`0x06`）：仅关闭向远端回环 TCP 的写半部（发送 FIN），保留读方向继续回传响应。
    HalfClose { stream_id: u32 },
}

#[derive(Debug, Serialize, Deserialize)]
struct TunnelOpenPayload {
    host: String,
    port: u16,
}

impl TunnelFrame {
    /// 返回帧所属的隧道流编号。
    pub fn stream_id(&self) -> u32 {
        match self {
            TunnelFrame::Open { stream_id, .. }
            | TunnelFrame::OpenOk { stream_id }
            | TunnelFrame::OpenErr { stream_id, .. }
            | TunnelFrame::Data { stream_id, .. }
            | TunnelFrame::Close { stream_id }
            | TunnelFrame::HalfClose { stream_id } => *stream_id,
        }
    }

    /// 按 `[op:1B][stream_id:4B BE][payload]` 格式编码为二进制帧。
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            TunnelFrame::Open {
                stream_id,
                host,
                port,
            } => {
                let body = serde_json::to_vec(&TunnelOpenPayload {
                    host: host.clone(),
                    port: *port,
                })
                .unwrap_or_default();
                out.reserve(5 + body.len());
                out.push(TUNNEL_OP_OPEN);
                out.extend_from_slice(&stream_id.to_be_bytes());
                out.extend_from_slice(&body);
            }
            TunnelFrame::OpenOk { stream_id } => {
                out.reserve(5);
                out.push(TUNNEL_OP_OPEN_OK);
                out.extend_from_slice(&stream_id.to_be_bytes());
            }
            TunnelFrame::OpenErr { stream_id, message } => {
                let body = message.as_bytes();
                out.reserve(5 + body.len());
                out.push(TUNNEL_OP_OPEN_ERR);
                out.extend_from_slice(&stream_id.to_be_bytes());
                out.extend_from_slice(body);
            }
            TunnelFrame::Data { stream_id, payload } => {
                out.reserve(5 + payload.len());
                out.push(TUNNEL_OP_DATA);
                out.extend_from_slice(&stream_id.to_be_bytes());
                out.extend_from_slice(payload);
            }
            TunnelFrame::Close { stream_id } => {
                out.reserve(5);
                out.push(TUNNEL_OP_CLOSE);
                out.extend_from_slice(&stream_id.to_be_bytes());
            }
            TunnelFrame::HalfClose { stream_id } => {
                out.reserve(5);
                out.push(TUNNEL_OP_HALF_CLOSE);
                out.extend_from_slice(&stream_id.to_be_bytes());
            }
        }
        out
    }

    /// 从二进制字节切片解码 `TunnelFrame` 并执行严格长度与格式校验。
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 5 {
            return Err(format!("二进制隧道帧长度不足（仅 {} 字节）", bytes.len()));
        }
        let op = bytes[0];
        let stream_id = u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]);
        let payload = &bytes[5..];
        match op {
            TUNNEL_OP_OPEN => {
                if payload.len() > MAX_TUNNEL_CONTROL_PAYLOAD_BYTES {
                    return Err("隧道 OPEN 控制帧载荷超过上限".to_string());
                }
                let parsed: TunnelOpenPayload = serde_json::from_slice(payload)
                    .map_err(|e| format!("解析隧道 OPEN 载荷失败: {e}"))?;
                Ok(TunnelFrame::Open {
                    stream_id,
                    host: parsed.host,
                    port: parsed.port,
                })
            }
            TUNNEL_OP_OPEN_OK => Ok(TunnelFrame::OpenOk { stream_id }),
            TUNNEL_OP_OPEN_ERR => {
                if payload.len() > MAX_TUNNEL_CONTROL_PAYLOAD_BYTES {
                    return Err("隧道 OPEN_ERR 控制帧载荷超过上限".to_string());
                }
                let message = String::from_utf8(payload.to_vec())
                    .map_err(|_| "隧道 OPEN_ERR 载荷不是合法 UTF-8".to_string())?;
                Ok(TunnelFrame::OpenErr { stream_id, message })
            }
            TUNNEL_OP_DATA => {
                if payload.len() > TUNNEL_MAX_CHUNK_BYTES {
                    return Err(format!(
                        "隧道 DATA 帧载荷超过 32 KiB 上限（{} 字节）",
                        payload.len()
                    ));
                }
                Ok(TunnelFrame::Data {
                    stream_id,
                    payload: payload.to_vec(),
                })
            }
            TUNNEL_OP_CLOSE => Ok(TunnelFrame::Close { stream_id }),
            TUNNEL_OP_HALF_CLOSE => Ok(TunnelFrame::HalfClose { stream_id }),
            other => Err(format!("未知二进制隧道帧操作码: 0x{other:02x}")),
        }
    }
}

/// 判定给定 IPv4 地址是否属于 Tailscale CGNAT 网段（`100.64.0.0/10`）。
fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 100 && (o[1] & 0b1100_0000) == 64
}

/// 判定给定 IPv6 地址是否属于 Tailscale 网段（`fd7a:115c:a1e0::/48`）。
fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
}

/// 判定给定 IPv6 地址是否属于链路本地地址（`fe80::/10`）。
fn is_ipv6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

/// 判定给定 IPv6 地址是否属于唯一本地地址 ULA（`fc00::/7`）。
fn is_ipv6_ula(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

/// 归一化 IPv4-mapped IPv6（如 `::ffff:192.168.1.25`）为标准 `IpAddr::V4`，防止双栈监听绕过或误拒。
fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        },
    }
}

/// 依据 `AccessScope` 严格校验对端接入 IP 是否被允许。
pub fn is_ip_allowed(ip: IpAddr, scope: AccessScope) -> bool {
    let ip = normalize_ip(ip);
    match scope {
        AccessScope::AllowPublic => true,
        AccessScope::LoopbackOnly => ip.is_loopback(),
        AccessScope::PrivateAndTailscale => match ip {
            IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || is_tailscale_ipv4(v4),
            IpAddr::V6(v6) => {
                v6.is_loopback()
                    || is_ipv6_link_local(v6)
                    || is_ipv6_ula(v6)
                    || is_tailscale_ipv6(v6)
            }
        },
    }
}

/// 严格校验二进制隧道转发的目标主机：仅放行回环地址（`127.0.0.1`、`::1`、`localhost`）。
pub fn is_allowed_tunnel_target(host: &str) -> bool {
    let trimmed = host.trim();
    trimmed == "127.0.0.1" || trimmed == "::1" || trimmed.eq_ignore_ascii_case("localhost")
}

/// 探测本机活跃非环回网卡地址，按「Tailscale IPv4 → 私网 IPv4 → IPv6 ULA（Tailscale IPv6 优先）」排序去重。
pub fn discover_advertisable_addrs(port: u16) -> Vec<String> {
    discover_advertisable_addrs_inner(port, false, false)
}

fn rank_and_format_addrs(
    ips: impl IntoIterator<Item = IpAddr>,
    port: u16,
    include_public: bool,
    ipv4_only: bool,
) -> Vec<String> {
    let mut ranked: Vec<(u8, String)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for raw_ip in ips {
        let ip = normalize_ip(raw_ip);
        if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
            continue;
        }
        if ipv4_only && ip.is_ipv6() {
            continue;
        }
        let priority = match ip {
            IpAddr::V4(v4) => {
                if v4.is_link_local() {
                    continue;
                }
                if is_tailscale_ipv4(v4) {
                    0
                } else if v4.is_private() {
                    1
                } else if include_public && !v4.is_broadcast() && !v4.is_documentation() {
                    4
                } else {
                    continue;
                }
            }
            IpAddr::V6(v6) => {
                if is_ipv6_link_local(v6) {
                    continue;
                }
                if is_tailscale_ipv6(v6) {
                    2
                } else if is_ipv6_ula(v6) {
                    3
                } else {
                    continue;
                }
            }
        };
        let formatted = SocketAddr::new(ip, port).to_string();
        if seen.insert(formatted.clone()) {
            ranked.push((priority, formatted));
        }
    }

    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, addr)| addr).collect()
}

fn discover_advertisable_addrs_inner(
    port: u16,
    include_public: bool,
    ipv4_only: bool,
) -> Vec<String> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let ips = ifaces
        .into_iter()
        .filter(|iface| !iface.is_loopback())
        .map(|iface| iface.ip());
    rank_and_format_addrs(ips, port, include_public, ipv4_only)
}

/// 探测本机所有非环回活跃网卡 IP（用于写入自签证书 SAN）。
fn collect_local_non_loopback_ips() -> Vec<IpAddr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        let ip = normalize_ip(iface.ip());
        if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
            continue;
        }
        match ip {
            IpAddr::V4(v4) if v4.is_link_local() => continue,
            IpAddr::V6(v6) if is_ipv6_link_local(v6) => continue,
            _ => {}
        }
        if seen.insert(ip) {
            out.push(ip);
        }
    }
    out
}

/// 解析单个 DER TLV 节点，返回 `(tag, 完整 TLV 原始切片, value 切片, 剩余未解析切片)`。
/// 严格执行 DER 规范：拒绝高标签号形式、不定长、前导零与非最小长度编码。
fn parse_der_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8], &[u8]), String> {
    if input.len() < 2 {
        return Err("DER 数据截断：缺少标签或长度字节".to_string());
    }
    let tag = input[0];
    if (tag & 0x1f) == 0x1f {
        return Err(format!("不支持 DER 高标签号编码（0x{tag:02x}）"));
    }
    let first_len = input[1];
    let (header_len, value_len) = if first_len < 0x80 {
        (2usize, first_len as usize)
    } else {
        let len_octets = (first_len & 0x7f) as usize;
        if len_octets == 0 || len_octets > 4 {
            return Err(format!("非法 DER 长度编码字节数: {len_octets}"));
        }
        if input.len() < 2 + len_octets {
            return Err("DER 数据截断：长格式长度字段不完整".to_string());
        }
        // DER 规范要求最小长度编码：禁止前导零且长度必须 >= 128
        if input[2] == 0 {
            return Err("非法非最小 DER 长度编码：长格式存在前导零字节".to_string());
        }
        let mut len = 0usize;
        for &b in &input[2..2 + len_octets] {
            len = (len << 8) | (b as usize);
        }
        if len < 0x80 {
            return Err("非法非最小 DER 长度编码：小于 128 字节必须使用短格式".to_string());
        }
        (2 + len_octets, len)
    };
    let total_len = header_len
        .checked_add(value_len)
        .ok_or_else(|| "DER 节点长度溢出".to_string())?;
    if input.len() < total_len {
        return Err(format!(
            "DER 数据截断：期望 {total_len} 字节，实际仅 {} 字节",
            input.len()
        ));
    }
    let full = &input[..total_len];
    let value = &input[header_len..total_len];
    let rest = &input[total_len..];
    Ok((tag, full, value, rest))
}

/// 从 X.509 DER 证书字节中精确提取 `SubjectPublicKeyInfo` TLV 切片并计算小写十六进制 SHA-256 指纹。
///
/// 供服务端 `zf-workbench::remote_listener` 与客户端 `zf-remote::wss_client` 共用，保证指纹计算零偏差。
pub fn extract_spki_sha256_from_cert_der(cert_der: &[u8]) -> Result<String, String> {
    // Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm, signatureValue }
    let (cert_tag, _, cert_body, trailing) = parse_der_tlv(cert_der)?;
    if cert_tag != 0x30 {
        return Err(format!("X.509 证书根节点不是 SEQUENCE（0x{cert_tag:02x}）"));
    }
    if !trailing.is_empty() {
        return Err("X.509 证书 DER 末尾存在多余字节".to_string());
    }

    // TBSCertificate ::= SEQUENCE { [0] version OPTIONAL, serialNumber, signature, issuer, validity, subject, subjectPublicKeyInfo, ... }
    let (tbs_tag, _, mut tbs_rest, _) = parse_der_tlv(cert_body)?;
    if tbs_tag != 0x30 {
        return Err(format!("TBSCertificate 不是 SEQUENCE（0x{tbs_tag:02x}）"));
    }

    // 若首个字段为 [0] EXPLICIT version (tag 0xA0)，跳过该可选字段（兼容 X.509 v1/v2/v3）
    if let Some(&0xA0) = tbs_rest.first() {
        let (_, _, _, after_version) = parse_der_tlv(tbs_rest)?;
        tbs_rest = after_version;
    }

    // 依次跳过 serialNumber, signature, issuer, validity, subject 共 5 个必选字段
    for field_name in ["serialNumber", "signature", "issuer", "validity", "subject"] {
        let (_, _, _, next) = parse_der_tlv(tbs_rest)
            .map_err(|e| format!("解析 TBSCertificate.{field_name} 失败: {e}"))?;
        tbs_rest = next;
    }

    // 第 6 个必选字段（含 version 时为第 7 个）即 SubjectPublicKeyInfo（完整 TLV 字节）
    let (spki_tag, spki_tlv, _, _) =
        parse_der_tlv(tbs_rest).map_err(|e| format!("解析 SubjectPublicKeyInfo 失败: {e}"))?;
    if spki_tag != 0x30 {
        return Err(format!(
            "SubjectPublicKeyInfo 不是 SEQUENCE（0x{spki_tag:02x}）"
        ));
    }

    Ok(sha256_hex(spki_tlv))
}

fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let d = ring::digest::digest(&ring::digest::SHA256, data);
    let mut out = [0u8; 32];
    out.copy_from_slice(d.as_ref());
    out
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(sha256_bytes(data))
}

fn random_secret_base64url(num_bytes: usize) -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut buf = vec![0u8; num_bytes];
    rng.fill(&mut buf)
        .map_err(|_| "系统安全随机数生成器调用失败".to_string())?;
    Ok(URL_SAFE_NO_PAD.encode(&buf))
}

/// 封装 `ring::constant_time::verify_slices_are_equal` 恒定时间字节切片比对。
#[allow(deprecated)]
fn constant_time_slices_eq(a: &[u8], b: &[u8]) -> bool {
    ring::constant_time::verify_slices_are_equal(a, b).is_ok()
}

/// 恒定时间比对两个字符串（先统一做 SHA-256 映射到等长 32 字节，再做恒定时间切片比对）。
fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let ha = sha256_bytes(a.as_bytes());
    let hb = sha256_bytes(b.as_bytes());
    constant_time_slices_eq(&ha, &hb)
}

/// 恒定时间校验原始令牌与已落盘的 `token_sha256` 十六进制摘要是否一致。
fn constant_time_verify_token_hash(raw_token: &str, expected_sha256_hex: &str) -> bool {
    let Ok(expected_bytes) = hex::decode(expected_sha256_hex) else {
        return false;
    };
    let actual = sha256_bytes(raw_token.as_bytes());
    constant_time_slices_eq(&actual, &expected_bytes)
}

/// 原子写盘（Unix 下若 `secret == true` 则在创建临时文件时直接以 `0600` 权限打开，杜绝权限泄露窗口）。
fn write_file_atomic(path: &Path, content: &[u8], secret: bool) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录 `{}` 失败: {e}", parent.display()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("zeroflow");
    let tmp_name = format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    );
    let tmp_path = path.with_file_name(tmp_name);

    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(if secret { 0o600 } else { 0o644 });
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|e| format!("创建临时文件 `{}` 失败: {e}", tmp_path.display()))?;

    let write_res = (|| -> std::io::Result<()> {
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("写入临时文件 `{}` 失败: {e}", tmp_path.display()));
    }
    drop(file);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if secret { 0o600 } else { 0o644 };
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode))
            .map_err(|e| format!("设置文件 `{}` 权限失败: {e}", tmp_path.display()))?;
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        #[cfg(windows)]
        {
            // Windows 目标文件存在时先移除再重命名
            if path.exists() {
                let _ = fs::remove_file(path);
                if fs::rename(&tmp_path, path).is_ok() {
                    return Ok(());
                }
            }
        }
        let _ = fs::remove_file(&tmp_path);
        return Err(format!(
            "原子替换目标文件 `{}` 失败: {err}",
            path.display()
        ));
    }
    Ok(())
}

fn is_valid_dns_san(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 253 {
        return false;
    }
    trimmed.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

fn generate_self_signed_tls_identity(host_name: &str) -> Result<TlsIdentity, String> {
    let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| format!("生成 ECDSA P-256 密钥对失败: {e}"))?;

    let mut params = rcgen::CertificateParams::default();
    let cn = if host_name.trim().is_empty() {
        "ZeroFlow Host"
    } else {
        host_name.trim()
    };
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, cn);
    params.extended_key_usages = vec![rcgen::ExtendedKeyUsagePurpose::ServerAuth];

    let now = Utc::now();
    let not_before = now - ChronoDuration::days(1);
    let not_after = now + ChronoDuration::days(3650);
    params.not_before = rcgen::date_time_ymd(
        not_before.year(),
        not_before.month() as u8,
        not_before.day() as u8,
    );
    params.not_after = rcgen::date_time_ymd(
        not_after.year(),
        not_after.month() as u8,
        not_after.day() as u8,
    );

    // 写入标准回环与主机名 SAN
    if let Ok(localhost_ia5) = rcgen::Ia5String::try_from("localhost".to_string()) {
        params
            .subject_alt_names
            .push(rcgen::SanType::DnsName(localhost_ia5));
    }
    params
        .subject_alt_names
        .push(rcgen::SanType::IpAddress(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    params
        .subject_alt_names
        .push(rcgen::SanType::IpAddress(IpAddr::V6(Ipv6Addr::LOCALHOST)));

    let trimmed_host = host_name.trim();
    if let Ok(ip) = trimmed_host.parse::<IpAddr>() {
        if !ip.is_loopback() {
            params.subject_alt_names.push(rcgen::SanType::IpAddress(ip));
        }
    } else if !trimmed_host.eq_ignore_ascii_case("localhost") && is_valid_dns_san(trimmed_host) {
        if let Ok(host_ia5) = rcgen::Ia5String::try_from(trimmed_host.to_string()) {
            params
                .subject_alt_names
                .push(rcgen::SanType::DnsName(host_ia5));
        }
    }

    for ip in collect_local_non_loopback_ips() {
        params.subject_alt_names.push(rcgen::SanType::IpAddress(ip));
    }

    let cert = params
        .self_signed(&key_pair)
        .map_err(|e| format!("签发自签 TLS 证书失败: {e}"))?;
    let cert_der = cert.der().as_ref().to_vec();
    let cert_pem = cert.pem();
    let key_der = key_pair.serialize_der();
    let key_pem = key_pair.serialize_pem();
    let spki_sha256 = extract_spki_sha256_from_cert_der(&cert_der)?;

    Ok(TlsIdentity {
        cert_der,
        key_der,
        cert_pem,
        key_pem,
        spki_sha256,
    })
}

fn tls_cert_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tls").join("server.crt")
}

fn tls_key_path(data_dir: &Path) -> PathBuf {
    data_dir.join("tls").join("server.key")
}

fn remote_access_config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("remote_access.json")
}

fn paired_devices_path(data_dir: &Path) -> PathBuf {
    data_dir.join("paired_devices.json")
}

/// 从 `$ZF_HOME/tls/` 加载已有自签 TLS 身份，若不存在则自动生成 ECDSA P-256 证书并落盘（私钥 Unix `0600`）。
pub fn load_or_create_tls_identity(data_dir: &Path, host_name: &str) -> Result<TlsIdentity, String> {
    let cert_path = tls_cert_path(data_dir);
    let key_path = tls_key_path(data_dir);

    if cert_path.is_file() && key_path.is_file() {
        return load_existing_tls_identity(&cert_path, &key_path);
    }

    create_and_persist_tls_identity(data_dir, host_name)
}

fn load_existing_tls_identity(cert_path: &Path, key_path: &Path) -> Result<TlsIdentity, String> {
    let cert_pem = fs::read_to_string(cert_path)
        .map_err(|e| format!("读取 TLS 证书 `{}` 失败: {e}", cert_path.display()))?;
    let key_pem = fs::read_to_string(key_path)
        .map_err(|e| format!("读取 TLS 私钥 `{}` 失败: {e}", key_path.display()))?;

    let cert_der_obj = CertificateDer::from_pem_slice(cert_pem.as_bytes())
        .map_err(|e| format!("解析 TLS 证书 PEM 失败: {e}"))?;
    let key_der_obj = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| format!("解析 TLS 私钥 PEM 失败: {e}"))?;

    let cert_der = cert_der_obj.as_ref().to_vec();
    let key_der = key_der_obj.secret_der().to_vec();
    let spki_sha256 = extract_spki_sha256_from_cert_der(&cert_der)?;

    // 验证证书与私钥配对有效，避免启动监听时才发现损坏
    build_tls_acceptor_from_pem(&cert_pem, &key_pem)?;

    Ok(TlsIdentity {
        cert_der,
        key_der,
        cert_pem,
        key_pem,
        spki_sha256,
    })
}

fn create_and_persist_tls_identity(data_dir: &Path, host_name: &str) -> Result<TlsIdentity, String> {
    let tls_dir = data_dir.join("tls");
    fs::create_dir_all(&tls_dir)
        .map_err(|e| format!("创建 TLS 身份目录 `{}` 失败: {e}", tls_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tls_dir, fs::Permissions::from_mode(0o700));
    }

    let identity = generate_self_signed_tls_identity(host_name)?;
    write_file_atomic(&tls_key_path(data_dir), identity.key_pem.as_bytes(), true)?;
    write_file_atomic(
        &tls_cert_path(data_dir),
        identity.cert_pem.as_bytes(),
        false,
    )?;
    Ok(identity)
}

fn build_tls_acceptor_from_pem(cert_pem: &str, key_pem: &str) -> Result<TlsAcceptor, String> {
    ensure_rustls_crypto_provider();
    let cert = CertificateDer::from_pem_slice(cert_pem.as_bytes())
        .map_err(|e| format!("解析服务端证书 PEM 失败: {e}"))?;
    let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes())
        .map_err(|e| format!("解析服务端私钥 PEM 失败: {e}"))?;

    let server_config = rustls::ServerConfig::builder_with_provider(Arc::new(
        ring_crypto_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13])
    .map_err(|e| format!("配置 TLS 1.3 协议版本失败: {e}"))?
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .map_err(|e| format!("加载服务端 TLS 证书与私钥失败: {e}"))?;

    Ok(TlsAcceptor::from(Arc::new(server_config)))
}

/// 一次签发出的短时配对码快照。
#[derive(Debug, Clone)]
pub struct IssuedPairing {
    pub secret: String,
    pub short_code: String,
    pub expires_at: DateTime<Utc>,
}

struct ActivePairingCode {
    secret: String,
    expires_at_instant: Instant,
    expires_at_utc: DateTime<Utc>,
}

/// 单次有效配对码状态机（含连续 5 次失败即作废并触发 30 秒冷却锁）。
#[derive(Default)]
pub struct PairingState {
    active: Option<ActivePairingCode>,
    consecutive_failures: u32,
    locked_until: Option<Instant>,
}

impl PairingState {
    /// 签发新的 256-bit 随机配对码（自动作废旧码，并由管理员主动刷新解除先前爆破冷却）。
    pub fn issue(&mut self, ttl_secs: u64) -> IssuedPairing {
        let clamped_secs = ttl_secs.clamp(MIN_PAIRING_TTL_SECS, MAX_PAIRING_TTL_SECS);
        self.issue_with_duration(Duration::from_secs(clamped_secs))
    }

    fn issue_with_duration(&mut self, duration: Duration) -> IssuedPairing {
        let secret = random_secret_base64url(32)
            .unwrap_or_else(|_| format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple()));
        let short_code = derive_short_code(&secret);
        let now_instant = Instant::now();
        let expires_at_utc =
            Utc::now() + ChronoDuration::milliseconds(duration.as_millis().min(i64::MAX as u128) as i64);

        self.active = Some(ActivePairingCode {
            secret: secret.clone(),
            expires_at_instant: now_instant + duration,
            expires_at_utc,
        });
        self.consecutive_failures = 0;
        self.locked_until = None;

        IssuedPairing {
            secret,
            short_code,
            expires_at: expires_at_utc,
        }
    }

    /// 返回当前未过期配对码的过期时间（RFC3339）。
    pub fn active_expires_at(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        if Instant::now() >= active.expires_at_instant {
            return None;
        }
        Some(active.expires_at_utc.to_rfc3339())
    }

    /// 清空当前配对码并重置失败状态（用于重置本机身份或停机）。
    pub fn clear(&mut self) {
        self.active = None;
        self.consecutive_failures = 0;
        self.locked_until = None;
    }

    /// 恒定时间校验并一次性核销配对码；连续 5 次错误立即作废当前配对码并进入 30 秒冷却锁。
    pub fn verify_and_consume(&mut self, candidate: &str) -> Result<(), String> {
        let now = Instant::now();
        if let Some(until) = self.locked_until {
            if now < until {
                let remain = (until - now).as_secs().max(1);
                return Err(format!(
                    "PAIRING_LOCKED: 连续配对失败次数过多，请在 {remain} 秒后重试或重新生成配对码"
                ));
            }
            self.locked_until = None;
            self.consecutive_failures = 0;
        }

        let Some(active) = self.active.as_ref() else {
            return Err("INVALID_PAIRING_CODE: 当前没有有效的配对码，请先在被控端生成".to_string());
        };

        if now >= active.expires_at_instant {
            self.active = None;
            return Err("PAIRING_EXPIRED: 配对码已过期，请重新生成".to_string());
        }

        let trimmed = candidate.trim();
        if !trimmed.is_empty() && constant_time_str_eq(trimmed, &active.secret) {
            self.active = None;
            self.consecutive_failures = 0;
            self.locked_until = None;
            return Ok(());
        }

        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.consecutive_failures >= PAIRING_MAX_FAILURES {
            self.active = None;
            self.locked_until = Some(now + Duration::from_secs(PAIRING_LOCKOUT_SECS));
            return Err(format!(
                "PAIRING_LOCKED: 配对码连续错误 {} 次，当前配对码已作废并锁定 {} 秒",
                PAIRING_MAX_FAILURES, PAIRING_LOCKOUT_SECS
            ));
        }

        Err(format!(
            "INVALID_PAIRING_CODE: 配对码不正确（剩余尝试次数 {}）",
            PAIRING_MAX_FAILURES - self.consecutive_failures
        ))
    }
}

/// 从高熵密钥的 SHA-256 摘要派生 8 位大写分组短码（如 `A3F1-9C04`），供人工视觉核对且绝不泄露原始密钥前缀。
fn derive_short_code(secret: &str) -> String {
    let digest = sha256_bytes(secret.as_bytes());
    let hex_upper = hex::encode_upper(&digest[..4]);
    format!("{}-{}", &hex_upper[..4], &hex_upper[4..8])
}

/// 标准 RFC 3986 URL query 值百分号编码。
fn percent_encode_query_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for &b in raw.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push_str(&format!("{b:02X}"));
        }
    }
    out
}

/// 构造 `zf://pair?v=1&id=...&name=...&fp=...&code=...&addrs=...[&url=...]` 配对链接。
fn build_pairing_uri(
    instance_id: &str,
    host_name: &str,
    spki_sha256: &str,
    secret: &str,
    addresses: &[String],
    advertised_url: Option<&str>,
) -> String {
    let mut uri = format!(
        "zf://pair?v=1&id={}&name={}&fp={}&code={}&addrs={}",
        percent_encode_query_value(instance_id),
        percent_encode_query_value(host_name),
        spki_sha256,
        percent_encode_query_value(secret),
        addresses.join(","),
    );
    if let Some(url) = advertised_url.map(str::trim).filter(|s| !s.is_empty()) {
        uri.push_str("&url=");
        uri.push_str(&percent_encode_query_value(url));
    }
    uri
}

fn detect_local_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let trimmed = h.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(raw) = fs::read_to_string("/etc/hostname") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    // Windows 下统一经由 hidden_command 拉起，杜绝黑色命令行弹窗
    if let Ok(out) = zf_vault::proc::hidden_command("hostname").output() {
        if out.status.success() {
            let h = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !h.is_empty() {
                return h;
            }
        }
    }
    "zeroflow-host".to_string()
}

/// 加载 `$ZF_HOME/remote_access.json`（文件不存在时返回默认关闭配置且不写盘）。
pub fn load_remote_access_config(data_dir: &Path) -> RemoteAccessConfig {
    let path = remote_access_config_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return RemoteAccessConfig::default();
    };
    let mut cfg: RemoteAccessConfig = serde_json::from_str(&raw).unwrap_or_default();
    if cfg.instance_id.trim().is_empty() {
        cfg.instance_id = generate_instance_id();
    }
    if cfg.host_name.trim().is_empty() {
        cfg.host_name = default_host_name();
    }
    if cfg.bind_addr.trim().is_empty() {
        cfg.bind_addr = default_bind_addr();
    }
    cfg
}

/// 保存配置到 `$ZF_HOME/remote_access.json`。
pub fn save_remote_access_config(data_dir: &Path, cfg: &RemoteAccessConfig) -> Result<(), String> {
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("序列化 remote_access.json 失败: {e}"))?;
    write_file_atomic(&remote_access_config_path(data_dir), json.as_bytes(), false)
}

fn load_paired_devices(data_dir: &Path) -> Vec<PairedDeviceRecord> {
    let path = paired_devices_path(data_dir);
    let Ok(raw) = fs::read_to_string(&path) else {
        return Vec::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_paired_devices(data_dir: &Path, devices: &[PairedDeviceRecord]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(devices)
        .map_err(|e| format!("序列化 paired_devices.json 失败: {e}"))?;
    // 设备表含认证摘要与审计信息，Unix 严格限制 0600 权限
    write_file_atomic(&paired_devices_path(data_dir), json.as_bytes(), true)
}

fn validate_remote_access_config(cfg: &RemoteAccessConfig) -> Result<(), String> {
    let bind_trimmed = cfg.bind_addr.trim();
    if bind_trimmed.parse::<IpAddr>().is_err() {
        return Err(format!(
            "无效的监听绑定地址 `{bind_trimmed}`（需为合法 IPv4/IPv6 地址，如 0.0.0.0 或 127.0.0.1）"
        ));
    }
    if cfg.host_name.trim().is_empty() {
        return Err("主机展示名称不能为空".to_string());
    }
    if let Some(url) = cfg.advertised_url.as_deref() {
        if url.chars().any(char::is_control) {
            return Err("外部访问地址 advertised_url 不能包含控制字符".to_string());
        }
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            if !trimmed.starts_with("wss://") {
                return Err("外部访问地址 advertised_url 必须以 wss:// 开头".to_string());
            }
            if trimmed.chars().any(char::is_whitespace) || trimmed.len() <= "wss://".len() {
                return Err("外部访问地址 advertised_url 格式不合法".to_string());
            }
            let authority = trimmed["wss://".len()..]
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default();
            if authority.is_empty() {
                return Err("外部访问地址 advertised_url 缺少主机名".to_string());
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KickReason {
    TokenRevoked,
    ServerStopping,
    AccessScopeDenied,
}

struct ActiveSessionEntry {
    conn_id: u64,
    peer_ip: IpAddr,
    kick_tx: watch::Sender<Option<KickReason>>,
}

struct ListenerShared {
    data_dir: PathBuf,
    config: StdRwLock<RemoteAccessConfig>,
    /// 仅在 `start_ephemeral` 运行期间生效的临时内存配置（绝不写盘，`stop()` 时自动清除）。
    ephemeral_config: StdRwLock<Option<RemoteAccessConfig>>,
    devices: StdRwLock<Vec<PairedDeviceRecord>>,
    /// 串行化设备表变更与 `paired_devices.json` 写盘，确保先落盘再提交内存，杜绝并发覆盖导致已吊销设备复活。
    devices_persist_lock: StdMutex<()>,
    pairing: StdMutex<PairingState>,
    tls_identity: StdRwLock<Option<TlsIdentity>>,
    active_sessions: StdMutex<HashMap<String, Vec<ActiveSessionEntry>>>,
    active_bind: StdRwLock<Option<SocketAddr>>,
    last_error: StdRwLock<Option<String>>,
    backend_weak: StdRwLock<Option<Weak<WorkbenchBackend>>>,
    next_conn_id: AtomicU64,
}

impl ListenerShared {
    /// 返回当前生效配置（临时运行态 `start_ephemeral` 优先于磁盘持久化配置）。
    fn effective_config(&self) -> RemoteAccessConfig {
        if let Some(eph) = self.ephemeral_config.read().unwrap().as_ref() {
            return eph.clone();
        }
        self.config.read().unwrap().clone()
    }

    fn is_ephemeral_active(&self) -> bool {
        self.ephemeral_config.read().unwrap().is_some()
    }

    fn compute_addresses(&self, cfg: &RemoteAccessConfig, active_bind: Option<SocketAddr>) -> Vec<String> {
        let port = active_bind.map(|a| a.port()).unwrap_or(cfg.port);
        if port == 0 {
            return Vec::new();
        }
        // 若显式绑定到了某个具体非通配 IP（如测试中绑定 127.0.0.1:0），只通告该实际可达地址
        let bind_ip = active_bind
            .map(|a| a.ip())
            .or_else(|| cfg.bind_addr.trim().parse::<IpAddr>().ok());
        if let Some(ip) = bind_ip {
            if !ip.is_unspecified() {
                return vec![SocketAddr::new(ip, port).to_string()];
            }
        }

        if cfg.access_scope == AccessScope::LoopbackOnly {
            let mut list = vec![format!("127.0.0.1:{port}")];
            if matches!(bind_ip, Some(IpAddr::V6(_))) {
                list.push(format!("[::1]:{port}"));
            }
            return list;
        }

        // 绑定在 IPv4 `0.0.0.0` 时不监听 IPv6 套接字，必须过滤 IPv6 候选地址避免客户端连接不可达目标
        let ipv4_only = matches!(bind_ip, Some(IpAddr::V4(_)));
        let include_public = cfg.access_scope == AccessScope::AllowPublic;
        let mut addrs = discover_advertisable_addrs_inner(port, include_public, ipv4_only);
        if addrs.is_empty() {
            addrs.push(format!("127.0.0.1:{port}"));
        }
        addrs
    }

    /// 在串行持久化锁下执行设备表变更：先原子写盘，仅写盘成功后再提交内存（失败零脏状态）。
    fn mutate_devices_persist<F, T>(&self, mutator: F) -> Result<Option<T>, String>
    where
        F: FnOnce(&mut Vec<PairedDeviceRecord>) -> Result<Option<T>, String>,
    {
        let _persist_guard = self.devices_persist_lock.lock().unwrap();
        let mut candidate = self.devices.read().unwrap().clone();
        let Some(ret) = mutator(&mut candidate)? else {
            return Ok(None);
        };
        save_paired_devices(&self.data_dir, &candidate)?;
        *self.devices.write().unwrap() = candidate;
        Ok(Some(ret))
    }

    fn ensure_tls_identity(&self, host_name: &str) -> Result<TlsIdentity, String> {
        if let Some(existing) = self.tls_identity.read().unwrap().clone() {
            return Ok(existing);
        }
        let loaded = load_or_create_tls_identity(&self.data_dir, host_name)?;
        *self.tls_identity.write().unwrap() = Some(loaded.clone());
        Ok(loaded)
    }

    /// 判断指定设备当前是否有效且未被吊销（用于消除握手校验与会话登记之间的 TOCTOU 窗口）。
    fn is_device_active(&self, device_id: &str) -> bool {
        let guard = self.devices.read().unwrap();
        guard
            .iter()
            .any(|d| d.device_id == device_id && d.revoked_at.is_none())
    }

    fn register_session(
        &self,
        device_id: &str,
        peer_ip: IpAddr,
    ) -> (u64, watch::Receiver<Option<KickReason>>) {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = watch::channel(None);
        let normalized_peer = normalize_ip(peer_ip);
        {
            let mut guard = self.active_sessions.lock().unwrap();
            guard
                .entry(device_id.to_string())
                .or_default()
                .push(ActiveSessionEntry {
                    conn_id,
                    peer_ip: normalized_peer,
                    kick_tx: tx,
                });
        }
        (conn_id, rx)
    }

    fn unregister_session(&self, device_id: &str, conn_id: u64) {
        let mut guard = self.active_sessions.lock().unwrap();
        if let Some(list) = guard.get_mut(device_id) {
            list.retain(|item| item.conn_id != conn_id);
            if list.is_empty() {
                guard.remove(device_id);
            }
        }
    }

    fn kick_device(&self, device_id: &str, reason: KickReason) {
        let senders: Vec<watch::Sender<Option<KickReason>>> = {
            let guard = self.active_sessions.lock().unwrap();
            guard
                .get(device_id)
                .map(|list| list.iter().map(|e| e.kick_tx.clone()).collect())
                .unwrap_or_default()
        };
        for tx in senders {
            let _ = tx.send(Some(reason));
        }
    }

    /// 当 `access_scope` 在线收紧时，立即踢掉不再符合新来源策略的活跃会话，保留合规会话不断线。
    fn kick_disallowed_sessions(&self, scope: AccessScope) -> usize {
        let senders: Vec<watch::Sender<Option<KickReason>>> = {
            let guard = self.active_sessions.lock().unwrap();
            guard
                .values()
                .flat_map(|list| list.iter())
                .filter(|entry| !is_ip_allowed(entry.peer_ip, scope))
                .map(|entry| entry.kick_tx.clone())
                .collect()
        };
        let count = senders.len();
        for tx in senders {
            let _ = tx.send(Some(KickReason::AccessScopeDenied));
        }
        count
    }

    fn kick_all(&self, reason: KickReason) {
        let senders: Vec<watch::Sender<Option<KickReason>>> = {
            let guard = self.active_sessions.lock().unwrap();
            guard
                .values()
                .flat_map(|list| list.iter().map(|e| e.kick_tx.clone()))
                .collect()
        };
        for tx in senders {
            let _ = tx.send(Some(reason));
        }
    }

    fn touch_device_last_seen(&self, device_id: &str) {
        let now = Utc::now().to_rfc3339();
        let _ = self.mutate_devices_persist(|list| {
            for dev in list.iter_mut() {
                if dev.device_id == device_id && dev.revoked_at.is_none() {
                    dev.last_seen_at = Some(now);
                    return Ok(Some(()));
                }
            }
            Ok(None)
        });
    }

    fn status_snapshot(&self) -> RemoteAccessStatusDto {
        let cfg = self.effective_config();
        let active_bind = *self.active_bind.read().unwrap();
        let spki_sha256 = self
            .tls_identity
            .read()
            .unwrap()
            .as_ref()
            .map(|id| id.spki_sha256.clone());
        let addresses = self.compute_addresses(&cfg, active_bind);
        let paired_device_count = self
            .devices
            .read()
            .unwrap()
            .iter()
            .filter(|d| d.revoked_at.is_none())
            .count();
        let online_device_count = self.active_sessions.lock().unwrap().len();
        let active_pairing_expires_at = self.pairing.lock().unwrap().active_expires_at();
        let last_error = self.last_error.read().unwrap().clone();

        RemoteAccessStatusDto {
            enabled: cfg.enabled,
            listening: active_bind.is_some(),
            bind_addr: cfg.bind_addr,
            port: cfg.port,
            active_port: active_bind.map(|a| a.port()),
            access_scope: cfg.access_scope,
            advertised_url: cfg.advertised_url,
            host_name: cfg.host_name,
            instance_id: cfg.instance_id,
            spki_sha256,
            addresses,
            paired_device_count,
            online_device_count,
            active_pairing_expires_at,
            last_error,
        }
    }

    fn emit_updated_event(&self) {
        let weak = self.backend_weak.read().unwrap().clone();
        if let Some(backend) = weak.and_then(|w| w.upgrade()) {
            backend.emit_event("zeroflow://remote-access-updated", self.status_snapshot());
        }
    }
}

struct RunningListener {
    shutdown_tx: watch::Sender<bool>,
    join_handle: tokio::task::JoinHandle<()>,
}

/// 被控端 WSS 监听器的热启停与配对设备控制器（挂载在 `WorkbenchBackend` 上）。
pub struct RemoteListenerController {
    shared: Arc<ListenerShared>,
    runtime: AsyncMutex<Option<RunningListener>>,
}

impl RemoteListenerController {
    /// 初始化控制器：仅读取既有配置与设备表，**绝不自动绑定任何端口**。
    pub fn new(data_dir: PathBuf) -> Self {
        let cfg = load_remote_access_config(&data_dir);
        let devices = load_paired_devices(&data_dir);
        // 若磁盘已有合法自签证书则预热读取 SPKI，但不主动新建证书
        let cert_path = tls_cert_path(&data_dir);
        let key_path = tls_key_path(&data_dir);
        let tls_identity = if cert_path.is_file() && key_path.is_file() {
            load_existing_tls_identity(&cert_path, &key_path).ok()
        } else {
            None
        };

        Self {
            shared: Arc::new(ListenerShared {
                data_dir,
                config: StdRwLock::new(cfg),
                ephemeral_config: StdRwLock::new(None),
                devices: StdRwLock::new(devices),
                devices_persist_lock: StdMutex::new(()),
                pairing: StdMutex::new(PairingState::default()),
                tls_identity: StdRwLock::new(tls_identity),
                active_sessions: StdMutex::new(HashMap::new()),
                active_bind: StdRwLock::new(None),
                last_error: StdRwLock::new(None),
                backend_weak: StdRwLock::new(None),
                next_conn_id: AtomicU64::new(1),
            }),
            runtime: AsyncMutex::new(None),
        }
    }

    /// 绑定宿主 `WorkbenchBackend` 的弱引用，供后续热启停与 RPC 桥接使用。
    pub fn attach_backend(&self, backend: &Arc<WorkbenchBackend>) {
        *self.shared.backend_weak.write().unwrap() = Some(Arc::downgrade(backend));
    }

    /// 无锁返回当前实际活跃监听的端口号（供 `ports_list` 自动排除自身监听端口）。
    pub fn active_port(&self) -> Option<u16> {
        self.shared.active_bind.read().unwrap().map(|a| a.port())
    }

    /// 返回当前实际绑定的完整 `SocketAddr`（若未监听则返回 `None`）。
    pub fn active_addr(&self) -> Option<SocketAddr> {
        *self.shared.active_bind.read().unwrap()
    }

    /// 返回当前生效配置副本（若处于 `start_ephemeral` 运行态则返回临时配置）。
    pub fn config(&self) -> RemoteAccessConfig {
        self.shared.effective_config()
    }

    /// 返回当前远程访问状态快照。
    pub async fn status(&self) -> RemoteAccessStatusDto {
        self.shared.status_snapshot()
    }

    /// 若当前配置 `enabled == true`，则在已绑定的 `WorkbenchBackend` 上启动 WSS 监听。
    pub async fn start_if_enabled(&self, backend: Arc<WorkbenchBackend>) -> Result<(), String> {
        self.attach_backend(&backend);
        let mut rt = self.runtime.lock().await;
        let cfg = self.shared.config.read().unwrap().clone();
        if !cfg.enabled {
            return Ok(());
        }
        if rt.is_some() {
            return Ok(());
        }
        match self.bind_and_prepare_listener(&cfg).await {
            Ok((tcp_listener, local_addr, tls_acceptor)) => {
                *rt = Some(self.launch_bound_listener(tcp_listener, local_addr, tls_acceptor, backend));
                *self.shared.last_error.write().unwrap() = None;
                self.shared.emit_updated_event();
                Ok(())
            }
            Err(err) => {
                *self.shared.last_error.write().unwrap() = Some(err.clone());
                self.shared.emit_updated_event();
                Err(err)
            }
        }
    }

    /// 显式启动监听（供测试或无头启动使用）。
    pub async fn start(&self, backend: Arc<WorkbenchBackend>) -> Result<SocketAddr, String> {
        self.attach_backend(&backend);
        let mut rt = self.runtime.lock().await;
        if let Some(addr) = *self.shared.active_bind.read().unwrap() {
            return Ok(addr);
        }
        let cfg = self.shared.effective_config();
        let (tcp_listener, local_addr, tls_acceptor) =
            self.bind_and_prepare_listener(&cfg).await.map_err(|err| {
                *self.shared.last_error.write().unwrap() = Some(err.clone());
                err
            })?;
        *rt = Some(self.launch_bound_listener(tcp_listener, local_addr, tls_acceptor, backend));
        *self.shared.last_error.write().unwrap() = None;
        self.shared.emit_updated_event();
        Ok(local_addr)
    }

    /// 仅在当前进程运行态以临时配置启动 WSS 监听器（供 `zf serve --listen` 使用）。
    ///
    /// 安全保证：
    /// - **绝不改写**磁盘上的 `$ZF_HOME/remote_access.json`；
    /// - 严格仅使用本次显式传入的 `advertised_url`，不混入旧持久化 `advertised_url`；
    /// - `stop()` 时自动清理临时运行态覆盖，恢复为持久化配置视图。
    pub async fn start_ephemeral(
        &self,
        bind_addr: String,
        port: u16,
        access_scope: AccessScope,
        advertised_url: Option<String>,
    ) -> Result<RemoteAccessStatusDto, String> {
        let mut rt = self.runtime.lock().await;
        let base_cfg = self.shared.config.read().unwrap().clone();
        let eph_cfg = RemoteAccessConfig {
            enabled: true,
            bind_addr: bind_addr.trim().to_string(),
            port,
            access_scope,
            advertised_url: advertised_url
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            host_name: base_cfg.host_name,
            instance_id: base_cfg.instance_id,
        };
        validate_remote_access_config(&eph_cfg)?;

        let backend = self
            .shared
            .backend_weak
            .read()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade())
            .ok_or_else(|| "远程 WSS 监听器尚未绑定 WorkbenchBackend".to_string())?;

        if rt.is_some() {
            self.stop_locked(&mut rt, KickReason::ServerStopping).await;
        }

        let (tcp_listener, local_addr, tls_acceptor) =
            self.bind_and_prepare_listener(&eph_cfg).await.map_err(|err| {
                *self.shared.last_error.write().unwrap() = Some(err.clone());
                err
            })?;

        // 先写入运行态临时覆盖再启动 accept_loop，确保首条连入请求立即读取本次 access_scope
        *self.shared.ephemeral_config.write().unwrap() = Some(eph_cfg);
        *rt = Some(self.launch_bound_listener(tcp_listener, local_addr, tls_acceptor, backend));
        *self.shared.last_error.write().unwrap() = None;
        self.shared.emit_updated_event();
        Ok(self.shared.status_snapshot())
    }

    /// 停止 WSS 监听并优雅关闭所有活跃连接。
    pub async fn stop(&self) {
        let mut rt = self.runtime.lock().await;
        self.stop_locked(&mut rt, KickReason::ServerStopping).await;
    }

    async fn stop_locked(&self, rt: &mut Option<RunningListener>, kick_reason: KickReason) {
        if let Some(running) = rt.take() {
            let _ = running.shutdown_tx.send(true);
            self.shared.kick_all(kick_reason);
            let _ = running.join_handle.await;
        } else {
            self.shared.kick_all(kick_reason);
        }
        *self.shared.active_bind.write().unwrap() = None;
        *self.shared.ephemeral_config.write().unwrap() = None;
    }

    async fn bind_and_prepare_listener(
        &self,
        cfg: &RemoteAccessConfig,
    ) -> Result<(TcpListener, SocketAddr, TlsAcceptor), String> {
        validate_remote_access_config(cfg)?;
        let tls_id = self.shared.ensure_tls_identity(&cfg.host_name)?;
        let tls_acceptor = build_tls_acceptor_from_pem(&tls_id.cert_pem, &tls_id.key_pem)?;

        let bind_ip: IpAddr = cfg
            .bind_addr
            .trim()
            .parse()
            .map_err(|e| format!("解析监听地址 `{}` 失败: {e}", cfg.bind_addr))?;
        let bind_sock = SocketAddr::new(bind_ip, cfg.port);
        let tcp_listener = TcpListener::bind(bind_sock)
            .await
            .map_err(|e| format!("绑定远程 WSS 监听地址 `{bind_sock}` 失败: {e}"))?;
        let local_addr = tcp_listener
            .local_addr()
            .map_err(|e| format!("读取本地监听地址失败: {e}"))?;

        Ok((tcp_listener, local_addr, tls_acceptor))
    }

    fn launch_bound_listener(
        &self,
        tcp_listener: TcpListener,
        local_addr: SocketAddr,
        tls_acceptor: TlsAcceptor,
        backend: Arc<WorkbenchBackend>,
    ) -> RunningListener {
        *self.shared.active_bind.write().unwrap() = Some(local_addr);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let shared = Arc::clone(&self.shared);
        let join_handle = tokio::spawn(async move {
            run_wss_accept_loop(tcp_listener, tls_acceptor, backend, shared, shutdown_rx).await;
        });
        RunningListener {
            shutdown_tx,
            join_handle,
        }
    }

    /// 增量修改配置并按需热启停/重载 WSS 监听器（全程在 `runtime` 锁下串行化，先写盘再提交内存）。
    pub async fn configure(
        &self,
        input: RemoteAccessConfigureInput,
    ) -> Result<RemoteAccessStatusDto, String> {
        // 入口即加锁，彻底杜绝并发 configure / reset_identity 的读-改-写丢更新竞态
        let mut rt = self.runtime.lock().await;

        let old_cfg = self.shared.config.read().unwrap().clone();
        let prev_effective = self.shared.effective_config();
        let was_ephemeral = self.shared.is_ephemeral_active();
        let mut next_cfg = old_cfg.clone();

        if let Some(enabled) = input.enabled {
            next_cfg.enabled = enabled;
        }
        if let Some(bind_addr) = input.bind_addr {
            next_cfg.bind_addr = bind_addr.trim().to_string();
        }
        if let Some(port) = input.port {
            next_cfg.port = port;
        }
        if let Some(scope) = input.access_scope {
            next_cfg.access_scope = scope;
        }
        if let Some(opt_url) = input.advertised_url {
            next_cfg.advertised_url = opt_url
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
        }
        if let Some(host_name) = input.host_name {
            next_cfg.host_name = host_name.trim().to_string();
        }

        validate_remote_access_config(&next_cfg)?;

        let bind_changed =
            old_cfg.bind_addr != next_cfg.bind_addr || old_cfg.port != next_cfg.port;
        let was_running = rt.is_some();

        let backend_opt = self
            .shared
            .backend_weak
            .read()
            .unwrap()
            .as_ref()
            .and_then(|w| w.upgrade());

        if !next_cfg.enabled {
            // 先写盘再提交内存与停机，写盘失败时原状态保持一致
            save_remote_access_config(&self.shared.data_dir, &next_cfg)?;
            *self.shared.config.write().unwrap() = next_cfg;
            self.stop_locked(&mut rt, KickReason::ServerStopping).await;
            self.shared.pairing.lock().unwrap().clear();
            *self.shared.last_error.write().unwrap() = None;
            self.shared.emit_updated_event();
            return Ok(self.shared.status_snapshot());
        }

        // next_cfg.enabled == true：先确保 TLS 身份就绪
        self.shared.ensure_tls_identity(&next_cfg.host_name)?;

        let need_restart = !was_running || was_ephemeral || bind_changed;
        if need_restart {
            if let Some(backend) = backend_opt {
                if was_running {
                    self.stop_locked(&mut rt, KickReason::ServerStopping).await;
                }
                match self.bind_and_prepare_listener(&next_cfg).await {
                    Ok((tcp_listener, local_addr, tls_acceptor)) => {
                        // 端口绑定成功后再原子落盘；若落盘失败则释放新端口并尝试恢复旧监听，不污染内存配置
                        if let Err(io_err) =
                            save_remote_access_config(&self.shared.data_dir, &next_cfg)
                        {
                            drop(tcp_listener);
                            if was_running && old_cfg.enabled {
                                if let Ok((old_l, old_a, old_t)) =
                                    self.bind_and_prepare_listener(&old_cfg).await
                                {
                                    *rt = Some(self.launch_bound_listener(
                                        old_l, old_a, old_t, backend,
                                    ));
                                }
                            }
                            *self.shared.last_error.write().unwrap() = Some(io_err.clone());
                            return Err(io_err);
                        }
                        *self.shared.config.write().unwrap() = next_cfg;
                        *self.shared.ephemeral_config.write().unwrap() = None;
                        *rt = Some(self.launch_bound_listener(
                            tcp_listener,
                            local_addr,
                            tls_acceptor,
                            backend,
                        ));
                        *self.shared.last_error.write().unwrap() = None;
                    }
                    Err(err) => {
                        // 绑定失败：未动磁盘与内存，若原先正在监听则恢复旧监听
                        if was_running && old_cfg.enabled {
                            if let Ok((old_l, old_a, old_t)) =
                                self.bind_and_prepare_listener(&old_cfg).await
                            {
                                *rt = Some(self.launch_bound_listener(
                                    old_l, old_a, old_t, backend,
                                ));
                            }
                        }
                        *self.shared.last_error.write().unwrap() = Some(err.clone());
                        return Err(err);
                    }
                }
            } else {
                // 非常驻进程场景：先落盘再更新内存配置
                save_remote_access_config(&self.shared.data_dir, &next_cfg)?;
                *self.shared.config.write().unwrap() = next_cfg;
                *self.shared.last_error.write().unwrap() = None;
            }
        } else {
            // 仅变更 access_scope / advertised_url / host_name：先落盘再更新内存，零中断生效并即时踢掉不再合规的会话
            let next_scope = next_cfg.access_scope;
            save_remote_access_config(&self.shared.data_dir, &next_cfg)?;
            *self.shared.config.write().unwrap() = next_cfg;
            *self.shared.ephemeral_config.write().unwrap() = None;
            *self.shared.last_error.write().unwrap() = None;
            if next_scope != prev_effective.access_scope {
                self.shared.kick_disallowed_sessions(next_scope);
            }
        }

        self.shared.emit_updated_event();
        Ok(self.shared.status_snapshot())
    }

    /// 签发一次性短时配对码与 `zf://pair?...` 配对链接（全程持有 `runtime` 锁，与 `configure`/`reset_identity` 严格串行）。
    pub async fn create_pairing(&self, ttl_secs: Option<u64>) -> Result<PairingSessionDto, String> {
        let _rt = self.runtime.lock().await;
        let cfg = self.shared.effective_config();
        if !cfg.enabled {
            return Err("尚未启用远程被控访问，请先启用后再生成配对码".to_string());
        }
        let Some(active_bind) = *self.shared.active_bind.read().unwrap() else {
            return Err(
                "远程 WSS 监听器当前未绑定运行，请先启动监听服务后再生成配对码".to_string(),
            );
        };
        let addresses = self.shared.compute_addresses(&cfg, Some(active_bind));
        if addresses.is_empty() && cfg.advertised_url.is_none() {
            return Err("未能确定可访问的远程监听地址，无法生成配对链接".to_string());
        }

        let tls_id = self.shared.ensure_tls_identity(&cfg.host_name)?;
        // 仅非临时运行态（持久化配置模式）才落盘固定 instance_id，避免 zf serve --listen 改写 remote_access.json
        if !self.shared.is_ephemeral_active() {
            save_remote_access_config(&self.shared.data_dir, &cfg)?;
        }

        let ttl = ttl_secs.unwrap_or(DEFAULT_PAIRING_TTL_SECS);
        let issued = self.shared.pairing.lock().unwrap().issue(ttl);
        let uri = build_pairing_uri(
            &cfg.instance_id,
            &cfg.host_name,
            &tls_id.spki_sha256,
            &issued.secret,
            &addresses,
            cfg.advertised_url.as_deref(),
        );

        self.shared.emit_updated_event();
        Ok(PairingSessionDto {
            uri,
            short_code: issued.short_code,
            spki_sha256: tls_id.spki_sha256,
            expires_at: issued.expires_at.to_rfc3339(),
            addresses,
        })
    }

    /// 列出所有已配对设备（含实时在线状态与吊销时间，按配对时间倒序排列）。
    pub async fn list_devices(&self) -> Vec<PairedDeviceDto> {
        let online_ids: BTreeSet<String> = self
            .shared
            .active_sessions
            .lock()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let mut list: Vec<PairedDeviceDto> = self
            .shared
            .devices
            .read()
            .unwrap()
            .iter()
            .map(|r| PairedDeviceDto {
                device_id: r.device_id.clone(),
                device_name: r.device_name.clone(),
                client_os: r.client_os.clone(),
                client_arch: r.client_arch.clone(),
                paired_at: r.paired_at.clone(),
                last_seen_at: r.last_seen_at.clone(),
                online: r.revoked_at.is_none() && online_ids.contains(&r.device_id),
                revoked_at: r.revoked_at.clone(),
            })
            .collect();
        list.sort_by(|a, b| b.paired_at.cmp(&a.paired_at));
        list
    }

    /// 吊销指定已配对设备：先持久化 `revoked_at` 再提交内存，并立即切断其全部活跃 WSS 连接与隧道（关闭码 `4401`）。
    pub async fn revoke_device(&self, device_id: &str) -> Result<PairedDeviceDto, String> {
        let trimmed = device_id.trim();
        if trimmed.is_empty() {
            return Err("device_id 不能为空".to_string());
        }
        let now = Utc::now().to_rfc3339();
        let updated_dto = self
            .shared
            .mutate_devices_persist(|list| {
                let Some(rec) = list.iter_mut().find(|d| d.device_id == trimmed) else {
                    return Err(format!("未找到已配对设备 `{trimmed}`"));
                };
                if rec.revoked_at.is_none() {
                    rec.revoked_at = Some(now);
                }
                Ok(Some(PairedDeviceDto {
                    device_id: rec.device_id.clone(),
                    device_name: rec.device_name.clone(),
                    client_os: rec.client_os.clone(),
                    client_arch: rec.client_arch.clone(),
                    paired_at: rec.paired_at.clone(),
                    last_seen_at: rec.last_seen_at.clone(),
                    online: false,
                    revoked_at: rec.revoked_at.clone(),
                }))
            })?
            .ok_or_else(|| format!("未找到已配对设备 `{trimmed}`"))?;

        // 立即向该设备所有活跃连接发送 4401 TOKEN_REVOKED 踢线信号
        self.shared.kick_device(trimmed, KickReason::TokenRevoked);
        self.shared.emit_updated_event();
        Ok(updated_dto)
    }

    /// 重置本机身份：踢掉全部在线设备、清空设备表、作废配对码、重新生成 `instance_id` 与 TLS 自签证书；
    /// 若当前处于监听态则自动热重载新证书。
    pub async fn reset_identity(&self) -> Result<RemoteAccessStatusDto, String> {
        let mut rt = self.runtime.lock().await;
        let was_running = rt.is_some();

        // 1. 立即切断所有在线客户端（TOKEN_REVOKED）并释放旧监听器
        self.stop_locked(&mut rt, KickReason::TokenRevoked).await;

        // 2. 清空配对码并先落盘清空已配对设备表（串行持久化锁防并发覆盖）
        self.shared.pairing.lock().unwrap().clear();
        self.shared.mutate_devices_persist(|list| {
            list.clear();
            Ok(Some(()))
        })?;

        // 3. 重新生成 instance_id（先落盘再提交内存）并覆写自签 TLS 证书与私钥
        let next_cfg = {
            let mut candidate = self.shared.config.read().unwrap().clone();
            candidate.instance_id = generate_instance_id();
            save_remote_access_config(&self.shared.data_dir, &candidate)?;
            *self.shared.config.write().unwrap() = candidate.clone();
            candidate
        };
        let fresh_id = create_and_persist_tls_identity(&self.shared.data_dir, &next_cfg.host_name)?;
        *self.shared.tls_identity.write().unwrap() = Some(fresh_id);

        // 4. 若原本处于监听态，使用新证书重新启动监听
        if was_running && next_cfg.enabled {
            let backend_opt = self
                .shared
                .backend_weak
                .read()
                .unwrap()
                .as_ref()
                .and_then(|w| w.upgrade());
            if let Some(backend) = backend_opt {
                let (tcp_listener, local_addr, tls_acceptor) = self
                    .bind_and_prepare_listener(&next_cfg)
                    .await
                    .map_err(|err| {
                        *self.shared.last_error.write().unwrap() = Some(err.clone());
                        err
                    })?;
                *rt = Some(self.launch_bound_listener(
                    tcp_listener,
                    local_addr,
                    tls_acceptor,
                    backend,
                ));
            }
        }
        *self.shared.last_error.write().unwrap() = None;
        self.shared.emit_updated_event();
        Ok(self.shared.status_snapshot())
    }
}

/// 显式返回擦除类型的 `Pin<Box<dyn Future + Send>>`，切断 `serve_io -> dispatch_rpc -> configure -> accept_loop -> serve_io` 的 async auto-trait 递归推导环。
fn run_wss_accept_loop(
    listener: TcpListener,
    tls_acceptor: TlsAcceptor,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((tcp_stream, peer_addr)) => {
                            // TCP accept 后、TLS 握手前立即按有效 AccessScope 拦截非法来源 IP
                            let scope = shared.effective_config().access_scope;
                            if !is_ip_allowed(peer_addr.ip(), scope) {
                                drop(tcp_stream);
                                continue;
                            }
                            let _ = tcp_stream.set_nodelay(true);
                            let acceptor = tls_acceptor.clone();
                            let b = Arc::clone(&backend);
                            let s = Arc::clone(&shared);
                            let peer_ip = peer_addr.ip();
                            tokio::spawn(async move {
                                handle_incoming_connection(tcp_stream, peer_ip, acceptor, b, s)
                                    .await;
                            });
                        }
                        Err(e) => {
                            eprintln!("[zf-remote-listener] accept 异常: {e}");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    })
}

#[derive(Debug, Clone)]
enum WsRoute {
    Pair,
    Session { device_id: String },
    RevokedDevice,
}

fn build_http_error_response(status: StatusCode, body: &str) -> ErrorResponse {
    let mut resp = ErrorResponse::new(Some(body.to_string()));
    *resp.status_mut() = status;
    resp
}

fn extract_bearer_token(req: &Request) -> Option<String> {
    let raw = req.headers().get("authorization")?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let trimmed = token.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_device_id(req: &Request) -> Option<String> {
    let raw = req.headers().get("x-zf-device-id")?.to_str().ok()?.trim();
    (!raw.is_empty()).then(|| raw.to_string())
}

fn build_ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(16 * 1024 * 1024);
    cfg.max_frame_size = Some(8 * 1024 * 1024);
    cfg
}

async fn handle_incoming_connection(
    tcp_stream: TcpStream,
    peer_ip: IpAddr,
    tls_acceptor: TlsAcceptor,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
) {
    let tls_stream = match tokio::time::timeout(
        Duration::from_secs(TLS_HANDSHAKE_TIMEOUT_SECS),
        tls_acceptor.accept(tcp_stream),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return,
    };

    let route_slot: Arc<StdMutex<Option<WsRoute>>> = Arc::new(StdMutex::new(None));
    let route_capture = Arc::clone(&route_slot);
    let shared_for_hdr = Arc::clone(&shared);

    // 为 WebSocket HTTP Upgrade 握手增加超时，抵御 Slowloris / 挂起升级攻击
    let ws_stream = match tokio::time::timeout(
        Duration::from_secs(TLS_HANDSHAKE_TIMEOUT_SECS),
        tokio_tungstenite::accept_hdr_async_with_config(
            tls_stream,
            move |req: &Request, response: Response| -> Result<Response, ErrorResponse> {
                match req.uri().path() {
                    "/zf/v1/pair" => {
                        *route_capture.lock().unwrap() = Some(WsRoute::Pair);
                        Ok(response)
                    }
                    "/zf/v1/ws" => {
                        let Some(token) = extract_bearer_token(req) else {
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        };
                        let Some(device_id) = extract_device_id(req) else {
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        };

                        let devices = shared_for_hdr.devices.read().unwrap();
                        let matched = devices.iter().find(|d| d.device_id == device_id);
                        let Some(rec) = matched else {
                            // 未知设备与错误令牌返回完全一致的 401 提示，防止枚举已配对 device_id
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        };

                        // 无论设备是否已吊销，先恒定时间校验令牌哈希，防止伪造请求探测设备存在或吊销状态
                        if !constant_time_verify_token_hash(&token, &rec.token_sha256) {
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        }

                        if rec.revoked_at.is_some() {
                            *route_capture.lock().unwrap() = Some(WsRoute::RevokedDevice);
                            return Ok(response);
                        }

                        *route_capture.lock().unwrap() = Some(WsRoute::Session { device_id });
                        Ok(response)
                    }
                    _ => Err(build_http_error_response(
                        StatusCode::NOT_FOUND,
                        "未找到对应的 ZeroFlow WSS 端点",
                    )),
                }
            },
            Some(build_ws_config()),
        ),
    )
    .await
    {
        Ok(Ok(ws)) => ws,
        _ => return,
    };

    let route = route_slot.lock().unwrap().take();
    match route {
        Some(WsRoute::Pair) => {
            handle_pair_endpoint(ws_stream, backend, shared).await;
        }
        Some(WsRoute::RevokedDevice) => {
            let mut ws = ws_stream;
            let _ = tokio::time::timeout(
                Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                ws.send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED),
                    reason: WS_CLOSE_REASON_TOKEN_REVOKED.into(),
                }))),
            )
            .await;
            let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.flush())
                .await;
        }
        Some(WsRoute::Session { device_id }) => {
            handle_ws_session(ws_stream, backend, shared, device_id, peer_ip).await;
        }
        None => {}
    }
}

#[derive(Debug, Deserialize)]
struct PairRequestPayload {
    code: String,
    #[serde(default)]
    client_name: String,
    #[serde(default)]
    client_os: String,
    #[serde(default)]
    client_arch: String,
}

async fn ws_send_text_and_close_bounded<S>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
    text: String,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let _ = ws_send_bounded(ws, Message::Text(text.into())).await;
    let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.close(None)).await;
}

async fn handle_pair_endpoint<S>(
    mut ws: tokio_tungstenite::WebSocketStream<S>,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let first_msg = tokio::time::timeout(
        Duration::from_secs(PAIR_HANDSHAKE_TIMEOUT_SECS),
        ws.next(),
    )
    .await;

    let text = match first_msg {
        Ok(Some(Ok(Message::Text(t)))) => t.to_string(),
        _ => {
            let _ =
                tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.close(None))
                    .await;
            return;
        }
    };

    let req: PairRequestPayload = match serde_json::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            let resp = serde_json::json!({
                "ok": false,
                "error": format!("配对请求 JSON 格式无效: {e}"),
            });
            ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
            return;
        }
    };

    // 1. 恒定时间校验并核销一次性配对码（先释放互斥锁再执行异步网络发送）
    let verify_res = shared.pairing.lock().unwrap().verify_and_consume(&req.code);
    if let Err(err) = verify_res {
        let resp = serde_json::json!({
            "ok": false,
            "error": err,
        });
        ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
        shared.emit_updated_event();
        return;
    }

    // 2. 颁发高熵 256-bit 设备令牌，服务端仅落盘其 SHA-256 哈希
    let device_id = format!("dev-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let device_token = match random_secret_base64url(32) {
        Ok(t) => t,
        Err(e) => {
            let resp = serde_json::json!({
                "ok": false,
                "error": e,
            });
            ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
            return;
        }
    };
    let token_sha256 = sha256_hex(device_token.as_bytes());
    let now = Utc::now().to_rfc3339();
    let device_name = if req.client_name.trim().is_empty() {
        "ZeroFlow Client".to_string()
    } else {
        req.client_name.trim().to_string()
    };
    let client_os = if req.client_os.trim().is_empty() {
        "unknown".to_string()
    } else {
        req.client_os.trim().to_string()
    };
    let client_arch = if req.client_arch.trim().is_empty() {
        "unknown".to_string()
    } else {
        req.client_arch.trim().to_string()
    };

    let record = PairedDeviceRecord {
        device_id: device_id.clone(),
        device_name,
        client_os,
        client_arch,
        token_sha256,
        paired_at: now.clone(),
        last_seen_at: Some(now),
        revoked_at: None,
    };

    // 先原子落盘再提交内存，磁盘失败时不留下内存脏设备
    if let Err(e) = shared.mutate_devices_persist(|list| {
        list.push(record);
        Ok(Some(()))
    }) {
        let resp = serde_json::json!({
            "ok": false,
            "error": format!("保存已配对设备失败: {e}"),
        });
        ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
        return;
    }

    let (instance_id, host_name) = {
        let cfg = shared.effective_config();
        (cfg.instance_id, cfg.host_name)
    };
    let host_info = backend.svc_host_info();
    let resp = serde_json::json!({
        "ok": true,
        "device_id": device_id,
        "device_token": device_token,
        "instance_id": instance_id,
        "host_name": host_name,
        "host_info": host_info,
    });

    ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
    shared.emit_updated_event();
}

enum HighPriorityWsMsg {
    Text(String),
    Pong(Vec<u8>),
}

async fn connect_loopback_target(host: &str, port: u16) -> Result<TcpStream, String> {
    if port == 0 {
        return Err("目标端口不能为 0".to_string());
    }
    let trimmed = host.trim();
    if trimmed == "127.0.0.1" {
        return tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)),
        )
        .await
        .map_err(|_| format!("连接 127.0.0.1:{port} 超时"))?
        .map_err(|e| format!("连接 127.0.0.1:{port} 失败: {e}"));
    }
    if trimmed == "::1" {
        return tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)),
        )
        .await
        .map_err(|_| format!("连接 [::1]:{port} 超时"))?
        .map_err(|e| format!("连接 [::1]:{port} 失败: {e}"));
    }
    if trimmed.eq_ignore_ascii_case("localhost") {
        // 严格直连回环 IPv4/IPv6，绝不依赖外部 DNS 或 /etc/hosts 解析避免跳板绕过
        if let Ok(Ok(stream)) = tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)),
        )
        .await
        {
            return Ok(stream);
        }
        return tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)),
        )
        .await
        .map_err(|_| format!("连接 localhost:{port} 超时"))?
        .map_err(|e| format!("连接 localhost:{port} 失败: {e}"));
    }
    Err(format!(
        "安全策略拒绝转发目标 `{host}:{port}`：仅允许回环地址 127.0.0.1 / ::1 / localhost"
    ))
}

enum TunnelStreamState {
    /// 正在异步连接回环目标 TCP，已预占 `stream_id` 槽位防止并发重复打开。
    Connecting,
    /// 回环目标 TCP 已就绪，可接收客户端发来的 `DATA` 载荷。
    Open { tx: mpsc::Sender<Vec<u8>> },
    /// 客户端写方向已半关闭（`tx` 已释放以向回环 TCP 发送 FIN），但读方向仍开放继续回传完整响应。
    HalfClosed,
}

struct TunnelStreamSlot {
    generation: u64,
    cancel_tx: watch::Sender<bool>,
    state: TunnelStreamState,
}

fn close_frame_for_kick(reason: KickReason) -> CloseFrame {
    match reason {
        KickReason::TokenRevoked => CloseFrame {
            code: CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED),
            reason: WS_CLOSE_REASON_TOKEN_REVOKED.into(),
        },
        KickReason::ServerStopping => CloseFrame {
            code: CloseCode::Away,
            reason: "SERVER_STOPPING".into(),
        },
        KickReason::AccessScopeDenied => CloseFrame {
            code: CloseCode::Policy,
            reason: "ACCESS_SCOPE_DENIED".into(),
        },
    }
}

enum BinDataOutMsg {
    /// 隧道原始 TCP 数据帧。
    Data(Vec<u8>),
    /// 队列冲刷栅栏：通知流读任务此前排入的所有 `Data` 帧已发送完毕，确保正常 EOF 的 `Close` 不会反超尾块数据。
    Barrier(oneshot::Sender<()>),
}

/// 通过唯一有界 FIFO 控制通道投递隧道控制帧（`OpenOk` / `OpenErr` / `Close`）：
/// - 保证跨 generation 复用 `stream_id` 时控制帧严格 FIFO 有序、绝不派生无界任务；
/// - 若连控制通道都已完全写满（说明对端长期停滞不消费），直接触发 `conn_cancel_tx` 干净断开僵死连接。
fn send_bin_control_or_cancel(
    ctrl_tx: &mpsc::Sender<Vec<u8>>,
    conn_cancel_tx: &watch::Sender<bool>,
    payload: Vec<u8>,
) -> bool {
    match ctrl_tx.try_send(payload) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(_)) | Err(mpsc::error::TrySendError::Closed(_)) => {
            let _ = conn_cancel_tx.send(true);
            false
        }
    }
}

/// 仅当槽位 `generation` 匹配时移除并取消，返回是否移除了自身（避免旧流收尾误删已被客户端复用重开的同 `stream_id` 新流）。
async fn remove_tunnel_slot_if_gen(
    streams_map: &AsyncMutex<HashMap<u32, TunnelStreamSlot>>,
    stream_id: u32,
    expected_gen: u64,
) -> bool {
    let mut guard = streams_map.lock().await;
    if guard
        .get(&stream_id)
        .is_some_and(|slot| slot.generation == expected_gen)
    {
        if let Some(slot) = guard.remove(&stream_id) {
            let _ = slot.cancel_tx.send(true);
        }
        true
    } else {
        false
    }
}

/// 异步带超时发送 WS 帧（写超时即视为对端僵死）。
async fn ws_send_bounded<SinkT>(sink: &mut SinkT, msg: Message) -> bool
where
    SinkT: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), sink.send(msg)).await,
        Ok(Ok(()))
    )
}

async fn handle_ws_session<S>(
    mut ws: tokio_tungstenite::WebSocketStream<S>,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
    device_id: String,
    peer_ip: IpAddr,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (conn_id, mut kick_rx) = shared.register_session(&device_id, peer_ip);
    // 二次复核设备状态与来源网段：杜绝 HTTP 升级校验通过后、登记会话前并发吊销/收紧策略导致的 TOCTOU 绕过
    if !shared.is_device_active(&device_id) {
        shared.unregister_session(&device_id, conn_id);
        let _ = ws_send_bounded(
            &mut ws,
            Message::Close(Some(close_frame_for_kick(KickReason::TokenRevoked))),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.flush()).await;
        return;
    }
    let current_scope = shared.effective_config().access_scope;
    if !is_ip_allowed(peer_ip, current_scope) {
        shared.unregister_session(&device_id, conn_id);
        let _ = ws_send_bounded(
            &mut ws,
            Message::Close(Some(close_frame_for_kick(KickReason::AccessScopeDenied))),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.flush()).await;
        return;
    }
    // 确认设备仍有效后再更新 last_seen_at，避免为已吊销设备额外落盘
    shared.touch_device_last_seen(&device_id);
    shared.emit_updated_event();

    let (mut ws_sink, mut ws_stream) = ws.split();
    // 三级有界队列：高优先文本 RPC/事件/Pong > 严格 FIFO 隧道控制帧（OpenOk/OpenErr/Close）> 受背压限制的隧道数据帧（Data）
    let (high_tx, mut high_rx) = mpsc::channel::<HighPriorityWsMsg>(512);
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Vec<u8>>(256);
    let (bin_tx, mut bin_rx) = mpsc::channel::<BinDataOutMsg>(64);
    let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);

    // 1. 桥接 serve_io 文本 RPC 与实时事件流
    let (bridge_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let (bridge_r, mut bridge_w) = tokio::io::split(bridge_io);
    let mut serve_task = tokio::spawn(async move {
        let _ = serve_io(backend, srv_r, srv_w).await;
    });

    // 2. 将 serve_io 输出的 WireMessage 行转为纯 JSON WebSocket 文本帧送入高优先级队列
    let high_tx_for_rpc = high_tx.clone();
    let rpc_out_task = tokio::spawn(async move {
        let mut reader = BufReader::new(bridge_r);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        continue;
                    }
                    let json_body = trimmed.strip_prefix(RPC_FRAME_PREFIX).unwrap_or(trimmed);
                    if high_tx_for_rpc
                        .send(HighPriorityWsMsg::Text(json_body.to_string()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    // 3. 唯一 WS 写入循环（严格 biased 优先级：踢线关闭 > 文本 RPC/事件/Pong > 二进制隧道帧，且所有写操作均有界超时）
    let mut writer_kick_rx = kick_rx.clone();
    let writer_cancel_tx = conn_cancel_tx.clone();
    let mut ws_writer_task = tokio::spawn(async move {
        loop {
            // 每轮先直检一次踢线标志，避免登记与任务调度间隙已触发信号时的版本边缘问题
            let pending_kick = *writer_kick_rx.borrow();
            if let Some(reason) = pending_kick {
                let _ = ws_send_bounded(
                    &mut ws_sink,
                    Message::Close(Some(close_frame_for_kick(reason))),
                )
                .await;
                let _ = tokio::time::timeout(
                    Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                    ws_sink.flush(),
                )
                .await;
                let _ = writer_cancel_tx.send(true);
                break;
            }
            tokio::select! {
                biased;

                changed = writer_kick_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let kick_reason = *writer_kick_rx.borrow();
                    if let Some(reason) = kick_reason {
                        let _ = ws_send_bounded(
                            &mut ws_sink,
                            Message::Close(Some(close_frame_for_kick(reason))),
                        )
                        .await;
                        let _ = tokio::time::timeout(
                            Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                            ws_sink.flush(),
                        )
                        .await;
                        let _ = writer_cancel_tx.send(true);
                        break;
                    }
                }
                maybe_high = high_rx.recv() => {
                    match maybe_high {
                        Some(HighPriorityWsMsg::Text(txt)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Text(txt.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        Some(HighPriorityWsMsg::Pong(data)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Pong(data.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        None => break,
                    }
                }
                maybe_ctrl = ctrl_rx.recv() => {
                    match maybe_ctrl {
                        Some(ctrl_frame) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Binary(ctrl_frame.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        None => break,
                    }
                }
                maybe_bin = bin_rx.recv() => {
                    match maybe_bin {
                        Some(BinDataOutMsg::Data(bin)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Binary(bin.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        Some(BinDataOutMsg::Barrier(ack_tx)) => {
                            let _ = ack_tx.send(());
                        }
                        None => break,
                    }
                }
            }
        }
    });

    // 4. WS 读取循环：分发文本 RPC 与二进制多路复用隧道帧（全路径不阻塞在 bin_tx.send）
    let tunnel_streams: Arc<AsyncMutex<HashMap<u32, TunnelStreamSlot>>> =
        Arc::new(AsyncMutex::new(HashMap::new()));
    let mut next_stream_gen: u64 = 1;
    let mut read_conn_cancel_rx = conn_cancel_rx.clone();

    loop {
        if kick_rx.borrow().is_some() || *read_conn_cancel_rx.borrow() {
            break;
        }
        let next_item = tokio::select! {
            biased;
            changed = kick_rx.changed() => {
                if changed.is_err() || kick_rx.borrow().is_some() {
                    break;
                }
                continue;
            }
            changed = read_conn_cancel_rx.changed() => {
                if changed.is_err() || *read_conn_cancel_rx.borrow() {
                    break;
                }
                continue;
            }
            item = ws_stream.next() => item,
        };

        let Some(msg_res) = next_item else {
            break;
        };
        let msg = match msg_res {
            Ok(m) => m,
            Err(_) => break,
        };

        match msg {
            Message::Text(txt) => {
                let raw = txt.as_str().trim();
                if raw.is_empty() {
                    continue;
                }
                // 兼容单行纯 JSON、多行格式化 JSON 与带 RPC_FRAME_PREFIX 帧
                let normalized_line = if raw.starts_with(RPC_FRAME_PREFIX) || !raw.contains('\n') {
                    format!("{raw}\n")
                } else if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) {
                    match serde_json::to_string(&val) {
                        Ok(compact) => format!("{compact}\n"),
                        Err(_) => continue,
                    }
                } else {
                    continue;
                };
                if bridge_w.write_all(normalized_line.as_bytes()).await.is_err() {
                    break;
                }
                if bridge_w.flush().await.is_err() {
                    break;
                }
            }
            Message::Binary(bytes) => {
                let frame = match TunnelFrame::decode(bytes.as_ref()) {
                    Ok(f) => f,
                    Err(_) => continue,
                };
                match frame {
                    TunnelFrame::Open {
                        stream_id,
                        host,
                        port,
                    } => {
                        if !is_allowed_tunnel_target(&host) || port == 0 {
                            let err_frame = TunnelFrame::OpenErr {
                                stream_id,
                                message: format!(
                                    "安全策略拒绝转发目标 `{host}:{port}`：仅允许回环地址 127.0.0.1 / ::1 / localhost"
                                ),
                            };
                            if !send_bin_control_or_cancel(
                                &ctrl_tx,
                                &conn_cancel_tx,
                                err_frame.encode(),
                            ) {
                                break;
                            }
                            continue;
                        }

                        // 在同一把锁内校验重复/上限并立即预占 Connecting 槽位，杜绝并发重复 Open 竞态与连接数超限
                        let (stream_gen, mut stream_cancel_rx) = {
                            let mut guard = tunnel_streams.lock().await;
                            if guard.contains_key(&stream_id) {
                                let err_frame = TunnelFrame::OpenErr {
                                    stream_id,
                                    message: format!("隧道流 ID `{stream_id}` 已存在"),
                                };
                                drop(guard);
                                if !send_bin_control_or_cancel(
                                    &ctrl_tx,
                                    &conn_cancel_tx,
                                    err_frame.encode(),
                                ) {
                                    break;
                                }
                                continue;
                            }
                            if guard.len() >= MAX_TUNNEL_STREAMS_PER_CONN {
                                let err_frame = TunnelFrame::OpenErr {
                                    stream_id,
                                    message: "当前连接并发端口转发流数量已达上限".to_string(),
                                };
                                drop(guard);
                                if !send_bin_control_or_cancel(
                                    &ctrl_tx,
                                    &conn_cancel_tx,
                                    err_frame.encode(),
                                ) {
                                    break;
                                }
                                continue;
                            }
                            let gen = next_stream_gen;
                            next_stream_gen = next_stream_gen.wrapping_add(1).max(1);
                            let (cancel_tx, cancel_rx) = watch::channel(false);
                            guard.insert(
                                stream_id,
                                TunnelStreamSlot {
                                    generation: gen,
                                    cancel_tx,
                                    state: TunnelStreamState::Connecting,
                                },
                            );
                            (gen, cancel_rx)
                        };

                        // 异步建立回环 TCP 连接并双向泵送数据，全程受 conn_cancel_rx 与单流 stream_cancel_rx 双重取消保护
                        let streams_map = Arc::clone(&tunnel_streams);
                        let ctrl_out = ctrl_tx.clone();
                        let bin_out = bin_tx.clone();
                        let task_conn_cancel_tx = conn_cancel_tx.clone();
                        let mut conn_cancel = conn_cancel_rx.clone();
                        tokio::spawn(async move {
                            let connect_outcome = tokio::select! {
                                biased;
                                _ = conn_cancel.changed() => None,
                                _ = stream_cancel_rx.changed() => None,
                                res = connect_loopback_target(&host, port) => Some(res),
                            };

                            let tcp = match connect_outcome {
                                None => {
                                    let _ = remove_tunnel_slot_if_gen(
                                        &streams_map,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                    return;
                                }
                                Some(Ok(s)) => s,
                                Some(Err(msg)) => {
                                    let removed = remove_tunnel_slot_if_gen(
                                        &streams_map,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                    if removed {
                                        send_bin_control_or_cancel(
                                            &ctrl_out,
                                            &task_conn_cancel_tx,
                                            TunnelFrame::OpenErr {
                                                stream_id,
                                                message: msg,
                                            }
                                            .encode(),
                                        );
                                    }
                                    return;
                                }
                            };
                            let _ = tcp.set_nodelay(true);

                            let (stream_tx, mut stream_rx) =
                                mpsc::channel::<Vec<u8>>(TUNNEL_STREAM_QUEUE_FRAMES);
                            {
                                let mut guard = streams_map.lock().await;
                                if *conn_cancel.borrow() || *stream_cancel_rx.borrow() {
                                    drop(guard);
                                    let _ = remove_tunnel_slot_if_gen(
                                        &streams_map,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                    return;
                                }
                                match guard.get_mut(&stream_id) {
                                    Some(slot) if slot.generation == stream_gen => {
                                        slot.state = TunnelStreamState::Open { tx: stream_tx };
                                    }
                                    _ => return,
                                }
                            }

                            // 通过唯一 FIFO 控制通道发出 OpenOk（优先级高于 Data），严格保证 OpenOk 先于 Data 且与 Close 顺序一致
                            if !send_bin_control_or_cancel(
                                &ctrl_out,
                                &task_conn_cancel_tx,
                                TunnelFrame::OpenOk { stream_id }.encode(),
                            ) {
                                let _ = remove_tunnel_slot_if_gen(
                                    &streams_map,
                                    stream_id,
                                    stream_gen,
                                )
                                .await;
                                return;
                            }

                            let (mut tcp_read, mut tcp_write) = tcp.into_split();
                            let mut write_conn_cancel = conn_cancel.clone();
                            let mut write_stream_cancel = stream_cancel_rx.clone();
                            let write_task = tokio::spawn(async move {
                                loop {
                                    if *write_conn_cancel.borrow() || *write_stream_cancel.borrow()
                                    {
                                        let _ = tcp_write.shutdown().await;
                                        break;
                                    }
                                    tokio::select! {
                                        biased;
                                        _ = write_conn_cancel.changed() => {
                                            if *write_conn_cancel.borrow() {
                                                let _ = tcp_write.shutdown().await;
                                                break;
                                            }
                                        }
                                        _ = write_stream_cancel.changed() => {
                                            if *write_stream_cancel.borrow() {
                                                let _ = tcp_write.shutdown().await;
                                                break;
                                            }
                                        }
                                        chunk = stream_rx.recv() => {
                                            match chunk {
                                                Some(data) => {
                                                    if tcp_write.write_all(&data).await.is_err() {
                                                        break;
                                                    }
                                                }
                                                None => {
                                                    let _ = tcp_write.shutdown().await;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                            });

                            let mut buf = vec![0u8; TUNNEL_MAX_CHUNK_BYTES];
                            let mut had_data_sent = false;
                            loop {
                                if *conn_cancel.borrow() || *stream_cancel_rx.borrow() {
                                    break;
                                }
                                tokio::select! {
                                    biased;
                                    _ = conn_cancel.changed() => {
                                        if *conn_cancel.borrow() {
                                            break;
                                        }
                                    }
                                    _ = stream_cancel_rx.changed() => {
                                        if *stream_cancel_rx.borrow() {
                                            break;
                                        }
                                    }
                                    n = tcp_read.read(&mut buf) => {
                                        match n {
                                            Ok(0) | Err(_) => break,
                                            Ok(len) => {
                                                let encoded = TunnelFrame::Data {
                                                    stream_id,
                                                    payload: buf[..len].to_vec(),
                                                }
                                                .encode();
                                                let sent = tokio::select! {
                                                    biased;
                                                    _ = conn_cancel.changed() => false,
                                                    _ = stream_cancel_rx.changed() => false,
                                                    r = bin_out.send(BinDataOutMsg::Data(encoded)) => r.is_ok(),
                                                };
                                                if !sent {
                                                    break;
                                                }
                                                had_data_sent = true;
                                            }
                                        }
                                    }
                                }
                            }

                            write_task.abort();
                            drop(tcp_read);

                            // 若本次正常读到 EOF 且曾发送过 Data，先通过 Barrier 等待数据队列冲刷完毕再发控制通道 Close，避免 Close 反超尾块 Data
                            if had_data_sent
                                && !*conn_cancel.borrow()
                                && !*stream_cancel_rx.borrow()
                            {
                                let (ack_tx, ack_rx) = oneshot::channel();
                                let queued = tokio::select! {
                                    biased;
                                    _ = conn_cancel.changed() => false,
                                    _ = stream_cancel_rx.changed() => false,
                                    r = bin_out.send(BinDataOutMsg::Barrier(ack_tx)) => r.is_ok(),
                                };
                                if queued {
                                    let _ = tokio::select! {
                                        biased;
                                        _ = conn_cancel.changed() => (),
                                        _ = stream_cancel_rx.changed() => (),
                                        _ = ack_rx => (),
                                    };
                                }
                            }

                            // 仅当本流正常结束（未被连接或客户端主动取消）且 generation 仍占据槽位时移除并通知对端 Close，防止误删/误关已复用的同 ID 新流
                            let was_cancelled =
                                *conn_cancel.borrow() || *stream_cancel_rx.borrow();
                            let removed_self = remove_tunnel_slot_if_gen(
                                &streams_map,
                                stream_id,
                                stream_gen,
                            )
                            .await;
                            if removed_self && !was_cancelled {
                                send_bin_control_or_cancel(
                                    &ctrl_out,
                                    &task_conn_cancel_tx,
                                    TunnelFrame::Close { stream_id }.encode(),
                                );
                            }
                        });
                    }
                    TunnelFrame::Data { stream_id, payload } => {
                        let target_opt = {
                            let guard = tunnel_streams.lock().await;
                            guard.get(&stream_id).and_then(|slot| match &slot.state {
                                TunnelStreamState::Open { tx } => {
                                    Some((slot.generation, tx.clone()))
                                }
                                TunnelStreamState::Connecting | TunnelStreamState::HalfClosed => {
                                    None
                                }
                            })
                        };
                        if let Some((stream_gen, tx)) = target_opt {
                            match tx.try_send(payload) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(data)) => {
                                    // 单流背压满载时仅等待极短有界时长（200ms），超时立即驱逐该慢流以保护整条 WSS 的 RPC 与心跳
                                    let send_res = tokio::select! {
                                        biased;
                                        _ = kick_rx.changed() => Err(()),
                                        r = tokio::time::timeout(
                                            Duration::from_millis(TUNNEL_WRITE_BACKPRESSURE_TIMEOUT_MS),
                                            tx.send(data),
                                        ) => match r {
                                            Ok(Ok(())) => Ok(()),
                                            _ => Err(()),
                                        }
                                    };
                                    if send_res.is_err() {
                                        let removed = remove_tunnel_slot_if_gen(
                                            &tunnel_streams,
                                            stream_id,
                                            stream_gen,
                                        )
                                        .await;
                                        if removed
                                            && !send_bin_control_or_cancel(
                                                &ctrl_tx,
                                                &conn_cancel_tx,
                                                TunnelFrame::Close { stream_id }.encode(),
                                            )
                                        {
                                            break;
                                        }
                                    }
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => {
                                    let _ = remove_tunnel_slot_if_gen(
                                        &tunnel_streams,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    TunnelFrame::HalfClose { stream_id } => {
                        // 仅释放 write_task 的发送端（触发有序写完残余缓冲后对回环 TCP 调用 shutdown 发送 FIN），
                        // 不触发 cancel_tx，确保 tcp_read 继续流式回传远端慢速响应直至自然 EOF 发送 Close。
                        let mut guard = tunnel_streams.lock().await;
                        if let Some(slot) = guard.get_mut(&stream_id) {
                            if matches!(slot.state, TunnelStreamState::Open { .. }) {
                                slot.state = TunnelStreamState::HalfClosed;
                            }
                        }
                    }
                    TunnelFrame::Close { stream_id } => {
                        // 立即移除槽位并触发单流取消信号（无论处于 Connecting 还是 Open/HalfClosed 态，均立刻退出并释放 TCP socket）
                        let removed_slot = tunnel_streams.lock().await.remove(&stream_id);
                        if let Some(slot) = removed_slot {
                            let _ = slot.cancel_tx.send(true);
                        }
                    }
                    TunnelFrame::OpenOk { .. } | TunnelFrame::OpenErr { .. } => {}
                }
            }
            Message::Ping(data) => {
                let _ = high_tx.try_send(HighPriorityWsMsg::Pong(data.to_vec()));
            }
            Message::Pong(_) => {}
            Message::Close(_) => break,
            Message::Frame(_) => {}
        }
    }

    // 5. 断线立即注销在线态，随后中止转发/取消所有隧道并在有界超时内收尾子任务（杜绝挂死清理）
    shared.unregister_session(&device_id, conn_id);
    shared.emit_updated_event();

    let _ = conn_cancel_tx.send(true);
    {
        let mut guard = tunnel_streams.lock().await;
        for (_, slot) in guard.drain() {
            let _ = slot.cancel_tx.send(true);
        }
    }
    rpc_out_task.abort();
    drop(bridge_w);
    drop(high_tx);
    drop(ctrl_tx);
    drop(bin_tx);

    if tokio::time::timeout(
        Duration::from_secs(WS_DISCONNECT_CLEANUP_TIMEOUT_SECS),
        &mut serve_task,
    )
    .await
    .is_err()
    {
        serve_task.abort();
    }
    if tokio::time::timeout(
        Duration::from_secs(WS_DISCONNECT_CLEANUP_TIMEOUT_SECS),
        &mut ws_writer_task,
    )
    .await
    .is_err()
    {
        ws_writer_task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[test]
    fn access_scope_filters_ips_strictly() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let lo6: IpAddr = "::1".parse().unwrap();
        let lan: IpAddr = "192.168.1.25".parse().unwrap();
        let lan_mapped: IpAddr = "::ffff:192.168.1.25".parse().unwrap();
        let ts: IpAddr = "100.88.12.5".parse().unwrap();
        let ts6: IpAddr = "fd7a:115c:a1e0::1".parse().unwrap();
        let pub_ip: IpAddr = "8.8.8.8".parse().unwrap();
        let pub_mapped: IpAddr = "::ffff:8.8.8.8".parse().unwrap();

        assert!(is_ip_allowed(lo, AccessScope::LoopbackOnly));
        assert!(is_ip_allowed(lo6, AccessScope::LoopbackOnly));
        assert!(!is_ip_allowed(lan, AccessScope::LoopbackOnly));

        assert!(is_ip_allowed(lo, AccessScope::PrivateAndTailscale));
        assert!(is_ip_allowed(lan, AccessScope::PrivateAndTailscale));
        assert!(is_ip_allowed(lan_mapped, AccessScope::PrivateAndTailscale));
        assert!(is_ip_allowed(ts, AccessScope::PrivateAndTailscale));
        assert!(is_ip_allowed(ts6, AccessScope::PrivateAndTailscale));
        assert!(!is_ip_allowed(pub_ip, AccessScope::PrivateAndTailscale));
        assert!(!is_ip_allowed(pub_mapped, AccessScope::PrivateAndTailscale));

        assert!(is_ip_allowed(pub_ip, AccessScope::AllowPublic));
    }

    #[test]
    fn pairing_code_single_use_and_locks_after_five_failures() {
        let mut mgr = PairingState::default();
        let created = mgr.issue(600);
        // 错误 5 次立即锁定
        for i in 0..5 {
            let err = mgr.verify_and_consume("wrong-code").unwrap_err();
            if i == 4 {
                assert!(
                    err.contains("PAIRING_LOCKED"),
                    "第 5 次失败应进入锁定态: {err}"
                );
            }
        }
        // 即便输入正确码也必须被拒
        let locked_err = mgr.verify_and_consume(&created.secret).unwrap_err();
        assert!(
            locked_err.contains("PAIRING_LOCKED"),
            "锁定期应返回 PAIRING_LOCKED: {locked_err}"
        );

        // 重新签发可成功核销一次，二次复用失败
        let second = mgr.issue(600);
        assert!(mgr.verify_and_consume(&second.secret).is_ok());
        assert!(mgr.verify_and_consume(&second.secret).is_err());
    }

    #[test]
    fn tunnel_frame_roundtrip_and_loopback_target_validation() {
        let open = TunnelFrame::Open {
            stream_id: 42,
            host: "127.0.0.1".into(),
            port: 5173,
        };
        let encoded = open.encode();
        assert_eq!(TunnelFrame::decode(&encoded).unwrap(), open);

        let frames = vec![
            TunnelFrame::OpenOk { stream_id: 42 },
            TunnelFrame::OpenErr {
                stream_id: 42,
                message: "连接失败".into(),
            },
            TunnelFrame::Data {
                stream_id: 42,
                payload: vec![1, 2, 3, 255],
            },
            TunnelFrame::Close { stream_id: 42 },
            TunnelFrame::HalfClose { stream_id: 42 },
        ];
        for frame in frames {
            let bytes = frame.encode();
            assert_eq!(TunnelFrame::decode(&bytes).unwrap(), frame);
        }

        // 超出 32 KiB 的 DATA 帧应被解码器拒绝
        let oversized = TunnelFrame::Data {
            stream_id: 1,
            payload: vec![0u8; TUNNEL_MAX_CHUNK_BYTES + 1],
        }
        .encode();
        assert!(TunnelFrame::decode(&oversized).is_err());

        assert!(is_allowed_tunnel_target("127.0.0.1"));
        assert!(is_allowed_tunnel_target("::1"));
        assert!(is_allowed_tunnel_target("localhost"));
        assert!(!is_allowed_tunnel_target("192.168.1.1"));
        assert!(!is_allowed_tunnel_target("10.0.0.2"));
        assert!(!is_allowed_tunnel_target("127.0.0.2"));
    }

    #[test]
    fn self_signed_cert_generates_stable_spki_fingerprint() {
        let dir = tempfile::tempdir().unwrap();
        let id1 = load_or_create_tls_identity(dir.path(), "test-box").unwrap();
        let id2 = load_or_create_tls_identity(dir.path(), "test-box").unwrap();
        assert_eq!(id1.spki_sha256, id2.spki_sha256);
        assert_eq!(id1.spki_sha256.len(), 64);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(tls_key_path(dir.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "TLS 私钥权限必须严格为 0600");
        }
    }

    #[test]
    fn spki_extractor_matches_rcgen_public_key_der_exact_bytes() {
        let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let expected_spki_der = key_pair.public_key_der();
        let expected_fp = hex::encode(
            ring::digest::digest(&ring::digest::SHA256, &expected_spki_der).as_ref(),
        );
        let params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
        let extracted = extract_spki_sha256_from_cert_der(cert.der().as_ref()).unwrap();
        assert_eq!(extracted, expected_fp);
    }

    #[test]
    fn spki_extractor_rejects_malformed_der() {
        assert!(extract_spki_sha256_from_cert_der(&[]).is_err());
        assert!(extract_spki_sha256_from_cert_der(&[0x31, 0x00]).is_err());
        assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x80, 0x00, 0x00]).is_err());
        assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x05, 0x30, 0x01]).is_err());
        // 拒绝非最小长格式长度（<128 使用长格式、前导零）以及高标签号形式
        assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x81, 0x02, 0x30, 0x00]).is_err());
        assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x82, 0x00, 0x02, 0x30, 0x00]).is_err());
        assert!(extract_spki_sha256_from_cert_der(&[0x1f, 0x01, 0x00]).is_err());
    }

    #[test]
    fn short_code_derived_from_sha256_not_raw_secret_prefix() {
        let secret = "AAAABBBBccccdddd111122223333444455556666777";
        let code = derive_short_code(secret);
        assert_eq!(code.len(), 9);
        assert_eq!(code.as_bytes()[4], b'-');
        assert_ne!(code, "AAAA-BBBB", "短码不得直接取原始密钥前缀");
        let digest = sha256_bytes(secret.as_bytes());
        let expected_hex = hex::encode_upper(&digest[..4]);
        assert_eq!(code, format!("{}-{}", &expected_hex[..4], &expected_hex[4..8]));
    }

    #[test]
    fn rank_and_format_addrs_prioritizes_tailscale_then_private_then_ula() {
        let ips: Vec<IpAddr> = vec![
            "127.0.0.1".parse().unwrap(),
            "169.254.1.2".parse().unwrap(),
            "fe80::1".parse().unwrap(),
            "8.8.8.8".parse().unwrap(),
            "fd12:3456::1".parse().unwrap(),
            "192.168.1.20".parse().unwrap(),
            "fd7a:115c:a1e0::ab".parse().unwrap(),
            "100.88.12.5".parse().unwrap(),
            "100.88.12.5".parse().unwrap(),
        ];

        let private_only = rank_and_format_addrs(ips.clone(), 17860, false, false);
        assert_eq!(
            private_only,
            vec![
                "100.88.12.5:17860",
                "192.168.1.20:17860",
                "[fd7a:115c:a1e0::ab]:17860",
                "[fd12:3456::1]:17860",
            ]
        );

        let ipv4_only = rank_and_format_addrs(ips.clone(), 17860, false, true);
        assert_eq!(
            ipv4_only,
            vec!["100.88.12.5:17860", "192.168.1.20:17860"]
        );

        let with_public = rank_and_format_addrs(ips, 17860, true, false);
        assert_eq!(
            with_public,
            vec![
                "100.88.12.5:17860",
                "192.168.1.20:17860",
                "[fd7a:115c:a1e0::ab]:17860",
                "[fd12:3456::1]:17860",
                "8.8.8.8:17860",
            ]
        );
    }

    #[test]
    fn pairing_code_expires_after_ttl() {
        let mut mgr = PairingState::default();
        let issued = mgr.issue_with_duration(Duration::from_millis(1));
        std::thread::sleep(Duration::from_millis(10));
        let err = mgr.verify_and_consume(&issued.secret).unwrap_err();
        assert!(err.contains("PAIRING_EXPIRED"), "过期码应返回 PAIRING_EXPIRED: {err}");
    }

    /// 供环回集成测试使用的 SPKI Pinning 客户端证书校验器。
    #[derive(Debug)]
    struct TestSpkiVerifier {
        expected_spki_sha256: String,
        provider: Arc<rustls::crypto::CryptoProvider>,
    }

    impl rustls::client::danger::ServerCertVerifier for TestSpkiVerifier {
        fn verify_server_cert(
            &self,
            end_entity: &CertificateDer<'_>,
            _intermediates: &[CertificateDer<'_>],
            _server_name: &rustls_pki_types::ServerName<'_>,
            _ocsp_response: &[u8],
            _now: rustls_pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            let actual = extract_spki_sha256_from_cert_der(end_entity.as_ref())
                .map_err(|e| rustls::Error::General(e))?;
            if constant_time_str_eq(&actual, &self.expected_spki_sha256) {
                Ok(rustls::client::danger::ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General("SPKI_MISMATCH".to_string()))
            }
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    fn build_test_tls_connector(expected_spki_sha256: &str) -> tokio_rustls::TlsConnector {
        ensure_rustls_crypto_provider();
        let provider = Arc::new(ring_crypto_provider());
        let verifier = Arc::new(TestSpkiVerifier {
            expected_spki_sha256: expected_spki_sha256.to_string(),
            provider: Arc::clone(&provider),
        });
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth();
        tokio_rustls::TlsConnector::from(Arc::new(cfg))
    }

    fn extract_query_param(uri: &str, key: &str) -> Option<String> {
        let query = uri.split_once('?')?.1;
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == key {
                    return Some(v.to_string());
                }
            }
        }
        None
    }

    #[tokio::test]
    async fn live_loopback_wss_pair_rpc_tunnel_and_revoke_4401() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("zf_home");
        let empty_builtins = dir.path().join("builtins");
        fs::create_dir_all(&empty_builtins).unwrap();

        let backend = Arc::new(
            WorkbenchBackend::boot(data_dir.clone(), empty_builtins)
                .await
                .unwrap(),
        );
        backend.bind_remote_listener_backend();

        // 1. 默认零开放端口红线验证
        let init_status: RemoteAccessStatusDto = serde_json::from_value(
            crate::dispatch_rpc(&backend, "remote_access_status", serde_json::Value::Null)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(!init_status.enabled);
        assert!(!init_status.listening);
        assert_eq!(init_status.active_port, None);
        assert_eq!(backend.remote_listener.active_port(), None);

        // 未启用时禁止签发配对码
        assert!(crate::dispatch_rpc(
            &backend,
            "remote_access_create_pairing",
            serde_json::Value::Null
        )
        .await
        .is_err());

        // 2. 通过 RPC 热启动回环 WSS 监听器（port = 0 由系统分配）
        let started_status: RemoteAccessStatusDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_configure",
                serde_json::json!({
                    "enabled": true,
                    "bind_addr": "127.0.0.1",
                    "port": 0,
                    "access_scope": "loopback_only",
                    "host_name": "Loopback-Test-Box",
                }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert!(started_status.enabled);
        assert!(started_status.listening);
        let listen_port = started_status.active_port.expect("应分配实际监听端口");
        let spki = started_status
            .spki_sha256
            .clone()
            .expect("应返回 SPKI 指纹");
        assert_eq!(spki.len(), 64);

        // 验证 DaemonStatusDto 已自动包含 remote_listener 状态
        let daemon_dto = backend.daemon_status_dto().await;
        assert_eq!(
            daemon_dto.remote_listener.as_ref().and_then(|r| r.active_port),
            Some(listen_port)
        );

        // 验证 ports_list 自动排除自身 WSS 监听端口
        let listed_ports: Vec<crate::ports::ListeningPortDto> = serde_json::from_value(
            crate::dispatch_rpc(&backend, "ports_list", serde_json::Value::Null)
                .await
                .unwrap(),
        )
        .unwrap();
        assert!(
            listed_ports.iter().all(|p| p.port != listen_port),
            "ports_list 应自动排除 ZeroFlow 自身 WSS 端口 {listen_port}"
        );

        // 3. 签发一次性配对会话并验证 URI 字段
        let pairing: PairingSessionDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_create_pairing",
                serde_json::json!({ "ttl_secs": 300 }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert!(pairing.uri.starts_with("zf://pair?v=1&"));
        assert_eq!(pairing.spki_sha256, spki);
        assert_eq!(pairing.addresses, vec![format!("127.0.0.1:{listen_port}")]);
        let pair_code = extract_query_param(&pairing.uri, "code").expect("URI 必须含 code");

        // 4. SPKI 错配的 TLS 连接必须被立即拒绝
        let bad_connector = build_test_tls_connector(&"0".repeat(64));
        let bad_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let bad_server_name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
        let bad_tls_err = bad_connector
            .connect(bad_server_name, bad_tcp)
            .await
            .unwrap_err();
        assert!(
            bad_tls_err.to_string().contains("SPKI_MISMATCH"),
            "错误 SPKI 应返回 SPKI_MISMATCH: {bad_tls_err}"
        );

        // 5. 正确 SPKI 连接 /zf/v1/pair 完成配对换取设备令牌
        let connector = build_test_tls_connector(&spki);
        let tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                tcp,
            )
            .await
            .unwrap();
        let pair_req = format!("wss://127.0.0.1:{listen_port}/zf/v1/pair");
        let (mut pair_ws, _) = tokio_tungstenite::client_async(pair_req, tls).await.unwrap();
        pair_ws
            .send(Message::Text(
                serde_json::json!({
                    "code": pair_code,
                    "client_name": "Nick-MacBook",
                    "client_os": "macos",
                    "client_arch": "aarch64",
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
        let pair_reply_text = match pair_ws.next().await.unwrap().unwrap() {
            Message::Text(t) => t.to_string(),
            other => panic!("期望文本配对响应，实际收到: {other:?}"),
        };
        let pair_reply: serde_json::Value = serde_json::from_str(&pair_reply_text).unwrap();
        assert_eq!(pair_reply["ok"], serde_json::json!(true));
        let device_id = pair_reply["device_id"].as_str().unwrap().to_string();
        let device_token = pair_reply["device_token"].as_str().unwrap().to_string();
        assert_eq!(
            pair_reply["instance_id"].as_str().unwrap(),
            started_status.instance_id
        );

        // 验证 paired_devices.json 绝不包含明文 device_token 且 Unix 权限 0600
        let devices_file = paired_devices_path(&data_dir);
        let raw_devices = fs::read_to_string(&devices_file).unwrap();
        assert!(
            !raw_devices.contains(&device_token),
            "paired_devices.json 绝不可包含明文设备令牌"
        );
        assert!(raw_devices.contains(&sha256_hex(device_token.as_bytes())));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&devices_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "paired_devices.json 权限必须为 0600");
        }

        // 6. 伪造令牌访问 /zf/v1/ws 必须被 HTTP 401 拒绝
        let fake_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let fake_tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                fake_tcp,
            )
            .await
            .unwrap();
        let fake_req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
            .header("Host", format!("127.0.0.1:{listen_port}"))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("Authorization", "Bearer wrong-token")
            .header("X-ZF-Device-Id", &device_id)
            .body(())
            .unwrap();
        assert!(tokio_tungstenite::client_async(fake_req, fake_tls)
            .await
            .is_err());

        // 7. 使用合法设备令牌连接 /zf/v1/ws，验证 Ready / RPC / 二进制端口隧道
        let ws_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let ws_tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                ws_tcp,
            )
            .await
            .unwrap();
        let ws_req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
            .header("Host", format!("127.0.0.1:{listen_port}"))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("Authorization", format!("Bearer {device_token}"))
            .header("X-ZF-Device-Id", &device_id)
            .body(())
            .unwrap();
        let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_tls).await.unwrap();

        // 收到 Ready 握手帧
        let ready_txt = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => t.to_string(),
            other => panic!("期望 Ready 文本帧，实际收到: {other:?}"),
        };
        let ready_msg: crate::WireMessage = serde_json::from_str(&ready_txt).unwrap();
        assert!(matches!(
            ready_msg,
            crate::WireMessage::Ready {
                protocol: crate::PROTOCOL_VERSION,
                ..
            }
        ));

        // 文本 RPC 往返：host_info
        let rpc_req = serde_json::to_string(&crate::WireMessage::Request {
            id: 101,
            method: "host_info".into(),
            params: serde_json::json!({}),
        })
        .unwrap();
        ws.send(Message::Text(rpc_req.into())).await.unwrap();
        let mut got_host_info = false;
        for _ in 0..4 {
            let msg = ws.next().await.unwrap().unwrap();
            if let Message::Text(t) = msg {
                if let Ok(crate::WireMessage::Response {
                    id: 101,
                    ok: true,
                    result: Some(val),
                    ..
                }) = serde_json::from_str::<crate::WireMessage>(t.as_str())
                {
                    assert!(!val["os"].as_str().unwrap().is_empty());
                    got_host_info = true;
                    break;
                }
            }
        }
        assert!(got_host_info, "应收到 host_info RPC 成功响应");

        // 确认在线设备状态
        let devices_now: Vec<PairedDeviceDto> = serde_json::from_value(
            crate::dispatch_rpc(&backend, "remote_access_list_devices", serde_json::Value::Null)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(devices_now.len(), 1);
        assert!(devices_now[0].online);

        // 二进制隧道安全围栏：拒绝非回环地址目标
        ws.send(Message::Binary(
            TunnelFrame::Open {
                stream_id: 1,
                host: "192.168.1.99".into(),
                port: 80,
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let blocked_resp = loop {
            match ws.next().await.unwrap().unwrap() {
                Message::Binary(b) => break TunnelFrame::decode(b.as_ref()).unwrap(),
                Message::Text(_) => continue,
                other => panic!("意外消息: {other:?}"),
            }
        };
        assert!(matches!(
            blocked_resp,
            TunnelFrame::OpenErr { stream_id: 1, .. }
        ));

        // 启动本地回环 TCP Echo 服务，验证二进制隧道双向字节转发
        let echo_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let echo_port = echo_listener.local_addr().unwrap().port();
        let echo_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = echo_listener.accept().await {
                let mut buf = [0u8; 1024];
                if let Ok(n) = sock.read(&mut buf).await {
                    let _ = sock.write_all(&buf[..n]).await;
                }
            }
        });

        ws.send(Message::Binary(
            TunnelFrame::Open {
                stream_id: 2,
                host: "127.0.0.1".into(),
                port: echo_port,
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let open_ok = loop {
            match ws.next().await.unwrap().unwrap() {
                Message::Binary(b) => break TunnelFrame::decode(b.as_ref()).unwrap(),
                Message::Text(_) => continue,
                other => panic!("意外消息: {other:?}"),
            }
        };
        assert_eq!(open_ok, TunnelFrame::OpenOk { stream_id: 2 });

        let sample_payload = b"zeroflow-wss-binary-tunnel-ok".to_vec();
        ws.send(Message::Binary(
            TunnelFrame::Data {
                stream_id: 2,
                payload: sample_payload.clone(),
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let echoed = loop {
            match ws.next().await.unwrap().unwrap() {
                Message::Binary(b) => break TunnelFrame::decode(b.as_ref()).unwrap(),
                Message::Text(_) => continue,
                other => panic!("意外消息: {other:?}"),
            }
        };
        assert_eq!(
            echoed,
            TunnelFrame::Data {
                stream_id: 2,
                payload: sample_payload,
            }
        );
        ws.send(Message::Binary(
            TunnelFrame::Close { stream_id: 2 }.encode().into(),
        ))
        .await
        .unwrap();
        let _ = echo_task.await;

        // 8. 吊销设备并验证活跃 WSS 连接立即收到 4401 TOKEN_REVOKED 踢线
        let revoked: PairedDeviceDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_revoke_device",
                serde_json::json!({ "device_id": device_id }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert!(revoked.revoked_at.is_some());
        assert!(!revoked.online);

        let close_frame = tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(item) = ws.next().await {
                if let Ok(Message::Close(Some(frame))) = item {
                    return Some(frame);
                }
            }
            None
        })
        .await
        .expect("吊销后应在超时内收到 4401 关闭帧")
        .expect("应携带 CloseFrame");
        assert_eq!(
            close_frame.code,
            CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED)
        );
        assert_eq!(close_frame.reason.as_str(), WS_CLOSE_REASON_TOKEN_REVOKED);

        // 8b. 已吊销设备离线后再用旧令牌重连 /zf/v1/ws，也应立即收到 4401 TOKEN_REVOKED
        let rev_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let rev_tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                rev_tcp,
            )
            .await
            .unwrap();
        let rev_req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
            .header("Host", format!("127.0.0.1:{listen_port}"))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("Authorization", format!("Bearer {device_token}"))
            .header("X-ZF-Device-Id", &device_id)
            .body(())
            .unwrap();
        let (mut rev_ws, _) = tokio_tungstenite::client_async(rev_req, rev_tls)
            .await
            .unwrap();
        let rev_close = match rev_ws.next().await.unwrap().unwrap() {
            Message::Close(Some(frame)) => frame,
            other => panic!("已吊销设备重连应立即收到 Close(4401)，实际收到: {other:?}"),
        };
        assert_eq!(rev_close.code, CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED));
        assert_eq!(rev_close.reason.as_str(), WS_CLOSE_REASON_TOKEN_REVOKED);

        // 8c. advertised_url 设置 / 省略保留 / 显式 null 清空与非法入参拦截
        let with_url: RemoteAccessStatusDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_configure",
                serde_json::json!({ "advertised_url": "wss://dev.example.com" }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            with_url.advertised_url.as_deref(),
            Some("wss://dev.example.com")
        );
        let kept_url: RemoteAccessStatusDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_configure",
                serde_json::json!({ "host_name": "Loopback-Test-Box-2" }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            kept_url.advertised_url.as_deref(),
            Some("wss://dev.example.com")
        );
        let cleared_url: RemoteAccessStatusDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_configure",
                serde_json::json!({ "advertised_url": serde_json::Value::Null }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_eq!(cleared_url.advertised_url, None);
        assert!(crate::dispatch_rpc(
            &backend,
            "remote_access_configure",
            serde_json::json!({ "advertised_url": "http://insecure.example.com" }),
        )
        .await
        .is_err());
        assert!(crate::dispatch_rpc(
            &backend,
            "remote_access_status",
            serde_json::json!({ "unknown_field": 1 }),
        )
        .await
        .is_err());

        // 9. 重置本机身份：instance_id 与 SPKI 均重新生成且设备表清空
        let reset_status: RemoteAccessStatusDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_reset_identity",
                serde_json::Value::Null,
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert_ne!(reset_status.instance_id, started_status.instance_id);
        assert_ne!(reset_status.spki_sha256.as_deref(), Some(spki.as_str()));
        assert_eq!(reset_status.paired_device_count, 0);

        // 10. 关闭远程监听并清理
        let stopped_status: RemoteAccessStatusDto = serde_json::from_value(
            crate::dispatch_rpc(
                &backend,
                "remote_access_configure",
                serde_json::json!({ "enabled": false }),
            )
            .await
            .unwrap(),
        )
        .unwrap();
        assert!(!stopped_status.enabled);
        assert!(!stopped_status.listening);
        assert_eq!(stopped_status.active_port, None);

        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn create_pairing_rejected_when_listener_not_bound() {
        let dir = tempfile::tempdir().unwrap();
        let ctrl = RemoteListenerController::new(dir.path().to_path_buf());
        // 未绑定 WorkbenchBackend 时 configure(enabled=true) 仅落盘配置但不启动监听
        let st = ctrl
            .configure(RemoteAccessConfigureInput {
                enabled: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(st.enabled);
        assert!(!st.listening);
        let err = ctrl.create_pairing(Some(300)).await.unwrap_err();
        assert!(
            err.contains("未绑定运行"),
            "未实际绑定监听时必须拒绝签发配对码: {err}"
        );
    }

    #[test]
    fn tightening_access_scope_kicks_non_compliant_sessions_only() {
        let dir = tempfile::tempdir().unwrap();
        let ctrl = RemoteListenerController::new(dir.path().to_path_buf());

        let (_, lan_rx) = ctrl
            .shared
            .register_session("dev-lan", "192.168.1.50".parse().unwrap());
        let (_, lo_rx) = ctrl
            .shared
            .register_session("dev-lo", "127.0.0.1".parse().unwrap());

        let kicked = ctrl
            .shared
            .kick_disallowed_sessions(AccessScope::LoopbackOnly);
        assert_eq!(kicked, 1);
        assert_eq!(*lan_rx.borrow(), Some(KickReason::AccessScopeDenied));
        assert_eq!(*lo_rx.borrow(), None);
    }

    #[tokio::test]
    async fn device_persistence_rolls_back_on_write_failure_and_serializes_revocation() {
        let dir = tempfile::tempdir().unwrap();
        let ctrl = RemoteListenerController::new(dir.path().to_path_buf());

        // 1. 正常写入一条设备记录
        ctrl.shared
            .mutate_devices_persist(|list| {
                list.push(PairedDeviceRecord {
                    device_id: "dev-1".into(),
                    device_name: "Box".into(),
                    client_os: "macos".into(),
                    client_arch: "aarch64".into(),
                    token_sha256: sha256_hex(b"tok-1"),
                    paired_at: Utc::now().to_rfc3339(),
                    last_seen_at: None,
                    revoked_at: None,
                });
                Ok(Some(()))
            })
            .unwrap();
        assert_eq!(ctrl.list_devices().await.len(), 1);

        // 2. 模拟磁盘写入失败（用目录占住 paired_devices.json 目标路径），验证内存完全回滚不残留脏吊销
        let devices_file = paired_devices_path(dir.path());
        fs::remove_file(&devices_file).unwrap();
        fs::create_dir(&devices_file).unwrap();
        assert!(ctrl.revoke_device("dev-1").await.is_err());
        let after_failed_revoke = ctrl.list_devices().await;
        assert_eq!(after_failed_revoke[0].revoked_at, None);

        // 3. 恢复可写文件后吊销，再并发/后续调用 touch_device_last_seen 不得覆盖或复活已吊销设备
        fs::remove_dir(&devices_file).unwrap();
        let revoked = ctrl.revoke_device("dev-1").await.unwrap();
        assert!(revoked.revoked_at.is_some());
        ctrl.shared.touch_device_last_seen("dev-1");
        let reloaded = load_paired_devices(dir.path());
        assert_eq!(reloaded.len(), 1);
        assert!(
            reloaded[0].revoked_at.is_some(),
            "touch_device_last_seen 绝不可复活已吊销设备"
        );
    }

    #[tokio::test]
    async fn tunnel_close_stops_keepalive_reader_immediately_and_allows_stream_id_reuse() {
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
                ..Default::default()
            })
            .await
            .unwrap();
        let listen_port = status.active_port.unwrap();
        let spki = status.spki_sha256.unwrap();
        let pairing = backend
            .remote_listener
            .create_pairing(Some(300))
            .await
            .unwrap();
        let pair_code = extract_query_param(&pairing.uri, "code").unwrap();

        // 配对并建立 /zf/v1/ws
        let connector = build_test_tls_connector(&spki);
        let p_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let p_tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                p_tcp,
            )
            .await
            .unwrap();
        let (mut pair_ws, _) =
            tokio_tungstenite::client_async(format!("wss://127.0.0.1:{listen_port}/zf/v1/pair"), p_tls)
                .await
                .unwrap();
        pair_ws
            .send(Message::Text(
                serde_json::json!({ "code": pair_code, "client_name": "Reuse-Test" })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let pair_reply: serde_json::Value = match pair_ws.next().await.unwrap().unwrap() {
            Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
            other => panic!("unexpected pair reply: {other:?}"),
        };
        let device_id = pair_reply["device_id"].as_str().unwrap().to_string();
        let device_token = pair_reply["device_token"].as_str().unwrap().to_string();

        let ws_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let ws_tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                ws_tcp,
            )
            .await
            .unwrap();
        let ws_req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
            .header("Host", format!("127.0.0.1:{listen_port}"))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("Authorization", format!("Bearer {device_token}"))
            .header("X-ZF-Device-Id", &device_id)
            .body(())
            .unwrap();
        let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_tls).await.unwrap();
        // 消费 Ready 帧
        let _ = ws.next().await.unwrap().unwrap();

        // 启动永不主动断开的 keep-alive 回环 Echo 服务器，并通知首条连接何时收到 EOF
        let keepalive_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let ka_port = keepalive_listener.local_addr().unwrap().port();
        let (eof_tx, mut eof_rx) = mpsc::channel::<usize>(4);
        let ka_task = tokio::spawn(async move {
            for conn_idx in 1..=2usize {
                if let Ok((mut sock, _)) = keepalive_listener.accept().await {
                    let tx = eof_tx.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 512];
                        loop {
                            match sock.read(&mut buf).await {
                                Ok(0) | Err(_) => {
                                    let _ = tx.send(conn_idx).await;
                                    break;
                                }
                                Ok(n) => {
                                    if sock.write_all(&buf[..n]).await.is_err() {
                                        let _ = tx.send(conn_idx).await;
                                        break;
                                    }
                                }
                            }
                        }
                    });
                }
            }
        });

        // 1. 打开 stream_id = 9 并收发数据
        ws.send(Message::Binary(
            TunnelFrame::Open {
                stream_id: 9,
                host: "127.0.0.1".into(),
                port: ka_port,
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let first_ok = loop {
            if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
                break TunnelFrame::decode(b.as_ref()).unwrap();
            }
        };
        assert_eq!(first_ok, TunnelFrame::OpenOk { stream_id: 9 });

        // 重复打开同 stream_id 必须立即返回 OpenErr
        ws.send(Message::Binary(
            TunnelFrame::Open {
                stream_id: 9,
                host: "127.0.0.1".into(),
                port: ka_port,
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let dup_err = loop {
            if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
                break TunnelFrame::decode(b.as_ref()).unwrap();
            }
        };
        assert!(matches!(dup_err, TunnelFrame::OpenErr { stream_id: 9, .. }));

        ws.send(Message::Binary(
            TunnelFrame::Data {
                stream_id: 9,
                payload: b"first-gen".to_vec(),
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let first_echo = loop {
            if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
                break TunnelFrame::decode(b.as_ref()).unwrap();
            }
        };
        assert_eq!(
            first_echo,
            TunnelFrame::Data {
                stream_id: 9,
                payload: b"first-gen".to_vec(),
            }
        );

        // 2. 发送 Close(9)：keep-alive 回环服务器必须立刻感知 TCP 关闭（证明 tcp_read 已立即退出释放 socket）
        ws.send(Message::Binary(
            TunnelFrame::Close { stream_id: 9 }.encode().into(),
        ))
        .await
        .unwrap();
        let closed_idx = tokio::time::timeout(Duration::from_secs(2), eof_rx.recv())
            .await
            .expect("Close 帧应在 2 秒内立即终止 keep-alive 回环连接的 tcp_read 并关闭 socket")
            .expect("应收到连接关闭通知");
        assert_eq!(closed_idx, 1);

        // 3. 紧接着立即复用同一 stream_id = 9 建立新隧道并正常收发，不被旧流 generation 误删
        ws.send(Message::Binary(
            TunnelFrame::Open {
                stream_id: 9,
                host: "127.0.0.1".into(),
                port: ka_port,
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let second_ok = loop {
            if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
                break TunnelFrame::decode(b.as_ref()).unwrap();
            }
        };
        assert_eq!(second_ok, TunnelFrame::OpenOk { stream_id: 9 });

        ws.send(Message::Binary(
            TunnelFrame::Data {
                stream_id: 9,
                payload: b"reused-gen-2".to_vec(),
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();
        let second_echo = loop {
            if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
                break TunnelFrame::decode(b.as_ref()).unwrap();
            }
        };
        assert_eq!(
            second_echo,
            TunnelFrame::Data {
                stream_id: 9,
                payload: b"reused-gen-2".to_vec(),
            }
        );

        ws.send(Message::Binary(
            TunnelFrame::Close { stream_id: 9 }.encode().into(),
        ))
        .await
        .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(2), eof_rx.recv()).await;
        ka_task.abort();
        let _ = ws.close(None).await;
        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn send_bin_control_or_cancel_is_fifo_and_cancels_when_full() {
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Vec<u8>>(2);
        let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);

        let f1 = TunnelFrame::Close { stream_id: 7 }.encode();
        let f2 = TunnelFrame::OpenOk { stream_id: 7 }.encode();
        let f3 = TunnelFrame::OpenErr {
            stream_id: 8,
            message: "overflow".into(),
        }
        .encode();

        assert!(send_bin_control_or_cancel(
            &ctrl_tx,
            &conn_cancel_tx,
            f1.clone()
        ));
        assert!(send_bin_control_or_cancel(
            &ctrl_tx,
            &conn_cancel_tx,
            f2.clone()
        ));
        assert!(!*conn_cancel_rx.borrow());

        // 控制队列满时绝不派生后台任务，而是立即触发连接取消以干净断开僵死对端
        assert!(!send_bin_control_or_cancel(&ctrl_tx, &conn_cancel_tx, f3));
        assert!(*conn_cancel_rx.borrow());

        // 已入队控制帧严格按 FIFO 顺序出队（Close(gen1) 必先于 OpenOk(gen2)）
        assert_eq!(ctrl_rx.recv().await.unwrap(), f1);
        assert_eq!(ctrl_rx.recv().await.unwrap(), f2);
    }

    #[tokio::test]
    async fn create_pairing_serializes_with_configure_disable_and_reset_identity() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("zf_home");
        let empty_builtins = dir.path().join("builtins");
        fs::create_dir_all(&empty_builtins).unwrap();

        let backend = Arc::new(
            WorkbenchBackend::boot(data_dir.clone(), empty_builtins)
                .await
                .unwrap(),
        );
        backend.bind_remote_listener_backend();

        let started = backend
            .remote_listener
            .configure(RemoteAccessConfigureInput {
                enabled: Some(true),
                bind_addr: Some("127.0.0.1".into()),
                port: Some(0),
                access_scope: Some(AccessScope::LoopbackOnly),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(started.listening);

        // 并发发起 create_pairing 与 reset_identity，验证由 runtime 锁严格串行，磁盘与内存 instance_id 绝不回退或不一致
        let ctrl_a = Arc::clone(&backend.remote_listener);
        let ctrl_b = Arc::clone(&backend.remote_listener);
        let (pair_res, reset_res) = tokio::join!(
            ctrl_a.create_pairing(Some(300)),
            ctrl_b.reset_identity(),
        );
        let reset_status = reset_res.unwrap();
        let disk_cfg = load_remote_access_config(&data_dir);
        assert_eq!(disk_cfg.instance_id, reset_status.instance_id);
        assert_ne!(disk_cfg.instance_id, started.instance_id);
        // 若 create_pairing 排在 reset 之后执行，其 SPKI 必须与新身份一致；若排在 reset 之前，其旧码已被 reset 清空
        if let Ok(session) = pair_res {
            if session.spki_sha256 != reset_status.spki_sha256.clone().unwrap() {
                assert!(
                    backend
                        .remote_listener
                        .status()
                        .await
                        .active_pairing_expires_at
                        .is_none(),
                    "reset_identity 之后不得残留旧身份签发的活跃配对码"
                );
            }
        }

        // 并发发起 create_pairing 与禁用监听，磁盘最终必须严格保持 enabled == false
        let ctrl_c = Arc::clone(&backend.remote_listener);
        let ctrl_d = Arc::clone(&backend.remote_listener);
        let (_p2, disable_res) = tokio::join!(
            ctrl_c.create_pairing(Some(300)),
            ctrl_d.configure(RemoteAccessConfigureInput {
                enabled: Some(false),
                ..Default::default()
            }),
        );
        assert!(!disable_res.unwrap().enabled);
        let final_disk_cfg = load_remote_access_config(&data_dir);
        assert!(
            !final_disk_cfg.enabled,
            "create_pairing 与 disable 并发时绝不可将 remote_access.json 覆写回 enabled=true"
        );

        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn tunnel_short_lived_eof_delivers_all_data_before_close() {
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
                ..Default::default()
            })
            .await
            .unwrap();
        let listen_port = status.active_port.unwrap();
        let spki = status.spki_sha256.unwrap();
        let pairing = backend
            .remote_listener
            .create_pairing(Some(300))
            .await
            .unwrap();
        let pair_code = extract_query_param(&pairing.uri, "code").unwrap();

        let connector = build_test_tls_connector(&spki);
        let p_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let p_tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                p_tcp,
            )
            .await
            .unwrap();
        let (mut pair_ws, _) =
            tokio_tungstenite::client_async(format!("wss://127.0.0.1:{listen_port}/zf/v1/pair"), p_tls)
                .await
                .unwrap();
        pair_ws
            .send(Message::Text(
                serde_json::json!({ "code": pair_code, "client_name": "Short-EOF" })
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
        let pair_reply: serde_json::Value = match pair_ws.next().await.unwrap().unwrap() {
            Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
            other => panic!("unexpected pair reply: {other:?}"),
        };
        let device_id = pair_reply["device_id"].as_str().unwrap().to_string();
        let device_token = pair_reply["device_token"].as_str().unwrap().to_string();

        let ws_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
        let ws_tls = connector
            .connect(
                rustls_pki_types::ServerName::try_from("localhost").unwrap(),
                ws_tcp,
            )
            .await
            .unwrap();
        let ws_req = tokio_tungstenite::tungstenite::http::Request::builder()
            .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
            .header("Host", format!("127.0.0.1:{listen_port}"))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
            .header("Authorization", format!("Bearer {device_token}"))
            .header("X-ZF-Device-Id", &device_id)
            .body(())
            .unwrap();
        let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_tls).await.unwrap();
        let _ = ws.next().await.unwrap().unwrap();

        // 模拟短连接回环服务：连接建立后连续写入 96 KiB 字节并立刻 shutdown/关闭，验证尾块数据绝不被控制通道 Close 反超
        let expected_body: Vec<u8> = (0..(96 * 1024usize)).map(|i| (i % 251) as u8).collect();
        let body_for_srv = expected_body.clone();
        let srv = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let srv_port = srv.local_addr().unwrap().port();
        let srv_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = srv.accept().await {
                let _ = sock.write_all(&body_for_srv).await;
                let _ = sock.shutdown().await;
            }
        });

        ws.send(Message::Binary(
            TunnelFrame::Open {
                stream_id: 21,
                host: "127.0.0.1".into(),
                port: srv_port,
            }
            .encode()
            .into(),
        ))
        .await
        .unwrap();

        let mut saw_open_ok = false;
        let mut received = Vec::new();
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("等待隧道帧不应超时")
                .unwrap()
                .unwrap();
            let Message::Binary(b) = msg else {
                continue;
            };
            match TunnelFrame::decode(b.as_ref()).unwrap() {
                TunnelFrame::OpenOk { stream_id: 21 } => {
                    assert!(received.is_empty(), "OpenOk 必须先于所有 Data 帧");
                    saw_open_ok = true;
                }
                TunnelFrame::Data {
                    stream_id: 21,
                    payload,
                } => {
                    assert!(saw_open_ok, "收到 Data 前必须已收到 OpenOk");
                    received.extend_from_slice(&payload);
                }
                TunnelFrame::Close { stream_id: 21 } => {
                    break;
                }
                other => panic!("收到非预期隧道帧: {other:?}"),
            }
        }
        assert!(saw_open_ok);
        assert_eq!(
            received, expected_body,
            "短连接回环 EOF 场景下 Close 绝不可反超任何尾块 Data 字节"
        );

        let _ = srv_task.await;
        let _ = ws.close(None).await;
        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn start_ephemeral_does_not_persist_or_leak_old_advertised_url() {
        let dir = tempfile::tempdir().unwrap();

        // 场景 A：预先存在关闭态配置且带旧 advertised_url
        let data_dir_a = dir.path().join("home_with_existing_cfg");
        std::fs::create_dir_all(&data_dir_a).unwrap();
        let persisted = RemoteAccessConfig {
            enabled: false,
            bind_addr: "127.0.0.1".into(),
            port: 17860,
            access_scope: AccessScope::PrivateAndTailscale,
            advertised_url: Some("wss://stale.example.com".into()),
            host_name: "persisted-host".into(),
            instance_id: "inst-persisted-01".into(),
        };
        save_remote_access_config(&data_dir_a, &persisted).unwrap();
        let cfg_path_a = remote_access_config_path(&data_dir_a);
        let raw_before = std::fs::read_to_string(&cfg_path_a).unwrap();

        let builtins_a = crate::assets::resolve_or_materialize_builtins_root(&data_dir_a).unwrap();
        let backend_a = Arc::new(WorkbenchBackend::boot(data_dir_a.clone(), builtins_a).await.unwrap());
        backend_a.bind_remote_listener_backend();

        // 不传 advertised_url 启动临时监听（并切换为 AllowPublic），验证不继承旧 advertised_url
        let st_eph = backend_a
            .remote_listener
            .start_ephemeral("127.0.0.1".into(), 0, AccessScope::AllowPublic, None)
            .await
            .unwrap();
        assert!(st_eph.enabled);
        assert!(st_eph.listening);
        assert_eq!(st_eph.access_scope, AccessScope::AllowPublic);
        assert_eq!(st_eph.advertised_url, None);
        assert_eq!(st_eph.instance_id, "inst-persisted-01");
        assert!(st_eph.active_port.is_some_and(|p| p > 0));

        let pairing = backend_a.remote_listener.create_pairing(None).await.unwrap();
        assert!(
            !pairing.uri.contains("stale.example.com") && !pairing.uri.contains("&url="),
            "临时监听生成的配对链接绝不能混入旧持久化 advertised_url，实际：{}",
            pairing.uri
        );

        // 运行中磁盘配置保持原样未被篡改
        assert_eq!(std::fs::read_to_string(&cfg_path_a).unwrap(), raw_before);

        // 停机后临时覆盖自动清除，状态恢复为持久化配置
        backend_a.remote_listener.stop().await;
        let st_after = backend_a.remote_listener.status().await;
        assert!(!st_after.enabled);
        assert!(!st_after.listening);
        assert_eq!(st_after.access_scope, AccessScope::PrivateAndTailscale);
        assert_eq!(st_after.advertised_url.as_deref(), Some("wss://stale.example.com"));
        assert_eq!(std::fs::read_to_string(&cfg_path_a).unwrap(), raw_before);

        backend_a.shutdown_shared().await;

        // 场景 B：磁盘无 remote_access.json 时启动临时监听并创建配对链接，结束后仍不得创建该文件
        let data_dir_b = dir.path().join("home_clean");
        let cfg_path_b = remote_access_config_path(&data_dir_b);
        assert!(!cfg_path_b.exists());
        let builtins_b = crate::assets::resolve_or_materialize_builtins_root(&data_dir_b).unwrap();
        let backend_b = Arc::new(WorkbenchBackend::boot(data_dir_b.clone(), builtins_b).await.unwrap());
        backend_b.bind_remote_listener_backend();

        let st_b = backend_b
            .remote_listener
            .start_ephemeral(
                "127.0.0.1".into(),
                0,
                AccessScope::PrivateAndTailscale,
                Some("wss://temp.example.com".into()),
            )
            .await
            .unwrap();
        assert_eq!(st_b.advertised_url.as_deref(), Some("wss://temp.example.com"));
        let pairing_b = backend_b.remote_listener.create_pairing(None).await.unwrap();
        assert!(pairing_b.uri.contains("url=wss%3A%2F%2Ftemp.example.com"));
        assert!(!cfg_path_b.exists(), "临时监听及创建配对链接不得新建 remote_access.json");

        backend_b.remote_listener.stop().await;
        assert!(!cfg_path_b.exists(), "停止临时监听后仍不得存在 remote_access.json");
        backend_b.shutdown_shared().await;
    }
}

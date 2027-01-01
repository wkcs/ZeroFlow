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

#[path = "remote_listener_ws.rs"]
mod remote_listener_ws;
use remote_listener_ws::*;

#[cfg(test)]
#[path = "remote_listener_test.rs"]
mod tests;

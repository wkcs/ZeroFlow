//! ZeroFlow TLS 1.3 WSS 配对客户端（SPKI Pinning / WebPKI 双校验模式）与二进制多路复用隧道桥。
//!
//! 安全与并发约束：
//! - 强制 TLS 1.3（与服务端 `zf-workbench::remote_listener` 严格对齐），全仓使用 `ring` 后端；
//! - 直连 `addrs`（`ip:port` / `[ipv6]:port` / `host:port`）强制启用 `SpkiPinnedVerifier`：
//!   使用 `extract_spki_sha256_from_cert_der` 与 `ring::constant_time::verify_slices_are_equal`
//!   恒定时间校验服务端证书 SPKI 指纹，不匹配即返回含 `SPKI_MISMATCH` 哨兵的错误，
//!   并将 TLS 1.2/1.3 握手签名校验严格委托给 `rustls::crypto::verify_tls12_signature` /
//!   `verify_tls13_signature`；
//! - 反代 `url`（`wss://<domain>`）采用系统原生根证书 + `webpki-roots` 标准 WebPKI 校验，
//!   并在配对与常规会话握手中强校验服务端 `instance_id == expected_instance_id`；
//! - 会话发送协程采用三级有界队列 + `biased` 优先级（文本 RPC/事件/Pong > 隧道控制帧 > 隧道数据帧），
//!   并施加有界写入超时，防止大流量端口转发饿死 RPC/心跳或对端半开僵死；
//! - 收到 WS 关闭码 `4401`（`TOKEN_REVOKED`）立即标记结构化吊销原因、切断全部隧道并向上层透出，
//!   避免 `HostManager` 陷入无效自动重连。

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Result};
use futures_util::{SinkExt, StreamExt};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::CryptoProvider;
use rustls::DigitallySignedStruct;
use rustls_pki_types::{CertificateDer, ServerName, UnixTime};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch, Mutex as AsyncMutex};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::{Request, StatusCode};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error as TungsteniteError, Message};
use zf_workbench::remote_listener::{
    ensure_rustls_crypto_provider, extract_spki_sha256_from_cert_der, is_allowed_tunnel_target,
    TunnelFrame, TUNNEL_MAX_CHUNK_BYTES, WS_CLOSE_CODE_TOKEN_REVOKED,
    WS_CLOSE_REASON_TOKEN_REVOKED,
};
use zf_workbench::{HostInfoDto, WireMessage};

use crate::model::{HostKind, HostRecord, PairingUri};

/// 错误码哨兵：服务端证书 SPKI 指纹与本地固定值不匹配。
pub const ERR_SPKI_MISMATCH: &str = "SPKI_MISMATCH";
/// 错误码哨兵：设备已被被控端吊销（WS 4401）。
pub const ERR_TOKEN_REVOKED: &str = "TOKEN_REVOKED";
/// 错误码哨兵：设备令牌或认证头被远端拒绝（HTTP 401）。
pub const ERR_AUTH_FAILED: &str = "AUTH_FAILED";
/// 错误码哨兵：反代或配对响应的 `instance_id` 与预期实例不符。
pub const ERR_INSTANCE_MISMATCH: &str = "INSTANCE_MISMATCH";
/// 错误码哨兵：隧道转发目标被安全围栏拒绝（非回环地址）。
pub const ERR_PORT_FORWARD_DENIED: &str = "PORT_FORWARD_DENIED";

/// 配对单候选地址总超时（秒）。
pub const PAIR_CANDIDATE_TIMEOUT_SECS: u64 = 6;
/// 常规会话单候选地址握手总超时（秒）。
pub const SESSION_CANDIDATE_TIMEOUT_SECS: u64 = 8;
/// 单条二进制隧道流打开（`Open -> OpenOk`）握手超时（秒）。
const TUNNEL_OPEN_TIMEOUT_SECS: u64 = 10;
/// WS 帧写入超时（秒），避免对端半开僵死导致写协程挂起。
const WS_WRITE_TIMEOUT_SECS: u64 = 10;
/// 客户端单条隧道下行有界缓冲帧数（16 × 32 KiB = 512 KiB）；满载时立即无阻塞驱逐慢流。
const CLIENT_TUNNEL_INBOUND_QUEUE_FRAMES: usize = 16;
/// 入站非 Event 关键文本帧（如 RPC Response）队列满时的最大等待时长（秒）；超限即主动断开会话，绝不静默丢帧。
const INBOUND_RPC_DELIVERY_TIMEOUT_SECS: u64 = 2;
/// 单条 WSS 会话允许客户端同时打开的最大并发隧道流数量。
const MAX_CLIENT_TUNNEL_STREAMS: usize = 128;
/// 反代 `url` 模式握手阶段校验 `instance_id` 所用的保留 RPC 请求编号。
const INSTANCE_VERIFY_RPC_ID: u64 = u64::MAX;

/// 进程内缓存的系统原生根证书 + Mozilla WebPKI 根证书库，避免每次建连重复扫描 OS 证书存储。
static CACHED_WEBPKI_ROOT_STORE: OnceLock<Arc<rustls::RootCertStore>> = OnceLock::new();

/// 构造基于 `ring` 的 `rustls` 加密提供程序（全仓统一纯 Rust/ring 后端以规避 aws-lc-rs C 工具链依赖）。
#[allow(deprecated)]
fn ring_crypto_provider() -> CryptoProvider {
    rustls::crypto::ring::default_provider()
}

/// 恒定时间比对两个字节切片（与 `zf-workbench::remote_listener` 保持一致）。
#[allow(deprecated)]
fn constant_time_slices_eq(a: &[u8], b: &[u8]) -> bool {
    ring::constant_time::verify_slices_are_equal(a, b).is_ok()
}

/// 恒定时间比对两个字符串（先统一做 SHA-256 映射到等长 32 字节再比对）。
fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let ha = ring::digest::digest(&ring::digest::SHA256, a.as_bytes());
    let hb = ring::digest::digest(&ring::digest::SHA256, b.as_bytes());
    constant_time_slices_eq(ha.as_ref(), hb.as_ref())
}

/// 基于 X.509 `SubjectPublicKeyInfo` SHA-256 指纹固定的自定义 TLS 服务端证书校验器。
///
/// 仅在直连 `addrs`（自签证书）模式下使用：
/// - `verify_server_cert` 使用与服务端一致的 DER SPKI 提取逻辑及恒定时间比对；
/// - `verify_tls12_signature` / `verify_tls13_signature` 严格委托给 `ring` 签名算法验证握手真实性。
#[derive(Debug)]
pub struct SpkiPinnedVerifier {
    expected_spki_hex: String,
    expected_spki_bytes: [u8; 32],
    provider: Arc<CryptoProvider>,
}

impl SpkiPinnedVerifier {
    /// 构造固定指定 64 位十六进制 SPKI SHA-256 指纹的证书校验器。
    pub fn new(expected_spki_sha256: impl Into<String>) -> Result<Self> {
        let normalized = expected_spki_sha256.into().trim().to_ascii_lowercase();
        if normalized.len() != 64 || !normalized.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("预期证书 SPKI 指纹格式非法，必须是 64 位十六进制 SHA-256");
        }
        let decoded = hex::decode(&normalized)
            .map_err(|e| anyhow!("解码预期证书 SPKI 指纹失败: {e}"))?;
        let expected_spki_bytes: [u8; 32] = decoded
            .try_into()
            .map_err(|_| anyhow!("预期证书 SPKI 指纹长度不是 32 字节"))?;

        Ok(Self {
            expected_spki_hex: normalized,
            expected_spki_bytes,
            provider: Arc::new(ring_crypto_provider()),
        })
    }

    /// 返回归一化后的小写 64 位预期 SPKI SHA-256 指纹。
    pub fn expected_spki_sha256(&self) -> &str {
        &self.expected_spki_hex
    }
}

impl ServerCertVerifier for SpkiPinnedVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> std::result::Result<ServerCertVerified, rustls::Error> {
        let actual_hex = extract_spki_sha256_from_cert_der(end_entity.as_ref())
            .map_err(|e| rustls::Error::General(format!("提取远端证书 SPKI 指纹失败: {e}")))?;
        let actual_bytes = hex::decode(&actual_hex).map_err(|e| {
            rustls::Error::General(format!("解码远端证书 SPKI 指纹失败: {e}"))
        })?;

        if constant_time_slices_eq(&actual_bytes, &self.expected_spki_bytes) {
            Ok(ServerCertVerified::assertion())
        } else {
            let expected_short = &self.expected_spki_hex[..12];
            let actual_short = &actual_hex[..actual_hex.len().min(12)];
            Err(rustls::Error::General(format!(
                "{ERR_SPKI_MISMATCH}: 远端服务端证书 SPKI 指纹不匹配（预期 {expected_short}…，实际 {actual_short}…），可能存在中间人攻击或远端已重置身份"
            )))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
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
        dss: &DigitallySignedStruct,
    ) -> std::result::Result<HandshakeSignatureValid, rustls::Error> {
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

/// 构造直连模式使用的 TLS 1.3 + SPKI Pinning 连接器。
pub fn build_spki_tls_connector(expected_spki_sha256: &str) -> Result<TlsConnector> {
    ensure_rustls_crypto_provider();
    let provider = Arc::new(ring_crypto_provider());
    let verifier = Arc::new(SpkiPinnedVerifier::new(expected_spki_sha256)?);
    let client_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| anyhow!("配置客户端 TLS 1.3 协议版本失败: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(client_config)))
}

/// 构造反代 `url=wss://<domain>` 模式使用的标准系统根证书 + WebPKI TLS 1.3 连接器（根证书库进程内缓存复用）。
pub fn build_webpki_tls_connector() -> Result<TlsConnector> {
    let root_store = CACHED_WEBPKI_ROOT_STORE.get_or_init(|| {
        let mut store = rustls::RootCertStore::empty();
        // 优先加载操作系统信任根（兼容企业自建 CA），并补充标准 Mozilla WebPKI 根证书兜底
        let native = rustls_native_certs::load_native_certs();
        let _ = store.add_parsable_certificates(native.certs);
        store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        Arc::new(store)
    });

    build_root_store_tls_connector(Arc::clone(root_store))
}

fn build_root_store_tls_connector(root_store: Arc<rustls::RootCertStore>) -> Result<TlsConnector> {
    ensure_rustls_crypto_provider();
    let provider = Arc::new(ring_crypto_provider());
    let client_config = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| anyhow!("配置反代模式 TLS 1.3 协议版本失败: {e}"))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(client_config)))
}

fn build_ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(16 * 1024 * 1024);
    cfg.max_frame_size = Some(8 * 1024 * 1024);
    cfg
}

/// 配对握手成功后的结果（`Debug` 输出自动脱敏 `device_token`）。
#[derive(Clone, Serialize, Deserialize)]
pub struct PairHandshakeResult {
    pub device_id: String,
    pub device_token: String,
    pub instance_id: String,
    pub host_name: String,
    pub host_info: HostInfoDto,
}

impl fmt::Debug for PairHandshakeResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairHandshakeResult")
            .field("device_id", &self.device_id)
            .field("device_token", &"***")
            .field("instance_id", &self.instance_id)
            .field("host_name", &self.host_name)
            .field("host_info", &self.host_info)
            .finish()
    }
}

/// WSS 会话断开原因（显式区分吊销踢线、服务端正常关闭、客户端关闭与网络传输异常）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WssDisconnectReason {
    /// 设备已被远端被控主机吊销（WS 关闭码 `4401` / `TOKEN_REVOKED`），禁止自动重连。
    TokenRevoked(String),
    /// 服务端主动关闭连接（含关闭码与原因说明）。
    ServerClosed { code: Option<u16>, reason: String },
    /// 客户端主动关闭会话。
    ClientClosed,
    /// 网络传输异常、协议错误或写入超时。
    TransportError(String),
}

impl WssDisconnectReason {
    /// 是否属于设备令牌被吊销（`4401 TOKEN_REVOKED`）。
    pub fn is_token_revoked(&self) -> bool {
        matches!(self, WssDisconnectReason::TokenRevoked(_))
    }

    /// 若存在结构化错误码则返回对应哨兵字符串（例如 `"TOKEN_REVOKED"`）。
    pub fn error_code(&self) -> Option<&'static str> {
        match self {
            WssDisconnectReason::TokenRevoked(_) => Some(ERR_TOKEN_REVOKED),
            _ => None,
        }
    }
}

impl fmt::Display for WssDisconnectReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WssDisconnectReason::TokenRevoked(msg) => write!(f, "{msg}"),
            WssDisconnectReason::ServerClosed { code, reason } => match code {
                Some(c) if !reason.is_empty() => write!(f, "远端关闭了 WSS 连接（code={c}，{reason}）"),
                Some(c) => write!(f, "远端关闭了 WSS 连接（code={c}）"),
                None if !reason.is_empty() => write!(f, "远端关闭了 WSS 连接（{reason}）"),
                None => write!(f, "远端关闭了 WSS 连接"),
            },
            WssDisconnectReason::ClientClosed => write!(f, "本地主动关闭了 WSS 连接"),
            WssDisconnectReason::TransportError(msg) => write!(f, "{msg}"),
        }
    }
}

/// TLS 证书校验模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TlsVerifyMode {
    /// 直连 `addrs`（自签证书）：强制 SPKI Pinning。
    SpkiPinned,
    /// 反代 `url=wss://<domain>`：标准 WebPKI + 握手后强校验 `instance_id`。
    WebPki,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedEndpoint {
    raw: String,
    mode: TlsVerifyMode,
    tcp_host: String,
    tcp_port: u16,
    host_header: String,
    ws_uri: String,
    server_name: String,
}

/// 构建配对阶段候选地址列表：按 `url -> addrs` 排序并保序去重。
pub fn build_pair_candidates(uri: &PairingUri) -> Vec<String> {
    dedupe_candidates(uri.candidate_endpoints())
}

/// 构建常规会话连接候选地址列表：按 `last_reachable_addr -> pair_url -> pair_addrs` 排序并保序去重。
pub fn build_session_candidates(host: &HostRecord) -> Vec<String> {
    let mut raw = Vec::with_capacity(host.pair_addrs.len() + 2);
    if let Some(last) = host.last_reachable_addr.as_deref() {
        raw.push(last.to_string());
    }
    if let Some(url) = host.pair_url.as_deref() {
        raw.push(url.to_string());
    }
    raw.extend(host.pair_addrs.iter().cloned());
    dedupe_candidates(raw)
}

fn dedupe_candidates(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn parse_strict_port(raw: &str, endpoint: &str) -> Result<u16> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) || raw.starts_with('0') {
        bail!("候选地址端口格式不合法: `{endpoint}`");
    }
    let port = raw
        .parse::<u16>()
        .map_err(|_| anyhow!("候选地址端口超出范围: `{endpoint}`"))?;
    if port == 0 {
        bail!("候选地址端口不能为 0: `{endpoint}`");
    }
    Ok(port)
}

/// 解析候选端点并自动判定校验模式（`wss://` 反代走 WebPKI，直连 `host:port` 走 SPKI Pinning）。
fn parse_candidate_endpoint(raw: &str, path_suffix: &str) -> Result<ParsedEndpoint> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("候选连接地址不能为空");
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("候选连接地址不能包含空白或控制字符: `{trimmed}`");
    }
    if trimmed.contains('#') {
        bail!("候选连接地址不能包含片段标识符 `#`: `{trimmed}`");
    }

    if let Some(after_scheme) = trimmed.strip_prefix("wss://") {
        // 反代模式：wss://<authority>[/base_path][?query]
        let (authority, rest) = match after_scheme.find(['/', '?']) {
            Some(idx) => (&after_scheme[..idx], &after_scheme[idx..]),
            None => (after_scheme, ""),
        };
        if authority.is_empty() || authority.contains('@') {
            bail!("反代 WSS 地址缺少合法主机段或包含非法用户信息: `{trimmed}`");
        }

        let (tcp_host, tcp_port) = parse_authority_host_port(authority, Some(443), trimmed)?;
        let (path_part, query_part) = match rest.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (rest, None),
        };
        let base_path = path_part.trim_end_matches('/');
        let full_path = if base_path.ends_with(path_suffix) {
            base_path.to_string()
        } else {
            format!("{base_path}{path_suffix}")
        };
        let ws_uri = match query_part {
            Some(q) if !q.is_empty() => format!("wss://{authority}{full_path}?{q}"),
            _ => format!("wss://{authority}{full_path}"),
        };

        return Ok(ParsedEndpoint {
            raw: trimmed.to_string(),
            mode: TlsVerifyMode::WebPki,
            server_name: tcp_host.clone(),
            tcp_host,
            tcp_port,
            host_header: authority.to_string(),
            ws_uri,
        });
    }

    if trimmed.contains("://") {
        bail!("拒绝使用非安全协议地址（仅允许直连 host:port 或 wss:// 反代地址）: `{trimmed}`");
    }
    if trimmed.contains('@') {
        bail!("直连候选地址不能包含非法用户信息 `@`: `{trimmed}`");
    }
    if trimmed.contains('/') || trimmed.contains('?') {
        bail!("直连候选地址不能包含路径或查询参数: `{trimmed}`");
    }

    let (tcp_host, tcp_port) = parse_authority_host_port(trimmed, None, trimmed)?;
    let ws_uri = format!("wss://{trimmed}{path_suffix}");
    Ok(ParsedEndpoint {
        raw: trimmed.to_string(),
        mode: TlsVerifyMode::SpkiPinned,
        server_name: tcp_host.clone(),
        tcp_host,
        tcp_port,
        host_header: trimmed.to_string(),
        ws_uri,
    })
}

fn parse_authority_host_port(
    authority: &str,
    default_port: Option<u16>,
    original: &str,
) -> Result<(String, u16)> {
    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ip_part, rest)) = after_open.split_once(']') else {
            bail!("IPv6 地址缺少闭合方括号: `{original}`");
        };
        let parsed_v6 = ip_part
            .parse::<Ipv6Addr>()
            .map_err(|_| anyhow!("IPv6 地址字面量不合法: `{original}`"))?;
        let port = if rest.is_empty() {
            default_port.ok_or_else(|| anyhow!("IPv6 直连地址缺少端口: `{original}`"))?
        } else if let Some(port_str) = rest.strip_prefix(':') {
            parse_strict_port(port_str, original)?
        } else {
            bail!("IPv6 地址端口分隔格式不合法: `{original}`");
        };
        return Ok((parsed_v6.to_string(), port));
    }

    if let Some((host_part, port_str)) = authority.rsplit_once(':') {
        if host_part.is_empty() || host_part.contains(':') {
            bail!("地址主机名不合法（IPv6 请使用 [addr]:port）: `{original}`");
        }
        let port = parse_strict_port(port_str, original)?;
        return Ok((host_part.to_string(), port));
    }

    let port = default_port.ok_or_else(|| anyhow!("直连候选地址缺少端口: `{original}`"))?;
    if authority.is_empty() {
        bail!("候选地址主机名不能为空: `{original}`");
    }
    Ok((authority.to_string(), port))
}

fn build_server_name(host: &str) -> Result<ServerName<'static>> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(ServerName::IpAddress(ip.into()));
    }
    ServerName::try_from(host.to_string())
        .map_err(|_| anyhow!("无法将主机名 `{host}` 转换为合法 TLS SNI ServerName"))
}

fn normalize_client_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "macos",
        "windows" => "windows",
        "linux" => "linux",
        other => other,
    }
}

fn detect_default_client_name() -> String {
    if let Ok(name) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "ZeroFlow Client".to_string()
}

/// 区分“必须立即中断多候选重试的致命安全/认证/业务拒绝错误”与“可继续尝试下一个候选的网络可达性错误”。
enum CandidateAttemptError {
    Fatal(anyhow::Error),
    Retryable(String),
}

fn is_spki_mismatch_error(err_text: &str) -> bool {
    err_text.contains(ERR_SPKI_MISMATCH)
}

fn extract_http_body_text(resp: &tokio_tungstenite::tungstenite::http::Response<Option<Vec<u8>>>) -> String {
    resp.body()
        .as_deref()
        .map(|b| String::from_utf8_lossy(b).trim().to_string())
        .unwrap_or_default()
}

#[derive(Debug, Deserialize)]
struct PairServerReply {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    device_token: Option<String>,
    #[serde(default)]
    instance_id: Option<String>,
    #[serde(default)]
    host_name: Option<String>,
    #[serde(default)]
    host_info: Option<HostInfoDto>,
}

/// 按 `url -> addrs` 顺序向被控端 `/zf/v1/pair` 发起 TLS 1.3 配对握手，换取长期设备令牌。
///
/// 返回 `(PairHandshakeResult, 成功连通的候选地址)`：
/// - 单个候选超时 6 秒；
/// - 遇到 `SPKI_MISMATCH`、`INSTANCE_MISMATCH`、`PAIRING_EXPIRED`、`PAIRING_LOCKED`、`INVALID_PAIRING_CODE`
///   等明确安全或业务拒绝错误时立即中止并返回，不继续遍历其他地址。
pub async fn pair_with_remote(
    uri: &PairingUri,
    client_name: &str,
) -> Result<(PairHandshakeResult, String)> {
    let webpki_connector = build_webpki_tls_connector()?;
    pair_with_remote_with_webpki_connector(uri, client_name, webpki_connector).await
}

async fn pair_with_remote_with_webpki_connector(
    uri: &PairingUri,
    client_name: &str,
    webpki_connector: TlsConnector,
) -> Result<(PairHandshakeResult, String)> {
    if uri.instance_id.trim().is_empty() {
        bail!("{ERR_INSTANCE_MISMATCH}: 配对链接缺少预期实例 ID（instance_id），拒绝连接");
    }
    if uri.code.trim().is_empty() {
        bail!("配对链接缺少一次性配对码（code）");
    }
    let candidates = build_pair_candidates(uri);
    if candidates.is_empty() {
        bail!("配对链接未包含任何可用的候选连接地址");
    }

    let resolved_name = {
        let trimmed = client_name.trim();
        if trimmed.is_empty() {
            detect_default_client_name()
        } else {
            trimmed.to_string()
        }
    };

    let mut errors: Vec<String> = Vec::new();
    for candidate in candidates {
        let parsed = match parse_candidate_endpoint(&candidate, "/zf/v1/pair") {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{candidate}: {e}"));
                continue;
            }
        };

        let connector = match parsed.mode {
            TlsVerifyMode::WebPki => webpki_connector.clone(),
            TlsVerifyMode::SpkiPinned => match build_spki_tls_connector(&uri.spki_sha256) {
                Ok(c) => c,
                Err(e) => return Err(e),
            },
        };

        match pair_single_candidate(&parsed, connector, uri, &resolved_name).await {
            Ok(result) => return Ok((result, candidate)),
            Err(CandidateAttemptError::Fatal(err)) => return Err(err),
            Err(CandidateAttemptError::Retryable(msg)) => {
                errors.push(format!("{candidate}: {msg}"));
            }
        }
    }

    bail!("无法连接到被控端完成配对（已尝试全部候选地址）：{}", errors.join("；"))
}

async fn pair_single_candidate(
    endpoint: &ParsedEndpoint,
    connector: TlsConnector,
    uri: &PairingUri,
    client_name: &str,
) -> std::result::Result<PairHandshakeResult, CandidateAttemptError> {
    let attempt = async move {
        let tcp = TcpStream::connect((endpoint.tcp_host.as_str(), endpoint.tcp_port))
            .await
            .map_err(|e| CandidateAttemptError::Retryable(format!("TCP 连接失败: {e}")))?;
        let _ = tcp.set_nodelay(true);

        let server_name = build_server_name(&endpoint.server_name)
            .map_err(|e| CandidateAttemptError::Retryable(e.to_string()))?;

        let tls = connector.connect(server_name, tcp).await.map_err(|e| {
            let text = e.to_string();
            if is_spki_mismatch_error(&text) {
                CandidateAttemptError::Fatal(anyhow!("{text}"))
            } else {
                CandidateAttemptError::Retryable(format!("TLS 握手失败: {text}"))
            }
        })?;

        let req = Request::builder()
            .uri(&endpoint.ws_uri)
            .header("Host", &endpoint.host_header)
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", generate_key())
            .body(())
            .map_err(|e| CandidateAttemptError::Fatal(anyhow!("构造配对请求失败: {e}")))?;

        let (mut ws, _) = tokio_tungstenite::client_async_with_config(
            req,
            tls,
            Some(build_ws_config()),
        )
        .await
        .map_err(|e| CandidateAttemptError::Retryable(format!("WebSocket 升级失败: {e}")))?;

        let payload = serde_json::json!({
            "code": uri.code,
            "client_name": client_name,
            "client_os": normalize_client_os(),
            "client_arch": std::env::consts::ARCH,
        });

        ws.send(Message::Text(payload.to_string().into()))
            .await
            .map_err(|e| CandidateAttemptError::Retryable(format!("发送配对请求失败: {e}")))?;

        let reply_text = loop {
            match ws.next().await {
                Some(Ok(Message::Text(txt))) => break txt.to_string(),
                Some(Ok(Message::Ping(d))) => {
                    let _ = ws.send(Message::Pong(d)).await;
                }
                Some(Ok(Message::Pong(_))) => continue,
                Some(Ok(Message::Close(frame))) => {
                    let reason = frame
                        .map(|f| format!("code={}, reason={}", u16::from(f.code), f.reason))
                        .unwrap_or_else(|| "无关闭原因".to_string());
                    return Err(CandidateAttemptError::Retryable(format!(
                        "被控端在返回配对结果前关闭连接（{reason}）"
                    )));
                }
                Some(Ok(other)) => {
                    return Err(CandidateAttemptError::Retryable(format!(
                        "收到非预期的配对响应帧类型: {other:?}"
                    )));
                }
                Some(Err(e)) => {
                    return Err(CandidateAttemptError::Retryable(format!(
                        "读取配对响应失败: {e}"
                    )));
                }
                None => {
                    return Err(CandidateAttemptError::Retryable(
                        "被控端提前关闭了配对连接".to_string(),
                    ));
                }
            }
        };

        let _ = tokio::time::timeout(Duration::from_millis(500), ws.close(None)).await;

        let parsed: PairServerReply = serde_json::from_str(&reply_text).map_err(|e| {
            CandidateAttemptError::Fatal(anyhow!("解析被控端配对响应 JSON 失败: {e}"))
        })?;

        if !parsed.ok {
            let err_msg = parsed
                .error
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "远端拒绝本次配对请求".to_string());
            return Err(CandidateAttemptError::Fatal(anyhow!("{err_msg}")));
        }

        let device_id = parsed
            .device_id
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| CandidateAttemptError::Fatal(anyhow!("配对响应缺少 device_id")))?;
        let device_token = parsed
            .device_token
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| CandidateAttemptError::Fatal(anyhow!("配对响应缺少 device_token")))?;
        let instance_id = parsed
            .instance_id
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| CandidateAttemptError::Fatal(anyhow!("配对响应缺少 instance_id")))?;
        let host_info = parsed
            .host_info
            .ok_or_else(|| CandidateAttemptError::Fatal(anyhow!("配对响应缺少 host_info")))?;

        // 无论反代还是直连模式，均无条件强校验返回的 instance_id 与配对链接一致（缺失即 fail-closed）
        let expected_inst = uri.instance_id.trim();
        if expected_inst.is_empty() || !constant_time_str_eq(instance_id.trim(), expected_inst) {
            return Err(CandidateAttemptError::Fatal(anyhow!(
                "{ERR_INSTANCE_MISMATCH}: 被控端返回的实例 ID `{instance_id}` 与配对链接中的 `{expected_inst}` 不一致"
            )));
        }

        let host_name = parsed
            .host_name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| uri.name.clone());

        Ok(PairHandshakeResult {
            device_id,
            device_token,
            instance_id,
            host_name,
            host_info,
        })
    };

    match tokio::time::timeout(Duration::from_secs(PAIR_CANDIDATE_TIMEOUT_SECS), attempt).await {
        Ok(res) => res,
        Err(_) => Err(CandidateAttemptError::Retryable(format!(
            "连接或配对握手超时（{}s）",
            PAIR_CANDIDATE_TIMEOUT_SECS
        ))),
    }
}

enum HighPriorityClientMsg {
    Text(String),
    Pong(Vec<u8>),
}

enum BinDataOutMsg {
    /// 二进制隧道原始数据帧。
    Data(Vec<u8>),
    /// 队列冲刷栅栏：等待此前排入的 `Data` 全部写出后再发控制帧 `Close`。
    Barrier(oneshot::Sender<()>),
}

enum ClientTunnelStreamSlot {
    /// 已发送 `Open`，等待服务端返回 `OpenOk` 或 `OpenErr`。
    Opening {
        ready_tx: oneshot::Sender<std::result::Result<mpsc::Receiver<Vec<u8>>, String>>,
    },
    /// 隧道已打开，向本地转发任务投递服务端发来的 `Data` 块。
    Open { inbound_tx: mpsc::Sender<Vec<u8>> },
}

/// 进程内共享生命周期守卫：当某条 WSS 会话的所有对外句柄均被释放时，自动关闭底层后台收发任务。
struct SessionLifetimeGuard {
    close_tx: watch::Sender<bool>,
    disconnect_tx: watch::Sender<Option<WssDisconnectReason>>,
}

impl SessionLifetimeGuard {
    fn request_close(&self) {
        record_disconnect_reason(&self.disconnect_tx, WssDisconnectReason::ClientClosed);
        let _ = self.close_tx.send(true);
    }
}

impl Drop for SessionLifetimeGuard {
    fn drop(&mut self) {
        self.request_close();
    }
}

fn record_disconnect_reason(
    disconnect_tx: &watch::Sender<Option<WssDisconnectReason>>,
    reason: WssDisconnectReason,
) {
    let _ = disconnect_tx.send_if_modified(|slot| {
        if slot.is_none() {
            *slot = Some(reason);
            true
        } else {
            false
        }
    });
}

struct WssTunnelBridgeInner {
    next_stream_id: AtomicU32,
    ctrl_tx: mpsc::Sender<Vec<u8>>,
    bin_tx: mpsc::Sender<BinDataOutMsg>,
    conn_cancel_tx: watch::Sender<bool>,
    conn_cancel_rx: watch::Receiver<bool>,
    streams: Arc<AsyncMutex<HashMap<u32, ClientTunnelStreamSlot>>>,
    _lifetime: Arc<SessionLifetimeGuard>,
}

/// WSS 会话上的二进制多路复用端口转发桥（`Clone + Send + Sync`，可交给 `TunnelManager` 并发打开多条流）。
#[derive(Clone)]
pub struct WssTunnelBridge {
    inner: Arc<WssTunnelBridgeInner>,
}

impl fmt::Debug for WssTunnelBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WssTunnelBridge")
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl WssTunnelBridge {
    /// 判断底层 WSS 会话是否已断开。
    pub fn is_closed(&self) -> bool {
        *self.inner.conn_cancel_rx.borrow()
    }

    /// 订阅底层 WSS 会话的断开通知（变为 `true` 表示已断开）。
    pub fn subscribe_closed(&self) -> watch::Receiver<bool> {
        self.inner.conn_cancel_rx.clone()
    }

    /// 返回当前仍处于打开中或活跃态的隧道流数量（供监控与测试校验零泄漏）。
    pub async fn active_stream_count(&self) -> usize {
        self.inner.streams.lock().await.len()
    }

    /// 经由当前 WSS 连接向远端回环目标打开一条新的二进制隧道流。
    pub async fn open_stream(&self, remote_host: &str, remote_port: u16) -> Result<WssTunnelStream> {
        let host = remote_host.trim();
        if !is_allowed_tunnel_target(host) {
            bail!(
                "{ERR_PORT_FORWARD_DENIED}: 安全策略拒绝转发目标 `{host}:{remote_port}`，仅允许回环地址 127.0.0.1 / ::1 / localhost"
            );
        }
        if remote_port == 0 {
            bail!("远端目标端口不能为 0");
        }
        if self.is_closed() {
            bail!("底层 WSS 会话已断开，无法打开新的端口转发隧道流");
        }

        let (stream_id, ready_rx) = {
            let mut guard = self.inner.streams.lock().await;
            if guard.len() >= MAX_CLIENT_TUNNEL_STREAMS {
                bail!("当前 WSS 连接并发端口转发流数量已达上限（{MAX_CLIENT_TUNNEL_STREAMS}）");
            }
            let mut candidate = 0u32;
            for _ in 0..=MAX_CLIENT_TUNNEL_STREAMS + 4 {
                let next = self.inner.next_stream_id.fetch_add(1, Ordering::Relaxed);
                if next == 0 || guard.contains_key(&next) {
                    continue;
                }
                candidate = next;
                break;
            }
            if candidate == 0 {
                bail!("无法分配可用的隧道流 ID");
            }
            let (ready_tx, ready_rx) = oneshot::channel();
            guard.insert(candidate, ClientTunnelStreamSlot::Opening { ready_tx });
            (candidate, ready_rx)
        };

        // RAII 守卫：若 open_stream future 在等待 OpenOk 期间被外层 select! 取消 drop，
        // 立即清理本地 Opening 槽位并向服务端发 Close，杜绝槽位与远端连接泄漏。
        struct OpeningSlotGuard<'a> {
            bridge: &'a WssTunnelBridge,
            stream_id: u32,
            armed: bool,
        }
        impl Drop for OpeningSlotGuard<'_> {
            fn drop(&mut self) {
                if self.armed {
                    self.bridge.send_close_frame_nonblocking(self.stream_id);
                    let streams = Arc::clone(&self.bridge.inner.streams);
                    let sid = self.stream_id;
                    let removed = match streams.try_lock() {
                        Ok(mut g) => {
                            g.remove(&sid);
                            true
                        }
                        Err(_) => false,
                    };
                    if !removed {
                        if let Ok(handle) = tokio::runtime::Handle::try_current() {
                            handle.spawn(async move {
                                streams.lock().await.remove(&sid);
                            });
                        }
                    }
                }
            }
        }
        let mut opening_guard = OpeningSlotGuard {
            bridge: self,
            stream_id,
            armed: true,
        };

        let open_bytes = TunnelFrame::Open {
            stream_id,
            host: host.to_string(),
            port: remote_port,
        }
        .encode();

        let mut conn_cancel = self.inner.conn_cancel_rx.clone();
        if *conn_cancel.borrow() {
            opening_guard.armed = false;
            self.inner.streams.lock().await.remove(&stream_id);
            bail!("WSS 会话已断开，无法发送隧道 OPEN");
        }
        let send_open_res = tokio::select! {
            biased;
            _ = conn_cancel.changed() => Err(anyhow!("WSS 会话已断开，发送隧道 OPEN 失败")),
            res = tokio::time::timeout(
                Duration::from_secs(TUNNEL_OPEN_TIMEOUT_SECS),
                self.inner.ctrl_tx.send(open_bytes),
            ) => match res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(_)) => Err(anyhow!("WSS 控制发送通道已关闭")),
                Err(_) => Err(anyhow!("发送隧道 OPEN 控制帧超时")),
            }
        };

        if let Err(err) = send_open_res {
            opening_guard.armed = false;
            self.inner.streams.lock().await.remove(&stream_id);
            return Err(err);
        }

        if *conn_cancel.borrow() {
            opening_guard.armed = false;
            self.inner.streams.lock().await.remove(&stream_id);
            self.send_close_frame_nonblocking(stream_id);
            bail!("等待远端隧道 OPEN_OK 时 WSS 会话断开");
        }
        let wait_res = tokio::select! {
            biased;
            _ = conn_cancel.changed() => Err(anyhow!("等待远端隧道 OPEN_OK 时 WSS 会话断开")),
            r = tokio::time::timeout(Duration::from_secs(TUNNEL_OPEN_TIMEOUT_SECS), ready_rx) => {
                match r {
                    Ok(Ok(Ok(inbound_rx))) => Ok(inbound_rx),
                    Ok(Ok(Err(remote_err))) => Err(anyhow!("远端拒绝打开隧道（{host}:{remote_port}）：{remote_err}")),
                    Ok(Err(_)) => Err(anyhow!("等待远端隧道 OPEN_OK 时连接已关闭")),
                    Err(_) => Err(anyhow!("等待远端隧道 OPEN_OK 超时（{}s）", TUNNEL_OPEN_TIMEOUT_SECS)),
                }
            }
        };

        match wait_res {
            Ok(inbound_rx) => {
                opening_guard.armed = false;
                let guard = Arc::new(StreamCloseGuard {
                    stream_id,
                    bridge: self.clone(),
                    closed: AtomicBool::new(false),
                });
                Ok(WssTunnelStream {
                    reader: WssTunnelStreamReader {
                        stream_id,
                        inbound_rx,
                        _guard: Arc::clone(&guard),
                    },
                    writer: WssTunnelStreamWriter {
                        stream_id,
                        bridge: self.clone(),
                        sent_any_data: false,
                        half_closed: false,
                        guard,
                    },
                })
            }
            Err(err) => {
                // 超时或失败时显式回收本地槽位，并尽力向服务端发 Close 避免半开泄漏
                opening_guard.armed = false;
                self.inner.streams.lock().await.remove(&stream_id);
                self.send_close_frame_nonblocking(stream_id);
                Err(err)
            }
        }
    }

    async fn remove_stream_slot(&self, stream_id: u32) {
        self.inner.streams.lock().await.remove(&stream_id);
    }

    fn send_close_frame_nonblocking(&self, stream_id: u32) {
        if self.is_closed() {
            return;
        }
        let close_bytes = TunnelFrame::Close { stream_id }.encode();
        match self.inner.ctrl_tx.try_send(close_bytes) {
            Ok(()) => {}
            Err(mpsc::error::TrySendError::Full(_)) => {
                // 控制通道被长期撑满说明底层连接僵死，触发连接取消防止半开滞留
                let _ = self.inner.conn_cancel_tx.send(true);
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
}

struct StreamCloseGuard {
    stream_id: u32,
    bridge: WssTunnelBridge,
    closed: AtomicBool,
}

impl StreamCloseGuard {
    async fn close_gracefully(&self, flush_data_barrier: bool) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        if flush_data_barrier {
            let mut cancel_rx = self.bridge.subscribe_closed();
            if !*cancel_rx.borrow() {
                let (ack_tx, ack_rx) = oneshot::channel();
                let queued = tokio::select! {
                    biased;
                    _ = cancel_rx.changed() => false,
                    res = self.bridge.inner.bin_tx.send(BinDataOutMsg::Barrier(ack_tx)) => res.is_ok(),
                };
                if queued && !*cancel_rx.borrow() {
                    let _ = tokio::select! {
                        biased;
                        _ = cancel_rx.changed() => (),
                        _ = tokio::time::timeout(Duration::from_secs(3), ack_rx) => (),
                    };
                }
            }
        }
        self.bridge.remove_stream_slot(self.stream_id).await;
        self.bridge.send_close_frame_nonblocking(self.stream_id);
    }
}

impl Drop for StreamCloseGuard {
    fn drop(&mut self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.bridge.send_close_frame_nonblocking(self.stream_id);
            let streams = Arc::clone(&self.bridge.inner.streams);
            let stream_id = self.stream_id;
            let removed_sync = match streams.try_lock() {
                Ok(mut guard) => {
                    guard.remove(&stream_id);
                    true
                }
                Err(_) => false,
            };
            if !removed_sync {
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        streams.lock().await.remove(&stream_id);
                    });
                }
            }
        }
    }
}

/// 已成功建立的单条 WSS 二进制隧道流（支持直接读写或 `split()` 为独立读写端）。
pub struct WssTunnelStream {
    reader: WssTunnelStreamReader,
    writer: WssTunnelStreamWriter,
}

impl WssTunnelStream {
    /// 返回该隧道流的唯一编号。
    pub fn stream_id(&self) -> u32 {
        self.writer.stream_id
    }

    /// 接收服务端发来的下一块原始 TCP 数据；返回 `None` 表示服务端关闭或 WSS 断线。
    pub async fn recv_chunk(&mut self) -> Option<Vec<u8>> {
        self.reader.recv_chunk().await
    }

    /// 发送原始 TCP 数据（自动按 32 KiB 帧上限分片）。
    pub async fn send_chunk(&mut self, data: &[u8]) -> Result<()> {
        self.writer.send_chunk(data).await
    }

    /// 等待此前提交的数据帧全部经 WS 写出后再返回，避免后续 `Close` 反超尾块数据。
    pub async fn flush_data_barrier(&mut self) -> Result<()> {
        self.writer.flush_data_barrier().await
    }

    /// 向远端发送写半关闭信号（`TunnelFrame::HalfClose`），保留读方向继续接收完整响应。
    pub async fn half_close(&mut self) -> Result<()> {
        self.writer.half_close().await
    }

    /// 优雅冲刷并关闭该隧道流。
    pub async fn close_gracefully(&mut self) {
        self.writer.close_gracefully().await;
    }

    /// 拆分为独立的读端与写端，供全双工双向转发任务并发使用。
    pub fn split(self) -> (WssTunnelStreamReader, WssTunnelStreamWriter) {
        (self.reader, self.writer)
    }
}

/// 二进制隧道流的读取半部。
pub struct WssTunnelStreamReader {
    stream_id: u32,
    inbound_rx: mpsc::Receiver<Vec<u8>>,
    _guard: Arc<StreamCloseGuard>,
}

impl WssTunnelStreamReader {
    /// 返回流编号。
    pub fn stream_id(&self) -> u32 {
        self.stream_id
    }

    /// 读取下一块来自远端 TCP 的字节；返回 `None` 表示远端 EOF 或底层 WSS 断线。
    pub async fn recv_chunk(&mut self) -> Option<Vec<u8>> {
        self.inbound_rx.recv().await
    }
}

/// 二进制隧道流的写入半部。
pub struct WssTunnelStreamWriter {
    stream_id: u32,
    bridge: WssTunnelBridge,
    sent_any_data: bool,
    half_closed: bool,
    guard: Arc<StreamCloseGuard>,
}

impl WssTunnelStreamWriter {
    /// 返回流编号。
    pub fn stream_id(&self) -> u32 {
        self.stream_id
    }

    /// 将字节切片按 32 KiB 分片写入二进制数据队列。
    pub async fn send_chunk(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if self.half_closed {
            bail!("隧道写半部已半关闭，无法继续发送 DATA 帧");
        }
        let mut cancel_rx = self.bridge.subscribe_closed();
        if *cancel_rx.borrow() {
            bail!("底层 WSS 会话已断开");
        }
        for piece in data.chunks(TUNNEL_MAX_CHUNK_BYTES) {
            if *cancel_rx.borrow() {
                bail!("发送隧道 DATA 帧失败：WSS 会话已断开");
            }
            let encoded = TunnelFrame::Data {
                stream_id: self.stream_id,
                payload: piece.to_vec(),
            }
            .encode();
            let sent = tokio::select! {
                biased;
                _ = cancel_rx.changed() => false,
                res = self.bridge.inner.bin_tx.send(BinDataOutMsg::Data(encoded)) => res.is_ok(),
            };
            if !sent {
                bail!("发送隧道 DATA 帧失败：WSS 会话已断开");
            }
            self.sent_any_data = true;
        }
        Ok(())
    }

    /// 通知服务端仅关闭向远端回环 TCP 的写半部（`TunnelFrame::HalfClose`），保留读方向继续接收完整响应。
    ///
    /// 该帧排入与 `Data` 相同的 FIFO 队列，严格保证在所有先前 `Data` 分片之后到达服务端且不阻塞读取循环。
    pub async fn half_close(&mut self) -> Result<()> {
        if self.half_closed || self.guard.closed.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut cancel_rx = self.bridge.subscribe_closed();
        if *cancel_rx.borrow() {
            bail!("底层 WSS 会话已断开");
        }
        let encoded = TunnelFrame::HalfClose {
            stream_id: self.stream_id,
        }
        .encode();
        let sent = tokio::select! {
            biased;
            _ = cancel_rx.changed() => false,
            res = self.bridge.inner.bin_tx.send(BinDataOutMsg::Data(encoded)) => res.is_ok(),
        };
        if !sent {
            bail!("发送隧道 HALF_CLOSE 帧失败：WSS 会话已断开");
        }
        self.half_closed = true;
        Ok(())
    }

    /// 通过数据通道 Barrier 等待已入队数据全部经由 WS 发出。
    pub async fn flush_data_barrier(&mut self) -> Result<()> {
        if !self.sent_any_data {
            return Ok(());
        }
        let mut cancel_rx = self.bridge.subscribe_closed();
        if *cancel_rx.borrow() {
            bail!("底层 WSS 会话已断开");
        }
        let (ack_tx, ack_rx) = oneshot::channel();
        let queued = tokio::select! {
            biased;
            _ = cancel_rx.changed() => false,
            res = self.bridge.inner.bin_tx.send(BinDataOutMsg::Barrier(ack_tx)) => res.is_ok(),
        };
        if !queued {
            bail!("提交隧道数据冲刷栅栏失败：WSS 会话已断开");
        }
        if *cancel_rx.borrow() {
            bail!("等待隧道数据冲刷时 WSS 会话断开");
        }
        let _ = tokio::select! {
            biased;
            _ = cancel_rx.changed() => return Err(anyhow!("等待隧道数据冲刷时 WSS 会话断开")),
            res = tokio::time::timeout(Duration::from_secs(5), ack_rx) => {
                if res.is_err() {
                    return Err(anyhow!("等待隧道数据冲刷超时"));
                }
            }
        };
        Ok(())
    }

    /// 冲刷尾块数据并发送 `TunnelFrame::Close` 关闭该流（幂等）。
    pub async fn close_gracefully(&mut self) {
        self.guard.close_gracefully(self.sent_any_data).await;
    }

    /// 标记远端已主动关闭该流，仅释放本地状态而不再回发多余的 `TunnelFrame::Close`。
    pub async fn mark_remote_closed(&mut self) {
        if !self.guard.closed.swap(true, Ordering::AcqRel) {
            self.bridge.remove_stream_slot(self.stream_id).await;
        }
    }
}

/// 高优先级文本 `WireMessage` 发送端（可克隆跨任务发送 RPC / Ping）。
#[derive(Clone)]
pub struct WssTextSender {
    high_tx: mpsc::Sender<HighPriorityClientMsg>,
    disconnect_rx: watch::Receiver<Option<WssDisconnectReason>>,
    _lifetime: Arc<SessionLifetimeGuard>,
}

impl WssTextSender {
    /// 序列化并通过高优先级文本队列发送一条 `WireMessage`。
    pub async fn send(&self, msg: WireMessage) -> Result<()> {
        let json = serde_json::to_string(&msg)
            .map_err(|e| anyhow!("序列化 WireMessage 失败: {e}"))?;
        if self
            .high_tx
            .send(HighPriorityClientMsg::Text(json))
            .await
            .is_err()
        {
            if let Some(reason) = self.disconnect_rx.borrow().clone() {
                bail!("{reason}");
            }
            bail!("WSS 文本发送通道已关闭");
        }
        Ok(())
    }
}

/// 文本 `WireMessage` 接收端（在底层断线时自动映射结构化断线原因，如 `TOKEN_REVOKED`）。
pub struct WssTextReceiver {
    inbound_rx: mpsc::Receiver<WireMessage>,
    disconnect_rx: watch::Receiver<Option<WssDisconnectReason>>,
    _lifetime: Arc<SessionLifetimeGuard>,
}

impl WssTextReceiver {
    /// 读取下一条文本 `WireMessage`。
    ///
    /// - 收到消息返回 `Ok(Some(msg))`；
    /// - 客户端主动关闭返回 `Ok(None)`；
    /// - 若因服务端吊销（`4401 TOKEN_REVOKED`）或网络异常断开，返回明确 `Err`（含 `TOKEN_REVOKED` 哨兵）。
    pub async fn recv(&mut self) -> Result<Option<WireMessage>> {
        match self.inbound_rx.recv().await {
            Some(msg) => Ok(Some(msg)),
            None => match self.disconnect_rx.borrow().clone() {
                None | Some(WssDisconnectReason::ClientClosed) => Ok(None),
                Some(reason) => Err(anyhow!("{reason}")),
            },
        }
    }
}

/// WSS 会话控制与断开状态观察句柄。
#[derive(Clone)]
pub struct WssSessionControl {
    disconnect_rx: watch::Receiver<Option<WssDisconnectReason>>,
    conn_cancel_rx: watch::Receiver<bool>,
    lifetime: Arc<SessionLifetimeGuard>,
}

impl WssSessionControl {
    /// 主动优雅关闭 WSS 会话及所有活跃隧道流。
    pub fn close(&self) {
        self.lifetime.request_close();
    }

    /// 订阅断线原因观察通道。
    pub fn disconnect_watch(&self) -> watch::Receiver<Option<WssDisconnectReason>> {
        self.disconnect_rx.clone()
    }

    /// 读取当前已记录的断线原因（在线时返回 `None`）。
    pub fn disconnect_reason(&self) -> Option<WssDisconnectReason> {
        self.disconnect_rx.borrow().clone()
    }

    /// 当前会话是否已经断开或请求关闭。
    pub fn is_closed(&self) -> bool {
        *self.conn_cancel_rx.borrow() || self.disconnect_rx.borrow().is_some()
    }
}

/// 已完成认证与 `Ready` 握手的 WSS 会话句柄。
///
/// 内部已分离高优先级文本 `WireMessage` 通道与二进制多路复用隧道桥（`WssTunnelBridge`）。
pub struct WssSessionHandle {
    /// 本次成功连通的候选地址（调用方应回写至 `HostRecord.last_reachable_addr`）。
    pub connected_addr: String,
    /// 服务端 `Ready` 帧声明的线协议版本号。
    pub protocol: u32,
    /// 服务端 `Ready` 帧返回的主机基础信息。
    pub host_info: HostInfoDto,
    text_tx: WssTextSender,
    text_rx: WssTextReceiver,
    tunnel_bridge: WssTunnelBridge,
    control: WssSessionControl,
}

impl fmt::Debug for WssSessionHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WssSessionHandle")
            .field("connected_addr", &self.connected_addr)
            .field("protocol", &self.protocol)
            .field("host_info", &self.host_info)
            .field("closed", &self.control.is_closed())
            .finish()
    }
}

impl WssSessionHandle {
    /// 获取可克隆的二进制多路复用隧道桥句柄。
    pub fn tunnel_bridge(&self) -> WssTunnelBridge {
        self.tunnel_bridge.clone()
    }

    /// 获取可克隆的高优先级文本 `WireMessage` 发送端。
    pub fn text_sender(&self) -> WssTextSender {
        self.text_tx.clone()
    }

    /// 获取会话控制与断线状态观察句柄。
    pub fn control(&self) -> WssSessionControl {
        self.control.clone()
    }

    /// 订阅会话断线原因（含 `4401 TOKEN_REVOKED`）。
    pub fn disconnect_watch(&self) -> watch::Receiver<Option<WssDisconnectReason>> {
        self.control.disconnect_watch()
    }

    /// 读取当前已记录的断线原因。
    pub fn disconnect_reason(&self) -> Option<WssDisconnectReason> {
        self.control.disconnect_reason()
    }

    /// 通过高优先级文本通道发送一条 `WireMessage`。
    pub async fn send_wire(&self, msg: WireMessage) -> Result<()> {
        self.text_tx.send(msg).await
    }

    /// 接收下一条文本 `WireMessage`（若因 `4401 TOKEN_REVOKED` 或异常断线则返回 `Err`）。
    pub async fn recv_wire(&mut self) -> Result<Option<WireMessage>> {
        self.text_rx.recv().await
    }

    /// 主动关闭会话并清理所有隧道流。
    pub fn close(&self) {
        self.control.close();
    }

    /// 将会话拆分为文本发送端、文本接收端、隧道桥与控制句柄，便于 `HostManager` 分协程托管。
    pub fn split(self) -> (WssTextSender, WssTextReceiver, WssTunnelBridge, WssSessionControl) {
        (self.text_tx, self.text_rx, self.tunnel_bridge, self.control)
    }
}

/// 连接已配对主机的 `/zf/v1/ws` 端点（按 `last_reachable_addr -> pair_url -> pair_addrs` 依次尝试）。
///
/// 握手行为：
/// - 携带 `Authorization: Bearer <device_token>` 与 `X-ZF-Device-Id: <pair_device_id>`；
/// - 直连候选使用 `SpkiPinnedVerifier`，反代 `url` 候选使用标准 WebPKI 并在握手阶段强校验 `instance_id`；
/// - 收到 HTTP 401 时立即返回 `AUTH_FAILED`（若响应体含 `TOKEN_REVOKED` 则返回 `TOKEN_REVOKED`）；
/// - 收到 WS 关闭码 `4401` 时立即返回包含 `TOKEN_REVOKED` 哨兵的错误，不继续重试其他地址。
pub async fn connect_wss_session(
    host: &HostRecord,
    device_token: &str,
) -> Result<WssSessionHandle> {
    let webpki_connector = build_webpki_tls_connector()?;
    connect_wss_session_with_webpki_connector(host, device_token, webpki_connector).await
}

async fn connect_wss_session_with_webpki_connector(
    host: &HostRecord,
    device_token: &str,
    webpki_connector: TlsConnector,
) -> Result<WssSessionHandle> {
    if host.kind != HostKind::Paired {
        bail!("主机 `{}` 不是已配对 WSS 主机，无法建立 WSS 会话", host.name);
    }
    let token = device_token.trim();
    if token.is_empty() {
        bail!("{ERR_AUTH_FAILED}: 缺少设备认证令牌（device_token）");
    }
    let device_id = host
        .pair_device_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("{ERR_AUTH_FAILED}: 主机 `{}` 缺少已配对设备 ID（pair_device_id）", host.name))?;

    let candidates = build_session_candidates(host);
    if candidates.is_empty() {
        bail!("主机 `{}` 未配置任何可用的 WSS 连接地址", host.name);
    }

    let mut errors: Vec<String> = Vec::new();
    for candidate in candidates {
        let parsed = match parse_candidate_endpoint(&candidate, "/zf/v1/ws") {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{candidate}: {e}"));
                continue;
            }
        };

        let connector = match parsed.mode {
            TlsVerifyMode::WebPki => webpki_connector.clone(),
            TlsVerifyMode::SpkiPinned => {
                let fp = host
                    .pair_spki_sha256
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        anyhow!(
                            "{ERR_SPKI_MISMATCH}: 主机 `{}` 缺少已固定的证书 SPKI 指纹（pair_spki_sha256），拒绝直连",
                            host.name
                        )
                    })?;
                build_spki_tls_connector(fp)?
            }
        };

        match connect_single_session_candidate(
            &parsed,
            connector,
            device_id,
            token,
            host.pair_instance_id.as_deref(),
        )
        .await
        {
            Ok(handle) => return Ok(handle),
            Err(CandidateAttemptError::Fatal(err)) => return Err(err),
            Err(CandidateAttemptError::Retryable(msg)) => {
                errors.push(format!("{candidate}: {msg}"));
            }
        }
    }

    bail!(
        "无法连接到远程配对主机 `{}`（已尝试全部候选地址）：{}",
        host.name,
        errors.join("；")
    )
}

fn is_revoked_close_frame(frame: &CloseFrame) -> bool {
    u16::from(frame.code) == WS_CLOSE_CODE_TOKEN_REVOKED
        || frame.reason.as_str().contains(WS_CLOSE_REASON_TOKEN_REVOKED)
}

async fn connect_single_session_candidate(
    endpoint: &ParsedEndpoint,
    connector: TlsConnector,
    device_id: &str,
    device_token: &str,
    expected_instance_id: Option<&str>,
) -> std::result::Result<WssSessionHandle, CandidateAttemptError> {
    // 反代 WebPKI 模式必须具备非空 pair_instance_id 以执行强身份校验，缺失时立即 fail-closed 阻断
    let required_webpki_instance_id = if endpoint.mode == TlsVerifyMode::WebPki {
        let Some(inst) = expected_instance_id.map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(CandidateAttemptError::Fatal(anyhow!(
                "{ERR_INSTANCE_MISMATCH}: 反代 WebPKI 模式缺少预期实例 ID（pair_instance_id），拒绝跳过远端身份校验"
            )));
        };
        Some(inst)
    } else {
        None
    };

    let attempt = async move {
        let tcp = TcpStream::connect((endpoint.tcp_host.as_str(), endpoint.tcp_port))
            .await
            .map_err(|e| CandidateAttemptError::Retryable(format!("TCP 连接失败: {e}")))?;
        let _ = tcp.set_nodelay(true);

        let server_name = build_server_name(&endpoint.server_name)
            .map_err(|e| CandidateAttemptError::Retryable(e.to_string()))?;

        let tls = connector.connect(server_name, tcp).await.map_err(|e| {
            let text = e.to_string();
            if is_spki_mismatch_error(&text) {
                CandidateAttemptError::Fatal(anyhow!("{text}"))
            } else {
                CandidateAttemptError::Retryable(format!("TLS 握手失败: {text}"))
            }
        })?;

        let req = Request::builder()
            .uri(&endpoint.ws_uri)
            .header("Host", &endpoint.host_header)
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", generate_key())
            .header("Authorization", format!("Bearer {device_token}"))
            .header("X-ZF-Device-Id", device_id)
            .body(())
            .map_err(|e| CandidateAttemptError::Fatal(anyhow!("构造 WSS 握手请求失败: {e}")))?;

        let (mut ws, _) = tokio_tungstenite::client_async_with_config(
            req,
            tls,
            Some(build_ws_config()),
        )
        .await
        .map_err(|err| match err {
            TungsteniteError::Http(resp) if resp.status() == StatusCode::UNAUTHORIZED => {
                let body = extract_http_body_text(&resp);
                if body.contains(ERR_TOKEN_REVOKED) {
                    CandidateAttemptError::Fatal(anyhow!(
                        "{ERR_TOKEN_REVOKED}: 远端主机已撤销本设备的访问授权，请重新配对"
                    ))
                } else if body.contains(ERR_AUTH_FAILED) {
                    CandidateAttemptError::Fatal(anyhow!("{body}"))
                } else if body.is_empty() {
                    CandidateAttemptError::Fatal(anyhow!(
                        "{ERR_AUTH_FAILED}: 远端拒绝认证（HTTP 401）"
                    ))
                } else {
                    CandidateAttemptError::Fatal(anyhow!(
                        "{ERR_AUTH_FAILED}: 远端拒绝认证（HTTP 401：{body}）"
                    ))
                }
            }
            TungsteniteError::Http(resp) => CandidateAttemptError::Retryable(format!(
                "WebSocket 升级被拒绝（HTTP {}）",
                resp.status().as_u16()
            )),
            other => CandidateAttemptError::Retryable(format!("WebSocket 升级失败: {other}")),
        })?;

        // 1. 等待服务端首帧：若是已吊销设备重连，服务端会立即发 Close(4401 TOKEN_REVOKED)；正常设备返回 WireMessage::Ready
        let (protocol, host_info, mut early_messages) = wait_for_ready_frame(&mut ws).await?;

        // 2. 反代 WebPKI 模式下无条件强校验服务端 instance_id 与已记录预期值一致
        if let Some(expected) = required_webpki_instance_id {
            let extra = verify_remote_instance_id_on_ws(&mut ws, expected).await?;
            early_messages.extend(extra);
        }

        // 3. 启动分离的后台读写与二进制多路复用隧道泵送循环
        Ok(spawn_session_handle(
            ws,
            endpoint.raw.clone(),
            protocol,
            host_info,
            early_messages,
        ))
    };

    match tokio::time::timeout(
        Duration::from_secs(SESSION_CANDIDATE_TIMEOUT_SECS),
        attempt,
    )
    .await
    {
        Ok(res) => res,
        Err(_) => Err(CandidateAttemptError::Retryable(format!(
            "建立 WSS 会话超时（{}s）",
            SESSION_CANDIDATE_TIMEOUT_SECS
        ))),
    }
}

async fn wait_for_ready_frame<S>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
) -> std::result::Result<(u32, HostInfoDto, Vec<WireMessage>), CandidateAttemptError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let mut buffered = Vec::new();
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(txt))) => {
                let msg: WireMessage = serde_json::from_str(txt.as_str()).map_err(|e| {
                    CandidateAttemptError::Retryable(format!("解析服务端握手帧失败: {e}"))
                })?;
                match msg {
                    WireMessage::Ready { protocol, host } => {
                        return Ok((protocol, host, buffered));
                    }
                    WireMessage::Ping { id } => {
                        let pong = serde_json::to_string(&WireMessage::Pong { id })
                            .unwrap_or_default();
                        let _ = ws.send(Message::Text(pong.into())).await;
                    }
                    other => buffered.push(other),
                }
            }
            Some(Ok(Message::Ping(d))) => {
                let _ = ws.send(Message::Pong(d)).await;
            }
            Some(Ok(Message::Pong(_))) => continue,
            Some(Ok(Message::Close(Some(frame)))) => {
                if is_revoked_close_frame(&frame) {
                    return Err(CandidateAttemptError::Fatal(anyhow!(
                        "{ERR_TOKEN_REVOKED}: 远端主机已撤销本设备的访问授权，请重新配对"
                    )));
                }
                return Err(CandidateAttemptError::Retryable(format!(
                    "远端在 Ready 握手前关闭连接（code={}，{}）",
                    u16::from(frame.code),
                    frame.reason
                )));
            }
            Some(Ok(Message::Close(None))) | None => {
                return Err(CandidateAttemptError::Retryable(
                    "远端在完成 Ready 握手前关闭了连接".to_string(),
                ));
            }
            Some(Ok(_)) => continue,
            Some(Err(e)) => {
                return Err(CandidateAttemptError::Retryable(format!(
                    "等待服务端 Ready 帧时读取失败: {e}"
                )));
            }
        }
    }
}

/// 在反代 `url` 模式下，通过 `remote_access_status` RPC 强校验服务端 `instance_id == expected_instance_id`。
async fn verify_remote_instance_id_on_ws<S>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
    expected_instance_id: &str,
) -> std::result::Result<Vec<WireMessage>, CandidateAttemptError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let req_msg = WireMessage::Request {
        id: INSTANCE_VERIFY_RPC_ID,
        method: "remote_access_status".to_string(),
        params: serde_json::json!({}),
    };
    let req_json = serde_json::to_string(&req_msg)
        .map_err(|e| CandidateAttemptError::Fatal(anyhow!("序列化实例校验请求失败: {e}")))?;

    ws.send(Message::Text(req_json.into()))
        .await
        .map_err(|e| CandidateAttemptError::Retryable(format!("发送实例校验请求失败: {e}")))?;

    let mut buffered = Vec::new();
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(txt))) => {
                let msg: WireMessage = match serde_json::from_str(txt.as_str()) {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                match msg {
                    WireMessage::Response {
                        id,
                        ok,
                        result,
                        error,
                    } if id == INSTANCE_VERIFY_RPC_ID => {
                        if !ok {
                            let _ = ws.close(None).await;
                            return Err(CandidateAttemptError::Fatal(anyhow!(
                                "{ERR_INSTANCE_MISMATCH}: 反代端点无法验证实例身份（{}）",
                                error.unwrap_or_else(|| "未知错误".to_string())
                            )));
                        }
                        let actual_id = result
                            .as_ref()
                            .and_then(|v| v.get("instance_id"))
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or_default();
                        if actual_id.is_empty()
                            || !constant_time_str_eq(actual_id, expected_instance_id)
                        {
                            let _ = ws.close(None).await;
                            return Err(CandidateAttemptError::Fatal(anyhow!(
                                "{ERR_INSTANCE_MISMATCH}: 反代端点返回的实例 ID `{actual_id}` 与预期 `{expected_instance_id}` 不符，已阻断连接"
                            )));
                        }
                        return Ok(buffered);
                    }
                    WireMessage::Ping { id } => {
                        let pong = serde_json::to_string(&WireMessage::Pong { id })
                            .unwrap_or_default();
                        let _ = ws.send(Message::Text(pong.into())).await;
                    }
                    other => buffered.push(other),
                }
            }
            Some(Ok(Message::Ping(d))) => {
                let _ = ws.send(Message::Pong(d)).await;
            }
            Some(Ok(Message::Pong(_))) => continue,
            Some(Ok(Message::Close(Some(frame)))) => {
                if is_revoked_close_frame(&frame) {
                    return Err(CandidateAttemptError::Fatal(anyhow!(
                        "{ERR_TOKEN_REVOKED}: 远端主机已撤销本设备的访问授权，请重新配对"
                    )));
                }
                return Err(CandidateAttemptError::Retryable(format!(
                    "实例身份校验期间远端关闭连接（code={}，{}）",
                    u16::from(frame.code),
                    frame.reason
                )));
            }
            Some(Ok(Message::Close(None))) | None => {
                return Err(CandidateAttemptError::Retryable(
                    "实例身份校验期间远端关闭了连接".to_string(),
                ));
            }
            Some(Ok(_)) => continue,
            Some(Err(e)) => {
                return Err(CandidateAttemptError::Retryable(format!(
                    "实例身份校验读取失败: {e}"
                )));
            }
        }
    }
}

/// 异步带超时写出 WS 帧，超时即视为对端僵死。
async fn ws_send_bounded<SinkT>(sink: &mut SinkT, msg: Message) -> bool
where
    SinkT: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), sink.send(msg)).await,
        Ok(Ok(()))
    )
}

fn spawn_session_handle<S>(
    ws: tokio_tungstenite::WebSocketStream<S>,
    connected_addr: String,
    protocol: u32,
    host_info: HostInfoDto,
    early_messages: Vec<WireMessage>,
) -> WssSessionHandle
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut ws_sink, mut ws_stream) = ws.split();

    let (high_tx, mut high_rx) = mpsc::channel::<HighPriorityClientMsg>(512);
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Vec<u8>>(256);
    let (bin_tx, mut bin_rx) = mpsc::channel::<BinDataOutMsg>(64);
    let (inbound_tx, inbound_rx) = mpsc::channel::<WireMessage>(512);

    // 投递握手期间附带收到的早期事件，避免丢失任何首帧事件
    for msg in early_messages {
        let _ = inbound_tx.try_send(msg);
    }

    let (close_tx, mut writer_close_rx) = watch::channel(false);
    let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);
    let (disconnect_tx, disconnect_rx) = watch::channel::<Option<WssDisconnectReason>>(None);

    let streams: Arc<AsyncMutex<HashMap<u32, ClientTunnelStreamSlot>>> =
        Arc::new(AsyncMutex::new(HashMap::new()));

    let lifetime = Arc::new(SessionLifetimeGuard {
        close_tx,
        disconnect_tx: disconnect_tx.clone(),
    });

    // 1. 唯一 WS 写入协程（严格 biased 优先级：关闭信号 > 文本 WireMessage/Pong > 隧道控制帧 > 隧道数据帧）
    let writer_cancel_tx = conn_cancel_tx.clone();
    let mut writer_cancel_rx = conn_cancel_rx.clone();
    let writer_disconnect_tx = disconnect_tx.clone();
    tokio::spawn(async move {
        let mut high_open = true;
        let mut ctrl_open = true;
        let mut bin_open = true;

        loop {
            if *writer_close_rx.borrow() {
                let _ = ws_send_bounded(
                    &mut ws_sink,
                    Message::Close(Some(CloseFrame {
                        code: CloseCode::Normal,
                        reason: "CLIENT_CLOSED".into(),
                    })),
                )
                .await;
                let _ = tokio::time::timeout(Duration::from_secs(2), ws_sink.flush()).await;
                let _ = writer_cancel_tx.send(true);
                break;
            }
            if *writer_cancel_rx.borrow() {
                break;
            }
            if !high_open && !ctrl_open && !bin_open {
                break;
            }

            tokio::select! {
                biased;

                changed = writer_close_rx.changed() => {
                    if changed.is_err() || *writer_close_rx.borrow() {
                        let _ = ws_send_bounded(
                            &mut ws_sink,
                            Message::Close(Some(CloseFrame {
                                code: CloseCode::Normal,
                                reason: "CLIENT_CLOSED".into(),
                            })),
                        )
                        .await;
                        let _ = tokio::time::timeout(Duration::from_secs(2), ws_sink.flush()).await;
                        let _ = writer_cancel_tx.send(true);
                        break;
                    }
                }
                changed = writer_cancel_rx.changed() => {
                    if changed.is_err() || *writer_cancel_rx.borrow() {
                        break;
                    }
                }
                maybe_high = high_rx.recv(), if high_open => {
                    match maybe_high {
                        Some(HighPriorityClientMsg::Text(txt)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Text(txt.into())).await {
                                record_disconnect_reason(
                                    &writer_disconnect_tx,
                                    WssDisconnectReason::TransportError(
                                        "发送 WSS 文本帧失败或写入超时".to_string(),
                                    ),
                                );
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        Some(HighPriorityClientMsg::Pong(data)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Pong(data.into())).await {
                                record_disconnect_reason(
                                    &writer_disconnect_tx,
                                    WssDisconnectReason::TransportError(
                                        "发送 WSS Pong 帧失败或写入超时".to_string(),
                                    ),
                                );
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        None => high_open = false,
                    }
                }
                maybe_ctrl = ctrl_rx.recv(), if ctrl_open => {
                    match maybe_ctrl {
                        Some(ctrl_bytes) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Binary(ctrl_bytes.into())).await {
                                record_disconnect_reason(
                                    &writer_disconnect_tx,
                                    WssDisconnectReason::TransportError(
                                        "发送 WSS 隧道控制帧失败或写入超时".to_string(),
                                    ),
                                );
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        None => ctrl_open = false,
                    }
                }
                maybe_bin = bin_rx.recv(), if bin_open => {
                    match maybe_bin {
                        Some(BinDataOutMsg::Data(bytes)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Binary(bytes.into())).await {
                                record_disconnect_reason(
                                    &writer_disconnect_tx,
                                    WssDisconnectReason::TransportError(
                                        "发送 WSS 隧道数据帧失败或写入超时".to_string(),
                                    ),
                                );
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        Some(BinDataOutMsg::Barrier(ack_tx)) => {
                            let _ = ack_tx.send(());
                        }
                        None => bin_open = false,
                    }
                }
            }
        }
    });

    // 2. 唯一 WS 读取协程：分发文本 WireMessage、二进制隧道帧与 Close(4401 TOKEN_REVOKED)
    let reader_high_tx = high_tx.clone();
    let reader_ctrl_tx = ctrl_tx.clone();
    let reader_streams = Arc::clone(&streams);
    let reader_cancel_tx = conn_cancel_tx.clone();
    let mut reader_cancel_rx = conn_cancel_rx.clone();
    let mut reader_close_rx = lifetime.close_tx.subscribe();
    let reader_disconnect_tx = disconnect_tx.clone();
    tokio::spawn(async move {
        let mut disconnect_reason = WssDisconnectReason::ServerClosed {
            code: None,
            reason: "远端关闭了连接".to_string(),
        };

        loop {
            if *reader_close_rx.borrow() {
                disconnect_reason = WssDisconnectReason::ClientClosed;
                break;
            }
            if *reader_cancel_rx.borrow() {
                break;
            }

            let next_item = tokio::select! {
                biased;
                changed = reader_close_rx.changed() => {
                    if changed.is_err() || *reader_close_rx.borrow() {
                        disconnect_reason = WssDisconnectReason::ClientClosed;
                        break;
                    }
                    continue;
                }
                changed = reader_cancel_rx.changed() => {
                    if changed.is_err() || *reader_cancel_rx.borrow() {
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
                Err(e) => {
                    disconnect_reason =
                        WssDisconnectReason::TransportError(format!("读取 WSS 帧失败: {e}"));
                    break;
                }
            };

            match msg {
                Message::Text(txt) => {
                    let raw = txt.as_str().trim();
                    if raw.is_empty() {
                        continue;
                    }
                    let json_body = raw
                        .strip_prefix(zf_workbench::RPC_FRAME_PREFIX)
                        .unwrap_or(raw);
                    if let Ok(wire) = serde_json::from_str::<WireMessage>(json_body) {
                        match wire {
                            // 广播事件采用非阻塞投递，避免仅使用隧道桥而未消费事件流时阻塞主 WS 读循环与 4401 踢线处理
                            WireMessage::Event { .. } => {
                                let _ = inbound_tx.try_send(wire);
                            }
                            other => {
                                match deliver_inbound_non_event_wire(
                                    other,
                                    &inbound_tx,
                                    &mut reader_close_rx,
                                    &mut reader_cancel_rx,
                                    Duration::from_secs(INBOUND_RPC_DELIVERY_TIMEOUT_SECS),
                                )
                                .await
                                {
                                    InboundDeliveryOutcome::Delivered
                                    | InboundDeliveryOutcome::ReceiverDropped => {}
                                    InboundDeliveryOutcome::ClientClosed => {
                                        disconnect_reason = WssDisconnectReason::ClientClosed;
                                        break;
                                    }
                                    InboundDeliveryOutcome::Cancelled => break,
                                    InboundDeliveryOutcome::QueueCongested => {
                                        // 绝不静默丢弃 RPC Response 导致调用方永久挂起：主动断开会话以便上层快速报错/重连
                                        disconnect_reason = WssDisconnectReason::TransportError(
                                            "WSS 入站文本队列持续拥塞，无法投递关键 RPC 响应帧，已主动断开会话"
                                                .to_string(),
                                        );
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                Message::Binary(bytes) => {
                    let Ok(frame) = TunnelFrame::decode(bytes.as_ref()) else {
                        continue;
                    };
                    handle_inbound_tunnel_frame(
                        frame,
                        &reader_streams,
                        &reader_ctrl_tx,
                        &reader_cancel_tx,
                    )
                    .await;
                }
                Message::Ping(data) => {
                    let _ = reader_high_tx.try_send(HighPriorityClientMsg::Pong(data.to_vec()));
                }
                Message::Pong(_) => {}
                Message::Close(Some(frame)) => {
                    if is_revoked_close_frame(&frame) {
                        disconnect_reason = WssDisconnectReason::TokenRevoked(format!(
                            "{ERR_TOKEN_REVOKED}: 远端主机已撤销本设备的访问授权，请重新配对"
                        ));
                    } else {
                        disconnect_reason = WssDisconnectReason::ServerClosed {
                            code: Some(u16::from(frame.code)),
                            reason: frame.reason.to_string(),
                        };
                    }
                    break;
                }
                Message::Close(None) => {
                    disconnect_reason = WssDisconnectReason::ServerClosed {
                        code: None,
                        reason: String::new(),
                    };
                    break;
                }
                Message::Frame(_) => {}
            }
        }

        // 先落定断线原因，再关闭入站文本队列与全部隧道流，杜绝调用方看到 EOF 时断线原因尚未可见的竞态
        record_disconnect_reason(&reader_disconnect_tx, disconnect_reason);
        let _ = reader_cancel_tx.send(true);
        drop(inbound_tx);
        {
            let mut guard = reader_streams.lock().await;
            guard.clear();
        }
    });

    let tunnel_bridge = WssTunnelBridge {
        inner: Arc::new(WssTunnelBridgeInner {
            next_stream_id: AtomicU32::new(1),
            ctrl_tx,
            bin_tx,
            conn_cancel_tx,
            conn_cancel_rx: conn_cancel_rx.clone(),
            streams,
            _lifetime: Arc::clone(&lifetime),
        }),
    };

    let text_tx = WssTextSender {
        high_tx,
        disconnect_rx: disconnect_rx.clone(),
        _lifetime: Arc::clone(&lifetime),
    };
    let text_rx = WssTextReceiver {
        inbound_rx,
        disconnect_rx: disconnect_rx.clone(),
        _lifetime: Arc::clone(&lifetime),
    };
    let control = WssSessionControl {
        disconnect_rx,
        conn_cancel_rx,
        lifetime,
    };

    WssSessionHandle {
        connected_addr,
        protocol,
        host_info,
        text_tx,
        text_rx,
        tunnel_bridge,
        control,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InboundDeliveryOutcome {
    Delivered,
    ReceiverDropped,
    ClientClosed,
    Cancelled,
    QueueCongested,
}

/// 投递入站非 `Event` 关键文本帧（如 `Response` / `Pong` / `Ready`）：
/// - 优先零阻塞 `try_send`；
/// - 队列满时等待有界窗口，仍满则明确回报 `QueueCongested` 以断开会话，绝不静默丢弃导致 RPC 调用永久挂死。
async fn deliver_inbound_non_event_wire(
    wire: WireMessage,
    inbound_tx: &mpsc::Sender<WireMessage>,
    reader_close_rx: &mut watch::Receiver<bool>,
    reader_cancel_rx: &mut watch::Receiver<bool>,
    timeout: Duration,
) -> InboundDeliveryOutcome {
    match inbound_tx.try_send(wire) {
        Ok(()) => InboundDeliveryOutcome::Delivered,
        Err(mpsc::error::TrySendError::Closed(_)) => InboundDeliveryOutcome::ReceiverDropped,
        Err(mpsc::error::TrySendError::Full(pending)) => {
            if *reader_close_rx.borrow() {
                return InboundDeliveryOutcome::ClientClosed;
            }
            if *reader_cancel_rx.borrow() {
                return InboundDeliveryOutcome::Cancelled;
            }
            tokio::select! {
                biased;
                changed = reader_close_rx.changed() => {
                    if changed.is_err() || *reader_close_rx.borrow() {
                        InboundDeliveryOutcome::ClientClosed
                    } else {
                        InboundDeliveryOutcome::Cancelled
                    }
                }
                changed = reader_cancel_rx.changed() => {
                    if changed.is_err() || *reader_cancel_rx.borrow() {
                        InboundDeliveryOutcome::Cancelled
                    } else {
                        InboundDeliveryOutcome::Cancelled
                    }
                }
                res = tokio::time::timeout(timeout, inbound_tx.send(pending)) => match res {
                    Ok(Ok(())) => InboundDeliveryOutcome::Delivered,
                    Ok(Err(_)) => InboundDeliveryOutcome::ReceiverDropped,
                    Err(_) => InboundDeliveryOutcome::QueueCongested,
                }
            }
        }
    }
}

async fn handle_inbound_tunnel_frame(
    frame: TunnelFrame,
    streams: &Arc<AsyncMutex<HashMap<u32, ClientTunnelStreamSlot>>>,
    ctrl_tx: &mpsc::Sender<Vec<u8>>,
    conn_cancel_tx: &watch::Sender<bool>,
) {
    match frame {
        TunnelFrame::OpenOk { stream_id } => {
            let mut guard = streams.lock().await;
            if let Some(ClientTunnelStreamSlot::Opening { ready_tx }) = guard.remove(&stream_id) {
                let (inbound_tx, inbound_rx) =
                    mpsc::channel::<Vec<u8>>(CLIENT_TUNNEL_INBOUND_QUEUE_FRAMES);
                if ready_tx.send(Ok(inbound_rx)).is_ok() {
                    guard.insert(stream_id, ClientTunnelStreamSlot::Open { inbound_tx });
                } else {
                    // 等待打开的调用方已取消：通知服务端立即关闭该流防止泄漏
                    drop(guard);
                    let _ = ctrl_tx.try_send(TunnelFrame::Close { stream_id }.encode());
                }
            }
        }
        TunnelFrame::OpenErr { stream_id, message } => {
            let mut guard = streams.lock().await;
            if let Some(ClientTunnelStreamSlot::Opening { ready_tx }) = guard.remove(&stream_id) {
                let _ = ready_tx.send(Err(message));
            }
        }
        TunnelFrame::Data { stream_id, payload } => {
            let tx_opt = {
                let guard = streams.lock().await;
                guard.get(&stream_id).and_then(|slot| match slot {
                    ClientTunnelStreamSlot::Open { inbound_tx } => Some(inbound_tx.clone()),
                    ClientTunnelStreamSlot::Opening { .. } => None,
                })
            };
            if let Some(tx) = tx_opt {
                match tx.try_send(payload) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        // 单流 512 KiB 接收队列已满：立即无阻塞驱逐该慢流并发 Close，
                        // 避免多条慢流在串行 WS 读循环中线性累加阻塞，饿死 RPC / Ping / 4401 踢线。
                        streams.lock().await.remove(&stream_id);
                        if ctrl_tx
                            .try_send(TunnelFrame::Close { stream_id }.encode())
                            .is_err()
                        {
                            let _ = conn_cancel_tx.send(true);
                        }
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        streams.lock().await.remove(&stream_id);
                    }
                }
            }
        }
        TunnelFrame::Close { stream_id } => {
            let removed = streams.lock().await.remove(&stream_id);
            if let Some(ClientTunnelStreamSlot::Opening { ready_tx }) = removed {
                let _ = ready_tx.send(Err("远端在握手完成前关闭了隧道流".to_string()));
            }
        }
        TunnelFrame::Open { .. } | TunnelFrame::HalfClose { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use rustls_pki_types::pem::PemObject;
    use zf_workbench::remote_listener::{
        AccessScope, RemoteAccessConfigureInput, RemoteAccessStatusDto,
    };
    use zf_workbench::WorkbenchBackend;

    const SAMPLE_FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn sample_paired_host(
        instance_id: &str,
        spki: &str,
        device_id: &str,
        addrs: Vec<String>,
        url: Option<String>,
        last_reachable: Option<String>,
    ) -> HostRecord {
        let now = chrono::Utc::now().to_rfc3339();
        HostRecord {
            id: format!("pair:{instance_id}"),
            kind: HostKind::Paired,
            name: "测试被控主机".to_string(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: None,
            wsl_user: None,
            pair_instance_id: Some(instance_id.to_string()),
            pair_spki_sha256: Some(spki.to_string()),
            pair_device_id: Some(device_id.to_string()),
            pair_addrs: addrs,
            pair_url: url,
            last_reachable_addr: last_reachable,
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
        }
    }

    #[test]
    fn candidate_ordering_prioritizes_last_reachable_then_url_then_addrs_deduped() {
        let host = sample_paired_host(
            "inst-1",
            SAMPLE_FP,
            "dev-1",
            vec![
                "100.64.0.10:17860".into(),
                "192.168.1.20:17860".into(),
                "100.64.0.10:17860".into(),
                " [fd7a:115c:a1e0::1]:17860 ".into(),
            ],
            Some("wss://dev.example.com".into()),
            Some("192.168.1.20:17860".into()),
        );

        let ordered = build_session_candidates(&host);
        assert_eq!(
            ordered,
            vec![
                "192.168.1.20:17860",
                "wss://dev.example.com",
                "100.64.0.10:17860",
                "[fd7a:115c:a1e0::1]:17860",
            ]
        );

        // 配对 URI 候选排序：url 优先于 addrs 且去重
        let uri = PairingUri {
            version: 1,
            instance_id: "inst-1".into(),
            name: "Box".into(),
            spki_sha256: SAMPLE_FP.into(),
            code: "secret-code".into(),
            addrs: vec![
                "100.64.0.10:17860".into(),
                "192.168.1.20:17860".into(),
                "100.64.0.10:17860".into(),
            ],
            url: Some("wss://dev.example.com".into()),
        };
        assert_eq!(
            build_pair_candidates(&uri),
            vec![
                "wss://dev.example.com",
                "100.64.0.10:17860",
                "192.168.1.20:17860",
            ]
        );
    }

    #[test]
    fn endpoint_parser_distinguishes_webpki_url_vs_spki_direct_addrs() {
        let direct_v4 = parse_candidate_endpoint("127.0.0.1:17860", "/zf/v1/ws").unwrap();
        assert_eq!(direct_v4.mode, TlsVerifyMode::SpkiPinned);
        assert_eq!(direct_v4.tcp_host, "127.0.0.1");
        assert_eq!(direct_v4.tcp_port, 17860);
        assert_eq!(direct_v4.ws_uri, "wss://127.0.0.1:17860/zf/v1/ws");

        let direct_v6 = parse_candidate_endpoint("[::1]:17860", "/zf/v1/pair").unwrap();
        assert_eq!(direct_v6.mode, TlsVerifyMode::SpkiPinned);
        assert_eq!(direct_v6.tcp_host, "::1");
        assert_eq!(direct_v6.tcp_port, 17860);
        assert_eq!(direct_v6.ws_uri, "wss://[::1]:17860/zf/v1/pair");

        let proxy = parse_candidate_endpoint("wss://dev.example.com", "/zf/v1/ws").unwrap();
        assert_eq!(proxy.mode, TlsVerifyMode::WebPki);
        assert_eq!(proxy.tcp_host, "dev.example.com");
        assert_eq!(proxy.tcp_port, 443);
        assert_eq!(proxy.ws_uri, "wss://dev.example.com/zf/v1/ws");

        let proxy_sub =
            parse_candidate_endpoint("wss://dev.example.com:8443/proxy/", "/zf/v1/pair").unwrap();
        assert_eq!(proxy_sub.mode, TlsVerifyMode::WebPki);
        assert_eq!(proxy_sub.tcp_port, 8443);
        assert_eq!(proxy_sub.host_header, "dev.example.com:8443");
        assert_eq!(
            proxy_sub.ws_uri,
            "wss://dev.example.com:8443/proxy/zf/v1/pair"
        );

        // 拒绝明文 ws://、空 host 以及直连/反代中的非法 `@` 用户信息
        assert!(parse_candidate_endpoint("ws://127.0.0.1:17860", "/zf/v1/ws").is_err());
        assert!(parse_candidate_endpoint("wss://:8443", "/zf/v1/ws").is_err());
        assert!(parse_candidate_endpoint("user@127.0.0.1:17860", "/zf/v1/ws").is_err());
        assert!(parse_candidate_endpoint("wss://user@dev.example.com", "/zf/v1/ws").is_err());
    }

    #[test]
    fn spki_pinned_verifier_accepts_matching_cert_and_rejects_mismatch() {
        let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
        let params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
        let cert = params.self_signed(&key_pair).unwrap();
        let cert_der = CertificateDer::from(cert.der().as_ref().to_vec());
        let fp = extract_spki_sha256_from_cert_der(cert_der.as_ref()).unwrap();

        let verifier = SpkiPinnedVerifier::new(&fp).unwrap();
        let server_name = ServerName::try_from("localhost").unwrap();
        let now = UnixTime::now();
        assert!(verifier
            .verify_server_cert(&cert_der, &[], &server_name, &[], now)
            .is_ok());

        let wrong_fp = "f".repeat(64);
        let bad_verifier = SpkiPinnedVerifier::new(&wrong_fp).unwrap();
        let err = bad_verifier
            .verify_server_cert(&cert_der, &[], &server_name, &[], now)
            .unwrap_err();
        assert!(
            err.to_string().contains(ERR_SPKI_MISMATCH),
            "SPKI 错配必须返回 SPKI_MISMATCH: {err}"
        );

        // 校验器必须暴露真实的 ring 签名验证方案（含 ECDSA P-256）而非空集合
        let schemes = verifier.supported_verify_schemes();
        assert!(
            schemes.contains(&rustls::SignatureScheme::ECDSA_NISTP256_SHA256),
            "SpkiPinnedVerifier 必须支持 ECDSA_NISTP256_SHA256 握手签名验证"
        );
    }

    async fn boot_loopback_listener() -> (tempfile::TempDir, Arc<WorkbenchBackend>, RemoteAccessStatusDto)
    {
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
                host_name: Some("Task6-Test-Host".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(status.listening);
        (dir, backend, status)
    }

    #[tokio::test]
    async fn live_loopback_spki_mismatch_pair_rpc_and_token_revoked_4401() {
        let (_dir, backend, status) = boot_loopback_listener().await;
        let listen_port = status.active_port.unwrap();
        let spki = status.spki_sha256.clone().unwrap();

        let pairing_dto = backend
            .remote_listener
            .create_pairing(Some(300))
            .await
            .unwrap();
        let mut uri = PairingUri::parse(&pairing_dto.uri).unwrap();

        // 1. SPKI 错配必须立即被 SpkiPinnedVerifier 拦截，返回 SPKI_MISMATCH
        let mut bad_uri = uri.clone();
        bad_uri.spki_sha256 = "0".repeat(64);
        let spki_err = pair_with_remote(&bad_uri, "UnitTest-Client")
            .await
            .unwrap_err();
        assert!(
            spki_err.to_string().contains(ERR_SPKI_MISMATCH),
            "SPKI 错配必须返回 SPKI_MISMATCH，实际: {spki_err}"
        );

        // 2. 候选回退：前置一个不可达端口，真实地址排第二，验证按序回退成功配对
        uri.addrs
            .insert(0, "127.0.0.1:1".to_string());
        let (paired, connected_addr) = pair_with_remote(&uri, "UnitTest-Client").await.unwrap();
        assert_eq!(connected_addr, format!("127.0.0.1:{listen_port}"));
        assert_eq!(paired.instance_id, status.instance_id);
        assert!(!paired.device_id.is_empty());
        assert!(!paired.device_token.is_empty());
        // Debug 输出不得泄露明文 device_token
        assert!(!format!("{paired:?}").contains(&paired.device_token));

        // 3. 建立常规 /zf/v1/ws 会话并执行 RPC 往返
        let host = sample_paired_host(
            &status.instance_id,
            &spki,
            &paired.device_id,
            vec![format!("127.0.0.1:{listen_port}")],
            None,
            Some(connected_addr.clone()),
        );
        let mut session = connect_wss_session(&host, &paired.device_token)
            .await
            .unwrap();
        assert_eq!(session.connected_addr, connected_addr);
        assert_eq!(session.protocol, zf_workbench::PROTOCOL_VERSION);

        session
            .send_wire(WireMessage::Request {
                id: 77,
                method: "host_info".into(),
                params: serde_json::json!({}),
            })
            .await
            .unwrap();
        let mut got_resp = false;
        for _ in 0..8 {
            let msg = tokio::time::timeout(Duration::from_secs(5), session.recv_wire())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            if let WireMessage::Response {
                id: 77,
                ok: true,
                result: Some(val),
                ..
            } = msg
            {
                assert!(!val["os"].as_str().unwrap().is_empty());
                got_resp = true;
                break;
            }
        }
        assert!(got_resp, "WSS 会话应完成 host_info RPC 往返");

        // 4. 在线吊销设备：活跃会话立刻收到 4401 TOKEN_REVOKED 断开
        let mut disc_watch = session.disconnect_watch();
        let _ = backend
            .remote_listener
            .revoke_device(&paired.device_id)
            .await
            .unwrap();

        let revoked_err = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match session.recv_wire().await {
                    Ok(Some(_)) => continue,
                    Ok(None) => panic!("被吊销会话不应静默返回 Ok(None)"),
                    Err(e) => return e,
                }
            }
        })
        .await
        .expect("活跃会话应在 5 秒内感知 4401 踢线");
        assert!(
            revoked_err.to_string().contains(ERR_TOKEN_REVOKED),
            "在线吊销必须透出 TOKEN_REVOKED，实际: {revoked_err}"
        );
        let watched = disc_watch.borrow_and_update().clone();
        assert!(
            watched.as_ref().is_some_and(WssDisconnectReason::is_token_revoked),
            "disconnect_watch 必须记录 TokenRevoked，实际: {watched:?}"
        );

        // 5. 离线后再用已吊销令牌重连 /zf/v1/ws，握手阶段立刻返回 TOKEN_REVOKED
        let reconnect_err = connect_wss_session(&host, &paired.device_token)
            .await
            .unwrap_err();
        assert!(
            reconnect_err.to_string().contains(ERR_TOKEN_REVOKED),
            "已吊销设备重连必须立即返回 TOKEN_REVOKED，实际: {reconnect_err}"
        );

        // 6. 错令牌返回 AUTH_FAILED
        let auth_err = connect_wss_session(&host, "invalid-token-xyz")
            .await
            .unwrap_err();
        assert!(
            auth_err.to_string().contains(ERR_AUTH_FAILED),
            "错误设备令牌必须返回 AUTH_FAILED，实际: {auth_err}"
        );

        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn webpki_url_mode_enforces_instance_id_verification() {
        let (dir, backend, status) = boot_loopback_listener().await;
        let listen_port = status.active_port.unwrap();
        let spki = status.spki_sha256.clone().unwrap();

        // 从服务端落盘的自签证书构造仅用于测试的信任根，模拟受信任 CA 签发的反代 wss:// 域名证书
        let cert_pem = fs::read_to_string(dir.path().join("zf_home/tls/server.crt")).unwrap();
        let cert_der = CertificateDer::from_pem_slice(cert_pem.as_bytes()).unwrap();
        let mut custom_roots = rustls::RootCertStore::empty();
        custom_roots.add(cert_der).unwrap();
        let test_webpki_connector = build_root_store_tls_connector(Arc::new(custom_roots)).unwrap();

        let pairing_dto = backend
            .remote_listener
            .create_pairing(Some(300))
            .await
            .unwrap();
        let mut uri = PairingUri::parse(&pairing_dto.uri).unwrap();
        uri.url = Some(format!("wss://localhost:{listen_port}"));
        uri.addrs.clear();

        // 配对阶段若 instance_id 错配必须被 INSTANCE_MISMATCH 阻断
        let mut wrong_pair_uri = uri.clone();
        wrong_pair_uri.instance_id = "00000000-0000-0000-0000-000000000000".into();
        let pair_mismatch_err = pair_with_remote_with_webpki_connector(
            &wrong_pair_uri,
            "Proxy-Client",
            test_webpki_connector.clone(),
        )
        .await
        .unwrap_err();
        assert!(
            pair_mismatch_err.to_string().contains(ERR_INSTANCE_MISMATCH),
            "配对阶段 instance_id 错配必须返回 INSTANCE_MISMATCH: {pair_mismatch_err}"
        );

        // 重新签发有效配对码后通过反代 url 成功配对
        let pairing_dto2 = backend
            .remote_listener
            .create_pairing(Some(300))
            .await
            .unwrap();
        let mut uri2 = PairingUri::parse(&pairing_dto2.uri).unwrap();
        uri2.url = Some(format!("wss://localhost:{listen_port}"));
        uri2.addrs.clear();
        let (paired, connected_url) = pair_with_remote_with_webpki_connector(
            &uri2,
            "Proxy-Client",
            test_webpki_connector.clone(),
        )
        .await
        .unwrap();
        assert_eq!(connected_url, format!("wss://localhost:{listen_port}"));

        // 常规会话走反代 url：预期 instance_id 一致时连接成功
        let ok_host = sample_paired_host(
            &status.instance_id,
            &spki,
            &paired.device_id,
            Vec::new(),
            Some(format!("wss://localhost:{listen_port}")),
            None,
        );
        let session = connect_wss_session_with_webpki_connector(
            &ok_host,
            &paired.device_token,
            test_webpki_connector.clone(),
        )
        .await
        .unwrap();
        assert_eq!(session.connected_addr, format!("wss://localhost:{listen_port}"));
        session.close();

        // 常规会话走反代 url：预期 instance_id 不匹配时必须立即报 INSTANCE_MISMATCH
        let bad_host = sample_paired_host(
            "wrong-instance-id",
            &spki,
            &paired.device_id,
            Vec::new(),
            Some(format!("wss://localhost:{listen_port}")),
            None,
        );
        let sess_mismatch_err = connect_wss_session_with_webpki_connector(
            &bad_host,
            &paired.device_token,
            test_webpki_connector,
        )
        .await
        .unwrap_err();
        assert!(
            sess_mismatch_err.to_string().contains(ERR_INSTANCE_MISMATCH),
            "反代会话 instance_id 错配必须返回 INSTANCE_MISMATCH: {sess_mismatch_err}"
        );

        backend.shutdown_shared().await;
    }

    #[tokio::test]
    async fn webpki_missing_instance_id_fails_closed_for_pair_and_session() {
        // 1. pair_with_remote 在 instance_id 为空或纯空白时立即 fail-closed 返回 INSTANCE_MISMATCH
        let empty_id_uri = PairingUri {
            version: 1,
            instance_id: "   ".into(),
            name: "NoId".into(),
            spki_sha256: SAMPLE_FP.into(),
            code: "pair-secret".into(),
            addrs: vec!["127.0.0.1:17860".into()],
            url: Some("wss://dev.example.com".into()),
        };
        let pair_err = pair_with_remote(&empty_id_uri, "Client").await.unwrap_err();
        assert!(
            pair_err.to_string().contains(ERR_INSTANCE_MISMATCH),
            "配对链接缺少 instance_id 必须 fail-closed 返回 INSTANCE_MISMATCH: {pair_err}"
        );

        // 2. connect_wss_session 在 WebPKI 模式下缺少 pair_instance_id（None 或空白）必须立即 fail-closed 拒绝连接
        let mut missing_id_host = sample_paired_host(
            "placeholder",
            SAMPLE_FP,
            "dev-1",
            Vec::new(),
            Some("wss://localhost:17860".into()),
            None,
        );
        missing_id_host.pair_instance_id = None;
        let none_err = connect_wss_session(&missing_id_host, "tok-123")
            .await
            .unwrap_err();
        assert!(
            none_err.to_string().contains(ERR_INSTANCE_MISMATCH),
            "WebPKI 模式缺失 pair_instance_id(None) 必须 fail-closed: {none_err}"
        );

        missing_id_host.pair_instance_id = Some("   ".into());
        let blank_err = connect_wss_session(&missing_id_host, "tok-123")
            .await
            .unwrap_err();
        assert!(
            blank_err.to_string().contains(ERR_INSTANCE_MISMATCH),
            "WebPKI 模式空白 pair_instance_id 必须 fail-closed: {blank_err}"
        );
    }

    #[tokio::test]
    async fn slow_tunnel_stream_evicted_nonblocking_and_full_rpc_queue_fails_cleanly() {
        // 1. 验证单条慢隧道流队列满载（16 帧 = 512 KiB）后，第 17 帧立即无阻塞驱逐并发 Close
        let streams: Arc<AsyncMutex<HashMap<u32, ClientTunnelStreamSlot>>> =
            Arc::new(AsyncMutex::new(HashMap::new()));
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Vec<u8>>(8);
        let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);

        let (ready_tx, ready_rx) = oneshot::channel();
        streams
            .lock()
            .await
            .insert(42, ClientTunnelStreamSlot::Opening { ready_tx });

        handle_inbound_tunnel_frame(
            TunnelFrame::OpenOk { stream_id: 42 },
            &streams,
            &ctrl_tx,
            &conn_cancel_tx,
        )
        .await;
        let _slow_rx = ready_rx.await.unwrap().unwrap();

        // 连续灌入 16 帧填满该慢流缓冲队列（不消费 _slow_rx）
        for _ in 0..CLIENT_TUNNEL_INBOUND_QUEUE_FRAMES {
            handle_inbound_tunnel_frame(
                TunnelFrame::Data {
                    stream_id: 42,
                    payload: vec![7u8; 64],
                },
                &streams,
                &ctrl_tx,
                &conn_cancel_tx,
            )
            .await;
        }
        assert!(streams.lock().await.contains_key(&42));

        // 第 17 帧必须零等待立即驱逐慢流并发出 Close（耗时远小于 50ms，绝无 200ms 阻塞）
        let started = std::time::Instant::now();
        handle_inbound_tunnel_frame(
            TunnelFrame::Data {
                stream_id: 42,
                payload: vec![9u8; 64],
            },
            &streams,
            &ctrl_tx,
            &conn_cancel_tx,
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "慢流满载驱逐必须非阻塞完成，实际耗时 {:?}",
            started.elapsed()
        );
        assert!(!streams.lock().await.contains_key(&42));
        let ctrl_frame = TunnelFrame::decode(&ctrl_rx.try_recv().unwrap()).unwrap();
        assert_eq!(ctrl_frame, TunnelFrame::Close { stream_id: 42 });
        assert!(!*conn_cancel_rx.borrow());

        // 2. 验证入站非 Event 关键文本帧队列满载时不会静默丢帧，而是明确返回 QueueCongested 触发会话断开
        let (inbound_tx, _inbound_rx) = mpsc::channel::<WireMessage>(1);
        inbound_tx
            .try_send(WireMessage::Pong { id: 1 })
            .unwrap();
        let (_close_tx, mut close_rx) = watch::channel(false);
        let (_cancel_tx, mut cancel_rx) = watch::channel(false);

        let outcome = deliver_inbound_non_event_wire(
            WireMessage::Response {
                id: 99,
                ok: true,
                result: Some(serde_json::json!({})),
                error: None,
            },
            &inbound_tx,
            &mut close_rx,
            &mut cancel_rx,
            Duration::from_millis(30),
        )
        .await;
        assert_eq!(
            outcome,
            InboundDeliveryOutcome::QueueCongested,
            "RPC Response 队列持续满载时必须返回 QueueCongested 断开会话，绝不可静默丢弃"
        );
    }
}

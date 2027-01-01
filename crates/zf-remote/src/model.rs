//! 统一远程主机模型、配对链接编解码、连接状态机与端口转发 DTO。

use std::collections::HashSet;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV6};
use std::str::FromStr;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_workbench::daemon::DaemonStatusDto;
use zf_workbench::HostInfoDto;

use crate::discovery::{SshConfigHost, WslDistroInfo};

/// 本机宿主固定标识。
pub const LOCAL_HOST_ID: &str = "local";

/// 当前支持的 `zf://pair` 配对链接协议版本。
pub const PAIRING_URI_VERSION: u32 = 1;

/// 远程主机接入类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostKind {
    Local,
    Ssh,
    Wsl,
    Paired,
}

fn default_true() -> bool {
    true
}

/// 单条端口转发规则（持久化于 `HostRecord.port_forwards`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForwardRule {
    /// 转发规则唯一 ID。
    pub id: String,
    /// 远端回环目标端口。
    pub remote_port: u16,
    /// 本地监听端口（`0` 表示由系统自动分配空闲端口）。
    pub local_port: u16,
    /// 可选备注名称。
    #[serde(default)]
    pub label: Option<String>,
    /// 主机重连后是否自动恢复该转发。
    #[serde(default = "default_true")]
    pub auto_restore: bool,
    /// 创建时间（RFC3339）。
    #[serde(default)]
    pub created_at: Option<String>,
}

/// 活跃端口转发通道运行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortForwardStatus {
    Pending,
    Active,
    Reconnecting,
    Stopped,
    Error,
}

/// 统一持久化于 `~/.zeroflow/hosts.json` 的主机记录（严禁保存明文设备令牌）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostRecord {
    /// 稳定主机标识（如 `ssh:prod-dev`、`wsl:Ubuntu-24.04`、`pair:<instance_id>`）。
    pub id: String,
    /// 主机接入类型。
    pub kind: HostKind,
    /// 界面展示名称。
    pub name: String,
    // SSH 连接字段
    #[serde(default)]
    pub ssh_host: Option<String>,
    #[serde(default)]
    pub ssh_user: Option<String>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    #[serde(default)]
    pub ssh_identity_file: Option<String>,
    #[serde(default)]
    pub ssh_proxy_jump: Option<String>,
    #[serde(default)]
    pub ssh_extra_args: Vec<String>,
    // WSL 连接字段
    #[serde(default)]
    pub wsl_distro: Option<String>,
    #[serde(default)]
    pub wsl_user: Option<String>,
    // WSS 配对主机字段
    #[serde(default)]
    pub pair_instance_id: Option<String>,
    #[serde(default)]
    pub pair_spki_sha256: Option<String>,
    #[serde(default)]
    pub pair_device_id: Option<String>,
    #[serde(default)]
    pub pair_addrs: Vec<String>,
    #[serde(default)]
    pub pair_url: Option<String>,
    #[serde(default)]
    pub last_reachable_addr: Option<String>,
    /// 仅存不透明保险箱引用（`vault:remote:pair:<host_id>:token`），绝不落盘明文令牌。
    #[serde(default)]
    pub credential_ref: Option<String>,
    // 部署与运行目录覆盖项
    #[serde(default)]
    pub remote_binary_path: Option<String>,
    #[serde(default)]
    pub local_server_binary: Option<String>,
    #[serde(default)]
    pub remote_data_dir: Option<String>,
    #[serde(default)]
    pub default_workspace_path: Option<String>,
    #[serde(default)]
    pub bootstrap_command: Option<String>,
    // 端口转发规则
    #[serde(default)]
    pub port_forwards: Vec<PortForwardRule>,
    // 时间戳
    #[serde(default)]
    pub last_connected_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl HostRecord {
    /// 生成便于列表、标题栏与日志展示的可读地址文本。
    pub fn display_address(&self) -> String {
        match self.kind {
            HostKind::Local => "本机".to_string(),
            HostKind::Ssh => {
                let host = self.ssh_host.as_deref().unwrap_or(&self.name);
                let user_prefix = self
                    .ssh_user
                    .as_deref()
                    .filter(|u| !u.trim().is_empty())
                    .map(|u| format!("{u}@"))
                    .unwrap_or_default();
                let port_suffix = self
                    .ssh_port
                    .filter(|&p| p != 22)
                    .map(|p| format!(":{p}"))
                    .unwrap_or_default();
                format!("{user_prefix}{host}{port_suffix}")
            }
            HostKind::Wsl => {
                let distro = self.wsl_distro.as_deref().unwrap_or(&self.name);
                match self.wsl_user.as_deref().filter(|u| !u.trim().is_empty()) {
                    Some(u) => format!("{u}@{distro} (WSL)"),
                    None => format!("{distro} (WSL)"),
                }
            }
            HostKind::Paired => self
                .last_reachable_addr
                .as_deref()
                .or(self.pair_url.as_deref())
                .or_else(|| self.pair_addrs.first().map(String::as_str))
                .or(self.pair_instance_id.as_deref())
                .unwrap_or(&self.name)
                .to_string(),
        }
    }

    /// 构造临时的 SSH 远程主机记录（自动剥离可能已带有的 `ssh:` 前缀，供 CLI 直连等未入库场景使用）。
    pub fn new_ssh_ad_hoc(name: &str, ssh_host: &str) -> Self {
        let now = Utc::now().to_rfc3339();
        let raw_host = ssh_host.trim();
        let host_trimmed = if raw_host
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("ssh:"))
        {
            raw_host[4..].trim()
        } else {
            raw_host
        };
        let raw_name = name.trim();
        let name_trimmed = if raw_name
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("ssh:"))
        {
            raw_name[4..].trim()
        } else {
            raw_name
        };
        Self {
            id: format!("ssh:{}", host_trimmed.to_lowercase()),
            kind: HostKind::Ssh,
            name: if name_trimmed.is_empty() {
                host_trimmed.to_string()
            } else {
                name_trimmed.to_string()
            },
            ssh_host: Some(host_trimmed.to_string()),
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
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
        }
    }

    /// 构造临时的 WSL 远程主机记录（自动剥离可能已带有的 `wsl:` 前缀，供 CLI 直连等未入库场景使用）。
    pub fn new_wsl_ad_hoc(distro: &str) -> Self {
        let now = Utc::now().to_rfc3339();
        let raw = distro.trim();
        let clean = if raw
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("wsl:"))
        {
            raw[4..].trim()
        } else {
            raw
        };
        Self {
            id: format!("wsl:{clean}"),
            kind: HostKind::Wsl,
            name: clean.to_string(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: Some(clean.to_string()),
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
        }
    }

    /// 构造用于测试与示例的最小 SSH 主机记录。
    pub fn sample_ssh(name: &str, ssh_host: &str) -> Self {
        Self::new_ssh_ad_hoc(name, ssh_host)
    }
}

/// 保存或更新 SSH / WSL 主机配置时的入参。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfigInput {
    #[serde(default)]
    pub id: Option<String>,
    pub kind: HostKind,
    pub name: String,
    #[serde(default)]
    pub ssh_host: Option<String>,
    #[serde(default)]
    pub ssh_user: Option<String>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    #[serde(default)]
    pub ssh_identity_file: Option<String>,
    #[serde(default)]
    pub ssh_proxy_jump: Option<String>,
    #[serde(default)]
    pub ssh_extra_args: Vec<String>,
    #[serde(default)]
    pub wsl_distro: Option<String>,
    #[serde(default)]
    pub wsl_user: Option<String>,
    #[serde(default)]
    pub remote_binary_path: Option<String>,
    #[serde(default)]
    pub local_server_binary: Option<String>,
    #[serde(default)]
    pub remote_data_dir: Option<String>,
    #[serde(default)]
    pub default_workspace_path: Option<String>,
    #[serde(default)]
    pub bootstrap_command: Option<String>,
    /// 为 `None` 时保留既有端口转发规则，为 `Some` 时整体替换。
    #[serde(default)]
    pub port_forwards: Option<Vec<PortForwardRule>>,
}

/// `zf://pair?v=1&id=...&name=...&fp=...&code=...&addrs=...[&url=...]` 配对链接结构。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingUri {
    pub version: u32,
    pub instance_id: String,
    pub name: String,
    pub spki_sha256: String,
    pub code: String,
    pub addrs: Vec<String>,
    #[serde(default)]
    pub url: Option<String>,
}

impl fmt::Debug for PairingUri {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairingUri")
            .field("version", &self.version)
            .field("instance_id", &self.instance_id)
            .field("name", &self.name)
            .field("spki_sha256", &self.spki_sha256)
            .field("code", &"***")
            .field("addrs", &self.addrs)
            .field("url", &self.url)
            .finish()
    }
}

impl PairingUri {
    /// 解析并严格校验 `zf://pair?...` 配对链接。
    ///
    /// 与 `zf-workbench::remote_listener::build_pairing_uri` 的编码格式完全对齐，
    /// 兼容 IPv4、方括号包裹的 IPv6（`[addr]:port`）及反代 `wss://` 地址。
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let rest = trimmed
            .strip_prefix("zf://pair?")
            .ok_or_else(|| "配对链接协议非法，必须以 zf://pair? 开头".to_string())?;
        if rest.contains('#') {
            return Err("配对链接不能包含未编码的片段标识符（#）".to_string());
        }

        let mut seen_keys = HashSet::new();
        let mut version: Option<u32> = None;
        let mut instance_id: Option<String> = None;
        let mut name: Option<String> = None;
        let mut spki_sha256: Option<String> = None;
        let mut code: Option<String> = None;
        let mut addrs_raw: Option<String> = None;
        let mut url: Option<String> = None;

        for pair in rest.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k_raw, v_raw) = pair
                .split_once('=')
                .ok_or_else(|| format!("配对链接参数格式不合法: `{pair}`"))?;
            let key = percent_decode_query_value(k_raw)?;
            if !seen_keys.insert(key.clone()) {
                return Err(format!("配对链接存在重复参数: `{key}`"));
            }
            let val = percent_decode_query_value(v_raw)?;
            match key.as_str() {
                "v" => {
                    let parsed = val
                        .trim()
                        .parse::<u32>()
                        .map_err(|_| format!("配对链接版本号非法: `{val}`"))?;
                    version = Some(parsed);
                }
                "id" => instance_id = Some(val),
                "name" => name = Some(val),
                "fp" => spki_sha256 = Some(val),
                "code" => code = Some(val),
                "addrs" => addrs_raw = Some(val),
                "url" => {
                    // 先检查控制字符再 trim，防止 %0A / %0D 等被静默剥离
                    if val.chars().any(char::is_control) {
                        return Err("配对链接中的反代地址（url）不能包含控制字符".to_string());
                    }
                    let u = val.trim().to_string();
                    if !u.is_empty() {
                        url = Some(u);
                    }
                }
                _ => {
                    // 忽略未知扩展参数以保持向后兼容
                }
            }
        }

        let version = version.unwrap_or(PAIRING_URI_VERSION);
        if version != PAIRING_URI_VERSION {
            return Err(format!("不支持的配对链接协议版本: v={version}"));
        }

        let raw_instance_id = instance_id.ok_or_else(|| "配对链接缺少实例 ID（id）".to_string())?;
        if raw_instance_id.chars().any(char::is_control) {
            return Err("配对链接中的实例 ID（id）不能包含控制字符".to_string());
        }
        let instance_id = raw_instance_id.trim().to_string();
        if instance_id.is_empty() {
            return Err("配对链接缺少实例 ID（id）".to_string());
        }

        let fp = spki_sha256
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "配对链接缺少证书 SPKI 指纹（fp）".to_string())?;
        if fp.len() != 64 || !fp.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("配对链接中的证书 SPKI 指纹（fp）必须是 64 位十六进制 SHA-256".to_string());
        }

        let raw_code = code.ok_or_else(|| "配对链接缺少一次性配对码（code）".to_string())?;
        if raw_code.chars().any(char::is_control) {
            return Err("配对链接中的配对码（code）不能包含控制字符".to_string());
        }
        let code = raw_code.trim().to_string();
        if code.is_empty() {
            return Err("配对链接缺少一次性配对码（code）".to_string());
        }

        let name = name
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| instance_id.clone());

        let mut addrs = Vec::new();
        if let Some(raw_list) = addrs_raw {
            for item in raw_list.split(',') {
                let addr = item.trim();
                if addr.is_empty() {
                    continue;
                }
                validate_pair_addr(addr)?;
                addrs.push(addr.to_string());
            }
        }

        if let Some(ref u) = url {
            if !u.starts_with("wss://") {
                return Err("配对链接中的反代地址（url）必须以 wss:// 开头".to_string());
            }
            if u.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err("配对链接中的反代地址（url）不能包含空白或控制字符".to_string());
            }
            let after_scheme = &u["wss://".len()..];
            let authority = after_scheme
                .split(['/', '?', '#'])
                .next()
                .unwrap_or_default();
            if authority.is_empty() {
                return Err("配对链接中的反代地址（url）缺少主机名".to_string());
            }
        }

        if addrs.is_empty() && url.is_none() {
            return Err("配对链接必须至少包含一个直连地址（addrs）或反代地址（url）".to_string());
        }

        Ok(Self {
            version,
            instance_id,
            name,
            spki_sha256: fp,
            code,
            addrs,
            url,
        })
    }

    /// 序列化回与服务端 `build_pairing_uri` 完全兼容的 `zf://pair?...` 字符串。
    pub fn to_uri(&self) -> String {
        let mut uri = format!(
            "zf://pair?v={}&id={}&name={}&fp={}&code={}&addrs={}",
            self.version,
            percent_encode_query_value(&self.instance_id),
            percent_encode_query_value(&self.name),
            self.spki_sha256.to_ascii_lowercase(),
            percent_encode_query_value(&self.code),
            self.addrs.join(","),
        );
        if let Some(url) = self.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            uri.push_str("&url=");
            uri.push_str(&percent_encode_query_value(url));
        }
        uri
    }

    /// 返回按连接优先级排列的候选端点（反代 `url` 优先，其次直连 `addrs`）。
    pub fn candidate_endpoints(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.addrs.len() + usize::from(self.url.is_some()));
        if let Some(url) = self.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            out.push(url.to_string());
        }
        out.extend(self.addrs.iter().cloned());
        out
    }
}

/// 标准 RFC 3986 URL query 值百分号编码（与服务端 `remote_listener::percent_encode_query_value` 对齐）。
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

/// 严格百分号解码（不将 `+` 误转为空格，避免破坏含 `+` 的主机名或令牌）。
fn percent_decode_query_value(raw: &str) -> Result<String, String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(format!("配对链接百分号编码截断: `{raw}`"));
            }
            let hi = from_hex_digit(bytes[i + 1])
                .ok_or_else(|| format!("配对链接百分号编码包含非法字符: `{raw}`"))?;
            let lo = from_hex_digit(bytes[i + 2])
                .ok_or_else(|| format!("配对链接百分号编码包含非法字符: `{raw}`"))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| format!("配对链接参数不是合法 UTF-8: `{raw}`"))
}

fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 严格校验端口号字符串：必须为无前导零纯 ASCII 数字且位于 `1..=65535`。
fn parse_strict_port(port_str: &str, addr: &str) -> Result<u16, String> {
    if port_str.is_empty()
        || !port_str.bytes().all(|b| b.is_ascii_digit())
        || port_str.starts_with('0')
    {
        return Err(format!("配对地址端口格式不合法: `{addr}`"));
    }
    let port = port_str
        .parse::<u16>()
        .map_err(|_| format!("配对地址端口超出范围: `{addr}`"))?;
    if port == 0 {
        return Err(format!("配对地址端口不能为 0: `{addr}`"));
    }
    Ok(port)
}

/// 严格校验 ASCII 主机名（RFC 1123 子集，拒绝任何 URL/查询分隔符与非法标签）。
fn is_valid_ascii_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.iter().all(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit())) {
        // 纯数字点分地址必须通过 IPv4 解析，拦截 999.999.999.999 等伪地址
        return Ipv4Addr::from_str(host).is_ok();
    }
    labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// 校验单个 `addrs` 条目：严格支持 `IPv4:port`、`[IPv6]:port` 与 ASCII `hostname:port`。
fn validate_pair_addr(addr: &str) -> Result<(), String> {
    if addr.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("配对地址不能包含空白或控制字符: `{addr}`"));
    }
    if addr.starts_with('[') {
        let Some((_host_part, port_str)) = addr.rsplit_once("]:") else {
            return Err(format!("IPv6 配对地址格式不合法（应为 [addr]:port）: `{addr}`"));
        };
        parse_strict_port(port_str, addr)?;
        let sock = SocketAddrV6::from_str(addr)
            .map_err(|_| format!("IPv6 配对地址字面量不合法: `{addr}`"))?;
        if sock.port() == 0 {
            return Err(format!("配对地址端口不能为 0: `{addr}`"));
        }
        return Ok(());
    }
    let (host, port_str) = addr
        .rsplit_once(':')
        .ok_or_else(|| format!("配对地址缺少端口: `{addr}`"))?;
    if host.is_empty() || host.contains(':') {
        return Err(format!("配对地址格式不合法（IPv6 请使用 [addr]:port）: `{addr}`"));
    }
    parse_strict_port(port_str, addr)?;
    if Ipv4Addr::from_str(host).is_ok() || is_valid_ascii_hostname(host) {
        return Ok(());
    }
    // 兜底保留标准 SocketAddr 检查以兼容极端合法格式
    if let Ok(SocketAddr::V4(_)) = SocketAddr::from_str(addr) {
        return Ok(());
    }
    Err(format!("配对地址主机名不合法: `{addr}`"))
}

/// 远程主机连接状态机阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostConnectionPhase {
    Disconnected,
    Connecting,
    Probing,
    Deploying,
    Attaching,
    Connected,
    Reconnecting,
    Error,
}

/// 单台主机的实时连接状态快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostStatusSnapshot {
    pub host_id: String,
    pub phase: HostConnectionPhase,
    pub message: String,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub recoverable: bool,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub next_retry_ms: Option<u64>,
    #[serde(default)]
    pub detected_os: Option<String>,
    #[serde(default)]
    pub detected_arch: Option<String>,
    #[serde(default)]
    pub checked_paths: Vec<String>,
    #[serde(default)]
    pub expected_local_binary_path: Option<String>,
    #[serde(default)]
    pub remote_binary_used: Option<String>,
    #[serde(default)]
    pub remote_has_cargo: bool,
    #[serde(default)]
    pub remote_has_curl: bool,
    #[serde(default)]
    pub can_auto_install_rust: bool,
    #[serde(default)]
    pub upgrade_available: bool,
    #[serde(default)]
    pub remote_protocol: Option<u32>,
    #[serde(default)]
    pub remote_version: Option<String>,
    #[serde(default)]
    pub host_info: Option<HostInfoDto>,
    #[serde(default)]
    pub daemon_status: Option<DaemonStatusDto>,
    #[serde(default)]
    pub logs: Vec<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

impl HostStatusSnapshot {
    /// 构造本机宿主始终就绪的状态快照。
    pub fn local_connected(host_info: HostInfoDto, daemon_status: Option<DaemonStatusDto>) -> Self {
        Self {
            host_id: LOCAL_HOST_ID.to_string(),
            phase: HostConnectionPhase::Connected,
            message: "本地工作台就绪".to_string(),
            error_code: None,
            recoverable: false,
            attempt: 0,
            next_retry_ms: None,
            detected_os: Some(host_info.os.clone()),
            detected_arch: Some(host_info.arch.clone()),
            checked_paths: Vec::new(),
            expected_local_binary_path: None,
            remote_binary_used: None,
            remote_has_cargo: false,
            remote_has_curl: false,
            can_auto_install_rust: false,
            upgrade_available: false,
            remote_protocol: daemon_status.as_ref().map(|d| d.protocol),
            remote_version: Some(host_info.zf_version.clone()),
            host_info: Some(host_info),
            daemon_status,
            logs: Vec::new(),
            updated_at: Some(Utc::now().to_rfc3339()),
        }
    }

    /// 构造指定主机的默认未连接状态快照。
    pub fn disconnected(host_id: &str) -> Self {
        Self {
            host_id: host_id.to_string(),
            phase: HostConnectionPhase::Disconnected,
            message: "未连接".to_string(),
            error_code: None,
            recoverable: true,
            attempt: 0,
            next_retry_ms: None,
            detected_os: None,
            detected_arch: None,
            checked_paths: Vec::new(),
            expected_local_binary_path: None,
            remote_binary_used: None,
            remote_has_cargo: false,
            remote_has_curl: false,
            can_auto_install_rust: false,
            upgrade_available: false,
            remote_protocol: None,
            remote_version: None,
            host_info: None,
            daemon_status: None,
            logs: Vec::new(),
            updated_at: Some(Utc::now().to_rfc3339()),
        }
    }
}

/// 远端环境与 `zf serve --info` 探活结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteProbeResult {
    pub reachable: bool,
    #[serde(default)]
    pub os: Option<String>,
    #[serde(default)]
    pub arch: Option<String>,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub home_dir: Option<String>,
    #[serde(default)]
    pub zf_binary: Option<String>,
    #[serde(default)]
    pub zf_version: Option<String>,
    #[serde(default)]
    pub zf_protocol: Option<u32>,
    #[serde(default)]
    pub zf_build_id: Option<String>,
    #[serde(default)]
    pub supports_attach: bool,
    #[serde(default)]
    pub daemon_running: bool,
    #[serde(default)]
    pub daemon_pid: Option<u32>,
    #[serde(default)]
    pub has_prev_backup: bool,
    #[serde(default)]
    pub local_deploy_candidate: Option<String>,
    pub message: String,
    #[serde(default)]
    pub logs: Vec<String>,
}

/// 主机管理面板所需的完整主机清单、状态与自动发现结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostInventoryDto {
    pub hosts: Vec<HostRecord>,
    pub statuses: Vec<HostStatusSnapshot>,
    pub ssh_config_hosts: Vec<SshConfigHost>,
    pub wsl_distros: Vec<WslDistroInfo>,
    pub wsl_supported: bool,
    pub local_remote_bins_dir: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn pairing_uri_roundtrip_with_multiple_addrs_ipv6_url_and_special_name() {
        let original = PairingUri {
            version: 1,
            instance_id: "0194b1d2-0000-7000-8000-000000000001".to_string(),
            name: "研发主机 A+B & Lab/测试#1".to_string(),
            spki_sha256: SAMPLE_FP.to_string(),
            code: "secret_token+abc/def==".to_string(),
            addrs: vec![
                "100.64.0.12:17860".to_string(),
                "192.168.1.25:17860".to_string(),
                "[fd7a:115c:a1e0::1]:17860".to_string(),
            ],
            url: Some("wss://dev.example.com/zf?node=1".to_string()),
        };

        let uri = original.to_uri();
        assert!(uri.starts_with("zf://pair?v=1&id="));
        assert!(uri.contains("addrs=100.64.0.12:17860,192.168.1.25:17860,[fd7a:115c:a1e0::1]:17860"));
        assert!(uri.contains("&url=wss%3A%2F%2Fdev.example.com%2Fzf%3Fnode%3D1"));

        let parsed = PairingUri::parse(&uri).expect("应能无损解析构造出的配对链接");
        assert_eq!(parsed, original);
        assert_eq!(
            parsed.candidate_endpoints(),
            vec![
                "wss://dev.example.com/zf?node=1".to_string(),
                "100.64.0.12:17860".to_string(),
                "192.168.1.25:17860".to_string(),
                "[fd7a:115c:a1e0::1]:17860".to_string(),
            ]
        );

        // Debug 输出必须脱敏配对码
        let debug_text = format!("{parsed:?}");
        assert!(!debug_text.contains(&original.code));
        assert!(debug_text.contains("***"));
    }

    #[test]
    fn pairing_uri_accepts_percent_encoded_addrs_and_uppercase_fp() {
        let fp_upper = SAMPLE_FP.to_ascii_uppercase();
        let uri = format!(
            "zf://pair?v=1&id=inst-1&name=Node%201&fp={fp_upper}&code=abc123&addrs=10.0.0.1%3A17860%2C%5B%3A%3A1%5D%3A17860"
        );
        let parsed = PairingUri::parse(&uri).unwrap();
        assert_eq!(parsed.spki_sha256, SAMPLE_FP);
        assert_eq!(parsed.name, "Node 1");
        assert_eq!(parsed.addrs, vec!["10.0.0.1:17860", "[::1]:17860"]);
        assert_eq!(parsed.url, None);
    }

    #[test]
    fn pairing_uri_rejects_invalid_scheme_version_fp_and_addrs() {
        let cases = [
            // 非法 scheme
            format!("https://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:17860"),
            format!("zf://connect?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:17860"),
            // 非法协议版本
            format!("zf://pair?v=2&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:17860"),
            // 非法指纹
            "zf://pair?v=1&id=1&name=a&fp=deadbeef&code=x&addrs=10.0.0.1:17860".to_string(),
            // 缺少配对码
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&addrs=10.0.0.1:17860"),
            // 缺少地址与反代 url
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs="),
            // 反代 url 非 wss://
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=&url=ws://bad.example.com"),
            // 未加方括号的 IPv6 地址
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=fd7a::1:17860"),
            // 端口为 0
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:0"),
            // 截断的百分号编码
            format!("zf://pair?v=1&id=1&name=%2&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:17860"),
            // 注入型或非法主机名/IPv6 字面量
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=[foo&url=wss://evil.example]:17860"),
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=%5Bfoo%26url%3Dwss%3A%2F%2Fevil.example%5D%3A17860"),
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=evil.com%26x%3D1:17860"),
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=999.999.999.999:17860"),
            // 非法端口格式（前导 + 或前导零）
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=127.0.0.1:+80"),
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=[::1]:00080"),
            // 重复参数
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:17860"),
            // 未编码 #fragment
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:17860#frag"),
            // 控制字符
            format!("zf://pair?v=1&id=1%0A&name=a&fp={SAMPLE_FP}&code=x&addrs=10.0.0.1:17860"),
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x%0D&addrs=10.0.0.1:17860"),
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&url=wss%3A%2F%2Fdev.example.com%0A"),
            // 空主机名 wss://
            format!("zf://pair?v=1&id=1&name=a&fp={SAMPLE_FP}&code=x&url=wss%3A%2F%2F%2Fpath"),
        ];

        for bad in cases {
            assert!(
                PairingUri::parse(&bad).is_err(),
                "应当拒绝非法配对链接: {bad}"
            );
        }
    }

    #[test]
    fn pairing_uri_accepts_hostname_addr() {
        let uri = format!(
            "zf://pair?v=1&id=inst-host&name=Dev&fp={SAMPLE_FP}&code=tok&addrs=dev-box.internal:17860"
        );
        let parsed = PairingUri::parse(&uri).unwrap();
        assert_eq!(parsed.addrs, vec!["dev-box.internal:17860"]);
    }

    #[test]
    fn host_record_display_address_and_sample_ssh() {
        let mut ssh = HostRecord::sample_ssh("prod", "10.0.0.5");
        assert_eq!(ssh.id, "ssh:10.0.0.5");
        assert_eq!(ssh.display_address(), "10.0.0.5");
        ssh.ssh_user = Some("nick".into());
        ssh.ssh_port = Some(2222);
        assert_eq!(ssh.display_address(), "nick@10.0.0.5:2222");
        ssh.ssh_port = Some(22);
        assert_eq!(ssh.display_address(), "nick@10.0.0.5");
    }

    #[test]
    fn ad_hoc_constructors_strip_duplicate_prefix() {
        let ssh = HostRecord::new_ssh_ad_hoc("SSH:Prod-Box", "ssh:Prod-Box");
        assert_eq!(ssh.id, "ssh:prod-box");
        assert_eq!(ssh.name, "Prod-Box");
        assert_eq!(ssh.ssh_host.as_deref(), Some("Prod-Box"));

        let wsl = HostRecord::new_wsl_ad_hoc("WSL:Ubuntu-24.04");
        assert_eq!(wsl.id, "wsl:Ubuntu-24.04");
        assert_eq!(wsl.name, "Ubuntu-24.04");
        assert_eq!(wsl.wsl_distro.as_deref(), Some("Ubuntu-24.04"));
    }
}

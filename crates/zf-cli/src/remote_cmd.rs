//! ZeroFlow 远程主机管理、设备配对与多机控制面 CLI（`zf host` / `zf pair` / `zf serve --listen` / `zf ctl --host`）。
//!
//! 设计与安全红线：
//! - 复用零 Tauri 依赖的 `zf_remote::HostManager` 与 `zf_workbench::remote_listener::RemoteListenerController`；
//! - `zf serve --listen` 默认使用 `AccessScope::PrivateAndTailscale`，仅显式传入 `--allow-public` 时开放公网来源（且与 `--refuse-public` 互斥）；
//! - `zf pair` 优先连接本机在线 `zf daemon` 执行 `remote_access_*` RPC；离线时仅读写 `$ZF_HOME` 持久化配置/设备表/证书并明确提示启动监听服务，绝不伪造无效配对码，也不暴露任何明文令牌或哈希；
//! - `zf host` 与 `zf ctl --host` 结束前统一调用 `HostManager::shutdown_all().await`，**绝不发送 `shutdown` RPC**（仅 `zf host stop` 显式停止远端 `zf daemon`）；
//! - `zf ctl --host <id>` 严禁在远端离线/未知时静默回退到 `local`。

use std::io::Write;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Args, Subcommand};
use zf_remote::tunnel::{validate_forward_target, ActiveForwardDto};
use zf_remote::{HostConfigInput, HostInventoryDto, HostKind, HostManager, HostRecord, LOCAL_HOST_ID};
use zf_workbench::daemon::{DaemonClient, DaemonLogsDto};
use zf_workbench::ports::ListeningPortDto;
use zf_workbench::remote_listener::{
    AccessScope, PairedDeviceDto, PairingSessionDto, RemoteAccessConfigureInput,
    RemoteAccessStatusDto, RemoteListenerController, MAX_PAIRING_TTL_SECS, MIN_PAIRING_TTL_SECS,
};
use zf_workbench::{
    resolve_or_materialize_builtins_root, resolve_zeroflow_home_dir, WorkbenchBackend,
};

use crate::bot_cli::CtlCmd;

/// `zf host` / `zf ctl --host` 默认连接就绪超时（秒）。
const DEFAULT_CONNECT_TIMEOUT_SECS: u64 = 30;

/// 远程主机管理与运维子命令（`zf host ...`）。
#[derive(Debug, Subcommand)]
pub enum HostCmd {
    /// 列出已保存主机、实时状态快照及自动发现的 SSH Config / WSL 发行版
    List {
        /// 覆盖本地 ZeroFlow 数据目录（缺省 ~/.zeroflow）
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 添加或更新 SSH 远程主机配置
    AddSsh {
        /// SSH 目标主机（支持 `host`、`user@host`、`host:port`、`user@host:port` 或 `[ipv6]:port`）
        ssh_host: String,
        /// 展示名称（缺省使用主机地址）
        #[arg(long)]
        name: Option<String>,
        /// 自定义主机唯一 ID（缺省 `ssh:<host>`）
        #[arg(long)]
        id: Option<String>,
        /// SSH 登录用户名
        #[arg(short = 'u', long)]
        user: Option<String>,
        /// SSH 端口（缺省 22）
        #[arg(short = 'p', long)]
        port: Option<u16>,
        /// SSH 私钥路径
        #[arg(short = 'i', long)]
        identity_file: Option<String>,
        /// SSH 跳板机（ProxyJump）
        #[arg(short = 'J', long)]
        proxy_jump: Option<String>,
        /// 额外透传给 ssh 的参数（可重复传入）
        #[arg(long = "extra-arg")]
        extra_args: Vec<String>,
        /// 覆盖远端 `zf` 二进制路径
        #[arg(long)]
        remote_binary: Option<String>,
        /// 覆盖本机预编译远端 `zf` 二进制路径
        #[arg(long)]
        local_binary: Option<String>,
        /// 覆盖远端 ZeroFlow 数据目录
        #[arg(long)]
        remote_data_dir: Option<String>,
        /// 默认自动注册的远端工作区路径
        #[arg(long)]
        workspace: Option<String>,
        /// 远端首次初始化命令
        #[arg(long)]
        bootstrap: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 使用 `zf://pair?...` 一次性配对链接添加已配对 WSS 主机
    AddPair {
        /// 被控端生成的一次性配对链接（`zf://pair?...`）
        uri: String,
        /// 覆盖展示名称
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 删除已保存的远程主机记录并清理加密存储的配对令牌
    Rm {
        host_id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 查询远程主机连接状态与远端 `zf daemon` 状态（不传 host_id 则列出已保存主机快照）
    Status {
        host_id: Option<String>,
        #[arg(long, default_value_t = DEFAULT_CONNECT_TIMEOUT_SECS)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 读取远程主机 `zf daemon` 日志尾部
    Logs {
        host_id: String,
        /// 返回末尾日志行数（上限 2000）
        #[arg(long, default_value_t = 200)]
        tail: usize,
        #[arg(long, default_value_t = DEFAULT_CONNECT_TIMEOUT_SECS)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 重启远程主机上的常驻 `zf daemon`
    Restart {
        host_id: String,
        /// 忽略活跃工作流保护并强制重启
        #[arg(long)]
        force: bool,
        /// 显式指定重启使用的远端二进制路径
        #[arg(long)]
        binary: Option<String>,
        #[arg(long, default_value_t = DEFAULT_CONNECT_TIMEOUT_SECS)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 显式停止远程主机上的常驻 `zf daemon`
    Stop {
        host_id: String,
        /// 忽略活跃工作流保护并强制停止
        #[arg(long)]
        force: bool,
        #[arg(long, default_value_t = DEFAULT_CONNECT_TIMEOUT_SECS)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 原子升级远程 SSH / WSL 主机上的 `zf` 二进制并健康校验（失败自动回滚 `zf.prev`）
    Update {
        host_id: String,
        /// 指定本机预编译远端 `zf` 二进制路径
        #[arg(long)]
        binary: Option<PathBuf>,
        /// 忽略活跃工作流保护并强制升级重启
        #[arg(long)]
        force: bool,
        #[arg(long, default_value_t = DEFAULT_CONNECT_TIMEOUT_SECS)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 将远程 SSH / WSL 主机上的 `zf` 原子回滚至 `zf.prev` 并重启重连
    Rollback {
        host_id: String,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 发现远程主机当前活跃监听的回环/业务端口列表
    Ports {
        host_id: String,
        #[arg(long, default_value_t = DEFAULT_CONNECT_TIMEOUT_SECS)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// 建立前台阻塞式本地端口转发（监听 `Ctrl+C` / `SIGTERM` 后自动清理隧道并断开）
    Forward {
        host_id: String,
        /// 端口规格：`<remote_port>`、`<local_port>:<remote_port>` 或 `<local_port>:<remote_host>:<remote_port>`
        spec: String,
        /// 显式指定远端回环目标主机（仅允许 `127.0.0.1` / `::1` / `localhost`）
        #[arg(long)]
        remote_host: Option<String>,
        /// 显式指定本地监听端口（`0` 自动分配空闲端口）
        #[arg(long)]
        local: Option<u16>,
        #[arg(long, default_value_t = DEFAULT_CONNECT_TIMEOUT_SECS)]
        timeout: u64,
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

/// 被控端远程配对管理参数（`zf pair ...`）。
#[derive(Debug, Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct PairArgs {
    /// 一次性配对码有效期（秒，范围 60..=3600）
    #[arg(long)]
    pub ttl: Option<u64>,
    /// 启用被控端远程 WSS 监听（默认关闭，零开放端口）
    #[arg(long)]
    pub enable: bool,
    /// 允许任意公网来源接入（仍强制 TLS 1.3 + 配对码/令牌认证）
    #[arg(long, conflicts_with = "refuse_public")]
    pub allow_public: bool,
    /// 仅允许环回、私网与 Tailscale 来源接入（默认策略）
    #[arg(long, conflicts_with = "allow_public")]
    pub refuse_public: bool,
    /// 配置外部反向代理公开访问地址（必须以 `wss://` 开头）
    #[arg(long)]
    pub url: Option<String>,
    /// 覆盖 ZeroFlow 数据目录（缺省 ~/.zeroflow）
    #[arg(long, global = true)]
    pub data_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub sub: Option<PairSubCmd>,
}

/// `zf pair` 子命令。
#[derive(Debug, Subcommand)]
pub enum PairSubCmd {
    /// 列出已配对设备与实时在线状态
    List,
    /// 吊销指定已配对设备并立即切断其活跃连接
    Revoke {
        /// 目标设备 ID（如 `dev-xxxxxxxxxxxx`）
        id: String,
    },
    /// 重置本机实例 ID 与 TLS 自签证书，并吊销全部既有已配对设备
    ResetIdentity,
}

/// 经校验的 `zf serve --listen` 参数结构。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedServeListenArgs {
    pub bind_addr: SocketAddr,
    pub access_scope: AccessScope,
    pub pairing_address: Option<String>,
}

/// 解析目标主机参数：缺省、空串或 `"local"` 返回 `None`（走本机逻辑），否则返回远端 `host_id`。
pub fn resolve_remote_host_target(host: Option<&str>) -> Option<&str> {
    let trimmed = host.map(str::trim).filter(|s| !s.is_empty())?;
    if trimmed.eq_ignore_ascii_case(LOCAL_HOST_ID) {
        None
    } else {
        Some(trimmed)
    }
}

/// 校验并解析 `wss://` 反向代理公开访问地址（拒绝控制字符、空白、非 `wss://` 协议与空主机名）。
pub fn validate_wss_pairing_url(raw: &str) -> Result<String> {
    if raw.chars().any(char::is_control) {
        bail!("反代地址不能包含控制字符");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("反代地址不能为空");
    }
    if !trimmed.starts_with("wss://") {
        bail!("反代地址必须以 `wss://` 开头（收到 `{trimmed}`）");
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("反代地址不能包含空白或控制字符");
    }
    let after_scheme = &trimmed["wss://".len()..];
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() {
        bail!("反代地址缺少主机名（示例：`wss://dev.example.com`）");
    }
    Ok(trimmed.to_string())
}

/// 校验并解析 `AccessScope`（默认 `PrivateAndTailscale`，`--allow-public` 与 `--refuse-public` 严格互斥）。
pub fn resolve_access_scope(allow_public: bool, refuse_public: bool) -> Result<AccessScope> {
    if allow_public && refuse_public {
        bail!("`--allow-public` 与 `--refuse-public` 互斥，不能同时指定");
    }
    if allow_public {
        Ok(AccessScope::AllowPublic)
    } else {
        Ok(AccessScope::PrivateAndTailscale)
    }
}

/// 校验 `zf serve --listen` 相关参数组合与合法性。
pub fn validate_serve_listen_args(
    listen: Option<&str>,
    attach: bool,
    allow_public: bool,
    refuse_public: bool,
    pairing_address: Option<&str>,
) -> Result<Option<ValidatedServeListenArgs>> {
    if allow_public && refuse_public {
        bail!("`--allow-public` 与 `--refuse-public` 互斥，不能同时指定");
    }
    let Some(raw_listen) = listen else {
        if allow_public || refuse_public || pairing_address.is_some() {
            bail!("`--allow-public`、`--refuse-public` 与 `--pairing-address` 需配合 `--listen <addr:port>` 使用");
        }
        return Ok(None);
    };
    if attach {
        bail!("`--listen` 与 `--attach` 互斥，不能同时指定");
    }
    let trimmed = raw_listen.trim();
    let bind_addr: SocketAddr = trimmed.parse().with_context(|| {
        format!(
            "监听地址 `{trimmed}` 格式不合法，请使用 `<ip:port>`（示例：`0.0.0.0:17860`、`127.0.0.1:17860`、`[::1]:17860`）"
        )
    })?;
    let access_scope = resolve_access_scope(allow_public, refuse_public)?;
    let pairing_address = match pairing_address {
        Some(url) => Some(validate_wss_pairing_url(url)?),
        None => None,
    };
    Ok(Some(ValidatedServeListenArgs {
        bind_addr,
        access_scope,
        pairing_address,
    }))
}

/// 校验配对码有效期秒数（`60..=3600`）。
pub fn validate_pairing_ttl(ttl: Option<u64>) -> Result<Option<u64>> {
    let Some(secs) = ttl else {
        return Ok(None);
    };
    if !(MIN_PAIRING_TTL_SECS..=MAX_PAIRING_TTL_SECS).contains(&secs) {
        bail!(
            "配对码有效期 `--ttl` 须位于 {MIN_PAIRING_TTL_SECS}..={MAX_PAIRING_TTL_SECS} 秒之间（收到 {secs}）"
        );
    }
    Ok(Some(secs))
}

/// 构造 `remote_access_configure` RPC 增量更新载荷（仅写入显式指定的键，避免误将 `advertised_url` 置为 null 清空）。
pub fn build_remote_access_configure_params(
    enable: bool,
    allow_public: bool,
    refuse_public: bool,
    url: Option<&str>,
) -> Result<Option<serde_json::Value>> {
    if allow_public && refuse_public {
        bail!("`--allow-public` 与 `--refuse-public` 互斥，不能同时指定");
    }
    let mut map = serde_json::Map::new();
    if enable {
        map.insert("enabled".to_string(), serde_json::json!(true));
    }
    if allow_public {
        map.insert("access_scope".to_string(), serde_json::json!("allow_public"));
    } else if refuse_public {
        map.insert(
            "access_scope".to_string(),
            serde_json::json!("private_and_tailscale"),
        );
    }
    if let Some(raw_url) = url {
        let validated = validate_wss_pairing_url(raw_url)?;
        map.insert("advertised_url".to_string(), serde_json::json!(validated));
    }
    if map.is_empty() {
        Ok(None)
    } else {
        Ok(Some(serde_json::Value::Object(map)))
    }
}

/// 解析 SSH 目标字符串（支持 `host`、`user@host`、`host:port`、`user@host:port`、`[ipv6]:port` 与 `ssh:` 前缀）。
pub fn parse_ssh_host_spec(
    raw: &str,
    explicit_user: Option<&str>,
    explicit_port: Option<u16>,
) -> Result<(String, Option<String>, Option<u16>)> {
    if raw.chars().any(char::is_control) {
        bail!("SSH 目标地址不能包含控制字符");
    }
    let trimmed = raw.trim();
    let stripped = if trimmed
        .get(..4)
        .is_some_and(|p| p.eq_ignore_ascii_case("ssh:"))
    {
        trimmed[4..].trim()
    } else {
        trimmed
    };
    if stripped.is_empty() {
        bail!("SSH 目标地址不能为空");
    }

    let (parsed_user, host_port) = match stripped.rsplit_once('@') {
        Some((u, rest)) => {
            let u_clean = u.trim();
            if u_clean.is_empty() {
                bail!("SSH 目标 `{stripped}` 中 `@` 前用户名不能为空");
            }
            (Some(u_clean.to_string()), rest.trim())
        }
        None => (None, stripped),
    };

    let (host, parsed_port) = if host_port.starts_with('[') {
        let Some(end) = host_port.find(']') else {
            bail!("IPv6 SSH 目标地址缺少右方括号：`{host_port}`");
        };
        let inner = &host_port[1..end];
        let rest = &host_port[end + 1..];
        if inner.is_empty() {
            bail!("IPv6 SSH 目标地址不能为空：`{host_port}`");
        }
        if rest.is_empty() {
            (inner.to_string(), None)
        } else if let Some(port_str) = rest.strip_prefix(':') {
            let p: u16 = port_str
                .parse()
                .map_err(|_| anyhow!("SSH 端口号不合法：`{port_str}`"))?;
            if p == 0 {
                bail!("SSH 端口号不能为 0");
            }
            (inner.to_string(), Some(p))
        } else {
            bail!("IPv6 SSH 目标地址格式不合法：`{host_port}`");
        }
    } else if host_port.matches(':').count() == 1 {
        let (h, port_str) = host_port.rsplit_once(':').unwrap();
        let h_clean = h.trim();
        if h_clean.is_empty() {
            bail!("SSH 主机名不能为空：`{host_port}`");
        }
        let p: u16 = port_str
            .parse()
            .map_err(|_| anyhow!("SSH 端口号不合法：`{port_str}`"))?;
        if p == 0 {
            bail!("SSH 端口号不能为 0");
        }
        (h_clean.to_string(), Some(p))
    } else {
        (host_port.to_string(), None)
    };

    if host.is_empty() {
        bail!("SSH 主机名不能为空");
    }
    if let (Some(u1), Some(u2)) = (explicit_user.map(str::trim).filter(|s| !s.is_empty()), parsed_user.as_deref()) {
        if u1 != u2 {
            bail!("SSH 用户名参数冲突：目标中为 `{u2}`，`--user` 为 `{u1}`");
        }
    }
    if let (Some(p1), Some(p2)) = (explicit_port, parsed_port) {
        if p1 != p2 {
            bail!("SSH 端口参数冲突：目标中为 `{p2}`，`--port` 为 `{p1}`");
        }
    }
    if explicit_port == Some(0) {
        bail!("SSH 端口号不能为 0");
    }

    let final_user = explicit_user
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(parsed_user);
    let final_port = explicit_port.or(parsed_port);
    Ok((host, final_user, final_port))
}

/// 解析端口转发规格：
/// - `<remote_port>`
/// - `<local_port>:<remote_port>`
/// - `<local_port>:<remote_host>:<remote_port>`（兼容 `<local_port>:[::1]:<remote_port>`）
pub fn parse_forward_spec(
    spec: &str,
    explicit_remote_host: Option<&str>,
    explicit_local_port: Option<u16>,
) -> Result<(Option<String>, u16, Option<u16>)> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        bail!("端口转发规格不能为空（示例：`3000`、`8080:3000` 或 `8080:127.0.0.1:3000`）");
    }

    let (parsed_local, parsed_host, remote_port): (Option<u16>, Option<String>, u16) =
        if let Some((first, rest)) = trimmed.split_once(':') {
            let local_port: u16 = first
                .parse()
                .map_err(|_| anyhow!("本地端口 `{first}` 不是合法端口号"))?;
            if let Some(after_bracket) = rest.strip_prefix('[') {
                let Some((host, port_str)) = after_bracket.split_once("]:") else {
                    bail!("IPv6 转发目标格式不合法（应为 `<local>:[::1]:<remote>`）：`{trimmed}`");
                };
                let rp = parse_nonzero_port(port_str, "远端端口")?;
                (Some(local_port), Some(host.trim().to_string()), rp)
            } else if let Some((host, port_str)) = rest.rsplit_once(':') {
                let rp = parse_nonzero_port(port_str, "远端端口")?;
                (Some(local_port), Some(host.trim().to_string()), rp)
            } else {
                let rp = parse_nonzero_port(rest, "远端端口")?;
                (Some(local_port), None, rp)
            }
        } else {
            let rp = parse_nonzero_port(trimmed, "远端端口")?;
            (None, None, rp)
        };

    if let (Some(l1), Some(l2)) = (explicit_local_port, parsed_local) {
        if l1 != l2 {
            bail!("本地端口参数冲突：转发规格中为 `{l2}`，`--local` 为 `{l1}`");
        }
    }
    let clean_explicit_host = explicit_remote_host
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if let (Some(h1), Some(h2)) = (clean_explicit_host, parsed_host.as_deref()) {
        if !h1.eq_ignore_ascii_case(h2) {
            bail!("远端目标主机冲突：转发规格中为 `{h2}`，`--remote-host` 为 `{h1}`");
        }
    }

    let final_local = explicit_local_port.or(parsed_local);
    let final_host = clean_explicit_host
        .map(ToString::to_string)
        .or(parsed_host);

    // 复用 zf-remote 安全校验：严禁转发非回环目标地址
    let validated_host = validate_forward_target(final_host.as_deref(), remote_port)?;
    Ok((Some(validated_host), remote_port, final_local))
}

fn parse_nonzero_port(raw: &str, label: &str) -> Result<u16> {
    let trimmed = raw.trim();
    let port: u16 = trimmed
        .parse()
        .map_err(|_| anyhow!("{label} `{trimmed}` 不是合法端口号"))?;
    if port == 0 {
        bail!("{label}不能为 0");
    }
    Ok(port)
}

fn resolve_data_dir(opt: Option<&PathBuf>) -> PathBuf {
    match opt {
        Some(p) => p.clone(),
        None => resolve_zeroflow_home_dir(None),
    }
}

fn print_json(val: &serde_json::Value) -> Result<()> {
    let mut out = std::io::stdout();
    writeln!(out, "{}", serde_json::to_string_pretty(val)?)?;
    out.flush()?;
    Ok(())
}

fn print_line_flush(text: &str) -> Result<()> {
    let mut out = std::io::stdout();
    writeln!(out, "{text}")?;
    out.flush()?;
    Ok(())
}

/// 跨平台等待 `Ctrl+C` 或 Unix `SIGTERM` 退出信号。
async fn wait_for_shutdown_signal() {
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
}

/// 执行 `zf serve --listen <addr:port>` 无头远程监听服务端模式。
pub async fn run_serve_listen(
    args: ValidatedServeListenArgs,
    data_dir: Option<PathBuf>,
    builtins_root: Option<PathBuf>,
    as_json: bool,
) -> Result<()> {
    if std::env::var_os("ZF_BIN").is_none() {
        if let Ok(exe) = std::env::current_exe() {
            std::env::set_var("ZF_BIN", exe);
        }
    }

    let resolved_data_dir = resolve_data_dir(data_dir.as_ref());
    let resolved_builtins = match builtins_root {
        Some(p) => p,
        None => resolve_or_materialize_builtins_root(&resolved_data_dir)?,
    };

    let backend = Arc::new(WorkbenchBackend::boot(resolved_data_dir, resolved_builtins).await?);
    backend.bind_remote_listener_backend();

    // 使用仅内存运行态有效的临时监听，绝不改写 $ZF_HOME/remote_access.json，也不混入旧 advertised_url
    let status = match backend
        .remote_listener
        .start_ephemeral(
            args.bind_addr.ip().to_string(),
            args.bind_addr.port(),
            args.access_scope,
            args.pairing_address.clone(),
        )
        .await
    {
        Ok(s) => s,
        Err(e) => {
            backend.shutdown_shared().await;
            return Err(anyhow!(e));
        }
    };
    let pairing = match backend.remote_listener.create_pairing(None).await {
        Ok(p) => p,
        Err(e) => {
            backend.remote_listener.stop().await;
            backend.shutdown_shared().await;
            return Err(anyhow!(e));
        }
    };

    let actual_port = status.active_port.unwrap_or(status.port);
    let actual_listen_addr = SocketAddr::new(args.bind_addr.ip(), actual_port).to_string();

    if args.access_scope == AccessScope::AllowPublic {
        eprintln!(
            "[zf-serve] 警告：已启用 --allow-public 公网来源策略（仍强制 TLS 1.3 + 配对码/令牌认证）"
        );
    }

    // 捕获输出错误（例如 stdout BrokenPipe），确保无论如何都会执行 stop() 与 shutdown_shared()
    let print_res = if as_json {
        let payload = serde_json::json!({
            "listening": status.listening,
            "listen_addr": actual_listen_addr,
            "access_scope": status.access_scope,
            "advertised_url": status.advertised_url,
            "instance_id": status.instance_id,
            "spki_sha256": pairing.spki_sha256,
            "pairing_uri": pairing.uri,
            "short_code": pairing.short_code,
            "expires_at": pairing.expires_at,
            "addresses": pairing.addresses,
        });
        print_json(&payload)
    } else {
        print_line_flush(&format_serve_listen_text(
            &actual_listen_addr,
            &status,
            &pairing,
        ))
    };

    if print_res.is_ok() {
        wait_for_shutdown_signal().await;
    }

    backend.remote_listener.stop().await;
    backend.shutdown_shared().await;
    print_res
}

/// 格式化 `zf serve --listen` 启动横幅文本。
pub fn format_serve_listen_text(
    listen_addr: &str,
    status: &RemoteAccessStatusDto,
    pairing: &PairingSessionDto,
) -> String {
    let scope_label = match status.access_scope {
        AccessScope::LoopbackOnly => "loopback_only（仅本机回环）",
        AccessScope::PrivateAndTailscale => "private_and_tailscale（环回 / 私网 / Tailscale）",
        AccessScope::AllowPublic => "allow_public（允许公网来源）",
    };
    let mut lines = vec![
        format!("ZeroFlow 远程 WSS 监听服务已启动"),
        format!("监听地址：{listen_addr}"),
        format!("来源策略：{scope_label}"),
        format!("实例 ID ：{}", status.instance_id),
        format!("SPKI 指纹：{}", pairing.spki_sha256),
        format!("核对短码 ：{}", pairing.short_code),
        format!("过期时间 ：{}", pairing.expires_at),
    ];
    if let Some(ref url) = status.advertised_url {
        lines.push(format!("反代地址 ：{url}"));
    }
    if !pairing.addresses.is_empty() {
        lines.push(format!("可达地址 ：{}", pairing.addresses.join(", ")));
    }
    lines.push(format!("配对链接 ：{}", pairing.uri));
    lines.push("按 Ctrl+C 或发送 SIGTERM 优雅停止服务".to_string());
    lines.join("\n")
}

/// 格式化一次性配对会话文本。
pub fn format_pairing_session_text(session: &PairingSessionDto) -> String {
    let mut lines = vec![
        format!("配对链接：{}" , session.uri),
        format!("核对短码：{}", session.short_code),
        format!("SPKI 指纹：{}", session.spki_sha256),
        format!("过期时间：{}", session.expires_at),
    ];
    if !session.addresses.is_empty() {
        lines.push(format!("可达地址：{}", session.addresses.join(", ")));
    }
    lines.join("\n")
}

/// 格式化已配对设备列表（不含任何令牌或哈希）。
pub fn format_devices_text(devices: &[PairedDeviceDto], offline: bool) -> String {
    if devices.is_empty() {
        return if offline {
            "当前无已配对设备（本机 zf daemon 未运行）".to_string()
        } else {
            "当前无已配对设备".to_string()
        };
    }
    let mut lines = Vec::with_capacity(devices.len() + 1);
    if offline {
        lines.push("提示：本机 zf daemon 未运行，在线状态显示为离线".to_string());
    }
    for dev in devices {
        let state = if dev.revoked_at.is_some() {
            "已吊销"
        } else if dev.online {
            "在线"
        } else {
            "离线"
        };
        lines.push(format!(
            "{}  [{}]  {} ({}/{})  配对于 {}",
            dev.device_id, state, dev.device_name, dev.client_os, dev.client_arch, dev.paired_at
        ));
    }
    lines.join("\n")
}

/// 格式化主机清单文本。
pub fn format_inventory_text(inv: &HostInventoryDto) -> String {
    let mut lines = Vec::new();
    lines.push(format!("已保存远程主机（{} 台）：", inv.hosts.len()));
    if inv.hosts.is_empty() {
        lines.push("  （暂无）".to_string());
    } else {
        for h in &inv.hosts {
            let phase = inv
                .statuses
                .iter()
                .find(|s| s.host_id == h.id)
                .map(|s| format!("{:?}", s.phase))
                .unwrap_or_else(|| "Disconnected".to_string());
            let kind = match h.kind {
                HostKind::Local => "local",
                HostKind::Ssh => "ssh",
                HostKind::Wsl => "wsl",
                HostKind::Paired => "paired",
            };
            lines.push(format!(
                "  {}  [{}]  {}  ({})  状态={}",
                h.id,
                kind,
                h.name,
                h.display_address(),
                phase
            ));
        }
    }
    if !inv.ssh_config_hosts.is_empty() {
        lines.push(format!(
            "发现的 SSH Config 主机（{} 台）：",
            inv.ssh_config_hosts.len()
        ));
        for sh in &inv.ssh_config_hosts {
            lines.push(format!(
                "  ssh:{}  {}",
                sh.alias,
                sh.hostname.as_deref().unwrap_or(&sh.alias)
            ));
        }
    }
    if inv.wsl_supported && !inv.wsl_distros.is_empty() {
        lines.push(format!("发现的 WSL 发行版（{} 个）：", inv.wsl_distros.len()));
        for w in &inv.wsl_distros {
            lines.push(format!("  wsl:{}  ({})", w.name, w.state));
        }
    }
    lines.join("\n")
}

/// 格式化监听端口发现列表文本。
pub fn format_ports_text(ports: &[ListeningPortDto]) -> String {
    if ports.is_empty() {
        return "未发现活跃监听端口".to_string();
    }
    let mut lines = Vec::with_capacity(ports.len());
    for p in ports {
        let proc_name = p.process_name.as_deref().unwrap_or("-");
        let pid_str = p
            .pid
            .map(|id| id.to_string())
            .unwrap_or_else(|| "-".to_string());
        let cmd = p.command_preview.as_deref().unwrap_or("");
        lines.push(format!(
            ":{:<5}  {:<15}  {:<4}  pid={:<6}  {}  {}",
            p.port, p.bind_addr, p.protocol_hint, pid_str, proc_name, cmd
        ));
    }
    lines.join("\n")
}

/// 格式化远端 daemon 日志尾部文本。
pub fn format_daemon_logs_text(logs: &DaemonLogsDto) -> String {
    if logs.lines.is_empty() {
        return format!("日志文件为空或尚不存在：{}", logs.log_path);
    }
    let mut out = logs.lines.join("\n");
    if logs.truncated {
        out.push_str("\n…（日志已截断，可增大 --tail 查看更多）");
    }
    out
}

/// 格式化已保存的单个主机记录文本（确保不输出任何敏感令牌）。
pub fn format_host_record_text(rec: &HostRecord) -> String {
    let kind = match rec.kind {
        HostKind::Local => "local",
        HostKind::Ssh => "ssh",
        HostKind::Wsl => "wsl",
        HostKind::Paired => "paired",
    };
    let mut lines = vec![
        format!("主机 ID：{}", rec.id),
        format!("名称   ：{}", rec.name),
        format!("类型   ：{kind}"),
        format!("地址   ：{}", rec.display_address()),
    ];
    if let Some(ref fp) = rec.pair_spki_sha256 {
        lines.push(format!("SPKI   ：{fp}"));
    }
    if let Some(ref dev) = rec.pair_device_id {
        lines.push(format!("设备 ID：{dev}"));
    }
    lines.join("\n")
}

/// 格式化活跃端口转发信息文本。
pub fn format_forward_text(dto: &ActiveForwardDto) -> String {
    format!(
        "端口转发已建立 [{}]：127.0.0.1:{} -> {}:{}（via {:?}），按 Ctrl+C 停止转发",
        dto.rule_id, dto.local_port, dto.remote_host, dto.remote_port, dto.via
    )
}

/// 执行 `zf pair ...` 命令（在线优先走 `DaemonClient` RPC；离线操作 `$ZF_HOME` 持久化配置并提示启动）。
pub async fn run_pair_command(args: &PairArgs, as_json: bool) -> Result<()> {
    let dir = resolve_data_dir(args.data_dir.as_ref());
    let daemon_opt = DaemonClient::connect(&dir).await.ok();

    match &args.sub {
        None => {
            let ttl = validate_pairing_ttl(args.ttl)?;
            let config_patch = build_remote_access_configure_params(
                args.enable,
                args.allow_public,
                args.refuse_public,
                args.url.as_deref(),
            )?;

            if let Some(mut client) = daemon_opt {
                if let Some(patch) = config_patch {
                    let _ = client.call("remote_access_configure", patch).await?;
                }
                let params = match ttl {
                    Some(secs) => serde_json::json!({ "ttl_secs": secs }),
                    None => serde_json::json!({}),
                };
                let val = client.call("remote_access_create_pairing", params).await?;
                if as_json {
                    print_json(&val)?;
                } else {
                    let session: PairingSessionDto = serde_json::from_value(val)?;
                    println!("{}", format_pairing_session_text(&session));
                }
                Ok(())
            } else {
                let ctrl = RemoteListenerController::new(dir.clone());
                if let Some(patch) = config_patch {
                    let input: RemoteAccessConfigureInput = serde_json::from_value(patch)?;
                    let status = ctrl.configure(input).await.map_err(|e| anyhow!(e))?;
                    let hint = "配置已保存，但本机 zf daemon 未运行；请先执行 `zf daemon start`、`zf serve --listen <addr:port>` 或打开桌面端后再运行 `zf pair` 生成一次性配对链接";
                    if as_json {
                        print_json(&serde_json::json!({
                            "ok": true,
                            "daemon_running": false,
                            "status": status,
                            "pairing": serde_json::Value::Null,
                            "hint": hint,
                        }))?;
                    } else {
                        println!(
                            "已更新远程访问配置（enabled={}，bind={}:{}，scope={:?}）",
                            status.enabled, status.bind_addr, status.port, status.access_scope
                        );
                        if let Some(ref fp) = status.spki_sha256 {
                            println!("SPKI 指纹：{fp}");
                        }
                        println!("提示：{hint}");
                    }
                    Ok(())
                } else {
                    bail!(
                        "本机 zf daemon 未运行（数据目录 `{}`），无法签发内存态一次性配对码；请先启动 `zf daemon start`（可配合 `zf pair --enable`）或直接运行 `zf serve --listen <addr:port>`",
                        dir.display()
                    );
                }
            }
        }
        Some(PairSubCmd::List) => {
            if let Some(mut client) = daemon_opt {
                let val = client
                    .call("remote_access_list_devices", serde_json::json!({}))
                    .await?;
                if as_json {
                    print_json(&val)?;
                } else {
                    let list: Vec<PairedDeviceDto> = serde_json::from_value(val)?;
                    println!("{}", format_devices_text(&list, false));
                }
            } else {
                let ctrl = RemoteListenerController::new(dir);
                let list = ctrl.list_devices().await;
                if as_json {
                    print_json(&serde_json::to_value(&list)?)?;
                } else {
                    println!("{}", format_devices_text(&list, true));
                }
            }
            Ok(())
        }
        Some(PairSubCmd::Revoke { id }) => {
            if let Some(mut client) = daemon_opt {
                let val = client
                    .call(
                        "remote_access_revoke_device",
                        serde_json::json!({ "device_id": id }),
                    )
                    .await?;
                if as_json {
                    print_json(&val)?;
                } else {
                    let dev: PairedDeviceDto = serde_json::from_value(val)?;
                    println!(
                        "已吊销设备 `{}`（{}），其活跃连接已立即切断",
                        dev.device_id, dev.device_name
                    );
                }
            } else {
                let ctrl = RemoteListenerController::new(dir);
                let dev = ctrl.revoke_device(id).await.map_err(|e| anyhow!(e))?;
                let hint = "本机 zf daemon 未运行，吊销记录已落盘；若桌面端正在独立运行，请重启或在其设置中同步吊销";
                if as_json {
                    print_json(&serde_json::json!({
                        "device": dev,
                        "daemon_running": false,
                        "hint": hint,
                    }))?;
                } else {
                    println!("已离线吊销设备 `{}`（{}）", dev.device_id, dev.device_name);
                    println!("提示：{hint}");
                }
            }
            Ok(())
        }
        Some(PairSubCmd::ResetIdentity) => {
            if let Some(mut client) = daemon_opt {
                let val = client
                    .call("remote_access_reset_identity", serde_json::json!({}))
                    .await?;
                if as_json {
                    print_json(&val)?;
                } else {
                    let status: RemoteAccessStatusDto = serde_json::from_value(val)?;
                    println!(
                        "已重置本机身份：新实例 ID `{}`，全部已配对设备已吊销",
                        status.instance_id
                    );
                    if let Some(ref fp) = status.spki_sha256 {
                        println!("新 SPKI 指纹：{fp}");
                    }
                }
            } else {
                let ctrl = RemoteListenerController::new(dir);
                let status = ctrl.reset_identity().await.map_err(|e| anyhow!(e))?;
                let hint = "本机 zf daemon 未运行，新身份与证书已写入磁盘；启动 `zf daemon start` / `zf serve --listen` 后生效";
                if as_json {
                    print_json(&serde_json::json!({
                        "status": status,
                        "daemon_running": false,
                        "hint": hint,
                    }))?;
                } else {
                    println!(
                        "已离线重置本机身份：新实例 ID `{}`，既有设备表已清空",
                        status.instance_id
                    );
                    if let Some(ref fp) = status.spki_sha256 {
                        println!("新 SPKI 指纹：{fp}");
                    }
                    println!("提示：{hint}");
                }
            }
            Ok(())
        }
    }
}

/// 执行 `zf host ...` 远程主机管理与运维命令（结束前统一 `shutdown_all`，绝不发送 `shutdown` RPC）。
pub async fn run_host_command(sub: &HostCmd, as_json: bool) -> Result<()> {
    match sub {
        HostCmd::List { data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                let inv = mgr.list_inventory().await;
                if as_json {
                    print_json(&serde_json::to_value(&inv)?)?;
                } else {
                    println!("{}", format_inventory_text(&inv));
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::AddSsh {
            ssh_host,
            name,
            id,
            user,
            port,
            identity_file,
            proxy_jump,
            extra_args,
            remote_binary,
            local_binary,
            remote_data_dir,
            workspace,
            bootstrap,
            data_dir,
        } => {
            let (host, resolved_user, resolved_port) =
                parse_ssh_host_spec(ssh_host, user.as_deref(), *port)?;
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let input = HostConfigInput {
                id: id.clone(),
                kind: HostKind::Ssh,
                name: name.clone().unwrap_or_else(|| host.clone()),
                ssh_host: Some(host),
                ssh_user: resolved_user,
                ssh_port: resolved_port,
                ssh_identity_file: identity_file.clone(),
                ssh_proxy_jump: proxy_jump.clone(),
                ssh_extra_args: extra_args.clone(),
                wsl_distro: None,
                wsl_user: None,
                remote_binary_path: remote_binary.clone(),
                local_server_binary: local_binary.clone(),
                remote_data_dir: remote_data_dir.clone(),
                default_workspace_path: workspace.clone(),
                bootstrap_command: bootstrap.clone(),
                port_forwards: None,
            };
            let saved = mgr.save_ssh_or_wsl(input)?;
            mgr.shutdown_all().await;
            if as_json {
                print_json(&serde_json::to_value(&saved)?)?;
            } else {
                println!("{}", format_host_record_text(&saved));
            }
            Ok(())
        }
        HostCmd::AddPair {
            uri,
            name,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = mgr.add_paired_host(uri, name.as_deref()).await;
            mgr.shutdown_all().await;
            let saved = res?;
            if as_json {
                print_json(&serde_json::to_value(&saved)?)?;
            } else {
                println!("{}", format_host_record_text(&saved));
            }
            Ok(())
        }
        HostCmd::Rm { host_id, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = mgr.delete_host(host_id).await;
            mgr.shutdown_all().await;
            res?;
            if as_json {
                print_json(&serde_json::json!({ "ok": true, "host_id": host_id }))?;
            } else {
                println!("已删除远程主机 `{host_id}`");
            }
            Ok(())
        }
        HostCmd::Status {
            host_id,
            timeout,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                if let Some(target) = host_id.as_deref() {
                    let snap = mgr
                        .connect_and_wait(target, Duration::from_secs((*timeout).max(1)))
                        .await
                        .map_err(|e| anyhow!(e))?;
                    let daemon = mgr
                        .daemon_action(target, "status", None, false)
                        .await
                        .map_err(|e| anyhow!(e))?;
                    if as_json {
                        print_json(&serde_json::json!({
                            "host": snap,
                            "daemon": daemon,
                        }))?;
                    } else {
                        println!(
                            "主机 `{target}`：{:?}（{}）",
                            snap.phase, snap.message
                        );
                        print_json(&daemon)?;
                    }
                } else {
                    let inv = mgr.list_inventory().await;
                    if as_json {
                        print_json(&serde_json::to_value(&inv.statuses)?)?;
                    } else {
                        println!("{}", format_inventory_text(&inv));
                    }
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::Logs {
            host_id,
            tail,
            timeout,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                mgr.connect_and_wait(host_id, Duration::from_secs((*timeout).max(1)))
                    .await
                    .map_err(|e| anyhow!(e))?;
                let val = mgr
                    .daemon_action(host_id, "logs", Some(*tail), false)
                    .await
                    .map_err(|e| anyhow!(e))?;
                if as_json {
                    print_json(&val)?;
                } else {
                    let logs: DaemonLogsDto = serde_json::from_value(val)?;
                    println!("{}", format_daemon_logs_text(&logs));
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::Restart {
            host_id,
            force,
            binary,
            timeout,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                mgr.connect_and_wait(host_id, Duration::from_secs((*timeout).max(1)))
                    .await
                    .map_err(|e| anyhow!(e))?;
                let val = mgr
                    .daemon_action_with_binary(
                        host_id,
                        "restart",
                        None,
                        *force,
                        binary.as_deref(),
                    )
                    .await
                    .map_err(|e| anyhow!(e))?;
                if as_json {
                    print_json(&val)?;
                } else {
                    println!("已向主机 `{host_id}` 下发重启 daemon 指令");
                    print_json(&val)?;
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::Stop {
            host_id,
            force,
            timeout,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                mgr.connect_and_wait(host_id, Duration::from_secs((*timeout).max(1)))
                    .await
                    .map_err(|e| anyhow!(e))?;
                let val = mgr
                    .daemon_action(host_id, "stop", None, *force)
                    .await
                    .map_err(|e| anyhow!(e))?;
                if as_json {
                    print_json(&val)?;
                } else {
                    println!("已停止主机 `{host_id}` 上的远端 zf daemon");
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::Update {
            host_id,
            binary,
            force,
            timeout,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                // 若远端当前可连接则先附着，便于查询 active_flows 与在线下发 daemon_restart；
                // 若因旧版本协议不兼容等原因未连接成功，继续交由 upgrade_remote 经 SSH/WSL 兜底完成升级。
                if let Err(err) = mgr
                    .connect_and_wait(host_id, Duration::from_secs((*timeout).max(1)))
                    .await
                {
                    eprintln!("[zf-host] 预连接主机 `{host_id}` 未就绪（{err}），继续尝试通过 SSH/WSL 执行原子升级");
                }
                let val = mgr
                    .upgrade_remote(host_id, binary.as_deref(), *force)
                    .await
                    .map_err(|e| anyhow!(e))?;
                if as_json {
                    print_json(&val)?;
                } else {
                    println!("主机 `{host_id}` 原子升级完成");
                    print_json(&val)?;
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::Rollback { host_id, data_dir } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                let val = mgr.rollback_remote(host_id).await.map_err(|e| anyhow!(e))?;
                if as_json {
                    print_json(&val)?;
                } else {
                    println!("主机 `{host_id}` 已原子回滚至 zf.prev");
                    print_json(&val)?;
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::Ports {
            host_id,
            timeout,
            data_dir,
        } => {
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                mgr.connect_and_wait(host_id, Duration::from_secs((*timeout).max(1)))
                    .await
                    .map_err(|e| anyhow!(e))?;
                let ports = mgr.list_ports(host_id).await.map_err(|e| anyhow!(e))?;
                if as_json {
                    print_json(&serde_json::to_value(&ports)?)?;
                } else {
                    println!("{}", format_ports_text(&ports));
                }
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
        HostCmd::Forward {
            host_id,
            spec,
            remote_host,
            local,
            timeout,
            data_dir,
        } => {
            let (validated_remote_host, remote_port, local_port) =
                parse_forward_spec(spec, remote_host.as_deref(), *local)?;
            let dir = resolve_data_dir(data_dir.as_ref());
            let mgr = HostManager::new(dir);
            let res = async {
                mgr.connect_and_wait(host_id, Duration::from_secs((*timeout).max(1)))
                    .await
                    .map_err(|e| anyhow!(e))?;
                // 临时 CLI 前台转发显式设 auto_restore = false，避免退出后残留持久化规则
                let dto = mgr
                    .start_port_forward_to(
                        host_id,
                        validated_remote_host.as_deref(),
                        remote_port,
                        local_port,
                        false,
                    )
                    .await
                    .map_err(|e| anyhow!(e))?;
                if as_json {
                    print_json(&serde_json::to_value(&dto)?)?;
                } else {
                    print_line_flush(&format_forward_text(&dto))?;
                }
                wait_for_shutdown_signal().await;
                let _ = mgr.stop_port_forward(host_id, &dto.rule_id).await;
                Ok(())
            }
            .await;
            mgr.shutdown_all().await;
            res
        }
    }
}

async fn enforce_remote_bot_policy_if_needed(
    mgr: &HostManager,
    host_id: &str,
    as_bot: Option<&str>,
    action: &str,
    workspace: Option<&str>,
    workflow: Option<&str>,
    target_ref: Option<&str>,
    summary: &str,
    as_json: bool,
) -> Result<bool> {
    let Some(bot_id) = as_bot.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(true);
    };
    let check_val = mgr
        .call(
            host_id,
            "bot_policy_check",
            serde_json::json!({
                "bot_id": bot_id,
                "action": action,
                "target_workspace": workspace,
                "target_workflow": workflow,
                "target_ref": target_ref,
                "summary": summary,
            }),
        )
        .await
        .map_err(|e| anyhow!(e))?;

    if check_val["decision"].as_str() != Some("allow") {
        let payload = serde_json::json!({
            "status": "policy_blocked",
            "host_id": host_id,
            "bot_id": bot_id,
            "action": action,
            "policy": check_val,
        });
        if as_json {
            print_json(&payload)?;
        } else {
            println!("{}", serde_json::to_string_pretty(&payload)?);
        }
        return Ok(false);
    }
    Ok(true)
}

/// 经由 `HostManager` 将 `zf ctl ... --host <host_id>` 路由到指定远端主机执行（绝不回退 `local`）。
pub async fn run_ctl_remote_command(
    host_id: &str,
    sub: &CtlCmd,
    as_bot: Option<&str>,
    data_dir: Option<&PathBuf>,
    as_json: bool,
) -> Result<()> {
    let dir = resolve_data_dir(data_dir);
    let mgr = HostManager::new(dir);

    let res = async {
        mgr.connect_and_wait(host_id, Duration::from_secs(DEFAULT_CONNECT_TIMEOUT_SECS))
            .await
            .map_err(|e| anyhow!(e))?;

        let val = match sub {
            CtlCmd::Overview => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "read_state",
                    None,
                    None,
                    None,
                    "ctl overview",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                let workspaces = mgr
                    .call(host_id, "list_workspaces", serde_json::json!({}))
                    .await
                    .map_err(|e| anyhow!(e))?;
                let flows = mgr
                    .call(host_id, "list_all_flows_overview", serde_json::json!({}))
                    .await
                    .map_err(|e| anyhow!(e))?;
                let approvals = mgr
                    .call(host_id, "list_approvals", serde_json::json!({}))
                    .await
                    .map_err(|e| anyhow!(e))?;
                let actions = mgr
                    .call(
                        host_id,
                        "action_list",
                        serde_json::json!({ "active_only": true }),
                    )
                    .await
                    .map_err(|e| anyhow!(e))?;
                let bots = mgr
                    .call(host_id, "bot_list", serde_json::json!({}))
                    .await
                    .map_err(|e| anyhow!(e))?;
                serde_json::json!({
                    "mode": "remote",
                    "host_id": host_id,
                    "workspace_count": workspaces.as_array().map(|a| a.len()).unwrap_or(0),
                    "flow_count": flows.as_array().map(|a| a.len()).unwrap_or(0),
                    "pending_approvals": approvals
                        .as_array()
                        .map(|a| a.iter().filter(|x| x["status"] == "pending").count())
                        .unwrap_or(0),
                    "active_actions": actions.as_array().map(|a| a.len()).unwrap_or(0),
                    "bot_count": bots.as_array().map(|a| a.len()).unwrap_or(0),
                })
            }
            CtlCmd::Flows { workspace } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "read_state",
                    workspace.as_deref(),
                    None,
                    None,
                    "ctl flows",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                match workspace {
                    Some(ws) => mgr
                        .call(
                            host_id,
                            "list_flows",
                            serde_json::json!({ "workspace_id": ws }),
                        )
                        .await
                        .map_err(|e| anyhow!(e))?,
                    None => mgr
                        .call(host_id, "list_all_flows_overview", serde_json::json!({}))
                        .await
                        .map_err(|e| anyhow!(e))?,
                }
            }
            CtlCmd::InspectFlow { workspace, flow } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "read_state",
                    Some(workspace),
                    None,
                    Some(flow),
                    "ctl inspect-flow",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                mgr.call(
                    host_id,
                    "get_flow_detail",
                    serde_json::json!({ "workspace_id": workspace, "flow_id": flow }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::StartFlow {
                workspace,
                workflow_yaml,
                inputs,
            } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "start_workflow",
                    Some(workspace),
                    None,
                    None,
                    "ctl start-flow",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                let yaml = std::fs::read_to_string(workflow_yaml)
                    .with_context(|| format!("读取工作流 YAML `{}` 失败", workflow_yaml.display()))?;
                let inputs_val: serde_json::Value = serde_json::from_str(inputs)?;
                mgr.call(
                    host_id,
                    "start_flow",
                    serde_json::json!({
                        "workspace_id": workspace,
                        "workflow_yaml": yaml,
                        "inputs": inputs_val,
                    }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::StartChat {
                workspace,
                runtime,
                model,
            } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "start_plain_chat",
                    Some(workspace),
                    None,
                    None,
                    "ctl start-chat",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                mgr.call(
                    host_id,
                    "start_plain_chat",
                    serde_json::json!({
                        "workspace_id": workspace,
                        "runtime_id": runtime,
                        "model_id": model,
                    }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::SteerFlow {
                workspace,
                flow,
                message,
            } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "steer_workflow",
                    Some(workspace),
                    None,
                    Some(flow),
                    message,
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                mgr.call(
                    host_id,
                    "chat_orchestrator",
                    serde_json::json!({
                        "workspace_id": workspace,
                        "flow_id": flow,
                        "message": message,
                    }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::RecoverFlow { workspace, flow } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "steer_workflow",
                    Some(workspace),
                    None,
                    Some(flow),
                    "ctl recover-flow",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                mgr.call(
                    host_id,
                    "recover_flow",
                    serde_json::json!({ "workspace_id": workspace, "flow_id": flow }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::Approvals { flow } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "read_state",
                    None,
                    None,
                    flow.as_deref(),
                    "ctl approvals",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                mgr.call(
                    host_id,
                    "list_approvals",
                    serde_json::json!({ "flow_id": flow }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::OptimizeWorkflow {
                bot,
                workflow,
                instruction,
                yaml_file,
            } => {
                let yaml_override = match yaml_file {
                    Some(p) => Some(std::fs::read_to_string(p)?),
                    None => None,
                };
                mgr.call(
                    host_id,
                    "bot_optimize_workflow",
                    serde_json::json!({
                        "bot_id": bot,
                        "workflow_id": workflow,
                        "instruction": instruction,
                        "current_yaml_override": yaml_override,
                    }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::Metrics { workspace, flow } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "metrics",
                    workspace.as_deref(),
                    None,
                    flow.as_deref(),
                    "ctl metrics",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                // 与 protocol.rs 中 get_metrics_summary 参数结构对齐（仅接收可选 flow_id）
                mgr.call(
                    host_id,
                    "get_metrics_summary",
                    serde_json::json!({ "flow_id": flow }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
            CtlCmd::Rsi { status } => {
                if !enforce_remote_bot_policy_if_needed(
                    &mgr,
                    host_id,
                    as_bot,
                    "read_state",
                    None,
                    None,
                    None,
                    "ctl rsi",
                    as_json,
                )
                .await?
                {
                    return Ok(());
                }
                mgr.call(
                    host_id,
                    "list_rsi_proposals",
                    serde_json::json!({ "status": status }),
                )
                .await
                .map_err(|e| anyhow!(e))?
            }
        };

        if as_json {
            print_json(&val)?;
        } else if let Some(s) = val.as_str() {
            println!("{s}");
        } else {
            print_json(&val)?;
        }
        Ok(())
    }
    .await;

    mgr.shutdown_all().await;
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_remote::model::{HostStatusSnapshot, PortForwardStatus};
    use zf_remote::TunnelVia;

    #[test]
    fn resolve_remote_host_target_handles_local_and_remote() {
        assert_eq!(resolve_remote_host_target(None), None);
        assert_eq!(resolve_remote_host_target(Some("")), None);
        assert_eq!(resolve_remote_host_target(Some("   ")), None);
        assert_eq!(resolve_remote_host_target(Some("local")), None);
        assert_eq!(resolve_remote_host_target(Some("LOCAL")), None);
        assert_eq!(
            resolve_remote_host_target(Some(" ssh:prod-dev ")),
            Some("ssh:prod-dev")
        );
        assert_eq!(
            resolve_remote_host_target(Some("pair:inst-1")),
            Some("pair:inst-1")
        );
    }

    #[test]
    fn validate_serve_listen_args_enforces_defaults_and_mutex() {
        // 默认未传 --listen 且无冲突标志
        assert!(validate_serve_listen_args(None, false, false, false, None)
            .unwrap()
            .is_none());

        // 未传 --listen 但传了监听专用选项必须报错
        assert!(validate_serve_listen_args(None, false, true, false, None).is_err());
        assert!(validate_serve_listen_args(None, false, false, true, None).is_err());
        assert!(
            validate_serve_listen_args(None, false, false, false, Some("wss://a.example.com"))
                .is_err()
        );

        // --listen 与 --attach 互斥
        assert!(validate_serve_listen_args(Some("127.0.0.1:17860"), true, false, false, None)
            .is_err());

        // --allow-public 与 --refuse-public 互斥
        assert!(
            validate_serve_listen_args(Some("0.0.0.0:17860"), false, true, true, None).is_err()
        );

        // 默认来源策略为 PrivateAndTailscale
        let parsed =
            validate_serve_listen_args(Some("0.0.0.0:17860"), false, false, false, None)
                .unwrap()
                .unwrap();
        assert_eq!(parsed.bind_addr, "0.0.0.0:17860".parse().unwrap());
        assert_eq!(parsed.access_scope, AccessScope::PrivateAndTailscale);
        assert_eq!(parsed.pairing_address, None);

        // 显式 --allow-public 与合法 wss:// 反代地址
        let pub_args = validate_serve_listen_args(
            Some("[::1]:0"),
            false,
            true,
            false,
            Some("wss://dev.example.com/zf"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(pub_args.access_scope, AccessScope::AllowPublic);
        assert_eq!(
            pub_args.pairing_address.as_deref(),
            Some("wss://dev.example.com/zf")
        );

        // 非法监听地址与非 wss:// 地址被拒绝
        assert!(validate_serve_listen_args(Some("not-an-addr"), false, false, false, None).is_err());
        assert!(
            validate_serve_listen_args(
                Some("127.0.0.1:17860"),
                false,
                false,
                false,
                Some("ws://insecure.example.com")
            )
            .is_err()
        );
        assert!(
            validate_serve_listen_args(
                Some("127.0.0.1:17860"),
                false,
                false,
                false,
                Some("wss://")
            )
            .is_err()
        );
        assert!(
            validate_serve_listen_args(
                Some("127.0.0.1:17860"),
                false,
                false,
                false,
                Some("wss://dev.example.com\n")
            )
            .is_err()
        );
    }

    #[test]
    fn configure_params_omit_unset_fields_and_check_ttl() {
        assert_eq!(
            build_remote_access_configure_params(false, false, false, None).unwrap(),
            None
        );
        // 仅传 --enable 时绝不包含 advertised_url: null，防止误清空服务端反代地址
        let enable_only =
            build_remote_access_configure_params(true, false, false, None)
                .unwrap()
                .unwrap();
        assert_eq!(enable_only, serde_json::json!({ "enabled": true }));

        let full = build_remote_access_configure_params(
            true,
            true,
            false,
            Some("wss://pair.example.com"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            full,
            serde_json::json!({
                "enabled": true,
                "access_scope": "allow_public",
                "advertised_url": "wss://pair.example.com",
            })
        );
        assert!(build_remote_access_configure_params(false, true, true, None).is_err());
        assert!(build_remote_access_configure_params(false, false, false, Some("http://bad")).is_err());

        assert_eq!(validate_pairing_ttl(None).unwrap(), None);
        assert_eq!(validate_pairing_ttl(Some(60)).unwrap(), Some(60));
        assert_eq!(validate_pairing_ttl(Some(3600)).unwrap(), Some(3600));
        assert!(validate_pairing_ttl(Some(59)).is_err());
        assert!(validate_pairing_ttl(Some(3601)).is_err());
    }

    #[test]
    fn parse_ssh_host_spec_supports_user_port_and_ipv6() {
        assert_eq!(
            parse_ssh_host_spec("devbox", None, None).unwrap(),
            ("devbox".to_string(), None, None)
        );
        assert_eq!(
            parse_ssh_host_spec("alice@example.com:2222", None, None).unwrap(),
            ("example.com".to_string(), Some("alice".to_string()), Some(2222))
        );
        assert_eq!(
            parse_ssh_host_spec("[::1]:2200", Some("root"), None).unwrap(),
            ("::1".to_string(), Some("root".to_string()), Some(2200))
        );
        assert_eq!(
            parse_ssh_host_spec("ssh:prod", None, Some(22)).unwrap(),
            ("prod".to_string(), None, Some(22))
        );
        assert!(parse_ssh_host_spec("alice@example.com", Some("bob"), None).is_err());
        assert!(parse_ssh_host_spec("example.com:2222", None, Some(22)).is_err());
        assert!(parse_ssh_host_spec("example.com:0", None, None).is_err());
        assert!(parse_ssh_host_spec("   ", None, None).is_err());
    }

    #[test]
    fn parse_forward_spec_enforces_loopback_and_conflict_checks() {
        assert_eq!(
            parse_forward_spec("3000", None, None).unwrap(),
            (Some("127.0.0.1".to_string()), 3000, None)
        );
        assert_eq!(
            parse_forward_spec("8080:3000", None, None).unwrap(),
            (Some("127.0.0.1".to_string()), 3000, Some(8080))
        );
        assert_eq!(
            parse_forward_spec("8080:[::1]:3000", None, None).unwrap(),
            (Some("::1".to_string()), 3000, Some(8080))
        );
        assert_eq!(
            parse_forward_spec("0:localhost:5173", None, None).unwrap(),
            (Some("localhost".to_string()), 5173, Some(0))
        );
        // 非回环远端目标必须被拒绝
        assert!(parse_forward_spec("8080:10.0.0.5:3000", None, None).is_err());
        assert!(parse_forward_spec("3000", Some("192.168.1.9"), None).is_err());
        // 参数冲突必须被拒绝
        assert!(parse_forward_spec("8080:3000", None, Some(9090)).is_err());
        assert!(parse_forward_spec("8080:127.0.0.1:3000", Some("localhost"), None).is_err());
        assert!(parse_forward_spec("0", None, None).is_err());
    }

    #[test]
    fn formatters_render_clean_output_without_secrets() {
        let status = RemoteAccessStatusDto {
            enabled: true,
            listening: true,
            bind_addr: "127.0.0.1".into(),
            port: 17860,
            active_port: Some(17860),
            access_scope: AccessScope::PrivateAndTailscale,
            advertised_url: Some("wss://dev.example.com".into()),
            host_name: "mac-studio".into(),
            instance_id: "inst-123".into(),
            spki_sha256: Some("a".repeat(64)),
            addresses: vec!["127.0.0.1:17860".into()],
            paired_device_count: 1,
            online_device_count: 0,
            active_pairing_expires_at: None,
            last_error: None,
        };
        let pairing = PairingSessionDto {
            uri: "zf://pair?v=1&id=inst-123&name=mac-studio&fp=abc&code=xyz&addrs=127.0.0.1:17860"
                .into(),
            short_code: "A1B2-C3D4".into(),
            spki_sha256: "a".repeat(64),
            expires_at: "2027-01-01T08:00:00Z".into(),
            addresses: vec!["127.0.0.1:17860".into()],
        };
        let banner = format_serve_listen_text("127.0.0.1:17860", &status, &pairing);
        assert!(banner.contains("127.0.0.1:17860"));
        assert!(banner.contains("A1B2-C3D4"));
        assert!(banner.contains("zf://pair?"));
        assert!(banner.contains("wss://dev.example.com"));

        let dev_txt = format_devices_text(
            &[PairedDeviceDto {
                device_id: "dev-01".into(),
                device_name: "Laptop".into(),
                client_os: "macos".into(),
                client_arch: "aarch64".into(),
                paired_at: "2027-01-01T07:00:00Z".into(),
                last_seen_at: None,
                online: false,
                revoked_at: None,
            }],
            true,
        );
        assert!(dev_txt.contains("dev-01"));
        assert!(dev_txt.contains("离线"));
        assert!(dev_txt.contains("未运行"));
        assert!(!dev_txt.contains("token"));

        let inv_txt = format_inventory_text(&HostInventoryDto {
            hosts: vec![HostRecord::new_ssh_ad_hoc("prod", "prod.example.com")],
            statuses: vec![HostStatusSnapshot::disconnected("ssh:prod.example.com")],
            ssh_config_hosts: vec![],
            wsl_distros: vec![],
            wsl_supported: false,
            local_remote_bins_dir: "/tmp/bins".into(),
        });
        assert!(inv_txt.contains("ssh:prod.example.com"));

        let fwd_txt = format_forward_text(&ActiveForwardDto {
            rule_id: "pf-1".into(),
            host_id: "ssh:prod".into(),
            remote_host: "127.0.0.1".into(),
            remote_port: 3000,
            local_port: 13000,
            status: PortForwardStatus::Active,
            error: None,
            auto_restore: false,
            via: TunnelVia::SshControlMaster,
        });
        assert!(fwd_txt.contains("127.0.0.1:13000 -> 127.0.0.1:3000"));
        assert!(fwd_txt.contains("Ctrl+C"));

        let ports_txt = format_ports_text(&[ListeningPortDto {
            port: 5173,
            bind_addr: "127.0.0.1".into(),
            pid: Some(42),
            process_name: Some("vite".into()),
            command_preview: Some("vite --port 5173".into()),
            cwd: None,
            workspace_id: None,
            protocol_hint: "http".into(),
        }]);
        assert!(ports_txt.contains(":5173"));
        assert!(ports_txt.contains("vite"));
    }
}

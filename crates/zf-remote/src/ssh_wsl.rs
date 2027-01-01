//! SSH / WSL 远端传输层：支持 Unix `ControlMaster` 连接复用、环境探活与 `zf serve --attach` 拉起。
//!
//! 安全与跨平台约束：
//! - Unix 上优先在 `<data_dir>/ssh-ctl/<blake3_16hex>.sock`（`0700`）启用 `ControlMaster=auto`，
//!   超出 92 字节时自动回退至安全临时目录（拒绝符号链接，防止 macOS 104 字节 `sun_path` 截断）；
//! - Windows 上严格跳过 `ControlMaster`，且每个 `tokio::process::Command` 均显式设置 `CREATE_NO_WINDOW`；
//! - 所有 SSH 目标字段与 `ssh_extra_args` 均防范参数注入，地址参数统一以 `--` 分隔。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::process::{Child, Command};

use crate::model::{HostKind, HostRecord, RemoteProbeResult};

const PROBE_PREFIX: &str = "@@ZF_PROBE@@";

/// OpenSSH 创建控制套接字时会追加 `.<16 随机字符>`（17 字节），须按平台预留 `sun_path` 余量。
#[cfg(target_os = "macos")]
const MAX_CTL_SOCKET_PATH_BYTES: usize = 86;
#[cfg(not(target_os = "macos"))]
const MAX_CTL_SOCKET_PATH_BYTES: usize = 90;

/// 远端执行前统一清理的本地 ZeroFlow 环境变量列表，避免本地配置污染远端。
pub(crate) const LOCAL_ZF_ENV_VARS: &str = "USERPROFILE ZEROFLOW_HOME ZEROFLOW_BUILTINS_ROOT ZEROFLOW_AGENTS_SKILLS_DIR ZEROFLOW_CONTRACTS_DIR ZEROFLOW_BUNDLED_PLUGINS_DIR ZEROFLOW_PLUGINS_DIR ZEROFLOW_PLUGIN_SDK_ENTRY ZF_BIN ZF_SOCKET ZF_RUN_TOKEN";

/// `zf serve --info` 扩展探针 JSON 的解析结果（所有新增字段均可缺省以兼容旧版远端二进制）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedProbeInfo {
    pub protocol: Option<u32>,
    pub version: Option<String>,
    pub build_id: Option<String>,
    pub target: Option<String>,
    pub supports_attach: bool,
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub binary_path: Option<String>,
    pub has_prev_backup: bool,
}

/// 远端探活完整输出（包含工具链检查、`zf serve --info` 元数据及自带动态插件状态）。
#[derive(Debug, Clone)]
pub struct ProbeOutcome {
    pub os: String,
    pub arch: String,
    pub hostname: String,
    pub username: String,
    pub home_dir: String,
    pub zf_binary: Option<String>,
    pub zf_version: Option<String>,
    pub zf_protocol: Option<u32>,
    pub zf_build_id: Option<String>,
    pub zf_target: Option<String>,
    pub supports_attach: bool,
    pub daemon_running: bool,
    pub daemon_pid: Option<u32>,
    pub binary_path: Option<String>,
    pub has_prev_backup: bool,
    pub remote_plugins_dir: Option<String>,
    pub remote_plugins_version: Option<String>,
    pub remote_plugins_fingerprint: Option<String>,
    pub remote_plugins_target: Option<String>,
    pub remote_plugins_names: Vec<String>,
    pub has_cargo: bool,
    pub has_tar: bool,
    pub has_curl: bool,
    pub has_cc: bool,
    pub checked_paths: Vec<String>,
    pub raw_logs: Vec<String>,
}

impl ProbeOutcome {
    /// 转换为对外展示与持久化的 `RemoteProbeResult`。
    pub fn into_remote_probe_result(
        &self,
        reachable: bool,
        message: impl Into<String>,
        local_deploy_candidate: Option<String>,
    ) -> RemoteProbeResult {
        RemoteProbeResult {
            reachable,
            os: Some(self.os.clone()),
            arch: Some(self.arch.clone()),
            hostname: Some(self.hostname.clone()),
            username: if self.username.is_empty() {
                None
            } else {
                Some(self.username.clone())
            },
            home_dir: if self.home_dir.is_empty() {
                None
            } else {
                Some(self.home_dir.clone())
            },
            zf_binary: self.zf_binary.clone(),
            zf_version: self.zf_version.clone(),
            zf_protocol: self.zf_protocol,
            zf_build_id: self.zf_build_id.clone(),
            supports_attach: self.supports_attach,
            daemon_running: self.daemon_running,
            daemon_pid: self.daemon_pid,
            has_prev_backup: self.has_prev_backup,
            local_deploy_candidate,
            message: message.into(),
            logs: self.raw_logs.clone(),
        }
    }
}

/// 使用单引号安全转义 POSIX Shell 参数。
pub fn posix_shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// 规范化远端操作系统名称。
pub fn normalize_os(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("linux") {
        "linux".into()
    } else if lower.contains("darwin") || lower.contains("macos") {
        "macos".into()
    } else if lower.contains("mingw")
        || lower.contains("msys")
        || lower.contains("cygwin")
        || lower.contains("windows")
    {
        "windows".into()
    } else {
        lower
    }
}

/// 规范化远端 CPU 架构名称。
pub fn normalize_arch(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" | "x64" => "x86_64".into(),
        "aarch64" | "arm64" => "aarch64".into(),
        other => other.to_string(),
    }
}

/// 计算指定宿主与数据目录对应的 `ControlMaster` Unix Domain Socket 路径。
///
/// 哈希中同时混入 `data_dir` 与 `host_id`，避免不同数据目录回退到同一临时目录时发生冲突。
/// 当主路径超过平台安全字节数或包含空白、`'`、`"`、`\`、`%`、控制字符时，回退至按真实 UID 隔离的 `/tmp/zf-{euid}/{hash}.sock`。
pub fn control_socket_path(data_dir: &Path, host_id: &str) -> PathBuf {
    let digest = blake3::hash(format!("{}\0{}", data_dir.display(), host_id).as_bytes());
    let hex_str = digest.to_hex();
    let short_hash = &hex_str[..16];
    let file_name = format!("{short_hash}.sock");

    let primary = data_dir.join("ssh-ctl").join(&file_name);
    if path_byte_len(&primary) <= MAX_CTL_SOCKET_PATH_BYTES
        && !has_unsafe_control_path_chars(&primary)
    {
        return primary;
    }

    #[cfg(unix)]
    {
        let euid = current_euid();
        PathBuf::from(format!("/tmp/zf-{euid}")).join(&file_name)
    }

    #[cfg(not(unix))]
    std::env::temp_dir().join("zf-ssh").join(&file_name)
}

fn path_byte_len(path: &Path) -> usize {
    path.as_os_str().as_encoded_bytes().len()
}

fn has_unsafe_control_path_chars(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().iter().any(|&b| {
        b <= 0x20 || b == 0x7f || matches!(b, b'\'' | b'"' | b'\\' | b'%')
    })
}

/// 获取当前进程真实有效 UID（不使用可伪造的 `UID` / `USER` 环境变量）。
#[cfg(unix)]
pub(crate) fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

#[cfg(unix)]
struct OwnedFd(libc::c_int);

#[cfg(unix)]
impl Drop for OwnedFd {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.0);
        }
    }
}

/// 在 Unix 上创建并严格加固 `ControlMaster` 套接字目录：
/// 使用 `mode(0o700)` 创建 → `O_RDONLY | O_DIRECTORY | O_NOFOLLOW` 打开 → `fstat` 校验归属 `euid` → `fchmod(fd, 0o700)`。
#[cfg(unix)]
pub(crate) fn ensure_control_socket_dir(sock_path: &Path) -> Result<()> {
    use std::ffi::CString;
    use std::fs::{self, DirBuilder};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};

    let Some(parent) = sock_path.parent() else {
        bail!(
            "SSH ControlMaster 套接字路径缺少父目录: {}",
            sock_path.display()
        );
    };

    if let Err(err) = DirBuilder::new().recursive(true).mode(0o700).create(parent) {
        if err.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(err).with_context(|| {
                format!(
                    "创建 SSH ControlMaster 套接字目录失败: {}",
                    parent.display()
                )
            });
        }
    }

    let c_parent = CString::new(parent.as_os_str().as_bytes()).map_err(|_| {
        anyhow::anyhow!(
            "SSH ControlMaster 套接字目录路径包含非法 NUL 字节: {}",
            parent.display()
        )
    })?;
    let raw_fd = unsafe {
        libc::open(
            c_parent.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if raw_fd < 0 {
        let io_err = std::io::Error::last_os_error();
        bail!(
            "拒绝打开 SSH ControlMaster 套接字目录（可能为符号链接或非目录）{}: {io_err}",
            parent.display()
        );
    }
    let dir_fd = OwnedFd(raw_fd);

    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dir_fd.0, &mut stat) } != 0 {
        let io_err = std::io::Error::last_os_error();
        bail!(
            "校验 SSH ControlMaster 套接字目录元数据失败 {}: {io_err}",
            parent.display()
        );
    }
    if (stat.st_mode & libc::S_IFMT) != libc::S_IFDIR {
        bail!(
            "SSH ControlMaster 套接字父路径不是目录: {}",
            parent.display()
        );
    }
    let euid = current_euid();
    if stat.st_uid != euid {
        bail!(
            "SSH ControlMaster 套接字目录归属用户不匹配（预期 uid={euid}，实际 uid={}）: {}",
            stat.st_uid,
            parent.display()
        );
    }
    if unsafe { libc::fchmod(dir_fd.0, 0o700) } != 0 {
        let io_err = std::io::Error::last_os_error();
        bail!(
            "无法将 SSH ControlMaster 套接字目录权限收敛为 0700 {}: {io_err}",
            parent.display()
        );
    }

    if let Ok(meta) = fs::symlink_metadata(sock_path) {
        if meta.file_type().is_symlink() {
            bail!(
                "拒绝使用符号链接作为 SSH ControlMaster 套接字: {}",
                sock_path.display()
            );
        }
        if !meta.file_type().is_socket() {
            bail!(
                "拒绝使用非套接字文件作为 SSH ControlMaster 路径: {}",
                sock_path.display()
            );
        }
        if meta.uid() != euid {
            bail!(
                "SSH ControlMaster 套接字归属用户不匹配（预期 uid={euid}，实际 uid={}）: {}",
                meta.uid(),
                sock_path.display()
            );
        }
    }
    Ok(())
}

/// 校验远端自定义 `zf` 二进制路径：必须为绝对路径（`/…`）或家目录相对路径（`~/…`），
/// 禁止控制字符、前导 `-`、裸相对路径或以 `/` 结尾的目录路径。
pub fn validate_remote_binary_path(remote_binary_path: Option<&str>) -> Result<Option<&str>> {
    let Some(trimmed) = remote_binary_path.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    validate_no_control_chars(trimmed, "远端二进制路径 (remote_binary_path)")?;
    if trimmed.starts_with('-') {
        bail!("远端二进制路径不能以 '-' 开头：{trimmed}");
    }
    if !(trimmed.starts_with('/') || trimmed.starts_with("~/")) {
        bail!("远端二进制路径必须是绝对路径（/...）或家目录路径（~/...）：{trimmed}");
    }
    if trimmed.ends_with('/') {
        bail!("远端二进制路径必须指向文件而非目录：{trimmed}");
    }
    Ok(Some(trimmed))
}

fn validate_no_control_chars(value: &str, label: &str) -> Result<()> {
    if value.chars().any(char::is_control) {
        bail!("{label} 不能包含控制字符");
    }
    Ok(())
}

fn validate_safe_ssh_token(value: &str, label: &str) -> Result<()> {
    validate_no_control_chars(value, label)?;
    if value.chars().any(char::is_whitespace) {
        bail!("{label} 不能包含空白字符");
    }
    if value.starts_with('-') {
        bail!("{label} 不能以 '-' 开头，以防范参数注入");
    }
    Ok(())
}

/// 校验并构造 SSH 目标地址（`[user@]host`），拦截前导 `-` 与空白/控制字符注入。
pub fn ssh_destination(host: &HostRecord) -> Result<String> {
    if host.kind != HostKind::Ssh {
        bail!("主机 `{}` 不是 SSH 类型，无法构建 SSH 目标地址", host.name);
    }
    let ssh_host = host
        .ssh_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("SSH 目标缺少主机地址 (ssh_host)"))?;
    validate_safe_ssh_token(ssh_host, "SSH 主机地址 (ssh_host)")?;

    match host
        .ssh_user
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        Some(user) if !ssh_host.contains('@') => {
            validate_safe_ssh_token(user, "SSH 用户名 (ssh_user)")?;
            Ok(format!("{user}@{ssh_host}"))
        }
        _ => Ok(ssh_host.to_string()),
    }
}

/// 构造可供 Shell 命令与端口转发复用的 SSH 基础参数（Unix 自动开启 `ControlMaster`）。
///
/// 返回列表不含 `-T`、`--` 与目标地址，调用方可在尾部追加 `-N -L ...` 或 `-- <dest> <cmd>`。
pub fn build_ssh_base_args(
    host: &HostRecord,
    data_dir: &Path,
    compress: bool,
) -> Result<Vec<String>> {
    // 提前校验 host 类型、ssh_host 与 ssh_user 安全性
    let _ = ssh_destination(host)?;

    let mut args = vec![
        "-o".to_string(),
        "BatchMode=yes".to_string(),
        "-o".to_string(),
        "ConnectTimeout=15".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=15".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=3".to_string(),
        "-o".to_string(),
        "StrictHostKeyChecking=accept-new".to_string(),
    ];

    if compress {
        args.push("-C".to_string());
    }

    #[cfg(unix)]
    {
        let sock = control_socket_path(data_dir, &host.id);
        ensure_control_socket_dir(&sock)?;
        args.push("-o".to_string());
        args.push("ControlMaster=auto".to_string());
        args.push("-o".to_string());
        args.push(format!("ControlPath={}", sock.display()));
        args.push("-o".to_string());
        args.push("ControlPersist=600".to_string());
    }

    #[cfg(windows)]
    {
        let _ = data_dir;
    }

    if let Some(port) = host.ssh_port.filter(|&p| p > 0) {
        args.push("-p".to_string());
        args.push(port.to_string());
    }

    if let Some(id_file) = host
        .ssh_identity_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_no_control_chars(id_file, "SSH 私钥路径 (ssh_identity_file)")?;
        args.push("-i".to_string());
        args.push(id_file.to_string());
    }

    if let Some(jump) = host
        .ssh_proxy_jump
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        validate_safe_ssh_token(jump, "SSH 跳板机 (ssh_proxy_jump)")?;
        args.push("-J".to_string());
        args.push(jump.to_string());
    }

    for extra in &host.ssh_extra_args {
        let trimmed = extra.trim();
        if trimmed.is_empty() {
            continue;
        }
        validate_no_control_chars(trimmed, "SSH 附加参数 (ssh_extra_args)")?;
        if trimmed == "--" {
            bail!("SSH 附加参数 (ssh_extra_args) 不允许包含独立的 `--` 分隔符");
        }
        args.push(trimmed.to_string());
    }

    Ok(args)
}

/// 解析 `zf serve --info` 输出的 JSON（兼容扩展 v2 字段与旧版 v1 字段）。
pub fn parse_probe_info_json(raw_info: &str) -> ParsedProbeInfo {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_info.trim()) else {
        return ParsedProbeInfo::default();
    };
    ParsedProbeInfo {
        protocol: val
            .get("protocol")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok()),
        version: val
            .get("version")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
        build_id: val
            .get("build_id")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
        target: val
            .get("target")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        supports_attach: val
            .get("supports_attach")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        daemon_running: val
            .get("daemon_running")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        daemon_pid: val
            .get("daemon_pid")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok()),
        binary_path: val
            .get("binary_path")
            .and_then(|v| v.as_str())
            .map(ToString::to_string),
        has_prev_backup: val
            .get("has_prev_backup")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    }
}

/// 构建在远端执行 POSIX `sh -lc <script>` 的子进程命令（SSH 或 WSL）。
pub fn build_remote_shell_command(
    host: &HostRecord,
    data_dir: &Path,
    posix_script: &str,
) -> Result<Command> {
    build_remote_shell_command_opts(host, data_dir, posix_script, false)
}

/// 构建开启压缩选项的远端命令（用于大文件或源码 tar 传输，SSH 开启 `-C`）。
pub fn build_remote_shell_command_compressed(
    host: &HostRecord,
    data_dir: &Path,
    posix_script: &str,
) -> Result<Command> {
    build_remote_shell_command_opts(host, data_dir, posix_script, true)
}

fn build_remote_shell_command_opts(
    host: &HostRecord,
    data_dir: &Path,
    posix_script: &str,
    compress: bool,
) -> Result<Command> {
    // 严格去除 Windows CRLF 中的 `\r`，避免远端 POSIX `sh` 将 `\r` 误判为命令参数
    let normalized_script = posix_script.replace('\r', "");
    match host.kind {
        HostKind::Ssh => {
            let base_args = build_ssh_base_args(host, data_dir, compress)?;
            let destination = ssh_destination(host)?;
            let mut cmd = Command::new("ssh");
            #[cfg(windows)]
            cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW);
            cmd.arg("-T");
            cmd.args(base_args);
            cmd.arg("--");
            cmd.arg(destination);
            cmd.arg(format!("sh -lc {}", posix_shell_quote(&normalized_script)));
            Ok(cmd)
        }
        HostKind::Wsl => {
            #[cfg(not(windows))]
            {
                let _ = (data_dir, normalized_script, compress);
                bail!("仅 Windows 宿主支持 WSL 远程连接");
            }
            #[cfg(windows)]
            {
                let _ = (data_dir, compress);
                let distro = host
                    .wsl_distro
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("WSL 目标缺少发行版名称 (wsl_distro)"))?;
                validate_no_control_chars(distro, "WSL 发行版名称 (wsl_distro)")?;
                if distro.starts_with('-') {
                    bail!("WSL 发行版名称 (wsl_distro) 不能以 '-' 开头");
                }

                let mut cmd = Command::new("wsl.exe");
                // 尽早设置 CREATE_NO_WINDOW，防止 Windows Release 下弹出黑框
                cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW);
                cmd.args(["-d", distro]);
                if let Some(user) = host
                    .wsl_user
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                {
                    validate_safe_ssh_token(user, "WSL 用户名 (wsl_user)")?;
                    cmd.args(["-u", user]);
                }
                // 必须使用 `--exec`（而非 `--`），避免 WSL 先经过默认登录 Shell 二次展开 `$VAR`
                cmd.args(["--exec", "sh", "-lc", &normalized_script]);
                cmd.env("WSL_UTF8", "1");
                Ok(cmd)
            }
        }
        HostKind::Local | HostKind::Paired => {
            bail!(
                "不支持通过 SSH/WSL 通道执行 {:?} 类型主机（{}）的远端命令",
                host.kind,
                host.name
            );
        }
    }
}

/// 在 Unix 上静默关闭指定主机的 `ControlMaster` 复用连接（Windows 为空操作）。
pub async fn close_control_master(host: &HostRecord, data_dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        if host.kind != HostKind::Ssh {
            return;
        }
        let sock = control_socket_path(data_dir, &host.id);
        let Ok(meta) = std::fs::symlink_metadata(&sock) else {
            return;
        };
        if meta.file_type().is_symlink()
            || !meta.file_type().is_socket()
            || meta.uid() != current_euid()
        {
            return;
        }
        let Ok(destination) = ssh_destination(host) else {
            return;
        };
        // 仅非 Windows 平台编译执行（cfg(not(windows)) / #[cfg(unix)]）
        let mut cmd = Command::new("ssh");
        cmd.arg("-S")
            .arg(&sock)
            .args(["-O", "exit", "--"])
            .arg(destination)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), cmd.status()).await;
    }

    #[cfg(windows)]
    {
        let _ = (host, data_dir);
    }
}

/// 合并 `zf serve --info` 的 `has_prev_backup` 与文件系统探测回退结果，
/// 确保自定义 `remote_binary_path` 对应的 `$FOUND.prev` 不会被服务端 JSON 的 `false` 覆盖。
pub(crate) fn merge_has_prev_backup(info_has_prev: bool, probe_has_prev_fallback: bool) -> bool {
    info_has_prev || probe_has_prev_fallback
}

/// 构造远端环境探活 POSIX Shell 脚本（同时探测 `zf` 二进制与自带动态插件状态）。
pub fn build_probe_remote_script(remote_binary_path: Option<&str>) -> Result<String> {
    let explicit_bin = validate_remote_binary_path(remote_binary_path)?
        .map(posix_shell_quote)
        .unwrap_or_else(|| "''".to_string());

    Ok(format!(
        r#"
unset {LOCAL_ZF_ENV_VARS}
export PATH="$HOME/.zeroflow-server/bin:$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:$PATH"
echo "{PROBE_PREFIX}OS=$(uname -s 2>/dev/null || echo unknown)"
echo "{PROBE_PREFIX}ARCH=$(uname -m 2>/dev/null || echo unknown)"
echo "{PROBE_PREFIX}HOSTNAME=$(hostname 2>/dev/null || uname -n 2>/dev/null || echo unknown)"
echo "{PROBE_PREFIX}USER=$(whoami 2>/dev/null || echo "${{USER:-unknown}}")"
echo "{PROBE_PREFIX}HOME=$HOME"
EXPLICIT={explicit_bin}
FOUND=""
INFO=""
CHECKED=""
check_bin() {{
  cand="$1"
  [ -z "$cand" ] && return 1
  if [ -z "$CHECKED" ]; then CHECKED="$cand"; else CHECKED="$CHECKED:$cand"; fi
  if [ -x "$cand" ] && [ -f "$cand" ]; then
    out=$("$cand" serve --info 2>/dev/null || true)
    case "$out" in
      *'"protocol"'*)
        FOUND="$cand"
        INFO="$out"
        return 0
        ;;
    esac
  fi
  return 1
}}
if [ -n "$EXPLICIT" ]; then
  case "$EXPLICIT" in
    "~/"*) EXPLICIT="$HOME/${{EXPLICIT#~/}}" ;;
  esac
  check_bin "$EXPLICIT" || true
fi
if [ -z "$FOUND" ]; then
  for c in "$HOME/.zeroflow-server/bin/zf" "$HOME/.cargo/bin/zf" "$HOME/.local/bin/zf" "/usr/local/bin/zf"; do
    check_bin "$c" && break || true
  done
fi
if [ -z "$FOUND" ]; then
  which_zf=$(command -v zf 2>/dev/null || true)
  if [ -n "$which_zf" ]; then
    check_bin "$which_zf" || true
  fi
fi
HAS_PREV=0
if [ -n "$FOUND" ] && [ -f "$FOUND.prev" ]; then HAS_PREV=1; fi
PDIR=""
if [ -n "$FOUND" ]; then
  FDIR=$(dirname -- "$FOUND")
  if [ -d "$FDIR/zf-plugins" ]; then
    PDIR="$FDIR/zf-plugins"
  elif [ -d "$FDIR/../zf-plugins" ]; then
    PDIR="$FDIR/../zf-plugins"
  fi
fi
if [ -z "$PDIR" ] && [ -d "$HOME/.zeroflow-server/zf-plugins" ]; then
  PDIR="$HOME/.zeroflow-server/zf-plugins"
fi
PVER=""
PFP=""
PTGT=""
PNAMES=""
if [ -n "$PDIR" ] && [ -d "$PDIR" ]; then
  if [ -f "$PDIR/.bundle-meta" ]; then
    PVER=$(awk -F= '$1=="version"{{print $2; exit}}' "$PDIR/.bundle-meta" 2>/dev/null | tr -d '\r' || true)
    PFP=$(awk -F= '$1=="fingerprint"{{print $2; exit}}' "$PDIR/.bundle-meta" 2>/dev/null | tr -d '\r' || true)
    PTGT=$(awk -F= '$1=="target"{{print $2; exit}}' "$PDIR/.bundle-meta" 2>/dev/null | tr -d '\r' || true)
  fi
  for d in "$PDIR"/*; do
    [ -d "$d" ] || continue
    [ -f "$d/zpf.toml" ] || continue
    bname=$(basename -- "$d")
    has_lib=0
    for f in "$d/lib/"*.so "$d/lib/"*.dylib "$d/lib/"*.dll; do
      if [ -f "$f" ]; then has_lib=1; break; fi
    done
    if [ "$has_lib" -eq 1 ]; then
      if [ -z "$PNAMES" ]; then PNAMES="$bname"; else PNAMES="$PNAMES,$bname"; fi
    fi
  done
fi
echo "{PROBE_PREFIX}CHECKED=$CHECKED"
echo "{PROBE_PREFIX}ZF_BIN=$FOUND"
echo "{PROBE_PREFIX}ZF_INFO=$INFO"
echo "{PROBE_PREFIX}HAS_PREV=$HAS_PREV"
echo "{PROBE_PREFIX}PLUGINS_DIR=$PDIR"
echo "{PROBE_PREFIX}PLUGINS_VERSION=$PVER"
echo "{PROBE_PREFIX}PLUGINS_FINGERPRINT=$PFP"
echo "{PROBE_PREFIX}PLUGINS_TARGET=$PTGT"
echo "{PROBE_PREFIX}PLUGINS_NAMES=$PNAMES"
echo "{PROBE_PREFIX}HAS_CARGO=$(command -v cargo >/dev/null 2>&1 && echo 1 || echo 0)"
echo "{PROBE_PREFIX}HAS_TAR=$(command -v tar >/dev/null 2>&1 && echo 1 || echo 0)"
echo "{PROBE_PREFIX}HAS_CURL=$((command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1) && echo 1 || echo 0)"
echo "{PROBE_PREFIX}HAS_CC=$((command -v cc >/dev/null 2>&1 || command -v gcc >/dev/null 2>&1 || command -v clang >/dev/null 2>&1) && echo 1 || echo 0)"
"#
    ))
}

/// 探测远端主机环境并按优先级定位可用的 `zf` 二进制及守护进程状态。
pub async fn probe_remote(host: &HostRecord, data_dir: &Path) -> Result<ProbeOutcome> {
    let probe_script = build_probe_remote_script(host.remote_binary_path.as_deref())?;

    let mut cmd = build_remote_shell_command(host, data_dir, &probe_script)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(25), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("探测远端主机超时（25s），请检查网络或认证配置"))?
        .with_context(|| format!("执行远端探活命令失败（{}）", host.display_address()))?;

    let stdout_str = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr_str = String::from_utf8_lossy(&output.stderr).to_string();

    let mut raw_logs = Vec::new();
    for line in stderr_str.lines() {
        let t = line.trim();
        if !t.is_empty() {
            raw_logs.push(format!("[stderr] {t}"));
        }
    }

    let mut os = String::new();
    let mut arch = String::new();
    let mut hostname = String::new();
    let mut username = String::new();
    let mut home_dir = String::new();
    let mut zf_binary: Option<String> = None;
    let mut zf_info_raw: Option<String> = None;
    let mut has_prev_fallback = false;
    let mut remote_plugins_dir: Option<String> = None;
    let mut remote_plugins_version: Option<String> = None;
    let mut remote_plugins_fingerprint: Option<String> = None;
    let mut remote_plugins_target: Option<String> = None;
    let mut remote_plugins_names: Vec<String> = Vec::new();
    let mut has_cargo = false;
    let mut has_tar = false;
    let mut has_curl = false;
    let mut has_cc = false;
    let mut checked_paths = Vec::new();

    for line in stdout_str.lines() {
        let cleaned = line.trim_end_matches('\r');
        if let Some(rest) = cleaned.strip_prefix(PROBE_PREFIX) {
            if let Some((k, v)) = rest.split_once('=') {
                let val = v.trim();
                match k {
                    "OS" => os = normalize_os(val),
                    "ARCH" => arch = normalize_arch(val),
                    "HOSTNAME" => hostname = val.to_string(),
                    "USER" => username = val.to_string(),
                    "HOME" => home_dir = val.to_string(),
                    "ZF_BIN" if !val.is_empty() => zf_binary = Some(val.to_string()),
                    "ZF_INFO" if !val.is_empty() => zf_info_raw = Some(val.to_string()),
                    "HAS_PREV" => has_prev_fallback = val == "1",
                    "PLUGINS_DIR" if !val.is_empty() => remote_plugins_dir = Some(val.to_string()),
                    "PLUGINS_VERSION" if !val.is_empty() => {
                        remote_plugins_version = Some(val.to_string())
                    }
                    "PLUGINS_FINGERPRINT" if !val.is_empty() => {
                        remote_plugins_fingerprint = Some(val.to_string())
                    }
                    "PLUGINS_TARGET" if !val.is_empty() => {
                        remote_plugins_target = Some(val.to_string())
                    }
                    "PLUGINS_NAMES" if !val.is_empty() => {
                        remote_plugins_names = val
                            .split(',')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect();
                        remote_plugins_names.sort();
                        remote_plugins_names.dedup();
                    }
                    "HAS_CARGO" => has_cargo = val == "1",
                    "HAS_TAR" => has_tar = val == "1",
                    "HAS_CURL" => has_curl = val == "1",
                    "HAS_CC" => has_cc = val == "1",
                    "CHECKED" if !val.is_empty() => {
                        checked_paths = val
                            .split(':')
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect();
                    }
                    _ => {}
                }
            }
        } else if !cleaned.trim().is_empty() {
            raw_logs.push(format!("[stdout] {}", cleaned.trim()));
        }
    }

    if !output.status.success() && os.is_empty() {
        let err_tail = if stderr_str.trim().is_empty() {
            format!("进程退出码 {:?}", output.status.code())
        } else {
            stderr_str.trim().to_string()
        };
        bail!("连接远端主机失败：{err_tail}");
    }

    let parsed_info = zf_info_raw
        .as_deref()
        .map(parse_probe_info_json)
        .unwrap_or_default();

    Ok(ProbeOutcome {
        os: if os.is_empty() { "linux".into() } else { os },
        arch: if arch.is_empty() { "x86_64".into() } else { arch },
        hostname: if hostname.is_empty() {
            host.name.clone()
        } else {
            hostname
        },
        username,
        home_dir,
        zf_binary,
        zf_version: parsed_info.version,
        zf_protocol: parsed_info.protocol,
        zf_build_id: parsed_info.build_id,
        zf_target: parsed_info.target,
        supports_attach: parsed_info.supports_attach,
        daemon_running: parsed_info.daemon_running,
        daemon_pid: parsed_info.daemon_pid,
        binary_path: parsed_info.binary_path,
        has_prev_backup: merge_has_prev_backup(parsed_info.has_prev_backup, has_prev_fallback),
        remote_plugins_dir,
        remote_plugins_version,
        remote_plugins_fingerprint,
        remote_plugins_target,
        remote_plugins_names,
        has_cargo,
        has_tar,
        has_curl,
        has_cc,
        checked_paths,
        raw_logs,
    })
}

/// 构建远端 `zf serve --attach` 启动脚本（供单测与 `spawn_remote_attach` 共用）。
pub fn build_remote_attach_script(host: &HostRecord, remote_zf_bin: &str) -> String {
    let data_dir_arg = host
        .remote_data_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|d| format!(" --data-dir {}", posix_shell_quote(d)))
        .unwrap_or_default();

    let quoted_bin = posix_shell_quote(remote_zf_bin);
    format!(
        r#"unset {LOCAL_ZF_ENV_VARS}
export PATH="$HOME/.zeroflow-server/bin:$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:$PATH"
BIN_DIR=$(dirname -- {quoted_bin})
if [ ! -d "$BIN_DIR/zf-plugins" ] && [ ! -d "$BIN_DIR/../zf-plugins" ] && [ -d "$HOME/.zeroflow-server/zf-plugins" ]; then
  export ZEROFLOW_BUNDLED_PLUGINS_DIR="$HOME/.zeroflow-server/zf-plugins"
fi
exec {quoted_bin} serve --attach{data_dir_arg}"#
    )
}

/// 在远端登录 Shell 环境中拉起 `zf serve --attach`，彻底隔离本地 ZeroFlow 环境变量。
pub fn spawn_remote_attach(
    host: &HostRecord,
    data_dir: &Path,
    remote_zf_bin: &str,
) -> Result<Child> {
    let script = build_remote_attach_script(host, remote_zf_bin);
    let mut cmd = build_remote_shell_command(host, data_dir, &script)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    cmd.spawn()
        .with_context(|| format!("拉起远端 `zf serve --attach` 失败（{}）", host.display_address()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_command_enables_control_master_on_unix_and_sets_keepalive() {
        let host = HostRecord::sample_ssh("prod", "10.0.0.5");
        let data_dir = tempfile::tempdir().unwrap();
        let args = build_ssh_base_args(&host, data_dir.path(), false).unwrap();
        assert!(args.windows(2).any(|w| w == ["-o", "ServerAliveInterval=15"]));
        #[cfg(unix)]
        {
            assert!(args.windows(2).any(|w| w == ["-o", "ControlMaster=auto"]));
            assert!(args.windows(2).any(|w| w == ["-o", "ControlPersist=600"]));
            assert!(args.iter().any(|a| a.starts_with("ControlPath=")));
        }
        #[cfg(windows)]
        assert!(!args.iter().any(|a| a.contains("ControlMaster")));
    }

    #[test]
    fn control_socket_path_falls_back_under_platform_limit_for_long_data_dir() {
        let root = tempfile::tempdir().unwrap();
        let long_dir = root
            .path()
            .join("very-long-directory-segment-one")
            .join("very-long-directory-segment-two")
            .join("very-long-directory-segment-three")
            .join("zeroflow-data");
        let sock = control_socket_path(&long_dir, "ssh:production-cluster-node-01");
        let sock_bytes = sock.as_os_str().as_encoded_bytes().len();
        assert!(
            sock_bytes <= MAX_CTL_SOCKET_PATH_BYTES,
            "回退后的 ControlMaster 套接字路径必须 <= {MAX_CTL_SOCKET_PATH_BYTES} 字节，实际 {sock_bytes}: {}",
            sock.display()
        );
        assert!(sock.to_string_lossy().ends_with(".sock"));
        #[cfg(unix)]
        {
            let expected_prefix = format!("/tmp/zf-{}/", current_euid());
            assert!(
                sock.to_string_lossy().starts_with(&expected_prefix),
                "回退路径必须按真实 EUID 隔离，实际: {}",
                sock.display()
            );
        }
    }

    #[test]
    fn control_socket_path_falls_back_for_spaces_and_percent_chars() {
        let weird_dir = Path::new("/tmp/zf data 100%");
        let sock = control_socket_path(weird_dir, "ssh:node");
        let sock_str = sock.to_string_lossy();
        assert!(!sock_str.contains('%'), "ControlPath 不得含 %: {sock_str}");
        assert!(!sock_str.contains(' '), "ControlPath 不得含空格: {sock_str}");
        #[cfg(unix)]
        assert!(sock_str.starts_with(&format!("/tmp/zf-{}/", current_euid())));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_control_socket_dir_rejects_symlink_regular_file_and_sets_0700() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let root = tempfile::tempdir().unwrap();
        let real_dir = root.path().join("real");
        std::fs::create_dir_all(&real_dir).unwrap();
        let link_dir = root.path().join("link-ctl");
        symlink(&real_dir, &link_dir).unwrap();

        let err = ensure_control_socket_dir(&link_dir.join("abc.sock"));
        assert!(err.is_err(), "必须拒绝符号链接作为套接字目录");

        let ok_sock = root.path().join("secure-ctl").join("abc.sock");
        ensure_control_socket_dir(&ok_sock).unwrap();
        let mode = std::fs::metadata(ok_sock.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o700);

        // 已有普通文件占据 sock 路径时必须拒绝
        std::fs::write(&ok_sock, b"not-a-socket").unwrap();
        assert!(
            ensure_control_socket_dir(&ok_sock).is_err(),
            "必须拒绝非套接字普通文件"
        );
    }

    #[test]
    fn validate_remote_binary_path_enforces_absolute_or_tilde() {
        assert_eq!(validate_remote_binary_path(None).unwrap(), None);
        assert_eq!(validate_remote_binary_path(Some("   ")).unwrap(), None);
        assert_eq!(
            validate_remote_binary_path(Some("/opt/zf/bin/zf")).unwrap(),
            Some("/opt/zf/bin/zf")
        );
        assert_eq!(
            validate_remote_binary_path(Some("~/bin/zf")).unwrap(),
            Some("~/bin/zf")
        );
        for bad in [
            "zf",
            "bin/zf",
            "-rf",
            "-/bin/zf",
            "~other/bin/zf",
            "/opt/zf/",
            "/opt/zf\nrm",
        ] {
            assert!(
                validate_remote_binary_path(Some(bad)).is_err(),
                "非法远端路径应被拒绝: {bad}"
            );
        }
    }

    #[test]
    fn merge_has_prev_backup_preserves_custom_path_fallback() {
        assert!(merge_has_prev_backup(false, true));
        assert!(merge_has_prev_backup(true, false));
        assert!(merge_has_prev_backup(true, true));
        assert!(!merge_has_prev_backup(false, false));
    }

    #[test]
    fn posix_shell_quote_handles_special_chars() {
        assert_eq!(posix_shell_quote("/home/a b/zf"), "'/home/a b/zf'");
        assert_eq!(
            posix_shell_quote("it's $(rm -rf /)"),
            "'it'\"'\"'s $(rm -rf /)'"
        );
    }

    #[test]
    fn rejects_leading_dash_ssh_host_and_user() {
        let mut bad_host = HostRecord::sample_ssh("evil", "-oProxyCommand=id");
        assert!(ssh_destination(&bad_host).is_err());
        let data_dir = tempfile::tempdir().unwrap();
        assert!(build_ssh_base_args(&bad_host, data_dir.path(), false).is_err());

        bad_host.ssh_host = Some("10.0.0.5".to_string());
        bad_host.ssh_user = Some("-evil".to_string());
        assert!(ssh_destination(&bad_host).is_err());

        bad_host.ssh_user = Some("alice".to_string());
        bad_host.ssh_proxy_jump = Some("-oProxyCommand=id".to_string());
        assert!(build_ssh_base_args(&bad_host, data_dir.path(), false).is_err());

        bad_host.ssh_proxy_jump = None;
        bad_host.ssh_extra_args = vec!["--".to_string()];
        assert!(build_ssh_base_args(&bad_host, data_dir.path(), false).is_err());

        bad_host.kind = HostKind::Paired;
        assert!(ssh_destination(&bad_host).is_err());
    }

    #[test]
    fn parse_probe_info_json_supports_v2_and_legacy_v1() {
        let v2 = r#"{
            "protocol": 2,
            "version": "0.5.0",
            "build_id": "abc123",
            "target": "x86_64-unknown-linux-gnu",
            "supports_attach": true,
            "daemon_running": true,
            "daemon_pid": 4242,
            "binary_path": "/home/alice/.zeroflow-server/bin/zf",
            "has_prev_backup": true
        }"#;
        let parsed_v2 = parse_probe_info_json(v2);
        assert_eq!(parsed_v2.protocol, Some(2));
        assert_eq!(parsed_v2.version.as_deref(), Some("0.5.0"));
        assert_eq!(parsed_v2.build_id.as_deref(), Some("abc123"));
        assert_eq!(
            parsed_v2.target.as_deref(),
            Some("x86_64-unknown-linux-gnu")
        );
        assert!(parsed_v2.supports_attach);
        assert!(parsed_v2.daemon_running);
        assert_eq!(parsed_v2.daemon_pid, Some(4242));
        assert_eq!(
            parsed_v2.binary_path.as_deref(),
            Some("/home/alice/.zeroflow-server/bin/zf")
        );
        assert!(parsed_v2.has_prev_backup);

        let v1 = r#"{"protocol": 1, "version": "0.3.0"}"#;
        let parsed_v1 = parse_probe_info_json(v1);
        assert_eq!(parsed_v1.protocol, Some(1));
        assert_eq!(parsed_v1.version.as_deref(), Some("0.3.0"));
        assert_eq!(parsed_v1.build_id, None);
        assert!(!parsed_v1.supports_attach);
        assert!(!parsed_v1.daemon_running);
        assert_eq!(parsed_v1.daemon_pid, None);
        assert_eq!(parsed_v1.binary_path, None);
        assert!(!parsed_v1.has_prev_backup);
    }

    #[test]
    fn remote_attach_script_clears_local_env_and_uses_attach_flag() {
        let mut host = HostRecord::sample_ssh("prod", "10.0.0.5");
        host.remote_data_dir = Some("/data/zf remote".to_string());
        let script = build_remote_attach_script(&host, "/opt/zf bin/zf");
        for var in [
            "USERPROFILE",
            "ZEROFLOW_HOME",
            "ZEROFLOW_BUILTINS_ROOT",
            "ZEROFLOW_AGENTS_SKILLS_DIR",
            "ZEROFLOW_CONTRACTS_DIR",
            "ZEROFLOW_BUNDLED_PLUGINS_DIR",
            "ZEROFLOW_PLUGINS_DIR",
            "ZEROFLOW_PLUGIN_SDK_ENTRY",
            "ZF_BIN",
            "ZF_SOCKET",
            "ZF_RUN_TOKEN",
        ] {
            assert!(script.contains(var), "attach 脚本必须清除环境变量 {var}");
        }
        assert!(script.contains(r#"export ZEROFLOW_BUNDLED_PLUGINS_DIR="$HOME/.zeroflow-server/zf-plugins""#));
        assert!(script.contains("exec '/opt/zf bin/zf' serve --attach --data-dir '/data/zf remote'"));
        assert!(!script.contains("--stdio"));
    }

    #[test]
    fn normalizes_os_and_arch() {
        assert_eq!(normalize_os("Linux"), "linux");
        assert_eq!(normalize_os("Darwin"), "macos");
        assert_eq!(normalize_arch("x86_64"), "x86_64");
        assert_eq!(normalize_arch("arm64"), "aarch64");
    }
}

//! SSH / WSL 远端传输、探活、自动部署 `zf` 二进制与拉起 `zf serve --stdio` 的跨平台命令构建器。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use super::{RemoteKind, RemoteTarget};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const PROBE_PREFIX: &str = "@@ZF_PROBE@@";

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
    pub has_cargo: bool,
    pub has_tar: bool,
    pub has_curl: bool,
    pub has_cc: bool,
    pub checked_paths: Vec<String>,
    pub raw_logs: Vec<String>,
}

pub fn posix_shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

pub fn normalize_os(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("linux") {
        "linux".into()
    } else if lower.contains("darwin") || lower.contains("macos") {
        "macos".into()
    } else if lower.contains("mingw") || lower.contains("msys") || lower.contains("cygwin") || lower.contains("windows") {
        "windows".into()
    } else {
        lower
    }
}

pub fn normalize_arch(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "x86_64" | "amd64" | "x64" => "x86_64".into(),
        "aarch64" | "arm64" => "aarch64".into(),
        other => other.to_string(),
    }
}

pub fn expected_local_binary_path(data_dir: &Path, os: &str, arch: &str) -> PathBuf {
    let ext = if os == "windows" { ".exe" } else { "" };
    data_dir
        .join("remote-bins")
        .join(format!("zf-{os}-{arch}{ext}"))
}

/// 在本机查找可供自动推送到远端主机的预编译 `zf` 二进制。
pub fn find_local_server_binary(
    target: &RemoteTarget,
    data_dir: &Path,
    os: &str,
    arch: &str,
) -> Option<PathBuf> {
    if let Some(explicit) = target
        .local_server_binary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let p = PathBuf::from(explicit);
        if p.is_file() {
            return Some(p);
        }
    }

    let cached = expected_local_binary_path(data_dir, os, arch);
    if cached.is_file() {
        return Some(cached);
    }

    // 发行包同级 remote-bins/zf-<os>-<arch>
    let ext = if os == "windows" { ".exe" } else { "" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let bundled = dir.join("remote-bins").join(format!("zf-{os}-{arch}{ext}"));
            if bundled.is_file() {
                return Some(bundled);
            }
        }
    }

    // 若本机恰好与远端同 OS/Arch，尝试复用本机 target 目录或 sibling `zf`
    if os == std::env::consts::OS && arch == std::env::consts::ARCH {
        let bin_name = if cfg!(windows) { "zf.exe" } else { "zf" };
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let sib = dir.join(bin_name);
                if sib.is_file() {
                    return Some(sib);
                }
            }
        }
    }

    // 开发态自动识别交叉编译产物路径（如 target/x86_64-unknown-linux-gnu/release/zf）
    let rust_triples: &[&str] = match (os, arch) {
        ("linux", "x86_64") => &["x86_64-unknown-linux-musl", "x86_64-unknown-linux-gnu"],
        ("linux", "aarch64") => &["aarch64-unknown-linux-musl", "aarch64-unknown-linux-gnu"],
        ("macos", "aarch64") => &["aarch64-apple-darwin"],
        ("macos", "x86_64") => &["x86_64-apple-darwin"],
        _ => &[],
    };
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(repo) = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
    {
        for triple in rust_triples {
            for profile in ["release", "debug"] {
                let candidate = repo.join("target").join(triple).join(profile).join("zf");
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    None
}

/// 构建在远端执行 POSIX `sh -lc <script>` 的子进程命令（SSH 或 WSL）。
pub fn build_remote_shell_command(target: &RemoteTarget, posix_script: &str) -> Result<Command> {
    build_remote_shell_command_opts(target, posix_script, false)
}

/// 构建带压缩选项的远端命令（用于大文件或源码 tar 传输，SSH 开启 `-C` 压缩）。
pub fn build_remote_shell_command_compressed(
    target: &RemoteTarget,
    posix_script: &str,
) -> Result<Command> {
    build_remote_shell_command_opts(target, posix_script, true)
}

fn build_remote_shell_command_opts(
    target: &RemoteTarget,
    posix_script: &str,
    compress: bool,
) -> Result<Command> {
    // 严格去除 Windows CRLF 中的 `\r`，避免远端 POSIX `sh` 将 `\r` 误判为命令参数
    let normalized_script = posix_script.replace('\r', "");
    match target.kind {
        RemoteKind::Ssh => {
            let host = target
                .ssh_host
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!("SSH 目标缺少主机地址 (ssh_host)"))?;

            let mut cmd = Command::new("ssh");
            cmd.arg("-T");
            if compress {
                cmd.arg("-C");
            }
            cmd.args([
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=3",
                "-o",
                "StrictHostKeyChecking=accept-new",
            ]);
            if let Some(port) = target.ssh_port.filter(|&p| p > 0) {
                cmd.args(["-p", &port.to_string()]);
            }
            if let Some(id_file) = target
                .ssh_identity_file
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cmd.args(["-i", id_file]);
            }
            if let Some(jump) = target
                .ssh_proxy_jump
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                cmd.args(["-J", jump]);
            }
            for extra in &target.ssh_extra_args {
                if !extra.trim().is_empty() {
                    cmd.arg(extra.trim());
                }
            }

            let destination = match target
                .ssh_user
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            {
                Some(user) if !host.contains('@') => format!("{user}@{host}"),
                _ => host.to_string(),
            };
            cmd.arg(destination);
            cmd.arg(format!("sh -lc {}", posix_shell_quote(&normalized_script)));
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            Ok(cmd)
        }
        RemoteKind::Wsl => {
            #[cfg(not(windows))]
            {
                let _ = normalized_script;
                bail!("仅 Windows 宿主支持 WSL 远程连接");
            }
            #[cfg(windows)]
            {
                let distro = target
                    .wsl_distro
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("WSL 目标缺少发行版名称 (wsl_distro)"))?;

                let mut cmd = Command::new("wsl.exe");
                cmd.args(["-d", distro]);
                if let Some(user) = target
                    .wsl_user
                    .as_deref()
                    .map(str::trim)
                    .filter(|u| !u.is_empty())
                {
                    cmd.args(["-u", user]);
                }
                // 必须使用 `--exec`（而非 `--`），避免 WSL 先经过默认登录 Shell（如 zsh）二次展开 `$VAR`
                cmd.args(["--exec", "sh", "-lc", &normalized_script]);
                cmd.env("WSL_UTF8", "1");
                cmd.creation_flags(CREATE_NO_WINDOW);
                Ok(cmd)
            }
        }
    }
}

/// 探测远端主机平台信息并按优先级定位可用的 `zf` 二进制。
pub async fn probe_remote(target: &RemoteTarget) -> Result<ProbeOutcome> {
    let explicit_bin = target
        .remote_binary_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(posix_shell_quote)
        .unwrap_or_else(|| "''".to_string());

    let probe_script = format!(
        r#"
unset USERPROFILE ZEROFLOW_HOME ZEROFLOW_BUILTINS_ROOT ZEROFLOW_AGENTS_SKILLS_DIR ZEROFLOW_CONTRACTS_DIR ZF_BIN ZF_SOCKET ZF_RUN_TOKEN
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
echo "{PROBE_PREFIX}CHECKED=$CHECKED"
echo "{PROBE_PREFIX}ZF_BIN=$FOUND"
echo "{PROBE_PREFIX}ZF_INFO=$INFO"
echo "{PROBE_PREFIX}HAS_CARGO=$(command -v cargo >/dev/null 2>&1 && echo 1 || echo 0)"
echo "{PROBE_PREFIX}HAS_TAR=$(command -v tar >/dev/null 2>&1 && echo 1 || echo 0)"
echo "{PROBE_PREFIX}HAS_CURL=$((command -v curl >/dev/null 2>&1 || command -v wget >/dev/null 2>&1) && echo 1 || echo 0)"
echo "{PROBE_PREFIX}HAS_CC=$((command -v cc >/dev/null 2>&1 || command -v gcc >/dev/null 2>&1 || command -v clang >/dev/null 2>&1) && echo 1 || echo 0)"
"#
    );

    let mut cmd = build_remote_shell_command(target, &probe_script)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(25), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("探测远端主机超时（25s），请检查网络或认证配置"))?
        .with_context(|| format!("执行远端探活命令失败（{}）", target.display_address()))?;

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

    let mut zf_version = None;
    let mut zf_protocol = None;
    if let Some(raw_info) = zf_info_raw {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw_info) {
            zf_version = val
                .get("version")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            zf_protocol = val
                .get("protocol")
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
        }
    }

    Ok(ProbeOutcome {
        os: if os.is_empty() { "linux".into() } else { os },
        arch: if arch.is_empty() { "x86_64".into() } else { arch },
        hostname: if hostname.is_empty() {
            target.label.clone()
        } else {
            hostname
        },
        username,
        home_dir,
        zf_binary,
        zf_version,
        zf_protocol,
        has_cargo,
        has_tar,
        has_curl,
        has_cc,
        checked_paths,
        raw_logs,
    })
}

/// 将本机预编译的远端 `zf` 二进制通过 SSH/WSL stdin 流式原子部署到 `~/.zeroflow-server/bin/zf`。
pub async fn deploy_binary_to_remote(
    target: &RemoteTarget,
    local_bin: &Path,
) -> Result<String> {
    let meta = tokio::fs::metadata(local_bin)
        .await
        .with_context(|| format!("读取本地二进制 {} 失败", local_bin.display()))?;
    if !meta.is_file() || meta.len() == 0 {
        bail!("本地二进制无效或为空：{}", local_bin.display());
    }

    let install_script = r#"
set -e
mkdir -p "$HOME/.zeroflow-server/bin"
TMP="$HOME/.zeroflow-server/bin/zf.upload.$$"
cat > "$TMP"
chmod 700 "$TMP"
mv -f "$TMP" "$HOME/.zeroflow-server/bin/zf"
echo "@@ZF_PROBE@@DEPLOYED=$HOME/.zeroflow-server/bin/zf"
"$HOME/.zeroflow-server/bin/zf" serve --info
"#;

    let mut cmd = build_remote_shell_command(target, install_script)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().context("启动远端二进制上传通道失败")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取上传通道 stdin"))?;

    let mut file = tokio::fs::File::open(local_bin).await?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        stdin.write_all(&buf[..n]).await?;
    }
    stdin.shutdown().await?;
    drop(stdin);

    let output = tokio::time::timeout(Duration::from_secs(120), child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("上传并校验远端 `zf` 二进制超时（120s）"))??;

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let stderr_str = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        bail!(
            "远端二进制部署失败（exit {:?}）：{}",
            output.status.code(),
            stderr_str.trim()
        );
    }

    for line in stdout_str.lines() {
        if let Some(path) = line.trim().strip_prefix("@@ZF_PROBE@@DEPLOYED=") {
            if !path.trim().is_empty() {
                return Ok(path.trim().to_string());
            }
        }
    }

    Ok("$HOME/.zeroflow-server/bin/zf".to_string())
}

/// 在远端执行用户自定义的初始化/安装脚本（如 curl 下载或 cargo install）。
pub async fn run_remote_bootstrap_command(
    target: &RemoteTarget,
    bootstrap_cmd: &str,
) -> Result<Vec<String>> {
    let mut cmd = build_remote_shell_command(target, bootstrap_cmd)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(300), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("远端初始化命令执行超时（300s）"))??;

    let mut logs = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        if !line.trim().is_empty() {
            logs.push(format!("[bootstrap] {}", line.trim()));
        }
    }
    for line in String::from_utf8_lossy(&output.stderr).lines() {
        if !line.trim().is_empty() {
            logs.push(format!("[bootstrap stderr] {}", line.trim()));
        }
    }
    if !output.status.success() {
        bail!(
            "远端初始化命令失败（exit {:?}）：{}",
            output.status.code(),
            logs.last().cloned().unwrap_or_default()
        );
    }
    Ok(logs)
}

/// 在远端登录 Shell 环境中拉起 `zf serve --stdio`，完全隔离本地环境变量。
pub fn spawn_remote_server(target: &RemoteTarget, remote_zf_bin: &str) -> Result<Child> {
    let data_dir_arg = target
        .remote_data_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|d| format!(" --data-dir {}", posix_shell_quote(d)))
        .unwrap_or_default();

    let quoted_bin = posix_shell_quote(remote_zf_bin);
    // 清除任何可能从本地 WSL/SSH 透传的 ZeroFlow 环境变量，确保远端完全使用远端资源
    let script = format!(
        r#"unset USERPROFILE ZEROFLOW_HOME ZEROFLOW_BUILTINS_ROOT ZEROFLOW_AGENTS_SKILLS_DIR ZEROFLOW_CONTRACTS_DIR ZF_BIN ZF_SOCKET ZF_RUN_TOKEN
export PATH="$HOME/.zeroflow-server/bin:$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:$PATH"
exec {quoted_bin} serve --stdio{data_dir_arg}"#
    );

    let mut cmd = build_remote_shell_command(target, &script)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    cmd.spawn()
        .with_context(|| format!("拉起远端 `zf serve --stdio` 失败（{}）", target.display_address()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_shell_quote_handles_special_chars() {
        assert_eq!(posix_shell_quote("/home/a b/zf"), "'/home/a b/zf'");
        assert_eq!(posix_shell_quote("it's $(rm -rf /)"), "'it'\"'\"'s $(rm -rf /)'");
    }

    #[test]
    fn normalizes_os_and_arch() {
        assert_eq!(normalize_os("Linux"), "linux");
        assert_eq!(normalize_os("Darwin"), "macos");
        assert_eq!(normalize_arch("x86_64"), "x86_64");
        assert_eq!(normalize_arch("arm64"), "aarch64");
    }

    #[tokio::test]
    #[ignore = "Requires live WSL distro on Windows host"]
    async fn live_wsl_probe_smoke() {
        let (supported, distros) = crate::remote::wsl::discover_wsl_distros();
        assert!(supported && !distros.is_empty());
        let first = &distros[0];
        let target = RemoteTarget {
            id: format!("wsl:{}", first.name),
            kind: RemoteKind::Wsl,
            label: first.name.clone(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: Some(first.name.clone()),
            wsl_user: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
        };
        let p = probe_remote(&target).await.expect("probe live WSL");
        assert_eq!(p.os, "linux");
        assert!(!p.arch.is_empty());
        assert!(!p.home_dir.is_empty());
        assert!(!p.checked_paths.is_empty(), "checked_paths should be populated");
        println!("WSL probe OK: {:?}", p);
    }
}

//! 远端 `zf` 服务端部署、原子升级、原子回滚与无头源码编译流水线。
//!
//! 继承并升级原有四级部署机制：
//! - 缓存/显式本地二进制上传（`zf.new.$$` → 校验 `serve --info` → 备份 `zf.prev` → 原子 `mv -f`）；
//! - 远端 URL 直接下载安装（同样经过校验与备份后原子替换）；
//! - 自定义 bootstrap 初始化命令；
//! - 轻量无头 Rust 源码打包同步编译，并自动回传缓存至本机 `remote-bins/`；
//! - Windows 宿主机连接无 `cargo` 的 Linux SSH 时，自动借用本机 WSL 编译并缓存后上传。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use zf_workbench::protocol::PROTOCOL_VERSION;

use crate::discovery::discover_wsl_distros;
use crate::model::{HostKind, HostRecord};
use crate::plugins_deployer;
pub use crate::ssh_wsl::validate_remote_binary_path;
use crate::ssh_wsl::{
    build_remote_shell_command, build_remote_shell_command_compressed, posix_shell_quote,
    probe_remote, ProbeOutcome, LOCAL_ZF_ENV_VARS,
};

/// 部署/编译进度实时日志回调。
pub type LogCallback = Arc<dyn Fn(String) + Send + Sync>;

/// 返回本机缓存预编译远端 `zf` 二进制的期望路径。
pub fn expected_local_binary_path(data_dir: &Path, os: &str, arch: &str) -> PathBuf {
    let ext = if os == "windows" { ".exe" } else { "" };
    data_dir
        .join("remote-bins")
        .join(format!("zf-{os}-{arch}{ext}"))
}

/// 本机可推送到远端的预编译 `zf` 候选文件及其来源属性。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBinaryCandidate {
    pub path: PathBuf,
    /// 是否由用户在主机配置中显式指定（`host.local_server_binary`）；显式路径若不兼容必须直接报错。
    pub explicit: bool,
    /// 是否来自本机自动缓存目录 `data_dir/remote-bins/`；若远端校验不满足当前协议 v2，可自动清理并回退后续部署源。
    pub is_auto_cache: bool,
}

/// 判断远端探活结果中的 `zf` 二进制是否完整支持当前常驻附着协议（`protocol == PROTOCOL_VERSION && supports_attach`）。
pub fn is_probe_protocol_compatible(probe: &ProbeOutcome) -> bool {
    probe.zf_binary.is_some()
        && probe.supports_attach
        && probe.zf_protocol == Some(PROTOCOL_VERSION)
}

/// 按优先级枚举本机可供推送到远端主机的所有预编译 `zf` 候选二进制（已按路径去重）。
pub fn find_local_server_binary_candidates(
    host: &HostRecord,
    data_dir: &Path,
    os: &str,
    arch: &str,
) -> Vec<LocalBinaryCandidate> {
    let mut out: Vec<LocalBinaryCandidate> = Vec::new();
    let mut push_unique = |path: PathBuf, explicit: bool, is_auto_cache: bool| {
        if !path.is_file() {
            return;
        }
        if out.iter().any(|c| c.path == path) {
            return;
        }
        out.push(LocalBinaryCandidate {
            path,
            explicit,
            is_auto_cache,
        });
    };

    if let Some(explicit) = host
        .local_server_binary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_unique(PathBuf::from(explicit), true, false);
    }

    let cached = expected_local_binary_path(data_dir, os, arch);
    push_unique(cached, false, true);

    // 发行包同级 remote-bins/zf-<os>-<arch>
    let ext = if os == "windows" { ".exe" } else { "" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            push_unique(
                dir.join("remote-bins").join(format!("zf-{os}-{arch}{ext}")),
                false,
                false,
            );
        }
    }

    // 若本机恰好与远端同 OS/Arch，尝试复用 sibling `zf`
    if os == std::env::consts::OS && arch == std::env::consts::ARCH {
        let bin_name = if cfg!(windows) { "zf.exe" } else { "zf" };
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                push_unique(dir.join(bin_name), false, false);
            }
        }
    }

    // 开发态自动识别交叉编译产物路径（crates/zf-remote 上两级为仓库根目录）
    let rust_triples: &[&str] = match (os, arch) {
        ("linux", "x86_64") => &["x86_64-unknown-linux-musl", "x86_64-unknown-linux-gnu"],
        ("linux", "aarch64") => &["aarch64-unknown-linux-musl", "aarch64-unknown-linux-gnu"],
        ("macos", "aarch64") => &["aarch64-apple-darwin"],
        ("macos", "x86_64") => &["x86_64-apple-darwin"],
        _ => &[],
    };
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(repo) = manifest_dir.parent().and_then(|p| p.parent()) {
        for triple in rust_triples {
            for profile in ["release", "debug"] {
                push_unique(
                    repo.join("target").join(triple).join(profile).join("zf"),
                    false,
                    false,
                );
            }
        }
    }

    out
}

/// 在本机查找可供自动推送到远端主机的首选预编译 `zf` 二进制。
pub fn find_local_server_binary(
    host: &HostRecord,
    data_dir: &Path,
    os: &str,
    arch: &str,
) -> Option<PathBuf> {
    find_local_server_binary_candidates(host, data_dir, os, arch)
        .into_iter()
        .next()
        .map(|c| c.path)
}

/// 本机可供远端无头编译的源码根目录定位结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalSourceRoots {
    pub zeroflow_root: PathBuf,
    /// 仅当 `ZeroFlow/Cargo.toml` 使用本地路径引用 `ZeroPluginFW/crates/` 时非空；
    /// 当 `Cargo.toml` 使用 GitHub `git = ...` 依赖时为 `None`，无需本机存在同级 `ZeroPluginFW` 目录。
    pub zpf_root: Option<PathBuf>,
}

/// 判断 `ZeroFlow/Cargo.toml` 是否引用了本地 `ZeroPluginFW/crates/` 路径依赖。
pub fn cargo_toml_requires_local_zpf(raw: &str) -> bool {
    raw.lines().any(|line| {
        if let Some((lhs, rhs)) = line.split_once('=') {
            lhs.trim().starts_with("zpf-") && rhs.contains("ZeroPluginFW/crates/")
        } else {
            false
        }
    })
}

/// 自动定位本机 ZeroFlow（及按需定位同级 ZeroPluginFW）源码根目录（完整支持 git worktree 与 GitHub git 依赖场景）。
pub fn resolve_local_source_roots() -> Option<LocalSourceRoots> {
    let zf_candidates: Vec<PathBuf> = [
        std::env::var_os("ZEROFLOW_SOURCE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .map(Path::to_path_buf),
        std::env::current_dir().ok(),
    ]
    .into_iter()
    .flatten()
    .collect();

    let zf_root = zf_candidates
        .into_iter()
        .find(|p| p.join("Cargo.toml").is_file() && p.join("crates/zf-cli/Cargo.toml").is_file())?;

    let raw_cargo = fs::read_to_string(zf_root.join("Cargo.toml")).ok()?;
    if !cargo_toml_requires_local_zpf(&raw_cargo) {
        return Some(LocalSourceRoots {
            zeroflow_root: zf_root,
            zpf_root: None,
        });
    }

    let mut zpf_candidates: Vec<PathBuf> = Vec::new();
    if let Some(env_zpf) = std::env::var_os("ZPF_ROOT").filter(|v| !v.is_empty()) {
        zpf_candidates.push(PathBuf::from(env_zpf));
    }
    if let Some(parent) = zf_root.parent() {
        zpf_candidates.push(parent.join("ZeroPluginFW"));
    }
    // 若当前位于 git worktree（.git 为指向 `<main_repo>/.git/worktrees/<name>` 的文本文件），自动追溯主仓同级目录
    let dot_git = zf_root.join(".git");
    if dot_git.is_file() {
        if let Ok(raw) = fs::read_to_string(&dot_git) {
            if let Some(gitdir) = raw.trim().strip_prefix("gitdir:").map(str::trim) {
                let gd_path = zf_root.join(gitdir);
                if let Some(main_repo) = gd_path
                    .parent()
                    .and_then(|p| p.parent())
                    .and_then(|p| p.parent())
                {
                    if let Some(zero_parent) = main_repo.parent() {
                        zpf_candidates.push(zero_parent.join("ZeroPluginFW"));
                    }
                }
            }
        }
    }

    let zpf_root = zpf_candidates
        .into_iter()
        .find(|p| p.join("crates/zpf-kernel/Cargo.toml").is_file())?;

    Some(LocalSourceRoots {
        zeroflow_root: zf_root,
        zpf_root: Some(zpf_root),
    })
}

/// 生成供远端无头编译使用的精简 `ZeroFlow/Cargo.toml`：
/// 1) 剔除 `"apps/desktop/src-tauri"` 成员（Linux 服务器无需 GTK / WebKit2GTK / Tauri 依赖）；
/// 2) 将 `zpf-*` 路径规范为相对同级目录 `../ZeroPluginFW/crates/...`。
pub fn rewrite_headless_workspace_cargo_toml(raw: &str) -> String {
    let mut out = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed == "\"apps/desktop/src-tauri\"," || trimmed == "\"apps/desktop/src-tauri\"" {
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once('=') {
            let key = lhs.trim();
            if key.starts_with("zpf-") {
                if let Some(idx) = rhs.find("ZeroPluginFW/crates/") {
                    // 仅替换 path 引号内到 ZeroPluginFW/crates/ 之前的绝对/自定义前缀，保留 version 等其余字段
                    if let Some(quote_idx) = rhs[..idx].rfind('"') {
                        let prefix = &rhs[..quote_idx + 1];
                        let tail = &rhs[idx..];
                        out.push(format!("{lhs}={prefix}../{tail}"));
                        continue;
                    }
                }
            }
        }
        out.push(line.to_string());
    }
    let mut joined = out.join("\n");
    joined.push('\n');
    joined
}

/// 将无头服务端所需源码（`ZeroFlow/` + 可选 `ZeroPluginFW/`）打包为纯内存 POSIX tar 流（跳过 target / node_modules / .git / desktop GUI）。
pub fn pack_headless_source_tar(zeroflow_root: &Path, zpf_root: Option<&Path>) -> Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());

    // 1. ZeroFlow 根 Cargo.toml（剔除 desktop 成员）、Cargo.lock 与 LICENSE
    let raw_cargo = fs::read_to_string(zeroflow_root.join("Cargo.toml"))
        .context("读取 ZeroFlow/Cargo.toml 失败")?;
    let headless_cargo = rewrite_headless_workspace_cargo_toml(&raw_cargo);
    append_bytes(&mut builder, "ZeroFlow/Cargo.toml", headless_cargo.as_bytes())?;

    let lock_path = zeroflow_root.join("Cargo.lock");
    if lock_path.is_file() {
        append_file(&mut builder, "ZeroFlow/Cargo.lock", &lock_path)?;
    }

    let license_path = zeroflow_root.join("LICENSE");
    if license_path.is_file() {
        append_file(&mut builder, "ZeroFlow/LICENSE", &license_path)?;
    }

    // 2. ZeroFlow 核心目录（contracts / builtins / official-plugins / crates / plugins）
    for sub in [
        "contracts",
        "builtins",
        "official-plugins",
        "crates",
        "plugins",
    ] {
        let dir = zeroflow_root.join(sub);
        if dir.is_dir() {
            append_dir_filtered(&mut builder, &dir, &format!("ZeroFlow/{sub}"))?;
        }
    }

    // 3. 可选同级 ZeroPluginFW 核心 crates（仅在使用本地路径依赖时打包）
    if let Some(zpf_root) = zpf_root {
        let zpf_cargo = zpf_root.join("Cargo.toml");
        if zpf_cargo.is_file() {
            append_file(&mut builder, "ZeroPluginFW/Cargo.toml", &zpf_cargo)?;
        }
        let zpf_crates = zpf_root.join("crates");
        if zpf_crates.is_dir() {
            append_dir_filtered(&mut builder, &zpf_crates, "ZeroPluginFW/crates")?;
        }
    }

    let bytes = builder.into_inner().context("封装源码 tar 流失败")?;
    Ok(bytes)
}

fn append_bytes(builder: &mut tar::Builder<Vec<u8>>, tar_path: &str, data: &[u8]) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(0o644);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    builder.append_data(&mut header, tar_path, data)?;
    Ok(())
}

fn append_file(builder: &mut tar::Builder<Vec<u8>>, tar_path: &str, src: &Path) -> Result<()> {
    let bytes = fs::read(src).with_context(|| format!("读取文件 {} 失败", src.display()))?;
    append_bytes(builder, tar_path, &bytes)
}

fn append_dir_filtered(
    builder: &mut tar::Builder<Vec<u8>>,
    src_dir: &Path,
    tar_prefix: &str,
) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(src_dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();

    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if matches!(
            name,
            "target" | "node_modules" | ".git" | "dist" | ".zeroflow" | ".DS_Store" | "Thumbs.db"
        ) || name.ends_with(".db")
            || name.ends_with(".db-wal")
            || name.ends_with(".db-shm")
        {
            continue;
        }
        let next_tar = format!("{tar_prefix}/{name}");
        // 使用 symlink_metadata 跳过符号链接，避免循环链接造成无限递归或打包越界文件
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            append_dir_filtered(builder, &path, &next_tar)?;
        } else if meta.is_file() {
            append_file(builder, &next_tar, &path)?;
        }
    }
    Ok(())
}

/// 校验远端下载 URL：仅允许 `https://`，拒绝 `http://`、`file://`、前导 `-`、空白与控制字符。
pub fn validate_remote_download_url(raw_url: &str) -> Result<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        bail!("远端二进制下载地址不能为空");
    }
    if trimmed.starts_with('-') {
        bail!("远端二进制下载地址不能以 '-' 开头：{trimmed}");
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        bail!("远端二进制下载地址不能包含空白或控制字符：{trimmed}");
    }
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        bail!("远端二进制下载地址必须使用 https:// 协议：{trimmed}");
    };
    if !scheme.eq_ignore_ascii_case("https") {
        bail!("仅允许通过 https:// 下载远端二进制，拒绝协议：{scheme}://");
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() {
        bail!("远端二进制下载地址缺少主机名：{trimmed}");
    }
    Ok(trimmed.to_string())
}

fn remote_bin_tmp_vars_block(remote_binary_path: Option<&str>) -> String {
    match remote_binary_path.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            r#"BIN="$HOME/.zeroflow-server/bin/zf"
TMP="$HOME/.zeroflow-server/bin/zf.new.$$""#
                .to_string()
        }
        Some(custom) => {
            let quoted = posix_shell_quote(custom);
            format!(
                r#"BIN={quoted}
case "$BIN" in
  "~/"*) BIN="$HOME/${{BIN#~/}}" ;;
esac
TMP="$BIN.new.$$""#
            )
        }
    }
}

fn remote_prev_var_line(remote_binary_path: Option<&str>) -> &'static str {
    match remote_binary_path.map(str::trim).filter(|s| !s.is_empty()) {
        None => r#"PREV="$HOME/.zeroflow-server/bin/zf.prev""#,
        Some(_) => r#"PREV="$BIN.prev""#,
    }
}

fn verify_and_atomic_swap_block(remote_binary_path: Option<&str>) -> String {
    let prev_line = remote_prev_var_line(remote_binary_path);
    format!(
        r#"chmod -- 700 "$TMP"
INFO=$("$TMP" serve --info 2>&1) || {{ echo "新二进制执行 serve --info 失败：$INFO" >&2; exit 1; }}
INFO_COMPACT=$(printf '%s' "$INFO" | tr -d ' \t\r\n')
case "$INFO_COMPACT" in
  *'"protocol":{PROTOCOL_VERSION},'*|*'"protocol":{PROTOCOL_VERSION}}}') ;;
  *) echo "PROTOCOL_MISMATCH: 新二进制协议版本不兼容（期望 v{PROTOCOL_VERSION}，serve --info: $INFO）" >&2; exit 1 ;;
esac
case "$INFO_COMPACT" in
  *'"supports_attach":true,'*|*'"supports_attach":true}}') ;;
  *) echo "PROTOCOL_MISMATCH: 新二进制不支持常驻附着协议 v{PROTOCOL_VERSION}（serve --info: $INFO）" >&2; exit 1 ;;
esac
{prev_line}
if [ -f "$BIN" ]; then
  cp -f -- "$BIN" "$PREV.new.$$"
  chmod -- 700 "$PREV.new.$$"
  mv -f -- "$PREV.new.$$" "$PREV"
fi
mv -f -- "$TMP" "$BIN"
trap - EXIT HUP INT TERM"#
    )
}

/// 生成默认路径的远端原子升级脚本（供单测校验备份顺序与 `upgrade_remote_binary_atomic` 复用）。
pub fn build_atomic_upgrade_script() -> String {
    build_atomic_upgrade_script_for(None)
}

/// 生成支持自定义远端目标路径的原子升级脚本。
pub fn build_atomic_upgrade_script_for(remote_binary_path: Option<&str>) -> String {
    let vars = remote_bin_tmp_vars_block(remote_binary_path);
    let swap = verify_and_atomic_swap_block(remote_binary_path);
    format!(
        r#"
set -e
unset {LOCAL_ZF_ENV_VARS}
{vars}
BIN_DIR=$(dirname -- "$BIN")
mkdir -p -- "$BIN_DIR"
trap 'rm -f -- "$TMP" ${{PREV:+"$PREV.new.$$"}}' EXIT HUP INT TERM
cat > "$TMP"
{swap}
echo "@@ZF_PROBE@@DEPLOYED=$BIN"
echo "$INFO"
"#
    )
}

/// 生成默认路径的远端原子回滚脚本（供单测校验校验逻辑与 `rollback_remote_binary_atomic` 复用）。
pub fn build_rollback_script() -> String {
    build_rollback_script_for(None)
}

/// 生成支持自定义远端目标路径的原子回滚脚本。
pub fn build_rollback_script_for(remote_binary_path: Option<&str>) -> String {
    let vars = match remote_binary_path.map(str::trim).filter(|s| !s.is_empty()) {
        None => {
            r#"BIN="$HOME/.zeroflow-server/bin/zf"
PREV="$HOME/.zeroflow-server/bin/zf.prev""#
                .to_string()
        }
        Some(custom) => {
            let quoted = posix_shell_quote(custom);
            format!(
                r#"BIN={quoted}
case "$BIN" in
  "~/"*) BIN="$HOME/${{BIN#~/}}" ;;
esac
PREV="$BIN.prev""#
            )
        }
    };
    format!(
        r#"
set -e
unset {LOCAL_ZF_ENV_VARS}
{vars}
if [ ! -f "$PREV" ]; then
  echo "未找到可回滚的历史备份：$PREV" >&2
  exit 1
fi
if [ ! -x "$PREV" ]; then
  chmod -- 700 "$PREV" || true
fi
INFO=$("$PREV" serve --info 2>&1) || {{ echo "历史备份执行 serve --info 失败：$INFO" >&2; exit 1; }}
case "$INFO" in
  *'"protocol"'*) ;;
  *) echo "历史备份 serve --info 缺少 protocol 字段：$INFO" >&2; exit 1 ;;
esac
mv -f -- "$PREV" "$BIN"
echo "@@ZF_PROBE@@ROLLED_BACK=$BIN"
echo "$INFO"
"#
    )
}

/// 将本机预编译的远端 `zf` 二进制通过 SSH/WSL stdin 流式原子部署到远端目标路径。
pub async fn deploy_binary_to_remote(
    host: &HostRecord,
    data_dir: &Path,
    local_bin: &Path,
) -> Result<String> {
    let noop_log: LogCallback = Arc::new(|_| {});
    upgrade_remote_binary_atomic(host, data_dir, local_bin, &noop_log).await
}

/// 将本机二进制流式上传至 `zf.new.$$`，验证 `serve --info` 通过后备份 `zf.prev` 并原子替换。
pub async fn upgrade_remote_binary_atomic(
    host: &HostRecord,
    data_dir: &Path,
    local_bin: &Path,
    log: &LogCallback,
) -> Result<String> {
    let validated_remote = validate_remote_binary_path(host.remote_binary_path.as_deref())?;
    let meta = tokio::fs::metadata(local_bin)
        .await
        .with_context(|| format!("读取本地二进制 {} 失败", local_bin.display()))?;
    if !meta.is_file() || meta.len() == 0 {
        bail!("本地二进制无效或为空：{}", local_bin.display());
    }

    let mb = meta.len() as f64 / (1024.0 * 1024.0);
    log(format!(
        "[Upgrade] 正在向 {} 流式上传并校验新版本 zf（{mb:.2} MB）…",
        host.display_address()
    ));

    let install_script = build_atomic_upgrade_script_for(validated_remote);
    let mut cmd = build_remote_shell_command(host, data_dir, &install_script)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().context("启动远端二进制上传通道失败")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取上传通道 stdin"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取上传通道 stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取上传通道 stderr"))?;

    let mut file = tokio::fs::File::open(local_bin).await?;
    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();

    // 将 stdin 流式写入、stdout/stderr 并发排空与 child.wait() 整体置于单一超时内，防止管道阻塞挂死
    let transfer_res = tokio::time::timeout(Duration::from_secs(120), async {
        let write_fut = async {
            let mut buf = vec![0u8; 64 * 1024];
            let mut err: Option<std::io::Error> = None;
            loop {
                match file.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        if let Err(e) = stdin.write_all(&buf[..n]).await {
                            err = Some(e);
                            break;
                        }
                    }
                    Err(e) => {
                        err = Some(e);
                        break;
                    }
                }
            }
            if err.is_none() {
                if let Err(e) = stdin.shutdown().await {
                    err = Some(e);
                }
            }
            drop(stdin);
            err
        };
        let out_fut = stdout.read_to_end(&mut stdout_buf);
        let err_fut = stderr.read_to_end(&mut stderr_buf);
        let (write_err, _out_res, _err_res) = tokio::join!(write_fut, out_fut, err_fut);
        let status = child.wait().await?;
        Ok::<(std::process::ExitStatus, Option<std::io::Error>), std::io::Error>((
            status,
            write_err,
        ))
    })
    .await;

    let (status, write_err) = match transfer_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => return Err(e).context("等待远端二进制上传进程失败"),
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            bail!("上传并校验远端 `zf` 二进制超时（120s）");
        }
    };

    let stdout_str = String::from_utf8_lossy(&stdout_buf);
    let stderr_str = String::from_utf8_lossy(&stderr_buf);
    if !status.success() {
        let err_detail = if !stderr_str.trim().is_empty() {
            stderr_str.trim().to_string()
        } else if let Some(e) = write_err {
            e.to_string()
        } else {
            "未知远端错误".to_string()
        };
        bail!(
            "远端二进制原子升级失败（exit {:?}）：{err_detail}",
            status.code()
        );
    }
    if let Some(e) = write_err {
        bail!("上传远端 `zf` 二进制写入中断：{e}");
    }

    for line in stdout_str.lines() {
        if let Some(path) = line.trim().strip_prefix("@@ZF_PROBE@@DEPLOYED=") {
            let deployed = path.trim();
            if !deployed.is_empty() {
                log(format!("[Upgrade] 新版本校验通过并已原子替换：{deployed}"));
                return Ok(deployed.to_string());
            }
        }
    }

    let fallback = validated_remote
        .unwrap_or("$HOME/.zeroflow-server/bin/zf")
        .to_string();
    log(format!("[Upgrade] 新版本校验通过并已原子替换：{fallback}"));
    Ok(fallback)
}

/// 校验远端 `zf.prev` 存在且 `zf.prev serve --info` 通过后，原子切换回滚为当前 `zf`。
pub async fn rollback_remote_binary_atomic(
    host: &HostRecord,
    data_dir: &Path,
    log: &LogCallback,
) -> Result<String> {
    let validated_remote = validate_remote_binary_path(host.remote_binary_path.as_deref())?;
    log(format!(
        "[Rollback] 正在校验并回滚 {} 上的历史备份 zf.prev…",
        host.display_address()
    ));

    let script = build_rollback_script_for(validated_remote);
    let mut cmd = build_remote_shell_command(host, data_dir, &script)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = tokio::time::timeout(Duration::from_secs(30), cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("远端回滚校验超时（30s）"))?
        .with_context(|| format!("执行远端回滚命令失败（{}）", host.display_address()))?;

    let stdout_str = String::from_utf8_lossy(&output.stdout);
    let stderr_str = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        bail!(
            "远端回滚失败（exit {:?}）：{}",
            output.status.code(),
            stderr_str.trim()
        );
    }

    for line in stdout_str.lines() {
        if let Some(path) = line.trim().strip_prefix("@@ZF_PROBE@@ROLLED_BACK=") {
            let restored = path.trim();
            if !restored.is_empty() {
                log(format!("[Rollback] 已原子回滚至上一版本：{restored}"));
                return Ok(restored.to_string());
            }
        }
    }

    let fallback = validated_remote
        .unwrap_or("$HOME/.zeroflow-server/bin/zf")
        .to_string();
    log(format!("[Rollback] 已原子回滚至上一版本：{fallback}"));
    Ok(fallback)
}

/// 在远端执行用户自定义的初始化/安装脚本（如 curl 下载或 cargo install）。
pub async fn run_remote_bootstrap_command(
    host: &HostRecord,
    data_dir: &Path,
    bootstrap_cmd: &str,
) -> Result<Vec<String>> {
    let mut cmd = build_remote_shell_command(host, data_dir, bootstrap_cmd)?;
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

/// 生成仅允许 `https://` 且使用 `--` 分隔 URL 的远端下载安装脚本。
pub fn build_download_binary_script(remote_binary_path: Option<&str>, url: &str) -> String {
    let quoted_url = posix_shell_quote(url);
    let vars = remote_bin_tmp_vars_block(remote_binary_path);
    let swap = verify_and_atomic_swap_block(remote_binary_path);
    format!(
        r#"
set -e
unset {LOCAL_ZF_ENV_VARS}
{vars}
BIN_DIR=$(dirname -- "$BIN")
mkdir -p -- "$BIN_DIR"
trap 'rm -f -- "$TMP" ${{PREV:+"$PREV.new.$$"}}' EXIT HUP INT TERM
if command -v curl >/dev/null 2>&1; then
  curl -fsSL -o "$TMP" -- {quoted_url}
elif command -v wget >/dev/null 2>&1; then
  wget -qO "$TMP" -- {quoted_url}
else
  echo "远端缺少 curl 与 wget" >&2
  exit 1
fi
{swap}
echo "$INFO"
echo "@@ZF_INSTALLED@@$BIN"
"#
    )
}

/// 若配置了下载 URL 模板（支持 `{version}` / `{os}` / `{arch}`，仅限 `https://`），在远端直接下载并原子安装。
pub async fn download_binary_from_url_on_remote(
    host: &HostRecord,
    data_dir: &Path,
    url_template: &str,
    os: &str,
    arch: &str,
    log: &LogCallback,
) -> Result<String> {
    let validated_remote = validate_remote_binary_path(host.remote_binary_path.as_deref())?;
    let expanded = url_template
        .replace("{version}", env!("CARGO_PKG_VERSION"))
        .replace("{os}", os)
        .replace("{arch}", arch);
    let url = validate_remote_download_url(&expanded)?;
    log(format!("[AutoInstall] 尝试从下载地址拉取远端 zf: {url}"));

    let script = build_download_binary_script(validated_remote, &url);

    run_streaming_remote_script(
        host,
        data_dir,
        &script,
        Duration::from_secs(180),
        "[Download]",
        log,
    )
    .await
}

/// 将内存中的无头源码 tar 流式上传并解压至远端 `~/.zeroflow-server/src/`（供服务端与插件编译共用）。
pub(crate) async fn upload_source_tar_to_remote(
    host: &HostRecord,
    data_dir: &Path,
    tar_bytes: &[u8],
    log: &LogCallback,
) -> Result<()> {
    let mb = tar_bytes.len() as f64 / (1024.0 * 1024.0);
    log(format!(
        "[AutoInstall] 源码包准备完成（{mb:.2} MB），正在传输至远端 ~/.zeroflow-server/src/ …"
    ));

    let extract_script = r#"
set -e
rm -rf -- "$HOME/.zeroflow-server/src"
mkdir -p -- "$HOME/.zeroflow-server/src" "$HOME/.zeroflow-server/bin"
tar -xf - -C "$HOME/.zeroflow-server/src"
"#;
    let mut upload_cmd = build_remote_shell_command_compressed(host, data_dir, extract_script)?;
    upload_cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut upload_child = upload_cmd.spawn().context("启动远端源码同步通道失败")?;
    let mut stdin = upload_child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取源码上传 stdin"))?;
    let mut stdout = upload_child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取源码上传 stdout"))?;
    let mut stderr = upload_child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取源码上传 stderr"))?;

    let mut out_buf = Vec::new();
    let mut err_buf = Vec::new();
    let upload_res = tokio::time::timeout(Duration::from_secs(120), async {
        let write_fut = async {
            let mut err: Option<std::io::Error> = None;
            if let Err(e) = stdin.write_all(tar_bytes).await {
                err = Some(e);
            } else if let Err(e) = stdin.shutdown().await {
                err = Some(e);
            }
            drop(stdin);
            err
        };
        let (write_err, _out_res, _err_res) = tokio::join!(
            write_fut,
            stdout.read_to_end(&mut out_buf),
            stderr.read_to_end(&mut err_buf)
        );
        let status = upload_child.wait().await?;
        Ok::<(std::process::ExitStatus, Option<std::io::Error>), std::io::Error>((
            status,
            write_err,
        ))
    })
    .await;

    let (upload_status, upload_write_err) = match upload_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => return Err(e).context("等待远端源码同步进程失败"),
        Err(_) => {
            let _ = upload_child.kill().await;
            let _ = upload_child.wait().await;
            bail!("上传源码包至远端超时（120s）");
        }
    };
    if !upload_status.success() {
        let stderr_str = String::from_utf8_lossy(&err_buf);
        let detail = if !stderr_str.trim().is_empty() {
            stderr_str.trim().to_string()
        } else if let Some(e) = upload_write_err {
            e.to_string()
        } else {
            "未知错误".to_string()
        };
        bail!(
            "远端解压源码包失败（exit {:?}）：{detail}",
            upload_status.code()
        );
    }
    if let Some(e) = upload_write_err {
        bail!("上传源码包写入中断：{e}");
    }
    Ok(())
}

/// 将轻量服务端源码流式同步到远端 `~/.zeroflow-server/src/` 并实时直播编译安装 `zf` 与全部自带动态插件。
pub async fn sync_and_build_on_remote(
    host: &HostRecord,
    data_dir: &Path,
    sources: &LocalSourceRoots,
    install_rustup_first: bool,
    log: &LogCallback,
) -> Result<String> {
    let validated_remote = validate_remote_binary_path(host.remote_binary_path.as_deref())?;
    log("[AutoInstall] 正在打包轻量 ZeroFlow 无头服务端源码（自动跳过桌面 GUI/Tauri）…".into());
    let zf_r = sources.zeroflow_root.clone();
    let zpf_r = sources.zpf_root.clone();
    let tar_bytes =
        tokio::task::spawn_blocking(move || pack_headless_source_tar(&zf_r, zpf_r.as_deref()))
            .await
            .map_err(|e| anyhow::anyhow!("打包源码任务异常: {e}"))??;

    // 1. 流式上传并解压源码包到远端
    upload_source_tar_to_remote(host, data_dir, &tar_bytes, log).await?;
    log("[AutoInstall] 源码同步完成，开始在远端编译安装 `zf` 服务端与自带动态插件（首次编译约需 2-4 分钟，后续同架构机器将自动复用缓存秒装）…".into());

    // 2. 可选自动安装 minimal rustup + 编译 release 版 `zf` + 编译全部自带普通动态插件并原子替换
    let rustup_step = if install_rustup_first {
        r#"
if ! command -v cargo >/dev/null 2>&1; then
  echo "[rustup] 远端未安装 Rust 工具链，正在自动安装 minimal rustup..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
  export PATH="$HOME/.cargo/bin:$PATH"
fi
"#
    } else {
        ""
    };
    let vars = remote_bin_tmp_vars_block(validated_remote);
    let swap = verify_and_atomic_swap_block(validated_remote);
    let plugins_build = plugins_deployer::build_plugins_build_steps_shell_snippet();

    let build_script = format!(
        r#"
set -e
unset {LOCAL_ZF_ENV_VARS} ZPF_ROOT
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:$PATH"
{rustup_step}
if ! command -v cargo >/dev/null 2>&1; then
  echo "远端未检测到 cargo 工具链" >&2
  exit 127
fi
RUSTC_VER=$(rustc --version 2>/dev/null | awk '{{print $2}}')
RUSTC_MAJOR=$(printf '%s' "$RUSTC_VER" | awk -F. '{{print $1}}')
RUSTC_MINOR=$(printf '%s' "$RUSTC_VER" | awk -F. '{{print $2}}')
if [ -n "$RUSTC_MAJOR" ] && [ -n "$RUSTC_MINOR" ]; then
  if [ "$RUSTC_MAJOR" -eq 1 ] && [ "$RUSTC_MINOR" -lt 94 ]; then
    if command -v rustup >/dev/null 2>&1; then
      echo "[AutoInstall] 远端 rustc $RUSTC_VER 低于所需版本 (1.94+)，正在自动升级 rustup stable..."
      rustup update stable --no-self-update
      rustup default stable || true
    fi
  fi
fi
cd "$HOME/.zeroflow-server/src/ZeroFlow"
export CARGO_TARGET_DIR="$HOME/.zeroflow-server/build-target"
cargo build --release -p zf-cli --bin zf
{vars}
BIN_DIR=$(dirname -- "$BIN")
mkdir -p -- "$BIN_DIR"
trap 'rm -f -- "$TMP" ${{PREV:+"$PREV.new.$$"}}' EXIT HUP INT TERM
cp -f -- "$CARGO_TARGET_DIR/release/zf" "$TMP"
{swap}
{plugins_build}
echo "$INFO"
echo "@@ZF_INSTALLED@@$BIN"
"#
    );

    run_streaming_remote_script(
        host,
        data_dir,
        &build_script,
        Duration::from_secs(1200),
        "[Build]",
        log,
    )
    .await
}

/// 将远端刚编译好的 `zf` 二进制回传缓存到本机 `~/.zeroflow/remote-bins/zf-<os>-<arch>`，
/// 使后续连接任意同架构 SSH / WSL 主机均可免编译直接秒传。
pub async fn pull_binary_to_local_cache(
    host: &HostRecord,
    data_dir: &Path,
    remote_zf_bin: &str,
    os: &str,
    arch: &str,
    log: &LogCallback,
) -> Option<PathBuf> {
    let cache_path = expected_local_binary_path(data_dir, os, arch);
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = cache_path.with_extension(format!(
        "downloading.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let script = if remote_zf_bin == "$HOME/.zeroflow-server/bin/zf" {
        r#"cat -- "$HOME/.zeroflow-server/bin/zf""#.to_string()
    } else if let Ok(Some(validated)) = validate_remote_binary_path(Some(remote_zf_bin)) {
        format!(
            "SRC={}\ncase \"$SRC\" in\n  \"~/\"*) SRC=\"$HOME/${{SRC#~/}}\" ;;\nesac\ncat -- \"$SRC\"",
            posix_shell_quote(validated)
        )
    } else {
        return None;
    };
    let Ok(mut cmd) = build_remote_shell_command_compressed(host, data_dir, &script) else {
        return None;
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let Ok(mut child) = cmd.spawn() else {
        return None;
    };
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;
    let Ok(mut file) = tokio::fs::File::create(&tmp_path).await else {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return None;
    };

    // 并发排空有界 stderr（上限 16 KiB），彻底消除 64KB 管道写满死锁并保留排错诊断信息
    const MAX_STDERR_BYTES: usize = 16 * 1024;
    let copy_res = tokio::time::timeout(Duration::from_secs(120), async {
        // 将 stdout/stderr 各自 move 进异步块，任一端提前出错即立刻 drop 管道端触发远端 BrokenPipe
        let stdout_fut = async move {
            let mut buf = vec![0u8; 64 * 1024];
            let mut total: u64 = 0;
            loop {
                let n = stdout.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                file.write_all(&buf[..n]).await?;
                total += n as u64;
            }
            file.flush().await?;
            Ok::<u64, std::io::Error>(total)
        };
        let stderr_fut = async move {
            let mut collected = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stderr.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => {
                        let remain = MAX_STDERR_BYTES.saturating_sub(collected.len());
                        if remain > 0 {
                            let take = remain.min(n);
                            collected.extend_from_slice(&chunk[..take]);
                        }
                    }
                    Err(_) => break,
                }
            }
            collected
        };
        let (stdout_res, err_buf) = tokio::join!(stdout_fut, stderr_fut);
        let status = child.wait().await?;
        let total = stdout_res?;
        Ok::<(std::process::ExitStatus, u64, Vec<u8>), std::io::Error>((status, total, err_buf))
    })
    .await;

    match copy_res {
        Ok(Ok((status, total, err_buf))) => {
            if status.success() && total > 1024 * 100 && fs::rename(&tmp_path, &cache_path).is_ok()
            {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&cache_path, fs::Permissions::from_mode(0o700));
                }
                let mb = total as f64 / (1024.0 * 1024.0);
                log(format!(
                    "[Cache] 已回传缓存至本机 {}（{mb:.2} MB），后续同架构主机将免编译秒装",
                    cache_path.display()
                ));
                return Some(cache_path);
            }
            let stderr_str = String::from_utf8_lossy(&err_buf);
            let snippet = stderr_str.trim();
            if !snippet.is_empty() {
                let bounded: String = snippet.chars().take(400).collect();
                log(format!(
                    "[Cache] 回传缓存失败（exit {:?}，已写 {total} 字节）：{bounded}",
                    status.code()
                ));
            } else {
                log(format!(
                    "[Cache] 回传缓存失败（exit {:?}，已写 {total} 字节，无 stderr 输出）",
                    status.code()
                ));
            }
        }
        Ok(Err(e)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            log(format!("[Cache] 回传缓存读写异常：{e}"));
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            log("[Cache] 回传缓存超时（120s）".into());
        }
    }
    let _ = fs::remove_file(&tmp_path);
    None
}

/// Windows 宿主机连接无 `cargo` 的 Linux SSH 远端时，尝试自动借用本机已装有 `cargo` 的 WSL 发行版编译同架构 `zf` 与自带插件并缓存。
pub async fn try_build_via_local_wsl_for_linux_ssh(
    data_dir: &Path,
    target_os: &str,
    target_arch: &str,
    sources: &LocalSourceRoots,
    log: &LogCallback,
) -> Option<PathBuf> {
    if target_os != "linux" || !cfg!(windows) {
        return None;
    }
    let (wsl_ok, distros) = tokio::task::spawn_blocking(discover_wsl_distros)
        .await
        .ok()?;
    if !wsl_ok || distros.is_empty() {
        return None;
    }

    for distro in distros {
        let now = chrono::Utc::now().to_rfc3339();
        let wsl_host = HostRecord {
            id: format!("wsl:{}", distro.name),
            kind: HostKind::Wsl,
            name: distro.name.clone(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: Some(distro.name.clone()),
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
        };

        let Ok(wsl_probe) = probe_remote(&wsl_host, data_dir).await else {
            continue;
        };
        if wsl_probe.os != target_os || wsl_probe.arch != target_arch {
            continue;
        }
        // 仅当 WSL 里已有满足当前常驻附着协议 v2 的同架构 zf 时才直接回传缓存，
        // 避免误把 WSL 中旧版 v1 二进制推送到 SSH 主机。
        if let Some(existing_bin) = wsl_probe
            .zf_binary
            .as_deref()
            .filter(|_| is_probe_protocol_compatible(&wsl_probe))
        {
            log(format!(
                "[AutoInstall] 发现本机 WSL ({}) 已有兼容协议 v{PROTOCOL_VERSION} 的同架构 zf ({existing_bin})，正在缓存并准备上传至 SSH 主机…",
                distro.name
            ));
            if let Some(cached) = pull_binary_to_local_cache(
                &wsl_host,
                data_dir,
                existing_bin,
                target_os,
                target_arch,
                log,
            )
            .await
            {
                let _ = plugins_deployer::sync_wsl_plugins_to_local_cache_if_needed(
                    &wsl_host,
                    &wsl_probe,
                    data_dir,
                    target_os,
                    target_arch,
                    log,
                )
                .await;
                return Some(cached);
            }
        }
        if wsl_probe.has_cargo && wsl_probe.has_tar {
            log(format!(
                "[AutoInstall] 远端 SSH 缺少 cargo，自动借用本机 WSL ({}) 编译 {target_os}/{target_arch} 版 zf 与自带插件后上传…",
                distro.name
            ));
            if let Ok(built_bin) =
                sync_and_build_on_remote(&wsl_host, data_dir, sources, false, log).await
            {
                if let Some(cached) = pull_binary_to_local_cache(
                    &wsl_host,
                    data_dir,
                    &built_bin,
                    target_os,
                    target_arch,
                    log,
                )
                .await
                {
                    let _ = plugins_deployer::sync_wsl_plugins_to_local_cache_if_needed(
                        &wsl_host,
                        &wsl_probe,
                        data_dir,
                        target_os,
                        target_arch,
                        log,
                    )
                    .await;
                    return Some(cached);
                }
            }
        }
    }

    None
}

pub(crate) async fn run_streaming_remote_script(
    host: &HostRecord,
    data_dir: &Path,
    script: &str,
    timeout: Duration,
    tag: &'static str,
    log: &LogCallback,
) -> Result<String> {
    let mut cmd = build_remote_shell_command(host, data_dir, script)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().context("启动远端安装进程失败")?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法读取远端安装 stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法读取远端安装 stderr"))?;

    let installed_path = Arc::new(tokio::sync::Mutex::new(None::<String>));
    let last_err = Arc::new(tokio::sync::Mutex::new(String::new()));

    let log_out = Arc::clone(log);
    let inst_out = Arc::clone(&installed_path);
    let out_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if let Some(p) = trimmed.strip_prefix("@@ZF_INSTALLED@@") {
                        *inst_out.lock().await = Some(p.trim().to_string());
                    } else if !trimmed.is_empty() {
                        log_out(format!("{tag} {trimmed}"));
                    }
                }
            }
        }
    });

    let log_err = Arc::clone(log);
    let err_tail = Arc::clone(&last_err);
    let err_task = tokio::spawn(async move {
        let mut reader = BufReader::new(stderr);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if !trimmed.is_empty() {
                        *err_tail.lock().await = trimmed.to_string();
                        log_err(format!("{tag} {trimmed}"));
                    }
                }
            }
        }
    });

    let wait_res = tokio::time::timeout(timeout, child.wait()).await;
    let status = match wait_res {
        Ok(Ok(st)) => st,
        Ok(Err(e)) => {
            out_task.abort();
            err_task.abort();
            bail!("等待远端安装进程失败: {e}");
        }
        Err(_) => {
            let _ = child.kill().await;
            out_task.abort();
            err_task.abort();
            bail!("远端自动安装超时（{}s）", timeout.as_secs());
        }
    };

    let _ = out_task.await;
    let _ = err_task.await;

    if !status.success() {
        let tail = last_err.lock().await.clone();
        bail!(
            "远端自动安装失败（exit {:?}）{}",
            status.code(),
            if tail.is_empty() {
                String::new()
            } else {
                format!("：{tail}")
            }
        );
    }

    let resolved = installed_path
        .lock()
        .await
        .clone()
        .unwrap_or_else(|| "$HOME/.zeroflow-server/bin/zf".to_string());
    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_upgrade_script_backs_up_prev_before_replace() {
        let script = build_atomic_upgrade_script();
        let verify_idx = script.find("serve --info").unwrap();
        let cp_idx = script.find("zf.prev").unwrap();
        let atomic_prev_mv_idx = script.find("mv -f -- \"$PREV.new.$$\" \"$PREV\"").unwrap();
        let mv_idx = script.find("mv -f -- \"$TMP\" \"$BIN\"").unwrap();
        assert!(verify_idx < cp_idx, "升级脚本必须先校验新二进制再备份 zf.prev");
        assert!(
            cp_idx < atomic_prev_mv_idx && atomic_prev_mv_idx < mv_idx,
            "升级脚本必须原子生成 zf.prev 后再原子覆盖 zf"
        );
        assert!(script.contains("chmod -- 700 \"$TMP\""));
        assert!(script.contains("EXIT HUP INT TERM"));
    }

    #[test]
    fn atomic_upgrade_script_enforces_protocol_v2_and_supports_attach() {
        let script = build_atomic_upgrade_script();
        assert!(
            script.contains("\"protocol\":2,") && script.contains("\"protocol\":2}"),
            "升级脚本必须严格校验 protocol == 2（且拒绝 20 等前缀误判）"
        );
        assert!(
            script.contains("\"supports_attach\":true,")
                && script.contains("\"supports_attach\":true}"),
            "升级脚本必须严格校验 supports_attach == true，拦截旧版 v1 二进制误覆写"
        );
        assert!(
            script.contains("PROTOCOL_MISMATCH"),
            "新二进制不满足协议 v2 时必须输出结构化 PROTOCOL_MISMATCH 错误，便于清理过期本机缓存"
        );
    }

    #[test]
    fn find_local_server_binary_candidates_marks_explicit_and_auto_cache_distinctly() {
        let dir = tempfile::tempdir().unwrap();
        let cache_bin = expected_local_binary_path(dir.path(), "plan9", "riscv64");
        fs::create_dir_all(cache_bin.parent().unwrap()).unwrap();
        fs::write(&cache_bin, b"cached-zf").unwrap();

        let explicit_bin = dir.path().join("custom-zf");
        fs::write(&explicit_bin, b"explicit-zf").unwrap();

        let mut host = HostRecord::sample_ssh("prod", "10.0.0.5");
        host.local_server_binary = Some(explicit_bin.display().to_string());

        let cands = find_local_server_binary_candidates(&host, dir.path(), "plan9", "riscv64");
        assert_eq!(cands.len(), 2);
        assert_eq!(cands[0].path, explicit_bin);
        assert!(cands[0].explicit);
        assert!(!cands[0].is_auto_cache);
        assert_eq!(cands[1].path, cache_bin);
        assert!(!cands[1].explicit);
        assert!(cands[1].is_auto_cache);
    }

    #[test]
    fn probe_protocol_compatibility_requires_v2_and_supports_attach() {
        let make_probe = |bin: Option<&str>, protocol: Option<u32>, attach: bool| ProbeOutcome {
            os: "linux".into(),
            arch: "x86_64".into(),
            hostname: "dev".into(),
            username: "ubuntu".into(),
            home_dir: "/home/ubuntu".into(),
            zf_binary: bin.map(ToString::to_string),
            zf_version: Some("0.1.0".into()),
            zf_protocol: protocol,
            zf_build_id: None,
            zf_target: None,
            supports_attach: attach,
            daemon_running: false,
            daemon_pid: None,
            binary_path: None,
            has_prev_backup: false,
            remote_plugins_dir: None,
            remote_plugins_version: None,
            remote_plugins_fingerprint: None,
            remote_plugins_target: None,
            remote_plugins_names: Vec::new(),
            has_cargo: true,
            has_tar: true,
            has_curl: true,
            has_cc: true,
            checked_paths: Vec::new(),
            raw_logs: Vec::new(),
        };

        assert!(is_probe_protocol_compatible(&make_probe(
            Some("/home/ubuntu/.zeroflow-server/bin/zf"),
            Some(PROTOCOL_VERSION),
            true
        )));
        assert!(!is_probe_protocol_compatible(&make_probe(
            Some("/home/ubuntu/.zeroflow-server/bin/zf"),
            Some(1),
            false
        )));
        assert!(!is_probe_protocol_compatible(&make_probe(
            Some("/home/ubuntu/.zeroflow-server/bin/zf"),
            Some(PROTOCOL_VERSION),
            false
        )));
        assert!(!is_probe_protocol_compatible(&make_probe(
            None,
            Some(PROTOCOL_VERSION),
            true
        )));
    }

    #[test]
    fn rollback_script_verifies_prev_before_swap() {
        let script = build_rollback_script();
        let check_exists_idx = script.find("[ ! -f \"$PREV\" ]").unwrap();
        let verify_idx = script.find("serve --info").unwrap();
        let mv_idx = script.find("mv -f -- \"$PREV\" \"$BIN\"").unwrap();
        assert!(check_exists_idx < verify_idx, "回滚脚本必须先检查备份存在");
        assert!(verify_idx < mv_idx, "回滚脚本必须先校验备份可执行再原子切换");
    }

    #[test]
    fn validate_remote_download_url_requires_https_and_script_uses_double_dash() {
        assert!(validate_remote_download_url("https://example.com/zf").is_ok());
        assert!(validate_remote_download_url("HTTPS://example.com/releases/zf").is_ok());
        for bad in [
            "",
            "http://example.com/zf",
            "file:///etc/passwd",
            "ftp://example.com/zf",
            "-o/tmp/pwn",
            "https://example.com/zf bad",
            "https://example.com/zf\nrm",
            "https:///no-host",
        ] {
            assert!(
                validate_remote_download_url(bad).is_err(),
                "非法下载 URL 必须被拒绝: {bad}"
            );
        }
        let script = build_download_binary_script(None, "https://example.com/zf");
        assert!(script.contains("curl -fsSL -o \"$TMP\" -- 'https://example.com/zf'"));
        assert!(script.contains("wget -qO \"$TMP\" -- 'https://example.com/zf'"));
        assert!(script.contains("mv -f -- \"$PREV.new.$$\" \"$PREV\""));
    }

    #[cfg(unix)]
    #[test]
    fn pack_headless_source_tar_skips_symlinks() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let zf_root = root.path().join("ZeroFlow");
        let zpf_root = root.path().join("ZeroPluginFW");
        fs::create_dir_all(zf_root.join("crates/demo")).unwrap();
        fs::create_dir_all(zpf_root.join("crates")).unwrap();
        fs::write(zf_root.join("Cargo.toml"), "[workspace]\nmembers = []\n").unwrap();
        fs::write(zf_root.join("crates/demo/lib.rs"), "pub fn ok() {}\n").unwrap();
        // 制造指向自身父目录的循环符号链接
        symlink(&zf_root, zf_root.join("crates/demo/loop-link")).unwrap();

        let bytes = pack_headless_source_tar(&zf_root, Some(&zpf_root)).unwrap();
        let mut archive = tar::Archive::new(bytes.as_slice());
        let entries: Vec<String> = archive
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(entries.iter().any(|p| p == "ZeroFlow/crates/demo/lib.rs"));
        assert!(!entries.iter().any(|p| p.contains("loop-link")));
    }

    #[cfg(unix)]
    #[test]
    fn atomic_upgrade_and_rollback_scripts_execute_safely_in_sh() {
        use std::io::Write;
        use std::process::Command as StdCommand;

        let fake_home = tempfile::tempdir().unwrap();
        let bin_dir = fake_home.path().join(".zeroflow-server").join("bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let bin_path = bin_dir.join("zf");
        let prev_path = bin_dir.join("zf.prev");

        let v1_script = "#!/bin/sh\necho '{\"protocol\":1,\"version\":\"1.0.0\"}'\n";
        let v2_script = "#!/bin/sh\necho '{\"protocol\":2,\"version\":\"2.0.0\",\"supports_attach\":true}'\n";
        let bad_script = "#!/bin/sh\necho 'corrupted' >&2\nexit 1\n";

        // 0. 尝试用不兼容的旧版 v1 二进制执行升级必须被拦截并输出 PROTOCOL_MISMATCH
        let upgrade_script = build_atomic_upgrade_script();
        let mut v1_child = StdCommand::new("sh")
            .args(["-c", &upgrade_script])
            .env("HOME", fake_home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        v1_child.stdin.take().unwrap().write_all(v1_script.as_bytes()).unwrap();
        let v1_out = v1_child.wait_with_output().unwrap();
        assert!(!v1_out.status.success(), "旧版 v1 二进制必须被升级校验拒绝");
        assert!(
            String::from_utf8_lossy(&v1_out.stderr).contains("PROTOCOL_MISMATCH"),
            "拒绝旧版二进制时应包含 PROTOCOL_MISMATCH"
        );
        assert!(!bin_path.exists());

        // 1. 预置存量旧版 v1 二进制于远端路径
        fs::write(&bin_path, v1_script).unwrap();
        assert!(bin_path.is_file());
        assert!(!prev_path.exists());

        // 2. 损坏包升级应失败且不破坏存量 v1，也不产生残留 zf.new.*
        let mut bad_child = StdCommand::new("sh")
            .args(["-c", &upgrade_script])
            .env("HOME", fake_home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        bad_child.stdin.take().unwrap().write_all(bad_script.as_bytes()).unwrap();
        let bad_out = bad_child.wait_with_output().unwrap();
        assert!(!bad_out.status.success());
        assert_eq!(fs::read_to_string(&bin_path).unwrap(), v1_script);
        assert!(!prev_path.exists());

        // 3. 升级到 v2 应备份 v1 到 zf.prev 并替换 zf 为 v2
        let mut v2_child = StdCommand::new("sh")
            .args(["-c", &upgrade_script])
            .env("HOME", fake_home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        v2_child.stdin.take().unwrap().write_all(v2_script.as_bytes()).unwrap();
        let v2_out = v2_child.wait_with_output().unwrap();
        assert!(v2_out.status.success(), "升级 v2 失败: {}", String::from_utf8_lossy(&v2_out.stderr));
        assert_eq!(fs::read_to_string(&bin_path).unwrap(), v2_script);
        assert_eq!(fs::read_to_string(&prev_path).unwrap(), v1_script);

        // 4. 回滚应将 v1 恢复到 zf 并移除 zf.prev
        let rollback_script = build_rollback_script();
        let rb_out = StdCommand::new("sh")
            .args(["-c", &rollback_script])
            .env("HOME", fake_home.path())
            .output()
            .unwrap();
        assert!(rb_out.status.success(), "回滚失败: {}", String::from_utf8_lossy(&rb_out.stderr));
        assert_eq!(fs::read_to_string(&bin_path).unwrap(), v1_script);
        assert!(!prev_path.exists());

        // 5. 再次无备份回滚应报错
        let rb2_out = StdCommand::new("sh")
            .args(["-c", &rollback_script])
            .env("HOME", fake_home.path())
            .output()
            .unwrap();
        assert!(!rb2_out.status.success());
    }

    #[test]
    fn rewrite_headless_workspace_cargo_toml_test() {
        let sample = r#"[workspace]
members = [
    "crates/zf-cli",
    "apps/desktop/src-tauri",
    "plugins/zf-vcs-git",
]
[workspace.dependencies]
zpf-kernel = { path = "E:/projects/Zero/ZeroPluginFW/crates/zpf-kernel" }
zpf-sdk = { path = "../ZeroPluginFW/crates/zpf-sdk" }
zpf-ext = { version = "0.1.0", path = "/Users/dev/ZeroPluginFW/crates/zpf-ext" }
"#;
        let out = rewrite_headless_workspace_cargo_toml(sample);
        assert!(!out.contains("apps/desktop/src-tauri"));
        assert!(out.contains("\"crates/zf-cli\""));
        assert!(out.contains("\"../ZeroPluginFW/crates/zpf-kernel\""));
        assert!(out.contains("\"../ZeroPluginFW/crates/zpf-sdk\""));
        assert!(out.contains("version = \"0.1.0\", path = \"../ZeroPluginFW/crates/zpf-ext\""));
    }

    #[test]
    fn cargo_toml_requires_local_zpf_distinguishes_git_vs_local_path() {
        let git_cargo = r#"[workspace.dependencies]
zpf-kernel = { git = "https://github.com/wkcs/ZeroPluginFW.git", branch = "main" }
"#;
        assert!(!cargo_toml_requires_local_zpf(git_cargo));

        let local_cargo = r#"[workspace.dependencies]
zpf-kernel = { path = "../ZeroPluginFW/crates/zpf-kernel" }
"#;
        assert!(cargo_toml_requires_local_zpf(local_cargo));
    }

    #[test]
    fn packs_headless_source_tar_successfully() {
        let sources = resolve_local_source_roots()
            .expect("当前仓库（含 GitHub git 依赖的 ZeroPluginFW）必须能定位本地源码根");
        let tar_bytes =
            pack_headless_source_tar(&sources.zeroflow_root, sources.zpf_root.as_deref()).unwrap();
        assert!(
            tar_bytes.len() > 100_000,
            "tar bundle should contain workspace source"
        );
        assert!(
            tar_bytes.len() < 25 * 1024 * 1024,
            "tar bundle should skip target/ and node_modules/"
        );
    }
}

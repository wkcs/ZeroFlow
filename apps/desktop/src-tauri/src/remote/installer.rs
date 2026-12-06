//! 远端 `zf` 服务端全自动安装流水线：
//! - 方式 A：通过 `ZEROFLOW_REMOTE_DOWNLOAD_URL` 直接在远端拉取预编译二进制；
//! - 方式 B：打包轻量无头 Rust 源码（自动剔除 GUI/Tauri，~2MB）通过 SSH/WSL 流式同步至远端并实时直播编译；
//! - 方式 C：在 Windows 宿主机连接无 `cargo` 的 Linux SSH 服务器时，自动借用本机已装有 `cargo` 的 WSL 发行版编译并缓存后直接上传；
//! - 编译成功后自动将二进制回传缓存至本机 `~/.zeroflow/remote-bins/zf-<os>-<arch>`，后续同架构远端主机免编译秒传。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use super::transport::{
    build_remote_shell_command, build_remote_shell_command_compressed, expected_local_binary_path,
    posix_shell_quote, probe_remote,
};
use super::wsl::discover_wsl_distros;
use super::{RemoteKind, RemoteTarget};

pub type LogCallback = Arc<dyn Fn(String) + Send + Sync>;

/// 自动定位本机 ZeroFlow 与同级 ZeroPluginFW 源码根目录（完整支持 git worktree 场景）。
pub fn resolve_local_source_roots() -> Option<(PathBuf, PathBuf)> {
    let zf_candidates: Vec<PathBuf> = [
        std::env::var_os("ZEROFLOW_SOURCE_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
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
                let gd_path = PathBuf::from(gitdir);
                // <main_repo>/.git/worktrees/<name> -> parent().parent().parent() = <main_repo>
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

    Some((zf_root, zpf_root))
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
            if key.starts_with("zpf-") && rhs.contains("ZeroPluginFW/crates/") {
                if let Some(idx) = rhs.find("ZeroPluginFW/crates/") {
                    let tail = &rhs[idx..];
                    let rebuilt = format!("{lhs}= {{ path = \"../{tail}");
                    // 仅当原行中 path 引号前带有绝对路径时替换为相对路径
                    if !rhs.contains("\"../ZeroPluginFW/crates/") {
                        out.push(rebuilt);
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

/// 将无头服务端所需源码（`ZeroFlow/` + `ZeroPluginFW/`）打包为纯内存 POSIX tar 流（跳过 target / node_modules / .git / desktop GUI）。
pub fn pack_headless_source_tar(zeroflow_root: &Path, zpf_root: &Path) -> Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());

    // 1. ZeroFlow 根 Cargo.toml（剔除 desktop 成员）与 Cargo.lock
    let raw_cargo = fs::read_to_string(zeroflow_root.join("Cargo.toml"))
        .context("读取 ZeroFlow/Cargo.toml 失败")?;
    let headless_cargo = rewrite_headless_workspace_cargo_toml(&raw_cargo);
    append_bytes(&mut builder, "ZeroFlow/Cargo.toml", headless_cargo.as_bytes())?;

    let lock_path = zeroflow_root.join("Cargo.lock");
    if lock_path.is_file() {
        append_file(&mut builder, "ZeroFlow/Cargo.lock", &lock_path)?;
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

    // 3. 同级 ZeroPluginFW 核心 crates
    let zpf_cargo = zpf_root.join("Cargo.toml");
    if zpf_cargo.is_file() {
        append_file(&mut builder, "ZeroPluginFW/Cargo.toml", &zpf_cargo)?;
    }
    let zpf_crates = zpf_root.join("crates");
    if zpf_crates.is_dir() {
        append_dir_filtered(&mut builder, &zpf_crates, "ZeroPluginFW/crates")?;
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
        if path.is_dir() {
            append_dir_filtered(builder, &path, &next_tar)?;
        } else if path.is_file() {
            append_file(builder, &next_tar, &path)?;
        }
    }
    Ok(())
}

/// 若配置了 `ZEROFLOW_REMOTE_DOWNLOAD_URL` 模板（支持 `{version}` / `{os}` / `{arch}`），在远端直接下载安装。
pub async fn download_binary_from_url_on_remote(
    target: &RemoteTarget,
    url_template: &str,
    os: &str,
    arch: &str,
    log: &LogCallback,
) -> Result<String> {
    let url = url_template
        .replace("{version}", env!("CARGO_PKG_VERSION"))
        .replace("{os}", os)
        .replace("{arch}", arch);
    log(format!("[AutoInstall] 尝试从下载地址拉取远端 zf: {url}"));

    let quoted_url = posix_shell_quote(&url);
    let script = format!(
        r#"
set -e
mkdir -p "$HOME/.zeroflow-server/bin"
TMP="$HOME/.zeroflow-server/bin/zf.dl.$$"
if command -v curl >/dev/null 2>&1; then
  curl -fsSL {quoted_url} -o "$TMP"
elif command -v wget >/dev/null 2>&1; then
  wget -qO "$TMP" {quoted_url}
else
  echo "远端缺少 curl 与 wget" >&2
  exit 1
fi
chmod 700 "$TMP"
mv -f "$TMP" "$HOME/.zeroflow-server/bin/zf"
"$HOME/.zeroflow-server/bin/zf" serve --info
echo "@@ZF_INSTALLED@@$HOME/.zeroflow-server/bin/zf"
"#
    );

    run_streaming_remote_script(target, &script, Duration::from_secs(180), "[Download]", log).await
}

/// 将轻量服务端源码流式同步到远端 `~/.zeroflow-server/src/` 并实时直播编译安装 `~/.zeroflow-server/bin/zf`。
pub async fn sync_and_build_on_remote(
    target: &RemoteTarget,
    zeroflow_root: &Path,
    zpf_root: &Path,
    install_rustup_first: bool,
    log: &LogCallback,
) -> Result<String> {
    log("[AutoInstall] 正在打包轻量 ZeroFlow 无头服务端源码（自动跳过桌面 GUI/Tauri）...".into());
    let zf_r = zeroflow_root.to_path_buf();
    let zpf_r = zpf_root.to_path_buf();
    let tar_bytes = tokio::task::spawn_blocking(move || pack_headless_source_tar(&zf_r, &zpf_r))
        .await
        .map_err(|e| anyhow::anyhow!("打包源码任务异常: {e}"))??;

    let mb = tar_bytes.len() as f64 / (1024.0 * 1024.0);
    log(format!(
        "[AutoInstall] 源码包准备完成（{mb:.2} MB），正在传输至远端 ~/.zeroflow-server/src/ ..."
    ));

    // 1. 流式上传并解压源码包到远端
    let extract_script = r#"
set -e
rm -rf "$HOME/.zeroflow-server/src"
mkdir -p "$HOME/.zeroflow-server/src" "$HOME/.zeroflow-server/bin"
tar -xf - -C "$HOME/.zeroflow-server/src"
"#;
    let mut upload_cmd = build_remote_shell_command_compressed(target, extract_script)?;
    upload_cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut upload_child = upload_cmd.spawn().context("启动远端源码同步通道失败")?;
    {
        let mut stdin = upload_child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("无法获取源码上传 stdin"))?;
        stdin.write_all(&tar_bytes).await?;
        stdin.shutdown().await?;
    }
    let upload_out = tokio::time::timeout(Duration::from_secs(120), upload_child.wait_with_output())
        .await
        .map_err(|_| anyhow::anyhow!("上传源码包至远端超时（120s）"))??;
    if !upload_out.status.success() {
        let stderr = String::from_utf8_lossy(&upload_out.stderr);
        bail!(
            "远端解压源码包失败（exit {:?}）：{}",
            upload_out.status.code(),
            stderr.trim()
        );
    }
    log("[AutoInstall] 源码同步完成，开始在远端编译安装 `zf` 服务端（首次编译约需 1-3 分钟，后续同架构机器将自动复用缓存秒装）...".into());

    // 2. 可选自动安装 minimal rustup + 编译 release 版 `zf` 并安装至 ~/.zeroflow-server/bin/zf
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

    let build_script = format!(
        r#"
set -e
unset USERPROFILE ZEROFLOW_HOME ZEROFLOW_BUILTINS_ROOT ZEROFLOW_AGENTS_SKILLS_DIR ZEROFLOW_CONTRACTS_DIR ZF_BIN ZF_SOCKET ZF_RUN_TOKEN ZPF_ROOT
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
cp -f "$CARGO_TARGET_DIR/release/zf" "$HOME/.zeroflow-server/bin/zf.new"
chmod 700 "$HOME/.zeroflow-server/bin/zf.new"
mv -f "$HOME/.zeroflow-server/bin/zf.new" "$HOME/.zeroflow-server/bin/zf"
"$HOME/.zeroflow-server/bin/zf" serve --info
echo "@@ZF_INSTALLED@@$HOME/.zeroflow-server/bin/zf"
"#
    );

    run_streaming_remote_script(target, &build_script, Duration::from_secs(900), "[Build]", log)
        .await
}

/// 将远端刚编译好的 `zf` 二进制回传缓存到本机 `~/.zeroflow/remote-bins/zf-<os>-<arch>`，
/// 使后续连接任意同架构 SSH / WSL 主机均可免编译直接秒传。
pub async fn pull_binary_to_local_cache(
    target: &RemoteTarget,
    remote_zf_bin: &str,
    data_dir: &Path,
    os: &str,
    arch: &str,
    log: &LogCallback,
) -> Option<PathBuf> {
    let cache_path = expected_local_binary_path(data_dir, os, arch);
    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = cache_path.with_extension("downloading");
    let script = format!("cat {}", posix_shell_quote(remote_zf_bin));
    let Ok(mut cmd) = build_remote_shell_command_compressed(target, &script) else {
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
    let Ok(mut file) = tokio::fs::File::create(&tmp_path).await else {
        let _ = child.kill().await;
        return None;
    };

    let copy_res = tokio::time::timeout(Duration::from_secs(120), async {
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
    })
    .await;

    let status = child.wait().await.ok()?;
    if let Ok(Ok(total)) = copy_res {
        if status.success() && total > 1024 * 100 && fs::rename(&tmp_path, &cache_path).is_ok() {
            let mb = total as f64 / (1024.0 * 1024.0);
            log(format!(
                "[Cache] 已回传缓存至本机 {}（{mb:.2} MB），后续同架构主机将免编译秒装",
                cache_path.display()
            ));
            return Some(cache_path);
        }
    }
    let _ = fs::remove_file(&tmp_path);
    None
}

/// Windows 宿主机连接无 `cargo` 的 Linux SSH 远端时，尝试自动借用本机已装有 `cargo` 的 WSL 发行版编译同架构 `zf` 并缓存。
pub async fn try_build_via_local_wsl_for_linux_ssh(
    data_dir: &Path,
    target_os: &str,
    target_arch: &str,
    zeroflow_root: &Path,
    zpf_root: &Path,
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
        let wsl_target = RemoteTarget {
            id: format!("wsl:{}", distro.name),
            kind: RemoteKind::Wsl,
            label: distro.name.clone(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: Some(distro.name.clone()),
            wsl_user: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
        };

        let Ok(wsl_probe) = probe_remote(&wsl_target).await else {
            continue;
        };
        if wsl_probe.os != target_os || wsl_probe.arch != target_arch {
            continue;
        }
        // 若 WSL 里已经编译好兼容的 zf，直接回传缓存即可
        if let Some(existing_bin) = wsl_probe.zf_binary {
            log(format!(
                "[AutoInstall] 发现本机 WSL ({}) 已有同架构 zf ({existing_bin})，正在缓存并准备上传至 SSH 主机...",
                distro.name
            ));
            if let Some(cached) =
                pull_binary_to_local_cache(&wsl_target, &existing_bin, data_dir, target_os, target_arch, log).await
            {
                return Some(cached);
            }
        }
        if wsl_probe.has_cargo && wsl_probe.has_tar {
            log(format!(
                "[AutoInstall] 远端 SSH 缺少 cargo，自动借用本机 WSL ({}) 编译 {target_os}/{target_arch} 版 zf 后上传...",
                distro.name
            ));
            if let Ok(built_bin) =
                sync_and_build_on_remote(&wsl_target, zeroflow_root, zpf_root, false, log).await
            {
                if let Some(cached) =
                    pull_binary_to_local_cache(&wsl_target, &built_bin, data_dir, target_os, target_arch, log).await
                {
                    return Some(cached);
                }
            }
        }
    }

    None
}

async fn run_streaming_remote_script(
    target: &RemoteTarget,
    script: &str,
    timeout: Duration,
    tag: &'static str,
    log: &LogCallback,
) -> Result<String> {
    let mut cmd = build_remote_shell_command(target, script)?;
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
    fn rewrites_headless_cargo_toml_without_desktop_member() {
        let sample = r#"[workspace]
members = [
    "crates/zf-cli",
    "apps/desktop/src-tauri",
    "plugins/zf-vcs-git",
]
[workspace.dependencies]
zpf-kernel = { path = "E:/projects/Zero/ZeroPluginFW/crates/zpf-kernel" }
zpf-sdk = { path = "../ZeroPluginFW/crates/zpf-sdk" }
"#;
        let out = rewrite_headless_workspace_cargo_toml(sample);
        assert!(!out.contains("apps/desktop/src-tauri"));
        assert!(out.contains("\"crates/zf-cli\""));
        assert!(out.contains("\"../ZeroPluginFW/crates/zpf-kernel\""));
        assert!(out.contains("\"../ZeroPluginFW/crates/zpf-sdk\""));
    }

    #[test]
    fn packs_headless_source_tar_successfully() {
        if let Some((zf_root, zpf_root)) = resolve_local_source_roots() {
            let tar_bytes = pack_headless_source_tar(&zf_root, &zpf_root).unwrap();
            assert!(tar_bytes.len() > 100_000, "tar bundle should contain workspace source");
            assert!(
                tar_bytes.len() < 25 * 1024 * 1024,
                "tar bundle should skip target/ and node_modules/"
            );
        }
    }
}

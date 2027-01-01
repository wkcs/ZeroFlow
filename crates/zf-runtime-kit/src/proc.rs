//! 二进制探测、SemVer 版本门限与跨平台进程树隔离回收工具。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl SemVer {
    /// 从 CLI 版本输出文本中提取首个 `major.minor.patch` 语义版本号。
    pub fn parse(raw: &str) -> Option<Self> {
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_digit() {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                    i += 1;
                }
                let token = &raw[start..i];
                let mut parts = token.split('.');
                if let (Some(a), Some(b), Some(c)) = (parts.next(), parts.next(), parts.next()) {
                    if let (Ok(major), Ok(minor), Ok(patch)) =
                        (a.parse::<u64>(), b.parse::<u64>(), c.parse::<u64>())
                    {
                        return Some(Self {
                            major,
                            minor,
                            patch,
                        });
                    }
                }
            } else {
                i += 1;
            }
        }
        None
    }

    pub fn at_least(&self, major: u64, minor: u64, patch: u64) -> bool {
        *self
            >= Self {
                major,
                minor,
                patch,
            }
    }
}

#[cfg(windows)]
fn has_windows_exec_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("exe")
                || ext.eq_ignore_ascii_case("cmd")
                || ext.eq_ignore_ascii_case("bat")
                || ext.eq_ignore_ascii_case("com")
        })
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(windows)]
    {
        // Windows 无法直接 spawn 无后缀的 POSIX shell shim（如 npm/pi 生成的 `#!/bin/sh` 包装脚本）
        has_windows_exec_ext(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

/// 探测本机可执行文件：显式路径 > 自定义 `env` PATH > 进程 PATH > 通用用户安装目录。
/// 若具体运行时存在私有安装路径，请调用 [`find_binary_with_extra_dirs`] 由对应插件自行传入。
pub fn find_binary(
    explicit: Option<&str>,
    candidates: &[&str],
    env: &[(String, String)],
) -> Option<PathBuf> {
    find_binary_with_extra_dirs(explicit, candidates, env, &[])
}

/// 在 [`find_binary`] 基础上追加插件声明的额外搜索目录。
pub fn find_binary_with_extra_dirs(
    explicit: Option<&str>,
    candidates: &[&str],
    env: &[(String, String)],
    extra_dirs: &[PathBuf],
) -> Option<PathBuf> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if is_executable_file(&p) {
            return Some(p);
        }
    }

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Some((_, custom_path)) = env.iter().find(|(k, _)| k.eq_ignore_ascii_case("PATH")) {
        search_dirs.extend(std::env::split_paths(custom_path));
    }
    if let Some(sys_path) = std::env::var_os("PATH") {
        search_dirs.extend(std::env::split_paths(&sys_path));
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        search_dirs.push(home.join(".local/bin"));
        search_dirs.push(home.join(".bun/bin"));
        search_dirs.push(home.join(".npm-global/bin"));
        #[cfg(windows)]
        search_dirs.push(home.join("AppData/Roaming/npm"));
    }
    search_dirs.extend(extra_dirs.iter().cloned());
    #[cfg(unix)]
    {
        search_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        search_dirs.push(PathBuf::from("/usr/local/bin"));
    }

    for dir in search_dirs {
        for name in candidates {
            #[cfg(windows)]
            {
                let direct = dir.join(name);
                if is_executable_file(&direct) {
                    return Some(direct);
                }
                for ext in ["exe", "cmd", "bat", "com"] {
                    let with_ext = dir.join(format!("{name}.{ext}"));
                    if is_executable_file(&with_ext) {
                        return Some(with_ext);
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let direct = dir.join(name);
                if is_executable_file(&direct) {
                    return Some(direct);
                }
            }
        }
    }
    None
}

/// 带超时读取 CLI 版本输出并解析 `SemVer`。
pub async fn read_cli_version(bin: &Path, args: &[&str], timeout: Duration) -> Option<SemVer> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let output = tokio::time::timeout(timeout, cmd.output())
        .await
        .ok()?
        .ok()?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    SemVer::parse(&combined)
}

/// 将子进程配置为独立进程组（POSIX `setsid`）并抑制 Windows 控制台弹窗，确保可整树回收。
pub fn configure_isolated_command(cmd: &mut tokio::process::Command) {
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            // 新建会话与进程组，使子进程成为进程组长（pgid == pid）
            let rc = libc_setsid();
            if rc == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
}

#[cfg(unix)]
extern "C" {
    #[link_name = "setsid"]
    fn libc_setsid() -> i32;
    #[link_name = "kill"]
    fn libc_kill(pid: i32, sig: i32) -> i32;
}

/// 有限读取异步流前 `limit` 字节，同时排空剩余字节以防子进程写满管道缓冲阻塞。
async fn read_capped_and_drain<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if buf.len() < limit {
            let remain = limit - buf.len();
            buf.extend_from_slice(&chunk[..n.min(remain)]);
        }
    }
    buf
}

/// 在隔离进程组下运行带短超时的探测命令（如 `--version` / `models`）；超时即整树回收子进程。
pub async fn run_isolated_probe_command(
    bin: &Path,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
) -> Option<(std::process::ExitStatus, String, String)> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_isolated_command(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout_task = child
        .stdout
        .take()
        .map(|s| tokio::spawn(read_capped_and_drain(s, 131_072)));
    let stderr_task = child
        .stderr
        .take()
        .map(|s| tokio::spawn(read_capped_and_drain(s, 16_384)));

    match tokio::time::timeout(timeout, child.wait()).await {
        Ok(Ok(status)) => {
            let stdout_bytes = match stdout_task {
                Some(mut h) => match tokio::time::timeout(Duration::from_millis(200), &mut h).await
                {
                    Ok(Ok(b)) => b,
                    _ => {
                        h.abort();
                        Vec::new()
                    }
                },
                None => Vec::new(),
            };
            let stderr_bytes = match stderr_task {
                Some(mut h) => match tokio::time::timeout(Duration::from_millis(200), &mut h).await
                {
                    Ok(Ok(b)) => b,
                    _ => {
                        h.abort();
                        Vec::new()
                    }
                },
                None => Vec::new(),
            };
            Some((
                status,
                String::from_utf8_lossy(&stdout_bytes).into_owned(),
                String::from_utf8_lossy(&stderr_bytes).into_owned(),
            ))
        }
        _ => {
            kill_process_tree(&mut child).await;
            if let Some(h) = stdout_task {
                h.abort();
            }
            if let Some(h) = stderr_task {
                h.abort();
            }
            None
        }
    }
}

/// 异步读取 CLI 原始版本输出字符串（带进程隔离与超时回收）。
pub async fn read_cli_version_raw(
    bin: &Path,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
) -> Option<String> {
    let (status, stdout, stderr) = run_isolated_probe_command(bin, args, env, timeout).await?;
    if !status.success() {
        return None;
    }
    let raw_out = stdout.trim();
    let raw = if !raw_out.is_empty() {
        raw_out.to_string()
    } else {
        stderr.trim().to_string()
    };
    if raw.is_empty() {
        None
    } else {
        Some(raw)
    }
}

/// 跨平台彻底回收子进程树，避免 ZeroPluginFW `$release` 遗留孤儿进程。
pub async fn kill_process_tree(child: &mut tokio::process::Child) {
    let Some(pid) = child.id() else {
        let _ = child.wait().await;
        return;
    };

    #[cfg(unix)]
    {
        // 防御 pid <= 1 或 i32 溢出：绝不向系统全局/自身进程组发信号
        let Some(pgid) = i32::try_from(pid).ok().filter(|&p| p > 1).map(|p| -p) else {
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
            return;
        };
        // 先向进程组发送 SIGTERM(15)，给予优雅退出窗口
        unsafe {
            let _ = libc_kill(pgid, 15);
        }
        if tokio::time::timeout(Duration::from_millis(1500), child.wait())
            .await
            .is_err()
        {
            // 超时则强制 SIGKILL(9) 整棵进程组
            unsafe {
                let _ = libc_kill(pgid, 9);
            }
            let _ = child.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
        }
    }

    #[cfg(windows)]
    {
        let mut killer = tokio::process::Command::new("taskkill");
        killer
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
        let _ = tokio::time::timeout(Duration::from_secs(3), killer.status()).await;
        let _ = child.kill().await;
        let _ = tokio::time::timeout(Duration::from_millis(500), child.wait()).await;
    }
}

/// 探测由 `configure_isolated_command` 启动的进程组（`pgid == pid`）内是否存在仍在运行的后代后台子进程。
/// 用于 `health_check().has_active_background_work` 防止空闲回收器误杀 Dev Server 等后台子进程。
pub async fn process_group_has_descendants(pid: u32) -> bool {
    if pid <= 1 {
        return false;
    }

    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return false;
        };
        for entry in entries.flatten() {
            let Ok(entry_pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if entry_pid == pid {
                continue;
            }
            let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some(rparen) = stat.rfind(')') else {
                continue;
            };
            let rest = stat.get(rparen + 2..).unwrap_or("");
            let mut parts = rest.split_whitespace();
            let Some(state) = parts.next() else {
                continue;
            };
            if state == "Z" || state == "X" {
                continue;
            }
            let ppid = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            let pgrp = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
            if ppid == pid || pgrp == pid {
                return true;
            }
        }
        return false;
    }

    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let mut cmd = tokio::process::Command::new("ps");
        cmd.args(["-Ao", "pid=,ppid=,pgid=,stat="])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_isolated_command(&mut cmd);
        let Ok(mut child) = cmd.spawn() else {
            return false;
        };
        let stdout_task = child
            .stdout
            .take()
            .map(|s| tokio::spawn(read_capped_and_drain(s, 262_144)));
        let status_ok = tokio::time::timeout(Duration::from_millis(500), child.wait())
            .await
            .ok()
            .and_then(Result::ok)
            .is_some_and(|s| s.success());
        if !status_ok {
            kill_process_tree(&mut child).await;
            if let Some(h) = stdout_task {
                h.abort();
            }
            return false;
        }
        let bytes = match stdout_task {
            Some(mut h) => match tokio::time::timeout(Duration::from_millis(200), &mut h).await {
                Ok(Ok(b)) => b,
                _ => {
                    h.abort();
                    Vec::new()
                }
            },
            None => Vec::new(),
        };
        let output = String::from_utf8_lossy(&bytes);
        for line in output.lines() {
            let mut parts = line.split_whitespace();
            let Some(entry_pid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            if entry_pid == pid {
                continue;
            }
            let Some(ppid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Some(pgid) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let stat = parts.next().unwrap_or("");
            if stat.starts_with('Z') {
                continue;
            }
            if ppid == pid || pgid == pid {
                return true;
            }
        }
        false
    }

    #[cfg(not(unix))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_semver_from_noisy_cli_banner() {
        assert_eq!(
            SemVer::parse("opencode version v2.0.14-beta.1 (commit abc123)"),
            Some(SemVer {
                major: 2,
                minor: 0,
                patch: 14,
            })
        );
        assert_eq!(
            SemVer::parse("1.12.0"),
            Some(SemVer {
                major: 1,
                minor: 12,
                patch: 0,
            })
        );
        assert!(SemVer::parse("2.0.14").unwrap().at_least(2, 0, 14));
        assert!(!SemVer::parse("2.0.13").unwrap().at_least(2, 0, 14));
        assert_eq!(SemVer::parse("no version here"), None);
    }

    #[test]
    fn find_binary_prefers_explicit_then_env_path() {
        let tmp = tempfile::tempdir().unwrap();
        let bin_name = if cfg!(windows) { "fake-cli.cmd" } else { "fake-cli" };
        let fake = tmp.path().join(bin_name);
        std::fs::write(&fake, "#!/bin/sh\necho 1.2.3\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        // 显式路径优先
        let got = find_binary(Some(&fake.display().to_string()), &["other"], &[]);
        assert_eq!(got.as_deref(), Some(fake.as_path()));

        // 通过自定义 PATH 环境变量命中
        let env = vec![("PATH".to_string(), tmp.path().display().to_string())];
        let got_env = find_binary(None, &[bin_name], &env);
        assert_eq!(got_env.as_deref(), Some(fake.as_path()));
    }

    #[cfg(windows)]
    #[test]
    fn find_binary_skips_extensionless_shell_shim_on_windows() {
        let tmp = tempfile::tempdir().unwrap();
        // 同目录下同时存在无后缀 sh shim 与 .cmd 启动脚本时，必须跳过前者命中 .cmd
        let shim = tmp.path().join("mock-agent");
        let cmd = tmp.path().join("mock-agent.cmd");
        std::fs::write(&shim, "#!/bin/sh\necho 1.0.0\n").unwrap();
        std::fs::write(&cmd, "@ECHO off\r\necho 1.0.0\r\n").unwrap();

        let env = vec![("PATH".to_string(), tmp.path().display().to_string())];
        let got = find_binary(None, &["mock-agent"], &env);
        assert_eq!(got.as_deref(), Some(cmd.as_path()));

        // 若同时存在 .exe，应优先命中 .exe
        let exe = tmp.path().join("mock-agent.exe");
        std::fs::write(&exe, b"MZ").unwrap();
        let got_exe = find_binary(None, &["mock-agent"], &env);
        assert_eq!(got_exe.as_deref(), Some(exe.as_path()));
    }

    #[tokio::test]
    async fn read_cli_version_and_kill_tree_work() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let ver_script = tmp.path().join("mock-ver");
            std::fs::write(&ver_script, "#!/bin/sh\necho 'codex-cli 0.98.3'\n").unwrap();
            std::fs::set_permissions(&ver_script, std::fs::Permissions::from_mode(0o755)).unwrap();
            let v = read_cli_version(&ver_script, &["--version"], Duration::from_secs(3)).await;
            assert_eq!(
                v,
                Some(SemVer {
                    major: 0,
                    minor: 98,
                    patch: 3
                })
            );

            // 验证隔离进程组可被彻底回收
            let mut cmd = tokio::process::Command::new("/bin/sh");
            cmd.args(["-c", "sleep 30 & wait"]);
            configure_isolated_command(&mut cmd);
            let mut child = cmd.spawn().unwrap();
            tokio::time::sleep(Duration::from_millis(80)).await;
            kill_process_tree(&mut child).await;
            let status = child.try_wait().unwrap();
            assert!(status.is_some(), "进程树被回收后应已退出");
        }
    }
}

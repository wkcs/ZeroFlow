//! 桌面端单实例保护与跨进程唤醒（零新增外部依赖，仅用户级本地 IPC）。
//!
//! - Unix：`<data_dir>/desktop-instance.sock`（权限 `0600`）
//! - Windows：`\\.\pipe\zeroflow-desktop-<hash>`（通过 `zf_host::create_secured_pipe` 限制当前用户 SID）
//!
//! 重复启动 ZeroFlow 时，新进程会将命令行参数发送给已运行的唯一主进程，
//! 由主进程聚焦现有窗口（或打开远端窗口）后，新进程立即退出。

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::commands::{focus_primary_local_window, open_remote_window_internal};
use crate::parse_cli_remote_target_from;
use crate::remote::RemoteOpenRequest;
use crate::state::AppRouter;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstancePayload {
    args: Vec<String>,
}

/// 稳定计算桌面单实例 IPC 端点（Windows 管道名使用 64 位 FNV-1a 哈希）。
pub fn desktop_instance_endpoint(data_dir: &Path) -> String {
    #[cfg(windows)]
    {
        let canonical = data_dir
            .canonicalize()
            .unwrap_or_else(|_| data_dir.to_path_buf());
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in canonical.to_string_lossy().as_bytes() {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        format!(r"\\.\pipe\zeroflow-desktop-{h:016x}")
    }
    #[cfg(not(windows))]
    {
        data_dir.join("desktop-instance.sock").display().to_string()
    }
}

/// 持有桌面单实例 IPC 监听生命周期；退出时自动清理 Unix socket 文件。
pub struct SingleInstanceGuard {
    #[cfg_attr(windows, allow(dead_code))]
    endpoint: String,
    shutdown_tx: Option<tokio::sync::watch::Sender<bool>>,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        #[cfg(not(windows))]
        {
            let _ = fs::remove_file(&self.endpoint);
        }
    }
}

/// 尝试将命令行参数移交给已运行的 ZeroFlow 主实例；若移交成功返回 `true`，调用方应立即退出。
pub fn try_handover_to_existing_instance(data_dir: &Path, args: &[String]) -> bool {
    let endpoint = desktop_instance_endpoint(data_dir);
    let payload = match serde_json::to_string(&InstancePayload {
        args: args.to_vec(),
    }) {
        Ok(s) => s,
        Err(_) => return false,
    };

    #[cfg(not(windows))]
    {
        use std::os::unix::net::UnixStream;
        let Ok(mut stream) = UnixStream::connect(&endpoint) else {
            return false;
        };
        let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
        let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
        if writeln!(stream, "{payload}").is_err() || stream.flush().is_err() {
            return false;
        }
        let mut ack = String::new();
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut ack).is_ok() && ack.trim() == "ok"
    }

    #[cfg(windows)]
    {
        let Ok(mut file) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&endpoint)
        else {
            return false;
        };
        if writeln!(file, "{payload}").is_err() || file.flush().is_err() {
            return false;
        }
        let mut ack = String::new();
        let mut reader = BufReader::new(file);
        reader.read_line(&mut ack).is_ok() && ack.trim() == "ok"
    }
}

fn handle_secondary_invocation(app: &AppHandle, raw_line: &str) {
    let payload: InstancePayload = match serde_json::from_str(raw_line.trim()) {
        Ok(p) => p,
        Err(_) => InstancePayload { args: Vec::new() },
    };

    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(target) = parse_cli_remote_target_from(&payload.args) {
            let router = app_handle.state::<AppRouter>();
            if open_remote_window_internal(
                &app_handle,
                &router,
                RemoteOpenRequest {
                    target,
                    force_new_window: false,
                },
            )
            .is_ok()
            {
                #[cfg(target_os = "macos")]
                crate::platform_macos::activate_app();
                return;
            }
        }
        let _ = focus_primary_local_window(&app_handle);
        #[cfg(target_os = "macos")]
        crate::platform_macos::activate_app();
    });
}

/// 在当前主进程内启动单实例 IPC 监听循环，返回需托管在 Tauri state 中的守卫。
pub fn spawn_single_instance_listener(
    app: AppHandle,
    data_dir: PathBuf,
) -> Result<SingleInstanceGuard> {
    let _ = fs::create_dir_all(&data_dir);
    let endpoint = desktop_instance_endpoint(&data_dir);
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    #[cfg(not(windows))]
    {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener as StdUnixListener;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        // Tauri `setup` 运行在同步主线程（无 Tokio reactor），先用标准库同步绑定并设为非阻塞，
        // 再进入 `tauri::async_runtime::spawn` 内部转换为异步 `tokio::net::UnixListener`
        let _ = fs::remove_file(&endpoint);
        let std_listener = StdUnixListener::bind(&endpoint)?;
        let _ = fs::set_permissions(&endpoint, fs::Permissions::from_mode(0o600));
        std_listener.set_nonblocking(true)?;

        tauri::async_runtime::spawn(async move {
            let Ok(listener) = UnixListener::from_std(std_listener) else {
                return;
            };
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        match accepted {
                            Ok((stream, _)) => {
                                let app_c = app.clone();
                                tokio::spawn(async move {
                                    let (r, mut w) = tokio::io::split(stream);
                                    let mut reader = tokio::io::BufReader::new(r);
                                    let mut line = String::new();
                                    let read_res = tokio::time::timeout(
                                        Duration::from_millis(500),
                                        reader.read_line(&mut line),
                                    )
                                    .await;
                                    if matches!(read_res, Ok(Ok(n)) if n > 0) {
                                        handle_secondary_invocation(&app_c, &line);
                                        let _ = w.write_all(b"ok\n").await;
                                        let _ = w.flush().await;
                                    }
                                });
                            }
                            Err(_) => {
                                tokio::time::sleep(Duration::from_millis(50)).await;
                            }
                        }
                    }
                }
            }
        });
    }

    #[cfg(windows)]
    {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let ep = endpoint.clone();
        let app_arc = Arc::new(app);
        tauri::async_runtime::spawn(async move {
            let mut first = true;
            loop {
                let server = match zf_host::create_secured_pipe(&ep, first) {
                    Ok(s) => {
                        first = false;
                        s
                    }
                    Err(_) => {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        continue;
                    }
                };
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    res = server.connect() => {
                        if res.is_ok() {
                            let app_c = Arc::clone(&app_arc);
                            tokio::spawn(async move {
                                let (r, mut w) = tokio::io::split(server);
                                let mut reader = tokio::io::BufReader::new(r);
                                let mut line = String::new();
                                let read_res = tokio::time::timeout(
                                    Duration::from_millis(500),
                                    reader.read_line(&mut line),
                                )
                                .await;
                                if matches!(read_res, Ok(Ok(n)) if n > 0) {
                                    handle_secondary_invocation(&app_c, &line);
                                    let _ = w.write_all(b"ok\n").await;
                                    let _ = w.flush().await;
                                }
                            });
                        }
                    }
                }
            }
        });
    }

    Ok(SingleInstanceGuard {
        endpoint,
        shutdown_tx: Some(shutdown_tx),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoint_is_stable_and_scoped_to_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let a = desktop_instance_endpoint(tmp.path());
        let b = desktop_instance_endpoint(tmp.path());
        assert_eq!(a, b);
        #[cfg(not(windows))]
        assert!(a.ends_with("desktop-instance.sock"));
        #[cfg(windows)]
        assert!(a.starts_with(r"\\.\pipe\zeroflow-desktop-"));
    }

    #[cfg(not(windows))]
    #[test]
    fn unix_listener_binds_outside_tokio_reactor_and_accepts_handover() {
        use std::os::unix::net::UnixListener as StdUnixListener;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        use tokio::net::UnixListener;

        let tmp = tempfile::tempdir().unwrap();
        let endpoint = desktop_instance_endpoint(tmp.path());
        // 验证同步线程（无 Tokio reactor）下可安全绑定与设置非阻塞
        let std_listener = StdUnixListener::bind(&endpoint).unwrap();
        std_listener.set_nonblocking(true).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let data_dir = tmp.path().to_path_buf();
        let received = rt.block_on(async move {
            let listener = UnixListener::from_std(std_listener).unwrap();
            let srv = tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let (r, mut w) = tokio::io::split(stream);
                let mut reader = tokio::io::BufReader::new(r);
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                w.write_all(b"ok\n").await.unwrap();
                w.flush().await.unwrap();
                line
            });

            let handed_over = tokio::task::spawn_blocking(move || {
                try_handover_to_existing_instance(&data_dir, &["--remote-ssh".into(), "demo".into()])
            })
            .await
            .unwrap();
            assert!(handed_over);
            srv.await.unwrap()
        });

        let parsed: InstancePayload = serde_json::from_str(received.trim()).unwrap();
        assert_eq!(parsed.args, vec!["--remote-ssh", "demo"]);
    }
}

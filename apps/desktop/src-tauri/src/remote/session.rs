//! 远端工作台多路复用会话管理器（每个远端窗口持有独立 `RemoteSession`，严格隔离事件与 RPC）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_workbench::protocol::{decode_wire_frame, encode_wire_frame, WireMessage, PROTOCOL_VERSION};
use zf_workbench::HostInfoDto;

use super::installer::{
    download_binary_from_url_on_remote, pull_binary_to_local_cache, resolve_local_source_roots,
    sync_and_build_on_remote, try_build_via_local_wsl_for_linux_ssh, LogCallback,
};
use super::transport::{
    deploy_binary_to_remote, expected_local_binary_path, find_local_server_binary, probe_remote,
    run_remote_bootstrap_command, spawn_remote_server,
};
use super::{RemoteConnectionPhase, RemoteConnectionStatus, RemoteKind, RemoteTarget};

const MAX_LOG_LINES: usize = 200;

pub type WindowEventEmitter = Arc<dyn Fn(&str, &str, serde_json::Value) + Send + Sync>;
pub type OnConnectedCallback = Arc<dyn Fn(&str) + Send + Sync>;

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<serde_json::Value, String>>>>>;
type PongMap = Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>>;

struct ActiveConnection {
    out_tx: mpsc::Sender<WireMessage>,
    pending: PendingMap,
    pongs: PongMap,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
}

pub struct RemoteSession {
    window_label: String,
    target: RwLock<RemoteTarget>,
    data_dir: PathBuf,
    status: RwLock<RemoteConnectionStatus>,
    conn: Mutex<Option<ActiveConnection>>,
    next_id: AtomicU64,
    connect_epoch: AtomicU64,
    allow_rustup_install: AtomicBool,
    emitter: WindowEventEmitter,
    on_connected: Option<OnConnectedCallback>,
}

impl RemoteSession {
    pub fn new(
        window_label: String,
        target: RemoteTarget,
        data_dir: PathBuf,
        emitter: WindowEventEmitter,
        on_connected: Option<OnConnectedCallback>,
    ) -> Arc<Self> {
        let initial_status = RemoteConnectionStatus::initial_connecting(&target);
        Arc::new(Self {
            window_label,
            target: RwLock::new(target),
            data_dir,
            status: RwLock::new(initial_status),
            conn: Mutex::new(None),
            next_id: AtomicU64::new(1),
            connect_epoch: AtomicU64::new(0),
            allow_rustup_install: AtomicBool::new(false),
            emitter,
            on_connected,
        })
    }

    pub fn window_label(&self) -> &str {
        &self.window_label
    }

    pub fn target(&self) -> RemoteTarget {
        self.target.read().unwrap().clone()
    }

    pub fn status(&self) -> RemoteConnectionStatus {
        self.status.read().unwrap().clone()
    }

    pub fn host_info(&self) -> Option<HostInfoDto> {
        self.status.read().unwrap().host_info.clone()
    }

    fn emit_to_window(&self, event: &str, payload: serde_json::Value) {
        (self.emitter)(&self.window_label, event, payload);
    }

    fn push_log(&self, line: impl Into<String>) {
        let msg = line.into();
        let snapshot = {
            let mut st = self.status.write().unwrap();
            st.logs.push(msg);
            if st.logs.len() > MAX_LOG_LINES {
                let drop_count = st.logs.len() - MAX_LOG_LINES;
                st.logs.drain(..drop_count);
            }
            st.clone()
        };
        if let Ok(val) = serde_json::to_value(&snapshot) {
            self.emit_to_window("zeroflow://remote-status", val);
        }
    }

    fn update_status(&self, f: impl FnOnce(&mut RemoteConnectionStatus)) {
        let snapshot = {
            let mut st = self.status.write().unwrap();
            f(&mut st);
            st.clone()
        };
        if let Ok(val) = serde_json::to_value(&snapshot) {
            self.emit_to_window("zeroflow://remote-status", val);
        }
    }

    pub fn start_connect(self: Arc<Self>) {
        let epoch = self.connect_epoch.fetch_add(1, Ordering::SeqCst) + 1;
        tauri::async_runtime::spawn(async move {
            self.run_connect_pipeline(epoch).await;
        });
    }

    pub async fn reconnect(self: Arc<Self>) -> RemoteConnectionStatus {
        self.disconnect_internal(false).await;
        let target = self.target();
        self.update_status(|st| {
            st.phase = RemoteConnectionPhase::Reconnecting;
            st.message = format!("正在重新连接 {}...", target.display_address());
            st.error_code = None;
        });
        let snapshot = self.status();
        self.start_connect();
        snapshot
    }

    pub async fn update_overrides_and_reconnect(
        self: Arc<Self>,
        remote_binary_path: Option<String>,
        local_server_binary: Option<String>,
        bootstrap_command: Option<String>,
        allow_rustup_install: Option<bool>,
    ) -> RemoteConnectionStatus {
        if let Some(flag) = allow_rustup_install {
            self.allow_rustup_install.store(flag, Ordering::SeqCst);
        }
        {
            let mut t = self.target.write().unwrap();
            if let Some(p) = remote_binary_path {
                let cleaned = p.trim().to_string();
                t.remote_binary_path = if cleaned.is_empty() { None } else { Some(cleaned) };
            }
            if let Some(p) = local_server_binary {
                let cleaned = p.trim().to_string();
                t.local_server_binary = if cleaned.is_empty() { None } else { Some(cleaned) };
            }
            if let Some(c) = bootstrap_command {
                let cleaned = c.trim().to_string();
                t.bootstrap_command = if cleaned.is_empty() { None } else { Some(cleaned) };
            }
        }
        self.reconnect().await
    }

    async fn run_connect_pipeline(self: Arc<Self>, epoch: u64) {
        let target = self.target();
        self.update_status(|st| {
            st.phase = RemoteConnectionPhase::Probing;
            st.message = format!("正在探测远端环境 ({})...", target.display_address());
            st.error_code = None;
            st.logs.clear();
        });
        self.push_log(format!(
            "[ZeroFlow Remote] 开始连接 {:?} 目标: {}",
            target.kind,
            target.display_address()
        ));

        // 1. 探测远端 OS/Arch 与已安装的 zf 服务
        let mut probe = match probe_remote(&target).await {
            Ok(p) => p,
            Err(e) => {
                if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                    return;
                }
                let err_str = e.to_string();
                let code = if err_str.to_lowercase().contains("permission denied")
                    || err_str.to_lowercase().contains("publickey")
                {
                    "AUTH_FAILED"
                } else {
                    "UNREACHABLE"
                };
                self.push_log(format!("[ERROR] {err_str}"));
                self.update_status(|st| {
                    st.phase = RemoteConnectionPhase::Error;
                    st.error_code = Some(code.into());
                    st.message = err_str;
                });
                return;
            }
        };

        if self.connect_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }

        for l in &probe.raw_logs {
            self.push_log(l.clone());
        }
        self.push_log(format!(
            "[Probe] 远端主机: {}@{} ({}/{}) HOME={}",
            probe.username, probe.hostname, probe.os, probe.arch, probe.home_dir
        ));

        let expected_cache = expected_local_binary_path(&self.data_dir, &probe.os, &probe.arch);
        let local_sources = resolve_local_source_roots();
        let can_auto_rustup =
            probe.has_curl && probe.has_tar && local_sources.is_some() && !probe.has_cargo;
        self.update_status(|st| {
            st.detected_os = Some(probe.os.clone());
            st.detected_arch = Some(probe.arch.clone());
            st.checked_paths = probe.checked_paths.clone();
            st.expected_local_binary_path = Some(expected_cache.display().to_string());
            st.remote_has_cargo = probe.has_cargo;
            st.remote_has_curl = probe.has_curl;
            st.can_auto_install_rust = can_auto_rustup;
        });

        let log_cb: LogCallback = {
            let sess_c = Arc::clone(&self);
            Arc::new(move |line: String| {
                sess_c.push_log(line);
            })
        };

        // 2. 若远端尚未安装兼容 `zf`，执行全自动部署流水线：
        //    本地预编译缓存上传 -> 下载 URL -> 自定义脚本 -> 远端自动源码编译(+缓存) -> WSL 交叉编译(+上传)
        let remote_zf_bin = if let Some(bin) = probe.zf_binary.clone() {
            self.push_log(format!(
                "[Probe] 发现远端 zf 服务: {bin} (version={}, protocol={})",
                probe.zf_version.as_deref().unwrap_or("?"),
                probe.zf_protocol.unwrap_or(0)
            ));
            bin
        } else if let Some(local_bin) =
            find_local_server_binary(&target, &self.data_dir, &probe.os, &probe.arch)
        {
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Deploying;
                st.message = format!(
                    "远端未检测到 zf，正在自动上传预编译二进制 {} ...",
                    local_bin.display()
                );
            });
            self.push_log(format!(
                "[Deploy] 正在上传 {} -> ~/.zeroflow-server/bin/zf",
                local_bin.display()
            ));
            match deploy_binary_to_remote(&target, &local_bin).await {
                Ok(deployed_path) => {
                    self.push_log(format!("[Deploy] 上传并校验通过: {deployed_path}"));
                    deployed_path
                }
                Err(e) => {
                    if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                        return;
                    }
                    let msg = format!("自动部署远端 zf 失败：{e}");
                    self.push_log(format!("[ERROR] {msg}"));
                    self.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Error;
                        st.error_code = Some("DEPLOY_FAILED".into());
                        st.message = msg;
                    });
                    return;
                }
            }
        } else if let Some(url_tpl) = std::env::var("ZEROFLOW_REMOTE_DOWNLOAD_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Deploying;
                st.message = "远端未检测到 zf，正在自动下载预编译二进制...".into();
            });
            match download_binary_from_url_on_remote(&target, &url_tpl, &probe.os, &probe.arch, &log_cb)
                .await
            {
                Ok(installed) => {
                    self.push_log(format!("[Deploy] 下载安装完成: {installed}"));
                    let _ = pull_binary_to_local_cache(
                        &target,
                        &installed,
                        &self.data_dir,
                        &probe.os,
                        &probe.arch,
                        &log_cb,
                    )
                    .await;
                    installed
                }
                Err(e) => {
                    if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                        return;
                    }
                    let msg = format!("自动下载远端 zf 失败：{e}");
                    self.push_log(format!("[ERROR] {msg}"));
                    self.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Error;
                        st.error_code = Some("DEPLOY_FAILED".into());
                        st.message = msg;
                    });
                    return;
                }
            }
        } else if let Some(boot_cmd) = target
            .bootstrap_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Deploying;
                st.message = "正在远端执行自定义初始化命令...".into();
            });
            self.push_log(format!("[Bootstrap] 执行: {boot_cmd}"));
            match run_remote_bootstrap_command(&target, boot_cmd).await {
                Ok(logs) => {
                    for l in logs {
                        self.push_log(l);
                    }
                }
                Err(e) => {
                    if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                        return;
                    }
                    let msg = e.to_string();
                    self.push_log(format!("[ERROR] {msg}"));
                    self.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Error;
                        st.error_code = Some("BOOTSTRAP_FAILED".into());
                        st.message = msg;
                    });
                    return;
                }
            }
            match probe_remote(&target).await {
                Ok(reprobe) => {
                    probe = reprobe;
                    if let Some(bin) = probe.zf_binary.clone() {
                        bin
                    } else {
                        let msg =
                            "初始化命令执行完成，但仍未检测到支持 `zf serve` 的二进制。".into();
                        self.push_log(format!("[ERROR] {msg}"));
                        self.update_status(|st| {
                            st.phase = RemoteConnectionPhase::Error;
                            st.error_code = Some("SERVER_BINARY_MISSING".into());
                            st.message = msg;
                        });
                        return;
                    }
                }
                Err(e) => {
                    let msg = format!("初始化后复检远端失败：{e}");
                    self.push_log(format!("[ERROR] {msg}"));
                    self.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Error;
                        st.error_code = Some("SERVER_BINARY_MISSING".into());
                        st.message = msg;
                    });
                    return;
                }
            }
        } else if let Some((ref zf_root, ref zpf_root)) = local_sources {
            let allow_rustup = self.allow_rustup_install.load(Ordering::SeqCst);
            if probe.has_tar && (probe.has_cargo || (allow_rustup && probe.has_curl)) {
                let msg = if probe.has_cargo {
                    format!(
                        "远端 ({}/{}) 未安装 zf，正在自动同步源码并在远端编译安装...",
                        probe.os, probe.arch
                    )
                } else {
                    format!(
                        "正在为远端 ({}/{}) 自动安装 Rust 工具链并编译部署 zf...",
                        probe.os, probe.arch
                    )
                };
                self.update_status(|st| {
                    st.phase = RemoteConnectionPhase::Deploying;
                    st.message = msg;
                });
                match sync_and_build_on_remote(
                    &target,
                    zf_root,
                    zpf_root,
                    allow_rustup && !probe.has_cargo,
                    &log_cb,
                )
                .await
                {
                    Ok(installed) => {
                        if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                            return;
                        }
                        self.push_log(format!("[AutoInstall] 远端编译安装成功: {installed}"));
                        // 自动回传缓存到本机 ~/.zeroflow/remote-bins/，后续同架构机器免编译秒装
                        let _ = pull_binary_to_local_cache(
                            &target,
                            &installed,
                            &self.data_dir,
                            &probe.os,
                            &probe.arch,
                            &log_cb,
                        )
                        .await;
                        installed
                    }
                    Err(e) => {
                        if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                            return;
                        }
                        let err_msg = format!("自动编译安装远端 zf 失败：{e}");
                        self.push_log(format!("[ERROR] {err_msg}"));
                        self.update_status(|st| {
                            st.phase = RemoteConnectionPhase::Error;
                            st.error_code = Some("DEPLOY_FAILED".into());
                            st.message = err_msg;
                        });
                        return;
                    }
                }
            } else if target.kind == RemoteKind::Ssh && probe.os == "linux" && cfg!(windows) {
                // Windows 连接无 cargo 的 Linux SSH 服务器时，尝试自动借用本机 WSL 编译同架构 zf 后直接上传
                self.update_status(|st| {
                    st.phase = RemoteConnectionPhase::Deploying;
                    st.message = format!(
                        "远端 SSH ({}/{}) 缺少 cargo，正在检查能否借用本机 WSL 自动构建并上传 zf...",
                        probe.os, probe.arch
                    );
                });
                if let Some(cached_bin) = try_build_via_local_wsl_for_linux_ssh(
                    &self.data_dir,
                    &probe.os,
                    &probe.arch,
                    zf_root,
                    zpf_root,
                    &log_cb,
                )
                .await
                {
                    self.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Deploying;
                        st.message = format!(
                            "已通过本机 WSL 构建 {}，正在上传至远端 SSH 主机...",
                            cached_bin.display()
                        );
                    });
                    match deploy_binary_to_remote(&target, &cached_bin).await {
                        Ok(deployed_path) => {
                            self.push_log(format!("[Deploy] 上传并校验通过: {deployed_path}"));
                            deployed_path
                        }
                        Err(e) => {
                            let err_msg = format!("上传 WSL 构建的 zf 失败：{e}");
                            self.push_log(format!("[ERROR] {err_msg}"));
                            self.update_status(|st| {
                                st.phase = RemoteConnectionPhase::Error;
                                st.error_code = Some("DEPLOY_FAILED".into());
                                st.message = err_msg;
                            });
                            return;
                        }
                    }
                } else {
                    let msg = format!(
                        "远端主机（{}/{}）尚未安装 zf 且缺少 cargo 工具链（可点击下方「一键安装 Rust 并自动编译」或选择本地二进制上传）。",
                        probe.os, probe.arch
                    );
                    self.push_log(format!("[WARN] {msg}"));
                    self.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Error;
                        st.error_code = Some("SERVER_BINARY_MISSING".into());
                        st.message = msg;
                    });
                    return;
                }
            } else {
                let msg = format!(
                    "远端主机（{}/{}）尚未安装 zf 且缺少 {}（可点击下方一键自动安装 Rust 并编译，或选择本机预编译二进制上传）。",
                    probe.os,
                    probe.arch,
                    if !probe.has_cargo { "cargo" } else { "tar" }
                );
                self.push_log(format!("[WARN] {msg}"));
                self.update_status(|st| {
                    st.phase = RemoteConnectionPhase::Error;
                    st.error_code = Some("SERVER_BINARY_MISSING".into());
                    st.message = msg;
                });
                return;
            }
        } else {
            let msg = format!(
                "远端主机（{}/{}）尚未安装支持 `zf serve` 的 ZeroFlow 服务二进制，且本机缓存目录 `{}` 中无对应平台二进制。",
                probe.os,
                probe.arch,
                expected_cache.display()
            );
            self.push_log(format!("[WARN] {msg}"));
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Error;
                st.error_code = Some("SERVER_BINARY_MISSING".into());
                st.message = msg;
            });
            return;
        };

        if self.connect_epoch.load(Ordering::SeqCst) != epoch {
            return;
        }

        // 3. 拉起远端 `zf serve --stdio` 并建立多路复用通道
        self.update_status(|st| {
            st.phase = RemoteConnectionPhase::Starting;
            st.remote_binary_used = Some(remote_zf_bin.clone());
            st.message = format!("正在远端启动 ZeroFlow 工作台服务 ({remote_zf_bin})...");
        });
        self.push_log(format!("[Start] 启动远端服务: {remote_zf_bin} serve --stdio"));

        let mut child = match spawn_remote_server(&target, &remote_zf_bin) {
            Ok(c) => c,
            Err(e) => {
                let msg = e.to_string();
                self.push_log(format!("[ERROR] {msg}"));
                self.update_status(|st| {
                    st.phase = RemoteConnectionPhase::Error;
                    st.error_code = Some("SPAWN_FAILED".into());
                    st.message = msg;
                });
                return;
            }
        };

        let Some(mut child_stdin) = child.stdin.take() else {
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Error;
                st.error_code = Some("SPAWN_FAILED".into());
                st.message = "无法获取远端进程 stdin".into();
            });
            return;
        };
        let Some(child_stdout) = child.stdout.take() else {
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Error;
                st.error_code = Some("SPAWN_FAILED".into());
                st.message = "无法获取远端进程 stdout".into();
            });
            return;
        };
        let child_stderr = child.stderr.take();

        // 异步收集远端 stderr 日志
        let stderr_session = Arc::clone(&self);
        let stderr_task = tokio::spawn(async move {
            if let Some(stderr) = child_stderr {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let t = line.trim();
                            if !t.is_empty() {
                                stderr_session.push_log(format!("[remote] {t}"));
                            }
                        }
                    }
                }
            }
        });

        // 等待远端发送握手 `WireMessage::Ready`（忽略 shell banner / MOTD 非协议行）
        let mut stdout_reader = BufReader::new(child_stdout);
        let ready_res = tokio::time::timeout(Duration::from_secs(30), async {
            let mut line = String::new();
            loop {
                line.clear();
                let n = stdout_reader.read_line(&mut line).await?;
                if n == 0 {
                    anyhow::bail!("远端 `zf serve` 在完成握手前已退出");
                }
                if let Some(parsed) = decode_wire_frame(&line) {
                    match parsed {
                        Ok(WireMessage::Ready { protocol, host }) => {
                            return Ok((protocol, host));
                        }
                        Ok(other) => {
                            self.push_log(format!("[handshake] 收到非预期帧: {other:?}"));
                        }
                        Err(e) => {
                            self.push_log(format!("[handshake] 协议帧解析失败: {e}"));
                        }
                    }
                } else {
                    let t = line.trim();
                    if !t.is_empty() {
                        self.push_log(format!("[shell] {t}"));
                    }
                }
            }
        })
        .await;

        let (protocol, host_info) = match ready_res {
            Ok(Ok(pair)) => pair,
            Ok(Err(e)) => {
                let _ = child.kill().await;
                stderr_task.abort();
                if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                    return;
                }
                let msg = e.to_string();
                self.push_log(format!("[ERROR] {msg}"));
                self.update_status(|st| {
                    st.phase = RemoteConnectionPhase::Error;
                    st.error_code = Some("HANDSHAKE_FAILED".into());
                    st.message = msg;
                });
                return;
            }
            Err(_) => {
                let _ = child.kill().await;
                stderr_task.abort();
                if self.connect_epoch.load(Ordering::SeqCst) != epoch {
                    return;
                }
                let msg = "等待远端 ZeroFlow 服务就绪握手超时（30s）".to_string();
                self.push_log(format!("[ERROR] {msg}"));
                self.update_status(|st| {
                    st.phase = RemoteConnectionPhase::Error;
                    st.error_code = Some("HANDSHAKE_TIMEOUT".into());
                    st.message = msg;
                });
                return;
            }
        };

        if protocol != PROTOCOL_VERSION {
            let _ = child.kill().await;
            stderr_task.abort();
            let msg = format!(
                "远端协议版本不兼容：远端 v{protocol}，本地期望 v{PROTOCOL_VERSION}"
            );
            self.push_log(format!("[ERROR] {msg}"));
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Error;
                st.error_code = Some("PROTOCOL_MISMATCH".into());
                st.message = msg;
            });
            return;
        }

        if self.connect_epoch.load(Ordering::SeqCst) != epoch {
            let _ = child.kill().await;
            stderr_task.abort();
            return;
        }

        // 4. 启动多路复用读写与心跳协程
        let (out_tx, mut out_rx) = mpsc::channel::<WireMessage>(256);
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let pongs: PongMap = Arc::new(Mutex::new(HashMap::new()));
        let child_arc = Arc::new(Mutex::new(Some(child)));

        let writer_task = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if let Ok(frame) = encode_wire_frame(&msg) {
                    if child_stdin.write_all(&frame).await.is_err() {
                        break;
                    }
                    if child_stdin.flush().await.is_err() {
                        break;
                    }
                }
            }
        });

        let reader_session = Arc::clone(&self);
        let reader_pending = Arc::clone(&pending);
        let reader_pongs = Arc::clone(&pongs);
        let reader_task = tokio::spawn(async move {
            let mut line = String::new();
            loop {
                line.clear();
                match stdout_reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => match decode_wire_frame(&line) {
                        Some(Ok(WireMessage::Response {
                            id,
                            ok,
                            result,
                            error,
                        })) => {
                            if let Some(tx) = reader_pending.lock().await.remove(&id) {
                                let res = if ok {
                                    Ok(result.unwrap_or(serde_json::Value::Null))
                                } else {
                                    Err(error.unwrap_or_else(|| "远端 RPC 执行失败".into()))
                                };
                                let _ = tx.send(res);
                            }
                        }
                        Some(Ok(WireMessage::Event { event, payload })) => {
                            reader_session.emit_to_window(&event, payload);
                        }
                        Some(Ok(WireMessage::Pong { id })) => {
                            if let Some(tx) = reader_pongs.lock().await.remove(&id) {
                                let _ = tx.send(());
                            }
                        }
                        Some(Ok(_)) => {}
                        Some(Err(e)) => {
                            reader_session.push_log(format!("[rpc] 帧解析异常: {e}"));
                        }
                        None => {
                            let t = line.trim();
                            if !t.is_empty() {
                                reader_session.push_log(format!("[remote stdout] {t}"));
                            }
                        }
                    },
                }
            }

            // 远端流已 EOF：唤醒并拒绝全部挂起请求，标记 Disconnected
            let mut map = reader_pending.lock().await;
            for (_, tx) in map.drain() {
                let _ = tx.send(Err("远端连接已断开".into()));
            }
            drop(map);

            if reader_session.connect_epoch.load(Ordering::SeqCst) == epoch {
                let should_mark_disconnected = reader_session.status().phase
                    == RemoteConnectionPhase::Connected;
                if should_mark_disconnected {
                    reader_session.push_log("[ZeroFlow Remote] 远端连接已中断");
                    reader_session.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Disconnected;
                        st.error_code = Some("PROCESS_EXITED".into());
                        st.message = "与远端主机的连接已断开，可点击「重新连接」恢复。".into();
                    });
                }
            }
        });

        // 周期心跳保活
        let hb_session = Arc::clone(&self);
        let hb_tx = out_tx.clone();
        let hb_pongs = Arc::clone(&pongs);
        let heartbeat_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(15));
            interval.tick().await;
            loop {
                interval.tick().await;
                if hb_session.connect_epoch.load(Ordering::SeqCst) != epoch {
                    break;
                }
                let ping_id = hb_session.next_id.fetch_add(1, Ordering::Relaxed);
                let (tx, rx) = oneshot::channel();
                hb_pongs.lock().await.insert(ping_id, tx);
                if hb_tx.send(WireMessage::Ping { id: ping_id }).await.is_err() {
                    hb_pongs.lock().await.remove(&ping_id);
                    break;
                }
                if tokio::time::timeout(Duration::from_secs(10), rx)
                    .await
                    .is_err()
                {
                    hb_pongs.lock().await.remove(&ping_id);
                    hb_session.push_log("[Heartbeat] 远端心跳超时，连接可能已中断");
                    hb_session.update_status(|st| {
                        st.phase = RemoteConnectionPhase::Disconnected;
                        st.error_code = Some("HEARTBEAT_TIMEOUT".into());
                        st.message = "远端心跳超时，请尝试重新连接。".into();
                    });
                    break;
                }
            }
        });

        {
            let mut guard = self.conn.lock().await;
            *guard = Some(ActiveConnection {
                out_tx,
                pending,
                pongs,
                tasks: vec![writer_task, reader_task, stderr_task, heartbeat_task],
                child: child_arc,
            });
        }

        // 若配置了默认远端项目路径，自动确保该远端目录已注册为工作空间
        if let Some(default_ws) = target
            .default_workspace_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let ws_name = default_ws
                .trim_end_matches(['/', '\\'])
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("remote-project");
            let _ = self
                .call(
                    "register_workspace",
                    serde_json::json!({
                        "name": ws_name,
                        "root_path": default_ws,
                    }),
                )
                .await;
        }

        self.push_log(format!(
            "[Connected] 已连接 {}@{} ({}/{}), ZEROFLOW_HOME={}",
            host_info.username,
            host_info.hostname,
            host_info.os,
            host_info.arch,
            host_info.zeroflow_home
        ));
        self.update_status(|st| {
            st.phase = RemoteConnectionPhase::Connected;
            st.error_code = None;
            st.message = format!("已连接 {}", host_info.hostname);
            st.host_info = Some(host_info);
        });

        if let Some(cb) = &self.on_connected {
            cb(&target.id);
        }
    }

    pub async fn call(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let (out_tx, pending) = {
            let guard = self.conn.lock().await;
            match guard.as_ref() {
                Some(active) => (active.out_tx.clone(), Arc::clone(&active.pending)),
                None => {
                    let st = self.status();
                    return Err(match st.phase {
                        RemoteConnectionPhase::Connecting
                        | RemoteConnectionPhase::Probing
                        | RemoteConnectionPhase::Deploying
                        | RemoteConnectionPhase::Starting
                        | RemoteConnectionPhase::Reconnecting => {
                            format!("正在连接远端主机：{}", st.message)
                        }
                        _ => format!("远端主机未连接：{}", st.message),
                    });
                }
            }
        };

        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        pending.lock().await.insert(id, tx);

        if out_tx
            .send(WireMessage::Request {
                id,
                method: method.to_string(),
                params,
            })
            .await
            .is_err()
        {
            pending.lock().await.remove(&id);
            return Err("远端 RPC 发送通道已关闭".into());
        }

        rx.await
            .map_err(|_| "远端连接已断开，请求被取消".to_string())?
    }

    pub async fn call_typed<T: DeserializeOwned>(
        &self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<T, String> {
        let val = self.call(method, params).await?;
        serde_json::from_value(val).map_err(|e| format!("解析远端 `{method}` 响应失败: {e}"))
    }

    pub async fn disconnect(&self) {
        self.disconnect_internal(true).await;
    }

    async fn disconnect_internal(&self, mark_disconnected: bool) {
        // 递增 epoch，使正在运行的旧连接协程在检查时主动中止
        self.connect_epoch.fetch_add(1, Ordering::SeqCst);

        let taken = self.conn.lock().await.take();
        if let Some(active) = taken {
            // 尽力通知远端服务优雅退出（短超时）
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            active.pending.lock().await.insert(id, tx);
            let _ = active
                .out_tx
                .send(WireMessage::Request {
                    id,
                    method: "shutdown".into(),
                    params: serde_json::json!({}),
                })
                .await;
            let _ = tokio::time::timeout(Duration::from_millis(600), rx).await;

            for task in active.tasks {
                task.abort();
            }
            let mut pend = active.pending.lock().await;
            for (_, tx) in pend.drain() {
                let _ = tx.send(Err("远端会话已关闭".into()));
            }
            drop(pend);
            active.pongs.lock().await.clear();

            if let Some(mut child) = active.child.lock().await.take() {
                let _ = child.kill().await;
            }
        }

        if mark_disconnected {
            self.update_status(|st| {
                st.phase = RemoteConnectionPhase::Disconnected;
                st.message = "已断开远端连接".into();
            });
        }
    }
}

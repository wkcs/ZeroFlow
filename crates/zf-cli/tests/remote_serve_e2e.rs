//! 端到端验证 `zf serve --info`、`zf serve --stdio` 与 `zf serve --attach` 真实子进程模式：
//! - 验证独立二进制在独立 `data_dir` 中无源码依赖启动、多路复用 RPC、远端目录浏览与优雅退出；
//! - 验证 `zf serve --attach` 断连被 kill 后常驻 `zf daemon` 持续存活，二次附着无损恢复工作区与 PTY 会话回放；
//! - 验证 `zf serve --info --data-dir <dir>` 准确返回对应目录的 `daemon_running` 与 `daemon_pid`。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use zf_workbench::daemon::{daemon_info_path, daemon_pid_path, is_pid_alive, probe_status};
use zf_workbench::protocol::{decode_wire_frame, encode_wire_frame, WireMessage, PROTOCOL_VERSION};

/// 异常退出兜底清理守卫：确保测试断言失败或 panic 时不残留孤儿 `zf daemon` 进程。
struct DaemonCleanupGuard {
    data_dir: PathBuf,
}

impl Drop for DaemonCleanupGuard {
    fn drop(&mut self) {
        let pid_file = daemon_pid_path(&self.data_dir);
        if let Ok(raw) = std::fs::read_to_string(&pid_file) {
            if let Ok(pid) = raw.trim().parse::<u32>() {
                if is_pid_alive(pid) {
                    #[cfg(unix)]
                    {
                        let _ = zf_vault::proc::hidden_command("kill")
                            .args(["-TERM", &pid.to_string()])
                            .status();
                    }
                    #[cfg(windows)]
                    {
                        let _ = zf_vault::proc::hidden_command("taskkill")
                            .args(["/PID", &pid.to_string(), "/F"])
                            .status();
                    }
                }
            }
        }
    }
}

/// 向已附着子进程发送单条 RPC 请求并等待匹配的响应帧（自动忽略途中穿插的事件与 Pong 帧）。
async fn send_rpc_and_wait<R, W>(
    reader: &mut BufReader<R>,
    writer: &mut W,
    id: u64,
    method: &str,
    params: serde_json::Value,
    timeout: Duration,
) -> (serde_json::Value, String)
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let frame = encode_wire_frame(&WireMessage::Request {
        id,
        method: method.to_string(),
        params,
    })
    .unwrap();
    writer.write_all(&frame).await.unwrap();
    writer.flush().await.unwrap();

    let mut line = String::new();
    let mut captured_pty_text = String::new();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        line.clear();
        let read_res = tokio::time::timeout_at(deadline, reader.read_line(&mut line))
            .await
            .unwrap_or_else(|_| panic!("等待 RPC `{method}` (id={id}) 响应超时"));
        let n = read_res.expect("读取 RPC 输出失败");
        assert!(n > 0, "等待 RPC `{method}` (id={id}) 响应时对端提前 EOF");
        let Some(parsed) = decode_wire_frame(&line) else {
            continue;
        };
        match parsed.expect("解析 RPC 响应帧失败") {
            WireMessage::Response {
                id: resp_id,
                ok,
                result,
                error,
            } if resp_id == id => {
                assert!(
                    ok,
                    "RPC `{method}` 返回失败: {}",
                    error.unwrap_or_else(|| "未知错误".into())
                );
                return (result.unwrap_or(serde_json::Value::Null), captured_pty_text);
            }
            WireMessage::Event { event, payload } if event == "zeroflow://pty-output" => {
                if let Some(b64) = payload["data_b64"].as_str() {
                    if let Ok(bytes) = BASE64_STD.decode(b64) {
                        captured_pty_text.push_str(&String::from_utf8_lossy(&bytes));
                    }
                }
            }
            _ => continue,
        }
    }
}

/// 持续读取 `zeroflow://pty-output` 事件帧直至累计输出包含期望标记字符串或超时。
async fn wait_for_pty_marker<R>(
    reader: &mut BufReader<R>,
    session_id: &str,
    marker: &str,
    initial_text: String,
    timeout: Duration,
) where
    R: tokio::io::AsyncRead + Unpin,
{
    if initial_text.contains(marker) {
        return;
    }
    let mut accumulated = initial_text;
    let mut line = String::new();
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        line.clear();
        let n = tokio::time::timeout_at(deadline, reader.read_line(&mut line))
            .await
            .unwrap_or_else(|_| {
                panic!("等待 PTY `{session_id}` 输出 `{marker}` 超时，当前累计输出：{accumulated:?}")
            })
            .expect("读取 PTY 输出事件失败");
        assert!(n > 0, "等待 PTY `{session_id}` 输出时 EOF");
        let Some(Ok(WireMessage::Event { event, payload })) = decode_wire_frame(&line) else {
            continue;
        };
        if event != "zeroflow://pty-output" || payload["session_id"].as_str() != Some(session_id) {
            continue;
        }
        if let Some(b64) = payload["data_b64"].as_str() {
            if let Ok(bytes) = BASE64_STD.decode(b64) {
                accumulated.push_str(&String::from_utf8_lossy(&bytes));
                if accumulated.contains(marker) {
                    return;
                }
            }
        }
    }
}

/// 启动一次 `zf serve --attach` 子进程并完成 `Ready`（`protocol == 2`）握手。
async fn spawn_attach_and_wait_ready(
    zf_bin: &str,
    data_dir: &Path,
    builtins_root: &Path,
) -> (
    tokio::process::Child,
    tokio::process::ChildStdin,
    BufReader<tokio::process::ChildStdout>,
) {
    let mut child = Command::new(zf_bin)
        .env("ZEROFLOW_HOME", data_dir)
        // 确保后台拉起的常驻 daemon 严格使用本次测试编译的同版 `zf` 二进制
        .env("ZF_BIN", zf_bin)
        .args([
            "serve",
            "--attach",
            "--data-dir",
            &data_dir.display().to_string(),
            "--builtins-root",
            &builtins_root.display().to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zf serve --attach");

    let stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();

    tokio::time::timeout(Duration::from_secs(25), reader.read_line(&mut line))
        .await
        .expect("attach ready timeout")
        .expect("read attach ready");
    let ready = decode_wire_frame(&line)
        .expect("attach ready frame prefix")
        .expect("parse attach ready frame");
    match ready {
        WireMessage::Ready { protocol, host } => {
            assert_eq!(protocol, 2);
            assert_eq!(protocol, PROTOCOL_VERSION);
            assert_eq!(host.zeroflow_home, data_dir.display().to_string());
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    (child, stdin, reader)
}

#[tokio::test]
async fn zf_serve_info_and_stdio_real_process_e2e() {
    let zf_bin = env!("CARGO_BIN_EXE_zf");

    // 1. 验证 `zf serve --info` 探针输出
    let info_out = Command::new(zf_bin)
        .args(["serve", "--info"])
        .output()
        .await
        .expect("run zf serve --info");
    assert!(info_out.status.success());
    let info_json: serde_json::Value =
        serde_json::from_slice(&info_out.stdout).expect("parse serve --info json");
    assert_eq!(info_json["protocol"], serde_json::json!(PROTOCOL_VERSION));
    assert!(info_json["os"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(info_json["arch"].as_str().is_some_and(|s| !s.is_empty()));

    // 2. 启动真实 `zf serve --stdio --data-dir <isolated_temp>` 子进程
    let dir = tempfile::tempdir().unwrap();
    let remote_data = dir.path().join("isolated_remote_zeroflow");
    let remote_project = dir.path().join("my_remote_repo");
    std::fs::create_dir_all(remote_project.join(".git")).unwrap();

    // 使用单独释放的内嵌资产目录，确保完全脱离源码仓库也能自包含启动
    let embedded_assets_dir = dir.path().join("standalone_assets");
    zf_workbench::materialize_embedded_assets(&embedded_assets_dir).unwrap();

    let mut child = Command::new(zf_bin)
        .args([
            "serve",
            "--stdio",
            "--data-dir",
            &remote_data.display().to_string(),
            "--builtins-root",
            &embedded_assets_dir.display().to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn zf serve --stdio");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();

    // 2a. 等待 Ready 握手帧
    tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
        .await
        .expect("ready timeout")
        .expect("read ready");
    let ready = decode_wire_frame(&line)
        .expect("ready frame prefix")
        .expect("parse ready frame");
    match ready {
        WireMessage::Ready { protocol, host } => {
            assert_eq!(protocol, PROTOCOL_VERSION);
            assert_eq!(host.zeroflow_home, remote_data.display().to_string());
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // 2b. 浏览远端目录并识别 .git 项目
    let req1 = encode_wire_frame(&WireMessage::Request {
        id: 10,
        method: "fs_list_dir".into(),
        params: serde_json::json!({
            "path": dir.path().display().to_string(),
            "include_files": false,
            "show_hidden": false,
        }),
    })
    .unwrap();
    stdin.write_all(&req1).await.unwrap();
    stdin.flush().await.unwrap();

    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res1 = decode_wire_frame(&line).unwrap().unwrap();
    match res1 {
        WireMessage::Response {
            id: 10,
            ok: true,
            result: Some(val),
            ..
        } => {
            let entries = val["entries"].as_array().unwrap();
            assert!(entries
                .iter()
                .any(|e| e["name"] == "my_remote_repo" && e["is_git_repo"] == true));
        }
        other => panic!("unexpected fs_list_dir: {other:?}"),
    }

    // 2c. 在隔离的远端库注册工作空间并验证市场与内置 Agent 均从远端加载
    let req2 = encode_wire_frame(&WireMessage::Request {
        id: 11,
        method: "register_workspace".into(),
        params: serde_json::json!({
            "name": "remote-proj",
            "root_path": remote_project.display().to_string(),
        }),
    })
    .unwrap();
    stdin.write_all(&req2).await.unwrap();
    stdin.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res2 = decode_wire_frame(&line).unwrap().unwrap();
    assert!(matches!(
        res2,
        WireMessage::Response {
            id: 11,
            ok: true,
            ..
        }
    ));

    let req3 = encode_wire_frame(&WireMessage::Request {
        id: 12,
        method: "market_search".into(),
        params: serde_json::json!({ "query": "" }),
    })
    .unwrap();
    stdin.write_all(&req3).await.unwrap();
    stdin.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res3 = decode_wire_frame(&line).unwrap().unwrap();
    match res3 {
        WireMessage::Response {
            id: 12,
            ok: true,
            result: Some(val),
            ..
        } => {
            let list = val.as_array().unwrap();
            assert!(list.iter().any(|m| m["id"] == "superpowers"));
            assert!(!list.iter().any(|m| m["id"] == "feature-delivery"));
            assert!(!list.iter().any(|m| m["id"] == "hotfix-triage"));
        }
        other => panic!("unexpected market_search: {other:?}"),
    }

    // 2d. 优雅关闭远端服务
    let req4 = encode_wire_frame(&WireMessage::Request {
        id: 13,
        method: "shutdown".into(),
        params: serde_json::json!({}),
    })
    .unwrap();
    stdin.write_all(&req4).await.unwrap();
    stdin.flush().await.unwrap();
    line.clear();
    reader.read_line(&mut line).await.unwrap();
    let res4 = decode_wire_frame(&line).unwrap().unwrap();
    assert!(matches!(
        res4,
        WireMessage::Response {
            id: 13,
            ok: true,
            ..
        }
    ));

    let status = tokio::time::timeout(Duration::from_secs(10), child.wait())
        .await
        .expect("shutdown wait timeout")
        .expect("child wait");
    assert!(status.success());
}

#[tokio::test]
async fn zf_serve_attach_detach_survival_and_reattach_pty_e2e() {
    let zf_bin = env!("CARGO_BIN_EXE_zf");
    let dir = tempfile::tempdir().unwrap();
    let remote_data = dir.path().join("daemon_data");
    let empty_data = dir.path().join("empty_data");
    let remote_project = dir.path().join("persisted_repo");
    std::fs::create_dir_all(&empty_data).unwrap();
    std::fs::create_dir_all(remote_project.join(".git")).unwrap();

    let embedded_assets_dir = dir.path().join("standalone_assets");
    zf_workbench::materialize_embedded_assets(&embedded_assets_dir).unwrap();

    let _cleanup_guard = DaemonCleanupGuard {
        data_dir: remote_data.clone(),
    };

    // 1. 首次拉起 `zf serve --attach` 并完成 Ready（protocol == 2）握手
    let (mut child1, mut stdin1, mut reader1) =
        spawn_attach_and_wait_ready(zf_bin, &remote_data, &embedded_assets_dir).await;

    // 1b. 顺带验证 `zf serve --info --data-dir <dir>` 准确透传目标目录并返回真实 daemon_running/daemon_pid
    let info_running = Command::new(zf_bin)
        .args([
            "serve",
            "--info",
            "--data-dir",
            &remote_data.display().to_string(),
        ])
        .output()
        .await
        .expect("run zf serve --info --data-dir");
    assert!(info_running.status.success());
    let running_json: serde_json::Value = serde_json::from_slice(&info_running.stdout).unwrap();
    assert_eq!(running_json["daemon_running"], serde_json::json!(true));
    assert!(running_json["daemon_pid"]
        .as_u64()
        .is_some_and(|pid| pid > 0));

    let info_empty = Command::new(zf_bin)
        .args([
            "serve",
            "--info",
            "--data-dir",
            &empty_data.display().to_string(),
        ])
        .output()
        .await
        .expect("run zf serve --info --data-dir empty");
    assert!(info_empty.status.success());
    let empty_json: serde_json::Value = serde_json::from_slice(&info_empty.stdout).unwrap();
    assert_eq!(empty_json["daemon_running"], serde_json::json!(false));
    assert!(empty_json["daemon_pid"].is_null());

    // 2. 注册工作区并打开 PTY 会话，写入 `echo PERSIST_OK\n`
    let (ws_val, _) = send_rpc_and_wait(
        &mut reader1,
        &mut stdin1,
        101,
        "register_workspace",
        serde_json::json!({
            "name": "persisted-proj",
            "root_path": remote_project.display().to_string(),
        }),
        Duration::from_secs(10),
    )
    .await;
    let ws_id = ws_val["id"].as_str().expect("workspace id").to_string();

    let session_id = "e2e-persist-pty";
    let (pty_first, _) = send_rpc_and_wait(
        &mut reader1,
        &mut stdin1,
        102,
        "pty_open",
        serde_json::json!({
            "session_id": session_id,
            "cwd": remote_project.display().to_string(),
            "cols": 80,
            "rows": 24,
        }),
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(pty_first["already_existed"], serde_json::json!(false));

    let (_, seen_before) = send_rpc_and_wait(
        &mut reader1,
        &mut stdin1,
        103,
        "pty_write",
        serde_json::json!({
            "session_id": session_id,
            "data": "echo PERSIST_OK\n",
        }),
        Duration::from_secs(10),
    )
    .await;
    // 确保 PTY shell 已实际回显 PERSIST_OK 并进入 backlog 缓冲，避免启动竞态导致用例偶发失败
    wait_for_pty_marker(
        &mut reader1,
        session_id,
        "PERSIST_OK",
        seen_before,
        Duration::from_secs(15),
    )
    .await;

    // 3. 直接关闭 stdin/stdout 管道并强制终止第一次 `--attach` 进程（模拟 SSH 突然断网）
    drop(stdin1);
    drop(reader1);
    let _ = child1.kill().await;
    let _ = tokio::time::timeout(Duration::from_secs(5), child1.wait()).await;

    // 4. 断言脱离会话组的常驻 `zf daemon` 仍然存活
    let status_after_detach = probe_status(&remote_data).await;
    assert!(
        status_after_detach.is_some(),
        "断开并 kill --attach 后常驻 zf daemon 应继续存活"
    );

    // 5. 拉起第二次 `zf serve --attach`，断言工作区保留且同一 PTY 会话无损回放
    let (mut child2, mut stdin2, mut reader2) =
        spawn_attach_and_wait_ready(zf_bin, &remote_data, &embedded_assets_dir).await;

    let (ws_list, _) = send_rpc_and_wait(
        &mut reader2,
        &mut stdin2,
        201,
        "list_workspaces",
        serde_json::json!({}),
        Duration::from_secs(10),
    )
    .await;
    let arr = ws_list.as_array().expect("workspaces array");
    assert!(
        arr.iter().any(|w| w["id"] == ws_id),
        "二次附着后应保留之前注册的工作区 `{ws_id}`，实际：{arr:?}"
    );

    let (pty_reattached, _) = send_rpc_and_wait(
        &mut reader2,
        &mut stdin2,
        202,
        "pty_open",
        serde_json::json!({
            "session_id": session_id,
            "cwd": remote_project.display().to_string(),
            "cols": 80,
            "rows": 24,
        }),
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(pty_reattached["already_existed"], serde_json::json!(true));
    let backlog_b64 = pty_reattached["backlog_b64"]
        .as_str()
        .expect("backlog_b64 string");
    let backlog_bytes = BASE64_STD
        .decode(backlog_b64)
        .expect("decode backlog_b64");
    let backlog_text = String::from_utf8_lossy(&backlog_bytes);
    assert!(
        backlog_text.contains("PERSIST_OK"),
        "PTY 回放缓冲中应包含 `PERSIST_OK`，实际：{backlog_text:?}"
    );

    // 6. 调用 `daemon_stop` 优雅停机并断言进程退出、PID/元数据文件清理干净
    let (stop_val, _) = send_rpc_and_wait(
        &mut reader2,
        &mut stdin2,
        203,
        "daemon_stop",
        serde_json::json!({}),
        Duration::from_secs(10),
    )
    .await;
    assert_eq!(stop_val["stopping"], serde_json::json!(true));

    drop(stdin2);
    drop(reader2);
    let _ = tokio::time::timeout(Duration::from_secs(10), child2.wait()).await;

    let stop_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if probe_status(&remote_data).await.is_none()
            && !daemon_pid_path(&remote_data).exists()
            && !daemon_info_path(&remote_data).exists()
        {
            break;
        }
        if tokio::time::Instant::now() >= stop_deadline {
            panic!("daemon_stop 后 10s 内守护进程或元数据文件未清理干净");
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

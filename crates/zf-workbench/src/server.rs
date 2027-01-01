//! ZeroFlow 远端无头工作台 stdio RPC 服务端（供 `zf serve --stdio` 启动）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::Result;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use crate::assets::{resolve_or_materialize_builtins_root, resolve_zeroflow_home_dir};
use crate::protocol::{
    decode_wire_frame, dispatch_rpc, encode_wire_frame, WireMessage, PROTOCOL_VERSION,
};
use crate::state::WorkbenchBackend;

/// 输出轻量服务探针 JSON（兼容无参调用，默认探测当前用户的 ZeroFlow 数据目录）。
pub fn server_info_json() -> serde_json::Value {
    server_info_json_for(None)
}

/// 面向指定 `data_dir` 输出轻量服务探针 JSON（供 `zf serve --info` 与单元测试复用）。
pub fn server_info_json_for(data_dir: Option<&Path>) -> serde_json::Value {
    let resolved_dir = data_dir
        .map(PathBuf::from)
        .unwrap_or_else(|| resolve_zeroflow_home_dir(None));
    let (binary_path, has_prev_backup) = crate::daemon::current_binary_backup_info();
    let (daemon_running, daemon_pid) = probe_daemon_running_fast(&resolved_dir);

    serde_json::json!({
        "protocol": PROTOCOL_VERSION,
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "target": zf_host::host_target_triple(),
        "supports_attach": true,
        "binary_path": binary_path,
        "has_prev_backup": has_prev_backup,
        "daemon_running": daemon_running,
        "daemon_pid": daemon_pid,
    })
}

/// 基于 `daemon.pid` 与本地 IPC 端点存在态（Unix 与 Windows 均校验 PID 存活）进行无阻塞快速探活。
fn probe_daemon_running_fast(data_dir: &Path) -> (bool, Option<u32>) {
    let pid_path = crate::daemon::daemon_pid_path(data_dir);
    let Some(pid) = std::fs::read_to_string(&pid_path)
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
    else {
        return (false, None);
    };
    let endpoint = zf_host::daemon_socket_endpoint(data_dir);
    let endpoint_ready = crate::daemon::is_ipc_endpoint_present(&endpoint);
    let running = endpoint_ready && crate::daemon::is_pid_alive(pid);
    (running, if running { Some(pid) } else { None })
}

/// 以标准输入输出承载多路复用 JSON-RPC 与实时事件流（零开放端口）。
pub async fn run_stdio_server(
    data_dir: Option<PathBuf>,
    builtins_root: Option<PathBuf>,
) -> Result<()> {
    // 若当前由远端独立二进制启动且未显式指定 ZF_BIN，则指向自身，确保 execenv MCP/Hook 始终命中同版 `zf`
    if std::env::var_os("ZF_BIN").is_none() {
        if let Ok(exe) = std::env::current_exe() {
            std::env::set_var("ZF_BIN", exe);
        }
    }

    let resolved_data_dir = data_dir.unwrap_or_else(|| resolve_zeroflow_home_dir(None));
    let resolved_builtins = match builtins_root {
        Some(p) => p,
        None => resolve_or_materialize_builtins_root(&resolved_data_dir)?,
    };

    let backend = Arc::new(WorkbenchBackend::boot(resolved_data_dir, resolved_builtins).await?);
    let stdin = tokio::io::stdin();
    let stdout = tokio::io::stdout();
    let res = serve_io(Arc::clone(&backend), stdin, stdout).await;
    backend.shutdown_shared().await;
    res
}

/// 可复用核心服务循环：支持真实 stdio 与内存 duplex 端到端测试。
pub async fn serve_io<R, W>(
    backend: Arc<WorkbenchBackend>,
    reader: R,
    mut writer: W,
) -> Result<()>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let (out_tx, mut out_rx) = mpsc::channel::<WireMessage>(512);

    // 独立异步写协程：保证所有响应与事件帧原子顺序写出、绝不交错撕裂
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if let Ok(frame) = encode_wire_frame(&msg) {
                if writer.write_all(&frame).await.is_err() {
                    break;
                }
                if writer.flush().await.is_err() {
                    break;
                }
            }
        }
    });

    // 1. 发送握手 Ready 帧，携带远端主机信息
    let _ = out_tx
        .send(WireMessage::Ready {
            protocol: PROTOCOL_VERSION,
            host: backend.svc_host_info(),
        })
        .await;

    // 2. 转发工作台广播事件（flow-updated / approval-updated / agent-delta / notification）
    let mut ev_rx = backend.subscribe_events();
    let ev_tx = out_tx.clone();
    let event_task = tokio::spawn(async move {
        loop {
            match ev_rx.recv().await {
                Ok(ev) => {
                    if ev_tx
                        .send(WireMessage::Event {
                            event: ev.event,
                            payload: ev.payload,
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    if ev_tx
                        .send(WireMessage::Event {
                            event: "zeroflow://flow-updated".into(),
                            payload: serde_json::Value::String("*".into()),
                        })
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });

    // 3. 读取客户端请求帧并并发派发
    let mut buf_reader = BufReader::new(reader);
    let mut line = String::new();
    loop {
        line.clear();
        let n = match buf_reader.read_line(&mut line).await {
            Ok(n) => n,
            Err(_) => break,
        };
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // 同时兼容带前缀帧与纯 JSON 行（方便直接命令行/测试调试）
        let parsed = match decode_wire_frame(trimmed) {
            Some(r) => r,
            None => serde_json::from_str::<WireMessage>(trimmed),
        };

        let msg = match parsed {
            Ok(m) => m,
            Err(e) => {
                eprintln!("[zf-serve] 忽略非法请求帧: {e}");
                continue;
            }
        };

        match msg {
            WireMessage::Ping { id } => {
                let _ = out_tx.send(WireMessage::Pong { id }).await;
            }
            WireMessage::Request { id, method, params } => {
                if method == "shutdown" {
                    let _ = out_tx
                        .send(WireMessage::Response {
                            id,
                            ok: true,
                            result: Some(serde_json::Value::Null),
                            error: None,
                        })
                        .await;
                    break;
                }
                let backend_c = Arc::clone(&backend);
                let tx_c = out_tx.clone();
                tokio::spawn(async move {
                    let resp = match dispatch_rpc(&backend_c, &method, params).await {
                        Ok(result) => WireMessage::Response {
                            id,
                            ok: true,
                            result: Some(result),
                            error: None,
                        },
                        Err(error) => WireMessage::Response {
                            id,
                            ok: false,
                            result: None,
                            error: Some(error),
                        },
                    };
                    let _ = tx_c.send(resp).await;
                });
            }
            _ => {}
        }
    }

    event_task.abort();
    drop(out_tx);
    let _ = writer_task.await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn stdio_rpc_server_roundtrip_and_event_streaming() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("remote_home");
        let ws_dir = dir.path().join("remote_repo");
        std::fs::create_dir_all(ws_dir.join(".git")).unwrap();
        std::fs::create_dir_all(ws_dir.join("sub_skill")).unwrap();
        std::fs::write(ws_dir.join("sub_skill/SKILL.md"), "# Test Skill\n").unwrap();

        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = Arc::new(WorkbenchBackend::boot(data_dir, builtins).await.unwrap());

        let (client_io, server_io) = tokio::io::duplex(256 * 1024);
        let (server_read, server_write) = tokio::io::split(server_io);
        let (client_read, mut client_write) = tokio::io::split(client_io);

        let srv_backend = Arc::clone(&backend);
        let srv_task = tokio::spawn(async move {
            serve_io(srv_backend, server_read, server_write)
                .await
                .unwrap();
        });

        let mut reader = BufReader::new(client_read);
        let mut line = String::new();

        // 1. 收到 Ready 握手帧
        reader.read_line(&mut line).await.unwrap();
        let ready = decode_wire_frame(&line).unwrap().unwrap();
        match ready {
            WireMessage::Ready { protocol, host } => {
                assert_eq!(protocol, PROTOCOL_VERSION);
                assert!(!host.os.is_empty());
                assert!(!host.arch.is_empty());
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // 2. Ping / Pong 心跳
        let ping_frame = encode_wire_frame(&WireMessage::Ping { id: 99 }).unwrap();
        client_write.write_all(&ping_frame).await.unwrap();
        client_write.flush().await.unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        let pong = decode_wire_frame(&line).unwrap().unwrap();
        assert!(matches!(pong, WireMessage::Pong { id: 99 }));

        // 3. 远端目录浏览（识别 .git 与 SKILL.md）
        let fs_req = encode_wire_frame(&WireMessage::Request {
            id: 1,
            method: "fs_list_dir".into(),
            params: serde_json::json!({
                "path": dir.path().display().to_string(),
                "include_files": false,
                "show_hidden": false,
            }),
        })
        .unwrap();
        client_write.write_all(&fs_req).await.unwrap();
        client_write.flush().await.unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        let fs_res = decode_wire_frame(&line).unwrap().unwrap();
        match fs_res {
            WireMessage::Response {
                id: 1,
                ok: true,
                result: Some(val),
                ..
            } => {
                let entries = val["entries"].as_array().unwrap();
                let repo = entries
                    .iter()
                    .find(|e| e["name"] == "remote_repo")
                    .expect("remote_repo entry");
                assert_eq!(repo["is_git_repo"], serde_json::json!(true));
            }
            other => panic!("unexpected fs_list_dir response: {other:?}"),
        }

        // 4. 注册远端项目并读取工作空间列表
        let reg_req = encode_wire_frame(&WireMessage::Request {
            id: 2,
            method: "register_workspace".into(),
            params: serde_json::json!({
                "name": "remote-demo",
                "root_path": ws_dir.display().to_string(),
            }),
        })
        .unwrap();
        client_write.write_all(&reg_req).await.unwrap();
        client_write.flush().await.unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        let reg_res = decode_wire_frame(&line).unwrap().unwrap();
        let ws_id = match reg_res {
            WireMessage::Response {
                id: 2,
                ok: true,
                result: Some(val),
                ..
            } => val["id"].as_str().expect("workspace id").to_string(),
            other => panic!("unexpected register_workspace response: {other:?}"),
        };

        // 5. 事件流推送验证
        backend.emit_event("zeroflow://flow-updated", "remote-flow-1");
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        let ev = decode_wire_frame(&line).unwrap().unwrap();
        match ev {
            WireMessage::Event { event, payload } => {
                assert_eq!(event, "zeroflow://flow-updated");
                assert_eq!(payload, serde_json::json!("remote-flow-1"));
            }
            other => panic!("expected Event, got {other:?}"),
        }

        // 6. 删除远端项目并确认事件与响应正常
        let del_req = encode_wire_frame(&WireMessage::Request {
            id: 4,
            method: "delete_workspace".into(),
            params: serde_json::json!({ "workspace_id": ws_id }),
        })
        .unwrap();
        client_write.write_all(&del_req).await.unwrap();
        client_write.flush().await.unwrap();
        // 响应与 workspace-updated 事件由不同异步任务写回，顺序不固定，两类帧均需收到
        let mut got_resp = false;
        let mut got_event = false;
        for _ in 0..2 {
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            match decode_wire_frame(&line).unwrap().unwrap() {
                WireMessage::Response {
                    id: 4,
                    ok: true,
                    ..
                } => got_resp = true,
                WireMessage::Event { event, payload }
                    if event == "zeroflow://workspace-updated" =>
                {
                    assert_eq!(payload, serde_json::json!(ws_id));
                    got_event = true;
                }
                other => panic!("unexpected delete_workspace frame: {other:?}"),
            }
        }
        assert!(got_resp && got_event);

        // 7. 优雅关闭
        let shutdown_req = encode_wire_frame(&WireMessage::Request {
            id: 5,
            method: "shutdown".into(),
            params: serde_json::json!({}),
        })
        .unwrap();
        client_write.write_all(&shutdown_req).await.unwrap();
        client_write.flush().await.unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        let sd_res = decode_wire_frame(&line).unwrap().unwrap();
        assert!(matches!(
            sd_res,
            WireMessage::Response {
                id: 5,
                ok: true,
                ..
            }
        ));

        srv_task.await.unwrap();
        backend.shutdown_shared().await;
    }
}

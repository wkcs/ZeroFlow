//! 真实 TLS 1.3 WSS 配对、多机 RPC/事件路由、二进制端口转发隧道与设备吊销全链路 E2E 测试。
//!
//! 端到端覆盖全部 6 个真实闭环场景（零 mock，全部基于真实 `WorkbenchBackend` + `RemoteListenerController`）：
//! 1. 启动真实被控端 `WorkbenchBackend` + `RemoteListenerController`（`127.0.0.1:0`，真实自签 ECDSA P-256 证书与 SPKI 指纹）；
//! 2. 创建一次性配对码并通过 `HostManager::add_paired_host` 完成 SPKI 校验与配对，校验 `device_token` 仅加密入 `SecretVault`、`hosts.json` 零明文；
//! 3. 错误 SPKI 指纹在配对阶段与常规建连阶段均被 `SPKI_MISMATCH` 立即阻断且不循环重连；
//! 4. `HostManager::connect` 建立真实 `/zf/v1/ws`，完成 `register_workspace` / `list_workspaces` / `delete_workspace` 往返，
//!    并校验收到带准确 `host_id` 的 `zeroflow://host-status` 与 `zeroflow://workspace-updated` 事件；
//! 5. 启动本地 TCP Echo 服务器，通过 `HostManager::start_port_forward` 走 WSS 二进制帧隧道收发多块与 >64KiB 跨片数据逐字节一致，
//!    校验 `disconnect()` 不杀远端且重连后自动恢复 `auto_restore` 转发，同时校验客户端与服务端双层拒绝非回环目标；
//! 6. 被控端调用 `remote_access_revoke_device` 吊销设备，校验活跃连接立刻踢线、隧道清空、转入 `TOKEN_REVOKED` 终态且不再自动重连。

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::broadcast;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::Request;
use tokio_tungstenite::tungstenite::Message;
use zf_remote::manager::{
    HostEventEnvelope, HostManager, HostStatusEvent, ERR_HOST_OFFLINE, EVENT_HOST_STATUS,
};
use zf_remote::wss_client::{
    build_spki_tls_connector, ERR_PORT_FORWARD_DENIED, ERR_SPKI_MISMATCH, ERR_TOKEN_REVOKED,
};
use zf_remote::{
    HostConnectionPhase, HostKind, HostStatusSnapshot, PairingUri, PortForwardStatus, TunnelVia,
};
use zf_workbench::remote_listener::{
    AccessScope, RemoteAccessConfigureInput, RemoteAccessStatusDto, TunnelFrame,
};
use zf_workbench::{dispatch_rpc, WireMessage, WorkbenchBackend};

/// 启动绑定在 `127.0.0.1:0` 的真实被控端 `WorkbenchBackend` 与 TLS 1.3 `RemoteListenerController`。
async fn boot_real_controlled_host(
    host_name: &str,
) -> (tempfile::TempDir, Arc<WorkbenchBackend>, RemoteAccessStatusDto) {
    let dir = tempfile::tempdir().expect("创建被控端临时目录失败");
    let data_dir = dir.path().join("remote_zf_home");
    let builtins_dir = dir.path().join("builtins");
    fs::create_dir_all(&builtins_dir).unwrap();

    let backend = Arc::new(
        WorkbenchBackend::boot(data_dir, builtins_dir)
            .await
            .expect("启动真实 WorkbenchBackend 失败"),
    );
    backend.bind_remote_listener_backend();

    let status = backend
        .remote_listener
        .configure(RemoteAccessConfigureInput {
            enabled: Some(true),
            bind_addr: Some("127.0.0.1".to_string()),
            port: Some(0),
            access_scope: Some(AccessScope::LoopbackOnly),
            host_name: Some(host_name.to_string()),
            ..Default::default()
        })
        .await
        .expect("启用真实 RemoteListenerController 失败");

    assert!(status.enabled);
    assert!(status.listening);
    assert!(status.active_port.unwrap_or(0) > 0);
    assert_eq!(status.spki_sha256.as_deref().map(str::len), Some(64));

    (dir, backend, status)
}

/// 启动绑定在 `127.0.0.1:0` 的异步 TCP Echo 服务器（支持半关闭后写尽再退出）。
async fn spawn_tcp_echo_server() -> (u16, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("绑定本地 TCP Echo 监听器失败");
    let port = listener.local_addr().unwrap().port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    match stream.read(&mut buf).await {
                        Ok(0) => {
                            let _ = stream.shutdown().await;
                            break;
                        }
                        Ok(n) => {
                            if stream.write_all(&buf[..n]).await.is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
            });
        }
    });
    (port, task)
}

/// 在给定超时内等待符合条件的 `HostEventEnvelope`。
async fn wait_for_event<F>(
    rx: &mut broadcast::Receiver<HostEventEnvelope>,
    timeout: Duration,
    mut predicate: F,
) -> HostEventEnvelope
where
    F: FnMut(&HostEventEnvelope) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(!remain.is_zero(), "在 {timeout:?} 内未收到预期 HostEventEnvelope");
        match tokio::time::timeout(remain, rx.recv()).await {
            Ok(Ok(ev)) => {
                if predicate(&ev) {
                    return ev;
                }
            }
            Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(broadcast::error::RecvError::Closed)) => {
                panic!("HostManager 事件总线意外关闭");
            }
            Err(_) => panic!("等待预期 HostEventEnvelope 超时（{timeout:?}）"),
        }
    }
}

/// 直接以合法已配对凭据发起原始 TLS 1.3 `/zf/v1/ws` 连接并发送非回环 `TunnelFrame::Open`，
/// 验证被控端服务端独立拦截非回环目标并返回 `TunnelFrame::OpenErr`。
async fn assert_server_rejects_raw_non_loopback_tunnel(
    listen_port: u16,
    spki_sha256: &str,
    device_id: &str,
    device_token: &str,
    forbidden_host: &str,
    forbidden_port: u16,
) {
    let tcp = TcpStream::connect(("127.0.0.1", listen_port))
        .await
        .expect("直连被控端 TCP 失败");
    let connector = build_spki_tls_connector(spki_sha256).expect("构造 SPKI 连接器失败");
    let server_name = rustls_pki_types::ServerName::IpAddress(
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST).into(),
    );
    let tls = connector
        .connect(server_name, tcp)
        .await
        .expect("TLS 1.3 握手失败");

    let req = Request::builder()
        .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
        .header("Host", format!("127.0.0.1:{listen_port}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", generate_key())
        .header("Authorization", format!("Bearer {device_token}"))
        .header("X-ZF-Device-Id", device_id)
        .body(())
        .unwrap();

    let (mut ws, _) = tokio_tungstenite::client_async(req, tls)
        .await
        .expect("原始 WSS 升级失败");

    // 消费首帧 WireMessage::Ready
    let first = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("等待 Ready 超时")
        .expect("连接意外结束")
        .expect("读取 Ready 帧失败");
    match first {
        Message::Text(txt) => {
            let wire: WireMessage = serde_json::from_str(txt.as_str()).unwrap();
            assert!(matches!(wire, WireMessage::Ready { .. }));
        }
        other => panic!("期望首帧为 Ready 文本帧，实际：{other:?}"),
    }

    // 绕过客户端校验，直接发送指向内网非回环地址的二进制 TunnelFrame::Open
    let forbidden_stream_id = 777u32;
    let raw_open = TunnelFrame::Open {
        stream_id: forbidden_stream_id,
        host: forbidden_host.to_string(),
        port: forbidden_port,
    }
    .encode();
    ws.send(Message::Binary(raw_open.into()))
        .await
        .expect("发送原始非回环 TunnelFrame::Open 失败");

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let remain = deadline.saturating_duration_since(tokio::time::Instant::now());
        let frame = tokio::time::timeout(remain, ws.next())
            .await
            .expect("等待服务端 OpenErr 超时")
            .expect("服务端提前关闭连接")
            .expect("读取响应帧失败");
        if let Message::Binary(bytes) = frame {
            let decoded = TunnelFrame::decode(bytes.as_ref()).expect("解码服务端隧道帧失败");
            match decoded {
                TunnelFrame::OpenErr { stream_id, message } => {
                    assert_eq!(stream_id, forbidden_stream_id);
                    assert!(
                        message.contains("拒绝") || message.contains("回环") || message.contains("PORT_FORWARD_DENIED"),
                        "服务端 OpenErr 应包含拒绝转发说明，实际：{message}"
                    );
                    break;
                }
                other => panic!("服务端绝不能放行非回环目标，实际收到：{other:?}"),
            }
        }
    }

    let _ = ws.close(None).await;
}

#[tokio::test]
async fn wss_pairing_host_manager_full_e2e_closed_loop() {
    // =========================================================================
    // 场景 1：启动真实 WorkbenchBackend + RemoteListenerController（127.0.0.1:0）
    // =========================================================================
    let (server_tmp, server_backend, server_status) =
        boot_real_controlled_host("E2E-Controlled-Node").await;
    let listen_port = server_status.active_port.expect("应已分配监听端口");
    let real_spki = server_status
        .spki_sha256
        .clone()
        .expect("应已生成自签证书 SPKI 指纹");

    // 准备主控端独立数据目录与 HostManager
    let client_tmp = tempfile::tempdir().expect("创建主控端临时目录失败");
    let client_data_dir = client_tmp.path().join("client_zf_home");
    let manager = HostManager::new(client_data_dir.clone());
    let mut events_rx = manager.subscribe_events();

    // =========================================================================
    // 场景 3（前半）：配对阶段篡改 SPKI 指纹必须被 SPKI_MISMATCH 立即阻断
    // =========================================================================
    let initial_pairing = server_backend
        .remote_listener
        .create_pairing(Some(300))
        .await
        .expect("生成配对会话失败");
    let mut tampered_uri = PairingUri::parse(&initial_pairing.uri).expect("解析合法配对链接失败");
    tampered_uri.spki_sha256 = "0".repeat(64);
    let spki_pair_err = manager
        .add_paired_host(&tampered_uri.to_uri(), Some("恶意中间人主机"))
        .await
        .expect_err("篡改 SPKI 指纹的配对请求必须被立即阻断");
    assert!(
        spki_pair_err.to_string().contains(ERR_SPKI_MISMATCH),
        "配对阶段 SPKI 错配必须返回 SPKI_MISMATCH，实际：{spki_pair_err}"
    );
    assert!(
        manager.store().list().is_empty(),
        "SPKI 错配失败后不得写入任何主机记录"
    );

    // =========================================================================
    // 场景 2：使用合法配对链接完成 SPKI 校验 + 配对，校验 SecretVault 加密与 hosts.json 零明文
    // =========================================================================
    let saved_host = manager
        .add_paired_host(&initial_pairing.uri, Some("实验室 Mac mini"))
        .await
        .expect("合法配对链接应配对成功");
    let host_id = saved_host.id.clone();
    assert_eq!(host_id, format!("pair:{}", server_status.instance_id));
    assert_eq!(saved_host.kind, HostKind::Paired);
    assert_eq!(saved_host.name, "实验室 Mac mini");
    assert_eq!(
        saved_host.pair_spki_sha256.as_deref(),
        Some(real_spki.as_str())
    );
    assert_eq!(
        saved_host.last_reachable_addr.as_deref(),
        Some(format!("127.0.0.1:{listen_port}").as_str())
    );
    let device_id = saved_host
        .pair_device_id
        .clone()
        .expect("配对记录应包含 device_id");
    let cred_ref = saved_host
        .credential_ref
        .as_deref()
        .expect("配对记录应包含 SecretVault 引用");
    assert!(
        cred_ref.starts_with("vault:remote:pair:"),
        "凭据引用必须位于受限命名空间，实际：{cred_ref}"
    );

    // 验证 SecretVault 可正确解密出设备令牌，且 hosts.json 文件中绝无明文令牌或配对码
    let decrypted_token = manager
        .store()
        .get_paired_token(&host_id)
        .expect("从 SecretVault 读取设备令牌失败")
        .expect("SecretVault 中应存有设备令牌");
    assert!(!decrypted_token.trim().is_empty());

    let parsed_orig_uri = PairingUri::parse(&initial_pairing.uri).unwrap();
    let hosts_json_raw =
        fs::read_to_string(manager.store().hosts_path()).expect("读取 hosts.json 失败");
    assert!(
        !hosts_json_raw.contains(&decrypted_token),
        "hosts.json 严禁出现明文 device_token"
    );
    assert!(
        !hosts_json_raw.contains(&parsed_orig_uri.code),
        "hosts.json 严禁残留一次性配对码"
    );

    // =========================================================================
    // 场景 3（后半）：已保存主机的 SPKI 被篡改时，HostManager::connect_and_wait 必须立即以 SPKI_MISMATCH 停在 Error 且不重连
    // =========================================================================
    {
        let bad_client_dir = client_tmp.path().join("bad_spki_home");
        let bad_mgr = HostManager::new(bad_client_dir);
        let mut bad_host = saved_host.clone();
        bad_host.pair_spki_sha256 = Some("f".repeat(64));
        bad_mgr
            .store()
            .save_paired(bad_host, &decrypted_token)
            .unwrap();

        let err = bad_mgr
            .connect_and_wait(&host_id, Duration::from_secs(5))
            .await
            .expect_err("SPKI 错配连接必须被立即阻断");
        assert!(
            err.contains(ERR_SPKI_MISMATCH),
            "连接期 SPKI 错配必须返回 SPKI_MISMATCH，实际：{err}"
        );

        let snap = bad_mgr.get_status(&host_id);
        assert_eq!(snap.phase, HostConnectionPhase::Error);
        assert_eq!(snap.error_code.as_deref(), Some(ERR_SPKI_MISMATCH));
        assert!(!snap.recoverable);
        assert_eq!(snap.attempt, 0);

        tokio::time::sleep(Duration::from_millis(1200)).await;
        let snap_after = bad_mgr.get_status(&host_id);
        assert_eq!(snap_after.phase, HostConnectionPhase::Error);
        assert_eq!(snap_after.attempt, 0, "SPKI_MISMATCH 绝不能触发自动重连");
        bad_mgr.shutdown_all().await;
    }

    // =========================================================================
    // 场景 4：HostManager::connect 建立 /zf/v1/ws，完成 register_workspace / list_workspaces 往返与事件路由
    // =========================================================================
    let connected_snap = manager
        .connect_and_wait(&host_id, Duration::from_secs(8))
        .await
        .expect("合法配对主机应通过 /zf/v1/ws 握手就绪");
    assert_eq!(connected_snap.phase, HostConnectionPhase::Connected);
    assert_eq!(
        connected_snap.remote_protocol,
        Some(zf_workbench::PROTOCOL_VERSION)
    );
    assert!(connected_snap.host_info.is_some());
    assert!(!connected_snap.upgrade_available);
    assert_eq!(manager.connected_host_ids(), vec![host_id.clone()]);

    // 验证事件流收到了对应 host_id 的 zeroflow://host-status Connected 事件
    let status_ev = wait_for_event(&mut events_rx, Duration::from_secs(3), |ev| {
        ev.host_id == host_id
            && ev.event == EVENT_HOST_STATUS
            && serde_json::from_value::<HostStatusSnapshot>(ev.payload.clone())
                .map(|s| s.phase == HostConnectionPhase::Connected)
                .unwrap_or(false)
    })
    .await;
    let parsed_status_ev: HostStatusEvent =
        serde_json::from_value(status_ev.payload).expect("应能反序列化为 HostStatusEvent");
    assert_eq!(parsed_status_ev.host_id(), host_id);

    // 调用 register_workspace 与 list_workspaces 往返验证
    let ws1_dir = server_tmp.path().join("project_alpha");
    let ws2_dir = server_tmp.path().join("project_beta");
    fs::create_dir_all(&ws1_dir).unwrap();
    fs::create_dir_all(&ws2_dir).unwrap();

    let ws1 = manager
        .call(
            &host_id,
            "register_workspace",
            serde_json::json!({
                "name": "Alpha",
                "root_path": ws1_dir.display().to_string(),
            }),
        )
        .await
        .expect("register_workspace RPC 失败");
    let ws1_id = ws1["id"].as_str().expect("返回工作空间应包含 id").to_string();

    let ws2 = manager
        .call(
            &host_id,
            "register_workspace",
            serde_json::json!({
                "name": "Beta",
                "root_path": ws2_dir.display().to_string(),
            }),
        )
        .await
        .expect("注册第二个工作空间失败");
    let ws2_id = ws2["id"].as_str().unwrap().to_string();

    let ws_list = manager
        .call(&host_id, "list_workspaces", serde_json::json!({}))
        .await
        .expect("list_workspaces RPC 失败");
    let ws_arr = ws_list.as_array().expect("list_workspaces 应返回数组");
    assert!(
        ws_arr.iter().any(|w| w["id"] == ws1_id && w["name"] == "Alpha"),
        "list_workspaces 应包含刚注册的工作空间 Alpha"
    );
    assert!(
        ws_arr.iter().any(|w| w["id"] == ws2_id && w["name"] == "Beta"),
        "list_workspaces 应包含刚注册的工作空间 Beta"
    );

    // 删除次级工作空间，验证被控端真实广播的 zeroflow://workspace-updated 事件携带正确 host_id 经 WSS 送达
    let _ = manager
        .call(
            &host_id,
            "delete_workspace",
            serde_json::json!({ "workspace_id": ws2_id }),
        )
        .await
        .expect("delete_workspace RPC 失败");

    let ws_ev = wait_for_event(&mut events_rx, Duration::from_secs(5), |ev| {
        ev.event == "zeroflow://workspace-updated"
    })
    .await;
    assert_eq!(ws_ev.host_id, host_id, "事件信封 host_id 必须精准指向该远程主机");
    assert_eq!(ws_ev.payload, serde_json::json!(ws2_id));

    // 顺带验证 daemon_action(status) 与 list_ports 经 WSS 往返正常
    let daemon_st = manager
        .daemon_action(&host_id, "status", None, false)
        .await
        .expect("daemon_action(status) 失败");
    assert_eq!(
        daemon_st["protocol"],
        serde_json::json!(zf_workbench::PROTOCOL_VERSION)
    );
    let _ports = manager
        .list_ports(&host_id)
        .await
        .expect("list_ports RPC 应成功返回");

    // =========================================================================
    // 场景 5：TCP Echo 走 WSS 二进制帧隧道收发逐字节一致 + 断连不杀远端与重连自动恢复 + 双层拦截非回环目标
    // =========================================================================
    let (echo_port, echo_task) = spawn_tcp_echo_server().await;

    let fwd = manager
        .start_port_forward(&host_id, echo_port, None, true)
        .await
        .expect("经由 HostManager 启动 WSS 端口转发失败");
    assert_eq!(fwd.via, TunnelVia::Wss);
    assert_eq!(fwd.status, PortForwardStatus::Active);
    assert_eq!(fwd.remote_port, echo_port);
    assert!(fwd.local_port > 0);
    assert!(fwd.auto_restore);

    let active_list = manager.list_port_forwards(Some(&host_id)).await;
    assert_eq!(active_list.len(), 1);
    assert_eq!(active_list[0].rule_id, fwd.rule_id);

    // 5a. 通过本地转发端口经 WSS 二进制隧道收发（含 UTF-8 小包与 96 KiB 跨多帧大包）
    {
        let mut client = TcpStream::connect(("127.0.0.1", fwd.local_port))
            .await
            .expect("连接本地 WSS 转发端口失败");
        let small = "ZeroFlow WSS 二进制隧道测试 0123456789\n".as_bytes();
        client.write_all(small).await.unwrap();
        let mut small_echo = vec![0u8; small.len()];
        client.read_exact(&mut small_echo).await.unwrap();
        assert_eq!(small_echo, small, "小包往返字节必须完全一致");

        // 96 KiB 跨多个 32 KiB 隧道数据帧 + 写半关闭后完整读回
        let large: Vec<u8> = (0..(96 * 1024)).map(|i| ((i * 31 + 17) % 251) as u8).collect();
        client.write_all(&large).await.unwrap();
        client.shutdown().await.unwrap();

        let mut large_echo = Vec::with_capacity(large.len());
        client.read_to_end(&mut large_echo).await.unwrap();
        assert_eq!(
            large_echo, large,
            "96 KiB 跨分片数据经 WSS 二进制隧道收发必须逐字节完全一致"
        );
    }

    // 5b. 验证客户端与服务端双层拒绝非回环目标
    let client_denied = manager
        .start_port_forward_to(&host_id, Some("192.168.1.99"), 8080, None, false)
        .await
        .expect_err("客户端必须拒绝转发非回环目标");
    assert!(
        client_denied.contains(ERR_PORT_FORWARD_DENIED),
        "非回环拒绝必须含 PORT_FORWARD_DENIED，实际：{client_denied}"
    );

    assert_server_rejects_raw_non_loopback_tunnel(
        listen_port,
        &real_spki,
        &device_id,
        &decrypted_token,
        "192.168.1.99",
        8080,
    )
    .await;

    // 5c. 验证 disconnect() 绝不杀远端服务，且重新连接后自动恢复 auto_restore 端口转发
    let disc_snap = manager.disconnect(&host_id).await.expect("断开本地连接失败");
    assert_eq!(disc_snap.phase, HostConnectionPhase::Disconnected);
    assert!(manager.list_port_forwards(Some(&host_id)).await.is_empty());
    assert!(
        server_backend.remote_listener.status().await.listening,
        "主控端 disconnect() 绝不能停止或关闭远端被控服务"
    );

    let offline_err = manager
        .call(&host_id, "host_info", serde_json::json!({}))
        .await
        .expect_err("断开后调用 RPC 必须返回离线错误");
    assert!(
        offline_err.contains(ERR_HOST_OFFLINE),
        "断开后调用必须含 HOST_OFFLINE，实际：{offline_err}"
    );

    // 重新连接，验证 auto_restore 规则已自动重建并恢复 TCP Echo
    let reconn_snap = manager
        .connect_and_wait(&host_id, Duration::from_secs(8))
        .await
        .expect("断开后应可平滑重连");
    assert_eq!(reconn_snap.phase, HostConnectionPhase::Connected);

    let restored_forwards = manager.list_port_forwards(Some(&host_id)).await;
    assert_eq!(
        restored_forwards.len(),
        1,
        "重连 Ready 后应自动恢复 auto_restore 端口转发规则"
    );
    assert_eq!(restored_forwards[0].status, PortForwardStatus::Active);
    {
        let mut client = TcpStream::connect(("127.0.0.1", restored_forwards[0].local_port))
            .await
            .expect("连接自动恢复后的转发端口失败");
        let payload = b"auto-restore-verified";
        client.write_all(payload).await.unwrap();
        let mut echo = vec![0u8; payload.len()];
        client.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, payload);
    }

    // =========================================================================
    // 场景 6：被控端调用 remote_access_revoke_device 吊销设备，
    //        验证活跃连接立刻断开、状态转入 TOKEN_REVOKED 且绝不再自动重连
    // =========================================================================
    let _revoke_res = dispatch_rpc(
        &server_backend,
        "remote_access_revoke_device",
        serde_json::json!({ "device_id": device_id }),
    )
    .await
    .expect("被控端执行 remote_access_revoke_device 失败");

    // 活跃连接应立刻收到 WS 4401 TOKEN_REVOKED 并广播 Error(TOKEN_REVOKED) 状态事件
    let revoked_ev = wait_for_event(&mut events_rx, Duration::from_secs(5), |ev| {
        ev.host_id == host_id
            && ev.event == EVENT_HOST_STATUS
            && serde_json::from_value::<HostStatusSnapshot>(ev.payload.clone())
                .map(|s| {
                    s.phase == HostConnectionPhase::Error
                        && s.error_code.as_deref() == Some(ERR_TOKEN_REVOKED)
                })
                .unwrap_or(false)
    })
    .await;
    let revoked_snap: HostStatusSnapshot =
        serde_json::from_value(revoked_ev.payload).expect("解析吊销状态快照失败");
    assert_eq!(revoked_snap.phase, HostConnectionPhase::Error);
    assert_eq!(revoked_snap.error_code.as_deref(), Some(ERR_TOKEN_REVOKED));
    assert!(!revoked_snap.recoverable);
    assert_eq!(revoked_snap.attempt, 0);
    assert_eq!(revoked_snap.next_retry_ms, None);

    // 吊销后所有端口转发应已停止，且 RPC 立刻报错 HOST_OFFLINE
    assert!(manager.list_port_forwards(Some(&host_id)).await.is_empty());
    let after_revoke_err = manager
        .call(&host_id, "list_workspaces", serde_json::json!({}))
        .await
        .expect_err("设备被吊销后 RPC 必须立即失败");
    assert!(after_revoke_err.contains(ERR_HOST_OFFLINE));

    // 等待 1.5s（超过首档 1s±20% 退避窗口），确认绝不进入 Reconnecting / Connecting
    let observe_deadline = tokio::time::Instant::now() + Duration::from_millis(1500);
    loop {
        let remain = observe_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remain.is_zero() {
            break;
        }
        if let Ok(Ok(ev)) = tokio::time::timeout(remain, events_rx.recv()).await {
            if ev.host_id == host_id && ev.event == EVENT_HOST_STATUS {
                if let Ok(s) = serde_json::from_value::<HostStatusSnapshot>(ev.payload) {
                    assert!(
                        !matches!(
                            s.phase,
                            HostConnectionPhase::Reconnecting
                                | HostConnectionPhase::Connecting
                                | HostConnectionPhase::Attaching
                                | HostConnectionPhase::Connected
                        ),
                        "TOKEN_REVOKED 后绝不允许自动重连，却观察到状态：{:?}",
                        s.phase
                    );
                }
            }
        }
    }

    let final_snap = manager.get_status(&host_id);
    assert_eq!(final_snap.phase, HostConnectionPhase::Error);
    assert_eq!(final_snap.error_code.as_deref(), Some(ERR_TOKEN_REVOKED));
    assert_eq!(final_snap.attempt, 0);
    assert_eq!(final_snap.next_retry_ms, None);

    // 收尾：删除主机验证 hosts.json 与 SecretVault 均清理干净，并优雅关停
    manager.delete_host(&host_id).await.expect("删除主机失败");
    assert!(manager.store().list().is_empty());
    assert_eq!(
        manager.store().get_paired_token(&host_id).unwrap(),
        None,
        "删除主机后保险箱令牌应同步清除"
    );

    echo_task.abort();
    manager.shutdown_all().await;
    server_backend.shutdown_shared().await;
}

/// 验证真实 WSS 连接因服务端重启意外中断时，`HostManager` 自动进入 `Reconnecting` 指数退避，
/// 并在服务端重新监听后自动恢复连接与 `auto_restore` 端口转发（无需人工干预）。
#[tokio::test]
async fn wss_unexpected_drop_auto_reconnects_with_backoff_and_restores_forwards() {
    let (_server_tmp, server_backend, server_status) =
        boot_real_controlled_host("E2E-Reconnect-Node").await;
    let listen_port = server_status.active_port.expect("应已分配固定监听端口");

    let client_tmp = tempfile::tempdir().unwrap();
    let manager = HostManager::new(client_tmp.path().join("client_home"));
    let mut events_rx = manager.subscribe_events();

    let pairing = server_backend
        .remote_listener
        .create_pairing(Some(300))
        .await
        .unwrap();
    let saved = manager
        .add_paired_host(&pairing.uri, Some("重连测试机"))
        .await
        .unwrap();
    let host_id = saved.id.clone();

    let snap = manager
        .connect_and_wait(&host_id, Duration::from_secs(8))
        .await
        .unwrap();
    assert_eq!(snap.phase, HostConnectionPhase::Connected);

    // 建立一条 auto_restore = true 的 WSS 端口转发指向本地 TCP Echo 服务
    let (echo_port, echo_task) = spawn_tcp_echo_server().await;
    let fwd = manager
        .start_port_forward(&host_id, echo_port, None, true)
        .await
        .unwrap();
    assert_eq!(fwd.via, TunnelVia::Wss);

    // 模拟远端网络/监听短暂中断：关闭远程监听器
    server_backend
        .remote_listener
        .configure(RemoteAccessConfigureInput {
            enabled: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();

    // 断言 HostManager 自动转入 Reconnecting，且首档退避落在 1s ± 20%（800..=1200ms）
    let reconn_ev = wait_for_event(&mut events_rx, Duration::from_secs(5), |ev| {
        ev.host_id == host_id
            && ev.event == EVENT_HOST_STATUS
            && serde_json::from_value::<HostStatusSnapshot>(ev.payload.clone())
                .map(|s| s.phase == HostConnectionPhase::Reconnecting)
                .unwrap_or(false)
    })
    .await;
    let reconn_snap: HostStatusSnapshot = serde_json::from_value(reconn_ev.payload).unwrap();
    assert_eq!(reconn_snap.phase, HostConnectionPhase::Reconnecting);
    assert_eq!(reconn_snap.attempt, 1);
    assert!(reconn_snap.recoverable);
    let delay = reconn_snap.next_retry_ms.expect("应设置首档退避时长");
    assert!(
        (800..=1200).contains(&delay),
        "首档退避时长应落在 1s±20%（800..=1200ms），实际：{delay}ms"
    );

    // 立刻在同一端口恢复远程监听器，验证 HostManager 自动退避重连回 Connected 并自动恢复端口转发
    server_backend
        .remote_listener
        .configure(RemoteAccessConfigureInput {
            enabled: Some(true),
            bind_addr: Some("127.0.0.1".to_string()),
            port: Some(listen_port),
            access_scope: Some(AccessScope::LoopbackOnly),
            ..Default::default()
        })
        .await
        .unwrap();

    let recovered_ev = wait_for_event(&mut events_rx, Duration::from_secs(8), |ev| {
        ev.host_id == host_id
            && ev.event == EVENT_HOST_STATUS
            && serde_json::from_value::<HostStatusSnapshot>(ev.payload.clone())
                .map(|s| s.phase == HostConnectionPhase::Connected)
                .unwrap_or(false)
    })
    .await;
    let recovered_snap: HostStatusSnapshot = serde_json::from_value(recovered_ev.payload).unwrap();
    assert_eq!(recovered_snap.phase, HostConnectionPhase::Connected);
    assert_eq!(recovered_snap.attempt, 0);
    assert_eq!(recovered_snap.next_retry_ms, None);

    // 验证 RPC 与自动恢复后的 TCP Echo 隧道均恢复畅通
    let info = manager
        .call(&host_id, "host_info", serde_json::json!({}))
        .await
        .expect("自动重连后 RPC 应立即可用");
    assert!(info.get("hostname").is_some());

    let restored = manager.list_port_forwards(Some(&host_id)).await;
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].status, PortForwardStatus::Active);
    {
        let mut client = TcpStream::connect(("127.0.0.1", restored[0].local_port))
            .await
            .expect("自动重连后应可直连恢复的本地转发端口");
        let msg = b"backoff-reconnect-ok";
        client.write_all(msg).await.unwrap();
        let mut echoed = vec![0u8; msg.len()];
        client.read_exact(&mut echoed).await.unwrap();
        assert_eq!(&echoed, msg);
    }

    echo_task.abort();
    manager.shutdown_all().await;
    server_backend.shutdown_shared().await;
}

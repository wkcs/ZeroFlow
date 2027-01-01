use super::*;
use std::fs;
use rustls_pki_types::pem::PemObject;
use zf_workbench::remote_listener::{
    AccessScope, RemoteAccessConfigureInput, RemoteAccessStatusDto,
};
use zf_workbench::WorkbenchBackend;

const SAMPLE_FP: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn sample_paired_host(
    instance_id: &str,
    spki: &str,
    device_id: &str,
    addrs: Vec<String>,
    url: Option<String>,
    last_reachable: Option<String>,
) -> HostRecord {
    let now = chrono::Utc::now().to_rfc3339();
    HostRecord {
        id: format!("pair:{instance_id}"),
        kind: HostKind::Paired,
        name: "测试被控主机".to_string(),
        ssh_host: None,
        ssh_user: None,
        ssh_port: None,
        ssh_identity_file: None,
        ssh_proxy_jump: None,
        ssh_extra_args: Vec::new(),
        wsl_distro: None,
        wsl_user: None,
        pair_instance_id: Some(instance_id.to_string()),
        pair_spki_sha256: Some(spki.to_string()),
        pair_device_id: Some(device_id.to_string()),
        pair_addrs: addrs,
        pair_url: url,
        last_reachable_addr: last_reachable,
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
    }
}

#[test]
fn candidate_ordering_prioritizes_last_reachable_then_url_then_addrs_deduped() {
    let host = sample_paired_host(
        "inst-1",
        SAMPLE_FP,
        "dev-1",
        vec![
            "100.64.0.10:17860".into(),
            "192.168.1.20:17860".into(),
            "100.64.0.10:17860".into(),
            " [fd7a:115c:a1e0::1]:17860 ".into(),
        ],
        Some("wss://dev.example.com".into()),
        Some("192.168.1.20:17860".into()),
    );

    let ordered = build_session_candidates(&host);
    assert_eq!(
        ordered,
        vec![
            "192.168.1.20:17860",
            "wss://dev.example.com",
            "100.64.0.10:17860",
            "[fd7a:115c:a1e0::1]:17860",
        ]
    );

    // 配对 URI 候选排序：url 优先于 addrs 且去重
    let uri = PairingUri {
        version: 1,
        instance_id: "inst-1".into(),
        name: "Box".into(),
        spki_sha256: SAMPLE_FP.into(),
        code: "secret-code".into(),
        addrs: vec![
            "100.64.0.10:17860".into(),
            "192.168.1.20:17860".into(),
            "100.64.0.10:17860".into(),
        ],
        url: Some("wss://dev.example.com".into()),
    };
    assert_eq!(
        build_pair_candidates(&uri),
        vec![
            "wss://dev.example.com",
            "100.64.0.10:17860",
            "192.168.1.20:17860",
        ]
    );
}

#[test]
fn endpoint_parser_distinguishes_webpki_url_vs_spki_direct_addrs() {
    let direct_v4 = parse_candidate_endpoint("127.0.0.1:17860", "/zf/v1/ws").unwrap();
    assert_eq!(direct_v4.mode, TlsVerifyMode::SpkiPinned);
    assert_eq!(direct_v4.tcp_host, "127.0.0.1");
    assert_eq!(direct_v4.tcp_port, 17860);
    assert_eq!(direct_v4.ws_uri, "wss://127.0.0.1:17860/zf/v1/ws");

    let direct_v6 = parse_candidate_endpoint("[::1]:17860", "/zf/v1/pair").unwrap();
    assert_eq!(direct_v6.mode, TlsVerifyMode::SpkiPinned);
    assert_eq!(direct_v6.tcp_host, "::1");
    assert_eq!(direct_v6.tcp_port, 17860);
    assert_eq!(direct_v6.ws_uri, "wss://[::1]:17860/zf/v1/pair");

    let proxy = parse_candidate_endpoint("wss://dev.example.com", "/zf/v1/ws").unwrap();
    assert_eq!(proxy.mode, TlsVerifyMode::WebPki);
    assert_eq!(proxy.tcp_host, "dev.example.com");
    assert_eq!(proxy.tcp_port, 443);
    assert_eq!(proxy.ws_uri, "wss://dev.example.com/zf/v1/ws");

    let proxy_sub =
        parse_candidate_endpoint("wss://dev.example.com:8443/proxy/", "/zf/v1/pair").unwrap();
    assert_eq!(proxy_sub.mode, TlsVerifyMode::WebPki);
    assert_eq!(proxy_sub.tcp_port, 8443);
    assert_eq!(proxy_sub.host_header, "dev.example.com:8443");
    assert_eq!(
        proxy_sub.ws_uri,
        "wss://dev.example.com:8443/proxy/zf/v1/pair"
    );

    // 拒绝明文 ws://、空 host 以及直连/反代中的非法 `@` 用户信息
    assert!(parse_candidate_endpoint("ws://127.0.0.1:17860", "/zf/v1/ws").is_err());
    assert!(parse_candidate_endpoint("wss://:8443", "/zf/v1/ws").is_err());
    assert!(parse_candidate_endpoint("user@127.0.0.1:17860", "/zf/v1/ws").is_err());
    assert!(parse_candidate_endpoint("wss://user@dev.example.com", "/zf/v1/ws").is_err());
}

#[test]
fn spki_pinned_verifier_accepts_matching_cert_and_rejects_mismatch() {
    let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    let cert = params.self_signed(&key_pair).unwrap();
    let cert_der = CertificateDer::from(cert.der().as_ref().to_vec());
    let fp = extract_spki_sha256_from_cert_der(cert_der.as_ref()).unwrap();

    let verifier = SpkiPinnedVerifier::new(&fp).unwrap();
    let server_name = ServerName::try_from("localhost").unwrap();
    let now = UnixTime::now();
    assert!(verifier
        .verify_server_cert(&cert_der, &[], &server_name, &[], now)
        .is_ok());

    let wrong_fp = "f".repeat(64);
    let bad_verifier = SpkiPinnedVerifier::new(&wrong_fp).unwrap();
    let err = bad_verifier
        .verify_server_cert(&cert_der, &[], &server_name, &[], now)
        .unwrap_err();
    assert!(
        err.to_string().contains(ERR_SPKI_MISMATCH),
        "SPKI 错配必须返回 SPKI_MISMATCH: {err}"
    );

    // 校验器必须暴露真实的 ring 签名验证方案（含 ECDSA P-256）而非空集合
    let schemes = verifier.supported_verify_schemes();
    assert!(
        schemes.contains(&rustls::SignatureScheme::ECDSA_NISTP256_SHA256),
        "SpkiPinnedVerifier 必须支持 ECDSA_NISTP256_SHA256 握手签名验证"
    );
}

async fn boot_loopback_listener() -> (tempfile::TempDir, Arc<WorkbenchBackend>, RemoteAccessStatusDto)
{
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("zf_home");
    let empty_builtins = dir.path().join("builtins");
    fs::create_dir_all(&empty_builtins).unwrap();

    let backend = Arc::new(
        WorkbenchBackend::boot(data_dir, empty_builtins)
            .await
            .unwrap(),
    );
    backend.bind_remote_listener_backend();

    let status = backend
        .remote_listener
        .configure(RemoteAccessConfigureInput {
            enabled: Some(true),
            bind_addr: Some("127.0.0.1".into()),
            port: Some(0),
            access_scope: Some(AccessScope::LoopbackOnly),
            host_name: Some("Task6-Test-Host".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(status.listening);
    (dir, backend, status)
}

#[tokio::test]
async fn live_loopback_spki_mismatch_pair_rpc_and_token_revoked_4401() {
    let (_dir, backend, status) = boot_loopback_listener().await;
    let listen_port = status.active_port.unwrap();
    let spki = status.spki_sha256.clone().unwrap();

    let pairing_dto = backend
        .remote_listener
        .create_pairing(Some(300))
        .await
        .unwrap();
    let mut uri = PairingUri::parse(&pairing_dto.uri).unwrap();

    // 1. SPKI 错配必须立即被 SpkiPinnedVerifier 拦截，返回 SPKI_MISMATCH
    let mut bad_uri = uri.clone();
    bad_uri.spki_sha256 = "0".repeat(64);
    let spki_err = pair_with_remote(&bad_uri, "UnitTest-Client")
        .await
        .unwrap_err();
    assert!(
        spki_err.to_string().contains(ERR_SPKI_MISMATCH),
        "SPKI 错配必须返回 SPKI_MISMATCH，实际: {spki_err}"
    );

    // 2. 候选回退：前置一个不可达端口，真实地址排第二，验证按序回退成功配对
    uri.addrs
        .insert(0, "127.0.0.1:1".to_string());
    let (paired, connected_addr) = pair_with_remote(&uri, "UnitTest-Client").await.unwrap();
    assert_eq!(connected_addr, format!("127.0.0.1:{listen_port}"));
    assert_eq!(paired.instance_id, status.instance_id);
    assert!(!paired.device_id.is_empty());
    assert!(!paired.device_token.is_empty());
    // Debug 输出不得泄露明文 device_token
    assert!(!format!("{paired:?}").contains(&paired.device_token));

    // 3. 建立常规 /zf/v1/ws 会话并执行 RPC 往返
    let host = sample_paired_host(
        &status.instance_id,
        &spki,
        &paired.device_id,
        vec![format!("127.0.0.1:{listen_port}")],
        None,
        Some(connected_addr.clone()),
    );
    let mut session = connect_wss_session(&host, &paired.device_token)
        .await
        .unwrap();
    assert_eq!(session.connected_addr, connected_addr);
    assert_eq!(session.protocol, zf_workbench::PROTOCOL_VERSION);

    session
        .send_wire(WireMessage::Request {
            id: 77,
            method: "host_info".into(),
            params: serde_json::json!({}),
        })
        .await
        .unwrap();
    let mut got_resp = false;
    for _ in 0..8 {
        let msg = tokio::time::timeout(Duration::from_secs(5), session.recv_wire())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let WireMessage::Response {
            id: 77,
            ok: true,
            result: Some(val),
            ..
        } = msg
        {
            assert!(!val["os"].as_str().unwrap().is_empty());
            got_resp = true;
            break;
        }
    }
    assert!(got_resp, "WSS 会话应完成 host_info RPC 往返");

    // 4. 在线吊销设备：活跃会话立刻收到 4401 TOKEN_REVOKED 断开
    let mut disc_watch = session.disconnect_watch();
    let _ = backend
        .remote_listener
        .revoke_device(&paired.device_id)
        .await
        .unwrap();

    let revoked_err = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match session.recv_wire().await {
                Ok(Some(_)) => continue,
                Ok(None) => panic!("被吊销会话不应静默返回 Ok(None)"),
                Err(e) => return e,
            }
        }
    })
    .await
    .expect("活跃会话应在 5 秒内感知 4401 踢线");
    assert!(
        revoked_err.to_string().contains(ERR_TOKEN_REVOKED),
        "在线吊销必须透出 TOKEN_REVOKED，实际: {revoked_err}"
    );
    let watched = disc_watch.borrow_and_update().clone();
    assert!(
        watched.as_ref().is_some_and(WssDisconnectReason::is_token_revoked),
        "disconnect_watch 必须记录 TokenRevoked，实际: {watched:?}"
    );

    // 5. 离线后再用已吊销令牌重连 /zf/v1/ws，握手阶段立刻返回 TOKEN_REVOKED
    let reconnect_err = connect_wss_session(&host, &paired.device_token)
        .await
        .unwrap_err();
    assert!(
        reconnect_err.to_string().contains(ERR_TOKEN_REVOKED),
        "已吊销设备重连必须立即返回 TOKEN_REVOKED，实际: {reconnect_err}"
    );

    // 6. 错令牌返回 AUTH_FAILED
    let auth_err = connect_wss_session(&host, "invalid-token-xyz")
        .await
        .unwrap_err();
    assert!(
        auth_err.to_string().contains(ERR_AUTH_FAILED),
        "错误设备令牌必须返回 AUTH_FAILED，实际: {auth_err}"
    );

    backend.shutdown_shared().await;
}

#[tokio::test]
async fn webpki_url_mode_enforces_instance_id_verification() {
    let (dir, backend, status) = boot_loopback_listener().await;
    let listen_port = status.active_port.unwrap();
    let spki = status.spki_sha256.clone().unwrap();

    // 从服务端落盘的自签证书构造仅用于测试的信任根，模拟受信任 CA 签发的反代 wss:// 域名证书
    let cert_pem = fs::read_to_string(dir.path().join("zf_home/tls/server.crt")).unwrap();
    let cert_der = CertificateDer::from_pem_slice(cert_pem.as_bytes()).unwrap();
    let mut custom_roots = rustls::RootCertStore::empty();
    custom_roots.add(cert_der).unwrap();
    let test_webpki_connector = build_root_store_tls_connector(Arc::new(custom_roots)).unwrap();

    let pairing_dto = backend
        .remote_listener
        .create_pairing(Some(300))
        .await
        .unwrap();
    let mut uri = PairingUri::parse(&pairing_dto.uri).unwrap();
    uri.url = Some(format!("wss://localhost:{listen_port}"));
    uri.addrs.clear();

    // 配对阶段若 instance_id 错配必须被 INSTANCE_MISMATCH 阻断
    let mut wrong_pair_uri = uri.clone();
    wrong_pair_uri.instance_id = "00000000-0000-0000-0000-000000000000".into();
    let pair_mismatch_err = pair_with_remote_with_webpki_connector(
        &wrong_pair_uri,
        "Proxy-Client",
        test_webpki_connector.clone(),
    )
    .await
    .unwrap_err();
    assert!(
        pair_mismatch_err.to_string().contains(ERR_INSTANCE_MISMATCH),
        "配对阶段 instance_id 错配必须返回 INSTANCE_MISMATCH: {pair_mismatch_err}"
    );

    // 重新签发有效配对码后通过反代 url 成功配对
    let pairing_dto2 = backend
        .remote_listener
        .create_pairing(Some(300))
        .await
        .unwrap();
    let mut uri2 = PairingUri::parse(&pairing_dto2.uri).unwrap();
    uri2.url = Some(format!("wss://localhost:{listen_port}"));
    uri2.addrs.clear();
    let (paired, connected_url) = pair_with_remote_with_webpki_connector(
        &uri2,
        "Proxy-Client",
        test_webpki_connector.clone(),
    )
    .await
    .unwrap();
    assert_eq!(connected_url, format!("wss://localhost:{listen_port}"));

    // 常规会话走反代 url：预期 instance_id 一致时连接成功
    let ok_host = sample_paired_host(
        &status.instance_id,
        &spki,
        &paired.device_id,
        Vec::new(),
        Some(format!("wss://localhost:{listen_port}")),
        None,
    );
    let session = connect_wss_session_with_webpki_connector(
        &ok_host,
        &paired.device_token,
        test_webpki_connector.clone(),
    )
    .await
    .unwrap();
    assert_eq!(session.connected_addr, format!("wss://localhost:{listen_port}"));
    session.close();

    // 常规会话走反代 url：预期 instance_id 不匹配时必须立即报 INSTANCE_MISMATCH
    let bad_host = sample_paired_host(
        "wrong-instance-id",
        &spki,
        &paired.device_id,
        Vec::new(),
        Some(format!("wss://localhost:{listen_port}")),
        None,
    );
    let sess_mismatch_err = connect_wss_session_with_webpki_connector(
        &bad_host,
        &paired.device_token,
        test_webpki_connector,
    )
    .await
    .unwrap_err();
    assert!(
        sess_mismatch_err.to_string().contains(ERR_INSTANCE_MISMATCH),
        "反代会话 instance_id 错配必须返回 INSTANCE_MISMATCH: {sess_mismatch_err}"
    );

    backend.shutdown_shared().await;
}

#[tokio::test]
async fn webpki_missing_instance_id_fails_closed_for_pair_and_session() {
    // 1. pair_with_remote 在 instance_id 为空或纯空白时立即 fail-closed 返回 INSTANCE_MISMATCH
    let empty_id_uri = PairingUri {
        version: 1,
        instance_id: "   ".into(),
        name: "NoId".into(),
        spki_sha256: SAMPLE_FP.into(),
        code: "pair-secret".into(),
        addrs: vec!["127.0.0.1:17860".into()],
        url: Some("wss://dev.example.com".into()),
    };
    let pair_err = pair_with_remote(&empty_id_uri, "Client").await.unwrap_err();
    assert!(
        pair_err.to_string().contains(ERR_INSTANCE_MISMATCH),
        "配对链接缺少 instance_id 必须 fail-closed 返回 INSTANCE_MISMATCH: {pair_err}"
    );

    // 2. connect_wss_session 在 WebPKI 模式下缺少 pair_instance_id（None 或空白）必须立即 fail-closed 拒绝连接
    let mut missing_id_host = sample_paired_host(
        "placeholder",
        SAMPLE_FP,
        "dev-1",
        Vec::new(),
        Some("wss://localhost:17860".into()),
        None,
    );
    missing_id_host.pair_instance_id = None;
    let none_err = connect_wss_session(&missing_id_host, "tok-123")
        .await
        .unwrap_err();
    assert!(
        none_err.to_string().contains(ERR_INSTANCE_MISMATCH),
        "WebPKI 模式缺失 pair_instance_id(None) 必须 fail-closed: {none_err}"
    );

    missing_id_host.pair_instance_id = Some("   ".into());
    let blank_err = connect_wss_session(&missing_id_host, "tok-123")
        .await
        .unwrap_err();
    assert!(
        blank_err.to_string().contains(ERR_INSTANCE_MISMATCH),
        "WebPKI 模式空白 pair_instance_id 必须 fail-closed: {blank_err}"
    );
}

#[tokio::test]
async fn slow_tunnel_stream_evicted_nonblocking_and_full_rpc_queue_fails_cleanly() {
    // 1. 验证单条慢隧道流队列满载（16 帧 = 512 KiB）后，第 17 帧立即无阻塞驱逐并发 Close
    let streams: Arc<AsyncMutex<HashMap<u32, ClientTunnelStreamSlot>>> =
        Arc::new(AsyncMutex::new(HashMap::new()));
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Vec<u8>>(8);
    let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);

    let (ready_tx, ready_rx) = oneshot::channel();
    streams
        .lock()
        .await
        .insert(42, ClientTunnelStreamSlot::Opening { ready_tx });

    handle_inbound_tunnel_frame(
        TunnelFrame::OpenOk { stream_id: 42 },
        &streams,
        &ctrl_tx,
        &conn_cancel_tx,
    )
    .await;
    let _slow_rx = ready_rx.await.unwrap().unwrap();

    // 连续灌入 16 帧填满该慢流缓冲队列（不消费 _slow_rx）
    for _ in 0..CLIENT_TUNNEL_INBOUND_QUEUE_FRAMES {
        handle_inbound_tunnel_frame(
            TunnelFrame::Data {
                stream_id: 42,
                payload: vec![7u8; 64],
            },
            &streams,
            &ctrl_tx,
            &conn_cancel_tx,
        )
        .await;
    }
    assert!(streams.lock().await.contains_key(&42));

    // 第 17 帧必须零等待立即驱逐慢流并发出 Close（耗时远小于 50ms，绝无 200ms 阻塞）
    let started = std::time::Instant::now();
    handle_inbound_tunnel_frame(
        TunnelFrame::Data {
            stream_id: 42,
            payload: vec![9u8; 64],
        },
        &streams,
        &ctrl_tx,
        &conn_cancel_tx,
    )
    .await;
    assert!(
        started.elapsed() < Duration::from_millis(50),
        "慢流满载驱逐必须非阻塞完成，实际耗时 {:?}",
        started.elapsed()
    );
    assert!(!streams.lock().await.contains_key(&42));
    let ctrl_frame = TunnelFrame::decode(&ctrl_rx.try_recv().unwrap()).unwrap();
    assert_eq!(ctrl_frame, TunnelFrame::Close { stream_id: 42 });
    assert!(!*conn_cancel_rx.borrow());

    // 2. 验证入站非 Event 关键文本帧队列满载时不会静默丢帧，而是明确返回 QueueCongested 触发会话断开
    let (inbound_tx, _inbound_rx) = mpsc::channel::<WireMessage>(1);
    inbound_tx
        .try_send(WireMessage::Pong { id: 1 })
        .unwrap();
    let (_close_tx, mut close_rx) = watch::channel(false);
    let (_cancel_tx, mut cancel_rx) = watch::channel(false);

    let outcome = deliver_inbound_non_event_wire(
        WireMessage::Response {
            id: 99,
            ok: true,
            result: Some(serde_json::json!({})),
            error: None,
        },
        &inbound_tx,
        &mut close_rx,
        &mut cancel_rx,
        Duration::from_millis(30),
    )
    .await;
    assert_eq!(
        outcome,
        InboundDeliveryOutcome::QueueCongested,
        "RPC Response 队列持续满载时必须返回 QueueCongested 断开会话，绝不可静默丢弃"
    );
}

use super::*;
use std::net::IpAddr;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[test]
fn access_scope_filters_ips_strictly() {
    let lo: IpAddr = "127.0.0.1".parse().unwrap();
    let lo6: IpAddr = "::1".parse().unwrap();
    let lan: IpAddr = "192.168.1.25".parse().unwrap();
    let lan_mapped: IpAddr = "::ffff:192.168.1.25".parse().unwrap();
    let ts: IpAddr = "100.88.12.5".parse().unwrap();
    let ts6: IpAddr = "fd7a:115c:a1e0::1".parse().unwrap();
    let pub_ip: IpAddr = "8.8.8.8".parse().unwrap();
    let pub_mapped: IpAddr = "::ffff:8.8.8.8".parse().unwrap();

    assert!(is_ip_allowed(lo, AccessScope::LoopbackOnly));
    assert!(is_ip_allowed(lo6, AccessScope::LoopbackOnly));
    assert!(!is_ip_allowed(lan, AccessScope::LoopbackOnly));

    assert!(is_ip_allowed(lo, AccessScope::PrivateAndTailscale));
    assert!(is_ip_allowed(lan, AccessScope::PrivateAndTailscale));
    assert!(is_ip_allowed(lan_mapped, AccessScope::PrivateAndTailscale));
    assert!(is_ip_allowed(ts, AccessScope::PrivateAndTailscale));
    assert!(is_ip_allowed(ts6, AccessScope::PrivateAndTailscale));
    assert!(!is_ip_allowed(pub_ip, AccessScope::PrivateAndTailscale));
    assert!(!is_ip_allowed(pub_mapped, AccessScope::PrivateAndTailscale));

    assert!(is_ip_allowed(pub_ip, AccessScope::AllowPublic));
}

#[test]
fn pairing_code_single_use_and_locks_after_five_failures() {
    let mut mgr = PairingState::default();
    let created = mgr.issue(600);
    // 错误 5 次立即锁定
    for i in 0..5 {
        let err = mgr.verify_and_consume("wrong-code").unwrap_err();
        if i == 4 {
            assert!(
                err.contains("PAIRING_LOCKED"),
                "第 5 次失败应进入锁定态: {err}"
            );
        }
    }
    // 即便输入正确码也必须被拒
    let locked_err = mgr.verify_and_consume(&created.secret).unwrap_err();
    assert!(
        locked_err.contains("PAIRING_LOCKED"),
        "锁定期应返回 PAIRING_LOCKED: {locked_err}"
    );

    // 重新签发可成功核销一次，二次复用失败
    let second = mgr.issue(600);
    assert!(mgr.verify_and_consume(&second.secret).is_ok());
    assert!(mgr.verify_and_consume(&second.secret).is_err());
}

#[test]
fn tunnel_frame_roundtrip_and_loopback_target_validation() {
    let open = TunnelFrame::Open {
        stream_id: 42,
        host: "127.0.0.1".into(),
        port: 5173,
    };
    let encoded = open.encode();
    assert_eq!(TunnelFrame::decode(&encoded).unwrap(), open);

    let frames = vec![
        TunnelFrame::OpenOk { stream_id: 42 },
        TunnelFrame::OpenErr {
            stream_id: 42,
            message: "连接失败".into(),
        },
        TunnelFrame::Data {
            stream_id: 42,
            payload: vec![1, 2, 3, 255],
        },
        TunnelFrame::Close { stream_id: 42 },
        TunnelFrame::HalfClose { stream_id: 42 },
    ];
    for frame in frames {
        let bytes = frame.encode();
        assert_eq!(TunnelFrame::decode(&bytes).unwrap(), frame);
    }

    // 超出 32 KiB 的 DATA 帧应被解码器拒绝
    let oversized = TunnelFrame::Data {
        stream_id: 1,
        payload: vec![0u8; TUNNEL_MAX_CHUNK_BYTES + 1],
    }
    .encode();
    assert!(TunnelFrame::decode(&oversized).is_err());

    assert!(is_allowed_tunnel_target("127.0.0.1"));
    assert!(is_allowed_tunnel_target("::1"));
    assert!(is_allowed_tunnel_target("localhost"));
    assert!(!is_allowed_tunnel_target("192.168.1.1"));
    assert!(!is_allowed_tunnel_target("10.0.0.2"));
    assert!(!is_allowed_tunnel_target("127.0.0.2"));
}

#[test]
fn self_signed_cert_generates_stable_spki_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let id1 = load_or_create_tls_identity(dir.path(), "test-box").unwrap();
    let id2 = load_or_create_tls_identity(dir.path(), "test-box").unwrap();
    assert_eq!(id1.spki_sha256, id2.spki_sha256);
    assert_eq!(id1.spki_sha256.len(), 64);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(tls_key_path(dir.path()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "TLS 私钥权限必须严格为 0600");
    }
}

#[test]
fn spki_extractor_matches_rcgen_public_key_der_exact_bytes() {
    let key_pair = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).unwrap();
    let expected_spki_der = key_pair.public_key_der();
    let expected_fp = hex::encode(
        ring::digest::digest(&ring::digest::SHA256, &expected_spki_der).as_ref(),
    );
    let params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    let cert = params.self_signed(&key_pair).unwrap();
    let extracted = extract_spki_sha256_from_cert_der(cert.der().as_ref()).unwrap();
    assert_eq!(extracted, expected_fp);
}

#[test]
fn spki_extractor_rejects_malformed_der() {
    assert!(extract_spki_sha256_from_cert_der(&[]).is_err());
    assert!(extract_spki_sha256_from_cert_der(&[0x31, 0x00]).is_err());
    assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x80, 0x00, 0x00]).is_err());
    assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x05, 0x30, 0x01]).is_err());
    // 拒绝非最小长格式长度（<128 使用长格式、前导零）以及高标签号形式
    assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x81, 0x02, 0x30, 0x00]).is_err());
    assert!(extract_spki_sha256_from_cert_der(&[0x30, 0x82, 0x00, 0x02, 0x30, 0x00]).is_err());
    assert!(extract_spki_sha256_from_cert_der(&[0x1f, 0x01, 0x00]).is_err());
}

#[test]
fn short_code_derived_from_sha256_not_raw_secret_prefix() {
    let secret = "AAAABBBBccccdddd111122223333444455556666777";
    let code = derive_short_code(secret);
    assert_eq!(code.len(), 9);
    assert_eq!(code.as_bytes()[4], b'-');
    assert_ne!(code, "AAAA-BBBB", "短码不得直接取原始密钥前缀");
    let digest = sha256_bytes(secret.as_bytes());
    let expected_hex = hex::encode_upper(&digest[..4]);
    assert_eq!(code, format!("{}-{}", &expected_hex[..4], &expected_hex[4..8]));
}

#[test]
fn rank_and_format_addrs_prioritizes_tailscale_then_private_then_ula() {
    let ips: Vec<IpAddr> = vec![
        "127.0.0.1".parse().unwrap(),
        "169.254.1.2".parse().unwrap(),
        "fe80::1".parse().unwrap(),
        "8.8.8.8".parse().unwrap(),
        "fd12:3456::1".parse().unwrap(),
        "192.168.1.20".parse().unwrap(),
        "fd7a:115c:a1e0::ab".parse().unwrap(),
        "100.88.12.5".parse().unwrap(),
        "100.88.12.5".parse().unwrap(),
    ];

    let private_only = rank_and_format_addrs(ips.clone(), 17860, false, false);
    assert_eq!(
        private_only,
        vec![
            "100.88.12.5:17860",
            "192.168.1.20:17860",
            "[fd7a:115c:a1e0::ab]:17860",
            "[fd12:3456::1]:17860",
        ]
    );

    let ipv4_only = rank_and_format_addrs(ips.clone(), 17860, false, true);
    assert_eq!(
        ipv4_only,
        vec!["100.88.12.5:17860", "192.168.1.20:17860"]
    );

    let with_public = rank_and_format_addrs(ips, 17860, true, false);
    assert_eq!(
        with_public,
        vec![
            "100.88.12.5:17860",
            "192.168.1.20:17860",
            "[fd7a:115c:a1e0::ab]:17860",
            "[fd12:3456::1]:17860",
            "8.8.8.8:17860",
        ]
    );
}

#[test]
fn pairing_code_expires_after_ttl() {
    let mut mgr = PairingState::default();
    let issued = mgr.issue_with_duration(Duration::from_millis(1));
    std::thread::sleep(Duration::from_millis(10));
    let err = mgr.verify_and_consume(&issued.secret).unwrap_err();
    assert!(err.contains("PAIRING_EXPIRED"), "过期码应返回 PAIRING_EXPIRED: {err}");
}

/// 供环回集成测试使用的 SPKI Pinning 客户端证书校验器。
#[derive(Debug)]
struct TestSpkiVerifier {
    expected_spki_sha256: String,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl rustls::client::danger::ServerCertVerifier for TestSpkiVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &rustls_pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let actual = extract_spki_sha256_from_cert_der(end_entity.as_ref())
            .map_err(|e| rustls::Error::General(e))?;
        if constant_time_str_eq(&actual, &self.expected_spki_sha256) {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General("SPKI_MISMATCH".to_string()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn build_test_tls_connector(expected_spki_sha256: &str) -> tokio_rustls::TlsConnector {
    ensure_rustls_crypto_provider();
    let provider = Arc::new(ring_crypto_provider());
    let verifier = Arc::new(TestSpkiVerifier {
        expected_spki_sha256: expected_spki_sha256.to_string(),
        provider: Arc::clone(&provider),
    });
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tokio_rustls::TlsConnector::from(Arc::new(cfg))
}

fn extract_query_param(uri: &str, key: &str) -> Option<String> {
    let query = uri.split_once('?')?.1;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(v.to_string());
            }
        }
    }
    None
}

#[tokio::test]
async fn live_loopback_wss_pair_rpc_tunnel_and_revoke_4401() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("zf_home");
    let empty_builtins = dir.path().join("builtins");
    fs::create_dir_all(&empty_builtins).unwrap();

    let backend = Arc::new(
        WorkbenchBackend::boot(data_dir.clone(), empty_builtins)
            .await
            .unwrap(),
    );
    backend.bind_remote_listener_backend();

    // 1. 默认零开放端口红线验证
    let init_status: RemoteAccessStatusDto = serde_json::from_value(
        crate::dispatch_rpc(&backend, "remote_access_status", serde_json::Value::Null)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(!init_status.enabled);
    assert!(!init_status.listening);
    assert_eq!(init_status.active_port, None);
    assert_eq!(backend.remote_listener.active_port(), None);

    // 未启用时禁止签发配对码
    assert!(crate::dispatch_rpc(
        &backend,
        "remote_access_create_pairing",
        serde_json::Value::Null
    )
    .await
    .is_err());

    // 2. 通过 RPC 热启动回环 WSS 监听器（port = 0 由系统分配）
    let started_status: RemoteAccessStatusDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_configure",
            serde_json::json!({
                "enabled": true,
                "bind_addr": "127.0.0.1",
                "port": 0,
                "access_scope": "loopback_only",
                "host_name": "Loopback-Test-Box",
            }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(started_status.enabled);
    assert!(started_status.listening);
    let listen_port = started_status.active_port.expect("应分配实际监听端口");
    let spki = started_status
        .spki_sha256
        .clone()
        .expect("应返回 SPKI 指纹");
    assert_eq!(spki.len(), 64);

    // 验证 DaemonStatusDto 已自动包含 remote_listener 状态
    let daemon_dto = backend.daemon_status_dto().await;
    assert_eq!(
        daemon_dto.remote_listener.as_ref().and_then(|r| r.active_port),
        Some(listen_port)
    );

    // 验证 ports_list 自动排除自身 WSS 监听端口
    let listed_ports: Vec<crate::ports::ListeningPortDto> = serde_json::from_value(
        crate::dispatch_rpc(&backend, "ports_list", serde_json::Value::Null)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        listed_ports.iter().all(|p| p.port != listen_port),
        "ports_list 应自动排除 ZeroFlow 自身 WSS 端口 {listen_port}"
    );

    // 3. 签发一次性配对会话并验证 URI 字段
    let pairing: PairingSessionDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_create_pairing",
            serde_json::json!({ "ttl_secs": 300 }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(pairing.uri.starts_with("zf://pair?v=1&"));
    assert_eq!(pairing.spki_sha256, spki);
    assert_eq!(pairing.addresses, vec![format!("127.0.0.1:{listen_port}")]);
    let pair_code = extract_query_param(&pairing.uri, "code").expect("URI 必须含 code");

    // 4. SPKI 错配的 TLS 连接必须被立即拒绝
    let bad_connector = build_test_tls_connector(&"0".repeat(64));
    let bad_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let bad_server_name = rustls_pki_types::ServerName::try_from("localhost").unwrap();
    let bad_tls_err = bad_connector
        .connect(bad_server_name, bad_tcp)
        .await
        .unwrap_err();
    assert!(
        bad_tls_err.to_string().contains("SPKI_MISMATCH"),
        "错误 SPKI 应返回 SPKI_MISMATCH: {bad_tls_err}"
    );

    // 5. 正确 SPKI 连接 /zf/v1/pair 完成配对换取设备令牌
    let connector = build_test_tls_connector(&spki);
    let tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            tcp,
        )
        .await
        .unwrap();
    let pair_req = format!("wss://127.0.0.1:{listen_port}/zf/v1/pair");
    let (mut pair_ws, _) = tokio_tungstenite::client_async(pair_req, tls).await.unwrap();
    pair_ws
        .send(Message::Text(
            serde_json::json!({
                "code": pair_code,
                "client_name": "Nick-MacBook",
                "client_os": "macos",
                "client_arch": "aarch64",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    let pair_reply_text = match pair_ws.next().await.unwrap().unwrap() {
        Message::Text(t) => t.to_string(),
        other => panic!("期望文本配对响应，实际收到: {other:?}"),
    };
    let pair_reply: serde_json::Value = serde_json::from_str(&pair_reply_text).unwrap();
    assert_eq!(pair_reply["ok"], serde_json::json!(true));
    let device_id = pair_reply["device_id"].as_str().unwrap().to_string();
    let device_token = pair_reply["device_token"].as_str().unwrap().to_string();
    assert_eq!(
        pair_reply["instance_id"].as_str().unwrap(),
        started_status.instance_id
    );

    // 验证 paired_devices.json 绝不包含明文 device_token 且 Unix 权限 0600
    let devices_file = paired_devices_path(&data_dir);
    let raw_devices = fs::read_to_string(&devices_file).unwrap();
    assert!(
        !raw_devices.contains(&device_token),
        "paired_devices.json 绝不可包含明文设备令牌"
    );
    assert!(raw_devices.contains(&sha256_hex(device_token.as_bytes())));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&devices_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "paired_devices.json 权限必须为 0600");
    }

    // 6. 伪造令牌访问 /zf/v1/ws 必须被 HTTP 401 拒绝
    let fake_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let fake_tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            fake_tcp,
        )
        .await
        .unwrap();
    let fake_req = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
        .header("Host", format!("127.0.0.1:{listen_port}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Authorization", "Bearer wrong-token")
        .header("X-ZF-Device-Id", &device_id)
        .body(())
        .unwrap();
    assert!(tokio_tungstenite::client_async(fake_req, fake_tls)
        .await
        .is_err());

    // 7. 使用合法设备令牌连接 /zf/v1/ws，验证 Ready / RPC / 二进制端口隧道
    let ws_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let ws_tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            ws_tcp,
        )
        .await
        .unwrap();
    let ws_req = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
        .header("Host", format!("127.0.0.1:{listen_port}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Authorization", format!("Bearer {device_token}"))
        .header("X-ZF-Device-Id", &device_id)
        .body(())
        .unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_tls).await.unwrap();

    // 收到 Ready 握手帧
    let ready_txt = match ws.next().await.unwrap().unwrap() {
        Message::Text(t) => t.to_string(),
        other => panic!("期望 Ready 文本帧，实际收到: {other:?}"),
    };
    let ready_msg: crate::WireMessage = serde_json::from_str(&ready_txt).unwrap();
    assert!(matches!(
        ready_msg,
        crate::WireMessage::Ready {
            protocol: crate::PROTOCOL_VERSION,
            ..
        }
    ));

    // 文本 RPC 往返：host_info
    let rpc_req = serde_json::to_string(&crate::WireMessage::Request {
        id: 101,
        method: "host_info".into(),
        params: serde_json::json!({}),
    })
    .unwrap();
    ws.send(Message::Text(rpc_req.into())).await.unwrap();
    let mut got_host_info = false;
    for _ in 0..4 {
        let msg = ws.next().await.unwrap().unwrap();
        if let Message::Text(t) = msg {
            if let Ok(crate::WireMessage::Response {
                id: 101,
                ok: true,
                result: Some(val),
                ..
            }) = serde_json::from_str::<crate::WireMessage>(t.as_str())
            {
                assert!(!val["os"].as_str().unwrap().is_empty());
                got_host_info = true;
                break;
            }
        }
    }
    assert!(got_host_info, "应收到 host_info RPC 成功响应");

    // 确认在线设备状态
    let devices_now: Vec<PairedDeviceDto> = serde_json::from_value(
        crate::dispatch_rpc(&backend, "remote_access_list_devices", serde_json::Value::Null)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(devices_now.len(), 1);
    assert!(devices_now[0].online);

    // 二进制隧道安全围栏：拒绝非回环地址目标
    ws.send(Message::Binary(
        TunnelFrame::Open {
            stream_id: 1,
            host: "192.168.1.99".into(),
            port: 80,
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let blocked_resp = loop {
        match ws.next().await.unwrap().unwrap() {
            Message::Binary(b) => break TunnelFrame::decode(b.as_ref()).unwrap(),
            Message::Text(_) => continue,
            other => panic!("意外消息: {other:?}"),
        }
    };
    assert!(matches!(
        blocked_resp,
        TunnelFrame::OpenErr { stream_id: 1, .. }
    ));

    // 启动本地回环 TCP Echo 服务，验证二进制隧道双向字节转发
    let echo_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let echo_port = echo_listener.local_addr().unwrap().port();
    let echo_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = echo_listener.accept().await {
            let mut buf = [0u8; 1024];
            if let Ok(n) = sock.read(&mut buf).await {
                let _ = sock.write_all(&buf[..n]).await;
            }
        }
    });

    ws.send(Message::Binary(
        TunnelFrame::Open {
            stream_id: 2,
            host: "127.0.0.1".into(),
            port: echo_port,
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let open_ok = loop {
        match ws.next().await.unwrap().unwrap() {
            Message::Binary(b) => break TunnelFrame::decode(b.as_ref()).unwrap(),
            Message::Text(_) => continue,
            other => panic!("意外消息: {other:?}"),
        }
    };
    assert_eq!(open_ok, TunnelFrame::OpenOk { stream_id: 2 });

    let sample_payload = b"zeroflow-wss-binary-tunnel-ok".to_vec();
    ws.send(Message::Binary(
        TunnelFrame::Data {
            stream_id: 2,
            payload: sample_payload.clone(),
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let echoed = loop {
        match ws.next().await.unwrap().unwrap() {
            Message::Binary(b) => break TunnelFrame::decode(b.as_ref()).unwrap(),
            Message::Text(_) => continue,
            other => panic!("意外消息: {other:?}"),
        }
    };
    assert_eq!(
        echoed,
        TunnelFrame::Data {
            stream_id: 2,
            payload: sample_payload,
        }
    );
    ws.send(Message::Binary(
        TunnelFrame::Close { stream_id: 2 }.encode().into(),
    ))
    .await
    .unwrap();
    let _ = echo_task.await;

    // 8. 吊销设备并验证活跃 WSS 连接立即收到 4401 TOKEN_REVOKED 踢线
    let revoked: PairedDeviceDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_revoke_device",
            serde_json::json!({ "device_id": device_id }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(revoked.revoked_at.is_some());
    assert!(!revoked.online);

    let close_frame = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(item) = ws.next().await {
            if let Ok(Message::Close(Some(frame))) = item {
                return Some(frame);
            }
        }
        None
    })
    .await
    .expect("吊销后应在超时内收到 4401 关闭帧")
    .expect("应携带 CloseFrame");
    assert_eq!(
        close_frame.code,
        CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED)
    );
    assert_eq!(close_frame.reason.as_str(), WS_CLOSE_REASON_TOKEN_REVOKED);

    // 8b. 已吊销设备离线后再用旧令牌重连 /zf/v1/ws，也应立即收到 4401 TOKEN_REVOKED
    let rev_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let rev_tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            rev_tcp,
        )
        .await
        .unwrap();
    let rev_req = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
        .header("Host", format!("127.0.0.1:{listen_port}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Authorization", format!("Bearer {device_token}"))
        .header("X-ZF-Device-Id", &device_id)
        .body(())
        .unwrap();
    let (mut rev_ws, _) = tokio_tungstenite::client_async(rev_req, rev_tls)
        .await
        .unwrap();
    let rev_close = match rev_ws.next().await.unwrap().unwrap() {
        Message::Close(Some(frame)) => frame,
        other => panic!("已吊销设备重连应立即收到 Close(4401)，实际收到: {other:?}"),
    };
    assert_eq!(rev_close.code, CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED));
    assert_eq!(rev_close.reason.as_str(), WS_CLOSE_REASON_TOKEN_REVOKED);

    // 8c. advertised_url 设置 / 省略保留 / 显式 null 清空与非法入参拦截
    let with_url: RemoteAccessStatusDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_configure",
            serde_json::json!({ "advertised_url": "wss://dev.example.com" }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        with_url.advertised_url.as_deref(),
        Some("wss://dev.example.com")
    );
    let kept_url: RemoteAccessStatusDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_configure",
            serde_json::json!({ "host_name": "Loopback-Test-Box-2" }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        kept_url.advertised_url.as_deref(),
        Some("wss://dev.example.com")
    );
    let cleared_url: RemoteAccessStatusDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_configure",
            serde_json::json!({ "advertised_url": serde_json::Value::Null }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(cleared_url.advertised_url, None);
    assert!(crate::dispatch_rpc(
        &backend,
        "remote_access_configure",
        serde_json::json!({ "advertised_url": "http://insecure.example.com" }),
    )
    .await
    .is_err());
    assert!(crate::dispatch_rpc(
        &backend,
        "remote_access_status",
        serde_json::json!({ "unknown_field": 1 }),
    )
    .await
    .is_err());

    // 9. 重置本机身份：instance_id 与 SPKI 均重新生成且设备表清空
    let reset_status: RemoteAccessStatusDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_reset_identity",
            serde_json::Value::Null,
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert_ne!(reset_status.instance_id, started_status.instance_id);
    assert_ne!(reset_status.spki_sha256.as_deref(), Some(spki.as_str()));
    assert_eq!(reset_status.paired_device_count, 0);

    // 10. 关闭远程监听并清理
    let stopped_status: RemoteAccessStatusDto = serde_json::from_value(
        crate::dispatch_rpc(
            &backend,
            "remote_access_configure",
            serde_json::json!({ "enabled": false }),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    assert!(!stopped_status.enabled);
    assert!(!stopped_status.listening);
    assert_eq!(stopped_status.active_port, None);

    backend.shutdown_shared().await;
}

#[tokio::test]
async fn create_pairing_rejected_when_listener_not_bound() {
    let dir = tempfile::tempdir().unwrap();
    let ctrl = RemoteListenerController::new(dir.path().to_path_buf());
    // 未绑定 WorkbenchBackend 时 configure(enabled=true) 仅落盘配置但不启动监听
    let st = ctrl
        .configure(RemoteAccessConfigureInput {
            enabled: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(st.enabled);
    assert!(!st.listening);
    let err = ctrl.create_pairing(Some(300)).await.unwrap_err();
    assert!(
        err.contains("未绑定运行"),
        "未实际绑定监听时必须拒绝签发配对码: {err}"
    );
}

#[test]
fn tightening_access_scope_kicks_non_compliant_sessions_only() {
    let dir = tempfile::tempdir().unwrap();
    let ctrl = RemoteListenerController::new(dir.path().to_path_buf());

    let (_, lan_rx) = ctrl
        .shared
        .register_session("dev-lan", "192.168.1.50".parse().unwrap());
    let (_, lo_rx) = ctrl
        .shared
        .register_session("dev-lo", "127.0.0.1".parse().unwrap());

    let kicked = ctrl
        .shared
        .kick_disallowed_sessions(AccessScope::LoopbackOnly);
    assert_eq!(kicked, 1);
    assert_eq!(*lan_rx.borrow(), Some(KickReason::AccessScopeDenied));
    assert_eq!(*lo_rx.borrow(), None);
}

#[tokio::test]
async fn device_persistence_rolls_back_on_write_failure_and_serializes_revocation() {
    let dir = tempfile::tempdir().unwrap();
    let ctrl = RemoteListenerController::new(dir.path().to_path_buf());

    // 1. 正常写入一条设备记录
    ctrl.shared
        .mutate_devices_persist(|list| {
            list.push(PairedDeviceRecord {
                device_id: "dev-1".into(),
                device_name: "Box".into(),
                client_os: "macos".into(),
                client_arch: "aarch64".into(),
                token_sha256: sha256_hex(b"tok-1"),
                paired_at: Utc::now().to_rfc3339(),
                last_seen_at: None,
                revoked_at: None,
            });
            Ok(Some(()))
        })
        .unwrap();
    assert_eq!(ctrl.list_devices().await.len(), 1);

    // 2. 模拟磁盘写入失败（用目录占住 paired_devices.json 目标路径），验证内存完全回滚不残留脏吊销
    let devices_file = paired_devices_path(dir.path());
    fs::remove_file(&devices_file).unwrap();
    fs::create_dir(&devices_file).unwrap();
    assert!(ctrl.revoke_device("dev-1").await.is_err());
    let after_failed_revoke = ctrl.list_devices().await;
    assert_eq!(after_failed_revoke[0].revoked_at, None);

    // 3. 恢复可写文件后吊销，再并发/后续调用 touch_device_last_seen 不得覆盖或复活已吊销设备
    fs::remove_dir(&devices_file).unwrap();
    let revoked = ctrl.revoke_device("dev-1").await.unwrap();
    assert!(revoked.revoked_at.is_some());
    ctrl.shared.touch_device_last_seen("dev-1");
    let reloaded = load_paired_devices(dir.path());
    assert_eq!(reloaded.len(), 1);
    assert!(
        reloaded[0].revoked_at.is_some(),
        "touch_device_last_seen 绝不可复活已吊销设备"
    );
}

#[tokio::test]
async fn tunnel_close_stops_keepalive_reader_immediately_and_allows_stream_id_reuse() {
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
            ..Default::default()
        })
        .await
        .unwrap();
    let listen_port = status.active_port.unwrap();
    let spki = status.spki_sha256.unwrap();
    let pairing = backend
        .remote_listener
        .create_pairing(Some(300))
        .await
        .unwrap();
    let pair_code = extract_query_param(&pairing.uri, "code").unwrap();

    // 配对并建立 /zf/v1/ws
    let connector = build_test_tls_connector(&spki);
    let p_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let p_tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            p_tcp,
        )
        .await
        .unwrap();
    let (mut pair_ws, _) =
        tokio_tungstenite::client_async(format!("wss://127.0.0.1:{listen_port}/zf/v1/pair"), p_tls)
            .await
            .unwrap();
    pair_ws
        .send(Message::Text(
            serde_json::json!({ "code": pair_code, "client_name": "Reuse-Test" })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let pair_reply: serde_json::Value = match pair_ws.next().await.unwrap().unwrap() {
        Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
        other => panic!("unexpected pair reply: {other:?}"),
    };
    let device_id = pair_reply["device_id"].as_str().unwrap().to_string();
    let device_token = pair_reply["device_token"].as_str().unwrap().to_string();

    let ws_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let ws_tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            ws_tcp,
        )
        .await
        .unwrap();
    let ws_req = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
        .header("Host", format!("127.0.0.1:{listen_port}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Authorization", format!("Bearer {device_token}"))
        .header("X-ZF-Device-Id", &device_id)
        .body(())
        .unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_tls).await.unwrap();
    // 消费 Ready 帧
    let _ = ws.next().await.unwrap().unwrap();

    // 启动永不主动断开的 keep-alive 回环 Echo 服务器，并通知首条连接何时收到 EOF
    let keepalive_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let ka_port = keepalive_listener.local_addr().unwrap().port();
    let (eof_tx, mut eof_rx) = mpsc::channel::<usize>(4);
    let ka_task = tokio::spawn(async move {
        for conn_idx in 1..=2usize {
            if let Ok((mut sock, _)) = keepalive_listener.accept().await {
                let tx = eof_tx.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    loop {
                        match sock.read(&mut buf).await {
                            Ok(0) | Err(_) => {
                                let _ = tx.send(conn_idx).await;
                                break;
                            }
                            Ok(n) => {
                                if sock.write_all(&buf[..n]).await.is_err() {
                                    let _ = tx.send(conn_idx).await;
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        }
    });

    // 1. 打开 stream_id = 9 并收发数据
    ws.send(Message::Binary(
        TunnelFrame::Open {
            stream_id: 9,
            host: "127.0.0.1".into(),
            port: ka_port,
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let first_ok = loop {
        if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
            break TunnelFrame::decode(b.as_ref()).unwrap();
        }
    };
    assert_eq!(first_ok, TunnelFrame::OpenOk { stream_id: 9 });

    // 重复打开同 stream_id 必须立即返回 OpenErr
    ws.send(Message::Binary(
        TunnelFrame::Open {
            stream_id: 9,
            host: "127.0.0.1".into(),
            port: ka_port,
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let dup_err = loop {
        if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
            break TunnelFrame::decode(b.as_ref()).unwrap();
        }
    };
    assert!(matches!(dup_err, TunnelFrame::OpenErr { stream_id: 9, .. }));

    ws.send(Message::Binary(
        TunnelFrame::Data {
            stream_id: 9,
            payload: b"first-gen".to_vec(),
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let first_echo = loop {
        if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
            break TunnelFrame::decode(b.as_ref()).unwrap();
        }
    };
    assert_eq!(
        first_echo,
        TunnelFrame::Data {
            stream_id: 9,
            payload: b"first-gen".to_vec(),
        }
    );

    // 2. 发送 Close(9)：keep-alive 回环服务器必须立刻感知 TCP 关闭（证明 tcp_read 已立即退出释放 socket）
    ws.send(Message::Binary(
        TunnelFrame::Close { stream_id: 9 }.encode().into(),
    ))
    .await
    .unwrap();
    let closed_idx = tokio::time::timeout(Duration::from_secs(2), eof_rx.recv())
        .await
        .expect("Close 帧应在 2 秒内立即终止 keep-alive 回环连接的 tcp_read 并关闭 socket")
        .expect("应收到连接关闭通知");
    assert_eq!(closed_idx, 1);

    // 3. 紧接着立即复用同一 stream_id = 9 建立新隧道并正常收发，不被旧流 generation 误删
    ws.send(Message::Binary(
        TunnelFrame::Open {
            stream_id: 9,
            host: "127.0.0.1".into(),
            port: ka_port,
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let second_ok = loop {
        if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
            break TunnelFrame::decode(b.as_ref()).unwrap();
        }
    };
    assert_eq!(second_ok, TunnelFrame::OpenOk { stream_id: 9 });

    ws.send(Message::Binary(
        TunnelFrame::Data {
            stream_id: 9,
            payload: b"reused-gen-2".to_vec(),
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();
    let second_echo = loop {
        if let Message::Binary(b) = ws.next().await.unwrap().unwrap() {
            break TunnelFrame::decode(b.as_ref()).unwrap();
        }
    };
    assert_eq!(
        second_echo,
        TunnelFrame::Data {
            stream_id: 9,
            payload: b"reused-gen-2".to_vec(),
        }
    );

    ws.send(Message::Binary(
        TunnelFrame::Close { stream_id: 9 }.encode().into(),
    ))
    .await
    .unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(2), eof_rx.recv()).await;
    ka_task.abort();
    let _ = ws.close(None).await;
    backend.shutdown_shared().await;
}

#[tokio::test]
async fn send_bin_control_or_cancel_is_fifo_and_cancels_when_full() {
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Vec<u8>>(2);
    let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);

    let f1 = TunnelFrame::Close { stream_id: 7 }.encode();
    let f2 = TunnelFrame::OpenOk { stream_id: 7 }.encode();
    let f3 = TunnelFrame::OpenErr {
        stream_id: 8,
        message: "overflow".into(),
    }
    .encode();

    assert!(send_bin_control_or_cancel(
        &ctrl_tx,
        &conn_cancel_tx,
        f1.clone()
    ));
    assert!(send_bin_control_or_cancel(
        &ctrl_tx,
        &conn_cancel_tx,
        f2.clone()
    ));
    assert!(!*conn_cancel_rx.borrow());

    // 控制队列满时绝不派生后台任务，而是立即触发连接取消以干净断开僵死对端
    assert!(!send_bin_control_or_cancel(&ctrl_tx, &conn_cancel_tx, f3));
    assert!(*conn_cancel_rx.borrow());

    // 已入队控制帧严格按 FIFO 顺序出队（Close(gen1) 必先于 OpenOk(gen2)）
    assert_eq!(ctrl_rx.recv().await.unwrap(), f1);
    assert_eq!(ctrl_rx.recv().await.unwrap(), f2);
}

#[tokio::test]
async fn create_pairing_serializes_with_configure_disable_and_reset_identity() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("zf_home");
    let empty_builtins = dir.path().join("builtins");
    fs::create_dir_all(&empty_builtins).unwrap();

    let backend = Arc::new(
        WorkbenchBackend::boot(data_dir.clone(), empty_builtins)
            .await
            .unwrap(),
    );
    backend.bind_remote_listener_backend();

    let started = backend
        .remote_listener
        .configure(RemoteAccessConfigureInput {
            enabled: Some(true),
            bind_addr: Some("127.0.0.1".into()),
            port: Some(0),
            access_scope: Some(AccessScope::LoopbackOnly),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(started.listening);

    // 并发发起 create_pairing 与 reset_identity，验证由 runtime 锁严格串行，磁盘与内存 instance_id 绝不回退或不一致
    let ctrl_a = Arc::clone(&backend.remote_listener);
    let ctrl_b = Arc::clone(&backend.remote_listener);
    let (pair_res, reset_res) = tokio::join!(
        ctrl_a.create_pairing(Some(300)),
        ctrl_b.reset_identity(),
    );
    let reset_status = reset_res.unwrap();
    let disk_cfg = load_remote_access_config(&data_dir);
    assert_eq!(disk_cfg.instance_id, reset_status.instance_id);
    assert_ne!(disk_cfg.instance_id, started.instance_id);
    // 若 create_pairing 排在 reset 之后执行，其 SPKI 必须与新身份一致；若排在 reset 之前，其旧码已被 reset 清空
    if let Ok(session) = pair_res {
        if session.spki_sha256 != reset_status.spki_sha256.clone().unwrap() {
            assert!(
                backend
                    .remote_listener
                    .status()
                    .await
                    .active_pairing_expires_at
                    .is_none(),
                "reset_identity 之后不得残留旧身份签发的活跃配对码"
            );
        }
    }

    // 并发发起 create_pairing 与禁用监听，磁盘最终必须严格保持 enabled == false
    let ctrl_c = Arc::clone(&backend.remote_listener);
    let ctrl_d = Arc::clone(&backend.remote_listener);
    let (_p2, disable_res) = tokio::join!(
        ctrl_c.create_pairing(Some(300)),
        ctrl_d.configure(RemoteAccessConfigureInput {
            enabled: Some(false),
            ..Default::default()
        }),
    );
    assert!(!disable_res.unwrap().enabled);
    let final_disk_cfg = load_remote_access_config(&data_dir);
    assert!(
        !final_disk_cfg.enabled,
        "create_pairing 与 disable 并发时绝不可将 remote_access.json 覆写回 enabled=true"
    );

    backend.shutdown_shared().await;
}

#[tokio::test]
async fn tunnel_short_lived_eof_delivers_all_data_before_close() {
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
            ..Default::default()
        })
        .await
        .unwrap();
    let listen_port = status.active_port.unwrap();
    let spki = status.spki_sha256.unwrap();
    let pairing = backend
        .remote_listener
        .create_pairing(Some(300))
        .await
        .unwrap();
    let pair_code = extract_query_param(&pairing.uri, "code").unwrap();

    let connector = build_test_tls_connector(&spki);
    let p_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let p_tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            p_tcp,
        )
        .await
        .unwrap();
    let (mut pair_ws, _) =
        tokio_tungstenite::client_async(format!("wss://127.0.0.1:{listen_port}/zf/v1/pair"), p_tls)
            .await
            .unwrap();
    pair_ws
        .send(Message::Text(
            serde_json::json!({ "code": pair_code, "client_name": "Short-EOF" })
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let pair_reply: serde_json::Value = match pair_ws.next().await.unwrap().unwrap() {
        Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
        other => panic!("unexpected pair reply: {other:?}"),
    };
    let device_id = pair_reply["device_id"].as_str().unwrap().to_string();
    let device_token = pair_reply["device_token"].as_str().unwrap().to_string();

    let ws_tcp = TcpStream::connect(("127.0.0.1", listen_port)).await.unwrap();
    let ws_tls = connector
        .connect(
            rustls_pki_types::ServerName::try_from("localhost").unwrap(),
            ws_tcp,
        )
        .await
        .unwrap();
    let ws_req = tokio_tungstenite::tungstenite::http::Request::builder()
        .uri(format!("wss://127.0.0.1:{listen_port}/zf/v1/ws"))
        .header("Host", format!("127.0.0.1:{listen_port}"))
        .header("Connection", "Upgrade")
        .header("Upgrade", "websocket")
        .header("Sec-WebSocket-Version", "13")
        .header("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ==")
        .header("Authorization", format!("Bearer {device_token}"))
        .header("X-ZF-Device-Id", &device_id)
        .body(())
        .unwrap();
    let (mut ws, _) = tokio_tungstenite::client_async(ws_req, ws_tls).await.unwrap();
    let _ = ws.next().await.unwrap().unwrap();

    // 模拟短连接回环服务：连接建立后连续写入 96 KiB 字节并立刻 shutdown/关闭，验证尾块数据绝不被控制通道 Close 反超
    let expected_body: Vec<u8> = (0..(96 * 1024usize)).map(|i| (i % 251) as u8).collect();
    let body_for_srv = expected_body.clone();
    let srv = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let srv_port = srv.local_addr().unwrap().port();
    let srv_task = tokio::spawn(async move {
        if let Ok((mut sock, _)) = srv.accept().await {
            let _ = sock.write_all(&body_for_srv).await;
            let _ = sock.shutdown().await;
        }
    });

    ws.send(Message::Binary(
        TunnelFrame::Open {
            stream_id: 21,
            host: "127.0.0.1".into(),
            port: srv_port,
        }
        .encode()
        .into(),
    ))
    .await
    .unwrap();

    let mut saw_open_ok = false;
    let mut received = Vec::new();
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("等待隧道帧不应超时")
            .unwrap()
            .unwrap();
        let Message::Binary(b) = msg else {
            continue;
        };
        match TunnelFrame::decode(b.as_ref()).unwrap() {
            TunnelFrame::OpenOk { stream_id: 21 } => {
                assert!(received.is_empty(), "OpenOk 必须先于所有 Data 帧");
                saw_open_ok = true;
            }
            TunnelFrame::Data {
                stream_id: 21,
                payload,
            } => {
                assert!(saw_open_ok, "收到 Data 前必须已收到 OpenOk");
                received.extend_from_slice(&payload);
            }
            TunnelFrame::Close { stream_id: 21 } => {
                break;
            }
            other => panic!("收到非预期隧道帧: {other:?}"),
        }
    }
    assert!(saw_open_ok);
    assert_eq!(
        received, expected_body,
        "短连接回环 EOF 场景下 Close 绝不可反超任何尾块 Data 字节"
    );

    let _ = srv_task.await;
    let _ = ws.close(None).await;
    backend.shutdown_shared().await;
}

#[tokio::test]
async fn start_ephemeral_does_not_persist_or_leak_old_advertised_url() {
    let dir = tempfile::tempdir().unwrap();

    // 场景 A：预先存在关闭态配置且带旧 advertised_url
    let data_dir_a = dir.path().join("home_with_existing_cfg");
    std::fs::create_dir_all(&data_dir_a).unwrap();
    let persisted = RemoteAccessConfig {
        enabled: false,
        bind_addr: "127.0.0.1".into(),
        port: 17860,
        access_scope: AccessScope::PrivateAndTailscale,
        advertised_url: Some("wss://stale.example.com".into()),
        host_name: "persisted-host".into(),
        instance_id: "inst-persisted-01".into(),
    };
    save_remote_access_config(&data_dir_a, &persisted).unwrap();
    let cfg_path_a = remote_access_config_path(&data_dir_a);
    let raw_before = std::fs::read_to_string(&cfg_path_a).unwrap();

    let builtins_a = crate::assets::resolve_or_materialize_builtins_root(&data_dir_a).unwrap();
    let backend_a = Arc::new(WorkbenchBackend::boot(data_dir_a.clone(), builtins_a).await.unwrap());
    backend_a.bind_remote_listener_backend();

    // 不传 advertised_url 启动临时监听（并切换为 AllowPublic），验证不继承旧 advertised_url
    let st_eph = backend_a
        .remote_listener
        .start_ephemeral("127.0.0.1".into(), 0, AccessScope::AllowPublic, None)
        .await
        .unwrap();
    assert!(st_eph.enabled);
    assert!(st_eph.listening);
    assert_eq!(st_eph.access_scope, AccessScope::AllowPublic);
    assert_eq!(st_eph.advertised_url, None);
    assert_eq!(st_eph.instance_id, "inst-persisted-01");
    assert!(st_eph.active_port.is_some_and(|p| p > 0));

    let pairing = backend_a.remote_listener.create_pairing(None).await.unwrap();
    assert!(
        !pairing.uri.contains("stale.example.com") && !pairing.uri.contains("&url="),
        "临时监听生成的配对链接绝不能混入旧持久化 advertised_url，实际：{}",
        pairing.uri
    );

    // 运行中磁盘配置保持原样未被篡改
    assert_eq!(std::fs::read_to_string(&cfg_path_a).unwrap(), raw_before);

    // 停机后临时覆盖自动清除，状态恢复为持久化配置
    backend_a.remote_listener.stop().await;
    let st_after = backend_a.remote_listener.status().await;
    assert!(!st_after.enabled);
    assert!(!st_after.listening);
    assert_eq!(st_after.access_scope, AccessScope::PrivateAndTailscale);
    assert_eq!(st_after.advertised_url.as_deref(), Some("wss://stale.example.com"));
    assert_eq!(std::fs::read_to_string(&cfg_path_a).unwrap(), raw_before);

    backend_a.shutdown_shared().await;

    // 场景 B：磁盘无 remote_access.json 时启动临时监听并创建配对链接，结束后仍不得创建该文件
    let data_dir_b = dir.path().join("home_clean");
    let cfg_path_b = remote_access_config_path(&data_dir_b);
    assert!(!cfg_path_b.exists());
    let builtins_b = crate::assets::resolve_or_materialize_builtins_root(&data_dir_b).unwrap();
    let backend_b = Arc::new(WorkbenchBackend::boot(data_dir_b.clone(), builtins_b).await.unwrap());
    backend_b.bind_remote_listener_backend();

    let st_b = backend_b
        .remote_listener
        .start_ephemeral(
            "127.0.0.1".into(),
            0,
            AccessScope::PrivateAndTailscale,
            Some("wss://temp.example.com".into()),
        )
        .await
        .unwrap();
    assert_eq!(st_b.advertised_url.as_deref(), Some("wss://temp.example.com"));
    let pairing_b = backend_b.remote_listener.create_pairing(None).await.unwrap();
    assert!(pairing_b.uri.contains("url=wss%3A%2F%2Ftemp.example.com"));
    assert!(!cfg_path_b.exists(), "临时监听及创建配对链接不得新建 remote_access.json");

    backend_b.remote_listener.stop().await;
    assert!(!cfg_path_b.exists(), "停止临时监听后仍不得存在 remote_access.json");
    backend_b.shutdown_shared().await;
}

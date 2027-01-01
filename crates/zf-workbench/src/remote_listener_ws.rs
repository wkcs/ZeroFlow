use super::*;

/// 显式返回擦除类型的 `Pin<Box<dyn Future + Send>>`，切断 `serve_io -> dispatch_rpc -> configure -> accept_loop -> serve_io` 的 async auto-trait 递归推导环。
pub(super) fn run_wss_accept_loop(
    listener: TcpListener,
    tls_acceptor: TlsAcceptor,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async move {
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accepted = listener.accept() => {
                    match accepted {
                        Ok((tcp_stream, peer_addr)) => {
                            // TCP accept 后、TLS 握手前立即按有效 AccessScope 拦截非法来源 IP
                            let scope = shared.effective_config().access_scope;
                            if !is_ip_allowed(peer_addr.ip(), scope) {
                                drop(tcp_stream);
                                continue;
                            }
                            let _ = tcp_stream.set_nodelay(true);
                            let acceptor = tls_acceptor.clone();
                            let b = Arc::clone(&backend);
                            let s = Arc::clone(&shared);
                            let peer_ip = peer_addr.ip();
                            tokio::spawn(async move {
                                handle_incoming_connection(tcp_stream, peer_ip, acceptor, b, s)
                                    .await;
                            });
                        }
                        Err(e) => {
                            eprintln!("[zf-remote-listener] accept 异常: {e}");
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                    }
                }
            }
        }
    })
}

#[derive(Debug, Clone)]
enum WsRoute {
    Pair,
    Session { device_id: String },
    RevokedDevice,
}

pub(super) fn build_http_error_response(status: StatusCode, body: &str) -> ErrorResponse {
    let mut resp = ErrorResponse::new(Some(body.to_string()));
    *resp.status_mut() = status;
    resp
}

pub(super) fn extract_bearer_token(req: &Request) -> Option<String> {
    let raw = req.headers().get("authorization")?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(char::is_whitespace)?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let trimmed = token.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn extract_device_id(req: &Request) -> Option<String> {
    let raw = req.headers().get("x-zf-device-id")?.to_str().ok()?.trim();
    (!raw.is_empty()).then(|| raw.to_string())
}

pub(super) fn build_ws_config() -> WebSocketConfig {
    let mut cfg = WebSocketConfig::default();
    cfg.max_message_size = Some(16 * 1024 * 1024);
    cfg.max_frame_size = Some(8 * 1024 * 1024);
    cfg
}

pub(super) async fn handle_incoming_connection(
    tcp_stream: TcpStream,
    peer_ip: IpAddr,
    tls_acceptor: TlsAcceptor,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
) {
    let tls_stream = match tokio::time::timeout(
        Duration::from_secs(TLS_HANDSHAKE_TIMEOUT_SECS),
        tls_acceptor.accept(tcp_stream),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return,
    };

    let route_slot: Arc<StdMutex<Option<WsRoute>>> = Arc::new(StdMutex::new(None));
    let route_capture = Arc::clone(&route_slot);
    let shared_for_hdr = Arc::clone(&shared);

    // 为 WebSocket HTTP Upgrade 握手增加超时，抵御 Slowloris / 挂起升级攻击
    let ws_stream = match tokio::time::timeout(
        Duration::from_secs(TLS_HANDSHAKE_TIMEOUT_SECS),
        tokio_tungstenite::accept_hdr_async_with_config(
            tls_stream,
            move |req: &Request, response: Response| -> Result<Response, ErrorResponse> {
                match req.uri().path() {
                    "/zf/v1/pair" => {
                        *route_capture.lock().unwrap() = Some(WsRoute::Pair);
                        Ok(response)
                    }
                    "/zf/v1/ws" => {
                        let Some(token) = extract_bearer_token(req) else {
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        };
                        let Some(device_id) = extract_device_id(req) else {
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        };

                        let devices = shared_for_hdr.devices.read().unwrap();
                        let matched = devices.iter().find(|d| d.device_id == device_id);
                        let Some(rec) = matched else {
                            // 未知设备与错误令牌返回完全一致的 401 提示，防止枚举已配对 device_id
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        };

                        // 无论设备是否已吊销，先恒定时间校验令牌哈希，防止伪造请求探测设备存在或吊销状态
                        if !constant_time_verify_token_hash(&token, &rec.token_sha256) {
                            return Err(build_http_error_response(
                                StatusCode::UNAUTHORIZED,
                                AUTH_FAILED_UNIFIED_MSG,
                            ));
                        }

                        if rec.revoked_at.is_some() {
                            *route_capture.lock().unwrap() = Some(WsRoute::RevokedDevice);
                            return Ok(response);
                        }

                        *route_capture.lock().unwrap() = Some(WsRoute::Session { device_id });
                        Ok(response)
                    }
                    _ => Err(build_http_error_response(
                        StatusCode::NOT_FOUND,
                        "未找到对应的 ZeroFlow WSS 端点",
                    )),
                }
            },
            Some(build_ws_config()),
        ),
    )
    .await
    {
        Ok(Ok(ws)) => ws,
        _ => return,
    };

    let route = route_slot.lock().unwrap().take();
    match route {
        Some(WsRoute::Pair) => {
            handle_pair_endpoint(ws_stream, backend, shared).await;
        }
        Some(WsRoute::RevokedDevice) => {
            let mut ws = ws_stream;
            let _ = tokio::time::timeout(
                Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                ws.send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED),
                    reason: WS_CLOSE_REASON_TOKEN_REVOKED.into(),
                }))),
            )
            .await;
            let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.flush())
                .await;
        }
        Some(WsRoute::Session { device_id }) => {
            handle_ws_session(ws_stream, backend, shared, device_id, peer_ip).await;
        }
        None => {}
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct PairRequestPayload {
    code: String,
    #[serde(default)]
    client_name: String,
    #[serde(default)]
    client_os: String,
    #[serde(default)]
    client_arch: String,
}

pub(super) async fn ws_send_text_and_close_bounded<S>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
    text: String,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let _ = ws_send_bounded(ws, Message::Text(text.into())).await;
    let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.close(None)).await;
}

pub(super) async fn handle_pair_endpoint<S>(
    mut ws: tokio_tungstenite::WebSocketStream<S>,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let first_msg = tokio::time::timeout(
        Duration::from_secs(PAIR_HANDSHAKE_TIMEOUT_SECS),
        ws.next(),
    )
    .await;

    let text = match first_msg {
        Ok(Some(Ok(Message::Text(t)))) => t.to_string(),
        _ => {
            let _ =
                tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.close(None))
                    .await;
            return;
        }
    };

    let req: PairRequestPayload = match serde_json::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            let resp = serde_json::json!({
                "ok": false,
                "error": format!("配对请求 JSON 格式无效: {e}"),
            });
            ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
            return;
        }
    };

    // 1. 恒定时间校验并核销一次性配对码（先释放互斥锁再执行异步网络发送）
    let verify_res = shared.pairing.lock().unwrap().verify_and_consume(&req.code);
    if let Err(err) = verify_res {
        let resp = serde_json::json!({
            "ok": false,
            "error": err,
        });
        ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
        shared.emit_updated_event();
        return;
    }

    // 2. 颁发高熵 256-bit 设备令牌，服务端仅落盘其 SHA-256 哈希
    let device_id = format!("dev-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let device_token = match random_secret_base64url(32) {
        Ok(t) => t,
        Err(e) => {
            let resp = serde_json::json!({
                "ok": false,
                "error": e,
            });
            ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
            return;
        }
    };
    let token_sha256 = sha256_hex(device_token.as_bytes());
    let now = Utc::now().to_rfc3339();
    let device_name = if req.client_name.trim().is_empty() {
        "ZeroFlow Client".to_string()
    } else {
        req.client_name.trim().to_string()
    };
    let client_os = if req.client_os.trim().is_empty() {
        "unknown".to_string()
    } else {
        req.client_os.trim().to_string()
    };
    let client_arch = if req.client_arch.trim().is_empty() {
        "unknown".to_string()
    } else {
        req.client_arch.trim().to_string()
    };

    let record = PairedDeviceRecord {
        device_id: device_id.clone(),
        device_name,
        client_os,
        client_arch,
        token_sha256,
        paired_at: now.clone(),
        last_seen_at: Some(now),
        revoked_at: None,
    };

    // 先原子落盘再提交内存，磁盘失败时不留下内存脏设备
    if let Err(e) = shared.mutate_devices_persist(|list| {
        list.push(record);
        Ok(Some(()))
    }) {
        let resp = serde_json::json!({
            "ok": false,
            "error": format!("保存已配对设备失败: {e}"),
        });
        ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
        return;
    }

    let (instance_id, host_name) = {
        let cfg = shared.effective_config();
        (cfg.instance_id, cfg.host_name)
    };
    let host_info = backend.svc_host_info();
    let resp = serde_json::json!({
        "ok": true,
        "device_id": device_id,
        "device_token": device_token,
        "instance_id": instance_id,
        "host_name": host_name,
        "host_info": host_info,
    });

    ws_send_text_and_close_bounded(&mut ws, resp.to_string()).await;
    shared.emit_updated_event();
}

enum HighPriorityWsMsg {
    Text(String),
    Pong(Vec<u8>),
}

pub(super) async fn connect_loopback_target(host: &str, port: u16) -> Result<TcpStream, String> {
    if port == 0 {
        return Err("目标端口不能为 0".to_string());
    }
    let trimmed = host.trim();
    if trimmed == "127.0.0.1" {
        return tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)),
        )
        .await
        .map_err(|_| format!("连接 127.0.0.1:{port} 超时"))?
        .map_err(|e| format!("连接 127.0.0.1:{port} 失败: {e}"));
    }
    if trimmed == "::1" {
        return tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)),
        )
        .await
        .map_err(|_| format!("连接 [::1]:{port} 超时"))?
        .map_err(|e| format!("连接 [::1]:{port} 失败: {e}"));
    }
    if trimmed.eq_ignore_ascii_case("localhost") {
        // 严格直连回环 IPv4/IPv6，绝不依赖外部 DNS 或 /etc/hosts 解析避免跳板绕过
        if let Ok(Ok(stream)) = tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)),
        )
        .await
        {
            return Ok(stream);
        }
        return tokio::time::timeout(
            Duration::from_secs(TUNNEL_CONNECT_TIMEOUT_SECS),
            TcpStream::connect(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)),
        )
        .await
        .map_err(|_| format!("连接 localhost:{port} 超时"))?
        .map_err(|e| format!("连接 localhost:{port} 失败: {e}"));
    }
    Err(format!(
        "安全策略拒绝转发目标 `{host}:{port}`：仅允许回环地址 127.0.0.1 / ::1 / localhost"
    ))
}

enum TunnelStreamState {
    /// 正在异步连接回环目标 TCP，已预占 `stream_id` 槽位防止并发重复打开。
    Connecting,
    /// 回环目标 TCP 已就绪，可接收客户端发来的 `DATA` 载荷。
    Open { tx: mpsc::Sender<Vec<u8>> },
    /// 客户端写方向已半关闭（`tx` 已释放以向回环 TCP 发送 FIN），但读方向仍开放继续回传完整响应。
    HalfClosed,
}

pub(super) struct TunnelStreamSlot {
    generation: u64,
    cancel_tx: watch::Sender<bool>,
    state: TunnelStreamState,
}

pub(super) fn close_frame_for_kick(reason: KickReason) -> CloseFrame {
    match reason {
        KickReason::TokenRevoked => CloseFrame {
            code: CloseCode::Library(WS_CLOSE_CODE_TOKEN_REVOKED),
            reason: WS_CLOSE_REASON_TOKEN_REVOKED.into(),
        },
        KickReason::ServerStopping => CloseFrame {
            code: CloseCode::Away,
            reason: "SERVER_STOPPING".into(),
        },
        KickReason::AccessScopeDenied => CloseFrame {
            code: CloseCode::Policy,
            reason: "ACCESS_SCOPE_DENIED".into(),
        },
    }
}

enum BinDataOutMsg {
    /// 隧道原始 TCP 数据帧。
    Data(Vec<u8>),
    /// 队列冲刷栅栏：通知流读任务此前排入的所有 `Data` 帧已发送完毕，确保正常 EOF 的 `Close` 不会反超尾块数据。
    Barrier(oneshot::Sender<()>),
}

/// 通过唯一有界 FIFO 控制通道投递隧道控制帧（`OpenOk` / `OpenErr` / `Close`）：
/// - 保证跨 generation 复用 `stream_id` 时控制帧严格 FIFO 有序、绝不派生无界任务；
/// - 若连控制通道都已完全写满（说明对端长期停滞不消费），直接触发 `conn_cancel_tx` 干净断开僵死连接。
pub(super) fn send_bin_control_or_cancel(
    ctrl_tx: &mpsc::Sender<Vec<u8>>,
    conn_cancel_tx: &watch::Sender<bool>,
    payload: Vec<u8>,
) -> bool {
    match ctrl_tx.try_send(payload) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(_)) | Err(mpsc::error::TrySendError::Closed(_)) => {
            let _ = conn_cancel_tx.send(true);
            false
        }
    }
}

/// 仅当槽位 `generation` 匹配时移除并取消，返回是否移除了自身（避免旧流收尾误删已被客户端复用重开的同 `stream_id` 新流）。
pub(super) async fn remove_tunnel_slot_if_gen(
    streams_map: &AsyncMutex<HashMap<u32, TunnelStreamSlot>>,
    stream_id: u32,
    expected_gen: u64,
) -> bool {
    let mut guard = streams_map.lock().await;
    if guard
        .get(&stream_id)
        .is_some_and(|slot| slot.generation == expected_gen)
    {
        if let Some(slot) = guard.remove(&stream_id) {
            let _ = slot.cancel_tx.send(true);
        }
        true
    } else {
        false
    }
}

/// 异步带超时发送 WS 帧（写超时即视为对端僵死）。
pub(super) async fn ws_send_bounded<SinkT>(sink: &mut SinkT, msg: Message) -> bool
where
    SinkT: futures_util::Sink<Message> + Unpin,
{
    matches!(
        tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), sink.send(msg)).await,
        Ok(Ok(()))
    )
}

pub(super) async fn handle_ws_session<S>(
    mut ws: tokio_tungstenite::WebSocketStream<S>,
    backend: Arc<WorkbenchBackend>,
    shared: Arc<ListenerShared>,
    device_id: String,
    peer_ip: IpAddr,
) where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (conn_id, mut kick_rx) = shared.register_session(&device_id, peer_ip);
    // 二次复核设备状态与来源网段：杜绝 HTTP 升级校验通过后、登记会话前并发吊销/收紧策略导致的 TOCTOU 绕过
    if !shared.is_device_active(&device_id) {
        shared.unregister_session(&device_id, conn_id);
        let _ = ws_send_bounded(
            &mut ws,
            Message::Close(Some(close_frame_for_kick(KickReason::TokenRevoked))),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.flush()).await;
        return;
    }
    let current_scope = shared.effective_config().access_scope;
    if !is_ip_allowed(peer_ip, current_scope) {
        shared.unregister_session(&device_id, conn_id);
        let _ = ws_send_bounded(
            &mut ws,
            Message::Close(Some(close_frame_for_kick(KickReason::AccessScopeDenied))),
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_secs(WS_WRITE_TIMEOUT_SECS), ws.flush()).await;
        return;
    }
    // 确认设备仍有效后再更新 last_seen_at，避免为已吊销设备额外落盘
    shared.touch_device_last_seen(&device_id);
    shared.emit_updated_event();

    let (mut ws_sink, mut ws_stream) = ws.split();
    // 三级有界队列：高优先文本 RPC/事件/Pong > 严格 FIFO 隧道控制帧（OpenOk/OpenErr/Close）> 受背压限制的隧道数据帧（Data）
    let (high_tx, mut high_rx) = mpsc::channel::<HighPriorityWsMsg>(512);
    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Vec<u8>>(256);
    let (bin_tx, mut bin_rx) = mpsc::channel::<BinDataOutMsg>(64);
    let (conn_cancel_tx, conn_cancel_rx) = watch::channel(false);

    // 1. 桥接 serve_io 文本 RPC 与实时事件流
    let (bridge_io, server_io) = tokio::io::duplex(256 * 1024);
    let (srv_r, srv_w) = tokio::io::split(server_io);
    let (bridge_r, mut bridge_w) = tokio::io::split(bridge_io);
    let mut serve_task = tokio::spawn(async move {
        let _ = serve_io(backend, srv_r, srv_w).await;
    });

    // 2. 将 serve_io 输出的 WireMessage 行转为纯 JSON WebSocket 文本帧送入高优先级队列
    let high_tx_for_rpc = high_tx.clone();
    let rpc_out_task = tokio::spawn(async move {
        let mut reader = BufReader::new(bridge_r);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if trimmed.is_empty() {
                        continue;
                    }
                    let json_body = trimmed.strip_prefix(RPC_FRAME_PREFIX).unwrap_or(trimmed);
                    if high_tx_for_rpc
                        .send(HighPriorityWsMsg::Text(json_body.to_string()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
        }
    });

    // 3. 唯一 WS 写入循环（严格 biased 优先级：踢线关闭 > 文本 RPC/事件/Pong > 二进制隧道帧，且所有写操作均有界超时）
    let mut writer_kick_rx = kick_rx.clone();
    let writer_cancel_tx = conn_cancel_tx.clone();
    let mut ws_writer_task = tokio::spawn(async move {
        loop {
            // 每轮先直检一次踢线标志，避免登记与任务调度间隙已触发信号时的版本边缘问题
            let pending_kick = *writer_kick_rx.borrow();
            if let Some(reason) = pending_kick {
                let _ = ws_send_bounded(
                    &mut ws_sink,
                    Message::Close(Some(close_frame_for_kick(reason))),
                )
                .await;
                let _ = tokio::time::timeout(
                    Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                    ws_sink.flush(),
                )
                .await;
                let _ = writer_cancel_tx.send(true);
                break;
            }
            tokio::select! {
                biased;

                changed = writer_kick_rx.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    let kick_reason = *writer_kick_rx.borrow();
                    if let Some(reason) = kick_reason {
                        let _ = ws_send_bounded(
                            &mut ws_sink,
                            Message::Close(Some(close_frame_for_kick(reason))),
                        )
                        .await;
                        let _ = tokio::time::timeout(
                            Duration::from_secs(WS_WRITE_TIMEOUT_SECS),
                            ws_sink.flush(),
                        )
                        .await;
                        let _ = writer_cancel_tx.send(true);
                        break;
                    }
                }
                maybe_high = high_rx.recv() => {
                    match maybe_high {
                        Some(HighPriorityWsMsg::Text(txt)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Text(txt.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        Some(HighPriorityWsMsg::Pong(data)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Pong(data.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        None => break,
                    }
                }
                maybe_ctrl = ctrl_rx.recv() => {
                    match maybe_ctrl {
                        Some(ctrl_frame) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Binary(ctrl_frame.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        None => break,
                    }
                }
                maybe_bin = bin_rx.recv() => {
                    match maybe_bin {
                        Some(BinDataOutMsg::Data(bin)) => {
                            if !ws_send_bounded(&mut ws_sink, Message::Binary(bin.into())).await {
                                let _ = writer_cancel_tx.send(true);
                                break;
                            }
                        }
                        Some(BinDataOutMsg::Barrier(ack_tx)) => {
                            let _ = ack_tx.send(());
                        }
                        None => break,
                    }
                }
            }
        }
    });

    // 4. WS 读取循环：分发文本 RPC 与二进制多路复用隧道帧（全路径不阻塞在 bin_tx.send）
    let tunnel_streams: Arc<AsyncMutex<HashMap<u32, TunnelStreamSlot>>> =
        Arc::new(AsyncMutex::new(HashMap::new()));
    let mut next_stream_gen: u64 = 1;
    let mut read_conn_cancel_rx = conn_cancel_rx.clone();

    loop {
        if kick_rx.borrow().is_some() || *read_conn_cancel_rx.borrow() {
            break;
        }
        let next_item = tokio::select! {
            biased;
            changed = kick_rx.changed() => {
                if changed.is_err() || kick_rx.borrow().is_some() {
                    break;
                }
                continue;
            }
            changed = read_conn_cancel_rx.changed() => {
                if changed.is_err() || *read_conn_cancel_rx.borrow() {
                    break;
                }
                continue;
            }
            item = ws_stream.next() => item,
        };

        let Some(msg_res) = next_item else {
            break;
        };
        let msg = match msg_res {
            Ok(m) => m,
            Err(_) => break,
        };

        match msg {
            Message::Text(txt) => {
                let raw = txt.as_str().trim();
                if raw.is_empty() {
                    continue;
                }
                // 兼容单行纯 JSON、多行格式化 JSON 与带 RPC_FRAME_PREFIX 帧
                let normalized_line = if raw.starts_with(RPC_FRAME_PREFIX) || !raw.contains('\n') {
                    format!("{raw}\n")
                } else if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) {
                    match serde_json::to_string(&val) {
                        Ok(compact) => format!("{compact}\n"),
                        Err(_) => continue,
                    }
                } else {
                    continue;
                };
                if bridge_w.write_all(normalized_line.as_bytes()).await.is_err() {
                    break;
                }
                if bridge_w.flush().await.is_err() {
                    break;
                }
            }
            Message::Binary(bytes) => {
                let frame = match TunnelFrame::decode(bytes.as_ref()) {
                    Ok(f) => f,
                    Err(_) => continue,
                };
                match frame {
                    TunnelFrame::Open {
                        stream_id,
                        host,
                        port,
                    } => {
                        if !is_allowed_tunnel_target(&host) || port == 0 {
                            let err_frame = TunnelFrame::OpenErr {
                                stream_id,
                                message: format!(
                                    "安全策略拒绝转发目标 `{host}:{port}`：仅允许回环地址 127.0.0.1 / ::1 / localhost"
                                ),
                            };
                            if !send_bin_control_or_cancel(
                                &ctrl_tx,
                                &conn_cancel_tx,
                                err_frame.encode(),
                            ) {
                                break;
                            }
                            continue;
                        }

                        // 在同一把锁内校验重复/上限并立即预占 Connecting 槽位，杜绝并发重复 Open 竞态与连接数超限
                        let (stream_gen, mut stream_cancel_rx) = {
                            let mut guard = tunnel_streams.lock().await;
                            if guard.contains_key(&stream_id) {
                                let err_frame = TunnelFrame::OpenErr {
                                    stream_id,
                                    message: format!("隧道流 ID `{stream_id}` 已存在"),
                                };
                                drop(guard);
                                if !send_bin_control_or_cancel(
                                    &ctrl_tx,
                                    &conn_cancel_tx,
                                    err_frame.encode(),
                                ) {
                                    break;
                                }
                                continue;
                            }
                            if guard.len() >= MAX_TUNNEL_STREAMS_PER_CONN {
                                let err_frame = TunnelFrame::OpenErr {
                                    stream_id,
                                    message: "当前连接并发端口转发流数量已达上限".to_string(),
                                };
                                drop(guard);
                                if !send_bin_control_or_cancel(
                                    &ctrl_tx,
                                    &conn_cancel_tx,
                                    err_frame.encode(),
                                ) {
                                    break;
                                }
                                continue;
                            }
                            let gen = next_stream_gen;
                            next_stream_gen = next_stream_gen.wrapping_add(1).max(1);
                            let (cancel_tx, cancel_rx) = watch::channel(false);
                            guard.insert(
                                stream_id,
                                TunnelStreamSlot {
                                    generation: gen,
                                    cancel_tx,
                                    state: TunnelStreamState::Connecting,
                                },
                            );
                            (gen, cancel_rx)
                        };

                        // 异步建立回环 TCP 连接并双向泵送数据，全程受 conn_cancel_rx 与单流 stream_cancel_rx 双重取消保护
                        let streams_map = Arc::clone(&tunnel_streams);
                        let ctrl_out = ctrl_tx.clone();
                        let bin_out = bin_tx.clone();
                        let task_conn_cancel_tx = conn_cancel_tx.clone();
                        let mut conn_cancel = conn_cancel_rx.clone();
                        tokio::spawn(async move {
                            let connect_outcome = tokio::select! {
                                biased;
                                _ = conn_cancel.changed() => None,
                                _ = stream_cancel_rx.changed() => None,
                                res = connect_loopback_target(&host, port) => Some(res),
                            };

                            let tcp = match connect_outcome {
                                None => {
                                    let _ = remove_tunnel_slot_if_gen(
                                        &streams_map,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                    return;
                                }
                                Some(Ok(s)) => s,
                                Some(Err(msg)) => {
                                    let removed = remove_tunnel_slot_if_gen(
                                        &streams_map,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                    if removed {
                                        send_bin_control_or_cancel(
                                            &ctrl_out,
                                            &task_conn_cancel_tx,
                                            TunnelFrame::OpenErr {
                                                stream_id,
                                                message: msg,
                                            }
                                            .encode(),
                                        );
                                    }
                                    return;
                                }
                            };
                            let _ = tcp.set_nodelay(true);

                            let (stream_tx, mut stream_rx) =
                                mpsc::channel::<Vec<u8>>(TUNNEL_STREAM_QUEUE_FRAMES);
                            {
                                let mut guard = streams_map.lock().await;
                                if *conn_cancel.borrow() || *stream_cancel_rx.borrow() {
                                    drop(guard);
                                    let _ = remove_tunnel_slot_if_gen(
                                        &streams_map,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                    return;
                                }
                                match guard.get_mut(&stream_id) {
                                    Some(slot) if slot.generation == stream_gen => {
                                        slot.state = TunnelStreamState::Open { tx: stream_tx };
                                    }
                                    _ => return,
                                }
                            }

                            // 通过唯一 FIFO 控制通道发出 OpenOk（优先级高于 Data），严格保证 OpenOk 先于 Data 且与 Close 顺序一致
                            if !send_bin_control_or_cancel(
                                &ctrl_out,
                                &task_conn_cancel_tx,
                                TunnelFrame::OpenOk { stream_id }.encode(),
                            ) {
                                let _ = remove_tunnel_slot_if_gen(
                                    &streams_map,
                                    stream_id,
                                    stream_gen,
                                )
                                .await;
                                return;
                            }

                            let (mut tcp_read, mut tcp_write) = tcp.into_split();
                            let mut write_conn_cancel = conn_cancel.clone();
                            let mut write_stream_cancel = stream_cancel_rx.clone();
                            let write_task = tokio::spawn(async move {
                                loop {
                                    if *write_conn_cancel.borrow() || *write_stream_cancel.borrow()
                                    {
                                        let _ = tcp_write.shutdown().await;
                                        break;
                                    }
                                    tokio::select! {
                                        biased;
                                        _ = write_conn_cancel.changed() => {
                                            if *write_conn_cancel.borrow() {
                                                let _ = tcp_write.shutdown().await;
                                                break;
                                            }
                                        }
                                        _ = write_stream_cancel.changed() => {
                                            if *write_stream_cancel.borrow() {
                                                let _ = tcp_write.shutdown().await;
                                                break;
                                            }
                                        }
                                        chunk = stream_rx.recv() => {
                                            match chunk {
                                                Some(data) => {
                                                    if tcp_write.write_all(&data).await.is_err() {
                                                        break;
                                                    }
                                                }
                                                None => {
                                                    let _ = tcp_write.shutdown().await;
                                                    break;
                                                }
                                            }
                                        }
                                    }
                                }
                            });

                            let mut buf = vec![0u8; TUNNEL_MAX_CHUNK_BYTES];
                            let mut had_data_sent = false;
                            loop {
                                if *conn_cancel.borrow() || *stream_cancel_rx.borrow() {
                                    break;
                                }
                                tokio::select! {
                                    biased;
                                    _ = conn_cancel.changed() => {
                                        if *conn_cancel.borrow() {
                                            break;
                                        }
                                    }
                                    _ = stream_cancel_rx.changed() => {
                                        if *stream_cancel_rx.borrow() {
                                            break;
                                        }
                                    }
                                    n = tcp_read.read(&mut buf) => {
                                        match n {
                                            Ok(0) | Err(_) => break,
                                            Ok(len) => {
                                                let encoded = TunnelFrame::Data {
                                                    stream_id,
                                                    payload: buf[..len].to_vec(),
                                                }
                                                .encode();
                                                let sent = tokio::select! {
                                                    biased;
                                                    _ = conn_cancel.changed() => false,
                                                    _ = stream_cancel_rx.changed() => false,
                                                    r = bin_out.send(BinDataOutMsg::Data(encoded)) => r.is_ok(),
                                                };
                                                if !sent {
                                                    break;
                                                }
                                                had_data_sent = true;
                                            }
                                        }
                                    }
                                }
                            }

                            write_task.abort();
                            drop(tcp_read);

                            // 若本次正常读到 EOF 且曾发送过 Data，先通过 Barrier 等待数据队列冲刷完毕再发控制通道 Close，避免 Close 反超尾块 Data
                            if had_data_sent
                                && !*conn_cancel.borrow()
                                && !*stream_cancel_rx.borrow()
                            {
                                let (ack_tx, ack_rx) = oneshot::channel();
                                let queued = tokio::select! {
                                    biased;
                                    _ = conn_cancel.changed() => false,
                                    _ = stream_cancel_rx.changed() => false,
                                    r = bin_out.send(BinDataOutMsg::Barrier(ack_tx)) => r.is_ok(),
                                };
                                if queued {
                                    let _ = tokio::select! {
                                        biased;
                                        _ = conn_cancel.changed() => (),
                                        _ = stream_cancel_rx.changed() => (),
                                        _ = ack_rx => (),
                                    };
                                }
                            }

                            // 仅当本流正常结束（未被连接或客户端主动取消）且 generation 仍占据槽位时移除并通知对端 Close，防止误删/误关已复用的同 ID 新流
                            let was_cancelled =
                                *conn_cancel.borrow() || *stream_cancel_rx.borrow();
                            let removed_self = remove_tunnel_slot_if_gen(
                                &streams_map,
                                stream_id,
                                stream_gen,
                            )
                            .await;
                            if removed_self && !was_cancelled {
                                send_bin_control_or_cancel(
                                    &ctrl_out,
                                    &task_conn_cancel_tx,
                                    TunnelFrame::Close { stream_id }.encode(),
                                );
                            }
                        });
                    }
                    TunnelFrame::Data { stream_id, payload } => {
                        let target_opt = {
                            let guard = tunnel_streams.lock().await;
                            guard.get(&stream_id).and_then(|slot| match &slot.state {
                                TunnelStreamState::Open { tx } => {
                                    Some((slot.generation, tx.clone()))
                                }
                                TunnelStreamState::Connecting | TunnelStreamState::HalfClosed => {
                                    None
                                }
                            })
                        };
                        if let Some((stream_gen, tx)) = target_opt {
                            match tx.try_send(payload) {
                                Ok(()) => {}
                                Err(mpsc::error::TrySendError::Full(data)) => {
                                    // 单流背压满载时仅等待极短有界时长（200ms），超时立即驱逐该慢流以保护整条 WSS 的 RPC 与心跳
                                    let send_res = tokio::select! {
                                        biased;
                                        _ = kick_rx.changed() => Err(()),
                                        r = tokio::time::timeout(
                                            Duration::from_millis(TUNNEL_WRITE_BACKPRESSURE_TIMEOUT_MS),
                                            tx.send(data),
                                        ) => match r {
                                            Ok(Ok(())) => Ok(()),
                                            _ => Err(()),
                                        }
                                    };
                                    if send_res.is_err() {
                                        let removed = remove_tunnel_slot_if_gen(
                                            &tunnel_streams,
                                            stream_id,
                                            stream_gen,
                                        )
                                        .await;
                                        if removed
                                            && !send_bin_control_or_cancel(
                                                &ctrl_tx,
                                                &conn_cancel_tx,
                                                TunnelFrame::Close { stream_id }.encode(),
                                            )
                                        {
                                            break;
                                        }
                                    }
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => {
                                    let _ = remove_tunnel_slot_if_gen(
                                        &tunnel_streams,
                                        stream_id,
                                        stream_gen,
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    TunnelFrame::HalfClose { stream_id } => {
                        // 仅释放 write_task 的发送端（触发有序写完残余缓冲后对回环 TCP 调用 shutdown 发送 FIN），
                        // 不触发 cancel_tx，确保 tcp_read 继续流式回传远端慢速响应直至自然 EOF 发送 Close。
                        let mut guard = tunnel_streams.lock().await;
                        if let Some(slot) = guard.get_mut(&stream_id) {
                            if matches!(slot.state, TunnelStreamState::Open { .. }) {
                                slot.state = TunnelStreamState::HalfClosed;
                            }
                        }
                    }
                    TunnelFrame::Close { stream_id } => {
                        // 立即移除槽位并触发单流取消信号（无论处于 Connecting 还是 Open/HalfClosed 态，均立刻退出并释放 TCP socket）
                        let removed_slot = tunnel_streams.lock().await.remove(&stream_id);
                        if let Some(slot) = removed_slot {
                            let _ = slot.cancel_tx.send(true);
                        }
                    }
                    TunnelFrame::OpenOk { .. } | TunnelFrame::OpenErr { .. } => {}
                }
            }
            Message::Ping(data) => {
                let _ = high_tx.try_send(HighPriorityWsMsg::Pong(data.to_vec()));
            }
            Message::Pong(_) => {}
            Message::Close(_) => break,
            Message::Frame(_) => {}
        }
    }

    // 5. 断线立即注销在线态，随后中止转发/取消所有隧道并在有界超时内收尾子任务（杜绝挂死清理）
    shared.unregister_session(&device_id, conn_id);
    shared.emit_updated_event();

    let _ = conn_cancel_tx.send(true);
    {
        let mut guard = tunnel_streams.lock().await;
        for (_, slot) in guard.drain() {
            let _ = slot.cancel_tx.send(true);
        }
    }
    rpc_out_task.abort();
    drop(bridge_w);
    drop(high_tx);
    drop(ctrl_tx);
    drop(bin_tx);

    if tokio::time::timeout(
        Duration::from_secs(WS_DISCONNECT_CLEANUP_TIMEOUT_SECS),
        &mut serve_task,
    )
    .await
    .is_err()
    {
        serve_task.abort();
    }
    if tokio::time::timeout(
        Duration::from_secs(WS_DISCONNECT_CLEANUP_TIMEOUT_SECS),
        &mut ws_writer_task,
    )
    .await
    .is_err()
    {
        ws_writer_task.abort();
    }
}


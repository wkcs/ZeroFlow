use super::*;

/// 单次成功握手后的会话安装材料。
pub(super) struct EstablishedSession {
    protocol: u32,
    host_info: HostInfoDto,
    connected_addr: Option<String>,
    remote_binary_used: Option<String>,
    active: ActiveHostConnection,
    drop_rx: mpsc::Receiver<SessionDropEvent>,
}

/// 单机后台监督协程：负责建连、Ready 现场恢复、断线检测、致命错误停机与指数退避重连循环。
pub(super) async fn run_host_supervisor(
    mgr: Arc<HostManager>,
    slot: Arc<ManagedHostSlot>,
    epoch: u64,
) {
    let mut backoff_attempt: u32 = 0;

    loop {
        if slot.epoch.load(Ordering::SeqCst) != epoch {
            break;
        }

        // 每轮尝试均从存储加载最新配置（同步最新的端口转发规则、地址与配对凭据）
        let host = if let Some(fresh) = mgr.store.get(&slot.host_id) {
            slot.set_record(fresh.clone());
            fresh
        } else {
            slot.record_snapshot()
        };

        let establish_res = match host.kind {
            HostKind::Paired => establish_wss_session(&mgr, &slot, &host, epoch).await,
            HostKind::Ssh | HostKind::Wsl => {
                establish_ssh_wsl_session(&mgr, &slot, &host, epoch).await
            }
            HostKind::Local => Err(ConnectFailure::fatal(
                ERR_UNREACHABLE,
                "本机不支持建立远程连接",
            )),
        };

        if slot.epoch.load(Ordering::SeqCst) != epoch {
            if let Ok(est) = establish_res {
                est.active
                    .teardown_local("连接已取消")
                    .await;
            }
            break;
        }

        let failure_for_retry = match establish_res {
            Ok(mut established) => {
                // 校验线协议版本（主版本不兼容必须立即停在 Error，禁止循环重试）
                if established.protocol != PROTOCOL_VERSION {
                    let msg = if matches!(host.kind, HostKind::Ssh | HostKind::Wsl) {
                        format!(
                            "{ERR_PROTOCOL_MISMATCH}: 远端协议版本不兼容（远端 v{}，本地期望 v{PROTOCOL_VERSION}），请点击「一键升级」更新远端 zf",
                            established.protocol
                        )
                    } else {
                        format!(
                            "{ERR_PROTOCOL_MISMATCH}: 远端协议版本不兼容（远端 v{}，本地期望 v{PROTOCOL_VERSION}），请在被控端本机更新 ZeroFlow",
                            established.protocol
                        )
                    };
                    let _ = slot.update_status_if_epoch(&mgr.event_tx, epoch, |st| {
                        st.remote_protocol = Some(established.protocol);
                        st.remote_version = Some(established.host_info.zf_version.clone());
                        st.upgrade_available = matches!(host.kind, HostKind::Ssh | HostKind::Wsl);
                    });
                    established.active.teardown_local(&msg).await;
                    slot.push_log(&mgr.event_tx, format!("[ERROR] {msg}"));
                    transition_slot_to_fatal_error(
                        &mgr,
                        &slot,
                        epoch,
                        ERR_PROTOCOL_MISMATCH,
                        msg,
                    )
                    .await;
                    break;
                }

                // 在持锁状态下复核 epoch 后安装活跃连接，彻底杜绝 disconnect 并发竞态留下僵尸连接
                let out_tx = established.active.out_tx.clone();
                let pending = Arc::clone(&established.active.pending);
                let wss_bridge = established.active.wss_bridge.clone();
                let wss_control = established.active.wss_control.clone();
                let install_res = {
                    let mut guard = slot.active.lock().await;
                    if slot.epoch.load(Ordering::SeqCst) != epoch {
                        Err(established.active)
                    } else {
                        Ok(guard.replace(established.active))
                    }
                };
                match install_res {
                    Ok(Some(prev)) => prev.teardown_local("被新连接替代").await,
                    Ok(None) => {}
                    Err(stale) => {
                        stale.teardown_local("连接已取消").await;
                        break;
                    }
                }

                // Ready 后现场恢复：并发监听 drop_rx，一旦提前断线或收到 4401 TOKEN_REVOKED 立即中止初始化并不拉起端口转发
                let mut early_drop: Option<SessionDropEvent> = None;

                let daemon_status: Option<DaemonStatusDto> = tokio::select! {
                    biased;
                    maybe_drop = established.drop_rx.recv() => {
                        early_drop = Some(maybe_drop.unwrap_or_else(|| {
                            SessionDropEvent::retryable(
                                ERR_CONNECTION_CLOSED,
                                "初始化期间与远端主机的连接已断开",
                            )
                        }));
                        None
                    }
                    res = tokio::time::timeout(
                        Duration::from_secs(4),
                        mgr.send_rpc_on_channel(
                            &host.id,
                            &out_tx,
                            &pending,
                            "daemon_status",
                            serde_json::json!({}),
                        ),
                    ) => match res {
                        Ok(Ok(val)) => serde_json::from_value::<DaemonStatusDto>(val).ok(),
                        _ => None,
                    }
                };

                if early_drop.is_none() && slot.epoch.load(Ordering::SeqCst) == epoch {
                    if let Some(default_ws) = host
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
                        tokio::select! {
                            biased;
                            maybe_drop = established.drop_rx.recv() => {
                                early_drop = Some(maybe_drop.unwrap_or_else(|| {
                                    SessionDropEvent::retryable(
                                        ERR_CONNECTION_CLOSED,
                                        "初始化期间与远端主机的连接已断开",
                                    )
                                }));
                            }
                            _ = tokio::time::timeout(
                                Duration::from_secs(5),
                                mgr.send_rpc_on_channel(
                                    &host.id,
                                    &out_tx,
                                    &pending,
                                    "register_workspace",
                                    serde_json::json!({
                                        "name": ws_name,
                                        "root_path": default_ws,
                                    }),
                                ),
                            ) => {}
                        }
                    }
                }

                if early_drop.is_none() {
                    if let Ok(ev) = established.drop_rx.try_recv() {
                        early_drop = Some(ev);
                    }
                }

                // 仅在会话仍存活且纪元有效时恢复标记 `auto_restore == true` 的端口转发规则
                let has_auto_restore = host.port_forwards.iter().any(|r| r.auto_restore);
                if early_drop.is_none()
                    && has_auto_restore
                    && slot.epoch.load(Ordering::SeqCst) == epoch
                {
                    let target_opt = match host.kind {
                        HostKind::Paired => wss_bridge
                            .clone()
                            .map(|bridge| TunnelTarget::Wss { bridge }),
                        HostKind::Ssh => Some(TunnelTarget::Ssh {
                            host: host.clone(),
                            data_dir: mgr.data_dir.clone(),
                        }),
                        HostKind::Wsl | HostKind::Local => None,
                    };
                    if let Some(target) = target_opt {
                        let restored = tokio::select! {
                            biased;
                            maybe_drop = established.drop_rx.recv() => {
                                early_drop = Some(maybe_drop.unwrap_or_else(|| {
                                    SessionDropEvent::retryable(
                                        ERR_CONNECTION_CLOSED,
                                        "恢复端口转发期间与远端主机的连接已断开",
                                    )
                                }));
                                if slot.epoch.load(Ordering::SeqCst) == epoch {
                                    mgr.tunnels.stop_for_host(&host.id).await;
                                }
                                Vec::new()
                            }
                            list = mgr.tunnels.restore_for_host(&host.id, &host.port_forwards, target) => list,
                        };
                        if early_drop.is_none()
                            && slot.epoch.load(Ordering::SeqCst) == epoch
                            && !restored.is_empty()
                        {
                            slot.push_log(
                                &mgr.event_tx,
                                format!("[Tunnel] 已自动恢复 {} 条端口转发规则", restored.len()),
                            );
                            mgr.emit_port_forwards_updated(&host.id).await;
                        }
                    }
                }

                if slot.epoch.load(Ordering::SeqCst) != epoch {
                    teardown_slot_active_for_epoch(&slot, epoch, "连接已取消").await;
                    break;
                }

                if early_drop.is_none() {
                    if let Ok(ev) = established.drop_rx.try_recv() {
                        early_drop = Some(ev);
                    }
                }

                // 仅在确认会话存活后才写入 mark_connected / last_reachable_addr 并广播 Connected，避免虚报在线
                let drop_event = if let Some(early) = early_drop {
                    early
                } else {
                    let _ = mgr.store.mark_connected(&host.id);
                    if let Some(ref addr) = established.connected_addr {
                        let _ = mgr.store.update_last_reachable_addr(&host.id, addr);
                    }
                    backoff_attempt = 0;
                    let host_info = established.host_info;
                    let upgrade_available = is_upgrade_available(
                        Some(&host_info.zf_version),
                        env!("CARGO_PKG_VERSION"),
                    );
                    slot.push_log(
                        &mgr.event_tx,
                        format!(
                            "[Connected] 已连接 {}@{} ({}/{}), version={}, protocol={}",
                            host_info.username,
                            host_info.hostname,
                            host_info.os,
                            host_info.arch,
                            host_info.zf_version,
                            established.protocol
                        ),
                    );
                    let _ = slot.update_status_if_epoch(&mgr.event_tx, epoch, |st| {
                        st.phase = HostConnectionPhase::Connected;
                        st.message = format!("已连接 {}", host_info.hostname);
                        st.error_code = None;
                        st.recoverable = true;
                        st.attempt = 0;
                        st.next_retry_ms = None;
                        st.detected_os = Some(host_info.os.clone());
                        st.detected_arch = Some(host_info.arch.clone());
                        if let Some(ref used) = established.remote_binary_used {
                            st.remote_binary_used = Some(used.clone());
                        }
                        st.remote_protocol = Some(established.protocol);
                        st.remote_version = Some(host_info.zf_version.clone());
                        st.upgrade_available = upgrade_available;
                        st.host_info = Some(host_info);
                        st.daemon_status = daemon_status;
                    });

                    // 阻塞等待连接意外中断信号（读 EOF / WS Close / 4401 TOKEN_REVOKED / 连续 2 次心跳超时）
                    match established.drop_rx.recv().await {
                        Some(ev) => ev,
                        None => SessionDropEvent::retryable(
                            ERR_CONNECTION_CLOSED,
                            "与远端主机的连接已断开",
                        ),
                    }
                };

                // 复核 WSS 控制句柄上的权威吊销原因，防止并发断流掩盖 4401 TOKEN_REVOKED
                let drop_event = if let Some(ref ctrl) = wss_control {
                    if let Some(WssDisconnectReason::TokenRevoked(msg)) = ctrl.disconnect_reason() {
                        SessionDropEvent::fatal(ERR_TOKEN_REVOKED, msg)
                    } else {
                        drop_event
                    }
                } else {
                    drop_event
                };

                teardown_slot_active_for_epoch(
                    &slot,
                    epoch,
                    &format!("{ERR_HOST_OFFLINE}: {}", drop_event.message),
                )
                .await;

                if slot.epoch.load(Ordering::SeqCst) != epoch {
                    break;
                }

                if drop_event.fatal || is_fatal_error_code(drop_event.code) {
                    slot.push_log(&mgr.event_tx, format!("[ERROR] {}", drop_event.message));
                    transition_slot_to_fatal_error(
                        &mgr,
                        &slot,
                        epoch,
                        drop_event.code,
                        drop_event.message,
                    )
                    .await;
                    break;
                }

                slot.push_log(&mgr.event_tx, format!("[Disconnect] {}", drop_event.message));
                ConnectFailure::retryable(drop_event.code, drop_event.message)
            }
            Err(failure) => {
                if failure.fatal || is_fatal_error_code(failure.code) {
                    slot.push_log(&mgr.event_tx, format!("[ERROR] {}", failure.message));
                    transition_slot_to_fatal_error(
                        &mgr,
                        &slot,
                        epoch,
                        failure.code,
                        failure.message,
                    )
                    .await;
                    break;
                }
                slot.push_log(&mgr.event_tx, format!("[WARN] {}", failure.message));
                failure
            }
        };

        if slot.epoch.load(Ordering::SeqCst) != epoch {
            break;
        }

        // 进入指数退避重连状态：`1s -> 2s -> 4s -> 8s -> 15s -> 30s`（±20% 抖动）
        backoff_attempt = backoff_attempt.saturating_add(1);
        let delay_ms = compute_backoff_ms(backoff_attempt);
        let retry_secs = (delay_ms as f64) / 1000.0;
        let _ = slot.update_status_if_epoch(&mgr.event_tx, epoch, |st| {
            st.phase = HostConnectionPhase::Reconnecting;
            st.error_code = Some(failure_for_retry.code.to_string());
            st.recoverable = true;
            st.attempt = backoff_attempt;
            st.next_retry_ms = Some(delay_ms);
            st.daemon_status = None;
            st.message = format!(
                "{}（第 {} 次重连，{:.1}s 后重试）",
                failure_for_retry.message, backoff_attempt, retry_secs
            );
        });

        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
}

pub(super) async fn transition_slot_to_fatal_error(
    mgr: &HostManager,
    slot: &Arc<ManagedHostSlot>,
    epoch: u64,
    code: &str,
    message: String,
) {
    // 必须先校验 epoch 再停止端口转发，防止旧纪元致命回调误清已被新连接重建的隧道
    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return;
    }
    mgr.tunnels.stop_for_host(&slot.host_id).await;
    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return;
    }
    mgr.emit_port_forwards_updated(&slot.host_id).await;
    let _ = slot.update_status_if_epoch(&mgr.event_tx, epoch, |st| {
        st.phase = HostConnectionPhase::Error;
        st.error_code = Some(code.to_string());
        st.recoverable = false;
        st.attempt = 0;
        st.next_retry_ms = None;
        st.daemon_status = None;
        st.message = message;
    });
}

pub(super) async fn teardown_slot_active_for_epoch(slot: &Arc<ManagedHostSlot>, epoch: u64, reason: &str) {
    let taken = {
        let mut guard = slot.active.lock().await;
        if guard.as_ref().is_some_and(|a| a.epoch == epoch) {
            guard.take()
        } else {
            None
        }
    };
    if let Some(active) = taken {
        active.teardown_local(reason).await;
    }
}

/// 建立配对主机的 TLS 1.3 WSS 会话。
pub(super) async fn establish_wss_session(
    mgr: &Arc<HostManager>,
    slot: &Arc<ManagedHostSlot>,
    host: &HostRecord,
    epoch: u64,
) -> std::result::Result<EstablishedSession, ConnectFailure> {
    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Connecting;
        st.message = format!("正在建立 TLS 1.3 WSS 连接（{}）…", host.display_address());
        st.error_code = None;
        st.next_retry_ms = None;
    });
    slot.push_log(
        &mgr.event_tx,
        format!("[WSS] 开始连接配对主机 {}（{}）", host.name, host.display_address()),
    );

    let token = match mgr.store.get_paired_token(&host.id) {
        Ok(Some(t)) if !t.trim().is_empty() => t,
        Ok(_) => {
            return Err(ConnectFailure::fatal(
                ERR_AUTH_FAILED,
                format!(
                    "{ERR_AUTH_FAILED}: 密钥保险箱中未找到主机 `{}` 的设备令牌，请重新配对",
                    host.name
                ),
            ));
        }
        Err(e) => {
            return Err(ConnectFailure::fatal(
                ERR_AUTH_FAILED,
                format!("{ERR_AUTH_FAILED}: 解密设备令牌失败：{e}"),
            ));
        }
    };

    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return Err(ConnectFailure::retryable(ERR_CONNECTION_CLOSED, "连接已取消"));
    }

    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Attaching;
        st.message = format!("正在执行 WSS 设备认证与协议握手（{}）…", host.display_address());
    });

    let session: WssSessionHandle = match connect_wss_session(host, &token).await {
        Ok(s) => s,
        Err(err) => {
            let text = err.to_string();
            let (code, fatal) = classify_error_code(&text);
            return Err(ConnectFailure {
                code,
                message: text,
                fatal,
            });
        }
    };

    let protocol = session.protocol;
    let host_info = session.host_info.clone();
    let connected_addr = session.connected_addr.clone();
    let (text_tx, mut text_rx, tunnel_bridge, control) = session.split();

    let out_tx = OutboundChannel::Wss(text_tx);
    let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let (drop_tx, drop_rx) = mpsc::channel::<SessionDropEvent>(4);

    // WSS 文本读协程：分发 RPC 响应、事件流与心跳 Pong，同时精准捕获 4401 TOKEN_REVOKED
    let reader_mgr = Arc::clone(mgr);
    let reader_slot = Arc::clone(slot);
    let reader_out = out_tx.clone();
    let reader_pending = Arc::clone(&pending);
    let reader_pongs = Arc::clone(&pongs);
    let reader_control = control.clone();
    let reader_drop_tx = drop_tx.clone();
    let reader_task = tokio::spawn(async move {
        loop {
            match text_rx.recv().await {
                Ok(Some(msg)) => {
                    dispatch_inbound_wire_message(
                        &reader_mgr,
                        &reader_slot,
                        &reader_out,
                        &reader_pending,
                        &reader_pongs,
                        msg,
                    )
                    .await;
                }
                Ok(None) => {
                    let (fail_msg, drop_ev) = match reader_control.disconnect_reason() {
                        Some(WssDisconnectReason::ClientClosed) => (
                            format!("{ERR_HOST_OFFLINE}: 本地已主动关闭 WSS 连接"),
                            None,
                        ),
                        Some(WssDisconnectReason::TokenRevoked(m)) => (
                            format!("{ERR_HOST_OFFLINE}: {m}"),
                            Some(SessionDropEvent::fatal(ERR_TOKEN_REVOKED, m)),
                        ),
                        Some(other) => {
                            let text = other.to_string();
                            (
                                format!("{ERR_HOST_OFFLINE}: {text}"),
                                Some(SessionDropEvent::retryable(ERR_CONNECTION_CLOSED, text)),
                            )
                        }
                        None => (
                            format!("{ERR_HOST_OFFLINE}: 远端 WSS 会话已关闭"),
                            Some(SessionDropEvent::retryable(
                                ERR_CONNECTION_CLOSED,
                                "远端 WSS 会话已关闭",
                            )),
                        ),
                    };
                    fail_all_pending(&reader_pending, &reader_pongs, &fail_msg).await;
                    if let Some(ev) = drop_ev {
                        let _ = reader_drop_tx.send(ev).await;
                    }
                    break;
                }
                Err(err) => {
                    let text = err.to_string();
                    let ev = match reader_control.disconnect_reason() {
                        Some(WssDisconnectReason::TokenRevoked(m)) => {
                            SessionDropEvent::fatal(ERR_TOKEN_REVOKED, m)
                        }
                        _ => {
                            let (code, fatal) = classify_error_code(&text);
                            if fatal {
                                SessionDropEvent::fatal(code, text)
                            } else {
                                SessionDropEvent::retryable(code, text)
                            }
                        }
                    };
                    let fail_msg = format!("{ERR_HOST_OFFLINE}: {}", ev.message);
                    fail_all_pending(&reader_pending, &reader_pongs, &fail_msg).await;
                    let _ = reader_drop_tx.send(ev).await;
                    break;
                }
            }
        }
    });

    let heartbeat_task = spawn_heartbeat_task(
        Arc::clone(mgr),
        Arc::clone(slot),
        epoch,
        out_tx.clone(),
        Arc::clone(&pongs),
        drop_tx,
    );

    Ok(EstablishedSession {
        protocol,
        host_info,
        connected_addr: Some(connected_addr),
        remote_binary_used: None,
        active: ActiveHostConnection {
            epoch,
            out_tx,
            pending,
            pongs,
            wss_bridge: Some(tunnel_bridge),
            wss_control: Some(control),
            ssh_child: None,
            tasks: vec![reader_task, heartbeat_task],
        },
        drop_rx,
    })
}

/// 远端二进制部署模式：区分初次安装与显式「一键升级」，共享同一四级安全部署管线。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RemoteDeployMode {
    InitialInstall,
    Upgrade,
}

/// 将 `probe_remote` 探测到的平台、版本与协议兼容性元数据写入主机状态快照，
/// 确保 `PROTOCOL_MISMATCH` 停机后前端能准确展示远端协议版本与「一键升级」入口。
pub(super) fn apply_probe_metadata_to_status(
    st: &mut HostStatusSnapshot,
    host_kind: HostKind,
    probe: &ProbeOutcome,
    expected_cache: &Path,
    has_local_sources: bool,
) {
    let can_auto_rustup =
        probe.has_curl && probe.has_tar && has_local_sources && !probe.has_cargo;
    st.detected_os = Some(probe.os.clone());
    st.detected_arch = Some(probe.arch.clone());
    st.checked_paths = probe.checked_paths.clone();
    st.expected_local_binary_path = Some(expected_cache.display().to_string());
    st.remote_has_cargo = probe.has_cargo;
    st.remote_has_curl = probe.has_curl;
    st.can_auto_install_rust = can_auto_rustup;
    st.remote_binary_used = probe.zf_binary.clone();
    st.remote_protocol = probe.zf_protocol;
    st.remote_version = probe.zf_version.clone();
    st.upgrade_available = if probe.zf_binary.is_some()
        && matches!(host_kind, HostKind::Ssh | HostKind::Wsl)
    {
        !is_probe_protocol_compatible(probe)
            || is_upgrade_available(probe.zf_version.as_deref(), env!("CARGO_PKG_VERSION"))
    } else {
        false
    };
}

/// 判断二进制部署校验错误是否属于“候选二进制本身不兼容/已过期”（可跳过过期自动缓存并尝试后续部署源），
/// 与 SSH 网络断连、认证失败或磁盘权限错误严格区分。
pub(super) fn is_binary_incompatibility_error(err_msg: &str) -> bool {
    err_msg.contains(ERR_PROTOCOL_MISMATCH)
        || err_msg.contains("serve --info 失败")
        || err_msg.contains("serve --info 缺少 protocol")
        || err_msg.contains("Exec format error")
}

/// 当 `upgrade_remote` 在重启远端守护进程前失败时恢复槽位状态：
/// - 若主机原先已在线且连接仍在，恢复 `Connected` 避免误报掉线；
/// - 若主机原先处于 `PROTOCOL_MISMATCH` 或其他错误态，恢复为 `Error` 并保留协议不兼容元数据与 `upgrade_available`，
///   防止状态卡死在 `Deploying` 或隐藏「一键升级」重试入口。
pub(super) fn restore_status_after_upgrade_failure(
    st: &mut HostStatusSnapshot,
    prev: &HostStatusSnapshot,
    still_connected: bool,
    err_msg: &str,
) {
    if prev.phase == HostConnectionPhase::Connected && still_connected {
        st.phase = HostConnectionPhase::Connected;
        st.message = prev.message.clone();
        st.error_code = None;
        st.recoverable = true;
        st.upgrade_available = prev.upgrade_available;
        st.remote_protocol = prev.remote_protocol;
        st.remote_version = prev.remote_version.clone();
        st.daemon_status = prev.daemon_status.clone();
        return;
    }
    st.phase = HostConnectionPhase::Error;
    st.recoverable = false;
    st.attempt = 0;
    st.next_retry_ms = None;
    st.daemon_status = None;
    if prev.error_code.as_deref() == Some(ERR_PROTOCOL_MISMATCH) {
        st.error_code = Some(ERR_PROTOCOL_MISMATCH.to_string());
        st.upgrade_available = true;
        st.remote_protocol = prev.remote_protocol;
        st.remote_version = prev.remote_version.clone();
        st.message = format!("{ERR_PROTOCOL_MISMATCH}: 一键升级未完成（{err_msg}）");
    } else {
        st.error_code = Some(ERR_DEPLOY_FAILED.to_string());
        st.message = err_msg.to_string();
    }
}

/// 统一四级远端 `zf` 部署/升级流水线（供首次自动部署与「一键升级」共同复用）：
/// 1. 本机预编译候选二进制（若自动缓存目录中的产物是旧版 v1，则自动清理并继续后续层级）；
/// 2. `ZEROFLOW_REMOTE_DOWNLOAD_URL` HTTPS 下载并缓存；
/// 3. 主机自定义 `bootstrap_command` 并复检协议 v2；
/// 4. 本机源码树无头打包同步编译（或在 Windows 连接无 cargo 的 Linux SSH 时借用本机 WSL 编译）。
pub(super) async fn deploy_remote_binary_pipeline(
    mgr: &Arc<HostManager>,
    slot: &Arc<ManagedHostSlot>,
    host: &HostRecord,
    probe: &mut ProbeOutcome,
    mode: RemoteDeployMode,
    update_deploying_phase: bool,
    log_cb: &LogCallback,
) -> std::result::Result<String, ConnectFailure> {
    let expected_cache = expected_local_binary_path(&mgr.data_dir, &probe.os, &probe.arch);
    let local_sources = resolve_local_source_roots();
    let action_label = match mode {
        RemoteDeployMode::InitialInstall => "自动部署",
        RemoteDeployMode::Upgrade => "一键升级",
    };
    let missing_err_code = match mode {
        RemoteDeployMode::InitialInstall => ERR_SERVER_BINARY_MISSING,
        RemoteDeployMode::Upgrade => ERR_DEPLOY_FAILED,
    };

    let set_deploying = |msg: String| {
        if update_deploying_phase {
            let _ = slot.update_status(&mgr.event_tx, |st| {
                st.phase = HostConnectionPhase::Deploying;
                st.message = msg;
            });
        }
    };

    // 第 1 级：本机预编译候选二进制（显式指定 / 本机缓存 / 随包分发 / 开发态交叉编译产物）
    let candidates = find_local_server_binary_candidates(host, &mgr.data_dir, &probe.os, &probe.arch);
    for cand in candidates {
        set_deploying(format!(
            "正在上传预编译 zf 并校验协议 v{PROTOCOL_VERSION}（{}）…",
            cand.path.display()
        ));
        match deployer::upgrade_remote_binary_atomic(host, &mgr.data_dir, &cand.path, log_cb).await
        {
            Ok(deployed) => return Ok(deployed),
            Err(err) => {
                let err_text = err.to_string();
                if cand.explicit {
                    return Err(ConnectFailure::fatal(
                        ERR_DEPLOY_FAILED,
                        format!(
                            "指定的本地二进制 {} 无法用于{action_label}：{err_text}",
                            cand.path.display()
                        ),
                    ));
                }
                if is_binary_incompatibility_error(&err_text) {
                    if cand.is_auto_cache {
                        log_cb(format!(
                            "[{action_label}] 本机缓存二进制 {} 不支持常驻附着协议 v{PROTOCOL_VERSION}，已移除过期缓存并尝试下一升级源",
                            cand.path.display()
                        ));
                        let _ = std::fs::remove_file(&cand.path);
                    } else {
                        log_cb(format!(
                            "[{action_label}] 跳过不兼容协议 v{PROTOCOL_VERSION} 的本机候选二进制 {}：{err_text}",
                            cand.path.display()
                        ));
                    }
                    continue;
                }
                return Err(ConnectFailure::fatal(
                    ERR_DEPLOY_FAILED,
                    format!("{action_label}远端 zf 失败：{err_text}"),
                ));
            }
        }
    }

    // 第 2 级：环境变量指定的 HTTPS 下载模板
    if let Some(url_tpl) = std::env::var("ZEROFLOW_REMOTE_DOWNLOAD_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        set_deploying(match mode {
            RemoteDeployMode::InitialInstall => "远端未检测到 zf，正在自动下载预编译二进制…".into(),
            RemoteDeployMode::Upgrade => "正在从预设地址下载新版 zf 并原子替换…".into(),
        });
        let installed = deployer::download_binary_from_url_on_remote(
            host,
            &mgr.data_dir,
            &url_tpl,
            &probe.os,
            &probe.arch,
            log_cb,
        )
        .await
        .map_err(|e| ConnectFailure::fatal(ERR_DEPLOY_FAILED, format!("自动下载远端 zf 失败：{e}")))?;
        let _ = deployer::pull_binary_to_local_cache(
            host,
            &mgr.data_dir,
            &installed,
            &probe.os,
            &probe.arch,
            log_cb,
        )
        .await;
        return Ok(installed);
    }

    // 第 3 级：主机自定义初始化/安装命令
    if let Some(boot_cmd) = host
        .bootstrap_command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        set_deploying("正在远端执行自定义初始化命令…".to_string());
        slot.push_log(&mgr.event_tx, format!("[Bootstrap] 执行：{boot_cmd}"));
        let logs = deployer::run_remote_bootstrap_command(host, &mgr.data_dir, boot_cmd)
            .await
            .map_err(|e| ConnectFailure::fatal(ERR_BOOTSTRAP_FAILED, e.to_string()))?;
        for l in logs {
            slot.push_log(&mgr.event_tx, l);
        }
        *probe = probe_remote(host, &mgr.data_dir).await.map_err(|e| {
            ConnectFailure::fatal(missing_err_code, format!("初始化后复检远端失败：{e}"))
        })?;
        let _ = slot.update_status(&mgr.event_tx, |st| {
            apply_probe_metadata_to_status(
                st,
                host.kind,
                probe,
                &expected_cache,
                local_sources.is_some(),
            );
        });
        let bin = probe.zf_binary.clone().ok_or_else(|| {
            ConnectFailure::fatal(
                missing_err_code,
                "初始化命令执行完成，但仍未检测到支持 `zf serve` 的二进制",
            )
        })?;
        if !is_probe_protocol_compatible(probe) {
            return Err(ConnectFailure::fatal(
                ERR_PROTOCOL_MISMATCH,
                format!(
                    "{ERR_PROTOCOL_MISMATCH}: 初始化命令安装的 zf（version={}, protocol={}, supports_attach={}）不支持常驻附着协议 v{}",
                    probe.zf_version.as_deref().unwrap_or("未知"),
                    probe.zf_protocol.unwrap_or(0),
                    probe.supports_attach,
                    PROTOCOL_VERSION
                ),
            ));
        }
        return Ok(bin);
    }

    // 第 4 级：本机源码树无头打包并在远端（或本机 WSL）编译升级
    if let Some((ref zf_root, ref zpf_root)) = local_sources {
        let allow_rustup = slot.allow_rustup_install.load(Ordering::SeqCst);
        if probe.has_tar && (probe.has_cargo || (allow_rustup && probe.has_curl)) {
            let msg = match (mode, probe.has_cargo) {
                (RemoteDeployMode::Upgrade, true) => format!(
                    "正在同步源码并在远端 ({}/{}) 编译升级 zf…",
                    probe.os, probe.arch
                ),
                (RemoteDeployMode::Upgrade, false) => format!(
                    "正在为远端 ({}/{}) 自动安装 Rust 工具链并编译升级 zf…",
                    probe.os, probe.arch
                ),
                (RemoteDeployMode::InitialInstall, true) => format!(
                    "远端 ({}/{}) 未安装 zf，正在自动同步源码并编译安装…",
                    probe.os, probe.arch
                ),
                (RemoteDeployMode::InitialInstall, false) => format!(
                    "正在为远端 ({}/{}) 自动安装 Rust 工具链并编译部署 zf…",
                    probe.os, probe.arch
                ),
            };
            set_deploying(msg);
            let installed = deployer::sync_and_build_on_remote(
                host,
                &mgr.data_dir,
                zf_root,
                zpf_root,
                allow_rustup && !probe.has_cargo,
                log_cb,
            )
            .await
            .map_err(|e| {
                ConnectFailure::fatal(
                    ERR_DEPLOY_FAILED,
                    format!("自动编译{action_label}远端 zf 失败：{e}"),
                )
            })?;
            let _ = deployer::pull_binary_to_local_cache(
                host,
                &mgr.data_dir,
                &installed,
                &probe.os,
                &probe.arch,
                log_cb,
            )
            .await;
            return Ok(installed);
        }
        if host.kind == HostKind::Ssh && probe.os == "linux" && cfg!(windows) {
            set_deploying(format!(
                "远端 SSH ({}/{}) 缺少 cargo，正在检查能否借用本机 WSL 自动构建并上传 zf…",
                probe.os, probe.arch
            ));
            if let Some(cached_bin) = deployer::try_build_via_local_wsl_for_linux_ssh(
                &mgr.data_dir,
                &probe.os,
                &probe.arch,
                zf_root,
                zpf_root,
                log_cb,
            )
            .await
            {
                return deployer::upgrade_remote_binary_atomic(
                    host,
                    &mgr.data_dir,
                    &cached_bin,
                    log_cb,
                )
                .await
                .map_err(|e| {
                    ConnectFailure::fatal(
                        ERR_DEPLOY_FAILED,
                        format!("上传 WSL 构建的 zf 失败：{e}"),
                    )
                });
            }
            return Err(ConnectFailure::fatal(
                missing_err_code,
                format!(
                    "远端主机（{}/{}）缺少 cargo 工具链且未找到可借用的本机 WSL 环境，请将适配该平台的预编译 zf 放置于 {}",
                    probe.os,
                    probe.arch,
                    expected_cache.display()
                ),
            ));
        }
        return Err(ConnectFailure::fatal(
            missing_err_code,
            format!(
                "远端主机（{}/{}）缺少 {} 工具链，无法自动源码编译，请将预编译 zf 放置于 {}",
                probe.os,
                probe.arch,
                if !probe.has_cargo { "cargo" } else { "tar" },
                expected_cache.display()
            ),
        ));
    }

    Err(ConnectFailure::fatal(
        missing_err_code,
        match mode {
            RemoteDeployMode::InitialInstall => format!(
                "远端主机（{}/{}）尚未安装支持 `zf serve` 的二进制，且本机缓存目录 `{}` 中无对应平台产物",
                probe.os,
                probe.arch,
                expected_cache.display()
            ),
            RemoteDeployMode::Upgrade => format!(
                "本机未找到适配 {}/{} 的协议 v{PROTOCOL_VERSION} 预编译 zf 二进制，请放置于 {} 或配置下载/初始化命令",
                probe.os,
                probe.arch,
                expected_cache.display()
            ),
        },
    ))
}

/// 建立 SSH / WSL 远端会话（探活 → 四级自动部署 → `zf serve --attach` 附着 → Ready 握手）。
pub(super) async fn establish_ssh_wsl_session(
    mgr: &Arc<HostManager>,
    slot: &Arc<ManagedHostSlot>,
    host: &HostRecord,
    epoch: u64,
) -> std::result::Result<EstablishedSession, ConnectFailure> {
    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Probing;
        st.message = format!("正在探测远端环境（{}）…", host.display_address());
        st.error_code = None;
        st.next_retry_ms = None;
    });
    slot.push_log(
        &mgr.event_tx,
        format!(
            "[Remote] 开始连接 {:?} 主机：{}",
            host.kind,
            host.display_address()
        ),
    );

    // 1. 探测远端 OS/Arch 与已安装的 `zf`
    let mut probe = match probe_remote(host, &mgr.data_dir).await {
        Ok(p) => p,
        Err(e) => {
            let text = e.to_string();
            let (code, fatal) = classify_error_code(&text);
            return Err(ConnectFailure {
                code,
                message: text,
                fatal,
            });
        }
    };

    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return Err(ConnectFailure::retryable(ERR_CONNECTION_CLOSED, "连接已取消"));
    }

    for line in &probe.raw_logs {
        slot.push_log(&mgr.event_tx, line.clone());
    }
    slot.push_log(
        &mgr.event_tx,
        format!(
            "[Probe] 远端主机：{}@{} ({}/{}) HOME={}",
            probe.username, probe.hostname, probe.os, probe.arch, probe.home_dir
        ),
    );

    let expected_cache = expected_local_binary_path(&mgr.data_dir, &probe.os, &probe.arch);
    let local_sources = resolve_local_source_roots();

    let _ = slot.update_status(&mgr.event_tx, |st| {
        apply_probe_metadata_to_status(
            st,
            host.kind,
            &probe,
            &expected_cache,
            local_sources.is_some(),
        );
    });

    let log_cb = mgr.make_slot_log_callback(slot);

    // 2. 定位或四级自动部署远端 `zf`
    let remote_zf_bin = if let Some(bin) = probe.zf_binary.clone() {
        slot.push_log(
            &mgr.event_tx,
            format!(
                "[Probe] 发现远端 zf：{bin}（version={}, protocol={}, attach={}）",
                probe.zf_version.as_deref().unwrap_or("未知"),
                probe.zf_protocol.unwrap_or(0),
                probe.supports_attach
            ),
        );
        if !is_probe_protocol_compatible(&probe) {
            return Err(ConnectFailure::fatal(
                ERR_PROTOCOL_MISMATCH,
                format!(
                    "{ERR_PROTOCOL_MISMATCH}: 远端 zf（version={}, protocol={}, supports_attach={}）不支持常驻附着协议 v{}，请点击「一键升级」更新远端 zf",
                    probe.zf_version.as_deref().unwrap_or("未知"),
                    probe.zf_protocol.unwrap_or(0),
                    probe.supports_attach,
                    PROTOCOL_VERSION
                ),
            ));
        }
        bin
    } else {
        deploy_remote_binary_pipeline(
            mgr,
            slot,
            host,
            &mut probe,
            RemoteDeployMode::InitialInstall,
            true,
            &log_cb,
        )
        .await?
    };

    if slot.epoch.load(Ordering::SeqCst) != epoch {
        return Err(ConnectFailure::retryable(ERR_CONNECTION_CLOSED, "连接已取消"));
    }

    // 3. 拉起远端 `zf serve --attach`（仅附着至常驻守护进程，断连不终止远端服务）
    let _ = slot.update_status(&mgr.event_tx, |st| {
        st.phase = HostConnectionPhase::Attaching;
        st.remote_binary_used = Some(remote_zf_bin.clone());
        st.message = format!("正在附着远端 ZeroFlow 守护进程（{remote_zf_bin}）…");
    });
    slot.push_log(
        &mgr.event_tx,
        format!("[Attach] 启动附着通道：{remote_zf_bin} serve --attach"),
    );

    let mut child = spawn_remote_attach(host, &mgr.data_dir, &remote_zf_bin)
        .map_err(|e| ConnectFailure::retryable(ERR_UNREACHABLE, e.to_string()))?;

    let mut child_stdin = child
        .stdin
        .take()
        .ok_or_else(|| ConnectFailure::retryable(ERR_HANDSHAKE_FAILED, "无法获取远端进程 stdin"))?;
    let child_stdout = child
        .stdout
        .take()
        .ok_or_else(|| ConnectFailure::retryable(ERR_HANDSHAKE_FAILED, "无法获取远端进程 stdout"))?;
    let child_stderr = child.stderr.take();

    let stderr_slot = Arc::clone(slot);
    let stderr_event_tx = mgr.event_tx.clone();
    let stderr_task = AbortOnDropHandle::new(tokio::spawn(async move {
        if let Some(stderr) = child_stderr {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if stderr_slot.epoch.load(Ordering::SeqCst) != epoch {
                            break;
                        }
                        let t = line.trim();
                        if !t.is_empty() {
                            stderr_slot.push_log(&stderr_event_tx, format!("[remote] {t}"));
                        }
                    }
                }
            }
        }
    }));

    // 4. 等待 `WireMessage::Ready` 握手帧（自动忽略 shell banner / MOTD 非协议行）
    let mut stdout_reader = BufReader::new(child_stdout);
    let ready_res = tokio::time::timeout(Duration::from_secs(ATTACH_READY_TIMEOUT_SECS), async {
        let mut line = String::new();
        loop {
            line.clear();
            let n = stdout_reader.read_line(&mut line).await?;
            if n == 0 {
                bail!("远端 `zf serve --attach` 在完成握手前已退出");
            }
            if let Some(parsed) = decode_wire_frame(&line) {
                match parsed {
                    Ok(WireMessage::Ready { protocol, host }) => return Ok((protocol, host)),
                    Ok(other) => {
                        slot.push_log(&mgr.event_tx, format!("[handshake] 收到非预期帧: {other:?}"));
                    }
                    Err(e) => {
                        slot.push_log(&mgr.event_tx, format!("[handshake] 协议帧解析失败: {e}"));
                    }
                }
            } else {
                let t = line.trim();
                if !t.is_empty() {
                    slot.push_log(&mgr.event_tx, format!("[shell] {t}"));
                }
            }
        }
    })
    .await;

    let (protocol, host_info) = match ready_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => {
            let _ = child.kill().await;
            drop(stderr_task);
            return Err(ConnectFailure::retryable(ERR_HANDSHAKE_FAILED, e.to_string()));
        }
        Err(_) => {
            let _ = child.kill().await;
            drop(stderr_task);
            return Err(ConnectFailure::retryable(
                ERR_HANDSHAKE_TIMEOUT,
                format!("等待远端 ZeroFlow 服务就绪握手超时（{ATTACH_READY_TIMEOUT_SECS}s）"),
            ));
        }
    };

    // 5. 启动读写与心跳协程
    let stderr_handle = stderr_task.into_inner();
    let (stdio_tx, mut stdio_rx) = mpsc::channel::<WireMessage>(256);
    let out_tx = OutboundChannel::Stdio(stdio_tx);
    let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let child_arc = Arc::new(AsyncMutex::new(Some(child)));
    let (drop_tx, drop_rx) = mpsc::channel::<SessionDropEvent>(4);

    let writer_drop_tx = drop_tx.clone();
    let writer_task = tokio::spawn(async move {
        while let Some(msg) = stdio_rx.recv().await {
            if let Ok(frame) = encode_wire_frame(&msg) {
                if child_stdin.write_all(&frame).await.is_err()
                    || child_stdin.flush().await.is_err()
                {
                    let _ = writer_drop_tx
                        .send(SessionDropEvent::retryable(
                            ERR_CONNECTION_CLOSED,
                            "写入远端 SSH/WSL 附着管道失败，连接已中断",
                        ))
                        .await;
                    break;
                }
            }
        }
    });

    let reader_mgr = Arc::clone(mgr);
    let reader_slot = Arc::clone(slot);
    let reader_out = out_tx.clone();
    let reader_pending = Arc::clone(&pending);
    let reader_pongs = Arc::clone(&pongs);
    let reader_drop_tx = drop_tx.clone();
    let reader_task = tokio::spawn(async move {
        let mut line = String::new();
        loop {
            line.clear();
            match stdout_reader.read_line(&mut line).await {
                Ok(0) => {
                    let reason = "与远端 SSH/WSL 主机的附着连接已断开（EOF）";
                    fail_all_pending(
                        &reader_pending,
                        &reader_pongs,
                        &format!("{ERR_HOST_OFFLINE}: {reason}"),
                    )
                    .await;
                    let _ = reader_drop_tx
                        .send(SessionDropEvent::retryable(ERR_CONNECTION_CLOSED, reason))
                        .await;
                    break;
                }
                Err(e) => {
                    let reason = format!("读取远端 SSH/WSL 附着流失败：{e}");
                    fail_all_pending(
                        &reader_pending,
                        &reader_pongs,
                        &format!("{ERR_HOST_OFFLINE}: {reason}"),
                    )
                    .await;
                    let _ = reader_drop_tx
                        .send(SessionDropEvent::retryable(ERR_CONNECTION_CLOSED, reason))
                        .await;
                    break;
                }
                Ok(_) => match decode_wire_frame(&line) {
                    Some(Ok(msg)) => {
                        dispatch_inbound_wire_message(
                            &reader_mgr,
                            &reader_slot,
                            &reader_out,
                            &reader_pending,
                            &reader_pongs,
                            msg,
                        )
                        .await;
                    }
                    Some(Err(e)) => {
                        reader_slot.push_log(&reader_mgr.event_tx, format!("[rpc] 帧解析异常: {e}"));
                    }
                    None => {
                        let t = line.trim();
                        if !t.is_empty() {
                            reader_slot
                                .push_log(&reader_mgr.event_tx, format!("[remote stdout] {t}"));
                        }
                    }
                },
            }
        }
    });

    let heartbeat_task = spawn_heartbeat_task(
        Arc::clone(mgr),
        Arc::clone(slot),
        epoch,
        out_tx.clone(),
        Arc::clone(&pongs),
        drop_tx,
    );

    Ok(EstablishedSession {
        protocol,
        host_info,
        connected_addr: None,
        remote_binary_used: Some(remote_zf_bin),
        active: ActiveHostConnection {
            epoch,
            out_tx,
            pending,
            pongs,
            wss_bridge: None,
            wss_control: None,
            ssh_child: Some(child_arc),
            tasks: vec![writer_task, reader_task, stderr_handle, heartbeat_task],
        },
        drop_rx,
    })
}

/// 统一分发来自 SSH/WSL 或 WSS 的入站 `WireMessage`。
pub(super) async fn dispatch_inbound_wire_message(
    mgr: &Arc<HostManager>,
    slot: &Arc<ManagedHostSlot>,
    out_tx: &OutboundChannel,
    pending: &PendingMap,
    pongs: &PongMap,
    msg: WireMessage,
) {
    match msg {
        WireMessage::Response {
            id,
            ok,
            result,
            error,
        } => {
            if let Some(tx) = pending.lock().await.remove(&id) {
                let res = if ok {
                    Ok(result.unwrap_or(serde_json::Value::Null))
                } else {
                    Err(error.unwrap_or_else(|| "远端 RPC 执行失败".to_string()))
                };
                let _ = tx.send(res);
            }
        }
        WireMessage::Event { event, payload } => {
            let _ = mgr.event_tx.send(HostEventEnvelope {
                host_id: slot.host_id.clone(),
                event,
                payload,
            });
        }
        WireMessage::Pong { id } => {
            if let Some(tx) = pongs.lock().await.remove(&id) {
                let _ = tx.send(());
            }
        }
        WireMessage::Ping { id } => {
            let tx_c = out_tx.clone();
            tokio::spawn(async move {
                let _ = tx_c.send(WireMessage::Pong { id }).await;
            });
        }
        WireMessage::Ready { .. } | WireMessage::Request { .. } => {}
    }
}

/// 周期心跳任务：每 15 秒发送 `WireMessage::Ping`，单次 10 秒超时，连续 2 次超时触发断线重连。
pub(super) fn spawn_heartbeat_task(
    mgr: Arc<HostManager>,
    slot: Arc<ManagedHostSlot>,
    epoch: u64,
    out_tx: OutboundChannel,
    pongs: PongMap,
    drop_tx: mpsc::Sender<SessionDropEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(HEARTBEAT_INTERVAL_SECS));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // 消费首次立即触发的 tick，从 15 秒后开始首次探活
        interval.tick().await;
        let mut consecutive_misses: u32 = 0;

        loop {
            interval.tick().await;
            if slot.epoch.load(Ordering::SeqCst) != epoch {
                break;
            }
            let ping_id = mgr.next_rpc_id.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            pongs.lock().await.insert(ping_id, tx);

            if out_tx.send(WireMessage::Ping { id: ping_id }).await.is_err() {
                pongs.lock().await.remove(&ping_id);
                break;
            }

            match tokio::time::timeout(Duration::from_secs(HEARTBEAT_TIMEOUT_SECS), rx).await {
                Ok(Ok(())) => {
                    consecutive_misses = 0;
                }
                Ok(Err(_)) => {
                    // 会话已主动关闭或正在清理
                    break;
                }
                Err(_) => {
                    pongs.lock().await.remove(&ping_id);
                    consecutive_misses += 1;
                    slot.push_log(
                        &mgr.event_tx,
                        format!(
                            "[Heartbeat] 远端心跳响应超时（{consecutive_misses}/{HEARTBEAT_MAX_MISSED}）"
                        ),
                    );
                    if consecutive_misses >= HEARTBEAT_MAX_MISSED {
                        let _ = drop_tx
                            .send(SessionDropEvent::retryable(
                                ERR_HEARTBEAT_TIMEOUT,
                                format!(
                                    "{ERR_HEARTBEAT_TIMEOUT}: 远端心跳连续 {HEARTBEAT_MAX_MISSED} 次超时（每次 {HEARTBEAT_TIMEOUT_SECS}s），即将自动重连"
                                ),
                            ))
                            .await;
                        break;
                    }
                }
            }
        }
    })
}


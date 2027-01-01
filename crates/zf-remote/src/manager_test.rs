use super::*;

#[test]
fn backoff_schedule_and_jitter_stay_within_bounds() {
    let expected_bases = [
        (0, 1_000),
        (1, 1_000),
        (2, 2_000),
        (3, 4_000),
        (4, 8_000),
        (5, 15_000),
        (6, 30_000),
        (7, 30_000),
        (99, 30_000),
    ];

    for (attempt, base) in expected_bases {
        assert_eq!(base_backoff_ms(attempt), base, "attempt={attempt}");
        assert_eq!(
            compute_backoff_ms_with_jitter(attempt, -1.0),
            base * 80 / 100
        );
        assert_eq!(compute_backoff_ms_with_jitter(attempt, 0.0), base);
        assert_eq!(
            compute_backoff_ms_with_jitter(attempt, 1.0),
            base * 120 / 100
        );
        // 越界抖动参数应安全钳制在 ±20% 内
        assert_eq!(
            compute_backoff_ms_with_jitter(attempt, -5.0),
            base * 80 / 100
        );
        assert_eq!(
            compute_backoff_ms_with_jitter(attempt, 5.0),
            base * 120 / 100
        );
        assert_eq!(compute_backoff_ms_with_jitter(attempt, f64::NAN), base);

        let min_bound = base * 80 / 100;
        let max_bound = base * 120 / 100;
        let mut distinct = HashSet::new();
        for _ in 0..120 {
            let sample = compute_backoff_ms(attempt);
            assert!(
                (min_bound..=max_bound).contains(&sample),
                "attempt={attempt} 抖动结果 {sample} 超出 [{min_bound}, {max_bound}]"
            );
            distinct.insert(sample);
        }
        assert!(
            distinct.len() > 1,
            "attempt={attempt} 退避抖动应具备随机离散度"
        );
    }
}

#[test]
fn fatal_vs_retryable_error_classification_matches_policy() {
    let fatal_codes = [
        ERR_AUTH_FAILED,
        ERR_TOKEN_REVOKED,
        ERR_SPKI_MISMATCH,
        ERR_INSTANCE_MISMATCH,
        ERR_PROTOCOL_MISMATCH,
        ERR_SERVER_BINARY_MISSING,
        ERR_DEPLOY_FAILED,
        ERR_BOOTSTRAP_FAILED,
    ];
    for code in fatal_codes {
        assert!(
            is_fatal_error_code(code),
            "错误码 `{code}` 必须标记为致命（停止自动重连）"
        );
        let msg = format!("{code}: 测试错误信息");
        let (classified, is_fatal) = classify_error_code(&msg);
        assert_eq!(classified, code);
        assert!(is_fatal);
    }

    // OpenSSH 认证错误文案必须映射为致命 AUTH_FAILED
    for ssh_auth_err in [
        "alice@10.0.0.5: Permission denied (publickey,keyboard-interactive).",
        "Host key verification failed.",
        "Authentication failed for host",
    ] {
        let (code, fatal) = classify_error_code(ssh_auth_err);
        assert_eq!(code, ERR_AUTH_FAILED);
        assert!(fatal);
    }

    // 网络超时、连接被拒、心跳超时必须属于可自动重试错误
    for retryable in [
        "Connection refused (os error 61)",
        "TCP 连接失败: timed out",
        "HEARTBEAT_TIMEOUT: 连续 2 次超时",
        "HANDSHAKE_TIMEOUT: 等待握手超时",
    ] {
        let (code, fatal) = classify_error_code(retryable);
        assert!(!fatal, "`{retryable}` 应允许自动退避重连，却归类为致命 {code}");
        assert!(!is_fatal_error_code(code));
    }
}

#[test]
fn version_upgrade_comparison_handles_semver_and_prerelease() {
    assert!(is_upgrade_available(Some("0.1.0"), "0.2.0"));
    assert!(is_upgrade_available(Some("0.1.0"), "0.1.1"));
    assert!(is_upgrade_available(Some("v0.1.0-alpha.1"), "0.1.0"));
    assert!(!is_upgrade_available(Some("0.1.0"), "0.1.0"));
    assert!(!is_upgrade_available(Some("v0.1.0"), "0.1.0"));
    assert!(!is_upgrade_available(Some("0.2.0"), "0.1.0"));
    assert!(!is_upgrade_available(Some("1.0.0"), "0.9.9"));
    assert!(!is_upgrade_available(None, "0.1.0"));
    assert!(!is_upgrade_available(Some("   "), "0.1.0"));
}

#[test]
fn active_flows_guard_enforces_confirmation_unless_forced() {
    assert!(check_active_flows_guard("prod", 0, false, "升级").is_ok());
    assert!(check_active_flows_guard("prod", 3, true, "升级").is_ok());
    let err = check_active_flows_guard("prod", 2, false, "升级").unwrap_err();
    assert!(
        err.contains(ERR_CONFIRM_ACTIVE_FLOWS),
        "存在活跃流且未传 force 时必须返回 CONFIRM_ACTIVE_FLOWS，实际：{err}"
    );
}

#[test]
fn host_status_event_serializes_flat_and_roundtrips() {
    let mut snap = HostStatusSnapshot::disconnected("pair:inst-1");
    snap.phase = HostConnectionPhase::Connected;
    snap.upgrade_available = true;
    snap.remote_protocol = Some(PROTOCOL_VERSION);

    let ev = HostStatusEvent::new(snap.clone());
    assert_eq!(ev.host_id(), "pair:inst-1");
    let envelope = ev.into_envelope();
    assert_eq!(envelope.host_id, "pair:inst-1");
    assert_eq!(envelope.event, EVENT_HOST_STATUS);

    let as_snapshot: HostStatusSnapshot =
        serde_json::from_value(envelope.payload.clone()).expect("应可直接反序列化为 HostStatusSnapshot");
    assert_eq!(as_snapshot.host_id, "pair:inst-1");
    assert_eq!(as_snapshot.phase, HostConnectionPhase::Connected);
    assert!(as_snapshot.upgrade_available);

    let as_event: HostStatusEvent =
        serde_json::from_value(envelope.payload).expect("应可直接反序列化为 HostStatusEvent");
    assert_eq!(as_event.status.host_id, "pair:inst-1");
}

#[test]
fn fresh_handshake_pid_check_rejects_stale_pid_when_timeout_exhausted() {
    // 旧 PID 仍存活且剩余窗口充足 -> 继续等待重连
    assert_eq!(
        evaluate_fresh_handshake_pid(
            Some(4242),
            Some(4242),
            Duration::from_millis(1200),
            STALE_PID_RETRY_MARGIN,
        ),
        FreshHandshakeCheck::WaitAndRetry
    );

    // 旧 PID 仍存活但剩余窗口不足（<= 400ms 或归零）-> 必须判为 StalePidTimeout，绝不能误判 Ready
    for rem_ms in [400, 200, 50, 0] {
        assert_eq!(
            evaluate_fresh_handshake_pid(
                Some(4242),
                Some(4242),
                Duration::from_millis(rem_ms),
                STALE_PID_RETRY_MARGIN,
            ),
            FreshHandshakeCheck::StalePidTimeout,
            "remaining={rem_ms}ms 时旧 PID 未退出绝不能误判成功"
        );
    }

    // PID 已切换或无需比对旧 PID -> Ready
    assert_eq!(
        evaluate_fresh_handshake_pid(
            Some(4242),
            Some(9999),
            Duration::from_millis(0),
            STALE_PID_RETRY_MARGIN,
        ),
        FreshHandshakeCheck::Ready
    );
    assert_eq!(
        evaluate_fresh_handshake_pid(
            None,
            Some(4242),
            Duration::from_millis(0),
            STALE_PID_RETRY_MARGIN,
        ),
        FreshHandshakeCheck::Ready
    );
}

#[test]
fn remote_daemon_restart_script_quotes_args_passes_data_dir_and_validates_paths() {
    let mut host = HostRecord::sample_ssh("prod", "10.0.0.5");
    let default_script =
        build_remote_daemon_restart_script(&host, "$HOME/.zeroflow-server/bin/zf").unwrap();
    assert!(default_script.contains("unset USERPROFILE ZEROFLOW_HOME"));
    assert!(default_script.contains("ZEROFLOW_BUNDLED_PLUGINS_DIR"));
    assert!(default_script.contains(r#"export ZEROFLOW_BUNDLED_PLUGINS_DIR="$HOME/.zeroflow-server/zf-plugins""#));
    assert!(default_script.contains(r#"BIN="$HOME/.zeroflow-server/bin/zf""#));
    assert!(default_script.contains(r#""$BIN" daemon restart"#));
    assert!(default_script.contains(r#""$BIN" daemon stop"#));
    assert!(default_script.contains(r#"DATA_DIR="$HOME/.zeroflow""#));
    assert!(!default_script.contains("--data-dir"));

    // 自定义带空格/引号路径与 --data-dir 必须经过 POSIX 单引号安全转义
    host.remote_data_dir = Some("~/zf data/node's".to_string());
    let custom_script =
        build_remote_daemon_restart_script(&host, "~/bin dir/zf").unwrap();
    assert!(custom_script.contains("BIN='~/bin dir/zf'"));
    assert!(custom_script.contains("DATA_DIR='~/zf data/node'\"'\"'s'"));
    assert!(custom_script.contains(r#""$BIN" daemon restart --data-dir "$DATA_DIR""#));
    assert!(custom_script.contains(r#""$BIN" daemon stop --data-dir "$DATA_DIR""#));

    // 非法远端二进制路径或带前导 '-' 的 data_dir 必须被拦截
    assert!(build_remote_daemon_restart_script(&host, "zf").is_err());
    assert!(build_remote_daemon_restart_script(&host, "-rf").is_err());
    host.remote_data_dir = Some("-oEvil".to_string());
    assert!(build_remote_daemon_restart_script(&host, "/usr/local/bin/zf").is_err());
}

#[tokio::test]
async fn cross_epoch_fatal_error_and_disconnect_never_clobber_newer_connection() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = HostManager::new(dir.path().to_path_buf());
    let host = HostRecord::sample_ssh("epoch-guard", "10.0.0.8");
    let slot = mgr.get_or_create_slot(host.clone());

    // 模拟新连接已在 epoch=2 建立在线会话
    slot.epoch.store(2, Ordering::SeqCst);
    let (tx, _rx) = mpsc::channel::<WireMessage>(8);
    let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));
    *slot.active.lock().await = Some(ActiveHostConnection {
        epoch: 2,
        out_tx: OutboundChannel::Stdio(tx),
        pending: Arc::clone(&pending),
        pongs: Arc::clone(&pongs),
        wss_bridge: None,
        wss_control: None,
        ssh_child: None,
        tasks: Vec::new(),
    });
    let _ = slot.update_status_if_epoch(&mgr.event_tx, 2, |st| {
        st.phase = HostConnectionPhase::Connected;
        st.message = "已连接 epoch=2".to_string();
    });

    // 1. 旧 epoch=1 触发致命错误或拆链，绝不能破坏 epoch=2 的活跃连接或覆盖 Connected 状态
    transition_slot_to_fatal_error(
        &mgr,
        &slot,
        1,
        ERR_TOKEN_REVOKED,
        "旧纪元错误不应生效".to_string(),
    )
    .await;
    teardown_slot_active_for_epoch(&slot, 1, "旧纪元拆链不应生效").await;
    assert_eq!(slot.snapshot().phase, HostConnectionPhase::Connected);
    assert!(slot.active.lock().await.is_some());
    assert!(mgr.is_same_active_connection_epoch(&slot, 2).await);
    assert!(!mgr.is_same_active_connection_epoch(&slot, 1).await);

    // 2. 真实测试 disconnect_slot 在等待 supervisor_task 锁期间被更高 epoch 接管：
    //    先持有 supervisor_task 锁，令 disconnect_slot 递增 epoch(2->3) 后阻塞在锁上；
    //    随后模拟新连接推进 epoch=4 并安装新连接与 Connected 状态，释放锁后验证 disconnect_slot 绝不误拆新连接与状态
    let held_sup = slot.supervisor_task.lock().await;
    let mgr_c = Arc::clone(&mgr);
    let slot_c = Arc::clone(&slot);
    let disc_task = tokio::spawn(async move {
        mgr_c
            .disconnect_slot(&slot_c, true, "过时断开不应覆写新连接")
            .await
    });
    // 等待 disconnect_slot 完成 fetch_add (epoch 变为 3) 并阻塞于 supervisor_task 锁
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while slot.epoch.load(Ordering::SeqCst) != 3 {
        assert!(tokio::time::Instant::now() < wait_deadline);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // 新连接接管 epoch=4
    slot.epoch.store(4, Ordering::SeqCst);
    let (tx4, _rx4) = mpsc::channel::<WireMessage>(8);
    *slot.active.lock().await = Some(ActiveHostConnection {
        epoch: 4,
        out_tx: OutboundChannel::Stdio(tx4),
        pending: Arc::new(AsyncMutex::new(HashMap::new())),
        pongs: Arc::new(AsyncMutex::new(HashMap::new())),
        wss_bridge: None,
        wss_control: None,
        ssh_child: None,
        tasks: Vec::new(),
    });
    let _ = slot.update_status_if_epoch(&mgr.event_tx, 4, |st| {
        st.phase = HostConnectionPhase::Connected;
        st.message = "已连接 epoch=4".to_string();
    });
    drop(held_sup);
    let _ = disc_task.await.unwrap();

    assert_eq!(slot.snapshot().phase, HostConnectionPhase::Connected);
    assert!(mgr.is_same_active_connection_epoch(&slot, 4).await);
    assert!(!mgr.is_same_active_connection_epoch(&slot, 2).await);

    // 3. 匹配当前 epoch=4 时，致命错误才应正常落盘为 Error
    transition_slot_to_fatal_error(
        &mgr,
        &slot,
        4,
        ERR_TOKEN_REVOKED,
        "当前纪元吊销生效".to_string(),
    )
    .await;
    let final_snap = slot.snapshot();
    assert_eq!(final_snap.phase, HostConnectionPhase::Error);
    assert_eq!(final_snap.error_code.as_deref(), Some(ERR_TOKEN_REVOKED));
    assert!(!final_snap.recoverable);
}

#[tokio::test]
async fn fail_all_pending_wakes_inflight_rpcs_and_clears_pongs_immediately() {
    let pending: PendingMap = Arc::new(AsyncMutex::new(HashMap::new()));
    let pongs: PongMap = Arc::new(AsyncMutex::new(HashMap::new()));

    let (rpc_tx1, rpc_rx1) = oneshot::channel();
    let (rpc_tx2, rpc_rx2) = oneshot::channel();
    let (pong_tx, pong_rx) = oneshot::channel();
    {
        let mut p = pending.lock().await;
        p.insert(1, rpc_tx1);
        p.insert(2, rpc_tx2);
    }
    pongs.lock().await.insert(99, pong_tx);

    fail_all_pending(&pending, &pongs, "HOST_OFFLINE: reader 提前 EOF").await;

    let err1 = rpc_rx1.await.unwrap().unwrap_err();
    let err2 = rpc_rx2.await.unwrap().unwrap_err();
    assert!(err1.contains(ERR_HOST_OFFLINE));
    assert!(err2.contains(ERR_HOST_OFFLINE));
    assert!(pong_rx.await.is_err(), "心跳等待应在连接退出时立即唤醒退出");
    assert!(pending.lock().await.is_empty());
    assert!(pongs.lock().await.is_empty());
}

#[tokio::test]
async fn offline_host_call_and_forward_return_host_offline_without_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = HostManager::new(dir.path().to_path_buf());

    // 1. 未知主机调用必须返回 HOST_OFFLINE
    let err = mgr
        .call("ssh:never-added", "list_workspaces", serde_json::json!({}))
        .await
        .unwrap_err();
    assert!(
        err.contains(ERR_HOST_OFFLINE),
        "未知离线主机调用必须含 HOST_OFFLINE，实际：{err}"
    );

    // 2. 已保存但未连接的主机同样必须返回 HOST_OFFLINE
    let saved = mgr
        .save_ssh_or_wsl(HostConfigInput {
            id: None,
            kind: HostKind::Ssh,
            name: "Offline Dev".into(),
            ssh_host: Some("10.255.255.1".into()),
            ssh_user: Some("alice".into()),
            ssh_port: Some(22),
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: None,
            wsl_user: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
            port_forwards: None,
        })
        .unwrap();

    let err2 = mgr
        .call(&saved.id, "host_info", serde_json::json!({}))
        .await
        .unwrap_err();
    assert!(
        err2.contains(ERR_HOST_OFFLINE),
        "未连接主机调用必须含 HOST_OFFLINE，实际：{err2}"
    );

    let fwd_err = mgr
        .start_port_forward(&saved.id, 3000, None, true)
        .await
        .unwrap_err();
    assert!(
        fwd_err.contains(ERR_HOST_OFFLINE),
        "未连接主机启动端口转发必须含 HOST_OFFLINE，实际：{fwd_err}"
    );

    assert!(mgr.connected_host_ids().is_empty());
    assert_eq!(
        mgr.get_status(&saved.id).phase,
        HostConnectionPhase::Disconnected
    );

    let inv = mgr.list_inventory().await;
    assert_eq!(inv.hosts.len(), 1);
    assert_eq!(inv.hosts[0].id, saved.id);
    assert!(inv
        .statuses
        .iter()
        .any(|s| s.host_id == saved.id && s.phase == HostConnectionPhase::Disconnected));
    assert!(inv.local_remote_bins_dir.ends_with("remote-bins"));

    // 断开与 shutdown_all 在未连接态均应幂等无异常
    let disc = mgr.disconnect(&saved.id).await.unwrap();
    assert_eq!(disc.phase, HostConnectionPhase::Disconnected);
    mgr.shutdown_all().await;
}

#[tokio::test]
async fn daemon_action_with_binary_refuses_silent_restart_when_status_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = HostManager::new(dir.path().to_path_buf());

    // 1. 纯函数校验：状态未知且未 force 时必须返回 CONFIRM_ACTIVE_FLOWS
    let unknown_err = verify_daemon_active_flows("ssh:dev", None, false, "重启守护进程")
        .unwrap_err();
    assert!(unknown_err.contains(ERR_CONFIRM_ACTIVE_FLOWS));
    assert!(verify_daemon_active_flows("ssh:dev", None, true, "重启守护进程").is_ok());

    // 2. active_flows > 0 且未 force 时拒绝；== 0 时放行
    let busy_dto = DaemonStatusDto {
        running: true,
        pid: Some(100),
        protocol: PROTOCOL_VERSION,
        version: "0.1.0".into(),
        data_dir: String::new(),
        endpoint: String::new(),
        started_at: None,
        connected_clients: 0,
        bot_count: 0,
        enabled_bot_count: 0,
        os: "linux".into(),
        arch: "x86_64".into(),
        uptime_secs: 10,
        active_flows: 2,
        active_ptys: 0,
        binary_path: None,
        has_prev_backup: false,
        remote_listener: None,
    };
    let busy_err =
        verify_daemon_active_flows("ssh:dev", Some(&busy_dto), false, "重启守护进程")
            .unwrap_err();
    assert!(busy_err.contains(ERR_CONFIRM_ACTIVE_FLOWS));
    let mut idle_dto = busy_dto;
    idle_dto.active_flows = 0;
    assert!(verify_daemon_active_flows("ssh:dev", Some(&idle_dto), false, "重启守护进程").is_ok());

    // 3. 端到端调用 daemon_action_with_binary：未连接主机直接返回 HOST_OFFLINE（不再误报活跃工作流确认）
    let res_err = mgr
        .daemon_action_with_binary(
            "ssh:offline-box",
            "restart",
            None,
            false,
            Some("/tmp/zf-new"),
        )
        .await
        .unwrap_err();
    assert!(
        res_err.contains(ERR_HOST_OFFLINE),
        "未连接主机调用 restart 必须先返回 HOST_OFFLINE，实际: {res_err}"
    );

    let stop_err = mgr
        .daemon_action_with_binary("ssh:offline-box", "stop", None, false, None)
        .await
        .unwrap_err();
    assert!(
        stop_err.contains(ERR_HOST_OFFLINE),
        "未连接主机调用 stop 必须先返回 HOST_OFFLINE，实际: {stop_err}"
    );

    // force=true 时同样返回 HOST_OFFLINE
    let forced_err = mgr
        .daemon_action_with_binary(
            "ssh:offline-box",
            "restart",
            None,
            true,
            Some("/tmp/zf-new"),
        )
        .await
        .unwrap_err();
    assert!(
        forced_err.contains(ERR_HOST_OFFLINE),
        "force=true 时应返回 HOST_OFFLINE，实际: {forced_err}"
    );
}

#[tokio::test]
async fn protocol_mismatch_probe_sets_upgrade_metadata_for_ssh_and_wsl() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = HostManager::new(dir.path().to_path_buf());
    let host = HostRecord::sample_ssh("legacy-dev", "10.0.0.99");
    let slot = mgr.get_or_create_slot(host.clone());
    let epoch = slot.epoch.load(Ordering::SeqCst);

    let legacy_probe = ProbeOutcome {
        os: "linux".into(),
        arch: "x86_64".into(),
        hostname: "legacy-dev".into(),
        username: "ubuntu".into(),
        home_dir: "/home/ubuntu".into(),
        zf_binary: Some("/home/ubuntu/.zeroflow-server/bin/zf".into()),
        zf_version: Some("0.1.0".into()),
        zf_protocol: Some(1),
        zf_build_id: None,
        zf_target: None,
        supports_attach: false,
        daemon_running: false,
        daemon_pid: None,
        binary_path: None,
        has_prev_backup: false,
        remote_plugins_dir: None,
        remote_plugins_version: None,
        remote_plugins_fingerprint: None,
        remote_plugins_target: None,
        remote_plugins_names: Vec::new(),
        has_cargo: true,
        has_tar: true,
        has_curl: true,
        has_cc: true,
        checked_paths: vec!["/home/ubuntu/.zeroflow-server/bin/zf".into()],
        raw_logs: Vec::new(),
    };
    let expected_cache = expected_local_binary_path(dir.path(), "linux", "x86_64");

    let _ = slot.update_status(&mgr.event_tx, |st| {
        apply_probe_metadata_to_status(st, HostKind::Ssh, &legacy_probe, &expected_cache, true);
    });
    transition_slot_to_fatal_error(
        &mgr,
        &slot,
        epoch,
        ERR_PROTOCOL_MISMATCH,
        "PROTOCOL_MISMATCH: 远端 zf（version=0.1.0, protocol=1, supports_attach=false）不支持常驻附着协议 v2，请点击「一键升级」更新远端 zf".into(),
    )
    .await;

    let snap = slot.snapshot();
    assert_eq!(snap.phase, HostConnectionPhase::Error);
    assert_eq!(snap.error_code.as_deref(), Some(ERR_PROTOCOL_MISMATCH));
    assert_eq!(snap.remote_protocol, Some(1));
    assert_eq!(snap.remote_version.as_deref(), Some("0.1.0"));
    assert_eq!(
        snap.remote_binary_used.as_deref(),
        Some("/home/ubuntu/.zeroflow-server/bin/zf")
    );
    assert!(
        snap.upgrade_available,
        "SSH 主机命中 PROTOCOL_MISMATCH 时必须标记 upgrade_available = true"
    );

    // 配对主机不支持 SSH/WSL 远程覆盖升级，upgrade_available 应保持 false
    let mut paired_snap = HostStatusSnapshot::disconnected("pair:legacy");
    apply_probe_metadata_to_status(
        &mut paired_snap,
        HostKind::Paired,
        &legacy_probe,
        &expected_cache,
        true,
    );
    assert_eq!(paired_snap.remote_protocol, Some(1));
    assert!(!paired_snap.upgrade_available);
}

#[test]
fn upgrade_failure_restoration_preserves_protocol_mismatch_and_connected_state() {
    // 1. PROTOCOL_MISMATCH 状态下升级失败：不能卡死在 Deploying，必须恢复 Error 并保留一键升级入口
    let mut prev_mismatch = HostStatusSnapshot::disconnected("ssh:legacy");
    prev_mismatch.phase = HostConnectionPhase::Error;
    prev_mismatch.error_code = Some(ERR_PROTOCOL_MISMATCH.into());
    prev_mismatch.recoverable = false;
    prev_mismatch.remote_protocol = Some(1);
    prev_mismatch.remote_version = Some("0.1.0".into());
    prev_mismatch.upgrade_available = true;

    let mut cur = prev_mismatch.clone();
    cur.phase = HostConnectionPhase::Deploying;
    cur.message = "正在升级…".into();
    restore_status_after_upgrade_failure(&mut cur, &prev_mismatch, false, "远端缺少 cargo");
    assert_eq!(cur.phase, HostConnectionPhase::Error);
    assert_eq!(cur.error_code.as_deref(), Some(ERR_PROTOCOL_MISMATCH));
    assert!(cur.upgrade_available);
    assert_eq!(cur.remote_protocol, Some(1));
    assert!(cur.message.contains("远端缺少 cargo"));

    // 2. 在线主机升级前即失败（例如未找到本地包且无 cargo）：仍保持 Connected 不误报断线
    let mut prev_online = HostStatusSnapshot::disconnected("ssh:prod");
    prev_online.phase = HostConnectionPhase::Connected;
    prev_online.message = "已连接 prod".into();
    prev_online.upgrade_available = true;
    prev_online.remote_protocol = Some(PROTOCOL_VERSION);
    prev_online.remote_version = Some("0.1.0-rc.1".into());

    let mut cur_online = prev_online.clone();
    cur_online.phase = HostConnectionPhase::Deploying;
    restore_status_after_upgrade_failure(&mut cur_online, &prev_online, true, "未找到预编译二进制");
    assert_eq!(cur_online.phase, HostConnectionPhase::Connected);
    assert_eq!(cur_online.error_code, None);
    assert!(cur_online.upgrade_available);
}

#[test]
fn binary_incompatibility_classifier_distinguishes_protocol_mismatch_from_transport_error() {
    assert!(is_binary_incompatibility_error(
        "远端二进制原子升级失败（exit Some(1)）：PROTOCOL_MISMATCH: 新二进制不支持常驻附着协议 v2"
    ));
    assert!(is_binary_incompatibility_error(
        "新二进制执行 serve --info 失败：Exec format error"
    ));
    assert!(!is_binary_incompatibility_error(
        "ssh: connect to host 10.0.0.5 port 22: Connection timed out"
    ));
    assert!(!is_binary_incompatibility_error(
        "Permission denied (publickey)"
    ));
}

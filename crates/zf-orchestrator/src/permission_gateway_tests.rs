use super::*;
use std::sync::{Arc, Mutex as StdMutex};
use tokio::sync::mpsc;
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{ApprovalPayload, ApprovalStatus, ApprovalVerdict, RunRole, RunTokenClaims};
use zf_contracts::zeroflow_extension::extension::{
    self, Extension, ExtensionManifest, HookRegistration,
};
use zf_engine::WorkflowEngine;
use zf_host::{IpcCommandHandler, RunTokenSigner, StaticPlugin, ZeroFlowZpfHost};
use zpf_codec::WitResult;
use zpf_sdk::{static_plugin, Call, HostContext, Plugin, Reply};

use crate::ipc_handler::OrchestratorIpcHandler;
use crate::orchestrator::OrchestratorService;

/// 测试专用简写请求构造器（对齐任务简报 `GatewayReq`）。
struct GatewayReq;

impl GatewayReq {
    fn workflow_write(path: &str, rank: u8) -> GatewayPermissionRequest {
        GatewayPermissionRequest {
            flow_id: "f1".into(),
            node_key: "dev".into(),
            source: PermissionRequestSource::NativeCallback,
            session_kind: GatewaySessionKind::WorkflowNode,
            permission_rank: rank,
            is_plan_mode: false,
            workspace_root: PathBuf::new(),
            workflow_lock: Some(WorkflowPhysicalLock::default()),
            request_id: Some("req-wf-write".into()),
            turn_id: Some("turn-1".into()),
            session_generation: Some(1),
            resume_session_id: None,
            subagent_id: None,
            subagent_title: None,
            tool_name: "Write".into(),
            tool_kind: "write".into(),
            title: format!("写入 {path}"),
            arguments_json: serde_json::json!({ "file_path": path, "content": "x" }).to_string(),
            command: None,
            target_paths: vec![path.to_string()],
            plan_markdown: None,
            reason: None,
            resource_override: None,
            headless: false,
            force_human_approval: false,
            bypass_session_grants: false,
        }
    }

    fn plain_bash(flow_id: &str, cmd: &str, rank: u8) -> GatewayPermissionRequest {
        GatewayPermissionRequest {
            flow_id: flow_id.into(),
            node_key: "_orchestrator".into(),
            source: PermissionRequestSource::NativeCallback,
            session_kind: GatewaySessionKind::PlainChat,
            permission_rank: rank,
            is_plan_mode: false,
            workspace_root: PathBuf::new(),
            workflow_lock: None,
            request_id: Some("req-bash".into()),
            turn_id: Some("turn-1".into()),
            session_generation: Some(1),
            resume_session_id: None,
            subagent_id: None,
            subagent_title: None,
            tool_name: "Bash".into(),
            tool_kind: "bash".into(),
            title: format!("执行命令 {cmd}"),
            arguments_json: serde_json::json!({ "command": cmd }).to_string(),
            command: Some(cmd.to_string()),
            target_paths: Vec::new(),
            plan_markdown: None,
            reason: None,
            resource_override: None,
            headless: false,
            force_human_approval: false,
            bypass_session_grants: false,
        }
    }

    fn plain_edit(flow_id: &str, path: &str, rank: u8) -> GatewayPermissionRequest {
        GatewayPermissionRequest {
            flow_id: flow_id.into(),
            node_key: "_orchestrator".into(),
            source: PermissionRequestSource::NativeCallback,
            session_kind: GatewaySessionKind::PlainChat,
            permission_rank: rank,
            is_plan_mode: false,
            workspace_root: PathBuf::new(),
            workflow_lock: None,
            request_id: Some("req-edit".into()),
            turn_id: Some("turn-1".into()),
            session_generation: Some(1),
            resume_session_id: None,
            subagent_id: None,
            subagent_title: None,
            tool_name: "Edit".into(),
            tool_kind: "edit".into(),
            title: format!("编辑 {path}"),
            arguments_json: serde_json::json!({ "file_path": path }).to_string(),
            command: None,
            target_paths: vec![path.to_string()],
            plan_markdown: None,
            reason: None,
            resource_override: None,
            headless: false,
            force_human_approval: false,
            bypass_session_grants: false,
        }
    }
}

type GatewayOutcome = GatewayPreDecision;

impl PermissionGateway {
    fn for_test() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join(".git")).unwrap();
        std::fs::create_dir_all(ws.join("src")).unwrap();
        let store = Store::open(&dir.path().join("perm_gw.db")).unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        store
            .upsert_workspace(&zf_store::WorkspaceRecord {
                id: "ws-test".into(),
                name: "ws-test".into(),
                root_path: ws.display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: Vec::new(),
                mcps: Vec::new(),
                hooks: Vec::new(),
                cli_tools: Vec::new(),
                env: std::collections::BTreeMap::new(),
                worktree_config: Default::default(),
                created_at: now.clone(),
            })
            .unwrap();
        for fid in ["f1", "f2"] {
            store
                .insert_flow(&zf_store::FlowRecord {
                    flow_id: fid.into(),
                    workspace_id: "ws-test".into(),
                    workflow_id: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_ID.into(),
                    workflow_name: "chat".into(),
                    workflow_version: "1".into(),
                    status: "running".into(),
                    workflow_yaml: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_YAML.into(),
                    inputs_json: "{}".into(),
                    created_at: now.clone(),
                    updated_at: now.clone(),
                    ..Default::default()
                })
                .unwrap();
        }
        let hub = ApprovalHub::new(store.clone());
        Self {
            store,
            approval_hub: hub,
            pending: Arc::new(StdMutex::new(HashMap::new())),
            headless: false,
            on_event: Arc::new(StdMutex::new(None)),
            test_dir: Some(Arc::new(dir)),
        }
    }

    fn test_ws_root(&self) -> PathBuf {
        self.test_dir
            .as_ref()
            .expect("for_test dir")
            .path()
            .join("ws")
    }

    async fn evaluate_sync_for_test(&self, mut req: GatewayPermissionRequest) -> GatewayOutcome {
        if req.workspace_root.as_os_str().is_empty() {
            req.workspace_root = self.test_ws_root();
        }
        self.evaluate_immediate(&req)
    }

    async fn enqueue_pending_with_gen(
        &self,
        flow_id: &str,
        tool_name: &str,
        target_or_cmd: &str,
        session_generation: Option<u64>,
    ) -> (oneshot::Receiver<GatewayDecision>, String) {
        let mut req = if is_shell_tool(tool_name) {
            GatewayReq::plain_bash(flow_id, target_or_cmd, 1)
        } else {
            let mut r = GatewayReq::plain_edit(flow_id, target_or_cmd, 1);
            r.tool_name = tool_name.to_string();
            r.tool_kind = infer_tool_kind(tool_name);
            r
        };
        req.workspace_root = self.test_ws_root();
        req.session_generation = session_generation;
        let pre = self.evaluate_immediate(&req);
        let (is_destructive, destructive_reason, allow_session_grant, grant_key, candidate_grant_keys) =
            match pre {
                GatewayPreDecision::NeedsHuman {
                    is_destructive,
                    destructive_reason,
                    allow_session_grant,
                    grant_key,
                    candidate_grant_keys,
                } => (
                    is_destructive,
                    destructive_reason,
                    allow_session_grant,
                    grant_key,
                    candidate_grant_keys,
                ),
                other => panic!("enqueue_pending 仅用于挂起态测试，实际: {other:?}"),
            };
        let (_, _, command, target_paths, effective_args) = normalized_effective_inputs(&req);
        let display_reason = build_display_reason(&req, destructive_reason.as_deref());
        let (summary, rx) = self
            .register_pending_approval(
                &req,
                command,
                target_paths,
                effective_args,
                display_reason,
                is_destructive,
                destructive_reason,
                allow_session_grant,
                grant_key,
                candidate_grant_keys,
            )
            .unwrap();
        (rx, summary.approval_id)
    }

    async fn enqueue_pending(
        &self,
        flow_id: &str,
        tool_name: &str,
        target_or_cmd: &str,
    ) -> (oneshot::Receiver<GatewayDecision>, String) {
        self.enqueue_pending_with_gen(flow_id, tool_name, target_or_cmd, Some(1))
            .await
    }
}

#[tokio::test]
async fn enforces_four_security_invariants_and_sibling_batch_approve() {
    let gw = PermissionGateway::for_test();
    // 1. Workflow 物理锁高于 rank=4 全放行
    let out = gw
        .evaluate_sync_for_test(GatewayReq::workflow_write(".zeroflow/state.json", 4))
        .await;
    assert!(matches!(out, GatewayOutcome::Deny(_)));

    // 2. 高危命令在 rank=3 和 session_grant(:all) 下仍强制弹窗，且不允许生成 session 泛化授权
    gw.record_session_grant("f1", "tool:Bash", "Bash").unwrap();
    gw.record_session_grant("f1", "tool:Bash:all", "Bash")
        .unwrap();
    let out = gw
        .evaluate_sync_for_test(GatewayReq::plain_bash("f1", "rm -rf ./src", 3))
        .await;
    assert!(matches!(
        out,
        GatewayOutcome::NeedsHuman {
            is_destructive: true,
            allow_session_grant: false,
            ..
        }
    ));

    // 3. 并发两个同类 Edit 审批卡：对第 1 张点 AllowSession，第 2 张兄弟卡自动批放行，且回传底层均降为 AllowOnce（零污染）
    let (rx1, id1) = gw.enqueue_pending("f1", "Edit", "src/a.rs").await;
    let (rx2, id2) = gw.enqueue_pending("f1", "Edit", "src/b.rs").await;
    let batch = gw
        .resolve_human_verdict("f1", &id1, PermissionReplyDecision::AllowSession, None)
        .await
        .unwrap();
    assert_eq!(batch.outbound_decision, PermissionReplyDecision::AllowOnce);
    assert_eq!(batch.recorded_grant_key.as_deref(), Some("tool:Edit"));
    assert_eq!(batch.auto_approved_siblings, vec![id2.clone()]);
    assert_eq!(
        rx1.await.unwrap().outbound_decision,
        PermissionReplyDecision::AllowOnce
    );
    assert_eq!(
        rx2.await.unwrap().outbound_decision,
        PermissionReplyDecision::AllowOnce
    );

    // 校验 SQLite approvals 表符合强类型 ApprovalStatus / ApprovalVerdict JSON 编码契约
    let rec1 = gw.store.get_approval(&id1).unwrap();
    assert_eq!(rec1.status, ApprovalStatus::Resolved);
    assert!(matches!(rec1.verdict, Some(ApprovalVerdict::AllowForFlow)));
    let rec2 = gw.store.get_approval(&id2).unwrap();
    assert_eq!(rec2.status, ApprovalStatus::Resolved);
    assert!(matches!(rec2.verdict, Some(ApprovalVerdict::AllowForFlow)));

    // 4. 拒绝带反馈准确回传给模型（使用未授权的独立会话 f2）
    let (rx3, id3) = gw.enqueue_pending("f2", "Bash", "npm install foo").await;
    gw.resolve_human_verdict(
        "f2",
        &id3,
        PermissionReplyDecision::Deny,
        Some("请改用 yarn".into()),
    )
    .await
    .unwrap();
    let reply = rx3.await.unwrap();
    assert_eq!(reply.outbound_decision, PermissionReplyDecision::Deny);
    assert_eq!(reply.feedback.as_deref(), Some("请改用 yarn"));
    let rec3 = gw.store.get_approval(&id3).unwrap();
    assert_eq!(rec3.status, ApprovalStatus::Resolved);
    assert!(matches!(
        rec3.verdict,
        Some(ApprovalVerdict::Deny { ref reason }) if reason == "请改用 yarn"
    ));
}

#[tokio::test]
async fn workflow_physical_locks_deny_readonly_role_and_out_of_workspace_even_at_rank_4() {
    let gw = PermissionGateway::for_test();
    let ws = gw.test_ws_root();

    // 只读角色即使 rank=4 仍直接 Deny
    let mut ro_req = GatewayReq::workflow_write("src/lib.rs", 4);
    ro_req.workflow_lock = Some(WorkflowPhysicalLock {
        readonly_role: true,
        ..Default::default()
    });
    assert!(matches!(
        gw.evaluate_sync_for_test(ro_req).await,
        GatewayPreDecision::Deny(_)
    ));

    // 越出工作区写（含 .. 与符号链接逃逸）即使 rank=4 仍直接 Deny
    assert!(matches!(
        gw.evaluate_sync_for_test(GatewayReq::workflow_write("../escape.txt", 4))
            .await,
        GatewayPreDecision::Deny(_)
    ));

    #[cfg(unix)]
    {
        let outside = gw.test_dir.as_ref().unwrap().path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("escape_link")).unwrap();
        std::os::unix::fs::symlink(ws.join(".git"), ws.join("git_link")).unwrap();

        assert!(matches!(
            gw.evaluate_sync_for_test(GatewayReq::workflow_write("escape_link/pwn.txt", 4))
                .await,
            GatewayPreDecision::Deny(_)
        ));

        // PlainChat 下符号链接逃逸与 .git 写入在 rank=3 与 tool:Edit:all 下强制弹窗且禁止 session 授权
        gw.record_session_grant("f1", "tool:Edit", "Edit").unwrap();
        gw.record_session_grant("f1", "tool:Edit:all", "Edit")
            .unwrap();
        assert!(matches!(
            gw.evaluate_sync_for_test(GatewayReq::plain_edit("f1", "escape_link/pwn.txt", 3))
                .await,
            GatewayPreDecision::NeedsHuman {
                is_destructive: true,
                allow_session_grant: false,
                ..
            }
        ));
        assert!(matches!(
            gw.evaluate_sync_for_test(GatewayReq::plain_edit("f1", "git_link/config", 3))
                .await,
            GatewayPreDecision::NeedsHuman {
                is_destructive: true,
                allow_session_grant: false,
                ..
            }
        ));
    }

    // PlainChat rank=4 遵循全放行语义；WorkflowNode rank=4 对高危命令仍要求人工确认
    assert!(matches!(
        gw.evaluate_sync_for_test(GatewayReq::plain_bash("f1", "rm -rf ./dist", 4))
            .await,
        GatewayPreDecision::Allow {
            outbound_decision: PermissionReplyDecision::AllowOnce,
            source: AutoApproveSource::PlainChatFullAccess,
        }
    ));
    let mut wf_bash = GatewayReq::plain_bash("f1", "rm -rf ./dist", 4);
    wf_bash.session_kind = GatewaySessionKind::WorkflowNode;
    wf_bash.workflow_lock = Some(WorkflowPhysicalLock::default());
    assert!(matches!(
        gw.evaluate_sync_for_test(wf_bash).await,
        GatewayPreDecision::NeedsHuman {
            is_destructive: true,
            allow_session_grant: false,
            ..
        }
    ));
}

#[tokio::test]
async fn destructive_sibling_never_piggybacks_on_allow_session_and_rejects_grant_escalation() {
    let gw = PermissionGateway::for_test();

    // 1) 同会话下挂起安全 Edit 与越界 Edit：对安全 Edit 点 AllowSession，越界兄弟卡绝不被批放行
    let (rx_safe, id_safe) = gw.enqueue_pending("f1", "Edit", "src/ok.rs").await;
    let (mut rx_oob, id_oob) = gw.enqueue_pending("f1", "Edit", "../outside.rs").await;
    // 另一会话 f2 的安全 Edit 也不得被 f1 跨会话批放行
    let (mut rx_other_flow, id_other_flow) = gw.enqueue_pending("f2", "Edit", "src/f2.rs").await;

    let batch = gw
        .resolve_human_verdict("f1", &id_safe, PermissionReplyDecision::AllowSession, None)
        .await
        .unwrap();
    assert!(batch.auto_approved_siblings.is_empty());
    assert_eq!(
        rx_safe.await.unwrap().outbound_decision,
        PermissionReplyDecision::AllowOnce
    );
    assert!(
        rx_oob.try_recv().is_err(),
        "越界写入兄弟卡绝不可被 AllowSession 批放行"
    );
    assert!(
        rx_other_flow.try_recv().is_err(),
        "不同 flow_id 的卡片绝不可被跨会话批放行"
    );
    assert_eq!(
        gw.store.get_approval(&id_oob).unwrap().status,
        ApprovalStatus::Pending
    );
    assert_eq!(
        gw.store.get_approval(&id_other_flow).unwrap().status,
        ApprovalStatus::Pending
    );

    // 2) 对高危命令卡强传 AllowSession：绝不写入 session_permission_grants，且回传仍为 AllowOnce
    let (rx_rm, id_rm) = gw.enqueue_pending("f1", "Bash", "rm -rf ./tmp").await;
    let batch_rm = gw
        .resolve_human_verdict("f1", &id_rm, PermissionReplyDecision::AllowSession, None)
        .await
        .unwrap();
    assert_eq!(batch_rm.recorded_grant_key, None);
    assert_eq!(
        batch_rm.outbound_decision,
        PermissionReplyDecision::AllowOnce
    );
    assert_eq!(
        rx_rm.await.unwrap().outbound_decision,
        PermissionReplyDecision::AllowOnce
    );
    assert!(!gw
        .store
        .has_session_permission_grant("f1", "cmd:rm -rf ./tmp")
        .unwrap());
    assert!(matches!(
        gw.store.get_approval(&id_rm).unwrap().verdict,
        Some(ApprovalVerdict::AllowOnce)
    ));
}

#[tokio::test]
async fn cas_concurrency_allows_exactly_one_winner_and_withdraw_clears_crashed_generation() {
    let gw = PermissionGateway::for_test();

    // 1) 并发双提交同一审批单：严格仅 1 个成功，另一个返回 AlreadyResolved
    let (rx, id) = gw.enqueue_pending("f1", "Edit", "src/race.rs").await;
    let gw1 = gw.clone();
    let gw2 = gw.clone();
    let id_a = id.clone();
    let id_b = id.clone();
    let (r1, r2) = tokio::join!(
        gw1.resolve_human_verdict("f1", &id_a, PermissionReplyDecision::AllowOnce, None),
        gw2.resolve_human_verdict(
            "f1",
            &id_b,
            PermissionReplyDecision::Deny,
            Some("dup".into()),
        ),
    );
    let ok_count = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
    let err_count = usize::from(matches!(
        r1,
        Err(PermissionGatewayError::AlreadyResolved(_))
    )) + usize::from(matches!(
        r2,
        Err(PermissionGatewayError::AlreadyResolved(_))
    ));
    assert_eq!(ok_count, 1, "并发 CAS 仅允许单方成功: r1={r1:?}, r2={r2:?}");
    assert_eq!(err_count, 1, "并发失败方必须返回 AlreadyResolved");
    let _ = rx.await.unwrap();

    // 跨会话裁决必须拒绝
    let (_rx_cross, id_cross) = gw.enqueue_pending("f1", "Edit", "src/c.rs").await;
    let cross_err = gw
        .resolve_human_verdict("f2", &id_cross, PermissionReplyDecision::AllowOnce, None)
        .await;
    assert!(matches!(
        cross_err,
        Err(PermissionGatewayError::FlowMismatch { .. })
    ));

    // 2) withdraw_for_session 精准清理目标 generation 的全部幽灵卡，不影响其他代次与其他会话
    let (rx_g7_a, id_g7_a) = gw
        .enqueue_pending_with_gen("f1", "Edit", "src/g7a.rs", Some(7))
        .await;
    let (rx_g7_b, id_g7_b) = gw
        .enqueue_pending_with_gen("f1", "Bash", "cargo check", Some(7))
        .await;
    let (mut rx_g8, id_g8) = gw
        .enqueue_pending_with_gen("f1", "Edit", "src/g8.rs", Some(8))
        .await;
    let (mut rx_f2_g7, id_f2_g7) = gw
        .enqueue_pending_with_gen("f2", "Edit", "src/f2g7.rs", Some(7))
        .await;

    let withdrawn = gw.withdraw_for_session("f1", 7).await;
    assert_eq!(withdrawn.len(), 2);
    assert!(withdrawn.contains(&id_g7_a));
    assert!(withdrawn.contains(&id_g7_b));

    assert_eq!(
        rx_g7_a.await.unwrap().outbound_decision,
        PermissionReplyDecision::Cancel
    );
    assert_eq!(
        rx_g7_b.await.unwrap().outbound_decision,
        PermissionReplyDecision::Cancel
    );
    for wid in [&id_g7_a, &id_g7_b] {
        let rec = gw.store.get_approval(wid).unwrap();
        assert_eq!(rec.status, ApprovalStatus::Cancelled);
        assert!(matches!(
            rec.verdict,
            Some(ApprovalVerdict::Dismissed { .. })
        ));
        assert!(gw.get_pending(wid).is_none());
    }

    // 其他代次与会话的审批卡保持 Pending 未受影响
    assert!(rx_g8.try_recv().is_err());
    assert!(rx_f2_g7.try_recv().is_err());
    assert_eq!(
        gw.store.get_approval(&id_g8).unwrap().status,
        ApprovalStatus::Pending
    );
    assert_eq!(
        gw.store.get_approval(&id_f2_g7).unwrap().status,
        ApprovalStatus::Pending
    );
}

#[tokio::test]
async fn headless_mode_fails_closed_immediately_and_subagent_metadata_and_hub_wakeup_work() {
    let events = Arc::new(StdMutex::new(Vec::<PermissionGatewayEvent>::new()));
    let events_cb = Arc::clone(&events);
    let gw = PermissionGateway::for_test().with_event_callback(Arc::new(move |ev| {
        events_cb.lock().unwrap().push(ev);
    }));

    // 1) 无头模式命中需人工审批时立即 fail-closed 拒绝，不创建挂起审批单
    let mut headless_req = GatewayReq::plain_bash("f1", "cargo test", 1);
    headless_req.workspace_root = gw.test_ws_root();
    headless_req.headless = true;
    let out = gw.evaluate_and_wait(headless_req).await;
    assert!(matches!(
        out,
        PermissionGatewayOutcome::Deny {
            by_headless: true,
            approval_id: None,
            ..
        }
    ));
    assert!(gw.list_pending("f1").is_empty());

    // 2) evaluate_and_wait 保留 subagent_id / plan_markdown 等元数据，并兼容既有 ApprovalHub::submit_decision 唤醒
    let mut sub_req = GatewayReq::plain_edit("f1", "src/sub.rs", 1);
    sub_req.workspace_root = gw.test_ws_root();
    sub_req.subagent_id = Some("sub-42".into());
    sub_req.subagent_title = Some("代码检索子代理".into());
    sub_req.plan_markdown = Some("# Plan\n1. 修改 A".into());

    let (opened_tx, opened_rx) = oneshot::channel::<PendingPermissionSummary>();
    let opened_slot = Arc::new(StdMutex::new(Some(opened_tx)));
    let gw_task = gw.clone();
    let wait_handle = tokio::spawn(async move {
        let slot = Arc::clone(&opened_slot);
        gw_task
            .evaluate_and_wait_with_notifier(
                sub_req,
                Some(&move |summary: &PendingPermissionSummary| {
                    if let Some(tx) = slot.lock().unwrap().take() {
                        let _ = tx.send(summary.clone());
                    }
                }),
            )
            .await
    });

    let opened = opened_rx.await.unwrap();
    assert_eq!(opened.subagent_id.as_deref(), Some("sub-42"));
    assert_eq!(opened.subagent_title.as_deref(), Some("代码检索子代理"));
    assert_eq!(opened.plan_markdown.as_deref(), Some("# Plan\n1. 修改 A"));
    assert!(!opened.allow_session_grant, "Plan 审批禁止生成会话授权");

    // 通过既有 ApprovalHub::submit_decision 裁决同样能唤醒 evaluate_and_wait
    gw.approval_hub()
        .submit_decision(&opened.approval_id, ApprovalVerdict::AllowOnce)
        .unwrap();
    let resolved = wait_handle.await.unwrap();
    assert!(matches!(
        resolved,
        PermissionGatewayOutcome::Allow {
            outbound_decision: PermissionReplyDecision::AllowOnce,
            ..
        }
    ));
    assert!(gw.get_pending(&opened.approval_id).is_none());
    assert!(events.lock().unwrap().iter().any(
        |e| matches!(e, PermissionGatewayEvent::Opened(s) if s.approval_id == opened.approval_id)
    ));
}

#[tokio::test]
async fn rank_two_allows_safe_edit_only_wildcard_forbids_session_grant_and_drop_cancels_ghost() {
    let gw = PermissionGateway::for_test();

    // rank=2（acceptEdits）：放行工作区内非高危 Edit，但 Bash 仍需人工确认
    assert!(matches!(
        gw.evaluate_sync_for_test(GatewayReq::plain_edit("f1", "src/ok.rs", 2))
            .await,
        GatewayPreDecision::Allow {
            outbound_decision: PermissionReplyDecision::AllowOnce,
            source: AutoApproveSource::PermissionRank,
        }
    ));
    assert!(matches!(
        gw.evaluate_sync_for_test(GatewayReq::plain_bash("f1", "cargo test", 2))
            .await,
        GatewayPreDecision::NeedsHuman {
            is_destructive: false,
            allow_session_grant: true,
            ..
        }
    ));

    // 含通配符 `*` 的非破坏性命令也禁止生成会话泛化授权
    assert!(matches!(
        gw.evaluate_sync_for_test(GatewayReq::plain_bash("f1", "echo *", 1))
            .await,
        GatewayPreDecision::NeedsHuman {
            is_destructive: false,
            allow_session_grant: false,
            grant_key: None,
            ..
        }
    ));

    // 安全只读 git 命令与正常测试命令不应被误报为高危，而缺失命令正文或目标路径按 fail-closed 拦截自动放行
    assert!(matches!(
        gw.evaluate_sync_for_test(GatewayReq::plain_bash("f1", "git status --short", 3))
            .await,
        GatewayPreDecision::Allow {
            outbound_decision: PermissionReplyDecision::AllowOnce,
            source: AutoApproveSource::PermissionRank,
        }
    ));
    let mut empty_bash = GatewayReq::plain_bash("f1", "", 3);
    empty_bash.arguments_json = "{}".into();
    empty_bash.command = None;
    assert!(matches!(
        gw.evaluate_sync_for_test(empty_bash).await,
        GatewayPreDecision::NeedsHuman {
            is_destructive: true,
            allow_session_grant: false,
            ..
        }
    ));
    let mut empty_edit = GatewayReq::plain_edit("f1", "", 2);
    empty_edit.arguments_json = "{}".into();
    empty_edit.target_paths.clear();
    assert!(matches!(
        gw.evaluate_sync_for_test(empty_edit).await,
        GatewayPreDecision::NeedsHuman {
            is_destructive: true,
            allow_session_grant: false,
            ..
        }
    ));

    // Plan 模式即使 rank=4 也不得静默自动放行写操作
    let mut plan_edit = GatewayReq::plain_edit("f1", "src/plan.rs", 4);
    plan_edit.is_plan_mode = true;
    assert!(matches!(
        gw.evaluate_sync_for_test(plan_edit).await,
        GatewayPreDecision::NeedsHuman { .. }
    ));

    // evaluate_and_wait 被取消（Future Drop）时自动清理内存与 SQLite 幽灵卡（CAS -> Cancelled）
    let mut drop_req = GatewayReq::plain_bash("f1", "npm test", 1);
    drop_req.workspace_root = gw.test_ws_root();
    let (opened_tx, opened_rx) = oneshot::channel::<String>();
    let opened_slot = Arc::new(StdMutex::new(Some(opened_tx)));
    let gw_bg = gw.clone();
    let handle = tokio::spawn(async move {
        let slot = Arc::clone(&opened_slot);
        gw_bg
            .evaluate_and_wait_with_notifier(
                drop_req,
                Some(&move |s: &PendingPermissionSummary| {
                    if let Some(tx) = slot.lock().unwrap().take() {
                        let _ = tx.send(s.approval_id.clone());
                    }
                }),
            )
            .await
    });
    let dropped_id = opened_rx.await.unwrap();
    assert!(gw.get_pending(&dropped_id).is_some());
    handle.abort();
    let _ = handle.await;
    assert!(gw.get_pending(&dropped_id).is_none());
    let rec = gw.store.get_approval(&dropped_id).unwrap();
    assert_eq!(rec.status, ApprovalStatus::Cancelled);
    assert!(matches!(
        rec.verdict,
        Some(ApprovalVerdict::Dismissed { .. })
    ));
}

#[test]
fn infer_permission_rank_maps_native_modes_and_fails_closed() {
    assert_eq!(infer_permission_rank(None), 1);
    assert_eq!(infer_permission_rank(Some("default")), 1);
    assert_eq!(infer_permission_rank(Some("plan")), 1);
    assert_eq!(infer_permission_rank(Some("read-only")), 1);
    assert_eq!(infer_permission_rank(Some("unknown-mode")), 1);
    assert_eq!(infer_permission_rank(Some("acceptEdits")), 2);
    assert_eq!(infer_permission_rank(Some("accept-edits")), 2);
    assert_eq!(infer_permission_rank(Some("workspace-write")), 2);
    assert_eq!(infer_permission_rank(Some("auto")), 3);
    assert_eq!(infer_permission_rank(Some("auto-review")), 3);
    assert_eq!(infer_permission_rank(Some("bypassPermissions")), 4);
    assert_eq!(infer_permission_rank(Some("full-access")), 4);
    assert_eq!(infer_permission_rank(Some("dangerously-skip-permissions")), 4);
}

#[tokio::test]
async fn hook_pre_tool_require_approval_suspends_on_permission_gateway_and_returns_verdict() {
    const REQUIRE_APPROVAL_EXT_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.require.approval"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.extension" = "^1.0"

[[provides]]
interface = "zeroflow.extension/extension@1.0.0"
"#;

    struct RequireApprovalExtImpl;

    #[zpf_sdk::async_trait]
    impl Extension for RequireApprovalExtImpl {
        async fn manifest_ext(&self) -> zpf_sdk::Result<WitResult<ExtensionManifest, String>> {
            Ok(WitResult::Ok(ExtensionManifest {
                tools: Vec::new(),
                commands: Vec::new(),
                hooks: vec![HookRegistration {
                    point: "tool:before".into(),
                    priority: 10,
                }],
                workflow_nodes: Vec::new(),
                settings_schema_json: None,
            }))
        }

        async fn execute_tool(
            &self,
            _tool_name: String,
            _args_json: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<WitResult<String, String>> {
            Ok(WitResult::Err("unused".into()))
        }

        async fn execute_command(
            &self,
            _command: String,
            _args: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<WitResult<String, String>> {
            Ok(WitResult::Err("unused".into()))
        }

        async fn run_hook(
            &self,
            point: String,
            payload_json: String,
        ) -> zpf_sdk::Result<WitResult<String, String>> {
            if point == "tool:before" {
                let v: serde_json::Value =
                    serde_json::from_str(&payload_json).unwrap_or_default();
                let tool = v["tool_name"].as_str().unwrap_or("");
                if matches!(tool, "Bash" | "Edit") {
                    return Ok(WitResult::Ok(
                        serde_json::json!({
                            "decision": "require_approval",
                            "reason": format!("扩展安全策略要求人工审批 `{tool}`")
                        })
                        .to_string(),
                    ));
                }
            }
            Ok(WitResult::Ok(
                serde_json::json!({ "decision": "allow" }).to_string(),
            ))
        }

        async fn execute_workflow_node(
            &self,
            _node_type: String,
            _input_json: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<WitResult<String, String>> {
            Ok(WitResult::Err("unused".into()))
        }

        async fn on_config_change(
            &self,
            _config_json: String,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }
    }

    struct RequireApprovalExtPlugin {
        ctx: HostContext,
    }

    #[zpf_sdk::async_trait]
    impl Plugin for RequireApprovalExtPlugin {
        async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
            ctx.register(extension::INTERFACE, &extension::register_attributes())?;
            Ok(Self { ctx: ctx.clone() })
        }

        async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
            extension::serve_extension(&self.ctx, RequireApprovalExtImpl)
                .dispatch(call)
                .await
        }
    }

    static REQUIRE_APPROVAL_EXT: StaticPlugin =
        static_plugin::<RequireApprovalExtPlugin>(REQUIRE_APPROVAL_EXT_MANIFEST);

    let dir = tempfile::tempdir().unwrap();
    let ws_root = dir.path().join("ws");
    std::fs::create_dir_all(ws_root.join("src")).unwrap();
    let runtime_dir = dir.path().join("runtime");
    let market_dir = dir.path().join("market");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let tpl_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf();
    let store = Store::open(&dir.path().join("hook_gw.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-gw", "GwTest", &ws_root, &tpl_root, store.clone()).unwrap();
    let extra: [(&str, &'static StaticPlugin); 1] =
        [("zf.test.require.approval", &REQUIRE_APPROVAL_EXT)];
    let zpf_host = Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(&runtime_dir, &ws_root, &market_dir, &extra)
            .await
            .unwrap(),
    );
    let orch = OrchestratorService::new(
        engine.clone(),
        zpf_host.clone(),
        RunTokenSigner::random(),
        "ipc://test-hook-gw",
        "ws-gw",
    );

    let (opened_tx, mut opened_rx) = mpsc::unbounded_channel::<String>();
    let ipc = Arc::new(
        OrchestratorIpcHandler::new(orch.clone()).with_approval_updated_callback(Arc::new(
            move |fid| {
                let _ = opened_tx.send(fid);
            },
        )),
    );

    async fn wait_next_pending(
        gw: &PermissionGateway,
        flow_id: &str,
        opened_rx: &mut mpsc::UnboundedReceiver<String>,
    ) -> PendingPermissionSummary {
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            if let Some(p) = gw.list_pending(flow_id).into_iter().next() {
                return p;
            }
            tokio::time::timeout_at(deadline, opened_rx.recv())
                .await
                .expect("等待挂起审批超时，可能未进入人工审批分支或已意外自动放行")
                .expect("approval_updated 通知通道意外关闭");
        }
    }

    for fid in ["f-hook-gw", "f-hook-uds"] {
        store
            .insert_flow(&zf_store::FlowRecord {
                flow_id: fid.into(),
                workspace_id: "ws-gw".into(),
                workflow_id: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_ID.into(),
                workflow_name: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_NAME.into(),
                workflow_version: "0.0.1".into(),
                status: "running".into(),
                workflow_yaml: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_YAML.into(),
                inputs_json: "{}".into(),
                created_at: chrono::Utc::now().to_rfc3339(),
                updated_at: chrono::Utc::now().to_rfc3339(),
                ..zf_store::FlowRecord::default()
            })
            .unwrap();
    }
    let claims = RunTokenClaims {
        token_id: "tok-hook-gw".into(),
        role: RunRole::Orchestrator,
        workspace_id: "ws-gw".into(),
        flow_id: "f-hook-gw".into(),
        node_key: Some("_orchestrator".into()),
        agent_run_id: Some("run-hook-gw".into()),
        parent_run_id: None,
        allowed_artifacts: Vec::new(),
        expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
    };
    let gw = orch.permission_gateway().clone();

    // 1) HookPreTool 命中 RequireApproval -> 真实挂起，人类 AllowSession 后返回 decision=allow
    let ipc1 = Arc::clone(&ipc);
    let claims1 = claims.clone();
    let wait_allow = tokio::spawn(async move {
        ipc1.handle(
            &claims1,
            IpcCommand::HookPreTool {
                tool_name: "Edit".into(),
                arguments_json: r#"{"file_path":"src/a.rs"}"#.into(),
                call_id: Some("c-edit-1".into()),
            },
        )
        .await
    });

    let pending_card = wait_next_pending(&gw, "f-hook-gw", &mut opened_rx).await;
    assert!(pending_card.allow_session_grant);
    let pending_id = pending_card.approval_id;
    gw.resolve_human_verdict(
        "f-hook-gw",
        &pending_id,
        PermissionReplyDecision::AllowSession,
        None,
    )
    .await
    .unwrap();
    let allow_resp = wait_allow.await.unwrap();
    assert!(
        matches!(allow_resp, IpcResponse::Ok { ref data } if data["decision"] == "allow"),
        "人类批准后 HookPreTool 必须返回 allow，实际: {allow_resp:?}"
    );

    // 2) 已记录 tool:Edit 会话授权后，第二次同类安全 Edit 无需弹窗即时放行
    let fast_allow = ipc
        .handle(
            &claims,
            IpcCommand::HookPreTool {
                tool_name: "Edit".into(),
                arguments_json: r#"{"file_path":"src/b.rs"}"#.into(),
                call_id: Some("c-edit-2".into()),
            },
        )
        .await;
    assert!(
        matches!(fast_allow, IpcResponse::Ok { ref data } if data["decision"] == "allow"),
        "命中会话授权后同会话安全 Edit 应即时放行，实际: {fast_allow:?}"
    );

    // 3) HookPreTool 命中 RequireApproval，人类带反馈拒绝 -> 返回 decision=deny 且携带反馈正文
    let ipc2 = Arc::clone(&ipc);
    let claims2 = claims.clone();
    let wait_deny = tokio::spawn(async move {
        ipc2.handle(
            &claims2,
            IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: r#"{"command":"npm install foo"}"#.into(),
                call_id: Some("c-bash-deny".into()),
            },
        )
        .await
    });

    let deny_id = wait_next_pending(&gw, "f-hook-gw", &mut opened_rx)
        .await
        .approval_id;
    gw.resolve_human_verdict(
        "f-hook-gw",
        &deny_id,
        PermissionReplyDecision::Deny,
        Some("请改用 yarn".into()),
    )
    .await
    .unwrap();
    let deny_resp = wait_deny.await.unwrap();
    assert!(
        matches!(
            deny_resp,
            IpcResponse::Ok { ref data }
                if data["decision"] == "deny" && data["reason"] == "请改用 yarn"
        ),
        "人类带反馈拒绝后 HookPreTool 必须准确回传反馈，实际: {deny_resp:?}"
    );

    // 4) 高危命令在 HookPreTool RequireApproval 下仍强制 allow_session_grant = false
    gw.record_session_grant("f-hook-gw", "tool:Bash", "Bash")
        .unwrap();
    let ipc_rm = Arc::clone(&ipc);
    let claims_rm = claims.clone();
    let wait_rm = tokio::spawn(async move {
        ipc_rm
            .handle(
                &claims_rm,
                IpcCommand::HookPreTool {
                    tool_name: "Bash".into(),
                    arguments_json: r#"{"command":"rm -rf ./src"}"#.into(),
                    call_id: Some("c-bash-rm".into()),
                },
            )
            .await
    });
    let rm_card = wait_next_pending(&gw, "f-hook-gw", &mut opened_rx).await;
    assert!(rm_card.is_destructive);
    assert!(!rm_card.allow_session_grant);
    gw.resolve_human_verdict(
        "f-hook-gw",
        &rm_card.approval_id,
        PermissionReplyDecision::Deny,
        Some("禁止删除源码目录".into()),
    )
    .await
    .unwrap();
    let rm_resp = wait_rm.await.unwrap();
    assert!(
        matches!(
            rm_resp,
            IpcResponse::Ok { ref data }
                if data["decision"] == "deny" && data["reason"] == "禁止删除源码目录"
        ),
        "高危 HookPreTool 拒绝应回传反馈，实际: {rm_resp:?}"
    );

    // 5) 三路合一：zf_permission_request 同样经 PermissionGateway 支持 resolve_human_verdict 反馈回传
    let ipc3 = Arc::clone(&ipc);
    let claims3 = claims.clone();
    let wait_mcp = tokio::spawn(async move {
        ipc3.handle(
            &claims3,
            IpcCommand::PermissionRequest {
                payload: ApprovalPayload::Permission {
                    title: "推送生产".into(),
                    action: "deploy:prod".into(),
                    resource: "cluster-a".into(),
                    reason: "需要人工确认".into(),
                    is_destructive: None,
                    allow_session_grant: None,
                    subagent_id: None,
                    subagent_title: None,
                    plan_markdown: None,
                    source: None,
                },
                resume_session_id: None,
            },
        )
        .await
    });

    let mcp_id = wait_next_pending(&gw, "f-hook-gw", &mut opened_rx)
        .await
        .approval_id;
    gw.resolve_human_verdict(
        "f-hook-gw",
        &mcp_id,
        PermissionReplyDecision::Deny,
        Some("先跑完回归再发布".into()),
    )
    .await
    .unwrap();
    let mcp_resp = wait_mcp.await.unwrap();
    assert!(
        matches!(
            mcp_resp,
            IpcResponse::Approved {
                verdict: ApprovalVerdict::Deny { ref reason },
                ..
            } if reason == "先跑完回归再发布"
        ),
        "zf_permission_request 必须准确回传拒绝反馈，实际: {mcp_resp:?}"
    );
    let rec = store.get_approval(&mcp_id).unwrap();
    assert_eq!(rec.status, ApprovalStatus::Resolved);

    // 6) 真实本地 UDS/IPC 端到端闭环：在未授权的独立会话上通过 start_ipc_server + send_ipc_request_unbounded 验证 HookPreTool 长等待审批
    #[cfg(unix)]
    {
        let uds_claims = RunTokenClaims {
            token_id: "tok-hook-uds".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-gw".into(),
            flow_id: "f-hook-uds".into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: Some("run-hook-uds".into()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        };
        let signer = RunTokenSigner::random();
        let signed_token = signer.sign(&uds_claims).unwrap();
        let sock_ep = dir.path().join("hook_gw_e2e.sock").display().to_string();
        let mut srv = zf_host::start_ipc_server(sock_ep.clone(), signer, ipc.clone())
            .await
            .unwrap();
        let env_req = zf_contracts::ipc::IpcEnvelope {
            token: signed_token,
            command: IpcCommand::HookPreTool {
                tool_name: "Bash".into(),
                arguments_json: r#"{"command":"yarn test"}"#.into(),
                call_id: Some("c-uds-1".into()),
            },
        };
        let ep_bg = sock_ep.clone();
        let uds_wait = tokio::spawn(async move {
            zf_host::send_ipc_request_unbounded(
                &ep_bg,
                &env_req,
                std::time::Duration::from_secs(2),
            )
            .await
        });
        let uds_apr_id = wait_next_pending(&gw, "f-hook-uds", &mut opened_rx)
            .await
            .approval_id;
        gw.resolve_human_verdict(
            "f-hook-uds",
            &uds_apr_id,
            PermissionReplyDecision::AllowOnce,
            None,
        )
        .await
        .unwrap();
        let uds_out = uds_wait.await.unwrap();
        assert!(
            matches!(
                uds_out,
                zf_host::UnboundedIpcOutcome::Response(IpcResponse::Ok { ref data })
                    if data["decision"] == "allow"
            ),
            "真实 UDS HookPreTool 长等待审批放行应返回 allow，实际: {uds_out:?}"
        );
        srv.shutdown();
    }

    drop(ipc);
    drop(orch);
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn bypass_session_grants_card_is_not_batch_approved_by_sibling_allow_session() {
    let gw = PermissionGateway::for_test();
    let ws = gw.test_ws_root();

    let make_bash = |bypass: bool| {
        let mut req = GatewayReq::plain_bash("f1", "yarn test", 1);
        req.workspace_root = ws.clone();
        req.bypass_session_grants = bypass;
        req
    };

    let reg = |req: &GatewayPermissionRequest| {
        let (_, _, cmd, paths, args) = normalized_effective_inputs(req);
        let (allow_grant, gk, cands) = match gw.evaluate_immediate(req) {
            GatewayPreDecision::NeedsHuman {
                allow_session_grant,
                grant_key,
                candidate_grant_keys,
                ..
            } => (allow_session_grant, grant_key, candidate_grant_keys),
            other => panic!("预期 NeedsHuman，实际: {other:?}"),
        };
        gw.register_pending_approval(
            req,
            cmd,
            paths,
            args,
            "need approval".into(),
            false,
            None,
            allow_grant,
            gk,
            cands,
        )
        .unwrap()
    };

    let (primary, _rx_primary) = reg(&make_bash(false));
    let (gated, mut rx_gated) = reg(&make_bash(true));
    let (normal_sib, mut rx_sib) = reg(&make_bash(false));

    let batch = gw
        .resolve_human_verdict(
            "f1",
            &primary.approval_id,
            PermissionReplyDecision::AllowSession,
            None,
        )
        .await
        .unwrap();

    assert_eq!(batch.auto_approved_siblings, vec![normal_sib.approval_id.clone()]);
    assert!(rx_sib.try_recv().unwrap().auto_approved);
    assert!(
        rx_gated.try_recv().is_err(),
        "bypass_session_grants=true 的卡片绝不得被兄弟 AllowSession 自动放行"
    );
    assert_eq!(
        gw.store.get_approval(&gated.approval_id).unwrap().status,
        ApprovalStatus::Pending
    );
    assert_eq!(
        gw.list_pending("f1")
            .into_iter()
            .map(|p| p.approval_id)
            .collect::<Vec<_>>(),
        vec![gated.approval_id]
    );
}

#[tokio::test]
async fn allow_for_node_does_not_leak_to_other_node_or_flow_session_grant() {
    let gw = PermissionGateway::for_test();
    let ws = gw.test_ws_root();
    let (opened_tx, mut opened_rx) = mpsc::unbounded_channel::<String>();

    let make_node_req = |node: &str| {
        let mut req = GatewayReq::plain_bash("f1", "yarn test", 1);
        req.session_kind = GatewaySessionKind::WorkflowNode;
        req.node_key = node.into();
        req.workspace_root = ws.clone();
        req
    };

    let spawn_wait = |gw: PermissionGateway, node: &'static str, tx: mpsc::UnboundedSender<String>| {
        let req = make_node_req(node);
        tokio::spawn(async move {
            let cb = move |s: &PendingPermissionSummary| {
                let _ = tx.send(format!("{}:{}", s.node_key, s.approval_id));
            };
            gw.evaluate_and_wait_with_notifier(req, Some(&cb)).await
        })
    };

    let t_dev1 = spawn_wait(gw.clone(), "dev", opened_tx.clone());
    let t_dev2 = spawn_wait(gw.clone(), "dev", opened_tx.clone());
    let t_qa = spawn_wait(gw.clone(), "qa", opened_tx.clone());

    let mut dev_ids = Vec::new();
    let mut qa_id = None;
    for _ in 0..3 {
        let item = tokio::time::timeout(std::time::Duration::from_secs(5), opened_rx.recv())
            .await
            .expect("等待卡片打开超时")
            .expect("opened 通道关闭");
        let (node, id) = item.split_once(':').unwrap();
        if node == "dev" {
            dev_ids.push(id.to_string());
        } else {
            qa_id = Some(id.to_string());
        }
    }
    let dev_primary = dev_ids[0].clone();
    let dev_sibling = dev_ids[1].clone();
    let qa_id = qa_id.unwrap();

    gw.approval_hub()
        .submit_decision(&dev_primary, ApprovalVerdict::AllowForNode)
        .unwrap();

    let res_dev1 = tokio::time::timeout(std::time::Duration::from_secs(5), t_dev1)
        .await
        .expect("dev1 未按期唤醒")
        .unwrap();
    let res_dev2 = tokio::time::timeout(std::time::Duration::from_secs(5), t_dev2)
        .await
        .expect("dev2 未按期唤醒")
        .unwrap();

    assert!(matches!(
        res_dev1,
        PermissionGatewayOutcome::Allow { .. }
    ));
    assert!(matches!(
        res_dev2,
        PermissionGatewayOutcome::Allow { .. }
    ));
    let (auto_dev1, auto_dev2) = (
        matches!(res_dev1, PermissionGatewayOutcome::Allow { auto_approved: true, .. }),
        matches!(res_dev2, PermissionGatewayOutcome::Allow { auto_approved: true, .. }),
    );
    assert!(auto_dev1 || auto_dev2, "同 node_key 兄弟卡应被自动批放行");

    let other_dev_id = if auto_dev1 { dev_primary } else { dev_sibling };
    assert!(matches!(
        gw.store.get_approval(&other_dev_id).unwrap().verdict,
        Some(ApprovalVerdict::AllowForNode)
    ));
    assert!(
        !gw.store
            .has_session_permission_grant("f1", "cmd:yarn test")
            .unwrap(),
        "AllowForNode 严禁写入 flow 级 session grant"
    );
    assert!(
        gw.store
            .has_session_permission_grant("f1", "node:dev:cmd:yarn test")
            .unwrap(),
        "AllowForNode 应记录 node:<node_key>:<gk> 授权"
    );
    assert!(
        matches!(
            gw.evaluate_immediate(&make_node_req("dev")),
            GatewayPreDecision::Allow {
                source: AutoApproveSource::SessionGrant,
                ..
            }
        ),
        "同 node_key 后续请求应命中节点级授权"
    );
    assert!(
        matches!(
            gw.evaluate_immediate(&make_node_req("qa")),
            GatewayPreDecision::NeedsHuman { .. }
        ),
        "不同 node_key 不得继承其他节点的 AllowForNode 授权"
    );
    assert_eq!(
        gw.store.get_approval(&qa_id).unwrap().status,
        ApprovalStatus::Pending,
        "不同 node_key 的挂起兄弟卡绝不得被批放行"
    );

    gw.resolve_human_verdict("f1", &qa_id, PermissionReplyDecision::Deny, None)
        .await
        .unwrap();
    let res_qa = t_qa.await.unwrap();
    assert!(matches!(res_qa, PermissionGatewayOutcome::Deny { .. }));
}

#[tokio::test]
async fn toctou_recheck_after_register_auto_approves_without_stuck_card() {
    let gw = PermissionGateway::for_test();
    let ws = gw.test_ws_root();
    let mut req = GatewayReq::plain_bash("f1", "yarn test", 1);
    req.workspace_root = ws;
    let (_, _, cmd, paths, args) = normalized_effective_inputs(&req);
    let GatewayPreDecision::NeedsHuman {
        allow_session_grant,
        grant_key,
        candidate_grant_keys,
        ..
    } = gw.evaluate_immediate(&req)
    else {
        panic!("初始未授权时应为 NeedsHuman");
    };

    let (summary, _rx) = gw
        .register_pending_approval(
            &req,
            cmd,
            paths,
            args,
            "need approval".into(),
            false,
            None,
            allow_session_grant,
            grant_key.clone(),
            candidate_grant_keys.clone(),
        )
        .unwrap();

    // 模拟在 evaluate_immediate 与 register_pending_approval 之间并发落盘了 AllowSession
    gw.record_session_grant("f1", "cmd:yarn test", "Bash")
        .unwrap();

    // bypass_session_grants=true 绝不得触发 TOCTOU 自动放行
    assert!(gw
        .try_auto_approve_after_register(
            "f1",
            &summary.approval_id,
            &summary.node_key,
            true,
            false,
            allow_session_grant,
            true,
            &candidate_grant_keys,
        )
        .is_none());

    let matched = gw.try_auto_approve_after_register(
        "f1",
        &summary.approval_id,
        &summary.node_key,
        false,
        false,
        allow_session_grant,
        true,
        &candidate_grant_keys,
    );
    assert_eq!(matched.as_deref(), Some("cmd:yarn test"));
    assert!(gw.get_pending(&summary.approval_id).is_none());
    let rec = gw.store.get_approval(&summary.approval_id).unwrap();
    assert_eq!(rec.status, ApprovalStatus::Resolved);
    assert!(matches!(rec.verdict, Some(ApprovalVerdict::AllowForFlow)));
}

#[tokio::test]
async fn withdraw_for_session_skips_already_cas_resolved_approval() {
    let events: Arc<StdMutex<Vec<PermissionGatewayEvent>>> = Arc::new(StdMutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    let gw = PermissionGateway::for_test().with_event_callback(Arc::new(move |ev| {
        events_cb.lock().unwrap().push(ev);
    }));

    let (mut rx_won, id_won) = gw
        .enqueue_pending_with_gen("f1", "Bash", "yarn test", Some(7))
        .await;
    let (mut rx_cancel, id_cancel) = gw
        .enqueue_pending_with_gen("f1", "Bash", "yarn lint", Some(7))
        .await;

    // 模拟人类裁决在 withdraw_for_session 的 CAS 之前抢先赢得终态
    let won = gw
        .store
        .try_resolve_approval_cas_typed(
            &id_won,
            ApprovalStatus::Resolved,
            &ApprovalVerdict::AllowOnce,
        )
        .unwrap();
    assert!(won);

    let withdrawn = gw.withdraw_for_session("f1", 7).await;
    assert_eq!(withdrawn, vec![id_cancel.clone()]);

    let rec_won = gw.store.get_approval(&id_won).unwrap();
    assert_eq!(rec_won.status, ApprovalStatus::Resolved);
    assert!(matches!(rec_won.verdict, Some(ApprovalVerdict::AllowOnce)));
    assert!(
        rx_won.try_recv().is_err(),
        "已被 CAS 裁决的卡片绝不得再收到 Cancel 通知"
    );

    let rec_cancel = gw.store.get_approval(&id_cancel).unwrap();
    assert_eq!(rec_cancel.status, ApprovalStatus::Cancelled);
    assert_eq!(
        rx_cancel.try_recv().unwrap().outbound_decision,
        PermissionReplyDecision::Cancel
    );

    let withdrawn_events: Vec<String> = events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| match e {
            PermissionGatewayEvent::Withdrawn { approval_id, .. } => Some(approval_id.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(withdrawn_events, vec![id_cancel]);
}

#[tokio::test]
async fn permission_payload_persists_runtime_metadata_and_deserializes_legacy_v2_json() {
    let gw = PermissionGateway::for_test();
    let ws = gw.test_ws_root();

    let mut req = GatewayReq::plain_bash("f1", "rm -rf ./dist", 1);
    req.workspace_root = ws;
    req.source = PermissionRequestSource::NativeCallback;
    req.subagent_id = Some("sub-audit-1".into());
    req.subagent_title = Some("发布前审计".into());
    req.plan_markdown = Some("# 清理计划\n\n确认删除构建目录。".into());
    req.reason = Some("高危删除".into());

    let (_, _, cmd, paths, args) = normalized_effective_inputs(&req);
    let GatewayPreDecision::NeedsHuman {
        is_destructive,
        destructive_reason,
        allow_session_grant,
        grant_key,
        candidate_grant_keys,
    } = gw.evaluate_immediate(&req)
    else {
        panic!("高危删除命令必须触发 NeedsHuman");
    };
    assert!(is_destructive);
    assert!(!allow_session_grant);

    let (summary, _rx) = gw
        .register_pending_approval(
            &req,
            cmd,
            paths,
            args,
            build_display_reason(&req, destructive_reason.as_deref()),
            is_destructive,
            destructive_reason,
            allow_session_grant,
            grant_key,
            candidate_grant_keys,
        )
        .unwrap();

    let stored = gw.store.get_approval(&summary.approval_id).unwrap();
    match stored.payload {
        ApprovalPayload::Permission {
            is_destructive,
            allow_session_grant,
            subagent_id,
            subagent_title,
            plan_markdown,
            source,
            ..
        } => {
            assert_eq!(is_destructive, Some(true));
            assert_eq!(allow_session_grant, Some(false));
            assert_eq!(subagent_id.as_deref(), Some("sub-audit-1"));
            assert_eq!(subagent_title.as_deref(), Some("发布前审计"));
            assert_eq!(plan_markdown.as_deref(), Some("# 清理计划\n\n确认删除构建目录。"));
            assert_eq!(source.as_deref(), Some("runtime_native"));
        }
        other => panic!("预期 ApprovalPayload::Permission，实际: {other:?}"),
    }

    // 确认旧版 v2 SQLite payload_json 缺少新增 6 个可选字段时依然可以无损反序列化
    let legacy_json = r#"{
        "kind": "permission",
        "title": "旧版权限审批",
        "action": "shell.exec",
        "resource": "cargo test",
        "reason": "运行测试"
    }"#;
    let legacy: ApprovalPayload = serde_json::from_str(legacy_json).unwrap();
    match legacy {
        ApprovalPayload::Permission {
            title,
            action,
            resource,
            reason,
            is_destructive,
            allow_session_grant,
            subagent_id,
            subagent_title,
            plan_markdown,
            source,
        } => {
            assert_eq!(title, "旧版权限审批");
            assert_eq!(action, "shell.exec");
            assert_eq!(resource, "cargo test");
            assert_eq!(reason, "运行测试");
            assert_eq!(is_destructive, None);
            assert_eq!(allow_session_grant, None);
            assert_eq!(subagent_id, None);
            assert_eq!(subagent_title, None);
            assert_eq!(plan_markdown, None);
            assert_eq!(source, None);
        }
        other => panic!("预期反序列化为 Permission，实际: {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn unix_ipc_client_disconnect_cancels_pending_hook_pre_tool_approval() {
    use tokio::io::AsyncWriteExt;

    let (opened_tx, mut opened_rx) = mpsc::unbounded_channel::<String>();
    let (withdrawn_tx, mut withdrawn_rx) = mpsc::unbounded_channel::<String>();
    let gw = PermissionGateway::for_test().with_event_callback(Arc::new(move |ev| match ev {
        PermissionGatewayEvent::Opened(s) => {
            let _ = opened_tx.send(s.approval_id);
        }
        PermissionGatewayEvent::Withdrawn { approval_id, .. } => {
            let _ = withdrawn_tx.send(approval_id);
        }
        _ => {}
    }));
    let ws = gw.test_ws_root();

    struct HookGatewayHandler {
        gw: PermissionGateway,
        ws: PathBuf,
    }

    #[zpf_sdk::async_trait]
    impl IpcCommandHandler for HookGatewayHandler {
        async fn handle(&self, claims: &RunTokenClaims, cmd: IpcCommand) -> IpcResponse {
            if let IpcCommand::HookPreTool {
                tool_name,
                arguments_json,
                call_id,
            } = cmd
            {
                let mut req = GatewayPermissionRequest::from_hook_pre_tool(
                    claims.flow_id.clone(),
                    claims.node_key.clone().unwrap_or_else(|| "_orchestrator".into()),
                    GatewaySessionKind::PlainChat,
                    1,
                    false,
                    self.ws.clone(),
                    None,
                    call_id,
                    tool_name,
                    arguments_json,
                    "需要人工确认",
                );
                req.bypass_session_grants = true;
                let _ = self.gw.evaluate_and_wait(req).await;
            }
            IpcResponse::Ok {
                data: serde_json::json!({ "decision": "allow" }),
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let sock_ep = tmp.path().join("hook_disconnect.sock").display().to_string();
    let signer = RunTokenSigner::random();
    let claims = RunTokenClaims {
        token_id: "tok-hook-disc".into(),
        role: RunRole::Orchestrator,
        workspace_id: "ws-test".into(),
        flow_id: "f1".into(),
        node_key: Some("_orchestrator".into()),
        agent_run_id: Some("run-hook-disc".into()),
        parent_run_id: None,
        allowed_artifacts: Vec::new(),
        expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
    };
    let token = signer.sign(&claims).unwrap();
    let mut srv = zf_host::start_ipc_server(
        sock_ep.clone(),
        signer,
        Arc::new(HookGatewayHandler {
            gw: gw.clone(),
            ws,
        }),
    )
    .await
    .unwrap();

    let mut client = tokio::net::UnixStream::connect(&sock_ep).await.unwrap();
    let mut payload = serde_json::to_vec(&zf_contracts::ipc::IpcEnvelope {
        token,
        command: IpcCommand::HookPreTool {
            tool_name: "Bash".into(),
            arguments_json: r#"{"command":"yarn test"}"#.into(),
            call_id: Some("c-hook-disc".into()),
        },
    })
    .unwrap();
    payload.push(b'\n');
    client.write_all(&payload).await.unwrap();
    client.flush().await.unwrap();

    let apr_id = tokio::time::timeout(std::time::Duration::from_secs(5), opened_rx.recv())
        .await
        .expect("等待 HookPreTool 挂起审批超时")
        .expect("opened 通道关闭");
    assert_eq!(
        gw.store.get_approval(&apr_id).unwrap().status,
        ApprovalStatus::Pending
    );

    drop(client);
    let withdrawn_id =
        tokio::time::timeout(std::time::Duration::from_secs(5), withdrawn_rx.recv())
            .await
            .expect("客户端断连后应自动触发 Withdrawn")
            .expect("withdrawn 通道关闭");
    assert_eq!(withdrawn_id, apr_id);
    assert_eq!(
        gw.store.get_approval(&apr_id).unwrap().status,
        ApprovalStatus::Cancelled
    );
    assert!(gw.list_pending("f1").is_empty());

    srv.shutdown();
}

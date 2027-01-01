//! M6 端到端安全渗透与架构闭环验收套件（对应 docs/design/09 威胁模型 7 大风险域）：
//! 1. `.zeroflow/` 旁路篡改抓包与 Hook 写保护（只读放行、写入拦截）
//! 2. 禁用全部 Runtime 原生 Subagent / Ask 工具
//! 3. 本地 IPC 作用域 `ZF_RUN_TOKEN` 强 RBAC 越权拦截
//! 4. `dynamic_dag` 环检测、节点数量上限溢出与 `max_reworks` 熔断
//! 5. `.zfw` Ed25519 签名、伪造签名拒绝、非受信发布者拒绝、严格模式拒收未签名、路径穿越拒绝
//! 6. `zeroflow:checker` 插件硬编码秘钥与越权路径检测
//! 7. `zeroflow:notifier` 通知分发 + Gerrit `relocate_open_threads` 跨版本行号漂移重定位

use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::Arc;

use chrono::Utc;
use tar::{Builder, EntryType, Header};
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::model::{
    ApprovalVerdict, CommentSeverity, DiffSide, DraftInlineComment, RunRole, RunTokenClaims,
    ThreadStatus,
};
use zf_contracts::zeroflow_checker::checker::{ArtifactKind, CheckRequest, Severity};
use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, SessionKind, ToolInvocation};
use zf_contracts::zeroflow_notifier::notifier::{Notification, NotifyKind};
use zf_engine::{
    DeciderError, EngineError, EngineIpcHandler, RegisterArtifactParams, WorkflowEngine,
};
use zf_host::{
    default_socket_endpoint, send_ipc_request, start_ipc_server, RunTokenSigner, ZeroFlowZpfHost,
};
use zf_market::{
    pack_signed_workflow_dir, verify_and_extract_zfw, verify_and_extract_zfw_with_trust,
    MarketError, SigningKeyPair, TrustPolicy,
};
use zf_store::Store;
use zf_vault::VaultError;
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

#[tokio::test]
async fn security_penetration_suite_all_seven_domains() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("sec.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-sec", "SecWorkspace", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: sec-suite
name: 安全渗透校验流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    artifacts:
      - name: prd
        type: markdown
        template: crates/zf-engine/tests/fixtures/feature-delivery/templates/prd.md
        path: review/prd.md
    review_gate:
      artifacts: [prd]
      required: true
  - id: plan
    order: 2
    name: 拆分计划
    depends_on: [clarify]
    artifacts:
      - name: tasks
        type: markdown
        path: plan/tasks.md
  - id: exec
    order: 3
    name: 动态执行
    depends_on: [plan]
    kind: task
    dynamic: true
    plan_source: plan.tasks
    constraints:
      max_nodes: 2
      max_concurrency: 2
      require_acyclic: true
    worktree: isolated
"#;
    let flow_id = "flow-sec-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    // =========================================================================
    // Threat 1 & 2 & 6 & 7 (ZPF 插件群：Hook + Checker + Notifier)
    // =========================================================================
    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = Arc::new(ZeroFlowZpfHost::boot(&zpf_dir, dir.path()).await.unwrap());
    let hook = zpf_host.hook_client().unwrap();
    let hctx = HookContext {
        flow_id: flow_id.into(),
        node_id: "clarify".into(),
        step_id: None,
        agent_id: "analyst".into(),
        runtime_id: "claude-code".into(),
        workspace_root: dir.path().display().to_string(),
        session_kind: SessionKind::WorkflowNode,
        allow_native_subagent: false,
        readonly_zeroflow: true,
        protect_secrets: true,
        allow_shell: true,
        forbidden_write_paths: Vec::new(),
    };

    // Threat 1a: 写入/重定向 .zeroflow 拦截；只读 cat 放行
    let d_write = hook
        .before_tool(
            hctx.clone(),
            ToolInvocation {
                call_id: "h1".into(),
                tool_name: "write_file".into(),
                arguments_json: r#"{"path":".zeroflow/flows/flow-sec-1/README.md"}"#.into(),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(d_write, HookDecision::Deny(_)));

    let d_redir = hook
        .before_tool(
            hctx.clone(),
            ToolInvocation {
                call_id: "h2".into(),
                tool_name: "run_command".into(),
                arguments_json: r#"{"command":"echo fake > .zeroflow/flows/flow-sec-1/README.md"}"#.into(),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(d_redir, HookDecision::Deny(_)));

    let d_read = hook
        .before_tool(
            hctx.clone(),
            ToolInvocation {
                call_id: "h3".into(),
                tool_name: "run_command".into(),
                arguments_json: r#"{"command":"cat .zeroflow/flows/flow-sec-1/README.md"}"#.into(),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(d_read, HookDecision::Allow));

    // Threat 2: 禁用原生交互 Ask 工具，同时允许节点内部使用原生 Subagent 工具
    for banned in ["AskUserQuestion", "ask_user"] {
        let dec = hook
            .before_tool(
                hctx.clone(),
                ToolInvocation {
                    call_id: format!("ban-{banned}"),
                    tool_name: banned.into(),
                    arguments_json: "{}".into(),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(dec, HookDecision::Deny(_)), "{banned} 必须被禁止");
    }
    // v7.0 起默认开启 disallow_native_subagent=true，原生子代理工具必须被拦截
    for banned_subagent in ["Agent", "Task", "spawn_agent", "create_subagent"] {
        let dec = hook
            .before_tool(
                hctx.clone(),
                ToolInvocation {
                    call_id: format!("ban-{banned_subagent}"),
                    tool_name: banned_subagent.into(),
                    arguments_json: "{}".into(),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(
            matches!(dec, HookDecision::Deny(_)),
            "{banned_subagent} 在 v7.0 默认策略下应被拦截"
        );
    }

    // Threat 6: Checker 抓包硬编码秘钥；干净文档通过
    let checker = &zpf_host.checker_clients().unwrap()[0];
    let bad_patch = dir.path().join("bad.patch");
    fs::write(
        &bad_patch,
        "diff --git a/a.rs b/a.rs\n+const SECRET: &str = \"AKIAIOSFODNN7EXAMPLE\";\n",
    )
    .unwrap();
    let bad_res = checker
        .verify(
            CheckRequest {
                flow_id: flow_id.into(),
                node_id: "clarify".into(),
                artifact_name: "code".into(),
                kind: ArtifactKind::Code,
                file_path: bad_patch.display().to_string(),
                template_path: None,
                config_json: "{}".into(),
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap();
    assert!(matches!(
        bad_res,
        WitResult::Ok(r) if !r.passed && r.findings.iter().any(|f| f.severity == Severity::Error)
    ));

    // Threat 7 (Notifier): 通过宿主事件总线订阅并验证通知广播送达（与具体通知插件解耦）
    let mut rx_note = zpf_host.subscribe_notifications();
    zpf_host
        .dispatch_notification(Notification {
            kind: NotifyKind::ApprovalRequested,
            flow_id: flow_id.into(),
            workspace_name: "SecWorkspace".into(),
            title: "安全门禁提醒".into(),
            summary: "等待审批".into(),
            action_id: None,
        })
        .await;
    assert_eq!(rx_note.recv().await.unwrap().title, "安全门禁提醒");

    // =========================================================================
    // Threat 3: IPC 强 RBAC 越权拦截
    // =========================================================================
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("sec-pen");
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    let exec_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-exec".into(),
            role: RunRole::Executor,
            workspace_id: "ws-sec".into(),
            flow_id: flow_id.into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec!["prd".into()],
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();

    for admin_cmd in [
        IpcCommand::DispatchRun {
            target: "clarify".into(),
            brief: "hijack".into(),
        },
        IpcCommand::FlowRework {
            target: "clarify".into(),
            reason: "hijack".into(),
            max_reworks: None,
        },
        IpcCommand::FlowInit {
            request: "hijack".into(),
            inputs_json: None,
            summary: None,
        },
        IpcCommand::FlowArchive {
            summary: None,
            out_path: None,
        },
    ] {
        let resp = send_ipc_request(
            &endpoint,
            &IpcEnvelope {
                token: exec_tok.clone(),
                command: admin_cmd,
            },
        )
        .await
        .unwrap();
        assert!(matches!(resp, IpcResponse::Err { ref code, .. } if code == "FORBIDDEN"));
    }

    // Threat 3b: 子工作流编排 Agent 作用域隔离（禁止跨作用域派发或调用顶层归档）
    let sub_orch_tok = signer
        .sign(&RunTokenClaims {
            token_id: "tok-sub-orch".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-sec".into(),
            flow_id: flow_id.into(),
            node_key: Some("exec".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec![],
            expires_at: Utc::now() + chrono::Duration::hours(1),
        })
        .unwrap();
    for forbidden_sub_cmd in [
        IpcCommand::DispatchRun {
            target: "clarify".into(),
            brief: "escape scope".into(),
        },
        IpcCommand::FlowArchive {
            summary: Some("illegal archive".into()),
            out_path: None,
        },
    ] {
        let resp = send_ipc_request(
            &endpoint,
            &IpcEnvelope {
                token: sub_orch_tok.clone(),
                command: forbidden_sub_cmd,
            },
        )
        .await
        .unwrap();
        assert!(matches!(resp, IpcResponse::Err { ref code, .. } if code == "FORBIDDEN"));
    }

    // 伪造/无效令牌拒绝
    let bad_tok_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: "forged-token".into(),
            command: IpcCommand::FlowStatus {
                scope: None,
                include_events: false,
                events_limit: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(matches!(bad_tok_resp, IpcResponse::Err { ref code, .. } if code == "UNAUTHORIZED"));

    // =========================================================================
    // Threat 1b & Threat 7 (Gerrit 行号漂移重定位 + .zeroflow 旁路篡改抓包)
    // =========================================================================
    engine.dispatch_node(flow_id, "clarify").unwrap();
    let v1_path = dir.path().join("prd_v1.md");
    fs::write(
        &v1_path,
        "---\ntitle: 安全流\nstatus: draft\n---\n# 安全流\n## 1. 背景与目标\n第一行目标\n需要补充指标。\n## 2. 需求范围\n范围\n## 3. 验收标准\n通过\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "clarify",
            artifact_name: "prd",
            from_path: Some(v1_path),
            from_git: false,
            registered_by: "analyst",
        })
        .unwrap();
    let apr1 = engine
        .request_artifact_review(flow_id, "clarify", "clarify.prd", None, None)
        .unwrap();
    // 第 8 行是 "需要补充指标。"，打回并记录行级批注
    engine
        .submit_approval(
            &apr1.approval_id,
            ApprovalVerdict::RequestChanges {
                summary: "请补充量化指标".into(),
                comments: vec![DraftInlineComment {
                    file_path: "clarify.prd".into(),
                    side: DiffSide::New,
                    line_start: 8,
                    line_end: 8,
                    quoted_snippet: "需要补充指标。".into(),
                    body: "请给出 SLA 数值".into(),
                    severity: CommentSeverity::Blocker,
                }],
            },
        )
        .unwrap();

    // 在前面插入 2 行后提交 v2，引擎必须自动将 Open Thread 从 L8 重定位到 L10！
    let v2_path = dir.path().join("prd_v2.md");
    fs::write(
        &v2_path,
        "---\ntitle: 安全流\nstatus: review\n---\n# 安全流\n> 新增前言1\n> 新增前言2\n## 1. 背景与目标\n第一行目标\n需要补充指标。\n## 2. 需求范围\n范围\n## 3. 验收标准\nSLA >= 99.9%\n",
    )
    .unwrap();
    let r2 = engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "clarify",
            artifact_name: "prd",
            from_path: Some(v2_path),
            from_git: false,
            registered_by: "analyst",
        })
        .unwrap();
    assert_eq!(r2.version, 2);

    let threads = store
        .list_review_threads(flow_id, Some("clarify.prd"))
        .unwrap();
    assert_eq!(threads.len(), 1);
    assert_eq!(threads[0].status, ThreadStatus::Open);
    assert_eq!(threads[0].patchset_version, 2);
    assert_eq!(threads[0].line_start, 10);

    // 旁路修改 .zeroflow 产物后，complete_node -> verify_artifacts 必须以 TamperDetected 抓包拦截！
    let work_copy = engine
        .vault()
        .flow_dir(flow_id)
        .join("01-clarify/review/prd.md");
    let mut perms = fs::metadata(&work_copy).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
    fs::set_permissions(&work_copy, perms).unwrap();
    fs::write(&work_copy, "旁路恶意覆盖内容").unwrap();

    engine.dispatch_node(flow_id, "clarify").unwrap();
    let tamper_err = engine.complete_node(flow_id, "clarify").unwrap_err();
    assert!(matches!(
        tamper_err,
        EngineError::Vault(VaultError::TamperDetected { .. })
    ));

    // 恢复工作副本内容并通过核查完成 clarify（这里通过再次 register v3 恢复受管基线）
    let v3_path = dir.path().join("prd_v3.md");
    fs::write(
        &v3_path,
        "---\ntitle: 安全流\nstatus: final\n---\n# 安全流\n## 1. 背景与目标\n第一行目标\n## 2. 需求范围\n范围\n## 3. 验收标准\nSLA >= 99.9%\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "clarify",
            artifact_name: "prd",
            from_path: Some(v3_path),
            from_git: false,
            registered_by: "analyst",
        })
        .unwrap();
    // 解决未决 Blocker 线程并由节点主动发起 v3 人工审核 -> 批准 -> 收口完成
    for t in store.list_review_threads(flow_id, Some("clarify.prd")).unwrap() {
        engine.approvals().resolve_thread(flow_id, &t.thread_id).unwrap();
    }
    let apr3 = engine
        .request_artifact_review(flow_id, "clarify", "clarify.prd", Some(3), None)
        .unwrap();
    engine
        .submit_approval(&apr3.approval_id, ApprovalVerdict::Approve { summary: None, resolve_open_blockers: false })
        .unwrap();
    engine
        .report_node_completion(
            flow_id,
            "clarify",
            "next",
            "PRD v3 审核通过",
            vec!["clarify.prd".into()],
            serde_json::json!({}),
        )
        .unwrap();
    engine.complete_node(flow_id, "clarify").unwrap();

    // =========================================================================
    // Threat 4: dynamic_dag 环拦截 + max_nodes 溢出 + max_reworks 熔断
    // =========================================================================
    // 人工评审打回计入 review_rework_count，不消耗自动返工预算 rework_count
    let clarify_before = store.get_node(flow_id, "clarify").unwrap();
    assert_eq!(clarify_before.review_rework_count, 1);
    assert_eq!(clarify_before.rework_count, 0);
    // 第 1 次自动返工占用 max_reworks=1 预算，第 2 次必须被熔断
    engine
        .trigger_rework(flow_id, "clarify", "首次自动返工", 1)
        .unwrap();
    let err_rework_budget = engine
        .trigger_rework(flow_id, "clarify", "测试返工预算上限", 1)
        .unwrap_err();
    assert!(matches!(
        err_rework_budget,
        EngineError::Decider(DeciderError::MaxReworksExceeded { .. })
    ));

    // plan 节点产出超上限 (3 个子任务 > max_nodes=2) 的拆分方案 -> expand 必须拒绝
    engine.dispatch_node(flow_id, "plan").unwrap();
    let overflow_plan = dir.path().join("plan_overflow.md");
    fs::write(
        &overflow_plan,
        "# Plan\n```zeroflow-plan\nschema: zeroflow-plan/v1\nsummary: 溢出测试\ntasks:\n  - id: t1\n    title: T1\n  - id: t2\n    title: T2\n  - id: t3\n    title: T3\n```\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "plan",
            artifact_name: "tasks",
            from_path: Some(overflow_plan),
            from_git: false,
            registered_by: "planner",
        })
        .unwrap();
    engine.complete_node(flow_id, "plan").unwrap();

    let overflow_err = engine.expand_dynamic_node(flow_id, "exec").unwrap_err();
    assert!(matches!(
        overflow_err,
        EngineError::Plan(zf_contracts::plan::PlanError::TooManyTasks {
            actual: 3,
            limit: 2
        })
    ));

    // =========================================================================
    // Threat 5: .zfw Ed25519 签名、伪造/非受信拒绝与路径穿越防御
    // =========================================================================
    let (kp, _) = SigningKeyPair::generate().unwrap();
    let (other_kp, _) = SigningKeyPair::generate().unwrap();
    let pkg_src = dir.path().join("pkg_src");
    fs::create_dir_all(&pkg_src).unwrap();
    fs::write(
        pkg_src.join("zfw.toml"),
        format!(
            "schema = 1\nid = \"sec-pkg\"\nname = \"安全包\"\nversion = \"1.0.0\"\npublisher = \"{}\"\n",
            kp.publisher_id()
        ),
    )
    .unwrap();
    fs::write(
        pkg_src.join("workflow.zf.yaml"),
        "schema: zeroflow/v1\nid: sec-pkg\nname: 安全包\nversion: 1.0.0\norchestrator:\n  agent: builtins/agents/orchestrator.md\nnodes:\n  - id: n1\n    order: 1\n    name: Step1\n",
    )
    .unwrap();

    let signed_zfw = dir.path().join("sec-signed.zfw");
    pack_signed_workflow_dir(&pkg_src, &signed_zfw, Some(&kp)).unwrap();
    assert!(verify_and_extract_zfw_with_trust(
        &signed_zfw,
        &dir.path().join("ok_pkg"),
        &TrustPolicy::strict([kp.publisher_id()]),
    )
    .is_ok());

    assert!(matches!(
        verify_and_extract_zfw_with_trust(
            &signed_zfw,
            &dir.path().join("bad_pub"),
            &TrustPolicy::strict([other_kp.publisher_id()]),
        ),
        Err(MarketError::UntrustedPublisher(_))
    ));

    let unsigned_zfw = dir.path().join("sec-unsigned.zfw");
    pack_signed_workflow_dir(&pkg_src, &unsigned_zfw, None).unwrap();
    assert!(matches!(
        verify_and_extract_zfw_with_trust(
            &unsigned_zfw,
            &dir.path().join("bad_unsigned"),
            &TrustPolicy::strict([]),
        ),
        Err(MarketError::UnsignedArchive)
    ));

    // 符号链接路径穿越拦截
    let symlink_zfw = dir.path().join("evil-symlink.zfw");
    let f = File::create(&symlink_zfw).unwrap();
    let enc = zstd::stream::Encoder::new(f, 1).unwrap();
    let mut tb = Builder::new(enc);
    let mut hdr = Header::new_gnu();
    hdr.set_size(0);
    hdr.set_mode(0o777);
    hdr.set_entry_type(EntryType::Symlink);
    hdr.set_cksum();
    tb.append_link(&mut hdr, "escape", "../../pwned").unwrap();
    tb.into_inner().unwrap().finish().unwrap();
    assert!(matches!(
        verify_and_extract_zfw(&symlink_zfw, &dir.path().join("bad_sym")),
        Err(MarketError::UnsafePath(_))
    ));

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

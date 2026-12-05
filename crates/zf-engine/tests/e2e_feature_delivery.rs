use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, CommentSeverity, DiffSide,
    DraftInlineComment, QuestionField, QuestionFieldType, ThreadStatus,
};
use zf_engine::{
    ApprovalError, HotWaitApprovalParams, RegisterArtifactParams, WaitOutcome, WorkflowEngine,
};
use zf_store::Store;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

#[tokio::test]
async fn e2e_five_stage_dynamic_dag_gerrit_and_targeted_rework() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host_state.db")).unwrap();
    let engine = WorkflowEngine::new(
        "ws-e2e",
        "E2E Workspace",
        dir.path(),
        &root,
        store.clone(),
    )
    .unwrap();

    let wf_yaml = fs::read_to_string(root.join("builtins/workflows/feature-delivery.zf.yaml")).unwrap();
    let flow_id = "20261205-001";
    let flow = engine
        .start_flow(flow_id, &wf_yaml, serde_json::json!({ "requirement": "JWT + 账单" }))
        .unwrap();
    assert_eq!(flow.status, "running");

    let stage = dir.path().join("stage");
    fs::create_dir_all(&stage).unwrap();

    // 1. 01-clarify: 登记 prd@v1 -> Gerrit 评审打回 -> 登记 v2 -> 核销线程并 Approve
    engine.dispatch_node(flow_id, "clarify").unwrap();
    let prd_v1 = stage.join("prd_v1.md");
    fs::write(
        &prd_v1,
        "---\ntitle: 账单需求\nstatus: draft\n---\n# 账单需求\n## 1. 背景与目标\n目标\n## 2. 需求范围\n范围\n## 3. 验收标准\n待补充\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "clarify",
            step_key: None,
            artifact_name: "prd",
            from_path: Some(prd_v1),
            from_git: false,
            registered_by: "analyst",
        })
        .unwrap();
    let n1 = engine.complete_node(flow_id, "clarify").unwrap();
    assert_eq!(n1.status, "waiting_review");

    let pending_apr = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending)
        .unwrap();

    let reject_out = engine
        .submit_approval(
            &pending_apr.approval_id,
            ApprovalVerdict::RequestChanges {
                summary: "验收标准过于笼统".into(),
                comments: vec![DraftInlineComment {
                    file_path: "01-clarify/review/prd.md".into(),
                    side: DiffSide::New,
                    line_start: 10,
                    line_end: 11,
                    quoted_snippet: "待补充".into(),
                    body: "请补充具体的性能与鉴权验收指标".into(),
                    severity: CommentSeverity::Blocker,
                }],
            },
        )
        .unwrap();
    assert_eq!(reject_out.created_threads.len(), 1);
    let fb = reject_out.feedback_markdown.unwrap();
    assert!(fb.contains("BLOCKER"));
    assert!(fb.contains("请补充具体的性能与鉴权验收指标"));
    assert_eq!(store.get_node(flow_id, "clarify").unwrap().rework_count, 1);

    // 返工重新派发并登记 v2
    engine.dispatch_node(flow_id, "clarify").unwrap();
    let prd_v2 = stage.join("prd_v2.md");
    fs::write(
        &prd_v2,
        "---\ntitle: 账单需求\nstatus: final\n---\n# 账单需求\n## 1. 背景与目标\n目标\n## 2. 需求范围\n范围\n## 3. 验收标准\nJWT 过期拦截 P99 < 10ms\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "clarify",
            step_key: None,
            artifact_name: "prd",
            from_path: Some(prd_v2),
            from_git: false,
            registered_by: "analyst",
        })
        .unwrap();
    engine.complete_node(flow_id, "clarify").unwrap();

    // 核销线程并 Approve
    let tid = &reject_out.created_threads[0].thread_id;
    let resolved_t = engine.approvals().resolve_thread(flow_id, tid).unwrap();
    assert_eq!(resolved_t.status, ThreadStatus::Resolved);

    let apr_v2 = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending)
        .unwrap();
    engine
        .submit_approval(
            &apr_v2.approval_id,
            ApprovalVerdict::Approve {
                summary: Some("验收标准清晰".into()),
            },
        )
        .unwrap();
    assert_eq!(store.get_node(flow_id, "design").unwrap().status, "ready");

    // 2. 02-design
    engine.dispatch_node(flow_id, "design").unwrap();
    let spec_file = stage.join("tech_spec.md");
    fs::write(
        &spec_file,
        "---\ntitle: 架构设计\nstatus: approved\n---\n# 架构设计\n## 1. 架构概述\nOK\n## 2. 模块与接口设计\nOK\n## 3. 风险与验证策略\nOK\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "design",
            step_key: None,
            artifact_name: "tech-spec",
            from_path: Some(spec_file),
            from_git: false,
            registered_by: "architect",
        })
        .unwrap();
    engine.complete_node(flow_id, "design").unwrap();
    let apr_design = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending)
        .unwrap();
    engine
        .submit_approval(&apr_design.approval_id, ApprovalVerdict::Approve { summary: None })
        .unwrap();

    // 3. 03-task-split：产出带 3 子任务 DAG 的 Plan
    engine.dispatch_node(flow_id, "task-split").unwrap();
    let plan_file = stage.join("tasks.md");
    fs::write(
        &plan_file,
        r#"---
title: 任务拆分
---
# 任务拆分
## 1. 拆分策略
auth 与 db 并行，billing-api 依赖前两者。

## 2. 子任务清单
```zeroflow-plan
schema: zeroflow-plan/v1
summary: 3 个并发+依赖子任务
tasks:
  - id: auth-module
    title: 实现 JWT 中间件
    depends_on: []
    inputs:
      scope: "crates/auth/**"
  - id: db-schema
    title: 新增账单表
    depends_on: []
    inputs:
      scope: "migrations/**"
  - id: billing-api
    title: 账单查询接口
    depends_on: [auth-module, db-schema]
    inputs:
      scope: "crates/api/**"
```
"#,
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "task-split",
            step_key: None,
            artifact_name: "task-plan",
            from_path: Some(plan_file),
            from_git: false,
            registered_by: "planner",
        })
        .unwrap();
    engine.complete_node(flow_id, "task-split").unwrap();
    let apr_split = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending)
        .unwrap();
    engine
        .submit_approval(&apr_split.approval_id, ApprovalVerdict::Approve { summary: None })
        .unwrap();

    // 4. 04-dev-tasks (dynamic_dag)：验证展开前人工门禁 approve_plan_before_expand: true
    let container = engine.expand_dynamic_node(flow_id, "dev-tasks").unwrap();
    assert_eq!(container.status, "waiting_plan_approval");

    let plan_gate = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .unwrap();
    engine
        .submit_approval(&plan_gate.approval_id, ApprovalVerdict::Approve { summary: None })
        .unwrap();

    // 验证并行与依赖解锁：仅 auth-module 和 db-schema 为 ready，billing-api 为 pending
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/auth-module").unwrap().status,
        "ready"
    );
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/db-schema").unwrap().status,
        "ready"
    );
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/billing-api").unwrap().status,
        "pending"
    );

    // 辅助函数完成一个动态子任务的 implement + self-verify + Gerrit code approve
    let complete_subtask = |task_id: &str| {
        let nk = format!("dev-tasks/{task_id}");
        engine.dispatch_node(flow_id, &nk).unwrap();

        let impl_sk = format!("{nk}.implement");
        engine.dispatch_step(flow_id, &impl_sk).unwrap();
        let patch_f = stage.join(format!("{task_id}.patch"));
        fs::write(&patch_f, format!("diff --git a/{task_id}.rs b/{task_id}.rs\n+pub fn ok() {{}}\n")).unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id,
                node_key: &nk,
                step_key: Some(&impl_sk),
                artifact_name: "code-changes",
                from_path: Some(patch_f),
                from_git: false,
                registered_by: "developer",
            })
            .unwrap();
        engine.complete_step(flow_id, &impl_sk).unwrap();

        let ver_sk = format!("{nk}.self-verify");
        engine.dispatch_step(flow_id, &ver_sk).unwrap();
        let ver_f = stage.join(format!("{task_id}_verify.md"));
        fs::write(
            &ver_f,
            "---\ntitle: 自查\npassed: true\n---\n# 自查\n## 1. 自查结论\n通过\n## 2. 测试执行记录\n全部通过\n",
        )
        .unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id,
                node_key: &nk,
                step_key: Some(&ver_sk),
                artifact_name: "verify-report",
                from_path: Some(ver_f),
                from_git: false,
                registered_by: "reviewer",
            })
            .unwrap();
        engine.complete_step(flow_id, &ver_sk).unwrap();

        let apr = store
            .list_approvals(flow_id)
            .unwrap()
            .into_iter()
            .find(|a| a.status == ApprovalStatus::Pending && a.node_key == nk)
            .unwrap();
        engine
            .submit_approval(&apr.approval_id, ApprovalVerdict::Approve { summary: None })
            .unwrap();
    };

    complete_subtask("auth-module");
    complete_subtask("db-schema");

    // 两个前置完成后，billing-api 自动解锁为 ready
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/billing-api").unwrap().status,
        "ready"
    );
    complete_subtask("billing-api");

    // 容器 dev-tasks 全部完成，解锁 05-integration-test
    assert_eq!(store.get_node(flow_id, "dev-tasks").unwrap().status, "completed");
    assert_eq!(
        store.get_node(flow_id, "integration-test").unwrap().status,
        "ready"
    );

    // 5. 05-integration-test：登记 markdown + binary，并验证 binary 禁止进 Gerrit Review
    engine.dispatch_node(flow_id, "integration-test").unwrap();
    let rep_f = stage.join("integration.md");
    fs::write(
        &rep_f,
        "---\ntitle: 集成测试\npassed: false\n---\n# 集成测试\n## 1. 集成测试摘要\n失败\n## 2. 用例明细与归因\nbilling-api 边界超时\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "integration-test",
            step_key: None,
            artifact_name: "test-report",
            from_path: Some(rep_f),
            from_git: false,
            registered_by: "tester",
        })
        .unwrap();

    let bin_f = stage.join("trace.zip");
    fs::write(&bin_f, b"PK\x03\x04dummyzip").unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "integration-test",
            step_key: None,
            artifact_name: "test-bundle",
            from_path: Some(bin_f),
            from_git: false,
            registered_by: "tester",
        })
        .unwrap();

    let bin_review_err = engine
        .approvals()
        .create_artifact_review(
            flow_id,
            "integration-test",
            None,
            "integration-test.test-bundle",
            None,
            None,
        )
        .unwrap_err();
    assert!(matches!(bin_review_err, ApprovalError::BinaryNotReviewable { .. }));

    // 模拟集成测试归因定向局部返工 dev-tasks/billing-api，不动 auth-module 和 db-schema
    let auth_attempts_before = store
        .get_node(flow_id, "dev-tasks/auth-module")
        .unwrap()
        .attempts;
    let db_attempts_before = store
        .get_node(flow_id, "dev-tasks/db-schema")
        .unwrap()
        .attempts;

    engine
        .trigger_rework(flow_id, "dev-tasks/billing-api", "修复账单超时", 3)
        .unwrap();
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/billing-api").unwrap().status,
        "reworking"
    );
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/auth-module").unwrap().status,
        "completed"
    );
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/auth-module").unwrap().attempts,
        auth_attempts_before
    );
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/db-schema").unwrap().attempts,
        db_attempts_before
    );

    // 重新完成 billing-api 并重新完成 integration-test
    complete_subtask("billing-api");
    assert_eq!(
        store.get_node(flow_id, "integration-test").unwrap().status,
        "ready"
    );
    engine.dispatch_node(flow_id, "integration-test").unwrap();
    let rep_ok = stage.join("integration_ok.md");
    fs::write(
        &rep_ok,
        "---\ntitle: 集成测试\npassed: true\n---\n# 集成测试\n## 1. 集成测试摘要\n全部通过\n## 2. 用例明细与归因\nOK\n",
    )
    .unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "integration-test",
            step_key: None,
            artifact_name: "test-report",
            from_path: Some(rep_ok),
            from_git: false,
            registered_by: "tester",
        })
        .unwrap();
    engine.complete_node(flow_id, "integration-test").unwrap();

    // 6. 验证终态、目录结构与 README/RESUME 物化
    let final_flow = store.get_flow(flow_id).unwrap();
    assert_eq!(final_flow.status, "completed");
    assert_eq!(final_flow.total_reworks, 2);
    assert!(final_flow.total_human_turns >= 6);

    let flow_dir = engine.vault().flow_dir(flow_id);
    assert!(flow_dir.join("01-clarify/review/prd.md").exists());
    assert!(flow_dir.join("04-dev-tasks/01-auth-module/01-implement/impl/changes.patch").exists());
    assert!(flow_dir.join("04-dev-tasks/03-billing-api/02-self-verify/verify/report.md").exists());
    assert!(flow_dir.join("05-integration-test/artifacts/trace-and-logs.zip").exists());

    let readme = fs::read_to_string(flow_dir.join("README.md")).unwrap();
    assert!(readme.contains("completed"));
    assert!(readme.contains("返工次数 `2`"));
    assert!(readme.contains("dev-tasks/billing-api"));

    let resume = fs::read_to_string(flow_dir.join("RESUME.md")).unwrap();
    assert!(resume.contains("clarify.prd@v2"));
}

#[tokio::test]
async fn approval_hot_wait_suspend_resume_and_crash_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("state.db")).unwrap();
    let engine = WorkflowEngine::new("ws-rec", "Rec", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: approval-rec
name: 挂起恢复流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
nodes:
  - id: work
    order: 1
    name: 工作节点
    steps:
      - id: step1
        order: 1
        name: 执行步
"#;
    let flow_id = "flow-apr-1";
    engine.start_flow(flow_id, wf_yaml, serde_json::json!({})).unwrap();
    engine.dispatch_node(flow_id, "work").unwrap();
    engine.dispatch_step(flow_id, "work.step1").unwrap();

    // 场景 1: 热等待窗口内立刻解决
    let eng_clone = engine.clone();
    let waiter = tokio::spawn(async move {
        eng_clone
            .request_approval_with_hot_wait(HotWaitApprovalParams {
                flow_id,
                node_key: "work",
                step_key: Some("work.step1"),
                kind: ApprovalKind::Question,
                payload: ApprovalPayload::Question {
                    title: "选型确认".into(),
                    prompt: "请选择加密算法".into(),
                    fields: vec![QuestionField {
                        key: "alg".into(),
                        label: "算法".into(),
                        field_type: QuestionFieldType::SingleSelect,
                        required: true,
                        options: vec!["Ed25519".into(), "RSA".into()],
                        default_value: Some(serde_json::json!("Ed25519")),
                    }],
                },
                resume_session_id: Some("claude:sess-hot"),
                hot_wait: Duration::from_secs(2),
            })
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let hot_id = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending)
        .unwrap()
        .approval_id;
    engine
        .submit_approval(
            &hot_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "alg": "Ed25519" }),
            },
        )
        .unwrap();
    assert!(matches!(waiter.await.unwrap(), WaitOutcome::Resolved { .. }));

    // 场景 2: 超出热等待窗口 -> 优雅挂起保存 resume_session_id -> 随后批准唤醒
    let outcome = engine
        .request_approval_with_hot_wait(HotWaitApprovalParams {
            flow_id,
            node_key: "work",
            step_key: Some("work.step1"),
            kind: ApprovalKind::Permission,
            payload: ApprovalPayload::Permission {
                title: "允许迁移".into(),
                action: "db.migrate".into(),
                resource: "local.db".into(),
                reason: "需要建表".into(),
            },
            resume_session_id: Some("codex:thr_9988"),
            hot_wait: Duration::from_millis(20),
        })
        .await
        .unwrap();
    let susp_id = match outcome {
        WaitOutcome::Suspended { approval_id } => approval_id,
        _ => panic!("预期超时进入挂起"),
    };
    let step = store.get_step(flow_id, "work.step1").unwrap();
    assert_eq!(step.status, "waiting_for_approval");
    assert_eq!(step.resume_session_id.as_deref(), Some("codex:thr_9988"));

    engine
        .submit_approval(&susp_id, ApprovalVerdict::AllowOnce)
        .unwrap();
    assert_eq!(store.get_step(flow_id, "work.step1").unwrap().status, "running");

    // 场景 3: 崩溃恢复把遗留 running 的 step 标记为 interrupted
    let recovery = engine.recover_flow(flow_id).unwrap();
    assert_eq!(recovery.interrupted_steps, vec!["work.step1".to_string()]);
    assert_eq!(
        store.get_step(flow_id, "work.step1").unwrap().status,
        "interrupted"
    );
    assert!(recovery.resume_markdown_path.exists());
}

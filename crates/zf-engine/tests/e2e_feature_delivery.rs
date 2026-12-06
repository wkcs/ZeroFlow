use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use zf_contracts::ipc::{DynamicSplitEdge, DynamicSplitItem};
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
async fn e2e_five_stage_nested_workflow_dynamic_split_and_rework() {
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

    let pkg_dir = root.join("official-plugins/feature-delivery");
    let wf_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "20261205-001";
    let flow = engine
        .start_flow(
            flow_id,
            &wf_yaml,
            serde_json::json!({ "requirement": "JWT + 账单" }),
        )
        .unwrap();
    engine.attach_flow_package(flow_id, &pkg_dir).unwrap();
    assert_eq!(flow.status, "running");
    assert_eq!(store.get_node(flow_id, "start").unwrap().status, "running");
    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "ready");

    let stage = dir.path().join("stage");
    fs::create_dir_all(&stage).unwrap();

    // 1. 01-clarify: 登记 prd@v1 -> Gerrit 评审打回 -> 登记 v2 -> 核销线程并 Approve
    engine.dispatch_node(flow_id, "clarify").unwrap();
    assert_eq!(
        store.get_node(flow_id, "start").unwrap().status,
        "completed"
    );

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
            artifact_name: "prd",
            from_path: Some(prd_v2),
            from_git: false,
            registered_by: "analyst",
        })
        .unwrap();
    engine.complete_node(flow_id, "clarify").unwrap();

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
        .submit_approval(
            &apr_design.approval_id,
            ApprovalVerdict::Approve { summary: None },
        )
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
        .submit_approval(
            &apr_split.approval_id,
            ApprovalVerdict::Approve { summary: None },
        )
        .unwrap();

    // 4. 04-dev-tasks (kind=workflow, dynamic=true)：人工审批门禁后裂化为 3 个嵌套子工作流节点
    let container = engine.expand_dynamic_node(flow_id, "dev-tasks").unwrap();
    assert_eq!(container.status, "waiting_plan_approval");

    let plan_gate = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .unwrap();
    engine
        .submit_approval(
            &plan_gate.approval_id,
            ApprovalVerdict::Approve { summary: None },
        )
        .unwrap();

    // 验证并行与依赖解锁：仅 auth-module 和 db-schema 为 ready，billing-api 为 pending
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/auth-module").unwrap().kind,
        "workflow"
    );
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

    // 辅助函数完成一个动态裂化子工作流：进入工作流节点 -> implement -> self-verify -> 结束子工作流 end
    let complete_subworkflow = |task_id: &str| {
        let wf_key = format!("dev-tasks/{task_id}");
        engine.dispatch_node(flow_id, &wf_key).unwrap();
        let impl_status = store
            .get_node(flow_id, &format!("{wf_key}/implement"))
            .unwrap()
            .status;
        assert!(
            impl_status == "ready" || impl_status == "reworking",
            "unexpected status for {wf_key}/implement: {impl_status}"
        );

        let impl_key = format!("{wf_key}/implement");
        engine.dispatch_node(flow_id, &impl_key).unwrap();
        let patch_f = stage.join(format!("{task_id}.patch"));
        fs::write(
            &patch_f,
            format!("diff --git a/{task_id}.rs b/{task_id}.rs\n+pub fn ok() {{}}\n"),
        )
        .unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id,
                node_key: &impl_key,
                artifact_name: "code-changes",
                from_path: Some(patch_f),
                from_git: false,
                registered_by: "developer",
            })
            .unwrap();
        engine.complete_node(flow_id, &impl_key).unwrap();

        let ver_key = format!("{wf_key}/self-verify");
        engine.dispatch_node(flow_id, &ver_key).unwrap();
        let ver_f = stage.join(format!("{task_id}_verify.md"));
        fs::write(
            &ver_f,
            "---\ntitle: 自查\npassed: true\n---\n# 自查\n## 1. 自查结论\n通过\n## 2. 测试执行记录\n全部通过\n",
        )
        .unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id,
                node_key: &ver_key,
                artifact_name: "verify-report",
                from_path: Some(ver_f),
                from_git: false,
                registered_by: "reviewer",
            })
            .unwrap();
        engine.complete_node(flow_id, &ver_key).unwrap();

        // 子工作流 `end` 仅收敛子流，不越权自动完成父工作流节点；需由上级编排显式验收并完成父节点
        let sub_end_key = format!("{wf_key}/end");
        assert_eq!(store.get_node(flow_id, &sub_end_key).unwrap().status, "ready");
        engine.complete_node(flow_id, &sub_end_key).unwrap();
        assert_eq!(store.get_node(flow_id, &sub_end_key).unwrap().status, "completed");
        assert_eq!(store.get_node(flow_id, &wf_key).unwrap().status, "running");
        engine.complete_node(flow_id, &wf_key).unwrap();
        assert_eq!(store.get_node(flow_id, &wf_key).unwrap().status, "completed");
    };

    complete_subworkflow("auth-module");
    complete_subworkflow("db-schema");

    // 两个前置完成后，billing-api 自动解锁为 ready
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/billing-api").unwrap().status,
        "ready"
    );
    complete_subworkflow("billing-api");

    // 子编排关闭 dev-tasks/end 后仅收敛子流，顶层编排显式验收并完成 dev-tasks 后解锁 05-integration-test
    assert_eq!(
        store.get_node(flow_id, "dev-tasks/end").unwrap().status,
        "ready"
    );
    engine.complete_node(flow_id, "dev-tasks/end").unwrap();
    assert_eq!(
        store.get_node(flow_id, "dev-tasks").unwrap().status,
        "running"
    );
    engine.complete_node(flow_id, "dev-tasks").unwrap();
    assert_eq!(
        store.get_node(flow_id, "dev-tasks").unwrap().status,
        "completed"
    );
    assert_eq!(
        store.get_node(flow_id, "integration-test").unwrap().status,
        "ready"
    );

    // 5. 05-integration-test：登记 markdown + binary，并验证 error 输出边路由触发返工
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
            "integration-test.test-bundle",
            None,
            None,
        )
        .unwrap_err();
    assert!(matches!(bin_review_err, ApprovalError::BinaryNotReviewable { .. }));

    // 验证通过 error 输出端口完成节点，自动激活 error 边并让 dev-tasks 进入 reworking
    engine
        .complete_node_with_output(flow_id, "integration-test", Some("error"), Some("账单接口超时"))
        .unwrap();
    assert_eq!(
        store.get_node(flow_id, "dev-tasks").unwrap().status,
        "reworking"
    );

    // 重新完成 billing-api 子工作流内的 implement 并闭环
    engine
        .trigger_rework(flow_id, "dev-tasks/billing-api", "修复账单超时", 3)
        .unwrap();
    complete_subworkflow("billing-api");
    engine.complete_node(flow_id, "dev-tasks/end").unwrap();
    engine.complete_node(flow_id, "dev-tasks").unwrap();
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
            artifact_name: "test-report",
            from_path: Some(rep_ok),
            from_git: false,
            registered_by: "tester",
        })
        .unwrap();
    engine.complete_node(flow_id, "integration-test").unwrap();

    // 根 end 就绪，由编排 Agent 闭环
    assert_eq!(store.get_node(flow_id, "end").unwrap().status, "ready");
    engine.complete_node(flow_id, "end").unwrap();

    let final_flow = store.get_flow(flow_id).unwrap();
    assert_eq!(final_flow.status, "completed");

    let flow_dir = engine.vault().flow_dir(flow_id);
    assert!(flow_dir.join("01-clarify/review/prd.md").exists());
    assert!(flow_dir
        .join("04-dev-tasks/01-auth-module/01-implement/impl/changes.patch")
        .exists());
    assert!(flow_dir
        .join("04-dev-tasks/03-billing-api/02-self-verify/verify/report.md")
        .exists());
    assert!(flow_dir
        .join("05-integration-test/artifacts/trace-and-logs.zip")
        .exists());
}

#[tokio::test]
async fn dynamic_split_works_on_normal_and_workflow_nodes_and_custom_edges() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("split.db")).unwrap();
    let engine = WorkflowEngine::new("ws-split", "Split", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: dynamic-both
name: 动态裂化验证
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
nodes:
  - id: analyze
    order: 1
    name: 动态普通分析节点
    kind: task
    dynamic: true
  - id: build
    order: 2
    name: 动态子工作流节点
    kind: workflow
    dynamic: true
    depends_on: [analyze]
    workflow:
      nodes:
        - id: code
          order: 1
          name: 编码
"#;
    let flow_id = "flow-split-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    // 对普通 dynamic 节点裂化并自定义连线
    let created = engine
        .dynamic_split_node(
            flow_id,
            "analyze",
            vec![
                DynamicSplitItem {
                    id: "part-a".into(),
                    title: "模块 A".into(),
                    brief: Some("分析模块 A".into()),
                    agent: None,
                    runtime: None,
                    model: None,
                    depends_on: vec![],
                },
                DynamicSplitItem {
                    id: "part-b".into(),
                    title: "模块 B".into(),
                    brief: Some("分析模块 B".into()),
                    agent: None,
                    runtime: None,
                    model: None,
                    depends_on: vec![],
                },
            ],
            vec![DynamicSplitEdge {
                source: "part-a".into(),
                source_output: "next".into(),
                target: "part-b".into(),
                label: Some("串行依赖".into()),
            }],
        )
        .unwrap();
    assert_eq!(created.len(), 2);
    assert_eq!(
        store.get_node(flow_id, "analyze/part-a").unwrap().status,
        "ready"
    );
    assert_eq!(
        store.get_node(flow_id, "analyze/part-b").unwrap().status,
        "pending"
    );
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
    kind: task
"#;
    let flow_id = "flow-apr-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();
    engine.dispatch_node(flow_id, "work").unwrap();

    // 场景 1: 热等待窗口内立刻解决
    let eng_clone = engine.clone();
    let waiter = tokio::spawn(async move {
        eng_clone
            .request_approval_with_hot_wait(HotWaitApprovalParams {
                flow_id,
                node_key: "work",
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
    let node = store.get_node(flow_id, "work").unwrap();
    assert_eq!(node.status, "waiting_for_approval");
    assert_eq!(node.resume_session_id.as_deref(), Some("codex:thr_9988"));

    engine
        .submit_approval(&susp_id, ApprovalVerdict::AllowOnce)
        .unwrap();
    assert_eq!(store.get_node(flow_id, "work").unwrap().status, "running");

    // 场景 3: 崩溃恢复把遗留 running 节点标记为 interrupted 并保留会话句柄
    let recovery = engine.recover_flow(flow_id).unwrap();
    assert_eq!(recovery.interrupted_nodes, vec!["work".to_string()]);
    assert_eq!(
        store.get_node(flow_id, "work").unwrap().status,
        "interrupted"
    );
    assert!(recovery.resume_markdown_path.exists());
}

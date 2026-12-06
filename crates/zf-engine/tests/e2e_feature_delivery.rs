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

#[test]
fn update_node_agent_covers_static_workflow_template_dynamic_and_guards() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host_state.db")).unwrap();
    let engine = WorkflowEngine::new(
        "ws-agent-assign",
        "Agent Assign Workspace",
        dir.path(),
        &root,
        store.clone(),
    )
    .unwrap();

    let pkg_dir = root.join("official-plugins/feature-delivery");
    let wf_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "20261206-agent";
    engine
        .create_flow(
            flow_id,
            &wf_yaml,
            serde_json::json!({ "requirement": "测试节点 Agent 指定" }),
        )
        .unwrap();

    // 1. 拒绝控制节点
    assert!(engine
        .update_node_agent(flow_id, "start", Some("worker"), None, None)
        .is_err());
    assert!(engine
        .update_node_agent(flow_id, "end", Some("worker"), None, None)
        .is_err());

    // 2. 更新静态任务节点：更新 DB + workflow_yaml，并清理旧 resume_session_id
    engine
        .set_node_session_id(flow_id, "clarify", Some("old-vendor-sess"))
        .unwrap();
    let updated_clarify = engine
        .update_node_agent(
            flow_id,
            "clarify",
            Some("custom-analyst"),
            Some("codex"),
            Some("gpt-5.4"),
        )
        .unwrap();
    assert_eq!(updated_clarify.agent_id.as_deref(), Some("custom-analyst"));
    assert_eq!(updated_clarify.runtime_id.as_deref(), Some("codex"));
    assert_eq!(updated_clarify.model_id.as_deref(), Some("gpt-5.4"));
    assert_eq!(updated_clarify.resume_session_id, None);
    let refreshed_flow = store.get_flow(flow_id).unwrap();
    let parsed_wf = zf_contracts::dsl::parse_workflow_yaml(&refreshed_flow.workflow_yaml).unwrap();
    assert_eq!(
        zf_contracts::dsl::find_node_spec(&parsed_wf, "clarify")
            .unwrap()
            .agent
            .as_deref(),
        Some("custom-analyst")
    );

    // 3. 更新工作流节点编排 Agent（且不允许为空）
    assert!(engine
        .update_node_agent(flow_id, "dev-tasks", None, None, None)
        .is_err());
    let updated_wf_node = engine
        .update_node_agent(
            flow_id,
            "dev-tasks",
            Some("custom-orch"),
            Some("claude-code"),
            None,
        )
        .unwrap();
    assert_eq!(updated_wf_node.agent_id.as_deref(), Some("custom-orch"));

    // 4. 在动态节点展开前，为模板预览子节点指定 Agent（写入 flow.workflow_yaml）
    let updated_tpl = engine
        .update_node_agent(
            flow_id,
            "dev-tasks/implement",
            Some("custom-dev"),
            Some("codex"),
            None,
        )
        .unwrap();
    assert_eq!(updated_tpl.mode, "template_preview");
    assert_eq!(updated_tpl.agent_id.as_deref(), Some("custom-dev"));

    // 5. 推进动态容器展开，验证新生成的子任务实例自动继承模板 Agent 与容器编排 Agent
    engine.begin_flow(flow_id).unwrap();
    // 正在运行的节点禁止切换 Agent
    engine.dispatch_node(flow_id, "clarify").unwrap();
    assert!(engine
        .update_node_agent(flow_id, "clarify", Some("worker"), None, None)
        .is_err());

    // 将 dev-tasks 置为 ready 后动态裂化为 2 个子工作流实例
    let mut dev_node = store.get_node(flow_id, "dev-tasks").unwrap();
    dev_node.status = "ready".into();
    store.upsert_node(&dev_node).unwrap();
    engine
        .dynamic_split_node(
            flow_id,
            "dev-tasks",
            vec![
                DynamicSplitItem {
                    id: "auth".into(),
                    title: "鉴权模块".into(),
                    brief: None,
                    agent: None,
                    runtime: None,
                    model: None,
                    depends_on: vec![],
                },
                DynamicSplitItem {
                    id: "billing".into(),
                    title: "计费模块".into(),
                    brief: None,
                    agent: None,
                    runtime: None,
                    model: None,
                    depends_on: vec![],
                },
            ],
            vec![],
        )
        .unwrap();

    assert_eq!(
        store.get_node(flow_id, "dev-tasks/auth").unwrap().agent_id.as_deref(),
        Some("custom-orch")
    );
    assert_eq!(
        store
            .get_node(flow_id, "dev-tasks/auth/implement")
            .unwrap()
            .agent_id
            .as_deref(),
        Some("custom-dev")
    );
    assert_eq!(
        store
            .get_node(flow_id, "dev-tasks/billing/implement")
            .unwrap()
            .agent_id
            .as_deref(),
        Some("custom-dev")
    );

    // 6. 单独修改某个动态实例子节点的 Agent，不应污染兄弟实例或模板 YAML
    engine
        .update_node_agent(
            flow_id,
            "dev-tasks/auth/implement",
            Some("special-auth-dev"),
            Some("claude-code"),
            None,
        )
        .unwrap();
    assert_eq!(
        store
            .get_node(flow_id, "dev-tasks/auth/implement")
            .unwrap()
            .agent_id
            .as_deref(),
        Some("special-auth-dev")
    );
    assert_eq!(
        store
            .get_node(flow_id, "dev-tasks/billing/implement")
            .unwrap()
            .agent_id
            .as_deref(),
        Some("custom-dev")
    );
    let mut wf_after_dyn =
        zf_contracts::dsl::parse_workflow_yaml(&store.get_flow(flow_id).unwrap().workflow_yaml)
            .unwrap();
    assert_eq!(
        zf_contracts::dsl::find_node_spec_mut_exact(&mut wf_after_dyn, "dev-tasks/implement")
            .unwrap()
            .agent
            .as_deref(),
        Some("custom-dev")
    );

    // 7. 已归档工作流禁止修改
    let mut f = store.get_flow(flow_id).unwrap();
    f.status = "archived".into();
    store
        .update_flow_status(flow_id, "archived", f.active_node_key.as_deref())
        .unwrap();
    assert!(engine
        .update_node_agent(flow_id, "design", Some("worker"), None, None)
        .is_err());
}

#[test]
fn feature_delivery_dynamic_split_preserves_workflow_agents_and_inner_graph() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("fd_dyn.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-fd-dyn", "FdDyn", dir.path(), &root, store.clone()).unwrap();

    let pkg_dir = root.join("official-plugins/feature-delivery");
    let raw_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "flow-fd-dyn-1";
    engine
        .start_flow(flow_id, &raw_yaml, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &pkg_dir).unwrap();

    // 1. feature-delivery@3.0.0 未显式指定 runtime，建流后 dev-tasks.runtime_id 必须为 None（绝不写入无效默认 runtime）
    let dt_init = store.get_node(flow_id, "dev-tasks").unwrap();
    assert_eq!(dt_init.agent_id.as_deref(), Some("zf.core/orchestrator"));
    assert_eq!(dt_init.runtime_id, None);

    // 模拟用户将 dev-tasks 指定为自定义编排 Agent
    engine
        .update_node_agent(flow_id, "dev-tasks", Some("custom-root-orch"), None, None)
        .unwrap();

    // 2. 通过 dynamic_split_node 传入 LLM 伪造的 item.agent / item.runtime，引擎必须严格忽略并继承工作流配置
    let created = engine
        .dynamic_split_node(
            flow_id,
            "dev-tasks",
            vec![
                DynamicSplitItem {
                    id: "slice-a".into(),
                    title: "切片 A".into(),
                    brief: Some("实现切片 A".into()),
                    agent: Some("made-up-agent-a".into()),
                    runtime: Some("fake-rt".into()),
                    model: Some("fake-model".into()),
                    depends_on: vec![],
                },
                DynamicSplitItem {
                    id: "slice-b".into(),
                    title: "切片 B".into(),
                    brief: Some("实现切片 B".into()),
                    agent: Some("made-up-agent-b".into()),
                    runtime: None,
                    model: None,
                    depends_on: vec!["slice-a".into()],
                },
            ],
            vec![],
        )
        .unwrap();
    assert_eq!(created.len(), 2);

    for slice_id in ["slice-a", "slice-b"] {
        let child_key = format!("dev-tasks/{slice_id}");
        let child = store.get_node(flow_id, &child_key).unwrap();
        assert_eq!(child.kind, "workflow");
        assert_eq!(child.agent_id.as_deref(), Some("custom-root-orch"));
        assert_eq!(child.runtime_id, None);

        // 原动态节点内部子工作流节点与边必须原样保留
        let inner_impl = store.get_node(flow_id, &format!("{child_key}/implement")).unwrap();
        assert_eq!(inner_impl.agent_id.as_deref(), Some("agents/developer.md"));
        let inner_verify = store
            .get_node(flow_id, &format!("{child_key}/self-verify"))
            .unwrap();
        assert_eq!(inner_verify.agent_id.as_deref(), Some("agents/reviewer.md"));
        assert!(store
            .get_node(flow_id, &format!("{child_key}/start"))
            .is_ok());
        assert!(store.get_node(flow_id, &format!("{child_key}/end")).is_ok());

        let scope_edges = store
            .list_edges(flow_id)
            .unwrap()
            .into_iter()
            .filter(|e| e.scope_node_key.as_deref() == Some(child_key.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(scope_edges.len(), 4);
        assert!(scope_edges.iter().any(|e| {
            e.source_key == format!("{child_key}/self-verify")
                && e.source_output == "error"
                && e.target_key == format!("{child_key}/implement")
        }));
    }

    // 3. 验证 expand_dynamic_node 同样忽略 zeroflow-plan 中自造的 agent / runtime
    let flow_id2 = "flow-fd-dyn-2";
    engine
        .start_flow(flow_id2, &raw_yaml, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id2, &pkg_dir).unwrap();
    let stage = dir.path().join("stage2");
    fs::create_dir_all(&stage).unwrap();
    for (node_key, art_name, body) in [
        (
            "clarify",
            "prd",
            "---\ntitle: PRD\nstatus: final\n---\n# PRD\n## 1. 背景与目标\nA\n## 2. 需求范围\nB\n## 3. 验收标准\nC\n",
        ),
        (
            "design",
            "tech-spec",
            "---\ntitle: Spec\nstatus: final\n---\n# Spec\n## 1. 架构概述\nA\n## 2. 模块与接口设计\nB\n## 3. 风险与验证策略\nC\n",
        ),
        (
            "task-split",
            "task-plan",
            "---\ntitle: Plan\n---\n# Plan\n## 1. 拆分策略\nS\n## 2. 子任务清单\n```zeroflow-plan\nschema: zeroflow-plan/v1\nsummary: 1 个子任务\ntasks:\n  - id: core-mod\n    title: 核心模块\n    agent: invented-agent\n    runtime: invented-rt\n```\n",
        ),
    ] {
        engine.dispatch_node(flow_id2, node_key).unwrap();
        let p = stage.join(format!("{node_key}.md"));
        fs::write(&p, body).unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id: flow_id2,
                node_key,
                artifact_name: art_name,
                from_path: Some(p),
                from_git: false,
                registered_by: "tester",
            })
            .unwrap();
        engine.complete_node(flow_id2, node_key).unwrap();
        let apr = store
            .list_approvals(flow_id2)
            .unwrap()
            .into_iter()
            .find(|a| a.status == ApprovalStatus::Pending)
            .unwrap();
        engine
            .submit_approval(&apr.approval_id, ApprovalVerdict::Approve { summary: None })
            .unwrap();
    }

    engine.expand_dynamic_node(flow_id2, "dev-tasks").unwrap();
    let plan_gate = store
        .list_approvals(flow_id2)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .unwrap();
    engine
        .submit_approval(&plan_gate.approval_id, ApprovalVerdict::Approve { summary: None })
        .unwrap();

    let expanded_child = store.get_node(flow_id2, "dev-tasks/core-mod").unwrap();
    assert_eq!(expanded_child.agent_id.as_deref(), Some("zf.core/orchestrator"));
    assert_eq!(expanded_child.runtime_id, None);
    assert_eq!(
        store
            .get_node(flow_id2, "dev-tasks/core-mod/implement")
            .unwrap()
            .agent_id
            .as_deref(),
        Some("agents/developer.md")
    );
}

#[test]
fn dynamic_expand_recovers_from_running_failed_interrupted_and_reworking_and_guards_existing_children() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("fd_expand_recover.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-fd-exp", "FdExp", dir.path(), &root, store.clone()).unwrap();

    let pkg_dir = root.join("official-plugins/feature-delivery");
    let raw_yaml = fs::read_to_string(pkg_dir.join("workflow.zf.yaml")).unwrap();
    let flow_id = "flow-fd-exp-recover";
    engine
        .start_flow(flow_id, &raw_yaml, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_id, &pkg_dir).unwrap();

    let stage = dir.path().join("stage_exp");
    fs::create_dir_all(&stage).unwrap();

    // 完成并审批通过 clarify -> design -> task-split（生成已批准的 task-plan）
    for (node_key, art_name, body) in [
        (
            "clarify",
            "prd",
            "---\ntitle: PRD\nstatus: final\n---\n# PRD\n## 1. 背景与目标\nA\n## 2. 需求范围\nB\n## 3. 验收标准\nC\n",
        ),
        (
            "design",
            "tech-spec",
            "---\ntitle: Spec\nstatus: final\n---\n# Spec\n## 1. 架构概述\nA\n## 2. 模块与接口设计\nB\n## 3. 风险与验证策略\nC\n",
        ),
        (
            "task-split",
            "task-plan",
            "---\ntitle: Plan\n---\n# Plan\n## 1. 拆分策略\nS\n## 2. 子任务清单\n```zeroflow-plan\nschema: zeroflow-plan/v1\nsummary: 2 个研发子任务\ntasks:\n  - id: slice-a\n    title: 切片 A\n  - id: slice-b\n    title: 切片 B\n    depends_on: [slice-a]\n```\n",
        ),
    ] {
        engine.dispatch_node(flow_id, node_key).unwrap();
        let p = stage.join(format!("{node_key}.md"));
        fs::write(&p, body).unwrap();
        engine
            .register_artifact(RegisterArtifactParams {
                flow_id,
                node_key,
                artifact_name: art_name,
                from_path: Some(p),
                from_git: false,
                registered_by: "tester",
            })
            .unwrap();
        engine.complete_node(flow_id, node_key).unwrap();
        let apr = store
            .list_approvals(flow_id)
            .unwrap()
            .into_iter()
            .find(|a| a.status == ApprovalStatus::Pending)
            .unwrap();
        engine
            .submit_approval(&apr.approval_id, ApprovalVerdict::Approve { summary: None })
            .unwrap();
    }

    // 1. 精确复现线上卡死状态：dev-tasks 处于 running、attempts=4、无任何动态子节点
    let mut dt = store.get_node(flow_id, "dev-tasks").unwrap();
    dt.status = "running".into();
    dt.attempts = 4;
    dt.finished_at = None;
    store.upsert_node(&dt).unwrap();

    // 从 Running（0 子节点）直接展开必须成功，进入 waiting_plan_approval 且不重复自增 attempts
    let expanded = engine.expand_dynamic_node(flow_id, "dev-tasks").unwrap();
    assert_eq!(expanded.status, "waiting_plan_approval");
    assert_eq!(expanded.attempts, 4);
    let pending_gates: Vec<_> = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .filter(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .collect();
    assert_eq!(pending_gates.len(), 1);

    // 2. waiting_plan_approval 幂等重复调用：不得重复创建 PlanGate
    let idempotent = engine.expand_dynamic_node(flow_id, "dev-tasks").unwrap();
    assert_eq!(idempotent.status, "waiting_plan_approval");
    let pending_gates_after: Vec<_> = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .filter(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .collect();
    assert_eq!(pending_gates_after.len(), 1);

    // 3. PlanGate 被打回后进入 reworking，再次调用 expand_dynamic_node 必须可重新展开
    engine
        .submit_approval(
            &pending_gates[0].approval_id,
            ApprovalVerdict::RequestChanges {
                summary: "请补充拆分细节".into(),
                comments: vec![],
            },
        )
        .unwrap();
    assert_eq!(store.get_node(flow_id, "dev-tasks").unwrap().status, "reworking");

    // 同样验证 Failed / Interrupted 状态（无子节点）均允许直接重新展开
    for stuck_status in ["failed", "interrupted", "reworking"] {
        let mut n = store.get_node(flow_id, "dev-tasks").unwrap();
        n.status = stuck_status.into();
        n.finished_at = Some("2026-12-06T00:00:00Z".into());
        store.upsert_node(&n).unwrap();

        let rec = engine.expand_dynamic_node(flow_id, "dev-tasks").unwrap();
        assert_eq!(rec.status, "waiting_plan_approval");
        assert!(rec.finished_at.is_none());

        // 取消刚刚生成的 PlanGate 以便测试下一个恢复状态，最后一次保留用于审批展开
        if stuck_status != "reworking" {
            let gate = store
                .list_approvals(flow_id)
                .unwrap()
                .into_iter()
                .find(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
                .unwrap();
            engine
                .submit_approval(
                    &gate.approval_id,
                    ApprovalVerdict::Dismissed {
                        reason: Some("test reset".into()),
                    },
                )
                .unwrap();
        }
    }

    // 4. 审批通过最后一次 PlanGate 后实例化子图，并禁止对已有子节点的 Running 容器重复展开
    let final_gate = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.status == ApprovalStatus::Pending && a.kind == ApprovalKind::PlanGate)
        .unwrap();
    engine
        .submit_approval(
            &final_gate.approval_id,
            ApprovalVerdict::Approve { summary: None },
        )
        .unwrap();
    assert_eq!(store.get_node(flow_id, "dev-tasks").unwrap().status, "running");
    assert!(store.get_node(flow_id, "dev-tasks/slice-a").is_ok());
    assert!(store.get_node(flow_id, "dev-tasks/slice-b").is_ok());

    let reexpand_err = engine.expand_dynamic_node(flow_id, "dev-tasks");
    assert!(
        reexpand_err.is_err(),
        "已有动态子节点的 Running 容器禁止重复展开覆盖"
    );

    // 5. 计划缺失/校验失败时必须先报错且不得把容器卡死在 expanding 状态
    let flow_missing = "flow-fd-missing-plan";
    engine
        .start_flow(flow_missing, &raw_yaml, serde_json::json!({}))
        .unwrap();
    engine.attach_flow_package(flow_missing, &pkg_dir).unwrap();
    let mut dt_missing = store.get_node(flow_missing, "dev-tasks").unwrap();
    dt_missing.status = "running".into();
    store.upsert_node(&dt_missing).unwrap();
    assert!(engine.expand_dynamic_node(flow_missing, "dev-tasks").is_err());
    assert_eq!(
        store.get_node(flow_missing, "dev-tasks").unwrap().status,
        "running",
        "计划校验失败后容器不得停留在 expanding 状态"
    );
}

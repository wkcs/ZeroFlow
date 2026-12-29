//! v7.0 Phase 3 三档编排内核端到端测试：
//! 1. `deterministic` 零编排 LLM 自动推进并收敛 `end`；
//! 2. `replan` 刹车信号立刻挂起自动推进并唤醒编排；
//! 3. `supervised` 动态 Wave 屏障冻结 Wave 2 -> 活图补丁改图 -> `continue_scope_wave` 放行生效。

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use zf_contracts::model::{GraphPatchOp, GraphPatchTx, HandoffPacket, HandoffSignalKind};
use zf_engine::{RegisterArtifactParams, WorkflowEngine};
use zf_host::{default_socket_endpoint, RunTokenSigner, ZeroFlowZpfHost};
use zf_orchestrator::{OrchestratorService, ScopeAdvanceOutcome};
use zf_store::Store;

mod stub_runtime;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

async fn setup_orch(
    tag: &str,
) -> (
    tempfile::TempDir,
    WorkflowEngine,
    OrchestratorService,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine = WorkflowEngine::new(tag, tag, dir.path(), &root, store).unwrap();
    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let market_dir = zpf_dir.join("market");
    let zpf_host = Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(
            &zpf_dir,
            dir.path(),
            &market_dir,
            &[("zf.test.stub", &stub_runtime::PLUGIN)],
        )
        .await
        .unwrap(),
    );
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint(tag);
    let orch = OrchestratorService::new(engine.clone(), zpf_host, signer, endpoint, tag);
    (dir, engine, orch)
}

#[tokio::test]
async fn deterministic_mode_auto_advances_and_replan_brake_halts_immediately() {
    let (_dir, engine, orch) = setup_orch("v7p3-det").await;

    let wf_yaml = r#"
schema: zeroflow/v1
id: det-pipeline
name: 确定性零中转流水线
version: 1.0.0
orchestration_mode: deterministic
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: step1
    name: 步骤一
  - id: step2
    name: 步骤二
    depends_on: [step1]
  - id: step3
    name: 步骤三
    depends_on: [step2]
"#;
    let flow_id = "flow-det-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    // 1. 完成 step1 后由确定性内核直接推进 step2（零编排 LLM 会话创建）
    let mut s1 = engine.store().get_node(flow_id, "step1").unwrap();
    s1.status = "running".into();
    engine.store().upsert_node(&s1).unwrap();
    let rep1 = engine
        .report_node_completion_with_handoff(
            flow_id,
            "step1",
            "next",
            "step1 done",
            vec![],
            serde_json::json!({}),
            Some(HandoffPacket::from_summary("step1 结论供 step2 直连消费")),
        )
        .unwrap();

    let adv1 = orch
        .advance_scope_after_node_report(flow_id, "step1", &rep1, None)
        .unwrap();
    match adv1 {
        ScopeAdvanceOutcome::AutoAdvanced {
            dispatched_nodes,
            converged_scope_end,
            ..
        } => {
            assert_eq!(dispatched_nodes, vec!["step2".to_string()]);
            assert!(!converged_scope_end);
        }
        other => panic!("期望 AutoAdvanced(step2)，实际: {other:?}"),
    }
    // 全程零编排 LLM 唤醒：无任何绑定 vendor_session_id 的活跃编排会话，也无任何投递给编排的消息
    assert!(
        !engine
            .store()
            .list_agent_sessions(flow_id)
            .unwrap()
            .iter()
            .any(|s| s.role == "orchestrator" && s.vendor_session_id.is_some()),
        "deterministic 模式下不得启动编排 LLM 会话"
    );
    assert!(
        engine
            .store()
            .list_agent_messages(flow_id, None)
            .unwrap()
            .is_empty(),
        "deterministic 模式下不得向编排投递唤醒消息"
    );

    // 2. step2 携带 replan 刹车信号 -> 必须立即挂起（step3 不得被派发）并唤醒编排
    let brake_handoff = HandoffPacket::from_summary("发现上游前提失效")
        .with_signal(HandoffSignalKind::Replan, Some("需求范围变更需重排".into()));
    let rep2 = engine
        .report_node_completion_with_handoff(
            flow_id,
            "step2",
            "next",
            "need replan",
            vec![],
            serde_json::json!({}),
            Some(brake_handoff),
        )
        .unwrap();
    let adv2 = orch
        .advance_scope_after_node_report(flow_id, "step2", &rep2, None)
        .unwrap();
    match adv2 {
        ScopeAdvanceOutcome::WakeOrchestrator { reason_kind, .. } => {
            assert_eq!(reason_kind, "brake_replan");
        }
        other => panic!("期望 WakeOrchestrator(brake_replan)，实际: {other:?}"),
    }
    // 确认 step3 未被自动派发（保持 ready 状态等待重评估）
    assert_eq!(
        engine.store().get_node(flow_id, "step3").unwrap().status,
        "ready"
    );
    assert!(engine
        .store()
        .list_events(flow_id)
        .unwrap()
        .iter()
        .any(|e| e.event_type == "orchestration_brake_triggered"));

    // 3. 人工/编排重评估放行后完成 step3 -> deterministic 模式应自动收敛 end 并标记工作流 completed
    let mut s3 = engine.store().get_node(flow_id, "step3").unwrap();
    s3.status = "running".into();
    engine.store().upsert_node(&s3).unwrap();
    let rep3 = engine
        .report_node_completion_with_handoff(
            flow_id,
            "step3",
            "next",
            "step3 done",
            vec![],
            serde_json::json!({}),
            Some(HandoffPacket::from_summary("全流程产出完成")),
        )
        .unwrap();
    let adv3 = orch
        .advance_scope_after_node_report(flow_id, "step3", &rep3, None)
        .unwrap();
    assert!(matches!(
        adv3,
        ScopeAdvanceOutcome::AutoAdvanced {
            converged_scope_end: true,
            ..
        }
    ));
    assert_eq!(
        engine.store().get_flow(flow_id).unwrap().status,
        "completed"
    );
}

#[tokio::test]
async fn supervised_wave_barrier_freezes_next_wave_allows_live_patch_then_continues() {
    let (_dir, engine, orch) = setup_orch("v7p3-sup").await;

    let wf_yaml = r#"
schema: zeroflow/v1
id: sup-wave-flow
name: 监督波次屏障测试流
version: 1.0.0
orchestration_mode: supervised
orchestrator:
  allow_live_patch: true
security_floor:
  require_approval_for_patch: false
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: plan
    name: 规划
    artifacts:
      - name: dag
        type: markdown
        path: dag.md
  - id: exec
    name: 波次执行
    kind: workflow
    dynamic: true
    depends_on: [plan]
    plan_source: plan.dag
    constraints:
      max_nodes: 10
      max_concurrency: 2
    workflow:
      nodes:
        - id: item
          name: 波次子任务
"#;
    let flow_id = "flow-sup-wave";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let plan_md = r#"```zeroflow-plan
schema: zeroflow-plan/v1
summary: two waves
tasks:
  - id: t1
    title: 波次1任务A
  - id: t2
    title: 波次1任务B
  - id: t3
    title: 波次2汇总
    depends_on: [t1, t2]
```"#;
    engine
        .register_artifact_with_content(
            RegisterArtifactParams {
                flow_id,
                node_key: "plan",
                artifact_name: "dag",
                from_path: None,
                from_git: false,
                registered_by: "tester",
            },
            Some(plan_md.into()),
        )
        .unwrap();
    {
        let mut ex = engine.store().get_node(flow_id, "exec").unwrap();
        ex.status = "ready".into();
        engine.store().upsert_node(&ex).unwrap();
    }
    engine.expand_dynamic_node(flow_id, "exec").unwrap();

    // 模拟 t1 与 t2 并行运行中（同时完成其内部子节点以通过 L0 子工作流递归核验）
    for n in engine.store().list_nodes(flow_id).unwrap() {
        if n.node_key.starts_with("exec/t1/") || n.node_key.starts_with("exec/t2/") {
            let mut sub = n;
            sub.status = "completed".into();
            engine.store().upsert_node(&sub).unwrap();
        }
    }
    for k in ["exec/t1", "exec/t2"] {
        let mut n = engine.store().get_node(flow_id, k).unwrap();
        n.status = "running".into();
        engine.store().upsert_node(&n).unwrap();
    }
    let rep_t1 = engine
        .report_node_completion_with_handoff(
            flow_id,
            "exec/t1",
            "next",
            "t1 done",
            vec![],
            serde_json::json!({}),
            Some(HandoffPacket::from_summary("t1 交接结论")),
        )
        .unwrap();
    let adv_t1 = orch
        .advance_scope_after_node_report(flow_id, "exec/t1", &rep_t1, None)
        .unwrap();
    assert!(matches!(
        adv_t1,
        ScopeAdvanceOutcome::AutoAdvanced {
            waiting_in_flight: true,
            ..
        }
    ));

    // 完成 t2 -> 命中 Wave 0 屏障，冻结 Wave 1 (exec/t3) 并携带 t1/t2 Handoff 唤醒编排
    let rep_t2 = engine
        .report_node_completion_with_handoff(
            flow_id,
            "exec/t2",
            "next",
            "t2 done",
            vec![],
            serde_json::json!({}),
            Some(HandoffPacket::from_summary("t2 交接结论")),
        )
        .unwrap();
    let adv_t2 = orch
        .advance_scope_after_node_report(flow_id, "exec/t2", &rep_t2, None)
        .unwrap();
    match adv_t2 {
        ScopeAdvanceOutcome::WakeOrchestrator {
            reason_kind,
            wave_handoffs,
            ..
        } => {
            assert_eq!(reason_kind, "wave_barrier");
            assert_eq!(wave_handoffs.len(), 2);
        }
        other => panic!("期望 Wave 屏障唤醒，实际: {other:?}"),
    }
    assert_eq!(
        engine.store().get_node(flow_id, "exec/t3").unwrap().status,
        "ready"
    );
    assert!(engine
        .store()
        .list_events(flow_id)
        .unwrap()
        .iter()
        .any(|e| e.event_type == "wave_barrier_reached"));

    // 编排在屏障期间提交受控活图补丁：在 exec/t3 之前插入 exec/t2_check
    engine
        .apply_graph_patch_tx(
            flow_id,
            GraphPatchTx {
                scope_node_key: Some("exec".into()),
                reason: "Wave 0 发现风险，波次间补插核查节点".into(),
                ops: vec![GraphPatchOp::InsertNode {
                    id: "t2_check".into(),
                    title: "临时核查".into(),
                    agent: None,
                    runtime: Some("stub".into()),
                    model: Some("stub/v1".into()),
                    prompt_brief: Some("核查 Wave 0 输出".into()),
                    depends_on: Vec::new(),
                    insert_before: Some("exec/t3".into()),
                }],
            },
            "orchestrator_live_patch",
        )
        .unwrap();

    // 调用 continue_scope_wave 放行新插入的 exec/t2_check（而非越过它直接启动 exec/t3）
    let dispatched = orch
        .continue_scope_wave(flow_id, Some("exec"), Some("执行波次核查"), None)
        .unwrap();
    assert_eq!(dispatched, vec!["exec/t2_check".to_string()]);
    assert_eq!(
        engine.store().get_node(flow_id, "exec/t3").unwrap().status,
        "pending"
    );
}

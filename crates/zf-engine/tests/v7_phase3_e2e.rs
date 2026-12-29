//! v7.0 Phase 3 引擎侧端到端测试：
//! 1. 版本血缘自动采集与 `stale` 脏标记局部传播（并行无关分支严格免受波及）；
//! 2. 受控活图围栏（`UpdateNodeFocus`、`max_nodes`、`allowed_agents`、禁改已完成/运行中节点、直生效开关与 `ruling` 账本）；
//! 3. 动态 Wave 分组与 `scope`/`verify` 透传。

use std::sync::Arc;

use zf_contracts::dsl::parse_workflow_yaml;
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::{
    GraphPatchOp, GraphPatchTx, LedgerEntryKind, RunRole, RunTokenClaims,
};
use zf_engine::{EngineIpcHandler, RegisterArtifactParams, WorkflowEngine};
use zf_host::IpcCommandHandler;
use zf_store::Store;

fn set_node_status(engine: &WorkflowEngine, flow_id: &str, node_key: &str, status: &str) {
    let mut node = engine.store().get_node(flow_id, node_key).unwrap();
    node.status = status.to_string();
    engine.store().upsert_node(&node).unwrap();
}

#[test]
fn artifact_lineage_and_local_stale_propagation_spare_parallel_branch() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let tpl = tmp.path().join("tpl");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&tpl).unwrap();
    let store = Store::open_in_memory().unwrap();
    let engine = WorkflowEngine::new("ws-lin", "Lineage", &ws, &tpl, store).unwrap();

    // 两条独立并行链路：a -> b -> c 与 x -> y
    let wf_yaml = r#"
schema: zeroflow/v1
id: lineage-flow
name: 血缘局部传播测试流
version: 1.0.0
orchestration_mode: deterministic
nodes:
  - id: a
    name: A
    artifacts:
      - name: out
        type: markdown
        path: a.md
  - id: b
    name: B
    depends_on: [a]
    artifacts:
      - name: out
        type: markdown
        path: b.md
  - id: c
    name: C
    depends_on: [b]
    artifacts:
      - name: out
        type: markdown
        path: c.md
  - id: x
    name: X
    artifacts:
      - name: out
        type: markdown
        path: x.md
  - id: y
    name: Y
    depends_on: [x]
    artifacts:
      - name: out
        type: markdown
        path: y.md
"#;
    let flow_id = "flow-lin-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let reg = |nk: &str, text: &str| {
        engine
            .register_artifact_with_content(
                RegisterArtifactParams {
                    flow_id,
                    node_key: nk,
                    artifact_name: "out",
                    from_path: None,
                    from_git: false,
                    registered_by: "tester",
                },
                Some(text.to_string()),
            )
            .unwrap()
    };

    let a_v1 = reg("a", "# A v1\ninitial");
    let b_v1 = reg("b", "# B v1\nfrom A v1");
    let c_v1 = reg("c", "# C v1\nfrom B v1");
    let x_v1 = reg("x", "# X v1\nparallel root");
    let y_v1 = reg("y", "# Y v1\nfrom X v1");

    // 验证自动采集的 derived_from 血缘指针精确无误
    assert!(b_v1
        .derived_from
        .iter()
        .any(|r| r.artifact_key == "a.out" && r.version == 1 && r.blake3 == a_v1.blake3));
    assert!(c_v1
        .derived_from
        .iter()
        .any(|r| r.artifact_key == "b.out" && r.version == 1 && r.blake3 == b_v1.blake3));
    assert!(y_v1
        .derived_from
        .iter()
        .any(|r| r.artifact_key == "x.out" && r.version == 1 && r.blake3 == x_v1.blake3));
    assert!(!y_v1.derived_from.iter().any(|r| r.artifact_key == "a.out"));

    // 改版 A -> v2：仅 b.out 与 c.out 应标为 stale，x.out 与 y.out 必须保持 valid
    let a_v2 = reg("a", "# A v2\nrevised content");
    assert_eq!(a_v2.version, 2);

    let stale_keys: Vec<String> = engine
        .store()
        .list_stale_artifact_versions(flow_id)
        .unwrap()
        .into_iter()
        .map(|a| a.artifact_key)
        .collect();
    assert!(stale_keys.contains(&"b.out".to_string()), "stale={stale_keys:?}");
    assert!(stale_keys.contains(&"c.out".to_string()), "stale={stale_keys:?}");
    assert!(!stale_keys.contains(&"a.out".to_string()));
    assert!(!stale_keys.contains(&"x.out".to_string()));
    assert!(!stale_keys.contains(&"y.out".to_string()));

    // 验证事件已落盘
    let events = engine.store().list_events(flow_id).unwrap();
    assert!(events
        .iter()
        .any(|e| e.event_type == "artifact_stale_propagated"));
}

#[tokio::test]
async fn controlled_live_graph_patch_fences_and_ruling_ledger() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let tpl = tmp.path().join("tpl");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&tpl).unwrap();
    let store = Store::open_in_memory().unwrap();
    let engine = WorkflowEngine::new("ws-patch", "Patch", &ws, &tpl, store).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: live-patch-flow
name: 受控活图围栏测试流
version: 1.0.0
orchestration_mode: supervised
orchestrator:
  allow_live_patch: true
security_floor:
  require_approval_for_patch: false
nodes:
  - id: n1
    name: 步骤1
  - id: n2
    name: 步骤2
    depends_on: [n1]
  - id: dyn_box
    name: 动态容器
    kind: workflow
    dynamic: true
    depends_on: [n2]
    constraints:
      max_nodes: 2
      max_concurrency: 2
      allowed_agents: [worker]
    workflow:
      nodes:
        - id: item
          name: 子任务
"#;
    let flow_id = "flow-patch-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();
    set_node_status(&engine, flow_id, "n1", "completed");
    set_node_status(&engine, flow_id, "n2", "pending");

    let handler = EngineIpcHandler {
        engine: engine.clone(),
    };
    let orch_claims = RunTokenClaims {
        token_id: "t-orch".into(),
        role: RunRole::Orchestrator,
        workspace_id: "ws-patch".into(),
        flow_id: flow_id.into(),
        node_key: Some("_orchestrator".into()),
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: Vec::new(),
        expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
    };

    // 1. allow_live_patch=true && !require_approval_for_patch：编排可直接修改 Pending 节点焦点并生效
    let ok_patch = GraphPatchTx {
        scope_node_key: None,
        reason: "调整未执行节点焦点".into(),
        ops: vec![GraphPatchOp::UpdateNodeFocus {
            node_key: "n2".into(),
            prompt_brief: Some("重点关注性能指标".into()),
        }],
    };
    let resp = handler
        .handle(
            &orch_claims,
            IpcCommand::GraphPatch {
                patch_json: serde_json::to_value(ok_patch).unwrap(),
            },
        )
        .await;
    assert!(matches!(resp, IpcResponse::Ok { .. }), "resp={resp:?}");

    let n2 = engine.store().get_node(flow_id, "n2").unwrap();
    assert_eq!(n2.last_summary.as_deref(), Some("重点关注性能指标"));
    let updated_wf =
        parse_workflow_yaml(&engine.store().get_flow(flow_id).unwrap().workflow_yaml).unwrap();
    assert_eq!(
        updated_wf
            .nodes
            .iter()
            .find(|n| n.id == "n2")
            .and_then(|n| n.prompt_brief.as_deref()),
        Some("重点关注性能指标")
    );
    let rulings = engine
        .store()
        .list_ledger_entries(flow_id, Some(LedgerEntryKind::Ruling), None, None)
        .unwrap();
    assert!(!rulings.is_empty(), "活图生效后应记入 ruling 账本");

    // 2. 硬禁止篡改已完成节点 n1
    let bad_completed = GraphPatchTx {
        scope_node_key: None,
        reason: "越权改已完成节点".into(),
        ops: vec![GraphPatchOp::UpdateNodeFocus {
            node_key: "n1".into(),
            prompt_brief: Some("illegal".into()),
        }],
    };
    let err_completed = engine.validate_graph_patch_tx(flow_id, &bad_completed);
    assert!(err_completed.is_err());

    // 3. 围栏拦截不在 allowed_agents 白名单的 Agent
    let bad_agent = GraphPatchTx {
        scope_node_key: Some("dyn_box".into()),
        reason: "插入非法 agent".into(),
        ops: vec![GraphPatchOp::InsertNode {
            id: "x1".into(),
            title: "非法节点".into(),
            agent: Some("evil-agent".into()),
            runtime: None,
            model: None,
            prompt_brief: None,
            depends_on: Vec::new(),
            insert_before: None,
        }],
    };
    assert!(engine.validate_graph_patch_tx(flow_id, &bad_agent).is_err());

    // 4. 围栏拦截超出 constraints.max_nodes=2
    let bad_count = GraphPatchTx {
        scope_node_key: Some("dyn_box".into()),
        reason: "超上限".into(),
        ops: vec![
            GraphPatchOp::InsertNode {
                id: "t1".into(),
                title: "T1".into(),
                agent: Some("worker".into()),
                runtime: None,
                model: None,
                prompt_brief: None,
                depends_on: Vec::new(),
                insert_before: None,
            },
            GraphPatchOp::InsertNode {
                id: "t2".into(),
                title: "T2".into(),
                agent: Some("worker".into()),
                runtime: None,
                model: None,
                prompt_brief: None,
                depends_on: Vec::new(),
                insert_before: None,
            },
            GraphPatchOp::InsertNode {
                id: "t3".into(),
                title: "T3".into(),
                agent: Some("worker".into()),
                runtime: None,
                model: None,
                prompt_brief: None,
                depends_on: Vec::new(),
                insert_before: None,
            },
        ],
    };
    assert!(engine.validate_graph_patch_tx(flow_id, &bad_count).is_err());
}

#[test]
fn dynamic_plan_wave_grouping_preserves_scope_and_verify() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("ws");
    let tpl = tmp.path().join("tpl");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&tpl).unwrap();
    let store = Store::open_in_memory().unwrap();
    let engine = Arc::new(WorkflowEngine::new("ws-wave", "Wave", &ws, &tpl, store).unwrap());

    let wf_yaml = r#"
schema: zeroflow/v1
id: wave-flow
name: 动态波次测试流
version: 1.0.0
orchestration_mode: supervised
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
          name: 子任务
"#;
    let flow_id = "flow-wave-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let plan_md = r#"# Plan
```zeroflow-plan
schema: zeroflow-plan/v1
summary: 2-wave plan
tasks:
  - id: t1
    title: 任务1
    scope: ["src/a"]
    verify:
      - id: v1
        kind: command
        command: "echo ok"
  - id: t2
    title: 任务2
    scope: ["src/b"]
  - id: t3
    title: 汇总任务
    depends_on: [t1, t2]
```
"#;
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
    set_node_status(&engine, flow_id, "exec", "ready");
    engine.expand_dynamic_node(flow_id, "exec").unwrap();

    // 验证 t1 持久化的 task_inputs_json 完整保留 scope 与 verify
    let t1 = engine.store().get_node(flow_id, "exec/t1").unwrap();
    let parsed_t1 = zf_contracts::plan::parse_persisted_task_spec(t1.task_inputs_json.as_deref())
        .expect("应能解析动态任务快照");
    assert_eq!(parsed_t1.scope, vec!["src/a".to_string()]);
    assert_eq!(parsed_t1.verify.len(), 1);
    assert_eq!(parsed_t1.verify[0].id, "v1");

    // 验证 Kahn Wave 分层为 Wave 0: [t1, t2] 与 Wave 1: [t3]
    let waves = engine.inspect_scope_waves(flow_id, Some("exec")).unwrap();
    assert_eq!(waves.max_concurrency, 2);
    assert_eq!(waves.waves.len(), 2);
    assert_eq!(
        waves.waves[0]
            .tasks
            .iter()
            .map(|t| t.node_key.as_str())
            .collect::<Vec<_>>(),
        vec!["exec/t1", "exec/t2"]
    );
    assert_eq!(
        waves.waves[1]
            .tasks
            .iter()
            .map(|t| t.node_key.as_str())
            .collect::<Vec<_>>(),
        vec!["exec/t3"]
    );
}

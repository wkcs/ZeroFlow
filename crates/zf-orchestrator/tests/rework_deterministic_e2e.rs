use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use zf_engine::{EngineIpcHandler, NodeReportOutcome, WorkflowEngine};
use zf_host::{default_socket_endpoint, start_ipc_server, RunTokenSigner, ZeroFlowZpfHost};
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

async fn boot_test_host(zpf_dir: &std::path::Path, ws_dir: &std::path::Path) -> Arc<ZeroFlowZpfHost> {
    let market_dir = zpf_dir.join("market");
    Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(
            zpf_dir,
            ws_dir,
            &market_dir,
            &[("zf.test.stub", &stub_runtime::PLUGIN)],
        )
        .await
        .unwrap(),
    )
}

#[tokio::test]
async fn deterministic_mode_wakes_orchestrator_on_stall_and_mirrors_events_jsonl() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("det_stall.db")).unwrap();
    let engine = WorkflowEngine::new("ws-det", "DetStall", dir.path(), &root, store.clone()).unwrap();

    // 确定性工作流：step1 -> step2 -> end，并配置 step2:error -> step1（max_reworks: 1）
    let wf_yaml = r#"
schema: zeroflow/v1
id: det-stall-regression
name: 确定性卡死唤醒回归流
version: 1.0.0
orchestration_mode: deterministic
shared:
  runtime: stub
  model: stub/v1
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: step1
    order: 1
    name: 步骤一
    kind: task
    depends_on: [start]
    agent: zf.core/worker
    outputs:
      - id: next
        kind: next
        label: 下一步
  - id: step2
    order: 2
    name: 步骤二
    kind: task
    depends_on: [step1]
    agent: zf.core/worker
    on_failure:
      rework_to: step1
      max_reworks: 1
    outputs:
      - id: next
        kind: next
        label: 下一步
      - id: error
        kind: error
        label: 退回
  - id: end
    order: 3
    name: 结束
    kind: end
    depends_on: [step2]
transitions:
  - from: step2:error
    to: step1
    label: 返工
"#;
    let flow_id = "flow-det-stall";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_det");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = boot_test_host(&zpf_dir, dir.path()).await;
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("det-stall-e2e");
    let mut ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    let orch = OrchestratorService::new(
        engine.clone(),
        Arc::clone(&zpf_host),
        signer,
        &endpoint,
        "ws-det",
    );

    // 1. step1 完成上报 -> deterministic 自动派发 step2，并同步镜像 deterministic_dispatch 到 events.jsonl
    engine.dispatch_node(flow_id, "step1").unwrap();
    let rep1: NodeReportOutcome = engine
        .report_node_completion(
            flow_id,
            "step1",
            "next",
            "步骤一完成",
            vec![],
            serde_json::json!({}),
        )
        .unwrap();
    engine
        .complete_node_with_output(flow_id, "step1", Some("next"), Some("步骤一完成"))
        .unwrap();

    let out1 = orch
        .advance_scope_after_node_report(flow_id, "step1", &rep1, None)
        .unwrap();
    match out1 {
        ScopeAdvanceOutcome::AutoAdvanced {
            dispatched_nodes, ..
        } => {
            assert_eq!(dispatched_nodes, vec!["step2".to_string()]);
        }
        other => panic!("step1 完成后应自动派发 step2，实际得到: {other:?}"),
    }

    let events_jsonl = engine.vault().flow_dir(flow_id).join("events.jsonl");
    let jsonl_text = fs::read_to_string(&events_jsonl).unwrap();
    assert!(
        jsonl_text.contains("deterministic_dispatch"),
        "deterministic_dispatch 事件必须同步落盘 events.jsonl"
    );
    let jsonl_count = jsonl_text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .count();
    let db_count = store.list_events(flow_id).unwrap().len();
    assert_eq!(
        jsonl_count, db_count,
        "deterministic_dispatch 后 events.jsonl 行数必须与 SQLite events 严格一致"
    );

    // 2. 模拟 step2 完成但尚未进入 end 且无可派发/在跑节点（如返工耗尽升级或分支裁剪卡死）
    // 将 step2 与 end 置于非 ready 状态后调用 advance_scope_after_node_report
    let mut step2 = store.get_node(flow_id, "step2").unwrap();
    step2.status = "completed".into();
    step2.active_output = Some("error".into());
    store.upsert_node(&step2).unwrap();
    let mut end_node = store.get_node(flow_id, "end").unwrap();
    end_node.status = "skipped".into();
    end_node.active_output = None;
    store.upsert_node(&end_node).unwrap();

    // 使用 output == "next" 的回报对象，确保验证 deterministic_stalled 兜底分支（而非 error_exit 早退）
    let out_stall = orch
        .advance_scope_after_node_report(flow_id, "step2", &rep1, None)
        .unwrap();
    match out_stall {
        ScopeAdvanceOutcome::WakeOrchestrator {
            reason_kind,
            detail,
            ..
        } => {
            assert_eq!(
                reason_kind, "deterministic_stalled",
                "无就绪且无在跑节点且未到达 end 时必须唤醒编排"
            );
            assert!(detail.contains("step2"));
        }
        other => panic!("确定性卡死必须返回 WakeOrchestrator(deterministic_stalled)，实际: {other:?}"),
    }

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

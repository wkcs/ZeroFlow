use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use zf_engine::{EngineIpcHandler, WorkflowEngine};
use zf_host::{default_socket_endpoint, start_ipc_server, RunTokenSigner, ZeroFlowZpfHost};
use zf_orchestrator::{OrchestratorError, OrchestratorService, WatchdogError};
use zf_store::Store;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

#[tokio::test]
async fn orchestrator_runs_zero_runtime_end_to_end_and_triggers_watchdog() {
    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine = WorkflowEngine::new("ws-orch", "Orch", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: orch-demo
name: 双核编排测试流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: zero
  model: zero/deterministic-v1
shared:
  runtime: zero
  model: zero/deterministic-v1
  skills: [zf-artifact-protocol, zf-approval-protocol]
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: builtins/agents/analyst.md
    artifacts:
      - name: prd
        type: markdown
        template: builtins/templates/prd.md
        path: review/prd.md
"#;
    let flow_id = "flow-orch-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let zpf_host = Arc::new(ZeroFlowZpfHost::boot(&zpf_dir, dir.path()).await.unwrap());
    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint("orch-e2e");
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
        "ws-orch",
    );

    // 1. 编排对话测试
    let reply = orch
        .chat_with_orchestrator(flow_id, "请汇报当前工作流状态")
        .await
        .unwrap();
    assert!(reply.content.contains("clarify"));
    assert_eq!(
        store
            .list_transcript_items(flow_id, Some("orchestrator"), None, None)
            .unwrap()
            .len(),
        2
    );

    // 2. 守卫验证：如果 Runtime 没登记必填交付件就试图结束，before_stop 必须阻断！
    let guard_err = orch
        .execute_node_with_runtime(
            flow_id,
            "clarify",
            "什么都不登记直接退出",
            Some("zero"),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(matches!(guard_err, OrchestratorError::GuardBlocked(_)));

    // 3. 看门狗验证：[SIM:STALL] 静默卡死应在短超时后被 SemanticInactivityTimeout 强杀
    // 先将节点重置回 Ready 模拟下次重试
    let mut node_rec = store.get_node(flow_id, "clarify").unwrap();
    node_rec.status = "ready".into();
    store.upsert_node(&node_rec).unwrap();

    let stall_err = orch
        .execute_node_with_runtime(
            flow_id,
            "clarify",
            "[SIM:STALL]",
            Some("zero"),
            Duration::from_millis(120),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        stall_err,
        OrchestratorError::Watchdog(WatchdogError::SemanticInactivityTimeout(_))
    ));

    // 4. 完整成功执行：Runtime 通过真实本地 IPC 登记 PRD 并完成节点
    let mut node_rec2 = store.get_node(flow_id, "clarify").unwrap();
    node_rec2.status = "ready".into();
    store.upsert_node(&node_rec2).unwrap();

    let draft = dir.path().join("prd_draft.md");
    fs::write(
        &draft,
        "---\ntitle: 编排闭环\nstatus: final\n---\n# 编排闭环\n## 1. 背景与目标\n目标\n## 2. 需求范围\n范围\n## 3. 验收标准\n通过\n",
    )
    .unwrap();
    let prompt = format!("[SIM:REGISTER:prd:{}]\n请输出澄清文档", draft.display());
    let ok_out = orch
        .execute_node_with_runtime(
            flow_id,
            "clarify",
            &prompt,
            Some("zero"),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert!(ok_out.session_id.is_some());
    assert_eq!(ok_out.input_tokens, 120);
    assert_eq!(store.get_flow(flow_id).unwrap().status, "completed");

    // 校验 subagent 只读对话与工具事件已落库供 UI 查看
    let sub_logs = store
        .list_transcript_items(flow_id, Some("subagent"), Some("clarify"), None)
        .unwrap();
    assert!(sub_logs.iter().any(|l| l.role == "tool_call"));
    assert!(sub_logs.iter().any(|l| l.role == "assistant"));

    ipc_srv.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

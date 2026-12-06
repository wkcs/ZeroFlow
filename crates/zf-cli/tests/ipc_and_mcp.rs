use std::sync::Arc;

use chrono::{Duration, Utc};
use tokio::io::BufReader;
use zf_cli::mcp::run_mcp_loop;
use zf_contracts::dsl::{default_outputs_for_kind, parse_workflow_yaml, NodeKind};
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::model::{RunRole, RunTokenClaims};
use zf_host::{
    default_socket_endpoint, send_ipc_request, start_ipc_server, RunTokenSigner, VaultIpcHandler,
};
use zf_store::{FlowRecord, NodeRecord, Store, WorkspaceRecord};
use zf_vault::{ArtifactVault, WorkspaceToml};

#[tokio::test]
async fn ipc_rbac_and_mcp_stdio_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("private.db")).unwrap();
    store
        .upsert_workspace(&WorkspaceRecord {
            id: "ws-1".into(),
            name: "demo".into(),
            root_path: dir.path().display().to_string(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 2,
            skills: Vec::new(),
            mcps: vec!["zeroflow-core".into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
            env: Default::default(),
            created_at: Utc::now().to_rfc3339(),
        })
        .unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: ipc-demo
name: IPC测试流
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
        path: review/prd.md
"#;
    let wf = parse_workflow_yaml(wf_yaml).unwrap();
    store
        .insert_flow(&FlowRecord {
            flow_id: "flow-ipc-1".into(),
            workspace_id: "ws-1".into(),
            workflow_id: wf.id.clone(),
            workflow_name: wf.name.clone(),
            workflow_version: wf.version.clone(),
            status: "running".into(),
            workflow_yaml: wf_yaml.into(),
            inputs_json: "{}".into(),
            orchestrator_session_id: None,
            active_node_key: Some("clarify".into()),
            total_reworks: 0,
            total_human_turns: 0,
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
        })
        .unwrap();
    store
        .upsert_node(&NodeRecord {
            flow_id: "flow-ipc-1".into(),
            node_key: "clarify".into(),
            parent_node_key: None,
            node_id: "clarify".into(),
            title: "需求澄清".into(),
            dir_rel_path: "01-clarify".into(),
            kind: "task".into(),
            is_dynamic: false,
            mode: "standard".into(),
            outputs: default_outputs_for_kind(NodeKind::Task),
            active_output: None,
            status: "running".into(),
            depends_on: vec![],
            agent_id: Some("analyst".into()),
            runtime_id: Some("claude-code".into()),
            model_id: None,
            resume_session_id: None,
            last_summary: None,
            attempts: 1,
            rework_count: 0,
            human_turns: 0,
            started_at: Some(Utc::now().to_rfc3339()),
            finished_at: None,
        })
        .unwrap();

    let vault = ArtifactVault::new(dir.path(), store.clone());
    vault
        .init_workspace(&WorkspaceToml {
            schema: 1,
            workspace_id: "ws-1".into(),
            name: "demo".into(),
            default_runtime: "claude-code".into(),
            default_model: None,
            default_reasoning_effort: None,
            max_concurrency: 2,
            skills: Vec::new(),
            mcps: vec!["zeroflow-core".into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
        })
        .unwrap();
    vault
        .init_flow_space("flow-ipc-1", wf_yaml, &["01-clarify".into()])
        .unwrap();

    let signer = RunTokenSigner::random();
    let executor_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-exec".into(),
            role: RunRole::Executor,
            workspace_id: "ws-1".into(),
            flow_id: "flow-ipc-1".into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec!["prd".into()],
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();

    let endpoint = default_socket_endpoint("ipc-test");
    let handler = Arc::new(VaultIpcHandler {
        store,
        vault,
        workflow: wf,
        template_root: dir.path().to_path_buf(),
    });
    let mut server = start_ipc_server(endpoint.clone(), signer, handler)
        .await
        .unwrap();

    // 1. executor 越权调用 dispatch.run 必须被拒绝
    let forbid_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: executor_token.clone(),
            command: IpcCommand::DispatchRun {
                target: "clarify".into(),
                brief: "x".into(),
            },
        },
    )
    .await
    .unwrap();
    assert!(matches!(forbid_resp, IpcResponse::Err { code, .. } if code == "FORBIDDEN"));

    // 2. 通过 MCP stdio 协议登记并召回交付件
    let stage_md = dir.path().join("prd_draft.md");
    std::fs::write(&stage_md, "# 需求文档\n## 1. 目标\n通过 MCP 登记\n").unwrap();

    let mcp_input = format!(
        "{}\n{}\n{}\n{}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_register",
                "arguments": {
                    "name": "prd",
                    "from_path": stage_md.display().to_string()
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_recall",
                "arguments": {
                    "target": "clarify.prd",
                    "level": "full"
                }
            }
        }),
    );

    let mut out_buf: Vec<u8> = Vec::new();
    run_mcp_loop(
        BufReader::new(mcp_input.as_bytes()),
        &mut out_buf,
        endpoint,
        executor_token,
    )
    .await
    .unwrap();

    let out_str = String::from_utf8(out_buf).unwrap();
    let lines: Vec<&str> = out_str.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[0].contains("zeroflow-core"));
    assert!(lines[1].contains("zf_artifact_register"));
    assert!(lines[1].contains("zf_artifact_list"));
    assert!(lines[1].contains("zf_artifact_inspect"));
    assert!(lines[1].contains("zf_artifact_diff"));
    assert!(lines[1].contains("zf_flow_init"));
    assert!(lines[1].contains("zf_flow_update"));
    assert!(lines[1].contains("zf_flow_archive"));
    assert!(lines[1].contains("zf_node_info"));
    assert!(lines[1].contains("zf_node_report"));
    assert!(lines[1].contains("zf_dynamic_split"));
    assert!(lines[1].contains("zf_dynamic_expand"));
    assert!(lines[1].contains("zf_node_resume"));
    assert!(lines[1].contains("zf_node_send"));
    assert!(lines[1].contains("zf_agent_list"));
    assert!(lines[1].contains("zf_agent_inspect"));
    assert!(lines[1].contains("zf_agent_send"));
    assert!(lines[1].contains("zf_node_complete"));
    assert!(lines[2].contains(r#""isError":false"#));
    assert!(lines[3].contains("通过 MCP 登记"));

    server.shutdown();
}

#[tokio::test]
async fn mcp_full_lifecycle_flow_artifact_and_node_tools() {
    use zf_engine::{EngineIpcHandler, WorkflowEngine};

    let dir = tempfile::tempdir().unwrap();
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf();
    let store = Store::open(&dir.path().join("mcp_life.db")).unwrap();
    let engine = WorkflowEngine::new("ws-mcp", "MCP", dir.path(), &root, store).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: mcp-life-demo
name: MCP 全生命周期验证流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: zero
shared:
  runtime: zero
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: clarify
    order: 1
    name: 需求澄清
    kind: task
    agent: builtins/agents/analyst.md
    artifacts:
      - name: prd
        type: markdown
        path: review/prd.md
  - id: end
    order: 2
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: clarify
  - id: e2
    source: clarify
    source_output: next
    target: end
"#;
    let flow_id = "flow-mcp-life";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();

    let signer = RunTokenSigner::random();
    let orch_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-orch".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-mcp".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();
    let exec_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-exec-clarify".into(),
            role: RunRole::Executor,
            workspace_id: "ws-mcp".into(),
            flow_id: flow_id.into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec!["prd".into()],
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();

    let endpoint = default_socket_endpoint("mcp-life-test");
    let mut server = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    // 1. 编排端 MCP：zf_flow_init -> zf_flow_status -> zf_node_info
    let orch_calls = format!(
        "{}\n{}\n{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "zf_flow_init",
                "arguments": {
                    "request": "实现支持多租户配额管理的 API 网关"
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "zf_flow_status",
                "arguments": { "include_events": true }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "zf_node_info",
                "arguments": { "target": "clarify" }
            }
        }),
    );
    let mut orch_out = Vec::new();
    run_mcp_loop(
        BufReader::new(orch_calls.as_bytes()),
        &mut orch_out,
        endpoint.clone(),
        orch_token.clone(),
    )
    .await
    .unwrap();
    let orch_lines: Vec<String> = String::from_utf8(orch_out)
        .unwrap()
        .lines()
        .map(ToString::to_string)
        .collect();
    assert_eq!(orch_lines.len(), 3);
    assert!(orch_lines[0].contains(r#""isError":false"#));
    assert!(orch_lines[1].contains("clarify"));
    assert!(orch_lines[2].contains("review/prd.md"));

    // 引擎派发 clarify 进入 running，随后执行端 MCP 完成登记、查询与上报
    engine.dispatch_node(flow_id, "clarify").unwrap();
    let draft = dir.path().join("mcp_prd.md");
    std::fs::write(&draft, "# 多租户配额网关 PRD\n## 1. 目标\n通过 MCP 全流程验证\n").unwrap();

    let exec_calls = format!(
        "{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_register",
                "arguments": { "name": "prd", "from_path": draft.display().to_string() }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_list",
                "arguments": { "node_key": "clarify", "latest_only": true }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_inspect",
                "arguments": { "target": "clarify.prd" }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "zf_node_report",
                "arguments": {
                    "output": "next",
                    "summary": "PRD 已就绪，请总编排推进至结束"
                }
            }
        }),
    );
    let mut exec_out = Vec::new();
    run_mcp_loop(
        BufReader::new(exec_calls.as_bytes()),
        &mut exec_out,
        endpoint.clone(),
        exec_token,
    )
    .await
    .unwrap();
    let exec_lines: Vec<String> = String::from_utf8(exec_out)
        .unwrap()
        .lines()
        .map(ToString::to_string)
        .collect();
    assert_eq!(exec_lines.len(), 4);
    for line in &exec_lines {
        assert!(line.contains(r#""isError":false"#), "exec call error: {line}");
    }
    assert!(exec_lines[1].contains("clarify.prd"));
    assert!(exec_lines[2].contains("blake3"));
    assert!(exec_lines[3].contains("_orchestrator"));

    // 2. 编排端 MCP：zf_artifact_verify -> zf_node_complete -> zf_flow_events -> zf_flow_archive
    let finish_calls = format!(
        "{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_verify",
                "arguments": { "target": "clarify", "completeness_only": true }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "zf_node_complete",
                "arguments": { "target": "clarify", "output": "next", "summary": "齐全通过", "wait_for_review": false }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "zf_flow_events",
                "arguments": { "limit": 20 }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 23,
            "method": "tools/call",
            "params": {
                "name": "zf_flow_archive",
                "arguments": { "summary": "MCP 全链路归档完成" }
            }
        }),
    );
    let mut finish_out = Vec::new();
    run_mcp_loop(
        BufReader::new(finish_calls.as_bytes()),
        &mut finish_out,
        endpoint,
        orch_token,
    )
    .await
    .unwrap();
    let finish_lines: Vec<String> = String::from_utf8(finish_out)
        .unwrap()
        .lines()
        .map(ToString::to_string)
        .collect();
    assert_eq!(finish_lines.len(), 4);
    for line in &finish_lines {
        assert!(line.contains(r#""isError":false"#), "finish call error: {line}");
    }
    let verify_rpc: serde_json::Value = serde_json::from_str(&finish_lines[0]).unwrap();
    let verify_text = verify_rpc["result"]["content"][0]["text"].as_str().unwrap();
    let verify_payload: serde_json::Value = serde_json::from_str(verify_text).unwrap();
    assert_eq!(verify_payload["data"]["complete"], true);
    assert!(finish_lines[2].contains("node_reported"));
    assert!(finish_lines[3].contains(".tar.zst"));

    server.shutdown();
}

#[tokio::test]
async fn mcp_review_submit_blocks_until_human_approves() {
    use zf_contracts::model::{ApprovalKind, ApprovalStatus, ApprovalVerdict};
    use zf_engine::{EngineIpcHandler, RegisterArtifactParams, WorkflowEngine};

    let dir = tempfile::tempdir().unwrap();
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf();
    let store = Store::open(&dir.path().join("mcp_rev.db")).unwrap();
    let engine = WorkflowEngine::new("ws-rev", "Rev", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: mcp-rev-demo
name: MCP 阻塞评审验证
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: zero
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    kind: task
    artifacts:
      - name: prd
        type: markdown
        path: review/prd.md
"#;
    let flow_id = "flow-mcp-rev";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();
    engine.dispatch_node(flow_id, "clarify").unwrap();
    let draft = dir.path().join("prd.md");
    std::fs::write(&draft, "# PRD\n内容\n").unwrap();
    engine
        .register_artifact(RegisterArtifactParams {
            flow_id,
            node_key: "clarify",
            artifact_name: "prd",
            from_path: Some(draft),
            from_git: false,
            registered_by: "executor",
        })
        .unwrap();

    let signer = RunTokenSigner::random();
    let exec_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-rev-exec".into(),
            role: RunRole::Executor,
            workspace_id: "ws-rev".into(),
            flow_id: flow_id.into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec!["prd".into()],
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();

    let endpoint = default_socket_endpoint("mcp-rev-test");
    let mut server = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    // 后台模拟人类在 80ms 后通过审批
    let eng_bg = engine.clone();
    let store_bg = store.clone();
    tokio::spawn(async move {
        loop {
            if let Some(apr) = store_bg
                .list_approvals(flow_id)
                .unwrap_or_default()
                .into_iter()
                .find(|a| a.kind == ApprovalKind::ArtifactReview && a.status == ApprovalStatus::Pending)
            {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                eng_bg
                    .submit_approval(
                        &apr.approval_id,
                        ApprovalVerdict::Approve {
                            summary: Some("MCP 阻塞评审通过".into()),
                        },
                    )
                    .unwrap();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });

    let req_line = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 99,
            "method": "tools/call",
            "params": {
                "name": "zf_review_submit",
                "arguments": { "target": "clarify.prd", "title": "请评审 PRD" }
            }
        })
    );
    let t0 = std::time::Instant::now();
    let mut out_buf = Vec::new();
    run_mcp_loop(
        BufReader::new(req_line.as_bytes()),
        &mut out_buf,
        endpoint,
        exec_token,
    )
    .await
    .unwrap();
    let elapsed = t0.elapsed();
    assert!(
        elapsed >= std::time::Duration::from_millis(60),
        "zf_review_submit 应阻塞至人类完成评审后返回，实际耗时 {elapsed:?}"
    );
    let out_str = String::from_utf8(out_buf).unwrap();
    assert!(out_str.contains(r#""isError":false"#));
    assert!(out_str.contains("approved"));
    assert!(out_str.contains("MCP 阻塞评审通过"));

    server.shutdown();
}

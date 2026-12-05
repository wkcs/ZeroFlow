use std::sync::Arc;

use chrono::{Duration, Utc};
use tokio::io::BufReader;
use zf_cli::mcp::run_mcp_loop;
use zf_contracts::dsl::parse_workflow_yaml;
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
            mode: "standard".into(),
            status: "running".into(),
            depends_on: vec![],
            agent_id: Some("analyst".into()),
            runtime_id: Some("claude-code".into()),
            model_id: None,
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
            step_key: None,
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
    assert!(lines[2].contains(r#""isError":false"#));
    assert!(lines[3].contains("通过 MCP 登记"));

    server.shutdown();
}

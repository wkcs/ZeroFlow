use std::sync::Arc;

use chrono::{Duration, Utc};
use tokio::io::{AsyncWriteExt, BufReader};
use zf_cli::mcp::run_mcp_loop;
use zf_contracts::dsl::{default_outputs_for_kind, parse_workflow_yaml, NodeKind};
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::model::{ApprovalKind, ApprovalStatus, ApprovalVerdict, RunRole, RunTokenClaims};
use zf_engine::{EngineIpcHandler, WorkflowEngine};
use zf_host::{
    default_socket_endpoint, send_ipc_request, start_ipc_server, RunTokenSigner, VaultIpcHandler,
};
use zf_store::{FlowRecord, NodeRecord, Store, WorkspaceRecord};
use zf_vault::{ArtifactVault, WorkspaceToml};

fn extract_tool_names(rpc_line: &str) -> Vec<String> {
    let val: serde_json::Value = serde_json::from_str(rpc_line).unwrap();
    val["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.get("name").and_then(|v| v.as_str()).map(ToString::to_string))
        .collect()
}

#[tokio::test]
async fn ipc_rbac_role_filtered_mcp_and_inline_register() {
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
  agent: zf.core/orchestrator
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
            inputs_json: r#"{"user_request":"构建 RBAC 权限测试流"}"#.into(),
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
            agent_id: Some("zf.core/worker".into()),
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

    // 1. executor 越权调用 Dispatch 必须被 IPC RBAC 拒绝
    let forbid_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: executor_token.clone(),
            command: IpcCommand::Dispatch {
                action: "run".into(),
                target: "clarify".into(),
                brief: Some("x".into()),
                message: None,
                session_id: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(matches!(forbid_resp, IpcResponse::Err { code, .. } if code == "FORBIDDEN"));

    // 2. MCP stdio：协议版本协商 + Executor 严格 6 工具裁剪 + 直接 content 内联登记 + zf_artifact_read + 废弃工具拦截
    let mcp_input = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#,
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_register",
                "arguments": {
                    "name": "prd",
                    "content": "# 需求文档\n## 1. 目标\n通过 MCP content 直接登记，无需临时文件\n"
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_read",
                "arguments": {
                    "mode": "full",
                    "target": "clarify.prd"
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "zf_flow_init",
                "arguments": { "request": "should be rejected" }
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
    assert_eq!(lines.len(), 5);
    assert!(lines[0].contains("zeroflow-core"));
    assert!(lines[0].contains("2025-06-18"));

    let exec_tools = extract_tool_names(lines[1]);
    assert_eq!(
        exec_tools,
        vec![
            "zf_context",
            "zf_artifact_register",
            "zf_artifact_read",
            "zf_ask",
            "zf_permission_request",
            "zf_node_report",
        ]
    );
    assert!(lines[2].contains(r#""isError":false"#), "register failed: {}", lines[2]);
    assert!(lines[3].contains("通过 MCP content 直接登记"));
    assert!(lines[4].contains(r#""isError":true"#));
    assert!(lines[4].contains("REMOVED_TOOL"));

    server.shutdown();
}

#[tokio::test]
async fn mcp_role_matrix_and_full_v3_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let tpl_dir = dir.path().join("templates");
    std::fs::create_dir_all(&tpl_dir).unwrap();
    std::fs::write(tpl_dir.join("prd_tpl.md"), "# PRD 模板\n## 背景\n").unwrap();

    let store = Store::open(&dir.path().join("mcp_life.db")).unwrap();
    let engine = WorkflowEngine::new("ws-mcp", "MCP", dir.path(), dir.path(), store).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: mcp-life-demo
name: MCP v3 全生命周期验证流
version: 1.0.0
security_floor:
  allow_orchestrator_patch: true
orchestrator:
  agent: zf.core/orchestrator
  runtime: claude-code
shared:
  runtime: claude-code
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: clarify
    order: 1
    name: 需求澄清
    kind: task
    agent: zf.core/worker
    artifacts:
      - name: prd
        type: markdown
        path: review/prd.md
        template: templates/prd_tpl.md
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
        .start_flow(
            flow_id,
            wf_yaml,
            serde_json::json!({ "user_request": "实现支持多租户配额管理的 API 网关" }),
        )
        .unwrap();

    let signer = RunTokenSigner::random();
    let root_orch_token = signer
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
    let sub_orch_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-sub".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-mcp".into(),
            flow_id: flow_id.into(),
            node_key: Some("dev-tasks".into()),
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

    // 1. 校验 Sub-Orchestrator 恰好暴露 12 工具，Root-Orchestrator (allow_orchestrator_patch=true) 恰好暴露 13 工具且无 zf_node_report
    let list_req = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}\n";
    let mut sub_out = Vec::new();
    run_mcp_loop(
        BufReader::new(list_req.as_bytes()),
        &mut sub_out,
        endpoint.clone(),
        sub_orch_token,
    )
    .await
    .unwrap();
    let sub_tools = extract_tool_names(String::from_utf8(sub_out).unwrap().trim());
    assert_eq!(sub_tools.len(), 12);
    assert!(sub_tools.contains(&"zf_node_report".to_string()));
    assert!(!sub_tools.contains(&"zf_flow_archive".to_string()));
    assert!(!sub_tools.contains(&"zf_graph_patch".to_string()));

    let mut root_out = Vec::new();
    run_mcp_loop(
        BufReader::new(list_req.as_bytes()),
        &mut root_out,
        endpoint.clone(),
        root_orch_token.clone(),
    )
    .await
    .unwrap();
    let root_tools = extract_tool_names(String::from_utf8(root_out).unwrap().trim());
    assert_eq!(root_tools.len(), 13);
    assert!(root_tools.contains(&"zf_flow_archive".to_string()));
    assert!(root_tools.contains(&"zf_graph_patch".to_string()));
    assert!(!root_tools.contains(&"zf_node_report".to_string()));

    // 2. 引擎派发 clarify 进入 running，执行端调用 zf_context -> zf_artifact_register (content) -> zf_artifact_read (list+summary) -> zf_node_report
    engine.dispatch_node(flow_id, "clarify").unwrap();
    let exec_calls = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": { "name": "zf_context", "arguments": {} }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_register",
                "arguments": {
                    "name": "prd",
                    "content": "# 多租户配额网关 PRD\n## 1. 目标\n通过 v3 MCP 全流程验证\n"
                }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_read",
                "arguments": { "mode": "list", "node_key": "clarify", "latest_only": true }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": {
                "name": "zf_artifact_read",
                "arguments": { "mode": "summary", "target": "clarify.prd" }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 14,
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
    assert_eq!(exec_lines.len(), 5);
    for line in &exec_lines {
        assert!(line.contains(r#""isError":false"#), "exec call error: {line}");
    }
    assert!(exec_lines[0].contains("PRD 模板"));
    assert!(exec_lines[2].contains("clarify.prd"));
    assert!(exec_lines[3].contains("多租户配额网关"));
    assert!(exec_lines[4].contains("_orchestrator"));

    // 3. 顶层编排端完成节点并归档
    let finish_calls = format!(
        "{}\n{}\n{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 20,
            "method": "tools/call",
            "params": {
                "name": "zf_flow_status",
                "arguments": { "include_events": true }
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
                "name": "zf_flow_archive",
                "arguments": { "summary": "MCP v3 全链路归档完成" }
            }
        }),
    );
    let mut finish_out = Vec::new();
    run_mcp_loop(
        BufReader::new(finish_calls.as_bytes()),
        &mut finish_out,
        endpoint,
        root_orch_token,
    )
    .await
    .unwrap();
    let finish_lines: Vec<String> = String::from_utf8(finish_out)
        .unwrap()
        .lines()
        .map(ToString::to_string)
        .collect();
    assert_eq!(finish_lines.len(), 3);
    for line in &finish_lines {
        assert!(line.contains(r#""isError":false"#), "finish call error: {line}");
    }
    assert!(finish_lines[0].contains("node_reported"));
    assert!(finish_lines[2].contains(".tar.zst"));

    server.shutdown();
}

#[tokio::test]
async fn mcp_ask_strict_schema_hot_wait_suspend_and_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf();
    let store = Store::open(&dir.path().join("mcp_ask.db")).unwrap();
    let engine = WorkflowEngine::new("ws-ask", "Ask", dir.path(), &root, store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: mcp-ask-demo
name: MCP Ask 严格 Schema 与挂起/取消验证
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
  runtime: claude-code
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    kind: task
"#;
    let flow_id = "flow-mcp-ask";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();
    engine.dispatch_node(flow_id, "clarify").unwrap();

    let signer = RunTokenSigner::random();
    let exec_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-ask-exec".into(),
            role: RunRole::Executor,
            workspace_id: "ws-ask".into(),
            flow_id: flow_id.into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: vec![],
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();

    let endpoint = default_socket_endpoint("mcp-ask-test");
    let mut server = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    // 1. 测试无 `kind` 字段的 v3.0 `questions[]` Schema + 热等待超时优雅挂起（hot_wait_ms=60）
    let suspend_req = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 101,
            "method": "tools/call",
            "params": {
                "name": "zf_ask",
                "arguments": {
                    "title": "鉴权方案确认",
                    "prompt": "请选择接口鉴权方式",
                    "questions": [{
                        "key": "auth_mode",
                        "label": "鉴权方式",
                        "type": "single_select",
                        "options": ["JWT (推荐)", "Session Cookie"]
                    }],
                    "hot_wait_ms": 60
                }
            }
        })
    );
    let mut suspend_out = Vec::new();
    run_mcp_loop(
        BufReader::new(suspend_req.as_bytes()),
        &mut suspend_out,
        endpoint.clone(),
        exec_token.clone(),
    )
    .await
    .unwrap();
    let suspend_str = String::from_utf8(suspend_out).unwrap();
    assert!(suspend_str.contains(r#""isError":false"#), "{suspend_str}");
    assert!(suspend_str.contains("suspended_waiting_human"), "{suspend_str}");

    // 2. 测试人类在热等待窗口内提交回答，阻塞调用立即拿到答案返回
    let eng_bg = engine.clone();
    let store_bg = store.clone();
    tokio::spawn(async move {
        loop {
            let pending: Vec<_> = store_bg
                .list_approvals(flow_id)
                .unwrap_or_default()
                .into_iter()
                .filter(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
                .collect();
            if pending.len() >= 2 {
                let latest = pending.last().unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                eng_bg
                    .submit_approval(
                        &latest.approval_id,
                        ApprovalVerdict::Answered {
                            answers: serde_json::json!({ "auth_mode": "JWT (推荐)" }),
                        },
                    )
                    .unwrap();
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    });

    let resolve_req = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 102,
            "method": "tools/call",
            "params": {
                "name": "zf_ask",
                "arguments": {
                    "title": "二次确认",
                    "prompt": "请确认最终选型",
                    "questions": [{
                        "key": "auth_mode",
                        "label": "鉴权方式",
                        "type": "single_select",
                        "options": ["JWT (推荐)", "Session Cookie"]
                    }],
                    "hot_wait_ms": 5000
                }
            }
        })
    );
    let mut resolve_out = Vec::new();
    run_mcp_loop(
        BufReader::new(resolve_req.as_bytes()),
        &mut resolve_out,
        endpoint.clone(),
        exec_token.clone(),
    )
    .await
    .unwrap();
    let resolve_str = String::from_utf8(resolve_out).unwrap();
    assert!(resolve_str.contains(r#""isError":false"#), "{resolve_str}");
    assert!(resolve_str.contains("JWT (推荐)"), "{resolve_str}");

    // 3. 测试 notifications/cancelled 立即中止正在阻塞等待的 zf_ask 并安全退出循环（绝不卡死）
    let (mut client_w, server_r) = tokio::io::duplex(4096);
    let (server_w, _client_r) = tokio::io::duplex(4096);
    let loop_task = tokio::spawn(run_mcp_loop(
        BufReader::new(server_r),
        server_w,
        endpoint,
        exec_token,
    ));

    let blocking_req = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 103,
            "method": "tools/call",
            "params": {
                "name": "zf_ask",
                "arguments": {
                    "title": "将被取消的提问",
                    "prompt": "等待客户端发出 cancelled",
                    "questions": [{
                        "key": "confirm",
                        "label": "继续吗",
                        "type": "confirm"
                    }],
                    "hot_wait_ms": 60000
                }
            }
        })
    );
    client_w.write_all(blocking_req.as_bytes()).await.unwrap();
    client_w.flush().await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    let cancel_notif =
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":103}}\n";
    client_w.write_all(cancel_notif.as_bytes()).await.unwrap();
    client_w.flush().await.unwrap();
    drop(client_w);

    let cancel_res = tokio::time::timeout(std::time::Duration::from_secs(2), loop_task).await;
    assert!(
        cancel_res.is_ok(),
        "notifications/cancelled 应立即回收阻塞任务而不超时挂死"
    );
    cancel_res.unwrap().unwrap().unwrap();

    server.shutdown();
}

use std::sync::Arc;

use chrono::{Duration, Utc};
use tokio::io::{AsyncWriteExt, BufReader};
use zf_cli::mcp::run_mcp_loop;
use zf_contracts::dsl::{default_outputs_for_kind, parse_workflow_yaml, NodeKind};
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, RunRole, RunTokenClaims,
};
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
async fn ipc_rbac_minimal_ui_mcp_and_migrated_tool_errors() {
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
            mcps: vec!["zeroflow-ui".into()],
            hooks: Vec::new(),
            cli_tools: vec!["zf".into()],
            env: Default::default(),
            worktree_config: Default::default(),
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
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: Some("clarify".into()),
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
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
            task_inputs_json: None,
            attempts: 1,
            rework_count: 0,
            review_rework_count: 0,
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
            mcps: vec!["zeroflow-ui".into()],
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

    // 2. 通过 IPC 直接调用 CLI 对应命令：内容内联登记与全文读取正常
    let reg_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: executor_token.clone(),
            command: IpcCommand::ArtifactRegister {
                name: "prd".into(),
                target_node: None,
                artifact_type: None,
                from_path: None,
                content: Some("# 需求文档\n## 1. 目标\n通过 CLI IPC 直接登记\n".into()),
                from_git: false,
                metadata: serde_json::json!({}),
            },
        },
    )
    .await
    .unwrap();
    assert!(matches!(reg_resp, IpcResponse::Ok { .. }), "register failed: {reg_resp:?}");

    let read_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: executor_token.clone(),
            command: IpcCommand::ArtifactRead {
                mode: "full".into(),
                target: Some("clarify.prd".into()),
                node_key: None,
                section: None,
                offset: None,
                limit: None,
                from_version: None,
                to_version: None,
                latest_only: true,
            },
        },
    )
    .await
    .unwrap();
    assert!(serde_json::to_string(&read_resp).unwrap().contains("通过 CLI IPC 直接登记"));

    // 3. zeroflow-ui MCP：协议版本协商 + 严格仅暴露 3 个工具 + 旧工具返回 MIGRATED_TO_CLI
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
                "arguments": { "name": "prd", "content": "should migrate" }
            }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "zf_flow_status",
                "arguments": {}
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
    assert!(lines[0].contains("zeroflow-ui"));
    assert!(lines[0].contains("2025-06-18"));

    let ui_tools = extract_tool_names(lines[1]);
    assert_eq!(
        ui_tools,
        vec!["zf_ask", "zf_review_request", "zf_permission_request"]
    );
    for idx in [2, 3, 4] {
        assert!(lines[idx].contains(r#""isError":true"#), "expected error: {}", lines[idx]);
        assert!(lines[idx].contains("MIGRATED_TO_CLI"), "expected MIGRATED_TO_CLI: {}", lines[idx]);
    }

    server.shutdown();
}

#[tokio::test]
async fn ui_mcp_uniform_three_tools_and_full_cli_lifecycle() {
    let dir = tempfile::tempdir().unwrap();
    let tpl_dir = dir.path().join("templates");
    std::fs::create_dir_all(&tpl_dir).unwrap();
    std::fs::write(tpl_dir.join("prd_tpl.md"), "# PRD 模板\n## 背景\n").unwrap();

    let store = Store::open(&dir.path().join("ui_mcp_life.db")).unwrap();
    let engine = WorkflowEngine::new("ws-mcp", "MCP", dir.path(), dir.path(), store).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: mcp-life-demo
name: v5 CLI + UI-MCP 全生命周期验证流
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

    // 1. 校验 Executor / Sub-Orchestrator / Root-Orchestrator 三类角色均严格暴露相同的 3 个 UI 工具
    let list_req = "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}\n";
    for tok in [exec_token.clone(), sub_orch_token, root_orch_token.clone()] {
        let mut out = Vec::new();
        run_mcp_loop(BufReader::new(list_req.as_bytes()), &mut out, endpoint.clone(), tok)
            .await
            .unwrap();
        let tools = extract_tool_names(String::from_utf8(out).unwrap().trim());
        assert_eq!(
            tools,
            vec!["zf_ask", "zf_review_request", "zf_permission_request"]
        );
    }

    // 2. 通过 CLI IPC 完成执行链路：context -> artifact register -> artifact read -> node finish
    engine.dispatch_node(flow_id, "clarify").unwrap();
    let ctx_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: exec_token.clone(),
            command: IpcCommand::Context {
                target: None,
                include_templates: false,
                template: None,
            },
        },
    )
    .await
    .unwrap();
    // 默认精简模式不内联模板全文
    let ctx_str = serde_json::to_string(&ctx_resp).unwrap();
    assert!(!ctx_str.contains("PRD 模板"), "默认 zf context 不应内联模板全文: {ctx_str}");

    // 按需指定单个模板时返回对应正文
    let ctx_tpl_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: exec_token.clone(),
            command: IpcCommand::Context {
                target: None,
                include_templates: false,
                template: Some("prd".into()),
            },
        },
    )
    .await
    .unwrap();
    assert!(serde_json::to_string(&ctx_tpl_resp).unwrap().contains("PRD 模板"));

    let reg_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: exec_token.clone(),
            command: IpcCommand::ArtifactRegister {
                name: "prd".into(),
                target_node: None,
                artifact_type: None,
                from_path: None,
                content: Some("# 多租户配额网关 PRD\n## 1. 目标\n通过 v5 CLI 全流程验证\n".into()),
                from_git: false,
                metadata: serde_json::json!({}),
            },
        },
    )
    .await
    .unwrap();
    assert!(matches!(reg_resp, IpcResponse::Ok { .. }));

    let rep_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: exec_token,
            command: IpcCommand::NodeReport {
                output: "next".into(),
                summary: "PRD 已就绪，请总编排推进至结束".into(),
                artifacts: vec![],
                metadata: serde_json::json!({}),
                handoff: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(serde_json::to_string(&rep_resp).unwrap().contains("_orchestrator"));

    // 4. 顶层编排端完成节点并归档
    let status_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_orch_token.clone(),
            command: IpcCommand::FlowStatus {
                scope: None,
                include_events: true,
                events_limit: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(serde_json::to_string(&status_resp).unwrap().contains("node_reported"));

    let complete_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_orch_token.clone(),
            command: IpcCommand::NodeComplete {
                target: "clarify".into(),
                output: "next".into(),
                summary: Some("齐全通过".into()),
                wait_for_review: false,
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(complete_resp, IpcResponse::Ok { .. }),
        "complete_resp failed: {complete_resp:?}"
    );

    let archive_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_orch_token,
            command: IpcCommand::FlowArchive {
                summary: Some("v5 CLI + UI-MCP 全链路归档完成".into()),
                out_path: None,
            },
        },
    )
    .await
    .unwrap();
    assert!(serde_json::to_string(&archive_resp).unwrap().contains(".tar.zst"));

    server.shutdown();
}

#[tokio::test]
async fn mcp_ask_blocks_until_resolved_and_cancel() {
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
name: UI-MCP Ask 严格 Schema 与挂起/取消验证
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

    // 1. 即使传入已废弃的 hot_wait_ms 字段，zf_ask 仍持续阻塞直至人类提交裁决
    let ask_req = format!(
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
    let ep_bg = endpoint.clone();
    let tok_bg = exec_token.clone();
    let ask_task = tokio::spawn(async move {
        let mut out = Vec::new();
        run_mcp_loop(BufReader::new(ask_req.as_bytes()), &mut out, ep_bg, tok_bg)
            .await
            .unwrap();
        String::from_utf8(out).unwrap()
    });
    let wait_created = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while tokio::time::Instant::now() < wait_created {
        if store
            .list_approvals(flow_id)
            .unwrap_or_default()
            .iter()
            .any(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !ask_task.is_finished(),
        "zf_ask 不得因旧 hot_wait_ms 超窗提前返回"
    );
    let ask_apr = store
        .list_approvals(flow_id)
        .unwrap()
        .into_iter()
        .find(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
        .unwrap();
    engine
        .submit_approval(
            &ask_apr.approval_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "auth_mode": "JWT (推荐)" }),
                notes: Default::default(),
            },
        )
        .unwrap();
    let resolve_str = ask_task.await.unwrap();
    assert!(resolve_str.contains(r#""isError":false"#), "{resolve_str}");
    assert!(resolve_str.contains("JWT (推荐)"), "{resolve_str}");

    // 3. 测试 notifications/cancelled 立即中止正在阻塞等待的 zf_ask 并安全退出循环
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
                    }]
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

#[tokio::test]
async fn ui_mcp_review_request_auto_qualifies_and_permission_defaults_title() {
    let dir = tempfile::tempdir().unwrap();
    let tpl_dir = dir.path().join("templates");
    std::fs::create_dir_all(&tpl_dir).unwrap();
    std::fs::write(tpl_dir.join("prd_tpl.md"), "# PRD 模板\n## 背景\n").unwrap();

    let store = Store::open(&dir.path().join("ui_mcp_rev_perm.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-rev", "REV", dir.path(), dir.path(), store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: mcp-rev-perm-demo
name: v5 UI-MCP 权限默认标题与评审产物自动补齐测试
version: 1.0.0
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
    let flow_id = "flow-mcp-rev-perm";
    engine
        .start_flow(
            flow_id,
            wf_yaml,
            serde_json::json!({ "user_request": "验证 zf_permission_request 默认标题与 zf_review_request 自动限定名" }),
        )
        .unwrap();

    let signer = RunTokenSigner::random();
    let exec_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-exec-rp".into(),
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

    let endpoint = default_socket_endpoint("mcp-rev-perm-test");
    let mut server = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    engine.dispatch_node(flow_id, "clarify").unwrap();
    let reg_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: exec_token.clone(),
            command: IpcCommand::ArtifactRegister {
                name: "prd".into(),
                target_node: None,
                artifact_type: None,
                from_path: None,
                content: Some("# PRD\n内容\n".into()),
                from_git: false,
                metadata: serde_json::json!({}),
            },
        },
    )
    .await
    .unwrap();
    assert!(matches!(reg_resp, IpcResponse::Ok { .. }));

    // 1. 省略 title 调用 zf_permission_request，验证自动派生标题、阻塞等待裁决并在批准后返回
    let perm_req = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 21,
            "method": "tools/call",
            "params": {
                "name": "zf_permission_request",
                "arguments": {
                    "action": "shell.exec",
                    "resource": "cargo test",
                    "reason": "运行测试"
                }
            }
        })
    );
    let ep_bg = endpoint.clone();
    let tok_bg = exec_token.clone();
    let perm_task = tokio::spawn(async move {
        let mut out = Vec::new();
        run_mcp_loop(BufReader::new(perm_req.as_bytes()), &mut out, ep_bg, tok_bg)
            .await
            .unwrap();
        String::from_utf8(out).unwrap()
    });
    let wait_created = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut perm_apr = None;
    while tokio::time::Instant::now() < wait_created {
        perm_apr = store
            .list_approvals(flow_id)
            .unwrap_or_default()
            .into_iter()
            .find(|a| a.kind == ApprovalKind::Permission && a.status == ApprovalStatus::Pending);
        if perm_apr.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let perm_apr = perm_apr.expect("应存在待处理的 Permission 审批单");
    match &perm_apr.payload {
        ApprovalPayload::Permission { title, .. } => {
            assert_eq!(title, "权限申请: shell.exec");
        }
        other => panic!("unexpected payload: {other:?}"),
    }
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(
        !perm_task.is_finished(),
        "zf_permission_request 必须阻塞等待人类裁决"
    );
    engine
        .submit_approval(
            &perm_apr.approval_id,
            ApprovalVerdict::Approve { summary: None, resolve_open_blockers: false },
        )
        .unwrap();
    let perm_str = perm_task.await.unwrap();
    assert!(
        perm_str.contains(r#""isError":false"#),
        "permission_request failed: {perm_str}"
    );

    // 2. 调用 zf_review_request (no_wait=true)，验证短名自动补齐 clarify.prd
    let review_req = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 22,
            "method": "tools/call",
            "params": {
                "name": "zf_review_request",
                "arguments": {
                    "artifact": "prd",
                    "title": "请评审 PRD",
                    "no_wait": true
                }
            }
        })
    );
    let mut rev_out = Vec::new();
    run_mcp_loop(
        BufReader::new(review_req.as_bytes()),
        &mut rev_out,
        endpoint.clone(),
        exec_token,
    )
    .await
    .unwrap();
    let rev_str = String::from_utf8(rev_out).unwrap();
    assert!(
        rev_str.contains(r#""isError":false"#),
        "review_request failed: {rev_str}"
    );
    assert!(
        rev_str.contains("clarify.prd"),
        "artifact key not qualified: {rev_str}"
    );

    server.shutdown();
}

#[test]
fn ui_mcp_ask_claude_code_minimal_schema_and_legacy_compat() {
    use zf_cli::mcp::parse_question_payload;
    use zf_contracts::model::ApprovalPayload;

    // 1. 新版 Claude Code 极简 Schema（无 title/prompt/key/type，支持 description + preview + multiSelect）
    let minimal = serde_json::json!({
        "questions": [
            {
                "question": "希望采用哪种鉴权机制？",
                "header": "鉴权方式",
                "options": [
                    {
                        "label": "JWT 无状态令牌（推荐）",
                        "description": "无服务端会话存储，支持多实例扩展",
                        "preview": "Authorization: Bearer <jwt>"
                    },
                    {
                        "label": "Cookie + Redis Session",
                        "description": "支持随时强制踢下线"
                    }
                ],
                "multiSelect": false
            },
            {
                "question": "需要同时启用哪些安全特性？",
                "header": "安全特性",
                "options": [
                    { "label": "CSRF 防护", "description": "校验双提交 Cookie" },
                    { "label": "登录限流", "description": "防撞库与暴力破解" }
                ],
                "multiSelect": true
            }
        ]
    });
    let payload = parse_question_payload(&minimal).expect("新版 Claude Code Schema 必须解析成功");
    assert_eq!(payload.display_title(), "鉴权方式");
    let items = payload.question_items();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].options.len(), 2);
    assert_eq!(
        items[0].options[0].preview.as_deref(),
        Some("Authorization: Bearer <jwt>")
    );
    assert!(!items[0].multi_select);
    assert!(items[1].multi_select);

    // 2. 历史旧版数据库 JSON 反序列化后同样可通过 question_items() 无损读取
    let legacy_json = serde_json::json!({
        "kind": "question",
        "title": "旧版选型",
        "prompt": "请选择数据库",
        "fields": [
            {
                "key": "db",
                "label": "数据库",
                "field_type": "single_select",
                "required": true,
                "options": ["PostgreSQL", "SQLite"]
            }
        ]
    });
    let legacy_payload: ApprovalPayload =
        serde_json::from_value(legacy_json).expect("旧版 JSON 反序列化必须保持兼容");
    let legacy_items = legacy_payload.question_items();
    assert_eq!(legacy_items.len(), 1);
    assert_eq!(legacy_items[0].header, "db");
    assert_eq!(legacy_items[0].options.len(), 2);

    // 3. 验证 ApprovalVerdict::Answered 支持可选 notes 往返，且兼容无 notes 的历史 JSON
    let mut notes = std::collections::BTreeMap::new();
    notes.insert("鉴权方式".to_string(), "Access Token 有效期 2 小时".to_string());
    let verdict_with_notes = ApprovalVerdict::Answered {
        answers: serde_json::json!({ "鉴权方式": "JWT 无状态 (推荐)" }),
        notes,
    };
    let encoded = serde_json::to_value(&verdict_with_notes).expect("序列化带 notes 裁决失败");
    assert_eq!(encoded["notes"]["鉴权方式"], "Access Token 有效期 2 小时");
    let decoded: ApprovalVerdict =
        serde_json::from_value(encoded).expect("反序列化带 notes 裁决失败");
    match decoded {
        ApprovalVerdict::Answered { notes, .. } => {
            assert_eq!(
                notes.get("鉴权方式").map(String::as_str),
                Some("Access Token 有效期 2 小时")
            );
        }
        other => panic!("期望 Answered，实际: {other:?}"),
    }

    let legacy_verdict: ApprovalVerdict = serde_json::from_value(serde_json::json!({
        "verdict": "answered",
        "answers": { "db": "PostgreSQL" }
    }))
    .expect("无 notes 的历史 Answered JSON 必须兼容反序列化");
    match legacy_verdict {
        ApprovalVerdict::Answered { notes, .. } => assert!(notes.is_empty()),
        other => panic!("期望 Answered，实际: {other:?}"),
    }
}

/// 验证 `zf node block` CLI 命令（含 `--reason -` 从 stdin 读取）可正确通过 IPC 上报阻断：
/// 节点置为 blocked、写入 node_blocks(source=agent)，且响应返回阻断详情。
#[tokio::test]
async fn zf_node_block_cli_reports_block_and_supports_stdin_reason() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("node_block.db")).unwrap();
    let engine = WorkflowEngine::new("ws-block", "BlockCli", dir.path(), dir.path(), store.clone())
        .unwrap();
    let wf_yaml = r#"
schema: zeroflow/v1
id: node-block-cli-demo
name: zf node block CLI 验证流
version: 1.0.0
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
    let flow_id = "flow-node-block-cli";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({}))
        .unwrap();
    engine.dispatch_node(flow_id, "clarify").unwrap();

    let signer = RunTokenSigner::random();
    let exec_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-block-clarify".into(),
            role: RunRole::Executor,
            workspace_id: "ws-block".into(),
            flow_id: flow_id.into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();
    let endpoint = default_socket_endpoint("node-block-cli-test");
    let mut server = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    let reason = "上游镜像仓库认证失效，无法拉取依赖";
    let zf_bin = env!("CARGO_BIN_EXE_zf");
    let endpoint_for_cmd = endpoint.clone();
    let token_for_cmd = exec_token.clone();
    // 注意：当前为单线程 tokio 测试运行时，必须用 spawn_blocking 执行子进程，
    // 否则阻塞等待会卡住同线程上的 IPC server。
    let out = tokio::task::spawn_blocking(move || {
        Command::new(zf_bin)
            .args([
                "--format",
                "json",
                "--socket",
                &endpoint_for_cmd,
                "--token",
                &token_for_cmd,
                "node",
                "block",
                "--reason",
                reason,
            ])
            .output()
            .expect("执行 zf node block 失败")
    })
    .await
    .expect("zf node block 子进程任务异常");
    assert_eq!(
        out.status.code(),
        Some(0),
        "zf node block 应成功: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("zf node block JSON 输出解析失败");
    assert_eq!(val["status"], "ok");
    assert_eq!(val["data"]["blocked"], true);
    assert_eq!(val["data"]["node_key"], "clarify");
    assert_eq!(val["data"]["reason"], reason);
    assert_eq!(val["data"]["source"], "agent");
    assert_eq!(val["data"]["status"], "blocked");

    assert_eq!(store.get_node(flow_id, "clarify").unwrap().status, "blocked");
    let block = store.get_node_block(flow_id, "clarify").unwrap().unwrap();
    assert_eq!(block.reason, reason);
    assert_eq!(block.source, "agent");

    // 阻断原因可由 `--reason -` 从 stdin 读取并覆盖已有阻断记录
    let stdin_reason = "等待环境恢复后人工解除阻断";
    let stdin_reason_for_cmd = stdin_reason.to_string();
    let endpoint_for_cmd = endpoint.clone();
    let token_for_cmd = exec_token.clone();
    let out = tokio::task::spawn_blocking(move || {
        let mut child = Command::new(zf_bin)
            .args([
                "--format",
                "json",
                "--socket",
                &endpoint_for_cmd,
                "--token",
                &token_for_cmd,
                "node",
                "block",
                "--reason",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("启动 zf node block --reason - 失败");
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(stdin_reason_for_cmd.as_bytes())
            .unwrap();
        child.wait_with_output().expect("等待 zf node block 执行失败")
    })
    .await
    .expect("zf node block stdin 子进程任务异常");
    assert_eq!(
        out.status.code(),
        Some(0),
        "zf node block --reason - 应成功: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val["data"]["reason"], stdin_reason);
    assert_eq!(
        store.get_node_block(flow_id, "clarify").unwrap().unwrap().reason,
        stdin_reason
    );

    server.shutdown();
}

#[tokio::test]
async fn history_read_ipc_pagination_and_rbac() {
    use zf_store::NewTranscriptItem;

    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("history_read.db")).unwrap();
    let engine = WorkflowEngine::new("ws-hist", "Hist", dir.path(), dir.path(), store.clone()).unwrap();

    let wf_yaml = r#"
schema: zeroflow/v1
id: hist-demo
name: 历史回查测试流
version: 1.0.0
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
  - id: implement
    order: 2
    name: 实现
    kind: task
  - id: end
    order: 3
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
    target: implement
  - id: e3
    source: implement
    source_output: next
    target: end
"#;
    let flow_id = "flow-hist-1";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({ "user_request": "测试历史回查" }))
        .unwrap();

    // 写入旧纪元消息 -> /clear 边界 -> 噪音记录 -> 新纪元真实对话（含 RecordedToolCall + work_entries 与超长中英混合文本）
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some("claude-code"),
            model_id: None,
            content: "旧纪元不应出现的内容",
            metadata: serde_json::json!({}),
        })
        .unwrap();
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "system",
            runtime_id: None,
            model_id: None,
            content: "新会话",
            metadata: serde_json::json!({ "session_boundary": true }),
        })
        .unwrap();
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "system",
            runtime_id: Some("codex"),
            model_id: None,
            content: "切换分割线",
            metadata: serde_json::json!({
                "runtime_switch": { "from_runtime": "claude-code", "to_runtime": "codex" }
            }),
        })
        .unwrap();
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "thinking",
            runtime_id: Some("codex"),
            model_id: None,
            content: "内部思考不应返回",
            metadata: serde_json::json!({}),
        })
        .unwrap();
    let long_req = format!("新纪元需求: {}", "中文ABC".repeat(80));
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some("codex"),
            model_id: None,
            content: &long_req,
            metadata: serde_json::json!({}),
        })
        .unwrap();
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "assistant",
            runtime_id: Some("codex"),
            model_id: Some("gpt-5-codex"),
            content: "已完成鉴权排查",
            metadata: serde_json::json!({
                "tool_calls": [{
                    "id": "tc-1",
                    "title": "Edit",
                    "kind": "edit",
                    "target": "src/auth.rs",
                    "status": "completed"
                }],
                "work_entries": [{
                    "entry_kind": "tool",
                    "tool": {
                        "id": "tc-2",
                        "title": "Bash",
                        "kind": "command",
                        "input": "cargo test auth",
                        "status": "failed",
                        "output": "ERROR: JWT_EXPIRED_KEY"
                    }
                }]
            }),
        })
        .unwrap();
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some("codex"),
            model_id: None,
            content: "继续收尾",
            metadata: serde_json::json!({}),
        })
        .unwrap();
    store
        .append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "subagent",
            node_key: Some("clarify"),
            attempt: 1,
            role: "assistant",
            runtime_id: Some("claude-code"),
            model_id: None,
            content: "clarify 节点自身历史",
            metadata: serde_json::json!({}),
        })
        .unwrap();

    let signer = RunTokenSigner::random();
    let root_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-hist-root".into(),
            role: RunRole::Orchestrator,
            workspace_id: "ws-hist".into(),
            flow_id: flow_id.into(),
            node_key: Some("_orchestrator".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();
    let clarify_token = signer
        .sign(&RunTokenClaims {
            token_id: "t-hist-clarify".into(),
            role: RunRole::Executor,
            workspace_id: "ws-hist".into(),
            flow_id: flow_id.into(),
            node_key: Some("clarify".into()),
            agent_run_id: None,
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();

    let endpoint = default_socket_endpoint("hist-read-test");
    let mut server = start_ipc_server(
        endpoint.clone(),
        signer,
        Arc::new(EngineIpcHandler { engine }),
    )
    .await
    .unwrap();

    // 1. 分页第 1 页（limit=2，验证旧纪元隔离与噪音过滤）
    let p1_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_token.clone(),
            command: IpcCommand::HistoryRead {
                scope_key: None,
                after_seq: None,
                limit: Some(2),
                include_tools: true,
                max_chars_per_item: Some(200),
                text_offset: Some(0),
                keyword: None,
            },
        },
    )
    .await
    .unwrap();
    let IpcResponse::Ok { data: p1 } = p1_resp else {
        panic!("预期 Ok，实际: {p1_resp:?}");
    };
    assert_eq!(p1["total_in_epoch"], 3);
    assert_eq!(p1["total_matching"], 3);
    assert_eq!(p1["returned"], 2);
    assert_eq!(p1["has_more"], true);
    assert_eq!(p1["items"][0]["truncated"], true);
    assert_eq!(p1["items"][0]["next_text_offset"], 200);
    assert!(!p1["items"][0]["text"].as_str().unwrap().contains("旧纪元"));
    assert_eq!(p1["items"][1]["tools"].as_array().unwrap().len(), 2);

    // 2. 分页第 2 页 + text_offset 切片校验
    let next_after = p1["next_after_seq"].as_i64().unwrap();
    let p2_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_token.clone(),
            command: IpcCommand::HistoryRead {
                scope_key: None,
                after_seq: Some(next_after),
                limit: Some(2),
                include_tools: false,
                max_chars_per_item: None,
                text_offset: None,
                keyword: None,
            },
        },
    )
    .await
    .unwrap();
    let IpcResponse::Ok { data: p2 } = p2_resp else {
        panic!("预期 Ok，实际: {p2_resp:?}");
    };
    assert_eq!(p2["returned"], 1);
    assert_eq!(p2["has_more"], false);
    assert_eq!(p2["items"][0]["text"], "继续收尾");

    let offset_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_token.clone(),
            command: IpcCommand::HistoryRead {
                scope_key: None,
                after_seq: None,
                limit: Some(1),
                include_tools: false,
                max_chars_per_item: Some(200),
                text_offset: Some(200),
                keyword: Some("新纪元需求".into()),
            },
        },
    )
    .await
    .unwrap();
    let IpcResponse::Ok { data: off_data } = offset_resp else {
        panic!("预期 Ok，实际: {offset_resp:?}");
    };
    assert_eq!(off_data["items"][0]["text_offset"], 200);
    assert!(off_data["items"][0]["text"].as_str().unwrap().chars().count() > 0);

    // 3. 关键词匹配工具输出（大小写不敏感）
    let kw_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: root_token.clone(),
            command: IpcCommand::HistoryRead {
                scope_key: None,
                after_seq: None,
                limit: Some(10),
                include_tools: true,
                max_chars_per_item: None,
                text_offset: None,
                keyword: Some("jwt_expired_key".into()),
            },
        },
    )
    .await
    .unwrap();
    let IpcResponse::Ok { data: kw_data } = kw_resp else {
        panic!("预期 Ok，实际: {kw_resp:?}");
    };
    assert_eq!(kw_data["total_matching"], 1);
    assert_eq!(kw_data["items"][0]["text"], "已完成鉴权排查");

    // 4. RBAC 越权拦截：Executor 不可回查 _orchestrator 或其他节点，但可回查自身
    for forbidden_scope in ["_orchestrator", "implement"] {
        let forb = send_ipc_request(
            &endpoint,
            &IpcEnvelope {
                token: clarify_token.clone(),
                command: IpcCommand::HistoryRead {
                    scope_key: Some(forbidden_scope.into()),
                    after_seq: None,
                    limit: Some(5),
                    include_tools: false,
                    max_chars_per_item: None,
                    text_offset: None,
                    keyword: None,
                },
            },
        )
        .await
        .unwrap();
        assert!(
            matches!(forb, IpcResponse::Err { ref code, .. } if code == "FORBIDDEN"),
            "预期 FORBIDDEN，实际: {forb:?}"
        );
    }
    let own_resp = send_ipc_request(
        &endpoint,
        &IpcEnvelope {
            token: clarify_token,
            command: IpcCommand::HistoryRead {
                scope_key: None,
                after_seq: None,
                limit: Some(5),
                include_tools: false,
                max_chars_per_item: None,
                text_offset: None,
                keyword: None,
            },
        },
    )
    .await
    .unwrap();
    let IpcResponse::Ok { data: own_data } = own_resp else {
        panic!("预期 Ok，实际: {own_resp:?}");
    };
    assert_eq!(own_data["scope_key"], "clarify");
    assert_eq!(own_data["items"][0]["text"], "clarify 节点自身历史");

    // 5. CLI 端到端：`zf history read --limit 2 --include-tools`
    let zf_bin = env!("CARGO_BIN_EXE_zf");
    let endpoint_for_cmd = endpoint.clone();
    let token_for_cmd = root_token;
    let out = tokio::task::spawn_blocking(move || {
        std::process::Command::new(zf_bin)
            .args([
                "--format",
                "json",
                "--socket",
                &endpoint_for_cmd,
                "--token",
                &token_for_cmd,
                "history",
                "read",
                "--limit",
                "2",
                "--include-tools",
            ])
            .output()
            .expect("执行 zf history read 失败")
    })
    .await
    .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "zf history read 失败: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cli_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cli_val["status"], "ok");
    assert_eq!(cli_val["data"]["returned"], 2);
    assert_eq!(cli_val["data"]["has_more"], true);
    assert_eq!(cli_val["data"]["items"][1]["tools"].as_array().unwrap().len(), 2);

    server.shutdown();
}

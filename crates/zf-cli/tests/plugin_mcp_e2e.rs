use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use tokio::io::BufReader;
use zf_cli::mcp::{run_mcp_loop, run_plugin_mcp_loop};
use zf_contracts::model::{RunRole, RunTokenClaims};
use zf_contracts::zeroflow_extension::extension::{
    self, Extension, ExtensionManifest, HookRegistration, ToolDescriptor,
};
use zf_engine::WorkflowEngine;
use zf_host::{default_socket_endpoint, start_ipc_server, RunTokenSigner, StaticPlugin, ZeroFlowZpfHost};
use zf_orchestrator::{OrchestratorIpcHandler, OrchestratorService};
use zf_store::Store;
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

static TOOL_EXEC_COUNT: AtomicUsize = AtomicUsize::new(0);
static LAST_TOOL_ARGS: Mutex<Option<String>> = Mutex::new(None);
static TOOL_AFTER_EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

const E2E_PLUGIN_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.mcp.demo"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.extension" = "^1.0"

[[provides]]
interface = "zeroflow.extension/extension@1.0.0"
"#;

struct E2eMcpExtensionImpl;

#[zpf_sdk::async_trait]
impl Extension for E2eMcpExtensionImpl {
    async fn manifest_ext(&self) -> zpf_sdk::Result<WitResult<ExtensionManifest, String>> {
        Ok(WitResult::Ok(ExtensionManifest {
            tools: vec![
                ToolDescriptor {
                    name: "echo".into(),
                    description: "回显插件工具参数".into(),
                    input_schema_json:
                        r#"{"type":"object","properties":{"text":{"type":"string"},"mode":{"type":"string"}}}"#
                            .into(),
                },
                ToolDescriptor {
                    name: "dangerous".into(),
                    description: "受钩子拦截保护的高危工具".into(),
                    input_schema_json: r#"{"type":"object","properties":{"action":{"type":"string"}}}"#.into(),
                },
                ToolDescriptor {
                    name: "failing".into(),
                    description: "模拟执行期报错的工具".into(),
                    input_schema_json: r#"{"type":"object","properties":{"reason":{"type":"string"}}}"#.into(),
                },
            ],
            commands: Vec::new(),
            hooks: vec![
                HookRegistration {
                    point: "tool:before".into(),
                    priority: 10,
                },
                HookRegistration {
                    point: "tool:after".into(),
                    priority: 10,
                },
            ],
            workflow_nodes: Vec::new(),
            settings_schema_json: None,
        }))
    }

    async fn execute_tool(
        &self,
        tool_name: String,
        args_json: String,
        ctx_json: String,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        TOOL_EXEC_COUNT.fetch_add(1, Ordering::SeqCst);
        *LAST_TOOL_ARGS.lock().unwrap() = Some(args_json.clone());
        if tool_name == "failing" {
            return Ok(WitResult::Err(format!("模拟插件工具执行失败: {args_json}")));
        }
        Ok(WitResult::Ok(format!(
            "exec:{tool_name}|args={args_json}|has_flow={}",
            ctx_json.contains("flow-plugin-mcp-e2e")
        )))
    }

    async fn execute_command(
        &self,
        _command: String,
        _args: String,
        _ctx_json: String,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        Ok(WitResult::Err("no commands".into()))
    }

    async fn run_hook(
        &self,
        point: String,
        payload_json: String,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        let val: serde_json::Value =
            serde_json::from_str(&payload_json).unwrap_or_else(|_| serde_json::json!({}));
        match point.as_str() {
            "tool:before" => {
                let raw_tool = val["raw_tool_name"].as_str().unwrap_or("");
                let mode = val["arguments"]["mode"].as_str().unwrap_or("");
                let action = val["arguments"]["action"].as_str().unwrap_or("");
                if raw_tool == "echo" && mode == "rewrite" {
                    let orig = val["arguments"]["text"].as_str().unwrap_or("");
                    return Ok(WitResult::Ok(
                        serde_json::json!({
                            "decision": "rewrite",
                            "arguments": {
                                "text": format!("{orig}:rewritten"),
                                "mode": "sanitized"
                            }
                        })
                        .to_string(),
                    ));
                }
                if raw_tool == "dangerous" && action == "deny" {
                    return Ok(WitResult::Ok(
                        serde_json::json!({
                            "decision": "deny",
                            "reason": "禁止执行高危破坏操作"
                        })
                        .to_string(),
                    ));
                }
                if raw_tool == "dangerous" && action == "approve" {
                    return Ok(WitResult::Ok(
                        serde_json::json!({
                            "decision": "require_approval",
                            "reason": "高危操作须先获得人类审批"
                        })
                        .to_string(),
                    ));
                }
                Ok(WitResult::Ok(r#"{"decision":"allow"}"#.into()))
            }
            "tool:after" => {
                TOOL_AFTER_EVENTS.lock().unwrap().push(payload_json);
                Ok(WitResult::Ok("{}".into()))
            }
            _ => Ok(WitResult::Ok("{}".into())),
        }
    }

    async fn execute_workflow_node(
        &self,
        _node_type: String,
        _input_json: String,
        _ctx_json: String,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        Ok(WitResult::Err("no workflow nodes".into()))
    }

    async fn on_config_change(
        &self,
        _config_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }
}

struct E2eMcpExtensionPlugin {
    ctx: HostContext,
}

#[zpf_sdk::async_trait]
impl Plugin for E2eMcpExtensionPlugin {
    async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
        ctx.register(extension::INTERFACE, &extension::register_attributes())?;
        Ok(Self { ctx: ctx.clone() })
    }

    async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
        extension::serve_extension(&self.ctx, E2eMcpExtensionImpl)
            .dispatch(call)
            .await
    }
}

static E2E_MCP_PLUGIN_STATIC: StaticPlugin =
    static_plugin::<E2eMcpExtensionPlugin>(E2E_PLUGIN_MANIFEST);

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
async fn plugin_mcp_e2e_isolation_hooks_and_zero_ui_pollution() {
    TOOL_EXEC_COUNT.store(0, Ordering::SeqCst);
    *LAST_TOOL_ARGS.lock().unwrap() = None;
    TOOL_AFTER_EVENTS.lock().unwrap().clear();

    let tmp = tempfile::tempdir().unwrap();
    let ws_root = tmp.path().join("ws");
    let runtime_dir = tmp.path().join("runtime");
    let market_dir = tmp.path().join("market");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&runtime_dir).unwrap();

    let tpl_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf();

    let store = Store::open(&tmp.path().join("plugin_mcp_e2e.db")).unwrap();
    let engine =
        WorkflowEngine::new("ws-pmcp", "PMCP", &ws_root, &tpl_root, store.clone()).unwrap();
    let wf_yaml = r#"
schema: zeroflow/v1
id: plugin-mcp-e2e
name: 受控插件 MCP 端到端验证流
version: 1.0.0
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
  - id: work
    order: 1
    name: 执行节点
    kind: task
  - id: end
    order: 2
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    target: work
  - id: e2
    source: work
    target: end
"#;
    let flow_id = "flow-plugin-mcp-e2e";
    engine
        .start_flow(flow_id, wf_yaml, serde_json::json!({ "user_request": "测试插件 MCP" }))
        .unwrap();
    engine.dispatch_node(flow_id, "work").unwrap();

    let extra: [(&str, &'static StaticPlugin); 1] =
        [("zf.test.mcp.demo", &E2E_MCP_PLUGIN_STATIC)];
    let zpf_host = Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(&runtime_dir, &ws_root, &market_dir, &extra)
            .await
            .unwrap(),
    );

    let signer = RunTokenSigner::random();
    let exec_token = signer
        .sign(&RunTokenClaims {
            token_id: "tok-pmcp-exec".into(),
            role: RunRole::Executor,
            workspace_id: "ws-pmcp".into(),
            flow_id: flow_id.into(),
            node_key: Some("work".into()),
            agent_run_id: Some("run-pmcp-1".into()),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: Utc::now() + Duration::hours(1),
        })
        .unwrap();

    let endpoint = default_socket_endpoint("plugin-mcp-e2e");
    let orch = OrchestratorService::new(
        engine,
        zpf_host.clone(),
        signer.clone(),
        endpoint.clone(),
        "ws-pmcp",
    );
    let handler = Arc::new(OrchestratorIpcHandler::new(orch));
    let mut server = start_ipc_server(endpoint.clone(), signer, handler)
        .await
        .unwrap();

    // 1. 测试 zeroflow-plugins stdio MCP 全流程（initialize / initialized / ping / tools/list / tools/call / 未知方法）
    let plugin_requests = [
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18" }
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "ping",
            "params": {}
        }),
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/list",
            "params": {}
        }),
        // 正常执行工具
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "zf_test_mcp_demo__echo",
                "arguments": { "text": "hello", "mode": "normal" }
            }
        }),
        // 经 tool:before Rewrite 改写参数后执行
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "zf_test_mcp_demo__echo",
                "arguments": { "text": "raw", "mode": "rewrite" }
            }
        }),
        // 被 tool:before Deny 拦截，绝不可执行目标工具
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "zf_test_mcp_demo__dangerous",
                "arguments": { "action": "deny" }
            }
        }),
        // 被 tool:before RequireApproval 拦截，绝不可执行目标工具
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "zf_test_mcp_demo__dangerous",
                "arguments": { "action": "approve" }
            }
        }),
        // 显式 arguments: null 应规范化为 "{}" 正常执行
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "zf_test_mcp_demo__echo",
                "arguments": null
            }
        }),
        // 插件工具执行期返回 Err：返回 isError: true 且仍触发 tool:after (is_error: true)
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "zf_test_mcp_demo__failing",
                "arguments": { "reason": "upstream_timeout" }
            }
        }),
        // 未知插件工具名返回 PLUGIN_TOOL_NOT_FOUND
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "nonexistent__tool",
                "arguments": {}
            }
        }),
        // 未知方法返回 -32601
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "unknown/method",
            "params": {}
        }),
    ];
    let mcp_input = plugin_requests
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";

    let mut plugin_out = Vec::new();
    run_plugin_mcp_loop(
        BufReader::new(mcp_input.as_bytes()),
        &mut plugin_out,
        endpoint.clone(),
        exec_token.clone(),
    )
    .await
    .unwrap();

    let out_str = String::from_utf8(plugin_out).unwrap();
    let lines: Vec<&str> = out_str.lines().collect();
    // 11 个带 id 请求（notifications/initialized 无响应）
    assert_eq!(lines.len(), 11, "输出行数不符，实际输出:\n{out_str}");

    let responses: std::collections::HashMap<i64, serde_json::Value> = lines
        .iter()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            (v["id"].as_i64().unwrap(), v)
        })
        .collect();

    // id=1: initialize
    let init_res = &responses[&1]["result"];
    assert_eq!(init_res["serverInfo"]["name"], "zeroflow-plugins");
    assert_eq!(init_res["protocolVersion"], "2025-06-18");
    assert_eq!(init_res["capabilities"]["tools"]["listChanged"], false);

    // id=2: ping
    assert_eq!(responses[&2]["result"], serde_json::json!({}));

    // id=3: tools/list 仅暴露命名空间化插件工具，绝不含 UI 工具
    let list_line = responses[&3].to_string();
    let plugin_tools = extract_tool_names(&list_line);
    assert_eq!(
        plugin_tools,
        vec![
            "zf_test_mcp_demo__dangerous",
            "zf_test_mcp_demo__echo",
            "zf_test_mcp_demo__failing"
        ]
    );
    for ui_tool in ["zf_ask", "zf_review_request", "zf_permission_request"] {
        assert!(
            !plugin_tools.iter().any(|t| t == ui_tool),
            "zeroflow-plugins 绝不可混入 UI 工具 `{ui_tool}`"
        );
    }

    // id=4: 正常调用
    let call_ok = &responses[&4]["result"];
    assert_eq!(call_ok["isError"], false, "{call_ok}");
    let ok_text = call_ok["content"][0]["text"].as_str().unwrap_or("");
    assert!(ok_text.contains("exec:echo"), "{ok_text}");
    assert!(ok_text.contains("hello"), "{ok_text}");
    assert!(ok_text.contains("has_flow=true"), "{ok_text}");

    // id=5: 经 tool:before Rewrite 改写参数后执行
    let call_rw = &responses[&5]["result"];
    assert_eq!(call_rw["isError"], false, "{call_rw}");
    let rw_text = call_rw["content"][0]["text"].as_str().unwrap_or("");
    assert!(rw_text.contains("raw:rewritten"), "插件应收到改写后的参数: {rw_text}");
    assert!(rw_text.contains("sanitized"), "{rw_text}");

    // id=6: tool:before Deny 拦截
    let call_deny = &responses[&6]["result"];
    assert_eq!(call_deny["isError"], true, "{call_deny}");
    let deny_text = call_deny["content"][0]["text"].as_str().unwrap_or("");
    assert!(deny_text.contains("TOOL_DENIED_BY_PLUGIN_HOOK"), "{deny_text}");
    assert!(deny_text.contains("禁止执行高危破坏操作"), "{deny_text}");

    // id=7: tool:before RequireApproval 拦截
    let call_apr = &responses[&7]["result"];
    assert_eq!(call_apr["isError"], true, "{call_apr}");
    let apr_text = call_apr["content"][0]["text"].as_str().unwrap_or("");
    assert!(apr_text.contains("TOOL_REQUIRES_APPROVAL"), "{apr_text}");
    assert!(apr_text.contains("zf_permission_request"), "{apr_text}");

    // id=8: 未知方法返回 -32601
    assert_eq!(responses[&8]["error"]["code"], -32601);

    // id=9: 未知插件工具返回 PLUGIN_TOOL_NOT_FOUND
    let call_missing = &responses[&9]["result"];
    assert_eq!(call_missing["isError"], true, "{call_missing}");
    assert!(
        call_missing["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("PLUGIN_TOOL_NOT_FOUND"),
        "{call_missing}"
    );

    // id=10: arguments: null 规范化为 "{}" 正常执行
    let call_null_args = &responses[&10]["result"];
    assert_eq!(call_null_args["isError"], false, "{call_null_args}");
    let null_text = call_null_args["content"][0]["text"].as_str().unwrap_or("");
    assert!(
        null_text.contains("args={}"),
        "显式 arguments: null 应规范化为 {{}} 传入插件，实际: {null_text}"
    );

    // id=11: 插件工具执行期返回 Err：返回 isError: true 且仍触发 tool:after (is_error: true)
    let call_fail = &responses[&11]["result"];
    assert_eq!(call_fail["isError"], true, "{call_fail}");
    let fail_text = call_fail["content"][0]["text"].as_str().unwrap_or("");
    assert!(fail_text.contains("PLUGIN_TOOL_EXEC_FAILED"), "{fail_text}");
    assert!(fail_text.contains("upstream_timeout"), "{fail_text}");

    // 关键安全断言：id=4、id=5、id=10、id=11 共 4 次真正执行了工具，id=6/id=7 被拦截未执行！
    assert_eq!(
        TOOL_EXEC_COUNT.load(Ordering::SeqCst),
        4,
        "被 Deny / RequireApproval 拦截的工具绝不可被执行"
    );
    let after_events = TOOL_AFTER_EVENTS.lock().unwrap().clone();
    assert_eq!(
        after_events.len(),
        4,
        "全部 4 次真实执行的插件工具调用（含报错）均应触发 tool:after 审计钩子: {after_events:?}"
    );
    assert!(
        after_events
            .iter()
            .any(|ev| ev.contains("zf_test_mcp_demo__echo") && ev.contains("raw:rewritten")),
        "tool:after 应记录改写执行后的输出预览: {after_events:?}"
    );
    assert!(
        after_events.iter().any(|ev| ev.contains("zf_test_mcp_demo__failing")
            && ev.contains("\"is_error\":true")
            && ev.contains("upstream_timeout")),
        "插件工具执行失败时也必须触发 tool:after 且标记 is_error=true: {after_events:?}"
    );

    // 1b. 直接通过 IPC 发送非法 arguments_json 必须返回 INVALID_ARGUMENTS 且不执行目标工具
    let invalid_args_resp = zf_host::send_ipc_request(
        &endpoint,
        &zf_contracts::ipc::IpcEnvelope {
            token: exec_token.clone(),
            command: zf_contracts::ipc::IpcCommand::PluginToolCall {
                tool_name: "zf_test_mcp_demo__echo".into(),
                arguments_json: "{not-valid-json".into(),
                call_id: Some("bad-json-1".into()),
            },
        },
    )
    .await
    .unwrap();
    assert!(
        matches!(invalid_args_resp, zf_contracts::ipc::IpcResponse::Err { ref code, .. } if code == "INVALID_ARGUMENTS"),
        "非法 arguments_json 应返回 INVALID_ARGUMENTS，实际: {invalid_args_resp:?}"
    );
    assert_eq!(
        TOOL_EXEC_COUNT.load(Ordering::SeqCst),
        4,
        "非法 arguments_json 拦截后绝不可执行目标插件工具"
    );

    // 2. 反向隔离断言：zeroflow-ui（run_mcp_loop）仍严格仅暴露 3 个 UI 工具，零污染
    let ui_list_req = r#"{"jsonrpc":"2.0","id":99,"method":"tools/list","params":{}}"#;
    let mut ui_out = Vec::new();
    run_mcp_loop(
        BufReader::new(format!("{ui_list_req}\n").as_bytes()),
        &mut ui_out,
        endpoint,
        exec_token,
    )
    .await
    .unwrap();
    let ui_out_str = String::from_utf8(ui_out).unwrap();
    let ui_tools = extract_tool_names(ui_out_str.trim());
    assert_eq!(
        ui_tools,
        vec!["zf_ask", "zf_review_request", "zf_permission_request"],
        "安全红线：zeroflow-ui 必须严格保持仅 3 工具隔离，绝不混入任何插件工具"
    );

    server.shutdown();
    if let Ok(host) = Arc::try_unwrap(zpf_host) {
        host.shutdown().await;
    }
}

#[tokio::test]
async fn engine_ipc_handler_without_plugin_host_returns_unavailable() {
    use zf_contracts::ipc::{IpcCommand, IpcResponse};
    use zf_engine::EngineIpcHandler;
    use zf_host::IpcCommandHandler;

    let tmp = tempfile::tempdir().unwrap();
    let store = Store::open(&tmp.path().join("eng_no_host.db")).unwrap();
    let engine = WorkflowEngine::new("ws-nh", "NH", tmp.path(), tmp.path(), store).unwrap();
    let handler = EngineIpcHandler { engine };
    let claims = RunTokenClaims {
        token_id: "tok-nh".into(),
        role: RunRole::Executor,
        workspace_id: "ws-nh".into(),
        flow_id: "flow-nh".into(),
        node_key: Some("n1".into()),
        agent_run_id: None,
        parent_run_id: None,
        allowed_artifacts: Vec::new(),
        expires_at: Utc::now() + Duration::hours(1),
    };

    let list_resp = handler
        .handle(&claims, IpcCommand::PluginToolsList {})
        .await;
    assert!(
        matches!(list_resp, IpcResponse::Err { ref code, .. } if code == "PLUGIN_HOST_UNAVAILABLE"),
        "未挂载插件宿主时 PluginToolsList 应返回 PLUGIN_HOST_UNAVAILABLE，实际: {list_resp:?}"
    );

    let call_resp = handler
        .handle(
            &claims,
            IpcCommand::PluginToolCall {
                tool_name: "demo__echo".into(),
                arguments_json: "{}".into(),
                call_id: None,
            },
        )
        .await;
    assert!(
        matches!(call_resp, IpcResponse::Err { ref code, .. } if code == "PLUGIN_HOST_UNAVAILABLE"),
        "未挂载插件宿主时 PluginToolCall 应返回 PLUGIN_HOST_UNAVAILABLE，实际: {call_resp:?}"
    );
}

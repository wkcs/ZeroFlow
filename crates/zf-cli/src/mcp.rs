//! `zf mcp` 标准 stdio JSON-RPC 2.0 MCP Server，将完整 ZeroFlow CLI 能力同源透传至本地 IPC 网关。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use zf_contracts::ipc::{
    DynamicSplitEdge, DynamicSplitItem, IpcCommand, IpcEnvelope, IpcResponse, RecallLevel,
};
use zf_contracts::model::ApprovalPayload;
use zf_host::send_ipc_request;

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[serde(default)]
    pub id: Option<Value>,
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

#[derive(Debug, Serialize)]
struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

#[derive(Debug, Serialize)]
struct JsonRpcError {
    pub code: i32,
    pub message: String,
}

pub async fn run_mcp_loop<R, W>(
    reader: R,
    mut writer: W,
    socket_endpoint: String,
    run_token: String,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut lines = reader.lines();
    let (resp_tx, mut resp_rx) = tokio::sync::mpsc::unbounded_channel::<JsonRpcResponse>();
    let mut in_flight: usize = 0;

    loop {
        tokio::select! {
            Some(done_resp) = resp_rx.recv(), if in_flight > 0 => {
                in_flight -= 1;
                write_json_line(&mut writer, &done_resp).await?;
            }
            line_res = lines.next_line() => {
                let Some(line) = line_res? else {
                    break;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let req: JsonRpcRequest = match serde_json::from_str(trimmed) {
                    Ok(r) => r,
                    Err(e) => {
                        let err_resp = JsonRpcResponse {
                            jsonrpc: "2.0",
                            id: Value::Null,
                            result: None,
                            error: Some(JsonRpcError {
                                code: -32700,
                                message: format!("JSON 解析失败: {e}"),
                            }),
                        };
                        write_json_line(&mut writer, &err_resp).await?;
                        continue;
                    }
                };

                // 通知类消息无需响应
                let Some(id) = req.id.clone() else {
                    continue;
                };

                if req.method == "tools/call" {
                    let params = req.params.unwrap_or(Value::Null);
                    let tool_name = params
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    match build_ipc_command_from_tool(&tool_name, args) {
                        Err(msg) => {
                            let resp = JsonRpcResponse {
                                jsonrpc: "2.0",
                                id,
                                result: Some(json!({
                                    "isError": true,
                                    "content": [{ "type": "text", "text": msg }]
                                })),
                                error: None,
                            };
                            write_json_line(&mut writer, &resp).await?;
                        }
                        Ok(cmd) if is_blocking_concurrent_cmd(&cmd) => {
                            in_flight += 1;
                            let tx = resp_tx.clone();
                            let ep = socket_endpoint.clone();
                            let tok = run_token.clone();
                            tokio::spawn(async move {
                                let resp = execute_ipc_tool_call(id, cmd, &ep, &tok).await;
                                let _ = tx.send(resp);
                            });
                        }
                        Ok(cmd) => {
                            let resp = execute_ipc_tool_call(
                                id,
                                cmd,
                                &socket_endpoint,
                                &run_token,
                            )
                            .await;
                            write_json_line(&mut writer, &resp).await?;
                        }
                    }
                    continue;
                }

                let resp = dispatch_mcp_method(
                    id,
                    &req.method,
                    req.params.unwrap_or(Value::Null),
                    &socket_endpoint,
                    &run_token,
                )
                .await;
                write_json_line(&mut writer, &resp).await?;
            }
        }
    }

    while in_flight > 0 {
        if let Some(done_resp) = resp_rx.recv().await {
            in_flight -= 1;
            write_json_line(&mut writer, &done_resp).await?;
        } else {
            break;
        }
    }
    Ok(())
}

fn is_blocking_concurrent_cmd(cmd: &IpcCommand) -> bool {
    matches!(
        cmd,
        IpcCommand::Ask { .. }
            | IpcCommand::PermissionRequest { .. }
            | IpcCommand::ReviewSubmit { wait: true, .. }
            | IpcCommand::NodeComplete { wait_for_review: true, .. }
            | IpcCommand::DynamicExpand { wait_for_approval: true, .. }
    )
}

async fn execute_ipc_tool_call(
    id: Value,
    cmd: IpcCommand,
    socket_endpoint: &str,
    run_token: &str,
) -> JsonRpcResponse {
    let env = IpcEnvelope {
        token: run_token.to_string(),
        command: cmd,
    };
    match send_ipc_request(socket_endpoint, &env).await {
        Ok(ipc_resp) => {
            let (is_error, text) = match &ipc_resp {
                IpcResponse::Err { code, message } => (true, format!("[{code}] {message}")),
                other => (
                    false,
                    serde_json::to_string_pretty(other).unwrap_or_default(),
                ),
            };
            JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "isError": is_error,
                    "content": [{ "type": "text", "text": text }]
                })),
                error: None,
            }
        }
        Err(e) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({
                "isError": true,
                "content": [{ "type": "text", "text": format!("IPC 通信失败: {e}") }]
            })),
            error: None,
        },
    }
}

async fn dispatch_mcp_method(
    id: Value,
    method: &str,
    params: Value,
    socket_endpoint: &str,
    run_token: &str,
) -> JsonRpcResponse {
    match method {
        "initialize" => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {
                    "tools": {}
                },
                "serverInfo": {
                    "name": "zeroflow-core",
                    "version": env!("CARGO_PKG_VERSION")
                }
            })),
            error: None,
        },
        "ping" => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({})),
            error: None,
        },
        "tools/list" => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({ "tools": mcp_tools_catalog() })),
            error: None,
        },
        "tools/call" => {
            let tool_name = params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

            match build_ipc_command_from_tool(tool_name, args) {
                Err(msg) => JsonRpcResponse {
                    jsonrpc: "2.0",
                    id,
                    result: Some(json!({
                        "isError": true,
                        "content": [{ "type": "text", "text": msg }]
                    })),
                    error: None,
                },
                Ok(cmd) => execute_ipc_tool_call(id, cmd, socket_endpoint, run_token).await,
            }
        }
        other => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code: -32601,
                message: format!("未知 MCP 方法 `{other}`"),
            }),
        },
    }
}

fn build_ipc_command_from_tool(name: &str, args: Value) -> Result<IpcCommand, String> {
    match name {
        "zf_flow_init" => {
            let request = args
                .get("request")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 request")?
                .to_string();
            Ok(IpcCommand::FlowInit {
                request,
                inputs_json: args.get("inputs").cloned(),
                summary: args
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
        "zf_flow_status" => Ok(IpcCommand::FlowStatus {
            scope: args
                .get("scope")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            include_events: args
                .get("include_events")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            events_limit: args
                .get("events_limit")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize),
        }),
        "zf_flow_update" => {
            let status = args
                .get("status")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 status")?
                .to_string();
            Ok(IpcCommand::FlowUpdate {
                status,
                active_node_key: args
                    .get("active_node_key")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                summary: args
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
        "zf_flow_note" => {
            let append = args
                .get("append")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 append")?
                .to_string();
            Ok(IpcCommand::FlowNote { append })
        }
        "zf_flow_rework" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let reason = args
                .get("reason")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 reason")?
                .to_string();
            Ok(IpcCommand::FlowRework {
                target,
                reason,
                max_reworks: args
                    .get("max_reworks")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
            })
        }
        "zf_flow_events" => Ok(IpcCommand::FlowEvents {
            node_key: args
                .get("node_key")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            limit: args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|n| n as usize),
        }),
        "zf_flow_archive" => Ok(IpcCommand::FlowArchive {
            summary: args
                .get("summary")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            out_path: args
                .get("out_path")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
        }),
        "zf_artifact_register" => {
            let art_name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 name")?
                .to_string();
            let target_node = args
                .get("target_node")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let from_path = args
                .get("from_path")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let from_git = args
                .get("from_git")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(IpcCommand::ArtifactRegister {
                name: art_name,
                target_node,
                artifact_type: None,
                from_path,
                from_git,
                metadata: args.get("metadata").cloned().unwrap_or_else(|| json!({})),
            })
        }
        "zf_artifact_recall" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let level = match args.get("level").and_then(|v| v.as_str()) {
                Some("section") => RecallLevel::Section,
                Some("full") => RecallLevel::Full,
                _ => RecallLevel::Summary,
            };
            Ok(IpcCommand::ArtifactRecall {
                target,
                level,
                section: args
                    .get("section")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                offset: args
                    .get("offset")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize),
                limit: args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize),
            })
        }
        "zf_artifact_verify" => Ok(IpcCommand::ArtifactVerify {
            target_node: args
                .get("target_node")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            completeness_only: args
                .get("completeness_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }),
        "zf_artifact_list" => Ok(IpcCommand::ArtifactList {
            node_key: args
                .get("node_key")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            latest_only: args
                .get("latest_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }),
        "zf_artifact_inspect" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            Ok(IpcCommand::ArtifactInspect {
                target,
                version: args
                    .get("version")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
            })
        }
        "zf_artifact_diff" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            Ok(IpcCommand::ArtifactDiff {
                target,
                from_version: args
                    .get("from_version")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
                to_version: args
                    .get("to_version")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
            })
        }
        "zf_node_info" => Ok(IpcCommand::NodeInfo {
            target: args
                .get("target")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
        }),
        "zf_node_report" => {
            let output = args
                .get("output")
                .and_then(|v| v.as_str())
                .unwrap_or("next")
                .to_string();
            let summary = args
                .get("summary")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 summary")?
                .to_string();
            let artifacts = args
                .get("artifacts")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Ok(IpcCommand::NodeReport {
                output,
                summary,
                artifacts,
                metadata: args.get("metadata").cloned().unwrap_or_else(|| json!({})),
            })
        }
        "zf_ask" => {
            let payload: ApprovalPayload = serde_json::from_value(args.clone())
                .map_err(|e| format!("QuestionPayload 解析失败: {e}"))?;
            Ok(IpcCommand::Ask {
                payload,
                hot_wait_ms: args.get("hot_wait_ms").and_then(|v| v.as_u64()),
                resume_session_id: args
                    .get("resume_session_id")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
        "zf_permission_request" => {
            let payload: ApprovalPayload = serde_json::from_value(args.clone())
                .map_err(|e| format!("PermissionPayload 解析失败: {e}"))?;
            Ok(IpcCommand::PermissionRequest {
                payload,
                hot_wait_ms: args.get("hot_wait_ms").and_then(|v| v.as_u64()),
                resume_session_id: args
                    .get("resume_session_id")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
        "zf_review_submit" => {
            let artifact_key = args
                .get("target")
                .or_else(|| args.get("artifact_key"))
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            Ok(IpcCommand::ReviewSubmit {
                artifact_key,
                patchset_version: args
                    .get("version")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
                title: args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                hot_wait_ms: args.get("hot_wait_ms").and_then(|v| v.as_u64()),
                wait: args.get("wait").and_then(|v| v.as_bool()).unwrap_or(true),
            })
        }
        "zf_approval_status" => {
            let approval_id = args
                .get("approval_id")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 approval_id")?
                .to_string();
            Ok(IpcCommand::ApprovalStatus { approval_id })
        }
        "zf_approval_list" => Ok(IpcCommand::ApprovalList {
            pending_only: args
                .get("pending_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        }),
        "zf_agent_list" => Ok(IpcCommand::AgentList {
            node_key: args
                .get("node_key")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            dispatched_by: args
                .get("dispatched_by")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            status: args
                .get("status")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
        }),
        "zf_agent_inspect" => {
            let session = args
                .get("session")
                .or_else(|| args.get("run_id"))
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 session")?
                .to_string();
            Ok(IpcCommand::AgentInspect { session })
        }
        "zf_agent_send" => {
            let to_session = args
                .get("to_session")
                .or_else(|| args.get("to"))
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 to_session")?
                .to_string();
            let message = args
                .get("message")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 message")?
                .to_string();
            let output = args
                .get("output")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let artifacts = args
                .get("artifacts")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(ToString::to_string))
                        .collect()
                })
                .unwrap_or_default();
            Ok(IpcCommand::AgentSend {
                to_session,
                message,
                output,
                artifacts,
                metadata: args.get("metadata").cloned().unwrap_or_else(|| json!({})),
            })
        }
        "zf_dispatch_run" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let brief = args
                .get("brief")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Ok(IpcCommand::DispatchRun { target, brief })
        }
        "zf_node_resume" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let session_id = args
                .get("session_id")
                .or_else(|| args.get("session"))
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let message = args
                .get("message")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            Ok(IpcCommand::DispatchResume {
                target,
                session_id,
                message,
            })
        }
        "zf_node_send" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let message = args
                .get("message")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 message")?
                .to_string();
            Ok(IpcCommand::NodeSendMessage { target, message })
        }
        "zf_dynamic_split" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let items_val = args.get("items").cloned().ok_or("缺少参数 items")?;
            let items: Vec<DynamicSplitItem> =
                serde_json::from_value(items_val).map_err(|e| format!("items 解析失败: {e}"))?;
            let edges: Vec<DynamicSplitEdge> = match args.get("edges") {
                Some(ev) if !ev.is_null() => {
                    serde_json::from_value(ev.clone()).map_err(|e| format!("edges 解析失败: {e}"))?
                }
                _ => Vec::new(),
            };
            Ok(IpcCommand::DynamicSplit {
                target,
                items,
                edges,
            })
        }
        "zf_dynamic_expand" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let wait_for_approval = args
                .get("wait_for_approval")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(IpcCommand::DynamicExpand {
                target,
                wait_for_approval,
            })
        }
        "zf_node_complete" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            let output = args
                .get("output")
                .and_then(|v| v.as_str())
                .unwrap_or("next")
                .to_string();
            let summary = args
                .get("summary")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let wait_for_review = args
                .get("wait_for_review")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            Ok(IpcCommand::NodeComplete {
                target,
                output,
                summary,
                wait_for_review,
            })
        }
        "zf_dispatch_cancel" => {
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 target")?
                .to_string();
            Ok(IpcCommand::DispatchCancel { target })
        }
        "zf_graph_patch" => {
            let patch_json = args
                .get("patch")
                .cloned()
                .ok_or("缺少参数 patch")?;
            Ok(IpcCommand::GraphPatch { patch_json })
        }
        _ => Err(format!("未知 ZeroFlow MCP 工具 `{name}`")),
    }
}

fn mcp_tools_catalog() -> Value {
    json!([
        {
            "name": "zf_flow_init",
            "description": "（仅限编排 Agent）进入 start 节点后初始化工作流或子工作流状态，并将用户的原始请求写入 README.md（禁止 Agent 自行修改 README.md）",
            "inputSchema": {
                "type": "object",
                "required": ["request"],
                "properties": {
                    "request": { "type": "string", "description": "用户的原始任务需求或上游传入的任务要求" },
                    "inputs": { "type": "object", "description": "可选附加结构化输入参数" },
                    "summary": { "type": "string", "description": "初始化备注摘要" }
                }
            }
        },
        {
            "name": "zf_flow_status",
            "description": "查询当前工作流实时状态、节点拓扑、就绪节点、当前节点交付要求、已登记交付件与待审批项",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string" },
                    "include_events": { "type": "boolean" },
                    "events_limit": { "type": "integer" }
                }
            }
        },
        {
            "name": "zf_flow_update",
            "description": "（仅限顶层编排 Agent）更新工作流级状态并同步刷新 README.md / RESUME.md",
            "inputSchema": {
                "type": "object",
                "required": ["status"],
                "properties": {
                    "status": { "type": "string", "enum": ["running", "paused", "completed", "failed", "cancelled"] },
                    "active_node_key": { "type": "string" },
                    "summary": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_flow_note",
            "description": "（仅限编排 Agent）向 README.md 编排决策备注区追加记录",
            "inputSchema": {
                "type": "object",
                "required": ["append"],
                "properties": { "append": { "type": "string" } }
            }
        },
        {
            "name": "zf_flow_rework",
            "description": "（仅限编排 Agent）对作用域内指定节点触发定向局部返工",
            "inputSchema": {
                "type": "object",
                "required": ["target", "reason"],
                "properties": {
                    "target": { "type": "string" },
                    "reason": { "type": "string" },
                    "max_reworks": { "type": "integer" }
                }
            }
        },
        {
            "name": "zf_flow_events",
            "description": "查询当前工作流审计事件时间线（可按节点过滤）",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "node_key": { "type": "string" },
                    "limit": { "type": "integer" }
                }
            }
        },
        {
            "name": "zf_flow_archive",
            "description": "（仅限顶层总编排 Agent）工作流推进到 end 且核查完上一节点产物后，更新状态、刷新 README.md 并打包归档工作流至 .zeroflow/archives/",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "summary": { "type": "string" },
                    "out_path": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_artifact_register",
            "description": "通过宿主金库登记交付件至 .zeroflow 并递增版本号（支持 markdown/code/binary）",
            "inputSchema": {
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "target_node": { "type": "string" },
                    "from_path": { "type": "string" },
                    "from_git": { "type": "boolean" },
                    "metadata": { "type": "object" }
                }
            }
        },
        {
            "name": "zf_artifact_verify",
            "description": "检查节点必填交付件是否齐全（只检查齐全性与文件基线完整性，不评审内容）",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target_node": { "type": "string" },
                    "completeness_only": { "type": "boolean" }
                }
            }
        },
        {
            "name": "zf_artifact_recall",
            "description": "渐进式召回上游交付件（summary/section/full）",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "level": { "type": "string", "enum": ["summary", "section", "full"] },
                    "section": { "type": "string" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" }
                }
            }
        },
        {
            "name": "zf_artifact_list",
            "description": "列出工作流或指定节点的已登记交付件清单",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "node_key": { "type": "string" },
                    "latest_only": { "type": "boolean" }
                }
            }
        },
        {
            "name": "zf_artifact_inspect",
            "description": "查看指定交付件的完整版本历史元数据与 Gerrit 评审线程状态",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "version": { "type": "integer" }
                }
            }
        },
        {
            "name": "zf_artifact_diff",
            "description": "查看指定交付件的跨版本文本 Diff",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "from_version": { "type": "integer" },
                    "to_version": { "type": "integer" }
                }
            }
        },
        {
            "name": "zf_node_info",
            "description": "查询指定节点（缺省为当前节点）的应产交付件清单、可用出口、路由边与最近上报记录",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_node_report",
            "description": "节点 Agent（或子工作流编排 Agent）完成后，向直接派发它的上一级编排 Agent 上报完成消息、交付内容及选择的出口",
            "inputSchema": {
                "type": "object",
                "required": ["summary"],
                "properties": {
                    "output": { "type": "string", "description": "节点选择的出口 ID（如 next / error / branch-*）", "default": "next" },
                    "summary": { "type": "string", "description": "完成消息与交付内容摘要" },
                    "artifacts": { "type": "array", "items": { "type": "string" }, "description": "本次登记的交付件 Key 列表" },
                    "metadata": { "type": "object" }
                }
            }
        },
        {
            "name": "zf_ask",
            "description": "向 ZeroFlow 发起结构化人类提问（在对话页面即时弹出选择框并同步审批中心），阻塞等待人类回答完成后返回裁决结果",
            "inputSchema": {
                "type": "object",
                "required": ["kind", "title", "prompt", "fields"],
                "properties": {
                    "kind": { "type": "string", "enum": ["question"] },
                    "title": { "type": "string" },
                    "prompt": { "type": "string" },
                    "fields": { "type": "array" },
                    "hot_wait_ms": { "type": "integer", "description": "可选超时毫秒数；缺省一直阻塞直至人类提交回答" }
                }
            }
        },
        {
            "name": "zf_permission_request",
            "description": "向 ZeroFlow 发起敏感操作权限申请（即时弹出审批选择框），阻塞等待人类批准或拒绝后返回",
            "inputSchema": {
                "type": "object",
                "required": ["kind", "title", "action", "resource", "reason"],
                "properties": {
                    "kind": { "type": "string", "enum": ["permission"] },
                    "title": { "type": "string" },
                    "action": { "type": "string" },
                    "resource": { "type": "string" },
                    "reason": { "type": "string" },
                    "hot_wait_ms": { "type": "integer", "description": "可选超时毫秒数；缺省一直阻塞直至人类审批" }
                }
            }
        },
        {
            "name": "zf_review_submit",
            "description": "发起交付件评审（在对话页面与审批中心同步弹出），默认阻塞等待人类完成评审后返回裁决与行级批注",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "version": { "type": "integer" },
                    "title": { "type": "string" },
                    "wait": { "type": "boolean", "default": true, "description": "默认 true（阻塞等待评审完成）" },
                    "hot_wait_ms": { "type": "integer" }
                }
            }
        },
        {
            "name": "zf_approval_status",
            "description": "查询指定审批单的最新状态与人类裁决结果",
            "inputSchema": {
                "type": "object",
                "required": ["approval_id"],
                "properties": { "approval_id": { "type": "string" } }
            }
        },
        {
            "name": "zf_approval_list",
            "description": "列出当前工作流的审批记录（可过滤仅看待处理）",
            "inputSchema": {
                "type": "object",
                "properties": { "pending_only": { "type": "boolean" } }
            }
        },
        {
            "name": "zf_agent_list",
            "description": "查询工作流内所有已派发 Agent 的详细会话记录（含 run_id、由谁派发、Runtime 会话 ID、当前状态）",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "node_key": { "type": "string" },
                    "dispatched_by": { "type": "string", "description": "按派发者 run_id 或 node_key 过滤" },
                    "status": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_agent_inspect",
            "description": "查看指定 Agent 会话（run_id 或 vendor_session_id）的完整派发元数据与收发消息记录",
            "inputSchema": {
                "type": "object",
                "required": ["session"],
                "properties": {
                    "session": { "type": "string", "description": "目标会话的 run_id 或 vendor_session_id" }
                }
            }
        },
        {
            "name": "zf_agent_send",
            "description": "通用 Agent 间点对点发消息与唤醒工具（必须指定目标会话 ID：run_id 或 vendor_session_id）。若子节点主动给派发它的编排 Agent 发消息，节点结束时 ZeroFlow 不会重复发送自动通知",
            "inputSchema": {
                "type": "object",
                "required": ["to_session", "message"],
                "properties": {
                    "to_session": { "type": "string", "description": "目标 Agent 的会话 ID（run_id 或 vendor_session_id）" },
                    "message": { "type": "string", "description": "要发送的消息内容" },
                    "output": { "type": "string", "description": "可选：节点回报完成时选择的出口 ID（如 next / error）" },
                    "artifacts": { "type": "array", "items": { "type": "string" } },
                    "metadata": { "type": "object" }
                }
            }
        },
        {
            "name": "zf_dispatch_run",
            "description": "（仅限编排 Agent）异步派发作用域内指定节点执行并立即返回 run_id 与派发记录；任务完成后由 ZeroFlow 自动回传结果（或由节点主动通过 zf_agent_send 发送）并唤醒编排 Agent",
            "inputSchema": {
                "type": "object",
                "required": ["target", "brief"],
                "properties": {
                    "target": { "type": "string" },
                    "brief": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_node_resume",
            "description": "（仅限编排 Agent）异步唤醒指定节点或精确指定 session_id/run_id 的原 Agent 会话继续执行（用于交付件不齐全打回补齐或断点恢复），立即返回回执",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "session_id": { "type": "string", "description": "可选：精确指定要唤醒的 run_id 或 vendor_session_id" },
                    "message": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_node_send",
            "description": "（仅限编排 Agent）向指定节点最新会话异步发送追加指令或打回补充要求",
            "inputSchema": {
                "type": "object",
                "required": ["target", "message"],
                "properties": {
                    "target": { "type": "string" },
                    "message": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_dynamic_split",
            "description": "（仅限编排 Agent）将带有 dynamic=true 的普通节点或工作流节点裂化为多个子工作流/子节点并编排内部连接边",
            "inputSchema": {
                "type": "object",
                "required": ["target", "items"],
                "properties": {
                    "target": { "type": "string" },
                    "items": { "type": "array" },
                    "edges": { "type": "array" }
                }
            }
        },
        {
            "name": "zf_dynamic_expand",
            "description": "（仅限编排 Agent）依据上游 plan_source 中的 zeroflow-plan 块展开 dynamic=true 节点（若开启 Plan 门禁默认阻塞等待人类批准后再返回）",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "wait_for_approval": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "zf_node_complete",
            "description": "（仅限编排 Agent）交付件齐全检查通过后登记节点完成状态、刷新 README.md 并按所选出口路由（若命中 review_gate 默认阻塞等待人类评审完成）",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" },
                    "output": { "type": "string" },
                    "summary": { "type": "string" },
                    "wait_for_review": { "type": "boolean", "default": true }
                }
            }
        },
        {
            "name": "zf_dispatch_cancel",
            "description": "（仅限编排 Agent）停止指定正在运行中的节点 Agent 并保留会话以便后续恢复",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_graph_patch",
            "description": "（仅限顶层编排 Agent，需工作流开启 allow_orchestrator_patch）向工作流动态追加受控节点补丁",
            "inputSchema": {
                "type": "object",
                "required": ["patch"],
                "properties": { "patch": { "type": "object" } }
            }
        }
    ])
}

async fn write_json_line<W: AsyncWrite + Unpin>(writer: &mut W, val: &impl Serialize) -> Result<()> {
    let mut bytes = serde_json::to_vec(val)?;
    bytes.push(b'\n');
    writer.write_all(&bytes).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn run_stdio_mcp(socket_endpoint: String, run_token: String) -> Result<()> {
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    run_mcp_loop(stdin, stdout, socket_endpoint, run_token).await
}

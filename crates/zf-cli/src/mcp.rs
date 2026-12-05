//! `zf mcp` 标准 stdio JSON-RPC 2.0 MCP Server，将工具调用透传至 ZeroFlow 本地 IPC 网关。

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse, RecallLevel};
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
    while let Some(line) = lines.next_line().await? {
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
    Ok(())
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
                Ok(cmd) => {
                    let env = IpcEnvelope {
                        token: run_token.to_string(),
                        command: cmd,
                    };
                    match send_ipc_request(socket_endpoint, &env).await {
                        Ok(ipc_resp) => {
                            let (is_error, text) = match &ipc_resp {
                                IpcResponse::Err { code, message } => {
                                    (true, format!("[{code}] {message}"))
                                }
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
        "zf_artifact_register" => {
            let art_name = args
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 name")?
                .to_string();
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
        }),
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
        "zf_flow_status" => Ok(IpcCommand::FlowStatus),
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
        _ => Err(format!("未知 ZeroFlow MCP 工具 `{name}`")),
    }
}

fn mcp_tools_catalog() -> Value {
    json!([
        {
            "name": "zf_artifact_register",
            "description": "通过宿主金库登记交付件至 .zeroflow 并递增版本号（支持 markdown/code/binary）",
            "inputSchema": {
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": { "type": "string" },
                    "from_path": { "type": "string" },
                    "from_git": { "type": "boolean" },
                    "metadata": { "type": "object" }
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
                    "section": { "type": "string" }
                }
            }
        },
        {
            "name": "zf_artifact_verify",
            "description": "校验必填交付件与 .zeroflow 完整性基线",
            "inputSchema": {
                "type": "object",
                "properties": { "target_node": { "type": "string" } }
            }
        },
        {
            "name": "zf_ask",
            "description": "向 ZeroFlow 审批中心发起结构化人类提问并等待裁决",
            "inputSchema": {
                "type": "object",
                "required": ["kind", "title", "prompt", "fields"],
                "properties": {
                    "kind": { "type": "string", "enum": ["question"] },
                    "title": { "type": "string" },
                    "prompt": { "type": "string" },
                    "fields": { "type": "array" }
                }
            }
        },
        {
            "name": "zf_flow_status",
            "description": "查询当前工作流实时 DAG 状态",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "zf_dispatch_run",
            "description": "（仅限编排 Agent）派发指定节点或 Step 执行",
            "inputSchema": {
                "type": "object",
                "required": ["target", "brief"],
                "properties": {
                    "target": { "type": "string" },
                    "brief": { "type": "string" }
                }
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

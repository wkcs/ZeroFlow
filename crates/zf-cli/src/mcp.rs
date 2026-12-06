//! `zf mcp` 标准 stdio JSON-RPC 2.0 MCP Server（v3.0：14 个正交工具 + 按角色动态裁剪 + 协议协商 + 保活心跳 + 取消回收）。

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::task::AbortHandle;
use zf_contracts::ipc::{
    DynamicSplitEdge, DynamicSplitItem, IpcCommand, IpcEnvelope, IpcResponse,
};
use zf_contracts::model::{ApprovalPayload, QuestionField, QuestionFieldType, RunRole};
use zf_host::{send_ipc_request, RunTokenSigner};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const PROGRESS_HEARTBEAT_SECS: u64 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum McpCallerRole {
    Executor,
    SubOrchestrator,
    RootOrchestrator,
    Human,
}

impl McpCallerRole {
    fn from_token(run_token: &str) -> Self {
        match RunTokenSigner::decode_claims_unverified(run_token) {
            Some(claims) => match claims.role {
                RunRole::Executor => Self::Executor,
                RunRole::Orchestrator if claims.is_root_orchestrator() => Self::RootOrchestrator,
                RunRole::Orchestrator => Self::SubOrchestrator,
                RunRole::Human => Self::Human,
            },
            None => Self::Executor,
        }
    }
}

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

enum OutboundMessage {
    Response { id_key: String, payload: Value },
    Notification { id_key: String, payload: Value },
}

fn canonical_id_key(id: &Value) -> String {
    serde_json::to_string(id).unwrap_or_default()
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
    let caller_role = McpCallerRole::from_token(&run_token);
    let mut cached_allow_patch: Option<bool> = match caller_role {
        McpCallerRole::Human => Some(true),
        McpCallerRole::Executor | McpCallerRole::SubOrchestrator => Some(false),
        McpCallerRole::RootOrchestrator => None,
    };

    let mut lines = reader.lines();
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<OutboundMessage>();
    let mut in_flight: HashMap<String, AbortHandle> = HashMap::new();

    loop {
        tokio::select! {
            Some(msg) = out_rx.recv(), if !in_flight.is_empty() => {
                match msg {
                    OutboundMessage::Response { id_key, payload } => {
                        if in_flight.remove(&id_key).is_some() {
                            write_json_line(&mut writer, &payload).await?;
                        }
                    }
                    OutboundMessage::Notification { id_key, payload } => {
                        if in_flight.contains_key(&id_key) {
                            write_json_line(&mut writer, &payload).await?;
                        }
                    }
                }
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

                // 通知类消息处理（无 id，不返回 JSON-RPC 响应）
                let Some(id) = req.id.clone() else {
                    if req.method == "notifications/cancelled" {
                        if let Some(req_id) = req
                            .params
                            .as_ref()
                            .and_then(|p| p.get("requestId"))
                        {
                            let key = canonical_id_key(req_id);
                            if let Some(handle) = in_flight.remove(&key) {
                                handle.abort();
                            }
                        }
                    }
                    continue;
                };

                match req.method.as_str() {
                    "initialize" => {
                        let params = req.params.unwrap_or(Value::Null);
                        let negotiated = negotiate_protocol_version(
                            params.get("protocolVersion").and_then(|v| v.as_str()),
                        );
                        let resp = JsonRpcResponse {
                            jsonrpc: "2.0",
                            id,
                            result: Some(json!({
                                "protocolVersion": negotiated,
                                "capabilities": {
                                    "tools": {}
                                },
                                "serverInfo": {
                                    "name": "zeroflow-core",
                                    "version": env!("CARGO_PKG_VERSION")
                                }
                            })),
                            error: None,
                        };
                        write_json_line(&mut writer, &resp).await?;
                    }
                    "ping" => {
                        let resp = JsonRpcResponse {
                            jsonrpc: "2.0",
                            id,
                            result: Some(json!({})),
                            error: None,
                        };
                        write_json_line(&mut writer, &resp).await?;
                    }
                    "tools/list" => {
                        let allow_patch = resolve_allow_patch(
                            &mut cached_allow_patch,
                            &socket_endpoint,
                            &run_token,
                        )
                        .await;
                        let tools = mcp_tools_for_role(caller_role, allow_patch);
                        let resp = JsonRpcResponse {
                            jsonrpc: "2.0",
                            id,
                            result: Some(json!({ "tools": tools })),
                            error: None,
                        };
                        write_json_line(&mut writer, &resp).await?;
                    }
                    "tools/call" => {
                        let params = req.params.unwrap_or(Value::Null);
                        let tool_name = params
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or_default()
                            .to_string();
                        let args = params
                            .get("arguments")
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        let progress_token = params
                            .get("_meta")
                            .and_then(|m| m.get("progressToken"))
                            .cloned();

                        if tool_name == "zf_flow_init" || tool_name == "zf_flow_update" {
                            let resp = tool_error_response(
                                id,
                                format!(
                                    "[REMOVED_TOOL] `{tool_name}` 已在 v3.0 移除：工作流初始化与状态机流转由引擎自动管理，请使用 `zf_flow_status` / `zf_dispatch` / `zf_node_complete`。"
                                ),
                            );
                            write_json_line(&mut writer, &resp).await?;
                            continue;
                        }

                        let allow_patch = if tool_name == "zf_graph_patch" {
                            resolve_allow_patch(
                                &mut cached_allow_patch,
                                &socket_endpoint,
                                &run_token,
                            )
                            .await
                        } else {
                            cached_allow_patch.unwrap_or(false)
                        };

                        if !is_known_tool(&tool_name) {
                            let resp = tool_error_response(
                                id,
                                format!("未知 ZeroFlow MCP 工具 `{tool_name}`"),
                            );
                            write_json_line(&mut writer, &resp).await?;
                            continue;
                        }

                        if !is_tool_exposed(&tool_name, caller_role, allow_patch) {
                            let resp = tool_error_response(
                                id,
                                format!(
                                    "[FORBIDDEN] 当前角色无权调用 `{tool_name}`（仅可调用 `tools/list` 中暴露的工具）"
                                ),
                            );
                            write_json_line(&mut writer, &resp).await?;
                            continue;
                        }

                        match build_ipc_command_from_tool(&tool_name, args) {
                            Err(msg) => {
                                let resp = tool_error_response(id, msg);
                                write_json_line(&mut writer, &resp).await?;
                            }
                            Ok(cmd) if is_blocking_concurrent_cmd(&cmd) => {
                                let id_key = canonical_id_key(&id);
                                let tx = out_tx.clone();
                                let ep = socket_endpoint.clone();
                                let tok = run_token.clone();
                                let id_key_task = id_key.clone();
                                let handle = tokio::spawn(async move {
                                    let resp = execute_blocking_ipc_tool_call(
                                        id,
                                        &id_key_task,
                                        cmd,
                                        &ep,
                                        &tok,
                                        progress_token,
                                        tx.clone(),
                                    )
                                    .await;
                                    let payload = serde_json::to_value(resp).unwrap_or(Value::Null);
                                    let _ = tx.send(OutboundMessage::Response {
                                        id_key: id_key_task,
                                        payload,
                                    });
                                });
                                in_flight.insert(id_key, handle.abort_handle());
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
                    }
                    other => {
                        let resp = JsonRpcResponse {
                            jsonrpc: "2.0",
                            id,
                            result: None,
                            error: Some(JsonRpcError {
                                code: -32601,
                                message: format!("未知 MCP 方法 `{other}`"),
                            }),
                        };
                        write_json_line(&mut writer, &resp).await?;
                    }
                }
            }
        }
    }

    while !in_flight.is_empty() {
        let Some(msg) = out_rx.recv().await else {
            break;
        };
        match msg {
            OutboundMessage::Response { id_key, payload } => {
                if in_flight.remove(&id_key).is_some() {
                    write_json_line(&mut writer, &payload).await?;
                }
            }
            OutboundMessage::Notification { id_key, payload } => {
                if in_flight.contains_key(&id_key) {
                    write_json_line(&mut writer, &payload).await?;
                }
            }
        }
    }
    Ok(())
}

fn negotiate_protocol_version(client_version: Option<&str>) -> &'static str {
    if let Some(cv) = client_version {
        if let Some(&matched) = SUPPORTED_PROTOCOL_VERSIONS.iter().find(|&&v| v == cv) {
            return matched;
        }
    }
    DEFAULT_PROTOCOL_VERSION
}

async fn resolve_allow_patch(
    cache: &mut Option<bool>,
    socket_endpoint: &str,
    run_token: &str,
) -> bool {
    if let Some(v) = *cache {
        return v;
    }
    let env = IpcEnvelope {
        token: run_token.to_string(),
        command: IpcCommand::Context { target: None },
    };
    let allowed = match send_ipc_request(socket_endpoint, &env).await {
        Ok(IpcResponse::Ok { data }) => data
            .get("allow_orchestrator_patch")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        _ => false,
    };
    *cache = Some(allowed);
    allowed
}

fn tool_error_response(id: Value, msg: String) -> JsonRpcResponse {
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: Some(json!({
            "isError": true,
            "content": [{ "type": "text", "text": msg }]
        })),
        error: None,
    }
}

fn is_blocking_concurrent_cmd(cmd: &IpcCommand) -> bool {
    matches!(
        cmd,
        IpcCommand::Ask { .. }
            | IpcCommand::PermissionRequest { .. }
            | IpcCommand::NodeComplete {
                wait_for_review: true,
                ..
            }
            | IpcCommand::DynamicExpand {
                wait_for_approval: true,
                ..
            }
    )
}

async fn execute_blocking_ipc_tool_call(
    id: Value,
    id_key: &str,
    cmd: IpcCommand,
    socket_endpoint: &str,
    run_token: &str,
    progress_token: Option<Value>,
    out_tx: tokio::sync::mpsc::UnboundedSender<OutboundMessage>,
) -> JsonRpcResponse {
    let call_fut = execute_ipc_tool_call(id, cmd, socket_endpoint, run_token);
    let Some(token) = progress_token else {
        return call_fut.await;
    };

    tokio::pin!(call_fut);
    let mut ticker = tokio::time::interval(Duration::from_secs(PROGRESS_HEARTBEAT_SECS));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // 跳过立即触发的首个 tick
    ticker.tick().await;
    let mut progress_count: u64 = 0;

    loop {
        tokio::select! {
            resp = &mut call_fut => {
                return resp;
            }
            _ = ticker.tick() => {
                progress_count += 1;
                let notif = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {
                        "progressToken": token,
                        "progress": progress_count,
                        "message": "等待人类审批/确认中..."
                    }
                });
                let _ = out_tx.send(OutboundMessage::Notification {
                    id_key: id_key.to_string(),
                    payload: notif,
                });
            }
        }
    }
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
        Err(e) => tool_error_response(id, format!("IPC 通信失败: {e}")),
    }
}

fn env_hot_wait_ms() -> Option<u64> {
    std::env::var("ZF_APPROVAL_HOT_WAIT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|&ms| ms > 0)
}

/// 解析结构化提问载荷：优先接受 v3.0 无 `kind` 的 `questions[]` Schema，兼容旧版 `fields[]` / `field_type`。
pub fn parse_question_payload(args: &Value) -> Result<ApprovalPayload, String> {
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空参数 title")?
        .to_string();
    let prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空参数 prompt")?
        .to_string();
    let raw_items = args
        .get("questions")
        .or_else(|| args.get("fields"))
        .and_then(|v| v.as_array())
        .ok_or("缺少问题数组参数 questions")?;
    if raw_items.is_empty() {
        return Err("questions 数组至少包含 1 个问题".into());
    }

    let mut fields = Vec::with_capacity(raw_items.len());
    for (idx, item) in raw_items.iter().enumerate() {
        let key = item
            .get("key")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("questions[{idx}] 缺少字段 key"))?
            .to_string();
        let label = item
            .get("label")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("questions[{idx}] 缺少字段 label"))?
            .to_string();
        let raw_type = item
            .get("type")
            .or_else(|| item.get("field_type"))
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("questions[{idx}] 缺少字段 type"))?;
        let field_type = match raw_type {
            "single_select" => QuestionFieldType::SingleSelect,
            "multi_select" => QuestionFieldType::MultiSelect,
            "text" => QuestionFieldType::Text,
            "confirm" => QuestionFieldType::Confirm,
            other => {
                return Err(format!(
                    "questions[{idx}].type `{other}` 非法，仅支持 single_select | multi_select | text | confirm"
                ));
            }
        };
        let required = item
            .get("required")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let options = item
            .get("options")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|o| o.as_str().map(ToString::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let default_value = item.get("default_value").cloned();
        fields.push(QuestionField {
            key,
            label,
            field_type,
            required,
            options,
            default_value,
        });
    }

    Ok(ApprovalPayload::Question {
        title,
        prompt,
        fields,
    })
}

/// 解析高风险权限申请载荷（无需外部传入内部 `kind` 字段）。
pub fn parse_permission_payload(args: &Value) -> Result<ApprovalPayload, String> {
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空参数 title")?
        .to_string();
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空参数 action")?
        .to_string();
    let resource = args
        .get("resource")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空参数 resource")?
        .to_string();
    let reason = args
        .get("reason")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空参数 reason")?
        .to_string();
    Ok(ApprovalPayload::Permission {
        title,
        action,
        resource,
        reason,
    })
}

fn build_ipc_command_from_tool(name: &str, args: Value) -> Result<IpcCommand, String> {
    match name {
        "zf_context" => Ok(IpcCommand::Context {
            target: args
                .get("target")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
        }),
        "zf_artifact_register" => {
            let art_name = args
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("缺少参数 name")?
                .to_string();
            let target_node = args
                .get("target_node")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let content = args
                .get("content")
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
            if content.is_none() && from_path.is_none() && !from_git {
                return Err("请至少提供 content、from_path 或 from_git=true 之一".into());
            }
            Ok(IpcCommand::ArtifactRegister {
                name: art_name,
                target_node,
                artifact_type: None,
                from_path,
                content,
                from_git,
                metadata: args.get("metadata").cloned().unwrap_or_else(|| json!({})),
            })
        }
        "zf_artifact_read" => {
            let mode = args
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("list")
                .to_string();
            if !matches!(
                mode.as_str(),
                "list" | "summary" | "section" | "full" | "diff"
            ) {
                return Err(format!(
                    "不支持的 mode `{mode}`，请使用 list | summary | section | full | diff"
                ));
            }
            Ok(IpcCommand::ArtifactRead {
                mode,
                target: args
                    .get("target")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                node_key: args
                    .get("node_key")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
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
                from_version: args
                    .get("from_version")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
                to_version: args
                    .get("to_version")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
                latest_only: args
                    .get("latest_only")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
            })
        }
        "zf_ask" => {
            let payload = parse_question_payload(&args)?;
            let hot_wait_ms = args
                .get("hot_wait_ms")
                .and_then(|v| v.as_u64())
                .or_else(env_hot_wait_ms);
            Ok(IpcCommand::Ask {
                payload,
                hot_wait_ms,
                resume_session_id: args
                    .get("resume_session_id")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
        "zf_permission_request" => {
            let payload = parse_permission_payload(&args)?;
            let hot_wait_ms = args
                .get("hot_wait_ms")
                .and_then(|v| v.as_u64())
                .or_else(env_hot_wait_ms);
            Ok(IpcCommand::PermissionRequest {
                payload,
                hot_wait_ms,
                resume_session_id: args
                    .get("resume_session_id")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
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
        "zf_dispatch" => {
            let action = args
                .get("action")
                .and_then(|v| v.as_str())
                .ok_or("缺少参数 action (run | resume | cancel)")?
                .to_string();
            if !matches!(action.as_str(), "run" | "resume" | "cancel") {
                return Err(format!(
                    "不支持的 dispatch action `{action}`，仅支持 run | resume | cancel"
                ));
            }
            let target = args
                .get("target")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("缺少参数 target")?
                .to_string();
            Ok(IpcCommand::Dispatch {
                action,
                target,
                brief: args
                    .get("brief")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                message: args
                    .get("message")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                session_id: args
                    .get("session_id")
                    .or_else(|| args.get("session"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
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
        "zf_node_rework" => {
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
            let items: Option<Vec<DynamicSplitItem>> = match args.get("items") {
                Some(v) if !v.is_null() => Some(
                    serde_json::from_value(v.clone())
                        .map_err(|e| format!("items 解析失败: {e}"))?,
                ),
                _ => None,
            };
            let edges: Option<Vec<DynamicSplitEdge>> = match args.get("edges") {
                Some(v) if !v.is_null() => Some(
                    serde_json::from_value(v.clone())
                        .map_err(|e| format!("edges 解析失败: {e}"))?,
                ),
                _ => None,
            };
            Ok(IpcCommand::DynamicExpand {
                target,
                wait_for_approval,
                items,
                edges,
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
        "zf_graph_patch" => {
            let patch_json = args
                .get("node")
                .or_else(|| args.get("patch"))
                .cloned()
                .or_else(|| {
                    if args.get("id").is_some() && args.get("name").is_some() {
                        Some(args.clone())
                    } else {
                        None
                    }
                })
                .ok_or("缺少参数 node（需提供合法的节点定义对象）")?;
            Ok(IpcCommand::GraphPatch { patch_json })
        }
        _ => Err(format!("未知 ZeroFlow MCP 工具 `{name}`")),
    }
}

fn is_known_tool(name: &str) -> bool {
    matches!(
        name,
        "zf_context"
            | "zf_artifact_register"
            | "zf_artifact_read"
            | "zf_ask"
            | "zf_permission_request"
            | "zf_node_report"
            | "zf_flow_status"
            | "zf_dispatch"
            | "zf_node_complete"
            | "zf_node_rework"
            | "zf_dynamic_expand"
            | "zf_flow_note"
            | "zf_flow_archive"
            | "zf_graph_patch"
    )
}

fn is_tool_exposed(name: &str, role: McpCallerRole, allow_orchestrator_patch: bool) -> bool {
    match name {
        "zf_context"
        | "zf_artifact_register"
        | "zf_artifact_read"
        | "zf_ask"
        | "zf_permission_request" => true,
        "zf_node_report" => matches!(
            role,
            McpCallerRole::Executor | McpCallerRole::SubOrchestrator | McpCallerRole::Human
        ),
        "zf_flow_status"
        | "zf_dispatch"
        | "zf_node_complete"
        | "zf_node_rework"
        | "zf_dynamic_expand"
        | "zf_flow_note" => matches!(
            role,
            McpCallerRole::SubOrchestrator
                | McpCallerRole::RootOrchestrator
                | McpCallerRole::Human
        ),
        "zf_flow_archive" => matches!(
            role,
            McpCallerRole::RootOrchestrator | McpCallerRole::Human
        ),
        "zf_graph_patch" => {
            matches!(role, McpCallerRole::Human)
                || (matches!(role, McpCallerRole::RootOrchestrator) && allow_orchestrator_patch)
        }
        _ => false,
    }
}

fn mcp_tools_for_role(role: McpCallerRole, allow_orchestrator_patch: bool) -> Vec<Value> {
    all_mcp_tools()
        .into_iter()
        .filter(|tool| {
            tool.get("name")
                .and_then(|v| v.as_str())
                .map(|n| is_tool_exposed(n, role, allow_orchestrator_patch))
                .unwrap_or(false)
        })
        .collect()
}

fn all_mcp_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "zf_context",
            "description": "获取当前节点的聚合上下文（原始需求、任务目标、必填交付件清单及解析后的模板内容、合法出口列表、上游已登记产物清单、未关闭返工批注与独立工作树路径）",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "可选目标节点 Key（缺省为当前会话绑定的节点；执行节点仅可查询自身）"
                    }
                }
            }
        }),
        json!({
            "name": "zf_artifact_register",
            "description": "通过宿主真相金库登记交付件并单向镜像至 .zeroflow/（严禁直接写 .zeroflow/）。支持三选一源：content（直接传 Markdown/文本，免写临时文件）、from_path（源文件路径）、from_git（自动采集节点 Worktree/工作区代码 PatchSet）",
            "inputSchema": {
                "type": "object",
                "required": ["name"],
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "当前节点声明的交付件名称（例如 prd / design / code_changes）"
                    },
                    "content": {
                        "type": "string",
                        "description": "直接传入的完整文本/Markdown 内容（推荐用于文档类产物，无需先写临时文件）"
                    },
                    "from_path": {
                        "type": "string",
                        "description": "已存在的源文件路径（与 content / from_git 三选一）"
                    },
                    "from_git": {
                        "type": "boolean",
                        "description": "为 true 时自动从当前节点独立 Git Worktree 或工作区采集代码变更 PatchSet"
                    },
                    "target_node": {
                        "type": "string",
                        "description": "可选，仅编排 Agent 为作用域内子节点代登记时指定"
                    },
                    "metadata": {
                        "type": "object",
                        "description": "可选附加结构化元数据"
                    }
                }
            }
        }),
        json!({
            "name": "zf_artifact_read",
            "description": "渐进式只读查询交付件清单、摘要、指定章节、全文片段或跨版本 Diff（mode: list | summary | section | full | diff）",
            "inputSchema": {
                "type": "object",
                "required": ["mode"],
                "properties": {
                    "mode": {
                        "type": "string",
                        "enum": ["list", "summary", "section", "full", "diff"],
                        "default": "list",
                        "description": "读取模式：list=列出清单，summary=大纲摘要，section=按章节标题读取，full=分页读取正文，diff=查看跨版本文本差异"
                    },
                    "target": {
                        "type": "string",
                        "description": "交付件 Key（如 clarify.prd），mode 为 summary/section/full/diff 时必填"
                    },
                    "node_key": {
                        "type": "string",
                        "description": "mode=list 时可选按节点过滤"
                    },
                    "section": {
                        "type": "string",
                        "description": "mode=section 时的章节标题关键词"
                    },
                    "offset": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "mode=full 时的起始行偏移"
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "mode=full 时的最大返回行数"
                    },
                    "from_version": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "mode=diff 时的对比起始版本号"
                    },
                    "to_version": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "mode=diff 时的对比目标版本号"
                    },
                    "latest_only": {
                        "type": "boolean",
                        "default": true,
                        "description": "mode=list 时是否仅返回每个交付件的最新版本"
                    }
                }
            }
        }),
        json!({
            "name": "zf_ask",
            "description": "向人类发起结构化提问（同步弹出交互卡片并保活等待；若超热等待窗返回 status=suspended_waiting_human，请立即正常结束回合等待自动唤醒，严禁走 error 出口）",
            "inputSchema": {
                "type": "object",
                "required": ["title", "prompt", "questions"],
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "提问标题（简明概括决策点）"
                    },
                    "prompt": {
                        "type": "string",
                        "description": "背景说明与取舍上下文"
                    },
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "items": {
                            "type": "object",
                            "required": ["key", "label", "type"],
                            "properties": {
                                "key": {
                                    "type": "string",
                                    "description": "字段稳定键名（如 auth_mode）"
                                },
                                "label": {
                                    "type": "string",
                                    "description": "面向人类的清晰问题标签"
                                },
                                "type": {
                                    "type": "string",
                                    "enum": ["single_select", "multi_select", "text", "confirm"]
                                },
                                "required": {
                                    "type": "boolean",
                                    "default": true
                                },
                                "options": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "选择题选项（推荐项放首位）"
                                },
                                "default_value": {
                                    "description": "推荐默认值"
                                }
                            }
                        }
                    },
                    "hot_wait_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "可选热等待超时毫秒数（缺省使用宿主默认 120000ms）"
                    }
                }
            }
        }),
        json!({
            "name": "zf_permission_request",
            "description": "申请高风险或越界操作许可（弹出审批卡片等待人类裁决；若超热等待窗返回 status=suspended_waiting_human 请立即正常结束回合等待唤醒）",
            "inputSchema": {
                "type": "object",
                "required": ["title", "action", "resource", "reason"],
                "properties": {
                    "title": { "type": "string", "description": "权限申请标题" },
                    "action": { "type": "string", "description": "拟执行的操作动作（如 shell:drop_table / git:force_push）" },
                    "resource": { "type": "string", "description": "受影响的目标资源或路径" },
                    "reason": { "type": "string", "description": "必须执行该操作的充分理由与风险说明" },
                    "hot_wait_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "可选热等待超时毫秒数"
                    }
                }
            }
        }),
        json!({
            "name": "zf_node_report",
            "description": "节点执行完成（或子工作流到达 <scope>/end）后向直接上级编排上报完成摘要、产出清单与所选出口（自动校验本节点必填交付件并返回 deliverable_check）",
            "inputSchema": {
                "type": "object",
                "required": ["summary"],
                "properties": {
                    "output": {
                        "type": "string",
                        "default": "next",
                        "description": "选择的合法出口 ID（如 next / error / branch-*）"
                    },
                    "summary": {
                        "type": "string",
                        "description": "完成结果、关键决策与验证证据摘要"
                    },
                    "artifacts": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "本次登记的交付件 Key 列表（缺省自动汇总）"
                    },
                    "metadata": { "type": "object" }
                }
            }
        }),
        json!({
            "name": "zf_flow_status",
            "description": "（编排专用）查询当前作用域的 DAG 拓扑、ready_nodes、各已派发 Agent 会话状态（含 exit_status）、最新交付件与待审批项",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "scope": { "type": "string", "description": "可选限定查询的子工作流作用域" },
                    "include_events": { "type": "boolean", "default": false },
                    "events_limit": { "type": "integer", "minimum": 1 }
                }
            }
        }),
        json!({
            "name": "zf_dispatch",
            "description": "（编排专用）统一异步节点调度器：action=run 派发新节点、action=resume 唤醒原会话补齐/追问、action=cancel 中止运行中会话并保留句柄",
            "inputSchema": {
                "type": "object",
                "required": ["action", "target"],
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["run", "resume", "cancel"],
                        "description": "调度动作：run=首次派发，resume=唤醒已有会话，cancel=中止运行"
                    },
                    "target": { "type": "string", "description": "目标节点 Key" },
                    "brief": { "type": "string", "description": "action=run 时的任务背景与重点说明" },
                    "message": { "type": "string", "description": "action=resume 时发送给原会话的补充指令或打回缺失清单" },
                    "session_id": { "type": "string", "description": "action=resume 时可选精确指定 run_id 或 vendor_session_id" }
                }
            }
        }),
        json!({
            "name": "zf_node_complete",
            "description": "（编排专用）确认节点 exit_status=completed 且必填交付件齐全后提交完成、刷新 README.md 并按出口路由（命中 review_gate 时阻塞等待人工评审）",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string", "description": "已完成节点 Key" },
                    "output": { "type": "string", "default": "next", "description": "路由出口 ID" },
                    "summary": { "type": "string", "description": "验收备注摘要" },
                    "wait_for_review": { "type": "boolean", "default": true }
                }
            }
        }),
        json!({
            "name": "zf_node_rework",
            "description": "（编排专用）对作用域内指定节点触发定向局部返工（保留下游外历史版本）",
            "inputSchema": {
                "type": "object",
                "required": ["target", "reason"],
                "properties": {
                    "target": { "type": "string", "description": "需返工的节点 Key" },
                    "reason": { "type": "string", "description": "具体返工原因与验收标准" },
                    "max_reworks": { "type": "integer", "minimum": 1 }
                }
            }
        }),
        json!({
            "name": "zf_dynamic_expand",
            "description": "（编排专用）展开 dynamic=true 节点：省略 items 时自动解析上游 plan_source 中的 zeroflow-plan 块；传入 items/edges 时直接裂化（命中 Plan 门禁时默认等待审批）",
            "inputSchema": {
                "type": "object",
                "required": ["target"],
                "properties": {
                    "target": { "type": "string", "description": "声明了 dynamic: true 的容器节点 Key" },
                    "wait_for_approval": { "type": "boolean", "default": true },
                    "items": {
                        "type": "array",
                        "description": "可选显式子任务清单（省略则自动解析 plan_source）",
                        "items": {
                            "type": "object",
                            "required": ["id", "title"],
                            "properties": {
                                "id": { "type": "string", "description": "子任务稳定 ID（kebab-case）" },
                                "title": { "type": "string", "description": "子任务标题" },
                                "brief": { "type": "string", "description": "子任务详细执行说明与验收标准" },
                                "agent": { "type": "string", "description": "可选覆盖执行的 Agent ID" },
                                "runtime": { "type": "string", "description": "可选覆盖 Runtime ID" },
                                "model": { "type": "string", "description": "可选覆盖 Model ID" },
                                "depends_on": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "description": "同级前置子任务 ID 列表"
                                }
                            }
                        }
                    },
                    "edges": {
                        "type": "array",
                        "description": "可选子任务间显式有向边",
                        "items": {
                            "type": "object",
                            "required": ["source", "target"],
                            "properties": {
                                "source": { "type": "string" },
                                "source_output": { "type": "string", "default": "next" },
                                "target": { "type": "string" },
                                "label": { "type": "string" }
                            }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "zf_flow_note",
            "description": "（编排专用）向 README.md 编排决策备注区追加一条结构化记录",
            "inputSchema": {
                "type": "object",
                "required": ["append"],
                "properties": {
                    "append": { "type": "string", "description": "要追加的决策说明文本" }
                }
            }
        }),
        json!({
            "name": "zf_flow_archive",
            "description": "（仅顶层总编排）在顶层 end 节点完成后打包归档工作流至 .zeroflow/archives/<flow_id>.tar.zst 并清理节点 Worktree",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "summary": { "type": "string", "description": "最终交付归档总结" },
                    "out_path": { "type": "string", "description": "可选自定义归档输出路径" }
                }
            }
        }),
        json!({
            "name": "zf_graph_patch",
            "description": "（仅顶层总编排，需工作流开启 security_floor.allow_orchestrator_patch）向当前工作流动态追加受控节点",
            "inputSchema": {
                "type": "object",
                "required": ["node"],
                "properties": {
                    "node": {
                        "type": "object",
                        "required": ["id", "order", "name"],
                        "properties": {
                            "id": { "type": "string", "description": "新节点 ID（kebab-case）" },
                            "order": { "type": "integer", "minimum": 1 },
                            "name": { "type": "string", "description": "节点中文/英文名称" },
                            "kind": { "type": "string", "enum": ["task", "workflow", "branch"], "default": "task" },
                            "depends_on": { "type": "array", "items": { "type": "string" } },
                            "agent": { "type": "string" },
                            "runtime": { "type": "string" },
                            "model": { "type": "string" },
                            "prompt_brief": { "type": "string" },
                            "review_gate": { "type": "boolean" },
                            "artifacts": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "required": ["name", "type", "path"],
                                    "properties": {
                                        "name": { "type": "string" },
                                        "type": { "type": "string", "enum": ["markdown", "code", "binary"] },
                                        "path": { "type": "string" },
                                        "required": { "type": "boolean", "default": true },
                                        "template": { "type": "string" }
                                    }
                                }
                            },
                            "outputs": {
                                "type": "array",
                                "items": {
                                    "type": "object",
                                    "required": ["id", "label"],
                                    "properties": {
                                        "id": { "type": "string" },
                                        "label": { "type": "string" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }),
    ]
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

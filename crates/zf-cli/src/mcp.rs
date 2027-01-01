//! `zf ui-mcp` 标准 stdio JSON-RPC 2.0 极简 UI 交互 MCP Server（v5.0 方案 A）。
//!
//! 仅暴露 3 个全员通用、无角色差异的强 UI 人机阻塞交互工具：
//! 1. `zf_ask`：结构化人类提问（阻塞等待裁决并保活心跳）
//! 2. `zf_review_request`：节点 Agent 主动发起 Gerrit 产物人工审核
//! 3. `zf_permission_request`：高风险或越界操作权限审批
//!
//! 所有编排、状态、交付件读写与节点收口工具已全部迁移至 `zf` CLI。

use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::task::AbortHandle;
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::model::{ApprovalPayload, AskOption, AskQuestionItem};
use zf_host::{send_ipc_request, RunTokenSigner};

const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";
const PROGRESS_HEARTBEAT_SECS: u64 = 15;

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

/// `zf ui-mcp` 可暴露工具过滤器（缺省全部 3 个；非工作流模式可通过 `--tools ask,permission` 裁剪掉交付件评审工具）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiMcpToolFilter {
    pub ask: bool,
    pub review: bool,
    pub permission: bool,
}

impl Default for UiMcpToolFilter {
    fn default() -> Self {
        Self::all()
    }
}

impl UiMcpToolFilter {
    pub const fn all() -> Self {
        Self {
            ask: true,
            review: true,
            permission: true,
        }
    }

    /// 解析逗号分隔的工具白名单（如 `ask,permission` 或 `zf_ask,zf_permission_request`）。
    /// 空输入或 `all` 返回全量 3 工具。
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::all();
        };
        let mut filter = Self {
            ask: false,
            review: false,
            permission: false,
        };
        let mut matched_any = false;
        for part in trimmed.split(',') {
            match part.trim().to_ascii_lowercase().as_str() {
                "all" | "*" => return Self::all(),
                "ask" | "zf_ask" => {
                    filter.ask = true;
                    matched_any = true;
                }
                "review" | "review_request" | "zf_review_request" => {
                    filter.review = true;
                    matched_any = true;
                }
                "permission" | "permission_request" | "zf_permission_request" => {
                    filter.permission = true;
                    matched_any = true;
                }
                _ => {}
            }
        }
        if matched_any {
            filter
        } else {
            Self::all()
        }
    }

    pub fn allows(&self, tool_name: &str) -> bool {
        match tool_name {
            "zf_ask" => self.ask,
            "zf_review_request" => self.review,
            "zf_permission_request" => self.permission,
            _ => false,
        }
    }

    pub fn enabled_names(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.ask {
            names.push("zf_ask");
        }
        if self.review {
            names.push("zf_review_request");
        }
        if self.permission {
            names.push("zf_permission_request");
        }
        names
    }
}

pub async fn run_mcp_loop<R, W>(
    reader: R,
    writer: W,
    socket_endpoint: String,
    run_token: String,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    run_mcp_loop_with_filter(
        reader,
        writer,
        socket_endpoint,
        run_token,
        UiMcpToolFilter::all(),
    )
    .await
}

pub async fn run_mcp_loop_with_filter<R, W>(
    reader: R,
    mut writer: W,
    socket_endpoint: String,
    run_token: String,
    tool_filter: UiMcpToolFilter,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let caller_node_key = RunTokenSigner::decode_claims_unverified(&run_token)
        .and_then(|c| c.node_key)
        .filter(|k| !k.trim().is_empty() && k != "_orchestrator");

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
                                    "name": "zeroflow-ui",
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
                        let resp = JsonRpcResponse {
                            jsonrpc: "2.0",
                            id,
                            result: Some(json!({ "tools": ui_mcp_tools_filtered(tool_filter) })),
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

                        if let Some(cli_hint) = migrated_cli_hint(&tool_name) {
                            let resp = tool_error_response(
                                id,
                                format!(
                                    "[MIGRATED_TO_CLI] `{tool_name}` 已从内置 MCP 移除；ZeroFlow v5.0 `zeroflow-ui` 仅保留强 UI 交互工具（zf_ask / zf_review_request / zf_permission_request）。请改用 CLI：`{cli_hint}`"
                                ),
                            );
                            write_json_line(&mut writer, &resp).await?;
                            continue;
                        }

                        if matches!(
                            tool_name.as_str(),
                            "zf_ask" | "zf_review_request" | "zf_permission_request"
                        ) && !tool_filter.allows(&tool_name)
                        {
                            let enabled = tool_filter.enabled_names().join(" / ");
                            let resp = tool_error_response(
                                id,
                                format!(
                                    "当前会话模式未启用 `{tool_name}`（当前可用 UI MCP 工具：{enabled}）"
                                ),
                            );
                            write_json_line(&mut writer, &resp).await?;
                            continue;
                        }

                        match build_ipc_command_from_tool(&tool_name, args, caller_node_key.as_deref()) {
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

fn migrated_cli_hint(tool_name: &str) -> Option<&'static str> {
    match tool_name {
        "zf_context" => Some("zf context"),
        "zf_artifact_register" => Some("zf artifact register --name <name> (--content <text> | --from <file> | --stdin | --from-git)"),
        "zf_artifact_read" => Some("zf artifact read --mode list|summary|section|full|diff"),
        "zf_node_report" => Some("zf node finish --output <exit> --summary <text>"),
        "zf_node_block" => Some("zf node block --reason <text>"),
        "zf_flow_status" => Some("zf flow status"),
        "zf_dispatch" => Some(
            "zf dispatch run|resume|cancel --target <node>（resume 支持 --session <run_id> --message \"<自定义唤醒提示词>\"）",
        ),
        "zf_node_complete" => Some("zf node accept --target <node> --output <exit>"),
        "zf_node_rework" => Some("zf node rework --target <node> --reason <text>"),
        "zf_dynamic_expand" => Some("zf dynamic expand --target <node>"),
        "zf_flow_note" => Some("zf flow note --append <text>"),
        "zf_flow_archive" => Some("zf flow archive"),
        "zf_graph_patch" => Some("zf graph patch --from-file <path>"),
        "zf_flow_init" => Some("引擎已自动初始化工作流 start 节点，请使用 `zf flow status`"),
        "zf_flow_update" => Some("状态机由引擎确定性驱动，请使用 `zf dispatch` / `zf node accept`"),
        _ => None,
    }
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
            | IpcCommand::ReviewSubmit { wait: true, .. }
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
                        "message": "等待人类审批/评审中..."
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

/// 解析 Claude Code 风格结构化提问载荷（同时兼容旧版 `{title, prompt, fields}` 写法）：
/// - 新版：`{ questions: [{ question, header, options: [{ label, description?, preview? }] | string[], multiSelect? }] }`
/// - 简写：`{ question: "...", header?: "...", options?: [...], multiSelect?: false }`
pub fn parse_question_payload(args: &Value) -> Result<ApprovalPayload, String> {
    // 1. 支持顶层单题简写 `{ question, header?, options?, multiSelect? }`
    let raw_items: Vec<Value> = if let Some(arr) = args
        .get("questions")
        .or_else(|| args.get("fields"))
        .and_then(|v| v.as_array())
    {
        arr.clone()
    } else if args.get("question").and_then(|v| v.as_str()).is_some() {
        vec![args.clone()]
    } else {
        return Err("缺少问题数组参数 `questions`（1-4 个问题）".into());
    };

    if raw_items.is_empty() {
        return Err("questions 数组至少包含 1 个问题".into());
    }
    if raw_items.len() > 4 {
        return Err("questions 数组单次最多包含 4 个问题，请聚焦关键决策点".into());
    }

    let mut items = Vec::with_capacity(raw_items.len());
    for (idx, item) in raw_items.iter().enumerate() {
        let question = item
            .get("question")
            .or_else(|| item.get("label"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("questions[{idx}] 缺少非空字段 `question`"))?
            .to_string();
        let header = item
            .get("header")
            .or_else(|| item.get("key"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| question.chars().take(12).collect());

        let legacy_type = item
            .get("type")
            .or_else(|| item.get("field_type"))
            .and_then(|v| v.as_str());
        let multi_select = item
            .get("multiSelect")
            .or_else(|| item.get("multi_select"))
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| legacy_type == Some("multi_select"));

        let mut options: Vec<AskOption> = Vec::new();
        if let Some(arr) = item.get("options").and_then(|v| v.as_array()) {
            for (oi, opt) in arr.iter().enumerate() {
                if let Some(s) = opt.as_str() {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        options.push(parse_inline_option_str(trimmed));
                    }
                } else if let Some(obj) = opt.as_object() {
                    let label = obj
                        .get("label")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            format!("questions[{idx}].options[{oi}] 缺少非空字段 `label`")
                        })?
                        .to_string();
                    let description = obj
                        .get("description")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .unwrap_or("")
                        .to_string();
                    let preview = obj
                        .get("preview")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    options.push(AskOption {
                        label,
                        description,
                        preview,
                    });
                } else {
                    return Err(format!(
                        "questions[{idx}].options[{oi}] 须为对象 {{label, description, preview?}} 或字符串"
                    ));
                }
            }
        } else if legacy_type == Some("confirm") {
            options.push(AskOption {
                label: "是 / 确认".into(),
                description: String::new(),
                preview: None,
            });
            options.push(AskOption {
                label: "否 / 取消".into(),
                description: String::new(),
                preview: None,
            });
        }

        items.push(AskQuestionItem {
            header,
            question,
            options,
            multi_select,
        });
    }

    let explicit_title = args
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let explicit_prompt = args
        .get("prompt")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_default();

    let mut payload = ApprovalPayload::ask(items);
    if let ApprovalPayload::Question { title, prompt, .. } = &mut payload {
        if let Some(t) = explicit_title {
            *title = t;
        }
        *prompt = explicit_prompt;
    }
    Ok(payload)
}

/// 解析 `"标签:说明"` 或 `"标签：说明"` 形式的紧凑选项字符串。
pub fn parse_inline_option_str(raw: &str) -> AskOption {
    if let Some((l, d)) = raw.split_once(':').or_else(|| raw.split_once('：')) {
        AskOption {
            label: l.trim().to_string(),
            description: d.trim().to_string(),
            preview: None,
        }
    } else {
        AskOption {
            label: raw.trim().to_string(),
            description: String::new(),
            preview: None,
        }
    }
}

/// 解析高风险权限申请载荷（缺少 `title` 时自动基于 `action` 推导）。
pub fn parse_permission_payload(args: &Value) -> Result<ApprovalPayload, String> {
    let action = args
        .get("action")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or("缺少非空参数 action")?
        .to_string();
    let title = args
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("权限申请: {action}"));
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
        is_destructive: None,
        allow_session_grant: None,
        subagent_id: None,
        subagent_title: None,
        plan_markdown: None,
        source: None,
    })
}

fn qualify_artifact_key(raw: &str, caller_node_key: Option<&str>) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('.') {
        return trimmed.to_string();
    }
    if let Some(nk) = caller_node_key.filter(|k| !k.trim().is_empty()) {
        format!("{nk}.{trimmed}")
    } else {
        trimmed.to_string()
    }
}

fn build_ipc_command_from_tool(
    name: &str,
    args: Value,
    caller_node_key: Option<&str>,
) -> Result<IpcCommand, String> {
    match name {
        "zf_ask" => {
            let payload = parse_question_payload(&args)?;
            Ok(IpcCommand::Ask {
                payload,
                resume_session_id: args
                    .get("resume_session_id")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
        "zf_review_request" => {
            let raw_art = args
                .get("artifact")
                .or_else(|| args.get("target"))
                .or_else(|| args.get("artifact_key"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("缺少非空参数 artifact（交付件名或 <node_key>.<artifact_name>）")?;
            let artifact_key = qualify_artifact_key(raw_art, caller_node_key);
            let patchset_version = args
                .get("version")
                .or_else(|| args.get("patchset_version"))
                .and_then(|v| v.as_u64())
                .map(|n| n as u32);
            let title = args
                .get("title")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .or_else(|| {
                    args.get("message")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                });
            let no_wait = args
                .get("no_wait")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            Ok(IpcCommand::ReviewSubmit {
                artifact_key,
                patchset_version,
                title,
                wait: !no_wait,
            })
        }
        "zf_permission_request" => {
            let payload = parse_permission_payload(&args)?;
            Ok(IpcCommand::PermissionRequest {
                payload,
                resume_session_id: args
                    .get("resume_session_id")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
            })
        }
        _ => Err(format!(
            "未知 ZeroFlow UI MCP 工具 `{name}`（仅支持 zf_ask / zf_review_request / zf_permission_request）"
        )),
    }
}

fn ui_mcp_tools() -> Vec<Value> {
    vec![
        json!({
            "name": "zf_ask",
            "description": "向人类发起极简结构化提问（Claude Code AskUserQuestion 风格：1-4 题、每题 2-4 个带说明的选项，前端自动内置“其他”自由输入；工具会阻塞等待人类裁决并直接返回结果）",
            "inputSchema": {
                "type": "object",
                "required": ["questions"],
                "properties": {
                    "questions": {
                        "type": "array",
                        "minItems": 1,
                        "maxItems": 4,
                        "description": "1-4 个需要人类拍板的清晰问题",
                        "items": {
                            "type": "object",
                            "required": ["question", "header", "options"],
                            "properties": {
                                "question": {
                                    "type": "string",
                                    "description": "清晰完整的问句（以问号结尾）"
                                },
                                "header": {
                                    "type": "string",
                                    "description": "简短标签（<=12字，如「鉴权方式」「缓存策略」）"
                                },
                                "options": {
                                    "type": "array",
                                    "minItems": 2,
                                    "maxItems": 4,
                                    "description": "2-4 个候选项（推荐项置顶并加「（推荐）」，勿手写“其他”选项，UI 自动提供）",
                                    "items": {
                                        "type": "object",
                                        "required": ["label", "description"],
                                        "properties": {
                                            "label": {
                                                "type": "string",
                                                "description": "简洁选项标题（推荐项加「（推荐）」）"
                                            },
                                            "description": {
                                                "type": "string",
                                                "description": "该选项的含义、优缺点或权衡"
                                            },
                                            "preview": {
                                                "type": "string",
                                                "description": "可选：ASCII 架构图、代码片段或接口对比预览"
                                            }
                                        }
                                    }
                                },
                                "multiSelect": {
                                    "type": "boolean",
                                    "default": false,
                                    "description": "是否允许多选（默认 false 单选）"
                                }
                            }
                        }
                    }
                }
            }
        }),
        json!({
            "name": "zf_review_request",
            "description": "主动发起交付件人工审核（弹出 Gerrit 评审台并阻塞等待人类裁决与行内批注；工具不会在节点完成时自动发起审核）",
            "inputSchema": {
                "type": "object",
                "required": ["artifact"],
                "properties": {
                    "artifact": {
                        "type": "string",
                        "description": "已登记的交付件名称（如 prd）或完整键名（如 clarify.prd）"
                    },
                    "version": {
                        "type": "integer",
                        "minimum": 1,
                        "description": "可选指定评审版本号（缺省为最新版本）"
                    },
                    "title": {
                        "type": "string",
                        "description": "可选评审单标题"
                    },
                    "message": {
                        "type": "string",
                        "description": "可选附带给评审人的说明"
                    },
                    "no_wait": {
                        "type": "boolean",
                        "default": false,
                        "description": "为 true 时仅创建评审单立即返回 approval_id"
                    }
                }
            }
        }),
        json!({
            "name": "zf_permission_request",
            "description": "申请高风险或越界操作许可（弹出审批卡片并阻塞等待人类裁决后返回结果）",
            "inputSchema": {
                "type": "object",
                "required": ["action", "resource", "reason"],
                "properties": {
                    "title": {
                        "type": "string",
                        "description": "可选权限申请标题（缺省基于 action 自动生成）"
                    },
                    "action": {
                        "type": "string",
                        "description": "拟执行的操作动作（如 shell:drop_table / git:force_push）"
                    },
                    "resource": {
                        "type": "string",
                        "description": "受影响的目标资源或路径"
                    },
                    "reason": {
                        "type": "string",
                        "description": "必须执行该操作的充分理由与风险说明"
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

fn ui_mcp_tools_filtered(filter: UiMcpToolFilter) -> Vec<Value> {
    ui_mcp_tools()
        .into_iter()
        .filter(|tool| {
            tool.get("name")
                .and_then(|v| v.as_str())
                .is_some_and(|name| filter.allows(name))
        })
        .collect()
}

pub async fn run_stdio_mcp(socket_endpoint: String, run_token: String) -> Result<()> {
    run_stdio_mcp_with_tools(socket_endpoint, run_token, None).await
}

pub async fn run_stdio_mcp_with_tools(
    socket_endpoint: String,
    run_token: String,
    tools_spec: Option<&str>,
) -> Result<()> {
    let env_tools = std::env::var("ZF_UI_MCP_TOOLS").ok();
    let effective = tools_spec
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(env_tools.as_deref());
    let filter = UiMcpToolFilter::parse(effective);
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    run_mcp_loop_with_filter(stdin, stdout, socket_endpoint, run_token, filter).await
}

/// 以 stdio 模式运行受控动态插件工具聚合 MCP Server（`zeroflow-plugins`）。
/// 严格与 `zeroflow-ui`（3 UI 工具）隔离，所有工具列表查询与执行均经本地 IPC 与宿主安全闸门路由。
pub async fn run_stdio_plugin_mcp(socket: String, token: String) -> Result<()> {
    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    run_plugin_mcp_loop(stdin, stdout, socket, token).await
}

/// 受控插件工具聚合 MCP JSON-RPC 2.0 主循环（`zeroflow-plugins`）。
pub async fn run_plugin_mcp_loop<R, W>(
    reader: R,
    mut writer: W,
    socket: String,
    token: String,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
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

                // 通知类消息（无 id，不返回 JSON-RPC 响应）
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
                                    "tools": {
                                        "listChanged": false
                                    }
                                },
                                "serverInfo": {
                                    "name": "zeroflow-plugins",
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
                        let resp = fetch_plugin_tools_list(id, &socket, &token).await;
                        write_json_line(&mut writer, &resp).await?;
                    }
                    "tools/call" => {
                        let params = req.params.unwrap_or(Value::Null);
                        let tool_name = params
                            .get("name")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .unwrap_or_default()
                            .to_string();
                        if tool_name.is_empty() {
                            let resp = tool_error_response(id, "缺少非空工具名称 `name`".into());
                            write_json_line(&mut writer, &resp).await?;
                            continue;
                        }
                        let args_val = params
                            .get("arguments")
                            .filter(|v| !v.is_null())
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        let arguments_json = match serde_json::to_string(&args_val) {
                            Ok(s) => s,
                            Err(e) => {
                                let resp = tool_error_response(
                                    id,
                                    format!("序列化插件工具参数失败: {e}"),
                                );
                                write_json_line(&mut writer, &resp).await?;
                                continue;
                            }
                        };

                        let id_key = canonical_id_key(&id);
                        let tx = out_tx.clone();
                        let ep = socket.clone();
                        let tok = token.clone();
                        let id_key_task = id_key.clone();
                        let handle = tokio::spawn(async move {
                            let resp = execute_plugin_mcp_tool_call(
                                id,
                                &id_key_task,
                                tool_name,
                                arguments_json,
                                &ep,
                                &tok,
                            )
                            .await;
                            let payload = serde_json::to_value(resp).unwrap_or(Value::Null);
                            let _ = tx.send(OutboundMessage::Response {
                                id_key: id_key_task,
                                payload,
                            });
                        });
                        if let Some(prev) = in_flight.insert(id_key, handle.abort_handle()) {
                            prev.abort();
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

    drop(out_tx);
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

async fn fetch_plugin_tools_list(id: Value, socket: &str, token: &str) -> JsonRpcResponse {
    let env = IpcEnvelope {
        token: token.to_string(),
        command: IpcCommand::PluginToolsList {},
    };
    match send_ipc_request(socket, &env).await {
        Ok(IpcResponse::Ok { data }) => {
            let normalized: Vec<Value> = data
                .get("tools")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let name = item.get("name").and_then(|v| v.as_str())?;
                            let description = item
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or_default();
                            let input_schema = item
                                .get("input_schema")
                                .or_else(|| item.get("inputSchema"))
                                .filter(|v| v.is_object())
                                .cloned()
                                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                            Some(json!({
                                "name": name,
                                "description": description,
                                "inputSchema": input_schema,
                            }))
                        })
                        .collect()
                })
                .unwrap_or_default();
            JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({ "tools": normalized })),
                error: None,
            }
        }
        Ok(IpcResponse::Err { code, message }) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code: -32603,
                message: format!("[{code}] {message}"),
            }),
        },
        Ok(other) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code: -32603,
                message: format!("查询插件工具清单返回意外响应: {other:?}"),
            }),
        },
        Err(e) => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcError {
                code: -32603,
                message: format!("查询插件工具清单通信失败: {e}"),
            }),
        },
    }
}

async fn execute_plugin_mcp_tool_call(
    id: Value,
    id_key: &str,
    tool_name: String,
    arguments_json: String,
    socket: &str,
    token: &str,
) -> JsonRpcResponse {
    let env = IpcEnvelope {
        token: token.to_string(),
        command: IpcCommand::PluginToolCall {
            tool_name,
            arguments_json,
            call_id: Some(id_key.to_string()),
        },
    };
    match send_ipc_request(socket, &env).await {
        Ok(IpcResponse::Ok { data }) => {
            let output = match data.get("output") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.to_string(),
                None => String::new(),
            };
            JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "content": [{ "type": "text", "text": output }],
                    "isError": false
                })),
                error: None,
            }
        }
        Ok(IpcResponse::Err { code, message }) => {
            tool_error_response(id, format!("[{code}] {message}"))
        }
        Ok(other) => tool_error_response(id, format!("插件工具调用返回意外响应: {other:?}")),
        Err(e) => tool_error_response(id, format!("插件工具调用通信失败: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_filter_parses_default_and_scoped_lists() {
        assert_eq!(UiMcpToolFilter::parse(None), UiMcpToolFilter::all());
        assert_eq!(UiMcpToolFilter::parse(Some("")), UiMcpToolFilter::all());

        let f = UiMcpToolFilter::parse(Some("ask,permission"));
        assert!(f.ask);
        assert!(f.permission);
        assert!(!f.review);
        let names: Vec<String> = ui_mcp_tools_filtered(f)
            .into_iter()
            .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(ToString::to_string))
            .collect();
        assert_eq!(names, vec!["zf_ask", "zf_permission_request"]);
    }
}

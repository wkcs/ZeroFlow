//! Codex App Server Runtime 适配器（`codex app-server` v2 JSON-RPC 2.0 over stdio）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::Mutex;
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, McpServerSpec,
    McpTransport, ModelDescriptor, RuntimeCapability, RuntimeInfo, SkillDeliveryMode,
    SlashCommandDescriptor, TokenUsage, TransportMode,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

struct CodexSession {
    req: ExecRequest,
    binary: String,
    next_id: AtomicU64,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    thread_id: Arc<Mutex<Option<String>>>,
    turn_id: Arc<Mutex<Option<String>>>,
}

impl CodexSession {
    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn send_rpc(&self, payload: &Value) -> std::result::Result<(), String> {
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err("codex stdin 已关闭".into());
        };
        let mut bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        stdin.write_all(&bytes).await.map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CodexSlashAction {
    Compact,
    Review { instructions: Option<String> },
    NormalTurn,
}

fn parse_codex_slash_action(prompt: &str, has_attachments: bool) -> CodexSlashAction {
    if has_attachments {
        return CodexSlashAction::NormalTurn;
    }
    let trimmed = prompt.trim();
    if !trimmed.starts_with('/') {
        return CodexSlashAction::NormalTurn;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("").to_ascii_lowercase();
    let rest = parts.next().map(str::trim).filter(|s| !s.is_empty());
    match head.as_str() {
        "/compact" => CodexSlashAction::Compact,
        "/review" => CodexSlashAction::Review {
            instructions: rest.map(ToString::to_string),
        },
        _ => CodexSlashAction::NormalTurn,
    }
}

fn rewrite_codex_skill_tokens(prompt: &str) -> String {
    let mut out = String::with_capacity(prompt.len());
    let mut i = 0;
    let bytes = prompt.as_bytes();
    while i < bytes.len() {
        let at_word_start = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_word_start && prompt[i..].starts_with("/skill:") {
            let after_prefix = &prompt[i + "/skill:".len()..];
            let name_len = after_prefix
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
                .count();
            if name_len > 0 {
                out.push('$');
                out.push_str(&after_prefix[..name_len]);
                i += "/skill:".len() + name_len;
                continue;
            }
        }
        let ch = prompt[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn default_codex_slash_commands() -> Vec<SlashCommandDescriptor> {
    vec![
        SlashCommandDescriptor {
            name: "compact".into(),
            description: Some("压缩当前 Codex 会话上下文（thread/compact/start）".into()),
            argument_hint: None,
            kind: "command".into(),
            source: Some("builtin".into()),
        },
        SlashCommandDescriptor {
            name: "review".into(),
            description: Some("发起 Codex 原生代码审查（review/start）".into()),
            argument_hint: Some("[自定义审查要求，留空则审查未提交变更]".into()),
            kind: "command".into(),
            source: Some("builtin".into()),
        },
    ]
}

fn parse_codex_skills_list(val: &Value) -> Vec<SlashCommandDescriptor> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let Some(data) = val.pointer("/result/data").and_then(|d| d.as_array()) else {
        return out;
    };
    for entry in data {
        let Some(skills) = entry.get("skills").and_then(|s| s.as_array()) else {
            continue;
        };
        for sk in skills {
            if sk.get("enabled").and_then(|b| b.as_bool()) == Some(false) {
                continue;
            }
            let Some(name) = sk.get("name").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            if name.is_empty() || !seen.insert(name.to_ascii_lowercase()) {
                continue;
            }
            let short_desc = sk
                .pointer("/interface/shortDescription")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let desc = short_desc
                .or_else(|| {
                    sk.get("description")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .map(ToString::to_string);
            let scope = sk
                .get("scope")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            out.push(SlashCommandDescriptor {
                name: name.to_string(),
                description: desc,
                argument_hint: None,
                kind: "skill".to_string(),
                source: scope,
            });
        }
    }
    out
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for CodexSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let slash_action =
            parse_codex_slash_action(&self.req.prompt, !self.req.attachments.is_empty());
        if matches!(slash_action, CodexSlashAction::Compact)
            && self.req.resume_session_id.is_none()
        {
            let _ = out
                .send(&AgentEvent::Failed(
                    "当前 Codex 会话尚未建立历史线程，无需执行 /compact".into(),
                ))
                .await;
            let _ = out.end();
            return Ok(());
        }

        let mut cmd = Command::new(&self.binary);

        // 将结构化 MCP Servers 通过 `-c mcp_servers.<name>.*=...` 注入 Codex
        for (k, v) in build_codex_mcp_overrides_from_specs(&self.req.mcp_servers) {
            cmd.arg("-c").arg(format!("{k}={v}"));
        }
        for arg in &self.req.extra_args {
            if !arg.trim().is_empty() {
                cmd.arg(arg);
            }
        }

        cmd.arg("app-server")
            .current_dir(&self.req.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for kv in &self.req.env {
            cmd.env(&kv.key, &kv.value);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `codex app-server` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr_handle = child.stderr.take().map(|mut err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 16_384 {
                        let remain = 16_384 - buf.len();
                        buf.extend_from_slice(&chunk[..n.min(remain)]);
                    }
                }
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });
        *self.stdin.lock().await = stdin;
        *self.child.lock().await = Some(child);

        let Some(stdout) = stdout else {
            let _ = out
                .send(&AgentEvent::Failed("codex app-server stdout 不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };

        // 1. 先发送 `initialize` 握手，等服务端响应后再发 `initialized` + `thread/start|resume`
        let init_id = self.alloc_id();
        if let Err(e) = self
            .send_rpc(&json!({
                "jsonrpc": "2.0",
                "id": init_id,
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "zeroflow",
                        "title": "ZeroFlow Desktop",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": { "experimentalApi": true }
                }
            }))
            .await
        {
            let _ = out.send(&AgentEvent::Failed(e)).await;
            let _ = out.end();
            return Ok(());
        }

        let mut lines = BufReader::new(stdout).lines();
        let mut thread_req_id: Option<u64> = None;
        let mut turn_req_id: Option<u64> = None;
        let mut turn_started = false;
        let mut terminal_sent = false;
        let mut last_error: Option<String> = None;
        let mut streamed_agent_text = false;

        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };

            // A) 处理 Client -> Server 请求的响应
            if msg.get("method").is_none() && msg.get("id").is_some() {
                let resp_id = msg.get("id").and_then(|v| v.as_u64());
                if let Some(err) = msg.get("error") {
                    let err_msg = err
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("codex RPC 错误");
                    let _ = out.send(&AgentEvent::Failed(err_msg.to_string())).await;
                    terminal_sent = true;
                    break;
                }

                if resp_id == Some(init_id) {
                    let _ = self
                        .send_rpc(&json!({
                            "jsonrpc": "2.0",
                            "method": "initialized",
                            "params": {}
                        }))
                        .await;

                    let req_id = self.alloc_id();
                    thread_req_id = Some(req_id);
                    let mut thread_params = if let Some(rsid) = &self.req.resume_session_id {
                        let mut p = json!({
                            "threadId": rsid,
                            "cwd": self.req.cwd,
                            "approvalPolicy": "never"
                        });
                        if !self.req.system_prompt.trim().is_empty() {
                            p["developerInstructions"] = json!(self.req.system_prompt);
                        }
                        p
                    } else {
                        json!({
                            "cwd": self.req.cwd,
                            "approvalPolicy": "never",
                            "developerInstructions": self.req.system_prompt
                        })
                    };
                    if !self.req.model.trim().is_empty() {
                        thread_params["model"] = json!(self.req.model);
                    }
                    let method_name = if self.req.resume_session_id.is_some() {
                        "thread/resume"
                    } else {
                        "thread/start"
                    };
                    let _ = self
                        .send_rpc(&json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "method": method_name,
                            "params": thread_params
                        }))
                        .await;
                } else if resp_id == thread_req_id && !turn_started {
                    if let Some(tid) = msg
                        .pointer("/result/thread/id")
                        .or_else(|| msg.pointer("/result/threadId"))
                        .and_then(|v| v.as_str())
                    {
                        *self.thread_id.lock().await = Some(tid.to_string());
                        let _ = out.send(&AgentEvent::SessionBound(tid.to_string())).await;
                        let tid_req = self.alloc_id();
                        turn_req_id = Some(tid_req);
                        match &slash_action {
                            CodexSlashAction::Compact => {
                                let _ = self
                                    .send_rpc(&json!({
                                        "jsonrpc": "2.0",
                                        "id": tid_req,
                                        "method": "thread/compact/start",
                                        "params": { "threadId": tid }
                                    }))
                                    .await;
                            }
                            CodexSlashAction::Review { instructions } => {
                                let target = match instructions {
                                    Some(inst) => json!({
                                        "type": "custom",
                                        "instructions": inst
                                    }),
                                    None => json!({
                                        "type": "uncommittedChanges"
                                    }),
                                };
                                let _ = self
                                    .send_rpc(&json!({
                                        "jsonrpc": "2.0",
                                        "id": tid_req,
                                        "method": "review/start",
                                        "params": {
                                            "threadId": tid,
                                            "target": target,
                                            "delivery": "inline"
                                        }
                                    }))
                                    .await;
                            }
                            CodexSlashAction::NormalTurn => {
                                let rewritten = rewrite_codex_skill_tokens(&self.req.prompt);
                                let input_items =
                                    build_codex_user_inputs(&rewritten, &self.req.attachments);
                                let mut turn_params = json!({
                                    "threadId": tid,
                                    "cwd": self.req.cwd,
                                    "approvalPolicy": "never",
                                    "input": input_items
                                });
                                if !self.req.model.trim().is_empty() {
                                    turn_params["model"] = json!(self.req.model);
                                }
                                if let Some(eff) = self
                                    .req
                                    .reasoning_effort
                                    .as_deref()
                                    .filter(|s| !s.trim().is_empty())
                                {
                                    turn_params["effort"] = json!(eff);
                                }
                                let _ = self
                                    .send_rpc(&json!({
                                        "jsonrpc": "2.0",
                                        "id": tid_req,
                                        "method": "turn/start",
                                        "params": turn_params
                                    }))
                                    .await;
                            }
                        }
                        turn_started = true;
                    }
                } else if resp_id == turn_req_id {
                    if let Some(turn_id) = msg
                        .pointer("/result/turn/id")
                        .or_else(|| msg.pointer("/result/turnId"))
                        .and_then(|v| v.as_str())
                    {
                        *self.turn_id.lock().await = Some(turn_id.to_string());
                    }
                }
                continue;
            }

            let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            match method {
                "turn/started" => {
                    if let Some(tid) = params.pointer("/turn/id").and_then(|v| v.as_str()) {
                        *self.turn_id.lock().await = Some(tid.to_string());
                    }
                }
                "item/agentMessage/delta" => {
                    if let Some(d) = params.get("delta").and_then(|v| v.as_str()) {
                        if !d.is_empty() {
                            streamed_agent_text = true;
                        }
                        let _ = out.send(&AgentEvent::TextDelta(d.to_string())).await;
                    }
                }
                "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                    if let Some(d) = params.get("delta").and_then(|v| v.as_str()) {
                        let _ = out.send(&AgentEvent::ThinkingDelta(d.to_string())).await;
                    }
                }
                "item/started" => {
                    let cid = params
                        .pointer("/item/id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("item")
                        .to_string();
                    let kind = params
                        .pointer("/item/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool");
                    if kind == "contextCompaction" {
                        let _ = out
                            .send(&AgentEvent::ToolStarted((
                                cid,
                                "context_compaction:正在压缩 Codex 会话上下文...".into(),
                            )))
                            .await;
                    } else if kind != "agentMessage" && kind != "reasoning" && kind != "userMessage"
                    {
                        let item = params.get("item");
                        let detail_part = item
                            .and_then(|i| {
                                i.get("command")
                                    .or_else(|| i.get("path"))
                                    .or_else(|| i.get("query"))
                                    .or_else(|| i.get("name"))
                                    .or_else(|| i.get("tool"))
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string)
                                    .or_else(|| {
                                        i.get("arguments").map(|a| a.to_string())
                                    })
                            });
                        let tool_name = item
                            .and_then(|i| i.get("tool").or_else(|| i.get("name")).and_then(|v| v.as_str()))
                            .unwrap_or(kind);
                        let detail = match detail_part {
                            Some(d) if d != tool_name => format!("{tool_name}:{d}"),
                            _ => tool_name.to_string(),
                        };
                        let _ = out.send(&AgentEvent::ToolStarted((cid, detail))).await;
                    }
                }
                "item/completed" => {
                    let cid = params
                        .pointer("/item/id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("item")
                        .to_string();
                    let kind = params
                        .pointer("/item/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool");
                    if kind == "contextCompaction" {
                        let _ = out
                            .send(&AgentEvent::ToolFinished((
                                cid,
                                false,
                                "已完成上下文压缩".into(),
                            )))
                            .await;
                        if !streamed_agent_text {
                            streamed_agent_text = true;
                            let _ = out
                                .send(&AgentEvent::TextDelta(
                                    "Codex 会话上下文已压缩完成。\n".into(),
                                ))
                                .await;
                        }
                    } else if kind == "exitedReviewMode" {
                        if !streamed_agent_text {
                            if let Some(review_txt) = params
                                .pointer("/item/review")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                            {
                                streamed_agent_text = true;
                                let _ = out
                                    .send(&AgentEvent::TextDelta(review_txt.to_string()))
                                    .await;
                            }
                        }
                    } else if kind != "agentMessage" && kind != "reasoning" && kind != "userMessage"
                    {
                        let status_s = params
                            .pointer("/item/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("completed");
                        let is_err = status_s == "failed" || status_s == "declined";
                        let summary = params
                            .pointer("/item/aggregatedOutput")
                            .and_then(|v| v.as_str())
                            .map(|s| s.chars().take(500).collect::<String>())
                            .unwrap_or_else(|| status_s.to_string());
                        let _ = out
                            .send(&AgentEvent::ToolFinished((cid, is_err, summary)))
                            .await;
                    }
                }
                "thread/tokenUsage/updated" => {
                    let in_t = params
                        .pointer("/tokenUsage/last/inputTokens")
                        .or_else(|| params.pointer("/tokenUsage/total/inputTokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let out_t = params
                        .pointer("/tokenUsage/last/outputTokens")
                        .or_else(|| params.pointer("/tokenUsage/total/outputTokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let cached = params
                        .pointer("/tokenUsage/last/cachedInputTokens")
                        .or_else(|| params.pointer("/tokenUsage/total/cachedInputTokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let _ = out
                        .send(&AgentEvent::Usage(TokenUsage {
                            input_tokens: in_t,
                            output_tokens: out_t,
                            cache_read_tokens: cached,
                        }))
                        .await;
                }
                // 截获 Codex 原生 requestApproval：透出具体动作并拒绝绕过 ZeroFlow 审批中心的直接交互
                m if m.ends_with("requestApproval") => {
                    let detail = params
                        .get("command")
                        .or_else(|| params.get("reason"))
                        .or_else(|| params.get("action"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(m);
                    let _ = out
                        .send(&AgentEvent::Warning(format!(
                            "拦截 Codex 原生审批请求（{detail}）；请通过 `zf_permission_request` 或 `zf_ask` 上报审批中心"
                        )))
                        .await;
                    if let Some(req_id) = msg.get("id").cloned() {
                        let _ = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": { "decision": "decline" }
                            }))
                            .await;
                    }
                }
                "turn/completed" => {
                    let status_s = params
                        .pointer("/turn/status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("completed");
                    if status_s != "completed" {
                        let err_txt = params
                            .pointer("/turn/error/message")
                            .or_else(|| params.pointer("/turn/error/codexErrorInfo"))
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string)
                            .or_else(|| last_error.clone())
                            .unwrap_or_else(|| format!("Codex 回合未正常完成（status={status_s}）"));
                        let _ = out.send(&AgentEvent::Failed(err_txt)).await;
                    } else {
                        let _ = out.send(&AgentEvent::Completed(None)).await;
                    }
                    terminal_sent = true;
                    break;
                }
                "error" => {
                    let err_txt = params
                        .pointer("/error/message")
                        .or_else(|| params.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Codex 报告运行错误");
                    last_error = Some(err_txt.to_string());
                    let _ = out.send(&AgentEvent::Warning(err_txt.to_string())).await;
                }
                other => {
                    // 任何未显式支持的 Server -> Client RPC 请求（如 requestUserInput / elicitation）
                    // 必须立即返回错误响应，防止 codex app-server 无限阻塞等待客户端交互。
                    if let Some(req_id) = msg.get("id").cloned() {
                        let _ = out
                            .send(&AgentEvent::Warning(format!(
                                "拦截 Codex 原生交互请求（{other}）；请通过 `zf_ask` 或 `zf_permission_request` 发起交互"
                            )))
                            .await;
                        let _ = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "error": {
                                    "code": -32601,
                                    "message": "Native interactive requests are disabled in ZeroFlow headless mode; use zf_ask or zf_permission_request instead."
                                }
                            }))
                            .await;
                    }
                }
            }
        }

        if let Some(mut c) = self.child.lock().await.take() {
            let _ = c.kill().await;
            let _ = c.wait().await;
        }
        let stderr_text = match stderr_handle {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        if !terminal_sent {
            let msg = if let Some(err) = last_error {
                format!("Codex app-server 失败: {err}")
            } else if stderr_text.is_empty() {
                "Codex app-server 会话提前结束（未收到 turn/completed）".into()
            } else {
                format!("Codex app-server 失败: {stderr_text}")
            };
            let _ = out.send(&AgentEvent::Failed(msg)).await;
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        let Some(tid) = self.thread_id.lock().await.clone() else {
            return Ok(WitResult::Err("Codex 尚未绑定 threadId".into()));
        };
        let input_items = build_codex_user_inputs(&message, &attachments);
        let mut params = json!({
            "threadId": tid,
            "input": input_items
        });
        if let Some(turn_id) = self.turn_id.lock().await.clone() {
            params["expectedTurnId"] = json!(turn_id);
        }
        let id = self.alloc_id();
        match self
            .send_rpc(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "turn/steer",
                "params": params
            }))
            .await
        {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        if let Some(tid) = self.thread_id.lock().await.clone() {
            let id = self.alloc_id();
            let mut params = json!({ "threadId": tid });
            if let Some(turn_id) = self.turn_id.lock().await.clone() {
                params["turnId"] = json!(turn_id);
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                self.send_rpc(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "turn/interrupt",
                    "params": params
                })),
            )
            .await;
        }
        if let Some(mut c) = self.child.lock().await.take() {
            kill_child_process_tree(&mut c).await;
        }
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        if let Some(mut c) = self.child.lock().await.take() {
            kill_child_process_tree(&mut c).await;
        }
    }
}

async fn kill_child_process_tree(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut tk = Command::new("taskkill");
        tk.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
        let _ = tk.status().await;
    }
    let _ = child.kill().await;
}

struct CodexRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for CodexRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(probe_codex_runtime(binary_path.as_deref(), &env).await)
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        let Some(bin) = resolve_codex_binary(binary_path.as_deref()) else {
            return Ok(Vec::new());
        };
        let mut commands = default_codex_slash_commands();
        if let Ok(skills) = probe_codex_skills_for_cwd(&bin, cwd.as_deref(), &env).await {
            commands.extend(skills);
        }
        Ok(commands)
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = resolve_codex_binary(req.binary_path.as_deref()) else {
            return Ok(WitResult::Err(
                "未在本机找到 `codex` CLI（已扫描 PATH 及标准安装目录）".into(),
            ));
        };
        let session = AgentSession::local(CodexSession {
            req,
            binary,
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
            turn_id: Arc::new(Mutex::new(None)),
        });
        Ok(WitResult::Ok(session))
    }
}

async fn probe_codex_runtime(override_bin: Option<&str>, env: &[EnvPair]) -> RuntimeInfo {
    let bin = resolve_codex_binary(override_bin);
    let Some(bin_path) = bin else {
        return RuntimeInfo {
            id: "codex".into(),
            display_name: "OpenAI Codex CLI".into(),
            cli_version: None,
            binary_path: None,
            online: false,
            authenticated: false,
            account_label: None,
            status_message: Some(
                "未检测到 codex CLI，请安装 OpenAI Codex CLI 或在配置中指定可执行路径".into(),
            ),
            // 诚实声明当前 Codex 插件已落地能力；工具策略、原生 Skill 目录与 5 类 Hook 待 Task 10 落地 Overlay + Trust Hash + `skills/extraRoots/set` 后开启。
            capabilities: RuntimeCapability {
                transport: TransportMode::AppServer,
                supports_resume: true,
                supports_followup: true,
                supports_mcp: true,
                supports_tool_policy: false,
                supports_reasoning_effort: true,
                supports_compact: true,
                skill_delivery: SkillDeliveryMode::PromptIndexOnly,
                instructions_each_start: false,
                hooks: HookCapabilities {
                    pre_tool_use: false,
                    post_tool_use: false,
                    session_start: false,
                    pre_compact: false,
                    stop: false,
                },
            },
            models: Vec::new(),
            slash_commands: Vec::new(),
        };
    };

    let cli_version = read_version(&bin_path, env);
    let rpc_probe = probe_codex_app_server(&bin_path, env).await;

    let has_api_key_env = env
        .iter()
        .any(|kv| kv.key == "OPENAI_API_KEY" && !kv.value.trim().is_empty())
        || std::env::var("OPENAI_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());

    let (authenticated, account_label, models, skills, rpc_err) = match rpc_probe {
        Ok(res) => (
            res.authenticated || has_api_key_env,
            res.account_label,
            res.models,
            res.skills,
            None,
        ),
        Err(e) => (has_api_key_env, None, Vec::new(), Vec::new(), Some(e)),
    };

    let mut slash_commands = default_codex_slash_commands();
    slash_commands.extend(skills);

    let online = cli_version.is_some() || !models.is_empty();
    let status_message = if !online {
        Some(format!(
            "检测到可执行文件 `{bin_path}` 但无法运行{}",
            rpc_err.map(|e| format!(": {e}")).unwrap_or_default()
        ))
    } else if !authenticated {
        Some(format!(
            "已检测到 Codex CLI ({bin_path})，但尚未登录，请运行 `codex login`"
        ))
    } else if models.is_empty() {
        Some(format!(
            "Codex 已连接 ({bin_path})，但 `model/list` 未返回模型{}",
            rpc_err.map(|e| format!(" ({e})")).unwrap_or_default()
        ))
    } else {
        Some(format!("在线就绪 · 已发现 {} 个真实模型", models.len()))
    };

    RuntimeInfo {
        id: "codex".into(),
        display_name: "OpenAI Codex CLI".into(),
        cli_version,
        binary_path: Some(bin_path),
        online,
        authenticated,
        account_label,
        status_message,
        // 诚实声明当前 Codex 插件已落地能力；工具策略、原生 Skill 目录与 5 类 Hook 待 Task 10 落地 Overlay + Trust Hash + `skills/extraRoots/set` 后开启。
        capabilities: RuntimeCapability {
            transport: TransportMode::AppServer,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: false,
            supports_reasoning_effort: models
                .iter()
                .any(|m| !m.supported_reasoning_efforts.is_empty()),
            supports_compact: true,
            skill_delivery: SkillDeliveryMode::PromptIndexOnly,
            instructions_each_start: false,
            hooks: HookCapabilities {
                pre_tool_use: false,
                post_tool_use: false,
                session_start: false,
                pre_compact: false,
                stop: false,
            },
        },
        models,
        slash_commands,
    }
}

struct CodexProbeResult {
    authenticated: bool,
    account_label: Option<String>,
    models: Vec<ModelDescriptor>,
    skills: Vec<SlashCommandDescriptor>,
}

async fn probe_codex_app_server(
    bin: &str,
    env: &[EnvPair],
) -> std::result::Result<CodexProbeResult, String> {
    let mut cmd = Command::new(bin);
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 codex app-server 失败: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "codex stdin 不可用".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "codex stdout 不可用".to_string())?;

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": "zeroflow-probe", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true }
        }
    });
    let mut init_bytes = serde_json::to_vec(&init_req).map_err(|e| e.to_string())?;
    init_bytes.push(b'\n');
    stdin
        .write_all(&init_bytes)
        .await
        .map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;

    let ctx_map = read_codex_models_cache_context();
    let mut lines = BufReader::new(stdout).lines();

    let res = tokio::time::timeout(Duration::from_secs(8), async {
        let mut got_account = false;
        let mut got_models = false;
        let mut got_skills = false;
        let mut authenticated = false;
        let mut account_label = None;
        let mut models = Vec::new();
        let mut skills = Vec::new();

        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let id = v.get("id").and_then(|x| x.as_u64());
            if id == Some(1) {
                for msg in [
                    json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
                    json!({ "jsonrpc": "2.0", "id": 2, "method": "account/read", "params": {} }),
                    json!({ "jsonrpc": "2.0", "id": 3, "method": "model/list", "params": { "includeHidden": false } }),
                    json!({ "jsonrpc": "2.0", "id": 4, "method": "skills/list", "params": {} }),
                ] {
                    let mut b = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
                    b.push(b'\n');
                    stdin.write_all(&b).await.map_err(|e| e.to_string())?;
                }
                stdin.flush().await.map_err(|e| e.to_string())?;
            } else if id == Some(2) {
                got_account = true;
                if let Some(res) = v.get("result") {
                    let requires_auth = res
                        .get("requiresOpenaiAuth")
                        .and_then(|b| b.as_bool())
                        .unwrap_or(true);
                    let acc = res.get("account").filter(|a| !a.is_null());
                    authenticated = acc.is_some() || !requires_auth;
                    if let Some(a) = acc {
                        let email = a.get("email").and_then(|s| s.as_str());
                        let typ = a.get("type").and_then(|s| s.as_str());
                        let plan = a.get("planType").and_then(|s| s.as_str());
                        account_label = match (email, typ, plan) {
                            (Some(e), Some(t), Some(p)) => Some(format!("{e} ({t} · {p})")),
                            (Some(e), Some(t), None) => Some(format!("{e} ({t})")),
                            (Some(e), None, _) => Some(e.to_string()),
                            (None, Some(t), Some(p)) => Some(format!("{t} · {p}")),
                            (None, Some(t), None) => Some(t.to_string()),
                            _ => None,
                        };
                    }
                }
            } else if id == Some(3) {
                got_models = true;
                if let Some(arr) = v.pointer("/result/data").and_then(|d| d.as_array()) {
                    for item in arr {
                        let Some(model_id) = item
                            .get("id")
                            .or_else(|| item.get("model"))
                            .and_then(|s| s.as_str())
                        else {
                            continue;
                        };
                        let display_name = item
                            .get("displayName")
                            .and_then(|s| s.as_str())
                            .unwrap_or(model_id)
                            .to_string();
                        let description = item
                            .get("description")
                            .and_then(|s| s.as_str())
                            .map(ToString::to_string);
                        let is_default = item
                            .get("isDefault")
                            .and_then(|b| b.as_bool())
                            .unwrap_or(false);
                        let default_effort = item
                            .get("defaultReasoningEffort")
                            .and_then(|s| s.as_str())
                            .map(ToString::to_string);
                        let supported_efforts = item
                            .get("supportedReasoningEfforts")
                            .and_then(|a| a.as_array())
                            .map(|a| {
                                a.iter()
                                    .filter_map(|e| {
                                        e.get("reasoningEffort")
                                            .and_then(|s| s.as_str())
                                            .map(ToString::to_string)
                                    })
                                    .collect::<Vec<_>>()
                            })
                            .unwrap_or_default();
                        let context_window = ctx_map.get(model_id).copied().unwrap_or(0);
                        models.push(ModelDescriptor {
                            id: model_id.to_string(),
                            display_name,
                            context_window,
                            description,
                            is_default,
                            default_reasoning_effort: default_effort,
                            supported_reasoning_efforts: supported_efforts,
                        });
                    }
                }
            } else if id == Some(4) {
                got_skills = true;
                if v.get("error").is_none() {
                    skills = parse_codex_skills_list(&v);
                }
            }

            if got_account && got_models && got_skills {
                break;
            }
        }

        Ok::<_, String>(CodexProbeResult {
            authenticated,
            account_label,
            models,
            skills,
        })
    })
    .await;

    let _ = child.kill().await;
    let _ = child.wait().await;
    match res {
        Ok(Ok(ok)) => Ok(ok),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("codex app-server 探测超时".into()),
    }
}

async fn probe_codex_skills_for_cwd(
    bin: &str,
    cwd: Option<&str>,
    env: &[EnvPair],
) -> std::result::Result<Vec<SlashCommandDescriptor>, String> {
    let mut cmd = Command::new(bin);
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 codex app-server 失败: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "codex stdin 不可用".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "codex stdout 不可用".to_string())?;

    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "clientInfo": { "name": "zeroflow-probe-cmds", "version": env!("CARGO_PKG_VERSION") },
            "capabilities": { "experimentalApi": true }
        }
    });
    let mut init_bytes = serde_json::to_vec(&init_req).map_err(|e| e.to_string())?;
    init_bytes.push(b'\n');
    stdin
        .write_all(&init_bytes)
        .await
        .map_err(|e| e.to_string())?;
    stdin.flush().await.map_err(|e| e.to_string())?;

    let skills_params = match cwd.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => json!({ "cwds": [dir] }),
        None => json!({}),
    };

    let mut lines = BufReader::new(stdout).lines();
    let res = tokio::time::timeout(Duration::from_secs(8), async {
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let id = v.get("id").and_then(|x| x.as_u64());
            if id == Some(1) {
                for msg in [
                    json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
                    json!({ "jsonrpc": "2.0", "id": 2, "method": "skills/list", "params": skills_params }),
                ] {
                    let mut b = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
                    b.push(b'\n');
                    stdin.write_all(&b).await.map_err(|e| e.to_string())?;
                }
                stdin.flush().await.map_err(|e| e.to_string())?;
            } else if id == Some(2) {
                if v.get("error").is_some() {
                    return Ok::<_, String>(Vec::new());
                }
                return Ok(parse_codex_skills_list(&v));
            }
        }
        Ok(Vec::new())
    })
    .await;

    let _ = child.kill().await;
    let _ = child.wait().await;
    match res {
        Ok(Ok(skills)) => Ok(skills),
        Ok(Err(e)) => Err(e),
        Err(_) => Err("codex skills/list 探测超时".into()),
    }
}

fn codex_home_dir() -> Option<PathBuf> {
    std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| PathBuf::from(h).join(".codex"))
        })
}

fn read_codex_models_cache_context() -> HashMap<String, u32> {
    let mut map = HashMap::new();
    let Some(path) = codex_home_dir().map(|d| d.join("models_cache.json")) else {
        return map;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return map;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return map;
    };
    if let Some(arr) = val.get("models").and_then(|m| m.as_array()) {
        for m in arr {
            if let (Some(slug), Some(cw)) = (
                m.get("slug").and_then(|s| s.as_str()),
                m.get("context_window").and_then(|n| n.as_u64()),
            ) {
                map.insert(slug.to_string(), cw as u32);
            }
        }
    }
    map
}

/// 将结构化 `McpServerSpec` 列表编码为 Codex `-c mcp_servers.<k>.*=<TOML>` 覆写项。
fn build_codex_mcp_overrides_from_specs(servers: &[McpServerSpec]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for srv in servers {
        let key_seg = format_toml_key_segment(&srv.id);
        let prefix = format!("mcp_servers.{key_seg}");
        match srv.transport {
            McpTransport::Stdio => {
                if let Some(cmd) = &srv.command {
                    out.push((
                        format!("{prefix}.command"),
                        toml::Value::String(cmd.clone()).to_string(),
                    ));
                }
                if !srv.args.is_empty() {
                    let toml_arr = toml::Value::Array(
                        srv.args
                            .iter()
                            .map(|s| toml::Value::String(s.clone()))
                            .collect(),
                    );
                    out.push((format!("{prefix}.args"), toml_arr.to_string()));
                }
                for kv in &srv.env {
                    let ek_seg = format_toml_key_segment(&kv.key);
                    out.push((
                        format!("{prefix}.env.{ek_seg}"),
                        toml::Value::String(kv.value.clone()).to_string(),
                    ));
                }
            }
            McpTransport::Http | McpTransport::Sse => {
                if let Some(url) = &srv.url {
                    out.push((
                        format!("{prefix}.url"),
                        toml::Value::String(url.clone()).to_string(),
                    ));
                }
                for kv in &srv.headers {
                    let hk_seg = format_toml_key_segment(&kv.key);
                    out.push((
                        format!("{prefix}.http_headers.{hk_seg}"),
                        toml::Value::String(kv.value.clone()).to_string(),
                    ));
                }
            }
        }
        if srv.priority || srv.id == "zeroflow-ui" || srv.id == "zeroflow-core" {
            out.push((
                format!("{prefix}.tool_timeout_sec"),
                toml::Value::Integer(3600).to_string(),
            ));
        }
    }
    out
}

/// 将 `mcp.json`（`{ "mcpServers": { ... } }`）编码为 Codex `-c mcp_servers.<k>.*=<TOML>` 覆写项。
pub fn build_codex_mcp_overrides(mcp_json_path: &Path) -> Vec<(String, String)> {
    let Ok(raw) = std::fs::read_to_string(mcp_json_path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(servers) = val.get("mcpServers").and_then(|s| s.as_object()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (name, spec) in servers {
        let Some(obj) = spec.as_object() else {
            continue;
        };
        let key_seg = format_toml_key_segment(name);
        let prefix = format!("mcp_servers.{key_seg}");

        if let Some(cmd) = obj.get("command").and_then(|v| v.as_str()) {
            out.push((
                format!("{prefix}.command"),
                toml::Value::String(cmd.to_string()).to_string(),
            ));
        }
        if let Some(args) = obj.get("args").and_then(|v| v.as_array()) {
            let toml_arr = toml::Value::Array(
                args.iter()
                    .filter_map(|a| a.as_str().map(|s| toml::Value::String(s.to_string())))
                    .collect(),
            );
            out.push((format!("{prefix}.args"), toml_arr.to_string()));
        }
        if let Some(url) = obj.get("url").and_then(|v| v.as_str()) {
            out.push((
                format!("{prefix}.url"),
                toml::Value::String(url.to_string()).to_string(),
            ));
        }
        if let Some(env_map) = obj.get("env").and_then(|v| v.as_object()) {
            for (ek, ev) in env_map {
                if let Some(s) = ev.as_str() {
                    let ek_seg = format_toml_key_segment(ek);
                    out.push((
                        format!("{prefix}.env.{ek_seg}"),
                        toml::Value::String(s.to_string()).to_string(),
                    ));
                }
            }
        }
        if let Some(headers_map) = obj.get("headers").and_then(|v| v.as_object()) {
            for (hk, hv) in headers_map {
                if let Some(s) = hv.as_str() {
                    let hk_seg = format_toml_key_segment(hk);
                    out.push((
                        format!("{prefix}.http_headers.{hk_seg}"),
                        toml::Value::String(s.to_string()).to_string(),
                    ));
                }
            }
        }
        if let Some(timeout_sec) = obj.get("tool_timeout_sec").and_then(|v| v.as_u64()) {
            out.push((
                format!("{prefix}.tool_timeout_sec"),
                toml::Value::Integer(timeout_sec as i64).to_string(),
            ));
        } else if name == "zeroflow-ui" || name == "zeroflow-core" {
            out.push((
                format!("{prefix}.tool_timeout_sec"),
                toml::Value::Integer(3600).to_string(),
            ));
        }
    }
    out
}

fn format_toml_key_segment(raw: &str) -> String {
    if !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        raw.to_string()
    } else {
        toml::Value::String(raw.to_string()).to_string()
    }
}

/// 跨平台扫描本机 `codex` CLI：自定义路径 > 环境变量 > PATH > 标准安装目录。
pub fn resolve_codex_binary(override_path: Option<&str>) -> Option<String> {
    if let Some(custom) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        if Path::new(custom).is_file() {
            return Some(custom.to_string());
        }
    }
    for env_key in ["CODEX_CLI_PATH", "ZEROFLOW_CODEX_BIN"] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && Path::new(trimmed).is_file() {
                return Some(trimmed.to_string());
            }
        }
    }
    if let Some(in_path) = find_binary("codex") {
        return Some(in_path);
    }

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);

    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let p = local_app
                .join("Programs")
                .join("OpenAI")
                .join("Codex")
                .join("bin")
                .join("codex.exe");
            if p.is_file() {
                return Some(p.display().to_string());
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            let p = appdata.join("npm").join("codex.cmd");
            if p.is_file() {
                return Some(p.display().to_string());
            }
        }
    }

    if let Some(ref h) = home {
        let exe_name = if cfg!(windows) { "codex.exe" } else { "codex" };
        let local_bin = h.join(".local").join("bin").join(exe_name);
        if local_bin.is_file() {
            return Some(local_bin.display().to_string());
        }
        let pkg_root = h.join(".codex").join("packages").join("standalone").join("releases");
        if let Ok(entries) = std::fs::read_dir(&pkg_root) {
            let mut vers: Vec<(String, PathBuf)> = Vec::new();
            for entry in entries.flatten() {
                let p = entry.path().join("bin").join(exe_name);
                if p.is_file() {
                    vers.push((entry.file_name().to_string_lossy().to_string(), p));
                }
            }
            vers.sort_by(|a, b| b.0.cmp(&a.0));
            if let Some((_, best)) = vers.into_iter().next() {
                return Some(best.display().to_string());
            }
        }
    }

    #[cfg(not(windows))]
    for p in ["/usr/local/bin/codex", "/opt/homebrew/bin/codex"] {
        if Path::new(p).is_file() {
            return Some(p.to_string());
        }
    }

    None
}

fn find_binary(name: &str) -> Option<String> {
    #[cfg(windows)]
    let out = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("where.exe")
            .arg(name)
            .creation_flags(0x0800_0000)
            .output()
            .ok()?
    };
    #[cfg(not(windows))]
    let out = std::process::Command::new("which").arg(name).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty() && Path::new(s).is_file())
}

fn read_version(bin: &str, env: &[EnvPair]) -> Option<String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("--version");
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub struct CodexRuntimePlugin {
    server: AdapterServer<CodexRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for CodexRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "codex")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, CodexRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

fn build_codex_user_inputs(prompt: &str, attachments: &[AttachmentItem]) -> Vec<Value> {
    let mut items = vec![json!({ "type": "text", "text": prompt })];
    for att in attachments {
        if att.is_image && Path::new(&att.path).is_file() {
            items.push(json!({
                "type": "localImage",
                "path": att.path,
            }));
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_mcp_json_into_codex_toml_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let mcp_path = dir.path().join("mcp.json");
        std::fs::write(
            &mcp_path,
            serde_json::json!({
                "mcpServers": {
                    "zeroflow-ui": {
                        "command": "zf",
                        "args": ["ui-mcp"],
                        "env": {
                            "ZF_SOCKET": "\\\\.\\pipe\\zf-test"
                        }
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let overrides = build_codex_mcp_overrides(&mcp_path);
        assert!(overrides
            .iter()
            .any(|(k, v)| k == "mcp_servers.zeroflow-ui.command" && v == "\"zf\""));
        assert!(overrides
            .iter()
            .any(|(k, v)| k == "mcp_servers.zeroflow-ui.args" && v == "[\"ui-mcp\"]"));
        assert!(overrides
            .iter()
            .any(|(k, _)| k == "mcp_servers.zeroflow-ui.env.ZF_SOCKET"));
    }

    #[test]
    fn builds_local_image_inputs_for_codex_turns() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("ui.png");
        let doc = dir.path().join("config.json");
        std::fs::write(&img, [0x89u8, 0x50, 0x4E, 0x47]).unwrap();
        std::fs::write(&doc, b"{}").unwrap();

        let items = build_codex_user_inputs(
            "分析界面和配置",
            &[
                AttachmentItem {
                    name: "ui.png".into(),
                    mime: "image/png".into(),
                    path: img.display().to_string(),
                    size_bytes: 4,
                    is_image: true,
                },
                AttachmentItem {
                    name: "config.json".into(),
                    mime: "application/json".into(),
                    path: doc.display().to_string(),
                    size_bytes: 2,
                    is_image: false,
                },
            ],
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["type"], "text");
        assert_eq!(items[1]["type"], "localImage");
        assert_eq!(items[1]["path"], img.display().to_string());
    }

    #[test]
    fn parses_codex_slash_actions_and_rewrites_skills() {
        assert_eq!(
            parse_codex_slash_action("/compact", false),
            CodexSlashAction::Compact
        );
        assert_eq!(
            parse_codex_slash_action("/review", false),
            CodexSlashAction::Review { instructions: None }
        );
        assert_eq!(
            parse_codex_slash_action("/review focus on error handling", false),
            CodexSlashAction::Review {
                instructions: Some("focus on error handling".into())
            }
        );
        assert_eq!(
            parse_codex_slash_action("/compact", true),
            CodexSlashAction::NormalTurn
        );
        assert_eq!(
            rewrite_codex_skill_tokens("请用 /skill:sp-tdd 和 /skill:documents:documents 检查 /src/a.rs"),
            "请用 $sp-tdd 和 $documents:documents 检查 /src/a.rs"
        );
    }

    #[test]
    fn parses_codex_skills_list_response() {
        let resp = json!({
            "id": 2,
            "result": {
                "data": [{
                    "cwd": "/repo",
                    "skills": [
                        {
                            "name": "documents:documents",
                            "description": "Full desc",
                            "scope": "user",
                            "enabled": true,
                            "interface": { "shortDescription": "Short desc" }
                        },
                        {
                            "name": "disabled-skill",
                            "description": "Hidden",
                            "enabled": false
                        }
                    ]
                }]
            }
        });
        let parsed = parse_codex_skills_list(&resp);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "documents:documents");
        assert_eq!(parsed[0].description.as_deref(), Some("Short desc"));
        assert_eq!(parsed[0].kind, "skill");
        assert_eq!(parsed[0].source.as_deref(), Some("user"));
    }
}

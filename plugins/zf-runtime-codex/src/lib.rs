//! Codex App Server Runtime 适配器（`codex app-server` v2 JSON-RPC 2.0 over stdio）。

use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::Mutex;
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, ExecRequest, ModelDescriptor, RuntimeCapability, RuntimeInfo, TokenUsage,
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

#[zpf_sdk::async_trait]
impl AgentSessionResource for CodexSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let mut cmd = Command::new(&self.binary);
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
        *self.stdin.lock().await = stdin;
        *self.child.lock().await = Some(child);

        let Some(stdout) = stdout else {
            let _ = out
                .send(&AgentEvent::Failed("codex app-server stdout 不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };

        // 1. initialize -> thread/start 或 thread/resume
        let init_id = self.alloc_id();
        if let Err(e) = self
            .send_rpc(&json!({
                "jsonrpc": "2.0",
                "id": init_id,
                "method": "initialize",
                "params": { "clientInfo": { "name": "zeroflow", "version": env!("CARGO_PKG_VERSION") } }
            }))
            .await
        {
            let _ = out.send(&AgentEvent::Failed(e)).await;
            let _ = out.end();
            return Ok(());
        }

        let thread_req_id = self.alloc_id();
        let thread_rpc = if let Some(rsid) = &self.req.resume_session_id {
            json!({
                "jsonrpc": "2.0",
                "id": thread_req_id,
                "method": "thread/resume",
                "params": { "threadId": rsid, "cwd": self.req.cwd }
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": thread_req_id,
                "method": "thread/start",
                "params": {
                    "cwd": self.req.cwd,
                    "model": self.req.model,
                    "approvalPolicy": "on-request",
                    "developerInstructions": self.req.system_prompt
                }
            })
        };
        let _ = self.send_rpc(&thread_rpc).await;

        let mut lines = BufReader::new(stdout).lines();
        let mut turn_started = false;
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };

            // 处理 thread/start 或 thread/resume 应答并立即发起 turn/start
            if msg.get("id").and_then(|v| v.as_u64()) == Some(thread_req_id) && !turn_started {
                if let Some(tid) = msg
                    .pointer("/result/thread/id")
                    .or_else(|| msg.pointer("/result/threadId"))
                    .and_then(|v| v.as_str())
                {
                    *self.thread_id.lock().await = Some(tid.to_string());
                    let _ = out.send(&AgentEvent::SessionBound(tid.to_string())).await;
                    let turn_id = self.alloc_id();
                    let _ = self
                        .send_rpc(&json!({
                            "jsonrpc": "2.0",
                            "id": turn_id,
                            "method": "turn/start",
                            "params": {
                                "threadId": tid,
                                "input": [{ "type": "text", "text": self.req.prompt }]
                            }
                        }))
                        .await;
                    turn_started = true;
                }
                continue;
            }

            let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            match method {
                "item/agentMessage/delta" => {
                    if let Some(d) = params.get("delta").and_then(|v| v.as_str()) {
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
                    if kind != "agentMessage" && kind != "reasoning" {
                        let _ = out
                            .send(&AgentEvent::ToolStarted((cid, kind.to_string())))
                            .await;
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
                    if kind != "agentMessage" && kind != "reasoning" {
                        let _ = out
                            .send(&AgentEvent::ToolFinished((cid, false, "done".into())))
                            .await;
                    }
                }
                "thread/tokenUsage/updated" => {
                    let in_t = params
                        .pointer("/tokenUsage/last/inputTokens")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let out_t = params
                        .pointer("/tokenUsage/last/outputTokens")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let _ = out
                        .send(&AgentEvent::Usage(TokenUsage {
                            input_tokens: in_t,
                            output_tokens: out_t,
                            cache_read_tokens: 0,
                        }))
                        .await;
                }
                // 截获 Codex 原生 requestApproval：桥接告警并拒绝绕过 ZeroFlow 审批中心的直接交互
                m if m.ends_with("requestApproval") => {
                    let _ = out
                        .send(&AgentEvent::Warning(
                            "拦截 Codex 原生审批请求，请改用 `zf permission request` 或 `zf ask` 上报审批中心"
                                .into(),
                        ))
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
                    let _ = out.send(&AgentEvent::Completed(None)).await;
                    break;
                }
                _ => {}
            }
        }

        if let Some(mut c) = self.child.lock().await.take() {
            let _ = c.kill().await;
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(&self, message: String) -> Result<WitResult<(), String>> {
        let Some(tid) = self.thread_id.lock().await.clone() else {
            return Ok(WitResult::Err("Codex 尚未绑定 threadId".into()));
        };
        let id = self.alloc_id();
        match self
            .send_rpc(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "turn/steer",
                "params": {
                    "threadId": tid,
                    "input": [{ "type": "text", "text": message }]
                }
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
            let _ = self
                .send_rpc(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "turn/interrupt",
                    "params": { "threadId": tid }
                }))
                .await;
        }
        if let Some(mut c) = self.child.lock().await.take() {
            let _ = c.kill().await;
        }
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        if let Some(mut c) = self.child.lock().await.take() {
            let _ = c.kill().await;
        }
    }
}

struct CodexRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for CodexRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        let bin = find_binary("codex");
        let ver = bin.as_deref().and_then(read_version);
        Ok(RuntimeInfo {
            id: "codex".into(),
            display_name: "OpenAI Codex CLI".into(),
            cli_version: ver,
            authenticated: bin.is_some(),
            status_message: if bin.is_some() {
                Some("本机检测到 codex CLI".into())
            } else {
                Some("未检测到 codex CLI".into())
            },
            capabilities: RuntimeCapability {
                supports_resume: true,
                supports_tool_blacklist: true,
                supports_hooks: true,
                supports_mcp: true,
            },
            models: vec![
                ModelDescriptor {
                    id: "gpt-5.3-codex".into(),
                    display_name: "GPT-5.3 Codex".into(),
                    context_window: 256_000,
                },
                ModelDescriptor {
                    id: "gpt-5.2-codex".into(),
                    display_name: "GPT-5.2 Codex".into(),
                    context_window: 256_000,
                },
            ],
        })
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = find_binary("codex") else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `codex` CLI".into()));
        };
        let session = AgentSession::local(CodexSession {
            req,
            binary,
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
        });
        Ok(WitResult::Ok(session))
    }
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
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_version(bin: &str) -> Option<String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("--version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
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

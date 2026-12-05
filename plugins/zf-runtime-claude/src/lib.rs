//! Claude Code CLI Runtime 适配器（`claude -p --output-format stream-json --verbose`）。
//! 强制禁用原生 `Agent` / `Task` / `AskUserQuestion` 工具，封闭交互 stdin，并挂载 ZeroFlow MCP 与 Hooks。

use std::process::Stdio;
use std::sync::Arc;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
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

struct ClaudeSession {
    req: ExecRequest,
    binary: String,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for ClaudeSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args([
                "-p",
                &self.req.prompt,
                "--output-format",
                "stream-json",
                "--verbose",
                "--model",
                &self.req.model,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        if !self.req.system_prompt.trim().is_empty() {
            cmd.args(["--append-system-prompt", &self.req.system_prompt]);
        }
        if let Some(mcp) = &self.req.mcp_config_path {
            cmd.args(["--mcp-config", mcp]);
        }
        if let Some(hooks) = &self.req.hooks_config_path {
            cmd.args(["--settings", hooks]);
        }
        if let Some(rsid) = &self.req.resume_session_id {
            cmd.args(["--resume", rsid]);
        }

        // 三层禁权第一层：强制禁用原生 subagent 与 ask 工具
        let mut disallowed = vec![
            "Agent".to_string(),
            "Task".to_string(),
            "AskUserQuestion".to_string(),
        ];
        for t in &self.req.disallowed_tools {
            if !disallowed.iter().any(|d| d == t) {
                disallowed.push(t.clone());
            }
        }
        cmd.args(["--disallowedTools", &disallowed.join(",")]);

        for kv in &self.req.env {
            cmd.env(&kv.key, &kv.value);
        }

        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut spawned = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `claude` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        let Some(stdout) = spawned.stdout.take() else {
            let _ = out
                .send(&AgentEvent::Failed("claude stdout 管道不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };
        *self.child.lock().await = Some(spawned);

        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if let Some(sid) = v.get("session_id").and_then(|s| s.as_str()) {
                    let _ = out.send(&AgentEvent::SessionBound(sid.to_string())).await;
                }
                if let Some(msg) = v.get("message") {
                    if let Some(arr) = msg.get("content").and_then(|c| c.as_array()) {
                        for block in arr {
                            match block.get("type").and_then(|t| t.as_str()) {
                                Some("text") => {
                                    if let Some(txt) = block.get("text").and_then(|t| t.as_str()) {
                                        let _ =
                                            out.send(&AgentEvent::TextDelta(txt.to_string())).await;
                                    }
                                }
                                Some("thinking") => {
                                    if let Some(th) =
                                        block.get("thinking").and_then(|t| t.as_str())
                                    {
                                        let _ = out
                                            .send(&AgentEvent::ThinkingDelta(th.to_string()))
                                            .await;
                                    }
                                }
                                Some("tool_use") => {
                                    let cid = block
                                        .get("id")
                                        .and_then(|s| s.as_str())
                                        .unwrap_or("tool")
                                        .to_string();
                                    let name = block
                                        .get("name")
                                        .and_then(|s| s.as_str())
                                        .unwrap_or("unknown");
                                    let input = block
                                        .get("input")
                                        .map(|i| i.to_string())
                                        .unwrap_or_else(|| "{}".into());
                                    let _ = out
                                        .send(&AgentEvent::ToolStarted((
                                            cid,
                                            format!("{name}:{input}"),
                                        )))
                                        .await;
                                }
                                _ => {}
                            }
                        }
                    }
                }
                if v.get("type").and_then(|t| t.as_str()) == Some("result") {
                    if let Some(u) = v.get("usage") {
                        let _ = out
                            .send(&AgentEvent::Usage(TokenUsage {
                                input_tokens: u
                                    .get("input_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                                output_tokens: u
                                    .get("output_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                                cache_read_tokens: u
                                    .get("cache_read_input_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                            }))
                            .await;
                    }
                    let summary = v
                        .get("result")
                        .and_then(|r| r.as_str())
                        .map(ToString::to_string);
                    let _ = out.send(&AgentEvent::Completed(summary)).await;
                }
            }
        }

        if let Some(mut c) = self.child.lock().await.take() {
            let _ = c.wait().await;
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(&self, _message: String) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err(
            "Claude Code 非交互单轮会话请通过 `--resume` 发起下一回合".into(),
        ))
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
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

struct ClaudeRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for ClaudeRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        let bin = find_binary("claude");
        let ver = bin.as_deref().and_then(read_version);
        Ok(RuntimeInfo {
            id: "claude-code".into(),
            display_name: "Claude Code CLI".into(),
            cli_version: ver,
            authenticated: bin.is_some(),
            status_message: if bin.is_some() {
                Some("本机检测到 claude CLI".into())
            } else {
                Some("未检测到 claude CLI".into())
            },
            capabilities: RuntimeCapability {
                supports_resume: true,
                supports_tool_blacklist: true,
                supports_hooks: true,
                supports_mcp: true,
            },
            models: vec![
                ModelDescriptor {
                    id: "claude-sonnet-4-6".into(),
                    display_name: "Claude Sonnet 4.6".into(),
                    context_window: 200_000,
                },
                ModelDescriptor {
                    id: "claude-opus-4-6".into(),
                    display_name: "Claude Opus 4.6".into(),
                    context_window: 200_000,
                },
            ],
        })
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = find_binary("claude") else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `claude` CLI".into()));
        };
        let session = AgentSession::local(ClaudeSession {
            req,
            binary,
            child: Arc::new(Mutex::new(None)),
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

pub struct ClaudeRuntimePlugin {
    server: AdapterServer<ClaudeRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for ClaudeRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "claude-code")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, ClaudeRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

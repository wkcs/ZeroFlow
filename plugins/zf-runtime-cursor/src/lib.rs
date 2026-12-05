//! Cursor Agent CLI Runtime 适配器。

use std::process::Stdio;
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, ExecRequest, ModelDescriptor, RuntimeCapability, RuntimeInfo,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

struct CursorSession {
    req: ExecRequest,
    binary: String,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for CursorSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args([
                "-p",
                &self.req.prompt,
                "--output-format",
                "stream-json",
                "--model",
                &self.req.model,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some(rsid) = &self.req.resume_session_id {
            cmd.args(["--resume", rsid]);
        }
        for kv in &self.req.env {
            cmd.env(&kv.key, &kv.value);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 Cursor Agent 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = out
                .send(&AgentEvent::Failed("cursor stdout 不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };
        *self.child.lock().await = Some(child);

        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                if let Some(sid) = v.get("session_id").and_then(|s| s.as_str()) {
                    let _ = out.send(&AgentEvent::SessionBound(sid.to_string())).await;
                }
                if let Some(txt) = v.get("text").and_then(|s| s.as_str()) {
                    let _ = out.send(&AgentEvent::TextDelta(txt.to_string())).await;
                }
            }
        }
        if let Some(mut c) = self.child.lock().await.take() {
            let _ = c.wait().await;
        }
        let _ = out.send(&AgentEvent::Completed(None)).await;
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(&self, _message: String) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("Cursor 非交互会话请通过 `--resume` 续话".into()))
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

struct CursorRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for CursorRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        let bin = find_binary("cursor-agent").or_else(|| find_binary("cursor"));
        let ver = bin.as_deref().and_then(read_version);
        Ok(RuntimeInfo {
            id: "cursor".into(),
            display_name: "Cursor Agent CLI".into(),
            cli_version: ver,
            authenticated: bin.is_some(),
            status_message: Some(if bin.is_some() { "就绪" } else { "未检测到 cursor-agent CLI" }.into()),
            capabilities: RuntimeCapability {
                supports_resume: true,
                supports_tool_blacklist: false,
                supports_hooks: false,
                supports_mcp: true,
            },
            models: vec![ModelDescriptor {
                id: "cursor/auto".into(),
                display_name: "Cursor Auto".into(),
                context_window: 128_000,
            }],
        })
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = find_binary("cursor-agent").or_else(|| find_binary("cursor")) else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `cursor-agent` 或 `cursor`".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(CursorSession {
            req,
            binary,
            child: Arc::new(Mutex::new(None)),
        })))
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

pub struct CursorRuntimePlugin {
    server: AdapterServer<CursorRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for CursorRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "cursor")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, CursorRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

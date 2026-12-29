//! 测试专用确定性仿真 Runtime (`zf.test.stub`)，仅用于离线集成测试。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TokenUsage,
    TransportMode,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

const STUB_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.stub"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.runtime" = "^2.0"

[[provides]]
interface = "zeroflow.runtime/adapter@2.0.0"
attributes = { runtime = "stub" }
"#;

struct StubSession {
    session_id: String,
    req: ExecRequest,
    interrupted: Arc<AtomicBool>,
    followup_tx: mpsc::UnboundedSender<String>,
    followup_rx: tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<String>>>,
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for StubSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let _ = out
            .send(&AgentEvent::SessionBound(self.session_id.clone()))
            .await;

        for line in self.req.prompt.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("[SIM:FAIL:") {
                if let Some(reason) = rest.strip_suffix(']') {
                    let msg = if reason.trim().is_empty() {
                        "模拟运行时错误（模型不可用）".to_string()
                    } else {
                        reason.trim().to_string()
                    };
                    let _ = out.send(&AgentEvent::Failed(msg)).await;
                    let _ = out.end();
                    return Ok(());
                }
            }
        }

        if self.req.prompt.lines().any(|l| l.trim() == "[SIM:STALL]") {
            while !self.interrupted.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            let _ = out
                .send(&AgentEvent::Failed("会话因用户或编排主动中断而停止".into()))
                .await;
            let _ = out.end();
            return Ok(());
        }

        let _ = out
            .send(&AgentEvent::ThinkingDelta(
                "分析上下文与交付件约束中...".into(),
            ))
            .await;

        let socket = self
            .req
            .env
            .iter()
            .find(|e| e.key == "ZF_SOCKET")
            .map(|e| e.value.clone());
        let token = self
            .req
            .env
            .iter()
            .find(|e| e.key == "ZF_RUN_TOKEN")
            .map(|e| e.value.clone());

        for line in self.req.prompt.lines() {
            let trimmed = line.trim();
            let parsed_cmd: Option<(&str, String, IpcCommand)> =
                if let Some(rest) = trimmed.strip_prefix("[SIM:REGISTER:") {
                    rest.strip_suffix(']').and_then(|inner| {
                        let (art_name, src_path) = inner.split_once(':')?;
                        let args_json = serde_json::json!({
                            "name": art_name,
                            "from_path": src_path
                        })
                        .to_string();
                        Some((
                            "zf_artifact_register",
                            args_json,
                            IpcCommand::ArtifactRegister {
                                name: art_name.to_string(),
                                target_node: None,
                                artifact_type: None,
                                from_path: Some(src_path.to_string()),
                                content: None,
                                from_git: false,
                                metadata: serde_json::json!({}),
                            },
                        ))
                    })
                } else if let Some(rest) = trimmed.strip_prefix("[SIM:REPORT:") {
                    rest.strip_suffix(']').and_then(|inner| {
                        let (output, summary) = inner.split_once(':')?;
                        let args_json = serde_json::json!({
                            "output": output,
                            "summary": summary
                        })
                        .to_string();
                        Some((
                            "zf_node_report",
                            args_json,
                            IpcCommand::NodeReport {
                                output: output.to_string(),
                                summary: summary.to_string(),
                                artifacts: Vec::new(),
                                metadata: serde_json::json!({}),
                                handoff: None,
                            },
                        ))
                    })
                } else if let Some(rest) = trimmed.strip_prefix("[SIM:BLOCK:") {
                    rest.strip_suffix(']').map(|reason| {
                        let args_json = serde_json::json!({ "reason": reason }).to_string();
                        (
                            "zf_node_block",
                            args_json,
                            IpcCommand::NodeBlock {
                                reason: reason.to_string(),
                                metadata: serde_json::json!({}),
                            },
                        )
                    })
                } else if let Some(rest) = trimmed.strip_prefix("[SIM:FLOW_INIT:") {
                    rest.strip_suffix(']').map(|req_txt| {
                        let args_json = serde_json::json!({ "request": req_txt }).to_string();
                        (
                            "zf_flow_init",
                            args_json,
                            IpcCommand::FlowInit {
                                request: req_txt.to_string(),
                                inputs_json: None,
                                summary: None,
                            },
                        )
                    })
                } else if let Some(rest) = trimmed.strip_prefix("[SIM:ARCHIVE:") {
                    rest.strip_suffix(']').map(|sum_txt| {
                        let args_json = serde_json::json!({ "summary": sum_txt }).to_string();
                        (
                            "zf_flow_archive",
                            args_json,
                            IpcCommand::FlowArchive {
                                summary: Some(sum_txt.to_string()),
                                out_path: None,
                            },
                        )
                    })
                } else if let Some(rest) = trimmed.strip_prefix("[SIM:AGENT_SEND:") {
                    rest.strip_suffix(']').and_then(|inner| {
                        let mut parts = inner.splitn(3, ':');
                        let to_raw = parts.next()?.trim();
                        let out_raw = parts.next()?.trim();
                        let msg_raw = parts.next()?.trim();
                        let to_session = if to_raw == "$PARENT" {
                            self.req
                                .env
                                .iter()
                                .find(|e| e.key == "ZF_PARENT_RUN_ID")
                                .map(|e| e.value.clone())
                                .unwrap_or_default()
                        } else {
                            to_raw.to_string()
                        };
                        let output = if out_raw.is_empty() || out_raw == "-" {
                            None
                        } else {
                            Some(out_raw.to_string())
                        };
                        let args_json = serde_json::json!({
                            "to_session": to_session,
                            "output": output,
                            "message": msg_raw,
                        })
                        .to_string();
                        Some((
                            "zf_agent_send",
                            args_json,
                            IpcCommand::AgentSend {
                                to_session,
                                message: msg_raw.to_string(),
                                output,
                                artifacts: Vec::new(),
                                metadata: serde_json::json!({}),
                            },
                        ))
                    })
                } else if let Some(rest) = trimmed.strip_prefix("[SIM:IPC:") {
                    rest.strip_suffix(']').and_then(|raw_json| {
                        let cmd: IpcCommand = serde_json::from_str(raw_json).ok()?;
                        Some(("zf_ipc", raw_json.to_string(), cmd))
                    })
                } else {
                    None
                };

            if let Some((tool_name, args_json, cmd)) = parsed_cmd {
                let call_id = format!("call-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
                let _ = out
                    .send(&AgentEvent::ToolStarted((
                        call_id.clone(),
                        format!("{tool_name}:{args_json}"),
                    )))
                    .await;

                let (is_err, output_text) = match (&socket, &token) {
                    (Some(sock), Some(tok)) => {
                        let env = IpcEnvelope {
                            token: tok.clone(),
                            command: cmd,
                        };
                        match send_ipc_request(sock, &env).await {
                            Ok(IpcResponse::Err { code, message }) => {
                                (true, format!("[{code}] {message}"))
                            }
                            Ok(other) => {
                                (false, serde_json::to_string(&other).unwrap_or_default())
                            }
                            Err(e) => (true, e.to_string()),
                        }
                    }
                    _ => (true, "缺少 ZF_SOCKET 或 ZF_RUN_TOKEN".into()),
                };
                let _ = out
                    .send(&AgentEvent::ToolFinished((call_id, is_err, output_text)))
                    .await;
            }
        }

        let att_suffix = if self.req.attachments.is_empty() {
            String::new()
        } else {
            let names: Vec<String> = self
                .req
                .attachments
                .iter()
                .map(|a| {
                    if a.is_image {
                        format!("image:{}", a.name)
                    } else {
                        format!("file:{}", a.name)
                    }
                })
                .collect();
            format!(" [attachments={}]", names.join(","))
        };
        let reply = format!(
            "StubRuntime({}) 已完成处理：{}{}",
            self.req.model,
            self.req.prompt.lines().next().unwrap_or(""),
            att_suffix
        );
        let _ = out.send(&AgentEvent::TextDelta(reply.clone())).await;

        if let Some(mut rx) = self.followup_rx.lock().await.take() {
            while let Ok(msg) = rx.try_recv() {
                let _ = out
                    .send(&AgentEvent::TextDelta(format!("\n[Followup] 收到补充: {msg}")))
                    .await;
            }
        }

        let _ = out
            .send(&AgentEvent::Usage(TokenUsage {
                input_tokens: 120,
                output_tokens: 48,
                cache_read_tokens: 0,
            }))
            .await;
        let _ = out.send(&AgentEvent::Completed(Some(reply))).await;
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        self.followup_tx
            .send(message)
            .map_err(|e| Error::internal(e.to_string()))?;
        Ok(WitResult::Ok(()))
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.interrupted.store(true, Ordering::SeqCst);
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
    }
}

struct StubRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for StubRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(RuntimeInfo {
            id: "stub".into(),
            display_name: "Test Stub Runtime".into(),
            cli_version: Some("0.1.0".into()),
            binary_path: Some("stub://zf.test.stub".into()),
            online: true,
            authenticated: true,
            account_label: Some("Test Stub".into()),
            status_message: Some("测试桩运行时就绪".into()),
            capabilities: RuntimeCapability {
                transport: TransportMode::NativeStream,
                supports_resume: true,
                supports_followup: true,
                supports_mcp: true,
                supports_tool_policy: true,
                supports_reasoning_effort: false,
                supports_compact: false,
                skill_delivery: SkillDeliveryMode::NativeRoots,
                instructions_each_start: true,
                hooks: HookCapabilities {
                    pre_tool_use: true,
                    post_tool_use: true,
                    session_start: true,
                    pre_compact: true,
                },
            },
            models: vec![ModelDescriptor {
                id: "stub/v1".into(),
                display_name: "Stub v1".into(),
                context_window: 128_000,
                description: Some("离线集成测试桩模型".into()),
                is_default: true,
                default_reasoning_effort: None,
                supported_reasoning_efforts: Vec::new(),
            }],
            slash_commands: Vec::new(),
        })
    }

    async fn probe_commands(
        &self,
        _cwd: Option<String>,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        Ok(Vec::new())
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let session_id = req
            .resume_session_id
            .clone()
            .unwrap_or_else(|| format!("stub:{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        let (tx, rx) = mpsc::unbounded_channel();
        let session = AgentSession::local(StubSession {
            session_id,
            req,
            interrupted: Arc::new(AtomicBool::new(false)),
            followup_tx: tx,
            followup_rx: tokio::sync::Mutex::new(Some(rx)),
        });
        Ok(WitResult::Ok(session))
    }
}

async fn send_ipc_request(
    endpoint: &str,
    env: &IpcEnvelope,
) -> std::result::Result<IpcResponse, String> {
    let mut payload = serde_json::to_vec(env).map_err(|e| e.to_string())?;
    payload.push(b'\n');

    #[cfg(windows)]
    let mut stream = {
        use tokio::net::windows::named_pipe::ClientOptions;
        loop {
            match ClientOptions::new().open(endpoint) {
                Ok(c) => break c,
                Err(e) if e.raw_os_error() == Some(231) => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                Err(e) => return Err(e.to_string()),
            }
        }
    };

    #[cfg(not(windows))]
    let mut stream = tokio::net::UnixStream::connect(endpoint)
        .await
        .map_err(|e| e.to_string())?;

    stream.write_all(&payload).await.map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.map_err(|e| e.to_string())?;
    serde_json::from_str(line.trim()).map_err(|e| e.to_string())
}

pub struct StubRuntimePlugin {
    server: AdapterServer<StubRuntimeImpl>,
}

#[zpf_sdk::async_trait]
impl Plugin for StubRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "stub")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, StubRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

pub static PLUGIN: StaticPlugin = zpf_sdk::static_plugin::<StubRuntimePlugin>(STUB_MANIFEST);

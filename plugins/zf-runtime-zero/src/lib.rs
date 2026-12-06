//! ZeroFlow 内置纯插件确定性 Runtime (`zf.runtime.zero`)，零外部 CLI 依赖。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, ModelDescriptor, RuntimeCapability,
    RuntimeInfo, SlashCommandDescriptor, TokenUsage,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

struct ZeroSession {
    session_id: String,
    req: ExecRequest,
    interrupted: Arc<AtomicBool>,
    followup_tx: mpsc::UnboundedSender<String>,
    followup_rx: tokio::sync::Mutex<Option<mpsc::UnboundedReceiver<String>>>,
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for ZeroSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let _ = out
            .send(&AgentEvent::SessionBound(self.session_id.clone()))
            .await;

        // 供故障测试使用：遇到 [SIM:FAIL:<reason>] 立即模拟运行时异常退出（如模型不可用）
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

        // 供语义看门狗测试使用：遇到 [SIM:STALL] 指令后保持静默直到被中断/释放
        if self.req.prompt.contains("[SIM:STALL]") {
            while !self.interrupted.load(Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            let _ = out
                .send(&AgentEvent::Failed("会话因看门狗或用户中断而停止".into()))
                .await;
            let _ = out.end();
            return Ok(());
        }

        let _ = out
            .send(&AgentEvent::ThinkingDelta(
                "分析上下文与交付件约束中...".into(),
            ))
            .await;

        // 解析仿真指令并通过真实本地 IPC 网关执行（支持 REGISTER / REPORT / FLOW_INIT / ARCHIVE / IPC）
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
                            },
                        ))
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
            "ZeroRuntime({}) 已完成处理：{}{}",
            self.req.model,
            self.req.prompt.lines().next().unwrap_or(""),
            att_suffix
        );
        let _ = out.send(&AgentEvent::TextDelta(reply.clone())).await;

        // 若有续话消息进入，可按序处理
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

struct ZeroRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for ZeroRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(RuntimeInfo {
            id: "zero".into(),
            display_name: "ZeroAgent Builtin Runtime".into(),
            cli_version: Some(env!("CARGO_PKG_VERSION").into()),
            binary_path: Some("builtin://zf.runtime.zero".into()),
            online: true,
            authenticated: true,
            account_label: Some("ZeroPluginFW 内核内置".into()),
            status_message: Some("内置纯插件运行时就绪（零外部依赖）".into()),
            capabilities: RuntimeCapability {
                supports_resume: true,
                supports_tool_blacklist: true,
                supports_hooks: true,
                supports_mcp: true,
                supports_reasoning_effort: false,
                supports_compact: false,
            },
            models: vec![ModelDescriptor {
                id: "zero/deterministic-v1".into(),
                display_name: "Zero Deterministic v1".into(),
                context_window: 128_000,
                description: Some("确定性本地仿真与协议执行引擎".into()),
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
            .unwrap_or_else(|| format!("zero:{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        let (tx, rx) = mpsc::unbounded_channel();
        let session = AgentSession::local(ZeroSession {
            session_id,
            req,
            interrupted: Arc::new(AtomicBool::new(false)),
            followup_tx: tx,
            followup_rx: tokio::sync::Mutex::new(Some(rx)),
        });
        Ok(WitResult::Ok(session))
    }
}

async fn send_ipc_request(endpoint: &str, env: &IpcEnvelope) -> std::result::Result<IpcResponse, String> {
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

pub struct ZeroRuntimePlugin {
    server: AdapterServer<ZeroRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for ZeroRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "zero")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, ZeroRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

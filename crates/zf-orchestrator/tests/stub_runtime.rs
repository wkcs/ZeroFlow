//! 测试专用确定性仿真 Runtime (`zf.test.stub`)，仅用于离线集成测试（已迁移至 `zeroflow:runtime@3.0.0`）。

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use zf_contracts::ipc::{IpcCommand, IpcEnvelope, IpcResponse};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, AuthState, AuthStatus, EnvPair, ForkRequest, ForkResult,
    HookCapabilities, ModelDescriptor, OptionPatch, OptionUpdateOutcome, PermissionEnforcement,
    PermissionModeDescriptor, PermissionReply, QueueDeliveryMode, RewindRequest, RewindResult,
    RewindSupport, RuntimeCapability, RuntimeInfo, SessionHealth, SessionOpenSpec,
    SideQuestionMode, SideQuestionRequest, SideQuestionResult, SkillDeliveryMode,
    SlashCommandDescriptor, SteeringMode, TextChunkEvent, TokenUsage, ToolFinishedEvent,
    ToolStartedEvent, TransportMode, TurnDiffEvent, TurnRequest, TurnTerminalEvent,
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
"zeroflow.runtime" = "^3.2"

[[provides]]
interface = "zeroflow.runtime/adapter@3.2.0"
attributes = { runtime = "stub" }
"#;

struct StubSession {
    session_id: String,
    spec: SessionOpenSpec,
    alive: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    interrupted: Arc<AtomicBool>,
    turn_seq: AtomicU64,
    event_tx: Arc<StdMutex<Option<mpsc::UnboundedSender<AgentEvent>>>>,
    event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    followup_tx: Arc<StdMutex<Option<mpsc::UnboundedSender<String>>>>,
}

impl StubSession {
    fn emit(&self, ev: AgentEvent) {
        if let Some(tx) = self.event_tx.lock().unwrap().as_ref() {
            let _ = tx.send(ev);
        }
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for StubSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let Some(mut rx) = self.event_rx.lock().unwrap().take() else {
            out.accept();
            let _ = out.end();
            return Ok(());
        };
        let is_loopback = out.max_frame_size() == usize::MAX;
        out.accept();
        let pump = async move {
            loop {
                tokio::select! {
                    biased;
                    _ = out.closed() => break,
                    maybe_ev = rx.recv() => {
                        let Some(ev) = maybe_ev else { break; };
                        if out.send(&ev).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = out.end();
        };
        if is_loopback {
            tokio::spawn(pump);
        } else {
            pump.await;
        }
        Ok(())
    }

    async fn start_turn(&self, turn: TurnRequest) -> Result<WitResult<String, String>> {
        if !self.alive.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("StubSession 已关闭".into()));
        }
        let seq = self.turn_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let turn_id = format!("stub-turn-{seq}");
        self.busy.store(true, Ordering::SeqCst);
        self.interrupted.store(false, Ordering::SeqCst);

        let (ftx, mut frx) = mpsc::unbounded_channel();
        *self.followup_tx.lock().unwrap() = Some(ftx);

        let session_id = self.session_id.clone();
        let spec = self.spec.clone();
        let busy = Arc::clone(&self.busy);
        let interrupted = Arc::clone(&self.interrupted);
        let event_tx = Arc::clone(&self.event_tx);
        let followup_tx_slot = Arc::clone(&self.followup_tx);
        let tid = turn_id.clone();

        tokio::spawn(async move {
            let emit = |ev: AgentEvent| {
                if let Some(tx) = event_tx.lock().unwrap().as_ref() {
                    let _ = tx.send(ev);
                }
            };

            emit(AgentEvent::SessionBound(session_id));
            emit(AgentEvent::TurnStarted(tid.clone()));

            for line in turn.prompt.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("[SIM:FAIL:") {
                    if let Some(reason) = rest.strip_suffix(']') {
                        let msg = if reason.trim().is_empty() {
                            "模拟运行时错误（模型不可用）".to_string()
                        } else {
                            reason.trim().to_string()
                        };
                        emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                            turn_id: tid.clone(),
                            summary: None,
                            error: Some(msg),
                            interrupted: false,
                        }));
                        *followup_tx_slot.lock().unwrap() = None;
                        busy.store(false, Ordering::SeqCst);
                        return;
                    }
                }
            }

            if turn.prompt.lines().any(|l| l.trim() == "[SIM:STALL]") {
                while !interrupted.load(Ordering::SeqCst) {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                    turn_id: tid.clone(),
                    summary: None,
                    error: Some("会话因用户或编排主动中断而停止".into()),
                    interrupted: true,
                }));
                *followup_tx_slot.lock().unwrap() = None;
                busy.store(false, Ordering::SeqCst);
                return;
            }

            emit(AgentEvent::ThinkingDelta(TextChunkEvent {
                turn_id: tid.clone(),
                subagent_id: None,
                delta: "分析上下文与交付件约束中...".into(),
            }));

            let socket = spec
                .env
                .iter()
                .find(|e| e.key == "ZF_SOCKET")
                .map(|e| e.value.clone());
            let token = spec
                .env
                .iter()
                .find(|e| e.key == "ZF_RUN_TOKEN")
                .map(|e| e.value.clone());

            for line in turn.prompt.lines() {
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
                                spec.env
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
                    let call_id =
                        format!("call-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]);
                    emit(AgentEvent::ToolStarted(ToolStartedEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        call_id: call_id.clone(),
                        spec_json: format!("{tool_name}:{args_json}"),
                    }));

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
                    emit(AgentEvent::ToolFinished(ToolFinishedEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        call_id,
                        is_error: is_err,
                        output: output_text,
                    }));
                }
            }

            let att_suffix = if turn.attachments.is_empty() {
                String::new()
            } else {
                let names: Vec<String> = turn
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
            let model_str = turn
                .model_override
                .as_deref()
                .unwrap_or(&spec.model);
            let reply = format!(
                "StubRuntime({}) 已完成处理：{}{}",
                model_str,
                turn.prompt.lines().next().unwrap_or(""),
                att_suffix
            );
            emit(AgentEvent::TextDelta(TextChunkEvent {
                turn_id: tid.clone(),
                subagent_id: None,
                delta: reply.clone(),
            }));

            while let Ok(msg) = frx.try_recv() {
                emit(AgentEvent::TextDelta(TextChunkEvent {
                    turn_id: tid.clone(),
                    subagent_id: None,
                    delta: format!("\n[Followup] 收到补充: {msg}"),
                }));
            }

            emit(AgentEvent::Usage(TokenUsage {
                input_tokens: 120,
                output_tokens: 48,
                cache_read_tokens: 0,
            }));
            emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                turn_id: tid,
                summary: Some(reply),
                error: None,
                interrupted: false,
            }));
            *followup_tx_slot.lock().unwrap() = None;
            busy.store(false, Ordering::SeqCst);
        });

        Ok(WitResult::Ok(turn_id))
    }

    async fn steer_turn(
        &self,
        _turn_id: String,
        message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        if let Some(tx) = self.followup_tx.lock().unwrap().as_ref() {
            let _ = tx.send(message);
            Ok(WitResult::Ok(()))
        } else {
            Ok(WitResult::Err("当前无运行中回合".into()))
        }
    }

    async fn interrupt_turn(
        &self,
        _turn_id: String,
        _force: bool,
    ) -> Result<WitResult<(), String>> {
        self.interrupted.store(true, Ordering::SeqCst);
        Ok(WitResult::Ok(()))
    }

    async fn respond_permission(
        &self,
        _request_id: String,
        _reply: PermissionReply,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn respond_user_input(
        &self,
        _request_id: String,
        _answers_json: String,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn update_options(
        &self,
        _patch: OptionPatch,
    ) -> Result<WitResult<OptionUpdateOutcome, String>> {
        Ok(WitResult::Ok(OptionUpdateOutcome::AppliedLive))
    }

    async fn compact(&self, _instructions: Option<String>) -> Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn stop_subagent(&self, _subagent_id: String) -> Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn fork(&self, _req: ForkRequest) -> Result<WitResult<ForkResult, String>> {
        Ok(WitResult::Err("StubSession 当前不支持原生分叉".into()))
    }

    async fn rewind(&self, _req: RewindRequest) -> Result<WitResult<RewindResult, String>> {
        Ok(WitResult::Err("StubSession 当前不支持原生回退".into()))
    }

    async fn enqueue_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("StubSession 当前不支持原生跟进队列".into()))
    }

    async fn configure_queue(
        &self,
        _steering_mode: Option<QueueDeliveryMode>,
        _followup_mode: Option<QueueDeliveryMode>,
        _clear: bool,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("StubSession 当前不支持队列策略配置".into()))
    }

    async fn set_auto_compaction(&self, _enabled: bool) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("StubSession 当前不支持自动压缩开关".into()))
    }

    async fn ask_side_question(
        &self,
        _req: SideQuestionRequest,
    ) -> Result<WitResult<SideQuestionResult, String>> {
        Ok(WitResult::Err("StubSession 当前不支持支线问答".into()))
    }

    async fn get_session_diff(&self) -> Result<WitResult<Option<TurnDiffEvent>, String>> {
        Ok(WitResult::Err("StubSession 当前不支持会话 Diff".into()))
    }

    async fn health_check(&self) -> Result<SessionHealth> {
        Ok(SessionHealth {
            alive: self.alive.load(Ordering::SeqCst),
            busy: self.busy.load(Ordering::SeqCst),
            has_active_background_work: false,
            pending_permission_count: 0,
        })
    }

    async fn close(&self) -> Result<WitResult<(), String>> {
        self.alive.store(false, Ordering::SeqCst);
        self.interrupted.store(true, Ordering::SeqCst);
        self.emit(AgentEvent::SessionEnded(None));
        let _ = self.event_tx.lock().unwrap().take();
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.alive.store(false, Ordering::SeqCst);
        self.interrupted.store(true, Ordering::SeqCst);
        let _ = self.event_tx.lock().unwrap().take();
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
            auth: AuthStatus {
                state: AuthState::Authenticated,
                account_label: Some("Test Stub".into()),
                auth_method: None,
                login_hint: None,
            },
            status_message: Some("测试桩运行时就绪".into()),
            capabilities: RuntimeCapability {
                transport: TransportMode::NativeStream,
                supports_resume: true,
                supports_fork: false,
                supports_followup: true,
                steering: SteeringMode::InjectLive,
                supports_mcp: true,
                supports_tool_policy: true,
                supports_reasoning_effort: false,
                supports_compact: false,
                supports_compact_instructions: false,
                supports_context_usage: false,
                supports_orthogonal_plan: false,
                supports_native_subagents: false,
                supports_stop_subagent: false,
                supports_live_option_update: true,
                supports_live_permission_callback: false,
                supports_user_input_callback: false,
                skill_delivery: SkillDeliveryMode::NativeRoots,
                instructions_each_start: true,
                hooks: HookCapabilities {
                    pre_tool_use: true,
                    post_tool_use: true,
                    session_start: true,
                    pre_compact: true,
                },
                rewind: RewindSupport::None,
                supports_staged_rewind: false,
                side_question: SideQuestionMode::None,
                supports_turn_diff: false,
                supports_auto_compaction_toggle: false,
                supports_native_followup_queue: false,
                supports_queue_mode: false,
            },
            permission_modes: vec![
                PermissionModeDescriptor {
                    id: "default".into(),
                    label: "Default".into(),
                    description: None,
                    rank: 1,
                    is_plan: false,
                    enforcement: PermissionEnforcement::Native,
                    requires_restart: false,
                },
                PermissionModeDescriptor {
                    id: "acceptEdits".into(),
                    label: "Accept Edits".into(),
                    description: None,
                    rank: 2,
                    is_plan: false,
                    enforcement: PermissionEnforcement::Native,
                    requires_restart: false,
                },
            ],
            default_permission_mode: Some("default".into()),
            models: vec![ModelDescriptor {
                id: "stub/v1".into(),
                display_name: "Stub v1".into(),
                context_window: 128_000,
                description: Some("离线集成测试桩模型".into()),
                is_default: true,
                default_reasoning_effort: None,
                supported_reasoning_efforts: Vec::new(),
                options: Vec::new(),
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

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let session_id = spec
            .resume_session_id
            .clone()
            .unwrap_or_else(|| format!("stub:{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let session = AgentSession::local(StubSession {
            session_id,
            spec,
            alive: Arc::new(AtomicBool::new(true)),
            busy: Arc::new(AtomicBool::new(false)),
            interrupted: Arc::new(AtomicBool::new(false)),
            turn_seq: AtomicU64::new(0),
            event_tx: Arc::new(StdMutex::new(Some(event_tx))),
            event_rx: StdMutex::new(Some(event_rx)),
            followup_tx: Arc::new(StdMutex::new(None)),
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

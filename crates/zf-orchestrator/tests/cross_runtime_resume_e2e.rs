//! 跨运行时会话恢复与原生失败降级端到端集成测试（双 Stub 运行时）。
//!
//! 内置两个可观测的离线静态 ZPF 运行时插件（`stub-a` 与 `stub-b`），
//! 在每次 `execute` 时记录完整的 `ExecRequest` 与 `stage_dir/handoff-transcript.md` 状态，
//! 并按测试脚本确定性模拟成功、零副作用失败、带工具副作用后失败等场景。

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::mpsc;
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, AuthState, AuthStatus, CheckpointRef, EnvPair, ForkRequest,
    ForkResult, HookCapabilities, ModelDescriptor, OptionPatch, OptionUpdateOutcome,
    PermissionEnforcement, PermissionModeDescriptor, PermissionReply, QueueDeliveryMode,
    RewindRequest, RewindResult, RewindSupport, RuntimeCapability, RuntimeInfo, SessionHealth,
    SessionOpenSpec, SideQuestionMode, SideQuestionRequest, SideQuestionResult, SkillDeliveryMode,
    SlashCommandDescriptor, SteeringMode, TextChunkEvent, TokenUsage, ToolFinishedEvent,
    ToolStartedEvent, TransportMode, TurnDiffEvent, TurnRequest, TurnTerminalEvent,
};
use zf_engine::{EngineIpcHandler, WorkflowEngine};
use zf_host::{default_socket_endpoint, start_ipc_server, RunTokenSigner, ZeroFlowZpfHost};
use zf_orchestrator::session_handoff::is_runtime_switch_item;
use zf_orchestrator::{HandoffStrategy, OrchestratorService};
use zf_store::Store;
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

const STUB_A_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.stub-a"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.runtime" = "^3.2"

[[provides]]
interface = "zeroflow.runtime/adapter@3.2.0"
attributes = { runtime = "stub-a" }
"#;

const STUB_B_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.stub-b"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.runtime" = "^3.2"

[[provides]]
interface = "zeroflow.runtime/adapter@3.2.0"
attributes = { runtime = "stub-b" }
"#;

const STUB_C_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.stub-c"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.runtime" = "^3.2"

[[provides]]
interface = "zeroflow.runtime/adapter@3.2.0"
attributes = { runtime = "stub-c" }
"#;

/// 单次运行时调用的可观测记录。
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct RecordedCall {
    runtime_id: String,
    resume_session_id: Option<String>,
    model: String,
    reasoning_effort: Option<String>,
    prompt: String,
    system_prompt: String,
    handoff_file_exists: bool,
    allow_shell: bool,
    allow_file_write: bool,
    mcp_server_ids: Vec<String>,
    mcp_ui_args: Vec<String>,
    disallowed_tools: Vec<String>,
    zf_bin_path: String,
    skill_roots_count: usize,
    env_map: HashMap<String, String>,
}

/// 单个 Stub 运行时的确定性行为脚本。
#[derive(Debug, Clone)]
enum StubAction {
    /// 正常完成并绑定指定会话 ID。
    Succeed {
        session_id: String,
        reply: String,
    },
    /// 正常完成并绑定指定会话 ID，同时发射可选工具调用与自定义 `input_tokens`。
    SucceedWithTools {
        session_id: String,
        reply: String,
        input_tokens: u64,
        tools: Vec<(String, String, bool, String)>,
    },
    /// 零工具调用、零文本输出直接失败。
    FailZeroSideEffect {
        error: String,
    },
    /// 仅当收到指定 `resume_session_id` 时零副作用失败，否则正常返回。
    FailOnResumeZeroSideEffect {
        expected_resume_id: String,
        error: String,
        fallback_session_id: String,
        fallback_reply: String,
    },
    /// 先发射工具调用（`ToolStarted` + `ToolFinished`）产生副作用后再失败。
    FailAfterToolSideEffect {
        session_id: String,
        tool_name: String,
        tool_output: String,
        error: String,
    },
    /// 静默断开事件流（可选发射部分文本后直接 EOF，不发送 `TurnCompleted`/`TurnFailed`/`SessionEnded`）。
    SilentEof {
        session_id: String,
        partial_reply: Option<String>,
    },
}

#[derive(Default)]
struct StubHarnessState {
    calls: Vec<RecordedCall>,
    scripts: HashMap<String, VecDeque<StubAction>>,
}

fn harness() -> &'static Mutex<StubHarnessState> {
    static INSTANCE: OnceLock<Mutex<StubHarnessState>> = OnceLock::new();
    INSTANCE.get_or_init(|| Mutex::new(StubHarnessState::default()))
}

/// 串行化本测试文件中的用例，避免全局 Stub 状态在并发测试间串扰。
fn test_serial_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn reset_harness() {
    let mut guard = harness().lock().unwrap_or_else(|e| e.into_inner());
    guard.calls.clear();
    guard.scripts.clear();
}

fn push_action(runtime_id: &str, action: StubAction) {
    let mut guard = harness().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .scripts
        .entry(runtime_id.to_string())
        .or_default()
        .push_back(action);
}

fn recorded_calls() -> Vec<RecordedCall> {
    harness()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .calls
        .clone()
}

fn pop_action(runtime_id: &str) -> Option<StubAction> {
    harness()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .scripts
        .get_mut(runtime_id)
        .and_then(|q| q.pop_front())
}

fn record_call(
    runtime_id: &str,
    spec: &SessionOpenSpec,
    effective_resume_sid: Option<String>,
    turn: &TurnRequest,
) {
    // 必须在回合执行期间检查 stage_dir，因为结束后 PreparedExecEnv::drop 会清理目录
    let handoff_file_exists = spec
        .env
        .iter()
        .find(|e| e.key == "ZF_STAGE_DIR")
        .map(|e| PathBuf::from(&e.value).join("handoff-transcript.md").exists())
        .unwrap_or(false);

    let mut guard = harness().lock().unwrap_or_else(|e| e.into_inner());
    guard.calls.push(RecordedCall {
        runtime_id: runtime_id.to_string(),
        resume_session_id: effective_resume_sid,
        model: turn
            .model_override
            .clone()
            .unwrap_or_else(|| spec.model.clone()),
        reasoning_effort: turn
            .reasoning_effort_override
            .clone()
            .or_else(|| spec.reasoning_effort.clone()),
        prompt: turn.prompt.clone(),
        system_prompt: spec.system_prompt.clone(),
        handoff_file_exists,
        allow_shell: spec.tool_policy.allow_shell,
        allow_file_write: spec.tool_policy.allow_file_write,
        mcp_server_ids: spec.mcp_servers.iter().map(|m| m.id.clone()).collect(),
        mcp_ui_args: spec
            .mcp_servers
            .iter()
            .find(|m| m.id == zf_contracts::CORE_UI_MCP_ID)
            .map(|m| m.args.clone())
            .unwrap_or_default(),
        disallowed_tools: spec.tool_policy.disallowed_tools.clone(),
        zf_bin_path: spec.tool_policy.zf_bin_path.clone(),
        skill_roots_count: spec.skill_roots.len(),
        env_map: spec
            .env
            .iter()
            .map(|kv| (kv.key.clone(), kv.value.clone()))
            .collect(),
    });
}

struct RecordingStubSession {
    runtime_id: String,
    spec: SessionOpenSpec,
    alive: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    turn_seq: AtomicU64,
    bound_session_id: Arc<Mutex<Option<String>>>,
    event_tx: Arc<Mutex<Option<mpsc::UnboundedSender<AgentEvent>>>>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    followup_tx: mpsc::UnboundedSender<String>,
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for RecordingStubSession {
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
            return Ok(WitResult::Err("RecordingStubSession 已关闭".into()));
        }
        let seq = self.turn_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let turn_id = format!("{}-turn-{seq}", self.runtime_id);
        self.busy.store(true, Ordering::SeqCst);

        let effective_resume_sid = if seq == 1 {
            self.spec.resume_session_id.clone()
        } else {
            self.bound_session_id
                .lock()
                .unwrap()
                .clone()
                .or_else(|| self.spec.resume_session_id.clone())
        };
        record_call(&self.runtime_id, &self.spec, effective_resume_sid.clone(), &turn);

        let action = pop_action(&self.runtime_id).unwrap_or_else(|| {
            let sid = effective_resume_sid
                .clone()
                .unwrap_or_else(|| format!("{}-sess-auto", self.runtime_id));
            StubAction::Succeed {
                session_id: sid,
                reply: format!("[{}] 默认完成响应", self.runtime_id),
            }
        });

        let runtime_id = self.runtime_id.clone();
        let bound_slot = Arc::clone(&self.bound_session_id);
        let busy = Arc::clone(&self.busy);
        let event_tx = Arc::clone(&self.event_tx);
        let tid = turn_id.clone();

        tokio::spawn(async move {
            let emit = |ev: AgentEvent| {
                if let Some(tx) = event_tx.lock().unwrap().as_ref() {
                    let _ = tx.send(ev);
                }
            };
            emit(AgentEvent::TurnStarted(tid.clone()));
            match action {
                StubAction::Succeed { session_id, reply } => {
                    *bound_slot.lock().unwrap() = Some(session_id.clone());
                    emit(AgentEvent::SessionBound(session_id));
                    emit(AgentEvent::CheckpointRecorded(CheckpointRef {
                        checkpoint_id: format!("cp-{runtime_id}-{tid}"),
                        turn_id: tid.clone(),
                        user_message_id: None,
                        fingerprint: None,
                        occurrence: None,
                        includes_files: false,
                    }));
                    emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        delta: reply.clone(),
                    }));
                    emit(AgentEvent::Usage(TokenUsage {
                        input_tokens: 100,
                        output_tokens: 40,
                        cache_read_tokens: 0,
                    }));
                    emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                        turn_id: tid,
                        summary: Some(reply),
                        error: None,
                        interrupted: false,
                    }));
                }
                StubAction::SucceedWithTools {
                    session_id,
                    reply,
                    input_tokens,
                    tools,
                } => {
                    *bound_slot.lock().unwrap() = Some(session_id.clone());
                    emit(AgentEvent::SessionBound(session_id));
                    emit(AgentEvent::CheckpointRecorded(CheckpointRef {
                        checkpoint_id: format!("cp-{runtime_id}-{tid}"),
                        turn_id: tid.clone(),
                        user_message_id: None,
                        fingerprint: None,
                        occurrence: None,
                        includes_files: false,
                    }));
                    for (idx, (name, target, is_err, output)) in tools.iter().enumerate() {
                        let cid = format!("call-{}-{}", runtime_id, idx + 1);
                        emit(AgentEvent::ToolStarted(ToolStartedEvent {
                            turn_id: tid.clone(),
                            subagent_id: None,
                            call_id: cid.clone(),
                            spec_json: format!("{name}:{target}"),
                        }));
                        emit(AgentEvent::ToolFinished(ToolFinishedEvent {
                            turn_id: tid.clone(),
                            subagent_id: None,
                            call_id: cid,
                            is_error: *is_err,
                            output: output.clone(),
                        }));
                    }
                    emit(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        delta: reply.clone(),
                    }));
                    emit(AgentEvent::Usage(TokenUsage {
                        input_tokens,
                        output_tokens: 40,
                        cache_read_tokens: 0,
                    }));
                    emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                        turn_id: tid,
                        summary: Some(reply),
                        error: None,
                        interrupted: false,
                    }));
                }
                StubAction::FailZeroSideEffect { error } => {
                    emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                        turn_id: tid,
                        summary: None,
                        error: Some(error),
                        interrupted: false,
                    }));
                }
                StubAction::FailOnResumeZeroSideEffect {
                    expected_resume_id,
                    error,
                    fallback_session_id,
                    fallback_reply,
                } => {
                    if effective_resume_sid.as_deref() == Some(expected_resume_id.as_str()) {
                        emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                            turn_id: tid,
                            summary: None,
                            error: Some(error),
                            interrupted: false,
                        }));
                    } else {
                        *bound_slot.lock().unwrap() = Some(fallback_session_id.clone());
                        emit(AgentEvent::SessionBound(fallback_session_id));
                        emit(AgentEvent::TextDelta(TextChunkEvent {
                            turn_id: tid.clone(),
                            subagent_id: None,
                            delta: fallback_reply.clone(),
                        }));
                        emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                            turn_id: tid,
                            summary: Some(fallback_reply),
                            error: None,
                            interrupted: false,
                        }));
                    }
                }
                StubAction::FailAfterToolSideEffect {
                    session_id,
                    tool_name,
                    tool_output,
                    error,
                } => {
                    *bound_slot.lock().unwrap() = Some(session_id.clone());
                    emit(AgentEvent::SessionBound(session_id));
                    let call_id = format!("call-{}-1", runtime_id);
                    emit(AgentEvent::ToolStarted(ToolStartedEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        call_id: call_id.clone(),
                        spec_json: format!("{tool_name}:{{}}"),
                    }));
                    emit(AgentEvent::ToolFinished(ToolFinishedEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        call_id,
                        is_error: false,
                        output: tool_output,
                    }));
                    emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                        turn_id: tid,
                        summary: None,
                        error: Some(error),
                        interrupted: false,
                    }));
                }
                StubAction::SilentEof {
                    session_id,
                    partial_reply,
                } => {
                    *bound_slot.lock().unwrap() = Some(session_id.clone());
                    emit(AgentEvent::SessionBound(session_id));
                    if let Some(delta) = partial_reply {
                        emit(AgentEvent::TextDelta(TextChunkEvent {
                            turn_id: tid,
                            subagent_id: None,
                            delta,
                        }));
                    }
                    // 直接丢弃 event_tx 模拟底层静默 EOF（无终态事件、无 SessionEnded）
                    drop(event_tx.lock().unwrap().take());
                }
            }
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
        let _ = self.followup_tx.send(message);
        Ok(WitResult::Ok(()))
    }

    async fn interrupt_turn(
        &self,
        _turn_id: String,
        _force: bool,
    ) -> Result<WitResult<(), String>> {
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
        Ok(WitResult::Err("RecordingStubSession 当前不支持原生分叉".into()))
    }

    async fn rewind(&self, req: RewindRequest) -> Result<WitResult<RewindResult, String>> {
        if req.revert_files {
            return Ok(WitResult::Err(
                "RecordingStubSession 仅支持回退会话历史（history-only）".into(),
            ));
        }
        Ok(WitResult::Ok(RewindResult {
            new_session_id: None,
            files_reverted: false,
            staged: false,
            reverted_files: Vec::new(),
            summary: None,
        }))
    }

    async fn enqueue_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("RecordingStubSession 当前不支持原生跟进队列".into()))
    }

    async fn configure_queue(
        &self,
        _steering_mode: Option<QueueDeliveryMode>,
        _followup_mode: Option<QueueDeliveryMode>,
        _clear: bool,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("RecordingStubSession 当前不支持队列策略配置".into()))
    }

    async fn set_auto_compaction(&self, _enabled: bool) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err("RecordingStubSession 当前不支持自动压缩开关".into()))
    }

    async fn ask_side_question(
        &self,
        _req: SideQuestionRequest,
    ) -> Result<WitResult<SideQuestionResult, String>> {
        Ok(WitResult::Err("RecordingStubSession 当前不支持支线问答".into()))
    }

    async fn get_session_diff(&self) -> Result<WitResult<Option<TurnDiffEvent>, String>> {
        Ok(WitResult::Err("RecordingStubSession 当前不支持会话 Diff".into()))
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
        if let Some(tx) = self.event_tx.lock().unwrap().take() {
            let _ = tx.send(AgentEvent::SessionEnded(None));
        }
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.event_tx.lock().unwrap().take();
    }
}

struct RecordingStubAdapter {
    runtime_id: &'static str,
    default_model: &'static str,
}

#[zpf_sdk::async_trait]
impl Adapter for RecordingStubAdapter {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(RuntimeInfo {
            id: self.runtime_id.into(),
            display_name: format!("Recording Stub ({})", self.runtime_id),
            cli_version: Some("0.1.0".into()),
            binary_path: Some(format!("stub://{}", self.runtime_id)),
            online: true,
            auth: AuthStatus {
                state: AuthState::Authenticated,
                account_label: Some("E2E Stub".into()),
                auth_method: None,
                login_hint: None,
            },
            status_message: Some("就绪".into()),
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
                rewind: RewindSupport::HistoryOnly,
                supports_staged_rewind: false,
                side_question: SideQuestionMode::None,
                supports_turn_diff: false,
                supports_auto_compaction_toggle: false,
                supports_native_followup_queue: false,
                supports_queue_mode: false,
            },
            permission_modes: vec![PermissionModeDescriptor {
                id: "default".into(),
                label: "Default".into(),
                description: None,
                rank: 1,
                is_plan: false,
                enforcement: PermissionEnforcement::Native,
                requires_restart: false,
            }],
            default_permission_mode: Some("default".into()),
            models: vec![ModelDescriptor {
                id: self.default_model.into(),
                display_name: self.default_model.into(),
                context_window: 128_000,
                description: Some("跨运行时 E2E 测试桩模型".into()),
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
        let (tx, _rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let session = AgentSession::local(RecordingStubSession {
            runtime_id: self.runtime_id.to_string(),
            bound_session_id: Arc::new(Mutex::new(spec.resume_session_id.clone())),
            spec,
            alive: Arc::new(AtomicBool::new(true)),
            busy: Arc::new(AtomicBool::new(false)),
            turn_seq: AtomicU64::new(0),
            event_tx: Arc::new(Mutex::new(Some(event_tx))),
            event_rx: Mutex::new(Some(event_rx)),
            followup_tx: tx,
        });
        Ok(WitResult::Ok(session))
    }
}

struct StubAPlugin {
    server: AdapterServer<RecordingStubAdapter>,
}

#[zpf_sdk::async_trait]
impl Plugin for StubAPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "stub-a")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(
                ctx,
                RecordingStubAdapter {
                    runtime_id: "stub-a",
                    default_model: "stub-a/v1",
                },
            ),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

struct StubBPlugin {
    server: AdapterServer<RecordingStubAdapter>,
}

#[zpf_sdk::async_trait]
impl Plugin for StubBPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "stub-b")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(
                ctx,
                RecordingStubAdapter {
                    runtime_id: "stub-b",
                    default_model: "stub-b/v1",
                },
            ),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

struct StubCPlugin {
    server: AdapterServer<RecordingStubAdapter>,
}

#[zpf_sdk::async_trait]
impl Plugin for StubCPlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "stub-c")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(
                ctx,
                RecordingStubAdapter {
                    runtime_id: "stub-c",
                    default_model: "stub-c/v1",
                },
            ),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

static PLUGIN_A: StaticPlugin = zpf_sdk::static_plugin::<StubAPlugin>(STUB_A_MANIFEST);
static PLUGIN_B: StaticPlugin = zpf_sdk::static_plugin::<StubBPlugin>(STUB_B_MANIFEST);
static PLUGIN_C: StaticPlugin = zpf_sdk::static_plugin::<StubCPlugin>(STUB_C_MANIFEST);

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

struct TestEnv {
    _dir: tempfile::TempDir,
    store: Store,
    zpf_host: Arc<ZeroFlowZpfHost>,
    ipc_srv: zf_host::IpcServerHandle,
    orch: OrchestratorService,
}

/// 构造符合 v2 schema 的 Stub 运行时扫描缓存 JSON（声明 `supports_resume: true`）。
fn stub_scan_json(model_id: &str, context_window: u32) -> String {
    serde_json::json!({
        "capabilities": {
            "transport": "native-stream",
            "supports_resume": true,
            "supports_followup": true,
            "supports_mcp": true,
            "supports_tool_policy": true,
            "supports_reasoning_effort": false,
            "supports_compact": false,
            "rewind": "history-only",
            "skill_delivery": "native-roots",
            "instructions_each_start": true,
            "hooks": {
                "pre_tool_use": true,
                "post_tool_use": true,
                "session_start": true,
                "pre_compact": true
            }
        },
        "models": [
            {
                "id": model_id,
                "display_name": model_id,
                "context_window": context_window,
                "is_default": true
            }
        ]
    })
    .to_string()
}

impl TestEnv {
    async fn new(tag: &str, flow_id: &str, wf_yaml: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = repo_root();
        let store = Store::open(&dir.path().join("host.db")).unwrap();
        let now = chrono::Utc::now().to_rfc3339();
        for (rt_id, model_id) in [
            ("stub-a", "stub-a/v1"),
            ("stub-b", "stub-b/v1"),
            ("stub-c", "stub-c/v1"),
        ] {
            store
                .upsert_runtime_config(&zf_store::RuntimeConfigRecord {
                    runtime_id: rt_id.into(),
                    display_name: format!("Stub {rt_id}"),
                    adapter_id: rt_id.into(),
                    enabled: true,
                    binary_path: None,
                    default_model: Some(model_id.into()),
                    default_reasoning_effort: None,
                    env: std::collections::BTreeMap::new(),
                    extra_args: Vec::new(),
                    last_scanned_at: None,
                    cached_scan_json: Some(stub_scan_json(model_id, 128_000)),
                    updated_at: now.clone(),
                })
                .unwrap();
        }
        let engine = WorkflowEngine::new(
            &format!("ws-{tag}"),
            "CrossRuntimeTest",
            dir.path(),
            &root,
            store.clone(),
        )
        .unwrap();
        engine
            .start_flow(flow_id, wf_yaml, serde_json::json!({}))
            .unwrap();

        let zpf_dir = dir.path().join("zpf_rt");
        fs::create_dir_all(&zpf_dir).unwrap();
        let market_dir = zpf_dir.join("market");
        let zpf_host = Arc::new(
            ZeroFlowZpfHost::boot_with_extra_plugins(
                &zpf_dir,
                dir.path(),
                &market_dir,
                &[
                    ("zf.test.stub-a", &PLUGIN_A),
                    ("zf.test.stub-b", &PLUGIN_B),
                    ("zf.test.stub-c", &PLUGIN_C),
                ],
            )
            .await
            .unwrap(),
        );

        let signer = RunTokenSigner::random();
        let endpoint = default_socket_endpoint(&format!("cross-rt-{tag}"));
        let ipc_srv = start_ipc_server(
            endpoint.clone(),
            signer.clone(),
            Arc::new(EngineIpcHandler {
                engine: engine.clone(),
            }),
        )
        .await
        .unwrap();

        let orch = OrchestratorService::new(
            engine,
            Arc::clone(&zpf_host),
            signer,
            &endpoint,
            &format!("ws-{tag}"),
        );

        Self {
            _dir: dir,
            store,
            zpf_host,
            ipc_srv,
            orch,
        }
    }

    async fn shutdown(mut self) {
        self.ipc_srv.shutdown();
        drop(self.orch);
        if let Ok(host) = Arc::try_unwrap(self.zpf_host) {
            host.shutdown().await;
        }
    }
}

fn base_workflow_yaml() -> &'static str {
    r#"
schema: zeroflow/v1
id: cross-runtime-demo
name: 跨运行时恢复测试流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: stub-a
  model: stub-a/v1
shared:
  runtime: stub-a
  model: stub-a/v1
  skills: [zf-core]
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: zf.core/worker
"#
}

fn fallback_workflow_yaml() -> &'static str {
    r#"
schema: zeroflow/v1
id: cross-runtime-fallback
name: 节点容错降级测试流
version: 1.0.0
resilience:
  max_auto_retries: 1
  fallback_chain:
    - stub-b
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: stub-a
  model: stub-a/v1
shared:
  runtime: stub-a
  model: stub-a/v1
  skills: [zf-core]
nodes:
  - id: clarify
    order: 1
    name: 需求澄清
    agent: zf.core/worker
"#
}

/// 1. 编排者跨运行时切换交接 + 切回原运行时不发生时间倒流。
#[tokio::test]
async fn orchestrator_cross_runtime_switch_handoff_and_no_time_travel_return() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-cross-switch-1";
    let env = TestEnv::new("switch", flow_id, base_workflow_yaml()).await;

    // 第 1 轮：stub-a 建立原生会话 stub-a-sess-1
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-1".into(),
            reply: "TURN1_STUB_A_REPLY_认证方案已确认".into(),
        },
    );
    let r1 = env
        .orch
        .chat_with_orchestrator_opts(
            flow_id,
            "TURN1_USER_请规划认证模块",
            Some("stub-a"),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(r1.content.contains("TURN1_STUB_A_REPLY"));

    // 第 2 轮：切换到 stub-b
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "stub-b-sess-1".into(),
            reply: "TURN2_STUB_B_REPLY_已完成JWT接口草稿".into(),
        },
    );
    let r2 = env
        .orch
        .chat_with_orchestrator_opts(
            flow_id,
            "TURN2_USER_继续输出JWT接口",
            Some("stub-b"),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(r2.content.contains("TURN2_STUB_B_REPLY"));

    // 第 3 轮：切回 stub-a，因 stub-b 已推进游标，不得复用旧 stub-a-sess-1（防时间倒流）
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-2".into(),
            reply: "TURN3_STUB_A_REPLY_已合并JWT进展".into(),
        },
    );
    let r3 = env
        .orch
        .chat_with_orchestrator_opts(
            flow_id,
            "TURN3_USER_切回A做最终评审",
            Some("stub-a"),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    assert!(r3.content.contains("TURN3_STUB_A_REPLY"));

    let calls = recorded_calls();
    assert_eq!(calls.len(), 3, "应精确执行 3 次运行时调用");

    // 校验第 1 轮
    assert_eq!(calls[0].runtime_id, "stub-a");
    assert_eq!(calls[0].resume_session_id, None);

    // 校验第 2 轮（stub-b）：绝不串用 stub-a-sess-1，且携带交接块与第 1 轮对话内容
    assert_eq!(calls[1].runtime_id, "stub-b");
    assert_eq!(
        calls[1].resume_session_id, None,
        "切换到 stub-b 时绝不可携带 stub-a 的 session_id"
    );
    assert!(
        calls[1].prompt.contains("TURN1_USER_请规划认证模块")
            && calls[1].prompt.contains("TURN1_STUB_A_REPLY_认证方案已确认"),
        "stub-b 的 prompt 应包含第 1 轮历史交接内容，实际 prompt:\n{}",
        calls[1].prompt
    );
    // 短对话走纯内联交接轨道，不强制生成溢出快照文件；但交接块标记必须存在
    assert!(
        calls[1].prompt.contains("跨运行时") || calls[1].handoff_file_exists,
        "stub-b 的 prompt 应包含跨运行时交接块"
    );

    // 校验第 3 轮（切回 stub-a）：在安全门槛内走 DeltaResumeHandoff（恢复 stub-a-sess-1 并仅同步 stub-b 增量）
    assert_eq!(calls[2].runtime_id, "stub-a");
    assert_eq!(
        calls[2].resume_session_id.as_deref(),
        Some("stub-a-sess-1"),
        "满足安全门槛时切回 stub-a 应走 DeltaResumeHandoff 复用 stub-a-sess-1"
    );
    assert!(
        calls[2].prompt.contains("TURN2_USER_继续输出JWT接口")
            && calls[2].prompt.contains("TURN2_STUB_B_REPLY_已完成JWT接口草稿"),
        "切回 stub-a 的 Delta 补课包应携带 stub-b 第 2 轮进展，实际 prompt:\n{}",
        calls[2].prompt
    );
    assert!(
        !calls[2].prompt.contains("TURN1_STUB_A_REPLY_认证方案已确认"),
        "Delta 补课包不应重复注入 stub-a 自身第 1 轮历史，实际 prompt:\n{}",
        calls[2].prompt
    );

    // 校验时间线：第 2 轮切换的 runtime_switch 分割线必须排在 TURN2_USER 消息之前
    let items = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let switch_indices: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| is_runtime_switch_item(item).then_some(idx))
        .collect();
    assert_eq!(
        switch_indices.len(),
        2,
        "两次跨运行时切换应各写入 1 条 runtime_switch 分割线"
    );
    let turn2_human_idx = items
        .iter()
        .position(|i| i.role == "human" && i.content.contains("TURN2_USER_继续输出JWT接口"))
        .expect("应存在第 2 轮 human 消息");
    assert!(
        switch_indices[0] < turn2_human_idx,
        "runtime_switch 分割线必须排在本轮 human 消息之前（switch={}, human={}）",
        switch_indices[0],
        turn2_human_idx
    );

    env.shutdown().await;
}

/// 2. 切换目标失败后切回原运行时，无损复用原生会话句柄且不重复写分割线。
#[tokio::test]
async fn orchestrator_bounce_back_after_failed_switch_reuses_native_handle() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-bounce-back-1";
    let env = TestEnv::new("bounce", flow_id, base_workflow_yaml()).await;

    // 第 1 轮：stub-a 成功并绑定 stub-a-sess-1
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-1".into(),
            reply: "TURN1_STUB_A_OK".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "第一轮对话", Some("stub-a"), None, None, None)
        .await
        .unwrap();

    // 第 2 轮：切 stub-b 模拟启动失败
    push_action(
        "stub-b",
        StubAction::FailZeroSideEffect {
            error: "stub-b 认证失效".into(),
        },
    );
    let err1 = env
        .orch
        .chat_with_orchestrator_opts(flow_id, "尝试切到B", Some("stub-b"), None, None, None)
        .await
        .unwrap();
    assert_eq!(err1.role, "system", "切到 stub-b 失败应落盘为 system 错误消息");
    let err1_meta: serde_json::Value = serde_json::from_str(&err1.metadata_json).unwrap();
    assert_eq!(
        err1_meta.get("is_error").and_then(|v| v.as_bool()),
        Some(true),
        "切到 stub-b 失败应标记 is_error=true"
    );

    // 校验 pending_handoff 仍保留
    let binding_after_fail = env
        .store
        .get_session_runtime_binding(flow_id, "_orchestrator")
        .unwrap()
        .expect("应已持久化 _orchestrator 的 session_runtime_binding");
    assert!(
        binding_after_fail.pending_handoff.is_some(),
        "切换失败后 pending_handoff 应保留，实际 binding: {:?}",
        binding_after_fail
    );

    // 再次重试切向同一目标 stub-b 仍失败：不应重复写入 runtime_switch 分割线
    push_action(
        "stub-b",
        StubAction::FailZeroSideEffect {
            error: "stub-b 再次失败".into(),
        },
    );
    let err2 = env
        .orch
        .chat_with_orchestrator_opts(flow_id, "再次尝试切到B", Some("stub-b"), None, None, None)
        .await
        .unwrap();
    assert_eq!(err2.role, "system");
    let err2_meta: serde_json::Value = serde_json::from_str(&err2.metadata_json).unwrap();
    assert_eq!(err2_meta.get("is_error").and_then(|v| v.as_bool()), Some(true));

    let switch_count_after_retry = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap()
        .iter()
        .filter(|item| is_runtime_switch_item(item))
        .count();
    assert_eq!(
        switch_count_after_retry, 1,
        "连续失败重试同一目标运行时不得重复写入 runtime_switch 分割线"
    );

    // 第 3 轮：切回 stub-a，直接无损复用 stub-a-sess-1
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-1".into(),
            reply: "TURN3_BOUNCE_BACK_OK".into(),
        },
    );
    let r3 = env
        .orch
        .chat_with_orchestrator_opts(flow_id, "切回A继续", Some("stub-a"), None, None, None)
        .await
        .unwrap();
    assert!(r3.content.contains("TURN3_BOUNCE_BACK_OK"));

    let calls = recorded_calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[3].runtime_id, "stub-a");
    assert_eq!(
        calls[3].resume_session_id.as_deref(),
        Some("stub-a-sess-1"),
        "stub-b 未推进任何进度，切回 stub-a 必须无损复用原生句柄 stub-a-sess-1"
    );

    env.shutdown().await;
}

/// 3. 节点 fallback_chain 跨运行时降级重试，携带上一轮工具调用证据与失败原因。
#[tokio::test]
async fn node_fallback_chain_switches_runtime_with_prior_tool_evidence() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-node-fallback-1";
    let env = TestEnv::new("fallback", flow_id, fallback_workflow_yaml()).await;

    // 将 clarify 节点置为 ready
    let mut node_rec = env.store.get_node(flow_id, "clarify").unwrap();
    node_rec.status = "ready".into();
    env.store.upsert_node(&node_rec).unwrap();

    // stub-a 先执行 1 次工具调用再报流错误
    push_action(
        "stub-a",
        StubAction::FailAfterToolSideEffect {
            session_id: "stub-a-node-1".into(),
            tool_name: "read_spec_tool".into(),
            tool_output: "TOOL_EVIDENCE_ALPHA_已读取规格".into(),
            error: "upstream stream broken 503".into(),
        },
    );
    // 降级到 stub-b 后成功
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "stub-b-node-1".into(),
            reply: "NODE_FALLBACK_STUB_B_DONE".into(),
        },
    );

    let out = env
        .orch
        .execute_node_with_runtime(flow_id, "clarify", "请执行需求澄清", Some("stub-a"))
        .await
        .unwrap();
    assert_eq!(out.session_id.as_deref(), Some("stub-b-node-1"));
    assert_eq!(
        env.store.get_node(flow_id, "clarify").unwrap().status,
        "completed"
    );

    let calls = recorded_calls();
    assert_eq!(calls.len(), 2, "stub-a 失败后应降级到 stub-b 重试 1 次");
    assert_eq!(calls[0].runtime_id, "stub-a");
    assert_eq!(calls[1].runtime_id, "stub-b");
    assert_eq!(
        calls[1].resume_session_id, None,
        "fallback 切换到 stub-b 时 resume_session_id 必须为 None"
    );
    assert!(
        calls[1].prompt.contains("read_spec_tool")
            || calls[1].prompt.contains("TOOL_EVIDENCE_ALPHA_已读取规格"),
        "降级重试的 prompt 应包含上一轮工具调用证据，实际 prompt:\n{}",
        calls[1].prompt
    );
    assert!(
        calls[1].prompt.contains("upstream stream broken 503"),
        "降级重试的 prompt 应包含上一轮失败原因，实际 prompt:\n{}",
        calls[1].prompt
    );

    env.shutdown().await;
}

/// 4. 原生 resume 零副作用失败时，自动作废旧句柄并带交接包静默重试 1 次。
#[tokio::test]
async fn native_resume_failure_zero_side_effect_auto_falls_back_to_handoff() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-native-resume-fb-1";
    let env = TestEnv::new("native-fb", flow_id, base_workflow_yaml()).await;

    // 第 1 轮：建立 stub-a-sess-1
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-1".into(),
            reply: "TURN1_HISTORY_MARKER_初版架构".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(
            flow_id,
            "TURN1_PROMPT_设计架构",
            Some("stub-a"),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    // 第 2 轮：收到旧 resume_session_id 时零副作用报错；随后自动静默重试绑定新会话 stub-a-sess-2
    push_action(
        "stub-a",
        StubAction::FailOnResumeZeroSideEffect {
            expected_resume_id: "stub-a-sess-1".into(),
            error: "session expired on server".into(),
            fallback_session_id: "unexpected".into(),
            fallback_reply: "unexpected".into(),
        },
    );
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-2".into(),
            reply: "TURN2_RECOVERED_BY_HANDOFF".into(),
        },
    );

    let turn2_msg = "TURN2_UNIQUE_USER_MSG_继续实现登录接口";
    let r2 = env
        .orch
        .chat_with_orchestrator_opts(flow_id, turn2_msg, Some("stub-a"), None, None, None)
        .await
        .unwrap();
    assert!(r2.content.contains("TURN2_RECOVERED_BY_HANDOFF"));

    let calls = recorded_calls();
    assert_eq!(
        calls.len(),
        3,
        "第 1 轮 1 次 + 第 2 轮原生 resume 失败 1 次 + 静默交接重试 1 次"
    );
    assert_eq!(
        calls[1].resume_session_id.as_deref(),
        Some("stub-a-sess-1"),
        "第 2 轮首次尝试应携带原生句柄 stub-a-sess-1"
    );
    assert_eq!(
        calls[2].resume_session_id, None,
        "自动降级重试时必须作废旧句柄（resume_session_id == None）"
    );
    assert!(
        calls[2].prompt.contains("TURN1_HISTORY_MARKER_初版架构"),
        "自动降级重试的 prompt 应包含第 1 轮历史交接内容，实际 prompt:\n{}",
        calls[2].prompt
    );
    assert_eq!(
        calls[2].prompt.matches(turn2_msg).count(),
        1,
        "当前用户消息在降级重试的 prompt 中不应重复出现在交接块内，实际 prompt:\n{}",
        calls[2].prompt
    );

    // 校验已绑定新会话 stub-a-sess-2
    let flow = env.store.get_flow(flow_id).unwrap();
    assert_eq!(
        flow.orchestrator_session_id.as_deref(),
        Some("stub-a-sess-2"),
        "降级重试成功后应绑定新会话 stub-a-sess-2"
    );

    // 校验已写入 session_handoff dev_trace Span
    let spans = env
        .store
        .list_dev_trace_spans(flow_id, None, Some("session_handoff"), false, 0, 50)
        .unwrap();
    assert!(
        !spans.is_empty(),
        "原生 resume 降级交接应写入 session_handoff dev_trace Span"
    );

    env.shutdown().await;
}

/// 5. 原生 resume 已产生工具调用副作用后才失败，严禁自动重跑。
#[tokio::test]
async fn native_resume_failure_after_tool_side_effect_does_not_auto_replay() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-no-replay-1";
    let env = TestEnv::new("no-replay", flow_id, base_workflow_yaml()).await;

    // 第 1 轮：建立 stub-a-sess-1
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-1".into(),
            reply: "TURN1_OK".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "第一轮", Some("stub-a"), None, None, None)
        .await
        .unwrap();

    // 第 2 轮：携带 resume_session_id 执行 1 次工具调用后再失败
    push_action(
        "stub-a",
        StubAction::FailAfterToolSideEffect {
            session_id: "stub-a-sess-1".into(),
            tool_name: "write_migration_tool".into(),
            tool_output: "已写入数据库迁移文件".into(),
            error: "mid-turn network reset".into(),
        },
    );
    let res = env
        .orch
        .chat_with_orchestrator_opts(flow_id, "执行迁移", Some("stub-a"), None, None, None)
        .await
        .unwrap();
    assert_eq!(res.role, "system", "工具副作用后中途失败应落盘为 system 错误消息");
    let res_meta: serde_json::Value = serde_json::from_str(&res.metadata_json).unwrap();
    assert_eq!(
        res_meta.get("is_error").and_then(|v| v.as_bool()),
        Some(true),
        "工具副作用后中途失败应标记 is_error=true"
    );

    let calls = recorded_calls();
    assert_eq!(
        calls.len(),
        2,
        "已产生工具副作用时绝不可自动重跑，stub-a 总调用次数必须仅为 2"
    );
    assert_eq!(calls[1].resume_session_id.as_deref(), Some("stub-a-sess-1"));

    env.shutdown().await;
}

/// 6. `/clear` 强制建立跨运行时硬边界，清理前历史绝不泄露到切换后的运行时。
#[tokio::test]
async fn clear_session_enforces_hard_boundary_across_runtimes() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-clear-boundary-1";
    let env = TestEnv::new("clear", flow_id, base_workflow_yaml()).await;

    // 第 1 轮：stub-a 对话包含敏感标记词 BEFORE_CLEAR_TOKEN
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "stub-a-sess-1".into(),
            reply: "已收到 BEFORE_CLEAR_TOKEN".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(
            flow_id,
            "请记住敏感词 BEFORE_CLEAR_TOKEN",
            Some("stub-a"),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    // 执行 /clear
    env.orch
        .chat_with_orchestrator(flow_id, "/clear")
        .await
        .unwrap();

    // 切到 stub-b 发新消息
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "stub-b-sess-clean".into(),
            reply: "全新上下文已就绪".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(
            flow_id,
            "开始全新任务",
            Some("stub-b"),
            None,
            None,
            None,
        )
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].runtime_id, "stub-b");
    assert_eq!(
        calls[1].resume_session_id, None,
        "/clear 后切到 stub-b 必须为全新会话（resume_session_id == None）"
    );
    assert!(
        !calls[1].prompt.contains("BEFORE_CLEAR_TOKEN"),
        "/clear 后的跨运行时 prompt 严禁包含清理前的敏感标记词，实际 prompt:\n{}",
        calls[1].prompt
    );

    env.shutdown().await;
}

/// 构造普通对话模式的测试环境（注册 stub-a / stub-b 运行时配置并创建普通对话会话）。
async fn new_plain_chat_test_env(
    tag: &str,
    flow_id: &str,
    notified_snapshots: Arc<Mutex<Vec<Vec<zf_store::TranscriptItemRecord>>>>,
) -> TestEnv {
    use zf_contracts::dsl::{
        PLAIN_CHAT_WORKFLOW_ID, PLAIN_CHAT_WORKFLOW_NAME, PLAIN_CHAT_WORKFLOW_YAML,
    };
    use zf_store::{FlowRecord, RuntimeConfigRecord};

    let dir = tempfile::tempdir().unwrap();
    let root = repo_root();
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let engine = WorkflowEngine::new(
        &format!("ws-{tag}"),
        "PlainChatCrossRuntimeTest",
        dir.path(),
        &root,
        store.clone(),
    )
    .unwrap();

    let now = chrono::Utc::now().to_rfc3339();
    for (rt_id, model_id) in [("stub-a", "stub-a/v1"), ("stub-b", "stub-b/v1")] {
        store
            .upsert_runtime_config(&RuntimeConfigRecord {
                runtime_id: rt_id.into(),
                display_name: format!("Stub {rt_id}"),
                adapter_id: rt_id.into(),
                enabled: true,
                binary_path: None,
                default_model: Some(model_id.into()),
                default_reasoning_effort: None,
                env: std::collections::BTreeMap::new(),
                extra_args: Vec::new(),
                last_scanned_at: None,
                cached_scan_json: Some(stub_scan_json(model_id, 128_000)),
                updated_at: now.clone(),
            })
            .unwrap();
    }

    store
        .insert_flow(&FlowRecord {
            flow_id: flow_id.to_string(),
            workspace_id: format!("ws-{tag}"),
            workflow_id: PLAIN_CHAT_WORKFLOW_ID.to_string(),
            workflow_name: PLAIN_CHAT_WORKFLOW_NAME.to_string(),
            workflow_version: "0.0.1".into(),
            status: "running".into(),
            workflow_yaml: PLAIN_CHAT_WORKFLOW_YAML.to_string(),
            inputs_json: "{}".into(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".into(),
            reasoning_effort: None,
            extra_options: Default::default(),
            created_at: now.clone(),
            updated_at: now,
        })
        .unwrap();

    let zpf_dir = dir.path().join("zpf_rt");
    fs::create_dir_all(&zpf_dir).unwrap();
    let market_dir = zpf_dir.join("market");
    let zpf_host = Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(
            &zpf_dir,
            dir.path(),
            &market_dir,
            &[
                ("zf.test.stub-a", &PLUGIN_A),
                ("zf.test.stub-b", &PLUGIN_B),
            ],
        )
        .await
        .unwrap(),
    );

    let signer = RunTokenSigner::random();
    let endpoint = default_socket_endpoint(&format!("cross-rt-{tag}"));
    let ipc_srv = start_ipc_server(
        endpoint.clone(),
        signer.clone(),
        Arc::new(EngineIpcHandler {
            engine: engine.clone(),
        }),
    )
    .await
    .unwrap();

    let store_for_cb = store.clone();
    let flow_id_for_cb = flow_id.to_string();
    let snaps_for_cb = Arc::clone(&notified_snapshots);
    let orch = OrchestratorService::new(
        engine,
        Arc::clone(&zpf_host),
        signer,
        &endpoint,
        &format!("ws-{tag}"),
    )
    .with_flow_updated_callback(Arc::new(move |fid| {
        if fid == flow_id_for_cb {
            if let Ok(items) = store_for_cb.list_transcript_items(&fid, Some("orchestrator"), None)
            {
                snaps_for_cb.lock().unwrap().push(items);
            }
        }
    }));

    TestEnv {
        _dir: dir,
        store,
        zpf_host,
        ipc_srv,
        orch,
    }
}

/// 普通对话：切换分割线在回合开始即广播、prompt_trace 与实际发送文本一致、回退彻底清理且绑定状态恢复。
#[tokio::test]
async fn plain_chat_runtime_switch_notifies_early_traces_handoff_and_reverts_cleanly() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-plain-switch-1";
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let env = new_plain_chat_test_env("plain-sw", flow_id, Arc::clone(&snapshots)).await;

    // 第 1 轮：stub-a 建立原生会话
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "plain-a-sess-1".into(),
            reply: "PLAIN_T1_REPLY_A".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "PLAIN_T1_USER", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();

    snapshots.lock().unwrap().clear();

    // 第 2 轮：切换到 stub-b
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "plain-b-sess-1".into(),
            reply: "PLAIN_T2_REPLY_B".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "PLAIN_T2_USER", &[], Some("stub-b"), None, None, None)
        .await
        .unwrap();

    // 验证回合开始广播时，在 stub-b 回复落盘前 DB 中就已同时包含 runtime_switch 与第 2 轮 human 消息
    let turn2_snaps = snapshots.lock().unwrap().clone();
    assert!(
        turn2_snaps.iter().any(|items| {
            let has_switch = items.iter().any(is_runtime_switch_item);
            let has_t2_human = items
                .iter()
                .any(|i| i.role == "human" && i.content == "PLAIN_T2_USER");
            let has_t2_reply = items
                .iter()
                .any(|i| i.role == "assistant" && i.content.contains("PLAIN_T2_REPLY_B"));
            has_switch && has_t2_human && !has_t2_reply
        }),
        "切换到 stub-b 时应在回复写入之前广播包含 runtime_switch 与第 2 轮 human 消息的状态"
    );

    // 验证第 2 轮 human 消息的 prompt_trace 与 stub-b 实际收到的 prompt 逐字节一致
    let calls = recorded_calls();
    assert_eq!(calls.len(), 2);
    let actual_sent = &calls[1].prompt;
    assert!(
        actual_sent.contains("PLAIN_T1_USER") && actual_sent.contains("PLAIN_T1_REPLY_A"),
        "stub-b 实际收到的 prompt 应包含第 1 轮历史上下文，实际:\n{actual_sent}"
    );
    let items_after_t2 = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let t2_human = items_after_t2
        .iter()
        .find(|i| i.role == "human" && i.content == "PLAIN_T2_USER")
        .expect("应存在第 2 轮 human 记录");
    let t2_meta: serde_json::Value = serde_json::from_str(&t2_human.metadata_json).unwrap();
    let traced_prompt = t2_meta["prompt_trace"]["user_prompt"]
        .as_str()
        .expect("第 2 轮 human 记录必须包含 prompt_trace.user_prompt");
    let traced_bytes = t2_meta["prompt_trace"]["user_prompt_bytes"]
        .as_u64()
        .expect("第 2 轮 human 记录必须包含 prompt_trace.user_prompt_bytes");
    assert_eq!(
        traced_prompt, actual_sent,
        "prompt_trace.user_prompt 必须与运行时实际收到的 prompt 完全一致"
    );
    assert_eq!(traced_bytes as usize, traced_prompt.len());

    // 回退第 2 轮：切换分割线应一并清除，活跃运行时应恢复为 stub-a
    env.orch
        .revert_orchestrator_turn(flow_id, t2_human.id)
        .await
        .unwrap();
    let items_after_revert = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(
        !items_after_revert.iter().any(is_runtime_switch_item),
        "回退第 2 轮后不应残留任何 runtime_switch 分割线"
    );
    let binding_after_revert = env
        .store
        .get_session_runtime_binding(flow_id, "_orchestrator")
        .unwrap()
        .expect("回退后应保留 binding 记录");
    assert_eq!(
        binding_after_revert.active_runtime_id.as_deref(),
        Some("stub-a"),
        "回退第 2 轮后活跃运行时应恢复为 stub-a"
    );

    // 撤回后继续使用 stub-a：不应产生虚假的 stub-b -> stub-a 切换分割线
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "plain-a-sess-2".into(),
            reply: "PLAIN_T3_REPLY_A".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "PLAIN_T3_USER_A", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();
    let items_after_t3 = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(
        !items_after_t3.iter().any(is_runtime_switch_item),
        "回退后继续用 stub-a 不应产生虚假的跨运行时切换分割线"
    );

    // 再次切到 stub-b：应重新生成 stub-a -> stub-b 分割线并携带完整交接上下文
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "plain-b-sess-2".into(),
            reply: "PLAIN_T4_REPLY_B".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "PLAIN_T4_USER_B", &[], Some("stub-b"), None, None, None)
        .await
        .unwrap();
    let calls_final = recorded_calls();
    assert_eq!(calls_final.len(), 4);
    let items_after_t4 = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let switch_count = items_after_t4
        .iter()
        .filter(|i| is_runtime_switch_item(i))
        .count();
    assert_eq!(switch_count, 1, "再次切到 stub-b 应重新产生 1 条切换分割线");
    let t4_human = items_after_t4
        .iter()
        .find(|i| i.role == "human" && i.content == "PLAIN_T4_USER_B")
        .unwrap();
    let t4_meta: serde_json::Value = serde_json::from_str(&t4_human.metadata_json).unwrap();
    assert_eq!(
        t4_meta["prompt_trace"]["user_prompt"].as_str(),
        Some(calls_final[3].prompt.as_str()),
        "再次切到 stub-b 时 prompt_trace 必须与实际发送内容一致"
    );
    assert!(calls_final[3].prompt.contains("PLAIN_T3_USER_A"));

    env.shutdown().await;
}

/// 普通对话：同运行时原生 resume 失败降级冷启动重试时，prompt_trace 必须更新为含 fallback_handoff 的完整 prompt。
#[tokio::test]
async fn plain_chat_native_resume_failure_updates_prompt_trace_with_fallback_handoff() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-plain-fallback-1";
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let env = new_plain_chat_test_env("plain-fb", flow_id, Arc::clone(&snapshots)).await;

    // 第 1 轮：stub-a 建立原生会话
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "plain-fb-sess-1".into(),
            reply: "PLAIN_FB_T1_REPLY".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "PLAIN_FB_T1_USER", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();

    // 第 2 轮：继续使用 stub-a，首试原生 resume 零副作用失败，降级携带历史上下文冷启动重试成功
    push_action(
        "stub-a",
        StubAction::FailOnResumeZeroSideEffect {
            expected_resume_id: "plain-fb-sess-1".into(),
            error: "session expired".into(),
            fallback_session_id: "unexpected".into(),
            fallback_reply: "unexpected".into(),
        },
    );
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "plain-fb-sess-2".into(),
            reply: "PLAIN_FB_T2_RECOVERED".into(),
        },
    );
    let reply = env
        .orch
        .chat_with_plain_runtime(flow_id, "PLAIN_FB_T2_USER", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();
    assert!(reply.content.contains("PLAIN_FB_T2_RECOVERED"));

    let calls = recorded_calls();
    assert_eq!(calls.len(), 3, "应包含第 1 轮、第 2 轮失败首试、第 2 轮降级重试共 3 次调用");
    let retry_prompt = &calls[2].prompt;
    assert!(
        retry_prompt.contains("PLAIN_FB_T1_USER") && retry_prompt.contains("PLAIN_FB_T1_REPLY"),
        "降级重试的 prompt 应包含第 1 轮历史上下文，实际:\n{retry_prompt}"
    );

    let items = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(
        items.iter().any(is_runtime_switch_item),
        "原生 resume 失败降级重试应写入 runtime_switch 分割线"
    );
    let t2_human = items
        .iter()
        .find(|i| i.role == "human" && i.content == "PLAIN_FB_T2_USER")
        .expect("应存在第 2 轮 human 记录");
    let t2_meta: serde_json::Value = serde_json::from_str(&t2_human.metadata_json).unwrap();
    let traced = t2_meta["prompt_trace"]["user_prompt"]
        .as_str()
        .expect("第 2 轮 human 记录必须包含 prompt_trace.user_prompt");
    assert_eq!(
        traced, retry_prompt,
        "降级重试后 prompt_trace.user_prompt 必须更新为实际重试发送的完整 prompt"
    );
    assert_eq!(
        t2_meta["prompt_trace"]["user_prompt_bytes"].as_u64(),
        Some(retry_prompt.len() as u64)
    );

    env.shutdown().await;
}

/// 7. `A→B→C→A` 三运行时回环：DeltaResumeHandoff + Stale File Alert + 多源归因 + 零套娃嵌套。
#[tokio::test]
async fn a_b_c_a_delta_resume_emits_stale_file_alert_and_attribution() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-abca-delta-1";
    let env = TestEnv::new("abca-delta", flow_id, base_workflow_yaml()).await;

    // 阶段 1：A 读取 src/auth.rs
    push_action(
        "stub-a",
        StubAction::SucceedWithTools {
            session_id: "sa-abca-1".into(),
            reply: "A_READ_AUTH_DONE".into(),
            input_tokens: 15_000,
            tools: vec![("Read".into(), "src/auth.rs".into(), false, "old auth".into())],
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "A分析认证代码", Some("stub-a"), None, None, None)
        .await
        .unwrap();

    // 阶段 2：B 修改 src/auth.rs
    push_action(
        "stub-b",
        StubAction::SucceedWithTools {
            session_id: "sb-abca-1".into(),
            reply: "B_REWRITE_AUTH_DONE".into(),
            input_tokens: 10_000,
            tools: vec![("Edit".into(), "src/auth.rs".into(), false, "updated".into())],
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "B转向为Ed25519验签", Some("stub-b"), None, None, None)
        .await
        .unwrap();

    // 阶段 3：C 跑测试报错
    push_action(
        "stub-c",
        StubAction::SucceedWithTools {
            session_id: "sc-abca-1".into(),
            reply: "C_FOUND_TEST_ERROR".into(),
            input_tokens: 12_000,
            tools: vec![(
                "Bash".into(),
                "cargo test auth".into(),
                true,
                "error: auth_ed25519 failed".into(),
            )],
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "C运行测试验证", Some("stub-c"), None, None, None)
        .await
        .unwrap();

    // 阶段 4：切回 A，应走 DeltaResumeHandoff 并带 Stale File Alert
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "sa-abca-1".into(),
            reply: "A_SYNCED_DELTA_OK".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "A继续修复", Some("stub-a"), None, None, None)
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[3].runtime_id, "stub-a");
    assert_eq!(calls[3].resume_session_id.as_deref(), Some("sa-abca-1"));
    assert!(calls[3].prompt.contains("文件记忆失效警报"), "实际:\n{}", calls[3].prompt);
    assert!(calls[3].prompt.contains("src/auth.rs"), "实际:\n{}", calls[3].prompt);
    assert!(calls[3].prompt.contains("B转向为Ed25519验签"), "实际:\n{}", calls[3].prompt);
    assert!(calls[3].prompt.contains("auth_ed25519 failed"), "实际:\n{}", calls[3].prompt);
    assert!(!calls[3].prompt.contains("A_READ_AUTH_DONE"), "Delta 不应重复注入 A 的旧正文");

    env.shutdown().await;
}

/// 8. `DeltaResume` 零副作用失败时自动二级降级为 `FreshFullHandoff`（全量 1..L）且不堆叠分割线。
#[tokio::test]
async fn delta_resume_zero_side_effect_failure_degrades_to_fresh_full_handoff() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-delta-fb-1";
    let env = TestEnv::new("delta-fb", flow_id, base_workflow_yaml()).await;

    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "sa-delta-old".into(),
            reply: "A_TURN1_FULL_ANCHOR".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "最初需求锚点", Some("stub-a"), None, None, None)
        .await
        .unwrap();

    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "sb-delta-mid".into(),
            reply: "B_TURN2_PROGRESS".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "B继续推进", Some("stub-b"), None, None, None)
        .await
        .unwrap();

    // 切回 A：首试携带 sa-delta-old 零副作用失败 -> 二级降级为 FreshFullHandoff
    push_action(
        "stub-a",
        StubAction::FailOnResumeZeroSideEffect {
            expected_resume_id: "sa-delta-old".into(),
            error: "insufficient context allowance".into(),
            fallback_session_id: "unused".into(),
            fallback_reply: "unused".into(),
        },
    );
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "sa-delta-fresh".into(),
            reply: "A_REBUILT_FULL_OK".into(),
        },
    );
    let r = env
        .orch
        .chat_with_orchestrator_opts(flow_id, "A恢复继续", Some("stub-a"), None, None, None)
        .await
        .unwrap();
    assert!(r.content.contains("A_REBUILT_FULL_OK"));

    let calls = recorded_calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[2].resume_session_id.as_deref(), Some("sa-delta-old"));
    assert_eq!(calls[3].resume_session_id, None, "二级降级必须清除旧句柄");
    assert!(
        calls[3].prompt.contains("A_TURN1_FULL_ANCHOR")
            && calls[3].prompt.contains("B_TURN2_PROGRESS"),
        "降级为 FreshFullHandoff 后必须携带全量 1..L，实际:\n{}",
        calls[3].prompt
    );

    let items = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let switch_count = items.iter().filter(|i| is_runtime_switch_item(i)).count();
    assert_eq!(
        switch_count, 2,
        "A→B 与 B→A(降级原地patch) 共应仅有 2 条分割线，绝不可堆叠第 3 条"
    );

    env.shutdown().await;
}

/// 9. PlainChat 携带真实 `RecordedToolCall` 跨运行时交接（含编辑与报错证据）。
#[tokio::test]
async fn plain_chat_cross_runtime_handoff_carries_real_tool_evidence() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-plain-tools-1";
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let env = new_plain_chat_test_env("plain-tools", flow_id, snapshots).await;

    push_action(
        "stub-a",
        StubAction::SucceedWithTools {
            session_id: "plain-a-tools-1".into(),
            reply: "已尝试修改并执行测试".into(),
            input_tokens: 8_000,
            tools: vec![
                ("Edit".into(), "src/login.rs".into(), false, "ok".into()),
                ("Bash".into(), "cargo test login".into(), true, "REAL_TOOL_ERR_42".into()),
            ],
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "修复登录接口", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();

    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "plain-b-tools-1".into(),
            reply: "已看到错误并继续".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "换个运行时继续查", &[], Some("stub-b"), None, None, None)
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 2);
    let sent_to_b = &calls[1].prompt;
    assert!(sent_to_b.contains("src/login.rs"), "PlainChat 交接必须携带修改文件路径，实际:\n{sent_to_b}");
    assert!(sent_to_b.contains("REAL_TOOL_ERR_42"), "PlainChat 交接必须携带真实报错输出，实际:\n{sent_to_b}");
    assert!(!sent_to_b.contains("ZeroFlow"), "PlainChat 中性模式不应包含 ZeroFlow 协议措辞");

    env.shutdown().await;
}

/// 10. 超过 70% 窗口占用（100k / 128k）时，`A→B→A` 直接走 `FreshFullHandoff`（不复用旧原生句柄）。
#[tokio::test]
async fn high_context_usage_forces_fresh_full_handoff_instead_of_delta_resume() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-high-usage-1";
    let env = TestEnv::new("high-usage", flow_id, base_workflow_yaml()).await;
    let now = chrono::Utc::now().to_rfc3339();
    // 写入带 v2 capabilities (supports_resume: true) 与 context_window = 128_000 的 RuntimeConfig
    let scan_json = stub_scan_json("stub-a/v1", 128_000);
    env.store
        .upsert_runtime_config(&zf_store::RuntimeConfigRecord {
            runtime_id: "stub-a".into(),
            display_name: "Stub A".into(),
            adapter_id: "stub-a".into(),
            enabled: true,
            binary_path: None,
            default_model: Some("stub-a/v1".into()),
            default_reasoning_effort: None,
            env: std::collections::BTreeMap::new(),
            extra_args: Vec::new(),
            last_scanned_at: None,
            cached_scan_json: Some(scan_json),
            updated_at: now,
        })
        .unwrap();

    // 阶段 1：A 上报 100k input_tokens（占 128k 窗口 78% >= 70%）
    push_action(
        "stub-a",
        StubAction::SucceedWithTools {
            session_id: "sa-heavy-1".into(),
            reply: "A_HEAVY_ANCHOR".into(),
            input_tokens: 100_000,
            tools: vec![],
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "初始重任务", Some("stub-a"), None, None, None)
        .await
        .unwrap();

    // 阶段 2：B 推进 1 轮
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "sb-heavy-1".into(),
            reply: "B_MID_UPDATE".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "B 临时接手", Some("stub-b"), None, None, None)
        .await
        .unwrap();

    // 阶段 3：切回 A，因占用率 >= 70%，必须放弃 sa-heavy-1 直接全量重建
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "sa-heavy-fresh".into(),
            reply: "A_FRESH_OK".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_opts(flow_id, "切回 A", Some("stub-a"), None, None, None)
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2].resume_session_id, None,
        "A 窗口占用 >= 70% 时必须走 FreshFullHandoff（resume_session_id == None）"
    );
    assert!(calls[2].prompt.contains("A_HEAVY_ANCHOR"));
    assert!(calls[2].prompt.contains("B_MID_UPDATE"));

    env.shutdown().await;
}

/// 11. PlainChat 长对话持久化快照跨轮留存，且 `/clear` 后自动清理。
#[tokio::test]
async fn plain_chat_persistent_snapshot_survives_turn_and_clears_on_reset() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let tmp_home = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ZEROFLOW_HOME");
    std::env::set_var("ZEROFLOW_HOME", tmp_home.path());

    let flow_id = "flow-plain-snap-1";
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let env = new_plain_chat_test_env("plain-snap", flow_id, snapshots).await;

    // 阶段 1：写入超长回复以触发交接截断与持久化快照落盘
    let huge_reply = "长历史快照内容验证。".repeat(4500);
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "plain-snap-a1".into(),
            reply: huge_reply,
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "生成长输出", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();

    // 阶段 2：切到 stub-b 触发持久化快照落盘
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "plain-snap-b1".into(),
            reply: "已收到交接".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "切换到B", &[], Some("stub-b"), None, None, None)
        .await
        .unwrap();

    let snap_path = zf_vault::handoff_snapshot_file_path(flow_id, "_orchestrator");
    assert!(
        snap_path.is_file(),
        "回合结束后持久化快照必须仍存在于: {}",
        snap_path.display()
    );

    // 验证分割线 metadata 保留了完整字段且成功合入 snapshot_path（未发生浅合并覆盖）
    let items = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let sw_item = items
        .iter()
        .find(|i| is_runtime_switch_item(i))
        .expect("应存在切换分割线");
    let sw_meta: serde_json::Value = serde_json::from_str(&sw_item.metadata_json).unwrap();
    assert_eq!(sw_meta["runtime_switch"]["from_runtime"], "stub-a");
    assert_eq!(sw_meta["runtime_switch"]["to_runtime"], "stub-b");
    assert!(
        sw_meta["runtime_switch"]["snapshot_path"]
            .as_str()
            .is_some_and(|p| !p.is_empty()),
        "分割线应包含合入后的 snapshot_path，实际: {sw_meta}"
    );

    // 执行 /clear 后持久化快照应被清理
    env.orch.clear_orchestrator_session(flow_id).await.unwrap();
    assert!(
        !snap_path.exists(),
        "/clear 后持久化快照必须被移除: {}",
        snap_path.display()
    );

    env.shutdown().await;
    match prev_home {
        Some(v) => std::env::set_var("ZEROFLOW_HOME", v),
        None => std::env::remove_var("ZEROFLOW_HOME"),
    }
}

/// P2：`HandoffStrategy::Fresh` 切换运行时时跳过历史交接与旧句柄，写入 `fresh_empty` 分割线。
#[tokio::test]
async fn handoff_strategy_fresh_skips_history_and_writes_fresh_empty_divider() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-p2-fresh";
    let env = TestEnv::new("p2-fresh", flow_id, base_workflow_yaml()).await;

    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "fresh-a-1".into(),
            reply: "SECRET_TURN1_MARKER_FRESH".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_with_strategy(
            flow_id,
            "FIRST_TURN_SECRET_FRESH",
            &[],
            Some("stub-a"),
            None,
            None,
            HandoffStrategy::Auto,
            None,
        )
        .await
        .unwrap();

    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "fresh-b-1".into(),
            reply: "已用全新上下文开始".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_with_strategy(
            flow_id,
            "请全新开始",
            &[],
            Some("stub-b"),
            None,
            None,
            HandoffStrategy::Fresh,
            None,
        )
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].runtime_id, "stub-b");
    assert_eq!(calls[1].resume_session_id, None);
    assert!(!calls[1].prompt.contains("SECRET_TURN1_MARKER_FRESH"));
    assert!(!calls[1].prompt.contains("FIRST_TURN_SECRET_FRESH"));

    let items = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let sw_item = items
        .iter()
        .find(|i| is_runtime_switch_item(i))
        .expect("应存在切换分割线");
    let sw_meta: serde_json::Value = serde_json::from_str(&sw_item.metadata_json).unwrap();
    assert_eq!(sw_meta["runtime_switch"]["handoff_mode"], "fresh_empty");
    assert_eq!(sw_meta["runtime_switch"]["carried_context"], false);

    env.shutdown().await;
}

/// P2：`HandoffStrategy::Briefing` 先执行无工具单轮提炼，再将简报 + 快照路径 + CLI 回查提示交给主轮次，并标记 `briefing` 分割线。
#[tokio::test]
async fn handoff_strategy_briefing_distills_context_and_marks_briefing_divider() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let home_dir = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ZEROFLOW_HOME");
    std::env::set_var("ZEROFLOW_HOME", home_dir.path());

    let flow_id = "flow-p2-briefing";
    let env = TestEnv::new("p2-briefing", flow_id, base_workflow_yaml()).await;

    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "brief-a-1".into(),
            reply: "已完成鉴权模块重构并发现时钟偏移风险".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_with_strategy(
            flow_id,
            "重构鉴权模块",
            &[],
            Some("stub-a"),
            None,
            None,
            HandoffStrategy::Auto,
            None,
        )
        .await
        .unwrap();

    // stub-b 第 1 次为无工具简报提炼，第 2 次为主轮次执行
    let briefing_md = "## 当前目标\n重构鉴权模块并消除时钟偏移风险。\n\n## 建议下一步\n补充边界单测。";
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "brief-tmp".into(),
            reply: briefing_md.into(),
        },
    );
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "brief-b-main".into(),
            reply: "已收到简报，开始补充单测".into(),
        },
    );

    env.orch
        .chat_with_orchestrator_with_strategy(
            flow_id,
            "继续推进单测",
            &[],
            Some("stub-b"),
            None,
            None,
            HandoffStrategy::Briefing,
            None,
        )
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 3, "预期 stub-a 1 次 + stub-b(提炼+主轮) 2 次");
    let distill = &calls[1];
    let main_call = &calls[2];
    assert_eq!(distill.runtime_id, "stub-b");
    assert!(!distill.allow_shell);
    assert!(!distill.allow_file_write);
    assert!(distill.system_prompt.contains("交接简报提炼器"));

    assert_eq!(main_call.runtime_id, "stub-b");
    assert!(main_call.prompt.contains("重构鉴权模块并消除时钟偏移风险"));
    assert!(main_call.prompt.contains("zf history read --limit 10"));
    assert!(main_call.prompt.contains("handoff-snapshots"));

    let items = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let sw_item = items
        .iter()
        .find(|i| is_runtime_switch_item(i))
        .expect("应存在切换分割线");
    let sw_meta: serde_json::Value = serde_json::from_str(&sw_item.metadata_json).unwrap();
    assert_eq!(sw_meta["runtime_switch"]["handoff_mode"], "briefing");
    assert!(sw_meta["runtime_switch"]["snapshot_path"]
        .as_str()
        .is_some_and(|p| !p.is_empty()));
    assert!(sw_meta["runtime_switch"]["handoff_preview"]
        .as_str()
        .is_some_and(|p| p.contains("重构鉴权模块并消除时钟偏移风险")));

    env.shutdown().await;
    match prev_home {
        Some(v) => std::env::set_var("ZEROFLOW_HOME", v),
        None => std::env::remove_var("ZEROFLOW_HOME"),
    }
}

/// P2：`HandoffStrategy::Briefing` 提炼失败时自动静默降级为确定性 `Auto` 交接，不中断主轮次。
#[tokio::test]
async fn handoff_strategy_briefing_failure_falls_back_to_auto_handoff() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-p2-briefing-fb";
    let env = TestEnv::new("p2-briefing-fb", flow_id, base_workflow_yaml()).await;

    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "bfb-a-1".into(),
            reply: "AUTO_FALLBACK_KEYWORD_9876".into(),
        },
    );
    env.orch
        .chat_with_orchestrator_with_strategy(
            flow_id,
            "首轮任务",
            &[],
            Some("stub-a"),
            None,
            None,
            HandoffStrategy::Auto,
            None,
        )
        .await
        .unwrap();

    // stub-b 第 1 次提炼失败，第 2 次主轮次正常成功
    push_action(
        "stub-b",
        StubAction::FailZeroSideEffect {
            error: "briefing model timeout".into(),
        },
    );
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "bfb-b-main".into(),
            reply: "已降级承接并继续".into(),
        },
    );

    let reply = env
        .orch
        .chat_with_orchestrator_with_strategy(
            flow_id,
            "请继续",
            &[],
            Some("stub-b"),
            None,
            None,
            HandoffStrategy::Briefing,
            None,
        )
        .await
        .expect("简报提炼失败时主轮次不应失败");
    assert!(reply.content.contains("已降级承接并继续"));

    let calls = recorded_calls();
    assert_eq!(calls.len(), 3);
    assert!(
        calls[2].prompt.contains("AUTO_FALLBACK_KEYWORD_9876"),
        "降级后主轮次必须包含确定性 Auto 交接内容"
    );

    let items = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let sw_item = items
        .iter()
        .find(|i| is_runtime_switch_item(i))
        .expect("应存在切换分割线");
    let sw_meta: serde_json::Value = serde_json::from_str(&sw_item.metadata_json).unwrap();
    assert_eq!(sw_meta["runtime_switch"]["handoff_mode"], "fresh_full");

    env.shutdown().await;
}

/// P2：截断交接时编排器注入 `zf history read --limit 10` 回查指针，普通对话保持中性且仍保留快照路径。
#[tokio::test]
async fn truncated_orchestrator_handoff_includes_zf_history_read_hint_but_plain_chat_stays_neutral() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let home_dir = tempfile::tempdir().unwrap();
    let prev_home = std::env::var_os("ZEROFLOW_HOME");
    std::env::set_var("ZEROFLOW_HOME", home_dir.path());

    let huge_reply = "超长历史记录片段。".repeat(3200);

    // 1. 工作流编排器
    let orch_flow_id = "flow-p2-hint-orch";
    let orch_env = TestEnv::new("p2-hint-orch", orch_flow_id, base_workflow_yaml()).await;
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "ho-a-1".into(),
            reply: huge_reply.clone(),
        },
    );
    orch_env
        .orch
        .chat_with_orchestrator_with_strategy(
            orch_flow_id,
            "生成超长编排记录",
            &[],
            Some("stub-a"),
            None,
            None,
            HandoffStrategy::Auto,
            None,
        )
        .await
        .unwrap();
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "ho-b-1".into(),
            reply: "编排已切换".into(),
        },
    );
    orch_env
        .orch
        .chat_with_orchestrator_with_strategy(
            orch_flow_id,
            "切到B",
            &[],
            Some("stub-b"),
            None,
            None,
            HandoffStrategy::Auto,
            None,
        )
        .await
        .unwrap();
    let orch_calls = recorded_calls();
    assert!(
        orch_calls[1].prompt.contains("zf history read --limit 10"),
        "编排器截断交接应包含 zf history read --limit 10"
    );
    assert!(orch_calls[1].prompt.contains("handoff-snapshots"));
    orch_env.shutdown().await;

    // 2. 普通对话
    reset_harness();
    let plain_flow_id = "flow-p2-hint-plain";
    let snaps = Arc::new(Mutex::new(Vec::new()));
    let plain_env = new_plain_chat_test_env("p2-hint-plain", plain_flow_id, snaps).await;
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "hp-a-1".into(),
            reply: huge_reply,
        },
    );
    plain_env
        .orch
        .chat_with_plain_runtime(plain_flow_id, "生成超长普通对话", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "hp-b-1".into(),
            reply: "普通对话已切换".into(),
        },
    );
    plain_env
        .orch
        .chat_with_plain_runtime(plain_flow_id, "切到B", &[], Some("stub-b"), None, None, None)
        .await
        .unwrap();
    let plain_calls = recorded_calls();
    assert!(
        !plain_calls[1].prompt.contains("zf history read"),
        "普通对话应保持中性，不应包含 zf history read CLI 术语"
    );
    assert!(plain_calls[1].prompt.contains("handoff-snapshots"));
    plain_env.shutdown().await;

    match prev_home {
        Some(v) => std::env::set_var("ZEROFLOW_HOME", v),
        None => std::env::remove_var("ZEROFLOW_HOME"),
    }
}

/// 回归测试：复现 `A -> (B 撤回重发) -> B -> A` 场景。
/// 撤回第 2 轮 B 时只作废受污染的 B 句柄，保留干净的第 1 轮 A 句柄；
/// 重发 B 后再切回 A，应走 `delta_resume` 复用 A 原生会话并仅同步缺席增量，不重复重发 A 已包含的对话。
#[tokio::test]
async fn plain_chat_revert_turn2_preserves_turn1_handle_and_uses_delta_on_return() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-plain-revert-delta";
    let snaps = Arc::new(Mutex::new(Vec::new()));
    let env = new_plain_chat_test_env("plain-rev-delta", flow_id, snaps).await;

    // 第 1 轮：stub-a 建立原生会话
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "rev-a-1".into(),
            reply: "TURN1_A_SECRET".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "TURN1_A_USER", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();

    // 第 2 轮（首次）：切到 stub-b 完成
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "rev-b-1".into(),
            reply: "TURN2_B_ABORTED_DRAFT".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "TURN2_B_OLD", &[], Some("stub-b"), None, None, None)
        .await
        .unwrap();

    // 撤回第 2 轮 B 消息
    let items_before = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let t2_human = items_before
        .iter()
        .find(|i| i.role == "human" && i.content == "TURN2_B_OLD")
        .expect("应存在第 2 轮 B 的 human 记录");
    env.orch
        .revert_orchestrator_turn(flow_id, t2_human.id)
        .await
        .unwrap();

    // 断言：仅清除 stub-b，stub-a 原生句柄必须保留
    let binding_after_revert = env
        .store
        .get_session_runtime_binding(flow_id, "_orchestrator")
        .unwrap()
        .expect("回退后应保留 binding 记录");
    assert_eq!(binding_after_revert.active_runtime_id.as_deref(), Some("stub-a"));
    assert!(
        !binding_after_revert.handles.contains_key("stub-b"),
        "回退被删轮次中的 stub-b 句柄应被清除"
    );
    assert_eq!(
        binding_after_revert
            .handles
            .get("stub-a")
            .map(|h| h.vendor_session_id.as_str()),
        Some("rev-a-1"),
        "第 1 轮干净的 stub-a 句柄必须保留"
    );
    assert_eq!(
        env.store
            .get_flow(flow_id)
            .unwrap()
            .orchestrator_session_id
            .as_deref(),
        Some("rev-a-1"),
        "flows.orchestrator_session_id 应回指保留的 stub-a 句柄"
    );

    // 第 2 轮（重发）：再次切到 stub-b
    push_action(
        "stub-b",
        StubAction::Succeed {
            session_id: "rev-b-2".into(),
            reply: "TURN2_B_NEW_PROGRESS".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "TURN2_B_NEW", &[], Some("stub-b"), None, None, None)
        .await
        .unwrap();

    // 第 3 轮：切回 stub-a，应命中 DeltaResumeHandoff
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "rev-a-1".into(),
            reply: "TURN3_A_DELTA_OK".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "继续", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 4);
    let return_call = &calls[3];
    assert_eq!(return_call.runtime_id, "stub-a");
    assert_eq!(
        return_call.resume_session_id.as_deref(),
        Some("rev-a-1"),
        "切回 stub-a 必须复用保留的第 1 轮原生会话 rev-a-1"
    );
    assert!(
        return_call.prompt.contains("上下文增量同步开始"),
        "切回 stub-a 应使用 Delta 增量同步模板，实际:\n{}",
        return_call.prompt
    );
    assert!(
        return_call.prompt.contains("TURN2_B_NEW_PROGRESS"),
        "Delta 增量应包含缺席期间 stub-b 的新进展"
    );
    assert!(
        !return_call.prompt.contains("TURN1_A_SECRET"),
        "Delta 增量不得重复发送 stub-a 原生会话已包含的第 1 轮回复"
    );

    let items_final = env
        .store
        .list_transcript_items(flow_id, Some("orchestrator"), None)
        .unwrap();
    let return_divider = items_final
        .iter()
        .rev()
        .find(|i| is_runtime_switch_item(i))
        .expect("切回 stub-a 应存在切换分割线");
    let sw_meta: serde_json::Value = serde_json::from_str(&return_divider.metadata_json).unwrap();
    assert_eq!(sw_meta["runtime_switch"]["handoff_mode"], "delta_resume");

    env.shutdown().await;
}

/// 普通对话模式：必须禁用原生提问工具、挂载 `zeroflow-ui` MCP（ask+permission）、
/// 注入 `zf` 工具路径（`PATH`/`ZF_BIN`/`zf_bin_path`）与内置规范技能 `zf-chat`。
#[tokio::test]
async fn plain_chat_mounts_zeroflow_ui_mcp_zf_path_skill_and_disallows_native_ask() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-plain-ui-mcp-1";
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let env = new_plain_chat_test_env("plain-ui-mcp", flow_id, snapshots).await;

    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "plain-ui-sess-1".into(),
            reply: "PLAIN_UI_OK".into(),
        },
    );
    env.orch
        .chat_with_plain_runtime(flow_id, "帮我评估架构方案", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();

    let calls = recorded_calls();
    assert_eq!(calls.len(), 1);
    let call = &calls[0];

    // 1. 禁用全部运行时原生提问工具，同时保持普通对话开发自由度
    assert!(call.allow_shell);
    assert!(call.allow_file_write);
    for tool in ["AskUserQuestion", "ask_user", "question", "request_user_input", "ask_human"] {
        assert!(
            call.disallowed_tools.iter().any(|t| t == tool),
            "普通对话必须禁用原生提问工具 `{tool}`，实际: {:?}",
            call.disallowed_tools
        );
    }

    // 2. 接入 zeroflow-ui MCP（同时暴露 zf_ask 与 zf_permission_request）
    assert!(
        call.mcp_server_ids
            .iter()
            .any(|id| id == zf_contracts::CORE_UI_MCP_ID),
        "普通对话必须接入 zeroflow-ui MCP，实际: {:?}",
        call.mcp_server_ids
    );
    assert_eq!(
        call.mcp_ui_args,
        vec![
            "ui-mcp".to_string(),
            "--tools".to_string(),
            "ask,permission".to_string()
        ]
    );

    // 3. 注入 zf 工具路径与非工作流安全标志（仅禁原生提问，不误伤普通对话正常读写与子代理）
    assert!(!call.zf_bin_path.trim().is_empty(), "zf_bin_path 不得为空");
    assert_eq!(call.env_map.get("ZF_BIN").map(String::as_str), Some(call.zf_bin_path.as_str()));
    assert_eq!(call.env_map.get("ZF_DISALLOW_NATIVE_ASK").map(String::as_str), Some("1"));
    assert_eq!(call.env_map.get("ZF_READONLY_ZEROFLOW").map(String::as_str), Some("0"));
    assert_eq!(call.env_map.get("ZF_DISALLOW_NATIVE_SUBAGENT").map(String::as_str), Some("0"));
    assert_eq!(call.env_map.get("ZF_PROTECT_SECRETS").map(String::as_str), Some("0"));
    assert!(call.env_map.get("ZF_SOCKET").is_some_and(|s| !s.is_empty()));
    assert!(call.env_map.get("ZF_RUN_TOKEN").is_some_and(|s| !s.is_empty()));

    // 4. 挂载内置规范技能 `zf-chat` 及轻量系统提示词引导
    assert_eq!(call.skill_roots_count, 1, "普通对话应挂载内置 zf-chat 技能根");
    assert!(
        call.system_prompt.contains("zf-chat")
            && call.system_prompt.contains("zf_ask")
            && call.system_prompt.contains("zf_permission_request"),
        "普通对话系统提示词应包含 zf-chat 与 zf_ask/zf_permission_request 引导，实际:\n{}",
        call.system_prompt
    );

    env.shutdown().await;
}

#[tokio::test]
async fn plain_chat_silent_eof_fails_cleanly_and_evicts_session() {
    let _guard = test_serial_lock().lock().await;
    reset_harness();

    let flow_id = "flow-plain-silent-eof-1";
    let snapshots = Arc::new(Mutex::new(Vec::new()));
    let env = new_plain_chat_test_env("plain-silent-eof", flow_id, snapshots).await;

    push_action(
        "stub-a",
        StubAction::SilentEof {
            session_id: "plain-eof-sess-1".into(),
            partial_reply: Some("半截输出".into()),
        },
    );
    let rec = env
        .orch
        .chat_with_plain_runtime(flow_id, "测试静默断流", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();
    let meta: serde_json::Value =
        serde_json::from_str(&rec.metadata_json).expect("解析静默 EOF metadata_json");
    assert_eq!(rec.role, "system", "静默 EOF 不得记为正常 assistant 回复");
    assert_eq!(
        meta.get("exit_status").and_then(|v| v.as_str()),
        Some("failed"),
        "静默 EOF 必须标记 exit_status=failed，实际: {}",
        meta
    );
    assert_eq!(
        meta.get("is_error").and_then(|v| v.as_bool()),
        Some(true),
        "静默 EOF 必须标记 is_error=true，实际: {}",
        meta
    );
    assert!(
        meta.get("error_message")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.contains("未收到正常完成信号")),
        "静默 EOF 应写入明确断流错误信息，实际: {}",
        meta
    );

    // 下一轮应重建全新会话而非复用或续接已断流句柄
    push_action(
        "stub-a",
        StubAction::Succeed {
            session_id: "plain-eof-sess-2".into(),
            reply: "RECOVERY_OK".into(),
        },
    );
    let rec2 = env
        .orch
        .chat_with_plain_runtime(flow_id, "断流后继续", &[], Some("stub-a"), None, None, None)
        .await
        .unwrap();
    assert_eq!(rec2.role, "assistant");
    assert_eq!(rec2.content, "RECOVERY_OK");
    let calls = recorded_calls();
    assert_eq!(calls.len(), 2);
    assert!(
        calls[1].resume_session_id.is_none(),
        "断流失败轮次不得提交会话句柄，实际 resume_session_id={:?}",
        calls[1].resume_session_id
    );

    env.shutdown().await;
}

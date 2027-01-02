//! Phase 3A Task 6：`zf-orchestrator` 全链路事件消费与 7 项原生编排操作核心不变量单元测试。
//!
//! 零 `sleep`，全部使用确定性通道与 `Notify` 同步；严格使用隔离临时目录，绝不触碰真实 `$ZF_HOME`。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use tokio::sync::{mpsc, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, AuthState, AuthStatus, CheckpointRef, CompactionPhase,
    CompactionStatusEvent, ContextUsageSnapshot, EnvPair, FileDiffEntry, ForkRequest, ForkResult,
    HookCapabilities, OptionPatch, OptionUpdateOutcome, PermissionEnforcement,
    PermissionModeDescriptor, PermissionReply, QueueDeliveryMode, RewindAction, RewindRequest,
    RewindResult, RewindSupport, RuntimeCapability, RuntimeInfo, SessionHealth, SessionOpenSpec,
    SideQuestionMode, SideQuestionRequest, SideQuestionResult, SideQuestionTurn,
    SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TextChunkEvent, TransportMode,
    TurnDiffEvent, TurnRequest, TurnTerminalEvent,
};
use zf_engine::WorkflowEngine;
use zf_host::{RunTokenSigner, StaticPlugin, ZeroFlowZpfHost};
use zf_store::{FlowRecord, NewTranscriptItem, RuntimeConfigRecord, Store, WorkspaceRecord};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::{Call, HostContext, Plugin, Reply};

use crate::orchestrator::{AgentStreamDelta, OrchestratorService};
use crate::orchestrator_native_ops::{
    FlowRuntimeV3State, ForkOrchestratorOutcome, QueueModesSnapshot, RewindOrchestratorOutcome,
    SideQuestionOutcome,
};

const NATIVE_OPS_STUB_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.native-ops-v3"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.runtime" = "^3.2"

[[provides]]
interface = "zeroflow.runtime/adapter@3.2.0"
attributes = { runtime = "native-ops-v3" }
"#;

#[derive(Clone)]
struct RecordedCompactCall {
    instructions: Option<String>,
}

#[derive(Clone)]
struct RecordedFollowupCall {
    message: String,
    attachments: Vec<AttachmentItem>,
}

#[derive(Clone)]
struct RecordedQueueConfigCall {
    steering_mode: Option<QueueDeliveryMode>,
    followup_mode: Option<QueueDeliveryMode>,
    clear: bool,
}

enum TurnScript {
    Auto {
        session_id: String,
        events: Vec<AgentEvent>,
        reply: String,
    },
    HoldUntilRelease {
        session_id: String,
        reply: String,
        started: Arc<Notify>,
        release: Arc<Notify>,
    },
    Fail {
        error: String,
    },
}

struct StubBehavior {
    opened_specs: Vec<SessionOpenSpec>,
    started_turns: Vec<TurnRequest>,
    turn_scripts: VecDeque<TurnScript>,
    compact_calls: Vec<RecordedCompactCall>,
    compact_events: Vec<AgentEvent>,
    compact_result: Result<(), String>,
    compact_close_stream_before_return: bool,
    compact_stream_closed: Option<Arc<Notify>>,
    compact_delay_release: Option<Arc<Notify>>,
    auto_compaction_calls: Vec<bool>,
    rewind_calls: Vec<RewindRequest>,
    rewind_results: VecDeque<Result<RewindResult, String>>,
    fork_calls: Vec<ForkRequest>,
    fork_results: VecDeque<Result<ForkResult, String>>,
    side_question_calls: Vec<SideQuestionRequest>,
    side_question_result: Result<SideQuestionResult, String>,
    followup_calls: Vec<RecordedFollowupCall>,
    queue_config_calls: Vec<RecordedQueueConfigCall>,
    live_session_diff: Result<Option<TurnDiffEvent>, String>,
    closed_main_sessions: usize,
    closed_ephemeral_sessions: usize,
}

impl Default for StubBehavior {
    fn default() -> Self {
        Self {
            opened_specs: Vec::new(),
            started_turns: Vec::new(),
            turn_scripts: VecDeque::new(),
            compact_calls: Vec::new(),
            compact_events: Vec::new(),
            compact_result: Ok(()),
            compact_close_stream_before_return: false,
            compact_stream_closed: None,
            compact_delay_release: None,
            auto_compaction_calls: Vec::new(),
            rewind_calls: Vec::new(),
            rewind_results: VecDeque::new(),
            fork_calls: Vec::new(),
            fork_results: VecDeque::new(),
            side_question_calls: Vec::new(),
            side_question_result: Ok(SideQuestionResult {
                answer: "原生支线回答".into(),
                model_id: Some("native-model".into()),
            }),
            followup_calls: Vec::new(),
            queue_config_calls: Vec::new(),
            live_session_diff: Ok(None),
            closed_main_sessions: 0,
            closed_ephemeral_sessions: 0,
        }
    }
}

fn native_ops_registry() -> &'static StdMutex<HashMap<String, Arc<StdMutex<StubBehavior>>>> {
    static REG: OnceLock<StdMutex<HashMap<String, Arc<StdMutex<StubBehavior>>>>> = OnceLock::new();
    REG.get_or_init(|| StdMutex::new(HashMap::new()))
}

struct NativeOpsSession {
    state: Arc<StdMutex<StubBehavior>>,
    is_ephemeral: bool,
    event_tx: StdMutex<Option<mpsc::UnboundedSender<AgentEvent>>>,
    event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    turn_seq: AtomicU64,
}

impl NativeOpsSession {
    fn new(state: Arc<StdMutex<StubBehavior>>, is_ephemeral: bool) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        Self {
            state,
            is_ephemeral,
            event_tx: StdMutex::new(Some(tx)),
            event_rx: StdMutex::new(Some(rx)),
            turn_seq: AtomicU64::new(1),
        }
    }

    fn current_tx(&self) -> Option<mpsc::UnboundedSender<AgentEvent>> {
        self.event_tx.lock().unwrap().clone()
    }

    fn send_event(&self, ev: AgentEvent) {
        if let Some(tx) = self.current_tx() {
            let _ = tx.send(ev);
        }
    }

    fn close_event_stream(&self) {
        let _ = self.event_tx.lock().unwrap().take();
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for NativeOpsSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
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

    async fn start_turn(&self, turn: TurnRequest) -> zpf_sdk::Result<WitResult<String, String>> {
        let seq = self.turn_seq.fetch_add(1, Ordering::SeqCst);
        let turn_id = format!("turn-{seq}");
        let script = {
            let mut st = self.state.lock().unwrap();
            st.started_turns.push(turn);
            st.turn_scripts.pop_front()
        };
        let Some(tx) = self.current_tx() else {
            return Ok(WitResult::Err("事件流已关闭".into()));
        };
        let tid = turn_id.clone();
        match script {
            Some(TurnScript::Auto {
                session_id,
                events,
                reply,
            }) => {
                tokio::spawn(async move {
                    if !session_id.is_empty() {
                        let _ = tx.send(AgentEvent::SessionBound(session_id));
                    }
                    for ev in events {
                        let _ = tx.send(ev);
                    }
                    let _ = tx.send(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        delta: reply.clone(),
                    }));
                    let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                        turn_id: tid,
                        summary: Some(reply),
                        error: None,
                        interrupted: false,
                    }));
                });
            }
            Some(TurnScript::HoldUntilRelease {
                session_id,
                reply,
                started,
                release,
            }) => {
                tokio::spawn(async move {
                    if !session_id.is_empty() {
                        let _ = tx.send(AgentEvent::SessionBound(session_id));
                    }
                    started.notify_one();
                    release.notified().await;
                    let _ = tx.send(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        delta: reply.clone(),
                    }));
                    let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                        turn_id: tid,
                        summary: Some(reply),
                        error: None,
                        interrupted: false,
                    }));
                });
            }
            Some(TurnScript::Fail { error }) => {
                tokio::spawn(async move {
                    let _ = tx.send(AgentEvent::TurnFailed(TurnTerminalEvent {
                        turn_id: tid,
                        summary: None,
                        error: Some(error),
                        interrupted: false,
                    }));
                });
            }
            None => {
                tokio::spawn(async move {
                    let _ = tx.send(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: tid.clone(),
                        subagent_id: None,
                        delta: "default-reply".into(),
                    }));
                    let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                        turn_id: tid,
                        summary: Some("default-reply".into()),
                        error: None,
                        interrupted: false,
                    }));
                });
            }
        }
        Ok(WitResult::Ok(turn_id))
    }

    async fn steer_turn(
        &self,
        _turn_id: String,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn interrupt_turn(
        &self,
        turn_id: String,
        _force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        self.send_event(AgentEvent::TurnFailed(TurnTerminalEvent {
            turn_id,
            summary: None,
            error: Some("interrupted".into()),
            interrupted: true,
        }));
        Ok(WitResult::Ok(()))
    }

    async fn respond_permission(
        &self,
        _request_id: String,
        _reply: PermissionReply,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn respond_user_input(
        &self,
        _request_id: String,
        _answers_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn update_options(
        &self,
        _patch: OptionPatch,
    ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
        Ok(WitResult::Ok(OptionUpdateOutcome::AppliedLive))
    }

    async fn compact(&self, instructions: Option<String>) -> zpf_sdk::Result<WitResult<(), String>> {
        let (events, result, close_early, stream_closed, delay_release) = {
            let mut st = self.state.lock().unwrap();
            st.compact_calls.push(RecordedCompactCall { instructions });
            (
                st.compact_events.clone(),
                st.compact_result.clone(),
                st.compact_close_stream_before_return,
                st.compact_stream_closed.clone(),
                st.compact_delay_release.clone(),
            )
        };
        for ev in events {
            self.send_event(ev);
        }
        if close_early {
            self.close_event_stream();
            if let Some(notify) = stream_closed {
                notify.notify_one();
            }
        }
        if let Some(release) = delay_release {
            release.notified().await;
        }
        Ok(match result {
            Ok(()) => WitResult::Ok(()),
            Err(e) => WitResult::Err(e),
        })
    }

    async fn stop_subagent(&self, _subagent_id: String) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn fork(&self, req: ForkRequest) -> zpf_sdk::Result<WitResult<ForkResult, String>> {
        let mut st = self.state.lock().unwrap();
        st.fork_calls.push(req.clone());
        let res = st
            .fork_results
            .pop_front()
            .unwrap_or_else(|| {
                Ok(ForkResult {
                    session_id: if req.ephemeral {
                        "sid-ephemeral-1".into()
                    } else {
                        "sid-forked-1".into()
                    },
                    ephemeral: req.ephemeral,
                })
            });
        Ok(match res {
            Ok(v) => WitResult::Ok(v),
            Err(e) => WitResult::Err(e),
        })
    }

    async fn rewind(&self, req: RewindRequest) -> zpf_sdk::Result<WitResult<RewindResult, String>> {
        let mut st = self.state.lock().unwrap();
        st.rewind_calls.push(req);
        let res = st.rewind_results.pop_front().unwrap_or_else(|| {
            Ok(RewindResult {
                new_session_id: None,
                files_reverted: false,
                staged: false,
                reverted_files: Vec::new(),
                summary: None,
            })
        });
        Ok(match res {
            Ok(v) => WitResult::Ok(v),
            Err(e) => WitResult::Err(e),
        })
    }

    async fn enqueue_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state
            .lock()
            .unwrap()
            .followup_calls
            .push(RecordedFollowupCall {
                message,
                attachments,
            });
        Ok(WitResult::Ok(()))
    }

    async fn configure_queue(
        &self,
        steering_mode: Option<QueueDeliveryMode>,
        followup_mode: Option<QueueDeliveryMode>,
        clear: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state
            .lock()
            .unwrap()
            .queue_config_calls
            .push(RecordedQueueConfigCall {
                steering_mode,
                followup_mode,
                clear,
            });
        Ok(WitResult::Ok(()))
    }

    async fn set_auto_compaction(&self, enabled: bool) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state.lock().unwrap().auto_compaction_calls.push(enabled);
        Ok(WitResult::Ok(()))
    }

    async fn ask_side_question(
        &self,
        req: SideQuestionRequest,
    ) -> zpf_sdk::Result<WitResult<SideQuestionResult, String>> {
        let mut st = self.state.lock().unwrap();
        st.side_question_calls.push(req);
        Ok(match st.side_question_result.clone() {
            Ok(v) => WitResult::Ok(v),
            Err(e) => WitResult::Err(e),
        })
    }

    async fn get_session_diff(&self) -> zpf_sdk::Result<WitResult<Option<TurnDiffEvent>, String>> {
        let res = self.state.lock().unwrap().live_session_diff.clone();
        Ok(match res {
            Ok(v) => WitResult::Ok(v),
            Err(e) => WitResult::Err(e),
        })
    }

    async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
        Ok(SessionHealth {
            alive: true,
            busy: false,
            has_active_background_work: false,
            pending_permission_count: 0,
        })
    }

    async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
        let mut st = self.state.lock().unwrap();
        if self.is_ephemeral {
            st.closed_ephemeral_sessions += 1;
        } else {
            st.closed_main_sessions += 1;
        }
        Ok(WitResult::Ok(()))
    }
}

struct NativeOpsAdapter;

#[zpf_sdk::async_trait]
impl Adapter for NativeOpsAdapter {
    async fn probe(&self) -> zpf_sdk::Result<RuntimeInfo> {
        Ok(RuntimeInfo {
            id: "native-ops-v3".into(),
            display_name: "Native Ops V3".into(),
            cli_version: Some("1.0.0".into()),
            binary_path: None,
            online: true,
            auth: AuthStatus {
                state: AuthState::Authenticated,
                account_label: None,
                auth_method: None,
                login_hint: None,
            },
            status_message: None,
            capabilities: RuntimeCapability {
                transport: TransportMode::NativeStream,
                supports_resume: true,
                supports_fork: true,
                supports_followup: true,
                steering: SteeringMode::InjectLive,
                supports_mcp: false,
                supports_tool_policy: true,
                supports_reasoning_effort: true,
                supports_compact: true,
                supports_compact_instructions: true,
                supports_context_usage: true,
                supports_orthogonal_plan: false,
                supports_native_subagents: false,
                supports_stop_subagent: false,
                supports_live_option_update: true,
                supports_live_permission_callback: false,
                supports_user_input_callback: false,
                skill_delivery: SkillDeliveryMode::NativeRoots,
                instructions_each_start: false,
                hooks: HookCapabilities {
                    pre_tool_use: false,
                    post_tool_use: false,
                    session_start: false,
                    pre_compact: false,
                },
                rewind: RewindSupport::HistoryAndFiles,
                supports_staged_rewind: true,
                side_question: SideQuestionMode::Native,
                supports_turn_diff: true,
                supports_auto_compaction_toggle: true,
                supports_native_followup_queue: true,
                supports_queue_mode: true,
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
            models: Vec::new(),
            slash_commands: Vec::<SlashCommandDescriptor>::new(),
        })
    }

    async fn probe_with_config(
        &self,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> zpf_sdk::Result<RuntimeInfo> {
        self.probe().await
    }

    async fn probe_commands(
        &self,
        _cwd: Option<String>,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> zpf_sdk::Result<Vec<SlashCommandDescriptor>> {
        Ok(Vec::new())
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> zpf_sdk::Result<WitResult<AgentSession, String>> {
        let state = native_ops_registry()
            .lock()
            .unwrap()
            .get(&spec.cwd)
            .cloned()
            .expect("测试必须先注册对应 cwd 的 StubBehavior");
        let is_ephemeral = spec.tool_policy.disallowed_tools.iter().any(|t| t == "*")
            && !spec.tool_policy.allow_shell
            && !spec.tool_policy.allow_file_write;
        state.lock().unwrap().opened_specs.push(spec);
        Ok(WitResult::Ok(AgentSession::local(NativeOpsSession::new(
            state,
            is_ephemeral,
        ))))
    }
}

struct NativeOpsPlugin {
    server: AdapterServer<NativeOpsAdapter>,
}

#[zpf_sdk::async_trait]
impl Plugin for NativeOpsPlugin {
    async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "native-ops-v3")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, NativeOpsAdapter),
        })
    }

    async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(
        &self,
        call: Call,
        end: zpf_sdk::StreamEnd,
    ) -> zpf_sdk::Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

static NATIVE_OPS_PLUGIN: StaticPlugin =
    zpf_sdk::static_plugin::<NativeOpsPlugin>(NATIVE_OPS_STUB_MANIFEST);

struct RegistryCleanup(String);
impl Drop for RegistryCleanup {
    fn drop(&mut self) {
        native_ops_registry().lock().unwrap().remove(&self.0);
    }
}

struct TestHarness {
    _dir: tempfile::TempDir,
    _cleanup: RegistryCleanup,
    store: Store,
    orch: OrchestratorService,
    flow_id: String,
    state: Arc<StdMutex<StubBehavior>>,
    flow_updated_count: Arc<AtomicUsize>,
}

fn scan_json_for_caps(caps: serde_json::Value) -> String {
    serde_json::json!({
        "capabilities": caps,
        "permission_modes": [
            { "id": "default", "label": "Default", "rank": 1, "is_plan": false, "enforcement": "native", "requires_restart": false }
        ]
    })
    .to_string()
}

fn base_caps_json() -> serde_json::Value {
    serde_json::json!({
        "transport": "native-stream",
        "supports_resume": true,
        "supports_fork": true,
        "supports_followup": true,
        "steering": "inject-live",
        "supports_mcp": false,
        "supports_tool_policy": true,
        "supports_reasoning_effort": true,
        "supports_compact": true,
        "supports_compact_instructions": true,
        "supports_context_usage": true,
        "supports_live_option_update": true,
        "skill_delivery": "native-roots",
        "hooks": {
            "pre_tool_use": false,
            "post_tool_use": false,
            "session_start": false,
            "pre_compact": false
        },
        "rewind": "history-and-files",
        "supports_staged_rewind": true,
        "side_question": "native",
        "supports_turn_diff": true,
        "supports_auto_compaction_toggle": true,
        "supports_native_followup_queue": true,
        "supports_queue_mode": true
    })
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf()
}

async fn setup_harness(is_plain_chat: bool, caps: serde_json::Value) -> TestHarness {
    let dir = tempfile::tempdir().unwrap();
    let ws_root = dir.path().join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let zpf_dir = dir.path().join("zpf");
    std::fs::create_dir_all(&zpf_dir).unwrap();
    let market_dir = zpf_dir.join("market");
    let store = Store::open(&dir.path().join("host.db")).unwrap();
    let now = chrono::Utc::now().to_rfc3339();
    let ws_id = "ws-native-ops";
    let runtime_id = "native-ops-v3";

    store
        .upsert_workspace(&WorkspaceRecord {
            id: ws_id.into(),
            name: "NativeOps".into(),
            root_path: ws_root.display().to_string(),
            default_runtime: runtime_id.into(),
            default_model: Some("test-model".into()),
            default_reasoning_effort: None,
            max_concurrency: 3,
            skills: Vec::new(),
            mcps: Vec::new(),
            hooks: Vec::new(),
            cli_tools: Vec::new(),
            env: BTreeMap::new(),
            worktree_config: Default::default(),
            created_at: now.clone(),
        })
        .unwrap();

    store
        .upsert_runtime_config(&RuntimeConfigRecord {
            runtime_id: runtime_id.into(),
            adapter_id: runtime_id.into(),
            display_name: "Native Ops V3".into(),
            enabled: true,
            binary_path: None,
            default_model: Some("test-model".into()),
            default_reasoning_effort: None,
            env: BTreeMap::new(),
            extra_args: Vec::new(),
            cached_scan_json: Some(scan_json_for_caps(caps)),
            last_scanned_at: Some(now.clone()),
            updated_at: now.clone(),
        })
        .unwrap();

    let engine = WorkflowEngine::new(ws_id, "NativeOps", &ws_root, &repo_root(), store.clone())
        .unwrap();
    let flow_id = format!(
        "flow-native-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    if is_plain_chat {
        store
            .insert_flow(&FlowRecord {
                flow_id: flow_id.clone(),
                workspace_id: ws_id.into(),
                workflow_id: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_ID.into(),
                workflow_name: "普通对话".into(),
                workflow_version: "1".into(),
                status: "running".into(),
                workflow_yaml: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_YAML.into(),
                inputs_json: "{}".into(),
                created_at: now.clone(),
                updated_at: now,
                ..Default::default()
            })
            .unwrap();
    } else {
        let wf_yaml = r#"
schema: zeroflow/v1
id: native-ops-wf
name: 原生能力测试工作流
version: 1.0.0
orchestrator:
  agent: builtins/agents/orchestrator.md
  runtime: native-ops-v3
  model: test-model
shared:
  runtime: native-ops-v3
  model: test-model
nodes:
  - id: plan
    order: 1
    name: 规划
    agent: zf.core/worker
"#;
        engine
            .start_flow(&flow_id, wf_yaml, serde_json::json!({ "requirement": "测试" }))
            .unwrap();
    }

    let state = Arc::new(StdMutex::new(StubBehavior::default()));
    let ws_key = ws_root.display().to_string();
    native_ops_registry()
        .lock()
        .unwrap()
        .insert(ws_key.clone(), Arc::clone(&state));
    let cleanup = RegistryCleanup(ws_key);

    let host = Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(
            &zpf_dir,
            &ws_root,
            &market_dir,
            &[("zf.test.native-ops-v3", &NATIVE_OPS_PLUGIN)],
        )
        .await
        .unwrap(),
    );
    let flow_updated_count = Arc::new(AtomicUsize::new(0));
    let count_clone = Arc::clone(&flow_updated_count);
    let orch = OrchestratorService::new(engine, host, RunTokenSigner::random(), "ipc://test", ws_id)
        .with_flow_updated_callback(Arc::new(move |_| {
            count_clone.fetch_add(1, Ordering::SeqCst);
        }));

    TestHarness {
        _dir: dir,
        _cleanup: cleanup,
        store,
        orch,
        flow_id,
        state,
        flow_updated_count,
    }
}

fn update_caps(store: &Store, caps: serde_json::Value) {
    let mut cfg = store
        .get_runtime_config("native-ops-v3")
        .unwrap()
        .unwrap();
    cfg.cached_scan_json = Some(scan_json_for_caps(caps));
    store.upsert_runtime_config(&cfg).unwrap();
}

#[tokio::test]
async fn bridge_forwards_context_usage_turn_diff_compaction_and_persists_checkpoint() {
    let h = setup_harness(true, base_caps_json()).await;
    let deltas: Arc<StdMutex<Vec<AgentStreamDelta>>> = Arc::new(StdMutex::new(Vec::new()));
    let deltas_cb = Arc::clone(&deltas);

    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-bridge-1".into(),
        events: vec![
            AgentEvent::CheckpointRecorded(CheckpointRef {
                checkpoint_id: "cp-turn-1".into(),
                turn_id: "turn-1".into(),
                user_message_id: Some("usr-uuid-1".into()),
                fingerprint: Some("fp-1".into()),
                occurrence: Some(0),
                includes_files: true,
            }),
            AgentEvent::ContextUsage(ContextUsageSnapshot {
                used_tokens: 42_000,
                context_window: 200_000,
                auto_compact_window: Some(160_000),
                cache_read_tokens: 8_000,
                cache_write_tokens: 1_500,
                breakdown_json: Some(r#"{"messages":30000,"tools":12000}"#.into()),
            }),
            AgentEvent::TurnDiff(TurnDiffEvent {
                turn_id: "turn-1".into(),
                unified_diff: Some("@@ -1 +1 @@\n-old\n+new\n".into()),
                files: vec![FileDiffEntry {
                    path: "src/lib.rs".into(),
                    old_path: None,
                    status: "modified".into(),
                    unified_diff: "@@ -1 +1 @@\n-old\n+new\n".into(),
                    additions: 1,
                    deletions: 1,
                }],
                is_cumulative: false,
            }),
            AgentEvent::CompactionStatus(CompactionStatusEvent {
                phase: CompactionPhase::Started,
                summary: None,
                error: None,
                pre_tokens: Some(42_000),
                post_tokens: None,
            }),
            AgentEvent::CompactionStatus(CompactionStatusEvent {
                phase: CompactionPhase::Completed,
                summary: Some("压缩完成".into()),
                error: None,
                pre_tokens: Some(42_000),
                post_tokens: Some(12_000),
            }),
        ],
        reply: "事件全链路已收口".into(),
    });

    h.orch
        .chat_with_plain_runtime(
            &h.flow_id,
            "第一轮测试",
            &[],
            Some("native-ops-v3"),
            None,
            None,
            Some(Arc::new(move |d| deltas_cb.lock().unwrap().push(d))),
        )
        .await
        .unwrap();

    // 1. 验证实时 AgentStreamDelta 已发出 context_usage / turn_diff / compaction_status
    let captured = deltas.lock().unwrap().clone();
    let ctx_delta = captured
        .iter()
        .find(|d| d.role == "context_usage")
        .expect("必须发出 context_usage 流式增量");
    let ctx_val: serde_json::Value = serde_json::from_str(&ctx_delta.content).unwrap();
    assert_eq!(ctx_val["used_tokens"], 42_000);
    assert_eq!(ctx_val["context_window"], 200_000);
    assert_eq!(ctx_val["auto_compact_window"], 160_000);

    let diff_delta = captured
        .iter()
        .find(|d| d.role == "turn_diff")
        .expect("必须发出 turn_diff 流式增量");
    let diff_val: serde_json::Value = serde_json::from_str(&diff_delta.content).unwrap();
    assert_eq!(diff_val["turn_id"], "turn-1");
    assert_eq!(diff_val["files"].as_array().unwrap().len(), 1);

    let comp_deltas: Vec<_> = captured
        .iter()
        .filter(|d| d.role == "compaction_status")
        .collect();
    assert_eq!(comp_deltas.len(), 2, "必须发出 started 与 completed 两段压缩事件");

    // 2. 验证落盘：RuntimeHandleEntry.context_usage、turn_diffs 与 native_checkpoint
    let v3_state: FlowRuntimeV3State = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert!(v3_state.has_native_session);
    assert_eq!(v3_state.active_runtime_id.as_deref(), Some("native-ops-v3"));
    assert_eq!(v3_state.vendor_session_id.as_deref(), Some("sid-bridge-1"));
    let saved_usage = v3_state
        .context_usage
        .expect("RuntimeHandleEntry.context_usage 必须落盘");
    assert_eq!(saved_usage.used_tokens, 42_000);
    assert_eq!(saved_usage.context_window, 200_000);
    assert_eq!(saved_usage.auto_compact_window, Some(160_000));

    let items = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    let human = items.iter().find(|i| i.role == "human").unwrap();
    let saved_cp = h
        .store
        .get_transcript_native_checkpoint(human.id)
        .unwrap()
        .expect("human transcript 必须回写 native_checkpoint");
    assert_eq!(saved_cp.checkpoint_id, "cp-turn-1");
    assert_eq!(saved_cp.user_message_id.as_deref(), Some("usr-uuid-1"));
    assert!(saved_cp.includes_files);
    assert_eq!(
        v3_state.checkpoint_ids_by_transcript.get(&human.id).map(String::as_str),
        Some("cp-turn-1")
    );

    let diffs = h.orch.get_session_turn_diffs(&h.flow_id).await.unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].turn_id, "turn-1");
    assert_eq!(diffs[0].runtime_id, "native-ops-v3");

    // 3. 验证 get_session_turn_diffs 合并存活热会话的实时 get_session_diff() 结果
    h.state.lock().unwrap().live_session_diff = Ok(Some(TurnDiffEvent {
        turn_id: "turn-live-cumulative".into(),
        unified_diff: Some("@@ -1 +1 @@\n-a\n+b\n".into()),
        files: vec![FileDiffEntry {
            path: "src/live.rs".into(),
            old_path: None,
            status: "added".into(),
            unified_diff: "+fn live() {}".into(),
            additions: 1,
            deletions: 0,
        }],
        is_cumulative: true,
    }));
    let merged_diffs = h.orch.get_session_turn_diffs(&h.flow_id).await.unwrap();
    assert_eq!(merged_diffs.len(), 2);
    assert_eq!(merged_diffs[1].turn_id, "turn-live-cumulative");
    assert!(merged_diffs[1].is_cumulative);

    // 4. 验证 Workflow 编排对话同样完整落盘 ContextUsage / TurnDiff（含空 turn_id 与实时 delta 一致归一化）/ CheckpointRecorded
    let wf_h = setup_harness(false, base_caps_json()).await;
    let wf_deltas: Arc<StdMutex<Vec<AgentStreamDelta>>> = Arc::new(StdMutex::new(Vec::new()));
    let wf_deltas_cb = Arc::clone(&wf_deltas);
    wf_h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-wf-bridge-1".into(),
        events: vec![
            AgentEvent::CheckpointRecorded(CheckpointRef {
                checkpoint_id: "cp-wf-1".into(),
                turn_id: "turn-wf-1".into(),
                user_message_id: None,
                fingerprint: None,
                occurrence: None,
                includes_files: false,
            }),
            AgentEvent::ContextUsage(ContextUsageSnapshot {
                used_tokens: 9_800,
                context_window: 128_000,
                auto_compact_window: None,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                breakdown_json: None,
            }),
            AgentEvent::TurnDiff(TurnDiffEvent {
                turn_id: String::new(),
                unified_diff: Some("+wf".into()),
                files: vec![],
                is_cumulative: false,
            }),
        ],
        reply: "工作流事件落盘完成".into(),
    });
    wf_h.orch
        .chat_with_orchestrator_opts(
            &wf_h.flow_id,
            "检查工作流事件落盘",
            None,
            None,
            None,
            Some(Arc::new(move |d| wf_deltas_cb.lock().unwrap().push(d))),
        )
        .await
        .unwrap();
    let wf_v3 = wf_h.orch.get_flow_runtime_v3_state(&wf_h.flow_id).unwrap();
    assert_eq!(wf_v3.context_usage.map(|u| u.used_tokens), Some(9_800));
    assert!(!wf_v3.checkpoint_ids_by_transcript.is_empty());
    let wf_diffs = wf_h.orch.get_session_turn_diffs(&wf_h.flow_id).await.unwrap();
    assert_eq!(wf_diffs.len(), 1);
    let wf_diff_delta = wf_deltas
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.role == "turn_diff")
        .cloned()
        .expect("Workflow 空 turn_id 的 TurnDiff 必须发出实时 delta");
    let wf_diff_delta_val: serde_json::Value =
        serde_json::from_str(&wf_diff_delta.content).unwrap();
    assert_eq!(
        wf_diff_delta_val["turn_id"].as_str(),
        Some(wf_diffs[0].turn_id.as_str()),
        "实时 turn_diff delta 与落盘 turn_diffs.turn_id 必须完全一致"
    );
    assert_eq!(wf_diffs[0].turn_id, "turn-1");
}

#[tokio::test]
async fn compact_session_invokes_native_compact_and_validates_instructions_cap() {
    let h = setup_harness(true, base_caps_json()).await;
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-compact-1".into(),
        events: Vec::new(),
        reply: "准备就绪".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "你好", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();

    // 1. 旧的 `/compact` 普通文本发送路径必须被拒绝，严禁降级成普通 prompt（PlainChat 与 Workflow 均拒绝）
    let raw_err = h
        .orch
        .chat_with_plain_runtime(
            &h.flow_id,
            "/compact 保留关键决定",
            &[],
            Some("native-ops-v3"),
            None,
            None,
            None,
        )
        .await;
    assert!(raw_err.is_err(), "PlainChat 旧的 /compact 文本发送兜底必须被拒绝");
    assert_eq!(h.state.lock().unwrap().started_turns.len(), 1);

    let wf_h = setup_harness(false, base_caps_json()).await;
    assert!(
        wf_h.orch
            .chat_with_orchestrator(&wf_h.flow_id, "/compact")
            .await
            .is_err(),
        "Workflow 旧的 /compact 文本发送兜底同样必须被拒绝"
    );
    assert!(wf_h.state.lock().unwrap().started_turns.is_empty());

    // 2. supports_compact = false 时拒绝
    let mut caps_no_compact = base_caps_json();
    caps_no_compact["supports_compact"] = serde_json::json!(false);
    caps_no_compact["supports_compact_instructions"] = serde_json::json!(false);
    update_caps(&h.store, caps_no_compact);
    assert!(h.orch.compact_orchestrator_session(&h.flow_id, None).await.is_err());
    assert!(h.state.lock().unwrap().compact_calls.is_empty());

    // 3. supports_compact = true 但 supports_compact_instructions = false：带指令拒绝，无指令放行
    let mut caps_no_inst = base_caps_json();
    caps_no_inst["supports_compact"] = serde_json::json!(true);
    caps_no_inst["supports_compact_instructions"] = serde_json::json!(false);
    update_caps(&h.store, caps_no_inst);
    assert!(h
        .orch
        .compact_orchestrator_session(&h.flow_id, Some("只保留架构结论".into()))
        .await
        .is_err());
    assert!(h.state.lock().unwrap().compact_calls.is_empty());

    // 4. 驱逐热池验证冷态自动暖启后执行原生 compact
    h.orch.warm_pool.close_all().await;
    h.state.lock().unwrap().compact_events = vec![
        AgentEvent::CompactionStatus(CompactionStatusEvent {
            phase: CompactionPhase::Completed,
            summary: Some("已压缩".into()),
            error: None,
            pre_tokens: Some(80_000),
            post_tokens: Some(15_000),
        }),
        AgentEvent::ContextUsage(ContextUsageSnapshot {
            used_tokens: 15_000,
            context_window: 200_000,
            auto_compact_window: Some(160_000),
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            breakdown_json: None,
        }),
    ];
    h.orch
        .compact_orchestrator_session(&h.flow_id, None)
        .await
        .expect("冷态下应依据绑定句柄自动暖启并执行 compact");

    // 5. 开启 supports_compact_instructions = true 时透传自定义指令
    update_caps(&h.store, base_caps_json());
    h.orch
        .compact_orchestrator_session(&h.flow_id, Some("保留数据库迁移细节".into()))
        .await
        .expect("带自定义指令的原生 compact 应成功");

    let st = h.state.lock().unwrap();
    assert_eq!(st.compact_calls.len(), 2);
    assert_eq!(st.compact_calls[0].instructions, None);
    assert_eq!(
        st.compact_calls[1].instructions.as_deref(),
        Some("保留数据库迁移细节")
    );
    assert!(
        st.opened_specs
            .iter()
            .skip(1)
            .any(|s| s.resume_session_id.as_deref() == Some("sid-compact-1")),
        "冷态压缩必须携带已有 vendor_session_id 暖启"
    );
    drop(st);

    let v3_state = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert_eq!(
        v3_state.context_usage.map(|u| u.used_tokens),
        Some(15_000),
        "压缩期间回报的 ContextUsage 应同步更新落盘"
    );
}

#[tokio::test]
async fn rewind_rejects_when_capability_is_none() {
    let mut caps = base_caps_json();
    caps["rewind"] = serde_json::json!("none");
    caps["supports_staged_rewind"] = serde_json::json!(false);
    let h = setup_harness(true, caps).await;

    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-no-rewind".into(),
        events: vec![AgentEvent::CheckpointRecorded(CheckpointRef {
            checkpoint_id: "cp-1".into(),
            turn_id: "turn-1".into(),
            user_message_id: None,
            fingerprint: None,
            occurrence: None,
            includes_files: false,
        })],
        reply: "第一轮答复".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "问题 1", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();

    let items_before = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    let human_id = items_before.iter().find(|i| i.role == "human").unwrap().id;

    // 新入口与旧兼容入口都必须直接返回 Err 且零修改 SQLite
    let err_v3 = h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, human_id, false, RewindAction::Apply)
        .await;
    assert!(err_v3.is_err(), "rewind=none 时 rewind_orchestrator_turn_v3 必须强拒");

    let err_legacy = h.orch.revert_orchestrator_turn(&h.flow_id, human_id).await;
    assert!(err_legacy.is_err(), "rewind=none 时旧 revert_orchestrator_turn 同样必须强拒");

    let items_after = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(items_after.len(), items_before.len(), "强拒后 SQLite transcript 必须原封不动");
    assert!(
        h.state.lock().unwrap().rewind_calls.is_empty(),
        "强拒前不得调用底层 session.rewind"
    );
}

#[tokio::test]
async fn rewind_history_only_rejects_revert_files_and_updates_binding_on_success() {
    let mut caps = base_caps_json();
    caps["rewind"] = serde_json::json!("history-only");
    caps["supports_staged_rewind"] = serde_json::json!(false);
    let h = setup_harness(true, caps).await;

    // 运行两轮，分别记录 checkpoint 与 turn_diff
    for (idx, sid) in [(1, "sid-hist-1"), (2, "sid-hist-1")] {
        h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
            session_id: sid.into(),
            events: vec![
                AgentEvent::CheckpointRecorded(CheckpointRef {
                    checkpoint_id: format!("cp-{idx}"),
                    turn_id: format!("turn-{idx}"),
                    user_message_id: None,
                    fingerprint: None,
                    occurrence: None,
                    includes_files: false,
                }),
                AgentEvent::TurnDiff(TurnDiffEvent {
                    turn_id: format!("turn-{idx}"),
                    unified_diff: Some(format!("diff-{idx}")),
                    files: vec![],
                    is_cumulative: false,
                }),
            ],
            reply: format!("答复 {idx}"),
        });
        h.orch
            .chat_with_plain_runtime(
                &h.flow_id,
                &format!("问题 {idx}"),
                &[],
                Some("native-ops-v3"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
    }

    let items = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(items.len(), 4);
    let t1_assistant_id = items[1].id;
    let t2_human_id = items[2].id;

    // HistoryOnly 下传 revert_files=true 或非 Apply 动作必返 Err
    assert!(h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human_id, true, RewindAction::Apply)
        .await
        .is_err());
    assert!(h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human_id, false, RewindAction::Stage)
        .await
        .is_err());
    assert_eq!(
        h.store
            .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
            .unwrap()
            .len(),
        4
    );

    // 驱逐热池验证冷态暖启 + 正常回退 + new_session_id 原地刷新 binding
    h.orch.warm_pool.close_all().await;
    h.state
        .lock()
        .unwrap()
        .rewind_results
        .push_back(Ok(RewindResult {
            new_session_id: Some("sid-hist-rewound-2".into()),
            files_reverted: false,
            staged: false,
            reverted_files: Vec::new(),
            summary: Some("已回退到第 1 轮后".into()),
        }));

    let outcome: RewindOrchestratorOutcome = h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human_id, false, RewindAction::Apply)
        .await
        .expect("HistoryOnly + revert_files=false 应成功回退");
    assert_eq!(outcome.deleted_transcript_count, 2);
    assert_eq!(outcome.new_session_id.as_deref(), Some("sid-hist-rewound-2"));
    assert!(!outcome.files_reverted);

    let remaining = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(remaining.len(), 2);
    assert_eq!(remaining[1].id, t1_assistant_id);

    let diffs = h.store.list_turn_diffs(&h.flow_id, Some("_orchestrator")).unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].turn_id, "turn-1");

    let binding = h
        .store
        .get_session_runtime_binding(&h.flow_id, "_orchestrator")
        .unwrap()
        .unwrap();
    let entry = binding.handles.get("native-ops-v3").unwrap();
    assert_eq!(entry.vendor_session_id, "sid-hist-rewound-2");
    assert_eq!(entry.synced_transcript_id, t1_assistant_id);
    assert_eq!(
        h.store.get_flow(&h.flow_id).unwrap().orchestrator_session_id.as_deref(),
        Some("sid-hist-rewound-2")
    );
}

#[tokio::test]
async fn rewind_history_and_files_supports_apply_and_staged_flow() {
    let h = setup_harness(true, base_caps_json()).await;

    for idx in 1..=2 {
        h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
            session_id: "sid-files-1".into(),
            events: vec![
                AgentEvent::CheckpointRecorded(CheckpointRef {
                    checkpoint_id: format!("cp-f-{idx}"),
                    turn_id: format!("turn-{idx}"),
                    user_message_id: Some(format!("umsg-{idx}")),
                    fingerprint: None,
                    occurrence: None,
                    includes_files: true,
                }),
                AgentEvent::ContextUsage(ContextUsageSnapshot {
                    used_tokens: idx * 25_000,
                    context_window: 200_000,
                    auto_compact_window: Some(160_000),
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    breakdown_json: None,
                }),
            ],
            reply: format!("文件答复 {idx}"),
        });
        h.orch
            .chat_with_plain_runtime(
                &h.flow_id,
                &format!("修改文件 {idx}"),
                &[],
                Some("native-ops-v3"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
    }

    let items = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    let t1_human_id = items[0].id;
    let t2_human_id = items[2].id;

    // 1. Stage：仅写 staged_rewind，不得删除 transcript
    h.state
        .lock()
        .unwrap()
        .rewind_results
        .push_back(Ok(RewindResult {
            new_session_id: None,
            files_reverted: true,
            staged: true,
            reverted_files: vec!["src/main.rs".into()],
            summary: Some("已暂存回退".into()),
        }));
    let staged = h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human_id, true, RewindAction::Stage)
        .await
        .unwrap();
    assert!(staged.staged);
    assert_eq!(staged.deleted_transcript_count, 0);
    assert_eq!(
        h.store
            .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
            .unwrap()
            .len(),
        4
    );
    let v3_staged = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert_eq!(
        v3_staged.staged_rewind.as_ref().map(|s| s.target_transcript_id),
        Some(t2_human_id)
    );

    // 2. Unrevert：清除 staged_rewind，不删 transcript；若返回 new_session_id 必须同步更新 binding/flow 并驱逐旧热槽
    h.state
        .lock()
        .unwrap()
        .rewind_results
        .push_back(Ok(RewindResult {
            new_session_id: Some("sid-files-unrev-2".into()),
            files_reverted: false,
            staged: false,
            reverted_files: Vec::new(),
            summary: Some("已恢复暂存".into()),
        }));
    let unrev = h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human_id, true, RewindAction::Unrevert)
        .await
        .unwrap();
    assert!(!unrev.staged);
    assert_eq!(unrev.deleted_transcript_count, 0);
    assert_eq!(unrev.new_session_id.as_deref(), Some("sid-files-unrev-2"));
    let v3_unrev = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert!(v3_unrev.staged_rewind.is_none());
    assert_eq!(v3_unrev.vendor_session_id.as_deref(), Some("sid-files-unrev-2"));
    assert_eq!(
        h.store.get_flow(&h.flow_id).unwrap().orchestrator_session_id.as_deref(),
        Some("sid-files-unrev-2")
    );
    assert!(
        h.orch.warm_pool.live_sessions_for_flow(&h.flow_id).is_empty(),
        "Unrevert 返回变更的 new_session_id 后必须驱逐旧热池槽位"
    );

    // 3. 再次 Stage -> Commit：正式裁剪第 2 轮 transcript 并清 staged_rewind
    h.state
        .lock()
        .unwrap()
        .rewind_results
        .push_back(Ok(RewindResult {
            new_session_id: None,
            files_reverted: true,
            staged: true,
            reverted_files: vec!["src/main.rs".into()],
            summary: None,
        }));
    h.orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human_id, true, RewindAction::Stage)
        .await
        .unwrap();

    h.state
        .lock()
        .unwrap()
        .rewind_results
        .push_back(Ok(RewindResult {
            new_session_id: None,
            files_reverted: true,
            staged: false,
            reverted_files: vec!["src/main.rs".into()],
            summary: Some("已提交回退".into()),
        }));
    let committed = h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human_id, true, RewindAction::Commit)
        .await
        .unwrap();
    assert!(!committed.staged);
    assert_eq!(committed.deleted_transcript_count, 2);
    let v3_committed = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert!(v3_committed.staged_rewind.is_none());
    assert!(
        v3_committed.context_usage.is_none(),
        "同运行时回退成功后必须清空回退前遗留的过期 context_usage"
    );
    let committed_handle = h
        .store
        .get_session_runtime_binding(&h.flow_id, "_orchestrator")
        .unwrap()
        .unwrap()
        .handles
        .get("native-ops-v3")
        .cloned()
        .unwrap();
    assert!(
        committed_handle.last_input_tokens.is_none(),
        "同运行时回退成功后必须清空过期 last_input_tokens"
    );
    assert_eq!(
        h.store
            .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
            .unwrap()
            .len(),
        2
    );

    // 4. 一步 Apply + revert_files=true 回退第 1 轮
    h.state
        .lock()
        .unwrap()
        .rewind_results
        .push_back(Ok(RewindResult {
            new_session_id: None,
            files_reverted: true,
            staged: false,
            reverted_files: vec!["src/app.rs".into()],
            summary: Some("一步回退完成".into()),
        }));
    let applied = h
        .orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t1_human_id, true, RewindAction::Apply)
        .await
        .unwrap();
    assert!(applied.files_reverted);
    assert_eq!(applied.reverted_files, vec!["src/app.rs".to_string()]);
    assert_eq!(applied.deleted_transcript_count, 2);
    assert!(h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn fork_orchestrator_turn_binds_new_native_session_id_and_rejects_unsupported() {
    // 1. PlainChat + 附件 + 原生分叉
    let h = setup_harness(true, base_caps_json()).await;
    for idx in 1..=2 {
        h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
            session_id: "sid-fork-src".into(),
            events: vec![
                AgentEvent::CheckpointRecorded(CheckpointRef {
                    checkpoint_id: format!("cp-fork-{idx}"),
                    turn_id: format!("turn-{idx}"),
                    user_message_id: Some(format!("umsg-fork-{idx}")),
                    fingerprint: None,
                    occurrence: None,
                    includes_files: false,
                }),
                AgentEvent::ContextUsage(ContextUsageSnapshot {
                    used_tokens: idx * 12_000,
                    context_window: 200_000,
                    auto_compact_window: Some(160_000),
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                    breakdown_json: None,
                }),
            ],
            reply: format!("原会话回复 {idx}"),
        });
        let atts = if idx == 1 {
            vec![crate::orchestrator::ChatAttachmentInput {
                id: "att-1".into(),
                name: "spec.txt".into(),
                mime: "text/plain".into(),
                size: 5,
                data_base64: "aGVsbG8=".into(),
                width: None,
                height: None,
                thumbnail_data_url: None,
            }]
        } else {
            Vec::new()
        };
        h.orch
            .chat_with_plain_runtime(
                &h.flow_id,
                &format!("分叉前提问 {idx}"),
                &atts,
                Some("native-ops-v3"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
    }

    let src_items = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    let t1_assistant_id = src_items[1].id;

    // supports_fork = false 时直接报错拒绝，绝不伪造拷贝分叉
    let mut caps_no_fork = base_caps_json();
    caps_no_fork["supports_fork"] = serde_json::json!(false);
    update_caps(&h.store, caps_no_fork);
    assert!(h
        .orch
        .fork_orchestrator_turn_v3(&h.flow_id, t1_assistant_id, Some("非法分支".into()))
        .await
        .is_err());
    assert_eq!(h.store.list_flows_by_workspace("ws-native-ops").unwrap().len(), 1);

    // 恢复 supports_fork = true，驱逐热池验证冷态暖启 + 原生 fork + 绑定新 session_id + 复制附件
    update_caps(&h.store, base_caps_json());
    h.orch.warm_pool.close_all().await;
    h.state
        .lock()
        .unwrap()
        .fork_results
        .push_back(Ok(ForkResult {
            session_id: "sid-forked-native-99".into(),
            ephemeral: false,
        }));

    let forked: ForkOrchestratorOutcome = h
        .orch
        .fork_orchestrator_turn_v3(&h.flow_id, t1_assistant_id, Some("方案 B 分支".into()))
        .await
        .expect("supports_fork=true 时应执行原生分叉");
    assert_eq!(forked.new_session_id, "sid-forked-native-99");
    assert_eq!(forked.copied_transcript_count, 2);
    assert_eq!(forked.copied_attachment_count, 1);
    assert_eq!(forked.flow.session_title.as_deref(), Some("方案 B 分支"));
    assert_eq!(
        forked.flow.orchestrator_session_id.as_deref(),
        Some("sid-forked-native-99")
    );

    let new_items = h
        .store
        .list_transcript_items(&forked.flow.flow_id, Some("orchestrator"), None)
        .unwrap();
    assert_eq!(new_items.len(), 2);
    let new_binding = h
        .store
        .get_session_runtime_binding(&forked.flow.flow_id, "_orchestrator")
        .unwrap()
        .expect("新分支 Flow 必须写入 session_runtime_binding");
    assert_eq!(
        new_binding.active_runtime_id.as_deref(),
        Some("native-ops-v3")
    );
    let new_handle = new_binding.handles.get("native-ops-v3").unwrap();
    assert_eq!(new_handle.vendor_session_id, "sid-forked-native-99");
    assert_eq!(new_handle.synced_transcript_id, new_items[1].id);
    assert!(new_handle.context_usage.is_none(), "历史点分叉必须清空旧末尾 context_usage");
    assert!(new_handle.last_input_tokens.is_none(), "历史点分叉必须清空旧末尾 last_input_tokens");

    // 验证向底层传递了第 1 轮检查点且非 ephemeral
    let st = h.state.lock().unwrap();
    assert_eq!(st.fork_calls.len(), 1);
    assert!(!st.fork_calls[0].ephemeral);
    assert_eq!(
        st.fork_calls[0]
            .at_checkpoint
            .as_ref()
            .map(|c| c.checkpoint_id.as_str()),
        Some("cp-fork-1")
    );
    drop(st);

    // 最新轮分叉（has_later_turns == false）必须完整继承 context_usage 与 last_input_tokens
    let t2_assistant_id = src_items[3].id;
    h.state.lock().unwrap().fork_results.push_back(Ok(ForkResult {
        session_id: "sid-forked-latest".into(),
        ephemeral: false,
    }));
    let latest_forked = h
        .orch
        .fork_orchestrator_turn_v3(&h.flow_id, t2_assistant_id, None)
        .await
        .expect("最新轮分叉应成功");
    let latest_handle = h
        .store
        .get_session_runtime_binding(&latest_forked.flow.flow_id, "_orchestrator")
        .unwrap()
        .unwrap()
        .handles
        .get("native-ops-v3")
        .cloned()
        .unwrap();
    assert_eq!(latest_handle.context_usage.as_ref().map(|u| u.used_tokens), Some(24_000));
    assert_eq!(latest_handle.last_input_tokens, Some(24_000));

    // 2. Workflow 编排会话同样支持原生分叉
    let wf_h = setup_harness(false, base_caps_json()).await;
    wf_h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-wf-src".into(),
        events: Vec::new(),
        reply: "工作流编排回复".into(),
    });
    let wf_reply = wf_h
        .orch
        .chat_with_orchestrator(&wf_h.flow_id, "帮我规划任务")
        .await
        .unwrap();
    wf_h.state
        .lock()
        .unwrap()
        .fork_results
        .push_back(Ok(ForkResult {
            session_id: "sid-wf-forked".into(),
            ephemeral: false,
        }));
    let wf_forked = wf_h
        .orch
        .fork_orchestrator_turn_v3(&wf_h.flow_id, wf_reply.id, None)
        .await
        .expect("Workflow 编排对话也应支持原生分叉");
    assert_eq!(wf_forked.new_session_id, "sid-wf-forked");
    let wf_binding = wf_h
        .store
        .get_session_runtime_binding(&wf_forked.flow.flow_id, "_orchestrator")
        .unwrap()
        .unwrap();
    assert_eq!(
        wf_binding.handles.get("native-ops-v3").unwrap().vendor_session_id,
        "sid-wf-forked"
    );
}

#[tokio::test]
async fn ask_side_question_native_and_ephemeral_fork_never_pollute_main_transcript() {
    let h = setup_harness(true, base_caps_json()).await;

    // 先跑完第 1 轮建立主会话与 binding
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-btw-main".into(),
        events: Vec::new(),
        reply: "主会话上下文已就绪".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "初始化上下文", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();

    // 1. side_question = None 时直接拒绝
    let mut caps_none = base_caps_json();
    caps_none["side_question"] = serde_json::json!("none");
    update_caps(&h.store, caps_none);
    assert!(h
        .orch
        .ask_side_question(&h.flow_id, "顺便问一句".into(), Vec::new())
        .await
        .is_err());

    // 2. Native 路由：主轮次运行中也可并发调用，且零污染主会话
    update_caps(&h.store, base_caps_json());
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    h.state
        .lock()
        .unwrap()
        .turn_scripts
        .push_back(TurnScript::HoldUntilRelease {
            session_id: "sid-btw-main".into(),
            reply: "主轮次长回复".into(),
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        });
    let orch_bg = h.orch.clone();
    let fid_bg = h.flow_id.clone();
    let main_turn_task = tokio::spawn(async move {
        orch_bg
            .chat_with_plain_runtime(&fid_bg, "长任务", &[], Some("native-ops-v3"), None, None, None)
            .await
    });
    started.notified().await;

    let items_during_turn = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap()
        .len();
    let updated_before_native = h.flow_updated_count.load(Ordering::SeqCst);

    let native_ans: SideQuestionOutcome = tokio::time::timeout(
        Duration::from_secs(3),
        h.orch.ask_side_question(
            &h.flow_id,
            "这个模块负责人是谁？".into(),
            vec![SideQuestionTurn {
                role: "user".into(),
                content: "前置追问".into(),
            }],
        ),
    )
    .await
    .expect("主轮次运行中调用 Native /btw 不得阻塞")
    .expect("Native /btw 应返回结果");
    assert_eq!(native_ans.route, "native");
    assert_eq!(native_ans.answer, "原生支线回答");
    assert_eq!(
        h.store
            .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
            .unwrap()
            .len(),
        items_during_turn,
        "Native /btw 绝不能向主 transcript_items 写入记录"
    );
    assert_eq!(
        h.flow_updated_count.load(Ordering::SeqCst),
        updated_before_native,
        "Native /btw 绝不能触发主会话 FlowUpdated"
    );

    // 放行主轮次收尾
    release.notify_one();
    main_turn_task.await.unwrap().unwrap();

    // 3. EphemeralFork 路由：校验只读无工具 ToolPolicySpec、必定 close() 且主会话零污染
    let mut caps_eph = base_caps_json();
    caps_eph["side_question"] = serde_json::json!("ephemeral-fork");
    update_caps(&h.store, caps_eph);

    let binding_before = h
        .store
        .get_session_runtime_binding(&h.flow_id, "_orchestrator")
        .unwrap()
        .unwrap();
    let items_before = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap()
        .len();
    let updated_before_eph = h.flow_updated_count.load(Ordering::SeqCst);

    h.state
        .lock()
        .unwrap()
        .fork_results
        .push_back(Ok(ForkResult {
            session_id: "sid-ephemeral-btw-1".into(),
            ephemeral: true,
        }));
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-ephemeral-btw-1".into(),
        events: Vec::new(),
        reply: "临时分叉只读回答".into(),
    });

    let eph_ans = h
        .orch
        .ask_side_question(&h.flow_id, "解释一下状态机".into(), Vec::new())
        .await
        .expect("EphemeralFork /btw 应成功");
    assert_eq!(eph_ans.route, "ephemeral-fork");
    assert_eq!(eph_ans.answer, "临时分叉只读回答");

    // 错误路径下也必须回收关闭临时会话
    h.state
        .lock()
        .unwrap()
        .fork_results
        .push_back(Ok(ForkResult {
            session_id: "sid-ephemeral-btw-2".into(),
            ephemeral: true,
        }));
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Fail {
        error: "模拟临时会话失败".into(),
    });
    assert!(h
        .orch
        .ask_side_question(&h.flow_id, "触发失败路径".into(), Vec::new())
        .await
        .is_err());

    let st = h.state.lock().unwrap();
    assert_eq!(st.fork_calls.len(), 2);
    assert!(st.fork_calls.iter().all(|f| f.ephemeral && f.at_checkpoint.is_none()));
    assert_eq!(
        st.closed_ephemeral_sessions, 2,
        "无论成功或失败路径，EphemeralFork 临时会话都必须调用 close()"
    );
    let eph_spec = st
        .opened_specs
        .iter()
        .find(|s| s.resume_session_id.as_deref() == Some("sid-ephemeral-btw-1"))
        .expect("应使用临时分叉 session_id 打开隔离短会话");
    assert!(!eph_spec.tool_policy.allow_shell);
    assert!(!eph_spec.tool_policy.allow_file_write);
    assert!(eph_spec.tool_policy.allowed_tools.is_empty());
    assert_eq!(eph_spec.tool_policy.disallowed_tools, vec!["*".to_string()]);
    assert!(eph_spec.mcp_servers.is_empty());
    assert!(eph_spec.hooks.is_empty());
    drop(st);

    // 验证主会话零污染
    assert_eq!(
        h.store
            .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
            .unwrap()
            .len(),
        items_before
    );
    assert_eq!(
        serde_json::to_value(
            h.store
                .get_session_runtime_binding(&h.flow_id, "_orchestrator")
                .unwrap()
                .unwrap()
        )
        .unwrap(),
        serde_json::to_value(&binding_before).unwrap()
    );
    assert_eq!(
        h.flow_updated_count.load(Ordering::SeqCst),
        updated_before_eph
    );
}

#[tokio::test]
async fn native_followup_queue_and_auto_compaction_validate_caps_and_persist() {
    let mut caps_disabled = base_caps_json();
    caps_disabled["supports_native_followup_queue"] = serde_json::json!(false);
    caps_disabled["supports_queue_mode"] = serde_json::json!(false);
    caps_disabled["supports_auto_compaction_toggle"] = serde_json::json!(false);
    let h = setup_harness(true, caps_disabled).await;

    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-queue-1".into(),
        events: Vec::new(),
        reply: "就绪".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "启动", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();

    // 1. 能力关闭时三项操作全部强校验拒绝
    assert!(h
        .orch
        .enqueue_native_followup(&h.flow_id, "后续指令".into(), Vec::new())
        .await
        .is_err());
    assert!(h
        .orch
        .configure_native_queue(
            &h.flow_id,
            Some(QueueDeliveryMode::All),
            Some(QueueDeliveryMode::OneAtATime),
            false,
        )
        .await
        .is_err());
    assert!(h
        .orch
        .set_orchestrator_auto_compaction(&h.flow_id, false)
        .await
        .is_err());

    // 2. 开启能力并驱逐热池验证冷态暖启 + 执行 + 持久化落盘
    update_caps(&h.store, base_caps_json());
    h.orch.warm_pool.close_all().await;

    h.orch
        .enqueue_native_followup(
            &h.flow_id,
            "补跑集成测试".into(),
            vec![AttachmentItem {
                name: "a.txt".into(),
                mime: "text/plain".into(),
                path: "/tmp/a.txt".into(),
                size_bytes: 10,
                is_image: false,
            }],
        )
        .await
        .expect("enqueue_native_followup 应成功");

    h.orch
        .configure_native_queue(
            &h.flow_id,
            Some(QueueDeliveryMode::All),
            Some(QueueDeliveryMode::OneAtATime),
            true,
        )
        .await
        .expect("configure_native_queue 应成功");

    h.orch
        .set_orchestrator_auto_compaction(&h.flow_id, false)
        .await
        .expect("set_orchestrator_auto_compaction(false) 应成功");

    let state_1 = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert_eq!(state_1.auto_compaction_enabled, Some(false));
    assert_eq!(
        state_1.queue_modes,
        QueueModesSnapshot {
            steering_mode: Some("all".into()),
            followup_mode: Some("one-at-a-time".into()),
        }
    );

    h.orch
        .set_orchestrator_auto_compaction(&h.flow_id, true)
        .await
        .expect("set_orchestrator_auto_compaction(true) 应成功");
    let state_2 = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert_eq!(state_2.auto_compaction_enabled, Some(true));

    let st = h.state.lock().unwrap();
    assert_eq!(st.followup_calls.len(), 1);
    assert_eq!(st.followup_calls[0].message, "补跑集成测试");
    assert_eq!(st.followup_calls[0].attachments.len(), 1);
    assert_eq!(st.queue_config_calls.len(), 1);
    assert_eq!(st.queue_config_calls[0].steering_mode, Some(QueueDeliveryMode::All));
    assert_eq!(
        st.queue_config_calls[0].followup_mode,
        Some(QueueDeliveryMode::OneAtATime)
    );
    assert!(st.queue_config_calls[0].clear);
    assert_eq!(st.auto_compaction_calls, vec![false, true]);
}

#[tokio::test]
async fn compact_handles_early_closed_event_stream_without_busy_loop() {
    let h = setup_harness(true, base_caps_json()).await;
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-compact-early-close".into(),
        events: Vec::new(),
        reply: "就绪".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "初始化", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();

    let stream_closed = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    {
        let mut st = h.state.lock().unwrap();
        st.compact_close_stream_before_return = true;
        st.compact_stream_closed = Some(Arc::clone(&stream_closed));
        st.compact_delay_release = Some(Arc::clone(&release));
    }

    let orch_bg = h.orch.clone();
    let fid_bg = h.flow_id.clone();
    let compact_task = tokio::spawn(async move { orch_bg.compact_orchestrator_session(&fid_bg, None).await });

    // 等待底层事件流先于 compact 返回关闭；若存在 select! 忙循环将在单线程运行时上直接饿死并超时
    tokio::time::timeout(Duration::from_secs(3), stream_closed.notified())
        .await
        .expect("compact 应触发事件流早关");
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    release.notify_one();

    tokio::time::timeout(Duration::from_secs(3), compact_task)
        .await
        .expect("事件流提前关闭后 compact 不得忙等死循环")
        .unwrap()
        .expect("compact 应正常完成返回 Ok");
    assert!(
        h.orch.warm_pool.live_sessions_for_flow(&h.flow_id).is_empty(),
        "事件流提前关闭后必须驱逐损坏的热池槽位"
    );
}

#[tokio::test]
async fn fork_rejects_missing_historical_checkpoint_and_aligns_exclusive_anchors() {
    // 1. 历史轮次缺少原生锚点时必须强拒，绝不静默降级传 at_checkpoint=None
    let h_no_cp = setup_harness(true, base_caps_json()).await;
    for idx in 1..=2 {
        h_no_cp.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
            session_id: "sid-no-cp".into(),
            events: Vec::new(),
            reply: format!("无锚点回复 {idx}"),
        });
        h_no_cp
            .orch
            .chat_with_plain_runtime(
                &h_no_cp.flow_id,
                &format!("无锚点提问 {idx}"),
                &[],
                Some("native-ops-v3"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
    }
    let items_no_cp = h_no_cp
        .store
        .list_transcript_items(&h_no_cp.flow_id, Some("orchestrator"), None)
        .unwrap();
    let err = h_no_cp
        .orch
        .fork_orchestrator_turn_v3(&h_no_cp.flow_id, items_no_cp[1].id, None)
        .await
        .expect_err("存在后续轮次且缺锚点时必须强拒");
    assert!(err.to_string().contains("缺少原生分叉锚点"));
    assert!(h_no_cp.state.lock().unwrap().fork_calls.is_empty());

    // 处于最新轮次时允许 at_checkpoint=None 全量分叉
    let latest_fork = h_no_cp
        .orch
        .fork_orchestrator_turn_v3(&h_no_cp.flow_id, items_no_cp[3].id, None)
        .await
        .expect("最新轮次无后续回合时应允许全量分叉");
    assert_eq!(latest_fork.copied_transcript_count, 4);
    assert!(h_no_cp.state.lock().unwrap().fork_calls[0].at_checkpoint.is_none());

    // 2. Codex / Agy / OpenCode 等 exclusive 锚点运行时历史分叉须传「第一个后续轮次」检查点
    let h = setup_harness(true, base_caps_json()).await;
    for idx in 1..=2 {
        h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
            session_id: "sid-excl-src".into(),
            events: vec![AgentEvent::CheckpointRecorded(CheckpointRef {
                checkpoint_id: format!("cp-excl-{idx}"),
                turn_id: format!("turn-{idx}"),
                user_message_id: Some(format!("umsg-{idx}")),
                fingerprint: None,
                occurrence: None,
                includes_files: false,
            })],
            reply: format!("回复 {idx}"),
        });
        h.orch
            .chat_with_plain_runtime(
                &h.flow_id,
                &format!("提问 {idx}"),
                &[],
                Some("native-ops-v3"),
                None,
                None,
                None,
            )
            .await
            .unwrap();
    }
    let items = h
        .store
        .list_transcript_items(&h.flow_id, Some("orchestrator"), None)
        .unwrap();
    let t1_assistant_id = items[1].id;

    for adapter_name in ["codex", "agy", "opencode"] {
        let mut cfg = h.store.get_runtime_config("native-ops-v3").unwrap().unwrap();
        cfg.adapter_id = adapter_name.into();
        h.store.upsert_runtime_config(&cfg).unwrap();
        h.orch
            .fork_orchestrator_turn_v3(&h.flow_id, t1_assistant_id, None)
            .await
            .unwrap();
        let st = h.state.lock().unwrap();
        let last_cp = st
            .fork_calls
            .last()
            .and_then(|f| f.at_checkpoint.as_ref())
            .map(|c| c.checkpoint_id.as_str());
        assert_eq!(
            last_cp,
            Some("cp-excl-2"),
            "{adapter_name} 按第 1 轮历史点分叉必须传第 2 轮锚点以保留 id <= target"
        );
    }

    // 追加第 3 轮（无原生锚点）后按第 2 轮历史点分叉：exclusive 运行时必须因后续轮次缺锚点而强拒
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-excl-src".into(),
        events: Vec::new(),
        reply: "无锚点第 3 轮".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "提问 3", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();
    let t2_assistant_id = items[3].id;
    let err_missing_next = h
        .orch
        .fork_orchestrator_turn_v3(&h.flow_id, t2_assistant_id, None)
        .await
        .expect_err("exclusive 运行时后续轮次缺锚点时必须强拒");
    assert!(err_missing_next.to_string().contains("缺少原生分叉锚点"));
}

#[tokio::test]
async fn get_flow_runtime_v3_state_isolates_checkpoints_across_clear_boundary() {
    let h = setup_harness(true, base_caps_json()).await;
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-epoch-1".into(),
        events: vec![AgentEvent::CheckpointRecorded(CheckpointRef {
            checkpoint_id: "cp-epoch-1".into(),
            turn_id: "turn-1".into(),
            user_message_id: None,
            fingerprint: None,
            occurrence: None,
            includes_files: false,
        })],
        reply: "纪元 1 回复".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "纪元 1 问题", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();
    let before_clear = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert!(!before_clear.checkpoint_ids_by_transcript.is_empty());
    assert!(before_clear
        .checkpoint_ids_by_transcript
        .values()
        .all(|v| v == "cp-epoch-1"));

    // `/clear` 后无原生会话，检查点映射必须为空（不得泄露旧纪元锚点）
    let boundary = h.orch.clear_orchestrator_session(&h.flow_id).await.unwrap();
    let after_clear = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert!(!after_clear.has_native_session);
    assert!(after_clear.checkpoint_ids_by_transcript.is_empty());
    assert!(after_clear.checkpoints_by_transcript.is_empty());

    // 新纪元对话后仅返回新纪元检查点（全部 tid > boundary.id 且无 cp-epoch-1）
    h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-epoch-2".into(),
        events: vec![AgentEvent::CheckpointRecorded(CheckpointRef {
            checkpoint_id: "cp-epoch-2".into(),
            turn_id: "turn-2".into(),
            user_message_id: None,
            fingerprint: None,
            occurrence: None,
            includes_files: false,
        })],
        reply: "纪元 2 回复".into(),
    });
    h.orch
        .chat_with_plain_runtime(&h.flow_id, "纪元 2 问题", &[], Some("native-ops-v3"), None, None, None)
        .await
        .unwrap();
    let after_new_turn = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert!(after_new_turn.has_native_session);
    assert!(!after_new_turn.checkpoint_ids_by_transcript.is_empty());
    assert!(after_new_turn
        .checkpoint_ids_by_transcript
        .iter()
        .all(|(&tid, cp_id)| tid > boundary.id && cp_id == "cp-epoch-2"));
}

#[tokio::test]
async fn legacy_session_without_binding_row_migrates_and_persists_v3_state() {
    let h = setup_harness(true, base_caps_json()).await;
    // 模拟仅持有 flows.orchestrator_session_id 且无 session_runtime_bindings 行的存量遗留会话
    h.store
        .update_flow_orchestrator_session(&h.flow_id, Some("sid-legacy-42"))
        .unwrap();
    h.store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: &h.flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "human",
            runtime_id: None,
            model_id: None,
            content: "旧版提问",
            metadata: serde_json::json!({}),
        })
        .unwrap();
    h.store
        .append_transcript_item(&NewTranscriptItem {
            flow_id: &h.flow_id,
            channel: "orchestrator",
            node_key: None,
            attempt: 1,
            role: "assistant",
            runtime_id: Some("native-ops-v3"),
            model_id: Some("test-model"),
            content: "旧版回复",
            metadata: serde_json::json!({}),
        })
        .unwrap();
    assert!(h
        .store
        .get_session_runtime_binding(&h.flow_id, "_orchestrator")
        .unwrap()
        .is_none());

    h.orch
        .set_orchestrator_auto_compaction(&h.flow_id, false)
        .await
        .unwrap();
    h.orch
        .configure_native_queue(
            &h.flow_id,
            Some(QueueDeliveryMode::All),
            Some(QueueDeliveryMode::OneAtATime),
            false,
        )
        .await
        .unwrap();
    h.state.lock().unwrap().compact_events = vec![AgentEvent::ContextUsage(ContextUsageSnapshot {
        used_tokens: 7_700,
        context_window: 200_000,
        auto_compact_window: Some(150_000),
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        breakdown_json: None,
    })];
    h.orch
        .compact_orchestrator_session(&h.flow_id, None)
        .await
        .unwrap();

    let v3 = h.orch.get_flow_runtime_v3_state(&h.flow_id).unwrap();
    assert_eq!(v3.vendor_session_id.as_deref(), Some("sid-legacy-42"));
    assert_eq!(v3.auto_compaction_enabled, Some(false));
    assert_eq!(v3.queue_modes.steering_mode.as_deref(), Some("all"));
    assert_eq!(v3.queue_modes.followup_mode.as_deref(), Some("one-at-a-time"));
    assert_eq!(v3.context_usage.map(|u| u.used_tokens), Some(7_700));
    let binding = h
        .store
        .get_session_runtime_binding(&h.flow_id, "_orchestrator")
        .unwrap()
        .expect("遗留会话写入 V3 状态后必须自动补建 session_runtime_bindings");
    assert_eq!(
        binding.handles.get("native-ops-v3").unwrap().vendor_session_id,
        "sid-legacy-42"
    );
}

#[tokio::test]
async fn workflow_cold_warmup_enforces_readonly_policy_and_blocks_cold_followup() {
    let wf_h = setup_harness(false, base_caps_json()).await;
    wf_h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
        session_id: "sid-wf-lock".into(),
        events: Vec::new(),
        reply: "工作流已就绪".into(),
    });
    let wf_reply = wf_h
        .orch
        .chat_with_orchestrator(&wf_h.flow_id, "初始化工作流会话")
        .await
        .unwrap();
    // 驱逐热池，使工作流编排会话回到冷态
    wf_h.orch.warm_pool.close_all().await;
    let specs_before = wf_h.state.lock().unwrap().opened_specs.len();

    // 1. Workflow 冷态 compact：只读无工具物理锁且用毕立即驱逐，不留存热池
    wf_h.orch
        .compact_orchestrator_session(&wf_h.flow_id, None)
        .await
        .unwrap();
    assert!(wf_h.orch.warm_pool.live_sessions_for_flow(&wf_h.flow_id).is_empty());

    // 2. Workflow 冷态 fork：临时只读会话不入热池且关闭回收
    wf_h.orch
        .fork_orchestrator_turn_v3(&wf_h.flow_id, wf_reply.id, None)
        .await
        .unwrap();
    assert!(wf_h.orch.warm_pool.live_sessions_for_flow(&wf_h.flow_id).is_empty());

    // 3. Workflow 冷态 enqueue_native_followup：绝不在缺工作流物理锁的冷态会话上放行
    let err = wf_h
        .orch
        .enqueue_native_followup(&wf_h.flow_id, "冷态投递".into(), Vec::new())
        .await
        .expect_err("冷态 Workflow 不得无锁放行原生跟进队列");
    assert!(err.to_string().contains("无存活热会话"));

    let st = wf_h.state.lock().unwrap();
    assert!(st.followup_calls.is_empty());
    assert_eq!(st.opened_specs.len(), specs_before + 2);
    for spec in &st.opened_specs[specs_before..] {
        assert!(!spec.tool_policy.allow_shell);
        assert!(!spec.tool_policy.allow_file_write);
        assert!(spec.tool_policy.allowed_tools.is_empty());
        assert_eq!(spec.tool_policy.disallowed_tools, vec!["*".to_string()]);
        assert!(spec.mcp_servers.is_empty());
        assert!(spec.hooks.is_empty());
        assert!(spec.permission_mode.is_none());
    }
    assert!(
        st.closed_ephemeral_sessions >= 2,
        "Workflow 冷态控制会话用毕必须立即关闭回收"
    );
}

#[tokio::test]
async fn rewind_cleans_codex_checkpoint_keyed_turn_diffs_and_protects_retained_under_same_ts() {
    let h = setup_harness(true, base_caps_json()).await;
    for idx in 1..=2 {
        h.state.lock().unwrap().turn_scripts.push_back(TurnScript::Auto {
            session_id: "sid-codex-diff".into(),
            events: vec![
                AgentEvent::CheckpointRecorded(CheckpointRef {
                    checkpoint_id: format!("srv-turn-{idx}"),
                    turn_id: format!("codex-turn-{idx}"),
                    user_message_id: None,
                    fingerprint: None,
                    occurrence: None,
                    includes_files: false,
                }),
                AgentEvent::TurnDiff(TurnDiffEvent {
                    turn_id: format!("srv-turn-{idx}"),
                    unified_diff: Some(format!("diff-srv-{idx}")),
                    files: vec![],
                    is_cumulative: false,
                }),
            ],
            reply: format!("Codex 回复 {idx}"),
        });
        h.orch
            .chat_with_plain_runtime(&h.flow_id, &format!("Codex 提问 {idx}"), &[], Some("native-ops-v3"), None, None, None)
            .await
            .unwrap();
    }
    let items = h.store.list_transcript_items(&h.flow_id, Some("orchestrator"), None).unwrap();
    let t2_human = &items[2];
    // 将第 1 轮 diff 的 updated_at 刻意拉齐为与第 2 轮删除起点相同，验证靠 checkpoint_id 键空间精准保护
    let mut diff1 = h.store.list_turn_diffs(&h.flow_id, Some("_orchestrator")).unwrap()
        .into_iter().find(|d| d.turn_id == "srv-turn-1").unwrap();
    diff1.updated_at = t2_human.created_at.clone();
    h.store.upsert_turn_diff(&diff1).unwrap();

    h.state.lock().unwrap().rewind_results.push_back(Ok(RewindResult {
        new_session_id: None,
        files_reverted: false,
        staged: false,
        reverted_files: Vec::new(),
        summary: None,
    }));
    h.orch
        .rewind_orchestrator_turn_v3(&h.flow_id, t2_human.id, false, RewindAction::Apply)
        .await
        .expect("Codex 键空间回退应成功");

    let diffs = h.store.list_turn_diffs(&h.flow_id, Some("_orchestrator")).unwrap();
    assert_eq!(diffs.len(), 1, "回退必须删除 srv-turn-2 并保护相同时间戳的 srv-turn-1");
    assert_eq!(diffs[0].turn_id, "srv-turn-1");
}

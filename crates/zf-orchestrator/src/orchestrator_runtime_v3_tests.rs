use std::collections::BTreeMap;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};

use tokio::sync::{mpsc, oneshot, Notify};
use zf_contracts::model::{ApprovalKind, ApprovalStatus, ApprovalVerdict};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus,
    AgentEvent, AttachmentItem, EnvPair, HookCapabilities, InteractionMode, OptionPatch,
    OptionUpdateOutcome, PermissionEnforcement, PermissionModeDescriptor, PermissionReply,
    PermissionReplyDecision, PermissionRequestEvent, RuntimeCapability, RuntimeInfo,
    SessionHealth, SessionOpenSpec, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode,
    SubagentStartedEvent, SubagentStatus, SubagentUpdatedEvent, TextChunkEvent,
    ToolStartedEvent, TransportMode, TurnRequest, TurnTerminalEvent, UserInputRequestEvent,
};
use zf_engine::WorkflowEngine;
use zf_host::{RunTokenSigner, StaticPlugin, ZeroFlowZpfHost};
use zf_store::{FlowRecord, RuntimeConfigRecord, Store, WorkspaceRecord};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::{Call, HostContext, Plugin, Reply};

use super::*;
use crate::orchestrator::OrchestratorService;

const SCRIPTED_V3_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.scripted-v3"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.runtime" = "^3.1"

[[provides]]
interface = "zeroflow.runtime/adapter@3.1.0"
attributes = { runtime = "scripted-v3" }
"#;

#[derive(Default)]
struct MockRuntimeState {
    opened_specs: Vec<SessionOpenSpec>,
    permission_replies: Vec<(String, PermissionReply)>,
    user_input_replies: Vec<(String, String)>,
    applied_patches: Vec<OptionPatch>,
    stopped_subagents: Vec<String>,
    interrupt_calls: Vec<(String, bool)>,
    steered_turns: Vec<(String, String)>,
    closed_count: usize,
    option_outcome: Option<OptionUpdateOutcome>,
}

struct ScriptedSessionSlot {
    state: Arc<StdMutex<MockRuntimeState>>,
    next_session: Option<ScriptedSession>,
}

fn scripted_registry() -> &'static StdMutex<HashMap<String, ScriptedSessionSlot>> {
    static REG: OnceLock<StdMutex<HashMap<String, ScriptedSessionSlot>>> = OnceLock::new();
    REG.get_or_init(|| StdMutex::new(HashMap::new()))
}

struct ScriptedSession {
    state: Arc<StdMutex<MockRuntimeState>>,
    event_tx: mpsc::UnboundedSender<AgentEvent>,
    event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    turn_started_notify: Arc<Notify>,
    permission_replied_notify: Arc<Notify>,
    user_input_replied_notify: Arc<Notify>,
    interrupt_notify: Arc<Notify>,
    turn_seq: std::sync::atomic::AtomicU64,
}

impl ScriptedSession {
    fn new(
        state: Arc<StdMutex<MockRuntimeState>>,
    ) -> (
        Self,
        mpsc::UnboundedSender<AgentEvent>,
        Arc<Notify>,
        Arc<Notify>,
        Arc<Notify>,
        Arc<Notify>,
    ) {
        let (tx, rx) = mpsc::unbounded_channel();
        let turn_started = Arc::new(Notify::new());
        let perm_replied = Arc::new(Notify::new());
        let ui_replied = Arc::new(Notify::new());
        let interrupted = Arc::new(Notify::new());
        (
            Self {
                state,
                event_tx: tx.clone(),
                event_rx: StdMutex::new(Some(rx)),
                turn_started_notify: Arc::clone(&turn_started),
                permission_replied_notify: Arc::clone(&perm_replied),
                user_input_replied_notify: Arc::clone(&ui_replied),
                interrupt_notify: Arc::clone(&interrupted),
                turn_seq: std::sync::atomic::AtomicU64::new(1),
            },
            tx,
            turn_started,
            perm_replied,
            ui_replied,
            interrupted,
        )
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for ScriptedSession {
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

    async fn start_turn(
        &self,
        _turn: TurnRequest,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        let n = self
            .turn_seq
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let tid = format!("turn-{n}");
        self.turn_started_notify.notify_one();
        Ok(WitResult::Ok(tid))
    }

    async fn steer_turn(
        &self,
        turn_id: String,
        message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state
            .lock()
            .unwrap()
            .steered_turns
            .push((turn_id, message));
        Ok(WitResult::Ok(()))
    }

    async fn interrupt_turn(
        &self,
        turn_id: String,
        force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state
            .lock()
            .unwrap()
            .interrupt_calls
            .push((turn_id.clone(), force));
        self.interrupt_notify.notify_one();
        if force {
            let _ = self.event_tx.send(AgentEvent::TurnFailed(TurnTerminalEvent {
                turn_id,
                summary: None,
                error: Some("forced".into()),
                interrupted: true,
            }));
        }
        Ok(WitResult::Ok(()))
    }

    async fn respond_permission(
        &self,
        request_id: String,
        reply: PermissionReply,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state
            .lock()
            .unwrap()
            .permission_replies
            .push((request_id, reply));
        self.permission_replied_notify.notify_one();
        Ok(WitResult::Ok(()))
    }

    async fn respond_user_input(
        &self,
        request_id: String,
        answers_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state
            .lock()
            .unwrap()
            .user_input_replies
            .push((request_id, answers_json));
        self.user_input_replied_notify.notify_one();
        Ok(WitResult::Ok(()))
    }

    async fn update_options(
        &self,
        patch: OptionPatch,
    ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
        let mut st = self.state.lock().unwrap();
        st.applied_patches.push(patch);
        Ok(WitResult::Ok(
            st.option_outcome
                .unwrap_or(OptionUpdateOutcome::AppliedLive),
        ))
    }

    async fn compact(&self, _instructions: Option<String>) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn stop_subagent(&self, subagent_id: String) -> zpf_sdk::Result<WitResult<(), String>> {
        self.state.lock().unwrap().stopped_subagents.push(subagent_id);
        Ok(WitResult::Ok(()))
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
        self.state.lock().unwrap().closed_count += 1;
        Ok(WitResult::Ok(()))
    }
}

struct ScriptedRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for ScriptedRuntimeImpl {
    async fn probe(&self) -> zpf_sdk::Result<RuntimeInfo> {
        Ok(RuntimeInfo {
            id: "scripted-v3".into(),
            display_name: "Scripted V3".into(),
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
                supports_fork: false,
                supports_followup: true,
                steering: SteeringMode::InjectLive,
                supports_mcp: false,
                supports_tool_policy: true,
                supports_reasoning_effort: true,
                supports_compact: true,
                supports_compact_instructions: false,
                supports_context_usage: true,
                supports_orthogonal_plan: false,
                supports_native_subagents: true,
                supports_stop_subagent: true,
                supports_live_option_update: true,
                supports_live_permission_callback: true,
                supports_user_input_callback: true,
                skill_delivery: SkillDeliveryMode::NativeRoots,
                instructions_each_start: false,
                hooks: HookCapabilities {
                    pre_tool_use: false,
                    post_tool_use: false,
                    session_start: false,
                    pre_compact: false,
                },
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

    async fn open_session(
        &self,
        spec: SessionOpenSpec,
    ) -> zpf_sdk::Result<WitResult<AgentSession, String>> {
        let mut reg = scripted_registry().lock().unwrap();
        let Some(slot) = reg.get_mut(&spec.cwd) else {
            return Ok(WitResult::Err(format!(
                "测试夹具未按 cwd={} 注册 ScriptedSession",
                spec.cwd
            )));
        };
        slot.state.lock().unwrap().opened_specs.push(spec);
        let sess = slot
            .next_session
            .take()
            .expect("测试夹具未预置 ScriptedSession");
        Ok(WitResult::Ok(AgentSession::local(sess)))
    }
}

struct ScriptedRuntimePlugin {
    server: AdapterServer<ScriptedRuntimeImpl>,
}

#[zpf_sdk::async_trait]
impl Plugin for ScriptedRuntimePlugin {
    async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "scripted-v3")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, ScriptedRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: zpf_sdk::StreamEnd) -> zpf_sdk::Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

static SCRIPTED_V3_PLUGIN: StaticPlugin =
    zpf_sdk::static_plugin::<ScriptedRuntimePlugin>(SCRIPTED_V3_MANIFEST);

struct RegistryCleanupGuard(String);
impl Drop for RegistryCleanupGuard {
    fn drop(&mut self) {
        scripted_registry().lock().unwrap().remove(&self.0);
    }
}

async fn setup_orchestrator_with_scripted_runtime(
    initial_perm_mode: Option<&str>,
    initial_interaction_mode: &str,
) -> (
    tempfile::TempDir,
    RegistryCleanupGuard,
    OrchestratorService,
    String,
    Arc<StdMutex<MockRuntimeState>>,
    mpsc::UnboundedSender<AgentEvent>,
    Arc<Notify>,
    Arc<Notify>,
    Arc<Notify>,
    Arc<Notify>,
) {
    let runtime_id = "scripted-v3";
    let dir = tempfile::tempdir().unwrap();
    let ws_root = dir.path().join("ws");
    let runtime_dir = dir.path().join("runtime");
    let market_dir = dir.path().join("market");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let tpl_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow root")
        .to_path_buf();

    let store = Store::open(&dir.path().join("orch-v3.db")).unwrap();
    let now = Utc::now().to_rfc3339();
    store
        .upsert_workspace(&WorkspaceRecord {
            id: "ws-v3".into(),
            name: "ws-v3".into(),
            root_path: ws_root.display().to_string(),
            default_runtime: runtime_id.into(),
            default_model: None,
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
            display_name: "Scripted V3".into(),
            enabled: true,
            binary_path: None,
            default_model: Some("test-model".into()),
            default_reasoning_effort: None,
            env: BTreeMap::new(),
            extra_args: Vec::new(),
            cached_scan_json: Some(
                serde_json::json!({
                    "capabilities": {
                        "transport": "native-stream",
                        "supports_resume": true,
                        "supports_followup": true,
                        "steering": "inject-live",
                        "supports_mcp": false,
                        "supports_tool_policy": true,
                        "supports_reasoning_effort": true,
                        "supports_native_subagents": true,
                        "supports_stop_subagent": true,
                        "supports_live_option_update": true,
                        "supports_live_permission_callback": true,
                        "supports_user_input_callback": true,
                        "skill_delivery": "native-roots",
                        "hooks": {
                            "pre_tool_use": false,
                            "post_tool_use": false,
                            "session_start": false,
                            "pre_compact": false
                        }
                    },
                    "permission_modes": [
                        { "id": "default", "label": "Default", "rank": 1, "is_plan": false, "enforcement": "native", "requires_restart": false },
                        { "id": "acceptEdits", "label": "Accept Edits", "rank": 2, "is_plan": false, "enforcement": "native", "requires_restart": false }
                    ]
                })
                .to_string(),
            ),
            last_scanned_at: Some(now.clone()),
            updated_at: now.clone(),
        })
        .unwrap();

    let flow_id = format!("flow-v3-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    store
        .insert_flow(&FlowRecord {
            flow_id: flow_id.clone(),
            workspace_id: "ws-v3".into(),
            workflow_id: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_ID.into(),
            workflow_name: "普通对话".into(),
            workflow_version: "1".into(),
            status: "running".into(),
            workflow_yaml: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_YAML.into(),
            inputs_json: "{}".into(),
            permission_mode: initial_perm_mode.map(ToString::to_string),
            interaction_mode: initial_interaction_mode.to_string(),
            created_at: now.clone(),
            updated_at: now,
            ..Default::default()
        })
        .unwrap();

    let state = Arc::new(StdMutex::new(MockRuntimeState::default()));
    let (session, event_tx, turn_started, perm_replied, ui_replied, interrupted) =
        ScriptedSession::new(Arc::clone(&state));
    let ws_key = ws_root.display().to_string();
    scripted_registry().lock().unwrap().insert(
        ws_key.clone(),
        ScriptedSessionSlot {
            state: Arc::clone(&state),
            next_session: Some(session),
        },
    );
    let cleanup = RegistryCleanupGuard(ws_key);

    let extra: [(&str, &'static StaticPlugin); 1] =
        [("zf.test.scripted-v3", &SCRIPTED_V3_PLUGIN)];
    let host = Arc::new(
        ZeroFlowZpfHost::boot_with_extra_plugins(&runtime_dir, &ws_root, &market_dir, &extra)
            .await
            .unwrap(),
    );
    let engine =
        WorkflowEngine::new("ws-v3", "ws-v3", &ws_root, &tpl_root, store).unwrap();
    let signer = RunTokenSigner::random();
    let orch = OrchestratorService::new(engine, host, signer, "mem://test", "ws-v3");

    (
        dir,
        cleanup,
        orch,
        flow_id,
        state,
        event_tx,
        turn_started,
        perm_replied,
        ui_replied,
        interrupted,
    )
}

#[tokio::test]
async fn live_permission_and_user_input_and_subagent_full_roundtrip_without_deadlock() {
    let (
        _dir,
        _cleanup,
        orch,
        flow_id,
        state,
        event_tx,
        turn_started,
        perm_replied,
        ui_replied,
        _interrupted,
    ) = setup_orchestrator_with_scripted_runtime(Some("acceptEdits"), "plan").await;

    let apr_notify = Arc::new(Notify::new());
    let apr_notify_cb = Arc::clone(&apr_notify);
    let orch = orch.with_approval_updated_callback(Arc::new(move |_| {
        apr_notify_cb.notify_one();
    }));

    let orch_chat = orch.clone();
    let fid_chat = flow_id.clone();
    let turn_handle = tokio::spawn(async move {
        orch_chat
            .chat_with_plain_runtime_with_strategy(
                &fid_chat,
                "请执行诊断",
                &[],
                Some("scripted-v3"),
                Some("test-model"),
                None,
                crate::session_binding::HandoffStrategy::Auto,
                None,
            )
            .await
    });

    tokio::select! {
        _ = turn_started.notified() => {}
        res = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::task::yield_now().await;
                if turn_handle.is_finished() {
                    break;
                }
            }
        }) => {
            if res.is_ok() {
                let out = turn_handle.await.unwrap();
                panic!("turn_handle 在 turn_started 前提前结束: {out:?}");
            } else {
                panic!("等待 turn_started 超时 5s");
            }
        }
    }

    // 验证持久化 flows.permission_mode 与 flows.interaction_mode 准确送达 SessionOpenSpec
    {
        let st = state.lock().unwrap();
        assert_eq!(st.opened_specs.len(), 1);
        assert_eq!(
            st.opened_specs[0].permission_mode.as_deref(),
            Some("acceptEdits")
        );
        assert_eq!(st.opened_specs[0].interaction_mode, InteractionMode::Plan);
    }

    // 1. 启动子代理并触发带 subagent_id 的 PermissionRequested（Plan 模式下必走人工审批）
    event_tx
        .send(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: "sub-live-1".into(),
            turn_id: "turn-1".into(),
            parent_subagent_id: None,
            parent_call_id: Some("call-1".into()),
            title: "安全检查子代理".into(),
            description: None,
            role_label: Some("auditor".into()),
            model_id: None,
            reasoning_effort: None,
            replaces_provisional_id: None,
        }))
        .unwrap();
    event_tx
        .send(AgentEvent::ToolStarted(ToolStartedEvent {
            turn_id: "turn-1".into(),
            subagent_id: Some("sub-live-1".into()),
            call_id: "tc-sub-1".into(),
            spec_json: r#"{"tool":"Bash","command":"cargo check"}"#.into(),
        }))
        .unwrap();
    event_tx
        .send(AgentEvent::PermissionRequested(PermissionRequestEvent {
            request_id: "perm-req-1".into(),
            turn_id: "turn-1".into(),
            subagent_id: Some("sub-live-1".into()),
            tool_name: "Bash".into(),
            tool_kind: "bash".into(),
            title: "执行 cargo check".into(),
            arguments_json: r#"{"command":"cargo check"}"#.into(),
            target_paths: Vec::new(),
            command: Some("cargo check".into()),
            plan_markdown: None,
            native_options_json: "[]".into(),
        }))
        .unwrap();

    // 事件驱动等待审批卡片落库（零 sleep，带 5s 保护超时避免卡死）
    let perm_approval_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let pending = orch.permission_gateway().list_pending(&flow_id);
            if let Some(first) = pending.first() {
                assert_eq!(first.subagent_id.as_deref(), Some("sub-live-1"));
                assert_eq!(first.subagent_title.as_deref(), Some("安全检查子代理"));
                break first.approval_id.clone();
            }
            apr_notify.notified().await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "等待 PermissionRequested 卡片落库超时: turn_finished={}, subagents={:?}, approvals={:?}, perm_replies={:?}",
            turn_handle.is_finished(),
            orch.list_subagent_runs(&flow_id),
            orch.engine().store().list_approvals(&flow_id),
            state.lock().unwrap().permission_replies,
        )
    });

    // 审批挂起期间，子代理状态必须自动切换为 waiting
    let runs_waiting = orch.list_subagent_runs(&flow_id).unwrap();
    assert_eq!(runs_waiting[0].status, "waiting");

    // 人类通过 OrchestratorService::respond_runtime_permission 批准，验证回写与状态恢复 running
    orch.respond_runtime_permission(
        &flow_id,
        &perm_approval_id,
        PermissionReplyDecision::AllowSession,
        None,
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), perm_replied.notified())
        .await
        .expect("等待 respond_permission 回写超时");
    {
        let st = state.lock().unwrap();
        assert_eq!(st.permission_replies.len(), 1);
        assert_eq!(st.permission_replies[0].0, "perm-req-1");
        // 铁律 1：外发回传始终降级为 AllowOnce
        assert_eq!(
            st.permission_replies[0].1.decision,
            PermissionReplyDecision::AllowOnce
        );
    }
    let runs_resumed = orch.list_subagent_runs(&flow_id).unwrap();
    assert_eq!(runs_resumed[0].status, "running");

    // 2. 触发 UserInputRequested -> ApprovalHub(Question) -> submit_decision -> respond_user_input
    event_tx
        .send(AgentEvent::UserInputRequested(UserInputRequestEvent {
            request_id: "ui-req-1".into(),
            turn_id: "turn-1".into(),
            subagent_id: None,
            payload_json: serde_json::json!({
                "questions": [{
                    "header": "环境",
                    "question": "选择目标环境",
                    "options": [{ "label": "staging", "description": "预发环境" }],
                    "multi_select": false
                }]
            })
            .to_string(),
        }))
        .unwrap();

    let ask_approval_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let list = orch.engine().store().list_approvals(&flow_id).unwrap();
            if let Some(ask) = list
                .into_iter()
                .find(|a| a.kind == ApprovalKind::Question && a.status == ApprovalStatus::Pending)
            {
                break ask.approval_id;
            }
            apr_notify.notified().await;
        }
    })
    .await
    .expect("等待 UserInputRequested Ask 卡片超时");

    orch.engine()
        .approvals()
        .submit_decision(
            &ask_approval_id,
            ApprovalVerdict::Answered {
                answers: serde_json::json!({ "环境": "staging" }),
                notes: BTreeMap::new(),
            },
        )
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), ui_replied.notified())
        .await
        .expect("等待 respond_user_input 回写超时");
    {
        let st = state.lock().unwrap();
        assert_eq!(st.user_input_replies.len(), 1);
        assert_eq!(st.user_input_replies[0].0, "ui-req-1");
        assert!(st.user_input_replies[0].1.contains("staging"));
    }

    // 3. Steer 主回合：必须保留运行中的前台子代理不被杀掉
    let steered = orch
        .send_orchestrator_followup(&flow_id, "顺便看下日志")
        .await
        .unwrap();
    assert!(steered);
    assert!(
        state.lock().unwrap().stopped_subagents.is_empty(),
        "Steer 不得杀掉活跃前台子代理"
    );
    assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "running");

    // 4. 运行中动态切换选项 update_flow_runtime_options -> 持久落库且直达热会话
    let opt_res = orch
        .update_flow_runtime_options(
            &flow_id,
            Some("scripted-v3"),
            FlowRuntimeOptionsPatch {
                permission_mode: Some(Some("default".into())),
                interaction_mode: Some("default".into()),
                reasoning_effort: Some(Some("high".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(opt_res.outcome, OptionUpdateOutcome::AppliedLive);
    assert_eq!(opt_res.permission_mode.as_deref(), Some("default"));
    assert_eq!(opt_res.interaction_mode, "default");
    assert_eq!(opt_res.reasoning_effort.as_deref(), Some("high"));
    assert_eq!(state.lock().unwrap().applied_patches.len(), 1);

    // 5. 手动单停子代理 stop_subagent -> 透传底层 stop_subagent 且落库 stopped
    orch.stop_subagent(&flow_id, "sub-live-1").await.unwrap();
    assert_eq!(
        state.lock().unwrap().stopped_subagents,
        vec!["sub-live-1".to_string()]
    );
    assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "stopped");
    let sub_transcript = orch
        .get_subagent_transcript(&flow_id, "sub-live-1")
        .unwrap();
    assert!(sub_transcript.iter().any(|t| t.role == "tool_call"));

    // 6. 结束主回合
    event_tx
        .send(AgentEvent::TextDelta(TextChunkEvent {
            turn_id: "turn-1".into(),
            subagent_id: None,
            delta: "诊断完成".into(),
        }))
        .unwrap();
    event_tx
        .send(AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: "turn-1".into(),
            summary: Some("诊断完成".into()),
            error: None,
            interrupted: false,
        }))
        .unwrap();

    let reply_rec = turn_handle.await.unwrap().unwrap();
    assert_eq!(reply_rec.content, "诊断完成");
    // 主通道只有人类提问、steer、最终回复，不含子代理 tool_call
    let main_items = orch
        .engine()
        .store()
        .list_transcript_items(&flow_id, Some("orchestrator"), None)
        .unwrap();
    assert!(!main_items.iter().any(|i| i.role == "tool_call"));
}

#[tokio::test]
async fn two_stage_interrupt_with_force_evicts_pool_withdraws_approvals_and_preserves_parked() {
    let (
        _dir,
        _cleanup,
        orch,
        flow_id,
        state,
        event_tx,
        turn_started,
        _perm_replied,
        _ui_replied,
        _interrupted,
    ) = setup_orchestrator_with_scripted_runtime(Some("default"), "default").await;

    let apr_notify = Arc::new(Notify::new());
    let apr_notify_cb = Arc::clone(&apr_notify);
    let orch = orch.with_approval_updated_callback(Arc::new(move |_| {
        apr_notify_cb.notify_one();
    }));

    let orch_chat = orch.clone();
    let fid_chat = flow_id.clone();
    let turn_handle = tokio::spawn(async move {
        orch_chat
            .chat_with_plain_runtime_with_strategy(
                &fid_chat,
                "长时间任务",
                &[],
                Some("scripted-v3"),
                Some("test-model"),
                None,
                crate::session_binding::HandoffStrategy::Auto,
                None,
            )
            .await
    });

    tokio::select! {
        _ = turn_started.notified() => {}
        res = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::task::yield_now().await;
                if turn_handle.is_finished() {
                    break;
                }
            }
        }) => {
            if res.is_ok() {
                let out = turn_handle.await.unwrap();
                panic!("turn_handle 在 turn_started 前提前结束: {out:?}");
            } else {
                panic!("等待 turn_started 超时 5s");
            }
        }
    }

    // 构造一个 running 子代理 + 一个 parked 子代理 + 一条挂起审批卡
    event_tx
        .send(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: "sub-active".into(),
            turn_id: "turn-1".into(),
            parent_subagent_id: None,
            parent_call_id: None,
            title: "活跃子代理".into(),
            description: None,
            role_label: None,
            model_id: None,
            reasoning_effort: None,
            replaces_provisional_id: None,
        }))
        .unwrap();
    event_tx
        .send(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: "sub-parked".into(),
            turn_id: "turn-1".into(),
            parent_subagent_id: None,
            parent_call_id: None,
            title: "停泊子代理".into(),
            description: None,
            role_label: None,
            model_id: None,
            reasoning_effort: None,
            replaces_provisional_id: None,
        }))
        .unwrap();
    event_tx
        .send(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
            subagent_id: "sub-parked".into(),
            turn_id: "turn-1".into(),
            status: SubagentStatus::Parked,
            title: None,
            current_action: None,
            model_id: None,
            reasoning_effort: None,
            input_tokens: None,
            output_tokens: None,
            tool_calls_count: None,
        }))
        .unwrap();
    event_tx
        .send(AgentEvent::PermissionRequested(PermissionRequestEvent {
            request_id: "perm-force-1".into(),
            turn_id: "turn-1".into(),
            subagent_id: Some("sub-active".into()),
            tool_name: "Bash".into(),
            tool_kind: "bash".into(),
            title: "危险操作".into(),
            arguments_json: r#"{"command":"rm -rf build"}"#.into(),
            target_paths: Vec::new(),
            command: Some("rm -rf build".into()),
            plan_markdown: None,
            native_options_json: "[]".into(),
        }))
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !orch.permission_gateway().list_pending(&flow_id).is_empty() {
                break;
            }
            apr_notify.notified().await;
        }
    })
    .await
    .expect("等待 PermissionRequested 卡片落库超时");

    // 阶段 1（force = false）：优雅中断（传 force=false），随后阶段 2（force = true）：硬中断并强制驱逐热池
    let graceful = orch.interrupt_flow_with_force(&flow_id, false).await.unwrap();
    assert!(graceful);
    {
        let st = state.lock().unwrap();
        assert!(
            st.interrupt_calls.iter().any(|(_, force)| !*force),
            "Stage 1 应发送 force=false 优雅中断: {:?}",
            st.interrupt_calls
        );
    }
    let _ = turn_handle.await.unwrap();

    // 若池中仍保留存活/未决资源，执行 Stage 2 强制终止 (force = true) 彻底清理热池并验证 parked 保留
    let _ = orch.interrupt_flow_with_force(&flow_id, true).await.unwrap();
    assert!(orch.warm_session_pool().is_empty());
    assert!(orch.permission_gateway().list_pending(&flow_id).is_empty());

    let runs = orch.list_subagent_runs(&flow_id).unwrap();
    let active_rec = runs.iter().find(|r| r.subagent_id == "sub-active").unwrap();
    let parked_rec = runs.iter().find(|r| r.subagent_id == "sub-parked").unwrap();
    assert_eq!(active_rec.status, "stopped");
    assert_eq!(parked_rec.status, "parked");
}

#[tokio::test]
async fn force_interrupt_directly_sends_hard_interrupt_and_evicts_warm_pool() {
    let (
        _dir,
        _cleanup,
        orch,
        flow_id,
        state,
        _event_tx,
        turn_started,
        _perm_replied,
        _ui_replied,
        _interrupted,
    ) = setup_orchestrator_with_scripted_runtime(Some("default"), "default").await;

    let orch_chat = orch.clone();
    let fid_chat = flow_id.clone();
    let turn_handle = tokio::spawn(async move {
        orch_chat
            .chat_with_plain_runtime_with_strategy(
                &fid_chat,
                "卡死任务",
                &[],
                Some("scripted-v3"),
                Some("test-model"),
                None,
                crate::session_binding::HandoffStrategy::Auto,
                None,
            )
            .await
    });

    tokio::time::timeout(Duration::from_secs(5), turn_started.notified())
        .await
        .expect("等待 turn_started 超时");

    let did = orch.interrupt_flow_with_force(&flow_id, true).await.unwrap();
    assert!(did);
    let _ = turn_handle.await.unwrap();

    {
        let st = state.lock().unwrap();
        assert!(
            st.interrupt_calls.iter().any(|(_, force)| *force),
            "force=true 应向底层会话发送硬中断: {:?}",
            st.interrupt_calls
        );
        assert!(st.closed_count >= 1, "force=true 应关闭并驱逐热池会话");
    }
    assert!(orch.warm_session_pool().is_empty());
}

#[tokio::test]
async fn permission_withdrawn_event_clears_pending_card_and_restores_subagent_running() {
    let (
        _dir,
        _cleanup,
        orch,
        flow_id,
        _state,
        event_tx,
        turn_started,
        _perm_replied,
        _ui_replied,
        _interrupted,
    ) = setup_orchestrator_with_scripted_runtime(Some("default"), "default").await;

    let apr_notify = Arc::new(Notify::new());
    let apr_notify_cb = Arc::clone(&apr_notify);
    let orch = orch.with_approval_updated_callback(Arc::new(move |_| {
        apr_notify_cb.notify_one();
    }));

    let orch_chat = orch.clone();
    let fid_chat = flow_id.clone();
    let turn_handle = tokio::spawn(async move {
        orch_chat
            .chat_with_plain_runtime_with_strategy(
                &fid_chat,
                "撤回测试",
                &[],
                Some("scripted-v3"),
                Some("test-model"),
                None,
                crate::session_binding::HandoffStrategy::Auto,
                None,
            )
            .await
    });

    tokio::select! {
        _ = turn_started.notified() => {}
        res = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                tokio::task::yield_now().await;
                if turn_handle.is_finished() {
                    break;
                }
            }
        }) => {
            if res.is_ok() {
                let out = turn_handle.await.unwrap();
                panic!("turn_handle 在 turn_started 前提前结束: {out:?}");
            } else {
                panic!("等待 turn_started 超时 5s");
            }
        }
    }
    event_tx
        .send(AgentEvent::SubagentStarted(SubagentStartedEvent {
            subagent_id: "sub-wd".into(),
            turn_id: "turn-1".into(),
            parent_subagent_id: None,
            parent_call_id: None,
            title: "撤回子代理".into(),
            description: None,
            role_label: None,
            model_id: None,
            reasoning_effort: None,
            replaces_provisional_id: None,
        }))
        .unwrap();
    event_tx
        .send(AgentEvent::PermissionRequested(PermissionRequestEvent {
            request_id: "req-wd-1".into(),
            turn_id: "turn-1".into(),
            subagent_id: Some("sub-wd".into()),
            tool_name: "Bash".into(),
            tool_kind: "bash".into(),
            title: "临时命令".into(),
            arguments_json: r#"{"command":"ls"}"#.into(),
            target_paths: Vec::new(),
            command: Some("ls".into()),
            plan_markdown: None,
            native_options_json: "[]".into(),
        }))
        .unwrap();

    let apr_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let list = orch.permission_gateway().list_pending(&flow_id);
            if let Some(first) = list.first() {
                break first.approval_id.clone();
            }
            apr_notify.notified().await;
        }
    })
    .await
    .expect("等待 PermissionRequested 卡片落库超时");
    assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "waiting");

    // 运行时主动撤回 req-wd-1
    event_tx
        .send(AgentEvent::PermissionWithdrawn("req-wd-1".into()))
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if orch.permission_gateway().list_pending(&flow_id).is_empty() {
                break;
            }
            apr_notify.notified().await;
        }
    })
    .await
    .expect("等待 PermissionWithdrawn 清理审批卡超时");
    assert_eq!(
        orch.engine().store().get_approval(&apr_id).unwrap().status,
        ApprovalStatus::Cancelled
    );
    assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "running");

    // 完成回合
    let (done_tx, done_rx) = oneshot::channel();
    event_tx
        .send(AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: "turn-1".into(),
            summary: Some("ok".into()),
            error: None,
            interrupted: false,
        }))
        .unwrap();
    let _ = done_tx.send(());
    let _ = done_rx.await;
    let rec = turn_handle.await.unwrap().unwrap();
    assert_eq!(rec.content, "ok");
}

#[tokio::test]
async fn permission_withdrawn_before_spawned_bridge_polls_restores_subagent_running() {
    let (
        dir,
        _cleanup,
        orch,
        flow_id,
        state,
        _event_tx,
        _turn_started,
        _perm_replied,
        _ui_replied,
        _interrupted,
    ) = setup_orchestrator_with_scripted_runtime(Some("default"), "default").await;

    // 先登记子代理运行态记录，然后构造独立 LiveInteractionBridge
    let sub_ctx = crate::subagent_tracker::SubagentEventContext {
        flow_id: &flow_id,
        channel: "orchestrator",
        node_key: "_orchestrator",
        turn_id: "turn-race",
        runtime_id: "scripted-v3",
        model_id: Some("test-model"),
        session_generation: Some(1),
        on_delta: None,
    };
    orch.subagent_tracker
        .handle_event_with_context(
            &sub_ctx,
            "turn-race",
            &AgentEvent::SubagentStarted(SubagentStartedEvent {
                subagent_id: "sub-race".into(),
                turn_id: "turn-race".into(),
                parent_subagent_id: None,
                parent_call_id: None,
                title: "竞态撤回子代理".into(),
                description: None,
                role_label: None,
                model_id: None,
                reasoning_effort: None,
                replaces_provisional_id: None,
            }),
        )
        .unwrap();

    let (raw_session, _rx, _ts, _pr, _ur, _int) = ScriptedSession::new(Arc::clone(&state));
    let session = Arc::new(AgentSession::local(raw_session));
    let mut bridge = LiveInteractionBridge::new(
        orch.clone(),
        session,
        1,
        &flow_id,
        "_orchestrator",
        GatewaySessionKind::PlainChat,
        Some("default"),
        InteractionMode::Default,
        false,
        dir.path().join("ws"),
        None,
        None,
    );

    // 同一同步块内连续送入 PermissionRequested 与 PermissionWithdrawn（不 yield，确保 spawned 任务尚未首次被 poll）
    bridge.handle_event(&AgentEvent::PermissionRequested(PermissionRequestEvent {
        request_id: "req-race-1".into(),
        turn_id: "turn-race".into(),
        subagent_id: Some("sub-race".into()),
        tool_name: "Bash".into(),
        tool_kind: "bash".into(),
        title: "短暂命令".into(),
        arguments_json: r#"{"command":"echo hi"}"#.into(),
        target_paths: Vec::new(),
        command: Some("echo hi".into()),
        plan_markdown: None,
        native_options_json: "[]".into(),
    }));
    // 刚登记完审批请求时，子代理应已切到 waiting
    assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "waiting");

    bridge.handle_event(&AgentEvent::PermissionWithdrawn("req-race-1".into()));
    // 撤回必须在 spawned 任务被 poll 之前就立即把子代理恢复为 running
    assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "running");

    // 让出调度并收尾桥接，确保绝不留下幽灵审批卡或发出 respond_permission
    tokio::task::yield_now().await;
    bridge.shutdown(false);
    assert!(orch.permission_gateway().list_pending(&flow_id).is_empty());
    assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "running");
    assert!(state.lock().unwrap().permission_replies.is_empty());
}

#[tokio::test]
async fn cross_runtime_switch_fails_closed_and_node_switch_preserves_global_permission_mode() {
    let (
        _dir,
        _cleanup,
        orch,
        flow_id,
        state,
        event_tx,
        turn_started,
        _perm_replied,
        _ui_replied,
        _interrupted,
    ) = setup_orchestrator_with_scripted_runtime(Some("auto"), "default").await;
    let store = orch.engine().store();
    let now = Utc::now().to_rfc3339();

    // 注册源运行时 claude-code（含 auto rank 3）与目标运行时 codex（最高 workspace-write rank 2，无 rank 3）
    store
        .upsert_runtime_config(&RuntimeConfigRecord {
            runtime_id: "claude-code".into(),
            adapter_id: "claude-code".into(),
            display_name: "Claude Code".into(),
            enabled: true,
            binary_path: None,
            default_model: Some("claude-sonnet".into()),
            default_reasoning_effort: None,
            env: BTreeMap::new(),
            extra_args: Vec::new(),
            cached_scan_json: Some(
                serde_json::json!({
                    "permission_modes": [
                        { "id": "default", "label": "Default", "rank": 1, "is_plan": false, "enforcement": "native", "requires_restart": false },
                        { "id": "auto", "label": "Auto", "rank": 3, "is_plan": false, "enforcement": "native", "requires_restart": false }
                    ]
                })
                .to_string(),
            ),
            last_scanned_at: Some(now.clone()),
            updated_at: now.clone(),
        })
        .unwrap();
    store
        .upsert_runtime_config(&RuntimeConfigRecord {
            runtime_id: "codex".into(),
            adapter_id: "codex".into(),
            display_name: "Codex".into(),
            enabled: true,
            binary_path: None,
            default_model: Some("gpt-codex".into()),
            default_reasoning_effort: None,
            env: BTreeMap::new(),
            extra_args: Vec::new(),
            cached_scan_json: Some(
                serde_json::json!({
                    "permission_modes": [
                        { "id": "read-only", "label": "Read Only", "rank": 1, "is_plan": false, "enforcement": "native", "requires_restart": false },
                        { "id": "workspace-write", "label": "Workspace Write", "rank": 2, "is_plan": false, "enforcement": "native", "requires_restart": false },
                        { "id": "full-access", "label": "Full Access", "rank": 4, "is_plan": false, "enforcement": "native", "requires_restart": false }
                    ]
                })
                .to_string(),
            ),
            last_scanned_at: Some(now.clone()),
            updated_at: now.clone(),
        })
        .unwrap();

    // 1. 单节点作用域切换：必须仅返回局部收敛权限，绝不覆盖全局 flows.permission_mode
    store
        .upsert_session_runtime_binding(&zf_store::SessionRuntimeBindingRecord {
            flow_id: flow_id.clone(),
            scope_key: "node_a".into(),
            active_runtime_id: Some("claude-code".into()),
            active_model_id: Some("claude-sonnet".into()),
            context_epoch: 1,
            handles: BTreeMap::new(),
            pending_handoff: None,
            updated_at: now.clone(),
        })
        .unwrap();
    let mut node_eff = zf_contracts::dsl::EffectiveNodeConfig {
        runtime: "codex".into(),
        model: None,
        reasoning_effort: None,
        agent: None,
        skills: Vec::new(),
        hooks: Vec::new(),
        custom_hooks: Vec::new(),
        mcp: Vec::new(),
        cli: Vec::new(),
        env: BTreeMap::new(),
        disallowed_tools: Vec::new(),
        tools_policy: Default::default(),
        capabilities: Default::default(),
        role_contract: None,
        binary_path: None,
        extra_args: Vec::new(),
        system_prompt_override: None,
    };
    let node_override =
        orch.sanitize_runtime_options_for_switch(&flow_id, "node_a", &mut node_eff, None);
    assert_eq!(node_override, Some(Some("workspace-write".into())));
    assert_eq!(
        store.get_flow(&flow_id).unwrap().permission_mode.as_deref(),
        Some("auto"),
        "单节点跨运行时切换绝不能改写全局 flows.permission_mode"
    );

    // 2. 顶层 _orchestrator 切换且目标模式为空（模拟未扫描/收敛无法映射）：必须 fail-closed 到 None，绝不保留旧 auto
    let mut rt_empty = store.get_runtime_config("scripted-v3").unwrap().unwrap();
    rt_empty.cached_scan_json = None;
    store.upsert_runtime_config(&rt_empty).unwrap();
    store
        .upsert_session_runtime_binding(&zf_store::SessionRuntimeBindingRecord {
            flow_id: flow_id.clone(),
            scope_key: "_orchestrator".into(),
            active_runtime_id: Some("claude-code".into()),
            active_model_id: Some("claude-sonnet".into()),
            context_epoch: 1,
            handles: BTreeMap::new(),
            pending_handoff: None,
            updated_at: now,
        })
        .unwrap();

    let orch_chat = orch.clone();
    let fid_chat = flow_id.clone();
    let turn_handle = tokio::spawn(async move {
        orch_chat
            .chat_with_plain_runtime_with_strategy(
                &fid_chat,
                "切换测试",
                &[],
                Some("scripted-v3"),
                Some("test-model"),
                None,
                crate::session_binding::HandoffStrategy::Auto,
                None,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), turn_started.notified())
        .await
        .expect("等待 turn_started 超时");
    assert_eq!(
        state.lock().unwrap().opened_specs[0].permission_mode,
        None,
        "跨运行时切换失败或目标无模式列表时必须 fail-closed 为 None"
    );
    assert_eq!(store.get_flow(&flow_id).unwrap().permission_mode, None);

    event_tx
        .send(AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: "turn-1".into(),
            summary: Some("ok".into()),
            error: None,
            interrupted: false,
        }))
        .unwrap();
    let _ = turn_handle.await.unwrap().unwrap();

    // 3. 验证单节点预览函数对缺失 flow 返回 Err（供调用方 .unwrap_or(None) fail-closed）
    assert!(crate::session_binding::preview_narrowed_permission_mode_on_switch(
        store,
        "nonexistent-flow",
        Some("claude-code"),
        Some(Some("auto")),
        "codex",
        None,
    )
    .is_err());
}

#[tokio::test]
async fn local_permission_override_cannot_be_widened_by_global_flow_permission_mode() {
    let (
        dir,
        _cleanup,
        orch,
        flow_id,
        state,
        _event_tx,
        _turn_started,
        _perm_replied,
        _ui_replied,
        _interrupted,
    ) = setup_orchestrator_with_scripted_runtime(Some("bypassPermissions"), "default").await;

    let apr_notify = Arc::new(Notify::new());
    let apr_notify_cb = Arc::clone(&apr_notify);
    let orch = orch.with_approval_updated_callback(Arc::new(move |_| {
        apr_notify_cb.notify_one();
    }));

    let (raw_session, _rx, _ts, pr, _ur, _int) = ScriptedSession::new(Arc::clone(&state));
    let session = Arc::new(AgentSession::local(raw_session));
    // 全局 flows.permission_mode 为 bypassPermissions (rank 4)，但节点局部覆盖收窄到 None (rank 1)
    let mut bridge = LiveInteractionBridge::new(
        orch.clone(),
        session,
        1,
        &flow_id,
        "node_narrowed",
        GatewaySessionKind::WorkflowNode,
        None,
        InteractionMode::Default,
        true,
        dir.path().join("ws"),
        None,
        None,
    );

    bridge.handle_event(&AgentEvent::PermissionRequested(PermissionRequestEvent {
        request_id: "req-narrowed-1".into(),
        turn_id: "turn-narrowed".into(),
        subagent_id: None,
        tool_name: "Bash".into(),
        tool_kind: "bash".into(),
        title: "执行敏感命令".into(),
        arguments_json: r#"{"command":"cargo test"}"#.into(),
        target_paths: Vec::new(),
        command: Some("cargo test".into()),
        plan_markdown: None,
        native_options_json: "[]".into(),
    }));

    // 若未正确钳位，rank 4 (bypassPermissions) 会直接自动放行而不落盘审批卡；
    // 正确钳位到 rank 1 后必须进入人工审批挂起队列
    let pending_id = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let pending = orch.permission_gateway().list_pending(&flow_id);
            if let Some(first) = pending.first() {
                break first.approval_id.clone();
            }
            apr_notify.notified().await;
        }
    })
    .await
    .expect("局部 fail-closed 收窄后 Bash 请求必须挂起等待人工审批，而不能被全局 bypassPermissions 自动放行");

    assert!(
        state.lock().unwrap().permission_replies.is_empty(),
        "挂起人工审批前绝不能自动回传 respond_permission"
    );

    orch.respond_runtime_permission(
        &flow_id,
        &pending_id,
        PermissionReplyDecision::AllowOnce,
        None,
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), pr.notified())
        .await
        .expect("等待人工审批回写 respond_permission 超时");
    assert_eq!(state.lock().unwrap().permission_replies.len(), 1);
    assert_eq!(state.lock().unwrap().permission_replies[0].0, "req-narrowed-1");

    bridge.shutdown(false);
}

#[tokio::test]
async fn run_ephemeral_single_turn_fast_fail_closed_on_permission_and_user_input() {
    let dir = tempfile::tempdir().unwrap();
    let ws_root = dir.path().join("ws");
    let runtime_dir = dir.path().join("runtime");
    let market_dir = dir.path().join("market");
    std::fs::create_dir_all(&ws_root).unwrap();
    std::fs::create_dir_all(&runtime_dir).unwrap();

    let state = Arc::new(StdMutex::new(MockRuntimeState::default()));
    let (session, event_tx, turn_started, perm_replied, ui_replied, _interrupted) =
        ScriptedSession::new(Arc::clone(&state));
    let ws_key = ws_root.display().to_string();
    scripted_registry().lock().unwrap().insert(
        ws_key.clone(),
        ScriptedSessionSlot {
            state: Arc::clone(&state),
            next_session: Some(session),
        },
    );
    let _cleanup = RegistryCleanupGuard(ws_key.clone());

    let extra: [(&str, &'static StaticPlugin); 1] =
        [("zf.test.scripted-v3", &SCRIPTED_V3_PLUGIN)];
    let host = ZeroFlowZpfHost::boot_with_extra_plugins(&runtime_dir, &ws_root, &market_dir, &extra)
        .await
        .unwrap();
    let adapter = host.runtime_adapter("scripted-v3").unwrap();

    // 模拟运行时在单轮无头调用中先后发出 PermissionRequested 和 UserInputRequested 并阻塞等待回调
    let driver = tokio::spawn(async move {
        turn_started.notified().await;
        let _ = event_tx.send(AgentEvent::PermissionRequested(PermissionRequestEvent {
            request_id: "eph-perm-1".into(),
            turn_id: "turn-1".into(),
            subagent_id: None,
            tool_name: "Bash".into(),
            tool_kind: "bash".into(),
            title: "执行命令".into(),
            arguments_json: r#"{"command":"ls"}"#.into(),
            target_paths: Vec::new(),
            command: Some("ls".into()),
            plan_markdown: None,
            native_options_json: "[]".into(),
        }));
        perm_replied.notified().await;

        let _ = event_tx.send(AgentEvent::UserInputRequested(UserInputRequestEvent {
            request_id: "eph-input-1".into(),
            turn_id: "turn-1".into(),
            subagent_id: None,
            payload_json: r#"{"question":"继续吗？"}"#.into(),
        }));
        ui_replied.notified().await;

        let _ = event_tx.send(AgentEvent::TextDelta(TextChunkEvent {
            turn_id: "turn-1".into(),
            subagent_id: None,
            delta: "简短标题".into(),
        }));
        let _ = event_tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: "turn-1".into(),
            summary: None,
            error: None,
            interrupted: false,
        }));
    });

    let open_spec = SessionOpenSpec {
        cwd: ws_key,
        stage_dir: dir.path().display().to_string(),
        model: "test-model".into(),
        reasoning_effort: None,
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: Vec::new(),
        binary_path: None,
        extra_args: Vec::new(),
        system_prompt: String::new(),
        env: Vec::new(),
        mcp_servers: Vec::new(),
        hooks: Vec::new(),
        skill_roots: Vec::new(),
        tool_policy: zf_contracts::zeroflow_runtime::types::ToolPolicySpec {
            allow_shell: false,
            allow_file_write: false,
            allowed_tools: Vec::new(),
            disallowed_tools: Vec::new(),
            zf_bin_path: String::new(),
        },
        resume_session_id: None,
    };
    let turn_req = TurnRequest {
        prompt: "请总结标题".into(),
        attachments: Vec::new(),
        model_override: None,
        reasoning_effort_override: None,
        permission_mode_override: None,
        interaction_mode_override: None,
        extra_options_override: Vec::new(),
        system_note: None,
    };

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let out = crate::runtime_v3_bridge::run_ephemeral_single_turn(
        &adapter,
        open_spec,
        turn_req,
        Duration::from_secs(5),
        deadline,
    )
    .await
    .expect("run_ephemeral_single_turn 应正常完成")
    .expect("不应触发超时返回 None");
    driver.await.unwrap();

    assert_eq!(out.text, "简短标题");
    assert!(out.runtime_failure.is_none());

    let st = state.lock().unwrap();
    assert_eq!(st.permission_replies.len(), 1);
    assert_eq!(st.permission_replies[0].0, "eph-perm-1");
    assert_eq!(
        st.permission_replies[0].1.decision,
        PermissionReplyDecision::Deny
    );
    assert_eq!(st.user_input_replies.len(), 1);
    assert_eq!(st.user_input_replies[0].0, "eph-input-1");
    assert!(st.user_input_replies[0].1.contains("\"dismissed\":true"));
    assert_eq!(st.closed_count, 1);
}

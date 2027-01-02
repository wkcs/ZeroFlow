//! `WarmSessionPool` 与 `TurnStreamAccumulator` 确定性单元测试（零 `sleep`，全部使用同步通道/门闩）。

use super::*;
use std::sync::atomic::{AtomicU32, AtomicUsize};
use tokio::sync::oneshot;
use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
use zf_contracts::zeroflow_runtime::types::{
    AttachmentItem, EnvPair, HookSpec, McpServerSpec, PermissionReply, SessionHealth,
    SkillRootSpec, TextChunkEvent, TokenUsage, ToolFinishedEvent, ToolPolicySpec,
    ToolStartedEvent, TurnRequest, TurnTerminalEvent,
};
use zpf_sdk::contract::TypedSender;

use crate::runtime_v3_bridge::TurnStreamAccumulator;

struct AsyncGate {
    entered_tx: Option<oneshot::Sender<()>>,
    release_rx: Option<oneshot::Receiver<()>>,
}

#[derive(Clone)]
struct MockSessionControl {
    alive: Arc<AtomicBool>,
    busy: Arc<AtomicBool>,
    has_background_work: Arc<AtomicBool>,
    pending_permissions: Arc<AtomicU32>,
    update_outcome: Arc<StdMutex<Result<OptionUpdateOutcome, String>>>,
    update_call_count: Arc<AtomicUsize>,
    close_count: Arc<AtomicUsize>,
    events_open_count: Arc<AtomicUsize>,
    turn_seq: Arc<AtomicU64>,
    event_tx: Arc<StdMutex<Option<mpsc::UnboundedSender<AgentEvent>>>>,
    health_gate: Arc<StdMutex<Option<AsyncGate>>>,
    update_gate: Arc<StdMutex<Option<AsyncGate>>>,
    close_gate: Arc<StdMutex<Option<AsyncGate>>>,
    close_done_tx: Arc<StdMutex<Option<oneshot::Sender<()>>>>,
}

impl MockSessionControl {
    fn new(outcome: OptionUpdateOutcome) -> (Self, mpsc::UnboundedReceiver<AgentEvent>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (
            Self {
                alive: Arc::new(AtomicBool::new(true)),
                busy: Arc::new(AtomicBool::new(false)),
                has_background_work: Arc::new(AtomicBool::new(false)),
                pending_permissions: Arc::new(AtomicU32::new(0)),
                update_outcome: Arc::new(StdMutex::new(Ok(outcome))),
                update_call_count: Arc::new(AtomicUsize::new(0)),
                close_count: Arc::new(AtomicUsize::new(0)),
                events_open_count: Arc::new(AtomicUsize::new(0)),
                turn_seq: Arc::new(AtomicU64::new(0)),
                event_tx: Arc::new(StdMutex::new(Some(tx))),
                health_gate: Arc::new(StdMutex::new(None)),
                update_gate: Arc::new(StdMutex::new(None)),
                close_gate: Arc::new(StdMutex::new(None)),
                close_done_tx: Arc::new(StdMutex::new(None)),
            },
            rx,
        )
    }

    fn emit(&self, ev: AgentEvent) {
        if let Some(tx) = self.event_tx.lock().unwrap().as_ref() {
            let _ = tx.send(ev);
        }
    }

    fn arm_health_gate(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        *self.health_gate.lock().unwrap() = Some(AsyncGate {
            entered_tx: Some(entered_tx),
            release_rx: Some(release_rx),
        });
        (entered_rx, release_tx)
    }

    fn arm_update_gate(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        *self.update_gate.lock().unwrap() = Some(AsyncGate {
            entered_tx: Some(entered_tx),
            release_rx: Some(release_rx),
        });
        (entered_rx, release_tx)
    }

    fn arm_close_gate(
        &self,
    ) -> (
        oneshot::Receiver<()>,
        oneshot::Sender<()>,
        oneshot::Receiver<()>,
    ) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let (done_tx, done_rx) = oneshot::channel();
        *self.close_gate.lock().unwrap() = Some(AsyncGate {
            entered_tx: Some(entered_tx),
            release_rx: Some(release_rx),
        });
        *self.close_done_tx.lock().unwrap() = Some(done_tx);
        (entered_rx, release_tx, done_rx)
    }
}

struct MockWarmSession {
    ctrl: MockSessionControl,
    event_rx: StdMutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    session_id: String,
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for MockWarmSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
        self.ctrl.events_open_count.fetch_add(1, Ordering::SeqCst);
        let rx = self.event_rx.lock().unwrap().take();
        let sid = self.session_id.clone();
        out.accept();
        tokio::spawn(async move {
            let _ = out.send(&AgentEvent::SessionBound(sid)).await;
            if let Some(mut rx) = rx {
                while let Some(ev) = rx.recv().await {
                    if out.send(&ev).await.is_err() {
                        break;
                    }
                }
            }
            let _ = out.end();
        });
        Ok(())
    }

    async fn start_turn(
        &self,
        turn: TurnRequest,
    ) -> zpf_sdk::Result<WitResult<String, String>> {
        let seq = self.ctrl.turn_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let turn_id = format!("turn-{seq}");
        self.ctrl.emit(AgentEvent::TurnStarted(turn_id.clone()));
        self.ctrl.emit(AgentEvent::TextDelta(TextChunkEvent {
            turn_id: turn_id.clone(),
            subagent_id: None,
            delta: format!("reply:{}:{turn_id}", turn.prompt),
        }));
        self.ctrl.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: turn_id.clone(),
            summary: Some(format!("done:{turn_id}")),
            error: None,
            interrupted: false,
        }));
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
        _turn_id: String,
        _force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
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
        self.ctrl.update_call_count.fetch_add(1, Ordering::SeqCst);
        let gate = self.ctrl.update_gate.lock().unwrap().take();
        if let Some(mut g) = gate {
            if let Some(tx) = g.entered_tx.take() {
                let _ = tx.send(());
            }
            if let Some(rx) = g.release_rx.take() {
                let _ = rx.await;
            }
        }
        let outcome = self.ctrl.update_outcome.lock().unwrap().clone();
        match outcome {
            Ok(v) => Ok(WitResult::Ok(v)),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn compact(
        &self,
        _instructions: Option<String>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn stop_subagent(
        &self,
        _subagent_id: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Ok(()))
    }

    async fn fork(
        &self,
        _req: zf_contracts::zeroflow_runtime::types::ForkRequest,
    ) -> zpf_sdk::Result<WitResult<zf_contracts::zeroflow_runtime::types::ForkResult, String>> {
        Ok(WitResult::Err("MockWarmSession 当前不支持原生分叉".into()))
    }

    async fn rewind(
        &self,
        _req: zf_contracts::zeroflow_runtime::types::RewindRequest,
    ) -> zpf_sdk::Result<WitResult<zf_contracts::zeroflow_runtime::types::RewindResult, String>> {
        Ok(WitResult::Err("MockWarmSession 当前不支持原生回退".into()))
    }

    async fn enqueue_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("MockWarmSession 当前不支持原生跟进队列".into()))
    }

    async fn configure_queue(
        &self,
        _steering_mode: Option<zf_contracts::zeroflow_runtime::types::QueueDeliveryMode>,
        _followup_mode: Option<zf_contracts::zeroflow_runtime::types::QueueDeliveryMode>,
        _clear: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("MockWarmSession 当前不支持队列策略配置".into()))
    }

    async fn set_auto_compaction(&self, _enabled: bool) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("MockWarmSession 当前不支持自动压缩开关".into()))
    }

    async fn ask_side_question(
        &self,
        _req: zf_contracts::zeroflow_runtime::types::SideQuestionRequest,
    ) -> zpf_sdk::Result<WitResult<zf_contracts::zeroflow_runtime::types::SideQuestionResult, String>> {
        Ok(WitResult::Err("MockWarmSession 当前不支持支线问答".into()))
    }

    async fn get_session_diff(
        &self,
    ) -> zpf_sdk::Result<WitResult<Option<zf_contracts::zeroflow_runtime::types::TurnDiffEvent>, String>> {
        Ok(WitResult::Err("MockWarmSession 当前不支持会话 Diff".into()))
    }

    async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
        let gate = self.ctrl.health_gate.lock().unwrap().take();
        if let Some(mut g) = gate {
            if let Some(tx) = g.entered_tx.take() {
                let _ = tx.send(());
            }
            if let Some(rx) = g.release_rx.take() {
                let _ = rx.await;
            }
        }
        Ok(SessionHealth {
            alive: self.ctrl.alive.load(Ordering::SeqCst),
            busy: self.ctrl.busy.load(Ordering::SeqCst),
            has_active_background_work: self.ctrl.has_background_work.load(Ordering::SeqCst),
            pending_permission_count: self.ctrl.pending_permissions.load(Ordering::SeqCst),
        })
    }

    async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
        let gate = self.ctrl.close_gate.lock().unwrap().take();
        if let Some(mut g) = gate {
            if let Some(tx) = g.entered_tx.take() {
                let _ = tx.send(());
            }
            if let Some(rx) = g.release_rx.take() {
                let _ = rx.await;
            }
        }
        self.ctrl.close_count.fetch_add(1, Ordering::SeqCst);
        self.ctrl.alive.store(false, Ordering::SeqCst);
        if let Some(tx) = self.ctrl.event_tx.lock().unwrap().take() {
            let _ = tx.send(AgentEvent::SessionEnded(None));
        }
        if let Some(done_tx) = self.ctrl.close_done_tx.lock().unwrap().take() {
            let _ = done_tx.send(());
        }
        Ok(WitResult::Ok(()))
    }
}

fn spawn_mock_session(
    opens: &Arc<AtomicUsize>,
    outcome: OptionUpdateOutcome,
    bg_work: bool,
) -> (AgentSession, MockSessionControl) {
    let idx = opens.fetch_add(1, Ordering::SeqCst) + 1;
    let (ctrl, rx) = MockSessionControl::new(outcome);
    ctrl.has_background_work.store(bg_work, Ordering::SeqCst);
    let session = AgentSession::local(MockWarmSession {
        ctrl: ctrl.clone(),
        event_rx: StdMutex::new(Some(rx)),
        session_id: format!("mock-sess-{idx}"),
    });
    (session, ctrl)
}

fn sample_open_spec() -> SessionOpenSpec {
    SessionOpenSpec {
        cwd: "/workspace/demo".into(),
        stage_dir: "/tmp/zf-stage-1".into(),
        model: "claude-sonnet-4-5".into(),
        reasoning_effort: Some("medium".into()),
        permission_mode: Some("default".into()),
        interaction_mode: InteractionMode::Default,
        extra_options: Vec::new(),
        binary_path: Some("/usr/local/bin/claude".into()),
        extra_args: vec!["--flag".into()],
        system_prompt: "系统提示，路径 /tmp/zf-stage-1/skills/SKILL.md".into(),
        env: vec![
            EnvPair {
                key: "ANTHROPIC_API_KEY".into(),
                value: "k1".into(),
            },
            EnvPair {
                key: "ZF_RUN_TOKEN".into(),
                value: "tok-ephemeral-1".into(),
            },
            EnvPair {
                key: "ZF_STAGE_DIR".into(),
                value: "/tmp/zf-stage-1".into(),
            },
        ],
        mcp_servers: vec![McpServerSpec {
            id: "zeroflow-ui".into(),
            transport: McpTransport::Stdio,
            command: Some("/usr/bin/zf".into()),
            args: vec!["ui-mcp".into()],
            url: None,
            headers: Vec::new(),
            env: vec![EnvPair {
                key: "ZF_RUN_TOKEN".into(),
                value: "tok-ephemeral-1".into(),
            }],
            priority: true,
        }],
        hooks: vec![HookSpec {
            event: HookEventKind::PreToolUse,
            matcher: Some("*".into()),
            command: "/usr/bin/zf".into(),
            args: vec!["hook".into(), "pre-tool".into()],
            timeout_secs: 5,
        }],
        skill_roots: vec![SkillRootSpec {
            id: "zeroflow-skills".into(),
            root_dir: "/tmp/zf-stage-1/skills/flat".into(),
            plugin_dir: "/tmp/zf-stage-1/skills/plugin".into(),
        }],
        tool_policy: ToolPolicySpec {
            allow_shell: true,
            allow_file_write: true,
            allowed_tools: vec!["Read".into(), "Bash".into()],
            disallowed_tools: vec!["AskUserQuestion".into()],
            zf_bin_path: "/usr/bin/zf".into(),
        },
        resume_session_id: None,
    }
}

#[test]
fn compute_stage_fingerprint_is_deterministic_and_sensitive_to_isolation_changes() {
    let base = sample_open_spec();
    let fp_base = compute_stage_fingerprint(&base);

    // 变更易变 temp stage_dir、ZF_RUN_TOKEN 与重排 env / allowed_tools 不应破坏指纹命中
    let mut same_logical = base.clone();
    same_logical.stage_dir = "/tmp/zf-stage-2".into();
    same_logical.system_prompt = "系统提示，路径 /tmp/zf-stage-2/skills/SKILL.md".into();
    same_logical.skill_roots[0].root_dir = "/tmp/zf-stage-2/skills/flat".into();
    same_logical.skill_roots[0].plugin_dir = "/tmp/zf-stage-2/skills/plugin".into();
    same_logical.env.reverse();
    for kv in &mut same_logical.env {
        if kv.key == "ZF_RUN_TOKEN" {
            kv.value = "tok-ephemeral-2".into();
        } else if kv.key == "ZF_STAGE_DIR" {
            kv.value = "/tmp/zf-stage-2".into();
        }
    }
    same_logical.mcp_servers[0].env[0].value = "tok-ephemeral-2".into();
    same_logical.tool_policy.allowed_tools.reverse();
    same_logical.resume_session_id = Some("vendor-sess-99".into());
    same_logical.model = "claude-opus-4-6".into();
    assert_eq!(
        compute_stage_fingerprint(&same_logical),
        fp_base,
        "易变临时路径/令牌与动态选项变化不应改变 stage_fingerprint"
    );

    // 任意核心隔离配置变动均应改变指纹
    let mut diff_cwd = base.clone();
    diff_cwd.cwd = "/workspace/other".into();
    assert_ne!(compute_stage_fingerprint(&diff_cwd), fp_base);

    let mut diff_bin = base.clone();
    diff_bin.binary_path = Some("/opt/claude".into());
    assert_ne!(compute_stage_fingerprint(&diff_bin), fp_base);

    let mut diff_mcp = base.clone();
    diff_mcp.mcp_servers.clear();
    assert_ne!(compute_stage_fingerprint(&diff_mcp), fp_base);

    let mut diff_hook = base.clone();
    diff_hook.hooks.clear();
    assert_ne!(compute_stage_fingerprint(&diff_hook), fp_base);

    let mut diff_policy = base.clone();
    diff_policy.tool_policy.allow_shell = false;
    assert_ne!(compute_stage_fingerprint(&diff_policy), fp_base);

    let mut diff_prompt = base.clone();
    diff_prompt.system_prompt = "新系统提示词".into();
    assert_ne!(compute_stage_fingerprint(&diff_prompt), fp_base);

    let mut diff_env = base.clone();
    diff_env.env[0].value = "k2".into();
    assert_ne!(compute_stage_fingerprint(&diff_env), fp_base);
}

#[tokio::test]
async fn warm_pool_reuses_same_fingerprint_and_protects_background_work_from_reaping() {
    let pool = WarmSessionPool::new(Duration::from_secs(600), 2);
    let key1 = SessionPoolKey::new("f1", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens_1 = Arc::clone(&opens);
    let ctrl_slot_1 = Arc::clone(&ctrl_slot);
    let h1 = pool
        .acquire_or_open(key1.clone(), "fp-a".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
            *ctrl_slot_1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();
    assert!(!h1.reused);
    pool.mark_idle(&key1, Instant::now() - Duration::from_secs(900))
        .await;

    // 同指纹第二次获取应零冷启复用
    let opens_2 = Arc::clone(&opens);
    let h2 = pool
        .acquire_or_open(key1.clone(), "fp-a".into(), async move {
            let (sess, _) = spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
            Ok(sess)
        })
        .await
        .unwrap();
    assert!(h2.reused);
    assert_eq!(opens.load(Ordering::SeqCst), 1);
    assert_eq!(h1.generation, h2.generation);

    // 活跃后台服务绝不被 Idle Reaper 误杀
    let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
    ctrl.has_background_work.store(true, Ordering::SeqCst);
    pool.mark_idle(&key1, Instant::now() - Duration::from_secs(900))
        .await;
    assert_eq!(pool.reap_idle_once(Instant::now()).await, 0);
    assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 0);

    // 后台服务结束后正常回收
    ctrl.has_background_work.store(false, Ordering::SeqCst);
    assert_eq!(pool.reap_idle_once(Instant::now()).await, 1);
    assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 1);
    assert!(pool.is_empty());
}

#[tokio::test]
async fn warm_pool_rebuilds_cleanly_when_stage_fingerprint_changes() {
    let pool = WarmSessionPool::default();
    let key = SessionPoolKey::new("f-fp", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let first_ctrl: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens_1 = Arc::clone(&opens);
    let ctrl_1 = Arc::clone(&first_ctrl);
    let h1 = pool
        .acquire_or_open(key.clone(), "fp-v1".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
            *ctrl_1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();
    pool.mark_idle(&key, Instant::now()).await;

    let opens_2 = Arc::clone(&opens);
    let h2 = pool
        .acquire_or_open(key.clone(), "fp-v2".into(), async move {
            let (sess, _) = spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
            Ok(sess)
        })
        .await
        .unwrap();

    assert!(!h2.reused);
    assert_ne!(h1.generation, h2.generation);
    assert_eq!(opens.load(Ordering::SeqCst), 2);
    assert_eq!(
        first_ctrl
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .close_count
            .load(Ordering::SeqCst),
        1,
        "指纹变更重建前必须平滑关闭旧句柄"
    );
}

#[tokio::test]
async fn warm_pool_defers_requires_restart_while_busy_and_closes_when_idle() {
    let pool = WarmSessionPool::default();
    let key = SessionPoolKey::new("f-opt", "orchestrator", "agy");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_1_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens_1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_1_slot);
    let h1 = pool
        .acquire_or_open(key.clone(), "fp-opt".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_1, OptionUpdateOutcome::RequiresRestart, false);
            *c1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();

    let patch = OptionPatch {
        model: None,
        reasoning_effort: None,
        clear_reasoning_effort: false,
        permission_mode: Some("dangerously-skip-permissions".into()),
        interaction_mode: None,
        extra_options: Vec::new(),
    };

    // 忙碌状态下返回 RequiresRestart：不得中途强杀，应延迟到 mark_idle 自动回收
    let outcome = pool.apply_options(&key, patch.clone()).await.unwrap();
    assert_eq!(outcome, OptionUpdateOutcome::RequiresRestart);
    let ctrl1 = ctrl_1_slot.lock().unwrap().clone().unwrap();
    assert_eq!(ctrl1.close_count.load(Ordering::SeqCst), 0);

    // 回合完成进入空闲时自动平滑关闭并摘除
    let recycled = pool.mark_idle(&key, Instant::now()).await;
    assert!(recycled, "挂起 pending_restart 的会话在空闲时应自动回收");
    assert_eq!(ctrl1.close_count.load(Ordering::SeqCst), 1);
    assert!(pool.is_empty());

    // 下一轮获取自动新建第二代句柄
    let opens_2 = Arc::clone(&opens);
    let ctrl_2_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));
    let c2 = Arc::clone(&ctrl_2_slot);
    let h2 = pool
        .acquire_or_open(key.clone(), "fp-opt".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_2, OptionUpdateOutcome::RequiresRestart, false);
            *c2.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();
    assert_ne!(h1.generation, h2.generation);
    pool.mark_idle(&key, Instant::now()).await;

    // 空闲状态下返回 RequiresRestart：立即关闭摘除
    let outcome_idle = pool.apply_options(&key, patch).await.unwrap();
    assert_eq!(outcome_idle, OptionUpdateOutcome::RequiresRestart);
    let ctrl2 = ctrl_2_slot.lock().unwrap().clone().unwrap();
    assert_eq!(ctrl2.close_count.load(Ordering::SeqCst), 1);
    assert!(pool.is_empty());
}

#[tokio::test]
async fn warm_pool_applies_live_and_next_turn_options_without_restart() {
    let pool = WarmSessionPool::default();
    let key = SessionPoolKey::new("f-live", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens_1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let _h1 = pool
        .acquire_or_open(key.clone(), "fp-live".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
            *c1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();
    pool.mark_idle(&key, Instant::now()).await;

    let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
    let patch = OptionPatch {
        model: Some("claude-opus-4-6".into()),
        reasoning_effort: Some("high".into()),
        clear_reasoning_effort: false,
        permission_mode: None,
        interaction_mode: None,
        extra_options: Vec::new(),
    };
    assert_eq!(
        pool.apply_options(&key, patch.clone()).await.unwrap(),
        OptionUpdateOutcome::AppliedLive
    );
    *ctrl.update_outcome.lock().unwrap() = Ok(OptionUpdateOutcome::ApplyOnNextTurn);
    assert_eq!(
        pool.apply_options(&key, patch).await.unwrap(),
        OptionUpdateOutcome::ApplyOnNextTurn
    );
    assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 0);
    assert_eq!(pool.len(), 1);
}

#[tokio::test]
async fn warm_pool_reaps_by_lru_and_protects_pending_permissions() {
    let pool = WarmSessionPool::new(Duration::from_secs(600), 2);
    let opens = Arc::new(AtomicUsize::new(0));
    let now = Instant::now();

    let k1 = SessionPoolKey::new("f1", "orchestrator", "claude");
    let k2 = SessionPoolKey::new("f2", "orchestrator", "claude");
    let k3 = SessionPoolKey::new("f3", "orchestrator", "claude");

    let mut ctrls = Vec::new();
    for (k, age_secs) in [(&k1, 300u64), (&k2, 200u64), (&k3, 100u64)] {
        let opens_i = Arc::clone(&opens);
        let slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));
        let slot_i = Arc::clone(&slot);
        pool.acquire_or_open(k.clone(), "fp".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_i, OptionUpdateOutcome::AppliedLive, false);
            *slot_i.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();
        pool.mark_idle(k, now - Duration::from_secs(age_secs)).await;
        ctrls.push(slot.lock().unwrap().clone().unwrap());
    }

    // 最老的 k1 处于待审批状态，LRU 应跳过 k1 并淘汰次老的 k2
    ctrls[0].pending_permissions.store(1, Ordering::SeqCst);
    let reaped = pool.reap_idle_once(now).await;
    assert_eq!(reaped, 1);
    assert_eq!(
        ctrls[0].close_count.load(Ordering::SeqCst),
        0,
        "待审批会话绝不可被回收"
    );
    assert_eq!(
        ctrls[1].close_count.load(Ordering::SeqCst),
        1,
        "应按 LRU 淘汰次老空闲会话 k2"
    );
    assert_eq!(
        ctrls[2].close_count.load(Ordering::SeqCst),
        0,
        "最新空闲会话 k3 应保留"
    );
    assert_eq!(pool.len(), 2);
}

#[tokio::test]
async fn warm_pool_evicts_dead_and_closes_flow_sessions() {
    let pool = WarmSessionPool::default();
    let opens = Arc::new(AtomicUsize::new(0));
    let k_a = SessionPoolKey::new("flow-1", "orchestrator", "claude");
    let k_b = SessionPoolKey::new("flow-1", "node-a", "codex");
    let k_other = SessionPoolKey::new("flow-2", "orchestrator", "claude");

    for k in [&k_a, &k_b, &k_other] {
        let opens_i = Arc::clone(&opens);
        pool.acquire_or_open(k.clone(), "fp".into(), async move {
            let (sess, _) = spawn_mock_session(&opens_i, OptionUpdateOutcome::AppliedLive, false);
            Ok(sess)
        })
        .await
        .unwrap();
        pool.mark_idle(k, Instant::now()).await;
    }
    assert_eq!(pool.len(), 3);

    assert!(pool.evict_dead(&k_a).await);
    assert!(!pool.evict_dead(&k_a).await);
    assert_eq!(pool.len(), 2);

    let closed = pool.close_flow_sessions("flow-1").await;
    assert_eq!(closed, 1);
    assert_eq!(pool.len(), 1);
}

#[tokio::test]
async fn warm_pool_multiplexes_single_events_stream_across_sequential_turns() {
    let pool = WarmSessionPool::default();
    let key = SessionPoolKey::new("f-multi", "orchestrator", "claude");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    // 第 1 轮
    let opens_1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let h1 = pool
        .acquire_or_open(key.clone(), "fp-m".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
            *c1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();

    let mut sub1 = h1.subscribe_events();
    let turn1 = match h1
        .session
        .start_turn(
            TurnRequest {
                prompt: "hello-1".into(),
                attachments: Vec::new(),
                model_override: None,
                reasoning_effort_override: None,
                permission_mode_override: None,
                interaction_mode_override: None,
                extra_options_override: Vec::new(),
                system_note: None,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(tid) => tid,
        WitResult::Err(e) => panic!("turn 1 failed: {e}"),
    };
    let mut text1 = String::new();
    while let Some(ev) = sub1.recv().await {
        if let PoolSessionEvent::Event(agent_ev) = ev {
            match agent_ev {
                AgentEvent::TextDelta(c) => text1.push_str(&c.delta),
                AgentEvent::TurnCompleted(t) if t.turn_id == turn1 => break,
                _ => {}
            }
        }
    }
    drop(sub1);
    assert_eq!(text1, "reply:hello-1:turn-1");
    assert_eq!(h1.bound_vendor_session_id().as_deref(), Some("mock-sess-1"));
    pool.finish_turn(&key, h1.generation, Instant::now()).await;

    // 第 2 轮复用同一持久 events() 流
    let opens_2 = Arc::clone(&opens);
    let h2 = pool
        .acquire_or_open(key.clone(), "fp-m".into(), async move {
            let (sess, _) = spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
            Ok(sess)
        })
        .await
        .unwrap();
    assert!(h2.reused);
    assert_eq!(h2.generation, h1.generation);
    let mut sub2 = h2.subscribe_events();
    let turn2 = match h2
        .session
        .start_turn(
            TurnRequest {
                prompt: "hello-2".into(),
                attachments: Vec::new(),
                model_override: None,
                reasoning_effort_override: None,
                permission_mode_override: None,
                interaction_mode_override: None,
                extra_options_override: Vec::new(),
                system_note: None,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(tid) => tid,
        WitResult::Err(e) => panic!("turn 2 failed: {e}"),
    };
    let mut text2 = String::new();
    while let Some(ev) = sub2.recv().await {
        if let PoolSessionEvent::Event(agent_ev) = ev {
            match agent_ev {
                AgentEvent::TextDelta(c) => text2.push_str(&c.delta),
                AgentEvent::TurnCompleted(t) if t.turn_id == turn2 => break,
                _ => {}
            }
        }
    }
    assert_eq!(text2, "reply:hello-2:turn-2");
    let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
    assert_eq!(
        ctrl.events_open_count.load(Ordering::SeqCst),
        1,
        "多轮复用只允许调用一次 events() 持久化事件流"
    );
}

#[tokio::test]
async fn spawn_idle_reaper_stops_cleanly_on_drop() {
    let pool = Arc::new(WarmSessionPool::default());
    let guard = WarmSessionPool::spawn_idle_reaper_with_interval(
        Arc::clone(&pool),
        Duration::from_secs(3600),
    );
    drop(guard);
    assert!(pool.is_empty());
}

#[tokio::test]
async fn warm_pool_cancel_in_drop_releases_busy_slot_and_mismatch_evicts_stale_binding() {
    let pool = Arc::new(WarmSessionPool::default());
    let key = SessionPoolKey::new("f-cancel", "clarify", "stub");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens_1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let h1 = pool
        .acquire_or_open(key.clone(), "fp-c".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
            *c1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();
    pool.mark_turn_started(&key, h1.generation, "turn-stalled".into());

    // 模拟调用方 Future 被 timeout 丢弃：同步摘除忙碌槽位，允许下一次立即重新获取
    assert!(pool.cancel_and_evict_generation_in_drop(
        &key,
        h1.generation,
        Some("turn-stalled".into())
    ));
    assert!(pool.is_empty());

    let opens_2 = Arc::clone(&opens);
    let h2 = pool
        .acquire_or_open(key.clone(), "fp-c".into(), async move {
            let (sess, _) = spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
            Ok(sess)
        })
        .await
        .unwrap();
    assert_ne!(h1.generation, h2.generation);
    // 消费一次事件流确保 SessionBound("mock-sess-2") 已落入 dispatcher
    let mut sub = h2.subscribe_events();
    let _ = sub.recv().await;
    drop(sub);
    pool.finish_turn(&key, h2.generation, Instant::now()).await;

    // 相同 resume_session_id 兼容保留，请求 None（FreshFullHandoff）或不同 ID 则摘除防时间倒流
    assert!(!pool.evict_if_session_mismatch(&key, Some("mock-sess-2")).await);
    assert_eq!(pool.len(), 1);
    assert!(pool.evict_if_session_mismatch(&key, None).await);
    assert!(pool.is_empty());
}

// -----------------------------------------------------------------------------
// Task 8 复核回归测试（零 sleep，全量确定性门闩同步）
// -----------------------------------------------------------------------------

#[tokio::test]
async fn option_reset_some_to_none_and_removed_extra_options_trigger_rebuild() {
    let mut high_priv = sample_open_spec();
    high_priv.permission_mode = Some("dangerously-skip-permissions".into());
    high_priv.reasoning_effort = Some("high".into());
    high_priv.extra_options = vec![
        OptionValue {
            id: "speed".into(),
            value: "fast".into(),
        },
        OptionValue {
            id: "strict".into(),
            value: "true".into(),
        },
    ];
    let applied = AppliedSessionOptions::from_open_spec(&high_priv);

    // 1. 相同配置返回 NoOp
    assert_eq!(applied.diff_to_open_spec(&high_priv), OptionSyncPlan::NoOp);

    // 2. permission_mode: Some("dangerously-skip-permissions") -> None 必须强制重建，绝不静默保留旧高权限
    let mut reset_perm = high_priv.clone();
    reset_perm.permission_mode = None;
    assert_eq!(
        applied.diff_to_open_spec(&reset_perm),
        OptionSyncPlan::RequiresRebuild
    );

    // 3. reasoning_effort: Some -> None 必须强制重建
    let mut reset_effort = high_priv.clone();
    reset_effort.reasoning_effort = None;
    assert_eq!(
        applied.diff_to_open_spec(&reset_effort),
        OptionSyncPlan::RequiresRebuild
    );

    // 4. model: 非空 -> 空 必须强制重建
    let mut reset_model = high_priv.clone();
    reset_model.model = String::new();
    assert_eq!(
        applied.diff_to_open_spec(&reset_model),
        OptionSyncPlan::RequiresRebuild
    );

    // 5. extra_options 移除已有键必须强制重建
    let mut drop_extra = high_priv.clone();
    drop_extra.extra_options.retain(|o| o.id != "strict");
    assert_eq!(
        applied.diff_to_open_spec(&drop_extra),
        OptionSyncPlan::RequiresRebuild
    );

    // 6. 端到端验证 sync_spec_options_if_idle：立即关闭旧高权限代际，不调用 update_options，下一次获取冷启重建
    let pool = WarmSessionPool::default();
    let key = SessionPoolKey::new("f-reset-perm", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));
    let fp = compute_stage_fingerprint(&high_priv);

    let opens_1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let h1 = pool
        .acquire_or_open_with_attachments(
            key.clone(),
            fp.clone(),
            SessionOpenAttachments {
                applied_options: Some(AppliedSessionOptions::from_open_spec(&high_priv)),
                ..Default::default()
            },
            async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens_1, OptionUpdateOutcome::AppliedLive, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            },
        )
        .await
        .unwrap();
    pool.mark_idle(&key, Instant::now()).await;

    let outcome = pool.sync_spec_options_if_idle(&key, &reset_perm).await;
    assert_eq!(outcome, Some(OptionUpdateOutcome::RequiresRestart));
    let ctrl1 = ctrl_slot.lock().unwrap().clone().unwrap();
    assert_eq!(
        ctrl1.update_call_count.load(Ordering::SeqCst),
        0,
        "清空权限模式必须直接重建，不得仅发空 update_options 补丁"
    );
    assert_eq!(
        ctrl1.close_count.load(Ordering::SeqCst),
        1,
        "旧高权限会话必须被立即关闭"
    );
    assert!(pool.is_empty());

    let opens_2 = Arc::clone(&opens);
    let h2 = pool
        .acquire_or_open_with_attachments(
            key.clone(),
            fp,
            SessionOpenAttachments {
                applied_options: Some(AppliedSessionOptions::from_open_spec(&reset_perm)),
                ..Default::default()
            },
            async move {
                let (sess, _) =
                    spawn_mock_session(&opens_2, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            },
        )
        .await
        .unwrap();
    assert!(!h2.reused);
    assert_ne!(h1.generation, h2.generation);
    assert_eq!(opens.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn concurrent_acquire_or_open_on_same_new_key_serializes_without_double_spawn() {
    let pool = Arc::new(WarmSessionPool::default());
    let key = SessionPoolKey::new("f-serial", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl1_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();

    let pool1 = Arc::clone(&pool);
    let key1 = key.clone();
    let opens1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl1_slot);
    let t1 = tokio::spawn(async move {
        pool1
            .acquire_or_open(key1, "fp-serial".into(), async move {
                let _ = entered_tx.send(());
                let _ = release_rx.await;
                let (sess, ctrl) =
                    spawn_mock_session(&opens1, OptionUpdateOutcome::AppliedLive, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
    });

    // 等 Task 1 确实进入 opener 并持有每键互斥锁
    entered_rx.await.unwrap();

    // 并发发起对同一新键的第二次 acquire_or_open：必须等待第一把键锁，绝不并发双开
    let pool2 = Arc::clone(&pool);
    let key2 = key.clone();
    let opens2 = Arc::clone(&opens);
    let t2 = tokio::spawn(async move {
        pool2
            .acquire_or_open(key2, "fp-serial".into(), async move {
                let (sess, _) =
                    spawn_mock_session(&opens2, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            })
            .await
    });

    // 让出调度确保 Task 2 已到达每键互斥锁排队点，且仍未触发双开
    for _ in 0..4 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        opens.load(Ordering::SeqCst),
        0,
        "Task 1 尚未完成 opener 前，Task 2 不得绕过键锁并发冷启"
    );

    // 放行 Task 1
    let _ = release_tx.send(());
    let r1 = t1.await.unwrap();
    let r2 = t2.await.unwrap();

    let h1 = r1.expect("首个 acquire_or_open 应成功");
    assert!(!h1.reused);
    assert!(
        r2.is_err(),
        "首个会话入池且处于忙碌态后，并发竞争方应优雅返回忙碌错误而非双开踩杀"
    );
    assert_eq!(opens.load(Ordering::SeqCst), 1, "只允许冷启一次，严禁双开");
    let ctrl1 = ctrl1_slot.lock().unwrap().clone().unwrap();
    assert_eq!(
        ctrl1.close_count.load(Ordering::SeqCst),
        0,
        "首个存活会话绝不可被并发竞争方误杀"
    );
    assert_eq!(pool.len(), 1);
}

#[tokio::test]
async fn close_flow_sessions_racing_with_inflight_opener_prevents_orphan_insertion() {
    let pool = Arc::new(WarmSessionPool::default());
    let key_race = SessionPoolKey::new("flow-race", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();

    let pool1 = Arc::clone(&pool);
    let key1 = key_race.clone();
    let opens1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let open_task = tokio::spawn(async move {
        pool1
            .acquire_or_open(key1, "fp-race".into(), async move {
                let _ = entered_tx.send(());
                let _ = release_rx.await;
                let (sess, ctrl) =
                    spawn_mock_session(&opens1, OptionUpdateOutcome::AppliedLive, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            })
            .await
    });

    // 等待 opener 正在途运行
    entered_rx.await.unwrap();

    // 在 opener 完成前并发关闭该工作流
    assert_eq!(pool.close_flow_sessions("flow-race").await, 0);

    // 放行 opener，返回刚启动的会话句柄
    let _ = release_tx.send(());
    let res = open_task.await.unwrap();
    assert!(
        res.is_err(),
        "在途 opener 遭遇并发 close_flow_sessions 后必须拒绝入池"
    );
    assert!(pool.is_empty(), "已关闭的工作流绝不可残留孤儿热会话");
    let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
    assert_eq!(
        ctrl.close_count.load(Ordering::SeqCst),
        1,
        "被拒绝入池的新会话必须立即平滑关闭"
    );

    // 反向验证：关闭不相关的其他工作流不应误伤正常在途打开的 flow-safe
    let key_safe = SessionPoolKey::new("flow-safe", "orchestrator", "claude-code");
    let (e2_tx, e2_rx) = oneshot::channel();
    let (r2_tx, r2_rx) = oneshot::channel();
    let pool2 = Arc::clone(&pool);
    let key2 = key_safe.clone();
    let opens2 = Arc::clone(&opens);
    let safe_task = tokio::spawn(async move {
        pool2
            .acquire_or_open(key2, "fp-safe".into(), async move {
                let _ = e2_tx.send(());
                let _ = r2_rx.await;
                let (sess, _) =
                    spawn_mock_session(&opens2, OptionUpdateOutcome::AppliedLive, false);
                Ok(sess)
            })
            .await
    });
    e2_rx.await.unwrap();
    assert_eq!(pool.close_flow_sessions("flow-unrelated").await, 0);
    let _ = r2_tx.send(());
    assert!(
        safe_task.await.unwrap().is_ok(),
        "关闭无关工作流不得中断其他工作流的在途冷启"
    );
    assert_eq!(pool.len(), 1);
}

#[tokio::test]
async fn reap_idle_once_skips_session_refreshed_during_health_check() {
    let pool = Arc::new(WarmSessionPool::new(Duration::from_secs(600), 2));
    let key = SessionPoolKey::new("f-toctou", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let _h1 = pool
        .acquire_or_open(key.clone(), "fp-t".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens1, OptionUpdateOutcome::AppliedLive, false);
            *c1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();

    let now = Instant::now();
    // 初始标记为已超期空闲（900s > 600s TTL）
    pool.mark_idle(&key, now - Duration::from_secs(900)).await;

    let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
    let (entered_rx, release_tx) = ctrl.arm_health_gate();

    let pool_reap = Arc::clone(&pool);
    let reap_task = tokio::spawn(async move { pool_reap.reap_idle_once(now).await });

    // 等 Idle Reaper 进入 health_check().await 探测窗口
    entered_rx.await.unwrap();

    // 在探测窗口期内，该会话被再次激活并刷新为最新活跃时间戳（同代际且恢复为空闲）
    pool.mark_idle(&key, now).await;

    // 放行 health_check，验证 Reaper 持锁复核后跳过该会话，绝不误杀
    let _ = release_tx.send(());
    let reaped = reap_task.await.unwrap();
    assert_eq!(reaped, 0, "探测窗口期内已刷新活跃时间的会话绝不可被回收");
    assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 0);
    assert_eq!(pool.len(), 1);
}

#[tokio::test]
async fn sync_spec_options_if_idle_claims_busy_and_evicts_only_matching_generation_on_error() {
    let pool = Arc::new(WarmSessionPool::default());
    let key = SessionPoolKey::new("f-sync-busy", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let base_spec = sample_open_spec();
    let mut updated_spec = base_spec.clone();
    updated_spec.model = "claude-opus-4-6".into();
    let fp = compute_stage_fingerprint(&base_spec);

    let opens1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let h1 = pool
        .acquire_or_open_with_attachments(
            key.clone(),
            fp.clone(),
            SessionOpenAttachments {
                applied_options: Some(AppliedSessionOptions::from_open_spec(&base_spec)),
                ..Default::default()
            },
            async move {
                let (sess, ctrl) =
                    spawn_mock_session(&opens1, OptionUpdateOutcome::AppliedLive, false);
                *c1.lock().unwrap() = Some(ctrl);
                Ok(sess)
            },
        )
        .await
        .unwrap();
    pool.mark_idle(&key, Instant::now()).await;

    let ctrl1 = ctrl_slot.lock().unwrap().clone().unwrap();
    *ctrl1.update_outcome.lock().unwrap() = Err("mock update_options failure".into());
    let (entered_rx, release_tx) = ctrl1.arm_update_gate();

    let pool_sync = Arc::clone(&pool);
    let key_sync = key.clone();
    let spec_sync = updated_spec.clone();
    let sync_task = tokio::spawn(async move {
        pool_sync.sync_spec_options_if_idle(&key_sync, &spec_sync).await
    });

    // 等 sync_spec_options_if_idle 进入 update_options().await
    entered_rx.await.unwrap();

    // 期间必须已占住 busy 位，防止并发 acquire_or_open 碰撞正在更新选项的会话
    let opens_concurrent = Arc::clone(&opens);
    let concurrent_borrow = pool
        .acquire_or_open(key.clone(), fp.clone(), async move {
            let (sess, _) =
                spawn_mock_session(&opens_concurrent, OptionUpdateOutcome::AppliedLive, false);
            Ok(sess)
        })
        .await;
    assert!(
        concurrent_borrow.is_err(),
        "update_options 执行期间槽位必须标忙，阻止并发借用碰撞"
    );

    // 放行 update_options 返回 Err：必须按精确代际 evict_generation 摘除旧会话
    let _ = release_tx.send(());
    assert_eq!(sync_task.await.unwrap(), None);
    assert_eq!(ctrl1.close_count.load(Ordering::SeqCst), 1);
    assert!(pool.is_empty());

    // 下一轮冷启不受影响
    let opens2 = Arc::clone(&opens);
    let h2 = pool
        .acquire_or_open(key, fp, async move {
            let (sess, _) = spawn_mock_session(&opens2, OptionUpdateOutcome::AppliedLive, false);
            Ok(sess)
        })
        .await
        .unwrap();
    assert_ne!(h1.generation, h2.generation);
}

#[tokio::test]
async fn stale_turn1_events_between_turns_and_mismatched_turn_id_do_not_leak_into_turn2() {
    let pool = WarmSessionPool::default();
    let key = SessionPoolKey::new("f-leak", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let h1 = pool
        .acquire_or_open(key.clone(), "fp-leak".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens1, OptionUpdateOutcome::AppliedLive, false);
            *c1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();

    // 消费 Turn 1 并将订阅者丢弃，模拟回合结束后的空窗期
    let mut sub1 = h1.subscribe_events();
    let turn1 = match h1
        .session
        .start_turn(
            TurnRequest {
                prompt: "turn-one".into(),
                attachments: Vec::new(),
                model_override: None,
                reasoning_effort_override: None,
                permission_mode_override: None,
                interaction_mode_override: None,
                extra_options_override: Vec::new(),
                system_note: None,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(tid) => tid,
        WitResult::Err(e) => panic!("turn 1 failed: {e}"),
    };
    while let Some(ev) = sub1.recv().await {
        if matches!(ev, PoolSessionEvent::Event(AgentEvent::TurnCompleted(ref t)) if t.turn_id == turn1) {
            break;
        }
    }
    drop(sub1);

    // 在 Turn 1 与 Turn 2 间隙注入一批上一回合晚到帧 + 一条会话级事件
    let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
    ctrl.emit(AgentEvent::TextDelta(TextChunkEvent {
        turn_id: turn1.clone(),
        subagent_id: None,
        delta: "STALE_TURN1_TEXT".into(),
    }));
    ctrl.emit(AgentEvent::ThinkingDelta(TextChunkEvent {
        turn_id: turn1.clone(),
        subagent_id: None,
        delta: "STALE_TURN1_THINKING".into(),
    }));
    ctrl.emit(AgentEvent::ToolStarted(ToolStartedEvent {
        turn_id: turn1.clone(),
        subagent_id: None,
        call_id: "stale-call-1".into(),
        spec_json: r#"{"name":"Read","input":{}}"#.into(),
    }));
    ctrl.emit(AgentEvent::ToolFinished(ToolFinishedEvent {
        turn_id: turn1.clone(),
        subagent_id: None,
        call_id: "stale-call-1".into(),
        is_error: false,
        output: "stale-out".into(),
    }));
    ctrl.emit(AgentEvent::Usage(TokenUsage {
        input_tokens: 9999,
        output_tokens: 8888,
        cache_read_tokens: 7777,
    }));
    ctrl.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
        turn_id: turn1.clone(),
        summary: Some("STALE_SUMMARY".into()),
        error: None,
        interrupted: false,
    }));
    // 会话级事件应被保留，同时作为确定性屏障确认上述晚到帧已全部过泵
    ctrl.emit(AgentEvent::SessionBound("mock-sess-1-rebound".into()));

    // 确定性等待事件泵处理完上述整批消息（无需 sleep）
    while h1.bound_vendor_session_id().as_deref() != Some("mock-sess-1-rebound") {
        tokio::task::yield_now().await;
    }

    // 订阅并执行 Turn 2：绝不可收到 Turn 1 的任何晚到回合事件
    let mut sub2 = h1.subscribe_events();
    let turn2 = match h1
        .session
        .start_turn(
            TurnRequest {
                prompt: "turn-two".into(),
                attachments: Vec::new(),
                model_override: None,
                reasoning_effort_override: None,
                permission_mode_override: None,
                interaction_mode_override: None,
                extra_options_override: Vec::new(),
                system_note: None,
            },
            InvokeOpts::default(),
        )
        .await
        .unwrap()
    {
        WitResult::Ok(tid) => tid,
        WitResult::Err(e) => panic!("turn 2 failed: {e}"),
    };

    let mut acc = TurnStreamAccumulator::new(None, true);
    let noop_emit = |_: &str,
                     _: Option<String>,
                     _: Option<String>,
                     _: Option<String>,
                     _: Option<bool>,
                     _: String| {};

    // 同时测试第二道防线：即使订阅后仍有带 turn-1 ID 的晚到帧到达 TurnStreamAccumulator，也必须按 turn_id 过滤
    acc.handle_common_event(
        &turn2,
        &AgentEvent::TextDelta(TextChunkEvent {
            turn_id: turn1.clone(),
            subagent_id: None,
            delta: "INFLIGHT_STALE_TURN1".into(),
        }),
        &noop_emit,
    );
    acc.handle_common_event(
        &turn2,
        &AgentEvent::TurnCompleted(TurnTerminalEvent {
            turn_id: turn1.clone(),
            summary: Some("INFLIGHT_STALE_DONE".into()),
            error: None,
            interrupted: false,
        }),
        &noop_emit,
    );
    assert!(
        !acc.saw_completed,
        "Turn 1 的 TurnCompleted 绝不可误将 Turn 2 标记为完成"
    );

    while let Some(ev) = sub2.recv().await {
        if let PoolSessionEvent::Event(agent_ev) = ev {
            let done = matches!(&agent_ev, AgentEvent::TurnCompleted(t) if t.turn_id == turn2);
            acc.handle_common_event(&turn2, &agent_ev, &noop_emit);
            if done {
                break;
            }
        }
    }

    assert_eq!(acc.reply, format!("reply:turn-two:{turn2}"));
    assert!(acc.thinking_buf.is_empty());
    assert!(acc.recorded_tools.is_empty());
    assert_eq!(acc.input_tokens, 0);
    assert_eq!(acc.vendor_session_id.as_deref(), Some("mock-sess-1-rebound"));
    assert!(acc.saw_completed);
    assert_eq!(acc.final_summary.as_deref(), Some("done:turn-2"));
}

#[tokio::test]
async fn cancelled_eviction_still_completes_graceful_close_in_background() {
    let pool = Arc::new(WarmSessionPool::default());
    let key = SessionPoolKey::new("f-cancel-close", "orchestrator", "claude-code");
    let opens = Arc::new(AtomicUsize::new(0));
    let ctrl_slot: Arc<StdMutex<Option<MockSessionControl>>> = Arc::new(StdMutex::new(None));

    let opens1 = Arc::clone(&opens);
    let c1 = Arc::clone(&ctrl_slot);
    let h1 = pool
        .acquire_or_open(key.clone(), "fp-cc".into(), async move {
            let (sess, ctrl) =
                spawn_mock_session(&opens1, OptionUpdateOutcome::AppliedLive, false);
            *c1.lock().unwrap() = Some(ctrl);
            Ok(sess)
        })
        .await
        .unwrap();

    let ctrl = ctrl_slot.lock().unwrap().clone().unwrap();
    let (entered_rx, release_tx, done_rx) = ctrl.arm_close_gate();

    // 模拟调用方在 evict_generation await 期间被外部取消（中止调用方任务）
    let pool_evict = Arc::clone(&pool);
    let key_evict = key.clone();
    let gen = h1.generation;
    let evict_caller =
        tokio::spawn(async move { pool_evict.evict_generation(&key_evict, gen).await });

    // 等 close() 真正开始后立即中止调用方 Future
    entered_rx.await.unwrap();
    evict_caller.abort();
    let _ = evict_caller.await;

    // 放行 close()，验证后台分离任务依然把 close() 执行到底，绝不半路夭折
    let _ = release_tx.send(());
    done_rx.await.unwrap();
    assert_eq!(ctrl.close_count.load(Ordering::SeqCst), 1);
    assert!(pool.is_empty());
}

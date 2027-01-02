//! 共享运行时 Adapter v3 契约测试套。
//! 供全部 9 个仓内运行时插件在各自集成/单元测试中直接调用，验证热会话复用、
//! 原生权限模式与动态选项更新、双向实时审批、嵌套 Subagent 生命周期与乱序纠偏合并、
//! 以及双段式中断与无残留关闭 5 项核心契约不变量。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use zf_contracts::zeroflow_runtime::adapter::{Adapter, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, CheckpointRef, ForkRequest, OptionPatch, OptionUpdateOutcome, PermissionReply,
    PermissionReplyDecision, QueueDeliveryMode, RewindAction, RewindRequest, RewindSupport,
    RuntimeCapability, SessionOpenSpec, SideQuestionMode, SideQuestionRequest, SteeringMode,
    SubagentStatus, TurnRequest,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedReceiver;
use zpf_sdk::InvokeOpts;

/// 契约测试输入夹具：各插件可填入自身隔离 Mock CLI 对应的会话规格与轮次请求。
#[derive(Debug, Clone)]
pub struct ContractFixture {
    /// 打开长驻会话的规格（需指向隔离临时目录与 Mock CLI）。
    pub open_spec: SessionOpenSpec,
    /// 热会话复用第 1 轮请求。
    pub turn_one: TurnRequest,
    /// 热会话复用第 2 轮请求（必须在同一存活会话内完成）。
    pub turn_two: TurnRequest,
    /// 动态选项变更补丁（权限模式/思考等级/Plan/模型）。
    pub option_patch: OptionPatch,
    /// 若非空，校验 `probe()` 声明的 `permission_modes` 必须包含其中全部 ID。
    pub expected_permission_mode_ids: Vec<String>,
    /// 若为 `Some`，校验 `update_options` 返回值必须精确等于该结果。
    pub expected_option_outcome: Option<OptionUpdateOutcome>,
    /// 触发 `PermissionRequested` 的轮次请求；缺省复用 `turn_one`。
    pub permission_turn: Option<TurnRequest>,
    /// 审批回调测试使用的裁决（默认 `AllowOnce`）。
    pub permission_reply_decision: PermissionReplyDecision,
    /// 审批拒绝/反馈测试时透传的纠偏反馈文本。
    pub permission_deny_feedback: Option<String>,
    /// 触发嵌套 Subagent（及可选乱序 provisional ID 合并）的轮次请求；缺省复用 `turn_one`。
    pub subagent_turn: Option<TurnRequest>,
    /// 是否强制要求至少观测到一条带 `parent_subagent_id` 的嵌套 Subagent 事件。
    pub require_nested_subagent: bool,
    /// 是否强制要求至少观测到一条带 `replaces_provisional_id` 的临时 ID 合并事件。
    pub require_provisional_merge: bool,
    /// 是否在检测到运行中子代理后额外校验 `stop_subagent` 能将其收口为 `Stopped`。
    pub check_stop_subagent: bool,
    /// 触发双段式中断的轮次请求（应保持运行直至收到中断指令）；缺省复用 `turn_one`。
    pub interrupt_turn: Option<TurnRequest>,
    /// 单步事件等待超时上限。
    pub event_timeout: Duration,
}

impl ContractFixture {
    /// 使用最简参数构造契约测试夹具，其余可选字段采用安全默认值。
    pub fn new(
        open_spec: SessionOpenSpec,
        turn_one: TurnRequest,
        turn_two: TurnRequest,
        option_patch: OptionPatch,
    ) -> Self {
        Self {
            open_spec,
            turn_one,
            turn_two,
            option_patch,
            expected_permission_mode_ids: Vec::new(),
            expected_option_outcome: None,
            permission_turn: None,
            permission_reply_decision: PermissionReplyDecision::AllowOnce,
            permission_deny_feedback: None,
            subagent_turn: None,
            require_nested_subagent: false,
            require_provisional_merge: false,
            check_stop_subagent: false,
            interrupt_turn: None,
            event_timeout: Duration::from_secs(5),
        }
    }
}

fn unwrap_wit<T>(res: zpf_sdk::Result<WitResult<T, String>>, ctx: &str) -> Result<T> {
    match res.with_context(|| format!("{ctx} RPC 调用失败"))? {
        WitResult::Ok(v) => Ok(v),
        WitResult::Err(err) => bail!("{ctx} 返回业务错误: {err}"),
    }
}

async fn recv_event(rx: &mut TypedReceiver<AgentEvent>, ctx: &str) -> Result<AgentEvent> {
    match rx.recv().await {
        Some(Ok(ev)) => Ok(ev),
        Some(Err(err)) => bail!("{ctx} 事件流出错: {err}"),
        None => bail!("{ctx} 事件流在预期终态前提前关闭"),
    }
}

async fn next_event(rx: &mut TypedReceiver<AgentEvent>, timeout: Duration, ctx: &str) -> Result<AgentEvent> {
    tokio::time::timeout(timeout, recv_event(rx, ctx))
        .await
        .with_context(|| format!("{ctx} 等待事件超时（{timeout:?}）"))?
}

fn is_terminal_subagent_status(status: SubagentStatus) -> bool {
    matches!(
        status,
        SubagentStatus::Completed | SubagentStatus::Failed | SubagentStatus::Stopped
    )
}

/// 校验 1：热会话连续 2 轮复用（第 2 轮不更换会话绑定、不中断存活态）。
pub async fn assert_warm_session_reuses_process<A: Adapter>(
    adapter: &A,
    fixture: &ContractFixture,
) -> Result<()> {
    let session = unwrap_wit(
        adapter.open_session(fixture.open_spec.clone()).await,
        "warm_session.open_session",
    )?;
    let mut rx = session
        .events(InvokeOpts::default())
        .await
        .context("warm_session.events 订阅失败")?;

    let turn1_id = unwrap_wit(
        session
            .start_turn(fixture.turn_one.clone(), InvokeOpts::default())
            .await,
        "warm_session.start_turn(1)",
    )?;
    let mut bound_id: Option<String> = None;
    loop {
        match next_event(&mut rx, fixture.event_timeout, "warm_session.turn1").await? {
            AgentEvent::SessionBound(sid) => {
                if let Some(prev) = &bound_id {
                    if prev != &sid {
                        bail!("第 1 轮内会话绑定 ID 意外变化: {prev} -> {sid}");
                    }
                }
                bound_id = Some(sid);
            }
            AgentEvent::SessionEnded(reason) => {
                bail!("第 1 轮期间会话意外结束: {reason:?}");
            }
            AgentEvent::TurnCompleted(ev) if ev.turn_id == turn1_id => break,
            AgentEvent::TurnFailed(ev) if ev.turn_id == turn1_id => {
                bail!("第 1 轮意外失败: {:?}", ev.error);
            }
            _ => {}
        }
    }
    if bound_id.is_none() {
        bail!("第 1 轮结束前适配器必须发出 AgentEvent::SessionBound");
    }

    let health_mid = session
        .health_check(InvokeOpts::default())
        .await
        .context("warm_session.health_check(mid) 失败")?;
    if !health_mid.alive {
        bail!("第 1 轮结束后热会话必须保持 alive=true，禁止冷启杀进程");
    }
    if health_mid.busy {
        bail!("第 1 轮结束后热会话 busy 必须收敛为 false");
    }

    let turn2_id = unwrap_wit(
        session
            .start_turn(fixture.turn_two.clone(), InvokeOpts::default())
            .await,
        "warm_session.start_turn(2)",
    )?;
    if turn2_id == turn1_id {
        bail!("第 2 轮返回了与第 1 轮相同的 turn_id: {turn2_id}");
    }
    loop {
        match next_event(&mut rx, fixture.event_timeout, "warm_session.turn2").await? {
            AgentEvent::SessionBound(sid) => {
                if let Some(prev) = &bound_id {
                    if prev != &sid {
                        bail!("热会话第 2 轮发生冷重启或更换会话 ID: {prev} -> {sid}");
                    }
                }
                bound_id = Some(sid);
            }
            AgentEvent::SessionEnded(reason) => {
                bail!("第 2 轮期间热会话意外结束: {reason:?}");
            }
            AgentEvent::TurnCompleted(ev) if ev.turn_id == turn2_id => break,
            AgentEvent::TurnFailed(ev) if ev.turn_id == turn2_id => {
                bail!("第 2 轮意外失败: {:?}", ev.error);
            }
            _ => {}
        }
    }

    let _ = unwrap_wit(
        session.close(InvokeOpts::default()).await,
        "warm_session.close",
    )?;
    let health_after = session
        .health_check(InvokeOpts::default())
        .await
        .context("warm_session.health_check(after_close) 失败")?;
    if health_after.alive {
        bail!("warm_session close() 返回后 health_check.alive 仍为 true，存在进程/句柄残留");
    }
    Ok(())
}

/// 校验 `zeroflow:runtime@3.2.0` 能力位内部一致性，禁止虚标能力。
pub fn validate_runtime_v3_2_capabilities(caps: &RuntimeCapability) -> Result<()> {
    if caps.supports_stop_subagent && !caps.supports_native_subagents {
        bail!("能力虚标: supports_stop_subagent=true 但 supports_native_subagents=false");
    }
    if caps.supports_compact_instructions && !caps.supports_compact {
        bail!("能力虚标: supports_compact_instructions=true 但 supports_compact=false");
    }
    if caps.supports_staged_rewind && caps.rewind == RewindSupport::None {
        bail!("能力虚标: supports_staged_rewind=true 但 rewind=none");
    }
    if caps.side_question == SideQuestionMode::EphemeralFork && !caps.supports_fork {
        bail!("能力虚标: side_question=ephemeral-fork 但 supports_fork=false");
    }
    if caps.supports_queue_mode
        && !caps.supports_native_followup_queue
        && caps.steering == SteeringMode::None
    {
        bail!(
            "能力虚标: supports_queue_mode=true 但 supports_native_followup_queue=false 且 steering=none"
        );
    }
    Ok(())
}

fn assert_unsupported_wit_err<T>(
    res: zpf_sdk::Result<WitResult<T, String>>,
    label: &str,
) -> Result<()> {
    match res.with_context(|| format!("{label} RPC 调用失败"))? {
        WitResult::Ok(_) => bail!("{label} 在能力未声明时不得静默返回 Ok"),
        WitResult::Err(msg) if msg.trim().is_empty() => {
            bail!("{label} 返回了空错误信息，必须返回明确不支持原因")
        }
        WitResult::Err(_) => Ok(()),
    }
}

/// 校验能力未声明或仅支持历史回滚时，调用对应 3.2.0 方法必须返回非空 `Err`，不得静默成功。
pub async fn assert_unsupported_v3_2_methods_return_err(
    caps: &RuntimeCapability,
    session: &AgentSession,
) -> Result<()> {
    let dummy_checkpoint = CheckpointRef {
        checkpoint_id: "contract-probe-cp".into(),
        turn_id: "contract-probe-turn".into(),
        user_message_id: None,
        fingerprint: None,
        occurrence: None,
        includes_files: false,
    };

    if !caps.supports_fork {
        assert_unsupported_wit_err(
            session
                .fork(
                    ForkRequest {
                        at_checkpoint: None,
                        ephemeral: false,
                        model_override: None,
                    },
                    InvokeOpts::default(),
                )
                .await,
            "v3_2.fork(unsupported)",
        )?;
    }
    if caps.rewind == RewindSupport::None {
        assert_unsupported_wit_err(
            session
                .rewind(
                    RewindRequest {
                        action: RewindAction::Apply,
                        checkpoint: Some(dummy_checkpoint.clone()),
                        revert_files: false,
                    },
                    InvokeOpts::default(),
                )
                .await,
            "v3_2.rewind(none)",
        )?;
    }
    if caps.rewind == RewindSupport::HistoryOnly {
        assert_unsupported_wit_err(
            session
                .rewind(
                    RewindRequest {
                        action: RewindAction::Apply,
                        checkpoint: Some(dummy_checkpoint.clone()),
                        revert_files: true,
                    },
                    InvokeOpts::default(),
                )
                .await,
            "v3_2.rewind(history_only_revert_files)",
        )?;
    }
    if !caps.supports_staged_rewind {
        assert_unsupported_wit_err(
            session
                .rewind(
                    RewindRequest {
                        action: RewindAction::Stage,
                        checkpoint: Some(dummy_checkpoint),
                        revert_files: false,
                    },
                    InvokeOpts::default(),
                )
                .await,
            "v3_2.rewind(staged_unsupported)",
        )?;
    }
    if !caps.supports_native_followup_queue {
        assert_unsupported_wit_err(
            session
                .enqueue_followup(
                    "contract-probe".into(),
                    Vec::new(),
                    InvokeOpts::default(),
                )
                .await,
            "v3_2.enqueue_followup(unsupported)",
        )?;
    }
    if !caps.supports_queue_mode {
        assert_unsupported_wit_err(
            session
                .configure_queue(
                    Some(QueueDeliveryMode::All),
                    None,
                    false,
                    InvokeOpts::default(),
                )
                .await,
            "v3_2.configure_queue(unsupported)",
        )?;
    }
    if !caps.supports_auto_compaction_toggle {
        assert_unsupported_wit_err(
            session
                .set_auto_compaction(false, InvokeOpts::default())
                .await,
            "v3_2.set_auto_compaction(unsupported)",
        )?;
    }
    if caps.side_question == SideQuestionMode::None {
        assert_unsupported_wit_err(
            session
                .ask_side_question(
                    SideQuestionRequest {
                        question: "contract-probe".into(),
                        history: Vec::new(),
                    },
                    InvokeOpts::default(),
                )
                .await,
            "v3_2.ask_side_question(unsupported)",
        )?;
    }
    if !caps.supports_turn_diff {
        assert_unsupported_wit_err(
            session.get_session_diff(InvokeOpts::default()).await,
            "v3_2.get_session_diff(unsupported)",
        )?;
    }
    Ok(())
}

/// 校验 2：原生权限模式声明合法性及 `update_options` 返回契约。
pub async fn assert_permission_mode_and_option_update<A: Adapter>(
    adapter: &A,
    fixture: &ContractFixture,
) -> Result<()> {
    let info = adapter
        .probe()
        .await
        .context("permission_and_options.probe 失败")?;

    validate_runtime_v3_2_capabilities(&info.capabilities)?;

    let mut seen_ids = BTreeSet::new();
    for mode in &info.permission_modes {
        if mode.id.trim().is_empty() {
            bail!("probe() 返回了空 permission_modes ID");
        }
        if mode.id != mode.id.trim() {
            bail!("probe() 返回了含首尾空白的 permission_modes ID: {:?}", mode.id);
        }
        if !seen_ids.insert(mode.id.clone()) {
            bail!("probe() 返回了重复 permission_modes ID: {}", mode.id);
        }
        if !(1..=4).contains(&mode.rank) {
            bail!(
                "probe() 中模式 `{}` 的 rank 非法: {}（仅允许 1..=4）",
                mode.id,
                mode.rank
            );
        }
    }
    if let Some(raw_def) = info.default_permission_mode.as_deref() {
        if raw_def != raw_def.trim() {
            bail!("default_permission_mode `{raw_def}` 不得包含首尾空白");
        }
        if !raw_def.is_empty() && !seen_ids.contains(raw_def) {
            bail!("default_permission_mode `{raw_def}` 未在 permission_modes 中声明");
        }
    }
    for expected_id in &fixture.expected_permission_mode_ids {
        if !seen_ids.contains(expected_id) {
            bail!("permission_modes 缺少预期原生模式 ID: {expected_id}");
        }
    }

    let session = unwrap_wit(
        adapter.open_session(fixture.open_spec.clone()).await,
        "permission_and_options.open_session",
    )?;
    assert_unsupported_v3_2_methods_return_err(&info.capabilities, &session).await?;
    let outcome = unwrap_wit(
        session
            .update_options(fixture.option_patch.clone(), InvokeOpts::default())
            .await,
        "permission_and_options.update_options",
    )?;
    if let Some(expected) = fixture.expected_option_outcome {
        if outcome != expected {
            bail!("update_options 返回 {outcome:?}，预期 {expected:?}");
        }
    }
    if matches!(
        outcome,
        OptionUpdateOutcome::AppliedLive | OptionUpdateOutcome::ApplyOnNextTurn
    ) {
        let health = session
            .health_check(InvokeOpts::default())
            .await
            .context("permission_and_options.health_check(after_update) 失败")?;
        if !health.alive {
            bail!("update_options 返回 {outcome:?} 后热会话 health_check.alive 必须仍为 true");
        }
    }
    let _ = unwrap_wit(
        session.close(InvokeOpts::default()).await,
        "permission_and_options.close",
    )?;
    Ok(())
}

/// 校验 3：双向实时 `PermissionRequested` -> `respond_permission` 完整闭环。
pub async fn assert_live_permission_roundtrip<A: Adapter>(
    adapter: &A,
    fixture: &ContractFixture,
) -> Result<()> {
    let session = unwrap_wit(
        adapter.open_session(fixture.open_spec.clone()).await,
        "live_permission.open_session",
    )?;
    let mut rx = session
        .events(InvokeOpts::default())
        .await
        .context("live_permission.events 订阅失败")?;
    let turn = fixture
        .permission_turn
        .clone()
        .unwrap_or_else(|| fixture.turn_one.clone());
    let turn_id = unwrap_wit(
        session.start_turn(turn, InvokeOpts::default()).await,
        "live_permission.start_turn",
    )?;

    let mut replied = false;
    loop {
        match next_event(&mut rx, fixture.event_timeout, "live_permission").await? {
            AgentEvent::PermissionRequested(req) => {
                if req.request_id.trim().is_empty() {
                    bail!("PermissionRequested.request_id 不可为空");
                }
                if req.turn_id != turn_id {
                    bail!(
                        "PermissionRequested.turn_id 不匹配: 收到 {}, 预期 {}",
                        req.turn_id,
                        turn_id
                    );
                }
                let health = session
                    .health_check(InvokeOpts::default())
                    .await
                    .context("live_permission.health_check(pending) 失败")?;
                if health.pending_permission_count == 0 {
                    bail!("收到 PermissionRequested 后 health_check.pending_permission_count 不得为 0");
                }
                let reply = PermissionReply {
                    decision: fixture.permission_reply_decision,
                    feedback: fixture.permission_deny_feedback.clone(),
                    updated_input_json: None,
                };
                let _ = unwrap_wit(
                    session
                        .respond_permission(req.request_id, reply, InvokeOpts::default())
                        .await,
                    "live_permission.respond_permission",
                )?;
                replied = true;
            }
            AgentEvent::TurnCompleted(ev) if ev.turn_id == turn_id => break,
            AgentEvent::TurnFailed(ev) if ev.turn_id == turn_id => {
                bail!("实时审批轮次意外失败: {:?}", ev.error);
            }
            AgentEvent::SessionEnded(reason) => {
                bail!("实时审批轮次期间会话意外结束: {reason:?}");
            }
            _ => {}
        }
    }
    if !replied {
        bail!("未收到预期的 AgentEvent::PermissionRequested 事件");
    }

    let health_after = session
        .health_check(InvokeOpts::default())
        .await
        .context("live_permission.health_check(after) 失败")?;
    if health_after.pending_permission_count != 0 {
        bail!(
            "审批闭环完成后 pending_permission_count 必须归零，实际: {}",
            health_after.pending_permission_count
        );
    }

    let _ = unwrap_wit(
        session.close(InvokeOpts::default()).await,
        "live_permission.close",
    )?;
    Ok(())
}

/// 校验 4：嵌套 Subagent 生命周期、乱序临时 ID 原地合并与可选单子代理停止。
pub async fn assert_nested_subagent_lifecycle_and_provisional_merge<A: Adapter>(
    adapter: &A,
    fixture: &ContractFixture,
) -> Result<()> {
    let session = unwrap_wit(
        adapter.open_session(fixture.open_spec.clone()).await,
        "subagent.open_session",
    )?;
    let mut rx = session
        .events(InvokeOpts::default())
        .await
        .context("subagent.events 订阅失败")?;
    let turn = fixture
        .subagent_turn
        .clone()
        .unwrap_or_else(|| fixture.turn_one.clone());
    let turn_id = unwrap_wit(
        session.start_turn(turn, InvokeOpts::default()).await,
        "subagent.start_turn",
    )?;

    let mut statuses: BTreeMap<String, SubagentStatus> = BTreeMap::new();
    let mut seen_any_subagent = false;
    let mut seen_nested_subagent = false;
    let mut merged_provisional: BTreeSet<String> = BTreeSet::new();
    let mut stop_sent_for: Option<String> = None;

    loop {
        match next_event(&mut rx, fixture.event_timeout, "subagent").await? {
            AgentEvent::SubagentStarted(ev) => {
                if ev.subagent_id.trim().is_empty() {
                    bail!("SubagentStarted.subagent_id 不可为空");
                }
                if ev.turn_id != turn_id {
                    bail!(
                        "SubagentStarted.turn_id 不匹配: 收到 {}, 预期 {}",
                        ev.turn_id,
                        turn_id
                    );
                }
                if let Some(prov_id) = ev.replaces_provisional_id.as_deref() {
                    if !statuses.contains_key(prov_id) {
                        bail!("replaces_provisional_id `{prov_id}` 指向不存在的先前子代理记录");
                    }
                    statuses.remove(prov_id);
                    merged_provisional.insert(prov_id.to_string());
                }
                if let Some(parent_id) = ev.parent_subagent_id.as_deref() {
                    if !statuses.contains_key(parent_id) {
                        bail!(
                            "子代理 `{}` 的 parent_subagent_id `{parent_id}` 尚未声明",
                            ev.subagent_id
                        );
                    }
                    seen_nested_subagent = true;
                }
                statuses.insert(ev.subagent_id.clone(), SubagentStatus::Running);
                seen_any_subagent = true;
                if fixture.check_stop_subagent && stop_sent_for.is_none() {
                    let _ = unwrap_wit(
                        session
                            .stop_subagent(ev.subagent_id.clone(), InvokeOpts::default())
                            .await,
                        "subagent.stop_subagent",
                    )?;
                    stop_sent_for = Some(ev.subagent_id);
                }
            }
            AgentEvent::SubagentUpdated(ev) => {
                if ev.turn_id != turn_id {
                    bail!(
                        "SubagentUpdated.turn_id 不匹配: 收到 {}, 预期 {}",
                        ev.turn_id,
                        turn_id
                    );
                }
                let target_id = if statuses.contains_key(&ev.subagent_id) {
                    ev.subagent_id
                } else {
                    bail!("SubagentUpdated 引用了未知子代理: {}", ev.subagent_id);
                };
                statuses.insert(target_id, ev.status);
            }
            AgentEvent::SubagentFinished(ev) => {
                if ev.turn_id != turn_id {
                    bail!(
                        "SubagentFinished.turn_id 不匹配: 收到 {}, 预期 {}",
                        ev.turn_id,
                        turn_id
                    );
                }
                if !is_terminal_subagent_status(ev.status) {
                    bail!(
                        "SubagentFinished `{}` 使用了非终态 status: {:?}",
                        ev.subagent_id,
                        ev.status
                    );
                }
                if !statuses.contains_key(&ev.subagent_id) {
                    bail!("SubagentFinished 引用了未知子代理: {}", ev.subagent_id);
                }
                statuses.insert(ev.subagent_id, ev.status);
            }
            AgentEvent::TurnCompleted(ev) if ev.turn_id == turn_id => break,
            AgentEvent::TurnFailed(ev) if ev.turn_id == turn_id => {
                bail!("Subagent 轮次意外失败: {:?}", ev.error);
            }
            AgentEvent::SessionEnded(reason) => {
                bail!("Subagent 轮次期间会话意外结束: {reason:?}");
            }
            _ => {}
        }
    }

    if !seen_any_subagent {
        bail!("未收到任何 SubagentStarted 事件");
    }
    if fixture.require_nested_subagent && !seen_nested_subagent {
        bail!("要求验证嵌套 Subagent，但未收到带 parent_subagent_id 的 SubagentStarted 事件");
    }
    if fixture.require_provisional_merge && merged_provisional.is_empty() {
        bail!("要求验证临时 ID 原地合并，但未收到带 replaces_provisional_id 的 SubagentStarted 事件");
    }
    for prov_id in &merged_provisional {
        if statuses.contains_key(prov_id) {
            bail!("临时子代理 `{prov_id}` 在合并后仍残留独立记录");
        }
    }
    for (sid, st) in &statuses {
        if !is_terminal_subagent_status(*st) && *st != SubagentStatus::Parked {
            bail!("父轮次结束后子代理 `{sid}` 仍停留在非终态/非 parked 状态: {st:?}");
        }
    }
    if let Some(stopped_id) = stop_sent_for {
        match statuses.get(&stopped_id) {
            Some(SubagentStatus::Stopped) => {}
            other => bail!("调用 stop_subagent(`{stopped_id}`) 后预期状态 Stopped，实际: {other:?}"),
        }
    }

    let _ = unwrap_wit(session.close(InvokeOpts::default()).await, "subagent.close")?;
    Ok(())
}

/// 校验 5：双段式中断（优雅中断 -> 必要时强制终止）与 `close` 零存活残留。
pub async fn assert_two_stage_interrupt_and_clean_close<A: Adapter>(
    adapter: &A,
    fixture: &ContractFixture,
) -> Result<()> {
    let session = unwrap_wit(
        adapter.open_session(fixture.open_spec.clone()).await,
        "interrupt.open_session",
    )?;
    let mut rx = session
        .events(InvokeOpts::default())
        .await
        .context("interrupt.events 订阅失败")?;
    let turn = fixture
        .interrupt_turn
        .clone()
        .unwrap_or_else(|| fixture.turn_one.clone());
    let turn_id = unwrap_wit(
        session.start_turn(turn, InvokeOpts::default()).await,
        "interrupt.start_turn",
    )?;

    // 第一段：发送优雅中断
    let _ = unwrap_wit(
        session
            .interrupt_turn(turn_id.clone(), false, InvokeOpts::default())
            .await,
        "interrupt.interrupt_turn(graceful)",
    )?;

    let mut terminated = false;
    let mut saw_interrupted_flag = false;
    let graceful_wait = async {
        loop {
            match recv_event(&mut rx, "interrupt.graceful").await? {
                AgentEvent::TurnCompleted(ev) if ev.turn_id == turn_id => {
                    return Ok::<bool, anyhow::Error>(ev.interrupted);
                }
                AgentEvent::TurnFailed(ev) if ev.turn_id == turn_id => {
                    return Ok(ev.interrupted);
                }
                AgentEvent::SessionEnded(reason) => {
                    return Err(anyhow!("优雅中断期间会话意外结束: {reason:?}"));
                }
                _ => {}
            }
        }
    };

    match tokio::time::timeout(fixture.event_timeout, graceful_wait).await {
        Ok(Ok(flag)) => {
            terminated = true;
            saw_interrupted_flag = flag;
        }
        Ok(Err(err)) => return Err(err),
        Err(_elapsed) => {}
    }

    if !terminated {
        // 第二段：升级为强制终止
        let _ = unwrap_wit(
            session
                .interrupt_turn(turn_id.clone(), true, InvokeOpts::default())
                .await,
            "interrupt.interrupt_turn(force)",
        )?;
        loop {
            match next_event(&mut rx, fixture.event_timeout, "interrupt.force").await? {
                AgentEvent::TurnCompleted(ev) if ev.turn_id == turn_id => {
                    saw_interrupted_flag = ev.interrupted;
                    terminated = true;
                    break;
                }
                AgentEvent::TurnFailed(ev) if ev.turn_id == turn_id => {
                    saw_interrupted_flag = ev.interrupted;
                    terminated = true;
                    break;
                }
                AgentEvent::SessionEnded(_) => {
                    terminated = true;
                    saw_interrupted_flag = true;
                    break;
                }
                _ => {}
            }
        }
    }

    if !terminated || !saw_interrupted_flag {
        bail!("中断未产生 interrupted=true 的终态事件（terminated={terminated}, interrupted={saw_interrupted_flag}）");
    }

    let _ = unwrap_wit(
        session.close(InvokeOpts::default()).await,
        "interrupt.close",
    )?;
    let health = session
        .health_check(InvokeOpts::default())
        .await
        .context("interrupt.health_check(after_close) 失败")?;
    if health.alive {
        bail!("close() 返回后 health_check.alive 仍为 true，存在进程/句柄残留");
    }
    Ok(())
}

/// 依次运行全部 5 项标准 Adapter v3 契约测试，供所有运行时插件直接复用。
pub async fn run_adapter_contract_suite<A: Adapter>(
    adapter: &A,
    fixture: ContractFixture,
) -> Result<()> {
    assert_warm_session_reuses_process(adapter, &fixture)
        .await
        .context("契约失败 [1/5] 热会话复用")?;
    assert_permission_mode_and_option_update(adapter, &fixture)
        .await
        .context("契约失败 [2/5] 原生权限模式与动态选项更新")?;
    assert_live_permission_roundtrip(adapter, &fixture)
        .await
        .context("契约失败 [3/5] 双向实时审批闭环")?;
    assert_nested_subagent_lifecycle_and_provisional_merge(adapter, &fixture)
        .await
        .context("契约失败 [4/5] 嵌套 Subagent 生命周期与临时 ID 合并")?;
    assert_two_stage_interrupt_and_clean_close(adapter, &fixture)
        .await
        .context("契约失败 [5/5] 双段式中断与无残留关闭")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::sync::{mpsc, oneshot, Mutex};
    use zf_contracts::zeroflow_runtime::adapter::{AgentSession, AgentSessionResource};
    use zf_contracts::zeroflow_runtime::types::{
        AttachmentItem, AuthState, AuthStatus, EnvPair, ForkRequest, ForkResult, HookCapabilities,
        InteractionMode, PermissionEnforcement, PermissionModeDescriptor, PermissionRequestEvent,
        QueueDeliveryMode, RewindRequest, RewindResult, RewindSupport, RuntimeCapability,
        RuntimeInfo, SessionHealth, SideQuestionMode, SideQuestionRequest, SideQuestionResult,
        SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, SubagentFinishedEvent,
        SubagentStartedEvent, SubagentUpdatedEvent, TextChunkEvent, ToolPolicySpec, TransportMode,
        TurnDiffEvent, TurnTerminalEvent,
    };
    use zpf_sdk::contract::TypedSender;

    #[derive(Clone, Default)]
    struct FaultConfig {
        cold_restart_on_turn_two: bool,
        omit_session_bound: bool,
        invalid_permission_rank: bool,
        ignore_permission_reply: bool,
        leave_subagent_dangling: bool,
        wrong_subagent_finish_turn_id: bool,
        stay_alive_after_close: bool,
        ignore_graceful_interrupt: bool,
        end_session_on_graceful_interrupt: bool,
        turn_completed_not_interrupted: bool,
        emit_bad_provisional_id: bool,
        support_stop_subagent: bool,
        inflated_staged_rewind: bool,
        inflated_ephemeral_side_question: bool,
        inflated_queue_mode: bool,
        history_only_allows_revert_files: bool,
        unsupported_fork_returns_ok: bool,
    }

    struct FakeSession {
        faults: FaultConfig,
        session_id_seq: Arc<AtomicUsize>,
        turn_seq: AtomicUsize,
        alive: AtomicBool,
        busy: Arc<AtomicBool>,
        pending_perms: AtomicU32,
        event_tx: Mutex<Option<mpsc::UnboundedSender<AgentEvent>>>,
        perm_waiters: Mutex<BTreeMap<String, oneshot::Sender<PermissionReply>>>,
        interrupt_waiters: Mutex<BTreeMap<String, oneshot::Sender<bool>>>,
        stop_subagent_waiters: Mutex<BTreeMap<String, oneshot::Sender<()>>>,
    }

    impl FakeSession {
        fn new(faults: FaultConfig, session_id_seq: Arc<AtomicUsize>) -> Self {
            Self {
                faults,
                session_id_seq,
                turn_seq: AtomicUsize::new(1),
                alive: AtomicBool::new(true),
                busy: Arc::new(AtomicBool::new(false)),
                pending_perms: AtomicU32::new(0),
                event_tx: Mutex::new(None),
                perm_waiters: Mutex::new(BTreeMap::new()),
                interrupt_waiters: Mutex::new(BTreeMap::new()),
                stop_subagent_waiters: Mutex::new(BTreeMap::new()),
            }
        }

        async fn emit(&self, ev: AgentEvent) {
            if let Some(tx) = self.event_tx.lock().await.as_ref() {
                let _ = tx.send(ev);
            }
        }
    }

    #[async_trait::async_trait]
    impl AgentSessionResource for FakeSession {
        async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
            let (tx, mut rx) = mpsc::unbounded_channel();
            *self.event_tx.lock().await = Some(tx);
            tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    if out.send(&ev).await.is_err() {
                        break;
                    }
                }
            });
            Ok(())
        }

        async fn start_turn(
            &self,
            turn: TurnRequest,
        ) -> zpf_sdk::Result<WitResult<String, String>> {
            if !self.alive.load(Ordering::SeqCst) {
                return Ok(WitResult::Err("会话已关闭".into()));
            }
            let n = self.turn_seq.fetch_add(1, Ordering::SeqCst);
            let turn_id = format!("turn-{n}");
            self.busy.store(true, Ordering::SeqCst);

            let tx_opt = self.event_tx.lock().await.clone();
            let Some(tx) = tx_opt else {
                return Ok(WitResult::Err("未订阅事件流".into()));
            };

            let sid_num = if n == 1 || self.faults.cold_restart_on_turn_two {
                self.session_id_seq.fetch_add(1, Ordering::SeqCst)
            } else {
                1
            };
            let sid = format!("vendor-sess-{sid_num}");

            match turn.prompt.as_str() {
                "perm" => {
                    let (ptx, prx) = oneshot::channel();
                    let req_id = format!("perm-{n}");
                    self.perm_waiters.lock().await.insert(req_id.clone(), ptx);
                    self.pending_perms.fetch_add(1, Ordering::SeqCst);
                    let tid = turn_id.clone();
                    let _ = tx.send(AgentEvent::SessionBound(sid));
                    let _ = tx.send(AgentEvent::TurnStarted(tid.clone()));
                    let _ = tx.send(AgentEvent::PermissionRequested(PermissionRequestEvent {
                        request_id: req_id,
                        turn_id: tid.clone(),
                        subagent_id: None,
                        tool_name: "Bash".into(),
                        tool_kind: "execute".into(),
                        title: "Run check".into(),
                        arguments_json: r#"{"command":"echo ok"}"#.into(),
                        target_paths: vec![],
                        command: Some("echo ok".into()),
                        plan_markdown: None,
                        native_options_json: "[]".into(),
                    }));
                    let ignore = self.faults.ignore_permission_reply;
                    let busy = Arc::clone(&self.busy);
                    tokio::spawn(async move {
                        if ignore {
                            let _ = prx.await;
                            busy.store(false, Ordering::SeqCst);
                            let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                                turn_id: tid,
                                summary: Some("skipped".into()),
                                error: None,
                                interrupted: false,
                            }));
                            return;
                        }
                        if let Ok(reply) = prx.await {
                            let _ = tx.send(AgentEvent::TextDelta(TextChunkEvent {
                                turn_id: tid.clone(),
                                subagent_id: None,
                                delta: format!("decision={:?}", reply.decision),
                            }));
                            busy.store(false, Ordering::SeqCst);
                            let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                                turn_id: tid,
                                summary: Some("ok".into()),
                                error: None,
                                interrupted: false,
                            }));
                        }
                    });
                }
                "subagent" => {
                    let tid = turn_id.clone();
                    let _ = tx.send(AgentEvent::SessionBound(sid));
                    let _ = tx.send(AgentEvent::TurnStarted(tid.clone()));
                    let _ = tx.send(AgentEvent::SubagentStarted(SubagentStartedEvent {
                        subagent_id: "prov-1".into(),
                        turn_id: tid.clone(),
                        parent_subagent_id: None,
                        parent_call_id: Some("call-1".into()),
                        title: "provisional".into(),
                        description: None,
                        role_label: None,
                        model_id: None,
                        reasoning_effort: None,
                        replaces_provisional_id: if self.faults.emit_bad_provisional_id {
                            Some("missing-prov".into())
                        } else {
                            None
                        },
                    }));
                    let _ = tx.send(AgentEvent::SubagentStarted(SubagentStartedEvent {
                        subagent_id: "sub-canonical".into(),
                        turn_id: tid.clone(),
                        parent_subagent_id: None,
                        parent_call_id: Some("call-1".into()),
                        title: "canonical".into(),
                        description: None,
                        role_label: Some("worker".into()),
                        model_id: None,
                        reasoning_effort: None,
                        replaces_provisional_id: Some("prov-1".into()),
                    }));
                    let _ = tx.send(AgentEvent::SubagentStarted(SubagentStartedEvent {
                        subagent_id: "sub-child".into(),
                        turn_id: tid.clone(),
                        parent_subagent_id: Some("sub-canonical".into()),
                        parent_call_id: Some("call-2".into()),
                        title: "child".into(),
                        description: None,
                        role_label: None,
                        model_id: None,
                        reasoning_effort: None,
                        replaces_provisional_id: None,
                    }));
                    let _ = tx.send(AgentEvent::SubagentUpdated(SubagentUpdatedEvent {
                        subagent_id: "sub-child".into(),
                        turn_id: tid.clone(),
                        status: SubagentStatus::Running,
                        title: None,
                        current_action: Some("reading".into()),
                        model_id: None,
                        reasoning_effort: None,
                        input_tokens: Some(10),
                        output_tokens: Some(5),
                        tool_calls_count: Some(1),
                    }));
                    if !self.faults.leave_subagent_dangling {
                        let finish_tid = if self.faults.wrong_subagent_finish_turn_id {
                            "turn-mismatch".into()
                        } else {
                            tid.clone()
                        };
                        let _ = tx.send(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                            subagent_id: "sub-child".into(),
                            turn_id: finish_tid,
                            status: SubagentStatus::Completed,
                            summary: Some("child done".into()),
                            error: None,
                            input_tokens: Some(10),
                            output_tokens: Some(5),
                            tool_calls_count: Some(1),
                        }));
                        let _ = tx.send(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                            subagent_id: "sub-canonical".into(),
                            turn_id: tid.clone(),
                            status: SubagentStatus::Completed,
                            summary: Some("canonical done".into()),
                            error: None,
                            input_tokens: Some(20),
                            output_tokens: Some(8),
                            tool_calls_count: Some(2),
                        }));
                    }
                    self.busy.store(false, Ordering::SeqCst);
                    let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                        turn_id: tid,
                        summary: Some("done".into()),
                        error: None,
                        interrupted: false,
                    }));
                }
                "subagent-stop" => {
                    let (stx, srx) = oneshot::channel();
                    self.stop_subagent_waiters
                        .lock()
                        .await
                        .insert("sub-stop-me".into(), stx);
                    let tid = turn_id.clone();
                    let _ = tx.send(AgentEvent::SessionBound(sid));
                    let _ = tx.send(AgentEvent::TurnStarted(tid.clone()));
                    let _ = tx.send(AgentEvent::SubagentStarted(SubagentStartedEvent {
                        subagent_id: "sub-stop-me".into(),
                        turn_id: tid.clone(),
                        parent_subagent_id: None,
                        parent_call_id: None,
                        title: "stoppable".into(),
                        description: None,
                        role_label: None,
                        model_id: None,
                        reasoning_effort: None,
                        replaces_provisional_id: None,
                    }));
                    let busy = Arc::clone(&self.busy);
                    tokio::spawn(async move {
                        let _ = srx.await;
                        let _ = tx.send(AgentEvent::SubagentFinished(SubagentFinishedEvent {
                            subagent_id: "sub-stop-me".into(),
                            turn_id: tid.clone(),
                            status: SubagentStatus::Stopped,
                            summary: None,
                            error: None,
                            input_tokens: None,
                            output_tokens: None,
                            tool_calls_count: None,
                        }));
                        busy.store(false, Ordering::SeqCst);
                        let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                            turn_id: tid,
                            summary: Some("done".into()),
                            error: None,
                            interrupted: false,
                        }));
                    });
                }
                "interrupt" => {
                    let (itx, irx) = oneshot::channel();
                    self.interrupt_waiters
                        .lock()
                        .await
                        .insert(turn_id.clone(), itx);
                    let tid = turn_id.clone();
                    let _ = tx.send(AgentEvent::SessionBound(sid));
                    let _ = tx.send(AgentEvent::TurnStarted(tid.clone()));
                    let busy = Arc::clone(&self.busy);
                    let end_on_graceful = self.faults.end_session_on_graceful_interrupt;
                    let not_interrupted = self.faults.turn_completed_not_interrupted;
                    tokio::spawn(async move {
                        if let Ok(force) = irx.await {
                            busy.store(false, Ordering::SeqCst);
                            if !force && end_on_graceful {
                                let _ = tx.send(AgentEvent::SessionEnded(Some("crashed".into())));
                                return;
                            }
                            let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                                turn_id: tid,
                                summary: None,
                                error: None,
                                interrupted: !not_interrupted,
                            }));
                        }
                    });
                }
                _ => {
                    if !self.faults.omit_session_bound {
                        let _ = tx.send(AgentEvent::SessionBound(sid));
                    }
                    let _ = tx.send(AgentEvent::TurnStarted(turn_id.clone()));
                    let _ = tx.send(AgentEvent::TextDelta(TextChunkEvent {
                        turn_id: turn_id.clone(),
                        subagent_id: None,
                        delta: format!("reply:{}", turn.prompt),
                    }));
                    self.busy.store(false, Ordering::SeqCst);
                    let _ = tx.send(AgentEvent::TurnCompleted(TurnTerminalEvent {
                        turn_id: turn_id.clone(),
                        summary: Some("ok".into()),
                        error: None,
                        interrupted: false,
                    }));
                }
            }

            Ok(WitResult::Ok(turn_id))
        }

        async fn steer_turn(
            &self,
            _turn_id: String,
            _message: String,
            _attachments: Vec<zf_contracts::zeroflow_runtime::types::AttachmentItem>,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn interrupt_turn(
            &self,
            turn_id: String,
            force: bool,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            if !force && self.faults.ignore_graceful_interrupt {
                return Ok(WitResult::Ok(()));
            }
            if let Some(tx) = self.interrupt_waiters.lock().await.remove(&turn_id) {
                let _ = tx.send(force);
            }
            self.busy.store(false, Ordering::SeqCst);
            Ok(WitResult::Ok(()))
        }

        async fn respond_permission(
            &self,
            request_id: String,
            reply: PermissionReply,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            if let Some(tx) = self.perm_waiters.lock().await.remove(&request_id) {
                if !self.faults.ignore_permission_reply {
                    self.pending_perms.fetch_sub(1, Ordering::SeqCst);
                }
                let _ = tx.send(reply);
                Ok(WitResult::Ok(()))
            } else {
                Ok(WitResult::Err(format!("未知审批 ID: {request_id}")))
            }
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

        async fn compact(
            &self,
            _instructions: Option<String>,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Ok(()))
        }

        async fn stop_subagent(
            &self,
            subagent_id: String,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            if let Some(tx) = self.stop_subagent_waiters.lock().await.remove(&subagent_id) {
                let _ = tx.send(());
                Ok(WitResult::Ok(()))
            } else {
                Ok(WitResult::Err(format!("未知子代理 ID: {subagent_id}")))
            }
        }

        async fn fork(
            &self,
            _req: ForkRequest,
        ) -> zpf_sdk::Result<WitResult<ForkResult, String>> {
            if self.faults.unsupported_fork_returns_ok {
                return Ok(WitResult::Ok(ForkResult {
                    session_id: "fake-fork".into(),
                    ephemeral: false,
                }));
            }
            Ok(WitResult::Err("FakeSession 当前不支持原生分叉".into()))
        }

        async fn rewind(
            &self,
            req: RewindRequest,
        ) -> zpf_sdk::Result<WitResult<RewindResult, String>> {
            if self.faults.history_only_allows_revert_files && req.revert_files {
                return Ok(WitResult::Ok(RewindResult {
                    new_session_id: None,
                    files_reverted: true,
                    staged: false,
                    reverted_files: vec![],
                    summary: None,
                }));
            }
            Ok(WitResult::Err("FakeSession 当前不支持原生回退".into()))
        }

        async fn enqueue_followup(
            &self,
            _message: String,
            _attachments: Vec<AttachmentItem>,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Err("FakeSession 当前不支持原生跟进队列".into()))
        }

        async fn configure_queue(
            &self,
            _steering_mode: Option<QueueDeliveryMode>,
            _followup_mode: Option<QueueDeliveryMode>,
            _clear: bool,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Err("FakeSession 当前不支持原生队列策略配置".into()))
        }

        async fn set_auto_compaction(
            &self,
            _enabled: bool,
        ) -> zpf_sdk::Result<WitResult<(), String>> {
            Ok(WitResult::Err("FakeSession 当前不支持自动压缩开关".into()))
        }

        async fn ask_side_question(
            &self,
            _req: SideQuestionRequest,
        ) -> zpf_sdk::Result<WitResult<SideQuestionResult, String>> {
            Ok(WitResult::Err("FakeSession 当前不支持原生支线问答".into()))
        }

        async fn get_session_diff(
            &self,
        ) -> zpf_sdk::Result<WitResult<Option<TurnDiffEvent>, String>> {
            Ok(WitResult::Err("FakeSession 当前不支持原生会话 Diff".into()))
        }

        async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
            Ok(SessionHealth {
                alive: self.alive.load(Ordering::SeqCst),
                busy: self.busy.load(Ordering::SeqCst),
                has_active_background_work: false,
                pending_permission_count: self.pending_perms.load(Ordering::SeqCst),
            })
        }

        async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
            if !self.faults.stay_alive_after_close {
                self.alive.store(false, Ordering::SeqCst);
                self.emit(AgentEvent::SessionEnded(Some("closed".into())))
                    .await;
            }
            Ok(WitResult::Ok(()))
        }
    }

    struct FakeAdapter {
        faults: FaultConfig,
        open_count: Arc<AtomicUsize>,
    }

    impl FakeAdapter {
        fn new(faults: FaultConfig) -> Self {
            Self {
                faults,
                open_count: Arc::new(AtomicUsize::new(0)),
            }
        }
    }

    #[async_trait::async_trait]
    impl Adapter for FakeAdapter {
        async fn probe(&self) -> zpf_sdk::Result<RuntimeInfo> {
            let bad_rank = if self.faults.invalid_permission_rank {
                9
            } else {
                2
            };
            Ok(RuntimeInfo {
                id: "fake".into(),
                display_name: "Fake Runtime".into(),
                cli_version: Some("3.0.0".into()),
                binary_path: Some("/bin/fake".into()),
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
                    steering: if self.faults.inflated_queue_mode {
                        SteeringMode::None
                    } else {
                        SteeringMode::InjectLive
                    },
                    supports_mcp: true,
                    supports_tool_policy: true,
                    supports_reasoning_effort: true,
                    supports_compact: true,
                    supports_compact_instructions: true,
                    supports_context_usage: true,
                    supports_orthogonal_plan: false,
                    supports_native_subagents: true,
                    supports_stop_subagent: self.faults.support_stop_subagent,
                    supports_live_option_update: true,
                    supports_live_permission_callback: true,
                    supports_user_input_callback: true,
                    skill_delivery: SkillDeliveryMode::NativeRoots,
                    instructions_each_start: false,
                    hooks: HookCapabilities {
                        pre_tool_use: true,
                        post_tool_use: true,
                        session_start: true,
                        pre_compact: true,
                    },
                    rewind: if self.faults.history_only_allows_revert_files {
                        RewindSupport::HistoryOnly
                    } else {
                        RewindSupport::None
                    },
                    supports_staged_rewind: self.faults.inflated_staged_rewind,
                    side_question: if self.faults.inflated_ephemeral_side_question {
                        SideQuestionMode::EphemeralFork
                    } else {
                        SideQuestionMode::None
                    },
                    supports_turn_diff: false,
                    supports_auto_compaction_toggle: false,
                    supports_native_followup_queue: false,
                    supports_queue_mode: self.faults.inflated_queue_mode,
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
                        rank: bad_rank,
                        is_plan: false,
                        enforcement: PermissionEnforcement::Native,
                        requires_restart: false,
                    },
                ],
                default_permission_mode: Some("default".into()),
                models: vec![],
                slash_commands: vec![],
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
            Ok(vec![])
        }

        async fn open_session(
            &self,
            _spec: SessionOpenSpec,
        ) -> zpf_sdk::Result<WitResult<AgentSession, String>> {
            self.open_count.fetch_add(1, Ordering::SeqCst);
            let session = FakeSession::new(self.faults.clone(), Arc::new(AtomicUsize::new(1)));
            Ok(WitResult::Ok(AgentSession::local(session)))
        }
    }

    fn turn(prompt: &str) -> TurnRequest {
        TurnRequest {
            prompt: prompt.into(),
            attachments: vec![],
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        }
    }

    fn sample_fixture() -> ContractFixture {
        let mut fixture = ContractFixture::new(
            SessionOpenSpec {
                cwd: ".".into(),
                stage_dir: ".".into(),
                model: "fake-model".into(),
                reasoning_effort: None,
                permission_mode: Some("default".into()),
                interaction_mode: InteractionMode::Default,
                extra_options: vec![],
                binary_path: None,
                extra_args: vec![],
                system_prompt: String::new(),
                env: vec![],
                mcp_servers: vec![],
                hooks: vec![],
                skill_roots: vec![],
                tool_policy: ToolPolicySpec {
                    allow_shell: true,
                    allow_file_write: true,
                    allowed_tools: vec![],
                    disallowed_tools: vec![],
                    zf_bin_path: String::new(),
                },
                resume_session_id: None,
            },
            turn("hello"),
            turn("world"),
            OptionPatch {
                model: None,
                reasoning_effort: None,
                clear_reasoning_effort: false,
                permission_mode: Some("acceptEdits".into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids = vec!["default".into(), "acceptEdits".into()];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::AppliedLive);
        fixture.permission_turn = Some(turn("perm"));
        fixture.subagent_turn = Some(turn("subagent"));
        fixture.interrupt_turn = Some(turn("interrupt"));
        fixture.event_timeout = Duration::from_millis(500);
        fixture
    }

    #[tokio::test]
    async fn compliant_fake_adapter_passes_full_contract_suite() {
        let adapter = FakeAdapter::new(FaultConfig::default());
        let mut fixture = sample_fixture();
        fixture.require_nested_subagent = true;
        fixture.require_provisional_merge = true;
        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("合规 Fake Adapter 必须通过全部 5 项契约校验");
        assert_eq!(adapter.open_count.load(Ordering::SeqCst), 5);
    }

    #[tokio::test]
    async fn contract_suite_escalates_to_force_interrupt_and_supports_stop_subagent() {
        let adapter = FakeAdapter::new(FaultConfig {
            ignore_graceful_interrupt: true,
            support_stop_subagent: true,
            ..Default::default()
        });
        let mut fixture = sample_fixture();
        fixture.subagent_turn = Some(turn("subagent-stop"));
        fixture.check_stop_subagent = true;
        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("强制中断升级与 stop_subagent 流程应通过契约测试");
    }

    #[tokio::test]
    async fn non_compliant_adapters_fail_expected_contract_assertions() {
        let fixture = sample_fixture();

        let cold_restart = FakeAdapter::new(FaultConfig {
            cold_restart_on_turn_two: true,
            ..Default::default()
        });
        let err = assert_warm_session_reuses_process(&cold_restart, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("冷重启"));

        let bad_rank = FakeAdapter::new(FaultConfig {
            invalid_permission_rank: true,
            ..Default::default()
        });
        let err = assert_permission_mode_and_option_update(&bad_rank, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("rank"));

        let bad_perm = FakeAdapter::new(FaultConfig {
            ignore_permission_reply: true,
            ..Default::default()
        });
        let err = assert_live_permission_roundtrip(&bad_perm, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("pending_permission_count"));

        let dangling = FakeAdapter::new(FaultConfig {
            leave_subagent_dangling: true,
            ..Default::default()
        });
        let err = assert_nested_subagent_lifecycle_and_provisional_merge(&dangling, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("非终态"));

        let bad_prov = FakeAdapter::new(FaultConfig {
            emit_bad_provisional_id: true,
            ..Default::default()
        });
        let err = assert_nested_subagent_lifecycle_and_provisional_merge(&bad_prov, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("replaces_provisional_id"));

        let leaky_close = FakeAdapter::new(FaultConfig {
            stay_alive_after_close: true,
            ..Default::default()
        });
        let err = assert_two_stage_interrupt_and_clean_close(&leaky_close, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("残留"));

        let no_bound = FakeAdapter::new(FaultConfig {
            omit_session_bound: true,
            ..Default::default()
        });
        let err = assert_warm_session_reuses_process(&no_bound, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("SessionBound"));

        let bad_subagent_turn = FakeAdapter::new(FaultConfig {
            wrong_subagent_finish_turn_id: true,
            ..Default::default()
        });
        let err =
            assert_nested_subagent_lifecycle_and_provisional_merge(&bad_subagent_turn, &fixture)
                .await
                .unwrap_err();
        assert!(err.to_string().contains("SubagentFinished.turn_id"));

        let not_interrupted = FakeAdapter::new(FaultConfig {
            turn_completed_not_interrupted: true,
            ..Default::default()
        });
        let err = assert_two_stage_interrupt_and_clean_close(&not_interrupted, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("interrupted=true"));

        let ended_during_graceful = FakeAdapter::new(FaultConfig {
            end_session_on_graceful_interrupt: true,
            ..Default::default()
        });
        let err = assert_two_stage_interrupt_and_clean_close(&ended_during_graceful, &fixture)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("优雅中断期间会话意外结束"));

        let missing_nested_adapter = FakeAdapter::new(FaultConfig {
            support_stop_subagent: true,
            ..Default::default()
        });
        let mut require_nested = sample_fixture();
        require_nested.subagent_turn = Some(turn("subagent-stop"));
        require_nested.check_stop_subagent = true;
        require_nested.require_nested_subagent = true;
        let err = assert_nested_subagent_lifecycle_and_provisional_merge(
            &missing_nested_adapter,
            &require_nested,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("parent_subagent_id"));
    }

    #[tokio::test]
    async fn v3_2_capability_invariants_and_unsupported_method_guards_reject_violations() {
        let fixture = sample_fixture();

        // 1. supports_staged_rewind=true 但 rewind=None
        let bad_staged = FakeAdapter::new(FaultConfig {
            inflated_staged_rewind: true,
            ..Default::default()
        });
        let err = assert_permission_mode_and_option_update(&bad_staged, &fixture)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("supports_staged_rewind"),
            "预期拦截 supports_staged_rewind 虚标，实际: {err}"
        );

        // 2. side_question=EphemeralFork 但 supports_fork=false
        let bad_side_q = FakeAdapter::new(FaultConfig {
            inflated_ephemeral_side_question: true,
            ..Default::default()
        });
        let err = assert_permission_mode_and_option_update(&bad_side_q, &fixture)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("side_question"),
            "预期拦截 side_question=ephemeral-fork 但 supports_fork=false，实际: {err}"
        );

        // 3. supports_queue_mode=true 但无队列也无 steering
        let bad_queue = FakeAdapter::new(FaultConfig {
            inflated_queue_mode: true,
            ..Default::default()
        });
        let err = assert_permission_mode_and_option_update(&bad_queue, &fixture)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("supports_queue_mode"),
            "预期拦截 supports_queue_mode 虚标，实际: {err}"
        );

        // 4. 不支持 fork 时 fork() 静默返回 Ok 必须被拦截
        let silent_fork = FakeAdapter::new(FaultConfig {
            unsupported_fork_returns_ok: true,
            ..Default::default()
        });
        let err = assert_permission_mode_and_option_update(&silent_fork, &fixture)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("fork"),
            "预期拦截不支持 fork 却静默返回 Ok，实际: {err}"
        );

        // 5. rewind=HistoryOnly 时传 revert_files=true 必须返回 Err，不得静默成功
        let bad_history_rewind = FakeAdapter::new(FaultConfig {
            history_only_allows_revert_files: true,
            ..Default::default()
        });
        let err = assert_permission_mode_and_option_update(&bad_history_rewind, &fixture)
            .await
            .unwrap_err();
        assert!(
            err.to_string().contains("revert_files"),
            "预期拦截 HistoryOnly 接受 revert_files=true，实际: {err}"
        );
    }
}

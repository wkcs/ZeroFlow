//! Claude Code v3 长驻流式输入热会话（`--input-format stream-json --output-format stream-json`）。
//! 跨轮保持子进程与 stdin 存活，支持双向 `control_request` 实时审批、`AskUserQuestion`、
//! 阶梯热切 `update_options`、双段式中断、`compact`、`stop_subagent` 与嵌套 Subagent 乱序帧纠偏。

mod core;
mod native_ops;
mod protocol;

use std::collections::{HashMap, HashSet, VecDeque};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot, Mutex};
use zf_contracts::zeroflow_runtime::adapter::AgentSessionResource;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, ForkRequest, ForkResult, InteractionMode, OptionPatch,
    OptionUpdateOutcome, PermissionReply, PermissionReplyDecision, QueueDeliveryMode,
    RewindRequest, RewindResult, SessionHealth, SessionOpenSpec, SideQuestionRequest,
    SideQuestionResult, TurnDiffEvent, TurnRequest,
};
use zf_runtime_kit::acp_v3::{pump_event_receiver_to_typed_sender, EventHub};
use zf_runtime_kit::proc::{
    configure_isolated_command, kill_process_tree, process_group_has_descendants, SemVer,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;

use crate::permissions::{
    current_process_is_root_uid, has_is_sandbox_enabled, read_claude_settings_value,
    resolve_claude_permission_modes, validate_updated_input_json, CLAUDE_MODE_DEFAULT,
    CLAUDE_MODE_PLAN,
};
use crate::subagent::ClaudeSubagentTracker;
use crate::{
    build_claude_stream_json_user_line, parse_claude_initialize_commands, prepare_claude_launch,
    rewrite_claude_skill_slash, FallbackStageGuard,
};

use self::core::{
    is_unsupported_control_error, ActiveTurnState, ClaudeWarmCore, PendingControlRpc, TurnOutcome,
};
use self::protocol::handle_stdout_json_line;

/// 长驻 Claude Code v3 热会话对象，实现 `zeroflow:runtime@3.2.0` 的 `AgentSessionResource`。
pub struct ClaudeWarmSession {
    core: Arc<ClaudeWarmCore>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
}

impl ClaudeWarmSession {
    /// 启动常驻 `claude` stream-json 子进程并初始化控制通道。
    pub async fn open(spec: SessionOpenSpec, binary: String) -> std::result::Result<Self, String> {
        let launch = prepare_claude_launch(&spec)?;
        let resource_guard = FallbackStageGuard(launch.fallback_stage_dir.clone());
        let is_root = current_process_is_root_uid();
        let settings_val = read_claude_settings_value(&spec.env);
        let (initial_modes, _) =
            resolve_claude_permission_modes(None, settings_val.as_ref(), &spec.env, is_root);

        let mut cmd = Command::new(&binary);
        configure_isolated_command(&mut cmd);
        cmd.current_dir(&spec.cwd)
            .args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                drop(resource_guard);
                return Err(format!("启动 `claude` 失败: {e}"));
            }
        };

        let Some(stdin) = child.stdin.take() else {
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("claude stdin 管道不可用".into());
        };
        let Some(stdout) = child.stdout.take() else {
            drop(stdin);
            kill_process_tree(&mut child).await;
            drop(resource_guard);
            return Err("claude stdout 管道不可用".into());
        };
        let stderr = child.stderr.take();

        let stderr_tail: Arc<Mutex<VecDeque<String>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(8)));
        let stderr_task = stderr.map(|stderr_pipe| {
            let tail = Arc::clone(&stderr_tail);
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr_pipe).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let mut buf = tail.lock().await;
                    if buf.len() >= 8 {
                        buf.pop_front();
                    }
                    buf.push_back(trimmed.to_string());
                }
            })
        });

        let initial_mode = launch.effective_permission_mode.clone();
        let last_non_plan = if initial_mode == CLAUDE_MODE_PLAN {
            CLAUDE_MODE_DEFAULT.to_string()
        } else {
            initial_mode.clone()
        };
        let initial_model = (!spec.model.trim().is_empty() && spec.model != "default")
            .then(|| spec.model.trim().to_string());
        let initial_effort = spec
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
            .map(ToString::to_string);

        let root_blocks_bypass = is_root && !has_is_sandbox_enabled(&spec.env);
        let initial_resume_session_id = spec
            .resume_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let (hub, event_rx) = EventHub::new();
        let core = Arc::new(ClaudeWarmCore {
            binary,
            cwd: spec.cwd.clone(),
            launch_env: launch.env.clone(),
            initial_resume_session_id,
            file_checkpointing_enabled: true,
            tool_policy: spec.tool_policy.clone(),
            root_blocks_bypass,
            stdin: Arc::new(Mutex::new(Some(stdin))),
            child: Mutex::new(Some(child)),
            pending_control: Arc::new(Mutex::new(PendingControlRpc::new())),
            next_ctrl_seq: AtomicU64::new(1),
            next_turn_seq: AtomicU64::new(1),
            next_perm_seq: AtomicU64::new(1),
            next_input_seq: AtomicU64::new(1),
            hub,
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            finishing_turn: AtomicBool::new(false),
            rewinding: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            bound_session_id: std::sync::Mutex::new(None),
            cli_version: std::sync::Mutex::new(None),
            cached_auto_compact_window: std::sync::Mutex::new(None),
            last_context_window: AtomicU64::new(0),
            last_context_usage: std::sync::Mutex::new(None),
            context_epoch: AtomicU64::new(1),
            last_refresh_epoch: AtomicU64::new(0),
            supports_get_context_usage: AtomicBool::new(true),
            recorded_checkpoints: std::sync::Mutex::new(HashSet::new()),
            active_turn: std::sync::Mutex::new(None),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(ClaudeSubagentTracker::new()),
            permission_modes: Mutex::new(initial_modes),
            current_mode: Mutex::new(initial_mode),
            last_non_plan_mode: Mutex::new(last_non_plan),
            current_model: Mutex::new(initial_model),
            current_effort: Mutex::new(initial_effort),
            close_gate: Mutex::new(()),
            resource_guard: std::sync::Mutex::new(Some(resource_guard)),
        });

        // 启动常驻 stdout 读循环：绝不因单轮 `result` 退出，持续服务多轮对话与双向控制帧
        let reader_core = Arc::clone(&core);
        let reader_stderr = Arc::clone(&stderr_tail);
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                handle_stdout_json_line(&reader_core, &v, trimmed).await;
            }

            if let Some(task) = stderr_task {
                let _ = tokio::time::timeout(Duration::from_millis(80), task).await;
            }

            reader_core.alive.store(false, Ordering::SeqCst);
            let tail_lines: Vec<String> = reader_stderr.lock().await.iter().cloned().collect();
            let reason = if tail_lines.is_empty() {
                "Claude Code 进程已退出或输出通道关闭".to_string()
            } else {
                format!(
                    "Claude Code 进程已退出（stderr: {}）",
                    tail_lines.join(" | ")
                )
            };
            reader_core
                .pending_control
                .lock()
                .await
                .close_and_drain(reason.clone());
            reader_core.withdraw_pending_interactions(None).await;

            if !reader_core.closing.load(Ordering::SeqCst) {
                reader_core
                    .finish_active_turn(
                        None,
                        TurnOutcome::Failed {
                            error: reason.clone(),
                            interrupted: false,
                        },
                    )
                    .await;
                reader_core.hub.end_session(Some(reason));
            }
        });

        // 发起轻量控制面 initialize 握手：开启 enableFileCheckpointing，并采集真实版本、自动压缩窗口、命令与权限模式
        if let Ok(init_resp) = core
            .send_control_request(
                json!({
                    "subtype": "initialize",
                    "enableFileCheckpointing": true,
                }),
                Duration::from_secs(5),
            )
            .await
        {
            if let Some(ver_raw) = init_resp.get("claude_code_version").and_then(Value::as_str) {
                if let Some(parsed) = SemVer::parse(ver_raw) {
                    *core.cli_version.lock().unwrap_or_else(|e| e.into_inner()) = Some(parsed);
                }
            }
            if let Some(sid) = init_resp.get("session_id").and_then(Value::as_str) {
                core.bind_session_id_if_changed(sid);
            }
            if let Some(acw) = protocol::extract_auto_compact_window(&init_resp) {
                core.set_cached_auto_compact_window(acw);
            }
            let (resolved_modes, _) = resolve_claude_permission_modes(
                Some(&init_resp),
                settings_val.as_ref(),
                &spec.env,
                is_root,
            );
            if !resolved_modes.is_empty() {
                *core.permission_modes.lock().await = resolved_modes.clone();
                core.hub
                    .emit(AgentEvent::PermissionModesUpdated(resolved_modes));
            }
            let cmds = parse_claude_initialize_commands(
                init_resp
                    .get("commands")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice),
            );
            if !cmds.is_empty() {
                core.hub.emit(AgentEvent::CommandsUpdated(cmds));
            }
        }

        // 若进程在握手阶段已意外死亡，立即清理并返回错误
        if !core.alive.load(Ordering::SeqCst) {
            core.shutdown_all(Some("Claude 会话启动后意外退出".into()), false)
                .await;
            return Err("Claude Code 会话启动后意外退出".to_string());
        }

        Ok(Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        })
    }

    async fn start_turn_internal(
        &self,
        turn: TurnRequest,
        compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
    ) -> std::result::Result<String, String> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Err("Claude Code 会话已关闭".into());
        }

        let turn_num = self.core.next_turn_seq.fetch_add(1, Ordering::SeqCst);
        let turn_id = format!("claude-turn-{turn_num}");
        let prompt_uuid = uuid::Uuid::new_v4().to_string();

        {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if self.core.rewinding.load(Ordering::SeqCst) {
                return Err("当前正在执行 Claude 会话回退，请等待完成后再发起新轮次".into());
            }
            if active.is_some() || self.core.finishing_turn.load(Ordering::SeqCst) {
                return Err("当前已有进行中的 Claude 轮次，请等待结束或使用 steer".into());
            }
            *active = Some(ActiveTurnState::new(
                turn_id.clone(),
                prompt_uuid.clone(),
                compact_done_tx,
            ));
            self.core.busy.store(true, Ordering::SeqCst);
            self.core.bump_context_epoch();
        }

        let rollback_turn = || {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if active.as_ref().is_some_and(|cur| cur.turn_id == turn_id) {
                *active = None;
                if !self.core.finishing_turn.load(Ordering::SeqCst)
                    && !self.core.rewinding.load(Ordering::SeqCst)
                {
                    self.core.busy.store(false, Ordering::SeqCst);
                }
            }
        };

        // 应用单轮级覆写项（模型 / 思考等级 / 权限模式 / Plan / 扩展选项）
        if let Some(model) = turn
            .model_override
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            match self.core.apply_model_live(model).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Err(format!("切换 Claude 模型 `{model}` 需要重启会话"));
                }
                Err(e) => {
                    rollback_turn();
                    return Err(e);
                }
                Ok(_) => {}
            }
        }
        if let Some(effort) = turn
            .reasoning_effort_override
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            match self.core.apply_effort_live(effort).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Err(format!("切换 Claude 思考等级 `{effort}` 需要重启会话"));
                }
                Err(e) => {
                    rollback_turn();
                    return Err(e);
                }
                Ok(_) => {}
            }
        }
        let target_mode = if let Some(m) = turn
            .permission_mode_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(m.to_string())
        } else if let Some(imode) = turn.interaction_mode_override {
            match imode {
                InteractionMode::Plan => Some(CLAUDE_MODE_PLAN.to_string()),
                InteractionMode::Default => {
                    if self.core.current_mode.lock().await.as_str() == CLAUDE_MODE_PLAN {
                        Some(self.core.last_non_plan_mode.lock().await.clone())
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        };
        if let Some(mode_id) = target_mode {
            match self.core.apply_permission_mode_stepped(&mode_id).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Err(format!("切换 Claude 权限模式 `{mode_id}` 需要重启会话"));
                }
                Err(e) => {
                    rollback_turn();
                    return Err(e);
                }
                Ok(_) => {}
            }
        }
        if !turn.extra_options_override.is_empty() {
            match self
                .core
                .apply_extra_options_live(&turn.extra_options_override)
                .await
            {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    rollback_turn();
                    return Err("切换 Claude 扩展选项需要重启会话".into());
                }
                Err(e) => {
                    rollback_turn();
                    return Err(e);
                }
                Ok(_) => {}
            }
        }

        // 若等待选项更新期间收到中断信号，立即收口并不再下发消息
        let pre_interrupted = {
            let active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            match active.as_ref() {
                Some(cur) if cur.turn_id == turn_id => cur.interrupted || cur.force_killed,
                _ => true,
            }
        };
        if pre_interrupted {
            self.core
                .finish_active_turn(
                    Some(&turn_id),
                    TurnOutcome::Completed {
                        summary: None,
                        interrupted: true,
                    },
                )
                .await;
            return Ok(turn_id);
        }

        {
            let mut tracker = self
                .core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.reset_for_new_turn();
        }

        let rewritten = rewrite_claude_skill_slash(&turn.prompt);
        let composed_prompt = match turn
            .system_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(note) => format!("[System Note]\n{note}\n\n{rewritten}"),
            None => rewritten.into_owned(),
        };
        let payload = build_claude_stream_json_user_line(
            &composed_prompt,
            &turn.attachments,
            &prompt_uuid,
            None,
        );

        self.core.hub.emit(AgentEvent::TurnStarted(turn_id.clone()));

        if let Err(err) = self.core.write_stdin_bytes(&payload).await {
            self.core
                .finish_active_turn(
                    Some(&turn_id),
                    TurnOutcome::Failed {
                        error: err.clone(),
                        interrupted: false,
                    },
                )
                .await;
            return Err(err);
        }

        Ok(turn_id)
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for ClaudeWarmSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> zpf_sdk::Result<()> {
        let rx_opt = self.event_rx.lock().await.take();
        if let Some(rx) = rx_opt {
            pump_event_receiver_to_typed_sender(rx, out).await;
        } else {
            out.accept();
            let _ = out.end();
        }
        Ok(())
    }

    async fn start_turn(&self, turn: TurnRequest) -> zpf_sdk::Result<WitResult<String, String>> {
        match self.start_turn_internal(turn, None).await {
            Ok(tid) => Ok(WitResult::Ok(tid)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn steer_turn(
        &self,
        turn_id: String,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Claude Code 会话已关闭".into()));
        }
        let followup_uuid = uuid::Uuid::new_v4().to_string();
        // 先在持锁期间预注册计数与 prompt UUID，防止写完 stdin 后、重获锁前 result 先到引发提前收口
        let target_turn_id = {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let Some(cur) = active.as_mut() else {
                return Ok(WitResult::Err("当前无进行中的 Claude 轮次可注入 steer".into()));
            };
            if !turn_id.is_empty() && cur.turn_id != turn_id {
                return Ok(WitResult::Err(format!(
                    "steer_turn 的 turn_id `{turn_id}` 与当前活跃轮次 `{}` 不匹配",
                    cur.turn_id
                )));
            }
            cur.pending_results += 1;
            cur.outstanding_prompts.insert(followup_uuid.clone());
            cur.turn_id.clone()
        };

        let payload = build_claude_stream_json_user_line(
            &message,
            &attachments,
            &followup_uuid,
            Some("next"),
        );
        if let Err(err) = self.core.write_stdin_bytes(&payload).await {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(cur) = active.as_mut() {
                if cur.turn_id == target_turn_id
                    && cur.outstanding_prompts.remove(&followup_uuid)
                {
                    cur.pending_results = cur.pending_results.saturating_sub(1);
                }
            }
            return Ok(WitResult::Err(err));
        }
        Ok(WitResult::Ok(()))
    }

    async fn interrupt_turn(
        &self,
        turn_id: String,
        force: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        {
            let mut active = self
                .core
                .active_turn
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if !turn_id.is_empty() {
                match active.as_mut() {
                    Some(cur) if cur.turn_id == turn_id => {
                        cur.interrupted = true;
                        if force {
                            cur.force_killed = true;
                        }
                    }
                    // 陈旧或不匹配的 turn_id 必须直接忽略，避免误杀新轮次或空闲热会话
                    _ => return Ok(WitResult::Ok(())),
                }
            } else if let Some(cur) = active.as_mut() {
                cur.interrupted = true;
                if force {
                    cur.force_killed = true;
                }
            }
        }

        if force {
            self.core
                .shutdown_all(Some("force_interrupted".into()), false)
                .await;
            return Ok(WitResult::Ok(()));
        }

        // 第一段优雅中断：撤回挂起交互并发送 control_request interrupt，保持热会话存活
        let filter_tid = (!turn_id.is_empty()).then_some(turn_id.as_str());
        self.core.withdraw_pending_interactions(filter_tid).await;

        let ctrl_res = self
            .core
            .send_control_request(json!({ "subtype": "interrupt" }), Duration::from_secs(2))
            .await;
        if let Err(err) = ctrl_res {
            // 若旧版 CLI 不支持 interrupt control_request，在 Unix 下尝试发送 SIGINT 作为优雅降级
            if is_unsupported_control_error(&err.to_ascii_lowercase()) {
                #[cfg(unix)]
                {
                    if let Some(pid) = self
                        .core
                        .child
                        .lock()
                        .await
                        .as_ref()
                        .and_then(Child::id)
                        .and_then(|p| i32::try_from(p).ok())
                        .filter(|&p| p > 1)
                    {
                        extern "C" {
                            fn kill(pid: i32, sig: i32) -> i32;
                        }
                        unsafe {
                            let _ = kill(pid, 2); // SIGINT
                        }
                    }
                }
            }
        }
        Ok(WitResult::Ok(()))
    }

    async fn respond_permission(
        &self,
        request_id: String,
        reply: PermissionReply,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        if matches!(
            reply.decision,
            PermissionReplyDecision::AllowOnce | PermissionReplyDecision::AllowSession
        ) {
            if let Err(err) = validate_updated_input_json(reply.updated_input_json.as_deref()) {
                return Ok(WitResult::Err(err));
            }
        }
        let entry = {
            let mut map = self.core.pending_permissions.lock().await;
            let taken = map.remove(&request_id);
            if taken.is_some() {
                self.core.decrement_pending_perm_count();
            }
            taken
        };
        if let Some(entry) = entry {
            let _ = entry.tx.send(reply);
            Ok(WitResult::Ok(()))
        } else {
            Ok(WitResult::Err(format!("未找到待审批权限请求: {request_id}")))
        }
    }

    async fn respond_user_input(
        &self,
        request_id: String,
        answers_json: String,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        let entry = {
            let mut map = self.core.pending_user_inputs.lock().await;
            let taken = map.remove(&request_id);
            if taken.is_some() {
                self.core.decrement_pending_perm_count();
            }
            taken
        };
        if let Some(entry) = entry {
            let _ = entry.tx.send(answers_json);
            Ok(WitResult::Ok(()))
        } else {
            Ok(WitResult::Err(format!("未找到待回答的用户输入请求: {request_id}")))
        }
    }

    async fn update_options(
        &self,
        patch: OptionPatch,
    ) -> zpf_sdk::Result<WitResult<OptionUpdateOutcome, String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Claude Code 会话已关闭，无法更新选项".into()));
        }

        let mut outcome = OptionUpdateOutcome::AppliedLive;

        // 1. 权限模式 / Plan 模式阶梯热切
        let target_mode = patch
            .permission_mode
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| match patch.interaction_mode {
                Some(InteractionMode::Plan) => Some(CLAUDE_MODE_PLAN.to_string()),
                Some(InteractionMode::Default) => Some("__exit_plan__".to_string()),
                None => None,
            });
        if let Some(raw_target) = target_mode {
            let resolved = if raw_target == "__exit_plan__" {
                if self.core.current_mode.lock().await.as_str() == CLAUDE_MODE_PLAN {
                    Some(self.core.last_non_plan_mode.lock().await.clone())
                } else {
                    None
                }
            } else {
                Some(raw_target)
            };
            if let Some(mode_id) = resolved {
                match self.core.apply_permission_mode_stepped(&mode_id).await {
                    Ok(OptionUpdateOutcome::RequiresRestart) => {
                        return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                    }
                    Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                        outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                    }
                    Ok(OptionUpdateOutcome::AppliedLive) => {}
                    Err(e) => return Ok(WitResult::Err(e)),
                }
            }
        }

        // 2. 热切模型
        if let Some(model) = patch
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty() && *m != "default")
        {
            match self.core.apply_model_live(model).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                    outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                }
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Err(e) => return Ok(WitResult::Err(e)),
            }
        }

        // 3. 热切或清除思考等级（按 CLI 版本与 apply_flag_settings 响应判定 AppliedLive 或 RequiresRestart）
        if let Some(effort) = patch
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
        {
            match self.core.apply_effort_live(effort).await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                    outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                }
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Err(e) => return Ok(WitResult::Err(e)),
            }
        } else if patch.clear_reasoning_effort {
            match self.core.apply_clear_effort_live().await {
                Ok(OptionUpdateOutcome::RequiresRestart) => {
                    return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
                }
                Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                    outcome = OptionUpdateOutcome::ApplyOnNextTurn;
                }
                Ok(OptionUpdateOutcome::AppliedLive) => {}
                Err(e) => return Ok(WitResult::Err(e)),
            }
        }

        // 4. 泛化扩展选项（剥离 __zf_* 合成项并转换 fast_mode 布尔值）
        match self.core.apply_extra_options_live(&patch.extra_options).await {
            Ok(OptionUpdateOutcome::RequiresRestart) => {
                return Ok(WitResult::Ok(OptionUpdateOutcome::RequiresRestart));
            }
            Ok(OptionUpdateOutcome::ApplyOnNextTurn) => {
                outcome = OptionUpdateOutcome::ApplyOnNextTurn;
            }
            Ok(OptionUpdateOutcome::AppliedLive) => {}
            Err(e) => return Ok(WitResult::Err(e)),
        }

        Ok(WitResult::Ok(outcome))
    }

    async fn compact(&self, instructions: Option<String>) -> zpf_sdk::Result<WitResult<(), String>> {
        let prompt = match instructions
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(inst) => format!("/compact {inst}"),
            None => "/compact".to_string(),
        };
        let (tx, rx) = oneshot::channel();
        let req = TurnRequest {
            prompt,
            attachments: Vec::new(),
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };
        if let Err(err) = self.start_turn_internal(req, Some(tx)).await {
            return Ok(WitResult::Err(err));
        }
        match rx.await {
            Ok(Ok(())) => {
                // 压缩完成后先清除压缩前缓存快照并递增世代，防止继承过期的 cache_read/write_tokens，再按需刷新真实上下文占用
                self.core.clear_last_context_usage_snapshot();
                let epoch = self.core.bump_context_epoch();
                native_ops::refresh_context_usage_if_supported(&self.core, epoch).await;
                Ok(WitResult::Ok(()))
            }
            Ok(Err(err)) => Ok(WitResult::Err(err)),
            Err(_) => Ok(WitResult::Err("会话压缩过程中连接中断".into())),
        }
    }

    async fn stop_subagent(&self, subagent_id: String) -> zpf_sdk::Result<WitResult<(), String>> {
        if !self.core.alive.load(Ordering::SeqCst) || self.core.closing.load(Ordering::SeqCst) {
            return Ok(WitResult::Err("Claude Code 会话已关闭".into()));
        }
        let resolved_id = {
            let tracker = self
                .core
                .subagent_tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            tracker.resolve_active_subagent_id(&subagent_id)
        };
        let Some(target_id) = resolved_id else {
            return Ok(WitResult::Err(format!("未找到活跃子代理: {subagent_id}")));
        };

        match self
            .core
            .send_control_request(
                json!({
                    "subtype": "stop_task",
                    "task_id": target_id,
                }),
                Duration::from_secs(10),
            )
            .await
        {
            Ok(_) => {
                let turn_id = self.core.current_turn_id();
                let finish_ev = {
                    let mut tracker = self
                        .core
                        .subagent_tracker
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    tracker.mark_stopped(&target_id, &turn_id)
                };
                if let Some(ev) = finish_ev {
                    self.core.hub.emit(ev);
                }
                Ok(WitResult::Ok(()))
            }
            Err(err) => Ok(WitResult::Err(format!(
                "停止 Claude 子代理 `{target_id}` 失败: {err}"
            ))),
        }
    }

    async fn fork(&self, req: ForkRequest) -> zpf_sdk::Result<WitResult<ForkResult, String>> {
        match native_ops::fork_session(&self.core, req).await {
            Ok(res) => Ok(WitResult::Ok(res)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn rewind(&self, req: RewindRequest) -> zpf_sdk::Result<WitResult<RewindResult, String>> {
        match native_ops::rewind_session(&self.core, req).await {
            Ok(res) => Ok(WitResult::Ok(res)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn enqueue_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("Claude Code 当前不支持原生跟进队列".into()))
    }

    async fn configure_queue(
        &self,
        _steering_mode: Option<QueueDeliveryMode>,
        _followup_mode: Option<QueueDeliveryMode>,
        _clear: bool,
    ) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("Claude Code 当前不支持原生队列策略配置".into()))
    }

    async fn set_auto_compaction(&self, _enabled: bool) -> zpf_sdk::Result<WitResult<(), String>> {
        Ok(WitResult::Err("Claude Code 当前不支持自动压缩开关".into()))
    }

    async fn ask_side_question(
        &self,
        req: SideQuestionRequest,
    ) -> zpf_sdk::Result<WitResult<SideQuestionResult, String>> {
        match native_ops::ask_side_question_session(&self.core, req).await {
            Ok(res) => Ok(WitResult::Ok(res)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }

    async fn get_session_diff(&self) -> zpf_sdk::Result<WitResult<Option<TurnDiffEvent>, String>> {
        Ok(WitResult::Err("Claude Code 当前不支持原生会话 Diff 查询".into()))
    }

    async fn health_check(&self) -> zpf_sdk::Result<SessionHealth> {
        let pid_opt = {
            let mut guard = self.core.child.lock().await;
            match guard.as_mut() {
                Some(child) => match child.try_wait() {
                    Ok(Some(_)) => {
                        *guard = None;
                        self.core.alive.store(false, Ordering::SeqCst);
                        None
                    }
                    Ok(None) => child.id(),
                    Err(_) => None,
                },
                None => None,
            }
        };
        let alive = pid_opt.is_some()
            && self.core.alive.load(Ordering::SeqCst)
            && !self.core.closing.load(Ordering::SeqCst);
        let busy = self.core.busy.load(Ordering::SeqCst);
        let pending_permission_count = self.core.pending_permission_count.load(Ordering::SeqCst);
        let has_parked = self
            .core
            .subagent_tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .has_parked_subagents();
        let has_descendants = if alive && !busy {
            match pid_opt {
                Some(pid) => process_group_has_descendants(pid).await,
                None => false,
            }
        } else {
            false
        };

        Ok(SessionHealth {
            alive,
            busy,
            has_active_background_work: has_parked || has_descendants,
            pending_permission_count,
        })
    }

    async fn close(&self) -> zpf_sdk::Result<WitResult<(), String>> {
        self.core.shutdown_all(Some("closed".into()), true).await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.core.shutdown_all(Some("released".into()), true).await;
    }
}

/// 生成被动探测阶段专用的隔离空配置目录（禁用用户 MCP 与全部用户 Hooks），返回 `(guard, empty_mcp_path, passive_settings_path)`。
pub(crate) fn prepare_passive_probe_stage(
) -> std::result::Result<(FallbackStageGuard, std::path::PathBuf, std::path::PathBuf), String> {
    let dir = std::env::temp_dir().join(format!(
        "zf-claude-probe-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    ));
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("创建被动探测临时目录失败: {e}"))?;
    let guard = FallbackStageGuard(Some(dir.clone()));
    let empty_mcp = dir.join("empty-mcp.json");
    let passive_settings = dir.join("passive-settings.json");
    crate::write_stage_file_0600(&empty_mcp, br#"{"mcpServers":{}}"#)?;
    crate::write_stage_file_0600(
        &passive_settings,
        br#"{"disableAllHooks":true,"hooks":{}}"#,
    )?;
    Ok((guard, empty_mcp, passive_settings))
}

#[cfg(test)]
impl ClaudeWarmSession {
    pub(crate) fn new_for_unit_test(
        turn_id: &str,
        prompt_uuid: &str,
        compact_done_tx: Option<oneshot::Sender<std::result::Result<(), String>>>,
    ) -> Self {
        use zf_contracts::zeroflow_runtime::types::ToolPolicySpec;
        let (hub, event_rx) = EventHub::new();
        let core = Arc::new(ClaudeWarmCore {
            binary: String::new(),
            cwd: String::new(),
            launch_env: Vec::new(),
            initial_resume_session_id: None,
            file_checkpointing_enabled: true,
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            root_blocks_bypass: false,
            stdin: Arc::new(Mutex::new(None)),
            child: Mutex::new(None),
            pending_control: Arc::new(Mutex::new(PendingControlRpc::new())),
            next_ctrl_seq: AtomicU64::new(1),
            next_turn_seq: AtomicU64::new(1),
            next_perm_seq: AtomicU64::new(1),
            next_input_seq: AtomicU64::new(1),
            hub,
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(true),
            finishing_turn: AtomicBool::new(false),
            rewinding: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            bound_session_id: std::sync::Mutex::new(None),
            cli_version: std::sync::Mutex::new(None),
            cached_auto_compact_window: std::sync::Mutex::new(None),
            last_context_window: AtomicU64::new(0),
            last_context_usage: std::sync::Mutex::new(None),
            context_epoch: AtomicU64::new(1),
            last_refresh_epoch: AtomicU64::new(0),
            supports_get_context_usage: AtomicBool::new(false),
            recorded_checkpoints: std::sync::Mutex::new(HashSet::new()),
            active_turn: std::sync::Mutex::new(Some(ActiveTurnState::new(
                turn_id.to_string(),
                prompt_uuid.to_string(),
                compact_done_tx,
            ))),
            pending_permissions: Mutex::new(HashMap::new()),
            pending_user_inputs: Mutex::new(HashMap::new()),
            pending_permission_count: AtomicU32::new(0),
            subagent_tracker: std::sync::Mutex::new(ClaudeSubagentTracker::new()),
            permission_modes: Mutex::new(Vec::new()),
            current_mode: Mutex::new(CLAUDE_MODE_DEFAULT.to_string()),
            last_non_plan_mode: Mutex::new(CLAUDE_MODE_DEFAULT.to_string()),
            current_model: Mutex::new(None),
            current_effort: Mutex::new(None),
            close_gate: Mutex::new(()),
            resource_guard: std::sync::Mutex::new(None),
        });
        Self {
            core,
            event_rx: Mutex::new(Some(event_rx)),
        }
    }

    pub(crate) fn stdin_lock(&self) -> Arc<Mutex<Option<tokio::process::ChildStdin>>> {
        Arc::clone(&self.core.stdin)
    }

    pub(crate) fn active_turn_accounting(&self) -> Option<(usize, std::collections::HashSet<String>)> {
        self.core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|t| (t.pending_results, t.outstanding_prompts.clone()))
    }

    pub(crate) async fn insert_pending_permission_for_test(
        &self,
        req_id: &str,
        turn_id: &str,
    ) -> oneshot::Receiver<PermissionReply> {
        let (tx, rx) = oneshot::channel();
        let mut map = self.core.pending_permissions.lock().await;
        map.insert(
            req_id.to_string(),
            self::core::PendingPermissionEntry {
                turn_id: turn_id.to_string(),
                tx,
            },
        );
        self.core
            .pending_permission_count
            .fetch_add(1, Ordering::SeqCst);
        rx
    }

    pub(crate) async fn has_pending_permission_for_test(&self, req_id: &str) -> (bool, u32) {
        let exists = self.core.pending_permissions.lock().await.contains_key(req_id);
        let count = self.core.pending_permission_count.load(Ordering::SeqCst);
        (exists, count)
    }

    pub(crate) async fn finish_active_turn_interrupted_for_test(&self, summary: Option<String>) {
        self.core
            .finish_active_turn(
                None,
                TurnOutcome::Completed {
                    summary,
                    interrupted: true,
                },
            )
            .await;
    }

    pub(crate) fn mark_active_turn_interrupted_for_test(&self) {
        if let Some(cur) = self
            .core
            .active_turn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            cur.interrupted = true;
        }
    }

    pub(crate) async fn finish_active_turn_completed_for_test(&self, summary: Option<String>) {
        self.core
            .finish_active_turn(
                None,
                TurnOutcome::Completed {
                    summary,
                    interrupted: false,
                },
            )
            .await;
    }
}

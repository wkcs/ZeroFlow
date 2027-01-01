//! `OrchestratorService` 多运行时 v3 全链路控制面与实时交互桥接模块：
//! - 承载面向 `zf-workbench`（Task 11）的一等控制 API：
//!   `update_flow_runtime_options`、`respond_runtime_permission`、`list_subagent_runs`、
//!   `get_subagent_transcript`、`stop_subagent`、`interrupt_flow_with_force`；
//! - 承载事件循环中的非阻塞双向交互桥接器 `LiveInteractionBridge`：
//!   将 `AgentEvent::PermissionRequested` / `PermissionWithdrawn` / `UserInputRequested`
//!   异步接入 `PermissionGateway` 与 `ApprovalHub`，联动子代理 `waiting`↔`running` 状态，
//!   并在裁决后即时回写 `AgentSession::respond_permission` / `respond_user_input`；
//! - 独立拆文件以严守 `orchestrator.rs` 单文件大小棘轮基线。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, AskOption, AskQuestionItem,
};
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, InteractionMode, OptionPatch, OptionUpdateOutcome, OptionValue,
    PermissionReplyDecision, PermissionRequestEvent, UserInputRequestEvent,
};
use zf_engine::WaitOutcome;
use zf_store::{SubagentRunRecord, TranscriptItemRecord};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::orchestrator::{
    parse_interaction_mode, AgentDeltaCallback, OrchestratorError, OrchestratorService,
};
use crate::permission_gateway::{
    infer_permission_rank, GatewayPermissionRequest, GatewaySessionKind, PendingPermissionSummary,
    PermissionGatewayOutcome, ResolvedBatch, WorkflowPhysicalLock,
};
use crate::runtime_v3_bridge::interrupt_active_sessions_concurrently;
use crate::session_pool::SessionPoolKey;

/// 更新会话运行时选项的请求补丁（直接对齐 `flows` 持久化列与 WIT v3 `OptionPatch`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FlowRuntimeOptionsPatch {
    /// `Some(Some(mode))` 切换为指定原生权限模式；`Some(None)` 清空恢复默认安全模式；`None` 保持不变。
    #[serde(default)]
    pub permission_mode: Option<Option<String>>,
    /// `Some("default" | "plan")` 更新交互模式；`None` 保持不变。
    #[serde(default)]
    pub interaction_mode: Option<String>,
    /// `Some(Some(effort))` 设置推理强度；`Some(None)` 清空；`None` 保持不变。
    #[serde(default)]
    pub reasoning_effort: Option<Option<String>>,
    /// 可选同步透传给当前热会话的动态模型名（不单独覆写 `flows` 列）。
    #[serde(default)]
    pub model: Option<String>,
    /// 可选扩展动态选项键值（透传至 `OptionPatch::extra_options`）。
    #[serde(default)]
    pub extra_options: Vec<OptionValue>,
}

/// 更新会话运行时选项后的权威回执（含热池下发结果与落库最新值）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowRuntimeOptionsResult {
    pub flow_id: String,
    pub permission_mode: Option<String>,
    pub interaction_mode: String,
    pub reasoning_effort: Option<String>,
    pub outcome: OptionUpdateOutcome,
}

/// `interrupt_flow_core` 的内部详细回执，同时服务于旧 `interrupt_flow` 与双段式 `interrupt_flow_with_force`。
pub(crate) struct InterruptFlowReport {
    pub interrupted_nodes: Vec<String>,
    pub did_interrupt: bool,
}

fn clean_opt_str(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn normalize_interaction_mode_str(raw: &str) -> &'static str {
    if raw.trim().eq_ignore_ascii_case("plan") {
        "plan"
    } else {
        "default"
    }
}

impl OrchestratorService {
    /// 更新会话级运行时动态选项（持久化写回 `flows` 表，并在存在存活热会话时即时调用 `WarmSessionPool::apply_options`）。
    pub async fn update_flow_runtime_options(
        &self,
        flow_id: &str,
        runtime_id: Option<&str>,
        patch: FlowRuntimeOptionsPatch,
    ) -> Result<FlowRuntimeOptionsResult, OrchestratorError> {
        let store = self.engine.store();
        let existing = store.get_flow(flow_id)?;

        let clearing_permission = matches!(patch.permission_mode, Some(None))
            || matches!(patch.permission_mode, Some(Some(ref s)) if s.trim().is_empty());
        let clearing_effort = matches!(patch.reasoning_effort, Some(None))
            || matches!(patch.reasoning_effort, Some(Some(ref s)) if s.trim().is_empty());

        let next_permission_mode = match &patch.permission_mode {
            Some(inner) => clean_opt_str(inner.as_deref()),
            None => existing.permission_mode.clone(),
        };
        let next_interaction_mode = match &patch.interaction_mode {
            Some(raw) => normalize_interaction_mode_str(raw).to_string(),
            None => normalize_interaction_mode_str(&existing.interaction_mode).to_string(),
        };
        let next_reasoning_effort = match &patch.reasoning_effort {
            Some(inner) => clean_opt_str(inner.as_deref()),
            None => existing.reasoning_effort.clone(),
        };

        store.update_flow_runtime_options(
            flow_id,
            next_permission_mode.as_deref(),
            Some(&next_interaction_mode),
            next_reasoning_effort.as_deref(),
        )?;

        // 解析待同步热会话的 runtime_id：显式参数 -> 活跃总编排 -> 会话绑定 -> 热池现有 _orchestrator 槽位
        let target_rt = clean_opt_str(runtime_id)
            .or_else(|| self.active_runs.active_orchestrator_runtime_id(flow_id))
            .or_else(|| {
                store
                    .get_session_runtime_binding(flow_id, "_orchestrator")
                    .ok()
                    .flatten()
                    .and_then(|b| b.active_runtime_id)
            })
            .or_else(|| {
                self.warm_pool
                    .live_sessions_for_flow(flow_id)
                    .into_iter()
                    .find(|(k, _)| k.channel_scope == "_orchestrator")
                    .map(|(k, _)| k.runtime_id)
            });

        let outcome = if let Some(rt_id) = target_rt {
            let pool_key = SessionPoolKey::new(flow_id, "_orchestrator", &rt_id);
            if clearing_permission || clearing_effort {
                // WIT OptionPatch 无法表达将已设置字段清空回 None，走平滑摘除/延迟重建，防止旧高权限残留
                self.warm_pool.mark_pending_restart_or_evict(&pool_key).await
            } else {
                let wit_patch = OptionPatch {
                    model: clean_opt_str(patch.model.as_deref()),
                    reasoning_effort: patch
                        .reasoning_effort
                        .as_ref()
                        .and_then(|inner| clean_opt_str(inner.as_deref())),
                    permission_mode: patch
                        .permission_mode
                        .as_ref()
                        .and_then(|inner| clean_opt_str(inner.as_deref())),
                    interaction_mode: patch
                        .interaction_mode
                        .as_deref()
                        .map(parse_interaction_mode),
                    extra_options: patch.extra_options,
                };
                let has_patch = wit_patch.model.is_some()
                    || wit_patch.reasoning_effort.is_some()
                    || wit_patch.permission_mode.is_some()
                    || wit_patch.interaction_mode.is_some()
                    || !wit_patch.extra_options.is_empty();
                if has_patch {
                    self.warm_pool
                        .apply_options(&pool_key, wit_patch)
                        .await
                        .map_err(OrchestratorError::Runtime)?
                } else {
                    OptionUpdateOutcome::AppliedLive
                }
            }
        } else {
            OptionUpdateOutcome::ApplyOnNextTurn
        };

        self.notify_flow_updated(flow_id);
        Ok(FlowRuntimeOptionsResult {
            flow_id: flow_id.to_string(),
            permission_mode: next_permission_mode,
            interaction_mode: next_interaction_mode,
            reasoning_effort: next_reasoning_effort,
            outcome,
        })
    }

    /// 提交人类对三路合一运行时权限审批单的裁决（CAS 原子落盘 + 兄弟卡批放行 + 零污染降级回传）。
    pub async fn respond_runtime_permission(
        &self,
        flow_id: &str,
        approval_id: &str,
        decision: PermissionReplyDecision,
        feedback: Option<String>,
    ) -> Result<ResolvedBatch, OrchestratorError> {
        let batch = self
            .permission_gateway
            .resolve_human_verdict(flow_id, approval_id, decision, feedback)
            .await
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        self.notify_approval_updated(flow_id);
        self.notify_flow_updated(flow_id);
        Ok(batch)
    }

    /// 列出指定会话的全部原生子代理执行记录（读取前先刷新内存流缓冲）。
    pub fn list_subagent_runs(
        &self,
        flow_id: &str,
    ) -> Result<Vec<SubagentRunRecord>, OrchestratorError> {
        Ok(self.subagent_tracker.list_runs(flow_id)?)
    }

    /// 读取指定原生子代理独立通道（`channel = "subagent:<id>"`）下的完整时间线明细。
    pub fn get_subagent_transcript(
        &self,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<Vec<TranscriptItemRecord>, OrchestratorError> {
        let sid = subagent_id.trim();
        if sid.is_empty() {
            return Ok(Vec::new());
        }
        self.subagent_tracker.flush_subagent(flow_id, sid)?;
        let channel = format!("subagent:{sid}");
        Ok(self
            .engine
            .store()
            .list_transcript_items(flow_id, Some(&channel), None)?)
    }

    /// 定向中止指定原生子代理：向存活热会话下发 `stop_subagent(subagent_id)`，并将未终态记录收口为 `stopped`。
    pub async fn stop_subagent(
        &self,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<(), OrchestratorError> {
        let sid = subagent_id.trim();
        if sid.is_empty() {
            return Err(OrchestratorError::Runtime("subagent_id 不能为空".into()));
        }

        // 收集该 flow 下全部去重的存活会话句柄（优先活跃会话，再补全热池空闲/存活句柄）
        let mut sessions: Vec<Arc<AgentSession>> = Vec::new();
        let mut seen_ptrs = HashSet::new();
        for active in self.active_runs.all_active_sessions_for_flow(flow_id) {
            let ptr = Arc::as_ptr(&active.session) as usize;
            if seen_ptrs.insert(ptr) {
                sessions.push(active.session);
            }
        }
        for (_, sess) in self.warm_pool.live_sessions_for_flow(flow_id) {
            let ptr = Arc::as_ptr(&sess) as usize;
            if seen_ptrs.insert(ptr) {
                sessions.push(sess);
            }
        }

        let mut last_err: Option<String> = None;
        let mut stopped_in_runtime = false;
        for session in sessions {
            match tokio::time::timeout(
                Duration::from_secs(15),
                session.stop_subagent(sid.to_string(), InvokeOpts::default()),
            )
            .await
            {
                Ok(Ok(WitResult::Ok(()))) => {
                    stopped_in_runtime = true;
                    break;
                }
                Ok(Ok(WitResult::Err(err))) => {
                    last_err = Some(err);
                }
                Ok(Err(err)) => {
                    last_err = Some(err.to_string());
                }
                Err(_) => {
                    last_err = Some("停止子代理超时".to_string());
                }
            }
        }

        let updated_db = self.subagent_tracker.mark_subagent_stopped(
            flow_id,
            sid,
            Some("用户主动停止子代理"),
            None,
        )?;

        if !stopped_in_runtime && !updated_db {
            if let Some(err) = last_err {
                return Err(OrchestratorError::Runtime(err));
            }
        }
        self.notify_flow_updated(flow_id);
        Ok(())
    }

    /// 双段式中断入口：
    /// - `force = false`：优雅中断（向活跃会话发 `interrupt_turn(tid, false)`、取消交互审批、收口非 `parked` 子代理为 `stopped`）；
    /// - `force = true`：强制强杀（`interrupt_turn(tid, true)` + 驱逐全部热池会话 + 撤回所有挂起审批 + 收口所有非 `parked` 子代理为 `stopped`）。
    pub async fn interrupt_flow_with_force(
        &self,
        flow_id: &str,
        force: bool,
    ) -> Result<bool, OrchestratorError> {
        let report = self.interrupt_flow_core(flow_id, force).await?;
        Ok(report.did_interrupt)
    }

    /// `interrupt_flow` 与 `interrupt_flow_with_force` 共享的双段式中断核心实现。
    pub(crate) async fn interrupt_flow_core(
        &self,
        flow_id: &str,
        force: bool,
    ) -> Result<InterruptFlowReport, OrchestratorError> {
        let mark_db_sessions_interrupted = || -> usize {
            let mut marked = 0usize;
            let now = Utc::now().to_rfc3339();
            if let Ok(agent_sessions) = self.engine.store().list_agent_sessions(flow_id) {
                for s in agent_sessions {
                    if matches!(
                        s.status.as_str(),
                        "running" | "dispatched" | "waiting_children" | "waiting_approval" | "stalled"
                    ) {
                        self.reset_finish_nudges(&s.run_id);
                        if s.node_key != "_orchestrator" {
                            let _ = self
                                .engine
                                .store()
                                .mark_agent_session_parent_notified(&s.run_id, true);
                        }
                        if self
                            .engine
                            .store()
                            .update_agent_session_status(
                                &s.run_id,
                                "interrupted",
                                Some(if force {
                                    "用户强制终止工作流"
                                } else {
                                    "用户主动停止工作流"
                                }),
                                Some(&now),
                            )
                            .is_ok()
                        {
                            marked += 1;
                        }
                    }
                }
            }
            marked
        };

        let marked_1 = mark_db_sessions_interrupted();
        let cancel = self.active_runs.signal_cancel_all(flow_id);
        let cancelled_sessions_1 = cancel.sessions.len();
        for tid in &cancel.token_ids {
            self.signer.revoke_token_id(tid);
        }
        let cancelled_hub_1 = self
            .engine
            .approvals()
            .cancel_pending_interactive_for_flow(flow_id);
        let withdrawn_1 = self.permission_gateway.withdraw_for_flow(flow_id).await;
        interrupt_active_sessions_concurrently(cancel.sessions, force).await;

        // 二次清扫：收尾 await 期间刚落盘或刚注册的并发派发，防止子 Agent 漏停
        let marked_2 = mark_db_sessions_interrupted();
        let cancel_second = self.active_runs.signal_cancel_all(flow_id);
        let cancelled_sessions_2 = cancel_second.sessions.len();
        for tid in &cancel_second.token_ids {
            self.signer.revoke_token_id(tid);
        }
        let cancelled_hub_2 = self
            .engine
            .approvals()
            .cancel_pending_interactive_for_flow(flow_id);
        let withdrawn_2 = self.permission_gateway.withdraw_for_flow(flow_id).await;
        if !cancel_second.sessions.is_empty() {
            interrupt_active_sessions_concurrently(cancel_second.sessions, force).await;
            let _ = mark_db_sessions_interrupted();
        }

        // 强制中断（Stage 2）驱逐该 flow 全部热池会话，彻底释放卡死/失联进程树；
        // 优雅中断（Stage 1）不强驱空闲热池，活跃回合在收到取消信号后于 finalize(true) 自清理。
        let closed_warm = if force {
            self.warm_pool.close_flow_sessions(flow_id).await
        } else {
            0
        };

        // 确定性收口非 parked 原生子代理为 stopped（严格保留 parked 停泊子代理）
        let stop_reason = if force {
            "用户强制终止会话"
        } else {
            "用户主动停止会话"
        };
        let finalized_subagents = self
            .subagent_tracker
            .finalize_turn_orphans(flow_id, None, "stopped", Some(stop_reason), None)
            .unwrap_or(0);

        let db_interrupted = self.engine.interrupt_running_nodes(flow_id)?;
        let mut merged = BTreeSet::new();
        merged.extend(db_interrupted);
        merged.extend(cancel.cancelled_node_keys);
        merged.extend(cancel_second.cancelled_node_keys);
        let interrupted_nodes: Vec<String> = merged.into_iter().collect();

        let did_interrupt = !interrupted_nodes.is_empty()
            || cancelled_sessions_1 > 0
            || cancelled_sessions_2 > 0
            || marked_1 > 0
            || marked_2 > 0
            || cancelled_hub_1 > 0
            || cancelled_hub_2 > 0
            || !withdrawn_1.is_empty()
            || !withdrawn_2.is_empty()
            || closed_warm > 0
            || finalized_subagents > 0;

        if !withdrawn_1.is_empty() || !withdrawn_2.is_empty() || cancelled_hub_1 > 0 || cancelled_hub_2 > 0
        {
            self.notify_approval_updated(flow_id);
        }
        self.notify_flow_updated(flow_id);

        Ok(InterruptFlowReport {
            interrupted_nodes,
            did_interrupt,
        })
    }
}

struct PendingUserInputEntry {
    approval_id: String,
    subagent_id: Option<String>,
    abort_handle: Option<tokio::task::AbortHandle>,
}

/// 挂接在单轮事件流消费循环旁的非阻塞实时交互桥接器：
/// 将 `PermissionRequested`、`PermissionWithdrawn` 与 `UserInputRequested` 异步桥接至
/// `PermissionGateway` / `ApprovalHub`，绝不阻塞主事件泵，并在回合收尾或异常退出时零残留清理。
pub(crate) struct LiveInteractionBridge {
    orchestrator: OrchestratorService,
    session: Arc<AgentSession>,
    session_generation: u64,
    flow_id: String,
    node_key: String,
    session_kind: GatewaySessionKind,
    permission_rank: u8,
    is_plan_mode: bool,
    workspace_root: PathBuf,
    workflow_lock: Option<WorkflowPhysicalLock>,
    on_delta: Option<AgentDeltaCallback>,
    pending_user_inputs: Arc<StdMutex<HashMap<String, PendingUserInputEntry>>>,
    pending_permission_aborts: Arc<StdMutex<HashMap<String, tokio::task::AbortHandle>>>,
    withdrawn_request_ids: Arc<StdMutex<HashSet<String>>>,
    spawned: Vec<tokio::task::JoinHandle<()>>,
    shut_down: bool,
}

impl LiveInteractionBridge {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        orchestrator: OrchestratorService,
        session: Arc<AgentSession>,
        session_generation: u64,
        flow_id: impl Into<String>,
        node_key: impl Into<String>,
        session_kind: GatewaySessionKind,
        permission_mode: Option<&str>,
        interaction_mode: InteractionMode,
        workspace_root: PathBuf,
        workflow_lock: Option<WorkflowPhysicalLock>,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Self {
        let permission_rank = infer_permission_rank(permission_mode);
        let is_plan_mode = interaction_mode == InteractionMode::Plan
            || permission_mode
                .map(str::trim)
                .is_some_and(|m| m.eq_ignore_ascii_case("plan"));
        Self {
            orchestrator,
            session,
            session_generation,
            flow_id: flow_id.into(),
            node_key: node_key.into(),
            session_kind,
            permission_rank,
            is_plan_mode,
            workspace_root,
            workflow_lock,
            on_delta,
            pending_user_inputs: Arc::new(StdMutex::new(HashMap::new())),
            pending_permission_aborts: Arc::new(StdMutex::new(HashMap::new())),
            withdrawn_request_ids: Arc::new(StdMutex::new(HashSet::new())),
            spawned: Vec::new(),
            shut_down: false,
        }
    }

    /// 非阻塞消费单条运行时交互事件（在同步 `drain_pooled_events_with_watchdog_cancelable` 回调中调用）。
    pub fn handle_event(&mut self, ev: &AgentEvent) {
        match ev {
            AgentEvent::PermissionRequested(perm_ev) => {
                self.spawn_permission_bridge(perm_ev.clone());
            }
            AgentEvent::PermissionWithdrawn(req_id) => {
                self.handle_permission_withdrawn(req_id);
            }
            AgentEvent::UserInputRequested(ui_ev) => {
                self.spawn_user_input_bridge(ui_ev.clone());
            }
            AgentEvent::SessionEnded(_) => {
                self.cancel_all_pending_user_inputs("运行时会话已退出，自动撤回用户输入请求");
                let withdrawn = self
                    .orchestrator
                    .permission_gateway
                    .withdraw_for_session_sync(&self.flow_id, self.session_generation);
                if !withdrawn.is_empty() {
                    self.orchestrator.notify_approval_updated(&self.flow_id);
                    self.orchestrator.notify_flow_updated(&self.flow_id);
                }
            }
            _ => {}
        }
    }

    fn spawn_permission_bridge(&mut self, perm_ev: PermissionRequestEvent) {
        let subagent_title = perm_ev
            .subagent_id
            .as_deref()
            .and_then(|sid| self.orchestrator.subagent_tracker.subagent_title(&self.flow_id, sid));

        if let Some(sid) = perm_ev.subagent_id.as_deref() {
            let action_label = if perm_ev.title.trim().is_empty() {
                perm_ev.tool_name.as_str()
            } else {
                perm_ev.title.as_str()
            };
            let _ = self.orchestrator.subagent_tracker.mark_waiting_for_approval(
                &self.flow_id,
                sid,
                Some(action_label),
                self.on_delta.as_ref(),
            );
        }

        // 实时从 flows 表读取最新持久化权限模式，保证运行中热切后新到达的权限请求立刻遵循最新秩
        let (effective_rank, effective_plan) = self
            .orchestrator
            .engine
            .store()
            .get_flow(&self.flow_id)
            .ok()
            .map(|f| {
                let rank = infer_permission_rank(f.permission_mode.as_deref());
                let plan = f.interaction_mode.eq_ignore_ascii_case("plan")
                    || f.permission_mode
                        .as_deref()
                        .is_some_and(|m| m.trim().eq_ignore_ascii_case("plan"));
                (rank, plan)
            })
            .unwrap_or((self.permission_rank, self.is_plan_mode));

        let req = GatewayPermissionRequest::from_native_event(
            self.flow_id.clone(),
            self.node_key.clone(),
            self.session_kind,
            effective_rank,
            effective_plan,
            self.workspace_root.clone(),
            self.workflow_lock.clone(),
            Some(self.session_generation),
            subagent_title,
            &perm_ev,
        );

        let orch = self.orchestrator.clone();
        let session = Arc::clone(&self.session);
        let flow_id = self.flow_id.clone();
        let on_delta = self.on_delta.clone();
        let request_id = perm_ev.request_id.clone();
        let request_id_key = request_id.clone();
        let subagent_id = perm_ev.subagent_id.clone();
        let withdrawn_set = Arc::clone(&self.withdrawn_request_ids);
        let abort_map = Arc::clone(&self.pending_permission_aborts);

        let handle = tokio::spawn(async move {
            // 闭合 PermissionRequested 与 PermissionWithdrawn 之间的并发 TOCTOU 窗口：
            // 若在任务调度前该 request_id 已被撤回，直接恢复子代理状态并退出，绝不创建幽灵审批卡。
            if withdrawn_set
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&request_id)
            {
                abort_map
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&request_id);
                if let Some(sid) = subagent_id.as_deref() {
                    let _ = orch.subagent_tracker.restore_running_after_approval(
                        &flow_id,
                        sid,
                        on_delta.as_ref(),
                    );
                }
                return;
            }

            let orch_open = orch.clone();
            let fid_open = flow_id.clone();
            let on_opened = move |_summary: &PendingPermissionSummary| {
                orch_open.notify_approval_updated(&fid_open);
                orch_open.notify_flow_updated(&fid_open);
            };
            let outcome = orch
                .permission_gateway
                .evaluate_and_wait_with_notifier(req, Some(&on_opened))
                .await;

            abort_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);

            if let Some(sid) = subagent_id.as_deref() {
                let _ = orch.subagent_tracker.restore_running_after_approval(
                    &flow_id,
                    sid,
                    on_delta.as_ref(),
                );
            }

            let reply = outcome.to_permission_reply();
            let _ = tokio::time::timeout(
                Duration::from_secs(15),
                session.respond_permission(request_id, reply, InvokeOpts::default()),
            )
            .await;

            if !matches!(
                outcome,
                PermissionGatewayOutcome::Allow {
                    auto_approved: true,
                    ..
                }
            ) {
                orch.notify_approval_updated(&flow_id);
                orch.notify_flow_updated(&flow_id);
            }
        });
        self.pending_permission_aborts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id_key, handle.abort_handle());
        self.spawned.push(handle);
    }

    fn handle_permission_withdrawn(&mut self, request_id: &str) {
        let mut any_changed = false;

        // 0. 立即登记已撤回 request_id 并中止尚未落盘的对应异步任务，杜绝并发竞态留下幽灵卡
        self.withdrawn_request_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(request_id.to_string());
        if let Some(abort) = self
            .pending_permission_aborts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id)
        {
            abort.abort();
        }

        // 1. 撤回匹配的权限审批卡并恢复归属子代理状态
        let withdrawn = self
            .orchestrator
            .permission_gateway
            .withdraw_for_request_id(&self.flow_id, request_id);
        if !withdrawn.is_empty() {
            any_changed = true;
            for summary in withdrawn {
                if let Some(sid) = summary.subagent_id.as_deref() {
                    let _ = self
                        .orchestrator
                        .subagent_tracker
                        .restore_running_after_approval(
                            &self.flow_id,
                            sid,
                            self.on_delta.as_ref(),
                        );
                }
            }
        }

        // 2. 兼容 Claude 等运行时用 PermissionWithdrawn 撤回挂起的用户输入请求
        let removed_ui = self
            .pending_user_inputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(request_id);
        if let Some(entry) = removed_ui {
            any_changed = true;
            if let Some(abort) = entry.abort_handle {
                abort.abort();
            }
            let _ = self
                .orchestrator
                .engine
                .store()
                .try_resolve_approval_cas_typed(
                    &entry.approval_id,
                    ApprovalStatus::Cancelled,
                    &ApprovalVerdict::Dismissed {
                        reason: Some(format!("运行时主动撤回用户输入请求（request_id={request_id}）")),
                    },
                );
            if let Some(sid) = entry.subagent_id.as_deref() {
                let _ = self
                    .orchestrator
                    .subagent_tracker
                    .restore_running_after_approval(&self.flow_id, sid, self.on_delta.as_ref());
            }
        }

        if any_changed {
            self.orchestrator.notify_approval_updated(&self.flow_id);
            self.orchestrator.notify_flow_updated(&self.flow_id);
        }
    }

    fn spawn_user_input_bridge(&mut self, ui_ev: UserInputRequestEvent) {
        let payload = parse_user_input_payload(&ui_ev.payload_json);
        let Ok(apr) = self.orchestrator.engine.approvals().create_approval(
            &self.flow_id,
            &self.node_key,
            ApprovalKind::Question,
            payload,
            None,
        ) else {
            // 创建 Ask 审批失败时按 fail-closed 立刻回复已取消，避免底层运行时无限挂起
            let session = Arc::clone(&self.session);
            let req_id = ui_ev.request_id.clone();
            let handle = tokio::spawn(async move {
                let fallback = serde_json::json!({
                    "dismissed": true,
                    "reason": "创建用户输入审批单失败"
                })
                .to_string();
                let _ = tokio::time::timeout(
                    Duration::from_secs(15),
                    session.respond_user_input(req_id, fallback, InvokeOpts::default()),
                )
                .await;
            });
            self.spawned.push(handle);
            return;
        };

        if let Some(sid) = ui_ev.subagent_id.as_deref() {
            let _ = self.orchestrator.subagent_tracker.mark_waiting_for_approval(
                &self.flow_id,
                sid,
                Some("等待用户输入"),
                self.on_delta.as_ref(),
            );
        }

        let approval_id = apr.approval_id.clone();
        let req_id = ui_ev.request_id.clone();
        let subagent_id = ui_ev.subagent_id.clone();

        // 同步段立即落表与登记，确保紧随其后的 PermissionWithdrawn / SessionEnded 零竞态命中
        self.orchestrator.notify_approval_updated(&self.flow_id);
        self.orchestrator.notify_flow_updated(&self.flow_id);

        let orch = self.orchestrator.clone();
        let session = Arc::clone(&self.session);
        let flow_id = self.flow_id.clone();
        let on_delta = self.on_delta.clone();
        let pending_map = Arc::clone(&self.pending_user_inputs);
        let req_id_task = req_id.clone();
        let approval_id_task = approval_id.clone();
        let subagent_id_task = subagent_id.clone();

        let handle = tokio::spawn(async move {
            let wait_res = orch
                .engine
                .approvals()
                .wait_for_resolution(&approval_id_task)
                .await;

            // 从挂起表摘除自己，若已被外部撤回则不再误回写
            let still_tracked = pending_map
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&req_id_task)
                .is_some();

            if let Some(sid) = subagent_id_task.as_deref() {
                let _ = orch.subagent_tracker.restore_running_after_approval(
                    &flow_id,
                    sid,
                    on_delta.as_ref(),
                );
            }

            if !still_tracked {
                return;
            }

            let answers_json = match wait_res {
                Ok(WaitOutcome::Resolved { verdict, .. }) => serialize_user_input_verdict(&verdict),
                Err(_) => serde_json::json!({
                    "dismissed": true,
                    "reason": "用户输入请求已取消"
                })
                .to_string(),
            };

            let _ = tokio::time::timeout(
                Duration::from_secs(15),
                session.respond_user_input(req_id_task, answers_json, InvokeOpts::default()),
            )
            .await;

            orch.notify_approval_updated(&flow_id);
            orch.notify_flow_updated(&flow_id);
        });

        self.pending_user_inputs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                req_id,
                PendingUserInputEntry {
                    approval_id,
                    subagent_id,
                    abort_handle: Some(handle.abort_handle()),
                },
            );
        self.spawned.push(handle);
    }

    fn cancel_all_pending_user_inputs(&mut self, reason: &str) {
        let entries: Vec<PendingUserInputEntry> = {
            let mut guard = self
                .pending_user_inputs
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.drain().map(|(_, v)| v).collect()
        };
        if entries.is_empty() {
            return;
        }
        let verdict = ApprovalVerdict::Dismissed {
            reason: Some(reason.to_string()),
        };
        for entry in entries {
            if let Some(abort) = entry.abort_handle {
                abort.abort();
            }
            let _ = self
                .orchestrator
                .engine
                .store()
                .try_resolve_approval_cas_typed(
                    &entry.approval_id,
                    ApprovalStatus::Cancelled,
                    &verdict,
                );
            if let Some(sid) = entry.subagent_id.as_deref() {
                let _ = self
                    .orchestrator
                    .subagent_tracker
                    .restore_running_after_approval(&self.flow_id, sid, self.on_delta.as_ref());
            }
        }
        self.orchestrator.notify_approval_updated(&self.flow_id);
        self.orchestrator.notify_flow_updated(&self.flow_id);
    }

    /// 回合收尾清理：中止所有尚未完成的交互等待任务，并按需撤回挂起审批单。
    pub fn shutdown(&mut self, withdraw_session_approvals: bool) {
        if self.shut_down {
            return;
        }
        self.shut_down = true;
        self.cancel_all_pending_user_inputs("当前回合已结束，自动撤回未完成的用户输入请求");
        if withdraw_session_approvals {
            let withdrawn = self
                .orchestrator
                .permission_gateway
                .withdraw_for_session_sync(&self.flow_id, self.session_generation);
            if !withdrawn.is_empty() {
                self.orchestrator.notify_approval_updated(&self.flow_id);
                self.orchestrator.notify_flow_updated(&self.flow_id);
            }
        }
        for handle in self.spawned.drain(..) {
            handle.abort();
        }
    }
}

impl Drop for LiveInteractionBridge {
    fn drop(&mut self) {
        self.shutdown(false);
    }
}

/// 将运行时上报的 `UserInputRequestEvent.payload_json` 解析为统一的 `ApprovalPayload::Question`，
/// 兼容 Claude `AskUserQuestion`、ZeroFlow 结构化问题数组与 MCP Elicitation 载荷。
pub(crate) fn parse_user_input_payload(payload_json: &str) -> ApprovalPayload {
    let val = serde_json::from_str::<serde_json::Value>(payload_json.trim())
        .unwrap_or_else(|_| serde_json::json!({ "question": payload_json.trim() }));

    if let Some(arr) = val.get("questions").and_then(|v| v.as_array()) {
        let mut questions = Vec::new();
        for (idx, item) in arr.iter().enumerate() {
            if let Ok(parsed) = serde_json::from_value::<AskQuestionItem>(item.clone()) {
                if !parsed.question.trim().is_empty() {
                    questions.push(parsed);
                    continue;
                }
            }
            if let Some(q_text) = item
                .get("question")
                .or_else(|| item.get("prompt"))
                .or_else(|| item.get("text"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let header = item
                    .get("header")
                    .or_else(|| item.get("title"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("问题 {}", idx + 1));
                let options = parse_ask_options(item.get("options"));
                let multi_select = item
                    .get("multi_select")
                    .or_else(|| item.get("multiSelect"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                questions.push(AskQuestionItem {
                    header,
                    question: q_text.to_string(),
                    options,
                    multi_select,
                });
            }
        }
        if !questions.is_empty() {
            return ApprovalPayload::ask(questions);
        }
    }

    // 单题形态或 MCP Elicitation（message / prompt / question）
    let question_text = val
        .get("question")
        .or_else(|| val.get("message"))
        .or_else(|| val.get("prompt"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            let trimmed = payload_json.trim();
            if trimmed.is_empty() {
                "请补充确认信息".to_string()
            } else {
                trimmed.chars().take(240).collect()
            }
        });
    let header = val
        .get("header")
        .or_else(|| val.get("title"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("输入确认")
        .to_string();
    let options = parse_ask_options(val.get("options"));
    let multi_select = val
        .get("multi_select")
        .or_else(|| val.get("multiSelect"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    ApprovalPayload::ask(vec![AskQuestionItem {
        header,
        question: question_text,
        options,
        multi_select,
    }])
}

fn parse_ask_options(raw: Option<&serde_json::Value>) -> Vec<AskOption> {
    let Some(arr) = raw.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            out.push(AskOption {
                label: s.to_string(),
                description: String::new(),
                preview: None,
            });
            continue;
        }
        if let Some(label) = item
            .get("label")
            .or_else(|| item.get("value"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let description = item
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let preview = item
                .get("preview")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            out.push(AskOption {
                label: label.to_string(),
                description,
                preview,
            });
        }
    }
    out
}

fn serialize_user_input_verdict(verdict: &ApprovalVerdict) -> String {
    match verdict {
        ApprovalVerdict::Answered { answers, notes } => {
            if notes.is_empty() {
                serde_json::json!({ "answers": answers }).to_string()
            } else {
                serde_json::json!({ "answers": answers, "notes": notes }).to_string()
            }
        }
        ApprovalVerdict::Dismissed { reason } => serde_json::json!({
            "dismissed": true,
            "reason": reason.clone().unwrap_or_else(|| "用户取消输入".into()),
        })
        .to_string(),
        other => serde_json::json!({ "verdict": other }).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex as StdMutex, OnceLock};

    use tokio::sync::{mpsc, oneshot, Notify};
    use zf_contracts::model::{ApprovalKind, ApprovalStatus, ApprovalVerdict};
    use zf_contracts::zeroflow_runtime::adapter::{
        self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
    };
    use zf_contracts::zeroflow_runtime::types::{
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
"zeroflow.runtime" = "^3.0"

[[provides]]
interface = "zeroflow.runtime/adapter@3.0.0"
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
                authenticated: true,
                account_label: None,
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

        loop {
            if !orch.permission_gateway().list_pending(&flow_id).is_empty() {
                break;
            }
            apr_notify.notified().await;
        }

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

        let apr_id = loop {
            let list = orch.permission_gateway().list_pending(&flow_id);
            if let Some(first) = list.first() {
                break first.approval_id.clone();
            }
            apr_notify.notified().await;
        };
        assert_eq!(orch.list_subagent_runs(&flow_id).unwrap()[0].status, "waiting");

        // 运行时主动撤回 req-wd-1
        event_tx
            .send(AgentEvent::PermissionWithdrawn("req-wd-1".into()))
            .unwrap();

        loop {
            if orch.permission_gateway().list_pending(&flow_id).is_empty() {
                break;
            }
            apr_notify.notified().await;
        }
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
}

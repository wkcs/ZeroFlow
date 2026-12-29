//! 编排监督级本地 IPC 处理器：`OrchestratorIpcHandler`
//! 统一驱动普通节点 Agent 与工作流节点专属编排 Agent，实现：
//! - 异步非阻塞节点派发（`DispatchRun` / `DispatchResume` 立即返回 `run_id` 与派发记录）
//! - 通用 Agent 间点对点消息与唤醒（`AgentSend` / `NodeSendMessage` / `NodeReport`），若节点主动发消息则抑制自动完成通知
//! - 阻塞式审批与评审（`Ask` / `PermissionRequest` / `ReviewSubmit` / `review_gate` / `PlanGate`）：阻塞前先触发 UI 推送，待人类审批后再返回工具结果

use std::sync::Arc;

use async_trait::async_trait;
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::RunTokenClaims;
use zf_engine::EngineIpcHandler;
use zf_host::IpcCommandHandler;

use crate::orchestrator::{
    build_acceptance_summary_vm, AgentDeltaCallback, AgentStreamDelta, FlowUpdatedCallback,
    OrchestratorService,
};

pub type ApprovalUpdatedCallback = Arc<dyn Fn(String) + Send + Sync>;

pub struct OrchestratorIpcHandler {
    pub inner: EngineIpcHandler,
    pub orchestrator: OrchestratorService,
    pub on_delta: Option<AgentDeltaCallback>,
    pub on_flow_updated: Option<FlowUpdatedCallback>,
    pub on_approval_updated: Option<ApprovalUpdatedCallback>,
}

impl OrchestratorIpcHandler {
    pub fn new(orchestrator: OrchestratorService) -> Self {
        let engine = orchestrator.engine().clone();
        Self {
            inner: EngineIpcHandler { engine },
            orchestrator,
            on_delta: None,
            on_flow_updated: None,
            on_approval_updated: None,
        }
    }

    pub fn with_delta_callback(mut self, cb: AgentDeltaCallback) -> Self {
        self.on_delta = Some(cb);
        self
    }

    pub fn with_flow_updated_callback(mut self, cb: FlowUpdatedCallback) -> Self {
        self.on_flow_updated = Some(cb);
        self
    }

    pub fn with_approval_updated_callback(mut self, cb: ApprovalUpdatedCallback) -> Self {
        self.on_approval_updated = Some(cb);
        self
    }

    fn emit_child_status(
        &self,
        claims: &RunTokenClaims,
        target: &str,
        content: String,
        is_error: Option<bool>,
    ) {
        if let Some(cb) = &self.on_delta {
            let parent_key = claims
                .orchestrator_scope()
                .unwrap_or("_orchestrator")
                .to_string();
            let channel = if parent_key == "_orchestrator" {
                "orchestrator"
            } else {
                "subagent"
            };
            cb(AgentStreamDelta {
                flow_id: claims.flow_id.clone(),
                channel: channel.into(),
                node_key: parent_key,
                role: "child_node".into(),
                runtime_id: "engine".into(),
                model_id: None,
                call_id: Some(format!("node:{target}")),
                tool_name: Some(target.to_string()),
                tool_input: None,
                is_error,
                content,
            });
        }
    }

    fn emit_updates(&self, flow_id: &str, with_approval: bool) {
        if let Some(cb) = &self.on_flow_updated {
            cb(flow_id.to_string());
        }
        if with_approval {
            if let Some(cb) = &self.on_approval_updated {
                cb(flow_id.to_string());
            }
        }
    }
}

#[async_trait]
impl IpcCommandHandler for OrchestratorIpcHandler {
    async fn handle(&self, claims: &RunTokenClaims, cmd: IpcCommand) -> IpcResponse {
        match cmd {
            // 0. 统一异步调度命令（收敛 run / resume / cancel）
            IpcCommand::Dispatch {
                action,
                target,
                brief,
                message,
                session_id,
            } => match action.trim().to_ascii_lowercase().as_str() {
                "run" => {
                    self.handle(
                        claims,
                        IpcCommand::DispatchRun {
                            target,
                            brief: brief.unwrap_or_default(),
                        },
                    )
                    .await
                }
                "resume" => {
                    self.handle(
                        claims,
                        IpcCommand::DispatchResume {
                            target,
                            session_id,
                            message: message.or(brief),
                        },
                    )
                    .await
                }
                "cancel" => self.handle(claims, IpcCommand::DispatchCancel { target }).await,
                other => IpcResponse::Err {
                    code: "INVALID_ACTION".into(),
                    message: format!("未知 dispatch action `{other}`，仅支持 run | resume | cancel"),
                },
            },

            // 1. 异步派发节点：登记详细派发记录并后台执行，立即返回回执
            IpcCommand::DispatchRun { target, brief } => {
                let dispatcher_node = claims.orchestrator_scope().unwrap_or("_orchestrator");
                let res = self.orchestrator.dispatch_node_async(
                    &claims.flow_id,
                    &target,
                    &brief,
                    claims.agent_run_id.as_deref(),
                    dispatcher_node,
                    self.on_delta.clone(),
                );
                match res {
                    Ok(receipt) => {
                        self.emit_updates(&claims.flow_id, false);
                        self.emit_child_status(
                            claims,
                            &target,
                            format!(
                                "已异步派发节点 `{target}` (run_id=`{}`)，后台执行中...",
                                receipt.run_id
                            ),
                            None,
                        );
                        IpcResponse::Ok {
                            data: serde_json::to_value(receipt).unwrap_or_default(),
                        }
                    }
                    Err(e) => {
                        self.emit_child_status(
                            claims,
                            &target,
                            format!("派发节点 `{target}` 失败：{e}"),
                            Some(true),
                        );
                        IpcResponse::Err {
                            code: "DISPATCH_FAILED".into(),
                            message: e.to_string(),
                        }
                    }
                }
            }

            // 2. 异步唤醒既有节点/会话继续执行，立即返回回执
            IpcCommand::DispatchResume {
                target,
                session_id,
                message,
            } => {
                let dispatcher_node = claims.orchestrator_scope().unwrap_or("_orchestrator");
                let res = self.orchestrator.resume_node_async(
                    &claims.flow_id,
                    &target,
                    session_id.as_deref(),
                    message.as_deref(),
                    claims.agent_run_id.as_deref(),
                    dispatcher_node,
                    self.on_delta.clone(),
                );
                match res {
                    Ok(receipt) => {
                        self.emit_updates(&claims.flow_id, false);
                        self.emit_child_status(
                            claims,
                            &target,
                            format!(
                                "已异步唤醒节点 `{target}` 原会话 (run_id=`{}`)...",
                                receipt.run_id
                            ),
                            None,
                        );
                        IpcResponse::Ok {
                            data: serde_json::to_value(receipt).unwrap_or_default(),
                        }
                    }
                    Err(e) => {
                        self.emit_child_status(
                            claims,
                            &target,
                            format!("唤醒节点 `{target}` 失败：{e}"),
                            Some(true),
                        );
                        IpcResponse::Err {
                            code: "RESUME_FAILED".into(),
                            message: e.to_string(),
                        }
                    }
                }
            }

            // 3. 按节点 Key 发消息：自动定位该节点最新会话并走通用 Agent 消息唤醒通道
            IpcCommand::NodeSendMessage { target, message } => {
                let sender_node = claims
                    .node_key
                    .as_deref()
                    .unwrap_or("_orchestrator");
                let latest_sess = self
                    .orchestrator
                    .engine()
                    .store()
                    .latest_agent_session_for_node(&claims.flow_id, &target)
                    .ok()
                    .flatten();
                if let Some(sess) = latest_sess {
                    match self
                        .orchestrator
                        .send_agent_message(
                            &claims.flow_id,
                            claims.agent_run_id.as_deref(),
                            sender_node,
                            &sess.run_id,
                            &message,
                            None,
                            Vec::new(),
                            serde_json::json!({}),
                            self.on_delta.clone(),
                        )
                        .await
                    {
                        Ok(out) => {
                            self.emit_updates(&claims.flow_id, false);
                            self.emit_child_status(
                                claims,
                                &target,
                                format!("已向节点 `{target}` (run_id=`{}`) 投递后续消息", out.to_run_id),
                                Some(false),
                            );
                            IpcResponse::Ok {
                                data: serde_json::to_value(out).unwrap_or_default(),
                            }
                        }
                        Err(e) => IpcResponse::Err {
                            code: "SEND_MESSAGE_FAILED".into(),
                            message: e.to_string(),
                        },
                    }
                } else {
                    // 尚无会话记录则直接异步恢复节点
                    let dispatcher_node = claims.orchestrator_scope().unwrap_or("_orchestrator");
                    match self.orchestrator.resume_node_async(
                        &claims.flow_id,
                        &target,
                        None,
                        Some(&message),
                        claims.agent_run_id.as_deref(),
                        dispatcher_node,
                        self.on_delta.clone(),
                    ) {
                        Ok(receipt) => {
                            self.emit_updates(&claims.flow_id, false);
                            IpcResponse::Ok {
                                data: serde_json::to_value(receipt).unwrap_or_default(),
                            }
                        }
                        Err(e) => IpcResponse::Err {
                            code: "SEND_MESSAGE_FAILED".into(),
                            message: e.to_string(),
                        },
                    }
                }
            }

            // 4. 通用 Agent 间点对点发消息与唤醒（必须指定目标会话 ID：run_id 或 vendor_session_id）
            IpcCommand::AgentSend {
                to_session,
                message,
                output,
                artifacts,
                metadata,
            } => {
                let sender_node = claims
                    .node_key
                    .as_deref()
                    .unwrap_or(match claims.role {
                        zf_contracts::model::RunRole::Human => "human",
                        zf_contracts::model::RunRole::Orchestrator => "_orchestrator",
                        zf_contracts::model::RunRole::Executor => "executor",
                    });
                match self
                    .orchestrator
                    .send_agent_message(
                        &claims.flow_id,
                        claims.agent_run_id.as_deref(),
                        sender_node,
                        &to_session,
                        &message,
                        output.as_deref(),
                        artifacts,
                        metadata,
                        self.on_delta.clone(),
                    )
                    .await
                {
                    Ok(out) => {
                        self.emit_updates(&claims.flow_id, false);
                        IpcResponse::Ok {
                            data: serde_json::to_value(out).unwrap_or_default(),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "AGENT_SEND_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }

            // 5. 节点完成回报：持久化 node_reports 并自动通过 Agent 消息通道通知派发它的上级编排（标记 parent_notified=true 防重复发送）
            IpcCommand::NodeReport {
                output,
                summary,
                artifacts,
                metadata,
                handoff,
            } => {
                let Some(node_key) = claims.node_key.as_deref() else {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "令牌未绑定 node_key，无法上报节点完成状态".into(),
                    };
                };
                if node_key == "_orchestrator" {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "顶层总编排 Agent 无需调用 node.report，请直接管理顶层节点并在结束时调用 `zf flow archive`".into(),
                    };
                }
                match self
                    .orchestrator
                    .engine()
                    .report_node_completion_with_handoff(
                        &claims.flow_id,
                        node_key,
                        &output,
                        &summary,
                        artifacts.clone(),
                        metadata.clone(),
                        handoff,
                    ) {
                    Ok(rep_out) => {
                        // 查找派发本节点的上级会话 ID，主动发送消息并置 parent_notified = true；
                        // 若直接父级节点或会话当前处于 interrupted/cancelled 状态，自动向上查找最近的未停止祖先编排会话转报，
                        // 避免子级被祖父级直接恢复并在完成后通知被静默吞没。
                        let store = self.orchestrator.engine().store();
                        let sender_sess = claims
                            .agent_run_id
                            .as_deref()
                            .and_then(|rid| store.get_agent_session(rid).ok())
                            .or_else(|| {
                                store
                                    .latest_agent_session_for_node(&claims.flow_id, node_key)
                                    .ok()
                                    .flatten()
                            });
                        let direct_parent_target_id = sender_sess
                            .as_ref()
                            .and_then(|s| s.dispatched_by_run_id.clone())
                            .or_else(|| claims.parent_run_id.clone())
                            .or_else(|| {
                                store
                                    .latest_agent_session_for_node(
                                        &claims.flow_id,
                                        &rep_out.report.parent_orchestrator,
                                    )
                                    .ok()
                                    .flatten()
                                    .map(|s| s.run_id)
                            });
                        let resolved_parent = self.orchestrator.resolve_report_target_session(
                            &claims.flow_id,
                            direct_parent_target_id.as_deref(),
                            &rep_out.report.parent_orchestrator,
                        );
                        let parent_target_id = resolved_parent.as_ref().map(|(rid, _)| rid.clone());
                        let escalated_from = resolved_parent.and_then(|(_, esc)| esc);

                        // 三档编排推进决策：刹车信号 / error / wave_barrier / node_gate / autonomous 唤醒编排；
                        // deterministic 与顺风 supervised 自动派发下游，零编排 LLM 中转！
                        let advance_outcome = self
                            .orchestrator
                            .advance_scope_after_node_report(
                                &claims.flow_id,
                                node_key,
                                &rep_out,
                                self.on_delta.clone(),
                            )
                            .unwrap_or_else(|e| crate::ScopeAdvanceOutcome::WakeOrchestrator {
                                reason_kind: "error_exit".into(),
                                detail: format!("自动推进失败：{e}"),
                                wave_handoffs: Vec::new(),
                            });

                        let (auto_advanced, dispatched_nodes, converged_scope_end, wake_reason, wake_detail, wave_handoffs) =
                            match advance_outcome {
                                crate::ScopeAdvanceOutcome::AutoAdvanced {
                                    dispatched_nodes,
                                    converged_scope_end,
                                    ..
                                } => (true, dispatched_nodes, converged_scope_end, None, None, Vec::new()),
                                crate::ScopeAdvanceOutcome::WakeOrchestrator {
                                    reason_kind,
                                    detail,
                                    wave_handoffs,
                                } => (
                                    false,
                                    Vec::new(),
                                    false,
                                    Some(reason_kind),
                                    Some(detail),
                                    wave_handoffs,
                                ),
                            };

                        let mut message_id = None;
                        if !auto_advanced {
                            if let Some(target_run_id) = &parent_target_id {
                                let acceptance_vm =
                                    build_acceptance_summary_vm(&rep_out.deliverable_check);
                                let esc_vm = escalated_from.as_ref().map(|(orig_node, _, orig_status)| {
                                    zf_contracts::prompts::EscalationNoteVm {
                                        orig_node: orig_node.clone(),
                                        orig_status: orig_status.clone(),
                                    }
                                });
                                let sig_info = rep_out
                                    .completion
                                    .as_ref()
                                    .and_then(|c| c.handoff.as_ref())
                                    .filter(|h| {
                                        h.signal.kind != zf_contracts::model::HandoffSignalKind::None
                                    })
                                    .map(|h| {
                                        let sk = match h.signal.kind {
                                            zf_contracts::model::HandoffSignalKind::Replan => "replan",
                                            zf_contracts::model::HandoffSignalKind::Escalate => {
                                                "escalate"
                                            }
                                            zf_contracts::model::HandoffSignalKind::None => "none",
                                        };
                                        (sk.to_string(), h.signal.reason.clone())
                                    });
                                let mut body = zf_contracts::prompts::render_prompt(
                                    zf_contracts::prompts::PromptTemplate::NodeEvent,
                                    &zf_contracts::prompts::NodeEventVm {
                                        event_kind: "node_report".into(),
                                        node_key: node_key.to_string(),
                                        node_status: rep_out.node_status.clone(),
                                        output: rep_out.report.output.clone(),
                                        summary: rep_out.report.summary.clone(),
                                        passed: rep_out.deliverable_check.passed,
                                        completion_md_path: rep_out
                                            .completion
                                            .as_ref()
                                            .map(|c| c.completion_md_path.clone()),
                                        completion_json_path: rep_out
                                            .completion
                                            .as_ref()
                                            .map(|c| c.completion_json_path.clone()),
                                        escalation_note: esc_vm,
                                        acceptance: Some(acceptance_vm),
                                        handoff_signal: sig_info.as_ref().map(|(k, _)| k.clone()),
                                        handoff_signal_reason: sig_info.and_then(|(_, r)| r),
                                        ..Default::default()
                                    },
                                )
                                .text;
                                if let Some(ref d) = wake_detail.as_deref().filter(|s| !s.trim().is_empty()) {
                                    body.push_str(&format!("\n\n[编排调度提示 · {}]\n{d}", wake_reason.as_deref().unwrap_or("wake")));
                                }
                                if !wave_handoffs.is_empty() {
                                    body.push_str("\n\n### 本波次节点 Handoff 汇总");
                                    for (wk, wh) in &wave_handoffs {
                                        body.push_str(&format!("\n- `{wk}`：{}", wh.summary.trim()));
                                    }
                                }
                                let mut report_meta = serde_json::json!({
                                    "source": "node_report",
                                    "exit_status": "completed",
                                    "exit_status_label": "正常结束",
                                    "output": rep_out.report.output,
                                    "wake_reason": wake_reason,
                                    "deliverables_complete": rep_out.deliverable_check.complete,
                                    "deliverables_passed": rep_out.deliverable_check.passed,
                                    "missing_artifacts": rep_out.deliverable_check.missing,
                                    "missing_reviews": rep_out.deliverable_check.missing_reviews,
                                    "stale_reviews": rep_out.deliverable_check.stale_reviews,
                                    "incomplete_children": rep_out.deliverable_check.incomplete_children,
                                    "completion_md_path": rep_out.completion.as_ref().map(|c| &c.completion_md_path),
                                    "completion_json_path": rep_out.completion.as_ref().map(|c| &c.completion_json_path),
                                    "deliverable_check": rep_out.deliverable_check,
                                });
                                if let Some((orig_node, orig_run_id, orig_status)) = &escalated_from {
                                    if let Some(obj) = report_meta.as_object_mut() {
                                        obj.insert(
                                            "escalated_from_node_key".into(),
                                            serde_json::json!(orig_node),
                                        );
                                        obj.insert(
                                            "escalated_from_run_id".into(),
                                            serde_json::json!(orig_run_id),
                                        );
                                        obj.insert(
                                            "escalated_from_status".into(),
                                            serde_json::json!(orig_status),
                                        );
                                    }
                                }
                                if let Ok(sent) = self
                                    .orchestrator
                                    .send_agent_message(
                                        &claims.flow_id,
                                        claims.agent_run_id.as_deref(),
                                        node_key,
                                        target_run_id,
                                        &body,
                                        None,
                                        Vec::new(),
                                        report_meta,
                                        self.on_delta.clone(),
                                    )
                                    .await
                                {
                                    if escalated_from.is_some() {
                                        if let Some(rid) = claims
                                            .agent_run_id
                                            .as_deref()
                                            .or_else(|| sender_sess.as_ref().map(|s| s.run_id.as_str()))
                                        {
                                            let _ = store.mark_agent_session_parent_notified(rid, true);
                                        }
                                    }
                                    message_id = Some(sent.message_id);
                                }
                            }
                        }

                        self.emit_updates(&claims.flow_id, false);
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "reported": true,
                                "finished": true,
                                "auto_advanced": auto_advanced,
                                "dispatched_nodes": dispatched_nodes,
                                "converged_scope_end": converged_scope_end,
                                "wake_reason": wake_reason,
                                "node_key": rep_out.report.node_key,
                                "node_status": rep_out.node_status,
                                "parent_orchestrator": rep_out.report.parent_orchestrator,
                                "parent_run_id": parent_target_id,
                                "message_id": message_id,
                                "output": rep_out.report.output,
                                "summary": rep_out.report.summary,
                                "artifacts": rep_out.report.artifacts,
                                "reported_at": rep_out.report.reported_at,
                                "completion_md_path": rep_out.completion.as_ref().map(|c| &c.completion_md_path),
                                "completion_json_path": rep_out.completion.as_ref().map(|c| &c.completion_json_path),
                                "completion": rep_out.completion,
                                "deliverable_check": rep_out.deliverable_check,
                            }),
                        }
                    }
                    Err(zf_engine::EngineError::CheckFailed { message, .. }) => IpcResponse::Err {
                        code: "CHECK_FAILED".into(),
                        message,
                    },
                    Err(zf_engine::EngineError::Vault(zf_vault::VaultError::TamperDetected {
                        path,
                        expected,
                        actual,
                    })) => IpcResponse::Err {
                        code: "TAMPER_DETECTED".into(),
                        message: format!(
                            "安全告警: `.zeroflow` 受管文件 `{path}` 遭到旁路篡改（预期 {expected}，实际 {actual}）"
                        ),
                    },
                    Err(e) => IpcResponse::Err {
                        code: "NODE_REPORT_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }

            // 5b. 节点主动上报阻断：落盘 blocked 状态与阻断原因，并向直接上级编排发送 node_blocked 通知（禁止误判完成或反复重试）
            IpcCommand::NodeBlock { reason, metadata } => {
                let Some(node_key) = claims.node_key.as_deref() else {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "令牌未绑定 node_key，无法上报节点阻断状态".into(),
                    };
                };
                if node_key == "_orchestrator" {
                    return IpcResponse::Err {
                        code: "BAD_TOKEN".into(),
                        message: "顶层总编排 Agent 无需调用 node.block，请通过 `zf_ask` 向人类汇报或继续管理顶层节点并调用 `zf flow archive` 结束".into(),
                    };
                }
                match self.orchestrator.engine().report_node_block(
                    &claims.flow_id,
                    node_key,
                    &reason,
                    metadata.clone(),
                ) {
                    Ok(block_out) => {
                        let sent = self
                            .orchestrator
                            .notify_parent_node_blocked(
                                &claims.flow_id,
                                node_key,
                                &block_out.block.reason,
                                &block_out.block.source,
                            )
                            .await
                            .ok()
                            .flatten();
                        let parent_run_id = sent.as_ref().map(|s| s.to_run_id.clone());
                        let message_id = sent.as_ref().map(|s| s.message_id.clone());
                        self.emit_updates(&claims.flow_id, false);
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "blocked": true,
                                "node_key": block_out.block.node_key,
                                "parent_orchestrator": block_out.block.parent_orchestrator,
                                "parent_run_id": parent_run_id,
                                "message_id": message_id,
                                "reason": block_out.block.reason,
                                "source": block_out.block.source,
                                "blocked_at": block_out.block.blocked_at,
                                "status": block_out.node.status,
                                "block": block_out.block,
                            }),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "NODE_BLOCK_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }

            IpcCommand::DispatchCancel { target } => {
                // 编排 Agent 自主取消节点时不再向自己回环发送 node_blocked 通知
                match self
                    .orchestrator
                    .interrupt_node_with_options(&claims.flow_id, &target, false)
                    .await
                {
                    Ok(updated) => {
                        if let Ok(Some(sess)) = self
                            .orchestrator
                            .engine()
                            .store()
                            .latest_agent_session_for_node(&claims.flow_id, &target)
                        {
                            let now = chrono::Utc::now().to_rfc3339();
                            let _ = self.orchestrator.engine().store().update_agent_session_status(
                                &sess.run_id,
                                "cancelled",
                                Some("已被编排或人工中止"),
                                Some(&now),
                            );
                        }
                        self.emit_updates(&claims.flow_id, false);
                        self.emit_child_status(
                            claims,
                            &target,
                            format!("节点 `{target}` 已停止"),
                            Some(false),
                        );
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "cancelled": target,
                                "status": updated.status,
                            }),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "CANCEL_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }

            IpcCommand::HookPreTool {
                tool_name,
                arguments_json,
                call_id,
            } => {
                // 先执行引擎 security_floor + 内置规则检查
                let inner_resp = self
                    .inner
                    .handle_with_notifier(
                        claims,
                        IpcCommand::HookPreTool {
                            tool_name: tool_name.clone(),
                            arguments_json: arguments_json.clone(),
                            call_id: call_id.clone(),
                        },
                        None,
                    )
                    .await;
                if let IpcResponse::Ok { ref data } = inner_resp {
                    if data.get("decision").and_then(|v| v.as_str()) != Some("allow") {
                        return inner_resp;
                    }
                }
                // 再同步转发至 ZPF `zeroflow:hook` 插件链（供第三方扩展安全 Hook 实时拦截）
                if let Ok(hook) = self.orchestrator.zpf_host().hook_client() {
                    let hctx = zf_contracts::zeroflow_hook::types::HookContext {
                        flow_id: claims.flow_id.clone(),
                        node_id: claims
                            .node_key
                            .clone()
                            .unwrap_or_else(|| "_orchestrator".into()),
                        step_id: None,
                        agent_id: claims
                            .agent_run_id
                            .clone()
                            .unwrap_or_else(|| format!("{:?}", claims.role)),
                        runtime_id: "hook".into(),
                        workspace_root: self
                            .orchestrator
                            .engine()
                            .workspace_root()
                            .display()
                            .to_string(),
                    };
                    let inv = zf_contracts::zeroflow_hook::types::ToolInvocation {
                        call_id: call_id.unwrap_or_default(),
                        tool_name,
                        arguments_json,
                    };
                    if let Ok(dec) = hook
                        .before_tool(hctx, inv, zpf_sdk::InvokeOpts::default())
                        .await
                    {
                        match dec {
                            zf_contracts::zeroflow_hook::types::HookDecision::Allow => {}
                            zf_contracts::zeroflow_hook::types::HookDecision::Deny(reason) => {
                                return IpcResponse::Ok {
                                    data: serde_json::json!({
                                        "decision": "deny",
                                        "reason": reason,
                                    }),
                                };
                            }
                            zf_contracts::zeroflow_hook::types::HookDecision::RequireApproval(
                                reason,
                            ) => {
                                return IpcResponse::Ok {
                                    data: serde_json::json!({
                                        "decision": "deny",
                                        "reason": format!("该工具调用需要审批：{reason}，请先调用 `zf_permission_request`。"),
                                    }),
                                };
                            }
                            zf_contracts::zeroflow_hook::types::HookDecision::Rewrite(payload) => {
                                return IpcResponse::Ok {
                                    data: serde_json::json!({
                                        "decision": "rewrite",
                                        "payload": payload,
                                    }),
                                };
                            }
                        }
                    }
                }
                IpcResponse::Ok {
                    data: serde_json::json!({ "decision": "allow" }),
                }
            }

            IpcCommand::HookPostTool {
                tool_name,
                call_id,
                is_error,
                output_preview,
                input_preview,
            } => {
                if let Ok(hook) = self.orchestrator.zpf_host().hook_client() {
                    let hctx = zf_contracts::zeroflow_hook::types::HookContext {
                        flow_id: claims.flow_id.clone(),
                        node_id: claims
                            .node_key
                            .clone()
                            .unwrap_or_else(|| "_orchestrator".into()),
                        step_id: None,
                        agent_id: claims
                            .agent_run_id
                            .clone()
                            .unwrap_or_else(|| format!("{:?}", claims.role)),
                        runtime_id: "hook".into(),
                        workspace_root: self
                            .orchestrator
                            .engine()
                            .workspace_root()
                            .display()
                            .to_string(),
                    };
                    let inv = zf_contracts::zeroflow_hook::types::ToolInvocation {
                        call_id: call_id.unwrap_or_default(),
                        tool_name: tool_name.clone(),
                        arguments_json: "{}".into(),
                    };
                    let _ = hook
                        .after_tool(
                            hctx,
                            inv,
                            is_error,
                            output_preview.clone(),
                            zpf_sdk::InvokeOpts::default(),
                        )
                        .await;
                }
                self.inner
                    .handle_with_notifier(
                        claims,
                        IpcCommand::HookPostTool {
                            tool_name,
                            call_id: None,
                            is_error,
                            output_preview,
                            input_preview,
                        },
                        None,
                    )
                    .await
            }

            IpcCommand::WaveContinue {
                scope_node_key,
                focus,
            } => {
                let eff_scope = scope_node_key
                    .as_deref()
                    .or_else(|| claims.orchestrator_scope());
                match self.orchestrator.continue_scope_wave(
                    &claims.flow_id,
                    eff_scope,
                    focus.as_deref(),
                    self.on_delta.clone(),
                ) {
                    Ok(dispatched) => {
                        self.emit_updates(&claims.flow_id, false);
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "continued": true,
                                "scope": eff_scope,
                                "dispatched_nodes": dispatched,
                            }),
                        }
                    }
                    Err(e) => IpcResponse::Err {
                        code: "WAVE_CONTINUE_FAILED".into(),
                        message: e.to_string(),
                    },
                }
            }

            // 6. 其他引擎命令（含阻塞式 Ask / PermissionRequest / ReviewSubmit / review_gate / PlanGate）
            other => {
                let is_approval_event = matches!(
                    &other,
                    IpcCommand::Ask { .. }
                        | IpcCommand::PermissionRequest { .. }
                        | IpcCommand::ReviewSubmit { .. }
                        | IpcCommand::NodeComplete { .. }
                        | IpcCommand::DynamicExpand { .. }
                );
                let is_mutating = matches!(
                    &other,
                    IpcCommand::FlowInit { .. }
                        | IpcCommand::FlowUpdate { .. }
                        | IpcCommand::FlowNote { .. }
                        | IpcCommand::FlowRework { .. }
                        | IpcCommand::FlowArchive { .. }
                        | IpcCommand::ArtifactRegister { .. }
                        | IpcCommand::DynamicSplit { .. }
                        | IpcCommand::DynamicExpand { .. }
                        | IpcCommand::NodeComplete { .. }
                        | IpcCommand::GraphPatch { .. }
                        | IpcCommand::Ask { .. }
                        | IpcCommand::PermissionRequest { .. }
                        | IpcCommand::ReviewSubmit { .. }
                );
                let is_progress_mutation = matches!(
                    &other,
                    IpcCommand::FlowInit { .. }
                        | IpcCommand::FlowRework { .. }
                        | IpcCommand::DynamicSplit { .. }
                        | IpcCommand::DynamicExpand { .. }
                        | IpcCommand::NodeComplete { .. }
                        | IpcCommand::Ask { .. }
                        | IpcCommand::PermissionRequest { .. }
                );
                let is_node_complete_target = match &other {
                    IpcCommand::NodeComplete { target, .. } => Some(target.clone()),
                    _ => None,
                };
                let is_flow_archive = matches!(&other, IpcCommand::FlowArchive { .. });
                // 审批/评审创建后立即推送 UI 弹窗事件，再阻塞等待人类裁决
                let notify_approval = |fid: &str| {
                    self.emit_updates(fid, true);
                };
                let resp = self
                    .inner
                    .handle_with_notifier(claims, other, Some(&notify_approval))
                    .await;
                if let Some(target_key) = is_node_complete_target {
                    if matches!(resp, IpcResponse::Ok { .. })
                        && self
                            .orchestrator
                            .engine()
                            .store()
                            .get_node(&claims.flow_id, &target_key)
                            .is_ok_and(|n| n.status == "completed")
                    {
                        let _ = self
                            .orchestrator
                            .finalize_node_worktree(&claims.flow_id, &target_key)
                            .await;
                    }
                }
                if is_flow_archive && matches!(resp, IpcResponse::Ok { .. }) {
                    self.orchestrator.release_flow_worktrees(&claims.flow_id);
                }
                if is_mutating
                    && matches!(
                        resp,
                        IpcResponse::Ok { .. }
                            | IpcResponse::Approved { .. }
                            | IpcResponse::Suspended { .. }
                    )
                {
                    if is_progress_mutation {
                        if let Some(rid) = claims.agent_run_id.as_deref() {
                            self.orchestrator.reset_finish_nudges(rid);
                        }
                    }
                    self.emit_updates(&claims.flow_id, is_approval_event);
                }
                resp
            }
        }
    }
}

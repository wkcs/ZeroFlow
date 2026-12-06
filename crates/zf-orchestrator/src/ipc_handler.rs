//! 编排监督级本地 IPC 处理器：`OrchestratorIpcHandler`
//! 统一驱动普通节点 Agent 与工作流节点专属编排 Agent，实现：
//! - 派发节点阻塞等待并回传结构化结果（交付件完备性检查 + 选择出口 + 会话句柄）
//! - 节点交付件不齐全时唤醒同一节点 Agent 会话续跑
//! - 流状态初始化、状态更新、节点上报与打包归档事件回调

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use zf_contracts::ipc::{IpcCommand, IpcResponse};
use zf_contracts::model::RunTokenClaims;
use zf_engine::EngineIpcHandler;
use zf_host::IpcCommandHandler;

use crate::orchestrator::{
    AgentDeltaCallback, AgentStreamDelta, FlowUpdatedCallback, OrchestratorService,
};

pub type ApprovalUpdatedCallback = Arc<dyn Fn(String) + Send + Sync>;

pub struct OrchestratorIpcHandler {
    pub inner: EngineIpcHandler,
    pub orchestrator: OrchestratorService,
    pub on_delta: Option<AgentDeltaCallback>,
    pub on_flow_updated: Option<FlowUpdatedCallback>,
    pub on_approval_updated: Option<ApprovalUpdatedCallback>,
    pub node_inactivity_timeout: Duration,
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
            node_inactivity_timeout: Duration::from_secs(600),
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

    pub fn with_node_inactivity_timeout(mut self, timeout: Duration) -> Self {
        self.node_inactivity_timeout = timeout;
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
            IpcCommand::DispatchRun { target, brief } => {
                let resp = self
                    .inner
                    .handle(
                        claims,
                        IpcCommand::DispatchRun {
                            target: target.clone(),
                            brief: brief.clone(),
                        },
                    )
                    .await;
                if !matches!(resp, IpcResponse::Ok { .. }) {
                    return resp;
                }
                self.emit_updates(&claims.flow_id, false);
                let node_rec = match self
                    .orchestrator
                    .engine()
                    .store()
                    .get_node(&claims.flow_id, &target)
                {
                    Ok(n) => n,
                    Err(e) => {
                        return IpcResponse::Err {
                            code: "NOT_FOUND".into(),
                            message: e.to_string(),
                        }
                    }
                };
                let exec_brief = if brief.trim().is_empty() {
                    format!("执行节点 `{target}`")
                } else {
                    brief
                };
                let start_msg = if node_rec.kind == "workflow" {
                    format!("已派发工作流节点 `{target}`，启动子工作流编排 Agent 并等待回报...")
                } else {
                    format!("已派发节点 `{target}`，等待节点 Agent 完成并上报...")
                };
                self.emit_child_status(claims, &target, start_msg, None);

                let res = self
                    .orchestrator
                    .run_dispatched_node_supervised(
                        &claims.flow_id,
                        node_rec,
                        &exec_brief,
                        self.node_inactivity_timeout,
                        self.on_delta.clone(),
                    )
                    .await;
                self.emit_updates(&claims.flow_id, true);
                match res {
                    Ok(sup) => {
                        let done_msg = if sup.deliverable_check.complete {
                            format!(
                                "节点 `{target}` 已回报（status={}, output={}，交付件齐全）",
                                sup.status,
                                sup.reported
                                    .as_ref()
                                    .map(|r| r.output.as_str())
                                    .or(sup.active_output.as_deref())
                                    .unwrap_or("next")
                            )
                        } else {
                            format!(
                                "节点 `{target}` 已返回，但缺失必填交付件：{:?}（需唤醒原 Agent 补齐）",
                                sup.deliverable_check.missing
                            )
                        };
                        self.emit_child_status(claims, &target, done_msg, Some(false));
                        IpcResponse::Ok {
                            data: serde_json::json!({
                                "dispatched": sup.node_key,
                                "node_key": sup.node_key,
                                "parent_orchestrator": sup.parent_orchestrator,
                                "kind": sup.kind,
                                "status": sup.status,
                                "waiting_approval": sup.waiting_approval,
                                "session_id": sup.session_id,
                                "summary": sup.summary,
                                "active_output": sup.active_output,
                                "reported": sup.reported,
                                "deliverable_check": sup.deliverable_check,
                                "available_outputs": sup.available_outputs,
                            }),
                        }
                    }
                    Err(e) => {
                        self.emit_child_status(
                            claims,
                            &target,
                            format!("节点 `{target}` 执行失败：{e}"),
                            Some(true),
                        );
                        IpcResponse::Err {
                            code: "CHILD_RUN_FAILED".into(),
                            message: e.to_string(),
                        }
                    }
                }
            }
            IpcCommand::DispatchResume { target, message } => {
                self.emit_child_status(
                    claims,
                    &target,
                    format!("唤醒同一节点 Agent `{target}` 续跑，等待回报..."),
                    None,
                );
                let res = self
                    .orchestrator
                    .resume_node_supervised(
                        &claims.flow_id,
                        &target,
                        message.as_deref(),
                        self.node_inactivity_timeout,
                        self.on_delta.clone(),
                    )
                    .await;
                self.emit_updates(&claims.flow_id, true);
                match res {
                    Ok(sup) => {
                        self.emit_child_status(
                            claims,
                            &target,
                            format!(
                                "节点 `{target}` 续跑回报（status={}, complete={}）",
                                sup.status, sup.deliverable_check.complete
                            ),
                            Some(false),
                        );
                        IpcResponse::Ok {
                            data: serde_json::to_value(sup).unwrap_or_default(),
                        }
                    }
                    Err(e) => {
                        self.emit_child_status(
                            claims,
                            &target,
                            format!("节点 `{target}` 唤醒续跑失败：{e}"),
                            Some(true),
                        );
                        IpcResponse::Err {
                            code: "RESUME_FAILED".into(),
                            message: e.to_string(),
                        }
                    }
                }
            }
            IpcCommand::NodeSendMessage { target, message } => {
                self.emit_child_status(
                    claims,
                    &target,
                    format!("向节点 `{target}` 发送补充指令，等待响应..."),
                    None,
                );
                let res = self
                    .orchestrator
                    .send_message_to_node_supervised(
                        &claims.flow_id,
                        &target,
                        &message,
                        self.node_inactivity_timeout,
                        self.on_delta.clone(),
                    )
                    .await;
                self.emit_updates(&claims.flow_id, true);
                match res {
                    Ok(sup) => {
                        self.emit_child_status(
                            claims,
                            &target,
                            format!("节点 `{target}` 已处理消息（{}）", sup.status),
                            Some(false),
                        );
                        IpcResponse::Ok {
                            data: serde_json::to_value(sup).unwrap_or_default(),
                        }
                    }
                    Err(e) => {
                        self.emit_child_status(
                            claims,
                            &target,
                            format!("发送消息至 `{target}` 失败：{e}"),
                            Some(true),
                        );
                        IpcResponse::Err {
                            code: "SEND_MESSAGE_FAILED".into(),
                            message: e.to_string(),
                        }
                    }
                }
            }
            IpcCommand::DispatchCancel { target } => {
                match self
                    .orchestrator
                    .interrupt_node(&claims.flow_id, &target)
                    .await
                {
                    Ok(updated) => {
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
                        | IpcCommand::NodeReport { .. }
                        | IpcCommand::DynamicSplit { .. }
                        | IpcCommand::DynamicExpand { .. }
                        | IpcCommand::NodeComplete { .. }
                        | IpcCommand::GraphPatch { .. }
                        | IpcCommand::Ask { .. }
                        | IpcCommand::PermissionRequest { .. }
                        | IpcCommand::ReviewSubmit { .. }
                );
                let resp = self.inner.handle(claims, other).await;
                if is_mutating
                    && matches!(
                        resp,
                        IpcResponse::Ok { .. }
                            | IpcResponse::Approved { .. }
                            | IpcResponse::Suspended { .. }
                    )
                {
                    self.emit_updates(&claims.flow_id, is_approval_event);
                }
                resp
            }
        }
    }
}

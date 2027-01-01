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
use crate::permission_gateway::{
    infer_permission_rank, GatewayPermissionRequest, GatewaySessionKind, PendingPermissionSummary,
    PermissionGatewayOutcome, WorkflowPhysicalLock,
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

    /// 按会话模式（普通对话 / 工作流节点）、工作流 `security_floor` 与节点能力配置构造 `HookContext`。
    fn build_hook_context(
        &self,
        claims: &RunTokenClaims,
        runtime_id: &str,
    ) -> zf_contracts::zeroflow_hook::types::HookContext {
        let node_id = claims
            .node_key
            .clone()
            .unwrap_or_else(|| "_orchestrator".into());
        let agent_id = claims
            .agent_run_id
            .clone()
            .unwrap_or_else(|| format!("{:?}", claims.role));
        let workspace_root = self
            .orchestrator
            .engine()
            .workspace_root()
            .display()
            .to_string();
        let flow_rec = self
            .orchestrator
            .engine()
            .store()
            .get_flow(&claims.flow_id)
            .ok();
        let is_plain_chat = flow_rec
            .as_ref()
            .is_some_and(|f| zf_contracts::dsl::is_plain_chat_workflow_id(&f.workflow_id));
        if is_plain_chat {
            return zf_contracts::zeroflow_hook::types::HookContext {
                flow_id: claims.flow_id.clone(),
                node_id,
                step_id: None,
                agent_id,
                runtime_id: runtime_id.to_string(),
                workspace_root,
                session_kind: zf_contracts::zeroflow_hook::types::SessionKind::PlainChat,
                allow_native_subagent: true,
                readonly_zeroflow: false,
                protect_secrets: false,
                allow_shell: true,
                forbidden_write_paths: Vec::new(),
            };
        }

        // 工作流节点：失败或缺失流定义时回退默认安全底线（fail-closed）
        let floor = flow_rec
            .as_ref()
            .and_then(|f| zf_contracts::dsl::parse_workflow_yaml(&f.workflow_yaml).ok())
            .map(|wf| wf.security_floor)
            .unwrap_or_default();
        let (allow_shell, _caps) = self.inner.resolve_caller_capabilities(claims);
        zf_contracts::zeroflow_hook::types::HookContext {
            flow_id: claims.flow_id.clone(),
            node_id,
            step_id: None,
            agent_id,
            runtime_id: runtime_id.to_string(),
            workspace_root,
            session_kind: zf_contracts::zeroflow_hook::types::SessionKind::WorkflowNode,
            allow_native_subagent: !floor.disallow_native_subagent,
            readonly_zeroflow: true,
            protect_secrets: true,
            allow_shell,
            forbidden_write_paths: floor.forbidden_write_paths,
        }
    }

    /// 统一核心双闸门（`self.inner` `HookPreTool` + `zf.hook.builtin` `before_tool`）严格 fail-closed 安全检查：
    /// - 任一核心闸门不可用、返回 `Err`、拒绝或要求审批均立即短路拒绝；
    /// - 若 `zf.hook.builtin` 返回 `Rewrite(payload)`：仅在 `allow_builtin_rewrite == true` 且为合法 JSON 时，
    ///   将其二次送入 `self.inner` 复核，通过后返回改写载荷；否则按 fail-closed 拒绝。
    async fn run_core_pre_tool_gates(
        &self,
        claims: &RunTokenClaims,
        tool_name: &str,
        arguments_json: &str,
        call_id: Option<&str>,
        runtime_id: &str,
        allow_builtin_rewrite: bool,
    ) -> CorePreToolGateOutcome {
        // 1) 第一道核心闸门：核心引擎 security_floor + 内置规则
        let floor_resp = self
            .inner
            .handle_with_notifier(
                claims,
                IpcCommand::HookPreTool {
                    tool_name: tool_name.to_string(),
                    arguments_json: arguments_json.to_string(),
                    call_id: call_id.map(ToString::to_string),
                },
                None,
            )
            .await;
        match floor_resp {
            IpcResponse::Ok { ref data }
                if data.get("decision").and_then(|v| v.as_str()) == Some("allow") => {}
            IpcResponse::Ok { data } => {
                let reason = data
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("工具调用被核心安全底线拒绝")
                    .to_string();
                return CorePreToolGateOutcome::Deny {
                    code: "TOOL_BLOCKED_BY_SECURITY_FLOOR",
                    reason,
                };
            }
            IpcResponse::Err { message, .. } => {
                return CorePreToolGateOutcome::Deny {
                    code: "TOOL_BLOCKED_BY_SECURITY_FLOOR",
                    reason: message,
                };
            }
            other => {
                return CorePreToolGateOutcome::Deny {
                    code: "TOOL_BLOCKED_BY_SECURITY_FLOOR",
                    reason: format!("安全底线检查返回意外响应: {other:?}"),
                };
            }
        }

        // 2) 第二道核心闸门：核心 `zf.hook.builtin` 插件（严格 fail-closed）
        let hctx = self.build_hook_context(claims, runtime_id);
        let hook = match self.orchestrator.zpf_host().hook_client() {
            Ok(h) => h,
            Err(err) => {
                return CorePreToolGateOutcome::Deny {
                    code: "TOOL_DENIED_BY_HOOK",
                    reason: format!("核心安全 Hook 客户端不可用，已按 fail-closed 拒绝: {err}"),
                };
            }
        };
        let inv = zf_contracts::zeroflow_hook::types::ToolInvocation {
            call_id: call_id.unwrap_or_default().to_string(),
            tool_name: tool_name.to_string(),
            arguments_json: arguments_json.to_string(),
        };
        match hook
            .before_tool(hctx, inv, zpf_sdk::InvokeOpts::default())
            .await
        {
            Ok(zf_contracts::zeroflow_hook::types::HookDecision::Allow) => {
                CorePreToolGateOutcome::Allow {
                    arguments_json: arguments_json.to_string(),
                    rewritten: false,
                }
            }
            Ok(zf_contracts::zeroflow_hook::types::HookDecision::Deny(reason)) => {
                CorePreToolGateOutcome::Deny {
                    code: "TOOL_DENIED_BY_HOOK",
                    reason,
                }
            }
            Ok(zf_contracts::zeroflow_hook::types::HookDecision::RequireApproval(reason)) => {
                CorePreToolGateOutcome::RequireApproval { reason }
            }
            Ok(zf_contracts::zeroflow_hook::types::HookDecision::Rewrite(payload)) => {
                if !allow_builtin_rewrite {
                    return CorePreToolGateOutcome::Deny {
                        code: "TOOL_DENIED_BY_HOOK",
                        reason: "二次核心复检阶段禁止内置 Hook 再次改写参数，已按 fail-closed 拒绝"
                            .into(),
                    };
                }
                if let Err(err) = serde_json::from_str::<serde_json::Value>(&payload) {
                    return CorePreToolGateOutcome::Deny {
                        code: "TOOL_DENIED_BY_HOOK",
                        reason: format!(
                            "内置 Hook 返回的改写参数不是合法 JSON，已按 fail-closed 拒绝: {err}"
                        ),
                    };
                }
                // 校验内置 Hook 改写后的参数仍满足核心 security_floor
                let recheck = self
                    .inner
                    .handle_with_notifier(
                        claims,
                        IpcCommand::HookPreTool {
                            tool_name: tool_name.to_string(),
                            arguments_json: payload.clone(),
                            call_id: call_id.map(ToString::to_string),
                        },
                        None,
                    )
                    .await;
                match recheck {
                    IpcResponse::Ok { ref data }
                        if data.get("decision").and_then(|v| v.as_str()) == Some("allow") =>
                    {
                        CorePreToolGateOutcome::Allow {
                            arguments_json: payload,
                            rewritten: true,
                        }
                    }
                    IpcResponse::Ok { data } => CorePreToolGateOutcome::Deny {
                        code: "TOOL_BLOCKED_BY_SECURITY_FLOOR",
                        reason: data
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("内置 Hook 改写后的参数被核心安全底线拒绝")
                            .to_string(),
                    },
                    IpcResponse::Err { message, .. } => CorePreToolGateOutcome::Deny {
                        code: "TOOL_BLOCKED_BY_SECURITY_FLOOR",
                        reason: message,
                    },
                    other => CorePreToolGateOutcome::Deny {
                        code: "TOOL_BLOCKED_BY_SECURITY_FLOOR",
                        reason: format!("内置 Hook 改写参数安全复核返回意外响应: {other:?}"),
                    },
                }
            }
            Err(err) => CorePreToolGateOutcome::Deny {
                code: "TOOL_DENIED_BY_HOOK",
                reason: format!("内置安全 Hook 执行失败，已按 fail-closed 拒绝: {err}"),
            },
        }
    }

    /// 按会话记录与令牌上下文解析 `PermissionGateway` 所需的会话类型、权限秩、工作区与工作流物理锁。
    fn build_gateway_context(
        &self,
        claims: &RunTokenClaims,
    ) -> (
        String,
        GatewaySessionKind,
        u8,
        bool,
        std::path::PathBuf,
        Option<WorkflowPhysicalLock>,
    ) {
        let node_key = claims
            .node_key
            .clone()
            .unwrap_or_else(|| "_orchestrator".into());
        let engine = self.orchestrator.engine();
        let flow_rec = engine.store().get_flow(&claims.flow_id).ok();
        let is_plain_chat = flow_rec
            .as_ref()
            .is_some_and(|f| zf_contracts::dsl::is_plain_chat_workflow_id(&f.workflow_id));
        let session_kind = if is_plain_chat {
            GatewaySessionKind::PlainChat
        } else {
            GatewaySessionKind::WorkflowNode
        };
        let permission_rank =
            infer_permission_rank(flow_rec.as_ref().and_then(|f| f.permission_mode.as_deref()));
        let is_plan_mode = flow_rec.as_ref().is_some_and(|f| {
            f.interaction_mode.eq_ignore_ascii_case("plan")
                || f.permission_mode
                    .as_deref()
                    .is_some_and(|m| m.trim().eq_ignore_ascii_case("plan"))
        });
        let workspace_root = if !is_plain_chat && node_key != "_orchestrator" {
            engine
                .get_node_worktree_dir(&claims.flow_id, &node_key)
                .unwrap_or_else(|| self.orchestrator.resolve_flow_workdir(&claims.flow_id))
        } else {
            self.orchestrator.resolve_flow_workdir(&claims.flow_id)
        };
        let workflow_lock = if is_plain_chat {
            None
        } else {
            let floor = flow_rec
                .as_ref()
                .and_then(|f| zf_contracts::dsl::parse_workflow_yaml(&f.workflow_yaml).ok())
                .map(|wf| wf.security_floor)
                .unwrap_or_default();
            let (allow_shell, caps) = self.inner.resolve_caller_capabilities(claims);
            let stage_dir = claims
                .node_key
                .as_deref()
                .and_then(|nk| engine.get_node_stage_dir(&claims.flow_id, nk));
            let zf_bin = std::env::var("ZF_BIN")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            Some(WorkflowPhysicalLock {
                readonly_zeroflow: floor.readonly_zeroflow,
                readonly_role: matches!(caps.write_scope, zf_contracts::agent::WriteScope::None),
                protect_secrets: floor.protect_secrets,
                allow_shell,
                shell_mode: Some(caps.shell_mode),
                write_scope: Some(caps.write_scope),
                stage_dir,
                allowed_write_paths: caps.write_paths,
                forbidden_write_paths: floor.forbidden_write_paths,
                disallow_native_subagent: floor.disallow_native_subagent,
                enforce_workspace_bounds: true,
                zf_bin,
            })
        };
        (
            node_key,
            session_kind,
            permission_rank,
            is_plan_mode,
            workspace_root,
            workflow_lock,
        )
    }

    /// 将 `HookPreTool` 中的 `RequireApproval` 真实挂起至三路合一 `PermissionGateway` 等待人工裁决。
    async fn evaluate_hook_approval(
        &self,
        claims: &RunTokenClaims,
        tool_name: &str,
        arguments_json: &str,
        call_id: Option<&str>,
        reason: &str,
    ) -> PermissionGatewayOutcome {
        let (node_key, session_kind, permission_rank, is_plan_mode, workspace_root, workflow_lock) =
            self.build_gateway_context(claims);
        let req = GatewayPermissionRequest::from_hook_pre_tool(
            claims.flow_id.clone(),
            node_key,
            session_kind,
            permission_rank,
            is_plan_mode,
            workspace_root,
            workflow_lock,
            call_id.map(ToString::to_string),
            tool_name,
            arguments_json,
            reason,
        );
        let on_opened = |summary: &PendingPermissionSummary| {
            self.emit_updates(&summary.flow_id, true);
        };
        let outcome = self
            .orchestrator
            .permission_gateway()
            .evaluate_and_wait_with_notifier(req, Some(&on_opened))
            .await;
        self.emit_updates(&claims.flow_id, true);
        outcome
    }

    /// 触发 `tool:after` 并行扩展钩子并将非空告警落盘至工作流审计事件。
    async fn run_tool_after_parallel_hook(
        &self,
        flow_id: &str,
        node_key: &str,
        payload: &serde_json::Value,
    ) {
        let warnings = self
            .orchestrator
            .zpf_host()
            .run_parallel_hook("tool:after", &payload.to_string())
            .await;
        if !warnings.is_empty() {
            let _ = self.orchestrator.engine().vault().append_event_only(
                flow_id,
                "extension_parallel_hook_warning",
                "extension_hook",
                Some(node_key),
                &serde_json::json!({
                    "point": "tool:after",
                    "warnings": warnings,
                }),
            );
        }
    }
}

enum CorePreToolGateOutcome {
    Allow {
        arguments_json: String,
        rewritten: bool,
    },
    Deny {
        code: &'static str,
        reason: String,
    },
    RequireApproval {
        reason: String,
    },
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
                        let pre_flow_status = store
                            .get_flow(&claims.flow_id)
                            .ok()
                            .map(|f| f.status);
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
                        if let Ok(post_flow) = store.get_flow(&claims.flow_id) {
                            if pre_flow_status.as_deref() != Some(post_flow.status.as_str())
                                && matches!(post_flow.status.as_str(), "completed" | "failed")
                            {
                                self.orchestrator
                                    .trigger_flow_terminal_hook(
                                        &claims.flow_id,
                                        &post_flow.status,
                                        Some(&rep_out.report.summary),
                                    )
                                    .await;
                            }
                        }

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

            IpcCommand::PluginToolsList {} => {
                let items: Vec<serde_json::Value> = self
                    .orchestrator
                    .zpf_host()
                    .extension_hub()
                    .list_tools()
                    .into_iter()
                    .map(|t| {
                        let input_schema =
                            serde_json::from_str::<serde_json::Value>(&t.input_schema_json)
                                .ok()
                                .filter(|v| v.is_object())
                                .unwrap_or_else(|| {
                                    serde_json::json!({ "type": "object", "properties": {} })
                                });
                        serde_json::json!({
                            "name": t.qualified_name,
                            "plugin_name": t.plugin_name,
                            "raw_name": t.raw_name,
                            "description": t.description,
                            "input_schema": input_schema,
                        })
                    })
                    .collect();
                IpcResponse::Ok {
                    data: serde_json::json!({ "tools": items }),
                }
            }

            IpcCommand::PluginToolCall {
                tool_name,
                arguments_json,
                call_id,
            } => {
                let zpf_host = self.orchestrator.zpf_host();
                // 1) 校验目标插件工具已注册
                let Some(tool) = zpf_host.extension_hub().get_tool(&tool_name) else {
                    return IpcResponse::Err {
                        code: "PLUGIN_TOOL_NOT_FOUND".into(),
                        message: format!("未找到已注册的插件工具 `{tool_name}`"),
                    };
                };

                // 2) 校验入参为合法 JSON
                if let Err(err) = serde_json::from_str::<serde_json::Value>(&arguments_json) {
                    return IpcResponse::Err {
                        code: "INVALID_ARGUMENTS".into(),
                        message: format!("插件工具 `{tool_name}` 入参不是合法 JSON: {err}"),
                    };
                }
                let mut effective_args = arguments_json;
                let node_key = claims
                    .node_key
                    .clone()
                    .unwrap_or_else(|| "_orchestrator".into());
                let workspace_root = self
                    .orchestrator
                    .engine()
                    .workspace_root()
                    .display()
                    .to_string();
                let mcp_tool_name = format!("mcp__zeroflow-plugins__{}", tool.qualified_name);

                // 3 & 4) 第一、二道核心安全闸门（核心引擎 security_floor + 核心 zf.hook.builtin，严格 fail-closed）
                match self
                    .run_core_pre_tool_gates(
                        claims,
                        &mcp_tool_name,
                        &effective_args,
                        call_id.as_deref(),
                        "plugin-mcp",
                        true,
                    )
                    .await
                {
                    CorePreToolGateOutcome::Allow { arguments_json, .. } => {
                        effective_args = arguments_json;
                    }
                    CorePreToolGateOutcome::Deny { code, reason } => {
                        return IpcResponse::Err {
                            code: code.into(),
                            message: reason,
                        };
                    }
                    CorePreToolGateOutcome::RequireApproval { reason } => {
                        return IpcResponse::Err {
                            code: "TOOL_REQUIRES_APPROVAL".into(),
                            message: format!(
                                "该插件工具调用需要审批：{reason}，请先调用 `zf_permission_request`。"
                            ),
                        };
                    }
                }

                // 5) 第三道安全闸门：扩展插件 `tool:before` 钩子链（若触发 Rewrite，强制全量二次核心双闸门复检）
                let parsed_args = serde_json::from_str::<serde_json::Value>(&effective_args)
                    .unwrap_or_else(|_| serde_json::json!({}));
                let hook_payload = serde_json::json!({
                    "flow_id": claims.flow_id,
                    "node_key": node_key,
                    "tool_name": mcp_tool_name,
                    "qualified_name": tool.qualified_name,
                    "plugin_name": tool.plugin_name,
                    "raw_tool_name": tool.raw_name,
                    "arguments_json": effective_args,
                    "arguments": parsed_args,
                })
                .to_string();
                match zpf_host
                    .run_tool_before_hooks(&hook_payload, &effective_args)
                    .await
                {
                    zf_host::ToolBeforeDecision::Allow => {}
                    zf_host::ToolBeforeDecision::Rewrite(new_args) => {
                        if let Err(err) = serde_json::from_str::<serde_json::Value>(&new_args) {
                            return IpcResponse::Err {
                                code: "TOOL_DENIED_BY_PLUGIN_HOOK".into(),
                                message: format!(
                                    "扩展插件 `tool:before` 改写后的参数不是合法 JSON，已按 fail-closed 拒绝: {err}"
                                ),
                            };
                        }
                        // 对改写后的参数全量复检核心双闸门（self.inner + zf.hook.builtin）
                        match self
                            .run_core_pre_tool_gates(
                                claims,
                                &mcp_tool_name,
                                &new_args,
                                call_id.as_deref(),
                                "plugin-mcp",
                                false,
                            )
                            .await
                        {
                            CorePreToolGateOutcome::Allow { arguments_json, .. } => {
                                effective_args = arguments_json;
                            }
                            CorePreToolGateOutcome::Deny { code, reason } => {
                                return IpcResponse::Err {
                                    code: code.into(),
                                    message: reason,
                                };
                            }
                            CorePreToolGateOutcome::RequireApproval { reason } => {
                                return IpcResponse::Err {
                                    code: "TOOL_REQUIRES_APPROVAL".into(),
                                    message: format!(
                                        "改写后的插件工具调用需要审批：{reason}，请先调用 `zf_permission_request`。"
                                    ),
                                };
                            }
                        }
                    }
                    zf_host::ToolBeforeDecision::RequireApproval(reason) => {
                        return IpcResponse::Err {
                            code: "TOOL_REQUIRES_APPROVAL".into(),
                            message: format!(
                                "插件工具调用需要审批：{reason}，请先调用 `zf_permission_request`。"
                            ),
                        };
                    }
                    zf_host::ToolBeforeDecision::Deny(reason) => {
                        return IpcResponse::Err {
                            code: "TOOL_DENIED_BY_PLUGIN_HOOK".into(),
                            message: reason,
                        };
                    }
                }

                // 6) 实际执行插件自定义工具
                let ctx_json = serde_json::json!({
                    "flow_id": claims.flow_id,
                    "node_key": node_key,
                    "agent_run_id": claims.agent_run_id,
                    "role": format!("{:?}", claims.role),
                    "workspace_root": workspace_root,
                })
                .to_string();
                let exec_res = zpf_host
                    .execute_plugin_tool(&tool.qualified_name, &effective_args, &ctx_json)
                    .await;

                // 7) 事后审计（无论成功失败均触发内置 after_tool 与扩展插件 tool:after）
                let (is_error, output_preview) = match &exec_res {
                    Ok(out) => (false, out.chars().take(2000).collect::<String>()),
                    Err(err) => (true, err.to_string().chars().take(2000).collect::<String>()),
                };
                if let Ok(hook) = zpf_host.hook_client() {
                    let hctx = self.build_hook_context(claims, "plugin-mcp");
                    let inv = zf_contracts::zeroflow_hook::types::ToolInvocation {
                        call_id: call_id.unwrap_or_default(),
                        tool_name: mcp_tool_name.clone(),
                        arguments_json: effective_args,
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
                let after_payload = serde_json::json!({
                    "flow_id": claims.flow_id,
                    "node_key": node_key,
                    "tool_name": mcp_tool_name,
                    "qualified_name": tool.qualified_name,
                    "plugin_name": tool.plugin_name,
                    "raw_tool_name": tool.raw_name,
                    "is_error": is_error,
                    "output_preview": output_preview,
                });
                self.run_tool_after_parallel_hook(&claims.flow_id, &node_key, &after_payload)
                    .await;

                // 8) 汇总返回工具执行结果
                match exec_res {
                    Ok(output) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "tool_name": tool.qualified_name,
                            "plugin_name": tool.plugin_name,
                            "output": output,
                        }),
                    },
                    Err(err) => IpcResponse::Err {
                        code: "PLUGIN_TOOL_EXEC_FAILED".into(),
                        message: err.to_string(),
                    },
                }
            }

            IpcCommand::HookPreTool {
                tool_name,
                arguments_json,
                call_id,
            } => {
                // 1 & 2) 核心双闸门（核心引擎 security_floor + 核心 zf.hook.builtin，严格 fail-closed，拒绝立即短路）
                let (effective_args, was_rewritten) = match self
                    .run_core_pre_tool_gates(
                        claims,
                        &tool_name,
                        &arguments_json,
                        call_id.as_deref(),
                        "hook",
                        true,
                    )
                    .await
                {
                    CorePreToolGateOutcome::Allow {
                        arguments_json,
                        rewritten,
                    } => (arguments_json, rewritten),
                    CorePreToolGateOutcome::Deny { reason, .. } => {
                        return IpcResponse::Ok {
                            data: serde_json::json!({
                                "decision": "deny",
                                "reason": reason,
                            }),
                        };
                    }
                    CorePreToolGateOutcome::RequireApproval { reason } => {
                        match self
                            .evaluate_hook_approval(
                                claims,
                                &tool_name,
                                &arguments_json,
                                call_id.as_deref(),
                                &reason,
                            )
                            .await
                        {
                            PermissionGatewayOutcome::Allow { .. } => (arguments_json, false),
                            PermissionGatewayOutcome::Deny {
                                reason, feedback, ..
                            } => {
                                return IpcResponse::Ok {
                                    data: serde_json::json!({
                                        "decision": "deny",
                                        "reason": feedback.unwrap_or(reason),
                                    }),
                                };
                            }
                            PermissionGatewayOutcome::Cancel { reason, .. } => {
                                return IpcResponse::Ok {
                                    data: serde_json::json!({
                                        "decision": "deny",
                                        "reason": reason,
                                    }),
                                };
                            }
                        }
                    }
                };

                let node_key = claims
                    .node_key
                    .clone()
                    .unwrap_or_else(|| "_orchestrator".into());
                let zpf_host = self.orchestrator.zpf_host();

                // 3) 串联扩展插件 `tool:before` 钩子链（放行后才到达；若触发 Rewrite，强制全量二次核心双闸门复检）
                let parsed_args = serde_json::from_str::<serde_json::Value>(&effective_args)
                    .unwrap_or_else(|_| serde_json::json!({}));
                let ext_payload = serde_json::json!({
                    "flow_id": claims.flow_id,
                    "node_key": node_key,
                    "tool_name": tool_name,
                    "arguments_json": effective_args,
                    "arguments": parsed_args,
                })
                .to_string();
                match zpf_host
                    .run_tool_before_hooks(&ext_payload, &effective_args)
                    .await
                {
                    zf_host::ToolBeforeDecision::Deny(reason) => IpcResponse::Ok {
                        data: serde_json::json!({
                            "decision": "deny",
                            "reason": reason,
                        }),
                    },
                    zf_host::ToolBeforeDecision::RequireApproval(reason) => {
                        match self
                            .evaluate_hook_approval(
                                claims,
                                &tool_name,
                                &effective_args,
                                call_id.as_deref(),
                                &reason,
                            )
                            .await
                        {
                            PermissionGatewayOutcome::Allow { .. } => {
                                if was_rewritten {
                                    IpcResponse::Ok {
                                        data: serde_json::json!({
                                            "decision": "rewrite",
                                            "payload": effective_args,
                                        }),
                                    }
                                } else {
                                    IpcResponse::Ok {
                                        data: serde_json::json!({ "decision": "allow" }),
                                    }
                                }
                            }
                            PermissionGatewayOutcome::Deny {
                                reason, feedback, ..
                            } => IpcResponse::Ok {
                                data: serde_json::json!({
                                    "decision": "deny",
                                    "reason": feedback.unwrap_or(reason),
                                }),
                            },
                            PermissionGatewayOutcome::Cancel { reason, .. } => IpcResponse::Ok {
                                data: serde_json::json!({
                                    "decision": "deny",
                                    "reason": reason,
                                }),
                            },
                        }
                    }
                    zf_host::ToolBeforeDecision::Rewrite(new_args) => {
                        if let Err(err) = serde_json::from_str::<serde_json::Value>(&new_args) {
                            return IpcResponse::Ok {
                                data: serde_json::json!({
                                    "decision": "deny",
                                    "reason": format!("扩展插件 `tool:before` 改写后的参数不是合法 JSON，已按 fail-closed 拒绝: {err}"),
                                }),
                            };
                        }
                        // 全量二次复检核心双闸门（self.inner + zf.hook.builtin）
                        match self
                            .run_core_pre_tool_gates(
                                claims,
                                &tool_name,
                                &new_args,
                                call_id.as_deref(),
                                "hook",
                                false,
                            )
                            .await
                        {
                            CorePreToolGateOutcome::Allow { arguments_json, .. } => {
                                IpcResponse::Ok {
                                    data: serde_json::json!({
                                        "decision": "rewrite",
                                        "payload": arguments_json,
                                    }),
                                }
                            }
                            CorePreToolGateOutcome::Deny { reason, .. } => IpcResponse::Ok {
                                data: serde_json::json!({
                                    "decision": "deny",
                                    "reason": reason,
                                }),
                            },
                            CorePreToolGateOutcome::RequireApproval { reason } => {
                                match self
                                    .evaluate_hook_approval(
                                        claims,
                                        &tool_name,
                                        &new_args,
                                        call_id.as_deref(),
                                        &reason,
                                    )
                                    .await
                                {
                                    PermissionGatewayOutcome::Allow { .. } => IpcResponse::Ok {
                                        data: serde_json::json!({
                                            "decision": "rewrite",
                                            "payload": new_args,
                                        }),
                                    },
                                    PermissionGatewayOutcome::Deny {
                                        reason, feedback, ..
                                    } => IpcResponse::Ok {
                                        data: serde_json::json!({
                                            "decision": "deny",
                                            "reason": feedback.unwrap_or(reason),
                                        }),
                                    },
                                    PermissionGatewayOutcome::Cancel { reason, .. } => {
                                        IpcResponse::Ok {
                                            data: serde_json::json!({
                                                "decision": "deny",
                                                "reason": reason,
                                            }),
                                        }
                                    }
                                }
                            }
                        }
                    }
                    zf_host::ToolBeforeDecision::Allow => {
                        if was_rewritten {
                            IpcResponse::Ok {
                                data: serde_json::json!({
                                    "decision": "rewrite",
                                    "payload": effective_args,
                                }),
                            }
                        } else {
                            IpcResponse::Ok {
                                data: serde_json::json!({ "decision": "allow" }),
                            }
                        }
                    }
                }
            }

            IpcCommand::HookPostTool {
                tool_name,
                call_id,
                is_error,
                output_preview,
                input_preview,
            } => {
                let node_key = claims
                    .node_key
                    .clone()
                    .unwrap_or_else(|| "_orchestrator".into());
                let zpf_host = self.orchestrator.zpf_host();
                if let Ok(hook) = zpf_host.hook_client() {
                    let hctx = self.build_hook_context(claims, "hook");
                    let inv = zf_contracts::zeroflow_hook::types::ToolInvocation {
                        call_id: call_id.clone().unwrap_or_default(),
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
                let after_payload = serde_json::json!({
                    "flow_id": claims.flow_id,
                    "node_key": node_key,
                    "tool_name": tool_name,
                    "call_id": call_id,
                    "is_error": is_error,
                    "output_preview": output_preview,
                    "input_preview": input_preview,
                });
                self.run_tool_after_parallel_hook(&claims.flow_id, &node_key, &after_payload)
                    .await;
                self.inner
                    .handle_with_notifier(
                        claims,
                        IpcCommand::HookPostTool {
                            tool_name,
                            call_id,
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

            // 5c. 三路合一权限申请通道兼容（`zf_permission_request`）：先经 `approval:before` 审查，再汇入 `PermissionGateway`
            IpcCommand::PermissionRequest {
                payload,
                resume_session_id,
            } => {
                let node_key = claims
                    .node_key
                    .clone()
                    .unwrap_or_else(|| "_orchestrator".into());
                let hook_payload = serde_json::json!({
                    "flow_id": claims.flow_id,
                    "node_key": node_key,
                    "approval_kind": "permission",
                    "payload": serde_json::to_value(&payload).unwrap_or_default(),
                })
                .to_string();
                let mut bypass_session_grants = false;
                match self
                    .orchestrator
                    .zpf_host()
                    .run_approval_before_hooks(&hook_payload)
                    .await
                {
                    zf_host::ApprovalBeforeDecision::Deny(reason) => {
                        return IpcResponse::Err {
                            code: "APPROVAL_DENIED_BY_PLUGIN".into(),
                            message: format!("审批请求已被插件钩子拒绝：{reason}"),
                        };
                    }
                    zf_host::ApprovalBeforeDecision::RequireApproval(reason) => {
                        bypass_session_grants = true;
                        let _ = self.orchestrator.engine().vault().append_event_only(
                            &claims.flow_id,
                            "approval_before_hook_require_approval",
                            "extension_hook",
                            claims.node_key.as_deref(),
                            &serde_json::json!({
                                "approval_kind": "permission",
                                "reason": reason,
                            }),
                        );
                    }
                    zf_host::ApprovalBeforeDecision::NoObjection => {}
                }

                if let zf_contracts::model::ApprovalPayload::Permission {
                    title,
                    action,
                    resource,
                    reason,
                } = payload
                {
                    let (
                        gw_node_key,
                        session_kind,
                        permission_rank,
                        is_plan_mode,
                        workspace_root,
                        workflow_lock,
                    ) = self.build_gateway_context(claims);
                    let effective_resume_id = resume_session_id.or_else(|| {
                        claims
                            .agent_run_id
                            .as_deref()
                            .and_then(|rid| {
                                self.orchestrator
                                    .engine()
                                    .store()
                                    .get_agent_session(rid)
                                    .ok()
                            })
                            .and_then(|s| s.vendor_session_id.or(Some(s.run_id)))
                    });
                    let req = GatewayPermissionRequest::from_mcp_permission(
                        claims.flow_id.clone(),
                        gw_node_key.clone(),
                        session_kind,
                        permission_rank,
                        is_plan_mode,
                        workspace_root,
                        workflow_lock,
                        effective_resume_id,
                        title,
                        action,
                        resource,
                        reason,
                        bypass_session_grants,
                    );
                    let on_opened = |summary: &PendingPermissionSummary| {
                        let _ = self.orchestrator.engine().vault().append_event_and_refresh(
                            &summary.flow_id,
                            "approval_requested",
                            "executor",
                            Some(&summary.node_key),
                            &serde_json::json!({
                                "approval_id": summary.approval_id,
                                "kind": zf_contracts::model::ApprovalKind::Permission,
                            }),
                        );
                        self.emit_updates(&summary.flow_id, true);
                    };
                    let outcome = self
                        .orchestrator
                        .permission_gateway()
                        .evaluate_and_wait_with_notifier(req, Some(&on_opened))
                        .await;
                    if let Some(rid) = claims.agent_run_id.as_deref() {
                        self.orchestrator.reset_finish_nudges(rid);
                    }
                    self.emit_updates(&claims.flow_id, true);
                    match outcome {
                        PermissionGatewayOutcome::Allow {
                            approval_id,
                            recorded_grant_key,
                            ..
                        } => IpcResponse::Approved {
                            approval_id: approval_id.unwrap_or_else(|| "session-grant".into()),
                            verdict: if recorded_grant_key.is_some() {
                                zf_contracts::model::ApprovalVerdict::AllowForFlow
                            } else {
                                zf_contracts::model::ApprovalVerdict::AllowOnce
                            },
                            threads: Vec::new(),
                        },
                        PermissionGatewayOutcome::Deny {
                            approval_id,
                            reason,
                            feedback,
                            by_physical_lock,
                            ..
                        } => {
                            if by_physical_lock {
                                IpcResponse::Err {
                                    code: "PERMISSION_DENIED_BY_PHYSICAL_LOCK".into(),
                                    message: reason,
                                }
                            } else {
                                IpcResponse::Approved {
                                    approval_id: approval_id.unwrap_or_default(),
                                    verdict: zf_contracts::model::ApprovalVerdict::Deny {
                                        reason: feedback.unwrap_or(reason),
                                    },
                                    threads: Vec::new(),
                                }
                            }
                        }
                        PermissionGatewayOutcome::Cancel { reason, .. } => IpcResponse::Err {
                            code: "APPROVAL_CANCELLED".into(),
                            message: reason,
                        },
                    }
                } else {
                    let notify_approval = |fid: &str| {
                        self.emit_updates(fid, true);
                    };
                    self.inner
                        .handle_with_notifier(
                            claims,
                            IpcCommand::PermissionRequest {
                                payload,
                                resume_session_id,
                            },
                            Some(&notify_approval),
                        )
                        .await
                }
            }

            // 6. 其他引擎命令（含阻塞式 Ask / ReviewSubmit / review_gate / PlanGate）
            other => {
                // 审批/评审类命令在进入人工审批流前先经扩展插件 `approval:before` 审查（严禁自动批准）
                let approval_hook_info = match &other {
                    IpcCommand::Ask { payload, .. } => {
                        Some(("ask", serde_json::to_value(payload).unwrap_or_default()))
                    }
                    IpcCommand::PermissionRequest { payload, .. } => Some((
                        "permission",
                        serde_json::to_value(payload).unwrap_or_default(),
                    )),
                    IpcCommand::ReviewSubmit {
                        artifact_key,
                        patchset_version,
                        title,
                        wait,
                    } => Some((
                        "review",
                        serde_json::json!({
                            "artifact_key": artifact_key,
                            "patchset_version": patchset_version,
                            "title": title,
                            "wait": wait,
                        }),
                    )),
                    _ => None,
                };
                if let Some((approval_kind, summary_payload)) = approval_hook_info {
                    let node_key = claims
                        .node_key
                        .clone()
                        .unwrap_or_else(|| "_orchestrator".into());
                    let hook_payload = serde_json::json!({
                        "flow_id": claims.flow_id,
                        "node_key": node_key,
                        "approval_kind": approval_kind,
                        "payload": summary_payload,
                    })
                    .to_string();
                    match self
                        .orchestrator
                        .zpf_host()
                        .run_approval_before_hooks(&hook_payload)
                        .await
                    {
                        zf_host::ApprovalBeforeDecision::Deny(reason) => {
                            return IpcResponse::Err {
                                code: "APPROVAL_DENIED_BY_PLUGIN".into(),
                                message: format!("审批请求已被插件钩子拒绝：{reason}"),
                            };
                        }
                        zf_host::ApprovalBeforeDecision::RequireApproval(reason) => {
                            let _ = self.orchestrator.engine().vault().append_event_only(
                                &claims.flow_id,
                                "approval_before_hook_require_approval",
                                "extension_hook",
                                claims.node_key.as_deref(),
                                &serde_json::json!({
                                    "approval_kind": approval_kind,
                                    "reason": reason,
                                }),
                            );
                            // 严禁自动批准：继续进入真实人工审批流
                        }
                        zf_host::ApprovalBeforeDecision::NoObjection => {
                            // 严禁自动批准：继续进入真实人工审批流
                        }
                    }
                }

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
                let pre_flow_status = if is_mutating {
                    self.orchestrator
                        .engine()
                        .store()
                        .get_flow(&claims.flow_id)
                        .ok()
                        .map(|f| f.status)
                } else {
                    None
                };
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
                if is_mutating && matches!(resp, IpcResponse::Ok { .. }) {
                    if let Ok(post_flow) = self
                        .orchestrator
                        .engine()
                        .store()
                        .get_flow(&claims.flow_id)
                    {
                        if pre_flow_status.as_deref() != Some(post_flow.status.as_str())
                            && matches!(post_flow.status.as_str(), "completed" | "failed")
                        {
                            self.orchestrator
                                .trigger_flow_terminal_hook(
                                    &claims.flow_id,
                                    &post_flow.status,
                                    None,
                                )
                                .await;
                        }
                    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use zf_contracts::model::RunRole;
    use zf_contracts::zeroflow_hook::types::SessionKind;
    use zf_engine::WorkflowEngine;
    use zf_host::{RunTokenSigner, ZeroFlowZpfHost};
    use zf_store::Store;

    fn make_claims(flow_id: &str, role: RunRole, node_key: &str) -> RunTokenClaims {
        RunTokenClaims {
            token_id: format!("tok-{flow_id}-{node_key}"),
            role,
            workspace_id: "ws-hook".into(),
            flow_id: flow_id.into(),
            node_key: Some(node_key.into()),
            agent_run_id: Some(format!("run-{flow_id}-{node_key}")),
            parent_run_id: None,
            allowed_artifacts: Vec::new(),
            expires_at: chrono::Utc::now() + chrono::Duration::hours(1),
        }
    }

    #[tokio::test]
    async fn hook_context_dual_mode_enforces_plain_chat_and_workflow_policy() {
        let dir = tempfile::tempdir().unwrap();
        let ws_root = dir.path().join("ws");
        std::fs::create_dir_all(&ws_root).unwrap();
        let runtime_dir = dir.path().join("runtime");
        std::fs::create_dir_all(&runtime_dir).unwrap();
        let tpl_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("ZeroFlow root")
            .to_path_buf();
        let store = Store::open(&dir.path().join("hook_ctx.db")).unwrap();
        let engine =
            WorkflowEngine::new("ws-hook", "HookTest", &ws_root, &tpl_root, store.clone()).unwrap();
        let zpf_host = Arc::new(ZeroFlowZpfHost::boot(&runtime_dir, &ws_root).await.unwrap());
        let orch = OrchestratorService::new(
            engine.clone(),
            zpf_host.clone(),
            RunTokenSigner::random(),
            "ipc://test-hook-ctx",
            "ws-hook",
        );
        let ipc = OrchestratorIpcHandler::new(orch);

        // 1) 普通对话：放行原生 Subagent 与 .zeroflow，但依然拦截原生 Ask
        store
            .insert_flow(&zf_store::FlowRecord {
                flow_id: "f-plain".into(),
                workspace_id: "ws-hook".into(),
                workflow_id: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_ID.into(),
                workflow_name: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_NAME.into(),
                workflow_version: "0.0.1".into(),
                status: "running".into(),
                workflow_yaml: zf_contracts::dsl::PLAIN_CHAT_WORKFLOW_YAML.into(),
                inputs_json: "{}".into(),
                created_at: chrono::Utc::now().to_rfc3339(),
                updated_at: chrono::Utc::now().to_rfc3339(),
                ..zf_store::FlowRecord::default()
            })
            .unwrap();
        let plain_claims = make_claims("f-plain", RunRole::Orchestrator, "_orchestrator");
        let plain_ctx = ipc.build_hook_context(&plain_claims, "claude-code");
        assert_eq!(plain_ctx.session_kind, SessionKind::PlainChat);
        assert!(plain_ctx.allow_native_subagent);
        assert!(!plain_ctx.readonly_zeroflow);
        assert!(!plain_ctx.protect_secrets);
        assert!(plain_ctx.allow_shell);
        assert!(plain_ctx.forbidden_write_paths.is_empty());

        let resp_plain_agent = ipc
            .handle(
                &plain_claims,
                IpcCommand::HookPreTool {
                    tool_name: "Agent".into(),
                    arguments_json: r#"{"prompt":"search"}"#.into(),
                    call_id: Some("c1".into()),
                },
            )
            .await;
        assert!(
            matches!(resp_plain_agent, IpcResponse::Ok { ref data } if data["decision"] == "allow"),
            "PlainChat 应放行原生 Agent，实际: {resp_plain_agent:?}"
        );
        let resp_plain_ask = ipc
            .handle(
                &plain_claims,
                IpcCommand::HookPreTool {
                    tool_name: "AskUserQuestion".into(),
                    arguments_json: r#"{"questions":[]}"#.into(),
                    call_id: Some("c2".into()),
                },
            )
            .await;
        assert!(
            matches!(resp_plain_ask, IpcResponse::Ok { ref data } if data["decision"] == "deny"),
            "PlainChat 仍须拦截原生 Ask，实际: {resp_plain_ask:?}"
        );

        // 2) 工作流默认严格策略：拦截原生 Agent，且 Orchestrator 角色 allow_shell=false
        let wf_strict = "schema: zeroflow/v1\nid: wf-strict\nname: 严格工作流\nversion: 1.0.0\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: dev\n    name: 开发\n    kind: task\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: e1\n    source: start\n    target: dev\n  - id: e2\n    source: dev\n    target: end\n";
        engine
            .start_flow("f-wf-strict", wf_strict, serde_json::json!({}))
            .unwrap();
        let strict_exec = make_claims("f-wf-strict", RunRole::Executor, "dev");
        let strict_ctx = ipc.build_hook_context(&strict_exec, "claude-code");
        assert_eq!(strict_ctx.session_kind, SessionKind::WorkflowNode);
        assert!(!strict_ctx.allow_native_subagent);
        assert!(strict_ctx.readonly_zeroflow);
        assert!(strict_ctx.protect_secrets);
        let strict_orch_ctx = ipc.build_hook_context(
            &make_claims("f-wf-strict", RunRole::Orchestrator, "_orchestrator"),
            "claude-code",
        );
        assert!(!strict_orch_ctx.allow_shell);
        let resp_strict_agent = ipc
            .handle(
                &strict_exec,
                IpcCommand::HookPreTool {
                    tool_name: "Agent".into(),
                    arguments_json: r#"{"prompt":"sub"}"#.into(),
                    call_id: Some("c3".into()),
                },
            )
            .await;
        assert!(
            matches!(resp_strict_agent, IpcResponse::Ok { ref data } if data["decision"] == "deny"),
            "默认工作流应拦截原生 Agent，实际: {resp_strict_agent:?}"
        );

        // 3) 工作流显式放开原生 Subagent 且配置 forbidden_write_paths：放行 Agent，仍拦截 .zeroflow 与禁写目录
        let wf_open = "schema: zeroflow/v1\nid: wf-open\nname: 开放子代理工作流\nversion: 1.0.0\nsecurity_floor:\n  disallow_native_subagent: false\n  forbidden_write_paths:\n    - docs/frozen\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: dev\n    name: 开发\n    kind: task\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: e1\n    source: start\n    target: dev\n  - id: e2\n    source: dev\n    target: end\n";
        engine
            .start_flow("f-wf-open", wf_open, serde_json::json!({}))
            .unwrap();
        let open_exec = make_claims("f-wf-open", RunRole::Executor, "dev");
        let open_ctx = ipc.build_hook_context(&open_exec, "claude-code");
        assert_eq!(open_ctx.session_kind, SessionKind::WorkflowNode);
        assert!(open_ctx.allow_native_subagent);
        assert!(open_ctx.readonly_zeroflow);
        assert!(open_ctx.protect_secrets);
        assert_eq!(open_ctx.forbidden_write_paths, vec!["docs/frozen"]);

        let resp_open_agent = ipc
            .handle(
                &open_exec,
                IpcCommand::HookPreTool {
                    tool_name: "Agent".into(),
                    arguments_json: r#"{"prompt":"sub"}"#.into(),
                    call_id: Some("c4".into()),
                },
            )
            .await;
        assert!(
            matches!(resp_open_agent, IpcResponse::Ok { ref data } if data["decision"] == "allow"),
            "显式放开的工作流应允许原生 Agent，实际: {resp_open_agent:?}"
        );
        for (tool, args) in [
            ("Write", r#"{"path":".zeroflow/state.json","content":"x"}"#),
            ("Write", r#"{"path":"docs/frozen/a.md","content":"x"}"#),
            ("Read", r#"{"file_path":".env"}"#),
        ] {
            let denied = ipc
                .handle(
                    &open_exec,
                    IpcCommand::HookPreTool {
                        tool_name: tool.into(),
                        arguments_json: args.into(),
                        call_id: Some("c5".into()),
                    },
                )
                .await;
            assert!(
                matches!(denied, IpcResponse::Ok { ref data } if data["decision"] == "deny"),
                "显式放开原生 Subagent 后仍须拦截 {tool} {args}，实际: {denied:?}"
            );
        }

        drop(ipc);
        if let Ok(host) = Arc::try_unwrap(zpf_host) {
            host.shutdown().await;
        }
    }

}

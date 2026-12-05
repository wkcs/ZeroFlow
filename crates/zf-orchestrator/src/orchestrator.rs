//! 双核编排协同服务：`OrchestratorService`
//! 整合确定性引擎（`WorkflowEngine`）、ZeroPluginFW 多 Runtime 调度、Hook 守卫、Checker 合规核查、Notifier 通知、看门狗与实时流式协同。

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use serde::Serialize;
use thiserror::Error;
use zf_contracts::agent::parse_agent_markdown;
use zf_contracts::dsl::{
    parse_workflow_yaml, resolve_effective_step_config, ArtifactSpec, EffectiveStepConfig,
    NodeSpec, StepSpec, WorkflowSpec,
};
use zf_contracts::model::{ArtifactType, RunRole, RunTokenClaims, ThreadStatus};
use zf_contracts::zeroflow_checker::checker::{ArtifactKind, CheckRequest, Severity};
use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};
use zf_contracts::zeroflow_notifier::notifier::{Notification, NotifyKind};
use zf_contracts::zeroflow_runtime::types::AgentEvent;
use zf_engine::{render_review_feedback, EngineError, WorkflowEngine};
use zf_host::{RunTokenSigner, ZeroFlowZpfHost};
use zf_store::{NewTranscriptItem, StoreError, TranscriptItemRecord};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::execenv::{prepare_exec_env, ExecEnvError, ExecEnvSpec};
use crate::watchdog::{drain_events_with_watchdog, WatchdogError};

#[derive(Debug, Error)]
pub enum OrchestratorError {
    #[error("引擎错误: {0}")]
    Engine(#[from] EngineError),
    #[error("存储错误: {0}")]
    Store(#[from] StoreError),
    #[error("DSL 错误: {0}")]
    Dsl(#[from] zf_contracts::dsl::DslError),
    #[error("环境装配错误: {0}")]
    ExecEnv(#[from] ExecEnvError),
    #[error("看门狗错误: {0}")]
    Watchdog(#[from] WatchdogError),
    #[error("运行时或宿主错误: {0}")]
    Runtime(String),
    #[error("守卫拦截: {0}")]
    GuardBlocked(String),
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub session_id: Option<String>,
    pub final_summary: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentStreamDelta {
    pub flow_id: String,
    pub node_key: String,
    pub step_key: Option<String>,
    pub role: String,
    pub runtime_id: String,
    pub content: String,
}

pub type AgentDeltaCallback = Arc<dyn Fn(AgentStreamDelta) + Send + Sync>;

struct ExecutionTarget<'a> {
    flow_id: &'a str,
    node_key: &'a str,
    step_key: Option<&'a str>,
    attempt: u32,
    rework_count: u32,
    eff: EffectiveStepConfig,
    prompt: String,
    depends_on: Vec<String>,
    required_artifacts: Vec<ArtifactSpec>,
    resume_session_id: Option<String>,
    semantic_inactivity_timeout: Duration,
}

#[derive(Clone)]
pub struct OrchestratorService {
    engine: WorkflowEngine,
    zpf_host: Arc<ZeroFlowZpfHost>,
    signer: RunTokenSigner,
    socket_endpoint: String,
    workspace_id: String,
}

impl OrchestratorService {
    pub fn new(
        engine: WorkflowEngine,
        zpf_host: Arc<ZeroFlowZpfHost>,
        signer: RunTokenSigner,
        socket_endpoint: impl Into<String>,
        workspace_id: impl Into<String>,
    ) -> Self {
        Self {
            engine,
            zpf_host,
            signer,
            socket_endpoint: socket_endpoint.into(),
            workspace_id: workspace_id.into(),
        }
    }

    pub fn engine(&self) -> &WorkflowEngine {
        &self.engine
    }

    /// 人类与总编排 Agent 对话主通道：支持状态汇总与直接指令（推进/派发、返工、恢复）。
    pub async fn chat_with_orchestrator(
        &self,
        flow_id: &str,
        user_message: &str,
    ) -> Result<TranscriptItemRecord, OrchestratorError> {
        let store = self.engine.store();
        let flow = store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let orch_rt = wf
            .orchestrator
            .runtime
            .clone()
            .unwrap_or_else(|| "claude-code".into());
        let orch_model = wf.orchestrator.model.clone();

        store.append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            step_key: None,
            attempt: 1,
            role: "human",
            runtime_id: Some(&orch_rt),
            model_id: orch_model.as_deref(),
            content: user_message,
            metadata: serde_json::json!({}),
        })?;

        let msg_lower = user_message.to_ascii_lowercase();
        let nodes = store.list_nodes(flow_id)?;
        let ready_nodes: Vec<_> = nodes
            .iter()
            .filter(|n| n.status == "ready" || n.status == "reworking")
            .collect();
        let pending_aprs: Vec<String> = store
            .list_approvals(flow_id)?
            .into_iter()
            .filter(|a| format!("{:?}", a.status) == "Pending")
            .map(|a| a.approval_id)
            .collect();

        let reply_text = if user_message.contains("恢复") || msg_lower.contains("recover") {
            let plan = self.engine.recover_flow(flow_id)?;
            format!(
                "已执行断点恢复扫描（`{}`）：\n- 中断 Step：{:?}\n- 待审批项：{:?}\n- 恢复文档：`{}`",
                flow_id,
                plan.interrupted_steps,
                plan.pending_approvals,
                plan.resume_markdown_path.display()
            )
        } else if user_message.contains("返工") || msg_lower.contains("rework") {
            let target = nodes
                .iter()
                .find(|n| user_message.contains(&n.node_key) || user_message.contains(&n.node_id))
                .map(|n| n.node_key.clone());
            if let Some(tkey) = target {
                match self
                    .engine
                    .trigger_rework(flow_id, &tkey, user_message.trim(), 5)
                {
                    Ok(updated) => format!(
                        "已触发节点 `{}` 定向返工（第 {} 次），状态重置为 `{}`。",
                        updated.node_key, updated.rework_count, updated.status
                    ),
                    Err(e) => format!("触发返工失败：{e}"),
                }
            } else {
                "请在返工指令中指定目标节点 Key（例如：`让 clarify 返工：补充非功能指标`）。".into()
            }
        } else if user_message.contains("推进")
            || user_message.contains("派发")
            || user_message.contains("执行")
            || msg_lower.contains("dispatch")
            || msg_lower.contains("run")
        {
            if let Some(dyn_node) = ready_nodes.iter().find(|n| n.mode == "dynamic_dag") {
                match self.engine.expand_dynamic_node(flow_id, &dyn_node.node_key) {
                    Ok(exp) => format!(
                        "已触发动态节点 `{}` 展开，当前状态：`{}`。",
                        exp.node_key, exp.status
                    ),
                    Err(e) => format!("展开动态节点 `{}` 失败：{e}", dyn_node.node_key),
                }
            } else if let Some(target_node) = ready_nodes.first() {
                match self
                    .execute_node_with_runtime(
                        flow_id,
                        &target_node.node_key,
                        user_message,
                        None,
                        Duration::from_secs(300),
                    )
                    .await
                {
                    Ok(out) => format!(
                        "已完成节点 `{}` 派发与执行（session=`{}`）。{}",
                        target_node.node_key,
                        out.session_id.as_deref().unwrap_or("-"),
                        out.final_summary.unwrap_or_default()
                    ),
                    Err(e) => format!(
                        "派发节点 `{}` 执行未完成：{e}。\n提示：若本机未登录对应外部 CLI，可在工作台工具栏切换 Runtime 为内置 `zero` 进行仿真。",
                        target_node.node_key
                    ),
                }
            } else if !pending_aprs.is_empty() {
                format!(
                    "当前无就绪节点，工作流正等待人类处理 {} 个审批项（{:?}）。",
                    pending_aprs.len(),
                    pending_aprs
                )
            } else {
                format!("当前没有就绪待执行节点（工作流状态：`{}`）。", flow.status)
            }
        } else if user_message.contains("状态") || msg_lower.contains("status") {
            let ready_keys: Vec<&str> = ready_nodes.iter().map(|n| n.node_key.as_str()).collect();
            let rework_total: u32 = nodes.iter().map(|n| n.rework_count).sum();
            format!(
                "工作流 `{}` ({}) 当前状态：`{}`；就绪/返工待派发节点：{:?}；待人类审批：{:?}；累计返工次数：{}。",
                flow.workflow_name, flow_id, flow.status, ready_keys, pending_aprs, rework_total
            )
        } else if !pending_aprs.is_empty() {
            format!(
                "当前工作流存在 {} 个待审批项（{:?}），请先在审批面板处理后我再继续推进下游节点。",
                pending_aprs.len(),
                pending_aprs
            )
        } else if !ready_nodes.is_empty() {
            let ready_keys: Vec<&str> = ready_nodes.iter().map(|n| n.node_key.as_str()).collect();
            format!(
                "已收到指令「{}」。当前就绪节点为 `{}`，发送“推进”即可自动派发执行。",
                user_message.trim(),
                ready_keys.join("`, `")
            )
        } else {
            format!(
                "已记录指令「{}」，当前工作流状态为 `{}`。",
                user_message.trim(),
                flow.status
            )
        };

        let assistant_rec = store.append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
            step_key: None,
            attempt: 1,
            role: "assistant",
            runtime_id: Some(&orch_rt),
            model_id: orch_model.as_deref(),
            content: &reply_text,
            metadata: serde_json::json!({
                "ready_nodes": ready_nodes.iter().map(|n| &n.node_key).collect::<Vec<_>>(),
            }),
        })?;
        Ok(assistant_rec)
    }

    pub async fn execute_node_with_runtime(
        &self,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
    ) -> Result<RunOutcome, OrchestratorError> {
        self.execute_node_with_runtime_streaming(
            flow_id,
            node_key,
            brief,
            runtime_override,
            semantic_inactivity_timeout,
            None,
        )
        .await
    }

    /// 自主派发节点并支持实时增量事件回调（供 Tauri UI 推送 120Hz 流）。
    pub async fn execute_node_with_runtime_streaming(
        &self,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let flow = self.engine.store().get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let node_before = self.engine.store().get_node(flow_id, node_key)?;

        if node_before.mode == "dynamic_dag" {
            let expanded = self.engine.expand_dynamic_node(flow_id, node_key)?;
            if expanded.status == "waiting_plan_approval" {
                self.broadcast_notification(
                    NotifyKind::ApprovalRequested,
                    flow_id,
                    format!("Plan 展开待审批 ({node_key})"),
                    "动态任务拆分计划等待人类在审批中心确认",
                    None,
                )
                .await;
            }
            return Ok(RunOutcome {
                session_id: None,
                final_summary: Some(format!("dynamic_dag 状态已更新为 `{}`", expanded.status)),
                input_tokens: 0,
                output_tokens: 0,
            });
        }

        let nspec = resolve_node_spec(&wf, &node_before)?;
        let node_rec = self.engine.dispatch_node(flow_id, node_key)?;
        let agent_path = node_rec
            .agent_id
            .as_deref()
            .or(nspec.agent.as_deref());
        let agent_def = agent_path.and_then(|rel| {
            let p = self.engine.template_root().join(rel);
            std::fs::read_to_string(p)
                .ok()
                .and_then(|raw| parse_agent_markdown(&raw).ok())
        });
        let mut eff =
            resolve_effective_step_config(&wf, nspec, None, agent_def.as_ref().map(|a| &a.manifest));
        if let Some(a) = &node_rec.agent_id {
            eff.agent = Some(a.clone());
        }
        if let Some(rt) = &node_rec.runtime_id {
            eff.runtime = rt.clone();
        }
        if let Some(m) = &node_rec.model_id {
            eff.model = Some(m.clone());
        }
        if let Some(rt) = runtime_override {
            eff.runtime = rt.to_string();
        }

        let required_artifacts = if node_before.mode == "dynamic_subtask" {
            nspec
                .item_template
                .as_ref()
                .map(|t| t.artifacts.clone())
                .unwrap_or_default()
        } else {
            nspec.artifacts.clone()
        };

        let outcome = self
            .run_runtime_target(
                ExecutionTarget {
                    flow_id,
                    node_key,
                    step_key: None,
                    attempt: node_rec.attempts,
                    rework_count: node_rec.rework_count,
                    eff,
                    prompt: brief.to_string(),
                    depends_on: node_rec.depends_on.clone(),
                    required_artifacts: required_artifacts.clone(),
                    resume_session_id: None,
                    semantic_inactivity_timeout,
                },
                on_delta,
            )
            .await?;

        self.run_checkers_for_target(flow_id, node_key, None, &required_artifacts)
            .await?;

        let has_open_apr = self
            .engine
            .store()
            .list_approvals(flow_id)?
            .iter()
            .any(|a| a.node_key == node_key && format!("{:?}", a.status) == "Pending");
        if !has_open_apr {
            let updated_node = self.engine.complete_node(flow_id, node_key)?;
            self.notify_after_node_transition(flow_id, &updated_node.status, &updated_node.node_key)
                .await;
        } else {
            self.broadcast_notification(
                NotifyKind::ApprovalRequested,
                flow_id,
                format!("节点 `{node_key}` 等待审批"),
                "存在未处理的 AI 提问或权限申请",
                None,
            )
            .await;
        }

        Ok(outcome)
    }

    pub async fn execute_step_with_runtime(
        &self,
        flow_id: &str,
        step_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
    ) -> Result<RunOutcome, OrchestratorError> {
        self.execute_step_with_runtime_streaming(
            flow_id,
            step_key,
            brief,
            runtime_override,
            semantic_inactivity_timeout,
            None,
        )
        .await
    }

    /// 自主派发单个最小编排单元 Step（支持标准节点子 Step 与动态子任务内 Step）。
    pub async fn execute_step_with_runtime_streaming(
        &self,
        flow_id: &str,
        step_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let flow = self.engine.store().get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let step_before = self.engine.store().get_step(flow_id, step_key)?;
        let node_rec = self.engine.store().get_node(flow_id, &step_before.node_key)?;
        let nspec = resolve_node_spec(&wf, &node_rec)?;
        let step_spec = resolve_step_spec(nspec, &step_before.step_id, node_rec.mode == "dynamic_subtask")?;

        let step_rec = self.engine.dispatch_step(flow_id, step_key)?;
        let agent_path = step_rec
            .agent_id
            .as_deref()
            .or(step_spec.agent.as_deref())
            .or(nspec.agent.as_deref());
        let agent_def = agent_path.and_then(|rel| {
            let p = self.engine.template_root().join(rel);
            std::fs::read_to_string(p)
                .ok()
                .and_then(|raw| parse_agent_markdown(&raw).ok())
        });
        let mut eff = resolve_effective_step_config(
            &wf,
            nspec,
            Some(step_spec),
            agent_def.as_ref().map(|a| &a.manifest),
        );
        if let Some(a) = &step_rec.agent_id {
            eff.agent = Some(a.clone());
        }
        if let Some(rt) = &step_rec.runtime_id {
            eff.runtime = rt.clone();
        }
        if let Some(m) = &step_rec.model_id {
            eff.model = Some(m.clone());
        }
        if let Some(rt) = runtime_override {
            eff.runtime = rt.to_string();
        }

        let outcome = self
            .run_runtime_target(
                ExecutionTarget {
                    flow_id,
                    node_key: &step_rec.node_key,
                    step_key: Some(step_key),
                    attempt: step_rec.attempts,
                    rework_count: step_rec.rework_count,
                    eff,
                    prompt: brief.to_string(),
                    depends_on: node_rec.depends_on.clone(),
                    required_artifacts: step_spec.artifacts.clone(),
                    resume_session_id: step_rec.resume_session_id.clone(),
                    semantic_inactivity_timeout,
                },
                on_delta,
            )
            .await?;

        self.run_checkers_for_target(
            flow_id,
            &step_rec.node_key,
            Some(step_key),
            &step_spec.artifacts,
        )
        .await?;

        let has_open_apr = self
            .engine
            .store()
            .list_approvals(flow_id)?
            .iter()
            .any(|a| {
                (a.step_key.as_deref() == Some(step_key) || a.node_key == step_rec.node_key)
                    && format!("{:?}", a.status) == "Pending"
            });
        if !has_open_apr {
            self.engine.complete_step(flow_id, step_key)?;
            let updated_node = self.engine.store().get_node(flow_id, &step_rec.node_key)?;
            self.notify_after_node_transition(flow_id, &updated_node.status, &updated_node.node_key)
                .await;
        }

        Ok(outcome)
    }

    async fn run_runtime_target(
        &self,
        target: ExecutionTarget<'_>,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let store = self.engine.store();
        let allowed_arts: Vec<String> = target
            .required_artifacts
            .iter()
            .map(|a| a.name.clone())
            .collect();
        let token = self
            .signer
            .sign(&RunTokenClaims {
                token_id: format!("tok-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                role: RunRole::Executor,
                workspace_id: self.workspace_id.clone(),
                flow_id: target.flow_id.to_string(),
                node_key: Some(target.node_key.to_string()),
                step_key: target.step_key.map(ToString::to_string),
                allowed_artifacts: allowed_arts,
                expires_at: Utc::now() + chrono::Duration::hours(2),
            })
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;

        let upstream_hints: Vec<String> = store
            .list_artifact_versions(target.flow_id)?
            .into_iter()
            .filter(|a| target.depends_on.iter().any(|d| d == &a.node_key))
            .map(|a| format!("{}@v{} ({})", a.artifact_key, a.version, a.relative_path))
            .collect();

        let rework_ctx = build_rework_context(
            store,
            target.flow_id,
            target.node_key,
            target.step_key,
            target.rework_count,
        )?;

        let prepared = prepare_exec_env(ExecEnvSpec {
            workspace_root: self.engine.workspace_root(),
            templates_and_builtins_root: self.engine.template_root(),
            socket_endpoint: &self.socket_endpoint,
            run_token: &token,
            flow_id: target.flow_id,
            node_key: target.node_key,
            step_key: target.step_key,
            eff: &target.eff,
            prompt: target.prompt,
            upstream_recall_hints: &upstream_hints,
            rework_context: rework_ctx.as_deref(),
            resume_session_id: target.resume_session_id,
            timeout_ms: 1_800_000,
            semantic_inactivity_ms: target.semantic_inactivity_timeout.as_millis() as u64,
        })?;

        let adapter = self
            .zpf_host
            .runtime_adapter(&target.eff.runtime)
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        let hook = self
            .zpf_host
            .hook_client()
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;

        let session = match adapter
            .execute(prepared.request.clone(), InvokeOpts::default())
            .await
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?
        {
            WitResult::Ok(s) => s,
            WitResult::Err(err) => return Err(OrchestratorError::Runtime(err)),
        };

        let rx = session
            .events(InvokeOpts::default())
            .await
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;

        let mut outcome = RunOutcome {
            session_id: None,
            final_summary: None,
            input_tokens: 0,
            output_tokens: 0,
        };
        let mut recorded_events: Vec<(String, String)> = Vec::new();
        let mut tool_calls_to_audit: Vec<(String, String)> = Vec::new();

        let flow_id_owned = target.flow_id.to_string();
        let node_key_owned = target.node_key.to_string();
        let step_key_owned = target.step_key.map(ToString::to_string);
        let runtime_id_owned = target.eff.runtime.clone();

        let emit_delta = |role: &str, content: String| {
            if let Some(cb) = &on_delta {
                cb(AgentStreamDelta {
                    flow_id: flow_id_owned.clone(),
                    node_key: node_key_owned.clone(),
                    step_key: step_key_owned.clone(),
                    role: role.to_string(),
                    runtime_id: runtime_id_owned.clone(),
                    content,
                });
            }
        };

        drain_events_with_watchdog(
            &session,
            rx,
            target.semantic_inactivity_timeout,
            Duration::from_secs(1800),
            |ev| match ev {
                AgentEvent::SessionBound(sid) => outcome.session_id = Some(sid.clone()),
                AgentEvent::ThinkingDelta(t) => {
                    emit_delta("thinking", t.clone());
                    recorded_events.push(("thinking".into(), t.clone()));
                }
                AgentEvent::TextDelta(t) => {
                    emit_delta("assistant", t.clone());
                    recorded_events.push(("assistant".into(), t.clone()));
                }
                AgentEvent::ToolStarted((cid, spec)) => {
                    let msg = format!("{cid}: {spec}");
                    emit_delta("tool_call", msg.clone());
                    recorded_events.push(("tool_call".into(), msg));
                    tool_calls_to_audit.push((cid.clone(), spec.clone()));
                }
                AgentEvent::ToolFinished((cid, is_err, out)) => {
                    let msg = format!("{cid} (err={is_err}): {out}");
                    emit_delta("tool_result", msg.clone());
                    recorded_events.push(("tool_result".into(), msg));
                }
                AgentEvent::Usage(u) => {
                    outcome.input_tokens += u.input_tokens;
                    outcome.output_tokens += u.output_tokens;
                }
                AgentEvent::Warning(w) => {
                    let msg = format!("[WARN] {w}");
                    emit_delta("system", msg.clone());
                    recorded_events.push(("system".into(), msg));
                }
                AgentEvent::Completed(sum) => {
                    outcome.final_summary = sum.clone();
                }
                AgentEvent::Failed(f) => {
                    let msg = format!("[FAILED] {f}");
                    emit_delta("system", msg.clone());
                    recorded_events.push(("system".into(), msg));
                }
                _ => {}
            },
        )
        .await?;

        let hctx = HookContext {
            flow_id: target.flow_id.to_string(),
            node_id: target.node_key.to_string(),
            step_id: target.step_key.map(ToString::to_string),
            agent_id: target.eff.agent.clone().unwrap_or_else(|| "executor".into()),
            runtime_id: target.eff.runtime.clone(),
            workspace_root: self.engine.workspace_root().display().to_string(),
        };

        for (cid, spec) in tool_calls_to_audit {
            let (tname, args) = spec.split_once(':').unwrap_or((&spec, "{}"));
            let decision = hook
                .before_tool(
                    hctx.clone(),
                    ToolInvocation {
                        call_id: cid,
                        tool_name: tname.to_string(),
                        arguments_json: args.to_string(),
                    },
                    InvokeOpts::default(),
                )
                .await
                .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
            if let HookDecision::Deny(reason) = decision {
                return Err(OrchestratorError::GuardBlocked(reason));
            }
        }

        // 持久化全部 subagent 只读对话与工具事件供桌面 UI 观测
        for (role, content) in recorded_events {
            store.append_transcript_item(&NewTranscriptItem {
                flow_id: target.flow_id,
                channel: "subagent",
                node_key: Some(target.node_key),
                step_key: target.step_key,
                attempt: target.attempt,
                role: &role,
                runtime_id: Some(&target.eff.runtime),
                model_id: target.eff.model.as_deref(),
                content: &content,
                metadata: serde_json::json!({ "session_id": outcome.session_id }),
            })?;
        }

        // 退出前守卫 (`before_stop`)：核查是否仍缺失必填交付件且无挂起审批单
        let registered: Vec<_> = store
            .list_artifact_versions(target.flow_id)?
            .into_iter()
            .map(|a| a.artifact_key)
            .collect();
        let prefix = target.step_key.unwrap_or(target.node_key);
        let pending_arts: Vec<String> = target
            .required_artifacts
            .iter()
            .filter(|a| a.required)
            .map(|a| format!("{prefix}.{}", a.name))
            .filter(|k| !registered.contains(k))
            .collect();
        let has_open_apr = store.list_approvals(target.flow_id)?.iter().any(|a| {
            a.node_key == target.node_key && format!("{:?}", a.status) == "Pending"
        });

        let stop_dec = hook
            .before_stop(hctx, pending_arts, has_open_apr, InvokeOpts::default())
            .await
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        if let HookDecision::Deny(reason) = stop_dec {
            return Err(OrchestratorError::GuardBlocked(reason));
        }

        Ok(outcome)
    }

    async fn run_checkers_for_target(
        &self,
        flow_id: &str,
        node_key: &str,
        step_key: Option<&str>,
        artifact_specs: &[ArtifactSpec],
    ) -> Result<(), OrchestratorError> {
        let Ok(checkers) = self.zpf_host.checker_clients() else {
            return Ok(());
        };
        if checkers.is_empty() {
            return Ok(());
        }
        let store = self.engine.store();
        let prefix = step_key.unwrap_or(node_key);
        let flow_dir = self.engine.vault().flow_dir(flow_id);

        for spec in artifact_specs {
            let key = format!("{prefix}.{}", spec.name);
            let Some(ver) = store.latest_artifact_version(flow_id, &key)? else {
                continue;
            };
            let (kind, payload_name) = match ver.artifact_type {
                ArtifactType::Markdown => (ArtifactKind::Markdown, "payload.md"),
                ArtifactType::Code => (ArtifactKind::Code, "payload.patch"),
                ArtifactType::Binary => (ArtifactKind::Binary, "payload.bin"),
            };
            let versioned_file = flow_dir
                .join(".versions")
                .join(&ver.artifact_key)
                .join(format!("v{}", ver.version))
                .join(payload_name);
            let tpl_path = spec
                .template
                .as_ref()
                .map(|t| self.engine.template_root().join(t).display().to_string());

            for checker in &checkers {
                let res = checker
                    .verify(
                        CheckRequest {
                            flow_id: flow_id.to_string(),
                            node_id: node_key.to_string(),
                            artifact_name: spec.name.clone(),
                            kind,
                            file_path: versioned_file.display().to_string(),
                            template_path: tpl_path.clone(),
                            config_json: "{}".into(),
                        },
                        InvokeOpts::default(),
                    )
                    .await
                    .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
                match res {
                    WitResult::Ok(cr) if !cr.passed => {
                        let errs: Vec<String> = cr
                            .findings
                            .into_iter()
                            .filter(|f| f.severity == Severity::Error)
                            .map(|f| f.message)
                            .collect();
                        return Err(OrchestratorError::GuardBlocked(format!(
                            "交付件 `{key}` 未通过合规检查: {}",
                            errs.join("; ")
                        )));
                    }
                    WitResult::Err(err) => {
                        return Err(OrchestratorError::Runtime(format!(
                            "Checker 检查异常: {err}"
                        )));
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    async fn notify_after_node_transition(&self, flow_id: &str, node_status: &str, node_key: &str) {
        if node_status == "waiting_review" {
            self.broadcast_notification(
                NotifyKind::ReviewRequested,
                flow_id,
                format!("交付件待审阅 ({node_key})"),
                "产物已通过校验，请前往审批中心进行 Gerrit 差异评审",
                None,
            )
            .await;
            return;
        }
        if let Ok(flow) = self.engine.store().get_flow(flow_id) {
            if flow.status == "completed" {
                self.broadcast_notification(
                    NotifyKind::FlowCompleted,
                    flow_id,
                    format!("工作流已完成: {}", flow.workflow_name),
                    "所有节点及交付件已核查通过并完结",
                    None,
                )
                .await;
            }
        }
    }

    async fn broadcast_notification(
        &self,
        kind: NotifyKind,
        flow_id: &str,
        title: String,
        summary: &str,
        action_id: Option<String>,
    ) {
        let Ok(clients) = self.zpf_host.notifier_clients() else {
            return;
        };
        let msg = Notification {
            kind,
            flow_id: flow_id.to_string(),
            workspace_name: self.workspace_id.clone(),
            title,
            summary: summary.to_string(),
            action_id,
        };
        for client in clients {
            let _ = client.send(msg.clone(), InvokeOpts::default()).await;
        }
    }
}

fn resolve_node_spec<'a>(
    wf: &'a WorkflowSpec,
    node_rec: &zf_store::NodeRecord,
) -> Result<&'a NodeSpec, OrchestratorError> {
    let lookup_id = node_rec
        .parent_node_key
        .as_deref()
        .unwrap_or(&node_rec.node_key);
    wf.nodes
        .iter()
        .find(|n| n.id == lookup_id)
        .ok_or_else(|| OrchestratorError::Runtime(format!("未知节点 `{}`", node_rec.node_key)))
}

fn resolve_step_spec<'a>(
    nspec: &'a NodeSpec,
    step_id: &str,
    is_dynamic_subtask: bool,
) -> Result<&'a StepSpec, OrchestratorError> {
    let steps = if is_dynamic_subtask {
        nspec
            .item_template
            .as_ref()
            .map(|t| t.steps.as_slice())
            .unwrap_or(&[])
    } else {
        nspec.steps.as_slice()
    };
    steps
        .iter()
        .find(|s| s.id == step_id)
        .ok_or_else(|| OrchestratorError::Runtime(format!("节点 `{}` 中未找到 Step `{step_id}`", nspec.id)))
}

fn build_rework_context(
    store: &zf_store::Store,
    flow_id: &str,
    node_key: &str,
    step_key: Option<&str>,
    rework_count: u32,
) -> Result<Option<String>, StoreError> {
    let node_prefix = format!("{node_key}.");
    let step_prefix = step_key.map(|s| format!("{s}."));
    let open_threads: Vec<_> = store
        .list_review_threads(flow_id, None)?
        .into_iter()
        .filter(|t| {
            t.status == ThreadStatus::Open
                && (t.artifact_key.starts_with(&node_prefix)
                    || step_prefix
                        .as_deref()
                        .is_some_and(|sp| t.artifact_key.starts_with(sp)))
        })
        .collect();

    if open_threads.is_empty() && rework_count == 0 {
        return Ok(None);
    }

    let mut sections = Vec::new();
    if rework_count > 0 {
        sections.push(format!(
            "注意：目标 `{}` 当前处于第 {} 次定向返工，请务必修复以下问题后重新登记新版本交付件。",
            step_key.unwrap_or(node_key),
            rework_count
        ));
    }
    if !open_threads.is_empty() {
        let art_key = open_threads[0].artifact_key.clone();
        let ver = open_threads[0].patchset_version;
        sections.push(render_review_feedback(
            "active-open-threads",
            &art_key,
            ver,
            "请逐条处理以下尚未关闭（Open）的 Gerrit 行级评审批注",
            &open_threads,
        ));
    }
    Ok(Some(sections.join("\n\n")))
}

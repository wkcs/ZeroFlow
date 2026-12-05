//! 双核编排协同服务：`OrchestratorService`
//! 整合确定性引擎（`WorkflowEngine`）、ZeroPluginFW 多 Runtime 调度、Hook 守卫、看门狗与双通道对话记录。

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use thiserror::Error;
use zf_contracts::agent::parse_agent_markdown;
use zf_contracts::dsl::{parse_workflow_yaml, resolve_effective_step_config, NodeMode};
use zf_contracts::model::{RunRole, RunTokenClaims};
use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};
use zf_contracts::zeroflow_runtime::types::AgentEvent;
use zf_engine::{EngineError, WorkflowEngine};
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

    /// 人类与总编排 Agent 对话主通道：记录双端对话、解析现状或执行就绪派发/恢复指令。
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

        let nodes = store.list_nodes(flow_id)?;
        let ready_nodes: Vec<String> = nodes
            .iter()
            .filter(|n| n.status == "ready")
            .map(|n| n.node_key.clone())
            .collect();
        let pending_aprs: Vec<String> = store
            .list_approvals(flow_id)?
            .into_iter()
            .filter(|a| format!("{:?}", a.status) == "Pending")
            .map(|a| a.approval_id)
            .collect();

        let reply_text = if user_message.contains("状态") || user_message.contains("status") {
            format!(
                "工作流 `{}` ({}) 当前状态：`{}`；就绪待派发节点：{:?}；待人类审批：{:?}。",
                flow.workflow_name, flow_id, flow.status, ready_nodes, pending_aprs
            )
        } else if !pending_aprs.is_empty() {
            format!(
                "当前工作流存在 {} 个待审批项（{:?}），请先在审批面板处理后我再继续推进下游节点。",
                pending_aprs.len(),
                pending_aprs
            )
        } else if !ready_nodes.is_empty() {
            format!(
                "已收到指令「{}」。当前就绪节点为 `{}`，可通过编排器派发执行。",
                user_message.trim(),
                ready_nodes.join("`, `")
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
            metadata: serde_json::json!({ "ready_nodes": ready_nodes }),
        })?;
        Ok(assistant_rec)
    }

    /// 自主派发一个节点到其绑定的 Runtime 执行，完成流式观测、Hook 守卫与自动收尾。
    pub async fn execute_node_with_runtime(
        &self,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
    ) -> Result<RunOutcome, OrchestratorError> {
        let flow = self.engine.store().get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let nspec = wf
            .nodes
            .iter()
            .find(|n| n.id == node_key)
            .ok_or_else(|| OrchestratorError::Runtime(format!("未知节点 `{node_key}`")))?;

        if nspec.mode == NodeMode::DynamicDag {
            self.engine.expand_dynamic_node(flow_id, node_key)?;
            return Ok(RunOutcome {
                session_id: None,
                final_summary: Some("dynamic_dag 已触发展开".into()),
                input_tokens: 0,
                output_tokens: 0,
            });
        }

        let node_rec = self.engine.dispatch_node(flow_id, node_key)?;
        let agent_def = nspec.agent.as_deref().and_then(|rel| {
            let p = self.engine.template_root().join(rel);
            std::fs::read_to_string(p)
                .ok()
                .and_then(|raw| parse_agent_markdown(&raw).ok())
        });
        let mut eff =
            resolve_effective_step_config(&wf, nspec, None, agent_def.as_ref().map(|a| &a.manifest));
        if let Some(rt) = runtime_override {
            eff.runtime = rt.to_string();
        }

        let allowed_arts: Vec<String> = nspec.artifacts.iter().map(|a| a.name.clone()).collect();
        let token = self
            .signer
            .sign(&RunTokenClaims {
                token_id: format!("tok-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]),
                role: RunRole::Executor,
                workspace_id: self.workspace_id.clone(),
                flow_id: flow_id.to_string(),
                node_key: Some(node_key.to_string()),
                step_key: None,
                allowed_artifacts: allowed_arts,
                expires_at: Utc::now() + chrono::Duration::hours(2),
            })
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;

        let upstream_hints: Vec<String> = self
            .engine
            .store()
            .list_artifact_versions(flow_id)?
            .into_iter()
            .filter(|a| nspec.depends_on.iter().any(|d| d == &a.node_key))
            .map(|a| format!("{}@v{} ({})", a.artifact_key, a.version, a.relative_path))
            .collect();

        let prepared = prepare_exec_env(ExecEnvSpec {
            workspace_root: self.engine.workspace_root(),
            templates_and_builtins_root: self.engine.template_root(),
            socket_endpoint: &self.socket_endpoint,
            run_token: &token,
            flow_id,
            node_key,
            step_key: None,
            eff: &eff,
            prompt: brief.to_string(),
            upstream_recall_hints: &upstream_hints,
            rework_context: None,
            resume_session_id: None,
            timeout_ms: 1_800_000,
            semantic_inactivity_ms: semantic_inactivity_timeout.as_millis() as u64,
        })?;

        let adapter = self
            .zpf_host
            .runtime_adapter(&eff.runtime)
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

        drain_events_with_watchdog(
            &session,
            rx,
            semantic_inactivity_timeout,
            Duration::from_secs(1800),
            |ev| match ev {
                AgentEvent::SessionBound(sid) => outcome.session_id = Some(sid.clone()),
                AgentEvent::ThinkingDelta(t) => {
                    recorded_events.push(("thinking".into(), t.clone()));
                }
                AgentEvent::TextDelta(t) => {
                    recorded_events.push(("assistant".into(), t.clone()));
                }
                AgentEvent::ToolStarted((cid, spec)) => {
                    recorded_events.push(("tool_call".into(), format!("{cid}: {spec}")));
                    tool_calls_to_audit.push((cid.clone(), spec.clone()));
                }
                AgentEvent::ToolFinished((cid, is_err, out)) => {
                    recorded_events.push((
                        "tool_result".into(),
                        format!("{cid} (err={is_err}): {out}"),
                    ));
                }
                AgentEvent::Usage(u) => {
                    outcome.input_tokens += u.input_tokens;
                    outcome.output_tokens += u.output_tokens;
                }
                AgentEvent::Warning(w) => {
                    recorded_events.push(("system".into(), format!("[WARN] {w}")));
                }
                AgentEvent::Completed(sum) => {
                    outcome.final_summary = sum.clone();
                }
                AgentEvent::Failed(f) => {
                    recorded_events.push(("system".into(), format!("[FAILED] {f}")));
                }
                _ => {}
            },
        )
        .await?;

        let hctx = HookContext {
            flow_id: flow_id.to_string(),
            node_id: node_key.to_string(),
            step_id: None,
            agent_id: eff.agent.clone().unwrap_or_else(|| "executor".into()),
            runtime_id: eff.runtime.clone(),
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
        let store = self.engine.store();
        for (role, content) in recorded_events {
            store.append_transcript_item(&NewTranscriptItem {
                flow_id,
                channel: "subagent",
                node_key: Some(node_key),
                step_key: None,
                attempt: node_rec.attempts,
                role: &role,
                runtime_id: Some(&eff.runtime),
                model_id: eff.model.as_deref(),
                content: &content,
                metadata: serde_json::json!({ "session_id": outcome.session_id }),
            })?;
        }

        // 退出前守卫 (`before_stop`)：核查是否仍缺失必填交付件且无挂起审批单
        let registered: Vec<_> = store
            .list_artifact_versions(flow_id)?
            .into_iter()
            .map(|a| a.artifact_key)
            .collect();
        let pending_arts: Vec<String> = nspec
            .artifacts
            .iter()
            .filter(|a| a.required)
            .map(|a| format!("{node_key}.{}", a.name))
            .filter(|k| !registered.contains(k))
            .collect();
        let has_open_apr = store.list_approvals(flow_id)?.iter().any(|a| {
            a.node_key == node_key && format!("{:?}", a.status) == "Pending"
        });

        let stop_dec = hook
            .before_stop(hctx, pending_arts, has_open_apr, InvokeOpts::default())
            .await
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;
        if let HookDecision::Deny(reason) = stop_dec {
            return Err(OrchestratorError::GuardBlocked(reason));
        }

        if !has_open_apr {
            self.engine.complete_node(flow_id, node_key)?;
        }

        Ok(outcome)
    }
}

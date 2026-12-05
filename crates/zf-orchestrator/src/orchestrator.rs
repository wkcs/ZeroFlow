//! 双核编排协同服务：`OrchestratorService`
//! 整合确定性引擎（`WorkflowEngine`）、ZeroPluginFW 多 Runtime 调度、Hook 守卫、Checker 合规核查、Notifier 通知、看门狗与实时流式协同。

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zf_contracts::agent::{normalize_agent_id, parse_agent_markdown, AgentHookConfig, AgentHookKind};
use zf_contracts::dsl::{
    parse_workflow_yaml, resolve_merged_execution_config, AgentConfigLayer, ArtifactSpec,
    EffectiveStepConfig, NodeSpec, RuntimeDefaultsLayer, StepSpec, WorkspaceMergeLayer,
    WorkflowSpec,
};
use zf_contracts::model::{ArtifactType, RunRole, RunTokenClaims, ThreadStatus};
use zf_contracts::zeroflow_checker::checker::{ArtifactKind, CheckRequest, Severity};
use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};
use zf_contracts::zeroflow_notifier::notifier::{Notification, NotifyKind};
use zf_contracts::zeroflow_runtime::types::AgentEvent;
use zf_engine::{render_review_feedback, EngineError, WorkflowEngine};
use zf_host::{RunTokenSigner, ZeroFlowZpfHost};
use zf_store::{NewTranscriptItem, NodeRecord, StepRecord, Store, StoreError, TranscriptItemRecord};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::execenv::{
    prepare_exec_env, ExecEnvError, ExecEnvSpec, ResolvedMcpServer, ResolvedSkillContent,
};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedToolCall {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub session_id: Option<String>,
    pub final_summary: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub thinking: Option<String>,
    pub thinking_duration_s: Option<f64>,
    pub tool_calls: Vec<RecordedToolCall>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentStreamDelta {
    pub flow_id: String,
    pub channel: String,
    pub node_key: String,
    pub step_key: Option<String>,
    pub role: String,
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub call_id: Option<String>,
    pub tool_name: Option<String>,
    pub is_error: Option<bool>,
    pub content: String,
}

pub type AgentDeltaCallback = Arc<dyn Fn(AgentStreamDelta) + Send + Sync>;
pub type FlowUpdatedCallback = Arc<dyn Fn(String) + Send + Sync>;

struct ExecutionTarget<'a> {
    flow_id: &'a str,
    channel: &'a str,
    role: RunRole,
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
    flow_updated_cb: Option<FlowUpdatedCallback>,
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
            flow_updated_cb: None,
        }
    }

    pub fn with_flow_updated_callback(mut self, cb: FlowUpdatedCallback) -> Self {
        self.flow_updated_cb = Some(cb);
        self
    }

    fn notify_flow_updated(&self, flow_id: &str) {
        if let Some(cb) = &self.flow_updated_cb {
            cb(flow_id.to_string());
        }
    }

    pub fn engine(&self) -> &WorkflowEngine {
        &self.engine
    }

    /// 人类与总编排 Agent 对话主通道：支持状态汇总与直接指令（推进/派发、返工、恢复），
    /// 并支持在配置真实在线 Runtime 时执行多轮编排对话。
    pub async fn chat_with_orchestrator(
        &self,
        flow_id: &str,
        user_message: &str,
    ) -> Result<TranscriptItemRecord, OrchestratorError> {
        self.chat_with_orchestrator_opts(flow_id, user_message, None, None, None, None)
            .await
    }

    pub async fn chat_with_orchestrator_opts(
        &self,
        flow_id: &str,
        user_message: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<TranscriptItemRecord, OrchestratorError> {
        let store = self.engine.store();
        let flow = store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let orch_eff = self.resolve_orchestrator_effective_config(
            &wf,
            runtime_override,
            model_override,
            effort_override,
        )?;
        let orch_rt = orch_eff.runtime.clone();
        let orch_model = orch_eff.model.clone();

        let recent_history: Vec<TranscriptItemRecord> = if orch_rt != "zero" {
            let items = store.list_transcript_items(flow_id, Some("orchestrator"), None, None)?;
            let skip = items.len().saturating_sub(6);
            items.into_iter().skip(skip).collect()
        } else {
            Vec::new()
        };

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

        let trimmed_msg = user_message.trim();
        let msg_lower = trimmed_msg.to_ascii_lowercase();
        let first_token = msg_lower.split_whitespace().next().unwrap_or("");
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

        let mut metadata_out = serde_json::json!({
            "ready_nodes": ready_nodes.iter().map(|n| &n.node_key).collect::<Vec<_>>(),
        });

        let is_recover_cmd = if orch_rt == "zero" {
            user_message.contains("恢复") || msg_lower.contains("recover")
        } else {
            first_token == "/recover"
        };
        let is_rework_cmd = if orch_rt == "zero" {
            user_message.contains("返工") || msg_lower.contains("rework")
        } else {
            first_token == "/rework"
        };
        let is_dispatch_cmd = if orch_rt == "zero" {
            user_message.contains("推进")
                || user_message.contains("派发")
                || user_message.contains("执行")
                || msg_lower.contains("dispatch")
                || msg_lower.contains("run")
        } else {
            first_token == "/dispatch"
        };
        let is_status_cmd = if orch_rt == "zero" {
            user_message.contains("状态") || msg_lower.contains("status")
        } else {
            first_token == "/status"
        };

        let reply_text = if is_recover_cmd {
            let plan = self.engine.recover_flow(flow_id)?;
            format!(
                "已执行断点恢复扫描（`{}`）：\n- 中断 Step：{:?}\n- 待审批项：{:?}\n- 恢复文档：`{}`",
                flow_id,
                plan.interrupted_steps,
                plan.pending_approvals,
                plan.resume_markdown_path.display()
            )
        } else if is_rework_cmd {
            let target = nodes
                .iter()
                .find(|n| user_message.contains(&n.node_key) || user_message.contains(&n.node_id))
                .map(|n| n.node_key.clone());
            if let Some(tkey) = target {
                match self
                    .engine
                    .trigger_rework(flow_id, &tkey, trimmed_msg, 5)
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
        } else if is_dispatch_cmd {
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
                    .execute_node_with_options_streaming(
                        flow_id,
                        &target_node.node_key,
                        user_message,
                        runtime_override,
                        model_override,
                        effort_override,
                        Duration::from_secs(300),
                        on_delta,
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
                        "派发节点 `{}` 执行未完成：{e}。\n提示：若本机未登录对应外部 CLI，可在「运行时」页面扫描或切换为可用 Runtime。",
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
        } else if is_status_cmd {
            let ready_keys: Vec<&str> = ready_nodes.iter().map(|n| n.node_key.as_str()).collect();
            let rework_total: u32 = nodes.iter().map(|n| n.rework_count).sum();
            format!(
                "工作流 `{}` ({}) 当前状态：`{}`；就绪/返工待派发节点：{:?}；待人类审批：{:?}；累计返工次数：{}。",
                flow.workflow_name, flow_id, flow.status, ready_keys, pending_aprs, rework_total
            )
        } else if orch_rt != "zero" {
            if let Some(cb) = &on_delta {
                cb(AgentStreamDelta {
                    flow_id: flow_id.to_string(),
                    channel: "orchestrator".into(),
                    node_key: "_orchestrator".into(),
                    step_key: None,
                    role: "status".into(),
                    runtime_id: orch_rt.clone(),
                    model_id: orch_model.clone(),
                    call_id: None,
                    tool_name: None,
                    is_error: None,
                    content: format!("正在连接 {orch_rt}..."),
                });
            }
            let ready_keys: Vec<&str> = ready_nodes.iter().map(|n| n.node_key.as_str()).collect();
            let mut history_block = String::new();
            if !recent_history.is_empty() {
                history_block.push_str("\n\n近期对话上下文：\n");
                for h in &recent_history {
                    let snippet: String = h.content.chars().take(600).collect();
                    history_block.push_str(&format!("[{}] {}\n", h.role, snippet));
                }
            }
            let orch_prompt = format!(
                "当前工作流 `{}` ({}) 状态：`{}`；就绪节点：{:?}；待审批项：{:?}。{}\n\n用户消息：\n{}",
                flow.workflow_name, flow_id, flow.status, ready_keys, pending_aprs, history_block, trimmed_msg
            );
            match self
                .run_runtime_target(
                    ExecutionTarget {
                        flow_id,
                        channel: "orchestrator",
                        role: RunRole::Orchestrator,
                        node_key: "_orchestrator",
                        step_key: None,
                        attempt: 1,
                        rework_count: 0,
                        eff: orch_eff,
                        prompt: orch_prompt,
                        depends_on: Vec::new(),
                        required_artifacts: Vec::new(),
                        resume_session_id: None,
                        semantic_inactivity_timeout: Duration::from_secs(180),
                    },
                    on_delta,
                )
                .await
            {
                Ok(out) => {
                    let mut meta_map = serde_json::Map::new();
                    meta_map.insert(
                        "ready_nodes".into(),
                        serde_json::json!(ready_nodes.iter().map(|n| &n.node_key).collect::<Vec<_>>()),
                    );
                    meta_map.insert("session_id".into(), serde_json::json!(out.session_id));
                    meta_map.insert("model_id".into(), serde_json::json!(orch_model));
                    if let Some(thinking_txt) = &out.thinking {
                        if !thinking_txt.trim().is_empty() {
                            meta_map.insert(
                                "thinking".into(),
                                serde_json::json!({
                                    "content": thinking_txt,
                                    "duration_s": out.thinking_duration_s,
                                }),
                            );
                        }
                    }
                    if !out.tool_calls.is_empty() {
                        meta_map.insert("tool_calls".into(), serde_json::json!(out.tool_calls));
                    }
                    metadata_out = serde_json::Value::Object(meta_map);
                    out.final_summary
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "已完成编排会话响应。".into())
                }
                Err(e) => {
                    format!(
                        "编排器调用 Runtime `{orch_rt}` 未成功：{e}\n\n当前工作流状态：`{}`，就绪节点：{:?}。",
                        flow.status, ready_keys
                    )
                }
            }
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
            metadata: metadata_out,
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

    pub async fn execute_node_with_runtime_streaming(
        &self,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        self.execute_node_with_options_streaming(
            flow_id,
            node_key,
            brief,
            runtime_override,
            None,
            None,
            semantic_inactivity_timeout,
            on_delta,
        )
        .await
    }

    /// 自主派发节点并支持 Runtime/Model/思考等级覆写与实时增量事件回调。
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_node_with_options_streaming(
        &self,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let node_before = self.engine.store().get_node(flow_id, node_key)?;

        if node_before.mode == "dynamic_dag" {
            let expanded = self.engine.expand_dynamic_node(flow_id, node_key)?;
            self.notify_flow_updated(flow_id);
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
                thinking: None,
                thinking_duration_s: None,
                tool_calls: Vec::new(),
            });
        }

        let node_rec = self.engine.dispatch_node(flow_id, node_key)?;
        self.notify_flow_updated(flow_id);
        self.run_dispatched_node_streaming(
            flow_id,
            node_rec,
            brief,
            runtime_override,
            model_override,
            effort_override,
            semantic_inactivity_timeout,
            on_delta,
        )
        .await
    }

    /// 运行已由确定性引擎处于 `running` 状态的节点（供 GUI 与 IPC `DispatchRun` 共用）。
    #[allow(clippy::too_many_arguments)]
    pub async fn run_dispatched_node_streaming(
        &self,
        flow_id: &str,
        node_rec: NodeRecord,
        brief: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let store = self.engine.store();
        let flow = store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let node_key = node_rec.node_key.clone();
        let nspec = resolve_node_spec(&wf, &node_rec)?;

        let agent_ref = node_rec
            .agent_id
            .as_deref()
            .or(nspec.agent.as_deref());
        let mut eff = self.resolve_execution_config(
            &wf,
            nspec,
            None,
            agent_ref,
            runtime_override,
            model_override,
            effort_override,
        )?;
        if let Some(a) = &node_rec.agent_id {
            eff.agent = Some(a.clone());
        }

        let required_artifacts = if node_rec.mode == "dynamic_subtask" {
            nspec
                .item_template
                .as_ref()
                .map(|t| t.artifacts.clone())
                .unwrap_or_default()
        } else {
            nspec.artifacts.clone()
        };

        if let Some(cb) = &on_delta {
            cb(AgentStreamDelta {
                flow_id: flow_id.to_string(),
                channel: "subagent".into(),
                node_key: node_key.clone(),
                step_key: None,
                role: "status".into(),
                runtime_id: eff.runtime.clone(),
                model_id: eff.model.clone(),
                call_id: None,
                tool_name: None,
                is_error: None,
                content: format!("正在启动 {}...", eff.runtime),
            });
        }

        let rt_name = eff.runtime.clone();
        let model_name = eff.model.clone();
        let outcome = match self
            .run_runtime_target(
                ExecutionTarget {
                    flow_id,
                    channel: "subagent",
                    role: RunRole::Executor,
                    node_key: &node_key,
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
                on_delta.clone(),
            )
            .await
        {
            Ok(out) => out,
            Err(e) => {
                let err_msg = format!("执行失败：{e}");
                if let Some(cb) = &on_delta {
                    cb(AgentStreamDelta {
                        flow_id: flow_id.to_string(),
                        channel: "subagent".into(),
                        node_key: node_key.clone(),
                        step_key: None,
                        role: "system".into(),
                        runtime_id: rt_name.clone(),
                        model_id: model_name.clone(),
                        call_id: None,
                        tool_name: None,
                        is_error: Some(true),
                        content: err_msg.clone(),
                    });
                }
                let _ = store.append_transcript_item(&NewTranscriptItem {
                    flow_id,
                    channel: "subagent",
                    node_key: Some(&node_key),
                    step_key: None,
                    attempt: node_rec.attempts,
                    role: "system",
                    runtime_id: Some(&rt_name),
                    model_id: model_name.as_deref(),
                    content: &err_msg,
                    metadata: serde_json::json!({ "is_error": true }),
                });
                self.notify_flow_updated(flow_id);
                return Err(e);
            }
        };

        self.run_checkers_for_target(flow_id, &node_key, None, &required_artifacts)
            .await?;

        let has_open_apr = store
            .list_approvals(flow_id)?
            .iter()
            .any(|a| a.node_key == node_key && format!("{:?}", a.status) == "Pending");
        if !has_open_apr {
            let updated_node = self.engine.complete_node(flow_id, &node_key)?;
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
        self.notify_flow_updated(flow_id);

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

    pub async fn execute_step_with_runtime_streaming(
        &self,
        flow_id: &str,
        step_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        self.execute_step_with_options_streaming(
            flow_id,
            step_key,
            brief,
            runtime_override,
            None,
            None,
            semantic_inactivity_timeout,
            on_delta,
        )
        .await
    }

    /// 自主派发单个最小编排单元 Step（支持标准节点子 Step 与动态子任务内 Step + 全层配置合并）。
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_step_with_options_streaming(
        &self,
        flow_id: &str,
        step_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let step_rec = self.engine.dispatch_step(flow_id, step_key)?;
        self.notify_flow_updated(flow_id);
        self.run_dispatched_step_streaming(
            flow_id,
            step_rec,
            brief,
            runtime_override,
            model_override,
            effort_override,
            semantic_inactivity_timeout,
            on_delta,
        )
        .await
    }

    /// 运行已由确定性引擎处于 `running` 状态的 Step（供 GUI 与 IPC `DispatchRun` 共用）。
    #[allow(clippy::too_many_arguments)]
    pub async fn run_dispatched_step_streaming(
        &self,
        flow_id: &str,
        step_rec: StepRecord,
        brief: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let store = self.engine.store();
        let flow = store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let step_key = step_rec.step_key.clone();
        let node_rec = store.get_node(flow_id, &step_rec.node_key)?;
        let nspec = resolve_node_spec(&wf, &node_rec)?;
        let step_spec =
            resolve_step_spec(nspec, &step_rec.step_id, node_rec.mode == "dynamic_subtask")?;

        let agent_ref = step_rec
            .agent_id
            .as_deref()
            .or(step_spec.agent.as_deref())
            .or(nspec.agent.as_deref());
        let mut eff = self.resolve_execution_config(
            &wf,
            nspec,
            Some(step_spec),
            agent_ref,
            runtime_override,
            model_override,
            effort_override,
        )?;
        if let Some(a) = &step_rec.agent_id {
            eff.agent = Some(a.clone());
        }

        if let Some(cb) = &on_delta {
            cb(AgentStreamDelta {
                flow_id: flow_id.to_string(),
                channel: "subagent".into(),
                node_key: step_rec.node_key.clone(),
                step_key: Some(step_key.clone()),
                role: "status".into(),
                runtime_id: eff.runtime.clone(),
                model_id: eff.model.clone(),
                call_id: None,
                tool_name: None,
                is_error: None,
                content: format!("正在启动 {}...", eff.runtime),
            });
        }

        let rt_name = eff.runtime.clone();
        let model_name = eff.model.clone();
        let outcome = match self
            .run_runtime_target(
                ExecutionTarget {
                    flow_id,
                    channel: "subagent",
                    role: RunRole::Executor,
                    node_key: &step_rec.node_key,
                    step_key: Some(&step_key),
                    attempt: step_rec.attempts,
                    rework_count: step_rec.rework_count,
                    eff,
                    prompt: brief.to_string(),
                    depends_on: node_rec.depends_on.clone(),
                    required_artifacts: step_spec.artifacts.clone(),
                    resume_session_id: step_rec.resume_session_id.clone(),
                    semantic_inactivity_timeout,
                },
                on_delta.clone(),
            )
            .await
        {
            Ok(out) => out,
            Err(e) => {
                let err_msg = format!("执行失败：{e}");
                if let Some(cb) = &on_delta {
                    cb(AgentStreamDelta {
                        flow_id: flow_id.to_string(),
                        channel: "subagent".into(),
                        node_key: step_rec.node_key.clone(),
                        step_key: Some(step_key.clone()),
                        role: "system".into(),
                        runtime_id: rt_name.clone(),
                        model_id: model_name.clone(),
                        call_id: None,
                        tool_name: None,
                        is_error: Some(true),
                        content: err_msg.clone(),
                    });
                }
                let _ = store.append_transcript_item(&NewTranscriptItem {
                    flow_id,
                    channel: "subagent",
                    node_key: Some(&step_rec.node_key),
                    step_key: Some(&step_key),
                    attempt: step_rec.attempts,
                    role: "system",
                    runtime_id: Some(&rt_name),
                    model_id: model_name.as_deref(),
                    content: &err_msg,
                    metadata: serde_json::json!({ "is_error": true }),
                });
                self.notify_flow_updated(flow_id);
                return Err(e);
            }
        };

        self.run_checkers_for_target(
            flow_id,
            &step_rec.node_key,
            Some(&step_key),
            &step_spec.artifacts,
        )
        .await?;

        let has_open_apr = store.list_approvals(flow_id)?.iter().any(|a| {
            (a.step_key.as_deref() == Some(step_key.as_str()) || a.node_key == step_rec.node_key)
                && format!("{:?}", a.status) == "Pending"
        });
        if !has_open_apr {
            self.engine.complete_step(flow_id, &step_key)?;
            let updated_node = store.get_node(flow_id, &step_rec.node_key)?;
            self.notify_after_node_transition(flow_id, &updated_node.status, &updated_node.node_key)
                .await;
        }
        self.notify_flow_updated(flow_id);

        Ok(outcome)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_execution_config(
        &self,
        wf: &WorkflowSpec,
        nspec: &NodeSpec,
        step_spec: Option<&StepSpec>,
        agent_ref: Option<&str>,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<EffectiveStepConfig, OrchestratorError> {
        let store = self.engine.store();
        let ws_layer = store
            .get_workspace(&self.workspace_id)?
            .map(workspace_to_merge_layer);
        let agent_layer = load_agent_layer(store, self.engine.template_root(), agent_ref);

        let prelim_rt = runtime_override
            .map(ToString::to_string)
            .or_else(|| step_spec.and_then(|s| s.runtime.clone()))
            .or_else(|| nspec.runtime.clone())
            .or_else(|| agent_layer.as_ref().and_then(|a| a.runtime_id.clone()))
            .or_else(|| wf.shared.runtime.clone())
            .or_else(|| ws_layer.as_ref().and_then(|w| w.default_runtime.clone()))
            .unwrap_or_else(|| "zero".to_string());

        let rt_defaults = load_runtime_defaults_layer(store, &prelim_rt)?;
        let mut eff = resolve_merged_execution_config(
            ws_layer.as_ref(),
            rt_defaults.as_ref(),
            wf,
            nspec,
            step_spec,
            agent_layer.as_ref(),
        );
        if let Some(rt) = runtime_override.filter(|s| !s.trim().is_empty()) {
            eff.runtime = rt.to_string();
            if let Some(rt_def) = load_runtime_defaults_layer(store, rt)? {
                eff.binary_path = rt_def.binary_path;
                eff.extra_args = rt_def.extra_args;
                for (k, v) in rt_def.env {
                    eff.env.entry(k).or_insert(v);
                }
                if model_override.is_none() && rt != prelim_rt {
                    eff.model = rt_def.default_model;
                    eff.reasoning_effort = rt_def.default_reasoning_effort;
                }
            }
        }
        if let Some(m) = model_override.filter(|s| !s.trim().is_empty()) {
            eff.model = Some(m.to_string());
        }
        if let Some(e) = effort_override.filter(|s| !s.trim().is_empty()) {
            eff.reasoning_effort = Some(e.to_string());
        }
        Ok(eff)
    }

    fn resolve_orchestrator_effective_config(
        &self,
        wf: &WorkflowSpec,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<EffectiveStepConfig, OrchestratorError> {
        let store = self.engine.store();
        let ws_layer = store
            .get_workspace(&self.workspace_id)?
            .map(workspace_to_merge_layer);
        let agent_layer = load_agent_layer(
            store,
            self.engine.template_root(),
            Some(&wf.orchestrator.agent),
        );
        let synth_node = NodeSpec {
            id: "_orchestrator".into(),
            order: 0,
            name: "Orchestrator".into(),
            mode: zf_contracts::dsl::NodeMode::Standard,
            depends_on: Vec::new(),
            when: None,
            agent: Some(wf.orchestrator.agent.clone()),
            runtime: wf.orchestrator.runtime.clone(),
            model: wf.orchestrator.model.clone(),
            reasoning_effort: wf.orchestrator.reasoning_effort.clone(),
            skills: vec!["zf-resume-recovery".into()],
            hooks: Vec::new(),
            mcp: Vec::new(),
            cli: Vec::new(),
            env: Default::default(),
            worktree: zf_contracts::dsl::WorktreeMode::Inherit,
            steps: Vec::new(),
            artifacts: Vec::new(),
            review_gate: None,
            transitions: Vec::new(),
            on_failure: None,
            plan_source: None,
            constraints: None,
            join_policy: zf_contracts::dsl::JoinPolicy::AllSuccess,
            item_template: None,
        };
        let prelim_rt = runtime_override
            .map(ToString::to_string)
            .or_else(|| wf.orchestrator.runtime.clone())
            .or_else(|| agent_layer.as_ref().and_then(|a| a.runtime_id.clone()))
            .or_else(|| wf.shared.runtime.clone())
            .or_else(|| ws_layer.as_ref().and_then(|w| w.default_runtime.clone()))
            .unwrap_or_else(|| "zero".to_string());
        let rt_defaults = load_runtime_defaults_layer(store, &prelim_rt)?;
        let mut eff = resolve_merged_execution_config(
            ws_layer.as_ref(),
            rt_defaults.as_ref(),
            wf,
            &synth_node,
            None,
            agent_layer.as_ref(),
        );
        if let Some(rt) = runtime_override.filter(|s| !s.trim().is_empty()) {
            eff.runtime = rt.to_string();
            if let Some(rt_def) = load_runtime_defaults_layer(store, rt)? {
                eff.binary_path = rt_def.binary_path;
                eff.extra_args = rt_def.extra_args;
                if model_override.is_none() && rt != prelim_rt {
                    eff.model = rt_def.default_model;
                    eff.reasoning_effort = rt_def.default_reasoning_effort;
                }
            }
        }
        if let Some(m) = model_override.filter(|s| !s.trim().is_empty()) {
            eff.model = Some(m.to_string());
        }
        if let Some(e) = effort_override.filter(|s| !s.trim().is_empty()) {
            eff.reasoning_effort = Some(e.to_string());
        }
        Ok(eff)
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
                role: target.role,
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

        let (resolved_skills, resolved_mcps) = resolve_shared_assets(store, &target.eff)?;

        let prepared = prepare_exec_env(ExecEnvSpec {
            workspace_root: self.engine.workspace_root(),
            templates_and_builtins_root: self.engine.template_root(),
            socket_endpoint: &self.socket_endpoint,
            run_token: &token,
            flow_id: target.flow_id,
            node_key: target.node_key,
            step_key: target.step_key,
            eff: &target.eff,
            resolved_skills: &resolved_skills,
            resolved_mcps: &resolved_mcps,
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
            thinking: None,
            thinking_duration_s: None,
            tool_calls: Vec::new(),
        };
        let mut recorded_events: Vec<(String, String)> = Vec::new();
        let mut tool_calls_to_audit: Vec<(String, String)> = Vec::new();
        let mut thinking_buf = String::new();
        let mut thinking_started_at: Option<Instant> = None;
        let mut thinking_ended_at: Option<Instant> = None;
        let mut recorded_tools: Vec<RecordedToolCall> = Vec::new();
        let mut tool_start_times: HashMap<String, Instant> = HashMap::new();

        let flow_id_owned = target.flow_id.to_string();
        let channel_owned = target.channel.to_string();
        let node_key_owned = target.node_key.to_string();
        let step_key_owned = target.step_key.map(ToString::to_string);
        let runtime_id_owned = target.eff.runtime.clone();
        let model_id_owned = target.eff.model.clone();

        let emit_delta = |role: &str,
                          call_id: Option<String>,
                          tool_name: Option<String>,
                          is_error: Option<bool>,
                          content: String| {
            if let Some(cb) = &on_delta {
                cb(AgentStreamDelta {
                    flow_id: flow_id_owned.clone(),
                    channel: channel_owned.clone(),
                    node_key: node_key_owned.clone(),
                    step_key: step_key_owned.clone(),
                    role: role.to_string(),
                    runtime_id: runtime_id_owned.clone(),
                    model_id: model_id_owned.clone(),
                    call_id,
                    tool_name,
                    is_error,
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
                    if thinking_started_at.is_none() {
                        thinking_started_at = Some(Instant::now());
                    }
                    thinking_buf.push_str(&t);
                    emit_delta("thinking", None, None, None, t.clone());
                    recorded_events.push(("thinking".into(), t.clone()));
                }
                AgentEvent::TextDelta(t) => {
                    if thinking_started_at.is_some() && thinking_ended_at.is_none() {
                        thinking_ended_at = Some(Instant::now());
                    }
                    emit_delta("assistant", None, None, None, t.clone());
                    recorded_events.push(("assistant".into(), t.clone()));
                }
                AgentEvent::ToolStarted((cid, spec)) => {
                    let (kind, title, target_str) = parse_tool_spec(&spec);
                    tool_start_times.insert(cid.clone(), Instant::now());
                    recorded_tools.push(RecordedToolCall {
                        id: cid.clone(),
                        kind,
                        title: title.clone(),
                        target: target_str.clone(),
                        status: "running".into(),
                        duration_ms: None,
                        output: None,
                    });
                    let display_target = target_str.unwrap_or_else(|| spec.clone());
                    emit_delta(
                        "tool_call",
                        Some(cid.clone()),
                        Some(title),
                        None,
                        display_target,
                    );
                    let msg = format!("{cid}: {spec}");
                    recorded_events.push(("tool_call".into(), msg));
                    tool_calls_to_audit.push((cid.clone(), spec.clone()));
                }
                AgentEvent::ToolFinished((cid, is_err, out)) => {
                    let dur_ms = tool_start_times
                        .remove(cid.as_str())
                        .map(|t| t.elapsed().as_millis() as u64);
                    let truncated_out: String = out.chars().take(4000).collect();
                    if let Some(tc) = recorded_tools.iter_mut().rev().find(|t| t.id == *cid) {
                        tc.status = if *is_err { "error" } else { "done" }.into();
                        tc.duration_ms = dur_ms;
                        if !truncated_out.trim().is_empty() {
                            tc.output = Some(truncated_out.clone());
                        }
                    }
                    emit_delta(
                        "tool_result",
                        Some(cid.clone()),
                        None,
                        Some(*is_err),
                        truncated_out,
                    );
                    let msg = format!("{cid} (err={is_err}): {out}");
                    recorded_events.push(("tool_result".into(), msg));
                }
                AgentEvent::Usage(u) => {
                    outcome.input_tokens += u.input_tokens;
                    outcome.output_tokens += u.output_tokens;
                }
                AgentEvent::Warning(w) => {
                    let msg = format!("[WARN] {w}");
                    emit_delta("system", None, None, Some(false), msg.clone());
                    recorded_events.push(("system".into(), msg));
                }
                AgentEvent::Completed(sum) => {
                    outcome.final_summary = sum.clone();
                }
                AgentEvent::Failed(f) => {
                    let msg = format!("[FAILED] {f}");
                    emit_delta("system", None, None, Some(true), msg.clone());
                    recorded_events.push(("system".into(), msg));
                }
                _ => {}
            },
        )
        .await?;

        if !thinking_buf.trim().is_empty() {
            outcome.thinking = Some(thinking_buf);
            if let Some(start) = thinking_started_at {
                let end = thinking_ended_at.unwrap_or_else(Instant::now);
                outcome.thinking_duration_s = Some(end.saturating_duration_since(start).as_secs_f64());
            }
        }
        outcome.tool_calls = recorded_tools;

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

        // 合并相邻思考/文本分片后持久化 subagent 只读对话与工具事件供桌面 UI 观测
        let mut coalesced: Vec<(String, String)> = Vec::with_capacity(recorded_events.len());
        let mut text_collected = String::new();
        for (role, content) in recorded_events {
            if role == "assistant" {
                text_collected.push_str(&content);
            }
            if matches!(role.as_str(), "thinking" | "assistant") {
                if let Some((last_role, last_buf)) = coalesced.last_mut() {
                    if last_role == &role {
                        last_buf.push_str(&content);
                        continue;
                    }
                }
            }
            coalesced.push((role, content));
        }

        for (role, content) in coalesced {
            if target.channel == "subagent" {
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
        }
        if outcome.final_summary.is_none() && !text_collected.is_empty() {
            outcome.final_summary = Some(text_collected);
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

fn workspace_to_merge_layer(ws: zf_store::WorkspaceRecord) -> WorkspaceMergeLayer {
    WorkspaceMergeLayer {
        default_runtime: Some(ws.default_runtime),
        default_model: ws.default_model,
        default_reasoning_effort: ws.default_reasoning_effort,
        skills: ws.skills,
        mcps: ws.mcps,
        hooks: ws.hooks,
        cli: ws.cli_tools,
        env: ws.env,
    }
}

fn load_runtime_defaults_layer(
    store: &Store,
    runtime_id: &str,
) -> Result<Option<RuntimeDefaultsLayer>, OrchestratorError> {
    let Some(cfg) = store.get_runtime_config(runtime_id)? else {
        return Ok(None);
    };
    Ok(Some(RuntimeDefaultsLayer {
        runtime_id: cfg.runtime_id,
        binary_path: cfg.binary_path,
        default_model: cfg.default_model,
        default_reasoning_effort: cfg.default_reasoning_effort,
        env: cfg.env,
        extra_args: cfg.extra_args,
    }))
}

fn load_agent_layer(
    store: &Store,
    template_root: &Path,
    agent_ref: Option<&str>,
) -> Option<AgentConfigLayer> {
    let raw_ref = agent_ref?;
    if let Ok(Some(rec)) = store.get_agent(raw_ref) {
        let mut builtin_hooks = Vec::new();
        let mut custom_hooks = Vec::new();
        for h in rec.hooks {
            if !h.enabled {
                continue;
            }
            match h.kind {
                AgentHookKind::Builtin => builtin_hooks.push(h.id),
                AgentHookKind::Command => custom_hooks.push(h),
            }
        }
        return Some(AgentConfigLayer {
            id: rec.id,
            runtime_id: rec.runtime_id,
            model_id: rec.model_id,
            reasoning_effort: rec.reasoning_effort,
            skills: rec.skills,
            mcps: rec.mcps,
            hooks: builtin_hooks,
            custom_hooks,
            cli: rec.cli_tools,
            env: rec.env,
            tools_policy: rec.tools_policy,
            system_prompt: Some(rec.system_prompt),
        });
    }

    let direct = template_root.join(raw_ref);
    let fallback = template_root
        .join("builtins")
        .join("agents")
        .join(format!("{}.md", normalize_agent_id(raw_ref)));
    let path = if direct.is_file() { direct } else { fallback };
    let content = std::fs::read_to_string(path).ok()?;
    let def = parse_agent_markdown(&content).ok()?;
    let mut layer = AgentConfigLayer::from(&def.manifest);
    layer.system_prompt = Some(def.system_prompt);
    Some(layer)
}

fn resolve_shared_assets(
    store: &Store,
    eff: &EffectiveStepConfig,
) -> Result<(Vec<ResolvedSkillContent>, Vec<ResolvedMcpServer>), OrchestratorError> {
    let all_skills = store.list_shared_skills()?;
    let all_mcps = store.list_shared_mcps()?;

    let mut skills = Vec::new();
    for sk_id in &eff.skills {
        if let Some(rec) = all_skills.iter().find(|s| s.id == *sk_id && s.enabled) {
            skills.push(ResolvedSkillContent {
                id: rec.id.clone(),
                content_md: rec.content_md.clone(),
            });
        }
    }

    let mut mcps = Vec::new();
    for mcp_id in &eff.mcp {
        if let Some(rec) = all_mcps.iter().find(|m| m.id == *mcp_id && m.enabled) {
            mcps.push(ResolvedMcpServer {
                id: rec.id.clone(),
                transport: rec.transport.clone(),
                command: rec.command.clone(),
                args: rec.args.clone(),
                url: rec.url.clone(),
                headers: rec.headers.clone(),
                env: rec.env.clone(),
            });
        }
    }
    Ok((skills, mcps))
}

/// 预览指定工作空间下某个 Agent 与默认工作流上下文合并后的有效执行配置。
pub fn preview_merged_agent_config(
    store: &Store,
    template_root: &Path,
    workspace_id: &str,
    agent_id: &str,
) -> Result<EffectiveStepConfig, OrchestratorError> {
    let ws_layer = store
        .get_workspace(workspace_id)?
        .map(workspace_to_merge_layer);
    let agent_layer = load_agent_layer(store, template_root, Some(agent_id));
    let target_rt = agent_layer
        .as_ref()
        .and_then(|a| a.runtime_id.clone())
        .or_else(|| ws_layer.as_ref().and_then(|w| w.default_runtime.clone()))
        .unwrap_or_else(|| "zero".to_string());
    let rt_defaults = load_runtime_defaults_layer(store, &target_rt)?;

    let empty_wf = WorkflowSpec {
        schema: "zeroflow/v1".into(),
        id: "workspace-preview".into(),
        name: "Preview".into(),
        version: "1.0.0".into(),
        description: None,
        inputs: Default::default(),
        orchestrator: zf_contracts::dsl::OrchestratorSpec {
            agent: agent_id.to_string(),
            runtime: None,
            model: None,
            reasoning_effort: None,
            extra_prompt: None,
        },
        shared: Default::default(),
        security_floor: Default::default(),
        nodes: Vec::new(),
    };
    let synth_node = NodeSpec {
        id: "preview-node".into(),
        order: 1,
        name: "Preview".into(),
        mode: zf_contracts::dsl::NodeMode::Standard,
        depends_on: Vec::new(),
        when: None,
        agent: Some(agent_id.to_string()),
        runtime: None,
        model: None,
        reasoning_effort: None,
        skills: Vec::new(),
        hooks: Vec::new(),
        mcp: Vec::new(),
        cli: Vec::new(),
        env: Default::default(),
        worktree: zf_contracts::dsl::WorktreeMode::Inherit,
        steps: Vec::new(),
        artifacts: Vec::new(),
        review_gate: None,
        transitions: Vec::new(),
        on_failure: None,
        plan_source: None,
        constraints: None,
        join_policy: zf_contracts::dsl::JoinPolicy::AllSuccess,
        item_template: None,
    };

    Ok(resolve_merged_execution_config(
        ws_layer.as_ref(),
        rt_defaults.as_ref(),
        &empty_wf,
        &synth_node,
        None,
        agent_layer.as_ref(),
    ))
}

/// 将 `AgentHookConfig` 构造辅助函数重导出，便于外部构造安全钩子列表。
pub fn default_mandatory_agent_hooks() -> Vec<AgentHookConfig> {
    zf_contracts::dsl::MANDATORY_SECURITY_HOOKS
        .iter()
        .map(|id| AgentHookConfig {
            id: (*id).to_string(),
            kind: AgentHookKind::Builtin,
            event: "PreToolUse".into(),
            matcher: "*".into(),
            command: String::new(),
            timeout_ms: None,
            enabled: true,
        })
        .collect()
}

fn parse_tool_spec(spec: &str) -> (String, String, Option<String>) {
    let (raw_title, raw_rest) = match spec.split_once(':') {
        Some((t, r)) => (t.trim(), Some(r.trim())),
        None => (spec.trim(), None),
    };
    let lower = raw_title.to_ascii_lowercase();
    let kind = if lower.contains("read") || lower.contains("view") || lower.contains("cat") {
        "read"
    } else if lower.contains("edit") || lower.contains("write") || lower.contains("patch") {
        "edit"
    } else if lower.contains("grep")
        || lower.contains("glob")
        || lower.contains("search")
        || lower.contains("find")
    {
        "search"
    } else if lower.contains("dispatch") || lower.contains("expand") {
        "dispatch"
    } else {
        "command"
    };

    let target = raw_rest.and_then(|rest| {
        if rest.is_empty() || rest == "{}" {
            return None;
        }
        if rest.starts_with('{') {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(rest) {
                for key in [
                    "file_path",
                    "path",
                    "command",
                    "pattern",
                    "query",
                    "url",
                    "artifact_name",
                ] {
                    if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                        let clipped: String = s.chars().take(120).collect();
                        return Some(clipped);
                    }
                }
            }
        }
        let clipped: String = rest.chars().take(120).collect();
        Some(clipped)
    });

    (kind.to_string(), raw_title.to_string(), target)
}

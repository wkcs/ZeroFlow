//! 双核编排协同服务：`OrchestratorService`
//! 整合确定性引擎（`WorkflowEngine`）、ZeroPluginFW 多 Runtime 调度、Hook 守卫、Checker 合规核查、Notifier 通知、看门狗与实时流式协同。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::watch;
use zf_contracts::agent::{normalize_agent_id, parse_agent_markdown, AgentHookConfig, AgentHookKind};
use zf_contracts::dsl::{
    default_outputs_for_kind, find_node_spec, parse_workflow_yaml, resolve_merged_execution_config,
    AgentConfigLayer, ArtifactSpec, EffectiveNodeConfig, NodeKind, NodeSpec, OutputPortSpec,
    RuntimeDefaultsLayer, WorkflowSpec, WorkspaceMergeLayer,
};
use zf_contracts::model::{ArtifactType, RunRole, RunTokenClaims, ThreadStatus};
use zf_contracts::zeroflow_checker::checker::{ArtifactKind, CheckRequest, Severity};
use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};
use zf_contracts::zeroflow_notifier::notifier::{Notification, NotifyKind};
use zf_contracts::zeroflow_runtime::adapter::AgentSession;
use zf_contracts::zeroflow_runtime::types::AgentEvent;
use zf_engine::{render_review_feedback, EngineError, WorkflowEngine};
use zf_host::{RunTokenSigner, ZeroFlowZpfHost};
use zf_store::{
    NewTranscriptItem, NodeRecord, NodeReportRecord, Store, StoreError, TranscriptItemRecord,
};
use zf_vault::DeliverableCompleteness;
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::execenv::{
    prepare_exec_env, ExecEnvError, ExecEnvSpec, ResolvedMcpServer, ResolvedSkillContent,
};
use crate::watchdog::{drain_events_with_watchdog_cancelable, WatchdogError};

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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "entry_kind", rename_all = "snake_case")]
pub enum RecordedWorkEntry {
    Thinking {
        id: String,
        content: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        duration_s: Option<f64>,
    },
    Tool {
        tool: RecordedToolCall,
    },
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub session_id: Option<String>,
    pub final_summary: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub thinking: Option<String>,
    pub thinking_duration_s: Option<f64>,
    pub duration_ms: u64,
    pub interrupted: bool,
    pub tool_calls: Vec<RecordedToolCall>,
    pub work_entries: Vec<RecordedWorkEntry>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeMessageOutcome {
    pub node_key: String,
    pub delivered: String,
    pub status: String,
    pub session_id: Option<String>,
    pub summary: Option<String>,
}

/// 编排监督模式下的节点执行回传载体（节点 Agent 或子工作流编排 Agent 完成后仅回报给直接上级编排 Agent）。
#[derive(Debug, Clone, Serialize)]
pub struct SupervisedRunOutcome {
    pub node_key: String,
    pub parent_orchestrator: String,
    pub kind: String,
    pub status: String,
    pub session_id: Option<String>,
    pub reported: Option<NodeReportRecord>,
    pub deliverable_check: DeliverableCompleteness,
    pub available_outputs: Vec<OutputPortSpec>,
    pub waiting_approval: bool,
    pub summary: Option<String>,
    pub active_output: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchCompletionMode {
    /// 人工直跑单节点或兼容旧测试：执行完后运行退出守卫并自动完成节点。
    AutoComplete,
    /// 编排 Agent 派发监督模式：节点 Agent 完成后返回结构化回传（含交付件完备性检查与选择出口），
    /// 由上一级编排 Agent 核查齐全性后再决定打回同一 Agent 续跑或推进路由。
    OrchestratorSupervised,
}

#[derive(Debug, Clone, Serialize)]
pub struct AgentStreamDelta {
    pub flow_id: String,
    pub channel: String,
    pub node_key: String,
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
    attempt: u32,
    rework_count: u32,
    eff: EffectiveNodeConfig,
    prompt: String,
    depends_on: Vec<String>,
    required_artifacts: Vec<ArtifactSpec>,
    resume_session_id: Option<String>,
    semantic_inactivity_timeout: Duration,
    skip_stop_deliverable_guard: bool,
}

struct ActiveRunHandle {
    cancel_tx: watch::Sender<bool>,
    session: Arc<AgentSession>,
    runtime_id: String,
}

#[derive(Default)]
struct FlowRunState {
    orchestrator: Option<ActiveRunHandle>,
    nodes: HashMap<String, ActiveRunHandle>,
}

#[derive(Clone, Default)]
struct ActiveFlowRuns {
    inner: Arc<StdMutex<HashMap<String, FlowRunState>>>,
}

impl ActiveFlowRuns {
    fn register_orchestrator(
        &self,
        flow_id: &str,
        cancel_tx: watch::Sender<bool>,
        session: Arc<AgentSession>,
        runtime_id: String,
    ) {
        let mut guard = self.inner.lock().unwrap();
        let entry = guard.entry(flow_id.to_string()).or_default();
        entry.orchestrator = Some(ActiveRunHandle {
            cancel_tx,
            session,
            runtime_id,
        });
    }

    fn unregister_orchestrator(&self, flow_id: &str) {
        let mut guard = self.inner.lock().unwrap();
        if let Some(entry) = guard.get_mut(flow_id) {
            entry.orchestrator = None;
            if entry.nodes.is_empty() {
                guard.remove(flow_id);
            }
        }
    }

    fn register_node(
        &self,
        flow_id: &str,
        node_key: &str,
        cancel_tx: watch::Sender<bool>,
        session: Arc<AgentSession>,
        runtime_id: String,
    ) {
        let mut guard = self.inner.lock().unwrap();
        let entry = guard.entry(flow_id.to_string()).or_default();
        entry.nodes.insert(
            node_key.to_string(),
            ActiveRunHandle {
                cancel_tx,
                session,
                runtime_id,
            },
        );
    }

    fn unregister_node(&self, flow_id: &str, node_key: &str) {
        let mut guard = self.inner.lock().unwrap();
        if let Some(entry) = guard.get_mut(flow_id) {
            entry.nodes.remove(node_key);
            if entry.orchestrator.is_none() && entry.nodes.is_empty() {
                guard.remove(flow_id);
            }
        }
    }

    fn is_busy(&self, flow_id: &str) -> bool {
        let guard = self.inner.lock().unwrap();
        guard
            .get(flow_id)
            .is_some_and(|s| s.orchestrator.is_some() || !s.nodes.is_empty())
    }

    fn active_nodes(&self, flow_id: &str) -> Vec<String> {
        let guard = self.inner.lock().unwrap();
        guard
            .get(flow_id)
            .map(|s| {
                let mut keys: Vec<String> = s.nodes.keys().cloned().collect();
                keys.sort();
                keys
            })
            .unwrap_or_default()
    }

    fn active_orchestrator_session(&self, flow_id: &str) -> Option<(Arc<AgentSession>, String)> {
        let guard = self.inner.lock().unwrap();
        guard.get(flow_id).and_then(|s| {
            s.orchestrator
                .as_ref()
                .map(|h| (Arc::clone(&h.session), h.runtime_id.clone()))
        })
    }

    fn active_node_session(
        &self,
        flow_id: &str,
        node_key: &str,
    ) -> Option<(Arc<AgentSession>, String)> {
        let guard = self.inner.lock().unwrap();
        guard.get(flow_id).and_then(|s| {
            s.nodes
                .get(node_key)
                .map(|h| (Arc::clone(&h.session), h.runtime_id.clone()))
        })
    }

    fn signal_cancel_all(&self, flow_id: &str) -> Vec<Arc<AgentSession>> {
        let guard = self.inner.lock().unwrap();
        let mut sessions = Vec::new();
        if let Some(state) = guard.get(flow_id) {
            for handle in state.nodes.values() {
                let _ = handle.cancel_tx.send(true);
                sessions.push(Arc::clone(&handle.session));
            }
            if let Some(orch) = &state.orchestrator {
                let _ = orch.cancel_tx.send(true);
                sessions.push(Arc::clone(&orch.session));
            }
        }
        sessions
    }

    fn signal_cancel_node(&self, flow_id: &str, node_key: &str) -> Option<Arc<AgentSession>> {
        let guard = self.inner.lock().unwrap();
        guard.get(flow_id).and_then(|state| {
            state.nodes.get(node_key).map(|h| {
                let _ = h.cancel_tx.send(true);
                Arc::clone(&h.session)
            })
        })
    }
}

struct ActiveRunGuard {
    runs: ActiveFlowRuns,
    flow_id: String,
    node_key: Option<String>,
}

impl Drop for ActiveRunGuard {
    fn drop(&mut self) {
        match &self.node_key {
            Some(nk) => self.runs.unregister_node(&self.flow_id, nk),
            None => self.runs.unregister_orchestrator(&self.flow_id),
        }
    }
}

#[derive(Clone)]
pub struct OrchestratorService {
    engine: WorkflowEngine,
    zpf_host: Arc<ZeroFlowZpfHost>,
    signer: RunTokenSigner,
    socket_endpoint: String,
    workspace_id: String,
    flow_updated_cb: Option<FlowUpdatedCallback>,
    active_runs: ActiveFlowRuns,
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
            active_runs: ActiveFlowRuns::default(),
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

    pub fn is_flow_busy(&self, flow_id: &str) -> bool {
        if self.active_runs.is_busy(flow_id) {
            return true;
        }
        self.engine
            .store()
            .list_nodes(flow_id)
            .map(|nodes| {
                nodes
                    .iter()
                    .any(|n| n.kind == "task" && n.status == "running")
            })
            .unwrap_or(false)
    }

    pub fn active_node_keys(&self, flow_id: &str) -> Vec<String> {
        self.active_runs.active_nodes(flow_id)
    }

    /// 停止总编排 Agent，并级联中止该工作流当前所有运行中的子节点 Agent。
    pub async fn interrupt_flow(&self, flow_id: &str) -> Result<Vec<String>, OrchestratorError> {
        let sessions = self.active_runs.signal_cancel_all(flow_id);
        for session in sessions {
            let _ = session.interrupt(InvokeOpts::default()).await;
        }
        let interrupted = self.engine.interrupt_running_nodes(flow_id)?;
        self.notify_flow_updated(flow_id);
        Ok(interrupted)
    }

    /// 定向停止某个运行中节点 Agent，并保留其 `resume_session_id` 以供后续恢复。
    pub async fn interrupt_node(
        &self,
        flow_id: &str,
        node_key: &str,
    ) -> Result<NodeRecord, OrchestratorError> {
        if let Some(session) = self.active_runs.signal_cancel_node(flow_id, node_key) {
            let _ = session.interrupt(InvokeOpts::default()).await;
        }
        let updated = self.engine.interrupt_node(flow_id, node_key)?;
        self.notify_flow_updated(flow_id);
        Ok(updated)
    }

    /// 若总编排 Agent 正在运行且底层 Runtime 支持在线追加（`send_followup`），实时插入消息。
    pub async fn send_orchestrator_followup(
        &self,
        flow_id: &str,
        message: &str,
    ) -> Result<bool, OrchestratorError> {
        let Some((session, runtime_id)) = self.active_runs.active_orchestrator_session(flow_id)
        else {
            return Ok(false);
        };
        match session
            .send_followup(message.to_string(), InvokeOpts::default())
            .await
        {
            Ok(WitResult::Ok(())) => {
                self.engine.store().append_transcript_item(&NewTranscriptItem {
                    flow_id,
                    channel: "orchestrator",
                    node_key: None,
                    attempt: 1,
                    role: "human",
                    runtime_id: Some(&runtime_id),
                    model_id: None,
                    content: message,
                    metadata: serde_json::json!({ "steered": true }),
                })?;
                self.notify_flow_updated(flow_id);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// 退回到指定编排消息轮次：先级联中止活动会话，再删除该消息及之后所有编排对话，并清空 `orchestrator_session_id`。
    pub async fn revert_orchestrator_turn(
        &self,
        flow_id: &str,
        transcript_item_id: i64,
    ) -> Result<usize, OrchestratorError> {
        let _ = self.interrupt_flow(flow_id).await?;
        let store = self.engine.store();
        let target = store.get_transcript_item(transcript_item_id)?;
        if target.flow_id != flow_id || target.channel != "orchestrator" {
            return Err(OrchestratorError::Runtime(format!(
                "目标对话记录 `{transcript_item_id}` 不属于工作流 `{flow_id}` 的编排会话"
            )));
        }
        let deleted =
            store.delete_transcript_items_from(flow_id, "orchestrator", transcript_item_id)?;
        store.update_flow_orchestrator_session(flow_id, None)?;
        self.notify_flow_updated(flow_id);
        Ok(deleted)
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
            let items = store.list_transcript_items(flow_id, Some("orchestrator"), None)?;
            let skip = items.len().saturating_sub(6);
            items.into_iter().skip(skip).collect()
        } else {
            Vec::new()
        };

        store.append_transcript_item(&NewTranscriptItem {
            flow_id,
            channel: "orchestrator",
            node_key: None,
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
                "已执行断点恢复扫描（`{}`）：\n- 中断节点：{:?}\n- 待审批项：{:?}\n- 恢复文档：`{}`",
                flow_id,
                plan.interrupted_nodes,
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
            if let Some(dyn_node) = ready_nodes
                .iter()
                .find(|n| n.is_dynamic && !nodes.iter().any(|c| c.parent_node_key.as_deref() == Some(n.node_key.as_str())))
            {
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
            let start_done = nodes
                .iter()
                .find(|n| n.node_key == "start")
                .is_some_and(|n| n.status == "completed");
            let mut history_block = String::new();
            if !recent_history.is_empty() && flow.orchestrator_session_id.is_none() {
                history_block.push_str("\n\n近期对话上下文：\n");
                for h in &recent_history {
                    let snippet: String = h.content.chars().take(600).collect();
                    history_block.push_str(&format!("[{}] {}\n", h.role, snippet));
                }
            }
            let start_hint = if !start_done {
                "\n- 当前处于开始节点，请先调用 `zf_flow_init`（或 `zf flow init --request \"...\"`）初始化工作流状态并将用户的原始请求写入 README.md（禁止直接编辑 README.md），再派发下一个就绪节点；"
            } else {
                ""
            };
            let orch_prompt = format!(
                "当前工作流 `{}` ({}) 状态：`{}`；就绪节点：{:?}；待审批项：{:?}。{}\n\n\
                 [编排执行清单]{}\n\
                 - 派发节点使用 `zf_dispatch_run`，传递用户原始要求与上下文；若目标为工作流节点，其内部节点由该工作流节点的专属编排 Agent 负责；\n\
                 - 节点返回后先检查交付件是否齐全（`deliverable_check` / `zf_artifact_verify`，只检查是否齐全不评内容）；若不齐全，使用 `zf_node_resume` 重新唤醒同一节点 Agent 打回补齐；\n\
                 - 交付件齐全后使用 `zf_node_complete` 按节点选择的出口提交状态（同步更新 README.md）并路由至下一节点；\n\
                 - 推进到 `end` 节点并检查完上一节点产物后，使用 `zf_node_complete` 闭环 `end` 并调用 `zf_flow_archive` 打包归档工作流。\n\n\
                 用户消息：\n{}",
                flow.workflow_name, flow_id, flow.status, ready_keys, pending_aprs, history_block, start_hint, trimmed_msg
            );
            match self
                .run_runtime_target(
                    ExecutionTarget {
                        flow_id,
                        channel: "orchestrator",
                        role: RunRole::Orchestrator,
                        node_key: "_orchestrator",
                        attempt: 1,
                        rework_count: 0,
                        eff: orch_eff,
                        prompt: orch_prompt,
                        depends_on: Vec::new(),
                        required_artifacts: Vec::new(),
                        resume_session_id: flow.orchestrator_session_id.clone(),
                        semantic_inactivity_timeout: Duration::from_secs(1800),
                        skip_stop_deliverable_guard: true,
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
                    meta_map.insert("duration_ms".into(), serde_json::json!(out.duration_ms));
                    if out.interrupted {
                        meta_map.insert("interrupted".into(), serde_json::json!(true));
                    }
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
                    if !out.work_entries.is_empty() {
                        meta_map.insert("work_entries".into(), serde_json::json!(out.work_entries));
                    }
                    metadata_out = serde_json::Value::Object(meta_map);
                    out.final_summary
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| {
                            if out.interrupted {
                                "已中止当前编排响应。".into()
                            } else {
                                "已完成编排会话响应。".into()
                            }
                        })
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

        if node_before.is_dynamic {
            let all_nodes = self.engine.store().list_nodes(flow_id)?;
            let has_children = all_nodes
                .iter()
                .any(|n| n.parent_node_key.as_deref() == Some(node_key));
            if !has_children {
                if let Ok(nspec) = resolve_node_spec(&parse_workflow_yaml(&self.engine.store().get_flow(flow_id)?.workflow_yaml)?, &node_before) {
                    if nspec.plan_source.is_some() {
                        let expanded = self.engine.expand_dynamic_node(flow_id, node_key)?;
                        self.notify_flow_updated(flow_id);
                        if expanded.status == "waiting_approval" {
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
                            final_summary: Some(format!("动态节点状态已更新为 `{}`", expanded.status)),
                            input_tokens: 0,
                            output_tokens: 0,
                            thinking: None,
                            thinking_duration_s: None,
                            duration_ms: 0,
                            interrupted: false,
                            tool_calls: Vec::new(),
                            work_entries: Vec::new(),
                        });
                    }
                }
            }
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

    /// 运行已由确定性引擎处于 `running` 状态的节点（供 GUI 单节点直跑使用，保持自动完结语义）。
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
        let (outcome, _) = self
            .run_dispatched_node_with_mode(
                flow_id,
                node_rec,
                brief,
                runtime_override,
                model_override,
                effort_override,
                semantic_inactivity_timeout,
                on_delta,
                DispatchCompletionMode::AutoComplete,
            )
            .await?;
        Ok(outcome)
    }

    /// 编排 Agent 监督模式执行指定已派发节点（支持普通节点 `task` 与带专属编排 Agent 的子工作流节点 `workflow`）。
    /// 执行完毕后不自动越权推进拓扑，而是将节点上报消息、选择出口与交付件完备性检查原样返回给上一级编排 Agent。
    #[allow(clippy::too_many_arguments)]
    pub async fn run_dispatched_node_supervised(
        &self,
        flow_id: &str,
        node_rec: NodeRecord,
        brief: &str,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<SupervisedRunOutcome, OrchestratorError> {
        let (_, supervised) = self
            .run_dispatched_node_with_mode(
                flow_id,
                node_rec,
                brief,
                None,
                None,
                None,
                semantic_inactivity_timeout,
                on_delta,
                DispatchCompletionMode::OrchestratorSupervised,
            )
            .await?;
        Ok(supervised)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_dispatched_node_with_mode(
        &self,
        flow_id: &str,
        node_rec: NodeRecord,
        brief: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
        mode: DispatchCompletionMode,
    ) -> Result<(RunOutcome, SupervisedRunOutcome), OrchestratorError> {
        let node_key = node_rec.node_key.clone();
        let parent_orchestrator = node_rec
            .parent_node_key
            .clone()
            .unwrap_or_else(|| "_orchestrator".to_string());

        if matches!(node_rec.kind.as_str(), "start" | "end") {
            let updated_node = self.engine.complete_node_with_output(
                flow_id,
                &node_key,
                Some("next"),
                Some(brief),
            )?;
            self.notify_after_node_transition(flow_id, &updated_node.status, &updated_node.node_key)
                .await;
            self.notify_flow_updated(flow_id);
            let check = self
                .engine
                .check_node_deliverables(flow_id, Some(&node_key), false)?;
            let run_out = RunOutcome {
                session_id: None,
                final_summary: Some(format!("控制节点 `{node_key}` 已完成")),
                input_tokens: 0,
                output_tokens: 0,
                thinking: None,
                thinking_duration_s: None,
                duration_ms: 0,
                interrupted: false,
                tool_calls: Vec::new(),
                work_entries: Vec::new(),
            };
            let sup = SupervisedRunOutcome {
                node_key: node_key.clone(),
                parent_orchestrator,
                kind: updated_node.kind.clone(),
                status: updated_node.status.clone(),
                session_id: None,
                reported: None,
                deliverable_check: check,
                available_outputs: updated_node.outputs.clone(),
                waiting_approval: false,
                summary: run_out.final_summary.clone(),
                active_output: updated_node.active_output.clone(),
            };
            return Ok((run_out, sup));
        }

        let store = self.engine.store();
        let flow = store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let nspec = resolve_node_spec(&wf, &node_rec)?;
        let user_request = extract_user_request(&flow.inputs_json);

        let is_workflow_node = node_rec.kind == "workflow";
        let (role, eff, prompt) = if is_workflow_node {
            let eff = self.resolve_sub_orchestrator_effective_config(
                &wf,
                nspec,
                &node_rec,
                runtime_override,
                model_override,
                effort_override,
            )?;
            let all_nodes = store.list_nodes(flow_id)?;
            let all_edges = store.list_edges(flow_id)?;
            let sub_prompt = build_sub_workflow_prompt(
                &node_rec,
                nspec,
                &parent_orchestrator,
                brief,
                user_request.as_deref(),
                &all_nodes,
                &all_edges,
            );
            (RunRole::Orchestrator, eff, sub_prompt)
        } else {
            let agent_ref = node_rec.agent_id.as_deref().or(nspec.agent.as_deref());
            let mut eff = self.resolve_execution_config(
                &wf,
                nspec,
                agent_ref,
                runtime_override,
                model_override,
                effort_override,
            )?;
            if let Some(a) = &node_rec.agent_id {
                eff.agent = Some(a.clone());
            }
            let raw_brief = if brief.trim().is_empty() {
                nspec.prompt_brief.clone().unwrap_or_else(|| {
                    format!("执行节点 `{}` ({})", node_rec.node_key, node_rec.title)
                })
            } else {
                brief.to_string()
            };
            let task_prompt = build_task_node_prompt(
                &node_rec,
                nspec,
                &parent_orchestrator,
                &raw_brief,
                user_request.as_deref(),
            );
            (RunRole::Executor, eff, task_prompt)
        };

        let required_artifacts = nspec.artifacts.clone();
        if let Some(cb) = &on_delta {
            cb(AgentStreamDelta {
                flow_id: flow_id.to_string(),
                channel: "subagent".into(),
                node_key: node_key.clone(),
                role: "status".into(),
                runtime_id: eff.runtime.clone(),
                model_id: eff.model.clone(),
                call_id: None,
                tool_name: None,
                is_error: None,
                content: if is_workflow_node {
                    format!("正在启动子工作流编排 Agent ({})...", eff.runtime)
                } else {
                    format!("正在启动 {}...", eff.runtime)
                },
            });
        }

        let rt_name = eff.runtime.clone();
        let model_name = eff.model.clone();
        let skip_guard =
            is_workflow_node || mode == DispatchCompletionMode::OrchestratorSupervised;
        let outcome = match self
            .run_runtime_target(
                ExecutionTarget {
                    flow_id,
                    channel: "subagent",
                    role,
                    node_key: &node_key,
                    attempt: node_rec.attempts,
                    rework_count: node_rec.rework_count,
                    eff,
                    prompt,
                    depends_on: node_rec.depends_on.clone(),
                    required_artifacts: required_artifacts.clone(),
                    resume_session_id: node_rec.resume_session_id.clone(),
                    semantic_inactivity_timeout,
                    skip_stop_deliverable_guard: skip_guard,
                },
                on_delta.clone(),
            )
            .await
        {
            Ok(out) => out,
            Err(e) => {
                let is_cancelled = matches!(e, OrchestratorError::Watchdog(WatchdogError::Cancelled));
                let err_msg = if is_cancelled {
                    "节点执行已被用户或编排中枢中止".to_string()
                } else {
                    format!("执行失败：{e}")
                };
                if let Some(cb) = &on_delta {
                    cb(AgentStreamDelta {
                        flow_id: flow_id.to_string(),
                        channel: "subagent".into(),
                        node_key: node_key.clone(),
                        role: "system".into(),
                        runtime_id: rt_name.clone(),
                        model_id: model_name.clone(),
                        call_id: None,
                        tool_name: None,
                        is_error: Some(!is_cancelled),
                        content: err_msg.clone(),
                    });
                }
                let _ = store.append_transcript_item(&NewTranscriptItem {
                    flow_id,
                    channel: "subagent",
                    node_key: Some(&node_key),
                    attempt: node_rec.attempts,
                    role: "system",
                    runtime_id: Some(&rt_name),
                    model_id: model_name.as_deref(),
                    content: &err_msg,
                    metadata: serde_json::json!({ "is_error": !is_cancelled, "interrupted": is_cancelled }),
                });
                if is_cancelled {
                    let _ = self.engine.interrupt_node(flow_id, &node_key);
                } else {
                    let _ = self.engine.mark_node_failed(flow_id, &node_key, &err_msg);
                }
                self.notify_flow_updated(flow_id);
                return Err(e);
            }
        };

        self.run_checkers_for_target(flow_id, &node_key, &required_artifacts)
            .await?;

        let has_open_apr = store
            .list_approvals(flow_id)?
            .iter()
            .any(|a| a.node_key == node_key && format!("{:?}", a.status) == "Pending");
        let last_report = store.get_node_report(flow_id, &node_key).ok().flatten();

        if mode == DispatchCompletionMode::AutoComplete {
            if !has_open_apr && !is_workflow_node {
                let chosen_out = last_report
                    .as_ref()
                    .map(|r| r.output.as_str())
                    .unwrap_or("next");
                let summary_ref = last_report
                    .as_ref()
                    .map(|r| r.summary.as_str())
                    .or(outcome.final_summary.as_deref());
                let updated_node = self.engine.complete_node_with_output(
                    flow_id,
                    &node_key,
                    Some(chosen_out),
                    summary_ref,
                )?;
                self.notify_after_node_transition(
                    flow_id,
                    &updated_node.status,
                    &updated_node.node_key,
                )
                .await;
            } else if has_open_apr {
                self.broadcast_notification(
                    NotifyKind::ApprovalRequested,
                    flow_id,
                    format!("节点 `{node_key}` 等待审批"),
                    "存在未处理的 AI 提问或权限申请",
                    None,
                )
                .await;
            }
        } else if has_open_apr {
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

        let updated_rec = store.get_node(flow_id, &node_key)?;
        let deliverable_check =
            self.engine
                .check_node_deliverables(flow_id, Some(&node_key), false)?;
        let waiting_approval = has_open_apr
            || updated_rec.status == "waiting_for_approval"
            || updated_rec.status == "waiting_review";
        let summary = last_report
            .as_ref()
            .map(|r| r.summary.clone())
            .or_else(|| outcome.final_summary.clone())
            .or_else(|| updated_rec.last_summary.clone());

        let supervised = SupervisedRunOutcome {
            node_key: node_key.clone(),
            parent_orchestrator,
            kind: updated_rec.kind.clone(),
            status: updated_rec.status.clone(),
            session_id: outcome
                .session_id
                .clone()
                .or_else(|| updated_rec.resume_session_id.clone()),
            reported: last_report,
            deliverable_check,
            available_outputs: updated_rec.outputs.clone(),
            waiting_approval,
            summary,
            active_output: updated_rec.active_output.clone(),
        };

        Ok((outcome, supervised))
    }

    /// 编排 Agent 唤醒同一节点 Agent 会话（用于交付件不齐全打回续跑、中断恢复或追问补充）。
    pub async fn resume_node_supervised(
        &self,
        flow_id: &str,
        node_key: &str,
        message: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<SupervisedRunOutcome, OrchestratorError> {
        let store = self.engine.store();
        let cur = store.get_node(flow_id, node_key)?;
        let mut node_rec = if cur.status != "running" {
            let dispatched = self.engine.dispatch_node(flow_id, node_key)?;
            self.notify_flow_updated(flow_id);
            dispatched
        } else {
            let mut updated = cur;
            updated.attempts += 1;
            store.upsert_node(&updated)?;
            updated
        };
        if node_rec.resume_session_id.is_none() {
            if let Ok(latest) = store.get_node(flow_id, node_key) {
                node_rec.resume_session_id = latest.resume_session_id;
            }
        }
        let brief = message
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("请基于既有进度与上下文继续完成当前节点任务，补齐缺失交付件并通过 `zf node report` 重新上报。");
        self.run_dispatched_node_supervised(
            flow_id,
            node_rec,
            brief,
            semantic_inactivity_timeout,
            on_delta,
        )
        .await
    }

    /// 编排监督模式下向节点 Agent 发送消息：在线优先 steer，否则以原会话句柄恢复续跑。
    pub async fn send_message_to_node_supervised(
        &self,
        flow_id: &str,
        node_key: &str,
        message: &str,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<SupervisedRunOutcome, OrchestratorError> {
        if let Some((session, runtime_id)) = self.active_runs.active_node_session(flow_id, node_key)
        {
            if let Ok(WitResult::Ok(())) = session
                .send_followup(message.to_string(), InvokeOpts::default())
                .await
            {
                self.engine.store().append_transcript_item(&NewTranscriptItem {
                    flow_id,
                    channel: "subagent",
                    node_key: Some(node_key),
                    attempt: 1,
                    role: "human",
                    runtime_id: Some(&runtime_id),
                    model_id: None,
                    content: message,
                    metadata: serde_json::json!({ "steered": true }),
                })?;
                let rec = self.engine.store().get_node(flow_id, node_key)?;
                let check = self
                    .engine
                    .check_node_deliverables(flow_id, Some(node_key), false)?;
                let reported = self
                    .engine
                    .store()
                    .get_node_report(flow_id, node_key)
                    .ok()
                    .flatten();
                self.notify_flow_updated(flow_id);
                return Ok(SupervisedRunOutcome {
                    node_key: node_key.to_string(),
                    parent_orchestrator: rec
                        .parent_node_key
                        .clone()
                        .unwrap_or_else(|| "_orchestrator".into()),
                    kind: rec.kind,
                    status: rec.status,
                    session_id: rec.resume_session_id,
                    reported,
                    deliverable_check: check,
                    available_outputs: rec.outputs,
                    waiting_approval: false,
                    summary: rec.last_summary,
                    active_output: rec.active_output,
                });
            }
        }
        self.resume_node_supervised(
            flow_id,
            node_key,
            Some(message),
            semantic_inactivity_timeout,
            on_delta,
        )
        .await
    }

    /// 恢复指定节点 Agent 的历史会话（`--resume` / Codex thread resume）。
    pub async fn resume_node_streaming(
        &self,
        flow_id: &str,
        node_key: &str,
        message: Option<&str>,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<RunOutcome, OrchestratorError> {
        let store = self.engine.store();
        let cur = store.get_node(flow_id, node_key)?;
        let node_rec = if cur.status != "running" {
            let dispatched = self.engine.dispatch_node(flow_id, node_key)?;
            self.notify_flow_updated(flow_id);
            dispatched
        } else {
            cur
        };
        let brief = message
            .filter(|m| !m.trim().is_empty())
            .unwrap_or("请基于既有进度与上下文继续完成当前节点任务。");
        self.run_dispatched_node_streaming(
            flow_id,
            node_rec,
            brief,
            None,
            None,
            None,
            semantic_inactivity_timeout,
            on_delta,
        )
        .await
    }

    /// 向指定节点 Agent 发送消息：若节点正在运行且支持在线追加，则直接实时注入；否则以恢复会话方式续跑。
    pub async fn send_message_to_node(
        &self,
        flow_id: &str,
        node_key: &str,
        message: &str,
        semantic_inactivity_timeout: Duration,
        on_delta: Option<AgentDeltaCallback>,
    ) -> Result<NodeMessageOutcome, OrchestratorError> {
        if let Some((session, runtime_id)) = self.active_runs.active_node_session(flow_id, node_key)
        {
            if let Ok(WitResult::Ok(())) = session
                .send_followup(message.to_string(), InvokeOpts::default())
                .await
            {
                self.engine.store().append_transcript_item(&NewTranscriptItem {
                    flow_id,
                    channel: "subagent",
                    node_key: Some(node_key),
                    attempt: 1,
                    role: "human",
                    runtime_id: Some(&runtime_id),
                    model_id: None,
                    content: message,
                    metadata: serde_json::json!({ "steered": true }),
                })?;
                let rec = self.engine.store().get_node(flow_id, node_key)?;
                self.notify_flow_updated(flow_id);
                return Ok(NodeMessageOutcome {
                    node_key: node_key.to_string(),
                    delivered: "live_followup".to_string(),
                    status: rec.status,
                    session_id: rec.resume_session_id,
                    summary: rec.last_summary,
                });
            }
        }
        let out = self
            .resume_node_streaming(
                flow_id,
                node_key,
                Some(message),
                semantic_inactivity_timeout,
                on_delta,
            )
            .await?;
        let rec = self.engine.store().get_node(flow_id, node_key)?;
        Ok(NodeMessageOutcome {
            node_key: node_key.to_string(),
            delivered: "resumed_session".to_string(),
            status: rec.status,
            session_id: out.session_id.or(rec.resume_session_id),
            summary: out.final_summary.or(rec.last_summary),
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_execution_config(
        &self,
        wf: &WorkflowSpec,
        nspec: &NodeSpec,
        agent_ref: Option<&str>,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<EffectiveNodeConfig, OrchestratorError> {
        let store = self.engine.store();
        let ws_layer = store
            .get_workspace(&self.workspace_id)?
            .map(workspace_to_merge_layer);
        let agent_layer = load_agent_layer(store, self.engine.template_root(), agent_ref);

        let prelim_rt = runtime_override
            .map(ToString::to_string)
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
    ) -> Result<EffectiveNodeConfig, OrchestratorError> {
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
            kind: NodeKind::Task,
            dynamic: false,
            depends_on: Vec::new(),
            outputs: default_outputs_for_kind(NodeKind::Task),
            workflow: None,
            when: None,
            agent: Some(wf.orchestrator.agent.clone()),
            runtime: wf.orchestrator.runtime.clone(),
            model: wf.orchestrator.model.clone(),
            reasoning_effort: wf.orchestrator.reasoning_effort.clone(),
            skills: vec![
                "zf-orchestration-protocol".into(),
                "zf-resume-recovery".into(),
            ],
            hooks: Vec::new(),
            mcp: Vec::new(),
            cli: Vec::new(),
            env: Default::default(),
            worktree: zf_contracts::dsl::WorktreeMode::Inherit,
            artifacts: Vec::new(),
            review_gate: None,
            on_failure: None,
            plan_source: None,
            constraints: None,
            join_policy: zf_contracts::dsl::JoinPolicy::AllSuccess,
            prompt_brief: None,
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

    #[allow(clippy::too_many_arguments)]
    fn resolve_sub_orchestrator_effective_config(
        &self,
        wf: &WorkflowSpec,
        nspec: &NodeSpec,
        node_rec: &NodeRecord,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<EffectiveNodeConfig, OrchestratorError> {
        let store = self.engine.store();
        let ws_layer = store
            .get_workspace(&self.workspace_id)?
            .map(workspace_to_merge_layer);
        let sub_orch = nspec.workflow.as_ref().and_then(|s| s.orchestrator.as_ref());
        let agent_ref = node_rec
            .agent_id
            .as_deref()
            .or_else(|| sub_orch.map(|o| o.agent.as_str()))
            .or(nspec.agent.as_deref())
            .unwrap_or("builtins/agents/sub-orchestrator.md");
        let agent_layer = load_agent_layer(store, self.engine.template_root(), Some(agent_ref));

        let mut skills = vec![
            "zf-orchestration-protocol".to_string(),
            "zf-resume-recovery".to_string(),
        ];
        if nspec.dynamic {
            skills.push("zf-dynamic-planning".to_string());
        }
        for s in &nspec.skills {
            if !skills.contains(s) {
                skills.push(s.clone());
            }
        }

        let synth_node = NodeSpec {
            id: nspec.id.clone(),
            order: nspec.order,
            name: nspec.name.clone(),
            kind: NodeKind::Workflow,
            dynamic: nspec.dynamic,
            depends_on: nspec.depends_on.clone(),
            outputs: nspec.outputs.clone(),
            workflow: None,
            when: None,
            agent: Some(agent_ref.to_string()),
            runtime: sub_orch
                .and_then(|o| o.runtime.clone())
                .or_else(|| node_rec.runtime_id.clone())
                .or_else(|| nspec.runtime.clone())
                .or_else(|| wf.orchestrator.runtime.clone()),
            model: sub_orch
                .and_then(|o| o.model.clone())
                .or_else(|| node_rec.model_id.clone())
                .or_else(|| nspec.model.clone())
                .or_else(|| wf.orchestrator.model.clone()),
            reasoning_effort: sub_orch
                .and_then(|o| o.reasoning_effort.clone())
                .or_else(|| nspec.reasoning_effort.clone())
                .or_else(|| wf.orchestrator.reasoning_effort.clone()),
            skills,
            hooks: nspec.hooks.clone(),
            mcp: nspec.mcp.clone(),
            cli: nspec.cli.clone(),
            env: nspec.env.clone(),
            worktree: nspec.worktree,
            artifacts: nspec.artifacts.clone(),
            review_gate: None,
            on_failure: None,
            plan_source: nspec.plan_source.clone(),
            constraints: nspec.constraints.clone(),
            join_policy: nspec.join_policy,
            prompt_brief: nspec.prompt_brief.clone(),
        };

        let prelim_rt = runtime_override
            .map(ToString::to_string)
            .or_else(|| synth_node.runtime.clone())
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
        let t0 = Instant::now();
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
            WitResult::Ok(s) => Arc::new(s),
            WitResult::Err(err) => return Err(OrchestratorError::Runtime(err)),
        };

        let rx = session
            .events(InvokeOpts::default())
            .await
            .map_err(|e| OrchestratorError::Runtime(e.to_string()))?;

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let _active_guard = if target.channel == "orchestrator" {
            self.active_runs.register_orchestrator(
                target.flow_id,
                cancel_tx,
                Arc::clone(&session),
                target.eff.runtime.clone(),
            );
            ActiveRunGuard {
                runs: self.active_runs.clone(),
                flow_id: target.flow_id.to_string(),
                node_key: None,
            }
        } else {
            self.active_runs.register_node(
                target.flow_id,
                target.node_key,
                cancel_tx,
                Arc::clone(&session),
                target.eff.runtime.clone(),
            );
            ActiveRunGuard {
                runs: self.active_runs.clone(),
                flow_id: target.flow_id.to_string(),
                node_key: Some(target.node_key.to_string()),
            }
        };

        let mut outcome = RunOutcome {
            session_id: None,
            final_summary: None,
            input_tokens: 0,
            output_tokens: 0,
            thinking: None,
            thinking_duration_s: None,
            duration_ms: 0,
            interrupted: false,
            tool_calls: Vec::new(),
            work_entries: Vec::new(),
        };
        let mut recorded_events: Vec<(String, String)> = Vec::new();
        let mut tool_calls_to_audit: Vec<(String, String)> = Vec::new();
        let mut thinking_buf = String::new();
        let mut thinking_started_at: Option<Instant> = None;
        let mut thinking_ended_at: Option<Instant> = None;
        let mut recorded_tools: Vec<RecordedToolCall> = Vec::new();
        let mut recorded_work: Vec<RecordedWorkEntry> = Vec::new();
        let mut active_work_thinking_started: Option<Instant> = None;
        let mut tool_start_times: HashMap<String, Instant> = HashMap::new();

        let flow_id_owned = target.flow_id.to_string();
        let channel_owned = target.channel.to_string();
        let node_key_owned = target.node_key.to_string();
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

        let drain_res = drain_events_with_watchdog_cancelable(
            &session,
            rx,
            target.semantic_inactivity_timeout,
            Duration::from_secs(1800),
            cancel_rx,
            |ev| match ev {
                AgentEvent::SessionBound(sid) => {
                    outcome.session_id = Some(sid.clone());
                    if channel_owned == "orchestrator" {
                        let _ = store.update_flow_orchestrator_session(&flow_id_owned, Some(sid));
                    } else if channel_owned == "subagent" {
                        let _ = self.engine.set_node_session_id(
                            &flow_id_owned,
                            &node_key_owned,
                            Some(sid),
                        );
                    }
                }
                AgentEvent::ThinkingDelta(t) => {
                    if thinking_started_at.is_none() {
                        thinking_started_at = Some(Instant::now());
                    }
                    thinking_buf.push_str(&t);
                    if let Some(RecordedWorkEntry::Thinking { content, .. }) =
                        recorded_work.last_mut()
                    {
                        content.push_str(&t);
                    } else {
                        active_work_thinking_started = Some(Instant::now());
                        recorded_work.push(RecordedWorkEntry::Thinking {
                            id: format!("th-{}", recorded_work.len() + 1),
                            content: t.clone(),
                            duration_s: None,
                        });
                    }
                    emit_delta("thinking", None, None, None, t.clone());
                    recorded_events.push(("thinking".into(), t.clone()));
                }
                AgentEvent::TextDelta(t) => {
                    if thinking_started_at.is_some() && thinking_ended_at.is_none() {
                        thinking_ended_at = Some(Instant::now());
                    }
                    if let Some(RecordedWorkEntry::Thinking { duration_s, .. }) =
                        recorded_work.last_mut()
                    {
                        if duration_s.is_none() {
                            if let Some(st) = active_work_thinking_started.take() {
                                *duration_s = Some(st.elapsed().as_secs_f64());
                            }
                        }
                    }
                    emit_delta("assistant", None, None, None, t.clone());
                    recorded_events.push(("assistant".into(), t.clone()));
                }
                AgentEvent::ToolStarted((cid, spec)) => {
                    if let Some(RecordedWorkEntry::Thinking { duration_s, .. }) =
                        recorded_work.last_mut()
                    {
                        if duration_s.is_none() {
                            if let Some(st) = active_work_thinking_started.take() {
                                *duration_s = Some(st.elapsed().as_secs_f64());
                            }
                        }
                    }
                    let (kind, title, target_str) = parse_tool_spec(&spec);
                    tool_start_times.insert(cid.clone(), Instant::now());
                    let tc = RecordedToolCall {
                        id: cid.clone(),
                        kind,
                        title: title.clone(),
                        target: target_str.clone(),
                        status: "running".into(),
                        duration_ms: None,
                        output: None,
                    };
                    recorded_tools.push(tc.clone());
                    recorded_work.push(RecordedWorkEntry::Tool { tool: tc });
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
                    let next_status = if *is_err { "error" } else { "done" }.to_string();
                    if let Some(tc) = recorded_tools.iter_mut().rev().find(|t| t.id == *cid) {
                        tc.status = next_status.clone();
                        tc.duration_ms = dur_ms;
                        if !truncated_out.trim().is_empty() {
                            tc.output = Some(truncated_out.clone());
                        }
                    }
                    if let Some(RecordedWorkEntry::Tool { tool: tc }) = recorded_work
                        .iter_mut()
                        .rev()
                        .find(|w| matches!(w, RecordedWorkEntry::Tool { tool } if tool.id == *cid))
                    {
                        tc.status = next_status;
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
        .await;

        let cancelled = match drain_res {
            Ok(()) => false,
            Err(WatchdogError::Cancelled) => {
                outcome.interrupted = true;
                true
            }
            Err(e) => return Err(OrchestratorError::Watchdog(e)),
        };

        outcome.duration_ms = t0.elapsed().as_millis() as u64;
        if !thinking_buf.trim().is_empty() {
            outcome.thinking = Some(thinking_buf);
            if let Some(start) = thinking_started_at {
                let end = thinking_ended_at.unwrap_or_else(Instant::now);
                outcome.thinking_duration_s = Some(end.saturating_duration_since(start).as_secs_f64());
            }
        }
        outcome.tool_calls = recorded_tools;
        outcome.work_entries = recorded_work;

        let hctx = HookContext {
            flow_id: target.flow_id.to_string(),
            node_id: target.node_key.to_string(),
            step_id: None,
            agent_id: target.eff.agent.clone().unwrap_or_else(|| "executor".into()),
            runtime_id: target.eff.runtime.clone(),
            workspace_root: self.engine.workspace_root().display().to_string(),
        };

        if !cancelled {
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
                    attempt: target.attempt,
                    role: &role,
                    runtime_id: Some(&target.eff.runtime),
                    model_id: target.eff.model.as_deref(),
                    content: &content,
                    metadata: serde_json::json!({ "session_id": outcome.session_id, "interrupted": cancelled }),
                })?;
            }
        }
        if outcome.final_summary.is_none() && !text_collected.is_empty() {
            outcome.final_summary = Some(text_collected);
        }

        if cancelled {
            if target.channel != "orchestrator" {
                return Err(OrchestratorError::Watchdog(WatchdogError::Cancelled));
            }
            return Ok(outcome);
        }

        // 退出前守卫 (`before_stop`)：在非编排监督直跑模式下，核查是否仍缺失必填交付件且无挂起审批单；
        // 在编排监督模式下交由上一级编排 Agent 核查齐全性并决定是否打回同一节点 Agent 继续补齐。
        if !target.skip_stop_deliverable_guard {
            let registered: Vec<_> = store
                .list_artifact_versions(target.flow_id)?
                .into_iter()
                .map(|a| a.artifact_key)
                .collect();
            let pending_arts: Vec<String> = target
                .required_artifacts
                .iter()
                .filter(|a| a.required)
                .map(|a| format!("{}.{}", target.node_key, a.name))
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
        }

        Ok(outcome)
    }

    async fn run_checkers_for_target(
        &self,
        flow_id: &str,
        node_key: &str,
        artifact_specs: &[ArtifactSpec],
    ) -> Result<(), OrchestratorError> {
        let Ok(checkers) = self.zpf_host.checker_clients() else {
            return Ok(());
        };
        if checkers.is_empty() {
            return Ok(());
        }
        let store = self.engine.store();
        let flow_dir = self.engine.vault().flow_dir(flow_id);

        for spec in artifact_specs {
            let key = format!("{node_key}.{}", spec.name);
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

fn extract_user_request(inputs_json: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(inputs_json).ok()?;
    for key in ["user_request", "requirement", "bug_report"] {
        if let Some(s) = val.get(key).and_then(|v| v.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn build_task_node_prompt(
    node_rec: &NodeRecord,
    nspec: &NodeSpec,
    parent_orchestrator: &str,
    brief: &str,
    user_request: Option<&str>,
) -> String {
    let mut out = String::new();
    // 保留原始指令在最前（兼容 ZeroRuntime `[SIM:...]` 仿真指令按行解析）
    out.push_str(brief);
    out.push_str("\n\n---\n### ZeroFlow 节点执行上下文\n");
    out.push_str(&format!(
        "- **当前节点**：`{}` ({})\n- **上一级编排 Agent（唯一回报对象）**：`{}`\n",
        node_rec.node_key, node_rec.title, parent_orchestrator
    ));
    if let Some(req) = user_request {
        out.push_str(&format!("- **用户原始任务要求**：\n  {}\n", req.replace('\n', "\n  ")));
    }
    if !nspec.artifacts.is_empty() {
        out.push_str("- **节点要求交付件**：\n");
        for a in &nspec.artifacts {
            let req_tag = if a.required { "必填" } else { "可选" };
            let tpl = a
                .template
                .as_deref()
                .map(|t| format!(", template={t}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "  - `{}` ({:?}, {}, path=`{}`{})\n",
                a.name, a.artifact_type, req_tag, a.path, tpl
            ));
        }
    }
    if !node_rec.outputs.is_empty() {
        let ports: Vec<String> = node_rec
            .outputs
            .iter()
            .map(|o| format!("`{}` ({})", o.id, o.label))
            .collect();
        out.push_str(&format!("- **可选完成出口**：{}\n", ports.join(" / ")));
    }
    out.push_str(
        "- **标准收口动作**：启动后请先调用 `zf flow status` 与 `zf node info` 确认上下文；完成工作后通过 `zf artifact register` 登记全部必填交付件，最后务必调用 `zf node report --output <出口> --summary \"<交付内容摘要>\"`（或 MCP `zf_node_report`）向直接派发你的编排 Agent 上报完成消息、交付内容及选择的出口。\n",
    );
    out
}

fn build_sub_workflow_prompt(
    node_rec: &NodeRecord,
    nspec: &NodeSpec,
    parent_orchestrator: &str,
    brief: &str,
    user_request: Option<&str>,
    all_nodes: &[NodeRecord],
    all_edges: &[zf_store::EdgeRecord],
) -> String {
    let mut out = String::new();
    out.push_str(brief);
    out.push_str("\n\n---\n### ZeroFlow 子工作流编排上下文\n");
    out.push_str(&format!(
        "- **负责工作流节点**：`{}` ({})\n- **上一级编排 Agent（唯一回报对象）**：`{}`\n- **动态拆分模式**：`{}`{}\n",
        node_rec.node_key,
        node_rec.title,
        parent_orchestrator,
        nspec.dynamic,
        nspec
            .plan_source
            .as_deref()
            .map(|p| format!("（上游计划来源：`{p}`）"))
            .unwrap_or_default()
    ));
    if let Some(req) = user_request {
        out.push_str(&format!("- **用户原始任务要求**：\n  {}\n", req.replace('\n', "\n  ")));
    }
    let children: Vec<&NodeRecord> = all_nodes
        .iter()
        .filter(|n| n.parent_node_key.as_deref() == Some(node_rec.node_key.as_str()))
        .collect();
    if !children.is_empty() {
        out.push_str("- **内部子节点列表**：\n");
        for c in &children {
            out.push_str(&format!(
                "  - `{}` ({}, kind=`{}`, status=`{}`)\n",
                c.node_key, c.title, c.kind, c.status
            ));
        }
    }
    let scoped_edges: Vec<_> = all_edges
        .iter()
        .filter(|e| e.scope_node_key.as_deref() == Some(node_rec.node_key.as_str()))
        .collect();
    if !scoped_edges.is_empty() {
        out.push_str("- **内部路由边**：\n");
        for e in &scoped_edges {
            out.push_str(&format!(
                "  - `{}`:[{}] -> `{}`\n",
                e.source_key, e.source_output, e.target_key
            ));
        }
    }
    if !node_rec.outputs.is_empty() {
        let ports: Vec<String> = node_rec
            .outputs
            .iter()
            .map(|o| format!("`{}` ({})", o.id, o.label))
            .collect();
        out.push_str(&format!("- **本子工作流出口**：{}\n", ports.join(" / ")));
    }
    out.push_str(&format!(
        "- **子工作流编排铁律**：\n\
           1. 你仅负责编排 `{}` 内部子节点，严禁越权操作外部节点或调用 `zf flow archive`；\n\
           2. 先调用 `zf flow init --request \"...\"` 初始化内部开始节点（若为 dynamic 节点，先召回上游计划并调用 `zf dispatch split` / `zf dispatch expand`）；\n\
           3. 依次派发内部就绪节点，收到返回后只检查交付件是否齐全（`zf artifact verify`）；缺失则用 `zf dispatch resume` 唤醒同一子节点 Agent 补齐，齐全则用 `zf dispatch complete` 更新状态并按选择出口路由；\n\
           4. 当内部 `{}/end` 完成后，调用 `zf node report --output <出口> --summary \"<子工作流交付摘要>\"` 仅向直接上级 `{}` 回报。\n",
        node_rec.node_key, node_rec.node_key, parent_orchestrator
    ));
    out
}

fn resolve_node_spec<'a>(
    wf: &'a WorkflowSpec,
    node_rec: &zf_store::NodeRecord,
) -> Result<&'a NodeSpec, OrchestratorError> {
    find_node_spec(wf, &node_rec.node_key)
        .or_else(|| {
            node_rec
                .parent_node_key
                .as_deref()
                .and_then(|p| find_node_spec(wf, p))
        })
        .ok_or_else(|| OrchestratorError::Runtime(format!("未知节点 `{}`", node_rec.node_key)))
}

fn build_rework_context(
    store: &zf_store::Store,
    flow_id: &str,
    node_key: &str,
    rework_count: u32,
) -> Result<Option<String>, StoreError> {
    let node_prefix = format!("{node_key}.");
    let open_threads: Vec<_> = store
        .list_review_threads(flow_id, None)?
        .into_iter()
        .filter(|t| t.status == ThreadStatus::Open && t.artifact_key.starts_with(&node_prefix))
        .collect();

    if open_threads.is_empty() && rework_count == 0 {
        return Ok(None);
    }

    let mut sections = Vec::new();
    if rework_count > 0 {
        sections.push(format!(
            "注意：目标 `{node_key}` 当前处于第 {rework_count} 次定向返工，请务必修复以下问题后重新登记新版本交付件。"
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
    eff: &EffectiveNodeConfig,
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
) -> Result<EffectiveNodeConfig, OrchestratorError> {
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
        edges: Vec::new(),
    };
    let synth_node = NodeSpec {
        id: "preview-node".into(),
        order: 1,
        name: "Preview".into(),
        kind: NodeKind::Task,
        dynamic: false,
        depends_on: Vec::new(),
        outputs: default_outputs_for_kind(NodeKind::Task),
        workflow: None,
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
        artifacts: Vec::new(),
        review_gate: None,
        on_failure: None,
        plan_source: None,
        constraints: None,
        join_policy: zf_contracts::dsl::JoinPolicy::AllSuccess,
        prompt_brief: None,
    };

    Ok(resolve_merged_execution_config(
        ws_layer.as_ref(),
        rt_defaults.as_ref(),
        &empty_wf,
        &synth_node,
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

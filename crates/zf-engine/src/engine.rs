//! 确定性 DAG 工作流编排引擎：`WorkflowEngine`。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::Duration;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zf_contracts::dsl::{
    parse_workflow_yaml, resolve_effective_step_config, serialize_workflow_yaml, validate_workflow,
    ArtifactSpec, NodeMode, NodeSpec, WorkflowSpec,
};
use zf_contracts::expr::eval_bool;
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, FlowStatus, NodeStatus,
    PlanGateTaskSummary, StepStatus,
};
use zf_contracts::plan::{extract_plan_from_markdown, render_task_template, validate_plan, DynamicPlan, PlanError};
use zf_store::{
    ArtifactVersionRecord, FlowRecord, NodeRecord, StepRecord, Store, StoreError, WorkspaceRecord,
};
use zf_vault::{ArtifactVault, RegisterInput, VaultError, WorkspaceToml};

use crate::approval::{ApprovalError, ApprovalHub, SubmitOutcome, WaitOutcome};
use crate::decider::{
    ensure_flow_transition, ensure_node_transition, ensure_rework_budget, ensure_step_transition,
    flow_status_str, node_status_str, parse_flow_status, parse_node_status, parse_step_status,
    step_status_str, DeciderError,
};

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("DSL 错误: {0}")]
    Dsl(#[from] zf_contracts::dsl::DslError),
    #[error("Plan 错误: {0}")]
    Plan(#[from] PlanError),
    #[error("存储错误: {0}")]
    Store(#[from] StoreError),
    #[error("金库错误: {0}")]
    Vault(#[from] VaultError),
    #[error("状态机错误: {0}")]
    Decider(#[from] DeciderError),
    #[error("审批错误: {0}")]
    Approval(#[from] ApprovalError),
    #[error("条件表达式错误: {0}")]
    Expr(#[from] zf_contracts::expr::ExprError),
    #[error("操作被拒绝: {0}")]
    Rejected(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryPlan {
    pub flow_id: String,
    pub status: String,
    pub interrupted_steps: Vec<String>,
    pub pending_approvals: Vec<String>,
    pub resume_markdown_path: PathBuf,
}

#[derive(Debug, Clone)]
pub struct RegisterArtifactParams<'a> {
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub step_key: Option<&'a str>,
    pub artifact_name: &'a str,
    pub from_path: Option<PathBuf>,
    pub from_git: bool,
    pub registered_by: &'a str,
}

#[derive(Debug, Clone)]
pub struct HotWaitApprovalParams<'a> {
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub step_key: Option<&'a str>,
    pub kind: ApprovalKind,
    pub payload: ApprovalPayload,
    pub resume_session_id: Option<&'a str>,
    pub hot_wait: Duration,
}

#[derive(Clone)]
pub struct WorkflowEngine {
    workspace_id: String,
    workspace_root: PathBuf,
    template_root: PathBuf,
    store: Store,
    vault: ArtifactVault,
    approvals: ApprovalHub,
}

impl WorkflowEngine {
    pub fn new(
        workspace_id: impl Into<String>,
        workspace_name: impl Into<String>,
        workspace_root: impl Into<PathBuf>,
        template_root: impl Into<PathBuf>,
        store: Store,
    ) -> Result<Self, EngineError> {
        let workspace_id = workspace_id.into();
        let workspace_name = workspace_name.into();
        let workspace_root = workspace_root.into();
        let template_root = template_root.into();

        let existing_ws = store.get_workspace(&workspace_id)?;
        let ws = match existing_ws {
            Some(mut cur) => {
                cur.name = workspace_name.clone();
                cur.root_path = workspace_root.display().to_string();
                cur
            }
            None => WorkspaceRecord {
                id: workspace_id.clone(),
                name: workspace_name.clone(),
                root_path: workspace_root.display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: Vec::new(),
                mcps: vec!["zeroflow-core".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                created_at: Utc::now().to_rfc3339(),
            },
        };
        store.upsert_workspace(&ws)?;

        let vault = ArtifactVault::new(&workspace_root, store.clone());
        vault.init_workspace(&WorkspaceToml {
            schema: 1,
            workspace_id: ws.id.clone(),
            name: ws.name.clone(),
            default_runtime: ws.default_runtime.clone(),
            default_model: ws.default_model.clone(),
            default_reasoning_effort: ws.default_reasoning_effort.clone(),
            max_concurrency: ws.max_concurrency,
            skills: ws.skills.clone(),
            mcps: ws.mcps.clone(),
            hooks: ws.hooks.clone(),
            cli_tools: ws.cli_tools.clone(),
        })?;

        let approvals = ApprovalHub::new(store.clone());
        Ok(Self {
            workspace_id,
            workspace_root,
            template_root,
            store,
            vault,
            approvals,
        })
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn vault(&self) -> &ArtifactVault {
        &self.vault
    }

    pub fn approvals(&self) -> &ApprovalHub {
        &self.approvals
    }

    pub fn template_root(&self) -> &PathBuf {
        &self.template_root
    }

    /// 创建并启动工作流实例，初始化 `.zeroflow/flows/<flow_id>/` 并解锁入口就绪节点。
    pub fn start_flow(
        &self,
        flow_id: &str,
        workflow_yaml: &str,
        inputs: serde_json::Value,
    ) -> Result<FlowRecord, EngineError> {
        let wf = parse_workflow_yaml(workflow_yaml)?;
        let now = Utc::now().to_rfc3339();
        let flow = FlowRecord {
            flow_id: flow_id.to_string(),
            workspace_id: self.workspace_id.clone(),
            workflow_id: wf.id.clone(),
            workflow_name: wf.name.clone(),
            workflow_version: wf.version.clone(),
            status: flow_status_str(FlowStatus::Running).to_string(),
            workflow_yaml: workflow_yaml.to_string(),
            inputs_json: serde_json::to_string(&inputs).unwrap_or_else(|_| "{}".into()),
            orchestrator_session_id: Some(format!("orch-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])),
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            created_at: now.clone(),
            updated_at: now,
        };
        self.store.insert_flow(&flow)?;

        let mut dirs = Vec::new();
        for node in &wf.nodes {
            let dir_rel = format!("{:02}-{}", node.order, node.id);
            dirs.push(dir_rel.clone());
            let eff = resolve_effective_step_config(&wf, node, None, None);
            let mode = match node.mode {
                NodeMode::Standard => "standard",
                NodeMode::DynamicDag => "dynamic_dag",
            };
            self.store.upsert_node(&NodeRecord {
                flow_id: flow_id.to_string(),
                node_key: node.id.clone(),
                parent_node_key: None,
                node_id: node.id.clone(),
                title: node.name.clone(),
                dir_rel_path: dir_rel.clone(),
                mode: mode.to_string(),
                status: node_status_str(NodeStatus::Pending).to_string(),
                depends_on: node.depends_on.clone(),
                agent_id: eff.agent,
                runtime_id: Some(eff.runtime),
                model_id: eff.model,
                attempts: 0,
                rework_count: 0,
                human_turns: 0,
                started_at: None,
                finished_at: None,
            })?;

            for step in &node.steps {
                let step_dir = format!("{dir_rel}/{:02}-{}", step.order, step.id);
                dirs.push(step_dir.clone());
                let seff = resolve_effective_step_config(&wf, node, Some(step), None);
                self.store.upsert_step(&StepRecord {
                    flow_id: flow_id.to_string(),
                    node_key: node.id.clone(),
                    step_key: format!("{}.{}", node.id, step.id),
                    step_id: step.id.clone(),
                    title: step.name.clone(),
                    dir_rel_path: step_dir,
                    status: step_status_str(StepStatus::Pending).to_string(),
                    depends_on: step
                        .depends_on
                        .iter()
                        .map(|d| format!("{}.{}", node.id, d))
                        .collect(),
                    agent_id: seff.agent,
                    runtime_id: Some(seff.runtime),
                    model_id: seff.model,
                    resume_session_id: None,
                    attempts: 0,
                    rework_count: 0,
                    human_turns: 0,
                    started_at: None,
                    finished_at: None,
                })?;
            }
        }

        self.vault.init_flow_space(flow_id, workflow_yaml, &dirs)?;
        self.vault.append_event_and_refresh(
            flow_id,
            "flow_started",
            "orchestrator",
            None,
            None,
            &serde_json::json!({ "workflow_id": wf.id }),
        )?;

        self.unlock_ready_nodes(flow_id)?;
        Ok(self.store.get_flow(flow_id)?)
    }

    pub fn dispatch_node(&self, flow_id: &str, node_key: &str) -> Result<NodeRecord, EngineError> {
        let mut node = self.store.get_node(flow_id, node_key)?;
        let cur = parse_node_status(&node.status);
        if matches!(cur, NodeStatus::Pending) {
            return Err(EngineError::Rejected(format!(
                "节点 `{node_key}` 前置依赖尚未完成，无法派发"
            )));
        }
        ensure_node_transition(node_key, cur, NodeStatus::Running)?;
        node.status = node_status_str(NodeStatus::Running).to_string();
        node.attempts += 1;
        if node.started_at.is_none() {
            node.started_at = Some(Utc::now().to_rfc3339());
        }
        node.finished_at = None;
        self.store.upsert_node(&node)?;
        self.store
            .update_flow_status(flow_id, flow_status_str(FlowStatus::Running), Some(node_key))?;

        // 解锁内部入口 Step
        self.unlock_ready_steps(flow_id, node_key)?;
        self.vault.append_event_and_refresh(
            flow_id,
            "node_dispatched",
            "orchestrator",
            Some(node_key),
            None,
            &serde_json::json!({ "attempt": node.attempts }),
        )?;
        Ok(node)
    }

    pub fn dispatch_step(&self, flow_id: &str, step_key: &str) -> Result<StepRecord, EngineError> {
        let mut step = self.store.get_step(flow_id, step_key)?;
        let cur = parse_step_status(&step.status);
        ensure_step_transition(step_key, cur, StepStatus::Running)?;
        step.status = step_status_str(StepStatus::Running).to_string();
        step.attempts += 1;
        if step.started_at.is_none() {
            step.started_at = Some(Utc::now().to_rfc3339());
        }
        step.finished_at = None;
        self.store.upsert_step(&step)?;

        // 确保所属节点也处于 running
        let mut node = self.store.get_node(flow_id, &step.node_key)?;
        let n_cur = parse_node_status(&node.status);
        if matches!(n_cur, NodeStatus::Ready | NodeStatus::Reworking) {
            node.status = node_status_str(NodeStatus::Running).to_string();
            if node.attempts == 0 {
                node.attempts = 1;
            }
            if node.started_at.is_none() {
                node.started_at = Some(Utc::now().to_rfc3339());
            }
            self.store.upsert_node(&node)?;
        }

        self.vault.append_event_and_refresh(
            flow_id,
            "step_dispatched",
            "orchestrator",
            Some(&step.node_key),
            Some(step_key),
            &serde_json::json!({ "attempt": step.attempts }),
        )?;
        Ok(step)
    }

    /// 登记节点或 Step（含动态子任务 Step）交付件。
    pub fn register_artifact(
        &self,
        params: RegisterArtifactParams<'_>,
    ) -> Result<ArtifactVersionRecord, EngineError> {
        let flow = self.store.get_flow(params.flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let node_rec = self.store.get_node(params.flow_id, params.node_key)?;

        let (spec, dir_rel) = if let Some(sk) = params.step_key {
            let step_rec = self.store.get_step(params.flow_id, sk)?;
            let art_spec =
                self.find_step_artifact_spec(&wf, &node_rec, &step_rec.step_id, params.artifact_name)?;
            (art_spec, step_rec.dir_rel_path)
        } else {
            let art_spec = self.find_node_artifact_spec(&wf, &node_rec, params.artifact_name)?;
            (art_spec, node_rec.dir_rel_path)
        };

        let artifact_key = match params.step_key {
            Some(sk) => format!("{sk}.{}", spec.name),
            None => format!("{}.{}", params.node_key, spec.name),
        };
        let prev_text_opt =
            if spec.artifact_type != zf_contracts::model::ArtifactType::Binary {
            self.store
                .latest_artifact_version(params.flow_id, &artifact_key)?
                .and_then(|prev| self.vault.read_version_payload(params.flow_id, &prev).ok())
        } else {
            None
        };

        let rec = self.vault.register_artifact(RegisterInput {
            flow_id: params.flow_id.to_string(),
            node_key: params.node_key.to_string(),
            step_key: params.step_key.map(ToString::to_string),
            spec,
            dir_rel_path: dir_rel,
            from_path: params.from_path,
            from_git: params.from_git,
            registered_by: params.registered_by.to_string(),
            template_root: self.template_root.clone(),
            metadata: BTreeMap::new(),
        })?;

        if rec.version >= 2 && rec.artifact_type != zf_contracts::model::ArtifactType::Binary {
            if let Some(old_text) = prev_text_opt {
                if let Ok(new_text) = self.vault.read_version_payload(params.flow_id, &rec) {
                    let _ = self.approvals.relocate_open_threads(
                        params.flow_id,
                        &rec.artifact_key,
                        rec.version,
                        &old_text,
                        &new_text,
                    );
                }
            }
        }
        Ok(rec)
    }

    pub fn complete_step(&self, flow_id: &str, step_key: &str) -> Result<StepRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let mut step = self.store.get_step(flow_id, step_key)?;
        let node_rec = self.store.get_node(flow_id, &step.node_key)?;

        // 核查本 Step 必填交付件 + BLAKE3 基线
        self.verify_step_required_artifacts(&wf, &node_rec, &step)?;

        let cur = parse_step_status(&step.status);
        ensure_step_transition(step_key, cur, StepStatus::Completed)?;
        step.status = step_status_str(StepStatus::Completed).to_string();
        step.finished_at = Some(Utc::now().to_rfc3339());
        self.store.upsert_step(&step)?;

        self.vault.append_event_and_refresh(
            flow_id,
            "step_completed",
            "executor",
            Some(&step.node_key),
            Some(step_key),
            &serde_json::json!({}),
        )?;

        self.unlock_ready_steps(flow_id, &step.node_key)?;

        // 若该节点下所有 Step 均已完成，自动触发节点收尾（含 review_gate 判断）
        let all_steps: Vec<_> = self
            .store
            .list_steps(flow_id)?
            .into_iter()
            .filter(|s| s.node_key == step.node_key)
            .collect();
        if !all_steps.is_empty()
            && all_steps
                .iter()
                .all(|s| matches!(parse_step_status(&s.status), StepStatus::Completed | StepStatus::Skipped))
        {
            self.complete_node(flow_id, &step.node_key)?;
        }

        Ok(self.store.get_step(flow_id, step_key)?)
    }

    /// 尝试完成节点：先进入 `Verifying` 校验交付件与完整性；若存在 `review_gate` 则发起 Gerrit 评审并进入 `WaitingReview`。
    pub fn complete_node(&self, flow_id: &str, node_key: &str) -> Result<NodeRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let mut node = self.store.get_node(flow_id, node_key)?;

        let cur = parse_node_status(&node.status);
        ensure_node_transition(node_key, cur, NodeStatus::Verifying)?;
        node.status = node_status_str(NodeStatus::Verifying).to_string();
        self.store.upsert_node(&node)?;

        self.verify_node_required_artifacts(&wf, &node)?;

        if let Some((art_key, title)) = self.find_review_gate(&wf, &node)? {
            ensure_node_transition(node_key, NodeStatus::Verifying, NodeStatus::WaitingReview)?;
            node.status = node_status_str(NodeStatus::WaitingReview).to_string();
            self.store.upsert_node(&node)?;
            self.store.update_flow_status(
                flow_id,
                flow_status_str(FlowStatus::WaitingApproval),
                Some(node_key),
            )?;

            let apr = self.approvals.create_artifact_review(
                flow_id,
                node_key,
                None,
                &art_key,
                None,
                title.as_deref(),
            )?;
            self.vault.append_event_and_refresh(
                flow_id,
                "review_requested",
                "engine",
                Some(node_key),
                None,
                &serde_json::json!({ "approval_id": apr.approval_id, "artifact_key": art_key }),
            )?;
            return Ok(node);
        }

        self.finalize_node_completed(flow_id, &mut node)?;
        Ok(node)
    }

    /// 展开 `dynamic_dag` 容器节点：解析 Plan -> 可选 `PlanGate` -> 实例化子任务与 Step。
    pub fn expand_dynamic_node(
        &self,
        flow_id: &str,
        container_key: &str,
    ) -> Result<NodeRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let node_spec = wf
            .nodes
            .iter()
            .find(|n| n.id == container_key && n.mode == NodeMode::DynamicDag)
            .ok_or_else(|| EngineError::Rejected(format!("`{container_key}` 不是 dynamic_dag 节点")))?;

        let mut container = self.store.get_node(flow_id, container_key)?;
        let cur = parse_node_status(&container.status);
        ensure_node_transition(container_key, cur, NodeStatus::Expanding)?;
        container.status = node_status_str(NodeStatus::Expanding).to_string();
        container.attempts += 1;
        if container.started_at.is_none() {
            container.started_at = Some(Utc::now().to_rfc3339());
        }
        self.store.upsert_node(&container)?;

        let plan = self.load_and_validate_dynamic_plan(flow_id, node_spec)?;
        let constraints = node_spec.constraints.clone().unwrap_or_default();

        if constraints.approve_plan_before_expand {
            ensure_node_transition(
                container_key,
                NodeStatus::Expanding,
                NodeStatus::WaitingPlanApproval,
            )?;
            container.status = node_status_str(NodeStatus::WaitingPlanApproval).to_string();
            self.store.upsert_node(&container)?;
            self.store.update_flow_status(
                flow_id,
                flow_status_str(FlowStatus::WaitingApproval),
                Some(container_key),
            )?;

            let summaries: Vec<PlanGateTaskSummary> = plan
                .tasks
                .iter()
                .map(|t| PlanGateTaskSummary {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    depends_on: t.depends_on.clone(),
                })
                .collect();
            let apr =
                self.approvals
                    .create_plan_gate(flow_id, container_key, &plan.summary, summaries)?;
            self.vault.append_event_and_refresh(
                flow_id,
                "plan_gate_requested",
                "engine",
                Some(container_key),
                None,
                &serde_json::json!({ "approval_id": apr.approval_id }),
            )?;
            return Ok(container);
        }

        self.instantiate_dynamic_subtasks(flow_id, &wf, node_spec, &plan)?;
        Ok(self.store.get_node(flow_id, container_key)?)
    }

    /// 发起提问或权限请求，执行热等待；若超时则优雅挂起并持久化 `resume_session_id`。
    pub async fn request_approval_with_hot_wait(
        &self,
        params: HotWaitApprovalParams<'_>,
    ) -> Result<WaitOutcome, EngineError> {
        let apr = self.approvals.create_approval(
            params.flow_id,
            params.node_key,
            params.step_key,
            params.kind,
            params.payload,
            params.resume_session_id,
        )?;
        self.vault.append_event_and_refresh(
            params.flow_id,
            "approval_requested",
            "executor",
            Some(params.node_key),
            params.step_key,
            &serde_json::json!({ "approval_id": apr.approval_id, "kind": apr.kind }),
        )?;

        let outcome = self.approvals.wait_hot(&apr.approval_id, params.hot_wait).await?;
        if matches!(outcome, WaitOutcome::Suspended { .. }) {
            if let Some(sk) = params.step_key {
                let mut step = self.store.get_step(params.flow_id, sk)?;
                let cur = parse_step_status(&step.status);
                if matches!(cur, StepStatus::Running) {
                    ensure_step_transition(sk, cur, StepStatus::WaitingForApproval)?;
                    step.status = step_status_str(StepStatus::WaitingForApproval).to_string();
                    if let Some(rsid) = params.resume_session_id {
                        step.resume_session_id = Some(rsid.to_string());
                    }
                    self.store.upsert_step(&step)?;
                }
            }
            self.store.update_flow_status(
                params.flow_id,
                flow_status_str(FlowStatus::WaitingApproval),
                Some(params.node_key),
            )?;
            self.vault.append_event_and_refresh(
                params.flow_id,
                "approval_suspended",
                "engine",
                Some(params.node_key),
                params.step_key,
                &serde_json::json!({
                    "approval_id": apr.approval_id,
                    "resume_session_id": params.resume_session_id,
                }),
            )?;
        }
        Ok(outcome)
    }

    /// 人类提交审批或 Gerrit 评审结论，并自动推进或触发返工。
    pub fn submit_approval(
        &self,
        approval_id: &str,
        verdict: ApprovalVerdict,
    ) -> Result<SubmitOutcome, EngineError> {
        let outcome = self.approvals.submit_decision(approval_id, verdict.clone())?;
        let flow_id = &outcome.record.flow_id;
        let node_key = &outcome.record.node_key;

        match outcome.record.kind {
            ApprovalKind::PlanGate => match &verdict {
                ApprovalVerdict::Approve { .. } | ApprovalVerdict::AllowOnce => {
                    let flow = self.store.get_flow(flow_id)?;
                    let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
                    let node_spec = wf
                        .nodes
                        .iter()
                        .find(|n| n.id == *node_key)
                        .ok_or_else(|| EngineError::Rejected(format!("未知节点 `{node_key}`")))?;
                    let plan = self.load_and_validate_dynamic_plan(flow_id, node_spec)?;
                    self.instantiate_dynamic_subtasks(flow_id, &wf, node_spec, &plan)?;
                }
                ApprovalVerdict::RequestChanges { summary, .. }
                | ApprovalVerdict::Deny { reason: summary } => {
                    self.trigger_rework(flow_id, node_key, summary, 5)?;
                }
                _ => {}
            },
            ApprovalKind::ArtifactReview => match &verdict {
                ApprovalVerdict::Approve { .. } => {
                    let mut node = self.store.get_node(flow_id, node_key)?;
                    if parse_node_status(&node.status) == NodeStatus::WaitingReview {
                        self.store.update_flow_status(
                            flow_id,
                            flow_status_str(FlowStatus::Running),
                            Some(node_key),
                        )?;
                        self.finalize_node_completed(flow_id, &mut node)?;
                    }
                }
                ApprovalVerdict::RequestChanges { summary, .. } => {
                    self.trigger_rework(flow_id, node_key, summary, 5)?;
                }
                _ => {}
            },
            ApprovalKind::Question | ApprovalKind::Permission => {
                if let Some(sk) = &outcome.record.step_key {
                    let mut step = self.store.get_step(flow_id, sk)?;
                    if parse_step_status(&step.status) == StepStatus::WaitingForApproval {
                        ensure_step_transition(sk, StepStatus::WaitingForApproval, StepStatus::Running)?;
                        step.status = step_status_str(StepStatus::Running).to_string();
                        self.store.upsert_step(&step)?;
                    }
                }
                self.store
                    .update_flow_status(flow_id, flow_status_str(FlowStatus::Running), Some(node_key))?;
            }
        }

        self.vault.append_event_and_refresh(
            flow_id,
            "approval_resolved",
            "human",
            Some(node_key),
            outcome.record.step_key.as_deref(),
            &serde_json::json!({ "approval_id": approval_id }),
        )?;

        Ok(outcome)
    }

    /// 触发整节点或指定动态子任务的定向局部返工（不重跑未受影响的兄弟子任务）。
    pub fn trigger_rework(
        &self,
        flow_id: &str,
        target_node_key: &str,
        reason: &str,
        max_reworks: u32,
    ) -> Result<NodeRecord, EngineError> {
        let mut node = self.store.get_node(flow_id, target_node_key)?;
        ensure_rework_budget(target_node_key, node.rework_count, max_reworks)?;
        let cur = parse_node_status(&node.status);
        ensure_node_transition(target_node_key, cur, NodeStatus::Reworking)?;

        node.status = node_status_str(NodeStatus::Reworking).to_string();
        node.rework_count += 1;
        node.finished_at = None;
        self.store.upsert_node(&node)?;
        self.store.increment_flow_counters(flow_id, 1, 0)?;

        // 重置该目标节点的 Steps 为 Reworking / Ready
        let steps: Vec<_> = self
            .store
            .list_steps(flow_id)?
            .into_iter()
            .filter(|s| s.node_key == target_node_key)
            .collect();
        for mut s in steps {
            s.status = step_status_str(StepStatus::Reworking).to_string();
            s.rework_count += 1;
            s.finished_at = None;
            self.store.upsert_step(&s)?;
        }

        // 若返工对象是动态子任务，将其父容器恢复为 Running，并将已运行的下游（如集成测试）复位到 Pending
        if let Some(parent_key) = &node.parent_node_key {
            let mut parent = self.store.get_node(flow_id, parent_key)?;
            let p_cur = parse_node_status(&parent.status);
            if matches!(p_cur, NodeStatus::Completed) {
                parent.status = node_status_str(NodeStatus::Running).to_string();
                parent.finished_at = None;
                self.store.upsert_node(&parent)?;
            }
            for mut other in self.store.list_nodes(flow_id)? {
                if other.depends_on.iter().any(|d| d == parent_key)
                    && matches!(
                        parse_node_status(&other.status),
                        NodeStatus::Ready | NodeStatus::Running | NodeStatus::Failed | NodeStatus::Completed
                    )
                {
                    other.status = node_status_str(NodeStatus::Pending).to_string();
                    other.finished_at = None;
                    self.store.upsert_node(&other)?;
                }
            }
        }

        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::Running),
            Some(target_node_key),
        )?;
        self.vault.append_event_and_refresh(
            flow_id,
            "rework_triggered",
            "orchestrator",
            Some(target_node_key),
            None,
            &serde_json::json!({ "reason": reason, "rework_count": node.rework_count }),
        )?;
        Ok(node)
    }

    /// 受控动态图补丁（需工作流显式启用 `allow_orchestrator_patch`）。
    pub fn apply_graph_patch(
        &self,
        flow_id: &str,
        new_node: NodeSpec,
    ) -> Result<(), EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let mut wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        if !wf.security_floor.allow_orchestrator_patch {
            return Err(EngineError::Rejected(
                "当前工作流未开启 `security_floor.allow_orchestrator_patch`，禁止动态修改工作流图"
                    .into(),
            ));
        }
        wf.nodes.push(new_node.clone());
        validate_workflow(&wf)?;
        let updated_yaml = serialize_workflow_yaml(&wf)?;
        self.store.update_flow_workflow_yaml(flow_id, &updated_yaml)?;
        self.vault
            .write_managed_file(flow_id, "flow.yaml", updated_yaml.as_bytes())?;

        let dir_rel = format!("{:02}-{}", new_node.order, new_node.id);
        self.vault.ensure_sub_dir(flow_id, &dir_rel)?;
        let eff = resolve_effective_step_config(&wf, &new_node, None, None);
        self.store.upsert_node(&NodeRecord {
            flow_id: flow_id.to_string(),
            node_key: new_node.id.clone(),
            parent_node_key: None,
            node_id: new_node.id.clone(),
            title: new_node.name.clone(),
            dir_rel_path: dir_rel,
            mode: "standard".into(),
            status: node_status_str(NodeStatus::Pending).to_string(),
            depends_on: new_node.depends_on,
            agent_id: eff.agent,
            runtime_id: Some(eff.runtime),
            model_id: eff.model,
            attempts: 0,
            rework_count: 0,
            human_turns: 0,
            started_at: None,
            finished_at: None,
        })?;
        self.unlock_ready_nodes(flow_id)?;
        self.vault.append_event_and_refresh(
            flow_id,
            "graph_patched",
            "orchestrator",
            Some(&new_node.id),
            None,
            &serde_json::json!({}),
        )?;
        Ok(())
    }

    /// 模拟宿主崩溃/重启后的断点恢复：将遗留 `running` Step 标为 `interrupted` 并生成恢复方案。
    pub fn recover_flow(&self, flow_id: &str) -> Result<RecoveryPlan, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let mut interrupted = Vec::new();
        for mut step in self.store.list_steps(flow_id)? {
            if parse_step_status(&step.status) == StepStatus::Running {
                ensure_step_transition(&step.step_key, StepStatus::Running, StepStatus::Interrupted)?;
                step.status = step_status_str(StepStatus::Interrupted).to_string();
                self.store.upsert_step(&step)?;
                interrupted.push(step.step_key);
            }
        }
        let pending_approvals: Vec<String> = self
            .store
            .list_approvals(flow_id)?
            .into_iter()
            .filter(|a| a.status == ApprovalStatus::Pending)
            .map(|a| a.approval_id)
            .collect();
        self.vault.refresh_flow_docs(flow_id)?;
        Ok(RecoveryPlan {
            flow_id: flow_id.to_string(),
            status: flow.status,
            interrupted_steps: interrupted,
            pending_approvals,
            resume_markdown_path: self.vault.flow_dir(flow_id).join("RESUME.md"),
        })
    }

    fn load_and_validate_dynamic_plan(
        &self,
        flow_id: &str,
        container_spec: &NodeSpec,
    ) -> Result<DynamicPlan, EngineError> {
        let source_key = container_spec
            .plan_source
            .as_deref()
            .ok_or_else(|| EngineError::Rejected("缺少 plan_source".into()))?;
        let art = self
            .store
            .latest_artifact_version(flow_id, source_key)?
            .ok_or_else(|| {
                EngineError::Rejected(format!("上游规划交付件 `{source_key}` 尚未登记"))
            })?;
        let markdown = self.vault.read_version_payload(flow_id, &art)?;
        let plan = extract_plan_from_markdown(&markdown)?;
        let constraints = container_spec.constraints.clone().unwrap_or_default();
        validate_plan(&plan, &constraints)?;
        Ok(plan)
    }

    fn instantiate_dynamic_subtasks(
        &self,
        flow_id: &str,
        wf: &WorkflowSpec,
        container_spec: &NodeSpec,
        plan: &DynamicPlan,
    ) -> Result<(), EngineError> {
        let tpl = container_spec
            .item_template
            .as_ref()
            .ok_or_else(|| EngineError::Rejected("dynamic_dag 缺少 item_template".into()))?;
        let container_dir = format!("{:02}-{}", container_spec.order, container_spec.id);

        let mut container = self.store.get_node(flow_id, &container_spec.id)?;
        container.status = node_status_str(NodeStatus::Running).to_string();
        self.store.upsert_node(&container)?;
        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::Running),
            Some(&container_spec.id),
        )?;

        for (idx, task) in plan.tasks.iter().enumerate() {
            let sub_order = idx + 1;
            let child_key = format!("{}/{}", container_spec.id, task.id);
            let child_dir = format!("{container_dir}/{sub_order:02}-{}", task.id);
            self.vault.ensure_sub_dir(flow_id, &child_dir)?;

            let runtime = task
                .runtime
                .clone()
                .or_else(|| tpl.runtime.clone())
                .or_else(|| container_spec.runtime.clone())
                .or_else(|| wf.shared.runtime.clone());
            let model = task
                .model
                .clone()
                .or_else(|| tpl.model.clone())
                .or_else(|| wf.shared.model.clone());
            let agent = task.agent.clone().or_else(|| tpl.agent.clone());

            self.store.upsert_node(&NodeRecord {
                flow_id: flow_id.to_string(),
                node_key: child_key.clone(),
                parent_node_key: Some(container_spec.id.clone()),
                node_id: task.id.clone(),
                title: task.title.clone(),
                dir_rel_path: child_dir.clone(),
                mode: "dynamic_subtask".into(),
                status: node_status_str(NodeStatus::Pending).to_string(),
                depends_on: task
                    .depends_on
                    .iter()
                    .map(|d| format!("{}/{d}", container_spec.id))
                    .collect(),
                agent_id: agent.clone(),
                runtime_id: runtime.clone(),
                model_id: model.clone(),
                attempts: 0,
                rework_count: 0,
                human_turns: 0,
                started_at: None,
                finished_at: None,
            })?;

            for step in &tpl.steps {
                let step_dir = format!("{child_dir}/{:02}-{}", step.order, step.id);
                self.vault.ensure_sub_dir(flow_id, &step_dir)?;
                let seff = resolve_effective_step_config(wf, container_spec, Some(step), None);
                let _rendered_brief = step
                    .prompt_brief
                    .as_deref()
                    .map(|b| render_task_template(b, task));

                self.store.upsert_step(&StepRecord {
                    flow_id: flow_id.to_string(),
                    node_key: child_key.clone(),
                    step_key: format!("{child_key}.{}", step.id),
                    step_id: step.id.clone(),
                    title: format!("{} / {}", task.id, step.name),
                    dir_rel_path: step_dir,
                    status: step_status_str(StepStatus::Pending).to_string(),
                    depends_on: step
                        .depends_on
                        .iter()
                        .map(|d| format!("{child_key}.{d}"))
                        .collect(),
                    agent_id: seff.agent.or_else(|| agent.clone()),
                    runtime_id: Some(seff.runtime),
                    model_id: seff.model,
                    resume_session_id: None,
                    attempts: 0,
                    rework_count: 0,
                    human_turns: 0,
                    started_at: None,
                    finished_at: None,
                })?;
            }
        }

        self.unlock_ready_subtasks(flow_id, &container_spec.id, container_spec)?;
        self.vault.append_event_and_refresh(
            flow_id,
            "dynamic_dag_expanded",
            "engine",
            Some(&container_spec.id),
            None,
            &serde_json::json!({ "task_count": plan.tasks.len() }),
        )?;
        Ok(())
    }

    fn finalize_node_completed(
        &self,
        flow_id: &str,
        node: &mut NodeRecord,
    ) -> Result<(), EngineError> {
        let cur = parse_node_status(&node.status);
        ensure_node_transition(&node.node_key, cur, NodeStatus::Completed)?;
        node.status = node_status_str(NodeStatus::Completed).to_string();
        node.finished_at = Some(Utc::now().to_rfc3339());
        self.store.upsert_node(node)?;

        self.vault.append_event_and_refresh(
            flow_id,
            "node_completed",
            "engine",
            Some(&node.node_key),
            None,
            &serde_json::json!({}),
        )?;

        if let Some(parent_key) = &node.parent_node_key {
            let flow = self.store.get_flow(flow_id)?;
            let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
            if let Some(parent_spec) = wf.nodes.iter().find(|n| n.id == *parent_key) {
                self.unlock_ready_subtasks(flow_id, parent_key, parent_spec)?;
                let children: Vec<_> = self
                    .store
                    .list_nodes(flow_id)?
                    .into_iter()
                    .filter(|n| n.parent_node_key.as_deref() == Some(parent_key))
                    .collect();
                if !children.is_empty()
                    && children.iter().all(|c| {
                        matches!(
                            parse_node_status(&c.status),
                            NodeStatus::Completed | NodeStatus::Skipped
                        )
                    })
                {
                    let mut parent = self.store.get_node(flow_id, parent_key)?;
                    if parse_node_status(&parent.status) != NodeStatus::Completed {
                        parent.status = node_status_str(NodeStatus::Completed).to_string();
                        parent.finished_at = Some(Utc::now().to_rfc3339());
                        self.store.upsert_node(&parent)?;
                        self.vault.append_event_and_refresh(
                            flow_id,
                            "node_completed",
                            "engine",
                            Some(parent_key),
                            None,
                            &serde_json::json!({ "dynamic_children": children.len() }),
                        )?;
                    }
                }
            }
        }

        self.unlock_ready_nodes(flow_id)?;

        // 检查工作流是否全部节点完结
        let top_nodes: Vec<_> = self
            .store
            .list_nodes(flow_id)?
            .into_iter()
            .filter(|n| n.parent_node_key.is_none())
            .collect();
        if top_nodes.iter().all(|n| {
            matches!(
                parse_node_status(&n.status),
                NodeStatus::Completed | NodeStatus::Skipped
            )
        }) {
            let cur_flow = self.store.get_flow(flow_id)?;
            let f_status = parse_flow_status(&cur_flow.status);
            ensure_flow_transition(f_status, FlowStatus::Completed)?;
            self.store
                .update_flow_status(flow_id, flow_status_str(FlowStatus::Completed), None)?;
            self.vault.append_event_and_refresh(
                flow_id,
                "flow_completed",
                "engine",
                None,
                None,
                &serde_json::json!({}),
            )?;
        } else {
            self.store
                .update_flow_status(flow_id, flow_status_str(FlowStatus::Running), None)?;
        }
        Ok(())
    }

    fn unlock_ready_nodes(&self, flow_id: &str) -> Result<(), EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let inputs: serde_json::Value =
            serde_json::from_str(&flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        let expr_ctx = serde_json::json!({
            "inputs": inputs,
            "rework_count": flow.total_reworks,
        });

        let nodes = self.store.list_nodes(flow_id)?;
        let status_map: HashMap<String, NodeStatus> = nodes
            .iter()
            .map(|n| (n.node_key.clone(), parse_node_status(&n.status)))
            .collect();

        for mut node in nodes {
            if node.parent_node_key.is_some() {
                continue;
            }
            if parse_node_status(&node.status) != NodeStatus::Pending {
                continue;
            }
            let deps_done = node.depends_on.iter().all(|d| {
                status_map
                    .get(d)
                    .is_some_and(|s| matches!(s, NodeStatus::Completed | NodeStatus::Skipped))
            });
            if !deps_done {
                continue;
            }

            let when_ok = wf
                .nodes
                .iter()
                .find(|s| s.id == node.node_key)
                .and_then(|s| s.when.as_deref())
                .map(|w| eval_bool(w, &expr_ctx))
                .transpose()?
                .unwrap_or(true);

            let next = if when_ok {
                NodeStatus::Ready
            } else {
                NodeStatus::Skipped
            };
            ensure_node_transition(&node.node_key, NodeStatus::Pending, next)?;
            node.status = node_status_str(next).to_string();
            self.store.upsert_node(&node)?;
        }
        self.vault.refresh_flow_docs(flow_id)?;
        Ok(())
    }

    fn unlock_ready_steps(&self, flow_id: &str, node_key: &str) -> Result<(), EngineError> {
        let steps: Vec<_> = self
            .store
            .list_steps(flow_id)?
            .into_iter()
            .filter(|s| s.node_key == node_key)
            .collect();
        let status_map: HashMap<String, StepStatus> = steps
            .iter()
            .map(|s| (s.step_key.clone(), parse_step_status(&s.status)))
            .collect();
        for mut step in steps {
            if parse_step_status(&step.status) != StepStatus::Pending {
                continue;
            }
            let deps_done = step.depends_on.iter().all(|d| {
                status_map
                    .get(d)
                    .is_some_and(|s| matches!(s, StepStatus::Completed | StepStatus::Skipped))
            });
            if deps_done {
                ensure_step_transition(&step.step_key, StepStatus::Pending, StepStatus::Ready)?;
                step.status = step_status_str(StepStatus::Ready).to_string();
                self.store.upsert_step(&step)?;
            }
        }
        Ok(())
    }

    fn unlock_ready_subtasks(
        &self,
        flow_id: &str,
        parent_key: &str,
        container_spec: &NodeSpec,
    ) -> Result<(), EngineError> {
        let max_conc = container_spec
            .constraints
            .as_ref()
            .map_or(3, |c| c.max_concurrency) as usize;
        let children: Vec<_> = self
            .store
            .list_nodes(flow_id)?
            .into_iter()
            .filter(|n| n.parent_node_key.as_deref() == Some(parent_key))
            .collect();
        let status_map: HashMap<String, NodeStatus> = children
            .iter()
            .map(|c| (c.node_key.clone(), parse_node_status(&c.status)))
            .collect();
        let mut active_slots = children
            .iter()
            .filter(|c| {
                matches!(
                    parse_node_status(&c.status),
                    NodeStatus::Ready | NodeStatus::Running | NodeStatus::WaitingReview
                )
            })
            .count();

        for mut child in children {
            if parse_node_status(&child.status) != NodeStatus::Pending {
                continue;
            }
            if active_slots >= max_conc {
                break;
            }
            let deps_done = child.depends_on.iter().all(|d| {
                status_map
                    .get(d)
                    .is_some_and(|s| matches!(s, NodeStatus::Completed | NodeStatus::Skipped))
            });
            if deps_done {
                ensure_node_transition(&child.node_key, NodeStatus::Pending, NodeStatus::Ready)?;
                child.status = node_status_str(NodeStatus::Ready).to_string();
                self.store.upsert_node(&child)?;
                active_slots += 1;
            }
        }
        self.vault.refresh_flow_docs(flow_id)?;
        Ok(())
    }

    fn find_node_artifact_spec(
        &self,
        wf: &WorkflowSpec,
        node: &NodeRecord,
        artifact_name: &str,
    ) -> Result<ArtifactSpec, EngineError> {
        if let Some(parent_key) = &node.parent_node_key {
            let parent = wf
                .nodes
                .iter()
                .find(|n| n.id == *parent_key)
                .ok_or_else(|| EngineError::Rejected(format!("未知父节点 `{parent_key}`")))?;
            let tpl = parent
                .item_template
                .as_ref()
                .ok_or_else(|| EngineError::Rejected("缺少 item_template".into()))?;
            return tpl
                .artifacts
                .iter()
                .find(|a| a.name == artifact_name)
                .cloned()
                .ok_or_else(|| {
                    EngineError::Vault(VaultError::ArtifactNotFound(artifact_name.to_string()))
                });
        }
        let nspec = wf
            .nodes
            .iter()
            .find(|n| n.id == node.node_key)
            .ok_or_else(|| EngineError::Rejected(format!("未知节点 `{}`", node.node_key)))?;
        nspec
            .artifacts
            .iter()
            .find(|a| a.name == artifact_name)
            .cloned()
            .ok_or_else(|| EngineError::Vault(VaultError::ArtifactNotFound(artifact_name.to_string())))
    }

    fn find_step_artifact_spec(
        &self,
        wf: &WorkflowSpec,
        node: &NodeRecord,
        step_id: &str,
        artifact_name: &str,
    ) -> Result<ArtifactSpec, EngineError> {
        let steps = if let Some(parent_key) = &node.parent_node_key {
            wf.nodes
                .iter()
                .find(|n| n.id == *parent_key)
                .and_then(|n| n.item_template.as_ref())
                .map(|t| t.steps.as_slice())
                .unwrap_or(&[])
        } else {
            wf.nodes
                .iter()
                .find(|n| n.id == node.node_key)
                .map(|n| n.steps.as_slice())
                .unwrap_or(&[])
        };
        let step_spec = steps
            .iter()
            .find(|s| s.id == step_id)
            .ok_or_else(|| EngineError::Rejected(format!("未知 Step `{step_id}`")))?;
        step_spec
            .artifacts
            .iter()
            .find(|a| a.name == artifact_name)
            .cloned()
            .ok_or_else(|| EngineError::Vault(VaultError::ArtifactNotFound(artifact_name.to_string())))
    }

    fn verify_step_required_artifacts(
        &self,
        wf: &WorkflowSpec,
        node: &NodeRecord,
        step: &StepRecord,
    ) -> Result<(), EngineError> {
        let steps = if let Some(parent_key) = &node.parent_node_key {
            wf.nodes
                .iter()
                .find(|n| n.id == *parent_key)
                .and_then(|n| n.item_template.as_ref())
                .map(|t| t.steps.as_slice())
                .unwrap_or(&[])
        } else {
            wf.nodes
                .iter()
                .find(|n| n.id == node.node_key)
                .map(|n| n.steps.as_slice())
                .unwrap_or(&[])
        };
        let Some(spec) = steps.iter().find(|s| s.id == step.step_id) else {
            return Ok(());
        };
        let registered: HashSet<String> = self
            .store
            .list_artifact_versions(&step.flow_id)?
            .into_iter()
            .map(|a| a.artifact_key)
            .collect();
        let mut missing = Vec::new();
        for art in &spec.artifacts {
            if art.required {
                let key = format!("{}.{}", step.step_key, art.name);
                if !registered.contains(&key) {
                    missing.push(key);
                }
            }
        }
        if !missing.is_empty() {
            return Err(EngineError::Vault(VaultError::MissingRequiredArtifacts {
                node: step.step_key.clone(),
                missing,
            }));
        }
        Ok(())
    }

    fn verify_node_required_artifacts(
        &self,
        wf: &WorkflowSpec,
        node: &NodeRecord,
    ) -> Result<(), EngineError> {
        // 核查完整性基线（抓包任何对 .zeroflow 的篡改）
        self.vault.verify_artifacts(&node.flow_id, wf, Some(&node.node_key))?;
        Ok(())
    }

    fn find_review_gate(
        &self,
        wf: &WorkflowSpec,
        node: &NodeRecord,
    ) -> Result<Option<(String, Option<String>)>, EngineError> {
        if let Some(parent_key) = &node.parent_node_key {
            let Some(parent) = wf.nodes.iter().find(|n| n.id == *parent_key) else {
                return Ok(None);
            };
            let Some(tpl) = &parent.item_template else {
                return Ok(None);
            };
            let Some(gate) = &tpl.review_gate else {
                return Ok(None);
            };
            if !gate.required || gate.artifacts.is_empty() {
                return Ok(None);
            }
            let target_name = &gate.artifacts[0];
            // 如果交付件挂在子任务内部某个 Step 上，自动定位完整 artifact_key
            let step_match = tpl
                .steps
                .iter()
                .find(|s| s.artifacts.iter().any(|a| &a.name == target_name));
            let key = match step_match {
                Some(s) => format!("{}.{}.{target_name}", node.node_key, s.id),
                None => format!("{}.{target_name}", node.node_key),
            };
            return Ok(Some((key, gate.title.clone())));
        }

        let Some(nspec) = wf.nodes.iter().find(|n| n.id == node.node_key) else {
            return Ok(None);
        };
        let Some(gate) = &nspec.review_gate else {
            return Ok(None);
        };
        if !gate.required || gate.artifacts.is_empty() {
            return Ok(None);
        }
        Ok(Some((
            format!("{}.{}", node.node_key, gate.artifacts[0]),
            gate.title.clone(),
        )))
    }

    pub fn archive_flow(&self, flow_id: &str) -> Result<FlowRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let cur = parse_flow_status(&flow.status);
        ensure_flow_transition(cur, FlowStatus::Archived)?;
        self.store
            .update_flow_status(flow_id, "archived", flow.active_node_key.as_deref())?;
        self.store.append_event(
            flow_id,
            "FlowArchived",
            "human",
            None,
            None,
            &serde_json::json!({ "previous_status": flow.status }),
        )?;
        Ok(self.store.get_flow(flow_id)?)
    }

    pub fn unarchive_flow(&self, flow_id: &str) -> Result<FlowRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        if flow.status != "archived" {
            return Err(EngineError::Rejected(format!(
                "工作流 `{flow_id}` 当前状态为 `{}`，仅已归档工作流可恢复",
                flow.status
            )));
        }
        let events = self.store.list_events(flow_id)?;
        let prev = events
            .iter()
            .rev()
            .find(|e| e.event_type == "FlowArchived")
            .and_then(|e| e.payload.get("previous_status"))
            .and_then(|v| v.as_str())
            .unwrap_or("completed");
        let target_status = match prev {
            "running" | "waiting_approval" => "paused",
            "pending" | "paused" | "completed" | "failed" | "cancelled" => prev,
            _ => "completed",
        };
        ensure_flow_transition(FlowStatus::Archived, parse_flow_status(target_status))?;
        self.store
            .update_flow_status(flow_id, target_status, flow.active_node_key.as_deref())?;
        self.store.append_event(
            flow_id,
            "FlowUnarchived",
            "human",
            None,
            None,
            &serde_json::json!({ "restored_status": target_status }),
        )?;
        Ok(self.store.get_flow(flow_id)?)
    }

    pub fn delete_flow(&self, flow_id: &str) -> Result<(), EngineError> {
        self.store.delete_flow(flow_id)?;
        let dir = self.vault.flow_dir(flow_id);
        if dir.exists() {
            let _ = std::fs::remove_dir_all(&dir);
        }
        Ok(())
    }

    pub fn workspace_root(&self) -> &PathBuf {
        &self.workspace_root
    }
}

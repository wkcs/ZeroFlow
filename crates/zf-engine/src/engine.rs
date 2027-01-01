//! 确定性 DAG / 嵌套子工作流编排引擎：`WorkflowEngine`。
//! 统一基于「工作流 + 节点」（无 Step），支持普通节点与子工作流嵌套、双类型节点 `dynamic` 裂化、
//! 单输入多输出端口路由以及 `start`/`end` 编排管控。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zf_contracts::dsl::{
    default_outputs_for_kind, find_node_spec, find_node_spec_mut_exact, parse_workflow_yaml,
    resolve_effective_node_config, serialize_workflow_yaml, validate_workflow, ArtifactSpec,
    AutonomyProfile, EdgeSpec, NodeKind, NodeSpec, OrchestratorSpec, OutputKind, ResiliencePolicy,
    WorkflowSpec, DEFAULT_CORE_ORCHESTRATOR_AGENT,
};
use zf_contracts::expr::eval_bool;
use zf_contracts::ipc::{DynamicSplitEdge, DynamicSplitItem};
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, ArtifactType, FlowStatus,
    GraphPatchOp, GraphPatchOutcome, GraphPatchTx, HandoffPacket, HandoffReference,
    HandoffReferenceKind, NodeStatus, PlanGateTaskSummary, TimeTravelForkRequest,
};
use zf_contracts::plan::{
    extract_plan_from_markdown, is_valid_slug, validate_plan, DynamicPlan, DynamicTaskSpec,
    PlanError,
};
use zf_store::{
    ApprovalRecord, ArtifactVersionRecord, EdgeRecord, FlowRecord, HandoffReason, NodeBlockRecord,
    NodeRecord, NodeReportRecord, RuntimeHandleEntry, SessionRuntimeBindingRecord, Store,
    StoreError, WorkspaceRecord,
};
use zf_vault::{
    ArtifactVault, DeliverableCompleteness, FlowArchiveBundle, NodeCompletionDeliverable,
    RegisterInput, VaultError, WorkspaceToml, WriteCompletionDeliverableInput,
    WriteReviewDeliverableInput,
};

use crate::approval::{ApprovalError, ApprovalHub, SubmitOutcome, WaitOutcome};
use crate::decider::{
    ensure_flow_transition, ensure_node_transition, ensure_rework_budget, flow_status_str,
    node_status_str, parse_flow_status, parse_node_status, DeciderError,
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
    #[error("节点完成检查未通过: {message}")]
    CheckFailed {
        message: String,
        check: Box<DeliverableCompleteness>,
    },
    #[error("操作被拒绝: {0}")]
    Rejected(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryPlan {
    pub flow_id: String,
    pub status: String,
    pub interrupted_nodes: Vec<String>,
    pub pending_approvals: Vec<String>,
    pub resume_markdown_path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowInitOutcome {
    pub flow_id: String,
    pub scope: Option<String>,
    pub status: String,
    pub user_request: String,
    pub start_node: Option<NodeRecord>,
    pub ready_nodes: Vec<String>,
    pub readme_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeReportOutcome {
    pub report: NodeReportRecord,
    pub deliverable_check: DeliverableCompleteness,
    #[serde(default)]
    pub completion: Option<NodeCompletionDeliverable>,
    #[serde(default)]
    pub node_status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeBlockOutcome {
    pub block: NodeBlockRecord,
    pub node: NodeRecord,
}

/// 主动或自动上下文重置执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextResetOutcome {
    pub checkpoint: zf_contracts::model::ContextCheckpointRecord,
    pub cleared_sessions: Vec<String>,
    pub node_resume_cleared: bool,
}

/// 交付件改版引发的血缘脏标记局部传播结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StalePropagationReport {
    pub source_artifact_key: String,
    pub new_version: u32,
    pub stale_artifacts: Vec<String>,
    pub affected_nodes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveFlowOutcome {
    pub flow: FlowRecord,
    pub archive: FlowArchiveBundle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeTravelForkOutcome {
    pub flow: FlowRecord,
    pub source_flow_id: String,
    pub from_node_key: String,
    pub copied_nodes: Vec<String>,
    pub reset_nodes: Vec<String>,
    pub copied_artifacts: usize,
    pub git_checkpoint_ref: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RegisterArtifactParams<'a> {
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub artifact_name: &'a str,
    pub from_path: Option<PathBuf>,
    pub from_git: bool,
    pub registered_by: &'a str,
}

#[derive(Debug, Clone, Default)]
pub struct NodeOverridePatch {
    pub agent_id: Option<String>,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub prompt_brief: Option<String>,
    pub skills: Option<Vec<String>>,
}

/// 宿主注入的可插拔 Checker 插件调用回调（避免 `zf-engine` 直接耦合运行时异步宿主状态）。
pub type PluginCheckerCallback = Arc<
    dyn Fn(
            &str,
            zf_contracts::zeroflow_checker::checker::CheckRequest,
        ) -> Result<zf_contracts::zeroflow_checker::checker::CheckResult, String>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct WorkflowEngine {
    workspace_id: String,
    workspace_root: PathBuf,
    template_root: PathBuf,
    store: Store,
    vault: ArtifactVault,
    approvals: ApprovalHub,
    node_worktree_dirs: Arc<StdMutex<HashMap<(String, String), PathBuf>>>,
    /// 宿主可信的节点 `$ZF_STAGE_DIR` 登记表（用于服务端 PreToolUse 精确放行 `stage_only`）。
    node_stage_dirs: Arc<StdMutex<HashMap<(String, String), PathBuf>>>,
    /// 节点级确定性 Doom-Loop 熔断追踪器。
    doom_loop: Arc<crate::doom_loop::DoomLoopTracker>,
    /// 宿主注入的可插拔 Checker 插件回调（供 `VerifierKind::PluginChecker` 执行）。
    plugin_checker: Arc<StdMutex<Option<PluginCheckerCallback>>>,
}

impl WorkflowEngine {
    pub fn new(
        workspace_id: impl Into<String>,
        workspace_name: impl Into<String>,
        workspace_root: impl Into<PathBuf>,
        template_root: impl Into<PathBuf>,
        store: Store,
    ) -> Result<Self, EngineError> {
        Self::new_with_truth_root(
            workspace_id,
            workspace_name,
            workspace_root,
            template_root,
            None,
            store,
        )
    }

    pub fn new_with_truth_root(
        workspace_id: impl Into<String>,
        workspace_name: impl Into<String>,
        workspace_root: impl Into<PathBuf>,
        template_root: impl Into<PathBuf>,
        truth_root: Option<PathBuf>,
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
                default_runtime: String::new(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: Vec::new(),
                mcps: vec![zf_contracts::CORE_UI_MCP_ID.into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                worktree_config: Default::default(),
                created_at: Utc::now().to_rfc3339(),
            },
        };
        store.upsert_workspace(&ws)?;

        let vault = match truth_root {
            Some(tr) => ArtifactVault::with_truth_root(&workspace_root, tr, store.clone()),
            None => ArtifactVault::new(&workspace_root, store.clone()),
        };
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
            node_worktree_dirs: Arc::new(StdMutex::new(HashMap::new())),
            node_stage_dirs: Arc::new(StdMutex::new(HashMap::new())),
            doom_loop: Arc::new(crate::doom_loop::DoomLoopTracker::new()),
            plugin_checker: Arc::new(StdMutex::new(None)),
        })
    }

    /// 将持久化安装的 `.zfw` 工作流插件包目录快照绑定到指定 Flow 实例，确保后续升级/卸载插件不影响运行中实例。
    pub fn attach_flow_package(
        &self,
        flow_id: &str,
        src_pkg_dir: &Path,
    ) -> Result<PathBuf, EngineError> {
        let dest = self.vault.flow_package_dir(flow_id);
        copy_package_dir_recursive(src_pkg_dir, &dest)
            .map_err(|e| EngineError::Vault(VaultError::Io(e)))?;
        Ok(dest)
    }

    /// 返回当前 Flow 实例绑定的 `.zfw` 插件包快照根目录（若存在）。
    pub fn flow_package_root(&self, flow_id: &str) -> Option<PathBuf> {
        let dir = self.vault.flow_package_dir(flow_id);
        if dir.is_dir() {
            Some(dir)
        } else {
            None
        }
    }

    /// 解析当前 Flow 中某个模板文件的真实路径（优先 Flow 绑定插件包快照，其次仓库/全局 template_root）。
    pub fn resolve_template_path_for_flow(&self, flow_id: &str, tpl_rel: &str) -> PathBuf {
        if let Some(pkg) = self.flow_package_root(flow_id) {
            let p = pkg.join(tpl_rel);
            if p.is_file() {
                return p;
            }
        }
        let direct = self.template_root.join(tpl_rel);
        if direct.is_file() {
            return direct;
        }
        self.template_root
            .join("builtins")
            .join("templates")
            .join(tpl_rel)
    }

    pub fn set_node_worktree_dir(&self, flow_id: &str, node_key: &str, path: PathBuf) {
        self.node_worktree_dirs
            .lock()
            .unwrap()
            .insert((flow_id.to_string(), node_key.to_string()), path);
    }

    pub fn get_node_worktree_dir(&self, flow_id: &str, node_key: &str) -> Option<PathBuf> {
        let guard = self.node_worktree_dirs.lock().unwrap();
        if let Some(p) = guard.get(&(flow_id.to_string(), node_key.to_string())) {
            return Some(p.clone());
        }
        // 支持子工作流内子节点继承所属子工作流实例的隔离 Worktree 目录
        let mut cur = node_key;
        while let Some((parent, _)) = cur.rsplit_once('/') {
            if let Some(p) = guard.get(&(flow_id.to_string(), parent.to_string())) {
                return Some(p.clone());
            }
            cur = parent;
        }
        None
    }

    pub fn clear_node_worktree_dir(&self, flow_id: &str, node_key: &str) {
        self.node_worktree_dirs
            .lock()
            .unwrap()
            .remove(&(flow_id.to_string(), node_key.to_string()));
    }

    pub fn set_node_stage_dir(&self, flow_id: &str, node_key: &str, path: PathBuf) {
        self.node_stage_dirs
            .lock()
            .unwrap()
            .insert((flow_id.to_string(), node_key.to_string()), path);
    }

    pub fn get_node_stage_dir(&self, flow_id: &str, node_key: &str) -> Option<PathBuf> {
        self.node_stage_dirs
            .lock()
            .unwrap()
            .get(&(flow_id.to_string(), node_key.to_string()))
            .cloned()
    }

    pub fn doom_loop(&self) -> &crate::doom_loop::DoomLoopTracker {
        &self.doom_loop
    }

    /// 注入宿主侧 ZPF Checker 插件调用回调。
    pub fn set_plugin_checker(&self, cb: PluginCheckerCallback) {
        *self.plugin_checker.lock().unwrap() = Some(cb);
    }

    /// 获取宿主侧注入的 ZPF Checker 插件调用回调。
    pub fn plugin_checker(&self) -> Option<PluginCheckerCallback> {
        self.plugin_checker.lock().unwrap().clone()
    }

    /// 统一记录一条错因/问题账本记录（自动补全 `workspace_id` / `workflow_id` / `created_at` 并镜像 `.zf-audit/incidents.jsonl`）。
    pub fn record_incident(
        &self,
        mut inc: zf_contracts::model::IncidentRecord,
    ) -> Result<zf_contracts::model::IncidentRecord, EngineError> {
        if inc.incident_id.trim().is_empty() {
            inc.incident_id = format!("inc-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        }
        if inc.workspace_id.trim().is_empty() {
            inc.workspace_id = self.workspace_id.clone();
        }
        if inc.workflow_id.trim().is_empty() {
            inc.workflow_id = self
                .store
                .get_flow(&inc.flow_id)
                .map(|f| f.workflow_id)
                .unwrap_or_else(|_| "unknown".into());
        }
        if inc.created_at.trim().is_empty() {
            inc.created_at = Utc::now().to_rfc3339();
        }
        self.store.insert_incident(&inc)?;
        let _ = self.vault.append_audit_incident_line(&inc.flow_id, &inc);
        Ok(inc)
    }

    /// 清理指定 Flow 下所有指向给定 Worktree 路径的节点映射（owner 合入/释放后统一收口）。
    pub fn clear_node_worktree_dirs_for_path(&self, flow_id: &str, path: &Path) {
        let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let mut guard = self.node_worktree_dirs.lock().unwrap();
        guard.retain(|(fid, _), p| {
            if fid != flow_id {
                return true;
            }
            let canon = std::fs::canonicalize(p.as_path()).unwrap_or_else(|_| p.clone());
            canon != target
        });
    }

    /// 清理指定 Flow 下的全部节点 Worktree 映射（归档/流程级释放时调用）。
    pub fn clear_flow_node_worktree_dirs(&self, flow_id: &str) {
        self.node_worktree_dirs
            .lock()
            .unwrap()
            .retain(|(fid, _), _| fid != flow_id);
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

    /// 创建处于待启动（`Pending`）状态的工作流实例：递归实例化节点与子工作流，
    /// 根 `start` 节点与所有边保持 `pending`/未激活，直至人类发送首条消息或显式启动。
    pub fn create_flow(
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
            status: flow_status_str(FlowStatus::Pending).to_string(),
            workflow_yaml: workflow_yaml.to_string(),
            inputs_json: serde_json::to_string(&inputs).unwrap_or_else(|_| "{}".into()),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            created_at: now.clone(),
            updated_at: now,
        };
        self.store.insert_flow(&flow)?;

        let mut dirs = Vec::new();
        self.instantiate_scope(flow_id, &wf, None, "", &wf.nodes, &wf.edges, &mut dirs)?;

        self.vault.init_flow_space(flow_id, workflow_yaml, &dirs)?;
        self.vault.append_event_and_refresh(
            flow_id,
            "flow_created",
            "orchestrator",
            None,
            &serde_json::json!({ "workflow_id": wf.id }),
        )?;

        Ok(self.store.get_flow(flow_id)?)
    }

    /// 幂等激活待启动的工作流：将工作流置为 `Running`，根 `start` 进入 `Running`、点亮入口边并解锁入口节点。
    pub fn begin_flow(&self, flow_id: &str) -> Result<FlowRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let mut activated = false;

        if parse_flow_status(&flow.status) == FlowStatus::Pending {
            self.store.update_flow_status(
                flow_id,
                flow_status_str(FlowStatus::Running),
                Some("start"),
            )?;
            activated = true;
        }

        if let Ok(mut start_node) = self.store.get_node(flow_id, "start") {
            if matches!(
                parse_node_status(&start_node.status),
                NodeStatus::Pending | NodeStatus::Ready
            ) {
                start_node.status = node_status_str(NodeStatus::Running).to_string();
                start_node.started_at = Some(Utc::now().to_rfc3339());
                start_node.attempts = start_node.attempts.max(1);
                self.store.upsert_node(&start_node)?;
                self.activate_edges_for_output(flow_id, None, "start", "next")?;
                activated = true;
            }
        }

        if activated {
            self.vault.append_event_and_refresh(
                flow_id,
                "flow_started",
                "orchestrator",
                None,
                &serde_json::json!({ "workflow_id": flow.workflow_id }),
            )?;
            self.unlock_ready_nodes_in_scope(flow_id, None)?;
        }

        Ok(self.store.get_flow(flow_id)?)
    }

    /// 创建并立即启动工作流实例（兼容引擎直接运行与自动化测试）：先创建再激活根 `start` 并解锁入口节点。
    pub fn start_flow(
        &self,
        flow_id: &str,
        workflow_yaml: &str,
        inputs: serde_json::Value,
    ) -> Result<FlowRecord, EngineError> {
        self.create_flow(flow_id, workflow_yaml, inputs)?;
        self.begin_flow(flow_id)
    }

    #[allow(clippy::too_many_arguments)]
    fn instantiate_scope(
        &self,
        flow_id: &str,
        wf: &WorkflowSpec,
        scope_key: Option<&str>,
        dir_prefix: &str,
        nodes: &[NodeSpec],
        edges: &[EdgeSpec],
        dirs: &mut Vec<String>,
    ) -> Result<(), EngineError> {
        let prefix = |local: &str| -> String {
            match scope_key {
                Some(p) => format!("{p}/{local}"),
                None => local.to_string(),
            }
        };

        for node in nodes {
            let nkey = prefix(&node.id);
            let dir_rel = if dir_prefix.is_empty() {
                format!("{:02}-{}", node.order, node.id)
            } else {
                format!("{dir_prefix}/{:02}-{}", node.order, node.id)
            };
            dirs.push(dir_rel.clone());

            let kind_str = node_kind_str(node.kind);
            let (agent_id, runtime_id, model_id) = match node.kind {
                NodeKind::Task => {
                    let eff = resolve_effective_node_config(wf, node, None);
                    let explicit_rt = node
                        .runtime
                        .clone()
                        .or_else(|| wf.shared.runtime.clone());
                    (eff.agent, explicit_rt, eff.model)
                }
                NodeKind::Workflow => {
                    let sub_orch = node.workflow.as_ref().and_then(|s| s.orchestrator.as_ref());
                    let agent = sub_orch
                        .map(|o| o.agent.clone())
                        .or_else(|| node.agent.clone())
                        .unwrap_or_else(|| wf.orchestrator.agent.clone());
                    let rt = sub_orch
                        .and_then(|o| o.runtime.clone())
                        .or_else(|| node.runtime.clone())
                        .or_else(|| wf.orchestrator.runtime.clone())
                        .or_else(|| wf.shared.runtime.clone());
                    let model = sub_orch
                        .and_then(|o| o.model.clone())
                        .or_else(|| node.model.clone())
                        .or_else(|| wf.orchestrator.model.clone())
                        .or_else(|| wf.shared.model.clone());
                    (Some(agent), rt, model)
                }
                NodeKind::Start | NodeKind::End => (None, None, None),
            };
            let deps_scoped: Vec<String> = node.depends_on.iter().map(|d| prefix(d)).collect();
            let outputs = if node.outputs.is_empty() {
                default_outputs_for_kind(node.kind)
            } else {
                node.outputs.clone()
            };

            self.store.upsert_node(&NodeRecord {
                flow_id: flow_id.to_string(),
                node_key: nkey.clone(),
                parent_node_key: scope_key.map(ToString::to_string),
                node_id: node.id.clone(),
                title: node.name.clone(),
                dir_rel_path: dir_rel.clone(),
                kind: kind_str.to_string(),
                is_dynamic: node.dynamic,
                mode: if node.dynamic {
                    "dynamic".into()
                } else {
                    kind_str.to_string()
                },
                status: node_status_str(NodeStatus::Pending).to_string(),
                depends_on: deps_scoped,
                outputs,
                active_output: None,
                agent_id,
                runtime_id,
                model_id,
                resume_session_id: None,
                last_summary: None,
                task_inputs_json: None,
                attempts: 0,
                rework_count: 0,
                review_rework_count: 0,
                human_turns: 0,
                started_at: None,
                finished_at: None,
            })?;

            if node.kind == NodeKind::Workflow && !node.dynamic {
                if let Some(sub) = &node.workflow {
                    self.instantiate_scope(
                        flow_id,
                        wf,
                        Some(&nkey),
                        &dir_rel,
                        &sub.nodes,
                        &sub.edges,
                        dirs,
                    )?;
                }
            }
        }

        for e in edges {
            let edge_id = match scope_key {
                Some(p) => format!("{p}::{}", e.id),
                None => e.id.clone(),
            };
            self.store.upsert_edge(&EdgeRecord {
                flow_id: flow_id.to_string(),
                edge_id,
                scope_node_key: scope_key.map(ToString::to_string),
                source_key: prefix(&e.source),
                source_output: e.source_output.clone(),
                target_key: prefix(&e.target),
                label: e.label.clone(),
                active: false,
            })?;
        }
        Ok(())
    }

    pub fn dispatch_node(&self, flow_id: &str, node_key: &str) -> Result<NodeRecord, EngineError> {
        if let Ok(flow) = self.store.get_flow(flow_id) {
            if parse_flow_status(&flow.status) == FlowStatus::Pending {
                let _ = self.begin_flow(flow_id);
            }
        }
        let mut node = self.store.get_node(flow_id, node_key)?;
        let cur = parse_node_status(&node.status);
        if matches!(cur, NodeStatus::Pending) {
            return Err(EngineError::Rejected(format!(
                "节点 `{node_key}` 前置依赖尚未完成，无法派发"
            )));
        }

        // 若同域 `start` 节点仍处于 Ready/Running，则先自动闭环 `start`
        let sibling_start_key = match &node.parent_node_key {
            Some(p) => format!("{p}/start"),
            None => "start".to_string(),
        };
        if node_key != sibling_start_key {
            if let Ok(mut st) = self.store.get_node(flow_id, &sibling_start_key) {
                if matches!(
                    parse_node_status(&st.status),
                    NodeStatus::Ready | NodeStatus::Running | NodeStatus::Interrupted
                ) {
                    st.status = node_status_str(NodeStatus::Completed).to_string();
                    st.active_output = Some("next".into());
                    st.finished_at = Some(Utc::now().to_rfc3339());
                    self.store.upsert_node(&st)?;
                    let _ = self.activate_edges_for_output(
                        flow_id,
                        node.parent_node_key.as_deref(),
                        &sibling_start_key,
                        "next",
                    );
                }
            }
        }

        ensure_node_transition(node_key, cur, NodeStatus::Running)?;
        if matches!(
            cur,
            NodeStatus::Ready
                | NodeStatus::Reworking
                | NodeStatus::Failed
                | NodeStatus::Completed
                | NodeStatus::Blocked
        ) {
            let _ = self.store.clear_node_report(flow_id, node_key);
        }
        // 重新派发/恢复执行即视为解除阻断，清理历史阻断标记
        let _ = self.store.clear_node_block(flow_id, node_key);
        node.status = node_status_str(NodeStatus::Running).to_string();
        node.attempts += 1;
        if node.started_at.is_none() {
            node.started_at = Some(Utc::now().to_rfc3339());
        }
        node.finished_at = None;
        self.store.upsert_node(&node)?;
        self.store
            .update_flow_status(flow_id, flow_status_str(FlowStatus::Running), Some(node_key))?;

        // 若为非动态工作流节点，自动进入其内部 start 节点并解锁内部入口节点
        if node.kind == "workflow" && !node.is_dynamic {
            let inner_start_key = format!("{node_key}/start");
            if let Ok(mut inner_start) = self.store.get_node(flow_id, &inner_start_key) {
                inner_start.status = node_status_str(NodeStatus::Running).to_string();
                if inner_start.started_at.is_none() {
                    inner_start.started_at = Some(Utc::now().to_rfc3339());
                }
                inner_start.attempts += 1;
                self.store.upsert_node(&inner_start)?;
                self.activate_edges_for_output(
                    flow_id,
                    Some(node_key),
                    &inner_start_key,
                    "next",
                )?;
            }
            self.unlock_ready_nodes_in_scope(flow_id, Some(node_key))?;
        }

        self.vault.append_event_and_refresh(
            flow_id,
            "node_dispatched",
            "orchestrator",
            Some(node_key),
            &serde_json::json!({ "attempt": node.attempts, "kind": node.kind }),
        )?;
        Ok(node)
    }

    pub fn set_node_session_id(
        &self,
        flow_id: &str,
        node_key: &str,
        session_id: Option<&str>,
    ) -> Result<(), EngineError> {
        self.store
            .update_node_resume_session(flow_id, node_key, session_id)?;
        Ok(())
    }

    fn has_dynamic_ancestor(
        &self,
        flow_id: &str,
        parent_key: Option<&str>,
    ) -> Result<bool, EngineError> {
        let mut cur = parent_key.map(ToString::to_string);
        let mut visited = HashSet::new();
        while let Some(pk) = cur {
            if !visited.insert(pk.clone()) {
                break;
            }
            match self.store.get_node(flow_id, &pk) {
                Ok(parent) => {
                    if parent.is_dynamic {
                        return Ok(true);
                    }
                    cur = parent.parent_node_key;
                }
                Err(StoreError::NotFound(_)) => break,
                Err(e) => return Err(EngineError::Store(e)),
            }
        }
        Ok(false)
    }

    /// 为工作流实例中的节点指定或更新 Agent（支持普通节点、子工作流节点、动态容器、动态裂化子节点及未展开的动态模板节点）。
    pub fn update_node_agent(
        &self,
        flow_id: &str,
        node_key: &str,
        agent_id: Option<&str>,
        runtime_id: Option<&str>,
        model_id: Option<&str>,
    ) -> Result<NodeRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        if matches!(parse_flow_status(&flow.status), FlowStatus::Archived) {
            return Err(EngineError::Rejected(
                "已归档的工作流不允许修改节点 Agent".into(),
            ));
        }

        let cleaned_agent = agent_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cleaned_runtime = runtime_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cleaned_model = model_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        match self.store.get_node(flow_id, node_key) {
            Ok(mut node) => {
                if matches!(node.kind.as_str(), "start" | "end") {
                    return Err(EngineError::Rejected(
                        "开始/结束控制节点不支持指定 Agent".into(),
                    ));
                }
                if node.kind == "workflow" && cleaned_agent.is_none() {
                    return Err(EngineError::Rejected(
                        "工作流节点必须指定一个编排 Agent".into(),
                    ));
                }
                let cur_status = parse_node_status(&node.status);
                if matches!(
                    cur_status,
                    NodeStatus::Running
                        | NodeStatus::Expanding
                        | NodeStatus::Verifying
                        | NodeStatus::WaitingForApproval
                ) {
                    return Err(EngineError::Rejected(format!(
                        "节点 `{node_key}` 当前处于 `{}` 状态，请先停止该节点后再更改 Agent",
                        node.status
                    )));
                }

                let prev_agent = node.agent_id.clone();
                let prev_runtime = node.runtime_id.clone();
                let prev_model = node.model_id.clone();
                let prev_session_id = node.resume_session_id.clone();
                node.agent_id = cleaned_agent.clone();
                node.runtime_id = cleaned_runtime.clone();
                node.model_id = cleaned_model.clone();
                node.resume_session_id = self.sync_node_runtime_binding_on_config_change(
                    flow_id,
                    node_key,
                    prev_agent.as_deref(),
                    prev_runtime.as_deref(),
                    prev_model.as_deref(),
                    prev_session_id.as_deref(),
                    cleaned_agent.as_deref(),
                    cleaned_runtime.as_deref(),
                    cleaned_model.as_deref(),
                )?;
                self.store.upsert_node(&node)?;

                let has_dyn_anc =
                    self.has_dynamic_ancestor(flow_id, node.parent_node_key.as_deref())?;
                if !has_dyn_anc {
                    if let Ok(mut wf) = parse_workflow_yaml(&flow.workflow_yaml) {
                        if let Some(spec) = find_node_spec_mut_exact(&mut wf, node_key) {
                            apply_agent_to_spec(
                                spec,
                                cleaned_agent.as_deref(),
                                cleaned_runtime.is_some(),
                                cleaned_model.is_some(),
                            );
                            validate_workflow(&wf)?;
                            let updated_yaml = serialize_workflow_yaml(&wf)?;
                            self.store
                                .update_flow_workflow_yaml(flow_id, &updated_yaml)?;
                            self.vault.write_managed_file(
                                flow_id,
                                "flow.yaml",
                                updated_yaml.as_bytes(),
                            )?;
                        }
                    }
                }

                self.vault.append_event_and_refresh(
                    flow_id,
                    "node_agent_updated",
                    "human",
                    Some(node_key),
                    &serde_json::json!({
                        "previous_agent": prev_agent,
                        "agent_id": node.agent_id,
                        "runtime_id": node.runtime_id,
                        "model_id": node.model_id,
                    }),
                )?;
                Ok(node)
            }
            Err(StoreError::NotFound(_)) => {
                // 未实例化节点：检查是否为未展开动态子工作流内的模板节点（如 `dev-tasks/implement`）
                let mut wf = parse_workflow_yaml(&flow.workflow_yaml)?;
                let (prev_agent, template_record) = {
                    let Some(spec) = find_node_spec_mut_exact(&mut wf, node_key) else {
                        return Err(EngineError::Store(StoreError::NotFound(format!(
                            "节点 {flow_id}/{node_key}"
                        ))));
                    };
                    if matches!(spec.kind, NodeKind::Start | NodeKind::End) {
                        return Err(EngineError::Rejected(
                            "开始/结束控制节点不支持指定 Agent".into(),
                        ));
                    }
                    if spec.kind == NodeKind::Workflow && cleaned_agent.is_none() {
                        return Err(EngineError::Rejected(
                            "工作流节点必须指定一个编排 Agent".into(),
                        ));
                    }

                    let parent_key = node_key
                        .rsplit_once('/')
                        .map(|(p, _)| p.to_string());
                    if let Some(ref pk) = parent_key {
                        if let Ok(parent_node) = self.store.get_node(flow_id, pk) {
                            if matches!(
                                parse_node_status(&parent_node.status),
                                NodeStatus::Expanding
                            ) {
                                return Err(EngineError::Rejected(format!(
                                    "动态节点 `{pk}` 正在展开中，暂不可修改内部模板 Agent"
                                )));
                            }
                        }
                    }

                    let prev = if spec.kind == NodeKind::Workflow {
                        spec.workflow
                            .as_ref()
                            .and_then(|s| s.orchestrator.as_ref())
                            .map(|o| o.agent.clone())
                            .or_else(|| spec.agent.clone())
                    } else {
                        spec.agent.clone()
                    };

                    apply_agent_to_spec(
                        spec,
                        cleaned_agent.as_deref(),
                        cleaned_runtime.is_some(),
                        cleaned_model.is_some(),
                    );

                    let outputs = if spec.outputs.is_empty() {
                        default_outputs_for_kind(spec.kind)
                    } else {
                        spec.outputs.clone()
                    };
                    let rec = NodeRecord {
                        flow_id: flow_id.to_string(),
                        node_key: node_key.to_string(),
                        parent_node_key: parent_key.clone(),
                        node_id: spec.id.clone(),
                        title: spec.name.clone(),
                        dir_rel_path: format!("{:02}-{}", spec.order, spec.id),
                        kind: node_kind_str(spec.kind).to_string(),
                        is_dynamic: spec.dynamic,
                        mode: "template_preview".to_string(),
                        status: node_status_str(NodeStatus::Pending).to_string(),
                        depends_on: spec
                            .depends_on
                            .iter()
                            .map(|d| match &parent_key {
                                Some(pk) => format!("{pk}/{d}"),
                                None => d.clone(),
                            })
                            .collect(),
                        outputs,
                        active_output: None,
                        agent_id: cleaned_agent.clone(),
                        runtime_id: cleaned_runtime.clone(),
                        model_id: cleaned_model.clone(),
                        resume_session_id: None,
                        last_summary: None,
                        task_inputs_json: None,
                        attempts: 0,
                        rework_count: 0,
                        review_rework_count: 0,
                        human_turns: 0,
                        started_at: None,
                        finished_at: None,
                    };
                    (prev, rec)
                };

                validate_workflow(&wf)?;
                let updated_yaml = serialize_workflow_yaml(&wf)?;
                self.store
                    .update_flow_workflow_yaml(flow_id, &updated_yaml)?;
                self.vault
                    .write_managed_file(flow_id, "flow.yaml", updated_yaml.as_bytes())?;
                self.vault.append_event_and_refresh(
                    flow_id,
                    "node_agent_updated",
                    "human",
                    Some(node_key),
                    &serde_json::json!({
                        "previous_agent": prev_agent,
                        "agent_id": template_record.agent_id,
                        "runtime_id": template_record.runtime_id,
                        "model_id": template_record.model_id,
                        "template_preview": true,
                    }),
                )?;
                Ok(template_record)
            }
            Err(e) => Err(EngineError::Store(e)),
        }
    }

    /// 运行期就地覆写节点配置（支持 Agent、Runtime、Model、思考等级、任务简报与节点 Skills）。
    pub fn update_node_overrides(
        &self,
        flow_id: &str,
        node_key: &str,
        patch: NodeOverridePatch,
    ) -> Result<NodeRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        if matches!(parse_flow_status(&flow.status), FlowStatus::Archived) {
            return Err(EngineError::Rejected(
                "已归档的工作流不允许修改节点配置".into(),
            ));
        }

        let cleaned_agent = patch
            .agent_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cleaned_runtime = patch
            .runtime_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cleaned_model = patch
            .model_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cleaned_effort = patch
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cleaned_brief = patch
            .prompt_brief
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cleaned_skills = patch.skills.map(|list| {
            let mut out = Vec::new();
            for item in list {
                let t = item.trim().to_string();
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
            }
            out
        });

        let apply_overrides_to_spec = |spec: &mut NodeSpec| {
            match spec.kind {
                NodeKind::Workflow => {
                    let target_agent = cleaned_agent
                        .clone()
                        .unwrap_or_else(|| DEFAULT_CORE_ORCHESTRATOR_AGENT.to_string());
                    if let Some(sub) = spec.workflow.as_mut() {
                        if let Some(orch) = sub.orchestrator.as_mut() {
                            orch.agent = target_agent.clone();
                            orch.runtime = cleaned_runtime.clone();
                            orch.model = cleaned_model.clone();
                            orch.reasoning_effort = cleaned_effort.clone();
                        } else {
                            sub.orchestrator = Some(OrchestratorSpec {
                                agent: target_agent.clone(),
                                runtime: cleaned_runtime.clone(),
                                model: cleaned_model.clone(),
                                reasoning_effort: cleaned_effort.clone(),
                                ..Default::default()
                            });
                        }
                    }
                    spec.agent = Some(target_agent);
                    spec.runtime = cleaned_runtime.clone();
                    spec.model = cleaned_model.clone();
                    spec.reasoning_effort = cleaned_effort.clone();
                    spec.prompt_brief = cleaned_brief.clone();
                    if let Some(sk) = cleaned_skills.clone() {
                        spec.skills = sk;
                    }
                }
                NodeKind::Task => {
                    spec.agent = cleaned_agent.clone();
                    spec.runtime = cleaned_runtime.clone();
                    spec.model = cleaned_model.clone();
                    spec.reasoning_effort = cleaned_effort.clone();
                    spec.prompt_brief = cleaned_brief.clone();
                    if let Some(sk) = cleaned_skills.clone() {
                        spec.skills = sk;
                    }
                }
                NodeKind::Start | NodeKind::End => {}
            }
        };

        match self.store.get_node(flow_id, node_key) {
            Ok(mut node) => {
                if matches!(node.kind.as_str(), "start" | "end") {
                    return Err(EngineError::Rejected(
                        "开始/结束控制节点不支持覆写执行配置".into(),
                    ));
                }
                let cur_status = parse_node_status(&node.status);
                if matches!(
                    cur_status,
                    NodeStatus::Running
                        | NodeStatus::Expanding
                        | NodeStatus::Verifying
                        | NodeStatus::WaitingForApproval
                ) {
                    return Err(EngineError::Rejected(format!(
                        "节点 `{node_key}` 当前处于 `{}` 状态，请先停止该节点后再修改配置",
                        node.status
                    )));
                }

                let prev_agent = node.agent_id.clone();
                let prev_runtime = node.runtime_id.clone();
                let prev_model = node.model_id.clone();
                let prev_session_id = node.resume_session_id.clone();
                node.agent_id = cleaned_agent.clone();
                node.runtime_id = cleaned_runtime.clone();
                node.model_id = cleaned_model.clone();
                node.resume_session_id = self.sync_node_runtime_binding_on_config_change(
                    flow_id,
                    node_key,
                    prev_agent.as_deref(),
                    prev_runtime.as_deref(),
                    prev_model.as_deref(),
                    prev_session_id.as_deref(),
                    cleaned_agent.as_deref(),
                    cleaned_runtime.as_deref(),
                    cleaned_model.as_deref(),
                )?;
                self.store.upsert_node(&node)?;

                let has_dyn_anc =
                    self.has_dynamic_ancestor(flow_id, node.parent_node_key.as_deref())?;
                if !has_dyn_anc {
                    if let Ok(mut wf) = parse_workflow_yaml(&flow.workflow_yaml) {
                        if let Some(spec) = find_node_spec_mut_exact(&mut wf, node_key) {
                            apply_overrides_to_spec(spec);
                            validate_workflow(&wf)?;
                            let updated_yaml = serialize_workflow_yaml(&wf)?;
                            self.store
                                .update_flow_workflow_yaml(flow_id, &updated_yaml)?;
                            self.vault.write_managed_file(
                                flow_id,
                                "flow.yaml",
                                updated_yaml.as_bytes(),
                            )?;
                        }
                    }
                }

                self.vault.append_event_and_refresh(
                    flow_id,
                    "node_overrides_updated",
                    "human",
                    Some(node_key),
                    &serde_json::json!({
                        "agent_id": node.agent_id,
                        "runtime_id": node.runtime_id,
                        "model_id": node.model_id,
                        "reasoning_effort": cleaned_effort,
                        "has_prompt_brief": cleaned_brief.is_some(),
                    }),
                )?;
                Ok(node)
            }
            Err(StoreError::NotFound(_)) => {
                let mut wf = parse_workflow_yaml(&flow.workflow_yaml)?;
                let template_record = {
                    let Some(spec) = find_node_spec_mut_exact(&mut wf, node_key) else {
                        return Err(EngineError::Store(StoreError::NotFound(format!(
                            "节点 {flow_id}/{node_key}"
                        ))));
                    };
                    if matches!(spec.kind, NodeKind::Start | NodeKind::End) {
                        return Err(EngineError::Rejected(
                            "开始/结束控制节点不支持覆写执行配置".into(),
                        ));
                    }
                    let parent_key = node_key.rsplit_once('/').map(|(p, _)| p.to_string());
                    apply_overrides_to_spec(spec);
                    let outputs = if spec.outputs.is_empty() {
                        default_outputs_for_kind(spec.kind)
                    } else {
                        spec.outputs.clone()
                    };
                    NodeRecord {
                        flow_id: flow_id.to_string(),
                        node_key: node_key.to_string(),
                        parent_node_key: parent_key.clone(),
                        node_id: spec.id.clone(),
                        title: spec.name.clone(),
                        dir_rel_path: format!("{:02}-{}", spec.order, spec.id),
                        kind: node_kind_str(spec.kind).to_string(),
                        is_dynamic: spec.dynamic,
                        mode: "template_preview".to_string(),
                        status: node_status_str(NodeStatus::Pending).to_string(),
                        depends_on: spec
                            .depends_on
                            .iter()
                            .map(|d| match &parent_key {
                                Some(pk) => format!("{pk}/{d}"),
                                None => d.clone(),
                            })
                            .collect(),
                        outputs,
                        active_output: None,
                        agent_id: cleaned_agent.clone(),
                        runtime_id: cleaned_runtime.clone(),
                        model_id: cleaned_model.clone(),
                        resume_session_id: None,
                        last_summary: None,
                        task_inputs_json: None,
                        attempts: 0,
                        rework_count: 0,
                        review_rework_count: 0,
                        human_turns: 0,
                        started_at: None,
                        finished_at: None,
                    }
                };
                validate_workflow(&wf)?;
                let updated_yaml = serialize_workflow_yaml(&wf)?;
                self.store
                    .update_flow_workflow_yaml(flow_id, &updated_yaml)?;
                self.vault
                    .write_managed_file(flow_id, "flow.yaml", updated_yaml.as_bytes())?;
                self.vault.append_event_and_refresh(
                    flow_id,
                    "node_overrides_updated",
                    "human",
                    Some(node_key),
                    &serde_json::json!({
                        "agent_id": template_record.agent_id,
                        "runtime_id": template_record.runtime_id,
                        "model_id": template_record.model_id,
                        "template_preview": true,
                    }),
                )?;
                Ok(template_record)
            }
            Err(e) => Err(EngineError::Store(e)),
        }
    }

    /// 节点配置变更时同步 `session_runtime_bindings` 与 `node.resume_session_id`：
    /// - 修改 `agent_id` 时清空所有厂商会话句柄并登记 `pending_handoff(NodeConfigChanged)`；
    /// - 仅修改 `runtime_id` 时保留原运行时句柄（含历史老会话自动迁入）并登记 `pending_handoff`；
    /// - 返回应写回 `node.resume_session_id` 的安全值（绝不残留旧运行时句柄）。
    #[allow(clippy::too_many_arguments)]
    fn sync_node_runtime_binding_on_config_change(
        &self,
        flow_id: &str,
        node_key: &str,
        prev_agent: Option<&str>,
        prev_runtime: Option<&str>,
        prev_model: Option<&str>,
        prev_session_id: Option<&str>,
        next_agent: Option<&str>,
        next_runtime: Option<&str>,
        next_model: Option<&str>,
    ) -> Result<Option<String>, EngineError> {
        let agent_changed = prev_agent != next_agent;
        let runtime_changed = prev_runtime != next_runtime;
        if !agent_changed && !runtime_changed {
            return Ok(prev_session_id.map(ToString::to_string));
        }

        let existing_binding = self
            .store
            .get_session_runtime_binding(flow_id, node_key)?;
        let subagent_items = self
            .store
            .list_transcript_items(flow_id, Some("subagent"), Some(node_key))
            .unwrap_or_default();
        let latest_subagent_id = subagent_items.last().map(|item| item.id).unwrap_or(0);
        let has_history = prev_session_id
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
            || !subagent_items.is_empty()
            || existing_binding.is_some();

        if !has_history {
            return Ok(None);
        }

        // 若老数据无已知运行时来源，使用 "default" 作为保守占位；
        // 实际执行时若未命中目标运行时，会话绑定状态机会安全走 CrossRuntimeHandoff。
        let prev_rt = prev_runtime
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                existing_binding
                    .as_ref()
                    .and_then(|b| b.active_runtime_id.as_deref())
            })
            .unwrap_or("default")
            .to_string();
        let next_rt = next_runtime
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");

        // 仅切换运行时且旧 binding 中尚无 prev_rt 句柄时，先把历史 resume_session_id 迁入 handles[prev_rt]，
        // 避免首次改配丢失无损切回能力。
        if !agent_changed {
            if let Some(prev_sid) = prev_session_id.map(str::trim).filter(|s| !s.is_empty()) {
                let mut rec = existing_binding.unwrap_or_else(|| SessionRuntimeBindingRecord {
                    flow_id: flow_id.to_string(),
                    scope_key: node_key.to_string(),
                    active_runtime_id: Some(prev_rt.clone()),
                    active_model_id: prev_model.map(ToString::to_string),
                    context_epoch: 1,
                    handles: BTreeMap::new(),
                    pending_handoff: None,
                    updated_at: Utc::now().to_rfc3339(),
                });
                if !rec.handles.contains_key(&prev_rt) {
                    let now = Utc::now().to_rfc3339();
                    rec.handles.insert(
                        prev_rt.clone(),
                        RuntimeHandleEntry {
                            vendor_session_id: prev_sid.to_string(),
                            model_id: prev_model.map(ToString::to_string),
                            synced_transcript_id: latest_subagent_id,
                            bound_at: now.clone(),
                            last_input_tokens: None,
                            account_fingerprint: None,
                            agent_id: None,
                        },
                    );
                    rec.updated_at = now;
                    self.store.upsert_session_runtime_binding(&rec)?;
                }
            }
        }

        let staged = self.store.stage_session_runtime_switch(
            flow_id,
            node_key,
            &prev_rt,
            prev_model,
            next_rt,
            next_model,
            HandoffReason::NodeConfigChanged,
            agent_changed,
        )?;

        if agent_changed {
            Ok(None)
        } else {
            // 仅切换运行时：若目标运行时已有缓存句柄则同步之，否则清为 None（绝不残留旧运行时 ID）
            let target_sid = staged
                .handles
                .get(next_rt)
                .map(|h| h.vendor_session_id.clone());
            Ok(target_sid)
        }
    }

    pub fn interrupt_node(&self, flow_id: &str, node_key: &str) -> Result<NodeRecord, EngineError> {
        let mut node = self.store.get_node(flow_id, node_key)?;
        let cur = parse_node_status(&node.status);
        if matches!(
            cur,
            NodeStatus::Running
                | NodeStatus::WaitingForApproval
                | NodeStatus::Expanding
                | NodeStatus::Verifying
        ) {
            ensure_node_transition(node_key, cur, NodeStatus::Interrupted)?;
            node.status = node_status_str(NodeStatus::Interrupted).to_string();
            self.store.upsert_node(&node)?;
            self.vault.append_event_and_refresh(
                flow_id,
                "node_interrupted",
                "human",
                Some(node_key),
                &serde_json::json!({ "resume_session_id": node.resume_session_id }),
            )?;
            // 人工打断自动标记阻断原因，供上级编排 Agent 识别
            let _ = self.write_node_block_marker(
                flow_id,
                &node,
                "用户主动停止节点",
                "human",
                serde_json::json!({ "trigger": "interrupt_node" }),
            );
        }
        Ok(node)
    }

    /// 若工作流当前处于 `Paused`，将其恢复为 `Running` 并写入事件日志。
    pub fn resume_flow_if_paused(&self, flow_id: &str) -> Result<bool, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        if parse_flow_status(&flow.status) != FlowStatus::Paused {
            return Ok(false);
        }
        ensure_flow_transition(FlowStatus::Paused, FlowStatus::Running)?;
        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::Running),
            flow.active_node_key.as_deref(),
        )?;
        self.vault.append_event_and_refresh(
            flow_id,
            "flow_resumed",
            "orchestrator",
            flow.active_node_key.as_deref(),
            &serde_json::json!({ "from": "paused", "to": "running" }),
        )?;
        Ok(true)
    }

    pub fn interrupt_running_nodes(&self, flow_id: &str) -> Result<Vec<String>, EngineError> {
        let mut interrupted = Vec::new();
        for mut node in self.store.list_nodes(flow_id)? {
            // start / end 为控制节点，不标记为 interrupted，避免破坏入口解锁与恢复列表
            if node.kind == "start" || node.kind == "end" {
                continue;
            }
            let cur = parse_node_status(&node.status);
            if matches!(
                cur,
                NodeStatus::Running
                    | NodeStatus::WaitingForApproval
                    | NodeStatus::Expanding
                    | NodeStatus::Verifying
            ) {
                ensure_node_transition(&node.node_key, cur, NodeStatus::Interrupted)?;
                node.status = node_status_str(NodeStatus::Interrupted).to_string();
                self.store.upsert_node(&node)?;
                let _ = self.write_node_block_marker(
                    flow_id,
                    &node,
                    "用户主动停止工作流",
                    "human",
                    serde_json::json!({ "trigger": "interrupt_flow" }),
                );
                interrupted.push(node.node_key);
            }
        }
        // 同步将处于 running / waiting_approval 的工作流置为 paused，避免会话已停止但工作流仍显示运行中
        let mut flow_paused = false;
        if let Ok(flow) = self.store.get_flow(flow_id) {
            let cur_flow = parse_flow_status(&flow.status);
            if matches!(cur_flow, FlowStatus::Running | FlowStatus::WaitingApproval) {
                ensure_flow_transition(cur_flow, FlowStatus::Paused)?;
                self.store.update_flow_status(
                    flow_id,
                    flow_status_str(FlowStatus::Paused),
                    flow.active_node_key.as_deref(),
                )?;
                flow_paused = true;
            }
        }
        if !interrupted.is_empty() || flow_paused {
            self.vault.append_event_and_refresh(
                flow_id,
                "flow_interrupted",
                "human",
                None,
                &serde_json::json!({ "nodes": interrupted, "flow_paused": flow_paused }),
            )?;
        }
        Ok(interrupted)
    }

    /// 仅标记节点因运行时/环境故障（如模型不可用、CLI 异常退出、超时）失败暂停，
    /// 不自动激活业务 `error` 路由边或触发上游节点返工，交由编排 Agent 或人类决定重试或处理。
    pub fn mark_node_runtime_failed(
        &self,
        flow_id: &str,
        node_key: &str,
        reason: &str,
    ) -> Result<NodeRecord, EngineError> {
        let mut node = self.store.get_node(flow_id, node_key)?;
        let cur = parse_node_status(&node.status);
        if matches!(
            cur,
            NodeStatus::Running
                | NodeStatus::Expanding
                | NodeStatus::Verifying
                | NodeStatus::Ready
                | NodeStatus::Reworking
                | NodeStatus::WaitingForApproval
        ) {
            ensure_node_transition(node_key, cur, NodeStatus::Failed)?;
            node.status = node_status_str(NodeStatus::Failed).to_string();
            node.active_output = None;
            node.last_summary = Some(reason.to_string());
            node.finished_at = Some(Utc::now().to_rfc3339());
            self.store.upsert_node(&node)?;
            self.vault.append_event_and_refresh(
                flow_id,
                "node_failed",
                "runtime",
                Some(node_key),
                &serde_json::json!({ "reason": reason, "exit_status": "failed" }),
            )?;
        }
        Ok(node)
    }

    pub fn mark_node_failed(
        &self,
        flow_id: &str,
        node_key: &str,
        reason: &str,
    ) -> Result<NodeRecord, EngineError> {
        let mut node = self.store.get_node(flow_id, node_key)?;
        let cur = parse_node_status(&node.status);
        if matches!(
            cur,
            NodeStatus::Running | NodeStatus::Verifying | NodeStatus::Ready | NodeStatus::Reworking
        ) {
            ensure_node_transition(node_key, cur, NodeStatus::Failed)?;
            node.status = node_status_str(NodeStatus::Failed).to_string();
            node.active_output = Some("error".into());
            node.last_summary = Some(reason.to_string());
            node.finished_at = Some(Utc::now().to_rfc3339());
            self.store.upsert_node(&node)?;
            self.activate_edges_for_output(
                flow_id,
                node.parent_node_key.as_deref(),
                node_key,
                "error",
            )?;

            // 若存在 error 输出边，则自动激活目标节点
            let wf_opt = self
                .store
                .get_flow(flow_id)
                .ok()
                .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok());
            let edges = self.store.list_edges(flow_id)?;
            for e in edges
                .into_iter()
                .filter(|e| e.source_key == node_key && e.source_output == "error")
            {
                if let Ok(mut tgt) = self.store.get_node(flow_id, &e.target_key) {
                    let t_cur = parse_node_status(&tgt.status);
                    if matches!(t_cur, NodeStatus::Pending) {
                        ensure_node_transition(&tgt.node_key, t_cur, NodeStatus::Ready)?;
                        tgt.status = node_status_str(NodeStatus::Ready).to_string();
                        self.store.upsert_node(&tgt)?;
                    } else if matches!(t_cur, NodeStatus::Completed | NodeStatus::Failed) {
                        let max_rw = wf_opt
                            .as_ref()
                            .map(|w| {
                                resolve_rework_policy_for_target(w, Some(node_key), &tgt.node_key).0
                            })
                            .unwrap_or(5);
                        let _ = self.trigger_rework(flow_id, &tgt.node_key, reason, max_rw);
                    }
                }
            }
            self.vault.append_event_and_refresh(
                flow_id,
                "node_failed",
                "executor",
                Some(node_key),
                &serde_json::json!({ "reason": reason }),
            )?;
        }
        Ok(node)
    }

    /// 登记节点交付件。
    pub fn register_artifact(
        &self,
        params: RegisterArtifactParams<'_>,
    ) -> Result<ArtifactVersionRecord, EngineError> {
        self.register_artifact_with_content(params, None)
    }

    /// 登记节点交付件（支持内联 `content` 文本直接登记，免写临时文件）。
    pub fn register_artifact_with_content(
        &self,
        params: RegisterArtifactParams<'_>,
        content: Option<String>,
    ) -> Result<ArtifactVersionRecord, EngineError> {
        let flow = self.store.get_flow(params.flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let node_rec = self.store.get_node(params.flow_id, params.node_key)?;
        let art_spec = self.find_node_artifact_spec(&wf, &node_rec, params.artifact_name)?;

        let artifact_key = format!("{}.{}", params.node_key, art_spec.name);
        let prev_rec_opt = self
            .store
            .latest_artifact_version(params.flow_id, &artifact_key)?;
        let prev_blake3_opt = prev_rec_opt.as_ref().map(|p| p.blake3.clone());
        let prev_text_opt = if art_spec.artifact_type != zf_contracts::model::ArtifactType::Binary {
            prev_rec_opt
                .as_ref()
                .and_then(|prev| self.vault.read_version_payload(params.flow_id, prev).ok())
        } else {
            None
        };

        // 自动采集本版本血缘（直接上游 + consumes 精确依赖 + model_id + template_version + produced_by_span_id）
        let lineage = self.collect_artifact_lineage(params.flow_id, &wf, &node_rec);

        let eff_template_root = self
            .flow_package_root(params.flow_id)
            .filter(|pkg| {
                art_spec
                    .template
                    .as_deref()
                    .is_none_or(|t| pkg.join(t).is_file())
            })
            .unwrap_or_else(|| self.template_root.clone());
        let git_cwd = self.get_node_worktree_dir(params.flow_id, params.node_key);

        let rec = self.vault.register_artifact_with_lineage(
            RegisterInput {
                flow_id: params.flow_id.to_string(),
                node_key: params.node_key.to_string(),
                spec: art_spec,
                dir_rel_path: node_rec.dir_rel_path,
                from_path: params.from_path,
                content,
                from_git: params.from_git,
                git_cwd,
                registered_by: params.registered_by.to_string(),
                template_root: eff_template_root,
                metadata: BTreeMap::new(),
            },
            lineage,
        )?;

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
        // 当上游交付件内容哈希实际变化时，沿血缘图局部传播 `stale` 脏标记（不影响并行无关分支）
        if rec.version >= 2
            && prev_blake3_opt
                .as_deref()
                .is_some_and(|old_h| old_h != rec.blake3)
        {
            let _ = self.propagate_artifact_staleness(
                params.flow_id,
                &rec.artifact_key,
                rec.version,
                &rec.blake3,
            );
        }
        Ok(rec)
    }

    /// 采集登记交付件时的版本血缘元数据。
    fn collect_artifact_lineage(
        &self,
        flow_id: &str,
        wf: &WorkflowSpec,
        node_rec: &NodeRecord,
    ) -> zf_vault::ArtifactLineageInput {
        let mut upstream_nodes: HashSet<String> = node_rec.depends_on.iter().cloned().collect();
        if let Ok(edges) = self.store.list_edges(flow_id) {
            for e in edges {
                if e.scope_node_key == node_rec.parent_node_key
                    && e.target_key == node_rec.node_key
                    && e.source_output != "error"
                {
                    upstream_nodes.insert(e.source_key);
                }
            }
        }
        let consumes_specs = find_node_spec(wf, &node_rec.node_key)
            .map(|ns| ns.consumes.clone())
            .unwrap_or_default();

        let mut latest_by_key: BTreeMap<String, ArtifactVersionRecord> = BTreeMap::new();
        for rec in self.store.list_artifact_versions(flow_id).unwrap_or_default() {
            latest_by_key
                .entry(rec.artifact_key.clone())
                .and_modify(|cur| {
                    if rec.version > cur.version {
                        *cur = rec.clone();
                    }
                })
                .or_insert(rec);
        }

        let mut derived_set: std::collections::BTreeSet<zf_contracts::model::ArtifactLineageRef> =
            std::collections::BTreeSet::new();
        for art in latest_by_key.values() {
            if art.node_key == node_rec.node_key {
                continue;
            }
            let by_upstream_edge = upstream_nodes.contains(&art.node_key);
            let by_consumes = consumes_specs.iter().any(|c| {
                let target = c.from.trim();
                target == art.artifact_key
                    || target
                        .strip_suffix(".*")
                        .is_some_and(|prefix| art.node_key == prefix)
            });
            if by_upstream_edge || by_consumes {
                derived_set.insert(zf_contracts::model::ArtifactLineageRef {
                    artifact_key: art.artifact_key.clone(),
                    version: art.version,
                    blake3: art.blake3.clone(),
                });
            }
        }

        let model_id = node_rec.model_id.clone().or_else(|| {
            self.store
                .latest_agent_session_for_node(flow_id, &node_rec.node_key)
                .ok()
                .flatten()
                .and_then(|s| s.model_id)
        });
        let template_version = self
            .get_node_stage_dir(flow_id, &node_rec.node_key)
            .and_then(|sd| std::fs::read_to_string(sd.join("context-manifest.json")).ok())
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| {
                v.get("template_version")
                    .and_then(|x| x.as_str())
                    .map(ToString::to_string)
            });
        let produced_by_span_id = self
            .store
            .list_dev_trace_spans(flow_id, Some(&node_rec.node_key), None, false, 0, 50)
            .ok()
            .and_then(|spans| spans.last().map(|s| s.span_id.clone()));

        zf_vault::ArtifactLineageInput {
            produced_by_span_id,
            derived_from: derived_set.into_iter().collect(),
            template_version,
            model_id,
            active_lesson_ids: Vec::new(),
        }
    }

    /// 交付件改版后沿血缘引用（及老版本拓扑边）BFS 局部传播 `stale` 脏标记；
    /// 并行无关分支的交付件严格保持 `stale == false`。
    pub fn propagate_artifact_staleness(
        &self,
        flow_id: &str,
        changed_artifact_key: &str,
        new_version: u32,
        new_blake3: &str,
    ) -> Result<StalePropagationReport, EngineError> {
        let mut latest_by_key: BTreeMap<String, ArtifactVersionRecord> = BTreeMap::new();
        for rec in self.store.list_artifact_versions(flow_id)? {
            latest_by_key
                .entry(rec.artifact_key.clone())
                .and_modify(|cur| {
                    if rec.version > cur.version {
                        *cur = rec.clone();
                    }
                })
                .or_insert(rec);
        }
        let Some(src_art) = latest_by_key.get(changed_artifact_key) else {
            return Ok(StalePropagationReport {
                source_artifact_key: changed_artifact_key.to_string(),
                new_version,
                stale_artifacts: Vec::new(),
                affected_nodes: Vec::new(),
            });
        };

        let all_edges = self.store.list_edges(flow_id)?;
        let mut queue: VecDeque<(String, String, u32, String, bool)> = VecDeque::new();
        queue.push_back((
            changed_artifact_key.to_string(),
            src_art.node_key.clone(),
            new_version,
            new_blake3.to_string(),
            false,
        ));
        let mut visited_arts: HashSet<String> = HashSet::new();
        visited_arts.insert(changed_artifact_key.to_string());

        let mut to_mark: Vec<(String, u32)> = Vec::new();
        let mut affected_nodes_set: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();

        while let Some((cur_key, cur_node, cur_ver, cur_hash, cur_is_stale)) = queue.pop_front() {
            for cand in latest_by_key.values() {
                if visited_arts.contains(&cand.artifact_key) || cand.node_key == cur_node {
                    continue;
                }
                let hit_by_lineage = cand.derived_from.iter().any(|r| {
                    r.artifact_key == cur_key
                        && (cur_is_stale || r.version != cur_ver || r.blake3 != cur_hash)
                });
                let hit_by_legacy_edge = cand.derived_from.is_empty()
                    && all_edges.iter().any(|e| {
                        e.source_output != "error"
                            && e.source_key == cur_node
                            && e.target_key == cand.node_key
                    });
                if hit_by_lineage || hit_by_legacy_edge {
                    visited_arts.insert(cand.artifact_key.clone());
                    to_mark.push((cand.artifact_key.clone(), cand.version));
                    affected_nodes_set.insert(cand.node_key.clone());
                    queue.push_back((
                        cand.artifact_key.clone(),
                        cand.node_key.clone(),
                        cand.version,
                        cand.blake3.clone(),
                        true,
                    ));
                }
            }
        }

        if !to_mark.is_empty() {
            let _ = self.store.mark_artifact_versions_stale(flow_id, &to_mark)?;
            let stale_keys: Vec<String> = to_mark.iter().map(|(k, _)| k.clone()).collect();
            let affected_nodes: Vec<String> = affected_nodes_set.iter().cloned().collect();
            let _ = self.vault.append_event_and_refresh(
                flow_id,
                "artifact_stale_propagated",
                "engine",
                Some(&src_art.node_key),
                &serde_json::json!({
                    "source_artifact_key": changed_artifact_key,
                    "new_version": new_version,
                    "stale_artifacts": stale_keys,
                    "affected_nodes": affected_nodes,
                }),
            );
            return Ok(StalePropagationReport {
                source_artifact_key: changed_artifact_key.to_string(),
                new_version,
                stale_artifacts: stale_keys,
                affected_nodes,
            });
        }

        Ok(StalePropagationReport {
            source_artifact_key: changed_artifact_key.to_string(),
            new_version,
            stale_artifacts: Vec::new(),
            affected_nodes: Vec::new(),
        })
    }

    /// 检查指定作用域的并发 Wave 分组与波次屏障状态。
    pub fn inspect_scope_waves(
        &self,
        flow_id: &str,
        scope_node_key: Option<&str>,
    ) -> Result<crate::wave::ScopeWavePlan, EngineError> {
        crate::wave::compute_scope_waves(self, flow_id, scope_node_key)
    }

    /// 收集指定 Wave 内已完成节点的 `HandoffPacket` 交接包列表。
    pub fn collect_wave_handoffs(
        &self,
        flow_id: &str,
        scope_node_key: Option<&str>,
        wave_index: usize,
    ) -> Vec<(String, HandoffPacket)> {
        crate::wave::collect_wave_handoffs_for_index(self, flow_id, scope_node_key, wave_index)
    }

    /// 尝试以默认 `"next"` 输出端口完成节点。
    pub fn complete_node(&self, flow_id: &str, node_key: &str) -> Result<NodeRecord, EngineError> {
        self.complete_node_with_output(flow_id, node_key, None, None)
    }

    /// 指定输出端口完成节点：
    /// - 对 `start` / `end` 控制节点：直接落盘闭环，并在子工作流 `end` 完成时推进父工作流节点；
    /// - 对 `task` 节点：先进入 `Verifying` 校验交付件与完整性；若存在 `review_gate` 则进入 `WaitingReview`；
    /// - 对 `workflow` 节点：收尾并点亮匹配输出端口的出边。
    pub fn complete_node_with_output(
        &self,
        flow_id: &str,
        node_key: &str,
        output: Option<&str>,
        summary: Option<&str>,
    ) -> Result<NodeRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let mut node = self.store.get_node(flow_id, node_key)?;
        let chosen_output = output
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("next")
            .to_string();

        if let Some(sum) = summary {
            node.last_summary = Some(sum.to_string());
        }

        if node.kind == "start" || node.kind == "end" {
            let cur = parse_node_status(&node.status);
            if matches!(cur, NodeStatus::Ready | NodeStatus::Pending) {
                if cur == NodeStatus::Pending {
                    ensure_node_transition(node_key, NodeStatus::Pending, NodeStatus::Ready)?;
                }
                ensure_node_transition(node_key, NodeStatus::Ready, NodeStatus::Running)?;
                node.status = node_status_str(NodeStatus::Running).to_string();
                self.store.upsert_node(&node)?;
            }
            self.finalize_node_completed(flow_id, &mut node, &chosen_output)?;
            return Ok(node);
        }

        let cur = parse_node_status(&node.status);
        if matches!(
            cur,
            NodeStatus::Failed
                | NodeStatus::Interrupted
                | NodeStatus::Blocked
                | NodeStatus::Cancelled
        ) {
            let reason = match cur {
                NodeStatus::Failed => format!(
                    "节点 `{node_key}` 当前处于 `failed` 状态（因错误中止，非正常结束），禁止直接标记完成。请先排查错误原因（{}）并恢复重试",
                    node.last_summary.as_deref().unwrap_or("未知错误")
                ),
                NodeStatus::Interrupted => format!(
                    "节点 `{node_key}` 当前处于 `interrupted` 状态（已被人工暂停，非正常结束），禁止直接标记完成。请等待人工指示或恢复执行"
                ),
                NodeStatus::Blocked => {
                    let block_reason = self
                        .store
                        .get_node_block(flow_id, node_key)
                        .ok()
                        .flatten()
                        .map(|b| b.reason)
                        .unwrap_or_else(|| "未知原因".to_string());
                    format!(
                        "节点 `{node_key}` 当前处于 `blocked` 状态（任务被阻断：{block_reason}），禁止直接标记完成。请先解除阻断原因并恢复执行"
                    )
                }
                _ => format!(
                    "节点 `{node_key}` 当前处于 `cancelled` 状态（已被中止），禁止直接标记完成"
                ),
            };
            return Err(EngineError::Rejected(reason));
        }
        // 节点已通过 zf node finish 自动完成时，编排再次调用 zf node accept 同出口保持幂等成功
        if cur == NodeStatus::Completed
            && (output.is_none() || node.active_output.as_deref().unwrap_or("next") == chosen_output)
        {
            self.store.upsert_node(&node)?;
            self.vault.refresh_flow_docs(flow_id)?;
            return Ok(node);
        }
        let is_error_exit = chosen_output == "error"
            || node
                .outputs
                .iter()
                .any(|o| o.id == chosen_output && o.kind == OutputKind::Error);

        ensure_node_transition(node_key, cur, NodeStatus::Verifying)?;
        if !is_error_exit {
            // 先校验受管文件完整性（保留 TamperDetected 精确错误类型），再核验必填交付件、递归子节点与人工审核交付件
            self.verify_node_required_artifacts(&wf, &node)?;
            let check = self
                .vault
                .check_deliverable_completeness(flow_id, &wf, Some(node_key), true)?;
            if !check.passed {
                return Err(EngineError::CheckFailed {
                    message: format_check_failure_message(node_key, &check),
                    check: Box::new(check),
                });
            }
        }

        node.status = node_status_str(NodeStatus::Verifying).to_string();
        node.active_output = Some(chosen_output.clone());
        self.store.upsert_node(&node)?;

        self.finalize_node_completed(flow_id, &mut node, &chosen_output)?;
        Ok(node)
    }

    /// 兼容旧计划块自动展开（基于 `plan_source` 中的 `zeroflow-plan`），底层复用 `dynamic_split_node`。
    pub fn expand_dynamic_node(
        &self,
        flow_id: &str,
        container_key: &str,
    ) -> Result<NodeRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let node_spec = find_node_spec(&wf, container_key)
            .filter(|n| n.dynamic)
            .ok_or_else(|| EngineError::Rejected(format!("`{container_key}` 不是 dynamic 节点")))?;

        let mut container = self.store.get_node(flow_id, container_key)?;
        let cur = parse_node_status(&container.status);

        // 若容器已停在 WaitingPlanApproval 且存在未裁决的 PlanGate 审批单，则幂等返回以避免重复建单
        if cur == NodeStatus::WaitingPlanApproval {
            let has_pending_plan_gate = self
                .store
                .list_approvals(flow_id)?
                .into_iter()
                .any(|a| {
                    a.node_key == container_key
                        && a.kind == ApprovalKind::PlanGate
                        && a.status == ApprovalStatus::Pending
                });
            if has_pending_plan_gate {
                return Ok(container);
            }
        }

        // 若容器处于 Running 且已存在动态展开子节点，禁止重复覆盖展开（未展开的空容器允许从 Running/Failed/Interrupted/Reworking 展开）
        let existing_children_count = self
            .store
            .list_nodes(flow_id)?
            .into_iter()
            .filter(|n| n.parent_node_key.as_deref() == Some(container_key))
            .count();
        if existing_children_count > 0 && cur == NodeStatus::Running {
            return Err(EngineError::Rejected(format!(
                "动态节点 `{container_key}` 已展开（已有 {existing_children_count} 个子节点），无需重复展开；请通过 `zf flow status` 查看内部子任务或对指定子任务触发返工"
            )));
        }

        // 先校验状态迁移与上游计划合法性，再落盘进入 Expanding，防止计划校验失败导致容器卡死在 expanding
        ensure_node_transition(container_key, cur, NodeStatus::Expanding)?;
        let plan = self.load_and_validate_dynamic_plan(flow_id, node_spec)?;
        let constraints = node_spec.constraints.clone().unwrap_or_default();

        container.status = node_status_str(NodeStatus::Expanding).to_string();
        if !matches!(cur, NodeStatus::Running | NodeStatus::Expanding) {
            container.attempts += 1;
        } else {
            container.attempts = container.attempts.max(1);
        }
        if container.started_at.is_none() {
            container.started_at = Some(Utc::now().to_rfc3339());
        }
        container.finished_at = None;
        self.store.upsert_node(&container)?;

        // 无人值守过夜档位允许自动越过 PlanGate 直接展开；严控/标准档位严格遵循 approve_plan_before_expand
        let require_plan_gate = constraints.approve_plan_before_expand
            && wf.autonomy_profile != AutonomyProfile::UnattendedOvernight;

        if require_plan_gate {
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
                    agent: t.agent.clone(),
                    runtime: t.runtime.clone(),
                    model: t.model.clone(),
                    brief: t
                        .inputs
                        .get("brief")
                        .or_else(|| t.inputs.get("scope"))
                        .and_then(|v| v.as_str())
                        .map(ToString::to_string),
                })
                .collect();
            let apr = self.approvals.create_plan_gate(
                flow_id,
                container_key,
                &plan.summary,
                summaries,
                Some(constraints.max_concurrency),
            )?;
            self.vault.append_event_and_refresh(
                flow_id,
                "plan_gate_requested",
                "engine",
                Some(container_key),
                &serde_json::json!({ "approval_id": apr.approval_id }),
            )?;
            return Ok(container);
        }

        self.instantiate_split_from_plan(flow_id, &wf, container_key, node_spec, &plan, false)?;
        Ok(self.store.get_node(flow_id, container_key)?)
    }

    /// 由编排 Agent 直接触发 `dynamic: true`（普通或工作流）节点的裂化并自定义裂化子图连线。
    pub fn dynamic_split_node(
        &self,
        flow_id: &str,
        container_key: &str,
        items: Vec<DynamicSplitItem>,
        edges: Vec<DynamicSplitEdge>,
    ) -> Result<Vec<NodeRecord>, EngineError> {
        if items.is_empty() {
            return Err(EngineError::Rejected("动态裂化至少需要 1 个子实例".into()));
        }
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let container_spec = find_node_spec(&wf, container_key)
            .filter(|n| n.dynamic)
            .ok_or_else(|| {
                EngineError::Rejected(format!("节点 `{container_key}` 未开启 dynamic 属性"))
            })?;
        let constraints = container_spec.constraints.clone().unwrap_or_default();
        if items.len() > constraints.max_nodes as usize {
            return Err(EngineError::Plan(PlanError::TooManyTasks {
                actual: items.len(),
                limit: constraints.max_nodes,
            }));
        }

        let mut seen = HashSet::new();
        for item in &items {
            if !is_valid_slug(&item.id)
                || item.id == "start"
                || item.id == "end"
                || !seen.insert(item.id.clone())
            {
                return Err(EngineError::Plan(PlanError::InvalidTaskId(item.id.clone())));
            }
        }

        // 将 container 状态置为 Running（支持 Ready/Expanding/WaitingPlanApproval/Reworking/Failed/Interrupted 恢复展开）
        let mut container = self.store.get_node(flow_id, container_key)?;
        let cur = parse_node_status(&container.status);
        if matches!(
            cur,
            NodeStatus::Ready
                | NodeStatus::Expanding
                | NodeStatus::WaitingPlanApproval
                | NodeStatus::Reworking
                | NodeStatus::Failed
                | NodeStatus::Interrupted
                | NodeStatus::Blocked
        ) {
            ensure_node_transition(container_key, cur, NodeStatus::Running)?;
            let _ = self.store.clear_node_block(flow_id, container_key);
            container.status = node_status_str(NodeStatus::Running).to_string();
            container.finished_at = None;
            if container.attempts == 0 {
                container.attempts = 1;
            }
            if container.started_at.is_none() {
                container.started_at = Some(Utc::now().to_rfc3339());
            }
            self.store.upsert_node(&container)?;
        }
        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::Running),
            Some(container_key),
        )?;

        self.instantiate_dynamic_items(
            flow_id,
            &wf,
            &container,
            container_spec,
            &items,
            &edges,
            false,
        )
    }

    fn instantiate_split_from_plan(
        &self,
        flow_id: &str,
        wf: &WorkflowSpec,
        container_key: &str,
        container_spec: &NodeSpec,
        plan: &DynamicPlan,
        allow_item_overrides: bool,
    ) -> Result<(), EngineError> {
        let mut container = self.store.get_node(flow_id, container_key)?;
        let cur = parse_node_status(&container.status);
        if cur != NodeStatus::Running {
            ensure_node_transition(container_key, cur, NodeStatus::Running)?;
            container.status = node_status_str(NodeStatus::Running).to_string();
            container.finished_at = None;
            self.store.upsert_node(&container)?;
        }
        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::Running),
            Some(container_key),
        )?;

        let items: Vec<DynamicSplitItem> = plan
            .tasks
            .iter()
            .map(|t| DynamicSplitItem {
                id: t.id.clone(),
                title: t.title.clone(),
                brief: t
                    .inputs
                    .get("brief")
                    .or_else(|| t.inputs.get("scope"))
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string),
                agent: t.agent.clone(),
                runtime: t.runtime.clone(),
                model: t.model.clone(),
                depends_on: t.depends_on.clone(),
                inputs: t.inputs.clone(),
                scope: t.scope.clone(),
                verify: t.verify.clone(),
            })
            .collect();
        self.instantiate_dynamic_items(
            flow_id,
            wf,
            &container,
            container_spec,
            &items,
            &[],
            allow_item_overrides,
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn instantiate_dynamic_items(
        &self,
        flow_id: &str,
        wf: &WorkflowSpec,
        container: &NodeRecord,
        container_spec: &NodeSpec,
        items: &[DynamicSplitItem],
        custom_edges: &[DynamicSplitEdge],
        allow_item_overrides: bool,
    ) -> Result<Vec<NodeRecord>, EngineError> {
        let container_key = &container.node_key;
        let container_dir = &container.dir_rel_path;
        self.store.delete_edges_in_scope(flow_id, Some(container_key))?;

        let mut dirs = Vec::new();
        let start_key = format!("{container_key}/start");
        let end_key = format!("{container_key}/end");

        let start_rec = NodeRecord {
            flow_id: flow_id.to_string(),
            node_key: start_key.clone(),
            parent_node_key: Some(container_key.clone()),
            node_id: "start".into(),
            title: "开始".into(),
            dir_rel_path: format!("{container_dir}/00-start"),
            kind: "start".into(),
            is_dynamic: false,
            mode: "start".into(),
            status: node_status_str(NodeStatus::Completed).to_string(),
            depends_on: Vec::new(),
            outputs: default_outputs_for_kind(NodeKind::Start),
            active_output: Some("next".into()),
            agent_id: None,
            runtime_id: None,
            model_id: None,
            resume_session_id: None,
            last_summary: None,
            task_inputs_json: None,
            attempts: 1,
            rework_count: 0,
            review_rework_count: 0,
            human_turns: 0,
            started_at: Some(Utc::now().to_rfc3339()),
            finished_at: Some(Utc::now().to_rfc3339()),
        };
        self.store.upsert_node(&start_rec)?;

        let mut created = Vec::new();
        let child_kind = node_kind_str(container_spec.kind);
        let child_outputs = if container_spec.outputs.is_empty() {
            default_outputs_for_kind(container_spec.kind)
        } else {
            container_spec.outputs.clone()
        };

        // 构建边列表并反推 depends_on
        let mut raw_edges: Vec<EdgeSpec> = Vec::new();
        if !custom_edges.is_empty() {
            for (idx, ce) in custom_edges.iter().enumerate() {
                raw_edges.push(EdgeSpec {
                    id: format!("dyn-e{}", idx + 1),
                    source: ce.source.clone(),
                    source_output: ce.source_output.clone(),
                    target: ce.target.clone(),
                    label: ce.label.clone(),
                });
            }
        } else {
            for item in items {
                for dep in &item.depends_on {
                    raw_edges.push(EdgeSpec {
                        id: format!("dyn-{dep}->{}", item.id),
                        source: dep.clone(),
                        source_output: "next".into(),
                        target: item.id.clone(),
                        label: Some("下一步".into()),
                    });
                }
            }
        }

        // 若没有从 start 出发的边，将所有入度为 0 的子项挂到 start
        if !raw_edges.iter().any(|e| e.source == "start") {
            let has_in: HashSet<String> = raw_edges
                .iter()
                .filter(|e| e.source_output != "error" && e.source != "start")
                .map(|e| e.target.clone())
                .collect();
            for item in items {
                if !has_in.contains(item.id.as_str()) {
                    raw_edges.push(EdgeSpec {
                        id: format!("dyn-start->{}", item.id),
                        source: "start".into(),
                        source_output: "next".into(),
                        target: item.id.clone(),
                        label: Some("开始".into()),
                    });
                }
            }
        }
        // 若没有指向 end 的边，将所有出度为 0 的叶子子项连向 end
        if !raw_edges.iter().any(|e| e.target == "end") {
            let has_out: HashSet<String> = raw_edges
                .iter()
                .filter(|e| e.source_output != "error" && e.target != "end")
                .map(|e| e.source.clone())
                .collect();
            for item in items {
                if !has_out.contains(item.id.as_str()) {
                    raw_edges.push(EdgeSpec {
                        id: format!("dyn-{}->end", item.id),
                        source: item.id.clone(),
                        source_output: "next".into(),
                        target: "end".into(),
                        label: Some("完成".into()),
                    });
                }
            }
        }

        let scope_prefix = |id: &str| -> String { format!("{container_key}/{id}") };

        for (idx, item) in items.iter().enumerate() {
            let sub_order = idx + 1;
            let child_key = scope_prefix(&item.id);
            let child_dir = format!("{container_dir}/{sub_order:02}-{}", item.id);
            dirs.push(child_dir.clone());
            self.vault.ensure_sub_dir(flow_id, &child_dir)?;

            let sub_orch = container_spec
                .workflow
                .as_ref()
                .and_then(|s| s.orchestrator.as_ref());
            let item_agent = if allow_item_overrides {
                item.agent.clone().filter(|s| !s.trim().is_empty())
            } else {
                None
            };
            let item_runtime = if allow_item_overrides {
                item.runtime.clone().filter(|s| !s.trim().is_empty())
            } else {
                None
            };
            let item_model = if allow_item_overrides {
                item.model.clone().filter(|s| !s.trim().is_empty())
            } else {
                None
            };
            let (agent, runtime, model) = if container_spec.kind == NodeKind::Workflow {
                let ag = item_agent
                    .or_else(|| container.agent_id.clone())
                    .or_else(|| sub_orch.map(|o| o.agent.clone()))
                    .or_else(|| container_spec.agent.clone())
                    .or_else(|| Some(wf.orchestrator.agent.clone()));
                let rt = item_runtime
                    .or_else(|| container.runtime_id.clone())
                    .or_else(|| sub_orch.and_then(|o| o.runtime.clone()))
                    .or_else(|| container_spec.runtime.clone())
                    .or_else(|| wf.orchestrator.runtime.clone())
                    .or_else(|| wf.shared.runtime.clone());
                let md = item_model
                    .or_else(|| container.model_id.clone())
                    .or_else(|| sub_orch.and_then(|o| o.model.clone()))
                    .or_else(|| container_spec.model.clone())
                    .or_else(|| wf.orchestrator.model.clone())
                    .or_else(|| wf.shared.model.clone());
                (ag, rt, md)
            } else {
                let ag = item_agent
                    .or_else(|| container.agent_id.clone())
                    .or_else(|| container_spec.agent.clone());
                let rt = item_runtime
                    .or_else(|| container.runtime_id.clone())
                    .or_else(|| container_spec.runtime.clone())
                    .or_else(|| wf.shared.runtime.clone());
                let md = item_model
                    .or_else(|| container.model_id.clone())
                    .or_else(|| container_spec.model.clone())
                    .or_else(|| wf.shared.model.clone());
                (ag, rt, md)
            };

            let deps_from_edges: Vec<String> = raw_edges
                .iter()
                .filter(|e| e.target == item.id && e.source_output != "error")
                .map(|e| scope_prefix(&e.source))
                .collect();

            let rec = NodeRecord {
                flow_id: flow_id.to_string(),
                node_key: child_key.clone(),
                parent_node_key: Some(container_key.clone()),
                node_id: item.id.clone(),
                title: item.title.clone(),
                dir_rel_path: child_dir.clone(),
                kind: child_kind.to_string(),
                is_dynamic: false,
                mode: format!("dynamic_item:{child_kind}"),
                status: node_status_str(NodeStatus::Pending).to_string(),
                depends_on: deps_from_edges,
                outputs: child_outputs.clone(),
                active_output: None,
                agent_id: agent,
                runtime_id: runtime,
                model_id: model,
                resume_session_id: None,
                last_summary: item.brief.clone(),
                // 持久化动态子任务规格快照，供派发路径渲染子节点 `{{task.*}}` 模板并保留 scope / verify
                task_inputs_json: serde_json::to_string(&zf_contracts::plan::DynamicTaskSpec {
                    id: item.id.clone(),
                    title: item.title.clone(),
                    depends_on: item.depends_on.clone(),
                    agent: item.agent.clone(),
                    runtime: item.runtime.clone(),
                    model: item.model.clone(),
                    inputs: item.inputs.clone(),
                    scope: item.scope.clone(),
                    verify: item.verify.clone(),
                })
                .ok(),
                attempts: 0,
                rework_count: 0,
                review_rework_count: 0,
                human_turns: 0,
                started_at: None,
                finished_at: None,
            };
            self.store.upsert_node(&rec)?;
            created.push(rec);

            if container_spec.kind == NodeKind::Workflow {
                if let Some(sub) = &container_spec.workflow {
                    self.instantiate_scope(
                        flow_id,
                        wf,
                        Some(&child_key),
                        &child_dir,
                        &sub.nodes,
                        &sub.edges,
                        &mut dirs,
                    )?;
                }
            }
        }

        let end_deps: Vec<String> = raw_edges
            .iter()
            .filter(|e| e.target == "end" && e.source_output != "error")
            .map(|e| scope_prefix(&e.source))
            .collect();
        let end_rec = NodeRecord {
            flow_id: flow_id.to_string(),
            node_key: end_key,
            parent_node_key: Some(container_key.clone()),
            node_id: "end".into(),
            title: "结束".into(),
            dir_rel_path: format!("{container_dir}/99-end"),
            kind: "end".into(),
            is_dynamic: false,
            mode: "end".into(),
            status: node_status_str(NodeStatus::Pending).to_string(),
            depends_on: end_deps,
            outputs: Vec::new(),
            active_output: None,
            agent_id: None,
            runtime_id: None,
            model_id: None,
            resume_session_id: None,
            last_summary: None,
            task_inputs_json: None,
            attempts: 0,
            rework_count: 0,
            review_rework_count: 0,
            human_turns: 0,
            started_at: None,
            finished_at: None,
        };
        self.store.upsert_node(&end_rec)?;

        for d in &dirs {
            self.vault.ensure_sub_dir(flow_id, d)?;
        }

        for e in &raw_edges {
            self.store.upsert_edge(&EdgeRecord {
                flow_id: flow_id.to_string(),
                edge_id: format!("{container_key}::{}", e.id),
                scope_node_key: Some(container_key.clone()),
                source_key: scope_prefix(&e.source),
                source_output: e.source_output.clone(),
                target_key: scope_prefix(&e.target),
                label: e.label.clone(),
                active: e.source == "start",
            })?;
        }

        self.unlock_ready_nodes_in_scope(flow_id, Some(container_key))?;
        self.vault.append_event_and_refresh(
            flow_id,
            "dynamic_split",
            "orchestrator",
            Some(container_key),
            &serde_json::json!({ "item_count": items.len() }),
        )?;
        Ok(created)
    }

    /// 发起提问或权限请求并持续阻塞等待人类裁决。在阻塞前先更新状态并回调 `on_created` 以便 UI 立即弹出交互选择框；
    /// `resume_session_id` 会持久化到节点与审批单，供进程重启后的裁决唤醒恢复使用。
    #[allow(clippy::too_many_arguments)]
    pub async fn request_approval_blocking(
        &self,
        flow_id: &str,
        node_key: &str,
        kind: ApprovalKind,
        payload: ApprovalPayload,
        resume_session_id: Option<&str>,
        on_created: Option<&(dyn Fn(&ApprovalRecord) + Send + Sync)>,
    ) -> Result<WaitOutcome, EngineError> {
        let apr = self.approvals.create_approval(
            flow_id,
            node_key,
            kind,
            payload,
            resume_session_id,
        )?;
        if let Ok(mut node) = self.store.get_node(flow_id, node_key) {
            let cur = parse_node_status(&node.status);
            if matches!(cur, NodeStatus::Running) {
                let _ = ensure_node_transition(node_key, cur, NodeStatus::WaitingForApproval);
                node.status = node_status_str(NodeStatus::WaitingForApproval).to_string();
                if let Some(rsid) = resume_session_id {
                    node.resume_session_id = Some(rsid.to_string());
                }
                self.store.upsert_node(&node)?;
            }
        }
        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::WaitingApproval),
            Some(node_key),
        )?;
        self.vault.append_event_and_refresh(
            flow_id,
            "approval_requested",
            "executor",
            Some(node_key),
            &serde_json::json!({ "approval_id": apr.approval_id, "kind": apr.kind }),
        )?;
        if let Some(cb) = on_created {
            cb(&apr);
        }

        let outcome = self
            .approvals
            .wait_for_resolution(&apr.approval_id)
            .await?;
        Ok(outcome)
    }

    /// 同步创建交付件人工评审单并将节点置为 `waiting_review`（供非阻塞发起或同步测试直接调用）。
    pub fn request_artifact_review(
        &self,
        flow_id: &str,
        node_key: &str,
        artifact_key: &str,
        patchset_version: Option<u32>,
        title: Option<&str>,
    ) -> Result<ApprovalRecord, EngineError> {
        let apr = self.approvals.create_artifact_review(
            flow_id,
            node_key,
            artifact_key,
            patchset_version,
            title,
        )?;
        if let Ok(mut node) = self.store.get_node(flow_id, node_key) {
            let cur = parse_node_status(&node.status);
            if matches!(
                cur,
                NodeStatus::Running | NodeStatus::Verifying | NodeStatus::Reworking
            ) {
                node.status = node_status_str(NodeStatus::WaitingReview).to_string();
                self.store.upsert_node(&node)?;
            }
        }
        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::WaitingApproval),
            Some(node_key),
        )?;
        self.vault.append_event_and_refresh(
            flow_id,
            "review_requested",
            "executor",
            Some(node_key),
            &serde_json::json!({
                "approval_id": apr.approval_id,
                "artifact_key": artifact_key,
            }),
        )?;
        Ok(apr)
    }

    /// 发起交付件评审（默认阻塞等待人类完成评审后返回裁决与行级批注）。
    #[allow(clippy::too_many_arguments)]
    pub async fn submit_review_blocking(
        &self,
        flow_id: &str,
        node_key: &str,
        artifact_key: &str,
        patchset_version: Option<u32>,
        title: Option<&str>,
        wait: bool,
        on_created: Option<&(dyn Fn(&ApprovalRecord) + Send + Sync)>,
    ) -> Result<(ApprovalRecord, Option<WaitOutcome>), EngineError> {
        let apr = self.request_artifact_review(
            flow_id,
            node_key,
            artifact_key,
            patchset_version,
            title,
        )?;
        if let Some(cb) = on_created {
            cb(&apr);
        }

        if !wait {
            return Ok((apr, None));
        }
        let wait_out = self
            .approvals
            .wait_for_resolution(&apr.approval_id)
            .await?;
        let refreshed = self.store.get_approval(&apr.approval_id).unwrap_or(apr);
        Ok((refreshed, Some(wait_out)))
    }

    /// 人类提交审批或 Gerrit 评审结论，并自动推进或触发返工。
    pub fn submit_approval(
        &self,
        approval_id: &str,
        verdict: ApprovalVerdict,
    ) -> Result<SubmitOutcome, EngineError> {
        // 原子性预校验：若 ApprovePlan 存在环路/越权或 GraphPatch 校验失败，在落盘裁决前拦截，保留审批单为 Pending
        if let Ok(pre) = self.store.get_approval(approval_id) {
            if pre.status == ApprovalStatus::Pending {
                match (&pre.kind, &verdict) {
                    (
                        ApprovalKind::PlanGate,
                        ApprovalVerdict::ApprovePlan { summary, tasks, .. },
                    ) => {
                        let flow = self.store.get_flow(&pre.flow_id)?;
                        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
                        let node_spec = find_node_spec(&wf, &pre.node_key).ok_or_else(|| {
                            EngineError::Rejected(format!("未知节点 `{}`", pre.node_key))
                        })?;
                        let constraints = node_spec.constraints.clone().unwrap_or_default();
                        let check_plan = DynamicPlan {
                            schema: "zeroflow-plan/v1".into(),
                            summary: summary.clone().unwrap_or_default(),
                            tasks: tasks
                                .iter()
                                .map(|t| DynamicTaskSpec {
                                    id: t.id.trim().to_string(),
                                    title: t.title.trim().to_string(),
                                    depends_on: t.depends_on.clone(),
                                    agent: t
                                        .agent
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string),
                                    runtime: t
                                        .runtime
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string),
                                    model: t
                                        .model
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string),
                                    inputs: BTreeMap::new(),
                                    ..Default::default()
                                })
                                .collect(),
                        };
                        validate_plan(&check_plan, &constraints)?;
                    }
                    (
                        ApprovalKind::GraphPatch,
                        ApprovalVerdict::Approve { .. } | ApprovalVerdict::AllowOnce,
                    ) => {
                        if let ApprovalPayload::GraphPatch { patch, .. } = &pre.payload {
                            self.validate_graph_patch_tx(&pre.flow_id, patch)?;
                        }
                    }
                    _ => {}
                }
            }
        }

        let outcome = self.approvals.submit_decision(approval_id, verdict.clone())?;
        let flow_id = &outcome.record.flow_id;
        let node_key = &outcome.record.node_key;

        match outcome.record.kind {
            ApprovalKind::PlanGate => match &verdict {
                ApprovalVerdict::Approve { .. } | ApprovalVerdict::AllowOnce => {
                    let flow = self.store.get_flow(flow_id)?;
                    let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
                    let node_spec = find_node_spec(&wf, node_key)
                        .ok_or_else(|| EngineError::Rejected(format!("未知节点 `{node_key}`")))?;
                    let plan = self.load_and_validate_dynamic_plan(flow_id, node_spec)?;
                    self.instantiate_split_from_plan(flow_id, &wf, node_key, node_spec, &plan, false)?;
                }
                ApprovalVerdict::ApprovePlan {
                    summary,
                    tasks,
                    max_concurrency,
                } => {
                    let flow = self.store.get_flow(flow_id)?;
                    let mut wf = parse_workflow_yaml(&flow.workflow_yaml)?;
                    let node_spec_snapshot = find_node_spec(&wf, node_key)
                        .cloned()
                        .ok_or_else(|| EngineError::Rejected(format!("未知节点 `{node_key}`")))?;
                    let constraints = node_spec_snapshot.constraints.clone().unwrap_or_default();

                    let edited_plan = DynamicPlan {
                        schema: "zeroflow-plan/v1".into(),
                        summary: summary.clone().unwrap_or_default(),
                        tasks: tasks
                            .iter()
                            .map(|t| {
                                let mut inputs = BTreeMap::new();
                                if let Some(b) = t.brief.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                    inputs.insert(
                                        "brief".into(),
                                        serde_json::Value::String(b.to_string()),
                                    );
                                }
                                DynamicTaskSpec {
                                    id: t.id.trim().to_string(),
                                    title: t.title.trim().to_string(),
                                    depends_on: t.depends_on.clone(),
                                    agent: t
                                        .agent
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string),
                                    runtime: t
                                        .runtime
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string),
                                    model: t
                                        .model
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string),
                                    inputs,
                                    ..Default::default()
                                }
                            })
                            .collect(),
                    };
                    validate_plan(&edited_plan, &constraints)?;

                    if let Some(mc) = max_concurrency.filter(|v| *v >= 1) {
                        if let Some(spec_mut) = find_node_spec_mut_exact(&mut wf, node_key) {
                            let c = spec_mut.constraints.get_or_insert_with(Default::default);
                            c.max_concurrency = mc;
                            if let Ok(updated_yaml) = serialize_workflow_yaml(&wf) {
                                let _ = self
                                    .store
                                    .update_flow_workflow_yaml(flow_id, &updated_yaml);
                                let _ = self.vault.write_managed_file(
                                    flow_id,
                                    "flow.yaml",
                                    updated_yaml.as_bytes(),
                                );
                            }
                        }
                    }

                    let refreshed_spec = find_node_spec(&wf, node_key)
                        .ok_or_else(|| EngineError::Rejected(format!("未知节点 `{node_key}`")))?;
                    self.instantiate_split_from_plan(
                        flow_id,
                        &wf,
                        node_key,
                        refreshed_spec,
                        &edited_plan,
                        true,
                    )?;
                    self.vault.append_event_and_refresh(
                        flow_id,
                        "plan_gate_approved_with_override",
                        "human",
                        Some(node_key),
                        &serde_json::json!({
                            "approval_id": approval_id,
                            "task_count": edited_plan.tasks.len(),
                            "max_concurrency": max_concurrency,
                        }),
                    )?;
                }
                ApprovalVerdict::RequestChanges { summary, .. }
                | ApprovalVerdict::Deny { reason: summary } => {
                    self.trigger_rework(flow_id, node_key, summary, 5)?;
                }
                _ => {}
            },
            ApprovalKind::GraphPatch => match &verdict {
                ApprovalVerdict::Approve { .. } | ApprovalVerdict::AllowOnce => {
                    if let ApprovalPayload::GraphPatch { patch, .. } = &outcome.record.payload {
                        self.apply_graph_patch_tx(flow_id, patch.clone(), "human_approved_patch")?;
                    }
                }
                ApprovalVerdict::Deny { reason } => {
                    self.vault.append_event_and_refresh(
                        flow_id,
                        "graph_patch_rejected",
                        "human",
                        Some(node_key),
                        &serde_json::json!({ "approval_id": approval_id, "reason": reason }),
                    )?;
                }
                ApprovalVerdict::RequestChanges { summary, .. } => {
                    self.vault.append_event_and_refresh(
                        flow_id,
                        "graph_patch_rejected",
                        "human",
                        Some(node_key),
                        &serde_json::json!({ "approval_id": approval_id, "reason": summary }),
                    )?;
                }
                _ => {}
            },
            ApprovalKind::ArtifactReview => {
                // 固化不可变人工审核交付件（绑定被审产物版本与 BLAKE3），供后续 zf node finish 客观核验
                if let ApprovalPayload::ArtifactReview {
                    artifact_key,
                    patchset_version,
                    ..
                } = &outcome.record.payload
                {
                    let (verdict_tag, summary_text) = match &verdict {
                        ApprovalVerdict::Approve { summary, .. } => (
                            "approved",
                            summary.clone().unwrap_or_default(),
                        ),
                        ApprovalVerdict::RequestChanges { summary, .. } => {
                            ("request_changes", summary.clone())
                        }
                        ApprovalVerdict::Comment { summary, .. } => {
                            ("commented", summary.clone())
                        }
                        _ => ("commented", String::new()),
                    };
                    if let Some(art_ver) = self
                        .store
                        .list_artifact_versions(flow_id)?
                        .into_iter()
                        .find(|v| v.artifact_key == *artifact_key && v.version == *patchset_version)
                    {
                        let target_node_key = art_ver.node_key.clone();
                        let dir_rel_path = self
                            .store
                            .get_node(flow_id, &target_node_key)
                            .map(|n| n.dir_rel_path)
                            .unwrap_or_else(|_| target_node_key.clone());
                        let threads = self
                            .store
                            .list_review_threads(flow_id, Some(artifact_key))
                            .unwrap_or_default();
                        if let Ok(rev_deliv) =
                            self.vault.write_review_deliverable(WriteReviewDeliverableInput {
                                flow_id: flow_id.to_string(),
                                node_key: target_node_key.clone(),
                                dir_rel_path,
                                approval_id: approval_id.to_string(),
                                artifact_key: artifact_key.clone(),
                                artifact_name: art_ver.name.clone(),
                                reviewed_version: art_ver.version,
                                reviewed_blake3: art_ver.blake3.clone(),
                                verdict: verdict_tag.to_string(),
                                summary: summary_text.clone(),
                                reviewer: "human".into(),
                                threads,
                            })
                        {
                            let _ = self.vault.append_event_and_refresh(
                                flow_id,
                                "human_review_deliverable_recorded",
                                "human",
                                Some(&target_node_key),
                                &serde_json::json!({
                                    "approval_id": approval_id,
                                    "artifact_key": rev_deliv.artifact_key,
                                    "reviewed_version": rev_deliv.reviewed_version,
                                    "reviewed_blake3": rev_deliv.reviewed_blake3,
                                    "round": rev_deliv.round,
                                    "verdict": rev_deliv.verdict,
                                    "relative_path": rev_deliv.relative_path,
                                }),
                            );
                        }
                        // 自动将人类 Gerrit 评审 Blocker / RequestChanges 入账 `incidents`（最高价值负样本）
                        let mut blocker_count = 0usize;
                        for thr in &outcome.created_threads {
                            if thr.severity == zf_contracts::model::CommentSeverity::Blocker {
                                blocker_count += 1;
                                let body_text = thr
                                    .comments
                                    .first()
                                    .map(|c| c.body.clone())
                                    .unwrap_or_else(|| "人工评审 Blocker 批注".into());
                                let _ = self.record_incident(zf_contracts::model::IncidentRecord {
                                    flow_id: flow_id.to_string(),
                                    node_key: Some(target_node_key.clone()),
                                    artifact_key: Some(artifact_key.clone()),
                                    artifact_version: Some(art_ver.version),
                                    category: zf_contracts::model::IncidentCategory::HumanCorrection,
                                    code: "review_blocker".into(),
                                    severity: zf_contracts::model::IncidentSeverity::High,
                                    summary: body_text.chars().take(300).collect(),
                                    evidence_json: serde_json::json!({
                                        "approval_id": approval_id,
                                        "thread_id": thr.thread_id,
                                        "file_path": thr.file_path,
                                        "line_start": thr.line_start,
                                        "line_end": thr.line_end,
                                    }),
                                    model_id: art_ver.model_id.clone(),
                                    template_version: art_ver.template_version.clone(),
                                    overlay_ids: art_ver.active_lesson_ids.clone(),
                                    ..Default::default()
                                });
                            }
                        }
                        if verdict_tag == "request_changes" && blocker_count == 0 {
                            let _ = self.record_incident(zf_contracts::model::IncidentRecord {
                                flow_id: flow_id.to_string(),
                                node_key: Some(target_node_key.clone()),
                                artifact_key: Some(artifact_key.clone()),
                                artifact_version: Some(art_ver.version),
                                category: zf_contracts::model::IncidentCategory::HumanCorrection,
                                code: "review_request_changes".into(),
                                severity: zf_contracts::model::IncidentSeverity::Medium,
                                summary: if summary_text.trim().is_empty() {
                                    format!("人工打回交付件 `{artifact_key}` v{}", art_ver.version)
                                } else {
                                    summary_text.chars().take(300).collect()
                                },
                                evidence_json: serde_json::json!({
                                    "approval_id": approval_id,
                                    "verdict": verdict_tag,
                                }),
                                model_id: art_ver.model_id.clone(),
                                template_version: art_ver.template_version.clone(),
                                overlay_ids: art_ver.active_lesson_ids.clone(),
                                ..Default::default()
                            });
                        }
                    }
                }

                // 节点自主审核闭环：审核裁决不代替 Agent/编排自动完成节点，而是恢复节点继续收口或进入返工
                match &verdict {
                    ApprovalVerdict::Approve { .. } | ApprovalVerdict::Comment { .. } => {
                        if let Ok(mut node) = self.store.get_node(flow_id, node_key) {
                            if parse_node_status(&node.status) == NodeStatus::WaitingReview {
                                ensure_node_transition(
                                    node_key,
                                    NodeStatus::WaitingReview,
                                    NodeStatus::Running,
                                )?;
                                node.status = node_status_str(NodeStatus::Running).to_string();
                                self.store.upsert_node(&node)?;
                            }
                        }
                        self.store.update_flow_status(
                            flow_id,
                            flow_status_str(FlowStatus::Running),
                            Some(node_key),
                        )?;
                    }
                    ApprovalVerdict::RequestChanges { summary, .. } => {
                        self.trigger_review_rework(flow_id, node_key, summary)?;
                    }
                    _ => {}
                }
            }
            ApprovalKind::Question | ApprovalKind::Permission => {
                if let Ok(mut node) = self.store.get_node(flow_id, node_key) {
                    if parse_node_status(&node.status) == NodeStatus::WaitingForApproval {
                        let _ = ensure_node_transition(
                            node_key,
                            NodeStatus::WaitingForApproval,
                            NodeStatus::Running,
                        );
                        node.status = node_status_str(NodeStatus::Running).to_string();
                        self.store.upsert_node(&node)?;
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
            &serde_json::json!({ "approval_id": approval_id }),
        )?;

        Ok(outcome)
    }

    /// 触发指定节点或工作流（含动态子实例）的定向局部返工，不重跑未受影响的兄弟节点。
    pub fn trigger_rework(
        &self,
        flow_id: &str,
        target_node_key: &str,
        reason: &str,
        max_reworks: u32,
    ) -> Result<NodeRecord, EngineError> {
        self.trigger_rework_with_cause(flow_id, target_node_key, reason, max_reworks, false)
    }

    /// 触发人工评审（`request_changes`）引发的定向返工：独立记入 `review_rework_count`，不侵占 `error` 返工预算。
    pub fn trigger_review_rework(
        &self,
        flow_id: &str,
        target_node_key: &str,
        reason: &str,
    ) -> Result<NodeRecord, EngineError> {
        self.trigger_rework_with_cause(flow_id, target_node_key, reason, 20, true)
    }

    fn trigger_rework_with_cause(
        &self,
        flow_id: &str,
        target_node_key: &str,
        reason: &str,
        max_reworks: u32,
        is_human_review: bool,
    ) -> Result<NodeRecord, EngineError> {
        let mut node = self.store.get_node(flow_id, target_node_key)?;
        let current_count = if is_human_review {
            node.review_rework_count
        } else {
            node.rework_count
        };
        ensure_rework_budget(target_node_key, current_count, max_reworks)?;
        let cur = parse_node_status(&node.status);
        ensure_node_transition(target_node_key, cur, NodeStatus::Reworking)?;

        node.status = node_status_str(NodeStatus::Reworking).to_string();
        if is_human_review {
            node.review_rework_count += 1;
        } else {
            node.rework_count += 1;
        }
        node.finished_at = None;
        self.store.upsert_node(&node)?;
        // rework 后旧完成标记与阻断标记失效，必须清除，避免节点结束时误判已完成或仍被视为阻断
        let _ = self.store.clear_node_report(flow_id, target_node_key);
        let _ = self.store.clear_node_block(flow_id, target_node_key);
        self.store.increment_flow_counters(flow_id, 1, 0)?;

        // 若返工对象拥有父级工作流/动态容器，恢复父节点为 Running 并将同级依赖下游复位为 Pending
        let all_nodes = self.store.list_nodes(flow_id)?;
        let scope_key = node.parent_node_key.clone();
        if let Some(parent_key) = &node.parent_node_key {
            if let Ok(mut parent) = self.store.get_node(flow_id, parent_key) {
                let p_cur = parse_node_status(&parent.status);
                if matches!(p_cur, NodeStatus::Completed) {
                    parent.status = node_status_str(NodeStatus::Running).to_string();
                    parent.finished_at = None;
                    self.store.upsert_node(&parent)?;
                    let _ = self.store.clear_node_report(flow_id, parent_key);
                    let _ = self.store.clear_node_block(flow_id, parent_key);
                }
                for mut sibling in all_nodes.iter().cloned() {
                    if sibling.parent_node_key.as_deref() == Some(parent_key.as_str())
                        && sibling.node_id == "end"
                        && matches!(
                            parse_node_status(&sibling.status),
                            NodeStatus::Ready | NodeStatus::Completed
                        )
                    {
                        sibling.status = node_status_str(NodeStatus::Pending).to_string();
                        sibling.finished_at = None;
                        self.store.upsert_node(&sibling)?;
                        let _ = self.store.clear_node_report(flow_id, &sibling.node_key);
                        let _ = self.store.clear_node_block(flow_id, &sibling.node_key);
                    }
                }
                for mut other in all_nodes.iter().cloned() {
                    if other.depends_on.iter().any(|d| d == parent_key)
                        && matches!(
                            parse_node_status(&other.status),
                            NodeStatus::Ready
                                | NodeStatus::Running
                                | NodeStatus::Failed
                                | NodeStatus::Completed
                        )
                    {
                        other.status = node_status_str(NodeStatus::Pending).to_string();
                        other.finished_at = None;
                        self.store.upsert_node(&other)?;
                        let _ = self.store.clear_node_report(flow_id, &other.node_key);
                        let _ = self.store.clear_node_block(flow_id, &other.node_key);
                    }
                }
            }
        }

        // 若返工对象是非 dynamic 的 workflow 节点且其内部有子节点，将内部子节点就绪重置；
        // 对 dynamic 容器自身返工时保留兄弟子实例状态，仅将 `{target}/end` 复位，供编排定向局部返工特定子实例。
        let prefix = format!("{target_node_key}/");
        for mut child in all_nodes {
            if child.node_key.starts_with(&prefix)
                && child.parent_node_key.as_deref() == Some(target_node_key)
            {
                if node.is_dynamic {
                    if child.kind == "end"
                        && matches!(
                            parse_node_status(&child.status),
                            NodeStatus::Ready | NodeStatus::Completed
                        )
                    {
                        child.status = node_status_str(NodeStatus::Pending).to_string();
                        child.finished_at = None;
                        self.store.upsert_node(&child)?;
                        let _ = self.store.clear_node_report(flow_id, &child.node_key);
                        let _ = self.store.clear_node_block(flow_id, &child.node_key);
                    }
                    continue;
                }
                if child.kind == "start" {
                    child.status = node_status_str(NodeStatus::Running).to_string();
                } else if child.depends_on.iter().any(|d| d.ends_with("/start")) {
                    child.status = node_status_str(NodeStatus::Reworking).to_string();
                    child.rework_count += 1;
                } else {
                    child.status = node_status_str(NodeStatus::Pending).to_string();
                }
                child.finished_at = None;
                self.store.upsert_node(&child)?;
                let _ = self.store.clear_node_report(flow_id, &child.node_key);
                let _ = self.store.clear_node_block(flow_id, &child.node_key);
            }
        }

        // 若同作用域存在因分支裁剪被误标 Skipped 的后继节点，提前复位为 Pending（不清空已完成上游报告）
        let direct_seeds: Vec<String> = self
            .store
            .list_edges(flow_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| {
                e.scope_node_key == scope_key
                    && e.source_key == target_node_key
                    && e.source_output != "error"
            })
            .map(|e| e.target_key)
            .collect();
        if !direct_seeds.is_empty() {
            let _ = self.reset_downstream_for_reactivation(
                flow_id,
                scope_key.as_deref(),
                &direct_seeds,
                Some(target_node_key),
                false,
            );
        }

        self.store.update_flow_status(
            flow_id,
            flow_status_str(FlowStatus::Running),
            Some(target_node_key),
        )?;
        let cause = if is_human_review {
            "human_review"
        } else {
            "rework"
        };
        let display_count = if is_human_review {
            node.review_rework_count
        } else {
            node.rework_count
        };
        self.vault.append_event_and_refresh(
            flow_id,
            "rework_triggered",
            "orchestrator",
            Some(target_node_key),
            &serde_json::json!({
                "reason": reason,
                "cause": cause,
                "rework_count": node.rework_count,
                "review_rework_count": node.review_rework_count,
            }),
        )?;
        let _ = self.create_context_checkpoint(
            flow_id,
            Some(target_node_key),
            "rework_triggered",
            Some(&format!(
                "节点 `{target_node_key}` 触发第 {display_count} 次{}：{reason}",
                if is_human_review { "评审修订" } else { "返工" }
            )),
            None,
        );
        Ok(node)
    }

    /// 沿同作用域非 `error` 边与 `depends_on` 依赖做 BFS 复位：
    /// 仅复位因分支裁剪跳过的 `Skipped`（`active_output.is_none()`），当 `reset_completed=true` 时同步复位已完成/失败/就绪的下游节点。
    fn reset_downstream_for_reactivation(
        &self,
        flow_id: &str,
        scope_key: Option<&str>,
        seed_keys: &[String],
        exclude_key: Option<&str>,
        reset_completed: bool,
    ) -> Result<Vec<String>, EngineError> {
        let all_nodes = self.store.list_nodes(flow_id)?;
        let mut by_key: HashMap<String, NodeRecord> = all_nodes
            .into_iter()
            .filter(|n| n.parent_node_key.as_deref() == scope_key)
            .map(|n| (n.node_key.clone(), n))
            .collect();
        let scope_edges: Vec<EdgeRecord> = self
            .store
            .list_edges(flow_id)?
            .into_iter()
            .filter(|e| e.scope_node_key.as_deref() == scope_key)
            .collect();

        let mut queue: VecDeque<String> = VecDeque::new();
        let mut visited: HashSet<String> = HashSet::new();
        if let Some(ex) = exclude_key {
            visited.insert(ex.to_string());
        }
        for s in seed_keys {
            if visited.insert(s.clone()) {
                queue.push_back(s.clone());
            }
        }

        let mut reset_keys = Vec::new();
        while let Some(cur_key) = queue.pop_front() {
            let Some(mut node) = by_key.get(&cur_key).cloned() else {
                continue;
            };
            let st = parse_node_status(&node.status);
            let is_pruned_skip = st == NodeStatus::Skipped && node.active_output.is_none();
            let should_reset = is_pruned_skip
                || (reset_completed
                    && matches!(
                        st,
                        NodeStatus::Completed | NodeStatus::Failed | NodeStatus::Ready
                    ));
            if !should_reset && st != NodeStatus::Pending {
                continue;
            }
            if should_reset && st != NodeStatus::Pending {
                ensure_node_transition(&node.node_key, st, NodeStatus::Pending)?;
                node.status = node_status_str(NodeStatus::Pending).to_string();
                node.active_output = None;
                node.finished_at = None;
                self.store.upsert_node(&node)?;
                let _ = self.store.clear_node_report(flow_id, &node.node_key);
                let _ = self.store.clear_node_block(flow_id, &node.node_key);
                for e in scope_edges.iter().filter(|e| e.source_key == node.node_key) {
                    let _ = self.store.mark_edge_active(flow_id, &e.edge_id, false);
                }
                by_key.insert(node.node_key.clone(), node.clone());
                reset_keys.push(node.node_key.clone());
            }
            for e in scope_edges
                .iter()
                .filter(|e| e.source_key == cur_key && e.source_output != "error")
            {
                if visited.insert(e.target_key.clone()) {
                    queue.push_back(e.target_key.clone());
                }
            }
            for other in by_key.values() {
                if other.depends_on.iter().any(|d| d == &cur_key)
                    && visited.insert(other.node_key.clone())
                {
                    queue.push_back(other.node_key.clone());
                }
            }
        }
        Ok(reset_keys)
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
        let explicit_rt = new_node
            .runtime
            .clone()
            .or_else(|| wf.shared.runtime.clone());
        let eff = resolve_effective_node_config(&wf, &new_node, None);
        self.store.upsert_node(&NodeRecord {
            flow_id: flow_id.to_string(),
            node_key: new_node.id.clone(),
            parent_node_key: None,
            node_id: new_node.id.clone(),
            title: new_node.name.clone(),
            dir_rel_path: dir_rel,
            kind: node_kind_str(new_node.kind).into(),
            is_dynamic: new_node.dynamic,
            mode: node_kind_str(new_node.kind).into(),
            status: node_status_str(NodeStatus::Pending).to_string(),
            depends_on: new_node.depends_on,
            outputs: default_outputs_for_kind(new_node.kind),
            active_output: None,
            agent_id: eff.agent,
            runtime_id: explicit_rt,
            model_id: eff.model,
            resume_session_id: None,
            last_summary: None,
            task_inputs_json: None,
            attempts: 0,
            rework_count: 0,
            review_rework_count: 0,
            human_turns: 0,
            started_at: None,
            finished_at: None,
        })?;
        self.unlock_ready_nodes_in_scope(flow_id, None)?;
        self.vault.append_event_and_refresh(
            flow_id,
            "graph_patched",
            "orchestrator",
            Some(&new_node.id),
            &serde_json::json!({}),
        )?;
        Ok(())
    }

    /// 预校验并提交受控运行期图补丁审批单（面向 AI 编排提议热改图场景）。
    pub fn propose_graph_patch(
        &self,
        flow_id: &str,
        node_key: &str,
        proposed_by: &str,
        reason: &str,
        patch: GraphPatchTx,
    ) -> Result<ApprovalRecord, EngineError> {
        self.validate_graph_patch_tx(flow_id, &patch)?;
        let apr = self.approvals.create_graph_patch_approval(
            flow_id,
            node_key,
            proposed_by,
            reason,
            patch,
        )?;
        self.vault.append_event_and_refresh(
            flow_id,
            "graph_patch_proposed",
            proposed_by,
            Some(node_key),
            &serde_json::json!({
                "approval_id": apr.approval_id,
                "reason": reason,
            }),
        )?;
        Ok(apr)
    }

    /// 校验事务型运行期图补丁：在落盘前检测状态锁、slug 合法性、节点存在性与 Kahn 拓扑无环性。
    pub fn validate_graph_patch_tx(
        &self,
        flow_id: &str,
        patch: &GraphPatchTx,
    ) -> Result<(), EngineError> {
        if patch.ops.is_empty() {
            return Err(EngineError::Rejected("图补丁至少需要包含 1 项操作".into()));
        }
        let flow = self.store.get_flow(flow_id)?;
        if matches!(
            parse_flow_status(&flow.status),
            FlowStatus::Archived | FlowStatus::Cancelled
        ) {
            return Err(EngineError::Rejected(
                "已归档或已取消的工作流不允许执行热改图".into(),
            ));
        }

        let scope = patch
            .scope_node_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let qualify = |raw: &str| -> String {
            let t = raw.trim();
            match scope {
                Some(sc) if !t.starts_with(&format!("{sc}/")) => format!("{sc}/{t}"),
                _ => t.to_string(),
            }
        };

        let all_nodes = self.store.list_nodes(flow_id)?;
        let wf_opt = parse_workflow_yaml(&flow.workflow_yaml).ok();
        let scope_constraints = scope.and_then(|sc| {
            wf_opt
                .as_ref()
                .and_then(|w| find_node_spec(w, sc))
                .and_then(|ns| ns.constraints.clone())
        });
        let mut sim_nodes: HashMap<String, NodeStatus> = all_nodes
            .iter()
            .filter(|n| n.parent_node_key.as_deref() == scope)
            .map(|n| (n.node_key.clone(), parse_node_status(&n.status)))
            .collect();
        let mut sim_edges: Vec<(String, String)> = self
            .store
            .list_edges(flow_id)?
            .into_iter()
            .filter(|e| e.scope_node_key.as_deref() == scope && e.source_output != "error")
            .map(|e| (e.source_key, e.target_key))
            .collect();

        for op in &patch.ops {
            match op {
                GraphPatchOp::InsertNode {
                    id,
                    title,
                    agent,
                    depends_on,
                    insert_before,
                    ..
                } => {
                    if let Some(ref c) = scope_constraints {
                        if !c.allowed_agents.is_empty() {
                            if let Some(ag) = agent.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                                let norm_ag = zf_contracts::agent::normalize_agent_id(ag);
                                let allowed = c.allowed_agents.iter().any(|a| {
                                    zf_contracts::agent::normalize_agent_id(a) == norm_ag
                                });
                                if !allowed {
                                    return Err(EngineError::Rejected(format!(
                                        "受控活图围栏拦截：Agent `{ag}` 不在 `constraints.allowed_agents` 白名单内"
                                    )));
                                }
                            }
                        }
                    }
                    let clean_id = id.trim();
                    if !is_valid_slug(clean_id) || clean_id == "start" || clean_id == "end" {
                        return Err(EngineError::Plan(PlanError::InvalidTaskId(
                            clean_id.to_string(),
                        )));
                    }
                    if title.trim().is_empty() {
                        return Err(EngineError::Rejected("插入节点标题不能为空".into()));
                    }
                    let new_key = qualify(clean_id);
                    if sim_nodes.contains_key(&new_key) || all_nodes.iter().any(|n| n.node_key == new_key) {
                        return Err(EngineError::Rejected(format!(
                            "节点 `{new_key}` 已存在，不能重复插入"
                        )));
                    }
                    if let Some(before_raw) = insert_before.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        let before_key = qualify(before_raw);
                        let Some(&st) = sim_nodes.get(&before_key) else {
                            return Err(EngineError::Rejected(format!(
                                "目标前置插入节点 `{before_key}` 不存在于当前作用域"
                            )));
                        };
                        if matches!(
                            st,
                            NodeStatus::Running
                                | NodeStatus::Expanding
                                | NodeStatus::Verifying
                                | NodeStatus::WaitingForApproval
                                | NodeStatus::Completed
                        ) {
                            return Err(EngineError::Rejected(format!(
                                "节点 `{before_key}` 当前处于 `{st:?}` 状态，禁止在其前置插入新节点"
                            )));
                        }
                        let mut rewired = Vec::new();
                        for (s, t) in sim_edges.drain(..) {
                            if t == before_key {
                                rewired.push((s, new_key.clone()));
                            } else {
                                rewired.push((s, t));
                            }
                        }
                        rewired.push((new_key.clone(), before_key));
                        sim_edges = rewired;
                    }
                    for dep_raw in depends_on {
                        let dep_key = qualify(dep_raw);
                        if !sim_nodes.contains_key(&dep_key) {
                            return Err(EngineError::Rejected(format!(
                                "前置依赖节点 `{dep_key}` 不存在于当前作用域"
                            )));
                        }
                        if !sim_edges.iter().any(|(s, t)| s == &dep_key && t == &new_key) {
                            sim_edges.push((dep_key, new_key.clone()));
                        }
                    }
                    sim_nodes.insert(new_key, NodeStatus::Pending);
                }
                GraphPatchOp::SkipNode { node_key, .. } => {
                    let key = qualify(node_key);
                    let Some(&st) = sim_nodes.get(&key) else {
                        return Err(EngineError::Rejected(format!("未知节点 `{key}`")));
                    };
                    if key.ends_with("/start") || key == "start" || key.ends_with("/end") || key == "end" {
                        return Err(EngineError::Rejected("控制节点 start/end 不可跳过".into()));
                    }
                    ensure_node_transition(&key, st, NodeStatus::Skipped)?;
                    sim_nodes.insert(key, NodeStatus::Skipped);
                }
                GraphPatchOp::RerunNode { node_key, .. } => {
                    let key = qualify(node_key);
                    let Some(&st) = sim_nodes.get(&key) else {
                        return Err(EngineError::Rejected(format!("未知节点 `{key}`")));
                    };
                    if key.ends_with("/start") || key == "start" || key.ends_with("/end") || key == "end" {
                        return Err(EngineError::Rejected("控制节点 start/end 不可局部重跑".into()));
                    }
                    ensure_node_transition(&key, st, NodeStatus::Reworking)?;
                    sim_nodes.insert(key, NodeStatus::Reworking);
                }
                GraphPatchOp::AddEdge {
                    source_key,
                    target_key,
                    ..
                } => {
                    let src = qualify(source_key);
                    let tgt = qualify(target_key);
                    if src == tgt {
                        return Err(EngineError::Plan(PlanError::CycleDetected(src)));
                    }
                    if !sim_nodes.contains_key(&src) {
                        return Err(EngineError::Rejected(format!("源节点 `{src}` 不存在")));
                    }
                    let Some(&tgt_st) = sim_nodes.get(&tgt) else {
                        return Err(EngineError::Rejected(format!("目标节点 `{tgt}` 不存在")));
                    };
                    if matches!(
                        tgt_st,
                        NodeStatus::Running
                            | NodeStatus::Expanding
                            | NodeStatus::Verifying
                            | NodeStatus::Completed
                    ) {
                        return Err(EngineError::Rejected(format!(
                            "目标节点 `{tgt}` 当前状态为 `{tgt_st:?}`，不可新增前置依赖"
                        )));
                    }
                    if !sim_edges.iter().any(|(s, t)| s == &src && t == &tgt) {
                        sim_edges.push((src, tgt));
                    }
                }
                GraphPatchOp::RemoveEdge {
                    source_key,
                    target_key,
                } => {
                    let src = qualify(source_key);
                    let tgt = qualify(target_key);
                    let Some(&tgt_st) = sim_nodes.get(&tgt) else {
                        return Err(EngineError::Rejected(format!("目标节点 `{tgt}` 不存在")));
                    };
                    if matches!(
                        tgt_st,
                        NodeStatus::Running | NodeStatus::Expanding | NodeStatus::Verifying
                    ) {
                        return Err(EngineError::Rejected(format!(
                            "目标节点 `{tgt}` 正在运行中，不可移除其依赖边"
                        )));
                    }
                    sim_edges.retain(|(s, t)| !(s == &src && t == &tgt));
                }
                GraphPatchOp::UpdateNodeFocus { node_key, .. } => {
                    let key = qualify(node_key);
                    let Some(&st) = sim_nodes.get(&key) else {
                        return Err(EngineError::Rejected(format!("未知节点 `{key}`")));
                    };
                    if matches!(
                        st,
                        NodeStatus::Running
                            | NodeStatus::Expanding
                            | NodeStatus::Verifying
                            | NodeStatus::WaitingForApproval
                            | NodeStatus::Completed
                    ) {
                        return Err(EngineError::Rejected(format!(
                            "受控活图围栏拦截：节点 `{key}` 当前处于 `{st:?}` 状态，禁止修改焦点指令"
                        )));
                    }
                }
            }
        }

        // 受控活图围栏：检查作用域节点总量上限（排除 start / end 控制节点）
        if let Some(ref c) = scope_constraints {
            let business_count = sim_nodes
                .keys()
                .filter(|k| !(*k == "start" || *k == "end" || k.ends_with("/start") || k.ends_with("/end")))
                .count();
            if business_count > c.max_nodes as usize {
                return Err(EngineError::Rejected(format!(
                    "受控活图围栏拦截：补丁后节点数 {business_count} 超过 `constraints.max_nodes` 上限 {}",
                    c.max_nodes
                )));
            }
        }

        // Kahn 拓扑排序无环性校验
        let mut indegree: HashMap<String, usize> = sim_nodes.keys().map(|k| (k.clone(), 0)).collect();
        let mut adj: HashMap<String, Vec<String>> = HashMap::new();
        for (s, t) in &sim_edges {
            if indegree.contains_key(s) && indegree.contains_key(t) {
                adj.entry(s.clone()).or_default().push(t.clone());
                if let Some(d) = indegree.get_mut(t) {
                    *d += 1;
                }
            }
        }
        let mut q: VecDeque<String> = indegree
            .iter()
            .filter_map(|(k, d)| if *d == 0 { Some(k.clone()) } else { None })
            .collect();
        let mut visited = 0usize;
        while let Some(u) = q.pop_front() {
            visited += 1;
            if let Some(neighbors) = adj.get(&u) {
                for v in neighbors {
                    if let Some(d) = indegree.get_mut(v) {
                        *d -= 1;
                        if *d == 0 {
                            q.push_back(v.clone());
                        }
                    }
                }
            }
        }
        if visited != sim_nodes.len() {
            let stuck: Vec<String> = indegree
                .into_iter()
                .filter_map(|(k, d)| if d > 0 { Some(k) } else { None })
                .collect();
            return Err(EngineError::Plan(PlanError::CycleDetected(
                stuck.join(", "),
            )));
        }

        Ok(())
    }

    /// 事务型运行期热改图：全量预校验通过后原子落盘节点、边与 workflow YAML，并自动解锁下游就绪节点。
    pub fn apply_graph_patch_tx(
        &self,
        flow_id: &str,
        patch: GraphPatchTx,
        actor: &str,
    ) -> Result<GraphPatchOutcome, EngineError> {
        self.validate_graph_patch_tx(flow_id, &patch)?;

        let scope = patch
            .scope_node_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let qualify = |raw: &str| -> String {
            let t = raw.trim();
            match scope.as_deref() {
                Some(sc) if !t.starts_with(&format!("{sc}/")) => format!("{sc}/{t}"),
                _ => t.to_string(),
            }
        };

        let flow = self.store.get_flow(flow_id)?;
        let mut wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let mut yaml_dirty = false;
        let mut affected_nodes = Vec::new();
        let mut applied_ops = 0usize;

        let scope_dir_prefix = match scope.as_deref() {
            Some(sc) => Some(self.store.get_node(flow_id, sc)?.dir_rel_path),
            None => None,
        };

        for op in &patch.ops {
            match op {
                GraphPatchOp::InsertNode {
                    id,
                    title,
                    agent,
                    runtime,
                    model,
                    prompt_brief,
                    depends_on,
                    insert_before,
                } => {
                    let clean_id = id.trim().to_string();
                    let new_key = qualify(&clean_id);
                    let existing_in_scope: Vec<NodeRecord> = self
                        .store
                        .list_nodes(flow_id)?
                        .into_iter()
                        .filter(|n| n.parent_node_key == scope)
                        .collect();
                    let next_order = (existing_in_scope
                        .iter()
                        .filter(|n| n.kind != "start" && n.kind != "end")
                        .count() as u32)
                        + 1;
                    let dir_rel = match &scope_dir_prefix {
                        Some(p) => format!("{p}/{next_order:02}-{clean_id}"),
                        None => format!("{next_order:02}-{clean_id}"),
                    };
                    self.vault.ensure_sub_dir(flow_id, &dir_rel)?;

                    let mut new_deps: Vec<String> = depends_on
                        .iter()
                        .map(|d| qualify(d))
                        .collect();

                    // 若指定 insert_before，切开 target 的非 error 入边：src -> new_node -> before_key
                    let before_key = insert_before
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(&qualify);

                    if let Some(ref bk) = before_key {
                        let scope_edges: Vec<EdgeRecord> = self
                            .store
                            .list_edges(flow_id)?
                            .into_iter()
                            .filter(|e| {
                                e.scope_node_key == scope
                                    && e.target_key == *bk
                                    && e.source_output != "error"
                            })
                            .collect();
                        for old_e in scope_edges {
                            self.store.delete_edge(flow_id, &old_e.edge_id)?;
                            if !new_deps.contains(&old_e.source_key) {
                                new_deps.push(old_e.source_key.clone());
                            }
                            self.store.upsert_edge(&EdgeRecord {
                                flow_id: flow_id.to_string(),
                                edge_id: format!(
                                    "patch-{}->{}",
                                    old_e.source_key.replace('/', "_"),
                                    new_key.replace('/', "_")
                                ),
                                scope_node_key: scope.clone(),
                                source_key: old_e.source_key,
                                source_output: old_e.source_output,
                                target_key: new_key.clone(),
                                label: old_e.label,
                                active: old_e.active,
                            })?;
                        }
                        self.store.upsert_edge(&EdgeRecord {
                            flow_id: flow_id.to_string(),
                            edge_id: format!(
                                "patch-{}->{}",
                                new_key.replace('/', "_"),
                                bk.replace('/', "_")
                            ),
                            scope_node_key: scope.clone(),
                            source_key: new_key.clone(),
                            source_output: "next".into(),
                            target_key: bk.clone(),
                            label: Some("下一步".into()),
                            active: false,
                        })?;

                        if let Ok(mut before_node) = self.store.get_node(flow_id, bk) {
                            before_node.depends_on = vec![new_key.clone()];
                            if parse_node_status(&before_node.status) == NodeStatus::Ready {
                                before_node.status = node_status_str(NodeStatus::Pending).to_string();
                            }
                            self.store.upsert_node(&before_node)?;
                        }
                    }

                    // 为显式 depends_on 补边；若既无 insert_before 又无 depends_on，则自动挂到 start 与 end
                    for dep_key in &new_deps {
                        let existing_e = self.store.list_edges(flow_id)?.into_iter().any(|e| {
                            e.scope_node_key == scope
                                && e.source_key == *dep_key
                                && e.target_key == new_key
                                && e.source_output != "error"
                        });
                        if !existing_e {
                            self.store.upsert_edge(&EdgeRecord {
                                flow_id: flow_id.to_string(),
                                edge_id: format!(
                                    "patch-{}->{}",
                                    dep_key.replace('/', "_"),
                                    new_key.replace('/', "_")
                                ),
                                scope_node_key: scope.clone(),
                                source_key: dep_key.clone(),
                                source_output: "next".into(),
                                target_key: new_key.clone(),
                                label: Some("下一步".into()),
                                active: false,
                            })?;
                        }
                    }
                    if new_deps.is_empty() {
                        let start_key = qualify("start");
                        if self.store.get_node(flow_id, &start_key).is_ok() {
                            new_deps.push(start_key.clone());
                            self.store.upsert_edge(&EdgeRecord {
                                flow_id: flow_id.to_string(),
                                edge_id: format!("patch-start->{}", new_key.replace('/', "_")),
                                scope_node_key: scope.clone(),
                                source_key: start_key,
                                source_output: "next".into(),
                                target_key: new_key.clone(),
                                label: Some("开始".into()),
                                active: true,
                            })?;
                        }
                    }
                    if before_key.is_none() {
                        let end_key = qualify("end");
                        if self.store.get_node(flow_id, &end_key).is_ok() {
                            self.store.upsert_edge(&EdgeRecord {
                                flow_id: flow_id.to_string(),
                                edge_id: format!("patch-{}->end", new_key.replace('/', "_")),
                                scope_node_key: scope.clone(),
                                source_key: new_key.clone(),
                                source_output: "next".into(),
                                target_key: end_key.clone(),
                                label: Some("完成".into()),
                                active: false,
                            })?;
                            if let Ok(mut end_node) = self.store.get_node(flow_id, &end_key) {
                                if !end_node.depends_on.contains(&new_key) {
                                    end_node.depends_on.push(new_key.clone());
                                }
                                if parse_node_status(&end_node.status) == NodeStatus::Ready {
                                    end_node.status = node_status_str(NodeStatus::Pending).to_string();
                                }
                                self.store.upsert_node(&end_node)?;
                            }
                        }
                    }

                    let clean_agent = agent
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    let clean_rt = runtime
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    let clean_model = model
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    let clean_brief = prompt_brief
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);

                    self.store.upsert_node(&NodeRecord {
                        flow_id: flow_id.to_string(),
                        node_key: new_key.clone(),
                        parent_node_key: scope.clone(),
                        node_id: clean_id.clone(),
                        title: title.trim().to_string(),
                        dir_rel_path: dir_rel,
                        kind: "task".into(),
                        is_dynamic: false,
                        mode: "patched".into(),
                        status: node_status_str(NodeStatus::Pending).to_string(),
                        depends_on: new_deps.clone(),
                        outputs: default_outputs_for_kind(NodeKind::Task),
                        active_output: None,
                        agent_id: clean_agent.clone(),
                        runtime_id: clean_rt.clone(),
                        model_id: clean_model.clone(),
                        resume_session_id: None,
                        last_summary: clean_brief.clone(),
                        task_inputs_json: None,
                        attempts: 0,
                        rework_count: 0,
                        review_rework_count: 0,
                        human_turns: 0,
                        started_at: None,
                        finished_at: None,
                    })?;

                    // 同步写入 workflow.yaml（顶层作用域可直接同步，保障配置覆写与运行期提示词生效）
                    if scope.is_none() {
                        let local_deps: Vec<String> = new_deps
                            .iter()
                            .filter(|d| *d != "start")
                            .cloned()
                            .collect();
                        let new_spec = NodeSpec {
                            id: clean_id.clone(),
                            order: next_order,
                            name: title.trim().to_string(),
                            kind: NodeKind::Task,
                            agent: clean_agent,
                            runtime: clean_rt,
                            model: clean_model,
                            prompt_brief: clean_brief,
                            depends_on: local_deps,
                            outputs: default_outputs_for_kind(NodeKind::Task),
                            ..Default::default()
                        };
                        let end_pos = wf
                            .nodes
                            .iter()
                            .position(|n| n.kind == NodeKind::End)
                            .unwrap_or(wf.nodes.len());
                        wf.nodes.insert(end_pos, new_spec);
                        if let Some(ref bk) = before_key {
                            for e in &mut wf.edges {
                                if e.target == *bk && e.source_output != "error" {
                                    e.target = clean_id.clone();
                                }
                            }
                            wf.edges.push(EdgeSpec {
                                id: format!("patch-{clean_id}-{bk}"),
                                source: clean_id.clone(),
                                source_output: "next".into(),
                                target: bk.clone(),
                                label: Some("下一步".into()),
                            });
                            if let Some(bn) = wf.nodes.iter_mut().find(|n| n.id == *bk) {
                                bn.depends_on = vec![clean_id.clone()];
                            }
                        } else {
                            for d in &new_deps {
                                wf.edges.push(EdgeSpec {
                                    id: format!("patch-{d}-{clean_id}"),
                                    source: d.clone(),
                                    source_output: "next".into(),
                                    target: clean_id.clone(),
                                    label: Some("下一步".into()),
                                });
                            }
                            if wf.nodes.iter().any(|n| n.kind == NodeKind::End) {
                                wf.edges.push(EdgeSpec {
                                    id: format!("patch-{clean_id}-end"),
                                    source: clean_id.clone(),
                                    source_output: "next".into(),
                                    target: "end".into(),
                                    label: Some("完成".into()),
                                });
                            }
                        }
                        yaml_dirty = true;
                    }

                    affected_nodes.push(new_key);
                    applied_ops += 1;
                }
                GraphPatchOp::SkipNode { node_key, reason } => {
                    let key = qualify(node_key);
                    let mut node = self.store.get_node(flow_id, &key)?;
                    let cur = parse_node_status(&node.status);
                    ensure_node_transition(&key, cur, NodeStatus::Skipped)?;
                    node.status = node_status_str(NodeStatus::Skipped).to_string();
                    node.active_output = Some("next".into());
                    node.finished_at = Some(Utc::now().to_rfc3339());
                    if let Some(r) = reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        node.last_summary = Some(format!("[已跳过] {r}"));
                    }
                    self.store.upsert_node(&node)?;

                    for e in self.store.list_edges(flow_id)? {
                        if e.scope_node_key == scope
                            && e.source_key == key
                            && e.source_output == "next"
                        {
                            self.store.mark_edge_active(flow_id, &e.edge_id, true)?;
                        }
                    }

                    affected_nodes.push(key);
                    applied_ops += 1;
                }
                GraphPatchOp::RerunNode { node_key, reason } => {
                    let key = qualify(node_key);
                    let reason_txt = reason
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("热干预触发局部重跑");
                    self.trigger_rework(flow_id, &key, reason_txt, 50)?;
                    affected_nodes.push(key);
                    applied_ops += 1;
                }
                GraphPatchOp::AddEdge {
                    source_key,
                    target_key,
                    label,
                } => {
                    let src = qualify(source_key);
                    let tgt = qualify(target_key);
                    let edge_id = format!(
                        "patch-{}->{}",
                        src.replace('/', "_"),
                        tgt.replace('/', "_")
                    );
                    let exists = self.store.list_edges(flow_id)?.into_iter().any(|e| {
                        e.scope_node_key == scope
                            && e.source_key == src
                            && e.target_key == tgt
                            && e.source_output != "error"
                    });
                    if !exists {
                        self.store.upsert_edge(&EdgeRecord {
                            flow_id: flow_id.to_string(),
                            edge_id,
                            scope_node_key: scope.clone(),
                            source_key: src.clone(),
                            source_output: "next".into(),
                            target_key: tgt.clone(),
                            label: label.clone(),
                            active: false,
                        })?;
                    }
                    let mut tgt_node = self.store.get_node(flow_id, &tgt)?;
                    if !tgt_node.depends_on.contains(&src) {
                        tgt_node.depends_on.push(src.clone());
                    }
                    if parse_node_status(&tgt_node.status) == NodeStatus::Ready {
                        let src_done = self.store.get_node(flow_id, &src).is_ok_and(|s| {
                            matches!(
                                parse_node_status(&s.status),
                                NodeStatus::Completed | NodeStatus::Skipped
                            )
                        });
                        if !src_done {
                            tgt_node.status = node_status_str(NodeStatus::Pending).to_string();
                        }
                    }
                    self.store.upsert_node(&tgt_node)?;
                    if scope.is_none() {
                        wf.edges.push(EdgeSpec {
                            id: format!("patch-{src}-{tgt}"),
                            source: src,
                            source_output: "next".into(),
                            target: tgt.clone(),
                            label: label.clone(),
                        });
                        yaml_dirty = true;
                    }
                    affected_nodes.push(tgt);
                    applied_ops += 1;
                }
                GraphPatchOp::RemoveEdge {
                    source_key,
                    target_key,
                } => {
                    let src = qualify(source_key);
                    let tgt = qualify(target_key);
                    for e in self.store.list_edges(flow_id)? {
                        if e.scope_node_key == scope
                            && e.source_key == src
                            && e.target_key == tgt
                            && e.source_output != "error"
                        {
                            self.store.delete_edge(flow_id, &e.edge_id)?;
                        }
                    }
                    if let Ok(mut tgt_node) = self.store.get_node(flow_id, &tgt) {
                        tgt_node.depends_on.retain(|d| d != &src);
                        self.store.upsert_node(&tgt_node)?;
                    }
                    if scope.is_none() {
                        wf.edges.retain(|e| {
                            !(e.source == src && e.target == tgt && e.source_output != "error")
                        });
                        yaml_dirty = true;
                    }
                    affected_nodes.push(tgt);
                    applied_ops += 1;
                }
                GraphPatchOp::UpdateNodeFocus {
                    node_key,
                    prompt_brief,
                } => {
                    let key = qualify(node_key);
                    let clean_brief = prompt_brief
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);
                    let mut n = self.store.get_node(flow_id, &key)?;
                    n.last_summary = clean_brief.clone();
                    self.store.upsert_node(&n)?;
                    if scope.is_none() {
                        if let Some(ns) = wf.nodes.iter_mut().find(|x| x.id == key) {
                            ns.prompt_brief = clean_brief;
                            yaml_dirty = true;
                        }
                    }
                    affected_nodes.push(key);
                    applied_ops += 1;
                }
            }
        }

        if yaml_dirty {
            if let Ok(updated_yaml) = serialize_workflow_yaml(&wf) {
                self.store
                    .update_flow_workflow_yaml(flow_id, &updated_yaml)?;
                self.vault
                    .write_managed_file(flow_id, "flow.yaml", updated_yaml.as_bytes())?;
            }
        }

        self.unlock_ready_nodes_in_scope(flow_id, scope.as_deref())?;
        self.vault.append_event_and_refresh(
            flow_id,
            "graph_patched_tx",
            actor,
            scope.as_deref(),
            &serde_json::json!({
                "reason": patch.reason,
                "applied_ops": applied_ops,
                "affected_nodes": affected_nodes,
            }),
        )?;
        let _ = self.add_ledger_entry(
            flow_id,
            scope.as_deref(),
            zf_contracts::model::LedgerEntryKind::Ruling,
            actor,
            &format!(
                "活图补丁已生效（{applied_ops} 项操作，影响：{}）",
                affected_nodes.join(", ")
            ),
            (!patch.reason.trim().is_empty()).then_some(patch.reason.as_str()),
            None,
        );

        Ok(GraphPatchOutcome {
            flow_id: flow_id.to_string(),
            scope_node_key: scope,
            applied_ops,
            affected_nodes,
        })
    }

    /// 断点恢复：将遗留 `running` 节点标为 `interrupted` 并保留 `resume_session_id`。
    pub fn recover_flow(&self, flow_id: &str) -> Result<RecoveryPlan, EngineError> {
        let mut flow = self.store.get_flow(flow_id)?;
        let mut interrupted = Vec::new();
        for mut node in self.store.list_nodes(flow_id)? {
            if node.kind == "start" || node.kind == "end" {
                continue;
            }
            if parse_node_status(&node.status) == NodeStatus::Running {
                ensure_node_transition(&node.node_key, NodeStatus::Running, NodeStatus::Interrupted)?;
                node.status = node_status_str(NodeStatus::Interrupted).to_string();
                self.store.upsert_node(&node)?;
                interrupted.push(node.node_key);
            }
        }
        if !interrupted.is_empty() && parse_flow_status(&flow.status) == FlowStatus::Running {
            ensure_flow_transition(FlowStatus::Running, FlowStatus::Paused)?;
            self.store.update_flow_status(
                flow_id,
                flow_status_str(FlowStatus::Paused),
                flow.active_node_key.as_deref(),
            )?;
            flow = self.store.get_flow(flow_id)?;
        }
        let pending_approvals: Vec<String> = self
            .store
            .list_approvals(flow_id)?
            .into_iter()
            .filter(|a| a.status == ApprovalStatus::Pending)
            .map(|a| a.approval_id)
            .collect();
        self.vault.refresh_flow_docs(flow_id)?;
        let _ = self.create_context_checkpoint(
            flow_id,
            None,
            "recover_flow",
            Some(&format!("断点恢复扫描完成，发现 {} 个中断节点", interrupted.len())),
            None,
        );
        Ok(RecoveryPlan {
            flow_id: flow_id.to_string(),
            status: flow.status,
            interrupted_nodes: interrupted,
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

    fn activate_edges_for_output(
        &self,
        flow_id: &str,
        scope_key: Option<&str>,
        source_key: &str,
        chosen_output: &str,
    ) -> Result<(), EngineError> {
        let edges = self.store.list_edges(flow_id)?;
        for e in edges {
            if e.scope_node_key.as_deref() == scope_key && e.source_key == source_key {
                let active = e.source_output == chosen_output;
                self.store.mark_edge_active(flow_id, &e.edge_id, active)?;
            }
        }
        Ok(())
    }

    fn finalize_node_completed(
        &self,
        flow_id: &str,
        node: &mut NodeRecord,
        chosen_output: &str,
    ) -> Result<(), EngineError> {
        let cur = parse_node_status(&node.status);
        ensure_node_transition(&node.node_key, cur, NodeStatus::Completed)?;
        node.status = node_status_str(NodeStatus::Completed).to_string();
        node.active_output = Some(chosen_output.to_string());
        node.finished_at = Some(Utc::now().to_rfc3339());
        self.store.upsert_node(node)?;

        self.activate_edges_for_output(
            flow_id,
            node.parent_node_key.as_deref(),
            &node.node_key,
            chosen_output,
        )?;

        self.vault.append_event_and_refresh(
            flow_id,
            "node_completed",
            "engine",
            Some(&node.node_key),
            &serde_json::json!({ "output": chosen_output }),
        )?;

        // 若当前完成的节点是 `end`：
        // - 子工作流 `<scope>/end` 仅标记自身完成并广播 `subworkflow_converged`，严禁自动越权完成父工作流节点 `<scope>`，
        //   必须由上一级编排 Agent 验收继承交付件后显式调用 `complete_node(<scope>)`（确保父节点 `review_gate` 不被绕过）；
        // - 顶层 `end` 完成后标记整个工作流为 `completed`。
        if node.kind == "end" {
            if let Some(parent_key) = &node.parent_node_key {
                self.vault.append_event_and_refresh(
                    flow_id,
                    "subworkflow_converged",
                    "engine",
                    Some(parent_key),
                    &serde_json::json!({
                        "parent_node_key": parent_key,
                        "end_node_key": node.node_key,
                        "output": chosen_output,
                    }),
                )?;
            } else {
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
                    &serde_json::json!({}),
                )?;
            }
            return Ok(());
        }

        // 若输出端口为 error，激活匹配 error 边指向的节点（返工、解锁或从 skipped 重新激活升级）
        let is_error_out = chosen_output == "error"
            || node
                .outputs
                .iter()
                .any(|o| o.id == chosen_output && o.kind == OutputKind::Error);
        if is_error_out {
            let all_edges = self.store.list_edges(flow_id)?;
            let edges: Vec<_> = all_edges
                .iter()
                .filter(|e| {
                    e.scope_node_key == node.parent_node_key
                        && e.source_key == node.node_key
                        && e.source_output == chosen_output
                })
                .collect();
            for e in edges {
                if let Ok(mut tgt) = self.store.get_node(flow_id, &e.target_key) {
                    let t_cur = parse_node_status(&tgt.status);
                    if matches!(t_cur, NodeStatus::Pending | NodeStatus::Skipped) {
                        ensure_node_transition(&tgt.node_key, t_cur, NodeStatus::Ready)?;
                        tgt.status = node_status_str(NodeStatus::Ready).to_string();
                        self.store.upsert_node(&tgt)?;

                        // 若是从 Skipped 升级重激活（如 quick-execute:error -> brainstorm），
                        // 将同作用域内沿非 error 出边可达的 Skipped 后继节点 BFS 复位为 Pending，
                        // 确保后续节点能正常解锁且收敛节点不会被误剪枝。
                        if t_cur == NodeStatus::Skipped {
                            let mut queue = std::collections::VecDeque::new();
                            let mut visited = std::collections::HashSet::new();
                            queue.push_back(tgt.node_key.clone());
                            visited.insert(tgt.node_key.clone());
                            while let Some(cur_key) = queue.pop_front() {
                                for out_edge in all_edges.iter().filter(|oe| {
                                    oe.scope_node_key == node.parent_node_key
                                        && oe.source_key == cur_key
                                        && oe.source_output != "error"
                                }) {
                                    if !visited.insert(out_edge.target_key.clone()) {
                                        continue;
                                    }
                                    if let Ok(mut succ) =
                                        self.store.get_node(flow_id, &out_edge.target_key)
                                    {
                                        if parse_node_status(&succ.status) == NodeStatus::Skipped {
                                            ensure_node_transition(
                                                &succ.node_key,
                                                NodeStatus::Skipped,
                                                NodeStatus::Pending,
                                            )?;
                                            succ.status =
                                                node_status_str(NodeStatus::Pending).to_string();
                                            self.store.upsert_node(&succ)?;
                                            queue.push_back(succ.node_key);
                                        }
                                    }
                                }
                            }
                        }
                    } else if matches!(t_cur, NodeStatus::Completed | NodeStatus::Failed) {
                        let max_rw = self
                            .store
                            .get_flow(flow_id)
                            .ok()
                            .and_then(|f| parse_workflow_yaml(&f.workflow_yaml).ok())
                            .map(|wf| {
                                resolve_rework_policy_for_target(
                                    &wf,
                                    Some(&node.node_key),
                                    &tgt.node_key,
                                )
                                .0
                            })
                            .unwrap_or(5);
                        let reason_txt = node
                            .last_summary
                            .as_deref()
                            .unwrap_or("上游节点通过 error 端口触发返工");
                        match self.trigger_rework(flow_id, &tgt.node_key, reason_txt, max_rw) {
                            Ok(_) => {}
                            Err(EngineError::Decider(DeciderError::MaxReworksExceeded {
                                target,
                                max_reworks,
                            })) => {
                                // 预算耗尽时不再强行抛错阻断当前节点收口，记录熔断事件与升级账本，交由编排唤醒人类
                                let _ = self.vault.append_event_and_refresh(
                                    flow_id,
                                    "rework_budget_exhausted",
                                    "engine",
                                    Some(&target),
                                    &serde_json::json!({
                                        "source_node": node.node_key,
                                        "target_node": target,
                                        "max_reworks": max_reworks,
                                        "reason": reason_txt,
                                    }),
                                );
                                let _ = self.add_ledger_entry(
                                    flow_id,
                                    Some(&target),
                                    zf_contracts::model::LedgerEntryKind::Escalation,
                                    "loop_guard",
                                    &format!(
                                        "返工预算耗尽熔断：`{}` -> `{target}` 已达 `max_reworks={max_reworks}`，需人工介入裁决",
                                        node.node_key
                                    ),
                                    Some(reason_txt),
                                    None,
                                );
                            }
                            Err(err) => return Err(err),
                        }
                    }
                }
            }
            self.vault.refresh_flow_docs(flow_id)?;
            return Ok(());
        }

        // 返工环重激活：当前节点正常完成走 `chosen_output` 时，若激活出边直连目标仍滞留 Completed/Failed
        // 或因分支裁剪被标 Skipped（active_output=None），按同作用域非 error 边 BFS 复位后再解锁就绪节点。
        let activated_seeds: Vec<String> = self
            .store
            .list_edges(flow_id)?
            .into_iter()
            .filter(|e| {
                e.scope_node_key == node.parent_node_key
                    && e.source_key == node.node_key
                    && e.source_output == chosen_output
            })
            .filter_map(|e| {
                let tgt = self.store.get_node(flow_id, &e.target_key).ok()?;
                let st = parse_node_status(&tgt.status);
                if matches!(st, NodeStatus::Completed | NodeStatus::Failed)
                    || (st == NodeStatus::Skipped && tgt.active_output.is_none())
                {
                    Some(e.target_key)
                } else {
                    None
                }
            })
            .collect();
        if !activated_seeds.is_empty() {
            self.reset_downstream_for_reactivation(
                flow_id,
                node.parent_node_key.as_deref(),
                &activated_seeds,
                Some(&node.node_key),
                true,
            )?;
        }

        self.unlock_ready_nodes_in_scope(flow_id, node.parent_node_key.as_deref())?;
        self.store
            .update_flow_status(flow_id, flow_status_str(FlowStatus::Running), None)?;
        let _ = self.create_context_checkpoint(
            flow_id,
            Some(&node.node_key),
            "node_completed",
            Some(&format!("节点 `{}` 已完成（出口 `{chosen_output}`）", node.node_key)),
            None,
        );
        Ok(())
    }

    fn unlock_ready_nodes_in_scope(
        &self,
        flow_id: &str,
        scope_key: Option<&str>,
    ) -> Result<(), EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let inputs: serde_json::Value =
            serde_json::from_str(&flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        let expr_ctx = serde_json::json!({
            "inputs": inputs,
            "rework_count": flow.total_reworks,
        });

        let mut scoped: Vec<NodeRecord> = self
            .store
            .list_nodes(flow_id)?
            .into_iter()
            .filter(|n| n.parent_node_key.as_deref() == scope_key)
            .collect();
        let mut by_key: HashMap<String, NodeRecord> = scoped
            .iter()
            .map(|n| (n.node_key.clone(), n.clone()))
            .collect();

        let scope_edges: Vec<EdgeRecord> = self
            .store
            .list_edges(flow_id)?
            .into_iter()
            .filter(|e| e.scope_node_key.as_deref() == scope_key)
            .collect();

        let max_conc = scope_key
            .and_then(|sk| find_node_spec(&wf, sk))
            .and_then(|spec| spec.constraints.as_ref().map(|c| c.max_concurrency as usize));
        let mut active_slots = scoped
            .iter()
            .filter(|n| {
                n.kind != "start"
                    && n.kind != "end"
                    && matches!(
                        parse_node_status(&n.status),
                        NodeStatus::Ready | NodeStatus::Running | NodeStatus::WaitingReview
                    )
            })
            .count();

        // 固定点循环：支持独占多分支路由的级联 Skipped 裁剪与汇聚节点自动解锁；
        // 同时区分「分支未选中导致的裁剪跳过」与「人工 SkipNode 透传跳过」（后者应放行下游解锁）。
        let is_branch_pruned = |start_key: &str,
                                map: &HashMap<String, NodeRecord>,
                                edges: &[EdgeRecord]|
         -> bool {
            fn check(
                key: &str,
                map: &HashMap<String, NodeRecord>,
                edges: &[EdgeRecord],
                visiting: &mut std::collections::HashSet<String>,
            ) -> bool {
                if !visiting.insert(key.to_string()) {
                    return false;
                }
                let inc: Vec<&EdgeRecord> = edges
                    .iter()
                    .filter(|e| e.target_key == key && e.source_output != "error")
                    .collect();
                let res = if inc.is_empty() {
                    false
                } else {
                    inc.iter().all(|e| match map.get(&e.source_key) {
                        Some(src) => {
                            let st = parse_node_status(&src.status);
                            if st == NodeStatus::Completed {
                                src.active_output.as_deref().unwrap_or("next") != e.source_output
                            } else if st == NodeStatus::Skipped {
                                check(&src.node_key, map, edges, visiting)
                            } else {
                                false
                            }
                        }
                        None => false,
                    })
                };
                visiting.remove(key);
                res
            }
            let mut visiting = std::collections::HashSet::new();
            check(start_key, map, edges, &mut visiting)
        };

        let max_passes = scoped.len().saturating_add(1);
        for _ in 0..max_passes {
            let mut changed = false;
            for node in scoped.iter_mut() {
                let cur_st = parse_node_status(&node.status);
                let is_pruned_skip =
                    cur_st == NodeStatus::Skipped && node.active_output.is_none();
                if cur_st != NodeStatus::Pending && !is_pruned_skip {
                    continue;
                }

                let incoming: Vec<&EdgeRecord> = scope_edges
                    .iter()
                    .filter(|e| e.target_key == node.node_key && e.source_output != "error")
                    .collect();

                if !incoming.is_empty() {
                    let mut active_taken = 0usize;
                    let mut pruned = 0usize;
                    let mut waiting = 0usize;
                    for e in &incoming {
                        match by_key.get(&e.source_key) {
                            Some(src) => {
                                let st = parse_node_status(&src.status);
                                if src.kind == "start" && src.status == "running" {
                                    active_taken += 1;
                                } else if st == NodeStatus::Skipped {
                                    if is_branch_pruned(&src.node_key, &by_key, &scope_edges) {
                                        pruned += 1;
                                    } else {
                                        // 人工 SkipNode 跳过（上游入边活跃或无分支未命中），按透传解锁下游
                                        active_taken += 1;
                                    }
                                } else if st == NodeStatus::Completed {
                                    if src.active_output.as_deref().unwrap_or("next")
                                        == e.source_output
                                    {
                                        active_taken += 1;
                                    } else {
                                        pruned += 1;
                                    }
                                } else {
                                    waiting += 1;
                                }
                            }
                            None => waiting += 1,
                        }
                    }

                    // 所有非 error 入边均被裁剪：当前节点在本次路径不可达，级联标记 Skipped
                    if waiting == 0 && active_taken == 0 && pruned > 0 {
                        if !is_pruned_skip {
                            ensure_node_transition(
                                &node.node_key,
                                NodeStatus::Pending,
                                NodeStatus::Skipped,
                            )?;
                            node.status = node_status_str(NodeStatus::Skipped).to_string();
                            self.store.upsert_node(node)?;
                            by_key.insert(node.node_key.clone(), node.clone());
                            changed = true;
                        }
                        continue;
                    }

                    // 还有未决上游分支或尚未命中任何有效入边
                    if waiting > 0 || active_taken == 0 {
                        continue;
                    }
                } else {
                    // 孤立无入边节点仅对 Pending 执行解锁，不自动复活 Skipped
                    if is_pruned_skip {
                        continue;
                    }
                    let deps_done = node.depends_on.iter().all(|d| {
                        by_key.get(d).is_some_and(|src| {
                            matches!(
                                parse_node_status(&src.status),
                                NodeStatus::Completed | NodeStatus::Skipped
                            ) || (src.kind == "start" && src.status == "running")
                        })
                    });
                    if !deps_done {
                        continue;
                    }
                }

                if node.kind != "end" {
                    if let Some(limit) = max_conc {
                        if active_slots >= limit {
                            continue;
                        }
                    }
                }

                let when_ok = find_node_spec(&wf, &node.node_key)
                    .and_then(|s| s.when.as_deref())
                    .map(|w| eval_bool(w, &expr_ctx))
                    .transpose()?
                    .unwrap_or(true);

                let next = if when_ok {
                    NodeStatus::Ready
                } else {
                    NodeStatus::Skipped
                };
                if is_pruned_skip {
                    if next != NodeStatus::Ready {
                        continue;
                    }
                    ensure_node_transition(&node.node_key, NodeStatus::Skipped, NodeStatus::Pending)?;
                    ensure_node_transition(&node.node_key, NodeStatus::Pending, NodeStatus::Ready)?;
                } else {
                    ensure_node_transition(&node.node_key, NodeStatus::Pending, next)?;
                }
                node.status = node_status_str(next).to_string();
                self.store.upsert_node(node)?;
                by_key.insert(node.node_key.clone(), node.clone());
                if node.kind != "end" && next == NodeStatus::Ready {
                    active_slots += 1;
                }
                changed = true;
            }
            if !changed {
                break;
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
        let nspec = find_node_spec(wf, &node.node_key)
            .ok_or_else(|| EngineError::Rejected(format!("未知节点 `{}`", node.node_key)))?;
        nspec
            .artifacts
            .iter()
            .find(|a| a.name == artifact_name)
            .cloned()
            .ok_or_else(|| EngineError::Vault(VaultError::ArtifactNotFound(artifact_name.to_string())))
    }

    fn verify_node_required_artifacts(
        &self,
        wf: &WorkflowSpec,
        node: &NodeRecord,
    ) -> Result<(), EngineError> {
        self.vault.verify_artifacts(&node.flow_id, wf, Some(&node.node_key))?;
        Ok(())
    }

    /// 供 `zf hook post-tool` 旁路记录工具调用与错误审计事件（支撑被动证据与 Doom-Loop 检测）。
    pub fn record_hook_tool_event(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
        tool_name: &str,
        is_error: bool,
        preview: &str,
    ) -> Result<(), EngineError> {
        self.record_hook_tool_event_detailed(
            flow_id,
            node_key,
            tool_name,
            is_error,
            preview,
            None,
            false,
            false,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_hook_tool_event_detailed(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
        tool_name: &str,
        is_error: bool,
        preview: &str,
        input_preview: Option<&str>,
        is_mutation: bool,
        is_shell: bool,
        is_zf_only: bool,
    ) -> Result<(), EngineError> {
        let ev_kind = if is_error {
            "hook_tool_error"
        } else {
            "hook_tool_call"
        };
        let clean_input = input_preview
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(300).collect::<String>());
        let payload = serde_json::json!({
            "tool_name": tool_name,
            "is_error": is_error,
            "preview": preview,
            "is_mutation": is_mutation,
            "is_shell": is_shell,
            "is_zf_only": is_zf_only,
            "command_or_path": clean_input,
        });
        if is_error {
            let _ = self
                .vault
                .append_event_only(flow_id, ev_kind, "hook", node_key, &payload);
        }
        let now = Utc::now().to_rfc3339();
        let _ = self.record_dev_trace_span(&zf_contracts::model::DevTraceSpan {
            span_id: format!("sp-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]),
            flow_id: flow_id.to_string(),
            node_key: node_key.map(ToString::to_string),
            agent_run_id: None,
            attempt: 1,
            span_kind: if is_error || is_mutation || is_shell {
                "tool_call"
            } else {
                "hook_decision"
            }
            .into(),
            name: tool_name.to_string(),
            status: if is_error { "error" } else { "ok" }.into(),
            runtime_id: None,
            model_id: None,
            prompt_hash: None,
            skills: Vec::new(),
            duration_ms: 0,
            input_tokens: 0,
            output_tokens: 0,
            estimated_cost_usd: 0.0,
            input_summary: clean_input,
            output_summary: Some(preview.chars().take(1000).collect()),
            error_message: if is_error {
                Some(preview.chars().take(1000).collect())
            } else {
                None
            },
            evidence_json: payload,
            started_at: now.clone(),
            ended_at: now,
            ..Default::default()
        });
        Ok(())
    }

    /// 零配置被动客观证据提取：扫描本节点真实工具轨迹，识别业务文件修改之后是否执行过校验命令。
    pub fn collect_passive_evidence(
        &self,
        flow_id: &str,
        node_key: &str,
        has_passed_command_verifier: bool,
    ) -> zf_contracts::verifier::PassiveEvidenceSummary {
        let mut spans = self
            .store
            .list_dev_trace_spans(flow_id, Some(node_key), Some("tool_call"), false, 0, 2000)
            .unwrap_or_default();
        spans.sort_by(|a, b| a.started_at.cmp(&b.started_at));

        let stage_dir = self.get_node_stage_dir(flow_id, node_key);
        let ws_root = self
            .get_node_worktree_dir(flow_id, node_key)
            .unwrap_or_else(|| self.workspace_root.clone());

        let mut mutation_tool_calls = 0usize;
        let mut last_mutation_at: Option<String> = None;

        for sp in &spans {
            let is_mut = sp
                .evidence_json
                .get("is_mutation")
                .and_then(|v| v.as_bool())
                .unwrap_or_else(|| zf_contracts::hook_rules::is_file_mutation_tool(&sp.name));
            if !is_mut {
                continue;
            }
            let target_path = sp
                .evidence_json
                .get("command_or_path")
                .and_then(|v| v.as_str())
                .or(sp.input_summary.as_deref())
                .unwrap_or("");
            // 暂存区草稿写入不计入业务工作区变更，避免纯文档任务误报
            if !target_path.is_empty() {
                if let Some(ref sd) = stage_dir {
                    if zf_contracts::hook_rules::path_str_is_within_dir(
                        target_path,
                        Some(&ws_root),
                        sd,
                    ) {
                        continue;
                    }
                }
                if target_path.contains("/.zf-stage/") || target_path.contains("\\.zf-stage\\") {
                    continue;
                }
            }
            mutation_tool_calls += 1;
            last_mutation_at = Some(sp.started_at.clone());
        }

        let mut post_mutation_commands = Vec::new();
        if let Some(ref mut_ts) = last_mutation_at {
            for sp in &spans {
                if sp.started_at < *mut_ts {
                    continue;
                }
                let is_shell = sp
                    .evidence_json
                    .get("is_shell")
                    .and_then(|v| v.as_bool())
                    .unwrap_or_else(|| zf_contracts::hook_rules::is_shell_tool(&sp.name));
                let is_zf_only = sp
                    .evidence_json
                    .get("is_zf_only")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !is_shell || is_zf_only {
                    continue;
                }
                let cmd_text = sp
                    .evidence_json
                    .get("command_or_path")
                    .and_then(|v| v.as_str())
                    .or(sp.input_summary.as_deref())
                    .unwrap_or("")
                    .trim();
                if cmd_text.is_empty() {
                    continue;
                }
                post_mutation_commands.push(zf_contracts::verifier::ExecutedCommandEvidence {
                    tool_name: sp.name.clone(),
                    command: cmd_text.to_string(),
                    is_error: sp.status == "error",
                    executed_at: sp.started_at.clone(),
                });
            }
            if post_mutation_commands.len() > 20 {
                let drop_n = post_mutation_commands.len() - 20;
                post_mutation_commands.drain(0..drop_n);
            }
        }

        let post_mutation_checks_run = mutation_tool_calls == 0
            || !post_mutation_commands.is_empty()
            || has_passed_command_verifier;
        let unverified_mutation_warning = !post_mutation_checks_run;

        if unverified_mutation_warning {
            let _ = self.vault.append_event_only(
                flow_id,
                "unverified_mutation",
                "engine",
                Some(node_key),
                &serde_json::json!({
                    "node_key": node_key,
                    "mutation_tool_calls": mutation_tool_calls,
                    "last_mutation_at": last_mutation_at,
                }),
            );
            let _ = self.record_incident(zf_contracts::model::IncidentRecord {
                flow_id: flow_id.to_string(),
                node_key: Some(node_key.to_string()),
                category: zf_contracts::model::IncidentCategory::ProtocolMistake,
                code: "unverified_mutation".into(),
                severity: zf_contracts::model::IncidentSeverity::Medium,
                summary: format!(
                    "节点 `{node_key}` 执行了 {mutation_tool_calls} 次业务修改后未执行任何校验命令即收口"
                ),
                evidence_json: serde_json::json!({
                    "mutation_tool_calls": mutation_tool_calls,
                    "last_mutation_at": last_mutation_at,
                }),
                ..Default::default()
            });
        }

        zf_contracts::verifier::PassiveEvidenceSummary {
            mutation_tool_calls,
            last_mutation_at,
            post_mutation_commands,
            post_mutation_checks_run,
            unverified_mutation_warning,
        }
    }

    /// 检查节点既有验证报告是否因交付件版本或哈希变更而过期（stale）。
    pub fn check_node_verification_staleness(
        &self,
        flow_id: &str,
        node_key: &str,
    ) -> Vec<String> {
        let Ok(node) = self.store.get_node(flow_id, node_key) else {
            return Vec::new();
        };
        let Some(report) = self
            .vault
            .read_latest_node_verification(flow_id, &node.dir_rel_path)
        else {
            return Vec::new();
        };
        let current = crate::verifier::collect_node_artifact_digests(self, flow_id, node_key);
        self.vault.is_verification_stale(&report, &current)
    }

    /// 为节点附加 L3 运行期动态验证门禁（持久化于 `.zf-verify/runtime-verifiers.json`）。
    pub fn attach_runtime_verifiers(
        &self,
        flow_id: &str,
        node_key: &str,
        verifiers: &[zf_contracts::verifier::VerifierSpec],
        replace: bool,
    ) -> Result<Vec<zf_contracts::verifier::VerifierSpec>, EngineError> {
        let node = self.store.get_node(flow_id, node_key)?;
        let saved = self
            .vault
            .save_runtime_verifiers(flow_id, &node.dir_rel_path, verifiers, replace)?;
        let _ = self.vault.append_event_only(
            flow_id,
            "runtime_verifiers_attached",
            "orchestrator",
            Some(node_key),
            &serde_json::json!({
                "replace": replace,
                "count": saved.len(),
                "ids": saved.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            }),
        );
        Ok(saved)
    }

    /// 试跑节点当前全部已绑定验证门禁并落盘最新报告（供 `zf node verify` 与调试调用）。
    pub fn run_node_verifiers_preview(
        &self,
        flow_id: &str,
        node_key: &str,
    ) -> Result<Option<zf_contracts::verifier::NodeVerificationDeliverable>, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        crate::verifier::run_node_verifiers(self, flow_id, &wf, node_key)
    }

    /// 执行 Checkpoint + Fresh Context Reset：
    /// 保存检查点、记录 handoff 账本与 `context_reset` 事件，并清空目标节点会话句柄。
    pub fn reset_node_context_with_checkpoint(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
        trigger: &str,
        summary: Option<&str>,
        next_steps: Option<&str>,
    ) -> Result<ContextResetOutcome, EngineError> {
        let cp = self.create_context_checkpoint(flow_id, node_key, trigger, summary, next_steps)?;
        let actor = node_key.unwrap_or("_orchestrator");
        let handoff_sum = summary
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("已保存 WIP 检查点并重置会话上下文，下一轮将以干净窗口继续");
        let _ = self.add_ledger_entry(
            flow_id,
            node_key,
            zf_contracts::model::LedgerEntryKind::Handoff,
            actor,
            handoff_sum,
            next_steps,
            Some(&cp.checkpoint_id),
        );

        let mut cleared_sessions = Vec::new();
        let target_key = node_key.unwrap_or("_orchestrator");
        if let Ok(sessions) = self.store.list_agent_sessions(flow_id) {
            for s in sessions {
                let matches_node = s.node_key == target_key
                    || (target_key == "_orchestrator" && s.node_key.is_empty());
                if matches_node && s.vendor_session_id.is_some() {
                    if self.store.clear_agent_session_vendor_id(&s.run_id).is_ok() {
                        cleared_sessions.push(s.run_id);
                    }
                }
            }
        }
        let mut node_resume_cleared = false;
        if let Some(nk) = node_key.filter(|k| !k.trim().is_empty() && *k != "_orchestrator") {
            if let Ok(mut node) = self.store.get_node(flow_id, nk) {
                if node.resume_session_id.is_some() {
                    node.resume_session_id = None;
                    let _ = self.store.upsert_node(&node);
                    node_resume_cleared = true;
                }
            }
            // 由 Doom-Loop 自动触发的重置已自行将 streak 归零并保留 warn_issued / reset_count，
            // 若在此处无条件 clear_node 会导致阶梯熔断永远无法推进至 CircuitBreak。
            if trigger != "doom_loop_reset" {
                self.doom_loop.clear_node(flow_id, nk);
            }
        }

        let _ = self.vault.append_event_only(
            flow_id,
            "context_reset",
            actor,
            node_key,
            &serde_json::json!({
                "trigger": trigger,
                "checkpoint_id": cp.checkpoint_id,
                "cleared_sessions": cleared_sessions,
                "node_resume_cleared": node_resume_cleared,
            }),
        );
        let _ = self.record_incident(zf_contracts::model::IncidentRecord {
            flow_id: flow_id.to_string(),
            node_key: node_key.map(ToString::to_string),
            category: zf_contracts::model::IncidentCategory::LoopPathology,
            code: "context_reset".into(),
            severity: zf_contracts::model::IncidentSeverity::Medium,
            summary: format!("节点 `{actor}` 触发上下文重置（trigger={trigger}）"),
            evidence_json: serde_json::json!({
                "trigger": trigger,
                "checkpoint_id": cp.checkpoint_id,
                "cleared_sessions": cleared_sessions,
            }),
            ..Default::default()
        });

        Ok(ContextResetOutcome {
            checkpoint: cp,
            cleared_sessions,
            node_resume_cleared,
        })
    }

    /// 编排 Agent 进入 `start` 节点时调用：初始化工作流（或子工作流）状态，
    /// 并将用户的原始任务请求写入 `README.md`（由 CLI/引擎负责修改，禁止 Agent 直接编辑）。
    pub fn init_flow_by_orchestrator(
        &self,
        flow_id: &str,
        scope_key: Option<&str>,
        request: &str,
        extra_inputs: Option<serde_json::Value>,
        summary: Option<&str>,
    ) -> Result<FlowInitOutcome, EngineError> {
        let req_trimmed = request.trim();
        let flow = self.store.get_flow(flow_id)?;
        let now = Utc::now().to_rfc3339();

        let start_key = match scope_key {
            Some(s) => format!("{s}/start"),
            None => "start".to_string(),
        };

        if let Some(scope) = scope_key {
            // 子工作流编排 Agent 初始化：记录任务要求、推进 `<scope>/start` 并解锁内部就绪节点
            let note_text = match summary.filter(|s| !s.trim().is_empty()) {
                Some(s) => format!("[{scope}] 初始化子工作流：{s}"),
                None => {
                    let clip: String = req_trimmed.chars().take(240).collect();
                    format!("[{scope}] 初始化子工作流任务：{clip}")
                }
            };
            self.store.append_orchestrator_note(flow_id, &note_text)?;
            if let Ok(mut scope_node) = self.store.get_node(flow_id, scope) {
                if !req_trimmed.is_empty() {
                    scope_node.last_summary = Some(req_trimmed.to_string());
                    self.store.upsert_node(&scope_node)?;
                }
            }
        } else {
            // 顶层总编排 Agent 初始化：合并原始请求进入 flows.inputs_json（供 README.md 确定性渲染）
            let mut inputs_val: serde_json::Value = serde_json::from_str(&flow.inputs_json)
                .unwrap_or_else(|_| serde_json::json!({}));
            if !inputs_val.is_object() {
                inputs_val = serde_json::json!({});
            }
            if let Some(obj) = inputs_val.as_object_mut() {
                if !req_trimmed.is_empty() {
                    obj.insert("user_request".into(), serde_json::json!(req_trimmed));
                    let has_req = obj
                        .get("requirement")
                        .and_then(|v| v.as_str())
                        .is_some_and(|s| !s.trim().is_empty());
                    if !has_req {
                        obj.insert("requirement".into(), serde_json::json!(req_trimmed));
                    }
                }
                if let Some(serde_json::Value::Object(extra_map)) = extra_inputs {
                    for (k, v) in extra_map {
                        obj.insert(k, v);
                    }
                }
            }
            let merged_str = serde_json::to_string(&inputs_val).unwrap_or_else(|_| "{}".into());
            self.store.update_flow_inputs(flow_id, &merged_str)?;
            if let Some(sum) = summary.filter(|s| !s.trim().is_empty()) {
                self.store.append_orchestrator_note(flow_id, sum)?;
            }
        }

        let start_node_out = if let Ok(mut start_node) = self.store.get_node(flow_id, &start_key) {
            if scope_key.is_none() && parse_flow_status(&flow.status) == FlowStatus::Pending {
                let _ = self.store.update_flow_status(
                    flow_id,
                    flow_status_str(FlowStatus::Running),
                    Some(&start_key),
                );
            }
            let st = parse_node_status(&start_node.status);
            if st != NodeStatus::Completed {
                start_node.status = node_status_str(NodeStatus::Completed).to_string();
                start_node.active_output = Some("next".into());
                if start_node.started_at.is_none() {
                    start_node.started_at = Some(now.clone());
                }
                start_node.finished_at = Some(now);
                start_node.attempts = start_node.attempts.max(1);
                start_node.last_summary = summary
                    .map(ToString::to_string)
                    .or_else(|| Some("工作流已初始化并记录原始需求".into()));
                self.store.upsert_node(&start_node)?;
                self.activate_edges_for_output(flow_id, scope_key, &start_key, "next")?;
            }
            Some(start_node)
        } else {
            None
        };

        self.unlock_ready_nodes_in_scope(flow_id, scope_key)?;
        self.vault.append_event_and_refresh(
            flow_id,
            if scope_key.is_some() {
                "subflow_initialized"
            } else {
                "flow_initialized"
            },
            "orchestrator",
            scope_key,
            &serde_json::json!({
                "scope": scope_key,
                "request": req_trimmed,
                "summary": summary,
            }),
        )?;

        let ready_nodes: Vec<String> = self
            .store
            .list_nodes(flow_id)?
            .into_iter()
            .filter(|n| {
                n.parent_node_key.as_deref() == scope_key
                    && matches!(
                        parse_node_status(&n.status),
                        NodeStatus::Ready | NodeStatus::Reworking
                    )
            })
            .map(|n| n.node_key)
            .collect();

        let updated_flow = self.store.get_flow(flow_id)?;
        Ok(FlowInitOutcome {
            flow_id: flow_id.to_string(),
            scope: scope_key.map(ToString::to_string),
            status: updated_flow.status,
            user_request: req_trimmed.to_string(),
            start_node: start_node_out,
            ready_nodes,
            readme_path: self
                .vault
                .flow_dir(flow_id)
                .join("README.md")
                .display()
                .to_string(),
        })
    }

    /// 写入节点阻断标记并追加 `node_blocked` 事件（供主动上报与人工打断自动标记共用）。
    fn write_node_block_marker(
        &self,
        flow_id: &str,
        node: &NodeRecord,
        reason: &str,
        source: &str,
        metadata: serde_json::Value,
    ) -> Result<NodeBlockRecord, EngineError> {
        let parent_orchestrator = node
            .parent_node_key
            .clone()
            .unwrap_or_else(|| "_orchestrator".to_string());
        let block = NodeBlockRecord {
            flow_id: flow_id.to_string(),
            node_key: node.node_key.clone(),
            parent_orchestrator: parent_orchestrator.clone(),
            reason: reason.to_string(),
            source: source.to_string(),
            metadata,
            blocked_at: Utc::now().to_rfc3339(),
        };
        self.store.upsert_node_block(&block)?;
        self.vault.append_event_and_refresh(
            flow_id,
            "node_blocked",
            source,
            Some(&node.node_key),
            &serde_json::json!({
                "reason": &block.reason,
                "source": &block.source,
                "parent_orchestrator": &parent_orchestrator,
                "blocked_at": &block.blocked_at,
                "metadata": &block.metadata,
            }),
        )?;
        Ok(block)
    }

    /// 节点 Agent（或子工作流编排 Agent）主动上报任务被阻断（`zf node block`）：
    /// - 将节点置为 `blocked` 状态并记录阻断原因与来源，清理旧完成标记；
    /// - 供上层编排 Agent 获知阻断原因，避免误判完成或反复重试。
    pub fn report_node_block(
        &self,
        flow_id: &str,
        node_key: &str,
        reason: &str,
        metadata: serde_json::Value,
    ) -> Result<NodeBlockOutcome, EngineError> {
        let reason = reason.trim();
        if reason.is_empty() {
            return Err(EngineError::Rejected(
                "阻断原因不能为空，请通过 `--reason` 提供具体阻断原因".into(),
            ));
        }
        let mut node = self.store.get_node(flow_id, node_key)?;
        let cur = parse_node_status(&node.status);
        if matches!(
            cur,
            NodeStatus::Completed | NodeStatus::Skipped | NodeStatus::Cancelled | NodeStatus::Failed
        ) {
            return Err(EngineError::Rejected(format!(
                "节点 `{node_key}` 当前处于 `{}` 状态，无法上报任务阻断",
                node.status
            )));
        }
        if cur != NodeStatus::Blocked {
            ensure_node_transition(node_key, cur, NodeStatus::Blocked)?;
        }
        let now = Utc::now().to_rfc3339();
        node.status = node_status_str(NodeStatus::Blocked).to_string();
        node.last_summary = Some(reason.to_string());
        node.finished_at = Some(now);
        self.store.upsert_node(&node)?;
        // 阻断优先于旧完成标记：清除旧完成标记，避免上级误判节点已完成
        let _ = self.store.clear_node_report(flow_id, node_key);
        let block = self.write_node_block_marker(flow_id, &node, reason, "agent", metadata)?;
        Ok(NodeBlockOutcome { block, node })
    }

    /// 节点 Agent（或子工作流编排 Agent）主动触发完成检查（`zf node finish`）：
    /// - 客观检查出口合法性、必填交付件与 BLAKE3 完整性、子工作流递归子节点、以及匹配最新版本的人工审核交付件；
    /// - 非 `error` 出口若任一项检查失败则直接打回节点 Agent（不生成完成交付件、不标记完成、不通知上级）；
    /// - 检查通过（或 `error` 出口豁免硬门禁并如实记录状态）后，生成 `.zf-completion.md` 与 `.zf-completion.json` 标准交付件，
    ///   并直接将节点置为 `completed`、激活对应出口路由与解锁下游就绪节点（编排审阅后如不满意仍可随时 `zf node rework` 返工）。
    /// 解析节点 `prompt_brief`：若含 `{{task.*}}` 模板，则沿 `parent_node_key` 向上找到最近的动态子任务规格快照并渲染，
    /// 避免把未渲染占位符原样下发给 Agent 或 `zf context`。
    pub fn resolve_node_prompt_brief(
        &self,
        flow_id: &str,
        node_key: &str,
        nspec: &NodeSpec,
    ) -> Option<String> {
        let raw = nspec.prompt_brief.as_deref()?;
        if !raw.contains("{{task.") {
            return Some(raw.to_string());
        }
        let mut cursor = Some(node_key.to_string());
        while let Some(key) = cursor {
            let Ok(node) = self.store.get_node(flow_id, &key) else {
                break;
            };
            if let Some(spec) =
                zf_contracts::plan::parse_persisted_task_spec(node.task_inputs_json.as_deref())
            {
                return Some(zf_contracts::plan::render_prompt_brief_if_templated(
                    raw,
                    Some(&spec),
                ));
            }
            cursor = node.parent_node_key.clone();
        }
        Some(raw.to_string())
    }

    pub fn report_node_completion(
        &self,
        flow_id: &str,
        node_key: &str,
        output: &str,
        summary: &str,
        artifacts: Vec<String>,
        metadata: serde_json::Value,
    ) -> Result<NodeReportOutcome, EngineError> {
        self.report_node_completion_with_handoff(
            flow_id, node_key, output, summary, artifacts, metadata, None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn report_node_completion_with_handoff(
        &self,
        flow_id: &str,
        node_key: &str,
        output: &str,
        summary: &str,
        artifacts: Vec<String>,
        metadata: serde_json::Value,
        handoff: Option<HandoffPacket>,
    ) -> Result<NodeReportOutcome, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let mut node = self.store.get_node(flow_id, node_key)?;
        let cur = parse_node_status(&node.status);
        if matches!(
            cur,
            NodeStatus::Blocked
                | NodeStatus::Interrupted
                | NodeStatus::Cancelled
                | NodeStatus::Failed
        ) {
            let reason = match cur {
                NodeStatus::Blocked => {
                    let block_reason = self
                        .store
                        .get_node_block(flow_id, node_key)
                        .ok()
                        .flatten()
                        .map(|b| b.reason)
                        .unwrap_or_else(|| "未知原因".to_string());
                    format!(
                        "节点 `{node_key}` 当前处于 `blocked` 状态（任务被阻断：{block_reason}），禁止直接标记完成。请先解除阻断原因并恢复执行"
                    )
                }
                NodeStatus::Interrupted => format!(
                    "节点 `{node_key}` 当前处于 `interrupted` 状态（已被人工暂停，非正常结束），禁止直接标记完成。请等待人工指示或恢复执行"
                ),
                NodeStatus::Failed => format!(
                    "节点 `{node_key}` 当前处于 `failed` 状态（因错误中止，非正常结束），禁止直接标记完成。请先排查错误并恢复重试"
                ),
                _ => format!(
                    "节点 `{node_key}` 当前处于 `cancelled` 状态（已被中止），禁止直接标记完成"
                ),
            };
            return Err(EngineError::Rejected(reason));
        }

        let chosen_output = if output.trim().is_empty() {
            "next"
        } else {
            output.trim()
        };
        if !node.outputs.is_empty() && !node.outputs.iter().any(|o| o.id == chosen_output) {
            let valid: Vec<&str> = node.outputs.iter().map(|o| o.id.as_str()).collect();
            return Err(EngineError::Rejected(format!(
                "节点 `{node_key}` 不存在出口 `{chosen_output}`，合法出口为：{valid:?}"
            )));
        }

        let is_error_exit = chosen_output == "error"
            || node
                .outputs
                .iter()
                .any(|o| o.id == chosen_output && o.kind == OutputKind::Error);

        let deliverable_check =
            self.vault
                .check_deliverable_completeness(flow_id, &wf, Some(node_key), true)?;

        // 非 error 出口严格执行客观检查门禁：任一缺失/篡改/子节点未完成/审核未通过或失效即打回节点 Agent
        if !is_error_exit && !deliverable_check.passed {
            if !deliverable_check.integrity_ok {
                // 优先保留旁路篡改的精确 TamperDetected 错误类型
                self.verify_node_required_artifacts(&wf, &node)?;
            }
            return Err(EngineError::CheckFailed {
                message: format_check_failure_message(node_key, &deliverable_check),
                check: Box::new(deliverable_check),
            });
        }
        if !is_error_exit {
            self.verify_node_required_artifacts(&wf, &node)?;
        }

        // L1~L3 晚绑定验证门禁（默认空，无门禁时零开销返回 None）
        let verification = if !is_error_exit {
            let report_opt = crate::verifier::run_node_verifiers(self, flow_id, &wf, node_key)?;
            if let Some(ref rep) = report_opt {
                if !rep.passed {
                    let msg = crate::verifier::format_verifier_failure_message(node_key, rep);
                    let _ = self.doom_loop.record_error(
                        flow_id,
                        node_key,
                        "node_finish_verifier",
                        &msg,
                        &crate::doom_loop::DoomLoopConfig::default(),
                    );
                    let _ = self.record_incident(zf_contracts::model::IncidentRecord {
                        flow_id: flow_id.to_string(),
                        node_key: Some(node_key.to_string()),
                        category: zf_contracts::model::IncidentCategory::ProtocolMistake,
                        code: "finish_gate_failed".into(),
                        severity: zf_contracts::model::IncidentSeverity::Medium,
                        summary: msg.chars().take(400).collect(),
                        evidence_json: serde_json::json!({
                            "verifier_report_path": rep.relative_path,
                        }),
                        ..Default::default()
                    });
                    return Err(EngineError::CheckFailed {
                        message: msg,
                        check: Box::new(deliverable_check),
                    });
                }
            }
            report_opt
        } else {
            None
        };

        let has_passed_cmd_verifier = verification.as_ref().is_some_and(|v| {
            v.passed
                && v.results.iter().any(|r| {
                    matches!(r.kind_label.as_str(), "command" | "slot")
                        && r.status == zf_contracts::verifier::VerifierRunStatus::Passed
                })
        });
        let passive_evidence =
            self.collect_passive_evidence(flow_id, node_key, has_passed_cmd_verifier);

        let parent_orchestrator = node
            .parent_node_key
            .clone()
            .unwrap_or_else(|| "_orchestrator".to_string());

        let chosen_output_label = node
            .outputs
            .iter()
            .find(|o| o.id == chosen_output)
            .map(|o| o.label.clone())
            .unwrap_or_else(|| chosen_output.to_string());
        let routed_targets: Vec<String> = self
            .store
            .list_edges(flow_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| {
                e.scope_node_key == node.parent_node_key
                    && e.source_key == node.node_key
                    && e.source_output == chosen_output
            })
            .map(|e| e.target_key)
            .collect();
        let reported_artifacts = if artifacts.is_empty() {
            let mut list = deliverable_check.registered.clone();
            list.extend(deliverable_check.optional_registered.clone());
            list
        } else {
            artifacts
        };

        // 合成或补全跨节点 HandoffPacket（若未显式传入则由 summary 与已登记交付件自动构造）
        let mut effective_handoff = handoff.unwrap_or_else(|| HandoffPacket::from_summary(summary));
        if effective_handoff.summary.trim().is_empty() {
            effective_handoff.summary = summary.to_string();
        }
        for key in &reported_artifacts {
            if !effective_handoff
                .references
                .iter()
                .any(|r| r.kind == HandoffReferenceKind::Artifact && r.target == *key)
            {
                effective_handoff.references.push(HandoffReference {
                    kind: HandoffReferenceKind::Artifact,
                    target: key.clone(),
                    note: None,
                });
            }
        }

        let completion = self
            .vault
            .write_node_completion_deliverable(WriteCompletionDeliverableInput {
                flow_id: flow_id.to_string(),
                node_key: node_key.to_string(),
                node_title: node.title.clone(),
                node_kind: node.kind.clone(),
                dir_rel_path: node.dir_rel_path.clone(),
                attempt: node.attempts.max(1),
                summary: summary.to_string(),
                chosen_output: chosen_output.to_string(),
                chosen_output_label,
                is_error_exit,
                routed_targets,
                check: deliverable_check.clone(),
                handoff: Some(effective_handoff),
                verification,
                passive_evidence: Some(passive_evidence),
            })?;

        let mut enriched_meta = metadata;
        if let Some(obj) = enriched_meta.as_object_mut() {
            obj.insert(
                "completion_md_path".into(),
                serde_json::json!(completion.completion_md_path),
            );
            obj.insert(
                "completion_json_path".into(),
                serde_json::json!(completion.completion_json_path),
            );
            obj.insert("check_passed".into(), serde_json::json!(completion.check_passed));
            obj.insert("is_error_exit".into(), serde_json::json!(is_error_exit));
        }

        let report = NodeReportRecord {
            flow_id: flow_id.to_string(),
            node_key: node_key.to_string(),
            parent_orchestrator: parent_orchestrator.clone(),
            output: chosen_output.to_string(),
            summary: summary.to_string(),
            artifacts: reported_artifacts,
            metadata: enriched_meta,
            reported_at: Utc::now().to_rfc3339(),
        };
        self.store.upsert_node_report(&report)?;
        node.last_summary = Some(summary.to_string());
        self.store.upsert_node(&node)?;

        // 客观检查通过（或 error 出口上报）后直接完成节点并激活对应出口路由，避免节点滞留在 running/待推进
        if matches!(
            cur,
            NodeStatus::Running
                | NodeStatus::Reworking
                | NodeStatus::WaitingReview
                | NodeStatus::Verifying
        ) {
            if matches!(cur, NodeStatus::Running | NodeStatus::Reworking) {
                ensure_node_transition(node_key, cur, NodeStatus::Verifying)?;
                node.status = node_status_str(NodeStatus::Verifying).to_string();
                node.active_output = Some(chosen_output.to_string());
                self.store.upsert_node(&node)?;
            }
            self.finalize_node_completed(flow_id, &mut node, chosen_output)?;
        }

        self.vault.append_event_and_refresh(
            flow_id,
            "node_reported",
            if node.kind == "workflow" {
                "sub_orchestrator"
            } else {
                "executor"
            },
            Some(node_key),
            &serde_json::json!({
                "parent_orchestrator": parent_orchestrator,
                "output": chosen_output,
                "summary": summary,
                "node_status": node.status,
                "deliverables_complete": deliverable_check.complete,
                "check_passed": deliverable_check.passed,
                "missing_artifacts": deliverable_check.missing,
                "missing_reviews": deliverable_check.missing_reviews,
                "stale_reviews": deliverable_check.stale_reviews,
                "incomplete_children": deliverable_check.incomplete_children,
                "completion_md_path": completion.completion_md_path,
                "completion_json_path": completion.completion_json_path,
            }),
        )?;

        self.doom_loop.clear_node(flow_id, node_key);

        Ok(NodeReportOutcome {
            report,
            deliverable_check,
            completion: Some(completion),
            node_status: node.status,
        })
    }

    /// 检查工作流或指定节点的交付件完备性（只检查是否齐全，不检查内容）。
    pub fn check_node_deliverables(
        &self,
        flow_id: &str,
        target_node: Option<&str>,
        check_integrity: bool,
    ) -> Result<DeliverableCompleteness, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        let mut chk = self.vault.check_deliverable_completeness(
            flow_id,
            &wf,
            target_node,
            check_integrity,
        )?;
        if let Some(nk) = target_node {
            chk.stale_verifications = self.check_node_verification_staleness(flow_id, nk);
        }
        Ok(chk)
    }

    /// 编排 Agent 更新工作流状态并刷新 `README.md` / `RESUME.md`。
    pub fn update_flow_state(
        &self,
        flow_id: &str,
        status: &str,
        active_node_key: Option<&str>,
        summary: Option<&str>,
        actor: &str,
    ) -> Result<FlowRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        let cur = parse_flow_status(&flow.status);
        let next = parse_flow_status(status);
        ensure_flow_transition(cur, next)?;
        let next_active = active_node_key.or(flow.active_node_key.as_deref());
        self.store
            .update_flow_status(flow_id, flow_status_str(next), next_active)?;
        if let Some(sum) = summary.filter(|s| !s.trim().is_empty()) {
            self.store.append_orchestrator_note(flow_id, sum)?;
        }
        self.vault.append_event_and_refresh(
            flow_id,
            "flow_status_updated",
            actor,
            next_active,
            &serde_json::json!({
                "from": flow.status,
                "to": flow_status_str(next),
                "summary": summary,
            }),
        )?;
        Ok(self.store.get_flow(flow_id)?)
    }

    /// 归档并打包工作流：如有就绪 `end` 节点自动收敛，更新状态与 `README.md`，打包为 `.tar.zst` + `.manifest.json`。
    pub fn archive_and_package_flow(
        &self,
        flow_id: &str,
        summary: Option<&str>,
        out_path: Option<PathBuf>,
        actor: &str,
    ) -> Result<ArchiveFlowOutcome, EngineError> {
        if let Ok(end_node) = self.store.get_node(flow_id, "end") {
            if parse_node_status(&end_node.status) == NodeStatus::Ready {
                let _ = self.complete_node_with_output(flow_id, "end", Some("next"), summary);
            }
        }
        let flow = self.store.get_flow(flow_id)?;
        let cur = parse_flow_status(&flow.status);
        ensure_flow_transition(cur, FlowStatus::Archived)?;

        if let Some(sum) = summary.filter(|s| !s.trim().is_empty()) {
            self.store
                .append_orchestrator_note(flow_id, &format!("[归档总结] {sum}"))?;
        }
        self.store
            .update_flow_status(flow_id, "archived", flow.active_node_key.as_deref())?;
        self.vault.append_event_and_refresh(
            flow_id,
            "FlowArchived",
            actor,
            None,
            &serde_json::json!({
                "previous_status": flow.status,
                "summary": summary,
            }),
        )?;

        let _ = self.create_context_checkpoint(
            flow_id,
            None,
            "flow_archived",
            summary.or(Some("工作流已归档打包")),
            None,
        );
        let archive = self
            .vault
            .package_flow_archive(flow_id, summary, out_path.as_deref())?;
        self.store.append_orchestrator_note(
            flow_id,
            &format!(
                "[已打包归档] `{}` (blake3: `{}`)",
                archive.archive_path,
                &archive.blake3[..12.min(archive.blake3.len())]
            ),
        )?;
        self.vault.refresh_flow_docs(flow_id)?;

        Ok(ArchiveFlowOutcome {
            flow: self.store.get_flow(flow_id)?,
            archive,
        })
    }

    pub fn archive_flow(&self, flow_id: &str) -> Result<FlowRecord, EngineError> {
        Ok(self
            .archive_and_package_flow(flow_id, None, None, "human")?
            .flow)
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
        self.vault.append_event_only(
            flow_id,
            "FlowUnarchived",
            "human",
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
        let truth_dir = self.vault.truth_flow_dir(flow_id);
        if truth_dir != dir && truth_dir.exists() {
            let _ = std::fs::remove_dir_all(&truth_dir);
        }
        zf_vault::remove_flow_handoff_snapshots(flow_id);
        Ok(())
    }

    /// 运行期动态切换工作流的介入档位（严控 / 标准 / 无人值守过夜）与容错自愈策略。
    pub fn update_flow_resilience(
        &self,
        flow_id: &str,
        autonomy_profile: AutonomyProfile,
        resilience: ResiliencePolicy,
    ) -> Result<FlowRecord, EngineError> {
        let flow = self.store.get_flow(flow_id)?;
        if matches!(
            parse_flow_status(&flow.status),
            FlowStatus::Archived | FlowStatus::Cancelled
        ) {
            return Err(EngineError::Rejected(
                "已归档或已取消的工作流不可修改运行介入档位".into(),
            ));
        }
        let mut wf = parse_workflow_yaml(&flow.workflow_yaml)?;
        wf.autonomy_profile = autonomy_profile;
        wf.resilience = ResiliencePolicy {
            max_auto_retries: resilience.max_auto_retries.min(10),
            retry_backoff_secs: resilience.retry_backoff_secs.min(300),
            fallback_chain: resilience
                .fallback_chain
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect(),
            notify_on_blocker: resilience.notify_on_blocker,
        };
        let updated_yaml = serialize_workflow_yaml(&wf)?;
        self.store
            .update_flow_workflow_yaml(flow_id, &updated_yaml)?;
        self.vault
            .write_managed_file(flow_id, "flow.yaml", updated_yaml.as_bytes())?;
        self.vault.append_event_and_refresh(
            flow_id,
            "resilience_policy_updated",
            "human",
            None,
            &serde_json::json!({
                "autonomy_profile": wf.autonomy_profile,
                "resilience": wf.resilience,
            }),
        )?;
        Ok(self.store.get_flow(flow_id)?)
    }

    /// 节点级时光机分叉（Time-Travel Fork）：
    /// 基于历史或运行中的源 Flow，完整保留指定 `from_node_key` 上游全部已完成节点及其金库交付产物（含 BLAKE3 基线），
    /// 将 `from_node_key` 置为 `ready`（支持同时覆写 Agent / Runtime / Model / 提示指令），并将其全部下游与子孙节点重置为 `pending`，
    /// 生成一条全新的可独立推演与执行的分支工作流。
    pub fn fork_flow_from_node(
        &self,
        req: &TimeTravelForkRequest,
    ) -> Result<TimeTravelForkOutcome, EngineError> {
        let source_flow = self.store.get_flow(&req.source_flow_id)?;
        let source_nodes = self.store.list_nodes(&req.source_flow_id)?;
        let source_edges = self.store.list_edges(&req.source_flow_id)?;

        let Some(target_node) = source_nodes.iter().find(|n| n.node_key == req.from_node_key)
        else {
            return Err(EngineError::Store(StoreError::NotFound(format!(
                "节点 {}/{}",
                req.source_flow_id, req.from_node_key
            ))));
        };
        if matches!(target_node.kind.as_str(), "start" | "end") {
            return Err(EngineError::Rejected(
                "开始/结束控制节点不支持时光机分叉，请选择具体的业务任务或子工作流节点".into(),
            ));
        }

        // 1. 计算祖先容器链（例如 dev/t1 -> ancestors = { "dev" }）
        let mut ancestors: HashSet<String> = HashSet::new();
        {
            let mut cur = req.from_node_key.as_str();
            while let Some((parent, _)) = cur.rsplit_once('/') {
                ancestors.insert(parent.to_string());
                cur = parent;
            }
        }

        // 2. 构建正向推进邻接表（仅沿非 error 返工回边及 node.depends_on 向下游扩散，避免返工回边误伤上游已完成节点）
        let mut forward_adj: HashMap<String, Vec<String>> = HashMap::new();
        for edge in &source_edges {
            if edge.source_output == "error" {
                continue;
            }
            forward_adj
                .entry(edge.source_key.clone())
                .or_default()
                .push(edge.target_key.clone());
        }
        for node in &source_nodes {
            for dep in &node.depends_on {
                forward_adj
                    .entry(dep.clone())
                    .or_default()
                    .push(node.node_key.clone());
            }
        }

        let mut reset_set: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        reset_set.insert(req.from_node_key.clone());
        queue.push_back(req.from_node_key.clone());

        let enqueue_descendants =
            |parent_key: &str,
             all_nodes: &[NodeRecord],
             reset: &mut HashSet<String>,
             q: &mut VecDeque<String>| {
                let prefix = format!("{parent_key}/");
                for n in all_nodes {
                    if n.node_key.starts_with(&prefix) && reset.insert(n.node_key.clone()) {
                        q.push_back(n.node_key.clone());
                    }
                }
            };

        enqueue_descendants(&req.from_node_key, &source_nodes, &mut reset_set, &mut queue);

        while let Some(cur) = queue.pop_front() {
            if let Some(nexts) = forward_adj.get(&cur) {
                for nxt in nexts {
                    if !ancestors.contains(nxt) && reset_set.insert(nxt.clone()) {
                        queue.push_back(nxt.clone());
                        enqueue_descendants(nxt, &source_nodes, &mut reset_set, &mut queue);
                    }
                }
            }
        }

        // 3. 构造新 Flow 的 inputs（记录血缘元信息与分支标题）
        let mut forked_inputs: serde_json::Value =
            serde_json::from_str(&source_flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        if !forked_inputs.is_object() {
            forked_inputs = serde_json::json!({});
        }
        if let Some(obj) = forked_inputs.as_object_mut() {
            obj.insert(
                "forked_from_flow_id".into(),
                serde_json::json!(req.source_flow_id),
            );
            obj.insert(
                "forked_from_node_key".into(),
                serde_json::json!(req.from_node_key),
            );
            let tag = format!("(时光分叉@{})", req.from_node_key);
            let mut labeled = false;
            for key in ["user_request", "requirement", "bug_report"] {
                if let Some(existing) = obj.get(key).and_then(|v| v.as_str()).map(str::trim) {
                    if !existing.is_empty() {
                        let next_title = if existing.contains("(时光分叉@") {
                            existing.to_string()
                        } else {
                            format!("{existing} {tag}")
                        };
                        obj.insert(key.into(), serde_json::json!(next_title));
                        labeled = true;
                        break;
                    }
                }
            }
            if !labeled {
                obj.insert(
                    "user_request".into(),
                    serde_json::json!(format!("{} {tag}", source_flow.workflow_name)),
                );
            }
        }

        let new_flow_id = req
            .new_flow_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| {
                format!(
                    "{}-tt-{}",
                    Utc::now().format("%Y%m%d"),
                    &uuid::Uuid::new_v4().simple().to_string()[..4]
                )
            });

        self.create_flow(&new_flow_id, &source_flow.workflow_yaml, forked_inputs)?;
        if let Some(pkg_dir) = self.flow_package_root(&req.source_flow_id) {
            let _ = self.attach_flow_package(&new_flow_id, &pkg_dir);
        }

        // 4. 克隆所有节点实例（含动态裂化与热插拔节点），上游保留，分叉点置 ready，下游置 pending
        let mut copied_nodes = Vec::new();
        let mut reset_nodes = Vec::new();
        for mut node in source_nodes {
            self.vault.ensure_sub_dir(&new_flow_id, &node.dir_rel_path)?;
            node.flow_id = new_flow_id.clone();
            node.resume_session_id = None;
            if node.node_key == req.from_node_key {
                node.status = node_status_str(NodeStatus::Ready).to_string();
                node.active_output = None;
                node.last_summary = None;
                node.attempts = 0;
                node.rework_count = 0;
                node.started_at = None;
                node.finished_at = None;
                reset_nodes.push(node.node_key.clone());
            } else if reset_set.contains(&node.node_key) {
                node.status = node_status_str(NodeStatus::Pending).to_string();
                node.active_output = None;
                node.last_summary = None;
                node.attempts = 0;
                node.rework_count = 0;
                node.started_at = None;
                node.finished_at = None;
                reset_nodes.push(node.node_key.clone());
            } else if ancestors.contains(&node.node_key) {
                node.status = node_status_str(NodeStatus::Running).to_string();
                node.active_output = None;
                node.finished_at = None;
                copied_nodes.push(node.node_key.clone());
            } else {
                // 避免把源流正在运行/审批中的并行节点错误标为运行中
                if matches!(
                    parse_node_status(&node.status),
                    NodeStatus::Running
                        | NodeStatus::WaitingForApproval
                        | NodeStatus::Expanding
                        | NodeStatus::Verifying
                ) {
                    node.status = node_status_str(NodeStatus::Interrupted).to_string();
                }
                if !matches!(node.kind.as_str(), "start" | "end") {
                    copied_nodes.push(node.node_key.clone());
                }
            }
            self.store.upsert_node(&node)?;
        }

        // 5. 克隆边，重置由 reset_set 发出的边为未激活状态，保留上游激活态
        for mut edge in source_edges {
            edge.flow_id = new_flow_id.clone();
            if reset_set.contains(&edge.source_key) {
                edge.active = false;
            }
            self.store.upsert_edge(&edge)?;
        }

        // 6. 克隆保留节点的所有金库交付件（版本快照 + 工作副本 + BLAKE3 基线）
        let source_artifacts = self.store.list_artifact_versions(&req.source_flow_id)?;
        let mut latest_ver_by_key: HashMap<String, u32> = HashMap::new();
        for art in &source_artifacts {
            if !reset_set.contains(&art.node_key) {
                let entry = latest_ver_by_key
                    .entry(art.artifact_key.clone())
                    .or_insert(0);
                if art.version > *entry {
                    *entry = art.version;
                }
            }
        }

        let src_truth_dir = self.vault.truth_flow_dir(&req.source_flow_id);
        let src_mirror_dir = self.vault.flow_dir(&req.source_flow_id);
        let mut copied_artifacts = 0usize;
        let mut latest_git_checkpoint: Option<String> = None;

        for art in source_artifacts {
            if reset_set.contains(&art.node_key) {
                continue;
            }
            let payload_name = match art.artifact_type {
                ArtifactType::Markdown => "payload.md",
                ArtifactType::Code => "payload.patch",
                ArtifactType::Data => "payload.data",
                ArtifactType::Binary => "payload.bin",
            };
            let ver_rel_dir = format!(".versions/{}/v{}", art.artifact_key, art.version);
            let ver_payload_rel = format!("{ver_rel_dir}/{payload_name}");
            let bytes = std::fs::read(src_truth_dir.join(&ver_payload_rel))
                .or_else(|_| std::fs::read(src_truth_dir.join(&art.relative_path)))
                .or_else(|_| std::fs::read(src_mirror_dir.join(&art.relative_path)))
                .ok();
            let Some(payload_bytes) = bytes else {
                continue;
            };

            self.vault
                .write_managed_file(&new_flow_id, &ver_payload_rel, &payload_bytes)?;
            let mut cloned_art = art.clone();
            cloned_art.flow_id = new_flow_id.clone();
            let meta_json = serde_json::to_vec_pretty(&cloned_art)
                .map_err(|e| EngineError::Vault(VaultError::Validation(e.to_string())))?;
            self.vault.write_managed_file(
                &new_flow_id,
                &format!("{ver_rel_dir}/meta.json"),
                &meta_json,
            )?;

            if latest_ver_by_key.get(&art.artifact_key) == Some(&art.version) {
                self.vault.write_managed_file(
                    &new_flow_id,
                    &cloned_art.relative_path,
                    &payload_bytes,
                )?;
            }

            if let Some(ref git_ref) = cloned_art.git_checkpoint_ref {
                latest_git_checkpoint = Some(git_ref.clone());
            }
            self.store.insert_artifact_version(&cloned_art)?;
            copied_artifacts += 1;
        }

        // 7. 克隆保留节点的回报记录
        for mut rep in self.store.list_node_reports(&req.source_flow_id)? {
            if !reset_set.contains(&rep.node_key) {
                rep.flow_id = new_flow_id.clone();
                self.store.upsert_node_report(&rep)?;
            }
        }
        // 7b. 克隆保留节点的阻断记录（分叉点及下游重置节点不保留阻断）
        for mut blk in self.store.list_node_blocks(&req.source_flow_id)? {
            if !reset_set.contains(&blk.node_key) {
                blk.flow_id = new_flow_id.clone();
                self.store.upsert_node_block(&blk)?;
            }
        }

        // 8. 若用户在分叉时指定了新 Agent / Runtime / Model / 提示覆写，立即应用到分叉点
        let has_override = req.override_agent.is_some()
            || req.override_runtime.is_some()
            || req.override_model.is_some()
            || req.override_prompt_brief.is_some();
        if has_override {
            self.update_node_overrides(
                &new_flow_id,
                &req.from_node_key,
                NodeOverridePatch {
                    agent_id: req.override_agent.clone(),
                    runtime_id: req.override_runtime.clone(),
                    model_id: req.override_model.clone(),
                    reasoning_effort: None,
                    prompt_brief: req.override_prompt_brief.clone(),
                    skills: None,
                },
            )?;
        }

        // 9. 将分叉流状态置为 paused，高亮待执行分叉点，记录血缘事件并刷新文档
        self.store
            .update_flow_status(&new_flow_id, "paused", Some(&req.from_node_key))?;
        self.vault.append_event_and_refresh(
            &new_flow_id,
            "flow_time_travel_forked",
            "human",
            Some(&req.from_node_key),
            &serde_json::json!({
                "source_flow_id": req.source_flow_id,
                "from_node_key": req.from_node_key,
                "copied_nodes": copied_nodes,
                "reset_nodes": reset_nodes,
                "copied_artifacts": copied_artifacts,
                "git_checkpoint_ref": latest_git_checkpoint,
            }),
        )?;

        let flow = self.store.get_flow(&new_flow_id)?;
        Ok(TimeTravelForkOutcome {
            flow,
            source_flow_id: req.source_flow_id.clone(),
            from_node_key: req.from_node_key.clone(),
            copied_nodes,
            reset_nodes,
            copied_artifacts,
            git_checkpoint_ref: latest_git_checkpoint,
        })
    }

    pub fn workspace_root(&self) -> &PathBuf {
        &self.workspace_root
    }

    pub fn workspace_id(&self) -> &str {
        &self.workspace_id
    }
}

/// 统一解析针对 `target_node_key` 的返工策略 `(max_reworks, escalation_after, escalation_model)`：
/// 1. 优先读取 `source_node_key` 的 `on_failure`；
/// 2. 否则扫描所有通过 `on_failure.rework_to` 或 `error` 边指向 `target_node_key` 的源节点（取最小正数 `max_reworks`）；
/// 3. 否则回退读取 `target_node_key` 自身的 `on_failure`；
/// 4. 均未声明时返回默认 `(5, None, None)`。
pub fn resolve_rework_policy_for_target(
    wf: &WorkflowSpec,
    source_node_key: Option<&str>,
    target_node_key: &str,
) -> (u32, Option<u32>, Option<String>) {
    let tail_id = target_node_key.rsplit('/').next().unwrap_or(target_node_key);
    let matches_target = |candidate: &str| -> bool {
        let c = candidate.trim();
        c == target_node_key || c == tail_id
    };

    if let Some(src_key) = source_node_key {
        if let Some(fail) = find_node_spec(wf, src_key).and_then(|s| s.on_failure.as_ref()) {
            if fail.max_reworks > 0 {
                return (
                    fail.max_reworks,
                    fail.escalation_after,
                    fail.escalation_model.clone(),
                );
            }
        }
    }

    let mut matched_policies: Vec<(u32, Option<u32>, Option<String>)> = Vec::new();
    let error_sources: HashSet<String> = wf
        .edges
        .iter()
        .filter(|e| e.source_output == "error" && matches_target(&e.target))
        .map(|e| e.source.clone())
        .collect();
    for spec in &wf.nodes {
        let Some(fail) = spec.on_failure.as_ref() else {
            continue;
        };
        if fail.max_reworks == 0 {
            continue;
        }
        let by_rework_to = fail
            .rework_to
            .as_deref()
            .is_some_and(matches_target);
        let by_error_edge = error_sources.contains(&spec.id);
        if by_rework_to || by_error_edge {
            matched_policies.push((
                fail.max_reworks,
                fail.escalation_after,
                fail.escalation_model.clone(),
            ));
        }
    }
    if let Some(best) = matched_policies.into_iter().min_by_key(|p| p.0) {
        return best;
    }

    if let Some(fail) = find_node_spec(wf, target_node_key).and_then(|s| s.on_failure.as_ref()) {
        if fail.max_reworks > 0 {
            return (
                fail.max_reworks,
                fail.escalation_after,
                fail.escalation_model.clone(),
            );
        }
    }

    (5, None, None)
}

fn format_check_failure_message(node_key: &str, check: &DeliverableCompleteness) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !check.integrity_ok {
        parts.push(format!(
            "托管文件完整性异常（BLAKE3 校验失败）：{:?}",
            check.tampered_files
        ));
    }
    if !check.missing.is_empty() {
        parts.push(format!(
            "缺少必填交付件：{:?}（请通过 `zf artifact register --name <name> ...` 登记）",
            check.missing
        ));
    }
    if !check.stale_reviews.is_empty() {
        parts.push(format!(
            "以下交付件已更新版本导致旧人工审核交付件失效（stale）：{:?}（请针对最新版本重新调用 `zf_review_request` / `zf review request`）",
            check.stale_reviews
        ));
    }
    if !check.missing_reviews.is_empty() {
        let details: Vec<String> = check
            .review_checks
            .iter()
            .filter(|r| check.missing_reviews.contains(&r.artifact_key))
            .map(|r| {
                r.reason
                    .clone()
                    .unwrap_or_else(|| format!("{} ({})", r.artifact_key, r.status))
            })
            .collect();
        parts.push(format!(
            "人工审核交付件未通过或未提供：{}",
            if details.is_empty() {
                format!("{:?}", check.missing_reviews)
            } else {
                details.join("；")
            }
        ));
    }
    if !check.incomplete_children.is_empty() {
        let child_reasons: Vec<String> = check
            .child_node_checks
            .iter()
            .filter(|c| !c.passed)
            .map(|c| {
                c.reason
                    .clone()
                    .unwrap_or_else(|| format!("{} ({})", c.node_key, c.status))
            })
            .collect();
        parts.push(format!(
            "子工作流仍有未完成子节点：{}",
            if child_reasons.is_empty() {
                format!("{:?}", check.incomplete_children)
            } else {
                child_reasons.join("；")
            }
        ));
    }
    if parts.is_empty() {
        format!("节点 `{node_key}` 完成条件未满足，请运行 `zf node check` 查看详情")
    } else {
        format!("节点 `{node_key}` 检查未通过：{}", parts.join("；"))
    }
}

fn copy_package_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str == ".git" || name_str == "node_modules" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        if from.is_dir() {
            copy_package_dir_recursive(&from, &to)?;
        } else if from.is_file() {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn apply_agent_to_spec(
    spec: &mut NodeSpec,
    agent_id: Option<&str>,
    clear_legacy_runtime: bool,
    clear_legacy_model: bool,
) {
    match spec.kind {
        NodeKind::Workflow => {
            let target_agent = agent_id
                .unwrap_or(DEFAULT_CORE_ORCHESTRATOR_AGENT)
                .to_string();
            if let Some(sub) = spec.workflow.as_mut() {
                if let Some(orch) = sub.orchestrator.as_mut() {
                    orch.agent = target_agent.clone();
                    if clear_legacy_runtime {
                        orch.runtime = None;
                    }
                    if clear_legacy_model {
                        orch.model = None;
                    }
                } else {
                    sub.orchestrator = Some(OrchestratorSpec {
                        agent: target_agent.clone(),
                        ..Default::default()
                    });
                }
            }
            spec.agent = Some(target_agent);
            if clear_legacy_runtime {
                spec.runtime = None;
            }
            if clear_legacy_model {
                spec.model = None;
            }
        }
        NodeKind::Task => {
            spec.agent = agent_id.map(ToString::to_string);
            if clear_legacy_runtime {
                spec.runtime = None;
            }
            if clear_legacy_model {
                spec.model = None;
            }
        }
        NodeKind::Start | NodeKind::End => {}
    }
}

fn node_kind_str(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Start => "start",
        NodeKind::End => "end",
        NodeKind::Task => "task",
        NodeKind::Workflow => "workflow",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_store::HandoffReason;

    #[test]
    fn update_node_overrides_stages_runtime_switch_and_preserves_old_handle() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("host_state.db")).unwrap();
        let engine = WorkflowEngine::new(
            "ws-test",
            "Test Workspace",
            dir.path(),
            dir.path(),
            store.clone(),
        )
        .unwrap();

        let wf_yaml = r#"
schema: zeroflow/v1
id: wf-test-switch
name: Test Switch
version: 1.0.0
nodes:
  - id: start
    name: 开始
    kind: start
    outputs:
      - id: next
        label: 开始
        kind: next
  - id: task_a
    name: Task A
    kind: task
    agent: dev-agent
    runtime: claude-code
    model: sonnet
    outputs:
      - id: next
        label: 下一步
        kind: next
  - id: end
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_port: next
    target: task_a
  - id: e2
    source: task_a
    source_port: next
    target: end
"#;
        let flow_id = "20261227-switch-01";
        engine
            .start_flow(flow_id, wf_yaml, serde_json::json!({}))
            .unwrap();

        // 模拟 task_a 已经在 claude-code 上运行过并留下了 resume_session_id
        let mut node = store.get_node(flow_id, "task_a").unwrap();
        node.runtime_id = Some("claude-code".into());
        node.model_id = Some("sonnet".into());
        node.resume_session_id = Some("claude-sess-001".into());
        store.upsert_node(&node).unwrap();

        // 1. 仅切换 runtime_id（claude-code -> codex）：应保留 claude-code 原句柄并登记 pending_handoff
        let updated = engine
            .update_node_overrides(
                flow_id,
                "task_a",
                NodeOverridePatch {
                    agent_id: Some("dev-agent".into()),
                    runtime_id: Some("codex".into()),
                    model_id: Some("gpt-5.3-codex".into()),
                    reasoning_effort: None,
                    prompt_brief: None,
                    skills: None,
                },
            )
            .unwrap();
        assert_eq!(updated.runtime_id.as_deref(), Some("codex"));
        assert!(
            updated.resume_session_id.is_none(),
            "切换运行时后不得残留旧运行时的 resume_session_id"
        );

        let binding = store
            .get_session_runtime_binding(flow_id, "task_a")
            .unwrap()
            .expect("切换运行时后应写入 session_runtime_bindings");
        assert_eq!(
            binding
                .handles
                .get("claude-code")
                .map(|h| h.vendor_session_id.as_str()),
            Some("claude-sess-001"),
            "仅切换运行时应保留 claude-code 原句柄"
        );
        let pending = binding
            .pending_handoff
            .expect("切换运行时后应登记 pending_handoff");
        assert_eq!(pending.from_runtime, "claude-code");
        assert_eq!(pending.to_runtime, "codex");
        assert_eq!(pending.reason, HandoffReason::NodeConfigChanged);

        // 2. 切换 agent_id：应清空所有句柄并登记 pending_handoff(NodeConfigChanged)
        let updated_agent = engine
            .update_node_overrides(
                flow_id,
                "task_a",
                NodeOverridePatch {
                    agent_id: Some("qa-agent".into()),
                    runtime_id: Some("codex".into()),
                    model_id: Some("gpt-5.3-codex".into()),
                    reasoning_effort: None,
                    prompt_brief: None,
                    skills: None,
                },
            )
            .unwrap();
        assert_eq!(updated_agent.agent_id.as_deref(), Some("qa-agent"));
        assert!(updated_agent.resume_session_id.is_none());

        let binding2 = store
            .get_session_runtime_binding(flow_id, "task_a")
            .unwrap()
            .expect("切换 Agent 后绑定记录仍应存在");
        assert!(
            binding2.handles.is_empty(),
            "切换 Agent 后应清空所有已缓存的厂商句柄"
        );
        let pending2 = binding2
            .pending_handoff
            .expect("切换 Agent 后应登记 pending_handoff");
        assert_eq!(pending2.reason, HandoffReason::NodeConfigChanged);
    }
}

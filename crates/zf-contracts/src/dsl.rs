//! `.zf.yaml`（`schema: zeroflow/v1`）DSL 定义、静态校验与多层配置继承解析。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::agent::AgentManifest;
use crate::expr::validate_expr;
use crate::model::ArtifactType;
use crate::plan::is_valid_slug;
use crate::yaml::{from_yaml_str, to_yaml_string};

#[derive(Debug, Error)]
pub enum DslError {
    #[error("工作流 YAML 解析失败: {0}")]
    Yaml(String),
    #[error("不支持的 schema `{0}`，必须为 `zeroflow/v1`")]
    InvalidSchema(String),
    #[error("ID `{0}` 格式非法")]
    InvalidId(String),
    #[error("节点或 Step ID 重复: `{0}`")]
    DuplicateId(String),
    #[error("节点集合不能为空")]
    EmptyNodes,
    #[error("`{entity}` 依赖不存在的前置 `{dep}`")]
    MissingDependency { entity: String, dep: String },
    #[error("存在依赖环: {0}")]
    CycleDetected(String),
    #[error("交付件 `{name}` 类型为 {artifact_type:?}，仅 `markdown` 类型允许设置 `template`")]
    TemplateNotAllowed {
        name: String,
        artifact_type: ArtifactType,
    },
    #[error("路径 `{0}` 非法（必须为相对路径且不可包含 `..`）")]
    UnsafePath(String),
    #[error("条件表达式 `{expr}` 非法: {reason}")]
    InvalidExpr { expr: String, reason: String },
    #[error("动态节点 `{0}` 必须声明 `plan_source` 与 `item_template`")]
    IncompleteDynamicNode(String),
    #[error("动态节点 `{node}` 的 `plan_source` 格式 `{plan_source}` 非法，应为 `<node_id>.<artifact_name>`")]
    InvalidPlanSource { node: String, plan_source: String },
    #[error("安全红线 violation: {0}")]
    SecurityFloorViolation(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowSpec {
    pub schema: String,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, InputSpec>,
    pub orchestrator: OrchestratorSpec,
    #[serde(default)]
    pub shared: SharedConfig,
    #[serde(default)]
    pub security_floor: SecurityFloor,
    pub nodes: Vec<NodeSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InputSpec {
    #[serde(rename = "type")]
    pub input_type: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub default: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrchestratorSpec {
    pub agent: String,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub extra_prompt: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub cli: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SecurityFloor {
    #[serde(default = "default_true")]
    pub readonly_zeroflow: bool,
    #[serde(default = "default_true")]
    pub disallow_native_subagent: bool,
    #[serde(default = "default_true")]
    pub disallow_native_ask: bool,
    #[serde(default)]
    pub allow_orchestrator_patch: bool,
    #[serde(default = "default_true")]
    pub require_approval_for_patch: bool,
}

impl Default for SecurityFloor {
    fn default() -> Self {
        Self {
            readonly_zeroflow: true,
            disallow_native_subagent: true,
            disallow_native_ask: true,
            allow_orchestrator_patch: false,
            require_approval_for_patch: true,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeMode {
    #[default]
    Standard,
    DynamicDag,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeMode {
    #[default]
    Inherit,
    Isolated,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JoinPolicy {
    #[default]
    AllSuccess,
    FailFast,
    AllowPartialSuccess,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicConstraints {
    #[serde(default = "default_max_nodes")]
    pub max_nodes: u32,
    #[serde(default = "default_max_concurrency")]
    pub max_concurrency: u32,
    #[serde(default = "default_true")]
    pub require_acyclic: bool,
    #[serde(default)]
    pub approve_plan_before_expand: bool,
    #[serde(default)]
    pub allowed_runtimes: Vec<String>,
    #[serde(default)]
    pub allowed_agents: Vec<String>,
}

impl Default for DynamicConstraints {
    fn default() -> Self {
        Self {
            max_nodes: default_max_nodes(),
            max_concurrency: default_max_concurrency(),
            require_acyclic: true,
            approve_plan_before_expand: false,
            allowed_runtimes: Vec::new(),
            allowed_agents: Vec::new(),
        }
    }
}

fn default_max_nodes() -> u32 {
    25
}

fn default_max_concurrency() -> u32 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicItemTemplate {
    #[serde(default)]
    pub worktree: WorktreeMode,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub steps: Vec<StepSpec>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactSpec>,
    #[serde(default)]
    pub review_gate: Option<ReviewGateSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeSpec {
    pub id: String,
    pub order: u32,
    pub name: String,
    #[serde(default)]
    pub mode: NodeMode,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub worktree: WorktreeMode,
    #[serde(default)]
    pub steps: Vec<StepSpec>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactSpec>,
    #[serde(default)]
    pub review_gate: Option<ReviewGateSpec>,
    #[serde(default)]
    pub transitions: Vec<TransitionSpec>,
    #[serde(default)]
    pub on_failure: Option<FailurePolicy>,
    #[serde(default)]
    pub plan_source: Option<String>,
    #[serde(default)]
    pub constraints: Option<DynamicConstraints>,
    #[serde(default)]
    pub join_policy: JoinPolicy,
    #[serde(default)]
    pub item_template: Option<DynamicItemTemplate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StepSpec {
    pub id: String,
    pub order: u32,
    pub name: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub artifacts: Vec<ArtifactSpec>,
    #[serde(default)]
    pub review_gate: Option<ReviewGateSpec>,
    #[serde(default)]
    pub prompt_brief: Option<String>,
    #[serde(default)]
    pub timeout: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub artifact_type: ArtifactType,
    #[serde(default)]
    pub template: Option<String>,
    pub path: String,
    #[serde(default = "default_true")]
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewGateSpec {
    pub artifacts: Vec<String>,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransitionSpec {
    pub when: String,
    pub target: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailurePolicy {
    #[serde(default)]
    pub rework_to: Option<String>,
    #[serde(default = "default_max_reworks")]
    pub max_reworks: u32,
    #[serde(default)]
    pub strategy: Option<String>,
}

fn default_max_reworks() -> u32 {
    3
}

/// 合并后的有效 Step 执行配置。
#[derive(Debug, Clone)]
pub struct EffectiveStepConfig {
    pub runtime: String,
    pub model: Option<String>,
    pub agent: Option<String>,
    pub skills: Vec<String>,
    pub hooks: Vec<String>,
    pub mcp: Vec<String>,
    pub cli: Vec<String>,
}

pub fn parse_workflow_yaml(raw: &str) -> Result<WorkflowSpec, DslError> {
    let wf: WorkflowSpec = from_yaml_str(raw).map_err(|e| DslError::Yaml(e.to_string()))?;
    validate_workflow(&wf)?;
    Ok(wf)
}

pub fn serialize_workflow_yaml(wf: &WorkflowSpec) -> Result<String, DslError> {
    to_yaml_string(wf).map_err(|e| DslError::Yaml(e.to_string()))
}

pub fn validate_workflow(wf: &WorkflowSpec) -> Result<(), DslError> {
    if wf.schema != "zeroflow/v1" {
        return Err(DslError::InvalidSchema(wf.schema.clone()));
    }
    if !is_valid_slug(&wf.id) {
        return Err(DslError::InvalidId(wf.id.clone()));
    }
    if !wf.security_floor.readonly_zeroflow
        || !wf.security_floor.disallow_native_subagent
        || !wf.security_floor.disallow_native_ask
    {
        return Err(DslError::SecurityFloorViolation(
            "readonly_zeroflow、disallow_native_subagent 与 disallow_native_ask 在 v1 中强制为 true"
                .into(),
        ));
    }
    if wf.nodes.is_empty() {
        return Err(DslError::EmptyNodes);
    }

    let mut node_ids = HashSet::new();
    for node in &wf.nodes {
        if !is_valid_slug(&node.id) {
            return Err(DslError::InvalidId(node.id.clone()));
        }
        if !node_ids.insert(node.id.clone()) {
            return Err(DslError::DuplicateId(node.id.clone()));
        }
        validate_node(node)?;
    }

    // 顶层 Node DAG 环检测
    validate_dag(
        "workflow",
        wf.nodes
            .iter()
            .map(|n| (n.id.as_str(), n.depends_on.as_slice())),
    )?;

    // 验证 dynamic_dag 的 plan_source 引用必须存在于已声明的节点及产物中
    let node_map: HashMap<&str, &NodeSpec> = wf.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    for node in &wf.nodes {
        if node.mode == NodeMode::DynamicDag {
            let src = node
                .plan_source
                .as_deref()
                .ok_or_else(|| DslError::IncompleteDynamicNode(node.id.clone()))?;
            let tpl = node
                .item_template
                .as_ref()
                .ok_or_else(|| DslError::IncompleteDynamicNode(node.id.clone()))?;
            let (ref_node, ref_artifact) = src.split_once('.').ok_or_else(|| {
                DslError::InvalidPlanSource {
                    node: node.id.clone(),
                    plan_source: src.to_string(),
                }
            })?;
            let target_node = node_map.get(ref_node).ok_or_else(|| {
                DslError::MissingDependency {
                    entity: node.id.clone(),
                    dep: ref_node.to_string(),
                }
            })?;
            let has_art = target_node
                .artifacts
                .iter()
                .any(|a| a.name == ref_artifact)
                || target_node
                    .steps
                    .iter()
                    .flat_map(|s| s.artifacts.iter())
                    .any(|a| a.name == ref_artifact);
            if !has_art {
                return Err(DslError::InvalidPlanSource {
                    node: node.id.clone(),
                    plan_source: src.to_string(),
                });
            }
            if !tpl.steps.is_empty() {
                validate_steps(&format!("{}.item_template", node.id), &tpl.steps)?;
            }
            for art in &tpl.artifacts {
                validate_artifact(art)?;
            }
        }
    }

    Ok(())
}

fn validate_node(node: &NodeSpec) -> Result<(), DslError> {
    if let Some(expr) = &node.when {
        validate_expr(expr).map_err(|e| DslError::InvalidExpr {
            expr: expr.clone(),
            reason: e.to_string(),
        })?;
    }
    for tr in &node.transitions {
        validate_expr(&tr.when).map_err(|e| DslError::InvalidExpr {
            expr: tr.when.clone(),
            reason: e.to_string(),
        })?;
    }
    for art in &node.artifacts {
        validate_artifact(art)?;
    }
    if !node.steps.is_empty() {
        validate_steps(&node.id, &node.steps)?;
    }
    Ok(())
}

fn validate_steps(scope: &str, steps: &[StepSpec]) -> Result<(), DslError> {
    let mut step_ids = HashSet::new();
    for s in steps {
        if !is_valid_slug(&s.id) {
            return Err(DslError::InvalidId(s.id.clone()));
        }
        if !step_ids.insert(s.id.clone()) {
            return Err(DslError::DuplicateId(format!("{scope}.{}", s.id)));
        }
        if let Some(expr) = &s.when {
            validate_expr(expr).map_err(|e| DslError::InvalidExpr {
                expr: expr.clone(),
                reason: e.to_string(),
            })?;
        }
        for art in &s.artifacts {
            validate_artifact(art)?;
        }
    }
    validate_dag(
        scope,
        steps
            .iter()
            .map(|s| (s.id.as_str(), s.depends_on.as_slice())),
    )
}

fn validate_artifact(art: &ArtifactSpec) -> Result<(), DslError> {
    if art.artifact_type != ArtifactType::Markdown && art.template.is_some() {
        return Err(DslError::TemplateNotAllowed {
            name: art.name.clone(),
            artifact_type: art.artifact_type,
        });
    }
    if let Some(tpl) = &art.template {
        validate_safe_rel_path(tpl)?;
    }
    validate_safe_rel_path(&art.path)?;
    Ok(())
}

pub fn validate_safe_rel_path(raw: &str) -> Result<(), DslError> {
    if raw.trim().is_empty() {
        return Err(DslError::UnsafePath(raw.to_string()));
    }
    let p = Path::new(raw);
    if p.is_absolute() || raw.starts_with('/') || raw.starts_with('\\') || raw.contains(':') {
        return Err(DslError::UnsafePath(raw.to_string()));
    }
    for comp in p.components() {
        if matches!(
            comp,
            std::path::Component::ParentDir | std::path::Component::RootDir | std::path::Component::Prefix(_)
        ) {
            return Err(DslError::UnsafePath(raw.to_string()));
        }
    }
    Ok(())
}

fn validate_dag<'a, I>(scope: &str, items: I) -> Result<(), DslError>
where
    I: IntoIterator<Item = (&'a str, &'a [String])>,
{
    let list: Vec<(&str, &[String])> = items.into_iter().collect();
    let known: HashSet<&str> = list.iter().map(|(id, _)| *id).collect();
    let mut indegree: HashMap<&str, usize> = HashMap::new();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();

    for &(id, deps) in &list {
        indegree.entry(id).or_insert(0);
        adj.entry(id).or_default();
        for dep in deps {
            if !known.contains(dep.as_str()) {
                return Err(DslError::MissingDependency {
                    entity: format!("{scope}.{id}"),
                    dep: dep.clone(),
                });
            }
            if dep == id {
                return Err(DslError::CycleDetected(format!("{scope}.{id}")));
            }
            adj.entry(dep.as_str()).or_default().push(id);
            *indegree.entry(id).or_insert(0) += 1;
        }
    }

    let mut q: VecDeque<&str> = indegree
        .iter()
        .filter_map(|(&k, &deg)| if deg == 0 { Some(k) } else { None })
        .collect();
    let mut visited = 0usize;
    while let Some(u) = q.pop_front() {
        visited += 1;
        if let Some(nexts) = adj.get(u) {
            for &v in nexts {
                let d = indegree.get_mut(v).expect("exists");
                *d -= 1;
                if *d == 0 {
                    q.push_back(v);
                }
            }
        }
    }
    if visited != list.len() {
        return Err(DslError::CycleDetected(scope.to_string()));
    }
    Ok(())
}

/// 按 `Workflow.shared < Node < agent.md < Step` 计算有效配置并保留安全不可削弱集合。
pub fn resolve_effective_step_config(
    wf: &WorkflowSpec,
    node: &NodeSpec,
    step: Option<&StepSpec>,
    agent_manifest: Option<&AgentManifest>,
) -> EffectiveStepConfig {
    let agent = step
        .and_then(|s| s.agent.clone())
        .or_else(|| node.agent.clone());

    let runtime = step
        .and_then(|s| s.runtime.clone())
        .or_else(|| agent_manifest.and_then(|a| a.default_runtime.clone()))
        .or_else(|| node.runtime.clone())
        .or_else(|| wf.shared.runtime.clone())
        .unwrap_or_else(|| "zero".to_string());

    let model = step
        .and_then(|s| s.model.clone())
        .or_else(|| agent_manifest.and_then(|a| a.default_model.clone()))
        .or_else(|| node.model.clone())
        .or_else(|| wf.shared.model.clone());

    let mut skills = Vec::new();
    push_unique(&mut skills, &wf.shared.skills);
    push_unique(&mut skills, &node.skills);
    if let Some(a) = agent_manifest {
        push_unique(&mut skills, &a.skills);
    }
    if let Some(s) = step {
        push_unique(&mut skills, &s.skills);
    }

    let mut hooks = Vec::new();
    // 强制安全 Hook 置顶且不可去除
    push_unique(
        &mut hooks,
        &[
            "protect-zeroflow-dir".to_string(),
            "block-native-subagent-and-ask".to_string(),
            "stop-deliverable-guard".to_string(),
        ],
    );
    push_unique(&mut hooks, &wf.shared.hooks);
    push_unique(&mut hooks, &node.hooks);
    if let Some(a) = agent_manifest {
        push_unique(&mut hooks, &a.hooks);
    }
    if let Some(s) = step {
        push_unique(&mut hooks, &s.hooks);
    }

    let mut mcp = vec!["zeroflow-core".to_string()];
    push_unique(&mut mcp, &wf.shared.mcp);
    push_unique(&mut mcp, &node.mcp);
    if let Some(s) = step {
        push_unique(&mut mcp, &s.mcp);
    }

    let mut cli = vec!["zf".to_string()];
    push_unique(&mut cli, &wf.shared.cli);

    EffectiveStepConfig {
        runtime,
        model,
        agent,
        skills,
        hooks,
        mcp,
        cli,
    }
}

fn push_unique(dest: &mut Vec<String>, items: &[String]) {
    for item in items {
        if !dest.iter().any(|x| x == item) {
            dest.push(item.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_template_on_code_artifact() {
        let yaml = r#"
schema: zeroflow/v1
id: bad-tpl
name: Bad
version: 1.0.0
orchestrator:
  agent: zf.builtin/orchestrator
nodes:
  - id: impl
    order: 1
    name: 实现
    artifacts:
      - name: patch
        type: code
        template: templates/bad.md
        path: impl/changes.patch
"#;
        assert!(matches!(
            parse_workflow_yaml(yaml),
            Err(DslError::TemplateNotAllowed { .. })
        ));
    }

    #[test]
    fn reject_unsafe_artifact_path() {
        let yaml = r#"
schema: zeroflow/v1
id: bad-path
name: Bad
version: 1.0.0
orchestrator:
  agent: zf.builtin/orchestrator
nodes:
  - id: impl
    order: 1
    name: 实现
    artifacts:
      - name: doc
        type: markdown
        path: ../../etc/passwd
"#;
        assert!(matches!(
            parse_workflow_yaml(yaml),
            Err(DslError::UnsafePath(_))
        ));
    }

    #[test]
    fn reject_cyclic_nodes() {
        let yaml = r#"
schema: zeroflow/v1
id: cycle-wf
name: Cycle
version: 1.0.0
orchestrator:
  agent: zf.builtin/orchestrator
nodes:
  - id: a
    order: 1
    name: A
    depends_on: [b]
  - id: b
    order: 2
    name: B
    depends_on: [a]
"#;
        assert!(matches!(
            parse_workflow_yaml(yaml),
            Err(DslError::CycleDetected(_))
        ));
    }
}

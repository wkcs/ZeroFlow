//! `.zf.yaml`（`schema: zeroflow/v1`）DSL 定义、静态校验与多层配置继承解析。
//! 采用纯粹的「工作流 / 节点」递归嵌套模型：无 Step 概念，支持普通节点（`task`）与工作流节点（`workflow`），
//! 二者均支持 `dynamic: true` 裂化，单输入端口、多输出端口（仅常规流转 `next` 与异常回退 `error` 两类），
//! 且每个工作流及子工作流均包含由编排 Agent 管控的 `start` 与 `end` 节点。

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::agent::{
    AgentHookConfig, AgentHookKind, AgentManifest, CapabilityProfile, IsolationMode,
    ResolvedCapabilityProfile, RoleContractSpec, ToolsPolicy,
};
use crate::verifier::VerifierSpec;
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
    #[error("节点 ID 重复: `{0}`")]
    DuplicateId(String),
    #[error("节点集合不能为空")]
    EmptyNodes,
    #[error("`{entity}` 依赖或引用不存在的节点 `{dep}`")]
    MissingDependency { entity: String, dep: String },
    #[error("存在依赖环: {0}")]
    CycleDetected(String),
    #[error("交付件 `{name}` 类型为 {artifact_type:?}，仅 `markdown` 或 `data` 类型允许设置 `template`")]
    TemplateNotAllowed {
        name: String,
        artifact_type: ArtifactType,
    },
    #[error("路径 `{0}` 非法（必须为相对路径且不可包含 `..`）")]
    UnsafePath(String),
    #[error("条件表达式 `{expr}` 非法: {reason}")]
    InvalidExpr { expr: String, reason: String },
    #[error("工作流结构错误（{scope}）: {reason}")]
    InvalidWorkflowStructure { scope: String, reason: String },
    #[error("动态节点 `{node}` 的 `plan_source` 格式 `{plan_source}` 非法，应为 `<node_id>.<artifact_name>`")]
    InvalidPlanSource { node: String, plan_source: String },
    #[error("安全红线 violation: {0}")]
    SecurityFloorViolation(String),
}

/// ZeroFlow Core 内置的 3 个基础 Agent 标识。
pub const DEFAULT_CORE_ORCHESTRATOR_AGENT: &str = "zf.core/orchestrator";
pub const DEFAULT_CORE_WORKER_AGENT: &str = "zf.core/worker";
pub const DEFAULT_CORE_STUDIO_COPILOT_AGENT: &str = "zf.core/studio-copilot";

/// ZeroFlow Core 唯一内置的极简 UI 交互 MCP ID。
pub const CORE_UI_MCP_ID: &str = crate::namespace::CORE_UI_MCP_ID;
/// ZeroFlow Core 内置的动态插件受控工具聚合 MCP ID。
pub const CORE_PLUGINS_MCP_ID: &str = crate::namespace::CORE_PLUGINS_MCP_ID;

/// ZeroFlow Core 全员默认自动启用的核心 Skill（不可移除）。
pub const MANDATORY_CORE_SKILLS: &[&str] = &["zf-core"];
/// ZeroFlow Core 编排角色默认自动启用的核心 Skill（不可移除）。
pub const MANDATORY_ORCHESTRATOR_SKILLS: &[&str] = &["zf-orchestrator"];

/// 非工作流模式「普通对话」会话的哨兵工作流 ID。
///
/// 普通对话不实例化任何节点，也不注入 Agent / Skill / Hook / MCP，
/// 仅复用 `flows` 行承载对话记录、会话标题与运行时绑定；
/// 该哨兵 ID 同时用于前端区分会话类型，禁止被当作真实工作流资产解析或派发。
pub const PLAIN_CHAT_WORKFLOW_ID: &str = "zeroflow:plain-chat";
/// 普通对话会话在工作流记录中展示的默认名称。
pub const PLAIN_CHAT_WORKFLOW_NAME: &str = "普通对话";
/// 普通对话会话占位用最小合法 `zeroflow/v1` 工作流：仅含 start → end，不含任何任务节点。
///
/// 该 YAML 只为兼容会读取 `workflow_yaml` 的通用代码路径（标题总结、详情渲染等），
/// 永远不会被引擎实例化为节点，也不会被派发执行。
pub const PLAIN_CHAT_WORKFLOW_YAML: &str = "schema: zeroflow/v1\nid: zeroflow:plain-chat\nname: 普通对话\nversion: 0.0.1\ndescription: 非工作流模式的纯原生运行时对话\nnodes:\n  - id: start\n    name: 开始\n    kind: start\n  - id: end\n    name: 结束\n    kind: end\nedges:\n  - id: start:next->end\n    source: start\n    target: end\n";

/// 判断给定工作流 ID 是否为「普通对话」哨兵。
pub fn is_plain_chat_workflow_id(workflow_id: &str) -> bool {
    workflow_id.trim() == PLAIN_CHAT_WORKFLOW_ID
}

fn default_orchestrator_agent() -> String {
    DEFAULT_CORE_ORCHESTRATOR_AGENT.to_string()
}

fn default_max_auto_retries() -> u32 {
    0
}

fn default_retry_backoff_secs() -> u64 {
    10
}

fn default_notify_on_blocker() -> bool {
    true
}

/// 长时运行介入档位（v4.0）：严控 / 标准 / 无人值守过夜。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyProfile {
    /// 严控模式：高风险变更与门禁强暂停，关闭自动模型降级
    Strict,
    /// 标准模式（默认）：遵循工作流门禁并开启受控容错
    #[default]
    Standard,
    /// 无人值守过夜模式：最大化自动退避重试与备用模型自愈，遇阻外部异步告警并安全冻结现场
    UnattendedOvernight,
}

/// 容错自愈策略（v4.0）：退避重试、备用模型链与阻塞告警。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResiliencePolicy {
    #[serde(default = "default_max_auto_retries")]
    pub max_auto_retries: u32,
    #[serde(default = "default_retry_backoff_secs")]
    pub retry_backoff_secs: u64,
    #[serde(default)]
    pub fallback_chain: Vec<String>,
    #[serde(default = "default_notify_on_blocker")]
    pub notify_on_blocker: bool,
}

impl Default for ResiliencePolicy {
    fn default() -> Self {
        Self {
            max_auto_retries: default_max_auto_retries(),
            retry_backoff_secs: default_retry_backoff_secs(),
            fallback_chain: Vec::new(),
            notify_on_blocker: default_notify_on_blocker(),
        }
    }
}

/// 工作流声明式会话提醒的触发时机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReminderTrigger {
    /// 启动与恢复（startup / compact / clear / resume）均注入
    #[default]
    Always,
    /// 仅上下文压缩 / 清空 / 跨会话恢复时注入
    RecoveryOnly,
}

/// 工作流级声明式会话提醒（由 `SessionStart` Hook 通用过滤并渲染）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionReminderSpec {
    #[serde(default)]
    pub title: Option<String>,
    pub content: String,
    #[serde(default)]
    pub when: ReminderTrigger,
    /// 空表示全角色；非空时仅允许 `"executor"` / `"orchestrator"`
    #[serde(default)]
    pub roles: Vec<String>,
    /// 空表示全节点；非空时匹配精确 `node_key` 或末段 `node_id`
    #[serde(default)]
    pub nodes: Vec<String>,
}

/// 会话提醒的角色过滤键（与 `RunRole` 对齐的简化二分：非编排即执行）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReminderRole {
    Executor,
    Orchestrator,
}

impl SessionReminderSpec {
    /// 判断本条提醒是否应在当前会话注入（系统提示词首轮注入与 SessionStart Hook 共用同一规则）。
    ///
    /// - `when: recovery_only` 的提醒仅在 `is_recovery` 时注入；
    /// - `roles` 非空时要求包含当前角色（`executor` / `orchestrator`，忽略大小写）；
    /// - `nodes` 非空时要求 `node_key` 存在且精确匹配或末段 `node_id` 匹配；
    ///   顶层编排哨兵 `_orchestrator` 与空值不匹配任何节点限定提醒。
    pub fn applies(&self, role: ReminderRole, node_key: Option<&str>, is_recovery: bool) -> bool {
        if self.when == ReminderTrigger::RecoveryOnly && !is_recovery {
            return false;
        }
        let role_key = match role {
            ReminderRole::Executor => "executor",
            ReminderRole::Orchestrator => "orchestrator",
        };
        if !self.roles.is_empty()
            && !self
                .roles
                .iter()
                .any(|r| r.trim().eq_ignore_ascii_case(role_key))
        {
            return false;
        }
        if !self.nodes.is_empty() {
            let Some(actual) = node_key
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "_orchestrator")
            else {
                return false;
            };
            let tail = actual.rsplit('/').next().unwrap_or(actual);
            if !self.nodes.iter().any(|n| {
                let clean = n.trim();
                !clean.is_empty() && (clean == actual || clean == tail)
            }) {
                return false;
            }
        }
        true
    }

    /// 返回提醒标题（缺省回退为通用标题）。
    pub fn title_or_default(&self) -> &str {
        self.title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("工作流纪律提醒")
    }
}

/// 工作流/子工作流可声明的三档编排模式（v7.0）。
/// 未显式声明时默认回退 `Autonomous`，确保所有历史工作流 100% 向后兼容。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrchestrationMode {
    /// 常规边由 Rust 确定性内核自动推进，仅在异常/刹车信号/用户插话时唤醒编排。
    Deterministic,
    /// 常规边（`gate: auto`）自动推进，在显式 `gate: orchestrator` 或 Wave 波次屏障处唤醒编排。
    Supervised,
    /// 全程由编排 Agent 主导调度（历史默认行为）。
    #[default]
    Autonomous,
}

impl OrchestrationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deterministic => "deterministic",
            Self::Supervised => "supervised",
            Self::Autonomous => "autonomous",
        }
    }
}

/// 节点完成后是否显式唤醒上级编排 LLM（仅在 `Supervised` 模式下生效）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeGate {
    #[default]
    Auto,
    Orchestrator,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowSpec {
    pub schema: String,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    /// 顶层工作流三档编排模式（未显式声明时按 `Autonomous` 兼容历史流）。
    #[serde(default)]
    pub orchestration_mode: Option<OrchestrationMode>,
    #[serde(default)]
    pub inputs: BTreeMap<String, InputSpec>,
    #[serde(default)]
    pub orchestrator: OrchestratorSpec,
    #[serde(default)]
    pub shared: SharedConfig,
    #[serde(default)]
    pub security_floor: SecurityFloor,
    #[serde(default)]
    pub session_reminders: Vec<SessionReminderSpec>,
    #[serde(default)]
    pub autonomy_profile: AutonomyProfile,
    #[serde(default)]
    pub resilience: ResiliencePolicy,
    pub nodes: Vec<NodeSpec>,
    #[serde(default)]
    pub edges: Vec<EdgeSpec>,
}

impl WorkflowSpec {
    /// 返回生效的顶层编排模式（未显式声明时回退 `Autonomous` 保持向后兼容）。
    pub fn effective_orchestration_mode(&self) -> OrchestrationMode {
        self.orchestration_mode.unwrap_or(OrchestrationMode::Autonomous)
    }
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
    #[serde(default = "default_orchestrator_agent")]
    pub agent: String,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub extra_prompt: Option<String>,
    /// 是否允许编排在围栏保护下执行受控活图修改（可与 `security_floor.allow_orchestrator_patch` 取并集）。
    #[serde(default)]
    pub allow_live_patch: bool,
}

impl Default for OrchestratorSpec {
    fn default() -> Self {
        Self {
            agent: default_orchestrator_agent(),
            runtime: None,
            model: None,
            reasoning_effort: None,
            extra_prompt: None,
            allow_live_patch: false,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub custom_hooks: Vec<AgentHookConfig>,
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
    /// 是否禁用 Runtime 原生子代理工具（v7.0 起默认开启，防止幽灵子代理脱离状态机）。
    #[serde(default = "default_true")]
    pub disallow_native_subagent: bool,
    #[serde(default = "default_true")]
    pub disallow_native_ask: bool,
    #[serde(default)]
    pub allow_orchestrator_patch: bool,
    #[serde(default = "default_true")]
    pub require_approval_for_patch: bool,
    /// 是否启用敏感凭证文件（`.env`、私钥等）读取保护，默认开启
    #[serde(default = "default_true")]
    pub protect_secrets: bool,
    /// 工作流级声明式禁止写入的相对路径前缀列表（由 PreToolUse Hook 通用拦截）
    #[serde(default)]
    pub forbidden_write_paths: Vec<String>,
}

impl Default for SecurityFloor {
    fn default() -> Self {
        Self {
            readonly_zeroflow: true,
            disallow_native_subagent: true,
            disallow_native_ask: true,
            allow_orchestrator_patch: false,
            require_approval_for_patch: true,
            protect_secrets: true,
            forbidden_write_paths: Vec::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_output_next() -> String {
    "next".to_string()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Start,
    End,
    #[default]
    Task,
    Workflow,
}

/// 节点输出端口类型（仅保留常规流转 `next` 与异常回退 `error` 两类；
/// 为向后兼容历史 `.zf.yaml`，反序列化时自动将旧 `branch` / `end` 归并为 `Next`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputKind {
    #[default]
    #[serde(alias = "branch", alias = "end")]
    Next,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputPortSpec {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: OutputKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EdgeSpec {
    pub id: String,
    pub source: String,
    #[serde(default = "default_output_next")]
    pub source_output: String,
    pub target: String,
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SubWorkflowSpec {
    /// 子工作流节点专属编排 Agent（缺省使用 `builtins/agents/sub-orchestrator.md`）
    #[serde(default)]
    pub orchestrator: Option<OrchestratorSpec>,
    /// 子工作流级可选编排模式覆写（缺省继承父级）。
    #[serde(default)]
    pub orchestration_mode: Option<OrchestrationMode>,
    pub nodes: Vec<NodeSpec>,
    #[serde(default)]
    pub edges: Vec<EdgeSpec>,
}

impl SubWorkflowSpec {
    /// 返回生效的子工作流编排模式（未声明时继承父级）。
    pub fn effective_orchestration_mode(&self, parent: OrchestrationMode) -> OrchestrationMode {
        self.orchestration_mode.unwrap_or(parent)
    }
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

/// 显式消费上游交付件的注入粒度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConsumeInjectMode {
    #[default]
    Handoff,
    Summary,
    Section,
    Full,
}

/// 节点显式消费上游交付件契约（缺省自动注入直接前置节点的 Handoff 与索引）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactConsumeSpec {
    /// 上游交付件引用（如 `<node>.<artifact>` 或 `<node>.*`）
    pub from: String,
    #[serde(default)]
    pub inject: ConsumeInjectMode,
    #[serde(default)]
    pub section: Option<String>,
    #[serde(default)]
    pub optional: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeSpec {
    pub id: String,
    #[serde(default)]
    pub order: u32,
    pub name: String,
    #[serde(default)]
    pub kind: NodeKind,
    #[serde(default)]
    pub dynamic: bool,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub outputs: Vec<OutputPortSpec>,
    #[serde(default)]
    pub workflow: Option<SubWorkflowSpec>,
    #[serde(default)]
    pub when: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub custom_hooks: Vec<AgentHookConfig>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub cli: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub worktree: WorktreeMode,
    #[serde(default)]
    pub artifacts: Vec<ArtifactSpec>,
    #[serde(default)]
    pub consumes: Vec<ArtifactConsumeSpec>,
    #[serde(default, alias = "human_review")]
    pub review_gate: Option<ReviewGateSpec>,
    #[serde(default)]
    pub on_failure: Option<FailurePolicy>,
    #[serde(default)]
    pub plan_source: Option<String>,
    #[serde(default)]
    pub constraints: Option<DynamicConstraints>,
    #[serde(default)]
    pub join_policy: JoinPolicy,
    #[serde(default)]
    pub prompt_brief: Option<String>,
    /// 节点级可选正交能力矩阵覆写（`shell_mode` / `write_scope` / `write_paths` / `read_budget` / `isolation`）。
    #[serde(default)]
    pub capabilities: Option<CapabilityProfile>,
    /// 节点级可选环境隔离模式快捷覆写。
    #[serde(default)]
    pub isolation: Option<IsolationMode>,
    /// 节点级可选角色契约声明（唯一职责 + 显式禁区）。
    #[serde(default)]
    pub role_contract: Option<RoleContractSpec>,
    /// 节点级 L1/L2 可选验证门禁列表（默认为空，不强制提前绑定）。
    #[serde(default)]
    pub verify: Vec<VerifierSpec>,
    /// 节点完成闸门策略（`auto` 自动推进 / `orchestrator` 唤醒编排过目）。
    #[serde(default)]
    pub gate: NodeGate,
    /// 可选插件自定义工作流节点类型（必须以 `plugin:` 开头，例如 `plugin:jira-sync`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_node_type: Option<String>,
    /// 可选插件自定义工作流节点静态入参（JSON 值，运行时与上下文合并传入插件）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_node_input: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactSpec {
    pub name: String,
    #[serde(rename = "type")]
    pub artifact_type: ArtifactType,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub template: Option<String>,
    pub path: String,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub review_required: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReviewGateSpec {
    #[serde(default)]
    pub artifacts: Vec<String>,
    #[serde(default = "default_true")]
    pub required: bool,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub checklist: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FailurePolicy {
    #[serde(default)]
    pub rework_to: Option<String>,
    #[serde(default = "default_max_reworks")]
    pub max_reworks: u32,
    #[serde(default)]
    pub strategy: Option<String>,
    /// 达到该返工轮次后自动切换全新会话上下文并注入「质疑架构/第一性原理排查」升级提示
    #[serde(default)]
    pub escalation_after: Option<u32>,
    /// 可选升级模型名（触发升级轮次时优先切换）
    #[serde(default)]
    pub escalation_model: Option<String>,
}

fn default_max_reworks() -> u32 {
    3
}

/// 工作空间级合并层配置。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceMergeLayer {
    pub default_runtime: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<String>,
    pub cli: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// 运行时级默认配置层（来自用户扫描与选择的 Runtime 配置）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RuntimeDefaultsLayer {
    pub runtime_id: String,
    pub binary_path: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
}

/// 富结构化 Agent 配置层（可来自数据库或 agent.md）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AgentConfigLayer {
    pub id: String,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<String>,
    pub custom_hooks: Vec<AgentHookConfig>,
    pub cli: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub tools_policy: ToolsPolicy,
    pub system_prompt: Option<String>,
    #[serde(default)]
    pub capabilities: Option<CapabilityProfile>,
    #[serde(default)]
    pub role_contract: Option<RoleContractSpec>,
}

impl From<&AgentManifest> for AgentConfigLayer {
    fn from(m: &AgentManifest) -> Self {
        Self {
            id: m.id.clone(),
            runtime_id: m.default_runtime.clone(),
            model_id: m.default_model.clone(),
            reasoning_effort: m.default_reasoning_effort.clone(),
            skills: m.skills.clone(),
            mcps: m.mcp.clone(),
            hooks: m.hooks.clone(),
            custom_hooks: m.custom_hooks.clone(),
            cli: m.cli.clone(),
            env: m.env.clone(),
            tools_policy: m.tools_policy.clone(),
            system_prompt: None,
            capabilities: m.capabilities.clone(),
            role_contract: m.role_contract.clone(),
        }
    }
}

/// 合并后的有效节点执行配置。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EffectiveNodeConfig {
    pub runtime: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub agent: Option<String>,
    pub skills: Vec<String>,
    pub hooks: Vec<String>,
    pub custom_hooks: Vec<AgentHookConfig>,
    pub mcp: Vec<String>,
    pub cli: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub disallowed_tools: Vec<String>,
    pub tools_policy: ToolsPolicy,
    #[serde(default)]
    pub capabilities: ResolvedCapabilityProfile,
    #[serde(default)]
    pub role_contract: Option<RoleContractSpec>,
    pub binary_path: Option<String>,
    pub extra_args: Vec<String>,
    pub system_prompt_override: Option<String>,
}

pub type EffectiveStepConfig = EffectiveNodeConfig;

pub fn default_outputs_for_kind(kind: NodeKind) -> Vec<OutputPortSpec> {
    match kind {
        NodeKind::Start => vec![OutputPortSpec {
            id: "next".into(),
            label: "开始".into(),
            kind: OutputKind::Next,
        }],
        NodeKind::End => Vec::new(),
        NodeKind::Task | NodeKind::Workflow => vec![
            OutputPortSpec {
                id: "next".into(),
                label: "下一步".into(),
                kind: OutputKind::Next,
            },
            OutputPortSpec {
                id: "error".into(),
                label: "出错".into(),
                kind: OutputKind::Error,
            },
        ],
    }
}

pub fn make_control_node(kind: NodeKind, order: u32) -> NodeSpec {
    let (id, name) = match kind {
        NodeKind::Start => ("start", "开始"),
        NodeKind::End => ("end", "结束"),
        _ => ("node", "节点"),
    };
    NodeSpec {
        id: id.into(),
        order,
        name: name.into(),
        kind,
        dynamic: false,
        depends_on: Vec::new(),
        outputs: default_outputs_for_kind(kind),
        workflow: None,
        when: None,
        agent: None,
        runtime: None,
        model: None,
        reasoning_effort: None,
        skills: Vec::new(),
        hooks: Vec::new(),
        custom_hooks: Vec::new(),
        mcp: Vec::new(),
        cli: Vec::new(),
        env: BTreeMap::new(),
        worktree: WorktreeMode::Inherit,
        artifacts: Vec::new(),
        consumes: Vec::new(),
        review_gate: None,
        on_failure: None,
        plan_source: None,
        constraints: None,
        join_policy: JoinPolicy::AllSuccess,
        prompt_brief: None,
        capabilities: None,
        isolation: None,
        role_contract: None,
        verify: Vec::new(),
        gate: NodeGate::Auto,
        plugin_node_type: None,
        plugin_node_input: None,
    }
}

pub fn parse_workflow_yaml(raw: &str) -> Result<WorkflowSpec, DslError> {
    let mut wf: WorkflowSpec = from_yaml_str(raw).map_err(|e| DslError::Yaml(e.to_string()))?;
    normalize_graph(&mut wf.nodes, &mut wf.edges);
    validate_workflow(&wf)?;
    Ok(wf)
}

pub fn serialize_workflow_yaml(wf: &WorkflowSpec) -> Result<String, DslError> {
    to_yaml_string(wf).map_err(|e| DslError::Yaml(e.to_string()))
}

/// 递归规范化每个工作流图层：
/// 1. 为未显式声明端口的节点填充默认单输入多输出端口；
/// 2. 将遗留 `depends_on` / `on_failure.rework_to` 转为显式 `EdgeSpec`；
/// 3. 自动补齐由编排 Agent 管控的 `start` 与 `end` 节点及入口/出口连线；
/// 4. 从非 Error 边反写每个节点的 `depends_on`。
pub fn normalize_graph(nodes: &mut Vec<NodeSpec>, edges: &mut Vec<EdgeSpec>) {
    if nodes.is_empty() {
        return;
    }

    for n in nodes.iter_mut() {
        if n.id == "start" && n.kind == NodeKind::Task {
            n.kind = NodeKind::Start;
        } else if n.id == "end" && n.kind == NodeKind::Task {
            n.kind = NodeKind::End;
        }
        if n.outputs.is_empty() {
            n.outputs = default_outputs_for_kind(n.kind);
        } else if n.kind == NodeKind::End {
            n.outputs.clear();
        }
        // 双向同步 `human_review` / `review_gate` 与交付件的 `review_required`
        if let Some(gate) = n.review_gate.as_mut() {
            if gate.required {
                if gate.artifacts.is_empty() {
                    let req_names: Vec<String> = n
                        .artifacts
                        .iter()
                        .filter(|a| a.required)
                        .map(|a| a.name.clone())
                        .collect();
                    for art in &mut n.artifacts {
                        if art.required {
                            art.review_required = true;
                        }
                    }
                    gate.artifacts = req_names;
                } else {
                    for art in &mut n.artifacts {
                        if gate.artifacts.iter().any(|g| g == &art.name) {
                            art.review_required = true;
                        }
                    }
                }
            }
        } else {
            let reviewed_arts: Vec<String> = n
                .artifacts
                .iter()
                .filter(|a| a.review_required)
                .map(|a| a.name.clone())
                .collect();
            if !reviewed_arts.is_empty() {
                n.review_gate = Some(ReviewGateSpec {
                    artifacts: reviewed_arts,
                    required: true,
                    title: None,
                    checklist: Vec::new(),
                });
            }
        }
        if let Some(sub) = n.workflow.as_mut() {
            normalize_graph(&mut sub.nodes, &mut sub.edges);
        }
    }

    // 遗留 `depends_on` 转为 next 边（当显式边未覆盖时）
    if edges.is_empty() {
        for n in nodes.iter() {
            for dep in &n.depends_on {
                if dep != &n.id {
                    edges.push(EdgeSpec {
                        id: format!("{dep}:next->{}", n.id),
                        source: dep.clone(),
                        source_output: "next".into(),
                        target: n.id.clone(),
                        label: Some("下一步".into()),
                    });
                }
            }
            if let Some(fail) = &n.on_failure {
                if let Some(rework_to) = &fail.rework_to {
                    edges.push(EdgeSpec {
                        id: format!("{}:error->{}", n.id, rework_to),
                        source: n.id.clone(),
                        source_output: "error".into(),
                        target: rework_to.clone(),
                        label: Some("出错".into()),
                    });
                }
            }
        }
    }

    // 确保存在唯一 Start 节点
    let start_id = if let Some(s) = nodes.iter().find(|n| n.kind == NodeKind::Start) {
        s.id.clone()
    } else {
        let s = make_control_node(NodeKind::Start, 0);
        let sid = s.id.clone();
        nodes.insert(0, s);
        sid
    };

    // 确保存在唯一 End 节点
    let max_order = nodes.iter().map(|n| n.order).max().unwrap_or(0);
    let end_id = if let Some(e) = nodes.iter().find(|n| n.kind == NodeKind::End) {
        e.id.clone()
    } else {
        let e = make_control_node(NodeKind::End, max_order + 1);
        let eid = e.id.clone();
        nodes.push(e);
        eid
    };

    // 收集节点输出类型表
    let output_kind_map: HashMap<(&str, &str), OutputKind> = nodes
        .iter()
        .flat_map(|n| {
            n.outputs
                .iter()
                .map(move |o| ((n.id.as_str(), o.id.as_str()), o.kind))
        })
        .collect();

    let is_error_edge = |e: &EdgeSpec| -> bool {
        output_kind_map
            .get(&(e.source.as_str(), e.source_output.as_str()))
            .is_some_and(|k| *k == OutputKind::Error)
            || e.source_output == "error"
    };

    // 若 start 没有任何连出边，连接 start -> 所有无非Error入边的普通/工作流节点
    if !edges.iter().any(|e| e.source == start_id) {
        let non_ctrl_targets: HashSet<String> = edges
            .iter()
            .filter(|e| !is_error_edge(e) && e.source != start_id)
            .map(|e| e.target.clone())
            .collect();
        let entry_ids: Vec<String> = nodes
            .iter()
            .filter(|n| n.kind != NodeKind::Start && n.kind != NodeKind::End && !non_ctrl_targets.contains(&n.id))
            .map(|n| n.id.clone())
            .collect();
        if entry_ids.is_empty() {
            edges.push(EdgeSpec {
                id: format!("{start_id}:next->{end_id}"),
                source: start_id.clone(),
                source_output: "next".into(),
                target: end_id.clone(),
                label: Some("开始".into()),
            });
        } else {
            for eid in entry_ids {
                edges.push(EdgeSpec {
                    id: format!("{start_id}:next->{eid}"),
                    source: start_id.clone(),
                    source_output: "next".into(),
                    target: eid,
                    label: Some("开始".into()),
                });
            }
        }
    }

    // 若没有任何边指向 end，将所有没有非Error出边的叶子节点连接到 end
    if !edges.iter().any(|e| e.target == end_id) {
        let non_ctrl_sources: HashSet<String> = edges
            .iter()
            .filter(|e| !is_error_edge(e) && e.target != end_id)
            .map(|e| e.source.clone())
            .collect();
        let leaf_ids: Vec<String> = nodes
            .iter()
            .filter(|n| n.kind != NodeKind::Start && n.kind != NodeKind::End && !non_ctrl_sources.contains(&n.id))
            .map(|n| n.id.clone())
            .collect();
        for lid in leaf_ids {
            edges.push(EdgeSpec {
                id: format!("{lid}:next->{end_id}"),
                source: lid,
                source_output: "next".into(),
                target: end_id.clone(),
                label: Some("下一步".into()),
            });
        }
    }

    // 反写节点 depends_on（仅记录非 Error 边前置）
    let mut deps_by_target: HashMap<String, Vec<String>> = HashMap::new();
    for e in edges.iter() {
        let err_edge = nodes
            .iter()
            .find(|n| n.id == e.source)
            .and_then(|n| n.outputs.iter().find(|o| o.id == e.source_output))
            .is_some_and(|o| o.kind == OutputKind::Error)
            || e.source_output == "error";
        if !err_edge {
            let list = deps_by_target.entry(e.target.clone()).or_default();
            if !list.contains(&e.source) {
                list.push(e.source.clone());
            }
        }
    }
    for n in nodes.iter_mut() {
        n.depends_on = deps_by_target.remove(&n.id).unwrap_or_default();
    }
}

pub fn validate_workflow(wf: &WorkflowSpec) -> Result<(), DslError> {
    if wf.schema != "zeroflow/v1" {
        return Err(DslError::InvalidSchema(wf.schema.clone()));
    }
    if !crate::namespace::is_valid_namespaced_id(&wf.id) {
        return Err(DslError::InvalidId(wf.id.clone()));
    }
    if !wf.security_floor.readonly_zeroflow || !wf.security_floor.disallow_native_ask {
        return Err(DslError::SecurityFloorViolation(
            "readonly_zeroflow 与 disallow_native_ask 在 v1 中强制为 true".into(),
        ));
    }
    for forbidden in &wf.security_floor.forbidden_write_paths {
        validate_forbidden_write_path(forbidden)?;
    }
    validate_session_reminders(&wf.session_reminders)?;
    validate_custom_hooks("workflow.shared", &wf.shared.custom_hooks)?;

    validate_graph("workflow", &wf.nodes, &wf.edges)?;
    validate_plan_sources_recursive(wf, &wf.nodes)
}

fn validate_graph(scope: &str, nodes: &[NodeSpec], edges: &[EdgeSpec]) -> Result<(), DslError> {
    if nodes.is_empty() {
        return Err(DslError::EmptyNodes);
    }

    let mut node_ids = HashSet::new();
    let mut start_count = 0usize;
    let mut end_count = 0usize;

    for node in nodes {
        if !is_valid_slug(&node.id) {
            return Err(DslError::InvalidId(node.id.clone()));
        }
        if !node_ids.insert(node.id.as_str()) {
            return Err(DslError::DuplicateId(format!("{scope}.{}", node.id)));
        }
        match node.kind {
            NodeKind::Start => start_count += 1,
            NodeKind::End => end_count += 1,
            NodeKind::Task => {}
            NodeKind::Workflow => {
                let sub = node.workflow.as_ref().ok_or_else(|| {
                    DslError::InvalidWorkflowStructure {
                        scope: format!("{scope}.{}", node.id),
                        reason: "workflow 节点必须包含内部子工作流定义".into(),
                    }
                })?;
                validate_graph(&format!("{scope}.{}", node.id), &sub.nodes, &sub.edges)?;
            }
        }
        validate_node(node)?;
    }

    if start_count != 1 || end_count != 1 {
        return Err(DslError::InvalidWorkflowStructure {
            scope: scope.to_string(),
            reason: format!(
                "每个工作流必须恰好包含 1 个 start 节点与 1 个 end 节点（当前 start={start_count}, end={end_count}）"
            ),
        });
    }

    let node_map: HashMap<&str, &NodeSpec> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut non_error_deps: HashMap<&str, Vec<String>> =
        nodes.iter().map(|n| (n.id.as_str(), Vec::new())).collect();

    for edge in edges {
        let src = node_map.get(edge.source.as_str()).ok_or_else(|| {
            DslError::MissingDependency {
                entity: format!("{scope}:edge:{}", edge.id),
                dep: edge.source.clone(),
            }
        })?;
        let tgt = node_map.get(edge.target.as_str()).ok_or_else(|| {
            DslError::MissingDependency {
                entity: format!("{scope}:edge:{}", edge.id),
                dep: edge.target.clone(),
            }
        })?;
        if src.kind == NodeKind::End {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: format!("end 节点 `{}` 不允许连出边", src.id),
            });
        }
        if tgt.kind == NodeKind::Start {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: format!("start 节点 `{}` 不允许作为入边目标", tgt.id),
            });
        }
        let port_opt = src.outputs.iter().find(|o| o.id == edge.source_output);
        let Some(port) = port_opt else {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: format!(
                    "节点 `{}` 不存在输出端口 `{}`",
                    src.id, edge.source_output
                ),
            });
        };
        if port.kind != OutputKind::Error {
            non_error_deps
                .entry(tgt.id.as_str())
                .or_default()
                .push(src.id.clone());
        }
    }

    validate_dag(
        scope,
        non_error_deps
            .iter()
            .map(|(&id, deps)| (id, deps.as_slice())),
    )?;

    Ok(())
}

fn validate_plan_sources_recursive(wf: &WorkflowSpec, nodes: &[NodeSpec]) -> Result<(), DslError> {
    for node in nodes {
        if node.dynamic {
            if let Some(src) = node.plan_source.as_deref() {
                let (ref_node, ref_artifact) = src.split_once('.').ok_or_else(|| {
                    DslError::InvalidPlanSource {
                        node: node.id.clone(),
                        plan_source: src.to_string(),
                    }
                })?;
                let target_node = find_node_spec(wf, ref_node).ok_or_else(|| {
                    DslError::MissingDependency {
                        entity: node.id.clone(),
                        dep: ref_node.to_string(),
                    }
                })?;
                if !target_node.artifacts.iter().any(|a| a.name == ref_artifact) {
                    return Err(DslError::InvalidPlanSource {
                        node: node.id.clone(),
                        plan_source: src.to_string(),
                    });
                }
            }
        }
        if let Some(sub) = &node.workflow {
            validate_plan_sources_recursive(wf, &sub.nodes)?;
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
    for art in &node.artifacts {
        validate_artifact(art)?;
    }
    for (idx, c) in node.consumes.iter().enumerate() {
        if c.from.trim().is_empty() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: format!("node.{}.consumes[{idx}]", node.id),
                reason: "from 不能为空".into(),
            });
        }
    }
    validate_custom_hooks(&format!("node.{}", node.id), &node.custom_hooks)?;
    if let Some(raw) = node.plugin_node_type.as_deref() {
        if node.kind != NodeKind::Task {
            return Err(DslError::InvalidWorkflowStructure {
                scope: format!("node.{}", node.id),
                reason: format!(
                    "仅 `task` 类型节点允许声明 `plugin_node_type`（当前节点 `{}` 类型为 {:?}）",
                    node.id, node.kind
                ),
            });
        }
        let trimmed = raw.trim();
        let valid_suffix = (raw == trimmed
            && !raw.chars().any(char::is_whitespace)
            && !raw.chars().any(char::is_control))
        .then(|| raw.strip_prefix("plugin:"))
        .flatten()
        .filter(|suffix| {
            !suffix.is_empty()
                && suffix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
        });
        if valid_suffix.is_none() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: format!("node.{}", node.id),
                reason: format!(
                    "节点 `{}` 的 `plugin_node_type` 值 `{raw}` 非法：禁止空白与控制字符，必须以 `plugin:` 开头且后缀非空，仅允许 `[a-zA-Z0-9_.:-]`",
                    node.id
                ),
            });
        }
    }
    Ok(())
}

fn validate_artifact(art: &ArtifactSpec) -> Result<(), DslError> {
    if !matches!(art.artifact_type, ArtifactType::Markdown | ArtifactType::Data)
        && art.template.is_some()
    {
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

/// 校验工作流声明的禁止写入路径：必须是安全相对路径、禁止连续斜杠空路径段，且至少包含 1 个有效路径段（禁止 `"."`）。
pub fn validate_forbidden_write_path(raw: &str) -> Result<(), DslError> {
    let trimmed = raw.trim();
    validate_safe_rel_path(trimmed).map_err(|_| DslError::UnsafePath(raw.to_string()))?;
    let normalized = trimmed.replace('\\', "/");
    if normalized.contains("//") {
        return Err(DslError::UnsafePath(raw.to_string()));
    }
    validate_safe_rel_path(&normalized).map_err(|_| DslError::UnsafePath(raw.to_string()))?;
    let has_normal = Path::new(&normalized)
        .components()
        .any(|c| matches!(c, std::path::Component::Normal(_)));
    if !has_normal {
        return Err(DslError::UnsafePath(raw.to_string()));
    }
    Ok(())
}

/// 校验工作流共享层或节点层声明的自定义 Hook 配置。
fn validate_custom_hooks(scope: &str, hooks: &[AgentHookConfig]) -> Result<(), DslError> {
    for h in hooks {
        if !h.enabled || h.kind != AgentHookKind::Command {
            continue;
        }
        if h.id.trim().is_empty() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: "自定义 Hook 的 id 不能为空".into(),
            });
        }
        if h.command.trim().is_empty() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: format!("自定义 Hook `{}` 的 command 不能为空", h.id),
            });
        }
        let ev = h.event.trim();
        if !ev.is_empty()
            && !matches!(
                ev,
                "PreToolUse" | "PostToolUse" | "SessionStart" | "PreCompact"
            )
        {
            return Err(DslError::InvalidWorkflowStructure {
                scope: scope.to_string(),
                reason: format!("自定义 Hook `{}` 的事件 `{ev}` 非法", h.id),
            });
        }
    }
    Ok(())
}

/// 校验工作流级声明式会话提醒配置。
fn validate_session_reminders(reminders: &[SessionReminderSpec]) -> Result<(), DslError> {
    for (idx, rem) in reminders.iter().enumerate() {
        if rem.content.trim().is_empty() {
            return Err(DslError::InvalidWorkflowStructure {
                scope: format!("session_reminders[{idx}]"),
                reason: "会话提醒正文 content 不能为空".into(),
            });
        }
        for role in &rem.roles {
            let norm = role.trim().to_ascii_lowercase();
            if norm != "executor" && norm != "orchestrator" {
                return Err(DslError::InvalidWorkflowStructure {
                    scope: format!("session_reminders[{idx}]"),
                    reason: format!(
                        "会话提醒 roles 仅允许 executor 或 orchestrator，实际为 `{role}`"
                    ),
                });
            }
        }
        for n in &rem.nodes {
            if n.trim().is_empty() {
                return Err(DslError::InvalidWorkflowStructure {
                    scope: format!("session_reminders[{idx}]"),
                    reason: "会话提醒 nodes 中不可包含空节点 ID".into(),
                });
            }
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

/// 根据层级 `node_key`（如 `clarify`、`dev-tasks/implement`、`dev-tasks/auth/implement`）递归解析所属 `NodeSpec`。
pub fn find_node_spec<'a>(wf: &'a WorkflowSpec, node_key: &str) -> Option<&'a NodeSpec> {
    let segs: Vec<&str> = node_key.split('/').filter(|s| !s.is_empty()).collect();
    find_node_spec_segments(&wf.nodes, &segs)
}

/// 按精确节点路径段（不跳过动态实例名）定位可变 `NodeSpec`。
/// - `clarify` -> 顶层 `clarify`
/// - `fix-cycle/patch` -> `fix-cycle.workflow.nodes[id="patch"]`
/// - `dev-tasks` -> 顶层 `dev-tasks`
/// - `dev-tasks/implement` -> `dev-tasks.workflow.nodes[id="implement"]`（动态容器内部模板节点）
pub fn find_node_spec_mut_exact<'a>(
    wf: &'a mut WorkflowSpec,
    node_key: &str,
) -> Option<&'a mut NodeSpec> {
    let segs: Vec<&str> = node_key.split('/').filter(|s| !s.is_empty()).collect();
    find_node_spec_mut_exact_segments(&mut wf.nodes, &segs)
}

fn find_node_spec_mut_exact_segments<'a>(
    nodes: &'a mut [NodeSpec],
    segs: &[&str],
) -> Option<&'a mut NodeSpec> {
    let (&first, rest) = segs.split_first()?;
    let node = nodes.iter_mut().find(|n| n.id == first)?;
    if rest.is_empty() {
        return Some(node);
    }
    if let Some(sub) = node.workflow.as_mut() {
        return find_node_spec_mut_exact_segments(&mut sub.nodes, rest);
    }
    None
}

fn find_node_spec_segments<'a>(nodes: &'a [NodeSpec], segs: &[&str]) -> Option<&'a NodeSpec> {
    let (&first, rest) = segs.split_first()?;
    let node = nodes.iter().find(|n| n.id == first)?;
    if rest.is_empty() {
        return Some(node);
    }
    if node.dynamic {
        if rest.len() == 1 {
            return Some(node);
        }
        if let Some(sub) = &node.workflow {
            if let Some(found) = find_node_spec_segments(&sub.nodes, &rest[1..]) {
                return Some(found);
            }
        }
    }
    if let Some(sub) = &node.workflow {
        return find_node_spec_segments(&sub.nodes, rest);
    }
    None
}

/// 强制不可削弱的内置安全 Hooks。
pub const MANDATORY_SECURITY_HOOKS: &[&str] = &[
    "protect-zeroflow-dir",
    "block-native-ask",
];

/// 按 `Workspace < Workflow.shared < Node < Agent` 与 `RuntimeDefaults` 计算有效配置并保留安全不可削弱集合。
pub fn resolve_merged_execution_config(
    workspace: Option<&WorkspaceMergeLayer>,
    runtime_defaults: Option<&RuntimeDefaultsLayer>,
    wf: &WorkflowSpec,
    node: &NodeSpec,
    agent_layer: Option<&AgentConfigLayer>,
) -> EffectiveNodeConfig {
    let agent = node.agent.clone().or_else(|| {
        if node.kind == NodeKind::Task {
            Some(DEFAULT_CORE_WORKER_AGENT.to_string())
        } else {
            None
        }
    });

    let runtime = node
        .runtime
        .clone()
        .or_else(|| agent_layer.and_then(|a| a.runtime_id.clone()))
        .or_else(|| wf.shared.runtime.clone())
        .or_else(|| workspace.and_then(|w| w.default_runtime.clone()))
        .or_else(|| runtime_defaults.map(|r| r.runtime_id.clone()))
        .unwrap_or_default();

    let model = node
        .model
        .clone()
        .or_else(|| agent_layer.and_then(|a| a.model_id.clone()))
        .or_else(|| wf.shared.model.clone())
        .or_else(|| workspace.and_then(|w| w.default_model.clone()))
        .or_else(|| runtime_defaults.and_then(|r| r.default_model.clone()));

    let reasoning_effort = node
        .reasoning_effort
        .clone()
        .or_else(|| agent_layer.and_then(|a| a.reasoning_effort.clone()))
        .or_else(|| wf.shared.reasoning_effort.clone())
        .or_else(|| workspace.and_then(|w| w.default_reasoning_effort.clone()))
        .or_else(|| runtime_defaults.and_then(|r| r.default_reasoning_effort.clone()));

    let is_orchestrator = node.kind == NodeKind::Workflow
        || node.id == "_orchestrator"
        || agent_layer.is_some_and(|a| a.id == "orchestrator" || a.id == "sub-orchestrator")
        || agent.as_deref().is_some_and(|a| {
            let norm = crate::agent::normalize_agent_id(a);
            norm == "orchestrator" || norm == "sub-orchestrator"
        });

    let mut skills = Vec::new();
    // 1. 全员自动默认启用 Core 核心 Skill（无需在工作流或 Agent 中重复声明）
    for core_sk in MANDATORY_CORE_SKILLS {
        let s = (*core_sk).to_string();
        if !skills.contains(&s) {
            skills.push(s);
        }
    }
    if is_orchestrator {
        for orch_sk in MANDATORY_ORCHESTRATOR_SKILLS {
            let s = (*orch_sk).to_string();
            if !skills.contains(&s) {
                skills.push(s);
            }
        }
    }
    if let Some(ws) = workspace {
        push_unique(&mut skills, &ws.skills);
    }
    push_unique(&mut skills, &wf.shared.skills);
    push_unique(&mut skills, &node.skills);
    if let Some(a) = agent_layer {
        push_unique(&mut skills, &a.skills);
    }

    let mut hooks = Vec::new();
    for h in MANDATORY_SECURITY_HOOKS {
        let s = (*h).to_string();
        if !hooks.contains(&s) {
            hooks.push(s);
        }
    }
    if let Some(ws) = workspace {
        push_unique(&mut hooks, &ws.hooks);
    }
    push_unique(&mut hooks, &wf.shared.hooks);
    push_unique(&mut hooks, &node.hooks);
    if let Some(a) = agent_layer {
        push_unique(&mut hooks, &a.hooks);
    }

    // 按 Workflow.shared → Node → Agent 顺序合并 custom_hooks（同 id 后者覆盖前者）
    let mut custom_hooks: Vec<AgentHookConfig> = Vec::new();
    let mut merge_custom_hooks = |items: &[AgentHookConfig]| {
        for h in items {
            let clean_id = h.id.trim();
            if !clean_id.is_empty() {
                if let Some(pos) = custom_hooks.iter().position(|x| x.id.trim() == clean_id) {
                    custom_hooks[pos] = h.clone();
                    continue;
                }
            }
            custom_hooks.push(h.clone());
        }
    };
    merge_custom_hooks(&wf.shared.custom_hooks);
    merge_custom_hooks(&node.custom_hooks);
    if let Some(a) = agent_layer {
        merge_custom_hooks(&a.custom_hooks);
    }

    let mut mcp = vec![CORE_UI_MCP_ID.to_string()];
    let push_mcp_filtered = |dest: &mut Vec<String>, items: &[String]| {
        for item in items {
            let clean = item.trim();
            if crate::namespace::is_core_mcp_id(clean) {
                continue;
            }
            if !dest.iter().any(|x| x == item) {
                dest.push(item.clone());
            }
        }
    };
    if let Some(ws) = workspace {
        push_mcp_filtered(&mut mcp, &ws.mcps);
    }
    push_mcp_filtered(&mut mcp, &wf.shared.mcp);
    push_mcp_filtered(&mut mcp, &node.mcp);
    if let Some(a) = agent_layer {
        push_mcp_filtered(&mut mcp, &a.mcps);
    }

    let mut cli = vec!["zf".to_string()];
    if let Some(ws) = workspace {
        push_unique(&mut cli, &ws.cli);
    }
    push_unique(&mut cli, &wf.shared.cli);
    push_unique(&mut cli, &node.cli);
    if let Some(a) = agent_layer {
        push_unique(&mut cli, &a.cli);
    }

    let mut env = BTreeMap::new();
    if let Some(rt) = runtime_defaults {
        for (k, v) in &rt.env {
            env.insert(k.clone(), v.clone());
        }
    }
    if let Some(ws) = workspace {
        for (k, v) in &ws.env {
            env.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in &wf.shared.env {
        env.insert(k.clone(), v.clone());
    }
    for (k, v) in &node.env {
        env.insert(k.clone(), v.clone());
    }
    if let Some(a) = agent_layer {
        for (k, v) in &a.env {
            env.insert(k.clone(), v.clone());
        }
    }

    let mut tools_policy = agent_layer
        .map(|a| a.tools_policy.clone())
        .unwrap_or_default();

    let worktree_isolated = node.worktree == WorktreeMode::Isolated
        || tools_policy
            .worktree_isolation
            .as_deref()
            .is_some_and(|w| w.eq_ignore_ascii_case("isolated"));
    let agent_cap = agent_layer.and_then(|a| a.capabilities.as_ref());
    let node_cap = node.capabilities.as_ref();
    let capabilities = ResolvedCapabilityProfile::resolve(
        &tools_policy,
        worktree_isolated,
        agent_cap,
        node_cap,
        node.isolation,
    );
    // 若节点或 Agent 显式声明了正交能力锁，则反向同步旧版布尔位，
    // 确保 StageOnly / ScopedPaths 保持 Write/Edit 工具可用（避免 D-08 死结）。
    if node_cap.is_some_and(CapabilityProfile::has_shell_override)
        || agent_cap.is_some_and(CapabilityProfile::has_shell_override)
    {
        tools_policy.allow_shell = capabilities.to_legacy_allow_shell();
    }
    if node_cap.is_some_and(CapabilityProfile::has_write_override)
        || agent_cap.is_some_and(CapabilityProfile::has_write_override)
    {
        tools_policy.allow_file_write = capabilities.to_legacy_allow_file_write();
    }
    let role_contract = node
        .role_contract
        .clone()
        .or_else(|| agent_layer.and_then(|a| a.role_contract.clone()))
        .or_else(|| {
            let mission = tools_policy
                .role_mission
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            let forbidden: Vec<String> = tools_policy
                .role_forbidden
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if mission.is_some() || !forbidden.is_empty() {
                Some(crate::agent::RoleContractSpec {
                    mission: mission.unwrap_or_default(),
                    forbidden,
                })
            } else {
                None
            }
        });

    let mut disallowed_tools = vec!["AskUserQuestion".to_string(), "ask_user".to_string()];
    if wf.security_floor.disallow_native_subagent {
        push_unique(
            &mut disallowed_tools,
            &[
                "Agent".to_string(),
                "Task".to_string(),
                "spawn_agent".to_string(),
                "create_subagent".to_string(),
            ],
        );
    }
    push_unique(&mut disallowed_tools, &tools_policy.disallowed_tools);

    EffectiveNodeConfig {
        runtime,
        model,
        reasoning_effort,
        agent,
        skills,
        hooks,
        custom_hooks,
        mcp,
        cli,
        env,
        disallowed_tools,
        tools_policy,
        capabilities,
        role_contract,
        binary_path: runtime_defaults.and_then(|r| r.binary_path.clone()),
        extra_args: runtime_defaults
            .map(|r| r.extra_args.clone())
            .unwrap_or_default(),
        system_prompt_override: agent_layer.and_then(|a| a.system_prompt.clone()),
    }
}

/// 按 `Workflow.shared < Node < agent.md` 计算有效配置并保留安全不可削弱集合。
pub fn resolve_effective_node_config(
    wf: &WorkflowSpec,
    node: &NodeSpec,
    agent_manifest: Option<&AgentManifest>,
) -> EffectiveNodeConfig {
    let agent_layer = agent_manifest.map(AgentConfigLayer::from);
    let mut eff = resolve_merged_execution_config(None, None, wf, node, agent_layer.as_ref());
    if node.runtime.is_none() {
        if let Some(rt) = agent_manifest.and_then(|a| a.default_runtime.as_ref()) {
            eff.runtime = rt.clone();
        }
    }
    if node.model.is_none() {
        if let Some(m) = agent_manifest.and_then(|a| a.default_model.as_ref()) {
            eff.model = Some(m.clone());
        }
    }
    eff
}

pub fn resolve_effective_step_config(
    wf: &WorkflowSpec,
    node: &NodeSpec,
    _unused: Option<&()>,
    agent_manifest: Option<&AgentManifest>,
) -> EffectiveNodeConfig {
    resolve_effective_node_config(wf, node, agent_manifest)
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
    fn plain_chat_placeholder_yaml_is_valid_and_has_no_task_nodes() {
        let wf = parse_workflow_yaml(PLAIN_CHAT_WORKFLOW_YAML).expect("普通对话占位 YAML 必须可解析");
        assert!(is_plain_chat_workflow_id(&wf.id));
        assert_eq!(wf.name, PLAIN_CHAT_WORKFLOW_NAME);
        // 仅允许 start / end 两个占位节点，绝不包含可派发的任务或子工作流节点
        assert!(
            wf.nodes
                .iter()
                .all(|n| matches!(n.kind, NodeKind::Start | NodeKind::End))
        );
        assert_eq!(wf.nodes.len(), 2);
        assert_eq!(wf.edges.len(), 1);
        assert!(!is_plain_chat_workflow_id("feature-delivery"));
        assert!(!is_plain_chat_workflow_id(""));
    }

    #[test]
    fn reject_template_on_code_artifact() {
        let yaml = r#"
schema: zeroflow/v1
id: bad-tpl
name: Bad
version: 1.0.0
orchestrator:
  agent: orchestrator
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
  agent: orchestrator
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
  agent: orchestrator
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

    #[test]
    fn auto_injects_start_end_and_allows_error_rework_edge() {
        let yaml = r#"
schema: zeroflow/v1
id: nested-flow
name: Nested Flow
version: 1.0.0
orchestrator:
  agent: orchestrator
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
    outputs:
      - id: next
        label: 开始
        kind: next
  - id: build
    order: 1
    name: 子工作流
    kind: workflow
    dynamic: true
    outputs:
      - id: next
        label: 完成
        kind: next
      - id: error
        label: 失败
        kind: error
    workflow:
      nodes:
        - id: code
          order: 1
          name: 编码
          agent: developer
  - id: verify
    order: 2
    name: 验收
    kind: task
    agent: tester
    outputs:
      - id: next
        label: 通过
        kind: next
      - id: error
        label: 返工
        kind: error
  - id: end
    order: 3
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    source_output: next
    target: build
  - id: e2
    source: build
    source_output: next
    target: verify
  - id: e3
    source: verify
    source_output: next
    target: end
  - id: e4
    source: verify
    source_output: error
    target: build
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        assert_eq!(wf.nodes.len(), 4);
        let sub = wf.nodes[1].workflow.as_ref().unwrap();
        assert!(sub.nodes.iter().any(|n| n.kind == NodeKind::Start));
        assert!(sub.nodes.iter().any(|n| n.kind == NodeKind::End));
        assert_eq!(
            find_node_spec(&wf, "build/auth/code").map(|n| n.id.as_str()),
            Some("code")
        );
    }

    #[test]
    fn merge_workspace_runtime_workflow_node_agent_layers() {
        let yaml = r#"
schema: zeroflow/v1
id: merge-test
name: Merge Test
version: 1.0.0
orchestrator:
  agent: orchestrator
shared:
  runtime: claude-code
  skills: [wf-skill]
  mcp: [wf-mcp]
  hooks: [wf-hook]
  cli: [git]
  env:
    SHARED_VAR: from_wf
    OVERRIDE_ME: from_wf
nodes:
  - id: build
    order: 1
    name: Build
    agent: developer
    reasoning_effort: high
    skills: [node-skill]
    mcp: [node-mcp]
    cli: [cargo]
    env:
      OVERRIDE_ME: from_node
      NODE_VAR: from_node
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        let node = wf.nodes.iter().find(|n| n.id == "build").unwrap();

        let ws = WorkspaceMergeLayer {
            default_runtime: Some("claude-code".into()),
            default_model: Some("ws-model".into()),
            default_reasoning_effort: Some("low".into()),
            skills: vec!["ws-skill".into()],
            mcps: vec!["ws-mcp".into()],
            hooks: vec!["ws-hook".into()],
            cli: vec!["rg".into()],
            env: BTreeMap::from([
                ("WS_VAR".into(), "from_ws".into()),
                ("SHARED_VAR".into(), "from_ws".into()),
            ]),
        };

        let rt = RuntimeDefaultsLayer {
            runtime_id: "codex".into(),
            binary_path: Some("C:/codex.exe".into()),
            default_model: Some("gpt-6.2-sol".into()),
            default_reasoning_effort: Some("medium".into()),
            env: BTreeMap::from([("RT_VAR".into(), "from_rt".into())]),
            extra_args: vec!["--flag".into()],
        };

        let agent = AgentConfigLayer {
            id: "developer".into(),
            runtime_id: Some("codex".into()),
            model_id: Some("gpt-6.2-astra".into()),
            reasoning_effort: Some("medium".into()),
            skills: vec!["agent-skill".into()],
            mcps: vec!["agent-mcp".into()],
            hooks: vec!["agent-hook".into()],
            custom_hooks: vec![],
            cli: vec!["rustc".into()],
            env: BTreeMap::from([("OVERRIDE_ME".into(), "from_agent".into())]),
            tools_policy: crate::agent::ToolsPolicy::default(),
            system_prompt: Some("custom prompt".into()),
            capabilities: None,
            role_contract: None,
        };

        let eff = resolve_merged_execution_config(
            Some(&ws),
            Some(&rt),
            &wf,
            node,
            Some(&agent),
        );

        assert_eq!(eff.runtime, "codex");
        assert_eq!(eff.model.as_deref(), Some("gpt-6.2-astra"));
        assert_eq!(eff.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(eff.binary_path.as_deref(), Some("C:/codex.exe"));
        assert_eq!(eff.extra_args, vec!["--flag"]);
        assert_eq!(eff.system_prompt_override.as_deref(), Some("custom prompt"));

        for s in ["zf-core", "ws-skill", "wf-skill", "node-skill", "agent-skill"] {
            assert!(eff.skills.contains(&s.to_string()), "missing skill {s}");
        }
        assert!(!eff.skills.contains(&"zf-orchestrator".to_string()));
        for m in ["zeroflow-ui", "ws-mcp", "wf-mcp", "node-mcp", "agent-mcp"] {
            assert!(eff.mcp.contains(&m.to_string()), "missing mcp {m}");
        }
        assert!(!eff.mcp.contains(&"zeroflow-core".to_string()));
        for h in ["protect-zeroflow-dir", "block-native-ask", "ws-hook", "wf-hook", "agent-hook"] {
            assert!(eff.hooks.contains(&h.to_string()), "missing hook {h}");
        }
        assert!(eff.disallowed_tools.contains(&"AskUserQuestion".to_string()));
        // v7.0 起 SecurityFloor 默认禁用原生子代理工具
        assert!(eff.disallowed_tools.contains(&"Agent".to_string()));
        assert!(eff.disallowed_tools.contains(&"Task".to_string()));
        for c in ["zf", "rg", "git", "rustc", "cargo"] {
            assert!(eff.cli.contains(&c.to_string()), "missing cli {c}");
        }
        assert_eq!(eff.env.get("RT_VAR").map(String::as_str), Some("from_rt"));
        assert_eq!(eff.env.get("SHARED_VAR").map(String::as_str), Some("from_wf"));
        assert_eq!(eff.env.get("OVERRIDE_ME").map(String::as_str), Some("from_agent"));
        assert_eq!(eff.env.get("NODE_VAR").map(String::as_str), Some("from_node"));
    }

    #[test]
    fn find_node_spec_mut_exact_distinguishes_template_vs_dynamic_instance() {
        let yaml = r#"
schema: zeroflow/v1
id: nested-test
name: Nested Test
version: 1.0.0
orchestrator:
  agent: zf.core/orchestrator
nodes:
  - id: clarify
    order: 1
    name: 澄清
    kind: task
    agent: agents/analyst.md
  - id: dev-tasks
    order: 2
    name: 动态研发
    kind: workflow
    dynamic: true
    depends_on: [clarify]
    workflow:
      orchestrator:
        agent: zf.core/orchestrator
      nodes:
        - id: implement
          order: 1
          name: 编码
          kind: task
          agent: agents/developer.md
"#;
        let mut wf = parse_workflow_yaml(yaml).unwrap();
        assert_eq!(
            find_node_spec_mut_exact(&mut wf, "clarify").unwrap().id,
            "clarify"
        );
        assert_eq!(
            find_node_spec_mut_exact(&mut wf, "dev-tasks").unwrap().id,
            "dev-tasks"
        );
        assert_eq!(
            find_node_spec_mut_exact(&mut wf, "dev-tasks/implement")
                .unwrap()
                .id,
            "implement"
        );
        // 动态实例路径不应误命中模板节点
        assert!(find_node_spec_mut_exact(&mut wf, "dev-tasks/auth/implement").is_none());
    }

    #[test]
    fn human_review_and_review_required_sync_and_legacy_goal_ignored() {
        let yaml = r#"
schema: zeroflow/v1
id: review-sync-test
name: 人工审核同步测试
version: 1.0.0
goal: "历史遗留字段应被静默忽略"
acceptance_criteria:
  - "历史遗留字段应被静默忽略"
nodes:
  - id: clarify
    order: 1
    name: 澄清
    goal: "历史遗留节点目标"
    acceptance_criteria:
      - "历史遗留节点验收标准"
    artifacts:
      - name: prd
        type: markdown
        description: "产品需求文档"
        path: review/prd.md
        review_required: true
  - id: design
    order: 2
    name: 设计
    depends_on: [clarify]
    artifacts:
      - name: spec
        type: markdown
        path: design/spec.md
    human_review:
      required: true
      artifacts: [spec]
      title: "评审技术方案"
      checklist:
        - "接口边界清晰"
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        let clarify = wf.nodes.iter().find(|n| n.id == "clarify").unwrap();
        assert!(clarify.review_gate.is_some());
        assert_eq!(clarify.review_gate.as_ref().unwrap().artifacts, vec!["prd"]);

        let design = wf.nodes.iter().find(|n| n.id == "design").unwrap();
        assert!(design.artifacts[0].review_required);
        assert_eq!(
            design.review_gate.as_ref().unwrap().checklist,
            vec!["接口边界清晰"]
        );
    }

    #[test]
    fn workflow_governance_and_shared_custom_hooks_roundtrip() {
        let yaml = r#"
schema: zeroflow/v1
id: custom-gov-flow
name: 通用治理与共享配置测试
version: 1.0.0
shared:
  skills:
    - review-checklist
  mcp:
    - docs-server
  hooks:
    - custom-audit
  custom_hooks:
    - id: lint-after-write
      kind: command
      event: PostToolUse
      matcher: Write|Edit
      command: "echo lint"
      timeout_ms: 5000
      enabled: true
security_floor:
  readonly_zeroflow: true
  disallow_native_ask: true
  protect_secrets: true
  forbidden_write_paths:
    - docs/drafts
    - .private-state/
session_reminders:
  - title: 全局纪律
    when: always
    content: "优先写测试再写代码。"
  - title: 压缩恢复提醒
    when: recovery_only
    roles: [executor]
    nodes: [design]
    content: "恢复后先执行 zf resume。"
nodes:
  - id: design
    order: 1
    name: 设计
    custom_hooks:
      - id: lint-after-write
        kind: command
        event: PostToolUse
        matcher: Write
        command: "echo node-override"
        timeout_ms: 3000
        enabled: true
      - id: design-pre-compact
        kind: command
        event: PreCompact
        matcher: "*"
        command: "echo done"
        enabled: true
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        assert_eq!(wf.shared.skills, vec!["review-checklist"]);
        assert_eq!(wf.shared.mcp, vec!["docs-server"]);
        assert_eq!(wf.shared.custom_hooks.len(), 1);
        assert_eq!(
            wf.security_floor.forbidden_write_paths,
            vec!["docs/drafts", ".private-state/"]
        );
        assert_eq!(wf.session_reminders.len(), 2);
        assert_eq!(wf.session_reminders[0].when, ReminderTrigger::Always);
        assert_eq!(wf.session_reminders[1].when, ReminderTrigger::RecoveryOnly);
        assert_eq!(wf.session_reminders[1].roles, vec!["executor"]);
        assert_eq!(wf.session_reminders[1].nodes, vec!["design"]);

        let dumped = serialize_workflow_yaml(&wf).unwrap();
        let reparsed = parse_workflow_yaml(&dumped).unwrap();
        assert_eq!(reparsed.session_reminders, wf.session_reminders);
        assert_eq!(
            reparsed.security_floor.forbidden_write_paths,
            wf.security_floor.forbidden_write_paths
        );
        assert_eq!(reparsed.shared.custom_hooks.len(), 1);
        let orig_design = wf.nodes.iter().find(|n| n.id == "design").unwrap();
        let reparsed_design = reparsed.nodes.iter().find(|n| n.id == "design").unwrap();
        assert_eq!(reparsed_design.custom_hooks.len(), 2);
        assert_eq!(reparsed_design.custom_hooks.len(), orig_design.custom_hooks.len());
        assert_eq!(reparsed_design.custom_hooks[0].id, "lint-after-write");
        assert_eq!(reparsed_design.custom_hooks[0].kind, crate::agent::AgentHookKind::Command);
        assert_eq!(reparsed_design.custom_hooks[0].event, "PostToolUse");
        assert_eq!(reparsed_design.custom_hooks[0].matcher, "Write");
        assert_eq!(reparsed_design.custom_hooks[0].command, "echo node-override");
        assert_eq!(reparsed_design.custom_hooks[0].timeout_ms, Some(3000));
        assert!(reparsed_design.custom_hooks[0].enabled);
        assert_eq!(reparsed_design.custom_hooks[1].id, "design-pre-compact");
        assert_eq!(reparsed_design.custom_hooks[1].kind, crate::agent::AgentHookKind::Command);
        assert_eq!(reparsed_design.custom_hooks[1].event, "PreCompact");
        assert_eq!(reparsed_design.custom_hooks[1].matcher, "*");
        assert_eq!(reparsed_design.custom_hooks[1].command, "echo done");
        assert_eq!(reparsed_design.custom_hooks[1].timeout_ms, None);
        assert!(reparsed_design.custom_hooks[1].enabled);
    }

    #[test]
    fn resolve_merged_merges_workflow_node_and_agent_custom_hooks_by_id() {
        let yaml = r#"
schema: zeroflow/v1
id: merge-hooks-test
name: Hook 多层合并测试
version: 1.0.0
shared:
  skills: [wf-skill]
  mcp: [wf-mcp]
  custom_hooks:
    - id: hk-shared
      kind: command
      event: PostToolUse
      matcher: "*"
      command: "echo wf"
      enabled: true
    - id: hk-override
      kind: command
      event: PreToolUse
      matcher: Bash
      command: "echo from-wf"
      enabled: true
nodes:
  - id: work
    order: 1
    name: 执行
    custom_hooks:
      - id: hk-override
        kind: command
        event: PreToolUse
        matcher: Bash
        command: "echo from-node"
        enabled: true
      - id: hk-node
        kind: command
        event: PreCompact
        matcher: "*"
        command: "echo node-compact"
        enabled: true
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        let node = wf.nodes.iter().find(|n| n.id == "work").unwrap();

        // 不带 agent 层时，node 层同 id 应覆盖 workflow.shared 层
        let eff_without_agent = resolve_merged_execution_config(None, None, &wf, node, None);
        let ids_without_agent: Vec<&str> = eff_without_agent
            .custom_hooks
            .iter()
            .map(|h| h.id.as_str())
            .collect();
        assert_eq!(ids_without_agent, vec!["hk-shared", "hk-override", "hk-node"]);
        assert_eq!(
            eff_without_agent
                .custom_hooks
                .iter()
                .find(|h| h.id == "hk-override")
                .unwrap()
                .command,
            "echo from-node"
        );

        let agent_layer = AgentConfigLayer {
            id: "dev".into(),
            custom_hooks: vec![
                AgentHookConfig {
                    id: "hk-override".into(),
                    kind: crate::agent::AgentHookKind::Command,
                    event: "PreToolUse".into(),
                    matcher: "Bash".into(),
                    command: "echo from-agent".into(),
                    timeout_ms: Some(2000),
                    enabled: true,
                },
                AgentHookConfig {
                    id: "hk-agent".into(),
                    kind: crate::agent::AgentHookKind::Command,
                    event: "PostToolUse".into(),
                    matcher: "*".into(),
                    command: "echo agent-post".into(),
                    timeout_ms: None,
                    enabled: true,
                },
            ],
            ..Default::default()
        };

        let eff = resolve_merged_execution_config(None, None, &wf, node, Some(&agent_layer));
        assert!(eff.skills.contains(&"wf-skill".to_string()));
        assert!(eff.mcp.contains(&"wf-mcp".to_string()));
        let ids: Vec<&str> = eff.custom_hooks.iter().map(|h| h.id.as_str()).collect();
        assert_eq!(ids, vec!["hk-shared", "hk-override", "hk-node", "hk-agent"]);
        let overridden = eff.custom_hooks.iter().find(|h| h.id == "hk-override").unwrap();
        assert_eq!(overridden.command, "echo from-agent");
    }

    #[test]
    fn reject_invalid_forbidden_write_paths_and_session_reminders_and_custom_hooks() {
        // 1. 禁止 "." 误锁整个工作区
        let bad_dot = r#"
schema: zeroflow/v1
id: bad-dot
name: Bad
version: 1.0.0
security_floor:
  forbidden_write_paths: ["."]
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(parse_workflow_yaml(bad_dot), Err(DslError::UnsafePath(_))));

        // 2. 禁止 ".." 逃逸路径（含反斜杠形式）、绝对路径、连续斜杠与带前后空白的非法路径（错误载荷保持原始输入）
        let bad_parent = bad_dot.replace(r#"["."]"#, r#"["../outside"]"#);
        assert!(matches!(
            parse_workflow_yaml(&bad_parent),
            Err(DslError::UnsafePath(ref p)) if p == "../outside"
        ));
        let bad_backslash_parent = bad_dot.replace(r#"["."]"#, r#"["..\\outside"]"#);
        assert!(matches!(
            parse_workflow_yaml(&bad_backslash_parent),
            Err(DslError::UnsafePath(ref p)) if p == "..\\outside"
        ));
        let bad_abs = bad_dot.replace(r#"["."]"#, r#"["/etc/passwd"]"#);
        assert!(matches!(
            parse_workflow_yaml(&bad_abs),
            Err(DslError::UnsafePath(ref p)) if p == "/etc/passwd"
        ));
        let bad_double_slash = bad_dot.replace(r#"["."]"#, r#"["docs//drafts"]"#);
        assert!(matches!(
            parse_workflow_yaml(&bad_double_slash),
            Err(DslError::UnsafePath(ref p)) if p == "docs//drafts"
        ));
        let bad_double_backslash = bad_dot.replace(r#"["."]"#, r#"["docs\\\\drafts"]"#);
        assert!(matches!(
            parse_workflow_yaml(&bad_double_backslash),
            Err(DslError::UnsafePath(ref p)) if p == "docs\\\\drafts"
        ));
        let bad_padded_abs = bad_dot.replace(r#"["."]"#, r#"["  /etc/passwd  "]"#);
        assert!(matches!(
            parse_workflow_yaml(&bad_padded_abs),
            Err(DslError::UnsafePath(ref p)) if p == "  /etc/passwd  "
        ));
        let bad_padded_parent = bad_dot.replace(r#"["."]"#, r#"["  ../outside  "]"#);
        assert!(matches!(
            parse_workflow_yaml(&bad_padded_parent),
            Err(DslError::UnsafePath(ref p)) if p == "  ../outside  "
        ));

        // 3. 禁止空正文 reminder
        let bad_rem = r#"
schema: zeroflow/v1
id: bad-rem
name: Bad
version: 1.0.0
session_reminders:
  - content: "   "
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_rem),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        // 4. 禁止非法 role 与空节点 ID
        let bad_role = r#"
schema: zeroflow/v1
id: bad-role
name: Bad
version: 1.0.0
session_reminders:
  - content: "ok"
    roles: ["admin"]
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_role),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        let bad_node_id = r#"
schema: zeroflow/v1
id: bad-node-rem
name: Bad
version: 1.0.0
session_reminders:
  - content: "ok"
    nodes: ["  "]
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_node_id),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        // 5. 禁止启用中的命令型 Hook 事件非法、命令为空或 id 为空（含节点级 custom_hooks）
        let bad_hook = r#"
schema: zeroflow/v1
id: bad-hook
name: Bad
version: 1.0.0
shared:
  custom_hooks:
    - id: h1
      kind: command
      event: UnknownEvent
      command: "echo 1"
      enabled: true
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_hook),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        let bad_node_hook_cmd = r#"
schema: zeroflow/v1
id: bad-node-hook
name: Bad
version: 1.0.0
nodes:
  - id: n1
    order: 1
    name: N1
    custom_hooks:
      - id: h-empty
        kind: command
        event: PostToolUse
        command: "   "
        enabled: true
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_node_hook_cmd),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        let bad_hook_empty_id = r#"
schema: zeroflow/v1
id: bad-hook-empty-id
name: Bad
version: 1.0.0
shared:
  custom_hooks:
    - id: ""
      kind: command
      event: PostToolUse
      command: "echo ok"
      enabled: true
nodes:
  - id: n1
    order: 1
    name: N1
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_hook_empty_id),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));
    }

    #[test]
    fn plugin_node_type_parsing_and_validation() {
        assert_eq!(CORE_PLUGINS_MCP_ID, "zeroflow-plugins");

        // 1. 合法 task 插件节点与静态入参解析成功
        let ok_yaml = r#"
schema: zeroflow/v1
id: plugin-node-demo
name: 插件工作流节点测试
version: 1.0.0
nodes:
  - id: sync-jira
    order: 1
    name: 同步 Jira
    kind: task
    plugin_node_type: plugin:jira-sync
    plugin_node_input:
      project: ZF
      priority: 1
"#;
        let wf = parse_workflow_yaml(ok_yaml).expect("合法 plugin: 前缀节点应通过解析校验");
        let node = find_node_spec(&wf, "sync-jira").expect("应找到 sync-jira 节点");
        assert_eq!(node.plugin_node_type.as_deref(), Some("plugin:jira-sync"));
        assert_eq!(
            node.plugin_node_input,
            Some(serde_json::json!({ "project": "ZF", "priority": 1 }))
        );

        // 2. 非法前缀（非 plugin:）必须被拒绝
        let bad_prefix = r#"
schema: zeroflow/v1
id: bad-plugin-prefix
name: Bad
version: 1.0.0
nodes:
  - id: n1
    order: 1
    name: N1
    kind: task
    plugin_node_type: shell
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_prefix),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        // 3. 空后缀、首尾空白与非法字符（空白/斜杠）必须被拒绝
        for bad_type in [
            "plugin:",
            " plugin:jira-sync ",
            "plugin:jira-sync ",
            " plugin:jira-sync",
            "plugin:jira sync",
            "plugin:jira/sync",
        ] {
            let yaml = format!(
                r#"
schema: zeroflow/v1
id: bad-plugin-chars
name: Bad
version: 1.0.0
nodes:
  - id: n1
    order: 1
    name: N1
    kind: task
    plugin_node_type: "{bad_type}"
"#
            );
            assert!(
                matches!(
                    parse_workflow_yaml(&yaml),
                    Err(DslError::InvalidWorkflowStructure { .. })
                ),
                "非法 plugin_node_type `{bad_type}` 应被拒绝"
            );
        }

        // 4. 非 task 节点（start / end / workflow）声明 plugin_node_type 必须被拒绝
        let bad_start = r#"
schema: zeroflow/v1
id: bad-start-plugin
name: Bad
version: 1.0.0
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
    plugin_node_type: plugin:jira-sync
  - id: end
    order: 1
    name: 结束
    kind: end
edges:
  - id: e1
    source: start
    target: end
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_start),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));

        let bad_workflow = r#"
schema: zeroflow/v1
id: bad-wf-plugin
name: Bad
version: 1.0.0
nodes:
  - id: sub
    order: 1
    name: 子流
    kind: workflow
    plugin_node_type: plugin:jira-sync
    workflow:
      nodes:
        - id: inner
          order: 1
          name: 内部节点
          kind: task
"#;
        assert!(matches!(
            parse_workflow_yaml(bad_workflow),
            Err(DslError::InvalidWorkflowStructure { .. })
        ));
    }

    #[test]
    fn output_kind_only_two_variants_and_compat_aliases_map_to_next() {
        let yaml = r#"
schema: zeroflow/v1
id: output-kind-compat
name: 出口类型精简兼容测试
version: 1.0.0
nodes:
  - id: intake
    order: 1
    name: 分诊
    kind: task
    outputs:
      - id: feature
        label: 特性分支
        kind: branch
      - id: fast-exit
        label: 直通结束
        kind: end
      - id: next
        label: 默认流转
        kind: next
      - id: error
        label: 异常打回
        kind: error
  - id: impl
    order: 2
    name: 实现
    kind: task
edges:
  - id: e1
    source: intake
    source_output: feature
    target: impl
  - id: e2
    source: intake
    source_output: fast-exit
    target: end
  - id: e3
    source: impl
    source_output: next
    target: end
"#;
        let wf = parse_workflow_yaml(yaml).expect("历史 branch / end 出口类型应兼容解析");
        let intake = wf
            .nodes
            .iter()
            .find(|n| n.id == "intake")
            .expect("应存在 intake 节点");
        let kind_of = |id: &str| {
            intake
                .outputs
                .iter()
                .find(|o| o.id == id)
                .map(|o| o.kind)
                .unwrap()
        };
        assert_eq!(kind_of("feature"), OutputKind::Next);
        assert_eq!(kind_of("fast-exit"), OutputKind::Next);
        assert_eq!(kind_of("next"), OutputKind::Next);
        assert_eq!(kind_of("error"), OutputKind::Error);

        // 序列化输出仅产生 next / error
        let dumped = serialize_workflow_yaml(&wf).expect("序列化成功");
        assert!(!dumped.contains("kind: branch"));
        assert!(!dumped.contains("kind: end\n        "));
    }
}

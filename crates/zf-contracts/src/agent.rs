//! `agent.md`（YAML Frontmatter + Markdown System Prompt）解析与校验。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::model::RunRole;
use crate::yaml::from_yaml_str;

#[derive(Debug, Error)]
pub enum AgentParseError {
    #[error("agent.md 必须以 YAML Frontmatter `---` 开头并闭合")]
    MissingFrontmatter,
    #[error("agent.md Frontmatter 解析失败: {0}")]
    InvalidFrontmatter(String),
    #[error("agent.md schema 必须为 `zeroflow-agent/v1`，实际为 `{0}`")]
    InvalidSchema(String),
    #[error("agent.md 缺少必填字段 `{0}`")]
    MissingField(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentHookKind {
    #[default]
    Builtin,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentHookConfig {
    pub id: String,
    #[serde(default)]
    pub kind: AgentHookKind,
    #[serde(default)]
    pub event: String,
    #[serde(default)]
    pub matcher: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolsPolicy {
    #[serde(default = "default_true")]
    pub allow_shell: bool,
    #[serde(default = "default_true")]
    pub allow_file_write: bool,
    #[serde(default)]
    pub worktree_isolation: Option<String>,
    #[serde(default)]
    pub disallowed_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_mode: Option<ShellMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write_scope: Option<WriteScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<IsolationMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_mission: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub role_forbidden: Vec<String>,
}

impl Default for ToolsPolicy {
    fn default() -> Self {
        Self {
            allow_shell: true,
            allow_file_write: true,
            worktree_isolation: None,
            disallowed_tools: Vec::new(),
            shell_mode: None,
            write_scope: None,
            isolation: None,
            role_mission: None,
            role_forbidden: Vec::new(),
        }
    }
}

fn default_true() -> bool {
    true
}

/// 正交 Shell 执行模式（物理能力锁）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellMode {
    /// 完全禁用 Shell 工具。
    None,
    /// 仅允许执行单条受限 `zf` CLI 命令（词法白名单）。
    ZfOnly,
    /// 仅允许 `zf` CLI 与只读查看命令，拒绝写重定向、修改与构建/脚本执行。
    Readonly,
    /// 锁定在节点隔离目录内执行常规命令。
    Isolated,
    /// 允许常规 Shell 命令（仍受 `readonly_zeroflow` 与 `protect_secrets` 保护）。
    #[default]
    Full,
}

impl ShellMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ZfOnly => "zf_only",
            Self::Readonly => "readonly",
            Self::Isolated => "isolated",
            Self::Full => "full",
        }
    }

    pub fn from_env_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "zf_only" | "zf-only" | "zfonly" => Some(Self::ZfOnly),
            "readonly" | "read_only" | "read-only" => Some(Self::Readonly),
            "isolated" => Some(Self::Isolated),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// 正交文件写入作用域（物理能力锁）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteScope {
    /// 禁止直接调用任何文件写入/编辑工具。
    None,
    /// 仅允许写入 `$ZF_STAGE_DIR/**` 暂存目录（保留 Write/Edit 工具，彻底解决 D-08 死结）。
    StageOnly,
    /// 仅允许写入 `$ZF_STAGE_DIR/**` 或声明的 `write_paths` 相对路径前缀清单。
    ScopedPaths,
    /// 仅允许写入隔离工作区目录。
    Isolated,
    /// 允许写入受管工作区（仍受 `readonly_zeroflow` 与 `forbidden_write_paths` 保护）。
    #[default]
    Workspace,
}

impl WriteScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::StageOnly => "stage_only",
            Self::ScopedPaths => "scoped_paths",
            Self::Isolated => "isolated",
            Self::Workspace => "workspace",
        }
    }

    pub fn from_env_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "stage_only" | "stage-only" | "stageonly" => Some(Self::StageOnly),
            "scoped_paths" | "scoped-paths" | "scopedpaths" => Some(Self::ScopedPaths),
            "isolated" => Some(Self::Isolated),
            "workspace" => Some(Self::Workspace),
            _ => None,
        }
    }
}

/// 可插拔环境隔离策略（领域无关，非 Git 任务默认仅用 `StageDir`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IsolationMode {
    None,
    #[default]
    StageDir,
    GitWorktree,
    Sandbox,
}

impl IsolationMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::StageDir => "stage_dir",
            Self::GitWorktree => "git_worktree",
            Self::Sandbox => "sandbox",
        }
    }
}

/// 探索/读取类工具调用预算约束。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReadBudgetSpec {
    #[serde(default)]
    pub warn_at: Option<u32>,
    #[serde(default)]
    pub max_tool_calls: Option<u32>,
}

/// 领域无关的角色契约声明（唯一职责 + 显式禁区）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleContractSpec {
    #[serde(default)]
    pub mission: String,
    #[serde(default)]
    pub forbidden: Vec<String>,
}

/// 声明态正交能力矩阵（可在 Agent 或 Node 上局部覆盖）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CapabilityProfile {
    #[serde(default)]
    pub shell_mode: Option<ShellMode>,
    #[serde(default)]
    pub write_scope: Option<WriteScope>,
    #[serde(default)]
    pub write_paths: Vec<String>,
    #[serde(default)]
    pub read_budget: Option<ReadBudgetSpec>,
    #[serde(default)]
    pub isolation: Option<IsolationMode>,
}

impl CapabilityProfile {
    /// 是否显式声明了影响旧版 `allow_shell` 推导的字段。
    pub fn has_shell_override(&self) -> bool {
        self.shell_mode.is_some()
    }

    /// 是否显式声明了影响旧版 `allow_file_write` 推导的字段。
    pub fn has_write_override(&self) -> bool {
        self.write_scope.is_some()
    }
}

/// 解析后的确定性正交能力矩阵（供运行期 Hook 与 ToolPolicy 双层执行）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedCapabilityProfile {
    pub shell_mode: ShellMode,
    pub write_scope: WriteScope,
    #[serde(default)]
    pub write_paths: Vec<String>,
    #[serde(default)]
    pub read_budget: Option<ReadBudgetSpec>,
    #[serde(default)]
    pub isolation: IsolationMode,
}

impl Default for ResolvedCapabilityProfile {
    fn default() -> Self {
        Self {
            shell_mode: ShellMode::Full,
            write_scope: WriteScope::Workspace,
            write_paths: Vec::new(),
            read_budget: None,
            isolation: IsolationMode::StageDir,
        }
    }
}

impl ResolvedCapabilityProfile {
    /// 按 `node_cap > agent_cap > legacy tools_policy / worktree_isolated` 无损解析有效能力矩阵。
    pub fn resolve(
        tools_policy: &ToolsPolicy,
        worktree_isolated: bool,
        agent_cap: Option<&CapabilityProfile>,
        node_cap: Option<&CapabilityProfile>,
        node_isolation: Option<IsolationMode>,
    ) -> Self {
        let shell_mode = node_cap
            .and_then(|c| c.shell_mode)
            .or_else(|| agent_cap.and_then(|c| c.shell_mode))
            .or(tools_policy.shell_mode)
            .unwrap_or_else(|| {
                if !tools_policy.allow_shell {
                    ShellMode::ZfOnly
                } else if worktree_isolated {
                    ShellMode::Isolated
                } else {
                    ShellMode::Full
                }
            });

        let write_scope = node_cap
            .and_then(|c| c.write_scope)
            .or_else(|| agent_cap.and_then(|c| c.write_scope))
            .or(tools_policy.write_scope)
            .unwrap_or_else(|| {
                if !tools_policy.allow_file_write {
                    WriteScope::None
                } else if worktree_isolated {
                    WriteScope::Isolated
                } else {
                    WriteScope::Workspace
                }
            });

        let write_paths = if let Some(paths) = node_cap
            .map(|c| &c.write_paths)
            .filter(|p| !p.is_empty())
        {
            paths.clone()
        } else {
            agent_cap
                .map(|c| c.write_paths.clone())
                .unwrap_or_default()
        };

        let read_budget = node_cap
            .and_then(|c| c.read_budget.clone())
            .or_else(|| agent_cap.and_then(|c| c.read_budget.clone()));

        let isolation = node_isolation
            .or_else(|| node_cap.and_then(|c| c.isolation))
            .or_else(|| agent_cap.and_then(|c| c.isolation))
            .or(tools_policy.isolation)
            .unwrap_or_else(|| {
                if worktree_isolated {
                    IsolationMode::GitWorktree
                } else {
                    IsolationMode::StageDir
                }
            });

        Self {
            shell_mode,
            write_scope,
            write_paths,
            read_budget,
            isolation,
        }
    }

    /// 映射为兼容旧版 `ToolPolicySpec.allow_shell` 布尔标志。
    pub fn to_legacy_allow_shell(&self) -> bool {
        !matches!(self.shell_mode, ShellMode::None | ShellMode::ZfOnly)
    }

    /// 映射为兼容旧版 `ToolPolicySpec.allow_file_write` 布尔标志。
    /// 注意：`StageOnly` 与 `ScopedPaths` 必须返回 `true`，让 Write/Edit 工具保持可用并由 Hook 执行范围锁。
    pub fn to_legacy_allow_file_write(&self) -> bool {
        !matches!(self.write_scope, WriteScope::None)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentManifest {
    pub schema: String,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default = "default_role")]
    pub role_kind: RunRole,
    #[serde(default)]
    pub default_runtime: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub mcp: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub custom_hooks: Vec<AgentHookConfig>,
    #[serde(default)]
    pub cli: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub tools_policy: ToolsPolicy,
    #[serde(default)]
    pub capabilities: Option<CapabilityProfile>,
    #[serde(default)]
    pub role_contract: Option<RoleContractSpec>,
}

/// 将诸如 `builtins/agents/developer.md`、`zf.core/orchestrator`、`zf.builtin/developer`、`developer` 规范化为 Agent ID；
/// 若为带插件命名空间的 `<plugin_id>:<local_id>`（不含路径分隔符），保留完整命名空间。
pub fn normalize_agent_id(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    if trimmed.contains(':') && !trimmed.contains('/') {
        return trimmed.strip_suffix(".md").unwrap_or(&trimmed).to_string();
    }
    let no_prefix = trimmed
        .strip_prefix("zf.core/")
        .or_else(|| trimmed.strip_prefix("zf.builtin/"))
        .unwrap_or(&trimmed);
    let last_seg = no_prefix.rsplit('/').next().unwrap_or(no_prefix);
    last_seg.strip_suffix(".md").unwrap_or(last_seg).to_string()
}

fn default_role() -> RunRole {
    RunRole::Executor
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentDefinition {
    pub manifest: AgentManifest,
    pub system_prompt: String,
}

pub fn parse_agent_markdown(raw: &str) -> Result<AgentDefinition, AgentParseError> {
    let normalized = raw.replace("\r\n", "\n");
    let rest = normalized
        .strip_prefix("---\n")
        .ok_or(AgentParseError::MissingFrontmatter)?;
    let (fm_str, body) = rest
        .split_once("\n---\n")
        .or_else(|| rest.split_once("\n---"))
        .ok_or(AgentParseError::MissingFrontmatter)?;

    let manifest: AgentManifest =
        from_yaml_str(fm_str).map_err(|e| AgentParseError::InvalidFrontmatter(e.to_string()))?;

    if manifest.schema != "zeroflow-agent/v1" {
        return Err(AgentParseError::InvalidSchema(manifest.schema));
    }
    if manifest.id.trim().is_empty() {
        return Err(AgentParseError::MissingField("id"));
    }
    if manifest.name.trim().is_empty() {
        return Err(AgentParseError::MissingField("name"));
    }

    Ok(AgentDefinition {
        manifest,
        system_prompt: body.trim().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_agent_md() {
        let src = "---\nschema: zeroflow-agent/v1\nid: developer\nname: 工程师\nrole_kind: executor\ndefault_runtime: codex\ndefault_model: gpt-5.3-codex\nskills:\n  - rust-best-practices\nhooks:\n  - cargo-check\n---\n你是实现代码的 Agent。\n";
        let def = parse_agent_markdown(src).unwrap();
        assert_eq!(def.manifest.id, "developer");
        assert_eq!(def.manifest.default_runtime.as_deref(), Some("codex"));
        assert_eq!(def.system_prompt, "你是实现代码的 Agent。");
    }
}

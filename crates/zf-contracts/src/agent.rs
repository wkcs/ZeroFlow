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
}

impl Default for ToolsPolicy {
    fn default() -> Self {
        Self {
            allow_shell: true,
            allow_file_write: true,
            worktree_isolation: None,
            disallowed_tools: Vec::new(),
        }
    }
}

fn default_true() -> bool {
    true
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

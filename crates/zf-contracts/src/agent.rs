//! `agent.md`（YAML Frontmatter + Markdown System Prompt）解析与校验。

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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolsPolicy {
    #[serde(default = "default_true")]
    pub allow_shell: bool,
    #[serde(default = "default_true")]
    pub allow_file_write: bool,
    #[serde(default)]
    pub worktree_isolation: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentManifest {
    pub schema: String,
    pub id: String,
    pub name: String,
    #[serde(default = "default_role")]
    pub role_kind: RunRole,
    #[serde(default)]
    pub default_runtime: Option<String>,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default)]
    pub tools_policy: ToolsPolicy,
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

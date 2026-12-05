//! 隔离执行环境装配（`execenv`）：生成独立 `mcp.json`、`hooks.json`、`ZF_STAGE_DIR`、Skills 注入与系统提示词。

use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;
use zf_contracts::agent::parse_agent_markdown;
use zf_contracts::dsl::EffectiveStepConfig;
use zf_contracts::zeroflow_runtime::types::{EnvPair, ExecRequest};

#[derive(Debug, Error)]
pub enum ExecEnvError {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("解析 agent.md 失败: {0}")]
    Agent(#[from] zf_contracts::agent::AgentParseError),
}

pub struct ExecEnvSpec<'a> {
    pub workspace_root: &'a Path,
    pub templates_and_builtins_root: &'a Path,
    pub socket_endpoint: &'a str,
    pub run_token: &'a str,
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub step_key: Option<&'a str>,
    pub eff: &'a EffectiveStepConfig,
    pub prompt: String,
    pub upstream_recall_hints: &'a [String],
    pub rework_context: Option<&'a str>,
    pub resume_session_id: Option<String>,
    pub timeout_ms: u64,
    pub semantic_inactivity_ms: u64,
}

pub struct PreparedExecEnv {
    pub root_dir: PathBuf,
    pub stage_dir: PathBuf,
    pub mcp_config_path: PathBuf,
    pub hooks_config_path: PathBuf,
    pub request: ExecRequest,
}

impl Drop for PreparedExecEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root_dir);
    }
}

pub fn prepare_exec_env(spec: ExecEnvSpec<'_>) -> Result<PreparedExecEnv, ExecEnvError> {
    let uid = &uuid::Uuid::new_v4().simple().to_string()[..10];
    let root_dir = std::env::temp_dir().join(format!("zf-execenv-{uid}"));
    let stage_dir = root_dir.join("stage");
    let skills_root = root_dir.join("skills");
    fs::create_dir_all(&stage_dir)?;
    fs::create_dir_all(&skills_root)?;

    // 1. 生成专属 mcp.json（注入 zeroflow-core MCP Server 及环境变量）
    let mcp_config_path = root_dir.join("mcp.json");
    let mcp_json = serde_json::json!({
        "mcpServers": {
            "zeroflow-core": {
                "command": "zf",
                "args": ["mcp"],
                "env": {
                    "ZF_SOCKET": spec.socket_endpoint,
                    "ZF_RUN_TOKEN": spec.run_token,
                    "ZF_FLOW_ID": spec.flow_id,
                    "ZF_NODE_ID": spec.node_key,
                    "ZF_STEP_ID": spec.step_key.unwrap_or(""),
                    "ZF_STAGE_DIR": stage_dir.display().to_string(),
                    "ZF_WORKSPACE": spec.workspace_root.display().to_string(),
                }
            }
        }
    });
    fs::write(
        &mcp_config_path,
        serde_json::to_string_pretty(&mcp_json).unwrap_or_default(),
    )?;

    // 2. 生成专属 hooks.json（禁权提示 + .zeroflow 保护声明）
    let hooks_config_path = root_dir.join("hooks.json");
    let hooks_json = serde_json::json!({
        "zeroflow": {
            "readonly_zeroflow": true,
            "disallow_native_subagent": true,
            "disallow_native_ask": true,
            "hooks": spec.eff.hooks,
        }
    });
    fs::write(
        &hooks_config_path,
        serde_json::to_string_pretty(&hooks_json).unwrap_or_default(),
    )?;

    // 3. 装配 Skills
    let mut skills_dirs = Vec::new();
    let mut skill_prompts = String::new();
    for sk in &spec.eff.skills {
        let src_skill = spec
            .templates_and_builtins_root
            .join("builtins")
            .join("skills")
            .join(sk)
            .join("SKILL.md");
        if src_skill.is_file() {
            let dest_dir = skills_root.join(sk);
            fs::create_dir_all(&dest_dir)?;
            let content = fs::read_to_string(&src_skill)?;
            fs::write(dest_dir.join("SKILL.md"), &content)?;
            skills_dirs.push(dest_dir.display().to_string());
            skill_prompts.push_str(&format!("\n### Skill: {sk}\n{content}\n"));
        }
    }

    // 4. 组装 System Prompt（agent.md + 协议守则 + 上游召回指针 + 返工上下文）
    let mut sys_prompt = String::new();
    if let Some(agent_rel) = &spec.eff.agent {
        let candidate = spec.templates_and_builtins_root.join(agent_rel);
        if candidate.is_file() {
            let raw = fs::read_to_string(&candidate)?;
            let def = parse_agent_markdown(&raw)?;
            sys_prompt.push_str(&def.system_prompt);
            sys_prompt.push('\n');
        }
    }
    sys_prompt.push_str(
        "\n[ZeroFlow 系统约束]\n\
         - `.zeroflow/` 对所有 AI 严格只读，写入草稿至 `$ZF_STAGE_DIR` 并调用 `zf artifact register`；\n\
         - 禁止调用原生 Subagent 或 Ask 工具，人工确认必须调用 `zf ask` 或 `zf permission request`。\n",
    );
    if !skill_prompts.is_empty() {
        sys_prompt.push_str(&skill_prompts);
    }
    if !spec.upstream_recall_hints.is_empty() {
        sys_prompt.push_str("\n### 上游可召回交付件\n");
        for h in spec.upstream_recall_hints {
            sys_prompt.push_str(&format!("- {h}\n"));
        }
    }
    if let Some(rework) = spec.rework_context {
        sys_prompt.push_str("\n### 返工/评审批注上下文\n");
        sys_prompt.push_str(rework);
        sys_prompt.push('\n');
    }

    let env = vec![
        EnvPair {
            key: "ZF_SOCKET".into(),
            value: spec.socket_endpoint.to_string(),
        },
        EnvPair {
            key: "ZF_RUN_TOKEN".into(),
            value: spec.run_token.to_string(),
        },
        EnvPair {
            key: "ZF_FLOW_ID".into(),
            value: spec.flow_id.to_string(),
        },
        EnvPair {
            key: "ZF_NODE_ID".into(),
            value: spec.node_key.to_string(),
        },
        EnvPair {
            key: "ZF_STEP_ID".into(),
            value: spec.step_key.unwrap_or("").to_string(),
        },
        EnvPair {
            key: "ZF_STAGE_DIR".into(),
            value: stage_dir.display().to_string(),
        },
        EnvPair {
            key: "ZF_WORKSPACE".into(),
            value: spec.workspace_root.display().to_string(),
        },
    ];

    let request = ExecRequest {
        cwd: spec.workspace_root.display().to_string(),
        model: spec
            .eff
            .model
            .clone()
            .unwrap_or_else(|| "zero/deterministic-v1".into()),
        system_prompt: sys_prompt,
        prompt: spec.prompt,
        env,
        mcp_config_path: Some(mcp_config_path.display().to_string()),
        hooks_config_path: Some(hooks_config_path.display().to_string()),
        skills_dirs,
        disallowed_tools: vec![
            "Agent".into(),
            "Task".into(),
            "AskUserQuestion".into(),
            "spawn_agent".into(),
        ],
        resume_session_id: spec.resume_session_id,
        timeout_ms: spec.timeout_ms,
        semantic_inactivity_ms: spec.semantic_inactivity_ms,
    };

    Ok(PreparedExecEnv {
        root_dir,
        stage_dir,
        mcp_config_path,
        hooks_config_path,
        request,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::dsl::EffectiveStepConfig;

    #[test]
    fn execenv_injects_blacklist_and_zeroflow_core_mcp() {
        let dir = tempfile::tempdir().unwrap();
        let eff = EffectiveStepConfig {
            agent: None,
            runtime: "claude-code".into(),
            model: Some("claude-sonnet-4-6".into()),
            skills: vec![],
            hooks: vec![],
            mcp: vec![],
            cli: vec![],
        };
        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: dir.path(),
            templates_and_builtins_root: dir.path(),
            socket_endpoint: "pipe://test",
            run_token: "tok-123",
            flow_id: "f1",
            node_key: "clarify",
            step_key: None,
            eff: &eff,
            prompt: "task".into(),
            upstream_recall_hints: &[],
            rework_context: None,
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 10_000,
        })
        .unwrap();

        for banned in ["Agent", "Task", "AskUserQuestion", "spawn_agent"] {
            assert!(prep.request.disallowed_tools.iter().any(|t| t == banned));
        }
        let mcp_raw = fs::read_to_string(&prep.mcp_config_path).unwrap();
        assert!(mcp_raw.contains("zeroflow-core"));
        assert!(mcp_raw.contains("ZF_RUN_TOKEN"));
        let hooks_raw = fs::read_to_string(&prep.hooks_config_path).unwrap();
        assert!(hooks_raw.contains("disallow_native_subagent"));
        assert!(hooks_raw.contains("readonly_zeroflow"));
    }
}

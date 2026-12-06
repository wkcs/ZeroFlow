//! 隔离执行环境装配（`execenv`）：生成独立 `mcp.json`、`hooks.json`、`ZF_STAGE_DIR`、Skills 注入与系统提示词。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;
use zf_contracts::agent::{normalize_agent_id, parse_agent_markdown, AgentHookKind};
use zf_contracts::dsl::EffectiveNodeConfig;
use zf_contracts::zeroflow_runtime::types::{EnvPair, ExecRequest};

#[derive(Debug, Error)]
pub enum ExecEnvError {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("解析 agent.md 失败: {0}")]
    Agent(#[from] zf_contracts::agent::AgentParseError),
}

#[derive(Debug, Clone)]
pub struct ResolvedSkillContent {
    pub id: String,
    pub content_md: String,
    pub source_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct ResolvedMcpServer {
    pub id: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
}

pub struct ExecEnvSpec<'a> {
    pub workspace_root: &'a Path,
    pub templates_and_builtins_root: &'a Path,
    pub socket_endpoint: &'a str,
    pub run_token: &'a str,
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub agent_run_id: Option<&'a str>,
    pub parent_run_id: Option<&'a str>,
    pub eff: &'a EffectiveNodeConfig,
    pub resolved_skills: &'a [ResolvedSkillContent],
    pub resolved_mcps: &'a [ResolvedMcpServer],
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

    let zf_bin = resolve_zf_binary(spec.templates_and_builtins_root);

    // 1. 生成专属 mcp.json（注入 zeroflow-core + 所有已启用合并 MCP Servers）
    let mcp_config_path = root_dir.join("mcp.json");
    let mut mcp_servers = serde_json::Map::new();
    let mut zf_mcp_env = serde_json::json!({
        "ZF_SOCKET": spec.socket_endpoint,
        "ZF_RUN_TOKEN": spec.run_token,
        "ZF_FLOW_ID": spec.flow_id,
        "ZF_NODE_ID": spec.node_key,
        "ZF_STAGE_DIR": stage_dir.display().to_string(),
        "ZF_WORKSPACE": spec.workspace_root.display().to_string(),
    });
    if let Some(obj) = zf_mcp_env.as_object_mut() {
        if let Some(rid) = spec.agent_run_id {
            obj.insert("ZF_AGENT_RUN_ID".into(), serde_json::json!(rid));
        }
        if let Some(pid) = spec.parent_run_id {
            obj.insert("ZF_PARENT_RUN_ID".into(), serde_json::json!(pid));
        }
    }
    mcp_servers.insert(
        "zeroflow-core".to_string(),
        serde_json::json!({
            "command": zf_bin,
            "args": ["mcp"],
            "env": zf_mcp_env,
            "tool_timeout_sec": 3600,
        }),
    );
    for srv in spec.resolved_mcps {
        if srv.id == "zeroflow-core" {
            continue;
        }
        if srv.transport == "stdio" {
            if let Some(cmd) = &srv.command {
                mcp_servers.insert(
                    srv.id.clone(),
                    serde_json::json!({
                        "command": cmd,
                        "args": srv.args,
                        "env": srv.env,
                    }),
                );
            }
        } else if let Some(url) = &srv.url {
            mcp_servers.insert(
                srv.id.clone(),
                serde_json::json!({
                    "type": srv.transport,
                    "url": url,
                    "headers": srv.headers,
                }),
            );
        }
    }
    let mcp_json = serde_json::json!({ "mcpServers": mcp_servers });
    fs::write(
        &mcp_config_path,
        serde_json::to_string_pretty(&mcp_json).unwrap_or_default(),
    )?;

    // 2. 先计算禁用/允许工具集合，再生成符合 Claude Code `--settings` 规范的 hooks.json
    // 取消禁止原生子代理限制：仅强制禁用原生交互提问工具，允许 Agent 按需使用原生子代理辅助探索与并行处理
    let mut disallowed_tools = spec.eff.disallowed_tools.clone();
    for mandatory in ["AskUserQuestion", "ask_user"] {
        if !disallowed_tools.iter().any(|t| t == mandatory) {
            disallowed_tools.push(mandatory.to_string());
        }
    }
    if !spec.eff.tools_policy.allow_shell {
        for sh in ["Bash", "PowerShell", "shell"] {
            if !disallowed_tools.iter().any(|t| t == sh) {
                disallowed_tools.push(sh.to_string());
            }
        }
    }
    if !spec.eff.tools_policy.allow_file_write {
        for wr in ["Write", "Edit", "NotebookEdit"] {
            if !disallowed_tools.iter().any(|t| t == wr) {
                disallowed_tools.push(wr.to_string());
            }
        }
    }

    let mut allowed_tools = Vec::new();
    for server_id in mcp_servers.keys() {
        allowed_tools.push(format!("mcp__{server_id}"));
        allowed_tools.push(format!("mcp__{server_id}__*"));
    }
    for tool in [
        "Read",
        "Glob",
        "Grep",
        "LS",
        "WebSearch",
        "WebFetch",
        "TodoWrite",
        "ToolSearch",
        "Agent",
        "Task",
    ] {
        if !disallowed_tools.iter().any(|d| d == tool) {
            allowed_tools.push(tool.to_string());
        }
    }
    if spec.eff.tools_policy.allow_file_write {
        for tool in ["Edit", "Write", "MultiEdit", "NotebookEdit"] {
            if !disallowed_tools.iter().any(|d| d == tool) {
                allowed_tools.push(tool.to_string());
            }
        }
    }
    if spec.eff.tools_policy.allow_shell {
        for tool in ["Bash", "PowerShell"] {
            if !disallowed_tools.iter().any(|d| d == tool) {
                allowed_tools.push(tool.to_string());
            }
        }
    }

    let hooks_config_path = root_dir.join("hooks.json");
    let mut hooks_by_event: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
    for h in &spec.eff.custom_hooks {
        if !h.enabled || h.kind != AgentHookKind::Command || h.command.trim().is_empty() {
            continue;
        }
        let event_key = if h.event.trim().is_empty() {
            "PreToolUse"
        } else {
            h.event.trim()
        };
        let timeout_sec = h
            .timeout_ms
            .map(|ms| (ms / 1000).max(1))
            .unwrap_or(30);
        let matcher = if h.matcher.trim().is_empty() {
            "*"
        } else {
            h.matcher.trim()
        };
        let entry = serde_json::json!({
            "matcher": matcher,
            "hooks": [{
                "type": "command",
                "command": h.command,
                "timeout": timeout_sec,
            }]
        });
        let arr = hooks_by_event
            .entry(event_key.to_string())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()));
        if let Some(vec) = arr.as_array_mut() {
            vec.push(entry);
        }
    }
    let hooks_settings_json = serde_json::json!({
        "permissions": {
            "allow": allowed_tools,
            "deny": disallowed_tools,
        },
        "hooks": hooks_by_event,
    });
    fs::write(
        &hooks_config_path,
        serde_json::to_string_pretty(&hooks_settings_json).unwrap_or_default(),
    )?;
    let guard_meta_path = root_dir.join("zeroflow-guard.json");
    let guard_meta = serde_json::json!({
        "readonly_zeroflow": true,
        "disallow_native_subagent": false,
        "disallow_native_ask": true,
        "hooks": spec.eff.hooks,
    });
    let _ = fs::write(
        &guard_meta_path,
        serde_json::to_string_pretty(&guard_meta).unwrap_or_default(),
    );

    // 3. 装配 Skills（优先公共库解析内容，并回退 ~/.zeroflow/skills、~/.agents/skills、项目 .agents/skills 与 builtins/skills）
    let mut skills_dirs = Vec::new();
    let mut skill_prompts = String::new();
    for sk in &spec.eff.skills {
        let resolved_item = spec.resolved_skills.iter().find(|s| s.id == *sk);
        let fallback_dir = find_skill_dir_on_disk(
            sk,
            spec.workspace_root,
            spec.templates_and_builtins_root,
        );
        let source_dir = resolved_item
            .and_then(|s| s.source_dir.as_ref())
            .filter(|d| d.is_dir())
            .cloned()
            .or(fallback_dir);

        let content_opt = resolved_item
            .map(|s| s.content_md.clone())
            .filter(|c| !c.trim().is_empty())
            .or_else(|| {
                source_dir
                    .as_ref()
                    .map(|d| d.join("SKILL.md"))
                    .filter(|p| p.is_file())
                    .and_then(|p| fs::read_to_string(&p).ok())
            });

        if let Some(content) = content_opt {
            let dest_dir = skills_root.join(sk);
            fs::create_dir_all(&dest_dir)?;
            if let Some(src_dir) = source_dir.as_ref().filter(|d| d.is_dir()) {
                let _ = copy_dir_recursive(src_dir, &dest_dir);
            }
            fs::write(dest_dir.join("SKILL.md"), &content)?;
            skills_dirs.push(dest_dir.display().to_string());
            skill_prompts.push_str(&format!("\n### Skill: {sk}\n{content}\n"));
        }
    }

    // 4. 组装 System Prompt（结构化 Agent / agent.md + 协议守则 + CLI 工具 + Skills + 上游召回 + 返工上下文）
    let mut sys_prompt = String::new();
    if let Some(override_sp) = spec
        .eff
        .system_prompt_override
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        sys_prompt.push_str(override_sp.trim());
        sys_prompt.push('\n');
    } else if let Some(agent_ref) = &spec.eff.agent {
        let direct = spec.templates_and_builtins_root.join(agent_ref);
        let fallback = spec
            .templates_and_builtins_root
            .join("builtins")
            .join("agents")
            .join(format!("{}.md", normalize_agent_id(agent_ref)));
        let candidate = if direct.is_file() { direct } else { fallback };
        if candidate.is_file() {
            let raw = fs::read_to_string(&candidate)?;
            let def = parse_agent_markdown(&raw)?;
            sys_prompt.push_str(&def.system_prompt);
            sys_prompt.push('\n');
        }
    }

    sys_prompt.push_str(
        "\n[ZeroFlow 系统约束]\n\
         - `.zeroflow/`（含 `README.md`、`RESUME.md`、`events.jsonl` 与全部交付目录）对所有 AI 严格只读，严禁直接修改；工作流状态与 `README.md` 必须通过 `zf` CLI / `zeroflow-core` MCP 更新，交付件须先写入 `$ZF_STAGE_DIR` 再调用 `zf artifact register`；\n\
         - 禁止调用原生交互提问工具（`AskUserQuestion`），人工确认、权限申请与评审必须通过 `zf ask` / `zf permission request` / `zf review submit` 提交（均会阻塞直至人类审批完成再返回）；\n\
         - 节点派发（`zf dispatch run` / `zf dispatch resume`）为异步非阻塞调用，派发后立即返回 `run_id`；Agent 间通信与唤醒统一通过 `zf agent send --to <run_id|session_id> --message \"...\"`（或 MCP `zf_agent_send`）完成；若节点 Agent 未主动向上级发消息，结束时 ZeroFlow 会自动将完成结果发送给派发它的上级编排 Agent；\n\
         - 允许在当前节点内部按需使用 Runtime 原生子代理（如 Explore / Agent / Task）辅助代码库调研、并行实现或独立代码自审，但最终交付件登记与节点完成回报必须由当前节点 Agent 通过 `zf` CLI / MCP 统一收口。\n",
    );
    if !spec.eff.cli.is_empty() {
        sys_prompt.push_str(&format!(
            "- 允许使用的 CLI 工具集：{}\n",
            spec.eff.cli.join(", ")
        ));
    }
    if !spec.eff.tools_policy.allow_shell {
        sys_prompt.push_str("- 当前 Agent 策略禁止执行 Shell/命令工具。\n");
    }
    if !spec.eff.tools_policy.allow_file_write {
        sys_prompt.push_str("- 当前 Agent 策略禁止直接修改工作区代码文件。\n");
    }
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

    // 5. 合并环境变量（先用户/层配置 env，再注入 zf 所在目录到 PATH，最后锁定 ZF_* 系统环境变量）
    let mut merged_env = spec.eff.env.clone();
    if let Some(zf_parent) = Path::new(&zf_bin).parent().filter(|_| Path::new(&zf_bin).is_absolute()) {
        let mut paths = vec![zf_parent.to_path_buf()];
        let existing_path = merged_env
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        if !existing_path.is_empty() {
            paths.extend(std::env::split_paths(&existing_path));
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            merged_env.insert("PATH".into(), joined.to_string_lossy().into_owned());
        }
    }
    // 提高 MCP / Shell 长阻塞审批与评审调用的超时上限，防止人类审批期间客户端过早断开
    merged_env
        .entry("MCP_TOOL_TIMEOUT".into())
        .or_insert_with(|| "3600000".into());
    merged_env
        .entry("BASH_MAX_TIMEOUT_MS".into())
        .or_insert_with(|| "3600000".into());
    merged_env.insert("ZF_SOCKET".into(), spec.socket_endpoint.to_string());
    merged_env.insert("ZF_RUN_TOKEN".into(), spec.run_token.to_string());
    merged_env.insert("ZF_FLOW_ID".into(), spec.flow_id.to_string());
    merged_env.insert("ZF_NODE_ID".into(), spec.node_key.to_string());
    if let Some(rid) = spec.agent_run_id {
        merged_env.insert("ZF_AGENT_RUN_ID".into(), rid.to_string());
    }
    if let Some(pid) = spec.parent_run_id {
        merged_env.insert("ZF_PARENT_RUN_ID".into(), pid.to_string());
    }
    merged_env.insert("ZF_STAGE_DIR".into(), stage_dir.display().to_string());
    merged_env.insert(
        "ZF_WORKSPACE".into(),
        spec.workspace_root.display().to_string(),
    );
    let env: Vec<EnvPair> = merged_env
        .into_iter()
        .map(|(key, value)| EnvPair { key, value })
        .collect();

    let request = ExecRequest {
        cwd: spec.workspace_root.display().to_string(),
        model: spec.eff.model.clone().unwrap_or_default(),
        reasoning_effort: spec.eff.reasoning_effort.clone(),
        binary_path: spec.eff.binary_path.clone(),
        extra_args: spec.eff.extra_args.clone(),
        system_prompt: sys_prompt,
        prompt: spec.prompt,
        env,
        mcp_config_path: Some(mcp_config_path.display().to_string()),
        hooks_config_path: Some(hooks_config_path.display().to_string()),
        skills_dirs,
        disallowed_tools,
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

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn find_skill_dir_on_disk(
    skill_id: &str,
    workspace_root: &Path,
    builtins_root: &Path,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(zf_home) = std::env::var_os("ZEROFLOW_HOME").map(PathBuf::from) {
        candidates.push(zf_home.join("skills").join(skill_id));
    }
    if let Some(home) = user_home_dir() {
        candidates.push(home.join(".zeroflow").join("skills").join(skill_id));
        candidates.push(home.join(".agents").join("skills").join(skill_id));
    }
    candidates.push(workspace_root.join(".agents").join("skills").join(skill_id));
    candidates.push(builtins_root.join("builtins").join("skills").join(skill_id));
    candidates
        .into_iter()
        .find(|dir| dir.is_dir() && dir.join("SKILL.md").is_file())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str == ".git" || name_str == "node_modules" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&file_name);
        if from.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if from.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn resolve_zf_binary(templates_root: &Path) -> String {
    if let Ok(env_bin) = std::env::var("ZF_BIN") {
        let p = PathBuf::from(env_bin.trim());
        if p.is_file() {
            return p.display().to_string();
        }
    }
    let bin_name = if cfg!(windows) { "zf.exe" } else { "zf" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(bin_name);
            if sibling.is_file() {
                return sibling.display().to_string();
            }
            if let Some(parent_dir) = dir.parent() {
                let parent_sib = parent_dir.join(bin_name);
                if parent_sib.is_file() {
                    return parent_sib.display().to_string();
                }
            }
        }
    }
    let search_dirs: [&str; 2] = if cfg!(debug_assertions) {
        ["target/debug", "target/release"]
    } else {
        ["target/release", "target/debug"]
    };
    for sub in search_dirs {
        let candidate = templates_root.join(sub).join(bin_name);
        if candidate.is_file() {
            return candidate.display().to_string();
        }
    }
    "zf".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::agent::{AgentHookConfig, AgentHookKind, ToolsPolicy};
    use zf_contracts::dsl::EffectiveNodeConfig;

    #[test]
    fn execenv_injects_blacklist_shared_mcps_skills_and_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let eff = EffectiveNodeConfig {
            agent: None,
            runtime: "claude-code".into(),
            model: Some("sonnet".into()),
            reasoning_effort: Some("high".into()),
            skills: vec!["custom-skill".into()],
            hooks: vec!["protect-zeroflow-dir".into()],
            custom_hooks: vec![AgentHookConfig {
                id: "lint".into(),
                kind: AgentHookKind::Command,
                event: "PreToolUse".into(),
                matcher: "Bash".into(),
                command: "echo checking".into(),
                timeout_ms: Some(5000),
                enabled: true,
            }],
            mcp: vec!["zeroflow-core".into(), "github".into()],
            cli: vec!["zf".into(), "cargo".into()],
            env: BTreeMap::from([("CUSTOM_ENV".into(), "ok".into())]),
            disallowed_tools: vec![],
            tools_policy: ToolsPolicy {
                allow_shell: false,
                allow_file_write: true,
                worktree_isolation: None,
                disallowed_tools: vec![],
            },
            binary_path: Some("C:/bin/claude.exe".into()),
            extra_args: vec!["--max-turns".into(), "5".into()],
            system_prompt_override: Some("自定义 Agent 系统提示词".into()),
        };
        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: dir.path(),
            templates_and_builtins_root: dir.path(),
            socket_endpoint: "pipe://test",
            run_token: "tok-123",
            flow_id: "f1",
            node_key: "clarify",
            agent_run_id: Some("zfa-run1"),
            parent_run_id: Some("zfa-orch1"),
            eff: &eff,
            resolved_skills: &[ResolvedSkillContent {
                id: "custom-skill".into(),
                content_md: "# Custom Skill Guide".into(),
                source_dir: None,
            }],
            resolved_mcps: &[ResolvedMcpServer {
                id: "github".into(),
                transport: "stdio".into(),
                command: Some("npx".into()),
                args: vec!["-y".into(), "gh-mcp".into()],
                url: None,
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
            }],
            prompt: "task".into(),
            upstream_recall_hints: &[],
            rework_context: None,
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 10_000,
        })
        .unwrap();

        for banned in ["AskUserQuestion", "ask_user", "Bash"] {
            assert!(prep.request.disallowed_tools.iter().any(|t| t == banned));
        }
        assert!(!prep.request.disallowed_tools.iter().any(|t| t == "Agent"));
        assert!(!prep.request.disallowed_tools.iter().any(|t| t == "Task"));
        assert!(!prep.request.disallowed_tools.iter().any(|t| t == "spawn_agent"));
        assert_eq!(prep.request.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(prep.request.binary_path.as_deref(), Some("C:/bin/claude.exe"));
        assert_eq!(prep.request.extra_args, vec!["--max-turns", "5"]);
        assert!(prep.request.system_prompt.contains("自定义 Agent 系统提示词"));
        assert!(prep.request.system_prompt.contains("Custom Skill Guide"));
        assert!(prep.request.system_prompt.contains("cargo"));
        assert!(prep.request.env.iter().any(|e| e.key == "CUSTOM_ENV" && e.value == "ok"));

        let mcp_raw = fs::read_to_string(&prep.mcp_config_path).unwrap();
        assert!(mcp_raw.contains("zeroflow-core"));
        assert!(mcp_raw.contains("ZF_RUN_TOKEN"));
        assert!(mcp_raw.contains("github"));

        let hooks_raw = fs::read_to_string(&prep.hooks_config_path).unwrap();
        assert!(hooks_raw.contains("PreToolUse"));
        assert!(hooks_raw.contains("echo checking"));
        assert!(hooks_raw.contains("\"permissions\""));
        assert!(hooks_raw.contains("mcp__zeroflow-core__*"));
        assert!(hooks_raw.contains("mcp__github__*"));
        assert!(hooks_raw.contains("\"Read\""));
        assert!(hooks_raw.contains("\"Edit\""));
        let parsed_hooks: serde_json::Value = serde_json::from_str(&hooks_raw).unwrap();
        let allow_list = parsed_hooks["permissions"]["allow"].as_array().unwrap();
        assert!(!allow_list.iter().any(|v| v.as_str() == Some("Bash")));
        assert!(allow_list.iter().any(|v| v.as_str() == Some("Agent")));
        assert!(allow_list.iter().any(|v| v.as_str() == Some("Task")));
    }
}

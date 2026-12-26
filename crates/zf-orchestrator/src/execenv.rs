//! 隔离执行环境装配（`execenv`）：生成独立 `mcp.json`、`hooks.json`、`ZF_STAGE_DIR`、Skills 注入与系统提示词。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;
use zf_contracts::agent::{normalize_agent_id, parse_agent_markdown, AgentHookKind};
use zf_contracts::dsl::{EffectiveNodeConfig, SecurityFloor};
use zf_contracts::zeroflow_runtime::types::{
    AttachmentItem, EnvPair, ExecRequest, HookEventKind, HookSpec, McpServerSpec, McpTransport,
    SkillRootSpec, ToolPolicySpec,
};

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

/// Superpowers L1 渐进披露索引项（仅注入触发摘要与路径，避免把未触发技能全文塞爆上下文）。
#[derive(Debug, Clone)]
pub struct AvailableSkillHint {
    pub id: String,
    pub description: String,
    pub path: Option<String>,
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

/// 节点契约中的交付件条目（用于末尾追加 `<zeroflow_node_contract>`）。
#[derive(Debug, Clone)]
pub struct NodeContractArtifact {
    pub name: String,
    pub artifact_type: String,
    pub path: String,
    pub required: bool,
    pub review_required: bool,
    pub description: Option<String>,
    pub template: Option<String>,
}

/// 节点契约中的合法出口条目。
#[derive(Debug, Clone)]
pub struct NodeContractOutput {
    pub id: String,
    pub label: String,
    pub kind: String,
}

/// 运行期自动追加到任何 Agent（含自定义 Agent）系统提示词末尾的节点契约上下文。
#[derive(Debug, Clone)]
pub struct NodeContractContext {
    pub node_title: String,
    pub node_kind: String,
    pub role_label: String,
    pub workflow_goal: Option<String>,
    pub node_goal: Option<String>,
    pub acceptance_criteria: Vec<String>,
    pub prompt_brief: Option<String>,
    pub artifacts: Vec<NodeContractArtifact>,
    pub human_review_required: bool,
    pub human_review_artifacts: Vec<String>,
    pub human_review_checklist: Vec<String>,
    pub outputs: Vec<NodeContractOutput>,
    pub supports_ui_mcp: bool,
}

pub struct ExecEnvSpec<'a> {
    pub workspace_root: &'a Path,
    pub templates_and_builtins_root: &'a Path,
    pub package_root: Option<&'a Path>,
    pub socket_endpoint: &'a str,
    pub run_token: &'a str,
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub agent_run_id: Option<&'a str>,
    pub parent_run_id: Option<&'a str>,
    pub eff: &'a EffectiveNodeConfig,
    pub security_floor: &'a SecurityFloor,
    pub resolved_skills: &'a [ResolvedSkillContent],
    pub available_extra_skills: &'a [AvailableSkillHint],
    pub resolved_mcps: &'a [ResolvedMcpServer],
    pub prompt: String,
    pub attachments: Vec<AttachmentItem>,
    pub upstream_recall_hints: &'a [String],
    pub rework_context: Option<&'a str>,
    /// RSI Playbook 中经验证生效的历史实战经验（预算 ≤1500 字节）
    pub playbook_lessons: &'a [zf_contracts::model::PlaybookLesson],
    pub node_contract: Option<&'a NodeContractContext>,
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

    // 1. 生成专属 mcp.json（注入极简 3 工具 zeroflow-ui + 第三方外部 MCP Servers）与结构化 McpServerSpec
    let mcp_config_path = root_dir.join("mcp.json");
    let mut mcp_servers = serde_json::Map::new();
    let mut mcp_server_specs: Vec<McpServerSpec> = Vec::new();
    let hot_wait_ms = spec
        .eff
        .env
        .get("ZF_APPROVAL_HOT_WAIT_MS")
        .cloned()
        .unwrap_or_else(|| "120000".to_string());
    let mut zf_mcp_env_pairs = vec![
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
            key: "ZF_STAGE_DIR".into(),
            value: stage_dir.display().to_string(),
        },
        EnvPair {
            key: "ZF_WORKSPACE".into(),
            value: spec.workspace_root.display().to_string(),
        },
        EnvPair {
            key: "ZF_APPROVAL_HOT_WAIT_MS".into(),
            value: hot_wait_ms.clone(),
        },
    ];
    let mut zf_mcp_env = serde_json::json!({
        "ZF_SOCKET": spec.socket_endpoint,
        "ZF_RUN_TOKEN": spec.run_token,
        "ZF_FLOW_ID": spec.flow_id,
        "ZF_NODE_ID": spec.node_key,
        "ZF_STAGE_DIR": stage_dir.display().to_string(),
        "ZF_WORKSPACE": spec.workspace_root.display().to_string(),
        "ZF_APPROVAL_HOT_WAIT_MS": hot_wait_ms,
    });
    if let Some(obj) = zf_mcp_env.as_object_mut() {
        if let Some(rid) = spec.agent_run_id {
            obj.insert("ZF_AGENT_RUN_ID".into(), serde_json::json!(rid));
            zf_mcp_env_pairs.push(EnvPair {
                key: "ZF_AGENT_RUN_ID".into(),
                value: rid.to_string(),
            });
        }
        if let Some(pid) = spec.parent_run_id {
            obj.insert("ZF_PARENT_RUN_ID".into(), serde_json::json!(pid));
            zf_mcp_env_pairs.push(EnvPair {
                key: "ZF_PARENT_RUN_ID".into(),
                value: pid.to_string(),
            });
        }
    }
    mcp_servers.insert(
        zf_contracts::CORE_UI_MCP_ID.to_string(),
        serde_json::json!({
            "command": zf_bin,
            "args": ["ui-mcp"],
            "env": zf_mcp_env,
            "tool_timeout_sec": 3600,
        }),
    );
    mcp_server_specs.push(McpServerSpec {
        id: zf_contracts::CORE_UI_MCP_ID.to_string(),
        transport: McpTransport::Stdio,
        command: Some(zf_bin.clone()),
        args: vec!["ui-mcp".into()],
        url: None,
        headers: Vec::new(),
        env: zf_mcp_env_pairs,
        priority: true,
    });
    for srv in spec.resolved_mcps {
        if srv.id == "zeroflow-core" || srv.id == zf_contracts::CORE_UI_MCP_ID {
            continue;
        }
        // 运行时 mcp.json key 将命名空间中的 `:` 转为 `__`，避免 CLI 解析或工具白名单冲突
        let server_key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        let env_pairs: Vec<EnvPair> = srv
            .env
            .iter()
            .map(|(k, v)| EnvPair {
                key: k.clone(),
                value: v.clone(),
            })
            .collect();
        let header_pairs: Vec<EnvPair> = srv
            .headers
            .iter()
            .map(|(k, v)| EnvPair {
                key: k.clone(),
                value: v.clone(),
            })
            .collect();
        if srv.transport == "stdio" {
            if let Some(cmd) = &srv.command {
                mcp_servers.insert(
                    server_key.clone(),
                    serde_json::json!({
                        "command": cmd,
                        "args": srv.args,
                        "env": srv.env,
                    }),
                );
                mcp_server_specs.push(McpServerSpec {
                    id: server_key,
                    transport: McpTransport::Stdio,
                    command: Some(cmd.clone()),
                    args: srv.args.clone(),
                    url: None,
                    headers: Vec::new(),
                    env: env_pairs,
                    priority: false,
                });
            }
        } else if let Some(url) = &srv.url {
            mcp_servers.insert(
                server_key.clone(),
                serde_json::json!({
                    "type": srv.transport,
                    "url": url,
                    "headers": srv.headers,
                }),
            );
            let transport = if srv.transport.eq_ignore_ascii_case("sse") {
                McpTransport::Sse
            } else {
                McpTransport::Http
            };
            mcp_server_specs.push(McpServerSpec {
                id: server_key,
                transport,
                command: None,
                args: Vec::new(),
                url: Some(url.clone()),
                headers: header_pairs,
                env: env_pairs,
                priority: false,
            });
        }
    }
    let mcp_json = serde_json::json!({ "mcpServers": mcp_servers });
    fs::write(
        &mcp_config_path,
        serde_json::to_string_pretty(&mcp_json).unwrap_or_default(),
    )?;

    // 2. 先计算禁用/允许工具集合，再生成符合 Claude Code `--settings` 规范的 hooks.json
    // 强制禁用原生交互提问工具；原生子代理默认放开，仅当 security_floor.disallow_native_subagent == true 时禁用；
    // 注意：当 allow_shell == false 时，严禁把 Bash/PowerShell 放入 disallowed_tools，
    // 否则会连同 `Bash(zf *)` 一并封杀！改为仅授予 `Bash(zf *)` + `zf hook pre-tool` 词法白名单双重保护。
    let mut disallowed_tools = spec.eff.disallowed_tools.clone();
    if spec.security_floor.disallow_native_ask {
        for mandatory in ["AskUserQuestion", "ask_user"] {
            if !disallowed_tools.iter().any(|t| t == mandatory) {
                disallowed_tools.push(mandatory.to_string());
            }
        }
    }
    if spec.security_floor.disallow_native_subagent {
        for sub in ["Agent", "Task", "spawn_agent"] {
            if !disallowed_tools.iter().any(|t| t == sub) {
                disallowed_tools.push(sub.to_string());
            }
        }
    }
    if !spec.eff.tools_policy.allow_shell {
        disallowed_tools.retain(|t| !matches!(t.as_str(), "Bash" | "PowerShell" | "shell"));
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
    } else {
        allowed_tools.push("Bash(zf *)".to_string());
        if Path::new(&zf_bin).is_absolute() {
            let norm_bin = zf_bin.replace('\\', "/");
            allowed_tools.push(format!("Bash({norm_bin} *)"));
        }
    }

    let hooks_config_path = root_dir.join("hooks.json");
    let mut hooks_by_event: serde_json::Map<String, serde_json::Value> = serde_json::Map::new();
    let mut hook_specs: Vec<HookSpec> = Vec::new();
    // 2a. 强制注入 ZeroFlow Core 原生实时钩子（所有 Agent 自动启用，不可关闭）
    let core_hooks = [
        (
            "PreToolUse",
            HookEventKind::PreToolUse,
            "*",
            "pre-tool",
            5u32,
        ),
        (
            "SessionStart",
            HookEventKind::SessionStart,
            "startup|clear|resume|compact",
            "session-start",
            5u32,
        ),
        (
            "PreCompact",
            HookEventKind::PreCompact,
            "*",
            "pre-compact",
            5u32,
        ),
        ("Stop", HookEventKind::Stop, "*", "stop", 5u32),
        (
            "PostToolUse",
            HookEventKind::PostToolUse,
            "*",
            "post-tool",
            2u32,
        ),
    ];
    for (event_key, event_kind, matcher, subcmd, timeout_sec) in core_hooks {
        let cmd_line = format_hook_command(&zf_bin, subcmd);
        let entry = serde_json::json!({
            "matcher": matcher,
            "hooks": [{
                "type": "command",
                "command": cmd_line,
                "timeout": timeout_sec,
            }]
        });
        let arr = hooks_by_event
            .entry(event_key.to_string())
            .or_insert_with(|| serde_json::Value::Array(Vec::new()));
        if let Some(vec) = arr.as_array_mut() {
            vec.push(entry);
        }
        hook_specs.push(HookSpec {
            event: event_kind,
            matcher: Some(matcher.to_string()),
            command: zf_bin.clone(),
            args: vec!["hook".into(), subcmd.into()],
            timeout_secs: timeout_sec,
        });
    }
    // 2b. 追加插件或 Agent 自定义命令型 Hook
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
        let event_kind = match event_key {
            "PostToolUse" => HookEventKind::PostToolUse,
            "SessionStart" => HookEventKind::SessionStart,
            "PreCompact" => HookEventKind::PreCompact,
            "Stop" => HookEventKind::Stop,
            _ => HookEventKind::PreToolUse,
        };
        hook_specs.push(HookSpec {
            event: event_kind,
            matcher: Some(matcher.to_string()),
            command: h.command.clone(),
            args: Vec::new(),
            timeout_secs: timeout_sec as u32,
        });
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

    // 3. 装配 Skills（分离 L0 核心技能与 L1 领域技能，确保自定义 Agent 末尾统一追加节点契约与核心铁律）
    let mut skill_roots: Vec<SkillRootSpec> = Vec::new();
    let mut l0_skill_prompts = String::new();
    let mut l1_skill_prompts = String::new();
    for sk in &spec.eff.skills {
        let resolved_item = spec.resolved_skills.iter().find(|s| s.id == *sk);
        let fallback_dir = find_skill_dir_on_disk(
            sk,
            spec.package_root,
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
            let safe_dir_name = sk.replace(':', "__");
            let dest_dir = skills_root.join(&safe_dir_name);
            fs::create_dir_all(&dest_dir)?;
            if let Some(src_dir) = source_dir.as_ref().filter(|d| d.is_dir()) {
                let _ = copy_dir_recursive(src_dir, &dest_dir);
            }
            fs::write(dest_dir.join("SKILL.md"), &content)?;
            skill_roots.push(SkillRootSpec {
                id: safe_dir_name,
                root_dir: skills_root.display().to_string(),
                plugin_dir: dest_dir.display().to_string(),
            });
            let bundled = collect_bundled_skill_resources(&dest_dir, 20);
            let resources_line = if bundled.is_empty() {
                String::new()
            } else {
                format!(
                    "- Bundled Resources (read via absolute path or run scripts via `bash \"<Skill Directory>/<rel>\"`): {}\n",
                    bundled.join(", ")
                )
            };
            let section = format!(
                "\n### Skill: {sk}\n- Skill Directory: `{}`\n{resources_line}{content}\n",
                dest_dir.display()
            );
            if matches!(sk.as_str(), "zf-core" | "zf-orchestrator") {
                l0_skill_prompts.push_str(&section);
            } else {
                l1_skill_prompts.push_str(&section);
            }
        }
    }

    // 4. 三段式组装 System Prompt：
    //    第一段：原样前置选定 Agent（自定义/插件/内置）的系统提示词；
    //    第二段：L1 领域技能正文 + 工作区可选技能渐进索引；
    //    第三段：末尾强制追加 `<zeroflow_node_contract>`（节点目标/交付件/审核/出口/上游/返工/策略/L0 铁律）。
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
        let pkg_candidate = spec
            .package_root
            .map(|p| p.join(agent_ref))
            .filter(|p| p.is_file());
        let direct = spec.templates_and_builtins_root.join(agent_ref);
        let norm_id = normalize_agent_id(agent_ref);
        let fallback = spec
            .templates_and_builtins_root
            .join("builtins")
            .join("agents")
            .join(format!("{norm_id}.md"));
        let orch_fallback = if norm_id == "sub-orchestrator" {
            Some(
                spec.templates_and_builtins_root
                    .join("builtins")
                    .join("agents")
                    .join("orchestrator.md"),
            )
        } else {
            None
        };
        let candidate = pkg_candidate
            .or_else(|| if direct.is_file() { Some(direct) } else { None })
            .or_else(|| if fallback.is_file() { Some(fallback) } else { None })
            .or_else(|| orch_fallback.filter(|p| p.is_file()));
        if let Some(candidate) = candidate {
            let raw = fs::read_to_string(&candidate)?;
            let def = parse_agent_markdown(&raw)?;
            sys_prompt.push_str(&def.system_prompt);
            sys_prompt.push('\n');
        }
    }

    if !l1_skill_prompts.is_empty() {
        sys_prompt.push_str(&l1_skill_prompts);
    }
    if !spec.available_extra_skills.is_empty() {
        sys_prompt.push_str("\n<available_skills>\n以下为工作区/插件池中可按需读取的扩展技能（仅命中触发条件时再按路径读取对应 SKILL.md）：\n");
        for hint in spec.available_extra_skills {
            let desc = if hint.description.trim().is_empty() {
                "按需调用该领域技能"
            } else {
                hint.description.trim()
            };
            if let Some(p) = hint.path.as_deref().filter(|s| !s.trim().is_empty()) {
                sys_prompt.push_str(&format!("- `{}`: {} (path: `{}`)\n", hint.id, desc, p));
            } else {
                sys_prompt.push_str(&format!("- `{}`: {}\n", hint.id, desc));
            }
        }
        sys_prompt.push_str("</available_skills>\n");
    }

    // 第三段：末尾强制追加 <zeroflow_node_contract>
    let contract_block = render_node_contract_section(&spec, &l0_skill_prompts);
    if !contract_block.is_empty() {
        sys_prompt.push('\n');
        sys_prompt.push_str(&contract_block);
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
    merged_env
        .entry("ZF_APPROVAL_HOT_WAIT_MS".into())
        .or_insert_with(|| "120000".into());
    merged_env.insert("ZF_SOCKET".into(), spec.socket_endpoint.to_string());
    merged_env.insert("ZF_RUN_TOKEN".into(), spec.run_token.to_string());
    merged_env.insert("ZF_FLOW_ID".into(), spec.flow_id.to_string());
    merged_env.insert("ZF_NODE_ID".into(), spec.node_key.to_string());
    merged_env.insert("ZF_BIN".into(), zf_bin.clone());
    merged_env.insert(
        "ZF_ALLOW_SHELL".into(),
        if spec.eff.tools_policy.allow_shell { "1" } else { "0" }.into(),
    );
    if let Some(rid) = spec.agent_run_id {
        merged_env.insert("ZF_AGENT_RUN_ID".into(), rid.to_string());
    }
    if let Some(pid) = spec.parent_run_id {
        merged_env.insert("ZF_PARENT_RUN_ID".into(), pid.to_string());
    }
    merged_env.insert("ZF_STAGE_DIR".into(), stage_dir.display().to_string());
    merged_env.insert("ZF_SKILLS_DIR".into(), skills_root.display().to_string());
    merged_env.insert("ZF_EXECENV_DIR".into(), root_dir.display().to_string());
    if let Some(pkg_root) = spec.package_root {
        merged_env.insert("ZF_PACKAGE_ROOT".into(), pkg_root.display().to_string());
    }
    merged_env.insert(
        "ZF_WORKSPACE".into(),
        spec.workspace_root.display().to_string(),
    );
    merged_env.insert(
        "ZF_READONLY_ZEROFLOW".into(),
        if spec.security_floor.readonly_zeroflow { "1" } else { "0" }.into(),
    );
    merged_env.insert(
        "ZF_DISALLOW_NATIVE_ASK".into(),
        if spec.security_floor.disallow_native_ask { "1" } else { "0" }.into(),
    );
    merged_env.insert(
        "ZF_DISALLOW_NATIVE_SUBAGENT".into(),
        if spec.security_floor.disallow_native_subagent { "1" } else { "0" }.into(),
    );
    merged_env.insert(
        "ZF_PROTECT_SECRETS".into(),
        if spec.security_floor.protect_secrets { "1" } else { "0" }.into(),
    );
    let env: Vec<EnvPair> = merged_env
        .into_iter()
        .map(|(key, value)| EnvPair { key, value })
        .collect();

    let request = ExecRequest {
        cwd: spec.workspace_root.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: spec.eff.model.clone().unwrap_or_default(),
        reasoning_effort: spec.eff.reasoning_effort.clone(),
        binary_path: spec.eff.binary_path.clone(),
        extra_args: spec.eff.extra_args.clone(),
        system_prompt: sys_prompt,
        prompt: spec.prompt,
        attachments: spec.attachments,
        env,
        mcp_servers: mcp_server_specs,
        hooks: hook_specs,
        skill_roots,
        tool_policy: ToolPolicySpec {
            allow_shell: spec.eff.tools_policy.allow_shell,
            allow_file_write: spec.eff.tools_policy.allow_file_write,
            allowed_tools,
            disallowed_tools,
            zf_bin_path: zf_bin,
        },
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

fn render_node_contract_section(spec: &ExecEnvSpec<'_>, l0_skill_prompts: &str) -> String {
    let mut out = String::from("<zeroflow_node_contract>\n");
    if let Some(ctx) = spec.node_contract {
        out.push_str(&format!(
            "## 节点身份\n- flow_id: `{}` | node_key: `{}` ({}) | kind: `{}` | 角色: `{}`\n",
            spec.flow_id, spec.node_key, ctx.node_title, ctx.node_kind, ctx.role_label
        ));
        if ctx.workflow_goal.is_some()
            || ctx.node_goal.is_some()
            || !ctx.acceptance_criteria.is_empty()
            || ctx.prompt_brief.is_some()
        {
            out.push_str("\n## 目标与验收标准\n");
            if let Some(wg) = ctx.workflow_goal.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("- 工作流总目标：{}\n", wg.trim()));
            }
            if let Some(ng) = ctx.node_goal.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("- 当前节点目标：{}\n", ng.trim()));
            }
            if !ctx.acceptance_criteria.is_empty() {
                out.push_str("- 验收标准：\n");
                for c in &ctx.acceptance_criteria {
                    out.push_str(&format!("  - {}\n", c.trim()));
                }
            }
            if let Some(brief) = ctx.prompt_brief.as_deref().filter(|s| !s.trim().is_empty()) {
                out.push_str(&format!("- 节点补充要求：{}\n", brief.trim()));
            }
        }
        if !ctx.artifacts.is_empty() {
            out.push_str("\n## 声明交付件清单\n");
            for a in &ctx.artifacts {
                let req_tag = if a.required { "必填" } else { "可选" };
                let rev_tag = if a.review_required { " · 需人工审核" } else { "" };
                let desc = a
                    .description
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!("：{}", s.trim()))
                    .unwrap_or_default();
                let tpl = a
                    .template
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!(" | 模板: `{s}`"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- `{}` (`{}`, {req_tag}{rev_tag}) -> `{}`{tpl}{desc}\n",
                    a.name, a.artifact_type, a.path
                ));
            }
            out.push_str("- 登记命令：`zf artifact register --name <name> (--from <file> | --stdin | --content <text> | --from-git)`\n");
        }
        if ctx.human_review_required && !ctx.human_review_artifacts.is_empty() {
            let ask_rev_cmd = if ctx.supports_ui_mcp {
                "`zf_review_request`（或 `zf review request`）"
            } else {
                "`zf review request --artifact <name>`"
            };
            out.push_str(&format!(
                "\n## 人工审核要求\n- 必须由你主动调用 {ask_rev_cmd} 发起审核并取得匹配最新版本的 `approved` 审核交付件（工具不会在节点完成时自动发起审核）。\n- 需审核交付件：{}\n",
                ctx.human_review_artifacts.join(", ")
            ));
            if !ctx.human_review_checklist.is_empty() {
                out.push_str("- 评审核对清单：\n");
                for item in &ctx.human_review_checklist {
                    out.push_str(&format!("  - {}\n", item.trim()));
                }
            }
        }
        if ctx.supports_ui_mcp {
            out.push_str("\n## 人机交互工具\n- 优先直接调用 `zeroflow-ui` MCP 提供的 3 个交互工具（`mcp__zeroflow-ui__zf_ask`、`mcp__zeroflow-ui__zf_review_request`、`mcp__zeroflow-ui__zf_permission_request`），用于向人类提问、发起产物评审或申请权限。\n- 重要回退：若当前模型或代理通道未暴露 `mcp__zeroflow-ui__*` 工具，**切勿仅在对话纯文本里直接向用户提问**；必须立即在 Bash 中执行 `zf ask \"<清晰问句>\" -H \"<短标题>\" -o \"选项A（推荐）:说明\" -o \"选项B:说明\"`（或 `zf review request --artifact <name>`），该 CLI 同样会弹出桌面端交互卡片并阻塞等待人类回答。\n");
        } else {
            out.push_str("\n## 人机交互工具\n- 需要向人类提问或发起产物评审时，**切勿仅在对话纯文本里直接向用户提问**；必须立即在 Bash 中执行 `zf ask \"<清晰问句>\" -H \"<短标题>\" -o \"选项A（推荐）:说明\" -o \"选项B:说明\"`（或 `zf review request --artifact <name>`），该 CLI 会弹出桌面端交互卡片并阻塞等待人类回答。\n");
        }
        if !ctx.outputs.is_empty() {
            out.push_str("\n## 合法出口\n");
            for o in &ctx.outputs {
                out.push_str(&format!("- `{}` (`{}`): {}\n", o.id, o.kind, o.label));
            }
        }
    }

    if !spec.eff.tools_policy.allow_shell || !spec.eff.tools_policy.allow_file_write {
        out.push_str("\n## 工具访问策略\n");
        if !spec.eff.tools_policy.allow_shell {
            out.push_str("- 当前处于受限 `zf-only` 模式（`allow_shell=false`）：仅允许执行单条 `zf` CLI 命令（支持单引号 heredoc `<< 'EOF'` 传入 `--stdin`），严禁其他 Shell 命令或管道/链式拼接。\n");
        }
        if !spec.eff.tools_policy.allow_file_write {
            out.push_str("- 当前 Agent 策略禁止直接修改工作区业务代码文件。\n");
        }
    }

    if !spec.upstream_recall_hints.is_empty() {
        out.push_str("\n## 上游可召回交付件\n");
        for h in spec.upstream_recall_hints {
            out.push_str(&format!("- {h}\n"));
        }
        out.push_str("- 读取命令：`zf artifact read --mode summary|section|full|diff --target <node.artifact>`\n");
    }
    if let Some(rework) = spec.rework_context {
        out.push_str("\n## 返工与评审批注上下文\n");
        out.push_str(rework);
        out.push('\n');
    }

    // 上下文工程与跨会话恢复纪律
    out.push_str("\n## 上下文与恢复纪律\n");
    out.push_str("- 跨会话恢复或上下文压缩后，先执行 `zf resume` 核对已完成禁重跑清单、最近裁决与推荐下一步；\n");
    out.push_str("- 按需通过 `zf artifact read --mode summary|section` 渐进读取上游产物，禁止全文倾倒污染上下文；\n");
    out.push_str("- 重要自主裁决与延后次要项请用 `zf ledger add --kind ruling|deferred_minor --summary \"...\"` 记账；上下文偏满或暂停前执行 `zf checkpoint create --trigger context_pressure --summary \"...\"`。\n");

    // 注入经验证生效的 RSI Playbook 历史实战经验（严格 ≤1500 字节防上下文膨胀）
    if !spec.playbook_lessons.is_empty() {
        let mut pb_buf = String::from("\n## 历史实战经验（RSI Playbook）\n");
        let mut used = 0usize;
        for lesson in spec.playbook_lessons {
            let entry = format!("- **{}**：{}\n", lesson.rule_title.trim(), lesson.rule_body.trim());
            if used + entry.len() > 1500 && used > 0 {
                break;
            }
            used += entry.len();
            pb_buf.push_str(&entry);
        }
        out.push_str(&pb_buf);
    }

    if !l0_skill_prompts.trim().is_empty() {
        out.push_str(l0_skill_prompts);
    }

    if let Some(ctx) = spec.node_contract {
        if ctx.node_key_is_root_orch() {
            out.push_str("\n## 收口提示\n- 顶层 `end` 节点完成后，执行 `zf flow archive --summary \"<总结>\"` 归档。\n");
        } else {
            out.push_str("\n## 收口提示\n- 完成任务并登记全部必填交付件（以及完成必要人工审核）后，主动执行 `zf node finish --output <id> --summary \"<总结>\"`；检查未通过将被打回（退出码 3）。\n");
        }
    }
    out.push_str("</zeroflow_node_contract>\n");
    out
}

impl NodeContractContext {
    fn node_key_is_root_orch(&self) -> bool {
        self.role_label == "root_orchestrator"
    }
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

fn find_skill_dir_on_disk(
    skill_id: &str,
    package_root: Option<&Path>,
    workspace_root: &Path,
    builtins_root: &Path,
) -> Option<PathBuf> {
    let (_, local_skill_id) = zf_contracts::split_namespaced_id(skill_id);
    let mut candidates = Vec::new();
    // 1. Flow 绑定插件包自带技能优先（兼容命名空间 `<plugin>:<skill>` 与本地短名）
    if let Some(pkg) = package_root {
        candidates.push(pkg.join("skills").join(local_skill_id));
        if local_skill_id != skill_id {
            candidates.push(pkg.join("skills").join(skill_id));
        }
    }
    // 2. 工作区级覆写技能
    candidates.push(workspace_root.join(".agents").join("skills").join(local_skill_id));
    // 3. 全局 $ZF_HOME / ~/.zeroflow / ~/.agents
    if let Some(zf_home) = std::env::var_os("ZEROFLOW_HOME").map(PathBuf::from) {
        candidates.push(zf_home.join("skills").join(local_skill_id));
    }
    if let Some(home) = user_home_dir() {
        candidates.push(home.join(".zeroflow").join("skills").join(local_skill_id));
        candidates.push(home.join(".agents").join("skills").join(local_skill_id));
    }
    // 4. ZeroFlow Core 内置核心技能（zf-core / zf-orchestrator）
    candidates.push(builtins_root.join("builtins").join("skills").join(local_skill_id));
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
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if is_executable_skill_file(&to) {
                    if let Ok(meta) = fs::metadata(&to) {
                        let mut perms = meta.permissions();
                        perms.set_mode(0o755);
                        let _ = fs::set_permissions(&to, perms);
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn is_executable_skill_file(path: &Path) -> bool {
    let norm = path.to_string_lossy().replace('\\', "/");
    if norm.contains("/scripts/") || norm.ends_with(".sh") {
        return true;
    }
    if let Ok(mut f) = fs::File::open(path) {
        use std::io::Read;
        let mut head = [0u8; 2];
        if f.read(&mut head).ok() == Some(2) && head == *b"#!" {
            return true;
        }
    }
    false
}

/// 收集 Skill 目录下除 `SKILL.md` 外的附属资源相对路径（scripts/、references/、prompts/、templates/ 等）。
fn collect_bundled_skill_resources(skill_dir: &Path, limit: usize) -> Vec<String> {
    fn walk(root: &Path, cur: &Path, out: &mut Vec<String>, limit: usize) {
        if out.len() >= limit {
            return;
        }
        let Ok(rd) = fs::read_dir(cur) else {
            return;
        };
        let mut paths: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        paths.sort();
        for p in paths {
            if out.len() >= limit {
                return;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            if p.is_dir() {
                walk(root, &p, out, limit);
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(root) {
                    let rel_posix = rel.to_string_lossy().replace('\\', "/");
                    if rel_posix != "SKILL.md" {
                        out.push(rel_posix);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(skill_dir, skill_dir, &mut out, limit);
    out
}

fn format_hook_command(zf_bin: &str, event_subcmd: &str) -> String {
    let bin_norm = if cfg!(windows) {
        zf_bin.replace('\\', "/")
    } else {
        zf_bin.to_string()
    };
    if bin_norm.contains(' ') {
        format!("\"{bin_norm}\" hook {event_subcmd}")
    } else {
        format!("{bin_norm} hook {event_subcmd}")
    }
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
            mcp: vec!["zeroflow-ui".into(), "github".into()],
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
        let contract = NodeContractContext {
            node_title: "需求澄清".into(),
            node_kind: "task".into(),
            role_label: "executor".into(),
            workflow_goal: Some("完成高质量 PRD".into()),
            node_goal: Some("消除需求歧义".into()),
            acceptance_criteria: vec!["PRD 获得人类审核通过".into()],
            prompt_brief: Some("优先澄清边界条件".into()),
            artifacts: vec![NodeContractArtifact {
                name: "prd".into(),
                artifact_type: "markdown".into(),
                path: "review/prd.md".into(),
                required: true,
                review_required: true,
                description: Some("产品需求文档".into()),
                template: Some("templates/prd.md".into()),
            }],
            human_review_required: true,
            human_review_artifacts: vec!["prd".into()],
            human_review_checklist: vec!["场景完整".into()],
            outputs: vec![NodeContractOutput {
                id: "next".into(),
                label: "下一步".into(),
                kind: "next".into(),
            }],
            supports_ui_mcp: true,
        };
        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: dir.path(),
            templates_and_builtins_root: dir.path(),
            package_root: None,
            socket_endpoint: "pipe://test",
            run_token: "tok-123",
            flow_id: "f1",
            node_key: "clarify",
            agent_run_id: Some("zfa-run1"),
            parent_run_id: Some("zfa-orch1"),
            eff: &eff,
            security_floor: &SecurityFloor::default(),
            resolved_skills: &[ResolvedSkillContent {
                id: "custom-skill".into(),
                content_md: "# Custom Skill Guide".into(),
                source_dir: None,
            }],
            available_extra_skills: &[AvailableSkillHint {
                id: "sp-systematic-debugging".into(),
                description: "Use when encountering any bug or test failure before proposing fixes".into(),
                path: Some("skills/sp-systematic-debugging/SKILL.md".into()),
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
            attachments: Vec::new(),
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: Some(&contract),
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 10_000,
        })
        .unwrap();

        for banned in ["AskUserQuestion", "ask_user"] {
            assert!(prep.request.tool_policy.disallowed_tools.iter().any(|t| t == banned));
        }
        // allow_shell=false 时不能封杀 Bash，而是细粒度放行 Bash(zf *)
        assert!(!prep.request.tool_policy.disallowed_tools.iter().any(|t| t == "Bash"));
        assert!(!prep.request.tool_policy.disallowed_tools.iter().any(|t| t == "Agent"));
        assert!(!prep.request.tool_policy.disallowed_tools.iter().any(|t| t == "Task"));
        assert!(!prep.request.tool_policy.disallowed_tools.iter().any(|t| t == "spawn_agent"));
        assert_eq!(prep.request.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(prep.request.binary_path.as_deref(), Some("C:/bin/claude.exe"));
        assert_eq!(prep.request.extra_args, vec!["--max-turns", "5"]);

        // 三段式顺序：自定义提示词 < L1 Skill < <zeroflow_node_contract>
        let pos_custom = prep.request.system_prompt.find("自定义 Agent 系统提示词").unwrap();
        let pos_l1 = prep.request.system_prompt.find("Custom Skill Guide").unwrap();
        let pos_contract = prep.request.system_prompt.find("<zeroflow_node_contract>").unwrap();
        assert!(pos_custom < pos_l1 && pos_l1 < pos_contract);
        assert!(prep.request.system_prompt.contains("消除需求歧义"));
        assert!(prep.request.system_prompt.contains("zf_review_request"));
        assert!(prep.request.system_prompt.contains("zf ask"));
        assert!(prep.request.system_prompt.contains("zf node finish"));
        assert!(prep.request.system_prompt.contains("<available_skills>"));
        assert!(prep.request.system_prompt.contains("sp-systematic-debugging"));
        assert!(prep.request.system_prompt.contains("Skill Directory:"));
        assert!(prep.request.env.iter().any(|e| e.key == "ZF_SKILLS_DIR"));
        assert!(prep.request.env.iter().any(|e| e.key == "ZF_EXECENV_DIR"));
        assert!(prep.request.env.iter().any(|e| e.key == "CUSTOM_ENV" && e.value == "ok"));
        assert!(prep.request.env.iter().any(|e| e.key == "ZF_ALLOW_SHELL" && e.value == "0"));
        assert!(prep
            .request
            .env
            .iter()
            .any(|e| e.key == "ZF_APPROVAL_HOT_WAIT_MS" && e.value == "120000"));

        let mcp_raw = fs::read_to_string(&prep.mcp_config_path).unwrap();
        assert!(mcp_raw.contains("zeroflow-ui"));
        assert!(mcp_raw.contains("\"ui-mcp\""));
        assert!(!mcp_raw.contains("zeroflow-core"));
        assert!(mcp_raw.contains("ZF_RUN_TOKEN"));
        assert!(mcp_raw.contains("github"));

        let hooks_raw = fs::read_to_string(&prep.hooks_config_path).unwrap();
        assert!(hooks_raw.contains("PreToolUse"));
        assert!(hooks_raw.contains("SessionStart"));
        assert!(hooks_raw.contains("startup|clear|resume|compact"));
        assert!(hooks_raw.contains("PreCompact"));
        assert!(hooks_raw.contains("Stop"));
        assert!(hooks_raw.contains("PostToolUse"));
        assert!(hooks_raw.contains("hook pre-tool"));
        assert!(hooks_raw.contains("hook session-start"));
        assert!(hooks_raw.contains("hook pre-compact"));
        assert!(hooks_raw.contains("hook stop"));
        assert!(hooks_raw.contains("hook post-tool"));
        assert!(!prep.root_dir.join("zeroflow-guard.json").exists());
        assert!(hooks_raw.contains("echo checking"));
        assert!(hooks_raw.contains("\"permissions\""));
        assert!(hooks_raw.contains("mcp__zeroflow-ui__*"));
        assert!(hooks_raw.contains("mcp__github__*"));
        assert!(hooks_raw.contains("\"Read\""));
        assert!(hooks_raw.contains("\"Edit\""));
        let parsed_hooks: serde_json::Value = serde_json::from_str(&hooks_raw).unwrap();
        // 公共 hooks.json 不应混入 Claude 运行时私有 env 策略（如 ENABLE_TOOL_SEARCH）
        assert!(parsed_hooks.get("env").is_none());
        let allow_list = parsed_hooks["permissions"]["allow"].as_array().unwrap();
        assert!(!allow_list.iter().any(|v| v.as_str() == Some("Bash")));
        assert!(allow_list.iter().any(|v| v.as_str() == Some("Bash(zf *)")));
        assert!(allow_list.iter().any(|v| v.as_str() == Some("Agent")));
        assert!(allow_list.iter().any(|v| v.as_str() == Some("Task")));
    }
}

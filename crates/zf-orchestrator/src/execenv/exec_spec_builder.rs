//! 结构化执行请求与上下文审计清单构建器（零私有格式文件，原子写入 `context-manifest.json`）。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zf_contracts::agent::{normalize_agent_id, parse_agent_markdown, AgentHookKind};
use zf_contracts::zeroflow_runtime::types::{
    EnvPair, HookCapabilities, HookEventKind, HookSpec, InteractionMode, McpServerSpec,
    McpTransport, SessionOpenSpec, SkillDeliveryMode, SkillRootSpec, ToolPolicySpec, TurnRequest,
};

use super::context_assembler::{assemble_context, ContextAssembleInput, ContextLayerBytes};
use super::skill_bundle::build_skill_bundle;
use super::{ExecEnvError, ExecEnvSpec, PreparedExecEnv};
use crate::session_handoff::{
    materialize_handoff_persistent_with_items, write_codex_handoff_inject_file, ManifestHandoffInfo,
};

/// 审计清单中的单条技能记录（严格标记 `inlined: false`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestSkillEntry {
    pub id: String,
    pub mandatory: bool,
    pub inlined: bool,
    pub skill_md_path: Option<String>,
    pub bundled_resources: Vec<String>,
}

/// 审计清单中的单条 Hook 记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestHookEntry {
    pub event: String,
    pub matcher: Option<String>,
    pub command: String,
    pub args: Vec<String>,
    pub timeout_secs: u32,
}

/// 节点执行上下文审计清单（持久化于 `<stage_dir>/context-manifest.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextManifest {
    pub schema_version: u32,
    pub flow_id: String,
    pub node_key: String,
    pub runtime_id: String,
    pub is_resume: bool,
    pub agent_source_path: String,
    pub system_prompt_bytes: usize,
    pub layers: ContextLayerBytes,
    pub skills: Vec<ManifestSkillEntry>,
    pub skipped_skills: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub artifacts_injected: Vec<String>,
    pub hooks: Vec<ManifestHookEntry>,
    pub skill_delivery: String,
    pub degradations: Vec<String>,
    /// 可选的跨运行时交接审计信息（仅在本次调用触发双轨交接时写入）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<ManifestHandoffInfo>,
    /// 本次装配 L2 系统提示词所用的模板版本短哈希（BLAKE3 前 12 位）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template_version: Option<String>,
}

/// 装配隔离执行环境、双形态 Skill 挂载包、结构化 `ExecRequest` 与审计清单。
pub fn prepare_exec_env(spec: ExecEnvSpec<'_>) -> Result<PreparedExecEnv, ExecEnvError> {
    let uid = &uuid::Uuid::new_v4().simple().to_string()[..10];
    let root_dir = std::env::temp_dir().join(format!("zf-execenv-{uid}"));
    let stage_dir = root_dir.join("stage");
    fs::create_dir_all(&stage_dir)?;

    let zf_bin = resolve_zf_binary(spec.templates_and_builtins_root);

    // 1. 构建双形态无污染 Skill 挂载包（flat/ + plugin/）
    let built_bundle = build_skill_bundle(
        &stage_dir,
        &spec.eff.skills,
        spec.resolved_skills,
        spec.package_root,
        spec.workspace_root,
        spec.templates_and_builtins_root,
    )?;
    let skill_roots: Vec<SkillRootSpec> = if built_bundle.skills.is_empty() {
        Vec::new()
    } else {
        vec![built_bundle.root_spec.clone()]
    };

    // 2. 解析 Agent 角色身份正文与精确来源路径
    let (agent_persona_md, agent_source_path) = resolve_agent_persona(&spec)?;

    // 3. 纯函数装配 4 层上下文（全渐进披露、零正文内联、严格字节预算与恢复态分流）
    let is_resume = spec
        .resume_session_id
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let assembled = assemble_context(&ContextAssembleInput {
        flow_id: spec.flow_id,
        node_key: spec.node_key,
        agent_persona_md: &agent_persona_md,
        node_contract: spec.node_contract,
        capabilities: &spec.runtime_capabilities,
        allow_shell: spec.eff.tools_policy.allow_shell,
        allow_file_write: spec.eff.tools_policy.allow_file_write,
        mandatory_skills: &built_bundle.skills,
        available_extra_skills: spec.available_extra_skills,
        upstream_recall_hints: spec.upstream_recall_hints,
        rework_context: spec.rework_context,
        playbook_lessons: spec.playbook_lessons,
        is_resume,
        role: spec.role,
        session_reminders: spec.session_reminders,
    });

    // 4. 按 RuntimeCapability.supports_mcp 构造纯结构化 MCP Servers（zeroflow-ui 标 priority=true，第三方去重清洗）
    let mcp_server_specs = build_mcp_server_specs(&spec, &stage_dir, &zf_bin);

    // 5. 构造纯结构化工具安全策略（allow_shell=false 时绝不封杀 Bash，而是放行 Bash(zf *)）
    let tool_policy = build_tool_policy(&spec, &mcp_server_specs, &zf_bin);

    // 6. 严格按 RuntimeCapability.hooks 裁剪构造纯结构化 Hooks
    let hook_specs = build_hook_specs(&spec, &zf_bin);

    // 6.5 若携带跨运行时交接载荷，则持久化落盘 0o600 只读快照并按需写入 Codex 原生注入载荷
    let (final_prompt, manifest_handoff) = if let Some(payload) = spec.handoff.as_ref() {
        let (handoff_text, info, updated_items) =
            materialize_handoff_persistent_with_items(payload, spec.flow_id, spec.node_key)?;
        let merged = if spec.prompt.is_empty() {
            handoff_text
        } else {
            format!("{handoff_text}\n\n{}", spec.prompt)
        };
        if let Some(items) = updated_items.as_deref().filter(|arr| !arr.is_empty()) {
            let rt_lower = spec.eff.runtime.to_ascii_lowercase();
            if rt_lower.contains("codex") {
                let _ = write_codex_handoff_inject_file(&stage_dir, items, &spec.prompt, &merged);
            }
        }
        (merged, Some(info))
    } else {
        (spec.prompt.clone(), None)
    };

    // 7. 计算并原子落盘 <stage_dir>/context-manifest.json
    let manifest_path = stage_dir.join("context-manifest.json");
    let skill_delivery = match spec.runtime_capabilities.skill_delivery {
        SkillDeliveryMode::NativeRoots => "native-roots".to_string(),
        SkillDeliveryMode::PromptIndexOnly => "prompt-index-only".to_string(),
    };

    let mut manifest_skills: Vec<ManifestSkillEntry> = built_bundle
        .skills
        .iter()
        .map(|sk| ManifestSkillEntry {
            id: sk.id.clone(),
            mandatory: true,
            inlined: false,
            skill_md_path: Some(sk.skill_md_path.display().to_string()),
            bundled_resources: sk.bundled_resources.clone(),
        })
        .collect();
    for extra in spec.available_extra_skills {
        manifest_skills.push(ManifestSkillEntry {
            id: extra.id.clone(),
            mandatory: false,
            inlined: false,
            skill_md_path: extra.path.clone(),
            bundled_resources: Vec::new(),
        });
    }

    let manifest_hooks: Vec<ManifestHookEntry> = hook_specs
        .iter()
        .map(|h| ManifestHookEntry {
            event: hook_event_label(h.event).to_string(),
            matcher: h.matcher.clone(),
            command: h.command.clone(),
            args: h.args.clone(),
            timeout_secs: h.timeout_secs,
        })
        .collect();

    let manifest_mcp_servers: Vec<String> = mcp_server_specs.iter().map(|m| m.id.clone()).collect();

    let manifest = ContextManifest {
        schema_version: 1,
        flow_id: spec.flow_id.to_string(),
        node_key: spec.node_key.to_string(),
        runtime_id: spec.eff.runtime.clone(),
        is_resume,
        agent_source_path,
        system_prompt_bytes: assembled.system_prompt.len(),
        layers: assembled.layer_bytes,
        skills: manifest_skills,
        skipped_skills: built_bundle.skipped_skills,
        mcp_servers: manifest_mcp_servers,
        artifacts_injected: assembled.artifacts_injected,
        hooks: manifest_hooks,
        skill_delivery,
        degradations: Vec::new(),
        handoff: manifest_handoff,
        template_version: assembled.template_version,
    };
    write_manifest_atomic(&manifest_path, &manifest)?;

    // 8. 合并环境变量（先用户/层配置 env，再注入 zf 所在目录到 PATH，最后锁定 ZF_* 系统变量）
    let env = build_merged_env(
        &spec,
        &root_dir,
        &stage_dir,
        &built_bundle.root_spec.root_dir,
        &manifest_path,
        &zf_bin,
    );

    let extra_options =
        crate::orchestrator_runtime_v3::filter_real_extra_options(&spec.extra_options);
    let open_spec = SessionOpenSpec {
        cwd: spec.workspace_root.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: spec.eff.model.clone().unwrap_or_default(),
        reasoning_effort: spec.eff.reasoning_effort.clone(),
        permission_mode: None,
        interaction_mode: InteractionMode::Default,
        extra_options: extra_options.clone(),
        binary_path: spec.eff.binary_path.clone(),
        extra_args: spec.eff.extra_args.clone(),
        system_prompt: assembled.system_prompt,
        env,
        mcp_servers: mcp_server_specs,
        hooks: hook_specs,
        skill_roots,
        tool_policy,
        resume_session_id: spec.resume_session_id,
    };

    let turn_request = TurnRequest {
        prompt: final_prompt,
        attachments: spec.attachments,
        model_override: None,
        reasoning_effort_override: None,
        permission_mode_override: None,
        interaction_mode_override: None,
        extra_options_override: extra_options,
        system_note: None,
    };

    Ok(PreparedExecEnv {
        root_dir,
        stage_dir,
        manifest_path,
        manifest,
        open_spec,
        turn_request,
    })
}

/// 将运行时发射的 `CapabilityDegraded` 原因原子追加写回 `context-manifest.json`（自动去重）。
pub fn append_manifest_degradation(manifest_path: &Path, reason: &str) -> Result<(), ExecEnvError> {
    let trimmed = reason.trim();
    if trimmed.is_empty() || !manifest_path.is_file() {
        return Ok(());
    }
    let raw = fs::read_to_string(manifest_path)?;
    let mut manifest: ContextManifest = match serde_json::from_str(&raw) {
        Ok(m) => m,
        Err(_) => return Ok(()),
    };
    if !manifest.degradations.iter().any(|d| d == trimmed) {
        manifest.degradations.push(trimmed.to_string());
        write_manifest_atomic(manifest_path, &manifest)?;
    }
    Ok(())
}

fn write_manifest_atomic(manifest_path: &Path, manifest: &ContextManifest) -> Result<(), ExecEnvError> {
    let payload = serde_json::to_string_pretty(manifest).unwrap_or_else(|_| "{}".into());
    let tmp_path = manifest_path.with_extension("json.tmp");
    fs::write(&tmp_path, payload)?;
    fs::rename(&tmp_path, manifest_path)?;
    Ok(())
}

fn resolve_agent_persona(spec: &ExecEnvSpec<'_>) -> Result<(String, String), ExecEnvError> {
    if let Some(override_sp) = spec
        .eff
        .system_prompt_override
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        return Ok((override_sp.trim().to_string(), "override:inline".to_string()));
    }
    if let Some(agent_ref) = &spec.eff.agent {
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
            return Ok((def.system_prompt, candidate.display().to_string()));
        }
    }
    Ok((String::new(), "none".to_string()))
}

fn build_mcp_server_specs(
    spec: &ExecEnvSpec<'_>,
    stage_dir: &Path,
    zf_bin: &str,
) -> Vec<McpServerSpec> {
    // 当前运行时不支持 MCP 时诚实裁剪，不注入任何 MCP Server
    if !spec.runtime_capabilities.supports_mcp {
        return Vec::new();
    }

    let mut mcp_server_specs = Vec::new();
    let mut seen_keys = HashSet::new();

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
    ];
    if let Some(rid) = spec.agent_run_id {
        zf_mcp_env_pairs.push(EnvPair {
            key: "ZF_AGENT_RUN_ID".into(),
            value: rid.to_string(),
        });
    }
    if let Some(pid) = spec.parent_run_id {
        zf_mcp_env_pairs.push(EnvPair {
            key: "ZF_PARENT_RUN_ID".into(),
            value: pid.to_string(),
        });
    }

    // 注入核心 zeroflow-ui MCP（标记 priority=true，禁止被用户同名 MCP 覆盖）
    let core_ui_id = zf_contracts::CORE_UI_MCP_ID.to_string();
    seen_keys.insert(core_ui_id.clone());
    mcp_server_specs.push(McpServerSpec {
        id: core_ui_id,
        transport: McpTransport::Stdio,
        command: Some(zf_bin.to_string()),
        args: vec!["ui-mcp".into()],
        url: None,
        headers: Vec::new(),
        env: zf_mcp_env_pairs.clone(),
        priority: true,
    });

    // 若宿主存在活跃插件工具，注入受控 zeroflow-plugins MCP（标记 priority=true，禁止用户同名覆盖）
    if spec.inject_plugin_mcp {
        let core_plugins_id = zf_contracts::CORE_PLUGINS_MCP_ID.to_string();
        seen_keys.insert(core_plugins_id.clone());
        mcp_server_specs.push(McpServerSpec {
            id: core_plugins_id,
            transport: McpTransport::Stdio,
            command: Some(zf_bin.to_string()),
            args: vec!["plugin-mcp".into()],
            url: None,
            headers: Vec::new(),
            env: zf_mcp_env_pairs,
            priority: true,
        });
    }

    for srv in spec.resolved_mcps {
        if srv.id == "zeroflow-core"
            || srv.id == zf_contracts::CORE_UI_MCP_ID
            || srv.id == zf_contracts::CORE_PLUGINS_MCP_ID
            || zf_contracts::is_core_mcp_id(&srv.id)
        {
            continue;
        }
        // 将命名空间中的 `:` 清洗为 `__` 并仅在确认条目有效且准备写入时登记去重键，避免前方无效条目抢占 key
        let server_key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        if zf_contracts::is_core_mcp_id(&server_key) || seen_keys.contains(&server_key) {
            continue;
        }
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
            if let Some(cmd) = srv.command.as_deref().filter(|s| !s.trim().is_empty()) {
                if seen_keys.insert(server_key.clone()) {
                    mcp_server_specs.push(McpServerSpec {
                        id: server_key,
                        transport: McpTransport::Stdio,
                        command: Some(cmd.to_string()),
                        args: srv.args.clone(),
                        url: None,
                        headers: Vec::new(),
                        env: env_pairs,
                        priority: false,
                    });
                }
            }
        } else if let Some(url) = srv.url.as_deref().filter(|s| !s.trim().is_empty()) {
            let transport = if srv.transport.eq_ignore_ascii_case("sse") {
                McpTransport::Sse
            } else {
                McpTransport::Http
            };
            if seen_keys.insert(server_key.clone()) {
                mcp_server_specs.push(McpServerSpec {
                    id: server_key,
                    transport,
                    command: None,
                    args: Vec::new(),
                    url: Some(url.to_string()),
                    headers: header_pairs,
                    env: env_pairs,
                    priority: false,
                });
            }
        }
    }

    mcp_server_specs
}

fn build_tool_policy(
    spec: &ExecEnvSpec<'_>,
    mcp_servers: &[McpServerSpec],
    zf_bin: &str,
) -> ToolPolicySpec {
    // 当 allow_shell == false 时严禁把 Bash/PowerShell 放入 disallowed_tools，
    // 否则会连同 `Bash(zf *)` 一并封杀；改为仅授予 `Bash(zf *)` + `zf hook pre-tool` 词法白名单双重保护。
    let mut disallowed_tools = spec.eff.disallowed_tools.clone();
    if spec.security_floor.disallow_native_ask {
        for mandatory in zf_contracts::hook_rules::NATIVE_ASK_TOOLS {
            if !disallowed_tools.iter().any(|t| t == mandatory) {
                disallowed_tools.push((*mandatory).to_string());
            }
        }
    }
    if spec.security_floor.disallow_native_subagent {
        for tool in zf_contracts::hook_rules::NATIVE_SUBAGENT_TOOLS {
            if !disallowed_tools.iter().any(|t| t.eq_ignore_ascii_case(tool)) {
                disallowed_tools.push((*tool).to_string());
            }
        }
    }
    if !spec.eff.tools_policy.allow_shell {
        disallowed_tools.retain(|t| !matches!(t.as_str(), "Bash" | "PowerShell" | "shell"));
    }
    let shell_mode = if !spec.eff.tools_policy.allow_shell
        && spec.eff.capabilities.shell_mode == zf_contracts::agent::ShellMode::Full
    {
        zf_contracts::agent::ShellMode::ZfOnly
    } else {
        spec.eff.capabilities.shell_mode
    };
    let write_scope = spec.eff.capabilities.write_scope;
    // ShellMode::None 彻底禁用 Shell；ZfOnly 保留 Bash(zf *) 白名单；Readonly/Isolated/Full 放行并由 Hook 约束
    if shell_mode == zf_contracts::agent::ShellMode::None {
        for sh in ["Bash", "PowerShell", "shell"] {
            if !disallowed_tools.iter().any(|t| t == sh) {
                disallowed_tools.push(sh.to_string());
            }
        }
    }
    // 仅 WriteScope::None 禁用写工具；StageOnly / ScopedPaths 保持可用，由 PreToolUse Hook 执行路径边界锁（根治 D-08）
    if write_scope == zf_contracts::agent::WriteScope::None || !spec.eff.tools_policy.allow_file_write {
        for wr in ["Write", "Edit", "NotebookEdit"] {
            if !disallowed_tools.iter().any(|t| t == wr) {
                disallowed_tools.push(wr.to_string());
            }
        }
    }

    let mut allowed_tools = Vec::new();
    // 仅在运行时支持 MCP 时放行对应 `mcp__*` 工具白名单
    if spec.runtime_capabilities.supports_mcp {
        for srv in mcp_servers {
            allowed_tools.push(format!("mcp__{}", srv.id));
            allowed_tools.push(format!("mcp__{}__*", srv.id));
        }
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
    } else if shell_mode == zf_contracts::agent::ShellMode::ZfOnly {
        allowed_tools.push("Bash(zf *)".to_string());
        if Path::new(zf_bin).is_absolute() {
            let norm_bin = zf_bin.replace('\\', "/");
            allowed_tools.push(format!("Bash({norm_bin} *)"));
        }
    }

    ToolPolicySpec {
        allow_shell: spec.eff.tools_policy.allow_shell,
        allow_file_write: spec.eff.tools_policy.allow_file_write,
        allowed_tools,
        disallowed_tools,
        zf_bin_path: zf_bin.to_string(),
    }
}

fn hook_event_supported(hooks: &HookCapabilities, kind: HookEventKind) -> bool {
    match kind {
        HookEventKind::PreToolUse => hooks.pre_tool_use,
        HookEventKind::PostToolUse => hooks.post_tool_use,
        HookEventKind::SessionStart => hooks.session_start,
        HookEventKind::PreCompact => hooks.pre_compact,
    }
}

fn build_hook_specs(spec: &ExecEnvSpec<'_>, zf_bin: &str) -> Vec<HookSpec> {
    let mut hook_specs = Vec::new();
    let hook_caps = &spec.runtime_capabilities.hooks;

    // 1. ZeroFlow Core 原生实时钩子（严格按 RuntimeCapability.hooks 诚实裁剪）
    //    - PreToolUse 设为 3600s 长审批窗口，防止 Hook 阻塞型人工审批在 5s 被截断
    //    - SessionStart 严格收紧为 "compact|resume|clear"（剔除 startup，避免首轮重复注入上下文）
    let core_hooks = [
        (HookEventKind::PreToolUse, "*", "pre-tool", 3600u32),
        (
            HookEventKind::SessionStart,
            "compact|resume|clear",
            "session-start",
            5u32,
        ),
        (HookEventKind::PreCompact, "*", "pre-compact", 5u32),
        (HookEventKind::PostToolUse, "*", "post-tool", 2u32),
    ];
    for (event_kind, matcher, subcmd, timeout_secs) in core_hooks {
        if !hook_event_supported(hook_caps, event_kind) {
            continue;
        }
        hook_specs.push(HookSpec {
            event: event_kind,
            matcher: Some(matcher.to_string()),
            command: zf_bin.to_string(),
            args: vec!["hook".into(), subcmd.into()],
            timeout_secs,
        });
    }

    // 2. 插件或 Agent 自定义命令型 Hook（同样按运行时支持位裁剪）
    for h in &spec.eff.custom_hooks {
        if !h.enabled || h.kind != AgentHookKind::Command || h.command.trim().is_empty() {
            continue;
        }
        let event_key = if h.event.trim().is_empty() {
            "PreToolUse"
        } else {
            h.event.trim()
        };
        let event_kind = match event_key {
            "PostToolUse" => HookEventKind::PostToolUse,
            "SessionStart" => HookEventKind::SessionStart,
            "PreCompact" => HookEventKind::PreCompact,
            _ => HookEventKind::PreToolUse,
        };
        if !hook_event_supported(hook_caps, event_kind) {
            continue;
        }
        let timeout_secs = h
            .timeout_ms
            .map(|ms| (ms / 1000).max(1) as u32)
            .unwrap_or(30);
        let matcher = if h.matcher.trim().is_empty() {
            "*".to_string()
        } else {
            h.matcher.trim().to_string()
        };
        hook_specs.push(HookSpec {
            event: event_kind,
            matcher: Some(matcher),
            command: h.command.clone(),
            args: Vec::new(),
            timeout_secs,
        });
    }

    hook_specs
}

fn build_merged_env(
    spec: &ExecEnvSpec<'_>,
    root_dir: &Path,
    stage_dir: &Path,
    flat_skills_dir: &str,
    manifest_path: &Path,
    zf_bin: &str,
) -> Vec<EnvPair> {
    let mut merged_env = spec.eff.env.clone();
    if let Some(zf_parent) = Path::new(zf_bin)
        .parent()
        .filter(|_| Path::new(zf_bin).is_absolute())
    {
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
    // 延长 Bash 工具单次命令的执行上限，适配长时构建/测试；各运行时特有环境变量由对应运行时插件自行注入
    merged_env
        .entry("BASH_MAX_TIMEOUT_MS".into())
        .or_insert_with(|| "3600000".into());
    merged_env.insert("ZF_SOCKET".into(), spec.socket_endpoint.to_string());
    merged_env.insert("ZF_RUN_TOKEN".into(), spec.run_token.to_string());
    merged_env.insert("ZF_FLOW_ID".into(), spec.flow_id.to_string());
    merged_env.insert("ZF_NODE_ID".into(), spec.node_key.to_string());
    merged_env.insert("ZF_BIN".into(), zf_bin.to_string());
    merged_env.insert(
        "ZF_ALLOW_SHELL".into(),
        if spec.eff.tools_policy.allow_shell {
            "1"
        } else {
            "0"
        }
        .into(),
    );
    let effective_shell_mode = if !spec.eff.tools_policy.allow_shell
        && spec.eff.capabilities.shell_mode == zf_contracts::agent::ShellMode::Full
    {
        zf_contracts::agent::ShellMode::ZfOnly
    } else {
        spec.eff.capabilities.shell_mode
    };
    merged_env.insert("ZF_SHELL_MODE".into(), effective_shell_mode.as_str().into());
    merged_env.insert(
        "ZF_WRITE_SCOPE".into(),
        spec.eff.capabilities.write_scope.as_str().into(),
    );
    if !spec.eff.capabilities.write_paths.is_empty() {
        if let Ok(encoded) = serde_json::to_string(&spec.eff.capabilities.write_paths) {
            merged_env.insert("ZF_WRITE_PATHS".into(), encoded);
        }
    } else {
        merged_env.remove("ZF_WRITE_PATHS");
    }
    if let Some(ref rb) = spec.eff.capabilities.read_budget {
        if let Some(w) = rb.warn_at {
            merged_env.insert("ZF_READ_BUDGET_WARN".into(), w.to_string());
        } else {
            merged_env.remove("ZF_READ_BUDGET_WARN");
        }
        if let Some(m) = rb.max_tool_calls {
            merged_env.insert("ZF_READ_BUDGET_MAX".into(), m.to_string());
        } else {
            merged_env.remove("ZF_READ_BUDGET_MAX");
        }
    } else {
        merged_env.remove("ZF_READ_BUDGET_WARN");
        merged_env.remove("ZF_READ_BUDGET_MAX");
    }
    if let Some(rid) = spec.agent_run_id {
        merged_env.insert("ZF_AGENT_RUN_ID".into(), rid.to_string());
    }
    if let Some(pid) = spec.parent_run_id {
        merged_env.insert("ZF_PARENT_RUN_ID".into(), pid.to_string());
    }
    merged_env.insert("ZF_STAGE_DIR".into(), stage_dir.display().to_string());
    merged_env.insert("ZF_SKILLS_DIR".into(), flat_skills_dir.to_string());
    merged_env.insert("ZF_EXECENV_DIR".into(), root_dir.display().to_string());
    merged_env.insert(
        "ZF_CONTEXT_MANIFEST".into(),
        manifest_path.display().to_string(),
    );
    if let Some(pkg_root) = spec.package_root {
        merged_env.insert("ZF_PACKAGE_ROOT".into(), pkg_root.display().to_string());
    }
    merged_env.insert(
        "ZF_WORKSPACE".into(),
        spec.workspace_root.display().to_string(),
    );
    merged_env.insert(
        "ZF_READONLY_ZEROFLOW".into(),
        if spec.security_floor.readonly_zeroflow {
            "1"
        } else {
            "0"
        }
        .into(),
    );
    merged_env.insert(
        "ZF_DISALLOW_NATIVE_ASK".into(),
        if spec.security_floor.disallow_native_ask {
            "1"
        } else {
            "0"
        }
        .into(),
    );
    merged_env.insert(
        "ZF_DISALLOW_NATIVE_SUBAGENT".into(),
        if spec.security_floor.disallow_native_subagent {
            "1"
        } else {
            "0"
        }
        .into(),
    );
    merged_env.insert(
        "ZF_PROTECT_SECRETS".into(),
        if spec.security_floor.protect_secrets {
            "1"
        } else {
            "0"
        }
        .into(),
    );
    // 将工作流声明的禁止写入路径注入环境变量，供本地 Hook 零延迟快路径直接执行（防止 IPC 超时 fail-open 绕过）
    if !spec.security_floor.forbidden_write_paths.is_empty() {
        if let Ok(encoded) = serde_json::to_string(&spec.security_floor.forbidden_write_paths) {
            merged_env.insert("ZF_FORBIDDEN_WRITE_PATHS".into(), encoded);
        }
    } else {
        merged_env.remove("ZF_FORBIDDEN_WRITE_PATHS");
    }

    merged_env
        .into_iter()
        .map(|(key, value)| EnvPair { key, value })
        .collect()
}

fn hook_event_label(kind: HookEventKind) -> &'static str {
    match kind {
        HookEventKind::PreToolUse => "PreToolUse",
        HookEventKind::PostToolUse => "PostToolUse",
        HookEventKind::SessionStart => "SessionStart",
        HookEventKind::PreCompact => "PreCompact",
    }
}

/// 构造全套需禁用的运行时原生提问工具列表（来自 `zf_contracts::hook_rules::NATIVE_ASK_TOOLS`）。
pub fn native_ask_disallowed_tools() -> Vec<String> {
    zf_contracts::hook_rules::NATIVE_ASK_TOOLS
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

/// 为非工作流交互场景（普通对话、编排助手）构造核心 `zeroflow-ui` MCP 规格。
/// `tools_profile` 传 `Some("ask,permission")` 时仅暴露 `zf_ask` 与 `zf_permission_request`。
#[allow(clippy::too_many_arguments)]
pub fn build_zeroflow_ui_mcp_spec(
    zf_bin: &str,
    socket_endpoint: &str,
    run_token: &str,
    flow_id: &str,
    node_key: &str,
    stage_dir: &Path,
    workspace_root: &Path,
    tools_profile: Option<&str>,
) -> McpServerSpec {
    let mut env = vec![
        EnvPair {
            key: "ZF_SOCKET".into(),
            value: socket_endpoint.to_string(),
        },
        EnvPair {
            key: "ZF_RUN_TOKEN".into(),
            value: run_token.to_string(),
        },
        EnvPair {
            key: "ZF_FLOW_ID".into(),
            value: flow_id.to_string(),
        },
        EnvPair {
            key: "ZF_NODE_ID".into(),
            value: node_key.to_string(),
        },
        EnvPair {
            key: "ZF_STAGE_DIR".into(),
            value: stage_dir.display().to_string(),
        },
        EnvPair {
            key: "ZF_WORKSPACE".into(),
            value: workspace_root.display().to_string(),
        },
    ];
    let mut args = vec!["ui-mcp".to_string()];
    if let Some(profile) = tools_profile.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--tools".to_string());
        args.push(profile.to_string());
        env.push(EnvPair {
            key: "ZF_UI_MCP_TOOLS".into(),
            value: profile.to_string(),
        });
    }
    McpServerSpec {
        id: zf_contracts::CORE_UI_MCP_ID.to_string(),
        transport: McpTransport::Stdio,
        command: Some(zf_bin.to_string()),
        args,
        url: None,
        headers: Vec::new(),
        env,
        priority: true,
    }
}

/// 为非工作流交互场景（如普通对话）构造受控动态插件工具聚合 MCP（`zeroflow-plugins`）规格。
#[allow(clippy::too_many_arguments)]
pub fn build_zeroflow_plugins_mcp_spec(
    zf_bin: &str,
    socket_endpoint: &str,
    run_token: &str,
    flow_id: &str,
    node_key: &str,
    stage_dir: &Path,
    workspace_root: &Path,
) -> McpServerSpec {
    let env = vec![
        EnvPair {
            key: "ZF_SOCKET".into(),
            value: socket_endpoint.to_string(),
        },
        EnvPair {
            key: "ZF_RUN_TOKEN".into(),
            value: run_token.to_string(),
        },
        EnvPair {
            key: "ZF_FLOW_ID".into(),
            value: flow_id.to_string(),
        },
        EnvPair {
            key: "ZF_NODE_ID".into(),
            value: node_key.to_string(),
        },
        EnvPair {
            key: "ZF_STAGE_DIR".into(),
            value: stage_dir.display().to_string(),
        },
        EnvPair {
            key: "ZF_WORKSPACE".into(),
            value: workspace_root.display().to_string(),
        },
    ];
    McpServerSpec {
        id: zf_contracts::CORE_PLUGINS_MCP_ID.to_string(),
        transport: McpTransport::Stdio,
        command: Some(zf_bin.to_string()),
        args: vec!["plugin-mcp".to_string()],
        url: None,
        headers: Vec::new(),
        env,
        priority: true,
    }
}

/// 为非工作流场景构造仅用于拦截原生提问工具的轻量 `PreToolUse` Hook（按运行时能力裁剪）。
pub fn build_native_ask_guard_hooks(hook_caps: &HookCapabilities, zf_bin: &str) -> Vec<HookSpec> {
    if !hook_caps.pre_tool_use {
        return Vec::new();
    }
    vec![HookSpec {
        event: HookEventKind::PreToolUse,
        matcher: Some("*".to_string()),
        command: zf_bin.to_string(),
        args: vec!["hook".into(), "pre-tool".into()],
        timeout_secs: 3600,
    }]
}

/// 为非工作流会话（普通对话、编排助手）组装包含 `zf` PATH、`ZF_BIN`、IPC 凭证与“仅禁原生提问”安全标志的环境变量。
#[allow(clippy::too_many_arguments)]
pub fn build_non_workflow_zf_env(
    base_env: &std::collections::BTreeMap<String, String>,
    zf_bin: &str,
    socket_endpoint: &str,
    run_token: &str,
    flow_id: &str,
    node_key: &str,
    stage_dir: &Path,
    workspace_root: &Path,
    skills_dir: Option<&str>,
) -> Vec<EnvPair> {
    let mut merged = base_env.clone();
    if let Some(zf_parent) = Path::new(zf_bin)
        .parent()
        .filter(|_| Path::new(zf_bin).is_absolute())
    {
        let mut paths = vec![zf_parent.to_path_buf()];
        let existing_path = merged
            .get("PATH")
            .cloned()
            .or_else(|| std::env::var("PATH").ok())
            .unwrap_or_default();
        if !existing_path.is_empty() {
            paths.extend(std::env::split_paths(&existing_path));
        }
        if let Ok(joined) = std::env::join_paths(paths) {
            merged.insert("PATH".into(), joined.to_string_lossy().into_owned());
        }
    }
    merged
        .entry("BASH_MAX_TIMEOUT_MS".into())
        .or_insert_with(|| "3600000".into());
    merged.insert("ZF_BIN".into(), zf_bin.to_string());
    merged.insert("ZF_SOCKET".into(), socket_endpoint.to_string());
    merged.insert("ZF_RUN_TOKEN".into(), run_token.to_string());
    merged.insert("ZF_FLOW_ID".into(), flow_id.to_string());
    merged.insert("ZF_NODE_ID".into(), node_key.to_string());
    merged.insert("ZF_STAGE_DIR".into(), stage_dir.display().to_string());
    merged.insert("ZF_WORKSPACE".into(), workspace_root.display().to_string());
    if let Some(sd) = skills_dir.filter(|s| !s.trim().is_empty()) {
        merged.insert("ZF_SKILLS_DIR".into(), sd.to_string());
    }
    // 普通对话与编排助手保持完整的开发与工具自由度，仅强制拦截运行时原生提问工具
    merged.insert("ZF_ALLOW_SHELL".into(), "1".into());
    merged.insert("ZF_SHELL_MODE".into(), "full".into());
    merged.insert("ZF_WRITE_SCOPE".into(), "workspace".into());
    merged.insert("ZF_DISALLOW_NATIVE_ASK".into(), "1".into());
    merged.insert("ZF_READONLY_ZEROFLOW".into(), "0".into());
    merged.insert("ZF_DISALLOW_NATIVE_SUBAGENT".into(), "0".into());
    merged.insert("ZF_PROTECT_SECRETS".into(), "0".into());
    merged.remove("ZF_FORBIDDEN_WRITE_PATHS");
    merged.remove("ZF_WRITE_PATHS");

    merged
        .into_iter()
        .map(|(key, value)| EnvPair { key, value })
        .collect()
}

/// 解析当前宿主同版本的 `zf` 可执行文件路径（优先 `$ZF_BIN` -> 同级二进制 -> 开发构建产物 -> 兜底 `"zf"`）。
pub fn resolve_zf_binary(templates_root: &Path) -> String {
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

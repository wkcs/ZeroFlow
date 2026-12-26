//! 隔离执行环境装配管道（`execenv`）：
//! 1. `skill_bundle`：构建 `flat/` 与 `plugin/` 无污染双形态 Skill 挂载包；
//! 2. `context_assembler`：4 层纯函数上下文装配（全渐进披露、零技能正文内联、严格字节预算）；
//! 3. `exec_spec_builder`：生成纯结构化 `ExecRequest` 并原子落盘 `context-manifest.json`。

pub mod context_assembler;
pub mod exec_spec_builder;
pub mod skill_bundle;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use thiserror::Error;
use zf_contracts::dsl::{EffectiveNodeConfig, SecurityFloor};
use zf_contracts::zeroflow_runtime::types::{
    AttachmentItem, ExecRequest, HookCapabilities, RuntimeCapability, SkillDeliveryMode,
    TransportMode,
};

pub use exec_spec_builder::{
    append_manifest_degradation, prepare_exec_env, ContextManifest, ManifestHookEntry,
    ManifestSkillEntry,
};

/// 执行环境装配错误。
#[derive(Debug, Error)]
pub enum ExecEnvError {
    #[error("I/O 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("解析 agent.md 失败: {0}")]
    Agent(#[from] zf_contracts::agent::AgentParseError),
}

/// 已解析的技能正文与源目录信息。
#[derive(Debug, Clone)]
pub struct ResolvedSkillContent {
    pub id: String,
    pub content_md: String,
    pub source_dir: Option<PathBuf>,
}

/// 渐进披露扩展技能索引项（仅注入触发摘要与路径，避免把未触发技能全文塞爆上下文）。
#[derive(Debug, Clone)]
pub struct AvailableSkillHint {
    pub id: String,
    pub description: String,
    pub path: Option<String>,
}

/// 已解析的第三方 MCP Server 配置。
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

/// 节点契约中的交付件条目。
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

/// 运行期注入的节点契约上下文。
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

/// 执行环境装配输入规格。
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
    pub runtime_capabilities: RuntimeCapability,
    pub disable_native_stop_hook: bool,
    pub resolved_skills: &'a [ResolvedSkillContent],
    pub available_extra_skills: &'a [AvailableSkillHint],
    pub resolved_mcps: &'a [ResolvedMcpServer],
    pub prompt: String,
    pub attachments: Vec<AttachmentItem>,
    pub upstream_recall_hints: &'a [String],
    pub rework_context: Option<&'a str>,
    /// RSI Playbook 中经验证生效的历史实战经验（受 L4 1500 字节总预算约束）。
    pub playbook_lessons: &'a [zf_contracts::model::PlaybookLesson],
    pub node_contract: Option<&'a NodeContractContext>,
    pub resume_session_id: Option<String>,
    pub timeout_ms: u64,
    pub semantic_inactivity_ms: u64,
}

/// 已装配完成的隔离执行环境句柄（Drop 时自动清理临时目录）。
pub struct PreparedExecEnv {
    pub root_dir: PathBuf,
    pub stage_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest: ContextManifest,
    pub request: ExecRequest,
}

impl Drop for PreparedExecEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root_dir);
    }
}

/// 构造缺省保守运行时能力（在尚未扫描或缓存解析失败时使用）。
pub fn default_conservative_capability() -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::OneShotCli,
        supports_resume: false,
        supports_followup: false,
        supports_mcp: false,
        supports_tool_policy: false,
        supports_reasoning_effort: false,
        supports_compact: false,
        skill_delivery: SkillDeliveryMode::PromptIndexOnly,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: false,
            post_tool_use: false,
            session_start: false,
            pre_compact: false,
            stop: false,
        },
    }
}

/// 从 `RuntimeConfigRecord.cached_scan_json` 解析缓存探测能力；缺省返回保守能力。
pub fn runtime_capability_from_cached_scan(cached_scan_json: Option<&str>) -> RuntimeCapability {
    let Some(raw) = cached_scan_json.filter(|s| !s.trim().is_empty()) else {
        return default_conservative_capability();
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return default_conservative_capability();
    };
    let Some(cap) = val.get("capabilities").and_then(|v| v.as_object()) else {
        return default_conservative_capability();
    };

    let transport = match cap.get("transport").and_then(|v| v.as_str()).unwrap_or("") {
        "native-stream" => TransportMode::NativeStream,
        "app-server" => TransportMode::AppServer,
        "acp" => TransportMode::Acp,
        _ => TransportMode::OneShotCli,
    };
    let skill_delivery = match cap
        .get("skill_delivery")
        .and_then(|v| v.as_str())
        .unwrap_or("")
    {
        "native-roots" => SkillDeliveryMode::NativeRoots,
        _ => SkillDeliveryMode::PromptIndexOnly,
    };
    let bool_field = |obj: &serde_json::Map<String, serde_json::Value>, k: &str, default: bool| {
        obj.get(k).and_then(|v| v.as_bool()).unwrap_or(default)
    };
    let hooks_obj = cap.get("hooks").and_then(|v| v.as_object());
    let hook_flag = |k: &str| {
        hooks_obj
            .and_then(|h| h.get(k))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };

    RuntimeCapability {
        transport,
        supports_resume: bool_field(cap, "supports_resume", false),
        supports_followup: bool_field(cap, "supports_followup", false),
        supports_mcp: bool_field(cap, "supports_mcp", false),
        supports_tool_policy: bool_field(cap, "supports_tool_policy", false),
        supports_reasoning_effort: bool_field(cap, "supports_reasoning_effort", false),
        supports_compact: bool_field(cap, "supports_compact", false),
        skill_delivery,
        instructions_each_start: bool_field(cap, "instructions_each_start", true),
        hooks: HookCapabilities {
            pre_tool_use: hook_flag("pre_tool_use"),
            post_tool_use: hook_flag("post_tool_use"),
            session_start: hook_flag("session_start"),
            pre_compact: hook_flag("pre_compact"),
            stop: hook_flag("stop"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        HookCapabilities, HookEventKind, RuntimeCapability, SkillDeliveryMode, TransportMode,
    };

    fn full_caps(supports_mcp: bool, instructions_each_start: bool) -> RuntimeCapability {
        RuntimeCapability {
            transport: TransportMode::AppServer,
            supports_resume: true,
            supports_followup: true,
            supports_mcp,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
                stop: true,
            },
        }
    }

    fn make_playbook_lesson(idx: usize, body: String) -> zf_contracts::model::PlaybookLesson {
        zf_contracts::model::PlaybookLesson {
            lesson_id: format!("L-{idx}"),
            proposal_id: format!("P-{idx}"),
            scope_tags: vec!["global".into()],
            rule_title: format!("经验教训 {idx}"),
            rule_body: body,
            evidence_citations: vec![],
            hit_count: 3,
            active: true,
            created_at: "2026-12-26T00:00:00Z".into(),
        }
    }

    #[test]
    fn skill_bundle_creates_flat_and_plugin_without_settings_and_preserves_exec_bit() {
        let tmp = tempfile::tempdir().unwrap();
        let src_skill = tmp.path().join("src-skill");
        let scripts = src_skill.join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(
            src_skill.join("SKILL.md"),
            "---\nname: demo\ndescription: 演示技能\n---\n# Body\n",
        )
        .unwrap();
        let script = scripts.join("run.sh");
        std::fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // 故意在源目录塞入污染文件，断言绝不会被带入挂载包
        std::fs::write(src_skill.join("settings.json"), "{}").unwrap();
        std::fs::write(src_skill.join("CLAUDE.md"), "pollute").unwrap();
        std::fs::write(src_skill.join("AGENTS.md"), "pollute").unwrap();
        std::fs::write(src_skill.join(".mcp.json"), "{}").unwrap();

        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let bundle = skill_bundle::build_skill_bundle(
            &stage,
            &["demo".into()],
            &[ResolvedSkillContent {
                id: "demo".into(),
                content_md: "---\nname: demo\ndescription: 演示技能\n---\n# Body\n".into(),
                source_dir: Some(src_skill),
            }],
            None,
            tmp.path(),
            tmp.path(),
        )
        .unwrap();

        let flat = PathBuf::from(&bundle.root_spec.root_dir);
        let plugin = PathBuf::from(&bundle.root_spec.plugin_dir);
        assert!(flat.join("demo/SKILL.md").is_file());
        assert!(plugin.join(".claude/skills/demo/SKILL.md").is_file());
        assert!(plugin.join("skills/demo/SKILL.md").is_file());
        assert!(!plugin.join("settings.json").exists());
        assert!(!plugin.join("CLAUDE.md").exists());
        assert!(!plugin.join("AGENTS.md").exists());
        assert!(!plugin.join(".mcp.json").exists());
        assert!(!flat.join("demo/settings.json").exists());
        assert!(!flat.join("demo/CLAUDE.md").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(flat.join("demo/scripts/run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "附属脚本必须保留可执行位");
        }
    }

    #[test]
    fn context_assembler_never_inlines_skill_body_and_enforces_budgets() {
        let bundled = vec![skill_bundle::BundledSkillMeta {
            id: "zf-core".into(),
            description: "ZeroFlow 核心协作规范".into(),
            mandatory: true,
            skill_md_path: PathBuf::from("/tmp/stage/flat/zf-core/SKILL.md"),
            bundled_resources: vec!["scripts/check.sh".into()],
        }];
        let extra: Vec<AvailableSkillHint> = (0..60)
            .map(|i| AvailableSkillHint {
                id: format!("extra-skill-{i:02}"),
                description: "这是一段较长的可选技能描述用于验证八千字节硬预算裁剪逻辑".repeat(4),
                path: Some(format!("/tmp/skills/extra-{i:02}/SKILL.md")),
            })
            .collect();
        let long_lessons: Vec<zf_contracts::model::PlaybookLesson> = (0..20)
            .map(|i| make_playbook_lesson(i, "详细内容".repeat(40)))
            .collect();

        let assembled =
            context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
                flow_id: "flow-1",
                node_key: "design",
                agent_persona_md: "你是系统架构师",
                agent_source_path: "/repo/builtins/agents/architect.md",
                node_contract: None,
                capabilities: &full_caps(true, true),
                mandatory_skills: &bundled,
                available_extra_skills: &extra,
                upstream_recall_hints: &["上游输出了需求文档".into()],
                rework_context: Some("必须优先保留此返工要求: 补充安全边界"),
                playbook_lessons: &long_lessons,
                is_resume: false,
            });

        assert!(
            !assembled.system_prompt.contains("UNIQUE_BODY_SECRET_TOKEN_XYZ"),
            "绝不得内联技能正文"
        );
        assert!(assembled
            .system_prompt
            .contains("/tmp/stage/flat/zf-core/SKILL.md"));
        assert!(
            assembled.layer_bytes.l3_skills_bytes <= context_assembler::SKILLS_SECTION_MAX_BYTES,
            "L3 技能导航超出 8192B 上限: {}",
            assembled.layer_bytes.l3_skills_bytes
        );
        assert!(
            assembled.layer_bytes.l4_dynamic_bytes <= context_assembler::DYNAMIC_SECTION_MAX_BYTES,
            "L4 动态上下文超出 1500B 上限: {}",
            assembled.layer_bytes.l4_dynamic_bytes
        );
        assert!(
            assembled.system_prompt.contains("补充安全边界"),
            "返工上下文最高优先级，不得被 Playbook 挤出"
        );
    }

    #[test]
    fn context_assembler_switches_guidance_by_supports_mcp_and_resume_mode() {
        let contract = NodeContractContext {
            node_title: "设计".into(),
            node_kind: "task".into(),
            role_label: "架构师".into(),
            workflow_goal: Some("重构运行时".into()),
            node_goal: Some("产出设计规格".into()),
            acceptance_criteria: vec!["零污染".into()],
            prompt_brief: None,
            artifacts: vec![NodeContractArtifact {
                name: "design-spec".into(),
                artifact_type: "markdown".into(),
                path: "docs/spec.md".into(),
                required: true,
                review_required: true,
                description: None,
                template: None,
            }],
            human_review_required: true,
            human_review_artifacts: vec!["design-spec".into()],
            human_review_checklist: vec![],
            outputs: vec![NodeContractOutput {
                id: "done".into(),
                label: "完成".into(),
                kind: "normal".into(),
            }],
            supports_ui_mcp: false,
        };

        let no_mcp =
            context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
                flow_id: "f1",
                node_key: "n1",
                agent_persona_md: "角色正文",
                agent_source_path: "/agents/a.md",
                node_contract: Some(&contract),
                capabilities: &full_caps(false, true),
                mandatory_skills: &[],
                available_extra_skills: &[],
                upstream_recall_hints: &[],
                rework_context: None,
                playbook_lessons: &[],
                is_resume: false,
            });
        assert!(no_mcp.system_prompt.contains("zf ask"));
        assert!(!no_mcp.system_prompt.contains("zeroflow-ui MCP"));

        // instructions_each_start=false 且 is_resume=true 时，仅下发增量摘要，不重复完整角色正文
        let resumed =
            context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
                flow_id: "f1",
                node_key: "n1",
                agent_persona_md: "LONG_PERSONA_SHOULD_NOT_REPEAT",
                agent_source_path: "/agents/a.md",
                node_contract: Some(&contract),
                capabilities: &full_caps(true, false),
                mandatory_skills: &[],
                available_extra_skills: &[],
                upstream_recall_hints: &[],
                rework_context: Some("补齐测试"),
                playbook_lessons: &[],
                is_resume: true,
            });
        assert!(!resumed
            .system_prompt
            .contains("LONG_PERSONA_SHOULD_NOT_REPEAT"));
        assert!(resumed.system_prompt.contains("补齐测试"));
    }

    #[test]
    fn exec_spec_builder_tightens_session_start_matcher_honors_stop_flag_and_writes_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let mut eff = zf_contracts::dsl::EffectiveNodeConfig::default();
        eff.runtime = "codex".into();
        eff.tools_policy.allow_shell = false;
        let floor = zf_contracts::dsl::SecurityFloor::default();

        // disable_native_stop_hook = true 时裁剪 Stop Hook
        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: tmp.path(),
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "/tmp/zf.sock",
            run_token: "tok",
            flow_id: "f1",
            node_key: "n1",
            agent_run_id: Some("run1"),
            parent_run_id: None,
            eff: &eff,
            security_floor: &floor,
            runtime_capabilities: full_caps(true, false),
            disable_native_stop_hook: true,
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[],
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 30_000,
        })
        .unwrap();

        let ss = prep
            .request
            .hooks
            .iter()
            .find(|h| h.event == HookEventKind::SessionStart)
            .unwrap();
        assert_eq!(ss.matcher.as_deref(), Some("compact|resume|clear"));
        assert!(
            !prep
                .request
                .hooks
                .iter()
                .any(|h| h.event == HookEventKind::Stop),
            "disable_native_stop_hook=true 时不得包含 Stop Hook"
        );
        // allow_shell=false 时严禁把 Bash 塞入 disallowed_tools，应放行 Bash(zf *)
        assert!(!prep
            .request
            .tool_policy
            .disallowed_tools
            .iter()
            .any(|t| t == "Bash"));
        assert!(prep
            .request
            .tool_policy
            .allowed_tools
            .iter()
            .any(|t| t == "Bash(zf *)"));

        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&prep.manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["schema_version"], 1);
        assert_eq!(manifest["stop_hook_mode"], "backend_nudge_only");
    }

    #[test]
    fn exec_spec_builder_keeps_stop_hook_when_enabled_sanitizes_mcp_and_never_inlines_skill_body() {
        let tmp = tempfile::tempdir().unwrap();
        let mut eff = zf_contracts::dsl::EffectiveNodeConfig::default();
        eff.runtime = "claude-code".into();
        eff.skills = vec!["sec-suite:audit-skill".into()];
        let floor = zf_contracts::dsl::SecurityFloor::default();

        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: tmp.path(),
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "/tmp/zf.sock",
            run_token: "tok",
            flow_id: "f2",
            node_key: "audit",
            agent_run_id: Some("run2"),
            parent_run_id: None,
            eff: &eff,
            security_floor: &floor,
            runtime_capabilities: full_caps(true, true),
            disable_native_stop_hook: false,
            resolved_skills: &[ResolvedSkillContent {
                id: "sec-suite:audit-skill".into(),
                content_md: "---\nname: audit-skill\ndescription: 安全审计技能\n---\nUNIQUE_BODY_SECRET_TOKEN_XYZ\n".into(),
                source_dir: None,
            }],
            available_extra_skills: &[AvailableSkillHint {
                id: "extra-lint".into(),
                description: "可选代码检查".into(),
                path: Some("/tmp/extra-lint/SKILL.md".into()),
            }],
            resolved_mcps: &[ResolvedMcpServer {
                id: "sec-suite:sec-mcp".into(),
                transport: "stdio".into(),
                command: Some("node".into()),
                args: vec!["server.js".into()],
                url: None,
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
            }],
            prompt: "audit".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            timeout_ms: 60_000,
            semantic_inactivity_ms: 30_000,
        })
        .unwrap();

        // 未禁用且运行时支持 Stop Hook 时应保留 Stop Hook
        assert!(prep
            .request
            .hooks
            .iter()
            .any(|h| h.event == HookEventKind::Stop));
        // 绝不内联技能正文，且不在根目录生成 Claude 私有 mcp.json / hooks.json
        assert!(!prep
            .request
            .system_prompt
            .contains("UNIQUE_BODY_SECRET_TOKEN_XYZ"));
        assert!(!prep.root_dir.join("mcp.json").exists());
        assert!(!prep.root_dir.join("hooks.json").exists());
        // 第三方 MCP 命名空间清洗为 `__`，且 zeroflow-ui 标记为 priority=true
        let ui_mcp = prep
            .request
            .mcp_servers
            .iter()
            .find(|m| m.id == zf_contracts::CORE_UI_MCP_ID)
            .unwrap();
        assert!(ui_mcp.priority);
        let third_mcp = prep
            .request
            .mcp_servers
            .iter()
            .find(|m| m.id == "sec-suite__sec-mcp")
            .unwrap();
        assert!(!third_mcp.priority);

        // 追加降级记录并验证原子写回与去重
        append_manifest_degradation(&prep.manifest_path, "hooks.stop unavailable on cli").unwrap();
        append_manifest_degradation(&prep.manifest_path, "hooks.stop unavailable on cli").unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&prep.manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["stop_hook_mode"], "native_stop_hook");
        let skills = manifest["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 2);
        assert!(skills.iter().all(|s| s["inlined"] == false));
        let degs = manifest["degradations"].as_array().unwrap();
        assert_eq!(degs.len(), 1);
        assert_eq!(degs[0], "hooks.stop unavailable on cli");
    }

    #[test]
    fn context_assembler_handles_utf8_multibyte_boundaries_and_skill_id_traversal_sanitization() {
        let tmp = tempfile::tempdir().unwrap();
        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();

        // 含路径穿越字符的技能 ID 必须安全清洗在 flat/ 内
        let bundle = skill_bundle::build_skill_bundle(
            &stage,
            &["../evil/skill:v1".into()],
            &[ResolvedSkillContent {
                id: "../evil/skill:v1".into(),
                content_md: "---\ndescription: 边界安全测试\n---\n正文\n".into(),
                source_dir: None,
            }],
            None,
            tmp.path(),
            tmp.path(),
        )
        .unwrap();
        assert_eq!(bundle.skills.len(), 1);
        assert!(bundle.skills[0]
            .skill_md_path
            .starts_with(PathBuf::from(&bundle.root_spec.root_dir)));

        // 纯中文多字节极端预算裁剪不得越界且合法 UTF-8
        let huge_rework = "必须严格遵守安全边界验证逻辑。".repeat(80);
        let huge_mandatory: Vec<skill_bundle::BundledSkillMeta> = (0..80)
            .map(|i| skill_bundle::BundledSkillMeta {
                id: format!("mandatory-cn-{i:02}"),
                description: "中文超长技能描述用于触发强制截断安全校验".repeat(4),
                mandatory: true,
                skill_md_path: PathBuf::from(format!("/tmp/stage/flat/mandatory-cn-{i:02}/SKILL.md")),
                bundled_resources: vec![],
            })
            .collect();
        let assembled =
            context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
                flow_id: "f-utf8",
                node_key: "n-utf8",
                agent_persona_md: "角色",
                agent_source_path: "override:inline",
                node_contract: None,
                capabilities: &full_caps(true, true),
                mandatory_skills: &huge_mandatory,
                available_extra_skills: &[],
                upstream_recall_hints: &["上游交付件中文摘要".repeat(30)],
                rework_context: Some(&huge_rework),
                playbook_lessons: &[make_playbook_lesson(0, "经验".repeat(60))],
                is_resume: false,
            });
        assert!(
            assembled.layer_bytes.l3_skills_bytes <= context_assembler::SKILLS_SECTION_MAX_BYTES,
            "L3 强制截断后仍不得超过 8192B: {}",
            assembled.layer_bytes.l3_skills_bytes
        );
        assert!(
            assembled.layer_bytes.l4_dynamic_bytes <= context_assembler::DYNAMIC_SECTION_MAX_BYTES,
            "L4 强制截断后仍不得超过 1500B: {}",
            assembled.layer_bytes.l4_dynamic_bytes
        );
    }
}

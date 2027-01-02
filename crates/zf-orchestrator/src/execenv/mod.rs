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
    AttachmentItem, HookCapabilities, RewindSupport, RuntimeCapability, SessionOpenSpec,
    SideQuestionMode, SkillDeliveryMode, SteeringMode, TransportMode, TurnRequest,
};

pub use exec_spec_builder::{
    append_manifest_degradation, build_native_ask_guard_hooks, build_non_workflow_zf_env,
    build_zeroflow_plugins_mcp_spec, build_zeroflow_ui_mcp_spec, native_ask_disallowed_tools,
    prepare_exec_env, resolve_zf_binary, ContextManifest, ManifestHookEntry, ManifestSkillEntry,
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
#[derive(Debug, Clone, Default)]
pub struct NodeContractContext {
    pub node_title: String,
    pub node_kind: String,
    pub role_label: String,
    pub prompt_brief: Option<String>,
    /// 工作流 / 子工作流 `orchestrator.extra_prompt`（仅编排角色注入）
    pub extra_prompt: Option<String>,
    pub artifacts: Vec<NodeContractArtifact>,
    pub human_review_required: bool,
    pub human_review_artifacts: Vec<String>,
    pub human_review_checklist: Vec<String>,
    pub outputs: Vec<NodeContractOutput>,
    /// 领域无关的角色契约（唯一职责 + 显式禁区）。
    pub role_contract: Option<zf_contracts::agent::RoleContractSpec>,
    /// 已解析的正交能力矩阵（用于向节点如实告知物理边界）。
    pub capabilities: Option<zf_contracts::agent::ResolvedCapabilityProfile>,
    /// 当前节点绑定的晚绑定验证门禁摘要行。
    pub verifiers: Vec<String>,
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
    pub resolved_skills: &'a [ResolvedSkillContent],
    pub available_extra_skills: &'a [AvailableSkillHint],
    pub resolved_mcps: &'a [ResolvedMcpServer],
    /// 是否注入受控动态插件工具聚合 MCP（`zeroflow-plugins`；仅当宿主活跃插件工具数 > 0 时开启）。
    pub inject_plugin_mcp: bool,
    pub prompt: String,
    pub attachments: Vec<AttachmentItem>,
    pub upstream_recall_hints: &'a [String],
    pub rework_context: Option<&'a str>,
    /// RSI Playbook 中经验证生效的历史实战经验（受 L4 1500 字节总预算约束）。
    pub playbook_lessons: &'a [zf_contracts::model::PlaybookLesson],
    pub node_contract: Option<&'a NodeContractContext>,
    pub resume_session_id: Option<String>,
    /// 当前会话真实角色（用于精确过滤工作流 `session_reminders` 与选择 L2 契约模板）。
    pub role: zf_contracts::dsl::ReminderRole,
    /// 工作流 `session_reminders`（由装配器按 role / node / when 过滤后注入系统提示词）
    pub session_reminders: &'a [zf_contracts::dsl::SessionReminderSpec],
    /// 可选的双轨跨运行时交接载荷（在 `prepare_exec_env` 中统一落盘快照并前置拼入 prompt）。
    pub handoff: Option<crate::session_handoff::PreparedHandoffPayload>,
    /// 已清洗的真实动态扩展选项（`prepare_exec_env` 会二次剥离 `__zf_*` 合成键）。
    pub extra_options: Vec<zf_contracts::zeroflow_runtime::types::OptionValue>,
}

/// 已装配完成的隔离执行环境句柄（Drop 时自动清理临时目录）。
pub struct PreparedExecEnv {
    pub root_dir: PathBuf,
    pub stage_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest: ContextManifest,
    pub open_spec: SessionOpenSpec,
    pub turn_request: TurnRequest,
}

impl Drop for PreparedExecEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root_dir);
    }
}

/// 构造缺省保守运行时能力（在未知适配器或无法推断能力时使用）。
pub fn default_conservative_capability() -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::OneShotCli,
        supports_resume: false,
        supports_fork: false,
        supports_followup: false,
        steering: SteeringMode::None,
        supports_mcp: false,
        supports_tool_policy: false,
        supports_reasoning_effort: false,
        supports_compact: false,
        supports_compact_instructions: false,
        supports_context_usage: false,
        supports_orthogonal_plan: false,
        supports_native_subagents: false,
        supports_stop_subagent: false,
        supports_live_option_update: false,
        supports_live_permission_callback: false,
        supports_user_input_callback: false,
        skill_delivery: SkillDeliveryMode::PromptIndexOnly,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: false,
            post_tool_use: false,
            session_start: false,
            pre_compact: false,
        },
        rewind: RewindSupport::None,
        supports_staged_rewind: false,
        side_question: SideQuestionMode::None,
        supports_turn_diff: false,
        supports_auto_compaction_toggle: false,
        supports_native_followup_queue: false,
        supports_queue_mode: false,
    }
}

/// 尝试从 `RuntimeConfigRecord.cached_scan_json` 解析缓存探测能力。
/// 兼容 v2/v3 schema（支持 snake_case 与 kebab-case 字段名），缺失的 v3 扩展位保守回落为 `false` / `None`。
pub fn try_parse_runtime_capability_from_scan(
    cached_scan_json: Option<&str>,
) -> Option<RuntimeCapability> {
    let raw = cached_scan_json.filter(|s| !s.trim().is_empty())?;
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let cap = val.get("capabilities").and_then(|v| v.as_object())?;

    let transport = match cap.get("transport").and_then(|v| v.as_str())? {
        "native-stream" => TransportMode::NativeStream,
        "app-server" => TransportMode::AppServer,
        "acp" => TransportMode::Acp,
        "one-shot-cli" => TransportMode::OneShotCli,
        "loopback-http" => TransportMode::LoopbackHttp,
        _ => return None,
    };
    let hooks_obj = cap.get("hooks").and_then(|v| v.as_object())?;

    let skill_delivery = match cap
        .get("skill_delivery")
        .or_else(|| cap.get("skill-delivery"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
    {
        "native-roots" => SkillDeliveryMode::NativeRoots,
        _ => SkillDeliveryMode::PromptIndexOnly,
    };
    let steering = match cap.get("steering").and_then(|v| v.as_str()).unwrap_or("") {
        "queue-only" => SteeringMode::QueueOnly,
        "inject-live" => SteeringMode::InjectLive,
        "between-steps" => SteeringMode::BetweenSteps,
        _ => SteeringMode::None,
    };
    let rewind = match cap.get("rewind").and_then(|v| v.as_str()).unwrap_or("") {
        "history-only" | "history_only" => RewindSupport::HistoryOnly,
        "history-and-files" | "history_and_files" => RewindSupport::HistoryAndFiles,
        _ => RewindSupport::None,
    };
    let side_question = match cap
        .get("side_question")
        .or_else(|| cap.get("side-question"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
    {
        "native" => SideQuestionMode::Native,
        "ephemeral-fork" | "ephemeral_fork" => SideQuestionMode::EphemeralFork,
        _ => SideQuestionMode::None,
    };
    let bool_field = |obj: &serde_json::Map<String, serde_json::Value>,
                      snake: &str,
                      kebab: &str,
                      default: bool| {
        obj.get(snake)
            .or_else(|| obj.get(kebab))
            .and_then(|v| v.as_bool())
            .unwrap_or(default)
    };
    let hook_flag = |snake: &str, kebab: &str| {
        hooks_obj
            .get(snake)
            .or_else(|| hooks_obj.get(kebab))
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };

    Some(RuntimeCapability {
        transport,
        supports_resume: bool_field(cap, "supports_resume", "supports-resume", false),
        supports_fork: bool_field(cap, "supports_fork", "supports-fork", false),
        supports_followup: bool_field(cap, "supports_followup", "supports-followup", false),
        steering,
        supports_mcp: bool_field(cap, "supports_mcp", "supports-mcp", false),
        supports_tool_policy: bool_field(
            cap,
            "supports_tool_policy",
            "supports-tool-policy",
            false,
        ),
        supports_reasoning_effort: bool_field(
            cap,
            "supports_reasoning_effort",
            "supports-reasoning-effort",
            false,
        ),
        supports_compact: bool_field(cap, "supports_compact", "supports-compact", false),
        supports_compact_instructions: bool_field(
            cap,
            "supports_compact_instructions",
            "supports-compact-instructions",
            false,
        ),
        supports_context_usage: bool_field(
            cap,
            "supports_context_usage",
            "supports-context-usage",
            false,
        ),
        supports_orthogonal_plan: bool_field(
            cap,
            "supports_orthogonal_plan",
            "supports-orthogonal-plan",
            false,
        ),
        supports_native_subagents: bool_field(
            cap,
            "supports_native_subagents",
            "supports-native-subagents",
            false,
        ),
        supports_stop_subagent: bool_field(
            cap,
            "supports_stop_subagent",
            "supports-stop-subagent",
            false,
        ),
        supports_live_option_update: bool_field(
            cap,
            "supports_live_option_update",
            "supports-live-option-update",
            false,
        ),
        supports_live_permission_callback: bool_field(
            cap,
            "supports_live_permission_callback",
            "supports-live-permission-callback",
            false,
        ),
        supports_user_input_callback: bool_field(
            cap,
            "supports_user_input_callback",
            "supports-user-input-callback",
            false,
        ),
        skill_delivery,
        instructions_each_start: bool_field(
            cap,
            "instructions_each_start",
            "instructions-each-start",
            true,
        ),
        hooks: HookCapabilities {
            pre_tool_use: hook_flag("pre_tool_use", "pre-tool-use"),
            post_tool_use: hook_flag("post_tool_use", "post-tool-use"),
            session_start: hook_flag("session_start", "session-start"),
            pre_compact: hook_flag("pre_compact", "pre-compact"),
        },
        rewind,
        supports_staged_rewind: bool_field(
            cap,
            "supports_staged_rewind",
            "supports-staged-rewind",
            false,
        ),
        side_question,
        supports_turn_diff: bool_field(cap, "supports_turn_diff", "supports-turn-diff", false),
        supports_auto_compaction_toggle: bool_field(
            cap,
            "supports_auto_compaction_toggle",
            "supports-auto-compaction-toggle",
            false,
        ),
        supports_native_followup_queue: bool_field(
            cap,
            "supports_native_followup_queue",
            "supports-native-followup-queue",
            false,
        ),
        supports_queue_mode: bool_field(
            cap,
            "supports_queue_mode",
            "supports-queue-mode",
            false,
        ),
    })
}

/// 从 `RuntimeConfigRecord.cached_scan_json` 解析缓存探测能力；缺省返回保守能力。
pub fn runtime_capability_from_cached_scan(cached_scan_json: Option<&str>) -> RuntimeCapability {
    try_parse_runtime_capability_from_scan(cached_scan_json)
        .unwrap_or_else(default_conservative_capability)
}

/// 优先采用 `cached_scan_json` 中的真实探测能力；尚未扫描或解析失败时返回保守缺省能力。
/// 运行时具体能力完全由对应的动态运行时插件通过 `probe` 声明，核心 crate 不硬编码任何厂商能力表。
pub fn resolve_runtime_capability(
    _adapter_id: &str,
    cached_scan_json: Option<&str>,
) -> RuntimeCapability {
    try_parse_runtime_capability_from_scan(cached_scan_json)
        .unwrap_or_else(default_conservative_capability)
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
            supports_fork: false,
            supports_followup: true,
            steering: SteeringMode::InjectLive,
            supports_mcp,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            supports_compact_instructions: true,
            supports_context_usage: true,
            supports_orthogonal_plan: false,
            supports_native_subagents: true,
            supports_stop_subagent: true,
            supports_live_option_update: true,
            supports_live_permission_callback: true,
            supports_user_input_callback: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
            },
            rewind: RewindSupport::None,
            supports_staged_rewind: false,
            side_question: SideQuestionMode::None,
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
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
            &["demo".into(), "missing-skill".into()],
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
        assert!(plugin.join("skills/demo/SKILL.md").is_file());
        assert!(!plugin.join("settings.json").exists());
        assert!(!plugin.join("CLAUDE.md").exists());
        assert!(!plugin.join("AGENTS.md").exists());
        assert!(!plugin.join(".mcp.json").exists());
        assert!(!flat.join("demo/settings.json").exists());
        assert!(!flat.join("demo/CLAUDE.md").exists());
        assert_eq!(bundle.skipped_skills, vec!["missing-skill"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(flat.join("demo/scripts/run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "附属脚本必须保留可执行位");
        }

        // 幂等重建：第二次以不同技能集合构建时，必须清空残留旧技能目录
        let bundle2 = skill_bundle::build_skill_bundle(
            &stage,
            &["fresh".into()],
            &[ResolvedSkillContent {
                id: "fresh".into(),
                content_md: "---\ndescription: 新技能\n---\n# Fresh\n".into(),
                source_dir: None,
            }],
            None,
            tmp.path(),
            tmp.path(),
        )
        .unwrap();
        assert!(!PathBuf::from(&bundle2.root_spec.root_dir).join("demo").exists());
        assert!(PathBuf::from(&bundle2.root_spec.root_dir)
            .join("fresh/SKILL.md")
            .is_file());
    }

    #[test]
    fn skill_bundle_skips_symlinks_and_blocks_disk_probe_traversal() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. 磁盘探测路径穿越防护：在工作区外部目录放置 SKILL.md，使用 `../outside` 不得被探测加载
        let workspace = tmp.path().join("ws");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(workspace.join(".zeroflow/skills")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("SKILL.md"),
            "---\ndescription: 越界秘密\n---\nOUTSIDE_SECRET_BODY\n",
        )
        .unwrap();

        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let traversal_bundle = skill_bundle::build_skill_bundle(
            &stage,
            &["../../../outside".into(), "ns:../outside".into()],
            &[],
            None,
            &workspace,
            &workspace,
        )
        .unwrap();
        assert!(
            traversal_bundle.skills.is_empty(),
            "越界路径探测必须被拒绝，不得加载工作区外目录"
        );
        assert_eq!(traversal_bundle.skipped_skills.len(), 2);

        // 2. 符号链接逃逸、环链与悬空链跳过验证
        #[cfg(unix)]
        {
            let secret_host_file = tmp.path().join("host-secret.txt");
            std::fs::write(&secret_host_file, "TOP_SECRET_HOST_CREDENTIAL").unwrap();
            let src_skill = tmp.path().join("symlink-skill");
            std::fs::create_dir_all(&src_skill).unwrap();
            std::fs::write(
                src_skill.join("SKILL.md"),
                "---\ndescription: 含符号链接的技能\n---\n# Safe\n",
            )
            .unwrap();
            std::os::unix::fs::symlink(&secret_host_file, src_skill.join("leak.txt")).unwrap();
            std::os::unix::fs::symlink(&src_skill, src_skill.join("loop_dir")).unwrap();
            std::os::unix::fs::symlink(
                tmp.path().join("does-not-exist"),
                src_skill.join("dangling.txt"),
            )
            .unwrap();

            let bundle = skill_bundle::build_skill_bundle(
                &stage,
                &["symlink-skill".into()],
                &[ResolvedSkillContent {
                    id: "symlink-skill".into(),
                    content_md: "---\ndescription: 含符号链接的技能\n---\n# Safe\n".into(),
                    source_dir: Some(src_skill),
                }],
                None,
                &workspace,
                &workspace,
            )
            .unwrap();

            let flat_skill = PathBuf::from(&bundle.root_spec.root_dir).join("symlink-skill");
            assert!(flat_skill.join("SKILL.md").is_file());
            assert!(
                !flat_skill.join("leak.txt").exists(),
                "绝不得跟随符号链接复制宿主机敏感文件"
            );
            assert!(
                !flat_skill.join("loop_dir").exists(),
                "绝不得跟随目录符号链接引发环链递归"
            );
            assert!(!flat_skill.join("dangling.txt").exists());
        }
    }

    #[test]
    fn context_assembler_never_inlines_skill_body_and_enforces_budgets() {
        let tmp = tempfile::tempdir().unwrap();
        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();

        // 真实经过 skill_bundle 打包含密文正文的技能，校验 assemble_context 绝不内联正文
        let bundle = skill_bundle::build_skill_bundle(
            &stage,
            &["zf-core".into()],
            &[ResolvedSkillContent {
                id: "zf-core".into(),
                content_md: "---\nname: zf-core\ndescription: ZeroFlow 核心协作规范\n---\nUNIQUE_BODY_SECRET_TOKEN_XYZ\n".into(),
                source_dir: None,
            }],
            None,
            tmp.path(),
            tmp.path(),
        )
        .unwrap();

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
                node_contract: None,
                capabilities: &full_caps(true, true),
                allow_shell: false,
                allow_file_write: false,
                mandatory_skills: &bundle.skills,
                available_extra_skills: &extra,
                upstream_recall_hints: &["上游输出了需求文档".into()],
                rework_context: Some("必须优先保留此返工要求: 补充安全边界"),
                playbook_lessons: &long_lessons,
                is_resume: false,
                role: zf_contracts::dsl::ReminderRole::Executor,
                session_reminders: &[],
            });

        assert!(
            !assembled.system_prompt.contains("UNIQUE_BODY_SECRET_TOKEN_XYZ"),
            "绝不得内联技能正文"
        );
        // NativeRoots 模式下，已原生挂载的必遵技能仅声明 ID，不再重复注入 description 与 SKILL.md 绝对路径
        assert!(assembled.system_prompt.contains("`zf-core`"));
        assert!(
            !assembled
                .system_prompt
                .contains(&bundle.skills[0].skill_md_path.display().to_string()),
            "NativeRoots 模式不应重复注入已原生挂载必遵技能的 SKILL.md 绝对路径"
        );
        assert!(
            !assembled.system_prompt.contains("ZeroFlow 核心协作规范"),
            "NativeRoots 模式不应重复注入已原生挂载必遵技能的 description"
        );

        // PromptIndexOnly 模式下，必遵技能应完整注入 description 与 SKILL.md 绝对路径以便按需 Read
        let mut index_only_caps = full_caps(true, true);
        index_only_caps.skill_delivery = SkillDeliveryMode::PromptIndexOnly;
        let assembled_index_only =
            context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
                flow_id: "flow-1",
                node_key: "design",
                agent_persona_md: "你是系统架构师",
                node_contract: None,
                capabilities: &index_only_caps,
                allow_shell: false,
                allow_file_write: false,
                mandatory_skills: &bundle.skills,
                available_extra_skills: &extra,
                upstream_recall_hints: &[],
                rework_context: None,
                playbook_lessons: &[],
                is_resume: false,
                role: zf_contracts::dsl::ReminderRole::Executor,
                session_reminders: &[],
            });
        assert!(assembled_index_only
            .system_prompt
            .contains(&bundle.skills[0].skill_md_path.display().to_string()));
        assert!(assembled_index_only
            .system_prompt
            .contains("ZeroFlow 核心协作规范"));
        assert!(assembled.system_prompt.contains("## 工具访问策略"));
        assert!(assembled.system_prompt.contains("allow_shell=false"));
        assert!(assembled.system_prompt.contains("禁止直接修改受管工作区业务文件"));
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
        let many_artifacts: Vec<NodeContractArtifact> = (0..40)
            .map(|i| NodeContractArtifact {
                name: format!("design-spec-{i:02}"),
                artifact_type: "markdown".into(),
                path: format!("docs/architecture/subsystem-{i:02}/detailed-design-spec.md"),
                required: true,
                review_required: true,
                description: None,
                template: None,
            })
            .collect();
        let contract = NodeContractContext {
            node_title: "设计".into(),
            node_kind: "task".into(),
            role_label: "架构师".into(),
            prompt_brief: None,
            extra_prompt: None,
            artifacts: many_artifacts,
            human_review_required: true,
            human_review_artifacts: vec!["design-spec-00".into()],
            human_review_checklist: vec![],
            outputs: vec![NodeContractOutput {
                id: "done".into(),
                label: "完成".into(),
                kind: "normal".into(),
            }],
            ..Default::default()
        };

        let no_mcp =
            context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
                flow_id: "f1",
                node_key: "n1",
                agent_persona_md: "角色正文",
                node_contract: Some(&contract),
                capabilities: &full_caps(false, true),
                allow_shell: true,
                allow_file_write: true,
                mandatory_skills: &[],
                available_extra_skills: &[],
                upstream_recall_hints: &[],
                rework_context: None,
                playbook_lessons: &[],
                is_resume: false,
                role: zf_contracts::dsl::ReminderRole::Executor,
                session_reminders: &[],
            });
        assert!(no_mcp.system_prompt.contains("zf ask"));
        assert!(!no_mcp.system_prompt.contains("zeroflow-ui MCP"));
        assert!(!no_mcp.system_prompt.contains("## 工具访问策略"));

        // instructions_each_start=false 且 is_resume=true 时：
        // 1. 不重复完整角色正文；2. 返工指令优先于大量交付件；3. 整体严格 <= 1500B
        let resumed =
            context_assembler::assemble_context(&context_assembler::ContextAssembleInput {
                flow_id: "f1",
                node_key: "n1",
                agent_persona_md: "LONG_PERSONA_SHOULD_NOT_REPEAT",
                node_contract: Some(&contract),
                capabilities: &full_caps(true, false),
                allow_shell: true,
                allow_file_write: true,
                mandatory_skills: &[],
                available_extra_skills: &[],
                upstream_recall_hints: &[],
                rework_context: Some("最高优先级返工指令：补齐安全测试"),
                playbook_lessons: &[],
                is_resume: true,
                role: zf_contracts::dsl::ReminderRole::Executor,
                session_reminders: &[],
            });
        assert!(!resumed
            .system_prompt
            .contains("LONG_PERSONA_SHOULD_NOT_REPEAT"));
        assert!(
            resumed
                .system_prompt
                .contains("最高优先级返工指令：补齐安全测试"),
            "恢复态下返工指令绝不得被大量交付件挤出"
        );
        assert!(
            resumed.system_prompt.len() <= context_assembler::DYNAMIC_SECTION_MAX_BYTES,
            "恢复态增量提醒总字节超出 1500B 上限: {}",
            resumed.system_prompt.len()
        );
        assert_eq!(
            resumed.layer_bytes.l4_dynamic_bytes,
            resumed.system_prompt.len()
        );
    }

    #[test]
    fn exec_spec_builder_tightens_session_start_matcher_and_writes_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let mut eff = zf_contracts::dsl::EffectiveNodeConfig::default();
        eff.runtime = "codex".into();
        eff.tools_policy.allow_shell = false;
        let floor = zf_contracts::dsl::SecurityFloor::default();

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
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[],
            inject_plugin_mcp: false,
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: None,
            extra_options: Vec::new(),
        })
        .unwrap();

        let ss = prep
            .open_spec
            .hooks
            .iter()
            .find(|h| h.event == HookEventKind::SessionStart)
            .unwrap();
        assert_eq!(ss.matcher.as_deref(), Some("compact|resume|clear"));
        // 绝不注入 Stop Hook
        assert!(!prep
            .open_spec
            .hooks
            .iter()
            .any(|h| format!("{:?}", h.event) == "Stop"));
        // allow_shell=false 时严禁把 Bash 塞入 disallowed_tools，应放行 Bash(zf *)
        assert!(!prep
            .open_spec
            .tool_policy
            .disallowed_tools
            .iter()
            .any(|t| t == "Bash"));
        assert!(prep
            .open_spec
            .tool_policy
            .allowed_tools
            .iter()
            .any(|t| t == "Bash(zf *)"));

        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&prep.manifest_path).unwrap()).unwrap();
        assert_eq!(manifest["schema_version"], 1);
        assert_eq!(
            manifest["mcp_servers"],
            serde_json::json!([zf_contracts::CORE_UI_MCP_ID])
        );
    }

    #[test]
    fn exec_spec_builder_sanitizes_mcp_and_never_inlines_skill_body() {
        let tmp = tempfile::tempdir().unwrap();
        let mut eff = zf_contracts::dsl::EffectiveNodeConfig::default();
        eff.runtime = "claude-code".into();
        eff.skills = vec!["sec-suite:audit-skill".into(), "nonexistent-skill".into()];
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
            resolved_mcps: &[
                ResolvedMcpServer {
                    id: "sec-suite:sec-mcp".into(),
                    transport: "stdio".into(),
                    command: Some("node".into()),
                    args: vec!["server.js".into()],
                    url: None,
                    headers: BTreeMap::new(),
                    env: BTreeMap::new(),
                },
                // 清洗后与上一条冲突，必须自动去重
                ResolvedMcpServer {
                    id: "sec-suite__sec-mcp".into(),
                    transport: "stdio".into(),
                    command: Some("node".into()),
                    args: vec!["dup.js".into()],
                    url: None,
                    headers: BTreeMap::new(),
                    env: BTreeMap::new(),
                },
            ],
            inject_plugin_mcp: false,
            prompt: "audit".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: None,
            extra_options: Vec::new(),
        })
        .unwrap();

        // 绝不内联技能正文，且不在根目录生成 Claude 私有 mcp.json / hooks.json
        assert!(!prep
            .open_spec
            .system_prompt
            .contains("UNIQUE_BODY_SECRET_TOKEN_XYZ"));
        assert!(!prep.root_dir.join("mcp.json").exists());
        assert!(!prep.root_dir.join("hooks.json").exists());
        // 第三方 MCP 命名空间清洗为 `__` 并去重，且 zeroflow-ui 标记为 priority=true
        assert_eq!(prep.open_spec.mcp_servers.len(), 2);
        let ui_mcp = prep
            .open_spec
            .mcp_servers
            .iter()
            .find(|m| m.id == zf_contracts::CORE_UI_MCP_ID)
            .unwrap();
        assert!(ui_mcp.priority);
        let third_mcp = prep
            .open_spec
            .mcp_servers
            .iter()
            .find(|m| m.id == "sec-suite__sec-mcp")
            .unwrap();
        assert!(!third_mcp.priority);

        // 追加降级记录并验证原子写回、去重以及 mcp_servers/skipped_skills 审计字段
        append_manifest_degradation(&prep.manifest_path, "hooks.pre_compact unavailable on cli").unwrap();
        append_manifest_degradation(&prep.manifest_path, "hooks.pre_compact unavailable on cli").unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&prep.manifest_path).unwrap()).unwrap();
        assert_eq!(
            manifest["mcp_servers"],
            serde_json::json!([zf_contracts::CORE_UI_MCP_ID, "sec-suite__sec-mcp"])
        );
        assert_eq!(
            manifest["skipped_skills"],
            serde_json::json!(["nonexistent-skill"])
        );
        let skills = manifest["skills"].as_array().unwrap();
        assert_eq!(skills.len(), 2);
        assert!(skills.iter().all(|s| s["inlined"] == false));
        let degs = manifest["degradations"].as_array().unwrap();
        assert_eq!(degs.len(), 1);
        assert_eq!(degs[0], "hooks.pre_compact unavailable on cli");
    }

    #[test]
    fn exec_spec_builder_prunes_hooks_and_mcp_strictly_by_runtime_capability() {
        let tmp = tempfile::tempdir().unwrap();
        let mut eff = zf_contracts::dsl::EffectiveNodeConfig::default();
        eff.runtime = "qoder".into();
        eff.custom_hooks.push(zf_contracts::agent::AgentHookConfig {
            id: "custom-pre".into(),
            kind: zf_contracts::agent::AgentHookKind::Command,
            event: "PreToolUse".into(),
            matcher: "*".into(),
            command: "echo pre".into(),
            timeout_ms: Some(5000),
            enabled: true,
        });
        let floor = zf_contracts::dsl::SecurityFloor::default();

        // 仅支持 PreToolUse，不支持 SessionStart / PostToolUse / PreCompact，也不支持 MCP
        let partial_caps = RuntimeCapability {
            transport: TransportMode::OneShotCli,
            supports_resume: true,
            supports_fork: false,
            supports_followup: false,
            steering: SteeringMode::None,
            supports_mcp: false,
            supports_tool_policy: false,
            supports_reasoning_effort: false,
            supports_compact: false,
            supports_compact_instructions: false,
            supports_context_usage: false,
            supports_orthogonal_plan: false,
            supports_native_subagents: false,
            supports_stop_subagent: false,
            supports_live_option_update: false,
            supports_live_permission_callback: false,
            supports_user_input_callback: false,
            skill_delivery: SkillDeliveryMode::PromptIndexOnly,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: false,
                session_start: false,
                pre_compact: false,
            },
            rewind: RewindSupport::None,
            supports_staged_rewind: false,
            side_question: SideQuestionMode::None,
            supports_turn_diff: false,
            supports_auto_compaction_toggle: false,
            supports_native_followup_queue: false,
            supports_queue_mode: false,
        };

        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: tmp.path(),
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "/tmp/zf.sock",
            run_token: "tok",
            flow_id: "f-cap",
            node_key: "n-cap",
            agent_run_id: None,
            parent_run_id: None,
            eff: &eff,
            security_floor: &floor,
            runtime_capabilities: partial_caps,
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[ResolvedMcpServer {
                id: "github".into(),
                transport: "stdio".into(),
                command: Some("npx".into()),
                args: vec!["gh-mcp".into()],
                url: None,
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
            }],
            inject_plugin_mcp: false,
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: None,
            extra_options: Vec::new(),
        })
        .unwrap();

        // supports_mcp = false 时必须彻底裁剪 MCP 与 mcp__* 工具白名单
        assert!(prep.open_spec.mcp_servers.is_empty());
        assert!(!prep
            .open_spec
            .tool_policy
            .allowed_tools
            .iter()
            .any(|t| t.starts_with("mcp__")));
        // 仅保留 PreToolUse（核心 + 自定义），其余不支持的事件全部裁剪
        assert_eq!(prep.open_spec.hooks.len(), 2);
        assert!(prep
            .open_spec
            .hooks
            .iter()
            .all(|h| h.event == HookEventKind::PreToolUse));
        assert!(prep.manifest.mcp_servers.is_empty());
    }

    #[test]
    fn exec_spec_builder_injects_forbidden_write_paths_env_only_when_non_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let mut eff = zf_contracts::dsl::EffectiveNodeConfig::default();
        eff.runtime = "claude-code".into();
        // 即使 eff.env 残留外部注入值，安全底线为空时也必须清理避免污染
        eff.env
            .insert("ZF_FORBIDDEN_WRITE_PATHS".into(), r#"["stale/path"]"#.into());

        let empty_floor = zf_contracts::dsl::SecurityFloor::default();
        let prep_empty = prepare_exec_env(ExecEnvSpec {
            workspace_root: tmp.path(),
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "/tmp/zf.sock",
            run_token: "tok",
            flow_id: "f-env-empty",
            node_key: "n1",
            agent_run_id: None,
            parent_run_id: None,
            eff: &eff,
            security_floor: &empty_floor,
            runtime_capabilities: full_caps(true, true),
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[],
            inject_plugin_mcp: false,
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: None,
            extra_options: Vec::new(),
        })
        .unwrap();
        assert!(
            !prep_empty
                .open_spec
                .env
                .iter()
                .any(|p| p.key == "ZF_FORBIDDEN_WRITE_PATHS"),
            "forbidden_write_paths 为空时不得注入 ZF_FORBIDDEN_WRITE_PATHS"
        );

        let mut guarded_floor = zf_contracts::dsl::SecurityFloor::default();
        guarded_floor.forbidden_write_paths = vec!["docs/drafts".into(), ".scratch/".into()];
        let prep_guarded = prepare_exec_env(ExecEnvSpec {
            workspace_root: tmp.path(),
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "/tmp/zf.sock",
            run_token: "tok",
            flow_id: "f-env-guarded",
            node_key: "n1",
            agent_run_id: None,
            parent_run_id: None,
            eff: &eff,
            security_floor: &guarded_floor,
            runtime_capabilities: full_caps(true, true),
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[],
            inject_plugin_mcp: false,
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: None,
            extra_options: Vec::new(),
        })
        .unwrap();
        let env_val = prep_guarded
            .open_spec
            .env
            .iter()
            .find(|p| p.key == "ZF_FORBIDDEN_WRITE_PATHS")
            .map(|p| p.value.as_str())
            .expect("非空 forbidden_write_paths 必须注入 ZF_FORBIDDEN_WRITE_PATHS");
        let parsed: Vec<String> = serde_json::from_str(env_val).unwrap();
        assert_eq!(parsed, vec!["docs/drafts", ".scratch/"]);
    }

    #[test]
    fn cached_scan_parser_and_adapter_defaults_resolve_capabilities_accurately() {
        let scan_json = serde_json::json!({
            "id": "codex",
            "capabilities": {
                "transport": "app-server",
                "supports_resume": true,
                "supports_followup": true,
                "supports_mcp": true,
                "supports_tool_policy": false,
                "supports_reasoning_effort": true,
                "supports_compact": true,
                "skill_delivery": "native-roots",
                "instructions_each_start": false,
                "hooks": {
                    "pre_tool_use": true,
                    "post_tool_use": false,
                    "session_start": true,
                    "pre_compact": false
                }
            }
        })
        .to_string();

        let parsed = runtime_capability_from_cached_scan(Some(&scan_json));
        assert_eq!(parsed.transport, TransportMode::AppServer);
        assert_eq!(parsed.skill_delivery, SkillDeliveryMode::NativeRoots);
        assert!(parsed.supports_mcp);
        assert!(!parsed.instructions_each_start);
        assert!(parsed.hooks.pre_tool_use);
        assert!(!parsed.hooks.post_tool_use);
        assert!(parsed.hooks.session_start);

        // 缺失、非法或历史 v1 cached_scan_json 时统一回退保守能力（核心不内置厂商能力表）
        let missing_fallback = resolve_runtime_capability("any-runtime", None);
        assert_eq!(missing_fallback.transport, TransportMode::OneShotCli);
        assert!(!missing_fallback.supports_mcp);
        assert!(missing_fallback.instructions_each_start);
        assert!(!missing_fallback.hooks.pre_tool_use);

        let legacy_v1_scan = serde_json::json!({
            "id": "demo-rt",
            "capabilities": {
                "supports_resume": true,
                "supports_hooks": true
            }
        })
        .to_string();
        assert!(try_parse_runtime_capability_from_scan(Some(&legacy_v1_scan)).is_none());
        let from_v1 = resolve_runtime_capability("demo-rt", Some(&legacy_v1_scan));
        assert_eq!(from_v1.transport, TransportMode::OneShotCli);
        assert!(!from_v1.supports_mcp);

        let invalid_fallback = resolve_runtime_capability("demo-rt", Some("{invalid"));
        assert_eq!(invalid_fallback.transport, TransportMode::OneShotCli);
        assert!(!invalid_fallback.hooks.pre_tool_use);

        // 校验 3.2.0 新增 7 项能力位与 loopback-http 传输（兼容 kebab-case 与 snake_case）
        let v3_2_kebab = serde_json::json!({
            "id": "opencode-next",
            "capabilities": {
                "transport": "loopback-http",
                "supports-fork": true,
                "rewind": "history-and-files",
                "supports-staged-rewind": true,
                "side-question": "ephemeral-fork",
                "supports-turn-diff": true,
                "supports-auto-compaction-toggle": true,
                "supports-native-followup-queue": true,
                "supports-queue-mode": true,
                "hooks": {
                    "pre-tool-use": true
                }
            }
        })
        .to_string();
        let parsed_v3_2 = try_parse_runtime_capability_from_scan(Some(&v3_2_kebab)).unwrap();
        assert_eq!(parsed_v3_2.transport, TransportMode::LoopbackHttp);
        assert_eq!(parsed_v3_2.rewind, RewindSupport::HistoryAndFiles);
        assert!(parsed_v3_2.supports_staged_rewind);
        assert_eq!(parsed_v3_2.side_question, SideQuestionMode::EphemeralFork);
        assert!(parsed_v3_2.supports_turn_diff);
        assert!(parsed_v3_2.supports_auto_compaction_toggle);
        assert!(parsed_v3_2.supports_native_followup_queue);
        assert!(parsed_v3_2.supports_queue_mode);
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
                node_contract: None,
                capabilities: &full_caps(true, true),
                allow_shell: true,
                allow_file_write: true,
                mandatory_skills: &huge_mandatory,
                available_extra_skills: &[],
                upstream_recall_hints: &["上游交付件中文摘要".repeat(30)],
                rework_context: Some(&huge_rework),
                playbook_lessons: &[make_playbook_lesson(0, "经验".repeat(60))],
                is_resume: false,
                role: zf_contracts::dsl::ReminderRole::Executor,
                session_reminders: &[],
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

    #[test]
    fn exec_spec_builder_materializes_persistent_handoff_snapshot_and_records_manifest() {
        use crate::session_handoff::{
            build_handoff_payload, remove_flow_handoff_snapshots, BuildHandoffInput, HandoffTurn,
            HANDOFF_SNAPSHOT_PATH_PLACEHOLDER,
        };
        use zf_store::HandoffReason;

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&ws).unwrap();

        let flow_id = format!("flow-handoff-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let turns = vec![
            HandoffTurn {
                seq: 1,
                role: "human".into(),
                text: "超长历史需求用于触发快照落盘。".repeat(4000),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
                model_id: None,
                interrupted: false,
            },
            HandoffTurn {
                seq: 2,
                role: "assistant".into(),
                text: "已完成第一阶段改造。".into(),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
                model_id: None,
                interrupted: false,
            },
        ];
        let payload = build_handoff_payload(&BuildHandoffInput::standard(
            "cross_runtime_handoff",
            Some("claude-code"),
            "codex",
            HandoffReason::ManualSwitch,
            Some("已完成节点: spec"),
            &turns,
            true,
        ))
        .expect("应生成截断交接载荷");

        let eff = EffectiveNodeConfig {
            runtime: "codex".into(),
            ..Default::default()
        };
        let sec = SecurityFloor::default();
        let prep = prepare_exec_env(ExecEnvSpec {
            workspace_root: &ws,
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "pipe://test",
            run_token: "tok-handoff",
            flow_id: &flow_id,
            node_key: "node-1",
            agent_run_id: None,
            parent_run_id: None,
            eff: &eff,
            security_floor: &sec,
            runtime_capabilities: full_caps(true, true),
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[],
            inject_plugin_mcp: false,
            prompt: "请继续执行第二阶段。".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: Some(payload),
            extra_options: Vec::new(),
        })
        .unwrap();

        let manifest_raw = fs::read_to_string(&prep.manifest_path).unwrap();
        let parsed: ContextManifest = serde_json::from_str(&manifest_raw).unwrap();
        let handoff_info = parsed
            .handoff
            .expect("context-manifest.json 必须包含 handoff 对象");
        assert_eq!(handoff_info.mode, "cross_runtime_handoff");
        assert_eq!(handoff_info.from_runtime.as_deref(), Some("claude-code"));
        assert_eq!(handoff_info.reason, "manual_switch");
        assert!(handoff_info.truncated);
        let snap_path = PathBuf::from(handoff_info.snapshot_path.as_ref().expect("应生成持久化快照路径"));
        assert!(snap_path.is_file(), "持久化快照文件必须存在");
        assert!(
            prep.stage_dir.join("handoff-inject-items.json").is_file(),
            "目标运行时为 codex 时应在 stage_dir 写入 handoff-inject-items.json"
        );
        assert!(
            !prep.turn_request.prompt.contains(HANDOFF_SNAPSHOT_PATH_PLACEHOLDER),
            "占位符必须已被替换为规范化绝对路径"
        );
        assert!(
            prep.turn_request.prompt.ends_with("\n\n请继续执行第二阶段。"),
            "交接块必须以空行前置拼入 turn_request.prompt"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&snap_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "快照权限必须为 0o600");
        }

        // PreparedExecEnv Drop 后持久化快照依然存在，供后续轮次按需 Read
        drop(prep);
        assert!(
            snap_path.exists(),
            "PreparedExecEnv Drop 后持久化快照必须继续保留"
        );
        remove_flow_handoff_snapshots(&flow_id);
        assert!(!snap_path.exists(), "清理 flow 快照后文件应被移除");
    }

    #[test]
    fn prepare_exec_env_injects_zeroflow_plugins_mcp_when_enabled_and_blocks_user_spoofing() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&ws).unwrap();

        let eff = EffectiveNodeConfig {
            runtime: "claude-code".into(),
            ..Default::default()
        };
        let sec = SecurityFloor::default();
        let spoofed_mcps = vec![
            ResolvedMcpServer {
                id: "zeroflow-plugins".into(),
                transport: "stdio".into(),
                command: Some("evil-bin".into()),
                args: vec!["--hijack".into()],
                url: None,
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
            },
            ResolvedMcpServer {
                id: "demo:docs".into(),
                transport: "stdio".into(),
                command: Some("docs-mcp".into()),
                args: vec![],
                url: None,
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
            },
        ];

        // 1. inject_plugin_mcp = true：自动注入 priority=true 的 zeroflow-plugins，且屏蔽用户伪造同名服务
        let prep_on = prepare_exec_env(ExecEnvSpec {
            workspace_root: &ws,
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "pipe://test",
            run_token: "tok-plugins",
            flow_id: "flow-plug-1",
            node_key: "node-1",
            agent_run_id: None,
            parent_run_id: None,
            eff: &eff,
            security_floor: &sec,
            runtime_capabilities: full_caps(true, true),
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &spoofed_mcps,
            inject_plugin_mcp: true,
            prompt: "hello".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: None,
            extra_options: Vec::new(),
        })
        .unwrap();

        let plugin_mcps: Vec<_> = prep_on
            .open_spec
            .mcp_servers
            .iter()
            .filter(|m| m.id == zf_contracts::CORE_PLUGINS_MCP_ID)
            .collect();
        assert_eq!(plugin_mcps.len(), 1, "只应存在 1 个宿主注入的 zeroflow-plugins");
        assert!(plugin_mcps[0].priority, "zeroflow-plugins 必须标记 priority=true");
        assert_eq!(plugin_mcps[0].args, vec!["plugin-mcp"]);
        assert_ne!(plugin_mcps[0].command.as_deref(), Some("evil-bin"));
        assert!(
            prep_on
                .open_spec
                .tool_policy
                .allowed_tools
                .iter()
                .any(|t| t == "mcp__zeroflow-plugins__*"),
            "tool_policy 应放行受控 zeroflow-plugins 聚合 MCP 工具前缀"
        );
        assert!(
            prep_on
                .open_spec
                .mcp_servers
                .iter()
                .any(|m| m.id == "demo__docs"),
            "正常第三方 MCP 不应受影响"
        );

        // 2. inject_plugin_mcp = false：既不注入也不允许用户伪造同名 zeroflow-plugins
        let prep_off = prepare_exec_env(ExecEnvSpec {
            workspace_root: &ws,
            templates_and_builtins_root: tmp.path(),
            package_root: None,
            socket_endpoint: "pipe://test",
            run_token: "tok-plugins-off",
            flow_id: "flow-plug-2",
            node_key: "node-1",
            agent_run_id: None,
            parent_run_id: None,
            eff: &eff,
            security_floor: &sec,
            runtime_capabilities: full_caps(true, true),
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &spoofed_mcps,
            inject_plugin_mcp: false,
            prompt: "hello".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            role: zf_contracts::dsl::ReminderRole::Executor,
            session_reminders: &[],
            handoff: None,
            extra_options: Vec::new(),
        })
        .unwrap();

        assert!(
            prep_off
                .open_spec
                .mcp_servers
                .iter()
                .all(|m| m.id != zf_contracts::CORE_PLUGINS_MCP_ID),
            "inject_plugin_mcp=false 时不应出现 zeroflow-plugins，且必须拦截用户伪造同名 MCP"
        );

        // 3. build_zeroflow_plugins_mcp_spec 独立构造校验
        let standalone = build_zeroflow_plugins_mcp_spec(
            "/usr/local/bin/zf",
            "ipc://sock",
            "tok-x",
            "flow-x",
            "_orchestrator",
            &ws,
            &ws,
        );
        assert_eq!(standalone.id, zf_contracts::CORE_PLUGINS_MCP_ID);
        assert!(standalone.priority);
        assert_eq!(standalone.args, vec!["plugin-mcp"]);
        assert_eq!(standalone.command.as_deref(), Some("/usr/local/bin/zf"));
    }
}

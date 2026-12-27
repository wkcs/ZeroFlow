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
    pub prompt_brief: Option<String>,
    pub artifacts: Vec<NodeContractArtifact>,
    pub human_review_required: bool,
    pub human_review_artifacts: Vec<String>,
    pub human_review_checklist: Vec<String>,
    pub outputs: Vec<NodeContractOutput>,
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
    pub prompt: String,
    pub attachments: Vec<AttachmentItem>,
    pub upstream_recall_hints: &'a [String],
    pub rework_context: Option<&'a str>,
    /// RSI Playbook 中经验证生效的历史实战经验（受 L4 1500 字节总预算约束）。
    pub playbook_lessons: &'a [zf_contracts::model::PlaybookLesson],
    pub node_contract: Option<&'a NodeContractContext>,
    pub resume_session_id: Option<String>,
    /// 可选的双轨跨运行时交接载荷（在 `prepare_exec_env` 中统一落盘快照并前置拼入 prompt）。
    pub handoff: Option<crate::session_handoff::PreparedHandoffPayload>,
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

/// 构造缺省保守运行时能力（在未知适配器或无法推断能力时使用）。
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
        },
    }
}

/// 按适配器 ID 构造未扫描时的已知基线能力，避免未扫描 Claude/Codex 时盲裁掉 MCP 与 Hook。
pub fn default_capability_for_adapter(adapter_id: &str) -> RuntimeCapability {
    let norm = adapter_id.trim().to_ascii_lowercase();
    if norm.contains("claude") {
        RuntimeCapability {
            transport: TransportMode::NativeStream,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
            },
        }
    } else if norm.contains("codex") {
        RuntimeCapability {
            transport: TransportMode::AppServer,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start: false,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
            },
        }
    } else if norm.contains("opencode") {
        RuntimeCapability {
            transport: TransportMode::OneShotCli,
            supports_resume: true,
            supports_followup: false,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: false,
            supports_compact: false,
            skill_delivery: SkillDeliveryMode::PromptIndexOnly,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: false,
            },
        }
    } else if norm == "agy" || norm.contains("antigravity") {
        RuntimeCapability {
            transport: TransportMode::Acp,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: false,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: false,
            },
        }
    } else if norm.contains("codebuddy") {
        RuntimeCapability {
            transport: TransportMode::NativeStream,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: false,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: false,
            },
        }
    } else if norm == "pi" {
        RuntimeCapability {
            transport: TransportMode::AppServer,
            supports_resume: true,
            supports_followup: true,
            // 未扫描前保守声明 false，避免未内置 MCP 的旧版/社区版 Pi 误走 MCP；扫描实测命中内置 MCP 后自动覆盖为 true
            supports_mcp: false,
            supports_tool_policy: true,
            supports_reasoning_effort: true,
            supports_compact: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
            },
        }
    } else if norm.contains("qoder") || norm.contains("grok") || norm == "dsh" {
        let is_grok = norm.contains("grok");
        RuntimeCapability {
            transport: TransportMode::Acp,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: is_grok,
            supports_compact: false,
            skill_delivery: SkillDeliveryMode::PromptIndexOnly,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: is_grok,
            },
        }
    } else {
        default_conservative_capability()
    }
}

/// 尝试从 `RuntimeConfigRecord.cached_scan_json` 解析缓存探测能力。
/// 严格校验 v2 schema 必填字段（`transport` 字符串与 `hooks` 对象），防止历史 v1 缓存被误解析为全禁用 Hook。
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
        _ => return None,
    };
    let hooks_obj = cap.get("hooks").and_then(|v| v.as_object())?;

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
    let hook_flag = |k: &str| {
        hooks_obj
            .get(k)
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    };

    Some(RuntimeCapability {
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
        },
    })
}

/// 从 `RuntimeConfigRecord.cached_scan_json` 解析缓存探测能力；缺省返回保守能力。
pub fn runtime_capability_from_cached_scan(cached_scan_json: Option<&str>) -> RuntimeCapability {
    try_parse_runtime_capability_from_scan(cached_scan_json)
        .unwrap_or_else(default_conservative_capability)
}

/// 优先采用 `cached_scan_json` 中的真实探测能力；尚未扫描或解析失败时按适配器基线兜底。
pub fn resolve_runtime_capability(
    adapter_id: &str,
    cached_scan_json: Option<&str>,
) -> RuntimeCapability {
    try_parse_runtime_capability_from_scan(cached_scan_json)
        .unwrap_or_else(|| default_capability_for_adapter(adapter_id))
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
        assert!(plugin.join(".claude/skills/demo/SKILL.md").is_file());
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
            });
        assert!(assembled_index_only
            .system_prompt
            .contains(&bundle.skills[0].skill_md_path.display().to_string()));
        assert!(assembled_index_only
            .system_prompt
            .contains("ZeroFlow 核心协作规范"));
        assert!(assembled.system_prompt.contains("## 工具访问策略"));
        assert!(assembled.system_prompt.contains("allow_shell=false"));
        assert!(assembled.system_prompt.contains("禁止直接修改工作区业务代码文件"));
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
            artifacts: many_artifacts,
            human_review_required: true,
            human_review_artifacts: vec!["design-spec-00".into()],
            human_review_checklist: vec![],
            outputs: vec![NodeContractOutput {
                id: "done".into(),
                label: "完成".into(),
                kind: "normal".into(),
            }],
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
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            handoff: None,
        })
        .unwrap();

        let ss = prep
            .request
            .hooks
            .iter()
            .find(|h| h.event == HookEventKind::SessionStart)
            .unwrap();
        assert_eq!(ss.matcher.as_deref(), Some("compact|resume|clear"));
        // 绝不注入 Stop Hook
        assert!(!prep
            .request
            .hooks
            .iter()
            .any(|h| format!("{:?}", h.event) == "Stop"));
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
            prompt: "audit".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            handoff: None,
        })
        .unwrap();

        // 绝不内联技能正文，且不在根目录生成 Claude 私有 mcp.json / hooks.json
        assert!(!prep
            .request
            .system_prompt
            .contains("UNIQUE_BODY_SECRET_TOKEN_XYZ"));
        assert!(!prep.root_dir.join("mcp.json").exists());
        assert!(!prep.root_dir.join("hooks.json").exists());
        // 第三方 MCP 命名空间清洗为 `__` 并去重，且 zeroflow-ui 标记为 priority=true
        assert_eq!(prep.request.mcp_servers.len(), 2);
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
            supports_followup: false,
            supports_mcp: false,
            supports_tool_policy: false,
            supports_reasoning_effort: false,
            supports_compact: false,
            skill_delivery: SkillDeliveryMode::PromptIndexOnly,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: false,
                session_start: false,
                pre_compact: false,
            },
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
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            handoff: None,
        })
        .unwrap();

        // supports_mcp = false 时必须彻底裁剪 MCP 与 mcp__* 工具白名单
        assert!(prep.request.mcp_servers.is_empty());
        assert!(!prep
            .request
            .tool_policy
            .allowed_tools
            .iter()
            .any(|t| t.starts_with("mcp__")));
        // 仅保留 PreToolUse（核心 + 自定义），其余不支持的事件全部裁剪
        assert_eq!(prep.request.hooks.len(), 2);
        assert!(prep
            .request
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
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            handoff: None,
        })
        .unwrap();
        assert!(
            !prep_empty
                .request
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
            prompt: "go".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            handoff: None,
        })
        .unwrap();
        let env_val = prep_guarded
            .request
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

        // 缺失、非法或历史 v1 cached_scan_json 时按适配器基线兜底
        let claude_fallback = resolve_runtime_capability("claude-code", None);
        assert!(claude_fallback.supports_mcp);
        assert!(claude_fallback.hooks.pre_tool_use);

        // 历史 v1 缓存无 transport 与 hooks 对象：必须返回 None 并回退到完整基线能力，避免安全门禁静默失效
        let legacy_v1_scan = serde_json::json!({
            "id": "claude-code",
            "capabilities": {
                "supports_resume": true,
                "supports_hooks": true
            }
        })
        .to_string();
        assert!(try_parse_runtime_capability_from_scan(Some(&legacy_v1_scan)).is_none());
        let claude_from_v1 = resolve_runtime_capability("claude-code", Some(&legacy_v1_scan));
        assert_eq!(claude_from_v1.transport, TransportMode::NativeStream);
        assert!(claude_from_v1.supports_mcp);
        assert!(claude_from_v1.supports_tool_policy);
        assert!(claude_from_v1.hooks.pre_tool_use);

        // Codex 未扫描基线对齐 v2 真实能力（AppServer + NativeRoots + 全 4 项 Hook + 工具策略）
        let codex_fallback = resolve_runtime_capability("codex", Some("{invalid"));
        assert_eq!(codex_fallback.transport, TransportMode::AppServer);
        assert_eq!(codex_fallback.skill_delivery, SkillDeliveryMode::NativeRoots);
        assert!(codex_fallback.supports_mcp);
        assert!(codex_fallback.supports_tool_policy);
        assert!(!codex_fallback.instructions_each_start);
        assert!(codex_fallback.hooks.pre_tool_use);
        assert!(codex_fallback.hooks.post_tool_use);
        assert!(codex_fallback.hooks.session_start);
        assert!(codex_fallback.hooks.pre_compact);

        // OpenCode 与 Cursor 保持保守 OneShotCli，但具备受管 Overlay 的工具策略与 4 项 Hook
        let opencode_fallback = resolve_runtime_capability("opencode", None);
        assert_eq!(opencode_fallback.transport, TransportMode::OneShotCli);
        assert!(opencode_fallback.supports_mcp);
        assert!(opencode_fallback.supports_tool_policy);
        assert_eq!(
            opencode_fallback.skill_delivery,
            SkillDeliveryMode::PromptIndexOnly
        );
        assert!(opencode_fallback.instructions_each_start);
        assert!(opencode_fallback.hooks.pre_tool_use);
        assert!(opencode_fallback.hooks.post_tool_use);
        assert!(opencode_fallback.hooks.session_start);
        assert!(!opencode_fallback.hooks.pre_compact);

        let qoder_fallback = resolve_runtime_capability("qoder", None);
        assert_eq!(qoder_fallback.transport, TransportMode::Acp);
        assert!(qoder_fallback.supports_mcp);
        assert!(qoder_fallback.supports_tool_policy);
        assert_eq!(
            qoder_fallback.skill_delivery,
            SkillDeliveryMode::PromptIndexOnly
        );
        assert!(qoder_fallback.instructions_each_start);

        let pi_fallback = resolve_runtime_capability("pi", None);
        assert_eq!(pi_fallback.transport, TransportMode::AppServer);
        assert!(!pi_fallback.supports_mcp);
        assert!(pi_fallback.supports_compact);
        assert_eq!(pi_fallback.skill_delivery, SkillDeliveryMode::NativeRoots);
        assert!(pi_fallback.hooks.pre_tool_use);
        assert!(pi_fallback.hooks.pre_compact);

        let agy_fallback = resolve_runtime_capability("agy", None);
        assert_eq!(agy_fallback.transport, TransportMode::Acp);
        assert!(agy_fallback.supports_mcp);
        assert!(agy_fallback.supports_followup);
        assert_eq!(agy_fallback.skill_delivery, SkillDeliveryMode::NativeRoots);
        assert!(agy_fallback.hooks.pre_tool_use);

        let unknown_fallback = resolve_runtime_capability("unknown-cli", None);
        assert!(!unknown_fallback.supports_mcp);
        assert!(unknown_fallback.instructions_each_start);
        assert!(!unknown_fallback.hooks.pre_tool_use);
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
    fn exec_spec_builder_materializes_handoff_snapshot_and_records_manifest() {
        use crate::session_handoff::{
            build_handoff_payload, BuildHandoffInput, HandoffTurn, HANDOFF_SNAPSHOT_PATH_PLACEHOLDER,
        };
        use zf_store::HandoffReason;

        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        fs::create_dir_all(&ws).unwrap();

        let turns = vec![
            HandoffTurn {
                seq: 1,
                role: "human".into(),
                text: "超长历史需求用于触发快照落盘。".repeat(3000),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
            },
            HandoffTurn {
                seq: 2,
                role: "assistant".into(),
                text: "已完成第一阶段改造。".into(),
                attachments: vec![],
                tools: vec![],
                runtime_id: Some("claude-code".into()),
            },
        ];
        let payload = build_handoff_payload(&BuildHandoffInput {
            mode: "cross_runtime_handoff",
            from_runtime: Some("claude-code"),
            to_runtime: "codex",
            reason: HandoffReason::ManualSwitch,
            state_header: Some("已完成节点: spec"),
            turns: &turns,
            allow_snapshot_file: true,
        })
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
            flow_id: "flow-handoff",
            node_key: "node-1",
            agent_run_id: None,
            parent_run_id: None,
            eff: &eff,
            security_floor: &sec,
            runtime_capabilities: full_caps(true, true),
            resolved_skills: &[],
            available_extra_skills: &[],
            resolved_mcps: &[],
            prompt: "请继续执行第二阶段。".into(),
            attachments: vec![],
            upstream_recall_hints: &[],
            rework_context: None,
            playbook_lessons: &[],
            node_contract: None,
            resume_session_id: None,
            handoff: Some(payload),
        })
        .unwrap();

        let snap_path = prep.stage_dir.join("handoff-transcript.md");
        assert!(snap_path.is_file(), "快照文件必须写入 stage_dir");
        assert!(
            !prep.request.prompt.contains(HANDOFF_SNAPSHOT_PATH_PLACEHOLDER),
            "占位符必须已被替换为规范化绝对路径"
        );
        assert!(
            prep.request.prompt.ends_with("\n\n请继续执行第二阶段。"),
            "交接块必须以空行前置拼入 request.prompt"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&snap_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "快照权限必须为 0o600");
        }

        let manifest_raw = fs::read_to_string(&prep.manifest_path).unwrap();
        let parsed: ContextManifest = serde_json::from_str(&manifest_raw).unwrap();
        let handoff_info = parsed
            .handoff
            .expect("context-manifest.json 必须包含 handoff 对象");
        assert_eq!(handoff_info.mode, "cross_runtime_handoff");
        assert_eq!(handoff_info.from_runtime.as_deref(), Some("claude-code"));
        assert_eq!(handoff_info.reason, "manual_switch");
        assert!(handoff_info.truncated);
        assert!(handoff_info.snapshot_path.is_some());

        let snap_path_clone = snap_path.clone();
        drop(prep);
        assert!(
            !snap_path_clone.exists(),
            "PreparedExecEnv Drop 后必须自动清理快照文件"
        );
    }
}

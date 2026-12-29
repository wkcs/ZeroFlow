//! 纯函数上下文装配器（KV-Cache 稳定前缀 + 整页 `minijinja` 强类型模板 + 严格字节预算）。
//!
//! 所有面向 Agent 的固定文案均来自 `crates/zf-contracts/prompts/` 下的整页 `.md.j2` 模板，
//! 本文件只负责构建强类型 ViewModel 与字节预算控制。

use serde::{Deserialize, Serialize};
use zf_contracts::dsl::ReminderRole;
use zf_contracts::prompts::{
    render_prompt, ContractArtifactVm, ContractOutputVm, ExtraSkillVm, MandatorySkillVm,
    NodeContractVm, OrchestratorContractVm, PromptTemplate, ReminderVm, SessionResumeVm,
    SkillsNavVm,
};
use zf_contracts::zeroflow_runtime::types::{RuntimeCapability, SkillDeliveryMode};

use super::skill_bundle::BundledSkillMeta;
use super::{AvailableSkillHint, NodeContractContext};

/// L3 技能导航段硬字节上限（8 KiB）。
pub const SKILLS_SECTION_MAX_BYTES: usize = 8192;
/// 恢复态增量段硬字节上限（1500 B）。
pub const DYNAMIC_SECTION_MAX_BYTES: usize = 1500;

/// 各上下文层字节统计（供审计清单与 dev_trace 消费）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ContextLayerBytes {
    pub l1_agent_bytes: usize,
    pub l2_contract_bytes: usize,
    pub l3_skills_bytes: usize,
    pub l4_dynamic_bytes: usize,
}

/// 上下文装配纯函数入参。
pub struct ContextAssembleInput<'a> {
    pub flow_id: &'a str,
    pub node_key: &'a str,
    pub agent_persona_md: &'a str,
    pub node_contract: Option<&'a NodeContractContext>,
    pub capabilities: &'a RuntimeCapability,
    pub allow_shell: bool,
    pub allow_file_write: bool,
    pub mandatory_skills: &'a [BundledSkillMeta],
    pub available_extra_skills: &'a [AvailableSkillHint],
    pub upstream_recall_hints: &'a [String],
    pub rework_context: Option<&'a str>,
    pub playbook_lessons: &'a [zf_contracts::model::PlaybookLesson],
    pub is_resume: bool,
    /// 当前会话真实角色（显式传入，彻底修复子编排首轮按 `node_key` 猜角色导致的错判 Bug）。
    pub role: ReminderRole,
    /// 当前会话应注入的工作流 `session_reminders`（由装配器按 role / node / when 过滤）。
    pub session_reminders: &'a [zf_contracts::dsl::SessionReminderSpec],
}

/// 上下文装配纯函数产物。
#[derive(Debug, Clone)]
pub struct AssembledContext {
    pub system_prompt: String,
    pub layer_bytes: ContextLayerBytes,
    pub artifacts_injected: Vec<String>,
    pub template_version: Option<String>,
}

/// 按 KV-Cache 稳定前缀结构（L1 角色 + L2 契约与纪律 + L3 技能导航）装配系统提示词。
/// 动态信息（返工、上游 Handoff、Playbook）默认在 User Turn `dispatch/task_turn.md.j2` 直连注入；
/// 若调用方仍显式传入非空 `rework_context` / `upstream_recall_hints` / `playbook_lessons`，
/// 则按严格 1500 B 预算渲染兼容 `<zeroflow_dynamic_context>` 段。
pub fn assemble_context(input: &ContextAssembleInput<'_>) -> AssembledContext {
    let artifacts_injected: Vec<String> = input
        .node_contract
        .map(|c| c.artifacts.iter().map(|a| a.path.clone()).collect())
        .unwrap_or_default();

    // 恢复态且运行时长会话已持久化系统指令：仅下发精简增量状态提醒（总预算严格 <= 1500B）
    if input.is_resume && !input.capabilities.instructions_each_start {
        let (delta, tpl_ver) = render_resume_delta(
            input.flow_id,
            input.node_key,
            input.rework_context,
            &artifacts_injected,
        );
        let l4_bytes = delta.len();
        return AssembledContext {
            system_prompt: delta,
            layer_bytes: ContextLayerBytes {
                l4_dynamic_bytes: l4_bytes,
                ..Default::default()
            },
            artifacts_injected,
            template_version: Some(tpl_ver),
        };
    }

    // L1: 角色身份层
    let l1 = if input.agent_persona_md.trim().is_empty() {
        String::new()
    } else {
        format!("{}\n", input.agent_persona_md.trim())
    };

    // L2: 整页节点/编排静态契约 + 已过滤的工作流声明式会话纪律 + tool_cli 演化补充规范
    let mut reminders =
        filter_session_reminders(input.role, input.node_key, input.session_reminders, false);
    let cli_overlay = zf_contracts::hook_rules::load_evolution_tool_cli_overlays(None);
    if !cli_overlay.cli_guidance.is_empty() {
        reminders.push(ReminderVm {
            title: "CLI 工具演化补充规范".into(),
            content: cli_overlay
                .cli_guidance
                .iter()
                .map(|g| format!("- {g}"))
                .collect::<Vec<_>>()
                .join("\n"),
        });
    }
    let (l2, tpl_ver) = render_l2_contract(
        input.flow_id,
        input.node_key,
        input.role,
        input.node_contract,
        input.capabilities.supports_mcp,
        input.allow_shell,
        input.allow_file_write,
        reminders,
    );

    // L3: 技能导航层（全渐进披露、零正文内联、硬上限 8 KiB）
    let l3 = render_l3_skills(
        input.capabilities.skill_delivery,
        input.mandatory_skills,
        input.available_extra_skills,
    );

    // L4（兼容层）：主派发路径默认传空以保持 KV-Cache 稳定前缀；仅在显式传参时按 <= 1500 B 预算渲染
    let l4 = render_l4_dynamic(
        input.rework_context,
        input.upstream_recall_hints,
        input.playbook_lessons,
    );

    let layer_bytes = ContextLayerBytes {
        l1_agent_bytes: l1.len(),
        l2_contract_bytes: l2.len(),
        l3_skills_bytes: l3.len(),
        l4_dynamic_bytes: l4.len(),
    };

    let mut sections = Vec::new();
    for s in [l1, l2, l3, l4] {
        if !s.is_empty() {
            sections.push(s);
        }
    }
    AssembledContext {
        system_prompt: sections.join("\n"),
        layer_bytes,
        artifacts_injected,
        template_version: Some(tpl_ver),
    }
}

/// 按真实角色、节点键与触发时机过滤工作流 `session_reminders`。
pub fn filter_session_reminders(
    role: ReminderRole,
    node_key: &str,
    reminders: &[zf_contracts::dsl::SessionReminderSpec],
    is_recovery: bool,
) -> Vec<ReminderVm> {
    let node_opt = (node_key != "_orchestrator" && !node_key.trim().is_empty()).then_some(node_key);
    reminders
        .iter()
        .filter(|rem| rem.applies(role, node_opt, is_recovery))
        .map(|rem| ReminderVm {
            title: rem.title_or_default().to_string(),
            content: rem.content.trim().to_string(),
        })
        .collect()
}

/// 渲染工作流 `session_reminders`（使用整页节点/编排模板中的 `<zeroflow_session_reminders>` 块）。
pub fn render_session_reminders(
    role: ReminderRole,
    node_key: &str,
    reminders: &[zf_contracts::dsl::SessionReminderSpec],
    is_recovery: bool,
) -> String {
    let items = filter_session_reminders(role, node_key, reminders, is_recovery);
    if items.is_empty() {
        return String::new();
    }
    let mut out = String::from("<zeroflow_session_reminders>\n## 工作流声明式会话纪律（workflow.zf.yaml `session_reminders`，硬约束）\n");
    for rem in items {
        out.push_str(&format!("### {}\n{}\n", rem.title, rem.content));
    }
    out.push_str("</zeroflow_session_reminders>\n");
    out
}

/// 渲染恢复态增量提醒：返工指令最高优先级，整体严格 <= DYNAMIC_SECTION_MAX_BYTES。
fn render_resume_delta(
    flow_id: &str,
    node_key: &str,
    rework_context: Option<&str>,
    artifacts_injected: &[String],
) -> (String, String) {
    let rendered = render_prompt(
        PromptTemplate::SessionResume,
        &SessionResumeVm {
            mode: "resume_delta".into(),
            flow_id: flow_id.to_string(),
            node_key: node_key.to_string(),
            rework_context: rework_context
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            focus_artifacts: artifacts_injected.to_vec(),
            ..Default::default()
        },
    );
    let mut out = format!("{}\n", rendered.text);
    if out.len() > DYNAMIC_SECTION_MAX_BYTES {
        let footer = "</zeroflow_resume_delta>\n";
        let max_prefix = DYNAMIC_SECTION_MAX_BYTES.saturating_sub(footer.len() + 1);
        out = truncate_utf8_bytes(&out, max_prefix);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(footer);
    }
    (out, rendered.template_version)
}

#[allow(clippy::too_many_arguments)]
fn render_l2_contract(
    flow_id: &str,
    node_key: &str,
    role: ReminderRole,
    contract: Option<&NodeContractContext>,
    supports_mcp: bool,
    allow_shell: bool,
    allow_file_write: bool,
    session_reminders: Vec<ReminderVm>,
) -> (String, String) {
    let artifacts: Vec<ContractArtifactVm> = contract
        .map(|ctx| {
            ctx.artifacts
                .iter()
                .map(|a| ContractArtifactVm {
                    name: a.name.clone(),
                    artifact_type: a.artifact_type.clone(),
                    required: a.required,
                    review_required: a.review_required,
                    path: a.path.clone(),
                    description: a
                        .description
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    template: a
                        .template
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                })
                .collect()
        })
        .unwrap_or_default();
    let outputs: Vec<ContractOutputVm> = contract
        .map(|ctx| {
            ctx.outputs
                .iter()
                .map(|o| ContractOutputVm {
                    id: o.id.clone(),
                    label: o.label.clone(),
                    kind: o.kind.clone(),
                })
                .collect()
        })
        .unwrap_or_default();

    let rendered = if role == ReminderRole::Orchestrator {
        let is_root = contract
            .map(|c| c.role_label == "root_orchestrator")
            .unwrap_or_else(|| node_key == "_orchestrator");
        render_prompt(
            PromptTemplate::OrchestratorContract,
            &OrchestratorContractVm {
                has_contract: contract.is_some(),
                is_root,
                flow_id: flow_id.to_string(),
                node_key: node_key.to_string(),
                node_title: contract.map(|c| c.node_title.clone()).unwrap_or_default(),
                node_kind: contract.map(|c| c.node_kind.clone()).unwrap_or_default(),
                role_label: contract
                    .map(|c| c.role_label.clone())
                    .unwrap_or_else(|| "orchestrator".into()),
                prompt_brief: contract
                    .and_then(|c| c.prompt_brief.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                extra_prompt: contract
                    .and_then(|c| c.extra_prompt.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                artifacts,
                outputs,
                allow_shell,
                allow_file_write,
                supports_mcp,
                session_reminders,
            },
        )
    } else {
        render_prompt(
            PromptTemplate::NodeContract,
            &NodeContractVm {
                has_contract: contract.is_some(),
                flow_id: flow_id.to_string(),
                node_key: node_key.to_string(),
                node_title: contract.map(|c| c.node_title.clone()).unwrap_or_default(),
                node_kind: contract.map(|c| c.node_kind.clone()).unwrap_or_default(),
                role_label: contract
                    .map(|c| c.role_label.clone())
                    .unwrap_or_else(|| "executor".into()),
                prompt_brief: contract
                    .and_then(|c| c.prompt_brief.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
                artifacts,
                human_review_required: contract.is_some_and(|c| c.human_review_required),
                human_review_artifacts: contract
                    .map(|c| c.human_review_artifacts.clone())
                    .unwrap_or_default(),
                human_review_checklist: contract
                    .map(|c| {
                        c.human_review_checklist
                            .iter()
                            .map(|s| s.trim().to_string())
                            .collect()
                    })
                    .unwrap_or_default(),
                outputs,
                allow_shell,
                allow_file_write,
                supports_mcp,
                session_reminders,
                role_mission: contract
                    .and_then(|c| c.role_contract.as_ref())
                    .map(|rc| rc.mission.trim().to_string())
                    .filter(|s| !s.is_empty()),
                role_forbidden: contract
                    .and_then(|c| c.role_contract.as_ref())
                    .map(|rc| rc.forbidden.clone())
                    .unwrap_or_default(),
                shell_mode: contract
                    .and_then(|c| c.capabilities.as_ref())
                    .map(|cap| cap.shell_mode.as_str().to_string()),
                write_scope: contract
                    .and_then(|c| c.capabilities.as_ref())
                    .map(|cap| cap.write_scope.as_str().to_string()),
                write_paths: contract
                    .and_then(|c| c.capabilities.as_ref())
                    .map(|cap| cap.write_paths.clone())
                    .unwrap_or_default(),
                read_budget_summary: contract
                    .and_then(|c| c.capabilities.as_ref())
                    .and_then(|cap| cap.read_budget.as_ref())
                    .and_then(|rb| match (rb.warn_at, rb.max_tool_calls) {
                        (Some(w), Some(m)) => Some(format!("提醒 {w} 次 / 硬上限 {m} 次")),
                        (Some(w), None) => Some(format!("提醒 {w} 次")),
                        (None, Some(m)) => Some(format!("硬上限 {m} 次")),
                        (None, None) => None,
                    }),
                verifiers: contract.map(|c| c.verifiers.clone()).unwrap_or_default(),
            },
        )
    };
    (format!("{}\n", rendered.text), rendered.template_version)
}

fn render_l3_skills(
    delivery: SkillDeliveryMode,
    mandatory: &[BundledSkillMeta],
    extra: &[AvailableSkillHint],
) -> String {
    if mandatory.is_empty() && extra.is_empty() {
        return String::new();
    }
    let delivery_str = match delivery {
        SkillDeliveryMode::NativeRoots => "native_roots",
        SkillDeliveryMode::PromptIndexOnly => "prompt_index_only",
    };
    let evo_skills_root = std::env::var("ZEROFLOW_HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(|s| std::path::PathBuf::from(s).join("evolution").join("skills"));
    let mandatory_vms: Vec<MandatorySkillVm> = mandatory
        .iter()
        .map(|sk| {
            // 优先使用 $ZEROFLOW_HOME/evolution/skills/<id>/SKILL.md 演化覆写
            let resolved_md = evo_skills_root
                .as_ref()
                .map(|r| r.join(&sk.id).join("SKILL.md"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| sk.skill_md_path.clone());
            MandatorySkillVm {
                id: sk.id.clone(),
                description: sk.description.clone(),
                skill_md_path: resolved_md.display().to_string(),
                bundled_resources: sk.bundled_resources.clone(),
            }
        })
        .collect();

    // 先以完整描述构建扩展技能清单，若超出 8 KiB 上限则逐项降级为紧凑行或裁剪
    let mut extra_vms: Vec<ExtraSkillVm> = extra
        .iter()
        .map(|h| ExtraSkillVm {
            id: h.id.clone(),
            description: h.description.trim().to_string(),
            path: h
                .path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            compact: h.description.trim().is_empty(),
        })
        .collect();

    let render_once = |extras: &[ExtraSkillVm]| -> String {
        let r = render_prompt(
            PromptTemplate::SkillsNav,
            &SkillsNavVm {
                delivery: delivery_str.into(),
                mandatory_skills: mandatory_vms.clone(),
                extra_skills: extras.to_vec(),
            },
        );
        format!("{}\n", r.text)
    };

    let mut out = render_once(&extra_vms);
    if out.len() > SKILLS_SECTION_MAX_BYTES {
        for item in &mut extra_vms {
            item.compact = true;
        }
        out = render_once(&extra_vms);
    }
    while out.len() > SKILLS_SECTION_MAX_BYTES && !extra_vms.is_empty() {
        extra_vms.pop();
        out = render_once(&extra_vms);
    }
    if out.len() > SKILLS_SECTION_MAX_BYTES {
        let footer = "</zeroflow_skills>\n";
        let max_prefix = SKILLS_SECTION_MAX_BYTES.saturating_sub(footer.len() + 1);
        out = truncate_utf8_bytes(&out, max_prefix);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(footer);
    }
    out
}

fn render_l4_dynamic(
    rework_context: Option<&str>,
    upstream_hints: &[String],
    lessons: &[zf_contracts::model::PlaybookLesson],
) -> String {
    let mut chunks = Vec::new();
    // 优先级 1：返工与审查要求（最高优先级，绝不得被 Playbook 挤出）
    if let Some(rw) = rework_context.filter(|s| !s.trim().is_empty()) {
        chunks.push(format!("## 返工与审查要求（最高优先级）\n{}\n", rw.trim()));
    }
    // 优先级 2：上游节点可召回交付件提示
    if !upstream_hints.is_empty() {
        let mut block = String::from("## 上游节点召回提示\n");
        for h in upstream_hints {
            block.push_str(&format!("- {}\n", h.trim()));
        }
        block.push_str("- 读取：`zf artifact read --mode summary|section|full|diff --target <node.artifact>`\n");
        chunks.push(block);
    }
    // 优先级 3：经验证生效的历史实战经验（Playbook）
    if !lessons.is_empty() {
        let mut items = String::new();
        for l in lessons {
            let title = l.rule_title.trim();
            let body = l.rule_body.trim();
            if !title.is_empty() && !body.is_empty() {
                items.push_str(&format!("- **{title}**：{body}\n"));
            } else if !body.is_empty() {
                items.push_str(&format!("- {body}\n"));
            } else if !title.is_empty() {
                items.push_str(&format!("- {title}\n"));
            }
        }
        if !items.is_empty() {
            chunks.push(format!("## 历史实战经验（Playbook）\n{items}"));
        }
    }
    if chunks.is_empty() {
        return String::new();
    }

    let footer = "</zeroflow_dynamic_context>\n";
    let mut out = String::from("<zeroflow_dynamic_context>\n");
    let max_inner = DYNAMIC_SECTION_MAX_BYTES.saturating_sub(footer.len());
    for chunk in chunks {
        if out.len() + chunk.len() <= max_inner {
            out.push_str(&chunk);
        } else {
            // 预留 1 字节给末尾换行符，确保最终长度严格 <= DYNAMIC_SECTION_MAX_BYTES
            let remain = max_inner.saturating_sub(out.len() + 1);
            if remain > 16 {
                let clipped = truncate_utf8_bytes(&chunk, remain);
                out.push_str(&clipped);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            break;
        }
    }
    out.push_str(footer);
    out
}

/// 按最大字节数沿 UTF-8 字符边界安全截断，永不 panic。
fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::dsl::{ReminderTrigger, SessionReminderSpec};

    fn reminder(
        title: &str,
        roles: Vec<String>,
        nodes: Vec<String>,
        when: ReminderTrigger,
    ) -> SessionReminderSpec {
        SessionReminderSpec {
            title: Some(title.to_string()),
            content: format!("{title} 正文"),
            when,
            roles,
            nodes,
        }
    }

    #[test]
    fn sub_orchestrator_gets_orchestrator_reminders_not_executor_ones() {
        let reminders = vec![
            reminder("全局纪律", vec![], vec![], ReminderTrigger::Always),
            reminder("仅编排", vec!["orchestrator".into()], vec![], ReminderTrigger::Always),
            reminder("仅执行", vec!["executor".into()], vec![], ReminderTrigger::Always),
            reminder("仅分诊", vec![], vec!["intake".into()], ReminderTrigger::Always),
            reminder("仅恢复", vec![], vec![], ReminderTrigger::RecoveryOnly),
        ];

        // 关键回归：子编排 node_key="sdd-execute"（非 "_orchestrator"）首轮必须被识别为 Orchestrator！
        let sub_orch = render_session_reminders(
            ReminderRole::Orchestrator,
            "sdd-execute",
            &reminders,
            false,
        );
        assert!(sub_orch.contains("### 全局纪律"));
        assert!(sub_orch.contains("### 仅编排"));
        assert!(!sub_orch.contains("### 仅执行"));
        assert!(!sub_orch.contains("### 仅分诊"));
        assert!(!sub_orch.contains("### 仅恢复"));

        let intake = render_session_reminders(ReminderRole::Executor, "intake", &reminders, false);
        assert!(intake.contains("### 全局纪律"));
        assert!(intake.contains("### 仅执行"));
        assert!(intake.contains("### 仅分诊"));
        assert!(!intake.contains("### 仅编排"));
        assert!(!intake.contains("### 仅恢复"));

        let recovered = render_session_reminders(ReminderRole::Executor, "intake", &reminders, true);
        assert!(recovered.contains("### 仅恢复"));
    }

    #[test]
    fn l2_contract_renders_artifacts_review_outputs_and_close_hint() {
        let ctx = NodeContractContext {
            node_title: "分诊".into(),
            node_kind: "task".into(),
            role_label: "executor".into(),
            prompt_brief: Some("只勘查不实现".into()),
            extra_prompt: None,
            artifacts: vec![super::super::NodeContractArtifact {
                name: "triage-brief".into(),
                artifact_type: "markdown".into(),
                path: "triage/brief.md".into(),
                required: true,
                review_required: false,
                description: Some("分诊结论".into()),
                template: Some("templates/triage.md".into()),
            }],
            human_review_required: true,
            human_review_artifacts: vec!["design-spec".into()],
            human_review_checklist: vec!["边界是否清晰".into()],
            outputs: vec![super::super::NodeContractOutput {
                id: "feature".into(),
                label: "特性开发".into(),
                kind: "branch".into(),
            }],
            ..Default::default()
        };
        let (out, ver) = render_l2_contract(
            "f1",
            "intake",
            ReminderRole::Executor,
            Some(&ctx),
            true,
            false,
            false,
            vec![],
        );
        assert_eq!(ver.len(), 12);
        assert!(out.contains("<zeroflow_node_contract>\n## 节点身份\n- flow_id: `f1` | node_key: `intake` (分诊) | kind: `task` | 角色: `executor`\n- 节点补充要求：只勘查不实现\n"), "{out}");
        assert!(out.contains("- `triage-brief` (markdown, 必填, 免审) -> 路径: `triage/brief.md` — 分诊结论 [模板: `templates/triage.md`]"), "{out}");
        assert!(out.contains("`mcp__zeroflow-ui__zf_review_request`"), "{out}");
        assert!(out.contains("  - 边界是否清晰"), "{out}");
        assert!(out.contains("- `feature` (特性开发, kind=`branch`)"), "{out}");
        assert!(out.contains("当前处于受限 `zf-only` 模式"), "{out}");
        assert!(out.contains("禁止直接修改受管工作区业务文件"), "{out}");
        assert!(out.contains("</zeroflow_node_contract>"), "{out}");
    }

    #[test]
    fn l2_orchestrator_contract_renders_extra_prompt_and_scope_hint() {
        let ctx = NodeContractContext {
            node_title: "子流".into(),
            node_kind: "workflow".into(),
            role_label: "sub_orchestrator".into(),
            prompt_brief: None,
            extra_prompt: Some("严禁跳过核验".into()),
            artifacts: vec![],
            human_review_required: false,
            human_review_artifacts: vec![],
            human_review_checklist: vec![],
            outputs: vec![],
            ..Default::default()
        };
        let (sub_out, _) = render_l2_contract(
            "f1",
            "sub",
            ReminderRole::Orchestrator,
            Some(&ctx),
            false,
            true,
            true,
            vec![],
        );
        assert!(sub_out.contains("编排附加要求"), "{sub_out}");
        assert!(sub_out.contains("严禁跳过核验"), "{sub_out}");
        assert!(sub_out.contains("切勿执行 `zf flow archive`"), "{sub_out}");
        assert!(sub_out.contains("当前运行时未启用 MCP"), "{sub_out}");
    }

    #[test]
    fn l3_skills_native_mode_declares_ids_only_and_fixes_backtick() {
        let skills = vec![BundledSkillMeta {
            id: "zf-core".into(),
            description: "核心".into(),
            mandatory: true,
            skill_md_path: std::path::PathBuf::from("/tmp/zf-core/SKILL.md"),
            bundled_resources: vec![],
        }];
        let out = render_l3_skills(SkillDeliveryMode::NativeRoots, &skills, &[]);
        assert!(out.contains("<zeroflow_skills>\n本节点必遵技能"));
        assert!(out.contains("`zf-core`。"), "{out}");

        let extras = vec![AvailableSkillHint {
            id: "demo-extra".into(),
            description: "".into(),
            path: Some("/tmp/demo/SKILL.md".into()),
        }];
        let extra_out = render_l3_skills(SkillDeliveryMode::PromptIndexOnly, &[], &extras);
        assert!(extra_out.contains("- `demo-extra` | path: `/tmp/demo/SKILL.md`"), "{extra_out}");
        assert!(render_l3_skills(SkillDeliveryMode::NativeRoots, &[], &[]).is_empty());
    }
}

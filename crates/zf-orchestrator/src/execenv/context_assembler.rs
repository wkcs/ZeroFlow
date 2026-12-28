//! 4 层纯函数上下文装配器（全渐进披露、零技能正文内联、严格字节预算与恢复态分流）。
//!
//! 所有面向 Agent 的固定文案均来自 `crates/zf-contracts/prompts/system.md` 模板，
//! 本文件只负责按运行期条件决定拼装哪些分段以及列表内容的渲染。

use serde::{Deserialize, Serialize};
use zf_contracts::dsl::ReminderRole;
use zf_contracts::prompts::{TemplateFile, Vars};
use zf_contracts::zeroflow_runtime::types::{RuntimeCapability, SkillDeliveryMode};

use super::skill_bundle::BundledSkillMeta;
use super::{AvailableSkillHint, NodeContractContext};

/// L3 技能导航段硬字节上限（8 KiB）。
pub const SKILLS_SECTION_MAX_BYTES: usize = 8192;
/// L4 动态上下文段硬字节上限（1500 B）。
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
    /// 当前会话应注入的工作流 `session_reminders`（已按 role / node / when 过滤）。
    pub session_reminders: &'a [zf_contracts::dsl::SessionReminderSpec],
}

/// 上下文装配纯函数产物。
#[derive(Debug, Clone)]
pub struct AssembledContext {
    pub system_prompt: String,
    pub layer_bytes: ContextLayerBytes,
    pub artifacts_injected: Vec<String>,
}

/// 按 4 层结构与严格字节预算装配系统提示词。
pub fn assemble_context(input: &ContextAssembleInput<'_>) -> AssembledContext {
    let artifacts_injected: Vec<String> = input
        .node_contract
        .map(|c| c.artifacts.iter().map(|a| a.path.clone()).collect())
        .unwrap_or_default();

    // 恢复态且运行时长会话已持久化系统指令：仅下发精简增量状态提醒（返工指令优先，总预算严格 <= 1500B）
    if input.is_resume && !input.capabilities.instructions_each_start {
        let delta = render_resume_delta(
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
        };
    }

    // L1: 角色身份层
    let l1 = if input.agent_persona_md.trim().is_empty() {
        String::new()
    } else {
        format!("{}\n", input.agent_persona_md.trim())
    };

    // L2: 节点契约层（按 capabilities.supports_mcp 与工具访问策略动态渲染）
    let l2 = render_l2_contract(
        input.flow_id,
        input.node_key,
        input.node_contract,
        input.capabilities.supports_mcp,
        input.allow_shell,
        input.allow_file_write,
    );

    // L2.5: 工作流声明式会话纪律（`when: always` 的提醒首轮即注入；`recovery_only` 交由 SessionStart Hook）
    let reminders = render_session_reminders(input.node_key, input.session_reminders, false);
    let l2 = if reminders.is_empty() {
        l2
    } else {
        format!("{l2}\n{reminders}")
    };

    // L3: 技能导航层（按 skill_delivery 差异化装配：NativeRoots 仅声明必遵技能 ID，避免与原生目录发现重复注入；
    // PromptIndexOnly 注入完整渐进披露路径索引；绝不内联正文、硬上限 8192 字节）
    let l3 = render_l3_skills(
        input.capabilities.skill_delivery,
        input.mandatory_skills,
        input.available_extra_skills,
    );

    // L4: 动态记忆与返工上下文层（返工最高优先级、硬上限 1500 字节）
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
    }
}

/// 渲染工作流 `session_reminders`：顶层编排哨兵 `_orchestrator` 按 orchestrator 角色过滤，其余按 executor 过滤。
/// 返回空串表示无可注入提醒。
pub fn render_session_reminders(
    node_key: &str,
    reminders: &[zf_contracts::dsl::SessionReminderSpec],
    is_recovery: bool,
) -> String {
    let role = if node_key == "_orchestrator" {
        ReminderRole::Orchestrator
    } else {
        ReminderRole::Executor
    };
    let mut items = String::new();
    for rem in reminders {
        if !rem.applies(role, Some(node_key), is_recovery) {
            continue;
        }
        items.push_str(
            &Vars::new()
                .set("title", rem.title_or_default())
                .set("content", rem.content.trim())
                .section_line(TemplateFile::System, "session_reminder_item"),
        );
    }
    if items.is_empty() {
        return String::new();
    }
    let base = Vars::new();
    let mut out = base.section_line(TemplateFile::System, "session_reminders_open");
    out.push_str(&base.section_line(TemplateFile::System, "session_reminders_head"));
    out.push_str(&items);
    out.push_str(&base.section_line(TemplateFile::System, "session_reminders_close"));
    out
}

/// 渲染恢复态增量提醒：返工指令最高优先级（置于关注交付件之前），整体严格 <= DYNAMIC_SECTION_MAX_BYTES。
fn render_resume_delta(
    flow_id: &str,
    node_key: &str,
    rework_context: Option<&str>,
    artifacts_injected: &[String],
) -> String {
    let footer = "</zeroflow_resume_delta>\n";
    let max_inner = DYNAMIC_SECTION_MAX_BYTES.saturating_sub(footer.len());

    let vars = Vars::new().set("flow_id", flow_id).set("node_key", node_key);
    let mut out = vars.section_line(TemplateFile::System, "resume_delta_open");
    let mut chunks = Vec::new();
    // 优先级 1：返工指令（绝不会被交付件列表挤掉）
    if let Some(rw) = rework_context.filter(|s| !s.trim().is_empty()) {
        chunks.push(
            vars.clone()
                .set("rework_context", rw.trim())
                .section_line(TemplateFile::System, "resume_delta_rework"),
        );
    }
    // 优先级 2：关注交付件清单
    if !artifacts_injected.is_empty() {
        chunks.push(
            vars.clone()
                .set("artifacts", artifacts_injected.join(", "))
                .section_line(TemplateFile::System, "resume_delta_artifacts"),
        );
    }

    for chunk in chunks {
        if out.len() + chunk.len() <= max_inner {
            out.push_str(&chunk);
        } else {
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

    // 极端兜底：即使 flow_id/node_key 本身超长，也保证总长度严格 <= DYNAMIC_SECTION_MAX_BYTES
    if out.len() > max_inner {
        let max_prefix = max_inner.saturating_sub(1);
        out = truncate_utf8_bytes(&out, max_prefix);
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str(footer);
    out
}

fn render_l2_contract(
    flow_id: &str,
    node_key: &str,
    contract: Option<&NodeContractContext>,
    supports_mcp: bool,
    allow_shell: bool,
    allow_file_write: bool,
) -> String {
    let sys = TemplateFile::System;
    let base = Vars::new().set("flow_id", flow_id).set("node_key", node_key);
    let mut out = base.section_line(sys, "node_contract_open");
    if let Some(ctx) = contract {
        out.push_str(
            &base
                .clone()
                .set("node_title", ctx.node_title.as_str())
                .set("node_kind", ctx.node_kind.as_str())
                .set("role_label", ctx.role_label.as_str())
                .section_line(sys, "node_contract_identity"),
        );
        if let Some(brief) = ctx.prompt_brief.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push_str(
                &base
                    .clone()
                    .set("prompt_brief", brief.trim())
                    .section_line(sys, "node_contract_prompt_brief"),
            );
        }
        if let Some(extra) = ctx.extra_prompt.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push('\n');
            out.push_str(
                &base
                    .clone()
                    .set("extra_prompt", extra.trim())
                    .section_line(sys, "node_contract_extra_prompt"),
            );
        }
        if !ctx.artifacts.is_empty() {
            out.push('\n');
            out.push_str(&base.section_line(sys, "node_contract_artifacts_head"));
            for a in &ctx.artifacts {
                out.push_str(
                    &base
                        .clone()
                        .set("name", a.name.as_str())
                        .set("artifact_type", a.artifact_type.as_str())
                        .set("required_tag", if a.required { "必选" } else { "可选" })
                        .set(
                            "review_tag",
                            if a.review_required {
                                "需人工评审"
                            } else {
                                "免审"
                            },
                        )
                        .set("path", a.path.as_str())
                        .set_opt(
                            "description_suffix",
                            a.description
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .map(|d| format!(" — {}", d.trim())),
                        )
                        .set_opt(
                            "template_suffix",
                            a.template
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .map(|t| format!(" [模板: `{}`]", t.trim())),
                        )
                        .section_line(sys, "node_contract_artifact_item"),
                );
            }
        }
        if ctx.human_review_required && !ctx.human_review_artifacts.is_empty() {
            let ask_rev_cmd = if supports_mcp {
                "`mcp__zeroflow-ui__zf_review_request`（或 `zf review request`）"
            } else {
                "`zf review request --artifact <name>`"
            };
            let mut checklist_block = String::new();
            if !ctx.human_review_checklist.is_empty() {
                checklist_block.push_str(&base.section_line(sys, "node_contract_review_checklist_head"));
                for item in &ctx.human_review_checklist {
                    checklist_block.push_str(
                        &base
                            .clone()
                            .set("item", item.trim())
                            .section_line(sys, "node_contract_review_checklist_item"),
                    );
                }
                checklist_block.pop();
            }
            out.push('\n');
            out.push_str(
                &base
                    .clone()
                    .set("review_command", ask_rev_cmd)
                    .set("review_artifacts", ctx.human_review_artifacts.join(", "))
                    .set("checklist_block", checklist_block)
                    .section_line(sys, "node_contract_review"),
            );
        }
        if !ctx.outputs.is_empty() {
            out.push('\n');
            out.push_str(&base.section_line(sys, "node_contract_outputs_head"));
            for o in &ctx.outputs {
                out.push_str(
                    &base
                        .clone()
                        .set("id", o.id.as_str())
                        .set("label", o.label.as_str())
                        .set("kind", o.kind.as_str())
                        .section_line(sys, "node_contract_output_item"),
                );
            }
        }
    } else {
        out.push_str(&base.section_line(sys, "node_contract_identity_bare"));
    }

    if !allow_shell || !allow_file_write {
        out.push('\n');
        out.push_str(&base.section_line(sys, "node_contract_tool_policy_head"));
        if !allow_shell {
            out.push_str(&base.section_line(sys, "node_contract_tool_policy_zf_only"));
        }
        if !allow_file_write {
            out.push_str(&base.section_line(sys, "node_contract_tool_policy_no_write"));
        }
    }

    out.push('\n');
    if supports_mcp {
        out.push_str(&base.section_line(sys, "node_contract_channel_mcp"));
    } else {
        out.push_str(&base.section_line(sys, "node_contract_channel_cli"));
    }

    if let Some(ctx) = contract {
        out.push('\n');
        if ctx.role_label == "root_orchestrator" {
            out.push_str(&base.section_line(sys, "node_contract_close_hint_root"));
        } else {
            out.push_str(&base.section_line(sys, "node_contract_close_hint_node"));
        }
    }
    out.push_str(&base.section_line(sys, "node_contract_close"));
    out
}

fn render_l3_skills(
    delivery: SkillDeliveryMode,
    mandatory: &[BundledSkillMeta],
    extra: &[AvailableSkillHint],
) -> String {
    if mandatory.is_empty() && extra.is_empty() {
        return String::new();
    }
    let sys = TemplateFile::System;
    let footer = "</zeroflow_skills>\n";
    let header = match delivery {
        SkillDeliveryMode::NativeRoots => Vars::new().section_line(sys, "skills_open_native"),
        SkillDeliveryMode::PromptIndexOnly => {
            Vars::new().section_line(sys, "skills_open_prompt_index")
        }
    };
    let mut body = String::new();

    if !mandatory.is_empty() {
        match delivery {
            SkillDeliveryMode::NativeRoots => {
                // 原生目录挂载模式下，CLI 已自动发现并暴露技能元数据与路径，此处仅做精简必遵 ID 声明避免双重注入
                let ids: Vec<String> = mandatory.iter().map(|sk| format!("`{}`", sk.id)).collect();
                body.push_str(
                    &Vars::new()
                        .set("skill_ids", ids.join("、"))
                        .section_line(sys, "skills_mandatory_native"),
                );
            }
            SkillDeliveryMode::PromptIndexOnly => {
                body.push('\n');
                body.push_str(&Vars::new().section_line(sys, "skills_mandatory_head"));
                for sk in mandatory {
                    let res_hint = if sk.bundled_resources.is_empty() {
                        String::new()
                    } else {
                        format!(" | 附属文件: {}", sk.bundled_resources.join(", "))
                    };
                    body.push_str(
                        &Vars::new()
                            .set("id", sk.id.as_str())
                            .set("description", sk.description.as_str())
                            .set("skill_md_path", sk.skill_md_path.display().to_string())
                            .set("resources_suffix", res_hint)
                            .section_line(sys, "skills_mandatory_item"),
                    );
                }
            }
        }
    }

    if !extra.is_empty() {
        let mut extra_block = Vars::new().section_line(sys, "skills_extra_head");
        let budget_for_extra =
            SKILLS_SECTION_MAX_BYTES.saturating_sub(header.len() + footer.len() + body.len());

        if budget_for_extra > extra_block.len() {
            let mut appended_any = false;
            for hint in extra {
                let path_part = hint
                    .path
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|p| format!(" | path: `{p}`"))
                    .unwrap_or_default();
                let desc = hint.description.trim();
                let full_line = if desc.is_empty() {
                    Vars::new()
                        .set("id", hint.id.as_str())
                        .set("path_suffix", path_part.as_str())
                        .section_line(sys, "skills_extra_item_compact")
                } else {
                    Vars::new()
                        .set("id", hint.id.as_str())
                        .set("description", desc)
                        .set("path_suffix", path_part.as_str())
                        .section_line(sys, "skills_extra_item")
                };
                let compact_line = Vars::new()
                    .set("id", hint.id.as_str())
                    .set("path_suffix", path_part.as_str())
                    .section_line(sys, "skills_extra_item_compact");
                if extra_block.len() + full_line.len() <= budget_for_extra {
                    extra_block.push_str(&full_line);
                    appended_any = true;
                } else if extra_block.len() + compact_line.len() <= budget_for_extra {
                    extra_block.push_str(&compact_line);
                    appended_any = true;
                } else {
                    break;
                }
            }
            if appended_any {
                body.push_str(&extra_block);
            }
        }
    }

    let mut out = format!("{header}{body}{footer}");
    if out.len() > SKILLS_SECTION_MAX_BYTES {
        // 严格预留换行与闭合标签字节，确保截断后总长度 <= SKILLS_SECTION_MAX_BYTES 且 UTF-8 合法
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
    let sys = TemplateFile::System;
    let mut chunks = Vec::new();
    // 优先级 1：返工与审查要求（最高优先级，绝不得被 Playbook 挤出）
    if let Some(rw) = rework_context.filter(|s| !s.trim().is_empty()) {
        chunks.push(
            Vars::new()
                .set("rework_context", rw.trim())
                .section_line(sys, "dynamic_rework"),
        );
    }
    // 优先级 2：上游节点可召回交付件提示
    if !upstream_hints.is_empty() {
        let mut hints = String::new();
        for h in upstream_hints {
            hints.push_str(
                &Vars::new()
                    .set("hint", h.trim())
                    .section_line(sys, "dynamic_upstream_hint"),
            );
        }
        chunks.push(
            Vars::new()
                .set("hints", hints)
                .section_line(sys, "dynamic_upstream"),
        );
    }
    // 优先级 3：经验证生效的历史实战经验（Playbook）
    if !lessons.is_empty() {
        let mut items = String::new();
        for l in lessons {
            let title = l.rule_title.trim();
            let body = l.rule_body.trim();
            let vars = Vars::new().set("title", title).set("body", body);
            let line = if !title.is_empty() && !body.is_empty() {
                vars.section_line(sys, "dynamic_playbook_item")
            } else if !body.is_empty() {
                Vars::new()
                    .set("body", body)
                    .section_line(sys, "dynamic_playbook_item_body")
            } else if !title.is_empty() {
                Vars::new()
                    .set("title", title)
                    .section_line(sys, "dynamic_playbook_item_title")
            } else {
                continue;
            };
            items.push_str(&line);
        }
        if !items.is_empty() {
            chunks.push(
                Vars::new()
                    .set("lessons", items)
                    .section_line(sys, "dynamic_playbook"),
            );
        }
    }
    if chunks.is_empty() {
        return String::new();
    }

    let footer = "</zeroflow_dynamic_context>\n";
    let mut out = Vars::new().section_line(sys, "dynamic_open");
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

    fn reminder(title: &str, roles: Vec<String>, nodes: Vec<String>, when: ReminderTrigger) -> SessionReminderSpec {
        SessionReminderSpec {
            title: Some(title.to_string()),
            content: format!("{title} 正文"),
            when,
            roles,
            nodes,
        }
    }

    #[test]
    fn session_reminders_first_turn_injection_filters_by_role_node_and_when() {
        let reminders = vec![
            reminder("全局纪律", vec![], vec![], ReminderTrigger::Always),
            reminder("仅编排", vec!["orchestrator".into()], vec![], ReminderTrigger::Always),
            reminder("仅分诊", vec![], vec!["intake".into()], ReminderTrigger::Always),
            reminder("仅恢复", vec![], vec![], ReminderTrigger::RecoveryOnly),
        ];
        let intake = render_session_reminders("intake", &reminders, false);
        assert!(intake.contains("<zeroflow_session_reminders>"));
        assert!(intake.contains("### 全局纪律"));
        assert!(intake.contains("### 仅分诊"));
        assert!(!intake.contains("仅编排"));
        assert!(!intake.contains("仅恢复"));
        assert!(intake.contains("工作流声明式会话纪律"));

        let orchestrator = render_session_reminders("_orchestrator", &reminders, false);
        assert!(orchestrator.contains("### 仅编排"));
        assert!(!orchestrator.contains("仅分诊"));

        let recovered = render_session_reminders("intake", &reminders, true);
        assert!(recovered.contains("### 仅恢复"));

        assert!(render_session_reminders("brainstorm", &[], false).is_empty());
        assert!(render_session_reminders("brainstorm", &[reminder("仅分诊", vec![], vec!["intake".into()], ReminderTrigger::Always)], false).is_empty());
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
        };
        let out = render_l2_contract("f1", "intake", Some(&ctx), true, false, false);
        assert!(out.starts_with("<zeroflow_node_contract>\n## 节点身份\n- flow_id: `f1` | node_key: `intake` (分诊) | kind: `task` | 角色: `executor`\n- 节点补充要求：只勘查不实现\n"));
        assert!(out.contains("\n## 节点交付件清单（完成后必须通过 `zf artifact register` 登记）\n- `triage-brief` (markdown, 必选, 免审) -> 路径: `triage/brief.md` — 分诊结论 [模板: `templates/triage.md`]\n"));
        assert!(
            out.contains("\n## 人工审核要求\n- 需主动调用 `mcp__zeroflow-ui__zf_review_request`（或 `zf review request`） 发起审核并取得最新版本 `approved` 结果。\n- 需审核交付件：design-spec\n- 评审核对清单：\n  - 边界是否清晰\n"),
            "{out}"
        );
        assert!(out.contains("\n## 合法出口\n- `feature` (特性开发, kind=`branch`)\n"));
        assert!(out.contains("\n## 工具访问策略\n- 当前处于受限 `zf-only` 模式"));
        assert!(out.contains("- 当前 Agent 策略禁止直接修改工作区业务代码文件。\n"));
        assert!(out.contains("\n## 人机交互通道\n- 优先通过 `zeroflow-ui MCP` 工具"));
        assert!(out.contains("\n## 收口提示\n- 完成任务并登记全部必选交付件后"));
        assert!(out.ends_with("</zeroflow_node_contract>\n"));
    }

    #[test]
    fn l2_contract_without_contract_uses_cli_channel_and_root_hint() {
        let ctx = NodeContractContext {
            node_title: "顶层".into(),
            node_kind: "workflow".into(),
            role_label: "root_orchestrator".into(),
            prompt_brief: None,
            extra_prompt: None,
            artifacts: vec![],
            human_review_required: false,
            human_review_artifacts: vec![],
            human_review_checklist: vec![],
            outputs: vec![],
        };
        let out = render_l2_contract("f1", "_orchestrator", None, false, true, true);
        assert!(out.contains("## 节点身份\n- flow_id: `f1` | node_key: `_orchestrator`\n"));
        assert!(!out.contains("## 工具访问策略"));
        assert!(out.contains("## 人机交互通道（当前运行时未启用 MCP，请直接使用 zf CLI）"));
        assert!(!out.contains("## 收口提示"), "{out}");

        let root = render_l2_contract("f1", "_orchestrator", Some(&ctx), true, true, true);
        assert!(root.contains("## 收口提示\n- 顶层 `end` 节点完成后"));
    }

    #[test]
    fn l3_skills_native_mode_declares_ids_only() {
        let skills = vec![BundledSkillMeta {
            id: "zf-core".into(),
            description: "核心".into(),
            mandatory: true,
            skill_md_path: std::path::PathBuf::from("/tmp/zf-core/SKILL.md"),
            bundled_resources: vec![],
        }];
        let out = render_l3_skills(SkillDeliveryMode::NativeRoots, &skills, &[]);
        assert!(out.starts_with("<zeroflow_skills>\n本节点必遵技能"));
        assert!(out.contains("：`zf-core`。\n</zeroflow_skills>\n"));
        assert!(render_l3_skills(SkillDeliveryMode::NativeRoots, &[], &[]).is_empty());
    }

    #[test]
    fn l4_dynamic_orders_rework_upstream_playbook() {
        let hints = vec!["intake.triage-brief@v1 (triage/brief.md)".to_string()];
        let out = render_l4_dynamic(Some("补齐测试"), &hints, &[]);
        assert!(out.starts_with("<zeroflow_dynamic_context>\n## 返工与审查要求（最高优先级）\n补齐测试\n## 上游节点召回提示\n- intake.triage-brief@v1 (triage/brief.md)\n- 读取：`zf artifact read --mode summary|section|full|diff --target <node.artifact>`\n</zeroflow_dynamic_context>\n"));
        assert!(render_l4_dynamic(None, &[], &[]).is_empty());
    }
}

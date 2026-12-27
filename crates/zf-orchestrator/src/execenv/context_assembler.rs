//! 4 层纯函数上下文装配器（全渐进披露、零技能正文内联、严格字节预算与恢复态分流）。

use serde::{Deserialize, Serialize};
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

/// 渲染恢复态增量提醒：返工指令最高优先级（置于关注交付件之前），整体严格 <= DYNAMIC_SECTION_MAX_BYTES。
fn render_resume_delta(
    flow_id: &str,
    node_key: &str,
    rework_context: Option<&str>,
    artifacts_injected: &[String],
) -> String {
    let footer = "</zeroflow_resume_delta>\n";
    let max_inner = DYNAMIC_SECTION_MAX_BYTES.saturating_sub(footer.len());

    let mut out = format!("<zeroflow_resume_delta>\nflow=`{flow_id}` node=`{node_key}`\n");
    let mut chunks = Vec::new();
    // 优先级 1：返工指令（绝不被交付件列表挤掉）
    if let Some(rw) = rework_context.filter(|s| !s.trim().is_empty()) {
        chunks.push(format!("- 返工指令：{}\n", rw.trim()));
    }
    // 优先级 2：关注交付件清单
    if !artifacts_injected.is_empty() {
        chunks.push(format!("- 关注交付件：{}\n", artifacts_injected.join(", ")));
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
    let mut out = String::from("<zeroflow_node_contract>\n");
    if let Some(ctx) = contract {
        out.push_str(&format!(
            "## 节点身份\n- flow_id: `{flow_id}` | node_key: `{node_key}` ({}) | kind: `{}` | 角色: `{}`\n",
            ctx.node_title, ctx.node_kind, ctx.role_label
        ));
        if let Some(brief) = ctx.prompt_brief.as_deref().filter(|s| !s.trim().is_empty()) {
            out.push_str(&format!("- 节点补充要求：{}\n", brief.trim()));
        }
        if !ctx.artifacts.is_empty() {
            out.push_str("\n## 节点交付件清单（完成后必须通过 `zf artifact register` 登记）\n");
            for a in &ctx.artifacts {
                let req_tag = if a.required { "必选" } else { "可选" };
                let rev_tag = if a.review_required {
                    "需人工评审"
                } else {
                    "免审"
                };
                out.push_str(&format!(
                    "- `{}` ({}, {req_tag}, {rev_tag}) -> 路径: `{}`",
                    a.name, a.artifact_type, a.path
                ));
                if let Some(desc) = a.description.as_deref().filter(|s| !s.trim().is_empty()) {
                    out.push_str(&format!(" — {}", desc.trim()));
                }
                if let Some(tpl) = a.template.as_deref().filter(|s| !s.trim().is_empty()) {
                    out.push_str(&format!(" [模板: `{}`]", tpl.trim()));
                }
                out.push('\n');
            }
        }
        if ctx.human_review_required && !ctx.human_review_artifacts.is_empty() {
            let ask_rev_cmd = if supports_mcp {
                "`mcp__zeroflow-ui__zf_review_request`（或 `zf review request`）"
            } else {
                "`zf review request --artifact <name>`"
            };
            out.push_str(&format!(
                "\n## 人工审核要求\n- 需主动调用 {ask_rev_cmd} 发起审核并取得最新版本 `approved` 结果。\n- 需审核交付件：{}\n",
                ctx.human_review_artifacts.join(", ")
            ));
            if !ctx.human_review_checklist.is_empty() {
                out.push_str("- 评审核对清单：\n");
                for item in &ctx.human_review_checklist {
                    out.push_str(&format!("  - {}\n", item.trim()));
                }
            }
        }
        if !ctx.outputs.is_empty() {
            out.push_str("\n## 合法出口\n");
            for o in &ctx.outputs {
                out.push_str(&format!("- `{}` ({}, kind=`{}`)\n", o.id, o.label, o.kind));
            }
        }
    } else {
        out.push_str(&format!(
            "## 节点身份\n- flow_id: `{flow_id}` | node_key: `{node_key}`\n"
        ));
    }

    if !allow_shell || !allow_file_write {
        out.push_str("\n## 工具访问策略\n");
        if !allow_shell {
            out.push_str("- 当前处于受限 `zf-only` 模式（`allow_shell=false`）：仅允许执行单条 `zf` CLI 命令（支持单引号 heredoc `<< 'EOF'` 传入 `--stdin`），严禁其他 Shell 命令或管道/链式拼接。\n");
        }
        if !allow_file_write {
            out.push_str("- 当前 Agent 策略禁止直接修改工作区业务代码文件。\n");
        }
    }

    if supports_mcp {
        out.push_str(
            "\n## 人机交互通道\n\
             - 优先通过 `zeroflow-ui MCP` 工具（`mcp__zeroflow-ui__zf_ask` / `mcp__zeroflow-ui__zf_review_request` / `mcp__zeroflow-ui__zf_permission_request`）与人交互；\n\
             - 若通道未暴露 MCP 工具，回退执行 `zf ask` / `zf review request`；交付件登记与节点收口使用 `zf artifact register` 与 `zf node finish`。若因环境问题、外部依赖或人工打断无法继续执行，使用 `zf node block --reason \"<原因>\"` 上报阻断（不要伪装完成或反复重试）。\n",
        );
    } else {
        out.push_str(
            "\n## 人机交互通道（当前运行时未启用 MCP，请直接使用 zf CLI）\n\
             - 向人提问：`zf ask ...`；发起人工评审：`zf review request --artifact <name>`；\n\
             - 交付件登记与节点收口使用 `zf artifact register` 与 `zf node finish`；若任务被阻断（环境问题、外部依赖或人工打断无法继续），使用 `zf node block --reason \"<原因>\"` 上报阻断。\n",
        );
    }

    if let Some(ctx) = contract {
        if ctx.role_label == "root_orchestrator" {
            out.push_str("\n## 收口提示\n- 顶层 `end` 节点完成后，执行 `zf flow archive --summary \"<总结>\"` 归档。\n");
        } else {
            out.push_str("\n## 收口提示\n- 完成任务并登记全部必选交付件后，主动执行 `zf node finish --output <id> --summary \"<总结>\"`；若因客观阻断（环境问题、外部依赖或人工打断）无法继续，执行 `zf node block --reason \"<阻断原因>\"` 上报阻断并结束回合，不要伪装完成或反复重试。\n");
        }
    }
    out.push_str("</zeroflow_node_contract>\n");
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
    let header = match delivery {
        SkillDeliveryMode::NativeRoots => "<zeroflow_skills>\n",
        SkillDeliveryMode::PromptIndexOnly => {
            "<zeroflow_skills>\n所有技能均采用渐进披露，严禁跳过阅读；执行前请按绝对路径 Read 对应 SKILL.md。\n"
        }
    };
    let footer = "</zeroflow_skills>\n";
    let mut body = String::new();

    if !mandatory.is_empty() {
        match delivery {
            SkillDeliveryMode::NativeRoots => {
                // 原生目录挂载模式下，CLI 已自动发现并暴露技能元数据与路径，此处仅做精简必遵 ID 声明避免双重注入
                let ids: Vec<String> = mandatory.iter().map(|sk| format!("`{}`", sk.id)).collect();
                body.push_str(&format!(
                    "本节点必遵技能（已通过运行时原生目录挂载，开始执行前请优先通过原生技能机制加载并严格遵循）：{}。\n",
                    ids.join("、")
                ));
            }
            SkillDeliveryMode::PromptIndexOnly => {
                body.push_str("\n### 本节点必遵技能（开始执行前必须先 Read）\n");
                for sk in mandatory {
                    let res_hint = if sk.bundled_resources.is_empty() {
                        String::new()
                    } else {
                        format!(" | 附属文件: {}", sk.bundled_resources.join(", "))
                    };
                    body.push_str(&format!(
                        "- `{}`: {} | SKILL.md: `{}`{res_hint}\n",
                        sk.id,
                        sk.description,
                        sk.skill_md_path.display()
                    ));
                }
            }
        }
    }

    if !extra.is_empty() {
        let mut extra_block = String::from("\n### 可用扩展技能（命中场景时按路径 Read）\n");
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
                    format!("- `{}`{path_part}\n", hint.id)
                } else {
                    format!("- `{}`: {desc}{path_part}\n", hint.id)
                };
                let compact_line = format!("- `{}`{path_part}\n", hint.id);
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
    let mut chunks = Vec::new();
    // 优先级 1：返工与审查要求（最高优先级，绝不得被 Playbook 挤出）
    if let Some(rw) = rework_context.filter(|s| !s.trim().is_empty()) {
        chunks.push(format!("## 返工与审查要求（最高优先级）\n{}\n", rw.trim()));
    }
    // 优先级 2：上游节点可召回交付件提示
    if !upstream_hints.is_empty() {
        let mut s = String::from("## 上游节点召回提示\n");
        for h in upstream_hints {
            s.push_str(&format!("- {}\n", h.trim()));
        }
        s.push_str("- 读取：`zf artifact read --mode summary|section|full|diff --target <node.artifact>`\n");
        chunks.push(s);
    }
    // 优先级 3：经验证生效的历史实战经验（Playbook）
    if !lessons.is_empty() {
        let mut s = String::from("## 历史实战经验（Playbook）\n");
        for l in lessons {
            let title = l.rule_title.trim();
            let body = l.rule_body.trim();
            if !title.is_empty() && !body.is_empty() {
                s.push_str(&format!("- **{title}**：{body}\n"));
            } else if !body.is_empty() {
                s.push_str(&format!("- {body}\n"));
            } else if !title.is_empty() {
                s.push_str(&format!("- {title}\n"));
            }
        }
        chunks.push(s);
    }
    if chunks.is_empty() {
        return String::new();
    }

    let mut out = String::from("<zeroflow_dynamic_context>\n");
    let footer = "</zeroflow_dynamic_context>\n";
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

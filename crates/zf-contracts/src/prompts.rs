//! ZeroFlow v7.0 内置提示词模板引擎（`minijinja` 整页强类型 `.md.j2` 模板）。
//!
//! 设计原则：
//! 1. 一类完整提示词对应一个整页 `.md.j2` 模板文件（共 15 个，全部领域无关，含工作流与 Bot）；
//! 2. 每个模板绑定一个 `#[derive(Serialize)]` 强类型 ViewModel，通过 `UndefinedBehavior::Strict`
//!    渲染，任何缺失字段或拼错变量名都会立即报错，严禁静默输出空串；
//! 3. 支持三级加载优先级：`$ZEROFLOW_HOME/evolution/prompts/` → `$ZEROFLOW_HOME/prompts/` →
//!    编译期内嵌默认模板，外部覆写异常时打印告警并安全回退内置模板；
//! 4. 每次渲染返回源码 `BLAKE3` 前 12 位作为 `template_version`，供黑匣子与归因分析消费。

use std::path::{Path, PathBuf};

use minijinja::value::Serde;
use minijinja::{AutoEscape, Environment, UndefinedBehavior};
use serde::Serialize;
use thiserror::Error;

/// 提示词渲染错误。
#[derive(Debug, Error)]
pub enum PromptRenderError {
    #[error("模板 `{template}` 编译失败: {source}")]
    Compile {
        template: String,
        source: minijinja::Error,
    },
    #[error("模板 `{template}` 渲染失败: {source}")]
    Render {
        template: String,
        source: minijinja::Error,
    },
}

/// 模板来源层级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateSource {
    EvolutionOverlay(PathBuf),
    UserOverride(PathBuf),
    Builtin,
}

/// 提示词渲染产物（含源码版本短哈希与来源层级）。
#[derive(Debug, Clone)]
pub struct RenderedPrompt {
    pub text: String,
    pub template_version: String,
    pub source: TemplateSource,
}

/// ZeroFlow 内置 15 个整页 `.md.j2` 提示词模板（11 个工作流控制面 + 4 个 Bot 系统提示词）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PromptTemplate {
    NodeContract,
    OrchestratorContract,
    SkillsNav,
    TaskTurn,
    OrchestratorWake,
    NodeEvent,
    FinishNudge,
    SessionResume,
    PreCompact,
    CrossRuntimeHandoff,
    HookAdvisories,
    BotSystemPrompt,
    BotRoomContext,
    BotHeartbeat,
    BotEventTrigger,
}

impl PromptTemplate {
    pub const ALL: [PromptTemplate; 15] = [
        PromptTemplate::NodeContract,
        PromptTemplate::OrchestratorContract,
        PromptTemplate::SkillsNav,
        PromptTemplate::TaskTurn,
        PromptTemplate::OrchestratorWake,
        PromptTemplate::NodeEvent,
        PromptTemplate::FinishNudge,
        PromptTemplate::SessionResume,
        PromptTemplate::PreCompact,
        PromptTemplate::CrossRuntimeHandoff,
        PromptTemplate::HookAdvisories,
        PromptTemplate::BotSystemPrompt,
        PromptTemplate::BotRoomContext,
        PromptTemplate::BotHeartbeat,
        PromptTemplate::BotEventTrigger,
    ];

    /// 返回模板相对于 `prompts/` 根目录的路径。
    pub fn rel_path(self) -> &'static str {
        match self {
            PromptTemplate::NodeContract => "system/node_contract.md.j2",
            PromptTemplate::OrchestratorContract => "system/orchestrator_contract.md.j2",
            PromptTemplate::SkillsNav => "system/skills_nav.md.j2",
            PromptTemplate::TaskTurn => "dispatch/task_turn.md.j2",
            PromptTemplate::OrchestratorWake => "dispatch/orchestrator_wake.md.j2",
            PromptTemplate::NodeEvent => "notify/node_event.md.j2",
            PromptTemplate::FinishNudge => "notify/finish_nudge.md.j2",
            PromptTemplate::SessionResume => "recovery/session_resume.md.j2",
            PromptTemplate::PreCompact => "recovery/pre_compact.md.j2",
            PromptTemplate::CrossRuntimeHandoff => "handoff/cross_runtime.md.j2",
            PromptTemplate::HookAdvisories => "cli/hook_advisories.md.j2",
            PromptTemplate::BotSystemPrompt => "bot/system_prompt.md.j2",
            PromptTemplate::BotRoomContext => "bot/room_context.md.j2",
            PromptTemplate::BotHeartbeat => "bot/heartbeat.md.j2",
            PromptTemplate::BotEventTrigger => "bot/event_trigger.md.j2",
        }
    }

    /// 返回编译期嵌入的内置模板原文。
    pub fn builtin_source(self) -> &'static str {
        match self {
            PromptTemplate::NodeContract => {
                include_str!("../prompts/system/node_contract.md.j2")
            }
            PromptTemplate::OrchestratorContract => {
                include_str!("../prompts/system/orchestrator_contract.md.j2")
            }
            PromptTemplate::SkillsNav => include_str!("../prompts/system/skills_nav.md.j2"),
            PromptTemplate::TaskTurn => include_str!("../prompts/dispatch/task_turn.md.j2"),
            PromptTemplate::OrchestratorWake => {
                include_str!("../prompts/dispatch/orchestrator_wake.md.j2")
            }
            PromptTemplate::NodeEvent => include_str!("../prompts/notify/node_event.md.j2"),
            PromptTemplate::FinishNudge => include_str!("../prompts/notify/finish_nudge.md.j2"),
            PromptTemplate::SessionResume => {
                include_str!("../prompts/recovery/session_resume.md.j2")
            }
            PromptTemplate::PreCompact => include_str!("../prompts/recovery/pre_compact.md.j2"),
            PromptTemplate::CrossRuntimeHandoff => {
                include_str!("../prompts/handoff/cross_runtime.md.j2")
            }
            PromptTemplate::HookAdvisories => {
                include_str!("../prompts/cli/hook_advisories.md.j2")
            }
            PromptTemplate::BotSystemPrompt => {
                include_str!("../prompts/bot/system_prompt.md.j2")
            }
            PromptTemplate::BotRoomContext => {
                include_str!("../prompts/bot/room_context.md.j2")
            }
            PromptTemplate::BotHeartbeat => {
                include_str!("../prompts/bot/heartbeat.md.j2")
            }
            PromptTemplate::BotEventTrigger => {
                include_str!("../prompts/bot/event_trigger.md.j2")
            }
        }
    }
}

/// 计算模板内容的 `BLAKE3` 前 12 位短哈希作为版本标识。
pub fn template_version_hash(source: &str) -> String {
    let hex = blake3::hash(source.as_bytes()).to_hex();
    hex[..12].to_string()
}

/// 从指定目录加载模板（三级优先级：evolution/prompts → prompts → builtin）。
fn resolve_template_source(home: Option<&Path>, tpl: PromptTemplate) -> (String, TemplateSource) {
    let rel = tpl.rel_path();
    if let Some(root) = home {
        let evo = root.join("evolution").join("prompts").join(rel);
        if evo.is_file() {
            if let Ok(content) = std::fs::read_to_string(&evo) {
                return (content, TemplateSource::EvolutionOverlay(evo));
            }
        }
        let user = root.join("prompts").join(rel);
        if user.is_file() {
            if let Ok(content) = std::fs::read_to_string(&user) {
                return (content, TemplateSource::UserOverride(user));
            }
        }
    }
    (tpl.builtin_source().to_string(), TemplateSource::Builtin)
}

fn env_zeroflow_home() -> Option<PathBuf> {
    std::env::var("ZEROFLOW_HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// 仅预编译校验 `minijinja` 模板语法合法性（供 RSI `prompt` 提案验证门禁复用）。
pub fn validate_prompt_template_syntax(
    name: &str,
    source: &str,
) -> Result<(), PromptRenderError> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_auto_escape_callback(|_| AutoEscape::None);
    if let Ok(syntax) = env
        .syntax()
        .to_builder()
        .trim_blocks(true)
        .lstrip_blocks(true)
        .build()
    {
        env.set_syntax(syntax);
    }
    env.add_template(name, source)
        .map_err(|e| PromptRenderError::Compile {
            template: name.to_string(),
            source: e,
        })
}

/// 使用 `UndefinedBehavior::Strict` 渲染任意模板源码。
pub fn render_source_strict<T: Serialize>(
    name: &str,
    source: &str,
    vm: &T,
) -> Result<String, PromptRenderError> {
    let mut env = Environment::new();
    env.set_undefined_behavior(UndefinedBehavior::Strict);
    env.set_auto_escape_callback(|_| AutoEscape::None);
    if let Ok(syntax) = env
        .syntax()
        .to_builder()
        .trim_blocks(true)
        .lstrip_blocks(true)
        .build()
    {
        env.set_syntax(syntax);
    }
    env.add_template(name, source)
        .map_err(|e| PromptRenderError::Compile {
            template: name.to_string(),
            source: e,
        })?;
    let tmpl = env.get_template(name).map_err(|e| PromptRenderError::Compile {
        template: name.to_string(),
        source: e,
    })?;
    let rendered = tmpl
        .render(Serde(vm))
        .map_err(|e| PromptRenderError::Render {
            template: name.to_string(),
            source: e,
        })?;
    Ok(rendered.trim().to_string())
}

/// 严格渲染指定模板（使用 `$ZEROFLOW_HOME` 覆写优先；失败返回 `Err`）。
pub fn try_render_prompt<T: Serialize>(
    tpl: PromptTemplate,
    vm: &T,
) -> Result<RenderedPrompt, PromptRenderError> {
    let home = env_zeroflow_home();
    let (src, source_kind) = resolve_template_source(home.as_deref(), tpl);
    let text = render_source_strict(tpl.rel_path(), &src, vm)?;
    Ok(RenderedPrompt {
        text,
        template_version: template_version_hash(&src),
        source: source_kind,
    })
}

/// 渲染指定模板（显式传入 `home` 供测试与隔离场景使用）；外部覆写出错时告警并降级回退内置模板。
pub fn render_prompt_with_home<T: Serialize>(
    home: Option<&Path>,
    tpl: PromptTemplate,
    vm: &T,
) -> RenderedPrompt {
    let (src, source_kind) = resolve_template_source(home, tpl);
    match render_source_strict(tpl.rel_path(), &src, vm) {
        Ok(text) => RenderedPrompt {
            text,
            template_version: template_version_hash(&src),
            source: source_kind,
        },
        Err(err) => {
            if !matches!(source_kind, TemplateSource::Builtin) {
                eprintln!(
                    "[zeroflow::prompts] 外部模板覆写渲染失败 ({source_kind:?})，已回退内置模板: {err}"
                );
                let builtin = tpl.builtin_source();
                match render_source_strict(tpl.rel_path(), builtin, vm) {
                    Ok(text) => {
                        return RenderedPrompt {
                            text,
                            template_version: template_version_hash(builtin),
                            source: TemplateSource::Builtin,
                        };
                    }
                    Err(builtin_err) => {
                        debug_assert!(false, "内置模板 `{}` 渲染失败: {builtin_err}", tpl.rel_path());
                        return RenderedPrompt {
                            text: String::new(),
                            template_version: template_version_hash(builtin),
                            source: TemplateSource::Builtin,
                        };
                    }
                }
            }
            debug_assert!(false, "内置模板 `{}` 渲染失败: {err}", tpl.rel_path());
            RenderedPrompt {
                text: String::new(),
                template_version: template_version_hash(&src),
                source: TemplateSource::Builtin,
            }
        }
    }
}

/// 渲染指定模板（默认读取 `$ZEROFLOW_HOME` 实现三级覆写，外部覆写异常自动回退内置模板）。
pub fn render_prompt<T: Serialize>(tpl: PromptTemplate, vm: &T) -> RenderedPrompt {
    let home = env_zeroflow_home();
    render_prompt_with_home(home.as_deref(), tpl, vm)
}

// ───────────────────────────── 11 个强类型 ViewModel ─────────────────────────────

#[derive(Debug, Clone, Default, Serialize)]
pub struct ContractArtifactVm {
    pub name: String,
    pub artifact_type: String,
    pub required: bool,
    pub review_required: bool,
    pub path: String,
    pub description: Option<String>,
    pub template: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ContractOutputVm {
    pub id: String,
    pub label: String,
    pub kind: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ReminderVm {
    pub title: String,
    pub content: String,
}

/// 对应 `system/node_contract.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct NodeContractVm {
    pub has_contract: bool,
    pub flow_id: String,
    pub node_key: String,
    pub node_title: String,
    pub node_kind: String,
    pub role_label: String,
    pub prompt_brief: Option<String>,
    pub artifacts: Vec<ContractArtifactVm>,
    pub human_review_required: bool,
    pub human_review_artifacts: Vec<String>,
    pub human_review_checklist: Vec<String>,
    pub outputs: Vec<ContractOutputVm>,
    pub allow_shell: bool,
    pub allow_file_write: bool,
    pub supports_mcp: bool,
    pub session_reminders: Vec<ReminderVm>,
    pub role_mission: Option<String>,
    pub role_forbidden: Vec<String>,
    pub shell_mode: Option<String>,
    pub write_scope: Option<String>,
    pub write_paths: Vec<String>,
    pub read_budget_summary: Option<String>,
    pub verifiers: Vec<String>,
}

/// 对应 `system/orchestrator_contract.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct OrchestratorContractVm {
    pub has_contract: bool,
    pub is_root: bool,
    pub flow_id: String,
    pub node_key: String,
    pub node_title: String,
    pub node_kind: String,
    pub role_label: String,
    pub prompt_brief: Option<String>,
    pub extra_prompt: Option<String>,
    pub artifacts: Vec<ContractArtifactVm>,
    pub outputs: Vec<ContractOutputVm>,
    pub allow_shell: bool,
    pub allow_file_write: bool,
    pub supports_mcp: bool,
    pub session_reminders: Vec<ReminderVm>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct MandatorySkillVm {
    pub id: String,
    pub description: String,
    pub skill_md_path: String,
    pub bundled_resources: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ExtraSkillVm {
    pub id: String,
    pub description: String,
    pub path: Option<String>,
    pub compact: bool,
}

/// 对应 `system/skills_nav.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct SkillsNavVm {
    /// `"native_roots"` 或 `"prompt_index_only"`
    pub delivery: String,
    pub mandatory_skills: Vec<MandatorySkillVm>,
    pub extra_skills: Vec<ExtraSkillVm>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ChildNodeVm {
    pub node_key: String,
    pub title: String,
    pub kind: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EdgeVm {
    pub source: String,
    pub output: String,
    pub target: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HandoffDecisionVm {
    pub topic: String,
    pub decision: String,
    pub rationale: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HandoffReferenceVm {
    pub kind: String,
    pub target: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UpstreamHandoffVm {
    pub node_key: String,
    pub summary: String,
    pub decisions: Vec<HandoffDecisionVm>,
    pub references: Vec<HandoffReferenceVm>,
    pub open_items: Vec<String>,
    pub signal_kind: String,
    pub signal_reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ConsumedArtifactVm {
    pub target: String,
    pub mode: String,
    pub section: Option<String>,
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PlaybookLessonVm {
    pub title: String,
    pub body: String,
}

/// 对应 `dispatch/task_turn.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct TaskTurnVm {
    pub brief: String,
    pub is_sub_workflow: bool,
    pub node_key: String,
    pub node_title: String,
    pub run_id: String,
    pub parent_orchestrator: String,
    pub parent_run_id: String,
    pub is_dynamic: bool,
    pub plan_source: Option<String>,
    pub user_request: Option<String>,
    pub children: Vec<ChildNodeVm>,
    pub edges: Vec<EdgeVm>,
    pub outputs_summary: Option<String>,
    pub inherited_artifacts: Vec<String>,
    pub rework_context: Option<String>,
    pub upstream_handoffs: Vec<UpstreamHandoffVm>,
    pub consumed_artifacts: Vec<ConsumedArtifactVm>,
    pub upstream_artifacts: Vec<String>,
    pub playbook_lessons: Vec<PlaybookLessonVm>,
}

/// 对应 `dispatch/orchestrator_wake.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct OrchestratorWakeVm {
    pub sim_mode: bool,
    pub workflow_name: String,
    pub flow_id: String,
    pub flow_status: String,
    pub run_id: String,
    pub ready_nodes_label: String,
    pub pending_approvals_label: String,
    pub state_header: Option<String>,
    pub user_section: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EscalationNoteVm {
    pub orig_node: String,
    pub orig_status: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AcceptanceItemVm {
    pub artifact_key: String,
    pub required: bool,
    pub inherited: bool,
    pub source_node_key: String,
    pub status_label: String,
    pub version: Option<u32>,
    pub relative_path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AcceptanceReviewVm {
    pub artifact_key: String,
    pub status: String,
    pub path: Option<String>,
    pub open_blockers_count: usize,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct AcceptanceSummaryVm {
    pub passed: bool,
    pub verdict: String,
    pub inherited_nodes: Vec<String>,
    pub required_count: usize,
    pub registered_count: usize,
    pub missing_count: usize,
    pub optional_count: usize,
    pub items: Vec<AcceptanceItemVm>,
    pub tampered_files: Vec<String>,
    pub missing_artifacts: Vec<String>,
    pub reviews: Vec<AcceptanceReviewVm>,
    pub children_done: usize,
    pub children_total: usize,
    pub incomplete_children: Vec<String>,
}

/// 对应 `notify/node_event.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct NodeEventVm {
    /// `node_report` | `acceptance_addon` | `node_blocked` | `node_incomplete_exit` |
    /// `node_failed` | `approval_wake` | `incoming_message_footer` | `rework_context`
    pub event_kind: String,
    pub node_key: String,
    pub node_title: String,
    pub node_status: String,
    pub output: String,
    pub summary: String,
    pub run_id: String,
    pub vendor_session_id: String,
    pub reason: String,
    pub source_label: String,
    pub error: String,
    pub passed: bool,
    pub already_completed: bool,
    pub completion_md_path: Option<String>,
    pub completion_json_path: Option<String>,
    pub escalation_note: Option<EscalationNoteVm>,
    pub acceptance: Option<AcceptanceSummaryVm>,
    pub handoff_signal: Option<String>,
    pub handoff_signal_reason: Option<String>,
    pub raw_message: String,
    pub approval_id: String,
    pub tool_short_name: String,
    pub output_json: String,
    pub message_id: String,
    pub message_kind: String,
    pub reply_available: bool,
    pub rework_count: u32,
    pub max_reworks: u32,
    pub escalation_after: Option<u32>,
    pub circuit_break_warning: bool,
    pub open_threads_block: Option<String>,
}

/// 对应 `notify/finish_nudge.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct FinishNudgeVm {
    pub nudge_count: u32,
    pub max_nudges: u32,
    pub node_key: String,
}

/// 对应 `recovery/session_resume.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct SessionResumeVm {
    /// `"session_start"` 或 `"resume_delta"`
    pub mode: String,
    pub source: String,
    pub is_recovery: bool,
    pub is_orchestrator: bool,
    pub scope_desc: String,
    pub flow_id: String,
    pub node_key: String,
    pub ready_nodes: Vec<String>,
    pub session_reminders: Vec<ReminderVm>,
    pub outputs_summary: Option<String>,
    pub missing_artifacts: Vec<String>,
    pub required_count: usize,
    pub stale_reviews: Vec<String>,
    pub missing_reviews: Vec<String>,
    pub open_threads_count: usize,
    pub completed_nodes: Vec<String>,
    pub recent_rulings: Vec<String>,
    pub deferred_minors: Vec<String>,
    pub latest_checkpoint_id: Option<String>,
    pub latest_checkpoint_summary: Option<String>,
    pub next_action_command: Option<String>,
    pub rework_context: Option<String>,
    pub focus_artifacts: Vec<String>,
}

/// 对应 `recovery/pre_compact.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct PreCompactVm {
    pub flow_id: String,
    pub node_key: String,
    pub trigger: String,
    pub checkpoint_id: Option<String>,
    pub completed_nodes: Vec<String>,
    pub recent_rulings: Vec<String>,
    pub missing_artifacts: Vec<String>,
}

/// 对应 `handoff/cross_runtime.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct CrossRuntimeHandoffVm {
    /// `"dual_track"` | `"delta_track"` | `"plain_chat"` | `"plain_delta"` | `"briefing"` | `"plain_briefing"`
    pub mode: String,
    pub from_label: String,
    pub to_runtime: String,
    pub reason: String,
    pub omitted_turns: usize,
    pub body: String,
    pub snapshot_hint: Option<String>,
    /// 动态 Markdown 代码块围栏（长度至少为 3，且严格大于正文最长连续反引号数）。
    #[serde(default)]
    pub fence: String,
    /// Delta 模式下缺席区间内真正推进历史的中间运行时展示名列表（如 `"Codex、Gemini"`）。
    #[serde(default)]
    pub intervening_label: String,
    /// Delta 模式下的缺席起始轮次序号（如第 5 轮之后）。
    #[serde(default)]
    pub delta_from_turn: usize,
    /// 截断交接时可选的按需历史回查 CLI 命令提示（仅非中性编排/节点模式注入）。
    #[serde(default)]
    pub recall_cmd_hint: Option<String>,
}

/// 对应 `cli/hook_advisories.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct HookAdvisoryVm {
    /// `role_banner_executor` | `role_banner_sub_orchestrator` | `role_banner_root` |
    /// `role_banner_human` | `hook_prompt_injection` | `hook_context_critical` | `hook_context_warning`
    pub kind: String,
    pub node: String,
    pub scope: String,
    pub tool_name: String,
    pub hits: String,
    pub detail: String,
}

// ───────────────────────────── 4 个 Bot 系统提示词 ViewModel ─────────────────────────────

/// Bot 记忆/附加说明章节条目。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotPromptSectionVm {
    pub heading: String,
    pub content: String,
}

/// Bot 外部 IM 通道绑定摘要条目。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotChannelBindingVm {
    pub account_id: String,
    pub dm_policy: String,
    pub group_policy: String,
    pub is_primary: bool,
}

/// 对应 `bot/system_prompt.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotSystemPromptVm {
    pub bot_id: String,
    pub bot_name: String,
    pub session_scope: String,
    pub is_room_scope: bool,
    pub description: Option<String>,
    pub response_style: Option<String>,
    pub memory_sections: Vec<BotPromptSectionVm>,
    pub extra_instructions: Vec<BotPromptSectionVm>,
    pub channel_bindings: Vec<BotChannelBindingVm>,
}

/// Bot 群聊成员条目。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotRoomMemberVm {
    /// `"人"` 或 `"助手"`
    pub kind_label: String,
    pub display_name: String,
}

/// Bot 群聊近期消息条目。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotRoomMessageVm {
    pub sender_label: String,
    pub content: String,
}

/// 对应 `bot/room_context.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotRoomContextVm {
    pub room_name: String,
    pub goal: Option<String>,
    pub linked_flow_ids: Vec<String>,
    pub members: Vec<BotRoomMemberVm>,
    pub recent_messages: Vec<BotRoomMessageVm>,
    /// `"message"` | `"delegate"` | `"mention_relay"`
    pub trigger_mode: String,
    pub from_bot_name: Option<String>,
    pub hop_depth: u32,
    pub trigger_text: String,
    /// 当前 Bot 在该群是否已建立可复用的持久会话（`true` 时仅发送增量消息）。
    #[serde(default)]
    pub is_followup: bool,
    /// 触发本条消息的发送者友好名称（如「主人」「Alice」）。
    #[serde(default)]
    pub trigger_sender_label: Option<String>,
}

/// Bot 自检行动项摘要条目。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotActionItemVm {
    pub priority: String,
    pub status: String,
    pub title: String,
    pub owner_kind: String,
    pub owner_ref: String,
}

/// 对应 `bot/heartbeat.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotHeartbeatVm {
    pub silence_token: String,
    pub checklist: Option<String>,
    pub active_actions_total: usize,
    pub active_actions: Vec<BotActionItemVm>,
}

/// 对应 `bot/event_trigger.md.j2`。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BotEventTriggerVm {
    pub action_prompt: Option<String>,
    pub event_name: String,
    pub trigger_id: String,
    pub payload_json: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_builtin_templates_render_strictly_without_leftover_syntax() {
        let samples: Vec<(PromptTemplate, RenderedPrompt)> = vec![
            (
                PromptTemplate::NodeContract,
                render_prompt_with_home(
                    None,
                    PromptTemplate::NodeContract,
                    &NodeContractVm {
                        has_contract: true,
                        flow_id: "f1".into(),
                        node_key: "analyze".into(),
                        node_title: "分析".into(),
                        node_kind: "task".into(),
                        role_label: "executor".into(),
                        prompt_brief: Some("只读勘查".into()),
                        artifacts: vec![ContractArtifactVm {
                            name: "report".into(),
                            artifact_type: "markdown".into(),
                            required: true,
                            review_required: true,
                            path: "out/report.md".into(),
                            description: Some("分析报告".into()),
                            template: Some("templates/report.md".into()),
                        }],
                        human_review_required: true,
                        human_review_artifacts: vec!["report".into()],
                        human_review_checklist: vec!["结论清晰".into()],
                        outputs: vec![ContractOutputVm {
                            id: "next".into(),
                            label: "继续".into(),
                            kind: "next".into(),
                        }],
                        allow_shell: false,
                        allow_file_write: false,
                        supports_mcp: true,
                        session_reminders: vec![ReminderVm {
                            title: "纪律".into(),
                            content: "仅做本职".into(),
                        }],
                        role_mission: Some("输出结构化分析结论".into()),
                        role_forbidden: vec!["禁止直接修改业务文件".into()],
                        shell_mode: Some("readonly".into()),
                        write_scope: Some("stage_only".into()),
                        write_paths: vec![],
                        read_budget_summary: Some("警告 12 次 / 上限 20 次".into()),
                        verifiers: vec!["non_empty (必填, non_empty): `report`".into()],
                    },
                ),
            ),
            (
                PromptTemplate::OrchestratorContract,
                render_prompt_with_home(
                    None,
                    PromptTemplate::OrchestratorContract,
                    &OrchestratorContractVm {
                        has_contract: true,
                        is_root: false,
                        flow_id: "f1".into(),
                        node_key: "sub".into(),
                        node_title: "子流".into(),
                        node_kind: "workflow".into(),
                        role_label: "sub_orchestrator".into(),
                        extra_prompt: Some("优先并行调度".into()),
                        allow_shell: true,
                        allow_file_write: true,
                        supports_mcp: true,
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::SkillsNav,
                render_prompt_with_home(
                    None,
                    PromptTemplate::SkillsNav,
                    &SkillsNavVm {
                        delivery: "prompt_index_only".into(),
                        mandatory_skills: vec![MandatorySkillVm {
                            id: "zf-core".into(),
                            description: "核心铁律".into(),
                            skill_md_path: "/tmp/zf-core/SKILL.md".into(),
                            bundled_resources: vec!["ref.md".into()],
                        }],
                        extra_skills: vec![ExtraSkillVm {
                            id: "extra-a".into(),
                            description: "".into(),
                            path: Some("/tmp/extra/SKILL.md".into()),
                            compact: true,
                        }],
                    },
                ),
            ),
            (
                PromptTemplate::TaskTurn,
                render_prompt_with_home(
                    None,
                    PromptTemplate::TaskTurn,
                    &TaskTurnVm {
                        brief: "[SIM:REPORT:next:ok]".into(),
                        node_key: "n2".into(),
                        node_title: "节点二".into(),
                        run_id: "r2".into(),
                        parent_orchestrator: "_orchestrator".into(),
                        parent_run_id: "r0".into(),
                        user_request: Some("完成分析".into()),
                        upstream_handoffs: vec![UpstreamHandoffVm {
                            node_key: "n1".into(),
                            summary: "已完成初筛".into(),
                            references: vec![HandoffReferenceVm {
                                kind: "artifact".into(),
                                target: "n1.out@v1".into(),
                                note: None,
                            }],
                            signal_kind: "none".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::OrchestratorWake,
                render_prompt_with_home(
                    None,
                    PromptTemplate::OrchestratorWake,
                    &OrchestratorWakeVm {
                        workflow_name: "演示流".into(),
                        flow_id: "f1".into(),
                        flow_status: "running".into(),
                        run_id: "r0".into(),
                        ready_nodes_label: "n1, n2".into(),
                        pending_approvals_label: "无".into(),
                        user_section: "开始执行".into(),
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::NodeEvent,
                render_prompt_with_home(
                    None,
                    PromptTemplate::NodeEvent,
                    &NodeEventVm {
                        event_kind: "node_blocked".into(),
                        node_key: "n1".into(),
                        node_title: "节点一".into(),
                        reason: "缺少权限".into(),
                        source_label: "节点上报".into(),
                        run_id: "r1".into(),
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::FinishNudge,
                render_prompt_with_home(
                    None,
                    PromptTemplate::FinishNudge,
                    &FinishNudgeVm {
                        nudge_count: 1,
                        max_nudges: 3,
                        node_key: "n1".into(),
                    },
                ),
            ),
            (
                PromptTemplate::SessionResume,
                render_prompt_with_home(
                    None,
                    PromptTemplate::SessionResume,
                    &SessionResumeVm {
                        mode: "session_start".into(),
                        source: "compact".into(),
                        is_recovery: true,
                        is_orchestrator: true,
                        scope_desc: "顶层总编排".into(),
                        flow_id: "f1".into(),
                        node_key: "_orchestrator".into(),
                        completed_nodes: vec!["n1".into()],
                        next_action_command: Some("zf flow status".into()),
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::PreCompact,
                render_prompt_with_home(
                    None,
                    PromptTemplate::PreCompact,
                    &PreCompactVm {
                        flow_id: "f1".into(),
                        node_key: "n1".into(),
                        trigger: "auto".into(),
                        checkpoint_id: Some("cp-1".into()),
                        completed_nodes: vec!["n0".into()],
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::CrossRuntimeHandoff,
                render_prompt_with_home(
                    None,
                    PromptTemplate::CrossRuntimeHandoff,
                    &CrossRuntimeHandoffVm {
                        mode: "dual_track".into(),
                        from_label: "rt-a".into(),
                        to_runtime: "rt-b".into(),
                        reason: "manual_switch".into(),
                        body: "历史内容".into(),
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::HookAdvisories,
                render_prompt_with_home(
                    None,
                    PromptTemplate::HookAdvisories,
                    &HookAdvisoryVm {
                        kind: "hook_prompt_injection".into(),
                        tool_name: "read".into(),
                        hits: "覆盖指令".into(),
                        ..Default::default()
                    },
                ),
            ),
            (
                PromptTemplate::BotSystemPrompt,
                render_prompt_with_home(
                    None,
                    PromptTemplate::BotSystemPrompt,
                    &BotSystemPromptVm {
                        bot_id: "helper-a".into(),
                        bot_name: "发布协调助手".into(),
                        session_scope: "room:r1".into(),
                        is_room_scope: true,
                        description: Some("跟进发布与审批".into()),
                        response_style: Some("简洁直接".into()),
                        memory_sections: vec![BotPromptSectionVm {
                            heading: "身份与风格（SOUL.md）".into(),
                            content: "保持沉静。".into(),
                        }],
                        extra_instructions: vec![BotPromptSectionVm {
                            heading: "附加说明（rule.md）".into(),
                            content: "优先看日志。".into(),
                        }],
                        channel_bindings: vec![
                            BotChannelBindingVm {
                                account_id: "feishu-1".into(),
                                dm_policy: "Pairing".into(),
                                group_policy: "Allowlist".into(),
                                is_primary: true,
                            },
                            BotChannelBindingVm {
                                account_id: "feishu-2".into(),
                                dm_policy: "Open".into(),
                                group_policy: "Open".into(),
                                is_primary: false,
                            },
                        ],
                    },
                ),
            ),
            (
                PromptTemplate::BotRoomContext,
                render_prompt_with_home(
                    None,
                    PromptTemplate::BotRoomContext,
                    &BotRoomContextVm {
                        room_name: "发布群".into(),
                        goal: Some("确认发布".into()),
                        linked_flow_ids: vec!["flow-1".into()],
                        members: vec![
                            BotRoomMemberVm {
                                kind_label: "人".into(),
                                display_name: "主人".into(),
                            },
                            BotRoomMemberVm {
                                kind_label: "助手".into(),
                                display_name: "发布协调助手".into(),
                            },
                        ],
                        recent_messages: vec![
                            BotRoomMessageVm {
                                sender_label: "主人".into(),
                                content: "进度如何".into(),
                            },
                            BotRoomMessageVm {
                                sender_label: "发布协调助手".into(),
                                content: "正常推进".into(),
                            },
                        ],
                        trigger_mode: "mention_relay".into(),
                        from_bot_name: Some("质量复盘助手".into()),
                        hop_depth: 1,
                        trigger_text: "@发布协调助手 请同步".into(),
                        is_followup: false,
                        trigger_sender_label: Some("质量复盘助手".into()),
                    },
                ),
            ),
            (
                PromptTemplate::BotHeartbeat,
                render_prompt_with_home(
                    None,
                    PromptTemplate::BotHeartbeat,
                    &BotHeartbeatVm {
                        silence_token: "HEARTBEAT_OK".into(),
                        checklist: Some("- 检查 P0 审批".into()),
                        active_actions_total: 2,
                        active_actions: vec![
                            BotActionItemVm {
                                priority: "p1".into(),
                                status: "open".into(),
                                title: "确认发布".into(),
                                owner_kind: "human".into(),
                                owner_ref: "owner".into(),
                            },
                            BotActionItemVm {
                                priority: "p2".into(),
                                status: "waiting_human".into(),
                                title: "审阅草案".into(),
                                owner_kind: "human".into(),
                                owner_ref: "owner".into(),
                            },
                        ],
                    },
                ),
            ),
            (
                PromptTemplate::BotEventTrigger,
                render_prompt_with_home(
                    None,
                    PromptTemplate::BotEventTrigger,
                    &BotEventTriggerVm {
                        action_prompt: None,
                        event_name: "flow-updated".into(),
                        trigger_id: "evt-1".into(),
                        payload_json: "{\"status\":\"running\"}".into(),
                    },
                ),
            ),
        ];

        assert_eq!(samples.len(), PromptTemplate::ALL.len());
        for (tpl, out) in &samples {
            assert!(!out.text.is_empty(), "{} 渲染为空", tpl.rel_path());
            assert!(!out.text.contains("{{"), "{} 残留未渲染占位符: {}", tpl.rel_path(), out.text);
            assert!(!out.text.contains("{%"), "{} 残留未渲染标签: {}", tpl.rel_path(), out.text);
            assert_eq!(out.template_version.len(), 12);
        }
        // Snapshot 关键修复核验：compact 扩展技能反引号闭合、[SIM:] 置顶、严禁误判完成语义保留
        let skills_text = &samples[2].1.text;
        assert!(skills_text.contains("- `extra-a` | path: `/tmp/extra/SKILL.md`"), "{skills_text}");
        assert!(samples[3].1.text.starts_with("[SIM:REPORT:next:ok]"));
        assert!(samples[5].1.text.contains("严禁误判完成"));
        assert!(samples[7].1.text.contains("绝对禁止调用 `zf node accept`"));
        assert!(samples[0].1.text.contains("<zeroflow_session_reminders>"));
        assert!(samples[0].1.text.contains("禁止直接修改受管工作区业务文件"));
        // 核验 4 个 Bot 模板关键段落与换行不粘连
        assert!(samples[11].1.text.contains("群聊对等协作规则"));
        assert!(samples[11].1.text.contains("- `feishu-1`（"));
        assert!(samples[11].1.text.contains("\n- `feishu-2`（"));
        assert!(samples[12].1.text.contains("- [人] 主人（在消息中写作 @主人）\n"));
        assert!(samples[12].1.text.contains("- [助手] 发布协调助手"));
        assert!(samples[12].1.text.contains("群内助手「质量复盘助手」刚才 @ 了你（hop=1）："));
        assert!(samples[13].1.text.contains("静默标记: `HEARTBEAT_OK`"));
        assert!(samples[13].1.text.contains("确认发布"));
        assert!(samples[13].1.text.contains("\n- [p2][waiting_human] 审阅草案"));
        assert!(samples[14].1.text.contains("请评估该事件并判断是否有需要跟进或提醒用户的事项。"));
        assert!(samples[14].1.text.contains("- event: `flow-updated`"));

        // 校验群聊同会话续聊（is_followup = true）走精简增量分支，不重复灌入成员全表与协作规范
        let followup = render_prompt_with_home(
            None,
            PromptTemplate::BotRoomContext,
            &BotRoomContextVm {
                room_name: "发布群".into(),
                goal: Some("确认发布".into()),
                linked_flow_ids: vec!["flow-1".into()],
                members: vec![BotRoomMemberVm {
                    kind_label: "人".into(),
                    display_name: "主人".into(),
                }],
                recent_messages: vec![BotRoomMessageVm {
                    sender_label: "Alice".into(),
                    content: "补充一条新信息".into(),
                }],
                trigger_mode: "message".into(),
                from_bot_name: None,
                hop_depth: 0,
                trigger_text: "@发布协调助手 继续确认".into(),
                is_followup: true,
                trigger_sender_label: Some("主人".into()),
            },
        );
        assert!(followup.text.contains("补充一条新信息"));
        assert!(followup.text.contains("[主人] @发布协调助手 继续确认"));
        assert!(!followup.text.contains("群聊协作规范"));
        assert!(!followup.text.contains("群目标"));
    }

    #[test]
    fn strict_mode_errors_on_undefined_variable() {
        let vm = serde_json::json!({ "present": "ok" });
        let err = render_source_strict("test.md.j2", "hi {{ missing_var }}", &vm);
        assert!(err.is_err(), "Strict 模式必须对未定义变量报错");
    }

    #[test]
    fn three_tier_override_precedence_and_corrupt_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let rel = PromptTemplate::FinishNudge.rel_path();
        let user_path = tmp.path().join("prompts").join(rel);
        let evo_path = tmp.path().join("evolution").join("prompts").join(rel);
        std::fs::create_dir_all(user_path.parent().unwrap()).unwrap();
        std::fs::create_dir_all(evo_path.parent().unwrap()).unwrap();

        let vm = FinishNudgeVm {
            nudge_count: 2,
            max_nudges: 3,
            node_key: "demo".into(),
        };

        // 1. 仅内置
        let r0 = render_prompt_with_home(Some(tmp.path()), PromptTemplate::FinishNudge, &vm);
        assert_eq!(r0.source, TemplateSource::Builtin);

        // 2. 用户覆写优先于内置
        std::fs::write(&user_path, "USER {{ node_key }} {{ nudge_count }}/{{ max_nudges }}").unwrap();
        let r1 = render_prompt_with_home(Some(tmp.path()), PromptTemplate::FinishNudge, &vm);
        assert_eq!(r1.text, "USER demo 2/3");
        assert!(matches!(r1.source, TemplateSource::UserOverride(_)));
        assert_ne!(r1.template_version, r0.template_version);

        // 3. 演化覆写优先于用户覆写
        std::fs::write(&evo_path, "EVO {{ node_key }}").unwrap();
        let r2 = render_prompt_with_home(Some(tmp.path()), PromptTemplate::FinishNudge, &vm);
        assert_eq!(r2.text, "EVO demo");
        assert!(matches!(r2.source, TemplateSource::EvolutionOverlay(_)));

        // 4. 损坏的覆写自动降级回退内置模板
        std::fs::write(&evo_path, "BAD {{ nonexistent_field }}").unwrap();
        let r3 = render_prompt_with_home(Some(tmp.path()), PromptTemplate::FinishNudge, &vm);
        assert_eq!(r3.source, TemplateSource::Builtin);
        assert_eq!(r3.template_version, r0.template_version);
        assert!(r3.text.contains("ZeroFlow 收口提醒 2/3"));
    }
}

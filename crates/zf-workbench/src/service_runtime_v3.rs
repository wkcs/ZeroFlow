//! 多运行时适配 v3 工作台服务方法与 DTO（供本机 Tauri IPC 与远端 SSH/WSL/WSS `host_rpc` 共享）。
//!
//! 涵盖：
//! - 运行时探测 v3 DTO（`RuntimeInfoDto` / `RuntimeCapabilityDto` / `PermissionModeDto` / `OptionDescriptorDto` / `ModelDescriptorDto`）
//! - 会话级动态选项热更新与持久化（`svc_update_flow_runtime_options`）
//! - 三路合一实时权限审批裁决（`svc_respond_runtime_permission`）
//! - 一等公民原生 Subagent 查询、独立子流读取与定向停止（`svc_list_subagent_runs` / `svc_get_subagent_transcript` / `svc_stop_subagent`）
//! - 双段式优雅/强制中断（`svc_interrupt_orchestrator_with_force`）

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use zf_contracts::zeroflow_runtime::types::{
    AuthState, ModelDescriptor, OptionChoice, OptionConflict, OptionDescriptor, OptionKind,
    OptionRole, OptionUpdateOutcome, OptionValue, PermissionEnforcement, PermissionModeDescriptor,
    PermissionReplyDecision, RewindSupport, RuntimeCapability, RuntimeInfo, SideQuestionMode,
    SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TransportMode,
};
use zf_orchestrator::{FlowRuntimeOptionsPatch, FlowRuntimeOptionsResult, ResolvedBatch};
use zf_runtime_kit::command_scan::merge_slash_commands;
use zf_store::{ModelOptionPreferenceRecord, Store, SubagentRunRecord, TranscriptItemRecord};

use crate::state::{CachedRuntimeCommands, WorkbenchBackend, WorkbenchEvent};

fn default_slash_kind() -> String {
    "command".into()
}

/// 斜杠命令描述符 DTO（含别名与仅插入标记，兼容旧缓存缺省反序列化）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlashCommandDescriptorDto {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub argument_hint: Option<String>,
    #[serde(default = "default_slash_kind")]
    pub kind: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub insert_only: bool,
}

impl SlashCommandDescriptorDto {
    /// 还原为 WIT 契约 `SlashCommandDescriptor`，供 `merge_slash_commands` 等共享原语复用。
    pub(crate) fn to_descriptor(&self) -> SlashCommandDescriptor {
        SlashCommandDescriptor {
            name: self.name.clone(),
            description: self.description.clone(),
            argument_hint: self.argument_hint.clone(),
            kind: self.kind.clone(),
            source: self.source.clone(),
            aliases: self.aliases.clone(),
            insert_only: self.insert_only,
        }
    }
}

impl From<SlashCommandDescriptor> for SlashCommandDescriptorDto {
    fn from(s: SlashCommandDescriptor) -> Self {
        Self {
            name: s.name,
            description: s.description,
            argument_hint: s.argument_hint,
            kind: s.kind,
            source: s.source,
            aliases: s.aliases,
            insert_only: s.insert_only,
        }
    }
}

/// 模型选项偏好记忆 DTO（与 `model_option_preferences` 表字段 1:1 对齐）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOptionPreferenceDto {
    pub runtime_id: String,
    pub canonical_model_id: String,
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub extra_options: BTreeMap<String, String>,
    pub updated_at: String,
}

impl From<ModelOptionPreferenceRecord> for ModelOptionPreferenceDto {
    fn from(r: ModelOptionPreferenceRecord) -> Self {
        Self {
            runtime_id: r.runtime_id,
            canonical_model_id: r.canonical_model_id,
            reasoning_effort: r.reasoning_effort,
            extra_options: r.extra_options,
            updated_at: r.updated_at,
        }
    }
}

/// 区分 JSON 字段「省略（`None`）」与「显式传入 `null`（`Some(None)`）」的双层可选反序列化器。
pub fn deserialize_double_option<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

fn default_steering_none() -> String {
    "none".to_string()
}

fn default_rewind_none() -> String {
    "none".to_string()
}

fn default_side_question_none() -> String {
    "none".to_string()
}

/// 运行时原生 Hook 能力位 DTO。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookCapabilitiesDto {
    #[serde(default)]
    pub pre_tool_use: bool,
    #[serde(default)]
    pub post_tool_use: bool,
    #[serde(default)]
    pub session_start: bool,
    #[serde(default)]
    pub pre_compact: bool,
}

/// 运行时原生权限模式描述符 DTO（原样保留原厂 ID 与展示名，不做二次捏造）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionModeDto {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    pub rank: u8,
    #[serde(default)]
    pub is_plan: bool,
    /// `"native"` | `"hook-enforced"` | `"acp-callback"` | `"hybrid"`
    pub enforcement: String,
    #[serde(default)]
    pub requires_restart: bool,
}

impl From<PermissionModeDescriptor> for PermissionModeDto {
    fn from(m: PermissionModeDescriptor) -> Self {
        let enforcement = match m.enforcement {
            PermissionEnforcement::Native => "native",
            PermissionEnforcement::HookEnforced => "hook-enforced",
            PermissionEnforcement::AcpCallback => "acp-callback",
            PermissionEnforcement::Hybrid => "hybrid",
        }
        .to_string();
        Self {
            id: m.id,
            label: m.label,
            description: m.description,
            rank: m.rank,
            is_plan: m.is_plan,
            enforcement,
            requires_restart: m.requires_restart,
        }
    }
}

/// 动态选项互斥约束 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionConflictDto {
    pub option_id: String,
    pub value: String,
}

impl From<OptionConflict> for OptionConflictDto {
    fn from(c: OptionConflict) -> Self {
        Self {
            option_id: c.option_id,
            value: c.value,
        }
    }
}

/// 动态选项候选项 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionChoiceDto {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub conflicts_with: Vec<OptionConflictDto>,
}

impl From<OptionChoice> for OptionChoiceDto {
    fn from(c: OptionChoice) -> Self {
        Self {
            value: c.value,
            label: c.label,
            description: c.description,
            conflicts_with: c.conflicts_with.into_iter().map(Into::into).collect(),
        }
    }
}

/// 泛化动态选项描述符 DTO（承载思考等级、速度档与模型族扩展选项）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionDescriptorDto {
    pub id: String,
    pub label: String,
    /// `"select"` | `"boolean"`
    pub kind: String,
    /// `"reasoning"` | `"speed"` | `"mode"` | `"other"`
    pub role: String,
    #[serde(default)]
    pub choices: Vec<OptionChoiceDto>,
    #[serde(default)]
    pub current_value: Option<String>,
    #[serde(default)]
    pub idle_only: bool,
}

impl From<OptionDescriptor> for OptionDescriptorDto {
    fn from(o: OptionDescriptor) -> Self {
        let kind = match o.kind {
            OptionKind::Select => "select",
            OptionKind::Boolean => "boolean",
        }
        .to_string();
        let role = match o.role {
            OptionRole::Reasoning => "reasoning",
            OptionRole::Speed => "speed",
            OptionRole::Mode => "mode",
            OptionRole::Other => "other",
        }
        .to_string();
        Self {
            id: o.id,
            label: o.label,
            kind,
            role,
            choices: o.choices.into_iter().map(Into::into).collect(),
            current_value: o.current_value,
            idle_only: o.idle_only,
        }
    }
}

/// 动态选项键值入参 DTO（用于 `update_flow_runtime_options` 的 `extra_options`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionValueDto {
    pub id: String,
    pub value: String,
}

impl From<OptionValueDto> for OptionValue {
    fn from(v: OptionValueDto) -> Self {
        Self {
            id: v.id,
            value: v.value,
        }
    }
}

/// 运行时 v3 精细能力声明 DTO（新增字段全部带 `#[serde(default)]`，严格向前兼容旧版 `cached_scan_json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeCapabilityDto {
    pub transport: String,
    #[serde(default)]
    pub supports_resume: bool,
    #[serde(default)]
    pub supports_fork: bool,
    #[serde(default)]
    pub supports_followup: bool,
    /// `"none"` | `"queue-only"` | `"inject-live"` | `"between-steps"`
    #[serde(default = "default_steering_none")]
    pub steering: String,
    #[serde(default)]
    pub supports_mcp: bool,
    #[serde(default)]
    pub supports_tool_policy: bool,
    #[serde(default)]
    pub supports_reasoning_effort: bool,
    #[serde(default)]
    pub supports_compact: bool,
    #[serde(default)]
    pub supports_compact_instructions: bool,
    #[serde(default)]
    pub supports_context_usage: bool,
    #[serde(default)]
    pub supports_orthogonal_plan: bool,
    #[serde(default)]
    pub supports_native_subagents: bool,
    #[serde(default)]
    pub supports_stop_subagent: bool,
    #[serde(default)]
    pub supports_live_option_update: bool,
    #[serde(default)]
    pub supports_live_permission_callback: bool,
    #[serde(default)]
    pub supports_user_input_callback: bool,
    pub skill_delivery: String,
    #[serde(default)]
    pub instructions_each_start: bool,
    #[serde(default)]
    pub hooks: HookCapabilitiesDto,
    /// `"none"` | `"history-only"` | `"history-and-files"`
    #[serde(default = "default_rewind_none")]
    pub rewind: String,
    #[serde(default, alias = "supports-staged-rewind")]
    pub supports_staged_rewind: bool,
    /// `"none"` | `"native"` | `"ephemeral-fork"`
    #[serde(default = "default_side_question_none", alias = "side-question")]
    pub side_question: String,
    #[serde(default, alias = "supports-turn-diff")]
    pub supports_turn_diff: bool,
    #[serde(default, alias = "supports-auto-compaction-toggle")]
    pub supports_auto_compaction_toggle: bool,
    #[serde(default, alias = "supports-native-followup-queue")]
    pub supports_native_followup_queue: bool,
    #[serde(default, alias = "supports-queue-mode")]
    pub supports_queue_mode: bool,
}

impl From<RuntimeCapability> for RuntimeCapabilityDto {
    fn from(c: RuntimeCapability) -> Self {
        let transport = match c.transport {
            TransportMode::NativeStream => "native-stream",
            TransportMode::AppServer => "app-server",
            TransportMode::Acp => "acp",
            TransportMode::OneShotCli => "one-shot-cli",
            TransportMode::LoopbackHttp => "loopback-http",
        }
        .to_string();
        let steering = match c.steering {
            SteeringMode::None => "none",
            SteeringMode::QueueOnly => "queue-only",
            SteeringMode::InjectLive => "inject-live",
            SteeringMode::BetweenSteps => "between-steps",
        }
        .to_string();
        let skill_delivery = match c.skill_delivery {
            SkillDeliveryMode::NativeRoots => "native-roots",
            SkillDeliveryMode::PromptIndexOnly => "prompt-index-only",
        }
        .to_string();
        let rewind = match c.rewind {
            RewindSupport::None => "none",
            RewindSupport::HistoryOnly => "history-only",
            RewindSupport::HistoryAndFiles => "history-and-files",
        }
        .to_string();
        let side_question = match c.side_question {
            SideQuestionMode::None => "none",
            SideQuestionMode::Native => "native",
            SideQuestionMode::EphemeralFork => "ephemeral-fork",
        }
        .to_string();
        Self {
            transport,
            supports_resume: c.supports_resume,
            supports_fork: c.supports_fork,
            supports_followup: c.supports_followup,
            steering,
            supports_mcp: c.supports_mcp,
            supports_tool_policy: c.supports_tool_policy,
            supports_reasoning_effort: c.supports_reasoning_effort,
            supports_compact: c.supports_compact,
            supports_compact_instructions: c.supports_compact_instructions,
            supports_context_usage: c.supports_context_usage,
            supports_orthogonal_plan: c.supports_orthogonal_plan,
            supports_native_subagents: c.supports_native_subagents,
            supports_stop_subagent: c.supports_stop_subagent,
            supports_live_option_update: c.supports_live_option_update,
            supports_live_permission_callback: c.supports_live_permission_callback,
            supports_user_input_callback: c.supports_user_input_callback,
            skill_delivery,
            instructions_each_start: c.instructions_each_start,
            hooks: HookCapabilitiesDto {
                pre_tool_use: c.hooks.pre_tool_use,
                post_tool_use: c.hooks.post_tool_use,
                session_start: c.hooks.session_start,
                pre_compact: c.hooks.pre_compact,
            },
            rewind,
            supports_staged_rewind: c.supports_staged_rewind,
            side_question,
            supports_turn_diff: c.supports_turn_diff,
            supports_auto_compaction_toggle: c.supports_auto_compaction_toggle,
            supports_native_followup_queue: c.supports_native_followup_queue,
            supports_queue_mode: c.supports_queue_mode,
        }
    }
}

/// 模型描述符 DTO（含 v3 泛化动态选项 `options`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelDescriptorDto {
    pub id: String,
    pub display_name: String,
    pub context_window: u32,
    pub description: Option<String>,
    pub is_default: bool,
    pub default_reasoning_effort: Option<String>,
    pub supported_reasoning_efforts: Vec<String>,
    #[serde(default)]
    pub options: Vec<OptionDescriptorDto>,
}

impl From<ModelDescriptor> for ModelDescriptorDto {
    fn from(m: ModelDescriptor) -> Self {
        Self {
            id: m.id,
            display_name: m.display_name,
            context_window: m.context_window,
            description: m.description,
            is_default: m.is_default,
            default_reasoning_effort: m.default_reasoning_effort,
            supported_reasoning_efforts: m.supported_reasoning_efforts,
            options: m.options.into_iter().map(Into::into).collect(),
        }
    }
}

/// 运行时探测信息 DTO（同时作为 `runtime_configs.cached_scan_json` 的持久化序列化格式）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfoDto {
    pub id: String,
    pub display_name: String,
    pub cli_version: Option<String>,
    pub binary_path: Option<String>,
    pub online: bool,
    pub authenticated: bool,
    /// `"authenticated"` | `"unauthenticated"` | `"unknown"`（旧缓存缺省为空串，经归一化按 `authenticated` 回退）。
    #[serde(default)]
    pub auth_state: String,
    #[serde(default)]
    pub auth_method: Option<String>,
    #[serde(default)]
    pub login_hint: Option<String>,
    pub account_label: Option<String>,
    pub status_message: Option<String>,
    pub capabilities: RuntimeCapabilityDto,
    #[serde(default)]
    pub permission_modes: Vec<PermissionModeDto>,
    #[serde(default)]
    pub default_permission_mode: Option<String>,
    pub models: Vec<ModelDescriptorDto>,
    #[serde(default)]
    pub slash_commands: Vec<SlashCommandDescriptorDto>,
}

impl From<RuntimeInfo> for RuntimeInfoDto {
    fn from(r: RuntimeInfo) -> Self {
        let auth_state = match r.auth.state {
            AuthState::Authenticated => "authenticated",
            AuthState::Unauthenticated => "unauthenticated",
            AuthState::Unknown => "unknown",
        }
        .to_string();
        Self {
            id: r.id,
            display_name: r.display_name,
            cli_version: r.cli_version,
            binary_path: r.binary_path,
            online: r.online,
            authenticated: r.auth.state == AuthState::Authenticated,
            auth_state,
            auth_method: r.auth.auth_method,
            login_hint: r.auth.login_hint,
            account_label: r.auth.account_label,
            status_message: r.status_message,
            capabilities: r.capabilities.into(),
            permission_modes: r.permission_modes.into_iter().map(Into::into).collect(),
            default_permission_mode: r.default_permission_mode,
            models: r.models.into_iter().map(Into::into).collect(),
            slash_commands: r.slash_commands.into_iter().map(Into::into).collect(),
        }
    }
}

/// 归一化旧版 `cached_scan_json` 缺省的 `auth_state`，仅在字段为空时按既有 `authenticated` 布尔补齐。
pub(crate) fn normalize_legacy_runtime_scan(scan: &mut RuntimeInfoDto) {
    if scan.auth_state.trim().is_empty() {
        scan.auth_state = if scan.authenticated {
            "authenticated".to_string()
        } else {
            "unauthenticated".to_string()
        };
    }
}

/// 根据启用状态与三态认证诚实映射 `RuntimeView.status`；`unknown` 保持 `"ready"`，绝不误判为 `"need_login"`。
pub(crate) fn resolve_runtime_view_status(enabled: bool, scan: Option<&RuntimeInfoDto>) -> String {
    if !enabled {
        return "disabled".to_string();
    }
    let Some(s) = scan else {
        return "offline".to_string();
    };
    if !s.online {
        return "offline".to_string();
    }
    match s.auth_state.trim() {
        "unauthenticated" => "need_login",
        "authenticated" | "unknown" => "ready",
        "" => {
            if s.authenticated {
                "ready"
            } else {
                "need_login"
            }
        }
        _ => "ready",
    }
    .to_string()
}

/// 原生子代理执行记录 DTO（与 `subagent_runs` 表字段 1:1 对齐）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentRunDto {
    pub subagent_id: String,
    pub flow_id: String,
    pub parent_turn_id: String,
    pub parent_subagent_id: Option<String>,
    pub parent_call_id: Option<String>,
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub role_label: Option<String>,
    pub status: String,
    pub current_action: Option<String>,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tool_calls_count: u32,
    pub started_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
}

impl From<SubagentRunRecord> for SubagentRunDto {
    fn from(r: SubagentRunRecord) -> Self {
        Self {
            subagent_id: r.subagent_id,
            flow_id: r.flow_id,
            parent_turn_id: r.parent_turn_id,
            parent_subagent_id: r.parent_subagent_id,
            parent_call_id: r.parent_call_id,
            runtime_id: r.runtime_id,
            model_id: r.model_id,
            reasoning_effort: r.reasoning_effort,
            title: r.title,
            description: r.description,
            role_label: r.role_label,
            status: r.status,
            current_action: r.current_action,
            summary: r.summary,
            error: r.error,
            input_tokens: r.input_tokens,
            output_tokens: r.output_tokens,
            tool_calls_count: r.tool_calls_count,
            started_at: r.started_at,
            updated_at: r.updated_at,
            finished_at: r.finished_at,
        }
    }
}

/// 更新会话运行时动态选项的统一入参 DTO（精确区分字段省略与显式置 `null`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFlowRuntimeOptionsInput {
    pub flow_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, alias = "model", skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    /// `None` 表示保持不变；`Some(None)` 或 `Some(Some(""))` 表示显式清空；`Some(Some(v))` 表示设置值。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub reasoning_effort: Option<Option<String>>,
    /// `None` 表示保持不变；`Some(None)` 或 `Some(Some(""))` 表示显式清空恢复默认安全模式；`Some(Some(v))` 表示切换模式。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_double_option"
    )]
    pub permission_mode: Option<Option<String>>,
    /// `Some("default" | "plan")` 更新交互模式；`None` 保持不变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interaction_mode: Option<String>,
    /// 显式清空权限模式标志（供不区分 `undefined`/`null` 的调用方使用）。
    #[serde(default)]
    pub clear_permission_mode: bool,
    /// 显式清空思考等级标志（供不区分 `undefined`/`null` 的调用方使用）。
    #[serde(default)]
    pub clear_reasoning_effort: bool,
    /// 可选扩展动态选项键值（透传至热会话 `OptionPatch::extra_options`）。
    #[serde(default)]
    pub extra_options: Vec<OptionValueDto>,
}

/// 更新会话运行时动态选项的权威回执 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowRuntimeOptionsResultDto {
    pub flow_id: String,
    pub permission_mode: Option<String>,
    pub interaction_mode: String,
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub extra_options: BTreeMap<String, String>,
    /// 可选实时动态选项描述符快照（随热会话 `OptionsUpdated` 推送时携带）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<OptionDescriptorDto>>,
    /// `"applied_live"` | `"apply_on_next_turn"` | `"requires_restart"`
    pub outcome: String,
}

impl From<FlowRuntimeOptionsResult> for FlowRuntimeOptionsResultDto {
    fn from(r: FlowRuntimeOptionsResult) -> Self {
        let outcome = match r.outcome {
            OptionUpdateOutcome::AppliedLive => "applied_live",
            OptionUpdateOutcome::ApplyOnNextTurn => "apply_on_next_turn",
            OptionUpdateOutcome::RequiresRestart => "requires_restart",
        }
        .to_string();
        Self {
            flow_id: r.flow_id,
            permission_mode: r.permission_mode,
            interaction_mode: r.interaction_mode,
            reasoning_effort: r.reasoning_effort,
            extra_options: r.extra_options,
            options: None,
            outcome,
        }
    }
}

/// 提交实时权限审批裁决后的批处理回执 DTO。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimePermissionResolveDto {
    pub primary_approval_id: String,
    /// `"allow_once"` | `"allow_session"` | `"deny"` | `"cancel"`（遵循铁律 1 零污染降级语义）。
    pub outbound_decision: String,
    pub recorded_grant_key: Option<String>,
    pub auto_approved_siblings: Vec<String>,
}

impl From<ResolvedBatch> for RuntimePermissionResolveDto {
    fn from(b: ResolvedBatch) -> Self {
        let outbound_decision = match b.outbound_decision {
            PermissionReplyDecision::AllowOnce => "allow_once",
            PermissionReplyDecision::AllowSession => "allow_session",
            PermissionReplyDecision::Deny => "deny",
            PermissionReplyDecision::Cancel => "cancel",
        }
        .to_string();
        Self {
            primary_approval_id: b.primary_approval_id,
            outbound_decision,
            recorded_grant_key: b.recorded_grant_key,
            auto_approved_siblings: b.auto_approved_siblings,
        }
    }
}

/// 边界严格校验实时权限审批决策字符串（仅接受 4 个受控枚举值，拒绝任何持久化全局放行指令）。
pub fn parse_permission_reply_decision(raw: &str) -> Result<PermissionReplyDecision, String> {
    match raw.trim() {
        "allow_once" => Ok(PermissionReplyDecision::AllowOnce),
        "allow_session" => Ok(PermissionReplyDecision::AllowSession),
        "deny" => Ok(PermissionReplyDecision::Deny),
        "cancel" => Ok(PermissionReplyDecision::Cancel),
        other => Err(format!(
            "非法的实时权限审批决策 `{other}`，仅允许 allow_once / allow_session / deny / cancel"
        )),
    }
}

/// 边界严格校验会话交互模式字符串（仅接受 `default` / `plan`）。
pub fn validate_interaction_mode(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("default") {
        Ok("default".to_string())
    } else if trimmed.eq_ignore_ascii_case("plan") {
        Ok("plan".to_string())
    } else {
        Err(format!(
            "非法的交互模式 `{trimmed}`，仅允许 default / plan"
        ))
    }
}

/// 在单次加锁内合并静态探测结果与缓存中既有的活会话 `mcp_prompt` 条目并写回缓存，避免手动强刷抹掉活会话动态提示。
pub(crate) fn store_static_commands_preserving_live_mcp(
    cache: &StdMutex<HashMap<(String, String), CachedRuntimeCommands>>,
    workspace_id: &str,
    runtime_id: &str,
    static_commands: Vec<SlashCommandDescriptorDto>,
    supports_compact: bool,
    scanned_at: String,
) -> Vec<SlashCommandDescriptorDto> {
    let key = (workspace_id.to_string(), runtime_id.to_string());
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    let live_mcp: Vec<SlashCommandDescriptor> = guard
        .get(&key)
        .map(|entry| {
            entry
                .commands
                .iter()
                .filter(|c| c.kind == "mcp_prompt")
                .map(SlashCommandDescriptorDto::to_descriptor)
                .collect()
        })
        .unwrap_or_default();
    let commands = if live_mcp.is_empty() {
        static_commands
    } else {
        let secondary = static_commands
            .iter()
            .map(SlashCommandDescriptorDto::to_descriptor)
            .collect();
        merge_slash_commands(live_mcp, secondary)
            .into_iter()
            .map(Into::into)
            .collect()
    };
    guard.insert(
        key,
        CachedRuntimeCommands {
            fetched_at: Instant::now(),
            commands: commands.clone(),
            supports_compact,
            scanned_at,
        },
    );
    commands
}

/// 处理活会话 `CommandsUpdated`：与 `(workspace_id, runtime_id)` 命令缓存合并刷新 TTL 并广播 `zeroflow://commands-updated`。
pub(crate) fn handle_commands_updated(
    cache: &StdMutex<HashMap<(String, String), CachedRuntimeCommands>>,
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    store: &Store,
    workspace_id: &str,
    flow_id: &str,
    runtime_id: &str,
    live_commands: Vec<SlashCommandDescriptor>,
) {
    let key = (workspace_id.to_string(), runtime_id.to_string());
    // 热路径先查缓存命中情况；仅未命中时在锁外读取 SQLite 兜底 supports_compact，避免每次更新都查库或持锁查库。
    let has_cached = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&key);
    let fallback_compact = if has_cached {
        false
    } else {
        store
            .get_runtime_config(runtime_id)
            .ok()
            .flatten()
            .and_then(|cfg| cfg.cached_scan_json)
            .and_then(|s| serde_json::from_str::<RuntimeInfoDto>(&s).ok())
            .map(|info| info.capabilities.supports_compact)
            .unwrap_or(false)
    };
    let scanned_at = Utc::now().to_rfc3339();
    let merged_dtos: Vec<SlashCommandDescriptorDto> = {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        let (existing_cmds, supports_compact) = match guard.get(&key) {
            Some(entry) => (
                entry
                    .commands
                    .iter()
                    .map(SlashCommandDescriptorDto::to_descriptor)
                    .collect(),
                entry.supports_compact,
            ),
            None => (Vec::new(), fallback_compact),
        };
        let merged = merge_slash_commands(live_commands, existing_cmds)
            .into_iter()
            .map(Into::into)
            .collect::<Vec<SlashCommandDescriptorDto>>();
        guard.insert(
            key,
            CachedRuntimeCommands {
                fetched_at: Instant::now(),
                commands: merged.clone(),
                supports_compact,
                scanned_at,
            },
        );
        merged
    };
    let _ = event_tx.send(WorkbenchEvent {
        event: "zeroflow://commands-updated".into(),
        payload: serde_json::json!({
            "flow_id": flow_id,
            "workspace_id": workspace_id,
            "runtime_id": runtime_id,
            "commands": merged_dtos,
        }),
    });
}

/// 处理活会话 `OptionsUpdated`：广播 `zeroflow://runtime-options-updated` 并携带最新动态选项描述符列表。
pub(crate) fn handle_options_updated(
    event_tx: &broadcast::Sender<WorkbenchEvent>,
    workspace_id: &str,
    flow_id: &str,
    runtime_id: &str,
    options: Vec<OptionDescriptor>,
) {
    let dtos: Vec<OptionDescriptorDto> = options.into_iter().map(Into::into).collect();
    let _ = event_tx.send(WorkbenchEvent {
        event: "zeroflow://runtime-options-updated".into(),
        payload: serde_json::json!({
            "flow_id": flow_id,
            "workspace_id": workspace_id,
            "runtime_id": runtime_id,
            "options": dtos,
        }),
    });
}

impl WorkbenchBackend {
    /// 列出已保存的模型选项偏好记忆：`None` 表示全部，显式传空/空白串一致返回空列表。
    pub fn svc_list_model_option_preferences(
        &self,
        runtime_id: Option<&str>,
    ) -> Result<Vec<ModelOptionPreferenceDto>, String> {
        let filter = match runtime_id {
            None => None,
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Ok(Vec::new());
                }
                Some(trimmed)
            }
        };
        let recs = self
            .store
            .list_model_option_preferences(filter)
            .map_err(|e| e.to_string())?;
        Ok(recs.into_iter().map(Into::into).collect())
    }
    pub(crate) fn resolve_flow_workspace_id(
        &self,
        flow_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<String, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let flow = self.store.get_flow(fid).map_err(|e| e.to_string())?;
        if let Some(ws) = workspace_id.map(str::trim).filter(|s| !s.is_empty()) {
            if ws != flow.workspace_id {
                return Err(format!(
                    "flow `{fid}` 属于工作区 `{}`，与传入的 workspace_id `{ws}` 不匹配",
                    flow.workspace_id
                ));
            }
        }
        Ok(flow.workspace_id)
    }

    /// 更新会话运行时动态选项（持久化至 `flows` 并向存活热会话下发 `update_options`），同时广播变更事件。
    pub async fn svc_update_flow_runtime_options(
        &self,
        input: UpdateFlowRuntimeOptionsInput,
    ) -> Result<FlowRuntimeOptionsResultDto, String> {
        let fid = input.flow_id.trim().to_string();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let interaction_mode = match input.interaction_mode.as_deref() {
            Some(raw) => Some(validate_interaction_mode(raw)?),
            None => None,
        };
        let ws_id = self.resolve_flow_workspace_id(&fid, input.workspace_id.as_deref())?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;

        let permission_mode = if input.clear_permission_mode {
            Some(None)
        } else {
            input.permission_mode
        };
        let reasoning_effort = if input.clear_reasoning_effort {
            Some(None)
        } else {
            input.reasoning_effort
        };

        let patch = FlowRuntimeOptionsPatch {
            permission_mode,
            interaction_mode,
            reasoning_effort,
            model: input
                .model_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            extra_options: input.extra_options.into_iter().map(Into::into).collect(),
        };

        let res = orch
            .update_flow_runtime_options(&fid, input.runtime_id.as_deref(), patch)
            .await
            .map_err(|e| e.to_string())?;
        let dto = FlowRuntimeOptionsResultDto::from(res);
        self.emit_event("zeroflow://runtime-options-updated", &dto);
        Ok(dto)
    }

    /// 提交人类对三路合一运行时权限审批单的裁决（CAS 原子落盘 + 兄弟待审卡批放行 + 零污染回传）。
    pub async fn svc_respond_runtime_permission(
        &self,
        flow_id: &str,
        approval_id: &str,
        decision: &str,
        feedback: Option<&str>,
    ) -> Result<RuntimePermissionResolveDto, String> {
        let fid = flow_id.trim();
        let aid = approval_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        if aid.is_empty() {
            return Err("approval_id 不能为空".to_string());
        }
        let parsed_decision = parse_permission_reply_decision(decision)?;
        let clean_feedback = feedback
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;

        let batch = orch
            .respond_runtime_permission(fid, aid, parsed_decision, clean_feedback)
            .await
            .map_err(|e| e.to_string())?;

        // 异步回写外部 IM 渠道已投递的审批卡片状态
        let channels = Arc::clone(&self.channels);
        let resolved_id = batch.primary_approval_id.clone();
        tokio::spawn(async move {
            channels
                .mark_approval_cards_resolved(&resolved_id, "已在桌面端或远端完成实时权限裁决")
                .await;
        });

        Ok(RuntimePermissionResolveDto::from(batch))
    }

    /// 列出指定会话的全部原生子代理执行记录（若工作空间已热加载，先刷盘内存子流缓冲）。
    pub async fn svc_list_subagent_runs(&self, flow_id: &str) -> Result<Vec<SubagentRunDto>, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let flow = self.store.get_flow(fid).map_err(|e| e.to_string())?;
        let runs = if let Some(orch) = self.get_cached_orchestrator(&flow.workspace_id).await {
            orch.list_subagent_runs(fid).map_err(|e| e.to_string())?
        } else {
            self.store
                .list_subagent_runs(fid)
                .map_err(|e| e.to_string())?
        };
        Ok(runs.into_iter().map(Into::into).collect())
    }

    /// 读取指定原生子代理独立通道（`channel = "subagent:<id>"`）下的完整明细流。
    pub async fn svc_get_subagent_transcript(
        &self,
        flow_id: &str,
        subagent_id: &str,
    ) -> Result<Vec<TranscriptItemRecord>, String> {
        let fid = flow_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        let sid = subagent_id.trim();
        if sid.is_empty() {
            return Ok(Vec::new());
        }
        let flow = self.store.get_flow(fid).map_err(|e| e.to_string())?;
        if let Some(orch) = self.get_cached_orchestrator(&flow.workspace_id).await {
            orch.get_subagent_transcript(fid, sid)
                .map_err(|e| e.to_string())
        } else {
            let channel = format!("subagent:{sid}");
            self.store
                .list_transcript_items(fid, Some(&channel), None)
                .map_err(|e| e.to_string())
        }
    }

    /// 定向停止指定原生子代理并收口数据库状态为 `stopped`。
    pub async fn svc_stop_subagent(&self, flow_id: &str, subagent_id: &str) -> Result<(), String> {
        let fid = flow_id.trim();
        let sid = subagent_id.trim();
        if fid.is_empty() {
            return Err("flow_id 不能为空".to_string());
        }
        if sid.is_empty() {
            return Err("subagent_id 不能为空".to_string());
        }
        let ws_id = self.resolve_flow_workspace_id(fid, None)?;
        let (_, orch) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.stop_subagent(fid, sid)
            .await
            .map_err(|e| e.to_string())
    }

    /// 双段式中断编排与活跃会话：
    /// - `force = false`：优雅中断（与历史 `svc_interrupt_orchestrator` 100% 等价）；
    /// - `force = true`：强制终止（调用 `OrchestratorService::interrupt_flow_with_force(flow_id, true)`，
    ///   强杀卡死进程树、驱逐热池句柄、撤回全部挂起审批并收口非 `parked` 子代理）。
    pub async fn svc_interrupt_orchestrator_with_force(
        &self,
        workspace_id: &str,
        flow_id: &str,
        force: bool,
    ) -> Result<Vec<String>, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let interrupted = if force {
            let mut candidate_nodes: BTreeSet<String> =
                orch.active_node_keys(flow_id).into_iter().collect();
            if let Ok(nodes) = self.store.list_nodes(flow_id) {
                for n in nodes {
                    if matches!(
                        n.status.as_str(),
                        "running" | "waiting_for_approval" | "waiting_approval" | "expanding"
                    ) {
                        candidate_nodes.insert(n.node_key);
                    }
                }
            }
            let did_interrupt = orch
                .interrupt_flow_with_force(flow_id, true)
                .await
                .map_err(|e| e.to_string())?;
            if did_interrupt {
                candidate_nodes.into_iter().collect()
            } else {
                Vec::new()
            }
        } else {
            orch.interrupt_flow(flow_id)
                .await
                .map_err(|e| e.to_string())?
        };
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(interrupted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::resolve_or_materialize_builtins_root;

    #[tokio::test]
    async fn resolve_flow_workspace_id_rejects_mismatched_explicit_workspace_id() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("zf_home");
        let ws_dir = dir.path().join("repo");
        std::fs::create_dir_all(&ws_dir).unwrap();
        let builtins = resolve_or_materialize_builtins_root(&data_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir, builtins).await.unwrap();

        let ws = backend
            .svc_register_workspace("ws-real", &ws_dir.display().to_string())
            .unwrap();
        let flow = backend
            .svc_start_plain_chat(&ws.id, None, None, None)
            .await
            .unwrap();

        // 省略或传入真实 workspace_id 均应解析到真实工作区
        assert_eq!(
            backend.resolve_flow_workspace_id(&flow.flow_id, None).unwrap(),
            ws.id
        );
        assert_eq!(
            backend
                .resolve_flow_workspace_id(&flow.flow_id, Some(&ws.id))
                .unwrap(),
            ws.id
        );

        // 显式传入不匹配的 workspace_id 必须报错拒绝，防止误路由
        let err = backend
            .resolve_flow_workspace_id(&flow.flow_id, Some("ws-other"))
            .expect_err("不匹配的显式 workspace_id 必须被拒绝");
        assert!(err.contains(&ws.id), "错误信息应包含真实 workspace_id: {err}");
        assert!(err.contains("ws-other"), "错误信息应包含传入的 workspace_id: {err}");

        // 经由公开服务方法 svc_update_flow_runtime_options 同样拒绝不匹配的 workspace_id
        let svc_err = backend
            .svc_update_flow_runtime_options(UpdateFlowRuntimeOptionsInput {
                flow_id: flow.flow_id.clone(),
                workspace_id: Some("ws-other".into()),
                ..Default::default()
            })
            .await
            .expect_err("svc_update_flow_runtime_options 必须拒绝不匹配的 workspace_id");
        assert!(svc_err.contains("不匹配"));

        backend.shutdown_shared().await;
    }
}

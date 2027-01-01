//! 无头工作台核心服务方法与 DTO（本地桌面宿主与远端 `zf serve` 共用同一份实现）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use zf_contracts::agent::{
    normalize_agent_id, parse_agent_markdown, AgentHookConfig, AgentHookKind, ToolsPolicy,
};
use zf_contracts::dsl::{
    default_outputs_for_kind, parse_workflow_yaml, serialize_workflow_yaml, validate_workflow,
    EdgeSpec, InputSpec, NodeKind, NodeSpec, PLAIN_CHAT_WORKFLOW_ID, PLAIN_CHAT_WORKFLOW_NAME,
    PLAIN_CHAT_WORKFLOW_YAML,
};
use zf_contracts::model::{
    ApprovalVerdict, BatchWorktreeRemoveFailure, BatchWorktreeRemoveItem,
    BatchWorktreeRemoveResult, InlineCommentThread, PackageFileContent, PackageFileEntry,
    PlaybookExportRequest, PlaybookExportResult, PreservedBranchItem, SavedBranchRefItem,
    SessionWorktreeLaunchMode, SessionWorktreeLaunchOption, StudioCopilotRequest,
    StudioCopilotResult, TimeTravelForkRequest, WorkspaceBranchSnapshot, WorkspaceWorktreeConfig,
    WorktreeBoundSession, WorktreeBranchAction, WorktreeCreateResult, WorktreeCreateSpec,
    WorktreeGlobalSettings, WorktreeInfo, WorktreeInspection, WorktreeRecreateMode,
    WorktreeRemoveResult, WorktreeSetupState, WorktreeSetupStatus, WorktreeState,
};
use zf_contracts::plan::is_valid_slug;
pub use zf_engine::TimeTravelForkOutcome;
use zf_contracts::zeroflow_runtime::types::{
    EnvPair, ModelDescriptor, RuntimeCapability, RuntimeInfo, SlashCommandDescriptor,
};
use zf_host::{InstallPluginOutcome, PluginDescriptor, ZF_PUBLISHER};
use zf_market::{pack_workflow_dir, CatalogEntry};
pub use zf_orchestrator::ChatAttachmentInput;
use zf_orchestrator::preview_merged_agent_config as compute_merged_agent_config;
use zf_store::{
    AgentProfileRecord, AgentSessionRecord, ApprovalRecord, ArtifactVersionRecord, EdgeRecord,
    FlowRecord, NewTranscriptItem, NodeRecord, RuntimeConfigRecord, SharedMcpRecord,
    SharedSkillRecord, TranscriptItemRecord, WorkspaceRecord,
};
use zf_vault::proc::hidden_command;
use zf_vault::{ArtifactVault, WorkspaceToml};

use crate::state::{
    copy_dir_recursive, expand_tilde, parse_skill_title_and_desc, remove_agent_from_disk,
    reset_builtin_agent_from_md, sanitize_agent_hooks, sync_agent_to_disk,
    sync_asset_plugin_into_store, sync_disk_skills_into_store, sync_hooks_to_disk,
    sync_mcps_to_disk, user_home_dir, WorkbenchBackend,
};

#[derive(Debug, Clone)]
pub struct MarketPublishParams<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub version: &'a str,
    pub description: &'a str,
    pub tags: Vec<String>,
    pub workflow_yaml: &'a str,
    pub layout_json: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FleetAuditBundleDto {
    pub report: zf_engine::observability::FleetAuditReport,
    pub recent_incidents: Vec<zf_contracts::model::IncidentRecord>,
    pub overlays: Vec<zf_contracts::model::EvolutionOverlayRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptTemplateItemDto {
    pub key: String,
    pub rel_path: String,
    pub source: String,
    pub template_version: String,
    pub active_content: String,
    pub builtin_content: String,
    pub has_user_override: bool,
    pub has_evolution_override: bool,
}

/// 主目录切换分支返回结果（对应 JSON `{ "branch": string }`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwitchWorkspaceBranchResultDto {
    pub branch: String,
}

/// IPC / RPC 插件安装入参 DTO：显式拒绝未知字段（含 `trust_store_path`），防止外部调用方覆盖宿主机信任锚。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallPluginSpecInput {
    pub spec: String,
    #[serde(default)]
    pub approve_permissions: bool,
    #[serde(default)]
    pub confirm_cargo_build: bool,
}

/// 统一插件安装服务结果 DTO（供远端 RPC 协议与 Tauri IPC 共用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InstallPluginServiceResult {
    Installed {
        plugin: PluginDescriptor,
        locked_origin: String,
        plugins: Vec<PluginDescriptor>,
    },
    PermissionApprovalRequired {
        plugin_name: String,
        origin: String,
        permissions: serde_json::Value,
    },
    CargoBuildConfirmationRequired {
        crate_name: String,
        reasons: Vec<String>,
    },
}

/// 插件配置视图 DTO（所有 `x-secret` 字段仅返回掩码，绝不泄露明文）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginConfigViewDto {
    pub plugin_name: String,
    pub settings_schema: Option<serde_json::Value>,
    pub values: serde_json::Map<String, serde_json::Value>,
    pub secret_fields_set: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// 保存插件配置入参 DTO（严格拒绝未知字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavePluginConfigInput {
    pub plugin_name: String,
    pub values: serde_json::Map<String, serde_json::Value>,
}

/// 执行插件斜杠命令入参 DTO（严格拒绝未知字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutePluginCommandInput {
    pub command: String,
    #[serde(default)]
    pub args: String,
    #[serde(default)]
    pub flow_id: Option<String>,
    #[serde(default)]
    pub workspace_id: Option<String>,
}

/// 执行插件斜杠命令返回结果 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutePluginCommandResultDto {
    pub command: String,
    pub plugin_name: String,
    pub output: String,
}

/// 渲染插件 L1 声明式 UI 插槽入参 DTO（严格拒绝未知字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenderPluginUiInput {
    pub plugin_name: String,
    pub slot_id: String,
    #[serde(default)]
    pub context: serde_json::Value,
}

/// 调用插件 UI 插槽动作入参 DTO（严格拒绝未知字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InvokePluginUiActionInput {
    pub plugin_name: String,
    pub slot_id: String,
    pub action_id: String,
    #[serde(default)]
    pub payload: serde_json::Value,
    #[serde(default)]
    pub context: serde_json::Value,
}

/// 插件 UI 插槽动作执行结果 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InvokePluginUiActionResultDto {
    pub plugin_name: String,
    pub slot_id: String,
    pub action_id: String,
    pub result: serde_json::Value,
}

/// 插件 L2 `iframe` UI 静态资产传输 DTO（供 Remote RPC 透传给远端窗口 `zf-plugin://` 协议）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginUiAssetDto {
    pub plugin_name: String,
    pub plugin_slug: String,
    pub content_type: String,
    pub body_base64: String,
    pub allowed_net_hosts: Vec<String>,
}

fn default_bundle_export_version() -> String {
    "0.1.0".to_string()
}

fn default_bundle_include_assets() -> bool {
    true
}

/// 导出 `zf.bundle` 组合包入参 DTO（严格拒绝未知字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportPluginBundleInput {
    pub id: String,
    pub name: String,
    #[serde(default = "default_bundle_export_version")]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default = "default_bundle_include_assets")]
    pub include_asset_packages: bool,
}

/// 导出 `zf.bundle` 组合包返回结果 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportPluginBundleResultDto {
    pub manifest: zf_host::ZfBundleManifest,
    pub toml_content: String,
}

/// 应用 `zf.bundle` 组合包入参 DTO（严格拒绝未知字段，严禁暴露 `trust_store_path`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApplyPluginBundleInput {
    pub bundle_content: String,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub approve_permissions: bool,
    #[serde(default)]
    pub confirm_cargo_build: bool,
}

/// 切换组合包 Profile 入参 DTO（严格拒绝未知字段）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwitchBundleProfileInput {
    pub bundle_id: String,
    #[serde(default)]
    pub profile: Option<String>,
}

/// 资产插件摘要 DTO（用于资产集市与插件管理视图）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetPluginSummaryDto {
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    pub tags: Vec<String>,
    /// `"official"` | `"imported"`
    pub origin: String,
    pub enabled: bool,
    pub signed: bool,
    pub blake3: String,
    pub install_dir: String,
    pub workflow_count: usize,
    pub agent_count: usize,
    pub skill_count: usize,
    pub mcp_count: usize,
    pub hook_count: usize,
    pub template_count: usize,
    pub installed_at: String,
    pub updated_at: String,
}

/// 资产集市中的工作流条目 DTO（支持插件命名空间 `<plugin_id>:<local_id>` 与本地自定义工作流）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetWorkflowDto {
    /// 唯一标识（插件工作流为 `<plugin_id>:<local_id>`；自定义工作流为 `<id>`）
    pub id: String,
    pub local_id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    pub tags: Vec<String>,
    /// `"official_plugin"` | `"imported_plugin"` | `"custom"`
    pub source_kind: String,
    pub plugin_id: Option<String>,
    pub plugin_name: Option<String>,
    pub namespace: Option<String>,
    pub readonly: bool,
    pub archive_rel_path: String,
    pub blake3: String,
    pub signed: bool,
    pub entry_key: String,
    pub workflow_rel_path: String,
}

/// 资产集市中的智能体条目 DTO（支持插件命名空间 `<plugin_id>:<local_id>`、核心内置与自定义）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetAgentDto {
    pub id: String,
    pub local_id: String,
    pub name: String,
    pub description: String,
    pub role_kind: String,
    /// `"official_plugin"` | `"imported_plugin"` | `"builtin"` | `"custom"`
    pub source_kind: String,
    pub plugin_id: Option<String>,
    pub plugin_name: Option<String>,
    pub namespace: Option<String>,
    pub readonly: bool,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks_count: usize,
    pub profile: AgentProfileRecord,
}

/// 资产中心中的交付模板条目 DTO（支持插件命名空间 `<plugin_id>:<local_id>`、核心内置与自定义）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetTemplateDto {
    /// 唯一标识（自定义为 `<local_id>` 如 `prd`；插件为 `<plugin_id>:<local_id>` 如 `superpowers:design-spec`）
    pub id: String,
    pub local_id: String,
    pub name: String,
    pub description: String,
    /// 模板业务类型分类：`"planning"` | `"design"` | `"verification"` | `"retrospect"` | `"general"`
    pub category: String,
    /// 工作流节点引用路径（如 `templates/design-spec.md`）
    pub rel_path: String,
    /// `"official_plugin"` | `"imported_plugin"` | `"builtin"` | `"custom"`
    pub source_kind: String,
    pub plugin_id: Option<String>,
    pub plugin_name: Option<String>,
    pub namespace: Option<String>,
    pub readonly: bool,
    pub content_md: String,
    #[serde(default)]
    pub required_frontmatter: Vec<String>,
    #[serde(default)]
    pub required_sections: Vec<String>,
    pub source_path: Option<String>,
    pub updated_at: String,
}

/// 创建或更新自定义共享交付模板的请求参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedTemplateInput {
    pub id: String,
    pub content_md: String,
}

/// 资产集市统一检索响应。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetMarketCatalogDto {
    pub workflows: Vec<AssetWorkflowDto>,
    pub agents: Vec<AssetAgentDto>,
    #[serde(default)]
    pub templates: Vec<AssetTemplateDto>,
    pub plugins: Vec<AssetPluginSummaryDto>,
}

/// 将用户本地自定义资产勾选打包导出为自包含资产插件的请求参数。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportCustomAssetPluginInput {
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub workflow_ids: Vec<String>,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    #[serde(default)]
    pub extra_skill_ids: Vec<String>,
    #[serde(default)]
    pub extra_mcp_ids: Vec<String>,
    #[serde(default)]
    pub extra_template_ids: Vec<String>,
    #[serde(default)]
    pub extra_hooks: Vec<AgentHookConfig>,
    pub output_path: String,
}

/// 资产插件导出结果 DTO。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetPluginExportResultDto {
    pub plugin_id: String,
    pub version: String,
    pub output_path: String,
    pub blake3: String,
    pub workflow_count: usize,
    pub agent_count: usize,
    pub skill_count: usize,
    pub mcp_count: usize,
    pub hook_count: usize,
    pub template_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostInfoDto {
    pub hostname: String,
    pub username: String,
    pub os: String,
    pub arch: String,
    pub home_dir: String,
    pub zeroflow_home: String,
    pub zf_version: String,
    pub path_sep: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsEntryDto {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size_bytes: u64,
    pub is_git_repo: bool,
    pub has_skill_md: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsDirListingDto {
    pub path: String,
    pub parent: Option<String>,
    pub home_dir: String,
    pub path_sep: String,
    pub entries: Vec<FsEntryDto>,
}

/// 工作区文件内容预览返回结构。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsFileContentDto {
    pub path: String,
    pub name: String,
    pub size_bytes: u64,
    pub mime: String,
    /// `utf8` | `base64` | `unsupported`
    pub encoding: String,
    pub content: String,
    pub truncated: bool,
}

/// 工作区文件快速搜索命中项。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FsSearchHitDto {
    pub name: String,
    pub rel_path: String,
    pub path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowDetailDto {
    pub flow: FlowRecord,
    pub nodes: Vec<NodeRecord>,
    pub edges: Vec<EdgeRecord>,
    pub artifacts: Vec<ArtifactVersionRecord>,
    pub approvals: Vec<ApprovalRecord>,
    pub agent_sessions: Vec<AgentSessionRecord>,
    #[serde(default)]
    pub package_agents: Vec<AgentProfileRecord>,
    pub readme_md: String,
    pub resume_md: String,
    pub orchestrator_busy: bool,
    pub active_nodes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowValidationDto {
    pub valid: bool,
    pub id: Option<String>,
    pub version: Option<String>,
    pub node_count: Option<usize>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

fn default_slash_kind() -> String {
    "command".into()
}

impl From<SlashCommandDescriptor> for SlashCommandDescriptorDto {
    fn from(s: SlashCommandDescriptor) -> Self {
        Self {
            name: s.name,
            description: s.description,
            argument_hint: s.argument_hint,
            kind: s.kind,
            source: s.source,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCommandsResultDto {
    pub runtime_id: String,
    pub supports_compact: bool,
    pub commands: Vec<SlashCommandDescriptorDto>,
    pub scanned_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeInfoDto {
    pub id: String,
    pub display_name: String,
    pub cli_version: Option<String>,
    pub binary_path: Option<String>,
    pub online: bool,
    pub authenticated: bool,
    pub account_label: Option<String>,
    pub status_message: Option<String>,
    pub capabilities: RuntimeCapabilityDto,
    pub models: Vec<ModelDescriptorDto>,
    #[serde(default)]
    pub slash_commands: Vec<SlashCommandDescriptorDto>,
}

impl From<RuntimeInfo> for RuntimeInfoDto {
    fn from(r: RuntimeInfo) -> Self {
        Self {
            id: r.id,
            display_name: r.display_name,
            cli_version: r.cli_version,
            binary_path: r.binary_path,
            online: r.online,
            authenticated: r.authenticated,
            account_label: r.account_label,
            status_message: r.status_message,
            capabilities: r.capabilities.into(),
            models: r.models.into_iter().map(Into::into).collect(),
            slash_commands: r.slash_commands.into_iter().map(Into::into).collect(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HookCapabilitiesDto {
    pub pre_tool_use: bool,
    pub post_tool_use: bool,
    pub session_start: bool,
    pub pre_compact: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeCapabilityDto {
    pub transport: String,
    pub supports_resume: bool,
    pub supports_followup: bool,
    pub supports_mcp: bool,
    pub supports_tool_policy: bool,
    pub supports_reasoning_effort: bool,
    pub supports_compact: bool,
    pub skill_delivery: String,
    pub instructions_each_start: bool,
    pub hooks: HookCapabilitiesDto,
}

impl From<RuntimeCapability> for RuntimeCapabilityDto {
    fn from(c: RuntimeCapability) -> Self {
        let transport = match c.transport {
            zf_contracts::zeroflow_runtime::types::TransportMode::NativeStream => "native-stream",
            zf_contracts::zeroflow_runtime::types::TransportMode::AppServer => "app-server",
            zf_contracts::zeroflow_runtime::types::TransportMode::Acp => "acp",
            zf_contracts::zeroflow_runtime::types::TransportMode::OneShotCli => "one-shot-cli",
        }
        .to_string();
        let skill_delivery = match c.skill_delivery {
            zf_contracts::zeroflow_runtime::types::SkillDeliveryMode::NativeRoots => "native-roots",
            zf_contracts::zeroflow_runtime::types::SkillDeliveryMode::PromptIndexOnly => {
                "prompt-index-only"
            }
        }
        .to_string();
        Self {
            transport,
            supports_resume: c.supports_resume,
            supports_followup: c.supports_followup,
            supports_mcp: c.supports_mcp,
            supports_tool_policy: c.supports_tool_policy,
            supports_reasoning_effort: c.supports_reasoning_effort,
            supports_compact: c.supports_compact,
            skill_delivery,
            instructions_each_start: c.instructions_each_start,
            hooks: HookCapabilitiesDto {
                pre_tool_use: c.hooks.pre_tool_use,
                post_tool_use: c.hooks.post_tool_use,
                session_start: c.hooks.session_start,
                pre_compact: c.hooks.pre_compact,
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelDescriptorDto {
    pub id: String,
    pub display_name: String,
    pub context_window: u32,
    pub description: Option<String>,
    pub is_default: bool,
    pub default_reasoning_effort: Option<String>,
    pub supported_reasoning_efforts: Vec<String>,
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
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeViewDto {
    pub runtime_id: String,
    pub display_name: String,
    pub adapter_id: String,
    pub enabled: bool,
    pub status: String,
    pub binary_path: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
    pub last_scanned_at: Option<String>,
    pub scan: Option<RuntimeInfoDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfigInput {
    pub runtime_id: String,
    pub display_name: Option<String>,
    pub enabled: bool,
    pub binary_path: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
    #[serde(default)]
    pub rescan: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceConfigInput {
    pub workspace_id: String,
    pub name: String,
    pub max_concurrency: u32,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<String>,
    pub cli_tools: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfileInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub role_kind: String,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<AgentHookConfig>,
    pub cli_tools: Vec<String>,
    pub tools_policy: ToolsPolicy,
    pub env: BTreeMap<String, String>,
    pub system_prompt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedMcpInput {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub enabled: bool,
    pub tags: Vec<String>,
}

fn default_notif_kind() -> zf_contracts::model::NotificationChannelKind {
    zf_contracts::model::NotificationChannelKind::ImChannel
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationChannelInput {
    pub id: Option<String>,
    pub name: String,
    #[serde(default = "default_notif_kind")]
    pub kind: zf_contracts::model::NotificationChannelKind,
    /// 绑定的全局 IM 通道账号 ID（允许复用已被 Bot 绑定的 IM 账号，发送告警不经 AI）。
    #[serde(default)]
    pub channel_account_id: String,
    /// 推送目标 ID（如飞书群聊 `oc_...` 或私聊用户 `ou_...`）。
    #[serde(default)]
    pub target_id: String,
    /// 可选目标展示名称。
    #[serde(default)]
    pub target_label: Option<String>,
    /// 兼容旧版调用字段（不再使用）。
    #[serde(default)]
    pub webhook_url: String,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default = "default_notif_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub events: Vec<String>,
}

fn default_notif_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergedConfigPreviewDto {
    pub runtime: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub agent: Option<String>,
    pub skills: Vec<String>,
    pub hooks: Vec<String>,
    pub custom_hooks: Vec<AgentHookConfig>,
    pub mcp: Vec<String>,
    pub cli: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub disallowed_tools: Vec<String>,
    pub tools_policy: ToolsPolicy,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowStageOverviewDto {
    pub node_key: String,
    pub title: String,
    pub kind: String,
    pub is_dynamic: bool,
    pub status: String,
    pub child_total: usize,
    pub child_done: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowOverviewDto {
    pub workspace_id: String,
    pub workspace_name: String,
    pub workspace_root_path: String,
    pub flow: FlowRecord,
    pub total_nodes: usize,
    pub completed_nodes: usize,
    pub running_nodes: usize,
    pub failed_nodes: usize,
    pub interrupted_nodes: usize,
    pub waiting_nodes: usize,
    pub dynamic_nodes: usize,
    pub pending_approvals: usize,
    pub orchestrator_busy: bool,
    pub active_nodes: Vec<String>,
    pub stages: Vec<FlowStageOverviewDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfigProvenanceItemDto {
    pub field: String,
    pub label: String,
    pub value: String,
    /// `core` | `runtime` | `workspace` | `workflow` | `agent` | `node`
    pub source_layer: String,
    pub source_detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectiveNodeConfigInput {
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub agent_ref: Option<String>,
    #[serde(default)]
    pub workflow_runtime: Option<String>,
    #[serde(default)]
    pub workflow_model: Option<String>,
    #[serde(default)]
    pub workflow_reasoning_effort: Option<String>,
    #[serde(default)]
    pub workflow_skills: Vec<String>,
    #[serde(default)]
    pub workflow_mcp: Vec<String>,
    #[serde(default)]
    pub node_runtime: Option<String>,
    #[serde(default)]
    pub node_model: Option<String>,
    #[serde(default)]
    pub node_reasoning_effort: Option<String>,
    #[serde(default)]
    pub node_skills: Vec<String>,
    #[serde(default)]
    pub node_mcp: Vec<String>,
    #[serde(default)]
    pub node_prompt_brief: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectiveNodeConfigDto {
    pub runtime: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub agent: Option<String>,
    pub skills: Vec<String>,
    pub mcp: Vec<String>,
    pub hooks: Vec<String>,
    pub prompt_brief: Option<String>,
    pub provenance: Vec<ConfigProvenanceItemDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaveSharedSkillInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub content_md: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpDiscoveredToolDto {
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpTestResultDto {
    pub ok: bool,
    pub latency_ms: u64,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub tools: Vec<McpDiscoveredToolDto>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeOverrideInput {
    pub workspace_id: String,
    pub flow_id: String,
    pub node_key: String,
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub prompt_brief: Option<String>,
    #[serde(default)]
    pub skills: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteOutcomeDto {
    pub session_id: Option<String>,
    pub final_summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryDto {
    pub flow_id: String,
    pub interrupted_nodes: Vec<String>,
    pub pending_approvals: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactPreviewDto {
    pub artifact_key: String,
    pub version: u32,
    pub artifact_type: String,
    pub relative_path: String,
    pub mime: String,
    pub size_bytes: u64,
    pub encoding: String,
    pub content: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatAttachmentPreviewDto {
    pub name: String,
    pub relative_path: String,
    pub mime: String,
    pub size_bytes: u64,
    pub encoding: String,
    pub content: String,
    pub truncated: bool,
}

const MAX_TEXT_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
const MAX_BINARY_PREVIEW_BYTES: usize = 10 * 1024 * 1024;
const MAX_UTF8_SNIFF_BYTES: usize = 512 * 1024;

fn detect_hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        if !h.trim().is_empty() {
            return h.trim().to_string();
        }
    }
    #[cfg(not(windows))]
    {
        if let Ok(raw) = fs::read_to_string("/etc/hostname") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    if let Ok(out) = hidden_command("hostname").output() {
        if out.status.success() {
            let h = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !h.is_empty() {
                return h;
            }
        }
    }
    "unknown".to_string()
}

fn detect_username() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] } else { 0 };
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < bytes.len() {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

/// 判断字符是否构成 Unix 绝对路径前的合法分隔边界（避免误伤 URL `://`、MIME `text/html` 与中文斜杠枚举）。
fn is_unix_abs_path_boundary(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '\'' | '"'
                | '`'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | ':'
                | '='
                | ','
                | ';'
                | '：'
                | '（'
                | '【'
                | '「'
                | '『'
                | '，'
                | '、'
                | '；'
        )
}

/// 判断字符是否属于 Unix 路径段内的有效字符。
fn is_unix_abs_path_seg_char(ch: char) -> bool {
    !ch.is_whitespace()
        && !ch.is_control()
        && !matches!(
            ch,
            '/' | '\\'
                | '\''
                | '"'
                | '`'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | ','
                | ';'
                | '：'
                | '（'
                | '）'
                | '【'
                | '】'
                | '「'
                | '」'
                | '『'
                | '』'
                | '，'
                | '、'
                | '；'
                | '。'
        )
}

/// 判定字符串是否包含宿主机绝对文件系统路径特征（通用 Unix 绝对路径 / 已知系统根 / Windows 盘符 / UNC 路径）。
///
/// 供 `zf-workbench` 与桌面端 `zf-plugin://` 协议共享，杜绝两处复制与非标准顶层目录（如 `/data/...`、`/app/...`、
/// `/Library/...`、`/nix/...`）泄露。
pub fn contains_host_abs_path(msg: &str) -> bool {
    const KNOWN_UNIX_TOP_DIRS: &[&str] = &[
        "Users", "home", "var", "tmp", "private", "opt", "etc", "root", "Volumes", "mnt", "srv",
        "usr", "Library", "nix", "proc", "sys", "dev", "bin", "sbin",
    ];

    // 1. 通用 Unix 绝对路径检测：行首或边界符后紧跟 `/<seg1>/<seg2>`、常见系统根目录或反引号内 `/...`
    let mut prev_char: Option<char> = None;
    for (idx, ch) in msg.char_indices() {
        if ch == '/' && prev_char.map_or(true, is_unix_abs_path_boundary) {
            let after_slash = &msg[idx + 1..];
            let seg1_len = after_slash
                .char_indices()
                .find(|&(_, c)| !is_unix_abs_path_seg_char(c))
                .map_or(after_slash.len(), |(pos, _)| pos);
            if seg1_len > 0 {
                let seg1 = &after_slash[..seg1_len];
                let rest = &after_slash[seg1_len..];
                // 反引号内任意 `/<seg>...` 一律视为绝对路径
                if prev_char == Some('`') {
                    return true;
                }
                // `/<seg1>/<seg2>` 双段及以上通用绝对路径（覆盖 /data/...、/app/...、/Library/...、/nix/... 等）
                if let Some(after_second_slash) = rest.strip_prefix('/') {
                    if after_second_slash
                        .chars()
                        .next()
                        .is_some_and(is_unix_abs_path_seg_char)
                    {
                        return true;
                    }
                }
                // 单段已知系统根（如 `/tmp`、`/Library` 后接结尾或分隔边界）
                if KNOWN_UNIX_TOP_DIRS.contains(&seg1)
                    && rest.chars().next().map_or(true, is_unix_abs_path_boundary)
                {
                    return true;
                }
            }
        }
        prev_char = Some(ch);
    }

    // 2. 检测 UNC 路径（`\\server\...`）与 Windows 盘符路径（`C:\`、`D:/` 等）
    if msg.contains("\\\\") {
        return true;
    }
    let bytes = msg.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && (bytes[i + 2] == b'\\' || bytes[i + 2] == b'/')
        {
            let prev_is_ident = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
            if !prev_is_ident {
                return true;
            }
        }
    }
    false
}

/// 对插件 UI 静态资产解析错误做脱敏，确保绝不暴露宿主机绝对路径。
pub fn sanitize_plugin_ui_asset_error(raw: &str) -> String {
    // 优先剥离 `根目录 \`<abs-path>\` 不可访问` 中的绝对路径
    let cleaned = if let Some(idx) = raw.find("根目录 `") {
        if let Some(end_rel) = raw[idx + "根目录 `".len()..].find('`') {
            let prefix = &raw[..idx];
            let suffix = &raw[idx + "根目录 `".len() + end_rel + 1..];
            format!("{prefix}根目录{suffix}")
        } else {
            raw.to_string()
        }
    } else {
        raw.to_string()
    };

    if !contains_host_abs_path(&cleaned) {
        return cleaned;
    }

    if cleaned.contains("未处于活跃状态") {
        "插件未处于活跃状态，拒绝提供 UI 静态资产".to_string()
    } else if cleaned.contains("不存在") || cleaned.contains("未找到") || cleaned.contains("缺少合法") {
        "插件 UI 静态资产不存在或不可访问".to_string()
    } else if cleaned.contains("非法") {
        "非法的插件 UI 静态资产请求".to_string()
    } else if cleaned.contains("拒绝读取")
        || cleaned.contains("逃逸")
        || cleaned.contains("越界")
        || cleaned.contains("不是普通")
        || cleaned.contains("超过大小上限")
    {
        "拒绝读取插件 UI 静态资产".to_string()
    } else {
        "无法读取插件 UI 静态资产".to_string()
    }
}

fn infer_mime_from_path(rel_path: &str, stored_mime: &str) -> String {
    if !stored_mime.is_empty() && stored_mime != "application/octet-stream" {
        return stored_mime.to_string();
    }
    let ext = Path::new(rel_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("bmp") => "image/bmp",
        Some("ico") => "image/x-icon",
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("md") | Some("markdown") => "text/markdown",
        Some("html") | Some("htm") => "text/html",
        Some("xml") => "application/xml",
        Some("csv") => "text/csv",
        Some("txt") | Some("log") => "text/plain",
        Some("yaml") | Some("yml") => "application/yaml",
        Some("toml") => "application/toml",
        Some("diff") | Some("patch") => "text/x-diff",
        _ => {
            if stored_mime.is_empty() {
                "application/octet-stream"
            } else {
                stored_mime
            }
        }
    }
    .to_string()
}

fn is_text_like_mime(mime: &str) -> bool {
    mime.starts_with("text/")
        || matches!(
            mime,
            "application/json"
                | "application/xml"
                | "application/javascript"
                | "application/yaml"
                | "application/toml"
        )
}

impl WorkbenchBackend {
    pub fn svc_host_info(&self) -> HostInfoDto {
        let home_dir = user_home_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| {
                if cfg!(windows) {
                    "C:\\".to_string()
                } else {
                    "/".to_string()
                }
            });
        HostInfoDto {
            hostname: detect_hostname(),
            username: detect_username(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            home_dir,
            zeroflow_home: self.data_dir.display().to_string(),
            zf_version: env!("CARGO_PKG_VERSION").to_string(),
            path_sep: std::path::MAIN_SEPARATOR.to_string(),
        }
    }

    pub fn svc_fs_list_dir(
        &self,
        path: Option<&str>,
        include_files: bool,
        show_hidden: bool,
    ) -> Result<FsDirListingDto, String> {
        let home = user_home_dir().unwrap_or_else(|| {
            if cfg!(windows) {
                PathBuf::from("C:\\")
            } else {
                PathBuf::from("/")
            }
        });
        let raw = path.map(str::trim).filter(|s| !s.is_empty());
        let target = match raw {
            None => home.clone(),
            Some(p) => expand_tilde(p),
        };
        if !target.exists() {
            return Err(format!("路径不存在：{}", target.display()));
        }
        if !target.is_dir() {
            return Err(format!("目标不是目录：{}", target.display()));
        }

        let canonical = target.canonicalize().unwrap_or(target);
        // Windows canonicalize 可能返回 `\\?\C:\...`，为前端展示去除扩展前缀
        let display_path = strip_windows_verbatim_prefix(&canonical);
        let parent = canonical
            .parent()
            .map(strip_windows_verbatim_prefix)
            .filter(|p| !p.is_empty() && p != &display_path);

        let mut entries = Vec::new();
        let read_dir = fs::read_dir(&canonical).map_err(|e| format!("无法读取目录 {}: {e}", display_path))?;
        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().to_string();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let entry_path = item.path();
            let symlink_meta = fs::symlink_metadata(&entry_path).ok();
            let is_symlink = symlink_meta
                .as_ref()
                .is_some_and(|m| m.file_type().is_symlink());
            let meta = fs::metadata(&entry_path).ok();
            let is_dir = meta
                .as_ref()
                .map(|m| m.is_dir())
                .unwrap_or_else(|| symlink_meta.as_ref().is_some_and(|m| m.is_dir()));
            if !is_dir && !include_files {
                continue;
            }
            let size_bytes = if is_dir {
                0
            } else {
                meta.as_ref().map(|m| m.len()).unwrap_or(0)
            };
            let is_git_repo = is_dir && entry_path.join(".git").exists();
            let has_skill_md = is_dir && entry_path.join("SKILL.md").is_file();
            entries.push(FsEntryDto {
                name,
                path: strip_windows_verbatim_prefix(&entry_path),
                is_dir,
                is_symlink,
                size_bytes,
                is_git_repo,
                has_skill_md,
            });
        }

        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(FsDirListingDto {
            path: display_path,
            parent,
            home_dir: strip_windows_verbatim_prefix(&home),
            path_sep: std::path::MAIN_SEPARATOR.to_string(),
            entries,
        })
    }

    /// 读取工作区单个文件的内容用于右侧内容浏览器预览（带体积上限与二进制探测）。
    pub fn svc_fs_read_file(&self, path: &str) -> Result<FsFileContentDto, String> {
        use std::io::Read;

        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err("文件路径不能为空".into());
        }
        let target = expand_tilde(trimmed);
        if !target.exists() {
            return Err(format!("文件不存在：{}", target.display()));
        }
        if target.is_dir() {
            return Err(format!("目标是目录而非文件：{}", target.display()));
        }

        let canonical = target.canonicalize().unwrap_or(target);
        let display_path = strip_windows_verbatim_prefix(&canonical);
        let name = canonical
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| display_path.clone());
        let meta = fs::metadata(&canonical).map_err(|e| format!("无法读取文件信息: {e}"))?;
        let size_bytes = meta.len();
        let mime = infer_mime_from_path(&display_path, "");

        let is_image = mime.starts_with("image/");
        if is_image {
            if size_bytes > MAX_BINARY_PREVIEW_BYTES as u64 {
                return Ok(FsFileContentDto {
                    path: display_path,
                    name,
                    size_bytes,
                    mime,
                    encoding: "unsupported".into(),
                    content: String::new(),
                    truncated: true,
                });
            }
            let mut file = fs::File::open(&canonical).map_err(|e| format!("无法打开文件: {e}"))?;
            let mut buf = Vec::new();
            file.read_to_end(&mut buf)
                .map_err(|e| format!("读取图片失败: {e}"))?;
            return Ok(FsFileContentDto {
                path: display_path,
                name,
                size_bytes,
                mime,
                encoding: "base64".into(),
                content: encode_base64(&buf),
                truncated: false,
            });
        }

        // 有界读取，避免超大文件撑爆内存
        let read_limit = (MAX_TEXT_PREVIEW_BYTES + 1) as u64;
        let file = fs::File::open(&canonical).map_err(|e| format!("无法打开文件: {e}"))?;
        let mut buf = Vec::new();
        file.take(read_limit)
            .read_to_end(&mut buf)
            .map_err(|e| format!("读取文件失败: {e}"))?;
        let truncated = buf.len() > MAX_TEXT_PREVIEW_BYTES || size_bytes > MAX_TEXT_PREVIEW_BYTES as u64;
        if buf.len() > MAX_TEXT_PREVIEW_BYTES {
            buf.truncate(MAX_TEXT_PREVIEW_BYTES);
        }

        let probe_len = buf.len().min(4096);
        let has_nul = buf[..probe_len].contains(&0);
        let treat_as_text = is_text_like_mime(&mime) || (!has_nul && std::str::from_utf8(&buf[..probe_len]).is_ok());

        if treat_as_text {
            Ok(FsFileContentDto {
                path: display_path,
                name,
                size_bytes,
                mime,
                encoding: "utf8".into(),
                content: String::from_utf8_lossy(&buf).into_owned(),
                truncated,
            })
        } else {
            Ok(FsFileContentDto {
                path: display_path,
                name,
                size_bytes,
                mime,
                encoding: "unsupported".into(),
                content: String::new(),
                truncated: false,
            })
        }
    }

    /// 在工作区目录内执行有界广度优先文件搜索（自动跳过常见构建/依赖目录）。
    pub fn svc_fs_search_files(
        &self,
        root_path: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<FsSearchHitDto>, String> {
        use std::collections::VecDeque;

        let trimmed_root = root_path.trim();
        if trimmed_root.is_empty() {
            return Ok(Vec::new());
        }
        let root = expand_tilde(trimmed_root);
        if !root.exists() || !root.is_dir() {
            return Err(format!("搜索根目录不存在或不是目录：{}", root.display()));
        }
        let canonical_root = root.canonicalize().unwrap_or(root);
        let max_results = limit.clamp(1, 80);
        let needle = query.trim().to_lowercase();
        const MAX_SCANNED: usize = 6000;
        const SKIP_DIRS: &[&str] = &[
            ".git",
            "node_modules",
            "target",
            "dist",
            "build",
            ".next",
            ".turbo",
            ".venv",
            "__pycache__",
            ".DS_Store",
        ];

        let mut queue = VecDeque::new();
        queue.push_back(canonical_root.clone());
        let mut scanned = 0usize;
        let mut hits: Vec<(u8, FsSearchHitDto)> = Vec::new();

        while let Some(dir) = queue.pop_front() {
            if scanned >= MAX_SCANNED {
                break;
            }
            let Ok(read_dir) = fs::read_dir(&dir) else {
                continue;
            };
            for item in read_dir.flatten() {
                if scanned >= MAX_SCANNED {
                    break;
                }
                scanned += 1;
                let name = item.file_name().to_string_lossy().to_string();
                if SKIP_DIRS.contains(&name.as_str()) {
                    continue;
                }
                let entry_path = item.path();
                let Ok(meta) = fs::metadata(&entry_path) else {
                    continue;
                };
                let is_dir = meta.is_dir();
                let rel_path = entry_path
                    .strip_prefix(&canonical_root)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| name.clone());

                if is_dir {
                    queue.push_back(entry_path);
                    continue;
                }

                if needle.is_empty() {
                    if hits.len() < max_results {
                        hits.push((
                            1,
                            FsSearchHitDto {
                                name,
                                rel_path,
                                path: strip_windows_verbatim_prefix(&entry_path),
                                is_dir: false,
                                size_bytes: meta.len(),
                            },
                        ));
                    }
                    continue;
                }

                let name_lc = name.to_lowercase();
                let rel_lc = rel_path.to_lowercase();
                let priority = if name_lc == needle {
                    0
                } else if name_lc.starts_with(&needle) {
                    1
                } else if name_lc.contains(&needle) {
                    2
                } else if rel_lc.contains(&needle) {
                    3
                } else {
                    continue;
                };

                hits.push((
                    priority,
                    FsSearchHitDto {
                        name,
                        rel_path,
                        path: strip_windows_verbatim_prefix(&entry_path),
                        is_dir: false,
                        size_bytes: meta.len(),
                    },
                ));
            }
        }

        hits.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.rel_path.len().cmp(&b.1.rel_path.len()))
                .then_with(|| a.1.rel_path.cmp(&b.1.rel_path))
        });
        hits.truncate(max_results);
        Ok(hits.into_iter().map(|(_, item)| item).collect())
    }

    pub fn svc_list_workspaces(&self) -> Result<Vec<WorkspaceRecord>, String> {
        self.store.list_workspaces().map_err(|e| e.to_string())
    }

    pub fn svc_register_workspace(
        &self,
        name: &str,
        root_path: &str,
    ) -> Result<WorkspaceRecord, String> {
        self.register_workspace(name, root_path)
            .map_err(|e| e.to_string())
    }

    /// 删除项目（工作空间）及其全部会话、交付记录与受管磁盘数据。
    ///
    /// 若工作空间已加载运行时服务，先中止活跃工作流并释放 Worktree 租约，再关闭 IPC 服务；
    /// 仅清除 ZeroFlow 的绑定记录、宿主真相金库与项目目录下的 `.zeroflow/` 受管镜像，
    /// 不删除项目目录中的源代码与其他用户文件。
    pub async fn svc_delete_workspace(&self, workspace_id: &str) -> Result<(), String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("工作空间 `{workspace_id}` 不存在"))?;
        let flows = self
            .store
            .list_flows_by_workspace(workspace_id)
            .map_err(|e| e.to_string())?;

        // 先中止活跃工作流并释放 Worktree 租约，再驱逐缓存与本地 IPC 服务
        if let Some((_, orch)) = self.cached_workspace_services(workspace_id).await {
            for flow in &flows {
                if orch.is_flow_busy(&flow.flow_id) || orch.is_orchestrator_running(&flow.flow_id) {
                    let _ = orch.interrupt_flow(&flow.flow_id).await;
                }
                orch.release_flow_worktrees(&flow.flow_id);
            }
        }
        self.evict_workspace_services(workspace_id).await;
        self.runtime_commands_cache
            .lock()
            .await
            .retain(|(ws_id, _), _| ws_id != workspace_id);

        // 删除数据库记录：workspace、flows 及其级联子表与无外键派生表
        self.store
            .delete_workspace(workspace_id)
            .map_err(|e| e.to_string())?;

        // 清理宿主真相金库与项目内 .zeroflow 只读镜像（源码和其他文件保持不变）
        remove_managed_dir(&self.data_dir.join("vaults").join(workspace_id));
        remove_managed_dir(&PathBuf::from(&ws.root_path).join(".zeroflow"));

        self.emit_event("zeroflow://workspace-updated", workspace_id.to_string());
        Ok(())
    }

    pub fn svc_list_flows(&self, workspace_id: &str) -> Result<Vec<FlowRecord>, String> {
        let mut flows = self
            .store
            .list_flows_by_workspace(workspace_id)
            .map_err(|e| e.to_string())?;
        for flow in &mut flows {
            self.reconcile_flow_worktree_state(flow);
        }
        Ok(flows)
    }

    /// 校验并矫正单个会话绑定的 Worktree 磁盘存在状态：
    /// 若会话绑定了 `worktree_path` 且状态为活跃态（`ready | preparing | setup_failed` 或空）但磁盘目录已消失，
    /// 则自动将其状态矫正为 `missing` 并持久化，确保外部误删立即被前端感知。
    fn reconcile_flow_worktree_state(&self, flow: &mut FlowRecord) {
        let Some(wt_path) = flow
            .worktree_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let should_check = matches!(
            flow.worktree_state
                .as_deref()
                .and_then(WorktreeState::parse_lossy),
            Some(WorktreeState::Ready)
                | Some(WorktreeState::Preparing)
                | Some(WorktreeState::SetupFailed)
                | None
        );
        if should_check && !Path::new(wt_path).is_dir() {
            let _ = self.store.update_flow_worktree(
                &flow.flow_id,
                flow.worktree_path.as_deref(),
                flow.worktree_branch.as_deref(),
                flow.worktree_base.as_deref(),
                Some(WorktreeState::Missing.as_str()),
            );
            flow.worktree_state = Some(WorktreeState::Missing.as_str().to_string());
        }
    }

    /// 校验工作流声明的必填输入项已填写且非空（布尔项始终有隐式 false 取值，不参与校验）。
    fn validate_required_inputs(
        specs: &BTreeMap<String, InputSpec>,
        inputs: &serde_json::Value,
    ) -> Result<(), String> {
        let mut missing = Vec::new();
        for (key, spec) in specs {
            if !spec.required || spec.input_type == "boolean" {
                continue;
            }
            let value = inputs.get(key).or(spec.default.as_ref());
            let is_empty = match value {
                None | Some(serde_json::Value::Null) => true,
                Some(serde_json::Value::String(s)) => s.trim().is_empty(),
                _ => false,
            };
            if is_empty {
                let label = spec
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(key.as_str());
                missing.push(label.to_string());
            }
        }
        if missing.is_empty() {
            Ok(())
        } else {
            Err(format!("请填写必填项：{}", missing.join("、")))
        }
    }

    pub async fn svc_start_flow(
        &self,
        workspace_id: &str,
        workflow_yaml: &str,
        inputs: serde_json::Value,
        flow_id: Option<String>,
        worktree: Option<SessionWorktreeLaunchOption>,
    ) -> Result<FlowRecord, String> {
        let wf = parse_workflow_yaml(workflow_yaml).map_err(|e| e.to_string())?;
        Self::validate_required_inputs(&wf.inputs, &inputs)?;
        // 先行校验并准备会话级 Worktree（避免准备失败时在库里遗留半残 Flow 记录）
        let fallback_hint = extract_flow_hint_text(&inputs, &wf.name);
        let prepared_wt =
            self.prepare_session_worktree(workspace_id, worktree, fallback_hint.as_deref())?;
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let fid = flow_id.unwrap_or_else(|| {
            format!(
                "{}-{}",
                chrono::Utc::now().format("%Y%m%d"),
                &uuid::Uuid::new_v4().simple().to_string()[..4]
            )
        });
        let mut flow = engine
            .create_flow(&fid, workflow_yaml, inputs)
            .map_err(|e| e.to_string())?;
        // 绑定 Flow 实例对应的资产插件快照（优先命名空间匹配，其次直接匹配 plugin_id，最后回退本地市场）
        let (ns_opt, _) = zf_contracts::split_namespaced_id(&flow.workflow_id);
        let mut attached = false;
        for candidate_pid in [ns_opt, Some(flow.workflow_id.as_str())].into_iter().flatten() {
            if let Ok(Some(plugin)) = self.store.get_asset_plugin(candidate_pid) {
                let pdir = PathBuf::from(&plugin.install_dir);
                if pdir.is_dir() && engine.attach_flow_package(&flow.flow_id, &pdir).is_ok() {
                    attached = true;
                    break;
                }
            }
        }
        if !attached {
            if let Ok((_, pkg_dir)) = self.market.ensure_installed_persistent(
                &flow.workflow_id,
                Some(&flow.workflow_version),
                &self.workflows_dir(),
            ) {
                let _ = engine.attach_flow_package(&flow.flow_id, &pkg_dir);
            }
        }
        if let Some(wt) = prepared_wt {
            flow = self.attach_prepared_session_worktree(workspace_id, &flow.flow_id, wt)?;
        }
        self.emit_event("zeroflow://flow-updated", flow.flow_id.clone());
        Ok(flow)
    }

    /// 创建非工作流模式「普通对话」会话：仅落盘 `flows` 行（不实例化节点、不初始化金库空间），
    /// 后续消息由 `chat_with_plain_runtime` 透传所选 Runtime 的开发能力，同时禁用原生提问并接入 `zeroflow-ui` MCP、`zf` PATH 与 `zf-chat` 交互规范。
    pub async fn svc_start_plain_chat(
        &self,
        workspace_id: &str,
        runtime_id: Option<&str>,
        model_id: Option<&str>,
        worktree: Option<SessionWorktreeLaunchOption>,
    ) -> Result<FlowRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        // 显式指定运行时时提前校验可用性，避免创建出无法发起对话的空会话
        if let Some(rt) = runtime_id.map(str::trim).filter(|s| !s.is_empty()) {
            orch.resolve_plain_chat_runtime_config(rt)
                .map_err(|e| e.to_string())?;
        }
        // 先行校验并准备会话级 Worktree（默认 None 等价 Main）
        let prepared_wt = self.prepare_session_worktree(workspace_id, worktree, None)?;
        let flow_id = format!(
            "{}-{}",
            Utc::now().format("%Y%m%d"),
            &uuid::Uuid::new_v4().simple().to_string()[..4]
        );
        let mut inputs = serde_json::Map::new();
        if let Some(rt) = runtime_id.map(str::trim).filter(|s| !s.is_empty()) {
            inputs.insert("runtime_id".into(), serde_json::json!(rt));
        }
        if let Some(m) = model_id.map(str::trim).filter(|s| !s.is_empty()) {
            inputs.insert("model_id".into(), serde_json::json!(m));
        }
        let now = Utc::now().to_rfc3339();
        let flow = FlowRecord {
            flow_id,
            workspace_id: workspace_id.to_string(),
            workflow_id: PLAIN_CHAT_WORKFLOW_ID.to_string(),
            workflow_name: PLAIN_CHAT_WORKFLOW_NAME.to_string(),
            workflow_version: "0.0.1".into(),
            // 普通对话会话始终处于活跃态；是否正在生成由编排会话活跃注册（orchestrator_busy）表达
            status: "running".into(),
            workflow_yaml: PLAIN_CHAT_WORKFLOW_YAML.to_string(),
            inputs_json: serde_json::Value::Object(inputs).to_string(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            created_at: now.clone(),
            updated_at: now,
        };
        engine.store().insert_flow(&flow).map_err(|e| e.to_string())?;
        let mut created = engine
            .store()
            .get_flow(&flow.flow_id)
            .map_err(|e| e.to_string())?;
        if let Some(wt) = prepared_wt {
            created = self.attach_prepared_session_worktree(workspace_id, &created.flow_id, wt)?;
        }
        self.emit_event("zeroflow://flow-updated", created.flow_id.clone());
        Ok(created)
    }

    pub async fn svc_get_flow_detail(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<FlowDetailDto, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let mut flow = engine.store().get_flow(flow_id).map_err(|e| e.to_string())?;
        self.reconcile_flow_worktree_state(&mut flow);
        let nodes = engine.store().list_nodes(flow_id).map_err(|e| e.to_string())?;
        let edges = engine.store().list_edges(flow_id).map_err(|e| e.to_string())?;
        let artifacts = engine
            .store()
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())?;
        let approvals = engine
            .store()
            .list_approvals(flow_id)
            .map_err(|e| e.to_string())?;
        let (readme_md, resume_md) = engine
            .store()
            .render_flow_docs(flow_id)
            .map_err(|e| e.to_string())?;
        let agent_sessions = engine
            .store()
            .list_agent_sessions(flow_id)
            .unwrap_or_default();
        let package_agents = load_flow_package_agents(engine.flow_package_root(flow_id).as_deref());
        let orchestrator_busy = orch.is_orchestrator_running(flow_id);
        let active_nodes = orch.active_node_keys(flow_id);
        Ok(FlowDetailDto {
            flow,
            nodes,
            edges,
            artifacts,
            approvals,
            agent_sessions,
            package_agents,
            readme_md,
            resume_md,
            orchestrator_busy,
            active_nodes,
        })
    }

    pub async fn svc_update_node_agent(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
        agent_id: Option<&str>,
    ) -> Result<NodeRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        if orch.active_node_keys(flow_id).iter().any(|k| k == node_key) {
            return Err(format!(
                "节点 `{node_key}` 正在执行中，请先停止该节点后再更改 Agent"
            ));
        }

        let cleaned_agent = agent_id.map(str::trim).filter(|s| !s.is_empty());
        let pkg_root = engine.flow_package_root(flow_id);
        let (resolved_runtime, resolved_model) =
            resolve_agent_runtime_model(&self.store, &self.builtins_root, pkg_root.as_deref(), cleaned_agent);

        let updated = engine
            .update_node_agent(
                flow_id,
                node_key,
                cleaned_agent,
                resolved_runtime.as_deref(),
                resolved_model.as_deref(),
            )
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(updated)
    }

    pub async fn svc_update_node_overrides(
        &self,
        input: NodeOverrideInput,
    ) -> Result<NodeRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(&input.workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        if orch
            .active_node_keys(&input.flow_id)
            .iter()
            .any(|k| k == &input.node_key)
        {
            return Err(format!(
                "节点 `{}` 正在执行中，请先停止该节点后再修改配置",
                input.node_key
            ));
        }

        let updated = engine
            .update_node_overrides(
                &input.flow_id,
                &input.node_key,
                zf_engine::NodeOverridePatch {
                    agent_id: input.agent_id,
                    runtime_id: input.runtime_id,
                    model_id: input.model_id,
                    reasoning_effort: input.reasoning_effort,
                    prompt_brief: input.prompt_brief,
                    skills: input.skills,
                },
            )
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", input.flow_id);
        Ok(updated)
    }

    pub async fn svc_apply_graph_patch_tx(
        &self,
        workspace_id: &str,
        flow_id: &str,
        patch: zf_contracts::model::GraphPatchTx,
    ) -> Result<zf_contracts::model::GraphPatchOutcome, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;

        // 防止热改图直接操作正在活跃执行的节点
        let active_set: BTreeSet<String> = orch.active_node_keys(flow_id).into_iter().collect();
        let scope = patch
            .scope_node_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let qualify = |raw: &str| -> String {
            let t = raw.trim();
            match scope {
                Some(sc) if !t.starts_with(&format!("{sc}/")) => format!("{sc}/{t}"),
                _ => t.to_string(),
            }
        };
        for op in &patch.ops {
            let check_key = match op {
                zf_contracts::model::GraphPatchOp::SkipNode { node_key, .. }
                | zf_contracts::model::GraphPatchOp::RerunNode { node_key, .. } => {
                    Some(qualify(node_key))
                }
                zf_contracts::model::GraphPatchOp::InsertNode {
                    insert_before: Some(bk),
                    ..
                } => Some(qualify(bk)),
                zf_contracts::model::GraphPatchOp::AddEdge { target_key, .. }
                | zf_contracts::model::GraphPatchOp::RemoveEdge { target_key, .. } => {
                    Some(qualify(target_key))
                }
                _ => None,
            };
            if let Some(k) = check_key {
                if active_set.contains(&k) {
                    return Err(format!(
                        "节点 `{k}` 正在活跃执行中，请先停止该节点后再执行热改图"
                    ));
                }
            }
        }

        let outcome = engine
            .apply_graph_patch_tx(flow_id, patch, "human")
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(outcome)
    }

    pub async fn svc_propose_graph_patch(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
        reason: &str,
        patch: zf_contracts::model::GraphPatchTx,
    ) -> Result<ApprovalRecord, String> {
        let (engine, _orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let apr = engine
            .propose_graph_patch(flow_id, node_key, "human", reason, patch)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(apr)
    }

    // ========================================================================
    // v4.0 M3: 运行介入档位 / 容错自愈 / Watchdog 健康 / Worktree 生命周期 / 度量 / 外部通知
    // ========================================================================

    pub async fn svc_update_flow_resilience(
        &self,
        workspace_id: &str,
        flow_id: &str,
        autonomy_profile: zf_contracts::dsl::AutonomyProfile,
        resilience: zf_contracts::dsl::ResiliencePolicy,
    ) -> Result<FlowRecord, String> {
        let (engine, _orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let updated = engine
            .update_flow_resilience(flow_id, autonomy_profile, resilience)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(updated)
    }

    pub async fn svc_list_watchdog_health(
        &self,
    ) -> Result<Vec<zf_contracts::model::WatchdogHealthItem>, String> {
        let workspaces = self.store.list_workspaces().map_err(|e| e.to_string())?;
        let now = Utc::now();
        let mut out = Vec::new();
        for ws in workspaces {
            let flows = self.svc_list_flows(&ws.id).unwrap_or_default();
            for flow in flows {
                if matches!(flow.status.as_str(), "archived" | "completed" | "cancelled") {
                    continue;
                }
                let autonomy_str = match zf_contracts::dsl::parse_workflow_yaml(&flow.workflow_yaml) {
                    Ok(wf) => match wf.autonomy_profile {
                        zf_contracts::dsl::AutonomyProfile::Strict => "strict",
                        zf_contracts::dsl::AutonomyProfile::Standard => "standard",
                        zf_contracts::dsl::AutonomyProfile::UnattendedOvernight => {
                            "unattended_overnight"
                        }
                    }
                    .to_string(),
                    Err(_) => "standard".to_string(),
                };
                let (_, active_nodes) = self.active_state_if_loaded(&ws.id, &flow.flow_id).await;
                let active_set: BTreeSet<&str> = active_nodes.iter().map(String::as_str).collect();
                let nodes = self.store.list_nodes(&flow.flow_id).unwrap_or_default();
                let sessions = self
                    .store
                    .list_agent_sessions(&flow.flow_id)
                    .unwrap_or_default();
                let mut latest_sess_by_node: BTreeMap<String, zf_store::AgentSessionRecord> =
                    BTreeMap::new();
                for s in sessions {
                    latest_sess_by_node.insert(s.node_key.clone(), s);
                }
                let fallback_rt = latest_sess_by_node
                    .get("_orchestrator")
                    .map(|s| s.runtime_id.clone())
                    .unwrap_or_else(|| "default".to_string());

                for n in nodes {
                    if matches!(n.kind.as_str(), "start" | "end") {
                        continue;
                    }
                    let latest_sess = latest_sess_by_node.get(&n.node_key);
                    let effective_status = resolve_node_effective_status(
                        &n,
                        &active_set,
                        latest_sess.map(|s| s.status.as_str()),
                    );
                    let is_interesting = active_set.contains(n.node_key.as_str())
                        || matches!(
                            effective_status.as_str(),
                            "running"
                                | "expanding"
                                | "verifying"
                                | "waiting_children"
                                | "waiting_for_approval"
                                | "waiting_plan_approval"
                                | "waiting_review"
                                | "stalled"
                                | "awaiting_advance"
                                | "interrupted"
                                | "blocked"
                                | "failed"
                        );
                    if !is_interesting {
                        continue;
                    }
                    let elapsed_secs =
                        compute_watchdog_elapsed_secs(&n, &effective_status, latest_sess, now);
                    let runtime_id = n
                        .runtime_id
                        .clone()
                        .or_else(|| latest_sess.map(|s| s.runtime_id.clone()))
                        .unwrap_or_else(|| fallback_rt.clone());
                    let model_id = n
                        .model_id
                        .clone()
                        .or_else(|| latest_sess.and_then(|s| s.model_id.clone()));
                    out.push(zf_contracts::model::WatchdogHealthItem {
                        workspace_id: ws.id.clone(),
                        workspace_name: ws.name.clone(),
                        flow_id: flow.flow_id.clone(),
                        workflow_name: flow.workflow_name.clone(),
                        node_key: n.node_key,
                        node_title: n.title,
                        runtime_id,
                        model_id,
                        status: effective_status,
                        elapsed_secs,
                        attempts: n.attempts,
                        rework_count: n.rework_count,
                        autonomy_profile: autonomy_str.clone(),
                    });
                }
            }
        }
        out.sort_by_key(|a| std::cmp::Reverse(a.elapsed_secs));
        Ok(out)
    }

    pub fn svc_get_metrics_summary(
        &self,
        flow_id: Option<&str>,
    ) -> Result<zf_contracts::model::FlowMetricsSummary, String> {
        let records = self
            .store
            .list_node_metrics(flow_id, 500)
            .map_err(|e| e.to_string())?;
        let total_runs = records.len();
        let completed_runs = records.iter().filter(|r| r.status == "completed").count();
        let failed_runs = records.iter().filter(|r| r.status == "failed").count();
        let first_pass_runs = records
            .iter()
            .filter(|r| r.status == "completed" && r.retry_count == 0 && r.attempt <= 1)
            .count();
        let first_pass_rate = if total_runs > 0 {
            (first_pass_runs as f64 / total_runs as f64) * 100.0
        } else {
            100.0
        };
        let total_duration_ms: u64 = records.iter().map(|r| r.duration_ms).sum();
        let avg_node_duration_ms = if total_runs > 0 {
            total_duration_ms / total_runs as u64
        } else {
            0
        };
        let total_retries: u32 = records.iter().map(|r| r.retry_count).sum();
        let total_fallbacks = records.iter().filter(|r| r.fallback_used).count();
        let total_input_tokens: u64 = records.iter().map(|r| r.input_tokens).sum();
        let total_output_tokens: u64 = records.iter().map(|r| r.output_tokens).sum();
        let total_estimated_cost_usd: f64 = records.iter().map(|r| r.estimated_cost_usd).sum();

        let total_reworks: u32 = if let Some(fid) = flow_id {
            self.store
                .get_flow(fid)
                .map(|f| f.total_reworks)
                .unwrap_or(0)
        } else {
            self.store
                .list_workspaces()
                .unwrap_or_default()
                .into_iter()
                .flat_map(|w| self.svc_list_flows(&w.id).unwrap_or_default())
                .map(|f| f.total_reworks)
                .sum()
        };

        let mut rt_map: BTreeMap<(String, String), zf_contracts::model::RuntimeMetricBucket> =
            BTreeMap::new();
        let mut node_map: BTreeMap<String, (usize, usize, u64, u32, f64)> = BTreeMap::new();

        for r in &records {
            let model_label = r
                .model_id
                .clone()
                .unwrap_or_else(|| "default".to_string());
            let entry = rt_map
                .entry((r.runtime_id.clone(), model_label.clone()))
                .or_insert(zf_contracts::model::RuntimeMetricBucket {
                    runtime_id: r.runtime_id.clone(),
                    model_id: model_label,
                    runs: 0,
                    failures: 0,
                    total_duration_ms: 0,
                    total_tokens: 0,
                    estimated_cost_usd: 0.0,
                });
            entry.runs += 1;
            if r.status == "failed" {
                entry.failures += 1;
            }
            entry.total_duration_ms += r.duration_ms;
            entry.total_tokens += r.input_tokens + r.output_tokens;
            entry.estimated_cost_usd += r.estimated_cost_usd;

            let n_entry = node_map
                .entry(r.node_key.clone())
                .or_insert((0, 0, 0, 0, 0.0));
            n_entry.0 += 1;
            if r.status == "failed" {
                n_entry.1 += 1;
            }
            n_entry.2 += r.duration_ms;
            n_entry.3 += r.retry_count;
            n_entry.4 += r.estimated_cost_usd;
        }

        let mut by_runtime: Vec<_> = rt_map.into_values().collect();
        by_runtime.sort_by_key(|a| std::cmp::Reverse(a.runs));

        let mut by_node: Vec<_> = node_map
            .into_iter()
            .map(|(node_key, (runs, failures, dur, retries, cost))| {
                zf_contracts::model::NodeMetricBucket {
                    node_key,
                    runs,
                    failures,
                    avg_duration_ms: if runs > 0 { dur / runs as u64 } else { 0 },
                    total_retries: retries,
                    estimated_cost_usd: (cost * 10_000.0).round() / 10_000.0,
                }
            })
            .collect();
        by_node.sort_by_key(|a| std::cmp::Reverse(a.avg_duration_ms));

        Ok(zf_contracts::model::FlowMetricsSummary {
            scope_flow_id: flow_id.map(ToString::to_string),
            total_runs,
            completed_runs,
            failed_runs,
            first_pass_rate: (first_pass_rate * 10.0).round() / 10.0,
            total_duration_ms,
            avg_node_duration_ms,
            total_retries,
            total_fallbacks,
            total_reworks,
            total_input_tokens,
            total_output_tokens,
            total_estimated_cost_usd: (total_estimated_cost_usd * 10_000.0).round() / 10_000.0,
            by_runtime,
            by_node,
            recent: records.into_iter().take(40).collect(),
        })
    }

    /// 轻量读取单个项目目录对应的 Git Worktree 与 `.zeroflow/worktrees/` 路径列表（纯文件系统，零子进程阻塞）。
    fn collect_workspace_worktree_paths(root_path: &str) -> Vec<String> {
        let root = Path::new(root_path);
        if !root.is_dir() {
            return Vec::new();
        }
        let mut seen = BTreeSet::new();
        let mut push_path = |p: PathBuf| {
            let raw = p.to_string_lossy().to_string();
            if !raw.is_empty() && raw != root_path {
                seen.insert(raw);
            }
            if let Ok(canon) = p.canonicalize() {
                let c = canon.to_string_lossy().to_string();
                if !c.is_empty() && c != root_path {
                    seen.insert(c);
                }
            }
        };

        // 1. 解析主仓或 worktree 指向的公共 `.git` 目录，再读取 `.git/worktrees/*/gitdir`
        let dot_git = root.join(".git");
        let git_common_dir: Option<PathBuf> = if dot_git.is_dir() {
            Some(dot_git)
        } else if dot_git.is_file() {
            fs::read_to_string(&dot_git).ok().and_then(|txt| {
                let gitdir_raw = txt
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("gitdir:"))?
                    .trim();
                let gitdir_path = {
                    let p = PathBuf::from(gitdir_raw);
                    if p.is_absolute() {
                        p
                    } else {
                        root.join(p)
                    }
                };
                if let Ok(common_raw) = fs::read_to_string(gitdir_path.join("commondir")) {
                    let trimmed = common_raw.trim();
                    if !trimmed.is_empty() {
                        let cp = PathBuf::from(trimmed);
                        return Some(if cp.is_absolute() {
                            cp
                        } else {
                            gitdir_path.join(cp)
                        });
                    }
                }
                // 兼容缺少 commondir 文件时由 `<common>/worktrees/<name>` 向上两级推导
                gitdir_path.parent().and_then(|p| p.parent()).map(Path::to_path_buf)
            })
        } else {
            None
        };

        if let Some(common_dir) = git_common_dir {
            let wt_meta_dir = common_dir.join("worktrees");
            if let Ok(entries) = fs::read_dir(&wt_meta_dir) {
                for ent in entries.flatten() {
                    let gitdir_file = ent.path().join("gitdir");
                    let Ok(raw) = fs::read_to_string(&gitdir_file) else {
                        continue;
                    };
                    let line = raw.lines().next().unwrap_or("").trim();
                    if line.is_empty() {
                        continue;
                    }
                    let mut target = PathBuf::from(line);
                    if !target.is_absolute() {
                        target = ent.path().join(target);
                    }
                    if target.file_name().and_then(|n| n.to_str()) == Some(".git") {
                        if let Some(parent) = target.parent() {
                            push_path(parent.to_path_buf());
                        }
                    } else {
                        push_path(target);
                    }
                }
            }
        }

        // 2. 扫描 ZeroFlow 项目本地 `.zeroflow/worktrees/*` 目录，覆盖尚未登记或已脱离 git 的工作树路径
        let zf_wt_dir = root.join(".zeroflow").join("worktrees");
        if let Ok(entries) = fs::read_dir(&zf_wt_dir) {
            for ent in entries.flatten() {
                if ent.path().is_dir() {
                    push_path(ent.path());
                }
            }
        }

        seen.into_iter().collect()
    }

    /// 构造供 `zf-usage` 归并 Worktree 项目归属的工作区映射列表。
    fn build_usage_workspace_mappings(&self) -> Vec<zf_usage::WorkspaceMapping> {
        let Ok(workspaces) = self.store.list_workspaces() else {
            return Vec::new();
        };
        workspaces
            .into_iter()
            .map(|ws| {
                let worktree_paths = Self::collect_workspace_worktree_paths(&ws.root_path);
                zf_usage::WorkspaceMapping {
                    project_path: ws.root_path,
                    worktree_paths,
                }
            })
            .collect()
    }

    /// 查询多维算力用量统计汇总（自动归并各工作区 Worktree 至主项目路径）。
    pub fn svc_get_usage_summary(
        &self,
        query: zf_usage::UsageSummaryQuery,
    ) -> Result<zf_usage::UsageSummaryPayload, String> {
        let mappings = self.build_usage_workspace_mappings();
        self.usage
            .summary(&query, &mappings)
            .map_err(|e| e.to_string())
    }

    /// 查询本机 CLI 日志扫描开关、实时进度及各运行时日志源状态。
    pub fn svc_get_usage_status(&self) -> zf_usage::UsageStatusPayload {
        self.usage.status()
    }

    /// 触发本机 CLI 日志增量扫描或强制重建日志索引，完成后向前端广播 `zeroflow://usage-updated`。
    pub async fn svc_trigger_usage_scan(
        &self,
        runtime_id: Option<String>,
        full_rebuild: bool,
    ) -> Result<zf_usage::UsageStatusPayload, String> {
        let (_status, _committed) = self
            .usage
            .scan_now_async(runtime_id, full_rebuild)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://usage-updated", serde_json::json!({}));
        // 扫描完成后重新采集状态快照，确保早退分支下 ScanGuard 已释放、scanning 状态准确
        Ok(self.usage.status())
    }

    /// 持久化用量日志扫描配置并广播刷新事件；若由关闭切换为开启，自动异步发起一次增量扫描。
    pub fn svc_save_usage_settings(
        &self,
        settings: zf_usage::UsageSettings,
    ) -> Result<zf_usage::UsageStatusPayload, String> {
        let prev_enabled = self.usage.status().enabled;
        let next_enabled = settings.scan_local_logs;
        let status = self
            .usage
            .save_settings(settings)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://usage-updated", serde_json::json!({}));
        if !prev_enabled && next_enabled {
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let usage = std::sync::Arc::clone(&self.usage);
                let event_tx = self.event_tx.clone();
                handle.spawn(async move {
                    if let Ok((_, committed)) = usage.scan_now_async(None, false).await {
                        if committed > 0 {
                            let _ = event_tx.send(crate::state::WorkbenchEvent {
                                event: "zeroflow://usage-updated".into(),
                                payload: serde_json::json!({}),
                            });
                        }
                    }
                });
            }
        }
        Ok(status)
    }

    /// 导出当前筛选口径下的用量报表文本（CSV / JSON），与明细视图保持一致的 Worktree 归并口径。
    pub fn svc_export_usage_data(
        &self,
        format: zf_usage::ExportFormat,
        query: zf_usage::UsageSummaryQuery,
    ) -> Result<String, String> {
        let mappings = self.build_usage_workspace_mappings();
        self.usage
            .export(format, &query, &mappings)
            .map_err(|e| e.to_string())
    }

    fn resolve_audit_workspace_id(&self, workspace_id: Option<&str>) -> Option<String> {
        if let Some(ws) = workspace_id.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(ws.to_string());
        }
        self.store
            .list_workspaces()
            .ok()
            .and_then(|list| list.into_iter().next().map(|w| w.id))
    }

    /// 跨 Flow 统一审计聚合包（KPI、Top Incident、分组指标、近期 Incidents 与演化覆写清单）。
    pub async fn svc_get_fleet_audit(
        &self,
        workspace_id: Option<&str>,
        workflow_id: Option<&str>,
        model_id: Option<&str>,
        template_version: Option<&str>,
        category: Option<&str>,
    ) -> Result<FleetAuditBundleDto, String> {
        let overlays = self
            .store
            .list_evolution_overlays(None, None)
            .unwrap_or_default();
        let Some(ws_id) = self.resolve_audit_workspace_id(workspace_id) else {
            return Ok(FleetAuditBundleDto {
                report: zf_engine::observability::FleetAuditReport {
                    flows_count: 0,
                    nodes_total: 0,
                    node_first_pass_rate: 1.0,
                    artifacts_total: 0,
                    artifact_first_pass_rate: 1.0,
                    avg_artifact_versions: 0.0,
                    total_incidents: 0,
                    top_incidents: Vec::new(),
                    by_model: Vec::new(),
                    by_template_version: Vec::new(),
                    active_overlays_count: overlays
                        .iter()
                        .filter(|o| o.status == zf_contracts::model::OverlayStatus::Active)
                        .count(),
                    ineffective_overlays_count: overlays
                        .iter()
                        .filter(|o| o.status == zf_contracts::model::OverlayStatus::Ineffective)
                        .count(),
                },
                recent_incidents: Vec::new(),
                overlays,
            });
        };
        let (engine, _) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        let filter = zf_engine::observability::FleetAuditFilter {
            workspace_id: Some(ws_id.clone()),
            workflow_id: workflow_id.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string),
            model_id: model_id.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string),
            template_version: template_version
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            category: category.map(str::trim).filter(|s| !s.is_empty()).map(ToString::to_string),
        };
        let report = zf_engine::observability::fleet_audit(&engine, &filter)
            .map_err(|e| e.to_string())?;
        let recent_incidents = self
            .store
            .list_incidents(
                Some(&ws_id),
                None,
                filter.workflow_id.as_deref(),
                filter.category.as_deref(),
                Some(100),
            )
            .unwrap_or_default();
        Ok(FleetAuditBundleDto {
            report,
            recent_incidents,
            overlays,
        })
    }

    /// 列出已保存的回归评估用例。
    pub fn svc_list_eval_cases(
        &self,
        workflow_id: Option<&str>,
    ) -> Result<Vec<zf_contracts::model::EvalCaseRecord>, String> {
        let wf = workflow_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        self.store
            .list_eval_cases(wf, false)
            .map_err(|e| e.to_string())
    }

    /// 对指定工作流运行 Eval 回归套件对比（Baseline vs Candidate Overlay）。
    pub async fn svc_run_eval_suite(
        &self,
        workspace_id: Option<&str>,
        workflow_id: Option<&str>,
        candidate_overlay_id: Option<&str>,
    ) -> Result<zf_engine::observability::EvalSuiteReport, String> {
        let ws_id = self
            .resolve_audit_workspace_id(workspace_id)
            .ok_or_else(|| "当前尚无已登记的工作空间，无法运行评测套件".to_string())?;
        let (engine, _) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        let wf = workflow_id.map(str::trim).filter(|s| !s.is_empty());
        let ov = candidate_overlay_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        zf_engine::observability::run_eval_suite(&engine, wf, ov).map_err(|e| e.to_string())
    }

    /// 列出 RSI 改进提案（供桌面端审阅/批准/应用/回滚）。
    pub fn svc_list_rsi_proposals(
        &self,
        flow_id: Option<&str>,
        status: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<zf_contracts::model::RsiProposalRecord>, String> {
        self.store
            .list_rsi_proposals(
                flow_id.map(str::trim).filter(|s| !s.is_empty()),
                status.map(str::trim).filter(|s| !s.is_empty()),
                None,
                limit.unwrap_or(50),
            )
            .map_err(|e| e.to_string())
    }

    /// 以人类身份推进 RSI 提案状态（`approve` / `reject` / `apply` / `rollback`）。
    pub async fn svc_transition_rsi_proposal(
        &self,
        workspace_id: Option<&str>,
        proposal_id: &str,
        action: &str,
        reason: Option<&str>,
    ) -> Result<zf_contracts::model::RsiProposalRecord, String> {
        let prop = self
            .store
            .get_rsi_proposal(proposal_id)
            .map_err(|e| e.to_string())?;
        let flow_ws = self
            .store
            .get_flow(&prop.flow_id)
            .ok()
            .map(|f| f.workspace_id);
        let ws_id = flow_ws
            .or_else(|| self.resolve_audit_workspace_id(workspace_id))
            .ok_or_else(|| "找不到提案所属工作空间".to_string())?;
        let (engine, _) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .transition_rsi_proposal(proposal_id, action, reason, "human")
            .map_err(|e| e.to_string())
    }

    /// 从指定 Incident 一键导出回归 Eval 用例。
    pub async fn svc_export_eval_from_incident(
        &self,
        workspace_id: Option<&str>,
        incident_id: &str,
    ) -> Result<zf_contracts::model::EvalCaseRecord, String> {
        let inc = self
            .store
            .get_incident(incident_id)
            .map_err(|e| e.to_string())?;
        let ws_id = if !inc.workspace_id.trim().is_empty() {
            inc.workspace_id.clone()
        } else {
            self.resolve_audit_workspace_id(workspace_id)
                .ok_or_else(|| "找不到 Incident 所属工作空间".to_string())?
        };
        let (engine, _) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        zf_engine::observability::export_eval_from_incident(&engine, incident_id)
            .map_err(|e| e.to_string())
    }

    /// 对指定工作流执行零 Token 离线确定性重放。
    pub async fn svc_replay_flow(
        &self,
        workspace_id: Option<&str>,
        flow_id: &str,
    ) -> Result<zf_engine::observability::FlowReplayReport, String> {
        let flow = self
            .store
            .get_flow(flow_id)
            .map_err(|e| e.to_string())?;
        let ws_id = if !flow.workspace_id.trim().is_empty() {
            flow.workspace_id.clone()
        } else {
            self.resolve_audit_workspace_id(workspace_id)
                .ok_or_else(|| "找不到工作流所属工作空间".to_string())?
        };
        let (engine, _) = self
            .get_workspace_services(&ws_id)
            .await
            .map_err(|e| e.to_string())?;
        zf_engine::observability::replay_flow(&engine, flow_id).map_err(|e| e.to_string())
    }

    /// 读取指定工作空间 `.zeroflow/project.yaml` 中的 L2 验证槽位映射。
    pub fn svc_get_project_harness_config(
        &self,
        workspace_id: &str,
    ) -> Result<std::collections::BTreeMap<String, String>, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("工作空间 `{workspace_id}` 不存在"))?;
        let cfg = zf_engine::load_project_harness_config(Path::new(&ws.root_path))?;
        Ok(cfg
            .checks
            .into_iter()
            .map(|(k, v)| (k, v.command().to_string()))
            .collect())
    }

    /// 保存指定工作空间 `.zeroflow/project.yaml` 中的 L2 验证槽位映射（保留既有详写槽位的超时/工作目录等元信息）。
    pub fn svc_save_project_harness_config(
        &self,
        workspace_id: &str,
        checks: std::collections::BTreeMap<String, String>,
    ) -> Result<std::collections::BTreeMap<String, String>, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("工作空间 `{workspace_id}` 不存在"))?;
        let ws_root = Path::new(&ws.root_path);
        let cfg_path = ws_root.join(".zeroflow").join("project.yaml");
        let existing = zf_engine::load_project_harness_config(ws_root).unwrap_or_default();

        let mut next_checks = std::collections::BTreeMap::new();
        for (raw_k, raw_cmd) in checks {
            let k = raw_k.trim().to_string();
            let cmd = raw_cmd.trim().to_string();
            if k.is_empty() || cmd.is_empty() {
                continue;
            }
            let slot = match existing.checks.get(&k) {
                Some(zf_contracts::verifier::ProjectCheckSlot::Detailed {
                    timeout_secs,
                    cwd,
                    expect_exit_code,
                    description,
                    ..
                }) => zf_contracts::verifier::ProjectCheckSlot::Detailed {
                    command: cmd,
                    timeout_secs: *timeout_secs,
                    cwd: cwd.clone(),
                    expect_exit_code: *expect_exit_code,
                    description: description.clone(),
                },
                _ => zf_contracts::verifier::ProjectCheckSlot::Command(cmd),
            };
            next_checks.insert(k, slot);
        }

        if next_checks.is_empty() && !cfg_path.is_file() {
            return Ok(std::collections::BTreeMap::new());
        }
        let next_cfg = zf_contracts::verifier::ProjectHarnessConfig {
            checks: next_checks,
        };
        if let Some(parent) = cfg_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建 .zeroflow 目录失败: {e}"))?;
        }
        let yaml_text = zf_contracts::yaml::to_yaml_string(&next_cfg)
            .map_err(|e| format!("序列化 .zeroflow/project.yaml 失败: {e}"))?;
        fs::write(&cfg_path, yaml_text.as_bytes())
            .map_err(|e| format!("写入 .zeroflow/project.yaml 失败: {e}"))?;

        Ok(next_cfg
            .checks
            .into_iter()
            .map(|(k, v)| (k, v.command().to_string()))
            .collect())
    }

    fn build_prompt_template_item(
        &self,
        tpl: zf_contracts::prompts::PromptTemplate,
    ) -> PromptTemplateItemDto {
        let rel = tpl.rel_path();
        let builtin_content = tpl.builtin_source().to_string();
        let evo_path = self.data_dir.join("evolution").join("prompts").join(rel);
        let user_path = self.data_dir.join("prompts").join(rel);
        let evo_raw = std::fs::read_to_string(&evo_path).ok();
        let user_raw = std::fs::read_to_string(&user_path).ok();
        let has_evolution_override = evo_raw.is_some();
        let has_user_override = user_raw.is_some();
        let (source, active_content) = if let Some(raw) = evo_raw {
            ("evolution_overlay".to_string(), raw)
        } else if let Some(raw) = user_raw {
            ("user_override".to_string(), raw)
        } else {
            ("builtin".to_string(), builtin_content.clone())
        };
        let template_version = blake3::hash(active_content.as_bytes()).to_hex()[..12].to_string();
        PromptTemplateItemDto {
            key: format!("{tpl:?}"),
            rel_path: rel.to_string(),
            source,
            template_version,
            active_content,
            builtin_content,
            has_user_override,
            has_evolution_override,
        }
    }

    fn find_prompt_template_by_rel(
        rel_path: &str,
    ) -> Result<zf_contracts::prompts::PromptTemplate, String> {
        let clean = rel_path.trim().replace('\\', "/");
        zf_contracts::prompts::PromptTemplate::ALL
            .into_iter()
            .find(|t| t.rel_path() == clean)
            .ok_or_else(|| format!("未知内置系统提示词模板 `{rel_path}`"))
    }

    /// 列出全部 15 个内置 `.md.j2` 系统提示词模板及覆写状态。
    pub fn svc_list_prompt_templates(&self) -> Result<Vec<PromptTemplateItemDto>, String> {
        Ok(zf_contracts::prompts::PromptTemplate::ALL
            .into_iter()
            .map(|t| self.build_prompt_template_item(t))
            .collect())
    }

    /// 校验并保存用户级系统提示词模板覆写（`$ZEROFLOW_HOME/prompts/<rel_path>`）。
    pub fn svc_save_prompt_template_override(
        &self,
        rel_path: &str,
        content: &str,
    ) -> Result<PromptTemplateItemDto, String> {
        let tpl = Self::find_prompt_template_by_rel(rel_path)?;
        zf_contracts::prompts::validate_prompt_template_syntax(tpl.rel_path(), content)
            .map_err(|e| e.to_string())?;
        let dest = self.data_dir.join("prompts").join(tpl.rel_path());
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&dest, content.as_bytes()).map_err(|e| e.to_string())?;
        Ok(self.build_prompt_template_item(tpl))
    }

    /// 删除用户级系统提示词模板覆写，回退至内置或演化覆写版本。
    pub fn svc_reset_prompt_template_override(
        &self,
        rel_path: &str,
    ) -> Result<PromptTemplateItemDto, String> {
        let tpl = Self::find_prompt_template_by_rel(rel_path)?;
        let dest = self.data_dir.join("prompts").join(tpl.rel_path());
        if dest.is_file() {
            std::fs::remove_file(&dest).map_err(|e| e.to_string())?;
        }
        Ok(self.build_prompt_template_item(tpl))
    }

    /// 加载当前实际生效的 Worktree 集中托管根目录。
    fn load_effective_worktree_root(&self) -> Result<PathBuf, String> {
        let settings = crate::worktree::load_worktree_global_settings(&self.store, &self.data_dir)?;
        Ok(PathBuf::from(settings.effective_root_dir))
    }

    /// 构造指定项目下全部活跃 Worktree 绑定会话映射、基准分支记录与持久化状态表。
    fn build_bound_sessions_for_workspace(
        &self,
        workspace_id: &str,
    ) -> (
        HashMap<String, Vec<WorktreeBoundSession>>,
        HashMap<String, String>,
        HashMap<String, WorktreeState>,
    ) {
        let mut sessions_by_path: HashMap<String, Vec<WorktreeBoundSession>> = HashMap::new();
        let mut base_by_path: HashMap<String, String> = HashMap::new();
        let mut state_by_path: HashMap<String, WorktreeState> = HashMap::new();

        let Ok(flows) = self.store.list_flows_by_workspace(workspace_id) else {
            return (sessions_by_path, base_by_path, state_by_path);
        };
        for flow in flows {
            let Some(raw_wt) = flow
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let parsed_state = flow
                .worktree_state
                .as_deref()
                .and_then(WorktreeState::parse_lossy);
            if matches!(parsed_state, Some(WorktreeState::Removed)) {
                continue;
            }
            let key = crate::worktree::normalize_worktree_path_key(Path::new(raw_wt));
            if let Some(base) = flow
                .worktree_base
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                base_by_path
                    .entry(key.clone())
                    .or_insert_with(|| base.to_string());
            }
            if let Some(st) = parsed_state {
                state_by_path.entry(key.clone()).or_insert(st);
            }
            sessions_by_path
                .entry(key)
                .or_default()
                .push(flow_to_bound_session(&flow));
        }
        (sessions_by_path, base_by_path, state_by_path)
    }

    /// 按 Worktree 路径反查绑定的活跃会话列表、已记录分支名与基准分支名。
    fn build_bound_sessions_for_path(
        &self,
        worktree_path: &str,
    ) -> (Vec<WorktreeBoundSession>, Option<String>, Option<String>) {
        let Ok(flows) = self.store.list_flows_by_worktree_path(worktree_path) else {
            return (Vec::new(), None, None);
        };
        let mut sessions = Vec::new();
        let mut recorded_branch = None;
        let mut recorded_base = None;
        for flow in flows {
            let parsed_state = flow
                .worktree_state
                .as_deref()
                .and_then(WorktreeState::parse_lossy);
            if recorded_branch.is_none() {
                recorded_branch = flow
                    .worktree_branch
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            if recorded_base.is_none() {
                recorded_base = flow
                    .worktree_base
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
            }
            if matches!(parsed_state, Some(WorktreeState::Removed)) {
                continue;
            }
            sessions.push(flow_to_bound_session(&flow));
        }
        (sessions, recorded_branch, recorded_base)
    }

    /// 校验并在磁盘上准备会话启动请求的 Worktree（`Main` 返回 `Ok(None)`）。
    fn prepare_session_worktree(
        &self,
        workspace_id: &str,
        worktree: Option<SessionWorktreeLaunchOption>,
        fallback_hint: Option<&str>,
    ) -> Result<Option<PreparedSessionWorktree>, String> {
        let Some(opt) = worktree else {
            return Ok(None);
        };
        match opt.mode {
            SessionWorktreeLaunchMode::Main => Ok(None),
            SessionWorktreeLaunchMode::New => {
                let ws = self
                    .store
                    .get_workspace(workspace_id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
                let effective_root = self.load_effective_worktree_root()?;
                let hint_text = opt
                    .hint_text
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| {
                        fallback_hint
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                    });
                let spec = WorktreeCreateSpec {
                    base_ref: opt.base_ref,
                    branch_name: opt.branch_name,
                    hint_text,
                    run_setup: Some(true),
                };
                let artifacts = crate::worktree::create_worktree_on_disk(
                    crate::worktree::CreateWorktreeParams {
                        workspace_id: &ws.id,
                        workspace_name: &ws.name,
                        repo_root: Path::new(&ws.root_path),
                        effective_root: &effective_root,
                        config: &ws.worktree_config,
                        spec: &spec,
                    },
                )?;
                let initial_state = if artifacts.setup_command.is_some() {
                    WorktreeState::Preparing
                } else {
                    WorktreeState::Ready
                };
                Ok(Some(PreparedSessionWorktree {
                    path: artifacts.worktree.path,
                    branch: artifacts.worktree.branch,
                    base: artifacts.worktree.base_branch,
                    initial_state,
                    setup_command: artifacts.setup_command,
                    setup_timeout_secs: artifacts.setup_timeout_secs,
                }))
            }
            SessionWorktreeLaunchMode::Existing => {
                let raw_existing = opt
                    .existing_path
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| "请选择要复用的已有 Worktree 路径".to_string())?;
                let ws = self
                    .store
                    .get_workspace(workspace_id)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
                let effective_root = self.load_effective_worktree_root()?;
                let repo_wts = crate::worktree::list_repo_worktrees(
                    crate::worktree::ListRepoWorktreesOptions {
                        workspace_id: &ws.id,
                        workspace_name: &ws.name,
                        repo_root: Path::new(&ws.root_path),
                        effective_root: &effective_root,
                        default_base_branch: ws.worktree_config.default_base_branch.as_deref(),
                        include_external: true,
                        bound_sessions_by_path: HashMap::new(),
                        recorded_base_by_path: HashMap::new(),
                        setup_state_by_path: HashMap::new(),
                    },
                )?;
                let target_path = Path::new(raw_existing);
                let matched = repo_wts
                    .into_iter()
                    .find(|w| crate::worktree::worktree_paths_equal(Path::new(&w.path), target_path))
                    .ok_or_else(|| format!("路径 `{raw_existing}` 不是该项目有效的关联 Worktree"))?;
                if matched.is_main {
                    return Err("不能将项目主目录作为已有 Worktree 复用，请直接选择「主目录」模式".into());
                }
                if !Path::new(&matched.path).is_dir() {
                    return Err(format!("目标 Worktree 目录不存在：`{}`", matched.path));
                }
                let initial_state = self
                    .worktree_setup
                    .get_worktree_state_override(Path::new(&matched.path))
                    .unwrap_or(WorktreeState::Ready);
                Ok(Some(PreparedSessionWorktree {
                    path: matched.path,
                    branch: matched.branch,
                    base: matched.base_branch,
                    initial_state,
                    setup_command: None,
                    setup_timeout_secs: ws.worktree_config.setup_timeout_secs.max(1),
                }))
            }
        }
    }

    /// 将准备好的 Worktree 绑定落库到会话，若存在 Setup 命令则在落库后立即启动后台执行并广播更新。
    fn attach_prepared_session_worktree(
        &self,
        workspace_id: &str,
        flow_id: &str,
        prepared: PreparedSessionWorktree,
    ) -> Result<FlowRecord, String> {
        self.store
            .update_flow_worktree(
                flow_id,
                Some(&prepared.path),
                Some(&prepared.branch),
                Some(&prepared.base),
                Some(prepared.initial_state.as_str()),
            )
            .map_err(|e| e.to_string())?;
        let updated = self
            .store
            .get_flow(flow_id)
            .map_err(|e| e.to_string())?;
        if let Some(cmd) = prepared.setup_command {
            self.spawn_worktree_setup_for_path(
                workspace_id,
                PathBuf::from(&prepared.path),
                cmd,
                prepared.setup_timeout_secs,
            );
        }
        self.emit_event(
            crate::worktree::EVENT_WORKTREE_UPDATED,
            serde_json::json!({
                "workspace_id": workspace_id,
                "worktree_path": prepared.path,
            }),
        );
        Ok(updated)
    }

    /// 启动后台 Worktree Setup 任务：实时推送日志事件，终态自动更新所有绑定该路径的活跃会话并广播更新。
    fn spawn_worktree_setup_for_path(
        &self,
        workspace_id: &str,
        wt_dir: PathBuf,
        command: String,
        timeout_secs: u64,
    ) -> WorktreeSetupState {
        let store = self.store.clone();
        let event_tx = self.event_tx.clone();
        let ws_id = workspace_id.to_string();
        self.worktree_setup
            .spawn_setup(wt_dir, command, timeout_secs, move |st| {
                crate::worktree::broadcast_setup_state(&event_tx, &st);
                let terminal_state = match st.state {
                    WorktreeSetupStatus::Ready => Some(WorktreeState::Ready),
                    WorktreeSetupStatus::SetupFailed => Some(WorktreeState::SetupFailed),
                    _ => None,
                };
                if let Some(wt_state) = terminal_state {
                    if let Ok(flows) = store.list_flows_by_worktree_path(&st.worktree_path) {
                        for flow in flows {
                            if matches!(
                                flow.worktree_state
                                    .as_deref()
                                    .and_then(WorktreeState::parse_lossy),
                                Some(WorktreeState::Removed) | Some(WorktreeState::Missing)
                            ) {
                                continue;
                            }
                            let _ = store.update_flow_worktree(
                                &flow.flow_id,
                                flow.worktree_path.as_deref(),
                                flow.worktree_branch.as_deref(),
                                flow.worktree_base.as_deref(),
                                Some(wt_state.as_str()),
                            );
                            let _ = event_tx.send(crate::state::WorkbenchEvent {
                                event: "zeroflow://flow-updated".into(),
                                payload: serde_json::Value::String(flow.flow_id),
                            });
                        }
                    }
                    let _ = event_tx.send(crate::state::WorkbenchEvent {
                        event: crate::worktree::EVENT_WORKTREE_UPDATED.into(),
                        payload: serde_json::json!({
                            "workspace_id": ws_id,
                            "worktree_path": st.worktree_path,
                            "state": wt_state.as_str(),
                        }),
                    });
                }
            })
    }

    /// 跨项目或按单项目列出全部 Worktree，自动补齐项目名、绑定会话摘要与 Setup 实时状态。
    pub fn svc_list_all_worktrees(
        &self,
        workspace_id: Option<&str>,
        include_external: bool,
    ) -> Result<Vec<WorktreeInfo>, String> {
        let effective_root = self.load_effective_worktree_root()?;
        let live_setup_states = self.worktree_setup.snapshot_worktree_states();

        let requested_ws = workspace_id.map(str::trim).filter(|s| !s.is_empty());
        let workspaces = if let Some(ws_id) = requested_ws {
            let ws = self
                .store
                .get_workspace(ws_id)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("未找到项目 `{ws_id}`"))?;
            vec![ws]
        } else {
            self.store.list_workspaces().map_err(|e| e.to_string())?
        };

        let mut all = Vec::new();
        for ws in workspaces {
            let (bound_sessions_by_path, recorded_base_by_path, mut setup_state_by_path) =
                self.build_bound_sessions_for_workspace(&ws.id);
            for (k, st) in &live_setup_states {
                setup_state_by_path.insert(k.clone(), *st);
            }
            let list_res = crate::worktree::list_repo_worktrees(
                crate::worktree::ListRepoWorktreesOptions {
                    workspace_id: &ws.id,
                    workspace_name: &ws.name,
                    repo_root: Path::new(&ws.root_path),
                    effective_root: &effective_root,
                    default_base_branch: ws.worktree_config.default_base_branch.as_deref(),
                    include_external,
                    bound_sessions_by_path,
                    recorded_base_by_path,
                    setup_state_by_path,
                },
            );
            match list_res {
                Ok(mut items) => all.append(&mut items),
                Err(err) if requested_ws.is_some() => return Err(err),
                Err(_) => continue,
            }
        }
        Ok(all)
    }

    pub fn svc_list_workspace_worktrees(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<WorktreeInfo>, String> {
        self.svc_list_all_worktrees(Some(workspace_id), true)
    }

    /// 列出项目的当前检出分支、本地分支、远端分支与默认基线快照。
    pub fn svc_list_workspace_branches(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceBranchSnapshot, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        crate::worktree::list_workspace_branches(
            Path::new(&ws.root_path),
            ws.worktree_config.default_base_branch.as_deref(),
        )
    }

    /// 在项目主目录切换或新建本地分支。
    pub fn svc_switch_workspace_branch(
        &self,
        workspace_id: &str,
        branch: &str,
        create_new: bool,
    ) -> Result<SwitchWorkspaceBranchResultDto, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let actual =
            crate::worktree::switch_workspace_branch(Path::new(&ws.root_path), branch, create_new)?;
        self.emit_event(
            crate::worktree::EVENT_WORKTREE_UPDATED,
            serde_json::json!({
                "workspace_id": workspace_id,
                "branch": actual,
            }),
        );
        Ok(SwitchWorkspaceBranchResultDto { branch: actual })
    }

    /// 在指定项目下新建独立 Worktree（自动执行共享大目录、附加文件拷贝与可选后台 Setup）。
    pub fn svc_create_worktree(
        &self,
        workspace_id: &str,
        spec: WorktreeCreateSpec,
    ) -> Result<WorktreeCreateResult, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let effective_root = self.load_effective_worktree_root()?;
        let artifacts = crate::worktree::create_worktree_on_disk(
            crate::worktree::CreateWorktreeParams {
                workspace_id: &ws.id,
                workspace_name: &ws.name,
                repo_root: Path::new(&ws.root_path),
                effective_root: &effective_root,
                config: &ws.worktree_config,
                spec: &spec,
            },
        )?;
        let setup_started = if let Some(cmd) = artifacts.setup_command {
            self.spawn_worktree_setup_for_path(
                workspace_id,
                PathBuf::from(&artifacts.worktree.path),
                cmd,
                artifacts.setup_timeout_secs,
            );
            true
        } else {
            false
        };
        self.emit_event(
            crate::worktree::EVENT_WORKTREE_UPDATED,
            serde_json::json!({
                "workspace_id": workspace_id,
                "worktree_path": artifacts.worktree.path,
            }),
        );
        Ok(WorktreeCreateResult {
            worktree: artifacts.worktree,
            copied_files: artifacts.copied_files,
            shared_dirs: artifacts.shared_dirs,
            warnings: artifacts.warnings,
            setup_started,
        })
    }

    /// 删除前全面体检指定 Worktree（包含绑定会话与指向该目录的活跃内置终端计数）。
    pub async fn svc_inspect_worktree(
        &self,
        workspace_id: &str,
        worktree_path: &str,
    ) -> Result<WorktreeInspection, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let effective_root = self.load_effective_worktree_root()?;
        let (bound_sessions, recorded_branch, recorded_base) =
            self.build_bound_sessions_for_path(worktree_path);
        let base_hint = recorded_base
            .as_deref()
            .or(ws.worktree_config.default_base_branch.as_deref());
        let open_terminals_count = self
            .count_terminals_for_worktree(Path::new(worktree_path))
            .await;
        crate::worktree::inspect_worktree_on_disk(
            &ws.id,
            Path::new(&ws.root_path),
            &effective_root,
            worktree_path,
            recorded_branch.as_deref(),
            base_hint,
            bound_sessions,
            open_terminals_count,
        )
    }

    /// 安全删除指定 Worktree：
    /// 依次取消进行中 Setup、关闭指向该目录的内置终端、执行带保护 ref 的磁盘与分支移除、
    /// 将所有绑定该路径的会话标记为 `worktree_state = "removed"` 并广播更新事件。
    pub async fn svc_remove_worktree_safe(
        &self,
        workspace_id: &str,
        worktree_path: &str,
        branch_action: WorktreeBranchAction,
        force_remove_dir: bool,
    ) -> Result<WorktreeRemoveResult, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let wt_path = Path::new(worktree_path.trim());
        if crate::worktree::worktree_paths_equal(wt_path, Path::new(&ws.root_path)) {
            return Err("严禁删除主仓库根目录 Worktree".into());
        }
        let effective_root = self.load_effective_worktree_root()?;
        // 1. 取消进行中 Setup，避免子进程锁住目录
        self.worktree_setup.remove_state(wt_path);
        // 2. 自动关闭工作目录落在该 Worktree（含子目录）下的内置终端
        let closed_terminals = self.close_terminals_for_worktree(wt_path).await;
        let (_, recorded_branch, recorded_base) = self.build_bound_sessions_for_path(worktree_path);
        let base_hint = recorded_base
            .as_deref()
            .or(ws.worktree_config.default_base_branch.as_deref());
        // 3. 执行磁盘移除与分支处理（含强删未合并分支前的保护 ref 写入）
        let result = crate::worktree::remove_worktree_on_disk(
            &ws.id,
            Path::new(&ws.root_path),
            &effective_root,
            worktree_path,
            recorded_branch.as_deref(),
            base_hint,
            branch_action,
            force_remove_dir,
            closed_terminals,
        )?;
        // 4. 将所有绑定该路径的会话标记为 removed（保留会话历史）并广播更新
        if let Ok(bound_flows) = self.store.list_flows_by_worktree_path(worktree_path) {
            for flow in bound_flows {
                let _ = self.store.update_flow_worktree(
                    &flow.flow_id,
                    flow.worktree_path.as_deref(),
                    flow.worktree_branch.as_deref(),
                    flow.worktree_base.as_deref(),
                    Some(WorktreeState::Removed.as_str()),
                );
                self.emit_event("zeroflow://flow-updated", flow.flow_id);
            }
        }
        self.emit_event(
            crate::worktree::EVENT_WORKTREE_UPDATED,
            serde_json::json!({
                "workspace_id": workspace_id,
                "worktree_path": crate::worktree::normalize_worktree_path_key(wt_path),
                "removed": true,
            }),
        );
        Ok(result)
    }

    /// 批量安全移除多条 Worktree，汇总成功数、失败项、被保护保留的分支与强删恢复引用清单。
    pub async fn svc_batch_remove_worktrees(
        &self,
        items: Vec<BatchWorktreeRemoveItem>,
    ) -> Result<BatchWorktreeRemoveResult, String> {
        let mut summary = BatchWorktreeRemoveResult::default();
        for item in items {
            let branch_name = self
                .svc_inspect_worktree(&item.workspace_id, &item.worktree_path)
                .await
                .map(|i| i.branch)
                .unwrap_or_default();
            match self
                .svc_remove_worktree_safe(
                    &item.workspace_id,
                    &item.worktree_path,
                    item.branch_action,
                    item.force_remove_dir,
                )
                .await
            {
                Ok(res) => {
                    summary.succeeded += 1;
                    if res.branch_preserved && !branch_name.is_empty() {
                        summary.preserved_branches.push(PreservedBranchItem {
                            workspace_id: item.workspace_id.clone(),
                            branch: branch_name.clone(),
                            worktree_path: item.worktree_path.clone(),
                        });
                    }
                    if let (Some(saved_ref), Some(recover_command)) =
                        (res.saved_ref, res.recover_command)
                    {
                        summary.saved_refs.push(SavedBranchRefItem {
                            branch: branch_name,
                            saved_ref,
                            recover_command,
                        });
                    }
                }
                Err(error) => {
                    summary.failed.push(BatchWorktreeRemoveFailure {
                        workspace_id: item.workspace_id,
                        worktree_path: item.worktree_path,
                        error,
                    });
                }
            }
        }
        Ok(summary)
    }

    /// 外部误删会话 Worktree 后的恢复处理：
    /// - `Recreate`：基于项目最新默认基线新建 Worktree 并重新绑定该会话；
    /// - `FallbackMain`：清空会话的 Worktree 绑定，回落主目录继续运行。
    pub async fn svc_recreate_session_worktree(
        &self,
        workspace_id: &str,
        flow_id: &str,
        mode: WorktreeRecreateMode,
    ) -> Result<FlowRecord, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let flow = self.store.get_flow(flow_id).map_err(|e| e.to_string())?;
        if flow.workspace_id != ws.id {
            return Err(format!("会话 `{flow_id}` 不属于项目 `{workspace_id}`"));
        }

        match mode {
            WorktreeRecreateMode::FallbackMain => {
                self.store
                    .update_flow_worktree(flow_id, None, None, None, None)
                    .map_err(|e| e.to_string())?;
                let updated = self.store.get_flow(flow_id).map_err(|e| e.to_string())?;
                self.emit_event("zeroflow://flow-updated", flow_id.to_string());
                self.emit_event(
                    crate::worktree::EVENT_WORKTREE_UPDATED,
                    serde_json::json!({
                        "workspace_id": workspace_id,
                        "flow_id": flow_id,
                    }),
                );
                Ok(updated)
            }
            WorktreeRecreateMode::Recreate => {
                // 先执行 prune，清理外部删除目录后残留的 git worktree 元数据登记
                let _ = hidden_command("git")
                    .arg("-C")
                    .arg(&ws.root_path)
                    .args(["worktree", "prune"])
                    .output();
                let effective_root = self.load_effective_worktree_root()?;
                let hint_text = flow
                    .session_title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        flow.worktree_branch
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .or_else(|| {
                        let name = flow.workflow_name.trim();
                        (!name.is_empty()).then_some(name)
                    })
                    .unwrap_or(&flow.flow_id)
                    .to_string();
                let spec = WorktreeCreateSpec {
                    base_ref: None,
                    branch_name: None,
                    hint_text: Some(hint_text),
                    run_setup: Some(true),
                };
                let artifacts = crate::worktree::create_worktree_on_disk(
                    crate::worktree::CreateWorktreeParams {
                        workspace_id: &ws.id,
                        workspace_name: &ws.name,
                        repo_root: Path::new(&ws.root_path),
                        effective_root: &effective_root,
                        config: &ws.worktree_config,
                        spec: &spec,
                    },
                )?;
                let initial_state = if artifacts.setup_command.is_some() {
                    WorktreeState::Preparing
                } else {
                    WorktreeState::Ready
                };
                let updated = self.attach_prepared_session_worktree(
                    workspace_id,
                    flow_id,
                    PreparedSessionWorktree {
                        path: artifacts.worktree.path,
                        branch: artifacts.worktree.branch,
                        base: artifacts.worktree.base_branch,
                        initial_state,
                        setup_command: artifacts.setup_command,
                        setup_timeout_secs: artifacts.setup_timeout_secs,
                    },
                )?;
                self.emit_event("zeroflow://flow-updated", flow_id.to_string());
                Ok(updated)
            }
        }
    }

    /// 重新执行指定 Worktree 的项目 Setup 初始化命令，并将关联活跃会话切回 `preparing`。
    pub fn svc_retry_worktree_setup(
        &self,
        workspace_id: &str,
        worktree_path: &str,
    ) -> Result<WorktreeSetupState, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let wt_dir = PathBuf::from(worktree_path.trim());
        if !wt_dir.is_dir() {
            return Err(format!("Worktree 目录不存在，无法重试 Setup：`{}`", wt_dir.display()));
        }
        let cmd = ws
            .worktree_config
            .setup_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "当前项目未配置 Worktree Setup 初始化命令".to_string())?
            .to_string();

        if let Ok(flows) = self.store.list_flows_by_worktree_path(worktree_path) {
            for flow in flows {
                if matches!(
                    flow.worktree_state
                        .as_deref()
                        .and_then(WorktreeState::parse_lossy),
                    Some(WorktreeState::Removed) | Some(WorktreeState::Missing)
                ) {
                    continue;
                }
                let _ = self.store.update_flow_worktree(
                    &flow.flow_id,
                    flow.worktree_path.as_deref(),
                    flow.worktree_branch.as_deref(),
                    flow.worktree_base.as_deref(),
                    Some(WorktreeState::Preparing.as_str()),
                );
                self.emit_event("zeroflow://flow-updated", flow.flow_id);
            }
        }

        let state = self.spawn_worktree_setup_for_path(
            workspace_id,
            wt_dir,
            cmd,
            ws.worktree_config.setup_timeout_secs.max(1),
        );
        Ok(state)
    }

    /// 读取指定 Worktree 的后台 Setup 状态与尾部日志（64 KiB 环形尾部缓冲）。
    pub fn svc_get_worktree_setup_log(
        &self,
        worktree_path: &str,
    ) -> Result<WorktreeSetupState, String> {
        Ok(self.worktree_setup.get_state_by_str(worktree_path))
    }

    /// 读取项目级 Worktree 配置。
    pub fn svc_get_workspace_worktree_config(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceWorktreeConfig, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        Ok(ws.worktree_config)
    }

    /// 校验并持久化项目级 Worktree 配置。
    pub fn svc_save_workspace_worktree_config(
        &self,
        workspace_id: &str,
        mut config: WorkspaceWorktreeConfig,
    ) -> Result<WorkspaceWorktreeConfig, String> {
        config.default_base_branch = config
            .default_base_branch
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let tpl = config.branch_template.trim();
        config.branch_template = if tpl.is_empty() {
            "zf/{slug}".to_string()
        } else {
            tpl.to_string()
        };

        let mut clean_shared = Vec::new();
        let mut seen_shared = BTreeSet::new();
        for raw in config.shared_directories {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.contains('*') || trimmed.contains('?') {
                return Err(format!("共享大目录 `{trimmed}` 不支持通配符，请填写明确相对目录路径"));
            }
            let _ = crate::worktree::validate_safe_relative_path(trimmed)?;
            if seen_shared.insert(trimmed.to_string()) {
                clean_shared.push(trimmed.to_string());
            }
        }
        config.shared_directories = clean_shared;

        let mut clean_copy = Vec::new();
        let mut seen_copy = BTreeSet::new();
        for raw in config.copy_paths {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let _ = crate::worktree::validate_safe_relative_path(trimmed)?;
            if seen_copy.insert(trimmed.to_string()) {
                clean_copy.push(trimmed.to_string());
            }
        }
        config.copy_paths = clean_copy;

        config.setup_command = config
            .setup_command
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        config.setup_timeout_secs = if config.setup_timeout_secs == 0 {
            300
        } else {
            config.setup_timeout_secs.clamp(10, 3600)
        };

        self.store
            .update_workspace_worktree_config(workspace_id, &config)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://workspace-updated", workspace_id.to_string());
        Ok(config)
    }

    /// 读取全局 Worktree 设置（含当前实际生效根目录 `effective_root_dir`）。
    pub fn svc_get_worktree_global_settings(&self) -> Result<WorktreeGlobalSettings, String> {
        crate::worktree::load_worktree_global_settings(&self.store, &self.data_dir)
    }

    /// 保存全局 Worktree 设置并广播列表刷新事件。
    pub fn svc_save_worktree_global_settings(
        &self,
        settings: WorktreeGlobalSettings,
    ) -> Result<WorktreeGlobalSettings, String> {
        let saved =
            crate::worktree::save_worktree_global_settings(&self.store, &self.data_dir, settings)?;
        self.emit_event(
            crate::worktree::EVENT_WORKTREE_UPDATED,
            serde_json::json!({ "global_settings_updated": true }),
        );
        Ok(saved)
    }

    /// 使用本机系统文件管理器打开指定路径（仅本地桌面端调用）。
    pub fn svc_open_path_in_file_manager(&self, path: &str) -> Result<(), String> {
        let trimmed = path.trim();
        if trimmed.is_empty() {
            return Err("路径不能为空".into());
        }
        let expanded = expand_tilde(trimmed);
        crate::worktree::open_path_in_file_manager(&expanded)
    }

    pub fn svc_merge_worktree(
        &self,
        workspace_id: &str,
        worktree_path: &str,
        target_branch: &str,
    ) -> Result<zf_contracts::model::WorktreeMergeOutcome, String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let worktrees = self.svc_list_workspace_worktrees(workspace_id)?;
        let wt = worktrees
            .into_iter()
            .find(|w| {
                crate::worktree::worktree_paths_equal(Path::new(&w.path), Path::new(worktree_path))
            })
            .ok_or_else(|| format!("未找到目标 Worktree: `{worktree_path}`"))?;
        if wt.is_main {
            return Err("主工作区不支持合并到自身".into());
        }
        if wt.branch.is_empty() || wt.branch == "(detached)" {
            return Err("当前 Worktree 处于 detached HEAD，无法直接合并".into());
        }

        // 若有未提交改动（不含 .zeroflow），先自动生成快照提交
        if wt.dirty_files_count > 0 {
            let _ = hidden_command("git")
                .arg("-C")
                .arg(&wt.path)
                .args(["add", "-A", "--", ".", ":!.zeroflow"])
                .output();
            let _ = hidden_command("git")
                .arg("-C")
                .arg(&wt.path)
                .args([
                    "-c",
                    "user.name=ZeroFlow",
                    "-c",
                    "user.email=zeroflow@local",
                    "commit",
                    "--no-gpg-sign",
                    "-m",
                    &format!("zeroflow snapshot before merge ({})", wt.branch),
                ])
                .output();
        }

        let target = target_branch.trim();
        let checkout = hidden_command("git")
            .arg("-C")
            .arg(&ws.root_path)
            .args(["checkout", target])
            .output()
            .map_err(|e| format!("git checkout 失败: {e}"))?;
        if !checkout.status.success() {
            return Err(format!(
                "切换目标分支 `{target}` 失败: {}",
                String::from_utf8_lossy(&checkout.stderr).trim()
            ));
        }

        let merge = hidden_command("git")
            .arg("-C")
            .arg(&ws.root_path)
            .args([
                "-c",
                "user.name=ZeroFlow",
                "-c",
                "user.email=zeroflow@local",
                "merge",
                "--no-ff",
                "--no-gpg-sign",
                "-m",
                &format!("Merge ZeroFlow worktree branch {}", wt.branch),
                &wt.branch,
            ])
            .output()
            .map_err(|e| format!("git merge 失败: {e}"))?;

        if !merge.status.success() {
            let diff_unmerged = hidden_command("git")
                .arg("-C")
                .arg(&ws.root_path)
                .args(["diff", "--name-only", "--diff-filter=U"])
                .output()
                .ok();
            let conflict_files: Vec<String> = diff_unmerged
                .map(|o| {
                    String::from_utf8_lossy(&o.stdout)
                        .lines()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let _ = hidden_command("git")
                .arg("-C")
                .arg(&ws.root_path)
                .args(["merge", "--abort"])
                .output();
            return Ok(zf_contracts::model::WorktreeMergeOutcome {
                merged: false,
                target_branch: target.to_string(),
                source_branch: wt.branch,
                conflict_files,
                message: format!(
                    "检测到合并冲突并已安全回滚现场：{}",
                    String::from_utf8_lossy(&merge.stderr).trim()
                ),
            });
        }

        self.emit_event(
            crate::worktree::EVENT_WORKTREE_UPDATED,
            serde_json::json!({
                "workspace_id": workspace_id,
                "worktree_path": wt.path,
                "merged": true,
            }),
        );
        Ok(zf_contracts::model::WorktreeMergeOutcome {
            merged: true,
            target_branch: target.to_string(),
            source_branch: wt.branch.clone(),
            conflict_files: Vec::new(),
            message: format!("已将 `{}` 成功合并至 `{target}`", wt.branch),
        })
    }

    pub fn svc_remove_worktree(
        &self,
        workspace_id: &str,
        worktree_path: &str,
        force: bool,
    ) -> Result<(), String> {
        let ws = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到项目 `{workspace_id}`"))?;
        let worktrees = self.svc_list_workspace_worktrees(workspace_id)?;
        let wt = worktrees
            .into_iter()
            .find(|w| {
                crate::worktree::worktree_paths_equal(Path::new(&w.path), Path::new(worktree_path))
            })
            .ok_or_else(|| format!("未找到 Worktree: `{worktree_path}`"))?;
        if wt.is_main {
            return Err("严禁删除主仓库根目录 Worktree".into());
        }
        self.worktree_setup.remove_state(Path::new(&wt.path));
        let mut cmd = hidden_command("git");
        cmd.arg("-C").arg(&ws.root_path).args(["worktree", "remove"]);
        if force {
            cmd.arg("--force");
        }
        cmd.arg(&wt.path);
        let out = cmd
            .output()
            .map_err(|e| format!("执行 git worktree remove 失败: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "清理 Worktree 失败（可勾选强制清理）：{}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let _ = hidden_command("git")
            .arg("-C")
            .arg(&ws.root_path)
            .args(["worktree", "prune"])
            .output();
        if let Ok(bound_flows) = self.store.list_flows_by_worktree_path(&wt.path) {
            for flow in bound_flows {
                let _ = self.store.update_flow_worktree(
                    &flow.flow_id,
                    flow.worktree_path.as_deref(),
                    flow.worktree_branch.as_deref(),
                    flow.worktree_base.as_deref(),
                    Some(WorktreeState::Removed.as_str()),
                );
                self.emit_event("zeroflow://flow-updated", flow.flow_id);
            }
        }
        self.emit_event(
            crate::worktree::EVENT_WORKTREE_UPDATED,
            serde_json::json!({
                "workspace_id": workspace_id,
                "worktree_path": wt.path,
                "removed": true,
            }),
        );
        Ok(())
    }

    pub fn svc_list_notification_channels(
        &self,
    ) -> Result<Vec<zf_contracts::model::NotificationChannelRecord>, String> {
        self.store
            .list_notification_channels()
            .map_err(|e| e.to_string())
    }

    pub fn svc_save_notification_channel(
        &self,
        input: NotificationChannelInput,
    ) -> Result<zf_contracts::model::NotificationChannelRecord, String> {
        let name = input.name.trim().to_string();
        if name.is_empty() {
            return Err("IM 告警规则名称不能为空".into());
        }
        let account_id = input.channel_account_id.trim().to_string();
        if account_id.is_empty() {
            return Err("请选择要绑定的全局 IM 账号".into());
        }
        let target_id = input.target_id.trim().to_string();
        if target_id.is_empty() {
            return Err("请填写推送目标会话 ID（如群聊 oc_... 或用户 ou_...）".into());
        }
        // 允许直接复用已被 Bot 绑定的全局 IM 账号，只要账号存在于全局配置即可
        if self
            .store
            .get_channel_account(&account_id)
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Err(format!(
                "未找到全局 IM 账号 `{account_id}`，请先在「设置 → IM 通道」中创建"
            ));
        }
        let now = Utc::now().to_rfc3339();
        let existing = self.store.list_notification_channels().unwrap_or_default();
        let id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("ch-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
        let created_at = existing
            .into_iter()
            .find(|c| c.id == id)
            .map(|c| c.created_at)
            .unwrap_or_else(|| now.clone());

        let rec = zf_contracts::model::NotificationChannelRecord {
            id,
            name,
            kind: zf_contracts::model::NotificationChannelKind::ImChannel,
            channel_account_id: account_id,
            target_id,
            target_label: input
                .target_label
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            webhook_url: String::new(),
            secret: None,
            enabled: input.enabled,
            events: dedup_vec(input.events),
            created_at,
            updated_at: now,
        };
        self.store
            .upsert_notification_channel(&rec)
            .map_err(|e| e.to_string())?;
        Ok(rec)
    }

    pub fn svc_delete_notification_channel(&self, id: &str) -> Result<(), String> {
        self.store
            .delete_notification_channel(id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_test_notification_channel(
        &self,
        id: &str,
    ) -> Result<zf_contracts::model::NotificationTestResult, String> {
        let ch = self
            .store
            .list_notification_channels()
            .map_err(|e| e.to_string())?
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| format!("未找到 IM 告警通知规则 `{id}`"))?;
        let alert = crate::notifier::ExternalAlertPayload {
            event_type: "test_ping".into(),
            flow_id: "zeroflow-self-check".into(),
            workspace_name: "ZeroFlow Control Tower".into(),
            title: "ZeroFlow IM 告警通道连通性测试".into(),
            summary: format!("规则「{}」已连通，长时工作流阻塞/失败告警将直接推送至此（不经过 AI）。", ch.name),
        };
        Ok(crate::notifier::send_im_channel_alert(&self.channels, &ch, &alert).await)
    }

    pub async fn svc_list_all_flows_overview(&self) -> Result<Vec<FlowOverviewDto>, String> {
        let workspaces = self.store.list_workspaces().map_err(|e| e.to_string())?;
        let all_approvals = self.svc_list_approvals(None)?;
        let mut pending_by_flow: BTreeMap<String, usize> = BTreeMap::new();
        for apr in all_approvals {
            if matches!(apr.status, zf_contracts::model::ApprovalStatus::Pending) {
                *pending_by_flow.entry(apr.flow_id).or_insert(0) += 1;
            }
        }

        let mut out = Vec::new();
        for ws in workspaces {
            let flows = self.svc_list_flows(&ws.id).unwrap_or_default();
            for flow in flows {
                let nodes = self.store.list_nodes(&flow.flow_id).unwrap_or_default();
                let sessions = self
                    .store
                    .list_agent_sessions(&flow.flow_id)
                    .unwrap_or_default();
                let mut latest_sess_status_by_node: BTreeMap<String, String> = BTreeMap::new();
                for s in sessions {
                    latest_sess_status_by_node.insert(s.node_key, s.status);
                }
                let (orchestrator_busy, active_nodes) =
                    self.active_state_if_loaded(&ws.id, &flow.flow_id).await;
                let active_set: BTreeSet<&str> = active_nodes.iter().map(String::as_str).collect();

                let mut total_nodes = 0usize;
                let mut completed_nodes = 0usize;
                let mut running_nodes = 0usize;
                let mut failed_nodes = 0usize;
                let mut interrupted_nodes = 0usize;
                let mut waiting_nodes = 0usize;
                let mut dynamic_nodes = 0usize;

                let mut children_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
                let mut effective_status_by_node: BTreeMap<String, String> = BTreeMap::new();
                for n in &nodes {
                    if n.kind == "start" || n.kind == "end" {
                        continue;
                    }
                    total_nodes += 1;
                    if n.is_dynamic {
                        dynamic_nodes += 1;
                    }
                    let eff_status = resolve_node_effective_status(
                        n,
                        &active_set,
                        latest_sess_status_by_node.get(&n.node_key).map(String::as_str),
                    );
                    if eff_status == "completed" {
                        completed_nodes += 1;
                    } else if matches!(eff_status.as_str(), "running" | "expanding" | "verifying") {
                        running_nodes += 1;
                    } else if eff_status == "failed" {
                        failed_nodes += 1;
                    } else if matches!(eff_status.as_str(), "interrupted" | "blocked" | "stalled") {
                        interrupted_nodes += 1;
                    } else if matches!(
                        eff_status.as_str(),
                        "waiting_approval"
                            | "waiting_for_approval"
                            | "waiting_review"
                            | "waiting_plan_approval"
                    ) {
                        waiting_nodes += 1;
                    }
                    effective_status_by_node.insert(n.node_key.clone(), eff_status);

                    if let Some(ref pk) = n.parent_node_key {
                        let entry = children_counts.entry(pk.clone()).or_insert((0, 0));
                        entry.0 += 1;
                        if n.status == "completed" {
                            entry.1 += 1;
                        }
                    }
                }

                let stages: Vec<FlowStageOverviewDto> = nodes
                    .iter()
                    .filter(|n| n.parent_node_key.is_none() && n.kind != "start" && n.kind != "end")
                    .map(|n| {
                        let (child_total, child_done) = children_counts
                            .get(&n.node_key)
                            .copied()
                            .unwrap_or((0, 0));
                        let eff_status = effective_status_by_node
                            .get(&n.node_key)
                            .cloned()
                            .unwrap_or_else(|| n.status.clone());
                        FlowStageOverviewDto {
                            node_key: n.node_key.clone(),
                            title: n.title.clone(),
                            kind: n.kind.clone(),
                            is_dynamic: n.is_dynamic,
                            status: eff_status,
                            child_total,
                            child_done,
                        }
                    })
                    .collect();

                let pending_approvals = pending_by_flow
                    .get(&flow.flow_id)
                    .copied()
                    .unwrap_or(0);

                out.push(FlowOverviewDto {
                    workspace_id: ws.id.clone(),
                    workspace_name: ws.name.clone(),
                    workspace_root_path: ws.root_path.clone(),
                    flow,
                    total_nodes,
                    completed_nodes,
                    running_nodes,
                    failed_nodes,
                    interrupted_nodes,
                    waiting_nodes,
                    dynamic_nodes,
                    pending_approvals,
                    orchestrator_busy,
                    active_nodes,
                    stages,
                });
            }
        }

        out.sort_by(|a, b| b.flow.updated_at.cmp(&a.flow.updated_at));
        Ok(out)
    }

    pub async fn svc_dispatch_node(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
    ) -> Result<NodeRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .dispatch_node(flow_id, node_key)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_expand_dynamic_node(
        &self,
        workspace_id: &str,
        flow_id: &str,
        container_key: &str,
    ) -> Result<NodeRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let node = engine
            .expand_dynamic_node(flow_id, container_key)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(node)
    }

    pub async fn svc_execute_node_with_runtime(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
    ) -> Result<ExecuteOutcomeDto, String> {
        self.svc_execute_node_with_options(
            workspace_id,
            flow_id,
            node_key,
            brief,
            runtime_override,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn svc_execute_node_with_options(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
        brief: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<ExecuteOutcomeDto, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let res = orch
            .execute_node_with_options_streaming(
                flow_id,
                node_key,
                brief,
                runtime_override,
                model_override,
                effort_override,
                Some(cb),
            )
            .await;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        let out = res.map_err(|e| e.to_string())?;
        Ok(ExecuteOutcomeDto {
            session_id: out.session_id,
            final_summary: out.final_summary,
        })
    }

    pub async fn svc_trigger_rework(
        &self,
        workspace_id: &str,
        flow_id: &str,
        target_node_key: &str,
        reason: &str,
    ) -> Result<NodeRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let max_rw = engine
            .store()
            .get_flow(flow_id)
            .ok()
            .and_then(|f| zf_contracts::dsl::parse_workflow_yaml(&f.workflow_yaml).ok())
            .map(|wf| zf_engine::resolve_rework_policy_for_target(&wf, None, target_node_key).0)
            .unwrap_or(5);
        let node = engine
            .trigger_rework(flow_id, target_node_key, reason, max_rw)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(node)
    }

    pub async fn svc_recover_flow(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<RecoveryDto, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let plan = engine.recover_flow(flow_id).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(RecoveryDto {
            flow_id: plan.flow_id,
            interrupted_nodes: plan.interrupted_nodes,
            pending_approvals: plan.pending_approvals,
        })
    }

    pub async fn svc_archive_flow(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<FlowRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        orch.release_flow_worktrees(flow_id);
        let flow = engine.archive_flow(flow_id).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(flow)
    }

    pub async fn svc_unarchive_flow(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<FlowRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let flow = engine.unarchive_flow(flow_id).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(flow)
    }

    pub async fn svc_delete_flow(&self, workspace_id: &str, flow_id: &str) -> Result<(), String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine.delete_flow(flow_id).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(())
    }

    pub async fn svc_chat_orchestrator(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
    ) -> Result<TranscriptItemRecord, String> {
        self.svc_chat_orchestrator_opts(workspace_id, flow_id, message, None, None, None)
            .await
    }

    pub async fn svc_chat_orchestrator_opts(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<TranscriptItemRecord, String> {
        self.svc_chat_orchestrator_with_attachments(
            workspace_id,
            flow_id,
            message,
            &[],
            runtime_override,
            model_override,
            effort_override,
        )
        .await
    }

    /// 判断文本是否以 ZeroFlow 斜杠指令开头（排除 `/tmp/...` 之类绝对路径）。
    fn looks_like_slash_command(text: &str) -> bool {
        let trimmed = text.trim();
        if !trimmed.starts_with('/') {
            return false;
        }
        let token = trimmed.split_whitespace().next().unwrap_or("");
        token.len() > 1 && !token[1..].contains(['/', '\\'])
    }

    /// 为尚无标题的会话在首条有效用户消息到来时安排标题总结。
    ///
    /// 同步写入确定性回退标题以便侧栏立即展示，再异步调用当前编排 Runtime
    /// 基于工作流带入信息与首条消息生成更精炼的总结标题并覆盖。
    fn schedule_session_title_summary(
        &self,
        engine: &zf_engine::WorkflowEngine,
        orch: &zf_orchestrator::OrchestratorService,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
        runtime_override: Option<&str>,
        model_override: Option<&str>,
    ) {
        let trimmed = message.trim();
        if Self::looks_like_slash_command(trimmed) {
            return;
        }
        let attachment_names: Vec<String> = attachments
            .iter()
            .map(|a| a.name.trim().to_string())
            .filter(|name| !name.is_empty())
            .collect();
        let effective_message = if !trimmed.is_empty() {
            if attachment_names.is_empty() {
                trimmed.to_string()
            } else {
                format!("{trimmed}\n[附件] {}", attachment_names.join("、"))
            }
        } else if !attachment_names.is_empty() {
            format!("上传附件：{}", attachment_names.join("、"))
        } else {
            return;
        };

        let store = engine.store();
        let _guard = match self.title_schedule_lock.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let Ok(flow) = store.get_flow(flow_id) else {
            return;
        };
        if flow
            .session_title
            .as_deref()
            .map(str::trim)
            .is_some_and(|t| !t.is_empty())
        {
            return;
        }
        // 仅在用户发出首条有效消息（忽略 / 指令与仅系统消息）时触发一次
        let has_prior_human_message = store
            .list_transcript_items(flow_id, Some("orchestrator"), None)
            .unwrap_or_default()
            .into_iter()
            .any(|item| {
                if item.role != "human" {
                    return false;
                }
                let content = item.content.trim();
                if Self::looks_like_slash_command(content) {
                    return false;
                }
                !content.is_empty() || item.metadata_json.contains("\"attachments\"")
            });
        if has_prior_human_message {
            return;
        }

        // 先落盘确定性回退标题，保证侧栏立即展示；随后由 Runtime 总结结果覆盖
        let fallback = zf_orchestrator::session_title::derive_fallback_session_title(
            &flow.inputs_json,
            &effective_message,
            &flow.workflow_name,
        );
        if !fallback.trim().is_empty() {
            let _ = store.update_flow_session_title(flow_id, Some(&fallback));
            self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        }
        drop(_guard);

        let orch = orch.clone();
        let store = self.store.clone();
        let event_tx = self.event_tx.clone();
        let flow_id_owned = flow_id.to_string();
        let runtime_override = runtime_override.map(ToString::to_string);
        let model_override = model_override.map(ToString::to_string);
        tokio::spawn(async move {
            let result = orch
                .summarize_session_title(
                    &flow_id_owned,
                    &effective_message,
                    runtime_override.as_deref(),
                    model_override.as_deref(),
                )
                .await;
            if let Ok(Some(title)) = result {
                if store
                    .update_flow_session_title(&flow_id_owned, Some(&title))
                    .is_ok()
                {
                    let _ = event_tx.send(crate::state::WorkbenchEvent {
                        event: "zeroflow://flow-updated".into(),
                        payload: serde_json::Value::String(flow_id_owned),
                    });
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn svc_chat_orchestrator_with_attachments(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
    ) -> Result<TranscriptItemRecord, String> {
        self.svc_chat_orchestrator_with_handoff(
            workspace_id,
            flow_id,
            message,
            attachments,
            runtime_override,
            model_override,
            effort_override,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn svc_chat_orchestrator_with_handoff(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
        runtime_override: Option<&str>,
        model_override: Option<&str>,
        effort_override: Option<&str>,
        handoff_mode: Option<&str>,
    ) -> Result<TranscriptItemRecord, String> {
        let strategy = zf_orchestrator::HandoffStrategy::parse_opt(handoff_mode);
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        // 非工作流模式「普通对话」：不编排工作流，禁用原生提问并接入 `zeroflow-ui` MCP、`zf` PATH 与 `zf-chat` 交互规范
        let is_plain_chat = engine
            .store()
            .get_flow(flow_id)
            .map(|f| zf_contracts::dsl::is_plain_chat_workflow_id(&f.workflow_id))
            .unwrap_or(false);
        // 首条消息的会话标题总结（后台单次轻量调用，不写入对话时间线）与工作流会话共用
        self.schedule_session_title_summary(
            &engine,
            &orch,
            flow_id,
            message,
            attachments,
            runtime_override,
            model_override,
        );
        if is_plain_chat {
            let cb = self.make_delta_callback();
            let res = orch
                .chat_with_plain_runtime_with_strategy(
                    flow_id,
                    message,
                    attachments,
                    runtime_override,
                    model_override,
                    effort_override,
                    strategy,
                    Some(cb),
                )
                .await
                .map_err(|e| e.to_string());
            self.emit_event("zeroflow://flow-updated", flow_id.to_string());
            self.emit_event("zeroflow://approval-updated", flow_id.to_string());
            return res;
        }
        let cb = self.make_delta_callback();
        let res = orch
            .chat_with_orchestrator_with_strategy(
                flow_id,
                message,
                attachments,
                runtime_override,
                model_override,
                effort_override,
                strategy,
                Some(cb),
            )
            .await
            .map_err(|e| e.to_string());
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        res
    }

    pub async fn svc_interrupt_orchestrator(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<Vec<String>, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let interrupted = orch
            .interrupt_flow(flow_id)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(interrupted)
    }

    pub async fn svc_revert_orchestrator_turn(
        &self,
        workspace_id: &str,
        flow_id: &str,
        transcript_item_id: i64,
    ) -> Result<usize, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let deleted = orch
            .revert_orchestrator_turn(flow_id, transcript_item_id)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(deleted)
    }

    pub async fn svc_clear_orchestrator_session(
        &self,
        workspace_id: &str,
        flow_id: &str,
    ) -> Result<TranscriptItemRecord, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let rec = orch
            .clear_orchestrator_session(flow_id)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(rec)
    }

    /// 从指定编排消息轮次创建独立分支会话：复制截至该消息的编排对话记录与关联附件文件，返回新工作流。
    pub async fn svc_fork_orchestrator_turn(
        &self,
        workspace_id: &str,
        flow_id: &str,
        transcript_item_id: i64,
    ) -> Result<FlowRecord, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let store = engine.store();
        let source_flow = store.get_flow(flow_id).map_err(|e| e.to_string())?;
        let target = store
            .get_transcript_item(transcript_item_id)
            .map_err(|e| e.to_string())?;
        if target.flow_id != flow_id || target.channel != "orchestrator" {
            return Err(format!(
                "目标对话记录 `{transcript_item_id}` 不属于工作流 `{flow_id}` 的编排会话"
            ));
        }

        let source_items: Vec<TranscriptItemRecord> = store
            .list_transcript_items(flow_id, Some("orchestrator"), None)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|t| t.id <= transcript_item_id)
            .collect();

        let mut forked_inputs: serde_json::Value =
            serde_json::from_str(&source_flow.inputs_json).unwrap_or_else(|_| serde_json::json!({}));
        if !forked_inputs.is_object() {
            forked_inputs = serde_json::json!({});
        }
        if let Some(obj) = forked_inputs.as_object_mut() {
            obj.insert("forked_from_flow_id".into(), serde_json::json!(flow_id));
            obj.insert(
                "forked_from_turn_id".into(),
                serde_json::json!(transcript_item_id),
            );
            let mut labeled = false;
            for key in ["user_request", "requirement", "bug_report"] {
                if let Some(existing) = obj.get(key).and_then(|v| v.as_str()).map(str::trim) {
                    if !existing.is_empty() {
                        let next_title = if existing.ends_with("(分支)") {
                            existing.to_string()
                        } else {
                            format!("{existing} (分支)")
                        };
                        obj.insert(key.into(), serde_json::json!(next_title));
                        labeled = true;
                        break;
                    }
                }
            }
            if !labeled {
                obj.insert(
                    "user_request".into(),
                    serde_json::json!(format!("{} (分支)", source_flow.workflow_name)),
                );
            }
        }

        let new_flow_id = format!(
            "{}-br-{}",
            Utc::now().format("%Y%m%d"),
            &uuid::Uuid::new_v4().simple().to_string()[..4]
        );
        let created = engine
            .create_flow(&new_flow_id, &source_flow.workflow_yaml, forked_inputs)
            .map_err(|e| e.to_string())?;
        if let Ok((_, pkg_dir)) = self.market.ensure_installed_persistent(
            &created.workflow_id,
            Some(&created.workflow_version),
            &self.workflows_dir(),
        ) {
            let _ = engine.attach_flow_package(&created.flow_id, &pkg_dir);
        }
        if !source_items.is_empty() {
            let _ = engine.begin_flow(&created.flow_id);
        }

        let vault = engine.vault();
        for item in &source_items {
            let meta_val: serde_json::Value = serde_json::from_str(&item.metadata_json)
                .unwrap_or_else(|_| serde_json::json!({}));
            if let Some(atts) = meta_val.get("attachments").and_then(|v| v.as_array()) {
                for att in atts {
                    if let Some(rel) = att.get("relative_path").and_then(|v| v.as_str()) {
                        let norm_rel = rel.trim().replace('\\', "/");
                        if norm_rel.starts_with("attachments/")
                            && !norm_rel.contains("..")
                            && !norm_rel.starts_with('/')
                        {
                            let src_truth = vault.truth_flow_dir(flow_id).join(&norm_rel);
                            let src_mirror = vault.flow_dir(flow_id).join(&norm_rel);
                            let bytes = if src_truth.is_file() {
                                fs::read(&src_truth).ok()
                            } else if src_mirror.is_file() {
                                fs::read(&src_mirror).ok()
                            } else {
                                None
                            };
                            if let Some(b) = bytes {
                                let _ = vault.write_managed_file(&created.flow_id, &norm_rel, &b);
                            }
                        }
                    }
                }
            }
            store
                .append_transcript_item(&NewTranscriptItem {
                    flow_id: &created.flow_id,
                    channel: &item.channel,
                    node_key: item.node_key.as_deref(),
                    attempt: item.attempt,
                    role: &item.role,
                    runtime_id: item.runtime_id.as_deref(),
                    model_id: item.model_id.as_deref(),
                    content: &item.content,
                    metadata: meta_val,
                })
                .map_err(|e| e.to_string())?;
        }

        let _ = vault.refresh_flow_docs(&created.flow_id);
        let refreshed = store
            .get_flow(&created.flow_id)
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", created.flow_id.clone());
        Ok(refreshed)
    }

    pub async fn svc_send_orchestrator_followup(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
    ) -> Result<bool, String> {
        self.svc_send_orchestrator_followup_with_attachments(workspace_id, flow_id, message, &[])
            .await
    }

    pub async fn svc_send_orchestrator_followup_with_attachments(
        &self,
        workspace_id: &str,
        flow_id: &str,
        message: &str,
        attachments: &[ChatAttachmentInput],
    ) -> Result<bool, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let delivered = orch
            .send_orchestrator_followup_with_attachments(flow_id, message, attachments)
            .await
            .map_err(|e| e.to_string())?;
        if delivered {
            self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        }
        Ok(delivered)
    }

    pub async fn svc_get_chat_attachment(
        &self,
        workspace_id: &str,
        flow_id: &str,
        relative_path: &str,
    ) -> Result<ChatAttachmentPreviewDto, String> {
        let norm_rel = relative_path.trim().replace('\\', "/");
        if !norm_rel.starts_with("attachments/")
            || norm_rel.contains("..")
            || norm_rel.starts_with('/')
            || norm_rel.contains(':')
        {
            return Err("非法附件相对路径".into());
        }
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let vault = engine.vault();
        let truth_full = vault.truth_flow_dir(flow_id).join(&norm_rel);
        let mirror_full = vault.flow_dir(flow_id).join(&norm_rel);
        let bytes = if truth_full.is_file() {
            fs::read(&truth_full).map_err(|e| format!("读取附件失败: {e}"))?
        } else if mirror_full.is_file() {
            fs::read(&mirror_full).map_err(|e| format!("读取附件失败: {e}"))?
        } else {
            return Err(format!("附件 `{norm_rel}` 不存在或已被清理"));
        };

        let mime = infer_mime_from_path(&norm_rel, "");
        let size_bytes = bytes.len() as u64;
        let file_name = Path::new(&norm_rel)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&norm_rel)
            .to_string();

        const MAX_CHAT_IMAGE_PREVIEW_BYTES: usize = 15 * 1024 * 1024;
        let (encoding, content, truncated) =
            if (mime.starts_with("image/") || mime == "application/pdf")
                && bytes.len() <= MAX_CHAT_IMAGE_PREVIEW_BYTES
            {
                ("base64".to_string(), encode_base64(&bytes), false)
            } else if is_text_like_mime(&mime)
                || (bytes.len() <= MAX_TEXT_PREVIEW_BYTES
                    && !bytes.contains(&0)
                    && std::str::from_utf8(&bytes).is_ok())
            {
                let trunc = bytes.len() > MAX_TEXT_PREVIEW_BYTES;
                let slice = if trunc {
                    &bytes[..MAX_TEXT_PREVIEW_BYTES]
                } else {
                    &bytes[..]
                };
                (
                    "utf8".to_string(),
                    String::from_utf8_lossy(slice).into_owned(),
                    trunc,
                )
            } else {
                ("unsupported".to_string(), String::new(), false)
            };

        Ok(ChatAttachmentPreviewDto {
            name: file_name,
            relative_path: norm_rel,
            mime,
            size_bytes,
            encoding,
            content,
            truncated,
        })
    }

    pub fn svc_list_agent_sessions(
        &self,
        flow_id: &str,
    ) -> Result<Vec<AgentSessionRecord>, String> {
        self.store
            .list_agent_sessions(flow_id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_interrupt_node(
        &self,
        workspace_id: &str,
        flow_id: &str,
        node_key: &str,
    ) -> Result<NodeRecord, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let updated = orch
            .interrupt_node(flow_id, node_key)
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        self.emit_event("zeroflow://approval-updated", flow_id.to_string());
        Ok(updated)
    }

    pub async fn svc_send_agent_message(
        &self,
        workspace_id: &str,
        flow_id: &str,
        to_session: &str,
        message: &str,
    ) -> Result<serde_json::Value, String> {
        let (_, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let cb = self.make_delta_callback();
        let out = orch
            .send_agent_message(
                flow_id,
                None,
                "human",
                to_session,
                message,
                None,
                Vec::new(),
                serde_json::json!({ "from_ui": true }),
                Some(cb),
            )
            .await
            .map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", flow_id.to_string());
        Ok(serde_json::to_value(out).unwrap_or_default())
    }

    pub fn svc_list_transcripts(
        &self,
        flow_id: &str,
        channel: Option<&str>,
        node_key: Option<&str>,
    ) -> Result<Vec<TranscriptItemRecord>, String> {
        self.store
            .list_transcript_items(flow_id, channel, node_key)
            .map_err(|e| e.to_string())
    }

    pub fn svc_list_artifacts(&self, flow_id: &str) -> Result<Vec<ArtifactVersionRecord>, String> {
        self.store
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_get_artifact_diff(
        &self,
        workspace_id: &str,
        flow_id: &str,
        artifact_key: &str,
        from_version: Option<u32>,
        to_version: Option<u32>,
    ) -> Result<String, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .vault()
            .diff_artifact(flow_id, artifact_key, from_version, to_version)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_get_artifact_content(
        &self,
        workspace_id: &str,
        flow_id: &str,
        artifact_key: &str,
        version: Option<u32>,
    ) -> Result<String, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let versions: Vec<_> = self
            .store
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|a| a.artifact_key == artifact_key)
            .collect();
        let rec = match version {
            Some(v) => versions.into_iter().find(|a| a.version == v),
            None => versions.into_iter().max_by_key(|a| a.version),
        }
        .ok_or_else(|| format!("交付件 `{artifact_key}` 不存在"))?;
        engine
            .vault()
            .read_version_payload(flow_id, &rec)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_get_artifact_preview(
        &self,
        workspace_id: &str,
        flow_id: &str,
        artifact_key: &str,
        version: Option<u32>,
    ) -> Result<ArtifactPreviewDto, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let versions: Vec<_> = self
            .store
            .list_artifact_versions(flow_id)
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|a| a.artifact_key == artifact_key)
            .collect();
        let rec = match version {
            Some(v) => versions.into_iter().find(|a| a.version == v),
            None => versions.into_iter().max_by_key(|a| a.version),
        }
        .ok_or_else(|| format!("交付件 `{artifact_key}` 不存在"))?;

        let bytes = engine
            .vault()
            .read_version_bytes(flow_id, &rec)
            .map_err(|e| e.to_string())?;
        let mime = infer_mime_from_path(&rec.relative_path, &rec.mime);
        let artifact_type = match rec.artifact_type {
            zf_contracts::model::ArtifactType::Markdown => "markdown",
            zf_contracts::model::ArtifactType::Code => "code",
            zf_contracts::model::ArtifactType::Data => "data",
            zf_contracts::model::ArtifactType::Binary => "binary",
        }
        .to_string();

        let (encoding, content, truncated) = match rec.artifact_type {
            zf_contracts::model::ArtifactType::Markdown
            | zf_contracts::model::ArtifactType::Code
            | zf_contracts::model::ArtifactType::Data => {
                let trunc = bytes.len() > MAX_TEXT_PREVIEW_BYTES;
                let slice = if trunc {
                    &bytes[..MAX_TEXT_PREVIEW_BYTES]
                } else {
                    &bytes[..]
                };
                (
                    "utf8".to_string(),
                    String::from_utf8_lossy(slice).into_owned(),
                    trunc,
                )
            }
            zf_contracts::model::ArtifactType::Binary => {
                if (mime.starts_with("image/") || mime == "application/pdf")
                    && bytes.len() <= MAX_BINARY_PREVIEW_BYTES
                {
                    ("base64".to_string(), encode_base64(&bytes), false)
                } else if is_text_like_mime(&mime) {
                    let trunc = bytes.len() > MAX_TEXT_PREVIEW_BYTES;
                    let slice = if trunc {
                        &bytes[..MAX_TEXT_PREVIEW_BYTES]
                    } else {
                        &bytes[..]
                    };
                    (
                        "utf8".to_string(),
                        String::from_utf8_lossy(slice).into_owned(),
                        trunc,
                    )
                } else if bytes.len() <= MAX_UTF8_SNIFF_BYTES
                    && !bytes.contains(&0)
                    && std::str::from_utf8(&bytes).is_ok()
                {
                    (
                        "utf8".to_string(),
                        String::from_utf8_lossy(&bytes).into_owned(),
                        false,
                    )
                } else {
                    ("unsupported".to_string(), String::new(), false)
                }
            }
        };

        Ok(ArtifactPreviewDto {
            artifact_key: rec.artifact_key,
            version: rec.version,
            artifact_type,
            relative_path: rec.relative_path,
            mime,
            size_bytes: rec.size_bytes,
            encoding,
            content,
            truncated,
        })
    }

    pub fn svc_list_approvals(&self, flow_id: Option<&str>) -> Result<Vec<ApprovalRecord>, String> {
        match flow_id {
            Some(fid) => self.store.list_approvals(fid).map_err(|e| e.to_string()),
            None => self.store.list_all_approvals().map_err(|e| e.to_string()),
        }
    }

    pub async fn svc_submit_approval(
        &self,
        workspace_id: &str,
        approval_id: &str,
        verdict: ApprovalVerdict,
    ) -> Result<ApprovalRecord, String> {
        let (engine, orch) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let pre_apr = self.store.get_approval(approval_id).ok();
        let needs_wakeup = pre_apr.as_ref().is_some_and(|apr| {
            matches!(
                apr.kind,
                zf_contracts::model::ApprovalKind::Question
                    | zf_contracts::model::ApprovalKind::Permission
            ) && apr.resume_session_id.is_some()
                && !engine.approvals().has_active_waiter(approval_id)
        });
        let out = engine
            .submit_approval(approval_id, verdict.clone())
            .map_err(|e| e.to_string())?;

        // 若审批发起方因进程重启失去活跃等待器，人类提交裁决后以工具消息记录结果并由宿主自动唤醒原会话
        if needs_wakeup {
            let cb = self.make_delta_callback();
            if let Err(e) = orch.wake_after_approval(&out.record, &verdict, Some(cb)) {
                eprintln!(
                    "[zeroflow] 审批单 `{approval_id}` 自动唤醒 `{}` 失败: {e}",
                    out.record.node_key
                );
            }
        }
        self.emit_event("zeroflow://flow-updated", out.record.flow_id.clone());
        self.emit_event("zeroflow://approval-updated", out.record.flow_id.clone());
        // 同步将所有已推送到飞书/IM 的该审批卡片原地更新为已处理态
        let channels = std::sync::Arc::clone(&self.channels);
        let apr_id = out.record.approval_id.clone();
        tokio::spawn(async move {
            channels
                .mark_approval_cards_resolved(&apr_id, "已在桌面端或外部通道完成裁决")
                .await;
        });
        Ok(out.record)
    }

    pub fn svc_list_review_threads(
        &self,
        flow_id: &str,
        artifact_key: Option<&str>,
    ) -> Result<Vec<InlineCommentThread>, String> {
        self.store
            .list_review_threads(flow_id, artifact_key)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_resolve_review_thread(
        &self,
        workspace_id: &str,
        flow_id: &str,
        thread_id: &str,
    ) -> Result<InlineCommentThread, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .approvals()
            .resolve_thread(flow_id, thread_id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_reopen_review_thread(
        &self,
        workspace_id: &str,
        flow_id: &str,
        thread_id: &str,
    ) -> Result<InlineCommentThread, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .approvals()
            .reopen_thread(flow_id, thread_id)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_reply_review_thread(
        &self,
        workspace_id: &str,
        flow_id: &str,
        thread_id: &str,
        author: &str,
        body: &str,
    ) -> Result<InlineCommentThread, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        engine
            .approvals()
            .reply_thread(flow_id, thread_id, author, body)
            .map_err(|e| e.to_string())
    }

    pub fn svc_validate_workflow_yaml(&self, yaml: &str) -> WorkflowValidationDto {
        match parse_workflow_yaml(yaml) {
            Ok(wf) => WorkflowValidationDto {
                valid: true,
                id: Some(wf.id),
                version: Some(wf.version),
                node_count: Some(wf.nodes.len()),
                error: None,
            },
            Err(e) => WorkflowValidationDto {
                valid: false,
                id: None,
                version: None,
                node_count: None,
                error: Some(e.to_string()),
            },
        }
    }

    pub fn svc_market_search(&self, query: &str) -> Result<Vec<CatalogEntry>, String> {
        self.market.search(query).map_err(|e| e.to_string())
    }

    /// 定位某个工作流标识（支持 `<plugin_id>:<local_id>` 命名空间或多/单工作流插件 ID 及自定义工作流 ID）。
    fn locate_workflow_file(
        &self,
        id: &str,
        version: Option<&str>,
    ) -> Result<(PathBuf, PathBuf, Option<PathBuf>), String> {
        let clean_id = id.trim();
        let (ns_opt, local_id) = zf_contracts::split_namespaced_id(clean_id);
        let candidate_plugin_ids: Vec<&str> = match ns_opt {
            Some(ns) => vec![ns],
            None => vec![clean_id],
        };
        for pid in candidate_plugin_ids {
            if let Ok(Some(plugin)) = self.store.get_asset_plugin(pid) {
                let pkg_dir = PathBuf::from(&plugin.install_dir);
                if pkg_dir.is_dir() {
                    if let Ok(loaded) = zf_market::inspect_asset_plugin_dir(&pkg_dir) {
                        let matched = loaded
                            .workflows
                            .iter()
                            .find(|w| w.local_id == local_id)
                            .or_else(|| {
                                if ns_opt.is_none() {
                                    loaded.workflows.first()
                                } else {
                                    None
                                }
                            });
                        if let Some(wf) = matched {
                            let wf_path = pkg_dir.join(&wf.rel_path);
                            let layout_path = wf.layout_rel_path.as_ref().map(|lp| pkg_dir.join(lp));
                            return Ok((pkg_dir, wf_path, layout_path));
                        }
                    }
                }
            }
        }
        let target_pkg_id = ns_opt.unwrap_or(clean_id);
        let (man, pkg_dir) = self
            .market
            .ensure_installed_persistent(target_pkg_id, version, &self.workflows_dir())
            .map_err(|e| e.to_string())?;
        if let Ok(loaded) = zf_market::inspect_asset_plugin_dir(&pkg_dir) {
            if let Some(wf) = loaded
                .workflows
                .iter()
                .find(|w| w.local_id == local_id)
                .or_else(|| loaded.workflows.first())
            {
                let wf_path = pkg_dir.join(&wf.rel_path);
                let layout_path = wf.layout_rel_path.as_ref().map(|lp| pkg_dir.join(lp));
                return Ok((pkg_dir, wf_path, layout_path));
            }
        }
        let fallback_entry = if man.entry.trim().is_empty() {
            "workflow.zf.yaml"
        } else {
            man.entry.trim()
        };
        let fallback_layout = [".zf.layout.json", "layout.zf.layout.json", "workflow.zf.layout.json"]
            .iter()
            .map(|c| pkg_dir.join(c))
            .find(|p| p.is_file());
        Ok((pkg_dir.clone(), pkg_dir.join(fallback_entry), fallback_layout))
    }

    pub fn svc_market_get_yaml(&self, id: &str, version: Option<&str>) -> Result<String, String> {
        // 优先命中演化覆写目录中的合法 workflow_dsl 补丁
        if let Some(ov_yaml) = zf_engine::resolve_evolution_workflow_yaml(Some(&self.data_dir), id)
            .or_else(|| zf_engine::resolve_evolution_workflow_yaml(None, id))
        {
            return Ok(ov_yaml);
        }
        let (_, wf_path, _) = self.locate_workflow_file(id, version)?;
        fs::read_to_string(&wf_path).map_err(|e| format!("读取工作流 `{id}` 失败: {e}"))
    }

    pub fn svc_market_get_layout(
        &self,
        id: &str,
        version: Option<&str>,
    ) -> Result<Option<String>, String> {
        let (_, _, layout_opt) = self.locate_workflow_file(id, version)?;
        if let Some(layout_path) = layout_opt {
            if layout_path.is_file() {
                return fs::read_to_string(layout_path)
                    .map(Some)
                    .map_err(|e| e.to_string());
            }
        }
        let (ns_opt, _) = zf_contracts::split_namespaced_id(id);
        let target_pkg_id = ns_opt.unwrap_or(id);
        self.market
            .read_layout_json(target_pkg_id, version.unwrap_or("latest"))
            .map_err(|e| e.to_string())
    }

    fn is_readonly_plugin_workflow_id(&self, id: &str) -> Result<bool, String> {
        let clean = id.trim();
        if clean.is_empty() {
            return Ok(false);
        }
        if clean.contains(':') || self.is_builtin_workflow_id(clean)? {
            return Ok(true);
        }
        if self
            .store
            .get_asset_plugin(clean)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            return Ok(true);
        }
        // 检查是否命中任一已安装资产插件内的工作流本地 ID
        for plugin in self.store.list_asset_plugins().map_err(|e| e.to_string())? {
            let pdir = PathBuf::from(&plugin.install_dir);
            if pdir.is_dir() {
                if let Ok(loaded) = zf_market::inspect_asset_plugin_dir(&pdir) {
                    if loaded
                        .workflows
                        .iter()
                        .any(|w| w.local_id == clean || zf_contracts::qualify_id(&plugin.plugin_id, &w.local_id) == clean)
                    {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// 资产集市统一检索：聚合「工作流」（含插件命名空间工作流与自定义工作流）和「智能体」（含插件命名空间智能体、Core 内置与自定义）。
    pub fn svc_asset_market_catalog(&self, query: &str) -> Result<AssetMarketCatalogDto, String> {
        let q = query.trim().to_ascii_lowercase();
        let plugins_raw = self.store.list_asset_plugins().map_err(|e| e.to_string())?;
        let plugin_summaries: Vec<AssetPluginSummaryDto> = plugins_raw
            .iter()
            .map(build_asset_plugin_summary)
            .collect();
        let plugin_map: BTreeMap<&str, &zf_store::AssetPluginRecord> = plugins_raw
            .iter()
            .map(|p| (p.plugin_id.as_str(), p))
            .collect();

        let mut workflows: Vec<AssetWorkflowDto> = Vec::new();
        let mut templates: Vec<AssetTemplateDto> = Vec::new();
        let mut covered_plugin_ids: BTreeSet<String> = BTreeSet::new();

        // 1. 从所有已启用的资产插件提取带 `<plugin_id>:` 命名空间的工作流与交付模板（严格只读）
        for plugin in &plugins_raw {
            covered_plugin_ids.insert(plugin.plugin_id.clone());
            if !plugin.enabled {
                continue;
            }
            let pdir = PathBuf::from(&plugin.install_dir);
            let Ok(loaded) = zf_market::inspect_asset_plugin_dir(&pdir) else {
                continue;
            };
            let source_kind = if plugin.origin == "official" {
                "official_plugin"
            } else {
                "imported_plugin"
            };
            for wf in loaded.workflows {
                let qid = zf_contracts::qualify_id(&plugin.plugin_id, &wf.local_id);
                let wf_desc = wf
                    .spec
                    .description
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| plugin.description.clone());
                let matched = q.is_empty()
                    || qid.to_ascii_lowercase().contains(&q)
                    || wf.spec.name.to_ascii_lowercase().contains(&q)
                    || wf_desc.to_ascii_lowercase().contains(&q)
                    || plugin.plugin_id.to_ascii_lowercase().contains(&q)
                    || plugin.name.to_ascii_lowercase().contains(&q)
                    || plugin.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q));
                if !matched {
                    continue;
                }
                workflows.push(AssetWorkflowDto {
                    id: qid.clone(),
                    local_id: wf.local_id,
                    name: wf.spec.name,
                    version: wf.spec.version,
                    publisher: plugin.publisher.clone(),
                    description: wf_desc,
                    tags: plugin.tags.clone(),
                    source_kind: source_kind.into(),
                    plugin_id: Some(plugin.plugin_id.clone()),
                    plugin_name: Some(plugin.name.clone()),
                    namespace: Some(plugin.plugin_id.clone()),
                    readonly: true,
                    archive_rel_path: plugin.archive_path.clone().unwrap_or_default(),
                    blake3: plugin.blake3.clone(),
                    signed: plugin.signed,
                    entry_key: format!("{}@{}", qid, plugin.version),
                    workflow_rel_path: wf.rel_path,
                });
            }

            for tpl_rel in loaded.templates {
                let full_path = pdir.join(&tpl_rel);
                let Ok(content_md) = fs::read_to_string(&full_path) else {
                    continue;
                };
                let local_id = template_local_id_from_rel(&tpl_rel);
                let qid = zf_contracts::qualify_id(&plugin.plugin_id, &local_id);
                let meta = parse_template_metadata(&local_id, &content_md);
                let matched = q.is_empty()
                    || qid.to_ascii_lowercase().contains(&q)
                    || local_id.to_ascii_lowercase().contains(&q)
                    || meta.name.to_ascii_lowercase().contains(&q)
                    || meta.description.to_ascii_lowercase().contains(&q)
                    || tpl_rel.to_ascii_lowercase().contains(&q)
                    || plugin.plugin_id.to_ascii_lowercase().contains(&q)
                    || plugin.name.to_ascii_lowercase().contains(&q);
                if !matched {
                    continue;
                }
                templates.push(AssetTemplateDto {
                    id: qid,
                    local_id,
                    name: meta.name,
                    description: meta.description,
                    category: meta.category,
                    rel_path: tpl_rel,
                    source_kind: source_kind.into(),
                    plugin_id: Some(plugin.plugin_id.clone()),
                    plugin_name: Some(plugin.name.clone()),
                    namespace: Some(plugin.plugin_id.clone()),
                    readonly: true,
                    content_md,
                    required_frontmatter: meta.required_frontmatter,
                    required_sections: meta.required_sections,
                    source_path: Some(full_path.display().to_string()),
                    updated_at: file_updated_at_rfc3339(&full_path)
                        .unwrap_or_else(|| plugin.updated_at.clone()),
                });
            }
        }

        // 2. 补充本地市场中非资产插件的自定义工作流（可编辑、可删除）
        for entry in self.market.search("").map_err(|e| e.to_string())? {
            if covered_plugin_ids.contains(&entry.id) {
                continue;
            }
            let matched = q.is_empty()
                || entry.id.to_ascii_lowercase().contains(&q)
                || entry.name.to_ascii_lowercase().contains(&q)
                || entry.description.to_ascii_lowercase().contains(&q)
                || entry.tags.iter().any(|t| t.to_ascii_lowercase().contains(&q));
            if !matched {
                continue;
            }
            workflows.push(AssetWorkflowDto {
                id: entry.id.clone(),
                local_id: entry.id.clone(),
                name: entry.name,
                version: entry.version.clone(),
                publisher: entry.publisher,
                description: entry.description,
                tags: entry.tags,
                source_kind: "custom".into(),
                plugin_id: None,
                plugin_name: None,
                namespace: None,
                readonly: false,
                archive_rel_path: entry.archive_rel_path,
                blake3: entry.blake3,
                signed: entry.signed,
                entry_key: format!("{}@{}", entry.id, entry.version),
                workflow_rel_path: "workflow.zf.yaml".into(),
            });
        }

        // 3. 聚合智能体（插件命名空间只读智能体 + Core 内置 + 本地自定义）
        let mut agents: Vec<AssetAgentDto> = Vec::new();
        for ag in self.store.list_agents().map_err(|e| e.to_string())? {
            let (ns, local_id) = zf_contracts::split_namespaced_id(&ag.id);
            let plugin_rec = ag
                .plugin_id
                .as_deref()
                .and_then(|pid| plugin_map.get(pid).copied());
            let source_kind = if let Some(pr) = plugin_rec {
                if pr.origin == "official" {
                    "official_plugin"
                } else {
                    "imported_plugin"
                }
            } else if ag.source == "plugin" {
                "imported_plugin"
            } else if ag.source == "builtin" {
                "builtin"
            } else {
                "custom"
            };
            let matched = q.is_empty()
                || ag.id.to_ascii_lowercase().contains(&q)
                || ag.name.to_ascii_lowercase().contains(&q)
                || ag.description.to_ascii_lowercase().contains(&q)
                || ag.role_kind.to_ascii_lowercase().contains(&q)
                || ag
                    .plugin_id
                    .as_deref()
                    .is_some_and(|p| p.to_ascii_lowercase().contains(&q));
            if !matched {
                continue;
            }
            let readonly = ag.readonly
                || ag.source == "builtin"
                || ag.source == "plugin"
                || ag.plugin_id.is_some();
            agents.push(AssetAgentDto {
                id: ag.id.clone(),
                local_id: local_id.to_string(),
                name: ag.name.clone(),
                description: ag.description.clone(),
                role_kind: ag.role_kind.clone(),
                source_kind: source_kind.into(),
                plugin_id: ag.plugin_id.clone(),
                plugin_name: plugin_rec.map(|p| p.name.clone()),
                namespace: ag.plugin_id.clone().or_else(|| ns.map(ToString::to_string)),
                readonly,
                runtime_id: ag.runtime_id.clone(),
                model_id: ag.model_id.clone(),
                reasoning_effort: ag.reasoning_effort.clone(),
                skills: ag.skills.clone(),
                mcps: ag.mcps.clone(),
                hooks_count: ag.hooks.len(),
                profile: ag,
            });
        }

        // 4. 聚合自定义共享交付模板（`$ZEROFLOW_HOME/templates/`）与可选核心内置模板（`builtins/templates/`）
        for (dir, source_kind, readonly) in [
            (self.templates_dir(), "custom", false),
            (self.builtins_root.join("builtins").join("templates"), "builtin", true),
        ] {
            if !dir.is_dir() {
                continue;
            }
            for (rel_in_dir, full_path) in collect_markdown_files_sorted(&dir) {
                let Ok(content_md) = fs::read_to_string(&full_path) else {
                    continue;
                };
                let rel_path = format!("templates/{rel_in_dir}");
                let local_id = template_local_id_from_rel(&rel_path);
                let meta = parse_template_metadata(&local_id, &content_md);
                let matched = q.is_empty()
                    || local_id.to_ascii_lowercase().contains(&q)
                    || meta.name.to_ascii_lowercase().contains(&q)
                    || meta.description.to_ascii_lowercase().contains(&q)
                    || rel_path.to_ascii_lowercase().contains(&q);
                if !matched {
                    continue;
                }
                templates.push(AssetTemplateDto {
                    id: local_id.clone(),
                    local_id,
                    name: meta.name,
                    description: meta.description,
                    category: meta.category,
                    rel_path,
                    source_kind: source_kind.into(),
                    plugin_id: None,
                    plugin_name: None,
                    namespace: None,
                    readonly,
                    content_md,
                    required_frontmatter: meta.required_frontmatter,
                    required_sections: meta.required_sections,
                    source_path: Some(full_path.display().to_string()),
                    updated_at: file_updated_at_rfc3339(&full_path)
                        .unwrap_or_else(|| Utc::now().to_rfc3339()),
                });
            }
        }

        workflows.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| b.version.cmp(&a.version)));
        agents.sort_by(|a, b| a.source_kind.cmp(&b.source_kind).then_with(|| a.id.cmp(&b.id)));
        templates.sort_by(|a, b| a.source_kind.cmp(&b.source_kind).then_with(|| a.id.cmp(&b.id)));

        Ok(AssetMarketCatalogDto {
            workflows,
            agents,
            templates,
            plugins: plugin_summaries,
        })
    }

    /// 创建或更新自定义共享交付模板（保存在 `$ZEROFLOW_HOME/templates/<id>.md`）。
    pub fn svc_upsert_shared_template(
        &self,
        input: SharedTemplateInput,
    ) -> Result<AssetTemplateDto, String> {
        let clean_id = normalize_custom_template_id(&input.id)?;
        validate_template_frontmatter(&input.content_md)?;

        let templates_root = self.templates_dir();
        let target = templates_root.join(format!("{clean_id}.md"));
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建模板目录失败：{e}"))?;
        }
        fs::write(&target, &input.content_md).map_err(|e| format!("写入模板文件失败：{e}"))?;

        let rel_path = format!("templates/{clean_id}.md");
        let meta = parse_template_metadata(&clean_id, &input.content_md);
        let updated_at = file_updated_at_rfc3339(&target).unwrap_or_else(|| Utc::now().to_rfc3339());
        self.emit_event("zeroflow://flow-updated", format!("template:{clean_id}"));

        Ok(AssetTemplateDto {
            id: clean_id.clone(),
            local_id: clean_id,
            name: meta.name,
            description: meta.description,
            category: meta.category,
            rel_path,
            source_kind: "custom".into(),
            plugin_id: None,
            plugin_name: None,
            namespace: None,
            readonly: false,
            content_md: input.content_md,
            required_frontmatter: meta.required_frontmatter,
            required_sections: meta.required_sections,
            source_path: Some(target.display().to_string()),
            updated_at,
        })
    }

    /// 从本地单个 `.md` 模板文件或模板目录批量导入自定义交付模板到 `$ZEROFLOW_HOME/templates/`。
    pub fn svc_import_template_from_path(
        &self,
        source_path: &str,
    ) -> Result<Vec<AssetTemplateDto>, String> {
        let src = expand_tilde(source_path.trim());
        if !src.exists() {
            return Err(format!("所选路径不存在：{}", src.display()));
        }

        let mut candidates: Vec<(String, PathBuf)> = Vec::new();
        if src.is_file() {
            let ext = src
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase());
            if !matches!(ext.as_deref(), Some("md") | Some("markdown")) {
                return Err("仅支持导入 `.md` 或 `.markdown` 格式的交付模板文件".into());
            }
            let stem = src
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("imported-template");
            let id = sanitize_template_id_segments(stem)?;
            candidates.push((id, src.clone()));
        } else if src.is_dir() {
            let files = collect_markdown_files_sorted(&src);
            if files.is_empty() {
                return Err(format!("所选目录中未找到 `.md` 模板文件：{}", src.display()));
            }
            for (rel, full) in files {
                let raw_id = template_local_id_from_rel(&rel);
                let id = sanitize_template_id_segments(&raw_id)?;
                candidates.push((id, full));
            }
        } else {
            return Err(format!("不支持的路径类型：{}", src.display()));
        }

        let mut imported = Vec::with_capacity(candidates.len());
        for (id, file_path) in candidates {
            let content_md = fs::read_to_string(&file_path)
                .map_err(|e| format!("读取模板文件 `{}` 失败：{e}", file_path.display()))?;
            let saved = self.svc_upsert_shared_template(SharedTemplateInput { id, content_md })?;
            imported.push(saved);
        }
        Ok(imported)
    }

    /// 删除自定义共享交付模板（插件或核心内置模板严格只读，不可删除）。
    pub fn svc_delete_shared_template(&self, id: &str) -> Result<(), String> {
        let trimmed = id.trim();
        if trimmed.contains(':') {
            return Err(format!(
                "模板 `{trimmed}` 来自只读资产包，不可直接删除，可点击「派生副本」或前往资产包管理卸载"
            ));
        }
        let clean_id = normalize_custom_template_id(trimmed)?;
        let templates_root = self.templates_dir();
        let target = templates_root.join(format!("{clean_id}.md"));
        if !target.is_file() {
            return Err(format!("自定义模板 `{clean_id}` 不存在或为只读模板"));
        }
        fs::remove_file(&target).map_err(|e| format!("删除模板文件失败：{e}"))?;
        // 清理可能残留的空子目录
        let mut cur = target.parent().map(Path::to_path_buf);
        while let Some(dir) = cur {
            if dir == templates_root {
                break;
            }
            if fs::remove_dir(&dir).is_err() {
                break;
            }
            cur = dir.parent().map(Path::to_path_buf);
        }
        self.emit_event("zeroflow://flow-updated", format!("template-deleted:{clean_id}"));
        Ok(())
    }

    pub fn svc_list_asset_plugins(&self) -> Result<Vec<AssetPluginSummaryDto>, String> {
        Ok(self
            .store
            .list_asset_plugins()
            .map_err(|e| e.to_string())?
            .iter()
            .map(build_asset_plugin_summary)
            .collect())
    }

    /// 导入自包含资产插件（支持 `.zfw` / `.zfa` 归档文件或未打包的插件目录）。
    pub fn svc_import_asset_plugin(
        &self,
        source_path: &str,
        overwrite: bool,
    ) -> Result<AssetPluginSummaryDto, String> {
        let src = expand_tilde(source_path.trim());
        if !src.exists() {
            return Err(format!("所选路径不存在：{}", src.display()));
        }

        let tmp_archive = if src.is_dir() {
            let loaded = zf_market::inspect_asset_plugin_dir(&src)
                .map_err(|e| format!("资产插件目录校验失败：{e}"))?;
            let out = std::env::temp_dir().join(format!(
                "zf-import-{}-{}-{}.zfw",
                loaded.manifest.id,
                loaded.manifest.version,
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            ));
            zf_market::pack_asset_plugin_dir(&src, &out)
                .map_err(|e| format!("打包资产插件目录失败：{e}"))?;
            Some(out)
        } else {
            None
        };
        let archive_path = tmp_archive.as_deref().unwrap_or(&src);

        let result = (|| -> Result<AssetPluginSummaryDto, String> {
            // 先预解包校验完整自包含性
            let tmp_check = std::env::temp_dir().join(format!(
                "zf-import-check-{}",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            ));
            let verify_res = zf_market::verify_and_extract_zfw(archive_path, &tmp_check);
            let manifest = match verify_res {
                Ok(m) => m,
                Err(e) => {
                    let _ = fs::remove_dir_all(&tmp_check);
                    return Err(format!("归档校验失败：{e}"));
                }
            };
            let inspect_res = zf_market::inspect_asset_plugin_dir(&tmp_check);
            let _ = fs::remove_dir_all(&tmp_check);
            inspect_res.map_err(|e| format!("资产插件自包含校验失败：{e}"))?;

            // 防御官方插件覆盖与未确认的同名导入覆盖
            let existing = self
                .store
                .get_asset_plugin(&manifest.id)
                .map_err(|e| e.to_string())?;
            if let Some(ref ex) = existing {
                if ex.origin == "official" {
                    return Err(format!(
                        "官方内置资产插件 `{}` 不可覆盖导入，请使用不同的插件 ID 作为命名空间",
                        manifest.id
                    ));
                }
                if !overwrite {
                    return Err(format!(
                        "PLUGIN_EXISTS:资产插件 `{}`（当前 v{}）已安装，是否覆盖为 v{}？",
                        manifest.id, ex.version, manifest.version
                    ));
                }
            }

            let entry = self
                .market
                .publish_archive(archive_path)
                .map_err(|e| format!("发布资产插件至本地仓库失败：{e}"))?;
            let (installed_man, install_dir) = self
                .market
                .install_persistent(&entry.id, &entry.version, &self.workflows_dir())
                .map_err(|e| format!("安装资产插件失败：{e}"))?;

            let now = Utc::now().to_rfc3339();
            let rec = zf_store::AssetPluginRecord {
                plugin_id: installed_man.id.clone(),
                name: installed_man.name.clone(),
                version: installed_man.version.clone(),
                publisher: installed_man.publisher.clone(),
                description: installed_man.description.clone(),
                tags: installed_man.tags.clone(),
                origin: "imported".into(),
                enabled: existing.as_ref().map(|e| e.enabled).unwrap_or(true),
                install_dir: install_dir.display().to_string(),
                archive_path: Some(entry.archive_rel_path),
                blake3: entry.blake3,
                signed: entry.signed,
                manifest_json: serde_json::to_string(&installed_man)
                    .unwrap_or_else(|_| "{}".into()),
                installed_at: existing
                    .map(|e| e.installed_at)
                    .unwrap_or_else(|| now.clone()),
                updated_at: now,
            };
            self.store
                .upsert_asset_plugin(&rec)
                .map_err(|e| e.to_string())?;
            sync_asset_plugin_into_store(&self.store, &rec).map_err(|e| e.to_string())?;
            self.emit_event("zeroflow://flow-updated", format!("plugin:{}", rec.plugin_id));
            Ok(build_asset_plugin_summary(&rec))
        })();

        if let Some(tmp) = tmp_archive {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    /// 导出已安装资产插件为自包含 `.zfw` 归档文件。
    pub fn svc_export_asset_plugin(
        &self,
        plugin_id: &str,
        output_path: &str,
    ) -> Result<AssetPluginExportResultDto, String> {
        let plugin = self
            .store
            .get_asset_plugin(plugin_id.trim())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到已安装的资产插件 `{plugin_id}`"))?;
        let pkg_dir = PathBuf::from(&plugin.install_dir);
        if !pkg_dir.is_dir() {
            return Err(format!("资产插件目录不存在：{}", pkg_dir.display()));
        }
        let loaded = zf_market::inspect_asset_plugin_dir(&pkg_dir)
            .map_err(|e| format!("资产插件校验失败：{e}"))?;

        let mut out_path = expand_tilde(output_path.trim());
        if out_path.is_dir() {
            out_path = out_path.join(format!("{}-{}.zfw", plugin.plugin_id, plugin.version));
        } else if out_path.extension().is_none() {
            out_path.set_extension("zfw");
        }
        zf_market::pack_asset_plugin_dir(&pkg_dir, &out_path)
            .map_err(|e| format!("打包导出 `.zfw` 失败：{e}"))?;
        let bytes = fs::read(&out_path).map_err(|e| e.to_string())?;
        let blake3 = blake3::hash(&bytes).to_hex().to_string();

        Ok(AssetPluginExportResultDto {
            plugin_id: plugin.plugin_id,
            version: plugin.version,
            output_path: out_path.display().to_string(),
            blake3,
            workflow_count: loaded.workflows.len(),
            agent_count: loaded.agents.len(),
            skill_count: loaded.skills.len(),
            mcp_count: loaded.mcps.len(),
            hook_count: loaded.hooks.total_count(),
            template_count: loaded.templates.len(),
        })
    }

    /// 将用户勾选的自定义工作流、智能体（及可选 Skill/MCP）自动补齐全部依赖并导出为自包含 `.zfw` 资产插件。
    pub fn svc_export_custom_asset_plugin(
        &self,
        input: ExportCustomAssetPluginInput,
    ) -> Result<AssetPluginExportResultDto, String> {
        let plugin_id = input.plugin_id.trim();
        if !is_valid_slug(plugin_id) {
            return Err(format!(
                "插件 ID `{plugin_id}` 格式非法，请使用小写字母开头、仅含小写字母/数字/-/_"
            ));
        }
        if input.workflow_ids.is_empty() && input.agent_ids.is_empty() {
            return Err("请至少选择 1 个工作流或 1 个智能体进行导出".into());
        }
        let plugin_name = if input.name.trim().is_empty() {
            plugin_id.to_string()
        } else {
            input.name.trim().to_string()
        };
        let plugin_version = if input.version.trim().is_empty() {
            "1.0.0".to_string()
        } else {
            input.version.trim().to_string()
        };

        let stage = std::env::temp_dir().join(format!(
            "zf-export-custom-{}-{}",
            plugin_id,
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;

        let result = (|| -> Result<AssetPluginExportResultDto, String> {
            let mut agent_ids_needed: BTreeSet<String> = input
                .agent_ids
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && !zf_contracts::is_core_agent_ref(s))
                .collect();
            let mut skill_ids_needed: BTreeSet<String> = input
                .extra_skill_ids
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && !zf_contracts::is_core_skill_id(s))
                .collect();
            let mut mcp_ids_needed: BTreeSet<String> = input
                .extra_mcp_ids
                .iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && !zf_contracts::is_core_mcp_id(s))
                .collect();
            let plugin_hooks_collected: Vec<AgentHookConfig> = input
                .extra_hooks
                .into_iter()
                .filter(|h| !h.id.trim().is_empty())
                .collect();
            let mut agent_hooks_collected: BTreeMap<String, Vec<AgentHookConfig>> = BTreeMap::new();

            // 1. 物化所选工作流（单工作流写 workflow.zf.yaml，多工作流写 workflows/<local_id>.zf.yaml）
            let multi_wf = input.workflow_ids.len() > 1;
            let mut wf_decls: Vec<zf_market::WorkflowEntryDecl> = Vec::new();
            let mut single_entry = String::new();
            for wf_id in &input.workflow_ids {
                let raw_yaml = self.svc_market_get_yaml(wf_id, None)?;
                let mut wf = parse_workflow_yaml(&raw_yaml).map_err(|e| e.to_string())?;
                let (_, bare_wf_id) = zf_contracts::split_namespaced_id(&wf.id);
                let wf_local_id = bare_wf_id.to_string();
                wf.id = wf_local_id.clone();

                // 收集依赖并在导出副本内规范化为自包含引用
                let mut wf_agents = BTreeSet::new();
                let mut wf_templates = BTreeSet::new();
                wf_agents.insert(wf.orchestrator.agent.clone());
                if !zf_contracts::is_core_agent_ref(&wf.orchestrator.agent) {
                    let norm_orch = normalize_agent_id(&wf.orchestrator.agent);
                    let (_, bare_orch) = zf_contracts::split_namespaced_id(&norm_orch);
                    wf.orchestrator.agent = format!("agents/{bare_orch}.md");
                }
                collect_publish_asset_refs(&wf.nodes, &mut wf_agents, &mut wf_templates);
                for sk in &wf.shared.skills {
                    if !zf_contracts::is_core_skill_id(sk) {
                        skill_ids_needed.insert(sk.clone());
                    }
                }
                for m in &wf.shared.mcp {
                    if !zf_contracts::is_core_mcp_id(m) {
                        mcp_ids_needed.insert(m.clone());
                    }
                }
                rewrite_workflow_refs_for_export(
                    &mut wf.nodes,
                    &mut skill_ids_needed,
                    &mut mcp_ids_needed,
                    &mut agent_ids_needed,
                );
                // 同步顶层工作流共享 skill/mcp 为本地短名
                wf.shared.skills = wf
                    .shared
                    .skills
                    .into_iter()
                    .map(|s| zf_contracts::split_namespaced_id(&s).1.to_string())
                    .collect();
                wf.shared.mcp = wf
                    .shared
                    .mcp
                    .into_iter()
                    .map(|m| zf_contracts::split_namespaced_id(&m).1.to_string())
                    .collect();

                for tpl_rel in wf_templates {
                    if let Some(src_tpl) = self.resolve_template_file_for_publish(&tpl_rel) {
                        let dst_tpl = stage.join(&tpl_rel);
                        if let Some(parent) = dst_tpl.parent() {
                            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        fs::copy(&src_tpl, &dst_tpl).map_err(|e| e.to_string())?;
                    }
                }
                for a_ref in wf_agents {
                    if !zf_contracts::is_core_agent_ref(&a_ref) {
                        agent_ids_needed.insert(a_ref);
                    }
                }

                let wf_rel = if multi_wf {
                    format!("workflows/{wf_local_id}.zf.yaml")
                } else {
                    "workflow.zf.yaml".to_string()
                };
                let dst_wf = stage.join(&wf_rel);
                if let Some(parent) = dst_wf.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let final_yaml = serialize_workflow_yaml(&wf).map_err(|e| e.to_string())?;
                fs::write(&dst_wf, final_yaml).map_err(|e| e.to_string())?;

                let mut layout_rel_opt = None;
                if let Ok(Some(layout_json)) = self.svc_market_get_layout(wf_id, None) {
                    let lr = if multi_wf {
                        format!("workflows/{wf_local_id}.zf.layout.json")
                    } else {
                        ".zf.layout.json".to_string()
                    };
                    fs::write(stage.join(&lr), layout_json).map_err(|e| e.to_string())?;
                    layout_rel_opt = Some(lr);
                }

                if multi_wf {
                    wf_decls.push(zf_market::WorkflowEntryDecl {
                        id: wf_local_id,
                        path: wf_rel,
                        layout: layout_rel_opt,
                    });
                } else {
                    single_entry = wf_rel;
                }
            }

            // 2. 物化全部所需的 Agents（同时递归收集其依赖的 Skills / MCPs / Hooks）
            let mut written_agent_ids: BTreeSet<String> = BTreeSet::new();
            let all_agents = self.store.list_agents().map_err(|e| e.to_string())?;
            for raw_ag in agent_ids_needed {
                let norm = normalize_agent_id(&raw_ag);
                if zf_contracts::is_core_agent_ref(&norm) {
                    continue;
                }
                let (_, bare_id) = zf_contracts::split_namespaced_id(&norm);
                let local_id = bare_id.to_string();
                if !written_agent_ids.insert(local_id.clone()) {
                    continue;
                }
                let dst_md = stage.join("agents").join(format!("{local_id}.md"));
                fs::create_dir_all(stage.join("agents")).map_err(|e| e.to_string())?;

                if let Some(rec) = all_agents
                    .iter()
                    .find(|a| a.id == raw_ag || a.id == norm || zf_contracts::split_namespaced_id(&a.id).1 == local_id)
                {
                    let mut export_skills = Vec::new();
                    for sk in &rec.skills {
                        if zf_contracts::is_core_skill_id(sk) {
                            export_skills.push(sk.clone());
                        } else {
                            skill_ids_needed.insert(sk.clone());
                            export_skills.push(zf_contracts::split_namespaced_id(sk).1.to_string());
                        }
                    }
                    let mut export_mcps = Vec::new();
                    for m in &rec.mcps {
                        if zf_contracts::is_core_mcp_id(m) {
                            continue;
                        }
                        mcp_ids_needed.insert(m.clone());
                        export_mcps.push(zf_contracts::split_namespaced_id(m).1.to_string());
                    }
                    let mut custom_hooks = Vec::new();
                    for h in &rec.hooks {
                        if !h.enabled || zf_contracts::dsl::MANDATORY_SECURITY_HOOKS.contains(&h.id.as_str()) {
                            continue;
                        }
                        if h.kind == AgentHookKind::Command {
                            custom_hooks.push(h.clone());
                        }
                    }
                    if !custom_hooks.is_empty() {
                        agent_hooks_collected.insert(local_id.clone(), custom_hooks);
                    }
                    let mut export_rec = rec.clone();
                    export_rec.id = local_id.clone();
                    export_rec.skills = export_skills;
                    export_rec.mcps = export_mcps;
                    export_rec.hooks = sanitize_agent_hooks(rec.hooks.iter().cloned());
                    // 仅写入暂存包目录（带 `local_id` 无冒号）
                    let tmp_ag_dir = stage.join("agents");
                    crate::state::sync_agent_to_disk(&tmp_ag_dir, &export_rec)
                        .map_err(|e| e.to_string())?;
                } else if let Some(src_md) = self.resolve_agent_file_for_publish(&raw_ag, &local_id) {
                    let raw_content = fs::read_to_string(&src_md).map_err(|e| e.to_string())?;
                    if let Ok(def) = parse_agent_markdown(&raw_content) {
                        for sk in &def.manifest.skills {
                            if !zf_contracts::is_core_skill_id(sk) {
                                skill_ids_needed.insert(sk.clone());
                            }
                        }
                        for m in &def.manifest.mcp {
                            if !zf_contracts::is_core_mcp_id(m) {
                                mcp_ids_needed.insert(m.clone());
                            }
                        }
                        if !def.manifest.custom_hooks.is_empty() {
                            agent_hooks_collected.insert(local_id.clone(), def.manifest.custom_hooks);
                        }
                    }
                    fs::copy(&src_md, &dst_md).map_err(|e| e.to_string())?;
                }
            }

            // 3. 物化全部所需的 Skills
            let all_skills = self.store.list_shared_skills().map_err(|e| e.to_string())?;
            let mut written_skills: BTreeSet<String> = BTreeSet::new();
            for sk_id in skill_ids_needed {
                if zf_contracts::is_core_skill_id(&sk_id) {
                    continue;
                }
                let (_, bare_sk) = zf_contracts::split_namespaced_id(&sk_id);
                let local_sk = bare_sk.to_string();
                if !written_skills.insert(local_sk.clone()) {
                    continue;
                }
                if let Some(rec) = all_skills
                    .iter()
                    .find(|s| s.id == sk_id || zf_contracts::split_namespaced_id(&s.id).1 == local_sk)
                {
                    let dst_dir = stage.join("skills").join(&local_sk);
                    let src_dir = rec
                        .source_path
                        .as_deref()
                        .map(PathBuf::from)
                        .and_then(|p| if p.is_dir() { Some(p) } else { p.parent().map(Path::to_path_buf) })
                        .filter(|p| p.is_dir());
                    if let Some(sd) = src_dir {
                        copy_dir_recursive(&sd, &dst_dir).map_err(|e| e.to_string())?;
                    } else {
                        fs::create_dir_all(&dst_dir).map_err(|e| e.to_string())?;
                        fs::write(dst_dir.join("SKILL.md"), &rec.content_md)
                            .map_err(|e| e.to_string())?;
                    }
                }
            }

            // 4. 物化全部所需的 MCP Servers -> mcp/servers.json
            let all_mcps = self.store.list_shared_mcps().map_err(|e| e.to_string())?;
            let mut mcp_servers_map = serde_json::Map::new();
            for m_id in mcp_ids_needed {
                if zf_contracts::is_core_mcp_id(&m_id) {
                    continue;
                }
                let (_, bare_m) = zf_contracts::split_namespaced_id(&m_id);
                let local_m = bare_m.to_string();
                if mcp_servers_map.contains_key(&local_m) {
                    continue;
                }
                if let Some(rec) = all_mcps
                    .iter()
                    .find(|m| m.id == m_id || zf_contracts::split_namespaced_id(&m.id).1 == local_m)
                {
                    mcp_servers_map.insert(
                        local_m,
                        serde_json::json!({
                            "name": rec.name,
                            "description": rec.description,
                            "type": rec.transport,
                            "command": rec.command,
                            "args": rec.args,
                            "url": rec.url,
                            "headers": rec.headers,
                            "env": rec.env,
                            "enabled": rec.enabled,
                            "tags": rec.tags,
                        }),
                    );
                }
            }
            if !mcp_servers_map.is_empty() {
                fs::create_dir_all(stage.join("mcp")).map_err(|e| e.to_string())?;
                fs::write(
                    stage.join("mcp/servers.json"),
                    serde_json::to_string_pretty(&serde_json::json!({ "mcpServers": mcp_servers_map }))
                        .map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
            }

            // 5. 物化 Hooks -> hooks/hooks.json
            let has_hooks = !plugin_hooks_collected.is_empty() || !agent_hooks_collected.is_empty();
            if has_hooks {
                fs::create_dir_all(stage.join("hooks")).map_err(|e| e.to_string())?;
                fs::write(
                    stage.join("hooks/hooks.json"),
                    serde_json::to_string_pretty(&serde_json::json!({
                        "schema": "zeroflow-hooks/v1",
                        "plugin_hooks": plugin_hooks_collected,
                        "agent_hooks": agent_hooks_collected,
                    }))
                    .map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
            }

            // 5b. 物化用户显式附加的交付模板 -> templates/<local_id>.md（与工作流引用的模板合并去重）
            for raw_tpl in &input.extra_template_ids {
                let trimmed = raw_tpl.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some((local_id, src_path)) = self.resolve_template_by_asset_id(trimmed) {
                    let dst_rel = format!("templates/{local_id}.md");
                    let dst_tpl = stage.join(&dst_rel);
                    if !dst_tpl.exists() {
                        if let Some(parent) = dst_tpl.parent() {
                            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        fs::copy(&src_path, &dst_tpl).map_err(|e| e.to_string())?;
                    }
                }
            }

            // 6. 写入 zfw.toml 清单
            let manifest = zf_market::AssetPluginManifest {
                schema: 1,
                id: plugin_id.to_string(),
                name: plugin_name,
                version: plugin_version.clone(),
                publisher: ZF_PUBLISHER.to_string(),
                description: input.description,
                tags: input.tags,
                kind: "asset_plugin".into(),
                entry: single_entry,
                workflows: wf_decls,
                requires_plugins: Vec::new(),
                assets: zf_market::WorkflowPackageAssets {
                    workflows_dir: multi_wf.then(|| "workflows".into()),
                    agents_dir: Some("agents".into()),
                    skills_dir: Some("skills".into()),
                    templates_dir: Some("templates".into()),
                    mcp_file: (!mcp_servers_map.is_empty()).then(|| "mcp/servers.json".into()),
                    hooks_file: has_hooks.then(|| "hooks/hooks.json".into()),
                },
            };
            let manifest_toml =
                toml::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
            fs::write(stage.join("zfw.toml"), manifest_toml).map_err(|e| e.to_string())?;

            // 7. 自包含校验并打包导出
            let loaded = zf_market::inspect_asset_plugin_dir(&stage)
                .map_err(|e| format!("导出的资产插件未通过自包含校验：{e}"))?;
            let mut out_path = expand_tilde(input.output_path.trim());
            if out_path.is_dir() {
                out_path = out_path.join(format!("{plugin_id}-{plugin_version}.zfw"));
            } else if out_path.extension().is_none() {
                out_path.set_extension("zfw");
            }
            zf_market::pack_asset_plugin_dir(&stage, &out_path)
                .map_err(|e| format!("打包导出 `.zfw` 失败：{e}"))?;
            let bytes = fs::read(&out_path).map_err(|e| e.to_string())?;
            let blake3 = blake3::hash(&bytes).to_hex().to_string();

            Ok(AssetPluginExportResultDto {
                plugin_id: plugin_id.to_string(),
                version: plugin_version,
                output_path: out_path.display().to_string(),
                blake3,
                workflow_count: loaded.workflows.len(),
                agent_count: loaded.agents.len(),
                skill_count: loaded.skills.len(),
                mcp_count: loaded.mcps.len(),
                hook_count: loaded.hooks.total_count(),
                template_count: loaded.templates.len(),
            })
        })();

        let _ = fs::remove_dir_all(&stage);
        result
    }

    /// 启用或停用已安装的资产插件（同步更新 SQLite 中命名空间投影）。
    pub fn svc_toggle_asset_plugin(
        &self,
        plugin_id: &str,
        enabled: bool,
    ) -> Result<AssetPluginSummaryDto, String> {
        self.store
            .set_asset_plugin_enabled(plugin_id.trim(), enabled)
            .map_err(|e| e.to_string())?;
        let rec = self
            .store
            .get_asset_plugin(plugin_id.trim())
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("资产插件 `{plugin_id}` 不存在"))?;
        sync_asset_plugin_into_store(&self.store, &rec).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", format!("plugin:{}", rec.plugin_id));
        Ok(build_asset_plugin_summary(&rec))
    }

    /// 卸载外部导入的资产插件，同步清理其命名空间下的 Agent / Skill / MCP、市场归档与安装目录。
    pub fn svc_uninstall_asset_plugin(&self, plugin_id: &str) -> Result<(), String> {
        let pid = plugin_id.trim();
        let rec = self
            .store
            .get_asset_plugin(pid)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("资产插件 `{pid}` 不存在"))?;
        if rec.origin == "official" {
            return Err(format!("官方内置资产插件 `{pid}` 不可卸载，可选择停用"));
        }
        let _ = self.store.delete_agents_by_plugin(pid);
        let _ = self.store.delete_shared_skills_by_plugin(pid);
        let _ = self.store.delete_shared_mcps_by_plugin(pid);
        self.store
            .delete_asset_plugin(pid)
            .map_err(|e| e.to_string())?;
        let _ = self.market.delete_package(pid, &rec.version);
        let install_dir = PathBuf::from(&rec.install_dir);
        if install_dir.is_dir() {
            let _ = fs::remove_dir_all(&install_dir);
        }
        self.emit_event("zeroflow://flow-updated", format!("plugin:{pid}:removed"));
        Ok(())
    }

    fn is_builtin_workflow_id(&self, id: &str) -> Result<bool, String> {
        let clean = id.trim();
        if clean.is_empty() {
            return Ok(false);
        }
        if self
            .builtins_root
            .join("official-plugins")
            .join(clean)
            .join("zfw.toml")
            .is_file()
        {
            return Ok(true);
        }
        let matches = self.market.search(clean).map_err(|e| e.to_string())?;
        Ok(matches
            .iter()
            .any(|e| e.id == clean && is_builtin_catalog_entry(e)))
    }

    fn resolve_agent_file_for_publish(&self, raw_ref: &str, norm_id: &str) -> Option<PathBuf> {
        let fname = format!("{norm_id}.md");
        let direct_candidates = [
            self.agents_dir().join(&fname),
            self.builtins_root.join("builtins").join("agents").join(&fname),
        ];
        for cand in direct_candidates {
            if cand.is_file() {
                return Some(cand);
            }
        }

        let official_root = self.builtins_root.join("official-plugins");
        if official_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&official_root) {
                let mut dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                dirs.sort();
                for dir in dirs {
                    let by_id = dir.join("agents").join(&fname);
                    if by_id.is_file() {
                        return Some(by_id);
                    }
                    if is_safe_rel_path(raw_ref) {
                        let by_rel = dir.join(raw_ref);
                        if by_rel.is_file() {
                            return Some(by_rel);
                        }
                    }
                }
            }
        }

        let workflows_root = self.workflows_dir();
        if workflows_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&workflows_root) {
                let mut id_dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                id_dirs.sort();
                for id_dir in id_dirs {
                    if let Ok(vrd) = fs::read_dir(&id_dir) {
                        let mut ver_dirs: Vec<PathBuf> = vrd
                            .filter_map(|e| e.ok().map(|x| x.path()))
                            .filter(|p| p.is_dir())
                            .collect();
                        ver_dirs.sort();
                        for ver_dir in ver_dirs.into_iter().rev() {
                            let by_id = ver_dir.join("agents").join(&fname);
                            if by_id.is_file() {
                                return Some(by_id);
                            }
                            if is_safe_rel_path(raw_ref) {
                                let by_rel = ver_dir.join(raw_ref);
                                if by_rel.is_file() {
                                    return Some(by_rel);
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn resolve_template_file_for_publish(&self, tpl_rel: &str) -> Option<PathBuf> {
        if !is_safe_rel_path(tpl_rel) {
            return None;
        }
        // 1. 优先从用户共享模板库 `$ZEROFLOW_HOME/templates/` 解析
        let stripped = tpl_rel.strip_prefix("templates/").unwrap_or(tpl_rel);
        let custom_direct = self.templates_dir().join(stripped);
        if custom_direct.is_file() {
            return Some(custom_direct);
        }
        let direct_home = self.data_dir.join(tpl_rel);
        if direct_home.is_file() {
            return Some(direct_home);
        }
        let direct = self.builtins_root.join(tpl_rel);
        if direct.is_file() {
            return Some(direct);
        }

        let official_root = self.builtins_root.join("official-plugins");
        if official_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&official_root) {
                let mut dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                dirs.sort();
                for dir in dirs {
                    let cand = dir.join(tpl_rel);
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }

        let workflows_root = self.workflows_dir();
        if workflows_root.is_dir() {
            if let Ok(rd) = fs::read_dir(&workflows_root) {
                let mut id_dirs: Vec<PathBuf> = rd
                    .filter_map(|e| e.ok().map(|x| x.path()))
                    .filter(|p| p.is_dir())
                    .collect();
                id_dirs.sort();
                for id_dir in id_dirs {
                    if let Ok(vrd) = fs::read_dir(&id_dir) {
                        let mut ver_dirs: Vec<PathBuf> = vrd
                            .filter_map(|e| e.ok().map(|x| x.path()))
                            .filter(|p| p.is_dir())
                            .collect();
                        ver_dirs.sort();
                        for ver_dir in ver_dirs.into_iter().rev() {
                            let cand = ver_dir.join(tpl_rel);
                            if cand.is_file() {
                                return Some(cand);
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// 按资产模板 ID（支持自定义 `id`、`templates/<id>.md` 或 `<plugin_id>:<local_id>`）解析源文件与本地 ID。
    fn resolve_template_by_asset_id(&self, raw_id: &str) -> Option<(String, PathBuf)> {
        let trimmed = raw_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let (ns_opt, bare) = zf_contracts::split_namespaced_id(trimmed);
        let local_id = template_local_id_from_rel(bare);
        if local_id.is_empty() || !is_safe_rel_path(&local_id) {
            return None;
        }
        let rel_file = format!("templates/{local_id}.md");

        if let Some(pid) = ns_opt {
            if let Ok(Some(plugin)) = self.store.get_asset_plugin(pid) {
                let pdir = PathBuf::from(&plugin.install_dir);
                let cand = pdir.join(&rel_file);
                if cand.is_file() {
                    return Some((local_id, cand));
                }
            }
        }

        if let Some(found) = self.resolve_template_file_for_publish(&rel_file) {
            return Some((local_id, found));
        }
        None
    }

    fn stage_publish_assets(&self, stage: &Path, workflow_yaml: &str) -> Result<(), String> {
        let mut wf = parse_workflow_yaml(workflow_yaml).map_err(|e| e.to_string())?;
        let mut agent_refs = BTreeSet::new();
        let mut template_refs = BTreeSet::new();
        let mut skill_refs: BTreeSet<String> = wf
            .shared
            .skills
            .iter()
            .filter(|s| !zf_contracts::is_core_skill_id(s))
            .cloned()
            .collect();
        let mut mcp_refs: BTreeSet<String> = wf
            .shared
            .mcp
            .iter()
            .filter(|m| !zf_contracts::is_core_mcp_id(m))
            .cloned()
            .collect();
        agent_refs.insert(wf.orchestrator.agent.clone());
        collect_publish_asset_refs(&wf.nodes, &mut agent_refs, &mut template_refs);
        rewrite_workflow_refs_for_export(
            &mut wf.nodes,
            &mut skill_refs,
            &mut mcp_refs,
            &mut agent_refs,
        );

        let all_agents = self.store.list_agents().unwrap_or_default();
        for raw_agent in agent_refs {
            let norm = normalize_agent_id(&raw_agent);
            if norm.is_empty() || zf_contracts::is_core_agent_ref(&norm) {
                continue;
            }
            let (_, bare_id) = zf_contracts::split_namespaced_id(&norm);
            let local_id = bare_id.to_string();
            let dst = stage.join("agents").join(format!("{local_id}.md"));
            if !dst.is_file() {
                if let Some(src) = self.resolve_agent_file_for_publish(&raw_agent, &local_id) {
                    if let Ok(raw_md) = fs::read_to_string(&src) {
                        if let Ok(def) = parse_agent_markdown(&raw_md) {
                            for sk in def.manifest.skills {
                                if !zf_contracts::is_core_skill_id(&sk) {
                                    skill_refs.insert(sk);
                                }
                            }
                            for m in def.manifest.mcp {
                                if !zf_contracts::is_core_mcp_id(&m) {
                                    mcp_refs.insert(m);
                                }
                            }
                        }
                    }
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::copy(&src, &dst).map_err(|e| e.to_string())?;
                } else if let Some(rec) = all_agents.iter().find(|a| {
                    a.id == raw_agent
                        || a.id == norm
                        || zf_contracts::split_namespaced_id(&a.id).1 == local_id
                }) {
                    for sk in &rec.skills {
                        if !zf_contracts::is_core_skill_id(sk) {
                            skill_refs.insert(sk.clone());
                        }
                    }
                    for m in &rec.mcps {
                        if !zf_contracts::is_core_mcp_id(m) {
                            mcp_refs.insert(m.clone());
                        }
                    }
                    let mut exp = rec.clone();
                    exp.id = local_id;
                    exp.skills = exp
                        .skills
                        .into_iter()
                        .map(|s| zf_contracts::split_namespaced_id(&s).1.to_string())
                        .collect();
                    exp.mcps = exp
                        .mcps
                        .into_iter()
                        .filter(|m| !zf_contracts::is_core_mcp_id(m))
                        .map(|m| zf_contracts::split_namespaced_id(&m).1.to_string())
                        .collect();
                    crate::state::sync_agent_to_disk(&stage.join("agents"), &exp)
                        .map_err(|e| e.to_string())?;
                }
            }
        }

        for tpl_rel in template_refs {
            if let Some(src) = self.resolve_template_file_for_publish(&tpl_rel) {
                let dst = stage.join(&tpl_rel);
                if !dst.is_file() {
                    if let Some(parent) = dst.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::copy(&src, &dst).map_err(|e| e.to_string())?;
                }
            }
        }

        // 将工作流与配套 Agent 引用的非 Core Skills 一并打包，确保自包含校验通过
        let all_skills = self.store.list_shared_skills().unwrap_or_default();
        for sk_ref in skill_refs {
            if zf_contracts::is_core_skill_id(&sk_ref) {
                continue;
            }
            let (ns_opt, bare_sk) = zf_contracts::split_namespaced_id(&sk_ref);
            // 显式跨插件命名空间引用允许外部解析
            if ns_opt.is_some() {
                continue;
            }
            let local_sk = bare_sk.to_string();
            let dst_dir = stage.join("skills").join(&local_sk);
            if dst_dir.join("SKILL.md").is_file() {
                continue;
            }
            if let Some(rec) = all_skills.iter().find(|s| {
                s.id == sk_ref || zf_contracts::split_namespaced_id(&s.id).1 == local_sk
            }) {
                let src_dir = rec
                    .source_path
                    .as_deref()
                    .map(PathBuf::from)
                    .and_then(|p| {
                        if p.is_dir() {
                            Some(p)
                        } else {
                            p.parent().map(Path::to_path_buf)
                        }
                    })
                    .filter(|p| p.is_dir());
                if let Some(sd) = src_dir {
                    let _ = copy_dir_recursive(&sd, &dst_dir);
                } else {
                    fs::create_dir_all(&dst_dir).map_err(|e| e.to_string())?;
                    fs::write(dst_dir.join("SKILL.md"), &rec.content_md)
                        .map_err(|e| e.to_string())?;
                }
            } else {
                // 回退官方插件目录中同名技能
                let mut found_src: Option<PathBuf> = None;
                let official_root = self.builtins_root.join("official-plugins");
                if let Ok(rd) = fs::read_dir(&official_root) {
                    for entry in rd.flatten() {
                        let cand = entry.path().join("skills").join(&local_sk);
                        if cand.join("SKILL.md").is_file() {
                            found_src = Some(cand);
                            break;
                        }
                    }
                }
                if let Some(sd) = found_src {
                    let _ = copy_dir_recursive(&sd, &dst_dir);
                }
            }
        }

        // 将工作流与配套 Agent 引用的本地非 Core MCP 一并写入 mcp/servers.json
        let all_mcps = self.store.list_shared_mcps().unwrap_or_default();
        let mut mcp_servers_map = serde_json::Map::new();
        for m_ref in mcp_refs {
            if zf_contracts::is_core_mcp_id(&m_ref) {
                continue;
            }
            let (ns_opt, bare_m) = zf_contracts::split_namespaced_id(&m_ref);
            if ns_opt.is_some() {
                continue;
            }
            let local_m = bare_m.to_string();
            if let Some(rec) = all_mcps.iter().find(|m| m.id == local_m) {
                mcp_servers_map.insert(
                    local_m,
                    serde_json::json!({
                        "name": rec.name,
                        "description": rec.description,
                        "type": rec.transport,
                        "command": rec.command,
                        "args": rec.args,
                        "url": rec.url,
                        "headers": rec.headers,
                        "env": rec.env,
                        "enabled": rec.enabled,
                        "tags": rec.tags,
                    }),
                );
            }
        }
        if !mcp_servers_map.is_empty() {
            fs::create_dir_all(stage.join("mcp")).map_err(|e| e.to_string())?;
            fs::write(
                stage.join("mcp/servers.json"),
                serde_json::to_string_pretty(&serde_json::json!({ "mcpServers": mcp_servers_map }))
                    .map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
        }

        Ok(())
    }

    pub fn svc_market_publish_from_yaml(
        &self,
        params: MarketPublishParams<'_>,
    ) -> Result<CatalogEntry, String> {
        if self.is_readonly_plugin_workflow_id(params.id)? {
            return Err(format!(
                "资产插件或内置工作流 `{}` 为只读，不可直接覆盖修改；请派生为自定义 ID 后再发布",
                params.id
            ));
        }

        let safe_tags: Vec<String> = params
            .tags
            .into_iter()
            .filter(|t| t != "builtin" && t != "official")
            .collect();

        let stage = std::env::temp_dir().join(format!(
            "zf-pub-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        fs::create_dir_all(&stage).map_err(|e| e.to_string())?;
        let zfw_out = std::env::temp_dir().join(format!(
            "{}-{}-{}.zfw",
            params.id,
            params.version,
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));

        let result = (|| -> Result<CatalogEntry, String> {
            #[derive(serde::Serialize)]
            struct ManifestOut<'a> {
                schema: u32,
                id: &'a str,
                name: &'a str,
                version: &'a str,
                publisher: &'a str,
                description: &'a str,
                tags: &'a [String],
            }
            let manifest_toml = toml_string_from_fields(&ManifestOut {
                schema: 1,
                id: params.id,
                name: params.name,
                version: params.version,
                publisher: ZF_PUBLISHER,
                description: params.description,
                tags: &safe_tags,
            });
            fs::write(stage.join("zfw.toml"), manifest_toml).map_err(|e| e.to_string())?;
            fs::write(stage.join("workflow.zf.yaml"), params.workflow_yaml)
                .map_err(|e| e.to_string())?;
            if let Some(layout) = params.layout_json {
                fs::write(stage.join(".zf.layout.json"), layout).map_err(|e| e.to_string())?;
            }
            self.stage_publish_assets(&stage, params.workflow_yaml)?;

            pack_workflow_dir(&stage, &zfw_out).map_err(|e| e.to_string())?;
            let entry = self
                .market
                .publish_archive(&zfw_out)
                .map_err(|e| e.to_string())?;
            // 同步刷新本地持久化安装目录，避免同版本重新发布后读到旧缓存 YAML
            let _ = self
                .market
                .install_persistent(&entry.id, &entry.version, &self.workflows_dir());
            Ok(entry)
        })();

        let _ = fs::remove_dir_all(&stage);
        let _ = fs::remove_file(&zfw_out);
        result
    }

    pub fn svc_market_delete_workflow(&self, id: &str, version: &str) -> Result<(), String> {
        if self.is_readonly_plugin_workflow_id(id)? {
            return Err(format!(
                "工作流 `{id}` 属于只读资产插件，不可单独删除；请前往「设置 -> 插件」管理或卸载所属插件"
            ));
        }
        let matches = self.market.search(id).map_err(|e| e.to_string())?;
        if let Some(entry) = matches.iter().find(|e| {
            e.id == id && (version.is_empty() || version == "latest" || e.version == version)
        }) {
            if is_builtin_catalog_entry(entry) {
                return Err(format!("内置工作流 `{id}` 不可删除"));
            }
        }
        self.market
            .delete_package(id, version)
            .map_err(|e| e.to_string())?;
        if !version.is_empty() && version != "latest" {
            let installed = self.workflows_dir().join(id).join(version);
            if installed.is_dir() {
                let _ = fs::remove_dir_all(&installed);
            }
        }
        Ok(())
    }

    pub async fn svc_probe_runtimes(&self) -> Result<Vec<RuntimeInfoDto>, String> {
        let rts = self
            .zpf_host
            .probe_all_runtimes()
            .await
            .map_err(|e| e.to_string())?;
        Ok(rts.into_iter().map(Into::into).collect())
    }

    pub async fn svc_probe_runtime_commands(
        &self,
        workspace_id: &str,
        runtime_id: &str,
        force_refresh: bool,
    ) -> Result<RuntimeCommandsResultDto, String> {
        const CACHE_TTL: Duration = Duration::from_secs(60);
        let cache_key = (workspace_id.to_string(), runtime_id.to_string());
        if !force_refresh {
            let guard = self.runtime_commands_cache.lock().await;
            if let Some(cached) = guard.get(&cache_key) {
                if cached.fetched_at.elapsed() < CACHE_TTL {
                    return Ok(RuntimeCommandsResultDto {
                        runtime_id: runtime_id.to_string(),
                        supports_compact: cached.supports_compact,
                        commands: cached.commands.clone(),
                        scanned_at: cached.scanned_at.clone(),
                    });
                }
            }
        }

        let ws_root = self
            .store
            .get_workspace(workspace_id)
            .map_err(|e| e.to_string())?
            .map(|w| w.root_path);
        let Some(cfg) = self
            .store
            .get_runtime_config(runtime_id)
            .map_err(|e| e.to_string())?
        else {
            return Ok(RuntimeCommandsResultDto {
                runtime_id: runtime_id.to_string(),
                supports_compact: false,
                commands: Vec::new(),
                scanned_at: Utc::now().to_rfc3339(),
            });
        };
        if !cfg.enabled {
            return Ok(RuntimeCommandsResultDto {
                runtime_id: runtime_id.to_string(),
                supports_compact: false,
                commands: Vec::new(),
                scanned_at: Utc::now().to_rfc3339(),
            });
        }

        let env_pairs: Vec<EnvPair> = cfg
            .env
            .iter()
            .map(|(k, v)| EnvPair {
                key: k.clone(),
                value: v.clone(),
            })
            .collect();
        let raw_cmds = self
            .zpf_host
            .probe_runtime_commands(
                &cfg.adapter_id,
                ws_root,
                cfg.binary_path.clone(),
                env_pairs,
            )
            .await
            .map_err(|e| e.to_string())?;
        let commands: Vec<SlashCommandDescriptorDto> =
            raw_cmds.into_iter().map(Into::into).collect();
        let cached_supports_compact = cfg
            .cached_scan_json
            .as_deref()
            .and_then(|s| serde_json::from_str::<RuntimeInfoDto>(s).ok())
            .map(|info| info.capabilities.supports_compact)
            .unwrap_or(false);
        let scanned_at = Utc::now().to_rfc3339();
        {
            let mut guard = self.runtime_commands_cache.lock().await;
            guard.insert(
                cache_key,
                crate::state::CachedRuntimeCommands {
                    fetched_at: Instant::now(),
                    commands: commands.clone(),
                    supports_compact: cached_supports_compact,
                    scanned_at: scanned_at.clone(),
                },
            );
        }
        Ok(RuntimeCommandsResultDto {
            runtime_id: runtime_id.to_string(),
            supports_compact: cached_supports_compact,
            commands,
            scanned_at,
        })
    }

    pub fn svc_list_plugins(&self) -> Vec<PluginDescriptor> {
        let mut out = self.zpf_host.list_plugins();
        if let Ok(asset_plugins) = self.store.list_asset_plugins() {
            for ap in asset_plugins {
                let summary = build_asset_plugin_summary(&ap);
                let mut interfaces = Vec::new();
                if summary.workflow_count > 0 {
                    interfaces.push(format!("workflows:{}", summary.workflow_count));
                }
                if summary.agent_count > 0 {
                    interfaces.push(format!("agents:{}", summary.agent_count));
                }
                if summary.skill_count > 0 {
                    interfaces.push(format!("skills:{}", summary.skill_count));
                }
                if summary.mcp_count > 0 {
                    interfaces.push(format!("mcp:{}", summary.mcp_count));
                }
                if summary.hook_count > 0 {
                    interfaces.push(format!("hooks:{}", summary.hook_count));
                }
                if summary.template_count > 0 {
                    interfaces.push(format!("templates:{}", summary.template_count));
                }
                let mut attributes = BTreeMap::new();
                attributes.insert("display_name".into(), summary.name.clone());
                attributes.insert("origin".into(), summary.origin.clone());
                attributes.insert("namespace".into(), summary.plugin_id.clone());
                attributes.insert("workflows_count".into(), summary.workflow_count.to_string());
                attributes.insert("agents_count".into(), summary.agent_count.to_string());
                attributes.insert("skills_count".into(), summary.skill_count.to_string());
                attributes.insert("mcps_count".into(), summary.mcp_count.to_string());
                attributes.insert("hooks_count".into(), summary.hook_count.to_string());
                attributes.insert("templates_count".into(), summary.template_count.to_string());
                attributes.insert("signed".into(), summary.signed.to_string());
                attributes.insert("blake3".into(), summary.blake3.clone());
                attributes.insert("install_dir".into(), summary.install_dir.clone());
                out.push(PluginDescriptor {
                    name: summary.plugin_id,
                    version: summary.version,
                    state: if summary.enabled {
                        "Active".into()
                    } else {
                        "Disabled".into()
                    },
                    tier: "normal".into(),
                    removable: true,
                    loaded: summary.enabled,
                    source_dir: Some(summary.install_dir),
                    error: None,
                    category: "asset".into(),
                    description: if summary.description.is_empty() {
                        format!("资产插件（命名空间前缀：{}:）", ap.plugin_id)
                    } else {
                        summary.description
                    },
                    interfaces,
                    attributes,
                    // 资产插件不是 ZPF 多语言插件，仅保留来源标记，其余 ZPF v2 字段置空
                    origin: Some(summary.origin.clone()),
                    loader: None,
                    trust_level: None,
                    spec: None,
                });
            }
        }
        out.sort_by(|a, b| {
            let tier_ord = |t: &str| if t == "core" { 0 } else { 1 };
            tier_ord(&a.tier)
                .cmp(&tier_ord(&b.tier))
                .then_with(|| a.category.cmp(&b.category))
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    /// 运行期热加载普通插件，并自动同步运行时配置与广播刷新事件。
    pub async fn svc_load_plugin(&self, name: &str) -> Result<Vec<PluginDescriptor>, String> {
        self.zpf_host
            .load_plugin(name)
            .await
            .map_err(|e| e.to_string())?;
        let _ = crate::state::sync_loaded_runtime_configs(&self.store, &self.zpf_host);
        let plugins = self.svc_list_plugins();
        let _ = self.event_tx.send(crate::state::WorkbenchEvent {
            event: "zeroflow://plugins-changed".into(),
            payload: serde_json::json!({ "action": "loaded", "plugin": name }),
        });
        Ok(plugins)
    }

    /// 运行期热卸载普通插件（核心必须插件由宿主硬性拒绝），卸载后刷新运行时视图与事件总线。
    pub async fn svc_unload_plugin(&self, name: &str) -> Result<Vec<PluginDescriptor>, String> {
        self.zpf_host
            .unload_plugin(name)
            .await
            .map_err(|e| e.to_string())?;
        let plugins = self.svc_list_plugins();
        let _ = self.event_tx.send(crate::state::WorkbenchEvent {
            event: "zeroflow://plugins-changed".into(),
            payload: serde_json::json!({ "action": "unloaded", "plugin": name }),
        });
        Ok(plugins)
    }

    /// 从磁盘插件目录安装并立即热加载普通插件。
    pub async fn svc_install_plugin(&self, source_dir: &str) -> Result<Vec<PluginDescriptor>, String> {
        let trimmed = source_dir.trim();
        if trimmed.is_empty() {
            return Err("插件目录路径不能为空".into());
        }
        let desc = self
            .zpf_host
            .install_plugin_from_dir(Path::new(trimmed))
            .await
            .map_err(|e| e.to_string())?;
        let _ = crate::state::sync_loaded_runtime_configs(&self.store, &self.zpf_host);
        let plugins = self.svc_list_plugins();
        let _ = self.event_tx.send(crate::state::WorkbenchEvent {
            event: "zeroflow://plugins-changed".into(),
            payload: serde_json::json!({ "action": "installed", "plugin": desc.name }),
        });
        Ok(plugins)
    }

    /// 彻底移除普通插件（先热卸载，再删除插件目录；核心必须插件禁止操作）。
    pub async fn svc_uninstall_plugin(&self, name: &str) -> Result<Vec<PluginDescriptor>, String> {
        self.zpf_host
            .uninstall_plugin(name)
            .await
            .map_err(|e| e.to_string())?;
        let plugins = self.svc_list_plugins();
        let _ = self.event_tx.send(crate::state::WorkbenchEvent {
            event: "zeroflow://plugins-changed".into(),
            payload: serde_json::json!({ "action": "uninstalled", "plugin": name }),
        });
        Ok(plugins)
    }

    /// 查询宿主当前生效的安全策略状态（含环境变量与系统策略文件锁定信息）。
    pub fn svc_get_security_policy_status(&self) -> zf_host::SecurityPolicyStatus {
        self.zpf_host.security_policy_status()
    }

    /// 通过 ZPF v2 统一安装管线安装插件 Spec（支持权限审批与 Cargo 编译确认暂停态）。
    pub async fn svc_install_plugin_spec(
        &self,
        req: InstallPluginSpecInput,
    ) -> Result<InstallPluginServiceResult, String> {
        let host_req = zf_host::InstallPluginRequest {
            spec: req.spec,
            approve_permissions: req.approve_permissions,
            confirm_cargo_build: req.confirm_cargo_build,
            trust_store_path: None,
        };
        match self
            .zpf_host
            .install_plugin_spec(&host_req)
            .await
            .map_err(|e| e.to_string())?
        {
            InstallPluginOutcome::Installed {
                plugin,
                locked_origin,
            } => {
                let _ = crate::state::sync_loaded_runtime_configs(&self.store, &self.zpf_host);
                let plugins = self.svc_list_plugins();
                let _ = self.event_tx.send(crate::state::WorkbenchEvent {
                    event: "zeroflow://plugins-changed".into(),
                    payload: serde_json::json!({
                        "action": "installed",
                        "plugin": plugin.name,
                        "origin": locked_origin,
                    }),
                });
                Ok(InstallPluginServiceResult::Installed {
                    plugin,
                    locked_origin,
                    plugins,
                })
            }
            InstallPluginOutcome::PermissionApprovalRequired {
                plugin_name,
                origin,
                permissions,
            } => Ok(InstallPluginServiceResult::PermissionApprovalRequired {
                plugin_name,
                origin,
                permissions,
            }),
            InstallPluginOutcome::CargoBuildConfirmationRequired {
                crate_name,
                reasons,
            } => Ok(InstallPluginServiceResult::CargoBuildConfirmationRequired {
                crate_name,
                reasons,
            }),
        }
    }

    /// 校验插件目录中 `plugins.lock.json` 记录的全部已锁定插件完整性。
    pub fn svc_verify_plugins_lock(&self) -> Result<(), String> {
        self.zpf_host
            .verify_plugins_lock()
            .map_err(|e| e.to_string())
    }

    /// 列出全部或指定插件已注册的动态扩展点快照（Tool / Command / Hook / WorkflowNode / SettingsSchema）。
    pub fn svc_list_plugin_extensions(
        &self,
        plugin_name: Option<&str>,
    ) -> Vec<zf_host::PluginExtensionSnapshot> {
        if let Some(name) = plugin_name.map(str::trim).filter(|s| !s.is_empty()) {
            self.zpf_host
                .extension_hub()
                .snapshot_plugin(name)
                .into_iter()
                .collect()
        } else {
            self.zpf_host.extension_hub().list_snapshots()
        }
    }

    /// 查询指定插件的声明式设置 Schema 与脱敏配置值（绝不返回任何 `x-secret` 明文）。
    pub fn svc_get_plugin_config(&self, plugin_name: &str) -> Result<PluginConfigViewDto, String> {
        let trimmed = plugin_name.trim();
        if trimmed.is_empty() {
            return Err("插件名称不能为空".into());
        }
        let storage_origin = self
            .zpf_host
            .resolve_plugin_storage_origin(trimmed)
            .map_err(|e| e.to_string())?;
        let cfg_store = self
            .zpf_host
            .plugin_config_store()
            .ok_or_else(|| "插件配置存储未挂载".to_string())?;
        let settings_schema = self
            .zpf_host
            .extension_hub()
            .checked_settings_schema(trimmed)?
            .map(|raw| {
                serde_json::from_str::<serde_json::Value>(&raw)
                    .map_err(|e| format!("解析插件 `{trimmed}` 配置 Schema 失败: {e}"))
            })
            .transpose()?;
        let masked = cfg_store
            .get_masked_config(&storage_origin, trimmed, settings_schema.as_ref())
            .map_err(|e| e.to_string())?;
        Ok(PluginConfigViewDto {
            plugin_name: trimmed.to_string(),
            settings_schema,
            values: masked.values,
            secret_fields_set: masked.secret_fields_set,
            warning: None,
        })
    }

    /// 保存插件配置：加密落盘 `x-secret` 至 `SecretVault`，保持留空/掩码密钥不变并热推送非敏感配置给活跃插件。
    pub async fn svc_save_plugin_config(
        &self,
        input: SavePluginConfigInput,
    ) -> Result<PluginConfigViewDto, String> {
        let trimmed = input.plugin_name.trim();
        if trimmed.is_empty() {
            return Err("插件名称不能为空".into());
        }
        let storage_origin = self
            .zpf_host
            .resolve_plugin_storage_origin(trimmed)
            .map_err(|e| e.to_string())?;
        let cfg_store = self
            .zpf_host
            .plugin_config_store()
            .ok_or_else(|| "插件配置存储未挂载".to_string())?;
        let settings_schema = self
            .zpf_host
            .extension_hub()
            .checked_settings_schema(trimmed)?
            .map(|raw| {
                serde_json::from_str::<serde_json::Value>(&raw)
                    .map_err(|e| format!("解析插件 `{trimmed}` 配置 Schema 失败: {e}"))
            })
            .transpose()?;

        // 若存在 settings_schema.required 约束：已存在的 x-secret 字段在留空或传 SECRET_MASK 时放行以保持原密钥不变
        if let Some(schema) = settings_schema.as_ref() {
            let secret_fields = zf_host::extract_secret_fields(schema);
            let existing_secrets: BTreeSet<String> = if secret_fields.is_empty() {
                BTreeSet::new()
            } else {
                cfg_store
                    .get_masked_config(&storage_origin, trimmed, Some(schema))
                    .map_err(|e| e.to_string())?
                    .secret_fields_set
                    .into_iter()
                    .collect()
            };
            if let Some(req_arr) = schema.get("required").and_then(|v| v.as_array()) {
                let props = schema.get("properties").and_then(|v| v.as_object());
                for item in req_arr {
                    let Some(key) = item.as_str() else {
                        continue;
                    };
                    if secret_fields.contains(key) {
                        let has_new_secret = input
                            .values
                            .get(key)
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| {
                                !s.is_empty()
                                    && s != zf_host::SECRET_MASK
                                    && !s.starts_with(zf_vault::VAULT_SECRET_PREFIX)
                            });
                        if !has_new_secret && !existing_secrets.contains(key) {
                            return Err(format!("插件 `{trimmed}` 缺少必填密钥配置项 `{key}`"));
                        }
                        continue;
                    }
                    let prop_type = props
                        .and_then(|p| p.get(key))
                        .and_then(|d| d.get("type"))
                        .and_then(|t| t.as_str());
                    let missing = match input.values.get(key) {
                        None | Some(serde_json::Value::Null) => true,
                        Some(serde_json::Value::String(s))
                            if prop_type.is_none() || prop_type == Some("string") =>
                        {
                            s.trim().is_empty()
                        }
                        _ => false,
                    };
                    if missing {
                        return Err(format!("插件 `{trimmed}` 缺少必填配置项 `{key}`"));
                    }
                }
            }
        }

        let saved = cfg_store
            .save_config(
                &storage_origin,
                trimmed,
                settings_schema.as_ref(),
                &input.values,
            )
            .map_err(|e| e.to_string())?;
        let warning = match self
            .zpf_host
            .notify_plugin_config_change(trimmed, &saved.config_for_plugin_json)
            .await
        {
            Ok(()) => None,
            Err(err) => Some(format!("配置已保存，但热推送至运行中插件失败：{err}")),
        };
        let _ = self.event_tx.send(crate::state::WorkbenchEvent {
            event: "zeroflow://plugins-changed".into(),
            payload: serde_json::json!({ "action": "config_saved", "plugin": trimmed }),
        });
        Ok(PluginConfigViewDto {
            plugin_name: trimmed.to_string(),
            settings_schema,
            values: saved.masked.values,
            secret_fields_set: saved.masked.secret_fields_set,
            warning,
        })
    }

    /// 列出全部活跃插件声明的斜杠命令。
    pub fn svc_list_plugin_commands(&self) -> Vec<zf_host::IndexedCommand> {
        self.zpf_host.extension_hub().list_commands()
    }

    /// 执行已注册的插件斜杠命令并返回规范化结果。
    pub async fn svc_execute_plugin_command(
        &self,
        input: ExecutePluginCommandInput,
    ) -> Result<ExecutePluginCommandResultDto, String> {
        let raw_cmd = input.command.trim();
        if raw_cmd.is_empty() {
            return Err("插件斜杠命令不能为空".into());
        }
        let indexed = self
            .zpf_host
            .extension_hub()
            .get_command(raw_cmd)
            .ok_or_else(|| format!("未找到已注册的插件斜杠命令 `{raw_cmd}`"))?;
        let ctx_json = serde_json::json!({
            "flow_id": input.flow_id,
            "workspace_id": input.workspace_id,
            "source": "workbench",
        })
        .to_string();
        let output = self
            .zpf_host
            .execute_plugin_command(&indexed.command, &input.args, &ctx_json)
            .await
            .map_err(|e| e.to_string())?;
        Ok(ExecutePluginCommandResultDto {
            command: indexed.command,
            plugin_name: indexed.plugin_name,
            output,
        })
    }

    /// 列出全部活跃插件声明的自定义工作流节点。
    pub fn svc_list_plugin_workflow_nodes(&self) -> Vec<zf_host::IndexedWorkflowNode> {
        self.zpf_host.extension_hub().list_workflow_nodes()
    }

    /// 按 `(order, plugin_name, slot_id)` 升序列出全部已索引的插件 UI 插槽（可选按 `kind` 过滤）。
    pub fn svc_list_plugin_ui_slots(&self, kind: Option<&str>) -> Vec<zf_host::IndexedUiSlot> {
        self.zpf_host.list_plugin_ui_slots(kind)
    }

    /// 渲染指定插件的 L1 声明式 UI 插槽并返回校验后的 JSON 对象。
    pub async fn svc_render_plugin_declarative_ui(
        &self,
        input: RenderPluginUiInput,
    ) -> Result<serde_json::Value, String> {
        let plugin_name = input.plugin_name.trim();
        if plugin_name.is_empty() {
            return Err("插件名称不能为空".into());
        }
        let slot_id = input.slot_id.trim();
        if slot_id.is_empty() {
            return Err("UI 插槽 ID 不能为空".into());
        }
        let ctx_val = if input.context.is_null() {
            serde_json::json!({})
        } else {
            input.context
        };
        let ctx_json = serde_json::to_string(&ctx_val)
            .map_err(|e| format!("序列化 UI 渲染上下文失败: {e}"))?;
        let rendered = self
            .zpf_host
            .render_plugin_declarative_ui(plugin_name, slot_id, &ctx_json)
            .await
            .map_err(|e| e.to_string())?;
        let parsed: serde_json::Value = serde_json::from_str(&rendered).map_err(|e| {
            format!("插件 `{plugin_name}` 声明式 UI 插槽 `{slot_id}` 返回内容不是合法 JSON: {e}")
        })?;
        if !parsed.is_object() {
            return Err(format!(
                "插件 `{plugin_name}` 声明式 UI 插槽 `{slot_id}` 返回内容必须是 JSON 对象"
            ));
        }
        Ok(parsed)
    }

    /// 调用指定插件 UI 插槽动作并返回结构化结果（非 JSON 纯文本自动包装为 `Value::String`）。
    pub async fn svc_invoke_plugin_ui_action(
        &self,
        input: InvokePluginUiActionInput,
    ) -> Result<InvokePluginUiActionResultDto, String> {
        let plugin_name = input.plugin_name.trim();
        if plugin_name.is_empty() {
            return Err("插件名称不能为空".into());
        }
        let slot_id = input.slot_id.trim();
        if slot_id.is_empty() {
            return Err("UI 插槽 ID 不能为空".into());
        }
        if input.action_id.trim().is_empty() {
            return Err("UI 动作标识不能为空".into());
        }
        let payload_val = if input.payload.is_null() {
            serde_json::json!({})
        } else {
            input.payload
        };
        let ctx_val = if input.context.is_null() {
            serde_json::json!({})
        } else {
            input.context
        };
        let payload_json = serde_json::to_string(&payload_val)
            .map_err(|e| format!("序列化 UI 动作载荷失败: {e}"))?;
        let ctx_json = serde_json::to_string(&ctx_val)
            .map_err(|e| format!("序列化 UI 动作上下文失败: {e}"))?;
        let raw = self
            .zpf_host
            .invoke_plugin_ui_action(
                plugin_name,
                slot_id,
                &input.action_id,
                &payload_json,
                &ctx_json,
            )
            .await
            .map_err(|e| e.to_string())?;
        let result = serde_json::from_str::<serde_json::Value>(&raw)
            .unwrap_or(serde_json::Value::String(raw));
        Ok(InvokePluginUiActionResultDto {
            plugin_name: plugin_name.to_string(),
            slot_id: slot_id.to_string(),
            action_id: input.action_id,
            result,
        })
    }

    /// 解析并安全读取已注册 L2 `iframe` 插件的 `ui/` 静态资产（错误消息严格脱敏，不泄露宿主机绝对路径）。
    pub fn svc_resolve_plugin_ui_asset(
        &self,
        plugin_slug: &str,
        rel_path: &str,
    ) -> Result<zf_host::ResolvedPluginUiAsset, String> {
        self.zpf_host
            .resolve_plugin_ui_asset(plugin_slug, rel_path)
            .map_err(|e| sanitize_plugin_ui_asset_error(&e.to_string()))
    }

    /// 解析并编码 L2 `iframe` 插件的 `ui/` 静态资产为 Base64 DTO（供 Remote RPC 透传）。
    pub fn svc_resolve_plugin_ui_asset_dto(
        &self,
        plugin_slug: &str,
        rel_path: &str,
    ) -> Result<PluginUiAssetDto, String> {
        let asset = self.svc_resolve_plugin_ui_asset(plugin_slug, rel_path)?;
        Ok(PluginUiAssetDto {
            plugin_name: asset.plugin_name,
            plugin_slug: asset.plugin_slug,
            content_type: asset.content_type.to_string(),
            body_base64: encode_base64(&asset.bytes),
            allowed_net_hosts: asset.allowed_net_hosts,
        })
    }

    /// 返回 `$ZEROFLOW_HOME/bundles` 组合包持久化存储实例。
    fn bundle_store(&self) -> zf_host::BundleStore {
        zf_host::BundleStore::new(self.data_dir.join("bundles"))
    }

    /// 按 ID 升序列出全部已保存的 `zf.bundle` 环境组合包。
    pub fn svc_list_plugin_bundles(&self) -> Result<Vec<zf_host::SavedBundleRecord>, String> {
        self.bundle_store().list().map_err(|e| e.to_string())
    }

    /// 将当前宿主的普通插件、脱敏非敏感配置（自动剥离全部 `x-secret` 与 `vault:`）及可选资产包导出为 TOML 配方。
    pub fn svc_export_plugin_bundle(
        &self,
        input: ExportPluginBundleInput,
    ) -> Result<ExportPluginBundleResultDto, String> {
        let asset_packages = if input.include_asset_packages {
            self.store
                .list_asset_plugins()
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|rec| zf_host::BundleAssetRef {
                    id: rec.plugin_id,
                    version: Some(rec.version),
                    source: None,
                    enabled: rec.enabled,
                })
                .collect()
        } else {
            Vec::new()
        };
        let (manifest, toml_content) = zf_host::export_current_bundle(
            &self.zpf_host,
            &input.id,
            &input.name,
            &input.version,
            &input.description,
            input.author.as_deref(),
            asset_packages,
        )
        .map_err(|e| e.to_string())?;
        Ok(ExportPluginBundleResultDto {
            manifest,
            toml_content,
        })
    }

    /// 解析并按安全门禁应用 `zf.bundle` 组合包（绝不绕过 `SecurityPolicy`，严禁接受外部 `trust_store_path`）。
    pub async fn svc_apply_plugin_bundle(
        &self,
        input: ApplyPluginBundleInput,
    ) -> Result<zf_host::BundleApplyOutcome, String> {
        let manifest =
            zf_host::parse_bundle_manifest(&input.bundle_content).map_err(|e| e.to_string())?;
        let installed_asset_ids: BTreeSet<String> = self
            .store
            .list_asset_plugins()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|rec| rec.plugin_id)
            .collect();
        let opts = zf_host::BundleApplyOptions {
            profile: input.profile,
            approve_permissions: input.approve_permissions,
            confirm_cargo_build: input.confirm_cargo_build,
            trust_store_path: None,
        };
        let outcome = zf_host::apply_bundle(
            &self.zpf_host,
            &self.bundle_store(),
            manifest,
            &opts,
            &installed_asset_ids,
        )
        .await
        .map_err(|e| e.to_string())?;

        let has_applied = outcome
            .plugin_results
            .iter()
            .any(|r| matches!(r, zf_host::BundlePluginApplyStatus::Applied { .. }));
        if has_applied || !outcome.requires_confirmation {
            let _ = crate::state::sync_loaded_runtime_configs(&self.store, &self.zpf_host);
            let _ = self.event_tx.send(crate::state::WorkbenchEvent {
                event: "zeroflow://plugins-changed".into(),
                payload: serde_json::json!({
                    "action": "bundle_applied",
                    "bundle_id": outcome.bundle_id,
                    "profile": outcome.active_profile,
                }),
            });
        }
        Ok(outcome)
    }

    /// 在已保存组合包的 Profile 之间热切换普通插件启停与非敏感配置覆盖（硬保护核心静态插件）。
    pub async fn svc_switch_bundle_profile(
        &self,
        input: SwitchBundleProfileInput,
    ) -> Result<zf_host::BundleSwitchOutcome, String> {
        let outcome = zf_host::switch_bundle_profile(
            &self.zpf_host,
            &self.bundle_store(),
            &input.bundle_id,
            input.profile.as_deref(),
        )
        .await
        .map_err(|e| e.to_string())?;
        let _ = crate::state::sync_loaded_runtime_configs(&self.store, &self.zpf_host);
        let _ = self.event_tx.send(crate::state::WorkbenchEvent {
            event: "zeroflow://plugins-changed".into(),
            payload: serde_json::json!({
                "action": "bundle_profile_switched",
                "bundle_id": outcome.bundle_id,
                "profile": outcome.active_profile,
            }),
        });
        Ok(outcome)
    }

    pub fn svc_list_runtime_configs(&self) -> Result<Vec<RuntimeViewDto>, String> {
        let configs = self.store.list_runtime_configs().map_err(|e| e.to_string())?;
        Ok(configs
            .into_iter()
            .filter(|c| self.zpf_host.runtime_adapter(&c.adapter_id).is_ok())
            .map(runtime_record_to_view)
            .filter(is_runtime_supported_on_machine)
            .collect())
    }

    pub async fn svc_scan_runtime(&self, runtime_id: &str) -> Result<RuntimeViewDto, String> {
        let mut cfg = self
            .store
            .get_runtime_config(runtime_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到运行时配置 `{runtime_id}`"))?;
        self.scan_single_runtime_cfg(&mut cfg).await?;
        Ok(runtime_record_to_view(cfg))
    }

    pub async fn svc_scan_local_runtimes(&self) -> Result<Vec<RuntimeViewDto>, String> {
        let mut configs: Vec<RuntimeConfigRecord> = self
            .store
            .list_runtime_configs()
            .map_err(|e| e.to_string())?
            .into_iter()
            .filter(|c| self.zpf_host.runtime_adapter(&c.adapter_id).is_ok())
            .collect();
        for cfg in &mut configs {
            let _ = self.scan_single_runtime_cfg(cfg).await;
        }
        Ok(configs
            .into_iter()
            .map(runtime_record_to_view)
            .filter(is_runtime_supported_on_machine)
            .collect())
    }

    async fn scan_single_runtime_cfg(&self, cfg: &mut RuntimeConfigRecord) -> Result<(), String> {
        let env_pairs: Vec<EnvPair> = cfg
            .env
            .iter()
            .map(|(k, v)| EnvPair {
                key: k.clone(),
                value: v.clone(),
            })
            .collect();
        let info = self
            .zpf_host
            .probe_runtime_with_config(&cfg.adapter_id, cfg.binary_path.clone(), env_pairs)
            .await
            .map_err(|e| e.to_string())?;
        let dto: RuntimeInfoDto = info.into();
        let now = Utc::now().to_rfc3339();
        cfg.last_scanned_at = Some(now.clone());
        cfg.updated_at = now;
        if cfg.default_model.is_none() && !dto.models.is_empty() {
            if let Some(m) = dto
                .models
                .iter()
                .find(|m| m.is_default)
                .or(dto.models.first())
            {
                cfg.default_model = Some(m.id.clone());
                if cfg.default_reasoning_effort.is_none() {
                    cfg.default_reasoning_effort = m.default_reasoning_effort.clone();
                }
            }
        }
        cfg.cached_scan_json = serde_json::to_string(&dto).ok();
        self.store
            .upsert_runtime_config(cfg)
            .map_err(|e| e.to_string())
    }

    pub async fn svc_save_runtime_config(
        &self,
        input: RuntimeConfigInput,
    ) -> Result<RuntimeViewDto, String> {
        let mut cfg = self
            .store
            .get_runtime_config(&input.runtime_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("未找到运行时配置 `{}`", input.runtime_id))?;
        if let Some(dn) = input.display_name {
            if !dn.trim().is_empty() {
                cfg.display_name = dn.trim().to_string();
            }
        }
        cfg.enabled = input.enabled;
        cfg.binary_path = input.binary_path.filter(|s| !s.trim().is_empty());
        cfg.default_model = input.default_model.filter(|s| !s.trim().is_empty());
        cfg.default_reasoning_effort = input
            .default_reasoning_effort
            .filter(|s| !s.trim().is_empty());
        cfg.env = input.env;
        cfg.extra_args = input
            .extra_args
            .into_iter()
            .filter(|a| !a.trim().is_empty())
            .collect();
        cfg.updated_at = Utc::now().to_rfc3339();
        self.store
            .upsert_runtime_config(&cfg)
            .map_err(|e| e.to_string())?;
        if input.rescan && cfg.enabled {
            self.scan_single_runtime_cfg(&mut cfg).await?;
        }
        Ok(runtime_record_to_view(cfg))
    }

    pub fn svc_update_workspace_config(
        &self,
        input: WorkspaceConfigInput,
    ) -> Result<WorkspaceRecord, String> {
        let mut ws = self
            .store
            .get_workspace(&input.workspace_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("工作空间 `{}` 不存在", input.workspace_id))?;
        if !input.name.trim().is_empty() {
            ws.name = input.name.trim().to_string();
        }
        // 工作区不再配置默认运行时与模型（统一在发起会话时选择），清空历史遗留值避免误用
        ws.default_model = None;
        ws.default_reasoning_effort = None;
        ws.max_concurrency = input.max_concurrency.max(1);
        ws.skills = dedup_vec(input.skills);
        let mut mcps = vec![zf_contracts::CORE_UI_MCP_ID.to_string()];
        for m in input.mcps {
            if m != "zeroflow-core" && !mcps.contains(&m) {
                mcps.push(m);
            }
        }
        ws.mcps = mcps;
        ws.hooks = dedup_vec(input.hooks);
        let mut cli = vec!["zf".to_string()];
        for c in input.cli_tools {
            if !cli.contains(&c) {
                cli.push(c);
            }
        }
        ws.cli_tools = cli;
        ws.env = input.env;
        self.store
            .upsert_workspace(&ws)
            .map_err(|e| e.to_string())?;

        let vault = ArtifactVault::new(&ws.root_path, self.store.clone());
        let _ = vault.init_workspace(&WorkspaceToml {
            schema: 1,
            workspace_id: ws.id.clone(),
            name: ws.name.clone(),
            default_runtime: ws.default_runtime.clone(),
            default_model: ws.default_model.clone(),
            default_reasoning_effort: ws.default_reasoning_effort.clone(),
            max_concurrency: ws.max_concurrency,
            skills: ws.skills.clone(),
            mcps: ws.mcps.clone(),
            hooks: ws.hooks.clone(),
            cli_tools: ws.cli_tools.clone(),
        });
        Ok(ws)
    }

    pub fn svc_list_agents(&self) -> Result<Vec<AgentProfileRecord>, String> {
        self.store.list_agents().map_err(|e| e.to_string())
    }

    pub fn svc_save_agent(&self, input: AgentProfileInput) -> Result<AgentProfileRecord, String> {
        let id = input.id.trim().to_string();
        if id.is_empty() {
            return Err("Agent ID 不能为空".into());
        }
        let existing = self.store.get_agent(&id).map_err(|e| e.to_string())?;
        if let Some(ref ex) = existing {
            if ex.source == "builtin" {
                return Err(format!(
                    "核心内置智能体 `{}` 为只读，不可直接编辑；请派生副本为本地自定义智能体",
                    ex.id
                ));
            }
            if ex.readonly || ex.source == "plugin" || ex.plugin_id.is_some() {
                return Err(format!(
                    "插件导入的智能体 `{}` 为只读，不可直接编辑；请派生副本为本地自定义智能体",
                    ex.id
                ));
            }
        } else if id.contains(':') {
            return Err("自定义智能体 ID 不能包含命名空间分隔符 `:`（该符号为资产插件保留）".into());
        }
        let now = Utc::now().to_rfc3339();
        let source = existing
            .as_ref()
            .map(|a| a.source.clone())
            .unwrap_or_else(|| "custom".into());
        let created_at = existing
            .as_ref()
            .map(|a| a.created_at.clone())
            .unwrap_or_else(|| now.clone());

        // 清理空命令的无效 Hook，保留内置功能 Hook（含审计遥测）与自定义命令型 Hook
        let hooks = sanitize_agent_hooks(input.hooks);
        let mut mcps = vec![zf_contracts::CORE_UI_MCP_ID.to_string()];
        for m in input.mcps {
            if m != "zeroflow-core" && !mcps.contains(&m) {
                mcps.push(m);
            }
        }
        let mut cli_tools = vec!["zf".to_string()];
        for c in input.cli_tools {
            if !cli_tools.contains(&c) {
                cli_tools.push(c);
            }
        }

        let rec = AgentProfileRecord {
            id,
            name: input.name.trim().to_string(),
            description: input.description,
            role_kind: if input.role_kind == "orchestrator" {
                "orchestrator".into()
            } else {
                "executor".into()
            },
            source,
            plugin_id: None,
            readonly: false,
            runtime_id: input.runtime_id.filter(|s| !s.trim().is_empty()),
            model_id: input.model_id.filter(|s| !s.trim().is_empty()),
            reasoning_effort: input.reasoning_effort.filter(|s| !s.trim().is_empty()),
            skills: dedup_vec(input.skills),
            mcps,
            hooks,
            cli_tools,
            tools_policy: input.tools_policy,
            env: input.env,
            system_prompt: input.system_prompt,
            created_at,
            updated_at: now,
        };
        self.store.upsert_agent(&rec).map_err(|e| e.to_string())?;
        let _ = sync_agent_to_disk(&self.agents_dir(), &rec);
        let _ = sync_hooks_to_disk(&self.hooks_dir(), &self.store);
        Ok(rec)
    }

    pub fn svc_delete_agent(&self, id: &str) -> Result<(), String> {
        if let Some(existing) = self.store.get_agent(id).map_err(|e| e.to_string())? {
            if existing.source == "builtin" {
                return Err("内置 Agent 不可删除，请使用「恢复默认」".into());
            }
            if existing.readonly || existing.source == "plugin" || existing.plugin_id.is_some() {
                return Err(format!(
                    "插件导入的智能体 `{}` 不可单独删除，请前往「设置 -> 插件」管理所属资产插件",
                    existing.id
                ));
            }
        }
        self.store.delete_agent(id).map_err(|e| e.to_string())?;
        remove_agent_from_disk(&self.agents_dir(), id);
        let _ = sync_hooks_to_disk(&self.hooks_dir(), &self.store);
        Ok(())
    }

    pub fn svc_reset_builtin_agent(&self, id: &str) -> Result<AgentProfileRecord, String> {
        let rec = reset_builtin_agent_from_md(&self.builtins_root, &self.store, id)
            .map_err(|e| e.to_string())?;
        let _ = sync_agent_to_disk(&self.agents_dir(), &rec);
        let _ = sync_hooks_to_disk(&self.hooks_dir(), &self.store);
        Ok(rec)
    }

    pub fn svc_preview_effective_node_config(
        &self,
        input: EffectiveNodeConfigInput,
    ) -> Result<EffectiveNodeConfigDto, String> {
        let ws = match input.workspace_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(ws_id) => self.store.get_workspace(ws_id).map_err(|e| e.to_string())?,
            None => None,
        };
        let norm_agent = input
            .agent_ref
            .as_deref()
            .map(normalize_agent_id)
            .filter(|s| !s.is_empty());
        let agent_rec = match (&input.agent_ref, &norm_agent) {
            (Some(raw), Some(norm)) => self
                .store
                .get_agent(raw.trim())
                .ok()
                .flatten()
                .or_else(|| self.store.get_agent(norm).ok().flatten()),
            _ => None,
        };

        let runtimes = self.store.list_runtime_configs().unwrap_or_default();
        let clean_opt = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        };

        let mut provenance = Vec::new();

        // 1. Runtime resolution: Session < Workflow < Agent < Node（工作区不再配置默认运行时）
        let (explicit_runtime, rt_display, rt_layer, rt_detail) =
            if let Some(rt) = clean_opt(&input.node_runtime) {
                (Some(rt.clone()), rt, "node", "节点显式覆写".to_string())
            } else if let Some(rt) = agent_rec.as_ref().and_then(|a| clean_opt(&a.runtime_id)) {
                (
                    Some(rt.clone()),
                    rt,
                    "agent",
                    format!(
                        "Agent ({})",
                        agent_rec.as_ref().map(|a| a.id.as_str()).unwrap_or("")
                    ),
                )
            } else if let Some(rt) = clean_opt(&input.workflow_runtime) {
                (Some(rt.clone()), rt, "workflow", "工作流共享配置".to_string())
            } else {
                (
                    None,
                    "跟随会话".to_string(),
                    "session",
                    "跟随发起会话所选运行时".to_string(),
                )
            };
        provenance.push(ConfigProvenanceItemDto {
            field: "runtime".into(),
            label: "运行时 Runtime".into(),
            value: rt_display.clone(),
            source_layer: rt_layer.into(),
            source_detail: rt_detail,
        });

        let rt_rec = explicit_runtime
            .as_deref()
            .and_then(|rt| runtimes.iter().find(|r| r.runtime_id == rt));

        // 2. Model resolution: Session / RuntimeDefault < Workflow < Agent < Node
        let (model, m_layer, m_detail) = if let Some(m) = clean_opt(&input.node_model) {
            (Some(m), "node", "节点显式覆写".to_string())
        } else if let Some(m) = agent_rec.as_ref().and_then(|a| clean_opt(&a.model_id)) {
            (
                Some(m),
                "agent",
                format!(
                    "Agent ({})",
                    agent_rec.as_ref().map(|a| a.id.as_str()).unwrap_or("")
                ),
            )
        } else if let Some(m) = clean_opt(&input.workflow_model) {
            (Some(m), "workflow", "工作流共享配置".to_string())
        } else if let Some(ref rt) = explicit_runtime {
            if let Some(m) = rt_rec.and_then(|r| clean_opt(&r.default_model)) {
                (Some(m), "runtime", format!("运行时 {} 默认", rt))
            } else {
                (None, "runtime", "跟随 Runtime CLI 默认".to_string())
            }
        } else {
            (None, "session", "跟随发起会话所选模型".to_string())
        };
        provenance.push(ConfigProvenanceItemDto {
            field: "model".into(),
            label: "模型 Model".into(),
            value: model.clone().unwrap_or_else(|| {
                if explicit_runtime.is_some() {
                    "Runtime CLI 默认".into()
                } else {
                    "跟随会话".into()
                }
            }),
            source_layer: m_layer.into(),
            source_detail: m_detail,
        });

        // 3. Reasoning effort resolution
        let (effort, e_layer, e_detail) = if let Some(ef) = clean_opt(&input.node_reasoning_effort)
        {
            (Some(ef), "node", "节点显式覆写".to_string())
        } else if let Some(ef) = agent_rec
            .as_ref()
            .and_then(|a| clean_opt(&a.reasoning_effort))
        {
            (
                Some(ef),
                "agent",
                format!(
                    "Agent ({})",
                    agent_rec.as_ref().map(|a| a.id.as_str()).unwrap_or("")
                ),
            )
        } else if let Some(ef) = clean_opt(&input.workflow_reasoning_effort) {
            (Some(ef), "workflow", "工作流共享配置".to_string())
        } else if let Some(ref rt) = explicit_runtime {
            if let Some(ef) = rt_rec.and_then(|r| clean_opt(&r.default_reasoning_effort)) {
                (Some(ef), "runtime", format!("运行时 {} 默认", rt))
            } else {
                (None, "runtime", "跟随模型默认".to_string())
            }
        } else {
            (None, "session", "跟随发起会话所选思考等级".to_string())
        };
        provenance.push(ConfigProvenanceItemDto {
            field: "reasoning_effort".into(),
            label: "思考等级".into(),
            value: effort.clone().unwrap_or_else(|| {
                if explicit_runtime.is_some() {
                    "默认".into()
                } else {
                    "跟随会话".into()
                }
            }),
            source_layer: e_layer.into(),
            source_detail: e_detail,
        });
        let runtime = explicit_runtime.unwrap_or_else(|| "跟随会话".to_string());

        // 4. Additive Skills: Core ∪ Workspace ∪ Workflow ∪ Agent ∪ Node
        let mut skills = vec!["zf-core".to_string()];
        let is_orch = agent_rec
            .as_ref()
            .is_some_and(|a| a.role_kind == "orchestrator")
            || norm_agent.as_deref() == Some("orchestrator");
        if is_orch {
            skills.push("zf-orchestrator".to_string());
        }
        let mut skill_sources = vec!["Core 必启".to_string()];
        let mut push_skills = |items: &[String], tag: &str| {
            let mut added = 0usize;
            for s in items {
                let t = s.trim();
                if !t.is_empty() && !skills.iter().any(|x| x == t) {
                    skills.push(t.to_string());
                    added += 1;
                }
            }
            if added > 0 {
                skill_sources.push(format!("{tag} +{added}"));
            }
        };
        if let Some(ref w) = ws {
            push_skills(&w.skills, "项目");
        }
        push_skills(&input.workflow_skills, "工作流");
        if let Some(ref a) = agent_rec {
            push_skills(&a.skills, "Agent");
        }
        push_skills(&input.node_skills, "节点覆写");
        provenance.push(ConfigProvenanceItemDto {
            field: "skills".into(),
            label: "启用 Skills".into(),
            value: skills.join(", "),
            source_layer: if !input.node_skills.is_empty() {
                "node"
            } else if agent_rec.as_ref().is_some_and(|a| !a.skills.is_empty()) {
                "agent"
            } else {
                "core"
            }
            .into(),
            source_detail: skill_sources.join(" · "),
        });

        // 5. Additive MCP: zeroflow-ui ∪ Workspace ∪ Workflow ∪ Agent ∪ Node
        let mut mcps = vec![zf_contracts::CORE_UI_MCP_ID.to_string()];
        let mut mcp_sources = vec!["UI 交互必启".to_string()];
        let mut push_mcps = |items: &[String], tag: &str| {
            let mut added = 0usize;
            for m in items {
                let t = m.trim();
                if t == "zeroflow-core" {
                    continue;
                }
                if !t.is_empty() && !mcps.iter().any(|x| x == t) {
                    mcps.push(t.to_string());
                    added += 1;
                }
            }
            if added > 0 {
                mcp_sources.push(format!("{tag} +{added}"));
            }
        };
        if let Some(ref w) = ws {
            push_mcps(&w.mcps, "项目");
        }
        push_mcps(&input.workflow_mcp, "工作流");
        if let Some(ref a) = agent_rec {
            push_mcps(&a.mcps, "Agent");
        }
        push_mcps(&input.node_mcp, "节点覆写");
        provenance.push(ConfigProvenanceItemDto {
            field: "mcp".into(),
            label: "启用 MCP".into(),
            value: mcps.join(", "),
            source_layer: if !input.node_mcp.is_empty() {
                "node"
            } else if agent_rec.as_ref().is_some_and(|a| a.mcps.len() > 1) {
                "agent"
            } else if ws.as_ref().is_some_and(|w| w.mcps.len() > 1) {
                "workspace"
            } else {
                "core"
            }
            .into(),
            source_detail: mcp_sources.join(" · "),
        });

        let hooks = vec![
            "zf-hook-pre-tool".to_string(),
            "zf-hook-session-start".to_string(),
        ];
        provenance.push(ConfigProvenanceItemDto {
            field: "hooks".into(),
            label: "安全钩子 Hooks".into(),
            value: hooks.join(", "),
            source_layer: "core".into(),
            source_detail: "内核强制自动启用（只读金库 + 禁原生Ask）".into(),
        });

        let brief = clean_opt(&input.node_prompt_brief);
        if let Some(ref b) = brief {
            let preview = if b.chars().count() > 64 {
                format!("{}...", b.chars().take(64).collect::<String>())
            } else {
                b.clone()
            };
            provenance.push(ConfigProvenanceItemDto {
                field: "prompt_brief".into(),
                label: "节点任务简报".into(),
                value: preview,
                source_layer: "node".into(),
                source_detail: "节点专属动态指令（支持 {{task.*}} 模板）".into(),
            });
        }

        Ok(EffectiveNodeConfigDto {
            runtime,
            model,
            reasoning_effort: effort,
            agent: input.agent_ref.or(norm_agent),
            skills,
            mcp: mcps,
            hooks,
            prompt_brief: brief,
            provenance,
        })
    }

    pub fn svc_save_shared_skill(
        &self,
        input: SaveSharedSkillInput,
    ) -> Result<SharedSkillRecord, String> {
        let skill_id = sanitize_skill_id(&input.id)?;
        if let Some(existing) = self
            .store
            .get_shared_skill(&skill_id)
            .map_err(|e| e.to_string())?
        {
            if existing.source == "builtin" {
                return Err(format!("`{skill_id}` 为内置核心 Skill，不可直接修改"));
            }
            if existing.source == "plugin" || existing.plugin_id.is_some() {
                return Err(format!("`{skill_id}` 来自资产插件，不可直接修改"));
            }
        }

        let trimmed_body = input.content_md.trim();
        let final_content = if trimmed_body.starts_with("---") {
            input.content_md.clone()
        } else {
            let clean_name = if input.name.trim().is_empty() {
                skill_id.clone()
            } else {
                input.name.trim().to_string()
            };
            let clean_desc = input.description.trim().replace('"', "\\\"");
            format!(
                "---\nname: {clean_name}\ndescription: \"{clean_desc}\"\n---\n\n{}",
                input.content_md
            )
        };

        let dest_dir = self.skills_dir().join(&skill_id);
        fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
        let dest_md = dest_dir.join("SKILL.md");
        fs::write(&dest_md, &final_content).map_err(|e| e.to_string())?;

        let (parsed_name, parsed_desc) = parse_skill_title_and_desc(&skill_id, &final_content);
        let final_name = if input.name.trim().is_empty() {
            parsed_name
        } else {
            input.name.trim().to_string()
        };
        let final_desc = if input.description.trim().is_empty() {
            parsed_desc
        } else {
            input.description.trim().to_string()
        };

        let existing = self
            .store
            .get_shared_skill(&skill_id)
            .map_err(|e| e.to_string())?;
        let now = Utc::now().to_rfc3339();
        let mut tags = dedup_vec(input.tags);
        if tags.is_empty() {
            tags.push("zeroflow".into());
        }
        let rec = SharedSkillRecord {
            id: skill_id,
            name: final_name,
            description: final_desc,
            source: "zeroflow".into(),
            plugin_id: None,
            source_path: Some(dest_md.display().to_string()),
            content_md: final_content,
            tags,
            enabled: true,
            created_at: existing
                .map(|s| s.created_at)
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };
        self.store
            .upsert_shared_skill(&rec)
            .map_err(|e| e.to_string())?;
        Ok(rec)
    }

    pub async fn svc_test_shared_mcp(&self, input: SharedMcpInput) -> Result<McpTestResultDto, String> {
        let start = Instant::now();
        if zf_contracts::is_core_mcp_id(input.id.trim()) {
            return Ok(McpTestResultDto {
                ok: true,
                latency_ms: start.elapsed().as_millis() as u64,
                server_name: Some(zf_contracts::CORE_UI_MCP_ID.into()),
                server_version: Some(env!("CARGO_PKG_VERSION").into()),
                tools: vec![
                    McpDiscoveredToolDto { name: "zf_ask".into(), description: Some("向审批中心发起结构化人类提问".into()) },
                    McpDiscoveredToolDto { name: "zf_review_request".into(), description: Some("主动发起交付件人工审核（Gerrit 评审台）".into()) },
                    McpDiscoveredToolDto { name: "zf_permission_request".into(), description: Some("申请高风险或越界操作许可".into()) },
                ],
                message: "ZeroFlow 极简 UI MCP 服务在线（仅 3 个强 UI 人机阻塞交互工具；编排与交付已全面切换至 zf CLI）".into(),
            });
        }

        if input.transport == "stdio" {
            let cmd_str = input
                .command
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "请填写 stdio 启动命令".to_string())?;
            let probe = tokio::time::timeout(
                Duration::from_secs(7),
                probe_stdio_mcp(cmd_str, &input.args, &input.env),
            )
            .await;
            let latency_ms = start.elapsed().as_millis() as u64;
            match probe {
                Ok(Ok((server_name, server_version, tools))) => Ok(McpTestResultDto {
                    ok: true,
                    latency_ms,
                    server_name,
                    server_version,
                    message: format!("MCP 握手成功，探测到 {} 个工具", tools.len()),
                    tools,
                }),
                Ok(Err(err)) => Ok(McpTestResultDto {
                    ok: false,
                    latency_ms,
                    server_name: None,
                    server_version: None,
                    tools: Vec::new(),
                    message: err,
                }),
                Err(_) => Ok(McpTestResultDto {
                    ok: false,
                    latency_ms,
                    server_name: None,
                    server_version: None,
                    tools: Vec::new(),
                    message: "连接探测超时（7s 内未收到 MCP initialize 响应）".into(),
                }),
            }
        } else {
            let url = input
                .url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "请填写远端 MCP URL".to_string())?;
            let parsed = parse_http_host_port(url);
            let latency_ms = start.elapsed().as_millis() as u64;
            match parsed {
                Some((host, port)) => {
                    let addr = format!("{host}:{port}");
                    match tokio::time::timeout(
                        Duration::from_secs(5),
                        tokio::net::TcpStream::connect(&addr),
                    )
                    .await
                    {
                        Ok(Ok(_stream)) => Ok(McpTestResultDto {
                            ok: true,
                            latency_ms: start.elapsed().as_millis() as u64,
                            server_name: Some(host),
                            server_version: None,
                            tools: Vec::new(),
                            message: format!("网络端点 {addr} 连通正常（{}）", input.transport),
                        }),
                        Ok(Err(e)) => Ok(McpTestResultDto {
                            ok: false,
                            latency_ms: start.elapsed().as_millis() as u64,
                            server_name: None,
                            server_version: None,
                            tools: Vec::new(),
                            message: format!("无法连接端点 {addr}: {e}"),
                        }),
                        Err(_) => Ok(McpTestResultDto {
                            ok: false,
                            latency_ms: start.elapsed().as_millis() as u64,
                            server_name: None,
                            server_version: None,
                            tools: Vec::new(),
                            message: format!("连接端点 {addr} 超时（5s）"),
                        }),
                    }
                }
                None => Ok(McpTestResultDto {
                    ok: false,
                    latency_ms,
                    server_name: None,
                    server_version: None,
                    tools: Vec::new(),
                    message: "URL 格式无效，请以 http:// 或 https:// 开头".into(),
                }),
            }
        }
    }

    pub fn svc_preview_merged_agent_config(
        &self,
        workspace_id: &str,
        agent_id: &str,
    ) -> Result<MergedConfigPreviewDto, String> {
        let eff =
            compute_merged_agent_config(&self.store, &self.builtins_root, workspace_id, agent_id)
                .map_err(|e| e.to_string())?;
        Ok(MergedConfigPreviewDto {
            runtime: eff.runtime,
            model: eff.model,
            reasoning_effort: eff.reasoning_effort,
            agent: eff.agent,
            skills: eff.skills,
            hooks: eff.hooks,
            custom_hooks: eff.custom_hooks,
            mcp: eff.mcp,
            cli: eff.cli,
            env: eff.env,
            disallowed_tools: eff.disallowed_tools,
            tools_policy: eff.tools_policy,
        })
    }

    pub fn svc_list_shared_skills(&self) -> Result<Vec<SharedSkillRecord>, String> {
        let _ = sync_disk_skills_into_store(
            &self.skills_dir(),
            self.agents_home_skills_dir().as_deref(),
            &self.store,
        );
        self.store.list_shared_skills().map_err(|e| e.to_string())
    }

    /// 从目录（含 `SKILL.md`）或单个 `.md` 文件导入 Skill 到 `~/.zeroflow/skills/<id>/`（仅导入管理，不支持编辑）。
    pub fn svc_import_skill_from_path(&self, source_path: &str) -> Result<SharedSkillRecord, String> {
        let src = expand_tilde(source_path.trim());
        if !src.exists() {
            return Err(format!("路径不存在：{}", src.display()));
        }

        let (skill_id, src_dir_opt, skill_md_path) = if src.is_dir() {
            let md = src.join("SKILL.md");
            if !md.is_file() {
                return Err(format!("所选目录缺少 SKILL.md：{}", src.display()));
            }
            let dir_name = src
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::trim)
                .filter(|n| !n.is_empty())
                .ok_or_else(|| "无法解析 Skill 目录名".to_string())?;
            (sanitize_skill_id(dir_name)?, Some(src.clone()), md)
        } else if src.is_file() {
            let fname = src
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let raw_id = if fname.eq_ignore_ascii_case("SKILL.md") {
                src.parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("imported-skill")
            } else {
                src.file_stem()
                    .and_then(|n| n.to_str())
                    .unwrap_or("imported-skill")
            };
            let parent_dir = if fname.eq_ignore_ascii_case("SKILL.md") {
                src.parent().map(Path::to_path_buf)
            } else {
                None
            };
            (sanitize_skill_id(raw_id)?, parent_dir, src.clone())
        } else {
            return Err(format!("不支持的路径类型：{}", src.display()));
        };

        if let Some(existing) = self
            .store
            .get_shared_skill(&skill_id)
            .map_err(|e| e.to_string())?
        {
            if existing.source == "builtin" {
                return Err(format!("`{skill_id}` 为内置协议 Skill，不可覆盖导入"));
            }
        }

        let dest_dir = self.skills_dir().join(&skill_id);
        let same_dir = src_dir_opt
            .as_ref()
            .and_then(|p| p.canonicalize().ok())
            .zip(dest_dir.canonicalize().ok())
            .is_some_and(|(a, b)| a == b);

        if !same_dir {
            if dest_dir.exists() {
                let _ = fs::remove_dir_all(&dest_dir);
            }
            fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
            if let Some(ref sdir) = src_dir_opt {
                copy_dir_recursive(sdir, &dest_dir).map_err(|e| e.to_string())?;
            } else {
                let content = fs::read_to_string(&skill_md_path).map_err(|e| e.to_string())?;
                fs::write(dest_dir.join("SKILL.md"), content).map_err(|e| e.to_string())?;
            }
        }

        let dest_md = dest_dir.join("SKILL.md");
        let content = fs::read_to_string(&dest_md).map_err(|e| e.to_string())?;
        let (name, description) = parse_skill_title_and_desc(&skill_id, &content);
        let now = Utc::now().to_rfc3339();
        let rec = SharedSkillRecord {
            id: skill_id.clone(),
            name,
            description,
            source: "zeroflow".into(),
            plugin_id: None,
            source_path: Some(dest_md.display().to_string()),
            content_md: content,
            tags: vec!["zeroflow".into()],
            enabled: true,
            created_at: now.clone(),
            updated_at: now,
        };
        self.store
            .upsert_shared_skill(&rec)
            .map_err(|e| e.to_string())?;
        Ok(rec)
    }

    pub fn svc_delete_shared_skill(&self, id: &str) -> Result<(), String> {
        let existing = self
            .store
            .get_shared_skill(id)
            .map_err(|e| e.to_string())?;
        if let Some(ref rec) = existing {
            if rec.source == "builtin" {
                return Err("内置协议 Skill 不可删除".into());
            }
            if rec.source == "plugin" || rec.plugin_id.is_some() {
                return Err(format!(
                    "插件自带 Skill `{id}` 不可单独删除，请前往「设置 -> 插件」管理所属资产插件"
                ));
            }
            // 安全移除 ~/.zeroflow/skills/<id> 或 ~/.agents/skills/<id> 对应磁盘目录
            let mut allowed_roots = vec![self.skills_dir()];
            if let Some(agents_dir) = self.agents_home_skills_dir() {
                allowed_roots.push(agents_dir);
            }
            let candidate_dir = rec
                .source_path
                .as_deref()
                .map(PathBuf::from)
                .and_then(|p| {
                    if p.is_dir() {
                        Some(p)
                    } else {
                        p.parent().map(Path::to_path_buf)
                    }
                })
                .unwrap_or_else(|| self.skills_dir().join(id));
            if candidate_dir.is_dir() {
                if let Ok(canon_dir) = candidate_dir.canonicalize() {
                    let is_safe = allowed_roots.iter().any(|root| {
                        root.canonicalize()
                            .ok()
                            .is_some_and(|r| canon_dir != r && canon_dir.starts_with(&r))
                    });
                    if is_safe {
                        fs::remove_dir_all(&canon_dir).map_err(|e| e.to_string())?;
                    }
                }
            }
        }
        self.store
            .delete_shared_skill(id)
            .map_err(|e| e.to_string())
    }

    pub fn svc_scan_local_skills(&self) -> Result<Vec<SharedSkillRecord>, String> {
        let _ = sync_disk_skills_into_store(
            &self.skills_dir(),
            self.agents_home_skills_dir().as_deref(),
            &self.store,
        );
        self.store.list_shared_skills().map_err(|e| e.to_string())
    }

    pub fn svc_list_shared_mcps(&self) -> Result<Vec<SharedMcpRecord>, String> {
        self.store.list_shared_mcps().map_err(|e| e.to_string())
    }

    pub fn svc_save_shared_mcp(&self, input: SharedMcpInput) -> Result<SharedMcpRecord, String> {
        let id = input.id.trim().to_string();
        if id.is_empty() {
            return Err("MCP ID 不能为空".into());
        }
        let existing = self.store.get_shared_mcp(&id).map_err(|e| e.to_string())?;
        if let Some(ref ex) = existing {
            if zf_contracts::is_core_mcp_id(&ex.id) || ex.source == "builtin" {
                return Err(format!(
                    "核心内置 MCP `{id}` 为只读，不可直接编辑；请派生副本为本地自定义 MCP"
                ));
            }
            if ex.source == "plugin" || ex.plugin_id.is_some() {
                return Err(format!(
                    "插件自带 MCP `{id}` 为只读，不可直接编辑；请派生副本为本地自定义 MCP"
                ));
            }
        } else if id.contains(':') {
            return Err("自定义 MCP ID 不能包含命名空间分隔符 `:`（该符号为资产插件保留）".into());
        }
        let now = Utc::now().to_rfc3339();
        let is_builtin = existing
            .as_ref()
            .is_some_and(|m| zf_contracts::is_core_mcp_id(&m.id) || m.source == "builtin");
        let rec = SharedMcpRecord {
            id: id.clone(),
            name: if input.name.trim().is_empty() {
                id
            } else {
                input.name.trim().to_string()
            },
            description: input.description,
            transport: input.transport,
            command: input.command.filter(|s| !s.trim().is_empty()),
            args: input.args,
            url: input.url.filter(|s| !s.trim().is_empty()),
            headers: input.headers,
            env: input.env,
            source: existing
                .as_ref()
                .map(|m| m.source.clone())
                .unwrap_or_else(|| "custom".into()),
            plugin_id: None,
            enabled: if is_builtin { true } else { input.enabled },
            tags: dedup_vec(input.tags),
            created_at: existing
                .map(|m| m.created_at)
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };
        self.store
            .upsert_shared_mcp(&rec)
            .map_err(|e| e.to_string())?;
        let _ = sync_mcps_to_disk(&self.mcp_dir(), &self.store);
        Ok(rec)
    }

    pub fn svc_delete_shared_mcp(&self, id: &str) -> Result<(), String> {
        if zf_contracts::is_core_mcp_id(id) {
            return Err("`zeroflow-ui` 为核心内置 UI 交互 MCP，不可删除".into());
        }
        if let Some(ex) = self.store.get_shared_mcp(id).map_err(|e| e.to_string())? {
            if ex.source == "plugin" || ex.plugin_id.is_some() {
                return Err(format!(
                    "插件自带 MCP `{id}` 不可单独删除，请前往「资产中心 -> 资产包」管理所属资产包"
                ));
            }
        }
        self.store.delete_shared_mcp(id).map_err(|e| e.to_string())?;
        let _ = sync_mcps_to_disk(&self.mcp_dir(), &self.store);
        Ok(())
    }

    pub fn svc_scan_local_mcps(&self) -> Result<Vec<SharedMcpRecord>, String> {
        // 仅同步 ZeroFlow 自身托管目录（绝不在核心 crate 中硬编码任何第三方运行时私有配置路径）
        let _ = sync_mcps_to_disk(&self.mcp_dir(), &self.store);
        self.svc_list_shared_mcps()
    }

    // ========================================================================
    // v4.0 M4: 时光机节点级分叉、Run-to-Playbook、.zfw 多文件包编辑与 AI 编排副驾
    // ========================================================================

    /// 节点级时光机分叉：保留 `from_node_key` 上游全部产物与状态，从分叉点重新推演执行。
    pub async fn svc_fork_flow_from_node(
        &self,
        workspace_id: &str,
        req: &TimeTravelForkRequest,
    ) -> Result<TimeTravelForkOutcome, String> {
        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let outcome = engine.fork_flow_from_node(req).map_err(|e| e.to_string())?;
        self.emit_event("zeroflow://flow-updated", outcome.flow.flow_id.clone());
        Ok(outcome)
    }

    /// Run-to-Playbook：将一次真实工作流运行（可选包含运行期热插拔节点与覆写参数）蒸馏为
    /// 干净、可复用的 `zeroflow/v1` YAML，并可选直接发布到本地工作流市场。
    pub async fn svc_export_flow_as_playbook(
        &self,
        workspace_id: &str,
        flow_id: &str,
        req: &PlaybookExportRequest,
    ) -> Result<PlaybookExportResult, String> {
        let new_id = req.new_id.trim();
        let new_name = req.new_name.trim();
        let new_version = req.new_version.trim();
        if !is_valid_slug(new_id) {
            return Err(format!(
                "Playbook ID `{new_id}` 格式非法，请使用小写字母、数字、连字符或下划线"
            ));
        }
        if new_name.is_empty() {
            return Err("Playbook 名称不能为空".into());
        }
        if new_version.is_empty() {
            return Err("Playbook 版本号不能为空（例如 1.0.0）".into());
        }

        let (engine, _) = self
            .get_workspace_services(workspace_id)
            .await
            .map_err(|e| e.to_string())?;
        let store = engine.store();
        let flow = store.get_flow(flow_id).map_err(|e| e.to_string())?;
        let mut wf = parse_workflow_yaml(&flow.workflow_yaml).map_err(|e| e.to_string())?;

        wf.id = new_id.to_string();
        wf.name = new_name.to_string();
        wf.version = new_version.to_string();
        if !req.description.trim().is_empty() {
            wf.description = Some(req.description.trim().to_string());
        } else if wf.description.is_none() {
            wf.description = Some(format!("由历史运行 `{flow_id}` 沉淀的可复用 Playbook"));
        }

        if req.include_runtime_patches {
            let nodes = store.list_nodes(flow_id).map_err(|e| e.to_string())?;
            let edges = store.list_edges(flow_id).map_err(|e| e.to_string())?;

            // 1. 同步顶层节点的真实运行时覆写与运行期热插拔的新节点
            let existing_ids: BTreeSet<String> = wf.nodes.iter().map(|n| n.id.clone()).collect();
            for rec in &nodes {
                if rec.parent_node_key.is_some() {
                    continue;
                }
                if let Some(spec) = wf.nodes.iter_mut().find(|n| n.id == rec.node_id) {
                    if !matches!(spec.kind, NodeKind::Start | NodeKind::End) {
                        if let Some(ref ag) = rec.agent_id {
                            if !ag.trim().is_empty() {
                                spec.agent = Some(ag.clone());
                            }
                        }
                        if let Some(ref rt) = rec.runtime_id {
                            if !rt.trim().is_empty() {
                                spec.runtime = Some(rt.clone());
                            }
                        }
                        if let Some(ref md) = rec.model_id {
                            if !md.trim().is_empty() {
                                spec.model = Some(md.clone());
                            }
                        }
                    }
                } else if !existing_ids.contains(&rec.node_id) && is_valid_slug(&rec.node_id) {
                    let kind = match rec.kind.as_str() {
                        "workflow" => NodeKind::Workflow,
                        "start" => NodeKind::Start,
                        "end" => NodeKind::End,
                        _ => NodeKind::Task,
                    };
                    let new_spec = NodeSpec {
                        id: rec.node_id.clone(),
                        order: wf.nodes.len() as u32,
                        name: rec.title.clone(),
                        kind,
                        dynamic: rec.is_dynamic,
                        outputs: if rec.outputs.is_empty() {
                            default_outputs_for_kind(kind)
                        } else {
                            rec.outputs.clone()
                        },
                        agent: rec.agent_id.clone(),
                        runtime: rec.runtime_id.clone(),
                        model: rec.model_id.clone(),
                        ..Default::default()
                    };
                    if let Some(end_pos) = wf.nodes.iter().position(|n| n.kind == NodeKind::End) {
                        wf.nodes.insert(end_pos, new_spec);
                    } else {
                        wf.nodes.push(new_spec);
                    }
                }
            }

            // 2. 补齐顶层运行期热插拔产生的连线
            let final_ids: BTreeSet<String> = wf.nodes.iter().map(|n| n.id.clone()).collect();
            let mut existing_edge_pairs: BTreeSet<(String, String, String)> = wf
                .edges
                .iter()
                .map(|e| (e.source.clone(), e.source_output.clone(), e.target.clone()))
                .collect();
            for edge in &edges {
                if edge.scope_node_key.is_some() {
                    continue;
                }
                if final_ids.contains(&edge.source_key) && final_ids.contains(&edge.target_key) {
                    let key = (
                        edge.source_key.clone(),
                        edge.source_output.clone(),
                        edge.target_key.clone(),
                    );
                    if existing_edge_pairs.insert(key) {
                        wf.edges.push(EdgeSpec {
                            id: edge.edge_id.clone(),
                            source: edge.source_key.clone(),
                            source_output: edge.source_output.clone(),
                            target: edge.target_key.clone(),
                            label: edge.label.clone(),
                        });
                    }
                }
            }
        }

        validate_workflow(&wf).map_err(|e| format!("沉淀的 Playbook 未通过静态校验: {e}"))?;
        let workflow_yaml = serialize_workflow_yaml(&wf).map_err(|e| e.to_string())?;
        let node_count = wf.nodes.len();
        let edge_count = wf.edges.len();

        let (published_id, published_version) = if req.publish_to_market {
            let entry = self.svc_market_publish_from_yaml(MarketPublishParams {
                id: new_id,
                name: new_name,
                version: new_version,
                description: wf.description.as_deref().unwrap_or(""),
                tags: req.tags.clone(),
                workflow_yaml: &workflow_yaml,
                layout_json: None,
            })?;
            (Some(entry.id), Some(entry.version))
        } else {
            (None, None)
        };

        Ok(PlaybookExportResult {
            workflow_yaml,
            node_count,
            edge_count,
            published_id,
            published_version,
        })
    }

    fn resolve_package_dir(
        &self,
        id: &str,
        version: &str,
    ) -> Result<(zf_market::WorkflowPackageManifest, PathBuf, bool), String> {
        let (ns_opt, _) = zf_contracts::split_namespaced_id(id.trim());
        let pkg_lookup_id = ns_opt.unwrap_or(id.trim());
        let ver_opt = if version.is_empty() || version == "latest" {
            None
        } else {
            Some(version)
        };
        let (manifest, pkg_dir) = self
            .market
            .ensure_installed_persistent(pkg_lookup_id, ver_opt, &self.workflows_dir())
            .map_err(|e| e.to_string())?;
        let is_registered_plugin = self
            .store
            .get_asset_plugin(&manifest.id)
            .ok()
            .flatten()
            .is_some();
        let readonly = is_registered_plugin
            || ns_opt.is_some()
            || self.is_builtin_workflow_id(&manifest.id)?
            || manifest.tags.iter().any(|t| t == "builtin" || t == "official");
        Ok((manifest, pkg_dir, readonly))
    }

    fn repack_installed_package(&self, pkg_dir: &Path) -> Result<CatalogEntry, String> {
        let (manifest, _) =
            zf_market::validate_workflow_package_dir(pkg_dir).map_err(|e| e.to_string())?;
        let zfw_out = std::env::temp_dir().join(format!(
            "zf-repack-{}-{}-{}.zfw",
            manifest.id,
            manifest.version,
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let pack_res = (|| -> Result<CatalogEntry, String> {
            pack_workflow_dir(pkg_dir, &zfw_out).map_err(|e| e.to_string())?;
            let entry = self
                .market
                .publish_archive(&zfw_out)
                .map_err(|e| e.to_string())?;
            let _ = self.market.install_persistent(
                &entry.id,
                &entry.version,
                &self.workflows_dir(),
            );
            Ok(entry)
        })();
        let _ = fs::remove_file(&zfw_out);
        pack_res
    }

    /// 列出 `.zfw` 工作流包内的多文件资产树（`workflow.zf.yaml` / `zfw.toml` / `agents/` / `skills/` / `templates/`）。
    pub fn svc_market_list_package_files(
        &self,
        id: &str,
        version: &str,
    ) -> Result<Vec<PackageFileEntry>, String> {
        let (_, pkg_dir, readonly) = self.resolve_package_dir(id, version)?;
        let mut entries = Vec::new();
        collect_package_files_recursive(&pkg_dir, &pkg_dir, readonly, &mut entries)?;
        entries.sort_by(|a, b| {
            package_category_rank(&a.category)
                .cmp(&package_category_rank(&b.category))
                .then_with(|| a.rel_path.cmp(&b.rel_path))
        });
        Ok(entries)
    }

    /// 读取 `.zfw` 工作流包内指定相对路径的文本文件内容。
    pub fn svc_market_read_package_file(
        &self,
        id: &str,
        version: &str,
        rel_path: &str,
    ) -> Result<PackageFileContent, String> {
        let norm = rel_path.trim().replace('\\', "/");
        if !is_safe_rel_path(&norm) {
            return Err(format!("非法相对路径：`{rel_path}`"));
        }
        let (entry, pkg_dir, readonly) = self.resolve_package_dir(id, version)?;
        let full = pkg_dir.join(&norm);
        if !full.is_file() {
            return Err(format!("工作流包内不存在文件 `{norm}`"));
        }
        let content = fs::read_to_string(&full)
            .map_err(|e| format!("读取 `{norm}` 失败（仅支持 UTF-8 文本资产）: {e}"))?;
        Ok(PackageFileContent {
            id: entry.id,
            version: entry.version,
            rel_path: norm,
            content,
            readonly,
        })
    }

    /// 保存或新增 `.zfw` 自定义工作流包内资产文件，执行完整性与 DSL/Agent 校验并原子重新打包发布 `.zfw`。
    pub fn svc_market_save_package_file(
        &self,
        id: &str,
        version: &str,
        rel_path: &str,
        content: &str,
    ) -> Result<CatalogEntry, String> {
        let norm = rel_path.trim().replace('\\', "/");
        if !is_safe_rel_path(&norm) {
            return Err(format!("非法相对路径：`{rel_path}`"));
        }
        if matches!(norm.as_str(), "CHECKSUMS.blake3" | "SIGNATURE.toml") {
            return Err(format!("安全校验文件 `{norm}` 由打包器自动生成，禁止手动修改"));
        }
        let (_, pkg_dir, readonly) = self.resolve_package_dir(id, version)?;
        if readonly {
            return Err(format!(
                "内置工作流 `{id}` 为只读包，请先在编排工坊中「另存为自定义工作流」后再编辑其包内资产"
            ));
        }

        let full = pkg_dir.join(&norm);
        let prev_bytes = if full.is_file() {
            Some(fs::read(&full).map_err(|e| e.to_string())?)
        } else {
            None
        };
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&full, content.as_bytes()).map_err(|e| e.to_string())?;

        match self.repack_installed_package(&pkg_dir) {
            Ok(updated) => Ok(updated),
            Err(err) => {
                // 校验/打包失败时原子回滚，确保工作流包不被破坏
                match prev_bytes {
                    Some(old) => {
                        let _ = fs::write(&full, old);
                    }
                    None => {
                        let _ = fs::remove_file(&full);
                    }
                }
                Err(format!("保存失败并已自动回滚：{err}"))
            }
        }
    }

    /// 删除 `.zfw` 自定义工作流包内非核心资产文件并重新打包。
    pub fn svc_market_delete_package_file(
        &self,
        id: &str,
        version: &str,
        rel_path: &str,
    ) -> Result<CatalogEntry, String> {
        let norm = rel_path.trim().replace('\\', "/");
        if !is_safe_rel_path(&norm) {
            return Err(format!("非法相对路径：`{rel_path}`"));
        }
        if matches!(
            norm.as_str(),
            "workflow.zf.yaml" | "zfw.toml" | "CHECKSUMS.blake3" | "SIGNATURE.toml"
        ) {
            return Err(format!("核心清单或入口文件 `{norm}` 不可删除"));
        }
        let (_, pkg_dir, readonly) = self.resolve_package_dir(id, version)?;
        if readonly {
            return Err(format!("内置工作流 `{id}` 为只读包，不可删除包内资产"));
        }
        let full = pkg_dir.join(&norm);
        if !full.is_file() {
            return Err(format!("工作流包内不存在文件 `{norm}`"));
        }
        let prev_bytes = fs::read(&full).map_err(|e| e.to_string())?;
        fs::remove_file(&full).map_err(|e| e.to_string())?;
        match self.repack_installed_package(&pkg_dir) {
            Ok(updated) => Ok(updated),
            Err(err) => {
                let _ = fs::write(&full, prev_bytes);
                Err(format!("删除失败（可能仍有节点引用该资产）并已自动回滚：{err}"))
            }
        }
    }

    /// Studio AI Flow Copilot：将自然语言编排需求转化为通过静态 DAG 校验的 `zeroflow/v1` YAML 提案。
    pub async fn svc_studio_copilot_generate(
        &self,
        req: &StudioCopilotRequest,
    ) -> Result<StudioCopilotResult, String> {
        let mut fallback_warnings = Vec::new();
        if req.prefer_llm {
            let candidate_cfg = if let Some(ref rt_id) = req.runtime_id {
                self.store
                    .get_runtime_config(rt_id)
                    .ok()
                    .flatten()
                    .filter(|c| self.zpf_host.runtime_adapter(&c.adapter_id).is_ok())
            } else {
                self.store
                    .list_runtime_configs()
                    .unwrap_or_default()
                    .into_iter()
                    .find(|c| {
                        c.enabled
                            && self.zpf_host.runtime_adapter(&c.adapter_id).is_ok()
                            && c.binary_path.as_deref().is_some_and(|b| !b.trim().is_empty())
                    })
            };

            if let Some(cfg) = candidate_cfg {
                let usage_cb = self.make_copilot_usage_callback();
                match crate::copilot::try_llm_copilot_generate(
                    &self.zpf_host,
                    req,
                    &cfg,
                    Some(&usage_cb),
                )
                .await
                {
                    Ok(res) => return Ok(res),
                    Err(err) => {
                        fallback_warnings.push(format!(
                            "本地运行时 `{}` 推理未就绪，已自动降级为确定性工程编排引擎（{err}）",
                            cfg.runtime_id
                        ));
                    }
                }
            } else {
                fallback_warnings
                    .push("未检测到已就绪的本地 LLM Runtime，已使用确定性工程编排引擎生成提案".into());
            }
        }
        crate::copilot::synthesize_workflow_deterministic(req, fallback_warnings)
    }

    /// 编排助手多轮流式对话（在 ZeroFlow 内置工作区 `$ZEROFLOW_HOME/studio_workspace/` 中运行）。
    pub async fn svc_studio_copilot_chat(
        &self,
        req: &crate::copilot::StudioCopilotChatRequest,
    ) -> Result<crate::copilot::StudioCopilotChatResponse, String> {
        let usage_cb = self.make_copilot_usage_callback();
        crate::copilot::run_studio_copilot_chat(
            &self.data_dir,
            &self.builtins_root,
            &self.store,
            &self.zpf_host,
            &self.signer,
            &self.studio_ipc_endpoint,
            &self.studio_approval_hub,
            &self.event_tx,
            &self.studio_copilot_sessions,
            Some(&usage_cb),
            req,
        )
        .await
    }

    /// 查询编排助手会话历史、活跃流式缓冲、最新提案与待处理提问/权限审批（支持刷新或重启后无损恢复）。
    pub async fn svc_studio_copilot_get_state(
        &self,
        session_id: Option<&str>,
    ) -> Result<crate::copilot::StudioCopilotSessionSnapshot, String> {
        Ok(crate::copilot::get_studio_copilot_state(
            &self.data_dir,
            &self.studio_copilot_sessions,
            session_id,
            Some(&self.studio_approval_hub),
        )
        .await)
    }

    /// 列出编排助手历史会话摘要（可选按 `workflow_id` 过滤）。
    pub async fn svc_studio_copilot_list_sessions(
        &self,
        workflow_id: Option<&str>,
    ) -> Result<Vec<crate::copilot::StudioCopilotSessionSummary>, String> {
        Ok(crate::copilot::list_studio_copilot_sessions(
            &self.data_dir,
            &self.studio_copilot_sessions,
            workflow_id,
        )
        .await)
    }

    /// 重命名编排助手历史会话。
    pub async fn svc_studio_copilot_rename_session(
        &self,
        session_id: &str,
        title: &str,
    ) -> Result<crate::copilot::StudioCopilotSessionSummary, String> {
        crate::copilot::rename_studio_copilot_session(
            &self.data_dir,
            &self.studio_copilot_sessions,
            session_id,
            title,
        )
        .await
    }

    /// 重绑编排助手会话所属工作流（用于新建草稿发布或提案应用到具体工作流后）。
    pub async fn svc_studio_copilot_bind_workflow(
        &self,
        session_id: &str,
        workflow_id: &str,
        workflow_name: Option<&str>,
        entry_key: Option<&str>,
        is_draft: bool,
    ) -> Result<crate::copilot::StudioCopilotSessionSummary, String> {
        crate::copilot::bind_studio_copilot_session_workflow(
            &self.data_dir,
            &self.studio_copilot_sessions,
            session_id,
            workflow_id,
            workflow_name,
            entry_key,
            is_draft,
        )
        .await
    }

    /// 删除指定编排助手历史会话（若正在运行则先中止并取消挂起审批，再移除会话目录）。
    pub async fn svc_studio_copilot_delete_session(&self, session_id: &str) -> Result<(), String> {
        crate::copilot::delete_studio_copilot_session(
            &self.data_dir,
            &self.studio_copilot_sessions,
            &self.studio_approval_hub,
            session_id,
        )
        .await
    }

    /// 提交编排助手独立审批通道的提问回答或权限裁决，立即唤醒挂起的 `zf_ask` / `zf_permission_request`。
    pub fn svc_studio_copilot_submit_approval(
        &self,
        session_id: &str,
        approval_id: &str,
        verdict: zf_contracts::model::ApprovalVerdict,
    ) -> Result<zf_store::ApprovalRecord, String> {
        self.studio_approval_hub
            .submit(session_id, approval_id, verdict)
    }

    /// 中断正在执行的编排助手会话（同时取消其挂起的提问/审批）。
    pub async fn svc_studio_copilot_interrupt(&self, session_id: &str) -> Result<(), String> {
        self.studio_approval_hub.cancel_session(session_id);
        let (cancel_opt, rt_opt) = {
            let map = self.studio_copilot_sessions.lock().await;
            match map.get(session_id) {
                Some(st) => (
                    st.active_cancel.clone(),
                    st.active_runtime_session.clone(),
                ),
                None => (None, None),
            }
        };
        if let Some(cancel) = cancel_opt {
            let _ = cancel.send(true);
        }
        if let Some(rt) = rt_opt {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                rt.interrupt(zpf_sdk::InvokeOpts::default()),
            )
            .await;
        }
        Ok(())
    }

    /// 重置编排助手会话（清理上下文恢复 ID、持久化绑定/历史与临时会话目录）。
    pub async fn svc_studio_copilot_reset(&self, session_id: &str) -> Result<(), String> {
        self.svc_studio_copilot_interrupt(session_id).await?;
        {
            let mut map = self.studio_copilot_sessions.lock().await;
            map.remove(session_id);
        }
        crate::copilot::reset_studio_copilot_session_files(&self.data_dir, session_id);
        let safe_sid = crate::copilot::sanitize_session_id(session_id);
        let dir = self
            .data_dir
            .join("studio_workspace")
            .join("sessions")
            .join(safe_sid);
        if dir.is_dir() {
            let _ = std::fs::remove_dir_all(dir);
        }
        Ok(())
    }
}

fn strip_windows_verbatim_prefix(path: &Path) -> String {
    let s = path.display().to_string();
    #[cfg(windows)]
    {
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return format!(r"\\{rest}");
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return rest.to_string();
        }
    }
    s
}

/// 删除受管目录（如 `.zeroflow/`、宿主真相金库），Windows 下先清除只读文件属性避免删除失败。
fn remove_managed_dir(path: &Path) {
    if !path.exists() {
        return;
    }
    #[cfg(windows)]
    clear_readonly_recursive(path);
    let _ = fs::remove_dir_all(path);
}

#[cfg(windows)]
fn clear_readonly_recursive(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            clear_readonly_recursive(&p);
        }
        if meta.permissions().readonly() {
            let mut perms = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            let _ = fs::set_permissions(&p, perms);
        }
    }
}

fn is_runtime_supported_on_machine(view: &RuntimeViewDto) -> bool {
    match &view.scan {
        Some(scan) => scan.online || scan.binary_path.is_some(),
        None => false,
    }
}

fn sanitize_skill_id(raw: &str) -> Result<String, String> {
    let cleaned = raw.trim();
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.contains('/')
        || cleaned.contains('\\')
        || cleaned.contains("..")
    {
        return Err(format!("非法的 Skill 目录/名称：`{raw}`"));
    }
    Ok(cleaned.to_string())
}

fn runtime_record_to_view(cfg: RuntimeConfigRecord) -> RuntimeViewDto {
    let scan: Option<RuntimeInfoDto> = cfg
        .cached_scan_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok());
    let status = if !cfg.enabled {
        "disabled"
    } else if let Some(ref s) = scan {
        if !s.online {
            "offline"
        } else if !s.authenticated {
            "need_login"
        } else {
            "ready"
        }
    } else {
        "offline"
    }
    .to_string();

    RuntimeViewDto {
        runtime_id: cfg.runtime_id,
        display_name: cfg.display_name,
        adapter_id: cfg.adapter_id,
        enabled: cfg.enabled,
        status,
        binary_path: cfg.binary_path,
        default_model: cfg.default_model,
        default_reasoning_effort: cfg.default_reasoning_effort,
        env: cfg.env,
        extra_args: cfg.extra_args,
        last_scanned_at: cfg.last_scanned_at,
        scan,
    }
}

fn dedup_vec(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim().to_string();
        if !trimmed.is_empty() && !out.contains(&trimmed) {
            out.push(trimmed);
        }
    }
    out
}

fn toml_string_from_fields(val: &impl Serialize) -> String {
    let json = serde_json::to_value(val).unwrap_or_default();
    let id = json.get("id").and_then(|v| v.as_str()).unwrap_or("");
    let name = json.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let version = json
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("1.0.0");
    let publisher = json.get("publisher").and_then(|v| v.as_str()).unwrap_or("");
    let description = json
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let tags = json
        .get("tags")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str())
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    format!(
        "schema = 1\nid = {id:?}\nname = {name:?}\nversion = {version:?}\npublisher = {publisher:?}\ndescription = {description:?}\ntags = [{tags}]\n"
    )
}

fn build_asset_plugin_summary(rec: &zf_store::AssetPluginRecord) -> AssetPluginSummaryDto {
    let pdir = PathBuf::from(&rec.install_dir);
    let (workflow_count, agent_count, skill_count, mcp_count, hook_count, template_count) =
        if pdir.is_dir() {
            match zf_market::inspect_asset_plugin_dir(&pdir) {
                Ok(loaded) => (
                    loaded.workflows.len(),
                    loaded.agents.len(),
                    loaded.skills.len(),
                    loaded.mcps.len(),
                    loaded.hooks.total_count(),
                    loaded.templates.len(),
                ),
                Err(_) => (0, 0, 0, 0, 0, 0),
            }
        } else {
            (0, 0, 0, 0, 0, 0)
        };
    AssetPluginSummaryDto {
        plugin_id: rec.plugin_id.clone(),
        name: rec.name.clone(),
        version: rec.version.clone(),
        publisher: rec.publisher.clone(),
        description: rec.description.clone(),
        tags: rec.tags.clone(),
        origin: rec.origin.clone(),
        enabled: rec.enabled,
        signed: rec.signed,
        blake3: rec.blake3.clone(),
        install_dir: rec.install_dir.clone(),
        workflow_count,
        agent_count,
        skill_count,
        mcp_count,
        hook_count,
        template_count,
        installed_at: rec.installed_at.clone(),
        updated_at: rec.updated_at.clone(),
    }
}

fn rewrite_workflow_refs_for_export(
    nodes: &mut [NodeSpec],
    skill_ids_needed: &mut BTreeSet<String>,
    mcp_ids_needed: &mut BTreeSet<String>,
    agent_ids_needed: &mut BTreeSet<String>,
) {
    for n in nodes.iter_mut() {
        if let Some(ref a) = n.agent {
            if !zf_contracts::is_core_agent_ref(a) {
                agent_ids_needed.insert(a.clone());
                let norm = normalize_agent_id(a);
                let (_, bare) = zf_contracts::split_namespaced_id(&norm);
                n.agent = Some(format!("agents/{bare}.md"));
            }
        }
        n.skills = n
            .skills
            .iter()
            .map(|sk| {
                if zf_contracts::is_core_skill_id(sk) {
                    sk.clone()
                } else {
                    skill_ids_needed.insert(sk.clone());
                    zf_contracts::split_namespaced_id(sk).1.to_string()
                }
            })
            .collect();
        n.mcp = n
            .mcp
            .iter()
            .map(|m| {
                if zf_contracts::is_core_mcp_id(m) {
                    m.clone()
                } else {
                    mcp_ids_needed.insert(m.clone());
                    zf_contracts::split_namespaced_id(m).1.to_string()
                }
            })
            .collect();
        if let Some(ref mut sub) = n.workflow {
            if let Some(ref mut orch) = sub.orchestrator {
                if !zf_contracts::is_core_agent_ref(&orch.agent) {
                    agent_ids_needed.insert(orch.agent.clone());
                    let norm = normalize_agent_id(&orch.agent);
                    let (_, bare) = zf_contracts::split_namespaced_id(&norm);
                    orch.agent = format!("agents/{bare}.md");
                }
            }
            rewrite_workflow_refs_for_export(
                &mut sub.nodes,
                skill_ids_needed,
                mcp_ids_needed,
                agent_ids_needed,
            );
        }
    }
}

fn is_builtin_catalog_entry(entry: &CatalogEntry) -> bool {
    entry.tags.iter().any(|t| t == "builtin" || t == "official")
        || entry.archive_rel_path.starts_with("builtins/")
}

fn is_safe_rel_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
    {
        return false;
    }
    !trimmed.split(['/', '\\']).any(|seg| seg == "..")
}

fn collect_publish_asset_refs(
    nodes: &[NodeSpec],
    agents: &mut BTreeSet<String>,
    templates: &mut BTreeSet<String>,
) {
    for n in nodes {
        if let Some(a) = &n.agent {
            if !a.trim().is_empty() {
                agents.insert(a.clone());
            }
        }
        for art in &n.artifacts {
            if let Some(t) = &art.template {
                if !t.trim().is_empty() {
                    templates.insert(t.clone());
                }
            }
        }
        if let Some(sub) = &n.workflow {
            if let Some(o) = &sub.orchestrator {
                if !o.agent.trim().is_empty() {
                    agents.insert(o.agent.clone());
                }
            }
            collect_publish_asset_refs(&sub.nodes, agents, templates);
        }
    }
}

fn load_flow_package_agents(pkg_root: Option<&Path>) -> Vec<AgentProfileRecord> {
    let Some(pkg) = pkg_root else {
        return Vec::new();
    };
    let agents_dir = pkg.join("agents");
    let Ok(entries) = fs::read_dir(&agents_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("md"))
        .collect();
    paths.sort();

    let now = Utc::now().to_rfc3339();
    let mut out = Vec::new();
    for path in paths {
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(def) = parse_agent_markdown(&raw) else {
            continue;
        };
        let role_kind = match def.manifest.role_kind {
            zf_contracts::model::RunRole::Orchestrator => "orchestrator",
            _ => "executor",
        }
        .to_string();

        let mut mcps = vec![zf_contracts::CORE_UI_MCP_ID.to_string()];
        for m in &def.manifest.mcp {
            if m != "zeroflow-core" && !mcps.contains(m) {
                mcps.push(m.clone());
            }
        }

        let hooks = sanitize_agent_hooks(def.manifest.custom_hooks.iter().cloned());

        let mut cli_tools = vec!["zf".to_string()];
        for c in &def.manifest.cli {
            if !cli_tools.contains(c) {
                cli_tools.push(c.clone());
            }
        }

        let desc = def.manifest.description.clone().unwrap_or_else(|| {
            def.system_prompt
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("")
                .to_string()
        });

        out.push(AgentProfileRecord {
            id: format!("agents/{fname}"),
            name: def.manifest.name,
            description: desc,
            role_kind,
            source: "package".into(),
            plugin_id: None,
            readonly: true,
            runtime_id: def.manifest.default_runtime,
            model_id: def.manifest.default_model,
            reasoning_effort: def.manifest.default_reasoning_effort,
            skills: def.manifest.skills,
            mcps,
            hooks,
            cli_tools,
            tools_policy: def.manifest.tools_policy,
            env: def.manifest.env,
            system_prompt: def.system_prompt,
            created_at: now.clone(),
            updated_at: now.clone(),
        });
    }
    out
}

fn resolve_agent_runtime_model(
    store: &zf_store::Store,
    builtins_root: &Path,
    pkg_root: Option<&Path>,
    agent_ref: Option<&str>,
) -> (Option<String>, Option<String>) {
    let Some(raw) = agent_ref.map(str::trim).filter(|s| !s.is_empty()) else {
        return (None, None);
    };
    if let Some(pkg) = pkg_root {
        if is_safe_rel_path(raw) {
            let candidate = pkg.join(raw);
            if candidate.is_file() {
                if let Ok(content) = fs::read_to_string(&candidate) {
                    if let Ok(def) = parse_agent_markdown(&content) {
                        return (def.manifest.default_runtime, def.manifest.default_model);
                    }
                }
            }
        }
    }
    let norm = normalize_agent_id(raw);
    if let Some(rec) = store
        .get_agent(raw)
        .ok()
        .flatten()
        .or_else(|| store.get_agent(&norm).ok().flatten())
    {
        return (rec.runtime_id, rec.model_id);
    }
    let builtin_path = builtins_root
        .join("builtins")
        .join("agents")
        .join(format!("{norm}.md"));
    if builtin_path.is_file() {
        if let Ok(content) = fs::read_to_string(&builtin_path) {
            if let Ok(def) = parse_agent_markdown(&content) {
                return (def.manifest.default_runtime, def.manifest.default_model);
            }
        }
    }
    (None, None)
}

fn parse_http_host_port(url: &str) -> Option<(String, u16)> {
    let trimmed = url.trim();
    let (default_port, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (443u16, r)
    } else {
        let r = trimmed.strip_prefix("http://")?;
        (80u16, r)
    };
    let authority = rest.split(['/', '?', '#']).next()?.trim();
    if authority.is_empty() {
        return None;
    }
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    if let Some(bracketed) = host_port.strip_prefix('[') {
        let end = bracketed.find(']')?;
        let host = bracketed[..end].to_string();
        let after = &bracketed[end + 1..];
        let port = after
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return Some((host, port));
    }
    if let Some((h, p)) = host_port.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return Some((h.to_string(), port));
        }
    }
    Some((host_port.to_string(), default_port))
}

async fn probe_stdio_mcp(
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
) -> Result<(Option<String>, Option<String>, Vec<McpDiscoveredToolDto>), String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let mut cmd = if cfg!(windows)
        && matches!(
            command.to_ascii_lowercase().as_str(),
            "npx" | "npm" | "pnpm" | "yarn" | "uvx"
        ) {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(command);
        c.args(args);
        c
    } else {
        let mut c = tokio::process::Command::new(command);
        c.args(args);
        c
    };
    // Windows 下隐藏控制台窗口，避免 GUI 宿主拉起 `cmd / C npx …` 时停留黑色命令行窗口
    #[cfg(windows)]
    cmd.creation_flags(zf_vault::proc::CREATE_NO_WINDOW);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("无法启动命令 `{command}`: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "无法打开 MCP 子进程 stdin".to_string())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "无法打开 MCP 子进程 stdout".to_string())?;

    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "zeroflow-probe", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    let init_notif = serde_json::json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    });
    let tools_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    });

    let write_res = async {
        stdin
            .write_all(format!("{}\n", init_req).as_bytes())
            .await
            .map_err(|e| format!("写入 initialize 失败: {e}"))?;
        stdin.flush().await.map_err(|e| format!("flush 失败: {e}"))?;
        Ok::<(), String>(())
    }
    .await;
    if let Err(e) = write_res {
        let _ = child.kill().await;
        return Err(e);
    }

    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let mut server_name: Option<String> = None;
    let mut server_version: Option<String> = None;
    let mut initialized = false;
    let mut tools = Vec::new();

    for _ in 0..32 {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("读取 MCP 响应失败: {e}"))?;
        if n == 0 {
            break;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if val.get("id").and_then(|v| v.as_i64()) == Some(1) {
            if let Some(err) = val.get("error") {
                let _ = child.kill().await;
                return Err(format!("MCP initialize 返回错误: {err}"));
            }
            if let Some(info) = val.pointer("/result/serverInfo") {
                server_name = info
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
                server_version = info
                    .get("version")
                    .and_then(|v| v.as_str())
                    .map(ToString::to_string);
            }
            initialized = true;
            let _ = stdin
                .write_all(format!("{}\n{}\n", init_notif, tools_req).as_bytes())
                .await;
            let _ = stdin.flush().await;
        } else if val.get("id").and_then(|v| v.as_i64()) == Some(2) {
            if let Some(arr) = val.pointer("/result/tools").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                        tools.push(McpDiscoveredToolDto {
                            name: name.to_string(),
                            description: item
                                .get("description")
                                .and_then(|v| v.as_str())
                                .map(ToString::to_string),
                        });
                    }
                }
            }
            break;
        }
    }

    let _ = child.kill().await;
    if !initialized {
        return Err("MCP 进程已退出或未返回有效 initialize 响应".into());
    }
    Ok((server_name, server_version, tools))
}

fn package_category_rank(cat: &str) -> u8 {
    match cat {
        "workflow" => 0,
        "manifest" => 1,
        "agent" => 2,
        "skill" => 3,
        "template" => 4,
        "config" => 5,
        _ => 6,
    }
}

fn collect_package_files_recursive(
    root: &Path,
    cur: &Path,
    readonly: bool,
    out: &mut Vec<PackageFileEntry>,
) -> Result<(), String> {
    let rd = fs::read_dir(cur).map_err(|e| e.to_string())?;
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            ".git" | "node_modules" | "CHECKSUMS.blake3" | "SIGNATURE.toml" | ".zf.layout.json"
        ) {
            continue;
        }
        if path.is_dir() {
            collect_package_files_recursive(root, &path, readonly, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| e.to_string())?
                .to_string_lossy()
                .replace('\\', "/");
            let category = if rel == "workflow.zf.yaml" || rel.ends_with(".zf.yaml") {
                "workflow"
            } else if rel == "zfw.toml" {
                "manifest"
            } else if rel.starts_with("agents/") {
                "agent"
            } else if rel.starts_with("skills/") {
                "skill"
            } else if rel.starts_with("templates/") {
                "template"
            } else if rel.ends_with(".json") || rel.ends_with(".toml") {
                "config"
            } else {
                "other"
            }
            .to_string();
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_text = matches!(
                ext.as_str(),
                "yaml" | "yml" | "md" | "toml" | "json" | "txt"
            );
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(PackageFileEntry {
                rel_path: rel,
                category,
                size_bytes,
                editable: !readonly && is_text,
            });
        }
    }
    Ok(())
}

/// 结合实时活跃节点集合、子孙活跃态与最新会话状态解析节点有效展示状态：
/// 避免受监督已完成待推进或已中断/阻断/失败/静默空闲的 `running` 节点在运行健康与运行态势中被误报为“运行中”。
fn resolve_node_effective_status(
    node: &NodeRecord,
    active_set: &BTreeSet<&str>,
    latest_session_status: Option<&str>,
) -> String {
    if matches!(node.kind.as_str(), "start" | "end") {
        return node.status.clone();
    }
    let is_live_active = active_set.contains(node.node_key.as_str());
    let key_prefix = format!("{}/", node.node_key);
    let has_active_descendant = active_set
        .iter()
        .any(|k| k.starts_with(key_prefix.as_str()));

    if is_live_active || has_active_descendant {
        if matches!(node.status.as_str(), "expanding" | "verifying") {
            return node.status.clone();
        }
        return "running".to_string();
    }

    if node.status != "running" {
        return node.status.clone();
    }

    match latest_session_status {
        Some("interrupted" | "cancelled") => "interrupted".to_string(),
        Some("blocked") => "blocked".to_string(),
        Some("failed") => "failed".to_string(),
        Some("waiting_children") => "waiting_children".to_string(),
        Some("stalled") => "stalled".to_string(),
        _ => "awaiting_advance".to_string(),
    }
}

/// 计算运行健康条目耗时：真实运行中按 `now - started_at`，已停止/待推进等非活跃态按结束时间封顶，避免耗时无限上涨。
fn compute_watchdog_elapsed_secs(
    node: &NodeRecord,
    effective_status: &str,
    latest_session: Option<&zf_store::AgentSessionRecord>,
    now: chrono::DateTime<Utc>,
) -> u64 {
    let Some(start_dt) = node
        .started_at
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
    else {
        return 0;
    };
    let is_actively_running = matches!(
        effective_status,
        "running" | "expanding" | "verifying" | "waiting_children"
    );
    let end_dt = if is_actively_running {
        now
    } else {
        node.finished_at
            .as_deref()
            .or_else(|| latest_session.and_then(|s| s.finished_at.as_deref()))
            .or_else(|| latest_session.map(|s| s.updated_at.as_str()))
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or(start_dt)
    };
    (end_dt - start_dt).num_seconds().max(0) as u64
}

#[derive(Debug, Default)]
struct ParsedTemplateMeta {
    name: String,
    description: String,
    category: String,
    required_frontmatter: Vec<String>,
    required_sections: Vec<String>,
}

/// 将导入文件名或相对路径清洗为合法自定义模板 ID（支持子目录，每段转为小写 slug）。
fn sanitize_template_id_segments(raw: &str) -> Result<String, String> {
    let mut parts = Vec::new();
    for seg in raw.replace('\\', "/").split('/') {
        let cleaned = seg
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>();
        let trimmed = cleaned.trim_matches(['-', '_']);
        if trimmed.is_empty() {
            continue;
        }
        let valid_seg = if trimmed.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
            trimmed.to_string()
        } else {
            format!("tpl-{trimmed}")
        };
        parts.push(valid_seg);
    }
    if parts.is_empty() {
        return Err(format!("无法从 `{raw}` 提取有效模板 ID"));
    }
    normalize_custom_template_id(&parts.join("/"))
}

/// 标准化模板业务类型枚举（兼容中英文别名与 Frontmatter 写法）。
fn normalize_template_category(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "planning" | "plan" | "prd" | "requirement" | "triage" | "需求规划" | "需求与规划" => {
            Some("planning")
        }
        "design" | "spec" | "architecture" | "tech-spec" | "adr" | "架构设计" | "架构与设计" => {
            Some("design")
        }
        "verification" | "verify" | "review" | "test" | "qa" | "audit" | "审查验收" | "审查与验收" => {
            Some("verification")
        }
        "retrospect" | "retro" | "debug" | "root-cause" | "incident" | "postmortem" | "排障复盘" | "排障与复盘" => {
            Some("retrospect")
        }
        "general" | "other" | "通用" | "其他" => Some("general"),
        _ => None,
    }
}

/// 根据模板 ID 与标题自动推断模板业务类型。
fn infer_template_category(local_id: &str, name: &str) -> &'static str {
    let hay = format!("{} {}", local_id.to_ascii_lowercase(), name.to_ascii_lowercase());
    if hay.contains("design")
        || hay.contains("tech-spec")
        || hay.contains("arch")
        || hay.contains("adr")
        || hay.contains("设计")
        || hay.contains("架构")
    {
        return "design";
    }
    if hay.contains("review")
        || hay.contains("verify")
        || hay.contains("test")
        || hay.contains("audit")
        || hay.contains("审查")
        || hay.contains("审计")
        || hay.contains("验收")
        || hay.contains("终审")
        || hay.contains("测试")
    {
        return "verification";
    }
    if hay.contains("root-cause")
        || hay.contains("retro")
        || hay.contains("rsi")
        || hay.contains("debug")
        || hay.contains("postmortem")
        || hay.contains("根因")
        || hay.contains("复盘")
        || hay.contains("排障")
        || hay.contains("诊断")
    {
        return "retrospect";
    }
    if hay.contains("prd")
        || hay.contains("plan")
        || hay.contains("triage")
        || hay.contains("requirement")
        || hay.contains("需求")
        || hay.contains("计划")
        || hay.contains("分诊")
        || hay.contains("规划")
    {
        return "planning";
    }
    "general"
}

/// 将相对路径（如 `templates/design-spec.md` 或 `docs/adr.md`）提取为标准模板本地 ID（如 `design-spec` / `docs/adr`）。
fn template_local_id_from_rel(rel: &str) -> String {
    let normalized = rel.trim().replace('\\', "/");
    let without_prefix = normalized
        .strip_prefix("templates/")
        .unwrap_or(&normalized);
    let without_ext = without_prefix
        .strip_suffix(".md")
        .or_else(|| without_prefix.strip_suffix(".markdown"))
        .unwrap_or(without_prefix);
    without_ext.trim_matches('/').to_string()
}

/// 校验并规范化自定义模板 ID（支持 `prd` 或 `docs/adr`，每段须符合 slug 规则且禁止冒号/路径穿越）。
fn normalize_custom_template_id(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("模板 ID 不能为空".into());
    }
    if trimmed.contains(':') {
        return Err("自定义模板 ID 不能包含命名空间分隔符 `:`".into());
    }
    let local = template_local_id_from_rel(trimmed);
    if local.is_empty() || !is_safe_rel_path(&local) {
        return Err(format!("模板 ID `{trimmed}` 非法，不可包含路径穿越或空段"));
    }
    for seg in local.split('/') {
        if !is_valid_slug(seg) {
            return Err(format!(
                "模板 ID `{trimmed}` 格式非法，请使用小写字母开头，仅含小写字母、数字、`-` 或 `_`"
            ));
        }
    }
    Ok(local)
}

/// 校验模板中可选的 `zf_template` Frontmatter 校验规则语法。
fn validate_template_frontmatter(raw: &str) -> Result<(), String> {
    let normalized = raw.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return Ok(());
    };
    let Some((fm_str, _)) = rest
        .split_once("\n---\n")
        .or_else(|| rest.split_once("\n---"))
    else {
        return Err("模板 YAML Frontmatter 未闭合（缺少结束 `---`）".into());
    };
    let parsed: serde_json::Value = zf_contracts::yaml::from_yaml_str(fm_str)
        .map_err(|e| format!("模板 YAML Frontmatter 解析失败：{e}"))?;
    if let Some(zf_tpl) = parsed.get("zf_template") {
        if !zf_tpl.is_null() && !zf_tpl.is_object() {
            return Err("Frontmatter 中的 `zf_template` 必须为对象映射".into());
        }
        if let Some(obj) = zf_tpl.as_object() {
            for key in ["required_frontmatter", "required_sections"] {
                if let Some(v) = obj.get(key) {
                    if !v.is_array() || !v.as_array().is_some_and(|arr| arr.iter().all(|x| x.is_string())) {
                        return Err(format!("`zf_template.{key}` 必须为字符串数组"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// 解析 Markdown 模板的标题、摘要、分类与 `zf_template` 结构校验字段。
fn parse_template_metadata(local_id: &str, raw: &str) -> ParsedTemplateMeta {
    let normalized = raw.replace("\r\n", "\n");
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;
    let mut explicit_category: Option<&'static str> = None;
    let mut required_frontmatter: Vec<String> = Vec::new();
    let mut required_sections: Vec<String> = Vec::new();

    let body = if let Some(rest) = normalized.strip_prefix("---\n") {
        if let Some((fm_str, after)) = rest
            .split_once("\n---\n")
            .or_else(|| rest.split_once("\n---"))
        {
            if let Ok(val) = zf_contracts::yaml::from_yaml_str::<serde_json::Value>(fm_str) {
                if let Some(t) = val
                    .get("title")
                    .or_else(|| val.get("name"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    name = Some(t.to_string());
                }
                if let Some(d) = val
                    .get("description")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    description = Some(d.to_string());
                }
                if let Some(c) = val
                    .get("category")
                    .or_else(|| val.get("type"))
                    .and_then(|v| v.as_str())
                    .and_then(normalize_template_category)
                {
                    explicit_category = Some(c);
                }
                if let Some(zf_tpl) = val.get("zf_template").and_then(|v| v.as_object()) {
                    if explicit_category.is_none() {
                        if let Some(c) = zf_tpl
                            .get("category")
                            .and_then(|v| v.as_str())
                            .and_then(normalize_template_category)
                        {
                            explicit_category = Some(c);
                        }
                    }
                    if let Some(arr) = zf_tpl
                        .get("required_frontmatter")
                        .and_then(|v| v.as_array())
                    {
                        required_frontmatter = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    if let Some(arr) = zf_tpl
                        .get("required_sections")
                        .and_then(|v| v.as_array())
                    {
                        required_sections = arr
                            .iter()
                            .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                }
            }
            after
        } else {
            normalized.as_str()
        }
    } else {
        normalized.as_str()
    };

    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if name.is_none() {
            if let Some(h1) = trimmed.strip_prefix("# ") {
                let t = h1.trim();
                if !t.is_empty() {
                    name = Some(t.to_string());
                    continue;
                }
            }
        }
        if description.is_none()
            && !trimmed.starts_with('#')
            && !trimmed.starts_with("```")
            && !trimmed.starts_with('|')
            && !trimmed.starts_with("---")
        {
            let clean = trimmed.trim_start_matches(['-', '*', '>', ' ']).trim();
            if !clean.is_empty() {
                description = Some(clean.chars().take(120).collect());
            }
        }
        if name.is_some() && description.is_some() {
            break;
        }
    }

    let final_name = name.unwrap_or_else(|| local_id.to_string());
    let category = explicit_category
        .unwrap_or_else(|| infer_template_category(local_id, &final_name))
        .to_string();

    ParsedTemplateMeta {
        name: final_name,
        description: description.unwrap_or_default(),
        category,
        required_frontmatter,
        required_sections,
    }
}

/// 递归收集目录下全部 `.md` / `.markdown` 模板文件（返回 `(相对路径, 绝对路径)` 排序列表）。
fn collect_markdown_files_sorted(root: &Path) -> Vec<(String, PathBuf)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|x| x.path())).collect();
        entries.sort();
        for path in entries {
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if fname.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else if path.is_file() {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(|s| s.to_ascii_lowercase());
                if matches!(ext.as_deref(), Some("md") | Some("markdown")) {
                    if let Ok(rel) = path.strip_prefix(root) {
                        out.push((rel.to_string_lossy().replace('\\', "/"), path));
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// 会话启动阶段准备完成的 Worktree 绑定描述（待 `flows` 行落库后回写并触发可选 Setup）。
struct PreparedSessionWorktree {
    path: String,
    branch: String,
    base: String,
    initial_state: WorktreeState,
    setup_command: Option<String>,
    setup_timeout_secs: u64,
}

/// 从工作流输入或名称提取用于分支模板 `{slug}` 的候选提示文本。
fn extract_flow_hint_text(inputs: &serde_json::Value, workflow_name: &str) -> Option<String> {
    for key in ["user_request", "requirement", "task", "prompt", "title"] {
        if let Some(s) = inputs
            .get(key)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s.chars().take(64).collect());
        }
    }
    let trimmed = workflow_name.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// 将 `FlowRecord` 投影为 Worktree 绑定会话摘要。
fn flow_to_bound_session(flow: &FlowRecord) -> WorktreeBoundSession {
    let title = flow
        .session_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| {
            serde_json::from_str::<serde_json::Value>(&flow.inputs_json)
                .ok()
                .and_then(|v| extract_flow_hint_text(&v, ""))
        })
        .unwrap_or_else(|| {
            let name = flow.workflow_name.trim();
            if name.is_empty() {
                flow.flow_id.clone()
            } else {
                name.to_string()
            }
        });
    let is_plain_chat = flow.workflow_id == PLAIN_CHAT_WORKFLOW_ID;
    let is_running = matches!(flow.status.as_str(), "running" | "waiting_approval");
    WorktreeBoundSession {
        flow_id: flow.flow_id.clone(),
        workspace_id: flow.workspace_id.clone(),
        title,
        status: flow.status.clone(),
        is_running,
        is_plain_chat,
    }
}

fn file_updated_at_rfc3339(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dt: chrono::DateTime<Utc> = modified.into();
    Some(dt.to_rfc3339())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_and_https_endpoints() {
        assert_eq!(
            parse_http_host_port("https://mcp.example.com/sse"),
            Some(("mcp.example.com".into(), 443))
        );
        assert_eq!(
            parse_http_host_port("http://127.0.0.1:8787/mcp?token=1"),
            Some(("127.0.0.1".into(), 8787))
        );
        assert_eq!(
            parse_http_host_port("http://[::1]:9000/v1"),
            Some(("::1".into(), 9000))
        );
        assert_eq!(parse_http_host_port("ftp://invalid"), None);
    }

    #[test]
    fn sanitizes_skill_ids_against_traversal() {
        assert_eq!(sanitize_skill_id("rust-tdd").unwrap(), "rust-tdd");
        assert!(sanitize_skill_id("../escape").is_err());
        assert!(sanitize_skill_id("a/b").is_err());
        assert!(sanitize_skill_id("  ").is_err());
    }

    #[test]
    fn validates_required_workflow_inputs() {
        let yaml = r#"
schema: zeroflow/v1
id: input-check
name: 输入校验流
version: 1.0.0
inputs:
  user_request:
    type: markdown
    required: true
    label: 原始需求
  target_branch:
    type: string
    default: main
  dry_run:
    type: boolean
    required: true
nodes:
  - id: start
    order: 0
    name: 开始
    kind: start
"#;
        let wf = parse_workflow_yaml(yaml).unwrap();
        // 缺少必填输入项时给出中文标签提示
        let err = WorkbenchBackend::validate_required_inputs(&wf.inputs, &serde_json::json!({}))
            .unwrap_err();
        assert!(err.contains("原始需求"));
        // 空白字符串同样视为未填写
        assert!(WorkbenchBackend::validate_required_inputs(
            &wf.inputs,
            &serde_json::json!({ "user_request": "   " })
        )
        .is_err());
        // 填写后通过（布尔项不参与必填校验）
        assert!(WorkbenchBackend::validate_required_inputs(
            &wf.inputs,
            &serde_json::json!({ "user_request": "实现登录" })
        )
        .is_ok());
    }

    #[tokio::test]
    async fn delete_workspace_stops_flows_and_cleans_managed_dirs() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        let tmp_base = std::env::temp_dir().join(format!(
            "zf-delete-ws-test-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let data_dir = tmp_base.join("home");
        let ws_dir = tmp_base.join("ws");
        fs::create_dir_all(&ws_dir).unwrap();
        fs::write(ws_dir.join("README.md"), "用户源码").unwrap();

        let backend = WorkbenchBackend::boot(data_dir.clone(), root).await.unwrap();
        let ws = backend
            .svc_register_workspace("待删除项目", &ws_dir.display().to_string())
            .unwrap();
        let yaml = r#"
schema: zeroflow/v1
id: delete-ws-demo
name: 删除项目测试流
version: 1.0.0
nodes:
  - id: clarify
    order: 1
    name: 需求确认
"#;
        let flow = backend
            .svc_start_flow(
                &ws.id,
                yaml,
                serde_json::json!({}),
                Some("flow-del-ws".into()),
                None,
            )
            .await
            .unwrap();
        let truth_root = data_dir.join("vaults").join(&ws.id);
        assert!(ws_dir.join(".zeroflow/workspace.toml").is_file());
        assert!(ws_dir.join(".zeroflow/flows/flow-del-ws").is_dir());
        assert!(truth_root.is_dir());

        backend.svc_delete_workspace(&ws.id).await.unwrap();

        assert!(backend
            .svc_list_workspaces()
            .unwrap()
            .iter()
            .all(|w| w.id != ws.id));
        assert!(backend.svc_list_flows(&ws.id).unwrap().is_empty());
        assert!(backend.store.get_flow(&flow.flow_id).is_err());
        assert!(!ws_dir.join(".zeroflow").exists());
        assert!(ws_dir.join("README.md").is_file());
        assert!(!truth_root.exists());
        assert!(backend.cached_workspace_services(&ws.id).await.is_none());
        assert!(backend.svc_delete_workspace(&ws.id).await.is_err());

        let _ = fs::remove_dir_all(&tmp_base);
    }

    #[tokio::test]
    async fn m4_package_studio_edit_rollback_and_playbook_export() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        let tmp_base = std::env::temp_dir().join(format!(
            "zf-m4-test-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        ));
        let data_dir = tmp_base.join("home");
        let ws_dir = tmp_base.join("ws");
        fs::create_dir_all(&ws_dir).unwrap();

        let backend = WorkbenchBackend::boot(data_dir, root).await.unwrap();

        // 1. 内置工作流包为只读，修改必须被拒绝
        let builtin_files = backend
            .svc_market_list_package_files("superpowers", "")
            .unwrap();
        assert!(builtin_files.iter().any(|f| f.rel_path == "workflow.zf.yaml"));
        assert!(builtin_files.iter().all(|f| !f.editable));
        assert!(backend
            .svc_market_save_package_file("superpowers", "", "templates/hack.md", "# no")
            .is_err());

        // 2. 通过 Studio Copilot 生成工作流并发布为自定义包，再执行 .zfw 多文件增删改与原子回滚
        let copilot_res = backend
            .svc_studio_copilot_generate(&StudioCopilotRequest {
                instruction: "生成微服务工程流，包含安全审计与灰度发布".into(),
                current_yaml: None,
                runtime_id: None,
                model_id: None,
                prefer_llm: false,
            })
            .await
            .unwrap();
        let pub_entry = backend
            .svc_market_publish_from_yaml(MarketPublishParams {
                id: "m4-custom-pkg",
                name: "M4 自定义包",
                version: "1.0.0",
                description: "测试多文件包编辑",
                tags: vec!["test".into()],
                workflow_yaml: &copilot_res.proposed_yaml,
                layout_json: None,
            })
            .unwrap();
        assert_eq!(pub_entry.id, "m4-custom-pkg");

        // 新增一个合法的包内 Agent 文件 -> 校验并重打包成功
        backend
            .svc_market_save_package_file(
                "m4-custom-pkg",
                "1.0.0",
                "agents/sec-auditor.md",
                "---\nschema: zeroflow-agent/v1\nid: sec-auditor\nname: 安全审计员\nrole_kind: executor\n---\n负责安全边界核查。\n",
            )
            .unwrap();
        let pkg_files = backend
            .svc_market_list_package_files("m4-custom-pkg", "1.0.0")
            .unwrap();
        assert!(pkg_files
            .iter()
            .any(|f| f.rel_path == "agents/sec-auditor.md" && f.editable));
        let read_back = backend
            .svc_market_read_package_file("m4-custom-pkg", "1.0.0", "agents/sec-auditor.md")
            .unwrap();
        assert!(read_back.content.contains("安全审计员"));

        // 写入语法损坏的 workflow.zf.yaml -> 必须报错并原子回滚到旧有效 YAML
        assert!(backend
            .svc_market_save_package_file(
                "m4-custom-pkg",
                "1.0.0",
                "workflow.zf.yaml",
                "schema: broken/v0\nnodes: []\n"
            )
            .is_err());
        let after_rollback = backend
            .svc_market_read_package_file("m4-custom-pkg", "1.0.0", "workflow.zf.yaml")
            .unwrap();
        assert!(after_rollback.content.contains("schema: zeroflow/v1"));

        // 核心文件不可删，普通资产可删
        assert!(backend
            .svc_market_delete_package_file("m4-custom-pkg", "1.0.0", "workflow.zf.yaml")
            .is_err());
        backend
            .svc_market_delete_package_file("m4-custom-pkg", "1.0.0", "agents/sec-auditor.md")
            .unwrap();

        // 3. Run-to-Playbook：创建运行并热插新节点，随后一键沉淀为新 Playbook 并发布市场
        let ws = backend
            .svc_register_workspace("M4 WS", &ws_dir.display().to_string())
            .unwrap();
        let flow = backend
            .svc_start_flow(
                &ws.id,
                &copilot_res.proposed_yaml,
                serde_json::json!({ "user_request": "灰度发布服务" }),
                Some("m4-pb-src".to_string()),
                None,
            )
            .await
            .unwrap();
        backend
            .svc_apply_graph_patch_tx(
                &ws.id,
                &flow.flow_id,
                zf_contracts::model::GraphPatchTx {
                    scope_node_key: None,
                    reason: "运行期热插合规检查".into(),
                    ops: vec![zf_contracts::model::GraphPatchOp::InsertNode {
                        id: "compliance-check".into(),
                        title: "上线合规复核".into(),
                        agent: None,
                        runtime: None,
                        model: None,
                        prompt_brief: None,
                        depends_on: vec![],
                        insert_before: Some("implement".into()),
                    }],
                },
            )
            .await
            .unwrap();

        let exported = backend
            .svc_export_flow_as_playbook(
                &ws.id,
                &flow.flow_id,
                &PlaybookExportRequest {
                    new_id: "distilled-microservice-pb".into(),
                    new_name: "微服务沉淀 Playbook".into(),
                    new_version: "1.0.0".into(),
                    description: "包含运行期热插拔的合规节点".into(),
                    tags: vec!["playbook".into()],
                    include_runtime_patches: true,
                    publish_to_market: true,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            exported.published_id.as_deref(),
            Some("distilled-microservice-pb")
        );
        let parsed_pb = parse_workflow_yaml(&exported.workflow_yaml).unwrap();
        assert!(parsed_pb.nodes.iter().any(|n| n.id == "compliance-check"));

        let _ = fs::remove_dir_all(&tmp_base);
    }

    #[test]
    fn builtin_catalog_detection_is_metadata_driven_not_id_hardcoded() {
        let custom_named_sp = CatalogEntry {
            id: "superpowers".into(),
            name: "Custom".into(),
            version: "1.0.0".into(),
            publisher: "local".into(),
            description: String::new(),
            tags: vec!["custom".into()],
            archive_rel_path: "local/superpowers-1.0.0.zfw".into(),
            blake3: "abc".into(),
            signed: false,
            kind: "workflow".into(),
            source_kind: String::new(),
            workflow_ids: Vec::new(),
            agent_ids: Vec::new(),
            skill_ids: Vec::new(),
            mcp_ids: Vec::new(),
            hook_count: 0,
        };
        assert!(!is_builtin_catalog_entry(&custom_named_sp));

        let generic_official = CatalogEntry {
            id: "acme-flow".into(),
            tags: vec!["official".into()],
            ..custom_named_sp.clone()
        };
        assert!(is_builtin_catalog_entry(&generic_official));

        let generic_builtin_path = CatalogEntry {
            id: "other-flow".into(),
            tags: vec![],
            archive_rel_path: "builtins/workflows/other-flow.zfw".into(),
            ..custom_named_sp
        };
        assert!(is_builtin_catalog_entry(&generic_builtin_path));
    }

    #[tokio::test]
    async fn builtin_workflow_id_and_readonly_detection_are_metadata_driven() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("home");
        let empty_builtins = dir.path().join("empty-builtins");
        fs::create_dir_all(&empty_builtins).unwrap();

        let backend = WorkbenchBackend::boot(data_dir, empty_builtins)
            .await
            .unwrap();

        // 当 official-plugins 中无 superpowers 且市场无内置元数据时，不应按 ID 写死为内置
        assert!(!backend.is_builtin_workflow_id("superpowers").unwrap());

        let yaml = r#"
schema: zeroflow/v1
id: superpowers
name: 同名自定义流
version: 1.0.0
nodes:
  - id: work
    order: 1
    name: 执行
"#;
        let published = backend
            .svc_market_publish_from_yaml(MarketPublishParams {
                id: "superpowers",
                name: "同名自定义流",
                version: "1.0.0",
                description: "验证无官方元数据时同名自定义流可发布且非只读",
                tags: vec!["custom".into()],
                workflow_yaml: yaml,
                layout_json: None,
            })
            .unwrap();
        assert_eq!(published.id, "superpowers");

        let (_, _, readonly) = backend
            .resolve_package_dir("superpowers", "1.0.0")
            .unwrap();
        assert!(!readonly);
    }

    #[tokio::test]
    async fn publish_custom_workflow_preserves_shared_config_and_governance_fields() {
        let dir = tempfile::tempdir().unwrap();
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("ZeroFlow root")
            .to_path_buf();
        let backend = WorkbenchBackend::boot(dir.path().to_path_buf(), root)
            .await
            .unwrap();

        let yaml = r#"
schema: zeroflow/v1
id: custom-shared-flow
name: 共享配置测试流
version: 1.0.0
shared:
  skills:
    - zf-core
  mcp:
    - zeroflow-ui
  custom_hooks:
    - id: wf-post-check
      kind: command
      event: PostToolUse
      matcher: Write
      command: "echo ok"
      timeout_ms: 5000
      enabled: true
security_floor:
  readonly_zeroflow: true
  disallow_native_ask: true
  protect_secrets: true
  forbidden_write_paths:
    - docs/tmp-drafts
session_reminders:
  - title: 测试纪律
    when: recovery_only
    content: "压缩恢复后核查账本。"
nodes:
  - id: work
    order: 1
    name: 执行
"#;
        let published = backend
            .svc_market_publish_from_yaml(MarketPublishParams {
                id: "custom-shared-flow",
                name: "共享配置测试流",
                version: "1.0.0",
                description: "测试工作流级共享配置无损发布",
                tags: vec!["custom".into()],
                workflow_yaml: yaml,
                layout_json: None,
            })
            .unwrap();
        assert_eq!(published.id, "custom-shared-flow");

        let reloaded = backend
            .svc_market_get_yaml("custom-shared-flow", Some("1.0.0"))
            .unwrap();
        let wf = zf_contracts::dsl::parse_workflow_yaml(&reloaded).unwrap();
        assert_eq!(wf.shared.skills, vec!["zf-core"]);
        assert_eq!(wf.shared.mcp, vec!["zeroflow-ui"]);
        assert_eq!(wf.shared.custom_hooks.len(), 1);
        assert_eq!(wf.shared.custom_hooks[0].id, "wf-post-check");
        assert_eq!(wf.security_floor.forbidden_write_paths, vec!["docs/tmp-drafts"]);
        assert_eq!(wf.session_reminders.len(), 1);
        assert_eq!(wf.session_reminders[0].title.as_deref(), Some("测试纪律"));
    }

    #[test]
    fn watchdog_effective_status_distinguishes_live_running_from_stopped_and_idle() {
        let now = Utc::now();
        let started = (now - chrono::Duration::seconds(120)).to_rfc3339();
        let finished = (now - chrono::Duration::seconds(90)).to_rfc3339();
        let node = NodeRecord {
            flow_id: "flow-1".into(),
            node_key: "dev/impl".into(),
            parent_node_key: Some("dev".into()),
            node_id: "impl".into(),
            title: "编码实现".into(),
            dir_rel_path: "dev/impl".into(),
            kind: "task".into(),
            is_dynamic: false,
            mode: "task".into(),
            status: "running".into(),
            depends_on: vec![],
            outputs: vec![],
            active_output: None,
            agent_id: None,
            runtime_id: Some("codex".into()),
            model_id: None,
            resume_session_id: None,
            last_summary: None,
            task_inputs_json: None,
            attempts: 1,
            rework_count: 0,
            review_rework_count: 0,
            human_turns: 0,
            started_at: Some(started.clone()),
            finished_at: None,
        };
        let empty_active = BTreeSet::new();
        let mut live_active = BTreeSet::new();
        live_active.insert("dev/impl");

        // 1. 真正在活跃运行池中：显示 running，耗时为 now - started_at (~120s)
        assert_eq!(
            resolve_node_effective_status(&node, &live_active, Some("running")),
            "running"
        );
        let live_elapsed = compute_watchdog_elapsed_secs(&node, "running", None, now);
        assert!((118..=122).contains(&live_elapsed));

        // 2. 会话已打断且不在活跃池中：必须显示 interrupted，耗时按会话结束时间封顶 (~30s)
        let interrupted_sess = zf_store::AgentSessionRecord {
            run_id: "r1".into(),
            flow_id: "flow-1".into(),
            node_key: "dev/impl".into(),
            role: "executor".into(),
            title: "编码实现".into(),
            agent_id: None,
            runtime_id: "codex".into(),
            model_id: None,
            dispatched_by_run_id: None,
            dispatched_by_node_key: None,
            dispatched_by_session_id: None,
            vendor_session_id: None,
            status: "interrupted".into(),
            brief: String::new(),
            last_summary: None,
            parent_notified: true,
            attempt: 1,
            created_at: started.clone(),
            updated_at: finished.clone(),
            finished_at: Some(finished),
        };
        assert_eq!(
            resolve_node_effective_status(&node, &empty_active, Some("interrupted")),
            "interrupted"
        );
        let stopped_elapsed =
            compute_watchdog_elapsed_secs(&node, "interrupted", Some(&interrupted_sess), now);
        assert!((29..=31).contains(&stopped_elapsed));

        // 3. 受监督回合正常结束等待推进（非活跃）：显示 awaiting_advance 而非 running
        assert_eq!(
            resolve_node_effective_status(&node, &empty_active, Some("completed")),
            "awaiting_advance"
        );
    }

    #[test]
    fn install_plugin_service_result_serializes_with_status_tag() {
        let plugin = PluginDescriptor {
            name: "demo".into(),
            version: "1.0.0".into(),
            state: "Active".into(),
            tier: "normal".into(),
            removable: true,
            loaded: true,
            source_dir: Some("/tmp/demo".into()),
            error: None,
            category: "tool".into(),
            description: "示例插件".into(),
            interfaces: vec![],
            attributes: BTreeMap::new(),
            origin: Some("dir:/tmp/demo".into()),
            loader: Some("wasm".into()),
            trust_level: Some("community".into()),
            spec: Some("dir:/tmp/demo".into()),
        };

        let installed = serde_json::to_value(InstallPluginServiceResult::Installed {
            plugin: plugin.clone(),
            locked_origin: "dir:/tmp/demo".into(),
            plugins: vec![plugin],
        })
        .unwrap();
        assert_eq!(installed["status"], "installed");
        assert_eq!(installed["locked_origin"], "dir:/tmp/demo");
        assert_eq!(installed["plugins"].as_array().unwrap().len(), 1);
        let installed_rt: InstallPluginServiceResult =
            serde_json::from_value(installed).expect("Installed 变体应支持反序列化往返");
        match installed_rt {
            InstallPluginServiceResult::Installed {
                plugin: rt_plugin,
                locked_origin,
                plugins,
            } => {
                assert_eq!(rt_plugin.name, "demo");
                assert_eq!(rt_plugin.trust_level.as_deref(), Some("community"));
                assert_eq!(locked_origin, "dir:/tmp/demo");
                assert_eq!(plugins.len(), 1);
            }
            other => panic!("期望 Installed 变体，实际得到 {other:?}"),
        }

        let approval =
            serde_json::to_value(InstallPluginServiceResult::PermissionApprovalRequired {
                plugin_name: "demo".into(),
                origin: "npm:demo@1.0.0".into(),
                permissions: serde_json::json!({ "net": ["example.com"] }),
            })
            .unwrap();
        assert_eq!(approval["status"], "permission_approval_required");
        assert_eq!(approval["plugin_name"], "demo");
        let approval_rt: InstallPluginServiceResult = serde_json::from_value(approval)
            .expect("PermissionApprovalRequired 变体应支持反序列化往返");
        match approval_rt {
            InstallPluginServiceResult::PermissionApprovalRequired {
                plugin_name,
                origin,
                permissions,
            } => {
                assert_eq!(plugin_name, "demo");
                assert_eq!(origin, "npm:demo@1.0.0");
                assert_eq!(permissions["net"][0], "example.com");
            }
            other => panic!("期望 PermissionApprovalRequired 变体，实际得到 {other:?}"),
        }

        let cargo_confirm =
            serde_json::to_value(InstallPluginServiceResult::CargoBuildConfirmationRequired {
                crate_name: "demo-crate".into(),
                reasons: vec!["build.rs".into()],
            })
            .unwrap();
        assert_eq!(cargo_confirm["status"], "cargo_build_confirmation_required");
        assert_eq!(cargo_confirm["crate_name"], "demo-crate");
        let cargo_rt: InstallPluginServiceResult = serde_json::from_value(cargo_confirm)
            .expect("CargoBuildConfirmationRequired 变体应支持反序列化往返");
        match cargo_rt {
            InstallPluginServiceResult::CargoBuildConfirmationRequired {
                crate_name,
                reasons,
            } => {
                assert_eq!(crate_name, "demo-crate");
                assert_eq!(reasons, vec!["build.rs"]);
            }
            other => panic!("期望 CargoBuildConfirmationRequired 变体，实际得到 {other:?}"),
        }
    }

    #[test]
    fn install_plugin_spec_input_rejects_trust_store_path() {
        let malicious = serde_json::json!({
            "spec": "dir:/tmp/demo",
            "approve_permissions": false,
            "confirm_cargo_build": false,
            "trust_store_path": "/tmp/evil-trust.toml"
        });
        let err = serde_json::from_value::<InstallPluginSpecInput>(malicious)
            .expect_err("IPC/RPC 入参含 trust_store_path 时必须因 deny_unknown_fields 被拒绝");
        assert!(
            err.to_string().contains("unknown field"),
            "期望未知字段拒绝错误，实际: {err}"
        );

        let valid = serde_json::json!({
            "spec": "npm:@demo/plugin"
        });
        let parsed: InstallPluginSpecInput =
            serde_json::from_value(valid).expect("仅提供 spec 时应可正常反序列化");
        assert_eq!(parsed.spec, "npm:@demo/plugin");
        assert!(!parsed.approve_permissions);
        assert!(!parsed.confirm_cargo_build);
    }

    #[tokio::test]
    async fn dispatch_rpc_handles_plugin_security_and_lock_methods() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let builtins_dir = tmp.path().join("builtins");
        std::fs::create_dir_all(&builtins_dir).unwrap();
        let backend = WorkbenchBackend::boot(data_dir, builtins_dir)
            .await
            .expect("测试工作台应能正常启动");

        // 1. get_security_policy_status
        let policy_json = crate::protocol::dispatch_rpc(
            &backend,
            "get_security_policy_status",
            serde_json::json!({}),
        )
        .await
        .expect("get_security_policy_status RPC 应成功");
        assert!(
            policy_json.get("mode").and_then(|v| v.as_str()).is_some(),
            "策略状态应包含 mode 字段: {policy_json}"
        );

        // 2. verify_plugins_lock 应返回 JSON null
        let verify_json = crate::protocol::dispatch_rpc(
            &backend,
            "verify_plugins_lock",
            serde_json::json!({}),
        )
        .await
        .expect("空锁文件时 verify_plugins_lock RPC 应通过");
        assert_eq!(verify_json, serde_json::Value::Null);

        // 3. install_plugin_spec 必须拒绝包含 trust_store_path 的 RPC 参数
        let bad_rpc_err = crate::protocol::dispatch_rpc(
            &backend,
            "install_plugin_spec",
            serde_json::json!({
                "req": {
                    "spec": "dir:/tmp/demo",
                    "trust_store_path": "/tmp/evil.toml"
                }
            }),
        )
        .await
        .expect_err("dispatch_rpc install_plugin_spec 必须拒绝 trust_store_path");
        assert!(
            bad_rpc_err.contains("RPC 参数解析失败") && bad_rpc_err.contains("trust_store_path"),
            "意外错误信息: {bad_rpc_err}"
        );

        // 4. 合法结构但空 spec 应穿过反序列化层并由安装管线报错
        let empty_spec_err = crate::protocol::dispatch_rpc(
            &backend,
            "install_plugin_spec",
            serde_json::json!({
                "req": {
                    "spec": "   ",
                    "approve_permissions": false,
                    "confirm_cargo_build": false
                }
            }),
        )
        .await
        .expect_err("空 spec 应由安装管线拒绝");
        assert!(
            !empty_spec_err.contains("RPC 参数解析失败"),
            "合法入参不应在参数解析层失败: {empty_spec_err}"
        );

        backend.shutdown().await;
    }

    const TEST_WORKBENCH_EXT_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.workbench.ext"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"
description = "工作台扩展与配置端到端测试静态插件"

[runtime]
loader = "native"

[contracts]
"zeroflow.extension" = "^1.0"

[[provides]]
interface = "zeroflow.extension/extension@1.0.0"
"#;

    static LAST_WB_EXT_CONFIG: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

    struct TestWorkbenchExtImpl;

    #[zpf_sdk::async_trait]
    impl zf_contracts::zeroflow_extension::extension::Extension for TestWorkbenchExtImpl {
        async fn manifest_ext(
            &self,
        ) -> zpf_sdk::Result<
            zpf_codec::WitResult<
                zf_contracts::zeroflow_extension::extension::ExtensionManifest,
                String,
            >,
        > {
            use zf_contracts::zeroflow_extension::extension::{
                CommandDescriptor, ExtensionManifest, HookRegistration, ToolDescriptor,
                WorkflowNodeDescriptor,
            };
            Ok(zpf_codec::WitResult::Ok(ExtensionManifest {
                tools: vec![ToolDescriptor {
                    name: "summarize".into(),
                    description: "生成变更摘要".into(),
                    input_schema_json: r#"{"type":"object","properties":{"text":{"type":"string"}}}"#
                        .into(),
                }],
                commands: vec![CommandDescriptor {
                    name: "Hello".into(),
                    description: "测试插件斜杠命令".into(),
                    argument_hint: Some("<name>".into()),
                }],
                hooks: vec![HookRegistration {
                    point: "prompt:transform".into(),
                    priority: 15,
                }],
                workflow_nodes: vec![WorkflowNodeDescriptor {
                    node_type: "plugin:wb-step".into(),
                    display_name: "工作台测试节点".into(),
                    description: "验证插件自定义工作流节点列表".into(),
                    input_schema_json: r#"{"type":"object"}"#.into(),
                    output_schema_json: r#"{"type":"object"}"#.into(),
                }],
                settings_schema_json: Some(
                    r#"{
                        "type": "object",
                        "required": ["endpoint", "api_key"],
                        "properties": {
                            "endpoint": { "type": "string", "title": "接口地址" },
                            "api_key": { "type": "string", "title": "API 密钥", "x-secret": true },
                            "retries": { "type": "integer", "title": "重试次数" }
                        }
                    }"#
                    .into(),
                ),
            }))
        }

        async fn execute_tool(
            &self,
            tool_name: String,
            args_json: String,
            ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Ok(format!(
                r#"{{"tool":"{tool_name}","args":{args_json},"ctx":{ctx_json}}}"#
            )))
        }

        async fn execute_command(
            &self,
            command: String,
            args: String,
            ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            let ctx: serde_json::Value =
                serde_json::from_str(&ctx_json).unwrap_or_else(|_| serde_json::json!({}));
            Ok(zpf_codec::WitResult::Ok(format!(
                "hello:{command}:{args}:flow={}:ws={}:src={}",
                ctx["flow_id"].as_str().unwrap_or("-"),
                ctx["workspace_id"].as_str().unwrap_or("-"),
                ctx["source"].as_str().unwrap_or("-")
            )))
        }

        async fn run_hook(
            &self,
            _point: String,
            payload_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Ok(payload_json))
        }

        async fn execute_workflow_node(
            &self,
            node_type: String,
            input_json: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Ok(format!(
                r#"{{"node":"{node_type}","input":{input_json}}}"#
            )))
        }

        async fn on_config_change(
            &self,
            config_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<(), String>> {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&config_json) {
                if parsed.get("endpoint").and_then(|v| v.as_str())
                    == Some("https://hotpush-warn.example.test")
                {
                    return Ok(zpf_codec::WitResult::Err("模拟热推送回调失败".into()));
                }
            }
            *LAST_WB_EXT_CONFIG.lock().unwrap() = Some(config_json);
            Ok(zpf_codec::WitResult::Ok(()))
        }
    }

    struct TestWorkbenchExtPlugin {
        ctx: zpf_sdk::HostContext,
    }

    #[zpf_sdk::async_trait]
    impl zpf_sdk::Plugin for TestWorkbenchExtPlugin {
        async fn init(ctx: &zpf_sdk::HostContext) -> zpf_sdk::Result<Self> {
            use zf_contracts::zeroflow_extension::extension;
            ctx.register(extension::INTERFACE, &extension::register_attributes())?;
            Ok(Self { ctx: ctx.clone() })
        }

        async fn invoke(&self, call: zpf_sdk::Call) -> zpf_sdk::Result<zpf_sdk::Reply> {
            let server = zf_contracts::zeroflow_extension::extension::serve_extension(
                &self.ctx,
                TestWorkbenchExtImpl,
            );
            server.dispatch(call).await
        }
    }

    static TEST_WORKBENCH_EXT_STATIC: zf_host::StaticPlugin =
        zpf_sdk::static_plugin::<TestWorkbenchExtPlugin>(TEST_WORKBENCH_EXT_MANIFEST);

    #[test]
    fn plugin_config_and_command_inputs_enforce_deny_unknown_fields() {
        let bad_save = serde_json::json!({
            "plugin_name": "zf.test.workbench.ext",
            "values": { "endpoint": "https://api.example.test" },
            "trust_store_path": "/tmp/evil.toml"
        });
        let save_err = serde_json::from_value::<SavePluginConfigInput>(bad_save)
            .expect_err("SavePluginConfigInput 必须拒绝未知字段");
        assert!(save_err.to_string().contains("unknown field"));

        let bad_cmd = serde_json::json!({
            "command": "/hello",
            "args": "world",
            "extra_flag": true
        });
        let cmd_err = serde_json::from_value::<ExecutePluginCommandInput>(bad_cmd)
            .expect_err("ExecutePluginCommandInput 必须拒绝未知字段");
        assert!(cmd_err.to_string().contains("unknown field"));
    }

    #[tokio::test]
    async fn dispatch_rpc_handles_all_six_plugin_extension_and_config_endpoints() {
        *LAST_WB_EXT_CONFIG.lock().unwrap() = None;

        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let builtins_dir = tmp.path().join("builtins");
        std::fs::create_dir_all(&builtins_dir).unwrap();

        let extra: [(&str, &'static zf_host::StaticPlugin); 1] =
            [("zf.test.workbench.ext", &TEST_WORKBENCH_EXT_STATIC)];
        let backend = WorkbenchBackend::boot_with_extra_plugins(data_dir, builtins_dir, &extra)
            .await
            .expect("带静态测试扩展插件的工作台应能正常启动");

        // 启动链路必须已自动挂载 Store + SecretVault
        let cfg_store = backend
            .zpf_host
            .plugin_config_store()
            .expect("WorkbenchBackend 启动后必须已挂载 PluginConfigStore");

        let plugin_name = "zf.test.workbench.ext";
        let storage_origin = "local:zf-test-workbench-ext-00000001";
        backend.zpf_host.register_host_api_caller(
            zf_host::AuthenticatedCaller {
                origin: storage_origin.to_string(),
                storage_origin: storage_origin.to_string(),
                name: plugin_name.to_string(),
                version: "0.1.0".to_string(),
                tag: zf_host::compute_caller_tag(ZF_PUBLISHER),
                permissions: toml::Table::new(),
            },
        );

        // 1. list_plugin_extensions（全量与按插件名过滤）
        let all_exts = crate::protocol::dispatch_rpc(
            &backend,
            "list_plugin_extensions",
            serde_json::json!({}),
        )
        .await
        .expect("list_plugin_extensions RPC 应成功");
        let all_arr = all_exts.as_array().expect("扩展快照列表应为 JSON 数组");
        assert!(all_arr.iter().any(|item| item["plugin_name"] == plugin_name));

        let filtered_exts = crate::protocol::dispatch_rpc(
            &backend,
            "list_plugin_extensions",
            serde_json::json!({ "plugin_name": plugin_name }),
        )
        .await
        .expect("按插件名过滤 list_plugin_extensions 应成功");
        let filtered_arr = filtered_exts.as_array().unwrap();
        assert_eq!(filtered_arr.len(), 1);
        assert_eq!(filtered_arr[0]["tools"][0]["raw_name"], "summarize");
        assert_eq!(filtered_arr[0]["commands"][0]["command"], "/hello");
        assert_eq!(filtered_arr[0]["hooks"][0]["point"], "prompt:transform");
        assert_eq!(
            filtered_arr[0]["workflow_nodes"][0]["node_type"],
            "plugin:wb-step"
        );

        // 2. list_plugin_commands
        let cmds_val = crate::protocol::dispatch_rpc(
            &backend,
            "list_plugin_commands",
            serde_json::json!({}),
        )
        .await
        .expect("list_plugin_commands RPC 应成功");
        let cmds_arr = cmds_val.as_array().unwrap();
        assert!(cmds_arr
            .iter()
            .any(|c| c["command"] == "/hello" && c["plugin_name"] == plugin_name));

        // 3. execute_plugin_command
        let exec_val = crate::protocol::dispatch_rpc(
            &backend,
            "execute_plugin_command",
            serde_json::json!({
                "input": {
                    "command": "HELLO",
                    "args": "zero-flow",
                    "flow_id": "flow-123",
                    "workspace_id": "ws-456"
                }
            }),
        )
        .await
        .expect("execute_plugin_command RPC 应成功");
        assert_eq!(exec_val["command"], "/hello");
        assert_eq!(exec_val["plugin_name"], plugin_name);
        assert_eq!(
            exec_val["output"],
            "hello:/hello:zero-flow:flow=flow-123:ws=ws-456:src=workbench"
        );

        // 4. list_plugin_workflow_nodes
        let nodes_val = crate::protocol::dispatch_rpc(
            &backend,
            "list_plugin_workflow_nodes",
            serde_json::json!({}),
        )
        .await
        .expect("list_plugin_workflow_nodes RPC 应成功");
        let nodes_arr = nodes_val.as_array().unwrap();
        assert!(nodes_arr
            .iter()
            .any(|n| n["node_type"] == "plugin:wb-step" && n["plugin_name"] == plugin_name));

        // 5. save_plugin_config 与 get_plugin_config（密钥隔离、无明文泄露、留空/掩码保持不变）
        let raw_secret = "sk-workbench-secret-998877";
        let saved_val = crate::protocol::dispatch_rpc(
            &backend,
            "save_plugin_config",
            serde_json::json!({
                "input": {
                    "plugin_name": plugin_name,
                    "values": {
                        "endpoint": "https://api.example.test",
                        "api_key": raw_secret,
                        "retries": 3
                    }
                }
            }),
        )
        .await
        .expect("save_plugin_config RPC 应成功");
        let saved_dto: PluginConfigViewDto = serde_json::from_value(saved_val).unwrap();
        assert_eq!(saved_dto.plugin_name, plugin_name);
        assert_eq!(saved_dto.values["endpoint"], "https://api.example.test");
        assert_eq!(saved_dto.values["retries"], 3);
        assert_eq!(saved_dto.values["api_key"], zf_host::SECRET_MASK);
        assert_eq!(saved_dto.secret_fields_set, vec!["api_key".to_string()]);
        assert!(saved_dto.warning.is_none());

        // 校验 SQLite plugin_configs 中无明文，且 SecretVault 已加密落盘
        let ns = zf_host::plugin_namespace(storage_origin, plugin_name);
        let db_raw = backend
            .store
            .plugin_config_get(storage_origin, plugin_name)
            .unwrap()
            .expect("SQLite 应已写入插件配置");
        assert!(!db_raw.contains(raw_secret), "SQLite 严禁存储密钥明文");
        assert!(db_raw.contains(&format!("vault:plugin:{ns}:api_key")));
        assert_eq!(
            cfg_store
                .secrets()
                .get(&format!("plugin:{ns}:api_key"))
                .unwrap()
                .as_deref(),
            Some(raw_secret)
        );
        // 校验热推送已触发且不含明文
        let pushed_cfg = LAST_WB_EXT_CONFIG
            .lock()
            .unwrap()
            .clone()
            .expect("保存后应触发插件 on_config_change 热推送");
        assert!(!pushed_cfg.contains(raw_secret), "热推送给插件的 JSON 严禁含明文");

        // get_plugin_config 仅返回 SECRET_MASK，绝不返回明文
        let got_val = crate::protocol::dispatch_rpc(
            &backend,
            "get_plugin_config",
            serde_json::json!({ "plugin_name": plugin_name }),
        )
        .await
        .expect("get_plugin_config RPC 应成功");
        let got_str = got_val.to_string();
        assert!(!got_str.contains(raw_secret), "get_plugin_config 严禁泄露明文");
        assert_eq!(got_val["values"]["api_key"], zf_host::SECRET_MASK);
        assert_eq!(got_val["secret_fields_set"], serde_json::json!(["api_key"]));
        assert!(got_val["settings_schema"]["properties"]["api_key"]["x-secret"]
            .as_bool()
            .unwrap_or(false));

        // 再次保存传 SECRET_MASK 或空字符串 "" 时，原密钥必须保持不变
        for keep_sentinel in [zf_host::SECRET_MASK, ""] {
            let re_saved = crate::protocol::dispatch_rpc(
                &backend,
                "save_plugin_config",
                serde_json::json!({
                    "input": {
                        "plugin_name": plugin_name,
                        "values": {
                            "endpoint": "https://api-v2.example.test",
                            "api_key": keep_sentinel,
                            "retries": 5
                        }
                    }
                }),
            )
            .await
            .expect("留空或传掩码再次保存插件配置应成功");
            assert_eq!(re_saved["values"]["api_key"], zf_host::SECRET_MASK);
            assert_eq!(re_saved["values"]["endpoint"], "https://api-v2.example.test");
            assert_eq!(
                cfg_store
                    .secrets()
                    .get(&format!("plugin:{ns}:api_key"))
                    .unwrap()
                    .as_deref(),
                Some(raw_secret),
                "传 `{keep_sentinel}` 再次保存时原密钥必须保持不变"
            );
        }

        // 6. 全部 6 个新 RPC 端点必须严格 deny_unknown_fields
        let bad_cases = [
            (
                "list_plugin_extensions",
                serde_json::json!({ "plugin_name": plugin_name, "unknown_field": 1 }),
            ),
            (
                "get_plugin_config",
                serde_json::json!({ "plugin_name": plugin_name, "trust_store_path": "/tmp/x" }),
            ),
            (
                "save_plugin_config",
                serde_json::json!({
                    "input": { "plugin_name": plugin_name, "values": {} },
                    "unexpected": true
                }),
            ),
            (
                "save_plugin_config",
                serde_json::json!({
                    "input": {
                        "plugin_name": plugin_name,
                        "values": {},
                        "trust_store_path": "/tmp/evil"
                    }
                }),
            ),
            (
                "list_plugin_commands",
                serde_json::json!({ "bogus": "nope" }),
            ),
            (
                "execute_plugin_command",
                serde_json::json!({
                    "input": { "command": "/hello", "args": "" },
                    "rogue": 42
                }),
            ),
            (
                "execute_plugin_command",
                serde_json::json!({
                    "input": { "command": "/hello", "args": "", "rogue": 42 }
                }),
            ),
            (
                "list_plugin_workflow_nodes",
                serde_json::json!({ "rogue": true }),
            ),
        ];
        for (method, bad_params) in bad_cases {
            let err = crate::protocol::dispatch_rpc(&backend, method, bad_params)
                .await
                .expect_err(&format!("RPC `{method}` 必须拒绝未知字段"));
            assert!(
                err.contains("RPC 参数解析失败") && err.contains("unknown field"),
                "RPC `{method}` 未知字段错误信息不符预期: {err}"
            );
        }

        // 7. 无必填参数 RPC 兼容省略 params（Value::Null）
        for method in [
            "list_plugin_extensions",
            "list_plugin_commands",
            "list_plugin_workflow_nodes",
        ] {
            let null_res =
                crate::protocol::dispatch_rpc(&backend, method, serde_json::Value::Null)
                    .await
                    .expect(&format!("RPC `{method}` 传入 null params 应被归一化为 {{}}"));
            assert!(
                null_res.is_array(),
                "RPC `{method}` 返回值应为数组，实际: {null_res}"
            );
        }

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn unsafe_settings_schema_never_falls_back_to_plaintext() {
        use zf_contracts::zeroflow_extension::extension::ExtensionManifest;
        let tmp = tempfile::tempdir().unwrap();
        let builtins = tmp.path().join("builtins");
        std::fs::create_dir_all(&builtins).unwrap();
        let name = "zf.test.workbench.ext";
        let extra = [(name, &TEST_WORKBENCH_EXT_STATIC)];
        let backend =
            WorkbenchBackend::boot_with_extra_plugins(tmp.path().join("data"), builtins, &extra)
                .await
                .unwrap();
        let host = &backend.zpf_host;
        let origin = "local:zf-test-workbench-ext";
        host.register_host_api_caller(zf_host::AuthenticatedCaller {
            origin: origin.into(),
            storage_origin: origin.into(),
            name: name.into(),
            version: "0.1.0".into(),
            tag: zf_host::compute_caller_tag(ZF_PUBLISHER),
            permissions: toml::Table::new(),
        });
        let manifest = |settings_schema_json| ExtensionManifest {
            tools: vec![],
            commands: vec![],
            hooks: vec![],
            workflow_nodes: vec![],
            settings_schema_json,
        };
        let cfg = host.plugin_config_store().unwrap();
        for raw in [
            serde_json::json!({"properties":{"auth":{"properties":{"token":{"x-secret":true}}}}}),
            serde_json::json!({"description":"x".repeat(128 * 1024), "properties":{"key":{"x-secret":true}}}),
        ] {
            host.extension_hub()
                .register_manifest(name, manifest(Some(raw.to_string())));
            let values = serde_json::json!({"auth":{"token":"private"}, "key":"private"});
            let err = backend
                .svc_save_plugin_config(SavePluginConfigInput {
                    plugin_name: name.into(),
                    values: values.as_object().unwrap().clone(),
                })
                .await
                .unwrap_err();
            assert!(err.contains("Schema") && !err.contains("private"));
            assert!(backend.svc_get_plugin_config(name).is_err());
            assert!(cfg
                .store()
                .plugin_config_get(origin, name)
                .unwrap()
                .is_none());
        }
        host.extension_hub().register_manifest(name, manifest(None));
        let saved = backend
            .svc_save_plugin_config(SavePluginConfigInput {
                plugin_name: name.into(),
                values: serde_json::json!({"retries":3})
                    .as_object()
                    .unwrap()
                    .clone(),
            })
            .await
            .unwrap();
        assert_eq!(saved.values["retries"], 3);
        assert!(backend
            .svc_get_plugin_config(name)
            .unwrap()
            .settings_schema
            .is_none());
        backend.shutdown().await;
    }

    #[tokio::test]
    async fn save_plugin_config_rejects_vault_prefix_missing_required_and_warns_on_hotpush_error() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let builtins_dir = tmp.path().join("builtins");
        std::fs::create_dir_all(&builtins_dir).unwrap();

        let extra: [(&str, &'static zf_host::StaticPlugin); 1] =
            [("zf.test.workbench.ext", &TEST_WORKBENCH_EXT_STATIC)];
        let backend = WorkbenchBackend::boot_with_extra_plugins(data_dir, builtins_dir, &extra)
            .await
            .expect("带静态测试扩展插件的工作台应能正常启动");

        let plugin_name = "zf.test.workbench.ext";
        let storage_origin = "local:zf-test-workbench-ext-00000002";
        backend
            .zpf_host
            .register_host_api_caller(zf_host::AuthenticatedCaller {
                origin: storage_origin.to_string(),
                storage_origin: storage_origin.to_string(),
                name: plugin_name.to_string(),
                version: "0.1.0".to_string(),
                tag: zf_host::compute_caller_tag(ZF_PUBLISHER),
                permissions: toml::Table::new(),
            });

        // 1. 首次未设置必填 x-secret 时，传入 vault: 前缀 / 空串 / 掩码均必须被拒绝
        let ns = zf_host::plugin_namespace(storage_origin, plugin_name);
        let fake_vault_ref = format!("vault:plugin:{ns}:api_key");
        for sentinel in [fake_vault_ref.as_str(), "", zf_host::SECRET_MASK, "vault:any:ref"] {
            let err = backend
                .svc_save_plugin_config(SavePluginConfigInput {
                    plugin_name: plugin_name.to_string(),
                    values: serde_json::json!({
                        "endpoint": "https://api.example.test",
                        "api_key": sentinel,
                    })
                    .as_object()
                    .unwrap()
                    .clone(),
                })
                .await
                .expect_err(&format!(
                    "首次未设置必填 x-secret 时传入 `{sentinel}` 必须被拒绝"
                ));
            assert!(
                err.contains("缺少必填密钥配置项"),
                "期望缺少必填密钥提示，实际: {err}"
            );
        }

        // 2. 缺少必填非密钥项 endpoint（缺失或空白字符串）必须返回清晰中文错误
        for bad_values in [
            serde_json::json!({ "api_key": "sk-real-secret-999" }),
            serde_json::json!({ "endpoint": "   ", "api_key": "sk-real-secret-999" }),
        ] {
            let err = backend
                .svc_save_plugin_config(SavePluginConfigInput {
                    plugin_name: plugin_name.to_string(),
                    values: bad_values.as_object().unwrap().clone(),
                })
                .await
                .expect_err("缺少必填非密钥项 endpoint 时必须被拒绝");
            assert!(
                err.contains("缺少必填配置项") && err.contains("endpoint"),
                "期望缺少必填配置项提示，实际: {err}"
            );
        }

        // 3. 热推送 on_config_change 失败时仍应返回 Ok（配置已落盘且 warning 非空）
        let saved = backend
            .svc_save_plugin_config(SavePluginConfigInput {
                plugin_name: plugin_name.to_string(),
                values: serde_json::json!({
                    "endpoint": "https://hotpush-warn.example.test",
                    "api_key": "sk-hotpush-secret-001",
                    "retries": 2
                })
                .as_object()
                .unwrap()
                .clone(),
            })
            .await
            .expect("热推送失败不应导致保存接口报错，应落盘并返回 warning");

        assert_eq!(saved.values["endpoint"], "https://hotpush-warn.example.test");
        assert_eq!(saved.values["api_key"], zf_host::SECRET_MASK);
        let warn = saved
            .warning
            .as_deref()
            .expect("热推送失败时 warning 必须非空");
        assert!(
            warn.contains("热推送至运行中插件失败") && warn.contains("模拟热推送回调失败"),
            "warning 文案不符预期: {warn}"
        );
        // 确认配置确实已持久化
        let reloaded = backend
            .svc_get_plugin_config(plugin_name)
            .expect("持久化后的配置应可正常读取");
        assert_eq!(
            reloaded.values["endpoint"],
            "https://hotpush-warn.example.test"
        );
        assert_eq!(reloaded.secret_fields_set, vec!["api_key".to_string()]);

        backend.shutdown().await;
    }

    const TEST_WORKBENCH_UI_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.workbench.ui"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.ui" = "^1.0"

[[provides]]
interface = "zeroflow.ui/ui-provider@1.0.0"
"#;

    struct TestWorkbenchUiImpl;

    #[zpf_sdk::async_trait]
    impl zf_contracts::zeroflow_ui::ui_provider::UiProvider for TestWorkbenchUiImpl {
        async fn list_ui_slots(
            &self,
        ) -> zpf_sdk::Result<
            zpf_codec::WitResult<
                Vec<zf_contracts::zeroflow_ui::ui_provider::UiSlotDescriptor>,
                String,
            >,
        > {
            use zf_contracts::zeroflow_ui::ui_provider::{UiLayer, UiSlotDescriptor, UiSlotKind};
            Ok(zpf_codec::WitResult::Ok(vec![
                UiSlotDescriptor {
                    slot_id: "sidebar-status".into(),
                    kind: UiSlotKind::Sidebar,
                    layer: UiLayer::Declarative,
                    title: "状态侧栏".into(),
                    icon: Some("activity".into()),
                    entry_rel_path: None,
                    order: 10,
                },
                UiSlotDescriptor {
                    slot_id: "panel-iframe".into(),
                    kind: UiSlotKind::DrawerTab,
                    layer: UiLayer::Iframe,
                    title: "隔离面板".into(),
                    icon: Some("layout".into()),
                    entry_rel_path: Some("ui/dist/index.html".into()),
                    order: 20,
                },
            ]))
        }

        async fn render_declarative(
            &self,
            slot_id: String,
            ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            match slot_id.as_str() {
                "sidebar-status" => Ok(zpf_codec::WitResult::Ok(format!(
                    r#"{{"type":"card","title":"实时状态","ctx":{ctx_json}}}"#
                ))),
                other => Ok(zpf_codec::WitResult::Err(format!("未知插槽 `{other}`"))),
            }
        }

        async fn invoke_action(
            &self,
            slot_id: String,
            action_id: String,
            payload_json: String,
            ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            match action_id.as_str() {
                "refresh" => Ok(zpf_codec::WitResult::Ok(format!(
                    r#"{{"ok":true,"slot":"{slot_id}","payload":{payload_json},"ctx":{ctx_json}}}"#
                ))),
                "plain-text" => Ok(zpf_codec::WitResult::Ok("已完成纯文本动作".into())),
                other => Ok(zpf_codec::WitResult::Err(format!("未知动作 `{other}`"))),
            }
        }
    }

    struct TestWorkbenchUiPlugin {
        ctx: zpf_sdk::HostContext,
    }

    #[zpf_sdk::async_trait]
    impl zpf_sdk::Plugin for TestWorkbenchUiPlugin {
        async fn init(ctx: &zpf_sdk::HostContext) -> zpf_sdk::Result<Self> {
            use zf_contracts::zeroflow_ui::ui_provider;
            ctx.register(ui_provider::INTERFACE, &ui_provider::register_attributes())?;
            Ok(Self { ctx: ctx.clone() })
        }

        async fn invoke(&self, call: zpf_sdk::Call) -> zpf_sdk::Result<zpf_sdk::Reply> {
            let server = zf_contracts::zeroflow_ui::ui_provider::serve_ui_provider(
                &self.ctx,
                TestWorkbenchUiImpl,
            );
            server.dispatch(call).await
        }
    }

    static TEST_WORKBENCH_UI_STATIC: zf_host::StaticPlugin =
        zpf_sdk::static_plugin::<TestWorkbenchUiPlugin>(TEST_WORKBENCH_UI_MANIFEST);

    /// 测试辅助：严格 base64 解码，用于核验 `resolve_plugin_ui_asset` 返回字节完整往返。
    fn decode_base64_for_test(input: &str) -> Vec<u8> {
        let bytes = input.as_bytes();
        assert_eq!(bytes.len() % 4, 0, "base64 长度必须为 4 的倍数");
        let val = |b: u8| -> u8 {
            match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => panic!("非法 base64 字节: {b}"),
            }
        };
        let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
        for chunk in bytes.chunks_exact(4) {
            let a = val(chunk[0]);
            let b = val(chunk[1]);
            out.push((a << 2) | (b >> 4));
            if chunk[2] != b'=' {
                let c = val(chunk[2]);
                out.push((b << 4) | (c >> 2));
                if chunk[3] != b'=' {
                    let d = val(chunk[3]);
                    out.push((c << 6) | d);
                }
            }
        }
        out
    }

    #[test]
    fn plugin_ui_inputs_enforce_deny_unknown_fields() {
        let bad_render = serde_json::json!({
            "plugin_name": "zf.test.workbench.ui",
            "slot_id": "sidebar-status",
            "context": {},
            "unexpected": true
        });
        let render_err = serde_json::from_value::<RenderPluginUiInput>(bad_render)
            .expect_err("RenderPluginUiInput 必须拒绝未知字段");
        assert!(render_err.to_string().contains("unknown field"));

        let bad_action = serde_json::json!({
            "plugin_name": "zf.test.workbench.ui",
            "slot_id": "sidebar-status",
            "action_id": "refresh",
            "rogue_field": 1
        });
        let action_err = serde_json::from_value::<InvokePluginUiActionInput>(bad_action)
            .expect_err("InvokePluginUiActionInput 必须拒绝未知字段");
        assert!(action_err.to_string().contains("unknown field"));
    }

    #[test]
    fn contains_host_abs_path_and_sanitizer_block_non_standard_unix_and_windows_paths() {
        for leaky in [
            "读取 /data/zeroflow/plugins/foo/ui/a.js 失败",
            "插件 `foo` 根目录 `/Library/ZeroFlow/plugins/bar` 不可访问",
            "路径 /app/zeroflow/plugins/baz/ui/index.html 不存在",
            "/nix/store/000abc-plugin/ui/index.html",
            "错误:/custom_root/sub/file.js",
            "无法打开 D:\\ZeroFlow\\plugins\\foo\\ui\\index.html",
            "UNC 路径 \\\\fileserver\\share\\plugin\\ui\\a.js 不可访问",
        ] {
            assert!(
                contains_host_abs_path(leaky),
                "应识别出宿主机绝对路径: {leaky}"
            );
            let sanitized = sanitize_plugin_ui_asset_error(leaky);
            assert!(
                !contains_host_abs_path(&sanitized),
                "脱敏后绝不能保留绝对路径，实际: {sanitized}"
            );
            assert!(!sanitized.contains("/data/"));
            assert!(!sanitized.contains("/Library/"));
            assert!(!sanitized.contains("/app/"));
            assert!(!sanitized.contains("/nix/"));
            assert!(!sanitized.contains("D:\\"));
        }

        // 合法安全文案（URL / MIME / 相对路径 / 中文斜杠枚举）绝不误杀
        for safe in [
            "插件 `foo` UI 静态资产 `ui/dist/index.html` 不存在或不可访问",
            "Content-Type 为 text/html; charset=utf-8",
            "请参考 https://example.com/docs/plugin-ui",
            "本地/远端/离线状态均支持",
        ] {
            assert!(
                !contains_host_abs_path(safe),
                "合法文案不应被误判为宿主机绝对路径: {safe}"
            );
        }
    }

    #[tokio::test]
    async fn dispatch_rpc_handles_all_four_plugin_ui_endpoints_and_security_guards() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let builtins_dir = tmp.path().join("builtins");
        std::fs::create_dir_all(&builtins_dir).unwrap();

        let extra: [(&str, &'static zf_host::StaticPlugin); 1] =
            [("zf.test.workbench.ui", &TEST_WORKBENCH_UI_STATIC)];
        let backend = WorkbenchBackend::boot_with_extra_plugins(data_dir, builtins_dir, &extra)
            .await
            .expect("带静态测试 UI 插件的工作台应能正常启动");

        let plugin_name = "zf.test.workbench.ui";
        let expected_slug = zf_host::plugin_slug(plugin_name);

        // 构造真实插件物理目录，包含合法 ui/ 静态文件与 ui/ 外部敏感文件
        let plugin_dir = tmp.path().join("ui_plugin_root");
        let dist_dir = plugin_dir.join("ui").join("dist");
        std::fs::create_dir_all(&dist_dir).unwrap();
        let index_html = b"<!doctype html><html><body><h1>ZeroFlow UI</h1></body></html>";
        std::fs::write(dist_dir.join("index.html"), index_html).unwrap();
        std::fs::write(plugin_dir.join("package.json"), r#"{"secret":"nope"}"#).unwrap();

        // 将测试插件的 L1 + L2 插槽与物理根目录绑定到 ExtensionHub
        use zf_contracts::zeroflow_ui::ui_provider::{UiLayer, UiSlotDescriptor, UiSlotKind};
        let warnings = backend.zpf_host.extension_hub().register_ui_slots(
            plugin_name,
            vec![
                UiSlotDescriptor {
                    slot_id: "sidebar-status".into(),
                    kind: UiSlotKind::Sidebar,
                    layer: UiLayer::Declarative,
                    title: "状态侧栏".into(),
                    icon: Some("activity".into()),
                    entry_rel_path: None,
                    order: 10,
                },
                UiSlotDescriptor {
                    slot_id: "panel-iframe".into(),
                    kind: UiSlotKind::DrawerTab,
                    layer: UiLayer::Iframe,
                    title: "隔离面板".into(),
                    icon: Some("layout".into()),
                    entry_rel_path: Some("ui/dist/index.html".into()),
                    order: 20,
                },
            ],
            Some(plugin_dir.clone()),
        );
        assert!(warnings.is_empty(), "注册 UI 插槽不应产生告警: {warnings:?}");

        // 注册携带网络白名单与恶意注入项的 caller，验证 allowed_net_hosts 清洗透传
        let mut perms = toml::Table::new();
        perms.insert(
            "net".to_string(),
            toml::Value::Array(vec![
                toml::Value::String("api.github.com:443".into()),
                toml::Value::String("evil.test; script-src *".into()),
            ]),
        );
        backend
            .zpf_host
            .register_host_api_caller(zf_host::AuthenticatedCaller {
                origin: "local:zf-test-workbench-ui-00000001".into(),
                storage_origin: "local:zf-test-workbench-ui-00000001".into(),
                name: plugin_name.into(),
                version: "0.1.0".into(),
                tag: zf_host::compute_caller_tag(ZF_PUBLISHER),
                permissions: perms,
            });

        // 1. list_plugin_ui_slots：支持 Value::Null、{} 与 {"kind": "sidebar"}
        for empty_params in [serde_json::Value::Null, serde_json::json!({})] {
            let all_slots =
                crate::protocol::dispatch_rpc(&backend, "list_plugin_ui_slots", empty_params)
                    .await
                    .expect("list_plugin_ui_slots 无过滤应成功");
            let arr = all_slots.as_array().expect("返回应为 JSON 数组");
            assert_eq!(arr.len(), 2);
            assert_eq!(arr[0]["slot_id"], "sidebar-status");
            assert_eq!(arr[1]["slot_id"], "panel-iframe");
        }
        let sidebar_only = crate::protocol::dispatch_rpc(
            &backend,
            "list_plugin_ui_slots",
            serde_json::json!({ "kind": "sidebar" }),
        )
        .await
        .expect("按 kind=sidebar 过滤 list_plugin_ui_slots 应成功");
        let sidebar_arr = sidebar_only.as_array().unwrap();
        assert_eq!(sidebar_arr.len(), 1);
        assert_eq!(sidebar_arr[0]["slot_id"], "sidebar-status");
        assert_eq!(sidebar_arr[0]["kind"], "sidebar");

        // 2. render_plugin_declarative_ui：context 省略自动归一化 {} 且返回 JSON 对象
        let rendered_default = crate::protocol::dispatch_rpc(
            &backend,
            "render_plugin_declarative_ui",
            serde_json::json!({
                "input": {
                    "plugin_name": plugin_name,
                    "slot_id": "sidebar-status"
                }
            }),
        )
        .await
        .expect("省略 context 渲染 L1 声明式 UI 应成功");
        assert_eq!(rendered_default["type"], "card");
        assert_eq!(rendered_default["ctx"], serde_json::json!({}));

        let rendered_with_ctx = crate::protocol::dispatch_rpc(
            &backend,
            "render_plugin_declarative_ui",
            serde_json::json!({
                "input": {
                    "plugin_name": plugin_name,
                    "slot_id": "sidebar-status",
                    "context": { "flow_id": "f-42" }
                }
            }),
        )
        .await
        .expect("携带 context 渲染 L1 声明式 UI 应成功");
        assert_eq!(rendered_with_ctx["ctx"]["flow_id"], "f-42");

        // 空字段与对 L2 iframe 插槽调用声明式渲染均应拒绝
        let empty_render_err = crate::protocol::dispatch_rpc(
            &backend,
            "render_plugin_declarative_ui",
            serde_json::json!({
                "input": { "plugin_name": "  ", "slot_id": "sidebar-status" }
            }),
        )
        .await
        .expect_err("空 plugin_name 必须拒绝");
        assert!(empty_render_err.contains("插件名称不能为空"));

        let iframe_render_err = crate::protocol::dispatch_rpc(
            &backend,
            "render_plugin_declarative_ui",
            serde_json::json!({
                "input": { "plugin_name": plugin_name, "slot_id": "panel-iframe" }
            }),
        )
        .await
        .expect_err("L2 iframe 插槽不支持声明式渲染");
        assert!(iframe_render_err.contains("不支持声明式渲染"));

        // 3. invoke_plugin_ui_action：JSON 响应解析为 Value，非 JSON 纯文本包装为 Value::String
        let empty_action_err = crate::protocol::dispatch_rpc(
            &backend,
            "invoke_plugin_ui_action",
            serde_json::json!({
                "input": {
                    "plugin_name": plugin_name,
                    "slot_id": "sidebar-status",
                    "action_id": "   "
                }
            }),
        )
        .await
        .expect_err("空 action_id 必须拒绝");
        assert!(empty_action_err.contains("UI 动作标识不能为空"));
        let action_json_val = crate::protocol::dispatch_rpc(
            &backend,
            "invoke_plugin_ui_action",
            serde_json::json!({
                "input": {
                    "plugin_name": plugin_name,
                    "slot_id": "sidebar-status",
                    "action_id": "refresh",
                    "payload": { "force": true }
                }
            }),
        )
        .await
        .expect("invoke_plugin_ui_action JSON 响应应成功");
        let action_dto: InvokePluginUiActionResultDto =
            serde_json::from_value(action_json_val).unwrap();
        assert_eq!(action_dto.plugin_name, plugin_name);
        assert_eq!(action_dto.slot_id, "sidebar-status");
        assert_eq!(action_dto.action_id, "refresh");
        assert_eq!(action_dto.result["ok"], true);
        assert_eq!(action_dto.result["payload"]["force"], true);
        assert_eq!(action_dto.result["ctx"], serde_json::json!({}));

        let action_plain_val = crate::protocol::dispatch_rpc(
            &backend,
            "invoke_plugin_ui_action",
            serde_json::json!({
                "input": {
                    "plugin_name": plugin_name,
                    "slot_id": "sidebar-status",
                    "action_id": "plain-text"
                }
            }),
        )
        .await
        .expect("invoke_plugin_ui_action 纯文本响应应成功");
        assert_eq!(action_plain_val["result"], "已完成纯文本动作");

        // 4. resolve_plugin_ui_asset：正常读取与 base64 还原验证
        let asset_val = crate::protocol::dispatch_rpc(
            &backend,
            "resolve_plugin_ui_asset",
            serde_json::json!({
                "plugin_slug": expected_slug,
                "rel_path": "ui/dist/index.html"
            }),
        )
        .await
        .expect("resolve_plugin_ui_asset 应成功读取 ui/dist/index.html");
        let asset_dto: PluginUiAssetDto = serde_json::from_value(asset_val).unwrap();
        assert_eq!(asset_dto.plugin_name, plugin_name);
        assert_eq!(asset_dto.plugin_slug, expected_slug);
        assert_eq!(asset_dto.content_type, "text/html; charset=utf-8");
        assert_eq!(
            decode_base64_for_test(&asset_dto.body_base64),
            index_html,
            "base64 解码后的字节必须与磁盘原文件完全一致"
        );
        assert_eq!(asset_dto.allowed_net_hosts, vec!["api.github.com:443".to_string()]);

        // 5. 越界路径与非活跃/不存在插件必须拒绝且绝不泄露宿主机绝对路径
        let tmp_abs_str = tmp.path().to_string_lossy().to_string();
        for bad_rel in ["package.json", "../package.json", "ui/../package.json"] {
            let err = crate::protocol::dispatch_rpc(
                &backend,
                "resolve_plugin_ui_asset",
                serde_json::json!({
                    "plugin_slug": expected_slug,
                    "rel_path": bad_rel
                }),
            )
            .await
            .expect_err(&format!("越界路径 `{bad_rel}` 必须被拒绝"));
            assert!(
                !err.contains(&tmp_abs_str),
                "越界错误严禁泄露宿主机绝对路径 `{tmp_abs_str}`，实际: {err}"
            );
        }

        let missing_plugin_err = crate::protocol::dispatch_rpc(
            &backend,
            "resolve_plugin_ui_asset",
            serde_json::json!({
                "plugin_slug": "nonexistent_plugin",
                "rel_path": "ui/dist/index.html"
            }),
        )
        .await
        .expect_err("未注册/非活跃插件必须拒绝读取资产");
        assert!(!missing_plugin_err.contains(&tmp_abs_str));

        // 6. 物理根目录不可访问时，错误文案也绝不能泄露宿主机绝对路径
        std::fs::remove_dir_all(&plugin_dir).unwrap();
        let gone_dir_err = crate::protocol::dispatch_rpc(
            &backend,
            "resolve_plugin_ui_asset",
            serde_json::json!({
                "plugin_slug": expected_slug,
                "rel_path": "ui/dist/index.html"
            }),
        )
        .await
        .expect_err("物理根目录删除后必须报错");
        assert!(
            !gone_dir_err.contains(&tmp_abs_str),
            "物理根目录错误严禁泄露宿主机绝对路径 `{tmp_abs_str}`，实际: {gone_dir_err}"
        );

        // 7. 全部 4 个 RPC 端点外层与内层均严格 deny_unknown_fields
        let bad_rpc_cases = [
            (
                "list_plugin_ui_slots",
                serde_json::json!({ "kind": "sidebar", "rogue": 1 }),
            ),
            (
                "render_plugin_declarative_ui",
                serde_json::json!({
                    "input": { "plugin_name": plugin_name, "slot_id": "sidebar-status" },
                    "extra": true
                }),
            ),
            (
                "render_plugin_declarative_ui",
                serde_json::json!({
                    "input": {
                        "plugin_name": plugin_name,
                        "slot_id": "sidebar-status",
                        "extra": true
                    }
                }),
            ),
            (
                "invoke_plugin_ui_action",
                serde_json::json!({
                    "input": {
                        "plugin_name": plugin_name,
                        "slot_id": "sidebar-status",
                        "action_id": "refresh"
                    },
                    "extra": true
                }),
            ),
            (
                "invoke_plugin_ui_action",
                serde_json::json!({
                    "input": {
                        "plugin_name": plugin_name,
                        "slot_id": "sidebar-status",
                        "action_id": "refresh",
                        "extra": true
                    }
                }),
            ),
            (
                "resolve_plugin_ui_asset",
                serde_json::json!({
                    "plugin_slug": expected_slug,
                    "rel_path": "ui/dist/index.html",
                    "extra": "nope"
                }),
            ),
        ];
        for (method, bad_params) in bad_rpc_cases {
            let err = crate::protocol::dispatch_rpc(&backend, method, bad_params)
                .await
                .expect_err(&format!("RPC `{method}` 必须拒绝未知字段"));
            assert!(
                err.contains("RPC 参数解析失败") && err.contains("unknown field"),
                "RPC `{method}` 未知字段错误不符预期: {err}"
            );
        }

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn dispatch_rpc_handles_all_four_plugin_bundle_endpoints_and_deny_unknown_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let builtins_dir = tmp.path().join("builtins");
        std::fs::create_dir_all(&builtins_dir).unwrap();

        let backend = WorkbenchBackend::boot(data_dir, builtins_dir)
            .await
            .expect("工作台应能正常启动");

        // 构造免构建本地 JS 扩展插件
        let plugin_src = tmp.path().join("wb-bundle-js");
        std::fs::create_dir_all(&plugin_src).unwrap();
        std::fs::write(
            plugin_src.join("package.json"),
            r#"{
  "name": "@demo/wb-bundle-ext",
  "version": "0.1.0",
  "description": "Workbench Bundle RPC 测试插件",
  "main": "./index.mjs",
  "zeroflow": {
    "permissions": { "net": ["https://api.wb.test"] },
    "displayName": "WB Bundle Ext",
    "loader": "js",
    "provides": ["zeroflow.extension/extension@1.0.0"],
    "requires": ["zeroflow.host/host-api@^1.0"]
  }
}"#,
        )
        .unwrap();
        std::fs::write(
            plugin_src.join("index.mjs"),
            r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";
export default defineZeroFlowPlugin(async (ctx) => {
  ctx.settingsSchema({
    type: "object",
    properties: {
      endpoint: { type: "string", title: "接口地址" },
      api_key: { type: "string", title: "密钥", "x-secret": true }
    }
  });
});
"#,
        )
        .unwrap();

        // 1. list_plugin_bundles：支持 Value::Null 与 {}
        for empty_params in [serde_json::Value::Null, serde_json::json!({})] {
            let list_val =
                crate::protocol::dispatch_rpc(&backend, "list_plugin_bundles", empty_params)
                    .await
                    .expect("list_plugin_bundles 应成功");
            assert_eq!(list_val.as_array().unwrap().len(), 0);
        }

        // 2. apply_plugin_bundle：先触发权限审批暂停，再审批通过成功应用
        let spec_str = format!("dir:{}", plugin_src.display());
        let bundle_toml = format!(
            r#"
schema = 1
id = "wb-suite"
name = "工作台测试套件"
version = "1.0.0"
description = "RPC 闭环验证"

[[plugins]]
spec = {spec:?}
name = "@demo/wb-bundle-ext"
enabled = true

[plugins.config_overlay]
endpoint = "https://wb.example.test"

[profiles.quiet]
description = "安静模式"
disable_plugins = ["@demo/wb-bundle-ext", "zf.hook.builtin"]
"#,
            spec = spec_str
        );

        let pending_val = crate::protocol::dispatch_rpc(
            &backend,
            "apply_plugin_bundle",
            serde_json::json!({
                "input": {
                    "bundle_content": bundle_toml,
                    "approve_permissions": false,
                    "confirm_cargo_build": false
                }
            }),
        )
        .await
        .expect("apply_plugin_bundle 首次应返回待确认结构化结果");
        assert_eq!(pending_val["requires_confirmation"], true);
        assert_eq!(pending_val["all_succeeded"], false);

        let applied_val = crate::protocol::dispatch_rpc(
            &backend,
            "apply_plugin_bundle",
            serde_json::json!({
                "input": {
                    "bundle_content": bundle_toml,
                    "approve_permissions": true,
                    "confirm_cargo_build": false
                }
            }),
        )
        .await
        .expect("批准权限后 apply_plugin_bundle 应成功");
        assert_eq!(applied_val["all_succeeded"], true);
        assert_eq!(applied_val["requires_confirmation"], false);

        // 3. list_plugin_bundles 应包含已落盘的 wb-suite
        let listed_after = crate::protocol::dispatch_rpc(
            &backend,
            "list_plugin_bundles",
            serde_json::json!({}),
        )
        .await
        .expect("应用后 list_plugin_bundles 应成功");
        let arr = listed_after.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["manifest"]["id"], "wb-suite");

        // 4. export_plugin_bundle 返回规范 TOML
        let exported_val = crate::protocol::dispatch_rpc(
            &backend,
            "export_plugin_bundle",
            serde_json::json!({
                "input": {
                    "id": "wb-exported",
                    "name": "导出配方",
                    "version": "0.1.0",
                    "description": "自动化导出",
                    "include_asset_packages": true
                }
            }),
        )
        .await
        .expect("export_plugin_bundle 应成功");
        assert_eq!(exported_val["manifest"]["id"], "wb-exported");
        let exported_toml = exported_val["toml_content"].as_str().unwrap();
        assert!(exported_toml.contains("@demo/wb-bundle-ext"));
        assert!(exported_toml.contains("https://wb.example.test"));

        // 5. switch_bundle_profile 切换至 quiet 并保护核心插件
        let switched_val = crate::protocol::dispatch_rpc(
            &backend,
            "switch_bundle_profile",
            serde_json::json!({
                "input": {
                    "bundle_id": "wb-suite",
                    "profile": "quiet"
                }
            }),
        )
        .await
        .expect("switch_bundle_profile 应成功");
        assert_eq!(switched_val["active_profile"], "quiet");
        assert_eq!(
            switched_val["unloaded_plugins"],
            serde_json::json!(["@demo/wb-bundle-ext"])
        );
        assert_eq!(
            switched_val["skipped_core_plugins"],
            serde_json::json!(["zf.hook.builtin"])
        );

        // 切回默认基础配置（profile: null）重新加载
        let restored_val = crate::protocol::dispatch_rpc(
            &backend,
            "switch_bundle_profile",
            serde_json::json!({
                "input": {
                    "bundle_id": "wb-suite",
                    "profile": null
                }
            }),
        )
        .await
        .expect("切回基础 Profile 应成功");
        assert!(restored_val["active_profile"].is_null());
        assert_eq!(
            restored_val["loaded_plugins"],
            serde_json::json!(["@demo/wb-bundle-ext"])
        );

        // 6. 严格 deny_unknown_fields（重点验证 apply_plugin_bundle 绝不接受 trust_store_path）
        let bad_cases = [
            (
                "list_plugin_bundles",
                serde_json::json!({ "extra": true }),
            ),
            (
                "export_plugin_bundle",
                serde_json::json!({
                    "input": {
                        "id": "x",
                        "name": "x",
                        "version": "0.1.0",
                        "description": "",
                        "include_asset_packages": false
                    },
                    "extra": 1
                }),
            ),
            (
                "export_plugin_bundle",
                serde_json::json!({
                    "input": {
                        "id": "x",
                        "name": "x",
                        "version": "0.1.0",
                        "description": "",
                        "include_asset_packages": false,
                        "rogue": "bad"
                    }
                }),
            ),
            (
                "apply_plugin_bundle",
                serde_json::json!({
                    "input": {
                        "bundle_content": bundle_toml,
                        "approve_permissions": false,
                        "confirm_cargo_build": false,
                        "trust_store_path": "/tmp/evil-trust.json"
                    }
                }),
            ),
            (
                "apply_plugin_bundle",
                serde_json::json!({
                    "input": {
                        "bundle_content": bundle_toml,
                        "approve_permissions": false,
                        "confirm_cargo_build": false
                    },
                    "trust_store_path": "/tmp/evil-trust.json"
                }),
            ),
            (
                "switch_bundle_profile",
                serde_json::json!({
                    "input": {
                        "bundle_id": "wb-suite",
                        "profile": "quiet",
                        "rogue": true
                    }
                }),
            ),
            (
                "switch_bundle_profile",
                serde_json::json!({
                    "input": {
                        "bundle_id": "wb-suite",
                        "profile": "quiet"
                    },
                    "extra": true
                }),
            ),
        ];
        for (method, bad_params) in bad_cases {
            let err = crate::protocol::dispatch_rpc(&backend, method, bad_params)
                .await
                .expect_err(&format!("RPC `{method}` 必须拒绝未知字段"));
            assert!(
                err.contains("RPC 参数解析失败") && err.contains("unknown field"),
                "RPC `{method}` 未知字段错误不符预期: {err}"
            );
        }

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn usage_services_self_recording_worktree_merge_and_rpc_roundtrip() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("data");
        let builtins_dir = tmp.path().join("builtins");
        fs::create_dir_all(&builtins_dir).unwrap();

        let backend = WorkbenchBackend::boot(data_dir, builtins_dir)
            .await
            .expect("boot workbench");

        // 构造主项目目录与一个通过 `.git/worktrees/<name>/gitdir` 关联的隔离工作树目录
        let main_repo = tmp.path().join("my-project");
        let wt_dir = tmp.path().join("worktrees").join("feat-usage");
        fs::create_dir_all(main_repo.join(".git/worktrees/feat-usage")).unwrap();
        fs::create_dir_all(&wt_dir).unwrap();
        fs::write(
            main_repo.join(".git/worktrees/feat-usage/gitdir"),
            format!("{}\n", wt_dir.join(".git").display()),
        )
        .unwrap();

        let ws = backend
            .svc_register_workspace("MyProject", &main_repo.display().to_string())
            .expect("注册工作空间应成功");
        let mut ev_rx = backend.subscribe_events();

        // 1. 校验初始状态与配置持久化（关闭本机扫描避免测试扫描宿主真实 HOME）
        let init_status = backend.svc_get_usage_status();
        assert!(init_status.enabled);
        assert_eq!(init_status.sources.len(), 11);

        let mut custom_paths = std::collections::HashMap::new();
        custom_paths.insert("claude-code".to_string(), vec!["/tmp/custom-claude".to_string()]);
        let saved_status = backend
            .svc_save_usage_settings(zf_usage::UsageSettings {
                scan_local_logs: false,
                disabled_runtimes: vec!["qoder".to_string()],
                custom_paths,
            })
            .expect("保存用量设置应成功");
        assert!(!saved_status.enabled);
        assert_eq!(
            saved_status
                .sources
                .iter()
                .find(|s| s.runtime_id == "qoder")
                .map(|s| s.status),
            Some(zf_usage::LogDiscoveryStatus::Disabled)
        );
        assert_eq!(
            saved_status.settings.custom_paths.get("claude-code"),
            Some(&vec!["/tmp/custom-claude".to_string()])
        );
        let ev1 = tokio::time::timeout(Duration::from_secs(1), ev_rx.recv())
            .await
            .expect("应收到设置保存广播")
            .expect("广播通道有效");
        assert_eq!(ev1.event, "zeroflow://usage-updated");

        // 2. 写入 4 类 ZeroFlow 自身用量（含 Worktree 子目录路径、缓存读取、未知用量行）
        let base_ms = 1_781_517_600_000_i64;
        backend.record_zeroflow_usage_and_sync(zf_usage::ZeroFlowUsageInput {
            key: Some("wf-wt-1".into()),
            runtime_id: "claude-code".into(),
            kind: zf_usage::UsageKind::Workflow,
            session_id: Some("flow-1".into()),
            project_path: Some(wt_dir.join("apps/desktop").display().to_string()),
            model: "claude-sonnet-4-5".into(),
            at_ms: Some(base_ms),
            input_tokens: 1000,
            output_tokens: 200,
            reasoning_tokens: 0,
            cache_read: 3000,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: false,
        });
        backend.record_zeroflow_usage_and_sync(zf_usage::ZeroFlowUsageInput {
            key: Some("chat-main-1".into()),
            runtime_id: "codex".into(),
            kind: zf_usage::UsageKind::Chat,
            session_id: Some("flow-chat-1".into()),
            project_path: Some(ws.root_path.clone()),
            model: "gpt-5.4".into(),
            at_ms: Some(base_ms + 60_000),
            input_tokens: 500,
            output_tokens: 150,
            reasoning_tokens: 0,
            cache_read: 100,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: false,
        });
        backend.record_zeroflow_usage_and_sync(zf_usage::ZeroFlowUsageInput {
            key: Some("bot-1".into()),
            runtime_id: "pi".into(),
            kind: zf_usage::UsageKind::Assistant,
            session_id: Some("bot:ops:desktop:main".into()),
            project_path: None,
            model: "claude-sonnet-4-5".into(),
            at_ms: Some(base_ms + 120_000),
            input_tokens: 300,
            output_tokens: 50,
            reasoning_tokens: 0,
            cache_read: 0,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: false,
        });
        backend.record_zeroflow_usage_and_sync(zf_usage::ZeroFlowUsageInput {
            key: Some("copilot-1".into()),
            runtime_id: "claude-code".into(),
            kind: zf_usage::UsageKind::Copilot,
            session_id: Some("studio-1".into()),
            project_path: None,
            model: "claude-sonnet-4-5".into(),
            at_ms: Some(base_ms + 180_000),
            input_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            cache_read: 0,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 1,
            reported_cost: None,
            usage_unknown: true,
        });

        // 确认写入已触发 `zeroflow://usage-updated`
        let ev2 = tokio::time::timeout(Duration::from_secs(1), ev_rx.recv())
            .await
            .expect("应收到自身用量写入广播")
            .expect("广播通道有效");
        assert_eq!(ev2.event, "zeroflow://usage-updated");

        // 3. 验证 svc_get_usage_summary 汇总口径与 Worktree 主项目归并
        let query = zf_usage::UsageSummaryQuery {
            range_preset: zf_usage::UsageRangePreset::All,
            scope: zf_usage::UsageScope::ZeroFlow,
            now_ms: Some(base_ms + 600_000),
            ..Default::default()
        };
        let summary = backend
            .svc_get_usage_summary(query.clone())
            .expect("汇总查询应成功");
        // 精确总 Token = (1000+200+3000) + (500+150+100) + (300+50) = 5300
        assert_eq!(summary.totals.total_tokens, 5300);
        assert_eq!(summary.totals.cache_read, 3100);
        assert_eq!(summary.totals.requests, 4);
        assert_eq!(summary.totals.unknown_requests, 1);
        assert_eq!(summary.totals.turns, 4);

        // Worktree 路径与主项目路径均归并到主项目 `ws.root_path` 下（无归属行单独以空串归组）
        let merged_proj = summary
            .breakdowns
            .projects
            .iter()
            .find(|p| p.id == ws.root_path)
            .expect("应将 Worktree 用量归并到主项目路径");
        assert_eq!(merged_proj.total_tokens, 4950);
        assert!(
            !summary
                .breakdowns
                .projects
                .iter()
                .any(|p| p.id.contains("feat-usage")),
            "不应在项目明细中泄露未归并的 Worktree 路径"
        );

        // 4. 验证 CSV / JSON 导出
        let csv = backend
            .svc_export_usage_data(zf_usage::ExportFormat::Csv, query.clone())
            .expect("CSV 导出应成功");
        assert!(csv.contains(&ws.root_path));
        assert!(!csv.contains("feat-usage"));
        let json_export = backend
            .svc_export_usage_data(zf_usage::ExportFormat::Json, query.clone())
            .expect("JSON 导出应成功");
        assert!(json_export.contains(&ws.root_path));

        // 5. 验证全部 5 个远端 RPC 契约（protocol::dispatch_rpc）
        let rpc_status = crate::protocol::dispatch_rpc(
            &backend,
            "get_usage_status",
            serde_json::json!({}),
        )
        .await
        .expect("RPC get_usage_status 应成功");
        assert_eq!(rpc_status["enabled"], false);

        let rpc_summary = crate::protocol::dispatch_rpc(
            &backend,
            "get_usage_summary",
            serde_json::json!({ "query": query }),
        )
        .await
        .expect("RPC get_usage_summary 应成功");
        assert_eq!(rpc_summary["totals"]["total_tokens"], 5300);

        let rpc_scan = crate::protocol::dispatch_rpc(
            &backend,
            "trigger_usage_scan",
            serde_json::json!({ "runtime_id": null, "full_rebuild": false }),
        )
        .await
        .expect("RPC trigger_usage_scan 应成功");
        assert_eq!(rpc_scan["scanning"], false);

        let rpc_save = crate::protocol::dispatch_rpc(
            &backend,
            "save_usage_settings",
            serde_json::json!({
                "settings": {
                    "scan_local_logs": false,
                    "disabled_runtimes": ["pi"],
                    "custom_paths": {}
                }
            }),
        )
        .await
        .expect("RPC save_usage_settings 应成功");
        assert_eq!(rpc_save["settings"]["disabled_runtimes"], serde_json::json!(["pi"]));

        let rpc_export = crate::protocol::dispatch_rpc(
            &backend,
            "export_usage_data",
            serde_json::json!({
                "format": "csv",
                "query": query
            }),
        )
        .await
        .expect("RPC export_usage_data 应成功");
        assert!(rpc_export.as_str().unwrap_or("").contains(&ws.root_path));

        backend.shutdown().await;
    }

    #[tokio::test]
    async fn worktree_service_and_rpc_end_to_end_lifecycle() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root")
            .to_path_buf();
        let tmp = tempfile::tempdir().expect("创建临时目录失败");
        let data_dir = tmp.path().join("home");
        let repo_dir = tmp.path().join("demo-repo");
        let custom_wt_root = tmp.path().join("managed-worktrees");
        fs::create_dir_all(&repo_dir).unwrap();

        let run_git = |dir: &Path, args: &[&str]| {
            let out = hidden_command("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .expect("执行 git 失败");
            assert!(
                out.status.success(),
                "git {:?} 在 {} 失败: {}",
                args,
                dir.display(),
                String::from_utf8_lossy(&out.stderr)
            );
        };
        run_git(&repo_dir, &["init", "-b", "main"]);
        run_git(&repo_dir, &["config", "user.name", "ZeroFlow Test"]);
        run_git(&repo_dir, &["config", "user.email", "test@zeroflow.local"]);
        run_git(&repo_dir, &["config", "commit.gpgsign", "false"]);
        fs::write(repo_dir.join("README.md"), "# Worktree E2E\n").unwrap();
        fs::write(repo_dir.join(".gitignore"), ".env.local\nnode_modules/\n").unwrap();
        run_git(&repo_dir, &["add", "."]);
        run_git(&repo_dir, &["commit", "-m", "initial"]);

        // 准备未跟踪的本地配置与忽略大目录
        fs::write(repo_dir.join(".env.local"), "SECRET_TOKEN=ok\n").unwrap();
        fs::create_dir_all(repo_dir.join("node_modules/pkg")).unwrap();
        fs::write(repo_dir.join("node_modules/pkg/index.js"), "module.exports = 1;\n").unwrap();

        let backend = WorkbenchBackend::boot(data_dir, root).await.unwrap();
        let ws = backend
            .svc_register_workspace("Worktree Demo", &repo_dir.display().to_string())
            .unwrap();

        // 1. 保存全局 Worktree 根目录与项目 Worktree 配置（含安全路径拦截验证）
        let global_saved = backend
            .svc_save_worktree_global_settings(WorktreeGlobalSettings {
                root_dir: Some(custom_wt_root.display().to_string()),
                effective_root_dir: String::new(),
                show_external_worktrees: true,
            })
            .unwrap();
        assert_eq!(
            PathBuf::from(&global_saved.effective_root_dir),
            custom_wt_root
        );
        assert_eq!(
            backend.svc_get_worktree_global_settings().unwrap().effective_root_dir,
            global_saved.effective_root_dir
        );

        let bad_cfg = WorkspaceWorktreeConfig {
            copy_paths: vec!["../escape.txt".into()],
            ..Default::default()
        };
        assert!(backend
            .svc_save_workspace_worktree_config(&ws.id, bad_cfg)
            .is_err());

        let saved_cfg = backend
            .svc_save_workspace_worktree_config(
                &ws.id,
                WorkspaceWorktreeConfig {
                    default_base_branch: Some("main".into()),
                    branch_template: "feat/{slug}".into(),
                    shared_directories: vec!["node_modules".into()],
                    copy_paths: vec![".env.local".into()],
                    setup_command: Some("echo setup-ready-marker".into()),
                    setup_timeout_secs: 60,
                },
            )
            .unwrap();
        assert_eq!(saved_cfg.branch_template, "feat/{slug}");
        assert_eq!(
            backend.svc_get_workspace_worktree_config(&ws.id).unwrap(),
            saved_cfg
        );

        // 2. 分支探测与主目录分支切换
        let branches = backend.svc_list_workspace_branches(&ws.id).unwrap();
        assert!(branches.is_git_repo);
        assert_eq!(branches.current_branch.as_deref(), Some("main"));
        let switched = backend
            .svc_switch_workspace_branch(&ws.id, "dev-tmp", true)
            .unwrap();
        assert_eq!(switched.branch, "dev-tmp");
        let switched_back = backend
            .svc_switch_workspace_branch(&ws.id, "main", false)
            .unwrap();
        assert_eq!(switched_back.branch, "main");

        // 3. 以新建 Worktree 启动普通对话，并验证 Setup 异步完成自动回写 flow 状态与全链路工作目录隔离
        let chat_flow = backend
            .svc_start_plain_chat(
                &ws.id,
                None,
                None,
                Some(SessionWorktreeLaunchOption {
                    mode: SessionWorktreeLaunchMode::New,
                    base_ref: Some("main".into()),
                    branch_name: None,
                    existing_path: None,
                    hint_text: Some("auth refactor".into()),
                }),
            )
            .await
            .unwrap();
        let wt_path_str = chat_flow
            .worktree_path
            .clone()
            .expect("新建 Worktree 会话必须持久化 worktree_path");
        assert_eq!(chat_flow.worktree_branch.as_deref(), Some("feat/auth-refactor"));
        assert_eq!(chat_flow.worktree_base.as_deref(), Some("main"));
        assert!(Path::new(&wt_path_str).join(".env.local").is_file());
        assert!(Path::new(&wt_path_str).join("node_modules/pkg/index.js").is_file());

        // 等待后台异步 Setup 完成
        let mut setup_done = false;
        for _ in 0..80 {
            let st = backend.svc_get_worktree_setup_log(&wt_path_str).unwrap();
            if st.state == WorktreeSetupStatus::Ready {
                assert!(st.log_tail.contains("setup-ready-marker"));
                setup_done = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(setup_done, "后台 Worktree Setup 应在超时内变为 Ready");
        let refreshed_chat = backend.store.get_flow(&chat_flow.flow_id).unwrap();
        assert_eq!(refreshed_chat.worktree_state.as_deref(), Some("ready"));

        // 校验 OrchestratorService 自动将工作目录隔离到会话 Worktree，而无 Worktree 会话保持主目录
        let main_chat = backend
            .svc_start_plain_chat(&ws.id, None, None, None)
            .await
            .unwrap();
        assert!(main_chat.worktree_path.is_none());
        let (_, orch) = backend.get_workspace_services(&ws.id).await.unwrap();
        assert!(crate::worktree::worktree_paths_equal(
            &orch.resolve_flow_workdir(&chat_flow.flow_id),
            Path::new(&wt_path_str)
        ));
        assert!(crate::worktree::worktree_paths_equal(
            &orch.resolve_flow_workdir(&main_chat.flow_id),
            &repo_dir
        ));

        // 4. 复用已有 Worktree 启动工作流会话，并验证跨项目列表中的 bound_sessions 与 setup_state
        let simple_yaml = r#"
schema: zeroflow/v1
id: wt-reuse-demo
name: 复用工作树测试流
version: 1.0.0
nodes:
  - id: step1
    order: 1
    name: 执行步骤
"#;
        let reused_flow = backend
            .svc_start_flow(
                &ws.id,
                simple_yaml,
                serde_json::json!({ "user_request": "校验复用" }),
                Some("flow-reuse-wt".into()),
                Some(SessionWorktreeLaunchOption {
                    mode: SessionWorktreeLaunchMode::Existing,
                    base_ref: None,
                    branch_name: None,
                    existing_path: Some(wt_path_str.clone()),
                    hint_text: None,
                }),
            )
            .await
            .unwrap();
        assert_eq!(reused_flow.worktree_path.as_deref(), Some(wt_path_str.as_str()));

        let all_wts = backend.svc_list_all_worktrees(None, true).unwrap();
        let target_wt = all_wts
            .iter()
            .find(|w| crate::worktree::worktree_paths_equal(Path::new(&w.path), Path::new(&wt_path_str)))
            .expect("list_all_worktrees 应包含新建的托管 Worktree");
        assert_eq!(target_wt.workspace_name, "Worktree Demo");
        assert_eq!(target_wt.bound_sessions.len(), 2);
        assert_eq!(target_wt.setup_state, Some(WorktreeState::Ready));

        // 5. 在 Worktree 内制造未合并提交与未提交文件，验证 inspect_worktree 与 remove_worktree_safe
        let wt_dir = PathBuf::from(&wt_path_str);
        fs::write(wt_dir.join("feature.txt"), "hello feature\n").unwrap();
        run_git(&wt_dir, &["add", "feature.txt"]);
        run_git(&wt_dir, &["commit", "-m", "add feature"]);
        fs::write(wt_dir.join("dirty.txt"), "uncommitted\n").unwrap();

        let insp = backend
            .svc_inspect_worktree(&ws.id, &wt_path_str)
            .await
            .unwrap();
        assert_eq!(insp.uncommitted_count, 1);
        assert_eq!(insp.ahead_commits, 1);
        assert!(!insp.merged_into_base);
        assert!(insp.at_stake);
        assert_eq!(insp.bound_sessions.len(), 2);

        let rm_res = backend
            .svc_remove_worktree_safe(&ws.id, &wt_path_str, WorktreeBranchAction::ForceDelete, true)
            .await
            .unwrap();
        assert!(rm_res.removed_dir);
        assert!(rm_res.deleted_branch);
        assert!(rm_res.saved_ref.is_some());
        assert!(rm_res.recover_command.is_some());
        assert!(!wt_dir.exists());
        // 绑定的两条会话均被标记为 removed
        assert_eq!(
            backend
                .store
                .get_flow(&chat_flow.flow_id)
                .unwrap()
                .worktree_state
                .as_deref(),
            Some("removed")
        );
        assert_eq!(
            backend
                .store
                .get_flow(&reused_flow.flow_id)
                .unwrap()
                .worktree_state
                .as_deref(),
            Some("removed")
        );

        // 6. 外部误删目录后，读取 flow 自动感知矫正为 missing，再测试重建与切回主目录
        let mut no_setup_cfg = backend.svc_get_workspace_worktree_config(&ws.id).unwrap();
        no_setup_cfg.setup_command = None;
        backend
            .svc_save_workspace_worktree_config(&ws.id, no_setup_cfg)
            .unwrap();

        let missing_flow = backend
            .svc_start_plain_chat(
                &ws.id,
                None,
                None,
                Some(SessionWorktreeLaunchOption {
                    mode: SessionWorktreeLaunchMode::New,
                    base_ref: Some("main".into()),
                    branch_name: Some("feat/missing-case".into()),
                    existing_path: None,
                    hint_text: None,
                }),
            )
            .await
            .unwrap();
        let missing_wt_path = missing_flow.worktree_path.clone().unwrap();
        assert_eq!(missing_flow.worktree_state.as_deref(), Some("ready"));
        fs::remove_dir_all(&missing_wt_path).unwrap();

        // svc_list_flows 自动检测并持久化 missing
        let listed_flows = backend.svc_list_flows(&ws.id).unwrap();
        let detected = listed_flows
            .iter()
            .find(|f| f.flow_id == missing_flow.flow_id)
            .unwrap();
        assert_eq!(detected.worktree_state.as_deref(), Some("missing"));
        assert_eq!(
            backend
                .store
                .get_flow(&missing_flow.flow_id)
                .unwrap()
                .worktree_state
                .as_deref(),
            Some("missing")
        );

        // 重建 Worktree
        let recreated = backend
            .svc_recreate_session_worktree(
                &ws.id,
                &missing_flow.flow_id,
                WorktreeRecreateMode::Recreate,
            )
            .await
            .unwrap();
        let recreated_path = recreated.worktree_path.clone().unwrap();
        assert!(Path::new(&recreated_path).is_dir());
        assert_eq!(recreated.worktree_state.as_deref(), Some("ready"));

        // 回落主目录
        let fallback_flow = backend
            .svc_recreate_session_worktree(
                &ws.id,
                &missing_flow.flow_id,
                WorktreeRecreateMode::FallbackMain,
            )
            .await
            .unwrap();
        assert!(fallback_flow.worktree_path.is_none());
        assert!(fallback_flow.worktree_state.is_none());

        // 7. 验证全部核心 Worktree RPC 闭环（protocol::dispatch_rpc）
        let rpc_branches = crate::protocol::dispatch_rpc(
            &backend,
            "list_workspace_branches",
            serde_json::json!({ "workspace_id": ws.id }),
        )
        .await
        .expect("RPC list_workspace_branches 应成功");
        assert_eq!(rpc_branches["current_branch"], "main");

        let rpc_created = crate::protocol::dispatch_rpc(
            &backend,
            "create_worktree",
            serde_json::json!({
                "workspace_id": ws.id,
                "spec": {
                    "base_ref": "main",
                    "branch_name": "feat/rpc-batch",
                    "run_setup": false
                }
            }),
        )
        .await
        .expect("RPC create_worktree 应成功");
        let rpc_wt_path = rpc_created["worktree"]["path"]
            .as_str()
            .expect("返回应含 path")
            .to_string();

        let rpc_all = crate::protocol::dispatch_rpc(
            &backend,
            "list_all_worktrees",
            serde_json::json!({ "workspace_id": null, "include_external": true }),
        )
        .await
        .expect("RPC list_all_worktrees 应成功");
        assert!(rpc_all
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["branch"] == "feat/rpc-batch"));

        let rpc_insp = crate::protocol::dispatch_rpc(
            &backend,
            "inspect_worktree",
            serde_json::json!({ "workspace_id": ws.id, "worktree_path": rpc_wt_path }),
        )
        .await
        .expect("RPC inspect_worktree 应成功");
        assert_eq!(rpc_insp["branch"], "feat/rpc-batch");

        let rpc_batch = crate::protocol::dispatch_rpc(
            &backend,
            "batch_remove_worktrees",
            serde_json::json!({
                "items": [
                    {
                        "workspace_id": ws.id,
                        "worktree_path": rpc_wt_path,
                        "branch_action": "delete_if_merged",
                        "force_remove_dir": false
                    },
                    {
                        "workspace_id": ws.id,
                        "worktree_path": recreated_path,
                        "branch_action": "keep",
                        "force_remove_dir": true
                    }
                ]
            }),
        )
        .await
        .expect("RPC batch_remove_worktrees 应成功");
        assert_eq!(rpc_batch["succeeded"], 2);
        assert_eq!(rpc_batch["failed"].as_array().unwrap().len(), 0);
        assert_eq!(rpc_batch["preserved_branches"].as_array().unwrap().len(), 1);

        let rpc_global = crate::protocol::dispatch_rpc(
            &backend,
            "get_worktree_global_settings",
            serde_json::json!({}),
        )
        .await
        .expect("RPC get_worktree_global_settings 应成功");
        assert_eq!(rpc_global["show_external_worktrees"], true);

        let rpc_open_err = crate::protocol::dispatch_rpc(
            &backend,
            "open_path_in_file_manager",
            serde_json::json!({ "path": repo_dir.display().to_string() }),
        )
        .await
        .expect_err("远端 RPC 不应支持打开本地文件管理器");
        assert!(rpc_open_err.contains("远端宿主不支持直接打开本地文件管理器"));

        backend.shutdown().await;
    }
}

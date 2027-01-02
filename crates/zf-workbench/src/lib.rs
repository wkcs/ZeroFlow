//! ZeroFlow 无头工作台核心后端与远端 RPC 服务（供桌面本地宿主与 SSH/WSL 远端 `zf serve` 共用）。

pub mod assets;
pub mod bot_ops;
pub mod copilot;
pub mod daemon;
pub mod notifier;
pub mod ports;
pub mod protocol;
pub mod remote_listener;
pub mod server;
pub mod service;
pub mod service_runtime_v3;
pub mod service_runtime_v3_ops;
pub mod state;
pub mod terminal;
pub mod worktree;

pub use assets::{
    embedded_assets_fingerprint, materialize_embedded_assets,
    resolve_or_materialize_builtins_root, resolve_zeroflow_home_dir,
};
pub use protocol::{dispatch_rpc, WireMessage, PROTOCOL_VERSION, RPC_FRAME_PREFIX};
pub use service::{
    contains_host_abs_path, sanitize_plugin_ui_asset_error, AgentProfileInput,
    ApplyPluginBundleInput, ArtifactPreviewDto, AssetAgentDto, AssetMarketCatalogDto,
    AssetPluginExportResultDto, AssetPluginSummaryDto, AssetTemplateDto, AssetWorkflowDto,
    ChatAttachmentInput, ChatAttachmentPreviewDto, ExecuteOutcomeDto, ExecutePluginCommandInput,
    ExecutePluginCommandResultDto, ExportCustomAssetPluginInput, ExportPluginBundleInput,
    ExportPluginBundleResultDto, FleetAuditBundleDto, FlowDetailDto, FsDirListingDto, FsEntryDto,
    FsFileContentDto, FsSearchHitDto, HookCapabilitiesDto, HostInfoDto, InvokePluginUiActionInput,
    InvokePluginUiActionResultDto, MarketPublishParams, MergedConfigPreviewDto, ModelDescriptorDto,
    PluginConfigViewDto, PluginUiAssetDto, PromptTemplateItemDto, RecoveryDto, RenderPluginUiInput,
    RuntimeCapabilityDto, RuntimeCommandsResultDto, RuntimeConfigInput, RuntimeInfoDto,
    RuntimeViewDto, SavePluginConfigInput, SharedMcpInput, SharedTemplateInput,
    SlashCommandDescriptorDto, SwitchBundleProfileInput, WorkflowValidationDto,
    WorkspaceConfigInput,
};
pub use service_runtime_v3::{
    FlowRuntimeOptionsResultDto, ModelOptionPreferenceDto, OptionChoiceDto, OptionConflictDto,
    OptionDescriptorDto, OptionValueDto, PermissionModeDto, RuntimePermissionResolveDto,
    SubagentRunDto, UpdateFlowRuntimeOptionsInput,
};
pub use service_runtime_v3_ops::{
    FileDiffEntryDto, NativeFollowupAttachmentInput, SideQuestionTurnDto, TurnDiffRecordDto,
};
pub use zf_orchestrator::{
    FlowRuntimeV3State, QueueModesSnapshot, RewindOrchestratorOutcome, SideQuestionOutcome,
};
pub use state::{NotifyEventDto, WorkbenchBackend, WorkbenchEvent};
pub use terminal::{PtyOpenResultDto, PtyOutputEventDto};

//! ZeroFlow 双核编排协同层、执行环境装配与会话事件流消费。

pub mod execenv;
pub mod handoff_briefing;
pub mod ipc_handler;
pub mod orchestrator;
pub mod orchestrator_native_ops;
pub mod orchestrator_runtime_v3;
#[cfg(test)]
mod orchestrator_native_ops_tests;
pub mod permission_gateway;
pub mod physical_lock;
pub(crate) mod runtime_v3_bridge;
pub mod session_binding;
pub mod session_handoff;
pub mod session_pool;
pub mod session_title;
pub mod subagent_tracker;
pub mod watchdog;

pub use execenv::{
    build_zeroflow_plugins_mcp_spec, prepare_exec_env, ExecEnvError, ExecEnvSpec,
    NodeContractArtifact, NodeContractContext, NodeContractOutput, PreparedExecEnv,
    ResolvedMcpServer, ResolvedSkillContent,
};
pub use ipc_handler::{ApprovalUpdatedCallback, OrchestratorIpcHandler};
pub use permission_gateway::{
    infer_permission_rank, AutoApproveSource, GatewayDecision, GatewayPermissionRequest,
    GatewayPreDecision, GatewaySessionKind, PendingPermissionSummary, PermissionGateway,
    PermissionGatewayError, PermissionGatewayEvent, PermissionGatewayEventCallback,
    PermissionGatewayOutcome, PermissionRequestSource, ResolvedBatch, WorkflowPhysicalLock,
};
pub use orchestrator::{
    default_mandatory_agent_hooks, preview_merged_agent_config, resolve_scope_orchestration_mode,
    AgentDeltaCallback, AgentExitStatus, AgentMessageSendOutcome, AgentStreamDelta,
    AsyncDispatchReceipt, ChatAttachmentInput, DispatchCompletionMode, NodeMessageOutcome,
    OrchestratorError, OrchestratorService, RecordedToolCall, RecordedWorkEntry, RunOutcome,
    ScopeAdvanceOutcome, StoredChatAttachment, SupervisedRunOutcome, UsageRecordedCallback,
    UsageRecordedEvent,
};
pub use orchestrator_native_ops::{
    FlowRuntimeV3State, ForkOrchestratorOutcome, QueueModesSnapshot, RewindOrchestratorOutcome,
    SideQuestionOutcome,
};
pub use orchestrator_runtime_v3::{
    extra_options_map_to_values, filter_real_extra_options, merge_extra_options_into_map,
    FlowRuntimeOptionsPatch, FlowRuntimeOptionsResult, RuntimeMetadataCallbacks,
};
pub use physical_lock::build_workflow_physical_lock;
pub use runtime_v3_bridge::{
    reject_headless_interaction_async, spawn_reject_headless_interaction,
};
pub use session_binding::{
    narrow_permission_mode_on_runtime_switch, parse_model_effort_catalog_from_cached_scan,
    parse_native_command_names_from_cached_scan, parse_permission_modes_from_cached_scan,
    preview_narrowed_permission_mode_on_switch, reconcile_flow_permission_mode_on_switch,
    reconcile_model_effort_and_options, resolve_source_permission_rank_and_plan, HandoffStrategy,
    ModelEffortCatalog,
};
pub use subagent_tracker::{subagent_status_str, SubagentEventContext, SubagentTracker};
pub use session_pool::{
    compute_stage_fingerprint, AppliedSessionOptions, IdleReaperGuard, OptionSyncPlan,
    PoolEventSubscription, PoolSessionEvent, PooledSessionHandle, SessionOpenAttachments,
    SessionPoolKey, WarmSessionPool, DEFAULT_IDLE_TTL, DEFAULT_MAX_IDLE, DEFAULT_REAP_INTERVAL,
};
pub use watchdog::{
    drain_events_with_watchdog, drain_events_with_watchdog_cancelable,
    drain_pooled_events_with_watchdog_cancelable, WatchdogError,
};

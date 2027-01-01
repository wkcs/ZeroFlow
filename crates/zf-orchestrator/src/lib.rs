//! ZeroFlow 双核编排协同层、执行环境装配与会话事件流消费。

pub mod execenv;
pub mod handoff_briefing;
pub mod ipc_handler;
pub mod orchestrator;
pub mod permission_gateway;
pub(crate) mod runtime_v3_bridge;
pub mod session_binding;
pub mod session_handoff;
pub mod session_pool;
pub mod session_title;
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
pub use session_binding::HandoffStrategy;
pub use session_pool::{
    compute_stage_fingerprint, AppliedSessionOptions, IdleReaperGuard, OptionSyncPlan,
    PoolEventSubscription, PoolSessionEvent, PooledSessionHandle, SessionOpenAttachments,
    SessionPoolKey, WarmSessionPool, DEFAULT_IDLE_TTL, DEFAULT_MAX_IDLE, DEFAULT_REAP_INTERVAL,
};
pub use watchdog::{
    drain_events_with_watchdog, drain_events_with_watchdog_cancelable,
    drain_pooled_events_with_watchdog_cancelable, WatchdogError,
};

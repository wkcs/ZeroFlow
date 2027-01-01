//! ZeroFlow 双核编排协同层、执行环境装配与会话事件流消费。

pub mod execenv;
pub mod handoff_briefing;
pub mod ipc_handler;
pub mod orchestrator;
pub mod session_binding;
pub mod session_handoff;
pub mod session_title;
pub mod watchdog;

pub use execenv::{
    build_zeroflow_plugins_mcp_spec, prepare_exec_env, ExecEnvError, ExecEnvSpec,
    NodeContractArtifact, NodeContractContext, NodeContractOutput, PreparedExecEnv,
    ResolvedMcpServer, ResolvedSkillContent,
};
pub use ipc_handler::{ApprovalUpdatedCallback, OrchestratorIpcHandler};
pub use orchestrator::{
    default_mandatory_agent_hooks, preview_merged_agent_config, resolve_scope_orchestration_mode,
    AgentDeltaCallback, AgentExitStatus, AgentMessageSendOutcome, AgentStreamDelta,
    AsyncDispatchReceipt, ChatAttachmentInput, DispatchCompletionMode, NodeMessageOutcome,
    OrchestratorError, OrchestratorService, RecordedToolCall, RecordedWorkEntry, RunOutcome,
    ScopeAdvanceOutcome, StoredChatAttachment, SupervisedRunOutcome, UsageRecordedCallback,
    UsageRecordedEvent,
};
pub use session_binding::HandoffStrategy;
pub use watchdog::{drain_events_with_watchdog, WatchdogError};

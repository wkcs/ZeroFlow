//! ZeroFlow 双核编排协同层、执行环境装配与语义失活看门狗。

pub mod execenv;
pub mod orchestrator;
pub mod watchdog;

pub use execenv::{
    prepare_exec_env, ExecEnvError, ExecEnvSpec, PreparedExecEnv, ResolvedMcpServer,
    ResolvedSkillContent,
};
pub use orchestrator::{
    default_mandatory_agent_hooks, preview_merged_agent_config, AgentDeltaCallback,
    AgentStreamDelta, OrchestratorError, OrchestratorService, RecordedToolCall, RunOutcome,
};
pub use watchdog::{drain_events_with_watchdog, WatchdogError};

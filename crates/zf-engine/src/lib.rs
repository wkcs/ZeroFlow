//! ZeroFlow 确定性 DAG 编排引擎、`dynamic_dag` 动态展开、局部返工与审批中心。

pub mod approval;
pub mod decider;
pub mod doom_loop;
pub mod engine;
pub mod ipc_handler;
pub mod rsi;
pub mod verifier;
pub mod wave;

pub use approval::{
    relocate_line_with_diff, render_review_feedback, ApprovalError, ApprovalHub, SubmitOutcome,
    WaitOutcome,
};
pub use decider::DeciderError;
pub use doom_loop::{
    normalize_error_fingerprint, DoomLoopConfig, DoomLoopTracker, DoomLoopVerdict,
};
pub use engine::{
    ArchiveFlowOutcome, ContextResetOutcome, EngineError, FlowInitOutcome, NodeOverridePatch,
    NodeReportOutcome, RecoveryPlan, RegisterArtifactParams, StalePropagationReport,
    TimeTravelForkOutcome, WorkflowEngine,
};
pub use ipc_handler::EngineIpcHandler;
pub use rsi::{
    load_active_playbook_lessons, resolve_rsi_home_dir, RsiProposeParams, RSI_MAX_PATCH_BYTES,
    VALID_RSI_DIMENSIONS, VALID_RSI_PATCH_TARGETS, VALID_RSI_ROOT_CAUSES,
};
pub use verifier::{
    collect_node_artifact_digests, collect_node_verifiers, format_verifier_failure_message,
    load_project_harness_config, run_node_verifiers,
};
pub use wave::{collect_wave_handoffs_for_index, compute_scope_waves, ScopeWavePlan, WaveGroup, WaveTaskItem};

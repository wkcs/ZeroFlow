//! ZeroFlow 确定性 DAG 编排引擎、`dynamic_dag` 动态展开、局部返工与审批中心。

pub mod approval;
pub mod decider;
pub mod engine;
pub mod ipc_handler;
pub mod rsi;

pub use approval::{
    relocate_line_with_diff, render_review_feedback, ApprovalError, ApprovalHub, SubmitOutcome,
    WaitOutcome,
};
pub use decider::DeciderError;
pub use engine::{
    ArchiveFlowOutcome, EngineError, FlowInitOutcome, HotWaitApprovalParams, NodeOverridePatch,
    NodeReportOutcome, RecoveryPlan, RegisterArtifactParams, TimeTravelForkOutcome, WorkflowEngine,
};
pub use ipc_handler::EngineIpcHandler;
pub use rsi::{
    load_active_playbook_lessons, resolve_rsi_home_dir, RsiProposeParams, RSI_MAX_PATCH_BYTES,
    VALID_RSI_DIMENSIONS, VALID_RSI_PATCH_TARGETS, VALID_RSI_ROOT_CAUSES,
};

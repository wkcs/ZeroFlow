//! ZeroFlow 确定性 DAG 编排引擎、`dynamic_dag` 动态展开、局部返工与审批中心。

pub mod approval;
pub mod decider;
pub mod engine;
pub mod ipc_handler;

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

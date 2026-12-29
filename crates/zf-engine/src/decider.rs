//! 纯函数状态机迁移校验器（Flow / Node 双层生命周期，无 Step）。

use thiserror::Error;
use zf_contracts::model::{FlowStatus, NodeStatus};

#[derive(Debug, Error)]
pub enum DeciderError {
    #[error("非法工作流状态迁移: {from:?} -> {to:?}")]
    InvalidFlowTransition { from: FlowStatus, to: FlowStatus },
    #[error("非法节点 `{node}` 状态迁移: {from:?} -> {to:?}")]
    InvalidNodeTransition {
        node: String,
        from: NodeStatus,
        to: NodeStatus,
    },
    #[error("目标 `{target}` 返工次数已达上限 `{max_reworks}`")]
    MaxReworksExceeded { target: String, max_reworks: u32 },
}

pub fn parse_flow_status(s: &str) -> FlowStatus {
    match s {
        "pending" => FlowStatus::Pending,
        "running" => FlowStatus::Running,
        "waiting_approval" => FlowStatus::WaitingApproval,
        "paused" => FlowStatus::Paused,
        "completed" => FlowStatus::Completed,
        "failed" => FlowStatus::Failed,
        "cancelled" => FlowStatus::Cancelled,
        "archived" => FlowStatus::Archived,
        _ => FlowStatus::Pending,
    }
}

pub fn flow_status_str(s: FlowStatus) -> &'static str {
    match s {
        FlowStatus::Pending => "pending",
        FlowStatus::Running => "running",
        FlowStatus::WaitingApproval => "waiting_approval",
        FlowStatus::Paused => "paused",
        FlowStatus::Completed => "completed",
        FlowStatus::Failed => "failed",
        FlowStatus::Cancelled => "cancelled",
        FlowStatus::Archived => "archived",
    }
}

pub fn parse_node_status(s: &str) -> NodeStatus {
    match s {
        "pending" => NodeStatus::Pending,
        "ready" => NodeStatus::Ready,
        "expanding" => NodeStatus::Expanding,
        "waiting_plan_approval" => NodeStatus::WaitingPlanApproval,
        "running" => NodeStatus::Running,
        "waiting_for_approval" => NodeStatus::WaitingForApproval,
        "interrupted" => NodeStatus::Interrupted,
        "blocked" => NodeStatus::Blocked,
        "verifying" => NodeStatus::Verifying,
        "waiting_review" => NodeStatus::WaitingReview,
        "reworking" => NodeStatus::Reworking,
        "completed" => NodeStatus::Completed,
        "skipped" => NodeStatus::Skipped,
        "failed" => NodeStatus::Failed,
        "cancelled" => NodeStatus::Cancelled,
        _ => NodeStatus::Pending,
    }
}

pub fn node_status_str(s: NodeStatus) -> &'static str {
    match s {
        NodeStatus::Pending => "pending",
        NodeStatus::Ready => "ready",
        NodeStatus::Expanding => "expanding",
        NodeStatus::WaitingPlanApproval => "waiting_plan_approval",
        NodeStatus::Running => "running",
        NodeStatus::WaitingForApproval => "waiting_for_approval",
        NodeStatus::Interrupted => "interrupted",
        NodeStatus::Blocked => "blocked",
        NodeStatus::Verifying => "verifying",
        NodeStatus::WaitingReview => "waiting_review",
        NodeStatus::Reworking => "reworking",
        NodeStatus::Completed => "completed",
        NodeStatus::Skipped => "skipped",
        NodeStatus::Failed => "failed",
        NodeStatus::Cancelled => "cancelled",
    }
}

pub fn ensure_flow_transition(from: FlowStatus, to: FlowStatus) -> Result<(), DeciderError> {
    if from == to {
        return Ok(());
    }
    let ok = matches!(
        (from, to),
        (FlowStatus::Pending, FlowStatus::Running | FlowStatus::Cancelled)
            | (
                FlowStatus::Running,
                FlowStatus::WaitingApproval
                    | FlowStatus::Paused
                    | FlowStatus::Completed
                    | FlowStatus::Failed
                    | FlowStatus::Cancelled
            )
            | (
                FlowStatus::WaitingApproval,
                FlowStatus::Running | FlowStatus::Paused | FlowStatus::Failed | FlowStatus::Cancelled
            )
            | (
                FlowStatus::Paused,
                FlowStatus::Running
                    | FlowStatus::WaitingApproval
                    | FlowStatus::Completed
                    | FlowStatus::Failed
                    | FlowStatus::Cancelled,
            )
            | (
                FlowStatus::Pending
                | FlowStatus::Running
                | FlowStatus::WaitingApproval
                | FlowStatus::Paused
                | FlowStatus::Completed
                | FlowStatus::Failed
                | FlowStatus::Cancelled,
                FlowStatus::Archived,
            )
            | (
                FlowStatus::Archived,
                FlowStatus::Paused
                    | FlowStatus::Completed
                    | FlowStatus::Cancelled
                    | FlowStatus::Pending
                    | FlowStatus::Running,
            )
    );
    if ok {
        Ok(())
    } else {
        Err(DeciderError::InvalidFlowTransition { from, to })
    }
}

pub fn ensure_node_transition(
    node: &str,
    from: NodeStatus,
    to: NodeStatus,
) -> Result<(), DeciderError> {
    if from == to {
        return Ok(());
    }
    let ok = matches!(
        (from, to),
        (
            NodeStatus::Pending,
            NodeStatus::Ready | NodeStatus::Skipped | NodeStatus::Cancelled
        ) | (
            NodeStatus::Ready,
            NodeStatus::Running
                | NodeStatus::Expanding
                | NodeStatus::Blocked
                | NodeStatus::Skipped
                | NodeStatus::Cancelled
        ) | (
            NodeStatus::Expanding,
            NodeStatus::WaitingPlanApproval
                | NodeStatus::Running
                | NodeStatus::Interrupted
                | NodeStatus::Blocked
                | NodeStatus::Failed
        ) | (
            NodeStatus::WaitingPlanApproval,
            NodeStatus::Running
                | NodeStatus::Expanding
                | NodeStatus::Blocked
                | NodeStatus::Reworking
                | NodeStatus::Failed
                | NodeStatus::Cancelled
        ) | (
            NodeStatus::Running,
            NodeStatus::Expanding
                | NodeStatus::WaitingForApproval
                | NodeStatus::WaitingReview
                | NodeStatus::Interrupted
                | NodeStatus::Blocked
                | NodeStatus::Verifying
                | NodeStatus::Completed
                | NodeStatus::Failed
                | NodeStatus::Cancelled
                | NodeStatus::Reworking
        ) | (
            NodeStatus::WaitingForApproval,
            NodeStatus::Running
                | NodeStatus::Interrupted
                | NodeStatus::Blocked
                | NodeStatus::Cancelled
                | NodeStatus::Failed
        ) | (
            NodeStatus::Interrupted,
            NodeStatus::Running
                | NodeStatus::Ready
                | NodeStatus::Expanding
                | NodeStatus::Reworking
                | NodeStatus::Skipped
                | NodeStatus::Cancelled
        ) | (
            NodeStatus::Blocked,
            NodeStatus::Running
                | NodeStatus::Ready
                | NodeStatus::Expanding
                | NodeStatus::Reworking
                | NodeStatus::Skipped
                | NodeStatus::Failed
                | NodeStatus::Cancelled
        ) | (
            NodeStatus::Verifying,
            NodeStatus::WaitingReview
                | NodeStatus::Completed
                | NodeStatus::Interrupted
                | NodeStatus::Blocked
                | NodeStatus::Failed
                | NodeStatus::Reworking
        ) | (
            NodeStatus::WaitingReview,
            NodeStatus::Running
                | NodeStatus::Completed
                | NodeStatus::Blocked
                | NodeStatus::Reworking
                | NodeStatus::Cancelled
        ) | (
            NodeStatus::Reworking,
            NodeStatus::Ready
                | NodeStatus::Expanding
                | NodeStatus::Running
                | NodeStatus::WaitingReview
                | NodeStatus::Verifying
                | NodeStatus::Completed
                | NodeStatus::Blocked
                | NodeStatus::Failed
                | NodeStatus::Cancelled
        ) | (
            NodeStatus::Failed,
            NodeStatus::Expanding | NodeStatus::Skipped
        ) | (
            NodeStatus::Skipped,
            NodeStatus::Pending | NodeStatus::Ready | NodeStatus::Reworking
        ) | (
            NodeStatus::Completed | NodeStatus::Failed | NodeStatus::Cancelled,
            NodeStatus::Reworking | NodeStatus::Running | NodeStatus::Pending
        )
    );
    if ok {
        Ok(())
    } else {
        Err(DeciderError::InvalidNodeTransition {
            node: node.to_string(),
            from,
            to,
        })
    }
}

pub fn ensure_rework_budget(target: &str, current: u32, max_reworks: u32) -> Result<(), DeciderError> {
    if current >= max_reworks {
        return Err(DeciderError::MaxReworksExceeded {
            target: target.to_string(),
            max_reworks,
        });
    }
    Ok(())
}

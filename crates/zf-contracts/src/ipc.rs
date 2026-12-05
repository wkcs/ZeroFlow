//! 本地 IPC 请求/响应协议与基于 `ZF_RUN_TOKEN` 角色的 RBAC 权限校验。

use serde::{Deserialize, Serialize};

use crate::model::{
    ApprovalPayload, ApprovalVerdict, ArtifactType, InlineCommentThread, RunRole, RunTokenClaims,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcEnvelope {
    pub token: String,
    pub command: IpcCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum IpcCommand {
    ArtifactRegister {
        name: String,
        artifact_type: Option<ArtifactType>,
        from_path: Option<String>,
        from_git: bool,
        metadata: serde_json::Value,
    },
    ArtifactVerify {
        target_node: Option<String>,
    },
    ArtifactRecall {
        target: String,
        level: RecallLevel,
        section: Option<String>,
        offset: Option<usize>,
        limit: Option<usize>,
    },
    ArtifactDiff {
        target: String,
        from_version: Option<u32>,
        to_version: Option<u32>,
    },
    ArtifactList {
        node_key: Option<String>,
    },
    Ask {
        payload: ApprovalPayload,
        hot_wait_ms: Option<u64>,
        resume_session_id: Option<String>,
    },
    PermissionRequest {
        payload: ApprovalPayload,
        hot_wait_ms: Option<u64>,
        resume_session_id: Option<String>,
    },
    ReviewSubmit {
        artifact_key: String,
        patchset_version: Option<u32>,
        title: Option<String>,
    },
    ApprovalStatus {
        approval_id: String,
    },
    FlowStatus,
    FlowNote {
        append: String,
    },
    FlowRework {
        target: String,
        reason: String,
    },
    DispatchRun {
        target: String,
        brief: String,
    },
    DispatchResume {
        target: String,
    },
    DispatchCancel {
        target: String,
    },
    GraphPatch {
        patch_json: serde_json::Value,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecallLevel {
    Summary,
    Section,
    Full,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum IpcResponse {
    Ok {
        data: serde_json::Value,
    },
    Suspended {
        approval_id: String,
        message: String,
    },
    Approved {
        approval_id: String,
        verdict: ApprovalVerdict,
        threads: Vec<InlineCommentThread>,
    },
    Err {
        code: String,
        message: String,
    },
}

/// 严格按 `ZF_RUN_TOKEN` 角色校验是否允许执行指定 IPC 命令（RBAC 矩阵）。
pub fn check_rbac(claims: &RunTokenClaims, cmd: &IpcCommand) -> Result<(), String> {
    match claims.role {
        RunRole::Human | RunRole::Orchestrator => Ok(()),
        RunRole::Executor => match cmd {
            IpcCommand::DispatchRun { .. }
            | IpcCommand::DispatchResume { .. }
            | IpcCommand::DispatchCancel { .. }
            | IpcCommand::FlowNote { .. }
            | IpcCommand::FlowRework { .. }
            | IpcCommand::GraphPatch { .. } => Err(format!(
                "权限拒绝: executor 角色无权调用 `{}`，仅编排 Agent 或人类可执行此操作",
                cmd_name(cmd)
            )),
            IpcCommand::ArtifactRegister { name, .. } => {
                if !claims.allowed_artifacts.is_empty()
                    && !claims.allowed_artifacts.iter().any(|a| a == name)
                {
                    return Err(format!(
                        "权限拒绝: 当前 Step 令牌无权登记交付件 `{name}`（仅允许 {:?}）",
                        claims.allowed_artifacts
                    ));
                }
                Ok(())
            }
            _ => Ok(()),
        },
    }
}

pub fn cmd_name(cmd: &IpcCommand) -> &'static str {
    match cmd {
        IpcCommand::ArtifactRegister { .. } => "artifact.register",
        IpcCommand::ArtifactVerify { .. } => "artifact.verify",
        IpcCommand::ArtifactRecall { .. } => "artifact.recall",
        IpcCommand::ArtifactDiff { .. } => "artifact.diff",
        IpcCommand::ArtifactList { .. } => "artifact.list",
        IpcCommand::Ask { .. } => "approval.ask",
        IpcCommand::PermissionRequest { .. } => "approval.permission",
        IpcCommand::ReviewSubmit { .. } => "approval.review_submit",
        IpcCommand::ApprovalStatus { .. } => "approval.status",
        IpcCommand::FlowStatus => "flow.status",
        IpcCommand::FlowNote { .. } => "flow.note",
        IpcCommand::FlowRework { .. } => "flow.rework",
        IpcCommand::DispatchRun { .. } => "dispatch.run",
        IpcCommand::DispatchResume { .. } => "dispatch.resume",
        IpcCommand::DispatchCancel { .. } => "dispatch.cancel",
        IpcCommand::GraphPatch { .. } => "graph.patch",
    }
}

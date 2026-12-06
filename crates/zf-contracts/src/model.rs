//! ZeroFlow 全系统领域模型、状态机枚举、审批/评审模型、事件与命令定义。

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowStatus {
    Pending,
    Running,
    WaitingApproval,
    Paused,
    Completed,
    Failed,
    Cancelled,
    Archived,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    Pending,
    Ready,
    Expanding,
    WaitingPlanApproval,
    Running,
    WaitingForApproval,
    Interrupted,
    Verifying,
    WaitingReview,
    Reworking,
    Completed,
    Skipped,
    Failed,
    Cancelled,
}

/// 交付件类型：严格仅支持 Markdown 文档、代码与二进制三类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactType {
    Markdown,
    Code,
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactVersionMeta {
    pub artifact_key: String,
    pub version: u32,
    pub artifact_type: ArtifactType,
    pub relative_path: String,
    pub blake3: String,
    pub size_bytes: u64,
    pub mime: String,
    pub git_checkpoint_ref: Option<String>,
    pub changed_files: Vec<String>,
    pub registered_by: String,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub metadata: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalKind {
    Question,
    Permission,
    PlanGate,
    ArtifactReview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Resolved,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalPayload {
    Question {
        title: String,
        prompt: String,
        fields: Vec<QuestionField>,
    },
    Permission {
        title: String,
        action: String,
        resource: String,
        reason: String,
    },
    PlanGate {
        title: String,
        summary: String,
        tasks: Vec<PlanGateTaskSummary>,
    },
    ArtifactReview {
        title: String,
        artifact_key: String,
        artifact_type: ArtifactType,
        patchset_version: u32,
        compare_from_version: Option<u32>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanGateTaskSummary {
    pub id: String,
    pub title: String,
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionField {
    pub key: String,
    pub label: String,
    pub field_type: QuestionFieldType,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default)]
    pub default_value: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionFieldType {
    SingleSelect,
    MultiSelect,
    Text,
    Confirm,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum ApprovalVerdict {
    Answered {
        answers: serde_json::Value,
    },
    Dismissed {
        reason: Option<String>,
    },
    AllowOnce,
    #[serde(alias = "allow_for_step")]
    AllowForNode,
    AllowForFlow,
    Deny {
        reason: String,
    },
    Approve {
        summary: Option<String>,
    },
    RequestChanges {
        summary: String,
        #[serde(default)]
        comments: Vec<DraftInlineComment>,
    },
    Comment {
        summary: String,
        #[serde(default)]
        comments: Vec<DraftInlineComment>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommentSeverity {
    Info,
    Suggestion,
    Blocker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    Old,
    New,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DraftInlineComment {
    pub file_path: String,
    pub side: DiffSide,
    pub line_start: u32,
    pub line_end: u32,
    #[serde(default)]
    pub quoted_snippet: String,
    pub body: String,
    #[serde(default = "default_severity")]
    pub severity: CommentSeverity,
}

fn default_severity() -> CommentSeverity {
    CommentSeverity::Suggestion
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    Open,
    Resolved,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlineComment {
    pub author: String,
    pub created_at: DateTime<Utc>,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InlineCommentThread {
    pub thread_id: String,
    pub flow_id: String,
    pub artifact_key: String,
    pub patchset_version: u32,
    pub file_path: String,
    pub side: DiffSide,
    pub line_start: u32,
    pub line_end: u32,
    pub quoted_snippet: String,
    pub severity: CommentSeverity,
    pub status: ThreadStatus,
    pub comments: Vec<InlineComment>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub approval_id: String,
    pub flow_id: String,
    pub node_key: String,
    pub kind: ApprovalKind,
    pub status: ApprovalStatus,
    pub payload: ApprovalPayload,
    pub verdict: Option<ApprovalVerdict>,
    pub resume_session_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub resolved_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunRole {
    Orchestrator,
    Executor,
    Human,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTokenClaims {
    pub token_id: String,
    pub role: RunRole,
    pub workspace_id: String,
    pub flow_id: String,
    pub node_key: Option<String>,
    /// 本次 Agent 会话的 ZeroFlow 唯一运行 ID（用于精确追踪派发关系、恢复会话与 Agent 间点对点发消息）
    #[serde(default)]
    pub agent_run_id: Option<String>,
    /// 派发本 Agent 的上级编排 Agent 的运行 ID（顶层编排为 None）
    #[serde(default)]
    pub parent_run_id: Option<String>,
    #[serde(default)]
    pub allowed_artifacts: Vec<String>,
    pub expires_at: DateTime<Utc>,
}

impl RunTokenClaims {
    /// 返回编排 Agent 的作用域：`None` 表示顶层总编排 Agent，`Some(node_key)` 表示某个工作流节点的子编排 Agent。
    pub fn orchestrator_scope(&self) -> Option<&str> {
        if self.role != RunRole::Orchestrator {
            return None;
        }
        match self.node_key.as_deref() {
            None | Some("") | Some("_orchestrator") => None,
            Some(scope) => Some(scope),
        }
    }

    /// 判断当前令牌是否为顶层总编排 Agent（或人类）。
    pub fn is_root_orchestrator(&self) -> bool {
        matches!(self.role, RunRole::Human)
            || (self.role == RunRole::Orchestrator && self.orchestrator_scope().is_none())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowEvent {
    pub seq: i64,
    pub flow_id: String,
    pub event_type: String,
    pub actor: String,
    pub node_key: Option<String>,
    pub payload: serde_json::Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LayoutFile {
    pub schema: String,
    #[serde(default)]
    pub nodes: BTreeMap<String, NodeLayout>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeLayout {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub width: Option<f64>,
    #[serde(default)]
    pub height: Option<f64>,
    #[serde(default)]
    pub collapsed: bool,
}

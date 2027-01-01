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
    Blocked,
    Verifying,
    WaitingReview,
    Reworking,
    Completed,
    Skipped,
    Failed,
    Cancelled,
}

/// 交付件类型：支持 Markdown 文档、代码、结构化数据（JSON/YAML/CSV）与二进制四类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactType {
    Markdown,
    Code,
    Data,
    Binary,
}

/// 跨节点交接引用类型（领域无关：覆盖本地路径、外部链接、交付件键与账本/工单记录）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffReferenceKind {
    Path,
    Url,
    Artifact,
    Record,
}

/// 跨节点交接引用项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffReference {
    pub kind: HandoffReferenceKind,
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 跨节点交接中的关键裁决记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffDecision {
    pub topic: String,
    pub decision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rationale: Option<String>,
}

/// 节点收口时附带的控制面刹车信号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffSignalKind {
    #[default]
    None,
    Replan,
    Escalate,
}

/// 节点收口刹车信号载荷。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HandoffSignal {
    #[serde(default)]
    pub kind: HandoffSignalKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

fn default_handoff_schema() -> String {
    "zeroflow-handoff/v1".to_string()
}

/// 领域无关的跨节点结构化交接包（承载于 `.zf-completion.json/.md` 中，直连注入下游回合输入）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffPacket {
    #[serde(default = "default_handoff_schema")]
    pub schema: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub decisions: Vec<HandoffDecision>,
    #[serde(default)]
    pub references: Vec<HandoffReference>,
    #[serde(default)]
    pub open_items: Vec<String>,
    #[serde(default)]
    pub signal: HandoffSignal,
}

impl Default for HandoffPacket {
    fn default() -> Self {
        Self {
            schema: default_handoff_schema(),
            summary: String::new(),
            decisions: Vec::new(),
            references: Vec::new(),
            open_items: Vec::new(),
            signal: HandoffSignal::default(),
        }
    }
}

impl HandoffPacket {
    /// 以一句话摘要构造基础交接包。
    pub fn from_summary(summary: impl Into<String>) -> Self {
        Self {
            summary: summary.into(),
            ..Self::default()
        }
    }

    /// 优先按 JSON 解析为结构化交接包，否则包装为纯文本 `summary`。
    pub fn parse_or_wrap(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.starts_with('{') {
            if let Ok(mut parsed) = serde_json::from_str::<Self>(trimmed) {
                if parsed.schema.trim().is_empty() {
                    parsed.schema = default_handoff_schema();
                }
                return parsed;
            }
        }
        Self::from_summary(trimmed)
    }

    /// 附加控制面刹车信号（`replan` / `escalate`）。
    pub fn with_signal(mut self, kind: HandoffSignalKind, reason: Option<String>) -> Self {
        self.signal = HandoffSignal { kind, reason };
        self
    }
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
    GraphPatch,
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
        /// 新版 Claude Code 风格问题列表（1-4 题，每题自带“其他”自由输入）
        #[serde(default)]
        questions: Vec<AskQuestionItem>,
        /// 摘要标题（新版自动从首题推导，旧版数据库记录兼容保留）
        #[serde(default, skip_serializing_if = "String::is_empty")]
        title: String,
        /// 补充说明（旧版数据库记录兼容保留）
        #[serde(default, skip_serializing_if = "String::is_empty")]
        prompt: String,
        /// 旧版表单字段（仅向后兼容反序列化历史记录，新写入不再使用）
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fields: Vec<QuestionField>,
    },
    Permission {
        title: String,
        action: String,
        resource: String,
        reason: String,
        /// 是否命中高危红线（如高危命令、越界写入或 `.git/` 变更），用于刷新后保持红线 UI 与禁会话放行
        #[serde(default, skip_serializing_if = "Option::is_none")]
        is_destructive: Option<bool>,
        /// 是否允许「本会话允许」持久化授权（刷新后保持与网关策略一致）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        allow_session_grant: Option<bool>,
        /// 发起该权限请求的原生子代理 ID（刷新后仍可展示来源并打开子代理抽屉）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent_id: Option<String>,
        /// 发起该权限请求的原生子代理可读标题
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subagent_title: Option<String>,
        /// 退出 Plan 模式等审批附带的计划 Markdown 正文
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plan_markdown: Option<String>,
        /// 权限请求来源标识（`"runtime_native"` | `"hook_pre_tool"` | `"mcp"`）
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
    },
    PlanGate {
        title: String,
        summary: String,
        tasks: Vec<PlanGateTaskSummary>,
        #[serde(default)]
        max_concurrency: Option<u32>,
    },
    ArtifactReview {
        title: String,
        artifact_key: String,
        artifact_type: ArtifactType,
        patchset_version: u32,
        compare_from_version: Option<u32>,
    },
    GraphPatch {
        title: String,
        reason: String,
        proposed_by: String,
        patch: GraphPatchTx,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanGateTaskSummary {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub runtime: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub brief: Option<String>,
}

/// 事务型运行期热改图补丁（同时支持 AI 提议审批与人类直接热干预）。
/// 交付件版本血缘引用（记录当前版本派生自哪个上游版本与内容哈希）。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ArtifactLineageRef {
    pub artifact_key: String,
    pub version: u32,
    pub blake3: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphPatchTx {
    #[serde(default)]
    pub scope_node_key: Option<String>,
    #[serde(default)]
    pub reason: String,
    pub ops: Vec<GraphPatchOp>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum GraphPatchOp {
    InsertNode {
        id: String,
        title: String,
        #[serde(default)]
        agent: Option<String>,
        #[serde(default)]
        runtime: Option<String>,
        #[serde(default)]
        model: Option<String>,
        #[serde(default)]
        prompt_brief: Option<String>,
        #[serde(default)]
        depends_on: Vec<String>,
        #[serde(default)]
        insert_before: Option<String>,
    },
    SkipNode {
        node_key: String,
        #[serde(default)]
        reason: Option<String>,
    },
    RerunNode {
        node_key: String,
        #[serde(default)]
        reason: Option<String>,
    },
    AddEdge {
        source_key: String,
        target_key: String,
        #[serde(default)]
        label: Option<String>,
    },
    RemoveEdge {
        source_key: String,
        target_key: String,
    },
    /// 受控修改未执行节点（`Pending` / `Ready` / `Reworking`）的本轮焦点说明。
    UpdateNodeFocus {
        node_key: String,
        #[serde(default)]
        prompt_brief: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphPatchOutcome {
    pub flow_id: String,
    pub scope_node_key: Option<String>,
    pub applied_ops: usize,
    pub affected_nodes: Vec<String>,
}

/// Claude Code 风格的单个候选项（标题 + 说明 + 可选代码/ASCII 预览）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AskOption {
    pub label: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
}

/// Claude Code 风格的结构化问题条目（1-4 个问题、2-4 个选项，前端始终内置“其他”自由输入）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AskQuestionItem {
    /// 短标签（如 "认证方案"、"缓存策略"），用于多题 Tab 指示
    pub header: String,
    /// 清晰完整的问句
    pub question: String,
    /// 候选选项（推荐项置顶并带 `（推荐）`）；为空时直接渲染自由文本输入
    #[serde(default)]
    pub options: Vec<AskOption>,
    /// 是否允许多选（默认 false 单选）
    #[serde(default, alias = "multiSelect")]
    pub multi_select: bool,
}

impl ApprovalPayload {
    /// 以 Claude Code 风格构造极简结构化提问载荷。
    pub fn ask(questions: Vec<AskQuestionItem>) -> Self {
        let title = questions
            .first()
            .map(|q| {
                let h = q.header.trim();
                if !h.is_empty() {
                    h.to_string()
                } else {
                    q.question.chars().take(24).collect()
                }
            })
            .unwrap_or_else(|| "人工确认".to_string());
        Self::Question {
            questions,
            title,
            prompt: String::new(),
            fields: Vec::new(),
        }
    }

    /// 统一提取可读标题（兼容新版 `questions` 与历史旧版 `title`）。
    pub fn display_title(&self) -> String {
        match self {
            ApprovalPayload::Question {
                questions, title, ..
            } => {
                if !title.trim().is_empty() {
                    title.clone()
                } else if let Some(first) = questions.first() {
                    if !first.header.trim().is_empty() {
                        first.header.clone()
                    } else {
                        first.question.chars().take(28).collect()
                    }
                } else {
                    "人工提问".to_string()
                }
            }
            ApprovalPayload::Permission { title, .. }
            | ApprovalPayload::PlanGate { title, .. }
            | ApprovalPayload::ArtifactReview { title, .. }
            | ApprovalPayload::GraphPatch { title, .. } => title.clone(),
        }
    }

    /// 统一返回 Claude Code 风格的问题列表（若为历史旧版 `fields` 记录则自动无损转换）。
    pub fn question_items(&self) -> Vec<AskQuestionItem> {
        let ApprovalPayload::Question {
            questions,
            title,
            prompt,
            fields,
        } = self
        else {
            return Vec::new();
        };
        if !questions.is_empty() {
            return questions.clone();
        }
        if fields.is_empty() {
            let q = if !prompt.trim().is_empty() {
                prompt.clone()
            } else {
                title.clone()
            };
            return vec![AskQuestionItem {
                header: if !title.trim().is_empty() {
                    title.clone()
                } else {
                    "确认".into()
                },
                question: q,
                options: Vec::new(),
                multi_select: false,
            }];
        }
        fields
            .iter()
            .map(|f| {
                let options = match f.field_type {
                    QuestionFieldType::Confirm => vec![
                        AskOption {
                            label: "是 / 确认".into(),
                            description: String::new(),
                            preview: None,
                        },
                        AskOption {
                            label: "否 / 取消".into(),
                            description: String::new(),
                            preview: None,
                        },
                    ],
                    QuestionFieldType::SingleSelect | QuestionFieldType::MultiSelect => f
                        .options
                        .iter()
                        .map(|o| AskOption {
                            label: o.clone(),
                            description: String::new(),
                            preview: None,
                        })
                        .collect(),
                    QuestionFieldType::Text => Vec::new(),
                };
                AskQuestionItem {
                    header: f.key.clone(),
                    question: f.label.clone(),
                    options,
                    multi_select: f.field_type == QuestionFieldType::MultiSelect,
                }
            })
            .collect()
    }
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
        /// 可选的单题补充备注（键名同 answers，如选中预设选项后附加约束说明）
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        notes: std::collections::BTreeMap<String, String>,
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
        /// 批准交付件评审时是否一并核销该交付件下所有未关闭的 Blocker 批注线程
        #[serde(default)]
        resolve_open_blockers: bool,
    },
    /// 交互式幽灵裂化台：用户调整子 DAG 任务、依赖、单任务模型或并发度后批准并点燃子图。
    ApprovePlan {
        #[serde(default)]
        summary: Option<String>,
        tasks: Vec<PlanGateTaskSummary>,
        #[serde(default)]
        max_concurrency: Option<u32>,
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

// ============================================================================
// v4.0 M3: 外部异步通知通道、工程度量指标、Worktree 生命周期与 Watchdog 健康态
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationChannelKind {
    ImChannel,
    Webhook,
    Feishu,
    Dingtalk,
    Slack,
    Wecom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationChannelRecord {
    pub id: String,
    pub name: String,
    pub kind: NotificationChannelKind,
    /// 绑定的全局 IM 通道账号 ID（允许复用已被 Bot 绑定的 IM 账号，直发不经过 AI）。
    #[serde(default)]
    pub channel_account_id: String,
    /// 推送目标 ID（如飞书群聊 `oc_...` 或私聊用户 `ou_...`）。
    #[serde(default)]
    pub target_id: String,
    /// 可选目标展示名称（如群名称/联系人名称）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
    /// 兼容旧版 Webhook 字段（新规则留空）。
    #[serde(default)]
    pub webhook_url: String,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default = "default_channel_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub events: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

fn default_channel_enabled() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeMetricRecord {
    pub id: i64,
    pub flow_id: String,
    pub node_key: String,
    pub attempt: u32,
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub status: String,
    pub duration_ms: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// 当前 Token 用量是否为运行时未上报真实 usage 时的文本长度粗略估算值
    #[serde(default)]
    pub tokens_estimated: bool,
    pub estimated_cost_usd: f64,
    pub retry_count: u32,
    pub fallback_used: bool,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeMetricBucket {
    pub runtime_id: String,
    pub model_id: String,
    pub runs: usize,
    pub failures: usize,
    pub total_duration_ms: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeMetricBucket {
    pub node_key: String,
    pub runs: usize,
    pub failures: usize,
    pub avg_duration_ms: u64,
    pub total_retries: u32,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowMetricsSummary {
    pub scope_flow_id: Option<String>,
    pub total_runs: usize,
    pub completed_runs: usize,
    pub failed_runs: usize,
    pub first_pass_rate: f64,
    pub total_duration_ms: u64,
    pub avg_node_duration_ms: u64,
    pub total_retries: u32,
    pub total_fallbacks: usize,
    pub total_reworks: u32,
    pub total_input_tokens: u64,
    pub total_output_tokens: u64,
    pub total_estimated_cost_usd: f64,
    pub by_runtime: Vec<RuntimeMetricBucket>,
    pub by_node: Vec<NodeMetricBucket>,
    pub recent: Vec<NodeMetricRecord>,
}

/// Worktree 生命周期状态（用于会话绑定与总池展示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeState {
    Ready,
    Preparing,
    SetupFailed,
    Missing,
    Removed,
}

impl WorktreeState {
    /// 返回与 `serde(rename_all = "snake_case")` 一致的规范字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Preparing => "preparing",
            Self::SetupFailed => "setup_failed",
            Self::Missing => "missing",
            Self::Removed => "removed",
        }
    }

    /// 宽松解析数据库或外部传入的状态字符串。
    pub fn parse_lossy(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ready" => Some(Self::Ready),
            "preparing" => Some(Self::Preparing),
            "setup_failed" => Some(Self::SetupFailed),
            "missing" => Some(Self::Missing),
            "removed" => Some(Self::Removed),
            _ => None,
        }
    }
}

/// 删除 Worktree 时对本地分支的处理策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeBranchAction {
    Keep,
    DeleteIfMerged,
    ForceDelete,
}

/// 外部误删 Worktree 后的会话恢复模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeRecreateMode {
    Recreate,
    FallbackMain,
}

/// 新建会话时的 Worktree 启动方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionWorktreeLaunchMode {
    #[default]
    Main,
    New,
    Existing,
}

/// 异步 Setup 初始化脚本的执行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeSetupStatus {
    #[default]
    Idle,
    Preparing,
    Ready,
    SetupFailed,
}

/// 新建会话时附带的 Worktree 选择参数。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorktreeLaunchOption {
    #[serde(default)]
    pub mode: SessionWorktreeLaunchMode,
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub existing_path: Option<String>,
    #[serde(default)]
    pub hint_text: Option<String>,
}

fn default_worktree_branch_template() -> String {
    "zf/{slug}".to_string()
}

fn default_worktree_setup_timeout_secs() -> u64 {
    300
}

/// 项目级 Worktree 配置（持久化于 `workspaces.worktree_config_json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceWorktreeConfig {
    #[serde(default)]
    pub default_base_branch: Option<String>,
    #[serde(default = "default_worktree_branch_template")]
    pub branch_template: String,
    #[serde(default)]
    pub shared_directories: Vec<String>,
    #[serde(default)]
    pub copy_paths: Vec<String>,
    #[serde(default)]
    pub setup_command: Option<String>,
    #[serde(default = "default_worktree_setup_timeout_secs")]
    pub setup_timeout_secs: u64,
}

impl Default for WorkspaceWorktreeConfig {
    fn default() -> Self {
        Self {
            default_base_branch: None,
            branch_template: default_worktree_branch_template(),
            shared_directories: Vec::new(),
            copy_paths: Vec::new(),
            setup_command: None,
            setup_timeout_secs: default_worktree_setup_timeout_secs(),
        }
    }
}

fn default_show_external_worktrees() -> bool {
    true
}

/// 全局 Worktree 设置（持久化于 `app_settings` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeGlobalSettings {
    #[serde(default)]
    pub root_dir: Option<String>,
    #[serde(default)]
    pub effective_root_dir: String,
    #[serde(default = "default_show_external_worktrees")]
    pub show_external_worktrees: bool,
}

impl Default for WorktreeGlobalSettings {
    fn default() -> Self {
        Self {
            root_dir: None,
            effective_root_dir: String::new(),
            show_external_worktrees: default_show_external_worktrees(),
        }
    }
}

/// 单条 Git 分支摘要（本地或远端）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBranchInfo {
    pub name: String,
    #[serde(default)]
    pub is_remote: bool,
    #[serde(default)]
    pub is_current: bool,
    #[serde(default)]
    pub checked_out_in_worktree: Option<String>,
    #[serde(default)]
    pub oid: String,
}

/// 项目的分支与默认基线探测快照。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceBranchSnapshot {
    pub is_git_repo: bool,
    #[serde(default)]
    pub current_branch: Option<String>,
    #[serde(default)]
    pub head_oid: String,
    #[serde(default)]
    pub is_detached: bool,
    #[serde(default)]
    pub default_base: String,
    #[serde(default)]
    pub local_branches: Vec<WorktreeBranchInfo>,
    #[serde(default)]
    pub remote_branches: Vec<WorktreeBranchInfo>,
}

/// 绑定在指定 Worktree 上的会话摘要。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBoundSession {
    pub flow_id: String,
    pub workspace_id: String,
    pub title: String,
    pub status: String,
    #[serde(default)]
    pub is_running: bool,
    #[serde(default)]
    pub is_plain_chat: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub workspace_id: String,
    pub path: String,
    pub branch: String,
    pub head_oid: String,
    pub is_main: bool,
    pub is_zeroflow: bool,
    pub flow_id: Option<String>,
    pub task_key: Option<String>,
    pub dirty_files_count: usize,
    pub dirty_preview: Vec<String>,
    pub ahead_commits: u32,
    pub has_conflict: bool,
    #[serde(default)]
    pub workspace_name: String,
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub unpushed_commits: u32,
    #[serde(default)]
    pub merged_into_base: bool,
    #[serde(default)]
    pub bound_sessions: Vec<WorktreeBoundSession>,
    #[serde(default)]
    pub setup_state: Option<WorktreeState>,
}

/// 创建 Worktree 的请求规格。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCreateSpec {
    #[serde(default)]
    pub base_ref: Option<String>,
    #[serde(default)]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub hint_text: Option<String>,
    #[serde(default)]
    pub run_setup: Option<bool>,
}

/// 创建 Worktree 的返回结果（含拷贝文件、共享目录、警告及是否启动异步 Setup）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeCreateResult {
    pub worktree: WorktreeInfo,
    #[serde(default)]
    pub copied_files: Vec<String>,
    #[serde(default)]
    pub shared_dirs: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub setup_started: bool,
}

/// 单个 Worktree 的后台 Setup 执行状态与尾部日志快照。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeSetupState {
    pub worktree_path: String,
    #[serde(default)]
    pub state: WorktreeSetupStatus,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub log_tail: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    #[serde(default)]
    pub finished_at_ms: Option<i64>,
}

/// 删除前 Worktree 体检报告（含未提交改动、领先/未推送提交、合并态、绑定会话与活跃终端）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeInspection {
    pub workspace_id: String,
    pub path: String,
    pub branch: String,
    #[serde(default)]
    pub base_branch: String,
    #[serde(default)]
    pub head_oid: String,
    pub exists: bool,
    pub branch_exists: bool,
    pub is_main: bool,
    pub is_zeroflow: bool,
    #[serde(default)]
    pub uncommitted_count: usize,
    #[serde(default)]
    pub uncommitted_preview: Vec<String>,
    #[serde(default)]
    pub ahead_commits: u32,
    #[serde(default)]
    pub unpushed_commits: u32,
    #[serde(default)]
    pub merged_into_base: bool,
    #[serde(default)]
    pub has_conflict: bool,
    #[serde(default)]
    pub bound_sessions: Vec<WorktreeBoundSession>,
    #[serde(default)]
    pub open_terminals_count: usize,
    #[serde(default)]
    pub at_stake: bool,
}

/// 单次安全删除 Worktree 的执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeRemoveResult {
    pub removed_dir: bool,
    pub deleted_branch: bool,
    pub branch_preserved: bool,
    #[serde(default)]
    pub closed_terminals: usize,
    #[serde(default)]
    pub saved_ref: Option<String>,
    #[serde(default)]
    pub recover_command: Option<String>,
    pub message: String,
}

/// 批量安全删除 Worktree 的单项输入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchWorktreeRemoveItem {
    pub workspace_id: String,
    pub worktree_path: String,
    pub branch_action: WorktreeBranchAction,
    #[serde(default)]
    pub force_remove_dir: bool,
}

/// 批量删除中的失败项明细。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchWorktreeRemoveFailure {
    pub workspace_id: String,
    pub worktree_path: String,
    pub error: String,
}

/// 批量删除中被保护保留的分支明细。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreservedBranchItem {
    pub workspace_id: String,
    pub branch: String,
    pub worktree_path: String,
}

/// 强删未合并分支前写入的保护引用与恢复命令明细。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedBranchRefItem {
    pub branch: String,
    pub saved_ref: String,
    pub recover_command: String,
}

/// 批量安全删除 Worktree 的汇总结果。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchWorktreeRemoveResult {
    pub succeeded: usize,
    #[serde(default)]
    pub failed: Vec<BatchWorktreeRemoveFailure>,
    #[serde(default)]
    pub preserved_branches: Vec<PreservedBranchItem>,
    #[serde(default)]
    pub saved_refs: Vec<SavedBranchRefItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorktreeMergeOutcome {
    pub merged: bool,
    pub target_branch: String,
    pub source_branch: String,
    pub conflict_files: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogHealthItem {
    pub workspace_id: String,
    pub workspace_name: String,
    pub flow_id: String,
    pub workflow_name: String,
    pub node_key: String,
    pub node_title: String,
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub status: String,
    pub elapsed_secs: u64,
    pub attempts: u32,
    pub rework_count: u32,
    pub autonomy_profile: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub status_code: Option<u16>,
    pub message: String,
}

// ============================================================================
// v4.0 M4: 时光机节点级分叉、Run-to-Playbook、.zfw 多文件包编辑与 AI 编排副驾
// ============================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TimeTravelForkRequest {
    pub source_flow_id: String,
    pub from_node_key: String,
    #[serde(default)]
    pub new_flow_id: Option<String>,
    #[serde(default)]
    pub override_agent: Option<String>,
    #[serde(default)]
    pub override_runtime: Option<String>,
    #[serde(default)]
    pub override_model: Option<String>,
    #[serde(default)]
    pub override_prompt_brief: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageFileEntry {
    pub rel_path: String,
    pub category: String,
    pub size_bytes: u64,
    pub editable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageFileContent {
    pub id: String,
    pub version: String,
    pub rel_path: String,
    pub content: String,
    pub readonly: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookExportRequest {
    pub new_id: String,
    pub new_name: String,
    pub new_version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default = "default_true_m4")]
    pub include_runtime_patches: bool,
    #[serde(default)]
    pub publish_to_market: bool,
}

fn default_true_m4() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookExportResult {
    pub workflow_yaml: String,
    pub node_count: usize,
    pub edge_count: usize,
    pub published_id: Option<String>,
    pub published_version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotRequest {
    pub instruction: String,
    #[serde(default)]
    pub current_yaml: Option<String>,
    #[serde(default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prefer_llm: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StudioCopilotResult {
    pub proposed_yaml: String,
    pub summary: String,
    pub engine_used: String,
    #[serde(default)]
    pub changes: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
}

// ============================================================================
// v6.0: 上下文工程账本、跨会话检查点、全过程开发轨迹与 RSI 自进化契约
// ============================================================================

/// 工作流结构化账本条目类别（支撑跨会话恢复与裁决可追溯）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LedgerEntryKind {
    /// 自主裁决（替代无谓卡住等待人类）
    Ruling,
    /// 阶段性里程碑完成
    Milestone,
    /// 延后处理的次要发现（留待终审统一分诊）
    DeferredMinor,
    /// 当前阻塞点
    Blocker,
    /// 经验教训或避坑记录
    Lesson,
    /// 跨会话交接摘要
    Handoff,
    /// 上下文窗口压力事件
    ContextPressure,
    /// 连续返工升级/架构反思事件
    Escalation,
}

impl LedgerEntryKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Ruling => "ruling",
            Self::Milestone => "milestone",
            Self::DeferredMinor => "deferred_minor",
            Self::Blocker => "blocker",
            Self::Lesson => "lesson",
            Self::Handoff => "handoff",
            Self::ContextPressure => "context_pressure",
            Self::Escalation => "escalation",
        }
    }

    pub fn parse_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "ruling" => Self::Ruling,
            "milestone" => Self::Milestone,
            "deferred_minor" | "minor" => Self::DeferredMinor,
            "blocker" => Self::Blocker,
            "lesson" => Self::Lesson,
            "handoff" => Self::Handoff,
            "context_pressure" | "pressure" => Self::ContextPressure,
            "escalation" => Self::Escalation,
            _ => Self::Milestone,
        }
    }
}

/// 单条工作流结构化账本记录（物化至 `LEDGER.md`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowLedgerEntry {
    pub id: i64,
    pub flow_id: String,
    #[serde(default)]
    pub node_key: Option<String>,
    #[serde(default = "default_attempt_one")]
    pub attempt: u32,
    pub kind: LedgerEntryKind,
    pub actor: String,
    pub summary: String,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub evidence_ref: Option<String>,
    pub created_at: String,
}

fn default_attempt_one() -> u32 {
    1
}

/// 跨会话恢复推荐下一步动作（单一确定性路由引擎产出）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct NextRecommendedAction {
    /// 当前局面标识（如 `waiting_approval` / `interrupted` / `reworking` / `ready` / `ready_to_archive` / `archived`）
    pub situation: String,
    /// 面向人话的动作说明
    pub action: String,
    /// 推荐执行的精确 `zf` CLI 命令
    pub command: String,
    /// 做出该推荐的依据
    pub reason: String,
    #[serde(default)]
    pub target_node: Option<String>,
}

/// 跨会话无损恢复检查点记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextCheckpointRecord {
    pub checkpoint_id: String,
    pub flow_id: String,
    #[serde(default)]
    pub node_key: Option<String>,
    pub trigger: String,
    pub summary: String,
    pub next_action: NextRecommendedAction,
    pub snapshot_json: serde_json::Value,
    pub handoff_md: String,
    pub created_at: String,
}

/// 全过程开发追踪 Span（用于完整回放与 RSI 证据溯源）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DevTraceSpan {
    pub span_id: String,
    pub flow_id: String,
    #[serde(default)]
    pub node_key: Option<String>,
    #[serde(default)]
    pub agent_run_id: Option<String>,
    #[serde(default = "default_attempt_one")]
    pub attempt: u32,
    /// `agent_turn` | `tool_call` | `hook_decision` | `approval` | `rework` | `checkpoint` | `system`
    pub span_kind: String,
    pub name: String,
    /// `ok` | `error` | `blocked` | `interrupted` | `warning`
    pub status: String,
    #[serde(default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub prompt_hash: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub estimated_cost_usd: f64,
    #[serde(default)]
    pub input_summary: Option<String>,
    #[serde(default)]
    pub output_summary: Option<String>,
    #[serde(default)]
    pub error_message: Option<String>,
    #[serde(default)]
    pub evidence_json: serde_json::Value,
    pub started_at: String,
    pub ended_at: String,
    /// 装配该回合所用的提示词模板短哈希（BLAKE3 前 12 位）。
    #[serde(default)]
    pub template_version: Option<String>,
    /// 该回合生效的演化覆写/Playbook 规则 ID 列表。
    #[serde(default)]
    pub active_lesson_ids: Vec<String>,
    /// 内容寻址黑匣子：System Prompt Blob 哈希。
    #[serde(default)]
    pub prompt_blob_hash: Option<String>,
    /// 内容寻址黑匣子：User Turn Prompt Blob 哈希。
    #[serde(default)]
    pub user_prompt_blob_hash: Option<String>,
    /// 归一化错误指纹。
    #[serde(default)]
    pub error_fingerprint: Option<String>,
}

/// RSI 自我改进提案记录（必须携带真实证据引用并通过 Critic/Pruner 与静态验证门禁）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RsiProposalRecord {
    pub proposal_id: String,
    pub flow_id: String,
    pub workspace_id: String,
    /// 7 维度之一：`skill_adherence` | `plan_adherence` | `repeated_work` | `stumbles_and_hooks` | `quality_and_verification` | `context_efficiency` | `cost_and_latency`
    pub dimension: String,
    /// 改进靶点：`prompt` | `skill` | `workflow_dsl` | `hook_rule` | `memory_playbook` | `tool_cli`
    pub patch_target: String,
    pub target_ref: String,
    /// 根因归属：`context_pollution` | `under_specified_prompt` | `tool_schema_mismatch` | `missing_guardrail` | `loop_bound_issue` | `model_limitation`
    pub root_cause: String,
    pub title: String,
    pub diagnosis: String,
    pub proposed_patch: String,
    pub expected_gain: String,
    #[serde(default)]
    pub regression_risk: String,
    #[serde(default)]
    pub evidence_citations: Vec<String>,
    /// `pending` | `pass` | `pruned_ungrounded` | `pruned_bloat` | `pruned_overfit` | `pruned_duplicate`
    pub critic_verdict: String,
    #[serde(default)]
    pub critic_notes: Option<String>,
    /// `pending` | `verified` | `failed`
    pub eval_status: String,
    /// `proposed` | `verified` | `approved` | `rejected` | `applied` | `rolled_back`
    pub status: String,
    #[serde(default)]
    pub parent_proposal_id: Option<String>,
    #[serde(default)]
    pub rollback_snapshot: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

/// ACE Curator 增量沉淀的实战经验条目（持久化于 `$ZEROFLOW_HOME/rsi/playbook.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookLesson {
    pub lesson_id: String,
    pub proposal_id: String,
    #[serde(default)]
    pub scope_tags: Vec<String>,
    pub rule_title: String,
    pub rule_body: String,
    #[serde(default)]
    pub evidence_citations: Vec<String>,
    #[serde(default)]
    pub hit_count: u64,
    #[serde(default = "default_true_m4")]
    pub active: bool,
    pub created_at: String,
}

/// 统一问题与 AI 犯错分类学（v7.0 Phase 4）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentCategory {
    /// 物理能力锁/安全护栏拦截。
    HarnessViolation,
    /// 协议违背、未验证变更或门禁失败。
    #[default]
    ProtocolMistake,
    /// 重复错误循环、无进展打转或上下文重置。
    LoopPathology,
    /// 人类 Gerrit Blocker 批注、纠偏或中途插话（最高价值负样本）。
    HumanCorrection,
    /// 运行时、网络、合并冲突或模板加载故障。
    EnvOrRuntime,
}

impl IncidentCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HarnessViolation => "harness_violation",
            Self::ProtocolMistake => "protocol_mistake",
            Self::LoopPathology => "loop_pathology",
            Self::HumanCorrection => "human_correction",
            Self::EnvOrRuntime => "env_or_runtime",
        }
    }

    pub fn parse_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "harness_violation" => Self::HarnessViolation,
            "protocol_mistake" => Self::ProtocolMistake,
            "loop_pathology" => Self::LoopPathology,
            "human_correction" => Self::HumanCorrection,
            "env_or_runtime" => Self::EnvOrRuntime,
            _ => Self::ProtocolMistake,
        }
    }
}

/// Incident 严重等级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IncidentSeverity {
    Low,
    #[default]
    Medium,
    High,
    Critical,
}

impl IncidentSeverity {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    pub fn parse_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" => Self::Low,
            "medium" => Self::Medium,
            "high" => Self::High,
            "critical" => Self::Critical,
            _ => Self::Medium,
        }
    }
}

/// 统一错因与问题账本记录（落库 `incidents` 表并镜像 `.zf-audit/incidents.jsonl`）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IncidentRecord {
    pub incident_id: String,
    pub flow_id: String,
    pub workspace_id: String,
    pub workflow_id: String,
    #[serde(default)]
    pub node_key: Option<String>,
    #[serde(default)]
    pub span_id: Option<String>,
    #[serde(default)]
    pub artifact_key: Option<String>,
    #[serde(default)]
    pub artifact_version: Option<u32>,
    pub category: IncidentCategory,
    pub code: String,
    pub severity: IncidentSeverity,
    pub summary: String,
    #[serde(default)]
    pub evidence_json: serde_json::Value,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub template_version: Option<String>,
    #[serde(default)]
    pub overlay_ids: Vec<String>,
    pub created_at: String,
}

/// 故障或交付件导出的回归评估用例（落库 `eval_cases` 表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalCaseRecord {
    pub case_id: String,
    #[serde(default)]
    pub source_incident_id: Option<String>,
    #[serde(default)]
    pub source_artifact_key: Option<String>,
    pub workflow_id: String,
    pub node_id: String,
    pub title: String,
    pub input_blob_hash: String,
    #[serde(default)]
    pub expected_blob_hash: Option<String>,
    #[serde(default)]
    pub assertions: serde_json::Value,
    #[serde(default = "default_true_m4")]
    pub active: bool,
    pub created_at: String,
}

/// 演化覆写生命周期状态（预留 `shadow` / `canary` 以支持未来渐进自治 RSI）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlayStatus {
    Shadow,
    Canary,
    #[default]
    Active,
    Ineffective,
    RolledBack,
}

impl OverlayStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Shadow => "shadow",
            Self::Canary => "canary",
            Self::Active => "active",
            Self::Ineffective => "ineffective",
            Self::RolledBack => "rolled_back",
        }
    }

    pub fn parse_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "shadow" => Self::Shadow,
            "canary" => Self::Canary,
            "active" => Self::Active,
            "ineffective" => Self::Ineffective,
            "rolled_back" => Self::RolledBack,
            _ => Self::Active,
        }
    }
}

/// 面向未来渐进自治 RSI 的灰度策略契约。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CanaryPolicy {
    pub traffic_ratio: f64,
    pub min_samples: u32,
}

/// 面向未来渐进自治 RSI 的自动回滚触发契约。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutoRollbackTrigger {
    pub max_incident_rate_delta: f64,
    pub min_first_pass_rate: f64,
}

/// 全靶点真生效演化覆写记录（落库 `evolution_overlays` 表）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvolutionOverlayRecord {
    pub overlay_id: String,
    pub proposal_id: String,
    pub target_kind: String,
    pub target_ref: String,
    pub version: u32,
    pub content_blob_hash: String,
    #[serde(default)]
    pub prev_blob_hash: Option<String>,
    pub status: OverlayStatus,
    #[serde(default)]
    pub injected_count: u64,
    #[serde(default)]
    pub target_metric_before: Option<String>,
    #[serde(default)]
    pub target_metric_after: Option<String>,
    #[serde(default)]
    pub activated_at: Option<String>,
    pub updated_at: String,
}

#[cfg(test)]
mod worktree_contract_tests {
    use super::*;

    #[test]
    fn worktree_enums_serialize_in_snake_case() {
        assert_eq!(
            serde_json::to_string(&WorktreeState::SetupFailed).unwrap(),
            "\"setup_failed\""
        );
        assert_eq!(
            serde_json::to_string(&WorktreeBranchAction::DeleteIfMerged).unwrap(),
            "\"delete_if_merged\""
        );
        assert_eq!(
            serde_json::to_string(&WorktreeRecreateMode::FallbackMain).unwrap(),
            "\"fallback_main\""
        );
        assert_eq!(
            serde_json::to_string(&SessionWorktreeLaunchMode::Existing).unwrap(),
            "\"existing\""
        );
        assert_eq!(
            serde_json::to_string(&WorktreeSetupStatus::SetupFailed).unwrap(),
            "\"setup_failed\""
        );
    }

    #[test]
    fn worktree_configs_and_info_deserialize_with_backward_compatible_defaults() {
        let cfg: WorkspaceWorktreeConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(cfg.default_base_branch, None);
        assert_eq!(cfg.branch_template, "zf/{slug}");
        assert!(cfg.shared_directories.is_empty());
        assert!(cfg.copy_paths.is_empty());
        assert_eq!(cfg.setup_command, None);
        assert_eq!(cfg.setup_timeout_secs, 300);

        let global: WorktreeGlobalSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(global.root_dir, None);
        assert_eq!(global.effective_root_dir, "");
        assert!(global.show_external_worktrees);

        let legacy_info_json = r#"{
            "workspace_id": "ws-1",
            "path": "/tmp/repo",
            "branch": "main",
            "head_oid": "abc1234",
            "is_main": true,
            "is_zeroflow": false,
            "flow_id": null,
            "task_key": null,
            "dirty_files_count": 0,
            "dirty_preview": [],
            "ahead_commits": 0,
            "has_conflict": false
        }"#;
        let info: WorktreeInfo = serde_json::from_str(legacy_info_json).unwrap();
        assert_eq!(info.workspace_name, "");
        assert_eq!(info.base_branch, "");
        assert_eq!(info.unpushed_commits, 0);
        assert!(!info.merged_into_base);
        assert!(info.bound_sessions.is_empty());
        assert_eq!(info.setup_state, None);
    }
}

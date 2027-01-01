//! SQLite WAL 存储访问封装与投影查询。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zf_contracts::agent::{AgentHookConfig, ToolsPolicy};
use zf_contracts::dsl::OutputPortSpec;
use zf_contracts::model::{
    ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict, ArtifactLineageRef,
    ArtifactType, ArtifactVersionMeta, CommentSeverity, ContextCheckpointRecord, DevTraceSpan,
    DiffSide, EvalCaseRecord, EvolutionOverlayRecord, FlowEvent, FlowLedgerEntry,
    IncidentCategory, IncidentRecord, IncidentSeverity, InlineComment, InlineCommentThread,
    LedgerEntryKind, NextRecommendedAction, NodeMetricRecord, NotificationChannelKind,
    NotificationChannelRecord, OverlayStatus, RsiProposalRecord, ThreadStatus,
    WorkspaceWorktreeConfig,
};

use crate::render::{
    render_ledger_md, render_readme, render_resume_with_context, render_state_json,
};
use crate::schema::INIT_SQL;

#[derive(Debug, Error)]
pub enum StoreError {
    #[error("SQLite 错误: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("序列化错误: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("记录不存在: {0}")]
    NotFound(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowDocsBundle {
    pub readme_md: String,
    pub resume_md: String,
    pub ledger_md: String,
    pub state_json_pretty: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceRecord {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub default_runtime: String,
    #[serde(default)]
    pub default_model: Option<String>,
    #[serde(default)]
    pub default_reasoning_effort: Option<String>,
    pub max_concurrency: u32,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default = "default_workspace_mcps")]
    pub mcps: Vec<String>,
    #[serde(default)]
    pub hooks: Vec<String>,
    #[serde(default = "default_workspace_cli")]
    pub cli_tools: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// 项目级 Worktree 配置（默认基线、分支模板、共享目录、拷贝路径与 Setup 命令）
    #[serde(default)]
    pub worktree_config: WorkspaceWorktreeConfig,
    pub created_at: String,
}

fn default_workspace_mcps() -> Vec<String> {
    vec![zf_contracts::CORE_UI_MCP_ID.to_string()]
}

fn default_workspace_cli() -> Vec<String> {
    vec!["zf".to_string()]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeConfigRecord {
    pub runtime_id: String,
    pub display_name: String,
    pub adapter_id: String,
    pub enabled: bool,
    pub binary_path: Option<String>,
    pub default_model: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub env: BTreeMap<String, String>,
    pub extra_args: Vec<String>,
    pub last_scanned_at: Option<String>,
    pub cached_scan_json: Option<String>,
    pub updated_at: String,
}

/// 已安装的资产插件持久化记录（`category = "asset"`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssetPluginRecord {
    pub plugin_id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub description: String,
    pub tags: Vec<String>,
    /// `"official"`（内置官方预置）| `"imported"`（用户导入）
    pub origin: String,
    pub enabled: bool,
    pub install_dir: String,
    pub archive_path: Option<String>,
    pub blake3: String,
    pub signed: bool,
    pub manifest_json: String,
    pub installed_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentProfileRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub role_kind: String,
    pub source: String,
    #[serde(default)]
    pub plugin_id: Option<String>,
    #[serde(default)]
    pub readonly: bool,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub skills: Vec<String>,
    pub mcps: Vec<String>,
    pub hooks: Vec<AgentHookConfig>,
    pub cli_tools: Vec<String>,
    pub tools_policy: ToolsPolicy,
    pub env: BTreeMap<String, String>,
    pub system_prompt: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedSkillRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: String,
    #[serde(default)]
    pub plugin_id: Option<String>,
    pub source_path: Option<String>,
    pub content_md: String,
    pub tags: Vec<String>,
    pub enabled: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SharedMcpRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub env: BTreeMap<String, String>,
    pub source: String,
    #[serde(default)]
    pub plugin_id: Option<String>,
    pub enabled: bool,
    pub tags: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FlowRecord {
    pub flow_id: String,
    pub workspace_id: String,
    pub workflow_id: String,
    pub workflow_name: String,
    pub workflow_version: String,
    pub status: String,
    pub workflow_yaml: String,
    pub inputs_json: String,
    /// 会话标题：由系统根据首条用户消息与工作流带入信息总结生成（可选）
    #[serde(default)]
    pub session_title: Option<String>,
    pub orchestrator_session_id: Option<String>,
    pub active_node_key: Option<String>,
    pub total_reworks: u32,
    pub total_human_turns: u32,
    /// 绑定的工作树规范路径；`None` 表示在项目主目录运行
    #[serde(default)]
    pub worktree_path: Option<String>,
    /// 绑定的工作树分支名
    #[serde(default)]
    pub worktree_branch: Option<String>,
    /// 创建工作树时的基准分支或 ref
    #[serde(default)]
    pub worktree_base: Option<String>,
    /// 工作树状态：`ready | preparing | setup_failed | missing | removed`
    #[serde(default)]
    pub worktree_state: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeRecord {
    pub flow_id: String,
    pub node_key: String,
    pub parent_node_key: Option<String>,
    pub node_id: String,
    pub title: String,
    pub dir_rel_path: String,
    pub kind: String,
    pub is_dynamic: bool,
    pub mode: String,
    pub status: String,
    pub depends_on: Vec<String>,
    pub outputs: Vec<OutputPortSpec>,
    pub active_output: Option<String>,
    pub agent_id: Option<String>,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub resume_session_id: Option<String>,
    pub last_summary: Option<String>,
    /// 动态裂化子任务的任务规格快照（`{"id","title","inputs"}`），用于渲染子节点 `{{task.*}}` 模板
    pub task_inputs_json: Option<String>,
    pub attempts: u32,
    pub rework_count: u32,
    /// 人工评审打回（request_changes）触发的返工次数，与 error 边自动返工预算隔离计数
    #[serde(default)]
    pub review_rework_count: u32,
    pub human_turns: u32,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeRecord {
    pub flow_id: String,
    pub edge_id: String,
    pub scope_node_key: Option<String>,
    pub source_key: String,
    pub source_output: String,
    pub target_key: String,
    pub label: Option<String>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtifactVersionRecord {
    pub flow_id: String,
    pub artifact_key: String,
    pub version: u32,
    pub node_key: String,
    pub name: String,
    pub artifact_type: ArtifactType,
    pub relative_path: String,
    pub blake3: String,
    pub size_bytes: u64,
    pub mime: String,
    pub git_checkpoint_ref: Option<String>,
    pub changed_files: Vec<String>,
    pub registered_by: String,
    pub metadata: BTreeMap<String, serde_json::Value>,
    pub created_at: String,
    /// 产出该版本的追踪 Span ID（可选）。
    #[serde(default)]
    pub produced_by_span_id: Option<String>,
    /// 本版本派生自哪些上游交付件版本与哈希。
    #[serde(default)]
    pub derived_from: Vec<ArtifactLineageRef>,
    /// 装配该回合时使用的提示词模板短哈希。
    #[serde(default)]
    pub template_version: Option<String>,
    /// 产出该版本的模型 ID。
    #[serde(default)]
    pub model_id: Option<String>,
    /// 当时生效的演化覆写/Playbook 规则 ID 列表。
    #[serde(default)]
    pub active_lesson_ids: Vec<String>,
    /// 当依赖的上游交付件改版时置为 `true`，供局部重跑。
    #[serde(default)]
    pub stale: bool,
}

impl From<&ArtifactVersionRecord> for ArtifactVersionMeta {
    fn from(r: &ArtifactVersionRecord) -> Self {
        Self {
            artifact_key: r.artifact_key.clone(),
            version: r.version,
            artifact_type: r.artifact_type,
            relative_path: r.relative_path.clone(),
            blake3: r.blake3.clone(),
            size_bytes: r.size_bytes,
            mime: r.mime.clone(),
            git_checkpoint_ref: r.git_checkpoint_ref.clone(),
            changed_files: r.changed_files.clone(),
            registered_by: r.registered_by.clone(),
            created_at: DateTime::parse_from_rfc3339(&r.created_at)
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now()),
            metadata: r.metadata.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub approval_id: String,
    pub flow_id: String,
    pub node_key: String,
    pub kind: ApprovalKind,
    pub status: ApprovalStatus,
    pub payload: ApprovalPayload,
    pub verdict: Option<ApprovalVerdict>,
    pub resume_session_id: Option<String>,
    pub created_at: String,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeReportRecord {
    pub flow_id: String,
    pub node_key: String,
    pub parent_orchestrator: String,
    pub output: String,
    pub summary: String,
    pub artifacts: Vec<String>,
    pub metadata: serde_json::Value,
    pub reported_at: String,
}

/// 节点任务阻断标记（`zf node block` 主动上报或人工打断自动标记），用于向上级编排 Agent 明确阻断原因。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeBlockRecord {
    pub flow_id: String,
    pub node_key: String,
    pub parent_orchestrator: String,
    pub reason: String,
    /// 阻断来源：`agent`（节点通过 `zf node block` 主动上报）或 `human`（人工打断自动标记）
    pub source: String,
    pub metadata: serde_json::Value,
    pub blocked_at: String,
}

/// 每次被启动/派发的 Agent 会话记录（包含由谁派发、ZeroFlow 运行 ID、底层 Runtime 会话 ID，用于追踪与恢复）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSessionRecord {
    pub run_id: String,
    pub flow_id: String,
    pub node_key: String,
    pub role: String,
    pub title: String,
    pub agent_id: Option<String>,
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub dispatched_by_run_id: Option<String>,
    pub dispatched_by_node_key: Option<String>,
    pub dispatched_by_session_id: Option<String>,
    pub vendor_session_id: Option<String>,
    pub status: String,
    pub brief: String,
    pub last_summary: Option<String>,
    pub parent_notified: bool,
    pub attempt: u32,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
}

/// Agent 间消息传递与自动完成通知审计记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentMessageRecord {
    pub message_id: String,
    pub flow_id: String,
    pub from_run_id: Option<String>,
    pub from_node_key: String,
    pub to_run_id: String,
    pub to_node_key: String,
    pub to_vendor_session_id: Option<String>,
    pub kind: String,
    pub output: Option<String>,
    pub content: String,
    pub metadata: serde_json::Value,
    pub delivery_status: String,
    pub created_at: String,
    pub delivered_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrchestratorNoteRecord {
    pub id: i64,
    pub flow_id: String,
    pub note: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptItemRecord {
    pub id: i64,
    pub flow_id: String,
    pub channel: String,
    pub node_key: Option<String>,
    pub attempt: u32,
    pub role: String,
    pub runtime_id: Option<String>,
    pub model_id: Option<String>,
    pub content: String,
    pub metadata_json: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct NewTranscriptItem<'a> {
    pub flow_id: &'a str,
    pub channel: &'a str,
    pub node_key: Option<&'a str>,
    pub attempt: u32,
    pub role: &'a str,
    pub runtime_id: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub content: &'a str,
    pub metadata: serde_json::Value,
}

/// 单个运行时在同一会话作用域内绑定的厂商原生会话句柄。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeHandleEntry {
    pub vendor_session_id: String,
    pub synced_transcript_id: i64,
    pub model_id: Option<String>,
    pub bound_at: String,
    /// 最近一次该原生会话上报的输入 Token 数，用于 Delta 70% 窗口门槛判定。
    #[serde(default)]
    pub last_input_tokens: Option<u64>,
    /// 运行时账号/端点指纹，防换号后串用旧原生会话。
    #[serde(default)]
    pub account_fingerprint: Option<String>,
    /// 作用域对应的 Agent 角色 ID，防角色人格变更后误走 Delta Resume。
    #[serde(default)]
    pub agent_id: Option<String>,
}

/// 触发跨运行时上下文交接的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffReason {
    ManualSwitch,
    NodeConfigChanged,
    FallbackRetry,
    NativeResumeFailed,
    LegacySessionMigrated,
}

impl HandoffReason {
    /// 返回与 `serde(rename_all = "snake_case")` 一致的规范字符串标识。
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::ManualSwitch => "manual_switch",
            Self::NodeConfigChanged => "node_config_changed",
            Self::FallbackRetry => "fallback_retry",
            Self::NativeResumeFailed => "native_resume_failed",
            Self::LegacySessionMigrated => "legacy_session_migrated",
        }
    }
}

/// 待消费的跨运行时切换意图记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingRuntimeHandoff {
    pub from_runtime: String,
    pub from_model: Option<String>,
    pub to_runtime: String,
    pub to_model: Option<String>,
    pub reason: HandoffReason,
    pub switched_at: String,
    pub divider_written: bool,
}

/// 同一 Flow 与作用域（如 `_orchestrator`、节点 key、`studio`）下的运行时会话绑定记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRuntimeBindingRecord {
    pub flow_id: String,
    pub scope_key: String,
    pub active_runtime_id: Option<String>,
    pub active_model_id: Option<String>,
    pub context_epoch: u64,
    pub handles: BTreeMap<String, RuntimeHandleEntry>,
    pub pending_handoff: Option<PendingRuntimeHandoff>,
    pub updated_at: String,
}

#[derive(Clone)]
pub struct Store {
    pub(crate) conn: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(INIT_SQL)?;
        ensure_workspace_columns(&conn)?;
        ensure_node_columns(&conn)?;
        ensure_node_metric_columns(&conn)?;
        ensure_notification_channel_columns(&conn)?;
        ensure_flow_columns(&conn)?;
        ensure_artifact_version_columns(&conn)?;
        ensure_bot_columns(&conn)?;
        ensure_room_columns(&conn)?;
        ensure_dev_trace_span_columns(&conn)?;
        ensure_asset_plugin_columns(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn open_in_memory() -> Result<Self, StoreError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(INIT_SQL)?;
        ensure_workspace_columns(&conn)?;
        ensure_node_columns(&conn)?;
        ensure_node_metric_columns(&conn)?;
        ensure_notification_channel_columns(&conn)?;
        ensure_flow_columns(&conn)?;
        ensure_artifact_version_columns(&conn)?;
        ensure_bot_columns(&conn)?;
        ensure_room_columns(&conn)?;
        ensure_dev_trace_span_columns(&conn)?;
        ensure_asset_plugin_columns(&conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn upsert_workspace(&self, ws: &WorkspaceRecord) -> Result<(), StoreError> {
        let skills_json = serde_json::to_string(&ws.skills)?;
        let mcps_json = serde_json::to_string(&ws.mcps)?;
        let hooks_json = serde_json::to_string(&ws.hooks)?;
        let cli_json = serde_json::to_string(&ws.cli_tools)?;
        let env_json = serde_json::to_string(&ws.env)?;
        let worktree_config_json = serde_json::to_string(&ws.worktree_config)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO workspaces (id, name, root_path, default_runtime, default_model, default_reasoning_effort, max_concurrency, skills_json, mcps_json, hooks_json, cli_tools_json, env_json, worktree_config_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(id) DO UPDATE SET name = excluded.name, root_path = excluded.root_path,
               default_runtime = excluded.default_runtime,
               default_model = excluded.default_model,
               default_reasoning_effort = excluded.default_reasoning_effort,
               max_concurrency = excluded.max_concurrency,
               skills_json = excluded.skills_json,
               mcps_json = excluded.mcps_json,
               hooks_json = excluded.hooks_json,
               cli_tools_json = excluded.cli_tools_json,
               env_json = excluded.env_json,
               worktree_config_json = excluded.worktree_config_json",
            params![
                ws.id,
                ws.name,
                ws.root_path,
                ws.default_runtime,
                ws.default_model,
                ws.default_reasoning_effort,
                ws.max_concurrency,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                env_json,
                worktree_config_json,
                ws.created_at
            ],
        )?;
        Ok(())
    }

    /// 仅更新指定项目的 Worktree 配置（不影响项目其他配置字段）。
    pub fn update_workspace_worktree_config(
        &self,
        workspace_id: &str,
        config: &WorkspaceWorktreeConfig,
    ) -> Result<(), StoreError> {
        let config_json = serde_json::to_string(config)?;
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "UPDATE workspaces SET worktree_config_json = ?2 WHERE id = ?1",
            params![workspace_id, config_json],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("workspace {workspace_id}")));
        }
        Ok(())
    }

    pub fn get_workspace(&self, id: &str) -> Result<Option<WorkspaceRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, root_path, default_runtime, default_model, default_reasoning_effort, max_concurrency, skills_json, mcps_json, hooks_json, cli_tools_json, env_json, worktree_config_json, created_at FROM workspaces WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, u32>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, String>(13)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            root_path,
            default_runtime,
            default_model,
            default_reasoning_effort,
            max_concurrency,
            skills_json,
            mcps_json,
            hooks_json,
            cli_json,
            env_json,
            worktree_config_json,
            created_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        let worktree_config = if worktree_config_json.trim().is_empty() {
            WorkspaceWorktreeConfig::default()
        } else {
            serde_json::from_str(&worktree_config_json)?
        };
        Ok(Some(WorkspaceRecord {
            id,
            name,
            root_path,
            default_runtime,
            default_model,
            default_reasoning_effort,
            max_concurrency,
            skills: serde_json::from_str(&skills_json)?,
            mcps: serde_json::from_str(&mcps_json)?,
            hooks: serde_json::from_str(&hooks_json)?,
            cli_tools: serde_json::from_str(&cli_json)?,
            env: serde_json::from_str(&env_json)?,
            worktree_config,
            created_at,
        }))
    }

    pub fn list_workspaces(&self) -> Result<Vec<WorkspaceRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, root_path, default_runtime, default_model, default_reasoning_effort, max_concurrency, skills_json, mcps_json, hooks_json, cli_tools_json, env_json, worktree_config_json, created_at FROM workspaces ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, u32>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                root_path,
                default_runtime,
                default_model,
                default_reasoning_effort,
                max_concurrency,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                env_json,
                worktree_config_json,
                created_at,
            ) = r?;
            let worktree_config = if worktree_config_json.trim().is_empty() {
                WorkspaceWorktreeConfig::default()
            } else {
                serde_json::from_str(&worktree_config_json)?
            };
            out.push(WorkspaceRecord {
                id,
                name,
                root_path,
                default_runtime,
                default_model,
                default_reasoning_effort,
                max_concurrency,
                skills: serde_json::from_str(&skills_json)?,
                mcps: serde_json::from_str(&mcps_json)?,
                hooks: serde_json::from_str(&hooks_json)?,
                cli_tools: serde_json::from_str(&cli_json)?,
                env: serde_json::from_str(&env_json)?,
                worktree_config,
                created_at,
            });
        }
        Ok(out)
    }

    /// 删除工作空间及其全部工作流与派生记录。
    ///
    /// `flows` 及其带外键的子表由 `ON DELETE CASCADE` 级联清理；
    /// `node_metrics` 与 `rsi_proposals` 未声明外键，需要在同一事务中显式删除。
    pub fn delete_workspace(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let tx = conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM node_metrics WHERE flow_id IN (SELECT flow_id FROM flows WHERE workspace_id = ?1)",
            params![id],
        )?;
        tx.execute(
            "DELETE FROM rsi_proposals WHERE workspace_id = ?1 OR flow_id IN (SELECT flow_id FROM flows WHERE workspace_id = ?1)",
            params![id],
        )?;
        let affected = tx.execute("DELETE FROM workspaces WHERE id = ?1", params![id])?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("workspace {id}")));
        }
        tx.commit()?;
        Ok(())
    }

    // ---- Runtime Configs CRUD ----

    pub fn upsert_runtime_config(&self, cfg: &RuntimeConfigRecord) -> Result<(), StoreError> {
        let env_json = serde_json::to_string(&cfg.env)?;
        let args_json = serde_json::to_string(&cfg.extra_args)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO runtime_configs (runtime_id, display_name, adapter_id, enabled, binary_path, default_model, default_reasoning_effort, env_json, extra_args_json, last_scanned_at, cached_scan_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(runtime_id) DO UPDATE SET
               display_name = excluded.display_name,
               adapter_id = excluded.adapter_id,
               enabled = excluded.enabled,
               binary_path = excluded.binary_path,
               default_model = excluded.default_model,
               default_reasoning_effort = excluded.default_reasoning_effort,
               env_json = excluded.env_json,
               extra_args_json = excluded.extra_args_json,
               last_scanned_at = excluded.last_scanned_at,
               cached_scan_json = excluded.cached_scan_json,
               updated_at = excluded.updated_at",
            params![
                cfg.runtime_id,
                cfg.display_name,
                cfg.adapter_id,
                if cfg.enabled { 1i64 } else { 0i64 },
                cfg.binary_path,
                cfg.default_model,
                cfg.default_reasoning_effort,
                env_json,
                args_json,
                cfg.last_scanned_at,
                cfg.cached_scan_json,
                cfg.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_runtime_config(&self, runtime_id: &str) -> Result<Option<RuntimeConfigRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT runtime_id, display_name, adapter_id, enabled, binary_path, default_model, default_reasoning_effort, env_json, extra_args_json, last_scanned_at, cached_scan_json, updated_at
                 FROM runtime_configs WHERE runtime_id = ?1",
                params![runtime_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, String>(11)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            runtime_id,
            display_name,
            adapter_id,
            enabled,
            binary_path,
            default_model,
            default_reasoning_effort,
            env_json,
            args_json,
            last_scanned_at,
            cached_scan_json,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(RuntimeConfigRecord {
            runtime_id,
            display_name,
            adapter_id,
            enabled: enabled != 0,
            binary_path,
            default_model,
            default_reasoning_effort,
            env: serde_json::from_str(&env_json)?,
            extra_args: serde_json::from_str(&args_json)?,
            last_scanned_at,
            cached_scan_json,
            updated_at,
        }))
    }

    pub fn list_runtime_configs(&self) -> Result<Vec<RuntimeConfigRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT runtime_id, display_name, adapter_id, enabled, binary_path, default_model, default_reasoning_effort, env_json, extra_args_json, last_scanned_at, cached_scan_json, updated_at
             FROM runtime_configs ORDER BY runtime_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, String>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                runtime_id,
                display_name,
                adapter_id,
                enabled,
                binary_path,
                default_model,
                default_reasoning_effort,
                env_json,
                args_json,
                last_scanned_at,
                cached_scan_json,
                updated_at,
            ) = r?;
            out.push(RuntimeConfigRecord {
                runtime_id,
                display_name,
                adapter_id,
                enabled: enabled != 0,
                binary_path,
                default_model,
                default_reasoning_effort,
                env: serde_json::from_str(&env_json)?,
                extra_args: serde_json::from_str(&args_json)?,
                last_scanned_at,
                cached_scan_json,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_runtime_config(&self, runtime_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM runtime_configs WHERE runtime_id = ?1",
            params![runtime_id],
        )?;
        Ok(())
    }

    // ---- Asset Plugins CRUD ----

    pub fn upsert_asset_plugin(&self, plugin: &AssetPluginRecord) -> Result<(), StoreError> {
        let tags_json = serde_json::to_string(&plugin.tags)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO asset_plugins (plugin_id, name, version, publisher, description, tags_json, origin, enabled, install_dir, archive_path, blake3, signed, manifest_json, installed_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(plugin_id) DO UPDATE SET
               name = excluded.name,
               version = excluded.version,
               publisher = excluded.publisher,
               description = excluded.description,
               tags_json = excluded.tags_json,
               origin = excluded.origin,
               enabled = excluded.enabled,
               install_dir = excluded.install_dir,
               archive_path = excluded.archive_path,
               blake3 = excluded.blake3,
               signed = excluded.signed,
               manifest_json = excluded.manifest_json,
               updated_at = excluded.updated_at",
            params![
                plugin.plugin_id,
                plugin.name,
                plugin.version,
                plugin.publisher,
                plugin.description,
                tags_json,
                plugin.origin,
                if plugin.enabled { 1i64 } else { 0i64 },
                plugin.install_dir,
                plugin.archive_path,
                plugin.blake3,
                if plugin.signed { 1i64 } else { 0i64 },
                plugin.manifest_json,
                plugin.installed_at,
                plugin.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_asset_plugin(&self, plugin_id: &str) -> Result<Option<AssetPluginRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT plugin_id, name, version, publisher, description, tags_json, origin, enabled, install_dir, archive_path, blake3, signed, manifest_json, installed_at, updated_at
                 FROM asset_plugins WHERE plugin_id = ?1",
                params![plugin_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, i64>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, String>(13)?,
                        row.get::<_, String>(14)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            plugin_id,
            name,
            version,
            publisher,
            description,
            tags_json,
            origin,
            enabled,
            install_dir,
            archive_path,
            blake3,
            signed,
            manifest_json,
            installed_at,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(AssetPluginRecord {
            plugin_id,
            name,
            version,
            publisher,
            description,
            tags: serde_json::from_str(&tags_json)?,
            origin,
            enabled: enabled != 0,
            install_dir,
            archive_path,
            blake3,
            signed: signed != 0,
            manifest_json,
            installed_at,
            updated_at,
        }))
    }

    pub fn list_asset_plugins(&self) -> Result<Vec<AssetPluginRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT plugin_id, name, version, publisher, description, tags_json, origin, enabled, install_dir, archive_path, blake3, signed, manifest_json, installed_at, updated_at
             FROM asset_plugins ORDER BY origin DESC, plugin_id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, i64>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                plugin_id,
                name,
                version,
                publisher,
                description,
                tags_json,
                origin,
                enabled,
                install_dir,
                archive_path,
                blake3,
                signed,
                manifest_json,
                installed_at,
                updated_at,
            ) = r?;
            out.push(AssetPluginRecord {
                plugin_id,
                name,
                version,
                publisher,
                description,
                tags: serde_json::from_str(&tags_json)?,
                origin,
                enabled: enabled != 0,
                install_dir,
                archive_path,
                blake3,
                signed: signed != 0,
                manifest_json,
                installed_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn set_asset_plugin_enabled(&self, plugin_id: &str, enabled: bool) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let updated = conn.execute(
            "UPDATE asset_plugins SET enabled = ?2, updated_at = ?3 WHERE plugin_id = ?1",
            params![plugin_id, if enabled { 1i64 } else { 0i64 }, now],
        )?;
        if updated == 0 {
            return Err(StoreError::NotFound(format!("资产插件 `{plugin_id}`")));
        }
        Ok(())
    }

    pub fn delete_asset_plugin(&self, plugin_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM asset_plugins WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        Ok(())
    }

    // ---- Agents CRUD ----

    pub fn upsert_agent(&self, agent: &AgentProfileRecord) -> Result<(), StoreError> {
        let skills_json = serde_json::to_string(&agent.skills)?;
        let mcps_json = serde_json::to_string(&agent.mcps)?;
        let hooks_json = serde_json::to_string(&agent.hooks)?;
        let cli_json = serde_json::to_string(&agent.cli_tools)?;
        let policy_json = serde_json::to_string(&agent.tools_policy)?;
        let env_json = serde_json::to_string(&agent.env)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO agents (id, name, description, role_kind, source, plugin_id, readonly, runtime_id, model_id, reasoning_effort, skills_json, mcps_json, hooks_json, cli_tools_json, tools_policy_json, env_json, system_prompt, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               role_kind = excluded.role_kind,
               source = excluded.source,
               plugin_id = excluded.plugin_id,
               readonly = excluded.readonly,
               runtime_id = excluded.runtime_id,
               model_id = excluded.model_id,
               reasoning_effort = excluded.reasoning_effort,
               skills_json = excluded.skills_json,
               mcps_json = excluded.mcps_json,
               hooks_json = excluded.hooks_json,
               cli_tools_json = excluded.cli_tools_json,
               tools_policy_json = excluded.tools_policy_json,
               env_json = excluded.env_json,
               system_prompt = excluded.system_prompt,
               updated_at = excluded.updated_at",
            params![
                agent.id,
                agent.name,
                agent.description,
                agent.role_kind,
                agent.source,
                agent.plugin_id,
                if agent.readonly { 1i64 } else { 0i64 },
                agent.runtime_id,
                agent.model_id,
                agent.reasoning_effort,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                policy_json,
                env_json,
                agent.system_prompt,
                agent.created_at,
                agent.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_agent(&self, id: &str) -> Result<Option<AgentProfileRecord>, StoreError> {
        let norm = zf_contracts::agent::normalize_agent_id(id);
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, description, role_kind, source, plugin_id, readonly, runtime_id, model_id, reasoning_effort, skills_json, mcps_json, hooks_json, cli_tools_json, tools_policy_json, env_json, system_prompt, created_at, updated_at
                 FROM agents WHERE id = ?1 OR id = ?2",
                params![id, norm],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<String>>(8)?,
                        row.get::<_, Option<String>>(9)?,
                        row.get::<_, String>(10)?,
                        row.get::<_, String>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, String>(13)?,
                        row.get::<_, String>(14)?,
                        row.get::<_, String>(15)?,
                        row.get::<_, String>(16)?,
                        row.get::<_, String>(17)?,
                        row.get::<_, String>(18)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            description,
            role_kind,
            source,
            plugin_id,
            readonly,
            runtime_id,
            model_id,
            reasoning_effort,
            skills_json,
            mcps_json,
            hooks_json,
            cli_json,
            policy_json,
            env_json,
            system_prompt,
            created_at,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(AgentProfileRecord {
            id,
            name,
            description,
            role_kind,
            source,
            plugin_id,
            readonly: readonly != 0,
            runtime_id,
            model_id,
            reasoning_effort,
            skills: serde_json::from_str(&skills_json)?,
            mcps: serde_json::from_str(&mcps_json)?,
            hooks: serde_json::from_str(&hooks_json)?,
            cli_tools: serde_json::from_str(&cli_json)?,
            tools_policy: serde_json::from_str(&policy_json)?,
            env: serde_json::from_str(&env_json)?,
            system_prompt,
            created_at,
            updated_at,
        }))
    }

    pub fn list_agents(&self) -> Result<Vec<AgentProfileRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, description, role_kind, source, plugin_id, readonly, runtime_id, model_id, reasoning_effort, skills_json, mcps_json, hooks_json, cli_tools_json, tools_policy_json, env_json, system_prompt, created_at, updated_at
             FROM agents ORDER BY source ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, Option<String>>(8)?,
                row.get::<_, Option<String>>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
                row.get::<_, String>(15)?,
                row.get::<_, String>(16)?,
                row.get::<_, String>(17)?,
                row.get::<_, String>(18)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                description,
                role_kind,
                source,
                plugin_id,
                readonly,
                runtime_id,
                model_id,
                reasoning_effort,
                skills_json,
                mcps_json,
                hooks_json,
                cli_json,
                policy_json,
                env_json,
                system_prompt,
                created_at,
                updated_at,
            ) = r?;
            out.push(AgentProfileRecord {
                id,
                name,
                description,
                role_kind,
                source,
                plugin_id,
                readonly: readonly != 0,
                runtime_id,
                model_id,
                reasoning_effort,
                skills: serde_json::from_str(&skills_json)?,
                mcps: serde_json::from_str(&mcps_json)?,
                hooks: serde_json::from_str(&hooks_json)?,
                cli_tools: serde_json::from_str(&cli_json)?,
                tools_policy: serde_json::from_str(&policy_json)?,
                env: serde_json::from_str(&env_json)?,
                system_prompt,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_agent(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM agents WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_agents_by_plugin(&self, plugin_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM agents WHERE plugin_id = ?1", params![plugin_id])?;
        Ok(())
    }

    // ---- Shared Skills CRUD ----

    pub fn upsert_shared_skill(&self, skill: &SharedSkillRecord) -> Result<(), StoreError> {
        let tags_json = serde_json::to_string(&skill.tags)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO shared_skills (id, name, description, source, plugin_id, source_path, content_md, tags_json, enabled, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               source = excluded.source,
               plugin_id = excluded.plugin_id,
               source_path = excluded.source_path,
               content_md = excluded.content_md,
               tags_json = excluded.tags_json,
               enabled = excluded.enabled,
               updated_at = excluded.updated_at",
            params![
                skill.id,
                skill.name,
                skill.description,
                skill.source,
                skill.plugin_id,
                skill.source_path,
                skill.content_md,
                tags_json,
                if skill.enabled { 1i64 } else { 0i64 },
                skill.created_at,
                skill.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_shared_skill(&self, id: &str) -> Result<Option<SharedSkillRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, description, source, plugin_id, source_path, content_md, tags_json, enabled, created_at, updated_at
                 FROM shared_skills WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, i64>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, String>(10)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            description,
            source,
            plugin_id,
            source_path,
            content_md,
            tags_json,
            enabled,
            created_at,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(SharedSkillRecord {
            id,
            name,
            description,
            source,
            plugin_id,
            source_path,
            content_md,
            tags: serde_json::from_str(&tags_json)?,
            enabled: enabled != 0,
            created_at,
            updated_at,
        }))
    }

    pub fn list_shared_skills(&self) -> Result<Vec<SharedSkillRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, description, source, plugin_id, source_path, content_md, tags_json, enabled, created_at, updated_at
             FROM shared_skills ORDER BY source ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                description,
                source,
                plugin_id,
                source_path,
                content_md,
                tags_json,
                enabled,
                created_at,
                updated_at,
            ) = r?;
            out.push(SharedSkillRecord {
                id,
                name,
                description,
                source,
                plugin_id,
                source_path,
                content_md,
                tags: serde_json::from_str(&tags_json)?,
                enabled: enabled != 0,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_shared_skill(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM shared_skills WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_shared_skills_by_plugin(&self, plugin_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM shared_skills WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        Ok(())
    }

    // ---- Shared MCPs CRUD ----

    pub fn upsert_shared_mcp(&self, mcp: &SharedMcpRecord) -> Result<(), StoreError> {
        let args_json = serde_json::to_string(&mcp.args)?;
        let headers_json = serde_json::to_string(&mcp.headers)?;
        let env_json = serde_json::to_string(&mcp.env)?;
        let tags_json = serde_json::to_string(&mcp.tags)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO shared_mcps (id, name, description, transport, command, args_json, url, headers_json, env_json, source, plugin_id, enabled, tags_json, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               description = excluded.description,
               transport = excluded.transport,
               command = excluded.command,
               args_json = excluded.args_json,
               url = excluded.url,
               headers_json = excluded.headers_json,
               env_json = excluded.env_json,
               source = excluded.source,
               plugin_id = excluded.plugin_id,
               enabled = excluded.enabled,
               tags_json = excluded.tags_json,
               updated_at = excluded.updated_at",
            params![
                mcp.id,
                mcp.name,
                mcp.description,
                mcp.transport,
                mcp.command,
                args_json,
                mcp.url,
                headers_json,
                env_json,
                mcp.source,
                mcp.plugin_id,
                if mcp.enabled { 1i64 } else { 0i64 },
                tags_json,
                mcp.created_at,
                mcp.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_shared_mcp(&self, id: &str) -> Result<Option<SharedMcpRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT id, name, description, transport, command, args_json, url, headers_json, env_json, source, plugin_id, enabled, tags_json, created_at, updated_at
                 FROM shared_mcps WHERE id = ?1",
                params![id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?,
                        row.get::<_, Option<String>>(10)?,
                        row.get::<_, i64>(11)?,
                        row.get::<_, String>(12)?,
                        row.get::<_, String>(13)?,
                        row.get::<_, String>(14)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            id,
            name,
            description,
            transport,
            command,
            args_json,
            url,
            headers_json,
            env_json,
            source,
            plugin_id,
            enabled,
            tags_json,
            created_at,
            updated_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(SharedMcpRecord {
            id,
            name,
            description,
            transport,
            command,
            args: serde_json::from_str(&args_json)?,
            url,
            headers: serde_json::from_str(&headers_json)?,
            env: serde_json::from_str(&env_json)?,
            source,
            plugin_id,
            enabled: enabled != 0,
            tags: serde_json::from_str(&tags_json)?,
            created_at,
            updated_at,
        }))
    }

    pub fn list_shared_mcps(&self) -> Result<Vec<SharedMcpRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, description, transport, command, args_json, url, headers_json, env_json, source, plugin_id, enabled, tags_json, created_at, updated_at
             FROM shared_mcps ORDER BY source ASC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, Option<String>>(10)?,
                row.get::<_, i64>(11)?,
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, String>(14)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                description,
                transport,
                command,
                args_json,
                url,
                headers_json,
                env_json,
                source,
                plugin_id,
                enabled,
                tags_json,
                created_at,
                updated_at,
            ) = r?;
            out.push(SharedMcpRecord {
                id,
                name,
                description,
                transport,
                command,
                args: serde_json::from_str(&args_json)?,
                url,
                headers: serde_json::from_str(&headers_json)?,
                env: serde_json::from_str(&env_json)?,
                source,
                plugin_id,
                enabled: enabled != 0,
                tags: serde_json::from_str(&tags_json)?,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_shared_mcp(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM shared_mcps WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_shared_mcps_by_plugin(&self, plugin_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM shared_mcps WHERE plugin_id = ?1",
            params![plugin_id],
        )?;
        Ok(())
    }

    pub fn insert_flow(&self, flow: &FlowRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, session_title, orchestrator_session_id, active_node_key, total_reworks, total_human_turns, worktree_path, worktree_branch, worktree_base, worktree_state, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                flow.flow_id,
                flow.workspace_id,
                flow.workflow_id,
                flow.workflow_name,
                flow.workflow_version,
                flow.status,
                flow.workflow_yaml,
                flow.inputs_json,
                flow.session_title,
                flow.orchestrator_session_id,
                flow.active_node_key,
                flow.total_reworks,
                flow.total_human_turns,
                flow.worktree_path,
                flow.worktree_branch,
                flow.worktree_base,
                flow.worktree_state,
                flow.created_at,
                flow.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_flow(&self, flow_id: &str) -> Result<FlowRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, session_title, orchestrator_session_id, active_node_key, total_reworks, total_human_turns, worktree_path, worktree_branch, worktree_base, worktree_state, created_at, updated_at FROM flows WHERE flow_id = ?1",
            params![flow_id],
            row_to_flow_record,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("flow {flow_id}")))
    }

    pub fn list_flows_by_workspace(&self, workspace_id: &str) -> Result<Vec<FlowRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, session_title, orchestrator_session_id, active_node_key, total_reworks, total_human_turns, worktree_path, worktree_branch, worktree_base, worktree_state, created_at, updated_at FROM flows WHERE workspace_id = ?1 ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(params![workspace_id], row_to_flow_record)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 更新会话绑定的 Worktree 元数据与状态。
    pub fn update_flow_worktree(
        &self,
        flow_id: &str,
        worktree_path: Option<&str>,
        worktree_branch: Option<&str>,
        worktree_base: Option<&str>,
        worktree_state: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        fn norm(opt: Option<&str>) -> Option<&str> {
            opt.map(str::trim).filter(|s| !s.is_empty())
        }
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "UPDATE flows SET worktree_path = ?2, worktree_branch = ?3, worktree_base = ?4, worktree_state = ?5, updated_at = ?6 WHERE flow_id = ?1",
            params![
                flow_id,
                norm(worktree_path),
                norm(worktree_branch),
                norm(worktree_base),
                norm(worktree_state),
                now,
            ],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("flow {flow_id}")));
        }
        Ok(())
    }

    /// 按工作树路径反查绑定的全部会话（兼容规范路径、尾部斜杠及符号链接别名匹配）。
    pub fn list_flows_by_worktree_path(
        &self,
        worktree_path: &str,
    ) -> Result<Vec<FlowRecord>, StoreError> {
        let target_norm = normalize_path_for_match(worktree_path);
        if target_norm.is_empty() {
            return Ok(Vec::new());
        }
        let target_raw = worktree_path.trim();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, session_title, orchestrator_session_id, active_node_key, total_reworks, total_human_turns, worktree_path, worktree_branch, worktree_base, worktree_state, created_at, updated_at FROM flows WHERE worktree_path IS NOT NULL ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_flow_record)?;
        let mut out = Vec::new();
        for r in rows {
            let flow = r?;
            if let Some(ref p) = flow.worktree_path {
                if p.trim() == target_raw || normalize_path_for_match(p) == target_norm {
                    out.push(flow);
                }
            }
        }
        Ok(out)
    }

    /// 读取全局应用设置（`app_settings` 表）。
    pub fn get_app_setting(&self, key: &str) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let val = conn
            .query_row(
                "SELECT value_json FROM app_settings WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(val)
    }

    /// 写入或覆盖全局应用设置（`app_settings` 表）。
    pub fn set_app_setting(&self, key: &str, value_json: &str) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO app_settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value_json = excluded.value_json, updated_at = excluded.updated_at",
            params![key, value_json, now],
        )?;
        Ok(())
    }

    pub fn update_flow_status(
        &self,
        flow_id: &str,
        status: &str,
        active_node_key: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET status = ?2, active_node_key = ?3, updated_at = ?4 WHERE flow_id = ?1",
            params![flow_id, status, active_node_key, now],
        )?;
        Ok(())
    }

    pub fn delete_flow(&self, flow_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute("DELETE FROM flows WHERE flow_id = ?1", params![flow_id])?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("flow {flow_id}")));
        }
        Ok(())
    }

    pub fn update_flow_workflow_yaml(&self, flow_id: &str, yaml: &str) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET workflow_yaml = ?2, updated_at = ?3 WHERE flow_id = ?1",
            params![flow_id, yaml, now],
        )?;
        Ok(())
    }

    pub fn update_flow_inputs(&self, flow_id: &str, inputs_json: &str) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET inputs_json = ?2, updated_at = ?3 WHERE flow_id = ?1",
            params![flow_id, inputs_json, now],
        )?;
        Ok(())
    }

    /// 更新会话标题（`None` 或空白字符串会清空标题）。
    pub fn update_flow_session_title(
        &self,
        flow_id: &str,
        session_title: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let normalized = session_title.map(str::trim).filter(|s| !s.is_empty());
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET session_title = ?2, updated_at = ?3 WHERE flow_id = ?1",
            params![flow_id, normalized, now],
        )?;
        Ok(())
    }

    pub fn increment_flow_counters(
        &self,
        flow_id: &str,
        rework_delta: u32,
        human_delta: u32,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET total_reworks = total_reworks + ?2, total_human_turns = total_human_turns + ?3, updated_at = ?4 WHERE flow_id = ?1",
            params![flow_id, rework_delta, human_delta, now],
        )?;
        Ok(())
    }

    /// 递增指定节点关联的人工交互轮次计数（与工作流级 `total_human_turns` 保持同步）。
    pub fn increment_node_human_turns(
        &self,
        flow_id: &str,
        node_key: &str,
        delta: u32,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE node_instances SET human_turns = human_turns + ?3 WHERE flow_id = ?1 AND node_key = ?2",
            params![flow_id, node_key, delta],
        )?;
        Ok(())
    }

    pub fn update_flow_orchestrator_session(
        &self,
        flow_id: &str,
        session_id: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flows SET orchestrator_session_id = ?2, updated_at = ?3 WHERE flow_id = ?1",
            params![flow_id, session_id, now],
        )?;
        Ok(())
    }

    pub fn append_event(
        &self,
        flow_id: &str,
        event_type: &str,
        actor: &str,
        node_key: Option<&str>,
        payload: &serde_json::Value,
    ) -> Result<FlowEvent, StoreError> {
        let now = Utc::now();
        let now_str = now.to_rfc3339();
        let payload_json = serde_json::to_string(payload)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO flow_events (flow_id, event_type, actor, node_key, step_key, payload_json, created_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6)",
            params![flow_id, event_type, actor, node_key, payload_json, now_str],
        )?;
        let seq = conn.last_insert_rowid();
        Ok(FlowEvent {
            seq,
            flow_id: flow_id.to_string(),
            event_type: event_type.to_string(),
            actor: actor.to_string(),
            node_key: node_key.map(ToString::to_string),
            payload: payload.clone(),
            created_at: now,
        })
    }

    pub fn list_events(&self, flow_id: &str) -> Result<Vec<FlowEvent>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT seq, flow_id, event_type, actor, node_key, payload_json, created_at FROM flow_events WHERE flow_id = ?1 ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let payload_str: String = row.get(5)?;
            let created_str: String = row.get(6)?;
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                payload_str,
                created_str,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (seq, flow_id, event_type, actor, node_key, payload_str, created_str) = r?;
            out.push(FlowEvent {
                seq,
                flow_id,
                event_type,
                actor,
                node_key,
                payload: serde_json::from_str(&payload_str)?,
                created_at: DateTime::parse_from_rfc3339(&created_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now()),
            });
        }
        Ok(out)
    }

    pub fn upsert_node(&self, node: &NodeRecord) -> Result<(), StoreError> {
        let deps_json = serde_json::to_string(&node.depends_on)?;
        let outputs_json = serde_json::to_string(&node.outputs)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO node_instances (flow_id, node_key, parent_node_key, node_id, title, dir_rel_path, kind, is_dynamic, mode, status, depends_on_json, outputs_json, active_output, agent_id, runtime_id, model_id, resume_session_id, last_summary, task_inputs_json, attempts, rework_count, review_rework_count, human_turns, started_at, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)
             ON CONFLICT(flow_id, node_key) DO UPDATE SET
               title = excluded.title,
               kind = excluded.kind,
               is_dynamic = excluded.is_dynamic,
               mode = excluded.mode,
               status = excluded.status,
               depends_on_json = excluded.depends_on_json,
               outputs_json = excluded.outputs_json,
               active_output = excluded.active_output,
               agent_id = excluded.agent_id,
               runtime_id = excluded.runtime_id,
               model_id = excluded.model_id,
               resume_session_id = excluded.resume_session_id,
               last_summary = excluded.last_summary,
               task_inputs_json = excluded.task_inputs_json,
               attempts = excluded.attempts,
               rework_count = excluded.rework_count,
               review_rework_count = excluded.review_rework_count,
               human_turns = excluded.human_turns,
               started_at = excluded.started_at,
               finished_at = excluded.finished_at",
            params![
                node.flow_id,
                node.node_key,
                node.parent_node_key,
                node.node_id,
                node.title,
                node.dir_rel_path,
                node.kind,
                if node.is_dynamic { 1i64 } else { 0i64 },
                node.mode,
                node.status,
                deps_json,
                outputs_json,
                node.active_output,
                node.agent_id,
                node.runtime_id,
                node.model_id,
                node.resume_session_id,
                node.last_summary,
                node.task_inputs_json,
                node.attempts,
                node.rework_count,
                node.review_rework_count,
                node.human_turns,
                node.started_at,
                node.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_nodes(&self, flow_id: &str) -> Result<Vec<NodeRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, node_key, parent_node_key, node_id, title, dir_rel_path, kind, is_dynamic, mode, status, depends_on_json, outputs_json, active_output, agent_id, runtime_id, model_id, resume_session_id, last_summary, task_inputs_json, attempts, rework_count, review_rework_count, human_turns, started_at, finished_at
             FROM node_instances WHERE flow_id = ?1 ORDER BY dir_rel_path ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let deps_str: String = row.get(10)?;
            let outputs_str: String = row.get(11)?;
            Ok((
                NodeRecord {
                    flow_id: row.get(0)?,
                    node_key: row.get(1)?,
                    parent_node_key: row.get(2)?,
                    node_id: row.get(3)?,
                    title: row.get(4)?,
                    dir_rel_path: row.get(5)?,
                    kind: row.get(6)?,
                    is_dynamic: row.get::<_, i64>(7)? != 0,
                    mode: row.get(8)?,
                    status: row.get(9)?,
                    depends_on: Vec::new(),
                    outputs: Vec::new(),
                    active_output: row.get(12)?,
                    agent_id: row.get(13)?,
                    runtime_id: row.get(14)?,
                    model_id: row.get(15)?,
                    resume_session_id: row.get(16)?,
                    last_summary: row.get(17)?,
                    task_inputs_json: row.get(18)?,
                    attempts: row.get(19)?,
                    rework_count: row.get(20)?,
                    review_rework_count: row.get(21)?,
                    human_turns: row.get(22)?,
                    started_at: row.get(23)?,
                    finished_at: row.get(24)?,
                },
                deps_str,
                outputs_str,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (mut node, deps_str, outputs_str) = r?;
            node.depends_on = serde_json::from_str(&deps_str)?;
            node.outputs = serde_json::from_str(&outputs_str).unwrap_or_default();
            out.push(node);
        }
        Ok(out)
    }

    pub fn get_node(&self, flow_id: &str, node_key: &str) -> Result<NodeRecord, StoreError> {
        self.list_nodes(flow_id)?
            .into_iter()
            .find(|n| n.node_key == node_key)
            .ok_or_else(|| StoreError::NotFound(format!("node {flow_id}:{node_key}")))
    }

    pub fn update_node_resume_session(
        &self,
        flow_id: &str,
        node_key: &str,
        session_id: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE node_instances SET resume_session_id = ?3 WHERE flow_id = ?1 AND node_key = ?2",
            params![flow_id, node_key, session_id],
        )?;
        Ok(())
    }

    pub fn upsert_node_report(&self, report: &NodeReportRecord) -> Result<(), StoreError> {
        let artifacts_json = serde_json::to_string(&report.artifacts)?;
        let metadata_json = serde_json::to_string(&report.metadata)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO node_reports (flow_id, node_key, parent_orchestrator, output, summary, artifacts_json, metadata_json, reported_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(flow_id, node_key) DO UPDATE SET
               parent_orchestrator = excluded.parent_orchestrator,
               output = excluded.output,
               summary = excluded.summary,
               artifacts_json = excluded.artifacts_json,
               metadata_json = excluded.metadata_json,
               reported_at = excluded.reported_at",
            params![
                report.flow_id,
                report.node_key,
                report.parent_orchestrator,
                report.output,
                report.summary,
                artifacts_json,
                metadata_json,
                report.reported_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_node_report(
        &self,
        flow_id: &str,
        node_key: &str,
    ) -> Result<Option<NodeReportRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT flow_id, node_key, parent_orchestrator, output, summary, artifacts_json, metadata_json, reported_at
                 FROM node_reports WHERE flow_id = ?1 AND node_key = ?2",
                params![flow_id, node_key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            flow_id,
            node_key,
            parent_orchestrator,
            output,
            summary,
            artifacts_json,
            metadata_json,
            reported_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(NodeReportRecord {
            flow_id,
            node_key,
            parent_orchestrator,
            output,
            summary,
            artifacts: serde_json::from_str(&artifacts_json).unwrap_or_default(),
            metadata: serde_json::from_str(&metadata_json).unwrap_or_else(|_| serde_json::json!({})),
            reported_at,
        }))
    }

    pub fn list_node_reports(&self, flow_id: &str) -> Result<Vec<NodeReportRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, node_key, parent_orchestrator, output, summary, artifacts_json, metadata_json, reported_at
             FROM node_reports WHERE flow_id = ?1 ORDER BY reported_at ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                flow_id,
                node_key,
                parent_orchestrator,
                output,
                summary,
                artifacts_json,
                metadata_json,
                reported_at,
            ) = r?;
            out.push(NodeReportRecord {
                flow_id,
                node_key,
                parent_orchestrator,
                output,
                summary,
                artifacts: serde_json::from_str(&artifacts_json).unwrap_or_default(),
                metadata: serde_json::from_str(&metadata_json)
                    .unwrap_or_else(|_| serde_json::json!({})),
                reported_at,
            });
        }
        Ok(out)
    }

    pub fn clear_node_report(&self, flow_id: &str, node_key: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM node_reports WHERE flow_id = ?1 AND node_key = ?2",
            params![flow_id, node_key],
        )?;
        Ok(())
    }

    /// 列出指定工作空间下已提交完成汇报（`node_reports`）但节点状态仍停留在 `running` 的历史节点，
    /// 用于重启后自愈旧版本留下的待推进节点状态。
    pub fn list_reported_running_nodes_in_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<(String, String, String)>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT r.flow_id, r.node_key, r.output
             FROM node_reports r
             INNER JOIN node_instances n
               ON n.flow_id = r.flow_id AND n.node_key = r.node_key
             INNER JOIN flows f
               ON f.flow_id = r.flow_id
             WHERE f.workspace_id = ?1
               AND n.status = 'running'
             ORDER BY r.reported_at ASC",
        )?;
        let rows = stmt.query_map(params![workspace_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn upsert_node_block(&self, block: &NodeBlockRecord) -> Result<(), StoreError> {
        let metadata_json = serde_json::to_string(&block.metadata)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO node_blocks (flow_id, node_key, parent_orchestrator, reason, source, metadata_json, blocked_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(flow_id, node_key) DO UPDATE SET
               parent_orchestrator = excluded.parent_orchestrator,
               reason = excluded.reason,
               source = excluded.source,
               metadata_json = excluded.metadata_json,
               blocked_at = excluded.blocked_at",
            params![
                block.flow_id,
                block.node_key,
                block.parent_orchestrator,
                block.reason,
                block.source,
                metadata_json,
                block.blocked_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_node_block(
        &self,
        flow_id: &str,
        node_key: &str,
    ) -> Result<Option<NodeBlockRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT flow_id, node_key, parent_orchestrator, reason, source, metadata_json, blocked_at
                 FROM node_blocks WHERE flow_id = ?1 AND node_key = ?2",
                params![flow_id, node_key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            flow_id,
            node_key,
            parent_orchestrator,
            reason,
            source,
            metadata_json,
            blocked_at,
        )) = row_opt
        else {
            return Ok(None);
        };
        Ok(Some(NodeBlockRecord {
            flow_id,
            node_key,
            parent_orchestrator,
            reason,
            source,
            metadata: serde_json::from_str(&metadata_json).unwrap_or_else(|_| serde_json::json!({})),
            blocked_at,
        }))
    }

    pub fn list_node_blocks(&self, flow_id: &str) -> Result<Vec<NodeBlockRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, node_key, parent_orchestrator, reason, source, metadata_json, blocked_at
             FROM node_blocks WHERE flow_id = ?1 ORDER BY blocked_at ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                flow_id,
                node_key,
                parent_orchestrator,
                reason,
                source,
                metadata_json,
                blocked_at,
            ) = r?;
            out.push(NodeBlockRecord {
                flow_id,
                node_key,
                parent_orchestrator,
                reason,
                source,
                metadata: serde_json::from_str(&metadata_json)
                    .unwrap_or_else(|_| serde_json::json!({})),
                blocked_at,
            });
        }
        Ok(out)
    }

    pub fn clear_node_block(&self, flow_id: &str, node_key: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM node_blocks WHERE flow_id = ?1 AND node_key = ?2",
            params![flow_id, node_key],
        )?;
        Ok(())
    }

    pub fn upsert_agent_session(&self, rec: &AgentSessionRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO agent_sessions (
                run_id, flow_id, node_key, role, title, agent_id, runtime_id, model_id,
                dispatched_by_run_id, dispatched_by_node_key, dispatched_by_session_id,
                vendor_session_id, status, brief, last_summary, parent_notified, attempt,
                created_at, updated_at, finished_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20)
             ON CONFLICT(run_id) DO UPDATE SET
                title = excluded.title,
                agent_id = excluded.agent_id,
                runtime_id = excluded.runtime_id,
                model_id = excluded.model_id,
                dispatched_by_run_id = excluded.dispatched_by_run_id,
                dispatched_by_node_key = excluded.dispatched_by_node_key,
                dispatched_by_session_id = excluded.dispatched_by_session_id,
                vendor_session_id = COALESCE(excluded.vendor_session_id, agent_sessions.vendor_session_id),
                status = excluded.status,
                brief = excluded.brief,
                last_summary = excluded.last_summary,
                parent_notified = excluded.parent_notified,
                attempt = excluded.attempt,
                updated_at = excluded.updated_at,
                finished_at = excluded.finished_at",
            params![
                rec.run_id,
                rec.flow_id,
                rec.node_key,
                rec.role,
                rec.title,
                rec.agent_id,
                rec.runtime_id,
                rec.model_id,
                rec.dispatched_by_run_id,
                rec.dispatched_by_node_key,
                rec.dispatched_by_session_id,
                rec.vendor_session_id,
                rec.status,
                rec.brief,
                rec.last_summary,
                if rec.parent_notified { 1i64 } else { 0i64 },
                rec.attempt,
                rec.created_at,
                rec.updated_at,
                rec.finished_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_agent_session(&self, run_id: &str) -> Result<AgentSessionRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT run_id, flow_id, node_key, role, title, agent_id, runtime_id, model_id,
                    dispatched_by_run_id, dispatched_by_node_key, dispatched_by_session_id,
                    vendor_session_id, status, brief, last_summary, parent_notified, attempt,
                    created_at, updated_at, finished_at
             FROM agent_sessions WHERE run_id = ?1",
        )?;
        stmt.query_row(params![run_id], map_agent_session_row)
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("agent_session {run_id}")))
    }

    /// 按 ZeroFlow `run_id` 或底层 Runtime `vendor_session_id` 在同一工作流内解析目标 Agent 会话。
    pub fn find_agent_session(
        &self,
        flow_id: &str,
        session_ref: &str,
    ) -> Result<Option<AgentSessionRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT run_id, flow_id, node_key, role, title, agent_id, runtime_id, model_id,
                    dispatched_by_run_id, dispatched_by_node_key, dispatched_by_session_id,
                    vendor_session_id, status, brief, last_summary, parent_notified, attempt,
                    created_at, updated_at, finished_at
             FROM agent_sessions
             WHERE flow_id = ?1 AND (run_id = ?2 OR vendor_session_id = ?2)
             ORDER BY updated_at DESC LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![flow_id, session_ref], map_agent_session_row)
            .optional()?)
    }

    pub fn latest_agent_session_for_node(
        &self,
        flow_id: &str,
        node_key: &str,
    ) -> Result<Option<AgentSessionRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT run_id, flow_id, node_key, role, title, agent_id, runtime_id, model_id,
                    dispatched_by_run_id, dispatched_by_node_key, dispatched_by_session_id,
                    vendor_session_id, status, brief, last_summary, parent_notified, attempt,
                    created_at, updated_at, finished_at
             FROM agent_sessions
             WHERE flow_id = ?1 AND node_key = ?2
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )?;
        Ok(stmt
            .query_row(params![flow_id, node_key], map_agent_session_row)
            .optional()?)
    }

    pub fn list_agent_sessions(&self, flow_id: &str) -> Result<Vec<AgentSessionRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT run_id, flow_id, node_key, role, title, agent_id, runtime_id, model_id,
                    dispatched_by_run_id, dispatched_by_node_key, dispatched_by_session_id,
                    vendor_session_id, status, brief, last_summary, parent_notified, attempt,
                    created_at, updated_at, finished_at
             FROM agent_sessions
             WHERE flow_id = ?1
             ORDER BY created_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], map_agent_session_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn update_agent_session_vendor_id(
        &self,
        run_id: &str,
        vendor_session_id: &str,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE agent_sessions SET vendor_session_id = ?2, updated_at = ?3 WHERE run_id = ?1",
            params![run_id, vendor_session_id, now],
        )?;
        Ok(())
    }

    pub fn clear_agent_session_vendor_id(&self, run_id: &str) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE agent_sessions SET vendor_session_id = NULL, updated_at = ?2 WHERE run_id = ?1",
            params![run_id, now],
        )?;
        Ok(())
    }

    /// 读取指定 Flow 与作用域下的跨运行时会话绑定记录。
    pub fn get_session_runtime_binding(
        &self,
        flow_id: &str,
        scope_key: &str,
    ) -> Result<Option<SessionRuntimeBindingRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT flow_id, scope_key, active_runtime_id, active_model_id,
                        context_epoch, handles_json, pending_handoff_json, updated_at
                 FROM session_runtime_bindings
                 WHERE flow_id = ?1 AND scope_key = ?2",
                params![flow_id, scope_key],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            flow_id,
            scope_key,
            active_runtime_id,
            active_model_id,
            context_epoch,
            handles_json,
            pending_handoff_json,
            updated_at,
        )) = row
        else {
            return Ok(None);
        };
        let handles: BTreeMap<String, RuntimeHandleEntry> = serde_json::from_str(&handles_json)?;
        let pending_handoff: Option<PendingRuntimeHandoff> = match pending_handoff_json {
            Some(raw) if !raw.trim().is_empty() => Some(serde_json::from_str(&raw)?),
            _ => None,
        };
        Ok(Some(SessionRuntimeBindingRecord {
            flow_id,
            scope_key,
            active_runtime_id,
            active_model_id,
            context_epoch: context_epoch.max(1) as u64,
            handles,
            pending_handoff,
            updated_at,
        }))
    }

    /// 写入或覆盖指定 Flow 与作用域下的跨运行时会话绑定记录。
    pub fn upsert_session_runtime_binding(
        &self,
        rec: &SessionRuntimeBindingRecord,
    ) -> Result<(), StoreError> {
        let handles_json = serde_json::to_string(&rec.handles)?;
        let pending_handoff_json = match &rec.pending_handoff {
            Some(handoff) => Some(serde_json::to_string(handoff)?),
            None => None,
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO session_runtime_bindings (
                flow_id, scope_key, active_runtime_id, active_model_id,
                context_epoch, handles_json, pending_handoff_json, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(flow_id, scope_key) DO UPDATE SET
                active_runtime_id = excluded.active_runtime_id,
                active_model_id = excluded.active_model_id,
                context_epoch = excluded.context_epoch,
                handles_json = excluded.handles_json,
                pending_handoff_json = excluded.pending_handoff_json,
                updated_at = excluded.updated_at",
            params![
                rec.flow_id,
                rec.scope_key,
                rec.active_runtime_id,
                rec.active_model_id,
                rec.context_epoch as i64,
                handles_json,
                pending_handoff_json,
                rec.updated_at,
            ],
        )?;
        Ok(())
    }

    /// 删除指定 Flow 与作用域下的跨运行时会话绑定记录。
    pub fn delete_session_runtime_binding(
        &self,
        flow_id: &str,
        scope_key: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM session_runtime_bindings WHERE flow_id = ?1 AND scope_key = ?2",
            params![flow_id, scope_key],
        )?;
        Ok(())
    }

    /// 登记一次跨运行时切换意图；若已有未消费的 `pending_handoff` 则沿用原始来源运行时与模型。
    #[allow(clippy::too_many_arguments)]
    pub fn stage_session_runtime_switch(
        &self,
        flow_id: &str,
        scope_key: &str,
        from_runtime: &str,
        from_model: Option<&str>,
        to_runtime: &str,
        to_model: Option<&str>,
        reason: HandoffReason,
        clear_all_handles: bool,
    ) -> Result<SessionRuntimeBindingRecord, StoreError> {
        let now = Utc::now().to_rfc3339();
        let mut rec = self
            .get_session_runtime_binding(flow_id, scope_key)?
            .unwrap_or_else(|| SessionRuntimeBindingRecord {
                flow_id: flow_id.to_string(),
                scope_key: scope_key.to_string(),
                active_runtime_id: Some(from_runtime.to_string()),
                active_model_id: from_model.map(ToString::to_string),
                context_epoch: 1,
                handles: BTreeMap::new(),
                pending_handoff: None,
                updated_at: now.clone(),
            });

        if clear_all_handles {
            rec.handles.clear();
        }

        // 若已有未消费的切换意图，保留原始 from_runtime / from_model，防止连续 A->B->C 丢失源头
        let (origin_runtime, origin_model) = match rec.pending_handoff.take() {
            Some(prev) => (prev.from_runtime, prev.from_model),
            None => (
                from_runtime.to_string(),
                from_model.map(ToString::to_string),
            ),
        };

        rec.pending_handoff = Some(PendingRuntimeHandoff {
            from_runtime: origin_runtime,
            from_model: origin_model,
            to_runtime: to_runtime.to_string(),
            to_model: to_model.map(ToString::to_string),
            reason,
            switched_at: now.clone(),
            divider_written: false,
        });
        rec.updated_at = now;
        self.upsert_session_runtime_binding(&rec)?;
        Ok(rec)
    }

    /// 硬边界重置：自增 `context_epoch` 并清空所有已缓存的厂商会话句柄与待消费切换意图。
    pub fn reset_session_runtime_epoch(
        &self,
        flow_id: &str,
        scope_key: &str,
    ) -> Result<SessionRuntimeBindingRecord, StoreError> {
        let now = Utc::now().to_rfc3339();
        let mut rec = self
            .get_session_runtime_binding(flow_id, scope_key)?
            .unwrap_or_else(|| SessionRuntimeBindingRecord {
                flow_id: flow_id.to_string(),
                scope_key: scope_key.to_string(),
                active_runtime_id: None,
                active_model_id: None,
                context_epoch: 1,
                handles: BTreeMap::new(),
                pending_handoff: None,
                updated_at: now.clone(),
            });
        rec.context_epoch = rec.context_epoch.saturating_add(1);
        rec.handles.clear();
        rec.pending_handoff = None;
        rec.updated_at = now;
        self.upsert_session_runtime_binding(&rec)?;
        Ok(rec)
    }

    pub fn update_agent_session_status(
        &self,
        run_id: &str,
        status: &str,
        last_summary: Option<&str>,
        finished_at: Option<&str>,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE agent_sessions
             SET status = ?2,
                 last_summary = COALESCE(?3, last_summary),
                 finished_at = COALESCE(?4, finished_at),
                 updated_at = ?5
             WHERE run_id = ?1",
            params![run_id, status, last_summary, finished_at, now],
        )?;
        Ok(())
    }

    pub fn mark_agent_session_parent_notified(
        &self,
        run_id: &str,
        notified: bool,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE agent_sessions SET parent_notified = ?2, updated_at = ?3 WHERE run_id = ?1",
            params![run_id, if notified { 1i64 } else { 0i64 }, now],
        )?;
        Ok(())
    }

    pub fn insert_agent_message(&self, msg: &AgentMessageRecord) -> Result<(), StoreError> {
        let meta_json = serde_json::to_string(&msg.metadata)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO agent_messages (
                message_id, flow_id, from_run_id, from_node_key, to_run_id, to_node_key,
                to_vendor_session_id, kind, output, content, metadata_json,
                delivery_status, created_at, delivered_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                msg.message_id,
                msg.flow_id,
                msg.from_run_id,
                msg.from_node_key,
                msg.to_run_id,
                msg.to_node_key,
                msg.to_vendor_session_id,
                msg.kind,
                msg.output,
                msg.content,
                meta_json,
                msg.delivery_status,
                msg.created_at,
                msg.delivered_at,
            ],
        )?;
        Ok(())
    }

    pub fn update_agent_message_delivery(
        &self,
        message_id: &str,
        delivery_status: &str,
        delivered_at: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE agent_messages
             SET delivery_status = ?2, delivered_at = COALESCE(?3, delivered_at)
             WHERE message_id = ?1",
            params![message_id, delivery_status, delivered_at],
        )?;
        Ok(())
    }

    pub fn list_agent_messages(
        &self,
        flow_id: &str,
        run_id_filter: Option<&str>,
    ) -> Result<Vec<AgentMessageRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(rid) = run_id_filter {
            let mut stmt = conn.prepare(
                "SELECT message_id, flow_id, from_run_id, from_node_key, to_run_id, to_node_key,
                        to_vendor_session_id, kind, output, content, metadata_json,
                        delivery_status, created_at, delivered_at
                 FROM agent_messages
                 WHERE flow_id = ?1 AND (from_run_id = ?2 OR to_run_id = ?2)
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let rows = stmt.query_map(params![flow_id, rid], map_agent_message_row)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT message_id, flow_id, from_run_id, from_node_key, to_run_id, to_node_key,
                        to_vendor_session_id, kind, output, content, metadata_json,
                        delivery_status, created_at, delivered_at
                 FROM agent_messages
                 WHERE flow_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let rows = stmt.query_map(params![flow_id], map_agent_message_row)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn upsert_edge(&self, edge: &EdgeRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO flow_edges (flow_id, edge_id, scope_node_key, source_key, source_output, target_key, label, active)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(flow_id, edge_id) DO UPDATE SET
               scope_node_key = excluded.scope_node_key,
               source_key = excluded.source_key,
               source_output = excluded.source_output,
               target_key = excluded.target_key,
               label = excluded.label,
               active = excluded.active",
            params![
                edge.flow_id,
                edge.edge_id,
                edge.scope_node_key,
                edge.source_key,
                edge.source_output,
                edge.target_key,
                edge.label,
                if edge.active { 1i64 } else { 0i64 },
            ],
        )?;
        Ok(())
    }

    pub fn list_edges(&self, flow_id: &str) -> Result<Vec<EdgeRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, edge_id, scope_node_key, source_key, source_output, target_key, label, active
             FROM flow_edges WHERE flow_id = ?1 ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok(EdgeRecord {
                flow_id: row.get(0)?,
                edge_id: row.get(1)?,
                scope_node_key: row.get(2)?,
                source_key: row.get(3)?,
                source_output: row.get(4)?,
                target_key: row.get(5)?,
                label: row.get(6)?,
                active: row.get::<_, i64>(7)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn mark_edge_active(
        &self,
        flow_id: &str,
        edge_id: &str,
        active: bool,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE flow_edges SET active = ?3 WHERE flow_id = ?1 AND edge_id = ?2",
            params![flow_id, edge_id, if active { 1i64 } else { 0i64 }],
        )?;
        Ok(())
    }

    pub fn delete_edge(&self, flow_id: &str, edge_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM flow_edges WHERE flow_id = ?1 AND edge_id = ?2",
            params![flow_id, edge_id],
        )?;
        Ok(())
    }

    pub fn delete_edges_in_scope(
        &self,
        flow_id: &str,
        scope_node_key: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        match scope_node_key {
            Some(scope) => {
                conn.execute(
                    "DELETE FROM flow_edges WHERE flow_id = ?1 AND scope_node_key = ?2",
                    params![flow_id, scope],
                )?;
            }
            None => {
                conn.execute(
                    "DELETE FROM flow_edges WHERE flow_id = ?1 AND scope_node_key IS NULL",
                    params![flow_id],
                )?;
            }
        }
        Ok(())
    }

    pub fn insert_artifact_version(&self, art: &ArtifactVersionRecord) -> Result<(), StoreError> {
        let type_str = serde_json::to_string(&art.artifact_type)?;
        let changed_json = serde_json::to_string(&art.changed_files)?;
        let meta_json = serde_json::to_string(&art.metadata)?;
        let derived_json = serde_json::to_string(&art.derived_from)?;
        let lessons_json = serde_json::to_string(&art.active_lesson_ids)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO artifact_versions (flow_id, artifact_key, version, node_key, step_key, name, artifact_type, relative_path, blake3, size_bytes, mime, git_checkpoint_ref, changed_files_json, registered_by, metadata_json, produced_by_span_id, derived_from_json, template_version, model_id, active_lesson_ids_json, stale, created_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
            params![
                art.flow_id,
                art.artifact_key,
                art.version,
                art.node_key,
                art.name,
                type_str,
                art.relative_path,
                art.blake3,
                art.size_bytes as i64,
                art.mime,
                art.git_checkpoint_ref,
                changed_json,
                art.registered_by,
                meta_json,
                art.produced_by_span_id,
                derived_json,
                art.template_version,
                art.model_id,
                lessons_json,
                if art.stale { 1i64 } else { 0i64 },
                art.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_artifact_versions(&self, flow_id: &str) -> Result<Vec<ArtifactVersionRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT flow_id, artifact_key, version, node_key, name, artifact_type, relative_path, blake3, size_bytes, mime, git_checkpoint_ref, changed_files_json, registered_by, metadata_json, created_at, produced_by_span_id, derived_from_json, template_version, model_id, active_lesson_ids_json, stale
             FROM artifact_versions WHERE flow_id = ?1 ORDER BY artifact_key ASC, version ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let derived_raw: String = row
                .get::<_, Option<String>>(16)?
                .unwrap_or_else(|| "[]".into());
            let lessons_raw: String = row
                .get::<_, Option<String>>(19)?
                .unwrap_or_else(|| "[]".into());
            let stale_int: i64 = row.get::<_, Option<i64>>(20)?.unwrap_or(0);
            Ok(ArtifactVersionRecord {
                flow_id: row.get(0)?,
                artifact_key: row.get(1)?,
                version: row.get(2)?,
                node_key: row.get(3)?,
                name: row.get(4)?,
                artifact_type: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or(ArtifactType::Markdown),
                relative_path: row.get(6)?,
                blake3: row.get(7)?,
                size_bytes: row.get::<_, i64>(8)? as u64,
                mime: row.get(9)?,
                git_checkpoint_ref: row.get(10)?,
                changed_files: serde_json::from_str(&row.get::<_, String>(11)?).unwrap_or_default(),
                registered_by: row.get(12)?,
                metadata: serde_json::from_str(&row.get::<_, String>(13)?).unwrap_or_default(),
                created_at: row.get(14)?,
                produced_by_span_id: row.get(15)?,
                derived_from: serde_json::from_str(&derived_raw).unwrap_or_default(),
                template_version: row.get(17)?,
                model_id: row.get(18)?,
                active_lesson_ids: serde_json::from_str(&lessons_raw).unwrap_or_default(),
                stale: stale_int != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 批量将受上游改版波及的交付件版本标记为 `stale = 1`，返回实际更新行数。
    pub fn mark_artifact_versions_stale(
        &self,
        flow_id: &str,
        targets: &[(String, u32)],
    ) -> Result<usize, StoreError> {
        if targets.is_empty() {
            return Ok(0);
        }
        let conn = self.conn.lock().unwrap();
        let mut updated = 0usize;
        for (key, ver) in targets {
            updated += conn.execute(
                "UPDATE artifact_versions SET stale = 1 WHERE flow_id = ?1 AND artifact_key = ?2 AND version = ?3",
                params![flow_id, key, ver],
            )?;
        }
        Ok(updated)
    }

    /// 列出工作流内所有当前标记为 `stale` 的交付件版本（仅检查每个 key 的最新版本）。
    pub fn list_stale_artifact_versions(
        &self,
        flow_id: &str,
    ) -> Result<Vec<ArtifactVersionRecord>, StoreError> {
        let mut latest: BTreeMap<String, ArtifactVersionRecord> = BTreeMap::new();
        for rec in self.list_artifact_versions(flow_id)? {
            latest
                .entry(rec.artifact_key.clone())
                .and_modify(|cur| {
                    if rec.version > cur.version {
                        *cur = rec.clone();
                    }
                })
                .or_insert(rec);
        }
        Ok(latest.into_values().filter(|a| a.stale).collect())
    }

    pub fn latest_artifact_version(
        &self,
        flow_id: &str,
        artifact_key: &str,
    ) -> Result<Option<ArtifactVersionRecord>, StoreError> {
        Ok(self
            .list_artifact_versions(flow_id)?
            .into_iter()
            .filter(|a| a.artifact_key == artifact_key)
            .max_by_key(|a| a.version))
    }

    pub fn upsert_file_baseline(
        &self,
        flow_id: &str,
        rel_path: &str,
        blake3: &str,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO file_baselines (flow_id, rel_path, blake3, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(flow_id, rel_path) DO UPDATE SET blake3 = excluded.blake3, updated_at = excluded.updated_at",
            params![flow_id, rel_path, blake3, now],
        )?;
        Ok(())
    }

    pub fn list_file_baselines(&self, flow_id: &str) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT rel_path, blake3 FROM file_baselines WHERE flow_id = ?1 ORDER BY rel_path ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn upsert_approval(&self, apr: &ApprovalRecord) -> Result<(), StoreError> {
        let kind_json = serde_json::to_string(&apr.kind)?;
        let status_json = serde_json::to_string(&apr.status)?;
        let payload_json = serde_json::to_string(&apr.payload)?;
        let verdict_json = apr
            .verdict
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO approvals (approval_id, flow_id, node_key, step_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(approval_id) DO UPDATE SET
               status = excluded.status,
               verdict_json = excluded.verdict_json,
               resume_session_id = excluded.resume_session_id,
               resolved_at = excluded.resolved_at",
            params![
                apr.approval_id,
                apr.flow_id,
                apr.node_key,
                kind_json,
                status_json,
                payload_json,
                verdict_json,
                apr.resume_session_id,
                apr.created_at,
                apr.resolved_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_approval(&self, approval_id: &str) -> Result<ApprovalRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT approval_id, flow_id, node_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at FROM approvals WHERE approval_id = ?1",
                params![approval_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, Option<String>>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, String>(8)?,
                        row.get::<_, Option<String>>(9)?,
                    ))
                },
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("approval {approval_id}")))?;
        Ok(ApprovalRecord {
            approval_id: row.0,
            flow_id: row.1,
            node_key: row.2,
            kind: serde_json::from_str(&row.3)?,
            status: serde_json::from_str(&row.4)?,
            payload: serde_json::from_str(&row.5)?,
            verdict: row.6.as_deref().map(serde_json::from_str).transpose()?,
            resume_session_id: row.7,
            created_at: row.8,
            resolved_at: row.9,
        })
    }

    pub fn list_approvals(&self, flow_id: &str) -> Result<Vec<ApprovalRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT approval_id, flow_id, node_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at FROM approvals WHERE flow_id = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r?;
            out.push(ApprovalRecord {
                approval_id: row.0,
                flow_id: row.1,
                node_key: row.2,
                kind: serde_json::from_str(&row.3)?,
                status: serde_json::from_str(&row.4)?,
                payload: serde_json::from_str(&row.5)?,
                verdict: row.6.as_deref().map(serde_json::from_str).transpose()?,
                resume_session_id: row.7,
                created_at: row.8,
                resolved_at: row.9,
            });
        }
        Ok(out)
    }

    pub fn upsert_review_thread(&self, t: &InlineCommentThread) -> Result<(), StoreError> {
        let side_json = serde_json::to_string(&t.side)?;
        let sev_json = serde_json::to_string(&t.severity)?;
        let status_json = serde_json::to_string(&t.status)?;
        let comments_json = serde_json::to_string(&t.comments)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO review_threads (thread_id, flow_id, artifact_key, patchset_version, file_path, side, line_start, line_end, quoted_snippet, severity, status, comments_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(thread_id) DO UPDATE SET patchset_version = excluded.patchset_version, line_start = excluded.line_start, line_end = excluded.line_end, status = excluded.status, comments_json = excluded.comments_json",
            params![
                t.thread_id,
                t.flow_id,
                t.artifact_key,
                t.patchset_version,
                t.file_path,
                side_json,
                t.line_start,
                t.line_end,
                t.quoted_snippet,
                sev_json,
                status_json,
                comments_json,
            ],
        )?;
        Ok(())
    }

    pub fn list_review_threads(
        &self,
        flow_id: &str,
        artifact_key: Option<&str>,
    ) -> Result<Vec<InlineCommentThread>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT thread_id, flow_id, artifact_key, patchset_version, file_path, side, line_start, line_end, quoted_snippet, severity, status, comments_json
             FROM review_threads WHERE flow_id = ?1 ORDER BY patchset_version ASC, line_start ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, u32>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, u32>(6)?,
                row.get::<_, u32>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r?;
            if let Some(filter) = artifact_key {
                if row.2 != filter {
                    continue;
                }
            }
            let side: DiffSide = serde_json::from_str(&row.5)?;
            let severity: CommentSeverity = serde_json::from_str(&row.9)?;
            let status: ThreadStatus = serde_json::from_str(&row.10)?;
            let comments: Vec<InlineComment> = serde_json::from_str(&row.11)?;
            out.push(InlineCommentThread {
                thread_id: row.0,
                flow_id: row.1,
                artifact_key: row.2,
                patchset_version: row.3,
                file_path: row.4,
                side,
                line_start: row.6,
                line_end: row.7,
                quoted_snippet: row.8,
                severity,
                status,
                comments,
            });
        }
        Ok(out)
    }

    /// 查询跨全部工作流的审批单（含待处理与已处理/已取消），待处理优先展示、其余按处理/创建时间倒序。
    pub fn list_all_approvals(&self) -> Result<Vec<ApprovalRecord>, StoreError> {
        let pending_status = serde_json::to_string(&ApprovalStatus::Pending)?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT approval_id, flow_id, node_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at
             FROM approvals
             ORDER BY CASE WHEN status = ?1 THEN 0 ELSE 1 END ASC, COALESCE(resolved_at, created_at) DESC, created_at DESC",
        )?;
        let rows = stmt.query_map(params![pending_status], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r?;
            out.push(ApprovalRecord {
                approval_id: row.0,
                flow_id: row.1,
                node_key: row.2,
                kind: serde_json::from_str(&row.3)?,
                status: serde_json::from_str(&row.4)?,
                payload: serde_json::from_str(&row.5)?,
                verdict: row.6.as_deref().map(serde_json::from_str).transpose()?,
                resume_session_id: row.7,
                created_at: row.8,
                resolved_at: row.9,
            });
        }
        Ok(out)
    }

    pub fn list_all_pending_approvals(&self) -> Result<Vec<ApprovalRecord>, StoreError> {
        let pending_status = serde_json::to_string(&ApprovalStatus::Pending)?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT approval_id, flow_id, node_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at FROM approvals WHERE status = ?1 ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map(params![pending_status], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let row = r?;
            out.push(ApprovalRecord {
                approval_id: row.0,
                flow_id: row.1,
                node_key: row.2,
                kind: serde_json::from_str(&row.3)?,
                status: serde_json::from_str(&row.4)?,
                payload: serde_json::from_str(&row.5)?,
                verdict: row.6.as_deref().map(serde_json::from_str).transpose()?,
                resume_session_id: row.7,
                created_at: row.8,
                resolved_at: row.9,
            });
        }
        Ok(out)
    }

    pub fn append_transcript_item(
        &self,
        item: &NewTranscriptItem<'_>,
    ) -> Result<TranscriptItemRecord, StoreError> {
        let now = Utc::now().to_rfc3339();
        let meta_json = serde_json::to_string(&item.metadata)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO transcript_items (flow_id, channel, node_key, step_key, attempt, role, runtime_id, model_id, content, metadata_json, created_at)
             VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                item.flow_id,
                item.channel,
                item.node_key,
                item.attempt,
                item.role,
                item.runtime_id,
                item.model_id,
                item.content,
                meta_json,
                now,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(TranscriptItemRecord {
            id,
            flow_id: item.flow_id.to_string(),
            channel: item.channel.to_string(),
            node_key: item.node_key.map(ToString::to_string),
            attempt: item.attempt,
            role: item.role.to_string(),
            runtime_id: item.runtime_id.map(ToString::to_string),
            model_id: item.model_id.map(ToString::to_string),
            content: item.content.to_string(),
            metadata_json: meta_json,
            created_at: now,
        })
    }

    pub fn list_transcript_items(
        &self,
        flow_id: &str,
        channel: Option<&str>,
        node_key: Option<&str>,
    ) -> Result<Vec<TranscriptItemRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, flow_id, channel, node_key, attempt, role, runtime_id, model_id, content, metadata_json, created_at
             FROM transcript_items WHERE flow_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok(TranscriptItemRecord {
                id: row.get(0)?,
                flow_id: row.get(1)?,
                channel: row.get(2)?,
                node_key: row.get(3)?,
                attempt: row.get(4)?,
                role: row.get(5)?,
                runtime_id: row.get(6)?,
                model_id: row.get(7)?,
                content: row.get(8)?,
                metadata_json: row.get(9)?,
                created_at: row.get(10)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            let rec = r?;
            if let Some(ch) = channel {
                if rec.channel != ch {
                    continue;
                }
            }
            if let Some(nk) = node_key {
                if rec.node_key.as_deref() != Some(nk) {
                    continue;
                }
            }
            out.push(rec);
        }
        Ok(out)
    }

    pub fn get_transcript_item(&self, id: i64) -> Result<TranscriptItemRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT id, flow_id, channel, node_key, attempt, role, runtime_id, model_id, content, metadata_json, created_at
             FROM transcript_items WHERE id = ?1",
            params![id],
            |row| {
                Ok(TranscriptItemRecord {
                    id: row.get(0)?,
                    flow_id: row.get(1)?,
                    channel: row.get(2)?,
                    node_key: row.get(3)?,
                    attempt: row.get(4)?,
                    role: row.get(5)?,
                    runtime_id: row.get(6)?,
                    model_id: row.get(7)?,
                    content: row.get(8)?,
                    metadata_json: row.get(9)?,
                    created_at: row.get(10)?,
                })
            },
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("transcript_item {id}")))
    }

    /// 合并更新指定对话记录的 `metadata_json`（及可选 `content`），用于在运行时装配完成后回写完整 `prompt_trace`。
    pub fn patch_transcript_item_metadata(
        &self,
        id: i64,
        patch: &serde_json::Value,
        new_content: Option<&str>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let existing_meta: String = conn.query_row(
            "SELECT metadata_json FROM transcript_items WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        let mut base = serde_json::from_str::<serde_json::Value>(&existing_meta)
            .unwrap_or_else(|_| serde_json::json!({}));
        if let (Some(base_obj), Some(patch_obj)) = (base.as_object_mut(), patch.as_object()) {
            for (k, v) in patch_obj {
                base_obj.insert(k.clone(), v.clone());
            }
        } else {
            base = patch.clone();
        }
        let next_meta = serde_json::to_string(&base)?;
        if let Some(content) = new_content {
            conn.execute(
                "UPDATE transcript_items SET content = ?1, metadata_json = ?2 WHERE id = ?3",
                params![content, next_meta, id],
            )?;
        } else {
            conn.execute(
                "UPDATE transcript_items SET metadata_json = ?1 WHERE id = ?2",
                params![next_meta, id],
            )?;
        }
        Ok(())
    }

    pub fn delete_transcript_items_from(
        &self,
        flow_id: &str,
        channel: &str,
        from_id: i64,
    ) -> Result<usize, StoreError> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM transcript_items WHERE flow_id = ?1 AND channel = ?2 AND id >= ?3",
            params![flow_id, channel, from_id],
        )?;
        Ok(n)
    }

    pub fn append_orchestrator_note(&self, flow_id: &str, note: &str) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO orchestrator_notes (flow_id, note, created_at) VALUES (?1, ?2, ?3)",
            params![flow_id, note, now],
        )?;
        Ok(())
    }

    pub fn list_orchestrator_notes(
        &self,
        flow_id: &str,
    ) -> Result<Vec<OrchestratorNoteRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, flow_id, note, created_at FROM orchestrator_notes WHERE flow_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok(OrchestratorNoteRecord {
                id: row.get(0)?,
                flow_id: row.get(1)?,
                note: row.get(2)?,
                created_at: row.get(3)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 宿主启动时清理上次进程异常退出遗留的僵尸运行会话与卡死中间态节点：
    /// - 所有处于 `running`/`dispatched` 的 `agent_sessions` 标记为 `interrupted`；
    /// - 处于 `expanding`/`verifying` 的节点以及最新会话刚被回收为僵尸的 `running` 节点标记为 `interrupted`；
    /// - 受僵尸会话或瞬态节点影响且仍处于 `running` 的工作流同步归位为 `paused`，避免重启后一直显示运行中；
    /// - 已正常完成回合（最新会话为 `completed`）等待上级 `complete_node` 的 `running` 节点保持原样，避免重启后阻塞正常推进。
    pub fn reconcile_orphaned_running_state(&self) -> Result<(usize, usize), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let mut orphaned_nodes: Vec<(String, String)> = Vec::new();
        let mut affected_flows: std::collections::BTreeSet<String> =
            std::collections::BTreeSet::new();
        {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT flow_id, node_key FROM agent_sessions WHERE status IN ('running', 'dispatched')",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for r in rows {
                let (fid, nk) = r?;
                affected_flows.insert(fid.clone());
                if nk != "_orchestrator" {
                    orphaned_nodes.push((fid, nk));
                }
            }
        }
        {
            let mut stmt = conn.prepare(
                "SELECT DISTINCT flow_id FROM node_instances WHERE status IN ('expanding', 'verifying')",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            for r in rows {
                affected_flows.insert(r?);
            }
        }
        let sessions_updated = conn.execute(
            "UPDATE agent_sessions
             SET status = 'interrupted',
                 last_summary = COALESCE(NULLIF(last_summary, ''), '宿主重启，先前运行会话已中止'),
                 updated_at = ?1,
                 finished_at = COALESCE(finished_at, ?1)
             WHERE status IN ('running', 'dispatched')",
            params![now],
        )?;
        let mut nodes_updated = conn.execute(
            "UPDATE node_instances
             SET status = 'interrupted'
             WHERE status IN ('expanding', 'verifying')",
            [],
        )?;
        for (fid, nk) in orphaned_nodes {
            let n = conn.execute(
                "UPDATE node_instances
                 SET status = 'interrupted'
                 WHERE flow_id = ?1 AND node_key = ?2 AND status = 'running'",
                params![fid, nk],
            )?;
            nodes_updated += n;
        }
        for fid in affected_flows {
            let _ = conn.execute(
                "UPDATE flows
                 SET status = 'paused', updated_at = ?1
                 WHERE flow_id = ?2 AND status = 'running'",
                params![now, fid],
            );
        }
        Ok((sessions_updated, nodes_updated))
    }

    /// 确定性渲染该工作流的完整文档包（`README.md` / `RESUME.md` / `LEDGER.md` / `STATE.json`）。
    pub fn render_flow_docs_bundle(&self, flow_id: &str) -> Result<FlowDocsBundle, StoreError> {
        let flow = self.get_flow(flow_id)?;
        let nodes = self.list_nodes(flow_id)?;
        let artifacts = self.list_artifact_versions(flow_id)?;
        let approvals = self.list_approvals(flow_id)?;
        let notes = self.list_orchestrator_notes(flow_id)?;
        let sessions = self.list_agent_sessions(flow_id).unwrap_or_default();
        let ledger = self.list_ledger_entries(flow_id, None, None, None).unwrap_or_default();
        let latest_cp = self.latest_context_checkpoint(flow_id).ok().flatten();
        let readme_md = render_readme(&flow, &nodes, &artifacts, &approvals, &notes);
        let resume_md = render_resume_with_context(
            &flow,
            &nodes,
            &artifacts,
            &approvals,
            &sessions,
            &ledger,
            latest_cp.as_ref(),
        );
        let ledger_md = render_ledger_md(&flow, &ledger);
        let state_val = render_state_json(
            &flow,
            &nodes,
            &artifacts,
            &approvals,
            &ledger,
            latest_cp.as_ref(),
            &sessions,
        );
        let state_json_pretty = serde_json::to_string_pretty(&state_val)?;
        Ok(FlowDocsBundle {
            readme_md,
            resume_md,
            ledger_md,
            state_json_pretty,
        })
    }

    /// 确定性渲染该工作流的 `README.md` 与 `RESUME.md`（向后兼容接口）。
    pub fn render_flow_docs(&self, flow_id: &str) -> Result<(String, String), StoreError> {
        let b = self.render_flow_docs_bundle(flow_id)?;
        Ok((b.readme_md, b.resume_md))
    }

    // ========================================================================
    // v6.0: 结构化账本、跨会话检查点、开发轨迹 Span 与 RSI 提案 CRUD
    // ========================================================================

    #[allow(clippy::too_many_arguments)]
    pub fn append_ledger_entry(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
        attempt: u32,
        kind: LedgerEntryKind,
        actor: &str,
        summary: &str,
        detail: Option<&str>,
        evidence_ref: Option<&str>,
    ) -> Result<FlowLedgerEntry, StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO flow_ledger_entries (flow_id, node_key, attempt, kind, actor, summary, detail, evidence_ref, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                flow_id,
                node_key,
                attempt as i64,
                kind.as_str(),
                actor,
                summary,
                detail,
                evidence_ref,
                now,
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(FlowLedgerEntry {
            id,
            flow_id: flow_id.to_string(),
            node_key: node_key.map(ToString::to_string),
            attempt,
            kind,
            actor: actor.to_string(),
            summary: summary.to_string(),
            detail: detail.map(ToString::to_string),
            evidence_ref: evidence_ref.map(ToString::to_string),
            created_at: now,
        })
    }

    pub fn list_ledger_entries(
        &self,
        flow_id: &str,
        kind: Option<LedgerEntryKind>,
        node_key: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<FlowLedgerEntry>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, flow_id, node_key, attempt, kind, actor, summary, detail, evidence_ref, created_at
             FROM flow_ledger_entries WHERE flow_id = ?1 ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let kind_str: String = row.get(4)?;
            Ok(FlowLedgerEntry {
                id: row.get(0)?,
                flow_id: row.get(1)?,
                node_key: row.get(2)?,
                attempt: row.get::<_, i64>(3)?.max(1) as u32,
                kind: LedgerEntryKind::parse_lossy(&kind_str),
                actor: row.get(5)?,
                summary: row.get(6)?,
                detail: row.get(7)?,
                evidence_ref: row.get(8)?,
                created_at: row.get(9)?,
            })
        })?;
        let mut items: Vec<FlowLedgerEntry> = Vec::new();
        for r in rows {
            let item = r?;
            if let Some(k) = kind {
                if item.kind != k {
                    continue;
                }
            }
            if let Some(nk) = node_key {
                if item.node_key.as_deref() != Some(nk) {
                    continue;
                }
            }
            items.push(item);
        }
        if let Some(lim) = limit {
            if items.len() > lim {
                let start = items.len() - lim;
                items = items.split_off(start);
            }
        }
        Ok(items)
    }

    pub fn insert_context_checkpoint(
        &self,
        cp: &ContextCheckpointRecord,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO context_checkpoints (
                checkpoint_id, flow_id, node_key, trigger, summary, next_action_json, snapshot_json, handoff_md, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                cp.checkpoint_id,
                cp.flow_id,
                cp.node_key,
                cp.trigger,
                cp.summary,
                serde_json::to_string(&cp.next_action)?,
                serde_json::to_string(&cp.snapshot_json)?,
                cp.handoff_md,
                cp.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn latest_context_checkpoint(
        &self,
        flow_id: &str,
    ) -> Result<Option<ContextCheckpointRecord>, StoreError> {
        let mut list = self.list_context_checkpoints(flow_id, Some(1))?;
        Ok(list.pop())
    }

    pub fn list_context_checkpoints(
        &self,
        flow_id: &str,
        limit: Option<usize>,
    ) -> Result<Vec<ContextCheckpointRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT checkpoint_id, flow_id, node_key, trigger, summary, next_action_json, snapshot_json, handoff_md, created_at
             FROM context_checkpoints WHERE flow_id = ?1 ORDER BY rowid DESC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (id, fid, nk, trig, sum, na_j, snap_j, hmd, cat) = r?;
            let next_action: NextRecommendedAction = serde_json::from_str(&na_j)?;
            let snapshot_json: serde_json::Value = serde_json::from_str(&snap_j)?;
            out.push(ContextCheckpointRecord {
                checkpoint_id: id,
                flow_id: fid,
                node_key: nk,
                trigger: trig,
                summary: sum,
                next_action,
                snapshot_json,
                handoff_md: hmd,
                created_at: cat,
            });
            if let Some(lim) = limit {
                if out.len() >= lim {
                    break;
                }
            }
        }
        Ok(out)
    }

    pub fn insert_dev_trace_span(&self, span: &DevTraceSpan) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO dev_trace_spans (
                span_id, flow_id, node_key, agent_run_id, attempt, span_kind, name, status,
                runtime_id, model_id, prompt_hash, skills_json, duration_ms, input_tokens, output_tokens,
                estimated_cost_usd, input_summary, output_summary, error_message, evidence_json,
                template_version, active_lesson_ids_json, prompt_blob_hash, user_prompt_blob_hash,
                error_fingerprint, started_at, ended_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27)",
            params![
                span.span_id,
                span.flow_id,
                span.node_key,
                span.agent_run_id,
                span.attempt as i64,
                span.span_kind,
                span.name,
                span.status,
                span.runtime_id,
                span.model_id,
                span.prompt_hash,
                serde_json::to_string(&span.skills)?,
                span.duration_ms as i64,
                span.input_tokens as i64,
                span.output_tokens as i64,
                span.estimated_cost_usd,
                span.input_summary,
                span.output_summary,
                span.error_message,
                serde_json::to_string(&span.evidence_json)?,
                span.template_version,
                serde_json::to_string(&span.active_lesson_ids)?,
                span.prompt_blob_hash,
                span.user_prompt_blob_hash,
                span.error_fingerprint,
                span.started_at,
                span.ended_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_dev_trace_spans(
        &self,
        flow_id: &str,
        node_key: Option<&str>,
        span_kind: Option<&str>,
        errors_only: bool,
        offset: usize,
        limit: usize,
    ) -> Result<Vec<DevTraceSpan>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT span_id, flow_id, node_key, agent_run_id, attempt, span_kind, name, status,
                    runtime_id, model_id, prompt_hash, skills_json, duration_ms, input_tokens, output_tokens,
                    estimated_cost_usd, input_summary, output_summary, error_message, evidence_json,
                    template_version, active_lesson_ids_json, prompt_blob_hash, user_prompt_blob_hash,
                    error_fingerprint, started_at, ended_at
             FROM dev_trace_spans WHERE flow_id = ?1 ORDER BY started_at ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![flow_id], |row| {
            let skills_s: String = row.get(11)?;
            let ev_s: String = row.get(19)?;
            let lessons_s: String = row
                .get::<_, Option<String>>(21)?
                .unwrap_or_else(|| "[]".into());
            Ok((
                DevTraceSpan {
                    span_id: row.get(0)?,
                    flow_id: row.get(1)?,
                    node_key: row.get(2)?,
                    agent_run_id: row.get(3)?,
                    attempt: row.get::<_, i64>(4)?.max(1) as u32,
                    span_kind: row.get(5)?,
                    name: row.get(6)?,
                    status: row.get(7)?,
                    runtime_id: row.get(8)?,
                    model_id: row.get(9)?,
                    prompt_hash: row.get(10)?,
                    skills: Vec::new(),
                    duration_ms: row.get::<_, i64>(12)?.max(0) as u64,
                    input_tokens: row.get::<_, i64>(13)?.max(0) as u64,
                    output_tokens: row.get::<_, i64>(14)?.max(0) as u64,
                    estimated_cost_usd: row.get(15)?,
                    input_summary: row.get(16)?,
                    output_summary: row.get(17)?,
                    error_message: row.get(18)?,
                    evidence_json: serde_json::Value::Null,
                    template_version: row.get(20)?,
                    active_lesson_ids: serde_json::from_str(&lessons_s).unwrap_or_default(),
                    prompt_blob_hash: row.get(22)?,
                    user_prompt_blob_hash: row.get(23)?,
                    error_fingerprint: row.get(24)?,
                    started_at: row.get(25)?,
                    ended_at: row.get(26)?,
                },
                skills_s,
                ev_s,
            ))
        })?;
        let mut filtered = Vec::new();
        for r in rows {
            let (mut span, skills_s, ev_s) = r?;
            if let Some(nk) = node_key {
                if span.node_key.as_deref() != Some(nk) {
                    continue;
                }
            }
            if let Some(sk) = span_kind {
                if span.span_kind != sk {
                    continue;
                }
            }
            if errors_only
                && !matches!(span.status.as_str(), "error" | "blocked" | "warning" | "interrupted")
            {
                continue;
            }
            span.skills = serde_json::from_str(&skills_s).unwrap_or_default();
            span.evidence_json = serde_json::from_str(&ev_s).unwrap_or_else(|_| serde_json::json!({}));
            filtered.push(span);
        }
        let start = offset.min(filtered.len());
        let end = (start + limit.max(1)).min(filtered.len());
        Ok(filtered[start..end].to_vec())
    }

    /// 写入一条统一错因与问题账本记录。
    pub fn insert_incident(&self, inc: &IncidentRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO incidents (
                incident_id, flow_id, workspace_id, workflow_id, node_key, span_id, artifact_key,
                artifact_version, category, code, severity, summary, evidence_json, model_id,
                template_version, overlay_ids_json, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                inc.incident_id,
                inc.flow_id,
                inc.workspace_id,
                inc.workflow_id,
                inc.node_key,
                inc.span_id,
                inc.artifact_key,
                inc.artifact_version.map(|v| v as i64),
                inc.category.as_str(),
                inc.code,
                inc.severity.as_str(),
                inc.summary,
                serde_json::to_string(&inc.evidence_json)?,
                inc.model_id,
                inc.template_version,
                serde_json::to_string(&inc.overlay_ids)?,
                inc.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_incident(&self, incident_id: &str) -> Result<IncidentRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT incident_id, flow_id, workspace_id, workflow_id, node_key, span_id, artifact_key,
                    artifact_version, category, code, severity, summary, evidence_json, model_id,
                    template_version, overlay_ids_json, created_at
             FROM incidents WHERE incident_id = ?1",
            params![incident_id],
            Self::map_incident_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("incident:{incident_id}")))
    }

    pub fn list_incidents(
        &self,
        workspace_id: Option<&str>,
        flow_id: Option<&str>,
        workflow_id: Option<&str>,
        category: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<IncidentRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT incident_id, flow_id, workspace_id, workflow_id, node_key, span_id, artifact_key,
                    artifact_version, category, code, severity, summary, evidence_json, model_id,
                    template_version, overlay_ids_json, created_at
             FROM incidents ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], Self::map_incident_row)?;
        let mut out = Vec::new();
        for r in rows {
            let inc = r?;
            if workspace_id.is_some_and(|w| inc.workspace_id != w) {
                continue;
            }
            if flow_id.is_some_and(|f| inc.flow_id != f) {
                continue;
            }
            if workflow_id.is_some_and(|wf| inc.workflow_id != wf) {
                continue;
            }
            if category.is_some_and(|c| inc.category.as_str() != c) {
                continue;
            }
            out.push(inc);
            if limit.is_some_and(|lim| out.len() >= lim) {
                break;
            }
        }
        Ok(out)
    }

    fn map_incident_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<IncidentRecord> {
        let cat_s: String = row.get(8)?;
        let sev_s: String = row.get(10)?;
        let ev_s: String = row.get(12)?;
        let ov_s: String = row.get(15)?;
        Ok(IncidentRecord {
            incident_id: row.get(0)?,
            flow_id: row.get(1)?,
            workspace_id: row.get(2)?,
            workflow_id: row.get(3)?,
            node_key: row.get(4)?,
            span_id: row.get(5)?,
            artifact_key: row.get(6)?,
            artifact_version: row.get::<_, Option<i64>>(7)?.map(|v| v as u32),
            category: IncidentCategory::parse_lossy(&cat_s),
            code: row.get(9)?,
            severity: IncidentSeverity::parse_lossy(&sev_s),
            summary: row.get(11)?,
            evidence_json: serde_json::from_str(&ev_s).unwrap_or_else(|_| serde_json::json!({})),
            model_id: row.get(13)?,
            template_version: row.get(14)?,
            overlay_ids: serde_json::from_str(&ov_s).unwrap_or_default(),
            created_at: row.get(16)?,
        })
    }

    /// 写入或更新一条回归评估用例。
    pub fn upsert_eval_case(&self, ec: &EvalCaseRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO eval_cases (
                case_id, source_incident_id, source_artifact_key, workflow_id, node_id, title,
                input_blob_hash, expected_blob_hash, assertions_json, active, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                ec.case_id,
                ec.source_incident_id,
                ec.source_artifact_key,
                ec.workflow_id,
                ec.node_id,
                ec.title,
                ec.input_blob_hash,
                ec.expected_blob_hash,
                serde_json::to_string(&ec.assertions)?,
                if ec.active { 1i64 } else { 0i64 },
                ec.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_eval_case(&self, case_id: &str) -> Result<EvalCaseRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT case_id, source_incident_id, source_artifact_key, workflow_id, node_id, title,
                    input_blob_hash, expected_blob_hash, assertions_json, active, created_at
             FROM eval_cases WHERE case_id = ?1",
            params![case_id],
            Self::map_eval_case_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("eval_case:{case_id}")))
    }

    pub fn list_eval_cases(
        &self,
        workflow_id: Option<&str>,
        active_only: bool,
    ) -> Result<Vec<EvalCaseRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT case_id, source_incident_id, source_artifact_key, workflow_id, node_id, title,
                    input_blob_hash, expected_blob_hash, assertions_json, active, created_at
             FROM eval_cases ORDER BY created_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], Self::map_eval_case_row)?;
        let mut out = Vec::new();
        for r in rows {
            let ec = r?;
            if workflow_id.is_some_and(|w| ec.workflow_id != w) {
                continue;
            }
            if active_only && !ec.active {
                continue;
            }
            out.push(ec);
        }
        Ok(out)
    }

    fn map_eval_case_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvalCaseRecord> {
        let assertions_s: String = row.get(8)?;
        let active_i: i64 = row.get(9)?;
        Ok(EvalCaseRecord {
            case_id: row.get(0)?,
            source_incident_id: row.get(1)?,
            source_artifact_key: row.get(2)?,
            workflow_id: row.get(3)?,
            node_id: row.get(4)?,
            title: row.get(5)?,
            input_blob_hash: row.get(6)?,
            expected_blob_hash: row.get(7)?,
            assertions: serde_json::from_str(&assertions_s)
                .unwrap_or_else(|_| serde_json::json!({})),
            active: active_i != 0,
            created_at: row.get(10)?,
        })
    }

    /// 写入或更新一条全靶点演化覆写记录。
    pub fn upsert_evolution_overlay(&self, ov: &EvolutionOverlayRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO evolution_overlays (
                overlay_id, proposal_id, target_kind, target_ref, version, content_blob_hash,
                prev_blob_hash, status, injected_count, target_metric_before, target_metric_after,
                activated_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(overlay_id) DO UPDATE SET
               status = excluded.status,
               injected_count = excluded.injected_count,
               target_metric_before = excluded.target_metric_before,
               target_metric_after = excluded.target_metric_after,
               activated_at = excluded.activated_at,
               updated_at = excluded.updated_at",
            params![
                ov.overlay_id,
                ov.proposal_id,
                ov.target_kind,
                ov.target_ref,
                ov.version as i64,
                ov.content_blob_hash,
                ov.prev_blob_hash,
                ov.status.as_str(),
                ov.injected_count as i64,
                ov.target_metric_before,
                ov.target_metric_after,
                ov.activated_at,
                ov.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_evolution_overlay(
        &self,
        overlay_id: &str,
    ) -> Result<EvolutionOverlayRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT overlay_id, proposal_id, target_kind, target_ref, version, content_blob_hash,
                    prev_blob_hash, status, injected_count, target_metric_before, target_metric_after,
                    activated_at, updated_at
             FROM evolution_overlays WHERE overlay_id = ?1",
            params![overlay_id],
            Self::map_overlay_row,
        )
        .optional()?
        .ok_or_else(|| StoreError::NotFound(format!("evolution_overlay:{overlay_id}")))
    }

    pub fn get_evolution_overlay_by_proposal(
        &self,
        proposal_id: &str,
    ) -> Result<Option<EvolutionOverlayRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT overlay_id, proposal_id, target_kind, target_ref, version, content_blob_hash,
                    prev_blob_hash, status, injected_count, target_metric_before, target_metric_after,
                    activated_at, updated_at
             FROM evolution_overlays WHERE proposal_id = ?1 ORDER BY version DESC LIMIT 1",
            params![proposal_id],
            Self::map_overlay_row,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_evolution_overlays(
        &self,
        status: Option<&str>,
        target_kind: Option<&str>,
    ) -> Result<Vec<EvolutionOverlayRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT overlay_id, proposal_id, target_kind, target_ref, version, content_blob_hash,
                    prev_blob_hash, status, injected_count, target_metric_before, target_metric_after,
                    activated_at, updated_at
             FROM evolution_overlays ORDER BY updated_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], Self::map_overlay_row)?;
        let mut out = Vec::new();
        for r in rows {
            let ov = r?;
            if status.is_some_and(|s| ov.status.as_str() != s) {
                continue;
            }
            if target_kind.is_some_and(|k| ov.target_kind != k) {
                continue;
            }
            out.push(ov);
        }
        Ok(out)
    }

    pub fn increment_overlay_injected_counts(
        &self,
        overlay_ids: &[String],
    ) -> Result<usize, StoreError> {
        if overlay_ids.is_empty() {
            return Ok(0);
        }
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        let mut updated = 0usize;
        for oid in overlay_ids {
            updated += conn.execute(
                "UPDATE evolution_overlays SET injected_count = injected_count + 1, updated_at = ?2 WHERE overlay_id = ?1",
                params![oid, now],
            )?;
        }
        Ok(updated)
    }

    pub fn next_overlay_version(
        &self,
        target_kind: &str,
        target_ref: &str,
    ) -> Result<u32, StoreError> {
        let conn = self.conn.lock().unwrap();
        let max_v: Option<i64> = conn
            .query_row(
                "SELECT MAX(version) FROM evolution_overlays WHERE target_kind = ?1 AND target_ref = ?2",
                params![target_kind, target_ref],
                |row| row.get(0),
            )?;
        Ok(max_v.unwrap_or(0) as u32 + 1)
    }

    fn map_overlay_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EvolutionOverlayRecord> {
        let status_s: String = row.get(7)?;
        Ok(EvolutionOverlayRecord {
            overlay_id: row.get(0)?,
            proposal_id: row.get(1)?,
            target_kind: row.get(2)?,
            target_ref: row.get(3)?,
            version: row.get::<_, i64>(4)?.max(1) as u32,
            content_blob_hash: row.get(5)?,
            prev_blob_hash: row.get(6)?,
            status: OverlayStatus::parse_lossy(&status_s),
            injected_count: row.get::<_, i64>(8)?.max(0) as u64,
            target_metric_before: row.get(9)?,
            target_metric_after: row.get(10)?,
            activated_at: row.get(11)?,
            updated_at: row.get(12)?,
        })
    }

    pub fn upsert_rsi_proposal(&self, p: &RsiProposalRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO rsi_proposals (
                proposal_id, flow_id, workspace_id, dimension, patch_target, target_ref, root_cause,
                title, diagnosis, proposed_patch, expected_gain, regression_risk, evidence_citations_json,
                critic_verdict, critic_notes, eval_status, status, parent_proposal_id, rollback_snapshot,
                created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)
             ON CONFLICT(proposal_id) DO UPDATE SET
               critic_verdict = excluded.critic_verdict,
               critic_notes = excluded.critic_notes,
               eval_status = excluded.eval_status,
               status = excluded.status,
               rollback_snapshot = excluded.rollback_snapshot,
               updated_at = excluded.updated_at",
            params![
                p.proposal_id,
                p.flow_id,
                p.workspace_id,
                p.dimension,
                p.patch_target,
                p.target_ref,
                p.root_cause,
                p.title,
                p.diagnosis,
                p.proposed_patch,
                p.expected_gain,
                p.regression_risk,
                serde_json::to_string(&p.evidence_citations)?,
                p.critic_verdict,
                p.critic_notes,
                p.eval_status,
                p.status,
                p.parent_proposal_id,
                p.rollback_snapshot,
                p.created_at,
                p.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_rsi_proposal(&self, proposal_id: &str) -> Result<RsiProposalRecord, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row_opt = conn
            .query_row(
                "SELECT proposal_id, flow_id, workspace_id, dimension, patch_target, target_ref, root_cause,
                        title, diagnosis, proposed_patch, expected_gain, regression_risk, evidence_citations_json,
                        critic_verdict, critic_notes, eval_status, status, parent_proposal_id, rollback_snapshot,
                        created_at, updated_at
                 FROM rsi_proposals WHERE proposal_id = ?1",
                params![proposal_id],
                Self::map_rsi_row,
            )
            .optional()?;
        let Some((mut rec, cites_j)) = row_opt else {
            return Err(StoreError::NotFound(format!("rsi_proposal:{proposal_id}")));
        };
        rec.evidence_citations = serde_json::from_str(&cites_j).unwrap_or_default();
        Ok(rec)
    }

    pub fn list_rsi_proposals(
        &self,
        flow_id: Option<&str>,
        status: Option<&str>,
        patch_target: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RsiProposalRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT proposal_id, flow_id, workspace_id, dimension, patch_target, target_ref, root_cause,
                    title, diagnosis, proposed_patch, expected_gain, regression_risk, evidence_citations_json,
                    critic_verdict, critic_notes, eval_status, status, parent_proposal_id, rollback_snapshot,
                    created_at, updated_at
             FROM rsi_proposals ORDER BY updated_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map([], Self::map_rsi_row)?;
        let mut out = Vec::new();
        for r in rows {
            let (mut rec, cites_j) = r?;
            if let Some(fid) = flow_id {
                if rec.flow_id != fid {
                    continue;
                }
            }
            if let Some(st) = status {
                if rec.status != st {
                    continue;
                }
            }
            if let Some(pt) = patch_target {
                if rec.patch_target != pt {
                    continue;
                }
            }
            rec.evidence_citations = serde_json::from_str(&cites_j).unwrap_or_default();
            out.push(rec);
            if out.len() >= limit.max(1) {
                break;
            }
        }
        Ok(out)
    }

    fn map_rsi_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(RsiProposalRecord, String)> {
        Ok((
            RsiProposalRecord {
                proposal_id: row.get(0)?,
                flow_id: row.get(1)?,
                workspace_id: row.get(2)?,
                dimension: row.get(3)?,
                patch_target: row.get(4)?,
                target_ref: row.get(5)?,
                root_cause: row.get(6)?,
                title: row.get(7)?,
                diagnosis: row.get(8)?,
                proposed_patch: row.get(9)?,
                expected_gain: row.get(10)?,
                regression_risk: row.get(11)?,
                evidence_citations: Vec::new(),
                critic_verdict: row.get(13)?,
                critic_notes: row.get(14)?,
                eval_status: row.get(15)?,
                status: row.get(16)?,
                parent_proposal_id: row.get(17)?,
                rollback_snapshot: row.get(18)?,
                created_at: row.get(19)?,
                updated_at: row.get(20)?,
            },
            row.get::<_, String>(12)?,
        ))
    }

    // ========================================================================
    // v4.0 M3: 节点工程度量与外部异步通知通道 CRUD
    // ========================================================================

    pub fn record_node_metric(&self, rec: &NodeMetricRecord) -> Result<i64, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO node_metrics (
                flow_id, node_key, attempt, runtime_id, model_id, status,
                duration_ms, input_tokens, output_tokens, tokens_estimated, estimated_cost_usd,
                retry_count, fallback_used, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                rec.flow_id,
                rec.node_key,
                rec.attempt as i64,
                rec.runtime_id,
                rec.model_id,
                rec.status,
                rec.duration_ms as i64,
                rec.input_tokens as i64,
                rec.output_tokens as i64,
                if rec.tokens_estimated { 1i64 } else { 0i64 },
                rec.estimated_cost_usd,
                rec.retry_count as i64,
                if rec.fallback_used { 1i64 } else { 0i64 },
                rec.created_at,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_node_metrics(
        &self,
        flow_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<NodeMetricRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let lim = limit.clamp(1, 2000) as i64;
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<NodeMetricRecord> {
            Ok(NodeMetricRecord {
                id: row.get(0)?,
                flow_id: row.get(1)?,
                node_key: row.get(2)?,
                attempt: row.get::<_, i64>(3)?.max(0) as u32,
                runtime_id: row.get(4)?,
                model_id: row.get(5)?,
                status: row.get(6)?,
                duration_ms: row.get::<_, i64>(7)?.max(0) as u64,
                input_tokens: row.get::<_, i64>(8)?.max(0) as u64,
                output_tokens: row.get::<_, i64>(9)?.max(0) as u64,
                tokens_estimated: row.get::<_, i64>(10)? != 0,
                estimated_cost_usd: row.get(11)?,
                retry_count: row.get::<_, i64>(12)?.max(0) as u32,
                fallback_used: row.get::<_, i64>(13)? != 0,
                created_at: row.get(14)?,
            })
        };
        let mut out = Vec::new();
        if let Some(fid) = flow_id {
            let mut stmt = conn.prepare(
                "SELECT id, flow_id, node_key, attempt, runtime_id, model_id, status,
                        duration_ms, input_tokens, output_tokens, tokens_estimated, estimated_cost_usd,
                        retry_count, fallback_used, created_at
                 FROM node_metrics
                 WHERE flow_id = ?1
                 ORDER BY id DESC
                 LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![fid, lim], map_row)?;
            for r in rows {
                out.push(r?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, flow_id, node_key, attempt, runtime_id, model_id, status,
                        duration_ms, input_tokens, output_tokens, tokens_estimated, estimated_cost_usd,
                        retry_count, fallback_used, created_at
                 FROM node_metrics
                 ORDER BY id DESC
                 LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![lim], map_row)?;
            for r in rows {
                out.push(r?);
            }
        }
        Ok(out)
    }

    pub fn upsert_notification_channel(
        &self,
        ch: &NotificationChannelRecord,
    ) -> Result<(), StoreError> {
        let kind_json = serde_json::to_string(&ch.kind)?;
        let events_json = serde_json::to_string(&ch.events)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO notification_channels (
                id, name, kind, channel_account_id, target_id, target_label, webhook_url, secret, enabled, events_json, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
               name = excluded.name,
               kind = excluded.kind,
               channel_account_id = excluded.channel_account_id,
               target_id = excluded.target_id,
               target_label = excluded.target_label,
               webhook_url = excluded.webhook_url,
               secret = excluded.secret,
               enabled = excluded.enabled,
               events_json = excluded.events_json,
               updated_at = excluded.updated_at",
            params![
                ch.id,
                ch.name,
                kind_json,
                ch.channel_account_id,
                ch.target_id,
                ch.target_label,
                ch.webhook_url,
                ch.secret,
                if ch.enabled { 1i64 } else { 0i64 },
                events_json,
                ch.created_at,
                ch.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_notification_channels(&self) -> Result<Vec<NotificationChannelRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, channel_account_id, target_id, target_label, webhook_url, secret, enabled, events_json, created_at, updated_at
             FROM notification_channels
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, Option<String>>(7)?,
                row.get::<_, i64>(8)?,
                row.get::<_, String>(9)?,
                row.get::<_, String>(10)?,
                row.get::<_, String>(11)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (
                id,
                name,
                kind_raw,
                channel_account_id,
                target_id,
                target_label,
                webhook_url,
                secret,
                enabled,
                events_raw,
                created_at,
                updated_at,
            ) = r?;
            let kind: NotificationChannelKind =
                serde_json::from_str(&kind_raw).unwrap_or(NotificationChannelKind::ImChannel);
            let events: Vec<String> = serde_json::from_str(&events_raw).unwrap_or_default();
            out.push(NotificationChannelRecord {
                id,
                name,
                kind,
                channel_account_id,
                target_id,
                target_label,
                webhook_url,
                secret,
                enabled: enabled != 0,
                events,
                created_at,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn delete_notification_channel(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM notification_channels WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ------------------------------------------------------------
    // v9.0 插件隔离 KV 存储与配置持久化
    // ------------------------------------------------------------

    /// 读取指定命名空间下某个插件 KV 键的 JSON 值。
    ///
    /// 安全约定：`namespace` 必须由调用方采用无碰撞编码（例如长度前缀 BLAKE3 hex），严禁直接 `format!("{origin}:{name}")` 拼接。
    pub fn plugin_kv_get(&self, namespace: &str, key: &str) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let val = conn
            .query_row(
                "SELECT value_json FROM plugin_kv WHERE namespace = ?1 AND key = ?2",
                params![namespace, key],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(val)
    }

    /// 写入或覆盖指定命名空间下某个插件 KV 键的 JSON 值。
    ///
    /// 安全约定：`namespace` 必须由调用方采用无碰撞编码（例如长度前缀 BLAKE3 hex），严禁直接 `format!("{origin}:{name}")` 拼接。
    pub fn plugin_kv_set(
        &self,
        namespace: &str,
        key: &str,
        value_json: &str,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO plugin_kv (namespace, key, value_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(namespace, key) DO UPDATE SET
               value_json = excluded.value_json,
               updated_at = excluded.updated_at",
            params![namespace, key, value_json, now],
        )?;
        Ok(())
    }

    /// 在单次 SQLite 连接锁与事务内原子校验命名空间键数上限并写入/覆盖插件 KV 记录。
    ///
    /// 返回 `Ok(true)` 表示写入成功，`Ok(false)` 表示该键不存在且命名空间已达到 `max_keys` 上限。
    /// 校验仅执行 `SELECT EXISTS(...)` 与 `SELECT COUNT(*)`，不读取 `value_json` 载荷，消除 TOCTOU 与大值扫表。
    pub fn plugin_kv_set_with_limit(
        &self,
        namespace: &str,
        key: &str,
        value_json: &str,
        max_keys: usize,
    ) -> Result<bool, StoreError> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let exists: i64 = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM plugin_kv WHERE namespace = ?1 AND key = ?2)",
            params![namespace, key],
            |row| row.get(0),
        )?;
        if exists == 0 {
            let count: i64 = tx.query_row(
                "SELECT COUNT(*) FROM plugin_kv WHERE namespace = ?1",
                params![namespace],
                |row| row.get(0),
            )?;
            if count as usize >= max_keys {
                drop(tx);
                return Ok(false);
            }
        }
        tx.execute(
            "INSERT INTO plugin_kv (namespace, key, value_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(namespace, key) DO UPDATE SET
               value_json = excluded.value_json,
               updated_at = excluded.updated_at",
            params![namespace, key, value_json, now],
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// 删除指定命名空间下的某个插件 KV 键；若实际删除了一行则返回 `true`。
    ///
    /// 安全约定：`namespace` 必须由调用方采用无碰撞编码（例如长度前缀 BLAKE3 hex），严禁直接 `format!("{origin}:{name}")` 拼接。
    pub fn plugin_kv_delete(&self, namespace: &str, key: &str) -> Result<bool, StoreError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "DELETE FROM plugin_kv WHERE namespace = ?1 AND key = ?2",
            params![namespace, key],
        )?;
        Ok(affected > 0)
    }

    /// 列出指定命名空间下满足精确前缀的 `(key, value_json)` 列表（按键字典序升序返回）。
    ///
    /// 安全约定：`namespace` 必须由调用方采用无碰撞编码（例如长度前缀 BLAKE3 hex），严禁直接 `format!("{origin}:{name}")` 拼接。
    /// 实现说明：使用 `SUBSTR(key, 1, LENGTH(?2)) = ?2` 进行字符级精确前缀匹配，避免 `LIKE` 的 `%`/`_`/`\` 通配符
    /// 解释与 ASCII 大小写不敏感问题，并完整兼容 UTF-8 多字节前缀；该方案面向小规模插件 KV（单命名空间内线性过滤）。
    pub fn plugin_kv_list_prefix(
        &self,
        namespace: &str,
        prefix: &str,
    ) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT key, value_json FROM plugin_kv
             WHERE namespace = ?1 AND SUBSTR(key, 1, LENGTH(?2)) = ?2
             ORDER BY key ASC",
        )?;
        let rows = stmt.query_map(params![namespace, prefix], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 清空指定命名空间下的全部插件 KV 记录，返回删除行数。
    ///
    /// 安全约定：`namespace` 必须由调用方采用无碰撞编码（例如长度前缀 BLAKE3 hex），严禁直接 `format!("{origin}:{name}")` 拼接。
    pub fn plugin_kv_delete_namespace(&self, namespace: &str) -> Result<usize, StoreError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "DELETE FROM plugin_kv WHERE namespace = ?1",
            params![namespace],
        )?;
        Ok(affected)
    }

    /// 读取指定插件 `(plugin_origin, plugin_name)` 的非敏感配置 JSON。
    pub fn plugin_config_get(
        &self,
        plugin_origin: &str,
        plugin_name: &str,
    ) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let val = conn
            .query_row(
                "SELECT config_json FROM plugin_configs WHERE plugin_origin = ?1 AND plugin_name = ?2",
                params![plugin_origin, plugin_name],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        Ok(val)
    }

    /// 写入或覆盖指定插件 `(plugin_origin, plugin_name)` 的非敏感配置 JSON。
    pub fn plugin_config_set(
        &self,
        plugin_origin: &str,
        plugin_name: &str,
        config_json: &str,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO plugin_configs (plugin_origin, plugin_name, config_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(plugin_origin, plugin_name) DO UPDATE SET
               config_json = excluded.config_json,
               updated_at = excluded.updated_at",
            params![plugin_origin, plugin_name, config_json, now],
        )?;
        Ok(())
    }

    /// 删除指定插件 `(plugin_origin, plugin_name)` 的配置记录；若实际删除了一行则返回 `true`。
    pub fn plugin_config_delete(
        &self,
        plugin_origin: &str,
        plugin_name: &str,
    ) -> Result<bool, StoreError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "DELETE FROM plugin_configs WHERE plugin_origin = ?1 AND plugin_name = ?2",
            params![plugin_origin, plugin_name],
        )?;
        Ok(affected > 0)
    }
}

fn map_agent_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentSessionRecord> {
    Ok(AgentSessionRecord {
        run_id: row.get(0)?,
        flow_id: row.get(1)?,
        node_key: row.get(2)?,
        role: row.get(3)?,
        title: row.get(4)?,
        agent_id: row.get(5)?,
        runtime_id: row.get(6)?,
        model_id: row.get(7)?,
        dispatched_by_run_id: row.get(8)?,
        dispatched_by_node_key: row.get(9)?,
        dispatched_by_session_id: row.get(10)?,
        vendor_session_id: row.get(11)?,
        status: row.get(12)?,
        brief: row.get(13)?,
        last_summary: row.get(14)?,
        parent_notified: row.get::<_, i64>(15)? != 0,
        attempt: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
        finished_at: row.get(19)?,
    })
}

fn map_agent_message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentMessageRecord> {
    let meta_str: String = row.get(10)?;
    Ok(AgentMessageRecord {
        message_id: row.get(0)?,
        flow_id: row.get(1)?,
        from_run_id: row.get(2)?,
        from_node_key: row.get(3)?,
        to_run_id: row.get(4)?,
        to_node_key: row.get(5)?,
        to_vendor_session_id: row.get(6)?,
        kind: row.get(7)?,
        output: row.get(8)?,
        content: row.get(9)?,
        metadata: serde_json::from_str(&meta_str).unwrap_or_else(|_| serde_json::json!({})),
        delivery_status: row.get(11)?,
        created_at: row.get(12)?,
        delivered_at: row.get(13)?,
    })
}

fn ensure_node_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(node_instances)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        ("kind", "ALTER TABLE node_instances ADD COLUMN kind TEXT NOT NULL DEFAULT 'task'"),
        ("is_dynamic", "ALTER TABLE node_instances ADD COLUMN is_dynamic INTEGER NOT NULL DEFAULT 0"),
        ("outputs_json", "ALTER TABLE node_instances ADD COLUMN outputs_json TEXT NOT NULL DEFAULT '[]'"),
        ("active_output", "ALTER TABLE node_instances ADD COLUMN active_output TEXT"),
        ("resume_session_id", "ALTER TABLE node_instances ADD COLUMN resume_session_id TEXT"),
        ("last_summary", "ALTER TABLE node_instances ADD COLUMN last_summary TEXT"),
        ("task_inputs_json", "ALTER TABLE node_instances ADD COLUMN task_inputs_json TEXT"),
        ("review_rework_count", "ALTER TABLE node_instances ADD COLUMN review_rework_count INTEGER NOT NULL DEFAULT 0"),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    Ok(())
}

/// 幂等迁移 `node_metrics` 估算标记列。
fn ensure_node_metric_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(node_metrics)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [(
        "tokens_estimated",
        "ALTER TABLE node_metrics ADD COLUMN tokens_estimated INTEGER NOT NULL DEFAULT 0",
    )];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    Ok(())
}

/// 幂等迁移 `notification_channels` 表 IM 渠道绑定列（直发不经过 AI）。
fn ensure_notification_channel_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(notification_channels)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        (
            "channel_account_id",
            "ALTER TABLE notification_channels ADD COLUMN channel_account_id TEXT NOT NULL DEFAULT ''",
        ),
        (
            "target_id",
            "ALTER TABLE notification_channels ADD COLUMN target_id TEXT NOT NULL DEFAULT ''",
        ),
        (
            "target_label",
            "ALTER TABLE notification_channels ADD COLUMN target_label TEXT",
        ),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    Ok(())
}

/// 将 SQLite 查询行映射为 `FlowRecord`。
fn row_to_flow_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<FlowRecord> {
    Ok(FlowRecord {
        flow_id: row.get(0)?,
        workspace_id: row.get(1)?,
        workflow_id: row.get(2)?,
        workflow_name: row.get(3)?,
        workflow_version: row.get(4)?,
        status: row.get(5)?,
        workflow_yaml: row.get(6)?,
        inputs_json: row.get(7)?,
        session_title: row.get(8)?,
        orchestrator_session_id: row.get(9)?,
        active_node_key: row.get(10)?,
        total_reworks: row.get(11)?,
        total_human_turns: row.get(12)?,
        worktree_path: row.get(13)?,
        worktree_branch: row.get(14)?,
        worktree_base: row.get(15)?,
        worktree_state: row.get(16)?,
        created_at: row.get(17)?,
        updated_at: row.get(18)?,
    })
}

/// 将路径规范化为可比对键（尽量解析最长存在祖先以消除软链别名，如 macOS `/var` 与 `/private/var`）。
fn normalize_path_for_match(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let path = Path::new(trimmed);
    let resolved = if let Ok(canon) = std::fs::canonicalize(path) {
        canon
    } else {
        // 路径尚不存在或已被删除时，尝试规范化其最长存在的祖先并拼接剩余段
        let mut cur = path;
        let mut suffix_parts = Vec::new();
        while !cur.exists() {
            if let Some(name) = cur.file_name() {
                suffix_parts.push(name.to_os_string());
            } else {
                break;
            }
            if let Some(parent) = cur.parent() {
                cur = parent;
            } else {
                break;
            }
        }
        if let Ok(mut base) = std::fs::canonicalize(cur) {
            for part in suffix_parts.into_iter().rev() {
                base.push(part);
            }
            base
        } else {
            path.to_path_buf()
        }
    };
    let mut s = resolved.to_string_lossy().to_string();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        s = stripped.to_string();
    }
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) {
        #[cfg(windows)]
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    #[cfg(windows)]
    {
        s = s.replace('\\', "/").to_ascii_lowercase();
    }
    s
}

/// 确保 flows 表包含增量迁移字段。
fn ensure_flow_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(flows)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        (
            "session_title",
            "ALTER TABLE flows ADD COLUMN session_title TEXT",
        ),
        (
            "worktree_path",
            "ALTER TABLE flows ADD COLUMN worktree_path TEXT",
        ),
        (
            "worktree_branch",
            "ALTER TABLE flows ADD COLUMN worktree_branch TEXT",
        ),
        (
            "worktree_base",
            "ALTER TABLE flows ADD COLUMN worktree_base TEXT",
        ),
        (
            "worktree_state",
            "ALTER TABLE flows ADD COLUMN worktree_state TEXT",
        ),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_flows_worktree_path ON flows(worktree_path)",
        [],
    )?;
    Ok(())
}

/// 幂等迁移 `collaboration_rooms` 表群聊头像列。
fn ensure_room_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(collaboration_rooms)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !cols.iter().any(|c| c == "avatar") {
        conn.execute(
            "ALTER TABLE collaboration_rooms ADD COLUMN avatar TEXT",
            [],
        )?;
    }
    Ok(())
}

/// 幂等迁移 `bots` 表自定义头像列（v8.0）。
fn ensure_bot_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(bots)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    if !cols.iter().any(|c| c == "avatar") {
        conn.execute("ALTER TABLE bots ADD COLUMN avatar TEXT", [])?;
    }
    Ok(())
}

/// 幂等迁移 `artifact_versions` 血缘与 `stale` 脏标记列（v7.0 Phase 3）。
fn ensure_artifact_version_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(artifact_versions)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        ("produced_by_span_id", "ALTER TABLE artifact_versions ADD COLUMN produced_by_span_id TEXT"),
        ("derived_from_json", "ALTER TABLE artifact_versions ADD COLUMN derived_from_json TEXT NOT NULL DEFAULT '[]'"),
        ("template_version", "ALTER TABLE artifact_versions ADD COLUMN template_version TEXT"),
        ("model_id", "ALTER TABLE artifact_versions ADD COLUMN model_id TEXT"),
        ("active_lesson_ids_json", "ALTER TABLE artifact_versions ADD COLUMN active_lesson_ids_json TEXT NOT NULL DEFAULT '[]'"),
        ("stale", "ALTER TABLE artifact_versions ADD COLUMN stale INTEGER NOT NULL DEFAULT 0"),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    Ok(())
}

fn ensure_dev_trace_span_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(dev_trace_spans)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        ("template_version", "ALTER TABLE dev_trace_spans ADD COLUMN template_version TEXT"),
        ("active_lesson_ids_json", "ALTER TABLE dev_trace_spans ADD COLUMN active_lesson_ids_json TEXT NOT NULL DEFAULT '[]'"),
        ("prompt_blob_hash", "ALTER TABLE dev_trace_spans ADD COLUMN prompt_blob_hash TEXT"),
        ("user_prompt_blob_hash", "ALTER TABLE dev_trace_spans ADD COLUMN user_prompt_blob_hash TEXT"),
        ("error_fingerprint", "ALTER TABLE dev_trace_spans ADD COLUMN error_fingerprint TEXT"),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    Ok(())
}

fn ensure_asset_plugin_columns(conn: &Connection) -> Result<(), StoreError> {
    let ensure = |table: &str, migrations: &[(&str, &str)]| -> Result<(), StoreError> {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let cols: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?;
        for (col_name, sql) in migrations {
            if !cols.iter().any(|c| c == col_name) {
                conn.execute(sql, [])?;
            }
        }
        Ok(())
    };
    ensure(
        "agents",
        &[
            ("plugin_id", "ALTER TABLE agents ADD COLUMN plugin_id TEXT"),
            (
                "readonly",
                "ALTER TABLE agents ADD COLUMN readonly INTEGER NOT NULL DEFAULT 0",
            ),
        ],
    )?;
    ensure(
        "shared_skills",
        &[("plugin_id", "ALTER TABLE shared_skills ADD COLUMN plugin_id TEXT")],
    )?;
    ensure(
        "shared_mcps",
        &[("plugin_id", "ALTER TABLE shared_mcps ADD COLUMN plugin_id TEXT")],
    )?;
    Ok(())
}

/// 确保 workspaces 表包含增量迁移字段。
fn ensure_workspace_columns(conn: &Connection) -> Result<(), StoreError> {
    let mut stmt = conn.prepare("PRAGMA table_info(workspaces)")?;
    let cols: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    let migrations = [
        ("default_model", "ALTER TABLE workspaces ADD COLUMN default_model TEXT"),
        (
            "default_reasoning_effort",
            "ALTER TABLE workspaces ADD COLUMN default_reasoning_effort TEXT",
        ),
        (
            "skills_json",
            "ALTER TABLE workspaces ADD COLUMN skills_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "mcps_json",
            "ALTER TABLE workspaces ADD COLUMN mcps_json TEXT NOT NULL DEFAULT '[\"zeroflow-ui\"]'",
        ),
        (
            "hooks_json",
            "ALTER TABLE workspaces ADD COLUMN hooks_json TEXT NOT NULL DEFAULT '[]'",
        ),
        (
            "cli_tools_json",
            "ALTER TABLE workspaces ADD COLUMN cli_tools_json TEXT NOT NULL DEFAULT '[\"zf\"]'",
        ),
        (
            "env_json",
            "ALTER TABLE workspaces ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}'",
        ),
        (
            "worktree_config_json",
            "ALTER TABLE workspaces ADD COLUMN worktree_config_json TEXT NOT NULL DEFAULT '{}'",
        ),
    ];
    for (col_name, sql) in migrations {
        if !cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::{NOTES_END_MARKER, NOTES_START_MARKER};

    #[test]
    fn sqlite_wal_store_and_render_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state.db")).unwrap();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-1".into(),
                name: "demo".into(),
                root_path: dir.path().display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: Vec::new(),
                mcps: vec!["zeroflow-ui".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                worktree_config: WorkspaceWorktreeConfig::default(),
                created_at: Utc::now().to_rfc3339(),
            })
            .unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "20261205-001".into(),
                workspace_id: "ws-1".into(),
                workflow_id: "feature-delivery".into(),
                workflow_name: "标准特性研发交付流".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: "schema: zeroflow/v1".into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: Some("claude:orch-1".into()),
                active_node_key: Some("clarify".into()),
                total_reworks: 0,
                total_human_turns: 1,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: "2026-12-05T14:00:00+08:00".into(),
                updated_at: "2026-12-05T14:05:00+08:00".into(),
            })
            .unwrap();
        store
            .upsert_node(&NodeRecord {
                flow_id: "20261205-001".into(),
                node_key: "clarify".into(),
                parent_node_key: None,
                node_id: "clarify".into(),
                title: "需求澄清".into(),
                dir_rel_path: "01-clarify".into(),
                kind: "task".into(),
                is_dynamic: false,
                mode: "task".into(),
                status: "completed".into(),
                depends_on: vec![],
                outputs: vec![],
                active_output: Some("next".into()),
                agent_id: Some("analyst".into()),
                runtime_id: Some("claude-code".into()),
                model_id: Some("claude-sonnet-4-6".into()),
                resume_session_id: None,
                last_summary: None,
                task_inputs_json: None,
                attempts: 1,
                rework_count: 0,
                review_rework_count: 0,
                human_turns: 1,
                started_at: Some("2026-12-05T14:00:00+08:00".into()),
                finished_at: Some("2026-12-05T14:05:00+08:00".into()),
            })
            .unwrap();
        store
            .append_orchestrator_note("20261205-001", "确认采用无状态 JWT")
            .unwrap();

        let (readme, resume) = store.render_flow_docs("20261205-001").unwrap();
        assert!(readme.contains("需求澄清"));
        assert!(readme.contains(NOTES_START_MARKER));
        assert!(readme.contains("确认采用无状态 JWT"));
        assert!(readme.contains(NOTES_END_MARKER));
        assert!(resume.contains("claude:orch-1"));
        assert!(resume.contains("`clarify`"));

        // 测试 transcript 与多空间/全局待办查询
        assert_eq!(store.list_workspaces().unwrap().len(), 1);
        store
            .append_transcript_item(&NewTranscriptItem {
                flow_id: "20261205-001",
                channel: "orchestrator",
                node_key: None,
                attempt: 1,
                role: "human",
                runtime_id: Some("claude-code"),
                model_id: Some("claude-sonnet-4-6"),
                content: "请启动需求澄清",
                metadata: serde_json::json!({}),
            })
            .unwrap();
        let items = store
            .list_transcript_items("20261205-001", Some("orchestrator"), None)
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].content, "请启动需求澄清");
    }

    #[test]
    fn runtime_agent_shared_assets_crud_and_legacy_workspace_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    root_path TEXT NOT NULL UNIQUE,
                    default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                    max_concurrency INTEGER NOT NULL DEFAULT 3,
                    created_at TEXT NOT NULL
                );
                INSERT INTO workspaces (id, name, root_path, default_runtime, max_concurrency, created_at)
                VALUES ('ws-old', 'OldWS', 'E:/old', 'codex', 2, '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }
        let store = Store::open(&db_path).unwrap();
        let ws = store.get_workspace("ws-old").unwrap().unwrap();
        assert_eq!(ws.default_runtime, "codex");
        assert_eq!(ws.mcps, vec!["zeroflow-ui"]);

        let now = Utc::now().to_rfc3339();
        store
            .upsert_runtime_config(&RuntimeConfigRecord {
                runtime_id: "codex".into(),
                display_name: "Codex".into(),
                adapter_id: "codex".into(),
                enabled: true,
                binary_path: Some("C:/codex.exe".into()),
                default_model: Some("gpt-6.2-sol".into()),
                default_reasoning_effort: Some("high".into()),
                env: BTreeMap::from([("A".into(), "1".into())]),
                extra_args: vec![],
                last_scanned_at: Some(now.clone()),
                cached_scan_json: None,
                updated_at: now.clone(),
            })
            .unwrap();
        assert_eq!(
            store.get_runtime_config("codex").unwrap().unwrap().default_model.as_deref(),
            Some("gpt-6.2-sol")
        );

        store
            .upsert_shared_skill(&SharedSkillRecord {
                id: "rust-pro".into(),
                name: "Rust Pro".into(),
                description: "Rust skill".into(),
                source: "custom".into(),
                plugin_id: None,
                source_path: None,
                content_md: "# Rust".into(),
                tags: vec!["rust".into()],
                enabled: true,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        assert_eq!(store.list_shared_skills().unwrap().len(), 1);

        store
            .upsert_shared_mcp(&SharedMcpRecord {
                id: "github".into(),
                name: "GitHub".into(),
                description: "GH MCP".into(),
                transport: "stdio".into(),
                command: Some("npx".into()),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                url: None,
                headers: BTreeMap::new(),
                env: BTreeMap::new(),
                source: "custom".into(),
                plugin_id: None,
                enabled: true,
                tags: vec![],
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        assert_eq!(store.list_shared_mcps().unwrap().len(), 1);

        store
            .upsert_agent(&AgentProfileRecord {
                id: "dev-1".into(),
                name: "Dev".into(),
                description: "Coder".into(),
                role_kind: "executor".into(),
                source: "custom".into(),
                plugin_id: None,
                readonly: false,
                runtime_id: Some("codex".into()),
                model_id: Some("gpt-6.2-sol".into()),
                reasoning_effort: Some("high".into()),
                skills: vec!["rust-pro".into()],
                mcps: vec!["github".into()],
                hooks: vec![],
                cli_tools: vec!["cargo".into()],
                tools_policy: ToolsPolicy::default(),
                env: BTreeMap::new(),
                system_prompt: "Write Rust".into(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
        assert_eq!(store.get_agent("dev-1").unwrap().unwrap().skills, vec!["rust-pro"]);
    }

    #[test]
    fn reconcile_orphaned_running_state_marks_stale_sessions_and_preserves_completed_supervised_nodes() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("orphan.db")).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-orphan".into(),
                name: "OrphanWS".into(),
                root_path: dir.path().display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: Vec::new(),
                mcps: vec!["zeroflow-ui".into()],
                hooks: Vec::new(),
                cli_tools: vec!["zf".into()],
                env: BTreeMap::new(),
                worktree_config: WorkspaceWorktreeConfig::default(),
                created_at: now.clone(),
            })
            .unwrap();
        let flow_id = "flow-orphan-1";
        store
            .insert_flow(&FlowRecord {
                flow_id: flow_id.into(),
                workspace_id: "ws-orphan".into(),
                workflow_id: "feature-delivery".into(),
                workflow_name: "孤儿状态测试".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: "schema: zeroflow/v1".into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: Some("n-orphan-run".into()),
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();

        let mk_node = |key: &str, status: &str| NodeRecord {
            flow_id: flow_id.into(),
            node_key: key.into(),
            parent_node_key: None,
            node_id: key.into(),
            title: key.into(),
            dir_rel_path: key.into(),
            kind: "task".into(),
            is_dynamic: false,
            mode: "task".into(),
            status: status.into(),
            depends_on: vec![],
            outputs: vec![],
            active_output: None,
            agent_id: None,
            runtime_id: None,
            model_id: None,
            resume_session_id: None,
            last_summary: None,
            task_inputs_json: None,
            attempts: 1,
            rework_count: 0,
            review_rework_count: 0,
            human_turns: 0,
            started_at: Some(now.clone()),
            finished_at: None,
        };
        let mk_sess = |run_id: &str, node_key: &str, status: &str| AgentSessionRecord {
            run_id: run_id.into(),
            flow_id: flow_id.into(),
            node_key: node_key.into(),
            role: "executor".into(),
            title: node_key.into(),
            agent_id: None,
            runtime_id: "claude-code".into(),
            model_id: None,
            dispatched_by_run_id: None,
            dispatched_by_node_key: Some("_orchestrator".into()),
            dispatched_by_session_id: None,
            vendor_session_id: None,
            status: status.into(),
            brief: String::new(),
            last_summary: None,
            parent_notified: false,
            attempt: 1,
            created_at: now.clone(),
            updated_at: now.clone(),
            finished_at: if status == "completed" { Some(now.clone()) } else { None },
        };

        store.upsert_node(&mk_node("n-orphan-run", "running")).unwrap();
        store.upsert_node(&mk_node("n-orphan-disp", "running")).unwrap();
        store.upsert_node(&mk_node("n-expanding", "expanding")).unwrap();
        store.upsert_node(&mk_node("n-verifying", "verifying")).unwrap();
        store.upsert_node(&mk_node("n-supervised-done", "running")).unwrap();

        store
            .upsert_agent_session(&mk_sess("run-1", "n-orphan-run", "running"))
            .unwrap();
        store
            .upsert_agent_session(&mk_sess("run-2", "n-orphan-disp", "dispatched"))
            .unwrap();
        store
            .upsert_agent_session(&mk_sess("run-3", "n-supervised-done", "completed"))
            .unwrap();

        let (reconciled_sessions, reconciled_nodes) =
            store.reconcile_orphaned_running_state().unwrap();
        assert_eq!(reconciled_sessions, 2);
        assert_eq!(reconciled_nodes, 4);

        // 孤儿运行态会话与节点必须归位为 interrupted
        assert_eq!(store.get_agent_session("run-1").unwrap().status, "interrupted");
        assert!(store.get_agent_session("run-1").unwrap().finished_at.is_some());
        assert_eq!(store.get_agent_session("run-2").unwrap().status, "interrupted");
        assert_eq!(store.get_node(flow_id, "n-orphan-run").unwrap().status, "interrupted");
        assert_eq!(store.get_node(flow_id, "n-orphan-disp").unwrap().status, "interrupted");
        assert_eq!(store.get_node(flow_id, "n-expanding").unwrap().status, "interrupted");
        assert_eq!(store.get_node(flow_id, "n-verifying").unwrap().status, "interrupted");

        // 正常结束回合等待父编排 complete_node 的受监督节点保持 running 不被误杀
        assert_eq!(store.get_agent_session("run-3").unwrap().status, "completed");
        assert_eq!(store.get_node(flow_id, "n-supervised-done").unwrap().status, "running");
        // 存在孤儿运行态会话的工作流本身必须归位为 paused，避免重启后一直显示运行中
        assert_eq!(store.get_flow(flow_id).unwrap().status, "paused");
    }

    #[test]
    fn node_metrics_and_notification_channels_crud() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("metrics.db")).unwrap();
        let now = Utc::now().to_rfc3339();

        let id = store
            .record_node_metric(&NodeMetricRecord {
                id: 0,
                flow_id: "flow-m1".into(),
                node_key: "design".into(),
                attempt: 1,
                runtime_id: "claude-code".into(),
                model_id: Some("claude-sonnet-4".into()),
                status: "completed".into(),
                duration_ms: 18500,
                input_tokens: 4200,
                output_tokens: 1600,
                tokens_estimated: true,
                estimated_cost_usd: 0.0366,
                retry_count: 1,
                fallback_used: true,
                created_at: now.clone(),
            })
            .unwrap();
        assert!(id > 0);
        let list = store.list_node_metrics(Some("flow-m1"), 20).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].retry_count, 1);
        assert!(list[0].fallback_used);
        assert!(list[0].tokens_estimated);

        store
            .upsert_notification_channel(&NotificationChannelRecord {
                id: "ch-feishu-1".into(),
                name: "值守飞书".into(),
                kind: NotificationChannelKind::ImChannel,
                channel_account_id: "feishu-main".into(),
                target_id: "oc_duty_group".into(),
                target_label: Some("值守告警群".into()),
                webhook_url: String::new(),
                secret: None,
                enabled: true,
                events: vec!["approval".into(), "failed".into()],
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
        let chs = store.list_notification_channels().unwrap();
        assert_eq!(chs.len(), 1);
        assert_eq!(chs[0].kind, NotificationChannelKind::ImChannel);
        assert_eq!(chs[0].channel_account_id, "feishu-main");
        assert_eq!(chs[0].target_id, "oc_duty_group");
        assert_eq!(chs[0].target_label.as_deref(), Some("值守告警群"));
        store.delete_notification_channel("ch-feishu-1").unwrap();
        assert!(store.list_notification_channels().unwrap().is_empty());
    }

    #[test]
    fn delete_workspace_cascades_flows_and_cleans_non_fk_tables() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("workspace-delete.db")).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-del".into(),
                name: "待删除项目".into(),
                root_path: "/tmp/ws-del".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 1,
                skills: Vec::new(),
                mcps: Vec::new(),
                hooks: Vec::new(),
                cli_tools: Vec::new(),
                env: Default::default(),
                worktree_config: WorkspaceWorktreeConfig::default(),
                created_at: now.clone(),
            })
            .unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-del".into(),
                workspace_id: "ws-del".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "completed".into(),
                workflow_yaml: String::new(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        store
            .record_node_metric(&NodeMetricRecord {
                id: 0,
                flow_id: "flow-del".into(),
                node_key: "design".into(),
                attempt: 1,
                runtime_id: "claude-code".into(),
                model_id: None,
                status: "completed".into(),
                duration_ms: 10,
                input_tokens: 1,
                output_tokens: 1,
                tokens_estimated: false,
                estimated_cost_usd: 0.0,
                retry_count: 0,
                fallback_used: false,
                created_at: now.clone(),
            })
            .unwrap();
        store
            .upsert_rsi_proposal(&RsiProposalRecord {
                proposal_id: "rsi-del".into(),
                flow_id: "flow-del".into(),
                workspace_id: "ws-del".into(),
                dimension: "skill_adherence".into(),
                patch_target: "skill".into(),
                target_ref: "zf-core".into(),
                root_cause: "test".into(),
                title: "测试提案".into(),
                diagnosis: "d".into(),
                proposed_patch: "p".into(),
                expected_gain: "g".into(),
                regression_risk: String::new(),
                evidence_citations: Vec::new(),
                critic_verdict: "pending".into(),
                critic_notes: None,
                eval_status: "pending".into(),
                status: "proposed".into(),
                parent_proposal_id: None,
                rollback_snapshot: None,
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();

        store.delete_workspace("ws-del").unwrap();
        assert!(store.get_workspace("ws-del").unwrap().is_none());
        assert!(store.list_flows_by_workspace("ws-del").unwrap().is_empty());
        assert!(store.list_node_metrics(Some("flow-del"), 20).unwrap().is_empty());
        assert!(store.list_rsi_proposals(Some("flow-del"), None, None, 20).unwrap().is_empty());
        assert!(matches!(
            store.delete_workspace("ws-del"),
            Err(StoreError::NotFound(_))
        ));
    }

    #[test]
    fn list_all_approvals_returns_pending_resolved_and_cancelled_records() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-apr-all".into(),
                name: "WS".into(),
                root_path: "/tmp".into(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 1,
                skills: Vec::new(),
                mcps: Vec::new(),
                hooks: Vec::new(),
                cli_tools: Vec::new(),
                env: Default::default(),
                worktree_config: WorkspaceWorktreeConfig::default(),
                created_at: now.clone(),
            })
            .unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-apr-all".into(),
                workspace_id: "ws-apr-all".into(),
                workflow_id: "wf".into(),
                workflow_name: "WF".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();

        let mk = |id: &str, status: ApprovalStatus, resolved_at: Option<&str>| ApprovalRecord {
            approval_id: id.into(),
            flow_id: "flow-apr-all".into(),
            node_key: "_orchestrator".into(),
            kind: ApprovalKind::Question,
            status,
            payload: ApprovalPayload::Question {
                questions: vec![],
                title: id.into(),
                prompt: id.into(),
                fields: vec![],
            },
            verdict: None,
            resume_session_id: None,
            created_at: now.clone(),
            resolved_at: resolved_at.map(ToString::to_string),
        };
        store
            .upsert_approval(&mk("apr-pending", ApprovalStatus::Pending, None))
            .unwrap();
        store
            .upsert_approval(&mk("apr-resolved", ApprovalStatus::Resolved, Some(&now)))
            .unwrap();
        store
            .upsert_approval(&mk("apr-cancelled", ApprovalStatus::Cancelled, Some(&now)))
            .unwrap();

        let pending_only = store.list_all_pending_approvals().unwrap();
        assert_eq!(pending_only.len(), 1);
        assert_eq!(pending_only[0].approval_id, "apr-pending");

        let all = store.list_all_approvals().unwrap();
        assert_eq!(all.len(), 3, "全量查询必须同时包含待处理、已处理与已取消记录");
        assert_eq!(all[0].approval_id, "apr-pending", "待处理项应优先排在前面");
        assert!(all.iter().any(|a| a.approval_id == "apr-resolved"));
        assert!(all.iter().any(|a| a.approval_id == "apr-cancelled"));
    }

    #[test]
    fn legacy_flows_table_migrates_and_roundtrips_session_title() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("legacy.db");
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE flows (\n                    flow_id TEXT PRIMARY KEY,\n                    workspace_id TEXT NOT NULL,\n                    workflow_id TEXT NOT NULL,\n                    workflow_name TEXT NOT NULL,\n                    workflow_version TEXT NOT NULL,\n                    status TEXT NOT NULL,\n                    workflow_yaml TEXT NOT NULL,\n                    inputs_json TEXT NOT NULL,\n                    orchestrator_session_id TEXT,\n                    active_node_key TEXT,\n                    total_reworks INTEGER NOT NULL DEFAULT 0,\n                    total_human_turns INTEGER NOT NULL DEFAULT 0,\n                    created_at TEXT NOT NULL,\n                    updated_at TEXT NOT NULL\n                );",
            )
            .unwrap();
        }
        let store = Store::open(&db).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-legacy".into(),
                workspace_id: "ws-1".into(),
                workflow_id: "wf".into(),
                workflow_name: "测试工作流".into(),
                workflow_version: "1.0.0".into(),
                status: "pending".into(),
                workflow_yaml: String::new(),
                inputs_json: r#"{"requirement":"验证旧库迁移"}"#.into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();
        assert_eq!(store.get_flow("flow-legacy").unwrap().session_title, None);

        store
            .update_flow_session_title("flow-legacy", Some("  验证旧库迁移会话  "))
            .unwrap();
        assert_eq!(
            store.get_flow("flow-legacy").unwrap().session_title.as_deref(),
            Some("验证旧库迁移会话")
        );

        store
            .update_flow_session_title("flow-legacy", Some("   "))
            .unwrap();
        assert_eq!(store.get_flow("flow-legacy").unwrap().session_title, None);
    }

    #[test]
    fn session_runtime_binding_roundtrip_stage_reset_and_legacy_migration() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_binding.db");

        // 模拟老版本数据库（缺少 session_runtime_bindings 表）
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, root_path TEXT NOT NULL UNIQUE,
                    default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                    max_concurrency INTEGER NOT NULL DEFAULT 3, created_at TEXT NOT NULL
                );
                CREATE TABLE flows (
                    flow_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, workflow_id TEXT NOT NULL,
                    workflow_name TEXT NOT NULL, workflow_version TEXT NOT NULL, status TEXT NOT NULL,
                    workflow_yaml TEXT NOT NULL, inputs_json TEXT NOT NULL, orchestrator_session_id TEXT,
                    active_node_key TEXT, total_reworks INTEGER NOT NULL DEFAULT 0,
                    total_human_turns INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL, updated_at TEXT NOT NULL
                );",
            )
            .unwrap();
        }

        let store = Store::open(&db_path).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_workspace(&WorkspaceRecord {
                id: "ws-1".into(),
                name: "demo".into(),
                root_path: dir.path().display().to_string(),
                default_runtime: "claude-code".into(),
                default_model: None,
                default_reasoning_effort: None,
                max_concurrency: 3,
                skills: vec![],
                mcps: vec![],
                hooks: vec![],
                cli_tools: vec![],
                env: BTreeMap::new(),
                worktree_config: WorkspaceWorktreeConfig::default(),
                created_at: now.clone(),
            })
            .unwrap();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-b1".into(),
                workspace_id: "ws-1".into(),
                workflow_id: "wf".into(),
                workflow_name: "wf".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: "schema: zeroflow/v1".into(),
                inputs_json: "{}".into(),
                session_title: None,
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: None,
                worktree_branch: None,
                worktree_base: None,
                worktree_state: None,
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();

        let mut handles = BTreeMap::new();
        handles.insert(
            "claude-code".into(),
            RuntimeHandleEntry {
                vendor_session_id: "claude-s1".into(),
                synced_transcript_id: 12,
                model_id: Some("claude-sonnet-4-5".into()),
                bound_at: now.clone(),
                last_input_tokens: Some(12_000),
                account_fingerprint: Some("acc-1".into()),
                agent_id: None,
            },
        );
        let rec = SessionRuntimeBindingRecord {
            flow_id: "flow-b1".into(),
            scope_key: "_orchestrator".into(),
            active_runtime_id: Some("claude-code".into()),
            active_model_id: Some("claude-sonnet-4-5".into()),
            context_epoch: 1,
            handles,
            pending_handoff: None,
            updated_at: now.clone(),
        };
        store.upsert_session_runtime_binding(&rec).unwrap();

        let loaded = store
            .get_session_runtime_binding("flow-b1", "_orchestrator")
            .unwrap()
            .expect("应读取到刚写入的绑定记录");
        assert_eq!(loaded.handles["claude-code"].vendor_session_id, "claude-s1");
        assert_eq!(loaded.handles["claude-code"].synced_transcript_id, 12);

        // 登记切换意图时保留旧运行时句柄（支持切回无损复用）
        let staged = store
            .stage_session_runtime_switch(
                "flow-b1",
                "_orchestrator",
                "claude-code",
                Some("claude-sonnet-4-5"),
                "codex",
                Some("gpt-5.3-codex"),
                HandoffReason::ManualSwitch,
                false,
            )
            .unwrap();
        assert!(staged.handles.contains_key("claude-code"));
        assert_eq!(
            staged.pending_handoff.as_ref().unwrap().to_runtime,
            "codex"
        );
        assert_eq!(
            staged.pending_handoff.as_ref().unwrap().reason.as_str(),
            "manual_switch"
        );

        // 连续切换 A -> B -> C 时应沿用原始 from_runtime / from_model
        let chained = store
            .stage_session_runtime_switch(
                "flow-b1",
                "_orchestrator",
                "codex",
                Some("gpt-5.3-codex"),
                "gemini-cli",
                Some("gemini-2.5-pro"),
                HandoffReason::FallbackRetry,
                false,
            )
            .unwrap();
        let pending = chained.pending_handoff.as_ref().unwrap();
        assert_eq!(pending.from_runtime, "claude-code");
        assert_eq!(pending.from_model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(pending.to_runtime, "gemini-cli");
        assert_eq!(pending.to_model.as_deref(), Some("gemini-2.5-pro"));
        assert!(!pending.divider_written);

        // 硬边界重置：自增 epoch 并清空全部 handles 与 pending_handoff
        let reset = store
            .reset_session_runtime_epoch("flow-b1", "_orchestrator")
            .unwrap();
        assert_eq!(reset.context_epoch, 2);
        assert!(reset.handles.is_empty());
        assert!(reset.pending_handoff.is_none());

        // 删除后查询应返回 None
        store
            .delete_session_runtime_binding("flow-b1", "_orchestrator")
            .unwrap();
        assert!(store
            .get_session_runtime_binding("flow-b1", "_orchestrator")
            .unwrap()
            .is_none());
    }

    #[test]
    fn plugin_kv_isolates_namespaces_and_matches_exact_prefix_with_wildcards() {
        let store = Store::open_in_memory().unwrap();

        // 不同命名空间同名键互不干扰
        assert_eq!(store.plugin_kv_get("ns-a", "k1").unwrap(), None);
        store.plugin_kv_set("ns-a", "k1", r#"{"v":1}"#).unwrap();
        store.plugin_kv_set("ns-b", "k1", r#"{"v":2}"#).unwrap();
        assert_eq!(
            store.plugin_kv_get("ns-a", "k1").unwrap().as_deref(),
            Some(r#"{"v":1}"#)
        );
        assert_eq!(
            store.plugin_kv_get("ns-b", "k1").unwrap().as_deref(),
            Some(r#"{"v":2}"#)
        );

        // 覆盖更新
        store.plugin_kv_set("ns-a", "k1", r#"{"v":10}"#).unwrap();
        assert_eq!(
            store.plugin_kv_get("ns-a", "k1").unwrap().as_deref(),
            Some(r#"{"v":10}"#)
        );

        // 带 SQL LIKE 通配符 %、_、\ 与中文前缀的精确匹配及排序
        store.plugin_kv_set("ns-p", "a%b/2", r#""p2""#).unwrap();
        store.plugin_kv_set("ns-p", "a%b/1", r#""p1""#).unwrap();
        store.plugin_kv_set("ns-p", "aXXb/1", r#""wrong_pct""#).unwrap();
        store.plugin_kv_set("ns-p", "c_d/1", r#""u1""#).unwrap();
        store.plugin_kv_set("ns-p", "cXd/1", r#""wrong_under""#).unwrap();
        store.plugin_kv_set("ns-p", "e\\f/1", r#""slash""#).unwrap();
        store.plugin_kv_set("ns-p", "前缀:项1", r#""zh1""#).unwrap();
        store.plugin_kv_set("ns-p", "前缀X项2", r#""zh_other""#).unwrap();
        store.plugin_kv_set("ns-p", "Case/1", r#""upper""#).unwrap();
        store.plugin_kv_set("ns-p", "case/1", r#""lower""#).unwrap();

        assert_eq!(
            store.plugin_kv_list_prefix("ns-p", "a%b/").unwrap(),
            vec![
                ("a%b/1".to_string(), r#""p1""#.to_string()),
                ("a%b/2".to_string(), r#""p2""#.to_string()),
            ]
        );
        assert_eq!(
            store.plugin_kv_list_prefix("ns-p", "c_d/").unwrap(),
            vec![("c_d/1".to_string(), r#""u1""#.to_string())]
        );
        assert_eq!(
            store.plugin_kv_list_prefix("ns-p", "e\\f/").unwrap(),
            vec![("e\\f/1".to_string(), r#""slash""#.to_string())]
        );
        assert_eq!(
            store.plugin_kv_list_prefix("ns-p", "前缀:").unwrap(),
            vec![("前缀:项1".to_string(), r#""zh1""#.to_string())]
        );
        assert_eq!(
            store.plugin_kv_list_prefix("ns-p", "case/").unwrap(),
            vec![("case/1".to_string(), r#""lower""#.to_string())]
        );
        assert_eq!(store.plugin_kv_list_prefix("ns-p", "").unwrap().len(), 10);

        // 同名同前缀跨命名空间查询隔离
        store.plugin_kv_set("ns-b", "a%b/1", r#""other_ns""#).unwrap();
        assert_eq!(
            store.plugin_kv_list_prefix("ns-p", "a%b/").unwrap(),
            vec![
                ("a%b/1".to_string(), r#""p1""#.to_string()),
                ("a%b/2".to_string(), r#""p2""#.to_string()),
            ]
        );
        assert_eq!(
            store.plugin_kv_list_prefix("ns-b", "a%b/").unwrap(),
            vec![("a%b/1".to_string(), r#""other_ns""#.to_string())]
        );

        // 单键删除返回值区分存在与否
        assert!(store.plugin_kv_delete("ns-a", "k1").unwrap());
        assert!(!store.plugin_kv_delete("ns-a", "k1").unwrap());
        assert_eq!(store.plugin_kv_get("ns-a", "k1").unwrap(), None);
        assert_eq!(
            store.plugin_kv_get("ns-b", "k1").unwrap().as_deref(),
            Some(r#"{"v":2}"#)
        );

        // 删除命名空间清理不影响其他命名空间
        assert_eq!(store.plugin_kv_delete_namespace("ns-p").unwrap(), 10);
        assert_eq!(store.plugin_kv_delete_namespace("ns-p").unwrap(), 0);
        assert_eq!(store.plugin_kv_list_prefix("ns-p", "").unwrap(), vec![]);
        assert_eq!(
            store.plugin_kv_get("ns-b", "k1").unwrap().as_deref(),
            Some(r#"{"v":2}"#)
        );
    }

    #[test]
    fn plugin_configs_roundtrip_update_and_delete() {
        let store = Store::open_in_memory().unwrap();

        assert_eq!(store.plugin_config_get("npm", "jira").unwrap(), None);
        store
            .plugin_config_set("npm", "jira", r#"{"baseUrl":"https://a.example"}"#)
            .unwrap();
        store
            .plugin_config_set("github", "jira", r#"{"baseUrl":"https://b.example"}"#)
            .unwrap();

        assert_eq!(
            store.plugin_config_get("npm", "jira").unwrap().as_deref(),
            Some(r#"{"baseUrl":"https://a.example"}"#)
        );
        assert_eq!(
            store.plugin_config_get("github", "jira").unwrap().as_deref(),
            Some(r#"{"baseUrl":"https://b.example"}"#)
        );

        // 覆盖更新
        store
            .plugin_config_set("npm", "jira", r#"{"baseUrl":"https://a2.example"}"#)
            .unwrap();
        assert_eq!(
            store.plugin_config_get("npm", "jira").unwrap().as_deref(),
            Some(r#"{"baseUrl":"https://a2.example"}"#)
        );

        // 删除返回 bool 且仅删除目标来源插件
        assert!(store.plugin_config_delete("npm", "jira").unwrap());
        assert!(!store.plugin_config_delete("npm", "jira").unwrap());
        assert_eq!(store.plugin_config_get("npm", "jira").unwrap(), None);
        assert_eq!(
            store.plugin_config_get("github", "jira").unwrap().as_deref(),
            Some(r#"{"baseUrl":"https://b.example"}"#)
        );
    }

    #[test]
    fn plugin_kv_set_with_limit_enforces_limit_atomically_and_allows_overwrite() {
        use std::sync::Barrier;
        use std::thread;

        let store = Arc::new(Store::open_in_memory().unwrap());
        let max_keys = 16usize;
        let thread_count = 12usize;
        let barrier = Arc::new(Barrier::new(thread_count));

        // 12 个线程并发各写入 8 个不同新键（共 96 个），原子上限必须保证严格 <= 16
        let handles: Vec<_> = (0..thread_count)
            .map(|t| {
                let s = store.clone();
                let b = barrier.clone();
                thread::spawn(move || {
                    b.wait();
                    let mut ok_count = 0usize;
                    for i in 0..8 {
                        if s.plugin_kv_set_with_limit(
                            "ns-limit",
                            &format!("t{t}-k{i}"),
                            r#"{"v":1}"#,
                            max_keys,
                        )
                        .unwrap()
                        {
                            ok_count += 1;
                        }
                    }
                    ok_count
                })
            })
            .collect();
        let total_ok: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
        assert_eq!(total_ok, max_keys);
        let stored = store.plugin_kv_list_prefix("ns-limit", "").unwrap();
        assert_eq!(stored.len(), max_keys);

        // 已满时覆盖既有键必须允许，插入新键必须返回 false
        let existing_key = stored[0].0.clone();
        assert!(store
            .plugin_kv_set_with_limit("ns-limit", &existing_key, r#"{"v":2}"#, max_keys)
            .unwrap());
        assert_eq!(
            store.plugin_kv_get("ns-limit", &existing_key).unwrap().as_deref(),
            Some(r#"{"v":2}"#)
        );
        assert!(!store
            .plugin_kv_set_with_limit("ns-limit", "overflow", r#"{"v":3}"#, max_keys)
            .unwrap());
        assert_eq!(store.plugin_kv_get("ns-limit", "overflow").unwrap(), None);

        // 删除 1 个键后即可再次新增
        assert!(store.plugin_kv_delete("ns-limit", &existing_key).unwrap());
        assert!(store
            .plugin_kv_set_with_limit("ns-limit", "refilled", r#"{"v":4}"#, max_keys)
            .unwrap());
        assert_eq!(store.plugin_kv_list_prefix("ns-limit", "").unwrap().len(), max_keys);
    }

    #[test]
    fn plugin_kv_set_with_limit_uses_immediate_tx_avoiding_cross_connection_busy() {
        use std::thread;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("plugin_kv_immediate.db");
        let store1 = Store::open(&db_path).unwrap();
        let store2 = Store::open(&db_path).unwrap();
        // 配置 busy_timeout：IMMEDIATE 事务在 BEGIN IMMEDIATE 阶段等待写锁释放，不会触发读升写 SQLITE_BUSY
        store2
            .conn
            .lock()
            .unwrap()
            .busy_timeout(Duration::from_secs(5))
            .unwrap();

        // 场景 A：连接 1 持写锁插入第 1 条记录且未提交（max_keys = 2），连接 2 并发写入第 2 条记录
        {
            let mut conn1 = store1.conn.lock().unwrap();
            let tx1 = conn1
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            tx1.execute(
                "INSERT INTO plugin_kv (namespace, key, value_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params!["ns-cross", "k1", r#"{"v":1}"#, "2026-01-01T00:00:00Z"],
            )
            .unwrap();

            let s2 = store2.clone();
            let handle = thread::spawn(move || {
                s2.plugin_kv_set_with_limit("ns-cross", "k2", r#"{"v":2}"#, 2)
            });

            // 留出窗口让连接 2 进入事务：若为 DEFERRED 会先读后写立即 SQLITE_BUSY；若为 IMMEDIATE 则等待提交
            thread::sleep(Duration::from_millis(80));
            tx1.commit().unwrap();
            drop(conn1);

            let inserted = handle
                .join()
                .expect("并发线程不应 panic")
                .expect("IMMEDIATE 事务等待写锁后应成功提交，绝不触发 SQLITE_BUSY");
            assert!(inserted);
        }
        assert_eq!(store1.plugin_kv_list_prefix("ns-cross", "").unwrap().len(), 2);

        // 场景 B：连接 1 持写锁写满上限（max_keys = 1），连接 2 等待后看到最新计数并干净返回 Ok(false)
        {
            let mut conn1 = store1.conn.lock().unwrap();
            let tx1 = conn1
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .unwrap();
            tx1.execute(
                "INSERT INTO plugin_kv (namespace, key, value_json, updated_at)
                 VALUES (?1, ?2, ?3, ?4)",
                params!["ns-cap", "k1", r#"{"v":1}"#, "2026-01-01T00:00:00Z"],
            )
            .unwrap();

            let s2 = store2.clone();
            let handle = thread::spawn(move || {
                s2.plugin_kv_set_with_limit("ns-cap", "k2", r#"{"v":2}"#, 1)
            });

            thread::sleep(Duration::from_millis(80));
            tx1.commit().unwrap();
            drop(conn1);

            let inserted = handle
                .join()
                .expect("并发线程不应 panic")
                .expect("IMMEDIATE 事务等待后应干净判断上限，绝不触发 SQLITE_BUSY");
            assert!(!inserted, "已达 max_keys 上限时应返回 Ok(false)");
        }
        assert_eq!(store1.plugin_kv_list_prefix("ns-cap", "").unwrap().len(), 1);
    }

    #[test]
    fn worktree_legacy_migration_and_crud_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_worktree.db");

        // 模拟旧版本数据库：缺少 workspaces.worktree_config_json、flows.worktree_* 四列以及 app_settings 表
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    root_path TEXT NOT NULL UNIQUE,
                    default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                    max_concurrency INTEGER NOT NULL DEFAULT 3,
                    created_at TEXT NOT NULL
                );
                INSERT INTO workspaces (id, name, root_path, default_runtime, max_concurrency, created_at)
                VALUES ('ws-legacy', 'LegacyProj', '/tmp/legacy-proj', 'claude-code', 2, '2026-01-01T00:00:00Z');
                CREATE TABLE flows (
                    flow_id TEXT PRIMARY KEY,
                    workspace_id TEXT NOT NULL,
                    workflow_id TEXT NOT NULL,
                    workflow_name TEXT NOT NULL,
                    workflow_version TEXT NOT NULL,
                    status TEXT NOT NULL,
                    workflow_yaml TEXT NOT NULL,
                    inputs_json TEXT NOT NULL,
                    orchestrator_session_id TEXT,
                    active_node_key TEXT,
                    total_reworks INTEGER NOT NULL DEFAULT 0,
                    total_human_turns INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL,
                    updated_at TEXT NOT NULL
                );
                INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, created_at, updated_at)
                VALUES ('flow-old', 'ws-legacy', 'wf', 'WF', '1.0.0', 'completed', '', '{}', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z');",
            )
            .unwrap();
        }

        // 幂等迁移打开（连续打开两次确认幂等）
        let _first_open = Store::open(&db_path).unwrap();
        let store = Store::open(&db_path).unwrap();

        // 验证旧工作空间获得默认 Worktree 配置
        let ws = store.get_workspace("ws-legacy").unwrap().unwrap();
        assert_eq!(ws.worktree_config.branch_template, "zf/{slug}");
        assert_eq!(ws.worktree_config.setup_timeout_secs, 300);
        assert!(ws.worktree_config.shared_directories.is_empty());

        // 更新项目级 Worktree 配置
        let custom_cfg = WorkspaceWorktreeConfig {
            default_base_branch: Some("develop".into()),
            branch_template: "feat/{issue}-{slug}".into(),
            shared_directories: vec!["node_modules".into(), ".cache".into()],
            copy_paths: vec![".env.local".into()],
            setup_command: Some("pnpm install".into()),
            setup_timeout_secs: 600,
        };
        store
            .update_workspace_worktree_config("ws-legacy", &custom_cfg)
            .unwrap();
        let ws_updated = store.get_workspace("ws-legacy").unwrap().unwrap();
        assert_eq!(ws_updated.worktree_config, custom_cfg);
        assert!(matches!(
            store.update_workspace_worktree_config("ws-nonexistent", &custom_cfg),
            Err(StoreError::NotFound(_))
        ));

        // 验证旧会话的 4 个 worktree 字段平滑为 None
        let old_flow = store.get_flow("flow-old").unwrap();
        assert_eq!(old_flow.worktree_path, None);
        assert_eq!(old_flow.worktree_branch, None);
        assert_eq!(old_flow.worktree_base, None);
        assert_eq!(old_flow.worktree_state, None);

        // 创建真实子目录测试 worktree 绑定更新与路径反查
        let wt_dir = dir.path().join("wt-auth");
        std::fs::create_dir_all(&wt_dir).unwrap();
        let wt_str = wt_dir.display().to_string();

        store
            .update_flow_worktree(
                "flow-old",
                Some(&wt_str),
                Some("zf/auth"),
                Some("main"),
                Some("preparing"),
            )
            .unwrap();
        let bound = store.get_flow("flow-old").unwrap();
        assert_eq!(bound.worktree_path.as_deref(), Some(wt_str.as_str()));
        assert_eq!(bound.worktree_branch.as_deref(), Some("zf/auth"));
        assert_eq!(bound.worktree_base.as_deref(), Some("main"));
        assert_eq!(bound.worktree_state.as_deref(), Some("preparing"));

        // 再插入一条绑定同一 Worktree 的会话，验证按路径反查与末尾斜杠容错
        let now = Utc::now().to_rfc3339();
        store
            .insert_flow(&FlowRecord {
                flow_id: "flow-new".into(),
                workspace_id: "ws-legacy".into(),
                workflow_id: "plain-chat".into(),
                workflow_name: "普通对话".into(),
                workflow_version: "1.0.0".into(),
                status: "running".into(),
                workflow_yaml: String::new(),
                inputs_json: "{}".into(),
                session_title: Some("认证改造".into()),
                orchestrator_session_id: None,
                active_node_key: None,
                total_reworks: 0,
                total_human_turns: 0,
                worktree_path: Some(wt_str.clone()),
                worktree_branch: Some("zf/auth".into()),
                worktree_base: Some("main".into()),
                worktree_state: Some("ready".into()),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();

        let with_trailing = format!("{wt_str}/");
        let matched = store.list_flows_by_worktree_path(&with_trailing).unwrap();
        assert_eq!(matched.len(), 2);
        assert!(matched.iter().any(|f| f.flow_id == "flow-old"));
        assert!(matched.iter().any(|f| f.flow_id == "flow-new"));

        // 解除绑定后不再出现在按路径查询结果中
        store
            .update_flow_worktree("flow-old", None, None, None, None)
            .unwrap();
        let matched_after = store.list_flows_by_worktree_path(&wt_str).unwrap();
        assert_eq!(matched_after.len(), 1);
        assert_eq!(matched_after[0].flow_id, "flow-new");

        // 全局 app_settings 读写与覆盖
        assert_eq!(
            store.get_app_setting("worktree_global_settings").unwrap(),
            None
        );
        store
            .set_app_setting(
                "worktree_global_settings",
                r#"{"root_dir":"/custom/wt","show_external_worktrees":false}"#,
            )
            .unwrap();
        assert_eq!(
            store
                .get_app_setting("worktree_global_settings")
                .unwrap()
                .as_deref(),
            Some(r#"{"root_dir":"/custom/wt","show_external_worktrees":false}"#)
        );
        store
            .set_app_setting(
                "worktree_global_settings",
                r#"{"root_dir":null,"show_external_worktrees":true}"#,
            )
            .unwrap();
        assert_eq!(
            store
                .get_app_setting("worktree_global_settings")
                .unwrap()
                .as_deref(),
            Some(r#"{"root_dir":null,"show_external_worktrees":true}"#)
        );
    }
}

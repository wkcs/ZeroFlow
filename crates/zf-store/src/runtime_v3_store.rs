//! 多运行时适配 v3 存储扩展：原生子代理追踪、会话级权限授权、CAS 审批裁决与会话运行选项更新。

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use zf_contracts::model::{ApprovalStatus, ApprovalVerdict};
use zf_contracts::model_catalog::SYNTHETIC_OPTION_PREFIX;
use zf_contracts::reasoning::canonical_model_memory_key;

use crate::store::{
    FlowRecord, RuntimeHandleEntry, SessionRuntimeBindingRecord, Store, StoreError,
};

/// 为 `FlowRecord` 提供与 SQLite 表默认列一致的默认值，避免调用方和测试夹具重复手写大量可选空字段。
impl Default for FlowRecord {
    fn default() -> Self {
        Self {
            flow_id: String::new(),
            workspace_id: String::new(),
            workflow_id: String::new(),
            workflow_name: String::new(),
            workflow_version: String::new(),
            status: "pending".to_string(),
            workflow_yaml: String::new(),
            inputs_json: "{}".to_string(),
            session_title: None,
            orchestrator_session_id: None,
            active_node_key: None,
            total_reworks: 0,
            total_human_turns: 0,
            worktree_path: None,
            worktree_branch: None,
            worktree_base: None,
            worktree_state: None,
            permission_mode: None,
            interaction_mode: "default".to_string(),
            reasoning_effort: None,
            extra_options: BTreeMap::new(),
            created_at: String::new(),
            updated_at: String::new(),
        }
    }
}

/// 为 `RuntimeHandleEntry` 提供默认值，便于结构化初始化并避免扩展可选字段时大面积修改调用点。
impl Default for RuntimeHandleEntry {
    fn default() -> Self {
        Self {
            vendor_session_id: String::new(),
            synced_transcript_id: 0,
            model_id: None,
            bound_at: String::new(),
            last_input_tokens: None,
            account_fingerprint: None,
            agent_id: None,
            context_usage: None,
            auto_compaction_enabled: None,
            queue_steering_mode: None,
            queue_followup_mode: None,
            staged_rewind: None,
        }
    }
}

/// 持久化于会话运行时句柄中的原生上下文占用快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredContextUsage {
    pub used_tokens: u64,
    pub context_window: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_window: Option<u64>,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakdown_json: Option<String>,
    pub updated_at: String,
}

/// 两阶段原生回滚的持久化暂存状态（供支持 `stage/unrevert/commit` 的运行时跨重启恢复）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedRewindState {
    pub target_transcript_id: i64,
    pub checkpoint_id: String,
    pub revert_files: bool,
    pub staged_at: String,
}

/// 持久化于 `transcript_items.metadata_json.native_checkpoint` 的运行时原生回滚/分叉锚点。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredNativeCheckpoint {
    pub runtime_id: String,
    pub checkpoint_id: String,
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<u32>,
    #[serde(default)]
    pub includes_files: bool,
}

/// 持久化于 `turn_diffs` 表的运行时原生轮次/会话 Diff 快照记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnDiffRecord {
    pub flow_id: String,
    pub scope_key: String,
    pub turn_id: String,
    pub runtime_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unified_diff: Option<String>,
    /// 对应 `FileDiffEntry` 数组的 JSON 字符串。
    pub files_json: String,
    #[serde(default)]
    pub is_cumulative: bool,
    pub updated_at: String,
}

/// 对 `RuntimeHandleEntry` 中 v3 扩展状态的局部补丁（仅用于进程内更新，不参与序列化）：
/// - `None`：保持既有值不变；
/// - `Some(Some(v))`：写入新值；
/// - `Some(None)`：显式清空为 `None`。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RuntimeHandleV3Patch {
    pub context_usage: Option<Option<StoredContextUsage>>,
    pub auto_compaction_enabled: Option<Option<bool>>,
    pub queue_steering_mode: Option<Option<String>>,
    pub queue_followup_mode: Option<Option<String>>,
    pub staged_rewind: Option<Option<StagedRewindState>>,
}

/// 原生子代理执行记录（对应 `subagent_runs` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentRunRecord {
    pub subagent_id: String,
    pub flow_id: String,
    pub parent_turn_id: String,
    pub parent_subagent_id: Option<String>,
    pub parent_call_id: Option<String>,
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub title: String,
    pub description: Option<String>,
    pub role_label: Option<String>,
    pub status: String,
    pub current_action: Option<String>,
    pub summary: Option<String>,
    pub error: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub tool_calls_count: u32,
    pub started_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
}

impl SubagentRunRecord {
    /// 创建一条处于 `running` 初始状态的原生子代理记录。
    pub fn new_running(
        subagent_id: impl Into<String>,
        flow_id: impl Into<String>,
        parent_turn_id: impl Into<String>,
        runtime_id: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        let now = Utc::now().to_rfc3339();
        Self {
            subagent_id: subagent_id.into(),
            flow_id: flow_id.into(),
            parent_turn_id: parent_turn_id.into(),
            parent_subagent_id: None,
            parent_call_id: None,
            runtime_id: runtime_id.into(),
            model_id: None,
            reasoning_effort: None,
            title: title.into(),
            description: None,
            role_label: None,
            status: "running".to_string(),
            current_action: None,
            summary: None,
            error: None,
            input_tokens: 0,
            output_tokens: 0,
            tool_calls_count: 0,
            started_at: now.clone(),
            updated_at: now,
            finished_at: None,
        }
    }
}

/// 会话级权限授权记忆记录（对应 `session_permission_grants` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPermissionGrantRecord {
    pub id: i64,
    pub flow_id: String,
    pub grant_key: String,
    pub tool_name: String,
    pub scope: String,
    pub created_at: String,
}

/// 按规范 `modelId` 持久化的运行时选项偏好记忆记录（对应 `model_option_preferences` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOptionPreferenceRecord {
    pub runtime_id: String,
    pub canonical_model_id: String,
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub extra_options: BTreeMap<String, String>,
    pub updated_at: String,
}

/// 幂等迁移 `flows` 表的 v3 运行选项列并创建 `model_option_preferences` 表。
pub(crate) fn ensure_flow_v3_schema(
    conn: &Connection,
    existing_cols: &[String],
) -> Result<(), StoreError> {
    let migrations = [
        (
            "permission_mode",
            "ALTER TABLE flows ADD COLUMN permission_mode TEXT",
        ),
        (
            "interaction_mode",
            "ALTER TABLE flows ADD COLUMN interaction_mode TEXT NOT NULL DEFAULT 'default'",
        ),
        (
            "reasoning_effort",
            "ALTER TABLE flows ADD COLUMN reasoning_effort TEXT",
        ),
        (
            "extra_options_json",
            "ALTER TABLE flows ADD COLUMN extra_options_json TEXT NOT NULL DEFAULT '{}'",
        ),
    ];
    for (col_name, sql) in migrations {
        if !existing_cols.iter().any(|c| c == col_name) {
            conn.execute(sql, [])?;
        }
    }
    conn.execute(
        "CREATE TABLE IF NOT EXISTS model_option_preferences (
            runtime_id TEXT NOT NULL,
            canonical_model_id TEXT NOT NULL,
            reasoning_effort TEXT,
            extra_options_json TEXT NOT NULL DEFAULT '{}',
            updated_at TEXT NOT NULL,
            PRIMARY KEY (runtime_id, canonical_model_id)
        )",
        [],
    )?;
    conn.execute(
        "CREATE TABLE IF NOT EXISTS turn_diffs (
            flow_id TEXT NOT NULL,
            scope_key TEXT NOT NULL,
            turn_id TEXT NOT NULL,
            runtime_id TEXT NOT NULL,
            unified_diff TEXT,
            files_json TEXT NOT NULL,
            is_cumulative INTEGER NOT NULL DEFAULT 0,
            updated_at TEXT NOT NULL,
            PRIMARY KEY (flow_id, scope_key, turn_id)
        )",
        [],
    )?;
    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_turn_diffs_flow_scope ON turn_diffs(flow_id, scope_key, updated_at)",
        [],
    )?;
    Ok(())
}

/// 清洗扩展运行时选项：去除 `__zf_*` 合成键以及空白键/值，防止污染底层插件与持久化层。
pub(crate) fn sanitize_extra_options(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut cleaned = BTreeMap::new();
    for (k, v) in raw {
        let key = k.trim();
        let val = v.trim();
        if key.is_empty() || val.is_empty() || key.starts_with(SYNTHETIC_OPTION_PREFIX) {
            continue;
        }
        cleaned.insert(key.to_string(), val.to_string());
    }
    cleaned
}

/// 清洗并序列化扩展运行时选项为 JSON 字符串。
pub(crate) fn serialize_extra_options(raw: &BTreeMap<String, String>) -> Result<String, StoreError> {
    Ok(serde_json::to_string(&sanitize_extra_options(raw))?)
}

/// 安全反序列化并清洗扩展运行时选项 JSON；为空或损坏时回退为空映射，绝不崩溃。
pub(crate) fn parse_extra_options_json(raw: Option<&str>) -> BTreeMap<String, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return BTreeMap::new();
    };
    let parsed = serde_json::from_str::<BTreeMap<String, String>>(s).unwrap_or_default();
    sanitize_extra_options(&parsed)
}

fn row_to_model_option_preference(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<ModelOptionPreferenceRecord> {
    let extra_json: Option<String> = row.get(3)?;
    Ok(ModelOptionPreferenceRecord {
        runtime_id: row.get(0)?,
        canonical_model_id: row.get(1)?,
        reasoning_effort: row.get(2)?,
        extra_options: parse_extra_options_json(extra_json.as_deref()),
        updated_at: row.get(4)?,
    })
}

const TURN_DIFF_SELECT_COLS: &str =
    "flow_id, scope_key, turn_id, runtime_id, unified_diff, files_json, is_cumulative, updated_at";

fn row_to_turn_diff_with_rowid(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(i64, TurnDiffRecord)> {
    Ok((
        row.get(0)?,
        TurnDiffRecord {
            flow_id: row.get(1)?,
            scope_key: row.get(2)?,
            turn_id: row.get(3)?,
            runtime_id: row.get(4)?,
            unified_diff: row.get(5)?,
            files_json: row.get(6)?,
            is_cumulative: row.get::<_, i64>(7)? != 0,
            updated_at: row.get(8)?,
        },
    ))
}

/// 解析 RFC3339 时间戳为 UTC 瞬间；用于构造严格全序排序键与阈值比较。
fn parse_rfc3339_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// 校验并归一化 `turn_diffs.files_json`：空串回退为 `"[]"`，非合法 JSON 数组直接拒绝。
fn validate_turn_diff_files_json(raw: &str) -> Result<String, StoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok("[]".to_string());
    }
    let parsed: serde_json::Value = serde_json::from_str(trimmed)?;
    if !parsed.is_array() {
        return Err(StoreError::Serde(serde::de::Error::custom(
            "turn_diffs.files_json 必须为 JSON 数组",
        )));
    }
    Ok(trimmed.to_string())
}

/// 从 `transcript_items.metadata_json` 安全提取 `native_checkpoint` 对象。
fn extract_native_checkpoint(metadata_json: &str) -> Option<StoredNativeCheckpoint> {
    let parsed: serde_json::Value = serde_json::from_str(metadata_json).ok()?;
    let cp_val = parsed.as_object()?.get("native_checkpoint")?;
    if cp_val.is_null() {
        return None;
    }
    serde_json::from_value::<StoredNativeCheckpoint>(cp_val.clone()).ok()
}

/// 在事务内按批删除指定 `(flow_id, scope_key)` 下的 `turn_id` 列表。
fn delete_turn_diffs_by_ids_conn(
    conn: &Connection,
    flow_id: &str,
    scope_key: &str,
    turn_ids: &[String],
) -> Result<usize, StoreError> {
    let deduped: Vec<&str> = turn_ids
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if deduped.is_empty() {
        return Ok(0);
    }
    let mut total_deleted = 0usize;
    for chunk in deduped.chunks(500) {
        let placeholders = (0..chunk.len())
            .map(|idx| format!("?{}", idx + 3))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "DELETE FROM turn_diffs WHERE flow_id = ?1 AND scope_key = ?2 AND turn_id IN ({placeholders})"
        );
        let mut bind_values: Vec<&dyn rusqlite::ToSql> = Vec::with_capacity(chunk.len() + 2);
        bind_values.push(&flow_id);
        bind_values.push(&scope_key);
        for tid in chunk {
            bind_values.push(tid);
        }
        total_deleted += conn.execute(&sql, rusqlite::params_from_iter(bind_values))?;
    }
    Ok(total_deleted)
}

const SUBAGENT_RUN_SELECT_COLS: &str = "subagent_id, flow_id, parent_turn_id, parent_subagent_id, parent_call_id, runtime_id, model_id, reasoning_effort, title, description, role_label, status, current_action, summary, error, input_tokens, output_tokens, tool_calls_count, started_at, updated_at, finished_at";

fn norm_opt(opt: Option<&str>) -> Option<&str> {
    opt.map(str::trim).filter(|s| !s.is_empty())
}

fn cross_flow_error(msg: String) -> StoreError {
    StoreError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, msg),
    )))
}

fn row_to_subagent_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<SubagentRunRecord> {
    Ok(SubagentRunRecord {
        subagent_id: row.get(0)?,
        flow_id: row.get(1)?,
        parent_turn_id: row.get(2)?,
        parent_subagent_id: row.get(3)?,
        parent_call_id: row.get(4)?,
        runtime_id: row.get(5)?,
        model_id: row.get(6)?,
        reasoning_effort: row.get(7)?,
        title: row.get(8)?,
        description: row.get(9)?,
        role_label: row.get(10)?,
        status: row.get(11)?,
        current_action: row.get(12)?,
        summary: row.get(13)?,
        error: row.get(14)?,
        input_tokens: row.get::<_, i64>(15)?.max(0) as u64,
        output_tokens: row.get::<_, i64>(16)?.max(0) as u64,
        tool_calls_count: u32::try_from(row.get::<_, i64>(17)?.max(0)).unwrap_or(u32::MAX),
        started_at: row.get(18)?,
        updated_at: row.get(19)?,
        finished_at: row.get(20)?,
    })
}

fn get_subagent_run_conn(
    conn: &Connection,
    subagent_id: &str,
) -> Result<Option<SubagentRunRecord>, StoreError> {
    let sql = format!("SELECT {SUBAGENT_RUN_SELECT_COLS} FROM subagent_runs WHERE subagent_id = ?1");
    conn.query_row(&sql, params![subagent_id], row_to_subagent_run)
        .optional()
        .map_err(StoreError::from)
}

fn upsert_subagent_run_conn(conn: &Connection, rec: &SubagentRunRecord) -> Result<(), StoreError> {
    let existing_flow_id: Option<String> = conn
        .query_row(
            "SELECT flow_id FROM subagent_runs WHERE subagent_id = ?1",
            params![rec.subagent_id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(owner_flow_id) = existing_flow_id {
        if owner_flow_id != rec.flow_id {
            return Err(cross_flow_error(format!(
                "subagent_id {} 已归属会话 {}，拒绝被会话 {} 覆盖",
                rec.subagent_id, owner_flow_id, rec.flow_id
            )));
        }
    }

    conn.execute(
        "INSERT INTO subagent_runs (
            subagent_id, flow_id, parent_turn_id, parent_subagent_id, parent_call_id,
            runtime_id, model_id, reasoning_effort, title, description, role_label,
            status, current_action, summary, error, input_tokens, output_tokens,
            tool_calls_count, started_at, updated_at, finished_at
         ) VALUES (
            ?1, ?2, ?3, ?4, ?5,
            ?6, ?7, ?8, ?9, ?10, ?11,
            ?12, ?13, ?14, ?15, ?16, ?17,
            ?18, ?19, ?20, ?21
         )
         ON CONFLICT(subagent_id) DO UPDATE SET
            parent_turn_id = excluded.parent_turn_id,
            parent_subagent_id = excluded.parent_subagent_id,
            parent_call_id = excluded.parent_call_id,
            runtime_id = excluded.runtime_id,
            model_id = excluded.model_id,
            reasoning_effort = excluded.reasoning_effort,
            title = excluded.title,
            description = excluded.description,
            role_label = excluded.role_label,
            status = excluded.status,
            current_action = excluded.current_action,
            summary = excluded.summary,
            error = excluded.error,
            input_tokens = excluded.input_tokens,
            output_tokens = excluded.output_tokens,
            tool_calls_count = excluded.tool_calls_count,
            started_at = CASE WHEN TRIM(excluded.started_at) <> '' AND (TRIM(subagent_runs.started_at) = '' OR excluded.started_at < subagent_runs.started_at) THEN excluded.started_at ELSE subagent_runs.started_at END,
            updated_at = excluded.updated_at,
            finished_at = excluded.finished_at
         WHERE subagent_runs.flow_id = excluded.flow_id",
        params![
            rec.subagent_id,
            rec.flow_id,
            rec.parent_turn_id,
            rec.parent_subagent_id,
            rec.parent_call_id,
            rec.runtime_id,
            rec.model_id,
            rec.reasoning_effort,
            rec.title,
            rec.description,
            rec.role_label,
            rec.status,
            rec.current_action,
            rec.summary,
            rec.error,
            i64::try_from(rec.input_tokens).unwrap_or(i64::MAX),
            i64::try_from(rec.output_tokens).unwrap_or(i64::MAX),
            i64::from(rec.tool_calls_count),
            rec.started_at,
            rec.updated_at,
            rec.finished_at,
        ],
    )?;
    Ok(())
}

fn earliest_timestamp(a: &str, b: &str) -> String {
    let a_trimmed = a.trim();
    let b_trimmed = b.trim();
    if a_trimmed.is_empty() {
        return b.to_string();
    }
    if b_trimmed.is_empty() {
        return a.to_string();
    }
    match (
        chrono::DateTime::parse_from_rfc3339(a_trimmed),
        chrono::DateTime::parse_from_rfc3339(b_trimmed),
    ) {
        (Ok(da), Ok(db)) => {
            if db < da {
                b.to_string()
            } else {
                a.to_string()
            }
        }
        _ => {
            if b_trimmed < a_trimmed {
                b.to_string()
            } else {
                a.to_string()
            }
        }
    }
}

fn subagent_status_priority(status: &str) -> u8 {
    match status {
        "completed" | "failed" | "stopped" => 3,
        "parked" => 2,
        "waiting" | "running" => 1,
        _ => 0,
    }
}

fn parse_approval_status_str(raw: &str) -> Result<ApprovalStatus, StoreError> {
    let trimmed = raw.trim();
    if trimmed.starts_with('"') {
        serde_json::from_str::<ApprovalStatus>(trimmed).map_err(StoreError::Serde)
    } else {
        let quoted = serde_json::to_string(trimmed)?;
        serde_json::from_str::<ApprovalStatus>(&quoted).map_err(StoreError::Serde)
    }
}

fn merge_subagent_fields(
    canonical: &SubagentRunRecord,
    fallback: &SubagentRunRecord,
) -> SubagentRunRecord {
    let started_at = earliest_timestamp(&canonical.started_at, &fallback.started_at);
    let status = if subagent_status_priority(&fallback.status)
        > subagent_status_priority(&canonical.status)
    {
        fallback.status.clone()
    } else {
        canonical.status.clone()
    };
    let mut parent_subagent_id = canonical
        .parent_subagent_id
        .clone()
        .or_else(|| fallback.parent_subagent_id.clone());
    if parent_subagent_id.as_deref() == Some(canonical.subagent_id.as_str()) {
        parent_subagent_id = None;
    }
    SubagentRunRecord {
        subagent_id: canonical.subagent_id.clone(),
        flow_id: canonical.flow_id.clone(),
        parent_turn_id: if canonical.parent_turn_id.trim().is_empty() {
            fallback.parent_turn_id.clone()
        } else {
            canonical.parent_turn_id.clone()
        },
        parent_subagent_id,
        parent_call_id: canonical
            .parent_call_id
            .clone()
            .or_else(|| fallback.parent_call_id.clone()),
        runtime_id: if canonical.runtime_id.trim().is_empty() {
            fallback.runtime_id.clone()
        } else {
            canonical.runtime_id.clone()
        },
        model_id: canonical
            .model_id
            .clone()
            .or_else(|| fallback.model_id.clone()),
        reasoning_effort: canonical
            .reasoning_effort
            .clone()
            .or_else(|| fallback.reasoning_effort.clone()),
        title: if canonical.title.trim().is_empty() {
            fallback.title.clone()
        } else {
            canonical.title.clone()
        },
        description: canonical
            .description
            .clone()
            .or_else(|| fallback.description.clone()),
        role_label: canonical
            .role_label
            .clone()
            .or_else(|| fallback.role_label.clone()),
        status,
        current_action: canonical
            .current_action
            .clone()
            .or_else(|| fallback.current_action.clone()),
        summary: canonical
            .summary
            .clone()
            .or_else(|| fallback.summary.clone()),
        error: canonical.error.clone().or_else(|| fallback.error.clone()),
        input_tokens: canonical.input_tokens.max(fallback.input_tokens),
        output_tokens: canonical.output_tokens.max(fallback.output_tokens),
        tool_calls_count: canonical.tool_calls_count.max(fallback.tool_calls_count),
        started_at,
        updated_at: canonical.updated_at.clone(),
        finished_at: canonical
            .finished_at
            .clone()
            .or_else(|| fallback.finished_at.clone()),
    }
}

impl Store {
    /// 更新会话的运行时选项；保留原签名并委托 `update_flow_runtime_options_full(..., None)` 以零破坏既有调用方。
    pub fn update_flow_runtime_options(
        &self,
        flow_id: &str,
        permission_mode: Option<&str>,
        interaction_mode: Option<&str>,
        reasoning_effort: Option<&str>,
    ) -> Result<(), StoreError> {
        self.update_flow_runtime_options_full(
            flow_id,
            permission_mode,
            interaction_mode,
            reasoning_effort,
            None,
        )
    }

    /// 完整更新会话运行时选项；`interaction_mode` 与 `extra_options` 为 `None` 时保留既有值，其余可空列为 `None` 时清空为 `NULL`。
    pub fn update_flow_runtime_options_full(
        &self,
        flow_id: &str,
        permission_mode: Option<&str>,
        interaction_mode: Option<&str>,
        reasoning_effort: Option<&str>,
        extra_options: Option<&BTreeMap<String, String>>,
    ) -> Result<(), StoreError> {
        let extra_json = match extra_options {
            Some(map) => Some(serialize_extra_options(map)?),
            None => None,
        };
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "UPDATE flows
             SET permission_mode = ?2,
                 interaction_mode = COALESCE(?3, interaction_mode),
                 reasoning_effort = ?4,
                 extra_options_json = COALESCE(?5, extra_options_json),
                 updated_at = ?6
             WHERE flow_id = ?1",
            params![
                flow_id,
                norm_opt(permission_mode),
                norm_opt(interaction_mode),
                norm_opt(reasoning_effort),
                extra_json,
                now,
            ],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("flow {flow_id}")));
        }
        Ok(())
    }

    /// 按规范 `modelId` 查询单条模型选项偏好记忆；浮动别名返回 `Ok(None)`。
    pub fn get_model_option_preference(
        &self,
        runtime_id: &str,
        raw_model_id: &str,
    ) -> Result<Option<ModelOptionPreferenceRecord>, StoreError> {
        let Some(rt) = norm_opt(Some(runtime_id)) else {
            return Ok(None);
        };
        let Some(canonical_model_id) = canonical_model_memory_key(raw_model_id) else {
            return Ok(None);
        };
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT runtime_id, canonical_model_id, reasoning_effort, extra_options_json, updated_at
             FROM model_option_preferences
             WHERE runtime_id = ?1 AND canonical_model_id = ?2",
            params![rt, canonical_model_id],
            row_to_model_option_preference,
        )
        .optional()
        .map_err(StoreError::from)
    }

    /// 列出模型选项偏好记忆；传入有效 `runtime_id` 时仅返回该运行时条目。
    pub fn list_model_option_preferences(
        &self,
        runtime_id: Option<&str>,
    ) -> Result<Vec<ModelOptionPreferenceRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut out = Vec::new();
        if let Some(rt) = norm_opt(runtime_id) {
            let mut stmt = conn.prepare(
                "SELECT runtime_id, canonical_model_id, reasoning_effort, extra_options_json, updated_at
                 FROM model_option_preferences
                 WHERE runtime_id = ?1
                 ORDER BY runtime_id, canonical_model_id",
            )?;
            let rows = stmt.query_map(params![rt], row_to_model_option_preference)?;
            for row in rows {
                out.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT runtime_id, canonical_model_id, reasoning_effort, extra_options_json, updated_at
                 FROM model_option_preferences
                 ORDER BY runtime_id, canonical_model_id",
            )?;
            let rows = stmt.query_map([], row_to_model_option_preference)?;
            for row in rows {
                out.push(row?);
            }
        }
        Ok(out)
    }

    /// 写入或更新模型选项偏好记忆；会自动规范化模型键并剥离 `__zf_*` 合成键，浮动别名返回 `Ok(None)` 且不落库。
    pub fn upsert_model_option_preference(
        &self,
        runtime_id: &str,
        raw_model_id: &str,
        reasoning_effort: Option<&str>,
        extra_options: &BTreeMap<String, String>,
    ) -> Result<Option<ModelOptionPreferenceRecord>, StoreError> {
        let Some(rt) = norm_opt(Some(runtime_id)) else {
            return Ok(None);
        };
        let Some(canonical_model_id) = canonical_model_memory_key(raw_model_id) else {
            return Ok(None);
        };
        let cleaned_extra = sanitize_extra_options(extra_options);
        let extra_json = serde_json::to_string(&cleaned_extra)?;
        let effort = norm_opt(reasoning_effort).map(str::to_string);
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO model_option_preferences (runtime_id, canonical_model_id, reasoning_effort, extra_options_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(runtime_id, canonical_model_id) DO UPDATE SET
                 reasoning_effort = excluded.reasoning_effort,
                 extra_options_json = excluded.extra_options_json,
                 updated_at = excluded.updated_at",
            params![rt, canonical_model_id, effort, extra_json, now],
        )?;
        Ok(Some(ModelOptionPreferenceRecord {
            runtime_id: rt.to_string(),
            canonical_model_id,
            reasoning_effort: effort,
            extra_options: cleaned_extra,
            updated_at: now,
        }))
    }

    /// 写入或更新一条原生子代理执行记录；禁止跨 `flow_id` 覆盖既有 `subagent_id`。
    pub fn upsert_subagent_run(&self, rec: &SubagentRunRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        upsert_subagent_run_conn(&conn, rec)
    }

    /// 在单事务内将临时子代理合并为规范子代理，并原子改写子代理引用与 `transcript_items.channel`。
    pub fn merge_provisional_subagent(
        &self,
        flow_id: &str,
        provisional_id: &str,
        canonical: &SubagentRunRecord,
    ) -> Result<(), StoreError> {
        if canonical.flow_id != flow_id {
            return Err(cross_flow_error(format!(
                "canonical subagent {} 所属会话 {} 与目标会话 {} 不一致",
                canonical.subagent_id, canonical.flow_id, flow_id
            )));
        }
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        let is_same_id = provisional_id == canonical.subagent_id;
        let prov = if is_same_id {
            None
        } else {
            get_subagent_run_conn(&tx, provisional_id)?
        };
        if let Some(ref p) = prov {
            if p.flow_id != flow_id {
                return Err(cross_flow_error(format!(
                    "临时 subagent_id {} 已归属会话 {}，拒绝在会话 {} 中合并",
                    provisional_id, p.flow_id, flow_id
                )));
            }
        }

        let existing_canon = get_subagent_run_conn(&tx, &canonical.subagent_id)?;
        if let Some(ref ec) = existing_canon {
            if ec.flow_id != flow_id {
                return Err(cross_flow_error(format!(
                    "规范 subagent_id {} 已归属会话 {}，拒绝在会话 {} 中合并",
                    canonical.subagent_id, ec.flow_id, flow_id
                )));
            }
        }

        let mut merged = canonical.clone();
        if let Some(ref ec) = existing_canon {
            merged = merge_subagent_fields(&merged, ec);
        }
        if let Some(ref p) = prov {
            merged = merge_subagent_fields(&merged, p);
        }
        if merged.parent_subagent_id.as_deref() == Some(canonical.subagent_id.as_str())
            || merged.parent_subagent_id.as_deref() == Some(provisional_id)
        {
            merged.parent_subagent_id = None;
        }
        let now = Utc::now().to_rfc3339();
        if merged.updated_at.trim().is_empty() {
            merged.updated_at = now.clone();
        }

        upsert_subagent_run_conn(&tx, &merged)?;

        if !is_same_id {
            // 将挂在临时 ID 下的嵌套子代理原子改挂到规范 ID（跳过自环）
            tx.execute(
                "UPDATE subagent_runs
                 SET parent_subagent_id = ?3, updated_at = ?4
                 WHERE flow_id = ?1 AND parent_subagent_id = ?2 AND subagent_id <> ?3",
                params![flow_id, provisional_id, canonical.subagent_id, now],
            )?;

            // 原子迁移子代理明细流通道，保持主对话通道不受影响
            let prov_channel = format!("subagent:{provisional_id}");
            let canonical_channel = format!("subagent:{}", canonical.subagent_id);
            tx.execute(
                "UPDATE transcript_items SET channel = ?3 WHERE flow_id = ?1 AND channel = ?2",
                params![flow_id, prov_channel, canonical_channel],
            )?;

            if prov.is_some() {
                tx.execute(
                    "DELETE FROM subagent_runs WHERE flow_id = ?1 AND subagent_id = ?2",
                    params![flow_id, provisional_id],
                )?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// 列出指定会话下的全部原生子代理记录，按启动时间升序返回。
    pub fn list_subagent_runs(&self, flow_id: &str) -> Result<Vec<SubagentRunRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let sql = format!(
            "SELECT {SUBAGENT_RUN_SELECT_COLS} FROM subagent_runs WHERE flow_id = ?1 ORDER BY started_at ASC, rowid ASC"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![flow_id], row_to_subagent_run)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// 将孤儿原生子代理收口为终态；仅更新 `running` 与 `waiting`，绝不触碰 `parked` 或已终态记录。
    pub fn finalize_orphaned_subagents(
        &self,
        flow_id: &str,
        turn_id: Option<&str>,
        status: &str,
        error: Option<&str>,
    ) -> Result<usize, StoreError> {
        let now = Utc::now().to_rfc3339();
        let turn_id = norm_opt(turn_id);
        let error = norm_opt(error);
        let conn = self.conn.lock().unwrap();
        let affected = if let Some(tid) = turn_id {
            conn.execute(
                "UPDATE subagent_runs
                 SET status = ?3,
                     current_action = NULL,
                     error = COALESCE(?4, error),
                     updated_at = ?5,
                     finished_at = COALESCE(finished_at, ?5)
                 WHERE flow_id = ?1
                   AND parent_turn_id = ?2
                   AND status IN ('running', 'waiting')",
                params![flow_id, tid, status, error, now],
            )?
        } else {
            conn.execute(
                "UPDATE subagent_runs
                 SET status = ?2,
                     current_action = NULL,
                     error = COALESCE(?3, error),
                     updated_at = ?4,
                     finished_at = COALESCE(finished_at, ?4)
                 WHERE flow_id = ?1
                   AND status IN ('running', 'waiting')",
                params![flow_id, status, error, now],
            )?
        };
        Ok(affected)
    }

    /// 写入或更新会话级权限授权记忆（按 `(flow_id, grant_key)` 幂等）。
    pub fn insert_session_permission_grant(
        &self,
        flow_id: &str,
        grant_key: &str,
        tool_name: &str,
        scope: &str,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO session_permission_grants (flow_id, grant_key, tool_name, scope, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(flow_id, grant_key) DO UPDATE SET
                tool_name = excluded.tool_name,
                scope = excluded.scope",
            params![flow_id, grant_key, tool_name, scope, now],
        )?;
        Ok(())
    }

    /// 判断指定会话是否已授予过 `grant_key` 对应的权限记忆。
    pub fn has_session_permission_grant(
        &self,
        flow_id: &str,
        grant_key: &str,
    ) -> Result<bool, StoreError> {
        let conn = self.conn.lock().unwrap();
        let hit: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM session_permission_grants WHERE flow_id = ?1 AND grant_key = ?2 LIMIT 1",
                params![flow_id, grant_key],
                |row| row.get(0),
            )
            .optional()?;
        Ok(hit.is_some())
    }

    /// 强类型 CAS 原子裁决审批记录；兼容纯文本 `'pending'` 与 `upsert_approval` 写入的 JSON 引号 `'"pending"'`，
    /// 仅首次从待处理态流转至终态（`resolved` / `cancelled`）时返回 `true`。
    pub fn try_resolve_approval_cas_typed(
        &self,
        approval_id: &str,
        status: ApprovalStatus,
        verdict: &ApprovalVerdict,
    ) -> Result<bool, StoreError> {
        if status == ApprovalStatus::Pending {
            return Err(StoreError::Serde(serde::de::Error::custom(
                "CAS 裁决目标状态不能为 pending",
            )));
        }
        let status_json = serde_json::to_string(&status)?;
        let verdict_json = serde_json::to_string(verdict)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "UPDATE approvals
             SET status = ?2, verdict_json = ?3, resolved_at = ?4
             WHERE approval_id = ?1 AND status IN ('pending', '\"pending\"')",
            params![approval_id, status_json, verdict_json, now],
        )?;
        Ok(affected == 1)
    }

    /// CAS 原子裁决审批记录；将 `status`（兼容裸 `snake_case` 与 JSON 引号格式）校验并归一化为规范
    /// `ApprovalStatus` JSON，并校验 `verdict_json` 可反序列化为 `ApprovalVerdict`，避免污染
    /// `get_approval` / `list_approvals` / `sync_flow_docs` 读取路径。
    pub fn try_resolve_approval_cas(
        &self,
        approval_id: &str,
        status: &str,
        verdict_json: &str,
    ) -> Result<bool, StoreError> {
        let parsed_status = parse_approval_status_str(status)?;
        let parsed_verdict: ApprovalVerdict = serde_json::from_str(verdict_json)?;
        self.try_resolve_approval_cas_typed(approval_id, parsed_status, &parsed_verdict)
    }

    /// 在单个 `Immediate` 事务内执行会话硬边界重置：自增 `context_epoch`、清空句柄与待消费切换意图，
    /// 并同步清理该 `(flow_id, scope_key)` 下的 `turn_diffs`。
    pub(crate) fn reset_session_runtime_epoch_tx(
        &self,
        flow_id: &str,
        scope_key: &str,
    ) -> Result<SessionRuntimeBindingRecord, StoreError> {
        let now = Utc::now().to_rfc3339();
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing: Option<(Option<String>, Option<String>, i64)> = tx
            .query_row(
                "SELECT active_runtime_id, active_model_id, context_epoch
                 FROM session_runtime_bindings
                 WHERE flow_id = ?1 AND scope_key = ?2",
                params![flow_id, scope_key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (active_runtime_id, active_model_id, prev_epoch) = match existing {
            Some((rt, model, epoch)) => (rt, model, epoch.max(1) as u64),
            None => (None, None, 1u64),
        };
        let next_epoch = prev_epoch.saturating_add(1);
        tx.execute(
            "INSERT INTO session_runtime_bindings (
                flow_id, scope_key, active_runtime_id, active_model_id,
                context_epoch, handles_json, pending_handoff_json, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, '{}', NULL, ?6)
             ON CONFLICT(flow_id, scope_key) DO UPDATE SET
                active_runtime_id = excluded.active_runtime_id,
                active_model_id = excluded.active_model_id,
                context_epoch = excluded.context_epoch,
                handles_json = excluded.handles_json,
                pending_handoff_json = excluded.pending_handoff_json,
                updated_at = excluded.updated_at",
            params![
                flow_id,
                scope_key,
                active_runtime_id,
                active_model_id,
                next_epoch as i64,
                now,
            ],
        )?;
        tx.execute(
            "DELETE FROM turn_diffs WHERE flow_id = ?1 AND scope_key = ?2",
            params![flow_id, scope_key],
        )?;
        tx.commit()?;
        Ok(SessionRuntimeBindingRecord {
            flow_id: flow_id.to_string(),
            scope_key: scope_key.to_string(),
            active_runtime_id,
            active_model_id,
            context_epoch: next_epoch,
            handles: BTreeMap::new(),
            pending_handoff: None,
            updated_at: now,
        })
    }

    /// 原子更新指定 `(flow_id, scope_key, runtime_id)` 会话句柄中的 Phase 3A 扩展状态字段。
    ///
    /// 若会话绑定或目标运行时句柄尚不存在，返回 `Ok(None)`；更新成功返回落库后的最新 `RuntimeHandleEntry`。
    pub fn update_runtime_handle_v3_state(
        &self,
        flow_id: &str,
        scope_key: &str,
        runtime_id: &str,
        patch: &RuntimeHandleV3Patch,
    ) -> Result<Option<RuntimeHandleEntry>, StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let handles_json: Option<String> = tx
            .query_row(
                "SELECT handles_json FROM session_runtime_bindings WHERE flow_id = ?1 AND scope_key = ?2",
                params![flow_id, scope_key],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw_handles) = handles_json else {
            return Ok(None);
        };
        let mut handles: BTreeMap<String, RuntimeHandleEntry> =
            serde_json::from_str(&raw_handles)?;
        let Some(entry) = handles.get_mut(runtime_id) else {
            return Ok(None);
        };

        if let Some(usage_opt) = &patch.context_usage {
            entry.context_usage = usage_opt.clone();
            if let Some(usage) = usage_opt {
                if usage.used_tokens > 0 {
                    entry.last_input_tokens = Some(usage.used_tokens);
                }
            }
        }
        if let Some(auto_opt) = patch.auto_compaction_enabled {
            entry.auto_compaction_enabled = auto_opt;
        }
        if let Some(steer_opt) = &patch.queue_steering_mode {
            entry.queue_steering_mode = norm_opt(steer_opt.as_deref()).map(str::to_string);
        }
        if let Some(follow_opt) = &patch.queue_followup_mode {
            entry.queue_followup_mode = norm_opt(follow_opt.as_deref()).map(str::to_string);
        }
        if let Some(staged_opt) = &patch.staged_rewind {
            entry.staged_rewind = staged_opt.clone();
        }

        let updated_entry = entry.clone();
        let next_handles_json = serde_json::to_string(&handles)?;
        let now = Utc::now().to_rfc3339();
        tx.execute(
            "UPDATE session_runtime_bindings
             SET handles_json = ?3, updated_at = ?4
             WHERE flow_id = ?1 AND scope_key = ?2",
            params![flow_id, scope_key, next_handles_json, now],
        )?;
        tx.commit()?;
        Ok(Some(updated_entry))
    }

    /// 幂等写入或覆盖一条运行时原生轮次/会话 Diff 快照（主键为 `(flow_id, scope_key, turn_id)`）。
    pub fn upsert_turn_diff(&self, rec: &TurnDiffRecord) -> Result<(), StoreError> {
        let flow_id = rec.flow_id.trim();
        let scope_key = rec.scope_key.trim();
        let turn_id = rec.turn_id.trim();
        let runtime_id = rec.runtime_id.trim();
        if flow_id.is_empty()
            || scope_key.is_empty()
            || turn_id.is_empty()
            || runtime_id.is_empty()
        {
            return Err(StoreError::Serde(serde::de::Error::custom(
                "turn_diffs 主键字段（flow_id/scope_key/turn_id/runtime_id）不能为空",
            )));
        }
        let files_json = validate_turn_diff_files_json(&rec.files_json)?;
        let updated_at = if rec.updated_at.trim().is_empty() {
            Utc::now().to_rfc3339()
        } else {
            rec.updated_at.trim().to_string()
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO turn_diffs (
                flow_id, scope_key, turn_id, runtime_id,
                unified_diff, files_json, is_cumulative, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(flow_id, scope_key, turn_id) DO UPDATE SET
                runtime_id = excluded.runtime_id,
                unified_diff = excluded.unified_diff,
                files_json = excluded.files_json,
                is_cumulative = excluded.is_cumulative,
                updated_at = excluded.updated_at",
            params![
                flow_id,
                scope_key,
                turn_id,
                runtime_id,
                rec.unified_diff,
                files_json,
                i64::from(rec.is_cumulative),
                updated_at,
            ],
        )?;
        Ok(())
    }

    /// 列出指定 Flow（及可选作用域）下的全部原生 `turn_diffs` 快照，按时间戳升序返回。
    pub fn list_turn_diffs(
        &self,
        flow_id: &str,
        scope_key: Option<&str>,
    ) -> Result<Vec<TurnDiffRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut indexed: Vec<(i64, TurnDiffRecord)> = Vec::new();
        if let Some(scope) = norm_opt(scope_key) {
            let sql = format!(
                "SELECT rowid, {TURN_DIFF_SELECT_COLS} FROM turn_diffs
                 WHERE flow_id = ?1 AND scope_key = ?2
                 ORDER BY updated_at ASC, rowid ASC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![flow_id, scope], row_to_turn_diff_with_rowid)?;
            for row in rows {
                indexed.push(row?);
            }
        } else {
            let sql = format!(
                "SELECT rowid, {TURN_DIFF_SELECT_COLS} FROM turn_diffs
                 WHERE flow_id = ?1
                 ORDER BY updated_at ASC, rowid ASC"
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![flow_id], row_to_turn_diff_with_rowid)?;
            for row in rows {
                indexed.push(row?);
            }
        }
        // 预解析 UTC 瞬间并构造严格全序键（合法 RFC3339 优先按 UTC 升序，非法串排后按字面与 rowid 稳定兜底）
        let mut keyed: Vec<(bool, Option<DateTime<Utc>>, i64, TurnDiffRecord)> = indexed
            .into_iter()
            .map(|(rowid, rec)| {
                let parsed = parse_rfc3339_utc(&rec.updated_at);
                (parsed.is_none(), parsed, rowid, rec)
            })
            .collect();
        keyed.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| a.3.updated_at.trim().cmp(b.3.updated_at.trim()))
                .then_with(|| a.2.cmp(&b.2))
        });
        Ok(keyed.into_iter().map(|(_, _, _, rec)| rec).collect())
    }

    /// 清理指定 Flow 下的全部 `turn_diffs` 快照。
    pub fn delete_turn_diffs_for_flow(&self, flow_id: &str) -> Result<usize, StoreError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "DELETE FROM turn_diffs WHERE flow_id = ?1",
            params![flow_id],
        )?;
        Ok(affected)
    }

    /// 清理指定 `(flow_id, scope_key)` 下的全部 `turn_diffs` 快照（如 `/clear` 开启新会话时）。
    pub fn delete_turn_diffs_for_scope(
        &self,
        flow_id: &str,
        scope_key: &str,
    ) -> Result<usize, StoreError> {
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "DELETE FROM turn_diffs WHERE flow_id = ?1 AND scope_key = ?2",
            params![flow_id, scope_key],
        )?;
        Ok(affected)
    }

    /// 按轮次 ID 集合精准清理失效 `turn_diffs`（如历史回退时保留更早轮次快照）。
    pub fn delete_turn_diffs_by_turn_ids(
        &self,
        flow_id: &str,
        scope_key: &str,
        turn_ids: &[String],
    ) -> Result<usize, StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let deleted = delete_turn_diffs_by_ids_conn(&tx, flow_id, scope_key, turn_ids)?;
        tx.commit()?;
        Ok(deleted)
    }

    /// 按时间戳下界清理 `updated_at >= since_updated_at` 的 `turn_diffs`（支持混合 RFC3339 时区格式）。
    pub fn delete_turn_diffs_since_timestamp(
        &self,
        flow_id: &str,
        scope_key: &str,
        since_updated_at: &str,
    ) -> Result<usize, StoreError> {
        let target = since_updated_at.trim();
        if target.is_empty() {
            return Ok(0);
        }
        let target_utc = parse_rfc3339_utc(target);
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut to_delete = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT turn_id, updated_at FROM turn_diffs WHERE flow_id = ?1 AND scope_key = ?2",
            )?;
            let rows = stmt.query_map(params![flow_id, scope_key], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (turn_id, updated_at) = row?;
                let should_delete = match (parse_rfc3339_utc(&updated_at), target_utc) {
                    (Some(row_dt), Some(target_dt)) => row_dt >= target_dt,
                    _ => updated_at.trim() >= target,
                };
                if should_delete {
                    to_delete.push(turn_id);
                }
            }
        }
        let deleted = delete_turn_diffs_by_ids_conn(&tx, flow_id, scope_key, &to_delete)?;
        tx.commit()?;
        Ok(deleted)
    }

    /// 在单事务内原子回写 `transcript_items.metadata_json.native_checkpoint`，完整保留既有元数据键。
    ///
    /// 若 `transcript_id` 不存在返回 `StoreError::NotFound`；若既有 `metadata_json` 非合法 JSON 对象，
    /// 返回 `StoreError::Serde` 且绝不篡改原数据。
    pub fn set_transcript_native_checkpoint(
        &self,
        transcript_id: i64,
        checkpoint: &StoredNativeCheckpoint,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let existing_meta: Option<String> = tx
            .query_row(
                "SELECT metadata_json FROM transcript_items WHERE id = ?1",
                params![transcript_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(raw_meta) = existing_meta else {
            return Err(StoreError::NotFound(format!(
                "transcript_item {transcript_id}"
            )));
        };
        let mut parsed: serde_json::Value = serde_json::from_str(&raw_meta)?;
        let Some(obj) = parsed.as_object_mut() else {
            return Err(StoreError::Serde(serde::de::Error::custom(
                "transcript_items.metadata_json 必须为 JSON 对象，拒绝覆盖写入 native_checkpoint",
            )));
        };
        obj.insert(
            "native_checkpoint".to_string(),
            serde_json::to_value(checkpoint)?,
        );
        let next_meta = serde_json::to_string(&parsed)?;
        tx.execute(
            "UPDATE transcript_items SET metadata_json = ?1 WHERE id = ?2",
            params![next_meta, transcript_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// 读取指定对话记录上的运行时原生检查点锚点；不存在或未记录时返回 `Ok(None)`。
    pub fn get_transcript_native_checkpoint(
        &self,
        transcript_id: i64,
    ) -> Result<Option<StoredNativeCheckpoint>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let raw_meta: Option<String> = conn
            .query_row(
                "SELECT metadata_json FROM transcript_items WHERE id = ?1",
                params![transcript_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw_meta.as_deref().and_then(extract_native_checkpoint))
    }

    /// 批量返回指定 Flow（及可选通道）下所有已记录原生检查点的 `{ transcript_id -> StoredNativeCheckpoint }` 映射。
    pub fn list_transcript_checkpoint_map(
        &self,
        flow_id: &str,
        channel: Option<&str>,
    ) -> Result<BTreeMap<i64, StoredNativeCheckpoint>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut out = BTreeMap::new();
        if let Some(ch) = norm_opt(channel) {
            let mut stmt = conn.prepare(
                "SELECT id, metadata_json FROM transcript_items
                 WHERE flow_id = ?1 AND channel = ?2 AND metadata_json LIKE '%\"native_checkpoint\"%'
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![flow_id, ch], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, raw_meta) = row?;
                if let Some(cp) = extract_native_checkpoint(&raw_meta) {
                    out.insert(id, cp);
                }
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT id, metadata_json FROM transcript_items
                 WHERE flow_id = ?1 AND metadata_json LIKE '%\"native_checkpoint\"%'
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![flow_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, raw_meta) = row?;
                if let Some(cp) = extract_native_checkpoint(&raw_meta) {
                    out.insert(id, cp);
                }
            }
        }
        Ok(out)
    }

    #[cfg(test)]
    pub(crate) fn seed_flow_for_test(&self, workspace_id: &str, flow_id: &str) {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO workspaces (id, name, root_path, default_runtime, max_concurrency, created_at)
             VALUES (?1, ?1, ?2, 'claude-code', 3, ?3)",
            params![workspace_id, format!("/tmp/{workspace_id}"), now],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, created_at, updated_at)
             VALUES (?1, ?2, 'zeroflow:plain-chat', 'chat', '1', 'running', '', '{}', ?3, ?3)",
            params![flow_id, workspace_id, now],
        )
        .unwrap();
    }

    #[cfg(test)]
    pub(crate) fn insert_pending_approval_for_test(
        &self,
        approval_id: &str,
        flow_id: &str,
    ) -> Result<(), StoreError> {
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO approvals (approval_id, flow_id, node_key, step_key, kind, status, payload_json, verdict_json, resume_session_id, created_at, resolved_at)
             VALUES (?1, ?2, 'orchestrator', NULL, '\"permission\"', 'pending', '{\"kind\":\"permission\",\"title\":\"t\",\"action\":\"exec\",\"resource\":\"echo\",\"reason\":\"test\"}', NULL, NULL, ?3, NULL)",
            params![approval_id, flow_id, now],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};

    use super::*;
    use crate::store::{NewTranscriptItem, Store, StoreError};
    use zf_contracts::model::{ApprovalKind, ApprovalPayload, ApprovalStatus, ApprovalVerdict};

    #[test]
    fn migrates_legacy_flows_table_and_enforces_cas_approval() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    root_path TEXT NOT NULL UNIQUE,
                    default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                    max_concurrency INTEGER NOT NULL DEFAULT 3,
                    created_at TEXT NOT NULL
                );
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
                INSERT INTO workspaces VALUES ('ws1', 'w', '/tmp/w', 'claude-code', 3, '2027-01-01T00:00:00Z');
                INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, created_at, updated_at)
                VALUES ('f1', 'ws1', 'zeroflow:plain-chat', 'chat', '1', 'running', '', '{}', '2027-01-01T00:00:00Z', '2027-01-01T00:00:00Z');
                INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, created_at, updated_at)
                VALUES ('f2', 'ws1', 'zeroflow:plain-chat', 'chat', '1', 'running', '', '{}', '2027-01-01T00:00:00Z', '2027-01-01T00:00:00Z');",
            )
            .unwrap();
        }

        // 连续打开两次验证增量迁移幂等
        let _first_open = Store::open(&db_path).unwrap();
        let store = Store::open(&db_path).unwrap();

        let legacy_flow = store.get_flow("f1").unwrap();
        assert_eq!(legacy_flow.permission_mode, None);
        assert_eq!(legacy_flow.interaction_mode, "default");
        assert_eq!(legacy_flow.reasoning_effort, None);

        store
            .update_flow_runtime_options("f1", Some("acceptEdits"), Some("plan"), Some("high"))
            .unwrap();
        let flow = store.get_flow("f1").unwrap();
        assert_eq!(flow.permission_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(flow.interaction_mode, "plan");
        assert_eq!(flow.reasoning_effort.as_deref(), Some("high"));

        // 传 interaction_mode=None 保留既有值；permission_mode/reasoning_effort=None 清空为 NULL
        store
            .update_flow_runtime_options("f1", None, None, Some("medium"))
            .unwrap();
        let flow = store.get_flow("f1").unwrap();
        assert_eq!(flow.permission_mode, None);
        assert_eq!(flow.interaction_mode, "plan");
        assert_eq!(flow.reasoning_effort.as_deref(), Some("medium"));

        // 显式传 Some("default") 可切回默认交互模式
        store
            .update_flow_runtime_options("f1", Some("default"), Some("default"), None)
            .unwrap();
        let flow = store.get_flow("f1").unwrap();
        assert_eq!(flow.permission_mode.as_deref(), Some("default"));
        assert_eq!(flow.interaction_mode, "default");
        assert_eq!(flow.reasoning_effort, None);

        assert!(matches!(
            store.update_flow_runtime_options("missing-flow", Some("default"), None, None),
            Err(StoreError::NotFound(_))
        ));

        // 零污染会话授权记忆（按 flow_id 严格隔离）
        assert!(!store
            .has_session_permission_grant("f1", "tool:Edit")
            .unwrap());
        store
            .insert_session_permission_grant("f1", "tool:Edit", "Edit", "session")
            .unwrap();
        assert!(store
            .has_session_permission_grant("f1", "tool:Edit")
            .unwrap());
        assert!(!store
            .has_session_permission_grant("f2", "tool:Edit")
            .unwrap());

        // CAS 审批仅首次生效（兼容纯 'pending' 与既有 JSON 引号 '"pending"'），并严格校验状态与裁决 JSON
        store.insert_pending_approval_for_test("ap1", "f1").unwrap();
        let allow_once_json = serde_json::to_string(&ApprovalVerdict::AllowOnce).unwrap();
        let deny_json = serde_json::to_string(&ApprovalVerdict::Deny {
            reason: "nope".into(),
        })
        .unwrap();

        // 非法状态、回退到 pending 与非法 verdict JSON 均被拒绝且不得污染数据库
        assert!(matches!(
            store.try_resolve_approval_cas("ap1", "approved", &allow_once_json),
            Err(StoreError::Serde(_))
        ));
        assert!(matches!(
            store.try_resolve_approval_cas("ap1", "pending", &allow_once_json),
            Err(StoreError::Serde(_))
        ));
        assert!(matches!(
            store.try_resolve_approval_cas("ap1", r#""pending""#, &allow_once_json),
            Err(StoreError::Serde(_))
        ));
        assert!(matches!(
            store.try_resolve_approval_cas("ap1", "resolved", r#"{"decision":"allow_once"}"#),
            Err(StoreError::Serde(_))
        ));
        assert!(matches!(
            store.try_resolve_approval_cas_typed(
                "ap1",
                ApprovalStatus::Pending,
                &ApprovalVerdict::AllowOnce
            ),
            Err(StoreError::Serde(_))
        ));

        // 支持裸 snake_case "resolved" 并归一化为规范 JSON '"resolved"'
        assert!(store
            .try_resolve_approval_cas("ap1", "resolved", &allow_once_json)
            .unwrap());
        assert!(!store
            .try_resolve_approval_cas("ap1", "cancelled", &deny_json)
            .unwrap());

        let conn_check = store.conn.lock().unwrap();
        let (saved_status, saved_verdict): (String, Option<String>) = conn_check
            .query_row(
                "SELECT status, verdict_json FROM approvals WHERE approval_id = 'ap1'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        drop(conn_check);
        assert_eq!(saved_status, r#""resolved""#);
        assert_eq!(saved_verdict.as_deref(), Some(allow_once_json.as_str()));
        let loaded_ap1 = store.get_approval("ap1").unwrap();
        assert_eq!(loaded_ap1.status, ApprovalStatus::Resolved);
        assert!(matches!(
            loaded_ap1.verdict,
            Some(ApprovalVerdict::AllowOnce)
        ));

        // 既有 upsert_approval 写入 JSON 引号 '"pending"' 状态也可被强类型 CAS 与 JSON 引号入口原子裁决
        store
            .upsert_approval(&crate::store::ApprovalRecord {
                approval_id: "ap-json".into(),
                flow_id: "f1".into(),
                node_key: "orchestrator".into(),
                kind: ApprovalKind::Question,
                status: ApprovalStatus::Pending,
                payload: ApprovalPayload::Question {
                    questions: vec![],
                    title: "test".into(),
                    prompt: String::new(),
                    fields: vec![],
                },
                verdict: None,
                resume_session_id: None,
                created_at: "2027-01-01T00:00:00Z".into(),
                resolved_at: None,
            })
            .unwrap();
        let cancelled_status = serde_json::to_string(&ApprovalStatus::Cancelled).unwrap();
        assert!(store
            .try_resolve_approval_cas_typed(
                "ap-json",
                ApprovalStatus::Resolved,
                &ApprovalVerdict::AllowOnce
            )
            .unwrap());
        assert!(!store
            .try_resolve_approval_cas("ap-json", &cancelled_status, &deny_json)
            .unwrap());
        let loaded = store.get_approval("ap-json").unwrap();
        assert_eq!(loaded.status, ApprovalStatus::Resolved);
        assert!(matches!(loaded.verdict, Some(ApprovalVerdict::AllowOnce)));

        // 多线程并发 CAS：仅一个线程胜出，且落库记录可被 get_approval/list_approvals 正常反序列化
        store
            .insert_pending_approval_for_test("ap-race", "f1")
            .unwrap();
        let barrier = Arc::new(Barrier::new(4));
        let wins = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|i| {
                    let st = store.clone();
                    let br = Arc::clone(&barrier);
                    s.spawn(move || {
                        br.wait();
                        let verdict = serde_json::to_string(&ApprovalVerdict::Deny {
                            reason: format!("winner-{i}"),
                        })
                        .unwrap();
                        st.try_resolve_approval_cas("ap-race", r#""resolved""#, &verdict)
                            .unwrap()
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|&won| won)
                .count()
        });
        assert_eq!(wins, 1);
        let race_loaded = store.get_approval("ap-race").unwrap();
        assert_eq!(race_loaded.status, ApprovalStatus::Resolved);
        assert!(matches!(
            race_loaded.verdict,
            Some(ApprovalVerdict::Deny { .. })
        ));
        let listed = store.list_approvals("f1").unwrap();
        assert_eq!(listed.len(), 3);
        assert!(listed.iter().any(|a| a.approval_id == "ap1"));
        assert!(listed.iter().any(|a| a.approval_id == "ap-json"));
        assert!(listed.iter().any(|a| a.approval_id == "ap-race"));
    }

    #[test]
    fn merges_provisional_subagent_and_finalizes_orphans_without_touching_parked() {
        let store = Store::open_in_memory().unwrap();
        store.seed_flow_for_test("ws1", "f1");
        store.seed_flow_for_test("ws1", "f2");

        let mut prov =
            SubagentRunRecord::new_running("prov-1", "f1", "turn-1", "claude-code", "探索代码");
        prov.started_at = "2027-01-01T00:00:01Z".into();
        prov.description = Some("临时描述".into());
        prov.input_tokens = 120;
        prov.output_tokens = 45;
        prov.tool_calls_count = 3;
        store.upsert_subagent_run(&prov).unwrap();

        // 挂在临时 ID 下的嵌套子代理，合并后应原子改挂到规范 ID
        let mut child =
            SubagentRunRecord::new_running("sub-child", "f1", "turn-2", "claude-code", "子检索");
        child.parent_subagent_id = Some("prov-1".into());
        store.upsert_subagent_run(&child).unwrap();

        // 写入临时子代理通道与主通道消息
        store
            .append_transcript_item(&NewTranscriptItem {
                flow_id: "f1",
                channel: "subagent:prov-1",
                node_key: None,
                attempt: 1,
                role: "assistant",
                runtime_id: Some("claude-code"),
                model_id: None,
                content: "正在搜索符号",
                metadata: serde_json::json!({}),
            })
            .unwrap();
        store
            .append_transcript_item(&NewTranscriptItem {
                flow_id: "f1",
                channel: "orchestrator",
                node_key: None,
                attempt: 1,
                role: "human",
                runtime_id: None,
                model_id: None,
                content: "主对话消息",
                metadata: serde_json::json!({}),
            })
            .unwrap();

        // 规范 ID 到达，合并临时记录
        let canonical =
            SubagentRunRecord::new_running("sub-real-1", "f1", "turn-1", "claude-code", "探索代码");
        store
            .merge_provisional_subagent("f1", "prov-1", &canonical)
            .unwrap();

        // 跨 flow_id 冲突必须拒绝覆盖
        let evil =
            SubagentRunRecord::new_running("sub-real-1", "f2", "turn-x", "claude-code", "越权覆盖");
        assert!(store.upsert_subagent_run(&evil).is_err());

        // 常驻停泊态与已终态记录不得被孤儿收口误伤
        let mut parked =
            SubagentRunRecord::new_running("sub-parked", "f1", "turn-1", "agy", "常驻 Worker");
        parked.status = "parked".into();
        store.upsert_subagent_run(&parked).unwrap();

        let mut completed =
            SubagentRunRecord::new_running("sub-done", "f1", "turn-1", "codex", "已完成");
        completed.status = "completed".into();
        store.upsert_subagent_run(&completed).unwrap();

        let closed = store
            .finalize_orphaned_subagents("f1", Some("turn-1"), "stopped", Some("父轮次已中止"))
            .unwrap();
        assert_eq!(closed, 1);

        let runs = store.list_subagent_runs("f1").unwrap();
        assert_eq!(runs.len(), 4);
        assert!(runs.iter().all(|r| r.subagent_id != "prov-1"));

        let real = runs.iter().find(|r| r.subagent_id == "sub-real-1").unwrap();
        assert_eq!(real.status, "stopped");
        assert_eq!(real.error.as_deref(), Some("父轮次已中止"));
        assert!(real.finished_at.is_some());
        assert_eq!(real.started_at, "2027-01-01T00:00:01Z");
        assert_eq!(real.description.as_deref(), Some("临时描述"));
        assert_eq!(real.input_tokens, 120);
        assert_eq!(real.output_tokens, 45);
        assert_eq!(real.tool_calls_count, 3);

        let child_after = runs.iter().find(|r| r.subagent_id == "sub-child").unwrap();
        assert_eq!(child_after.parent_subagent_id.as_deref(), Some("sub-real-1"));
        assert_eq!(child_after.status, "running");

        assert_eq!(
            runs.iter()
                .find(|r| r.subagent_id == "sub-parked")
                .unwrap()
                .status,
            "parked"
        );
        assert_eq!(
            runs.iter()
                .find(|r| r.subagent_id == "sub-done")
                .unwrap()
                .status,
            "completed"
        );

        // transcript_items 通道已原子迁移，主通道不受影响
        let all_items = store.list_transcript_items("f1", None, None).unwrap();
        assert!(all_items
            .iter()
            .all(|item| item.channel != "subagent:prov-1"));
        assert_eq!(
            all_items
                .iter()
                .filter(|item| item.channel == "subagent:sub-real-1")
                .count(),
            1
        );
        assert_eq!(
            all_items
                .iter()
                .filter(|item| item.channel == "orchestrator")
                .count(),
            1
        );

        // turn_id=None 收口剩余运行中子代理，仍跳过 parked / completed / stopped
        let closed_all = store
            .finalize_orphaned_subagents("f1", None, "failed", Some("会话崩溃"))
            .unwrap();
        assert_eq!(closed_all, 1);
        let runs_after = store.list_subagent_runs("f1").unwrap();
        assert_eq!(
            runs_after
                .iter()
                .find(|r| r.subagent_id == "sub-child")
                .unwrap()
                .status,
            "failed"
        );
        assert_eq!(
            runs_after
                .iter()
                .find(|r| r.subagent_id == "sub-parked")
                .unwrap()
                .status,
            "parked"
        );
    }

    #[test]
    fn merge_provisional_keeps_earliest_started_at_terminal_status_and_prevents_self_parent() {
        let store = Store::open_in_memory().unwrap();
        store.seed_flow_for_test("ws1", "f1");

        // 规范子代理已先落库且处于终态，started_at 晚于临时记录
        let mut existing_canon =
            SubagentRunRecord::new_running("sub-real-1", "f1", "turn-1", "claude-code", "规范任务");
        existing_canon.started_at = "2027-01-01T00:00:10Z".into();
        existing_canon.status = "completed".into();
        existing_canon.summary = Some("已完成".into());
        existing_canon.finished_at = Some("2027-01-01T00:00:20Z".into());
        store.upsert_subagent_run(&existing_canon).unwrap();

        // 临时子代理 started_at 更早，且错误自指到规范 ID
        let mut prov =
            SubagentRunRecord::new_running("prov-1", "f1", "turn-1", "claude-code", "临时任务");
        prov.started_at = "2027-01-01T00:00:02Z".into();
        prov.parent_subagent_id = Some("sub-real-1".into());
        prov.tool_calls_count = 7;
        store.upsert_subagent_run(&prov).unwrap();

        // 合并时 canonical 携带较晚时间戳、running 状态及自环 parent_subagent_id
        let mut canonical =
            SubagentRunRecord::new_running("sub-real-1", "f1", "turn-1", "claude-code", "规范任务");
        canonical.started_at = "2027-01-01T00:00:12Z".into();
        canonical.status = "running".into();
        canonical.parent_subagent_id = Some("sub-real-1".into());

        store
            .merge_provisional_subagent("f1", "prov-1", &canonical)
            .unwrap();

        let runs = store.list_subagent_runs("f1").unwrap();
        assert_eq!(runs.len(), 1);
        let merged = &runs[0];
        assert_eq!(merged.subagent_id, "sub-real-1");
        assert_eq!(merged.started_at, prov.started_at);
        assert_eq!(merged.status, "completed");
        assert_eq!(merged.finished_at.as_deref(), Some("2027-01-01T00:00:20Z"));
        assert_eq!(merged.parent_subagent_id, None);
        assert_eq!(merged.tool_calls_count, 7);
    }

    #[test]
    fn merge_keeps_canonical_earlier_start_protects_parked_and_handles_same_id() {
        let store = Store::open_in_memory().unwrap();
        store.seed_flow_for_test("ws1", "f1");

        // 场景 1：canonical.started_at 早于 prov.started_at，合并后保留最早时间，且不降级 parked
        let mut prov =
            SubagentRunRecord::new_running("prov-late", "f1", "turn-1", "claude-code", "临时任务");
        prov.started_at = "2027-01-01T00:00:10Z".into();
        prov.status = "parked".into();
        prov.description = Some("临时描述".into());
        store.upsert_subagent_run(&prov).unwrap();

        let mut canonical =
            SubagentRunRecord::new_running("canon-early", "f1", "turn-1", "claude-code", "规范任务");
        canonical.started_at = "2027-01-01T00:00:01Z".into();
        canonical.status = "running".into();
        store
            .merge_provisional_subagent("f1", "prov-late", &canonical)
            .unwrap();

        let runs = store.list_subagent_runs("f1").unwrap();
        let early = runs
            .iter()
            .find(|r| r.subagent_id == "canon-early")
            .unwrap();
        assert_eq!(early.started_at, "2027-01-01T00:00:01Z");
        assert_eq!(early.status, "parked");
        assert_eq!(early.description.as_deref(), Some("临时描述"));

        // 场景 2：provisional_id == canonical.subagent_id 也走 merge_subagent_fields，防止迟到的 running 降级终态
        let mut done =
            SubagentRunRecord::new_running("same-id", "f1", "turn-1", "codex", "同 ID 终态任务");
        done.started_at = "2027-01-01T00:00:03Z".into();
        done.status = "completed".into();
        done.finished_at = Some("2027-01-01T00:00:09Z".into());
        done.tool_calls_count = 5;
        store.upsert_subagent_run(&done).unwrap();

        let mut late_running =
            SubagentRunRecord::new_running("same-id", "f1", "turn-1", "codex", "同 ID 终态任务");
        late_running.started_at = "2027-01-01T00:00:08Z".into();
        late_running.status = "running".into();
        late_running.tool_calls_count = 2;
        store
            .merge_provisional_subagent("f1", "same-id", &late_running)
            .unwrap();

        let same = store
            .list_subagent_runs("f1")
            .unwrap()
            .into_iter()
            .find(|r| r.subagent_id == "same-id")
            .unwrap();
        assert_eq!(same.status, "completed");
        assert_eq!(same.started_at, "2027-01-01T00:00:03Z");
        assert_eq!(same.finished_at.as_deref(), Some("2027-01-01T00:00:09Z"));
        assert_eq!(same.tool_calls_count, 5);
    }

    #[test]
    fn finalize_orphaned_subagents_normalizes_empty_strings_and_clears_current_action() {
        let store = Store::open_in_memory().unwrap();
        store.seed_flow_for_test("ws1", "f1");

        let mut active =
            SubagentRunRecord::new_running("sub-active", "f1", "turn-9", "claude-code", "执行中");
        active.current_action = Some("正在读取文件".into());
        active.error = Some("历史告警".into());
        store.upsert_subagent_run(&active).unwrap();

        let mut parked =
            SubagentRunRecord::new_running("sub-parked", "f1", "turn-9", "agy", "停泊中");
        parked.status = "parked".into();
        parked.current_action = Some("等待消息".into());
        store.upsert_subagent_run(&parked).unwrap();

        // turn_id=Some("") 视为 None（跨轮次收口），error=Some("") 视为 None（不覆盖既有 error）
        let closed = store
            .finalize_orphaned_subagents("f1", Some(""), "stopped", Some(""))
            .unwrap();
        assert_eq!(closed, 1);

        let runs = store.list_subagent_runs("f1").unwrap();
        let active_after = runs.iter().find(|r| r.subagent_id == "sub-active").unwrap();
        assert_eq!(active_after.status, "stopped");
        assert_eq!(active_after.current_action, None);
        assert_eq!(active_after.error.as_deref(), Some("历史告警"));
        assert!(active_after.finished_at.is_some());

        let parked_after = runs.iter().find(|r| r.subagent_id == "sub-parked").unwrap();
        assert_eq!(parked_after.status, "parked");
        assert_eq!(parked_after.current_action.as_deref(), Some("等待消息"));
    }

    #[test]
    fn legacy_db_migrates_flows_extra_options_json_and_model_option_preferences_table() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("legacy_v2.db");
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "CREATE TABLE workspaces (
                    id TEXT PRIMARY KEY,
                    name TEXT NOT NULL,
                    root_path TEXT NOT NULL UNIQUE,
                    default_runtime TEXT NOT NULL DEFAULT 'claude-code',
                    max_concurrency INTEGER NOT NULL DEFAULT 3,
                    created_at TEXT NOT NULL
                );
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
                INSERT INTO workspaces VALUES ('ws1', 'w', '/tmp/w', 'claude-code', 3, '2027-01-01T00:00:00Z');
                INSERT INTO flows (flow_id, workspace_id, workflow_id, workflow_name, workflow_version, status, workflow_yaml, inputs_json, created_at, updated_at)
                VALUES ('f-legacy', 'ws1', 'zeroflow:plain-chat', 'chat', '1', 'running', '', '{}', '2027-01-01T00:00:00Z', '2027-01-01T00:00:00Z');",
            )
            .unwrap();
        }

        // 连续打开两次，确认增量列与新表迁移幂等且无报错
        drop(Store::open(&db_path).unwrap());
        let store = Store::open(&db_path).unwrap();

        let flow = store.get_flow("f-legacy").unwrap();
        assert!(flow.extra_options.is_empty());
        assert!(store.list_model_option_preferences(None).unwrap().is_empty());

        // 损坏的 JSON 应安全回退为空映射，不导致读取崩溃
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE flows SET extra_options_json = '{broken' WHERE flow_id = 'f-legacy'",
                [],
            )
            .unwrap();
        }
        assert!(store.get_flow("f-legacy").unwrap().extra_options.is_empty());
    }

    #[test]
    fn model_option_preferences_normalizes_key_and_ignores_floating_aliases() {
        let store = Store::open_in_memory().unwrap();
        let mut extra = std::collections::BTreeMap::new();
        extra.insert("__zf_context_tier".into(), "1m".into());
        extra.insert("fast_mode".into(), "true".into());
        extra.insert("empty_val".into(), "   ".into());

        let saved = store
            .upsert_model_option_preference("claude-code", "claude-sonnet-4-6[1m]", Some("high"), &extra)
            .unwrap()
            .expect("具体模型应成功落库");
        assert_eq!(saved.runtime_id, "claude-code");
        assert_eq!(saved.canonical_model_id, "claude-sonnet-4-6");
        assert_eq!(saved.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(saved.extra_options.len(), 1);
        assert_eq!(saved.extra_options.get("fast_mode").map(String::as_str), Some("true"));

        let fetched = store
            .get_model_option_preference("claude-code", "claude-sonnet-4-6")
            .unwrap()
            .expect("用主干模型名应读取到同一条偏好");
        assert_eq!(fetched.canonical_model_id, "claude-sonnet-4-6");
        assert_eq!(fetched.reasoning_effort.as_deref(), Some("high"));
        assert_eq!(fetched.extra_options, saved.extra_options);

        // 验证按运行时过滤与全量列出
        assert_eq!(
            store.list_model_option_preferences(Some("claude-code")).unwrap().len(),
            1
        );
        assert!(store.list_model_option_preferences(Some("codex")).unwrap().is_empty());
        assert_eq!(store.list_model_option_preferences(None).unwrap().len(), 1);

        // 浮动别名不应落库
        for alias in ["default", "auto", "latest", ""] {
            let res = store
                .upsert_model_option_preference("claude-code", alias, Some("max"), &extra)
                .unwrap();
            assert!(res.is_none(), "别名 {alias:?} 不应写入偏好");
        }
        assert_eq!(store.list_model_option_preferences(None).unwrap().len(), 1);
    }

    #[test]
    fn update_flow_runtime_options_full_persists_extra_options_and_strips_synthetic_keys() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("flow_extra_opts.db");
        let store = Store::open(&db_path).unwrap();
        store.seed_flow_for_test("ws1", "f1");

        let mut extra = std::collections::BTreeMap::new();
        extra.insert("__zf_context_tier".into(), "1m".into());
        extra.insert("__zf_speed".into(), "fast".into());
        extra.insert("fast_mode".into(), "true".into());
        extra.insert("blank".into(), "  ".into());

        store
            .update_flow_runtime_options_full(
                "f1",
                Some("acceptEdits"),
                Some("plan"),
                Some("high"),
                Some(&extra),
            )
            .unwrap();

        let flow = store.get_flow("f1").unwrap();
        assert_eq!(flow.extra_options.len(), 1);
        assert_eq!(flow.extra_options.get("fast_mode").map(String::as_str), Some("true"));

        // 传 extra_options=None 时应保留原有值
        store
            .update_flow_runtime_options_full("f1", Some("default"), None, Some("medium"), None)
            .unwrap();
        drop(store);

        // 重启后重新打开数据库确认持久化一致
        let reopened = Store::open(&db_path).unwrap();
        let after = reopened.get_flow("f1").unwrap();
        assert_eq!(after.permission_mode.as_deref(), Some("default"));
        assert_eq!(after.interaction_mode, "plan");
        assert_eq!(after.reasoning_effort.as_deref(), Some("medium"));
        assert_eq!(after.extra_options.len(), 1);
        assert_eq!(after.extra_options.get("fast_mode").map(String::as_str), Some("true"));

        // 传空映射可显式清空
        let empty = std::collections::BTreeMap::new();
        reopened
            .update_flow_runtime_options_full("f1", None, None, None, Some(&empty))
            .unwrap();
        assert!(reopened.get_flow("f1").unwrap().extra_options.is_empty());
    }

    #[test]
    fn parse_extra_options_json_sanitizes_synthetic_and_blank_entries() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("dirty_extra_opts.db");
        let store = Store::open(&db_path).unwrap();
        store.seed_flow_for_test("ws1", "f-dirty");

        // 直接注入历史/外部脏 JSON（含带空白的 __zf_*、空白键、空白值）
        let dirty_json = r#"{" __zf_context_tier":"1m","__zf_speed":"fast","   ":"x","empty_val":"   "," fast_mode ":" true "}"#;
        let parsed = parse_extra_options_json(Some(dirty_json));
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed.get("fast_mode").map(String::as_str), Some("true"));

        drop(store);
        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute(
                "UPDATE flows SET extra_options_json = ?1 WHERE flow_id = 'f-dirty'",
                rusqlite::params![dirty_json],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO model_option_preferences (runtime_id, canonical_model_id, reasoning_effort, extra_options_json, updated_at)
                 VALUES ('claude-code', 'claude-sonnet-4-6', 'high', ?1, '2027-01-01T00:00:00Z')",
                rusqlite::params![dirty_json],
            )
            .unwrap();
        }
        let reopened = Store::open(&db_path).unwrap();
        let flow = reopened.get_flow("f-dirty").unwrap();
        assert_eq!(flow.extra_options.len(), 1);
        assert_eq!(flow.extra_options.get("fast_mode").map(String::as_str), Some("true"));

        let pref = reopened
            .get_model_option_preference("claude-code", "claude-sonnet-4-6")
            .unwrap()
            .expect("偏好记录应可读");
        assert_eq!(pref.extra_options.len(), 1);
        assert_eq!(pref.extra_options.get("fast_mode").map(String::as_str), Some("true"));
    }
}

#[cfg(test)]
#[path = "runtime_v3_store_tests.rs"]
mod phase3a_tests;

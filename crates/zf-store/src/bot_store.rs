//! v8.0 Bot 可组合助手底座、绑定关系、审计日志、ActionItem 与 IM 通道账号 SQLite 仓储实现。

use chrono::Utc;
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use zf_contracts::bot::{
    ActionItemRecord, ActionItemStatus, ActionPriority, BotAuditLogRecord, BotChannelBindingConfig,
    BotRoutineStateRecord, BotWorkflowBindingConfig, BotWorkflowBindingMode,
    CollaborationRoomRecord, DmPolicy, GroupAccessPolicy, RiskLevel, RoomBlackboard,
    RoomMemberRecord, RoomMessageReaction, RoomMessageRecord,
};

use crate::store::{Store, StoreError};

/// `bots` 表摘要记录（完整声明式配置真相源在 `$ZF_HOME/bots/<id>/bot.toml`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotSummaryRecord {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    pub enabled: bool,
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub config_path: String,
    pub config_hash: String,
    pub created_at: String,
    pub updated_at: String,
}

/// Bot 1v1 对话持久化消息记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotMessageRecord {
    pub id: i64,
    pub bot_id: String,
    pub session_scope: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub content: String,
    pub metadata_json: String,
    pub created_at: String,
}

/// 追加一条 Bot 1v1 对话消息的输入载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewBotMessage {
    pub bot_id: String,
    pub session_scope: String,
    pub role: String,
    #[serde(default)]
    pub runtime_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    pub content: String,
    #[serde(default = "default_empty_json_obj")]
    pub metadata_json: String,
}

fn default_empty_json_obj() -> String {
    "{}".to_string()
}

/// 外部 IM 通道账号持久化记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelAccountRecord {
    pub id: String,
    pub kind: String,
    pub display_name: String,
    pub region: String,
    pub transport: String,
    pub app_id: String,
    pub secret_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_external_id: Option<String>,
    pub enabled: bool,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub updated_at: String,
    /// 当前独占绑定该全局 IM 账号的助手 ID（只读展示字段，由联表查询填充）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_bot_id: Option<String>,
    /// 当前独占绑定该全局 IM 账号的助手名称（只读展示字段，由联表查询填充）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_bot_name: Option<String>,
}

/// 外部 IM 通道联系人 / 最近会话记录（供 Bot 主动联系用户时检索 `open_id` / `chat_id`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelContactRecord {
    pub account_id: String,
    pub external_user_id: String,
    pub external_chat_id: String,
    pub chat_kind: String,
    pub display_name: String,
    pub last_seen_at: String,
}

/// 某个 Bot 下的结构化会话来源摘要（平台无关，覆盖桌面端、任意插件化 IM 私聊 / 群聊 / 话题及定时 / 事件例程）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotSessionScopeSummary {
    pub session_scope: String,
    /// `"desktop" | "dm" | "group" | "thread" | "room" | "routine" | "other"`
    pub scope_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_target_id: Option<String>,
    pub message_count: usize,
    pub last_message_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

/// 平台无关地解析 `session_scope` 为 `(scope_kind, channel_kind, external_target_id)`。
pub fn parse_bot_session_scope(scope: &str) -> (String, Option<String>, Option<String>) {
    let trimmed = scope.trim();
    if trimmed == "desktop:main" || trimmed.starts_with("desktop:") {
        return ("desktop".to_string(), None, None);
    }
    if let Some(rest) = trimmed.strip_prefix("dm:") {
        let mut parts = rest.splitn(2, ':');
        let ch = parts
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let tid = parts
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        return ("dm".to_string(), ch, tid);
    }
    if let Some(rest) = trimmed.strip_prefix("group:") {
        let mut parts = rest.splitn(2, ':');
        let ch = parts
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let tid = parts
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        return ("group".to_string(), ch, tid);
    }
    if let Some(rest) = trimmed.strip_prefix("thread:") {
        let mut parts = rest.splitn(2, ':');
        let ch = parts
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let tid = parts
            .next()
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        return ("thread".to_string(), ch, tid);
    }
    if let Some(rest) = trimmed.strip_prefix("room:") {
        let tid = Some(rest).filter(|s| !s.is_empty()).map(ToString::to_string);
        return ("room".to_string(), None, tid);
    }
    if let Some(rest) = trimmed.strip_prefix("routine:") {
        let tid = Some(rest).filter(|s| !s.is_empty()).map(ToString::to_string);
        return ("routine".to_string(), None, tid);
    }
    if let Some(rest) = trimmed.strip_prefix("event:") {
        let tid = Some(rest).filter(|s| !s.is_empty()).map(ToString::to_string);
        return ("routine".to_string(), None, tid);
    }
    ("other".to_string(), None, None)
}

/// 陌生私聊用户配对审批记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelPairingRecord {
    pub code: String,
    pub account_id: String,
    pub external_user_id: String,
    pub display_name: String,
    /// `pending` | `approved` | `rejected`
    pub status: String,
    pub expires_at: String,
    pub created_at: String,
}

/// ActionItem 查询过滤条件。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ActionItemFilter {
    #[serde(default)]
    pub status: Option<ActionItemStatus>,
    #[serde(default)]
    pub owner_ref: Option<String>,
    #[serde(default)]
    pub flow_id: Option<String>,
    #[serde(default)]
    pub room_id: Option<String>,
    #[serde(default)]
    pub active_only: bool,
}

fn parse_priority(s: &str) -> ActionPriority {
    match s {
        "p0" => ActionPriority::P0,
        "p1" => ActionPriority::P1,
        "p3" => ActionPriority::P3,
        _ => ActionPriority::P2,
    }
}

fn parse_action_status(s: &str) -> ActionItemStatus {
    match s {
        "in_progress" => ActionItemStatus::InProgress,
        "waiting_human" => ActionItemStatus::WaitingHuman,
        "waiting_external" => ActionItemStatus::WaitingExternal,
        "done" => ActionItemStatus::Done,
        "cancelled" => ActionItemStatus::Cancelled,
        _ => ActionItemStatus::Open,
    }
}

fn parse_risk_level(s: &str) -> RiskLevel {
    match s {
        "l0" => RiskLevel::L0,
        "l1" => RiskLevel::L1,
        "l3" => RiskLevel::L3,
        _ => RiskLevel::L2,
    }
}

fn risk_level_str(level: RiskLevel) -> &'static str {
    match level {
        RiskLevel::L0 => "l0",
        RiskLevel::L1 => "l1",
        RiskLevel::L2 => "l2",
        RiskLevel::L3 => "l3",
    }
}

fn workflow_mode_str(mode: BotWorkflowBindingMode) -> &'static str {
    match mode {
        BotWorkflowBindingMode::Trigger => "trigger",
        BotWorkflowBindingMode::Supervisor => "supervisor",
        BotWorkflowBindingMode::Optimizer => "optimizer",
    }
}

fn parse_workflow_mode(s: &str) -> BotWorkflowBindingMode {
    match s {
        "supervisor" => BotWorkflowBindingMode::Supervisor,
        "optimizer" => BotWorkflowBindingMode::Optimizer,
        _ => BotWorkflowBindingMode::Trigger,
    }
}

fn dm_policy_str(p: DmPolicy) -> &'static str {
    match p {
        DmPolicy::Pairing => "pairing",
        DmPolicy::Allowlist => "allowlist",
        DmPolicy::Open => "open",
        DmPolicy::Disabled => "disabled",
    }
}

fn parse_dm_policy(s: &str) -> DmPolicy {
    match s {
        "allowlist" => DmPolicy::Allowlist,
        "open" => DmPolicy::Open,
        "disabled" => DmPolicy::Disabled,
        _ => DmPolicy::Pairing,
    }
}

fn group_policy_str(p: GroupAccessPolicy) -> &'static str {
    match p {
        GroupAccessPolicy::Allowlist => "allowlist",
        GroupAccessPolicy::Open => "open",
        GroupAccessPolicy::Disabled => "disabled",
    }
}

fn parse_group_policy(s: &str) -> GroupAccessPolicy {
    match s {
        "open" => GroupAccessPolicy::Open,
        "disabled" => GroupAccessPolicy::Disabled,
        _ => GroupAccessPolicy::Allowlist,
    }
}

impl Store {
    // ------------------------------------------------------------
    // Bots 主索引 CRUD
    // ------------------------------------------------------------

    pub fn upsert_bot(&self, rec: &BotSummaryRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let tags_json = serde_json::to_string(&rec.tags)?;
        conn.execute(
            r#"
            INSERT INTO bots (id, name, description, avatar, enabled, tags_json, runtime_id, model, config_path, config_hash, created_at, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                avatar = excluded.avatar,
                enabled = excluded.enabled,
                tags_json = excluded.tags_json,
                runtime_id = excluded.runtime_id,
                model = excluded.model,
                config_path = excluded.config_path,
                config_hash = excluded.config_hash,
                updated_at = excluded.updated_at
            "#,
            params![
                rec.id,
                rec.name,
                rec.description,
                rec.avatar,
                if rec.enabled { 1 } else { 0 },
                tags_json,
                rec.runtime_id,
                rec.model,
                rec.config_path,
                rec.config_hash,
                rec.created_at,
                rec.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_bot(&self, bot_id: &str) -> Result<Option<BotSummaryRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                r#"
                SELECT id, name, description, avatar, enabled, tags_json, runtime_id, model, config_path, config_hash, created_at, updated_at
                FROM bots WHERE id = ?1
                "#,
                params![bot_id],
                |r| {
                    let tags_json: String = r.get(5)?;
                    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
                    Ok(BotSummaryRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        description: r.get(2)?,
                        avatar: r.get(3)?,
                        enabled: r.get::<_, i64>(4)? != 0,
                        tags,
                        runtime_id: r.get(6)?,
                        model: r.get(7)?,
                        config_path: r.get(8)?,
                        config_hash: r.get(9)?,
                        created_at: r.get(10)?,
                        updated_at: r.get(11)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_bots(
        &self,
        tag: Option<&str>,
        enabled_only: bool,
    ) -> Result<Vec<BotSummaryRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, name, description, avatar, enabled, tags_json, runtime_id, model, config_path, config_hash, created_at, updated_at
            FROM bots
            ORDER BY id ASC
            "#,
        )?;
        let rows = stmt.query_map([], |r| {
            let tags_json: String = r.get(5)?;
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            Ok(BotSummaryRecord {
                id: r.get(0)?,
                name: r.get(1)?,
                description: r.get(2)?,
                avatar: r.get(3)?,
                enabled: r.get::<_, i64>(4)? != 0,
                tags,
                runtime_id: r.get(6)?,
                model: r.get(7)?,
                config_path: r.get(8)?,
                config_hash: r.get(9)?,
                created_at: r.get(10)?,
                updated_at: r.get(11)?,
            })
        })?;

        let tag_filter = tag.map(str::trim).filter(|s| !s.is_empty());
        let mut out = Vec::new();
        for item in rows {
            let rec = item?;
            if enabled_only && !rec.enabled {
                continue;
            }
            if let Some(t) = tag_filter {
                if !rec.tags.iter().any(|x| x == t) {
                    continue;
                }
            }
            out.push(rec);
        }
        Ok(out)
    }

    pub fn set_bot_enabled(&self, bot_id: &str, enabled: bool) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        let affected = conn.execute(
            "UPDATE bots SET enabled = ?1, updated_at = ?2 WHERE id = ?3",
            params![if enabled { 1 } else { 0 }, now, bot_id],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("bot `{bot_id}`")));
        }
        Ok(())
    }

    pub fn delete_bot(&self, bot_id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM bots WHERE id = ?1", params![bot_id])?;
        Ok(())
    }

    // ------------------------------------------------------------
    // Workflow / Channel Bindings 投影同步
    // ------------------------------------------------------------

    pub fn replace_bot_workflow_bindings(
        &self,
        bot_id: &str,
        bindings: &[BotWorkflowBindingConfig],
    ) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM bot_workflow_bindings WHERE bot_id = ?1",
            params![bot_id],
        )?;
        for (idx, wb) in bindings.iter().enumerate() {
            let logical_id = if wb.id.trim().is_empty() {
                format!("wf-{idx}")
            } else {
                wb.id.clone()
            };
            // 存储层主键带上 bot_id 命名空间，避免用户手动复制 bot.toml 时跨 Bot 冲突
            let pk = format!("{bot_id}::{logical_id}");
            let events_json = serde_json::to_string(&wb.events)?;
            tx.execute(
                r#"
                INSERT INTO bot_workflow_bindings
                    (id, bot_id, workflow_id, workspace_id, mode, description, events_json, schedule_cron, notify_target, auto_create_room, enabled)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                "#,
                params![
                    pk,
                    bot_id,
                    wb.workflow_id,
                    wb.workspace_id,
                    workflow_mode_str(wb.mode),
                    wb.description,
                    events_json,
                    wb.schedule,
                    wb.notify_target,
                    if wb.auto_create_room { 1 } else { 0 },
                    if wb.enabled { 1 } else { 0 },
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_bot_workflow_bindings(
        &self,
        bot_id: &str,
    ) -> Result<Vec<BotWorkflowBindingConfig>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, workflow_id, workspace_id, mode, description, events_json, schedule_cron, notify_target, auto_create_room, enabled
            FROM bot_workflow_bindings WHERE bot_id = ?1 ORDER BY id ASC
            "#,
        )?;
        let rows = stmt.query_map(params![bot_id], |r| {
            let raw_id: String = r.get(0)?;
            let prefix = format!("{bot_id}::");
            let id = raw_id
                .strip_prefix(&prefix)
                .unwrap_or(&raw_id)
                .to_string();
            let mode_s: String = r.get(3)?;
            let events_json: String = r.get(5)?;
            let events: Vec<String> = serde_json::from_str(&events_json).unwrap_or_default();
            Ok(BotWorkflowBindingConfig {
                id,
                workflow_id: r.get(1)?,
                workspace_id: r.get(2)?,
                mode: parse_workflow_mode(&mode_s),
                description: r.get(4)?,
                events,
                schedule: r.get(6)?,
                notify_target: r.get(7)?,
                auto_create_room: r.get::<_, i64>(8)? != 0,
                enabled: r.get::<_, i64>(9)? != 0,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn replace_bot_channel_bindings(
        &self,
        bot_id: &str,
        bindings: &[BotChannelBindingConfig],
    ) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        tx.execute(
            "DELETE FROM bot_channel_bindings WHERE bot_id = ?1",
            params![bot_id],
        )?;
        for cb in bindings {
            let id = format!("{bot_id}::{}", cb.account_id);
            let allowed_chats_json = serde_json::to_string(&cb.allowed_chats)?;
            let allowed_users_json = serde_json::to_string(&cb.allowed_users)?;
            tx.execute(
                r#"
                INSERT INTO bot_channel_bindings
                    (id, bot_id, account_id, dm_policy, group_policy, require_mention, ignore_mention_all, allowed_chats_json, allowed_users_json, is_primary)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                "#,
                params![
                    id,
                    bot_id,
                    cb.account_id,
                    dm_policy_str(cb.dm_policy),
                    group_policy_str(cb.group_policy),
                    if cb.require_mention_in_group { 1 } else { 0 },
                    if cb.ignore_mention_all { 1 } else { 0 },
                    allowed_chats_json,
                    allowed_users_json,
                    if cb.is_primary { 1 } else { 0 },
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 查询指定全局 IM 账号是否已被其他 Bot 独占绑定；若已占用则返回 `Some((bot_id, bot_name))`。
    pub fn find_bot_bound_to_channel_account(
        &self,
        account_id: &str,
        exclude_bot_id: Option<&str>,
    ) -> Result<Option<(String, String)>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                r#"
                SELECT bcb.bot_id, COALESCE(NULLIF(TRIM(b.name), ''), bcb.bot_id)
                FROM bot_channel_bindings bcb
                LEFT JOIN bots b ON b.id = bcb.bot_id
                WHERE bcb.account_id = ?1 AND (?2 IS NULL OR bcb.bot_id <> ?2)
                ORDER BY bcb.bot_id ASC
                LIMIT 1
                "#,
                params![account_id, exclude_bot_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_bot_channel_bindings(
        &self,
        bot_id: &str,
    ) -> Result<Vec<BotChannelBindingConfig>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT account_id, dm_policy, group_policy, require_mention, ignore_mention_all, allowed_chats_json, allowed_users_json, is_primary
            FROM bot_channel_bindings WHERE bot_id = ?1 ORDER BY account_id ASC
            "#,
        )?;
        let rows = stmt.query_map(params![bot_id], |r| {
            let dm_s: String = r.get(1)?;
            let gp_s: String = r.get(2)?;
            let chats_json: String = r.get(5)?;
            let users_json: String = r.get(6)?;
            Ok(BotChannelBindingConfig {
                account_id: r.get(0)?,
                dm_policy: parse_dm_policy(&dm_s),
                group_policy: parse_group_policy(&gp_s),
                require_mention_in_group: r.get::<_, i64>(3)? != 0,
                ignore_mention_all: r.get::<_, i64>(4)? != 0,
                allowed_chats: serde_json::from_str(&chats_json).unwrap_or_default(),
                allowed_users: serde_json::from_str(&users_json).unwrap_or_default(),
                is_primary: r.get::<_, i64>(7)? != 0,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    // ------------------------------------------------------------
    // Bot Audit Logs
    // ------------------------------------------------------------

    pub fn insert_bot_audit_log(&self, rec: &BotAuditLogRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO bot_audit_logs (id, bot_id, action, risk_level, decision, target_ref, payload_summary, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
            params![
                rec.id,
                rec.bot_id,
                rec.action,
                risk_level_str(rec.risk_level),
                rec.decision,
                rec.target_ref,
                rec.payload_summary,
                rec.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn list_bot_audit_logs(
        &self,
        bot_id: &str,
        limit: usize,
    ) -> Result<Vec<BotAuditLogRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, bot_id, action, risk_level, decision, target_ref, payload_summary, created_at
            FROM bot_audit_logs
            WHERE bot_id = ?1
            ORDER BY created_at DESC
            LIMIT ?2
            "#,
        )?;
        let rows = stmt.query_map(params![bot_id, limit as i64], |r| {
            let rl: String = r.get(3)?;
            Ok(BotAuditLogRecord {
                id: r.get(0)?,
                bot_id: r.get(1)?,
                action: r.get(2)?,
                risk_level: parse_risk_level(&rl),
                decision: r.get(4)?,
                target_ref: r.get(5)?,
                payload_summary: r.get(6)?,
                created_at: r.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    // ------------------------------------------------------------
    // Action Items 一等行动项
    // ------------------------------------------------------------

    pub fn upsert_action_item(&self, rec: &ActionItemRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO action_items (
                id, title, description, priority, status, owner_kind, owner_ref,
                creator_bot_id, source, linked_workspace_id, linked_flow_id,
                linked_room_id, linked_external_chat_id, due_at, next_followup_at,
                last_nudged_at, created_at, updated_at
            ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11,
                ?12, ?13, ?14, ?15,
                ?16, ?17, ?18
            )
            ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                description = excluded.description,
                priority = excluded.priority,
                status = excluded.status,
                owner_kind = excluded.owner_kind,
                owner_ref = excluded.owner_ref,
                linked_workspace_id = excluded.linked_workspace_id,
                linked_flow_id = excluded.linked_flow_id,
                linked_room_id = excluded.linked_room_id,
                linked_external_chat_id = excluded.linked_external_chat_id,
                due_at = excluded.due_at,
                next_followup_at = excluded.next_followup_at,
                last_nudged_at = excluded.last_nudged_at,
                updated_at = excluded.updated_at
            "#,
            params![
                rec.id,
                rec.title,
                rec.description,
                rec.priority.as_str(),
                rec.status.as_str(),
                rec.owner_kind,
                rec.owner_ref,
                rec.creator_bot_id,
                rec.source,
                rec.linked_workspace_id,
                rec.linked_flow_id,
                rec.linked_room_id,
                rec.linked_external_chat_id,
                rec.due_at,
                rec.next_followup_at,
                rec.last_nudged_at,
                rec.created_at,
                rec.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_action_item(&self, id: &str) -> Result<Option<ActionItemRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                r#"
                SELECT
                    id, title, description, priority, status, owner_kind, owner_ref,
                    creator_bot_id, source, linked_workspace_id, linked_flow_id,
                    linked_room_id, linked_external_chat_id, due_at, next_followup_at,
                    last_nudged_at, created_at, updated_at
                FROM action_items WHERE id = ?1
                "#,
                params![id],
                row_to_action_item,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_action_items(
        &self,
        filter: &ActionItemFilter,
    ) -> Result<Vec<ActionItemRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT
                id, title, description, priority, status, owner_kind, owner_ref,
                creator_bot_id, source, linked_workspace_id, linked_flow_id,
                linked_room_id, linked_external_chat_id, due_at, next_followup_at,
                last_nudged_at, created_at, updated_at
            FROM action_items
            ORDER BY
                CASE priority WHEN 'p0' THEN 0 WHEN 'p1' THEN 1 WHEN 'p2' THEN 2 ELSE 3 END ASC,
                updated_at DESC
            "#,
        )?;
        let rows = stmt.query_map([], row_to_action_item)?;
        let mut out = Vec::new();
        for item in rows {
            let rec = item?;
            if filter.active_only && !rec.status.is_active() {
                continue;
            }
            if let Some(st) = filter.status {
                if rec.status != st {
                    continue;
                }
            }
            if let Some(owner) = filter.owner_ref.as_deref().filter(|s| !s.is_empty()) {
                let full_owner = format!("{}:{}", rec.owner_kind, rec.owner_ref);
                if rec.owner_ref != owner && full_owner != owner {
                    continue;
                }
            }
            if let Some(fid) = filter.flow_id.as_deref().filter(|s| !s.is_empty()) {
                if rec.linked_flow_id.as_deref() != Some(fid) {
                    continue;
                }
            }
            if let Some(rid) = filter.room_id.as_deref().filter(|s| !s.is_empty()) {
                if rec.linked_room_id.as_deref() != Some(rid) {
                    continue;
                }
            }
            out.push(rec);
        }
        Ok(out)
    }

    pub fn update_action_item_status(
        &self,
        id: &str,
        status: ActionItemStatus,
        append_note: Option<&str>,
    ) -> Result<ActionItemRecord, StoreError> {
        let mut item = self
            .get_action_item(id)?
            .ok_or_else(|| StoreError::NotFound(format!("action_item `{id}`")))?;
        item.status = status;
        if let Some(note) = append_note.map(str::trim).filter(|s| !s.is_empty()) {
            if item.description.is_empty() {
                item.description = note.to_string();
            } else {
                item.description.push('\n');
                item.description.push_str(note);
            }
        }
        item.updated_at = Utc::now().to_rfc3339();
        self.upsert_action_item(&item)?;
        Ok(item)
    }

    // ------------------------------------------------------------
    // Channel Accounts（预留给 M2）
    // ------------------------------------------------------------

    pub fn upsert_channel_account(&self, rec: &ChannelAccountRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO channel_accounts
                (id, kind, display_name, region, transport, app_id, secret_ref, bot_external_id, enabled, status, last_error, updated_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(id) DO UPDATE SET
                kind = excluded.kind,
                display_name = excluded.display_name,
                region = excluded.region,
                transport = excluded.transport,
                app_id = excluded.app_id,
                secret_ref = excluded.secret_ref,
                bot_external_id = excluded.bot_external_id,
                enabled = excluded.enabled,
                status = excluded.status,
                last_error = excluded.last_error,
                updated_at = excluded.updated_at
            "#,
            params![
                rec.id,
                rec.kind,
                rec.display_name,
                rec.region,
                rec.transport,
                rec.app_id,
                rec.secret_ref,
                rec.bot_external_id,
                if rec.enabled { 1 } else { 0 },
                rec.status,
                rec.last_error,
                rec.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_channel_account(&self, id: &str) -> Result<Option<ChannelAccountRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                r#"
                SELECT ca.id, ca.kind, ca.display_name, ca.region, ca.transport, ca.app_id,
                       ca.secret_ref, ca.bot_external_id, ca.enabled, ca.status, ca.last_error, ca.updated_at,
                       (SELECT bcb.bot_id FROM bot_channel_bindings bcb
                        WHERE bcb.account_id = ca.id ORDER BY bcb.bot_id ASC LIMIT 1) AS bound_bot_id,
                       (SELECT COALESCE(NULLIF(TRIM(b.name), ''), bcb.bot_id) FROM bot_channel_bindings bcb
                        LEFT JOIN bots b ON b.id = bcb.bot_id
                        WHERE bcb.account_id = ca.id ORDER BY bcb.bot_id ASC LIMIT 1) AS bound_bot_name
                FROM channel_accounts ca
                WHERE ca.id = ?1
                "#,
                params![id],
                row_to_channel_account,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_channel_accounts(&self) -> Result<Vec<ChannelAccountRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT ca.id, ca.kind, ca.display_name, ca.region, ca.transport, ca.app_id,
                   ca.secret_ref, ca.bot_external_id, ca.enabled, ca.status, ca.last_error, ca.updated_at,
                   (SELECT bcb.bot_id FROM bot_channel_bindings bcb
                    WHERE bcb.account_id = ca.id ORDER BY bcb.bot_id ASC LIMIT 1) AS bound_bot_id,
                   (SELECT COALESCE(NULLIF(TRIM(b.name), ''), bcb.bot_id) FROM bot_channel_bindings bcb
                    LEFT JOIN bots b ON b.id = bcb.bot_id
                    WHERE bcb.account_id = ca.id ORDER BY bcb.bot_id ASC LIMIT 1) AS bound_bot_name
            FROM channel_accounts ca
            ORDER BY ca.id ASC
            "#,
        )?;
        let rows = stmt.query_map([], row_to_channel_account)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn delete_channel_account(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM channel_accounts WHERE id = ?1", params![id])?;
        Ok(())
    }

    // ------------------------------------------------------------
    // Channel Pairings 陌生私聊配对审批
    // ------------------------------------------------------------

    pub fn create_channel_pairing(&self, rec: &ChannelPairingRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO channel_pairings
                (code, account_id, external_user_id, display_name, status, expires_at, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(code) DO UPDATE SET
                display_name = excluded.display_name,
                status = excluded.status,
                expires_at = excluded.expires_at
            "#,
            params![
                rec.code,
                rec.account_id,
                rec.external_user_id,
                rec.display_name,
                rec.status,
                rec.expires_at,
                rec.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn get_channel_pairing(&self, code: &str) -> Result<Option<ChannelPairingRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT code, account_id, external_user_id, display_name, status, expires_at, created_at
            FROM channel_pairings WHERE code = ?1
            "#,
            params![code],
            row_to_channel_pairing,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_channel_pairings(
        &self,
        pending_only: bool,
    ) -> Result<Vec<ChannelPairingRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let sql = if pending_only {
            r#"
            SELECT code, account_id, external_user_id, display_name, status, expires_at, created_at
            FROM channel_pairings WHERE status = 'pending' ORDER BY created_at DESC
            "#
        } else {
            r#"
            SELECT code, account_id, external_user_id, display_name, status, expires_at, created_at
            FROM channel_pairings ORDER BY created_at DESC
            "#
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_channel_pairing)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn resolve_channel_pairing(
        &self,
        code: &str,
        approved: bool,
    ) -> Result<ChannelPairingRecord, StoreError> {
        let status = if approved { "approved" } else { "rejected" };
        let conn = self.conn.lock().unwrap();
        let affected = conn.execute(
            "UPDATE channel_pairings SET status = ?1 WHERE code = ?2",
            params![status, code],
        )?;
        if affected == 0 {
            return Err(StoreError::NotFound(format!("channel_pairing `{code}`")));
        }
        conn.query_row(
            r#"
            SELECT code, account_id, external_user_id, display_name, status, expires_at, created_at
            FROM channel_pairings WHERE code = ?1
            "#,
            params![code],
            row_to_channel_pairing,
        )
        .map_err(Into::into)
    }

    pub fn is_channel_user_approved(
        &self,
        account_id: &str,
        external_user_id: &str,
    ) -> Result<bool, StoreError> {
        let conn = self.conn.lock().unwrap();
        let exists: Option<i64> = conn
            .query_row(
                r#"
                SELECT 1 FROM channel_pairings
                WHERE account_id = ?1 AND external_user_id = ?2 AND status = 'approved'
                LIMIT 1
                "#,
                params![account_id, external_user_id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(exists.is_some())
    }

    // ------------------------------------------------------------
    // Inbound Dedup 多机器人同群入站全局去重
    // ------------------------------------------------------------

    /// 原子登记入站消息去重键：首次写入返回 `true`，重复到达返回 `false`。
    #[allow(clippy::too_many_arguments)]
    pub fn try_record_inbound_dedup(
        &self,
        dedup_key: &str,
        channel_kind: &str,
        external_chat_id: &str,
        external_message_id: &str,
        first_account_id: &str,
        resolved_room_id: Option<&str>,
        mentions_json: &str,
    ) -> Result<bool, StoreError> {
        let conn = self.conn.lock().unwrap();
        let now = Utc::now().to_rfc3339();
        let inserted = conn.execute(
            r#"
            INSERT OR IGNORE INTO inbound_dedup
                (dedup_key, channel_kind, external_chat_id, external_message_id, first_account_id, resolved_room_id, mentions_json, created_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            "#,
            params![
                dedup_key,
                channel_kind,
                external_chat_id,
                external_message_id,
                first_account_id,
                resolved_room_id,
                mentions_json,
                now,
            ],
        )?;
        Ok(inserted > 0)
    }

    pub fn prune_inbound_dedup_before(&self, cutoff_iso: &str) -> Result<usize, StoreError> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM inbound_dedup WHERE created_at < ?1",
            params![cutoff_iso],
        )?;
        Ok(n)
    }

    // ------------------------------------------------------------
    // Collaboration Rooms 统一协作群聊（站内 + 飞书双向桥接）
    // ------------------------------------------------------------

    pub fn upsert_room(&self, room: &CollaborationRoomRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let bb_json = serde_json::to_string(&room.blackboard)?;
        conn.execute(
            r#"
            INSERT INTO collaboration_rooms (
                id, name, topic, blackboard_json, primary_bot_id,
                external_channel_kind, external_account_id, external_chat_id,
                max_bot_hops, archived, created_at, avatar
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                topic = excluded.topic,
                blackboard_json = excluded.blackboard_json,
                primary_bot_id = excluded.primary_bot_id,
                external_channel_kind = excluded.external_channel_kind,
                external_account_id = excluded.external_account_id,
                external_chat_id = excluded.external_chat_id,
                max_bot_hops = excluded.max_bot_hops,
                archived = excluded.archived,
                avatar = excluded.avatar
            "#,
            params![
                room.id,
                room.name,
                room.topic,
                bb_json,
                room.primary_bot_id,
                room.external_channel_kind,
                room.external_account_id,
                room.external_chat_id,
                room.max_bot_hops as i64,
                if room.archived { 1 } else { 0 },
                room.created_at,
                room.avatar,
            ],
        )?;
        Ok(())
    }

    pub fn get_room(&self, room_id: &str) -> Result<Option<CollaborationRoomRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT id, name, topic, blackboard_json, primary_bot_id,
                   external_channel_kind, external_account_id, external_chat_id,
                   max_bot_hops, archived, created_at, avatar
            FROM collaboration_rooms WHERE id = ?1
            "#,
            params![room_id],
            row_to_room,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn find_room_by_external_chat(
        &self,
        channel_kind: &str,
        external_chat_id: &str,
    ) -> Result<Option<CollaborationRoomRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            r#"
            SELECT id, name, topic, blackboard_json, primary_bot_id,
                   external_channel_kind, external_account_id, external_chat_id,
                   max_bot_hops, archived, created_at, avatar
            FROM collaboration_rooms
            WHERE external_channel_kind = ?1 AND external_chat_id = ?2 AND archived = 0
            LIMIT 1
            "#,
            params![channel_kind, external_chat_id],
            row_to_room,
        )
        .optional()
        .map_err(Into::into)
    }

    pub fn list_rooms(
        &self,
        include_archived: bool,
    ) -> Result<Vec<CollaborationRoomRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let sql = if include_archived {
            r#"
            SELECT id, name, topic, blackboard_json, primary_bot_id,
                   external_channel_kind, external_account_id, external_chat_id,
                   max_bot_hops, archived, created_at, avatar
            FROM collaboration_rooms ORDER BY created_at DESC
            "#
        } else {
            r#"
            SELECT id, name, topic, blackboard_json, primary_bot_id,
                   external_channel_kind, external_account_id, external_chat_id,
                   max_bot_hops, archived, created_at, avatar
            FROM collaboration_rooms WHERE archived = 0 ORDER BY created_at DESC
            "#
        };
        let mut stmt = conn.prepare(sql)?;
        let rows = stmt.query_map([], row_to_room)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn set_room_archived(
        &self,
        room_id: &str,
        archived: bool,
    ) -> Result<CollaborationRoomRecord, StoreError> {
        let mut room = self
            .get_room(room_id)?
            .ok_or_else(|| StoreError::NotFound(format!("room `{room_id}`")))?;
        room.archived = archived;
        self.upsert_room(&room)?;
        Ok(room)
    }

    pub fn update_room_blackboard(
        &self,
        room_id: &str,
        blackboard: RoomBlackboard,
    ) -> Result<CollaborationRoomRecord, StoreError> {
        let mut room = self
            .get_room(room_id)?
            .ok_or_else(|| StoreError::NotFound(format!("room `{room_id}`")))?;
        room.blackboard = blackboard;
        self.upsert_room(&room)?;
        Ok(room)
    }

    pub fn bind_room_external_chat(
        &self,
        room_id: &str,
        channel_kind: &str,
        account_id: &str,
        external_chat_id: &str,
    ) -> Result<CollaborationRoomRecord, StoreError> {
        let mut room = self
            .get_room(room_id)?
            .ok_or_else(|| StoreError::NotFound(format!("room `{room_id}`")))?;
        room.external_channel_kind = Some(channel_kind.to_string());
        room.external_account_id = Some(account_id.to_string());
        room.external_chat_id = Some(external_chat_id.to_string());
        self.upsert_room(&room)?;
        Ok(room)
    }

    pub fn upsert_room_member(&self, m: &RoomMemberRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO room_members
                (room_id, member_kind, member_id, display_name, external_id, bound_account_id, joined_at)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
            ON CONFLICT(room_id, member_kind, member_id) DO UPDATE SET
                display_name = COALESCE(excluded.display_name, room_members.display_name),
                external_id = excluded.external_id,
                bound_account_id = excluded.bound_account_id
            "#,
            params![
                m.room_id,
                m.member_kind,
                m.member_id,
                m.display_name,
                m.external_id,
                m.bound_account_id,
                m.joined_at,
            ],
        )?;
        Ok(())
    }

    pub fn remove_room_member(
        &self,
        room_id: &str,
        member_kind: &str,
        member_id: &str,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM room_members WHERE room_id = ?1 AND member_kind = ?2 AND member_id = ?3",
            params![room_id, member_kind, member_id],
        )?;
        Ok(())
    }

    pub fn list_room_members(&self, room_id: &str) -> Result<Vec<RoomMemberRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT room_id, member_kind, member_id, display_name, external_id, bound_account_id, joined_at
            FROM room_members WHERE room_id = ?1 ORDER BY member_kind ASC, joined_at ASC
            "#,
        )?;
        let rows = stmt.query_map(params![room_id], |r| {
            Ok(RoomMemberRecord {
                room_id: r.get(0)?,
                member_kind: r.get(1)?,
                member_id: r.get(2)?,
                display_name: r.get(3)?,
                external_id: r.get(4)?,
                bound_account_id: r.get(5)?,
                joined_at: r.get(6)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn insert_room_message(&self, msg: &RoomMessageRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut content_obj = serde_json::Map::new();
        content_obj.insert("text".to_string(), serde_json::Value::String(msg.content.clone()));
        if !msg.mentions.is_empty() {
            if let Ok(v) = serde_json::to_value(&msg.mentions) {
                content_obj.insert("mentions".to_string(), v);
            }
        }
        if !msg.reactions.is_empty() {
            if let Ok(v) = serde_json::to_value(&msg.reactions) {
                content_obj.insert("reactions".to_string(), v);
            }
        }
        let content_json = serde_json::Value::Object(content_obj).to_string();
        conn.execute(
            r#"
            INSERT INTO room_messages (
                id, room_id, sender_kind, sender_id, external_message_id,
                reply_to_id, hop_depth, content_json, card_state_json, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            "#,
            params![
                msg.id,
                msg.room_id,
                msg.sender_kind,
                msg.sender_id,
                msg.external_message_id,
                msg.reply_to_id,
                msg.hop_depth as i64,
                content_json,
                msg.card_state_json,
                msg.created_at,
            ],
        )?;
        Ok(())
    }

    /// 按 `(actor_kind, actor_id)` 幂等写入或更新某条群消息上的表情状态回复（零 Schema 迁移，复用 `content_json.reactions`）。
    pub fn upsert_room_message_reaction(
        &self,
        room_id: &str,
        message_id: &str,
        reaction: &RoomMessageReaction,
    ) -> Result<Option<RoomMessageRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let existing: Option<(
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            i64,
            String,
            Option<String>,
            String,
        )> = conn
            .query_row(
                r#"
                SELECT room_id, sender_kind, sender_id, external_message_id,
                       reply_to_id, hop_depth, content_json, card_state_json, created_at
                FROM room_messages
                WHERE room_id = ?1 AND id = ?2
                "#,
                params![room_id, message_id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            row_room_id,
            sender_kind,
            sender_id,
            external_message_id,
            reply_to_id,
            hop_depth,
            raw_content_json,
            card_state_json,
            created_at,
        )) = existing
        else {
            return Ok(None);
        };

        let mut obj = match serde_json::from_str::<serde_json::Value>(&raw_content_json) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => {
                let mut map = serde_json::Map::new();
                map.insert("text".to_string(), serde_json::Value::String(raw_content_json.clone()));
                map
            }
        };

        let mut reactions: Vec<RoomMessageReaction> = obj
            .get("reactions")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        if let Some(slot) = reactions
            .iter_mut()
            .find(|r| r.actor_kind == reaction.actor_kind && r.actor_id == reaction.actor_id)
        {
            *slot = reaction.clone();
        } else {
            reactions.push(reaction.clone());
        }
        obj.insert(
            "reactions".to_string(),
            serde_json::to_value(&reactions).unwrap_or_else(|_| serde_json::json!([])),
        );
        let next_json = serde_json::Value::Object(obj.clone()).to_string();
        conn.execute(
            "UPDATE room_messages SET content_json = ?1 WHERE room_id = ?2 AND id = ?3",
            params![next_json, room_id, message_id],
        )?;

        let content = obj
            .get("text")
            .and_then(|v| v.as_str().map(ToString::to_string))
            .unwrap_or(raw_content_json);
        let mentions = obj
            .get("mentions")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        Ok(Some(RoomMessageRecord {
            id: message_id.to_string(),
            room_id: row_room_id,
            sender_kind,
            sender_id,
            external_message_id,
            reply_to_id,
            hop_depth: hop_depth.max(0) as u32,
            content,
            mentions,
            reactions,
            card_state_json,
            created_at,
        }))
    }

    pub fn list_room_messages(
        &self,
        room_id: &str,
        limit: usize,
    ) -> Result<Vec<RoomMessageRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, room_id, sender_kind, sender_id, external_message_id,
                   reply_to_id, hop_depth, content_json, card_state_json, created_at
            FROM (
                SELECT * FROM room_messages
                WHERE room_id = ?1
                ORDER BY created_at DESC
                LIMIT ?2
            ) ORDER BY created_at ASC
            "#,
        )?;
        let rows = stmt.query_map(params![room_id, limit as i64], |r| {
            let content_json: String = r.get(7)?;
            let parsed_json = serde_json::from_str::<serde_json::Value>(&content_json).ok();
            let content = parsed_json
                .as_ref()
                .and_then(|v| v["text"].as_str().map(ToString::to_string))
                .unwrap_or(content_json);
            let mentions = parsed_json
                .as_ref()
                .and_then(|v| v.get("mentions"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let reactions = parsed_json
                .as_ref()
                .and_then(|v| v.get("reactions"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            Ok(RoomMessageRecord {
                id: r.get(0)?,
                room_id: r.get(1)?,
                sender_kind: r.get(2)?,
                sender_id: r.get(3)?,
                external_message_id: r.get(4)?,
                reply_to_id: r.get(5)?,
                hop_depth: r.get::<_, i64>(6)?.max(0) as u32,
                content,
                mentions,
                reactions,
                card_state_json: r.get(8)?,
                created_at: r.get(9)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    // ------------------------------------------------------------
    // Bot Routines 运行态记录
    // ------------------------------------------------------------

    pub fn upsert_bot_routine_state(&self, rec: &BotRoutineStateRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO bot_routines
                (id, bot_id, routine_key, cron_expr, timezone, enabled, last_run_at, next_run_at, last_status)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(id) DO UPDATE SET
                cron_expr = excluded.cron_expr,
                timezone = excluded.timezone,
                enabled = excluded.enabled,
                last_run_at = excluded.last_run_at,
                next_run_at = excluded.next_run_at,
                last_status = excluded.last_status
            "#,
            params![
                rec.id,
                rec.bot_id,
                rec.routine_key,
                rec.cron_expr,
                rec.timezone,
                if rec.enabled { 1 } else { 0 },
                rec.last_run_at,
                rec.next_run_at,
                rec.last_status,
            ],
        )?;
        Ok(())
    }

    pub fn list_bot_routine_states(
        &self,
        bot_id: &str,
    ) -> Result<Vec<BotRoutineStateRecord>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r#"
            SELECT id, bot_id, routine_key, cron_expr, timezone, enabled, last_run_at, next_run_at, last_status
            FROM bot_routines WHERE bot_id = ?1 ORDER BY routine_key ASC
            "#,
        )?;
        let rows = stmt.query_map(params![bot_id], |r| {
            Ok(BotRoutineStateRecord {
                id: r.get(0)?,
                bot_id: r.get(1)?,
                routine_key: r.get(2)?,
                cron_expr: r.get(3)?,
                timezone: r.get(4)?,
                enabled: r.get::<_, i64>(5)? != 0,
                last_run_at: r.get(6)?,
                next_run_at: r.get(7)?,
                last_status: r.get(8)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }
}

fn row_to_room(r: &rusqlite::Row<'_>) -> rusqlite::Result<CollaborationRoomRecord> {
    let bb_json: String = r.get(3)?;
    let blackboard: RoomBlackboard = serde_json::from_str(&bb_json).unwrap_or_default();
    Ok(CollaborationRoomRecord {
        id: r.get(0)?,
        name: r.get(1)?,
        topic: r.get(2)?,
        blackboard,
        primary_bot_id: r.get(4)?,
        external_channel_kind: r.get(5)?,
        external_account_id: r.get(6)?,
        external_chat_id: r.get(7)?,
        max_bot_hops: r.get::<_, i64>(8)?.max(1) as u32,
        archived: r.get::<_, i64>(9)? != 0,
        created_at: r.get(10)?,
        avatar: r.get(11)?,
    })
}

fn row_to_channel_pairing(r: &rusqlite::Row<'_>) -> rusqlite::Result<ChannelPairingRecord> {
    Ok(ChannelPairingRecord {
        code: r.get(0)?,
        account_id: r.get(1)?,
        external_user_id: r.get(2)?,
        display_name: r.get(3)?,
        status: r.get(4)?,
        expires_at: r.get(5)?,
        created_at: r.get(6)?,
    })
}

fn row_to_action_item(r: &rusqlite::Row<'_>) -> rusqlite::Result<ActionItemRecord> {
    let prio_s: String = r.get(3)?;
    let status_s: String = r.get(4)?;
    Ok(ActionItemRecord {
        id: r.get(0)?,
        title: r.get(1)?,
        description: r.get(2)?,
        priority: parse_priority(&prio_s),
        status: parse_action_status(&status_s),
        owner_kind: r.get(5)?,
        owner_ref: r.get(6)?,
        creator_bot_id: r.get(7)?,
        source: r.get(8)?,
        linked_workspace_id: r.get(9)?,
        linked_flow_id: r.get(10)?,
        linked_room_id: r.get(11)?,
        linked_external_chat_id: r.get(12)?,
        due_at: r.get(13)?,
        next_followup_at: r.get(14)?,
        last_nudged_at: r.get(15)?,
        created_at: r.get(16)?,
        updated_at: r.get(17)?,
    })
}

fn row_to_channel_account(r: &rusqlite::Row<'_>) -> rusqlite::Result<ChannelAccountRecord> {
    Ok(ChannelAccountRecord {
        id: r.get(0)?,
        kind: r.get(1)?,
        display_name: r.get(2)?,
        region: r.get(3)?,
        transport: r.get(4)?,
        app_id: r.get(5)?,
        secret_ref: r.get(6)?,
        bot_external_id: r.get(7)?,
        enabled: r.get::<_, i64>(8)? != 0,
        status: r.get(9)?,
        last_error: r.get(10)?,
        updated_at: r.get(11)?,
        bound_bot_id: r.get(12)?,
        bound_bot_name: r.get(13)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bot_store_full_crud_and_idempotent_schema() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let _store = Store::open(&db_path).unwrap();
        // 再次打开验证幂等建表
        let store = Store::open(&db_path).unwrap();

        let now = Utc::now().to_rfc3339();
        let bot = BotSummaryRecord {
            id: "alpha".into(),
            name: "Alpha 助手".into(),
            description: "测试".into(),
            avatar: None,
            enabled: true,
            tags: vec!["ops".into(), "release".into()],
            runtime_id: Some("codex".into()),
            model: Some("default".into()),
            config_path: "/tmp/bots/alpha/bot.toml".into(),
            config_hash: "abc123".into(),
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        store.upsert_bot(&bot).unwrap();
        assert_eq!(store.list_bots(None, false).unwrap().len(), 1);
        assert_eq!(store.list_bots(Some("ops"), true).unwrap().len(), 1);
        assert_eq!(store.list_bots(Some("missing"), true).unwrap().len(), 0);

        store.set_bot_enabled("alpha", false).unwrap();
        assert!(store.list_bots(None, true).unwrap().is_empty());
        assert!(!store.get_bot("alpha").unwrap().unwrap().enabled);

        // Bindings
        store
            .replace_bot_workflow_bindings(
                "alpha",
                &[BotWorkflowBindingConfig {
                    id: "wb1".into(),
                    workflow_id: "wf-a".into(),
                    mode: BotWorkflowBindingMode::Supervisor,
                    workspace_id: Some("ws-1".into()),
                    description: "监控".into(),
                    events: vec!["flow_failed".into()],
                    schedule: None,
                    notify_target: None,
                    auto_create_room: false,
                    enabled: true,
                }],
            )
            .unwrap();
        assert_eq!(store.list_bot_workflow_bindings("alpha").unwrap().len(), 1);

        store
            .replace_bot_channel_bindings(
                "alpha",
                &[BotChannelBindingConfig {
                    account_id: "feishu-1".into(),
                    dm_policy: DmPolicy::Pairing,
                    group_policy: GroupAccessPolicy::Allowlist,
                    require_mention_in_group: true,
                    ignore_mention_all: true,
                    allowed_chats: vec!["oc_1".into()],
                    allowed_users: vec![],
                    is_primary: true,
                }],
            )
            .unwrap();
        assert_eq!(store.list_bot_channel_bindings("alpha").unwrap().len(), 1);

        // Audit logs
        store
            .insert_bot_audit_log(&BotAuditLogRecord {
                id: "aud-1".into(),
                bot_id: "alpha".into(),
                action: "read_state".into(),
                risk_level: RiskLevel::L0,
                decision: "allow".into(),
                target_ref: Some("ws-1".into()),
                payload_summary: "查看状态".into(),
                created_at: now.clone(),
            })
            .unwrap();
        assert_eq!(store.list_bot_audit_logs("alpha", 10).unwrap().len(), 1);

        // ActionItem
        let action = ActionItemRecord {
            id: "act-1".into(),
            title: "确认发布窗口".into(),
            description: "周五前".into(),
            priority: ActionPriority::P1,
            status: ActionItemStatus::Open,
            owner_kind: "human".into(),
            owner_ref: "ou_123".into(),
            creator_bot_id: Some("alpha".into()),
            source: "manual".into(),
            linked_workspace_id: Some("ws-1".into()),
            linked_flow_id: Some("flow-1".into()),
            linked_room_id: None,
            linked_external_chat_id: None,
            due_at: None,
            next_followup_at: None,
            last_nudged_at: None,
            created_at: now.clone(),
            updated_at: now.clone(),
        };
        store.upsert_action_item(&action).unwrap();
        let active = store
            .list_action_items(&ActionItemFilter {
                active_only: true,
                flow_id: Some("flow-1".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(active.len(), 1);

        store
            .update_action_item_status("act-1", ActionItemStatus::Done, Some("已确认"))
            .unwrap();
        let done = store.get_action_item("act-1").unwrap().unwrap();
        assert_eq!(done.status, ActionItemStatus::Done);
        assert!(done.description.contains("已确认"));

        // ChannelAccount
        store
            .upsert_channel_account(&ChannelAccountRecord {
                id: "feishu-1".into(),
                kind: "feishu".into(),
                display_name: "主飞书机器人".into(),
                region: "feishu".into(),
                transport: "websocket".into(),
                app_id: "cli_xxx".into(),
                secret_ref: "env:FEISHU_SECRET_1".into(),
                bot_external_id: None,
                enabled: true,
                status: "disconnected".into(),
                last_error: None,
                updated_at: now,
                bound_bot_id: None,
                bound_bot_name: None,
            })
            .unwrap();
        assert_eq!(store.list_channel_accounts().unwrap().len(), 1);
        store
            .replace_bot_channel_bindings(
                "alpha",
                &[BotChannelBindingConfig {
                    account_id: "feishu-1".into(),
                    dm_policy: DmPolicy::Pairing,
                    group_policy: GroupAccessPolicy::Allowlist,
                    require_mention_in_group: true,
                    ignore_mention_all: true,
                    allowed_chats: vec![],
                    allowed_users: vec![],
                    is_primary: true,
                }],
            )
            .unwrap();
        let bound_accs = store.list_channel_accounts().unwrap();
        assert_eq!(bound_accs[0].bound_bot_id.as_deref(), Some("alpha"));
        assert_eq!(bound_accs[0].bound_bot_name.as_deref(), Some("Alpha 助手"));
        assert_eq!(
            store
                .find_bot_bound_to_channel_account("feishu-1", Some("beta"))
                .unwrap(),
            Some(("alpha".into(), "Alpha 助手".into()))
        );
        assert!(store
            .find_bot_bound_to_channel_account("feishu-1", Some("alpha"))
            .unwrap()
            .is_none());
        store.delete_channel_account("feishu-1").unwrap();
        assert!(store.list_channel_accounts().unwrap().is_empty());

        // 级联删除 Bot
        store.delete_bot("alpha").unwrap();
        assert!(store.get_bot("alpha").unwrap().is_none());
        assert!(store.list_bot_workflow_bindings("alpha").unwrap().is_empty());
        assert!(store.list_bot_channel_bindings("alpha").unwrap().is_empty());
        assert!(store.list_bot_audit_logs("alpha", 10).unwrap().is_empty());
    }

    #[test]
    fn channel_pairings_and_inbound_dedup() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("pairing.db")).unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_channel_account(&ChannelAccountRecord {
                id: "feishu-a".into(),
                kind: "feishu".into(),
                display_name: "飞书 A".into(),
                region: "feishu".into(),
                transport: "websocket".into(),
                app_id: "cli_a".into(),
                secret_ref: "env:A".into(),
                bot_external_id: None,
                enabled: true,
                status: "disconnected".into(),
                last_error: None,
                updated_at: now.clone(),
                bound_bot_id: None,
                bound_bot_name: None,
            })
            .unwrap();

        store
            .create_channel_pairing(&ChannelPairingRecord {
                code: "123456".into(),
                account_id: "feishu-a".into(),
                external_user_id: "ou_guest".into(),
                display_name: "访客".into(),
                status: "pending".into(),
                expires_at: now.clone(),
                created_at: now.clone(),
            })
            .unwrap();
        assert!(!store.is_channel_user_approved("feishu-a", "ou_guest").unwrap());
        assert_eq!(store.list_channel_pairings(true).unwrap().len(), 1);

        let resolved = store.resolve_channel_pairing("123456", true).unwrap();
        assert_eq!(resolved.status, "approved");
        assert!(store.is_channel_user_approved("feishu-a", "ou_guest").unwrap());
        assert!(store.list_channel_pairings(true).unwrap().is_empty());

        // 入站全局去重
        assert!(store
            .try_record_inbound_dedup("feishu:oc_1:om_1", "feishu", "oc_1", "om_1", "feishu-a", None, "[]")
            .unwrap());
        assert!(!store
            .try_record_inbound_dedup("feishu:oc_1:om_1", "feishu", "oc_1", "om_1", "feishu-b", None, "[]")
            .unwrap());
    }

    #[test]
    fn collaboration_room_members_messages_and_routines_crud() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("rooms.db")).unwrap();
        let now = Utc::now().to_rfc3339();

        let room = CollaborationRoomRecord {
            id: "room-1".into(),
            name: "支付重构作战群".into(),
            topic: "推进重构".into(),
            blackboard: RoomBlackboard {
                goal: "完成支付网关迁移".into(),
                linked_workspace_id: Some("ws-1".into()),
                linked_flow_ids: vec!["flow-pay".into()],
                notes: vec!["注意灰度".into()],
            },
            primary_bot_id: Some("bot-a".into()),
            external_channel_kind: Some("feishu".into()),
            external_account_id: Some("feishu-a".into()),
            external_chat_id: Some("oc_pay".into()),
            max_bot_hops: 3,
            archived: false,
            created_at: now.clone(),
            avatar: Some("mark:rings".into()),
        };
        store.upsert_room(&room).unwrap();
        assert_eq!(
            store.get_room("room-1").unwrap().unwrap().avatar.as_deref(),
            Some("mark:rings")
        );
        assert_eq!(store.list_rooms(false).unwrap().len(), 1);
        assert!(store
            .find_room_by_external_chat("feishu", "oc_pay")
            .unwrap()
            .is_some());

        store
            .upsert_room_member(&RoomMemberRecord {
                room_id: "room-1".into(),
                member_kind: "bot".into(),
                member_id: "bot-a".into(),
                display_name: Some("助手 A".into()),
                external_id: Some("ou_bot_a".into()),
                bound_account_id: Some("feishu-a".into()),
                joined_at: now.clone(),
            })
            .unwrap();
        assert_eq!(store.list_room_members("room-1").unwrap().len(), 1);

        store
            .insert_room_message(&RoomMessageRecord {
                id: "msg-1".into(),
                room_id: "room-1".into(),
                sender_kind: "human".into(),
                sender_id: "owner".into(),
                external_message_id: Some("om_1".into()),
                reply_to_id: None,
                hop_depth: 0,
                content: "开始推进".into(),
                mentions: vec![zf_contracts::bot::RoomMentionRef {
                    kind: "bot".into(),
                    id: "bot-a".into(),
                    display_name: "助手 A".into(),
                }],
                reactions: Vec::new(),
                card_state_json: None,
                created_at: now.clone(),
            })
            .unwrap();
        let msgs = store.list_room_messages("room-1", 20).unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content, "开始推进");
        assert_eq!(msgs[0].mentions.len(), 1);
        assert_eq!(msgs[0].mentions[0].display_name, "助手 A");
        assert!(msgs[0].reactions.is_empty());

        // 校验 Reaction 幂等写入/更新与多成员共存
        let rx_working = RoomMessageReaction {
            emoji: "👀".into(),
            actor_kind: "bot".into(),
            actor_id: "bot-a".into(),
            actor_name: "助手 A".into(),
            status: "working".into(),
            created_at: now.clone(),
        };
        let after_work = store
            .upsert_room_message_reaction("room-1", "msg-1", &rx_working)
            .unwrap()
            .unwrap();
        assert_eq!(after_work.reactions.len(), 1);
        assert_eq!(after_work.reactions[0].emoji, "👀");
        assert_eq!(after_work.reactions[0].status, "working");

        let rx_done = RoomMessageReaction {
            emoji: "✅".into(),
            actor_kind: "bot".into(),
            actor_id: "bot-a".into(),
            actor_name: "助手 A".into(),
            status: "done".into(),
            created_at: now.clone(),
        };
        store
            .upsert_room_message_reaction("room-1", "msg-1", &rx_done)
            .unwrap();
        let rx_other = RoomMessageReaction {
            emoji: "👀".into(),
            actor_kind: "bot".into(),
            actor_id: "bot-b".into(),
            actor_name: "助手 B".into(),
            status: "working".into(),
            created_at: now.clone(),
        };
        store
            .upsert_room_message_reaction("room-1", "msg-1", &rx_other)
            .unwrap();
        let msgs_after_rx = store.list_room_messages("room-1", 20).unwrap();
        assert_eq!(msgs_after_rx[0].reactions.len(), 2);
        let ra = msgs_after_rx[0]
            .reactions
            .iter()
            .find(|r| r.actor_id == "bot-a")
            .unwrap();
        assert_eq!(ra.emoji, "✅");
        assert_eq!(ra.status, "done");

        store.set_room_archived("room-1", true).unwrap();
        assert!(store.list_rooms(false).unwrap().is_empty());
        assert_eq!(store.list_rooms(true).unwrap().len(), 1);

        // Bot Routine state
        store
            .upsert_bot(&BotSummaryRecord {
                id: "bot-a".into(),
                name: "Bot A".into(),
                description: String::new(),
                avatar: None,
                enabled: true,
                tags: vec![],
                runtime_id: None,
                model: None,
                config_path: "/tmp/bot-a.toml".into(),
                config_hash: "h".into(),
                created_at: now.clone(),
                updated_at: now.clone(),
            })
            .unwrap();
        store
            .upsert_bot_routine_state(&BotRoutineStateRecord {
                id: "bot-a::weekly".into(),
                bot_id: "bot-a".into(),
                routine_key: "weekly".into(),
                cron_expr: "0 18 * * 5".into(),
                timezone: "Asia/Shanghai".into(),
                enabled: true,
                last_run_at: Some(now),
                next_run_at: None,
                last_status: Some("ok".into()),
            })
            .unwrap();
        assert_eq!(store.list_bot_routine_states("bot-a").unwrap().len(), 1);
    }

    #[test]
    fn bot_messages_persist_and_filter_by_scope() {
        let store = Store::open_in_memory().unwrap();
        let now = Utc::now().to_rfc3339();
        store
            .upsert_bot(&BotSummaryRecord {
                id: "helper-a".into(),
                name: "Helper A".into(),
                description: String::new(),
                avatar: None,
                enabled: true,
                tags: vec![],
                runtime_id: Some("claude".into()),
                model: Some("sonnet".into()),
                config_path: "/tmp/helper-a.toml".into(),
                config_hash: "h".into(),
                created_at: now.clone(),
                updated_at: now,
            })
            .unwrap();

        let m1 = store
            .append_bot_message(&NewBotMessage {
                bot_id: "helper-a".into(),
                session_scope: "desktop:main".into(),
                role: "human".into(),
                runtime_id: None,
                model_id: None,
                content: "你好".into(),
                metadata_json: "{}".into(),
            })
            .unwrap();
        let _m2 = store
            .append_bot_message(&NewBotMessage {
                bot_id: "helper-a".into(),
                session_scope: "desktop:main".into(),
                role: "assistant".into(),
                runtime_id: Some("claude".into()),
                model_id: Some("sonnet".into()),
                content: "你好，有什么需要协助？".into(),
                metadata_json: "{}".into(),
            })
            .unwrap();
        let _other = store
            .append_bot_message(&NewBotMessage {
                bot_id: "helper-a".into(),
                session_scope: "feishu:oc_1".into(),
                role: "human".into(),
                runtime_id: None,
                model_id: None,
                content: "来自飞书".into(),
                metadata_json: "{}".into(),
            })
            .unwrap();

        let list = store
            .list_bot_messages("helper-a", "desktop:main", 50)
            .unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, m1.id);
        assert_eq!(list[0].content, "你好");
        assert_eq!(list[1].role, "assistant");
        assert_eq!(list[1].model_id.as_deref(), Some("sonnet"));

        // 空串默认仅查 desktop:main，绝不混入外部 IM 消息
        let default_list = store.list_bot_messages("helper-a", "", 50).unwrap();
        assert_eq!(default_list.len(), 2);

        let ext_list = store
            .list_bot_messages("helper-a", "feishu:oc_1", 50)
            .unwrap();
        assert_eq!(ext_list.len(), 1);

        let scopes = store.list_bot_session_scopes("helper-a").unwrap();
        assert_eq!(scopes.len(), 2);
        let desktop_scope = scopes
            .iter()
            .find(|s| s.session_scope == "desktop:main")
            .unwrap();
        assert_eq!(desktop_scope.scope_kind, "desktop");
        assert!(desktop_scope.channel_kind.is_none());

        let (k, ch, tid) = parse_bot_session_scope("dm:slack:U12345");
        assert_eq!(k, "dm");
        assert_eq!(ch.as_deref(), Some("slack"));
        assert_eq!(tid.as_deref(), Some("U12345"));

        // 校验 thread / routine / event 解析规范
        let (tk, tch, ttid) = parse_bot_session_scope("thread:feishu:oc_g1:om_root");
        assert_eq!(tk, "thread");
        assert_eq!(tch.as_deref(), Some("feishu"));
        assert_eq!(ttid.as_deref(), Some("oc_g1:om_root"));

        let (rk, rch, rtid) = parse_bot_session_scope("routine:daily-digest");
        assert_eq!(rk, "routine");
        assert!(rch.is_none());
        assert_eq!(rtid.as_deref(), Some("daily-digest"));

        let (ek, ech, etid) = parse_bot_session_scope("event:evt-1");
        assert_eq!(ek, "routine");
        assert!(ech.is_none());
        assert_eq!(etid.as_deref(), Some("evt-1"));

        let (rmk, rmch, rmtid) = parse_bot_session_scope("room:r1");
        assert_eq!(rmk, "room");
        assert!(rmch.is_none());
        assert_eq!(rmtid.as_deref(), Some("r1"));

        // 校验 room:% 会话线程会保留并解析群聊名称，而 heartbeat 仍会被排除
        store
            .upsert_room(&CollaborationRoomRecord {
                id: "r1".into(),
                name: "发布协同群".into(),
                topic: String::new(),
                blackboard: RoomBlackboard::default(),
                primary_bot_id: Some("helper-a".into()),
                external_channel_kind: None,
                external_account_id: None,
                external_chat_id: None,
                max_bot_hops: 3,
                archived: false,
                created_at: Utc::now().to_rfc3339(),
                avatar: None,
            })
            .unwrap();
        store
            .append_bot_message(&NewBotMessage {
                bot_id: "helper-a".into(),
                session_scope: "room:r1".into(),
                role: "assistant".into(),
                runtime_id: None,
                model_id: None,
                content: "群协作消息".into(),
                metadata_json: "{}".into(),
            })
            .unwrap();
        store
            .append_bot_message(&NewBotMessage {
                bot_id: "helper-a".into(),
                session_scope: "heartbeat".into(),
                role: "assistant".into(),
                runtime_id: None,
                model_id: None,
                content: "HEARTBEAT_OK".into(),
                metadata_json: "{}".into(),
            })
            .unwrap();
        let filtered_scopes = store.list_bot_session_scopes("helper-a").unwrap();
        assert_eq!(filtered_scopes.len(), 3);
        let room_scope = filtered_scopes
            .iter()
            .find(|s| s.session_scope == "room:r1")
            .unwrap();
        assert_eq!(room_scope.scope_kind, "room");
        assert_eq!(room_scope.external_target_id.as_deref(), Some("r1"));
        assert_eq!(room_scope.display_name.as_deref(), Some("发布协同群"));
        assert!(!filtered_scopes
            .iter()
            .any(|s| s.session_scope == "heartbeat"));
    }
}

impl Store {
    /// 追加一条 Bot 1v1 持久化消息并返回完整记录。
    pub fn append_bot_message(&self, msg: &NewBotMessage) -> Result<BotMessageRecord, StoreError> {
        let now = Utc::now().to_rfc3339();
        let meta = if msg.metadata_json.trim().is_empty() {
            "{}"
        } else {
            msg.metadata_json.as_str()
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO bot_messages (bot_id, session_scope, role, runtime_id, model_id, content, metadata_json, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                msg.bot_id,
                msg.session_scope,
                msg.role,
                msg.runtime_id,
                msg.model_id,
                msg.content,
                meta,
                now
            ],
        )?;
        let id = conn.last_insert_rowid();
        Ok(BotMessageRecord {
            id,
            bot_id: msg.bot_id.clone(),
            session_scope: msg.session_scope.clone(),
            role: msg.role.clone(),
            runtime_id: msg.runtime_id.clone(),
            model_id: msg.model_id.clone(),
            content: msg.content.clone(),
            metadata_json: meta.to_string(),
            created_at: now,
        })
    }

    /// 按时间正序严格查询指定 Bot 与单一 `session_scope` 的历史消息（空串默认 `"desktop:main"`，绝不混排）。
    pub fn list_bot_messages(
        &self,
        bot_id: &str,
        session_scope: &str,
        limit: usize,
    ) -> Result<Vec<BotMessageRecord>, StoreError> {
        let cap = limit.clamp(1, 500) as i64;
        let scope = if session_scope.trim().is_empty() {
            "desktop:main"
        } else {
            session_scope.trim()
        };
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, bot_id, session_scope, role, runtime_id, model_id, content, metadata_json, created_at
             FROM (
               SELECT id, bot_id, session_scope, role, runtime_id, model_id, content, metadata_json, created_at
               FROM bot_messages
               WHERE bot_id = ?1 AND session_scope = ?2
               ORDER BY id DESC
               LIMIT ?3
             )
             ORDER BY id ASC",
        )?;
        let rows = stmt
            .query_map(params![bot_id, scope, cap], |row| {
                Ok(BotMessageRecord {
                    id: row.get(0)?,
                    bot_id: row.get(1)?,
                    session_scope: row.get(2)?,
                    role: row.get(3)?,
                    runtime_id: row.get(4)?,
                    model_id: row.get(5)?,
                    content: row.get(6)?,
                    metadata_json: row.get(7)?,
                    created_at: row.get(8)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 列出指定 Bot 下已有消息的全部独立会话线程（保留协作群 `room:%`，仅排除内部 `heartbeat`），
    /// 优先联表 `collaboration_rooms` 解析群聊名称，再按 `chat_kind` 匹配外部联系人备注名/群名。
    pub fn list_bot_session_scopes(
        &self,
        bot_id: &str,
    ) -> Result<Vec<BotSessionScopeSummary>, StoreError> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT m.session_scope, COUNT(*) AS cnt, MAX(m.created_at) AS last_at,
                    COALESCE(
                      (SELECT r.name FROM collaboration_rooms r
                       WHERE m.session_scope = 'room:' || r.id
                       LIMIT 1),
                      (SELECT c.display_name FROM channel_contacts c
                       LEFT JOIN channel_accounts a ON a.id = c.account_id
                       WHERE c.display_name <> ''
                         AND ((m.session_scope = 'dm:' || COALESCE(a.kind, '') || ':' || c.external_user_id AND c.chat_kind = 'direct')
                              OR (m.session_scope = 'group:' || COALESCE(a.kind, '') || ':' || c.external_chat_id AND c.chat_kind IN ('group', 'thread'))
                              OR (m.session_scope LIKE 'thread:' || COALESCE(a.kind, '') || ':' || c.external_chat_id || ':%' AND c.chat_kind IN ('group', 'thread')))
                       ORDER BY c.last_seen_at DESC LIMIT 1)
                    ) AS disp
             FROM bot_messages m
             WHERE m.bot_id = ?1 AND m.session_scope <> 'heartbeat'
             GROUP BY m.session_scope
             ORDER BY last_at DESC",
        )?;
        let rows = stmt
            .query_map(params![bot_id], |row| {
                let scope: String = row.get(0)?;
                let disp: Option<String> = row.get(3)?;
                let (scope_kind, channel_kind, external_target_id) =
                    parse_bot_session_scope(&scope);
                Ok(BotSessionScopeSummary {
                    session_scope: scope,
                    scope_kind,
                    channel_kind,
                    external_target_id,
                    message_count: row.get::<_, i64>(1)?.max(0) as usize,
                    last_message_at: row.get(2)?,
                    display_name: disp.filter(|s| !s.trim().is_empty()),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 记录或刷新一条外部 IM 联系人 / 会话记录。
    pub fn upsert_channel_contact(&self, contact: &ChannelContactRecord) -> Result<(), StoreError> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO channel_contacts (account_id, external_user_id, external_chat_id, chat_kind, display_name, last_seen_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(account_id, external_user_id, external_chat_id) DO UPDATE SET
               chat_kind = excluded.chat_kind,
               display_name = CASE WHEN excluded.display_name <> '' THEN excluded.display_name ELSE channel_contacts.display_name END,
               last_seen_at = excluded.last_seen_at",
            params![
                contact.account_id,
                contact.external_user_id,
                contact.external_chat_id,
                contact.chat_kind,
                contact.display_name,
                contact.last_seen_at,
            ],
        )?;
        Ok(())
    }

    /// 查询最近互动过的外部 IM 联系人列表（按 `last_seen_at` 倒序）。
    pub fn list_channel_contacts(
        &self,
        account_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ChannelContactRecord>, StoreError> {
        let cap = limit.clamp(1, 200) as i64;
        let conn = self.conn.lock().unwrap();
        let rows = if let Some(acc) = account_id.filter(|s| !s.trim().is_empty()) {
            let mut stmt = conn.prepare(
                "SELECT account_id, external_user_id, external_chat_id, chat_kind, display_name, last_seen_at
                 FROM channel_contacts
                 WHERE account_id = ?1
                 ORDER BY last_seen_at DESC
                 LIMIT ?2",
            )?;
            let out = stmt
                .query_map(params![acc, cap], |row| {
                    Ok(ChannelContactRecord {
                        account_id: row.get(0)?,
                        external_user_id: row.get(1)?,
                        external_chat_id: row.get(2)?,
                        chat_kind: row.get(3)?,
                        display_name: row.get(4)?,
                        last_seen_at: row.get(5)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            out
        } else {
            let mut stmt = conn.prepare(
                "SELECT account_id, external_user_id, external_chat_id, chat_kind, display_name, last_seen_at
                 FROM channel_contacts
                 ORDER BY last_seen_at DESC
                 LIMIT ?1",
            )?;
            let out = stmt
                .query_map(params![cap], |row| {
                    Ok(ChannelContactRecord {
                        account_id: row.get(0)?,
                        external_user_id: row.get(1)?,
                        external_chat_id: row.get(2)?,
                        chat_kind: row.get(3)?,
                        display_name: row.get(4)?,
                        last_seen_at: row.get(5)?,
                    })
                })?
                .collect::<Result<Vec<_>, _>>()?;
            out
        };
        Ok(rows)
    }
}

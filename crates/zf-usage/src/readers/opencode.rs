//! OpenCode 本地 SQLite 会话库只读增量解析器（`$OPENCODE_DB` / `~/.local/share/opencode/opencode.db`）。
//!
//! 严格以 `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` + `busy_timeout = 1000ms` 打开，
//! 遇锁跳过并延后至下一轮扫描，绝不阻塞外部 OpenCode 写入。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags};
use serde::{Deserialize, Serialize};

use crate::cursor::is_unchanged;
use crate::model::{FileCursor, UsageError, UsageKind, UsageRow, UsageSource};
use crate::pricing::normalize_model;
use crate::readers::{
    dedupe_paths, env_non_empty, is_sqlite_busy, resolve_home_path, sqlite_wal_fingerprint,
    LogReader, ReaderScanOutcome, ScanContext,
};

const RUNTIME_ID: &str = "opencode";
const BUSY_TIMEOUT_MS: u64 = 1000;

pub struct OpenCodeReader;

#[derive(Debug, Clone, Copy)]
struct DbLayout {
    sessions_table: &'static str,
    messages_table: &'static str,
    typed: bool,
}

const LAYOUT_V2: DbLayout = DbLayout {
    sessions_table: "session_v2",
    messages_table: "session_message",
    typed: true,
};

const LAYOUT_V1: DbLayout = DbLayout {
    sessions_table: "session",
    messages_table: "message",
    typed: false,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionWatermark {
    updated: i64,
}

struct OpenCodeSession {
    id: String,
    directory: Option<String>,
    updated: i64,
    created: Option<i64>,
}

fn opencode_db_paths(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let xdg_data = env_non_empty(env, "XDG_DATA_HOME")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".local").join("share"));
    let data_dir = xdg_data.join("opencode");
    let mut paths = Vec::new();
    let primary = match env_non_empty(env, "OPENCODE_DB") {
        Some(":memory:") => None,
        Some(raw) => {
            let p = PathBuf::from(raw);
            Some(if p.is_absolute() { p } else { data_dir.join(p) })
        }
        None => Some(data_dir.join("opencode.db")),
    };
    if let Some(p) = primary {
        paths.push(p);
    }
    for extra in custom_paths {
        let ext = extra.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext.eq_ignore_ascii_case("db") || ext.eq_ignore_ascii_case("sqlite") {
            paths.push(extra.clone());
        } else {
            paths.push(extra.join("opencode.db"));
        }
    }
    dedupe_paths(paths)
}

fn detect_layout(conn: &Connection) -> Result<Option<DbLayout>, rusqlite::Error> {
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let mut tables = HashSet::new();
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if let Ok(name) = row.get::<_, String>(0) {
            tables.insert(name);
        }
    }
    for layout in [LAYOUT_V2, LAYOUT_V1] {
        if tables.contains(layout.sessions_table) && tables.contains(layout.messages_table) {
            return Ok(Some(layout));
        }
    }
    Ok(None)
}

fn has_column(conn: &Connection, table: &str, column: &str) -> bool {
    let sql = format!("PRAGMA table_info({table})");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return false;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return false;
    };
    while let Ok(Some(row)) = rows.next() {
        if row.get::<_, String>(1).ok().as_deref() == Some(column) {
            return true;
        }
    }
    false
}

fn load_sessions(
    conn: &Connection,
    layout: DbLayout,
) -> Result<Vec<OpenCodeSession>, rusqlite::Error> {
    let has_created = has_column(conn, layout.sessions_table, "time_created");
    let sql = format!(
        "SELECT s.id, s.directory, {}, \
         MAX(COALESCE(s.time_updated, 0), COALESCE(MAX(m.time_updated), COALESCE(s.time_updated, 0))) AS updated \
         FROM {} s \
         LEFT JOIN {} m ON m.session_id = s.id \
         GROUP BY s.id",
        if has_created {
            "s.time_created"
        } else {
            "NULL"
        },
        layout.sessions_table,
        layout.messages_table
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut sessions = Vec::new();
    while let Some(row) = rows.next()? {
        let Ok(id) = row.get::<_, String>(0) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        sessions.push(OpenCodeSession {
            id,
            directory: row.get::<_, Option<String>>(1).ok().flatten(),
            created: row.get::<_, Option<i64>>(2).ok().flatten(),
            updated: row.get::<_, Option<i64>>(3).ok().flatten().unwrap_or(0),
        });
    }
    Ok(sessions)
}

fn read_opencode_db(
    db_file: &Path,
    ctx: &mut ScanContext<'_>,
) -> Result<(usize, bool), rusqlite::Error> {
    let conn = Connection::open_with_flags(
        db_file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;

    let Some(layout) = detect_layout(&conn)? else {
        return Ok((0, true));
    };

    let sessions = load_sessions(&conn, layout)?;
    let msg_sql = format!(
        r#"
        SELECT id, {type_col} AS msg_type, time_created,
            json_extract(data, '$.role') AS role,
            json_type(data, '$.tokens') AS tokens_type,
            json_extract(data, '$.tokens.input') AS input_tok,
            json_extract(data, '$.tokens.output') AS output_tok,
            json_extract(data, '$.tokens.reasoning') AS reasoning_tok,
            json_extract(data, '$.tokens.cache.read') AS cache_read,
            json_extract(data, '$.tokens.cache.write') AS cache_write,
            json_extract(data, '$.time.created') AS data_created,
            json_extract(data, '$.time.completed') AS data_completed,
            json_extract(data, '$.status') AS status,
            json_extract(data, '$.modelID') AS model_id,
            CASE json_type(data, '$.model')
                WHEN 'text' THEN json_extract(data, '$.model')
                WHEN 'object' THEN json_extract(data, '$.model.id')
            END AS model_val
        FROM {msg_table}
        WHERE session_id = ?1{type_filter}
          AND json_valid(data)
        "#,
        type_col = if layout.typed { "type" } else { "NULL" },
        msg_table = layout.messages_table,
        type_filter = if layout.typed {
            " AND type IN ('assistant', 'compaction')"
        } else {
            ""
        }
    );
    let mut msg_stmt = conn.prepare(&msg_sql)?;
    let file_str = db_file.to_string_lossy();
    let mut committed = 0usize;
    let mut complete_all = true;

    for sess in sessions {
        let sess_cursor_id = format!("opencode:{file_str}#{}", sess.id);
        let prev_cursor = ctx
            .cursor(&sess_cursor_id)
            .ok()
            .flatten()
            .filter(|c| c.runtime_id == RUNTIME_ID);
        let prev_updated = prev_cursor
            .as_ref()
            .and_then(|c| c.state_json.as_deref())
            .and_then(|s| serde_json::from_str::<SessionWatermark>(s).ok())
            .map(|w| w.updated);
        if let Some(wm) = prev_updated {
            if sess.updated <= wm {
                continue;
            }
        }

        let mut rows_out = Vec::new();
        let mut has_incomplete = false;
        let mut qrows = match msg_stmt.query(params![sess.id]) {
            Ok(r) => r,
            Err(e) if is_sqlite_busy(&e) => return Err(e),
            Err(_) => {
                complete_all = false;
                continue;
            }
        };

        while let Some(r) = qrows.next()? {
            let msg_type: Option<String> = r.get(1).ok().flatten();
            let role: Option<String> = r.get(3).ok().flatten();
            if !layout.typed && role.as_deref() != Some("assistant") {
                continue;
            }
            let tokens_type: Option<String> = r.get(4).ok().flatten();
            if tokens_type.is_none() {
                continue;
            }

            let row_time_created: Option<i64> = r.get(2).ok().flatten();
            let data_created: Option<i64> = r.get(10).ok().flatten();
            let effective_created = data_created.or(row_time_created);
            // 跳过 fork 复制进来的早于会话创建时间的历史消息。
            if let (Some(sc), Some(mc)) = (sess.created, effective_created) {
                if mc < sc {
                    continue;
                }
            }

            let status: Option<String> = r.get(12).ok().flatten();
            let completed: Option<i64> = r.get(11).ok().flatten();
            let is_complete = if msg_type.as_deref() == Some("compaction") {
                matches!(status.as_deref(), Some("completed") | Some("failed"))
            } else {
                completed.is_some()
            };
            if !is_complete {
                has_incomplete = true;
                continue;
            }

            let Ok(msg_id) = r.get::<_, String>(0) else {
                continue;
            };
            let input = r.get::<_, Option<i64>>(5).ok().flatten().unwrap_or(0).max(0) as u64;
            let output = r.get::<_, Option<i64>>(6).ok().flatten().unwrap_or(0).max(0) as u64;
            let reasoning = r.get::<_, Option<i64>>(7).ok().flatten().unwrap_or(0).max(0) as u64;
            let cache_read = r.get::<_, Option<i64>>(8).ok().flatten().unwrap_or(0).max(0) as u64;
            let cache_write = r.get::<_, Option<i64>>(9).ok().flatten().unwrap_or(0).max(0) as u64;
            if input + output + reasoning + cache_read + cache_write == 0 {
                continue;
            }

            let model_id: Option<String> = r.get(13).ok().flatten();
            let model_val: Option<String> = r.get(14).ok().flatten();
            let model = normalize_model(
                model_id
                    .as_deref()
                    .or(model_val.as_deref())
                    .unwrap_or(""),
            );
            let at_ms = effective_created.unwrap_or(sess.updated);

            rows_out.push(UsageRow {
                key: format!("opencode:{}:{msg_id}", sess.id),
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(sess.id.clone()),
                project_path: sess.directory.clone(),
                model,
                at_ms,
                input_tokens: input,
                output_tokens: output,
                reasoning_tokens: reasoning,
                cache_read,
                cache_write,
                cache_write_1h: 0,
                turns: 0,
                reported_cost: None,
                usage_unknown: false,
            });
        }

        let next_state = if has_incomplete {
            prev_cursor.and_then(|c| c.state_json)
        } else {
            serde_json::to_string(&SessionWatermark {
                updated: sess.updated,
            })
            .ok()
        };
        let sess_cursor = FileCursor {
            cursor_id: sess_cursor_id,
            runtime_id: RUNTIME_ID.to_string(),
            size_bytes: 0,
            mtime_ns: 0,
            offset_bytes: 0,
            tail_hash: None,
            state_json: next_state,
            seen_at_ms: ctx.now_ms,
        };
        if let Ok(n) = ctx.commit(&rows_out, Some(&sess_cursor)) {
            committed += n;
        }
    }

    Ok((committed, complete_all))
}

impl LogReader for OpenCodeReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        opencode_db_paths(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let paths = opencode_db_paths(&ctx.home, &ctx.env, &ctx.custom_paths);
        let mut outcome = ReaderScanOutcome::default();
        let mut pending = Vec::new();
        let mut bytes_total = 0u64;

        for db_file in paths {
            let Some((size, mtime_ns, total_bytes)) = sqlite_wal_fingerprint(&db_file)? else {
                continue;
            };
            outcome.found_any = true;
            outcome.matched_files += 1;
            let cursor_id = format!("opencode:{}", db_file.to_string_lossy());
            let prev = ctx.cursor(&cursor_id)?;
            let prev_own = prev.filter(|c| c.runtime_id == RUNTIME_ID);
            if is_unchanged(prev_own.as_ref(), size, mtime_ns) {
                continue;
            }
            bytes_total = bytes_total.saturating_add(total_bytes);
            pending.push((db_file, cursor_id, size, mtime_ns, total_bytes));
        }

        if !outcome.found_any {
            return Ok(outcome);
        }

        let files_total = pending.len();
        let mut bytes_done = 0u64;
        ctx.report_progress(0, files_total, 0, bytes_total);

        for (idx, (db_file, cursor_id, size, mtime_ns, total_bytes)) in
            pending.into_iter().enumerate()
        {
            match read_opencode_db(&db_file, ctx) {
                Ok((committed, complete)) => {
                    outcome.committed_rows += committed;
                    if complete {
                        let db_cursor = FileCursor {
                            cursor_id,
                            runtime_id: RUNTIME_ID.to_string(),
                            size_bytes: size,
                            mtime_ns,
                            offset_bytes: 0,
                            tail_hash: None,
                            state_json: None,
                            seen_at_ms: ctx.now_ms,
                        };
                        ctx.commit(&[], Some(&db_cursor))?;
                    }
                }
                Err(err) if is_sqlite_busy(&err) => {
                    outcome.warnings.push(format!(
                        "OpenCode 数据库 {} 当前被占用，将在下轮重试",
                        db_file.display()
                    ));
                }
                Err(err) => {
                    outcome.warnings.push(format!(
                        "读取 OpenCode 数据库 {} 失败: {err}",
                        db_file.display()
                    ));
                }
            }
            bytes_done = bytes_done.saturating_add(total_bytes);
            ctx.report_progress(idx + 1, files_total, bytes_done, bytes_total);
        }

        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn opencode_reader_reads_v2_sqlite_readonly_and_skips_copied_and_incomplete() {
        let dir = TempDir::new().unwrap();
        let db_dir = dir.path().join(".local/share/opencode");
        std::fs::create_dir_all(&db_dir).unwrap();
        let oc_db = db_dir.join("opencode.db");

        {
            let conn = Connection::open(&oc_db).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE session_v2 (
                    id TEXT PRIMARY KEY,
                    directory TEXT,
                    time_created INTEGER,
                    time_updated INTEGER
                );
                CREATE TABLE session_message (
                    id TEXT PRIMARY KEY,
                    session_id TEXT NOT NULL,
                    type TEXT NOT NULL,
                    time_created INTEGER,
                    time_updated INTEGER,
                    data TEXT NOT NULL
                );
                INSERT INTO session_v2 VALUES ('s1', '/repo/oc', 1781517000000, 1781517600000);
                -- 正常已完成的助手消息
                INSERT INTO session_message VALUES (
                    'm1', 's1', 'assistant', 1781517500000, 1781517600000,
                    '{"model":{"id":"claude-sonnet-4-5"},"tokens":{"input":400,"output":120,"reasoning":80,"cache":{"read":1000,"write":200}},"time":{"created":1781517500000,"completed":1781517600000}}'
                );
                -- 未完成消息应跳过
                INSERT INTO session_message VALUES (
                    'm2', 's1', 'assistant', 1781517550000, 1781517550000,
                    '{"model":"claude-sonnet-4-5","tokens":{"input":50,"output":10},"time":{"created":1781517550000}}'
                );
                -- fork 复制自更早时间的消息应跳过
                INSERT INTO session_message VALUES (
                    'm3', 's1', 'assistant', 1781516000000, 1781516000000,
                    '{"model":"claude-sonnet-4-5","tokens":{"input":999,"output":999},"time":{"created":1781516000000,"completed":1781516005000}}'
                );
                "#,
            )
            .unwrap();
        }

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_517_700_000,
            progress_cb: None,
        };

        let r1 = OpenCodeReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 1);

        // 幂等重扫无重复新增。
        let r2 = OpenCodeReader.scan(&mut ctx).unwrap();
        assert_eq!(r2.committed_rows, 0);

        let sum = db
            .query_summary(
                &crate::model::UsageSummaryQuery {
                    range_preset: crate::model::UsageRangePreset::All,
                    now_ms: Some(1_781_600_000_000),
                    ..Default::default()
                },
                &HashMap::new(),
            )
            .unwrap();
        assert_eq!(sum.totals.input, 400);
        assert_eq!(sum.totals.output, 120);
        assert_eq!(sum.totals.reasoning, 80);
        assert_eq!(sum.totals.cache_read, 1000);
        assert_eq!(sum.totals.cache_write, 200);
    }
}

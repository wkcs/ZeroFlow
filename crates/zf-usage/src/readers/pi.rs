//! Pi Coding Agent 本地 JSONL 会话日志增量解析器
//! （`$PI_CODING_AGENT_SESSION_DIR` / `$PI_CODING_AGENT_DIR/sessions` / `~/.pi/agent/sessions/**/*.jsonl`）。

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cursor::{
    file_fingerprint, is_unchanged, mtime_ns_to_ms, read_jsonl_lines_incremental,
};
use crate::model::{FileCursor, UsageError, UsageKind, UsageRow, UsageSource};
use crate::pricing::normalize_model;
use crate::readers::{
    dedupe_paths, env_non_empty, parse_timestamp_ms, resolve_home_path, val_str, val_u64,
    walk_files_matching, LogReader, ReaderScanOutcome, ScanContext,
};

const RUNTIME_ID: &str = "pi";
const STATE_VERSION: u32 = 1;

pub struct PiReader;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PiState {
    v: u32,
    session_id: Option<String>,
    project: Option<String>,
    model: Option<String>,
}

fn pi_session_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = env_non_empty(env, "PI_CODING_AGENT_SESSION_DIR") {
        roots.push(resolve_home_path(home, dir));
    } else {
        let agent_dir = env_non_empty(env, "PI_CODING_AGENT_DIR")
            .map(|p| resolve_home_path(home, p))
            .unwrap_or_else(|| home.join(".pi").join("agent"));
        // 兼容 settings.json 中的 sessionDir 配置。
        let configured = fs::read_to_string(agent_dir.join("settings.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|v| {
                val_str(v.get("sessionDir")).map(|s| resolve_home_path(home, s))
            });
        roots.push(configured.unwrap_or_else(|| agent_dir.join("sessions")));
    }
    for extra in custom_paths {
        let nested = extra.join("sessions");
        let is_sessions = extra
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "sessions");
        if !is_sessions && nested.is_dir() {
            roots.push(nested);
        } else {
            roots.push(extra.clone());
        }
    }
    dedupe_paths(roots)
}

fn session_id_from_file(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let id = stem.split_once('_').map(|(_, tail)| tail).unwrap_or(stem).trim();
    if id.is_empty() {
        None
    } else {
        Some(id.to_string())
    }
}

fn clean_pi_model(val: Option<&Value>) -> Option<String> {
    let raw = val_str(val)?;
    let lower = raw.to_ascii_lowercase();
    if lower == "unknown" || lower == "unknown/unknown" {
        return None;
    }
    Some(raw.to_string())
}

fn confirmed_pi_cost(usage: &serde_json::Map<String, Value>) -> Option<f64> {
    let cost = usage.get("cost").and_then(Value::as_object)?;
    let total = cost.get("total").and_then(Value::as_f64)?;
    if !total.is_finite() || total < 0.0 {
        return None;
    }
    if total > 0.0 {
        return Some(total);
    }
    if cost.get("totalFromProvider").and_then(Value::as_bool) == Some(true) {
        Some(0.0)
    } else {
        None
    }
}

fn parse_pi_line(
    line: &str,
    line_end: u64,
    file_str: &str,
    state: &mut PiState,
    fallback_at: i64,
) -> Option<UsageRow> {
    if !line.contains("\"usage\"")
        && !line.contains("\"model_change\"")
        && !line.contains("\"session\"")
    {
        return None;
    }
    let record = serde_json::from_str::<Value>(line).ok()?;
    let obj = record.as_object()?;
    match val_str(obj.get("type")) {
        Some("session") => {
            if let Some(id) = val_str(obj.get("id")) {
                state.session_id = Some(id.to_string());
            }
            if let Some(cwd) = val_str(obj.get("cwd")) {
                state.project = Some(cwd.to_string());
            }
            None
        }
        Some("model_change") => {
            if let Some(m) =
                clean_pi_model(obj.get("modelId")).or_else(|| clean_pi_model(obj.get("model")))
            {
                state.model = Some(m);
            }
            None
        }
        Some("message") => {
            let msg = obj.get("message").and_then(Value::as_object)?;
            if val_str(msg.get("role")) != Some("assistant") {
                return None;
            }
            let usage = msg.get("usage").and_then(Value::as_object)?;
            let input = val_u64(usage.get("input"));
            let output = val_u64(usage.get("output"));
            let cache_read = val_u64(usage.get("cacheRead"));
            let cache_write = val_u64(usage.get("cacheWrite"));
            if input + output + cache_read + cache_write == 0 {
                return None;
            }
            let at_ms = parse_timestamp_ms(obj.get("timestamp"))
                .or_else(|| parse_timestamp_ms(msg.get("timestamp")))
                .unwrap_or(fallback_at);
            let raw_model = clean_pi_model(msg.get("model")).or_else(|| state.model.clone());
            let key = match val_str(obj.get("id")) {
                Some(entry_id) => format!("pi:{entry_id}:{at_ms}"),
                None => format!(
                    "pi:line:{}:{line_end}",
                    state.session_id.as_deref().unwrap_or(file_str)
                ),
            };
            Some(UsageRow {
                key,
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: state.session_id.clone(),
                project_path: state.project.clone(),
                model: raw_model.as_deref().map(normalize_model).unwrap_or_default(),
                at_ms,
                input_tokens: input,
                // Pi 的 output 已包含 reasoning，避免重复计入。
                output_tokens: output,
                reasoning_tokens: 0,
                cache_read,
                cache_write,
                cache_write_1h: 0,
                turns: 0,
                reported_cost: confirmed_pi_cost(usage),
                usage_unknown: false,
            })
        }
        Some("usage") => {
            let usage = obj
                .get("usage")
                .and_then(Value::as_object)
                .unwrap_or(obj);
            let input = val_u64(usage.get("input"));
            let output = val_u64(usage.get("output"));
            let cache_read = val_u64(usage.get("cacheRead"));
            let cache_write = val_u64(usage.get("cacheWrite"));
            if input + output + cache_read + cache_write == 0 {
                return None;
            }
            let at_ms = parse_timestamp_ms(obj.get("timestamp")).unwrap_or(fallback_at);
            let raw_model = clean_pi_model(obj.get("model"))
                .or_else(|| clean_pi_model(obj.get("modelId")))
                .or_else(|| state.model.clone());
            let key = match val_str(obj.get("id")) {
                Some(entry_id) => format!("pi:u:{entry_id}:{at_ms}"),
                None => format!(
                    "pi:u:line:{}:{line_end}",
                    state.session_id.as_deref().unwrap_or(file_str)
                ),
            };
            Some(UsageRow {
                key,
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: state.session_id.clone(),
                project_path: state.project.clone(),
                model: raw_model.as_deref().map(normalize_model).unwrap_or_default(),
                at_ms,
                input_tokens: input,
                output_tokens: output,
                reasoning_tokens: 0,
                cache_read,
                cache_write,
                cache_write_1h: 0,
                turns: 0,
                reported_cost: confirmed_pi_cost(usage),
                usage_unknown: false,
            })
        }
        _ => None,
    }
}

impl LogReader for PiReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        pi_session_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = pi_session_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let mut outcome = ReaderScanOutcome::default();
        let mut files = Vec::new();
        for root in &roots {
            if !root.exists() {
                continue;
            }
            outcome.found_any = true;
            if root.is_file() {
                if root.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                    files.push(root.clone());
                }
            } else {
                files.extend(walk_files_matching(root, 3, |p| {
                    p.extension().and_then(|e| e.to_str()) == Some("jsonl")
                }));
            }
        }
        files = dedupe_paths(files);
        outcome.matched_files = files.len();
        if !outcome.found_any {
            return Ok(outcome);
        }

        let mut pending = Vec::new();
        let mut bytes_total = 0u64;
        for file in files {
            let Ok((size, mtime_ns)) = file_fingerprint(&file) else {
                continue;
            };
            let cursor_id = file.to_string_lossy().to_string();
            let prev = ctx
                .cursor(&cursor_id)?
                .filter(|c| c.runtime_id == RUNTIME_ID);
            if is_unchanged(prev.as_ref(), size, mtime_ns) {
                continue;
            }
            let remain = prev
                .as_ref()
                .filter(|c| c.offset_bytes <= size)
                .map(|c| size - c.offset_bytes)
                .unwrap_or(size);
            bytes_total = bytes_total.saturating_add(remain);
            pending.push((file, cursor_id, prev, remain, mtime_ns));
        }

        let files_total = pending.len();
        let mut bytes_done = 0u64;
        ctx.report_progress(0, files_total, 0, bytes_total);

        for (idx, (file, cursor_id, prev, remain, mtime_ns)) in pending.into_iter().enumerate() {
            let prev_state: Option<PiState> = prev
                .as_ref()
                .and_then(|c| c.state_json.as_deref())
                .and_then(|s| serde_json::from_str::<PiState>(s).ok())
                .filter(|s| s.v == STATE_VERSION);
            let mut raw_lines: Vec<(String, u64)> = Vec::new();
            match read_jsonl_lines_incremental(&file, prev.as_ref(), |line, end| {
                raw_lines.push((line.to_string(), end));
            }) {
                Ok(res) => {
                    let mut state = if res.resumed {
                        prev_state.unwrap_or_else(|| PiState {
                            v: STATE_VERSION,
                            session_id: session_id_from_file(&file),
                            project: None,
                            model: None,
                        })
                    } else {
                        PiState {
                            v: STATE_VERSION,
                            session_id: session_id_from_file(&file),
                            project: None,
                            model: None,
                        }
                    };
                    let fallback_at = mtime_ns_to_ms(mtime_ns);
                    let mut rows = Vec::new();
                    for (line, end) in &raw_lines {
                        if let Some(row) =
                            parse_pi_line(line, *end, &cursor_id, &mut state, fallback_at)
                        {
                            rows.push(row);
                        }
                    }
                    let new_cursor = FileCursor {
                        cursor_id,
                        runtime_id: RUNTIME_ID.to_string(),
                        size_bytes: res.size_bytes,
                        mtime_ns: res.mtime_ns,
                        offset_bytes: res.offset_bytes,
                        tail_hash: res.tail_hash,
                        state_json: serde_json::to_string(&state).ok(),
                        seen_at_ms: ctx.now_ms,
                    };
                    outcome.committed_rows += ctx.commit(&rows, Some(&new_cursor))?;
                }
                Err(err) => {
                    outcome
                        .warnings
                        .push(format!("读取 Pi 日志 {} 失败: {err}", file.display()));
                }
            }
            bytes_done = bytes_done.saturating_add(remain);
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
    fn pi_reader_parses_session_messages_and_confirmed_cost() {
        let dir = TempDir::new().unwrap();
        let sess_dir = dir.path().join(".pi/agent/sessions/proj-a");
        fs::create_dir_all(&sess_dir).unwrap();
        let log_file = sess_dir.join("2026-06-15_sess-pi-1.jsonl");
        let content = concat!(
            "{\"type\":\"session\",\"id\":\"sess-pi-1\",\"cwd\":\"/repo/pi\"}\n",
            "{\"type\":\"model_change\",\"modelId\":\"openai/gpt-5.4\"}\n",
            "{\"type\":\"message\",\"id\":\"e1\",\"timestamp\":\"2026-06-15T12:00:00Z\",\"message\":{\"role\":\"assistant\",\"usage\":{\"input\":300,\"output\":100,\"cacheRead\":1200,\"cacheWrite\":50,\"cost\":{\"total\":0.0123}}}}\n"
        );
        fs::write(&log_file, content).unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_524_900_000,
            progress_cb: None,
        };

        let r1 = PiReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 1);
        assert_eq!(PiReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        assert_eq!(sum.totals.input, 300);
        assert_eq!(sum.totals.cache_read, 1200);
        assert!((sum.totals.cost_usd - 0.0123).abs() < 1e-6);
    }
}

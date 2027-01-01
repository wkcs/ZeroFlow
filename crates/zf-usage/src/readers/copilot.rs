//! GitHub Copilot CLI 本地事件流增量解析器
//! （`$COPILOT_HOME` / `~/.copilot/session-state/*/events.jsonl`）。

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
    LogReader, ReaderScanOutcome, ScanContext,
};

const RUNTIME_ID: &str = "copilot";
const STATE_VERSION: u32 = 1;

pub struct CopilotReader;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CopilotState {
    v: u32,
    project: Option<String>,
    selected_model: Option<String>,
}

fn copilot_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let base = env_non_empty(env, "COPILOT_HOME")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".copilot"));
    let mut roots = vec![base.join("session-state")];
    for extra in custom_paths {
        let is_ss = extra
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "session-state");
        if is_ss {
            roots.push(extra.clone());
        } else {
            let nested = extra.join("session-state");
            if nested.is_dir() {
                roots.push(nested);
            } else {
                roots.push(extra.clone());
            }
        }
    }
    dedupe_paths(roots)
}

fn detail_count(usage: &serde_json::Map<String, Value>, kind: &str) -> Option<u64> {
    let details = usage
        .get("copilotUsage")
        .and_then(Value::as_object)
        .and_then(|cu| cu.get("tokenDetails"))
        .and_then(Value::as_array)?;
    for item in details {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if val_str(obj.get("tokenType")) == Some(kind) {
            return Some(val_u64(obj.get("tokenCount")));
        }
    }
    None
}

fn parse_copilot_line(
    line: &str,
    session_id: &str,
    line_end: u64,
    state: &mut CopilotState,
    fallback_at: i64,
) -> Option<UsageRow> {
    if !line.contains("\"session.usage_record\"")
        && !line.contains("\"session.start\"")
        && !line.contains("\"session.resume\"")
        && !line.contains("\"session.model_change\"")
    {
        return None;
    }
    let val = serde_json::from_str::<Value>(line).ok()?;
    let event = val.as_object()?;
    let data = event.get("data").and_then(Value::as_object)?;
    match val_str(event.get("type")) {
        Some("session.start" | "session.resume") => {
            if let Some(m) = val_str(data.get("selectedModel")) {
                state.selected_model = Some(m.to_string());
            }
            let ctx_obj = data.get("context").and_then(Value::as_object);
            let cwd = val_str(data.get("cwd"))
                .or_else(|| ctx_obj.and_then(|c| val_str(c.get("cwd"))))
                .or_else(|| ctx_obj.and_then(|c| val_str(c.get("workingDirectory"))));
            if let Some(c) = cwd {
                state.project = Some(c.to_string());
            }
            None
        }
        Some("session.model_change") => {
            if let Some(m) = val_str(data.get("newModel")) {
                state.selected_model = Some(m.to_string());
            }
            None
        }
        Some("session.usage_record") => {
            let usage = data.get("usage").and_then(Value::as_object)?;
            let cache_read = detail_count(usage, "cache_read")
                .unwrap_or_else(|| val_u64(usage.get("cacheReadTokens")));
            let cache_write = detail_count(usage, "cache_write")
                .unwrap_or_else(|| val_u64(usage.get("cacheWriteTokens")));
            let input = detail_count(usage, "input").unwrap_or_else(|| {
                val_u64(usage.get("inputTokens"))
                    .saturating_sub(cache_read)
                    .saturating_sub(cache_write)
            });
            let output = detail_count(usage, "output")
                .unwrap_or_else(|| val_u64(usage.get("outputTokens")));
            if input + output + cache_read + cache_write == 0 {
                return None;
            }
            let seq = usage
                .get("accounting")
                .and_then(Value::as_object)
                .and_then(|a| a.get("sequence"))
                .and_then(Value::as_i64);
            let identity = val_str(event.get("id"))
                .map(str::to_string)
                .or_else(|| seq.map(|s| format!("seq{s}")))
                .unwrap_or_else(|| format!("line{line_end}"));
            let at_ms = parse_timestamp_ms(event.get("timestamp")).unwrap_or(fallback_at);
            let raw_model = val_str(usage.get("model"))
                .or(state.selected_model.as_deref())
                .unwrap_or("");

            Some(UsageRow {
                key: format!("copilot:{session_id}:{identity}"),
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(session_id.to_string()),
                project_path: state.project.clone(),
                model: normalize_model(raw_model),
                at_ms,
                input_tokens: input,
                output_tokens: output,
                reasoning_tokens: 0,
                cache_read,
                cache_write,
                cache_write_1h: 0,
                turns: 0,
                reported_cost: None,
                usage_unknown: false,
            })
        }
        _ => None,
    }
}

impl LogReader for CopilotReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        copilot_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = copilot_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let mut outcome = ReaderScanOutcome::default();
        let mut candidates: Vec<(PathBuf, String)> = Vec::new();

        for root in &roots {
            if !root.exists() {
                continue;
            }
            outcome.found_any = true;
            if root.is_file() {
                let sid = root
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("session")
                    .to_string();
                candidates.push((root.clone(), sid));
                continue;
            }
            let Ok(entries) = fs::read_dir(root) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name == ".session-operation-locks" {
                    continue;
                }
                let path = entry.path();
                if path.is_file() && name == "events.jsonl" {
                    let sid = root
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("session")
                        .to_string();
                    candidates.push((path, sid));
                } else if path.is_dir() {
                    let ev = path.join("events.jsonl");
                    if ev.is_file() {
                        candidates.push((ev, name));
                    }
                }
            }
        }

        // 去重。
        let mut seen = std::collections::HashSet::new();
        candidates.retain(|(p, _)| {
            let real = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
            seen.insert(real)
        });
        outcome.matched_files = candidates.len();
        if !outcome.found_any {
            return Ok(outcome);
        }

        let mut pending = Vec::new();
        let mut bytes_total = 0u64;
        for (file, sid) in candidates {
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
            pending.push((file, sid, cursor_id, prev, remain, mtime_ns));
        }

        let files_total = pending.len();
        let mut bytes_done = 0u64;
        ctx.report_progress(0, files_total, 0, bytes_total);

        for (idx, (file, sid, cursor_id, prev, remain, mtime_ns)) in pending.into_iter().enumerate()
        {
            let prev_state: Option<CopilotState> = prev
                .as_ref()
                .and_then(|c| c.state_json.as_deref())
                .and_then(|s| serde_json::from_str::<CopilotState>(s).ok())
                .filter(|s| s.v == STATE_VERSION);
            let mut raw_lines = Vec::new();
            match read_jsonl_lines_incremental(&file, prev.as_ref(), |line, end| {
                raw_lines.push((line.to_string(), end));
            }) {
                Ok(res) => {
                    let mut state = if res.resumed {
                        prev_state.unwrap_or(CopilotState {
                            v: STATE_VERSION,
                            project: None,
                            selected_model: None,
                        })
                    } else {
                        CopilotState {
                            v: STATE_VERSION,
                            project: None,
                            selected_model: None,
                        }
                    };
                    let fallback_at = mtime_ns_to_ms(mtime_ns);
                    let mut rows = Vec::new();
                    for (line, end) in &raw_lines {
                        if let Some(row) =
                            parse_copilot_line(line, &sid, *end, &mut state, fallback_at)
                        {
                            rows.push(row);
                        }
                    }
                    let cursor = FileCursor {
                        cursor_id,
                        runtime_id: RUNTIME_ID.to_string(),
                        size_bytes: res.size_bytes,
                        mtime_ns: res.mtime_ns,
                        offset_bytes: res.offset_bytes,
                        tail_hash: res.tail_hash,
                        state_json: serde_json::to_string(&state).ok(),
                        seen_at_ms: ctx.now_ms,
                    };
                    outcome.committed_rows += ctx.commit(&rows, Some(&cursor))?;
                }
                Err(err) => {
                    outcome
                        .warnings
                        .push(format!("读取 Copilot 日志 {} 失败: {err}", file.display()));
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
    fn copilot_reader_parses_session_events_and_token_details() {
        let dir = TempDir::new().unwrap();
        let sess_dir = dir.path().join(".copilot/session-state/cp-sess-1");
        fs::create_dir_all(&sess_dir).unwrap();
        let content = concat!(
            "{\"type\":\"session.start\",\"data\":{\"selectedModel\":\"gpt-5.4\",\"context\":{\"cwd\":\"/repo/cp\"}}}\n",
            "{\"type\":\"session.usage_record\",\"id\":\"ev1\",\"timestamp\":\"2026-06-15T10:30:00Z\",\"data\":{\"usage\":{\"copilotUsage\":{\"tokenDetails\":[{\"tokenType\":\"input\",\"tokenCount\":420},{\"tokenType\":\"output\",\"tokenCount\":130},{\"tokenType\":\"cache_read\",\"tokenCount\":800},{\"tokenType\":\"cache_write\",\"tokenCount\":50}]}}}}\n"
        );
        fs::write(sess_dir.join("events.jsonl"), content).unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_519_500_000,
            progress_cb: None,
        };

        let r1 = CopilotReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 1);
        assert_eq!(CopilotReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        assert_eq!(sum.totals.input, 420);
        assert_eq!(sum.totals.output, 130);
        assert_eq!(sum.totals.cache_read, 800);
        assert_eq!(sum.totals.cache_write, 50);
    }
}

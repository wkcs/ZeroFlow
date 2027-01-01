//! DeepSeek Harness (`dsh`) 本地日志增量解析器
//! （`$DSH_HOME` / `~/.dsh/sessions/<workspace>/<session>/session.*.jsonl(.zstd)`）。
//!
//! 原生支持多帧拼接 `.zstd` 按完整帧边界增量解压，不因尾部残缺帧报错。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cursor::{
    file_fingerprint, is_unchanged, mtime_ns_to_ms, read_jsonl_lines_incremental,
    read_zstd_frames_incremental,
};
use crate::model::{FileCursor, UsageError, UsageKind, UsageRow, UsageSource};
use crate::pricing::normalize_model;
use crate::readers::{
    dedupe_paths, env_non_empty, parse_timestamp_ms, resolve_home_path, val_str, val_u64,
    walk_files_matching, LogReader, ReaderScanOutcome, ScanContext,
};

const RUNTIME_ID: &str = "dsh";
const STATE_VERSION: u32 = 1;

pub struct DshReader;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DshState {
    v: u32,
    session_id: String,
    project: Option<String>,
}

fn dsh_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let base = env_non_empty(env, "DSH_HOME")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".dsh"));
    let mut roots = vec![base.join("sessions")];
    for extra in custom_paths {
        let is_sessions = extra
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "sessions");
        if is_sessions {
            roots.push(extra.clone());
        } else {
            let nested = extra.join("sessions");
            if nested.is_dir() {
                roots.push(nested);
            } else {
                roots.push(extra.clone());
            }
        }
    }
    dedupe_paths(roots)
}

fn is_dsh_session_log(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.starts_with("session.")
        && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zstd"))
}

fn parse_dsh_line(line: &str, state: &mut DshState, fallback_at: i64) -> Option<UsageRow> {
    if !line.contains("\"assistant/message\"")
        && !line.contains("\"compaction/summary\"")
        && !line.contains("\"type\":\"session\"")
        && !line.contains("\"type\": \"session\"")
    {
        return None;
    }
    let val = serde_json::from_str::<Value>(line).ok()?;
    let rec = val.as_object()?;

    if val_str(rec.get("type")) == Some("session") {
        if let Some(id) = val_str(rec.get("id")) {
            state.session_id = id.to_string();
        }
        if let Some(cwd) = val_str(rec.get("cwd")) {
            state.project = Some(cwd.to_string());
        }
        return None;
    }

    let data = rec.get("data").and_then(Value::as_object)?;
    let at_ms = parse_timestamp_ms(rec.get("time")).unwrap_or(fallback_at);

    match val_str(rec.get("type")) {
        Some("assistant/message") => {
            let usage = data.get("usage").and_then(Value::as_object)?;
            let input = val_u64(usage.get("inputTokens"));
            let output = val_u64(usage.get("outputTokens"));
            let cache_read = val_u64(usage.get("cacheReadTokens"));
            let cache_write = val_u64(usage.get("cacheWriteTokens"));
            if input + output + cache_read + cache_write == 0 {
                return None;
            }
            let msg = data.get("message").and_then(Value::as_object);
            let raw_model = msg
                .and_then(|m| m.get("source"))
                .and_then(Value::as_object)
                .and_then(|s| val_str(s.get("model")))
                .or_else(|| val_str(data.get("model")))
                .unwrap_or("");
            let identity = msg
                .and_then(|m| val_str(m.get("id")))
                .map(str::to_string)
                .unwrap_or_else(|| {
                    let turn = val_u64(data.get("turn"));
                    let step = val_u64(data.get("step"));
                    format!("{}:t{turn}:s{step}:{at_ms}", state.session_id)
                });
            Some(UsageRow {
                key: format!("dsh:{identity}"),
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(state.session_id.clone()),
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
        Some("compaction/summary") => {
            let usage = data.get("usage").and_then(Value::as_object)?;
            let input = val_u64(usage.get("inputTokens"));
            let output = val_u64(usage.get("outputTokens"));
            let cache_read = val_u64(usage.get("cacheReadTokens"));
            let cache_write = val_u64(usage.get("cacheWriteTokens"));
            if input + output + cache_read + cache_write == 0 {
                return None;
            }
            let cid = val_str(data.get("compactionId"))
                .map(str::to_string)
                .unwrap_or_else(|| format!("{}:{at_ms}", state.session_id));
            Some(UsageRow {
                key: format!("dsh:compact:{cid}"),
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(state.session_id.clone()),
                project_path: state.project.clone(),
                model: normalize_model(val_str(data.get("model")).unwrap_or("")),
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

impl LogReader for DshReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        dsh_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = dsh_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let mut outcome = ReaderScanOutcome::default();
        let mut files = Vec::new();
        for root in &roots {
            if !root.exists() {
                continue;
            }
            outcome.found_any = true;
            if root.is_file() {
                if is_dsh_session_log(root) {
                    files.push(root.clone());
                }
            } else {
                files.extend(walk_files_matching(root, 4, is_dsh_session_log));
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
            let default_sess = file
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("session")
                .to_string();
            let prev_state: Option<DshState> = prev
                .as_ref()
                .and_then(|c| c.state_json.as_deref())
                .and_then(|s| serde_json::from_str::<DshState>(s).ok())
                .filter(|s| s.v == STATE_VERSION);
            let is_compressed = file
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("zstd"));

            let mut lines_buf = Vec::new();
            let read_res = if is_compressed {
                read_zstd_frames_incremental(&file, prev.as_ref(), |line, _| {
                    lines_buf.push(line.to_string());
                })
            } else {
                read_jsonl_lines_incremental(&file, prev.as_ref(), |line, _| {
                    lines_buf.push(line.to_string());
                })
            };

            match read_res {
                Ok(res) => {
                    let mut state = if res.resumed {
                        prev_state.unwrap_or(DshState {
                            v: STATE_VERSION,
                            session_id: default_sess,
                            project: None,
                        })
                    } else {
                        DshState {
                            v: STATE_VERSION,
                            session_id: default_sess,
                            project: None,
                        }
                    };
                    let fallback_at = mtime_ns_to_ms(mtime_ns);
                    let mut rows = Vec::new();
                    for line in &lines_buf {
                        if let Some(row) = parse_dsh_line(line, &mut state, fallback_at) {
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
                        .push(format!("读取 DSH 日志 {} 失败: {err}", file.display()));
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
    use std::fs;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn dsh_reader_parses_multiframe_zstd_incrementally() {
        let dir = TempDir::new().unwrap();
        let sess_dir = dir.path().join(".dsh/sessions/ws-1/sess-dsh-1");
        fs::create_dir_all(&sess_dir).unwrap();
        let file = sess_dir.join("session.001.jsonl.zstd");

        let f1 = zstd::stream::encode_all(
            concat!(
                "{\"type\":\"session\",\"id\":\"sess-dsh-1\",\"cwd\":\"/repo/dsh\"}\n",
                "{\"type\":\"assistant/message\",\"time\":1781517600000,\"data\":{\"message\":{\"id\":\"dm1\",\"source\":{\"model\":\"deepseek-v4-pro\"}},\"usage\":{\"inputTokens\":500,\"outputTokens\":150,\"cacheReadTokens\":1200,\"cacheWriteTokens\":0}}}\n"
            )
            .as_bytes(),
            1,
        )
        .unwrap();
        fs::write(&file, &f1).unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_517_700_000,
            progress_cb: None,
        };

        let r1 = DshReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 1);

        // 追加第二个独立 zstd 帧（compaction/summary），验证保留 session/project 状态并增量读取。
        let f2 = zstd::stream::encode_all(
            "{\"type\":\"compaction/summary\",\"time\":1781517650000,\"data\":{\"compactionId\":\"c1\",\"model\":\"deepseek-v4-flash\",\"usage\":{\"inputTokens\":200,\"outputTokens\":50,\"cacheReadTokens\":0,\"cacheWriteTokens\":0}}}\n".as_bytes(),
            1,
        )
        .unwrap();
        {
            let mut fh = fs::OpenOptions::new().append(true).open(&file).unwrap();
            fh.write_all(&f2).unwrap();
        }
        let r2 = DshReader.scan(&mut ctx).unwrap();
        assert_eq!(r2.committed_rows, 1);
        assert_eq!(DshReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        assert_eq!(sum.totals.input, 700);
        assert_eq!(sum.totals.output, 200);
        assert_eq!(sum.totals.cache_read, 1200);
    }
}

//! CodeBuddy CLI 本地日志增量解析器（`$CODEBUDDY_CONFIG_DIR` / `~/.codebuddy/projects/**/*.jsonl`，含 `subagents/`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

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

const RUNTIME_ID: &str = "codebuddy";

pub struct CodeBuddyReader;

fn codebuddy_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let base = env_non_empty(env, "CODEBUDDY_CONFIG_DIR")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".codebuddy"));
    let mut roots = vec![base.join("projects")];
    for extra in custom_paths {
        let is_projects = extra
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "projects");
        if is_projects {
            roots.push(extra.clone());
        } else {
            let nested = extra.join("projects");
            if nested.is_dir() {
                roots.push(nested);
            } else {
                roots.push(extra.clone());
            }
        }
    }
    dedupe_paths(roots)
}

fn extract_codebuddy_tokens(
    provider_data: &serde_json::Map<String, Value>,
) -> Option<(u64, u64, u64, u64)> {
    if let Some(raw) = provider_data.get("rawUsage").and_then(Value::as_object) {
        let prompt = val_u64(raw.get("prompt_tokens"));
        let details = raw
            .get("prompt_tokens_details")
            .and_then(Value::as_object);
        let cache_read = val_u64(raw.get("prompt_cache_hit_tokens"))
            .max(val_u64(raw.get("cache_read_input_tokens")))
            .max(val_u64(raw.get("cached_tokens")))
            .max(details.map(|d| val_u64(d.get("cached_tokens"))).unwrap_or(0));
        let cache_write = val_u64(raw.get("prompt_cache_write_tokens"))
            .max(val_u64(raw.get("cache_creation_input_tokens")));
        let input = prompt.saturating_sub(cache_read).saturating_sub(cache_write);
        let output = val_u64(raw.get("completion_tokens"));
        if input + output + cache_read + cache_write == 0 {
            return None;
        }
        return Some((input, output, cache_read, cache_write));
    }

    if let Some(usage) = provider_data.get("usage").and_then(Value::as_object) {
        let prompt = val_u64(usage.get("inputTokens").or_else(|| usage.get("input_tokens")));
        let mut cache_read = val_u64(
            usage
                .get("cacheReadTokens")
                .or_else(|| usage.get("cache_read_input_tokens")),
        );
        if let Some(arr) = usage.get("inputTokensDetails").and_then(Value::as_array) {
            let sum: u64 = arr
                .iter()
                .filter_map(Value::as_object)
                .map(|o| val_u64(o.get("cached_tokens")))
                .sum();
            cache_read = cache_read.max(sum);
        }
        let cache_write = val_u64(
            usage
                .get("cacheWriteTokens")
                .or_else(|| usage.get("cache_creation_input_tokens")),
        );
        let input = prompt.saturating_sub(cache_read).saturating_sub(cache_write);
        let output = val_u64(
            usage
                .get("outputTokens")
                .or_else(|| usage.get("output_tokens")),
        );
        if input + output + cache_read + cache_write == 0 {
            return None;
        }
        return Some((input, output, cache_read, cache_write));
    }

    None
}

fn parent_session_if_subagent(file: &Path) -> Option<String> {
    let parent = file.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) == Some("subagents") {
        parent
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::to_string)
    } else {
        None
    }
}

fn parse_codebuddy_line(
    line: &str,
    line_end: u64,
    file: &Path,
    parent_session: Option<&str>,
    fallback_at: i64,
) -> Option<UsageRow> {
    if !line.contains("\"providerData\"") && !line.contains("\"usage\"") {
        return None;
    }
    let val = serde_json::from_str::<Value>(line).ok()?;
    let rec = val.as_object()?;
    let rec_type = val_str(rec.get("type"));
    let is_assistant = rec_type == Some("message") && val_str(rec.get("role")) == Some("assistant");
    let is_fn_call = rec_type == Some("function_call");
    if !is_assistant && !is_fn_call {
        return None;
    }

    let (tokens, raw_model, step_seq) =
        if let Some(pd) = rec.get("providerData").and_then(Value::as_object) {
            let t = extract_codebuddy_tokens(pd)?;
            let m = val_str(pd.get("requestModelId")).or_else(|| val_str(pd.get("model")));
            let seq = pd.get("stepSeq").and_then(Value::as_i64);
            (t, m, seq)
        } else if let Some(u) = rec.get("usage").and_then(Value::as_object) {
            let prompt = val_u64(u.get("input_tokens").or_else(|| u.get("prompt_tokens")));
            let cache_read = val_u64(
                u.get("cache_read_input_tokens")
                    .or_else(|| u.get("cached_tokens")),
            );
            let cache_write = val_u64(u.get("cache_creation_input_tokens"));
            let input = prompt.saturating_sub(cache_read).saturating_sub(cache_write);
            let output = val_u64(u.get("output_tokens").or_else(|| u.get("completion_tokens")));
            if input + output + cache_read + cache_write == 0 {
                return None;
            }
            ((input, output, cache_read, cache_write), val_str(rec.get("model")), None)
        } else {
            return None;
        };

    let file_stem = file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session");
    let rec_session = val_str(rec.get("sessionId")).unwrap_or(file_stem);
    let step_key = if let Some(seq) = step_seq {
        format!("{rec_session}:step:{seq}")
    } else if let Some(id) = val_str(rec.get("id")) {
        id.to_string()
    } else {
        format!("{rec_session}:line:{line_end}")
    };

    let at_ms = parse_timestamp_ms(rec.get("timestamp")).unwrap_or(fallback_at);
    Some(UsageRow {
        key: format!("codebuddy:{step_key}"),
        source: UsageSource::Log,
        runtime_id: RUNTIME_ID.to_string(),
        kind: UsageKind::CliLog,
        session_id: Some(parent_session.unwrap_or(rec_session).to_string()),
        project_path: val_str(rec.get("cwd")).map(str::to_string),
        model: raw_model.map(normalize_model).unwrap_or_default(),
        at_ms,
        input_tokens: tokens.0,
        output_tokens: tokens.1,
        reasoning_tokens: 0,
        cache_read: tokens.2,
        cache_write: tokens.3,
        cache_write_1h: 0,
        turns: 0,
        reported_cost: None,
        usage_unknown: false,
    })
}

impl LogReader for CodeBuddyReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        codebuddy_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = codebuddy_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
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
                files.extend(walk_files_matching(root, 4, |p| {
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
            let parent_session = parent_session_if_subagent(&file);
            let fallback_at = mtime_ns_to_ms(mtime_ns);
            let mut by_key: HashMap<String, UsageRow> = HashMap::new();
            match read_jsonl_lines_incremental(&file, prev.as_ref(), |line, end| {
                if let Some(row) =
                    parse_codebuddy_line(line, end, &file, parent_session.as_deref(), fallback_at)
                {
                    by_key.entry(row.key.clone()).or_insert(row);
                }
            }) {
                Ok(res) => {
                    let rows: Vec<UsageRow> = by_key.into_values().collect();
                    let new_cursor = FileCursor {
                        cursor_id,
                        runtime_id: RUNTIME_ID.to_string(),
                        size_bytes: res.size_bytes,
                        mtime_ns: res.mtime_ns,
                        offset_bytes: res.offset_bytes,
                        tail_hash: res.tail_hash,
                        state_json: None,
                        seen_at_ms: ctx.now_ms,
                    };
                    outcome.committed_rows += ctx.commit(&rows, Some(&new_cursor))?;
                }
                Err(err) => {
                    outcome
                        .warnings
                        .push(format!("读取 CodeBuddy 日志 {} 失败: {err}", file.display()));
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
    use tempfile::TempDir;

    #[test]
    fn codebuddy_reader_parses_raw_usage_and_subagents() {
        let dir = TempDir::new().unwrap();
        let sub_dir = dir.path().join(".codebuddy/projects/p1/s1/subagents");
        fs::create_dir_all(&sub_dir).unwrap();
        let log_file = sub_dir.join("sub1.jsonl");
        let content = "{\"type\":\"message\",\"role\":\"assistant\",\"sessionId\":\"sub1\",\"cwd\":\"/repo/cb\",\"timestamp\":1781517600,\"providerData\":{\"requestModelId\":\"custom-corp:claude-sonnet-4-5\",\"stepSeq\":1,\"rawUsage\":{\"prompt_tokens\":1000,\"completion_tokens\":200,\"prompt_cache_hit_tokens\":600,\"prompt_cache_write_tokens\":100}}}\n";
        fs::write(&log_file, content).unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_517_700_000,
            progress_cb: None,
        };

        let r1 = CodeBuddyReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 1);
        assert_eq!(CodeBuddyReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        // input = 1000 - 600 - 100 = 300
        assert_eq!(sum.totals.input, 300);
        assert_eq!(sum.totals.output, 200);
        assert_eq!(sum.totals.cache_read, 600);
        assert_eq!(sum.totals.cache_write, 100);
        assert_eq!(sum.breakdowns.models[0].id, "claude-sonnet-4-5");
    }
}

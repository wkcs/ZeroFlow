//! Claude Code 本地会话日志增量解析器（`$CLAUDE_CONFIG_DIR` / `~/.claude/projects/**/*.jsonl`）。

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

const RUNTIME_ID: &str = "claude-code";

pub struct ClaudeReader;

struct ParsedMessage {
    row: UsageRow,
    stopped: bool,
}

fn claude_project_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let config_dir = env_non_empty(env, "CLAUDE_CONFIG_DIR")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".claude"));
    let mut roots = vec![config_dir.join("projects")];
    for extra in custom_paths {
        let base_is_projects = extra
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "projects");
        if base_is_projects {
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

fn replaces(
    existing: Option<&ParsedMessage>,
    stopped: bool,
    output: u64,
    cache_write_1h: u64,
) -> bool {
    let Some(prev) = existing else {
        return true;
    };
    if stopped != prev.stopped {
        return stopped;
    }
    if output != prev.row.output_tokens {
        return output > prev.row.output_tokens;
    }
    cache_write_1h > prev.row.cache_write_1h
}

fn parse_claude_line(line: &str, messages: &mut HashMap<String, ParsedMessage>, fallback_at: i64) {
    if !line.contains("\"usage\"") {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return;
    };
    if val_str(val.get("type")) != Some("assistant") {
        return;
    }
    if val.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
        return;
    }
    // 忽略从父会话 fork 复制过来的历史行，避免跨会话重复计费。
    if val
        .get("forkedFrom")
        .and_then(Value::as_object)
        .and_then(|obj| val_str(obj.get("sessionId")))
        .is_some()
    {
        return;
    }

    let Some(msg) = val.get("message").and_then(Value::as_object) else {
        return;
    };
    let Some(msg_id) = val_str(msg.get("id")) else {
        return;
    };
    let Some(usage) = msg.get("usage").and_then(Value::as_object) else {
        return;
    };
    let raw_model = val_str(msg.get("model")).unwrap_or("");
    if raw_model == "<synthetic>" {
        return;
    }

    let input = val_u64(usage.get("input_tokens"));
    let output = val_u64(usage.get("output_tokens"));
    let cache_read = val_u64(usage.get("cache_read_input_tokens"));
    let cache_write = val_u64(usage.get("cache_creation_input_tokens"));
    let cache_write_1h = usage
        .get("cache_creation")
        .and_then(Value::as_object)
        .map(|cc| val_u64(cc.get("ephemeral_1h_input_tokens")))
        .unwrap_or(0);

    let explicit_unknown = msg.get("usage_unknown").and_then(Value::as_bool) == Some(true)
        || usage.get("usage_unknown").and_then(Value::as_bool) == Some(true)
        || usage.get("unknown").and_then(Value::as_bool) == Some(true)
        || usage.get("estimated").and_then(Value::as_bool) == Some(true);

    if !explicit_unknown && input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
        return;
    }

    let stopped = msg
        .get("stop_reason")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());

    if !replaces(messages.get(msg_id), stopped, output, cache_write_1h) {
        return;
    }

    let at_ms = parse_timestamp_ms(val.get("timestamp")).unwrap_or(fallback_at);
    let session_id = val_str(val.get("sessionId")).map(str::to_string);
    let project_path = val_str(val.get("cwd")).map(str::to_string);

    messages.insert(
        msg_id.to_string(),
        ParsedMessage {
            stopped,
            row: UsageRow {
                key: format!("claude:{msg_id}"),
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id,
                project_path,
                model: normalize_model(raw_model),
                at_ms,
                input_tokens: input,
                output_tokens: output,
                reasoning_tokens: 0,
                cache_read,
                cache_write,
                cache_write_1h,
                turns: 0,
                reported_cost: None,
                usage_unknown: explicit_unknown,
            },
        },
    );
}

impl LogReader for ClaudeReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        claude_project_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = claude_project_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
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
                // 覆盖 projects/<proj>/*.jsonl、subagents/*.jsonl 与 subagents/workflows/*/*.jsonl（深度 5）。
                let found = walk_files_matching(root, 5, |p| {
                    p.extension().and_then(|e| e.to_str()) == Some("jsonl")
                });
                files.extend(found);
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
            let prev = ctx.cursor(&cursor_id)?;
            let prev_own = prev.filter(|c| c.runtime_id == RUNTIME_ID);
            if is_unchanged(prev_own.as_ref(), size, mtime_ns) {
                continue;
            }
            let remain = prev_own
                .as_ref()
                .filter(|c| c.offset_bytes <= size)
                .map(|c| size - c.offset_bytes)
                .unwrap_or(size);
            bytes_total = bytes_total.saturating_add(remain);
            pending.push((file, cursor_id, prev_own, remain));
        }

        let files_total = pending.len();
        let mut bytes_done = 0u64;
        ctx.report_progress(0, files_total, 0, bytes_total);

        for (idx, (file, cursor_id, prev, remain)) in pending.into_iter().enumerate() {
            let mut messages: HashMap<String, ParsedMessage> = HashMap::new();
            let fallback_at = file_fingerprint(&file)
                .map(|(_, m)| mtime_ns_to_ms(m))
                .unwrap_or(ctx.now_ms);
            match read_jsonl_lines_incremental(&file, prev.as_ref(), |line, _| {
                parse_claude_line(line, &mut messages, fallback_at);
            }) {
                Ok(res) => {
                    let rows: Vec<UsageRow> = messages.into_values().map(|m| m.row).collect();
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
                        .push(format!("读取 Claude 日志 {} 失败: {err}", file.display()));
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
    fn claude_reader_parses_usage_skips_forked_and_skips_unchanged() {
        let dir = TempDir::new().unwrap();
        let proj = dir.path().join(".claude/projects/demo-proj");
        fs::create_dir_all(&proj).unwrap();
        let log_file = proj.join("sess-1.jsonl");
        let content = concat!(
            "{\"type\":\"assistant\",\"timestamp\":\"2026-06-15T10:00:00Z\",\"sessionId\":\"s1\",\"cwd\":\"/repo/a\",\"message\":{\"id\":\"m1\",\"model\":\"claude-sonnet-4-5-20250929\",\"stop_reason\":null,\"usage\":{\"input_tokens\":100,\"output_tokens\":20,\"cache_read_input_tokens\":500,\"cache_creation_input_tokens\":150,\"cache_creation\":{\"ephemeral_1h_input_tokens\":50}}}}\n",
            "{\"type\":\"assistant\",\"timestamp\":\"2026-06-15T10:00:05Z\",\"sessionId\":\"s1\",\"cwd\":\"/repo/a\",\"message\":{\"id\":\"m1\",\"model\":\"claude-sonnet-4-5-20250929\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":100,\"output_tokens\":80,\"cache_read_input_tokens\":500,\"cache_creation_input_tokens\":150,\"cache_creation\":{\"ephemeral_1h_input_tokens\":50}}}}\n",
            "{\"type\":\"assistant\",\"timestamp\":\"2026-06-15T10:01:00Z\",\"sessionId\":\"s2\",\"cwd\":\"/repo/a\",\"forkedFrom\":{\"sessionId\":\"s1\"},\"message\":{\"id\":\"m2\",\"model\":\"claude-sonnet-4-5\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":999,\"output_tokens\":999}}}\n",
            "not valid json line\n"
        );
        fs::write(&log_file, content).unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_517_600_000,
            progress_cb: None,
        };

        let r1 = ClaudeReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.matched_files, 1);
        assert_eq!(r1.committed_rows, 1);

        // 第二次未变更扫描应直接跳过。
        let r2 = ClaudeReader.scan(&mut ctx).unwrap();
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
        // 仅保留 m1 的最终 stop_reason 行：input=100, output=80, cache_read=500, cache_write=150 (1h=50)。
        assert_eq!(sum.totals.input, 100);
        assert_eq!(sum.totals.output, 80);
        assert_eq!(sum.totals.cache_read, 500);
        assert_eq!(sum.totals.cache_write, 150);
        assert_eq!(sum.totals.cache_write_1h, 50);
    }
}

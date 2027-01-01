//! Codex CLI 本地 Rollout 日志增量解析器（`$CODEX_HOME` / `~/.codex/{sessions,archived_sessions}/**/*.jsonl(.zst)`）。
//!
//! 关键语义：
//! - 透明支持未压缩 `.jsonl` 与 `.jsonl.zst` 归档，两者共享同一稳定 `cursor_id`；
//! - 按会话累计高水位（`high_water`）做单调差值计算，并优先使用精确的 `last_token_usage`；
//! - 过滤 fork / 子代理重放自父会话的早于 `cutoff_ms` 的历史片段，杜绝重复统计；
//! - Codex 的 `input_tokens` 包含缓存读取与缓存写入，入库前换算为非缓存新鲜输入。

use std::collections::HashMap;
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

const RUNTIME_ID: &str = "codex";
const STATE_VERSION: u32 = 1;

pub struct CodexReader;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct CodexTokens {
    input: u64,
    cached: u64,
    cache_write: u64,
    output: u64,
}

impl CodexTokens {
    fn is_zero(self) -> bool {
        self.input == 0 && self.cached == 0 && self.cache_write == 0 && self.output == 0
    }

    fn difference(prev: Option<Self>, cur: Self) -> Self {
        let Some(p) = prev else {
            return cur;
        };
        Self {
            input: cur.input.saturating_sub(p.input),
            cached: cur.cached.saturating_sub(p.cached),
            cache_write: cur.cache_write.saturating_sub(p.cache_write),
            output: cur.output.saturating_sub(p.output),
        }
    }

    fn max_each(a: Self, b: Self) -> Self {
        Self {
            input: a.input.max(b.input),
            cached: a.cached.max(b.cached),
            cache_write: a.cache_write.max(b.cache_write),
            output: a.output.max(b.output),
        }
    }

    fn clamp(self) -> Self {
        let cached = self.cached.min(self.input);
        let cache_write = self.cache_write.min(self.input.saturating_sub(cached));
        Self {
            input: self.input,
            cached,
            cache_write,
            output: self.output,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RolloutState {
    v: u32,
    meta_seen: bool,
    thread_id: Option<String>,
    project: Option<String>,
    model: String,
    is_fork_child: bool,
    cutoff_ms: Option<i64>,
    n: u64,
    high_water: Option<CodexTokens>,
    by_source: HashMap<String, String>,
    previous_sig: Option<String>,
    last_at_ms: Option<i64>,
}

impl Default for RolloutState {
    fn default() -> Self {
        Self {
            v: STATE_VERSION,
            meta_seen: false,
            thread_id: None,
            project: None,
            model: String::new(),
            is_fork_child: false,
            cutoff_ms: None,
            n: 0,
            high_water: None,
            by_source: HashMap::new(),
            previous_sig: None,
            last_at_ms: None,
        }
    }
}

fn codex_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let base = env_non_empty(env, "CODEX_HOME")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".codex"));
    let mut roots = vec![base.join("sessions"), base.join("archived_sessions")];
    for extra in custom_paths {
        let name = extra.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "sessions" || name == "archived_sessions" {
            roots.push(extra.clone());
        } else {
            roots.push(extra.join("sessions"));
            roots.push(extra.join("archived_sessions"));
            roots.push(extra.clone());
        }
    }
    dedupe_paths(roots)
}

/// 抽取不含 `.zst` 的稳定 rollout 文件名作为跨压缩/归档游标键。
fn rollout_stable_name(path: &Path) -> Option<String> {
    let fname = path.file_name()?.to_str()?;
    let base = fname.strip_suffix(".zst").unwrap_or(fname);
    if base.starts_with("rollout-") && base.ends_with(".jsonl") {
        Some(base.to_string())
    } else {
        None
    }
}

fn rollout_id_from_name(name: &str) -> String {
    let stem = name.strip_suffix(".jsonl").unwrap_or(name);
    if stem.len() >= 36 {
        let tail = &stem[stem.len() - 36..];
        if tail.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
            return tail.to_ascii_lowercase();
        }
    }
    stem.to_string()
}

fn read_tokens(val: Option<&Value>) -> Option<CodexTokens> {
    let obj = val?.as_object()?;
    let input = val_u64(obj.get("input_tokens").or_else(|| obj.get("prompt_tokens")));
    let cached = val_u64(
        obj.get("cached_input_tokens")
            .or_else(|| obj.get("cache_read_input_tokens"))
            .or_else(|| obj.get("cached_tokens")),
    );
    let cache_write = val_u64(
        obj.get("cache_creation_input_tokens")
            .or_else(|| obj.get("cache_write_tokens")),
    );
    let output = val_u64(
        obj.get("output_tokens")
            .or_else(|| obj.get("completion_tokens")),
    );
    Some(CodexTokens {
        input,
        cached,
        cache_write,
        output,
    })
}

fn token_signature(total: Option<CodexTokens>, last: Option<CodexTokens>) -> String {
    let fmt = |t: Option<CodexTokens>| match t {
        Some(x) => format!("{},{},{},{}", x.input, x.cached, x.cache_write, x.output),
        None => "-".to_string(),
    };
    format!("{}|{}", fmt(total), fmt(last))
}

fn has_fork_parent(payload: &serde_json::Map<String, Value>) -> bool {
    if val_str(payload.get("forked_from_id"))
        .or_else(|| val_str(payload.get("parent_thread_id")))
        .or_else(|| val_str(payload.get("parent_id")))
        .is_some()
    {
        return true;
    }
    if let Some(sub) = payload
        .get("source")
        .and_then(Value::as_object)
        .and_then(|s| s.get("subagent"))
        .and_then(Value::as_object)
    {
        if sub.get("thread_spawn").is_some() || val_str(sub.get("parent_thread_id")).is_some() {
            return true;
        }
    }
    false
}

fn process_codex_line(
    line: &str,
    state: &mut RolloutState,
    rollout_id: &str,
    fallback_at: i64,
    rows: &mut Vec<UsageRow>,
) {
    if !line.contains("\"token_count\"")
        && !line.contains("\"session_meta\"")
        && !line.contains("\"turn_context\"")
        && !line.contains("\"thread_settings_applied\"")
    {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let Some(obj) = val.as_object() else {
        return;
    };
    let parsed_at = parse_timestamp_ms(obj.get("timestamp"));
    let at_ms = parsed_at.or(state.last_at_ms).unwrap_or(fallback_at);
    if let Some(t) = parsed_at {
        state.last_at_ms = Some(t);
    }

    let payload = obj.get("payload").and_then(Value::as_object);
    match val_str(obj.get("type")) {
        Some("session_meta") => {
            if !state.meta_seen {
                state.meta_seen = true;
                state.cutoff_ms = parsed_at;
                if let Some(p) = payload {
                    state.is_fork_child = has_fork_parent(p);
                    if let Some(tid) = val_str(p.get("id"))
                        .or_else(|| val_str(p.get("thread_id")))
                        .or_else(|| val_str(p.get("threadId")))
                    {
                        state.thread_id = Some(tid.to_ascii_lowercase());
                    }
                    if let Some(cwd) = val_str(p.get("cwd")).or_else(|| val_str(p.get("project"))) {
                        state.project = Some(cwd.to_string());
                    }
                }
            }
            if let Some(p) = payload {
                let raw_m = val_str(p.get("model")).or_else(|| {
                    p.get("info")
                        .and_then(Value::as_object)
                        .and_then(|i| val_str(i.get("model")))
                });
                if let Some(m) = raw_m {
                    let norm = normalize_model(m);
                    if !norm.is_empty() {
                        state.model = norm;
                    }
                }
            }
        }
        Some("turn_context") => {
            if let Some(p) = payload {
                let raw_m = val_str(p.get("model")).or_else(|| {
                    p.get("info")
                        .and_then(Value::as_object)
                        .and_then(|i| val_str(i.get("model")))
                });
                if let Some(m) = raw_m {
                    let norm = normalize_model(m);
                    if !norm.is_empty() {
                        state.model = norm;
                    }
                }
            }
        }
        Some("event_msg") => {
            let Some(p) = payload else {
                return;
            };
            if val_str(p.get("type")) == Some("thread_settings_applied") {
                if let Some(m) = p
                    .get("thread_settings")
                    .and_then(Value::as_object)
                    .and_then(|ts| val_str(ts.get("model")))
                {
                    let norm = normalize_model(m);
                    if !norm.is_empty() {
                        state.model = norm;
                    }
                }
                return;
            }
            if val_str(p.get("type")) != Some("token_count") {
                return;
            }
            let Some(info) = p.get("info").and_then(Value::as_object) else {
                return;
            };
            if let Some(m) = val_str(info.get("model"))
                .or_else(|| val_str(info.get("model_name")))
                .or_else(|| val_str(p.get("model")))
            {
                let norm = normalize_model(m);
                if !norm.is_empty() {
                    state.model = norm;
                }
            }

            let total = read_tokens(info.get("total_token_usage"));
            let last = read_tokens(info.get("last_token_usage"));
            if total.is_none() && last.is_none() {
                return;
            }

            let sig = token_signature(total, last);
            let source_lane = p
                .get("rate_limits")
                .and_then(Value::as_object)
                .and_then(|rl| val_str(rl.get("limit_id")))
                .unwrap_or("")
                .to_string();

            let is_repeat = total.is_some()
                && (state.by_source.get(&source_lane).map(String::as_str) == Some(sig.as_str())
                    || state.previous_sig.as_deref() == Some(sig.as_str()));
            if total.is_some() {
                state.by_source.insert(source_lane, sig.clone());
            }
            state.previous_sig = Some(sig);

            let delta = if is_repeat {
                CodexTokens::default()
            } else if let Some(l) = last {
                l
            } else if let Some(t) = total {
                CodexTokens::difference(state.high_water, t)
            } else {
                CodexTokens::default()
            };

            if let Some(t) = total {
                state.high_water = Some(match state.high_water {
                    Some(hw) => CodexTokens::max_each(hw, t),
                    None => t,
                });
            }

            // 过滤 fork / 子代理早于会话创建时间的重放事件。
            let is_replayed = state.is_fork_child
                && match (parsed_at, state.cutoff_ms) {
                    (Some(t), Some(c)) => t < c,
                    _ => false,
                };

            let clamped = delta.clamp();
            if clamped.is_zero() {
                return;
            }
            state.n += 1;
            if is_replayed {
                return;
            }

            let fresh_input = clamped
                .input
                .saturating_sub(clamped.cached)
                .saturating_sub(clamped.cache_write);
            rows.push(UsageRow {
                key: format!("codex:{rollout_id}:{}", state.n),
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(
                    state
                        .thread_id
                        .clone()
                        .unwrap_or_else(|| rollout_id.to_string()),
                ),
                project_path: state.project.clone(),
                model: state.model.clone(),
                at_ms,
                input_tokens: fresh_input,
                output_tokens: clamped.output,
                reasoning_tokens: 0,
                cache_read: clamped.cached,
                cache_write: clamped.cache_write,
                cache_write_1h: 0,
                turns: 0,
                reported_cost: None,
                usage_unknown: false,
            });
        }
        _ => {}
    }
}

impl LogReader for CodexReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        codex_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = codex_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let mut outcome = ReaderScanOutcome::default();
        let mut picked: HashMap<String, (PathBuf, bool, u64, i64)> = HashMap::new();

        for root in &roots {
            if !root.exists() {
                continue;
            }
            outcome.found_any = true;
            let candidates = if root.is_file() {
                vec![root.clone()]
            } else {
                walk_files_matching(root, 4, |p| rollout_stable_name(p).is_some())
            };
            for file in candidates {
                let Some(stable) = rollout_stable_name(&file) else {
                    continue;
                };
                let Ok((size, mtime_ns)) = file_fingerprint(&file) else {
                    continue;
                };
                let compressed = file
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("zst"));
                // 同名 rollout 同时存在明文与 `.zst` 时优先读取更新的明文版。
                let replace = match picked.get(&stable) {
                    None => true,
                    Some((_, old_comp, _, old_mtime)) => {
                        (*old_comp && !compressed)
                            || (*old_comp == compressed && mtime_ns > *old_mtime)
                    }
                };
                if replace {
                    picked.insert(stable, (file, compressed, size, mtime_ns));
                }
            }
        }

        outcome.matched_files = picked.len();
        if !outcome.found_any {
            return Ok(outcome);
        }

        let mut pending = Vec::new();
        let mut bytes_total = 0u64;
        for (stable, (file, _compressed, size, mtime_ns)) in picked {
            let cursor_id = format!("codex:{stable}");
            let prev = ctx.cursor(&cursor_id)?;
            let prev_own = prev.filter(|c| c.runtime_id == RUNTIME_ID);
            if is_unchanged(prev_own.as_ref(), size, mtime_ns) {
                continue;
            }
            bytes_total = bytes_total.saturating_add(size);
            pending.push((stable, file, cursor_id, prev_own, size, mtime_ns));
        }

        let files_total = pending.len();
        let mut bytes_done = 0u64;
        ctx.report_progress(0, files_total, 0, bytes_total);

        for (idx, (stable, file, cursor_id, prev, size, mtime_ns)) in pending.into_iter().enumerate()
        {
            let rollout_id = rollout_id_from_name(&stable);
            let fallback_at = mtime_ns_to_ms(mtime_ns);
            let prev_state: Option<RolloutState> = prev
                .as_ref()
                .and_then(|c| c.state_json.as_deref())
                .and_then(|raw| serde_json::from_str::<RolloutState>(raw).ok())
                .filter(|s| s.v == STATE_VERSION);

            let mut lines_buf: Vec<String> = Vec::new();
            match read_jsonl_lines_incremental(&file, prev.as_ref(), |line, _| {
                lines_buf.push(line.to_string());
            }) {
                Ok(res) => {
                    let mut state = if res.resumed {
                        prev_state.unwrap_or_default()
                    } else {
                        RolloutState::default()
                    };
                    let mut rows = Vec::new();
                    for line in &lines_buf {
                        process_codex_line(line, &mut state, &rollout_id, fallback_at, &mut rows);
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
                        .push(format!("读取 Codex 日志 {} 失败: {err}", file.display()));
                }
            }

            bytes_done = bytes_done.saturating_add(size);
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
    fn codex_reader_handles_zst_and_high_water_deltas() {
        let dir = TempDir::new().unwrap();
        let sess_dir = dir.path().join(".codex/sessions/2026/06/15");
        fs::create_dir_all(&sess_dir).unwrap();
        let file = sess_dir
            .join("rollout-2026-06-15T10-00-00-11111111-2222-3333-4444-555555555555.jsonl.zst");

        let log_text = concat!(
            "{\"type\":\"session_meta\",\"timestamp\":\"2026-06-15T10:00:00Z\",\"payload\":{\"id\":\"11111111-2222-3333-4444-555555555555\",\"cwd\":\"/repo/codex\"}}\n",
            "{\"type\":\"turn_context\",\"timestamp\":\"2026-06-15T10:00:01Z\",\"payload\":{\"model\":\"gpt-5.3-codex\"}}\n",
            "{\"type\":\"event_msg\",\"timestamp\":\"2026-06-15T10:00:10Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":1000,\"cached_input_tokens\":600,\"output_tokens\":200}}}}\n",
            "{\"type\":\"event_msg\",\"timestamp\":\"2026-06-15T10:00:11Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":1000,\"cached_input_tokens\":600,\"output_tokens\":200}}}}\n",
            "{\"type\":\"event_msg\",\"timestamp\":\"2026-06-15T10:00:20Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"total_token_usage\":{\"input_tokens\":1500,\"cached_input_tokens\":900,\"output_tokens\":350}}}}\n"
        );
        let compressed = zstd::stream::encode_all(log_text.as_bytes(), 1).unwrap();
        fs::write(&file, compressed).unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_517_620_000,
            progress_cb: None,
        };

        let r1 = CodexReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 2);

        let r2 = CodexReader.scan(&mut ctx).unwrap();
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
        // 第一条: input=400, cached=600, output=200; 第二条差值: total_in=500, cached=300 => input=200, output=150。
        assert_eq!(sum.totals.input, 600);
        assert_eq!(sum.totals.cache_read, 900);
        assert_eq!(sum.totals.output, 350);
    }
}

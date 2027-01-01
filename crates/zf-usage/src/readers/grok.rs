//! Grok Build (`grok-build`) 本地会话用量解析器
//! （`$GROK_HOME` / `~/.grok/{agent-host/sessions,sessions,archived_sessions}/` 下的 `updates.jsonl` 与 `usage.json`）。
//!
//! 单个 `usage.json` / `meta.json` 严格受 `MAX_JSON_FILE_BYTES`（32 MiB）保护。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cursor::{
    file_fingerprint, is_unchanged, mtime_ns_to_ms, read_json_file_guarded,
    read_jsonl_lines_incremental, MAX_JSON_FILE_BYTES,
};
use crate::model::{FileCursor, UsageError, UsageKind, UsageRow, UsageSource};
use crate::pricing::normalize_model;
use crate::readers::{
    decode_file_uri, dedupe_paths, env_non_empty, parse_timestamp_ms, percent_decode,
    resolve_home_path, val_str, val_u64, LogReader, ReaderScanOutcome, ScanContext,
};

const RUNTIME_ID: &str = "grok-build";

pub struct GrokReader;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct UsageJsonCursorState {
    v: u32,
    meta_mtime_ns: i64,
}

enum SessionSource {
    Updates {
        file: PathBuf,
        session_dir_name: String,
        project: Option<String>,
    },
    UsageJson {
        usage_file: PathBuf,
        meta_file: PathBuf,
        session_dir_name: String,
        project: Option<String>,
    },
}

struct ExtractedUsage {
    model: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
}

fn grok_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let base = env_non_empty(env, "GROK_HOME")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".grok"));
    let mut roots = vec![
        base.join("agent-host").join("sessions"),
        base.join("sessions"),
        base.join("archived_sessions"),
    ];
    for extra in custom_paths {
        let name = extra.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "sessions" || name == "archived_sessions" {
            roots.push(extra.clone());
        } else {
            roots.push(extra.join("agent-host").join("sessions"));
            roots.push(extra.join("sessions"));
            roots.push(extra.join("archived_sessions"));
            roots.push(extra.clone());
        }
    }
    dedupe_paths(roots)
}

fn decode_cwd_folder(name: &str) -> Option<String> {
    if !name.contains('%') {
        return None;
    }
    let decoded = percent_decode(name).trim().to_string();
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn list_grok_sessions(roots: &[PathBuf]) -> (bool, Vec<SessionSource>) {
    let mut found = false;
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();

    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        found = true;
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().to_string();
            let usage = dir.join("usage.json");
            let updates = dir.join("updates.jsonl");
            if usage.is_file() {
                let real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
                if visited_dirs.insert(real) {
                    out.push(SessionSource::UsageJson {
                        usage_file: usage,
                        meta_file: dir.join("meta.json"),
                        session_dir_name: dir_name,
                        project: None,
                    });
                }
                continue;
            }
            if updates.is_file() {
                let real = fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
                if visited_dirs.insert(real) {
                    out.push(SessionSource::Updates {
                        file: updates,
                        session_dir_name: dir_name,
                        project: None,
                    });
                }
                continue;
            }

            // 二级目录：<encoded_cwd>/<session_id>/
            let project = decode_cwd_folder(&dir_name);
            let Ok(children) = fs::read_dir(&dir) else {
                continue;
            };
            for child in children.flatten() {
                let cdir = child.path();
                if !cdir.is_dir() {
                    continue;
                }
                let cname = child.file_name().to_string_lossy().to_string();
                let c_updates = cdir.join("updates.jsonl");
                let c_usage = cdir.join("usage.json");
                let real = fs::canonicalize(&cdir).unwrap_or_else(|_| cdir.clone());
                if c_updates.is_file() {
                    if visited_dirs.insert(real) {
                        out.push(SessionSource::Updates {
                            file: c_updates,
                            session_dir_name: cname,
                            project: project.clone(),
                        });
                    }
                } else if c_usage.is_file() && visited_dirs.insert(real) {
                    out.push(SessionSource::UsageJson {
                        usage_file: c_usage,
                        meta_file: cdir.join("meta.json"),
                        session_dir_name: cname,
                        project: project.clone(),
                    });
                }
            }
        }
    }
    (found, out)
}

fn has_any_token_key(obj: &serde_json::Map<String, Value>) -> bool {
    [
        "inputTokens",
        "input_tokens",
        "promptTokens",
        "prompt_tokens",
        "outputTokens",
        "output_tokens",
        "completionTokens",
        "completion_tokens",
        "cachedReadTokens",
        "cached_read_tokens",
        "cacheReadTokens",
        "cache_read_tokens",
        "cacheReadInputTokens",
        "cache_read_input_tokens",
        "cachedInputTokens",
        "cached_input_tokens",
        "cacheCreationTokens",
        "cache_creation_tokens",
        "cacheWriteTokens",
        "cache_write_tokens",
    ]
    .iter()
    .any(|k| obj.contains_key(*k))
}

fn extract_token_row(
    rec: &serde_json::Map<String, Value>,
    raw_model: Option<&str>,
) -> Option<ExtractedUsage> {
    let cache_read = val_u64(
        rec.get("cachedReadTokens")
            .or_else(|| rec.get("cached_read_tokens"))
            .or_else(|| rec.get("cacheReadTokens"))
            .or_else(|| rec.get("cache_read_tokens"))
            .or_else(|| rec.get("cacheReadInputTokens"))
            .or_else(|| rec.get("cache_read_input_tokens"))
            .or_else(|| rec.get("cachedInputTokens"))
            .or_else(|| rec.get("cached_input_tokens")),
    );
    let cache_write = val_u64(
        rec.get("cacheCreationTokens")
            .or_else(|| rec.get("cache_creation_tokens"))
            .or_else(|| rec.get("cacheWriteTokens"))
            .or_else(|| rec.get("cache_write_tokens"))
            .or_else(|| rec.get("cacheCreationInputTokens"))
            .or_else(|| rec.get("cache_creation_input_tokens")),
    );
    let raw_input = val_u64(
        rec.get("inputTokens")
            .or_else(|| rec.get("input_tokens"))
            .or_else(|| rec.get("promptTokens"))
            .or_else(|| rec.get("prompt_tokens")),
    );
    // Grok 的 inputTokens 包含缓存读取部分，换算为非缓存新鲜输入；reasoning 已计入 outputTokens。
    let input = raw_input.saturating_sub(cache_read);
    let output = val_u64(
        rec.get("outputTokens")
            .or_else(|| rec.get("output_tokens"))
            .or_else(|| rec.get("completionTokens"))
            .or_else(|| rec.get("completion_tokens")),
    );
    if input + output + cache_read + cache_write == 0 {
        return None;
    }
    Some(ExtractedUsage {
        model: raw_model.map(normalize_model).unwrap_or_default(),
        input,
        output,
        cache_read,
        cache_write,
    })
}

fn extract_model_usages(source: &Value, fallback_model: Option<&str>) -> Vec<ExtractedUsage> {
    if let Some(arr) = source.as_array() {
        let mut out = Vec::new();
        for item in arr {
            let Some(rec) = item.as_object() else {
                continue;
            };
            let inner = rec
                .get("usage")
                .and_then(Value::as_object)
                .unwrap_or(rec);
            let m = val_str(rec.get("modelId"))
                .or_else(|| val_str(rec.get("model_id")))
                .or_else(|| val_str(rec.get("model")))
                .or_else(|| val_str(rec.get("modelName")))
                .or_else(|| val_str(rec.get("name")))
                .or(fallback_model);
            if let Some(u) = extract_token_row(inner, m) {
                out.push(u);
            }
        }
        return out;
    }
    let Some(obj) = source.as_object() else {
        return Vec::new();
    };
    if has_any_token_key(obj) {
        let m = val_str(obj.get("modelId"))
            .or_else(|| val_str(obj.get("model_id")))
            .or_else(|| val_str(obj.get("model")))
            .or(fallback_model);
        return extract_token_row(obj, m).into_iter().collect();
    }
    let mut out = Vec::new();
    for (k, v) in obj {
        let Some(rec) = v.as_object() else {
            continue;
        };
        let inner = rec
            .get("usage")
            .and_then(Value::as_object)
            .unwrap_or(rec);
        if !has_any_token_key(inner) {
            continue;
        }
        let m = val_str(rec.get("modelId"))
            .or_else(|| val_str(rec.get("model_id")))
            .or_else(|| val_str(rec.get("model")))
            .unwrap_or(k.as_str());
        if let Some(u) = extract_token_row(inner, Some(m)) {
            out.push(u);
        }
    }
    out
}

fn parse_grok_update_line(
    line: &str,
    line_end: u64,
    session_dir_name: &str,
    project: Option<&str>,
    fallback_at: i64,
) -> Vec<UsageRow> {
    if !line.contains("\"turn_completed\"") {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let Some(rec) = val.as_object() else {
        return Vec::new();
    };
    if val_str(rec.get("method")) != Some("_x.ai/session/update") {
        return Vec::new();
    }
    let Some(params) = rec.get("params").and_then(Value::as_object) else {
        return Vec::new();
    };
    let Some(update) = params.get("update").and_then(Value::as_object) else {
        return Vec::new();
    };
    if let Some(kind) = val_str(update.get("sessionUpdate")) {
        if kind != "turn_completed" {
            return Vec::new();
        }
    }
    let Some(usage) = update.get("usage").and_then(Value::as_object) else {
        return Vec::new();
    };
    let session_id = val_str(params.get("sessionId")).unwrap_or(session_dir_name);
    let prompt_id = val_str(update.get("prompt_id"))
        .map(str::to_string)
        .unwrap_or_else(|| format!("off{line_end}"));
    let at_ms = parse_timestamp_ms(rec.get("timestamp")).unwrap_or(fallback_at);
    let top_partial = usage.get("costIsPartial").and_then(Value::as_bool) == Some(true);

    let mut per_model: Vec<(Option<&str>, &serde_json::Map<String, Value>)> = Vec::new();
    if let Some(by_model) = usage.get("modelUsage").and_then(Value::as_object) {
        for (m, v) in by_model {
            if let Some(c) = v.as_object() {
                per_model.push((Some(m.as_str()), c));
            }
        }
    }
    if per_model.is_empty() {
        per_model.push((None, usage));
    }

    let mut by_key: HashMap<String, UsageRow> = HashMap::new();
    for (m_name, counters) in per_model {
        let Some(item) = extract_token_row(counters, m_name) else {
            continue;
        };
        let key_model = if item.model.is_empty() {
            "unknown"
        } else {
            item.model.as_str()
        };
        let key = format!("grok:{session_id}:{prompt_id}:{key_model}");
        let ticks = val_u64(counters.get("costUsdTicks"));
        let confirmed = !top_partial
            && counters.get("costIsPartial").and_then(Value::as_bool) != Some(true)
            && ticks > 0;
        let cost = if confirmed {
            Some((ticks as f64) / 1e10)
        } else {
            None
        };

        by_key
            .entry(key.clone())
            .and_modify(|row| {
                row.input_tokens = row.input_tokens.saturating_add(item.input);
                row.output_tokens = row.output_tokens.saturating_add(item.output);
                row.cache_read = row.cache_read.saturating_add(item.cache_read);
                row.cache_write = row.cache_write.saturating_add(item.cache_write);
                row.reported_cost = match (row.reported_cost, cost) {
                    (Some(a), Some(b)) => Some(a + b),
                    _ => None,
                };
            })
            .or_insert(UsageRow {
                key,
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(session_id.to_string()),
                project_path: project.map(str::to_string),
                model: item.model,
                at_ms,
                input_tokens: item.input,
                output_tokens: item.output,
                reasoning_tokens: 0,
                cache_read: item.cache_read,
                cache_write: item.cache_write,
                cache_write_1h: 0,
                turns: 0,
                reported_cost: cost,
                usage_unknown: false,
            });
    }
    by_key.into_values().collect()
}

fn parse_meta_json(val: &Value) -> (Option<String>, Option<String>, Option<i64>) {
    let Some(obj) = val.as_object() else {
        return (None, None, None);
    };
    let mut project = None;
    if let Some(list) = obj
        .get("workspacePaths")
        .or_else(|| obj.get("workspace_paths"))
        .or_else(|| obj.get("workspaces"))
        .and_then(Value::as_array)
    {
        for item in list {
            if let Some(s) = item.as_str() {
                if let Some(p) = decode_file_uri(s) {
                    project = Some(p);
                    break;
                }
            } else if let Some(o) = item.as_object() {
                if let Some(s) = val_str(o.get("path"))
                    .or_else(|| val_str(o.get("uri")))
                    .or_else(|| val_str(o.get("root")))
                {
                    if let Some(p) = decode_file_uri(s) {
                        project = Some(p);
                        break;
                    }
                }
            }
        }
    }
    if project.is_none() {
        project = val_str(obj.get("workspacePath"))
            .or_else(|| val_str(obj.get("workspace_path")))
            .or_else(|| val_str(obj.get("workingDirectory")))
            .or_else(|| val_str(obj.get("cwd")))
            .or_else(|| val_str(obj.get("project")))
            .and_then(decode_file_uri);
    }
    let sid = val_str(obj.get("sessionId"))
        .or_else(|| val_str(obj.get("session_id")))
        .or_else(|| val_str(obj.get("id")))
        .map(str::to_string);
    let at = parse_timestamp_ms(
        obj.get("updatedAt")
            .or_else(|| obj.get("updated_at"))
            .or_else(|| obj.get("createdAt"))
            .or_else(|| obj.get("timestamp")),
    );
    (project, sid, at)
}

fn parse_usage_json(
    val: &Value,
    fallback_session: &str,
    project: Option<String>,
    meta_sid: Option<String>,
    meta_at: Option<i64>,
    fallback_at: i64,
) -> Vec<UsageRow> {
    let Some(root) = val.as_object() else {
        return Vec::new();
    };
    let session_id = val_str(root.get("sessionId"))
        .or_else(|| val_str(root.get("session_id")))
        .map(str::to_string)
        .or(meta_sid)
        .unwrap_or_else(|| fallback_session.to_string());
    let primary_model = val_str(root.get("primaryModelId"))
        .or_else(|| val_str(root.get("primary_model_id")))
        .or_else(|| val_str(root.get("modelId")))
        .or_else(|| val_str(root.get("model_id")))
        .or_else(|| val_str(root.get("model")));
    let root_at = parse_timestamp_ms(
        root.get("updatedAt")
            .or_else(|| root.get("updated_at"))
            .or_else(|| root.get("timestamp"))
            .or_else(|| root.get("createdAt")),
    )
    .or(meta_at)
    .unwrap_or(fallback_at);

    let mut by_key: HashMap<String, UsageRow> = HashMap::new();
    let mut add_item = |turn_id: &str, at_ms: i64, item: ExtractedUsage| {
        let key_model = if item.model.is_empty() {
            "unknown"
        } else {
            item.model.as_str()
        };
        let key = format!("grok:{session_id}:{turn_id}:{key_model}");
        by_key
            .entry(key.clone())
            .and_modify(|r| {
                r.input_tokens = r.input_tokens.saturating_add(item.input);
                r.output_tokens = r.output_tokens.saturating_add(item.output);
                r.cache_read = r.cache_read.saturating_add(item.cache_read);
                r.cache_write = r.cache_write.saturating_add(item.cache_write);
                if at_ms > r.at_ms {
                    r.at_ms = at_ms;
                }
            })
            .or_insert(UsageRow {
                key,
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(session_id.clone()),
                project_path: project.clone(),
                model: item.model,
                at_ms,
                input_tokens: item.input,
                output_tokens: item.output,
                reasoning_tokens: 0,
                cache_read: item.cache_read,
                cache_write: item.cache_write,
                cache_write_1h: 0,
                turns: 0,
                reported_cost: None,
                usage_unknown: false,
            });
    };

    let raw_turns = root
        .get("turns")
        .or_else(|| root.get("turnUsage"))
        .or_else(|| root.get("turn_usage"))
        .or_else(|| root.get("requests"))
        .or_else(|| root.get("entries"))
        .or_else(|| root.get("history"));

    if let Some(arr) = raw_turns.and_then(Value::as_array) {
        if !arr.is_empty() {
            for (i, tval) in arr.iter().enumerate() {
                let Some(tobj) = tval.as_object() else {
                    continue;
                };
                let tid = tobj
                    .get("turn")
                    .or_else(|| tobj.get("turnNumber"))
                    .or_else(|| tobj.get("index"))
                    .or_else(|| tobj.get("id"))
                    .and_then(|v| {
                        v.as_i64()
                            .map(|n| n.to_string())
                            .or_else(|| v.as_str().map(str::to_string))
                    })
                    .unwrap_or_else(|| (i + 1).to_string());
                let tat = parse_timestamp_ms(
                    tobj.get("completedAt")
                        .or_else(|| tobj.get("updatedAt"))
                        .or_else(|| tobj.get("timestamp"))
                        .or_else(|| tobj.get("at")),
                )
                .unwrap_or(root_at);
                let tmodel = val_str(tobj.get("modelId"))
                    .or_else(|| val_str(tobj.get("model")))
                    .or(primary_model);
                let src = tobj
                    .get("modelUsage")
                    .or_else(|| tobj.get("model_usage"))
                    .or_else(|| tobj.get("models"))
                    .or_else(|| tobj.get("usage"))
                    .unwrap_or(tval);
                for item in extract_model_usages(src, tmodel) {
                    add_item(&tid, tat, item);
                }
            }
            return by_key.into_values().collect();
        }
    }

    // 顶层按模型累计模式：固定 turn 为 `0`，文件覆写时同一主键按差值更新。
    let top_src = root
        .get("modelUsage")
        .or_else(|| root.get("model_usage"))
        .or_else(|| root.get("models"))
        .or_else(|| root.get("usage"))
        .unwrap_or(val);
    for item in extract_model_usages(top_src, primary_model) {
        add_item("0", root_at, item);
    }
    by_key.into_values().collect()
}

impl LogReader for GrokReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        grok_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = grok_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let (found, entries) = list_grok_sessions(&roots);
        let mut outcome = ReaderScanOutcome {
            found_any: found,
            matched_files: entries.len(),
            ..Default::default()
        };
        if !found {
            return Ok(outcome);
        }

        let total_files = entries.len();
        ctx.report_progress(0, total_files, 0, 0);

        for (idx, item) in entries.into_iter().enumerate() {
            match item {
                SessionSource::Updates {
                    file,
                    session_dir_name,
                    project,
                } => {
                    let Ok((size, mtime_ns)) = file_fingerprint(&file) else {
                        continue;
                    };
                    let cursor_id = file.to_string_lossy().to_string();
                    let prev = ctx
                        .cursor(&cursor_id)?
                        .filter(|c| c.runtime_id == RUNTIME_ID);
                    if is_unchanged(prev.as_ref(), size, mtime_ns) {
                        ctx.report_progress(idx + 1, total_files, 0, 0);
                        continue;
                    }
                    let fallback_at = mtime_ns_to_ms(mtime_ns);
                    let mut rows_map: HashMap<String, UsageRow> = HashMap::new();
                    match read_jsonl_lines_incremental(&file, prev.as_ref(), |line, end| {
                        for r in parse_grok_update_line(
                            line,
                            end,
                            &session_dir_name,
                            project.as_deref(),
                            fallback_at,
                        ) {
                            rows_map.insert(r.key.clone(), r);
                        }
                    }) {
                        Ok(res) => {
                            let rows: Vec<UsageRow> = rows_map.into_values().collect();
                            let cursor = FileCursor {
                                cursor_id,
                                runtime_id: RUNTIME_ID.to_string(),
                                size_bytes: res.size_bytes,
                                mtime_ns: res.mtime_ns,
                                offset_bytes: res.offset_bytes,
                                tail_hash: res.tail_hash,
                                state_json: None,
                                seen_at_ms: ctx.now_ms,
                            };
                            outcome.committed_rows += ctx.commit(&rows, Some(&cursor))?;
                        }
                        Err(err) => {
                            outcome.warnings.push(format!(
                                "读取 Grok updates.jsonl {} 失败: {err}",
                                file.display()
                            ));
                        }
                    }
                }
                SessionSource::UsageJson {
                    usage_file,
                    meta_file,
                    session_dir_name,
                    project,
                } => {
                    let Ok((size, mtime_ns)) = file_fingerprint(&usage_file) else {
                        continue;
                    };
                    let meta_mtime = file_fingerprint(&meta_file).map(|(_, m)| m).unwrap_or(0);
                    let cursor_id = usage_file.to_string_lossy().to_string();
                    let prev = ctx
                        .cursor(&cursor_id)?
                        .filter(|c| c.runtime_id == RUNTIME_ID);
                    let prev_meta_mtime = prev
                        .as_ref()
                        .and_then(|c| c.state_json.as_deref())
                        .and_then(|s| serde_json::from_str::<UsageJsonCursorState>(s).ok())
                        .map(|s| s.meta_mtime_ns);
                    if is_unchanged(prev.as_ref(), size, mtime_ns)
                        && prev_meta_mtime == Some(meta_mtime)
                    {
                        ctx.report_progress(idx + 1, total_files, 0, 0);
                        continue;
                    }
                    match read_json_file_guarded(&usage_file, MAX_JSON_FILE_BYTES) {
                        Ok(None) => {
                            outcome.warnings.push(format!(
                                "跳过超过 32 MiB 上限的 Grok 文件 {}",
                                usage_file.display()
                            ));
                        }
                        Ok(Some((raw_usage, u_size, u_mtime))) => {
                            let (meta_proj, meta_sid, meta_at) =
                                match read_json_file_guarded(&meta_file, MAX_JSON_FILE_BYTES) {
                                    Ok(Some((raw_meta, _, _))) => {
                                        serde_json::from_str::<Value>(&raw_meta)
                                            .map(|v| parse_meta_json(&v))
                                            .unwrap_or((None, None, None))
                                    }
                                    _ => (None, None, None),
                                };
                            if let Ok(val) = serde_json::from_str::<Value>(&raw_usage) {
                                let rows = parse_usage_json(
                                    &val,
                                    &session_dir_name,
                                    project.or(meta_proj),
                                    meta_sid,
                                    meta_at,
                                    mtime_ns_to_ms(u_mtime),
                                );
                                let state = UsageJsonCursorState {
                                    v: 1,
                                    meta_mtime_ns: meta_mtime,
                                };
                                let cursor = FileCursor {
                                    cursor_id,
                                    runtime_id: RUNTIME_ID.to_string(),
                                    size_bytes: u_size,
                                    mtime_ns: u_mtime,
                                    offset_bytes: u_size,
                                    tail_hash: None,
                                    state_json: serde_json::to_string(&state).ok(),
                                    seen_at_ms: ctx.now_ms,
                                };
                                outcome.committed_rows += ctx.commit(&rows, Some(&cursor))?;
                            }
                        }
                        Err(err) => {
                            outcome.warnings.push(format!(
                                "读取 Grok usage.json {} 失败: {err}",
                                usage_file.display()
                            ));
                        }
                    }
                }
            }
            ctx.report_progress(idx + 1, total_files, 0, 0);
        }

        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn grok_reader_parses_updates_jsonl_and_usage_json() {
        let dir = TempDir::new().unwrap();
        // 1. TUI updates.jsonl（带 costUsdTicks）
        let tui_dir = dir.path().join(".grok/sessions/%2Frepo%2Fgrok-tui/s-tui");
        fs::create_dir_all(&tui_dir).unwrap();
        fs::write(
            tui_dir.join("updates.jsonl"),
            "{\"method\":\"_x.ai/session/update\",\"timestamp\":\"2026-06-15T11:00:00Z\",\"params\":{\"sessionId\":\"s-tui\",\"update\":{\"sessionUpdate\":\"turn_completed\",\"prompt_id\":\"p1\",\"usage\":{\"modelUsage\":{\"grok-4.7\":{\"inputTokens\":1000,\"cachedReadTokens\":400,\"outputTokens\":150,\"costUsdTicks\":50000000}}}}}}\n",
        )
        .unwrap();

        // 2. agent-host usage.json + meta.json
        let ah_dir = dir.path().join(".grok/agent-host/sessions/s-ah");
        fs::create_dir_all(&ah_dir).unwrap();
        fs::write(
            ah_dir.join("meta.json"),
            "{\"sessionId\":\"s-ah\",\"workspacePaths\":[\"file:///repo/grok-ah\"]}",
        )
        .unwrap();
        fs::write(
            ah_dir.join("usage.json"),
            "{\"sessionId\":\"s-ah\",\"updatedAt\":1781521200000,\"turns\":[{\"turn\":1,\"modelUsage\":{\"grok-4.7\":{\"inputTokens\":500,\"cachedReadTokens\":200,\"outputTokens\":100}}}]}",
        )
        .unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_522_000_000,
            progress_cb: None,
        };

        let r1 = GrokReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 2);
        assert_eq!(GrokReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        // input: (1000-400) + (500-200) = 900; cache_read: 600; output: 250
        assert_eq!(sum.totals.input, 900);
        assert_eq!(sum.totals.cache_read, 600);
        assert_eq!(sum.totals.output, 250);
    }
}

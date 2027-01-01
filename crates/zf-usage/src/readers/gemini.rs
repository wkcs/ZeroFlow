//! Gemini CLI 本地会话与子代理日志只读解析器
//! （`$GEMINI_CLI_HOME` / `~/.gemini/tmp/*/chats/session-*.json(l)` 及 `<mainSessionId>/*.jsonl`）。
//!
//! 单文件受 `MAX_JSON_FILE_BYTES`（32 MiB）保护；支持 legacy 单对象 JSON 与含 `$set` / `$rewindTo` 的 JSONL 回放。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cursor::{
    file_fingerprint, is_unchanged, mtime_ns_to_ms, read_json_file_guarded, MAX_JSON_FILE_BYTES,
};
use crate::model::{FileCursor, UsageError, UsageKind, UsageRow, UsageSource};
use crate::pricing::normalize_model;
use crate::readers::{
    dedupe_paths, env_non_empty, parse_timestamp_ms, resolve_home_path, val_str, val_u64,
    LogReader, ReaderScanOutcome, ScanContext,
};

const RUNTIME_ID: &str = "gemini";

pub struct GeminiReader;

struct CandidateSession {
    file: PathBuf,
    project_dir: Option<String>,
    parent_session: Option<String>,
}

fn gemini_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let base = env_non_empty(env, "GEMINI_CLI_HOME")
        .map(|p| resolve_home_path(home, p).join(".gemini"))
        .unwrap_or_else(|| home.join(".gemini"));
    let mut roots = vec![base.join("tmp")];
    for extra in custom_paths {
        let name = extra.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name == "tmp" || name == "chats" {
            roots.push(extra.clone());
        } else if extra.join("tmp").is_dir() {
            roots.push(extra.join("tmp"));
        } else if extra.join(".gemini").join("tmp").is_dir() {
            roots.push(extra.join(".gemini").join("tmp"));
        } else {
            roots.push(extra.clone());
        }
    }
    dedupe_paths(roots)
}

fn read_project_root_marker(hash_dir: &Path) -> Option<String> {
    fs::read_to_string(hash_dir.join(".project_root"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn list_chats_dir(chats_dir: &Path, project_dir: Option<String>) -> Vec<CandidateSession> {
    let Ok(entries) = fs::read_dir(chats_dir) else {
        return Vec::new();
    };
    let mut all_names: HashSet<String> = HashSet::new();
    let mut collected = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        all_names.insert(name.clone());
        collected.push((entry.path(), name));
    }

    let mut out = Vec::new();
    for (path, name) in collected {
        if path.is_dir() {
            // 子代理目录：<chats>/<mainSessionId>/*.jsonl
            if let Ok(subs) = fs::read_dir(&path) {
                for sub in subs.flatten() {
                    let sp = sub.path();
                    if sp.is_file() && sp.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                        out.push(CandidateSession {
                            file: sp,
                            project_dir: project_dir.clone(),
                            parent_session: Some(name.clone()),
                        });
                    }
                }
            }
            continue;
        }
        if !path.is_file() || !name.starts_with("session-") {
            continue;
        }
        if name.ends_with(".jsonl") {
            out.push(CandidateSession {
                file: path,
                project_dir: project_dir.clone(),
                parent_session: None,
            });
        } else if let Some(stem) = name.strip_suffix(".json") {
            // 若已迁移为同名前缀 .jsonl，则跳过遗留 .json 防止重复。
            let migrated = format!("{stem}.jsonl");
            if !all_names.contains(&migrated) {
                out.push(CandidateSession {
                    file: path,
                    project_dir: project_dir.clone(),
                    parent_session: None,
                });
            }
        }
    }
    out
}

fn list_gemini_sessions(roots: &[PathBuf]) -> (bool, Vec<CandidateSession>) {
    let mut found = false;
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out = Vec::new();

    for root in roots {
        if !root.exists() {
            continue;
        }
        found = true;
        let candidates = if root.file_name().and_then(|n| n.to_str()) == Some("chats") {
            let proj = root.parent().and_then(read_project_root_marker);
            list_chats_dir(root, proj)
        } else {
            let mut list = Vec::new();
            if let Ok(entries) = fs::read_dir(root) {
                for entry in entries.flatten() {
                    let hash_dir = entry.path();
                    if !hash_dir.is_dir() {
                        continue;
                    }
                    let proj = read_project_root_marker(&hash_dir);
                    list.extend(list_chats_dir(&hash_dir.join("chats"), proj));
                }
            }
            list
        };
        for c in candidates {
            let real = fs::canonicalize(&c.file).unwrap_or_else(|_| c.file.clone());
            if seen.insert(real) {
                out.push(c);
            }
        }
    }
    (found, out)
}

/// 回放 Gemini CLI 会话文档（兼容单对象 JSON 与含 `$set` / `$rewindTo` / 按 id upsert 的 JSONL 流）。
fn parse_gemini_document(raw: &str) -> Option<(Option<String>, Vec<serde_json::Map<String, Value>>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(Value::Object(whole)) = serde_json::from_str::<Value>(trimmed) {
        let has_set_snapshot = whole
            .get("$set")
            .and_then(Value::as_object)
            .is_some_and(|s| s.get("sessionId").is_some() && s.get("messages").is_some());
        if !has_set_snapshot || whole.get("messages").is_some() || whole.get("id").is_some() {
            let msgs = whole
                .get("messages")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_object().cloned())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            return Some((val_str(whole.get("sessionId")).map(str::to_string), msgs));
        }
    }

    let mut session_id: Option<String> = None;
    let mut messages: Vec<serde_json::Map<String, Value>> = Vec::new();
    let mut index_by_id: HashMap<String, usize> = HashMap::new();
    let mut saw_any = false;

    let upsert = |msg: serde_json::Map<String, Value>,
                  messages: &mut Vec<serde_json::Map<String, Value>>,
                  index_by_id: &mut HashMap<String, usize>| {
        let Some(id) = val_str(msg.get("id")).map(str::to_string) else {
            return;
        };
        if let Some(&idx) = index_by_id.get(&id) {
            messages[idx] = msg;
        } else {
            let idx = messages.len();
            index_by_id.insert(id, idx);
            messages.push(msg);
        }
    };

    for line in raw.lines() {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        let Ok(Value::Object(rec)) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        saw_any = true;

        if let Some(rewind_id) = val_str(rec.get("$rewindTo")) {
            if let Some(&idx) = index_by_id.get(rewind_id) {
                let removed: Vec<_> = messages.drain(idx..).collect();
                for item in removed {
                    if let Some(id) = val_str(item.get("id")) {
                        index_by_id.remove(id);
                    }
                }
            } else {
                messages.clear();
                index_by_id.clear();
            }
            continue;
        }

        if val_str(rec.get("id")).is_some() {
            upsert(rec, &mut messages, &mut index_by_id);
            continue;
        }

        if let Some(set_obj) = rec.get("$set").and_then(Value::as_object) {
            if let Some(sid) = val_str(set_obj.get("sessionId")) {
                session_id = Some(sid.to_string());
            }
            if let Some(arr) = set_obj.get("messages").and_then(Value::as_array) {
                messages.clear();
                index_by_id.clear();
                for item in arr {
                    if let Some(m) = item.as_object() {
                        upsert(m.clone(), &mut messages, &mut index_by_id);
                    }
                }
            }
            continue;
        }

        if let Some(sid) = val_str(rec.get("sessionId")) {
            session_id = Some(sid.to_string());
            if let Some(arr) = rec.get("messages").and_then(Value::as_array) {
                for item in arr {
                    if let Some(m) = item.as_object() {
                        upsert(m.clone(), &mut messages, &mut index_by_id);
                    }
                }
            }
        }
    }

    if saw_any {
        Some((session_id, messages))
    } else {
        None
    }
}

fn rows_from_gemini_doc(
    cand: &CandidateSession,
    raw: &str,
    fallback_at: i64,
) -> Vec<UsageRow> {
    let Some((doc_sid, messages)) = parse_gemini_document(raw) else {
        return Vec::new();
    };
    let fallback_session = cand
        .file
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("session")
        .to_string();
    let record_session = doc_sid.unwrap_or(fallback_session);
    let session_id = cand
        .parent_session
        .clone()
        .unwrap_or_else(|| record_session.clone());

    let mut rows = Vec::new();
    for (i, msg) in messages.iter().enumerate() {
        if val_str(msg.get("type")) != Some("gemini") {
            continue;
        }
        let Some(tokens) = msg.get("tokens").and_then(Value::as_object) else {
            continue;
        };
        let raw_input = val_u64(tokens.get("input"));
        let output = val_u64(tokens.get("output"));
        let cached = val_u64(tokens.get("cached"));
        let thoughts = val_u64(tokens.get("thoughts"));
        if raw_input + output + cached + thoughts == 0 {
            continue;
        }
        // Gemini CLI 的 input 包含 cached，将其拆分为新鲜输入 + 缓存读取；thoughts 独立上报记入 reasoning。
        let cache_read = if raw_input > 0 {
            cached.min(raw_input)
        } else {
            cached
        };
        let fresh_input = raw_input.saturating_sub(cache_read);
        let msg_id = val_str(msg.get("id"))
            .map(str::to_string)
            .unwrap_or_else(|| format!("idx-{i}"));
        let at_ms = parse_timestamp_ms(msg.get("timestamp")).unwrap_or(fallback_at);

        rows.push(UsageRow {
            key: format!("gemini:{record_session}:{msg_id}"),
            source: UsageSource::Log,
            runtime_id: RUNTIME_ID.to_string(),
            kind: UsageKind::CliLog,
            session_id: Some(session_id.clone()),
            project_path: cand.project_dir.clone(),
            model: normalize_model(val_str(msg.get("model")).unwrap_or("")),
            at_ms,
            input_tokens: fresh_input,
            output_tokens: output,
            reasoning_tokens: thoughts,
            cache_read,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 0,
            reported_cost: None,
            usage_unknown: false,
        });
    }
    rows
}

impl LogReader for GeminiReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        gemini_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = gemini_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let (found, candidates) = list_gemini_sessions(&roots);
        let mut outcome = ReaderScanOutcome {
            found_any: found,
            matched_files: candidates.len(),
            ..Default::default()
        };
        if !found {
            return Ok(outcome);
        }

        let mut pending = Vec::new();
        let mut bytes_total = 0u64;
        for cand in candidates {
            let Ok((size, mtime_ns)) = file_fingerprint(&cand.file) else {
                continue;
            };
            if size > MAX_JSON_FILE_BYTES {
                outcome.warnings.push(format!(
                    "跳过超过 32 MiB 上限的 Gemini 会话文件 {}",
                    cand.file.display()
                ));
                continue;
            }
            let cursor_id = cand.file.to_string_lossy().to_string();
            let prev = ctx
                .cursor(&cursor_id)?
                .filter(|c| c.runtime_id == RUNTIME_ID);
            if is_unchanged(prev.as_ref(), size, mtime_ns) {
                continue;
            }
            bytes_total = bytes_total.saturating_add(size);
            pending.push((cand, cursor_id, size));
        }

        let files_total = pending.len();
        let mut bytes_done = 0u64;
        ctx.report_progress(0, files_total, 0, bytes_total);

        for (idx, (cand, cursor_id, size)) in pending.into_iter().enumerate() {
            match read_json_file_guarded(&cand.file, MAX_JSON_FILE_BYTES) {
                Ok(Some((raw, f_size, f_mtime))) => {
                    let rows = rows_from_gemini_doc(&cand, &raw, mtime_ns_to_ms(f_mtime));
                    let cursor = FileCursor {
                        cursor_id,
                        runtime_id: RUNTIME_ID.to_string(),
                        size_bytes: f_size,
                        mtime_ns: f_mtime,
                        offset_bytes: f_size,
                        tail_hash: None,
                        state_json: None,
                        seen_at_ms: ctx.now_ms,
                    };
                    outcome.committed_rows += ctx.commit(&rows, Some(&cursor))?;
                }
                Ok(None) => {
                    outcome.warnings.push(format!(
                        "跳过超过 32 MiB 上限的 Gemini 会话文件 {}",
                        cand.file.display()
                    ));
                }
                Err(err) => {
                    outcome.warnings.push(format!(
                        "读取 Gemini 会话文件 {} 失败: {err}",
                        cand.file.display()
                    ));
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
    use tempfile::TempDir;

    #[test]
    fn gemini_reader_parses_jsonl_with_rewind_and_project_root() {
        let dir = TempDir::new().unwrap();
        let hash_dir = dir.path().join(".gemini/tmp/proj-hash-1");
        let chats_dir = hash_dir.join("chats");
        fs::create_dir_all(&chats_dir).unwrap();
        fs::write(hash_dir.join(".project_root"), "/repo/gemini-app\n").unwrap();

        let session_file = chats_dir.join("session-abc.jsonl");
        let content = concat!(
            "{\"$set\":{\"sessionId\":\"sess-g1\",\"messages\":[]}}\n",
            "{\"id\":\"m1\",\"type\":\"gemini\",\"model\":\"gemini-2.5-pro\",\"timestamp\":\"2026-06-15T10:00:00Z\",\"tokens\":{\"input\":1000,\"cached\":700,\"output\":200,\"thoughts\":150}}\n",
            "{\"id\":\"m2\",\"type\":\"gemini\",\"model\":\"gemini-2.5-pro\",\"timestamp\":\"2026-06-15T10:01:00Z\",\"tokens\":{\"input\":500,\"cached\":0,\"output\":50,\"thoughts\":0}}\n",
            "{\"$rewindTo\":\"m2\"}\n"
        );
        fs::write(&session_file, content).unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_518_000_000,
            progress_cb: None,
        };

        let r1 = GeminiReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 1);
        assert_eq!(GeminiReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        // m2 被 $rewindTo 撤销，仅保留 m1: input=300, cached=700, output=200, reasoning=150
        assert_eq!(sum.totals.input, 300);
        assert_eq!(sum.totals.cache_read, 700);
        assert_eq!(sum.totals.output, 200);
        assert_eq!(sum.totals.reasoning, 150);
        assert_eq!(sum.breakdowns.projects[0].id, "/repo/gemini-app");
    }
}

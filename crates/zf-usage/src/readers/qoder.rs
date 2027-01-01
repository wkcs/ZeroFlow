//! Qoder 与 Qoder CN 本地会话日志增量解析器
//! （`$QODER_CONFIG_DIR` / `~/.qoder/projects` 与 `$QODERCN_CONFIG_DIR` / `~/.qoder-cn/projects`）。

use std::collections::{HashMap, HashSet};
use std::fs;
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

const RUNTIME_ID: &str = "qoder";

pub struct QoderReader;

struct QoderEditionRoot {
    edition: &'static str,
    config_dir: PathBuf,
    projects_dir: PathBuf,
}

struct ParsedQoderMsg {
    row: UsageRow,
    stopped: bool,
}

fn qoder_edition_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<QoderEditionRoot> {
    let qoder_cfg = env_non_empty(env, "QODER_CONFIG_DIR")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".qoder"));
    let qodercn_cfg = env_non_empty(env, "QODERCN_CONFIG_DIR")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".qoder-cn"));

    let mut out = vec![
        QoderEditionRoot {
            edition: "qoder",
            projects_dir: qoder_cfg.join("projects"),
            config_dir: qoder_cfg,
        },
        QoderEditionRoot {
            edition: "qoder-cn",
            projects_dir: qodercn_cfg.join("projects"),
            config_dir: qodercn_cfg,
        },
    ];

    for extra in custom_paths {
        let is_projects = extra
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "projects");
        let (cfg, proj) = if is_projects {
            (
                extra.parent().unwrap_or(extra).to_path_buf(),
                extra.clone(),
            )
        } else {
            let nested = extra.join("projects");
            if nested.is_dir() {
                (extra.clone(), nested)
            } else {
                (extra.clone(), extra.clone())
            }
        };
        let edition = if cfg.to_string_lossy().contains("qoder-cn") {
            "qoder-cn"
        } else {
            "qoder"
        };
        out.push(QoderEditionRoot {
            edition,
            config_dir: cfg,
            projects_dir: proj,
        });
    }
    out
}

fn read_anthropic_provider_ids(config_dir: &Path) -> HashSet<String> {
    let mut ids = HashSet::new();
    let Ok(raw) = fs::read_to_string(config_dir.join("settings.json")) else {
        return ids;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return ids;
    };
    let Some(providers) = val
        .get("customProviders")
        .or_else(|| val.get("providers"))
        .and_then(Value::as_object)
    else {
        return ids;
    };
    for (id, v) in providers {
        if val_str(v.get("protocol")).is_some_and(|p| p.eq_ignore_ascii_case("anthropic")) {
            ids.insert(id.clone());
        }
    }
    ids
}

fn replaces(
    prev: Option<&ParsedQoderMsg>,
    stopped: bool,
    output: u64,
    cache_write_1h: u64,
) -> bool {
    let Some(p) = prev else {
        return true;
    };
    if stopped != p.stopped {
        return stopped;
    }
    if output != p.row.output_tokens {
        return output > p.row.output_tokens;
    }
    cache_write_1h > p.row.cache_write_1h
}

fn parse_qoder_line(
    line: &str,
    edition: &str,
    anthropic_providers: &HashSet<String>,
    fallback_session: &str,
    fallback_at: i64,
    messages: &mut HashMap<String, ParsedQoderMsg>,
) {
    if !line.contains("\"usage\"") {
        return;
    }
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let Some(rec) = val.as_object() else {
        return;
    };
    if val_str(rec.get("type")) != Some("assistant")
        || rec.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
    {
        return;
    }
    let Some(msg) = rec.get("message").and_then(Value::as_object) else {
        return;
    };
    let Some(usage) = msg.get("usage").and_then(Value::as_object) else {
        return;
    };
    let Some(identity) = val_str(msg.get("id"))
        .or_else(|| val_str(rec.get("requestId")))
        .or_else(|| val_str(rec.get("uuid")))
    else {
        return;
    };

    let raw_input = val_u64(usage.get("input_tokens"));
    let output = val_u64(usage.get("output_tokens"));
    let cache_read = val_u64(usage.get("cache_read_input_tokens"));
    let cache_write = val_u64(usage.get("cache_creation_input_tokens"));
    let cache_write_1h = usage
        .get("cache_creation")
        .and_then(Value::as_object)
        .map(|cc| val_u64(cc.get("ephemeral_1h_input_tokens")))
        .unwrap_or(0);
    if raw_input + output + cache_read + cache_write == 0 {
        return;
    }

    let custom_provider = val_str(rec.get("customProviderId"));
    // 仅显式配置为 anthropic 协议的自定义提供商报告新鲜输入，其余内置/OpenAI 协议均包含缓存。
    let fresh_input = if custom_provider.is_some_and(|id| anthropic_providers.contains(id)) {
        raw_input
    } else {
        raw_input
            .saturating_sub(cache_read)
            .saturating_sub(cache_write)
    };

    let raw_model = val_str(msg.get("model")).unwrap_or("");
    let stripped_model = match custom_provider {
        Some(cp) => raw_model
            .strip_prefix(&format!("{cp}/"))
            .unwrap_or(raw_model),
        None => raw_model,
    };
    let stopped = msg.get("stop_reason").and_then(Value::as_str).is_some();
    if !replaces(messages.get(identity), stopped, output, cache_write_1h) {
        return;
    }

    let at_ms = parse_timestamp_ms(rec.get("timestamp")).unwrap_or(fallback_at);
    messages.insert(
        identity.to_string(),
        ParsedQoderMsg {
            stopped,
            row: UsageRow {
                key: format!("{edition}:{identity}"),
                source: UsageSource::Log,
                runtime_id: RUNTIME_ID.to_string(),
                kind: UsageKind::CliLog,
                session_id: Some(
                    val_str(rec.get("sessionId"))
                        .unwrap_or(fallback_session)
                        .to_string(),
                ),
                project_path: val_str(rec.get("cwd")).map(str::to_string),
                model: normalize_model(stripped_model),
                at_ms,
                input_tokens: fresh_input,
                output_tokens: output,
                reasoning_tokens: 0,
                cache_read,
                cache_write,
                cache_write_1h,
                turns: 0,
                reported_cost: None,
                usage_unknown: false,
            },
        },
    );
}

impl LogReader for QoderReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        dedupe_paths(
            qoder_edition_roots(home, env, &[])
                .into_iter()
                .map(|r| r.projects_dir)
                .collect(),
        )
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let edition_roots = qoder_edition_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let mut outcome = ReaderScanOutcome::default();
        let mut seen_files: HashSet<PathBuf> = HashSet::new();
        let mut pending: Vec<(PathBuf, &'static str, HashSet<String>, String, Option<FileCursor>, u64, i64)> =
            Vec::new();
        let mut bytes_total = 0u64;

        for er in edition_roots {
            if !er.projects_dir.exists() {
                continue;
            }
            outcome.found_any = true;
            let anthropic_providers = read_anthropic_provider_ids(&er.config_dir);
            let files = if er.projects_dir.is_file() {
                vec![er.projects_dir.clone()]
            } else {
                walk_files_matching(&er.projects_dir, 4, |p| {
                    p.extension().and_then(|e| e.to_str()) == Some("jsonl")
                })
            };
            for file in files {
                let real = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
                if !seen_files.insert(real) {
                    continue;
                }
                outcome.matched_files += 1;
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
                pending.push((
                    file,
                    er.edition,
                    anthropic_providers.clone(),
                    cursor_id,
                    prev,
                    remain,
                    mtime_ns,
                ));
            }
        }

        if !outcome.found_any {
            return Ok(outcome);
        }

        let files_total = pending.len();
        let mut bytes_done = 0u64;
        ctx.report_progress(0, files_total, 0, bytes_total);

        for (idx, (file, edition, anthropic_providers, cursor_id, prev, remain, mtime_ns)) in
            pending.into_iter().enumerate()
        {
            let fallback_session = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("session")
                .to_string();
            let fallback_at = mtime_ns_to_ms(mtime_ns);
            let mut messages: HashMap<String, ParsedQoderMsg> = HashMap::new();
            match read_jsonl_lines_incremental(&file, prev.as_ref(), |line, _| {
                parse_qoder_line(
                    line,
                    edition,
                    &anthropic_providers,
                    &fallback_session,
                    fallback_at,
                    &mut messages,
                );
            }) {
                Ok(res) => {
                    let rows: Vec<UsageRow> = messages.into_values().map(|m| m.row).collect();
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
                    outcome
                        .warnings
                        .push(format!("读取 Qoder 日志 {} 失败: {err}", file.display()));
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
    fn qoder_reader_scans_both_global_and_cn_editions() {
        let dir = TempDir::new().unwrap();
        let p_intl = dir.path().join(".qoder/projects/proj1");
        let p_cn = dir.path().join(".qoder-cn/projects/proj2");
        fs::create_dir_all(&p_intl).unwrap();
        fs::create_dir_all(&p_cn).unwrap();

        fs::write(
            p_intl.join("s1.jsonl"),
            "{\"type\":\"assistant\",\"timestamp\":\"2026-06-15T10:00:00Z\",\"sessionId\":\"s1\",\"cwd\":\"/repo/q1\",\"message\":{\"id\":\"qm1\",\"model\":\"qwen3-coder\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":1000,\"output_tokens\":200,\"cache_read_input_tokens\":600,\"cache_creation_input_tokens\":0}}}\n",
        )
        .unwrap();
        fs::write(
            p_cn.join("s2.jsonl"),
            "{\"type\":\"assistant\",\"timestamp\":\"2026-06-15T10:05:00Z\",\"sessionId\":\"s2\",\"cwd\":\"/repo/q2\",\"message\":{\"id\":\"qm2\",\"model\":\"qwen3-coder\",\"stop_reason\":\"end_turn\",\"usage\":{\"input_tokens\":500,\"output_tokens\":100,\"cache_read_input_tokens\":200,\"cache_creation_input_tokens\":0}}}\n",
        )
        .unwrap();

        let db = crate::db::UsageDb::open_in_memory().unwrap();
        let mut ctx = ScanContext {
            db: &db,
            home: dir.path().to_path_buf(),
            env: HashMap::new(),
            custom_paths: Vec::new(),
            now_ms: 1_781_518_000_000,
            progress_cb: None,
        };

        let r1 = QoderReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.matched_files, 2);
        assert_eq!(r1.committed_rows, 2);
        assert_eq!(QoderReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        // input: (1000-600) + (500-200) = 700, cache_read: 800, output: 300
        assert_eq!(sum.totals.input, 700);
        assert_eq!(sum.totals.cache_read, 800);
        assert_eq!(sum.totals.output, 300);
    }
}

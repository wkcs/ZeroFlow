//! Antigravity 本地会话库与 Transcript 日志增量解析器
//! （`$AGY_APP_DATA_DIR` / `~/.gemini/antigravity/`：`conversations/*.db` 只读 SQLite + `brain/*/.system_generated/logs/transcript*.jsonl` 回退）。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cursor::{
    file_fingerprint, is_unchanged, mtime_ns_to_ms, read_jsonl_lines_incremental,
};
use crate::model::{FileCursor, UsageError, UsageKind, UsageRow, UsageSource};
use crate::pricing::normalize_model;
use crate::readers::{
    decode_file_uri, dedupe_paths, env_non_empty, is_sqlite_busy, parse_timestamp_ms,
    resolve_home_path, sqlite_wal_fingerprint, val_str, val_u64, LogReader, ReaderScanOutcome,
    ScanContext,
};

const RUNTIME_ID: &str = "antigravity";
const BUSY_TIMEOUT_MS: u64 = 1000;
const MAX_WORKSPACE_INHERIT_DEPTH: usize = 16;

pub struct AntigravityReader;

#[derive(Debug, Clone, Default)]
struct ProtoModelUsage {
    model: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    request_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct ProtoStepMeta {
    created_at_ms: Option<i64>,
    completed_at_ms: Option<i64>,
    model_usage: Option<ProtoModelUsage>,
    generator_model: Option<String>,
    step_index: i64,
    gen_metadata_idx: Option<i64>,
    origin_cascade_id: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct ProtoGenMeta {
    model: Option<String>,
    response_model: Option<String>,
    display_name: Option<String>,
    usage: Option<ProtoModelUsage>,
    extra_model_enum: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConvDbState {
    v: u32,
    last_step_idx: i64,
    step_count: i64,
    last_gen_idx: i64,
    gen_count: i64,
    last_resolved_model: Option<String>,
    project: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TranscriptState {
    v: u32,
    next_line_index: i64,
    last_resolved_model: Option<String>,
}

fn agy_product_roots(
    home: &Path,
    env: &HashMap<String, String>,
    custom_paths: &[PathBuf],
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(app_dir) = env_non_empty(env, "AGY_APP_DATA_DIR") {
        roots.push(resolve_home_path(home, app_dir));
    }
    let gemini_dir = env_non_empty(env, "ANTIGRAVITY_GEMINI_DIR")
        .map(|p| resolve_home_path(home, p))
        .unwrap_or_else(|| home.join(".gemini"));
    roots.push(gemini_dir.join("antigravity"));
    for sibling in ["antigravity-ide", "antigravity-cli"] {
        let cand = gemini_dir.join(sibling);
        if cand.is_dir() {
            roots.push(cand);
        }
    }
    for extra in custom_paths {
        let base_lower = extra
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if base_lower == "conversations" || base_lower == "brain" {
            if let Some(parent) = extra.parent() {
                roots.push(parent.to_path_buf());
                continue;
            }
        }
        roots.push(extra.clone());
    }
    dedupe_paths(roots)
}

fn is_uuid_like(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter().enumerate().all(|(i, &ch)| {
            matches!(i, 8 | 13 | 18 | 23) || ch.is_ascii_hexdigit()
        })
}

fn is_placeholder_model(raw: &str) -> bool {
    raw.trim()
        .to_ascii_lowercase()
        .starts_with("model_placeholder_")
}

fn known_model_enum(num: u32) -> Option<String> {
    let static_name = match num {
        246 => Some("gemini-2.5-pro"),
        281 => Some("claude-sonnet-4"),
        282 => Some("claude-sonnet-4-thinking"),
        290 => Some("claude-opus-4"),
        291 => Some("claude-opus-4-thinking"),
        312 => Some("gemini-2.5-flash"),
        313 => Some("gemini-2.5-flash-thinking"),
        330 => Some("gemini-2.5-flash-lite"),
        333 => Some("claude-sonnet-4-5"),
        334 => Some("claude-sonnet-4-5-thinking"),
        340 => Some("claude-haiku-4-5"),
        341 => Some("claude-haiku-4-5-thinking"),
        342 => Some("gpt-oss-120b"),
        _ => None,
    };
    if let Some(name) = static_name {
        return Some(name.to_string());
    }
    if num == 0 {
        return None;
    }
    let key = if num >= 1000 {
        format!("MODEL_PLACEHOLDER_M{}", num - 1000)
    } else {
        format!("MODEL_PLACEHOLDER_M{num}")
    };
    Some(
        static_placeholder_model(&key)
            .map(str::to_string)
            .unwrap_or(key),
    )
}

fn static_placeholder_model(upper: &str) -> Option<&'static str> {
    match upper {
        "MODEL_PLACEHOLDER_M532"
        | "MODEL_PLACEHOLDER_M534"
        | "MODEL_PLACEHOLDER_M535"
        | "MODEL_PLACEHOLDER_M537" => Some("gemini-4-neon"),
        "MODEL_PLACEHOLDER_M525" | "MODEL_PLACEHOLDER_M528" | "MODEL_PLACEHOLDER_M530" => {
            Some("gemini-4-hydrogen")
        }
        "MODEL_PLACEHOLDER_M427" => Some("gemini-4-carbon"),
        "MODEL_PLACEHOLDER_M417"
        | "MODEL_PLACEHOLDER_M418"
        | "MODEL_PLACEHOLDER_M419"
        | "MODEL_PLACEHOLDER_M681" => Some("gemini-4-argon"),
        "MODEL_PLACEHOLDER_M318" | "MODEL_PLACEHOLDER_M320" | "MODEL_PLACEHOLDER_M322" => {
            Some("gemini-3.8-flash")
        }
        "MODEL_PLACEHOLDER_M368"
        | "MODEL_PLACEHOLDER_M400"
        | "MODEL_PLACEHOLDER_M401"
        | "MODEL_PLACEHOLDER_M402"
        | "MODEL_PLACEHOLDER_M406" => Some("claude-opus-5-5"),
        "MODEL_PLACEHOLDER_M403"
        | "MODEL_PLACEHOLDER_M404"
        | "MODEL_PLACEHOLDER_M405"
        | "MODEL_PLACEHOLDER_M407" => Some("claude-sonnet-5-5"),
        "MODEL_PLACEHOLDER_M26" => Some("claude-opus-4-6"),
        "MODEL_PLACEHOLDER_M35" => Some("claude-sonnet-4-6"),
        "MODEL_PLACEHOLDER_M11" | "MODEL_PLACEHOLDER_M12" => Some("claude-opus-4-5"),
        "MODEL_PLACEHOLDER_M36" | "MODEL_PLACEHOLDER_M37" => Some("gemini-3.1-pro"),
        "MODEL_PLACEHOLDER_M50" => Some("gemini-3.1-flash-lite"),
        "MODEL_PLACEHOLDER_M18" | "MODEL_PLACEHOLDER_M47" => Some("gemini-3-flash"),
        "MODEL_GOOGLE_GEMINI_2_5_PRO" => Some("gemini-2.5-pro"),
        "MODEL_GOOGLE_GEMINI_2_5_FLASH" | "MODEL_GOOGLE_GEMINI_2_5_FLASH_THINKING" => {
            Some("gemini-2.5-flash")
        }
        "MODEL_GOOGLE_GEMINI_2_5_FLASH_LITE" => Some("gemini-2.5-flash-lite"),
        "MODEL_OPENAI_GPT_OSS_120B_MEDIUM" => Some("gpt-oss-120b"),
        _ => None,
    }
}

fn clean_model_str(v: Option<&str>) -> Option<&str> {
    let s = v?.trim();
    if s.is_empty()
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "none" | "null" | "undefined" | "unspecified" | "model_unspecified"
        )
    {
        None
    } else {
        Some(s)
    }
}

fn resolve_agy_model(
    response_model: Option<&str>,
    model: Option<&str>,
    extra_enum: Option<&str>,
    display_name: Option<&str>,
    placeholder_map: &HashMap<String, String>,
) -> Option<String> {
    if let Some(rm) = clean_model_str(response_model) {
        if !is_placeholder_model(rm) && !rm.starts_with("MODEL_") {
            return Some(normalize_model(rm));
        }
    }

    for cand in [
        clean_model_str(model),
        clean_model_str(extra_enum),
        clean_model_str(response_model),
    ]
    .into_iter()
    .flatten()
    {
        let upper = cand.to_ascii_uppercase();
        if let Some(resolved) = placeholder_map.get(&upper) {
            if !is_placeholder_model(resolved) {
                return Some(normalize_model(resolved));
            }
        }
        if let Some(resolved) = static_placeholder_model(&upper) {
            return Some(normalize_model(resolved));
        }
        if !is_placeholder_model(cand) && !upper.starts_with("MODEL_") {
            return Some(normalize_model(cand));
        }
    }

    if let Some(disp) = clean_model_str(display_name) {
        let base = disp.split('(').next().unwrap_or(disp).trim();
        if !base.is_empty() {
            let slug: String = base
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '-' })
                .collect();
            let collapsed = slug
                .split('-')
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("-");
            if !collapsed.is_empty() {
                return Some(normalize_model(&collapsed));
            }
        }
    }
    None
}

// --- 极简无依赖 Protobuf Wire 只读解码器 ---

struct WireCursor<'a> {
    buf: &'a [u8],
    off: usize,
    limit: usize,
}

impl<'a> WireCursor<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self {
            buf,
            off: 0,
            limit: buf.len(),
        }
    }

    fn sub(&mut self) -> WireCursor<'a> {
        let len = self.read_varint() as usize;
        let end = self.off.saturating_add(len).min(self.limit);
        let start = self.off;
        self.off = end;
        WireCursor {
            buf: self.buf,
            off: start,
            limit: end,
        }
    }

    fn read_varint(&mut self) -> u64 {
        let mut val = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            if self.off >= self.limit {
                return val;
            }
            let b = self.buf[self.off];
            self.off += 1;
            val |= ((b & 0x7f) as u64) << shift;
            if (b & 0x80) == 0 {
                return val;
            }
            shift += 7;
        }
        while self.off < self.limit && (self.buf[self.off] & 0x80) != 0 {
            self.off += 1;
        }
        val
    }

    fn read_string(&mut self) -> String {
        let sub = self.sub();
        String::from_utf8_lossy(&sub.buf[sub.off..sub.limit]).into_owned()
    }

    fn skip_field(&mut self, wire_type: u32) {
        match wire_type {
            0 => {
                let _ = self.read_varint();
            }
            1 => {
                self.off = self.off.saturating_add(8).min(self.limit);
            }
            2 => {
                let len = self.read_varint() as usize;
                self.off = self.off.saturating_add(len).min(self.limit);
            }
            5 => {
                self.off = self.off.saturating_add(4).min(self.limit);
            }
            _ => {
                self.off = self.limit;
            }
        }
    }

    fn read_timestamp_ms(&mut self) -> Option<i64> {
        let mut sub = self.sub();
        let mut seconds = 0i64;
        let mut nanos = 0i64;
        while sub.off < sub.limit {
            let tag = sub.read_varint() as u32;
            let fn_num = tag >> 3;
            let wt = tag & 7;
            if fn_num == 1 && wt == 0 {
                seconds = sub.read_varint() as i64;
            } else if fn_num == 2 && wt == 0 {
                nanos = sub.read_varint() as i32 as i64;
            } else {
                sub.skip_field(wt);
            }
        }
        if seconds <= 0 {
            None
        } else {
            Some(seconds.saturating_mul(1000).saturating_add(nanos / 1_000_000))
        }
    }
}

fn decode_proto_model_usage(cur: &mut WireCursor<'_>) -> ProtoModelUsage {
    let mut sub = cur.sub();
    let mut out = ProtoModelUsage::default();
    while sub.off < sub.limit {
        let tag = sub.read_varint() as u32;
        let fn_num = tag >> 3;
        let wt = tag & 7;
        match (fn_num, wt) {
            (1, 0) => out.model = known_model_enum(sub.read_varint() as u32),
            (1, 2) => {
                let s = sub.read_string().trim().to_string();
                if !s.is_empty() {
                    out.model = Some(s);
                }
            }
            (2, 0) => out.input_tokens = sub.read_varint(),
            (3, 0) => out.output_tokens = sub.read_varint(),
            (5, 0) => out.cache_read_tokens = sub.read_varint(),
            (7 | 11, 2) => {
                let s = sub.read_string().trim().to_string();
                if !s.is_empty() && out.request_id.is_none() {
                    out.request_id = Some(s);
                }
            }
            _ => sub.skip_field(wt),
        }
    }
    out
}

fn decode_step_metadata(raw: &[u8], fallback_idx: i64) -> Option<ProtoStepMeta> {
    if raw.is_empty() {
        return None;
    }
    // 兼容文本 JSON 格式的 steps.metadata。
    if raw[0] == b'{' {
        if let Ok(val) = serde_json::from_slice::<Value>(raw) {
            if let Some(obj) = val.as_object() {
                let usage_obj = obj
                    .get("model_usage")
                    .or_else(|| obj.get("modelUsage"))
                    .and_then(Value::as_object);
                let usage = usage_obj.map(|u| ProtoModelUsage {
                    model: val_str(u.get("model")).map(str::to_string),
                    input_tokens: val_u64(
                        u.get("input_tokens").or_else(|| u.get("inputTokens")),
                    ),
                    output_tokens: val_u64(
                        u.get("output_tokens").or_else(|| u.get("outputTokens")),
                    ),
                    cache_read_tokens: val_u64(
                        u.get("cache_read_tokens").or_else(|| u.get("cacheReadTokens")),
                    ),
                    request_id: val_str(u.get("request_id")).map(str::to_string),
                });
                return Some(ProtoStepMeta {
                    created_at_ms: parse_timestamp_ms(obj.get("created_at")),
                    completed_at_ms: parse_timestamp_ms(obj.get("completed_at")),
                    model_usage: usage,
                    generator_model: val_str(obj.get("generator_model")).map(str::to_string),
                    step_index: obj
                        .get("step_index")
                        .and_then(Value::as_i64)
                        .unwrap_or(fallback_idx),
                    gen_metadata_idx: obj.get("gen_metadata_idx").and_then(Value::as_i64),
                    origin_cascade_id: val_str(obj.get("origin_cascade_id"))
                        .map(|s| s.to_ascii_lowercase()),
                });
            }
        }
    }

    let mut cur = WireCursor::new(raw);
    let mut out = ProtoStepMeta {
        step_index: fallback_idx,
        ..Default::default()
    };
    while cur.off < cur.limit {
        let tag = cur.read_varint() as u32;
        let fn_num = tag >> 3;
        let wt = tag & 7;
        if fn_num == 0 {
            break;
        }
        match (fn_num, wt) {
            (1, 2) => out.created_at_ms = cur.read_timestamp_ms(),
            (6..=8, 2) => {
                if let Some(t) = cur.read_timestamp_ms() {
                    out.completed_at_ms = Some(t);
                }
            }
            (9, 2) => out.model_usage = Some(decode_proto_model_usage(&mut cur)),
            (11, 0) => out.generator_model = known_model_enum(cur.read_varint() as u32),
            (20, 2) => {
                let mut sub = cur.sub();
                while sub.off < sub.limit {
                    let stag = sub.read_varint() as u32;
                    let sfn = stag >> 3;
                    let swt = stag & 7;
                    match (sfn, swt) {
                        (2, 0) => out.step_index = sub.read_varint() as i64,
                        (3, 0) => out.gen_metadata_idx = Some(sub.read_varint() as i64),
                        (4, 2) => {
                            let cid = sub.read_string().trim().to_ascii_lowercase();
                            if !cid.is_empty() {
                                out.origin_cascade_id = Some(cid);
                            }
                        }
                        _ => sub.skip_field(swt),
                    }
                }
            }
            _ => cur.skip_field(wt),
        }
    }
    Some(out)
}

fn decode_gen_metadata(raw: &[u8]) -> Option<ProtoGenMeta> {
    if raw.is_empty() {
        return None;
    }
    let mut cur = WireCursor::new(raw);
    while cur.off < cur.limit {
        let tag = cur.read_varint() as u32;
        let fn_num = tag >> 3;
        let wt = tag & 7;
        if fn_num == 0 {
            break;
        }
        if fn_num == 1 && wt == 2 {
            let mut sub = cur.sub();
            let mut meta = ProtoGenMeta::default();
            while sub.off < sub.limit {
                let ctag = sub.read_varint() as u32;
                let cfn = ctag >> 3;
                let cwt = ctag & 7;
                if cfn == 0 {
                    break;
                }
                match (cfn, cwt) {
                    (3, 0) => meta.model = known_model_enum(sub.read_varint() as u32),
                    (4, 2) => meta.usage = Some(decode_proto_model_usage(&mut sub)),
                    (19, 2) => {
                        let s = sub.read_string().trim().to_string();
                        if !s.is_empty() {
                            meta.response_model = Some(s);
                        }
                    }
                    (20, 2) => {
                        let mut kv = sub.sub();
                        let mut k = String::new();
                        let mut v = String::new();
                        while kv.off < kv.limit {
                            let ktag = kv.read_varint() as u32;
                            match (ktag >> 3, ktag & 7) {
                                (1, 2) => k = kv.read_string(),
                                (2, 2) => v = kv.read_string(),
                                (_, w) => kv.skip_field(w),
                            }
                        }
                        if k == "model_enum" && !v.is_empty() {
                            meta.extra_model_enum = Some(v);
                        }
                    }
                    (21, 2) => {
                        let s = sub.read_string().trim().to_string();
                        if !s.is_empty() {
                            meta.display_name = Some(s);
                        }
                    }
                    _ => sub.skip_field(cwt),
                }
            }
            return Some(meta);
        }
        cur.skip_field(wt);
    }
    None
}

fn step_matches_gen(step: &ProtoStepMeta, gen: &ProtoGenMeta) -> bool {
    let (Some(su), Some(gu)) = (&step.model_usage, &gen.usage) else {
        return false;
    };
    if let (Some(sr), Some(gr)) = (&su.request_id, &gu.request_id) {
        return sr == gr;
    }
    let has_tokens = su.input_tokens > 0 || su.output_tokens > 0 || su.cache_read_tokens > 0;
    has_tokens
        && su.input_tokens == gu.input_tokens
        && su.output_tokens == gu.output_tokens
        && su.cache_read_tokens == gu.cache_read_tokens
}

fn parse_workspace_uris(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        if let Some(arr) = val.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    if let Some(p) = decode_file_uri(s) {
                        return Some(p);
                    }
                }
            }
            return None;
        }
        if let Some(s) = val.as_str() {
            return decode_file_uri(s);
        }
    }
    decode_file_uri(trimmed)
}

fn read_workspace_map(roots: &[PathBuf]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for root in roots {
        let db_file = root.join("conversation_summaries.db");
        if !db_file.is_file() {
            continue;
        }
        let Ok(conn) = Connection::open_with_flags(
            &db_file,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        ) else {
            continue;
        };
        let _ = conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS));

        let mut parents: HashMap<String, String> = HashMap::new();
        let query_with_parent = conn.prepare(
            "SELECT conversation_id, workspace_uris, parent_conversation_id FROM conversation_summaries",
        );
        if let Ok(mut stmt) = query_with_parent {
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(r)) = rows.next() {
                    let cid = r
                        .get::<_, String>(0)
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    if cid.is_empty() {
                        continue;
                    }
                    if let Ok(Some(uris)) = r.get::<_, Option<String>>(1) {
                        if let Some(proj) = parse_workspace_uris(&uris) {
                            map.entry(cid.clone()).or_insert(proj);
                        }
                    }
                    if let Ok(Some(pid)) = r.get::<_, Option<String>>(2) {
                        let pnorm = pid.trim().to_ascii_lowercase();
                        if !pnorm.is_empty() && pnorm != cid {
                            parents.entry(cid).or_insert(pnorm);
                        }
                    }
                }
            }
        } else if let Ok(mut stmt) = conn.prepare(
            "SELECT conversation_id, workspace_uris FROM conversation_summaries WHERE workspace_uris IS NOT NULL AND workspace_uris != ''",
        ) {
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(r)) = rows.next() {
                    let cid = r
                        .get::<_, String>(0)
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    if let Ok(Some(uris)) = r.get::<_, Option<String>>(1) {
                        if let Some(proj) = parse_workspace_uris(&uris) {
                            map.entry(cid).or_insert(proj);
                        }
                    }
                }
            }
        }

        if let Ok(mut stmt) =
            conn.prepare("SELECT conversation_id, parent_id FROM conversation_parents")
        {
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(r)) = rows.next() {
                    let cid = r
                        .get::<_, String>(0)
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    let pid = r
                        .get::<_, String>(1)
                        .unwrap_or_default()
                        .trim()
                        .to_ascii_lowercase();
                    if !cid.is_empty() && !pid.is_empty() && cid != pid {
                        parents.entry(cid).or_insert(pid);
                    }
                }
            }
        }

        // 子代理沿父链向上继承工作区路径（防环保护）。
        for cid in parents.keys() {
            if map.contains_key(cid) {
                continue;
            }
            let mut visited = HashSet::new();
            visited.insert(cid.clone());
            let mut cur = parents.get(cid);
            for _ in 0..MAX_WORKSPACE_INHERIT_DEPTH {
                let Some(p) = cur else { break };
                if let Some(proj) = map.get(p).cloned() {
                    map.insert(cid.clone(), proj);
                    break;
                }
                if !visited.insert(p.clone()) {
                    break;
                }
                cur = parents.get(p);
            }
        }
    }
    map
}

fn read_conversation_db(
    db_file: &Path,
    session_id: &str,
    project: Option<&str>,
    fallback_at: i64,
    prev_state: Option<&ConvDbState>,
) -> Result<(Vec<UsageRow>, ConvDbState, bool), rusqlite::Error> {
    let norm_cid = session_id.to_ascii_lowercase();
    let conn = Connection::open_with_flags(
        db_file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))?;

    let (step_count, step_max_idx): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(MAX(idx), -1) FROM steps WHERE metadata IS NOT NULL",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;

    let (has_gen_table, gen_count, gen_max_idx) = match conn.query_row(
        "SELECT COUNT(*), COALESCE(MAX(idx), -1) FROM gen_metadata",
        [],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
    ) {
        Ok((c, m)) => (true, c, m),
        Err(_) => (false, 0, -1),
    };

    // 若计数与最大 idx 与上次游标完全一致且项目归属未变，零解码直接返回。
    if let Some(ps) = prev_state {
        if ps.v == 1
            && ps.project.as_deref() == project
            && ps.step_count == step_count
            && ps.last_step_idx == step_max_idx
            && ps.gen_count == gen_count
            && ps.last_gen_idx == gen_max_idx
        {
            return Ok((Vec::new(), ps.clone(), step_count > 0));
        }
    }

    let mut gen_map: HashMap<i64, ProtoGenMeta> = HashMap::new();
    let mut placeholder_map: HashMap<String, String> = HashMap::new();
    if has_gen_table {
        if let Ok(mut stmt) = conn.prepare("SELECT idx, data FROM gen_metadata ORDER BY idx ASC") {
            if let Ok(mut rows) = stmt.query([]) {
                while let Ok(Some(r)) = rows.next() {
                    let idx: i64 = r.get(0).unwrap_or(-1);
                    let blob: Vec<u8> = r.get(1).unwrap_or_default();
                    if let Some(gm) = decode_gen_metadata(&blob) {
                        if let Some(resolved) = resolve_agy_model(
                            gm.response_model.as_deref(),
                            gm.usage
                                .as_ref()
                                .and_then(|u| u.model.as_deref())
                                .or(gm.model.as_deref()),
                            gm.extra_model_enum.as_deref(),
                            gm.display_name.as_deref(),
                            &placeholder_map,
                        ) {
                            for raw in [
                                gm.extra_model_enum.as_deref(),
                                gm.model.as_deref(),
                                gm.usage.as_ref().and_then(|u| u.model.as_deref()),
                            ]
                            .into_iter()
                            .flatten()
                            {
                                if is_placeholder_model(raw) {
                                    placeholder_map
                                        .insert(raw.trim().to_ascii_uppercase(), resolved.clone());
                                }
                            }
                        }
                        gen_map.insert(idx, gm);
                    }
                }
            }
        }
    }

    // 读取增量或全量 steps。
    let incremental = prev_state.is_some_and(|ps| {
        ps.v == 1
            && ps.project.as_deref() == project
            && step_count >= ps.step_count
            && step_max_idx >= ps.last_step_idx
    });
    let min_step_idx = if incremental {
        prev_state.map(|p| p.last_step_idx).unwrap_or(-1)
    } else {
        -1
    };

    let mut stmt = conn.prepare(
        "SELECT idx, metadata FROM steps WHERE idx > ?1 AND metadata IS NOT NULL ORDER BY idx ASC",
    )?;
    let mut rows_iter = stmt.query([min_step_idx])?;
    let mut steps: Vec<(ProtoStepMeta, Option<String>)> = Vec::new();
    while let Some(r) = rows_iter.next()? {
        let idx: i64 = r.get(0)?;
        let blob: Vec<u8> = r.get(1).unwrap_or_default();
        let Some(meta) = decode_step_metadata(&blob, idx) else {
            continue;
        };
        if let Some(ref origin) = meta.origin_cascade_id {
            if origin != &norm_cid {
                continue;
            }
        }
        let Some(ref usage) = meta.model_usage else {
            continue;
        };
        if usage.input_tokens == 0 && usage.output_tokens == 0 && usage.cache_read_tokens == 0 {
            continue;
        }
        let gen_candidate = gen_map
            .get(&meta.gen_metadata_idx.unwrap_or(0))
            .filter(|g| step_matches_gen(&meta, g));
        let resolved_model = resolve_agy_model(
            gen_candidate.and_then(|g| g.response_model.as_deref()),
            usage
                .model
                .as_deref()
                .or(meta.generator_model.as_deref())
                .or_else(|| gen_candidate.and_then(|g| g.model.as_deref())),
            gen_candidate.and_then(|g| g.extra_model_enum.as_deref()),
            gen_candidate.and_then(|g| g.display_name.as_deref()),
            &placeholder_map,
        );
        steps.push((meta, resolved_model));
    }

    // 对缺失模型的步骤向左/向右继承邻近已解析模型。
    let mut last_resolved = prev_state
        .filter(|_| incremental)
        .and_then(|p| p.last_resolved_model.clone());
    for i in 0..steps.len() {
        if let Some(ref m) = steps[i].1 {
            last_resolved = Some(m.clone());
            continue;
        }
        if let Some(ref prev_m) = last_resolved {
            steps[i].1 = Some(prev_m.clone());
            continue;
        }
        if let Some(next_m) = steps[i + 1..].iter().find_map(|(_, m)| m.clone()) {
            steps[i].1 = Some(next_m.clone());
            last_resolved = Some(next_m);
        }
    }

    let mut out_rows = Vec::with_capacity(steps.len());
    for (meta, model_opt) in steps {
        let Some(usage) = meta.model_usage else {
            continue;
        };
        let at_ms = meta
            .completed_at_ms
            .or(meta.created_at_ms)
            .unwrap_or(fallback_at);
        out_rows.push(UsageRow {
            key: format!("antigravity:{norm_cid}:{}", meta.step_index),
            source: UsageSource::Log,
            runtime_id: RUNTIME_ID.to_string(),
            kind: UsageKind::CliLog,
            session_id: Some(norm_cid.clone()),
            project_path: project.map(str::to_string),
            model: model_opt.unwrap_or_default(),
            at_ms,
            input_tokens: usage.input_tokens,
            // Antigravity 的 output_tokens 已含思考 token，reasoning_tokens 置 0 防双计。
            output_tokens: usage.output_tokens,
            reasoning_tokens: 0,
            cache_read: usage.cache_read_tokens,
            cache_write: 0,
            cache_write_1h: 0,
            turns: 0,
            reported_cost: None,
            usage_unknown: false,
        });
    }

    let next_state = ConvDbState {
        v: 1,
        last_step_idx: step_max_idx,
        step_count,
        last_gen_idx: gen_max_idx,
        gen_count,
        last_resolved_model: last_resolved,
        project: project.map(str::to_string),
    };
    Ok((out_rows, next_state, step_count > 0))
}

fn read_transcript_jsonl(
    file: &Path,
    session_id: &str,
    project: Option<&str>,
    prev: Option<&FileCursor>,
    now_ms: i64,
) -> Result<(Vec<UsageRow>, FileCursor), UsageError> {
    let norm_cid = session_id.to_ascii_lowercase();
    let prev_state: Option<TranscriptState> = prev
        .and_then(|c| c.state_json.as_deref())
        .and_then(|s| serde_json::from_str::<TranscriptState>(s).ok())
        .filter(|s| s.v == 1);

    let mut lines_buf = Vec::new();
    let res = read_jsonl_lines_incremental(file, prev, |line, _| {
        if line.contains("_tokens\"") {
            lines_buf.push(line.to_string());
        }
    })?;

    let mut line_index = if res.resumed {
        prev_state.as_ref().map(|s| s.next_line_index).unwrap_or(0)
    } else {
        0
    };
    let mut last_model = if res.resumed {
        prev_state.and_then(|s| s.last_resolved_model)
    } else {
        None
    };
    let fallback_at = mtime_ns_to_ms(res.mtime_ns);
    let empty_placeholders = HashMap::new();
    let mut rows = Vec::new();

    for line in &lines_buf {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(rec) = val.as_object() else {
            continue;
        };
        if let Some(origin) = val_str(rec.get("origin_cascade_id")) {
            if !origin.eq_ignore_ascii_case(&norm_cid) {
                continue;
            }
        }
        let input = val_u64(rec.get("input_tokens"));
        let output = val_u64(rec.get("output_tokens"));
        let cache_read = val_u64(rec.get("cache_read_tokens"));
        let cache_write = val_u64(rec.get("cache_write_tokens"))
            .max(val_u64(rec.get("cache_creation_tokens")));
        if input + output + cache_read + cache_write == 0 {
            continue;
        }
        let step_index = match rec.get("step_index").and_then(Value::as_i64) {
            Some(idx) => {
                line_index = line_index.max(idx + 1);
                idx
            }
            None => {
                let idx = line_index;
                line_index += 1;
                idx
            }
        };
        let model = resolve_agy_model(
            val_str(rec.get("response_model")),
            val_str(rec.get("model")),
            None,
            val_str(rec.get("model_display_name")),
            &empty_placeholders,
        )
        .or_else(|| last_model.clone())
        .unwrap_or_default();
        if !model.is_empty() {
            last_model = Some(model.clone());
        }
        let at_ms = parse_timestamp_ms(rec.get("created_at")).unwrap_or(fallback_at);
        rows.push(UsageRow {
            key: format!("antigravity:{norm_cid}:{step_index}"),
            source: UsageSource::Log,
            runtime_id: RUNTIME_ID.to_string(),
            kind: UsageKind::CliLog,
            session_id: Some(norm_cid.clone()),
            project_path: project.map(str::to_string),
            model,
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
        });
    }

    let state = TranscriptState {
        v: 1,
        next_line_index: line_index,
        last_resolved_model: last_model,
    };
    let cursor = FileCursor {
        cursor_id: file.to_string_lossy().to_string(),
        runtime_id: RUNTIME_ID.to_string(),
        size_bytes: res.size_bytes,
        mtime_ns: res.mtime_ns,
        offset_bytes: res.offset_bytes,
        tail_hash: res.tail_hash,
        state_json: serde_json::to_string(&state).ok(),
        seen_at_ms: now_ms,
    };
    Ok((rows, cursor))
}

impl LogReader for AntigravityReader {
    fn runtime_id(&self) -> &'static str {
        RUNTIME_ID
    }

    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf> {
        agy_product_roots(home, env, &[])
    }

    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError> {
        let roots = agy_product_roots(&ctx.home, &ctx.env, &ctx.custom_paths);
        let mut outcome = ReaderScanOutcome::default();
        let existing_roots: Vec<PathBuf> = roots.into_iter().filter(|r| r.exists()).collect();
        if existing_roots.is_empty() {
            return Ok(outcome);
        }
        outcome.found_any = true;
        let workspace_map = read_workspace_map(&existing_roots);

        let mut db_covered_sessions: HashSet<String> = HashSet::new();
        let mut db_files: Vec<(PathBuf, String)> = Vec::new();
        let mut transcripts: Vec<(PathBuf, String)> = Vec::new();

        for root in &existing_roots {
            let conv_dir = root.join("conversations");
            if let Ok(entries) = fs::read_dir(&conv_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if let Some(stem) = name.strip_suffix(".db") {
                        if is_uuid_like(stem) {
                            let sid = stem.to_ascii_lowercase();
                            db_files.push((path, sid));
                        }
                    }
                }
            }

            let brain_dir = root.join("brain");
            if let Ok(entries) = fs::read_dir(&brain_dir) {
                for entry in entries.flatten() {
                    let sess_dir = entry.path();
                    if !sess_dir.is_dir() {
                        continue;
                    }
                    let Some(sess_name) = sess_dir.file_name().and_then(|n| n.to_str()) else {
                        continue;
                    };
                    if !is_uuid_like(sess_name) {
                        continue;
                    }
                    let logs_dir = sess_dir.join(".system_generated").join("logs");
                    if let Ok(log_entries) = fs::read_dir(&logs_dir) {
                        for le in log_entries.flatten() {
                            let lp = le.path();
                            let Some(lname) = lp.file_name().and_then(|n| n.to_str()) else {
                                continue;
                            };
                            if lp.is_file()
                                && lname.starts_with("transcript")
                                && lname.ends_with(".jsonl")
                            {
                                transcripts.push((lp, sess_name.to_ascii_lowercase()));
                            }
                        }
                    }
                }
            }
        }

        outcome.matched_files = db_files.len() + transcripts.len();
        let total_files = outcome.matched_files;
        let mut files_done = 0usize;
        ctx.report_progress(0, total_files, 0, 0);

        // 第一阶段：优先读取 conversations/*.db 只读会话数据库。
        for (db_file, sid) in db_files {
            files_done += 1;
            let Ok(Some((size, mtime_ns, _))) = sqlite_wal_fingerprint(&db_file) else {
                continue;
            };
            let cursor_id = format!("antigravity:{}", db_file.to_string_lossy());
            let prev = ctx
                .cursor(&cursor_id)?
                .filter(|c| c.runtime_id == RUNTIME_ID);
            let prev_state: Option<ConvDbState> = prev
                .as_ref()
                .and_then(|c| c.state_json.as_deref())
                .and_then(|s| serde_json::from_str::<ConvDbState>(s).ok());
            if is_unchanged(prev.as_ref(), size, mtime_ns) {
                if prev_state.as_ref().is_some_and(|s| s.step_count > 0) {
                    db_covered_sessions.insert(sid);
                }
                ctx.report_progress(files_done, total_files, 0, 0);
                continue;
            }
            let project = workspace_map.get(&sid).map(String::as_str);
            let fallback_at = mtime_ns_to_ms(mtime_ns);
            match read_conversation_db(&db_file, &sid, project, fallback_at, prev_state.as_ref()) {
                Ok((rows, next_state, has_steps)) => {
                    if has_steps {
                        db_covered_sessions.insert(sid);
                    }
                    let new_cursor = FileCursor {
                        cursor_id,
                        runtime_id: RUNTIME_ID.to_string(),
                        size_bytes: size,
                        mtime_ns,
                        offset_bytes: 0,
                        tail_hash: None,
                        state_json: serde_json::to_string(&next_state).ok(),
                        seen_at_ms: ctx.now_ms,
                    };
                    outcome.committed_rows += ctx.commit(&rows, Some(&new_cursor))?;
                }
                Err(err) if is_sqlite_busy(&err) => {
                    outcome.warnings.push(format!(
                        "Antigravity 会话库 {} 正忙，将在下轮重试",
                        db_file.display()
                    ));
                }
                Err(err) => {
                    outcome.warnings.push(format!(
                        "读取 Antigravity 会话库 {} 失败，尝试回退 transcript: {err}",
                        db_file.display()
                    ));
                }
            }
            ctx.report_progress(files_done, total_files, 0, 0);
        }

        // 第二阶段：对未由 `.db` 覆盖的会话，回退增量扫描 `transcript*.jsonl`。
        for (tr_file, sid) in transcripts {
            files_done += 1;
            if db_covered_sessions.contains(&sid) {
                ctx.report_progress(files_done, total_files, 0, 0);
                continue;
            }
            let Ok((size, mtime_ns)) = file_fingerprint(&tr_file) else {
                continue;
            };
            let cursor_id = tr_file.to_string_lossy().to_string();
            let prev = ctx
                .cursor(&cursor_id)?
                .filter(|c| c.runtime_id == RUNTIME_ID);
            if is_unchanged(prev.as_ref(), size, mtime_ns) {
                ctx.report_progress(files_done, total_files, 0, 0);
                continue;
            }
            let project = workspace_map.get(&sid).map(String::as_str);
            match read_transcript_jsonl(&tr_file, &sid, project, prev.as_ref(), ctx.now_ms) {
                Ok((rows, cursor)) => {
                    outcome.committed_rows += ctx.commit(&rows, Some(&cursor))?;
                }
                Err(err) => {
                    outcome.warnings.push(format!(
                        "读取 Antigravity transcript {} 失败: {err}",
                        tr_file.display()
                    ));
                }
            }
            ctx.report_progress(files_done, total_files, 0, 0);
        }

        Ok(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn encode_ld(field: u32, payload: &[u8], out: &mut Vec<u8>) {
        encode_varint(((field as u64) << 3) | 2, out);
        encode_varint(payload.len() as u64, out);
        out.extend_from_slice(payload);
    }

    fn encode_u64_field(field: u32, val: u64, out: &mut Vec<u8>) {
        encode_varint((field as u64) << 3, out);
        encode_varint(val, out);
    }

    #[test]
    fn antigravity_reader_reads_protobuf_db_and_transcript_fallback() {
        let dir = TempDir::new().unwrap();
        let agy_root = dir.path().join(".gemini/antigravity");
        let conv_dir = agy_root.join("conversations");
        fs::create_dir_all(&conv_dir).unwrap();

        let cid_db = "11111111-1111-1111-1111-111111111111";
        let cid_tr = "22222222-2222-2222-2222-222222222222";

        // 1. conversation_summaries.db 提供工作区路径映射。
        {
            let conn = Connection::open(agy_root.join("conversation_summaries.db")).unwrap();
            conn.execute_batch(
                "CREATE TABLE conversation_summaries (conversation_id TEXT, workspace_uris TEXT, parent_conversation_id TEXT);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_summaries VALUES (?1, ?2, NULL)",
                rusqlite::params![cid_db, "[\"file:///repo/agy-db\"]"],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO conversation_summaries VALUES (?1, ?2, NULL)",
                rusqlite::params![cid_tr, "[\"file:///repo/agy-tr\"]"],
            )
            .unwrap();
        }

        // 2. conversations/<cid_db>.db 使用真实 Protobuf wire 编码写入 steps 与 gen_metadata。
        {
            let conn = Connection::open(conv_dir.join(format!("{cid_db}.db"))).unwrap();
            conn.execute_batch(
                "CREATE TABLE steps (idx INTEGER PRIMARY KEY, step_type INTEGER, metadata BLOB);
                 CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);",
            )
            .unwrap();

            // ModelUsage: model="gemini-4-neon", input=800, output=200, cache_read=1500
            let mut usage_pb = Vec::new();
            encode_ld(1, b"gemini-4-neon", &mut usage_pb);
            encode_u64_field(2, 800, &mut usage_pb);
            encode_u64_field(3, 200, &mut usage_pb);
            encode_u64_field(5, 1500, &mut usage_pb);

            // Timestamp: 1781517600s
            let mut ts_pb = Vec::new();
            encode_u64_field(1, 1_781_517_600, &mut ts_pb);

            // StepMetadata: field 1 = created_at, field 9 = model_usage
            let mut step_pb = Vec::new();
            encode_ld(1, &ts_pb, &mut step_pb);
            encode_ld(9, &usage_pb, &mut step_pb);

            conn.execute(
                "INSERT INTO steps VALUES (0, 1, ?1)",
                rusqlite::params![step_pb],
            )
            .unwrap();
        }

        // 3. brain/<cid_tr>/.system_generated/logs/transcript.jsonl 作为无 .db 会话的回退源。
        let tr_dir = agy_root
            .join("brain")
            .join(cid_tr)
            .join(".system_generated/logs");
        fs::create_dir_all(&tr_dir).unwrap();
        fs::write(
            tr_dir.join("transcript.jsonl"),
            "{\"step_index\":0,\"model\":\"claude-sonnet-4-5\",\"created_at\":\"2026-06-15T10:05:00Z\",\"input_tokens\":300,\"output_tokens\":90,\"cache_read_tokens\":400}\n",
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

        let r1 = AntigravityReader.scan(&mut ctx).unwrap();
        assert!(r1.found_any);
        assert_eq!(r1.committed_rows, 2);
        // 再次扫描未变更应跳过。
        assert_eq!(AntigravityReader.scan(&mut ctx).unwrap().committed_rows, 0);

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
        assert_eq!(sum.totals.input, 1100);
        assert_eq!(sum.totals.output, 290);
        assert_eq!(sum.totals.cache_read, 1900);
    }
}

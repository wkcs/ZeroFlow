//! 本机 11 类外部 CLI 工具只读增量日志解析器注册表与公共辅助工具。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::DateTime;
use serde_json::Value;

use crate::cursor::file_fingerprint;
use crate::db::UsageDb;
use crate::model::{FileCursor, UsageError, UsageRow};

pub mod antigravity;
pub mod claude;
pub mod codebuddy;
pub mod codex;
pub mod copilot;
pub mod dsh;
pub mod gemini;
pub mod grok;
pub mod opencode;
pub mod pi;
pub mod qoder;

/// 单个解析器执行一次增量扫描后的汇总结果。
#[derive(Debug, Clone, Default)]
pub struct ReaderScanOutcome {
    /// 是否探测到至少一个存在的默认或自定义日志目录/文件。
    pub found_any: bool,
    /// 本次发现的候选日志文件或数据库总数。
    pub matched_files: usize,
    /// 本次实际新增或更新入库的 `UsageRow` 数量。
    pub committed_rows: usize,
    /// 非致命告警信息（单文件损坏/超时跳过等）。
    pub warnings: Vec<String>,
}

/// 传给解析器的扫描上下文，屏蔽底层事务与进度上报细节。
pub struct ScanContext<'a> {
    pub db: &'a UsageDb,
    pub home: PathBuf,
    pub env: HashMap<String, String>,
    pub custom_paths: Vec<PathBuf>,
    pub now_ms: i64,
    pub progress_cb: Option<&'a dyn Fn(usize, usize, u64, u64)>,
}

impl<'a> ScanContext<'a> {
    /// 读取环境变量（去首尾空白，空串视为未设置）。
    pub fn env_var(&self, name: &str) -> Option<String> {
        self.env
            .get(name)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    /// 读取指定游标 ID 的上次扫描进度。
    pub fn cursor(&self, cursor_id: &str) -> Result<Option<FileCursor>, UsageError> {
        self.db.get_cursor(cursor_id)
    }

    /// 在单事务内提交一批解析出的行与可选新游标。
    pub fn commit(
        &self,
        rows: &[UsageRow],
        cursor: Option<&FileCursor>,
    ) -> Result<usize, UsageError> {
        self.db.commit_batch(rows, cursor)
    }

    /// 向调用方上报扫描进度。
    pub fn report_progress(
        &self,
        files_done: usize,
        files_total: usize,
        bytes_done: u64,
        bytes_total: u64,
    ) {
        if let Some(cb) = self.progress_cb {
            cb(files_done, files_total, bytes_done, bytes_total);
        }
    }
}

/// 外部 CLI 日志解析器统一抽象。
pub trait LogReader: Send + Sync {
    /// 对应的规范运行时 ID（如 `claude-code`、`codex`、`antigravity`）。
    fn runtime_id(&self) -> &'static str;

    /// 返回该运行时默认扫描的日志目录或文件路径（遵循对应环境变量）。
    fn default_locations(&self, home: &Path, env: &HashMap<String, String>) -> Vec<PathBuf>;

    /// 执行一次只读增量扫描并通过 `ctx.commit` 落库。
    fn scan(&self, ctx: &mut ScanContext<'_>) -> Result<ReaderScanOutcome, UsageError>;
}

/// 返回内置的全部 11 个本机 CLI 日志解析器实例。
pub fn all_readers() -> Vec<Box<dyn LogReader>> {
    vec![
        Box::new(claude::ClaudeReader),
        Box::new(codex::CodexReader),
        Box::new(opencode::OpenCodeReader),
        Box::new(pi::PiReader),
        Box::new(antigravity::AntigravityReader),
        Box::new(codebuddy::CodeBuddyReader),
        Box::new(grok::GrokReader),
        Box::new(dsh::DshReader),
        Box::new(qoder::QoderReader),
        Box::new(gemini::GeminiReader),
        Box::new(copilot::CopilotReader),
    ]
}

/// 从环境映射读取去空白后的非空值。
pub fn env_non_empty<'a>(env: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key).map(|s| s.trim()).filter(|s| !s.is_empty())
}

/// 基于用户 `home` 解析绝对路径、相对路径或 `~/` 前缀路径。
pub fn resolve_home_path(home: &Path, raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        return home.join(rest);
    }
    let p = PathBuf::from(trimmed);
    if p.is_absolute() {
        p
    } else {
        home.join(p)
    }
}

/// 路径去重（优先按 canonical 路径去重，不存在时按原路径规范化去重）。
pub fn dedupe_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in paths {
        let key_path = fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
        let mut key = key_path.to_string_lossy().replace('\\', "/");
        if cfg!(any(target_os = "windows", target_os = "macos")) {
            key = key.to_ascii_lowercase();
        }
        if seen.insert(key) {
            out.push(p);
        }
    }
    out
}

/// 安全有界遍历目录树，自动防范符号链接循环，收集满足谓词的普通文件。
pub fn walk_files_matching<F>(root: &Path, max_depth: usize, pred: F) -> Vec<PathBuf>
where
    F: Fn(&Path) -> bool,
{
    let mut out = Vec::new();
    let mut visited_dirs = HashSet::new();
    if let Ok(real) = fs::canonicalize(root) {
        visited_dirs.insert(real);
    }
    walk_recursive(root, 0, max_depth, &pred, &mut visited_dirs, &mut out);
    out.sort();
    out
}

fn walk_recursive<F>(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    pred: &F,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) where
    F: Fn(&Path) -> bool,
{
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.is_file() {
            if pred(&path) {
                out.push(path);
            }
        } else if meta.is_dir() && depth < max_depth {
            let real = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if visited_dirs.insert(real) {
                walk_recursive(&path, depth + 1, max_depth, pred, visited_dirs, out);
            }
        }
    }
}

/// 从 JSON 值安全提取非负整数（忽略负数与非有限浮点）。
pub fn val_u64(val: Option<&Value>) -> u64 {
    let Some(v) = val else {
        return 0;
    };
    if let Some(u) = v.as_u64() {
        return u;
    }
    if let Some(i) = v.as_i64() {
        return i.max(0) as u64;
    }
    if let Some(f) = v.as_f64() {
        if f.is_finite() && f > 0.0 {
            return f.trunc() as u64;
        }
    }
    if let Some(s) = v.as_str() {
        if let Ok(u) = s.trim().parse::<u64>() {
            return u;
        }
    }
    0
}

/// 从 JSON 值提取非空且去首尾空白的字符串引用。
pub fn val_str(val: Option<&Value>) -> Option<&str> {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 从 JSON 值解析 UTC 毫秒时间戳，兼容 RFC3339/ISO8601、秒级/毫秒级数字及纯数字字符串。
pub fn parse_timestamp_ms(val: Option<&Value>) -> Option<i64> {
    let v = val?;
    if let Some(i) = v.as_i64() {
        return normalize_epoch_num(i as f64);
    }
    if let Some(u) = v.as_u64() {
        return normalize_epoch_num(u as f64);
    }
    if let Some(f) = v.as_f64() {
        return normalize_epoch_num(f);
    }
    if let Some(s) = v.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
            return Some(dt.timestamp_millis());
        }
        if let Ok(num) = trimmed.parse::<f64>() {
            return normalize_epoch_num(num);
        }
    }
    None
}

fn normalize_epoch_num(num: f64) -> Option<i64> {
    if !num.is_finite() || num <= 0.0 {
        return None;
    }
    if num < 1e12 {
        Some((num * 1000.0).trunc() as i64)
    } else if num > 1e15 {
        // 纳秒/微秒兜底归一化为毫秒。
        if num > 1e17 {
            Some((num / 1e6).trunc() as i64)
        } else {
            Some((num / 1e3).trunc() as i64)
        }
    } else {
        Some(num.trunc() as i64)
    }
}

/// 解码 `file://` URI 为本地文件系统路径（支持百分号编码与 Windows 盘符路径）。
pub fn decode_file_uri(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = trimmed
        .strip_prefix("file://")
        .or_else(|| trimmed.strip_prefix("FILE://"));
    let Some(after_scheme) = rest else {
        return Some(trimmed.to_string());
    };
    let path_part = if let Some(p) = after_scheme.strip_prefix("localhost") {
        p
    } else {
        after_scheme
    };
    let decoded = percent_decode(path_part);
    if decoded.is_empty() {
        return None;
    }
    // 兼容 Windows `/C:/...` 形式。
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        return Some(decoded[1..].to_string());
    }
    Some(decoded)
}

/// 简易 URL 百分号解码（用于解析工作区路径 URI 与编码后的目录名）。
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// 计算 SQLite 文件及其同级 `-wal` 文件的综合指纹 `(size, mtime_ns, total_bytes)`，
/// 确保仅追加写入 WAL 尚未 checkpoint 的外部 SQLite 数据库也能触发增量重扫。
pub fn sqlite_wal_fingerprint(db_path: &Path) -> Result<Option<(u64, i64, u64)>, UsageError> {
    let Ok((db_size, db_mtime)) = file_fingerprint(db_path) else {
        return Ok(None);
    };
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    if let Ok((wal_size, wal_mtime)) = file_fingerprint(&wal_path) {
        if wal_size > 0 && wal_mtime > db_mtime {
            return Ok(Some((
                wal_size,
                wal_mtime,
                db_size.saturating_add(wal_size),
            )));
        }
        return Ok(Some((
            db_size,
            db_mtime,
            db_size.saturating_add(wal_size),
        )));
    }
    Ok(Some((db_size, db_mtime, db_size)))
}

/// 判断 `rusqlite::Error` 是否为数据库繁忙/锁定错误（`SQLITE_BUSY` / `SQLITE_LOCKED`）。
pub fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked,
                ..
            },
            _
        )
    )
}

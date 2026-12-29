//! 跨运行时交接持久化只读快照路径与清理辅助模块。
//!
//! 将路径解析与清理下沉到 `zf-vault`，使 `zf-engine::delete_flow` 与
//! `zf-orchestrator::session_handoff` 共享完全一致的目录结构，避免反向依赖。

use std::fs;
use std::path::{Path, PathBuf};

/// 清洗用于目录名的 `flow_id`，仅保留字母、数字、`-` 与 `_`，其余替换为 `_`。
pub fn sanitize_snapshot_segment(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "default".to_string();
    }
    let out: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "default".to_string()
    } else {
        out
    }
}

/// 解析持久化交接快照根目录：
/// 优先 `$ZEROFLOW_HOME/handoff-snapshots`，其次 `~/.zeroflow/handoff-snapshots`，
/// 最后回退系统临时目录下的 `zeroflow-handoff-snapshots`。
pub fn resolve_handoff_snapshots_root() -> PathBuf {
    if let Ok(home) = std::env::var("ZEROFLOW_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("handoff-snapshots");
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|s| !s.is_empty())
    {
        return PathBuf::from(home)
            .join(".zeroflow")
            .join("handoff-snapshots");
    }
    std::env::temp_dir().join("zeroflow-handoff-snapshots")
}

/// 基于指定根目录计算单个 Flow 的快照子目录路径。
pub fn handoff_flow_dir_in(root: &Path, flow_id: &str) -> PathBuf {
    root.join(sanitize_snapshot_segment(flow_id))
}

/// 基于指定根目录计算单个 `(flow_id, scope_key)` 对应的持久化快照文件路径。
pub fn handoff_snapshot_file_path_in(root: &Path, flow_id: &str, scope_key: &str) -> PathBuf {
    let digest = blake3::hash(scope_key.as_bytes()).to_hex();
    let short_hash = &digest[..16];
    handoff_flow_dir_in(root, flow_id).join(format!("{short_hash}.md"))
}

/// 计算默认根目录下单个 `(flow_id, scope_key)` 对应的持久化快照文件路径。
pub fn handoff_snapshot_file_path(flow_id: &str, scope_key: &str) -> PathBuf {
    handoff_snapshot_file_path_in(&resolve_handoff_snapshots_root(), flow_id, scope_key)
}

/// 删除指定 `(flow_id, scope_key)` 对应的持久化快照文件（不存在时静默忽略）。
pub fn remove_scope_handoff_snapshot(flow_id: &str, scope_key: &str) {
    let path = handoff_snapshot_file_path(flow_id, scope_key);
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
}

/// 删除指定 `flow_id` 的整个持久化快照目录（不存在时静默忽略）。
pub fn remove_flow_handoff_snapshots(flow_id: &str) {
    let dir = handoff_flow_dir_in(&resolve_handoff_snapshots_root(), flow_id);
    if dir.exists() {
        let _ = fs::remove_dir_all(&dir);
    }
}

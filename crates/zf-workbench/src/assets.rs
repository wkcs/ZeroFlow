//! ZeroFlow 内嵌基础资产（`builtins/` 与 `official-plugins/`）释放与主目录解析。
//!
//! 当 `zf serve` 作为单二进制独立部署在远端 SSH / WSL 机器（或桌面端正式发行包）时，
//! 宿主机上不存在 ZeroFlow 源码仓库，本模块负责将编译期内嵌的官方资产按 BLAKE3 指纹
//! 幂等释放到 `$ZEROFLOW_HOME/bundled_assets/`。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::state::{copy_dir_recursive, user_home_dir};

include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));

/// 计算当前编译内嵌资产集合的整体 BLAKE3 指纹，用于版本升级时自动刷新释放目录。
pub fn embedded_assets_fingerprint() -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(env!("CARGO_PKG_VERSION").as_bytes());
    for (rel, bytes) in EMBEDDED_ASSET_FILES {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(bytes);
        hasher.update(b"\0");
    }
    hasher.finalize().to_hex().to_string()
}

/// 将内嵌的 `builtins/` 与 `official-plugins/` 释放到 `target_root`（若指纹一致则跳过写入）。
///
/// 指纹变化时先清理旧的 `builtins/` 与 `official-plugins/` 再重新写入，杜绝已下线官方插件或旧文件残留。
pub fn materialize_embedded_assets(target_root: &Path) -> Result<PathBuf> {
    let stamp = embedded_assets_fingerprint();
    let stamp_file = target_root.join(".bundle-fingerprint");
    let has_embedded_official = EMBEDDED_ASSET_FILES
        .iter()
        .any(|(rel, _)| rel.starts_with("official-plugins/"));
    let already_synced = fs::read_to_string(&stamp_file)
        .map(|s| s.trim() == stamp)
        .unwrap_or(false)
        && target_root.join("builtins").is_dir()
        && (!has_embedded_official || target_root.join("official-plugins").is_dir());

    if already_synced {
        return Ok(target_root.to_path_buf());
    }

    fs::create_dir_all(target_root)?;
    for sub in ["builtins", "official-plugins"] {
        let dir = target_root.join(sub);
        if dir.exists() {
            let _ = fs::remove_dir_all(&dir);
        }
    }
    for (rel, bytes) in EMBEDDED_ASSET_FILES {
        let dst = target_root.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dst, bytes)?;
    }
    fs::write(&stamp_file, format!("{stamp}\n"))?;
    Ok(target_root.to_path_buf())
}

/// 依次解析 `ZEROFLOW_BUILTINS_ROOT` -> 开发态源码目录 -> 当前可执行文件同级目录 -> 释放内嵌资产。
pub fn resolve_or_materialize_builtins_root(data_dir: &Path) -> Result<PathBuf> {
    if let Ok(env_root) = std::env::var("ZEROFLOW_BUILTINS_ROOT") {
        let p = PathBuf::from(env_root.trim());
        if p.join("builtins").is_dir() {
            return Ok(p);
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(repo) = manifest_dir.parent().and_then(|p| p.parent()) {
        if repo.join("builtins").is_dir() {
            return Ok(repo.to_path_buf());
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if dir.join("builtins").is_dir() {
                return Ok(dir.to_path_buf());
            }
        }
    }

    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("builtins").is_dir() {
            return Ok(cwd);
        }
    }

    materialize_embedded_assets(&data_dir.join("bundled_assets"))
}

/// 解析 ZeroFlow 统一数据目录（优先 `ZEROFLOW_HOME`，其次 `~/.zeroflow`），
/// 若指定了 `legacy_app_data` 且目标库不存在，自动执行无损迁移。
pub fn resolve_zeroflow_home_dir(legacy_app_data: Option<&Path>) -> PathBuf {
    let target = std::env::var_os("ZEROFLOW_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| user_home_dir().map(|h| h.join(".zeroflow")))
        .or_else(|| legacy_app_data.map(Path::to_path_buf))
        .unwrap_or_else(|| std::env::temp_dir().join(".zeroflow"));

    if let Some(legacy) = legacy_app_data {
        if legacy != target
            && !target.join("desktop.db").exists()
            && legacy.join("desktop.db").is_file()
        {
            let _ = fs::create_dir_all(&target);
            for fname in ["desktop.db", "desktop.db-wal", "desktop.db-shm"] {
                let src = legacy.join(fname);
                if src.is_file() {
                    let _ = fs::copy(&src, target.join(fname));
                }
            }
            let legacy_market = legacy.join("market");
            let target_market = target.join("market");
            if legacy_market.is_dir() && !target_market.exists() {
                let _ = copy_dir_recursive(&legacy_market, &target_market);
            }
        }
    }
    target
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn materialize_embedded_assets_refreshes_and_prunes_stale_official_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("bundled_assets");

        // 模拟旧版本遗留的已下线官方插件与旧指纹
        let stale_plugin = root.join("official-plugins").join("deprecated-demo");
        fs::create_dir_all(&stale_plugin).unwrap();
        fs::write(stale_plugin.join("zfw.toml"), "id = \"deprecated-demo\"\n").unwrap();
        fs::write(root.join(".bundle-fingerprint"), "stale-fingerprint\n").unwrap();

        let materialized = materialize_embedded_assets(&root).unwrap();
        assert_eq!(materialized, root);
        assert!(root.join("builtins").is_dir());
        assert!(root.join("official-plugins").is_dir());
        assert!(
            !stale_plugin.exists(),
            "指纹刷新释放内嵌资产时必须清理旧版残留官方插件目录"
        );

        // 指纹一致且目录完整时二次调用保持幂等
        let stamp_before = fs::read_to_string(root.join(".bundle-fingerprint")).unwrap();
        materialize_embedded_assets(&root).unwrap();
        assert_eq!(
            fs::read_to_string(root.join(".bundle-fingerprint")).unwrap(),
            stamp_before
        );
    }
}

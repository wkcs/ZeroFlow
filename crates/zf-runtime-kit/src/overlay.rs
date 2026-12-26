//! 严格零污染配置目录 Overlay：符号链接继承用户认证态，隔离覆写会话级配置，Drop 绝不跟随符号链接。

use std::fs;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum OverlayError {
    #[error("Overlay 路径非法: {0}")]
    InvalidPath(String),
    #[error("Overlay 准备或写入失败（绝不退化修改用户真实配置目录）: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct OverlayOptions {
    /// 用户真实配置源目录（例如 `~/.codex`），不存在时视为空源目录。
    pub source_dir: Option<PathBuf>,
    /// 私有 Overlay 目标目录（位于 `<stage_dir>/overlay-<runtime>`）。
    pub overlay_dir: PathBuf,
    /// 需要排除、由 ZeroFlow 独立覆写而不链接回源目录的顶层条目名列表。
    pub exclude_entries: Vec<String>,
    /// Windows 无符号链接权限时，允许以 0600 安全拷贝的白名单凭据文件名。
    pub windows_copy_allowlist: Vec<String>,
}

pub struct OverlayGuard {
    canonical_root: PathBuf,
}

impl OverlayGuard {
    /// 准备隔离 Overlay 目录。任何失败均直接返回错误，绝不修改 `source_dir`。
    pub fn prepare(opts: &OverlayOptions) -> Result<Self, OverlayError> {
        if opts.overlay_dir.as_os_str().is_empty() {
            return Err(OverlayError::InvalidPath("overlay_dir 不能为空".into()));
        }

        // 防御性校验：严禁 overlay_dir 与 source_dir 指向同一目录
        let canonical_src = opts
            .source_dir
            .as_ref()
            .filter(|p| p.is_dir())
            .and_then(|p| fs::canonicalize(p).ok());

        if let (Some(src_canon), Ok(ov_canon)) =
            (canonical_src.as_ref(), fs::canonicalize(&opts.overlay_dir))
        {
            if src_canon == &ov_canon {
                return Err(OverlayError::InvalidPath(
                    "overlay_dir 不得与用户真实 source_dir 相同".into(),
                ));
            }
        }

        fs::create_dir_all(&opts.overlay_dir)?;
        let canonical_root = fs::canonicalize(&opts.overlay_dir)?;
        if let Some(src_canon) = canonical_src.as_ref() {
            if src_canon == &canonical_root {
                return Err(OverlayError::InvalidPath(
                    "overlay_dir 不得指向用户真实 source_dir".into(),
                ));
            }
        }

        let guard = Self { canonical_root };

        // 将源目录中的非排除顶层条目以符号链接方式暴露到 Overlay 根目录
        if let Some(src_dir) = canonical_src.as_ref() {
            for entry in fs::read_dir(src_dir)? {
                let entry = entry?;
                let file_name = entry.file_name();
                let name_str = file_name.to_string_lossy();
                if opts
                    .exclude_entries
                    .iter()
                    .any(|ex| ex == name_str.as_ref())
                {
                    continue;
                }
                let src_path = entry.path();
                let dst_path = guard.canonical_root.join(&file_name);
                if dst_path.symlink_metadata().is_ok() {
                    continue;
                }
                link_or_windows_fallback(
                    &src_path,
                    &dst_path,
                    name_str.as_ref(),
                    &opts.windows_copy_allowlist,
                )?;
            }
        }

        Ok(guard)
    }

    pub fn root(&self) -> &Path {
        &self.canonical_root
    }

    /// 在 Overlay 内部原子写入文件（同目录临时文件 + 0600 权限 + rename），禁止路径穿越。
    pub fn write_atomic_0600(
        &self,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, OverlayError> {
        let rel = Path::new(rel_path);
        if rel.is_absolute()
            || rel.components().any(|c| {
                matches!(
                    c,
                    Component::ParentDir | Component::RootDir | Component::Prefix(_)
                )
            })
        {
            return Err(OverlayError::InvalidPath(format!(
                "不允许路径穿越或绝对路径: {rel_path}"
            )));
        }

        let target = self.canonical_root.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let parent = target.parent().unwrap_or(&self.canonical_root);
        let tmp_name = format!(".zf-tmp-{}", uuid::Uuid::new_v4().simple());
        let tmp_path = parent.join(tmp_name);

        write_file_0600(&tmp_path, bytes)?;
        fs::rename(&tmp_path, &target)?;
        Ok(target)
    }
}

impl Drop for OverlayGuard {
    fn drop(&mut self) {
        let _ = remove_overlay_tree_no_follow(&self.canonical_root);
    }
}

fn write_file_0600(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes)
    }
}

fn link_or_windows_fallback(
    src_path: &Path,
    dst_path: &Path,
    name: &str,
    windows_allowlist: &[String],
) -> Result<(), OverlayError> {
    #[cfg(unix)]
    {
        let _ = (name, windows_allowlist);
        std::os::unix::fs::symlink(src_path, dst_path)?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let meta = fs::metadata(src_path)?;
        let link_res = if meta.is_dir() {
            std::os::windows::fs::symlink_dir(src_path, dst_path)
        } else {
            std::os::windows::fs::symlink_file(src_path, dst_path)
        };
        if link_res.is_ok() {
            return Ok(());
        }
        // Windows 无开发者模式/符号链接权限时：仅拷贝白名单凭据文件（0600）
        if meta.is_file() && windows_allowlist.iter().any(|w| w == name) {
            let bytes = fs::read(src_path)?;
            write_file_0600(dst_path, &bytes)?;
            return Ok(());
        }
        // 其余非关键缓存条目跳过，避免把大体积历史日志全量拷贝进临时目录
        Ok(())
    }
}

/// 严格不跟随符号链接的目录清理：遇到 symlink 仅删除链接本体，绝不触碰目标源目录。
fn remove_overlay_tree_no_follow(dir: &Path) -> std::io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        return remove_symlink_entry(dir);
    }
    if !meta.is_dir() {
        return fs::remove_file(dir);
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let entry_meta = fs::symlink_metadata(&path)?;
        if entry_meta.file_type().is_symlink() {
            remove_symlink_entry(&path)?;
        } else if entry_meta.is_dir() {
            remove_overlay_tree_no_follow(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    fs::remove_dir(dir)
}

fn remove_symlink_entry(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        if fs::remove_file(path).is_ok() {
            return Ok(());
        }
        fs::remove_dir(path)
    }
    #[cfg(not(windows))]
    {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_links_non_excluded_entries_and_never_touches_source_on_drop() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("user-codex");
        let auth_dir = src.join("sessions");
        std::fs::create_dir_all(&auth_dir).unwrap();
        std::fs::write(src.join("auth.json"), r#"{"token":"secret"}"#).unwrap();
        std::fs::write(auth_dir.join("s1.jsonl"), "line1\n").unwrap();
        std::fs::write(src.join("hooks.json"), r#"{"user":"orig"}"#).unwrap();
        std::fs::write(src.join("config.toml"), "model = \"o3\"\n").unwrap();

        let overlay_path = tmp.path().join("stage/overlay-codex");
        {
            let guard = OverlayGuard::prepare(&OverlayOptions {
                source_dir: Some(src.clone()),
                overlay_dir: overlay_path.clone(),
                exclude_entries: vec!["hooks.json".into(), "config.toml".into()],
                windows_copy_allowlist: vec!["auth.json".into()],
            })
            .unwrap();

            // 应规范化为 canonical 绝对路径
            assert_eq!(guard.root(), std::fs::canonicalize(&overlay_path).unwrap());
            // 认证文件与会话目录可见
            assert_eq!(
                std::fs::read_to_string(guard.root().join("auth.json")).unwrap(),
                r#"{"token":"secret"}"#
            );
            assert_eq!(
                std::fs::read_to_string(guard.root().join("sessions/s1.jsonl")).unwrap(),
                "line1\n"
            );
            // 排除条目绝不从源目录链接过来
            assert!(!guard.root().join("hooks.json").exists());
            assert!(!guard.root().join("config.toml").exists());

            // 原子 0600 写入隔离配置
            let written = guard
                .write_atomic_0600("hooks.json", br#"{"hooks":{}}"#)
                .unwrap();
            assert_eq!(std::fs::read_to_string(&written).unwrap(), r#"{"hooks":{}}"#);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&written).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o600, "Overlay 写入文件必须为 0600 权限");
            }
        }

        // Drop 后 Overlay 目录应已删除，且用户源目录 100% 完好无损
        assert!(!overlay_path.exists());
        assert_eq!(
            std::fs::read_to_string(src.join("auth.json")).unwrap(),
            r#"{"token":"secret"}"#
        );
        assert_eq!(
            std::fs::read_to_string(src.join("sessions/s1.jsonl")).unwrap(),
            "line1\n"
        );
        assert_eq!(
            std::fs::read_to_string(src.join("hooks.json")).unwrap(),
            r#"{"user":"orig"}"#
        );
        assert_eq!(
            std::fs::read_to_string(src.join("config.toml")).unwrap(),
            "model = \"o3\"\n"
        );
    }

    #[test]
    fn write_atomic_rejects_path_traversal() {
        let tmp = tempfile::tempdir().unwrap();
        let guard = OverlayGuard::prepare(&OverlayOptions {
            source_dir: None,
            overlay_dir: tmp.path().join("ov"),
            exclude_entries: vec![],
            windows_copy_allowlist: vec![],
        })
        .unwrap();
        assert!(guard.write_atomic_0600("../escape.txt", b"x").is_err());
        assert!(guard.write_atomic_0600("/abs/escape.txt", b"x").is_err());
    }

    #[test]
    fn prepare_fails_hard_when_overlay_dir_equals_source_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("real-home");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("auth.json"), "keep").unwrap();

        let err = OverlayGuard::prepare(&OverlayOptions {
            source_dir: Some(src.clone()),
            overlay_dir: src.clone(),
            exclude_entries: vec!["config.toml".into()],
            windows_copy_allowlist: vec![],
        });
        assert!(err.is_err());
        assert_eq!(std::fs::read_to_string(src.join("auth.json")).unwrap(), "keep");
    }
}

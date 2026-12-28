//! 严格零污染配置目录 Overlay：符号链接（Windows 无权限时目录回退 NTFS junction）继承用户认证态，隔离覆写会话级配置，Drop 绝不跟随链接。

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

        // source_dir 存在性与有效性校验：区分不存在（允许视为空源目录）与其他访问失败/非目录情况（Hard Fail）
        let canonical_src = match opts.source_dir.as_ref() {
            None => None,
            Some(src) => match fs::metadata(src) {
                Ok(meta) => {
                    if !meta.is_dir() {
                        return Err(OverlayError::InvalidPath(format!(
                            "source_dir 存在但不是有效目录: {}",
                            src.display()
                        )));
                    }
                    Some(fs::canonicalize(src)?)
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(OverlayError::Io(e)),
            },
        };

        // 防御性校验（在 create_dir_all 之前）：严禁 overlay_dir 与 source_dir 相同或存在父子嵌套
        if let Some(src_canon) = canonical_src.as_ref() {
            let ov_resolved = resolve_lexical_or_canonical(&opts.overlay_dir)?;
            if ov_resolved == *src_canon
                || ov_resolved.starts_with(src_canon)
                || src_canon.starts_with(&ov_resolved)
            {
                return Err(OverlayError::InvalidPath(
                    "overlay_dir 与 source_dir 不得相同或存在父子嵌套关系".into(),
                ));
            }
        }

        fs::create_dir_all(&opts.overlay_dir)?;
        let canonical_root = fs::canonicalize(&opts.overlay_dir)?;

        // 防御性校验（在 create_dir_all 之后）：二次断言绝无相同或嵌套
        if let Some(src_canon) = canonical_src.as_ref() {
            if &canonical_root == src_canon
                || canonical_root.starts_with(src_canon)
                || src_canon.starts_with(&canonical_root)
            {
                return Err(OverlayError::InvalidPath(
                    "overlay_dir 不得指向用户真实 source_dir 或与其嵌套".into(),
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

    /// 在 Overlay 内部原子写入文件（逐级检查符号链接 + 同目录临时文件 + 0600 权限 + rename），禁止路径逃逸与穿透。
    pub fn write_atomic_0600(
        &self,
        rel_path: &str,
        bytes: &[u8],
    ) -> Result<PathBuf, OverlayError> {
        let rel = Path::new(rel_path);
        let mut has_normal = false;
        for comp in rel.components() {
            match comp {
                Component::Normal(_) => has_normal = true,
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(OverlayError::InvalidPath(format!(
                        "不允许路径穿越或绝对路径: {rel_path}"
                    )));
                }
            }
        }
        if !has_normal {
            return Err(OverlayError::InvalidPath(format!(
                "目标路径必须包含有效文件名或相对路径组件: {rel_path}"
            )));
        }

        let mut cur = self.canonical_root.clone();
        let components: Vec<_> = rel.components().collect();
        let parent_comps = &components[..components.len() - 1];
        let file_comp = components.last().unwrap();

        // 逐级检查并创建到目标父目录的各级目录，若遇符号链接立即拒绝
        for comp in parent_comps {
            match comp {
                Component::Normal(c) => {
                    cur.push(c);
                    if let Ok(meta) = fs::symlink_metadata(&cur) {
                        if is_link_like(&meta) {
                            return Err(OverlayError::InvalidPath(format!(
                                "路径组件为符号链接，拒绝穿透写入: {}",
                                cur.display()
                            )));
                        }
                        if !meta.is_dir() {
                            return Err(OverlayError::InvalidPath(format!(
                                "路径组件已存在但不是目录: {}",
                                cur.display()
                            )));
                        }
                    } else {
                        fs::create_dir(&cur)?;
                    }
                }
                Component::CurDir => continue,
                _ => unreachable!(),
            }
        }

        let parent_canon = fs::canonicalize(&cur)?;
        if !parent_canon.starts_with(&self.canonical_root) {
            return Err(OverlayError::InvalidPath(format!(
                "父目录逃逸 Overlay 根目录: {}",
                parent_canon.display()
            )));
        }

        let target = match file_comp {
            Component::Normal(c) => parent_canon.join(c),
            _ => unreachable!(),
        };

        // 目标文件若已存在且为符号链接，严格拒绝穿透覆写
        if let Ok(meta) = fs::symlink_metadata(&target) {
            if is_link_like(&meta) {
                return Err(OverlayError::InvalidPath(format!(
                    "目标路径已存在符号链接，拒绝穿透写入: {}",
                    target.display()
                )));
            }
        }

        let tmp_name = format!(".zf-tmp-{}", uuid::Uuid::new_v4().simple());
        let tmp_path = parent_canon.join(tmp_name);

        write_file_0600_create_new(&tmp_path, bytes)?;
        if let Err(e) = fs::rename(&tmp_path, &target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(OverlayError::Io(e));
        }
        Ok(target)
    }
}

impl Drop for OverlayGuard {
    fn drop(&mut self) {
        let _ = remove_overlay_tree_no_follow(&self.canonical_root);
    }
}

/// 解析路径已存在的祖先并拼装剩余相对路径，用于在目录尚未创建时获知其规范绝对路径。
fn resolve_lexical_or_canonical(path: &Path) -> std::io::Result<PathBuf> {
    if let Ok(canon) = fs::canonicalize(path) {
        return Ok(canon);
    }

    let abs_path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };

    if let Ok(canon) = fs::canonicalize(&abs_path) {
        return Ok(canon);
    }

    let mut remainder = Vec::new();
    let mut curr = abs_path.as_path();
    while let Some(name) = curr.file_name() {
        remainder.push(name.to_os_string());
        if let Some(parent) = curr.parent() {
            if let Ok(parent_canon) = fs::canonicalize(parent) {
                let mut resolved = parent_canon;
                for part in remainder.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            curr = parent;
        } else {
            break;
        }
    }
    Ok(abs_path)
}

fn write_file_0600_create_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        // 非 Unix 平台（如 Windows）：标准库不支持原生 mode(0o600) 八进制 POSIX 权限设置。
        // 此处通过 create_new(true) 独占创建临时文件，权限边界依赖宿主环境与用户配置目录本身的 ACL 继承与隔离保护。
        use std::io::Write;
        let mut f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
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
        let sym_meta = match fs::symlink_metadata(src_path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // 悬空符号链接或源条目已被移走：跳过以避免中断整体 prepare
                return Ok(());
            }
            Err(e) => return Err(OverlayError::Io(e)),
        };

        if sym_meta.file_type().is_symlink() {
            // 源目录中本身存在符号链接：在 Windows 下创建指向相同源目标的符号链接，若无权限则跳过悬空链接
            let is_dir = fs::metadata(src_path).map(|m| m.is_dir()).unwrap_or(false);
            let link_res = if is_dir {
                std::os::windows::fs::symlink_dir(src_path, dst_path)
            } else {
                std::os::windows::fs::symlink_file(src_path, dst_path)
            };
            if link_res.is_ok() {
                return Ok(());
            }
            // 无符号链接权限或悬空链接：跳过，不阻断 prepare
            return Ok(());
        }

        let is_dir = sym_meta.is_dir();
        let link_res = if is_dir {
            std::os::windows::fs::symlink_dir(src_path, dst_path)
        } else {
            std::os::windows::fs::symlink_file(src_path, dst_path)
        };
        if link_res.is_ok() {
            return Ok(());
        }

        // Windows 无符号链接权限（如未开开发者模式）时：目录回退为 NTFS junction（无需管理员权限），
        // 确保 `.qoder/.auth` 这类认证目录能继承到 Overlay
        if is_dir && create_windows_dir_junction(src_path, dst_path).is_ok() {
            return Ok(());
        }

        // Windows 无开发者模式/符号链接权限时：仅拷贝白名单凭据文件（0600）
        if sym_meta.is_file() && windows_allowlist.iter().any(|w| w == name) {
            let bytes = fs::read(src_path)?;
            write_file_0600_create_new(dst_path, &bytes)?;
            return Ok(());
        }
        // 其余非关键缓存条目跳过，避免把大体积历史日志全量拷贝进临时目录
        Ok(())
    }
}

/// 以 NTFS junction 暴露目录（创建 junction 无需管理员权限）。
/// `mklink /J` 为 cmd 内建命令，std 逐个参数引号转义；CREATE_NO_WINDOW 避免桌面宿主弹出控制台窗口。
#[cfg(windows)]
fn create_windows_dir_junction(target: &Path, link: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other("mklink /J 创建 junction 失败"))
    }
}

/// 判断条目是否为“链接类”（Unix 符号链接，或 Windows 符号链接 / NTFS junction 等重解析点）。
/// Rust 标准库不会把 junction 识别为 symlink，因此清理与写入穿透检查必须统一用本函数识别，
/// 避免跟随 junction 递归删除或写入用户真实目录。
fn is_link_like(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT = 0x400
        return meta.file_attributes() & 0x400 != 0;
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 严格不跟随符号链接的目录清理（尽力清理）：遇到 symlink 仅删除链接本体，绝不触碰目标源目录。
/// 记录首个错误但继续清理其余条目，确保不因单条目失败漏删其余符号链接或敏感凭据文件。
fn remove_overlay_tree_no_follow(dir: &Path) -> std::io::Result<()> {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return Ok(());
    };
    if is_link_like(&meta) {
        return remove_symlink_entry(dir);
    }
    if !meta.is_dir() {
        return fs::remove_file(dir);
    }

    let mut first_error: Option<std::io::Error> = None;

    let entries = fs::read_dir(dir)?;

    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
                continue;
            }
        };
        let path = entry.path();
        let entry_meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(err) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
                continue;
            }
        };

        let res = if is_link_like(&entry_meta) {
            remove_symlink_entry(&path)
        } else if entry_meta.is_dir() {
            remove_overlay_tree_no_follow(&path)
        } else {
            fs::remove_file(&path)
        };

        if let Err(err) = res {
            if first_error.is_none() {
                first_error = Some(err);
            }
        }
    }

    let dir_res = fs::remove_dir(dir);
    if let Err(err) = dir_res {
        if first_error.is_none() {
            first_error = Some(err);
        }
    }

    if let Some(err) = first_error {
        Err(err)
    } else {
        Ok(())
    }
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

            // Unix 下显式断言非排除条目为符号链接
            #[cfg(unix)]
            {
                let auth_link_meta =
                    std::fs::symlink_metadata(guard.root().join("auth.json")).unwrap();
                assert!(auth_link_meta.file_type().is_symlink(), "未排除文件必须为符号链接");
                let sessions_link_meta =
                    std::fs::symlink_metadata(guard.root().join("sessions")).unwrap();
                assert!(sessions_link_meta.file_type().is_symlink(), "未排除目录必须为符号链接");
            }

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
    fn directory_entries_are_exposed_and_safe_on_drop_across_platforms() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("user-qoder");
        std::fs::create_dir_all(src.join(".auth")).unwrap();
        std::fs::write(src.join(".auth/user"), "credential").unwrap();

        let overlay_path = tmp.path().join("stage/overlay-qoder");
        {
            let guard = OverlayGuard::prepare(&OverlayOptions {
                source_dir: Some(src.clone()),
                overlay_dir: overlay_path.clone(),
                exclude_entries: vec!["settings.json".into()],
                windows_copy_allowlist: vec!["mcp.json".into()],
            })
            .unwrap();

            // 认证目录在 Overlay 中可见（Unix 为符号链接，Windows 无符号链接权限时回退为 junction）
            assert_eq!(
                std::fs::read_to_string(guard.root().join(".auth/user")).unwrap(),
                "credential"
            );
            // 不允许穿透链接目录写入
            assert!(guard.write_atomic_0600(".auth/escape.json", b"x").is_err());
        }

        // Drop 后 Overlay 被清理，但用户真实认证目录 100% 完好（绝不跟随 junction/symlink 删除）
        assert!(!overlay_path.exists());
        assert_eq!(
            std::fs::read_to_string(src.join(".auth/user")).unwrap(),
            "credential"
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

    #[test]
    fn write_atomic_rejects_symlink_penetration_and_empty_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("user-codex");
        let auth_dir = src.join("sessions");
        std::fs::create_dir_all(&auth_dir).unwrap();
        std::fs::write(src.join("auth.json"), r#"{"token":"secret"}"#).unwrap();

        let overlay_path = tmp.path().join("overlay-codex");
        let guard = OverlayGuard::prepare(&OverlayOptions {
            source_dir: Some(src.clone()),
            overlay_dir: overlay_path.clone(),
            exclude_entries: vec![],
            windows_copy_allowlist: vec!["auth.json".into()],
        })
        .unwrap();

        // 穿透子目录符号链接被拒绝
        let pen_err = guard.write_atomic_0600("sessions/escape.json", b"malicious");
        assert!(pen_err.is_err(), "穿透子目录符号链接必须被拒绝");
        assert!(!src.join("sessions/escape.json").exists(), "源目录绝不可被污染");

        // 直接覆盖已存在的符号链接文件必须被拒绝
        #[cfg(unix)]
        {
            let overwrite_symlink_err = guard.write_atomic_0600("auth.json", b"hacked");
            assert!(overwrite_symlink_err.is_err(), "覆写符号链接本身必须被拒绝");
            assert_eq!(
                std::fs::read_to_string(src.join("auth.json")).unwrap(),
                r#"{"token":"secret"}"#
            );
        }

        // 空路径与 "." 必须被拒绝
        assert!(guard.write_atomic_0600("", b"x").is_err());
        assert!(guard.write_atomic_0600(".", b"x").is_err());
        assert!(guard.write_atomic_0600("./.", b"x").is_err());
    }

    #[test]
    fn prepare_fails_hard_when_dirs_are_nested() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source-dir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("auth.json"), "keep").unwrap();

        // 1. overlay_dir 在 source_dir 内部
        let ov_inside_src = src.join("nested/overlay");
        let err1 = OverlayGuard::prepare(&OverlayOptions {
            source_dir: Some(src.clone()),
            overlay_dir: ov_inside_src,
            exclude_entries: vec![],
            windows_copy_allowlist: vec![],
        });
        assert!(err1.is_err());
        assert_eq!(std::fs::read_to_string(src.join("auth.json")).unwrap(), "keep");

        // 2. source_dir 在 overlay_dir 内部
        let ov_outer = tmp.path().join("outer-overlay");
        let src_inside_ov = ov_outer.join("nested/source");
        std::fs::create_dir_all(&src_inside_ov).unwrap();
        std::fs::write(src_inside_ov.join("auth.json"), "keep-inside").unwrap();

        let err2 = OverlayGuard::prepare(&OverlayOptions {
            source_dir: Some(src_inside_ov.clone()),
            overlay_dir: ov_outer,
            exclude_entries: vec![],
            windows_copy_allowlist: vec![],
        });
        assert!(err2.is_err());
        assert_eq!(
            std::fs::read_to_string(src_inside_ov.join("auth.json")).unwrap(),
            "keep-inside"
        );
    }

    #[test]
    fn prepare_fails_hard_when_source_dir_is_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file_src = tmp.path().join("not-a-dir.txt");
        std::fs::write(&file_src, "plain-file").unwrap();

        let err = OverlayGuard::prepare(&OverlayOptions {
            source_dir: Some(file_src),
            overlay_dir: tmp.path().join("ov"),
            exclude_entries: vec![],
            windows_copy_allowlist: vec![],
        });
        assert!(err.is_err());
    }
}

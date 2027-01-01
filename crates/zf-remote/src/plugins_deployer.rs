//! 远端自带动态普通插件（`zf-plugins/`）探测评估、指纹校验、打包上传、下载、源码编译与本地缓存同步。
//!
//! 职责边界：
//! - 3 个核心必须插件（`zf.hook.builtin` / `zf.vcs.git` / `zf.checker.builtin`）已静态链接进 `zf`；
//! - 官方资产插件（`official-plugins/`）已编译期内嵌进 `zf` 并按指纹释放；
//! - 本模块专门负责其余自带普通动态插件（编译期扫描 `plugins/` 生成的 `BUNDLED_NORMAL_PLUGINS`）
//!   在 SSH / WSL 远端主机上的自动安装、版本升级与内容指纹增量更新，确保远端 `$HOME/.zeroflow-server/zf-plugins/`
//!   被 `zf-host` 原生识别为官方预置目录并以 `TrustLevel::Verified` 自动同步与加载。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::deployer::{
    self, pack_headless_source_tar, resolve_local_source_roots, run_streaming_remote_script,
    upload_source_tar_to_remote, validate_remote_download_url, LocalSourceRoots, LogCallback,
};
use crate::discovery::discover_wsl_distros;
use crate::manager::is_upgrade_available;
use crate::model::{HostKind, HostRecord};
use crate::ssh_wsl::{
    build_remote_shell_command, build_remote_shell_command_compressed, posix_shell_quote,
    probe_remote, ProbeOutcome, LOCAL_ZF_ENV_VARS,
};

include!(concat!(env!("OUT_DIR"), "/bundled_plugins.rs"));

/// 官方 GitHub Release 预编译插件包默认 URL 模板（仅在无本机源码的发行版且本机无缓存时兜底）。
pub const DEFAULT_GITHUB_PLUGINS_URL_TEMPLATE: &str =
    "https://github.com/wkcs/ZeroFlow/releases/download/v{version}/zf-plugins-{version}-{target}.tar.gz";

/// 单次从远端回传插件归档的最大解压总字节数（512 MiB，防 tar 炸弹）。
const MAX_PLUGIN_TAR_BYTES: u64 = 512 * 1024 * 1024;
/// 单次从远端回传插件归档的最大条目数。
const MAX_PLUGIN_TAR_ENTRIES: usize = 2048;

/// 本机预编译远端自带插件目录的默认缓存路径：`~/.zeroflow/remote-bins/zf-plugins-<os>-<arch>`。
pub fn expected_local_plugins_dir(data_dir: &Path, os: &str, arch: &str) -> PathBuf {
    data_dir
        .join("remote-bins")
        .join(format!("zf-plugins-{os}-{arch}"))
}

/// 返回按名称排序的自带普通动态插件逻辑名列表（如 `zf.runtime.claude`）。
pub fn expected_bundled_plugin_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = BUNDLED_NORMAL_PLUGINS.iter().map(|(_, name)| *name).collect();
    names.sort_unstable();
    names
}

/// 根据远端 `(os, arch)` 推导默认 Rust 目标三元组（供旧版未报告 `target` 的远端兜底）。
pub fn default_target_triple_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        ("windows", "aarch64") => Some("aarch64-pc-windows-msvc"),
        _ => None,
    }
}

/// 枚举允许匹配指定 `(os, arch, explicit_target)` 的目标三元组列表（按优先级排序）。
pub fn compatible_target_triples(
    os: &str,
    arch: &str,
    explicit_target: Option<&str>,
) -> Vec<String> {
    if let Some(t) = explicit_target.map(str::trim).filter(|s| !s.is_empty()) {
        return vec![t.to_string()];
    }
    match (os, arch) {
        ("linux", "x86_64") => vec![
            "x86_64-unknown-linux-gnu".to_string(),
            "x86_64-unknown-linux-musl".to_string(),
        ],
        ("linux", "aarch64") => vec![
            "aarch64-unknown-linux-gnu".to_string(),
            "aarch64-unknown-linux-musl".to_string(),
        ],
        ("macos", "aarch64") => vec!["aarch64-apple-darwin".to_string()],
        ("macos", "x86_64") => vec!["x86_64-apple-darwin".to_string()],
        ("windows", "x86_64") => vec!["x86_64-pc-windows-msvc".to_string()],
        ("windows", "aarch64") => vec!["aarch64-pc-windows-msvc".to_string()],
        _ => Vec::new(),
    }
}

/// 推导远端目标三元组：优先采用 `zf serve --info` 报告的真实 `zf_target`，否则按 `(os, arch)` 推导默认值。
pub fn resolve_remote_target_triple(probe: &ProbeOutcome) -> Option<String> {
    probe
        .zf_target
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| default_target_triple_for(&probe.os, &probe.arch).map(ToString::to_string))
}

/// 本机可供推送到远端的候选自带插件目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalPluginsCandidate {
    pub path: PathBuf,
    /// 是否来自自动缓存 `~/.zeroflow/remote-bins/zf-plugins-<os>-<arch>`（过期或不完整时可自动清理）。
    pub is_auto_cache: bool,
}

/// 经完整版本、平台三元组与产物校验通过的本机自带插件包。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedLocalPluginsBundle {
    pub dir: PathBuf,
    pub version: String,
    pub target: String,
    pub fingerprint: String,
    pub is_auto_cache: bool,
}

/// 远端自带插件同步评估结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginsSyncPlan {
    UpToDate,
    NeedsSync { reason: String },
}

/// 远端自带插件同步执行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginsSyncOutcome {
    /// 远端已具备完整且最新的自带动态插件，无需传输或编译。
    UpToDate,
    /// 已成功为远端安装或更新自带动态插件。
    Updated { summary: String },
    /// 当前无可用部署源或构建/下载失败，已记录诊断日志但不阻断基础远程连接。
    SkippedWarning { reason: String },
}

/// 格式化写入 `$HOME/.zeroflow-server/zf-plugins/.bundle-meta` 的纯文本元数据。
pub fn format_bundle_meta(version: &str, target: &str, fingerprint: Option<&str>) -> String {
    let plugins_csv = expected_bundled_plugin_names().join(",");
    let mut out = format!("version={version}\ntarget={target}\nplugins={plugins_csv}\n");
    if let Some(fp) = fingerprint.map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("fingerprint={fp}\n"));
    }
    out
}

/// 按优先级枚举本机所有候选的远端自带插件目录（已去重）。
pub fn find_local_bundled_plugins_candidates(
    data_dir: &Path,
    os: &str,
    arch: &str,
) -> Vec<LocalPluginsCandidate> {
    let mut out: Vec<LocalPluginsCandidate> = Vec::new();
    let mut push_unique = |path: PathBuf, is_auto_cache: bool| {
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return;
        }
        if out.iter().any(|c| c.path == path) {
            return;
        }
        out.push(LocalPluginsCandidate {
            path,
            is_auto_cache,
        });
    };

    // 1. 本机自动缓存 ~/.zeroflow/remote-bins/zf-plugins-<os>-<arch>
    push_unique(expected_local_plugins_dir(data_dir, os, arch), true);

    // 2. 发行包同级 remote-bins/zf-plugins-<os>-<arch>
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            push_unique(
                dir.join("remote-bins")
                    .join(format!("zf-plugins-{os}-{arch}")),
                false,
            );
        }
    }

    // 3. 若远端与本机同 OS + Arch，直接复用本机安装包或开发态 `zf-plugins/`
    if os == std::env::consts::OS && arch == std::env::consts::ARCH {
        if let Some(local_bundled) = zf_host::detect_bundled_plugins_dir() {
            push_unique(local_bundled, false);
        }
    }

    // 4. 开发态交叉输出目录 <repo>/target/zf-plugins-<os>-<arch>
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if let Some(repo) = manifest_dir.parent().and_then(|p| p.parent()) {
        push_unique(
            repo.join("target").join(format!("zf-plugins-{os}-{arch}")),
            false,
        );
    }

    out
}

fn is_ignored_plugin_file(name: &str) -> bool {
    name.starts_with('.')
        || name == ".bundled-fingerprint"
        || name == ".bundle-meta"
        || name.contains(".old.")
        || name == "Thumbs.db"
        || name == ".DS_Store"
}

fn collect_plugin_files_sorted(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<()> {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .collect();
    entries.sort();

    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if is_ignored_plugin_file(name) {
            continue;
        }
        let meta = fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_plugin_files_sorted(root, &path, out)?;
        } else if meta.is_file() {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

/// 计算整套自带普通动态插件的确定性 BLAKE3 指纹（与平台路径分隔符无关）。
pub fn compute_plugins_bundle_fingerprint(
    dir: &Path,
    expected_version: &str,
    target: &str,
) -> Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"zf-plugins-bundle-v1\0");
    hasher.update(expected_version.as_bytes());
    hasher.update(b"\0");
    hasher.update(target.as_bytes());
    hasher.update(b"\0");

    for plugin_name in expected_bundled_plugin_names() {
        let pdir = dir.join(plugin_name);
        hasher.update(plugin_name.as_bytes());
        hasher.update(b"\0");
        let mut files = Vec::new();
        collect_plugin_files_sorted(&pdir, &pdir, &mut files)?;
        files.sort_by(|a, b| a.0.cmp(&b.0));
        for (rel, path) in files {
            hasher.update(rel.as_bytes());
            hasher.update(b"\0");
            let bytes = fs::read(&path)
                .with_context(|| format!("读取插件文件 {} 失败", path.display()))?;
            hasher.update(&bytes);
            hasher.update(b"\0");
        }
    }

    Ok(hasher.finalize().to_hex().to_string())
}

fn validate_safe_rel_artifact_path(plugin_dir: &Path, rel: &str) -> Result<PathBuf> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains('\\') {
        bail!("插件产物相对路径非法：{rel}");
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        bail!("插件产物路径不能为绝对路径：{rel}");
    }
    for comp in rel_path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => bail!("插件产物路径包含非法路径片段：{rel}"),
        }
    }
    let abs = plugin_dir.join(rel_path);
    let sym_meta = fs::symlink_metadata(&abs)
        .with_context(|| format!("插件产物不存在：{}", abs.display()))?;
    if sym_meta.file_type().is_symlink() || !sym_meta.is_file() || sym_meta.len() == 0 {
        bail!("插件产物无效、为空或为符号链接：{}", abs.display());
    }
    let canon_root = fs::canonicalize(plugin_dir)?;
    let canon_abs = fs::canonicalize(&abs)?;
    if !canon_abs.starts_with(&canon_root) {
        bail!("插件产物逃逸出插件目录：{}", abs.display());
    }
    Ok(canon_abs)
}

/// 严格校验本地自带插件目录是否完整、版本匹配且包含兼容目标平台的共享库产物。
pub fn inspect_local_bundled_plugins_dir(
    dir: &Path,
    os: &str,
    arch: &str,
    explicit_target: Option<&str>,
    expected_version: &str,
    is_auto_cache: bool,
) -> Result<ValidatedLocalPluginsBundle> {
    let root_meta = fs::symlink_metadata(dir)
        .with_context(|| format!("无法访问插件目录 {}", dir.display()))?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        bail!("插件目录无效或为符号链接：{}", dir.display());
    }

    let allowed_triples = compatible_target_triples(os, arch, explicit_target);
    if allowed_triples.is_empty() {
        bail!("不支持的远端平台目标：{os}/{arch}");
    }

    let expected_names = expected_bundled_plugin_names();
    if expected_names.is_empty() {
        bail!("编译期未发现任何自带普通动态插件定义");
    }

    let mut matched_target: Option<String> = None;

    for plugin_name in &expected_names {
        let pdir = dir.join(plugin_name);
        let pmeta = fs::symlink_metadata(&pdir)
            .with_context(|| format!("缺少自带插件 `{plugin_name}`"))?;
        if pmeta.file_type().is_symlink() || !pmeta.is_dir() {
            bail!("自带插件 `{plugin_name}` 目录无效或为符号链接");
        }
        let manifest_path = pdir.join("zpf.toml");
        let mmeta = fs::symlink_metadata(&manifest_path)
            .with_context(|| format!("自带插件 `{plugin_name}` 缺少 zpf.toml"))?;
        if mmeta.file_type().is_symlink() || !mmeta.is_file() {
            bail!("自带插件 `{plugin_name}` 的 zpf.toml 非普通文件");
        }
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("读取 {} 失败", manifest_path.display()))?;
        let parsed: toml::Value = toml::from_str(&raw)
            .with_context(|| format!("解析 {} 失败", manifest_path.display()))?;

        let man_name = parsed
            .get("plugin")
            .and_then(|v| v.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if man_name != *plugin_name {
            bail!("自带插件目录 `{plugin_name}` 的清单名称不匹配（实际 `{man_name}`）");
        }

        let man_ver = parsed
            .get("plugin")
            .and_then(|v| v.get("version"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or_default();
        if man_ver != expected_version {
            bail!(
                "自带插件 `{plugin_name}` 版本（{man_ver}）与当前版本（{expected_version}）不一致"
            );
        }

        let targets_tbl = parsed
            .get("runtime")
            .and_then(|v| v.get("native"))
            .and_then(|v| v.get("targets"))
            .and_then(|v| v.as_table())
            .ok_or_else(|| {
                anyhow::anyhow!("自带插件 `{plugin_name}` 缺少 [runtime.native.targets] 映射")
            })?;

        // 若首个插件已锁定某个具体兼容 triple，后续全部插件必须同属该 triple，避免混装 gnu/musl
        let candidate_triples: Vec<&str> = match matched_target.as_deref() {
            Some(locked) => vec![locked],
            None => allowed_triples.iter().map(String::as_str).collect(),
        };

        let mut found_for_plugin = false;
        for triple in candidate_triples {
            if let Some(rel_art) = targets_tbl.get(triple).and_then(|v| v.as_str()) {
                validate_safe_rel_artifact_path(&pdir, rel_art)?;
                if matched_target.is_none() {
                    matched_target = Some(triple.to_string());
                }
                found_for_plugin = true;
                break;
            }
        }
        if !found_for_plugin {
            bail!(
                "自带插件 `{plugin_name}` 缺少适配 {} 的动态库产物",
                allowed_triples.join(" / ")
            );
        }
    }

    let resolved_target = matched_target.ok_or_else(|| anyhow::anyhow!("无法确定插件目标三元组"))?;
    let fingerprint = compute_plugins_bundle_fingerprint(dir, expected_version, &resolved_target)?;

    Ok(ValidatedLocalPluginsBundle {
        dir: dir.to_path_buf(),
        version: expected_version.to_string(),
        target: resolved_target,
        fingerprint,
        is_auto_cache,
    })
}

/// 评估远端当前自带插件状态，精确判定是否需要安装或更新。
pub fn evaluate_remote_plugins_sync_plan(
    probe: &ProbeOutcome,
    local_bundle: Option<&ValidatedLocalPluginsBundle>,
    local_version: &str,
    force_refresh: bool,
) -> PluginsSyncPlan {
    if force_refresh {
        return PluginsSyncPlan::NeedsSync {
            reason: "正在强制刷新远端自带插件至当前版本".to_string(),
        };
    }

    if probe.remote_plugins_dir.is_none() {
        return PluginsSyncPlan::NeedsSync {
            reason: "远端尚未安装自带动态插件".to_string(),
        };
    }

    let present: BTreeSet<&str> = probe
        .remote_plugins_names
        .iter()
        .map(String::as_str)
        .collect();
    let missing: Vec<&str> = expected_bundled_plugin_names()
        .into_iter()
        .filter(|name| !present.contains(name))
        .collect();
    if !missing.is_empty() {
        let preview = if missing.len() <= 3 {
            missing.join("、")
        } else {
            format!("{} 等 {} 个", missing[..3].join("、"), missing.len())
        };
        return PluginsSyncPlan::NeedsSync {
            reason: format!("远端缺少自带插件（{preview}）"),
        };
    }

    match probe
        .remote_plugins_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => {
            return PluginsSyncPlan::NeedsSync {
                reason: "远端自带插件缺少版本元数据，需同步对齐".to_string(),
            };
        }
        Some(remote_ver) if is_upgrade_available(Some(remote_ver), local_version) => {
            return PluginsSyncPlan::NeedsSync {
                reason: format!(
                    "远端自带插件版本（{remote_ver}）落后于当前版本（{local_version}）"
                ),
            };
        }
        _ => {}
    }

    if let (Some(zf_tgt), Some(plug_tgt)) = (
        probe
            .zf_target
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        probe
            .remote_plugins_target
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) {
        if zf_tgt != plug_tgt {
            return PluginsSyncPlan::NeedsSync {
                reason: format!(
                    "远端自带插件目标平台（{plug_tgt}）与远端 zf（{zf_tgt}）不匹配"
                ),
            };
        }
    }

    if let Some(local) = local_bundle {
        let remote_fp = probe
            .remote_plugins_fingerprint
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if remote_fp != Some(local.fingerprint.as_str()) {
            return PluginsSyncPlan::NeedsSync {
                reason: "检测到本机自带插件内容已更新（指纹变化）".to_string(),
            };
        }
    }

    PluginsSyncPlan::UpToDate
}

/// 将已校验的本地自带插件目录打包为纯内存 POSIX tar 流（附 `.bundle-meta`，自动跳过符号链接与临时文件）。
pub fn pack_bundled_plugins_tar(bundle: &ValidatedLocalPluginsBundle) -> Result<Vec<u8>> {
    let mut builder = tar::Builder::new(Vec::new());

    let meta_content = format_bundle_meta(&bundle.version, &bundle.target, Some(&bundle.fingerprint));
    append_tar_bytes(&mut builder, ".bundle-meta", meta_content.as_bytes(), 0o644)?;

    for plugin_name in expected_bundled_plugin_names() {
        let pdir = bundle.dir.join(plugin_name);
        let mut files = Vec::new();
        collect_plugin_files_sorted(&pdir, &pdir, &mut files)?;
        files.sort_by(|a, b| a.0.cmp(&b.0));

        for (rel, path) in files {
            let bytes =
                fs::read(&path).with_context(|| format!("读取插件文件 {} 失败", path.display()))?;
            let mode = if rel.starts_with("lib/")
                || rel.ends_with(".so")
                || rel.ends_with(".dylib")
                || rel.ends_with(".dll")
            {
                0o755
            } else {
                0o644
            };
            append_tar_bytes(&mut builder, &format!("{plugin_name}/{rel}"), &bytes, mode)?;
        }
    }

    builder.into_inner().context("封装自带插件 tar 流失败")
}

fn append_tar_bytes(
    builder: &mut tar::Builder<Vec<u8>>,
    tar_path: &str,
    data: &[u8],
    mode: u32,
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(data.len() as u64);
    header.set_mode(mode);
    header.set_entry_type(tar::EntryType::Regular);
    header.set_cksum();
    builder.append_data(&mut header, tar_path, data)?;
    Ok(())
}

/// 将从远端回传的插件 tar 归档安全解包至 `dst_dir`（严禁路径穿越、绝对路径、符号链接与超大炸弹）。
pub fn extract_plugins_tar_safely(tar_bytes: &[u8], dst_dir: &Path) -> Result<()> {
    fs::create_dir_all(dst_dir)?;
    let mut archive = tar::Archive::new(tar_bytes);
    let mut entry_count: usize = 0;
    let mut total_bytes: u64 = 0;

    for item in archive.entries().context("解析插件 tar 归档失败")? {
        entry_count += 1;
        if entry_count > MAX_PLUGIN_TAR_ENTRIES {
            bail!("插件归档条目数超过安全上限（{MAX_PLUGIN_TAR_ENTRIES}）");
        }
        let mut entry = item.context("读取插件 tar 条目失败")?;
        let etype = entry.header().entry_type();
        if !(etype.is_file() || etype.is_dir()) {
            bail!("插件归档包含不受支持的条目类型（{etype:?}），已拒绝解包");
        }
        let raw_path = entry.path().context("读取插件 tar 路径失败")?;
        let mut clean_rel = PathBuf::new();
        for comp in raw_path.components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    let s = seg.to_string_lossy();
                    if s.chars().any(char::is_control) || s.contains('\\') {
                        bail!("插件归档路径包含非法字符：{s}");
                    }
                    clean_rel.push(seg);
                }
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    bail!("插件归档包含非法穿越或绝对路径：{}", raw_path.display());
                }
            }
        }
        if clean_rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = dst_dir.join(&clean_rel);
        if etype.is_dir() {
            fs::create_dir_all(&out_path)?;
            continue;
        }
        let entry_size = entry.header().size().unwrap_or(0);
        total_bytes = total_bytes.saturating_add(entry_size);
        if total_bytes > MAX_PLUGIN_TAR_BYTES {
            bail!("插件归档总大小超过安全上限（{MAX_PLUGIN_TAR_BYTES} 字节）");
        }
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut buf = Vec::with_capacity(entry_size.min(4 * 1024 * 1024) as usize);
        std::io::Read::read_to_end(&mut entry, &mut buf)?;
        fs::write(&out_path, &buf)?;
        #[cfg(unix)]
        if let Ok(mode) = entry.header().mode() {
            use std::os::unix::fs::PermissionsExt;
            let sanitized = mode & 0o755;
            if sanitized != 0 {
                let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(sanitized));
            }
        }
    }

    Ok(())
}

/// 生成在远端验证期望插件 `zpf.toml` 完整性并原子切换 `$HOME/.zeroflow-server/zf-plugins` 的 POSIX shell 片段。
fn plugins_verify_and_atomic_swap_snippet() -> String {
    let mut check_lines = String::new();
    for plugin_name in expected_bundled_plugin_names() {
        let q = posix_shell_quote(plugin_name);
        check_lines.push_str(&format!(
            "if [ ! -f \"$PLUGINS_TMP\"/{q}/zpf.toml ]; then echo \"插件包缺少 {plugin_name}/zpf.toml\" >&2; exit 1; fi\n"
        ));
    }
    format!(
        r#"if find "$PLUGINS_TMP" -type l 2>/dev/null | grep -q .; then
  echo "插件包包含非法符号链接，已拒绝安装" >&2
  exit 1
fi
{check_lines}rm -rf -- "$PLUGINS_PREV"
if [ -d "$PLUGINS_DIR" ]; then
  mv -f -- "$PLUGINS_DIR" "$PLUGINS_PREV"
fi
mv -f -- "$PLUGINS_TMP" "$PLUGINS_DIR"
rm -rf -- "$PLUGINS_PREV"
trap - EXIT HUP INT TERM"#
    )
}

/// 生成从 stdin 接收 tar 流并原子替换 `$HOME/.zeroflow-server/zf-plugins` 的远端 POSIX 脚本。
pub fn build_atomic_upload_plugins_script() -> String {
    let swap = plugins_verify_and_atomic_swap_snippet();
    format!(
        r#"
set -e
unset {LOCAL_ZF_ENV_VARS}
PLUGINS_DIR="$HOME/.zeroflow-server/zf-plugins"
PLUGINS_TMP="$HOME/.zeroflow-server/zf-plugins.new.$$"
PLUGINS_PREV="$HOME/.zeroflow-server/zf-plugins.prev"
mkdir -p -- "$HOME/.zeroflow-server"
rm -rf -- "$PLUGINS_TMP"
mkdir -p -- "$PLUGINS_TMP"
chmod -- 700 "$PLUGINS_TMP"
trap 'rm -rf -- "$PLUGINS_TMP"; if [ ! -d "$PLUGINS_DIR" ] && [ -d "$PLUGINS_PREV" ]; then mv -f -- "$PLUGINS_PREV" "$PLUGINS_DIR" || true; fi' EXIT HUP INT TERM
tar -xf - -C "$PLUGINS_TMP"
{swap}
echo "@@ZF_PROBE@@PLUGINS_DEPLOYED=$PLUGINS_DIR"
"#
    )
}

/// 生成在远端通过 HTTPS 下载 `.tar.gz` 插件归档、校验路径安全性并原子替换的 POSIX 脚本。
pub fn build_download_plugins_script(url: &str) -> String {
    let quoted_url = posix_shell_quote(url);
    let swap = plugins_verify_and_atomic_swap_snippet();
    format!(
        r#"
set -e
unset {LOCAL_ZF_ENV_VARS}
PLUGINS_DIR="$HOME/.zeroflow-server/zf-plugins"
PLUGINS_TMP="$HOME/.zeroflow-server/zf-plugins.new.$$"
PLUGINS_PREV="$HOME/.zeroflow-server/zf-plugins.prev"
ARCHIVE="$HOME/.zeroflow-server/zf-plugins.tar.gz.$$"
mkdir -p -- "$HOME/.zeroflow-server"
rm -rf -- "$PLUGINS_TMP" "$ARCHIVE"
mkdir -p -- "$PLUGINS_TMP"
chmod -- 700 "$PLUGINS_TMP"
trap 'rm -rf -- "$PLUGINS_TMP" "$ARCHIVE"; if [ ! -d "$PLUGINS_DIR" ] && [ -d "$PLUGINS_PREV" ]; then mv -f -- "$PLUGINS_PREV" "$PLUGINS_DIR" || true; fi' EXIT HUP INT TERM
if command -v curl >/dev/null 2>&1; then
  curl -fsSL --connect-timeout 10 --max-time 120 -o "$ARCHIVE" -- {quoted_url}
elif command -v wget >/dev/null 2>&1; then
  wget -q -T 15 -O "$ARCHIVE" -- {quoted_url}
else
  echo "远端缺少 curl 与 wget" >&2
  exit 1
fi
if tar -tzf "$ARCHIVE" | grep -Eq '(^/|^\.\./|/\.\./|/\.\.$)'; then
  echo "插件归档包含非法路径，已拒绝解压" >&2
  exit 1
fi
tar -xzf "$ARCHIVE" -C "$PLUGINS_TMP"
rm -f -- "$ARCHIVE"
{swap}
echo "@@ZF_INSTALLED@@$PLUGINS_DIR"
"#
    )
}

/// 生成在远端工作区源码目录下编译全部 `BUNDLED_NORMAL_PLUGINS` 动态库并原子安装到
/// `$HOME/.zeroflow-server/zf-plugins` 的 POSIX shell 片段（复用外层 `CARGO_TARGET_DIR`）。
pub fn build_plugins_build_steps_shell_snippet() -> String {
    let local_ver = env!("CARGO_PKG_VERSION");
    let plugins_csv = expected_bundled_plugin_names().join(",");
    let swap = plugins_verify_and_atomic_swap_snippet();

    let mut invocations = String::new();
    for (crate_name, plugin_name) in BUNDLED_NORMAL_PLUGINS {
        invocations.push_str(&format!(
            "build_one_plugin {} {}\n",
            posix_shell_quote(crate_name),
            posix_shell_quote(plugin_name)
        ));
    }

    format!(
        r#"HOST_TRIPLE=$(rustc -vV 2>/dev/null | awk '/^host:/{{print $2; exit}}')
if [ -z "$HOST_TRIPLE" ]; then
  echo "无法从 rustc -vV 解析远端目标三元组" >&2
  exit 1
fi
PLUGINS_DIR="$HOME/.zeroflow-server/zf-plugins"
PLUGINS_TMP="$HOME/.zeroflow-server/zf-plugins.new.$$"
PLUGINS_PREV="$HOME/.zeroflow-server/zf-plugins.prev"
mkdir -p -- "$HOME/.zeroflow-server"
rm -rf -- "$PLUGINS_TMP"
mkdir -p -- "$PLUGINS_TMP"
chmod -- 700 "$PLUGINS_TMP"
trap 'rm -rf -- "$PLUGINS_TMP"; if [ ! -d "$PLUGINS_DIR" ] && [ -d "$PLUGINS_PREV" ]; then mv -f -- "$PLUGINS_PREV" "$PLUGINS_DIR" || true; fi' EXIT HUP INT TERM
build_one_plugin() {{
  crate="$1"
  pname="$2"
  echo "[Plugins] 正在编译自带插件 $crate ($pname) [$HOST_TRIPLE]…"
  cargo build --release -p "$crate" --features zpf_export
  stem=$(printf '%s' "$crate" | tr '-' '_')
  case "$HOST_TRIPLE" in
    *apple-darwin*) libfile="lib${{stem}}.dylib" ;;
    *windows*) libfile="${{stem}}.dll" ;;
    *) libfile="lib${{stem}}.so" ;;
  esac
  src_lib="$CARGO_TARGET_DIR/release/$libfile"
  if [ ! -f "$src_lib" ]; then
    echo "未找到编译产物动态库：$src_lib" >&2
    exit 1
  fi
  pdir="$PLUGINS_TMP/$pname"
  mkdir -p -- "$pdir/lib"
  cp -f -- "$src_lib" "$pdir/lib/$libfile"
  chmod -- 755 "$pdir/lib/$libfile"
  src_toml="plugins/$crate/zpf.toml"
  dst_toml="$pdir/zpf.toml"
  tr -d '\r' < "$src_toml" > "$dst_toml"
  if grep -q '^\[runtime\.native\.targets\]' "$dst_toml"; then
    awk -v t="$HOST_TRIPLE" -v l="lib/$libfile" '
      BEGIN {{ in_sec = 0; inserted = 0 }}
      /^\[runtime\.native\.targets\][[:space:]]*$/ {{
        print
        print "\"" t "\" = \"" l "\""
        in_sec = 1
        inserted = 1
        next
      }}
      /^\[/ {{ in_sec = 0 }}
      in_sec && index($0, "\"" t "\"") == 1 {{ next }}
      {{ print }}
      END {{
        if (!inserted) {{
          print ""
          print "[runtime.native.targets]"
          print "\"" t "\" = \"" l "\""
        }}
      }}
    ' "$dst_toml" > "$dst_toml.tmp" && mv -f -- "$dst_toml.tmp" "$dst_toml"
  else
    printf '\n[runtime.native.targets]\n"%s" = "lib/%s"\n' "$HOST_TRIPLE" "$libfile" >> "$dst_toml"
  fi
  chmod -- 644 "$dst_toml"
}}
{invocations}cat > "$PLUGINS_TMP/.bundle-meta" <<EOF
version={local_ver}
target=$HOST_TRIPLE
plugins={plugins_csv}
EOF
chmod -- 644 "$PLUGINS_TMP/.bundle-meta"
{swap}"#
    )
}

/// 生成仅在远端编译自带普通动态插件的完整 POSIX 构建脚本（用于远端已有兼容 `zf` 但缺失/过期插件的场景）。
pub fn build_remote_plugins_only_build_script(install_rustup_first: bool) -> String {
    let rustup_step = if install_rustup_first {
        r#"
if ! command -v cargo >/dev/null 2>&1; then
  echo "[rustup] 远端未安装 Rust 工具链，正在自动安装 minimal rustup..."
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --no-modify-path
  export PATH="$HOME/.cargo/bin:$PATH"
fi
"#
    } else {
        ""
    };
    let build_steps = build_plugins_build_steps_shell_snippet();
    format!(
        r#"
set -e
unset {LOCAL_ZF_ENV_VARS} ZPF_ROOT
export PATH="$HOME/.cargo/bin:$HOME/.local/bin:/usr/local/bin:$PATH"
{rustup_step}
if ! command -v cargo >/dev/null 2>&1; then
  echo "远端未检测到 cargo 工具链" >&2
  exit 127
fi
RUSTC_VER=$(rustc --version 2>/dev/null | awk '{{print $2}}')
RUSTC_MAJOR=$(printf '%s' "$RUSTC_VER" | awk -F. '{{print $1}}')
RUSTC_MINOR=$(printf '%s' "$RUSTC_VER" | awk -F. '{{print $2}}')
if [ -n "$RUSTC_MAJOR" ] && [ -n "$RUSTC_MINOR" ]; then
  if [ "$RUSTC_MAJOR" -eq 1 ] && [ "$RUSTC_MINOR" -lt 94 ]; then
    if command -v rustup >/dev/null 2>&1; then
      echo "[Plugins] 远端 rustc $RUSTC_VER 低于所需版本 (1.94+)，正在自动升级 rustup stable..."
      rustup update stable --no-self-update
      rustup default stable || true
    fi
  fi
fi
cd "$HOME/.zeroflow-server/src/ZeroFlow"
export CARGO_TARGET_DIR="$HOME/.zeroflow-server/build-target"
{build_steps}
echo "@@ZF_INSTALLED@@$PLUGINS_DIR"
"#
    )
}

/// 生成将精确 `.bundle-meta`（含 BLAKE3 指纹）回写到远端 `$HOME/.zeroflow-server/zf-plugins/.bundle-meta` 的脚本。
pub fn build_write_remote_bundle_meta_script(meta_content: &str) -> String {
    let quoted = posix_shell_quote(meta_content);
    format!(
        r#"set -e
unset {LOCAL_ZF_ENV_VARS}
PDIR="$HOME/.zeroflow-server/zf-plugins"
if [ -d "$PDIR" ]; then
  TMP="$PDIR/.bundle-meta.new.$$"
  printf '%s' {quoted} > "$TMP"
  chmod -- 644 "$TMP"
  mv -f -- "$TMP" "$PDIR/.bundle-meta"
fi"#
    )
}

/// 将本机已校验的自带插件包通过 SSH/WSL 压缩流原子上传至远端 `$HOME/.zeroflow-server/zf-plugins`。
pub async fn upload_bundled_plugins_atomic(
    host: &HostRecord,
    data_dir: &Path,
    bundle: &ValidatedLocalPluginsBundle,
    log: &LogCallback,
) -> Result<String> {
    let bundle_c = bundle.clone();
    let tar_bytes = tokio::task::spawn_blocking(move || pack_bundled_plugins_tar(&bundle_c))
        .await
        .map_err(|e| anyhow::anyhow!("打包自带插件任务异常: {e}"))??;

    let mb = tar_bytes.len() as f64 / (1024.0 * 1024.0);
    log(format!(
        "[Plugins] 正在向 {} 上传自带插件包（{} 个插件，{mb:.2} MB，v{} / {}）…",
        host.display_address(),
        BUNDLED_NORMAL_PLUGINS.len(),
        bundle.version,
        bundle.target
    ));

    let script = build_atomic_upload_plugins_script();
    let mut cmd = build_remote_shell_command_compressed(host, data_dir, &script)?;
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().context("启动远端自带插件上传通道失败")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取插件上传 stdin"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取插件上传 stdout"))?;
    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow::anyhow!("无法获取插件上传 stderr"))?;

    let mut stdout_buf = Vec::new();
    let mut stderr_buf = Vec::new();

    let transfer_res = tokio::time::timeout(Duration::from_secs(180), async {
        let write_fut = async {
            let mut err: Option<std::io::Error> = None;
            if let Err(e) = stdin.write_all(&tar_bytes).await {
                err = Some(e);
            } else if let Err(e) = stdin.shutdown().await {
                err = Some(e);
            }
            drop(stdin);
            err
        };
        let (write_err, _out_res, _err_res) = tokio::join!(
            write_fut,
            stdout.read_to_end(&mut stdout_buf),
            stderr.read_to_end(&mut stderr_buf)
        );
        let status = child.wait().await?;
        Ok::<(std::process::ExitStatus, Option<std::io::Error>), std::io::Error>((
            status,
            write_err,
        ))
    })
    .await;

    let (status, write_err) = match transfer_res {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => return Err(e).context("等待远端插件上传进程失败"),
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            bail!("上传远端自带插件超时（180s）");
        }
    };

    let stdout_str = String::from_utf8_lossy(&stdout_buf);
    let stderr_str = String::from_utf8_lossy(&stderr_buf);
    if !status.success() {
        let detail = if !stderr_str.trim().is_empty() {
            stderr_str.trim().to_string()
        } else if let Some(e) = write_err {
            e.to_string()
        } else {
            "未知远端错误".to_string()
        };
        bail!(
            "远端自带插件原子上传失败（exit {:?}）：{detail}",
            status.code()
        );
    }
    if let Some(e) = write_err {
        bail!("上传远端自带插件写入中断：{e}");
    }

    for line in stdout_str.lines() {
        if let Some(p) = line.trim().strip_prefix("@@ZF_PROBE@@PLUGINS_DEPLOYED=") {
            let deployed = p.trim();
            if !deployed.is_empty() {
                log(format!("[Plugins] 自带插件已原子同步就位：{deployed}"));
                return Ok(deployed.to_string());
            }
        }
    }

    Ok("$HOME/.zeroflow-server/zf-plugins".to_string())
}

/// 通过 HTTPS URL 模板在远端直接下载并原子安装预编译自带插件包。
pub async fn download_plugins_from_url_on_remote(
    host: &HostRecord,
    data_dir: &Path,
    url_template: &str,
    os: &str,
    arch: &str,
    target: &str,
    log: &LogCallback,
) -> Result<String> {
    let expanded = url_template
        .replace("{version}", env!("CARGO_PKG_VERSION"))
        .replace("{os}", os)
        .replace("{arch}", arch)
        .replace("{target}", target);
    let url = validate_remote_download_url(&expanded)?;
    log(format!("[Plugins] 尝试从下载地址拉取远端自带插件包：{url}"));

    let script = build_download_plugins_script(&url);
    run_streaming_remote_script(
        host,
        data_dir,
        &script,
        Duration::from_secs(180),
        "[Plugins Download]",
        log,
    )
    .await
}

/// 同步源码到远端并仅编译安装全部自带普通动态插件（复用 `$HOME/.zeroflow-server/build-target`）。
pub async fn sync_and_build_plugins_on_remote(
    host: &HostRecord,
    data_dir: &Path,
    sources: &LocalSourceRoots,
    install_rustup_first: bool,
    log: &LogCallback,
) -> Result<String> {
    log("[Plugins] 正在同步无头源码以在远端编译自带动态插件…".into());
    let zf_r = sources.zeroflow_root.clone();
    let zpf_r = sources.zpf_root.clone();
    let tar_bytes = tokio::task::spawn_blocking(move || pack_headless_source_tar(&zf_r, zpf_r.as_deref()))
        .await
        .map_err(|e| anyhow::anyhow!("打包源码任务异常: {e}"))??;

    upload_source_tar_to_remote(host, data_dir, &tar_bytes, log).await?;
    log("[Plugins] 源码同步完成，开始在远端编译全部自带动态插件（后续同架构主机将复用本机缓存秒装）…".into());

    let build_script = build_remote_plugins_only_build_script(install_rustup_first);
    run_streaming_remote_script(
        host,
        data_dir,
        &build_script,
        Duration::from_secs(900),
        "[Plugins Build]",
        log,
    )
    .await
}

/// 将远端 `$HOME/.zeroflow-server/zf-plugins` 流式回传缓存至本机 `~/.zeroflow/remote-bins/zf-plugins-<os>-<arch>/`，
/// 计算并回写精确 BLAKE3 指纹到本机缓存与远端 `.bundle-meta`，确保后续同架构连接免编译秒装。
pub async fn pull_plugins_to_local_cache(
    host: &HostRecord,
    data_dir: &Path,
    os: &str,
    arch: &str,
    expected_target: Option<&str>,
    log: &LogCallback,
) -> Option<ValidatedLocalPluginsBundle> {
    let cache_dir = expected_local_plugins_dir(data_dir, os, arch);
    if let Some(parent) = cache_dir.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_dir = cache_dir.with_file_name(format!(
        ".zf-plugins-{os}-{arch}.downloading.{}.{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));

    let script = format!(
        r#"set -e
unset {LOCAL_ZF_ENV_VARS}
PDIR="$HOME/.zeroflow-server/zf-plugins"
if [ ! -d "$PDIR" ]; then
  echo "远端插件目录不存在：$PDIR" >&2
  exit 1
fi
tar -cf - -C "$PDIR" ."#
    );

    let Ok(mut cmd) = build_remote_shell_command_compressed(host, data_dir, &script) else {
        return None;
    };
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let Ok(mut child) = cmd.spawn() else {
        return None;
    };
    let mut stdout = child.stdout.take()?;
    let mut stderr = child.stderr.take()?;

    const MAX_STDERR_BYTES: usize = 16 * 1024;
    let pull_res = tokio::time::timeout(Duration::from_secs(180), async {
        let stdout_fut = async move {
            let mut collected = Vec::new();
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = stdout.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                if (collected.len() as u64).saturating_add(n as u64) > MAX_PLUGIN_TAR_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "远端插件包大小超出安全上限",
                    ));
                }
                collected.extend_from_slice(&buf[..n]);
            }
            Ok::<Vec<u8>, std::io::Error>(collected)
        };
        let stderr_fut = async move {
            let mut collected = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match stderr.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => {
                        let remain = MAX_STDERR_BYTES.saturating_sub(collected.len());
                        if remain > 0 {
                            collected.extend_from_slice(&chunk[..remain.min(n)]);
                        }
                    }
                    Err(_) => break,
                }
            }
            collected
        };
        let (stdout_res, err_buf) = tokio::join!(stdout_fut, stderr_fut);
        let status = child.wait().await?;
        let bytes = stdout_res?;
        Ok::<(std::process::ExitStatus, Vec<u8>, Vec<u8>), std::io::Error>((status, bytes, err_buf))
    })
    .await;

    let tar_bytes = match pull_res {
        Ok(Ok((status, bytes, err_buf))) if status.success() && !bytes.is_empty() => {
            let _ = err_buf;
            bytes
        }
        Ok(Ok((status, _, err_buf))) => {
            let detail = String::from_utf8_lossy(&err_buf);
            log(format!(
                "[Plugins Cache] 回传插件缓存失败（exit {:?}）：{}",
                status.code(),
                detail.trim()
            ));
            return None;
        }
        Ok(Err(e)) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            log(format!("[Plugins Cache] 回传插件缓存读写异常：{e}"));
            return None;
        }
        Err(_) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            log("[Plugins Cache] 回传插件缓存超时（180s）".into());
            return None;
        }
    };

    let tmp_for_extract = tmp_dir.clone();
    let os_owned = os.to_string();
    let arch_owned = arch.to_string();
    let target_owned = expected_target.map(ToString::to_string);
    let expected_ver = env!("CARGO_PKG_VERSION").to_string();
    let cache_for_swap = cache_dir.clone();

    let validated = tokio::task::spawn_blocking(move || -> Result<ValidatedLocalPluginsBundle> {
        extract_plugins_tar_safely(&tar_bytes, &tmp_for_extract)?;
        let inspected = inspect_local_bundled_plugins_dir(
            &tmp_for_extract,
            &os_owned,
            &arch_owned,
            target_owned.as_deref(),
            &expected_ver,
            true,
        )?;
        let meta = format_bundle_meta(
            &inspected.version,
            &inspected.target,
            Some(&inspected.fingerprint),
        );
        fs::write(tmp_for_extract.join(".bundle-meta"), meta)?;

        let backup = cache_for_swap.with_file_name(format!(
            ".zf-plugins-{os_owned}-{arch_owned}.old.{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&backup);
        if cache_for_swap.exists() {
            let _ = fs::rename(&cache_for_swap, &backup);
        }
        if let Err(err) = fs::rename(&tmp_for_extract, &cache_for_swap) {
            if backup.exists() {
                let _ = fs::rename(&backup, &cache_for_swap);
            }
            return Err(err.into());
        }
        let _ = fs::remove_dir_all(&backup);
        Ok(ValidatedLocalPluginsBundle {
            dir: cache_for_swap,
            ..inspected
        })
    })
    .await;

    let bundle = match validated {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => {
            let _ = fs::remove_dir_all(&tmp_dir);
            log(format!("[Plugins Cache] 校验或落盘插件缓存失败：{e}"));
            return None;
        }
        Err(e) => {
            let _ = fs::remove_dir_all(&tmp_dir);
            log(format!("[Plugins Cache] 插件缓存任务异常：{e}"));
            return None;
        }
    };

    // 将含精确 BLAKE3 指纹的 .bundle-meta 回写到远端，使下次连接 0 传输秒判 UpToDate
    let meta_content = format_bundle_meta(&bundle.version, &bundle.target, Some(&bundle.fingerprint));
    let _ = write_remote_bundle_meta(host, data_dir, &meta_content).await;

    log(format!(
        "[Plugins Cache] 已回传缓存自带插件至本机 {}（v{} / {}），后续同架构主机将免编译秒装",
        bundle.dir.display(),
        bundle.version,
        bundle.target
    ));
    Some(bundle)
}

async fn write_remote_bundle_meta(host: &HostRecord, data_dir: &Path, meta_content: &str) -> Result<()> {
    let script = build_write_remote_bundle_meta_script(meta_content);
    let mut cmd = build_remote_shell_command(host, data_dir, &script)?;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let _ = tokio::time::timeout(Duration::from_secs(15), cmd.status()).await;
    Ok(())
}

/// Windows 宿主机连接无 `cargo` 的 Linux SSH 时，借用本机 WSL 复用或编译同架构自带插件并回传缓存。
pub async fn try_build_plugins_via_local_wsl_for_linux_ssh(
    data_dir: &Path,
    target_os: &str,
    target_arch: &str,
    expected_target: Option<&str>,
    sources: &LocalSourceRoots,
    log: &LogCallback,
) -> Option<ValidatedLocalPluginsBundle> {
    if target_os != "linux" || !cfg!(windows) {
        return None;
    }
    let (wsl_ok, distros) = tokio::task::spawn_blocking(discover_wsl_distros)
        .await
        .ok()?;
    if !wsl_ok || distros.is_empty() {
        return None;
    }

    let local_ver = env!("CARGO_PKG_VERSION");

    for distro in distros {
        let wsl_host = HostRecord::new_wsl_ad_hoc(&distro.name);
        let Ok(wsl_probe) = probe_remote(&wsl_host, data_dir).await else {
            continue;
        };
        if wsl_probe.os != target_os || wsl_probe.arch != target_arch {
            continue;
        }

        // 若 WSL 已有完整最新同架构插件，直接回传缓存即可
        let plan = evaluate_remote_plugins_sync_plan(&wsl_probe, None, local_ver, false);
        if matches!(plan, PluginsSyncPlan::UpToDate) {
            log(format!(
                "[Plugins] 发现本机 WSL ({}) 已有最新自带插件，正在缓存并准备上传至 SSH 主机…",
                distro.name
            ));
            if let Some(bundle) = pull_plugins_to_local_cache(
                &wsl_host,
                data_dir,
                target_os,
                target_arch,
                expected_target,
                log,
            )
            .await
            {
                return Some(bundle);
            }
        }

        if wsl_probe.has_cargo && wsl_probe.has_tar {
            log(format!(
                "[Plugins] 远端 SSH 缺少 cargo，自动借用本机 WSL ({}) 编译 {target_os}/{target_arch} 自带插件后上传…",
                distro.name
            ));
            if sync_and_build_plugins_on_remote(&wsl_host, data_dir, sources, false, log)
                .await
                .is_ok()
            {
                if let Some(bundle) = pull_plugins_to_local_cache(
                    &wsl_host,
                    data_dir,
                    target_os,
                    target_arch,
                    expected_target,
                    log,
                )
                .await
                {
                    return Some(bundle);
                }
            }
        }
    }

    None
}

/// 统一远端自带插件检查与多级安装/更新入口（供连接与一键升级共同复用）：
/// 1. 校验本机候选目录（缓存 / 随包 / 同平台本机预置 / 开发态交叉产物），过期自动缓存自动清理；
/// 2. 结合远端探活元数据评估是否缺失、版本落后、平台不匹配或内容指纹变化；已是最新则 0 开销直接跳过；
/// 3. 按四级管线同步并原子部署：
///    - 第 1 级：本机有效候选目录流式压缩上传；
///    - 第 2 级：显式 `ZEROFLOW_REMOTE_PLUGINS_DOWNLOAD_URL` HTTPS 下载并回传缓存；
///    - 第 3 级：本机源码树在远端（或 Windows 借用 WSL）编译全部自带动态插件并回传缓存；
///    - 第 4 级：无本地源码（正式发行版）且未禁用自动下载时，从官方 GitHub Release 下载并回传缓存。
pub async fn ensure_remote_bundled_plugins(
    host: &HostRecord,
    data_dir: &Path,
    probe: &ProbeOutcome,
    force_refresh: bool,
    allow_rustup_install: bool,
    mut on_status: impl FnMut(String),
    log: &LogCallback,
) -> PluginsSyncOutcome {
    let local_ver = env!("CARGO_PKG_VERSION");
    let expected_target = resolve_remote_target_triple(probe);
    let data_dir_owned = data_dir.to_path_buf();
    let os_owned = probe.os.clone();
    let arch_owned = probe.arch.clone();
    let target_owned = expected_target.clone();
    let ver_owned = local_ver.to_string();
    let log_for_scan = log.clone();

    // 第 0 步：在阻塞线程池检索并校验本机候选插件包（同时清理过期的自动缓存）
    let local_bundle = tokio::task::spawn_blocking(move || {
        let candidates =
            find_local_bundled_plugins_candidates(&data_dir_owned, &os_owned, &arch_owned);
        for cand in candidates {
            match inspect_local_bundled_plugins_dir(
                &cand.path,
                &os_owned,
                &arch_owned,
                target_owned.as_deref(),
                &ver_owned,
                cand.is_auto_cache,
            ) {
                Ok(valid) => return Some(valid),
                Err(err) => {
                    if cand.is_auto_cache {
                        log_for_scan(format!(
                            "[Plugins] 本机缓存插件包 {} 已过期或不完整（{err}），已自动清理",
                            cand.path.display()
                        ));
                        let _ = fs::remove_dir_all(&cand.path);
                    }
                }
            }
        }
        None
    })
    .await
    .ok()
    .flatten();

    let plan = evaluate_remote_plugins_sync_plan(
        probe,
        local_bundle.as_ref(),
        local_ver,
        force_refresh,
    );

    let reason = match plan {
        PluginsSyncPlan::UpToDate => return PluginsSyncOutcome::UpToDate,
        PluginsSyncPlan::NeedsSync { reason } => reason,
    };

    log(format!("[Plugins] {reason}，开始为远端自动同步自带插件…"));

    // 第 1 级：本机预编译插件包流式原子上传
    if let Some(ref bundle) = local_bundle {
        on_status(format!(
            "正在为远端安装/更新自带插件（v{}，{} 个插件）…",
            bundle.version,
            BUNDLED_NORMAL_PLUGINS.len()
        ));
        match upload_bundled_plugins_atomic(host, data_dir, bundle, log).await {
            Ok(_) => {
                return PluginsSyncOutcome::Updated {
                    summary: format!(
                        "已上传并同步 {} 个自带插件（v{} / {}）",
                        BUNDLED_NORMAL_PLUGINS.len(),
                        bundle.version,
                        bundle.target
                    ),
                };
            }
            Err(err) => {
                log(format!("[Plugins] 上传本机插件包失败：{err}"));
            }
        }
    }

    // 第 2 级：显式环境变量指定 HTTPS 插件下载源
    if let Some(url_tpl) = std::env::var("ZEROFLOW_REMOTE_PLUGINS_DOWNLOAD_URL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        if let Some(ref target) = expected_target {
            on_status("正在从指定源下载并安装远端自带插件…".to_string());
            match download_plugins_from_url_on_remote(
                host,
                data_dir,
                &url_tpl,
                &probe.os,
                &probe.arch,
                target,
                log,
            )
            .await
            {
                Ok(_) => {
                    let _ = pull_plugins_to_local_cache(
                        host,
                        data_dir,
                        &probe.os,
                        &probe.arch,
                        Some(target.as_str()),
                        log,
                    )
                    .await;
                    return PluginsSyncOutcome::Updated {
                        summary: format!(
                            "已从指定源下载并同步 {} 个自带插件（v{local_ver} / {target}）",
                            BUNDLED_NORMAL_PLUGINS.len()
                        ),
                    };
                }
                Err(err) => {
                    log(format!("[Plugins] 从指定地址下载远端自带插件失败：{err}"));
                }
            }
        }
    }

    // 第 3 级：本机源码树（开发态）在远端或本机 WSL 编译全部自带动态插件并回传缓存
    let local_sources = resolve_local_source_roots();
    if let Some(ref sources) = local_sources {
        if probe.has_tar && (probe.has_cargo || (allow_rustup_install && probe.has_curl)) {
            on_status(format!(
                "正在远端（{}/{}）编译并安装自带插件…",
                probe.os, probe.arch
            ));
            match sync_and_build_plugins_on_remote(
                host,
                data_dir,
                sources,
                allow_rustup_install && !probe.has_cargo,
                log,
            )
            .await
            {
                Ok(_) => {
                    let _ = pull_plugins_to_local_cache(
                        host,
                        data_dir,
                        &probe.os,
                        &probe.arch,
                        expected_target.as_deref(),
                        log,
                    )
                    .await;
                    return PluginsSyncOutcome::Updated {
                        summary: format!(
                            "已在远端编译并同步 {} 个自带插件（v{local_ver}）",
                            BUNDLED_NORMAL_PLUGINS.len()
                        ),
                    };
                }
                Err(err) => {
                    log(format!("[Plugins] 远端源码编译自带插件失败：{err}"));
                }
            }
        } else if host.kind == HostKind::Ssh && probe.os == "linux" && cfg!(windows) {
            on_status(format!(
                "正在借用本机 WSL 编译 {}/{} 自带插件并上传…",
                probe.os, probe.arch
            ));
            if let Some(bundle) = try_build_plugins_via_local_wsl_for_linux_ssh(
                data_dir,
                &probe.os,
                &probe.arch,
                expected_target.as_deref(),
                sources,
                log,
            )
            .await
            {
                match upload_bundled_plugins_atomic(host, data_dir, &bundle, log).await {
                    Ok(_) => {
                        return PluginsSyncOutcome::Updated {
                            summary: format!(
                                "已借用本机 WSL 编译并同步 {} 个自带插件（v{} / {}）",
                                BUNDLED_NORMAL_PLUGINS.len(),
                                bundle.version,
                                bundle.target
                            ),
                        };
                    }
                    Err(err) => {
                        log(format!("[Plugins] 上传 WSL 构建的自带插件失败：{err}"));
                    }
                }
            }
        }
    }

    // 第 4 级：无本机源码（正式发行版安装态）时，从官方 GitHub Release 下载对应平台预编译插件包并缓存
    let disable_auto_dl = std::env::var("ZEROFLOW_REMOTE_DISABLE_AUTO_DOWNLOAD")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE"));
    if local_sources.is_none() && !disable_auto_dl && probe.has_curl && probe.has_tar {
        if let Some(ref target) = expected_target {
            on_status(format!(
                "正在从官方发行版下载远端自带插件（v{local_ver} / {target}）…"
            ));
            match download_plugins_from_url_on_remote(
                host,
                data_dir,
                DEFAULT_GITHUB_PLUGINS_URL_TEMPLATE,
                &probe.os,
                &probe.arch,
                target,
                log,
            )
            .await
            {
                Ok(_) => {
                    let _ = pull_plugins_to_local_cache(
                        host,
                        data_dir,
                        &probe.os,
                        &probe.arch,
                        Some(target.as_str()),
                        log,
                    )
                    .await;
                    return PluginsSyncOutcome::Updated {
                        summary: format!(
                            "已从官方发行版下载并同步 {} 个自带插件（v{local_ver} / {target}）",
                            BUNDLED_NORMAL_PLUGINS.len()
                        ),
                    };
                }
                Err(err) => {
                    log(format!("[Plugins] 从官方发行版下载远端自带插件失败：{err}"));
                }
            }
        }
    }

    let expected_cache = expected_local_plugins_dir(data_dir, &probe.os, &probe.arch);
    PluginsSyncOutcome::SkippedWarning {
        reason: format!(
            "未能自动同步远端（{}/{}）自带插件（{reason}）；可将对应平台插件目录放入 {} 或配置 ZEROFLOW_REMOTE_PLUGINS_DOWNLOAD_URL",
            probe.os,
            probe.arch,
            expected_cache.display()
        ),
    }
}

/// 供 `deployer` 在 WSL 同架构复用/构建成功后一并缓存并返回自带插件，避免重复探测。
pub(crate) async fn sync_wsl_plugins_to_local_cache_if_needed(
    wsl_host: &HostRecord,
    wsl_probe: &ProbeOutcome,
    data_dir: &Path,
    target_os: &str,
    target_arch: &str,
    log: &LogCallback,
) -> Option<ValidatedLocalPluginsBundle> {
    let _ = deployer::validate_remote_binary_path(None);
    let target = resolve_remote_target_triple(wsl_probe);
    pull_plugins_to_local_cache(
        wsl_host,
        data_dir,
        target_os,
        target_arch,
        target.as_deref(),
        log,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_probe() -> ProbeOutcome {
        ProbeOutcome {
            os: "linux".into(),
            arch: "x86_64".into(),
            hostname: "dev-box".into(),
            username: "ubuntu".into(),
            home_dir: "/home/ubuntu".into(),
            zf_binary: Some("/home/ubuntu/.zeroflow-server/bin/zf".into()),
            zf_version: Some(env!("CARGO_PKG_VERSION").into()),
            zf_protocol: Some(2),
            zf_build_id: None,
            zf_target: Some("x86_64-unknown-linux-gnu".into()),
            supports_attach: true,
            daemon_running: false,
            daemon_pid: None,
            binary_path: Some("/home/ubuntu/.zeroflow-server/bin/zf".into()),
            has_prev_backup: false,
            remote_plugins_dir: Some("/home/ubuntu/.zeroflow-server/zf-plugins".into()),
            remote_plugins_version: Some(env!("CARGO_PKG_VERSION").into()),
            remote_plugins_fingerprint: Some("fp-match".into()),
            remote_plugins_target: Some("x86_64-unknown-linux-gnu".into()),
            remote_plugins_names: expected_bundled_plugin_names()
                .into_iter()
                .map(ToString::to_string)
                .collect(),
            has_cargo: true,
            has_tar: true,
            has_curl: true,
            has_cc: true,
            checked_paths: Vec::new(),
            raw_logs: Vec::new(),
        }
    }

    fn write_complete_fake_plugins_bundle(
        root: &Path,
        version: &str,
        triple: &str,
        lib_bytes: &[u8],
    ) {
        for (crate_name, plugin_name) in BUNDLED_NORMAL_PLUGINS {
            let pdir = root.join(plugin_name);
            let lib_dir = pdir.join("lib");
            fs::create_dir_all(&lib_dir).unwrap();
            let stem = crate_name.replace('-', "_");
            let lib_file = if triple.contains("apple-darwin") {
                format!("lib{stem}.dylib")
            } else if triple.contains("windows") {
                format!("{stem}.dll")
            } else {
                format!("lib{stem}.so")
            };
            fs::write(lib_dir.join(&lib_file), lib_bytes).unwrap();
            let manifest = format!(
                r#"schema = 1

[plugin]
name = "{plugin_name}"
version = "{version}"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[runtime.native.targets]
"{triple}" = "lib/{lib_file}"
"#
            );
            fs::write(pdir.join("zpf.toml"), manifest).unwrap();
        }
    }

    #[test]
    fn bundled_normal_plugins_matches_workspace_plugins_directory() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let plugins_root = manifest_dir
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("plugins");
        let core = ["zf-hook-builtin", "zf-vcs-git", "zf-checker-builtin"];

        let mut disk_crates: Vec<String> = fs::read_dir(&plugins_root)
            .unwrap()
            .flatten()
            .filter_map(|ent| {
                let p = ent.path();
                if !p.is_dir() || !p.join("Cargo.toml").is_file() || !p.join("zpf.toml").is_file() {
                    return None;
                }
                let name = p.file_name()?.to_str()?.to_string();
                if core.contains(&name.as_str()) {
                    return None;
                }
                Some(name)
            })
            .collect();
        disk_crates.sort();

        let compiled_crates: Vec<String> = BUNDLED_NORMAL_PLUGINS
            .iter()
            .map(|(c, _)| (*c).to_string())
            .collect();

        assert!(!compiled_crates.is_empty(), "应至少扫描到一个自带普通插件");
        assert_eq!(
            compiled_crates, disk_crates,
            "编译期扫描的 BUNDLED_NORMAL_PLUGINS 必须与 plugins/ 目录严格一致"
        );
    }

    #[test]
    fn evaluate_sync_plan_detects_missing_outdated_mismatch_fingerprint_and_up_to_date() {
        let ver = env!("CARGO_PKG_VERSION");
        let fake_bundle = ValidatedLocalPluginsBundle {
            dir: PathBuf::from("/tmp/zf-plugins"),
            version: ver.to_string(),
            target: "x86_64-unknown-linux-gnu".to_string(),
            fingerprint: "fp-match".to_string(),
            is_auto_cache: true,
        };

        // 1. 完整、版本与指纹全匹配 -> UpToDate（0 开销跳过）
        let probe = make_probe();
        assert_eq!(
            evaluate_remote_plugins_sync_plan(&probe, Some(&fake_bundle), ver, false),
            PluginsSyncPlan::UpToDate
        );

        // 2. 强制刷新模式 -> NeedsSync
        assert!(matches!(
            evaluate_remote_plugins_sync_plan(&probe, Some(&fake_bundle), ver, true),
            PluginsSyncPlan::NeedsSync { .. }
        ));

        // 3. 远端插件目录不存在 -> NeedsSync
        let mut no_dir = make_probe();
        no_dir.remote_plugins_dir = None;
        no_dir.remote_plugins_names.clear();
        assert!(matches!(
            evaluate_remote_plugins_sync_plan(&no_dir, Some(&fake_bundle), ver, false),
            PluginsSyncPlan::NeedsSync { reason } if reason.contains("尚未安装")
        ));

        // 4. 远端缺少任一新增自带插件 -> NeedsSync
        let mut missing_one = make_probe();
        let removed = missing_one.remote_plugins_names.pop().unwrap();
        assert!(matches!(
            evaluate_remote_plugins_sync_plan(&missing_one, Some(&fake_bundle), ver, false),
            PluginsSyncPlan::NeedsSync { reason } if reason.contains(&removed)
        ));

        // 5. 远端插件版本落后 -> NeedsSync
        let mut old_ver = make_probe();
        old_ver.remote_plugins_version = Some("0.1.0".into());
        assert!(matches!(
            evaluate_remote_plugins_sync_plan(&old_ver, None, ver, false),
            PluginsSyncPlan::NeedsSync { reason } if reason.contains("落后")
        ));

        // 6. 远端插件目标平台与远端 zf 不一致 -> NeedsSync
        let mut wrong_tgt = make_probe();
        wrong_tgt.remote_plugins_target = Some("x86_64-unknown-linux-musl".into());
        assert!(matches!(
            evaluate_remote_plugins_sync_plan(&wrong_tgt, None, ver, false),
            PluginsSyncPlan::NeedsSync { reason } if reason.contains("目标平台")
        ));

        // 7. 版本一致但本机内容指纹变更（开发态重编插件）-> NeedsSync
        let mut changed_fp = fake_bundle.clone();
        changed_fp.fingerprint = "fp-new-build".into();
        assert!(matches!(
            evaluate_remote_plugins_sync_plan(&probe, Some(&changed_fp), ver, false),
            PluginsSyncPlan::NeedsSync { reason } if reason.contains("指纹")
        ));
    }

    #[test]
    fn inspect_pack_and_safe_extract_roundtrip_and_reject_tampering() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src-plugins");
        let ver = env!("CARGO_PKG_VERSION");
        let triple = "x86_64-unknown-linux-gnu";
        write_complete_fake_plugins_bundle(&src_dir, ver, triple, b"elf-shared-lib-v1");

        // 1. 合法包通过校验
        let valid = inspect_local_bundled_plugins_dir(
            &src_dir,
            "linux",
            "x86_64",
            Some(triple),
            ver,
            true,
        )
        .expect("完整插件包应通过校验");
        assert_eq!(valid.version, ver);
        assert_eq!(valid.target, triple);
        assert!(!valid.fingerprint.is_empty());

        // 2. 错误平台 / 错误版本均被拒绝
        assert!(inspect_local_bundled_plugins_dir(
            &src_dir,
            "macos",
            "aarch64",
            Some("aarch64-apple-darwin"),
            ver,
            true,
        )
        .is_err());
        assert!(inspect_local_bundled_plugins_dir(
            &src_dir,
            "linux",
            "x86_64",
            Some(triple),
            "9.9.9",
            true,
        )
        .is_err());

        // 3. 打包 -> 安全解包往返后指纹严格一致
        let tar_bytes = pack_bundled_plugins_tar(&valid).unwrap();
        let dst_dir = tmp.path().join("extracted");
        extract_plugins_tar_safely(&tar_bytes, &dst_dir).unwrap();
        let re_inspected = inspect_local_bundled_plugins_dir(
            &dst_dir,
            "linux",
            "x86_64",
            Some(triple),
            ver,
            true,
        )
        .unwrap();
        assert_eq!(re_inspected.fingerprint, valid.fingerprint);
        assert!(dst_dir.join(".bundle-meta").is_file());

        // 4. 构造含路径穿越的恶意 tar 必须被安全解包拒绝
        let mut evil_builder = tar::Builder::new(Vec::new());
        let mut hdr = tar::Header::new_gnu();
        hdr.set_size(4);
        hdr.set_mode(0o644);
        hdr.set_entry_type(tar::EntryType::Regular);
        // 使用原始字节绕过 tar::Builder 路径保护
        let raw_name = b"../evil.txt";
        hdr.as_gnu_mut().unwrap().name[..raw_name.len()].copy_from_slice(raw_name);
        hdr.set_cksum();
        evil_builder.append(&hdr, &b"evil"[..]).unwrap();
        let evil_bytes = evil_builder.into_inner().unwrap();
        let evil_dst = tmp.path().join("evil-dst");
        assert!(
            extract_plugins_tar_safely(&evil_bytes, &evil_dst).is_err(),
            "包含 .. 路径穿越的归档必须被拒绝"
        );
    }

    #[test]
    fn remote_plugins_scripts_enforce_atomic_swap_security_and_target_injection() {
        let upload_script = build_atomic_upload_plugins_script();
        assert!(upload_script.contains("ZEROFLOW_BUNDLED_PLUGINS_DIR"));
        assert!(upload_script.contains("PLUGINS_PREV"));
        assert!(upload_script.contains("find \"$PLUGINS_TMP\" -type l"));
        assert!(upload_script.contains("mv -f -- \"$PLUGINS_TMP\" \"$PLUGINS_DIR\""));
        assert!(upload_script.contains("EXIT HUP INT TERM"));

        let dl_script = build_download_plugins_script("https://example.com/zf-plugins.tar.gz");
        assert!(dl_script.contains("curl -fsSL --connect-timeout 10 --max-time 120 -o \"$ARCHIVE\" -- 'https://example.com/zf-plugins.tar.gz'"));
        assert!(dl_script.contains("tar -tzf \"$ARCHIVE\" | grep -Eq"));
        assert!(dl_script.contains("tar -xzf \"$ARCHIVE\" -C \"$PLUGINS_TMP\""));

        let build_script = build_remote_plugins_only_build_script(false);
        assert!(build_script.contains("cargo build --release -p \"$crate\" --features zpf_export"));
        assert!(build_script.contains("[runtime.native.targets]"));
        for (crate_name, plugin_name) in BUNDLED_NORMAL_PLUGINS {
            assert!(
                build_script.contains(crate_name) && build_script.contains(plugin_name),
                "构建脚本必须包含自带插件 {crate_name} ({plugin_name})"
            );
        }

        // 若本机具备 POSIX sh（Unix 或 Windows WSL），对所有生成的远端脚本执行真实 `sh -n` 语法校验
        let host = HostRecord::sample_ssh("syntax-check", "10.0.0.5");
        let scripts: Vec<(&str, String)> = vec![
            ("probe_remote", crate::ssh_wsl::build_probe_remote_script(None).unwrap()),
            (
                "remote_attach",
                crate::ssh_wsl::build_remote_attach_script(&host, "/opt/zf/bin/zf"),
            ),
            (
                "daemon_restart",
                crate::manager::build_remote_daemon_restart_script(
                    &host,
                    "$HOME/.zeroflow-server/bin/zf",
                )
                .unwrap(),
            ),
            ("upload_plugins", upload_script),
            ("download_plugins", dl_script),
            ("build_plugins_only", build_script),
            (
                "write_bundle_meta",
                build_write_remote_bundle_meta_script("version=0.5.6\ntarget=x86_64-unknown-linux-gnu\n"),
            ),
        ];

        for (label, script) in scripts {
            let normalized = script.replace('\r', "");
            #[cfg(unix)]
            let out = std::process::Command::new("sh")
                .args(["-n", "-c", &normalized])
                .output()
                .ok();
            #[cfg(windows)]
            let out = {
                use std::os::windows::process::CommandExt;
                std::process::Command::new("wsl.exe")
                    .creation_flags(zf_vault::proc::CREATE_NO_WINDOW)
                    .args(["--exec", "sh", "-n", "-c", &normalized])
                    .output()
                    .ok()
                    .filter(|o| {
                        // 无可用 WSL 发行版时 wsl.exe 输出引导信息而非语法错误，按环境不可用跳过
                        o.status.success()
                            || String::from_utf8_lossy(&o.stderr).contains("Syntax error")
                            || String::from_utf8_lossy(&o.stderr).contains("sh:")
                    })
            };
            if let Some(output) = out {
                assert!(
                    output.status.success(),
                    "远端 POSIX 脚本 `{label}` 未通过真实 `sh -n` 语法校验：{}",
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn atomic_upload_plugins_script_executes_and_rolls_back_safely_in_sh() {
        use std::io::Write;
        use std::process::Command as StdCommand;

        let tmp = tempfile::tempdir().unwrap();
        let fake_home = tmp.path().join("home");
        fs::create_dir_all(&fake_home).unwrap();
        let ver = env!("CARGO_PKG_VERSION");
        let triple = "x86_64-unknown-linux-gnu";

        // 1. 生成合法完整插件包并执行原子上传脚本
        let src_v1 = tmp.path().join("src-v1");
        write_complete_fake_plugins_bundle(&src_v1, ver, triple, b"lib-v1");
        let bundle_v1 = inspect_local_bundled_plugins_dir(
            &src_v1,
            "linux",
            "x86_64",
            Some(triple),
            ver,
            false,
        )
        .unwrap();
        let tar_v1 = pack_bundled_plugins_tar(&bundle_v1).unwrap();

        let upload_script = build_atomic_upload_plugins_script();
        let mut child1 = StdCommand::new("sh")
            .args(["-c", &upload_script])
            .env("HOME", &fake_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child1.stdin.take().unwrap().write_all(&tar_v1).unwrap();
        let out1 = child1.wait_with_output().unwrap();
        assert!(
            out1.status.success(),
            "首次原子上传应成功: {}",
            String::from_utf8_lossy(&out1.stderr)
        );
        let deployed_dir = fake_home.join(".zeroflow-server").join("zf-plugins");
        assert!(deployed_dir.join(".bundle-meta").is_file());
        assert_eq!(
            inspect_local_bundled_plugins_dir(&deployed_dir, "linux", "x86_64", Some(triple), ver, false)
                .unwrap()
                .fingerprint,
            bundle_v1.fingerprint
        );

        // 2. 尝试上传缺失插件的不完整归档必须失败，且完好保留旧版 v1 插件目录
        let mut bad_builder = tar::Builder::new(Vec::new());
        append_tar_bytes(&mut bad_builder, "incomplete/zpf.toml", b"[plugin]\nname=\"x\"\n", 0o644)
            .unwrap();
        let bad_tar = bad_builder.into_inner().unwrap();
        let mut child_bad = StdCommand::new("sh")
            .args(["-c", &upload_script])
            .env("HOME", &fake_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child_bad.stdin.take().unwrap().write_all(&bad_tar).unwrap();
        let out_bad = child_bad.wait_with_output().unwrap();
        assert!(!out_bad.status.success(), "不完整归档必须被原子上传脚本拦截");
        assert_eq!(
            inspect_local_bundled_plugins_dir(&deployed_dir, "linux", "x86_64", Some(triple), ver, false)
                .unwrap()
                .fingerprint,
            bundle_v1.fingerprint,
            "上传失败时不得破坏既有插件目录"
        );

        // 3. 上传新版 v2 必须原子覆盖并更新指纹
        let src_v2 = tmp.path().join("src-v2");
        write_complete_fake_plugins_bundle(&src_v2, ver, triple, b"lib-v2-updated");
        let bundle_v2 = inspect_local_bundled_plugins_dir(
            &src_v2,
            "linux",
            "x86_64",
            Some(triple),
            ver,
            false,
        )
        .unwrap();
        assert_ne!(bundle_v1.fingerprint, bundle_v2.fingerprint);
        let tar_v2 = pack_bundled_plugins_tar(&bundle_v2).unwrap();
        let mut child2 = StdCommand::new("sh")
            .args(["-c", &upload_script])
            .env("HOME", &fake_home)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child2.stdin.take().unwrap().write_all(&tar_v2).unwrap();
        let out2 = child2.wait_with_output().unwrap();
        assert!(
            out2.status.success(),
            "新版原子更新应成功: {}",
            String::from_utf8_lossy(&out2.stderr)
        );
        assert_eq!(
            inspect_local_bundled_plugins_dir(&deployed_dir, "linux", "x86_64", Some(triple), ver, false)
                .unwrap()
                .fingerprint,
            bundle_v2.fingerprint
        );
    }
}

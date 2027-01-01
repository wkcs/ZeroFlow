//! `zpf-installer` 与 `zf-host` 之间的结构化桥接层：
//! 提供跨 `zf-workbench` / `zf-cli` / Tauri 复用的安装请求与审批响应 DTO、
//! 安装来源 Spec 规范化、TOML→JSON 无损映射、可选信任库加载与锁文件匹配辅助函数。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use zpf_installer::{LockedPluginEntry, PluginsLockFile};
use zpf_kernel::manifest::LoaderKind;
use zpf_kernel::security::{SecurityMode, SecurityPolicy, TrustLevel};
use zpf_pack::TrustStore;

use crate::zpf_host::{
    compute_plugin_dir_fingerprint, derive_local_origin, is_official_publisher_manifest,
    DiscoveredDynamicPlugin, PluginDescriptor, ZF_PUBLISHER,
};

const LOCK_FILE_NAME: &str = "plugins.lock.json";

/// 已知的安装来源协议前缀（匹配后原样保留，不再追加 `dir:`）。
const KNOWN_SPEC_PREFIXES: &[&str] = &[
    "npm:",
    "npm+",
    "cargo:",
    "cargo+",
    "github:",
    "zpk:",
    "dir:",
    "http://",
    "https://",
];

/// 统一插件安装请求（供 `zf-workbench` / `zf-cli` / Tauri 共享）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InstallPluginRequest {
    pub spec: String,
    #[serde(default)]
    pub approve_permissions: bool,
    #[serde(default)]
    pub confirm_cargo_build: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_store_path: Option<PathBuf>,
}

/// 统一插件安装结果（包含权限审批与 Cargo 编译期风险确认的结构化暂停态）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InstallPluginOutcome {
    Installed {
        plugin: PluginDescriptor,
        locked_origin: String,
    },
    PermissionApprovalRequired {
        plugin_name: String,
        origin: String,
        permissions: serde_json::Value,
    },
    CargoBuildConfirmationRequired {
        crate_name: String,
        reasons: Vec<String>,
    },
}

/// 判断去除首尾空白后的字符串是否符合允许自动规范化为 `dir:` 的本地路径形态。
fn is_local_filesystem_path(trimmed: &str) -> bool {
    // Unix 绝对/相对路径或 Windows UNC 路径
    if trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
        || trimmed.starts_with(r"\\")
    {
        return true;
    }
    // Windows 盘符路径（如 `C:\...` 或 `C:/...`）
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    // 其余情形：仅当首个路径分隔符之前不含 `:` 时视为普通相对路径，
    // 从而拒绝 `ftp://`、`file:///`、`git://`、`ssh://`、`HTTPS://`、`NPM:...` 等未知或大写协议。
    let before_sep = trimmed
        .split(['/', '\\'])
        .next()
        .unwrap_or(trimmed);
    !before_sep.contains(':')
}

/// 规范化安装来源 Spec：
/// - 拒绝空串、纯空白及任何控制字符（`\0`、`\r`、`\n` 等）；
/// - 合法小写已知前缀（`npm:`、`npm+`、`cargo:`、`cargo+`、`github:`、`zpk:`、`dir:`、`http://`、`https://`）
///   原样保留（且 `dir:` 路径不得为空）；
/// - 真正的本地路径（Unix `/...`、`./...`、`../...`、Windows 盘符/UNC 或无协议冒号的相对路径）
///   统一规范化为 `dir:<trimmed>`；
/// - 其余未知或大写协议（如 `ftp://`、`file:///`、`HTTPS://`、`NPM:...`）直接拒收。
pub fn normalize_install_spec(raw: &str) -> Result<String> {
    if raw.chars().any(char::is_control) {
        bail!("安装来源 Spec 禁止包含控制字符");
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("安装来源 Spec 不能为空");
    }
    if KNOWN_SPEC_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        if let Some(rest) = trimmed.strip_prefix("dir:") {
            if rest.trim().is_empty() {
                bail!("`dir:` 安装路径不能为空");
            }
        }
        return Ok(trimmed.to_string());
    }
    if is_local_filesystem_path(trimmed) {
        return Ok(format!("dir:{trimmed}"));
    }
    bail!(
        "不支持的安装来源协议 `{trimmed}`（仅支持小写 npm:、npm+、cargo:、cargo+、github:、zpk:、dir:、http://、https:// 或本地路径）"
    )
}

/// 将 `toml::Value` 无损映射为 `serde_json::Value`。
fn toml_value_to_json(value: &toml::Value) -> serde_json::Value {
    match value {
        toml::Value::String(s) => serde_json::Value::String(s.clone()),
        toml::Value::Integer(i) => serde_json::Value::Number((*i).into()),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(f.to_string())),
        toml::Value::Boolean(b) => serde_json::Value::Bool(*b),
        toml::Value::Datetime(dt) => serde_json::Value::String(dt.to_string()),
        toml::Value::Array(arr) => {
            serde_json::Value::Array(arr.iter().map(toml_value_to_json).collect())
        }
        toml::Value::Table(tbl) => toml_table_to_json(tbl),
    }
}

/// 将 `toml::Table` 无损映射为 `serde_json::Value::Object`。
pub fn toml_table_to_json(table: &toml::Table) -> serde_json::Value {
    let mut map = serde_json::Map::with_capacity(table.len());
    for (k, v) in table {
        map.insert(k.clone(), toml_value_to_json(v));
    }
    serde_json::Value::Object(map)
}

/// 加载可选的外部信任库；一旦显式传入路径，文件缺失或损坏时一律 fail-closed 报错。
pub fn load_optional_trust_store(path: Option<&Path>) -> Result<Option<TrustStore>> {
    let Some(p) = path else {
        return Ok(None);
    };
    if p.as_os_str().is_empty() {
        bail!("显式传入的 TrustStore 路径不能为空");
    }
    let store = TrustStore::from_file(p)
        .map_err(|e| anyhow::anyhow!("加载 TrustStore 信任库 `{}` 失败: {e}", p.display()))?;
    Ok(Some(store))
}

/// 返回插件目录下的统一锁文件路径 `<plugins_dir>/plugins.lock.json`。
pub(crate) fn plugins_lock_path(plugins_dir: &Path) -> PathBuf {
    plugins_dir.join(LOCK_FILE_NAME)
}

/// 读取 `<plugins_dir>/plugins.lock.json`；不存在时返回空锁，损坏或非法时 fail-closed 返回错误。
pub(crate) fn load_plugins_lock(plugins_dir: &Path) -> Result<PluginsLockFile> {
    let path = plugins_lock_path(plugins_dir);
    PluginsLockFile::load_or_default(&path)
        .with_context(|| format!("读取插件锁文件 `{}` 失败", path.display()))
}

/// 判断 `rel` 是否为纯相对 `Normal` 组件路径（避免与异常锁记录误匹配或越界备份）。
pub(crate) fn is_safe_rel_subpath(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\0')
        && !rel.contains('\\')
        // 先检查原始分段，避免 components 折叠空段或点段。所有平台都拒绝盘符。
        && rel.split('/').all(|part| {
            let bytes = part.as_bytes();
            !matches!(part, "" | "." | "..")
                && !(bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':')
        })
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// 原子读取锁文件原文快照（不存在返回 `Ok(None)`；符号链接或非普通文件 fail-closed 报错）。
pub(crate) fn read_plugins_lock_snapshot(plugins_dir: &Path) -> Result<Option<Vec<u8>>> {
    let path = plugins_lock_path(plugins_dir);
    let meta = match fs::symlink_metadata(&path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("读取锁文件元数据 `{}` 失败", path.display())),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        bail!("锁文件路径 `{}` 不是普通文件（拒绝符号链接或目录）", path.display());
    }
    let bytes = fs::read(&path).with_context(|| format!("读取锁文件快照 `{}` 失败", path.display()))?;
    Ok(Some(bytes))
}

/// 原子恢复或删除 `plugins.lock.json` 快照。
pub(crate) fn restore_plugins_lock_snapshot(
    plugins_dir: &Path,
    prev_bytes: Option<&[u8]>,
) -> Result<()> {
    let path = plugins_lock_path(plugins_dir);
    match prev_bytes {
        Some(bytes) => {
            fs::create_dir_all(plugins_dir)
                .with_context(|| format!("创建插件目录 `{}` 失败", plugins_dir.display()))?;
            let tmp_path = plugins_dir.join(format!(
                ".plugins.lock.json.rollback.{}",
                uuid::Uuid::new_v4()
            ));
            fs::write(&tmp_path, bytes)
                .with_context(|| format!("写入锁文件回滚临时文件 `{}` 失败", tmp_path.display()))?;
            if let Err(err) = fs::rename(&tmp_path, &path) {
                let _ = fs::remove_file(&tmp_path);
                return Err(err).with_context(|| format!("原子恢复锁文件 `{}` 失败", path.display()));
            }
            Ok(())
        }
        None => {
            if let Ok(meta) = fs::symlink_metadata(&path) {
                if !meta.is_dir() {
                    fs::remove_file(&path)
                        .with_context(|| format!("清理新建锁文件 `{}` 失败", path.display()))?;
                }
            }
            Ok(())
        }
    }
}

/// 经锁一致性校验与安全策略向下钳制后允许使用的信任等级与来源身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClampedLockTrust {
    pub trust_level: TrustLevel,
    pub origin: String,
    pub downgraded_reason: Option<String>,
}

/// 严格校验锁记录与磁盘插件清单一致性，并防止未签名 `plugins.lock.json` 被篡改提权：
/// - 强制校验 `lock_key == entry.origin`、`entry.name == discovered.name`、
///   `entry.version == discovered.version`、`entry.loader == discovered.manifest.runtime.loader.as_str()`；
/// - 硬拒 `TrustLevel::Core`（锁文件永不允许记录或授予 `Core`）；
/// - 对 `TrustLevel::Verified`：仅当非 `Strict`、官方 `zf.*` `native` 且严格命中内存只读
///   `bundled_official_hashes` 时保留 `Verified`（并强制 `origin = ZF_PUBLISHER`）；
///   其余情况在 `Strict` 下 fail-closed 拒载，在 `Permissive`/`Dev` 下向下钳制并覆写为 `derive_local_origin(&discovered.dir)`；
/// - 对 `TrustLevel::Community`/`TrustLevel::Dev`：`Strict` 下拒载；`Permissive` 下 `Dev` 钳制为 `Community`；
///   且任何非 `local:` 的未验证 `origin` 一律覆写为 `derive_local_origin(&discovered.dir)`，防止冒用企业豁免前缀。
pub(crate) fn validate_and_clamp_locked_entry(
    lock_key: &str,
    entry: &LockedPluginEntry,
    discovered: &DiscoveredDynamicPlugin,
    policy: &SecurityPolicy,
    bundled_official_hashes: &BTreeMap<String, String>,
) -> Result<ClampedLockTrust> {
    if lock_key != entry.origin {
        bail!(
            "锁记录键 `{lock_key}` 与条目 origin `{}` 不一致（疑似锁文件被篡改）",
            entry.origin
        );
    }
    if entry.name != discovered.name {
        bail!(
            "锁记录名称 `{}` 与插件清单名称 `{}` 不一致（疑似锁文件被篡改）",
            entry.name,
            discovered.name
        );
    }
    if entry.version != discovered.version {
        bail!(
            "锁记录版本 `{}` 与插件清单版本 `{}` 不一致（疑似锁文件被篡改）",
            entry.version,
            discovered.version
        );
    }
    let manifest_loader = discovered.manifest.runtime.loader.as_str();
    if entry.loader != manifest_loader {
        bail!(
            "锁记录加载器 `{}` 与插件清单加载器 `{manifest_loader}` 不一致（疑似锁文件被篡改）",
            entry.loader
        );
    }
    if entry.trust_level == TrustLevel::Core {
        bail!(
            "锁文件禁止记录或授予 Core 信任等级（插件 `{}`）",
            entry.name
        );
    }

    let safe_local_origin = derive_local_origin(&discovered.dir);
    match entry.trust_level {
        TrustLevel::Core => unreachable!(),
        TrustLevel::Verified => {
            let matches_bundled_anchor = policy.mode != SecurityMode::Strict
                && discovered.manifest.runtime.loader == LoaderKind::Native
                && is_official_publisher_manifest(&discovered.manifest)
                && bundled_official_hashes
                    .get(&discovered.name)
                    .is_some_and(|expected_fp| {
                        compute_plugin_dir_fingerprint(&discovered.dir)
                            .is_ok_and(|actual_fp| &actual_fp == expected_fp)
                    });
            if matches_bundled_anchor {
                return Ok(ClampedLockTrust {
                    trust_level: TrustLevel::Verified,
                    origin: ZF_PUBLISHER.to_string(),
                    downgraded_reason: None,
                });
            }
            match policy.mode {
                SecurityMode::Strict => bail!(
                    "锁记录声称 Verified 但缺少可信签名验证锚，strict 模式拒绝加载插件 `{}`",
                    entry.name
                ),
                SecurityMode::Permissive => Ok(ClampedLockTrust {
                    trust_level: TrustLevel::Community,
                    origin: safe_local_origin,
                    downgraded_reason: Some(
                        "锁记录声称 Verified 但缺少可信签名验证锚，已钳制为 community".into(),
                    ),
                }),
                SecurityMode::Dev => Ok(ClampedLockTrust {
                    trust_level: TrustLevel::Dev,
                    origin: safe_local_origin,
                    downgraded_reason: Some(
                        "锁记录声称 Verified 但缺少可信签名验证锚，已钳制为 dev".into(),
                    ),
                }),
            }
        }
        TrustLevel::Community | TrustLevel::Dev => match policy.mode {
            SecurityMode::Strict => bail!(
                "strict 模式拒绝加载未获可信签名验证锚的插件 `{}`",
                entry.name
            ),
            SecurityMode::Permissive => {
                let downgraded = entry.trust_level == TrustLevel::Dev;
                let origin = if !downgraded && entry.origin.starts_with("local:") {
                    entry.origin.clone()
                } else {
                    safe_local_origin
                };
                Ok(ClampedLockTrust {
                    trust_level: TrustLevel::Community,
                    origin,
                    downgraded_reason: downgraded.then(|| {
                        "permissive 模式拒绝从锁文件授予 dev 信任等级，已钳制为 community".into()
                    }),
                })
            }
            SecurityMode::Dev => {
                let origin = if entry.origin.starts_with("local:") {
                    entry.origin.clone()
                } else {
                    safe_local_origin
                };
                Ok(ClampedLockTrust {
                    trust_level: entry.trust_level,
                    origin,
                    downgraded_reason: None,
                })
            }
        },
    }
}

/// 在锁文件中按安装目录匹配对应的锁定条目（要求 `plugin_dir` 非符号链接；优先相对路径精确匹配，
/// 其次安全的 `canonicalize` 比对）。注意：此处不跳过 `lock_key != entry.origin` 的篡改条目，
/// 而是交由 [`validate_and_clamp_locked_entry`] fail-closed 拒载，避免篡改键后绕过锁校验。
pub(crate) fn find_locked_entry_for_dir<'a>(
    lock: &'a PluginsLockFile,
    plugins_dir: &Path,
    plugin_dir: &Path,
) -> Option<(&'a str, &'a LockedPluginEntry)> {
    let meta = fs::symlink_metadata(plugin_dir).ok()?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return None;
    }
    if let Ok(rel) = plugin_dir.strip_prefix(plugins_dir) {
        let rel_norm = rel.to_string_lossy().replace('\\', "/");
        if let Some((k, v)) = lock
            .plugins
            .iter()
            .find(|(_, entry)| entry.install_dir_rel == rel_norm)
        {
            return Some((k.as_str(), v));
        }
    }
    let canon_plugin = fs::canonicalize(plugin_dir).ok()?;
    for (k, entry) in &lock.plugins {
        if !is_safe_rel_subpath(&entry.install_dir_rel) {
            continue;
        }
        let candidate = plugins_dir.join(&entry.install_dir_rel);
        if let Ok(cand_meta) = fs::symlink_metadata(&candidate) {
            if cand_meta.file_type().is_symlink() || !cand_meta.is_dir() {
                continue;
            }
        } else {
            continue;
        }
        if let Ok(canon_cand) = fs::canonicalize(&candidate) {
            if canon_cand == canon_plugin {
                return Some((k.as_str(), entry));
            }
        }
    }
    None
}

/// 在锁文件中按 `origin` 或唯一 `name` 解析待卸载条目键；多重名碰撞时拒绝盲删并返回明确提示。
pub(crate) fn find_locked_key_for_uninstall(
    lock: &PluginsLockFile,
    key_or_name: &str,
) -> Result<Option<String>> {
    if lock.plugins.contains_key(key_or_name) {
        return Ok(Some(key_or_name.to_string()));
    }
    let matches: Vec<String> = lock
        .plugins
        .iter()
        .filter(|(_, v)| v.name == key_or_name)
        .map(|(k, _)| k.clone())
        .collect();
    match matches.len() {
        0 => Ok(None),
        1 => Ok(matches.into_iter().next()),
        _ => bail!(
            "存在多个来源的同名插件 `{key_or_name}`（{}），请改用完整 origin 执行卸载",
            matches.join("、")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_rel_subpath_rejects_ambiguous_lock_components() {
        for rel in ["a//b", "a/./b", "a/.", "a/C:/b", "c:bin", "..", "a/../b"] {
            assert!(!is_safe_rel_subpath(rel), "不应接受 `{rel}`");
        }
        assert!(is_safe_rel_subpath("@demo/plugin"));
        assert!(is_safe_rel_subpath("demo.wasm"));
    }

    #[test]
    fn toml_table_to_json_maps_all_value_variants_losslessly() {
        let mut tbl: toml::Table = toml::from_str(
            r#"
name = "demo"
count = 42
ratio = 1.5
enabled = true
created = 2026-12-31T10:00:00Z
net = ["https://a.test", "https://b.test"]

[fs]
read = ["/tmp"]
"#,
        )
        .unwrap();
        tbl.insert("nan_val".into(), toml::Value::Float(f64::NAN));
        tbl.insert("pos_inf".into(), toml::Value::Float(f64::INFINITY));
        tbl.insert("neg_inf".into(), toml::Value::Float(f64::NEG_INFINITY));
        let json = toml_table_to_json(&tbl);
        assert_eq!(json["name"], serde_json::json!("demo"));
        assert_eq!(json["count"], serde_json::json!(42));
        assert_eq!(json["ratio"], serde_json::json!(1.5));
        assert_eq!(json["enabled"], serde_json::json!(true));
        assert_eq!(json["created"], serde_json::json!("2026-12-31T10:00:00Z"));
        assert_eq!(
            json["net"],
            serde_json::json!(["https://a.test", "https://b.test"])
        );
        assert_eq!(json["fs"]["read"], serde_json::json!(["/tmp"]));
        assert_eq!(json["nan_val"], serde_json::json!("NaN"));
        assert_eq!(json["pos_inf"], serde_json::json!("inf"));
        assert_eq!(json["neg_inf"], serde_json::json!("-inf"));
    }

    #[test]
    fn load_optional_trust_store_handles_none_and_empty_path() {
        assert!(load_optional_trust_store(None).unwrap().is_none());
        assert!(load_optional_trust_store(Some(Path::new(""))).is_err());
    }
}

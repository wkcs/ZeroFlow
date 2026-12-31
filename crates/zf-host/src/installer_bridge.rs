//! `zpf-installer` 与 `zf-host` 之间的结构化桥接层：
//! 提供跨 `zf-workbench` / `zf-cli` / Tauri 复用的安装请求与审批响应 DTO、
//! 安装来源 Spec 规范化、TOML→JSON 无损映射、可选信任库加载与锁文件匹配辅助函数。

use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use zpf_installer::{LockedPluginEntry, PluginsLockFile};
use zpf_pack::TrustStore;

use crate::zpf_host::PluginDescriptor;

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

/// 规范化安装来源 Spec：
/// - 拒绝空串与纯空白；
/// - 已知前缀（`npm:`、`npm+`、`cargo:`、`cargo+`、`github:`、`zpk:`、`dir:`、`http://`、`https://`）原样保留；
/// - 其余普通本地路径（兼容 Unix `/...`、`./...`、`../...` 与 Windows 盘符路径 `C:\...`）统一规范化为 `dir:<trimmed>`。
pub fn normalize_install_spec(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("安装来源 Spec 不能为空");
    }
    if KNOWN_SPEC_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
    {
        return Ok(trimmed.to_string());
    }
    Ok(format!("dir:{trimmed}"))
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

/// 判断 `rel` 是否为纯相对 `Normal` 组件路径（避免与异常锁记录误匹配）。
fn is_safe_rel_subpath(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\0')
        && !rel.contains('\\')
        && !rel.starts_with('/')
        && !rel.ends_with('/')
        && Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

/// 在锁文件中按安装目录匹配对应的锁定条目（优先相对路径精确匹配，其次安全的 `canonicalize` 比对）。
pub(crate) fn find_locked_entry_for_dir<'a>(
    lock: &'a PluginsLockFile,
    plugins_dir: &Path,
    plugin_dir: &Path,
) -> Option<(&'a str, &'a LockedPluginEntry)> {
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
    fn toml_table_to_json_maps_all_value_variants_losslessly() {
        let tbl: toml::Table = toml::from_str(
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
    }

    #[test]
    fn load_optional_trust_store_handles_none_and_empty_path() {
        assert!(load_optional_trust_store(None).unwrap().is_none());
        assert!(load_optional_trust_store(Some(Path::new(""))).is_err());
    }
}

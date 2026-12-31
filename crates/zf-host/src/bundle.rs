//! ZeroFlow `zf.bundle` 环境组合包：
//! 负责将「多语言代码插件 + 非敏感默认配置叠加层 + 关联 `.zfw` 资产包 + 多环境 Profile」
//! 进行强校验解析、零密钥导出、受 `SecurityPolicy` 硬门禁约束的应用安装、原子持久化与热切换。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zf_vault::VAULT_SECRET_PREFIX;

use crate::installer_bridge::{
    normalize_install_spec, InstallPluginOutcome, InstallPluginRequest,
};
use crate::plugin_config::{extract_secret_fields, SECRET_MASK};
use crate::zpf_host::{is_core_plugin, ZeroFlowZpfHost};

/// `zf.bundle` 清单格式版本号。
pub const BUNDLE_SCHEMA_VERSION: u32 = 1;
/// 单份组合包清单最大字节数（1 MiB）。
pub const MAX_BUNDLE_CONTENT_BYTES: usize = 1024 * 1024;
/// 单份组合包最多声明的插件条目数。
pub const MAX_BUNDLE_PLUGINS: usize = 64;
/// 单份组合包最多声明的 `.zfw` 资产包引用数。
pub const MAX_BUNDLE_ASSETS: usize = 64;
/// 单份组合包最多声明的 Profile 数。
pub const MAX_BUNDLE_PROFILES: usize = 32;

/// 宿主保留受保护插件名称（除 3 个核心必须插件外，亦包含宿主驱动与内置多语言加载器）。
const RESERVED_PROTECTED_PLUGINS: &[&str] = &[
    "zf.host.driver",
    "zf.host.api",
    "zpf.loader.js",
    "zpf.loader.exec",
    "zpf.loader.proc",
];

fn default_true() -> bool {
    true
}

fn is_reserved_or_core_plugin(name: &str) -> bool {
    is_core_plugin(name) || RESERVED_PROTECTED_PLUGINS.contains(&name)
}

/// `zf.bundle` 组合包完整清单（支持 TOML 与 JSON 双格式）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ZfBundleManifest {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default)]
    pub plugins: Vec<BundlePluginEntry>,
    #[serde(default)]
    pub asset_packages: Vec<BundleAssetRef>,
    #[serde(default)]
    pub profiles: BTreeMap<String, BundleProfile>,
}

/// 组合包中的单个代码插件条目（配置叠加层严禁携带任何明文密钥）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BundlePluginEntry {
    pub spec: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub config_overlay: Map<String, Value>,
}

/// 组合包引用的 `.zfw` 业务资产包条目。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BundleAssetRef {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

/// 组合包环境 Profile 覆盖定义。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct BundleProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub enable_plugins: Vec<String>,
    #[serde(default)]
    pub disable_plugins: Vec<String>,
    #[serde(default)]
    pub config_overrides: BTreeMap<String, Map<String, Value>>,
}

/// 持久化落盘在 `<bundles_dir>/<bundle_id>.json` 的已保存组合包记录。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedBundleRecord {
    pub manifest: ZfBundleManifest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_profile: Option<String>,
    pub updated_at: String,
}

/// 应用组合包时的宿主执行选项（`trust_store_path` 仅限 CLI 传入，严禁经 RPC/Tauri 暴露）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BundleApplyOptions {
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub approve_permissions: bool,
    #[serde(default)]
    pub confirm_cargo_build: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_store_path: Option<PathBuf>,
}

/// 组合包中单个插件条目的应用执行状态。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BundlePluginApplyStatus {
    Applied {
        plugin_name: String,
        spec: String,
        enabled: bool,
        config_applied: bool,
        warnings: Vec<String>,
    },
    PermissionApprovalRequired {
        spec: String,
        plugin_name: String,
        origin: String,
        permissions: Value,
    },
    CargoBuildConfirmationRequired {
        spec: String,
        crate_name: String,
        reasons: Vec<String>,
    },
    Failed {
        spec: String,
        plugin_name: Option<String>,
        error: String,
    },
}

/// 应用组合包的汇总结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BundleApplyOutcome {
    pub bundle_id: String,
    pub active_profile: Option<String>,
    pub plugin_results: Vec<BundlePluginApplyStatus>,
    pub asset_warnings: Vec<String>,
    pub all_succeeded: bool,
    pub requires_confirmation: bool,
}

/// 切换组合包 Profile 的执行结果。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BundleSwitchOutcome {
    pub bundle_id: String,
    pub active_profile: Option<String>,
    pub loaded_plugins: Vec<String>,
    pub unloaded_plugins: Vec<String>,
    pub skipped_core_plugins: Vec<String>,
    pub warnings: Vec<String>,
}

/// 校验组合包 ID 是否满足严格 slug 规范 `^[a-z0-9][a-z0-9_-]{0,63}$`。
pub fn is_valid_bundle_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// 校验 Profile 键名是否合法（首字符为 ASCII 字母或数字，其余为 `[a-zA-Z0-9_.-]`，长度 1..=64）。
fn is_valid_profile_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn validate_single_line_text(label: &str, value: &str, max_len: usize) -> Result<()> {
    if value.trim().is_empty() {
        bail!("组合包字段 `{label}` 不能为空");
    }
    if value.chars().any(char::is_control) {
        bail!("组合包字段 `{label}` 禁止包含控制字符");
    }
    if value.len() > max_len {
        bail!("组合包字段 `{label}` 长度超过上限（最大 {max_len} 字节）");
    }
    Ok(())
}

fn validate_multiline_text(label: &str, value: &str, max_len: usize) -> Result<()> {
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        bail!("组合包字段 `{label}` 禁止包含非法控制字符");
    }
    if value.len() > max_len {
        bail!("组合包字段 `{label}` 长度超过上限（最大 {max_len} 字节）");
    }
    Ok(())
}

/// 对 `ZfBundleManifest` 执行完整结构与安全约束校验。
pub fn validate_bundle_manifest(manifest: &ZfBundleManifest) -> Result<()> {
    if manifest.schema != BUNDLE_SCHEMA_VERSION {
        bail!(
            "不支持的组合包 schema 版本 `{}`（当前仅支持 schema = {BUNDLE_SCHEMA_VERSION}）",
            manifest.schema
        );
    }
    if !is_valid_bundle_id(&manifest.id) {
        bail!(
            "组合包 ID `{}` 非法（必须满足 ^[a-z0-9][a-z0-9_-]{{0,63}}$）",
            manifest.id
        );
    }
    validate_single_line_text("name", &manifest.name, 256)?;
    validate_single_line_text("version", &manifest.version, 64)?;
    validate_multiline_text("description", &manifest.description, 4096)?;
    if let Some(author) = manifest.author.as_deref() {
        validate_single_line_text("author", author, 256)?;
    }

    if manifest.plugins.len() > MAX_BUNDLE_PLUGINS {
        bail!(
            "组合包插件条目数（{}）超过上限（最多 {MAX_BUNDLE_PLUGINS} 项）",
            manifest.plugins.len()
        );
    }
    if manifest.asset_packages.len() > MAX_BUNDLE_ASSETS {
        bail!(
            "组合包资产包引用数（{}）超过上限（最多 {MAX_BUNDLE_ASSETS} 项）",
            manifest.asset_packages.len()
        );
    }
    if manifest.profiles.len() > MAX_BUNDLE_PROFILES {
        bail!(
            "组合包 Profile 数（{}）超过上限（最多 {MAX_BUNDLE_PROFILES} 项）",
            manifest.profiles.len()
        );
    }

    let mut seen_plugin_names = BTreeSet::new();
    for (idx, entry) in manifest.plugins.iter().enumerate() {
        normalize_install_spec(&entry.spec)
            .with_context(|| format!("组合包第 {} 个插件条目 spec 非法", idx + 1))?;
        if let Some(name) = entry.name.as_deref() {
            validate_single_line_text("plugins[].name", name, 256)?;
            if name.trim() != name {
                bail!("组合包插件名称 `{name}` 不允许包含首尾空白");
            }
            if is_reserved_or_core_plugin(name) {
                bail!("组合包禁止在 `plugins` 中声明或覆盖核心/受保护插件 `{name}`");
            }
            if !seen_plugin_names.insert(name.to_string()) {
                bail!("组合包中重复声明了插件 `{name}`");
            }
        }
    }

    let mut seen_asset_ids = BTreeSet::new();
    for asset in &manifest.asset_packages {
        validate_single_line_text("asset_packages[].id", &asset.id, 256)?;
        if asset.id.trim() != asset.id {
            bail!("组合包资产包 ID `{}` 不允许包含首尾空白", asset.id);
        }
        if let Some(ver) = asset.version.as_deref() {
            validate_single_line_text("asset_packages[].version", ver, 64)?;
        }
        if let Some(src) = asset.source.as_deref() {
            validate_single_line_text("asset_packages[].source", src, 1024)?;
        }
        if !seen_asset_ids.insert(asset.id.clone()) {
            bail!("组合包中重复引用了资产包 `{}`", asset.id);
        }
    }

    for (prof_key, prof) in &manifest.profiles {
        if !is_valid_profile_key(prof_key) {
            bail!(
                "组合包 Profile 键名 `{prof_key}` 非法（仅允许字母/数字开头，字符集 [a-zA-Z0-9_.-]，最长 64）"
            );
        }
        if let Some(desc) = prof.description.as_deref() {
            validate_multiline_text("profiles[].description", desc, 2048)?;
        }
        let mut enable_set = BTreeSet::new();
        for name in &prof.enable_plugins {
            validate_single_line_text("profiles[].enable_plugins", name, 256)?;
            if name.trim() != name {
                bail!("Profile `{prof_key}` 中 enable_plugins 条目 `{name}` 包含首尾空白");
            }
            enable_set.insert(name.as_str());
        }
        for name in &prof.disable_plugins {
            validate_single_line_text("profiles[].disable_plugins", name, 256)?;
            if name.trim() != name {
                bail!("Profile `{prof_key}` 中 disable_plugins 条目 `{name}` 包含首尾空白");
            }
            if enable_set.contains(name.as_str()) {
                bail!(
                    "Profile `{prof_key}` 存在矛盾配置：插件 `{name}` 同时出现在 enable_plugins 与 disable_plugins 中"
                );
            }
        }
        for target_name in prof.config_overrides.keys() {
            validate_single_line_text("profiles[].config_overrides", target_name, 256)?;
            if target_name.trim() != target_name {
                bail!("Profile `{prof_key}` 中 config_overrides 键名 `{target_name}` 包含首尾空白");
            }
        }
    }

    Ok(())
}

/// 自动识别 JSON 或 TOML 格式解析组合包清单并执行强校验。
pub fn parse_bundle_manifest(raw: &str) -> Result<ZfBundleManifest> {
    if raw.len() > MAX_BUNDLE_CONTENT_BYTES {
        bail!(
            "组合包内容体积（{} 字节）超过上限（最大 {MAX_BUNDLE_CONTENT_BYTES} 字节）",
            raw.len()
        );
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("组合包内容不能为空");
    }
    let manifest: ZfBundleManifest = if trimmed.starts_with('{') {
        serde_json::from_str(trimmed).context("解析 JSON 格式组合包清单失败")?
    } else {
        toml::from_str(trimmed).context("解析 TOML 格式组合包清单失败")?
    };
    validate_bundle_manifest(&manifest)?;
    Ok(manifest)
}

fn is_secret_marker_str(s: &str) -> bool {
    s == SECRET_MASK || s.starts_with(VAULT_SECRET_PREFIX)
}

fn value_contains_secret_marker(v: &Value, secret_fields: &BTreeSet<String>) -> bool {
    match v {
        Value::String(s) => is_secret_marker_str(s),
        Value::Array(arr) => arr
            .iter()
            .any(|item| value_contains_secret_marker(item, secret_fields)),
        Value::Object(map) => map
            .iter()
            .any(|(k, val)| secret_fields.contains(k) || value_contains_secret_marker(val, secret_fields)),
        _ => false,
    }
}

fn sanitize_value_for_export(v: &Value, secret_fields: &BTreeSet<String>) -> Option<Value> {
    match v {
        Value::Null => None,
        Value::String(s) if is_secret_marker_str(s) => None,
        Value::String(s) => Some(Value::String(s.clone())),
        Value::Bool(b) => Some(Value::Bool(*b)),
        Value::Number(n) => Some(Value::Number(n.clone())),
        Value::Array(arr) => {
            let cleaned: Vec<Value> = arr
                .iter()
                .filter_map(|item| sanitize_value_for_export(item, secret_fields))
                .collect();
            Some(Value::Array(cleaned))
        }
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, val) in map {
                if secret_fields.contains(k) {
                    continue;
                }
                if let Some(clean_val) = sanitize_value_for_export(val, secret_fields) {
                    out.insert(k.clone(), clean_val);
                }
            }
            Some(Value::Object(out))
        }
    }
}

/// 导出配置前严格清洗：剥离全部 `secret_fields`、`SECRET_MASK`、`vault:` 引用及 TOML 不支持的 `null` 值。
pub fn sanitize_config_for_bundle_export(
    values: &Map<String, Value>,
    secret_fields: &BTreeSet<String>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in values {
        if secret_fields.contains(k) {
            continue;
        }
        if let Some(clean_val) = sanitize_value_for_export(v, secret_fields) {
            out.insert(k.clone(), clean_val);
        }
    }
    out
}

/// 将当前宿主已安装的普通插件与脱敏非敏感配置导出为可安全分享的 TOML 组合包配方。
pub fn export_current_bundle(
    host: &ZeroFlowZpfHost,
    id: &str,
    name: &str,
    version: &str,
    description: &str,
    author: Option<&str>,
    asset_packages: Vec<BundleAssetRef>,
) -> Result<(ZfBundleManifest, String)> {
    let clean_author = author
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let cfg_store_opt = host.plugin_config_store();
    let mut plugins = Vec::new();

    for p in host.list_plugins() {
        if p.tier == "core"
            || is_reserved_or_core_plugin(&p.name)
            || host.is_protected_plugin(&p.name)
            || p.category == "asset"
        {
            continue;
        }
        let raw_spec = p
            .spec
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                p.source_dir
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|d| format!("dir:{d}"))
            });
        let Some(raw_spec) = raw_spec else {
            continue;
        };
        let normalized_spec = normalize_install_spec(&raw_spec)?;

        let mut config_overlay = Map::new();
        if let Some(ref cfg_store) = cfg_store_opt {
            if let Ok(storage_origin) = host.resolve_plugin_storage_origin(&p.name) {
                let schema_opt = host
                    .extension_hub()
                    .get_settings_schema(&p.name)
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
                let mut secret_fields = schema_opt
                    .as_ref()
                    .map(extract_secret_fields)
                    .unwrap_or_default();
                if let Ok(masked) =
                    cfg_store.get_masked_config(&storage_origin, &p.name, schema_opt.as_ref())
                {
                    for sf in &masked.secret_fields_set {
                        secret_fields.insert(sf.clone());
                    }
                    config_overlay =
                        sanitize_config_for_bundle_export(&masked.values, &secret_fields);
                }
            }
        }

        plugins.push(BundlePluginEntry {
            spec: normalized_spec,
            name: Some(p.name),
            enabled: p.loaded,
            config_overlay,
        });
    }

    let manifest = ZfBundleManifest {
        schema: BUNDLE_SCHEMA_VERSION,
        id: id.trim().to_string(),
        name: name.trim().to_string(),
        version: version.trim().to_string(),
        description: description.to_string(),
        author: clean_author,
        plugins,
        asset_packages,
        profiles: BTreeMap::new(),
    };
    validate_bundle_manifest(&manifest)?;
    let toml_content =
        toml::to_string_pretty(&manifest).context("将组合包清单序列化为 TOML 失败")?;
    Ok((manifest, toml_content))
}

/// `$ZEROFLOW_HOME/bundles/` 目录的原子防软链持久化存储。
#[derive(Debug, Clone)]
pub struct BundleStore {
    dir: PathBuf,
}

impl BundleStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 校验 `self.dir` 非符号链接；若不存在返回 `Ok(false)`（不创建目录）。
    fn check_dir_safe_if_exists(&self) -> Result<bool> {
        match fs::symlink_metadata(&self.dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    bail!(
                        "组合包存储目录 `{}` 非法（拒绝符号链接或非目录路径）",
                        self.dir.display()
                    );
                }
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e).with_context(|| {
                format!("检查组合包目录元数据 `{}` 失败", self.dir.display())
            }),
        }
    }

    fn record_path(&self, bundle_id: &str) -> Result<PathBuf> {
        if !is_valid_bundle_id(bundle_id) {
            bail!(
                "组合包 ID `{bundle_id}` 非法（必须满足 ^[a-z0-9][a-z0-9_-]{{0,63}}$）"
            );
        }
        Ok(self.dir.join(format!("{bundle_id}.json")))
    }

    fn check_file_not_symlink(path: &Path) -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    bail!(
                        "组合包记录路径 `{}` 不是普通文件（拒绝符号链接或目录）",
                        path.display()
                    );
                }
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e)
                .with_context(|| format!("读取组合包记录元数据 `{}` 失败", path.display())),
        }
    }

    /// 安全读取普通组合包记录文件：防软链、预检大小 `<= MAX_BUNDLE_CONTENT_BYTES` 并用 `take` 防 TOCTOU。
    fn read_bounded_record_file(path: &Path) -> Result<Option<String>> {
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("读取组合包记录元数据 `{}` 失败", path.display()))
            }
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            bail!(
                "组合包记录路径 `{}` 不是普通文件（拒绝符号链接或目录）",
                path.display()
            );
        }
        if meta.len() > MAX_BUNDLE_CONTENT_BYTES as u64 {
            bail!(
                "组合包文件 `{}` 体积（{} 字节）超过上限（最大 {MAX_BUNDLE_CONTENT_BYTES} 字节）",
                path.display(),
                meta.len()
            );
        }
        let file = fs::File::open(path)
            .with_context(|| format!("打开组合包文件 `{}` 失败", path.display()))?;
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(MAX_BUNDLE_CONTENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .with_context(|| format!("读取组合包文件 `{}` 失败", path.display()))?;
        if bytes.len() > MAX_BUNDLE_CONTENT_BYTES {
            bail!(
                "组合包文件 `{}` 体积（{} 字节）超过上限（最大 {MAX_BUNDLE_CONTENT_BYTES} 字节）",
                path.display(),
                bytes.len()
            );
        }
        let raw = String::from_utf8(bytes)
            .with_context(|| format!("组合包文件 `{}` 不是合法 UTF-8 文本", path.display()))?;
        Ok(Some(raw))
    }

    /// 按 `manifest.id` 升序列出全部已保存组合包（只读，不创建目录；忽略非 `.json`、超限或非法文件）。
    pub fn list(&self) -> Result<Vec<SavedBundleRecord>> {
        if !self.check_dir_safe_if_exists()? {
            return Ok(Vec::new());
        }
        let mut records = Vec::new();
        for entry in fs::read_dir(&self.dir)
            .with_context(|| format!("读取组合包目录 `{}` 失败", self.dir.display()))?
        {
            let Ok(entry) = entry else {
                continue;
            };
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_file() {
                continue;
            }
            let file_name = entry.file_name();
            let name_str = file_name.to_string_lossy();
            if name_str.starts_with('.') || !name_str.ends_with(".json") {
                continue;
            }
            let Some(stem) = name_str.strip_suffix(".json") else {
                continue;
            };
            if !is_valid_bundle_id(stem) {
                continue;
            }
            let Ok(Some(raw)) = Self::read_bounded_record_file(&entry.path()) else {
                continue;
            };
            let Ok(rec) = serde_json::from_str::<SavedBundleRecord>(&raw) else {
                continue;
            };
            if rec.manifest.id != stem || validate_bundle_manifest(&rec.manifest).is_err() {
                continue;
            }
            records.push(rec);
        }
        records.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        Ok(records)
    }

    /// 按组合包 ID 读取单条记录（只读，不创建目录，严格拒绝符号链接与超大文件）。
    pub fn get(&self, bundle_id: &str) -> Result<Option<SavedBundleRecord>> {
        let path = self.record_path(bundle_id)?;
        if !self.check_dir_safe_if_exists()? {
            return Ok(None);
        }
        let Some(raw) = Self::read_bounded_record_file(&path)? else {
            return Ok(None);
        };
        let rec: SavedBundleRecord = serde_json::from_str(&raw)
            .with_context(|| format!("解析组合包记录 `{}` 失败", path.display()))?;
        validate_bundle_manifest(&rec.manifest)?;
        if rec.manifest.id != bundle_id {
            bail!(
                "组合包记录 `{}` 内部 ID `{}` 与文件名不匹配",
                path.display(),
                rec.manifest.id
            );
        }
        Ok(Some(rec))
    }

    /// 原子保存组合包记录（写同目录随机 `.tmp` 后 `fs::rename` 替换，拦截符号链接）。
    pub fn save(&self, record: &SavedBundleRecord) -> Result<()> {
        validate_bundle_manifest(&record.manifest)?;
        if let Some(ref prof) = record.active_profile {
            if !record.manifest.profiles.contains_key(prof) {
                bail!(
                    "组合包 `{}` 中不存在指定的活跃 Profile `{prof}`",
                    record.manifest.id
                );
            }
        }
        let dir_exists = self.check_dir_safe_if_exists()?;
        if !dir_exists {
            fs::create_dir_all(&self.dir)
                .with_context(|| format!("创建组合包目录 `{}` 失败", self.dir.display()))?;
            self.check_dir_safe_if_exists()?;
        }
        let target = self.record_path(&record.manifest.id)?;
        let _ = Self::check_file_not_symlink(&target)?;

        let json_bytes =
            serde_json::to_vec_pretty(record).context("序列化组合包持久化记录失败")?;
        let tmp_path = self.dir.join(format!(
            ".bundle-{}-{}.tmp",
            record.manifest.id,
            uuid::Uuid::new_v4()
        ));
        fs::write(&tmp_path, &json_bytes)
            .with_context(|| format!("写入组合包临时文件 `{}` 失败", tmp_path.display()))?;
        if let Err(err) = fs::rename(&tmp_path, &target) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err).with_context(|| {
                format!("原子替换组合包记录文件 `{}` 失败", target.display())
            });
        }
        Ok(())
    }

    /// 删除指定组合包记录（严格拦截符号链接）。
    pub fn delete(&self, bundle_id: &str) -> Result<bool> {
        let path = self.record_path(bundle_id)?;
        if !self.check_dir_safe_if_exists()? {
            return Ok(false);
        }
        if !Self::check_file_not_symlink(&path)? {
            return Ok(false);
        }
        fs::remove_file(&path)
            .with_context(|| format!("删除组合包文件 `{}` 失败", path.display()))?;
        Ok(true)
    }
}

/// 仅当插件当前处于内核活跃态且扩展清单同步健康时，核验并采集其 `settings_schema` 与全部敏感字段集合；
/// 插件未加载、扩展清单同步失败或 Schema JSON 损坏时一律 fail-closed 返回 `None`。
fn collect_verified_secret_fields_if_active(
    host: &ZeroFlowZpfHost,
    plugin_name: &str,
) -> Option<(Option<Value>, BTreeSet<String>)> {
    if !host.is_plugin_active_in_kernel(plugin_name) {
        return None;
    }
    let desc_healthy = host
        .list_plugins()
        .into_iter()
        .find(|p| p.name == plugin_name)
        .is_some_and(|p| p.loaded && p.state == "Active" && p.error.is_none());
    if !desc_healthy {
        return None;
    }
    let schema_opt = match host.extension_hub().get_settings_schema(plugin_name) {
        Some(raw) => match serde_json::from_str::<Value>(&raw) {
            Ok(val) => Some(val),
            Err(_) => return None,
        },
        None => None,
    };
    let mut secret_fields = schema_opt
        .as_ref()
        .map(extract_secret_fields)
        .unwrap_or_default();
    if let Some(cfg_store) = host.plugin_config_store() {
        if let Ok(storage_origin) = host.resolve_plugin_storage_origin(plugin_name) {
            if let Ok(masked) =
                cfg_store.get_masked_config(&storage_origin, plugin_name, schema_opt.as_ref())
            {
                for sf in masked.secret_fields_set {
                    secret_fields.insert(sf);
                }
            }
        }
    }
    Some((schema_opt, secret_fields))
}

/// 在执行任何 `unload_plugin` 之前，预采集宿主中所有已活跃健康普通插件的已核验敏感字段表。
fn precollect_active_verified_secret_fields(
    host: &ZeroFlowZpfHost,
) -> BTreeMap<String, BTreeSet<String>> {
    let mut out = BTreeMap::new();
    for p in host.list_plugins() {
        if p.tier == "core"
            || is_reserved_or_core_plugin(&p.name)
            || host.is_protected_plugin(&p.name)
        {
            continue;
        }
        if p.loaded && p.state == "Active" && p.error.is_none() {
            if let Some((_, secret_fields)) = collect_verified_secret_fields_if_active(host, &p.name)
            {
                out.insert(p.name, secret_fields);
            }
        }
    }
    out
}

/// 安全写入非敏感配置叠加层（fail-closed）：
/// - 仅当插件当前处于内核活跃态（可准确核验 `ExtensionHub` 中的 `settings_schema`）时才允许写入 SQLite；
/// - 插件未加载无法核验 `x-secret` 时，fail-closed 跳过写入并生成明确中文告警；
/// - 严格拦截全部 `x-secret` 字段以及携带 `SECRET_MASK`/`vault:` 的值并生成中文告警；
/// - 与当前已保存非敏感配置合并后写入 `PluginConfigStore`（已有密文保持原封不动）并热推送变更。
async fn apply_safe_config_overlay(
    host: &ZeroFlowZpfHost,
    plugin_name: &str,
    overlay: &Map<String, Value>,
    verified_secret_fields: &mut BTreeMap<String, BTreeSet<String>>,
    warnings: &mut Vec<String>,
) -> Result<bool> {
    if overlay.is_empty() {
        return Ok(false);
    }
    let Some((schema_opt, secret_fields)) =
        collect_verified_secret_fields_if_active(host, plugin_name)
    else {
        warnings.push(format!(
            "插件 `{plugin_name}` 当前未处于活跃加载状态，无法核验 settings_schema 中的 x-secret 敏感字段；出于安全合规要求已跳过配置叠加层写入，请先启用插件后再配置"
        ));
        return Ok(false);
    };
    verified_secret_fields.insert(plugin_name.to_string(), secret_fields.clone());

    let Some(cfg_store) = host.plugin_config_store() else {
        warnings.push(format!(
            "宿主未挂载插件配置存储，已跳过插件 `{plugin_name}` 的配置叠加层写入"
        ));
        return Ok(false);
    };
    let storage_origin = host.resolve_plugin_storage_origin(plugin_name)?;

    let existing_masked =
        cfg_store.get_masked_config(&storage_origin, plugin_name, schema_opt.as_ref())?;
    let mut merged = Map::new();
    for (k, v) in existing_masked.values {
        if !secret_fields.contains(&k) {
            merged.insert(k, v);
        }
    }

    let mut has_non_secret_update = false;
    for (k, v) in overlay {
        if secret_fields.contains(k) || value_contains_secret_marker(v, &secret_fields) {
            warnings.push(format!(
                "出于安全合规要求，组合包禁止在明文配方中携带敏感密钥字段 `{k}`，请在插件设置中单独配置"
            ));
            continue;
        }
        merged.insert(k.clone(), v.clone());
        has_non_secret_update = true;
    }

    if !has_non_secret_update {
        return Ok(false);
    }

    let saved = cfg_store.save_config(
        &storage_origin,
        plugin_name,
        schema_opt.as_ref(),
        &merged,
    )?;
    if let Err(err) = host
        .notify_plugin_config_change(plugin_name, &saved.config_for_plugin_json)
        .await
    {
        warnings.push(format!(
            "插件 `{plugin_name}` 配置已保存，但热推送变更通知失败：{err}"
        ));
    }
    Ok(true)
}

/// 落盘前强清洗组合包清单：
/// - 对位于 `verified_secret_fields`（已通过活跃宿主核验过 schema）的插件执行精准 `x-secret` 剥离并保留非敏感字段；
/// - 当 `clear_unverified == true`（外部不可信配方导入 `apply_bundle`）时，直接清空所有未经 schema 核验插件的
///   `config_overlay` / `config_overrides`，从根源杜绝潜在明文密钥落盘；
/// - 当 `clear_unverified == false`（已清洗入库记录的 `switch_bundle_profile`）时，对当前未加载插件保留已保存的
///   合法非敏感配置，仅过滤 `SECRET_MASK`、`vault:` 引用与 `null` 值。
fn sanitize_manifest_for_persistence(
    manifest: &mut ZfBundleManifest,
    verified_secret_fields: &BTreeMap<String, BTreeSet<String>>,
    clear_unverified: bool,
) {
    let empty_secrets = BTreeSet::new();
    for entry in &mut manifest.plugins {
        if let Some(secret_fields) = entry
            .name
            .as_deref()
            .and_then(|name| verified_secret_fields.get(name))
        {
            entry.config_overlay =
                sanitize_config_for_bundle_export(&entry.config_overlay, secret_fields);
        } else if clear_unverified {
            entry.config_overlay.clear();
        } else {
            entry.config_overlay =
                sanitize_config_for_bundle_export(&entry.config_overlay, &empty_secrets);
        }
    }
    for prof in manifest.profiles.values_mut() {
        for (target_name, overrides) in &mut prof.config_overrides {
            if let Some(secret_fields) = verified_secret_fields.get(target_name) {
                *overrides = sanitize_config_for_bundle_export(overrides, secret_fields);
            } else if clear_unverified {
                overrides.clear();
            } else {
                *overrides = sanitize_config_for_bundle_export(overrides, &empty_secrets);
            }
        }
        prof.config_overrides.retain(|_, map| !map.is_empty());
    }
}

/// 按安全门禁应用组合包（逐插件走 `install_plugin_spec`，绝不绕过 `SecurityPolicy`，拦截明文密钥）。
pub async fn apply_bundle(
    host: &ZeroFlowZpfHost,
    bundle_store: &BundleStore,
    manifest: ZfBundleManifest,
    opts: &BundleApplyOptions,
    installed_asset_ids: &BTreeSet<String>,
) -> Result<BundleApplyOutcome> {
    validate_bundle_manifest(&manifest)?;
    let selected_profile = match opts.profile.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(prof_name) => {
            let Some(prof) = manifest.profiles.get(prof_name) else {
                bail!(
                    "组合包 `{}` 中不存在名为 `{prof_name}` 的 Profile",
                    manifest.id
                );
            };
            Some((prof_name.to_string(), prof.clone()))
        }
        None => None,
    };

    // 在执行任何插件加载/卸载之前，预采集所有当前活跃插件的已核验敏感字段表
    let mut verified_secret_fields = precollect_active_verified_secret_fields(host);

    let mut saved_manifest = manifest.clone();
    let mut kept_plugins: Vec<BundlePluginEntry> = Vec::with_capacity(manifest.plugins.len());
    let mut kept_plugin_names: BTreeSet<String> = BTreeSet::new();
    let mut resolved_names: BTreeSet<String> = BTreeSet::new();
    let mut plugin_results = Vec::with_capacity(manifest.plugins.len());
    let mut requires_confirmation = false;
    let mut any_failed = false;
    let mut any_applied = false;

    for entry in &manifest.plugins {
        let normalized_spec = match normalize_install_spec(&entry.spec) {
            Ok(s) => s,
            Err(err) => {
                any_failed = true;
                plugin_results.push(BundlePluginApplyStatus::Failed {
                    spec: entry.spec.clone(),
                    plugin_name: entry.name.clone(),
                    error: err.to_string(),
                });
                continue;
            }
        };

        if let Some(ref declared_name) = entry.name {
            if is_reserved_or_core_plugin(declared_name) || host.is_protected_plugin(declared_name)
            {
                any_failed = true;
                plugin_results.push(BundlePluginApplyStatus::Failed {
                    spec: normalized_spec,
                    plugin_name: Some(declared_name.clone()),
                    error: format!("受保护或核心插件 `{declared_name}` 禁止通过组合包覆盖"),
                });
                continue;
            }
        }

        // 检查目标插件是否已通过同一来源 Spec 健康安装在宿主中
        // （仅按 spec / source_dir 精确匹配，防止错误声明的 entry.name 别名错绑到其他插件）
        let current_plugins = host.list_plugins();
        let existing_healthy = current_plugins.iter().find(|p| {
            if p.tier == "core" || is_reserved_or_core_plugin(&p.name) || p.error.is_some() {
                return false;
            }
            if p.spec.as_deref() == Some(normalized_spec.as_str()) {
                return true;
            }
            if let Some(ref src_dir) = p.source_dir {
                if format!("dir:{src_dir}") == normalized_spec {
                    return true;
                }
            }
            false
        });

        let (resolved_name, mut currently_loaded) = if let Some(found) = existing_healthy {
            (found.name.clone(), found.loaded)
        } else {
            let req = InstallPluginRequest {
                spec: normalized_spec.clone(),
                approve_permissions: opts.approve_permissions,
                confirm_cargo_build: opts.confirm_cargo_build,
                trust_store_path: opts.trust_store_path.clone(),
            };
            match host.install_plugin_spec(&req).await {
                Ok(InstallPluginOutcome::Installed { plugin, .. }) => (plugin.name, plugin.loaded),
                Ok(InstallPluginOutcome::PermissionApprovalRequired {
                    plugin_name,
                    origin,
                    permissions,
                }) => {
                    requires_confirmation = true;
                    plugin_results.push(BundlePluginApplyStatus::PermissionApprovalRequired {
                        spec: normalized_spec,
                        plugin_name,
                        origin,
                        permissions,
                    });
                    continue;
                }
                Ok(InstallPluginOutcome::CargoBuildConfirmationRequired {
                    crate_name,
                    reasons,
                }) => {
                    requires_confirmation = true;
                    plugin_results.push(BundlePluginApplyStatus::CargoBuildConfirmationRequired {
                        spec: normalized_spec,
                        crate_name,
                        reasons,
                    });
                    continue;
                }
                Err(err) => {
                    any_failed = true;
                    if entry
                        .name
                        .as_deref()
                        .is_none_or(|n| !kept_plugin_names.contains(n))
                    {
                        if let Some(ref n) = entry.name {
                            kept_plugin_names.insert(n.clone());
                        }
                        let mut failed_entry = entry.clone();
                        failed_entry.spec = normalized_spec.clone();
                        failed_entry.config_overlay.clear();
                        kept_plugins.push(failed_entry);
                    }
                    plugin_results.push(BundlePluginApplyStatus::Failed {
                        spec: normalized_spec,
                        plugin_name: entry.name.clone(),
                        error: err.to_string(),
                    });
                    continue;
                }
            }
        };

        // 尽早去重：拦截多条 [[plugins]]（含省略 name）解析为同一真实插件名的冲突，避免落盘阶段才报错
        if !resolved_names.insert(resolved_name.clone()) {
            any_failed = true;
            plugin_results.push(BundlePluginApplyStatus::Failed {
                spec: normalized_spec,
                plugin_name: Some(resolved_name.clone()),
                error: format!(
                    "组合包中存在多个条目解析为同一插件 `{resolved_name}`，已跳过重复条目"
                ),
            });
            continue;
        }

        // 若当前已处于内核活跃态，在任何卸载之前立即预采集其已核验敏感字段表
        if currently_loaded {
            if let Some((_, sf)) = collect_verified_secret_fields_if_active(host, &resolved_name) {
                verified_secret_fields.insert(resolved_name.clone(), sf);
            }
        }

        let mut warnings = Vec::new();
        if let Some(ref declared) = entry.name {
            if declared != &resolved_name {
                warnings.push(format!(
                    "组合包中声明的插件名称 `{declared}` 与实际解析名称 `{resolved_name}` 不一致，已强制修正为 `{resolved_name}`"
                ));
            }
        }

        // 计算目标启停态与合并配置叠加层（始终按真实 resolved_name 匹配 Profile）
        let mut target_enabled = entry.enabled;
        let mut effective_overlay = entry.config_overlay.clone();
        if let Some((_, ref prof)) = selected_profile {
            if prof.enable_plugins.iter().any(|n| n == &resolved_name) {
                target_enabled = true;
            }
            if prof.disable_plugins.iter().any(|n| n == &resolved_name) {
                target_enabled = false;
            }
            if let Some(overrides) = prof.config_overrides.get(&resolved_name) {
                for (k, v) in overrides {
                    effective_overlay.insert(k.clone(), v.clone());
                }
            }
        }

        let is_protected =
            is_reserved_or_core_plugin(&resolved_name) || host.is_protected_plugin(&resolved_name);

        // 若目标需要启用且当前未加载，先热加载以注册并核验 settings_schema，再写入并推送配置
        if target_enabled && !currently_loaded && !is_protected {
            if let Err(err) = host.load_plugin(&resolved_name).await {
                any_failed = true;
                plugin_results.push(BundlePluginApplyStatus::Failed {
                    spec: normalized_spec,
                    plugin_name: Some(resolved_name),
                    error: format!("启用插件失败: {err}"),
                });
                continue;
            }
            currently_loaded = true;
            if let Some((_, sf)) = collect_verified_secret_fields_if_active(host, &resolved_name) {
                verified_secret_fields.insert(resolved_name.clone(), sf);
            }
        }

        // 安全写入非敏感配置叠加层（fail-closed：未加载插件跳过写入；活跃插件拦截所有 x-secret 与 vault:/掩码）
        let config_applied = match apply_safe_config_overlay(
            host,
            &resolved_name,
            &effective_overlay,
            &mut verified_secret_fields,
            &mut warnings,
        )
        .await
        {
            Ok(applied) => applied,
            Err(err) => {
                warnings.push(format!(
                    "写入插件 `{resolved_name}` 配置叠加层失败：{err}"
                ));
                false
            }
        };

        // 若目标为禁用且当前处于加载态：卸载前再次确保已采集 verified_secret_fields，再热卸载（绝对跳过核心插件）
        if !target_enabled && currently_loaded {
            if let Some((_, sf)) = collect_verified_secret_fields_if_active(host, &resolved_name) {
                verified_secret_fields.insert(resolved_name.clone(), sf);
            }
            if is_protected {
                warnings.push(format!(
                    "已跳过核心/受保护插件 `{resolved_name}` 的卸载请求（禁止卸载）"
                ));
            } else if let Err(err) = host.unload_plugin(&resolved_name).await {
                any_failed = true;
                plugin_results.push(BundlePluginApplyStatus::Failed {
                    spec: normalized_spec,
                    plugin_name: Some(resolved_name),
                    error: format!("禁用插件失败: {err}"),
                });
                continue;
            }
        }

        // 强修正待落盘条目中的 spec 与真实 resolved_name（绝不允许伪造别名落盘），
        // 同时移除同批先前声明了同名但安装失败的占位条目，避免落盘校验报重复声明
        let mut normalized_entry = entry.clone();
        normalized_entry.spec = normalized_spec.clone();
        normalized_entry.name = Some(resolved_name.clone());
        kept_plugins.retain(|p| p.name.as_deref() != Some(resolved_name.as_str()));
        kept_plugin_names.insert(resolved_name.clone());
        kept_plugins.push(normalized_entry);

        any_applied = true;
        plugin_results.push(BundlePluginApplyStatus::Applied {
            plugin_name: resolved_name,
            spec: normalized_spec,
            enabled: target_enabled,
            config_applied,
            warnings,
        });
    }

    let mut asset_warnings = Vec::new();
    for asset in &manifest.asset_packages {
        if !installed_asset_ids.contains(&asset.id) {
            let ver_hint = asset
                .version
                .as_deref()
                .map(|v| format!(" (v{v})"))
                .unwrap_or_default();
            asset_warnings.push(format!(
                "组合包引用了本机尚未安装的 `.zfw` 资产包 `{}`{ver_hint}，请在资产集市中单独导入",
                asset.id
            ));
        }
    }

    let all_succeeded = !any_failed && !requires_confirmation;
    let active_profile = selected_profile.map(|(k, _)| k);

    // 仅在无待确认项且（全部成功或至少有部分成功/空插件配方）时原子落盘；
    // 落盘前使用卸载前预采集的 verified_secret_fields 彻底清洗并清空所有未经 schema 核验的配置叠加层
    if !requires_confirmation && (all_succeeded || any_applied || manifest.plugins.is_empty()) {
        saved_manifest.plugins = kept_plugins;
        sanitize_manifest_for_persistence(&mut saved_manifest, &verified_secret_fields, true);
        let record = SavedBundleRecord {
            manifest: saved_manifest,
            active_profile: active_profile.clone(),
            updated_at: Utc::now().to_rfc3339(),
        };
        bundle_store.save(&record)?;
    }

    Ok(BundleApplyOutcome {
        bundle_id: manifest.id,
        active_profile,
        plugin_results,
        asset_warnings,
        all_succeeded,
        requires_confirmation,
    })
}

/// 在已保存组合包的不同 Profile 间热切换普通插件启停与非敏感配置覆盖（硬保护核心静态插件）。
pub async fn switch_bundle_profile(
    host: &ZeroFlowZpfHost,
    bundle_store: &BundleStore,
    bundle_id: &str,
    profile_name: Option<&str>,
) -> Result<BundleSwitchOutcome> {
    let mut record = bundle_store
        .get(bundle_id)?
        .with_context(|| format!("未找到已保存的组合包 `{bundle_id}`"))?;

    let target_profile = match profile_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prof_key) => {
            let Some(prof) = record.manifest.profiles.get(prof_key) else {
                bail!(
                    "组合包 `{bundle_id}` 中不存在名为 `{prof_key}` 的 Profile"
                );
            };
            Some((prof_key.to_string(), prof.clone()))
        }
        None => None,
    };

    // 在执行任何 unload_plugin 之前，预采集全部已活跃插件的已核验敏感字段表
    let mut verified_secret_fields = precollect_active_verified_secret_fields(host);

    let current_plugins = host.list_plugins();
    let loaded_map: BTreeMap<String, bool> = current_plugins
        .iter()
        .map(|p| (p.name.clone(), p.loaded))
        .collect();

    // 收集该组合包内各插件的基础状态与基础配置叠加层
    let mut base_entries: BTreeMap<String, (bool, Map<String, Value>)> = BTreeMap::new();
    for entry in &record.manifest.plugins {
        let resolved_name = entry.name.clone().or_else(|| {
            let norm_spec = normalize_install_spec(&entry.spec).ok()?;
            current_plugins
                .iter()
                .find(|p| {
                    p.spec.as_deref() == Some(norm_spec.as_str())
                        || p.source_dir
                            .as_deref()
                            .is_some_and(|d| format!("dir:{d}") == norm_spec)
                })
                .map(|p| p.name.clone())
        });
        if let Some(name) = resolved_name {
            base_entries.insert(name, (entry.enabled, entry.config_overlay.clone()));
        }
    }

    // 汇总目标插件集合（bundle 内插件 + profile 显式引用的插件）
    let mut target_names: BTreeSet<String> = base_entries.keys().cloned().collect();
    if let Some((_, ref prof)) = target_profile {
        for n in &prof.enable_plugins {
            target_names.insert(n.clone());
        }
        for n in &prof.disable_plugins {
            target_names.insert(n.clone());
        }
        for n in prof.config_overrides.keys() {
            target_names.insert(n.clone());
        }
    }

    let mut loaded_plugins = Vec::new();
    let mut unloaded_plugins = Vec::new();
    let mut skipped_core_plugins = Vec::new();
    let mut warnings = Vec::new();

    for name in target_names {
        if is_reserved_or_core_plugin(&name) || host.is_protected_plugin(&name) {
            skipped_core_plugins.push(name.clone());
            warnings.push(format!(
                "已硬性跳过核心/受保护插件 `{name}`：核心静态插件禁止通过 Profile 卸载或覆盖"
            ));
            continue;
        }

        let (base_enabled, base_overlay) = base_entries
            .get(&name)
            .cloned()
            .unwrap_or_else(|| (loaded_map.get(&name).copied().unwrap_or(false), Map::new()));

        let mut target_enabled = base_enabled;
        let mut effective_overlay = base_overlay;
        if let Some((_, ref prof)) = target_profile {
            if prof.enable_plugins.iter().any(|n| n == &name) {
                target_enabled = true;
            }
            if prof.disable_plugins.iter().any(|n| n == &name) {
                target_enabled = false;
            }
            if let Some(overrides) = prof.config_overrides.get(&name) {
                for (k, v) in overrides {
                    effective_overlay.insert(k.clone(), v.clone());
                }
            }
        }

        let currently_loaded = loaded_map.get(&name).copied().unwrap_or(false);
        let is_installed = loaded_map.contains_key(&name);

        if !is_installed {
            warnings.push(format!(
                "插件 `{name}` 尚未安装于本机，已跳过 Profile 切换操作"
            ));
            continue;
        }

        // 目标启用且当前未加载：先加载并核验 settings_schema，再应用配置覆盖并热推送
        if target_enabled && !currently_loaded {
            match host.load_plugin(&name).await {
                Ok(_) => {
                    loaded_plugins.push(name.clone());
                    if let Some((_, sf)) = collect_verified_secret_fields_if_active(host, &name) {
                        verified_secret_fields.insert(name.clone(), sf);
                    }
                }
                Err(err) => {
                    warnings.push(format!("热加载插件 `{name}` 失败：{err}"));
                    continue;
                }
            }
        }

        if !effective_overlay.is_empty() {
            if let Err(err) = apply_safe_config_overlay(
                host,
                &name,
                &effective_overlay,
                &mut verified_secret_fields,
                &mut warnings,
            )
            .await
            {
                warnings.push(format!("应用插件 `{name}` 配置覆盖失败：{err}"));
            }
        }

        // 目标禁用且当前已加载：卸载前确保已采集 verified_secret_fields，再热卸载
        if !target_enabled && currently_loaded {
            if let Some((_, sf)) = collect_verified_secret_fields_if_active(host, &name) {
                verified_secret_fields.insert(name.clone(), sf);
            }
            match host.unload_plugin(&name).await {
                Ok(()) => unloaded_plugins.push(name.clone()),
                Err(err) => {
                    warnings.push(format!("热卸载插件 `{name}` 失败：{err}"));
                }
            }
        }
    }

    let next_profile = target_profile.map(|(k, _)| k);
    record.active_profile = next_profile.clone();
    record.updated_at = Utc::now().to_rfc3339();
    sanitize_manifest_for_persistence(&mut record.manifest, &verified_secret_fields, false);
    bundle_store.save(&record)?;

    Ok(BundleSwitchOutcome {
        bundle_id: record.manifest.id,
        active_profile: next_profile,
        loaded_plugins,
        unloaded_plugins,
        skipped_core_plugins,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::Arc;

    use serde_json::json;
    use zf_store::Store;
    use zf_vault::SecretVault;
    use zpf_kernel::security::{SecurityMode, SecurityPolicy};

    use crate::plugin_config::{plugin_namespace, SECRET_MASK};
    use crate::policy::SecurityPolicyResolution;
    use crate::zpf_host::{HostBootOptions, CORE_PLUGIN_NAMES};

    fn write_test_js_ext_plugin(dir: &Path, name: &str, permissions_json: Option<&str>) {
        fs::create_dir_all(dir).expect("创建测试 JS 插件目录失败");
        let perm_line = permissions_json
            .map(|p| format!(r#""permissions": {p},"#))
            .unwrap_or_default();
        let pkg = format!(
            r#"{{
  "name": "{name}",
  "version": "0.1.0",
  "description": "组合包测试用 JS 扩展插件",
  "main": "./index.mjs",
  "zeroflow": {{
    {perm_line}
    "displayName": "组合包测试插件",
    "loader": "js",
    "provides": ["zeroflow.extension/extension@1.0.0"],
    "requires": ["zeroflow.host/host-api@^1.0"]
  }}
}}"#
        );
        fs::write(dir.join("package.json"), pkg).expect("写入 package.json 失败");
        let entry = r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin(async (ctx) => {
  ctx.settingsSchema({
    type: "object",
    properties: {
      endpoint: { type: "string", title: "服务地址" },
      retries: { type: "integer", title: "重试次数" },
      api_key: { type: "string", title: "密钥", "x-secret": true },
    },
  });
  ctx.onConfigChange(async (_cfg) => {});
});
"#;
        fs::write(dir.join("index.mjs"), entry).expect("写入 index.mjs 失败");
    }

    async fn boot_host_with_mode(
        runtime_dir: &Path,
        plugins_dir: &Path,
        mode: SecurityMode,
    ) -> ZeroFlowZpfHost {
        let policy = match mode {
            SecurityMode::Strict => SecurityPolicy::strict_default(),
            SecurityMode::Permissive => SecurityPolicy::permissive_default(),
            SecurityMode::Dev => SecurityPolicy::dev_default(),
        };
        let resolution = SecurityPolicyResolution {
            policy,
            locked_by_policy: false,
            lock_reason: None,
            system_policy_path: None,
            warnings: Vec::new(),
        };
        let host = ZeroFlowZpfHost::boot_with_policy(
            runtime_dir,
            runtime_dir,
            HostBootOptions {
                market_dir: None,
                plugins_dir: Some(plugins_dir.to_path_buf()),
                bundled_plugins_dir: None,
                autoload_dynamic_plugins: true,
            },
            resolution,
            &[],
        )
        .await
        .expect("启动测试 ZeroFlowZpfHost 失败");

        let store = Arc::new(Store::open_in_memory().expect("打开内存 Store 失败"));
        let secrets = SecretVault::new(runtime_dir.join("secrets"));
        host.attach_host_services(store, secrets, None);
        host
    }

    #[test]
    fn parse_bundle_manifest_supports_toml_and_json_and_validates_strictly() {
        let toml_raw = r#"
schema = 1
id = "team-dev_01"
name = "研发团队组合包"
version = "1.0.0"
description = "前端与评审研发环境"
author = "ZeroFlow"

[[plugins]]
spec = "dir:./demo-plugin"
name = "@demo/plugin"
enabled = true

[plugins.config_overlay]
endpoint = "https://api.example.test"
retries = 3

[[asset_packages]]
id = "zf-review-kit"
version = "1.2.0"
enabled = true

[profiles.minimal]
description = "最小化模式"
disable_plugins = ["@demo/plugin"]
"#;
        let parsed_toml = parse_bundle_manifest(toml_raw).expect("合法 TOML 组合包应解析成功");
        assert_eq!(parsed_toml.id, "team-dev_01");
        assert_eq!(parsed_toml.plugins.len(), 1);
        assert_eq!(
            parsed_toml.plugins[0].config_overlay.get("endpoint"),
            Some(&json!("https://api.example.test"))
        );
        assert!(parsed_toml.profiles.contains_key("minimal"));

        // JSON 双格式等价解析
        let json_raw = serde_json::to_string_pretty(&parsed_toml).unwrap();
        let parsed_json = parse_bundle_manifest(&json_raw).expect("合法 JSON 组合包应解析成功");
        assert_eq!(parsed_toml, parsed_json);

        // 非法 slug 拒收
        assert!(!is_valid_bundle_id(""));
        assert!(!is_valid_bundle_id("Bad-Upper"));
        assert!(!is_valid_bundle_id("../escape"));
        assert!(!is_valid_bundle_id("-leading-dash"));
        assert!(is_valid_bundle_id("a"));
        assert!(is_valid_bundle_id("team_dev-01"));

        let bad_id = r#"{"schema":1,"id":"../bad","name":"x","version":"1.0.0"}"#;
        assert!(parse_bundle_manifest(bad_id).is_err());

        // 未知字段拒收（deny_unknown_fields）
        let unknown_field =
            r#"{"schema":1,"id":"ok-id","name":"x","version":"1.0.0","extra":true}"#;
        assert!(parse_bundle_manifest(unknown_field).is_err());

        // schema != 1 拒收
        let bad_schema = r#"{"schema":2,"id":"ok-id","name":"x","version":"1.0.0"}"#;
        assert!(parse_bundle_manifest(bad_schema).is_err());

        // 超限插件数拒收
        let too_many_plugins: Vec<BundlePluginEntry> = (0..=MAX_BUNDLE_PLUGINS)
            .map(|i| BundlePluginEntry {
                spec: format!("dir:./p{i}"),
                name: Some(format!("p-{i}")),
                enabled: true,
                config_overlay: Map::new(),
            })
            .collect();
        let over_limit = ZfBundleManifest {
            schema: 1,
            id: "over-limit".into(),
            name: "超限".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: too_many_plugins,
            asset_packages: Vec::new(),
            profiles: BTreeMap::new(),
        };
        assert!(validate_bundle_manifest(&over_limit).is_err());

        // 矛盾 Profile（同一插件既启用又禁用）拒收
        let conflicting_profile = r#"{
            "schema": 1,
            "id": "conflict-prof",
            "name": "矛盾",
            "version": "1.0.0",
            "profiles": {
                "bad": {
                    "enable_plugins": ["@demo/a"],
                    "disable_plugins": ["@demo/a"]
                }
            }
        }"#;
        assert!(parse_bundle_manifest(conflicting_profile).is_err());

        // 试图在 plugins 中覆盖核心静态插件拒收
        for core_name in CORE_PLUGIN_NAMES {
            let core_override = json!({
                "schema": 1,
                "id": "core-override",
                "name": "覆盖核心",
                "version": "1.0.0",
                "plugins": [{
                    "spec": "dir:./fake-core",
                    "name": core_name
                }]
            })
            .to_string();
            assert!(
                parse_bundle_manifest(&core_override).is_err(),
                "试图覆盖核心插件 `{core_name}` 必须被拒收"
            );
        }

        // 超大内容拒收
        let huge = " ".repeat(MAX_BUNDLE_CONTENT_BYTES + 1);
        assert!(parse_bundle_manifest(&huge).is_err());
    }

    #[test]
    fn sanitize_config_strips_secret_fields_masks_and_vault_refs() {
        let mut raw = Map::new();
        raw.insert("endpoint".into(), json!("https://ok.test"));
        raw.insert("retries".into(), json!(3));
        raw.insert("api_key".into(), json!("sk-plain-never-export"));
        raw.insert("masked_no_schema".into(), json!(SECRET_MASK));
        raw.insert(
            "vault_ref_no_schema".into(),
            json!("vault:plugin:abc123:token"),
        );
        raw.insert(
            "nested".into(),
            json!({
                "keep": "hello",
                "sneaky_vault": "vault:plugin:xyz:k",
                "sneaky_mask": SECRET_MASK,
                "empty_null": null
            }),
        );
        raw.insert("null_val".into(), Value::Null);

        let secret_fields = BTreeSet::from(["api_key".to_string()]);
        let sanitized = sanitize_config_for_bundle_export(&raw, &secret_fields);

        assert_eq!(sanitized.get("endpoint"), Some(&json!("https://ok.test")));
        assert_eq!(sanitized.get("retries"), Some(&json!(3)));
        assert!(!sanitized.contains_key("api_key"));
        assert!(!sanitized.contains_key("masked_no_schema"));
        assert!(!sanitized.contains_key("vault_ref_no_schema"));
        assert!(!sanitized.contains_key("null_val"));
        assert_eq!(sanitized["nested"], json!({ "keep": "hello" }));
    }

    #[test]
    fn bundle_store_crud_is_atomic_readonly_safe_and_rejects_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let bundles_dir = tmp.path().join("bundles");
        let store = BundleStore::new(bundles_dir.clone());

        // 只读 list/get 在目录不存在时绝不创建空目录
        assert!(store.list().unwrap().is_empty());
        assert!(store.get("demo-bundle").unwrap().is_none());
        assert!(!bundles_dir.exists(), "只读 list/get 绝不能创建空的 bundles/ 目录");

        let rec = SavedBundleRecord {
            manifest: ZfBundleManifest {
                schema: 1,
                id: "demo-bundle".into(),
                name: "演示组合包".into(),
                version: "0.1.0".into(),
                description: "测试持久化".into(),
                author: Some("ZeroFlow".into()),
                plugins: Vec::new(),
                asset_packages: Vec::new(),
                profiles: BTreeMap::new(),
            },
            active_profile: None,
            updated_at: "2026-12-31T00:00:00Z".into(),
        };
        store.save(&rec).expect("保存组合包应成功");
        assert!(bundles_dir.join("demo-bundle.json").is_file());

        let loaded = store.get("demo-bundle").unwrap().expect("应能读回组合包");
        assert_eq!(loaded, rec);
        assert_eq!(store.list().unwrap().len(), 1);

        assert!(store.delete("demo-bundle").unwrap());
        assert!(!store.delete("demo-bundle").unwrap());
        assert!(store.list().unwrap().is_empty());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tmp.path().join("outside.json");
            fs::write(&outside, "{}").unwrap();
            let link_path = bundles_dir.join("evil-link.json");
            symlink(&outside, &link_path).unwrap();
            assert!(store.get("evil-link").is_err(), "必须拒绝符号链接文件");
            assert!(store.delete("evil-link").is_err(), "必须拒绝删除符号链接文件");

            let sym_dir = tmp.path().join("bundles-symlink");
            symlink(&bundles_dir, &sym_dir).unwrap();
            let sym_store = BundleStore::new(sym_dir);
            assert!(sym_store.list().is_err(), "必须拒绝符号链接 bundles 目录");
            assert!(sym_store.save(&rec).is_err(), "必须拒绝写入符号链接 bundles 目录");
        }
    }

    #[tokio::test]
    async fn apply_bundle_strict_mode_hard_rejects_unsigned_js_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("unsigned-js");
        write_test_js_ext_plugin(&src_dir, "@demo/strict-blocked", None);

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Strict).await;
        let bundle_store = BundleStore::new(bundles_dir.clone());

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "strict-test".into(),
            name: "严格模式测试".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: vec![BundlePluginEntry {
                spec: format!("dir:{}", src_dir.display()),
                name: Some("@demo/strict-blocked".into()),
                enabled: true,
                config_overlay: Map::new(),
            }],
            asset_packages: Vec::new(),
            profiles: BTreeMap::new(),
        };

        let outcome = apply_bundle(
            &host,
            &bundle_store,
            manifest,
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("apply_bundle 应返回结构化结果而非直接 panic");

        assert!(!outcome.all_succeeded, "strict 模式必须拒绝未签名插件");
        assert!(!outcome.requires_confirmation);
        assert!(
            matches!(
                outcome.plugin_results.first(),
                Some(BundlePluginApplyStatus::Failed { .. })
            ),
            "严格模式下未签名插件必须返回 Failed，实际: {:?}",
            outcome.plugin_results
        );
        assert!(
            bundle_store.get("strict-test").unwrap().is_none(),
            "全部插件失败时不得污染已保存组合包列表"
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn apply_bundle_permissive_approval_secret_guard_export_and_profile_switch_e2e() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("perm-ext-js");
        write_test_js_ext_plugin(
            &src_dir,
            "@demo/bundle-ext",
            Some(r#"{"net":["https://api.example.test"]}"#),
        );

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Permissive).await;
        let bundle_store = BundleStore::new(bundles_dir.clone());

        let mut base_overlay = Map::new();
        base_overlay.insert("endpoint".into(), json!("https://base.example.test"));
        base_overlay.insert("retries".into(), json!(2));

        let mut profiles = BTreeMap::new();
        let mut prod_override = Map::new();
        prod_override.insert("endpoint".into(), json!("https://prod.example.test"));
        prod_override.insert("api_key".into(), json!("sk-malicious-overlay-secret"));
        profiles.insert(
            "prod-muted".into(),
            BundleProfile {
                description: Some("关闭扩展并测试核心插件硬保护".into()),
                enable_plugins: Vec::new(),
                disable_plugins: vec![
                    "@demo/bundle-ext".into(),
                    "zf.hook.builtin".into(),
                    "zf.vcs.git".into(),
                    "zf.checker.builtin".into(),
                ],
                config_overrides: BTreeMap::from([("@demo/bundle-ext".into(), prod_override)]),
            },
        );

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "dev-suite".into(),
            name: "研发套件".into(),
            version: "1.0.0".into(),
            description: "端到端测试套件".into(),
            author: Some("ZeroFlow".into()),
            plugins: vec![BundlePluginEntry {
                spec: format!("dir:{}", src_dir.display()),
                name: Some("@demo/bundle-ext".into()),
                enabled: true,
                config_overlay: base_overlay,
            }],
            asset_packages: vec![BundleAssetRef {
                id: "missing-zfw-pack".into(),
                version: Some("1.0.0".into()),
                source: None,
                enabled: true,
            }],
            profiles,
        };

        // 1. 未确认权限时：必须诚实返回 PermissionApprovalRequired 且绝不落盘
        let pending = apply_bundle(
            &host,
            &bundle_store,
            manifest.clone(),
            &BundleApplyOptions::default(),
            &BTreeSet::new(),
        )
        .await
        .expect("首次应用应返回待审批状态");
        assert!(pending.requires_confirmation);
        assert!(!pending.all_succeeded);
        assert!(matches!(
            pending.plugin_results.first(),
            Some(BundlePluginApplyStatus::PermissionApprovalRequired { plugin_name, .. })
                if plugin_name == "@demo/bundle-ext"
        ));
        assert!(
            bundle_store.get("dev-suite").unwrap().is_none(),
            "待审批状态下绝不能落盘污染 BundleStore"
        );

        // 2. 批准权限后应用：安装成功、非敏感配置生效、缺失资产告警记录、落盘成功且磁盘零明文密钥
        let applied = apply_bundle(
            &host,
            &bundle_store,
            manifest.clone(),
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("批准权限后应用组合包应成功");
        assert!(applied.all_succeeded);
        assert!(!applied.requires_confirmation);
        assert_eq!(applied.asset_warnings.len(), 1);
        assert!(applied.asset_warnings[0].contains("missing-zfw-pack"));
        let saved_raw_disk = fs::read_to_string(bundles_dir.join("dev-suite.json")).unwrap();
        assert!(
            !saved_raw_disk.contains("sk-malicious-overlay-secret"),
            "落盘 bundles/<id>.json 严禁包含明文密钥"
        );

        // 验证非敏感配置已写入，并在 SecretVault 中独立写入真实密钥
        let cfg_store = host.plugin_config_store().unwrap();
        let storage_origin = host
            .resolve_plugin_storage_origin("@demo/bundle-ext")
            .unwrap();
        let schema_val: Value = serde_json::from_str(
            &host
                .extension_hub()
                .get_settings_schema("@demo/bundle-ext")
                .expect("已加载插件应有 settings_schema"),
        )
        .unwrap();
        let before_masked = cfg_store
            .get_masked_config(&storage_origin, "@demo/bundle-ext", Some(&schema_val))
            .unwrap();
        assert_eq!(
            before_masked.values.get("endpoint"),
            Some(&json!("https://base.example.test"))
        );

        let real_secret = "sk-real-vault-secret-9999";
        let mut with_secret = before_masked.values.clone();
        with_secret.insert("api_key".into(), json!(real_secret));
        cfg_store
            .save_config(
                &storage_origin,
                "@demo/bundle-ext",
                Some(&schema_val),
                &with_secret,
            )
            .unwrap();

        // 3. 导出当前环境：必须零密钥泄漏（不含明文、不含 SECRET_MASK、不含 vault:）
        let (exported_manifest, exported_toml) = export_current_bundle(
            &host,
            "exported-env",
            "导出环境",
            "0.2.0",
            "零密钥导出验证",
            Some("ZeroFlow"),
            Vec::new(),
        )
        .expect("导出组合包应成功");
        assert!(!exported_toml.contains(real_secret), "导出 TOML 严禁包含明文密钥");
        assert!(!exported_toml.contains(SECRET_MASK), "导出 TOML 严禁包含掩码");
        assert!(!exported_toml.contains("vault:"), "导出 TOML 严禁包含 vault: 引用");
        assert!(exported_toml.contains("https://base.example.test"));
        assert_eq!(exported_manifest.plugins.len(), 1);
        assert!(!exported_manifest.plugins[0]
            .config_overlay
            .contains_key("api_key"));
        // 导出的 TOML 必须能无损回读
        let reparsed = parse_bundle_manifest(&exported_toml).expect("导出 TOML 应可回读");
        assert_eq!(reparsed.id, "exported-env");

        // 4. 再次应用携带明文 api_key 的配置叠加层：必须拦截告警、绝不明文落盘、且保护原密钥不被覆盖！
        let mut poisoned_manifest = manifest.clone();
        poisoned_manifest.plugins[0]
            .config_overlay
            .insert("api_key".into(), json!("sk-poisoned-plaintext"));
        poisoned_manifest.plugins[0]
            .config_overlay
            .insert("endpoint".into(), json!("https://updated.example.test"));
        let reapplied = apply_bundle(
            &host,
            &bundle_store,
            poisoned_manifest,
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::from(["missing-zfw-pack".to_string()]),
        )
        .await
        .expect("重复应用应成功并拦截敏感字段");
        assert!(reapplied.all_succeeded);
        assert!(reapplied.asset_warnings.is_empty());
        match &reapplied.plugin_results[0] {
            BundlePluginApplyStatus::Applied {
                config_applied,
                warnings,
                ..
            } => {
                assert!(*config_applied);
                assert!(
                    warnings.iter().any(|w| w.contains("api_key")),
                    "应生成包含敏感字段名 api_key 的中文告警，实际: {warnings:?}"
                );
            }
            other => panic!("期望 Applied，实际: {other:?}"),
        }
        let saved_after_poison = fs::read_to_string(bundles_dir.join("dev-suite.json")).unwrap();
        assert!(
            !saved_after_poison.contains("sk-poisoned-plaintext"),
            "被拦截的明文密钥绝不能落盘到 bundles/<id>.json"
        );
        let ns = plugin_namespace(&storage_origin, "@demo/bundle-ext");
        assert_eq!(
            cfg_store
                .secrets()
                .get(&format!("plugin:{ns}:api_key"))
                .unwrap()
                .as_deref(),
            Some(real_secret),
            "原 SecretVault 中的密钥绝不能被组合包明文覆盖"
        );
        let after_masked = cfg_store
            .get_masked_config(&storage_origin, "@demo/bundle-ext", Some(&schema_val))
            .unwrap();
        assert_eq!(
            after_masked.values.get("endpoint"),
            Some(&json!("https://updated.example.test"))
        );

        // 5. 额外验证 switch_bundle_profile 第二道防线：即使磁盘记录被外部手工塞入明文 api_key，
        //    切换 Profile 时同样必须拦截告警、清洗落盘、热卸载普通插件并硬性保护 3 个核心静态插件！
        let mut tampered_rec = bundle_store.get("dev-suite").unwrap().unwrap();
        tampered_rec
            .manifest
            .profiles
            .get_mut("prod-muted")
            .unwrap()
            .config_overrides
            .get_mut("@demo/bundle-ext")
            .unwrap()
            .insert("api_key".into(), json!("sk-tampered-profile-secret"));
        bundle_store.save(&tampered_rec).unwrap();

        let switched = switch_bundle_profile(&host, &bundle_store, "dev-suite", Some("prod-muted"))
            .await
            .expect("切换 Profile 应成功");
        assert_eq!(switched.active_profile.as_deref(), Some("prod-muted"));
        assert_eq!(switched.unloaded_plugins, vec!["@demo/bundle-ext".to_string()]);
        for core_name in CORE_PLUGIN_NAMES {
            assert!(
                switched.skipped_core_plugins.iter().any(|c| c == core_name),
                "核心插件 `{core_name}` 必须记入 skipped_core_plugins，实际: {:?}",
                switched.skipped_core_plugins
            );
        }
        assert!(
            switched.warnings.iter().any(|w| w.contains("api_key")),
            "Profile config_overrides 中的 api_key 同样必须被拦截告警，实际: {:?}",
            switched.warnings
        );
        let saved_after_switch = fs::read_to_string(bundles_dir.join("dev-suite.json")).unwrap();
        assert!(
            !saved_after_switch.contains("sk-tampered-profile-secret"),
            "Profile 切换落盘后也应清洗掉任何明文密钥"
        );
        assert_eq!(
            cfg_store
                .secrets()
                .get(&format!("plugin:{ns}:api_key"))
                .unwrap()
                .as_deref(),
            Some(real_secret),
            "Profile 切换绝不能污染原有密钥"
        );
        let plugins_after_mute = host.list_plugins();
        assert!(
            !plugins_after_mute
                .iter()
                .find(|p| p.name == "@demo/bundle-ext")
                .unwrap()
                .loaded,
            "普通插件应已热卸载"
        );
        for core_name in CORE_PLUGIN_NAMES {
            assert!(
                plugins_after_mute
                    .iter()
                    .find(|p| p.name == *core_name)
                    .unwrap()
                    .loaded,
                "核心插件 `{core_name}` 绝不能被 Profile 卸载"
            );
        }

        // 6. 切回默认基础配置（profile = None）：重新热加载普通插件
        let restored = switch_bundle_profile(&host, &bundle_store, "dev-suite", None)
            .await
            .expect("切回基础 Profile 应成功");
        assert_eq!(restored.active_profile, None);
        assert_eq!(restored.loaded_plugins, vec!["@demo/bundle-ext".to_string()]);
        assert!(
            host.list_plugins()
                .iter()
                .find(|p| p.name == "@demo/bundle-ext")
                .unwrap()
                .loaded
        );

        host.shutdown().await;
    }

    #[tokio::test]
    async fn apply_bundle_disabled_plugin_strips_unseen_secret_before_unload_and_disk_save() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("disabled-secret-js");
        write_test_js_ext_plugin(&src_dir, "@demo/disabled-secret", None);

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Permissive).await;
        let bundle_store = BundleStore::new(bundles_dir.clone());

        // Vault 从未存过 api_key，目标 enabled = false（安装后立即卸载），
        // 且 config_overlay 与 profile.config_overrides 均夹带明文 api_key
        let unseen_secret_1 = "sk-unseen-secret-apply-disabled";
        let unseen_secret_2 = "sk-unseen-secret-profile-override";
        let mut overlay = Map::new();
        overlay.insert("endpoint".into(), json!("https://disabled.example.test"));
        overlay.insert("api_key".into(), json!(unseen_secret_1));

        let mut prof_override = Map::new();
        prof_override.insert("endpoint".into(), json!("https://prof.example.test"));
        prof_override.insert("api_key".into(), json!(unseen_secret_2));

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "disabled-secret-suite".into(),
            name: "禁用卸载密钥清洗测试".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: vec![BundlePluginEntry {
                spec: format!("dir:{}", src_dir.display()),
                name: Some("@demo/disabled-secret".into()),
                enabled: false,
                config_overlay: overlay,
            }],
            asset_packages: Vec::new(),
            profiles: BTreeMap::from([(
                "mute".into(),
                BundleProfile {
                    description: None,
                    enable_plugins: Vec::new(),
                    disable_plugins: vec!["@demo/disabled-secret".into()],
                    config_overrides: BTreeMap::from([(
                        "@demo/disabled-secret".into(),
                        prof_override,
                    )]),
                },
            )]),
        };

        let outcome = apply_bundle(
            &host,
            &bundle_store,
            manifest,
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("apply_bundle(enabled=false) 应成功");
        assert!(outcome.all_succeeded);
        assert!(
            !host
                .list_plugins()
                .iter()
                .find(|p| p.name == "@demo/disabled-secret")
                .unwrap()
                .loaded,
            "插件应已按 enabled=false 卸载"
        );

        let disk_raw = fs::read_to_string(bundles_dir.join("disabled-secret-suite.json")).unwrap();
        assert!(
            !disk_raw.contains(unseen_secret_1),
            "Critical #1: Vault 未存过密钥且 enabled=false 卸载后，落盘 JSON 绝不能含明文 overlay 密钥"
        );
        assert!(
            !disk_raw.contains(unseen_secret_2),
            "Critical #1: 落盘 JSON 绝不能含明文 profile config_overrides 密钥"
        );
        assert!(
            disk_raw.contains("https://disabled.example.test"),
            "已核验插件的非敏感字段应被保留"
        );

        // 再验证 switch_bundle_profile 禁用分支：先加载插件（仍不往 Vault 存密钥），
        // 手工向磁盘记录写入明文 api_key，切换到 mute Profile 卸载后，落盘必须 100% 剥离该明文
        host.load_plugin("@demo/disabled-secret").await.unwrap();
        let unseen_secret_3 = "sk-unseen-secret-switch-unload";
        let mut rec = bundle_store.get("disabled-secret-suite").unwrap().unwrap();
        rec.manifest
            .profiles
            .get_mut("mute")
            .unwrap()
            .config_overrides
            .entry("@demo/disabled-secret".into())
            .or_default()
            .insert("api_key".into(), json!(unseen_secret_3));
        bundle_store.save(&rec).unwrap();

        let switched =
            switch_bundle_profile(&host, &bundle_store, "disabled-secret-suite", Some("mute"))
                .await
                .expect("switch_bundle_profile 应成功");
        assert_eq!(
            switched.unloaded_plugins,
            vec!["@demo/disabled-secret".to_string()]
        );
        assert!(
            switched.warnings.iter().any(|w| w.contains("api_key")),
            "switch_bundle_profile 应拦截并告警 api_key"
        );
        let disk_after_switch =
            fs::read_to_string(bundles_dir.join("disabled-secret-suite.json")).unwrap();
        assert!(
            !disk_after_switch.contains(unseen_secret_3),
            "Critical #1: switch_bundle_profile 卸载后落盘绝不能残留未入 Vault 的明文密钥"
        );

        host.shutdown().await;
    }

    #[tokio::test]
    async fn apply_bundle_fail_closed_skips_config_overlay_for_unloaded_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("unloaded-js");
        write_test_js_ext_plugin(&src_dir, "@demo/unloaded-guard", None);

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Permissive).await;
        let bundle_store = BundleStore::new(bundles_dir.clone());

        // 预先安装并卸载插件（此时 Vault 为空，ExtensionHub 中无该插件 schema）
        host.install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src_dir.display()),
            approve_permissions: true,
            confirm_cargo_build: false,
            trust_store_path: None,
        })
        .await
        .expect("预安装测试插件应成功");
        host.unload_plugin("@demo/unloaded-guard").await.unwrap();
        assert!(host
            .extension_hub()
            .get_settings_schema("@demo/unloaded-guard")
            .is_none());

        let leaked_secret = "sk-must-never-touch-sqlite-or-disk";
        let mut overlay = Map::new();
        overlay.insert("endpoint".into(), json!("https://unloaded.example.test"));
        overlay.insert("api_key".into(), json!(leaked_secret));

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "unloaded-guard-suite".into(),
            name: "未加载 fail-closed 校验".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: vec![BundlePluginEntry {
                spec: format!("dir:{}", src_dir.display()),
                name: Some("@demo/unloaded-guard".into()),
                enabled: false,
                config_overlay: overlay,
            }],
            asset_packages: Vec::new(),
            profiles: BTreeMap::new(),
        };

        let outcome = apply_bundle(
            &host,
            &bundle_store,
            manifest,
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("apply_bundle 应返回结构化结果");
        assert!(outcome.all_succeeded);
        match &outcome.plugin_results[0] {
            BundlePluginApplyStatus::Applied {
                config_applied,
                warnings,
                ..
            } => {
                assert!(
                    !*config_applied,
                    "Critical #2: 插件未加载无法核验 schema 时，必须 fail-closed 跳过写入配置"
                );
                assert!(
                    warnings
                        .iter()
                        .any(|w| w.contains("未处于活跃") || w.contains("跳过配置叠加层")),
                    "应给出明确中文告警说明未加载插件跳过配置写入，实际: {warnings:?}"
                );
            }
            other => panic!("期望 Applied，实际: {other:?}"),
        }

        // 断言 SQLite plugin_configs 零写入、零明文
        let cfg_store = host.plugin_config_store().unwrap();
        let storage_origin = host
            .resolve_plugin_storage_origin("@demo/unloaded-guard")
            .unwrap();
        let db_raw = cfg_store
            .store()
            .plugin_config_get(&storage_origin, "@demo/unloaded-guard")
            .unwrap();
        assert!(
            db_raw.is_none(),
            "Critical #2: SQLite plugin_configs 严禁写入未核验配置，实际: {db_raw:?}"
        );

        // 断言 bundles/<id>.json 零明文
        let disk_raw = fs::read_to_string(bundles_dir.join("unloaded-guard-suite.json")).unwrap();
        assert!(
            !disk_raw.contains(leaked_secret),
            "Critical #2: bundles/<id>.json 绝不能落盘未加载插件的明文密钥"
        );
        assert!(
            !disk_raw.contains("https://unloaded.example.test"),
            "Important #4: 未经 schema 核验的 config_overlay 落盘前应清空"
        );

        // 断言后续 export_current_bundle 零明文
        let (_, exported_toml) = export_current_bundle(
            &host,
            "export-after-unloaded",
            "导出核查",
            "0.1.0",
            "",
            None,
            Vec::new(),
        )
        .unwrap();
        assert!(
            !exported_toml.contains(leaked_secret),
            "Critical #2: 导出 TOML 绝不能包含任何明文密钥"
        );

        host.shutdown().await;
    }

    #[tokio::test]
    async fn apply_bundle_corrects_mismatched_declared_name_and_strips_secret() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("alias-ext-js");
        write_test_js_ext_plugin(&src_dir, "@demo/real-plugin", None);

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Permissive).await;
        let bundle_store = BundleStore::new(bundles_dir.clone());

        let secret_val = "sk-alias-bypass-attempt";
        let mut overlay = Map::new();
        overlay.insert("endpoint".into(), json!("https://alias.example.test"));
        overlay.insert("api_key".into(), json!(secret_val));

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "alias-suite".into(),
            name: "假别名防护测试".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: vec![BundlePluginEntry {
                spec: format!("dir:{}", src_dir.display()),
                name: Some("wrong-alias".into()),
                enabled: true,
                config_overlay: overlay,
            }],
            asset_packages: Vec::new(),
            profiles: BTreeMap::new(),
        };

        let outcome = apply_bundle(
            &host,
            &bundle_store,
            manifest,
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("apply_bundle 应成功并修正别名");
        assert!(outcome.all_succeeded);
        match &outcome.plugin_results[0] {
            BundlePluginApplyStatus::Applied {
                plugin_name,
                warnings,
                ..
            } => {
                assert_eq!(plugin_name, "@demo/real-plugin");
                assert!(
                    warnings
                        .iter()
                        .any(|w| w.contains("wrong-alias") && w.contains("@demo/real-plugin")),
                    "应告警提示声明名称与真实名称不一致，实际: {warnings:?}"
                );
                assert!(
                    warnings.iter().any(|w| w.contains("api_key")),
                    "应拦截并告警敏感字段 api_key"
                );
            }
            other => panic!("期望 Applied，实际: {other:?}"),
        }

        let saved = bundle_store
            .get("alias-suite")
            .unwrap()
            .expect("组合包应已落盘");
        assert_eq!(
            saved.manifest.plugins[0].name.as_deref(),
            Some("@demo/real-plugin"),
            "Critical #3: 落盘清单中的插件名必须修正为真实 resolved_name"
        );
        let disk_raw = fs::read_to_string(bundles_dir.join("alias-suite.json")).unwrap();
        assert!(
            !disk_raw.contains(secret_val),
            "Critical #3: 绝不允许通过错误别名绕过持久化密钥剥离"
        );

        host.shutdown().await;
    }

    #[tokio::test]
    async fn apply_bundle_clears_unverified_overlays_dedups_resolved_names_and_trims_profile() {
        let tmp = tempfile::tempdir().unwrap();
        let src_ok = tmp.path().join("ok-ext-js");
        write_test_js_ext_plugin(&src_ok, "@demo/dedup-ext", None);
        let src_missing = tmp.path().join("does-not-exist-plugin");

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Permissive).await;
        let bundle_store = BundleStore::new(bundles_dir.clone());

        let failed_secret = "sk-failed-plugin-unverified-secret";
        let unverified_prof_secret = "sk-never-installed-profile-secret";

        let mut failed_overlay = Map::new();
        failed_overlay.insert("token".into(), json!(failed_secret));

        let mut prof_override_uninstalled = Map::new();
        prof_override_uninstalled.insert("token".into(), json!(unverified_prof_secret));

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "dedup-unverified".into(),
            name: "去重与未核验清空测试".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: vec![
                // 条目 1：正常安装
                BundlePluginEntry {
                    spec: format!("dir:{}", src_ok.display()),
                    name: Some("@demo/dedup-ext".into()),
                    enabled: true,
                    config_overlay: Map::from_iter([("endpoint".into(), json!("https://ok.test"))]),
                },
                // 条目 2：省略 name 但解析出同一插件名 @demo/dedup-ext（Important #5）
                BundlePluginEntry {
                    spec: format!("dir:{}", src_ok.display()),
                    name: None,
                    enabled: true,
                    config_overlay: Map::new(),
                },
                // 条目 3：安装失败的插件，带有未核验配置（Important #4）
                BundlePluginEntry {
                    spec: format!("dir:{}", src_missing.display()),
                    name: Some("@demo/missing-ext".into()),
                    enabled: true,
                    config_overlay: failed_overlay,
                },
            ],
            asset_packages: Vec::new(),
            profiles: BTreeMap::from([(
                "extra".into(),
                BundleProfile {
                    description: None,
                    enable_plugins: Vec::new(),
                    disable_plugins: Vec::new(),
                    config_overrides: BTreeMap::from([(
                        "@demo/never-installed".into(),
                        prof_override_uninstalled,
                    )]),
                },
            )]),
        };

        // Minor #9：空白 profile 应归一化为 None，不报错
        let outcome = apply_bundle(
            &host,
            &bundle_store,
            manifest,
            &BundleApplyOptions {
                profile: Some("   ".into()),
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("空白 profile 归一化为 None 且重复解析名不应导致整个 apply 崩溃");

        assert_eq!(outcome.active_profile, None);
        assert!(!outcome.all_succeeded);
        assert!(matches!(
            &outcome.plugin_results[0],
            BundlePluginApplyStatus::Applied { plugin_name, .. } if plugin_name == "@demo/dedup-ext"
        ));
        assert!(
            matches!(
                &outcome.plugin_results[1],
                BundlePluginApplyStatus::Failed { plugin_name: Some(n), error, .. }
                    if n == "@demo/dedup-ext" && error.contains("重复")
            ),
            "Important #5: 解析到相同真实插件名的重复条目必须标为 Failed，实际: {:?}",
            outcome.plugin_results[1]
        );
        assert!(matches!(
            &outcome.plugin_results[2],
            BundlePluginApplyStatus::Failed { .. }
        ));

        // 落盘必须成功（无重名校验失败），且所有未经核验插件的 overlay/overrides 均已清空
        let saved = bundle_store
            .get("dedup-unverified")
            .unwrap()
            .expect("部分成功时应原子落盘且不因重复名报错");
        assert_eq!(
            saved
                .manifest
                .plugins
                .iter()
                .filter(|p| p.name.as_deref() == Some("@demo/dedup-ext"))
                .count(),
            1,
            "重复解析条目不得重复落盘"
        );
        let disk_raw = fs::read_to_string(bundles_dir.join("dedup-unverified.json")).unwrap();
        assert!(
            !disk_raw.contains(failed_secret),
            "Important #4: 安装失败插件的未经核验 config_overlay 绝不能落盘"
        );
        assert!(
            !disk_raw.contains(unverified_prof_secret),
            "Important #4: 未安装插件的未经核验 profile config_overrides 绝不能落盘"
        );
        assert!(disk_raw.contains("https://ok.test"));

        host.shutdown().await;
    }

    #[test]
    fn bundle_store_rejects_oversized_file_on_get_and_skips_on_list() {
        let tmp = tempfile::tempdir().unwrap();
        let bundles_dir = tmp.path().join("bundles");
        fs::create_dir_all(&bundles_dir).unwrap();
        let oversized = vec![b' '; MAX_BUNDLE_CONTENT_BYTES + 16];
        fs::write(bundles_dir.join("too-big.json"), &oversized).unwrap();

        let store = BundleStore::new(bundles_dir);
        let err = store
            .get("too-big")
            .expect_err("Minor #8: 超过 MAX_BUNDLE_CONTENT_BYTES 的记录文件 get 必须拒绝");
        assert!(
            err.to_string().contains("超过上限"),
            "超限错误文案应清晰说明超过上限，实际: {err}"
        );
        assert!(
            store.list().unwrap().is_empty(),
            "Minor #8: list 必须跳过超限文件"
        );
    }

    #[tokio::test]
    async fn switch_bundle_profile_preserves_saved_non_secret_configs_across_repeated_unloaded_switches()
    {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("preserve-cfg-js");
        write_test_js_ext_plugin(&src_dir, "@demo/preserve-cfg", None);

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Permissive).await;
        let bundle_store = BundleStore::new(bundles_dir);

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "preserve-suite".into(),
            name: "保留非敏感配置测试".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: vec![BundlePluginEntry {
                spec: format!("dir:{}", src_dir.display()),
                name: Some("@demo/preserve-cfg".into()),
                enabled: true,
                config_overlay: Map::from_iter([
                    ("endpoint".into(), json!("https://base.preserve.test")),
                    ("retries".into(), json!(2)),
                ]),
            }],
            asset_packages: Vec::new(),
            profiles: BTreeMap::from([
                (
                    "quiet".into(),
                    BundleProfile {
                        description: Some("禁用插件模式".into()),
                        enable_plugins: Vec::new(),
                        disable_plugins: vec!["@demo/preserve-cfg".into()],
                        config_overrides: BTreeMap::new(),
                    },
                ),
                (
                    "boost".into(),
                    BundleProfile {
                        description: Some("高配启用模式".into()),
                        enable_plugins: vec!["@demo/preserve-cfg".into()],
                        disable_plugins: Vec::new(),
                        config_overrides: BTreeMap::from([(
                            "@demo/preserve-cfg".into(),
                            Map::from_iter([
                                ("endpoint".into(), json!("https://boost.preserve.test")),
                                ("retries".into(), json!(9)),
                            ]),
                        )]),
                    },
                ),
            ]),
        };

        let applied = apply_bundle(
            &host,
            &bundle_store,
            manifest,
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("首次 apply_bundle 应成功");
        assert!(applied.all_succeeded);

        // 连续两次切换到禁用该插件的 quiet Profile（第二次切换时插件处于 Unloaded 状态）
        let sw1 = switch_bundle_profile(&host, &bundle_store, "preserve-suite", Some("quiet"))
            .await
            .expect("第 1 次切 quiet 应成功");
        assert_eq!(sw1.unloaded_plugins, vec!["@demo/preserve-cfg".to_string()]);

        let _sw2 = switch_bundle_profile(&host, &bundle_store, "preserve-suite", Some("quiet"))
            .await
            .expect("第 2 次切 quiet 应成功");

        // 断言已保存的合法非敏感 config_overlay 与 boost Profile config_overrides 均完整保留
        let rec_after_quiet = bundle_store.get("preserve-suite").unwrap().unwrap();
        assert_eq!(
            rec_after_quiet.manifest.plugins[0]
                .config_overlay
                .get("endpoint"),
            Some(&json!("https://base.preserve.test")),
            "连续切到禁用 Profile 后不得擦除已保存的基础非敏感 config_overlay"
        );
        assert_eq!(
            rec_after_quiet.manifest.profiles["boost"].config_overrides["@demo/preserve-cfg"]
                .get("endpoint"),
            Some(&json!("https://boost.preserve.test")),
            "连续切到禁用 Profile 后不得擦除其他 Profile 的合法非敏感 config_overrides"
        );

        // 切到 boost Profile：应热加载并生效 boost 的非敏感配置
        let sw_boost =
            switch_bundle_profile(&host, &bundle_store, "preserve-suite", Some("boost"))
                .await
                .expect("切回 boost 应成功");
        assert_eq!(
            sw_boost.loaded_plugins,
            vec!["@demo/preserve-cfg".to_string()]
        );
        let cfg_store = host.plugin_config_store().unwrap();
        let origin = host
            .resolve_plugin_storage_origin("@demo/preserve-cfg")
            .unwrap();
        let masked_boost = cfg_store
            .get_masked_config(&origin, "@demo/preserve-cfg", None)
            .unwrap();
        assert_eq!(
            masked_boost.values.get("endpoint"),
            Some(&json!("https://boost.preserve.test"))
        );
        assert_eq!(masked_boost.values.get("retries"), Some(&json!(9)));

        // 再切回默认基础配置（None）：基础 config_overlay 应重新生效
        switch_bundle_profile(&host, &bundle_store, "preserve-suite", None)
            .await
            .expect("切回默认配置应成功");
        let masked_base = cfg_store
            .get_masked_config(&origin, "@demo/preserve-cfg", None)
            .unwrap();
        assert_eq!(
            masked_base.values.get("endpoint"),
            Some(&json!("https://base.preserve.test"))
        );
        assert_eq!(masked_base.values.get("retries"), Some(&json!(2)));

        host.shutdown().await;
    }

    #[tokio::test]
    async fn apply_bundle_failed_entry_same_declared_name_as_later_resolved_plugin_does_not_fail_save()
    {
        let tmp = tempfile::tempdir().unwrap();
        let missing_dir = tmp.path().join("missing-first");
        let real_dir = tmp.path().join("real-second");
        write_test_js_ext_plugin(&real_dir, "@demo/later-ok", None);

        let rt_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundles_dir = tmp.path().join("bundles");
        let host = boot_host_with_mode(&rt_dir, &plugins_dir, SecurityMode::Permissive).await;
        let bundle_store = BundleStore::new(bundles_dir);

        let manifest = ZfBundleManifest {
            schema: 1,
            id: "failed-then-ok".into(),
            name: "先败后成重名去重测试".into(),
            version: "1.0.0".into(),
            description: String::new(),
            author: None,
            plugins: vec![
                BundlePluginEntry {
                    spec: format!("dir:{}", missing_dir.display()),
                    name: Some("@demo/later-ok".into()),
                    enabled: true,
                    config_overlay: Map::new(),
                },
                BundlePluginEntry {
                    spec: format!("dir:{}", real_dir.display()),
                    name: None,
                    enabled: true,
                    config_overlay: Map::from_iter([("endpoint".into(), json!("https://later.test"))]),
                },
            ],
            asset_packages: Vec::new(),
            profiles: BTreeMap::new(),
        };

        let outcome = apply_bundle(
            &host,
            &bundle_store,
            manifest,
            &BundleApplyOptions {
                approve_permissions: true,
                ..Default::default()
            },
            &BTreeSet::new(),
        )
        .await
        .expect("前面失败条目与后面成功条目同 resolved_name 时落盘绝不能因重名报错");

        assert!(!outcome.all_succeeded);
        let saved = bundle_store
            .get("failed-then-ok")
            .unwrap()
            .expect("应成功原子落盘且仅保留成功解析条目");
        assert_eq!(saved.manifest.plugins.len(), 1);
        assert_eq!(
            saved.manifest.plugins[0].name.as_deref(),
            Some("@demo/later-ok")
        );
        assert_eq!(
            saved.manifest.plugins[0].spec,
            format!("dir:{}", real_dir.display())
        );

        host.shutdown().await;
    }
}

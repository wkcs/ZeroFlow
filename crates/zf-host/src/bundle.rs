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

use crate::installer_bridge::{normalize_install_spec, InstallPluginOutcome, InstallPluginRequest};
use crate::plugin_config::{extract_secret_fields, SECRET_MASK};
use crate::zpf_host::{
    discover_dynamic_plugins, is_core_plugin, PluginDescriptor, ZeroFlowZpfHost,
};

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
    "zpf.loader.wasm",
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

/// 仅成功登记且未声明配置模式时返回 Ok(None)，登记失败与模式损坏一律拒绝。
fn checked_bundle_schema(host: &ZeroFlowZpfHost, name: &str) -> Result<Option<Value>> {
    let raw = host
        .extension_hub()
        .checked_settings_schema(name)
        .map_err(anyhow::Error::msg)?;
    raw.map(|raw| serde_json::from_str(&raw))
        .transpose()
        .context("插件配置模式解析失败")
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
            || host.is_bundled_preinstalled_plugin(&p.name)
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
            if let (Ok(storage_origin), Ok(schema_opt)) = (
                host.resolve_plugin_storage_origin(&p.name),
                checked_bundle_schema(host, &p.name),
            ) {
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

/// 本地保存成功应用的真实插件名及规范化来源，不从外部配方或 Profile 推断成员。
/// 旧记录可能混有安装失败的占位条目，缺少此表时必须重新应用才能取得成员资格。
#[derive(Serialize, Deserialize)]
struct StoredBundle<T> {
    #[serde(flatten)]
    record: T,
    #[serde(default)]
    resolved_members: BTreeMap<String, String>,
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
            if let Ok(Some(stored)) = self.get_stored(stem) {
                records.push(stored.record);
            }
        }
        records.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        Ok(records)
    }

    /// 按组合包 ID 读取单条记录（只读，不创建目录，严格拒绝符号链接与超大文件）。
    pub fn get(&self, bundle_id: &str) -> Result<Option<SavedBundleRecord>> {
        Ok(self.get_stored(bundle_id)?.map(|stored| stored.record))
    }

    fn get_stored(&self, bundle_id: &str) -> Result<Option<StoredBundle<SavedBundleRecord>>> {
        let path = self.record_path(bundle_id)?;
        if !self.check_dir_safe_if_exists()? {
            return Ok(None);
        }
        let Some(raw) = Self::read_bounded_record_file(&path)? else {
            return Ok(None);
        };
        let mut stored: StoredBundle<SavedBundleRecord> = serde_json::from_str(&raw)
            .with_context(|| format!("解析组合包记录 `{}` 失败", path.display()))?;
        let rec = &stored.record;
        validate_bundle_manifest(&rec.manifest)?;
        if rec.manifest.id != bundle_id {
            bail!(
                "组合包记录 `{}` 内部 ID `{}` 与文件名不匹配",
                path.display(),
                rec.manifest.id
            );
        }
        // 旧版记录缺少成功成员表，配置可能包含未过滤的密钥。只清理读出的副本。
        let manifest = &mut stored.record.manifest;
        Self::retain_matching_members(manifest, &mut stored.resolved_members);
        for entry in &mut manifest.plugins {
            if !entry
                .name
                .as_ref()
                .is_some_and(|name| stored.resolved_members.contains_key(name))
            {
                entry.config_overlay.clear();
            }
        }
        for profile in manifest.profiles.values_mut() {
            profile
                .config_overrides
                .retain(|name, _| stored.resolved_members.contains_key(name));
        }
        Ok(Some(stored))
    }

    /// 原子保存组合包记录（写同目录随机 `.tmp` 后 `fs::rename` 替换，拦截符号链接）。
    pub fn save(&self, record: &SavedBundleRecord) -> Result<()> {
        // 普通编辑只能保留原有成员，新增或修改来源必须通过 apply_bundle 重新核验。
        let mut resolved_members = self
            .get_stored(&record.manifest.id)?
            .map(|stored| stored.resolved_members)
            .unwrap_or_default();
        Self::retain_matching_members(&record.manifest, &mut resolved_members);
        self.save_stored(record, resolved_members)
    }

    fn retain_matching_members(
        manifest: &ZfBundleManifest,
        members: &mut BTreeMap<String, String>,
    ) {
        members.retain(|name, spec| {
            manifest
                .plugins
                .iter()
                .any(|entry| entry.name.as_ref() == Some(name) && entry.spec == *spec)
        });
    }

    fn save_stored(
        &self,
        record: &SavedBundleRecord,
        resolved_members: BTreeMap<String, String>,
    ) -> Result<()> {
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

        let json_bytes = serde_json::to_vec_pretty(&StoredBundle {
            record,
            resolved_members,
        })
        .context("序列化组合包持久化记录失败")?;
        if json_bytes.len() > MAX_BUNDLE_CONTENT_BYTES {
            bail!("组合包持久化记录超过上限（最大 {MAX_BUNDLE_CONTENT_BYTES} 字节）");
        }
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
    if !host.is_plugin_healthy_active(plugin_name) {
        return None;
    }
    let schema_opt = checked_bundle_schema(host, plugin_name).ok()?;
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
            "插件 `{plugin_name}` 当前未处于活跃加载状态或配置模式校验失败，无法核验 settings_schema 中的 x-secret 敏感字段；出于安全合规要求已跳过配置叠加层写入，请先启用插件后再配置"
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

/// 仅保留已核验配置。切换时可保留此前已清洗、当前仍未加载的合法成员的非敏感配置，
/// 活跃插件的配置模式被拒绝时则清空，不能将错误当作插件未声明模式。
fn sanitize_manifest_for_persistence(
    manifest: &mut ZfBundleManifest,
    verified_secret_fields: &BTreeMap<String, BTreeSet<String>>,
    preserve_unloaded: &BTreeSet<String>,
) {
    let empty_secrets = BTreeSet::new();
    let sanitize = |name: Option<&String>, values: &mut Map<String, Value>| {
        let secrets = name.and_then(|n| {
            verified_secret_fields
                .get(n)
                .or_else(|| preserve_unloaded.contains(n).then_some(&empty_secrets))
        });
        if let Some(fields) = secrets {
            *values = sanitize_config_for_bundle_export(values, fields);
        } else {
            values.clear();
        }
    };
    for entry in &mut manifest.plugins {
        sanitize(entry.name.as_ref(), &mut entry.config_overlay);
    }
    for prof in manifest.profiles.values_mut() {
        prof.config_overrides.retain(|name, values| {
            sanitize(Some(name), values);
            !values.is_empty()
        });
    }
}

/// 在安装器替换目录、写锁和热加载之前核验真实名称。允许同来源原位升级。
fn check_bundle_install(
    host: &ZeroFlowZpfHost,
    resolved_names: &BTreeSet<String>,
    candidate: zpf_installer::InstallCandidate<'_>,
) -> zpf_installer::Result<()> {
    use zpf_installer::InstallError::SecurityDenied;

    let name = candidate.name;
    if is_reserved_or_core_plugin(name) || host.is_protected_plugin(name) {
        return Err(SecurityDenied(format!(
            "受保护或核心插件 `{name}` 禁止通过组合包覆盖"
        )));
    }
    if resolved_names.contains(name) {
        return Err(SecurityDenied(format!(
            "组合包重复解析到插件 `{name}`，已拒绝重复安装"
        )));
    }

    let target = host.plugins_dir().join(candidate.install_dir_rel);
    let same_install = candidate
        .lock
        .plugins
        .get(candidate.origin)
        .is_some_and(|old| old.name == name && old.install_dir_rel == candidate.install_dir_rel);
    let conflicting_lock = candidate
        .lock
        .plugins
        .iter()
        .any(|(origin, old)| old.name == name && (origin != candidate.origin || !same_install));
    let discovered = discover_dynamic_plugins(host.plugins_dir())
        .map_err(|e| SecurityDenied(format!("无法核验插件 `{name}` 的安装来源：{e}")))?;
    let conflicting_dir = discovered.iter().any(|p| p.name == name && p.dir != target);
    let target_available = match fs::symlink_metadata(&target) {
        Ok(meta) => same_install && meta.is_dir(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    if conflicting_lock
        || conflicting_dir
        || !target_available
        || (!same_install && host.is_plugin_active_in_kernel(name))
    {
        return Err(SecurityDenied(format!(
            "插件 `{name}` 已有其他来源或安装目录被占用，已拒绝覆盖"
        )));
    }
    Ok(())
}

/// 宿主列表会合并同名磁盘条目。只有唯一来源的普通插件才能按名称启停和配置。
fn matches_installed_source(host: &ZeroFlowZpfHost, plugin: &PluginDescriptor, spec: &str) -> bool {
    plugin.tier == "normal"
        && !is_reserved_or_core_plugin(&plugin.name)
        && !host.is_protected_plugin(&plugin.name)
        && plugin.error.is_none()
        && plugin.spec.as_deref() == Some(spec)
        && discover_dynamic_plugins(host.plugins_dir())
            .is_ok_and(|plugins| plugins.iter().filter(|p| p.name == plugin.name).count() == 1)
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

    // 仅收集已解析成员在卸载前核验的字段，避免借用无关同名插件的配置模式。
    let mut verified_secret_fields = BTreeMap::new();

    let mut saved_manifest = manifest.clone();
    let mut kept_plugins: Vec<BundlePluginEntry> = Vec::with_capacity(manifest.plugins.len());
    let mut resolved_members = BTreeMap::new();
    let mut resolved_names: BTreeSet<String> = BTreeSet::new();
    let mut plugin_results = Vec::with_capacity(manifest.plugins.len());
    let mut requires_confirmation = false;
    let mut any_failed = false;
    let mut any_applied = false;
    // 在批量应用循环前采集一次已安装快照，避免每处理一个成员都全量重扫与哈希预置插件目录
    let mut installed_snapshot = host.list_plugins();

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

        // 锁定的安装来源优先于安装目录，目录只是宿主存放已安装副本的位置。
        let existing_healthy = installed_snapshot
            .iter()
            .find(|p| p.error.is_none() && p.spec.as_deref() == Some(normalized_spec.as_str()))
            .cloned();

        let plugin = if let Some(found) = existing_healthy {
            found
        } else {
            let req = InstallPluginRequest {
                spec: normalized_spec.clone(),
                approve_permissions: opts.approve_permissions,
                confirm_cargo_build: opts.confirm_cargo_build,
                trust_store_path: opts.trust_store_path.clone(),
            };
            let mut candidate_name = None;
            let install = host
                .install_plugin_spec_checked(&req, |candidate| {
                    candidate_name = Some(candidate.name.to_owned());
                    check_bundle_install(host, &resolved_names, candidate)
                })
                .await;
            match install {
                Ok(InstallPluginOutcome::Installed { plugin, .. }) => {
                    installed_snapshot.retain(|p| p.name != plugin.name);
                    installed_snapshot.push(plugin.clone());
                    plugin
                }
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
                    plugin_results.push(BundlePluginApplyStatus::Failed {
                        spec: normalized_spec,
                        plugin_name: candidate_name.or_else(|| entry.name.clone()),
                        error: err.to_string(),
                    });
                    continue;
                }
            }
        };

        if !matches_installed_source(host, &plugin, &normalized_spec) {
            any_failed = true;
            plugin_results.push(BundlePluginApplyStatus::Failed {
                spec: normalized_spec,
                error: format!(
                    "插件 `{}` 受保护或无法唯一核验安装来源，已跳过",
                    plugin.name
                ),
                plugin_name: Some(plugin.name),
            });
            continue;
        }
        let resolved_name = plugin.name;
        let mut currently_loaded = plugin.loaded;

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

        // 若目标需要启用且当前未加载，先热加载以注册并核验 settings_schema，再写入并推送配置
        if target_enabled && !currently_loaded {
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
            if let Err(err) = host.unload_plugin(&resolved_name).await {
                any_failed = true;
                plugin_results.push(BundlePluginApplyStatus::Failed {
                    spec: normalized_spec,
                    plugin_name: Some(resolved_name),
                    error: format!("禁用插件失败: {err}"),
                });
                continue;
            }
        }

        // 失败条目只进入执行结果。落盘成员只能来自成功应用的真实插件名和安装来源。
        let mut normalized_entry = entry.clone();
        normalized_entry.spec = normalized_spec.clone();
        normalized_entry.name = Some(resolved_name.clone());
        resolved_members.insert(resolved_name.clone(), normalized_spec.clone());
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
        verified_secret_fields.retain(|name, _| resolved_members.contains_key(name));
        sanitize_manifest_for_persistence(
            &mut saved_manifest,
            &verified_secret_fields,
            &BTreeSet::new(),
        );
        let record = SavedBundleRecord {
            manifest: saved_manifest,
            active_profile: active_profile.clone(),
            updated_at: Utc::now().to_rfc3339(),
        };
        bundle_store.save_stored(&record, resolved_members)?;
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
    let StoredBundle {
        mut record,
        resolved_members,
    } = bundle_store
        .get_stored(bundle_id)?
        .with_context(|| format!("未找到已保存的组合包 `{bundle_id}`"))?;

    if !record.manifest.plugins.is_empty() && resolved_members.is_empty() {
        bail!("组合包 `{bundle_id}` 缺少成功应用的成员记录，请重新应用组合包后再切换 Profile");
    }

    let target_profile = match profile_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(prof_key) => {
            let Some(prof) = record.manifest.profiles.get(prof_key) else {
                bail!("组合包 `{bundle_id}` 中不存在名为 `{prof_key}` 的 Profile");
            };
            Some((prof_key.to_string(), prof.clone()))
        }
        None => None,
    };

    let mut verified_secret_fields = BTreeMap::new();
    let mut preserve_unloaded = BTreeSet::new();
    let mut loaded_plugins = Vec::new();
    let mut unloaded_plugins = Vec::new();
    let mut skipped_core_plugins = Vec::new();
    let mut warnings = Vec::new();

    // Profile 只覆盖成员的目标状态。额外引用仅用于告警，不能扩大操作范围。
    if let Some((_, ref prof)) = target_profile {
        let references: BTreeSet<_> = prof
            .enable_plugins
            .iter()
            .chain(&prof.disable_plugins)
            .chain(prof.config_overrides.keys())
            .collect();
        for name in references {
            if is_reserved_or_core_plugin(name) || host.is_protected_plugin(name) {
                skipped_core_plugins.push(name.clone());
                warnings.push(format!("已跳过核心/受保护插件 `{name}` 的 Profile 覆盖"));
            } else if !record
                .manifest
                .plugins
                .iter()
                .any(|p| p.name.as_ref() == Some(name))
            {
                warnings.push(format!("插件 `{name}` 不属于该组合包，已跳过 Profile 覆盖"));
            }
        }
    }

    // 切换 Profile 前统一读取一次插件快照，消除循环内 O(N^2) 全量扫描与哈希
    let installed_snapshot = host.list_plugins();

    for entry in &record.manifest.plugins {
        let Some(name) = entry.name.clone() else {
            warnings.push("组合包条目缺少已解析插件名，已跳过，请重新应用组合包".into());
            continue;
        };
        if is_reserved_or_core_plugin(&name) || host.is_protected_plugin(&name) {
            if !skipped_core_plugins.contains(&name) {
                skipped_core_plugins.push(name.clone());
                warnings.push(format!("已跳过核心/受保护插件 `{name}` 的 Profile 覆盖"));
            }
            continue;
        }
        if resolved_members.get(&name) != Some(&entry.spec) {
            warnings.push(format!(
                "插件 `{name}` 缺少匹配的成功应用记录，已跳过，请重新应用组合包"
            ));
            continue;
        }
        let Some(plugin) = installed_snapshot.iter().find(|p| p.name == name) else {
            warnings.push(format!(
                "插件 `{name}` 尚未安装于本机，已跳过 Profile 切换操作"
            ));
            continue;
        };
        if !matches_installed_source(host, plugin, &entry.spec) {
            warnings.push(format!(
                "插件 `{name}` 的安装来源已变化或无法唯一核验，已跳过 Profile 切换操作"
            ));
            continue;
        }
        let currently_loaded = plugin.loaded;
        let mut target_enabled = entry.enabled;
        let mut effective_overlay = entry.config_overlay.clone();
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

        if !currently_loaded {
            preserve_unloaded.insert(name.clone());
        }

        // 目标启用且当前未加载：先加载并核验 settings_schema，再应用配置覆盖并热推送
        if target_enabled && !currently_loaded {
            match host.load_plugin(&name).await {
                Ok(_) => {
                    loaded_plugins.push(name.clone());
                    preserve_unloaded.remove(&name);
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

        // 即使本次没有写配置，也需在卸载前核验其它 Profile 中保存的配置。
        if (currently_loaded || target_enabled) && !verified_secret_fields.contains_key(&name) {
            if let Some((_, sf)) = collect_verified_secret_fields_if_active(host, &name) {
                verified_secret_fields.insert(name.clone(), sf);
            }
        }
        if !target_enabled && currently_loaded {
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
    sanitize_manifest_for_persistence(
        &mut record.manifest,
        &verified_secret_fields,
        &preserve_unloaded,
    );
    bundle_store.save_stored(&record, resolved_members)?;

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

        // 试图在 plugins 中覆盖核心静态插件或内置加载器时拒收
        for core_name in CORE_PLUGIN_NAMES.iter().copied().chain(["zpf.loader.wasm"]) {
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
        assert_eq!(
            saved.manifest.plugins.len(),
            1,
            "安装失败条目不得成为组合包成员"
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

    async fn install_test_member(host: &ZeroFlowZpfHost, dir: &Path, name: &str) -> String {
        write_test_js_ext_plugin(dir, name, None);
        let spec = format!("dir:{}", dir.display());
        let outcome = host
            .install_plugin_spec(&InstallPluginRequest {
                spec: spec.clone(),
                approve_permissions: true,
                confirm_cargo_build: false,
                trust_store_path: None,
            })
            .await
            .unwrap();
        assert!(matches!(outcome, InstallPluginOutcome::Installed { .. }));
        spec
    }

    #[tokio::test]
    async fn rejected_schema_blocks_bundle_export_apply_and_profile_storage() {
        use zf_contracts::zeroflow_extension::extension::ExtensionManifest;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = boot_host_with_mode(
            &root.join("rt"),
            &root.join("plugins"),
            SecurityMode::Permissive,
        )
        .await;
        let store = BundleStore::new(root.join("bundles"));
        let name = "@demo/rejected-schema";
        let spec = install_test_member(&host, &root.join("source"), name).await;
        let origin = host.resolve_plugin_storage_origin(name).unwrap();
        let cfg = host.plugin_config_store().unwrap();
        let old_config = r#"{"endpoint":"historical-value"}"#;
        cfg.store()
            .plugin_config_set(&origin, name, old_config)
            .unwrap();
        let warnings = host.extension_hub().register_manifest(
            name,
            ExtensionManifest {
                tools: Vec::new(),
                commands: Vec::new(),
                hooks: Vec::new(),
                workflow_nodes: Vec::new(),
                settings_schema_json: Some("{broken".into()),
            },
        );
        assert!(!warnings.is_empty());
        let (exported, toml) =
            export_current_bundle(&host, "blocked", "非法配置模式", "1", "", None, vec![]).unwrap();
        assert!(
            exported.plugins[0].config_overlay.is_empty() && !toml.contains("historical-value")
        );
        assert!(collect_verified_secret_fields_if_active(&host, name).is_none());
        let manifest = serde_json::from_value(json!({
            "schema":1, "id":"blocked", "name":"非法配置模式", "version":"1",
            "plugins":[{"spec":spec, "config_overlay":{"endpoint":"blocked-overlay"}}],
            "profiles":{"alt":{"config_overrides":{(name):{"endpoint":"blocked-override"}}}}
        }))
        .unwrap();
        let result = apply_bundle(
            &host,
            &store,
            manifest,
            &BundleApplyOptions::default(),
            &BTreeSet::new(),
        )
        .await
        .unwrap();
        assert!(
            matches!(&result.plugin_results[0], BundlePluginApplyStatus::Applied { config_applied:false, warnings, .. } if !warnings.is_empty())
        );
        let mut saved = store.get("blocked").unwrap().unwrap();
        assert!(saved.manifest.plugins[0].config_overlay.is_empty());
        assert!(saved.manifest.profiles["alt"].config_overrides.is_empty());
        // 模拟之前合法的配置在插件更新后无法再核验，切换时不能保存或推送。
        saved.manifest.plugins[0]
            .config_overlay
            .insert("endpoint".into(), json!("stale-value"));
        store.save(&saved).unwrap();
        switch_bundle_profile(&host, &store, "blocked", Some("alt"))
            .await
            .unwrap();
        assert!(store.get("blocked").unwrap().unwrap().manifest.plugins[0]
            .config_overlay
            .is_empty());
        assert_eq!(
            cfg.store()
                .plugin_config_get(&origin, name)
                .unwrap()
                .as_deref(),
            Some(old_config)
        );
        host.shutdown().await;
    }

    #[tokio::test]
    async fn empty_bundle_profile_cannot_control_unrelated_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = boot_host_with_mode(
            &root.join("rt"),
            &root.join("plugins"),
            SecurityMode::Permissive,
        )
        .await;
        let store = BundleStore::new(root.join("bundles"));
        install_test_member(&host, &root.join("on"), "@demo/on").await;
        install_test_member(&host, &root.join("off"), "@demo/off").await;
        host.unload_plugin("@demo/off").await.unwrap();
        let origin = host.resolve_plugin_storage_origin("@demo/on").unwrap();
        let manifest = parse_bundle_manifest(
            r#"{
            "schema":1, "id":"empty", "name":"空配方", "version":"1",
            "profiles":{"outside":{
                "enable_plugins":["@demo/off"],
                "disable_plugins":["@demo/on", "zpf.loader.wasm"],
                "config_overrides":{"@demo/on":{"retries":99}}
            }}
        }"#,
        )
        .unwrap();
        apply_bundle(
            &host,
            &store,
            manifest,
            &BundleApplyOptions::default(),
            &BTreeSet::new(),
        )
        .await
        .unwrap();
        let outcome = switch_bundle_profile(&host, &store, "empty", Some("outside"))
            .await
            .unwrap();
        assert!(
            outcome.loaded_plugins.is_empty() && outcome.unloaded_plugins.is_empty(),
            "{outcome:?}"
        );
        assert!(host.is_plugin_active_in_kernel("@demo/on"));
        assert!(!host.is_plugin_active_in_kernel("@demo/off"));
        assert!(host
            .plugin_config_store()
            .unwrap()
            .store()
            .plugin_config_get(&origin, "@demo/on")
            .unwrap()
            .is_none());
        assert_eq!(outcome.skipped_core_plugins, ["zpf.loader.wasm"]);
        for name in ["@demo/on", "@demo/off"] {
            assert!(outcome.warnings.iter().any(|w| w.contains(name)));
        }
        let saved = store.get("empty").unwrap().unwrap();
        assert!(saved.manifest.profiles["outside"]
            .config_overrides
            .is_empty());
        // 真正的旧版空配方没有待核验成员，仍可切换回基础配置。
        fs::write(
            store.dir().join("empty.json"),
            serde_json::to_vec(&saved).unwrap(),
        )
        .unwrap();
        let base = switch_bundle_profile(&host, &store, "empty", None)
            .await
            .unwrap();
        assert!(base.active_profile.is_none());
        assert!(host.is_plugin_active_in_kernel("@demo/on"));
        assert!(!host.is_plugin_active_in_kernel("@demo/off"));
        host.shutdown().await;
    }

    #[test]
    fn legacy_bundle_first_read_hides_unverified_configuration_without_rewriting() {
        let tmp = tempfile::tempdir().unwrap();
        let store = BundleStore::new(tmp.path().to_path_buf());
        let record = json!({
            "manifest":{
                "schema":1, "id":"legacy", "name":"旧版配置", "version":"1",
                "plugins":[{"name":"@demo/legacy", "spec":"npm:@demo/legacy",
                    "config_overlay":{"api_key":"legacy-value"}}],
                "profiles":{"prod":{"config_overrides":{"@demo/legacy":{"api_key":"legacy-override"}}}}
            },
            "active_profile":"prod", "updated_at":"2026-12-31T00:00:00Z"
        });
        let path = store.dir().join("legacy.json");
        let bytes = serde_json::to_vec(&record).unwrap();
        fs::write(&path, &bytes).unwrap();
        let listed = store.list().unwrap();
        let fetched = store.get("legacy").unwrap().unwrap();
        assert_eq!(listed.as_slice(), std::slice::from_ref(&fetched));
        assert!(fetched.manifest.plugins[0].config_overlay.is_empty());
        assert!(fetched.manifest.profiles["prod"]
            .config_overrides
            .is_empty());
        assert_eq!(fetched.active_profile.as_deref(), Some("prod"));
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[tokio::test]
    async fn duplicate_resolved_name_never_commits_the_conflicting_install() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let plugins = root.join("plugins");
        let host = boot_host_with_mode(&root.join("rt"), &plugins, SecurityMode::Permissive).await;
        let store = BundleStore::new(root.join("bundles"));
        let name = "@demo/duplicate";
        let first = root.join("first");
        let second = root.join("second");
        write_test_js_ext_plugin(&first, name, None);
        write_test_js_ext_plugin(&second, name, None);
        let spec = format!("dir:{}", first.display());
        let other = format!("dir:{}", second.display());
        let manifest = serde_json::from_value(json!({
            "schema":1, "id":"duplicate", "name":"同名条目", "version":"1",
            "plugins":[{"spec":spec, "enabled":false}, {"spec":other, "name":"@demo/alias"}],
            "profiles":{"on":{"enable_plugins":[name]}}
        }))
        .unwrap();
        let opts = BundleApplyOptions::default();
        let applied = apply_bundle(&host, &store, manifest, &opts, &BTreeSet::new())
            .await
            .unwrap();
        assert!(matches!(
            &applied.plugin_results[1],
            BundlePluginApplyStatus::Failed { plugin_name: Some(actual), error, .. }
                if actual == name && error.contains("重复")
        ));
        let lock_path = plugins.join("plugins.lock.json");
        let lock = zpf_installer::PluginsLockFile::load_or_default(&lock_path).unwrap();
        assert_eq!(lock.plugins.len(), 1, "失败条目不能提交新来源到锁文件");
        assert_eq!(lock.plugins.values().next().unwrap().spec, spec);
        assert_eq!(discover_dynamic_plugins(&plugins).unwrap().len(), 1);
        assert!(!host.is_plugin_active_in_kernel(name));
        let switched = switch_bundle_profile(&host, &store, "duplicate", Some("on"))
            .await
            .unwrap();
        assert_eq!(switched.loaded_plugins, [name]);
        // 新组合包同样不能借同名安装替换已经由其他组合包管理的成员。
        let before = fs::read(&lock_path).unwrap();
        let state = fs::read(plugins.join("plugins-state.json")).unwrap();
        let origin = host.resolve_plugin_storage_origin(name).unwrap();
        let manifest = serde_json::from_value(json!({
            "schema":1, "id":"another", "name":"另一个组合包", "version":"1",
            "plugins":[{"spec":other, "enabled":false}]
        }))
        .unwrap();
        let rejected = apply_bundle(&host, &store, manifest, &opts, &BTreeSet::new())
            .await
            .unwrap();
        assert!(!rejected.all_succeeded);
        assert_eq!(fs::read(lock_path).unwrap(), before);
        assert_eq!(fs::read(plugins.join("plugins-state.json")).unwrap(), state);
        assert_eq!(discover_dynamic_plugins(&plugins).unwrap().len(), 1);
        assert_eq!(host.resolve_plugin_storage_origin(name).unwrap(), origin);
        assert!(host.is_plugin_active_in_kernel(name));
        host.shutdown().await;
    }

    #[tokio::test]
    async fn legacy_failed_entry_cannot_gain_membership_after_separate_install() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = boot_host_with_mode(
            &root.join("rt"),
            &root.join("plugins"),
            SecurityMode::Permissive,
        )
        .await;
        let store = BundleStore::new(root.join("bundles"));
        let name = "@demo/legacy";
        let dir = root.join("later");
        // 旧版局部失败时保留了声明名和来源。之后用户独立安装同一来源，仍不能自动取得成员资格。
        let record = json!({
            "manifest":{
                "schema":1, "id":"legacy", "name":"历史占位条目", "version":"1",
                "plugins":[{"name":name, "spec":format!("dir:{}", dir.display()), "enabled":false}],
                "profiles":{"prod":{"disable_plugins":[name]}}
            },
            "active_profile":"prod", "updated_at":"2026-12-31T00:00:00Z"
        });
        fs::create_dir_all(store.dir()).unwrap();
        fs::write(
            store.dir().join("legacy.json"),
            serde_json::to_vec(&record).unwrap(),
        )
        .unwrap();
        install_test_member(&host, &dir, name).await;
        let path = store.dir().join("legacy.json");
        let before = fs::read(&path).unwrap();
        for profile in [None, Some("prod")] {
            let err = switch_bundle_profile(&host, &store, "legacy", profile)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("重新应用"));
            assert!(host.is_plugin_active_in_kernel(name));
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        let manifest = store.get("legacy").unwrap().unwrap().manifest;
        let applied = apply_bundle(
            &host,
            &store,
            manifest,
            &BundleApplyOptions::default(),
            &BTreeSet::new(),
        )
        .await
        .unwrap();
        assert!(applied.all_succeeded);
        host.load_plugin(name).await.unwrap();
        let outcome = switch_bundle_profile(&host, &store, "legacy", None)
            .await
            .unwrap();
        assert_eq!(outcome.unloaded_plugins, [name]);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn ambiguous_bundle_member_is_skipped_on_apply_and_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let plugins = root.join("plugins");
        let host = boot_host_with_mode(&root.join("rt"), &plugins, SecurityMode::Permissive).await;
        let store = BundleStore::new(root.join("bundles"));
        let name = "@demo/ambiguous";
        let spec = install_test_member(&host, &root.join("source"), name).await;
        let manifest: ZfBundleManifest = serde_json::from_value(json!({
            "schema":1, "id":"ambiguous", "name":"同名多来源", "version":"1",
            "plugins":[{"spec":spec, "enabled":false}]
        }))
        .unwrap();
        let opts = BundleApplyOptions::default();
        let applied = apply_bundle(&host, &store, manifest.clone(), &opts, &BTreeSet::new())
            .await
            .unwrap();
        assert!(applied.all_succeeded);
        host.load_plugin(name).await.unwrap();
        write_test_js_ext_plugin(&plugins.join("other"), name, None);
        let outcome = switch_bundle_profile(&host, &store, "ambiguous", None)
            .await
            .unwrap();
        assert!(host.is_plugin_active_in_kernel(name), "{outcome:?}");
        assert!(outcome
            .warnings
            .iter()
            .any(|w| w.contains(name) && w.contains("来源")));
        let result = apply_bundle(&host, &store, manifest, &opts, &BTreeSet::new())
            .await
            .unwrap();
        assert!(!result.all_succeeded, "{result:?}");
        assert!(host.is_plugin_active_in_kernel(name));
        host.shutdown().await;
    }

    #[tokio::test]
    async fn switch_bundle_rejects_same_name_from_a_different_install_source() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = boot_host_with_mode(
            &root.join("rt"),
            &root.join("plugins"),
            SecurityMode::Permissive,
        )
        .await;
        let store = BundleStore::new(root.join("bundles"));
        let name = "@demo/replaced";
        let spec = install_test_member(&host, &root.join("first"), name).await;
        let manifest = serde_json::from_value(json!({
            "schema":1, "id":"replace", "name":"安装来源变更", "version":"1",
            "plugins":[{"spec":spec, "enabled":false, "config_overlay":{"retries":8}}]
        }))
        .unwrap();
        let applied = apply_bundle(
            &host,
            &store,
            manifest,
            &BundleApplyOptions::default(),
            &BTreeSet::new(),
        )
        .await
        .unwrap();
        assert!(applied.all_succeeded);
        host.uninstall_plugin(name).await.unwrap();
        install_test_member(&host, &root.join("second"), name).await;
        let origin = host.resolve_plugin_storage_origin(name).unwrap();
        let cfg = host.plugin_config_store().unwrap();
        let before = cfg.get_masked_config(&origin, name, None).unwrap().values;
        let outcome = switch_bundle_profile(&host, &store, "replace", None)
            .await
            .unwrap();
        assert!(host.is_plugin_active_in_kernel(name), "{outcome:?}");
        assert_eq!(
            cfg.get_masked_config(&origin, name, None).unwrap().values,
            before
        );
        assert!(outcome
            .warnings
            .iter()
            .any(|w| w.contains(name) && w.contains("来源")));
        host.shutdown().await;
    }

    #[tokio::test]
    async fn switch_bundle_profile_preserves_saved_non_secret_configs_across_repeated_unloaded_switches(
    ) {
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

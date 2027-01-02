//! ZeroPluginFW v2 嵌入式微内核宿主：
//! - 通过 `EmbeddedKernel` 静态嵌入 `zpf.loader.{js,exec,proc,wasm}` 与 3 个核心必须插件
//!   （`zf.hook.builtin` / `zf.vcs.git` / `zf.checker.builtin`，不可卸载）；
//! - 零假 `zpf.app.toml` / 假契约包磁盘 Hack；
//! - 其余普通插件通过三轨清单（`zpf.toml` / `package.json` / `Cargo.toml`）与
//!   `PluginFactoryBuilder` 受 `SecurityPolicy` 硬门禁动态发现、热加载、热卸载与持久化状态管理。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use zf_contracts::contracts_dir;
use zf_contracts::zeroflow_channel::adapter::AdapterClient as ChannelAdapterClient;
use zf_contracts::zeroflow_checker::checker::{self, CheckerClient};
use zf_contracts::zeroflow_extension::extension::{self, ExtensionClient};
use zf_contracts::zeroflow_hook::interceptor::InterceptorClient;
use zf_contracts::zeroflow_market::registry_source::{self, RegistrySourceClient};
use zf_contracts::zeroflow_notifier::notifier::{self, Notification, NotifierClient};
use zf_contracts::zeroflow_runtime::adapter::{self, AdapterClient};
use zf_contracts::zeroflow_runtime::types::{EnvPair, RuntimeInfo, SlashCommandDescriptor};
use zf_contracts::zeroflow_ui::ui_provider::{self, UiProviderClient};
use zf_contracts::zeroflow_vcs::vcs::VcsClient;
use zf_store::Store;
use zf_vault::SecretVault;
use zpf_codec::WitResult;
use zpf_contract_kernel::DirContractRegistry;
use zpf_installer::{InstallError, InstallOptions, InstallerConfig, PluginInstaller};
use zpf_kernel::boot::factory::PluginFactoryBuilder;
use zpf_kernel::boot::{artifact_path, HOST_TARGET};
use zpf_kernel::embedded::EmbeddedKernel;
use zpf_kernel::ext::HookMode;
use zpf_kernel::kernel::PluginSpec;
use zpf_kernel::manifest::{LoaderKind, Manifest};
use zpf_kernel::manifest_loader::{load_manifest_from_dir, ManifestLoadOptions};
use zpf_kernel::security::{SecurityMode, SecurityPolicy, TrustLevel};
use zpf_sdk::prelude::*;

use crate::extension_hub::{
    aggregate_approval_before_responses, aggregate_tool_before_responses,
    apply_rewritten_args_to_payload, extract_tool_before_rewrite_args, validate_ui_asset_rel_path,
    ApprovalBeforeDecision, ExtensionHub, IndexedUiSlot, ResolvedPluginUiAsset, ToolBeforeDecision,
    MAX_PLUGIN_SLUG_LEN, MAX_UI_ASSET_BYTES, MAX_UI_DECLARATIVE_JSON_BYTES, UI_ASSET_ROOT_PREFIX,
};
use crate::host_api::{
    self, compute_caller_tag, intersect_permissions, AuthenticatedCaller,
    DefaultStoreCapabilityBridge, HostApiContext, HostApiSharedState, HostCapabilityBridge,
    PENDING_HOST_API_STATE,
};
use crate::plugin_config::PluginConfigStore;

use crate::installer_bridge::{
    find_locked_entry_for_dir, find_locked_key_for_uninstall, is_safe_rel_subpath,
    load_optional_trust_store, load_plugins_lock, normalize_install_spec,
    read_plugins_lock_snapshot, restore_plugins_lock_snapshot, toml_table_to_json,
    validate_and_clamp_locked_entry, InstallPluginOutcome, InstallPluginRequest,
};
use crate::policy::{
    resolve_effective_security_policy, SecurityPolicyResolution, SecurityPolicyStatus,
};

pub const ZF_PUBLISHER: &str = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k";

/// 系统核心必须插件清单：随宿主静态嵌入，保障安全红线、VCS 隔离与合规核查，禁止动态卸载或移除。
pub const CORE_PLUGIN_NAMES: &[&str] = &[
    "zf.hook.builtin",
    "zf.vcs.git",
    "zf.checker.builtin",
];

/// 判断插件名称是否属于系统核心必须插件。
pub fn is_core_plugin(name: &str) -> bool {
    CORE_PLUGIN_NAMES.iter().any(|&c| c == name)
}

/// 返回当前宿主的目标三元组（用于匹配插件清单中的 `[runtime.native.targets]`）。
pub fn host_target_triple() -> &'static str {
    HOST_TARGET
}

/// 解析默认用户动态插件目录：优先 `ZEROFLOW_PLUGINS_DIR`，其次 `$ZEROFLOW_HOME/plugins` 或 `~/.zeroflow/plugins`。
pub fn default_plugins_dir() -> PathBuf {
    if let Ok(explicit) = std::env::var("ZEROFLOW_PLUGINS_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = std::env::var("ZEROFLOW_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("plugins");
        }
    }
    if let Some(user_home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
    {
        return PathBuf::from(user_home).join(".zeroflow").join("plugins");
    }
    std::env::temp_dir().join("zeroflow").join("plugins")
}

/// 尝试发现随应用分发或开发期构建生成的预置普通插件目录（`zf-plugins/`）。
///
/// 解析顺序：`ZEROFLOW_BUNDLED_PLUGINS_DIR` -> 安装包随附目录（见 [`detect_bundled_plugins_dir_from_exe`]）
/// -> 开发期工作区 `target/zf-plugins` 兜底。
pub fn detect_bundled_plugins_dir() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("ZEROFLOW_BUNDLED_PLUGINS_DIR") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_dir() {
                return Some(p);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = detect_bundled_plugins_dir_from_exe(&exe) {
            return Some(dir);
        }
    }
    // 开发期工作区 `target/zf-plugins` 兜底发现（向上最多检索 6 层祖先目录，兼容子 crate 目录下运行 cargo test）
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors().take(6) {
            let dev_dir = anc.join("target").join("zf-plugins");
            if dev_dir.is_dir() {
                return Some(dev_dir);
            }
        }
    }
    None
}

/// 按可执行文件所在位置探测安装包随附的 `zf-plugins/` 目录，与 Tauri 资源在各平台的落盘位置一致：
/// - Windows：资源与可执行文件同级（`<exe_dir>/zf-plugins`、`<exe_dir>/resources/zf-plugins`）；
/// - macOS：`.app` 包内 `Contents/Resources/zf-plugins`；
/// - Linux：deb / rpm / AppImage 将资源置于 `usr/lib/<产品名>/zf-plugins`，可执行文件位于同级 `usr/bin`，
///   产品名由打包配置决定，因此按 `../lib/*/zf-plugins` 扫描并取排序后的首个命中。
pub fn detect_bundled_plugins_dir_from_exe(exe: &Path) -> Option<PathBuf> {
    let exe_dir = exe.parent()?;
    let candidates = [
        exe_dir.join("zf-plugins"),
        exe_dir.join("resources").join("zf-plugins"),
        exe_dir
            .parent()
            .map(|p| p.join("Resources").join("zf-plugins"))
            .unwrap_or_default(),
        exe_dir.join("..").join("zf-plugins"),
    ];
    for c in candidates {
        if !c.as_os_str().is_empty() && c.is_dir() {
            return Some(c);
        }
    }
    let mut lib_candidates: Vec<PathBuf> = fs::read_dir(exe_dir.join("..").join("lib"))
        .ok()?
        .flatten()
        .map(|entry| entry.path().join("zf-plugins"))
        .filter(|candidate| candidate.is_dir())
        .collect();
    lib_candidates.sort();
    lib_candidates.into_iter().next()
}

/// 按可执行文件所在位置探测安装包随附的 `@zeroflow/plugin-sdk` 入口文件，与 Tauri 各平台资源落盘位置对齐：
/// - Windows：`resources/zeroflow-plugin-sdk/src/index.mjs`、`zeroflow-plugin-sdk/src/index.mjs`；
/// - macOS：`../Resources/zeroflow-plugin-sdk/src/index.mjs`；
/// - Linux：`../lib/<产品名>/zeroflow-plugin-sdk/src/index.mjs`（按路径排序取首个命中）。
pub fn detect_zeroflow_plugin_sdk_entry_from_exe(exe: &Path) -> Option<PathBuf> {
    let exe_dir = exe.parent()?;
    let candidates = [
        exe_dir
            .join("resources")
            .join("zeroflow-plugin-sdk")
            .join("src")
            .join("index.mjs"),
        exe_dir
            .parent()
            .map(|p| {
                p.join("Resources")
                    .join("zeroflow-plugin-sdk")
                    .join("src")
                    .join("index.mjs")
            })
            .unwrap_or_default(),
        exe_dir
            .join("zeroflow-plugin-sdk")
            .join("src")
            .join("index.mjs"),
    ];
    for c in candidates {
        if !c.as_os_str().is_empty() && c.is_file() {
            return Some(c);
        }
    }
    let mut lib_candidates: Vec<PathBuf> = fs::read_dir(exe_dir.parent()?.join("lib"))
        .ok()?
        .flatten()
        .map(|entry| {
            entry
                .path()
                .join("zeroflow-plugin-sdk")
                .join("src")
                .join("index.mjs")
        })
        .filter(|candidate| candidate.is_file())
        .collect();
    lib_candidates.sort();
    lib_candidates.into_iter().next()
}

/// 自动探测 `@zeroflow/plugin-sdk` 入口文件（`src/index.mjs`），供 `zpf.loader.js` 实例级受控注入。
///
/// 探测顺序：
/// 1. 显式环境变量 `ZEROFLOW_PLUGIN_SDK_ENTRY`；
/// 2. 可执行文件旁随包资源目录（见 [`detect_zeroflow_plugin_sdk_entry_from_exe`]）；
/// 3. 编译期工作区相对路径 `../../packages/zeroflow-plugin-sdk/src/index.mjs`；
/// 4. 从 `current_dir` 向上最多 6 层兜底探测 `packages/zeroflow-plugin-sdk/src/index.mjs`。
pub fn detect_zeroflow_plugin_sdk_entry() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("ZEROFLOW_PLUGIN_SDK_ENTRY") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(found) = detect_zeroflow_plugin_sdk_entry_from_exe(&exe) {
            return Some(found);
        }
    }

    let manifest_fallback = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/zeroflow-plugin-sdk/src/index.mjs");
    if manifest_fallback.is_file() {
        return Some(manifest_fallback);
    }

    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors().take(6) {
            let dev_entry = anc
                .join("packages")
                .join("zeroflow-plugin-sdk")
                .join("src")
                .join("index.mjs");
            if dev_entry.is_file() {
                return Some(dev_entry);
            }
        }
    }

    None
}

/// SDK 可选，引擎策略始终传给加载器。配置编码失败时必须中止启动。
fn build_js_loader_config_toml(
    approved_js_engines: &[PathBuf],
    sdk_entry: Option<PathBuf>,
) -> Result<String> {
    let mut config = zpf_loader_js::options::JsLoaderConfig {
        approved_js_engines: approved_js_engines.to_vec(),
        ..Default::default()
    };
    if let Some(entry) = sdk_entry {
        let canon = zpf_loader_js::options::strip_windows_verbatim_prefix(
            &fs::canonicalize(&entry).unwrap_or(entry),
        );
        config
            .extra_modules
            .insert("@zeroflow/plugin-sdk".into(), canon);
    }
    toml::to_string(&config).context("序列化 JS 加载器配置失败")
}

const HOST_DRIVER_STATIC_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.host.driver"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.hook" = "^2.0"
"zeroflow.vcs" = "^1.0"
"zeroflow.runtime" = "^3.2"
"zeroflow.market" = "^1.0"
"zeroflow.checker" = "^1.0"
"zeroflow.notifier" = "^1.0"
"zeroflow.channel" = "^1.0"
"zeroflow.extension" = "^1.0"
"zeroflow.ui" = "^1.0"

[[requires]]
interface = "zeroflow.hook/interceptor@^2.0"

[[requires]]
interface = "zeroflow.vcs/vcs@^1.0"

[[requires]]
interface = "zeroflow.runtime/adapter@^3.2"
cardinality = "many"
when = "lazy"

[[requires]]
interface = "zeroflow.market/registry-source@^1.0"
cardinality = "many"
when = "lazy"

[[requires]]
interface = "zeroflow.checker/checker@^1.0"
cardinality = "many"
when = "lazy"

[[requires]]
interface = "zeroflow.notifier/notifier@^1.0"
cardinality = "many"
when = "lazy"

[[requires]]
interface = "zeroflow.channel/adapter@^1.0"
cardinality = "many"
when = "lazy"

[[requires]]
interface = "zeroflow.extension/extension@^1.0"
cardinality = "many"
when = "lazy"

[[requires]]
interface = "zeroflow.ui/ui-provider@^1.0"
cardinality = "many"
when = "lazy"
"#;

static CAPTURED_CTX: Mutex<Option<HostContext>> = Mutex::new(None);
static BOOT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct HostDriverPlugin;

#[zpf_sdk::async_trait]
impl Plugin for HostDriverPlugin {
    async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
        *CAPTURED_CTX.lock().unwrap() = Some(ctx.clone());
        Ok(Self)
    }

    async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
        Err(Error::invalid_argument(format!(
            "zf.host.driver 不提供入站方法: {}",
            call.method
        )))
    }
}

static HOST_DRIVER_STATIC: StaticPlugin =
    static_plugin::<HostDriverPlugin>(HOST_DRIVER_STATIC_MANIFEST);

/// 插件分层描述：
/// - `tier = "core"`：系统核心必须插件，静态嵌入且不可卸载；
/// - `tier = "normal"`：普通可插拔插件，支持运行期动态加载、卸载、安装与移除。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub name: String,
    pub version: String,
    pub state: String,
    #[serde(default = "default_normal_tier")]
    pub tier: String,
    #[serde(default = "default_true")]
    pub removable: bool,
    #[serde(default)]
    pub loaded: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub category: String,
    pub description: String,
    pub interfaces: Vec<String>,
    pub attributes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<String>,
}

fn default_normal_tier() -> String {
    "normal".into()
}

fn default_true() -> bool {
    true
}

/// 从磁盘插件目录扫描到的普通插件元信息（零厂商硬编码，全部源自 `zpf.toml`）。
#[derive(Debug, Clone)]
pub struct DiscoveredDynamicPlugin {
    pub name: String,
    pub version: String,
    pub description: String,
    pub category: String,
    pub interfaces: Vec<String>,
    pub attributes: BTreeMap<String, String>,
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub artifact_path: Option<PathBuf>,
    pub artifact_error: Option<String>,
}

/// 持久化在 `<plugins_dir>/plugins-state.json` 中的普通插件生命周期状态（不含任何信任指纹）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct DynamicPluginStateFile {
    /// 用户主动卸载但保留磁盘文件的普通插件名称集合（重启后保持未加载态，可一键重新加载）。
    #[serde(default)]
    disabled: BTreeSet<String>,
    /// 用户彻底移除的普通插件名称集合（阻止重启时从预置目录重新自动同步）。
    #[serde(default)]
    uninstalled: BTreeSet<String>,
    /// 用户通过 `install_plugin_from_dir` 手工安装覆盖的外部插件名称集合（阻止启动时被预置目录回退覆盖）。
    #[serde(default)]
    user_managed: BTreeSet<String>,
}

/// 启动 `ZeroFlowZpfHost` 的可选配置。
#[derive(Debug, Clone, Default)]
pub struct HostBootOptions {
    /// 本地市场目录（注入给动态加载的 `zeroflow.market` 插件默认配置）。
    pub market_dir: Option<PathBuf>,
    /// 动态普通插件安装与加载目录（`None` 时默认 `<runtime_dir>/dynamic_plugins` 以保证测试隔离）。
    pub plugins_dir: Option<PathBuf>,
    /// 可选预置普通插件源目录（首次发现新插件时按需同步到 `plugins_dir`）。
    pub bundled_plugins_dir: Option<PathBuf>,
    /// 是否在启动时自动加载 `plugins_dir` 中所有未被禁用的普通插件（默认 `true`）。
    pub autoload_dynamic_plugins: bool,
}

impl HostBootOptions {
    pub fn with_plugins_dir(plugins_dir: PathBuf) -> Self {
        Self {
            market_dir: None,
            plugins_dir: Some(plugins_dir),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        }
    }
}

/// 根据插件暴露的契约接口自动推导展示分类，彻底避免硬编码插件名映射。
pub fn infer_category_from_interfaces(interfaces: &[String]) -> &'static str {
    for iface in interfaces {
        if iface.starts_with("zeroflow.runtime/") {
            return "runtime_adapter";
        }
        if iface.starts_with("zeroflow.hook/") {
            return "hook";
        }
        if iface.starts_with("zeroflow.vcs/") {
            return "vcs";
        }
        if iface.starts_with("zeroflow.checker/") {
            return "checker";
        }
        if iface.starts_with("zeroflow.market/") {
            return "market";
        }
        if iface.starts_with("zeroflow.notifier/") {
            return "notifier";
        }
        if iface.starts_with("zeroflow.channel/") {
            return "channel";
        }
    }
    "extension"
}

/// 与 M2 `zpf-installer/src/spec.rs` 规则一致，为未签名本地目录插件生成不可伪造的 `local:<slug>-<blake3_prefix8>` 来源身份。
/// 同时规范化 POSIX 尾部 `/` 与 Windows 尾部 `\`（保留 `/` 与如 `C:\` 的盘符根）。
pub(crate) fn derive_local_origin(plugin_dir: &Path) -> String {
    let raw = plugin_dir.to_string_lossy();
    let trimmed = raw.trim_end_matches(|c| c == '/' || c == '\\');
    let norm_owned = if trimmed.is_empty() && raw.starts_with('/') {
        "/".to_string()
    } else if trimmed.len() == 2
        && trimmed.as_bytes()[0].is_ascii_alphabetic()
        && trimmed.as_bytes()[1] == b':'
        && raw.len() > 2
    {
        format!("{trimmed}\\")
    } else {
        trimmed.to_string()
    };
    let norm_path = Path::new(&norm_owned);
    let raw_name = norm_path
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("local-plugin");
    let mut slug = String::with_capacity(raw_name.len());
    for ch in raw_name.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            slug.push(ch);
        } else {
            slug.push('-');
        }
    }
    let cleaned = slug.trim_matches('-');
    let cleaned = if cleaned.is_empty() {
        "local-plugin"
    } else {
        cleaned
    };
    let hash = blake3::hash(norm_owned.as_bytes()).to_hex();
    format!("local:{cleaned}-{}", &hash[..8])
}

/// 校验插件名片段（拒绝空串、`.` 开头、路径分隔符与非法字符）。
fn is_valid_plugin_segment(seg: &str) -> bool {
    !seg.is_empty()
        && !seg.starts_with('.')
        && seg != ".."
        && seg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// 校验并将插件逻辑名安全解析为 `plugins_dir` 内的目标目录（仅允许 `<name>` 或单层 `@scope/<pkg>`，拒绝路径穿越与符号链接）。
fn safe_plugin_target_dir(plugins_dir: &Path, name: &str) -> Result<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed != name || trimmed.contains('\0') || trimmed.contains('\\') {
        bail!("非法插件名称 `{name}`");
    }
    if Path::new(trimmed).is_absolute() {
        bail!("插件名称 `{name}` 不允许是绝对路径");
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    let target = match parts.as_slice() {
        [pkg] if is_valid_plugin_segment(pkg) => plugins_dir.join(pkg),
        [scope, pkg]
            if scope.starts_with('@')
                && scope.len() > 1
                && is_valid_plugin_segment(&scope[1..])
                && is_valid_plugin_segment(pkg) =>
        {
            let scope_dir = plugins_dir.join(scope);
            if let Ok(meta) = fs::symlink_metadata(&scope_dir) {
                if meta.file_type().is_symlink() || !meta.is_dir() {
                    bail!("插件作用域目录 `{}` 非法或为符号链接", scope_dir.display());
                }
            }
            scope_dir.join(pkg)
        }
        _ => bail!("非法插件名称 `{name}`（仅支持合法包名或单层 @scope/pkg）"),
    };
    if let Ok(meta) = fs::symlink_metadata(&target) {
        if meta.file_type().is_symlink() {
            bail!("拒绝操作符号链接目标目录 `{}`", target.display());
        }
    }
    Ok(target)
}

/// 校验产物路径真实存在、为普通文件，且 `canonicalize` 后仍严格位于插件根目录内（杜绝软链逃逸）。
fn canonicalize_inside_root(plugin_dir: &Path, candidate: &Path) -> Result<PathBuf> {
    let sym_meta = fs::symlink_metadata(candidate)
        .with_context(|| format!("访问插件产物 `{}` 失败", candidate.display()))?;
    if sym_meta.file_type().is_symlink() {
        bail!("拒绝加载符号链接形式的插件产物: {}", candidate.display());
    }
    let canon_root = fs::canonicalize(plugin_dir)
        .with_context(|| format!("规范化插件根目录 `{}` 失败", plugin_dir.display()))?;
    let canon_file = fs::canonicalize(candidate)
        .with_context(|| format!("规范化插件产物 `{}` 失败", candidate.display()))?;
    if !canon_file.starts_with(&canon_root) {
        bail!(
            "插件产物 `{}` 解析路径逃逸出插件根目录 `{}`",
            candidate.display(),
            plugin_dir.display()
        );
    }
    if !canon_file.is_file() {
        bail!("插件产物 `{}` 不是普通文件", canon_file.display());
    }
    Ok(canon_file)
}

/// 判断目录是否包含任意受支持的三轨清单文件（`zpf.toml` / `package.json` / `Cargo.toml`），拒绝符号链接。
fn dir_has_supported_manifest(dir: &Path) -> bool {
    ["zpf.toml", "package.json", "Cargo.toml"].iter().any(|name| {
        let p = dir.join(name);
        fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
    })
}

/// 判断插件清单是否属于官方预置候选（仍需与启动期内存只读预置哈希精确匹配才能授予 Verified）。
pub(crate) fn is_official_publisher_manifest(manifest: &Manifest) -> bool {
    manifest.plugin.name.starts_with("zf.") && manifest.plugin.publisher == ZF_PUBLISHER
}

/// 统一推导插件数据隔离存储来源 `storage_origin`（安装、重启重载与反查共用单一真相源）：
/// - 仅当 `trust == TrustLevel::Verified` 且（`caller_origin` 以 `ed25519:` 开头或命中官方预置
///   `is_official_publisher_manifest(manifest)`）时，返回对应 `ed25519:` publisher；
/// - 其余情形（含第三方 `TrustStore` 验签但非 `ed25519:` 锁插件与 `Community`/`Dev`）统一返回
///   `derive_local_origin(dir)`，从根源消除安装态与重启/卸载态命名空间分叉。
fn compute_plugin_storage_origin(
    trust: TrustLevel,
    caller_origin: &str,
    manifest: &Manifest,
    dir: &Path,
) -> String {
    if trust == TrustLevel::Verified {
        if caller_origin.starts_with("ed25519:") {
            return caller_origin.to_string();
        }
        if is_official_publisher_manifest(manifest) {
            return manifest.plugin.publisher.clone();
        }
    }
    derive_local_origin(dir)
}

/// 对未验签本地目录插件无条件覆写 `origin` 为不可伪造的 `local:<slug>-<blake3_prefix8>`，
/// 彻底封死自报 `ed25519:...` 或冒用企业 `PolicyExemption` / `allowed_sources` 前缀。
fn sanitize_unverified_origin(plugin_dir: &Path, manifest: &mut Manifest) {
    manifest.plugin.origin = Some(derive_local_origin(plugin_dir));
}

/// 卸载前逐级拒绝软链和非目录，再用实际路径识别大小写别名及相互包含的锁目录。
/// 只有目录确实不存在时，才允许跳过清单归属检查并清理残留数据。
fn checked_uninstall_dir(
    root: &Path,
    dir: &Path,
    lock: &zpf_installer::PluginsLockFile,
    owner: Option<&str>,
) -> Result<Option<PathBuf>> {
    // 目录缺失时仍可能有多个锁共用同一份 WASI 数据，必须在访问磁盘前校验。
    let rel = dir.strip_prefix(root)?;
    for (key, entry) in &lock.plugins {
        if Some(key.as_str()) != owner && Path::new(&entry.install_dir_rel) == rel {
            bail!("拒绝卸载：目录 `{}` 也属于锁记录 `{key}`", dir.display());
        }
    }
    // 去掉末尾分隔符，避免系统跟随形如 `plugins/` 的根目录软链。
    let mut path: PathBuf = root.components().collect();
    let mut parts = rel.iter();
    loop {
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Ok(_) => bail!("拒绝卸载：安装路径必须为真实目录 `{}`", path.display()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.into()),
        }
        let Some(part) = parts.next() else { break };
        path.push(part);
    }
    let target = dir.canonicalize()?;
    for (key, entry) in &lock.plugins {
        if Some(key.as_str()) == owner || !is_safe_rel_subpath(&entry.install_dir_rel) {
            continue;
        }
        let other = match root.join(&entry.install_dir_rel).canonicalize() {
            Ok(other) => other,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
        };
        if other.starts_with(&target) || target.starts_with(&other) {
            bail!(
                "拒绝卸载：目录 `{}` 与锁记录 `{key}` 的安装目录冲突",
                dir.display()
            );
        }
    }
    Ok(Some(target))
}

/// WASI 私有目录只绑定安装目录与插件名。Host API 身份可能因重启重新判定信任而变化。
/// 授权和彻底卸载均逐层检查真实目录，不创建缺失的目录。
fn wasm_plugin_data_dir(runtime: &Path, install_dir: &Path, name: &str) -> Result<PathBuf> {
    fn check_dir(path: &Path) -> Result<()> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
            Ok(_) => bail!("Wasm 数据路径必须为真实目录: {}", path.display()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }
    check_dir(runtime)?;
    let namespace = crate::plugin_config::plugin_namespace(&derive_local_origin(install_dir), name);
    let mut data = runtime.canonicalize()?;
    for part in ["wasm", "plugins", &namespace] {
        data.push(part);
        check_dir(&data)?;
    }
    Ok(data)
}

/// 仅删除指定存储来源的私有目录，不触碰相邻插件、编译缓存或公共父目录。
fn delete_wasm_plugin_data(runtime: &Path, install_dir: &Path, name: &str) -> Result<()> {
    let dir = wasm_plugin_data_dir(runtime, install_dir, name)?;
    match fs::remove_dir_all(&dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| format!("清理插件 `{name}` 的 Wasm 数据目录失败")),
    }
}

/// 嵌入模式没有独立内核的数据目录展开步骤。仅给 WASI 预打开当前插件的私有目录，
/// 避免按入口文件名回落到工作目录，且保持编译缓存位于访客写权限之外。
fn loader_permissions(
    loader: LoaderKind,
    runtime: &Path,
    install_dir: &Path,
    name: &str,
) -> Result<Bytes> {
    if loader != LoaderKind::Wasm {
        return Ok(Bytes::new());
    }
    let data = wasm_plugin_data_dir(runtime, install_dir, name)?;
    let path = data.to_str().context("Wasm 数据目录必须为 UTF-8")?;
    let perms = BTreeMap::from([("fs.read", [path]), ("fs.write", [path])]);
    Ok(toml::to_string(&perms)?.into())
}

fn parse_dynamic_plugin_dir(plugin_dir: &Path) -> Result<DiscoveredDynamicPlugin> {
    let loaded = load_manifest_from_dir(plugin_dir, &ManifestLoadOptions::default())
        .map_err(|e| anyhow::anyhow!("解析插件目录 `{}` 清单失败: {e}", plugin_dir.display()))?;
    let mut manifest = loaded.manifest;
    // 所有本地目录插件一律无条件覆写 origin，防止冒用签名发布者或企业豁免前缀
    sanitize_unverified_origin(plugin_dir, &mut manifest);

    let mut interfaces = Vec::new();
    let mut attributes = BTreeMap::new();
    for prov in &manifest.provides {
        if !interfaces.contains(&prov.interface) {
            interfaces.push(prov.interface.clone());
        }
        for (k, v) in &prov.attributes {
            if !k.starts_with("zpf.") {
                attributes.insert(k.clone(), v.clone());
            }
        }
    }
    let category = infer_category_from_interfaces(&interfaces).to_string();
    let description = manifest
        .plugin
        .description
        .clone()
        .unwrap_or_else(|| format!("ZeroPluginFW 动态插件 `{}`", manifest.plugin.name));

    let (artifact_path_opt, artifact_error) = match manifest.runtime.loader {
        LoaderKind::Native => match manifest.native_artifact(HOST_TARGET) {
            Ok(rel) => match artifact_path(plugin_dir, rel) {
                Ok(abs) => match canonicalize_inside_root(plugin_dir, &abs) {
                    Ok(canon) => (Some(canon), None),
                    Err(e) => (None, Some(e.to_string())),
                },
                Err(e) => (None, Some(e.to_string())),
            },
            Err(e) => (None, Some(e.to_string())),
        },
        LoaderKind::Js | LoaderKind::Wasm | LoaderKind::Proc | LoaderKind::Exec => {
            match manifest
                .runtime
                .entry
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(entry) => match artifact_path(plugin_dir, entry) {
                    Ok(abs) => match canonicalize_inside_root(plugin_dir, &abs) {
                        Ok(canon) => (Some(canon), None),
                        Err(e) => (None, Some(e.to_string())),
                    },
                    Err(e) => (None, Some(e.to_string())),
                },
                None => (
                    None,
                    Some(format!(
                        "插件 `{}` (loader={}) 缺少 runtime.entry 或 main 字段",
                        manifest.plugin.name,
                        manifest.runtime.loader.as_str()
                    )),
                ),
            }
        }
        LoaderKind::ContractOnly => (
            None,
            Some(format!("契约包 `{}` 不包含可执行代码", manifest.plugin.name)),
        ),
    };

    Ok(DiscoveredDynamicPlugin {
        name: manifest.plugin.name.clone(),
        version: manifest.plugin.version.to_string(),
        description,
        category,
        interfaces,
        attributes,
        dir: plugin_dir.to_path_buf(),
        manifest,
        artifact_path: artifact_path_opt,
        artifact_error,
    })
}

/// 判断目录项是否为真实目录（非符号链接）且非隐藏临时目录（跳过 `.staging-*` / `.backup-*`）。
fn is_real_non_hidden_dir(entry: &fs::DirEntry) -> bool {
    let Ok(ft) = entry.file_type() else {
        return false;
    };
    if ft.is_symlink() || !ft.is_dir() {
        return false;
    }
    let name = entry.file_name();
    let name_str = name.to_string_lossy();
    !name_str.starts_with('.')
}

/// 扫描指定插件目录，列出所有包含合法三轨清单（`zpf.toml` / `package.json` / `Cargo.toml`）的动态普通插件。
/// 支持 scoped npm 目录（如 `@scope/plugin-name`）的二级目录发现，严格跳过所有符号链接目录与隐藏目录。
pub fn discover_dynamic_plugins(plugins_dir: &Path) -> Result<Vec<DiscoveredDynamicPlugin>> {
    let Ok(root_meta) = fs::symlink_metadata(plugins_dir) else {
        return Ok(Vec::new());
    };
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Ok(Vec::new());
    }
    let mut candidate_dirs: Vec<PathBuf> = Vec::new();
    let mut top_entries: Vec<PathBuf> = fs::read_dir(plugins_dir)?
        .flatten()
        .filter(is_real_non_hidden_dir)
        .map(|e| e.path())
        .collect();
    top_entries.sort();

    for dir in top_entries {
        if dir_has_supported_manifest(&dir) {
            candidate_dirs.push(dir);
            continue;
        }
        // 支持 `@scope/<pkg>` 二级目录布局（同样跳过符号链接与隐藏目录）
        let is_scope_dir = dir
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('@'));
        if is_scope_dir {
            if let Ok(sub_rd) = fs::read_dir(&dir) {
                let mut sub_entries: Vec<PathBuf> = sub_rd
                    .flatten()
                    .filter(is_real_non_hidden_dir)
                    .map(|e| e.path())
                    .filter(|p| dir_has_supported_manifest(p))
                    .collect();
                sub_entries.sort();
                candidate_dirs.extend(sub_entries);
            }
        }
    }

    let mut out = Vec::new();
    for dir in candidate_dirs {
        if let Ok(discovered) = parse_dynamic_plugin_dir(&dir) {
            if !is_core_plugin(&discovered.name) {
                out.push(discovered);
            }
        }
    }
    Ok(out)
}

/// 递归拷贝目录内容，严格跳过所有符号链接。
fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if ty.is_file() {
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// 启动期扫描随应用分发的预置目录，为合法官方 `zf.*` `native` 插件计算不可变内存 BLAKE3 哈希表。
/// 严格跳过符号链接；若 `bundled_dir` 本身是符号链接则返回空表。
fn collect_bundled_official_hashes(bundled_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(meta) = fs::symlink_metadata(bundled_dir) else {
        return out;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return out;
    }
    let Ok(items) = discover_dynamic_plugins(bundled_dir) else {
        return out;
    };
    for item in items {
        if !is_core_plugin(&item.name)
            && is_official_publisher_manifest(&item.manifest)
            && item.manifest.runtime.loader == LoaderKind::Native
            && item.artifact_path.is_some()
        {
            if let Ok(fp) = compute_plugin_dir_fingerprint(&item.dir) {
                out.insert(item.name, fp);
            }
        }
    }
    out
}

/// 临时 staging 目录守卫：异常/提前返回时自动清理未提交的 staging 目录。
struct StagingDirGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingDirGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        if self.armed && self.path.exists() {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// 从静态插件清单提取元信息，避免在宿主中硬编码核心插件描述。
fn static_plugin_metadata(
    plugin: &'static StaticPlugin,
) -> Option<(String, String, String, BTreeMap<String, String>)> {
    let manifest = Manifest::parse(plugin.manifest, "<static>").ok()?;
    let desc = manifest
        .plugin
        .description
        .unwrap_or_else(|| format!("ZeroFlow 插件 `{}`", manifest.plugin.name));
    let mut attrs = BTreeMap::new();
    for prov in &manifest.provides {
        for (k, v) in &prov.attributes {
            if !k.starts_with("zpf.") {
                attrs.insert(k.clone(), v.clone());
            }
        }
    }
    Some((
        manifest.plugin.name,
        manifest.plugin.version.to_string(),
        desc,
        attrs,
    ))
}

pub struct ZeroFlowZpfHost {
    embedded: EmbeddedKernel,
    policy_resolution: SecurityPolicyResolution,
    ctx: HostContext,
    runtime_dir: PathBuf,
    market_dir: PathBuf,
    plugins_dir: PathBuf,
    /// 启动期从 `bundled_plugins_dir` 采集的官方预置 `zf.*` 插件不可变 BLAKE3 哈希表（`strict` 模式下恒为空）。
    bundled_official_hashes: BTreeMap<String, String>,
    /// 静态插件清单元信息索引（核心 3 插件 + 测试注入的 extra_plugins）
    static_meta: BTreeMap<String, (String, String, BTreeMap<String, String>)>,
    /// 通过 `extra_plugins` 注入的静态插件名集合（在 `list_plugins` 中保持可见）
    extra_plugin_names: BTreeSet<String>,
    /// 记录最近一次动态加载失败的插件错误原因，供 UI/CLI 展示诊断信息
    dynamic_errors: Mutex<BTreeMap<String, String>>,
    /// 宿主内置通知事件广播总线（与任何具体通知插件解耦）
    notify_tx: broadcast::Sender<Notification>,
    /// 本宿主实例独享的 `zf.host.api` 共享运行态（并发多宿主零串扰）
    host_api_state: Arc<HostApiSharedState>,
    /// 可选挂载的插件隔离配置存储（`attach_host_services` 后就绪）
    plugin_config_store: Mutex<Option<PluginConfigStore>>,
    /// 宿主 5 大动态扩展点中心（工具/斜杠命令/钩子/工作流节点/配置 Schema）
    extension_hub: ExtensionHub,
    shutdown_coordinator: Arc<crate::ShutdownCoordinator>,
}

impl ZeroFlowZpfHost {
    /// 启动内嵌 `EmbeddedKernel`（仅静态装载 3 个核心必须插件；动态目录隔离在 `runtime_dir/dynamic_plugins`）。
    pub async fn boot(runtime_dir: &Path, workspace_dir: &Path) -> Result<Self> {
        let market_dir = runtime_dir.join("market");
        Self::boot_with_market_dir(runtime_dir, workspace_dir, &market_dir).await
    }

    pub async fn boot_with_market_dir(
        runtime_dir: &Path,
        workspace_dir: &Path,
        market_dir: &Path,
    ) -> Result<Self> {
        Self::boot_with_extra_plugins(runtime_dir, workspace_dir, market_dir, &[]).await
    }

    pub async fn boot_with_extra_plugins(
        runtime_dir: &Path,
        workspace_dir: &Path,
        market_dir: &Path,
        extra_plugins: &[(&str, &'static StaticPlugin)],
    ) -> Result<Self> {
        let opts = HostBootOptions {
            market_dir: Some(market_dir.to_path_buf()),
            plugins_dir: Some(runtime_dir.join("dynamic_plugins")),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        };
        Self::boot_with_options(runtime_dir, workspace_dir, opts, extra_plugins).await
    }

    /// 完整可配置启动入口（自动解析环境变量/系统/用户策略文件并转发至 [`Self::boot_with_policy`]）。
    pub async fn boot_with_options(
        runtime_dir: &Path,
        workspace_dir: &Path,
        opts: HostBootOptions,
        extra_plugins: &[(&str, &'static StaticPlugin)],
    ) -> Result<Self> {
        let policy_resolution = resolve_effective_security_policy(runtime_dir, None)?;
        Self::boot_with_policy(
            runtime_dir,
            workspace_dir,
            opts,
            policy_resolution,
            extra_plugins,
        )
        .await
    }

    /// 显式携带生效安全策略的完整启动入口：
    /// 1. 静态装载 `zpf.loader.{js,exec,proc,wasm}`、`zf.host.driver` 与 3 个核心必须插件；
    /// 2. 声明 5 大扩展点与 8 个 Hook 点；
    /// 3. 按需同步预置动态普通插件目录到 `plugins_dir`；
    /// 4. 自动动态加载 `plugins_dir` 中所有未被禁用（非 `disabled`）的普通插件。
    pub async fn boot_with_policy(
        runtime_dir: &Path,
        _workspace_dir: &Path,
        opts: HostBootOptions,
        policy_resolution: SecurityPolicyResolution,
        extra_plugins: &[(&str, &'static StaticPlugin)],
    ) -> Result<Self> {
        let _guard = BOOT_LOCK.lock().await;
        // RAII 清理启动期临时槽位，防止任意早期返回或构建失败污染下一次宿主启动
        struct PendingBootSlotsGuard;
        impl Drop for PendingBootSlotsGuard {
            fn drop(&mut self) {
                *CAPTURED_CTX.lock().unwrap_or_else(|p| p.into_inner()) = None;
                *PENDING_HOST_API_STATE
                    .lock()
                    .unwrap_or_else(|p| p.into_inner()) = None;
            }
        }
        *CAPTURED_CTX.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let host_api_state = Arc::new(HostApiSharedState::new());
        *PENDING_HOST_API_STATE
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(host_api_state.clone());
        let _slots_guard = PendingBootSlotsGuard;

        let market_dir = opts
            .market_dir
            .unwrap_or_else(|| runtime_dir.join("market"));
        let plugins_dir = opts
            .plugins_dir
            .unwrap_or_else(|| runtime_dir.join("dynamic_plugins"));
        fs::create_dir_all(runtime_dir)?;
        fs::create_dir_all(&plugins_dir)?;

        // 启动期仅在非 strict 模式下从只读预置源目录构建内存不可变官方哈希表
        let bundled_official_hashes = if policy_resolution.policy.mode != SecurityMode::Strict {
            opts.bundled_plugins_dir
                .as_deref()
                .map(collect_bundled_official_hashes)
                .unwrap_or_default()
        } else {
            BTreeMap::new()
        };

        // 同步预置动态普通插件目录（仅安装缺失且未被用户显式卸载移除的插件）
        if let Some(bundled_dir) = opts.bundled_plugins_dir.as_deref() {
            let _ = sync_bundled_dynamic_plugins(bundled_dir, &plugins_dir);
        }

        let resolved_contracts_dir = {
            let candidate = contracts_dir();
            if candidate.join("zeroflow.wit").is_file() {
                candidate
            } else {
                let fallback = runtime_dir.join("contracts");
                fs::create_dir_all(&fallback)?;
                let wit_path = fallback.join("zeroflow.wit");
                let needs_write = fs::read_to_string(&wit_path)
                    .map(|cur| cur != zf_contracts::ZEROFLOW_WIT_SOURCE)
                    .unwrap_or(true);
                if needs_write {
                    fs::write(&wit_path, zf_contracts::ZEROFLOW_WIT_SOURCE)?;
                }
                fallback
            }
        };
        let contracts =
            Arc::new(DirContractRegistry::open(&resolved_contracts_dir).with_builtin_kernel());

        let mut static_meta = BTreeMap::new();
        for sp in [
            &zf_hook_builtin::PLUGIN,
            &zf_vcs_git::PLUGIN,
            &zf_checker_builtin::PLUGIN,
        ] {
            if let Some((name, ver, desc, attrs)) = static_plugin_metadata(sp) {
                static_meta.insert(name, (ver, desc, attrs));
            }
        }
        let mut extra_plugin_names = BTreeSet::new();
        for (fallback_name, sp) in extra_plugins {
            if let Some((name, ver, desc, attrs)) = static_plugin_metadata(sp) {
                extra_plugin_names.insert(name.clone());
                static_meta.insert(name, (ver, desc, attrs));
            } else {
                extra_plugin_names.insert((*fallback_name).to_string());
            }
        }

        let mut ek_builder = EmbeddedKernel::builder()
            .data_dir(runtime_dir)
            .plugins_dir(&plugins_dir)
            .security_policy(policy_resolution.policy.clone())
            .manifest_options(ManifestLoadOptions::default())
            .contracts(contracts)
            .host_contract_packages([
                "zeroflow.hook",
                "zeroflow.vcs",
                "zeroflow.runtime",
                "zeroflow.market",
                "zeroflow.checker",
                "zeroflow.notifier",
                "zeroflow.channel",
                "zeroflow.host",
                "zeroflow.extension",
                "zeroflow.ui",
            ]);
        let js_cfg_toml = build_js_loader_config_toml(
            &policy_resolution.policy.approved_js_engines,
            detect_zeroflow_plugin_sdk_entry(),
        )?;
        ek_builder = ek_builder
            .with_loader_plugin_config(&zpf_loader_js::PLUGIN, js_cfg_toml)
            .with_loader_plugin(&zpf_loader_exec::PLUGIN)
            .with_loader_plugin(&zpf_loader_proc::PLUGIN)
            .with_loader_plugin(&zpf_loader_wasm::PLUGIN)
            .with_loader_plugin(&HOST_DRIVER_STATIC)
            .with_loader_plugin(&host_api::HOST_API_STATIC)
            .static_core_plugin(&zf_hook_builtin::PLUGIN)
            .static_core_plugin(&zf_vcs_git::PLUGIN)
            .static_core_plugin(&zf_checker_builtin::PLUGIN)
            .declare_extension_point("tool", None)
            .declare_extension_point("command", None)
            .declare_extension_point("workflow_node", None)
            .declare_extension_point("settings", None)
            .declare_extension_point("ui_slot", None)
            .declare_hook_point("prompt:transform", HookMode::Waterfall)
            .declare_hook_point("tool:before", HookMode::Decision)
            .declare_hook_point("tool:after", HookMode::Parallel)
            .declare_hook_point("node:before", HookMode::Waterfall)
            .declare_hook_point("node:after", HookMode::Parallel)
            .declare_hook_point("approval:before", HookMode::Waterfall)
            .declare_hook_point("flow:completed", HookMode::Parallel)
            .declare_hook_point("flow:failed", HookMode::Parallel);
        for (_, plugin) in extra_plugins {
            ek_builder = ek_builder.static_core_plugin(plugin);
        }

        let embedded = ek_builder
            .build()
            .await
            .context("构建并启动 ZeroFlow EmbeddedKernel 失败")?;

        if PENDING_HOST_API_STATE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .is_some()
        {
            bail!("宿主逆向能力插件 zf.host.api 未能成功完成初始化绑定");
        }
        let ctx = CAPTURED_CTX
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .context("宿主驱动插件未能成功捕获 HostContext")?;
        drop(_slots_guard);
        drop(_guard);

        let (notify_tx, _) = broadcast::channel(256);
        let host = Self {
            embedded,
            policy_resolution,
            ctx,
            runtime_dir: runtime_dir.to_path_buf(),
            market_dir,
            plugins_dir,
            bundled_official_hashes,
            static_meta,
            extra_plugin_names,
            dynamic_errors: Mutex::new(BTreeMap::new()),
            notify_tx,
            host_api_state,
            plugin_config_store: Mutex::new(None),
            extension_hub: ExtensionHub::new(),
            shutdown_coordinator: Arc::new(crate::ShutdownCoordinator::new()),
        };

        if opts.autoload_dynamic_plugins {
            host.autoload_enabled_dynamic_plugins().await;
        }
        // 启动期自动同步静态/extra_plugins 中实现 zeroflow.extension/extension 的插件
        for ext_name in host.active_extension_plugin_names() {
            if host.extra_plugin_names.contains(&ext_name) || is_core_plugin(&ext_name) {
                match host.sync_plugin_extensions(&ext_name).await {
                    Ok(warnings) => {
                        for w in warnings {
                            eprintln!("[ZeroFlow] 静态插件 `{ext_name}` 扩展清单告警: {w}");
                        }
                    }
                    Err(err) => {
                        eprintln!("[ZeroFlow] 静态插件 `{ext_name}` 同步扩展清单失败: {err}");
                    }
                }
            }
        }
        // 启动期自动同步静态/extra_plugins 中实现 zeroflow.ui/ui-provider 的插件
        for ui_name in host.active_ui_provider_plugin_names() {
            if host.extra_plugin_names.contains(&ui_name) || is_core_plugin(&ui_name) {
                match host.sync_plugin_ui_slots(&ui_name, None).await {
                    Ok(warnings) => {
                        for w in warnings {
                            eprintln!("[ZeroFlow] 静态插件 `{ui_name}` UI 插槽告警: {w}");
                        }
                    }
                    Err(err) => {
                        eprintln!("[ZeroFlow] 静态插件 `{ui_name}` 同步 UI 插槽失败: {err}");
                    }
                }
            }
        }

        Ok(host)
    }

    pub fn policy(&self) -> &SecurityPolicy {
        &self.policy_resolution.policy
    }

    pub fn security_policy_status(&self) -> SecurityPolicyStatus {
        self.policy_resolution.status()
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
    }

    /// 判断插件名是否属于内核受保护的静态插件（核心插件、宿主驱动或内置加载器）。
    pub fn is_protected_plugin(&self, name: &str) -> bool {
        self.embedded.is_protected_plugin(name)
    }

    /// 返回宿主 5 大动态扩展点索引中心引用。
    pub fn extension_hub(&self) -> &ExtensionHub {
        &self.extension_hub
    }

    /// 列出内核注册表中当前提供 `zeroflow.extension/` 接口的全部活跃插件名（去重排序）。
    fn active_extension_plugin_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for entry in self.embedded.kernel().registry().list() {
            if entry
                .interface
                .to_string()
                .starts_with("zeroflow.extension/")
            {
                names.insert(entry.plugin.name.clone());
            }
        }
        names.into_iter().collect()
    }

    /// 按精确插件名 `zpf.provider=<plugin_name>` 查找该插件的 `ExtensionClient`，杜绝全表下标错位。
    fn extension_client_for_plugin(&self, plugin_name: &str) -> Result<Option<ExtensionClient>> {
        let trimmed = plugin_name.trim();
        if trimmed.is_empty()
            || trimmed != plugin_name
            || trimmed.contains(',')
            || trimmed.contains('=')
            || trimmed.chars().any(char::is_control)
        {
            bail!("非法插件名称 `{plugin_name}`，拒绝构造扩展客户端选择器");
        }
        let svcs = self
            .ctx
            .lookup_all(extension::REQUIREMENT, &format!("zpf.provider={trimmed}"))
            .map_err(|e| anyhow::anyhow!("查询插件 `{trimmed}` 扩展服务失败: {e}"))?;
        match svcs.len() {
            0 => Ok(None),
            1 => Ok(Some(ExtensionClient::with_service(
                &self.ctx,
                svcs.into_iter().next().unwrap(),
            ))),
            n => bail!(
                "插件 `{trimmed}` 存在 {n} 个并存活跃的 zeroflow.extension 实例，拒绝歧义调度"
            ),
        }
    }

    /// 探测并同步单个插件的 5 类动态扩展清单至 `ExtensionHub`（调用期间零锁持跨 `.await`）。
    pub async fn sync_plugin_extensions(&self, plugin_name: &str) -> Result<Vec<String>> {
        if !self.is_plugin_active_in_kernel(plugin_name) {
            self.extension_hub.unregister_plugin(plugin_name);
            return Ok(Vec::new());
        }
        let client = match self.extension_client_for_plugin(plugin_name) {
            Ok(Some(c)) => c,
            Ok(None) => {
                self.extension_hub.register_without_extension(plugin_name);
                return Ok(Vec::new());
            }
            Err(err) => {
                self.extension_hub
                    .unregister_manifest_extensions(plugin_name);
                return Err(err);
            }
        };
        match client.manifest_ext(InvokeOpts::default()).await {
            Ok(WitResult::Ok(manifest)) => {
                // 防止异步 manifest-ext RPC 期间插件已被卸载，导致幽灵扩展索引复活
                if !self.is_plugin_active_in_kernel(plugin_name) {
                    self.extension_hub.unregister_plugin(plugin_name);
                    return Ok(Vec::new());
                }
                Ok(self.extension_hub.register_manifest(plugin_name, manifest))
            }
            Ok(WitResult::Err(msg)) => {
                self.extension_hub.unregister_manifest_extensions(plugin_name);
                bail!("插件 `{plugin_name}` manifest-ext 返回错误: {msg}")
            }
            Err(err) => {
                self.extension_hub.unregister_manifest_extensions(plugin_name);
                bail!("调用插件 `{plugin_name}` manifest-ext 失败: {err}")
            }
        }
    }

    /// 列出内核注册表中当前提供 `zeroflow.ui/` 接口的全部活跃插件名（去重排序）。
    fn active_ui_provider_plugin_names(&self) -> Vec<String> {
        let mut names = BTreeSet::new();
        for entry in self.embedded.kernel().registry().list() {
            if entry.interface.to_string().starts_with("zeroflow.ui/") {
                names.insert(entry.plugin.name.clone());
            }
        }
        names.into_iter().collect()
    }

    /// 按精确插件名 `zpf.provider=<plugin_name>` 查找该插件的 `UiProviderClient`（防选择器注入，多实例 fail-closed）。
    fn ui_provider_client_for_plugin(&self, plugin_name: &str) -> Result<Option<UiProviderClient>> {
        let trimmed = plugin_name.trim();
        if trimmed.is_empty()
            || trimmed != plugin_name
            || trimmed.contains(',')
            || trimmed.contains('=')
            || trimmed.chars().any(char::is_control)
        {
            bail!("非法插件名称 `{plugin_name}`，拒绝构造 UI 客户端选择器");
        }
        let svcs = self
            .ctx
            .lookup_all(
                ui_provider::REQUIREMENT,
                &format!("zpf.provider={trimmed}"),
            )
            .map_err(|e| anyhow::anyhow!("查询插件 `{trimmed}` UI 扩展服务失败: {e}"))?;
        match svcs.len() {
            0 => Ok(None),
            1 => Ok(Some(UiProviderClient::with_service(
                &self.ctx,
                svcs.into_iter().next().unwrap(),
            ))),
            n => bail!(
                "插件 `{trimmed}` 存在 {n} 个并存活跃的 zeroflow.ui 实例，拒绝歧义调度"
            ),
        }
    }

    /// 探测并同步单个插件的桌面端 UI 插槽清单至 `ExtensionHub`（零持锁跨 `.await`，异步返回后复核活跃态防复活）。
    pub async fn sync_plugin_ui_slots(
        &self,
        plugin_name: &str,
        plugin_dir: Option<PathBuf>,
    ) -> Result<Vec<String>> {
        if !self.is_plugin_active_in_kernel(plugin_name) {
            self.extension_hub.unregister_plugin(plugin_name);
            return Ok(Vec::new());
        }
        let client = match self.ui_provider_client_for_plugin(plugin_name) {
            Ok(Some(c)) => c,
            Ok(None) => {
                self.extension_hub.unregister_ui_slots(plugin_name);
                return Ok(Vec::new());
            }
            Err(err) => {
                self.extension_hub.unregister_ui_slots(plugin_name);
                return Err(err);
            }
        };
        match client.list_ui_slots(InvokeOpts::default()).await {
            Ok(WitResult::Ok(slots)) => {
                // 防止异步 list-ui-slots RPC 期间插件已被卸载，导致幽灵 UI 插槽索引复活
                if !self.is_plugin_active_in_kernel(plugin_name) {
                    self.extension_hub.unregister_plugin(plugin_name);
                    return Ok(Vec::new());
                }
                Ok(self
                    .extension_hub
                    .register_ui_slots(plugin_name, slots, plugin_dir))
            }
            Ok(WitResult::Err(msg)) => {
                self.extension_hub.unregister_ui_slots(plugin_name);
                bail!("插件 `{plugin_name}` list-ui-slots 返回错误: {msg}")
            }
            Err(err) => {
                self.extension_hub.unregister_ui_slots(plugin_name);
                bail!("调用插件 `{plugin_name}` list-ui-slots 失败: {err}")
            }
        }
    }

    /// 按 `(order, plugin_name, slot_id)` 升序列出全部已索引的插件 UI 插槽（可选按 `kind` 过滤）。
    pub fn list_plugin_ui_slots(&self, kind: Option<&str>) -> Vec<IndexedUiSlot> {
        self.extension_hub.list_ui_slots(kind)
    }

    /// 调用插件渲染指定 L1 声明式 UI 插槽的结构化 JSON（强校验插槽层级、响应体积与 JSON 对象格式）。
    pub async fn render_plugin_declarative_ui(
        &self,
        plugin_name: &str,
        slot_id: &str,
        ctx_json: &str,
    ) -> Result<String> {
        serde_json::from_str::<serde_json::Value>(ctx_json)
            .with_context(|| format!("ctx_json 不是合法 JSON，拒绝渲染 UI 插槽 `{slot_id}`"))?;
        let slot = self
            .extension_hub
            .get_ui_slot(plugin_name, slot_id)
            .with_context(|| {
                format!("未找到插件 `{plugin_name}` 已注册的 UI 插槽 `{slot_id}`")
            })?;
        if slot.layer != "declarative" {
            bail!(
                "插件 `{}` 的 UI 插槽 `{}` 层级为 `{}`，不支持声明式渲染",
                slot.plugin_name,
                slot.slot_id,
                slot.layer
            );
        }
        if !self.is_plugin_active_in_kernel(&slot.plugin_name) {
            bail!("插件 `{}` 未处于活跃状态，无法渲染 UI 插槽", slot.plugin_name);
        }
        let client = self
            .ui_provider_client_for_plugin(&slot.plugin_name)?
            .with_context(|| {
                format!(
                    "插件 `{}` 未处于活跃状态或未提供 zeroflow.ui 接口",
                    slot.plugin_name
                )
            })?;
        let rendered = match client
            .render_declarative(
                slot.slot_id.clone(),
                ctx_json.to_string(),
                InvokeOpts::default(),
            )
            .await
        {
            Ok(WitResult::Ok(json)) => json,
            Ok(WitResult::Err(msg)) => bail!(
                "插件 `{}` 渲染声明式 UI 插槽 `{}` 返回错误: {msg}",
                slot.plugin_name,
                slot.slot_id
            ),
            Err(err) => bail!(
                "调用插件 `{}` render-declarative (`{}`) 失败: {err}",
                slot.plugin_name,
                slot.slot_id
            ),
        };
        if rendered.len() > MAX_UI_DECLARATIVE_JSON_BYTES {
            bail!(
                "插件 `{}` 声明式 UI 插槽 `{}` 返回 JSON 体积（{} 字节）超过上限（最大 {MAX_UI_DECLARATIVE_JSON_BYTES} 字节）",
                slot.plugin_name,
                slot.slot_id,
                rendered.len()
            );
        }
        let parsed: serde_json::Value = serde_json::from_str(&rendered).with_context(|| {
            format!(
                "插件 `{}` 声明式 UI 插槽 `{}` 返回内容不是合法 JSON",
                slot.plugin_name, slot.slot_id
            )
        })?;
        if !parsed.is_object() {
            bail!(
                "插件 `{}` 声明式 UI 插槽 `{}` 返回内容必须是 JSON 对象",
                slot.plugin_name,
                slot.slot_id
            );
        }
        Ok(rendered)
    }

    /// 调度执行插件 UI 插槽动作（适用于 L1 声明式按钮与 L2 iframe 白名单 postMessage RPC）。
    pub async fn invoke_plugin_ui_action(
        &self,
        plugin_name: &str,
        slot_id: &str,
        action_id: &str,
        payload_json: &str,
        ctx_json: &str,
    ) -> Result<String> {
        if action_id.is_empty()
            || action_id.trim() != action_id
            || action_id.len() > 128
            || action_id.chars().any(char::is_control)
        {
            bail!("非法 UI 动作标识 `{action_id}`（不能为空、超长或包含首尾空白与控制字符）");
        }
        serde_json::from_str::<serde_json::Value>(payload_json)
            .with_context(|| format!("UI 动作 `{action_id}` 的 payload_json 不是合法 JSON"))?;
        serde_json::from_str::<serde_json::Value>(ctx_json)
            .with_context(|| format!("UI 动作 `{action_id}` 的 ctx_json 不是合法 JSON"))?;
        let slot = self
            .extension_hub
            .get_ui_slot(plugin_name, slot_id)
            .with_context(|| {
                format!("未找到插件 `{plugin_name}` 已注册的 UI 插槽 `{slot_id}`")
            })?;
        if !self.is_plugin_active_in_kernel(&slot.plugin_name) {
            bail!("插件 `{}` 未处于活跃状态，无法调用 UI 动作", slot.plugin_name);
        }
        let client = self
            .ui_provider_client_for_plugin(&slot.plugin_name)?
            .with_context(|| {
                format!(
                    "插件 `{}` 未处于活跃状态或未提供 zeroflow.ui 接口",
                    slot.plugin_name
                )
            })?;
        match client
            .invoke_action(
                slot.slot_id.clone(),
                action_id.to_string(),
                payload_json.to_string(),
                ctx_json.to_string(),
                InvokeOpts::default(),
            )
            .await
        {
            Ok(WitResult::Ok(output)) => Ok(output),
            Ok(WitResult::Err(msg)) => bail!(
                "插件 `{}` UI 插槽 `{}` 执行动作 `{action_id}` 返回错误: {msg}",
                slot.plugin_name,
                slot.slot_id
            ),
            Err(err) => bail!(
                "调用插件 `{}` UI 插槽 `{}` 动作 `{action_id}` 失败: {err}",
                slot.plugin_name,
                slot.slot_id
            ),
        }
    }

    /// 解析并安全读取已注册 L2 `iframe` 插件的 `ui/` 静态资产（供桌面端 `zf-plugin://` 协议处理器复用）：
    /// - 强制 `rel_path` 位于 `ui/` 之下（支持剥离单层前导 `/`），彻底拒绝访问 `package.json`、`index.mjs`、`zpf.toml` 等外部文件；
    /// - 对插件根目录、`<plugin_dir>/ui` 与目标文件执行 `canonicalize`，彻底拦截各级符号链接逃逸；
    /// - 强制单文件 `<= MAX_UI_ASSET_BYTES`（16 MiB）并以 `File::take(MAX_UI_ASSET_BYTES + 1)` 防 TOCTOU；
    /// - 提取并清洗该插件唯一活跃调用方的 `permissions.net` 作为 `allowed_net_hosts`（防 CSP 注入）。
    pub fn resolve_plugin_ui_asset(
        &self,
        plugin_slug: &str,
        rel_path: &str,
    ) -> Result<ResolvedPluginUiAsset> {
        if plugin_slug.is_empty()
            || plugin_slug.len() > MAX_PLUGIN_SLUG_LEN
            || !plugin_slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-'))
        {
            bail!("非法插件 UI slug `{plugin_slug}`（仅允许非空小写 [a-z0-9_-] 且不超过 {MAX_PLUGIN_SLUG_LEN} 字节）");
        }
        let (plugin_name, plugin_dir) = self
            .extension_hub
            .resolve_ui_plugin_dir_by_slug(plugin_slug)
            .with_context(|| format!("未找到已注册 L2 iframe 插槽的活跃插件 `{plugin_slug}`"))?;
        if !self.is_plugin_active_in_kernel(&plugin_name) {
            bail!("插件 `{plugin_name}` 未处于活跃状态，拒绝提供 UI 静态资产");
        }

        let normalized_rel = validate_ui_asset_rel_path(rel_path, true)
            .map_err(|reason| anyhow::anyhow!("拒绝读取插件 `{plugin_name}` UI 资产: {reason}"))?;

        let canon_plugin_dir = fs::canonicalize(&plugin_dir).with_context(|| {
            format!("插件 `{plugin_name}` 根目录 `{}` 不可访问", plugin_dir.display())
        })?;
        let ui_root = canon_plugin_dir.join("ui");
        let canon_ui_root = fs::canonicalize(&ui_root).with_context(|| {
            format!("插件 `{plugin_name}` 缺少合法 `ui/` 静态资源目录")
        })?;
        if !canon_ui_root.starts_with(&canon_plugin_dir) || !canon_ui_root.is_dir() {
            bail!("拒绝读取：插件 `{plugin_name}` 的 `ui/` 目录越界或不是普通目录");
        }

        let sub_rel = normalized_rel
            .strip_prefix(UI_ASSET_ROOT_PREFIX)
            .expect("validate_ui_asset_rel_path 已确保包含 ui/ 前缀");
        let candidate = canon_ui_root.join(sub_rel);
        let canon_target = fs::canonicalize(&candidate).with_context(|| {
            format!("插件 `{plugin_name}` UI 静态资产 `{normalized_rel}` 不存在或不可访问")
        })?;
        if !canon_target.starts_with(&canon_ui_root) {
            bail!(
                "拒绝读取：插件 `{plugin_name}` UI 资产 `{rel_path}` 解析后逃逸出 `ui/` 目录"
            );
        }

        // 打开命名管道可能阻塞，先检查路径，打开后仍需复核文件句柄。
        let target_meta = fs::symlink_metadata(&canon_target).with_context(|| {
            format!("读取插件 `{plugin_name}` UI 资产 `{normalized_rel}` 元数据失败")
        })?;
        if !target_meta.is_file() {
            bail!("拒绝读取：`{normalized_rel}` 不是普通文件");
        }
        let file = File::open(&canon_target).with_context(|| {
            format!("打开插件 `{plugin_name}` UI 资产 `{normalized_rel}` 失败")
        })?;
        let meta = file.metadata().with_context(|| {
            format!("读取插件 `{plugin_name}` UI 资产 `{normalized_rel}` 元数据失败")
        })?;
        if !meta.is_file() {
            bail!("拒绝读取：`{normalized_rel}` 不是普通文件");
        }
        if meta.len() > MAX_UI_ASSET_BYTES {
            bail!(
                "插件 `{plugin_name}` UI 资产 `{normalized_rel}` 超过大小上限（最大 {MAX_UI_ASSET_BYTES} 字节）"
            );
        }

        let mut bytes = Vec::new();
        file.take(MAX_UI_ASSET_BYTES + 1)
            .read_to_end(&mut bytes)
            .with_context(|| {
                format!("读取插件 `{plugin_name}` UI 资产 `{normalized_rel}` 内容失败")
            })?;
        if bytes.len() as u64 > MAX_UI_ASSET_BYTES {
            bail!(
                "插件 `{plugin_name}` UI 资产 `{normalized_rel}` 超过大小上限（最大 {MAX_UI_ASSET_BYTES} 字节）"
            );
        }

        let content_type = ui_asset_content_type(&canon_target);
        let allowed_net_hosts = self.lookup_allowed_net_hosts_for_plugin(&plugin_name);

        Ok(ResolvedPluginUiAsset {
            plugin_name,
            plugin_slug: plugin_slug.to_string(),
            canonical_path: canon_target,
            content_type,
            bytes,
            allowed_net_hosts,
        })
    }

    /// 查询指定插件唯一活跃 caller 经 `declared ∩ granted` 授予并清洗后的网络白名单（歧义或未授权一律 fail-closed 返回空列表）。
    fn lookup_allowed_net_hosts_for_plugin(&self, plugin_name: &str) -> Vec<String> {
        let mut keys = BTreeSet::new();
        for entry in self.embedded.kernel().registry().list() {
            if entry.plugin.name == plugin_name {
                let tag = compute_caller_tag(&entry.plugin.publisher);
                keys.insert((
                    entry.plugin.name.clone(),
                    entry.plugin.version.to_string(),
                    tag,
                ));
            }
        }
        if keys.len() != 1 {
            return Vec::new();
        }
        let key = keys.into_iter().next().unwrap();
        let Ok(caller) = self.host_api_state.lookup_caller(&key) else {
            return Vec::new();
        };
        let Some(arr) = caller.permissions.get("net").and_then(toml::Value::as_array) else {
            return Vec::new();
        };
        sanitize_csp_net_hosts(arr)
    }

    /// 调度执行已注册的插件自定义工具（`<plugin_slug>__<tool_name>`）。
    pub async fn execute_plugin_tool(
        &self,
        qualified_name: &str,
        args_json: &str,
        ctx_json: &str,
    ) -> Result<String> {
        let tool = self
            .extension_hub
            .get_tool(qualified_name)
            .with_context(|| format!("未找到已注册的插件工具 `{qualified_name}`"))?;
        let client = self
            .extension_client_for_plugin(&tool.plugin_name)?
            .with_context(|| {
                format!(
                    "插件 `{}` 未处于活跃状态或未提供 zeroflow.extension 接口",
                    tool.plugin_name
                )
            })?;
        match client
            .execute_tool(
                tool.raw_name.clone(),
                args_json.to_string(),
                ctx_json.to_string(),
                InvokeOpts::default(),
            )
            .await
        {
            Ok(WitResult::Ok(output)) => Ok(output),
            Ok(WitResult::Err(msg)) => bail!(
                "插件 `{}` 执行工具 `{}` 返回错误: {msg}",
                tool.plugin_name,
                tool.raw_name
            ),
            Err(err) => bail!(
                "调用插件 `{}` 工具 `{}` 失败: {err}",
                tool.plugin_name,
                tool.raw_name
            ),
        }
    }

    /// 调度执行已注册的插件斜杠命令（支持传入带或不带 `/`、大小写不敏感）。
    pub async fn execute_plugin_command(
        &self,
        command: &str,
        args: &str,
        ctx_json: &str,
    ) -> Result<String> {
        let indexed = self
            .extension_hub
            .get_command(command)
            .with_context(|| format!("未找到已注册的插件斜杠命令 `{command}`"))?;
        let client = self
            .extension_client_for_plugin(&indexed.plugin_name)?
            .with_context(|| {
                format!(
                    "插件 `{}` 未处于活跃状态或未提供 zeroflow.extension 接口",
                    indexed.plugin_name
                )
            })?;
        match client
            .execute_command(
                indexed.command.clone(),
                args.to_string(),
                ctx_json.to_string(),
                InvokeOpts::default(),
            )
            .await
        {
            Ok(WitResult::Ok(output)) => Ok(output),
            Ok(WitResult::Err(msg)) => bail!(
                "插件 `{}` 执行斜杠命令 `{}` 返回错误: {msg}",
                indexed.plugin_name,
                indexed.command
            ),
            Err(err) => bail!(
                "调用插件 `{}` 斜杠命令 `{}` 失败: {err}",
                indexed.plugin_name,
                indexed.command
            ),
        }
    }

    /// 调度执行已注册的插件自定义工作流节点（必须带 `plugin:` 前缀）。
    pub async fn execute_plugin_workflow_node(
        &self,
        node_type: &str,
        input_json: &str,
        ctx_json: &str,
    ) -> Result<String> {
        let node = self
            .extension_hub
            .get_workflow_node(node_type)
            .with_context(|| format!("未找到已注册的插件工作流节点 `{node_type}`"))?;
        let client = self
            .extension_client_for_plugin(&node.plugin_name)?
            .with_context(|| {
                format!(
                    "插件 `{}` 未处于活跃状态或未提供 zeroflow.extension 接口",
                    node.plugin_name
                )
            })?;
        match client
            .execute_workflow_node(
                node.node_type.clone(),
                input_json.to_string(),
                ctx_json.to_string(),
                InvokeOpts::default(),
            )
            .await
        {
            Ok(WitResult::Ok(output)) => Ok(output),
            Ok(WitResult::Err(msg)) => bail!(
                "插件 `{}` 执行工作流节点 `{}` 返回错误: {msg}",
                node.plugin_name,
                node.node_type
            ),
            Err(err) => bail!(
                "调用插件 `{}` 工作流节点 `{}` 失败: {err}",
                node.plugin_name,
                node.node_type
            ),
        }
    }

    /// 执行改写型（Waterfall）生命周期钩子链：
    /// 按 `(priority, plugin_name)` 升序依次串联，单个插件失败或返回非法 JSON 时保留上一个有效载荷并记入告警列表。
    pub async fn run_waterfall_hook(
        &self,
        point: &str,
        initial_payload_json: &str,
    ) -> (String, Vec<String>) {
        let hooks = self.extension_hub.list_hooks(point);
        let initial_is_object = serde_json::from_str::<serde_json::Value>(initial_payload_json)
            .ok()
            .is_some_and(|v| v.is_object());
        let mut current = initial_payload_json.to_string();
        let mut warnings = Vec::new();
        for hook in hooks {
            let client = match self.extension_client_for_plugin(&hook.plugin_name) {
                Ok(Some(c)) => c,
                Ok(None) => {
                    warnings.push(format!(
                        "插件 `{}` 未运行或未提供 zeroflow.extension 接口，已跳过钩子 `{point}`",
                        hook.plugin_name
                    ));
                    continue;
                }
                Err(err) => {
                    warnings.push(format!(
                        "查找插件 `{}` 扩展客户端失败，已跳过钩子 `{point}`: {err}",
                        hook.plugin_name
                    ));
                    continue;
                }
            };
            match client
                .run_hook(point.to_string(), current.clone(), InvokeOpts::default())
                .await
            {
                Ok(WitResult::Ok(next_payload)) => {
                    if next_payload.trim().is_empty() {
                        warnings.push(format!(
                            "插件 `{}` 钩子 `{point}` 返回空响应，已保留上一个有效载荷",
                            hook.plugin_name
                        ));
                    } else {
                        match serde_json::from_str::<serde_json::Value>(&next_payload) {
                            Err(_) => {
                                warnings.push(format!(
                                    "插件 `{}` 钩子 `{point}` 返回非法 JSON，已保留上一个有效载荷",
                                    hook.plugin_name
                                ));
                            }
                            Ok(parsed) if initial_is_object && !parsed.is_object() => {
                                warnings.push(format!(
                                    "插件 `{}` 钩子 `{point}` 返回非 JSON 对象载荷，已保留上一个有效载荷",
                                    hook.plugin_name
                                ));
                            }
                            Ok(_) => {
                                current = next_payload;
                            }
                        }
                    }
                }
                Ok(WitResult::Err(msg)) => {
                    warnings.push(format!(
                        "插件 `{}` 钩子 `{point}` 返回错误（已跳过）: {msg}",
                        hook.plugin_name
                    ));
                }
                Err(err) => {
                    warnings.push(format!(
                        "调用插件 `{}` 钩子 `{point}` 失败（已跳过）: {err}",
                        hook.plugin_name
                    ));
                }
            }
        }
        (current, warnings)
    }

    /// 并发通知所有订阅指定并行（Parallel）生命周期钩子的插件；单个插件失败仅记入告警列表，不中断宿主。
    pub async fn run_parallel_hook(&self, point: &str, payload_json: &str) -> Vec<String> {
        let hooks = self.extension_hub.list_hooks(point);
        if hooks.is_empty() {
            return Vec::new();
        }
        let mut indexed_warnings: Vec<(usize, String)> = Vec::new();
        let mut join_set = tokio::task::JoinSet::new();
        for (idx, hook) in hooks.into_iter().enumerate() {
            match self.extension_client_for_plugin(&hook.plugin_name) {
                Ok(Some(client)) => {
                    let plugin_name = hook.plugin_name;
                    let point_owned = point.to_string();
                    let payload_owned = payload_json.to_string();
                    join_set.spawn(async move {
                        let warning = match client
                            .run_hook(point_owned.clone(), payload_owned, InvokeOpts::default())
                            .await
                        {
                            Ok(WitResult::Ok(_)) => None,
                            Ok(WitResult::Err(msg)) => Some(format!(
                                "插件 `{plugin_name}` 钩子 `{point_owned}` 返回错误: {msg}"
                            )),
                            Err(err) => Some(format!(
                                "调用插件 `{plugin_name}` 钩子 `{point_owned}` 失败: {err}"
                            )),
                        };
                        (idx, warning)
                    });
                }
                Ok(None) => indexed_warnings.push((
                    idx,
                    format!(
                        "插件 `{}` 未运行或未提供 zeroflow.extension 接口，已跳过钩子 `{point}`",
                        hook.plugin_name
                    ),
                )),
                Err(err) => indexed_warnings.push((
                    idx,
                    format!(
                        "查找插件 `{}` 扩展客户端失败，已跳过钩子 `{point}`: {err}",
                        hook.plugin_name
                    ),
                )),
            }
        }
        while let Some(res) = join_set.join_next().await {
            match res {
                Ok((idx, Some(warning))) => indexed_warnings.push((idx, warning)),
                Ok((_, None)) => {}
                Err(err) => indexed_warnings.push((
                    usize::MAX,
                    format!("并行钩子 `{point}` 执行任务异常中止: {err}"),
                )),
            }
        }
        indexed_warnings.sort_by_key(|(idx, _)| *idx);
        indexed_warnings.into_iter().map(|(_, w)| w).collect()
    }

    /// 采集并聚合全部 `tool:before` 钩子插件决策（按 `(priority, plugin_name)` 顺序链式传递改写参数，
    /// 遵循 `Deny > RequireApproval > Rewrite > Allow` 与 fail-closed 原则）。
    pub async fn run_tool_before_hooks(
        &self,
        payload_json: &str,
        initial_args_json: &str,
    ) -> ToolBeforeDecision {
        let hooks = self.extension_hub.list_hooks("tool:before");
        if hooks.is_empty() {
            return ToolBeforeDecision::Allow;
        }
        let mut working_payload = payload_json.to_string();
        let mut responses: Vec<(String, std::result::Result<String, String>)> =
            Vec::with_capacity(hooks.len());
        for hook in hooks {
            let result = match self.extension_client_for_plugin(&hook.plugin_name) {
                Ok(Some(client)) => match client
                    .run_hook(
                        "tool:before".to_string(),
                        working_payload.clone(),
                        InvokeOpts::default(),
                    )
                    .await
                {
                    Ok(WitResult::Ok(body)) => {
                        if let Some(next_args) =
                            extract_tool_before_rewrite_args(&hook.plugin_name, &body)
                        {
                            working_payload =
                                apply_rewritten_args_to_payload(&working_payload, &next_args);
                        }
                        Ok(body)
                    }
                    Ok(WitResult::Err(msg)) => Err(msg),
                    Err(err) => Err(err.to_string()),
                },
                Ok(None) => Err("插件未运行或未提供 zeroflow.extension 接口".to_string()),
                Err(err) => Err(err.to_string()),
            };
            responses.push((hook.plugin_name, result));
        }
        aggregate_tool_before_responses(&responses, initial_args_json)
    }

    /// 采集并聚合全部 `approval:before` 钩子插件决策（严禁自动批准，遵循 `Deny > RequireApproval > NoObjection`）。
    pub async fn run_approval_before_hooks(&self, payload_json: &str) -> ApprovalBeforeDecision {
        let hooks = self.extension_hub.list_hooks("approval:before");
        if hooks.is_empty() {
            return ApprovalBeforeDecision::NoObjection;
        }
        let mut responses: Vec<(String, std::result::Result<String, String>)> =
            Vec::with_capacity(hooks.len());
        for hook in hooks {
            let result = match self.extension_client_for_plugin(&hook.plugin_name) {
                Ok(Some(client)) => match client
                    .run_hook(
                        "approval:before".to_string(),
                        payload_json.to_string(),
                        InvokeOpts::default(),
                    )
                    .await
                {
                    Ok(WitResult::Ok(body)) => Ok(body),
                    Ok(WitResult::Err(msg)) => Err(msg),
                    Err(err) => Err(err.to_string()),
                },
                Ok(None) => Err("插件未运行或未提供 zeroflow.extension 接口".to_string()),
                Err(err) => Err(err.to_string()),
            };
            responses.push((hook.plugin_name, result));
        }
        aggregate_approval_before_responses(&responses)
    }

    /// 向活跃且实现 `zeroflow.extension` 的插件热推送最新非敏感配置 JSON；无扩展接口时静默返回 `Ok(())`。
    pub async fn notify_plugin_config_change(
        &self,
        plugin_name: &str,
        config_json: &str,
    ) -> Result<()> {
        if !self.is_plugin_active_in_kernel(plugin_name) {
            return Ok(());
        }
        let Some(client) = self.extension_client_for_plugin(plugin_name)? else {
            return Ok(());
        };
        match client
            .on_config_change(config_json.to_string(), InvokeOpts::default())
            .await
        {
            Ok(WitResult::Ok(())) => Ok(()),
            Ok(WitResult::Err(msg)) => {
                bail!("插件 `{plugin_name}` on-config-change 返回错误: {msg}")
            }
            Err(err) => bail!("向插件 `{plugin_name}` 推送配置变更失败: {err}"),
        }
    }

    /// 统一反查指定插件名对应的确定性数据存储来源 `storage_origin`（供配置/密钥管理命令复用）：
    /// 1. 优先查询已登记的 `host_api_state` 活跃调用方（唯一命中直接返回；多来源碰撞报错拒绝猜测）；
    /// 2. 未处于运行态时，同时汇总 `plugins.lock.json` 与磁盘 `discover_dynamic_plugins` 中全部同名候选
    ///    （按规范化目录路径去重，锁记录严格执行完整性与一致性 fail-closed 校验），通过
    ///    [`compute_plugin_storage_origin`] 推导单一真相来源；存在多个不同来源时报错拒绝猜测。
    pub fn resolve_plugin_storage_origin(&self, plugin_name: &str) -> Result<String> {
        let trimmed = plugin_name.trim();
        if trimmed.is_empty() {
            bail!("插件名称不能为空");
        }

        // 1. 优先查活跃运行态已登记的强认证调用方
        let active_origins = self.host_api_state.lookup_storage_origins_by_name(trimmed);
        match active_origins.len() {
            1 => return Ok(active_origins.into_iter().next().unwrap()),
            n if n > 1 => bail!(
                "插件 `{trimmed}` 存在 {n} 个不同存储来源的活跃实例（{}），请显式指定 storage_origin",
                active_origins.join("、")
            ),
            _ => {}
        }

        // 2. 未运行态统一收集锁文件与磁盘目录的全部候选 storage_origin（绝不因锁命中跳过未锁定同名目录）
        let lock = load_plugins_lock(&self.plugins_dir)?;
        let mut candidate_origins = BTreeSet::new();
        let mut processed_locked_dirs = BTreeSet::new();
        let mut processed_locked_raw = BTreeSet::new();

        for (lock_key, entry) in &lock.plugins {
            if entry.name != trimmed {
                continue;
            }
            if !is_safe_rel_subpath(&entry.install_dir_rel) {
                bail!(
                    "锁文件中插件 `{trimmed}` 的安装路径 `{}` 非法，无法解析 storage_origin",
                    entry.install_dir_rel
                );
            }
            let dir = self.plugins_dir.join(&entry.install_dir_rel);
            lock.verify_plugin_dir(lock_key, &self.plugins_dir)
                .map_err(|e| {
                    anyhow::anyhow!(
                        "插件 `{trimmed}` 锁记录 `{lock_key}` 完整性校验失败（已按 fail-closed 拒绝）: {e}"
                    )
                })?;
            let discovered = parse_dynamic_plugin_dir(&dir).with_context(|| {
                format!(
                    "解析锁记录 `{lock_key}` 对应插件目录 `{}` 失败",
                    dir.display()
                )
            })?;
            let clamped = validate_and_clamp_locked_entry(
                lock_key,
                entry,
                &discovered,
                self.policy(),
                &self.bundled_official_hashes,
            )
            .map_err(|e| {
                anyhow::anyhow!(
                    "插件 `{trimmed}` 锁记录 `{lock_key}` 一致性或信任校验失败（已按 fail-closed 拒绝）: {e}"
                )
            })?;
            processed_locked_raw.insert(dir.clone());
            if let Ok(canon) = fs::canonicalize(&dir) {
                processed_locked_dirs.insert(canon);
            }
            candidate_origins.insert(compute_plugin_storage_origin(
                clamped.trust_level,
                &clamped.origin,
                &discovered.manifest,
                &discovered.dir,
            ));
        }

        // 3. 扫描 plugins_dir 中所有同名目录：已按锁校验过的目录跳过；若目录命中锁记录但先前未处理（说明锁记录名与清单名被篡改）须 fail-closed 校验
        let discovered_all = discover_dynamic_plugins(&self.plugins_dir)?;
        for item in discovered_all {
            if item.name != trimmed {
                continue;
            }
            let already_processed = processed_locked_raw.contains(&item.dir)
                || fs::canonicalize(&item.dir)
                    .ok()
                    .is_some_and(|canon| processed_locked_dirs.contains(&canon));
            if already_processed {
                continue;
            }
            if let Some((lock_key, lock_entry)) =
                find_locked_entry_for_dir(&lock, &self.plugins_dir, &item.dir)
            {
                lock.verify_plugin_dir(lock_key, &self.plugins_dir)
                    .map_err(|e| {
                        anyhow::anyhow!(
                            "插件 `{trimmed}` 锁记录 `{lock_key}` 完整性校验失败（已按 fail-closed 拒绝）: {e}"
                        )
                    })?;
                let clamped = validate_and_clamp_locked_entry(
                    lock_key,
                    lock_entry,
                    &item,
                    self.policy(),
                    &self.bundled_official_hashes,
                )
                .map_err(|e| {
                    anyhow::anyhow!(
                        "插件 `{trimmed}` 锁记录 `{lock_key}` 一致性或信任校验失败（已按 fail-closed 拒绝）: {e}"
                    )
                })?;
                candidate_origins.insert(compute_plugin_storage_origin(
                    clamped.trust_level,
                    &clamped.origin,
                    &item.manifest,
                    &item.dir,
                ));
                continue;
            }
            let trust = self.classify_trust_level(&item, false);
            let caller_origin = item.manifest.plugin.origin.as_deref().unwrap_or("");
            candidate_origins.insert(compute_plugin_storage_origin(
                trust,
                caller_origin,
                &item.manifest,
                &item.dir,
            ));
        }

        match candidate_origins.len() {
            1 => Ok(candidate_origins.into_iter().next().unwrap()),
            n if n > 1 => {
                let joined: Vec<String> = candidate_origins.into_iter().collect();
                bail!(
                    "插件 `{trimmed}` 在锁文件与插件目录中存在 {n} 个不同存储来源（{}），请显式指定 storage_origin",
                    joined.join("、")
                )
            }
            _ => bail!("未找到插件 `{trimmed}` 的活跃实例、锁记录或磁盘目录，无法解析 storage_origin"),
        }
    }

    /// 挂载宿主存储与密钥服务至本实例独享的 `zf.host.api` 与 `PluginConfigStore`。
    pub fn attach_host_services(
        &self,
        store: Arc<Store>,
        secrets: SecretVault,
        bridge: Option<Arc<dyn HostCapabilityBridge>>,
    ) {
        let resolved_bridge = bridge.unwrap_or_else(|| {
            Arc::new(DefaultStoreCapabilityBridge::new(
                store.clone(),
                self.notify_tx.clone(),
            ))
        });
        let api_ctx = Arc::new(HostApiContext::new(
            store.clone(),
            secrets.clone(),
            resolved_bridge,
        ));
        self.host_api_state.set_context(api_ctx);
        *self
            .plugin_config_store
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(PluginConfigStore::new(store, secrets));
    }

    /// 获取已挂载的插件隔离配置存储（若尚未调用 [`Self::attach_host_services`] 则返回 `None`）。
    pub fn plugin_config_store(&self) -> Option<PluginConfigStore> {
        self.plugin_config_store
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// 显式登记已通过内核校验的 `zf.host.api` 调用方身份与授权表（动态插件装入时亦会自动登记）。
    pub fn register_host_api_caller(&self, caller: AuthenticatedCaller) {
        self.host_api_state.register_caller(caller);
    }

    /// 从 `zf.host.api` 调用方认证表中移除指定插件名的全部登记条目。
    pub fn unregister_host_api_caller(&self, name: &str) -> Vec<AuthenticatedCaller> {
        self.host_api_state.unregister_caller_by_name(name)
    }

    /// 精确按 `(name, version, tag, origin)` 注销 `zf.host.api` 调用方记录（避免误删同版本多来源实例）。
    pub fn unregister_host_api_caller_exact(
        &self,
        name: &str,
        version: &str,
        tag: &str,
        origin: &str,
    ) -> Option<AuthenticatedCaller> {
        self.host_api_state
            .unregister_caller_exact(name, version, tag, origin)
    }

    /// 订阅宿主实时通知总线（解耦具体通知插件 crate，支持热插拔任意通知插件）。
    pub fn subscribe_notifications(&self) -> broadcast::Receiver<Notification> {
        self.notify_tx.subscribe()
    }

    /// 派发系统通知：广播至宿主事件总线，并异步投递给所有已动态加载的 `zeroflow:notifier` 插件。
    pub async fn dispatch_notification(&self, msg: Notification) {
        let _ = self.notify_tx.send(msg.clone());
        if let Ok(clients) = self.notifier_clients() {
            for client in clients {
                let _ = client.send(msg.clone(), InvokeOpts::default()).await;
            }
        }
    }

    fn state_file_path(&self) -> PathBuf {
        self.plugins_dir.join("plugins-state.json")
    }

    fn load_state_file(&self) -> DynamicPluginStateFile {
        load_state_file_from(&self.state_file_path())
    }

    fn save_state_file(&self, st: &DynamicPluginStateFile) -> Result<()> {
        save_state_file_atomic(&self.state_file_path(), st)
    }

    /// 根据当前安全策略、清单发行方及启动期内存不可变预置哈希判定动态插件信任等级：
    /// - `strict` 模式下所有本地插件一律为 `Community`（由内核硬拒）；
    /// - 非 `strict` 且非手工安装（预置目录同步/加载）时，仅官方 `zf.*`（`publisher == ZF_PUBLISHER`）
    ///   且 `loader == native` 同时与 `self.bundled_official_hashes` 精确匹配时才授 `Verified`；
    /// - `install_plugin_from_dir` 永远不授 `Verified`：在 `permissive` 下恒为 `Community`（硬拒一切未签名 `native`），
    ///   仅在显式 `dev` 模式下授 `TrustLevel::Dev`。
    fn classify_trust_level(
        &self,
        discovered: &DiscoveredDynamicPlugin,
        is_manual_install: bool,
    ) -> TrustLevel {
        let mode = self.policy().mode;
        if mode == SecurityMode::Strict {
            return TrustLevel::Community;
        }
        if !is_manual_install
            && discovered.manifest.runtime.loader == LoaderKind::Native
            && is_official_publisher_manifest(&discovered.manifest)
        {
            if let Some(expected_fp) = self.bundled_official_hashes.get(&discovered.name) {
                if let Ok(actual_fp) = compute_plugin_dir_fingerprint(&discovered.dir) {
                    if &actual_fp == expected_fp {
                        return TrustLevel::Verified;
                    }
                }
            }
        }
        if mode == SecurityMode::Dev {
            TrustLevel::Dev
        } else {
            TrustLevel::Community
        }
    }

    /// 构造无条件覆写来源身份的清单副本（禁止任何本地未验签插件伪造 `origin`）。
    fn sanitized_manifest(discovered: &DiscoveredDynamicPlugin) -> Manifest {
        let mut manifest = discovered.manifest.clone();
        sanitize_unverified_origin(&discovered.dir, &mut manifest);
        manifest
    }

    fn trust_level_str(trust: TrustLevel) -> &'static str {
        match trust {
            TrustLevel::Core => "core",
            TrustLevel::Verified => "verified",
            TrustLevel::Community => "community",
            TrustLevel::Dev => "dev",
        }
    }

    /// 启动阶段自动加载 `plugins_dir` 中所有未被用户禁用的普通插件；单个插件加载失败不影响宿主启动。
    pub async fn autoload_enabled_dynamic_plugins(&self) {
        let st = self.load_state_file();
        let Ok(discovered) = discover_dynamic_plugins(&self.plugins_dir) else {
            return;
        };
        let lock = match load_plugins_lock(&self.plugins_dir) {
            Ok(lock) => lock,
            Err(err) => {
                // 锁文件存在但损坏/非法时 fail-closed，记录诊断错误且不盲目加载磁盘插件
                let msg = format!("锁文件校验失败，已拒绝自动加载: {err}");
                if let Ok(mut guard) = self.dynamic_errors.lock() {
                    for item in &discovered {
                        if !st.disabled.contains(&item.name) {
                            guard.insert(item.name.clone(), msg.clone());
                        }
                    }
                }
                return;
            }
        };
        for item in discovered {
            if st.disabled.contains(&item.name) {
                continue;
            }
            let res = if let Some((lock_key, lock_entry)) =
                find_locked_entry_for_dir(&lock, &self.plugins_dir, &item.dir)
            {
                match lock.verify_plugin_dir(lock_key, &self.plugins_dir) {
                    Ok(()) => match validate_and_clamp_locked_entry(
                        lock_key,
                        lock_entry,
                        &item,
                        self.policy(),
                        &self.bundled_official_hashes,
                    ) {
                        Ok(clamped) => {
                            self.install_discovered_with_trust(
                                &item,
                                clamped.trust_level,
                                Some(&clamped.origin),
                                Some(&lock_entry.granted_permissions),
                            )
                            .await
                        }
                        Err(err) => Err(anyhow::anyhow!(
                            "插件 `{}` 锁记录一致性或信任校验失败（已拒绝加载）: {err}",
                            item.name
                        )),
                    },
                    Err(err) => Err(anyhow::anyhow!(
                        "插件 `{}` 锁文件完整性校验失败（已拒绝加载）: {err}",
                        item.name
                    )),
                }
            } else {
                self.install_discovered_into_kernel(&item).await
            };
            if let Err(err) = res {
                if let Ok(mut guard) = self.dynamic_errors.lock() {
                    guard.insert(item.name.clone(), err.to_string());
                }
            }
        }
    }

    /// 根据插件接口自动构造通用默认配置 TOML 字节（零具体插件名硬编码）。
    fn default_config_for_plugin(&self, discovered: &DiscoveredDynamicPlugin) -> Vec<u8> {
        if discovered
            .interfaces
            .iter()
            .any(|i| i.starts_with("zeroflow.market/"))
        {
            let mkt = self.market_dir.display().to_string().replace('\\', "/");
            let git_mkt = self
                .runtime_dir
                .join("market-git")
                .display()
                .to_string()
                .replace('\\', "/");
            return format!("catalog_dir = \"{mkt}\"\ncache_dir = \"{git_mkt}\"\n").into_bytes();
        }
        Vec::new()
    }

    async fn install_discovered_into_kernel(
        &self,
        discovered: &DiscoveredDynamicPlugin,
    ) -> Result<TrustLevel> {
        let trust = self.classify_trust_level(discovered, false);
        self.install_discovered_with_trust(discovered, trust, None, None)
            .await
    }

    async fn install_discovered_with_trust(
        &self,
        discovered: &DiscoveredDynamicPlugin,
        trust: TrustLevel,
        locked_origin: Option<&str>,
        granted_permissions: Option<&toml::Table>,
    ) -> Result<TrustLevel> {
        let Some(artifact) = discovered.artifact_path.as_ref() else {
            let reason = discovered
                .artifact_error
                .clone()
                .unwrap_or_else(|| format!("插件 `{}` 缺少可执行入口或当前平台 `{HOST_TARGET}` 动态库产物", discovered.name));
            bail!("{reason}");
        };
        // 安装前再次复核产物真实路径严格位于插件根目录内，防止发现到装入之间被软链替换
        canonicalize_inside_root(&discovered.dir, artifact)?;

        let mut manifest = Self::sanitized_manifest(discovered);
        // 锁定条目必须采用锁文件记录的真实 origin，绝不信任磁盘清单自报值
        if let Some(origin) = locked_origin {
            manifest.plugin.origin = Some(origin.to_string());
        }
        let caller_origin = manifest
            .plugin
            .origin
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| manifest.effective_publisher().to_string());
        // 与 resolve_plugin_storage_origin 共用单一 storage_origin 推导函数，消除安装与重启/卸载命名空间分叉
        let storage_origin =
            compute_plugin_storage_origin(trust, &caller_origin, &manifest, &discovered.dir);
        // JS/TS 扩展在 setup 时就读取 JSON 配置。仅恢复本来源保存的值，保留密钥引用，
        // 不解密，也不覆盖市场等接口专用的 TOML 初始化参数。
        let mut cfg_bytes: Bytes = self.default_config_for_plugin(discovered).into();
        if cfg_bytes.is_empty()
            && manifest.runtime.loader == LoaderKind::Js
            && discovered.interfaces.iter().any(|i| i.starts_with("zeroflow.extension/"))
        {
            if let Some(store) = self.plugin_config_store() {
                let config = store.load_config_map(&storage_origin, &discovered.name)?;
                if !config.is_empty() {
                    cfg_bytes = serde_json::to_vec(&config)?.into();
                }
            }
        }
        let factory = PluginFactoryBuilder::from_manifest(
            &discovered.dir,
            &manifest,
            trust,
            loader_permissions(
                manifest.runtime.loader,
                &self.runtime_dir,
                &discovered.dir,
                &discovered.name,
            )?,
            self.policy(),
            cfg_bytes.clone(),
        )
        .map_err(|e| anyhow::anyhow!("构建插件 `{}` 工厂被拒绝或失败: {e}", discovered.name))?;
        let caller_tag = compute_caller_tag(manifest.effective_publisher());
        // 仅信任 declared ∩ granted_permissions 交集；未锁定本地目录插件默认零高危权限（fail-closed）
        let caller_perms = granted_permissions
            .map(|granted| intersect_permissions(&manifest.permissions, granted))
            .unwrap_or_default();
        let mut spec = PluginSpec::new(manifest, factory);
        if !cfg_bytes.is_empty() {
            spec = spec.with_config(cfg_bytes);
        }
        // 在 install_spec 之前预登记调用方，使插件 init()/start() 阶段即可调用 zf.host.api；
        // 若装入失败，caller_guard 在 Drop 时精确回滚本次登记而不误删既有运行实例。
        let caller_guard = self.host_api_state.register_caller_guarded(AuthenticatedCaller {
            origin: caller_origin,
            storage_origin,
            name: discovered.name.clone(),
            version: discovered.version.clone(),
            tag: caller_tag,
            permissions: caller_perms,
        });
        if let Err(e) = self.embedded.kernel().install_spec(spec).await {
            drop(caller_guard);
            return Err(anyhow::anyhow!(
                "{}",
                crate::runtime_v3_validation::decorate_runtime_plugin_install_err(&discovered.name, &discovered.interfaces, e)
            ));
        }
        caller_guard.commit();
        if let Ok(mut guard) = self.dynamic_errors.lock() {
            guard.remove(&discovered.name);
        }
        // 自动探测并同步插件声明的 5 类动态扩展点（普通非扩展插件直接返回 Ok(vec![])，零副作用）
        match self.sync_plugin_extensions(&discovered.name).await {
            Ok(warnings) => {
                for w in warnings {
                    eprintln!("[ZeroFlow] 插件 `{}` 扩展清单告警: {w}", discovered.name);
                }
            }
            Err(err) => {
                eprintln!(
                    "[ZeroFlow] 插件 `{}` 同步扩展清单失败（已清空旧扩展索引）: {err}",
                    discovered.name
                );
                if let Ok(mut guard) = self.dynamic_errors.lock() {
                    guard.insert(discovered.name.clone(), format!("同步扩展清单失败: {err}"));
                }
            }
        }
        // 自动探测并同步插件声明的桌面端 UI 插槽清单（普通非 UI 插件直接返回 Ok(vec![])，零副作用）
        match self
            .sync_plugin_ui_slots(&discovered.name, Some(discovered.dir.clone()))
            .await
        {
            Ok(warnings) => {
                for w in warnings {
                    eprintln!("[ZeroFlow] 插件 `{}` UI 插槽告警: {w}", discovered.name);
                }
            }
            Err(err) => {
                eprintln!(
                    "[ZeroFlow] 插件 `{}` 同步 UI 插槽失败（已清空旧 UI 索引）: {err}",
                    discovered.name
                );
                if let Ok(mut guard) = self.dynamic_errors.lock() {
                    let message = format!("同步 UI 插槽失败: {err}");
                    guard.entry(discovered.name.clone())
                        .and_modify(|previous| {
                            previous.push('；');
                            previous.push_str(&message);
                        })
                        .or_insert(message);
                }
            }
        }
        Ok(trust)
    }

    /// 构造默认配置的 `zpf-installer::PluginInstaller`。
    fn plugin_installer(&self) -> PluginInstaller {
        PluginInstaller::new(
            &self.plugins_dir,
            self.policy().clone(),
            InstallerConfig::default(),
        )
    }

    /// 失败回滚辅助：严禁静默吞错，收集每一步回滚异常并拼接成清晰诊断信息。
    async fn rollback_failed_install(
        &self,
        installer: &PluginInstaller,
        new_entry: &zpf_installer::LockedPluginEntry,
        prev_lock_bytes: Option<&[u8]>,
        prev_state: &DynamicPluginStateFile,
        upgrade_backup: Option<(
            &zpf_installer::LockedPluginEntry,
            PathBuf,
            &mut StagingDirGuard,
            bool,
        )>,
        unloaded_locked_fallback: Option<(&str, &zpf_installer::LockedPluginEntry)>,
        old_was_unloaded: bool,
        new_is_protected: bool,
    ) -> String {
        let mut rollback_errs: Vec<String> = Vec::new();
        let new_dir = self.plugins_dir.join(&new_entry.install_dir_rel);

        // 加载失败时 ZPF 内核可能保留 `Failed` 状态实例，须先卸载清理再重载旧版或允许后续重试
        if !new_is_protected && self.has_live_plugin_in_kernel(&new_entry.name) {
            if let Err(err) = self.embedded.unload_plugin(&new_entry.name).await {
                rollback_errs.push(format!(
                    "清理失败残留内核实例 `{}` 失败: {err}",
                    new_entry.name
                ));
            }
            self.extension_hub.unregister_plugin(&new_entry.name);
            self.host_api_state
                .unregister_caller_by_name(&new_entry.name);
        }

        if let Some((old_entry, old_dir, backup_guard, was_old_active)) = upgrade_backup {
            // 热升级失败：恢复旧版目录、旧锁快照与状态文件，并按需重新加载旧版
            if new_dir != old_dir && is_safe_rel_subpath(&new_entry.install_dir_rel) {
                if let Ok(meta) = fs::symlink_metadata(&new_dir) {
                    let rm_res = if meta.is_dir() && !meta.file_type().is_symlink() {
                        fs::remove_dir_all(&new_dir)
                    } else {
                        fs::remove_file(&new_dir)
                    };
                    if let Err(err) = rm_res {
                        rollback_errs.push(format!("清理新版目录 `{}` 失败: {err}", new_dir.display()));
                    }
                }
            }
            if let Ok(meta) = fs::symlink_metadata(&old_dir) {
                let rm_res = if meta.is_dir() && !meta.file_type().is_symlink() {
                    fs::remove_dir_all(&old_dir)
                } else {
                    fs::remove_file(&old_dir)
                };
                if let Err(err) = rm_res {
                    rollback_errs.push(format!("移除坏新版目录 `{}` 失败: {err}", old_dir.display()));
                }
            }
            if let Err(err) = fs::rename(&backup_guard.path, &old_dir) {
                rollback_errs.push(format!("恢复旧版备份目录至 `{}` 失败: {err}", old_dir.display()));
            } else {
                backup_guard.disarm();
            }
            if let Err(err) = restore_plugins_lock_snapshot(&self.plugins_dir, prev_lock_bytes) {
                rollback_errs.push(format!("恢复旧锁文件失败: {err}"));
            }
            if let Err(err) = self.save_state_file(prev_state) {
                rollback_errs.push(format!("恢复 plugins-state.json 失败: {err}"));
            }
            if was_old_active && old_was_unloaded && !self.is_plugin_active_in_kernel(&old_entry.name) {
                let reload_res: Result<()> = async {
                    let lock = load_plugins_lock(&self.plugins_dir)?;
                    lock.verify_plugin_dir(&old_entry.origin, &self.plugins_dir)?;
                    let discovered = parse_dynamic_plugin_dir(&old_dir)?;
                    let clamped = validate_and_clamp_locked_entry(
                        &old_entry.origin,
                        old_entry,
                        &discovered,
                        self.policy(),
                        &self.bundled_official_hashes,
                    )?;
                    self.install_discovered_with_trust(
                        &discovered,
                        clamped.trust_level,
                        Some(&clamped.origin),
                        Some(&old_entry.granted_permissions),
                    )
                    .await?;
                    Ok(())
                }
                .await;
                if let Err(err) = reload_res {
                    rollback_errs.push(format!("重新加载旧版插件 `{}` 失败: {err}", old_entry.name));
                }
            }
            if !self.is_plugin_active_in_kernel(&old_entry.name) {
                self.extension_hub.unregister_plugin(&old_entry.name);
            }
            return if rollback_errs.is_empty() {
                format!("已回滚至旧版 `{}` ({})", old_entry.name, old_entry.version)
            } else {
                format!("回滚至旧版不完整：{}", rollback_errs.join("；"))
            };
        }

        // 全新安装失败：受保护插件碰撞总是移除新写入的伪造锁记录与目录；
        // 普通插件仅在旧插件未处于运行态（或新安装目录独立于运行态插件）时执行 remove。
        // 若卸载了同名的另一已锁定旧插件（无同源备份场景），在同目录时不得删除旧目录，回滚锁快照后经校验自动重载。
        let fallback_shares_dir = unloaded_locked_fallback
            .is_some_and(|(_, old_entry)| old_entry.install_dir_rel == new_entry.install_dir_rel);
        let can_remove_new_entry = new_is_protected
            || (!self.is_plugin_active_in_kernel(&new_entry.name) && !fallback_shares_dir);
        if can_remove_new_entry {
            if let Err(err) = installer.remove(&new_entry.origin) {
                rollback_errs.push(format!("移除锁记录 `{}` 失败: {err}", new_entry.origin));
            }
        }
        if unloaded_locked_fallback.is_some() || !can_remove_new_entry {
            if let Err(err) = restore_plugins_lock_snapshot(&self.plugins_dir, prev_lock_bytes) {
                rollback_errs.push(format!("恢复旧锁文件失败: {err}"));
            }
        }
        if let Err(err) = self.save_state_file(prev_state) {
            rollback_errs.push(format!("恢复 plugins-state.json 失败: {err}"));
        }
        let mut reloaded_old: Option<(&str, &str)> = None;
        if let Some((old_key, old_entry)) = unloaded_locked_fallback {
            if old_was_unloaded
                && !new_is_protected
                && !self.is_plugin_active_in_kernel(&old_entry.name)
            {
                let old_dir = self.plugins_dir.join(&old_entry.install_dir_rel);
                let reload_res: Result<()> = async {
                    let lock = load_plugins_lock(&self.plugins_dir)?;
                    lock.verify_plugin_dir(old_key, &self.plugins_dir)?;
                    let discovered = parse_dynamic_plugin_dir(&old_dir)?;
                    let clamped = validate_and_clamp_locked_entry(
                        old_key,
                        old_entry,
                        &discovered,
                        self.policy(),
                        &self.bundled_official_hashes,
                    )?;
                    self.install_discovered_with_trust(
                        &discovered,
                        clamped.trust_level,
                        Some(&clamped.origin),
                        Some(&old_entry.granted_permissions),
                    )
                    .await?;
                    Ok(())
                }
                .await;
                match reload_res {
                    Ok(()) => {
                        reloaded_old = Some((old_entry.name.as_str(), old_entry.version.as_str()));
                    }
                    Err(err) => {
                        rollback_errs.push(format!(
                            "重新加载已卸载旧版锁插件 `{}` 失败: {err}",
                            old_entry.name
                        ));
                    }
                }
            }
        }
        if !self.is_plugin_active_in_kernel(&new_entry.name) {
            self.extension_hub.unregister_plugin(&new_entry.name);
        }
        if rollback_errs.is_empty() {
            if let Some((name, version)) = reloaded_old {
                format!("已回滚并重载旧版锁插件 `{name}` ({version})")
            } else if can_remove_new_entry {
                "已回滚锁记录与安装目录".to_string()
            } else {
                "已保留运行中旧版并恢复锁文件快照".to_string()
            }
        } else {
            format!("回滚失败：{}", rollback_errs.join("；"))
        }
    }

    /// 通过 `zpf-installer` 统一安装来源 Spec（支持 `npm:` / `cargo:` / `github:` / `zpk:` / `dir:` 及本地路径）。
    /// 自动映射权限审批与 Cargo 编译期风险确认，落盘后强制校验核心插件保护、更新状态文件并热加载至内核；
    /// 任一后置校验或热加载失败均尽力原子回滚至旧版或清理新建记录，绝不静默吞错。
    pub async fn install_plugin_spec(
        &self,
        req: &InstallPluginRequest,
    ) -> Result<InstallPluginOutcome> {
        self.install_plugin_spec_checked(req, |_| Ok(())).await
    }

    /// 复用独立安装的安全策略与回滚逻辑，允许组合包在安装目录和锁文件提交前核验成员。
    pub(crate) async fn install_plugin_spec_checked(
        &self,
        req: &InstallPluginRequest,
        before_commit: impl FnOnce(zpf_installer::InstallCandidate<'_>) -> zpf_installer::Result<()>,
    ) -> Result<InstallPluginOutcome> {
        let normalized_spec = normalize_install_spec(&req.spec)?;
        let trust_store = load_optional_trust_store(req.trust_store_path.as_deref())?;
        let installer = self.plugin_installer();

        // 在安装前捕获锁文件原文快照、状态快照与同 spec 旧版目录备份（配 RAII Drop 保护）
        let prev_lock_bytes = read_plugins_lock_snapshot(&self.plugins_dir)?;
        let prev_lock = load_plugins_lock(&self.plugins_dir)?;
        let prev_state = self.load_state_file();
        let derived_origin_opt = zpf_installer::InstallSpec::parse(&normalized_spec)
            .ok()
            .map(|s| s.derived_origin().to_string());
        let prev_entry_opt = derived_origin_opt
            .as_deref()
            .and_then(|origin| prev_lock.plugins.get(origin))
            .or_else(|| {
                prev_lock
                    .plugins
                    .values()
                    .find(|e| e.spec == normalized_spec)
            })
            .cloned();
        let mut backup_guard_opt: Option<(
            zpf_installer::LockedPluginEntry,
            PathBuf,
            StagingDirGuard,
            bool,
        )> = None;
        if let Some(old_entry) = prev_entry_opt {
            if is_safe_rel_subpath(&old_entry.install_dir_rel) {
                let old_dir = self.plugins_dir.join(&old_entry.install_dir_rel);
                if let Ok(meta) = fs::symlink_metadata(&old_dir) {
                    if meta.is_dir() && !meta.file_type().is_symlink() {
                        let was_old_active = self.is_plugin_active_in_kernel(&old_entry.name);
                        fs::create_dir_all(&self.plugins_dir)?;
                        let backup_dir = self
                            .plugins_dir
                            .join(format!(".upgrade-backup-{}", uuid::Uuid::new_v4()));
                        let guard = StagingDirGuard::new(backup_dir.clone());
                        copy_dir_recursive(&old_dir, &backup_dir).with_context(|| {
                            format!(
                                "备份旧版插件 `{}` 目录 `{}` 失败，已中止升级",
                                old_entry.name,
                                old_dir.display()
                            )
                        })?;
                        backup_guard_opt = Some((old_entry, old_dir, guard, was_old_active));
                    }
                }
            }
        }

        let opts = InstallOptions {
            approve_permissions: req.approve_permissions,
            confirm_cargo_build: req.confirm_cargo_build,
            trust_store,
        };

        let entry = match installer
            .install_checked(&normalized_spec, &opts, before_commit)
            .await
        {
            Ok(entry) => entry,
            Err(InstallError::PermissionApprovalRequired {
                plugin_name,
                origin,
                permissions,
            }) => {
                return Ok(InstallPluginOutcome::PermissionApprovalRequired {
                    plugin_name,
                    origin,
                    permissions: toml_table_to_json(&permissions),
                });
            }
            Err(InstallError::CargoBuildConfirmationRequired {
                crate_name,
                reasons,
            }) => {
                return Ok(InstallPluginOutcome::CargoBuildConfirmationRequired {
                    crate_name,
                    reasons,
                });
            }
            Err(err) => {
                return Err(anyhow::anyhow!("安装插件失败: {err}"));
            }
        };

        // 严禁安装覆盖系统核心必须插件或宿主受保护加载器
        if is_core_plugin(&entry.name) || self.embedded.is_protected_plugin(&entry.name) {
            let upgrade_arg = backup_guard_opt
                .as_mut()
                .map(|(old_e, old_d, g, active)| (&*old_e, old_d.clone(), g, *active));
            let rb_msg = self
                .rollback_failed_install(
                    &installer,
                    &entry,
                    prev_lock_bytes.as_deref(),
                    &prev_state,
                    upgrade_arg,
                    None,
                    false,
                    true,
                )
                .await;
            bail!(
                "`{}` 为宿主受保护插件保留名称，已拒绝安装（{rb_msg}）",
                entry.name
            );
        }

        // 无同源备份时，记录将被卸载的同名其他已锁定旧插件上下文，以便回滚时校验并自动重载
        let unloaded_locked_fallback: Option<(String, zpf_installer::LockedPluginEntry)> =
            if backup_guard_opt.is_none() {
                prev_lock
                    .plugins
                    .iter()
                    .find(|(_, e)| e.name == entry.name)
                    .map(|(k, e)| (k.clone(), e.clone()))
            } else {
                None
            };
        let fallback_ref = unloaded_locked_fallback
            .as_ref()
            .map(|(k, e)| (k.as_str(), e));

        // 若同名旧版本当前在内核中仍有未卸载实例（含 Active / Failed 残留），先安全卸载再装载新版
        let mut old_was_unloaded = false;
        let was_old_active_before_unload = self.is_plugin_active_in_kernel(&entry.name);
        if self.has_live_plugin_in_kernel(&entry.name) {
            if let Err(err) = self.embedded.unload_plugin(&entry.name).await {
                let upgrade_arg = backup_guard_opt
                    .as_mut()
                    .map(|(old_e, old_d, g, active)| (&*old_e, old_d.clone(), g, *active));
                let rb_msg = self
                    .rollback_failed_install(
                        &installer,
                        &entry,
                        prev_lock_bytes.as_deref(),
                        &prev_state,
                        upgrade_arg,
                        fallback_ref,
                        false,
                        false,
                    )
                    .await;
                return Err(anyhow::anyhow!(
                    "卸载旧版插件 `{}` 失败（{rb_msg}）: {err}",
                    entry.name
                ));
            }
            self.extension_hub.unregister_plugin(&entry.name);
            self.host_api_state.unregister_caller_by_name(&entry.name);
            old_was_unloaded = was_old_active_before_unload;
        }

        // 原子更新 plugins-state.json（失败时回滚）
        let mut next_state = prev_state.clone();
        next_state.disabled.remove(&entry.name);
        next_state.uninstalled.remove(&entry.name);
        next_state.user_managed.insert(entry.name.clone());
        if let Err(err) = self.save_state_file(&next_state) {
            let upgrade_arg = backup_guard_opt
                .as_mut()
                .map(|(old_e, old_d, g, active)| (&*old_e, old_d.clone(), g, *active));
            let rb_msg = self
                .rollback_failed_install(
                    &installer,
                    &entry,
                    prev_lock_bytes.as_deref(),
                    &prev_state,
                    upgrade_arg,
                    fallback_ref,
                    old_was_unloaded,
                    false,
                )
                .await;
            return Err(err.context(format!("写入 plugins-state.json 失败（{rb_msg}）")));
        }

        // 当次安装刚经过进程内 PluginInstaller（含真实 TrustStore 验签），可直接使用 live entry
        // 的真实 origin 与 trust_level 进行热加载（同时再次复核刚落盘目录与锁哈希一致）。
        let load_res: Result<()> = async {
            let lock = load_plugins_lock(&self.plugins_dir)?;
            lock.verify_plugin_dir(&entry.origin, &self.plugins_dir)
                .map_err(|e| anyhow::anyhow!("校验刚安装插件 `{}` 锁记录失败: {e}", entry.name))?;
            let install_dir = self.plugins_dir.join(&entry.install_dir_rel);
            let discovered = parse_dynamic_plugin_dir(&install_dir)?;
            self.install_discovered_with_trust(
                &discovered,
                entry.trust_level,
                Some(&entry.origin),
                Some(&entry.granted_permissions),
            )
            .await?;
            Ok(())
        }
        .await;

        if let Err(err) = load_res {
            let upgrade_arg = backup_guard_opt
                .as_mut()
                .map(|(old_e, old_d, g, active)| (&*old_e, old_d.clone(), g, *active));
            let rb_msg = self
                .rollback_failed_install(
                    &installer,
                    &entry,
                    prev_lock_bytes.as_deref(),
                    &prev_state,
                    upgrade_arg,
                    fallback_ref,
                    old_was_unloaded,
                    false,
                )
                .await;
            return Err(anyhow::anyhow!(
                "插件 `{}` 热加载失败（{rb_msg}）: {err}",
                entry.name
            ));
        }

        // 安装与热加载均成功，Drop backup_guard_opt 自动清理旧版临时备份目录
        drop(backup_guard_opt);

        let plugins = self.list_plugins();
        let mut plugin = plugins
            .iter()
            .find(|p| p.origin.as_deref() == Some(entry.origin.as_str()))
            .or_else(|| plugins.iter().find(|p| p.name == entry.name))
            .cloned()
            .with_context(|| format!("插件 `{}` 安装并热加载完成，但未出现在插件列表中", entry.name))?;
        // 保留本次进程内验签得到的真实来源与信任等级
        plugin.origin = Some(entry.origin.clone());
        plugin.trust_level = Some(Self::trust_level_str(entry.trust_level).to_string());
        plugin.loader = Some(entry.loader.clone());
        plugin.spec = Some(entry.spec.clone());

        Ok(InstallPluginOutcome::Installed {
            plugin,
            locked_origin: entry.origin,
        })
    }

    /// 校验 `<plugins_dir>/plugins.lock.json` 中全部已锁定插件的磁盘完整性。
    pub fn verify_plugins_lock(&self) -> Result<()> {
        self.plugin_installer()
            .verify_lock()
            .map_err(|e| anyhow::anyhow!("插件锁文件校验失败: {e}"))
    }

    /// 运行期动态加载已安装在 `plugins_dir` 中的普通插件（支持对已卸载插件重新热加载）。
    pub async fn load_plugin(&self, name: &str) -> Result<PluginDescriptor> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("插件名称不能为空");
        }
        if is_core_plugin(trimmed) || self.embedded.is_protected_plugin(trimmed) {
            bail!("受保护插件 `{trimmed}` 已随宿主静态加载，禁止动态加载或覆盖");
        }
        if self.is_plugin_active_in_kernel(trimmed) {
            return self
                .list_plugins()
                .into_iter()
                .find(|p| p.name == trimmed)
                .with_context(|| format!("插件 `{trimmed}` 已处于运行状态"));
        }
        // 清理上次加载失败残留在内核中的 Failed 实例，避免重新加载时触发版本冲突
        if self.has_live_plugin_in_kernel(trimmed) {
            self.embedded
                .unload_plugin(trimmed)
                .await
                .map_err(|e| anyhow::anyhow!("清理插件 `{trimmed}` 异常残留实例失败: {e}"))?;
            self.host_api_state.unregister_caller_by_name(trimmed);
            self.extension_hub.unregister_plugin(trimmed);
        }

        let lock = load_plugins_lock(&self.plugins_dir)?;
        let discovered_all = discover_dynamic_plugins(&self.plugins_dir)?;
        let discovered = discovered_all
            .iter()
            .find(|p| {
                p.name == trimmed
                    && find_locked_entry_for_dir(&lock, &self.plugins_dir, &p.dir).is_some()
            })
            .or_else(|| discovered_all.iter().find(|p| p.name == trimmed))
            .with_context(|| {
                format!(
                    "在插件目录 `{}` 中未找到普通插件 `{trimmed}`",
                    self.plugins_dir.display()
                )
            })?;

        if let Some((lock_key, lock_entry)) =
            find_locked_entry_for_dir(&lock, &self.plugins_dir, &discovered.dir)
        {
            if let Err(err) = lock.verify_plugin_dir(lock_key, &self.plugins_dir) {
                let msg = format!("插件 `{trimmed}` 锁文件完整性校验失败（已拒绝加载）: {err}");
                if let Ok(mut guard) = self.dynamic_errors.lock() {
                    guard.insert(trimmed.to_string(), msg.clone());
                }
                bail!("{msg}");
            }
            let clamped = match validate_and_clamp_locked_entry(
                lock_key,
                lock_entry,
                discovered,
                self.policy(),
                &self.bundled_official_hashes,
            ) {
                Ok(c) => c,
                Err(err) => {
                    let msg = format!("插件 `{trimmed}` 锁记录一致性或信任校验失败（已拒绝加载）: {err}");
                    if let Ok(mut guard) = self.dynamic_errors.lock() {
                        guard.insert(trimmed.to_string(), msg.clone());
                    }
                    bail!("{msg}");
                }
            };
            self.install_discovered_with_trust(
                discovered,
                clamped.trust_level,
                Some(&clamped.origin),
                Some(&lock_entry.granted_permissions),
            )
            .await?;
        } else {
            self.install_discovered_into_kernel(discovered).await?;
        }

        let mut st = self.load_state_file();
        st.disabled.remove(trimmed);
        st.uninstalled.remove(trimmed);
        let _ = self.save_state_file(&st);

        self.list_plugins()
            .into_iter()
            .find(|p| p.name == trimmed)
            .with_context(|| format!("插件 `{trimmed}` 加载完成但未出现在插件列表中"))
    }

    /// 运行期动态卸载普通插件（核心必须插件与受保护加载器硬性拒绝卸载；卸载后保留磁盘文件，可随时重新加载）。
    pub async fn unload_plugin(&self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("插件名称不能为空");
        }
        if is_core_plugin(trimmed) || self.embedded.is_protected_plugin(trimmed) {
            bail!("受保护插件 `{trimmed}` 为系统安全与运行底线组件，禁止卸载");
        }

        if self.has_live_plugin_in_kernel(trimmed) {
            self.embedded
                .unload_plugin(trimmed)
                .await
                .map_err(|e| anyhow::anyhow!("动态卸载插件 `{trimmed}` 失败: {e}"))?;
        }
        self.host_api_state.unregister_caller_by_name(trimmed);
        self.extension_hub.unregister_plugin(trimmed);

        let mut st = self.load_state_file();
        st.disabled.insert(trimmed.to_string());
        self.save_state_file(&st)?;
        if let Ok(mut guard) = self.dynamic_errors.lock() {
            guard.remove(trimmed);
        }
        Ok(())
    }

    /// 从外部插件目录安装普通插件到 `plugins_dir` 并立即热加载：
    /// 先将源目录拷贝至临时 staging 目录（跳过符号链接），仅对 staged 副本执行清单解析、
    /// 策略预检与产物校验，全部通过后再原子替换目标目录，彻底消除预检到拷贝间的 TOCTOU。
    pub async fn install_plugin_from_dir(&self, source_dir: &Path) -> Result<PluginDescriptor> {
        let src_meta = fs::symlink_metadata(source_dir)
            .with_context(|| format!("读取源插件目录 `{}` 失败", source_dir.display()))?;
        if src_meta.file_type().is_symlink() || !src_meta.is_dir() {
            bail!(
                "源插件路径 `{}` 不是普通目录（拒绝符号链接）",
                source_dir.display()
            );
        }

        fs::create_dir_all(&self.plugins_dir)?;
        let staging_dir = self
            .plugins_dir
            .join(format!(".staging-{}", uuid::Uuid::new_v4()));
        let mut staging_guard = StagingDirGuard::new(staging_dir.clone());
        copy_dir_recursive(source_dir, &staging_dir)?;

        // 仅对 staged 副本执行清单解析、origin 无条件覆写与产物边界校验
        let discovered = parse_dynamic_plugin_dir(&staging_dir)?;
        if is_core_plugin(&discovered.name) || self.embedded.is_protected_plugin(&discovered.name) {
            bail!("`{}` 为宿主受保护插件保留名称，不可作为普通插件安装覆盖", discovered.name);
        }
        let target_dir = safe_plugin_target_dir(&self.plugins_dir, &discovered.name)?;
        // 禁止用非受控目录拷贝直接覆盖受 plugins.lock.json 管理的插件目录
        let lock = load_plugins_lock(&self.plugins_dir)?;
        if let Some((lock_key, _)) =
            find_locked_entry_for_dir(&lock, &self.plugins_dir, &target_dir)
        {
            bail!(
                "目标插件目录 `{}` 已受锁文件记录 `{lock_key}` 管理，拒绝通过 `install_plugin_from_dir` 直接覆盖；请改用 `install_plugin_spec` 执行受控升级",
                target_dir.display()
            );
        }
        if discovered.artifact_path.is_none() {
            bail!(
                "{}",
                discovered
                    .artifact_error
                    .unwrap_or_else(|| format!("插件 `{}` 缺少可执行入口或当前平台 `{HOST_TARGET}` 动态库", discovered.name))
            );
        }

        // 手工目录安装永远不授 Verified（permissive/strict 下恒为 Community，dev 下为 Dev）
        let trust = self.classify_trust_level(&discovered, true);
        let checked_manifest = Self::sanitized_manifest(&discovered);
        let origin_label = checked_manifest
            .plugin
            .origin
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(checked_manifest.plugin.publisher.as_str());
        self.policy()
            .check_source_allowed(origin_label)
            .map_err(|e| anyhow::anyhow!("安全策略拒绝安装插件 `{}`: {e}", discovered.name))?;
        self.policy()
            .check_loader_allowed(trust, checked_manifest.runtime.loader, origin_label)
            .map_err(|e| anyhow::anyhow!("安全策略拒绝安装插件 `{}`: {e}", discovered.name))?;

        // 若旧版本当前正在运行，先安全卸载再原子替换目录
        if self.is_plugin_active_in_kernel(&discovered.name) {
            self.embedded
                .unload_plugin(&discovered.name)
                .await
                .map_err(|e| anyhow::anyhow!("卸载旧版插件 `{}` 失败: {e}", discovered.name))?;
            self.extension_hub.unregister_plugin(&discovered.name);
            self.host_api_state
                .unregister_caller_by_name(&discovered.name);
        }

        if let Some(parent) = target_dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let backup_dir = if target_dir.exists() {
            let bak = self
                .plugins_dir
                .join(format!(".backup-{}", uuid::Uuid::new_v4()));
            fs::rename(&target_dir, &bak)?;
            Some(bak)
        } else {
            None
        };
        if let Err(err) = fs::rename(&staging_dir, &target_dir) {
            if let Some(bak) = backup_dir {
                let _ = fs::rename(&bak, &target_dir);
            }
            return Err(err.into());
        }
        staging_guard.disarm();
        if let Some(bak) = backup_dir {
            let _ = fs::remove_dir_all(&bak);
        }

        let mut st = self.load_state_file();
        st.disabled.remove(&discovered.name);
        st.uninstalled.remove(&discovered.name);
        st.user_managed.insert(discovered.name.clone());
        self.save_state_file(&st)?;

        self.load_plugin(&discovered.name).await
    }

    /// 彻底移除普通插件（先热卸载，再同步清理锁文件与插件目录并记录 `uninstalled` 避免自动重新同步）。
    pub async fn uninstall_plugin(&self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("插件名称不能为空");
        }
        if is_core_plugin(trimmed) || self.embedded.is_protected_plugin(trimmed) {
            bail!("受保护插件 `{trimmed}` 禁止卸载或移除");
        }

        let lock = load_plugins_lock(&self.plugins_dir)?;
        if let Some(locked_key) = find_locked_key_for_uninstall(&lock, trimmed)? {
            let entry = &lock.plugins[&locked_key];
            let entry_name = entry.name.clone();
            if is_core_plugin(&entry_name) || self.embedded.is_protected_plugin(&entry_name) {
                bail!("受保护插件 `{entry_name}` 禁止卸载或移除");
            }
            let has_other_same_name = lock
                .plugins
                .iter()
                .any(|(k, v)| k != &locked_key && v.name == entry_name);
            if !is_safe_rel_subpath(&entry.install_dir_rel) || locked_key != entry.origin {
                bail!("拒绝卸载：锁记录 `{locked_key}` 的来源或安装路径无效");
            }
            let entry_dir = self.plugins_dir.join(&entry.install_dir_rel);
            let entry_local_origin = derive_local_origin(&entry_dir);
            let existing =
                checked_uninstall_dir(&self.plugins_dir, &entry_dir, &lock, Some(&locked_key))?;
            // 确认目录归属即可。即使入口文件已变更，用户也能卸载该插件。
            let installed = existing
                .map(|_| parse_dynamic_plugin_dir(&entry_dir))
                .transpose()?;
            if let Some(item) = &installed {
                if item.name != entry_name || item.manifest.runtime.loader.as_str() != entry.loader
                {
                    bail!("拒绝卸载：锁记录 `{locked_key}` 与安装目录内的插件清单不符");
                }
            }
            let is_wasm = entry.loader == LoaderKind::Wasm.as_str();
            if is_wasm {
                wasm_plugin_data_dir(&self.runtime_dir, &entry_dir, &entry_name)?;
            }
            if self.has_live_plugin_in_kernel(&entry_name) {
                if !has_other_same_name {
                    self.embedded
                        .unload_plugin(&entry_name)
                        .await
                        .map_err(|e| anyhow::anyhow!("卸载插件 `{entry_name}` 失败: {e}"))?;
                } else {
                    // 多来源同名并存时仅在能唯一按 `名称@版本` 卸载时执行，避免误杀其他来源实例
                    let selector = format!("{entry_name}@{}", entry.version);
                    if let Err(err) = self.embedded.unload_plugin(&selector).await {
                        let msg = err.to_string();
                        if !msg.contains("匹配到多个并存版本实例") && !msg.contains("找不到") {
                            bail!("卸载插件 `{selector}` 失败: {err}");
                        }
                        eprintln!(
                            "[警告] 插件 `{locked_key}` ({selector}) 存在同名并存实例，无法按 `名称@版本` 精确卸载内存实例（{msg}）；已继续移除锁记录与磁盘目录，请重启宿主以释放驻留内存实例"
                        );
                    }
                }
            }
            let entry_version = entry.version.clone();
            let entry_trust = entry.trust_level;
            // 在 installer.remove 删除目录之前识别官方预置 Verified 插件的 ed25519 发布者命名空间，
            // 确保已 unload 的官方预置插件在 uninstall 时一并清理其 SQLite 配置与 SecretVault 密钥
            let mut official_publisher_origins: Vec<String> = Vec::new();
            if !has_other_same_name {
                if let Some(item) = &installed {
                    if is_official_publisher_manifest(&item.manifest) {
                        official_publisher_origins.push(item.manifest.plugin.publisher.clone());
                    }
                }
                if entry_trust == TrustLevel::Verified && entry_name.starts_with("zf.") {
                    official_publisher_origins.push(ZF_PUBLISHER.to_string());
                }
            }
            let installer = self.plugin_installer();
            installer
                .remove(&locked_key)
                .map_err(|e| anyhow::anyhow!("移除锁文件插件 `{locked_key}` 失败: {e}"))?;

            let mut origins_to_purge = BTreeSet::new();
            origins_to_purge.insert(locked_key.clone());
            origins_to_purge.insert(entry_local_origin.clone());
            for pub_origin in official_publisher_origins {
                origins_to_purge.insert(pub_origin);
            }
            if !has_other_same_name {
                for removed in self.host_api_state.unregister_caller_by_name(&entry_name) {
                    origins_to_purge.insert(removed.origin);
                    origins_to_purge.insert(removed.storage_origin);
                }
                self.extension_hub.unregister_plugin(&entry_name);
                let mut st = self.load_state_file();
                st.disabled.remove(&entry_name);
                st.uninstalled.insert(entry_name.clone());
                st.user_managed.remove(&entry_name);
                self.save_state_file(&st)?;
            } else {
                for removed in self
                    .host_api_state
                    .unregister_caller_matching_origin_or_storage(
                        &entry_name,
                        &entry_version,
                        &locked_key,
                        &entry_local_origin,
                    )
                {
                    origins_to_purge.insert(removed.origin);
                    origins_to_purge.insert(removed.storage_origin);
                }
                self.extension_hub.unregister_plugin(&entry_name);
                if self.has_live_plugin_in_kernel(&entry_name) {
                    if let Err(err) = self.sync_plugin_extensions(&entry_name).await {
                        eprintln!(
                            "[ZeroFlow] 同名并存插件 `{entry_name}` 重新同步扩展清单失败: {err}"
                        );
                    }
                    let remaining_dir = load_plugins_lock(&self.plugins_dir).ok().and_then(|lk| {
                        let dirs: Vec<PathBuf> = lk
                            .plugins
                            .values()
                            .filter(|e| e.name == entry_name && is_safe_rel_subpath(&e.install_dir_rel))
                            .map(|e| self.plugins_dir.join(&e.install_dir_rel))
                            .collect();
                        if dirs.len() == 1 {
                            dirs.into_iter().next()
                        } else {
                            None
                        }
                    });
                    if let Err(err) = self.sync_plugin_ui_slots(&entry_name, remaining_dir).await {
                        eprintln!(
                            "[ZeroFlow] 同名并存插件 `{entry_name}` 重新同步 UI 插槽失败: {err}"
                        );
                    }
                }
            }
            if is_wasm {
                delete_wasm_plugin_data(&self.runtime_dir, &entry_dir, &entry_name)?;
            }
            if let Some(cfg_store) = self.plugin_config_store() {
                for origin in origins_to_purge {
                    cfg_store.delete_plugin_data(&origin, &entry_name)?;
                }
            }
            if let Ok(mut guard) = self.dynamic_errors.lock() {
                if !has_other_same_name {
                    guard.remove(&entry_name);
                }
                guard.remove(trimmed);
            }
            return Ok(());
        }

        let direct_dir = safe_plugin_target_dir(&self.plugins_dir, trimmed)?;
        let direct_origin = derive_local_origin(&direct_dir);
        // 清单名不一定等于目录名。先确定全部真实安装目录，再预检每个 WASI 路径，
        // 以免某个目录含软链时，前面的插件或调用方已被移除。
        let mut installed = discover_dynamic_plugins(&self.plugins_dir)?;
        installed.retain(|item| item.name == trimmed);
        let direct = checked_uninstall_dir(&self.plugins_dir, &direct_dir, &lock, None)?;
        let mut direct_owned = false;
        for item in &installed {
            let actual = checked_uninstall_dir(&self.plugins_dir, &item.dir, &lock, None)?
                .context("插件目录在卸载检查期间消失")?;
            direct_owned |= direct.as_ref() == Some(&actual);
        }
        if direct.is_some() && !direct_owned {
            bail!(
                "拒绝卸载：无法确认目录 `{}` 属于插件 `{trimmed}`",
                direct_dir.display()
            );
        }
        let mut wasm_dirs: Vec<&Path> = installed
            .iter()
            .filter(|item| item.manifest.runtime.loader == LoaderKind::Wasm)
            .map(|item| item.dir.as_path())
            .collect();
        // 没有安装目录时只清理孤立的 WASI 数据，绝不按名称递归删除猜测的目录。
        if installed.is_empty() {
            wasm_dirs.push(&direct_dir);
        }
        for dir in &wasm_dirs {
            wasm_plugin_data_dir(&self.runtime_dir, dir, trimmed)?;
        }
        if self.has_live_plugin_in_kernel(trimmed) {
            self.embedded
                .unload_plugin(trimmed)
                .await
                .map_err(|e| anyhow::anyhow!("卸载插件 `{trimmed}` 失败: {e}"))?;
        }
        let mut origins_to_purge = BTreeSet::new();
        for removed in self.host_api_state.unregister_caller_by_name(trimmed) {
            origins_to_purge.insert(removed.origin);
            origins_to_purge.insert(removed.storage_origin);
        }
        self.extension_hub.unregister_plugin(trimmed);

        for item in &installed {
            origins_to_purge.insert(derive_local_origin(&item.dir));
            if is_official_publisher_manifest(&item.manifest) {
                origins_to_purge.insert(item.manifest.plugin.publisher.clone());
            }
            if item.dir.exists() {
                fs::remove_dir_all(&item.dir)?;
            }
        }
        origins_to_purge.insert(direct_origin);
        for dir in wasm_dirs {
            delete_wasm_plugin_data(&self.runtime_dir, dir, trimmed)?;
        }
        if let Some(cfg_store) = self.plugin_config_store() {
            for origin in origins_to_purge {
                cfg_store.delete_plugin_data(&origin, trimmed)?;
            }
        }

        let mut st = self.load_state_file();
        st.disabled.remove(trimmed);
        st.uninstalled.insert(trimmed.to_string());
        st.user_managed.remove(trimmed);
        self.save_state_file(&st)?;
        if let Ok(mut guard) = self.dynamic_errors.lock() {
            guard.remove(trimmed);
        }
        Ok(())
    }

    pub(crate) fn is_plugin_active_in_kernel(&self, name: &str) -> bool {
        self.embedded
            .kernel()
            .status()
            .into_iter()
            .any(|s| s.name == name && format!("{:?}", s.state) == "Active")
    }

    /// 判断内核中是否存在尚未卸载的插件实例（含 `Active`、`Failed` 等非 `Unloaded` 状态）。
    pub(crate) fn has_live_plugin_in_kernel(&self, name: &str) -> bool {
        self.embedded
            .kernel()
            .status()
            .into_iter()
            .any(|s| s.name == name && format!("{:?}", s.state) != "Unloaded")
    }

    /// 判断插件是否为随安装包自动预置同步且未经用户手工安装覆盖的官方内置插件。
    /// 组合包导出时跳过此类插件，避免把本机绝对路径 `dir:/...` 写入可分享配方。
    pub(crate) fn is_bundled_preinstalled_plugin(&self, name: &str) -> bool {
        if !self.bundled_official_hashes.contains_key(name) {
            return false;
        }
        let st = self.load_state_file();
        if st.user_managed.contains(name) {
            return false;
        }
        let Ok(lock) = load_plugins_lock(&self.plugins_dir) else {
            return false;
        };
        !lock.plugins.values().any(|entry| entry.name == name)
    }

    /// 定向核验单个插件是否处于健康运行态（避免在批处理循环中调用全量 `list_plugins()` 重复扫描与哈希其他插件）。
    pub(crate) fn is_plugin_healthy_active(&self, name: &str) -> bool {
        let Some(status) = self
            .embedded
            .kernel()
            .status()
            .into_iter()
            .find(|s| s.name == name && format!("{:?}", s.state) == "Active")
        else {
            return false;
        };
        if status.reason.is_some() {
            return false;
        }
        if self
            .dynamic_errors
            .lock()
            .map(|g| g.contains_key(name))
            .unwrap_or(true)
        {
            return false;
        }
        if is_core_plugin(name) || self.extra_plugin_names.contains(name) {
            return true;
        }
        let Ok(lock) = load_plugins_lock(&self.plugins_dir) else {
            return false;
        };
        if let Some((lock_key, lock_entry)) = lock.plugins.iter().find(|(_, e)| e.name == name) {
            if !is_safe_rel_subpath(&lock_entry.install_dir_rel) {
                return false;
            }
            let dir = self.plugins_dir.join(&lock_entry.install_dir_rel);
            let Ok(discovered) = parse_dynamic_plugin_dir(&dir) else {
                return false;
            };
            return validate_and_clamp_locked_entry(
                lock_key,
                lock_entry,
                &discovered,
                self.policy(),
                &self.bundled_official_hashes,
            )
            .is_ok();
        }
        true
    }

    pub fn hook_client(&self) -> Result<InterceptorClient> {
        InterceptorClient::lookup(&self.ctx, None)
            .map_err(|e| anyhow::anyhow!("查找 zf.hook.builtin 失败: {e}"))
    }

    pub fn vcs_client(&self) -> Result<VcsClient> {
        VcsClient::lookup(&self.ctx, None)
            .map_err(|e| anyhow::anyhow!("查找 zf.vcs.git 失败: {e}"))
    }

    pub fn runtime_adapter(&self, runtime_id: &str) -> Result<AdapterClient> {
        let selector = format!("runtime={runtime_id}");
        AdapterClient::lookup(&self.ctx, Some(&selector))
            .map_err(|e| anyhow::anyhow!("{}", crate::runtime_v3_validation::decorate_runtime_adapter_lookup_err(runtime_id, &self.list_plugins(), e)))
    }

    /// 列出当前内核中所有处于 Active 状态的运行时插件 ID 与展示属性。
    pub fn list_loaded_runtime_adapters(&self) -> Vec<(String, String)> {
        self.list_plugins()
            .into_iter()
            .filter(|p| p.category == "runtime_adapter" && p.loaded && p.state == "Active")
            .filter_map(|p| {
                let rt_id = p.attributes.get("runtime")?.trim().to_string();
                if rt_id.is_empty() {
                    return None;
                }
                let display = p
                    .attributes
                    .get("display_name")
                    .cloned()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| rt_id.clone());
                Some((rt_id, display))
            })
            .collect()
    }

    pub async fn probe_runtime_with_config(&self, runtime_id: &str, binary_path: Option<String>, env: Vec<EnvPair>) -> Result<RuntimeInfo> {
        let info = self.runtime_adapter(runtime_id)?.probe_with_config(binary_path, env, InvokeOpts::default()).await.map_err(|e| anyhow::anyhow!("探测 Runtime `{runtime_id}` 失败: {e}"))?;
        crate::runtime_v3_validation::validate_runtime_info_message(runtime_id, &info).map_err(anyhow::Error::msg)?;
        Ok(info)
    }

    pub async fn probe_runtime_commands(
        &self,
        runtime_id: &str,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        let client = self.runtime_adapter(runtime_id)?;
        client
            .probe_commands(cwd, binary_path, env, InvokeOpts::default())
            .await
            .map_err(|e| anyhow::anyhow!("探测 Runtime `{runtime_id}` 命令列表失败: {e}"))
    }

    pub async fn probe_all_runtimes(&self) -> Result<Vec<RuntimeInfo>> {
        let svcs = self
            .ctx
            .lookup_all(adapter::REQUIREMENT, "")
            .map_err(|e| anyhow::anyhow!("查询全部 Runtime 失败: {e}"))?;
        let mut out = Vec::with_capacity(svcs.len());
        for svc in svcs {
            let client = AdapterClient::with_service(&self.ctx, svc);
            if let Ok(info) = client.probe(InvokeOpts::default()).await {
                match crate::runtime_v3_validation::validate_runtime_info_message(&info.id, &info) {
                    Ok(()) => out.push(info),
                    Err(msg) => self.ctx.log(LogLevel::Warn, &msg),
                }
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// 汇总内核中全部已加载插件（含核心必须插件）与磁盘插件目录中已安装但未加载的普通插件。
    /// 元数据全部直接来自插件清单（`zpf.toml` / `package.json` / `Cargo.toml`）与 ZPF 注册表，零硬编码分类表。
    pub fn list_plugins(&self) -> Vec<PluginDescriptor> {
        let entries = self.embedded.kernel().registry().list();
        let statuses = self.embedded.kernel().status();
        let lock_res = load_plugins_lock(&self.plugins_dir);
        let lock_error = lock_res
            .as_ref()
            .err()
            .map(|e| format!("锁文件校验失败: {e}"));
        let lock_ref = lock_res.as_ref().ok();
        let mut discovered_map: BTreeMap<String, DiscoveredDynamicPlugin> = BTreeMap::new();
        for d in discover_dynamic_plugins(&self.plugins_dir).unwrap_or_default() {
            let is_locked = lock_ref
                .and_then(|l| find_locked_entry_for_dir(l, &self.plugins_dir, &d.dir))
                .is_some();
            if is_locked || !discovered_map.contains_key(&d.name) {
                discovered_map.insert(d.name.clone(), d);
            }
        }
        let dyn_errors = self
            .dynamic_errors
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut out: Vec<PluginDescriptor> = Vec::new();
        let mut seen_names: BTreeSet<String> = BTreeSet::new();

        for st in statuses {
            // 隐藏宿主驱动与内置多语言加载器，但保留 3 个核心必须插件与 extra_plugins
            if self.embedded.is_protected_plugin(&st.name)
                && !is_core_plugin(&st.name)
                && !self.extra_plugin_names.contains(&st.name)
            {
                continue;
            }
            let state_str = format!("{:?}", st.state);
            // 已卸载的节点交由磁盘目录视图统一呈现为 Unloaded，避免与磁盘记录重复
            if state_str == "Unloaded" {
                continue;
            }
            seen_names.insert(st.name.clone());

            let matching: Vec<_> = entries
                .iter()
                .filter(|e| e.plugin.name == st.name)
                .collect();
            let disc = discovered_map.get(&st.name);
            let static_info = self.static_meta.get(&st.name);

            let version = matching
                .first()
                .map(|e| e.plugin.version.to_string())
                .or_else(|| disc.map(|d| d.version.clone()))
                .or_else(|| static_info.map(|(v, _, _)| v.clone()))
                .unwrap_or_else(|| "0.1.0".into());

            let mut interfaces = Vec::new();
            let mut attributes = BTreeMap::new();
            if let Some((_, _, sa)) = static_info {
                attributes.extend(sa.clone());
            }
            if let Some(d) = disc {
                attributes.extend(d.attributes.clone());
                for iface in &d.interfaces {
                    if !interfaces.contains(iface) {
                        interfaces.push(iface.clone());
                    }
                }
            }
            for e in &matching {
                let iface = e.interface.to_string();
                if !interfaces.contains(&iface) {
                    interfaces.push(iface);
                }
                for (k, v) in &e.attrs {
                    if !k.starts_with("zpf.") {
                        attributes.insert(k.clone(), v.clone());
                    }
                }
            }

            let category = infer_category_from_interfaces(&interfaces).to_string();
            let description = disc
                .map(|d| d.description.clone())
                .or_else(|| static_info.map(|(_, desc, _)| desc.clone()))
                .unwrap_or_else(|| format!("ZeroPluginFW 插件 `{}`", st.name));

            let core = is_core_plugin(&st.name);
            let is_static_extra = self.extra_plugin_names.contains(&st.name);
            let is_loaded = state_str == "Active";
            let (origin, loader, trust_level, spec, active_lock_err) = if let Some(d) = disc {
                if let Some((lock_key, lock_entry)) =
                    lock_ref.and_then(|l| find_locked_entry_for_dir(l, &self.plugins_dir, &d.dir))
                {
                    match validate_and_clamp_locked_entry(
                        lock_key,
                        lock_entry,
                        d,
                        self.policy(),
                        &self.bundled_official_hashes,
                    ) {
                        Ok(clamped) => (
                            Some(clamped.origin),
                            Some(lock_entry.loader.clone()),
                            Some(Self::trust_level_str(clamped.trust_level).to_string()),
                            Some(lock_entry.spec.clone()),
                            None,
                        ),
                        Err(err) => (
                            Some(derive_local_origin(&d.dir)),
                            Some(d.manifest.runtime.loader.as_str().to_string()),
                            None,
                            Some(lock_entry.spec.clone()),
                            Some(format!("锁记录校验失败: {err}")),
                        ),
                    }
                } else {
                    let trust = self.classify_trust_level(d, false);
                    let sanitized = Self::sanitized_manifest(d);
                    (
                        sanitized.plugin.origin,
                        Some(d.manifest.runtime.loader.as_str().to_string()),
                        Some(Self::trust_level_str(trust).to_string()),
                        Some(format!("dir:{}", d.dir.display())),
                        None,
                    )
                }
            } else if core || is_static_extra {
                (
                    Some("builtin".into()),
                    Some("native".into()),
                    Some("core".into()),
                    None,
                    None,
                )
            } else {
                (None, None, None, None, None)
            };
            let err_msg = st
                .reason
                .or_else(|| dyn_errors.get(&st.name).cloned())
                .or(active_lock_err)
                .or_else(|| (!core && !is_static_extra).then(|| lock_error.clone()).flatten());
            out.push(PluginDescriptor {
                name: st.name.clone(),
                version,
                state: state_str,
                tier: if core { "core".into() } else { "normal".into() },
                removable: !core,
                loaded: is_loaded,
                source_dir: disc.map(|d| d.dir.display().to_string()),
                error: err_msg,
                category,
                description,
                interfaces,
                attributes,
                origin,
                loader,
                trust_level,
                spec,
            });
        }

        // 补充磁盘中已安装但当前未加载（Unloaded 或加载失败）的普通插件
        for (name, disc) in discovered_map {
            if seen_names.contains(&name) {
                continue;
            }
            let locked_match =
                lock_ref.and_then(|l| find_locked_entry_for_dir(l, &self.plugins_dir, &disc.dir));
            let lock_drift_err = locked_match.and_then(|(key, _)| {
                lock_ref
                    .and_then(|l| l.verify_plugin_dir(key, &self.plugins_dir).err())
                    .map(|e| format!("锁文件完整性校验失败: {e}"))
            });
            let (origin, loader, trust_level, spec, clamp_err) =
                if let Some((lock_key, lock_entry)) = locked_match {
                    match validate_and_clamp_locked_entry(
                        lock_key,
                        lock_entry,
                        &disc,
                        self.policy(),
                        &self.bundled_official_hashes,
                    ) {
                        Ok(clamped) => (
                            Some(clamped.origin),
                            Some(lock_entry.loader.clone()),
                            Some(Self::trust_level_str(clamped.trust_level).to_string()),
                            Some(lock_entry.spec.clone()),
                            clamped.downgraded_reason,
                        ),
                        Err(err) => (
                            Some(derive_local_origin(&disc.dir)),
                            Some(disc.manifest.runtime.loader.as_str().to_string()),
                            None,
                            Some(lock_entry.spec.clone()),
                            Some(format!("锁记录校验失败: {err}")),
                        ),
                    }
                } else {
                    let trust = self.classify_trust_level(&disc, false);
                    let sanitized = Self::sanitized_manifest(&disc);
                    (
                        sanitized.plugin.origin,
                        Some(disc.manifest.runtime.loader.as_str().to_string()),
                        Some(Self::trust_level_str(trust).to_string()),
                        Some(format!("dir:{}", disc.dir.display())),
                        None,
                    )
                };
            let err_msg = dyn_errors
                .get(&name)
                .cloned()
                .or(lock_drift_err)
                .or(clamp_err)
                .or_else(|| lock_error.clone())
                .or_else(|| disc.artifact_error.clone());
            let state_label = if err_msg.is_some() {
                "Failed".to_string()
            } else {
                "Unloaded".to_string()
            };
            out.push(PluginDescriptor {
                name,
                version: disc.version,
                state: state_label,
                tier: "normal".into(),
                removable: true,
                loaded: false,
                source_dir: Some(disc.dir.display().to_string()),
                error: err_msg,
                category: disc.category,
                description: disc.description,
                interfaces: disc.interfaces,
                attributes: disc.attributes,
                origin,
                loader,
                trust_level,
                spec,
            });
        }

        out.sort_by(|a, b| {
            let tier_ord = |t: &str| if t == "core" { 0 } else { 1 };
            tier_ord(&a.tier)
                .cmp(&tier_ord(&b.tier))
                .then_with(|| a.category.cmp(&b.category))
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }

    pub fn market_clients(&self) -> Result<Vec<RegistrySourceClient>> {
        let svcs = self
            .ctx
            .lookup_all(registry_source::REQUIREMENT, "")
            .map_err(|e| anyhow::anyhow!("查询市场插件失败: {e}"))?;
        Ok(svcs
            .into_iter()
            .map(|svc| RegistrySourceClient::with_service(&self.ctx, svc))
            .collect())
    }

    pub fn checker_clients(&self) -> Result<Vec<CheckerClient>> {
        let svcs = self
            .ctx
            .lookup_all(checker::REQUIREMENT, "")
            .map_err(|e| anyhow::anyhow!("查询检查器插件失败: {e}"))?;
        Ok(svcs
            .into_iter()
            .map(|svc| CheckerClient::with_service(&self.ctx, svc))
            .collect())
    }

    /// 按插件名或 `checker=<id>` 选择器查询匹配的 Checker 插件客户端（空或 `*` 返回全部）。
    pub fn checker_clients_matching(&self, plugin_selector: &str) -> Result<Vec<(String, CheckerClient)>> {
        let sel = plugin_selector.trim();
        let entries: Vec<_> = self
            .embedded
            .kernel()
            .registry()
            .list()
            .into_iter()
            .filter(|e| e.interface.to_string().starts_with("zeroflow.checker/"))
            .collect();

        if sel.is_empty() || sel == "*" {
            let svcs = self
                .ctx
                .lookup_all(checker::REQUIREMENT, "")
                .map_err(|e| anyhow::anyhow!("查询检查器插件失败: {e}"))?;
            let names: Vec<String> = entries.iter().map(|e| e.plugin.name.clone()).collect();
            return Ok(svcs
                .into_iter()
                .enumerate()
                .map(|(idx, svc)| {
                    let name = names.get(idx).cloned().unwrap_or_else(|| "checker".into());
                    (name, CheckerClient::with_service(&self.ctx, svc))
                })
                .collect());
        }

        // 先按精确插件名 `zpf.provider=<sel>` 查找
        let by_provider = self
            .ctx
            .lookup_all(checker::REQUIREMENT, &format!("zpf.provider={sel}"))
            .map_err(|e| anyhow::anyhow!("查询检查器插件 `{sel}` 失败: {e}"))?;
        if !by_provider.is_empty() {
            return Ok(by_provider
                .into_iter()
                .map(|svc| (sel.to_string(), CheckerClient::with_service(&self.ctx, svc)))
                .collect());
        }

        // 再按 `checker=<sel>` 属性查找
        let by_attr = self
            .ctx
            .lookup_all(checker::REQUIREMENT, &format!("checker={sel}"))
            .map_err(|e| anyhow::anyhow!("查询检查器插件 `{sel}` 失败: {e}"))?;
        if !by_attr.is_empty() {
            let matched_names: Vec<String> = entries
                .iter()
                .filter(|e| e.attrs.get("checker").map(String::as_str) == Some(sel))
                .map(|e| e.plugin.name.clone())
                .collect();
            return Ok(by_attr
                .into_iter()
                .enumerate()
                .map(|(idx, svc)| {
                    let name = matched_names
                        .get(idx)
                        .cloned()
                        .unwrap_or_else(|| sel.to_string());
                    (name, CheckerClient::with_service(&self.ctx, svc))
                })
                .collect());
        }

        Ok(Vec::new())
    }

    pub fn notifier_clients(&self) -> Result<Vec<NotifierClient>> {
        let svcs = self
            .ctx
            .lookup_all(notifier::REQUIREMENT, "")
            .map_err(|e| anyhow::anyhow!("查询通知插件失败: {e}"))?;
        Ok(svcs
            .into_iter()
            .map(|svc| NotifierClient::with_service(&self.ctx, svc))
            .collect())
    }

    /// 按通道标识（如 `feishu`）查询已加载的 `zeroflow:channel@1.0.0` 适配器。
    pub fn channel_adapter(&self, channel_kind: &str) -> Result<ChannelAdapterClient> {
        let selector = format!("channel={channel_kind}");
        ChannelAdapterClient::lookup(&self.ctx, Some(&selector)).map_err(|e| {
            anyhow::anyhow!(
                "查找通道插件 `{channel_kind}` 失败（请确认对应通道插件已加载）: {e}"
            )
        })
    }

    /// 列出全部已加载的 `zeroflow:channel@1.0.0` 插件及其 `channel` 属性标识。
    pub fn list_loaded_channel_adapters(&self) -> Vec<(String, String)> {
        self.list_plugins()
            .into_iter()
            .filter(|p| p.category == "channel" && p.loaded && p.state == "Active")
            .filter_map(|p| {
                let kind = p.attributes.get("channel")?.trim().to_string();
                if kind.is_empty() {
                    return None;
                }
                let display = p
                    .attributes
                    .get("display_name")
                    .cloned()
                    .unwrap_or_else(|| kind.clone());
                Some((kind, display))
            })
            .collect()
    }

    pub fn shutdown_coordinator(&self) -> Arc<crate::ShutdownCoordinator> { Arc::clone(&self.shutdown_coordinator) }
    pub async fn shutdown(self) { self.shutdown_coordinator.drain_before_kernel_shutdown().await; let _ = self.embedded.shutdown().await; }
}

fn ui_asset_content_type(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("woff2") => "font/woff2",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// 校验单个 CSP `connect-src` 网络主机规则（彻底拦截空白、分号、引号、控制字符、危险协议与全通配 `*`）。
pub fn sanitize_single_csp_net_host(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 253 {
        return None;
    }
    if raw.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(c, ';' | '\'' | '"' | ',' | '<' | '>' | '\\' | '#' | '?' | '@')
    }) {
        return None;
    }

    let (scheme_prefix, host_port) = if let Some((scheme, rest)) = raw.split_once("://") {
        let lower_scheme = scheme.to_ascii_lowercase();
        if !matches!(lower_scheme.as_str(), "https" | "http" | "wss" | "ws") {
            return None;
        }
        (Some(lower_scheme), rest)
    } else {
        (None, raw)
    };

    if host_port.is_empty() || host_port.contains('/') {
        return None;
    }

    // 拆分可选端口（支持 [ipv6]:port 与 host:port）
    let (host, port_opt) = if let Some(after_bracket) = host_port.strip_prefix('[') {
        let (ipv6, tail) = after_bracket.split_once(']')?;
        let ipv6 = ipv6.parse::<std::net::Ipv6Addr>().ok()?;
        let port = if tail.is_empty() {
            None
        } else {
            let p = tail.strip_prefix(':')?;
            Some(p)
        };
        (format!("[{ipv6}]"), port)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        if h.contains(':') {
            return None;
        }
        (h.to_string(), Some(p))
    } else {
        (host_port.to_string(), None)
    };

    if let Some(port_str) = port_opt {
        if port_str.is_empty()
            || port_str.len() > 5
            || !port_str.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let parsed_port: u16 = port_str.parse().ok()?;
        if parsed_port == 0 {
            return None;
        }
    }

    // 校验非 IPv6 主机名或子域通配规则（拒绝全通配 `*`）
    if !host.starts_with('[') {
        if host.is_empty() || host == "*" {
            return None;
        }
        let domain_part = host.strip_prefix("*.").unwrap_or(&host);
        if (host.starts_with("*.") && !domain_part.contains('.')) || domain_part.contains('*') {
            return None;
        }
        for label in domain_part.split('.') {
            if label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return None;
            }
        }
    }

    let host = host.to_ascii_lowercase();
    let cleaned = match (scheme_prefix, port_opt) {
        (Some(scheme), Some(port)) => format!("{scheme}://{host}:{port}"),
        (Some(scheme), None) => format!("{scheme}://{host}"),
        (None, Some(port)) => format!("{host}:{port}"),
        (None, None) => host,
    };
    Some(cleaned)
}

/// 从已授予的 `permissions.net` 数组提取并清洗安全 CSP 主机白名单（去重保序）。
fn sanitize_csp_net_hosts(arr: &[toml::Value]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in arr {
        if let Some(raw) = item.as_str() {
            if let Some(cleaned) = sanitize_single_csp_net_host(raw) {
                if seen.insert(cleaned.clone()) {
                    out.push(cleaned);
                }
            }
        }
    }
    out
}

fn load_state_file_from(path: &Path) -> DynamicPluginStateFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DynamicPluginStateFile>(&raw).ok())
        .unwrap_or_default()
}

/// 原子写入状态文件：同目录创建唯一临时文件写入后 `rename` 覆盖，防止并发/断电损坏。
fn save_state_file_atomic(path: &Path, st: &DynamicPluginStateFile) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp_path = parent.join(format!(
        ".{}.tmp.{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("plugins-state.json"),
        uuid::Uuid::new_v4()
    ));
    let raw = serde_json::to_string_pretty(st)?;
    fs::write(&tmp_path, raw)?;
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    Ok(())
}

/// 判断文件名是否为原地替换过程中遗留的临时旧文件（`<name>.old.<pid>`）。
fn is_stale_old_artifact_name(file_name: &str) -> bool {
    if let Some((_, suffix)) = file_name.rsplit_once(".old.") {
        !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
    } else {
        false
    }
}

/// 递归清理插件目录中不再被占用的历史 `*.old.<pid>` 临时文件。
fn cleanup_stale_old_files(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ty) = entry.file_type() else {
            continue;
        };
        if ty.is_dir() {
            cleanup_stale_old_files(&path);
        } else if ty.is_file() {
            let name = entry.file_name();
            if is_stale_old_artifact_name(&name.to_string_lossy()) {
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn collect_plugin_files_sorted(root: &Path, dir: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        if ty.is_dir() {
            collect_plugin_files_sorted(root, &path, out)?;
        } else if ty.is_file() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == ".bundled-fingerprint" || is_stale_old_artifact_name(&name_str) {
                continue;
            }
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

/// 计算插件目录的内容 BLAKE3 指纹（忽略 `.bundled-fingerprint` 与 `*.old.<pid>` 临时文件）。
pub fn compute_plugin_dir_fingerprint(dir: &Path) -> Result<String> {
    let mut files = Vec::new();
    collect_plugin_files_sorted(dir, dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = blake3::Hasher::new();
    for (rel, path) in files {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        let bytes = fs::read(&path)?;
        hasher.update(&bytes);
        hasher.update(b"\0");
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// 逐文件原地替换（Windows 下其他进程仍占用旧 `.dll` 句柄时先重命名为 `*.old.<pid>` 再写入新文件）。
fn copy_dir_replace_in_place(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    let pid = std::process::id();
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_replace_in_place(&src_path, &dst_path)?;
        } else if ty.is_file() {
            if dst_path.exists() {
                if fs::copy(&src_path, &dst_path).is_ok() {
                    continue;
                }
                // 目标文件可能正被其他进程加载占用，尝试同目录重命名释放路径后写入新文件
                let file_name = entry.file_name();
                let mut backup = dst.join(format!("{}.old.{pid}", file_name.to_string_lossy()));
                let mut seq = 1u32;
                while backup.exists() {
                    backup = dst.join(format!("{}.old.{pid}{seq}", file_name.to_string_lossy()));
                    seq += 1;
                }
                fs::rename(&dst_path, &backup)?;
            }
            fs::copy(&src_path, &dst_path)?;
        }
    }
    Ok(())
}

/// 安全替换已安装的预置插件目录：优先整目录清理后拷贝，失败时回退为逐文件原地替换。
fn replace_plugin_dir(src: &Path, dst: &Path) -> Result<()> {
    if !dst.exists() {
        return copy_dir_recursive(src, dst);
    }
    if fs::remove_dir_all(dst).is_ok() {
        copy_dir_recursive(src, dst)
    } else {
        copy_dir_replace_in_place(src, dst)
    }
}

/// 将预置目录中存在且尚未被用户移除或手工接管的普通动态插件按内容指纹增量同步到用户插件目录。
pub fn sync_bundled_dynamic_plugins(bundled_dir: &Path, plugins_dir: &Path) -> Result<usize> {
    let Ok(bundled_meta) = fs::symlink_metadata(bundled_dir) else {
        return Ok(0);
    };
    if bundled_meta.file_type().is_symlink() || !bundled_meta.is_dir() {
        return Ok(0);
    }
    fs::create_dir_all(plugins_dir)?;
    let state = load_state_file_from(&plugins_dir.join("plugins-state.json"));
    let mut synced = 0usize;
    for item in discover_dynamic_plugins(bundled_dir)? {
        if is_core_plugin(&item.name)
            || state.uninstalled.contains(&item.name)
            || state.user_managed.contains(&item.name)
        {
            continue;
        }
        // 预置包缺少当前平台动态库或入口文件时跳过，避免覆盖用户目录中已有正常插件
        if item.artifact_path.is_none() {
            continue;
        }
        let Ok(target) = safe_plugin_target_dir(plugins_dir, &item.name) else {
            continue;
        };
        if target.is_dir() {
            cleanup_stale_old_files(&target);
        }
        let src_fp = compute_plugin_dir_fingerprint(&item.dir)?;
        let needs_sync = if !target.is_dir() {
            true
        } else if parse_dynamic_plugin_dir(&target)
            .map(|cur| cur.artifact_path.is_none())
            .unwrap_or(true)
        {
            true
        } else {
            let dst_fp = compute_plugin_dir_fingerprint(&target)?;
            src_fp != dst_fp
        };
        if needs_sync {
            match replace_plugin_dir(&item.dir, &target) {
                Ok(()) => synced += 1,
                Err(err) => {
                    eprintln!(
                        "[ZeroFlow] 同步预置动态插件 `{}` 至 `{}` 失败: {err}",
                        item.name,
                        target.display()
                    );
                }
            }
        }
    }
    Ok(synced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_config::{plugin_namespace, secret_vault_prefix};
    use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, SessionKind, ToolInvocation};
    use zf_contracts::zeroflow_notifier::notifier::NotifyKind;

    #[test]
    fn bundled_plugins_dir_follows_installer_resource_layouts() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // 模拟真实安装布局：可执行文件所在目录必须真实存在（Linux 需经 `../lib` 回溯到同级目录）
        let touch_exe = |rel: &str| {
            let exe = root.join(rel);
            fs::create_dir_all(exe.parent().unwrap()).unwrap();
            fs::write(&exe, b"").unwrap();
            exe
        };
        // 探测结果允许保留 `..` 分量，统一经 canonicalize 比较真实目录
        let assert_detected = |exe: &Path, expected: Option<&Path>| {
            let detected = detect_bundled_plugins_dir_from_exe(exe)
                .as_deref()
                .and_then(|p| fs::canonicalize(p).ok());
            let expected = expected.and_then(|p| fs::canonicalize(p).ok());
            assert_eq!(detected, expected, "exe: {}", exe.display());
        };

        // Windows：Tauri 资源与可执行文件同级，`resources/` 前缀形式同样可识别
        let win_exe = touch_exe("win/ZeroFlow.exe");
        let win_plugins = root.join("win").join("resources").join("zf-plugins");
        fs::create_dir_all(&win_plugins).unwrap();
        assert_detected(&win_exe, Some(&win_plugins));

        // macOS：.app 包内 Contents/Resources/zf-plugins，可执行文件位于 Contents/MacOS
        let mac_exe = touch_exe("ZeroFlow.app/Contents/MacOS/ZeroFlow");
        let mac_plugins = root.join("ZeroFlow.app/Contents/Resources/zf-plugins");
        fs::create_dir_all(&mac_plugins).unwrap();
        assert_detected(&mac_exe, Some(&mac_plugins));

        // Linux deb/rpm/AppImage：usr/lib/<产品名>/zf-plugins，可执行文件位于 usr/bin
        let linux_exe = touch_exe("linux/usr/bin/zeroflow-desktop");
        let linux_plugins = root.join("linux").join("usr/lib/ZeroFlow/zf-plugins");
        fs::create_dir_all(&linux_plugins).unwrap();
        assert_detected(&linux_exe, Some(&linux_plugins));

        // 既无同级目录也无 lib 目录时不应误报
        let bare_exe = touch_exe("bare/zeroflow-desktop");
        assert_detected(&bare_exe, None);
    }

    #[test]
    fn wasm_permissions_isolate_data_by_runtime_origin_and_name() {
        let tmp = tempfile::tempdir().unwrap();
        let path = |runtime: &Path, install_dir: &Path, name: &str| {
            let perms = loader_permissions(LoaderKind::Wasm, runtime, install_dir, name).unwrap();
            let table: toml::Table = toml::from_str(std::str::from_utf8(&perms).unwrap()).unwrap();
            assert_eq!(table.len(), 2);
            assert_eq!(table["fs.read"], table["fs.write"]);
            let writes = table["fs.write"].as_array().unwrap();
            assert_eq!(writes.len(), 1);
            let dir = PathBuf::from(writes[0].as_str().unwrap());
            assert!(dir.is_absolute());
            assert_eq!(
                dir.parent().unwrap(),
                runtime.canonicalize().unwrap().join("wasm/plugins")
            );
            dir
        };
        let root = tmp.path();
        let install = root.join("a");
        let first = path(root, &install, "@demo/index");
        assert_eq!(first, path(root, &install, "@demo/index"));
        assert_ne!(first, path(root, &root.join("b"), "@demo/index"));
        assert_ne!(first, path(root, &install, "@other/index"));
        let other = tempfile::tempdir().unwrap();
        assert_ne!(first, path(other.path(), &install, "@demo/index"));
        assert!(
            loader_permissions(LoaderKind::Js, root, &install, "@demo/index")
                .unwrap()
                .is_empty()
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(other.path(), root.join("wasm")).unwrap();
            assert!(loader_permissions(LoaderKind::Wasm, root, &install, "@demo/index").is_err());
        }
    }

    fn write_test_wasm(dir: &Path, name: &str) {
        fs::create_dir_all(dir).unwrap();
        fs::write(
            dir.join("zpf.toml"),
            format!(
                r#"schema = 1
[plugin]
name = "{name}"
version = "0.1.0"
publisher = "{ZF_PUBLISHER}"
[runtime]
loader = "wasm"
entry = "index.wasm"
"#
            ),
        )
        .unwrap();
        fs::write(dir.join("index.wasm"), b"\0asm\x01\0\0\0").unwrap();
    }

    #[tokio::test]
    async fn wasm_verified_install_keeps_data_after_trust_clamp_until_uninstall() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let plugins = root.join("plugins");
        let name = "demo.wasm";
        let dir = plugins.join("special");
        write_test_wasm(&dir, name);
        let discovered = parse_dynamic_plugin_dir(&dir).unwrap();
        let opts = HostBootOptions {
            plugins_dir: Some(plugins.clone()),
            autoload_dynamic_plugins: false,
            ..Default::default()
        };
        let host = ZeroFlowZpfHost::boot_with_options(root, root, opts.clone(), &[])
            .await
            .unwrap();
        // 模拟安装器验签成功后的实时记录，重启时必须重新钳制磁盘上的信任声明。
        let entry = zpf_installer::LockedPluginEntry {
            origin: ZF_PUBLISHER.into(),
            name: name.into(),
            version: discovered.version.clone(),
            spec: "zpk:demo.zpk".into(),
            resolved: "demo.zpk".into(),
            integrity: None,
            content_hash: zpf_installer::staging::compute_dir_blake3(&dir).unwrap(),
            loader: "wasm".into(),
            trust_level: TrustLevel::Verified,
            install_dir_rel: "special".into(),
            granted_permissions: toml::Table::new(),
        };
        let install_origin = compute_plugin_storage_origin(
            entry.trust_level,
            &entry.origin,
            &discovered.manifest,
            &dir,
        );
        assert_eq!(install_origin, ZF_PUBLISHER);
        zpf_installer::PluginsLockFile {
            lock_version: zpf_installer::LOCK_VERSION,
            plugins: BTreeMap::from([(entry.origin.clone(), entry)]),
        }
        .save(&plugins.join("plugins.lock.json"))
        .unwrap();
        let wasi = |plugin: &DiscoveredDynamicPlugin| {
            let perms = loader_permissions(
                plugin.manifest.runtime.loader,
                root,
                &plugin.dir,
                &plugin.name,
            )
            .unwrap();
            let table: toml::Table = toml::from_str(std::str::from_utf8(&perms).unwrap()).unwrap();
            PathBuf::from(table["fs.write"][0].as_str().unwrap())
        };
        let data = wasi(&discovered);
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("state"), b"persist").unwrap();
        host.unload_plugin(name).await.unwrap();
        host.shutdown().await;

        let host = ZeroFlowZpfHost::boot_with_options(root, root, opts, &[])
            .await
            .unwrap();
        let lock = load_plugins_lock(&plugins).unwrap();
        let clamped = validate_and_clamp_locked_entry(
            ZF_PUBLISHER,
            &lock.plugins[ZF_PUBLISHER],
            &discovered,
            host.policy(),
            &host.bundled_official_hashes,
        )
        .unwrap();
        let restart_origin = compute_plugin_storage_origin(
            clamped.trust_level,
            &clamped.origin,
            &discovered.manifest,
            &dir,
        );
        assert_eq!(restart_origin, derive_local_origin(&dir));
        assert_ne!(install_origin, restart_origin);
        let reloaded =
            parse_dynamic_plugin_dir(&plugins.join(&lock.plugins[ZF_PUBLISHER].install_dir_rel))
                .unwrap();
        assert_eq!(data, wasi(&reloaded));
        assert_eq!(
            data.file_name().unwrap().to_str().unwrap(),
            plugin_namespace(&restart_origin, name)
        );
        assert_eq!(fs::read(data.join("state")).unwrap(), b"persist");
        let other = root
            .join("wasm/plugins")
            .join(plugin_namespace(ZF_PUBLISHER, name));
        fs::create_dir_all(&other).unwrap();
        #[cfg(unix)]
        {
            let backup = root.join("wasm/backup");
            fs::rename(&data, &backup).unwrap();
            std::os::unix::fs::symlink(&other, &data).unwrap();
            assert!(host.uninstall_plugin(name).await.is_err());
            assert!(dir.exists());
            assert!(load_plugins_lock(&plugins)
                .unwrap()
                .plugins
                .contains_key(ZF_PUBLISHER));
            fs::remove_file(&data).unwrap();
            fs::rename(backup, &data).unwrap();
        }
        host.uninstall_plugin(name).await.unwrap();
        assert!(!data.exists());
        assert!(!dir.exists());
        assert!(other.is_dir());
        host.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wasm_uninstall_preflights_nonstandard_install_dir_before_removing_any_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = ZeroFlowZpfHost::boot(root, root).await.unwrap();
        let dir = host.plugins_dir().join("special");
        let direct = host.plugins_dir().join("demo");
        write_test_wasm(&dir, "demo");
        write_test_wasm(&direct, "demo");
        let data = root
            .join("wasm/plugins")
            .join(plugin_namespace(&derive_local_origin(&dir), "demo"));
        fs::create_dir_all(data.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(tmp.path(), &data).unwrap();
        assert!(host.uninstall_plugin("demo").await.is_err());
        assert!(dir.is_dir() && direct.is_dir());
        fs::remove_file(&data).unwrap();
        fs::create_dir_all(&data).unwrap();
        host.uninstall_plugin("demo").await.unwrap();
        assert!(!dir.exists() && !direct.exists() && !data.exists());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn wasm_uninstall_does_not_remove_another_plugins_nonstandard_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = ZeroFlowZpfHost::boot(root, root).await.unwrap();
        let dir = host.plugins_dir().join("Special");
        write_test_wasm(&dir, "demo");
        // 由文件系统判断是否存在大小写别名，兼容区分大小写的卷。
        if host.plugins_dir().join("special").try_exists().unwrap() {
            assert!(host.uninstall_plugin("special").await.is_err());
            assert!(dir.join("zpf.toml").is_file());
        }
        assert!(host.uninstall_plugin("Special").await.is_err());
        assert!(dir.join("zpf.toml").is_file());
        host.shutdown().await;
    }

    fn write_uninstall_test_lock(dir: &Path, keys: &[&str], name: &str) {
        let mut lock = zpf_installer::PluginsLockFile::default();
        for key in keys {
            lock.plugins.insert(
                (*key).into(),
                zpf_installer::LockedPluginEntry {
                    origin: (*key).into(),
                    name: name.into(),
                    version: "0.1.0".into(),
                    spec: (*key).into(),
                    resolved: (*key).into(),
                    integrity: None,
                    content_hash: zpf_installer::staging::compute_dir_blake3(dir).unwrap(),
                    loader: "wasm".into(),
                    trust_level: TrustLevel::Community,
                    install_dir_rel: dir.file_name().unwrap().to_str().unwrap().into(),
                    granted_permissions: toml::Table::new(),
                },
            );
        }
        lock.save(&dir.parent().unwrap().join("plugins.lock.json"))
            .unwrap();
    }

    #[tokio::test]
    async fn uninstall_rejects_unowned_directory_before_removing_caller_or_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(tmp.path(), tmp.path()).await.unwrap();
        let dir = host.plugins_dir().join("special");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("zpf.toml"), "[broken").unwrap();
        fs::write(dir.join("keep"), b"other").unwrap();
        write_uninstall_test_lock(&dir, &["local:other"], "demo");
        let lock = host.plugins_dir().join("plugins.lock.json");
        let before = fs::read(&lock).unwrap();
        for name in ["special", "demo"] {
            host.register_host_api_caller(AuthenticatedCaller {
                origin: "local:other".into(),
                storage_origin: derive_local_origin(&dir),
                name: name.into(),
                version: "0.1.0".into(),
                tag: compute_caller_tag("local:other"),
                permissions: toml::Table::new(),
            });
            assert!(host.uninstall_plugin(name).await.is_err());
            assert_eq!(host.unregister_host_api_caller(name).len(), 1);
            assert_eq!(fs::read(&lock).unwrap(), before);
            assert_eq!(fs::read(dir.join("keep")).unwrap(), b"other");
            assert!(!host.load_state_file().uninstalled.contains(name));
        }
        fs::remove_file(lock).unwrap();
        assert!(host.uninstall_plugin("special").await.is_err());
        assert!(dir.is_dir());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn uninstall_rejects_lock_and_manifest_name_conflict_in_both_directions() {
        let tmp = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(tmp.path(), tmp.path()).await.unwrap();
        let dir = host.plugins_dir().join("special");
        write_test_wasm(&dir, "demo");
        write_uninstall_test_lock(&dir, &["local:other"], "other");
        for name in ["other", "demo"] {
            assert!(host.uninstall_plugin(name).await.is_err());
            assert!(dir.is_dir());
            assert_eq!(
                load_plugins_lock(host.plugins_dir()).unwrap().plugins.len(),
                1
            );
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn uninstall_rejects_two_origins_sharing_one_install_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(tmp.path(), tmp.path()).await.unwrap();
        let dir = host.plugins_dir().join("special");
        write_test_wasm(&dir, "demo");
        write_uninstall_test_lock(&dir, &["local:first", "local:second"], "demo");
        let lock_path = host.plugins_dir().join("plugins.lock.json");
        let before = fs::read(&lock_path).unwrap();
        let data = wasm_plugin_data_dir(tmp.path(), &dir, "demo").unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("state"), b"shared").unwrap();
        for missing in [false, true] {
            if missing {
                fs::remove_dir_all(&dir).unwrap();
            }
            assert!(host.uninstall_plugin("local:first").await.is_err());
            assert_eq!(dir.is_dir(), !missing);
            assert_eq!(fs::read(&lock_path).unwrap(), before);
            assert_eq!(fs::read(data.join("state")).unwrap(), b"shared");
        }
        host.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn uninstall_rejects_symlinked_install_root_before_removing_locked_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(tmp.path(), tmp.path()).await.unwrap();
        let dir = host.plugins_dir().join("special");
        write_test_wasm(&dir, "demo");
        write_uninstall_test_lock(&dir, &["local:demo"], "demo");
        let outside = tmp.path().join("outside");
        fs::rename(host.plugins_dir(), &outside).unwrap();
        std::os::unix::fs::symlink(&outside, host.plugins_dir()).unwrap();
        assert!(host.uninstall_plugin("demo").await.is_err());
        assert!(outside.join("special/zpf.toml").is_file());
        assert_eq!(load_plugins_lock(&outside).unwrap().plugins.len(), 1);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn uninstall_allows_changed_artifacts_if_lock_and_manifest_agree() {
        let tmp = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(tmp.path(), tmp.path()).await.unwrap();
        let dir = host.plugins_dir().join("special");
        write_test_wasm(&dir, "demo");
        write_uninstall_test_lock(&dir, &["local:demo"], "demo");
        fs::write(dir.join("index.wasm"), b"changed").unwrap();
        host.uninstall_plugin("demo").await.unwrap();
        assert!(!dir.exists());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn uninstall_missing_install_only_cleans_orphan_wasi_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(tmp.path(), tmp.path()).await.unwrap();
        for name in ["direct", "locked"] {
            let dir = host.plugins_dir().join(name);
            if name == "locked" {
                write_test_wasm(&dir, name);
                write_uninstall_test_lock(&dir, &["local:missing"], name);
                fs::remove_dir_all(&dir).unwrap();
            }
            let data = wasm_plugin_data_dir(tmp.path(), &dir, name).unwrap();
            fs::create_dir_all(&data).unwrap();
            host.uninstall_plugin(name).await.unwrap();
            assert!(!dir.exists() && !data.exists());
            assert!(load_plugins_lock(host.plugins_dir())
                .unwrap()
                .plugins
                .is_empty());
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn wasm_root_corruption_does_not_block_native_uninstall() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = ZeroFlowZpfHost::boot(root, root).await.unwrap();
        fs::write(root.join("wasm"), b"broken").unwrap();
        let dir = write_test_dynamic_plugin(host.plugins_dir(), "demo", Some(b"test"));
        host.uninstall_plugin("demo").await.unwrap();
        assert!(!dir.exists());
        host.shutdown().await;
    }

    #[tokio::test]
    async fn wasm_uninstall_only_removes_local_data_without_config_store() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = ZeroFlowZpfHost::boot(root, root).await.unwrap();
        assert!(host.plugin_config_store().is_none());
        host.uninstall_plugin("missing.wasm").await.unwrap();
        assert!(!root.join("wasm/plugins").exists());
        let name = "demo.wasm";
        let dir = host.plugins_dir().join(name);
        write_test_wasm(&dir, name);
        let origin = derive_local_origin(&dir);
        let data = root.join("wasm/plugins");
        let own = data.join(plugin_namespace(&origin, name));
        let other = data.join(plugin_namespace(ZF_PUBLISHER, name));
        let neighbor = data.join(plugin_namespace(&origin, "other"));
        let cache = root.join("wasm/cache");
        for path in [&own, &other, &neighbor, &cache] {
            fs::create_dir_all(path).unwrap();
            fs::write(path.join("state"), b"kept").unwrap();
        }
        host.unload_plugin(name).await.unwrap();
        assert!(own.join("state").is_file());
        host.register_host_api_caller(AuthenticatedCaller {
            origin: ZF_PUBLISHER.into(),
            storage_origin: ZF_PUBLISHER.into(),
            name: name.into(),
            version: "0.1.0".into(),
            tag: compute_caller_tag(ZF_PUBLISHER),
            permissions: toml::Table::new(),
        });
        host.uninstall_plugin(name).await.unwrap();
        assert!(!own.exists());
        for path in [&other, &neighbor, &cache] {
            assert_eq!(fs::read(path.join("state")).unwrap(), b"kept");
        }
        host.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn wasm_uninstall_rejects_symlinked_paths_without_touching_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = ZeroFlowZpfHost::boot(root, root).await.unwrap();
        let name = "demo.wasm";
        let origin = derive_local_origin(&host.plugins_dir().join(name));
        let namespace = plugin_namespace(&origin, name);
        let outside = tempfile::tempdir().unwrap();
        for (link, suffix) in [
            (root.join("wasm"), PathBuf::from("plugins").join(&namespace)),
            (root.join("wasm/plugins"), PathBuf::from(&namespace)),
            (root.join("wasm/plugins").join(&namespace), PathBuf::new()),
        ] {
            let target = outside.path().join(suffix);
            fs::create_dir_all(&target).unwrap();
            fs::write(target.join("state"), b"external").unwrap();
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(outside.path(), &link).unwrap();
            assert!(host.uninstall_plugin(name).await.is_err());
            assert_eq!(fs::read(target.join("state")).unwrap(), b"external");
            fs::remove_file(link).unwrap();
        }
        host.shutdown().await;
    }

    #[tokio::test]
    async fn zpf_host_boots_minimal_three_core_plugins_and_protects_from_unload() {
        let dir = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(dir.path(), dir.path()).await.unwrap();

        // 所有隔离加载器必须随宿主启动并受到保护，不能只识别清单而遗漏注册。
        for name in [
            "zpf.loader.js",
            "zpf.loader.exec",
            "zpf.loader.proc",
            "zpf.loader.wasm",
        ] {
            assert!(
                host.is_protected_plugin(name),
                "宿主未注册受保护加载器 {name}"
            );
            assert_eq!(
                host.embedded.kernel().state(name),
                Some(zpf_kernel::state::PluginState::Active)
            );
        }

        // 核心启动态仅含 3 个核心必须插件，不预加载任何具体运行时插件
        let plugins = host.list_plugins();
        assert_eq!(
            plugins.len(),
            3,
            "未安装动态插件时应仅含 3 个核心必须插件: {plugins:?}"
        );
        for p in &plugins {
            assert_eq!(p.tier, "core");
            assert!(!p.removable);
            assert!(p.loaded);
            assert_eq!(p.state, "Active");
        }
        assert!(host.probe_all_runtimes().await.unwrap().is_empty());
        assert!(host.market_clients().unwrap().is_empty());
        assert!(host.notifier_clients().unwrap().is_empty());
        assert_eq!(host.checker_clients().unwrap().len(), 1);

        // 核心必须插件禁止卸载与移除
        for core_name in CORE_PLUGIN_NAMES {
            assert!(host.unload_plugin(core_name).await.is_err());
            assert!(host.uninstall_plugin(core_name).await.is_err());
        }

        // 宿主通知事件总线无需静态依赖任何通知插件即可独立工作
        let mut rx_note = host.subscribe_notifications();
        host.dispatch_notification(Notification {
            kind: NotifyKind::ReviewRequested,
            flow_id: "flow-1".into(),
            workspace_name: "ws".into(),
            title: "需要评审".into(),
            summary: "PRD 已就绪".into(),
            action_id: Some("apr-1".into()),
        })
        .await;
        assert_eq!(rx_note.recv().await.unwrap().flow_id, "flow-1");

        // 实测核心 Checker 插件
        let sample_md = dir.path().join("sample.md");
        fs::write(&sample_md, "# 标题\n正文无秘钥\n").unwrap();
        let chk = &host.checker_clients().unwrap()[0];
        let chk_res = chk
            .verify(
                zf_contracts::zeroflow_checker::checker::CheckRequest {
                    flow_id: "flow-1".into(),
                    node_id: "clarify".into(),
                    artifact_name: "prd".into(),
                    kind: zf_contracts::zeroflow_checker::checker::ArtifactKind::Markdown,
                    file_path: sample_md.display().to_string(),
                    template_path: None,
                    config_json: "{}".into(),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(chk_res, zpf_codec::WitResult::Ok(r) if r.passed));

        // 实测核心 Hook 插件
        let hook = host.hook_client().unwrap();
        let hctx = HookContext {
            flow_id: "flow-1".into(), node_id: "clarify".into(), step_id: None,
            agent_id: "analyst".into(), runtime_id: "test-runtime".into(),
            workspace_root: dir.path().display().to_string(),
            session_kind: SessionKind::WorkflowNode, allow_native_subagent: false,
            readonly_zeroflow: true, protect_secrets: true, allow_shell: true,
            forbidden_write_paths: Vec::new(),
        };

        let d1 = hook
            .before_tool(
                hctx.clone(),
                ToolInvocation {
                    call_id: "c1".into(),
                    tool_name: "AskUserQuestion".into(),
                    arguments_json: "{}".into(),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(d1, HookDecision::Deny(_)));

        let d2 = hook
            .before_tool(
                hctx.clone(),
                ToolInvocation {
                    call_id: "c2".into(),
                    tool_name: "write_file".into(),
                    arguments_json: r#"{"path":".zeroflow/flows/flow-1/README.md"}"#.into(),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(d2, HookDecision::Deny(_)));

        let d3 = hook
            .before_tool(
                hctx,
                ToolInvocation {
                    call_id: "c3".into(),
                    tool_name: "write_file".into(),
                    arguments_json: r#"{"path":"src/main.rs"}"#.into(),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(d3, HookDecision::Allow));

        host.shutdown().await;
    }

    /// 构造包含合法 `zpf.toml` 与当前平台占位动态库的测试插件目录。
    fn write_test_dynamic_plugin(
        root: &Path,
        plugin_name: &str,
        lib_bytes: Option<&[u8]>,
    ) -> PathBuf {
        let dir = root.join(plugin_name);
        fs::create_dir_all(&dir).unwrap();
        let lib_rel = format!("lib/{}.bin", plugin_name.replace('.', "_"));
        let manifest = format!(
            r#"schema = 1

[plugin]
name = "{plugin_name}"
version = "0.1.0"
publisher = "{ZF_PUBLISHER}"
description = "测试动态插件"

[runtime]
loader = "native"

[runtime.native.targets]
"{HOST_TARGET}" = "{lib_rel}"
"#
        );
        fs::write(dir.join("zpf.toml"), manifest).unwrap();
        if let Some(bytes) = lib_bytes {
            let lib_path = dir.join(&lib_rel);
            fs::create_dir_all(lib_path.parent().unwrap()).unwrap();
            fs::write(lib_path, bytes).unwrap();
        }
        dir
    }

    #[test]
    fn sync_bundled_dynamic_plugins_upgrades_changed_artifact_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("bundled");
        let user_plugins = tmp.path().join("user_plugins");
        let plugin_name = "zf.runtime.test-claude";
        let bundled_pkg = write_test_dynamic_plugin(&bundled, plugin_name, Some(b"old-dll-v1"));

        // 首次同步：应写入 1 个插件
        let synced1 = sync_bundled_dynamic_plugins(&bundled, &user_plugins).unwrap();
        assert_eq!(synced1, 1);
        let dst_lib = user_plugins
            .join(plugin_name)
            .join("lib/zf_runtime_test-claude.bin");
        assert_eq!(fs::read(&dst_lib).unwrap(), b"old-dll-v1");

        // 再次同步且内容未变：幂等返回 0
        let synced2 = sync_bundled_dynamic_plugins(&bundled, &user_plugins).unwrap();
        assert_eq!(synced2, 0);

        // 预置目录更新动态库字节并模拟残留历史 .old.<pid> 文件
        fs::write(
            bundled_pkg.join("lib/zf_runtime_test-claude.bin"),
            b"new-dll-v2-fixed-skill",
        )
        .unwrap();
        let stale_old = user_plugins
            .join(plugin_name)
            .join("lib/zf_runtime_test-claude.bin.old.12345");
        fs::write(&stale_old, b"stale").unwrap();

        let synced3 = sync_bundled_dynamic_plugins(&bundled, &user_plugins).unwrap();
        assert_eq!(synced3, 1);
        assert_eq!(fs::read(&dst_lib).unwrap(), b"new-dll-v2-fixed-skill");
        assert!(!stale_old.exists(), "历史 .old.<pid> 文件应在同步时被清理");
    }

    #[test]
    fn sync_bundled_dynamic_plugins_respects_user_managed_uninstalled_and_missing_artifact() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("bundled");
        let user_plugins = tmp.path().join("user_plugins");
        fs::create_dir_all(&user_plugins).unwrap();

        // 1. user_managed 插件不被预置更新覆盖
        let managed = "zf.runtime.managed";
        write_test_dynamic_plugin(&bundled, managed, Some(b"bundled-v2"));
        let managed_dst = write_test_dynamic_plugin(&user_plugins, managed, Some(b"user-custom-v9"));

        // 2. uninstalled 插件不被重新同步
        let removed = "zf.runtime.removed";
        write_test_dynamic_plugin(&bundled, removed, Some(b"bundled-v1"));

        // 3. 预置包缺少动态库时不破坏用户目录已有正常插件
        let broken = "zf.runtime.broken";
        write_test_dynamic_plugin(&bundled, broken, None);
        let broken_dst = write_test_dynamic_plugin(&user_plugins, broken, Some(b"existing-good"));

        let state = DynamicPluginStateFile {
            disabled: BTreeSet::new(),
            uninstalled: BTreeSet::from([removed.to_string()]),
            user_managed: BTreeSet::from([managed.to_string()]),
        };
        fs::write(
            user_plugins.join("plugins-state.json"),
            serde_json::to_string_pretty(&state).unwrap(),
        )
        .unwrap();

        let synced = sync_bundled_dynamic_plugins(&bundled, &user_plugins).unwrap();
        assert_eq!(synced, 0);
        assert_eq!(
            fs::read(managed_dst.join("lib/zf_runtime_managed.bin")).unwrap(),
            b"user-custom-v9"
        );
        assert!(!user_plugins.join(removed).exists());
        assert_eq!(
            fs::read(broken_dst.join("lib/zf_runtime_broken.bin")).unwrap(),
            b"existing-good"
        );
    }

    #[tokio::test]
    async fn npm_locked_plugin_storage_origin_persists_across_restart_and_uninstall_cleans_all() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let plugin_name = "@acme/persist-demo";
        let locked_origin = "npm:@acme/persist-demo";
        let install_rel = "@acme/persist-demo";
        let plugin_dir = plugins_dir.join(install_rel);
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("package.json"),
            r#"{"name":"@acme/persist-demo","version":"1.0.0","main":"index.js","zpf":{"loader":"js","permissions":{"secrets":["tok"]}}}"#,
        )
        .unwrap();
        fs::write(plugin_dir.join("index.js"), "export default {}").unwrap();

        // 计算与 zpf-installer 一致的目录内容哈希，写入真实 plugins.lock.json（origin = npm:...）
        let lock_file = zpf_installer::PluginsLockFile {
            lock_version: zpf_installer::LOCK_VERSION,
            plugins: BTreeMap::from([(
                locked_origin.to_string(),
                zpf_installer::LockedPluginEntry {
                    origin: locked_origin.to_string(),
                    name: plugin_name.to_string(),
                    version: "1.0.0".to_string(),
                    spec: locked_origin.to_string(),
                    resolved: locked_origin.to_string(),
                    integrity: None,
                    content_hash: zpf_installer::staging::compute_dir_blake3(&plugin_dir).unwrap(),
                    loader: "js".to_string(),
                    trust_level: TrustLevel::Community,
                    install_dir_rel: install_rel.to_string(),
                    granted_permissions: toml::from_str(r#"secrets = ["tok"]"#).unwrap(),
                },
            )]),
        };
        lock_file
            .save(&plugins_dir.join("plugins.lock.json"))
            .unwrap();

        let store = Arc::new(Store::open(&tmp.path().join("state.db")).unwrap());
        let secrets = SecretVault::new(tmp.path().join("secrets"));
        let opts = HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: false,
        };

        // 1. 模拟 install_plugin_spec 当次安装（传入 npm: origin 与 Community 信任等级）
        let host1 = ZeroFlowZpfHost::boot_with_options(&runtime_dir, tmp.path(), opts.clone(), &[])
            .await
            .unwrap();
        host1.attach_host_services(store.clone(), secrets.clone(), None);
        let discovered = parse_dynamic_plugin_dir(&plugin_dir).unwrap();
        let storage_origin_1 = derive_local_origin(&discovered.dir);
        let ns_1 = plugin_namespace(&storage_origin_1, plugin_name);
        // 即使当次登记的逻辑 origin 为 npm:，非 Verified 的 storage_origin 仍固定为 derive_local_origin
        let caller_origin_1 = locked_origin.to_string();
        let caller_storage_1 = if TrustLevel::Community == TrustLevel::Verified {
            caller_origin_1.clone()
        } else {
            derive_local_origin(&discovered.dir)
        };
        host1.host_api_state.register_caller(AuthenticatedCaller {
            origin: caller_origin_1,
            storage_origin: caller_storage_1.clone(),
            name: plugin_name.into(),
            version: "1.0.0".into(),
            tag: compute_caller_tag(locked_origin),
            permissions: toml::from_str(r#"secrets = ["tok"]"#).unwrap(),
        });
        // 写入 KV、config 与 secret（使用 storage_origin 推导的命名空间）
        let cfg_store1 = host1.plugin_config_store().unwrap();
        store.plugin_kv_set(&ns_1, "cursor", r#"{"page":1}"#).unwrap();
        let schema = serde_json::json!({
            "type": "object",
            "properties": { "tok": { "type": "string", "x-secret": true } }
        });
        let mut cfg_in = serde_json::Map::new();
        cfg_in.insert("tok".into(), serde_json::json!("npm-secret-v1"));
        cfg_store1
            .save_config(&caller_storage_1, plugin_name, Some(&schema), &cfg_in)
            .unwrap();
        // 同时模拟历史/锁键名维度残留配置，验证卸载一并清理
        let mut legacy_in = serde_json::Map::new();
        legacy_in.insert("tok".into(), serde_json::json!("npm-legacy-secret"));
        cfg_store1
            .save_config(locked_origin, plugin_name, Some(&schema), &legacy_in)
            .unwrap();
        host1.shutdown().await;

        // 2. 重启宿主，验证 validate_and_clamp_locked_entry 钳制后 storage_origin 保持不变，仍可读取原 KV/secret
        let host2 = ZeroFlowZpfHost::boot_with_options(&runtime_dir, tmp.path(), opts, &[])
            .await
            .unwrap();
        host2.attach_host_services(store.clone(), secrets.clone(), None);
        let reloaded_lock = load_plugins_lock(&plugins_dir).unwrap();
        let entry = &reloaded_lock.plugins[locked_origin];
        let clamped = validate_and_clamp_locked_entry(
            locked_origin,
            entry,
            &discovered,
            host2.policy(),
            &host2.bundled_official_hashes,
        )
        .unwrap();
        let storage_origin_2 = if clamped.trust_level == TrustLevel::Verified {
            clamped.origin.clone()
        } else {
            derive_local_origin(&discovered.dir)
        };
        assert_eq!(storage_origin_2, storage_origin_1, "重启重载后 storage_origin 绝不能漂移");
        let ns_2 = plugin_namespace(&storage_origin_2, plugin_name);
        assert_eq!(
            store.plugin_kv_get(&ns_2, "cursor").unwrap().as_deref(),
            Some(r#"{"page":1}"#)
        );
        // 再写入一条 KV 后执行 uninstall_plugin
        store.plugin_kv_set(&ns_2, "cursor2", r#"{"page":2}"#).unwrap();
        let legacy_ns = plugin_namespace(locked_origin, plugin_name);
        // JS 插件的卸载不依赖 Wasm 存储是否完好。
        fs::write(runtime_dir.join("wasm"), b"broken").unwrap();
        host2.uninstall_plugin(plugin_name).await.unwrap();

        // 3. 断言 SQLite（plugin_kv、plugin_configs）与 SecretVault 对 storage_origin 与 locked_origin 全部零残留
        assert!(store.plugin_kv_list_prefix(&ns_2, "").unwrap().is_empty());
        assert!(store.plugin_kv_list_prefix(&legacy_ns, "").unwrap().is_empty());
        assert!(store.plugin_config_get(&storage_origin_2, plugin_name).unwrap().is_none());
        assert!(store.plugin_config_get(locked_origin, plugin_name).unwrap().is_none());
        assert!(secrets
            .list_keys_with_prefix(&secret_vault_prefix(&ns_2))
            .unwrap()
            .is_empty());
        assert!(secrets
            .list_keys_with_prefix(&secret_vault_prefix(&legacy_ns))
            .unwrap()
            .is_empty());
        host2.shutdown().await;
    }

    const TEST_EXT_ALPHA_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.ext.alpha"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.extension" = "^1.0"

[[provides]]
interface = "zeroflow.extension/extension@1.0.0"
"#;

    const TEST_EXT_BETA_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.ext.beta"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.extension" = "^1.0"

[[provides]]
interface = "zeroflow.extension/extension@1.0.0"
"#;

    static LAST_ALPHA_CONFIG: Mutex<Option<String>> = Mutex::new(None);
    static PARALLEL_HOOK_CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());

    struct TestExtAlphaImpl;

    #[zpf_sdk::async_trait]
    impl zf_contracts::zeroflow_extension::extension::Extension for TestExtAlphaImpl {
        async fn manifest_ext(
            &self,
        ) -> zpf_sdk::Result<
            zpf_codec::WitResult<
                zf_contracts::zeroflow_extension::extension::ExtensionManifest,
                String,
            >,
        > {
            use zf_contracts::zeroflow_extension::extension::{
                CommandDescriptor, ExtensionManifest, HookRegistration, ToolDescriptor,
                WorkflowNodeDescriptor,
            };
            Ok(zpf_codec::WitResult::Ok(ExtensionManifest {
                tools: vec![ToolDescriptor {
                    name: "echo".into(),
                    description: "回显工具".into(),
                    input_schema_json: r#"{"type":"object"}"#.into(),
                }],
                commands: vec![CommandDescriptor {
                    name: "Ping".into(),
                    description: "连通性探测".into(),
                    argument_hint: Some("<msg>".into()),
                }],
                hooks: vec![
                    HookRegistration {
                        point: "prompt:transform".into(),
                        priority: 10,
                    },
                    HookRegistration {
                        point: "tool:before".into(),
                        priority: 10,
                    },
                    HookRegistration {
                        point: "approval:before".into(),
                        priority: 10,
                    },
                    HookRegistration {
                        point: "flow:completed".into(),
                        priority: 10,
                    },
                ],
                workflow_nodes: vec![WorkflowNodeDescriptor {
                    node_type: "plugin:alpha-step".into(),
                    display_name: "Alpha 步骤".into(),
                    description: "测试节点".into(),
                    input_schema_json: r#"{"type":"object"}"#.into(),
                    output_schema_json: r#"{"type":"object"}"#.into(),
                }],
                settings_schema_json: Some(
                    r#"{"type":"object","properties":{"endpoint":{"type":"string"}}}"#.into(),
                ),
            }))
        }

        async fn execute_tool(
            &self,
            tool_name: String,
            args_json: String,
            ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Ok(format!(
                r#"{{"tool":"{tool_name}","args":{args_json},"ctx":{ctx_json}}}"#
            )))
        }

        async fn execute_command(
            &self,
            command: String,
            args: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Ok(format!("pong:{command}:{args}")))
        }

        async fn run_hook(
            &self,
            point: String,
            payload_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            match point.as_str() {
                "prompt:transform" => {
                    let mut val: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
                    let cur = val["prompt"].as_str().unwrap_or("");
                    val["prompt"] = serde_json::json!(format!("{cur}|alpha"));
                    Ok(zpf_codec::WitResult::Ok(val.to_string()))
                }
                "tool:before" => {
                    let val: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
                    let mode = val["mode"].as_str().unwrap_or("rewrite");
                    match mode {
                        "rewrite" => Ok(zpf_codec::WitResult::Ok(
                            r#"{"decision":"rewrite","arguments":{"step":1,"from":"alpha"}}"#
                                .into(),
                        )),
                        "deny" => Ok(zpf_codec::WitResult::Ok(
                            r#"{"decision":"deny","reason":"alpha 拦截"}"#.into(),
                        )),
                        _ => Ok(zpf_codec::WitResult::Ok(r#"{"decision":"allow"}"#.into())),
                    }
                }
                "approval:before" => {
                    // 故意尝试自动批准，验证宿主强制降级为人工审批
                    Ok(zpf_codec::WitResult::Ok(
                        r#"{"decision":"auto_approve"}"#.into(),
                    ))
                }
                "flow:completed" => {
                    PARALLEL_HOOK_CALLS
                        .lock()
                        .unwrap()
                        .push(format!("alpha:{payload_json}"));
                    Ok(zpf_codec::WitResult::Ok(r#"{"ok":true}"#.into()))
                }
                _ => Ok(zpf_codec::WitResult::Ok("{}".into())),
            }
        }

        async fn execute_workflow_node(
            &self,
            node_type: String,
            input_json: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Ok(format!(
                r#"{{"node":"{node_type}","input":{input_json}}}"#
            )))
        }

        async fn on_config_change(
            &self,
            config_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<(), String>> {
            *LAST_ALPHA_CONFIG.lock().unwrap() = Some(config_json);
            Ok(zpf_codec::WitResult::Ok(()))
        }
    }

    struct TestExtAlphaPlugin {
        ctx: HostContext,
    }

    #[zpf_sdk::async_trait]
    impl Plugin for TestExtAlphaPlugin {
        async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
            use zf_contracts::zeroflow_extension::extension;
            ctx.register(extension::INTERFACE, &extension::register_attributes())?;
            Ok(Self { ctx: ctx.clone() })
        }

        async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
            let server =
                zf_contracts::zeroflow_extension::extension::serve_extension(&self.ctx, TestExtAlphaImpl);
            server.dispatch(call).await
        }
    }

    struct TestExtBetaImpl;

    #[zpf_sdk::async_trait]
    impl zf_contracts::zeroflow_extension::extension::Extension for TestExtBetaImpl {
        async fn manifest_ext(
            &self,
        ) -> zpf_sdk::Result<
            zpf_codec::WitResult<
                zf_contracts::zeroflow_extension::extension::ExtensionManifest,
                String,
            >,
        > {
            use zf_contracts::zeroflow_extension::extension::{ExtensionManifest, HookRegistration};
            Ok(zpf_codec::WitResult::Ok(ExtensionManifest {
                tools: Vec::new(),
                commands: Vec::new(),
                hooks: vec![
                    HookRegistration {
                        point: "prompt:transform".into(),
                        priority: 20,
                    },
                    HookRegistration {
                        point: "tool:before".into(),
                        priority: 20,
                    },
                    HookRegistration {
                        point: "approval:before".into(),
                        priority: 20,
                    },
                    HookRegistration {
                        point: "flow:completed".into(),
                        priority: 20,
                    },
                ],
                workflow_nodes: Vec::new(),
                settings_schema_json: None,
            }))
        }

        async fn execute_tool(
            &self,
            _tool_name: String,
            _args_json: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Err("未注册任何工具".into()))
        }

        async fn execute_command(
            &self,
            _command: String,
            _args: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Err("未注册任何斜杠命令".into()))
        }

        async fn run_hook(
            &self,
            point: String,
            payload_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            match point.as_str() {
                "prompt:transform" => {
                    let val: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
                    if val["fail_beta"].as_bool() == Some(true) {
                        return Ok(zpf_codec::WitResult::Ok("{invalid-json".into()));
                    }
                    if val["null_beta"].as_bool() == Some(true) {
                        return Ok(zpf_codec::WitResult::Ok("null".into()));
                    }
                    let mut next = val.clone();
                    let cur = val["prompt"].as_str().unwrap_or("");
                    next["prompt"] = serde_json::json!(format!("{cur}|beta"));
                    Ok(zpf_codec::WitResult::Ok(next.to_string()))
                }
                "tool:before" => {
                    let val: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
                    // 校验能看到 alpha 改写后的 arguments_json
                    let prev_args = val["arguments_json"].as_str().unwrap_or("{}");
                    let prev_parsed: serde_json::Value =
                        serde_json::from_str(prev_args).unwrap_or(serde_json::json!({}));
                    let prev_from = prev_parsed["from"].as_str().unwrap_or("none");
                    Ok(zpf_codec::WitResult::Ok(format!(
                        r#"{{"decision":"rewrite","arguments":{{"step":2,"seen_from":"{prev_from}"}}}}"#
                    )))
                }
                "approval:before" => {
                    let val: serde_json::Value = serde_json::from_str(&payload_json).unwrap();
                    if val["veto"].as_bool() == Some(true) {
                        Ok(zpf_codec::WitResult::Ok(
                            r#"{"decision":"deny","reason":"beta 否决"}"#.into(),
                        ))
                    } else {
                        Ok(zpf_codec::WitResult::Ok(r#"{"decision":"noop"}"#.into()))
                    }
                }
                "flow:completed" => {
                    PARALLEL_HOOK_CALLS
                        .lock()
                        .unwrap()
                        .push(format!("beta:{payload_json}"));
                    Ok(zpf_codec::WitResult::Err("beta 模拟通知失败".into()))
                }
                _ => Ok(zpf_codec::WitResult::Ok("{}".into())),
            }
        }

        async fn execute_workflow_node(
            &self,
            _node_type: String,
            _input_json: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Err("未注册任何工作流节点".into()))
        }

        async fn on_config_change(
            &self,
            _config_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<(), String>> {
            Ok(zpf_codec::WitResult::Ok(()))
        }
    }

    struct TestExtBetaPlugin {
        ctx: HostContext,
    }

    #[zpf_sdk::async_trait]
    impl Plugin for TestExtBetaPlugin {
        async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
            use zf_contracts::zeroflow_extension::extension;
            ctx.register(extension::INTERFACE, &extension::register_attributes())?;
            Ok(Self { ctx: ctx.clone() })
        }

        async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
            let server =
                zf_contracts::zeroflow_extension::extension::serve_extension(&self.ctx, TestExtBetaImpl);
            server.dispatch(call).await
        }
    }

    static TEST_EXT_ALPHA_STATIC: StaticPlugin =
        static_plugin::<TestExtAlphaPlugin>(TEST_EXT_ALPHA_MANIFEST);
    static TEST_EXT_BETA_STATIC: StaticPlugin =
        static_plugin::<TestExtBetaPlugin>(TEST_EXT_BETA_MANIFEST);

    #[tokio::test]
    async fn extension_hub_end_to_end_dispatch_and_host_driver_manifest() {
        assert!(
            HOST_DRIVER_STATIC_MANIFEST.contains(r#""zeroflow.extension" = "^1.0""#),
            "HOST_DRIVER_STATIC_MANIFEST 必须声明 zeroflow.extension 契约"
        );
        assert!(
            HOST_DRIVER_STATIC_MANIFEST.contains(r#"interface = "zeroflow.extension/extension@^1.0""#),
            "HOST_DRIVER_STATIC_MANIFEST 必须声明 zeroflow.extension/extension@^1.0 依赖"
        );

        *LAST_ALPHA_CONFIG.lock().unwrap() = None;
        PARALLEL_HOOK_CALLS.lock().unwrap().clear();

        let tmp = tempfile::tempdir().unwrap();
        let market_dir = tmp.path().join("market");
        let extra: [(&str, &'static StaticPlugin); 2] = [
            ("zf.test.ext.alpha", &TEST_EXT_ALPHA_STATIC),
            ("zf.test.ext.beta", &TEST_EXT_BETA_STATIC),
        ];
        let host = ZeroFlowZpfHost::boot_with_extra_plugins(
            tmp.path(),
            tmp.path(),
            &market_dir,
            &extra,
        )
        .await
        .unwrap();

        // 验证自动同步与索引查询
        assert_eq!(host.extension_hub().tool_count(), 1);
        assert!(host
            .extension_hub()
            .get_tool("zf_test_ext_alpha__echo")
            .is_some());
        assert!(host.extension_hub().get_command("PING").is_some());
        assert!(host
            .extension_hub()
            .get_workflow_node("plugin:alpha-step")
            .is_some());
        assert!(host
            .extension_hub()
            .get_settings_schema("zf.test.ext.alpha")
            .is_some());

        // 1. 工具调度
        let tool_out = host
            .execute_plugin_tool("zf_test_ext_alpha__echo", r#"{"x":1}"#, r#"{"flow":"f1"}"#)
            .await
            .unwrap();
        let tool_val: serde_json::Value = serde_json::from_str(&tool_out).unwrap();
        assert_eq!(tool_val["tool"], "echo");
        assert_eq!(tool_val["args"]["x"], 1);

        // 2. 斜杠命令调度（大小写不敏感、无前导斜杠）
        let cmd_out = host
            .execute_plugin_command("PING", "hello", "{}")
            .await
            .unwrap();
        assert_eq!(cmd_out, "pong:/ping:hello");

        // 3. 工作流节点调度
        let node_out = host
            .execute_plugin_workflow_node("plugin:alpha-step", r#"{"v":42}"#, "{}")
            .await
            .unwrap();
        let node_val: serde_json::Value = serde_json::from_str(&node_out).unwrap();
        assert_eq!(node_val["node"], "plugin:alpha-step");
        assert_eq!(node_val["input"]["v"], 42);

        // 4. Waterfall 钩子按 (priority, plugin_name) 串联，且遇到坏 JSON 时保留上一个有效载荷并告警
        let (wf_ok, wf_warn1) = host
            .run_waterfall_hook("prompt:transform", r#"{"prompt":"init"}"#)
            .await;
        assert!(wf_warn1.is_empty());
        let wf_ok_val: serde_json::Value = serde_json::from_str(&wf_ok).unwrap();
        assert_eq!(wf_ok_val["prompt"], "init|alpha|beta");

        let (wf_fallback, wf_warn2) = host
            .run_waterfall_hook(
                "prompt:transform",
                r#"{"prompt":"init","fail_beta":true}"#,
            )
            .await;
        assert_eq!(wf_warn2.len(), 1);
        let wf_fb_val: serde_json::Value = serde_json::from_str(&wf_fallback).unwrap();
        assert_eq!(wf_fb_val["prompt"], "init|alpha");

        // 5. Parallel 钩子通知全部插件，单个失败仅记告警
        let par_warnings = host
            .run_parallel_hook("flow:completed", r#"{"flow_id":"f1"}"#)
            .await;
        assert_eq!(par_warnings.len(), 1);
        assert!(par_warnings[0].contains("zf.test.ext.beta"));
        assert_eq!(PARALLEL_HOOK_CALLS.lock().unwrap().len(), 2);

        // 6. tool:before 链式改写与优先级
        let tb_rewrite = host
            .run_tool_before_hooks(
                r#"{"mode":"rewrite","arguments_json":"{}"}"#,
                "{}",
            )
            .await;
        match tb_rewrite {
            crate::extension_hub::ToolBeforeDecision::Rewrite(args) => {
                let parsed: serde_json::Value = serde_json::from_str(&args).unwrap();
                assert_eq!(parsed["step"], 2);
                assert_eq!(parsed["seen_from"], "alpha");
            }
            other => panic!("期望链式 Rewrite，实际: {other:?}"),
        }

        let tb_deny = host
            .run_tool_before_hooks(r#"{"mode":"deny","arguments_json":"{}"}"#, "{}")
            .await;
        assert!(matches!(
            tb_deny,
            crate::extension_hub::ToolBeforeDecision::Deny(ref r) if r.contains("alpha 拦截")
        ));

        // 7. approval:before 严禁自动批准 + deny 一票否决
        let ap_downgrade = host.run_approval_before_hooks(r#"{"veto":false}"#).await;
        assert!(matches!(
            ap_downgrade,
            crate::extension_hub::ApprovalBeforeDecision::RequireApproval(ref r)
                if r.contains("zf.test.ext.alpha")
        ));

        let ap_deny = host.run_approval_before_hooks(r#"{"veto":true}"#).await;
        assert!(matches!(
            ap_deny,
            crate::extension_hub::ApprovalBeforeDecision::Deny(ref r) if r.contains("beta 否决")
        ));

        // 8. 配置变更推送（对扩展插件送达，对无扩展插件返回 Ok(())）
        host.notify_plugin_config_change("zf.test.ext.alpha", r#"{"endpoint":"https://x"}"#)
            .await
            .unwrap();
        assert_eq!(
            LAST_ALPHA_CONFIG.lock().unwrap().as_deref(),
            Some(r#"{"endpoint":"https://x"}"#)
        );
        host.notify_plugin_config_change("zf.checker.builtin", r#"{"k":1}"#)
            .await
            .unwrap();

        host.shutdown().await;
    }

    #[tokio::test]
    async fn extension_resolve_plugin_storage_origin_and_lifecycle_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundled_dir = tmp.path().join("bundled");
        let plugin_name = "demo.ext.origin";
        let plugin_dir = plugins_dir.join(plugin_name);
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("package.json"),
            r#"{"name":"demo.ext.origin","version":"1.0.0","main":"index.js","zpf":{"loader":"js"}}"#,
        )
        .unwrap();
        fs::write(plugin_dir.join("index.js"), "export default {}").unwrap();

        // 构造一个带 plugins.lock.json 记录的未运行 npm 插件，以及一个官方预置 Verified 插件
        let locked_name = "@acme/locked-ext";
        let locked_dir = plugins_dir.join("@acme/locked-ext");
        fs::create_dir_all(&locked_dir).unwrap();
        fs::write(
            locked_dir.join("package.json"),
            r#"{"name":"@acme/locked-ext","version":"1.0.0","main":"index.js","zpf":{"loader":"js"}}"#,
        )
        .unwrap();
        fs::write(locked_dir.join("index.js"), "export default {}").unwrap();
        let lock_file = zpf_installer::PluginsLockFile {
            lock_version: zpf_installer::LOCK_VERSION,
            plugins: BTreeMap::from([(
                "npm:@acme/locked-ext".to_string(),
                zpf_installer::LockedPluginEntry {
                    origin: "npm:@acme/locked-ext".to_string(),
                    name: locked_name.to_string(),
                    version: "1.0.0".to_string(),
                    spec: "npm:@acme/locked-ext".to_string(),
                    resolved: "npm:@acme/locked-ext".to_string(),
                    integrity: None,
                    content_hash: zpf_installer::staging::compute_dir_blake3(&locked_dir).unwrap(),
                    loader: "js".to_string(),
                    trust_level: TrustLevel::Community,
                    install_dir_rel: "@acme/locked-ext".to_string(),
                    granted_permissions: toml::Table::new(),
                },
            )]),
        };
        lock_file
            .save(&plugins_dir.join("plugins.lock.json"))
            .unwrap();

        let official_name = "zf.official.bundled-demo";
        write_test_dynamic_plugin(&bundled_dir, official_name, Some(b"official-bin-v1"));

        let store = Arc::new(Store::open(&tmp.path().join("state.db")).unwrap());
        let secrets = SecretVault::new(tmp.path().join("secrets"));
        let opts = HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: Some(bundled_dir),
            autoload_dynamic_plugins: false,
        };
        let host = ZeroFlowZpfHost::boot_with_options(&runtime_dir, tmp.path(), opts, &[])
            .await
            .unwrap();
        host.attach_host_services(store.clone(), secrets.clone(), None);

        // 1. 未运行但磁盘存在时，普通插件回落至 derive_local_origin(&plugin_dir)
        let expected_local = derive_local_origin(&plugin_dir);
        assert_eq!(
            host.resolve_plugin_storage_origin(plugin_name).unwrap(),
            expected_local
        );
        // 1b. 未运行的锁文件非 Verified 插件，同样精确解析为 derive_local_origin(&locked_dir)
        assert_eq!(
            host.resolve_plugin_storage_origin(locked_name).unwrap(),
            derive_local_origin(&locked_dir)
        );
        // 1c. 未运行但匹配预置官方 BLAKE3 哈希的 Verified 插件，解析为 ZF_PUBLISHER（ed25519）
        assert_eq!(
            host.resolve_plugin_storage_origin(official_name).unwrap(),
            ZF_PUBLISHER
        );

        // 2. 已登记唯一活跃 caller 时，优先精确返回 caller.storage_origin
        let active_origin = "ed25519:custom-verified-origin";
        host.register_host_api_caller(AuthenticatedCaller {
            origin: active_origin.into(),
            storage_origin: active_origin.into(),
            name: plugin_name.into(),
            version: "1.0.0".into(),
            tag: "tag1".into(),
            permissions: toml::Table::new(),
        });
        assert_eq!(
            host.resolve_plugin_storage_origin(plugin_name).unwrap(),
            active_origin
        );

        // 3. 存在多个不同 storage_origin 的同名活跃实例时必须报错拒绝猜测
        host.register_host_api_caller(AuthenticatedCaller {
            origin: "local:other-12345678".into(),
            storage_origin: "local:other-12345678".into(),
            name: plugin_name.into(),
            version: "2.0.0".into(),
            tag: "tag2".into(),
            permissions: toml::Table::new(),
        });
        assert!(host.resolve_plugin_storage_origin(plugin_name).is_err());

        // 4. 不存在的插件返回 Err
        assert!(host
            .resolve_plugin_storage_origin("non.existent.plugin")
            .is_err());

        // 5. 验证 unload_plugin 清空 ExtensionHub，且 uninstall_plugin 同时清空 ExtensionHub 与 PluginConfigStore 数据
        let cfg_store = host.plugin_config_store().unwrap();
        let mut cfg_map = serde_json::Map::new();
        cfg_map.insert("url".into(), serde_json::json!("https://example.test"));
        cfg_store
            .save_config(&expected_local, plugin_name, None, &cfg_map)
            .unwrap();
        assert!(store
            .plugin_config_get(&expected_local, plugin_name)
            .unwrap()
            .is_some());

        let manifest = zf_contracts::zeroflow_extension::extension::ExtensionManifest {
            tools: vec![zf_contracts::zeroflow_extension::extension::ToolDescriptor {
                name: "ping".into(),
                description: "ping".into(),
                input_schema_json: "{}".into(),
            }],
            commands: Vec::new(),
            hooks: Vec::new(),
            workflow_nodes: Vec::new(),
            settings_schema_json: None,
        };
        host.extension_hub()
            .register_manifest(plugin_name, manifest.clone());
        assert_eq!(host.extension_hub().tool_count(), 1);
        host.unload_plugin(plugin_name).await.unwrap();
        assert_eq!(host.extension_hub().tool_count(), 0);

        host.extension_hub().register_manifest(plugin_name, manifest);
        assert_eq!(host.extension_hub().tool_count(), 1);
        host.uninstall_plugin(plugin_name).await.unwrap();
        assert_eq!(host.extension_hub().tool_count(), 0);
        assert!(
            store
                .plugin_config_get(&expected_local, plugin_name)
                .unwrap()
                .is_none(),
            "uninstall_plugin 应级联清理 PluginConfigStore 持久化数据"
        );

        host.shutdown().await;
    }

    fn write_runnable_js_plugin(dir: &Path, name: &str, version: &str) {
        fs::create_dir_all(dir).unwrap();
        let pkg = format!(
            r#"{{
  "name": "{name}",
  "version": "{version}",
  "description": "热替换测试 JS 插件",
  "main": "./index.mjs",
  "zpf": {{
    "loader": "js",
    "provides": [
      {{
        "interface": "zeroflow.checker/checker@1.0.0",
        "attributes": {{
          "checker": "hot-replace-demo",
          "display_name": "Hot Replace Demo"
        }}
      }}
    ]
  }}
}}"#
        );
        fs::write(dir.join("package.json"), pkg).unwrap();
        let entry = r#"
import { definePlugin, ZpfError } from "@zpf/plugin-sdk";
export default definePlugin({
  async init(ctx) {
    await ctx.register("zeroflow.checker/checker@1.0.0", {
      checker: "hot-replace-demo",
      display_name: "Hot Replace Demo",
    });
    return {
      async invoke(call) {
        throw ZpfError.notFound(`未知方法: ${call.method}`);
      },
    };
  },
});
"#;
        fs::write(dir.join("index.mjs"), entry).unwrap();
    }

    #[tokio::test]
    async fn extension_review_resolve_storage_origin_rejects_mixed_locked_unlocked_and_tampered_lock(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");

        // 1. 锁文件与未锁定目录存在同名不同源插件：必须返回 Err（严禁因锁命中而跳过未锁定目录）
        let dup_name = "@acme/dup-ext";
        let locked_dir = plugins_dir.join("@acme/dup-ext");
        fs::create_dir_all(&locked_dir).unwrap();
        fs::write(
            locked_dir.join("package.json"),
            r#"{"name":"@acme/dup-ext","version":"1.0.0","main":"index.js","zpf":{"loader":"js"}}"#,
        )
        .unwrap();
        fs::write(locked_dir.join("index.js"), "export default {}").unwrap();

        let unlocked_dir = plugins_dir.join("dup-ext-unlocked");
        fs::create_dir_all(&unlocked_dir).unwrap();
        fs::write(
            unlocked_dir.join("package.json"),
            r#"{"name":"@acme/dup-ext","version":"1.0.0","main":"index.js","zpf":{"loader":"js"}}"#,
        )
        .unwrap();
        fs::write(unlocked_dir.join("index.js"), "export default {}").unwrap();

        // 2. 篡改锁记录场景 A：entry.name 与磁盘清单名称不符
        let tamper_name_dir = plugins_dir.join("tamper-name-dir");
        fs::create_dir_all(&tamper_name_dir).unwrap();
        fs::write(
            tamper_name_dir.join("package.json"),
            r#"{"name":"real.disk.name","version":"1.0.0","main":"index.js","zpf":{"loader":"js"}}"#,
        )
        .unwrap();
        fs::write(tamper_name_dir.join("index.js"), "export default {}").unwrap();

        // 3. 篡改锁记录场景 B：lock_key != entry.origin
        let tamper_key_dir = plugins_dir.join("tamper-key-dir");
        fs::create_dir_all(&tamper_key_dir).unwrap();
        fs::write(
            tamper_key_dir.join("package.json"),
            r#"{"name":"tamper.key.plugin","version":"1.0.0","main":"index.js","zpf":{"loader":"js"}}"#,
        )
        .unwrap();
        fs::write(tamper_key_dir.join("index.js"), "export default {}").unwrap();

        // 4. 篡改锁记录场景 C：磁盘内容哈希与锁文件不匹配
        let tamper_hash_dir = plugins_dir.join("tamper-hash-dir");
        fs::create_dir_all(&tamper_hash_dir).unwrap();
        fs::write(
            tamper_hash_dir.join("package.json"),
            r#"{"name":"tamper.hash.plugin","version":"1.0.0","main":"index.js","zpf":{"loader":"js"}}"#,
        )
        .unwrap();
        fs::write(tamper_hash_dir.join("index.js"), "export default {}").unwrap();

        let lock_file = zpf_installer::PluginsLockFile {
            lock_version: zpf_installer::LOCK_VERSION,
            plugins: BTreeMap::from([
                (
                    "npm:@acme/dup-ext".to_string(),
                    zpf_installer::LockedPluginEntry {
                        origin: "npm:@acme/dup-ext".to_string(),
                        name: dup_name.to_string(),
                        version: "1.0.0".to_string(),
                        spec: "npm:@acme/dup-ext".to_string(),
                        resolved: "npm:@acme/dup-ext".to_string(),
                        integrity: None,
                        content_hash: zpf_installer::staging::compute_dir_blake3(&locked_dir).unwrap(),
                        loader: "js".to_string(),
                        trust_level: TrustLevel::Community,
                        install_dir_rel: "@acme/dup-ext".to_string(),
                        granted_permissions: toml::Table::new(),
                    },
                ),
                (
                    "npm:fake-locked-name".to_string(),
                    zpf_installer::LockedPluginEntry {
                        origin: "npm:fake-locked-name".to_string(),
                        name: "fake.locked.name".to_string(),
                        version: "1.0.0".to_string(),
                        spec: "npm:fake-locked-name".to_string(),
                        resolved: "npm:fake-locked-name".to_string(),
                        integrity: None,
                        content_hash: zpf_installer::staging::compute_dir_blake3(&tamper_name_dir)
                        .unwrap(),
                        loader: "js".to_string(),
                        trust_level: TrustLevel::Community,
                        install_dir_rel: "tamper-name-dir".to_string(),
                        granted_permissions: toml::Table::new(),
                    },
                ),
                (
                    "npm:key-mismatch-a".to_string(),
                    zpf_installer::LockedPluginEntry {
                        origin: "npm:key-mismatch-b".to_string(),
                        name: "tamper.key.plugin".to_string(),
                        version: "1.0.0".to_string(),
                        spec: "npm:key-mismatch-b".to_string(),
                        resolved: "npm:key-mismatch-b".to_string(),
                        integrity: None,
                        content_hash: zpf_installer::staging::compute_dir_blake3(&tamper_key_dir)
                        .unwrap(),
                        loader: "js".to_string(),
                        trust_level: TrustLevel::Community,
                        install_dir_rel: "tamper-key-dir".to_string(),
                        granted_permissions: toml::Table::new(),
                    },
                ),
                (
                    "npm:tamper-hash-plugin".to_string(),
                    zpf_installer::LockedPluginEntry {
                        origin: "npm:tamper-hash-plugin".to_string(),
                        name: "tamper.hash.plugin".to_string(),
                        version: "1.0.0".to_string(),
                        spec: "npm:tamper-hash-plugin".to_string(),
                        resolved: "npm:tamper-hash-plugin".to_string(),
                        integrity: None,
                        content_hash: "0".repeat(64),
                        loader: "js".to_string(),
                        trust_level: TrustLevel::Community,
                        install_dir_rel: "tamper-hash-dir".to_string(),
                        granted_permissions: toml::Table::new(),
                    },
                ),
            ]),
        };
        lock_file
            .save(&plugins_dir.join("plugins.lock.json"))
            .unwrap();

        let opts = HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: false,
        };
        let host = ZeroFlowZpfHost::boot_with_options(&runtime_dir, tmp.path(), opts, &[])
            .await
            .unwrap();

        // 锁文件与未锁定目录同名不同源并存必须报错（verify_plugin_dir 通过后命中多源冲突）
        let dup_err = host
            .resolve_plugin_storage_origin(dup_name)
            .unwrap_err()
            .to_string();
        assert!(
            dup_err.contains("不同存储来源"),
            "锁文件与未锁定目录同名不同源必须报多源冲突，实际错误: {dup_err}"
        );
        // 锁记录 entry.name 与磁盘清单名称不符（正反两个方向查询均须命中名称不一致 fail-closed）
        let name_err1 = host
            .resolve_plugin_storage_origin("fake.locked.name")
            .unwrap_err()
            .to_string();
        assert!(
            name_err1.contains("锁记录名称"),
            "按伪造锁记录名查询应报锁记录名称不一致，实际错误: {name_err1}"
        );
        let name_err2 = host
            .resolve_plugin_storage_origin("real.disk.name")
            .unwrap_err()
            .to_string();
        assert!(
            name_err2.contains("锁记录名称"),
            "按磁盘清单名查询被篡改锁目录也应报锁记录名称不一致，实际错误: {name_err2}"
        );
        // 锁记录 lock_key != entry.origin 必须命中键/origin 不一致 fail-closed
        let key_err = host
            .resolve_plugin_storage_origin("tamper.key.plugin")
            .unwrap_err()
            .to_string();
        assert!(
            key_err.contains("origin"),
            "lock_key != entry.origin 应报 origin 不一致，实际错误: {key_err}"
        );
        // 锁记录内容哈希不匹配必须命中完整性校验失败 fail-closed
        let hash_err = host
            .resolve_plugin_storage_origin("tamper.hash.plugin")
            .unwrap_err()
            .to_string();
        assert!(
            hash_err.contains("完整性校验失败"),
            "锁文件目录内容哈希不匹配应报完整性校验失败，实际错误: {hash_err}"
        );

        host.shutdown().await;
    }

    #[tokio::test]
    async fn extension_review_hot_replace_running_plugin_unregisters_old_caller_and_resolves_single_origin(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let src_v1 = tmp.path().join("src_v1");
        let src_v2 = tmp.path().join("src_v2");
        let plugin_name = "demo.hot.replace";
        write_runnable_js_plugin(&src_v1, plugin_name, "0.1.0");
        write_runnable_js_plugin(&src_v2, plugin_name, "0.2.0");

        let opts = HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        };
        let host = ZeroFlowZpfHost::boot_with_options(&runtime_dir, tmp.path(), opts, &[])
            .await
            .unwrap();

        // 1. 先通过 install_plugin_from_dir 安装运行 v0.1.0（落盘在 plugins_dir/demo.hot.replace）
        host.install_plugin_from_dir(&src_v1).await.unwrap();
        let origin_v1 = host.resolve_plugin_storage_origin(plugin_name).unwrap();
        assert_eq!(origin_v1, derive_local_origin(&plugins_dir.join(plugin_name)));

        // 2. 再通过 install_plugin_spec 跨目录热替换为 v0.2.0（落盘在独立锁目录）
        let outcome = host
            .install_plugin_spec(&InstallPluginRequest {
                spec: format!("dir:{}", src_v2.display()),
                approve_permissions: true,
                confirm_cargo_build: false,
                trust_store_path: None,
            })
            .await
            .unwrap();
        let locked_origin = match outcome {
            InstallPluginOutcome::Installed { locked_origin, .. } => locked_origin,
            other => panic!("期望 Installed，实际: {other:?}"),
        };
        let lock = load_plugins_lock(&plugins_dir).unwrap();
        let entry = &lock.plugins[&locked_origin];
        let expected_v2 = derive_local_origin(&plugins_dir.join(&entry.install_dir_rel));

        // 断言旧版 caller 已同步注销，resolve_plugin_storage_origin 精确返回新版单一 storage_origin 且无多源冲突
        let resolved_v2 = host.resolve_plugin_storage_origin(plugin_name).unwrap();
        assert_eq!(resolved_v2, expected_v2);
        assert_ne!(resolved_v2, origin_v1, "跨目录替换后应切换至新版目录的 storage_origin");

        host.shutdown().await;
    }

    #[tokio::test]
    async fn extension_review_uninstall_unloaded_locked_official_verified_plugin_purges_ed25519_data(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let runtime_dir = tmp.path().join("rt");
        let plugins_dir = tmp.path().join("plugins");
        let bundled_dir = tmp.path().join("bundled");
        let official_name = "zf.official.locked-purge";
        write_test_dynamic_plugin(&bundled_dir, official_name, Some(b"official-bin-v1"));

        let store = Arc::new(Store::open(&tmp.path().join("state.db")).unwrap());
        let secrets = SecretVault::new(tmp.path().join("secrets"));
        let opts = HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: Some(bundled_dir),
            autoload_dynamic_plugins: false,
        };
        let host = ZeroFlowZpfHost::boot_with_options(&runtime_dir, tmp.path(), opts, &[])
            .await
            .unwrap();
        host.attach_host_services(store.clone(), secrets.clone(), None);

        // 为已同步到 plugins_dir 的官方预置插件写入 plugins.lock.json（键为本地锁键而非 ed25519，trust_level = Verified）
        let installed_dir = plugins_dir.join(official_name);
        let lock_key = format!("zpk:bundled/{official_name}");
        let lock_file = zpf_installer::PluginsLockFile {
            lock_version: zpf_installer::LOCK_VERSION,
            plugins: BTreeMap::from([(
                lock_key.clone(),
                zpf_installer::LockedPluginEntry {
                    origin: lock_key.clone(),
                    name: official_name.to_string(),
                    version: "0.1.0".to_string(),
                    spec: lock_key.clone(),
                    resolved: lock_key.clone(),
                    integrity: None,
                    content_hash: zpf_installer::staging::compute_dir_blake3(&installed_dir)
                        .unwrap(),
                    loader: "native".to_string(),
                    trust_level: TrustLevel::Verified,
                    install_dir_rel: official_name.to_string(),
                    granted_permissions: toml::Table::new(),
                },
            )]),
        };
        lock_file
            .save(&plugins_dir.join("plugins.lock.json"))
            .unwrap();

        // 在 ZF_PUBLISHER（ed25519）命名空间下写入 SQLite 配置、KV 与 SecretVault 密钥
        let cfg_store = host.plugin_config_store().unwrap();
        let schema = serde_json::json!({
            "type": "object",
            "properties": {
                "api_key": { "type": "string", "x-secret": true },
                "endpoint": { "type": "string" }
            }
        });
        let mut cfg_in = serde_json::Map::new();
        cfg_in.insert("api_key".into(), serde_json::json!("ed25519-secret-val"));
        cfg_in.insert("endpoint".into(), serde_json::json!("https://official.test"));
        cfg_store
            .save_config(ZF_PUBLISHER, official_name, Some(&schema), &cfg_in)
            .unwrap();
        let pub_ns = plugin_namespace(ZF_PUBLISHER, official_name);
        store
            .plugin_kv_set(&pub_ns, "state", r#"{"ready":true}"#)
            .unwrap();

        // 模拟插件先 unload_plugin（清除活跃 caller）再 uninstall_plugin
        host.unload_plugin(official_name).await.unwrap();
        host.uninstall_plugin(official_name).await.unwrap();

        // 验证 ZF_PUBLISHER 命名空间下 SQLite 配置、KV 与 SecretVault 密钥全部零残留
        assert!(
            store
                .plugin_config_get(ZF_PUBLISHER, official_name)
                .unwrap()
                .is_none(),
            "ZF_PUBLISHER 命名空间下的 SQLite 配置应被彻底清理"
        );
        assert!(
            store.plugin_kv_list_prefix(&pub_ns, "").unwrap().is_empty(),
            "ZF_PUBLISHER 命名空间下的 KV 应被彻底清理"
        );
        assert!(
            secrets
                .list_keys_with_prefix(&secret_vault_prefix(&pub_ns))
                .unwrap()
                .is_empty(),
            "ZF_PUBLISHER 命名空间下的 SecretVault 密钥应被彻底清理"
        );

        host.shutdown().await;
    }

    #[tokio::test]
    async fn extension_review_waterfall_hook_rejects_non_object_json_when_initial_is_object() {
        let tmp = tempfile::tempdir().unwrap();
        let market_dir = tmp.path().join("market");
        let extra: [(&str, &'static StaticPlugin); 2] = [
            ("zf.test.ext.alpha", &TEST_EXT_ALPHA_STATIC),
            ("zf.test.ext.beta", &TEST_EXT_BETA_STATIC),
        ];
        let host = ZeroFlowZpfHost::boot_with_extra_plugins(
            tmp.path(),
            tmp.path(),
            &market_dir,
            &extra,
        )
        .await
        .unwrap();

        let (payload, warnings) = host
            .run_waterfall_hook(
                "prompt:transform",
                r#"{"prompt":"init","null_beta":true}"#,
            )
            .await;
        assert_eq!(
            warnings.len(),
            1,
            "输入为 JSON 对象而插件返回 null 时必须记录告警: {warnings:?}"
        );
        let parsed: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(
            parsed["prompt"], "init|alpha",
            "插件返回非对象 JSON 时必须保留上一个有效对象载荷"
        );

        host.shutdown().await;
    }

    #[test]
    fn extension_review_compute_plugin_storage_origin_unified_rules() {
        let dir = Path::new("/tmp/zf-test-plugins/demo");
        let expected_local = derive_local_origin(dir);

        let official_manifest = Manifest::parse(
            &format!(
                r#"
schema = 1
[plugin]
name = "zf.official.demo"
version = "1.0.0"
publisher = "{ZF_PUBLISHER}"
[runtime]
loader = "native"
"#
            ),
            "<test>",
        )
        .unwrap();

        let third_party_pub = "ed25519:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let third_party_manifest = Manifest::parse(
            &format!(
                r#"
schema = 1
[plugin]
name = "corp.signed-demo"
version = "1.0.0"
publisher = "{third_party_pub}"
[runtime]
loader = "js"
entry = "index.js"
"#
            ),
            "<test>",
        )
        .unwrap();

        // 1. Verified + ed25519 caller_origin -> 返回该 ed25519 publisher
        let custom_ed = third_party_pub;
        assert_eq!(
            compute_plugin_storage_origin(TrustLevel::Verified, custom_ed, &third_party_manifest, dir),
            custom_ed
        );
        // 2. Verified + 官方预置清单（即使 caller_origin 为 local:）-> 返回 ZF_PUBLISHER
        assert_eq!(
            compute_plugin_storage_origin(
                TrustLevel::Verified,
                &expected_local,
                &official_manifest,
                dir
            ),
            ZF_PUBLISHER
        );
        // 3. Verified + 第三方非 ed25519: caller_origin（如 TrustStore 验签的 npm:/zpk:）-> 统一回落 derive_local_origin(dir)
        assert_eq!(
            compute_plugin_storage_origin(
                TrustLevel::Verified,
                "zpk:https://example.test/signed.zpk",
                &third_party_manifest,
                dir
            ),
            expected_local
        );
        // 4. Community / Dev 即使传入 ed25519: 也统一返回 derive_local_origin(dir)
        assert_eq!(
            compute_plugin_storage_origin(TrustLevel::Community, custom_ed, &official_manifest, dir),
            expected_local
        );
        assert_eq!(
            compute_plugin_storage_origin(TrustLevel::Dev, custom_ed, &official_manifest, dir),
            expected_local
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn approved_js_engines_are_injected_into_the_embedded_loader() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let node = root.join("node");
        fs::write(
            &node,
            "#!/bin/sh\nprintf '%s' \"$1\" > \"$0.probe\"\nexit 1\n",
        )
        .unwrap();
        fs::set_permissions(&node, fs::Permissions::from_mode(0o700)).unwrap();
        let mut resolution = resolve_effective_security_policy(root, None).unwrap();
        resolution.policy.approved_js_engines = vec![node];
        let host = ZeroFlowZpfHost::boot_with_policy(
            root,
            root,
            HostBootOptions::default(),
            resolution,
            &[],
        )
        .await
        .unwrap();
        let src = root.join("source");
        write_runnable_js_plugin(&src, "demo.js-policy", "0.1.0");
        let result = host.install_plugin_from_dir(&src).await;
        host.shutdown().await;
        assert!(result.is_err(), "已批准引擎失败时不得回退到 PATH");
        assert_eq!(fs::read(root.join("node.probe")).unwrap(), b"--version");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn approved_js_engines_serialization_error_rejects_boot() {
        use std::os::unix::ffi::OsStringExt;
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mut resolution = resolve_effective_security_policy(root, None).unwrap();
        let bad = std::ffi::OsString::from_vec(vec![0xff]);
        resolution.policy.approved_js_engines = vec![root.join(bad).join("node")];
        let result = ZeroFlowZpfHost::boot_with_policy(
            root,
            root,
            HostBootOptions::default(),
            resolution,
            &[],
        )
        .await;
        if let Ok(host) = result {
            host.shutdown().await;
            panic!("引擎路径无法序列化时必须拒绝启动");
        }
    }

    #[test]
    fn approved_js_engines_survive_missing_sdk() {
        let tmp = tempfile::tempdir().unwrap();
        let approved = [tmp.path().join("node"), tmp.path().join("deno")];
        let cfg_toml = build_js_loader_config_toml(&approved, None).unwrap();
        let parsed = zpf_loader_js::options::JsLoaderConfig::parse(cfg_toml.as_bytes()).unwrap();
        assert_eq!(parsed.approved_js_engines, approved);
        assert!(parsed.extra_modules.is_empty());
    }

    #[test]
    fn detect_zeroflow_plugin_sdk_and_builds_valid_loader_toml() {
        let entry = detect_zeroflow_plugin_sdk_entry()
            .expect("工作区应能自动探测到 packages/zeroflow-plugin-sdk/src/index.mjs");
        assert!(entry.is_file());
        assert!(entry.ends_with("packages/zeroflow-plugin-sdk/src/index.mjs"));

        let cfg_toml = build_js_loader_config_toml(&[], Some(entry.clone()))
            .expect("应构造合法的 zpf.loader.js TOML");
        let parsed = zpf_loader_js::options::JsLoaderConfig::parse(cfg_toml.as_bytes())
            .expect("生成的 TOML 必须能被 zpf-loader-js 正常解析");
        let canon = zpf_loader_js::options::strip_windows_verbatim_prefix(
            &fs::canonicalize(&entry).unwrap(),
        );
        assert_eq!(parsed.extra_modules.get("@zeroflow/plugin-sdk"), Some(&canon));

        // 校验 Linux 安装包 ../lib/<product>/zeroflow-plugin-sdk/src/index.mjs 探测布局
        let tmp = tempfile::tempdir().unwrap();
        let fake_exe = tmp.path().join("usr/bin/zeroflow");
        fs::create_dir_all(fake_exe.parent().unwrap()).unwrap();
        fs::write(&fake_exe, b"").unwrap();
        let linux_sdk = tmp.path().join("usr/lib/ZeroFlow/zeroflow-plugin-sdk/src/index.mjs");
        fs::create_dir_all(linux_sdk.parent().unwrap()).unwrap();
        fs::write(&linux_sdk, "export {};\n").unwrap();
        assert_eq!(
            detect_zeroflow_plugin_sdk_entry_from_exe(&fake_exe),
            Some(linux_sdk)
        );
    }

    const TEST_UI_STATIC_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.test.ui.static"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"

[contracts]
"zeroflow.ui" = "^1.0"

[[provides]]
interface = "zeroflow.ui/ui-provider@1.0.0"
"#;

    struct TestStaticUiImpl;

    #[zpf_sdk::async_trait]
    impl zf_contracts::zeroflow_ui::ui_provider::UiProvider for TestStaticUiImpl {
        async fn list_ui_slots(
            &self,
        ) -> zpf_sdk::Result<
            zpf_codec::WitResult<
                Vec<zf_contracts::zeroflow_ui::ui_provider::UiSlotDescriptor>,
                String,
            >,
        > {
            use zf_contracts::zeroflow_ui::ui_provider::{UiLayer, UiSlotDescriptor, UiSlotKind};
            Ok(zpf_codec::WitResult::Ok(vec![
                UiSlotDescriptor {
                    slot_id: "summary-card".into(),
                    kind: UiSlotKind::NodeSummary,
                    layer: UiLayer::Declarative,
                    title: "节点摘要".into(),
                    icon: None,
                    entry_rel_path: None,
                    order: 1,
                },
                UiSlotDescriptor {
                    slot_id: "array-output".into(),
                    kind: UiSlotKind::MessageCard,
                    layer: UiLayer::Declarative,
                    title: "返回数组测试".into(),
                    icon: None,
                    entry_rel_path: None,
                    order: 2,
                },
                UiSlotDescriptor {
                    slot_id: "huge-output".into(),
                    kind: UiSlotKind::StatusbarItem,
                    layer: UiLayer::Declarative,
                    title: "超大输出测试".into(),
                    icon: None,
                    entry_rel_path: None,
                    order: 3,
                },
            ]))
        }

        async fn render_declarative(
            &self,
            slot_id: String,
            ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            match slot_id.as_str() {
                "summary-card" => Ok(zpf_codec::WitResult::Ok(format!(
                    r#"{{"ok":true,"ctx":{ctx_json}}}"#
                ))),
                "array-output" => Ok(zpf_codec::WitResult::Ok("[1,2,3]".into())),
                "huge-output" => Ok(zpf_codec::WitResult::Ok(format!(
                    r#"{{"pad":"{}"}}"#,
                    "x".repeat(MAX_UI_DECLARATIVE_JSON_BYTES + 16)
                ))),
                other => Ok(zpf_codec::WitResult::Err(format!("未知插槽 {other}"))),
            }
        }

        async fn invoke_action(
            &self,
            slot_id: String,
            action_id: String,
            payload_json: String,
            _ctx_json: String,
        ) -> zpf_sdk::Result<zpf_codec::WitResult<String, String>> {
            Ok(zpf_codec::WitResult::Ok(format!(
                r#"{{"slot":"{slot_id}","action":"{action_id}","payload":{payload_json}}}"#
            )))
        }
    }

    struct TestStaticUiPlugin {
        ctx: HostContext,
    }

    #[zpf_sdk::async_trait]
    impl Plugin for TestStaticUiPlugin {
        async fn init(ctx: &HostContext) -> zpf_sdk::Result<Self> {
            use zf_contracts::zeroflow_ui::ui_provider;
            ctx.register(ui_provider::INTERFACE, &ui_provider::register_attributes())?;
            Ok(Self { ctx: ctx.clone() })
        }

        async fn invoke(&self, call: Call) -> zpf_sdk::Result<Reply> {
            let server =
                zf_contracts::zeroflow_ui::ui_provider::serve_ui_provider(&self.ctx, TestStaticUiImpl);
            server.dispatch(call).await
        }
    }

    static TEST_STATIC_UI_PLUGIN: StaticPlugin =
        static_plugin::<TestStaticUiPlugin>(TEST_UI_STATIC_MANIFEST);

    #[tokio::test]
    async fn static_ui_provider_plugin_boot_sync_and_declarative_json_limits() {
        assert!(
            HOST_DRIVER_STATIC_MANIFEST.contains(r#""zeroflow.ui" = "^1.0""#),
            "HOST_DRIVER_STATIC_MANIFEST 必须声明 zeroflow.ui 契约"
        );
        assert!(
            HOST_DRIVER_STATIC_MANIFEST
                .contains(r#"interface = "zeroflow.ui/ui-provider@^1.0""#),
            "HOST_DRIVER_STATIC_MANIFEST 必须声明 zeroflow.ui/ui-provider@^1.0 依赖"
        );

        let tmp = tempfile::tempdir().unwrap();
        let market_dir = tmp.path().join("market");
        let extra: [(&str, &'static StaticPlugin); 1] =
            [("zf.test.ui.static", &TEST_STATIC_UI_PLUGIN)];
        let host = ZeroFlowZpfHost::boot_with_extra_plugins(
            tmp.path(),
            tmp.path(),
            &market_dir,
            &extra,
        )
        .await
        .unwrap();

        let slots = host.list_plugin_ui_slots(None);
        assert_eq!(slots.len(), 3, "静态 UI 插件启动期应自动同步 3 个插槽: {slots:?}");

        let ok_json = host
            .render_plugin_declarative_ui("zf.test.ui.static", "summary-card", r#"{"n":1}"#)
            .await
            .unwrap();
        assert!(ok_json.contains(r#""ok":true"#));

        // 返回非 JSON 对象（数组）必须拒收
        let arr_err = host
            .render_plugin_declarative_ui("zf.test.ui.static", "array-output", "{}")
            .await
            .unwrap_err()
            .to_string();
        assert!(arr_err.contains("JSON 对象"), "实际错误: {arr_err}");

        // 返回超过 MAX_UI_DECLARATIVE_JSON_BYTES（256 KiB）必须拒收
        let huge_err = host
            .render_plugin_declarative_ui("zf.test.ui.static", "huge-output", "{}")
            .await
            .unwrap_err()
            .to_string();
        assert!(huge_err.contains("超过上限"), "实际错误: {huge_err}");

        // invoke_plugin_ui_action 正常往返
        let act = host
            .invoke_plugin_ui_action("zf.test.ui.static", "summary-card", "ping", r#"{"v":2}"#, "{}")
            .await
            .unwrap();
        assert!(act.contains(r#""action":"ping""#));

        host.shutdown().await;
    }

    #[tokio::test]
    async fn ui_asset_slug_boundary_and_regular_file_check() {
        use zf_contracts::zeroflow_ui::ui_provider::{UiLayer, UiSlotDescriptor, UiSlotKind};
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let host = ZeroFlowZpfHost::boot_with_extra_plugins(root, root, &root.join("market"), &[])
            .await
            .unwrap();
        let boundary = "a".repeat(256);
        assert!(host.resolve_plugin_ui_asset(&boundary, "ui/index.html")
            .unwrap_err().to_string().contains("未找到已注册"));
        let slug = CORE_PLUGIN_NAMES[0];
        let slot = UiSlotDescriptor {
            slot_id: "panel".into(),
            kind: UiSlotKind::Sidebar,
            layer: UiLayer::Iframe,
            title: "面板".into(),
            icon: None,
            entry_rel_path: Some("ui/index.html".into()),
            order: 0,
        };
        fs::create_dir(root.join("ui")).unwrap();
        fs::write(root.join("ui/index.html"), "ok").unwrap();
        host.extension_hub.register_ui_slots(slug, vec![slot], Some(root.to_owned()));
        let slug = crate::plugin_slug(slug);
        assert_eq!(host.resolve_plugin_ui_asset(&slug, "ui/index.html").unwrap().bytes, b"ok");
        assert!(host.resolve_plugin_ui_asset(&"a".repeat(257), "ui/index.html")
            .unwrap_err().to_string().contains("非法插件 UI slug"));
        #[cfg(unix)]
        {
            // 套接字和管道一样必须在打开前拒绝，回归时也不会卡住测试进程。
            let _socket = std::os::unix::net::UnixListener::bind(root.join("ui/s")).unwrap();
            assert!(host.resolve_plugin_ui_asset(&slug, "ui/s")
                .unwrap_err().to_string().contains("不是普通文件"));
        }
        host.shutdown().await;
    }

    #[test]
    fn sanitize_csp_net_hosts_and_ui_asset_mime_mapping() {
        let raw_list: Vec<toml::Value> = vec![
            "api.atlassian.com",
            "api.atlassian.com", // 重复去重
            "API.Example.com",
            "api.example.com",
            "*.com",
            "https://*.net:443",
            "[:::]",
            "[0:0::1]:8080",
            "*.atlassian.net",
            "https://status.example.com:8443",
            "wss://realtime.example.com",
            "localhost:3000",
            "[::1]:8080",
            // 以下均为非法或 CSP 注入企图，必须剔除
            "",
            "*",
            "https://*",
            "'self'",
            "api.foo.com; script-src 'unsafe-inline'",
            "api.foo.com\r\nX-Evil: 1",
            "javascript:alert(1)",
            "data:text/html",
            "https://user:pass@evil.com",
            "https://evil.com/path",
            "example.com:0",
            "example.com:99999",
            "-bad.example.com",
        ]
        .into_iter()
        .map(|s| toml::Value::String(s.to_string()))
        .collect();

        assert_eq!(
            sanitize_csp_net_hosts(&raw_list),
            vec![
                "api.atlassian.com",
                "api.example.com",
                "[::1]:8080",
                "*.atlassian.net",
                "https://status.example.com:8443",
                "wss://realtime.example.com",
                "localhost:3000",
            ]
        );

        assert_eq!(ui_asset_content_type(Path::new("a.html")), "text/html; charset=utf-8");
        assert_eq!(ui_asset_content_type(Path::new("a.htm")), "text/html; charset=utf-8");
        assert_eq!(ui_asset_content_type(Path::new("a.js")), "text/javascript; charset=utf-8");
        assert_eq!(ui_asset_content_type(Path::new("a.mjs")), "text/javascript; charset=utf-8");
        assert_eq!(ui_asset_content_type(Path::new("a.css")), "text/css; charset=utf-8");
        assert_eq!(ui_asset_content_type(Path::new("a.json")), "application/json; charset=utf-8");
        assert_eq!(ui_asset_content_type(Path::new("a.svg")), "image/svg+xml");
        assert_eq!(ui_asset_content_type(Path::new("a.png")), "image/png");
        assert_eq!(ui_asset_content_type(Path::new("a.jpg")), "image/jpeg");
        assert_eq!(ui_asset_content_type(Path::new("a.jpeg")), "image/jpeg");
        assert_eq!(ui_asset_content_type(Path::new("a.webp")), "image/webp");
        assert_eq!(ui_asset_content_type(Path::new("a.woff2")), "font/woff2");
        assert_eq!(ui_asset_content_type(Path::new("a.wasm")), "application/wasm");
        assert_eq!(ui_asset_content_type(Path::new("a.bin")), "application/octet-stream");
    }
}

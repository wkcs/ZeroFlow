//! ZeroPluginFW 微内核嵌入宿主：
//! - 仅静态嵌入 3 个核心必须插件（`zf.hook.builtin` / `zf.vcs.git` / `zf.checker.builtin`，不可卸载）；
//! - 其余普通插件（全部运行时适配器、市场源、通知器与第三方扩展）全部通过 ZPF `DynamicFactory`
//!   从插件目录动态发现、热加载、热卸载与持久化状态管理，彻底解除 `crates/` 与具体运行时的静态耦合。

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use zf_contracts::contracts_dir;
use zf_contracts::zeroflow_channel::adapter::AdapterClient as ChannelAdapterClient;
use zf_contracts::zeroflow_checker::checker::{self, CheckerClient};
use zf_contracts::zeroflow_hook::interceptor::InterceptorClient;
use zf_contracts::zeroflow_market::registry_source::{self, RegistrySourceClient};
use zf_contracts::zeroflow_notifier::notifier::{self, Notification, NotifierClient};
use zf_contracts::zeroflow_runtime::adapter::{self, AdapterClient};
use zf_contracts::zeroflow_runtime::types::{EnvPair, RuntimeInfo, SlashCommandDescriptor};
use zf_contracts::zeroflow_vcs::vcs::VcsClient;
use zpf_contract_kernel::DirContractRegistry;
use zpf_kernel::boot::{artifact_path, Boot, DynamicFactory, HOST_TARGET};
use zpf_kernel::host::{HostCtx, PluginFactory};
use zpf_kernel::instance::Instance;
use zpf_kernel::kernel::{Kernel, PluginSpec, UnloadPolicy};
use zpf_kernel::manifest::{LoaderKind, Manifest};
use zpf_kernel::native::NativeFactory;
use zpf_sdk::prelude::*;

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

const HOST_DRIVER_STATIC_MANIFEST: &str = r#"
schema = 1

[plugin]
name = "zf.host.driver"
version = "0.1.0"
publisher = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"

[runtime]
loader = "native"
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

struct StaticFactoryAdapter(NativeFactory);

#[zpf_sdk::async_trait]
impl PluginFactory for StaticFactoryAdapter {
    async fn create(&self, host: HostCtx) -> zpf_kernel::error::Result<Arc<dyn Instance>> {
        self.0.create(host).await
    }
}

fn host_driver_spec() -> PluginSpec {
    let raw = format!(
        r#"schema = 1

[plugin]
name = "zf.host.driver"
version = "0.1.0"
publisher = "{ZF_PUBLISHER}"

[runtime]
loader = "native"

[contracts]
"zeroflow.hook" = "^1.0"
"zeroflow.vcs" = "^1.0"
"zeroflow.runtime" = "^2.0"
"zeroflow.market" = "^1.0"
"zeroflow.checker" = "^1.0"
"zeroflow.notifier" = "^1.0"
"zeroflow.channel" = "^1.0"

[[requires]]
interface = "zeroflow.hook/interceptor@^1.0"

[[requires]]
interface = "zeroflow.vcs/vcs@^1.0"

[[requires]]
interface = "zeroflow.runtime/adapter@^2.0"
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
"#
    );
    let manifest = Manifest::parse(&raw, "<zf.host.driver>").expect("内置驱动清单合法");
    let entry = zpf_sdk::abi::ZPluginEntry {
        size: HOST_DRIVER_STATIC.entry.size,
        abi_major: HOST_DRIVER_STATIC.entry.abi_major,
        abi_minor: HOST_DRIVER_STATIC.entry.abi_minor,
        _pad: HOST_DRIVER_STATIC.entry._pad,
        create: HOST_DRIVER_STATIC.entry.create,
    };
    PluginSpec::new(
        manifest,
        Arc::new(StaticFactoryAdapter(NativeFactory::new(entry, None))),
    )
}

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

/// 持久化在 `<plugins_dir>/plugins-state.json` 中的普通插件生命周期状态。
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

fn parse_dynamic_plugin_dir(plugin_dir: &Path) -> Result<DiscoveredDynamicPlugin> {
    let manifest_path = plugin_dir.join("zpf.toml");
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("读取插件清单 `{}` 失败", manifest_path.display()))?;
    let manifest = Manifest::parse(&raw, &manifest_path.display().to_string())
        .map_err(|e| anyhow::anyhow!("解析插件清单 `{}` 失败: {e}", manifest_path.display()))?;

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

    let (artifact_path_opt, artifact_error) = if manifest.runtime.loader == LoaderKind::Native {
        match manifest.native_artifact(HOST_TARGET) {
            Ok(rel) => match artifact_path(plugin_dir, rel) {
                Ok(abs) if abs.is_file() => (Some(abs), None),
                Ok(abs) => (
                    None,
                    Some(format!(
                        "当前平台 `{HOST_TARGET}` 动态库文件不存在: {}",
                        abs.display()
                    )),
                ),
                Err(e) => (None, Some(e.to_string())),
            },
            Err(e) => (None, Some(e.to_string())),
        }
    } else {
        (
            None,
            Some(format!(
                "当前宿主仅支持 native 动态库加载器，插件声明为 `{}`",
                manifest.runtime.loader.as_str()
            )),
        )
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

/// 扫描指定插件目录，列出所有包含合法 `zpf.toml` 的动态普通插件。
pub fn discover_dynamic_plugins(plugins_dir: &Path) -> Result<Vec<DiscoveredDynamicPlugin>> {
    if !plugins_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut entries: Vec<PathBuf> = fs::read_dir(plugins_dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();

    for dir in entries {
        if !dir.join("zpf.toml").is_file() {
            continue;
        }
        if let Ok(discovered) = parse_dynamic_plugin_dir(&dir) {
            if !is_core_plugin(&discovered.name) {
                out.push(discovered);
            }
        }
    }
    Ok(out)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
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
    kernel: Kernel,
    ctx: HostContext,
    runtime_dir: PathBuf,
    market_dir: PathBuf,
    plugins_dir: PathBuf,
    /// 静态插件清单元信息索引（核心 3 插件 + 测试注入的 extra_plugins）
    static_meta: BTreeMap<String, (String, String, BTreeMap<String, String>)>,
    /// 记录最近一次动态加载失败的插件错误原因，供 UI/CLI 展示诊断信息
    dynamic_errors: Mutex<BTreeMap<String, String>>,
    /// 宿主内置通知事件广播总线（与任何具体通知插件解耦）
    notify_tx: broadcast::Sender<Notification>,
}

impl ZeroFlowZpfHost {
    /// 启动内嵌 `zpf-kernel`（仅静态装载 3 个核心必须插件；动态目录隔离在 `runtime_dir/dynamic_plugins`）。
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

    /// 完整可配置启动入口：
    /// 1. 静态装载 3 个核心必须插件（`zf.hook.builtin` / `zf.vcs.git` / `zf.checker.builtin`）；
    /// 2. 按需同步预置动态普通插件目录到 `plugins_dir`；
    /// 3. 自动动态加载 `plugins_dir` 中所有未禁用（非 `disabled`）的普通插件。
    pub async fn boot_with_options(
        runtime_dir: &Path,
        workspace_dir: &Path,
        opts: HostBootOptions,
        extra_plugins: &[(&str, &'static StaticPlugin)],
    ) -> Result<Self> {
        let _guard = BOOT_LOCK.lock().await;
        *CAPTURED_CTX.lock().unwrap() = None;

        let market_dir = opts
            .market_dir
            .unwrap_or_else(|| runtime_dir.join("market"));
        let plugins_dir = opts
            .plugins_dir
            .unwrap_or_else(|| runtime_dir.join("dynamic_plugins"));
        fs::create_dir_all(&plugins_dir)?;

        // 同步预置动态普通插件目录（仅安装缺失且未被用户显式卸载移除的插件）
        if let Some(bundled_dir) = opts.bundled_plugins_dir.as_deref() {
            let _ = sync_bundled_dynamic_plugins(bundled_dir, &plugins_dir);
        }

        for (dir_name, pkg_name, wit_pkg, version) in [
            ("zeroflow-hook", "zeroflow.hook", "zeroflow:hook", "1.0.0"),
            ("zeroflow-vcs", "zeroflow.vcs", "zeroflow:vcs", "1.0.0"),
            ("zeroflow-runtime", "zeroflow.runtime", "zeroflow:runtime", "2.0.0"),
            ("zeroflow-market", "zeroflow.market", "zeroflow:market", "1.0.0"),
            ("zeroflow-checker", "zeroflow.checker", "zeroflow:checker", "1.0.0"),
            ("zeroflow-notifier", "zeroflow.notifier", "zeroflow:notifier", "1.0.0"),
            ("zeroflow-channel", "zeroflow.channel", "zeroflow:channel", "1.0.0"),
        ] {
            let pdir = runtime_dir.join("plugins").join(dir_name);
            fs::create_dir_all(&pdir)?;
            fs::write(
                pdir.join("zpf.toml"),
                format!(
                    "schema = 1\n\n[plugin]\nname = \"{pkg_name}\"\nversion = \"{version}\"\npublisher = \"{ZF_PUBLISHER}\"\n\n[runtime]\nloader = \"none\"\n\n[contract]\nwit_package = \"{wit_pkg}\"\n"
                ),
            )?;
        }

        let ws_escaped = workspace_dir.display().to_string().replace('\\', "/");
        let mut extra_plugin_lines = String::new();
        for (plugin_name, _) in extra_plugins {
            extra_plugin_lines.push_str(&format!(
                "\"{plugin_name}\" = {{ version = \"^0.1\", publisher = \"zeroflow\" }}\n"
            ));
        }

        let profile_path = runtime_dir.join("zpf.app.toml");
        let profile_toml = format!(
            r#"schema = 1

[app]
name = "zeroflow-host"
data_dir = "./.zpf"
workspace = "{ws_escaped}"

[publishers]
zeroflow = {{ key = "{ZF_PUBLISHER}", trust = "full" }}

[sources]
catalogs = ["dir:./plugins"]

[plugins]
"zeroflow.hook"       = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.vcs"        = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.runtime"    = {{ version = "^2.0", publisher = "zeroflow" }}
"zeroflow.market"     = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.checker"    = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.notifier"   = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.channel"    = {{ version = "^1.0", publisher = "zeroflow" }}
"zf.hook.builtin"     = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.vcs.git"          = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.checker.builtin"  = {{ version = "^0.1", publisher = "zeroflow" }}
{extra_plugin_lines}"#
        );
        fs::write(&profile_path, profile_toml)?;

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
        for (_, sp) in extra_plugins {
            if let Some((name, ver, desc, attrs)) = static_plugin_metadata(sp) {
                static_meta.insert(name, (ver, desc, attrs));
            }
        }

        let mut boot = Boot::new()
            .contracts(contracts)
            .static_plugin(&zf_hook_builtin::PLUGIN)
            .static_plugin(&zf_vcs_git::PLUGIN)
            .static_plugin(&zf_checker_builtin::PLUGIN);
        for (_, plugin) in extra_plugins {
            boot = boot.static_plugin(plugin);
        }
        let builder = boot
            .profile(&profile_path)
            .into_builder()
            .with_context(|| format!("加载 ZPF 应用配置 {} 失败", profile_path.display()))?
            .plugin(host_driver_spec());

        let kernel = builder.build().context("构建 ZeroFlow ZPF 内核图失败")?;
        kernel.start().await.context("启动 ZeroFlow ZPF 核心插件失败")?;

        let ctx = CAPTURED_CTX
            .lock()
            .unwrap()
            .take()
            .context("宿主驱动插件未能成功捕获 HostContext")?;
        drop(_guard);

        let (notify_tx, _) = broadcast::channel(256);
        let host = Self {
            kernel,
            ctx,
            runtime_dir: runtime_dir.to_path_buf(),
            market_dir,
            plugins_dir,
            static_meta,
            dynamic_errors: Mutex::new(BTreeMap::new()),
            notify_tx,
        };

        if opts.autoload_dynamic_plugins {
            host.autoload_enabled_dynamic_plugins().await;
        }

        Ok(host)
    }

    pub fn plugins_dir(&self) -> &Path {
        &self.plugins_dir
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
        fs::create_dir_all(&self.plugins_dir)?;
        let raw = serde_json::to_string_pretty(st)?;
        fs::write(self.state_file_path(), raw)?;
        Ok(())
    }

    /// 启动阶段自动加载 `plugins_dir` 中所有未被用户禁用的普通插件；单个插件加载失败不影响宿主启动。
    async fn autoload_enabled_dynamic_plugins(&self) {
        let st = self.load_state_file();
        let Ok(discovered) = discover_dynamic_plugins(&self.plugins_dir) else {
            return;
        };
        for item in discovered {
            if st.disabled.contains(&item.name) {
                continue;
            }
            if let Err(err) = self.install_discovered_into_kernel(&item).await {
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
    ) -> Result<()> {
        let Some(artifact) = discovered.artifact_path.as_ref() else {
            let reason = discovered
                .artifact_error
                .clone()
                .unwrap_or_else(|| format!("插件 `{}` 缺少当前平台 `{HOST_TARGET}` 动态库产物", discovered.name));
            bail!("{reason}");
        };
        let factory =
            DynamicFactory::load_with_policy(artifact, discovered.manifest.runtime.unload_safe)
                .map_err(|e| anyhow::anyhow!("加载动态库 `{}` 失败: {e}", artifact.display()))?
                .into_factory();
        let cfg_bytes = self.default_config_for_plugin(discovered);
        let mut spec = PluginSpec::new(discovered.manifest.clone(), factory);
        if !cfg_bytes.is_empty() {
            spec = spec.with_config(cfg_bytes.into());
        }
        self.kernel
            .install_spec(spec)
            .await
            .map_err(|e| anyhow::anyhow!("向 ZPF 内核安装插件 `{}` 失败: {e}", discovered.name))?;
        if let Ok(mut guard) = self.dynamic_errors.lock() {
            guard.remove(&discovered.name);
        }
        Ok(())
    }

    /// 运行期动态加载已安装在 `plugins_dir` 中的普通插件（支持对已卸载插件重新热加载）。
    pub async fn load_plugin(&self, name: &str) -> Result<PluginDescriptor> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("插件名称不能为空");
        }
        if is_core_plugin(trimmed) {
            bail!("核心必须插件 `{trimmed}` 已随宿主静态加载，无需手动动态加载");
        }
        if self.is_plugin_active_in_kernel(trimmed) {
            return self
                .list_plugins()
                .into_iter()
                .find(|p| p.name == trimmed)
                .with_context(|| format!("插件 `{trimmed}` 已处于运行状态"));
        }

        let discovered = discover_dynamic_plugins(&self.plugins_dir)?
            .into_iter()
            .find(|p| p.name == trimmed)
            .with_context(|| {
                format!(
                    "在插件目录 `{}` 中未找到普通插件 `{trimmed}`",
                    self.plugins_dir.display()
                )
            })?;

        self.install_discovered_into_kernel(&discovered).await?;

        let mut st = self.load_state_file();
        st.disabled.remove(trimmed);
        st.uninstalled.remove(trimmed);
        let _ = self.save_state_file(&st);

        self.list_plugins()
            .into_iter()
            .find(|p| p.name == trimmed)
            .with_context(|| format!("插件 `{trimmed}` 加载完成但未出现在插件列表中"))
    }

    /// 运行期动态卸载普通插件（核心必须插件硬性拒绝卸载；卸载后保留磁盘文件，可随时重新加载）。
    pub async fn unload_plugin(&self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("插件名称不能为空");
        }
        if is_core_plugin(trimmed) {
            bail!("核心必须插件 `{trimmed}` 为系统安全与运行底线组件，禁止卸载");
        }

        if self.is_plugin_active_in_kernel(trimmed) {
            self.kernel
                .unload(trimmed, UnloadPolicy::Block)
                .await
                .map_err(|e| anyhow::anyhow!("动态卸载插件 `{trimmed}` 失败: {e}"))?;
        }

        let mut st = self.load_state_file();
        st.disabled.insert(trimmed.to_string());
        self.save_state_file(&st)?;
        if let Ok(mut guard) = self.dynamic_errors.lock() {
            guard.remove(trimmed);
        }
        Ok(())
    }

    /// 从外部插件目录安装普通插件到 `plugins_dir` 并立即热加载。
    pub async fn install_plugin_from_dir(&self, source_dir: &Path) -> Result<PluginDescriptor> {
        let discovered = parse_dynamic_plugin_dir(source_dir)?;
        if is_core_plugin(&discovered.name) {
            bail!("`{}` 为核心必须插件保留名称，不可作为普通插件安装覆盖", discovered.name);
        }
        if discovered.artifact_path.is_none() {
            bail!(
                "{}",
                discovered
                    .artifact_error
                    .unwrap_or_else(|| format!("插件 `{}` 缺少当前平台 `{HOST_TARGET}` 动态库", discovered.name))
            );
        }

        // 若旧版本当前正在运行，先安全卸载再覆盖目录
        if self.is_plugin_active_in_kernel(&discovered.name) {
            self.kernel
                .unload(&discovered.name, UnloadPolicy::Block)
                .await
                .map_err(|e| anyhow::anyhow!("卸载旧版插件 `{}` 失败: {e}", discovered.name))?;
        }

        let target_dir = self.plugins_dir.join(&discovered.name);
        if target_dir.exists() {
            fs::remove_dir_all(&target_dir)?;
        }
        copy_dir_recursive(source_dir, &target_dir)?;

        let mut st = self.load_state_file();
        st.disabled.remove(&discovered.name);
        st.uninstalled.remove(&discovered.name);
        st.user_managed.insert(discovered.name.clone());
        self.save_state_file(&st)?;

        self.load_plugin(&discovered.name).await
    }

    /// 彻底移除普通插件（先热卸载，再删除插件目录并记录 `uninstalled` 避免自动重新同步）。
    pub async fn uninstall_plugin(&self, name: &str) -> Result<()> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            bail!("插件名称不能为空");
        }
        if is_core_plugin(trimmed) {
            bail!("核心必须插件 `{trimmed}` 禁止卸载或移除");
        }

        if self.is_plugin_active_in_kernel(trimmed) {
            self.kernel
                .unload(trimmed, UnloadPolicy::Block)
                .await
                .map_err(|e| anyhow::anyhow!("卸载插件 `{trimmed}` 失败: {e}"))?;
        }

        if let Ok(discovered) = discover_dynamic_plugins(&self.plugins_dir) {
            for item in discovered {
                if item.name == trimmed && item.dir.exists() {
                    let _ = fs::remove_dir_all(&item.dir);
                }
            }
        }
        let direct_dir = self.plugins_dir.join(trimmed);
        if direct_dir.exists() {
            let _ = fs::remove_dir_all(&direct_dir);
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

    fn is_plugin_active_in_kernel(&self, name: &str) -> bool {
        self.kernel
            .status()
            .into_iter()
            .any(|s| s.name == name && format!("{:?}", s.state) == "Active")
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
            .map_err(|e| anyhow::anyhow!("查找 Runtime `{runtime_id}` 失败（请确认对应运行时插件已动态加载）: {e}"))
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

    pub async fn probe_runtime_with_config(
        &self,
        runtime_id: &str,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        let client = self.runtime_adapter(runtime_id)?;
        client
            .probe_with_config(binary_path, env, InvokeOpts::default())
            .await
            .map_err(|e| anyhow::anyhow!("探测 Runtime `{runtime_id}` 失败: {e}"))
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
                out.push(info);
            }
        }
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// 汇总内核中全部已加载插件（含核心必须插件）与磁盘插件目录中已安装但未加载的普通插件。
    /// 元数据全部直接来自插件清单 `zpf.toml` 与 ZPF 注册表，零硬编码分类表。
    pub fn list_plugins(&self) -> Vec<PluginDescriptor> {
        let entries = self.kernel.registry().list();
        let statuses = self.kernel.status();
        let discovered_map: BTreeMap<String, DiscoveredDynamicPlugin> =
            discover_dynamic_plugins(&self.plugins_dir)
                .unwrap_or_default()
                .into_iter()
                .map(|d| (d.name.clone(), d))
                .collect();
        let dyn_errors = self
            .dynamic_errors
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let mut out: Vec<PluginDescriptor> = Vec::new();
        let mut seen_names: BTreeSet<String> = BTreeSet::new();

        for st in statuses {
            if st.name == "zf.host.driver" || st.name.starts_with("zeroflow.") {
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
            let is_loaded = state_str == "Active";
            out.push(PluginDescriptor {
                name: st.name.clone(),
                version,
                state: state_str,
                tier: if core { "core".into() } else { "normal".into() },
                removable: !core,
                loaded: is_loaded,
                source_dir: disc.map(|d| d.dir.display().to_string()),
                error: st.reason.or_else(|| dyn_errors.get(&st.name).cloned()),
                category,
                description,
                interfaces,
                attributes,
            });
        }

        // 补充磁盘中已安装但当前未加载（Unloaded 或加载失败）的普通插件
        for (name, disc) in discovered_map {
            if seen_names.contains(&name) {
                continue;
            }
            let err_msg = dyn_errors
                .get(&name)
                .cloned()
                .or_else(|| disc.artifact_error.clone());
            let state = if err_msg.is_some() {
                "Failed".to_string()
            } else {
                "Unloaded".to_string()
            };
            out.push(PluginDescriptor {
                name,
                version: disc.version,
                state,
                tier: "normal".into(),
                removable: true,
                loaded: false,
                source_dir: Some(disc.dir.display().to_string()),
                error: err_msg,
                category: disc.category,
                description: disc.description,
                interfaces: disc.interfaces,
                attributes: disc.attributes,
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
            .kernel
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

    pub async fn shutdown(self) {
        let _ = self.kernel.shutdown().await;
    }
}

fn load_state_file_from(path: &Path) -> DynamicPluginStateFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DynamicPluginStateFile>(&raw).ok())
        .unwrap_or_default()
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
    if !bundled_dir.is_dir() {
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
        // 预置包缺少当前平台动态库时跳过，避免覆盖用户目录中已有正常插件
        if item.artifact_path.is_none() {
            continue;
        }
        let target = plugins_dir.join(&item.name);
        if target.is_dir() {
            cleanup_stale_old_files(&target);
        }
        let needs_sync = if !target.is_dir() {
            true
        } else if parse_dynamic_plugin_dir(&target)
            .map(|cur| cur.artifact_path.is_none())
            .unwrap_or(true)
        {
            true
        } else {
            let src_fp = compute_plugin_dir_fingerprint(&item.dir)?;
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
    use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};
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

    #[tokio::test]
    async fn zpf_host_boots_minimal_three_core_plugins_and_protects_from_unload() {
        let dir = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(dir.path(), dir.path()).await.unwrap();

        // 核心启动态仅含 3 个核心必须插件，不预加载任何具体运行时插件
        let plugins = host.list_plugins();
        assert_eq!(plugins.len(), 3, "未安装动态插件时应仅含 3 个核心必须插件: {plugins:?}");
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
            flow_id: "flow-1".into(),
            node_id: "clarify".into(),
            step_id: None,
            agent_id: "analyst".into(),
            runtime_id: "test-runtime".into(),
            workspace_root: dir.path().display().to_string(),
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
}

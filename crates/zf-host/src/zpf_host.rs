//! ZeroPluginFW 微内核嵌入宿主：加载安全 Hook、VCS、全部官方 Runtime 及工作流市场插件。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use zf_contracts::contracts_dir;
use zf_contracts::zeroflow_checker::checker::{self, CheckerClient};
use zf_contracts::zeroflow_hook::interceptor::InterceptorClient;
use zf_contracts::zeroflow_market::registry_source::{self, RegistrySourceClient};
use zf_contracts::zeroflow_notifier::notifier::{self, NotifierClient};
use zf_contracts::zeroflow_runtime::adapter::{self, AdapterClient};
use zf_contracts::zeroflow_runtime::types::{EnvPair, RuntimeInfo, SlashCommandDescriptor};
use zf_contracts::zeroflow_vcs::vcs::VcsClient;
use zpf_contract_kernel::DirContractRegistry;
use zpf_kernel::boot::Boot;
use zpf_kernel::host::{HostCtx, PluginFactory};
use zpf_kernel::instance::Instance;
use zpf_kernel::kernel::{Kernel, PluginSpec};
use zpf_kernel::manifest::Manifest;
use zpf_kernel::native::NativeFactory;
use zpf_sdk::prelude::*;

pub const ZF_PUBLISHER: &str = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k";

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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginDescriptor {
    pub name: String,
    pub version: String,
    pub state: String,
    pub category: String,
    pub description: String,
    pub interfaces: Vec<String>,
    pub attributes: BTreeMap<String, String>,
}

pub struct ZeroFlowZpfHost {
    kernel: Kernel,
    ctx: HostContext,
}

impl ZeroFlowZpfHost {
    /// 启动内嵌 `zpf-kernel` 并装载全部官方核心插件。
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
        let _guard = BOOT_LOCK.lock().await;
        *CAPTURED_CTX.lock().unwrap() = None;

        for (dir_name, pkg_name, wit_pkg, version) in [
            ("zeroflow-hook", "zeroflow.hook", "zeroflow:hook", "1.0.0"),
            ("zeroflow-vcs", "zeroflow.vcs", "zeroflow:vcs", "1.0.0"),
            ("zeroflow-runtime", "zeroflow.runtime", "zeroflow:runtime", "2.0.0"),
            ("zeroflow-market", "zeroflow.market", "zeroflow:market", "1.0.0"),
            ("zeroflow-checker", "zeroflow.checker", "zeroflow:checker", "1.0.0"),
            ("zeroflow-notifier", "zeroflow.notifier", "zeroflow:notifier", "1.0.0"),
        ] {
            let pdir = runtime_dir.join("plugins").join(dir_name);
            std::fs::create_dir_all(&pdir)?;
            std::fs::write(
                pdir.join("zpf.toml"),
                format!(
                    "schema = 1\n\n[plugin]\nname = \"{pkg_name}\"\nversion = \"{version}\"\npublisher = \"{ZF_PUBLISHER}\"\n\n[runtime]\nloader = \"none\"\n\n[contract]\nwit_package = \"{wit_pkg}\"\n"
                ),
            )?;
        }

        let ws_escaped = workspace_dir.display().to_string().replace('\\', "/");
        let mkt_escaped = market_dir.display().to_string().replace('\\', "/");
        let git_mkt_escaped = runtime_dir
            .join("market-git")
            .display()
            .to_string()
            .replace('\\', "/");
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
"zf.hook.builtin"     = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.vcs.git"          = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.claude"     = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.codex"      = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.opencode"   = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.agy"        = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.qoder"      = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.codebuddy"  = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.pi"         = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.grok-build" = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.dsh"        = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.market.local"     = {{ version = "^0.1", publisher = "zeroflow", config = {{ catalog_dir = "{mkt_escaped}" }} }}
"zf.market.git"       = {{ version = "^0.1", publisher = "zeroflow", config = {{ cache_dir = "{git_mkt_escaped}" }} }}
"zf.checker.builtin"  = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.notifier.desktop" = {{ version = "^0.1", publisher = "zeroflow" }}
{extra_plugin_lines}"#
        );
        std::fs::write(&profile_path, profile_toml)?;

        let resolved_contracts_dir = {
            let candidate = contracts_dir();
            if candidate.join("zeroflow.wit").is_file() {
                candidate
            } else {
                let fallback = runtime_dir.join("contracts");
                std::fs::create_dir_all(&fallback)?;
                let wit_path = fallback.join("zeroflow.wit");
                let needs_write = std::fs::read_to_string(&wit_path)
                    .map(|cur| cur != zf_contracts::ZEROFLOW_WIT_SOURCE)
                    .unwrap_or(true);
                if needs_write {
                    std::fs::write(&wit_path, zf_contracts::ZEROFLOW_WIT_SOURCE)?;
                }
                fallback
            }
        };
        let contracts =
            Arc::new(DirContractRegistry::open(&resolved_contracts_dir).with_builtin_kernel());
        let mut boot = Boot::new()
            .contracts(contracts)
            .static_plugin(&zf_hook_builtin::PLUGIN)
            .static_plugin(&zf_vcs_git::PLUGIN)
            .static_plugin(&zf_runtime_claude::PLUGIN)
            .static_plugin(&zf_runtime_codex::PLUGIN)
            .static_plugin(&zf_runtime_opencode::PLUGIN)
            .static_plugin(&zf_runtime_agy::PLUGIN)
            .static_plugin(&zf_runtime_qoder::PLUGIN)
            .static_plugin(&zf_runtime_codebuddy::PLUGIN)
            .static_plugin(&zf_runtime_pi::PLUGIN)
            .static_plugin(&zf_runtime_grok_build::PLUGIN)
            .static_plugin(&zf_runtime_dsh::PLUGIN)
            .static_plugin(&zf_market_local::PLUGIN)
            .static_plugin(&zf_market_git::PLUGIN)
            .static_plugin(&zf_checker_builtin::PLUGIN)
            .static_plugin(&zf_notifier_desktop::PLUGIN);
        for (_, plugin) in extra_plugins {
            boot = boot.static_plugin(plugin);
        }
        let builder = boot
            .profile(&profile_path)
            .into_builder()
            .with_context(|| format!("加载 ZPF 应用配置 {} 失败", profile_path.display()))?
            .plugin(host_driver_spec());

        let kernel = builder.build().context("构建 ZeroFlow ZPF 内核图失败")?;
        kernel.start().await.context("启动 ZeroFlow ZPF 插件失败")?;

        let ctx = CAPTURED_CTX
            .lock()
            .unwrap()
            .take()
            .context("宿主驱动插件未能成功捕获 HostContext")?;
        Ok(Self { kernel, ctx })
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
            .map_err(|e| anyhow::anyhow!("查找 Runtime `{runtime_id}` 失败: {e}"))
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

    /// 从 ZPF 微内核真实枚举所有已加载插件及其暴露契约，与“运行时在线状态”解耦。
    pub fn list_plugins(&self) -> Vec<PluginDescriptor> {
        let entries = self.kernel.registry().list();
        let statuses = self.kernel.status();
        let mut out = Vec::new();
        for st in statuses {
            if st.name == "zf.host.driver" || st.name.starts_with("zeroflow.") {
                continue;
            }
            let matching: Vec<_> = entries
                .iter()
                .filter(|e| e.plugin.name == st.name)
                .collect();
            let version = matching
                .first()
                .map(|e| e.plugin.version.to_string())
                .unwrap_or_else(|| "0.1.0".into());
            let mut interfaces = Vec::new();
            let mut attributes = BTreeMap::new();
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
            let (category, description) = classify_plugin(&st.name);
            out.push(PluginDescriptor {
                name: st.name,
                version,
                state: format!("{:?}", st.state),
                category: category.to_string(),
                description: description.to_string(),
                interfaces,
                attributes,
            });
        }
        out.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.name.cmp(&b.name)));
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

    pub async fn shutdown(self) {
        let _ = self.kernel.shutdown().await;
    }
}

fn classify_plugin(name: &str) -> (&'static str, &'static str) {
    match name {
        "zf.runtime.claude" => (
            "runtime_adapter",
            "提供 Claude Code CLI 协议适配能力（需在「运行时」页面扫描并配置本机 CLI）",
        ),
        "zf.runtime.codex" => (
            "runtime_adapter",
            "提供 OpenAI Codex App-Server JSON-RPC 适配能力（需在「运行时」页面扫描就绪）",
        ),
        "zf.runtime.opencode" => (
            "runtime_adapter",
            "提供 OpenCode CLI 隔离适配能力（需本机安装 opencode CLI）",
        ),
        "zf.runtime.agy" => (
            "runtime_adapter",
            "提供 Google Antigravity CLI 流式适配能力（需本机安装 agy CLI）",
        ),
        "zf.runtime.qoder" => (
            "runtime_adapter",
            "提供 Qoder CLI ACP 适配能力（需本机安装 qodercli / qoderclicn）",
        ),
        "zf.runtime.codebuddy" => (
            "runtime_adapter",
            "提供腾讯 CodeBuddy CLI 流式适配能力（需本机安装 codebuddy CLI）",
        ),
        "zf.runtime.pi" => (
            "runtime_adapter",
            "提供 Pi Coding Agent RPC 适配能力（需本机安装 pi CLI）",
        ),
        "zf.runtime.grok-build" => (
            "runtime_adapter",
            "提供 xAI Grok Build CLI ACP 适配能力（需本机安装 grok CLI）",
        ),
        "zf.runtime.dsh" => (
            "runtime_adapter",
            "提供 DeepSeek Harness (dsh) ACP 适配能力（需本机安装 dsh CLI）",
        ),
        "zf.hook.builtin" => (
            "hook",
            "强制保护 .zeroflow 只读金库、禁用原生 Subagent/Ask 与交付守卫",
        ),
        "zf.vcs.git" => (
            "vcs",
            "Git Worktree 隔离租约与隐藏 Checkpoint Ref 版本管理",
        ),
        "zf.checker.builtin" => (
            "checker",
            "Markdown 结构校验、秘钥脱敏扫描与 PatchSet 合规核查",
        ),
        "zf.market.local" => (
            "market",
            "本地签名 .zfw 工作流包索引解析与校验安装",
        ),
        "zf.market.git" => (
            "market",
            "Git 远程签名 .zfw 工作流市场源同步与缓存",
        ),
        "zf.notifier.desktop" => (
            "notifier",
            "桌面通知事件总线与审批提醒推送",
        ),
        _ => ("extension", "ZeroPluginFW 扩展插件"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};

    #[tokio::test]
    async fn zpf_host_boots_all_runtimes_and_enforces_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(dir.path(), dir.path()).await.unwrap();

        let runtimes = host.probe_all_runtimes().await.unwrap();
        assert_eq!(runtimes.len(), 9);
        for expected in [
            "claude-code",
            "codex",
            "opencode",
            "agy",
            "qoder",
            "codebuddy",
            "pi",
            "grok-build",
            "dsh",
        ] {
            assert!(
                runtimes.iter().any(|r| r.id == expected),
                "缺少运行时 {expected}"
            );
        }
        assert!(!runtimes.iter().any(|r| r.id == "cursor"));
        assert_eq!(host.market_clients().unwrap().len(), 2);
        assert_eq!(host.checker_clients().unwrap().len(), 1);
        assert_eq!(host.notifier_clients().unwrap().len(), 1);

        // 实测 ZPF 调用 checker 与 notifier
        let sample_md = dir.path().join("sample.md");
        std::fs::write(&sample_md, "# 标题\n正文无秘钥\n").unwrap();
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

        let mut rx_note = zf_notifier_desktop::subscribe_notifications();
        let ntf = &host.notifier_clients().unwrap()[0];
        let ntf_res = ntf
            .send(
                zf_contracts::zeroflow_notifier::notifier::Notification {
                    kind: zf_contracts::zeroflow_notifier::notifier::NotifyKind::ReviewRequested,
                    flow_id: "flow-1".into(),
                    workspace_name: "ws".into(),
                    title: "需要评审".into(),
                    summary: "PRD 已就绪".into(),
                    action_id: Some("apr-1".into()),
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(ntf_res, zpf_codec::WitResult::Ok(())));
        assert_eq!(rx_note.recv().await.unwrap().flow_id, "flow-1");

        let hook = host.hook_client().unwrap();
        let hctx = HookContext {
            flow_id: "flow-1".into(),
            node_id: "clarify".into(),
            step_id: None,
            agent_id: "analyst".into(),
            runtime_id: "claude".into(),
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
}

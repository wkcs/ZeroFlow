//! ZeroPluginFW 微内核嵌入宿主：加载安全 Hook、VCS、5 大 Runtime 及工作流市场插件。

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use zf_contracts::contracts_dir;
use zf_contracts::zeroflow_checker::checker::{self, CheckerClient};
use zf_contracts::zeroflow_hook::interceptor::InterceptorClient;
use zf_contracts::zeroflow_market::registry_source::{self, RegistrySourceClient};
use zf_contracts::zeroflow_notifier::notifier::{self, NotifierClient};
use zf_contracts::zeroflow_runtime::adapter::{self, AdapterClient};
use zf_contracts::zeroflow_runtime::types::RuntimeInfo;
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
"zeroflow.runtime" = "^1.0"
"zeroflow.market" = "^1.0"
"zeroflow.checker" = "^1.0"
"zeroflow.notifier" = "^1.0"

[[requires]]
interface = "zeroflow.hook/interceptor@^1.0"

[[requires]]
interface = "zeroflow.vcs/vcs@^1.0"

[[requires]]
interface = "zeroflow.runtime/adapter@^1.0"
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
        let _guard = BOOT_LOCK.lock().await;
        *CAPTURED_CTX.lock().unwrap() = None;

        for (dir_name, pkg_name, wit_pkg) in [
            ("zeroflow-hook", "zeroflow.hook", "zeroflow:hook"),
            ("zeroflow-vcs", "zeroflow.vcs", "zeroflow:vcs"),
            ("zeroflow-runtime", "zeroflow.runtime", "zeroflow:runtime"),
            ("zeroflow-market", "zeroflow.market", "zeroflow:market"),
            ("zeroflow-checker", "zeroflow.checker", "zeroflow:checker"),
            ("zeroflow-notifier", "zeroflow.notifier", "zeroflow:notifier"),
        ] {
            let pdir = runtime_dir.join("plugins").join(dir_name);
            std::fs::create_dir_all(&pdir)?;
            std::fs::write(
                pdir.join("zpf.toml"),
                format!(
                    "schema = 1\n\n[plugin]\nname = \"{pkg_name}\"\nversion = \"1.0.0\"\npublisher = \"{ZF_PUBLISHER}\"\n\n[runtime]\nloader = \"none\"\n\n[contract]\nwit_package = \"{wit_pkg}\"\n"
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
"zeroflow.runtime"    = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.market"     = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.checker"    = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.notifier"   = {{ version = "^1.0", publisher = "zeroflow" }}
"zf.hook.builtin"     = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.vcs.git"          = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.zero"     = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.claude"   = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.codex"    = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.opencode" = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.runtime.cursor"   = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.market.local"     = {{ version = "^0.1", publisher = "zeroflow", config = {{ catalog_dir = "{mkt_escaped}" }} }}
"zf.market.git"       = {{ version = "^0.1", publisher = "zeroflow", config = {{ cache_dir = "{git_mkt_escaped}" }} }}
"zf.checker.builtin"  = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.notifier.desktop" = {{ version = "^0.1", publisher = "zeroflow" }}
"#
        );
        std::fs::write(&profile_path, profile_toml)?;

        let contracts = Arc::new(DirContractRegistry::open(&contracts_dir()).with_builtin_kernel());
        let builder = Boot::new()
            .contracts(contracts)
            .static_plugin(&zf_hook_builtin::PLUGIN)
            .static_plugin(&zf_vcs_git::PLUGIN)
            .static_plugin(&zf_runtime_zero::PLUGIN)
            .static_plugin(&zf_runtime_claude::PLUGIN)
            .static_plugin(&zf_runtime_codex::PLUGIN)
            .static_plugin(&zf_runtime_opencode::PLUGIN)
            .static_plugin(&zf_runtime_cursor::PLUGIN)
            .static_plugin(&zf_market_local::PLUGIN)
            .static_plugin(&zf_market_git::PLUGIN)
            .static_plugin(&zf_checker_builtin::PLUGIN)
            .static_plugin(&zf_notifier_desktop::PLUGIN)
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

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};

    #[tokio::test]
    async fn zpf_host_boots_all_five_runtimes_and_enforces_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(dir.path(), dir.path()).await.unwrap();

        let runtimes = host.probe_all_runtimes().await.unwrap();
        assert_eq!(runtimes.len(), 5);
        let zero = runtimes.iter().find(|r| r.id == "zero").unwrap();
        assert!(zero.authenticated);
        assert!(runtimes.iter().any(|r| r.id == "claude-code"));
        assert!(runtimes.iter().any(|r| r.id == "codex"));
        assert!(runtimes.iter().any(|r| r.id == "opencode"));
        assert!(runtimes.iter().any(|r| r.id == "cursor"));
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

//! ZeroPluginFW 微内核嵌入宿主：加载内置安全 Hook 与 Git VCS 插件并提供强类型客户端。

use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use zf_contracts::contracts_dir;
use zf_contracts::zeroflow_hook::interceptor::InterceptorClient;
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

[[requires]]
interface = "zeroflow.hook/interceptor@^1.0"

[[requires]]
interface = "zeroflow.vcs/vcs@^1.0"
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
    /// 启动内嵌 `zpf-kernel` 并装载内置安全 Hook 与 VCS 插件。
    pub async fn boot(runtime_dir: &Path, workspace_dir: &Path) -> Result<Self> {
        let _guard = BOOT_LOCK.lock().await;
        *CAPTURED_CTX.lock().unwrap() = None;

        for (dir_name, pkg_name, wit_pkg) in [
            ("zeroflow-hook", "zeroflow.hook", "zeroflow:hook"),
            ("zeroflow-vcs", "zeroflow.vcs", "zeroflow:vcs"),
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
"zeroflow.hook"    = {{ version = "^1.0", publisher = "zeroflow" }}
"zeroflow.vcs"     = {{ version = "^1.0", publisher = "zeroflow" }}
"zf.hook.builtin"  = {{ version = "^0.1", publisher = "zeroflow" }}
"zf.vcs.git"       = {{ version = "^0.1", publisher = "zeroflow" }}
"#
        );
        std::fs::write(&profile_path, profile_toml)?;

        let contracts = Arc::new(DirContractRegistry::open(&contracts_dir()).with_builtin_kernel());
        let builder = Boot::new()
            .contracts(contracts)
            .static_plugin(&zf_hook_builtin::PLUGIN)
            .static_plugin(&zf_vcs_git::PLUGIN)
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

    pub async fn shutdown(self) {
        let _ = self.kernel.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_hook::types::{HookContext, HookDecision, ToolInvocation};

    #[tokio::test]
    async fn zpf_host_boots_and_enforces_builtin_hooks() {
        let dir = tempfile::tempdir().unwrap();
        let host = ZeroFlowZpfHost::boot(dir.path(), dir.path()).await.unwrap();
        let hook = host.hook_client().unwrap();

        let hctx = HookContext {
            flow_id: "flow-1".into(),
            node_id: "clarify".into(),
            step_id: None,
            agent_id: "analyst".into(),
            runtime_id: "claude".into(),
            workspace_root: dir.path().display().to_string(),
        };

        // 1. 禁止原生 Task / AskUserQuestion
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

        // 2. 拦截直写 .zeroflow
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

        // 3. 允许普通文件写入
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

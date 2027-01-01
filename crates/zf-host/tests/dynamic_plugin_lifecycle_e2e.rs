//! 真实动态库（`cdylib`）端到端热加载与热卸载集成测试。
//!
//! 当工作区 `target/zf-plugins/` 中存在已构建的普通插件动态库（由 `node scripts/build-plugins.mjs` 生成）时，
//! 完整验证：
//! 1. `zf-host` 未静态依赖任何运行时/市场/通知插件，默认仅加载 3 个核心必须插件；
//! 2. 运行期通过 `install_plugin_from_dir` 动态加载真实 `cdylib` 运行时插件（`zf.runtime.claude`）；
//! 3. `runtime_adapter("claude-code")` 与 `probe_all_runtimes()` 立即生效；
//! 4. 运行期通过 `unload_plugin` 热卸载后立即从内核消失且状态持久化为 `Unloaded`；
//! 5. 再次通过 `load_plugin` 可重新热加载生效；
//! 6. 3 个核心必须插件（`zf.hook.builtin` / `zf.vcs.git` / `zf.checker.builtin`）严禁卸载与移除。

use std::path::PathBuf;

use zf_host::{HostBootOptions, SecurityPolicyResolution, ZeroFlowZpfHost, CORE_PLUGIN_NAMES};
use zpf_kernel::security::SecurityPolicy;

fn dev_policy_resolution() -> SecurityPolicyResolution {
    SecurityPolicyResolution {
        policy: SecurityPolicy::dev_default(),
        locked_by_policy: false,
        lock_reason: None,
        system_policy_path: None,
        warnings: Vec::new(),
    }
}

fn repo_built_plugins_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root")
        .join("target")
        .join("zf-plugins")
}

#[tokio::test]
async fn dynamic_runtime_plugin_hot_load_unload_and_persistence_e2e() {
    let built_dir = repo_built_plugins_dir();
    let claude_pkg = built_dir.join("zf.runtime.claude");
    if !claude_pkg.join("zpf.toml").is_file() {
        eprintln!(
            "跳过真实 cdylib 集成测试（请先运行 `node scripts/build-plugins.mjs --plugins zf-runtime-claude`）"
        );
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let runtime_dir = tmp.path().join("zpf_rt");
    let plugins_dir = tmp.path().join("plugins");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    std::fs::create_dir_all(&plugins_dir).unwrap();

    // 1. 干净宿主启动：仅含 3 个核心必须插件，0 个运行时插件
    // 注意：测试未签名本地 `cdylib` 需显式启用 `dev` 模式；`permissive`/`strict` 默认硬拒未签名 `native`。
    let host = ZeroFlowZpfHost::boot_with_policy(
        &runtime_dir,
        tmp.path(),
        HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        },
        dev_policy_resolution(),
        &[],
    )
    .await
    .unwrap();

    assert_eq!(host.list_plugins().len(), 3);
    assert!(host.runtime_adapter("claude-code").is_err());

    // 2. 运行期热安装并加载动态运行时插件 cdylib
    let installed = host.install_plugin_from_dir(&claude_pkg).await.unwrap();
    assert_eq!(installed.name, "zf.runtime.claude");
    assert_eq!(installed.tier, "normal");
    assert!(installed.removable);
    assert!(installed.loaded);
    assert_eq!(installed.state, "Active");
    assert_eq!(installed.category, "runtime_adapter");

    // 立刻可通过 ZPF 契约查找并探测该运行时
    assert!(host.runtime_adapter("claude-code").is_ok());
    let runtimes = host.probe_all_runtimes().await.unwrap();
    assert_eq!(runtimes.len(), 1);
    assert_eq!(runtimes[0].id, "claude-code");

    // 3. 运行期热卸载：立即不可查，但仍保留在列表中呈 Unloaded 状态
    host.unload_plugin("zf.runtime.claude").await.unwrap();
    assert!(host.runtime_adapter("claude-code").is_err());
    assert!(host.probe_all_runtimes().await.unwrap().is_empty());
    let after_unload = host
        .list_plugins()
        .into_iter()
        .find(|p| p.name == "zf.runtime.claude")
        .expect("卸载后应保留已安装记录");
    assert!(!after_unload.loaded);
    assert_eq!(after_unload.state, "Unloaded");

    // 4. 重启宿主验证持久化卸载态：应保持 Unloaded 不自动加载
    host.shutdown().await;
    let host2 = ZeroFlowZpfHost::boot_with_policy(
        &runtime_dir,
        tmp.path(),
        HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        },
        dev_policy_resolution(),
        &[],
    )
    .await
    .unwrap();
    assert!(host2.runtime_adapter("claude-code").is_err());

    // 5. 运行期重新热加载，立即恢复可用
    let reloaded = host2.load_plugin("zf.runtime.claude").await.unwrap();
    assert!(reloaded.loaded);
    assert_eq!(reloaded.state, "Active");
    assert!(host2.runtime_adapter("claude-code").is_ok());

    // 6. 彻底移除普通插件，并确认核心必须插件无法卸载或移除
    host2.uninstall_plugin("zf.runtime.claude").await.unwrap();
    assert!(host2.runtime_adapter("claude-code").is_err());
    assert!(!host2.list_plugins().iter().any(|p| p.name == "zf.runtime.claude"));

    for core in CORE_PLUGIN_NAMES {
        assert!(host2.unload_plugin(core).await.is_err());
        assert!(host2.uninstall_plugin(core).await.is_err());
    }

    host2.shutdown().await;
}

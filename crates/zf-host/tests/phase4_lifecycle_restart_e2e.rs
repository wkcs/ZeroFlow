//! 验证免构建社区插件在初始化时可回调宿主，并在完整重启后恢复数据与侧栏。

use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Map, Value};
use zf_host::{
    plugin_namespace, HostBootOptions, InstallPluginOutcome, InstallPluginRequest, ZeroFlowZpfHost,
};
use zf_store::Store;
use zf_vault::SecretVault;

const PLUGIN: &str = "@community/restart-probe";
const TOKEN: &str = "restart-probe-test-value";

fn write_plugin(dir: &Path) {
    fs::create_dir_all(dir).expect("创建插件目录失败");
    let package = json!({
        "name": PLUGIN,
        "version": "1.0.0",
        "main": "./index.mjs",
        "zeroflow": {
            "loader": "js",
            "provides": [
                "zeroflow.extension/extension@1.0.0",
                "zeroflow.ui/ui-provider@1.0.0"
            ],
            "requires": ["zeroflow.host/host-api@^1.0"],
            "permissions": {"secrets": ["api_token"]}
        }
    });
    fs::write(dir.join("package.json"), package.to_string()).expect("写入插件清单失败");
    let entry = r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin(async (ctx) => {
  const initialProject = ctx.config().project;
  const previous = await ctx.storage.get("boot_count");
  const next = (previous ?? 0) + 1;
  await ctx.storage.set("boot_count", next);

  ctx.settingsSchema({
    type: "object",
    properties: {
      project: { type: "string" },
      api_token: { type: "string", "x-secret": true },
    },
  });
  ctx.tool("inspect", { description: "核对重启后的插件状态" }, async () => {
    const config = ctx.config();
    const token = await ctx.secrets.get("api_token");
    // 仅返回长度和校验值，避免工具输出携带密钥明文。
    let checksum = 0x811c9dc5;
    for (const byte of new TextEncoder().encode(token)) {
      checksum = Math.imul(checksum ^ byte, 0x01000193) >>> 0;
    }
    return {
      previous,
      boot_count: await ctx.storage.get("boot_count"),
      initial_project: initialProject,
      project: config.project,
      token_is_vault_ref: typeof config.api_token === "string" &&
        config.api_token.startsWith("vault:plugin:") && config.api_token.endsWith(":api_token"),
      token_length: token?.length,
      token_checksum: checksum,
    };
  });
  ctx.uiSlot("boots", {
    kind: "sidebar",
    layer: "declarative",
    title: "启动记录",
    render: () => ({
      version: 1,
      blocks: [{ type: "metrics", items: [{ label: "启动次数", value: String(next) }] }],
    }),
  });
});
"#;
    fs::write(dir.join("index.mjs"), entry).expect("写入插件入口失败");
}

#[tokio::test]
async fn init_storage_and_autoload_restore_plugin_state_after_restart() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let root = tmp.path();
    let src = root.join("source");
    write_plugin(&src);
    let runtime = root.join("runtime");
    let options = HostBootOptions {
        plugins_dir: Some(root.join("plugins")),
        autoload_dynamic_plugins: false,
        ..Default::default()
    };
    let store = Arc::new(Store::open(&root.join("zeroflow.db")).expect("打开 SQLite 失败"));
    let vault = SecretVault::new(root.join("secrets"));

    let host1 = ZeroFlowZpfHost::boot_with_options(&runtime, root, options.clone(), &[])
        .await
        .expect("首次启动宿主失败");
    host1.attach_host_services(store.clone(), vault.clone(), None);
    let installed = host1
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            approve_permissions: true,
            ..Default::default()
        })
        .await
        .expect("安装插件失败");
    assert!(
        matches!(installed, InstallPluginOutcome::Installed { ref plugin, .. }
            if plugin.name == PLUGIN && plugin.loaded && plugin.state == "Active"),
        "插件安装后应立即激活，实际为 {installed:?}"
    );

    // 在任何工具调用之前直接检查 SQLite，确认首次写入发生在初始化期间。
    let origin = host1
        .resolve_plugin_storage_origin(PLUGIN)
        .expect("解析插件来源失败");
    let namespace = plugin_namespace(&origin, PLUGIN);
    let boot_count = || {
        store
            .plugin_kv_get(&namespace, "boot_count")
            .expect("读取启动次数失败")
    };
    assert_eq!(boot_count().as_deref(), Some("1"));
    let schema = host1
        .extension_hub()
        .get_settings_schema(PLUGIN)
        .expect("插件应已注册配置模式");
    let schema: Value = serde_json::from_str(&schema).expect("解析配置模式失败");
    assert_eq!(schema["properties"]["api_token"]["x-secret"], true);
    let values = Map::from_iter([
        ("project".into(), json!("重启验收")),
        ("api_token".into(), json!(TOKEN)),
    ]);
    host1
        .plugin_config_store()
        .expect("宿主应已挂载配置存储")
        .save_config(&origin, PLUGIN, Some(&schema), &values)
        .expect("保存插件配置失败");
    host1.shutdown().await;

    // 复用磁盘和服务，完全重建宿主。仅由自动加载恢复插件及配置。
    let host2 = ZeroFlowZpfHost::boot_with_options(&runtime, root, options, &[])
        .await
        .expect("重启宿主失败");
    host2.attach_host_services(store.clone(), vault, None);
    assert!(host2.extension_hub().snapshot_plugin(PLUGIN).is_none());
    host2.autoload_enabled_dynamic_plugins().await;
    let plugin = host2
        .list_plugins()
        .into_iter()
        .find(|p| p.name == PLUGIN)
        .expect("重启后应发现已安装插件");
    assert!(
        plugin.loaded && plugin.state == "Active",
        "插件未恢复激活状态，实际为 {plugin:?}"
    );
    assert_eq!(
        host2
            .resolve_plugin_storage_origin(PLUGIN)
            .expect("重启后解析插件来源失败"),
        origin
    );
    assert_eq!(boot_count().as_deref(), Some("2"));

    let raw = host2
        .execute_plugin_tool("community_restart_probe__inspect", "{}", "{}")
        .await
        .expect("重启后调用插件工具失败");
    assert!(!raw.contains(TOKEN), "工具输出泄露密钥明文");
    let state: Value = serde_json::from_str(&raw).expect("解析工具返回值失败");
    let checksum = TOKEN.bytes().fold(0x811c9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x01000193)
    });
    assert_eq!(state["previous"], 1);
    assert_eq!(state["boot_count"], 2);
    assert_eq!(state["token_length"], TOKEN.len());
    assert_eq!(state["token_checksum"], checksum);
    assert_eq!(
        state["initial_project"], "重启验收",
        "调用 setup 时配置应已恢复"
    );
    assert_eq!(state["project"], "重启验收", "自动加载应恢复非敏感配置");
    assert_eq!(
        state["token_is_vault_ref"], true,
        "敏感配置应仅提供保险箱引用"
    );

    let slots = host2.list_plugin_ui_slots(Some("sidebar"));
    assert_eq!(slots.len(), 1);
    assert_eq!(slots[0].plugin_name, PLUGIN);
    assert_eq!(slots[0].slot_id, "boots");
    assert_eq!(slots[0].layer, "declarative");
    let rendered = host2
        .render_plugin_declarative_ui(PLUGIN, &slots[0].slot_id, "{}")
        .await
        .expect("重启后渲染侧栏失败");
    let ui: Value = serde_json::from_str(&rendered).expect("解析侧栏内容失败");
    assert_eq!(
        ui["blocks"][0],
        json!({"type": "metrics", "items": [{"label": "启动次数", "value": "2"}]})
    );
    host2.shutdown().await;
}

//! ZeroFlow v9.0 Phase 4 Task 1 端到端集成测试：
//! 验证免构建社区 JS 插件通过 `@zeroflow/plugin-sdk` 声明 L1 声明式 UI 插槽与 L2 隔离 iframe 插槽，
//! 并打通宿主 `list_plugin_ui_slots`、`render_plugin_declarative_ui`、`invoke_plugin_ui_action`、
//! `resolve_plugin_ui_asset`（含路径穿越/符号链接逃逸拦截与 CSP 网络白名单清洗）以及卸载清理全链路。

use std::fs;
use std::path::Path;

use serde_json::{json, Value};
use zf_host::{
    HostBootOptions, InstallPluginOutcome, InstallPluginRequest, SecurityPolicyResolution,
    ZeroFlowZpfHost,
};
use zpf_kernel::security::SecurityPolicy;

const UI_PLUGIN_NAME: &str = "@community/ui-workbench";
const UI_PLUGIN_SLUG: &str = "community_ui_workbench";
const PURE_UI_PLUGIN_NAME: &str = "@community/pure-ui-badge";

fn policy_resolution(policy: SecurityPolicy) -> SecurityPolicyResolution {
    SecurityPolicyResolution {
        policy,
        locked_by_policy: false,
        lock_reason: None,
        system_policy_path: None,
        warnings: Vec::new(),
    }
}

/// 写入混合全栈 UI 社区 JS 插件：同时提供 L1 声明式 `sidebar`、L2 `drawer-tab` iframe（含 `ui/dist/*`）与 1 个 tool。
fn write_ui_workbench_plugin(dir: &Path) {
    fs::create_dir_all(dir.join("ui").join("dist")).expect("创建插件 ui/dist 目录失败");

    let package_json = format!(
        r#"{{
  "name": "{UI_PLUGIN_NAME}",
  "version": "1.0.0",
  "description": "免构建 Phase 4 UI 扩展测试插件",
  "main": "./index.mjs",
  "zeroflow": {{
    "displayName": "UI 工作台测试插件",
    "loader": "js",
    "provides": [
      "zeroflow.extension/extension@1.0.0",
      "zeroflow.ui/ui-provider@1.0.0"
    ],
    "permissions": {{
      "net": [
        "api.atlassian.com",
        "https://status.example.com:8443",
        "evil.com; script-src 'unsafe-inline'",
        "javascript:alert(1)",
        "*"
      ]
    }}
  }}
}}"#
    );
    fs::write(dir.join("package.json"), package_json).expect("写入 package.json 失败");

    let entry_js = r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin((ctx) => {
  let ticketCount = 2;
  let lastAction = "none";

  ctx.tool(
    "ping",
    { description: "验证与 zeroflow.extension 扩展并存" },
    async (args) => ({ pong: args.msg ?? "ok" }),
  );

  // L1 声明式 sidebar 插槽（分离 handlers 写法）
  ctx.uiSlot(
    "jira-board",
    {
      kind: "sidebar",
      layer: "declarative",
      title: "Jira 看板",
      icon: "kanban",
      order: 10,
    },
    {
      async render(uiCtx) {
        return {
          version: 1,
          title: "Jira 看板",
          workspace_id: uiCtx.workspace_id ?? null,
          ticket_count: ticketCount,
          last_action: lastAction,
          blocks: [
            { type: "metrics", items: [{ label: "待办工单", value: String(ticketCount) }] },
            { type: "actions", items: [{ action_id: "add_ticket", label: "添加工单", payload: { delta: 3 } }] },
          ],
        };
      },
      async onAction(actionId, payload, uiCtx) {
        lastAction = `${actionId}:${payload.delta ?? 0}`;
        ticketCount += Number(payload.delta ?? 1);
        return {
          ok: true,
          action: actionId,
          ticket_count: ticketCount,
          flow_id: uiCtx.flow_id ?? null,
        };
      },
    },
  );

  // L2 隔离 iframe drawer-tab 插槽（spec 内联 onAction 写法 + entry 别名）
  ctx.uiSlot("live-graph", {
    kind: "drawer-tab",
    layer: "iframe",
    title: "实时拓扑图",
    icon: "network",
    entry: "ui/dist/index.html",
    order: 20,
    async onAction(actionId, payload, uiCtx) {
      return {
        layer: "iframe",
        action: actionId,
        node: payload.node ?? "root",
        workspace_id: uiCtx.workspace_id ?? null,
      };
    },
  });
});
"#;
    fs::write(dir.join("index.mjs"), entry_js).expect("写入 index.mjs 失败");

    fs::write(
        dir.join("ui/dist/index.html"),
        "<!doctype html><html><head><link rel=\"stylesheet\" href=\"./style.css\"></head><body><script type=\"module\" src=\"./app.js\"></script></body></html>",
    )
    .expect("写入 ui/dist/index.html 失败");
    fs::write(
        dir.join("ui/dist/app.js"),
        "console.log('zeroflow-l2-ui-ready');",
    )
    .expect("写入 ui/dist/app.js 失败");
    fs::write(dir.join("ui/dist/style.css"), "body { margin: 0; }")
        .expect("写入 ui/dist/style.css 失败");
}

/// 写入纯 UI 社区 JS 插件：仅声明 `zeroflow.ui/ui-provider@1.0.0`（不声明 `zeroflow.extension`）。
fn write_pure_ui_plugin(dir: &Path) {
    fs::create_dir_all(dir).expect("创建纯 UI 插件目录失败");
    let package_json = format!(
        r#"{{
  "name": "{PURE_UI_PLUGIN_NAME}",
  "version": "1.0.0",
  "description": "纯 L1 状态栏 UI 插件",
  "main": "./index.mjs",
  "zeroflow": {{
    "loader": "js",
    "provides": ["zeroflow.ui/ui-provider@1.0.0"]
  }}
}}"#
    );
    fs::write(dir.join("package.json"), package_json).expect("写入纯 UI package.json 失败");

    let entry_js = r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin((ctx) => {
  ctx.uiSlot("status-badge", {
    kind: "statusbar-item",
    layer: "declarative",
    title: "健康状态",
    order: 5,
    render: (uiCtx) => ({
      status: "ok",
      label: `在线(${uiCtx.scope ?? "global"})`,
    }),
  });
});
"#;
    fs::write(dir.join("index.mjs"), entry_js).expect("写入纯 UI index.mjs 失败");
}

#[tokio::test]
async fn zero_build_js_ui_plugin_e2e_covers_l1_l2_actions_assets_security_and_uninstall() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let plugin_src = tmp.path().join("src_ui_workbench");
    let pure_ui_src = tmp.path().join("src_pure_ui");
    let outside_secret = tmp.path().join("outside_secret.txt");
    fs::write(&outside_secret, "TOP_SECRET_OUTSIDE_PLUGIN").expect("写入外部敏感文件失败");

    write_ui_workbench_plugin(&plugin_src);
    write_pure_ui_plugin(&pure_ui_src);

    let host = ZeroFlowZpfHost::boot_with_policy(
        &runtime_dir,
        tmp.path(),
        HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        },
        policy_resolution(SecurityPolicy::permissive_default()),
        &[],
    )
    .await
    .expect("启动 ZeroFlowZpfHost 失败");

    // 1. 审批权限并安装混合 UI 插件与纯 UI 插件
    let installed = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", plugin_src.display()),
            approve_permissions: true,
            ..Default::default()
        })
        .await
        .expect("安装混合 UI 插件失败");
    assert!(matches!(
        installed,
        InstallPluginOutcome::Installed { ref plugin, .. }
            if plugin.name == UI_PLUGIN_NAME && plugin.state == "Active" && plugin.loaded
    ));

    let installed_pure = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", pure_ui_src.display()),
            approve_permissions: true,
            ..Default::default()
        })
        .await
        .expect("安装纯 UI 插件失败");
    assert!(matches!(
        installed_pure,
        InstallPluginOutcome::Installed { ref plugin, .. }
            if plugin.name == PURE_UI_PLUGIN_NAME && plugin.state == "Active" && plugin.loaded
    ));

    // 2. 验证 list_plugin_ui_slots（全局升序与按 kind 过滤）与 snapshot_plugin
    let all_slots = host.list_plugin_ui_slots(None);
    assert_eq!(all_slots.len(), 3, "应索引 3 个 UI 插槽: {all_slots:?}");
    assert_eq!(all_slots[0].plugin_name, PURE_UI_PLUGIN_NAME);
    assert_eq!(all_slots[0].slot_id, "status-badge");
    assert_eq!(all_slots[0].order, 5);
    assert_eq!(all_slots[1].plugin_name, UI_PLUGIN_NAME);
    assert_eq!(all_slots[1].slot_id, "jira-board");
    assert_eq!(all_slots[1].layer, "declarative");
    assert_eq!(all_slots[2].plugin_name, UI_PLUGIN_NAME);
    assert_eq!(all_slots[2].slot_id, "live-graph");
    assert_eq!(all_slots[2].layer, "iframe");
    assert_eq!(
        all_slots[2].entry_rel_path.as_deref(),
        Some("ui/dist/index.html")
    );

    assert_eq!(host.list_plugin_ui_slots(Some("sidebar")).len(), 1);
    assert_eq!(host.list_plugin_ui_slots(Some("drawer-tab")).len(), 1);
    assert_eq!(host.list_plugin_ui_slots(Some("statusbar-item")).len(), 1);

    let snap = host
        .extension_hub()
        .snapshot_plugin(UI_PLUGIN_NAME)
        .expect("混合插件快照应存在");
    assert_eq!(snap.tools.len(), 1);
    assert_eq!(snap.ui_slots.len(), 2);

    let pure_snap = host
        .extension_hub()
        .snapshot_plugin(PURE_UI_PLUGIN_NAME)
        .expect("纯 UI 插件快照应存在");
    assert!(pure_snap.tools.is_empty());
    assert_eq!(pure_snap.ui_slots.len(), 1);

    // 3. 验证 L1 render_plugin_declarative_ui 往返（混合插件 + 纯 UI 插件）
    let l1_raw = host
        .render_plugin_declarative_ui(UI_PLUGIN_NAME, "jira-board", r#"{"workspace_id":"ws-9"}"#)
        .await
        .expect("渲染 L1 jira-board 失败");
    let l1_doc: Value = serde_json::from_str(&l1_raw).expect("解析 L1 声明式 JSON 失败");
    assert_eq!(l1_doc["workspace_id"], json!("ws-9"));
    assert_eq!(l1_doc["ticket_count"], json!(2));
    assert_eq!(l1_doc["blocks"][0]["type"], "metrics");
    assert_eq!(l1_doc["blocks"][0]["items"][0]["label"], "待办工单");
    assert_eq!(l1_doc["blocks"][0]["items"][0]["value"], "2");
    assert_eq!(l1_doc["blocks"][1]["type"], "actions");
    let action = &l1_doc["blocks"][1]["items"][0];
    assert_eq!(action["label"], "添加工单");
    assert_eq!(action["action_id"], "add_ticket");
    assert_eq!(action["payload"], json!({"delta": 3}));

    let pure_raw = host
        .render_plugin_declarative_ui(PURE_UI_PLUGIN_NAME, "status-badge", r#"{"scope":"desk"}"#)
        .await
        .expect("渲染纯 UI 插件 status-badge 失败");
    let pure_doc: Value = serde_json::from_str(&pure_raw).unwrap();
    assert_eq!(pure_doc["label"], json!("在线(desk)"));

    // 对 L2 iframe 插槽调用 render_plugin_declarative_ui 必须硬拒绝
    assert!(
        host.render_plugin_declarative_ui(UI_PLUGIN_NAME, "live-graph", "{}")
            .await
            .is_err(),
        "L2 iframe 插槽不得通过 render_plugin_declarative_ui 渲染"
    );

    // 4. 验证 L1 与 L2 invoke_plugin_ui_action 真实往返
    let act1_raw = host
        .invoke_plugin_ui_action(
            UI_PLUGIN_NAME,
            "jira-board",
            action["action_id"].as_str().unwrap(),
            &serde_json::to_string(&action["payload"]).unwrap(),
            r#"{"flow_id":"flow-ui-1"}"#,
        )
        .await
        .expect("调用 L1 invoke_plugin_ui_action 失败");
    let act1: Value = serde_json::from_str(&act1_raw).unwrap();
    assert_eq!(act1["ok"], json!(true));
    assert_eq!(act1["ticket_count"], json!(5));
    assert_eq!(act1["flow_id"], json!("flow-ui-1"));

    // 再次渲染 L1 验证状态已更新
    let l1_updated_raw = host
        .render_plugin_declarative_ui(UI_PLUGIN_NAME, "jira-board", r#"{"workspace_id":"ws-9"}"#)
        .await
        .expect("再次渲染 L1 失败");
    let l1_updated: Value = serde_json::from_str(&l1_updated_raw).unwrap();
    assert_eq!(l1_updated["ticket_count"], json!(5));
    assert_eq!(l1_updated["blocks"][0]["items"][0]["value"], "5");
    assert_eq!(l1_updated["last_action"], json!("add_ticket:3"));

    let act2_raw = host
        .invoke_plugin_ui_action(
            UI_PLUGIN_NAME,
            "live-graph",
            "focus_node",
            r#"{"node":"plan-1"}"#,
            r#"{"workspace_id":"ws-9"}"#,
        )
        .await
        .expect("调用 L2 invoke_plugin_ui_action 失败");
    let act2: Value = serde_json::from_str(&act2_raw).unwrap();
    assert_eq!(
        act2,
        json!({
            "layer": "iframe",
            "action": "focus_node",
            "node": "plan-1",
            "workspace_id": "ws-9"
        })
    );

    // 非法 action_id 或非法 JSON 入参必须被宿主拦截
    assert!(host
        .invoke_plugin_ui_action(UI_PLUGIN_NAME, "jira-board", "", "{}", "{}")
        .await
        .is_err());
    assert!(host
        .invoke_plugin_ui_action(UI_PLUGIN_NAME, "jira-board", "ok", "{bad-json", "{}")
        .await
        .is_err());

    // 5. 验证 resolve_plugin_ui_asset 正常读取、MIME 映射与 CSP 网络白名单清洗
    let html_asset = host
        .resolve_plugin_ui_asset(UI_PLUGIN_SLUG, "ui/dist/index.html")
        .expect("解析 ui/dist/index.html 失败");
    assert_eq!(html_asset.plugin_name, UI_PLUGIN_NAME);
    assert_eq!(html_asset.plugin_slug, UI_PLUGIN_SLUG);
    assert_eq!(html_asset.content_type, "text/html; charset=utf-8");
    assert!(String::from_utf8_lossy(&html_asset.bytes).contains("./app.js"));
    assert_eq!(
        html_asset.allowed_net_hosts,
        vec![
            "api.atlassian.com".to_string(),
            "https://status.example.com:8443".to_string(),
        ],
        "应仅保留清洗后的安全网络主机，剔除 CSP 注入项与通配符"
    );

    // 带单层前导 `/` 的 URL 路径同样正确解析
    let html_slash = host
        .resolve_plugin_ui_asset(UI_PLUGIN_SLUG, "/ui/dist/index.html")
        .expect("带前导 / 的 ui/dist/index.html 应解析成功");
    assert_eq!(html_slash.bytes, html_asset.bytes);

    let js_asset = host
        .resolve_plugin_ui_asset(UI_PLUGIN_SLUG, "ui/dist/app.js")
        .expect("解析 ui/dist/app.js 失败");
    assert_eq!(js_asset.content_type, "text/javascript; charset=utf-8");
    assert!(String::from_utf8_lossy(&js_asset.bytes).contains("zeroflow-l2-ui-ready"));

    let css_asset = host
        .resolve_plugin_ui_asset(UI_PLUGIN_SLUG, "ui/dist/style.css")
        .expect("解析 ui/dist/style.css 失败");
    assert_eq!(css_asset.content_type, "text/css; charset=utf-8");

    // 6. 严厉拒绝任何越出 ui/ 的路径与穿越企图
    for forbidden in [
        "package.json",
        "/package.json",
        "index.mjs",
        "zpf.toml",
        "ui/../package.json",
        "ui/../index.mjs",
        "/ui/../package.json",
        "ui/dist/../../package.json",
        "ui\\dist\\index.html",
        "//ui/dist/index.html",
        "../outside_secret.txt",
        "",
    ] {
        assert!(
            host.resolve_plugin_ui_asset(UI_PLUGIN_SLUG, forbidden).is_err(),
            "越界或穿越路径 `{forbidden}` 必须被 resolve_plugin_ui_asset 拒绝"
        );
    }

    // 7. 拦截指向插件外部敏感文件的符号链接逃逸 `ui/dist/evil.html`
    #[cfg(unix)]
    {
        let (_, installed_dir) = host
            .extension_hub()
            .resolve_ui_plugin_dir_by_slug(UI_PLUGIN_SLUG)
            .expect("应存在已安装插件物理目录");
        let evil_link = installed_dir.join("ui/dist/evil.html");
        std::os::unix::fs::symlink(&outside_secret, &evil_link)
            .expect("创建测试符号链接 evil.html 失败");
        assert!(
            host.resolve_plugin_ui_asset(UI_PLUGIN_SLUG, "ui/dist/evil.html")
                .is_err(),
            "指向插件外部文件的符号链接 ui/dist/evil.html 必须被 canonicalize 拦截"
        );
    }

    // 纯 L1 插件不得暴露静态资产目录
    assert!(
        host.resolve_plugin_ui_asset("community_pure_ui_badge", "ui/index.html")
            .is_err(),
        "仅声明 L1 插槽的插件不得提供静态资产"
    );

    // 8. 卸载混合 UI 插件后，插槽清空且静态资产立即拒绝访问，纯 UI 插件不受影响
    host.uninstall_plugin(UI_PLUGIN_NAME)
        .await
        .expect("卸载混合 UI 插件失败");

    assert!(host.extension_hub().snapshot_plugin(UI_PLUGIN_NAME).is_none());
    assert_eq!(host.list_plugin_ui_slots(None).len(), 1);
    assert_eq!(
        host.list_plugin_ui_slots(None)[0].plugin_name,
        PURE_UI_PLUGIN_NAME
    );
    assert!(
        host.resolve_plugin_ui_asset(UI_PLUGIN_SLUG, "ui/dist/index.html")
            .is_err(),
        "卸载插件后 resolve_plugin_ui_asset 必须立即拒绝访问"
    );

    host.shutdown().await;
}

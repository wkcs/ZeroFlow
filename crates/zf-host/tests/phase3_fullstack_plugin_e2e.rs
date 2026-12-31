//! ZeroFlow v9.0 Phase 3 全栈免构建 JS 插件端到端闭环验收测试：
//! 1. 验证 `ZeroFlowZpfHost` 自动向 `zpf.loader.js` 实例注入 `@zeroflow/plugin-sdk`（零全局环境变量污染）；
//! 2. 单免构建社区 JS 插件（直接 `import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk"`，零 `npm install`）
//!    同时贡献 5 大动态扩展点（Tool / Command / Hook / WorkflowNode / SettingsSchema + onConfigChange）；
//! 3. 验证 `x-secret` 加密落盘 `SecretVault`、SQLite 零明文、掩码回显与热推送；
//! 4. 验证 `ctx.storage` 与 `ctx.secrets` 跨插件物理命名空间隔离及未授权密钥拒绝；
//! 5. 验证卸载移除后 `ExtensionHub`、SQLite（`plugin_kv`/`plugin_configs`）与 `SecretVault` 彻底零残留；
//! 6. 实测 Node 23 与 Bun 1.3 双引擎下的 `extra_modules` 虚拟模块解析。

use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Map, Value};
use zf_host::{
    plugin_namespace, HostBootOptions, InstallPluginOutcome, InstallPluginRequest,
    SecurityPolicyResolution, ZeroFlowZpfHost, SECRET_MASK,
};
use zf_store::Store;
use zf_vault::SecretVault;
use zpf_kernel::security::SecurityPolicy;

const PLUGIN_A_NAME: &str = "@community/jira-fullstack";
const PLUGIN_B_NAME: &str = "@community/other-tenant";
const TEST_SECRET_TOKEN: &str = "sk-top-secret-999";

fn fnv1a_64_hex(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in input.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn policy_resolution(policy: SecurityPolicy) -> SecurityPolicyResolution {
    SecurityPolicyResolution {
        policy,
        locked_by_policy: false,
        lock_reason: None,
        system_policy_path: None,
        warnings: Vec::new(),
    }
}

/// 写入全栈社区 JS 插件 A（同时贡献全部 5 大扩展点，直接 import "@zeroflow/plugin-sdk"）。
fn write_fullstack_plugin_a(dir: &Path) {
    fs::create_dir_all(dir).expect("创建插件 A 目录失败");
    let package_json = format!(
        r#"{{
  "name": "{PLUGIN_A_NAME}",
  "version": "1.0.0",
  "description": "免构建 Jira 全栈社区 JS 插件",
  "main": "./index.mjs",
  "zeroflow": {{
    "displayName": "Jira 全栈助手",
    "loader": "js",
    "provides": ["zeroflow.extension/extension@1.0.0"],
    "requires": ["zeroflow.host/host-api@^1.0"],
    "permissions": {{
      "secrets": ["api_token", "runtime_secret"]
    }}
  }}
}}"#
    );
    fs::write(dir.join("package.json"), package_json).expect("写入插件 A package.json 失败");

    let entry_js = r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin((ctx) => {
  let configChanges = 0;

  ctx.settingsSchema({
    type: "object",
    properties: {
      project_key: { type: "string", title: "项目键" },
      api_token: { type: "string", title: "API 密钥", "x-secret": true },
    },
  });

  ctx.onConfigChange(() => {
    configChanges += 1;
  });

  ctx.tool(
    "create_issue",
    {
      description: "创建 Jira 工单并验证隔离 KV/密钥/热配置",
      inputSchema: {
        type: "object",
        properties: {
          title: { type: "string" },
          mode: { type: "string" },
        },
      },
    },
    async (args, execCtx) => {
      if (args.mode === "read_last_flow") {
        const lastFlow = await ctx.storage.get("last_completed_flow");
        return { last_completed_flow: lastFlow };
      }

      const prev = (await ctx.storage.get("issue_counter")) ?? { count: 0 };
      const next = { count: prev.count + 1, title: args.title ?? "untitled" };
      await ctx.storage.set("issue_counter", next);
      const loaded = await ctx.storage.get("issue_counter");
      const listed = await ctx.storage.list("issue_");

      await ctx.secrets.set("runtime_secret", "jira-runtime-secret-v1");
      const rtSec = await ctx.secrets.get("runtime_secret");
      const apiToken = await ctx.secrets.get("api_token");
      const cfg = ctx.config();

      // 绝不向外部透出任何密钥明文，仅返回校验状态、长度与 FNV-1a 摘要
      let apiTokenHash = null;
      if (typeof apiToken === "string") {
        let h = 0xcbf29ce484222325n;
        for (const b of new TextEncoder().encode(apiToken)) {
          h ^= BigInt(b);
          h = (h * 0x0100000001b3n) & 0xffffffffffffffffn;
        }
        apiTokenHash = h.toString(16).padStart(16, "0");
      }

      return {
        ok: true,
        flow_id: execCtx.flow_id ?? null,
        project_key: cfg.project_key ?? null,
        config_api_token_is_vault_ref:
          typeof cfg.api_token === "string" && cfg.api_token.startsWith("vault:plugin:"),
        config_change_count: configChanges,
        api_token_present: typeof apiToken === "string" && apiToken.length > 0,
        api_token_len: typeof apiToken === "string" ? apiToken.length : 0,
        api_token_fnv1a: apiTokenHash,
        runtime_secret_ok: rtSec === "jira-runtime-secret-v1",
        storage_roundtrip: loaded,
        storage_list_count: listed.length,
      };
    },
  );

  ctx.command(
    "jira",
    {
      description: "查询或操作 Jira 状态",
      argumentHint: "<action> [key]",
    },
    async (args, execCtx) => {
      const cfg = ctx.config();
      return `[jira:${cfg.project_key ?? "UNSET"}] ${args} (ws=${execCtx.workspace_id ?? "none"})`;
    },
  );

  ctx.hook("prompt:transform", { priority: 10 }, (payload) => {
    return {
      ...payload,
      prompt: `${payload.prompt ?? ""}\n[jira-fullstack:${ctx.config().project_key ?? "UNSET"}]`,
    };
  });

  ctx.on("flow:completed", async (payload) => {
    await ctx.storage.set("last_completed_flow", payload.flow_id ?? "unknown");
  });

  ctx.workflowNode(
    "plugin:jira-sync",
    {
      displayName: "Jira 工单同步",
      description: "将工作流产出同步至 Jira",
      inputSchema: {
        type: "object",
        properties: { issue_key: { type: "string" } },
      },
      outputSchema: {
        type: "object",
        properties: { synced: { type: "boolean" }, issue_key: { type: "string" } },
      },
    },
    async (input, execCtx) => {
      return {
        synced: true,
        issue_key: input.issue_key ?? "NONE",
        project_key: ctx.config().project_key ?? null,
        node_id: execCtx.node_id ?? null,
      };
    },
  );
});
"#;
    fs::write(dir.join("index.mjs"), entry_js).expect("写入插件 A index.mjs 失败");
}

/// 写入租户隔离验证插件 B（同样拥有合法 secrets 授权，尝试读取与插件 A 同名的 KV 与 Secret）。
fn write_isolation_plugin_b(dir: &Path) {
    fs::create_dir_all(dir).expect("创建插件 B 目录失败");
    let package_json = format!(
        r#"{{
  "name": "{PLUGIN_B_NAME}",
  "version": "1.0.0",
  "description": "跨插件命名空间隔离校验插件",
  "main": "./index.mjs",
  "zeroflow": {{
    "displayName": "隔离租户 B",
    "loader": "js",
    "provides": ["zeroflow.extension/extension@1.0.0"],
    "requires": ["zeroflow.host/host-api@^1.0"],
    "permissions": {{
      "secrets": ["api_token", "runtime_secret"]
    }}
  }}
}}"#
    );
    fs::write(dir.join("package.json"), package_json).expect("写入插件 B package.json 失败");

    let entry_js = r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin((ctx) => {
  ctx.tool(
    "peek_isolation",
    {
      description: "尝试跨命名空间读取同名 KV 与 Secret",
      inputSchema: { type: "object", properties: {} },
    },
    async () => {
      const kvCounter = await ctx.storage.get("issue_counter");
      const kvFlow = await ctx.storage.get("last_completed_flow");
      const secApi = await ctx.secrets.get("api_token");
      const secRt = await ctx.secrets.get("runtime_secret");
      let ungrantedDenied = false;
      try {
        await ctx.secrets.get("ungranted_secret");
      } catch (err) {
        ungrantedDenied = /权限拒绝/.test(String(err?.message ?? err));
      }
      return {
        kv_issue_counter: kvCounter,
        kv_last_completed_flow: kvFlow,
        secret_api_token: secApi,
        secret_runtime_secret: secRt,
        ungranted_secret_denied: ungrantedDenied,
      };
    },
  );
});
"#;
    fs::write(dir.join("index.mjs"), entry_js).expect("写入插件 B index.mjs 失败");
}

#[tokio::test]
async fn fullstack_zero_build_js_plugin_e2e_covers_all_extensions_isolation_secrets_and_cleanup() {
    // 确认宿主启动前进程全局未设置 ZPF_JS_EXTRA_MODULES 环境变量
    assert!(
        std::env::var_os("ZPF_JS_EXTRA_MODULES").is_none(),
        "测试启动前不应预设全局 ZPF_JS_EXTRA_MODULES 环境变量"
    );
    let sdk_entry = zf_host::zpf_host::detect_zeroflow_plugin_sdk_entry()
        .expect("应能自动探测到工作区 @zeroflow/plugin-sdk/src/index.mjs");
    assert!(sdk_entry.is_file(), "探测到的 SDK 入口必须为文件: {sdk_entry:?}");

    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let plugin_a_src = tmp.path().join("src_jira_fullstack");
    let plugin_b_src = tmp.path().join("src_other_tenant");
    write_fullstack_plugin_a(&plugin_a_src);
    write_isolation_plugin_b(&plugin_b_src);

    let store = Arc::new(Store::open(&tmp.path().join("zeroflow.db")).expect("打开 SQLite 失败"));
    let secrets = SecretVault::new(tmp.path().join("secrets"));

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

    // 确认宿主启动后零全局环境变量污染（通过 EmbeddedKernelBuilder::with_loader_plugin_config 实例级隔离注入）
    assert!(
        std::env::var_os("ZPF_JS_EXTRA_MODULES").is_none(),
        "宿主启动后不得污染进程全局 ZPF_JS_EXTRA_MODULES 环境变量"
    );

    host.attach_host_services(store.clone(), secrets.clone(), None);

    // 1. 插件 A 未审批权限时必须停在 PermissionApprovalRequired
    let pending_a = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", plugin_a_src.display()),
            approve_permissions: false,
            ..Default::default()
        })
        .await
        .expect("首次 install_plugin_spec 不应报错");
    assert!(
        matches!(
            pending_a,
            InstallPluginOutcome::PermissionApprovalRequired { ref plugin_name, .. }
                if plugin_name == PLUGIN_A_NAME
        ),
        "声明 secrets 权限的社区插件未经审批必须触发 PermissionApprovalRequired，实际: {pending_a:?}"
    );

    // 2. 审批权限后安装并热加载插件 A 与插件 B
    let installed_a = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", plugin_a_src.display()),
            approve_permissions: true,
            ..Default::default()
        })
        .await
        .expect("审批后安装插件 A 失败");
    assert!(matches!(
        installed_a,
        InstallPluginOutcome::Installed { ref plugin, .. }
            if plugin.name == PLUGIN_A_NAME && plugin.state == "Active" && plugin.loaded
    ));

    let installed_b = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", plugin_b_src.display()),
            approve_permissions: true,
            ..Default::default()
        })
        .await
        .expect("审批后安装插件 B 失败");
    assert!(matches!(
        installed_b,
        InstallPluginOutcome::Installed { ref plugin, .. }
            if plugin.name == PLUGIN_B_NAME && plugin.state == "Active" && plugin.loaded
    ));

    // 3. 断言 ExtensionHub 自动索引 A 的全部 5 类贡献与 B 的工具
    let hub = host.extension_hub();
    let tool_a = hub
        .get_tool("community_jira_fullstack__create_issue")
        .expect("ExtensionHub 应索引插件 A 的工具");
    assert_eq!(tool_a.plugin_name, PLUGIN_A_NAME);

    let cmd_a = hub
        .get_command("/jira")
        .expect("ExtensionHub 应索引插件 A 的斜杠命令");
    assert_eq!(cmd_a.plugin_name, PLUGIN_A_NAME);

    let prompt_hooks = hub.list_hooks("prompt:transform");
    assert_eq!(prompt_hooks.len(), 1);
    assert_eq!(prompt_hooks[0].plugin_name, PLUGIN_A_NAME);
    assert_eq!(prompt_hooks[0].priority, 10);

    let completed_hooks = hub.list_hooks("flow:completed");
    assert_eq!(completed_hooks.len(), 1);
    assert_eq!(completed_hooks[0].plugin_name, PLUGIN_A_NAME);

    let node_a = hub
        .get_workflow_node("plugin:jira-sync")
        .expect("ExtensionHub 应索引插件 A 的工作流节点");
    assert_eq!(node_a.plugin_name, PLUGIN_A_NAME);

    let schema_a_raw = hub
        .get_settings_schema(PLUGIN_A_NAME)
        .expect("ExtensionHub 应索引插件 A 的 settingsSchema");
    let schema_a: Value = serde_json::from_str(&schema_a_raw).expect("解析 settingsSchema 失败");
    assert_eq!(schema_a["properties"]["api_token"]["x-secret"], json!(true));

    assert!(hub
        .get_tool("community_other_tenant__peek_isolation")
        .is_some());

    // 4. 保存配置（含 x-secret api_token），校验 SQLite 零明文、掩码回显并热推送给插件 A
    let origin_a = host
        .resolve_plugin_storage_origin(PLUGIN_A_NAME)
        .expect("应成功解析插件 A storage_origin");
    let ns_a = plugin_namespace(&origin_a, PLUGIN_A_NAME);
    let cfg_store = host
        .plugin_config_store()
        .expect("attach_host_services 后应具备 PluginConfigStore");

    let mut cfg_input = Map::new();
    cfg_input.insert("project_key".into(), json!("ZF-CORE"));
    cfg_input.insert("api_token".into(), json!(TEST_SECRET_TOKEN));

    let saved = cfg_store
        .save_config(&origin_a, PLUGIN_A_NAME, Some(&schema_a), &cfg_input)
        .expect("保存插件 A 配置失败");
    assert!(!saved.config_for_plugin_json.contains(TEST_SECRET_TOKEN));

    let db_raw = store
        .plugin_config_get(&origin_a, PLUGIN_A_NAME)
        .expect("查询 SQLite plugin_configs 失败")
        .expect("应存在插件 A 配置记录");
    assert!(
        !db_raw.contains(TEST_SECRET_TOKEN),
        "SQLite plugin_configs 严禁包含 x-secret 明文"
    );
    assert!(db_raw.contains(&format!("vault:plugin:{ns_a}:api_token")));

    let masked = cfg_store
        .get_masked_config(&origin_a, PLUGIN_A_NAME, Some(&schema_a))
        .expect("读取脱敏配置失败");
    assert_eq!(masked.values["project_key"], json!("ZF-CORE"));
    assert_eq!(masked.values["api_token"], json!(SECRET_MASK));
    assert_eq!(masked.secret_fields_set, vec!["api_token".to_string()]);

    host.notify_plugin_config_change(PLUGIN_A_NAME, &saved.config_for_plugin_json)
        .await
        .expect("热推送插件 A 配置变更失败");

    // 5. 调用插件 A 工具：断言热配置、vault 引用、secrets.get/set 与 storage.set/get/list 全部打通
    let tool_a_raw = host
        .execute_plugin_tool(
            "community_jira_fullstack__create_issue",
            r#"{"title":"打通免构建 SDK"}"#,
            r#"{"flow_id":"flow-tool-1"}"#,
        )
        .await
        .expect("调用插件 A create_issue 失败");
    assert!(
        !tool_a_raw.contains(TEST_SECRET_TOKEN),
        "工具返回值不得泄露密钥明文"
    );
    let tool_a_out: Value = serde_json::from_str(&tool_a_raw).expect("解析工具输出 JSON 失败");
    assert_eq!(tool_a_out["ok"], json!(true));
    assert_eq!(tool_a_out["flow_id"], json!("flow-tool-1"));
    assert_eq!(tool_a_out["project_key"], json!("ZF-CORE"));
    assert_eq!(tool_a_out["config_api_token_is_vault_ref"], json!(true));
    assert_eq!(tool_a_out["config_change_count"], json!(1));
    assert_eq!(tool_a_out["api_token_present"], json!(true));
    assert_eq!(tool_a_out["api_token_len"], json!(TEST_SECRET_TOKEN.len()));
    assert_eq!(
        tool_a_out["api_token_fnv1a"],
        json!(fnv1a_64_hex(TEST_SECRET_TOKEN))
    );
    assert_eq!(tool_a_out["runtime_secret_ok"], json!(true));
    assert_eq!(
        tool_a_out["storage_roundtrip"],
        json!({"count": 1, "title": "打通免构建 SDK"})
    );
    assert_eq!(tool_a_out["storage_list_count"], json!(1));

    // 6. 调用插件 B 工具：断言跨插件物理命名空间隔离（同名 KV 与 Secret 全返回 null，未授权密钥被拒绝）
    let tool_b_raw = host
        .execute_plugin_tool("community_other_tenant__peek_isolation", "{}", "{}")
        .await
        .expect("调用插件 B peek_isolation 失败");
    let tool_b_out: Value = serde_json::from_str(&tool_b_raw).expect("解析插件 B 输出失败");
    assert_eq!(tool_b_out["kv_issue_counter"], Value::Null);
    assert_eq!(tool_b_out["kv_last_completed_flow"], Value::Null);
    assert_eq!(tool_b_out["secret_api_token"], Value::Null);
    assert_eq!(tool_b_out["secret_runtime_secret"], Value::Null);
    assert_eq!(tool_b_out["ungranted_secret_denied"], json!(true));

    // 7. 调用斜杠命令 /jira
    let cmd_out = host
        .execute_plugin_command("/jira", "status ZF-CORE", r#"{"workspace_id":"ws-42"}"#)
        .await
        .expect("调用 /jira 斜杠命令失败");
    assert_eq!(cmd_out, "[jira:ZF-CORE] status ZF-CORE (ws=ws-42)");

    // 8. 调用 Waterfall 钩子 prompt:transform
    let (transformed_raw, wf_warnings) = host
        .run_waterfall_hook("prompt:transform", r#"{"prompt":"实现需求"}"#)
        .await;
    assert!(wf_warnings.is_empty(), "prompt:transform 不应产生告警: {wf_warnings:?}");
    let transformed: Value = serde_json::from_str(&transformed_raw).unwrap();
    assert_eq!(
        transformed["prompt"],
        json!("实现需求\n[jira-fullstack:ZF-CORE]")
    );

    // 9. 调用 Parallel 钩子 flow:completed 并通过插件 A 工具读回落盘 KV
    let par_warnings = host
        .run_parallel_hook("flow:completed", r#"{"flow_id":"flow-e2e-777"}"#)
        .await;
    assert!(par_warnings.is_empty(), "flow:completed 不应产生告警: {par_warnings:?}");

    let last_flow_raw = host
        .execute_plugin_tool(
            "community_jira_fullstack__create_issue",
            r#"{"mode":"read_last_flow"}"#,
            "{}",
        )
        .await
        .expect("读回 last_completed_flow 失败");
    let last_flow_val: Value = serde_json::from_str(&last_flow_raw).unwrap();
    assert_eq!(last_flow_val["last_completed_flow"], json!("flow-e2e-777"));

    // 10. 调用自定义工作流节点 plugin:jira-sync
    let node_raw = host
        .execute_plugin_workflow_node(
            "plugin:jira-sync",
            r#"{"issue_key":"ZF-888"}"#,
            r#"{"node_id":"node-sync-1"}"#,
        )
        .await
        .expect("调用 plugin:jira-sync 失败");
    let node_out: Value = serde_json::from_str(&node_raw).unwrap();
    assert_eq!(
        node_out,
        json!({
            "synced": true,
            "issue_key": "ZF-888",
            "project_key": "ZF-CORE",
            "node_id": "node-sync-1"
        })
    );

    // 11. 卸载插件 A：断言 A 的 5 类扩展、SQLite KV/配置与 SecretVault 数据彻底零残留，B 仍完好
    host.uninstall_plugin(PLUGIN_A_NAME)
        .await
        .expect("卸载插件 A 失败");

    assert!(hub.snapshot_plugin(PLUGIN_A_NAME).is_none());
    assert!(hub.get_tool("community_jira_fullstack__create_issue").is_none());
    assert!(hub.get_command("/jira").is_none());
    assert!(hub.list_hooks("prompt:transform").is_empty());
    assert!(hub.list_hooks("flow:completed").is_empty());
    assert!(hub.get_workflow_node("plugin:jira-sync").is_none());
    assert!(hub.get_settings_schema(PLUGIN_A_NAME).is_none());

    // SQLite 与 SecretVault 中插件 A 的全部数据必须零残留
    assert!(
        store
            .plugin_kv_list_prefix(&ns_a, "")
            .expect("检查插件 A KV 残留失败")
            .is_empty(),
        "卸载后插件 A 的 plugin_kv 必须清空"
    );
    assert_eq!(
        store
            .plugin_config_get(&origin_a, PLUGIN_A_NAME)
            .expect("检查插件 A 配置残留失败"),
        None,
        "卸载后插件 A 的 plugin_configs 必须清空"
    );
    assert!(
        secrets
            .list_keys_with_prefix(&format!("plugin:{ns_a}:"))
            .expect("检查插件 A SecretVault 残留失败")
            .is_empty(),
        "卸载后插件 A 的 SecretVault 密钥必须彻底清空"
    );

    // 插件 B 依然正常存在并可调用
    assert!(hub
        .get_tool("community_other_tenant__peek_isolation")
        .is_some());
    let still_ok = host
        .execute_plugin_tool("community_other_tenant__peek_isolation", "{}", "{}")
        .await
        .expect("卸载插件 A 后插件 B 仍应正常可用");
    assert!(still_ok.contains("\"kv_issue_counter\":null"));

    host.shutdown().await;
}

#[tokio::test]
async fn bun_engine_loads_zeroflow_plugin_sdk_extra_module_when_available() {
    let has_bun = std::process::Command::new("bun")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !has_bun {
        eprintln!("[跳过] 本机未安装 bun，跳过 Bun 1.3 引擎虚拟模块实测");
        return;
    }

    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let bun_plugin_dir = tmp.path().join("src_bun_sdk_demo");
    fs::create_dir_all(&bun_plugin_dir).unwrap();

    // 使用 zpf.toml 显式强制 [runtime.js] engines = ["bun>=1"]，专项实测 Bun 1.3 虚拟模块解析
    let zpf_toml = r#"
schema = 2

[plugin]
name = "@community/bun-sdk-demo"
version = "0.1.0"
origin = "npm:@community/bun-sdk-demo"
description = "Bun 1.3 引擎 @zeroflow/plugin-sdk 实测插件"

[runtime]
loader = "js"
entry = "./index.mjs"

[runtime.js]
engines = ["bun>=1"]

[[provides]]
interface = "zeroflow.extension/extension@1.0.0"
"#;
    fs::write(bun_plugin_dir.join("zpf.toml"), zpf_toml).unwrap();
    fs::write(
        bun_plugin_dir.join("index.mjs"),
        r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin((ctx) => {
  ctx.tool(
    "ping",
    { description: "Bun 引擎连通性检测" },
    async (args) => ({
      pong: args.msg ?? "ok",
      is_bun: typeof globalThis.Bun !== "undefined",
    }),
  );
});
"#,
    )
    .unwrap();

    let host = ZeroFlowZpfHost::boot_with_policy(
        &runtime_dir,
        tmp.path(),
        HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        },
        policy_resolution(SecurityPolicy::permissive_default()),
        &[],
    )
    .await
    .expect("启动测试宿主失败");

    let installed = host
        .install_plugin_from_dir(&bun_plugin_dir)
        .await
        .expect("Bun 引擎加载 @zeroflow/plugin-sdk 插件失败");
    assert_eq!(installed.state, "Active");

    let raw = host
        .execute_plugin_tool("community_bun_sdk_demo__ping", r#"{"msg":"hello-bun"}"#, "{}")
        .await
        .expect("调用 Bun 插件工具失败");
    let out: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(out["pong"], json!("hello-bun"));
    assert_eq!(out["is_bun"], json!(true));

    host.shutdown().await;
}

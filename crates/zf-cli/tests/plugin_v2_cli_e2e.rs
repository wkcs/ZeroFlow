//! `zf plugin` v2 命令族端到端测试（`mode` / `add` / `list` / `verify-lock` / `remove`）。
//! 直接通过真实 `zf` 二进制子进程覆盖安全模式门禁、权限审批、锁文件校验、篡改拦截与向后兼容输出。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn zf_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_zf"))
}

/// 构造一个带可选 `permissions` 的免构建 JS 检查器插件（供 CLI 安装测试使用）。
fn write_js_plugin(dir: &Path, name: &str, permissions_json: Option<&str>) {
    fs::create_dir_all(dir).expect("创建 JS 插件目录失败");
    let permissions_field = permissions_json
        .map(|p| format!(r#""permissions": {p},"#))
        .unwrap_or_default();
    let package_json = format!(
        r#"{{
  "name": "{name}",
  "version": "0.1.0",
  "description": "CLI v2 端到端测试 JS 插件",
  "main": "./index.mjs",
  "zpf": {{
    {permissions_field}
    "loader": "js",
    "provides": [
      {{
        "interface": "zeroflow.checker/checker@1.0.0",
        "attributes": {{
          "checker": "cli-v2-demo",
          "display_name": "CLI v2 Demo"
        }}
      }}
    ]
  }}
}}"#
    );
    fs::write(dir.join("package.json"), package_json).expect("写入 package.json 失败");

    let entry_js = r#"
import { definePlugin, ZpfError } from "@zpf/plugin-sdk";

export default definePlugin({
  async init(ctx) {
    await ctx.register("zeroflow.checker/checker@1.0.0", {
      checker: "cli-v2-demo",
      display_name: "CLI v2 Demo",
    });
    return {
      async invoke(call) {
        throw ZpfError.notFound(`未知方法: ${call.method}`);
      },
    };
  },
});
"#;
    fs::write(dir.join("index.mjs"), entry_js).expect("写入 index.mjs 失败");
}

/// 清理宿主安全策略与目录环境变量，防止受外部环境污染。
fn isolated_zf_command(empty_bundled: &Path) -> Command {
    let mut cmd = Command::new(zf_bin());
    cmd.env_remove("ZEROFLOW_SECURITY_MODE")
        .env_remove("ZPF_SECURITY_MODE")
        .env_remove("ZEROFLOW_SYSTEM_POLICY_FILE")
        .env_remove("ZEROFLOW_PLUGINS_DIR")
        .env_remove("ZEROFLOW_HOME")
        .env_remove("ZF_RUN_TOKEN")
        .env("ZEROFLOW_BUNDLED_PLUGINS_DIR", empty_bundled);
    cmd
}

fn run_zf_isolated(args: &[&str], empty_bundled: &Path, extra_envs: &[(&str, &str)]) -> Output {
    let mut cmd = isolated_zf_command(empty_bundled);
    cmd.args(args);
    for (k, v) in extra_envs {
        cmd.env(k, v);
    }
    cmd.output().expect("执行 zf 二进制失败")
}

#[test]
fn plugin_mode_reports_default_strict_and_rejects_bogus_mode() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let plugins_dir = tmp.path().join("plugins");
    let empty_bundled = tmp.path().join("empty_bundled");
    fs::create_dir_all(&plugins_dir).unwrap();
    fs::create_dir_all(&empty_bundled).unwrap();
    let plugins_arg = plugins_dir.to_string_lossy().to_string();

    // 1. 默认安全模式应为 permissive 且未锁定
    let default_out = run_zf_isolated(
        &["plugin", "mode", "--plugins-dir", &plugins_arg, "--output", "json"],
        &empty_bundled,
        &[],
    );
    assert!(
        default_out.status.success(),
        "默认 `zf plugin mode --output json` 应成功，stderr={}",
        String::from_utf8_lossy(&default_out.stderr)
    );
    let default_json: serde_json::Value =
        serde_json::from_slice(&default_out.stdout).expect("mode 输出应为合法 JSON");
    assert_eq!(default_json["mode"], "permissive");
    assert_eq!(default_json["locked_by_policy"], false);

    // 2. 设置 ZEROFLOW_SECURITY_MODE=strict 后应锁定为 strict
    let strict_out = run_zf_isolated(
        &["plugin", "mode", "--plugins-dir", &plugins_arg, "--output", "json"],
        &empty_bundled,
        &[("ZEROFLOW_SECURITY_MODE", "strict")],
    );
    assert!(
        strict_out.status.success(),
        "strict 模式 `zf plugin mode --output json` 应成功，stderr={}",
        String::from_utf8_lossy(&strict_out.stderr)
    );
    let strict_json: serde_json::Value =
        serde_json::from_slice(&strict_out.stdout).expect("strict mode 输出应为合法 JSON");
    assert_eq!(strict_json["mode"], "strict");
    assert_eq!(strict_json["locked_by_policy"], true);

    // 3. 文本模式应完整打印关键策略字段
    let text_out = run_zf_isolated(
        &["plugin", "mode", "--plugins-dir", &plugins_arg, "--output", "text"],
        &empty_bundled,
        &[("ZEROFLOW_SECURITY_MODE", "strict")],
    );
    assert!(text_out.status.success());
    let text_stdout = String::from_utf8_lossy(&text_out.stdout);
    for expected in [
        "mode:",
        "locked_by_policy:",
        "lock_reason:",
        "allowed_sources:",
        "require_locked:",
        "require_auditor:",
        "allow_unsigned_native:",
        "allow_cargo_source_build:",
        "npm_ignore_scripts:",
        "warnings:",
    ] {
        assert!(
            text_stdout.contains(expected),
            "mode 文本输出缺少字段 `{expected}`:\n{text_stdout}"
        );
    }

    // 4. 未知安全模式取值必须 fail-closed 返回非 0 退出码
    let bogus_out = run_zf_isolated(
        &["plugin", "mode", "--plugins-dir", &plugins_arg, "--output", "json"],
        &empty_bundled,
        &[("ZEROFLOW_SECURITY_MODE", "bogus_mode")],
    );
    assert!(
        !bogus_out.status.success(),
        "未知 ZEROFLOW_SECURITY_MODE=bogus_mode 必须 fail-closed 返回非 0"
    );
}

#[test]
fn plugin_add_list_verify_lock_tamper_remove_and_strict_reject_e2e() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let src_dir = tmp.path().join("demo-perm-js");
    write_js_plugin(
        &src_dir,
        "@demo/cli-perm-js",
        Some(r#"{"net":["https://api.example.test"]}"#),
    );

    let plugins_dir = tmp.path().join("plugins");
    let empty_bundled = tmp.path().join("empty_bundled");
    fs::create_dir_all(&plugins_dir).unwrap();
    fs::create_dir_all(&empty_bundled).unwrap();

    let spec = format!("dir:{}", src_dir.display());
    let plugins_arg = plugins_dir.to_string_lossy().to_string();

    // 1. 未传 `--approve-permissions` 时应返回非 0，且提示权限审批（文本与 JSON 均验证）
    let unapproved_text = run_zf_isolated(
        &[
            "plugin",
            "add",
            &spec,
            "--plugins-dir",
            &plugins_arg,
            "--output",
            "text",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        !unapproved_text.status.success(),
        "未审批权限时 `zf plugin add` 必须返回非 0 退出码"
    );
    let combined_text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&unapproved_text.stdout),
        String::from_utf8_lossy(&unapproved_text.stderr)
    );
    assert!(
        combined_text.contains("--approve-permissions"),
        "文本模式未审批权限时应提示 `--approve-permissions`，实际输出:\n{combined_text}"
    );

    let unapproved_json = run_zf_isolated(
        &[
            "plugin",
            "add",
            &spec,
            "--plugins-dir",
            &plugins_arg,
            "--output",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        !unapproved_json.status.success(),
        "JSON 模式下未审批权限时仍必须返回非 0 退出码"
    );
    let pending_val: serde_json::Value =
        serde_json::from_slice(&unapproved_json.stdout).expect("未审批时 stdout 应输出结构化 JSON");
    assert_eq!(pending_val["status"], "permission_approval_required");
    assert_eq!(pending_val["plugin_name"], "@demo/cli-perm-js");

    // 2. 携带 `--approve-permissions` 后应成功安装并返回 Installed JSON
    let approved_out = run_zf_isolated(
        &[
            "plugin",
            "add",
            &spec,
            "--plugins-dir",
            &plugins_arg,
            "--approve-permissions",
            "--output",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        approved_out.status.success(),
        "带 `--approve-permissions` 安装失败: {}",
        String::from_utf8_lossy(&approved_out.stderr)
    );
    let installed_val: serde_json::Value =
        serde_json::from_slice(&approved_out.stdout).expect("安装结果应为合法 JSON");
    assert_eq!(installed_val["status"], "installed");
    assert_eq!(installed_val["plugin"]["name"], "@demo/cli-perm-js");
    assert_eq!(installed_val["plugin"]["loader"], "js");
    assert_eq!(installed_val["plugin"]["trust_level"], "community");
    let locked_origin = installed_val["locked_origin"]
        .as_str()
        .expect("应包含 locked_origin")
        .to_string();
    assert!(locked_origin.starts_with("local:"));

    // 3. `zf plugin list`（JSON 与文本表格）均包含插件名及 js / community
    let list_json_out = run_zf_isolated(
        &["plugin", "list", "--plugins-dir", &plugins_arg, "--output", "json"],
        &empty_bundled,
        &[],
    );
    assert!(list_json_out.status.success());
    let list_json: Vec<serde_json::Value> =
        serde_json::from_slice(&list_json_out.stdout).expect("list 输出应为 JSON 数组");
    let demo_item = list_json
        .iter()
        .find(|p| p["name"] == "@demo/cli-perm-js")
        .expect("list JSON 应包含 @demo/cli-perm-js");
    assert_eq!(demo_item["loader"], "js");
    assert_eq!(demo_item["trust_level"], "community");

    let list_text_out = run_zf_isolated(
        &["plugin", "list", "--plugins-dir", &plugins_arg, "--output", "text"],
        &empty_bundled,
        &[],
    );
    assert!(list_text_out.status.success());
    let list_text = String::from_utf8_lossy(&list_text_out.stdout);
    assert!(list_text.contains("Loader") && list_text.contains("Trust") && list_text.contains("Origin"));
    assert!(list_text.contains("@demo/cli-perm-js"));
    assert!(list_text.contains("js"));
    assert!(list_text.contains("community"));

    // 4. `zf plugin verify-lock` 正常通过
    let verify_ok = run_zf_isolated(
        &[
            "plugin",
            "verify-lock",
            "--plugins-dir",
            &plugins_arg,
            "--output",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        verify_ok.status.success(),
        "verify-lock 应通过，stderr={}",
        String::from_utf8_lossy(&verify_ok.stderr)
    );
    let verify_json: serde_json::Value =
        serde_json::from_slice(&verify_ok.stdout).expect("verify-lock 输出应为合法 JSON");
    assert_eq!(verify_json["ok"], true);

    let verify_ok_text = run_zf_isolated(
        &[
            "plugin",
            "verify-lock",
            "--plugins-dir",
            &plugins_arg,
            "--output",
            "text",
        ],
        &empty_bundled,
        &[],
    );
    assert!(verify_ok_text.status.success());
    assert!(
        String::from_utf8_lossy(&verify_ok_text.stdout).contains("[OK] plugins.lock.json 校验通过"),
        "verify-lock 文本模式输出不符: {}",
        String::from_utf8_lossy(&verify_ok_text.stdout)
    );

    // 5. 篡改插件入口文件后 `verify-lock` 必须返回非 0
    let installed_dir = PathBuf::from(
        installed_val["plugin"]["source_dir"]
            .as_str()
            .expect("Installed 结果应包含 plugin.source_dir"),
    );
    let installed_entry = installed_dir.join("index.mjs");
    assert!(installed_entry.is_file(), "已安装插件入口文件应存在");
    fs::write(&installed_entry, "// tampered by attacker\n").expect("篡改入口文件失败");

    let verify_tampered = run_zf_isolated(
        &["plugin", "verify-lock", "--plugins-dir", &plugins_arg],
        &empty_bundled,
        &[],
    );
    assert!(
        !verify_tampered.status.success(),
        "篡改插件入口文件后 verify-lock 必须返回非 0"
    );

    // 6. `zf plugin remove <name>` 清理完成，后续 `list` 不再含该插件
    let remove_out = run_zf_isolated(
        &[
            "plugin",
            "remove",
            "@demo/cli-perm-js",
            "--plugins-dir",
            &plugins_arg,
            "--output",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        remove_out.status.success(),
        "remove 插件失败: {}",
        String::from_utf8_lossy(&remove_out.stderr)
    );

    let list_after_remove = run_zf_isolated(
        &["plugin", "list", "--plugins-dir", &plugins_arg, "--output", "json"],
        &empty_bundled,
        &[],
    );
    assert!(list_after_remove.status.success());
    let after_json: Vec<serde_json::Value> =
        serde_json::from_slice(&list_after_remove.stdout).unwrap();
    assert!(
        !after_json.iter().any(|p| p["name"] == "@demo/cli-perm-js"),
        "remove 后 list 不应再含 @demo/cli-perm-js"
    );

    // 7. strict 安全模式下，安装未签名本地插件必须返回非 0 被硬拒
    let strict_plugins_dir = tmp.path().join("strict_plugins");
    fs::create_dir_all(&strict_plugins_dir).unwrap();
    let strict_plugins_arg = strict_plugins_dir.to_string_lossy().to_string();
    let strict_add = run_zf_isolated(
        &[
            "plugin",
            "add",
            &spec,
            "--plugins-dir",
            &strict_plugins_arg,
            "--approve-permissions",
        ],
        &empty_bundled,
        &[("ZEROFLOW_SECURITY_MODE", "strict")],
    );
    assert!(
        !strict_add.status.success(),
        "ZEROFLOW_SECURITY_MODE=strict 下安装未签名插件必须被硬拒（非 0）"
    );

    // 8. 验证向后兼容命令 `install` / `unload` / `load` / `uninstall` 与 `add --output text`
    let compat_src = tmp.path().join("demo-compat-js");
    write_js_plugin(&compat_src, "@demo/cli-compat-js", None);
    let compat_spec = format!("dir:{}", compat_src.display());
    let add_text_out = run_zf_isolated(
        &[
            "plugin",
            "add",
            &compat_spec,
            "--plugins-dir",
            &plugins_arg,
            "--output",
            "text",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        add_text_out.status.success(),
        "无权限 JS 插件文本模式 add 应成功: {}",
        String::from_utf8_lossy(&add_text_out.stderr)
    );
    let add_text = String::from_utf8_lossy(&add_text_out.stdout);
    assert!(
        add_text.contains("@demo/cli-compat-js")
            && add_text.contains("loader=js")
            && add_text.contains("trust_level=community")
            && add_text.contains("origin=local:"),
        "add 文本模式应打印名称/loader/trust_level/origin，实际:\n{add_text}"
    );

    let unload_out = run_zf_isolated(
        &["plugin", "unload", "@demo/cli-compat-js", "--plugins-dir", &plugins_arg],
        &empty_bundled,
        &[],
    );
    assert!(
        unload_out.status.success(),
        "向后兼容 unload 失败: {}",
        String::from_utf8_lossy(&unload_out.stderr)
    );

    let load_out = run_zf_isolated(
        &["plugin", "load", "@demo/cli-compat-js", "--plugins-dir", &plugins_arg],
        &empty_bundled,
        &[],
    );
    assert!(
        load_out.status.success(),
        "向后兼容 load 失败: {}",
        String::from_utf8_lossy(&load_out.stderr)
    );

    let uninstall_out = run_zf_isolated(
        &["plugin", "uninstall", "@demo/cli-compat-js", "--plugins-dir", &plugins_arg],
        &empty_bundled,
        &[],
    );
    assert!(
        uninstall_out.status.success(),
        "向后兼容 uninstall 失败: {}",
        String::from_utf8_lossy(&uninstall_out.stderr)
    );
}

/// 构造一个声明 5 类动态扩展点（tool / command / hook / workflowNode / settingsSchema）的免构建 JS 插件。
fn write_js_extension_plugin(dir: &Path, name: &str) {
    fs::create_dir_all(dir).expect("创建 JS 扩展插件目录失败");
    let package_json = format!(
        r#"{{
  "name": "{name}",
  "version": "0.1.0",
  "description": "CLI 扩展清单与斜杠命令端到端测试 JS 插件",
  "main": "./index.mjs",
  "zeroflow": {{
    "displayName": "CLI 扩展演示插件",
    "loader": "js",
    "provides": ["zeroflow.extension/extension@1.0.0"],
    "requires": ["zeroflow.host/host-api@^1.0"]
  }}
}}"#
    );
    fs::write(dir.join("package.json"), package_json).expect("写入 package.json 失败");

    let entry_js = r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";

export default defineZeroFlowPlugin(async (ctx) => {
  ctx.tool(
    "echo_tool",
    {
      description: "测试回显工具",
      inputSchema: {
        type: "object",
        properties: { text: { type: "string" } },
      },
    },
    async (args) => ({ echoed: args.text ?? "" }),
  );

  ctx.command(
    "/hello",
    {
      description: "向指定目标问好",
      argumentHint: "<target>",
    },
    async (args, cmdCtx) => {
      await ctx.storage.set("last_hello", { args, source: cmdCtx.source ?? "unknown" });
      const saved = await ctx.storage.get("last_hello");
      return `hello:${saved.args}:src=${saved.source}`;
    },
  );

  ctx.hook("prompt:transform", { priority: 25 }, async (payload) => payload);

  ctx.workflowNode(
    "plugin:cli-demo-step",
    {
      displayName: "CLI 演示步骤",
      description: "测试工作流扩展节点",
      inputSchema: { type: "object" },
      outputSchema: { type: "object" },
    },
    async (input) => ({ ok: true, input }),
  );

  ctx.settingsSchema({
    type: "object",
    required: ["endpoint"],
    properties: {
      endpoint: { type: "string", title: "接口地址" },
      api_key: { type: "string", title: "密钥", "x-secret": true },
    },
  });
});
"#;
    fs::write(dir.join("index.mjs"), entry_js).expect("写入 index.mjs 失败");
}

#[test]
fn plugin_ext_and_cmd_e2e() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let src_dir = tmp.path().join("demo-ext-js");
    write_js_extension_plugin(&src_dir, "@demo/cli-ext-js");

    let plugins_dir = tmp.path().join("plugins");
    let empty_bundled = tmp.path().join("empty_bundled");
    fs::create_dir_all(&plugins_dir).unwrap();
    fs::create_dir_all(&empty_bundled).unwrap();

    let spec = format!("dir:{}", src_dir.display());
    let plugins_arg = plugins_dir.to_string_lossy().to_string();

    // 1. 安装免构建 JS 扩展插件
    let add_out = run_zf_isolated(
        &[
            "plugin",
            "add",
            &spec,
            "--plugins-dir",
            &plugins_arg,
            "--output",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        add_out.status.success(),
        "安装 JS 扩展插件失败: stdout={}\nstderr={}",
        String::from_utf8_lossy(&add_out.stdout),
        String::from_utf8_lossy(&add_out.stderr)
    );

    // 2. 运行 `zf plugin ext --format json` 断言命中 5 类扩展清单
    let ext_json_out = run_zf_isolated(
        &[
            "plugin",
            "ext",
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        ext_json_out.status.success(),
        "`zf plugin ext --format json` 应成功，stderr={}",
        String::from_utf8_lossy(&ext_json_out.stderr)
    );
    let ext_list: Vec<serde_json::Value> =
        serde_json::from_slice(&ext_json_out.stdout).expect("ext 输出应为 JSON 数组");
    let snap = ext_list
        .iter()
        .find(|item| item["plugin_name"] == "@demo/cli-ext-js")
        .expect("ext JSON 应包含 @demo/cli-ext-js 的扩展快照");
    assert_eq!(snap["tools"][0]["raw_name"], "echo_tool");
    assert_eq!(snap["commands"][0]["command"], "/hello");
    assert_eq!(snap["hooks"][0]["point"], "prompt:transform");
    assert_eq!(snap["workflow_nodes"][0]["node_type"], "plugin:cli-demo-step");
    assert!(snap["settings_schema_json"]
        .as_str()
        .unwrap_or_default()
        .contains("x-secret"));

    // 2b. 指定插件名与文本模式输出
    let ext_text_out = run_zf_isolated(
        &[
            "plugin",
            "ext",
            "@demo/cli-ext-js",
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "text",
        ],
        &empty_bundled,
        &[],
    );
    assert!(ext_text_out.status.success());
    let ext_text = String::from_utf8_lossy(&ext_text_out.stdout);
    assert!(
        ext_text.contains("@demo/cli-ext-js")
            && ext_text.contains("/hello")
            && ext_text.contains("plugin:cli-demo-step"),
        "ext 文本输出应包含插件名、命令与节点，实际:\n{ext_text}"
    );

    // 3. 运行 `zf plugin cmd /hello world --format json`（验证斜杠命令执行及宿主 ctx.storage 已就绪）
    let cmd_json_out = run_zf_isolated(
        &[
            "plugin",
            "cmd",
            "/hello",
            "world",
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        cmd_json_out.status.success(),
        "`zf plugin cmd /hello world --format json` 应成功，stdout={}\nstderr={}",
        String::from_utf8_lossy(&cmd_json_out.stdout),
        String::from_utf8_lossy(&cmd_json_out.stderr)
    );
    let cmd_val: serde_json::Value =
        serde_json::from_slice(&cmd_json_out.stdout).expect("cmd 输出应为合法 JSON");
    assert_eq!(cmd_val["command"], "/hello");
    assert_eq!(cmd_val["plugin_name"], "@demo/cli-ext-js");
    assert_eq!(cmd_val["output"], "hello:world:src=cli");

    // 3b. 文本模式直接打印输出
    let cmd_text_out = run_zf_isolated(
        &[
            "plugin",
            "cmd",
            "--plugins-dir",
            &plugins_arg,
            "/hello",
            "rust",
            "--format",
            "text",
        ],
        &empty_bundled,
        &[],
    );
    assert!(cmd_text_out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&cmd_text_out.stdout).trim(),
        "hello:rust:src=cli"
    );

    // 4. 验证只读命令（list / ext / mode / verify-lock）绝不在上层目录遗留空的 secrets/ 目录
    let ro_tmp = tempfile::tempdir().expect("创建只读测试临时目录失败");
    let ro_plugins = ro_tmp.path().join("plugins");
    fs::create_dir_all(&ro_plugins).unwrap();
    let ro_plugins_arg = ro_plugins.to_string_lossy().to_string();
    for ro_sub in ["list", "ext", "mode", "verify-lock"] {
        let out = run_zf_isolated(
            &["plugin", ro_sub, "--plugins-dir", &ro_plugins_arg, "--format", "json"],
            &empty_bundled,
            &[],
        );
        assert!(
            out.status.success(),
            "只读子命令 `zf plugin {ro_sub}` 应成功，stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(
            !ro_tmp.path().join("secrets").exists(),
            "只读子命令 `zf plugin {ro_sub}` 绝不能在上层目录创建空的 secrets/ 目录"
        );
    }

    // 5. 验证 `zf plugin cmd` 在 `--` 之前末尾缺少选项值时必须明确报错，不得静默透传
    let missing_val_out = run_zf_isolated(
        &[
            "plugin",
            "cmd",
            "/hello",
            "world",
            "--plugins-dir",
            &plugins_arg,
            "--format",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        !missing_val_out.status.success(),
        "`--format` 位于末尾缺少参数值时必须返回非 0 退出码"
    );
    let missing_stderr = String::from_utf8_lossy(&missing_val_out.stderr);
    assert!(
        missing_stderr.contains("缺少参数值"),
        "缺少选项值时 stderr 应包含明确中文提示，实际: {missing_stderr}"
    );
}

#[test]
fn plugin_bundle_export_apply_list_switch_and_readonly_safety_e2e() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let empty_bundled = tmp.path().join("empty_bundled");
    fs::create_dir_all(&empty_bundled).unwrap();

    // 1. 只读子命令 `bundle list` 与 `bundle export` 绝不在上层目录创建空 secrets/ 或 bundles/ 目录
    let ro_tmp = tempfile::tempdir().expect("创建只读目录失败");
    let ro_plugins = ro_tmp.path().join("plugins");
    fs::create_dir_all(&ro_plugins).unwrap();
    let ro_plugins_arg = ro_plugins.to_string_lossy().to_string();

    let ro_list_out = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "list",
            "--plugins-dir",
            &ro_plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        ro_list_out.status.success(),
        "`zf plugin bundle list` 应成功，stderr={}",
        String::from_utf8_lossy(&ro_list_out.stderr)
    );
    let ro_list_json: serde_json::Value =
        serde_json::from_slice(&ro_list_out.stdout).expect("bundle list 输出应为合法 JSON");
    assert_eq!(ro_list_json.as_array().unwrap().len(), 0);
    assert!(
        !ro_tmp.path().join("secrets").exists(),
        "`bundle list` 绝不能创建空的 secrets/ 目录"
    );
    assert!(
        !ro_tmp.path().join("bundles").exists(),
        "`bundle list` 绝不能创建空的 bundles/ 目录"
    );

    let ro_export_out = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "export",
            "--id",
            "ro-empty",
            "--name",
            "只读导出",
            "--plugins-dir",
            &ro_plugins_arg,
            "--format",
            "text",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        ro_export_out.status.success(),
        "`zf plugin bundle export` 应成功，stderr={}",
        String::from_utf8_lossy(&ro_export_out.stderr)
    );
    let ro_toml = String::from_utf8_lossy(&ro_export_out.stdout);
    assert!(ro_toml.contains("id = \"ro-empty\""));
    assert!(
        !ro_tmp.path().join("secrets").exists(),
        "`bundle export` 绝不能创建空的 secrets/ 目录"
    );
    assert!(
        !ro_tmp.path().join("bundles").exists(),
        "`bundle export` 绝不能创建空的 bundles/ 目录"
    );

    // 2. 构造带权限与 settings_schema 的本地 JS 扩展插件
    let src_dir = tmp.path().join("cli-bundle-js");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("package.json"),
        r#"{
  "name": "@demo/cli-bundle-js",
  "version": "0.1.0",
  "description": "CLI 组合包端到端测试插件",
  "main": "./index.mjs",
  "zeroflow": {
    "permissions": { "net": ["https://api.cli-bundle.test"] },
    "displayName": "CLI Bundle Demo",
    "loader": "js",
    "provides": ["zeroflow.extension/extension@1.0.0"],
    "requires": ["zeroflow.host/host-api@^1.0"]
  }
}"#,
    )
    .unwrap();
    fs::write(
        src_dir.join("index.mjs"),
        r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";
export default defineZeroFlowPlugin(async (ctx) => {
  ctx.settingsSchema({
    type: "object",
    properties: {
      endpoint: { type: "string", title: "服务地址" },
      api_key: { type: "string", title: "密钥", "x-secret": true }
    }
  });
});
"#,
    )
    .unwrap();

    let home_dir = tmp.path().join("home");
    let plugins_dir = home_dir.join("plugins");
    let bundles_dir = home_dir.join("bundles");
    fs::create_dir_all(&plugins_dir).unwrap();
    // 预先创建空 desktop.db 使 CLI 读写子命令稳定复用持久 Store 与 SecretVault
    let _ = zf_store::Store::open(&home_dir.join("desktop.db")).expect("初始化测试 desktop.db 失败");

    let bundle_file = tmp.path().join("cli-suite.bundle.toml");
    let spec_str = format!("dir:{}", src_dir.display());
    fs::write(
        &bundle_file,
        format!(
            r#"
schema = 1
id = "cli-suite"
name = "CLI 研发套件"
version = "1.0.0"
description = "CLI 端到端闭环验证"

[[plugins]]
spec = {spec:?}
name = "@demo/cli-bundle-js"
enabled = true

[plugins.config_overlay]
endpoint = "https://cli-bundle.example.test"

[profiles.quiet]
description = "静默模式"
disable_plugins = ["@demo/cli-bundle-js", "zf.hook.builtin"]
"#,
            spec = spec_str
        ),
    )
    .unwrap();

    let plugins_arg = plugins_dir.to_string_lossy().to_string();
    let bundles_arg = bundles_dir.to_string_lossy().to_string();
    let bundle_file_arg = bundle_file.to_string_lossy().to_string();

    // 3. 未传 --approve-permissions 时应返回非 0 并输出待审批 JSON
    let pending_out = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "apply",
            &bundle_file_arg,
            "--plugins-dir",
            &plugins_arg,
            "--bundles-dir",
            &bundles_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        !pending_out.status.success(),
        "未审批权限时 `bundle apply` 必须返回非 0 退出码"
    );
    let pending_json: serde_json::Value =
        serde_json::from_slice(&pending_out.stdout).expect("待审批 apply 输出应为合法 JSON");
    assert_eq!(pending_json["requires_confirmation"], true);
    assert!(!bundles_dir.join("cli-suite.json").exists());

    // 4. 传入 --approve-permissions 后成功应用并落盘
    let apply_out = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "apply",
            &bundle_file_arg,
            "--approve-permissions",
            "--plugins-dir",
            &plugins_arg,
            "--bundles-dir",
            &bundles_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        apply_out.status.success(),
        "审批后 `bundle apply` 应成功，stdout={}\nstderr={}",
        String::from_utf8_lossy(&apply_out.stdout),
        String::from_utf8_lossy(&apply_out.stderr)
    );
    let apply_json: serde_json::Value =
        serde_json::from_slice(&apply_out.stdout).expect("apply 输出应为合法 JSON");
    assert_eq!(apply_json["all_succeeded"], true);
    assert!(bundles_dir.join("cli-suite.json").is_file());

    // 5. `bundle list` 列出已保存组合包
    let list_out = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "list",
            "--plugins-dir",
            &plugins_arg,
            "--bundles-dir",
            &bundles_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(list_out.status.success());
    let list_json: serde_json::Value = serde_json::from_slice(&list_out.stdout).unwrap();
    assert_eq!(list_json.as_array().unwrap().len(), 1);
    assert_eq!(list_json[0]["manifest"]["id"], "cli-suite");

    // 6. `bundle export --out <file>` 导出包含已安装插件与非敏感配置的 TOML
    let exported_file = tmp.path().join("exported.bundle.toml");
    let exported_arg = exported_file.to_string_lossy().to_string();
    let export_out = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "export",
            "--id",
            "exported-cli",
            "--name",
            "CLI 导出配方",
            "--version",
            "0.2.0",
            "--description",
            "自动导出",
            "--out",
            &exported_arg,
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "text",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        export_out.status.success(),
        "`bundle export --out` 应成功，stderr={}",
        String::from_utf8_lossy(&export_out.stderr)
    );
    let exported_content = fs::read_to_string(&exported_file).expect("导出文件应已写入");
    assert!(exported_content.contains("id = \"exported-cli\""));
    assert!(exported_content.contains("@demo/cli-bundle-js"));
    assert!(exported_content.contains("https://cli-bundle.example.test"));

    // 7. `bundle switch` 切换到 quiet Profile：卸载普通插件并跳过核心静态插件
    let switch_quiet = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "switch",
            "cli-suite",
            "--profile",
            "quiet",
            "--plugins-dir",
            &plugins_arg,
            "--bundles-dir",
            &bundles_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        switch_quiet.status.success(),
        "`bundle switch --profile quiet` 应成功，stderr={}",
        String::from_utf8_lossy(&switch_quiet.stderr)
    );
    let quiet_json: serde_json::Value = serde_json::from_slice(&switch_quiet.stdout).unwrap();
    assert_eq!(quiet_json["active_profile"], "quiet");
    assert_eq!(
        quiet_json["unloaded_plugins"],
        serde_json::json!(["@demo/cli-bundle-js"])
    );
    assert_eq!(
        quiet_json["skipped_core_plugins"],
        serde_json::json!(["zf.hook.builtin"])
    );

    // 8. `bundle switch` 恢复默认基础配置（不传 --profile）：重新加载普通插件
    let switch_base = run_zf_isolated(
        &[
            "plugin",
            "bundle",
            "switch",
            "cli-suite",
            "--plugins-dir",
            &plugins_arg,
            "--bundles-dir",
            &bundles_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        switch_base.status.success(),
        "`bundle switch` 恢复基础配置应成功，stderr={}",
        String::from_utf8_lossy(&switch_base.stderr)
    );
    let base_json: serde_json::Value = serde_json::from_slice(&switch_base.stdout).unwrap();
    assert!(base_json["active_profile"].is_null());
    assert_eq!(
        base_json["loaded_plugins"],
        serde_json::json!(["@demo/cli-bundle-js"])
    );
}

#[test]
fn plugin_init_and_dev_once_smoke_e2e_and_strict_mode_rejection() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let empty_bundled = tmp.path().join("empty_bundled");
    fs::create_dir_all(&empty_bundled).unwrap();

    let plugin_dir = tmp.path().join("demo-ui-studio");
    let plugin_dir_arg = plugin_dir.to_string_lossy().to_string();
    let plugins_dir = tmp.path().join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();
    let plugins_arg = plugins_dir.to_string_lossy().to_string();

    // 1. 生成带 L1 + L2 UI 的免构建 JS 插件脚手架
    let init_out = run_zf_isolated(
        &[
            "plugin",
            "init",
            "demo-ui-studio",
            "--lang",
            "js",
            "--with-ui",
            "--dir",
            &plugin_dir_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        init_out.status.success(),
        "`zf plugin init` 应成功，stdout={}\nstderr={}",
        String::from_utf8_lossy(&init_out.stdout),
        String::from_utf8_lossy(&init_out.stderr)
    );
    let init_json: serde_json::Value =
        serde_json::from_slice(&init_out.stdout).expect("init 输出应为合法 JSON");
    assert_eq!(init_json["ok"], true);
    assert_eq!(init_json["name"], "demo-ui-studio");
    assert_eq!(init_json["lang"], "js");
    assert_eq!(init_json["with_ui"], true);
    assert!(plugin_dir.join("package.json").is_file());
    assert!(plugin_dir.join("index.mjs").is_file());
    assert!(plugin_dir.join("ui/dist/index.html").is_file());
    assert!(plugin_dir.join("README.md").is_file());

    // 校验生成的 L2 ui/dist/index.html 严格遵循安全桥契约，仅允许比对父窗口身份
    let ui_html = fs::read_to_string(plugin_dir.join("ui/dist/index.html"))
        .expect("读取 ui/dist/index.html 失败");
    assert!(
        ui_html.contains("ev.source !== window.parent") && !ui_html.contains("window.parent."),
        "首次授权必须核对父窗口身份，禁止直接访问父窗口 API"
    );
    assert!(
        !ui_html.contains("__TAURI_INTERNALS__"),
        "L2 ui/dist/index.html 严禁访问 __TAURI_INTERNALS__"
    );
    for expected in [
        "zeroflow-plugin-ui",
        "zf:ready",
        "zf:init",
        "zf:theme",
        "zf:action",
        "--zf-",
    ] {
        assert!(
            ui_html.contains(expected),
            "L2 ui/dist/index.html 应包含 `{expected}` 桥接协议与令牌"
        );
    }

    // 2. 运行 `zf plugin dev <dir> --once --plugins-dir <pdir> --format json` 执行真实热加载 + L1/L2 烟雾自测
    let dev_out = run_zf_isolated(
        &[
            "plugin",
            "dev",
            &plugin_dir_arg,
            "--once",
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        dev_out.status.success(),
        "`zf plugin dev --once` 应成功，stdout={}\nstderr={}",
        String::from_utf8_lossy(&dev_out.stdout),
        String::from_utf8_lossy(&dev_out.stderr)
    );
    let dev_json: serde_json::Value =
        serde_json::from_slice(&dev_out.stdout).expect("dev --once 输出应为合法 JSON");
    assert_eq!(dev_json["ok"], true);
    assert_eq!(dev_json["plugin_name"], "demo-ui-studio");
    assert!(
        dev_json["tools"].as_array().map_or(0, Vec::len) >= 1,
        "tools 应至少包含 1 项: {dev_json}"
    );
    assert!(
        dev_json["commands"].as_array().map_or(0, Vec::len) >= 1,
        "commands 应至少包含 1 项: {dev_json}"
    );
    assert_eq!(dev_json["has_settings_schema"], true);

    let ui_slots = dev_json["ui_slots"]
        .as_array()
        .expect("dev 输出应包含 ui_slots 数组");
    assert_eq!(
        ui_slots.len(),
        2,
        "开启 --with-ui 应索引恰好 2 个 UI 插槽（1 L1 + 1 L2）: {dev_json}"
    );
    assert!(
        ui_slots.iter().any(|s| s["layer"] == "declarative"),
        "ui_slots 应包含 1 个 declarative L1 插槽: {dev_json}"
    );
    assert!(
        ui_slots.iter().any(|s| s["layer"] == "iframe"),
        "ui_slots 应包含 1 个 iframe L2 插槽: {dev_json}"
    );

    let smoke_checks = dev_json["smoke_checks"]
        .as_array()
        .expect("dev 输出应包含 smoke_checks 数组");
    assert!(
        smoke_checks.len() >= 3,
        "smoke_checks 应至少包含插件激活、L1 渲染与 L2 资产解析 3 项检查: {dev_json}"
    );
    assert!(
        smoke_checks.iter().all(|c| c["ok"] == true),
        "smoke_checks 必须全部通过: {dev_json}"
    );
    let l2_check = smoke_checks
        .iter()
        .find(|c| c["kind"] == "l2_ui_asset_resolve")
        .expect("应包含 L2 静态资产解析烟雾检查");
    assert_eq!(l2_check["content_type"], "text/html; charset=utf-8");
    assert!(l2_check["bytes"].as_u64().unwrap_or(0) > 100);

    // 3. 验证已热加载插件的斜杠命令可直接经 `zf plugin cmd` 执行
    let cmd_out = run_zf_isolated(
        &[
            "plugin",
            "cmd",
            "/demo-ui-studio",
            "smoke",
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        cmd_out.status.success(),
        "`zf plugin cmd /demo-ui-studio smoke` 应成功，stdout={}\nstderr={}",
        String::from_utf8_lossy(&cmd_out.stdout),
        String::from_utf8_lossy(&cmd_out.stderr)
    );
    let cmd_json: serde_json::Value = serde_json::from_slice(&cmd_out.stdout).unwrap();
    assert_eq!(cmd_json["plugin_name"], "demo-ui-studio");
    assert!(cmd_json["output"]
        .as_str()
        .unwrap_or_default()
        .contains("smoke"));

    // 4. 在 ZEROFLOW_SECURITY_MODE=strict 下运行 `zf plugin dev --once` 必须被安全策略硬拦截并返回非零退出码
    let strict_plugins_dir = tmp.path().join("strict_plugins");
    fs::create_dir_all(&strict_plugins_dir).unwrap();
    let strict_plugins_arg = strict_plugins_dir.to_string_lossy().to_string();
    let strict_dev = run_zf_isolated(
        &[
            "plugin",
            "dev",
            &plugin_dir_arg,
            "--once",
            "--plugins-dir",
            &strict_plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[("ZEROFLOW_SECURITY_MODE", "strict")],
    );
    assert!(
        !strict_dev.status.success(),
        "ZEROFLOW_SECURITY_MODE=strict 下 `zf plugin dev` 必须硬性拒绝未签名本地目录并返回非零退出码"
    );

    // 5. 同步验证 `--lang ts --with-ui` 脚手架同样可经 Node 22+ 原生 strip-types 通过 `zf plugin dev --once` 烟雾自测
    let ts_plugin_dir = tmp.path().join("demo-ts-studio");
    let ts_plugin_dir_arg = ts_plugin_dir.to_string_lossy().to_string();
    let ts_plugins_dir = tmp.path().join("ts_plugins");
    fs::create_dir_all(&ts_plugins_dir).unwrap();
    let ts_plugins_arg = ts_plugins_dir.to_string_lossy().to_string();

    let ts_init = run_zf_isolated(
        &[
            "plugin",
            "init",
            "@acme/demo-ts-studio",
            "--lang",
            "ts",
            "--with-ui",
            "--dir",
            &ts_plugin_dir_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        ts_init.status.success(),
        "`zf plugin init --lang ts --with-ui` 应成功，stderr={}",
        String::from_utf8_lossy(&ts_init.stderr)
    );
    assert!(ts_plugin_dir.join("index.ts").is_file());

    let ts_dev = run_zf_isolated(
        &[
            "plugin",
            "dev",
            &ts_plugin_dir_arg,
            "--once",
            "--plugins-dir",
            &ts_plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        ts_dev.status.success(),
        "TS 插件 `zf plugin dev --once` 应成功，stdout={}\nstderr={}",
        String::from_utf8_lossy(&ts_dev.stdout),
        String::from_utf8_lossy(&ts_dev.stderr)
    );
    let ts_dev_json: serde_json::Value = serde_json::from_slice(&ts_dev.stdout).unwrap();
    assert_eq!(ts_dev_json["ok"], true);
    assert_eq!(ts_dev_json["plugin_name"], "@acme/demo-ts-studio");
    assert_eq!(ts_dev_json["ui_slots"].as_array().unwrap().len(), 2);
    assert!(ts_dev_json["smoke_checks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["ok"] == true));
}

#[cfg(unix)]
fn spawn_dev_watch(root: &Path) -> tokio::process::Child {
    let empty = root.join("empty");
    fs::create_dir(&empty).unwrap();
    tokio::process::Command::from(isolated_zf_command(&empty))
        .current_dir(root)
        .env("ZEROFLOW_HOME", root.join("home"))
        .env("TMPDIR", root)
        .args(["plugin", "dev", "demo", "--plugins-dir"])
        .arg(root.join("plugins"))
        .args(["--poll-ms", "250", "--format", "json"])
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap()
}

#[cfg(unix)]
fn send_sigint(child: &tokio::process::Child) {
    assert!(Command::new("kill")
        .arg("-INT")
        .arg(child.id().unwrap().to_string())
        .status()
        .unwrap()
        .success());
}

#[cfg(unix)]
#[tokio::test]
async fn plugin_dev_sigint_during_autoload() {
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let plugins = root.join("plugins");
    let existing = plugins.join("existing");
    write_js_extension_plugin(&existing, "existing");
    // 用宿主存储握手，确保只在旧插件初始化过程中发送一次信号。
    fs::write(
        existing.join("index.mjs"),
        r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";
export default defineZeroFlowPlugin(async (ctx) => {
  await ctx.storage.set("started", true);
  for (let i = 0; i < 200; i++) {
    if (await ctx.storage.get("resume")) {
      await ctx.storage.set("finished", true);
      return;
    }
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error("等待继续自动装载超时");
});
"#,
    )
    .unwrap();
    let host = zf_host::ZeroFlowZpfHost::boot_with_options(
        &root.join("probe"),
        root,
        zf_host::HostBootOptions {
            plugins_dir: Some(plugins.clone()),
            autoload_dynamic_plugins: false,
            ..Default::default()
        },
        &[],
    )
    .await
    .unwrap();
    let origin = host.resolve_plugin_storage_origin("existing").unwrap();
    host.shutdown().await;
    let ns = zf_host::plugin_namespace(&origin, "existing");
    let store = zf_store::Store::open(&root.join("desktop.db")).unwrap();
    write_js_plugin(&root.join("demo"), "demo-interrupt", None);
    let mut child = spawn_dev_watch(root);
    timeout(Duration::from_secs(15), async {
        while store.plugin_kv_get(&ns, "started").unwrap().is_none() {
            assert!(child.try_wait().unwrap().is_none(), "自动装载前 CLI 已退出");
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("等待旧插件开始自动装载超时");
    let prefix = format!("zf-plugin-cli-{}-", child.id().unwrap());
    let runtime = fs::read_dir(root)
        .unwrap()
        .flatten()
        .find(|item| item.file_name().to_string_lossy().starts_with(&prefix))
        .expect("未找到临时运行目录")
        .path();
    send_sigint(&child);
    store.plugin_kv_set(&ns, "resume", "true").unwrap();
    let output = timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .expect("自动装载后 CLI 未退出")
        .unwrap();
    assert!(
        output.status.success(),
        "自动装载被中断，状态为 {}，临时目录残留 {}",
        output.status,
        runtime.exists()
    );
    assert_eq!(
        store.plugin_kv_get(&ns, "finished").unwrap().as_deref(),
        Some("true")
    );
    assert!(output.stdout.is_empty(), "退出前不应输出新的安装报告");
    assert!(
        !plugins.join("plugins.lock.json").exists(),
        "退出前不应安装新插件"
    );
    assert!(!runtime.exists(), "未清理临时运行目录");
}

#[cfg(unix)]
async fn interrupt_dev_install(during_reload: bool) {
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};
    use tokio::time::{sleep, timeout};

    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("demo");
    let plugins = tmp.path().join("plugins");
    fs::create_dir(&plugins).unwrap();
    write_js_plugin(&src, "demo-interrupt", None);
    let entry = src.join("index.mjs");
    // 锁文件在安装落盘后、激活前写入。延长激活窗口，确保信号到达时本轮仍在执行。
    let delayed = fs::read_to_string(&entry).unwrap().replace(
        "async init(ctx) {",
        "async init(ctx) { await new Promise(resolve => setTimeout(resolve, 500));",
    );
    if !during_reload {
        fs::write(&entry, &delayed).unwrap();
    }
    let mut child = spawn_dev_watch(tmp.path());
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let lock = plugins.join("plugins.lock.json");
    timeout(Duration::from_secs(15), async {
        let previous = if during_reload {
            let first = lines.next_line().await.unwrap().expect("缺少首次加载报告");
            let report: serde_json::Value = serde_json::from_str(&first).unwrap();
            assert_eq!(report["ok"], true, "{report}");
            let previous = fs::read(&lock).unwrap();
            fs::write(&entry, &delayed).unwrap();
            Some(previous)
        } else {
            None
        };
        while !fs::read(&lock).is_ok_and(|data| Some(data) != previous) {
            assert!(child.try_wait().unwrap().is_none(), "安装前 CLI 已退出");
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("等待插件安装落盘超时");

    send_sigint(&child);
    // 重载与宿主停机都可能等待 JS 进程的退出宽限期。
    timeout(Duration::from_secs(20), async {
        let status = child.wait().await.unwrap();
        assert!(status.success(), "SIGINT 中断了安装，退出状态为 {status}");
        let last = lines.next_line().await.unwrap().expect("缺少当前安装报告");
        let report: serde_json::Value = serde_json::from_str(&last).unwrap();
        assert_eq!(report["ok"], true, "{report}");
        assert_eq!(report["reload_seq"], if during_reload { 2 } else { 1 });
        assert!(
            lines.next_line().await.unwrap().is_none(),
            "退出时出现额外输出"
        );
    })
    .await
    .expect("安装期间的 SIGINT 丢失，CLI 未退出");
}

#[cfg(unix)]
#[tokio::test]
async fn plugin_dev_sigint_during_first_install() {
    interrupt_dev_install(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn plugin_dev_sigint_during_reload() {
    interrupt_dev_install(true).await;
}

#[test]
fn plugin_dev_once_enforces_permission_approval_gate_e2e() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let empty_bundled = tmp.path().join("empty_bundled");
    fs::create_dir_all(&empty_bundled).unwrap();

    let perm_dir = tmp.path().join("demo-perm-dev");
    let perm_dir_arg = perm_dir.to_string_lossy().to_string();
    let plugins_dir = tmp.path().join("plugins");
    fs::create_dir_all(&plugins_dir).unwrap();
    let plugins_arg = plugins_dir.to_string_lossy().to_string();

    // 1. 先用 `zf plugin init` 生成带 UI 的 JS 脚手架，再往 package.json 注入敏感网络权限声明
    let init_out = run_zf_isolated(
        &[
            "plugin",
            "init",
            "demo-perm-dev",
            "--lang",
            "js",
            "--with-ui",
            "--dir",
            &perm_dir_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        init_out.status.success(),
        "`zf plugin init` 失败: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    let pkg_path = perm_dir.join("package.json");
    let mut pkg_val: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&pkg_path).unwrap()).unwrap();
    pkg_val["zeroflow"]["permissions"] = serde_json::json!({
        "net": ["https://api.example.test"]
    });
    fs::write(&pkg_path, serde_json::to_string_pretty(&pkg_val).unwrap()).unwrap();

    // 2. 不传 `--approve-permissions` 时 `zf plugin dev --once` 必须返回非零退出码并输出结构化待审批 JSON
    let pending_out = run_zf_isolated(
        &[
            "plugin",
            "dev",
            &perm_dir_arg,
            "--once",
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        !pending_out.status.success(),
        "声明敏感权限但未传 `--approve-permissions` 时 `zf plugin dev --once` 必须返回非零退出码"
    );
    let pending_json: serde_json::Value =
        serde_json::from_slice(&pending_out.stdout).expect("待审批输出应为单条合法 JSON");
    assert_eq!(pending_json["ok"], false);
    assert_eq!(pending_json["status"], "permission_approval_required");
    assert_eq!(pending_json["plugin_name"], "demo-perm-dev");

    // 3. 附加 `--approve-permissions` 后应热加载成功且 L1/L2 烟雾自测全部通过
    let approved_out = run_zf_isolated(
        &[
            "plugin",
            "dev",
            &perm_dir_arg,
            "--once",
            "--approve-permissions",
            "--plugins-dir",
            &plugins_arg,
            "--format",
            "json",
        ],
        &empty_bundled,
        &[],
    );
    assert!(
        approved_out.status.success(),
        "附加 `--approve-permissions` 后 `zf plugin dev --once` 应成功，stdout={}\nstderr={}",
        String::from_utf8_lossy(&approved_out.stdout),
        String::from_utf8_lossy(&approved_out.stderr)
    );
    let approved_json: serde_json::Value =
        serde_json::from_slice(&approved_out.stdout).expect("dev --once 输出应为合法 JSON");
    assert_eq!(approved_json["ok"], true);
    assert_eq!(approved_json["plugin_name"], "demo-perm-dev");
    assert!(approved_json["smoke_checks"]
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c["ok"] == true));
}

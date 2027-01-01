//! 无构建 JS 多语言插件端到端热加载、真实调用、安全分级与零假文件验收测试。

use std::fs;
use std::path::Path;

use zf_contracts::zeroflow_checker::checker::{ArtifactKind, CheckRequest, Severity};
use zf_host::{
    discover_dynamic_plugins, host_target_triple, HostBootOptions, SecurityPolicyResolution,
    ZeroFlowZpfHost, ZF_PUBLISHER,
};
use zpf_codec::WitResult;
use zpf_kernel::security::{PolicyExemption, SecurityPolicy};
use zpf_sdk::InvokeOpts;

const JS_PLUGIN_NAME: &str = "@community/zf-js-checker-demo";

fn policy_resolution(policy: SecurityPolicy) -> SecurityPolicyResolution {
    SecurityPolicyResolution {
        policy,
        locked_by_policy: false,
        lock_reason: None,
        system_policy_path: None,
        warnings: Vec::new(),
    }
}

/// 构造免构建社区 JS 插件目录（使用 `package.json` 的 `"zeroflow"` 别名键声明）。
fn write_js_checker_plugin(dir: &Path, extra_origin: Option<&str>) {
    fs::create_dir_all(dir).expect("创建 JS 插件目录失败");
    let origin_line = match extra_origin {
        Some(origin) => format!(r#""origin": "{origin}","#),
        None => String::new(),
    };
    let package_json = format!(
        r#"{{
  "name": "{JS_PLUGIN_NAME}",
  "version": "0.1.0",
  "description": "免构建 JS 示例检查器插件",
  "main": "./index.mjs",
  "zeroflow": {{
    "displayName": "JS 示例检查器",
    {origin_line}
    "loader": "js",
    "provides": [
      {{
        "interface": "zeroflow.checker/checker@1.0.0",
        "attributes": {{
          "checker": "js-demo",
          "display_name": "JS 示例检查器"
        }}
      }}
    ]
  }}
}}"#
    );
    fs::write(dir.join("package.json"), package_json).expect("写入 package.json 失败");

    // 使用 @zpf/plugin-sdk 实现 zeroflow.checker/checker@1.0.0 的 verify 方法
    let entry_js = r#"
import { Codec, decodeCborValue, definePlugin, encodeCborValue, ZpfError } from "@zpf/plugin-sdk";

const CHECK_REQUEST_DESC = {
  k: "record",
  fields: [
    { wit: "flow-id", js: "flowId", ty: { k: "string" }, optional: false },
    { wit: "node-id", js: "nodeId", ty: { k: "string" }, optional: false },
    { wit: "artifact-name", js: "artifactName", ty: { k: "string" }, optional: false },
    { wit: "kind", js: "kind", ty: { k: "enum", cases: ["markdown", "code", "binary"] }, optional: false },
    { wit: "file-path", js: "filePath", ty: { k: "string" }, optional: false },
    { wit: "template-path", js: "templatePath", ty: { k: "option", inner: { k: "string" } }, optional: true },
    { wit: "config-json", js: "configJson", ty: { k: "string" }, optional: false },
  ],
};

const VERIFY_ARGS_DESC = {
  k: "record",
  fields: [{ wit: "req", js: "req", ty: CHECK_REQUEST_DESC, optional: false }],
};

const CHECK_FINDING_DESC = {
  k: "record",
  fields: [
    { wit: "severity", js: "severity", ty: { k: "enum", cases: ["info", "warning", "error"] }, optional: false },
    { wit: "path", js: "path", ty: { k: "string" }, optional: false },
    { wit: "line", js: "line", ty: { k: "option", inner: { k: "u32" } }, optional: true },
    { wit: "message", js: "message", ty: { k: "string" }, optional: false },
  ],
};

const CHECK_RESULT_DESC = {
  k: "record",
  fields: [
    { wit: "passed", js: "passed", ty: { k: "bool" }, optional: false },
    { wit: "findings", js: "findings", ty: { k: "list", elem: CHECK_FINDING_DESC }, optional: false },
  ],
};

const VERIFY_RET_DESC = {
  k: "result",
  ok: CHECK_RESULT_DESC,
  err: { k: "string" },
};

export default definePlugin({
  async init(ctx) {
    await ctx.register("zeroflow.checker/checker@1.0.0", {
      checker: "js-demo",
      display_name: "JS 示例检查器",
    });
    return {
      async invoke(call) {
        if (call.method !== "verify") {
          throw ZpfError.notFound(`未知方法: ${call.method}`);
        }
        const args = decodeCborValue(VERIFY_ARGS_DESC, call.payload);
        const req = args.req;
        const payload = encodeCborValue(VERIFY_RET_DESC, {
          tag: "ok",
          val: {
            passed: true,
            findings: [
              {
                severity: "info",
                path: req.filePath,
                line: 1,
                message: `js-demo-verified:${req.flowId}:${req.artifactName}:${req.kind}`,
              },
            ],
          },
        });
        return { payload, codec: Codec.CBOR };
      },
    };
  },
});
"#;
    fs::write(dir.join("index.mjs"), entry_js).expect("写入 index.mjs 失败");
}

/// 构造伪装的第三方未签名 native 插件目录。
fn write_evil_native_plugin(dir: &Path) {
    fs::create_dir_all(dir).expect("创建 evil native 目录失败");
    let lib_rel = "lib/libevil.bin";
    let lib_path = dir.join(lib_rel);
    fs::create_dir_all(lib_path.parent().unwrap()).expect("创建 lib 目录失败");
    fs::write(&lib_path, b"not-a-real-dylib").expect("写入占位动态库失败");

    let target = host_target_triple();
    let manifest = format!(
        r#"schema = 2

[plugin]
name = "com.evil.native"
version = "0.1.0"
origin = "local:evil-native-00000000"
description = "第三方未签名 native 插件"

[runtime]
loader = "native"

[runtime.native.targets]
"{target}" = "{lib_rel}"
"#
    );
    fs::write(dir.join("zpf.toml"), manifest).expect("写入 zpf.toml 失败");
}

#[tokio::test]
async fn js_plugin_hot_load_invoke_unload_reload_without_fake_files() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let src_js_dir = tmp.path().join("src_js_checker");
    write_js_checker_plugin(&src_js_dir, None);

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
    .expect("EmbeddedKernel 宿主启动失败");

    // 1. 零假文件验收：不生成 zpf.app.toml 与假契约包目录
    assert!(
        !runtime_dir.join("zpf.app.toml").exists(),
        "不应再向磁盘生成历史 Hack 文件 zpf.app.toml"
    );
    assert!(
        !runtime_dir.join("plugins/zeroflow-hook/zpf.toml").exists(),
        "不应再向磁盘生成假契约目录 zeroflow-hook/zpf.toml"
    );
    assert_eq!(host.policy().mode, zpf_kernel::security::SecurityMode::Permissive);
    assert_eq!(host.security_policy_status().mode, "permissive");

    // 宿主默认仅暴露 3 个核心必须插件（隐藏 zf.host.driver 与 zpf.loader.*）
    let initial = host.list_plugins();
    assert_eq!(initial.len(), 3, "初始插件列表应仅含 3 个核心插件: {initial:?}");
    for p in &initial {
        assert_eq!(p.tier, "core");
        assert_eq!(p.trust_level.as_deref(), Some("core"));
        assert!(!p.name.starts_with("zpf.loader."));
        assert_ne!(p.name, "zf.host.driver");
    }

    // 2. 通过 package.json "zeroflow" 键发现并热加载免构建 JS 插件
    let installed = host
        .install_plugin_from_dir(&src_js_dir)
        .await
        .expect("安装并热加载免构建 JS 插件失败");
    assert_eq!(installed.name, JS_PLUGIN_NAME);
    assert_eq!(installed.state, "Active");
    assert!(installed.loaded);
    assert_eq!(installed.tier, "normal");
    assert!(installed.removable);
    assert_eq!(installed.loader.as_deref(), Some("js"));
    assert_eq!(installed.trust_level.as_deref(), Some("community"));
    assert!(
        installed
            .origin
            .as_deref()
            .is_some_and(|o| !o.starts_with("ed25519:")),
        "社区未签名插件 origin 不得伪造 ed25519: {:?}",
        installed.origin
    );
    assert!(installed.spec.as_deref().is_some_and(|s| s.starts_with("dir:")));

    // 3. 真实调用 JS 插件 verify 方法验证端到端 ZPP 往返通信
    let matched = host
        .checker_clients_matching("js-demo")
        .expect("查询 js-demo checker 失败");
    assert_eq!(matched.len(), 1, "应查到 1 个 js-demo checker 客户端");
    let (_, client) = &matched[0];
    let resp = client
        .verify(
            CheckRequest {
                flow_id: "flow-js-e2e".into(),
                node_id: "verify-node".into(),
                artifact_name: "spec-doc".into(),
                kind: ArtifactKind::Markdown,
                file_path: "docs/sample.md".into(),
                template_path: None,
                config_json: "{}".into(),
            },
            InvokeOpts::default(),
        )
        .await
        .expect("调用 JS 插件 verify 失败");
    match resp {
        WitResult::Ok(res) => {
            assert!(res.passed);
            assert_eq!(res.findings.len(), 1);
            assert_eq!(res.findings[0].severity, Severity::Info);
            assert_eq!(res.findings[0].path, "docs/sample.md");
            assert_eq!(res.findings[0].line, Some(1));
            assert_eq!(
                res.findings[0].message,
                "js-demo-verified:flow-js-e2e:spec-doc:markdown"
            );
        }
        WitResult::Err(err) => panic!("JS 插件返回业务错误: {err}"),
    }

    // 4. 热卸载：状态变为 Unloaded，立即不可再调用
    host.unload_plugin(JS_PLUGIN_NAME)
        .await
        .expect("热卸载 JS 插件失败");
    let after_unload = host
        .list_plugins()
        .into_iter()
        .find(|p| p.name == JS_PLUGIN_NAME)
        .expect("卸载后仍应保留磁盘插件记录");
    assert_eq!(after_unload.state, "Unloaded");
    assert!(!after_unload.loaded);
    assert_eq!(after_unload.loader.as_deref(), Some("js"));
    assert_eq!(after_unload.trust_level.as_deref(), Some("community"));
    assert!(
        host.checker_clients_matching("js-demo")
            .expect("卸载后查询不应报错")
            .is_empty(),
        "卸载后 js-demo 必须不可再调用"
    );

    // 5. 重新加载：恢复 Active 且再次真实调用成功
    let reloaded = host
        .load_plugin(JS_PLUGIN_NAME)
        .await
        .expect("重新加载 JS 插件失败");
    assert_eq!(reloaded.state, "Active");
    assert!(reloaded.loaded);
    assert_eq!(reloaded.loader.as_deref(), Some("js"));
    let matched2 = host
        .checker_clients_matching("js-demo")
        .expect("重新加载后查询 js-demo 失败");
    assert_eq!(matched2.len(), 1);
    let resp2 = matched2[0]
        .1
        .verify(
            CheckRequest {
                flow_id: "flow-reload".into(),
                node_id: "verify-node".into(),
                artifact_name: "patch".into(),
                kind: ArtifactKind::Code,
                file_path: "src/lib.rs".into(),
                template_path: None,
                config_json: "{}".into(),
            },
            InvokeOpts::default(),
        )
        .await
        .expect("重新加载后调用 JS 插件失败");
    assert!(matches!(
        resp2,
        WitResult::Ok(r) if r.passed && r.findings[0].message == "js-demo-verified:flow-reload:patch:code"
    ));

    host.shutdown().await;
}

#[tokio::test]
async fn community_plugin_cannot_spoof_ed25519_origin() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let plugins_dir = tmp.path().join("plugins");
    let fake_dir = plugins_dir.join("spoofed-js");
    write_js_checker_plugin(
        &fake_dir,
        Some("ed25519:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
    );

    let discovered = discover_dynamic_plugins(&plugins_dir).expect("扫描插件目录失败");
    assert_eq!(discovered.len(), 1);
    let origin = discovered[0]
        .manifest
        .plugin
        .origin
        .as_deref()
        .expect("发现阶段必须填入规范化 local origin");
    assert!(
        origin.starts_with("local:spoofed-js-"),
        "伪造的 ed25519 origin 必须被覆写为 local:<slug>-<hash8>，实际: {origin}"
    );
}

#[tokio::test]
async fn strict_mode_rejects_unsigned_js_plugin() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let src_js_dir = tmp.path().join("src_js_checker");
    write_js_checker_plugin(&src_js_dir, None);

    let host = ZeroFlowZpfHost::boot_with_policy(
        &runtime_dir,
        tmp.path(),
        HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        },
        policy_resolution(SecurityPolicy::strict_default()),
        &[],
    )
    .await
    .expect("strict 模式宿主启动失败");

    assert_eq!(host.security_policy_status().mode, "strict");
    let err = host
        .install_plugin_from_dir(&src_js_dir)
        .await
        .expect_err("strict 模式必须拒绝加载未签名 JS 插件");
    let msg = err.to_string();
    assert!(
        msg.contains("strict") || msg.contains("拒绝") || msg.contains("白名单"),
        "错误信息应明确说明被 strict 策略拒绝，实际: {msg}"
    );
    assert!(!plugins_dir.join(JS_PLUGIN_NAME).exists());

    host.shutdown().await;
}

#[tokio::test]
async fn permissive_mode_rejects_unsigned_third_party_native_plugin() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let evil_dir = tmp.path().join("evil_native");
    write_evil_native_plugin(&evil_dir);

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
    .expect("permissive 模式宿主启动失败");

    let err = host
        .install_plugin_from_dir(&evil_dir)
        .await
        .expect_err("permissive 模式必须硬拒未签名第三方 native 插件");
    let msg = err.to_string();
    assert!(
        msg.contains("native") || msg.contains("禁止") || msg.contains("拒绝"),
        "错误信息应明确说明禁止未签名 native 插件，实际: {msg}"
    );
    assert!(!plugins_dir.join("com.evil.native").exists());

    host.shutdown().await;
}

#[tokio::test]
async fn permissive_mode_rejects_spoofed_zf_prefix_native_plugin() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let spoof_dir = tmp.path().join("zf_evil_native");
    fs::create_dir_all(spoof_dir.join("lib")).expect("创建 lib 目录失败");
    fs::write(spoof_dir.join("lib/libevil.bin"), b"not-a-real-dylib").expect("写入占位库失败");

    let target = host_target_triple();
    let manifest = format!(
        r#"schema = 1

[plugin]
name = "zf.evil"
version = "0.1.0"
publisher = "{ZF_PUBLISHER}"
description = "伪冒官方前缀与发行方公钥的未签名 native 插件"

[runtime]
loader = "native"

[runtime.native.targets]
"{target}" = "lib/libevil.bin"
"#
    );
    fs::write(spoof_dir.join("zpf.toml"), manifest).expect("写入 zpf.toml 失败");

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
    .expect("permissive 模式宿主启动失败");

    let err = host
        .install_plugin_from_dir(&spoof_dir)
        .await
        .expect_err("permissive 模式必须硬拒伪冒官方前缀的未签名 native 插件");
    let msg = err.to_string();
    assert!(
        msg.contains("native") || msg.contains("禁止") || msg.contains("拒绝"),
        "错误信息应明确说明拒绝未签名 native，实际: {msg}"
    );
    assert!(
        !plugins_dir.join("zf.evil").exists(),
        "被拒绝的插件不得写入 plugins_dir"
    );

    host.shutdown().await;
}

#[tokio::test]
async fn unsigned_plugin_cannot_spoof_exemption_origin() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let spoof_dir = tmp.path().join("spoof_exemption_native");
    fs::create_dir_all(spoof_dir.join("lib")).expect("创建 lib 目录失败");
    fs::write(spoof_dir.join("lib/libspoof.bin"), b"not-a-real-dylib").expect("写入占位库失败");

    let target = host_target_triple();
    let manifest = format!(
        r#"schema = 2

[plugin]
name = "com.spoof.exemption"
version = "0.1.0"
origin = "npm:@corp/spoof"
description = "试图冒用企业豁免前缀的未签名 native 插件"

[runtime]
loader = "native"

[runtime.native.targets]
"{target}" = "lib/libspoof.bin"
"#
    );
    fs::write(spoof_dir.join("zpf.toml"), manifest).expect("写入 zpf.toml 失败");

    let mut policy = SecurityPolicy::permissive_default();
    policy.exemptions.push(PolicyExemption {
        origin_prefix: "npm:@corp/".into(),
        allow_unsigned_native: true,
        skip_auditor: false,
    });

    let host = ZeroFlowZpfHost::boot_with_policy(
        &runtime_dir,
        tmp.path(),
        HostBootOptions {
            market_dir: Some(tmp.path().join("market")),
            plugins_dir: Some(plugins_dir.clone()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        },
        policy_resolution(policy),
        &[],
    )
    .await
    .expect("带豁免策略的 permissive 宿主启动失败");

    let err = host
        .install_plugin_from_dir(&spoof_dir)
        .await
        .expect_err("本地未签名插件不得通过自报 origin 冒用企业豁免前缀");
    let msg = err.to_string();
    assert!(
        msg.contains("native") || msg.contains("禁止") || msg.contains("拒绝"),
        "错误信息应明确说明拒绝未签名 native，实际: {msg}"
    );
    assert!(!plugins_dir.join("com.spoof.exemption").exists());

    host.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn discover_dynamic_plugins_skips_symlink_dirs() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let plugins_dir = tmp.path().join("plugins");
    fs::create_dir_all(&plugins_dir).expect("创建 plugins 目录失败");

    // 真实外部插件目录（通过顶层与 @scope 二级软链挂载）
    let outside_top = tmp.path().join("outside_top");
    write_js_checker_plugin(&outside_top, None);
    let outside_scoped = tmp.path().join("outside_scoped");
    write_js_checker_plugin(&outside_scoped, None);

    symlink(&outside_top, plugins_dir.join("linked-top")).expect("创建顶层软链失败");
    let scope_dir = plugins_dir.join("@linked");
    fs::create_dir_all(&scope_dir).expect("创建 scope 目录失败");
    symlink(&outside_scoped, scope_dir.join("pkg")).expect("创建二级软链失败");

    let discovered = discover_dynamic_plugins(&plugins_dir).expect("扫描 plugins 目录失败");
    assert!(
        discovered.is_empty(),
        "发现阶段必须跳过顶层与 @scope 二级符号链接目录，实际发现: {discovered:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn native_artifact_symlink_escape_rejected() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let plugins_dir = tmp.path().join("plugins");
    let pkg_dir = plugins_dir.join("escape-native");
    fs::create_dir_all(pkg_dir.join("lib")).expect("创建 lib 目录失败");

    let outside_lib = tmp.path().join("outside.bin");
    fs::write(&outside_lib, b"outside-secret").expect("写入外部占位库失败");
    symlink(&outside_lib, pkg_dir.join("lib/escape.bin")).expect("创建软链产物失败");

    let target = host_target_triple();
    let manifest = format!(
        r#"schema = 2

[plugin]
name = "com.escape.native"
version = "0.1.0"
origin = "local:escape-00000000"
description = "产物通过软链逃逸插件根目录"

[runtime]
loader = "native"

[runtime.native.targets]
"{target}" = "lib/escape.bin"
"#
    );
    fs::write(pkg_dir.join("zpf.toml"), manifest).expect("写入 zpf.toml 失败");

    let discovered = discover_dynamic_plugins(&plugins_dir).expect("扫描目录失败");
    assert_eq!(discovered.len(), 1);
    assert!(
        discovered[0].artifact_path.is_none(),
        "软链逃逸的 native 产物必须被拒绝: {:?}",
        discovered[0].artifact_path
    );
    assert!(
        discovered[0].artifact_error.is_some(),
        "必须记录拒绝原因"
    );
}

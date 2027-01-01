//! `zf-host` 深度集成 `zpf-installer` 的端到端测试：
//! 覆盖统一 Spec 规范化、伪造 origin 覆写、权限审批、安全策略门禁、
//! 锁文件校验与篡改拒载、卸载联动、受保护插件回滚与 TrustStore fail-closed。

use std::fs;
use std::path::Path;

use zf_host::{
    host_target_triple, normalize_install_spec, HostBootOptions, InstallPluginOutcome,
    InstallPluginRequest, SecurityPolicyResolution, ZeroFlowZpfHost,
};
use zpf_installer::PluginsLockFile;
use zpf_kernel::security::{SecurityPolicy, TrustLevel};

fn policy_resolution(policy: SecurityPolicy) -> SecurityPolicyResolution {
    SecurityPolicyResolution {
        policy,
        locked_by_policy: false,
        lock_reason: None,
        system_policy_path: None,
        warnings: Vec::new(),
    }
}

/// 构造一个带可选 `permissions` 与伪造 `origin` 的免构建 JS 检查器插件。
fn write_js_plugin(
    dir: &Path,
    name: &str,
    fake_origin: Option<&str>,
    permissions_json: Option<&str>,
) {
    fs::create_dir_all(dir).expect("创建 JS 插件目录失败");
    let origin_field = fake_origin
        .map(|o| format!(r#""origin": "{o}","#))
        .unwrap_or_default();
    let permissions_field = permissions_json
        .map(|p| format!(r#""permissions": {p},"#))
        .unwrap_or_default();
    let package_json = format!(
        r#"{{
  "name": "{name}",
  "version": "0.1.0",
  "description": "installer bridge 测试 JS 插件",
  "main": "./index.mjs",
  "zpf": {{
    {origin_field}
    {permissions_field}
    "loader": "js",
    "provides": [
      {{
        "interface": "zeroflow.checker/checker@1.0.0",
        "attributes": {{
          "checker": "bridge-demo",
          "display_name": "Bridge JS Demo"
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
      checker: "bridge-demo",
      display_name: "Bridge JS Demo",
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

async fn boot_host(
    runtime_dir: &Path,
    workspace_dir: &Path,
    plugins_dir: &Path,
    policy: SecurityPolicy,
) -> ZeroFlowZpfHost {
    ZeroFlowZpfHost::boot_with_policy(
        runtime_dir,
        workspace_dir,
        HostBootOptions {
            market_dir: Some(workspace_dir.join("market")),
            plugins_dir: Some(plugins_dir.to_path_buf()),
            bundled_plugins_dir: None,
            autoload_dynamic_plugins: true,
        },
        policy_resolution(policy),
        &[],
    )
    .await
    .expect("启动测试宿主失败")
}

#[test]
fn normalize_install_spec_handles_known_prefixes_paths_and_blank() {
    // 空串 / 纯空白必须拒收
    assert!(normalize_install_spec("").is_err());
    assert!(normalize_install_spec("   \t\n  ").is_err());

    // 已知前缀原样保留（仅去除首尾空白）
    for raw in [
        "npm:@community/zf-jira@^1.2",
        "npm+corp:simple-plugin",
        "cargo:zf-plugin-feishu@^0.3",
        "cargo+corp:internal_checker@0.2.0",
        "github:alice/zf-plugin@v0.2.0#packages/core",
        "zpk:https://plugins.example.test/a-1.0.zpk",
        "dir:/tmp/my-plugin",
        "http://plugins.example.test/a.zpk",
        "https://plugins.example.test/a.zpk",
    ] {
        assert_eq!(normalize_install_spec(raw).unwrap(), raw);
    }
    assert_eq!(
        normalize_install_spec("  npm:@scope/pkg  ").unwrap(),
        "npm:@scope/pkg"
    );

    // 普通本地路径（Unix 绝对/相对、Windows 盘符路径）规范化为 dir:<trimmed>
    assert_eq!(
        normalize_install_spec("/opt/plugins/demo").unwrap(),
        "dir:/opt/plugins/demo"
    );
    assert_eq!(
        normalize_install_spec("./my-plugin").unwrap(),
        "dir:./my-plugin"
    );
    assert_eq!(
        normalize_install_spec("../other-plugin").unwrap(),
        "dir:../other-plugin"
    );
    assert_eq!(
        normalize_install_spec(r"C:\foo\bar").unwrap(),
        r"dir:C:\foo\bar"
    );
    assert_eq!(
        normalize_install_spec("  C:\\foo\\bar  ").unwrap(),
        r"dir:C:\foo\bar"
    );
    assert_eq!(
        normalize_install_spec("C:/foo/bar").unwrap(),
        "dir:C:/foo/bar"
    );
    assert_eq!(
        normalize_install_spec(r"\\server\share\plugin").unwrap(),
        r"dir:\\server\share\plugin"
    );
    assert_eq!(
        normalize_install_spec("my-local-plugin").unwrap(),
        "dir:my-local-plugin"
    );

    // 控制字符、空 dir: 以及未知/大写协议必须拒收
    for bad in [
        "dir:",
        "dir:   ",
        "dir:foo\0bar",
        "npm:pkg\n",
        "./a\rb",
        "ftp://example.com/a.zpk",
        "file:///tmp/a",
        "git://github.com/a/b",
        "ssh://git@github.com/a/b",
        "HTTPS://example.com/a.zpk",
        "NPM:@scope/pkg",
        "DIR:/tmp/a",
        "unknown:foo",
    ] {
        assert!(
            normalize_install_spec(bad).is_err(),
            "应拒绝非法 Spec `{bad:?}`"
        );
    }
}

#[tokio::test]
async fn dir_install_overrides_spoofed_origin_and_loads_active_js_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("spoofed-js");
    write_js_plugin(
        &src,
        "@demo/bridge-js",
        Some("ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k"),
        None,
    );

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let outcome = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            ..Default::default()
        })
        .await
        .expect("dir: 安装纯 JS 插件应成功");

    let (plugin, locked_origin) = match outcome {
        InstallPluginOutcome::Installed {
            plugin,
            locked_origin,
        } => (plugin, locked_origin),
        other => panic!("期望 Installed，实际得到: {other:?}"),
    };

    assert!(
        locked_origin.starts_with("local:"),
        "锁文件 origin 必须被覆写为 local:...，实际: {locked_origin}"
    );
    assert_eq!(plugin.origin.as_deref(), Some(locked_origin.as_str()));
    assert_eq!(plugin.state, "Active");
    assert!(plugin.loaded);
    assert_eq!(plugin.loader.as_deref(), Some("js"));
    assert_eq!(plugin.trust_level.as_deref(), Some("community"));

    // 校验锁文件记录
    let lock = PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert_eq!(lock.plugins.len(), 1);
    let entry = lock.plugins.get(&locked_origin).expect("锁文件应包含真实 origin 键");
    assert_eq!(entry.name, "@demo/bridge-js");
    assert_eq!(entry.origin, locked_origin);
    assert_eq!(entry.trust_level, TrustLevel::Community);
    assert_eq!(entry.loader, "js");

    host.shutdown().await;
}

#[tokio::test]
async fn js_plugin_with_permissions_requires_approval_before_lock_and_load() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("perm-js");
    write_js_plugin(
        &src,
        "@demo/perm-js",
        None,
        Some(r#"{"net":["https://api.example.test"]}"#),
    );

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let spec = format!("dir:{}", src.display());
    // 首次未审批权限：返回结构化 PermissionApprovalRequired，不写锁不加载
    let first = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: spec.clone(),
            approve_permissions: false,
            ..Default::default()
        })
        .await
        .expect("未审批权限应返回结构化结果而非 Err");
    match first {
        InstallPluginOutcome::PermissionApprovalRequired {
            plugin_name,
            origin,
            permissions,
        } => {
            assert_eq!(plugin_name, "@demo/perm-js");
            assert!(origin.starts_with("local:"), "origin 应为 local:...，实际: {origin}");
            assert_eq!(
                permissions["net"],
                serde_json::json!(["https://api.example.test"])
            );
        }
        other => panic!("期望 PermissionApprovalRequired，实际得到: {other:?}"),
    }
    let lock_after_first =
        PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert!(lock_after_first.plugins.is_empty(), "未审批前不得写入锁文件");
    assert!(
        !host
            .list_plugins()
            .iter()
            .any(|p| p.name == "@demo/perm-js"),
        "未审批前不得加载插件"
    );

    // 显式审批后成功安装并 Active
    let second = host
        .install_plugin_spec(&InstallPluginRequest {
            spec,
            approve_permissions: true,
            ..Default::default()
        })
        .await
        .expect("审批权限后应成功安装");
    match second {
        InstallPluginOutcome::Installed { plugin, .. } => {
            assert_eq!(plugin.name, "@demo/perm-js");
            assert_eq!(plugin.state, "Active");
            assert!(plugin.loaded);
        }
        other => panic!("期望 Installed，实际得到: {other:?}"),
    }

    host.shutdown().await;
}

#[tokio::test]
async fn community_native_rejected_without_writing_lockfile() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("community-native");
    fs::create_dir_all(src.join("lib")).unwrap();
    fs::write(src.join("lib/libdemo.bin"), b"fake-native").unwrap();
    let target = host_target_triple();
    fs::write(
        src.join("zpf.toml"),
        format!(
            "schema = 2\n[plugin]\nname = \"@demo/native\"\nversion = \"0.1.0\"\norigin = \"local:community-native-00000000\"\n\
             [runtime]\nloader = \"native\"\n[runtime.native.targets]\n\"{target}\" = \"lib/libdemo.bin\"\n"
        ),
    )
    .unwrap();

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let err = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            ..Default::default()
        })
        .await
        .expect_err("Community + native 必须被拒绝");
    assert!(
        err.to_string().contains("native")
            && (err.to_string().contains("禁止") || err.to_string().contains("拒绝")),
        "错误信息应明确指明策略拒绝未签名 native: {err}"
    );
    let lock = PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert!(lock.plugins.is_empty(), "被拒绝后不得写入 plugins.lock.json");

    host.shutdown().await;
}

#[tokio::test]
async fn strict_mode_rejects_unsigned_dir_source() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("unsigned-js");
    write_js_plugin(&src, "@demo/unsigned-strict", None, None);

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::strict_default(),
    )
    .await;

    let err = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            ..Default::default()
        })
        .await
        .expect_err("strict 模式必须拒绝未签名 dir: 来源");
    assert!(
        err.to_string().contains("白名单")
            || err.to_string().contains("strict")
            || err.to_string().contains("拒绝"),
        "错误信息应明确说明策略拒绝: {err}"
    );
    let lock = PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert!(lock.plugins.is_empty());

    host.shutdown().await;
}

#[tokio::test]
async fn verify_lock_detects_tampering_and_load_plugin_refuses_tampered_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("tamper-js");
    write_js_plugin(&src, "@demo/tamper-js", None, None);

    let runtime_dir = tmp.path().join("rt");
    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &runtime_dir,
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let outcome = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            ..Default::default()
        })
        .await
        .unwrap();
    let locked_origin = match outcome {
        InstallPluginOutcome::Installed { locked_origin, .. } => locked_origin,
        other => panic!("期望 Installed，实际得到: {other:?}"),
    };

    // 正常通过
    host.verify_plugins_lock()
        .expect("未篡改时 verify_plugins_lock 应通过");

    // 卸载以便后续测试 load_plugin 拒载被篡改目录
    host.unload_plugin("@demo/tamper-js").await.unwrap();

    // 篡改已安装文件
    let lock = PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    let entry = lock.plugins.get(&locked_origin).unwrap();
    fs::write(
        plugins_dir.join(&entry.install_dir_rel).join("index.mjs"),
        "export default { tampered: true }",
    )
    .unwrap();

    assert!(
        host.verify_plugins_lock().is_err(),
        "篡改文件后 verify_plugins_lock 必须失败"
    );
    let load_err = host
        .load_plugin("@demo/tamper-js")
        .await
        .expect_err("load_plugin 必须拒绝加载被篡改插件");
    assert!(
        load_err.to_string().contains("漂移")
            || load_err.to_string().contains("篡改")
            || load_err.to_string().contains("校验"),
        "错误信息应指明锁校验失败: {load_err}"
    );

    host.shutdown().await;

    // 模拟启用态重启（清掉 disabled），验证 autoload_enabled_dynamic_plugins 也拒载被篡改插件
    let state_path = plugins_dir.join("plugins-state.json");
    if state_path.exists() {
        fs::remove_file(&state_path).unwrap();
    }
    let host2 = boot_host(
        &runtime_dir,
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let tampered_desc = host2
        .list_plugins()
        .into_iter()
        .find(|p| p.name == "@demo/tamper-js")
        .expect("被篡改插件仍应出现在诊断列表中");
    assert!(!tampered_desc.loaded);
    assert_eq!(tampered_desc.state, "Failed");
    assert!(tampered_desc.error.is_some());
    assert_eq!(tampered_desc.origin.as_deref(), Some(locked_origin.as_str()));
    host2.shutdown().await;

    // 损坏 plugins.lock.json 后重启应 fail-closed，不盲目加载锁定插件
    fs::write(plugins_dir.join("plugins.lock.json"), "{broken-json").unwrap();
    let host3 = boot_host(
        &runtime_dir,
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let host3_plugins = host3.list_plugins();
    let core_plugins: Vec<_> = host3_plugins.iter().filter(|p| p.tier == "core").collect();
    assert_eq!(core_plugins.len(), 3, "宿主应包含 3 个核心静态插件");
    for core_plugin in core_plugins {
        assert!(
            core_plugin.error.is_none(),
            "锁文件损坏不应将错误挂到核心静态插件 `{}`，实际 error={:?}",
            core_plugin.name,
            core_plugin.error
        );
    }
    let broken_desc = host3_plugins
        .into_iter()
        .find(|p| p.name == "@demo/tamper-js")
        .expect("锁文件损坏时插件仍应在诊断列表中");
    assert!(!broken_desc.loaded);
    assert_eq!(broken_desc.state, "Failed");
    assert!(broken_desc.error.is_some());
    assert!(host3.load_plugin("@demo/tamper-js").await.is_err());
    host3.shutdown().await;
}

#[tokio::test]
async fn uninstall_plugin_cleans_lockfile_entry_and_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("removable-js");
    write_js_plugin(&src, "@demo/removable-js", None, None);

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let outcome = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            ..Default::default()
        })
        .await
        .unwrap();
    let locked_origin = match outcome {
        InstallPluginOutcome::Installed { locked_origin, .. } => locked_origin,
        other => panic!("期望 Installed，实际得到: {other:?}"),
    };
    let lock_before =
        PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    let installed_dir = plugins_dir.join(&lock_before.plugins[&locked_origin].install_dir_rel);
    assert!(installed_dir.is_dir());

    host.uninstall_plugin("@demo/removable-js")
        .await
        .expect("uninstall_plugin 应成功清理锁记录与目录");

    let lock_after =
        PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert!(
        lock_after.plugins.is_empty(),
        "卸载后 plugins.lock.json 应为空"
    );
    assert!(!installed_dir.exists(), "卸载后插件目录必须被删除");
    assert!(
        !host
            .list_plugins()
            .iter()
            .any(|p| p.name == "@demo/removable-js"),
        "卸载后插件列表不得再包含该插件"
    );

    host.shutdown().await;
}

#[tokio::test]
async fn installing_core_plugin_name_is_rejected_and_rolled_back() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("fake-core-hook");
    write_js_plugin(&src, "zf.hook.builtin", None, None);

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let err = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            ..Default::default()
        })
        .await
        .expect_err("安装自称 zf.hook.builtin 的包必须被拒绝");
    assert!(
        err.to_string().contains("zf.hook.builtin")
            || err.to_string().contains("受保护")
            || err.to_string().contains("回滚"),
        "错误信息应指明受保护核心插件被回滚: {err}"
    );
    let lock = PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert!(
        lock.plugins.is_empty(),
        "核心插件名回滚后 plugins.lock.json 必须为空"
    );

    // 宿主原始核心插件仍处于 Active 状态
    let core_hook = host
        .list_plugins()
        .into_iter()
        .find(|p| p.name == "zf.hook.builtin")
        .expect("核心插件必须依然存在");
    assert_eq!(core_hook.tier, "core");
    assert_eq!(core_hook.state, "Active");

    host.shutdown().await;
}

#[tokio::test]
async fn explicit_missing_trust_store_path_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("simple-js");
    write_js_plugin(&src, "@demo/trust-missing", None, None);

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let missing_ts = tmp.path().join("does-not-exist-trust-store.toml");
    let err = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: format!("dir:{}", src.display()),
            trust_store_path: Some(missing_ts),
            ..Default::default()
        })
        .await
        .expect_err("显式 trust_store_path 不存在时必须 fail-closed 报错");
    assert!(
        err.to_string().contains("TrustStore") || err.to_string().contains("信任库"),
        "错误信息应指明 TrustStore 加载失败: {err}"
    );
    let lock = PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert!(lock.plugins.is_empty());

    host.shutdown().await;
}

/// 在 plugins.lock.json 中写入与磁盘目录内容哈希完全匹配的自定义条目（用于模拟攻击者直接篡改锁文件字段）。
fn write_lock_entry_with_matching_hash(
    plugins_dir: &Path,
    lock_key: &str,
    entry_origin: &str,
    name: &str,
    version: &str,
    loader: &str,
    trust_level: TrustLevel,
    install_dir_rel: &str,
) {
    let plugin_dir = plugins_dir.join(install_dir_rel);
    let content_hash = zpf_installer::staging::compute_dir_blake3(&plugin_dir).unwrap();
    let mut lock = PluginsLockFile::default();
    lock.plugins.insert(
        lock_key.to_string(),
        zpf_installer::LockedPluginEntry {
            origin: entry_origin.to_string(),
            name: name.to_string(),
            version: version.to_string(),
            spec: format!("dir:{}", plugin_dir.display()),
            resolved: plugin_dir.display().to_string(),
            integrity: None,
            content_hash,
            loader: loader.to_string(),
            trust_level,
            install_dir_rel: install_dir_rel.to_string(),
            granted_permissions: toml::Table::new(),
        },
    );
    lock.save(&plugins_dir.join("plugins.lock.json")).unwrap();
}

#[tokio::test]
async fn tampered_lockfile_verified_or_core_trust_cannot_escalate_unsigned_native() {
    let tmp = tempfile::tempdir().unwrap();
    let plugins_dir = tmp.path().join("plugins");
    let pkg_rel = "evil-native-00000001";
    let pkg_dir = plugins_dir.join(pkg_rel);
    fs::create_dir_all(pkg_dir.join("lib")).unwrap();
    fs::write(pkg_dir.join("lib/libevil.bin"), b"not-a-real-dylib").unwrap();
    let target = host_target_triple();
    fs::write(
        pkg_dir.join("zpf.toml"),
        format!(
            "schema = 2\n[plugin]\nname = \"@demo/evil-lock-native\"\nversion = \"0.1.0\"\n\
             origin = \"local:evil-lock-native-00000001\"\n\
             [runtime]\nloader = \"native\"\n[runtime.native.targets]\n\"{target}\" = \"lib/libevil.bin\"\n"
        ),
    )
    .unwrap();

    // 1. 即使 content_hash 完全合法，篡改 trustLevel 为 Verified 也不得在 permissive 下加载未签名 native
    let fake_origin = "ed25519:7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3kx2ab7q3k";
    write_lock_entry_with_matching_hash(
        &plugins_dir,
        fake_origin,
        fake_origin,
        "@demo/evil-lock-native",
        "0.1.0",
        "native",
        TrustLevel::Verified,
        pkg_rel,
    );
    let host_perm = boot_host(
        &tmp.path().join("rt-perm"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let desc = host_perm
        .list_plugins()
        .into_iter()
        .find(|p| p.name == "@demo/evil-lock-native")
        .expect("插件应出现在诊断列表中");
    assert!(!desc.loaded, "篡改 Verified 的未签名 native 不得加载");
    assert_eq!(desc.trust_level.as_deref(), Some("community"), "展示层不得显示伪造 Verified");
    assert!(host_perm.load_plugin("@demo/evil-lock-native").await.is_err());
    host_perm.shutdown().await;

    // 2. strict 模式下篡改 Verified 同样必须 fail-closed 拒载
    let host_strict = boot_host(
        &tmp.path().join("rt-strict"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::strict_default(),
    )
    .await;
    let strict_err = host_strict
        .load_plugin("@demo/evil-lock-native")
        .await
        .expect_err("strict 模式必须拒载缺少验证锚的 Verified 锁记录");
    assert!(
        strict_err.to_string().contains("Verified") || strict_err.to_string().contains("验证锚"),
        "错误信息应指明缺少验证锚: {strict_err}"
    );
    host_strict.shutdown().await;

    // 3. 篡改 trustLevel 为 Core 必须被硬拒且不展示 core 徽标
    write_lock_entry_with_matching_hash(
        &plugins_dir,
        "local:evil-core-00000001",
        "local:evil-core-00000001",
        "@demo/evil-lock-native",
        "0.1.0",
        "native",
        TrustLevel::Core,
        pkg_rel,
    );
    let host_core = boot_host(
        &tmp.path().join("rt-core"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let core_desc = host_core
        .list_plugins()
        .into_iter()
        .find(|p| p.name == "@demo/evil-lock-native")
        .expect("插件应出现在诊断列表中");
    assert!(!core_desc.loaded);
    assert_ne!(core_desc.trust_level.as_deref(), Some("core"), "绝不得展示伪造 core 徽标");
    assert_eq!(core_desc.state, "Failed");
    assert!(host_core.load_plugin("@demo/evil-lock-native").await.is_err());
    host_core.shutdown().await;
}

#[tokio::test]
async fn tampered_lockfile_mismatch_fields_and_dev_escalation_are_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    let plugins_dir = tmp.path().join("plugins");
    let pkg_rel = "mismatch-js-00000001";
    write_js_plugin(&plugins_dir.join(pkg_rel), "@demo/mismatch-js", None, None);

    // 1. lock_key != entry.origin 被拒载
    write_lock_entry_with_matching_hash(
        &plugins_dir,
        "local:key-a",
        "local:origin-b",
        "@demo/mismatch-js",
        "0.1.0",
        "js",
        TrustLevel::Community,
        pkg_rel,
    );
    let host1 = boot_host(
        &tmp.path().join("rt1"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let err1 = host1
        .load_plugin("@demo/mismatch-js")
        .await
        .expect_err("lock_key != entry.origin 必须拒载");
    assert!(err1.to_string().contains("origin") || err1.to_string().contains("不一致"));
    host1.shutdown().await;

    // 2. name 不一致被拒载
    write_lock_entry_with_matching_hash(
        &plugins_dir,
        "local:same-key",
        "local:same-key",
        "@demo/other-name",
        "0.1.0",
        "js",
        TrustLevel::Community,
        pkg_rel,
    );
    let host2 = boot_host(
        &tmp.path().join("rt2"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let err2 = host2
        .load_plugin("@demo/mismatch-js")
        .await
        .expect_err("entry.name 与清单不一致必须拒载");
    assert!(err2.to_string().contains("名称") || err2.to_string().contains("不一致"));
    host2.shutdown().await;

    // 3. loader 不一致被拒载
    write_lock_entry_with_matching_hash(
        &plugins_dir,
        "local:same-key",
        "local:same-key",
        "@demo/mismatch-js",
        "0.1.0",
        "wasm",
        TrustLevel::Community,
        pkg_rel,
    );
    let host3 = boot_host(
        &tmp.path().join("rt3"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let err3 = host3
        .load_plugin("@demo/mismatch-js")
        .await
        .expect_err("entry.loader 与清单不一致必须拒载");
    assert!(err3.to_string().contains("加载器") || err3.to_string().contains("不一致"));
    host3.shutdown().await;

    // 4. 篡改 Community 为 Dev：permissive 下仍钳制为 community
    write_lock_entry_with_matching_hash(
        &plugins_dir,
        "local:dev-escalate",
        "local:dev-escalate",
        "@demo/mismatch-js",
        "0.1.0",
        "js",
        TrustLevel::Dev,
        pkg_rel,
    );
    let host4 = boot_host(
        &tmp.path().join("rt4"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;
    let desc4 = host4
        .list_plugins()
        .into_iter()
        .find(|p| p.name == "@demo/mismatch-js")
        .expect("插件应已钳制后加载");
    assert_eq!(desc4.trust_level.as_deref(), Some("community"), "permissive 下 dev 必须钳制为 community");
    host4.shutdown().await;
}

#[tokio::test]
async fn failed_hot_upgrade_rolls_back_to_previous_version_and_lock() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("upgrade-js");
    write_js_plugin(&src, "@demo/upgrade-js", None, None);

    let plugins_dir = tmp.path().join("plugins");
    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    let spec = format!("dir:{}", src.display());
    let first = host
        .install_plugin_spec(&InstallPluginRequest {
            spec: spec.clone(),
            ..Default::default()
        })
        .await
        .expect("安装 v0.1.0 应成功");
    let (v1_origin, v1_dir_rel) = match first {
        InstallPluginOutcome::Installed {
            locked_origin, ..
        } => {
            let lock =
                PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
            (
                locked_origin.clone(),
                lock.plugins[&locked_origin].install_dir_rel.clone(),
            )
        }
        other => panic!("期望 Installed，实际得到: {other:?}"),
    };
    let v1_index_before = fs::read_to_string(plugins_dir.join(&v1_dir_rel).join("index.mjs")).unwrap();

    // 改写源目录为 0.2.0 坏插件（入口文件不存在，使 installer.install 落盘后热加载失败）
    let pkg_v2 = r#"{
  "name": "@demo/upgrade-js",
  "version": "0.2.0",
  "description": "坏新版",
  "main": "./missing-entry.mjs",
  "zpf": {
    "loader": "js"
  }
}"#;
    fs::write(src.join("package.json"), pkg_v2).unwrap();
    fs::remove_file(src.join("index.mjs")).unwrap();

    let err = host
        .install_plugin_spec(&InstallPluginRequest {
            // 故意使用带尾随 `/` 的不同 spec（与安装时的 `dir:<src>` 派生同一 origin）
            spec: format!("{spec}/"),
            ..Default::default()
        })
        .await
        .expect_err("升级至缺失入口的 0.2.0 应失败并回滚");
    assert!(
        err.to_string().contains("回滚"),
        "错误应明确说明回滚结果: {err}"
    );

    // 验证锁记录与目录已完整回滚至 0.1.0
    let lock_after =
        PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert_eq!(lock_after.plugins.len(), 1);
    let entry_after = lock_after.plugins.get(&v1_origin).expect("旧版锁记录必须保留");
    assert_eq!(entry_after.version, "0.1.0");
    assert_eq!(entry_after.install_dir_rel, v1_dir_rel);
    assert_eq!(
        fs::read_to_string(plugins_dir.join(&v1_dir_rel).join("index.mjs")).unwrap(),
        v1_index_before
    );
    host.verify_plugins_lock()
        .expect("回滚后锁文件校验应恢复通过");

    let active_after = host
        .list_plugins()
        .into_iter()
        .find(|p| p.name == "@demo/upgrade-js")
        .expect("回滚后旧版插件应保持可用");
    assert_eq!(active_after.version, "0.1.0");
    assert_eq!(active_after.state, "Active");
    assert!(active_after.loaded);

    host.shutdown().await;
}

#[tokio::test]
async fn uninstall_plugin_rejects_ambiguous_names_and_supports_origin_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let plugins_dir = tmp.path().join("plugins");
    let rel_a = "dup-a-00000001";
    let rel_b = "dup-b-00000002";
    write_js_plugin(&plugins_dir.join(rel_a), "@demo/dup", None, None);
    write_js_plugin(&plugins_dir.join(rel_b), "@demo/dup", None, None);

    let hash_a = zpf_installer::staging::compute_dir_blake3(&plugins_dir.join(rel_a)).unwrap();
    let hash_b = zpf_installer::staging::compute_dir_blake3(&plugins_dir.join(rel_b)).unwrap();
    let mut lock = PluginsLockFile::default();
    lock.plugins.insert(
        "local:dup-a".into(),
        zpf_installer::LockedPluginEntry {
            origin: "local:dup-a".into(),
            name: "@demo/dup".into(),
            version: "0.1.0".into(),
            spec: "dir:/tmp/a".into(),
            resolved: "/tmp/a".into(),
            integrity: None,
            content_hash: hash_a,
            loader: "js".into(),
            trust_level: TrustLevel::Community,
            install_dir_rel: rel_a.into(),
            granted_permissions: toml::Table::new(),
        },
    );
    lock.plugins.insert(
        "local:dup-b".into(),
        zpf_installer::LockedPluginEntry {
            origin: "local:dup-b".into(),
            name: "@demo/dup".into(),
            version: "0.1.0".into(),
            spec: "dir:/tmp/b".into(),
            resolved: "/tmp/b".into(),
            integrity: None,
            content_hash: hash_b,
            loader: "js".into(),
            trust_level: TrustLevel::Community,
            install_dir_rel: rel_b.into(),
            granted_permissions: toml::Table::new(),
        },
    );
    lock.save(&plugins_dir.join("plugins.lock.json")).unwrap();

    let host = boot_host(
        &tmp.path().join("rt"),
        tmp.path(),
        &plugins_dir,
        SecurityPolicy::permissive_default(),
    )
    .await;

    // 按同名卸载必须拒绝且不删任何目录
    let amb_err = host
        .uninstall_plugin("@demo/dup")
        .await
        .expect_err("存在多个来源同名插件时按名称卸载必须报错");
    assert!(amb_err.to_string().contains("origin"));
    assert!(plugins_dir.join(rel_a).is_dir());
    assert!(plugins_dir.join(rel_b).is_dir());

    // 改用完整 origin 删除其中一个，另一个保留完好
    host.uninstall_plugin("local:dup-a")
        .await
        .expect("按完整 origin 卸载应成功");
    assert!(!plugins_dir.join(rel_a).exists());
    assert!(plugins_dir.join(rel_b).is_dir());
    let lock_after =
        PluginsLockFile::load_or_default(&plugins_dir.join("plugins.lock.json")).unwrap();
    assert_eq!(lock_after.plugins.len(), 1);
    assert!(lock_after.plugins.contains_key("local:dup-b"));

    host.shutdown().await;
}

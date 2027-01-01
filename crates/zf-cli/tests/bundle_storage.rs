//! 直接运行 CLI，验证不同进程与桌面端共享组合包配置。

use serde_json::{json, Value};
use std::{fs, path::Path, process::Output};

fn bundle(root: &Path, args: &[&str]) -> Output {
    let tmp = root.join("tmp");
    fs::create_dir_all(&tmp).unwrap();
    fs::create_dir_all(root.join("bundled")).unwrap();
    let output = zf_vault::proc::hidden_command(env!("CARGO_BIN_EXE_zf"))
        .current_dir(root)
        .env_remove("ZEROFLOW_SECURITY_MODE")
        .env_remove("ZPF_SECURITY_MODE")
        .env_remove("ZEROFLOW_SYSTEM_POLICY_FILE")
        .env_remove("ZEROFLOW_PLUGINS_DIR")
        .env_remove("ZF_RUN_TOKEN")
        .env("ZEROFLOW_HOME", root.join("home"))
        .env("ZEROFLOW_BUNDLED_PLUGINS_DIR", root.join("bundled"))
        .env("TMPDIR", &tmp)
        .env("TMP", &tmp)
        .env("TEMP", &tmp)
        .args(["plugin", "bundle"])
        .args(args)
        .args(["--output", "json"])
        .output()
        .unwrap();
    assert!(!fs::read_dir(tmp).unwrap().any(|entry| entry
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with("zf-plugin-cli-")));
    output
}

fn success(root: &Path, args: &[&str]) -> Value {
    let output = bundle(root, args);
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

const EXPORT: &[&str] = &["export", "--id", "snapshot", "--name", "导出"];

#[test]
fn readonly_commands_do_not_initialize_desktop_storage() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    success(root, &["list"]);
    success(root, EXPORT);
    for name in ["desktop.db", "secrets", "bundles", "plugins"] {
        assert!(!root.join("home").join(name).exists(), "{name}");
    }
}

#[test]
fn apply_and_switch_persist_overlays_before_desktop_first_launch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let plugin = root.join("ext");
    fs::create_dir(&plugin).unwrap();
    fs::write(
        plugin.join("package.json"),
        json!({
            "name": "@test/storage", "version": "1.0.0", "main": "./index.mjs",
            "zeroflow": {
                "loader": "js", "provides": ["zeroflow.extension/extension@1.0.0"],
                "requires": ["zeroflow.host/host-api@^1.0"]
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        plugin.join("index.mjs"),
        r#"
import { defineZeroFlowPlugin } from "@zeroflow/plugin-sdk";
export default defineZeroFlowPlugin(async (ctx) => {
  ctx.settingsSchema({ type: "object", properties: { endpoint: { type: "string" } } });
});
"#,
    )
    .unwrap();
    fs::write(
        root.join("bundle.json"),
        json!({
            "schema": 1, "id": "storage", "name": "配置测试", "version": "1.0.0",
            "plugins": [{"name": "@test/storage", "spec": format!("dir:{}", plugin.display()),
                "enabled": true, "config_overlay": {"endpoint": "base"}}],
            "profiles": {"prod": {"config_overrides": {"@test/storage": {"endpoint": "prod"}}}}
        })
        .to_string(),
    )
    .unwrap();
    let result = success(root, &["apply", "bundle.json"]);
    assert_eq!(
        result["plugin_results"][0]["config_applied"], true,
        "{result}"
    );
    let db = root.join("home/desktop.db");
    assert!(db.is_file());
    let endpoint =
        || success(root, EXPORT)["manifest"]["plugins"][0]["config_overlay"]["endpoint"].clone();
    assert_eq!(endpoint(), "base");

    // 模拟已有组合包与安装目录，但尚未创建桌面库的旧版 CLI 环境。
    fs::remove_file(&db).unwrap();
    success(root, &["switch", "storage", "--profile", "prod"]);
    assert!(db.is_file());
    assert_eq!(endpoint(), "prod");
}

#[test]
fn relative_plugin_directory_keeps_bundle_storage_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("bundle.json"),
        r#"{"schema":1,"id":"isolated","name":"独立目录","version":"1.0.0"}"#,
    )
    .unwrap();
    success(root, &["apply", "bundle.json", "--plugins-dir", "plugins"]);
    assert!(root.join("desktop.db").is_file());
    assert!(root.join("bundles/isolated.json").is_file());
    assert!(!root.join("home/desktop.db").exists());
    let list = success(root, &["list", "--plugins-dir", "plugins"]);
    assert_eq!(list[0]["manifest"]["id"], "isolated");
}

#[test]
fn broken_desktop_database_stops_bundle_writes_before_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("home")).unwrap();
    let db = root.join("home/desktop.db");
    fs::write(&db, b"invalid sqlite database").unwrap();
    fs::write(
        root.join("bundle.json"),
        r#"{"schema":1,"id":"empty","name":"空包","version":"1.0.0","plugins":[]}"#,
    )
    .unwrap();
    for args in [["apply", "bundle.json"], ["switch", "empty"]] {
        let output = bundle(root, &args);
        assert!(!output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("desktop.db"),
            "{output:?}"
        );
    }
    assert!(!root.join("home/bundles/empty.json").exists());
    assert_eq!(fs::read(db).unwrap(), b"invalid sqlite database");
}

#[test]
fn export_rejects_unusable_existing_desktop_database() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("home")).unwrap();
    let db = root.join("home/desktop.db");
    let assert_rejected = || {
        let args = [EXPORT, &["--out", "result.toml"]].concat();
        let output = bundle(root, &args);
        assert!(!output.status.success(), "{output:?}");
        assert!(String::from_utf8_lossy(&output.stderr).contains("desktop.db"));
        assert!(!root.join("result.toml").exists());
    };
    fs::write(&db, b"invalid sqlite database").unwrap();
    assert_rejected();
    assert_eq!(fs::read(&db).unwrap(), b"invalid sqlite database");
    fs::remove_file(&db).unwrap();
    fs::create_dir(&db).unwrap();
    assert_rejected();
    #[cfg(unix)]
    {
        fs::remove_dir(&db).unwrap();
        let missing = root.join("missing.db");
        std::os::unix::fs::symlink(&missing, &db).unwrap();
        assert_rejected();
        assert!(!missing.exists());
    }
}

#[test]
fn first_list_of_legacy_bundle_hides_both_unverified_overlays() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let bundles = root.join("home/bundles");
    fs::create_dir_all(&bundles).unwrap();
    let path = bundles.join("legacy.json");
    // 直接写入旧记录，确保在首次列出前没有 apply 或 switch 代为清洗。
    let raw = serde_json::to_vec(&json!({
        "manifest": {
            "schema": 1, "id": "legacy", "name": "旧组合包", "version": "1.0.0",
            "plugins": [{"name": "@test/legacy", "spec": format!("dir:{}", root.join("ext").display()),
                "config_overlay": {"api_key": "legacy-base-sensitive-value"}}],
            "profiles": {"prod": {"config_overrides": {"@test/legacy": {"api_key": "legacy-profile-sensitive-value"}}}}
        },
        "updated_at": "2026-12-31T00:00:00Z"
    })).unwrap();
    fs::write(&path, &raw).unwrap();
    let output = bundle(root, &["list"]);
    assert!(output.status.success());
    let records: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(records[0]["manifest"]["id"], "legacy");
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(!text.contains("legacy-base-sensitive-value"));
        assert!(!text.contains("legacy-profile-sensitive-value"));
    }
    assert_eq!(fs::read(path).unwrap(), raw);
}

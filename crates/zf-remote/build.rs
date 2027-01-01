use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// 与 `zf-host::CORE_PLUGIN_NAMES` / `scripts/build-plugins.mjs` 保持严格一致：
/// 3 个静态嵌入核心必须插件不作为普通动态库单独构建与分发。
const CORE_PLUGIN_CRATES: &[&str] = &[
    "zf-hook-builtin",
    "zf-vcs-git",
    "zf-checker-builtin",
];

fn parse_plugin_name_from_zpf_toml(raw: &str, path: &Path) -> String {
    let mut in_plugin_section = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_plugin_section = trimmed == "[plugin]";
            continue;
        }
        if !in_plugin_section {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("name") {
            let rest = rest.trim_start();
            if let Some(val) = rest.strip_prefix('=') {
                let val = val.trim();
                if let Some(inner) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                    if !inner.is_empty() {
                        return inner.to_string();
                    }
                }
            }
        }
    }
    panic!("无法从 {} 解析 [plugin].name", path.display());
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow workspace root");
    let plugins_dir = repo_root.join("plugins");
    println!("cargo:rerun-if-changed={}", plugins_dir.display());

    let mut items: Vec<(String, String)> = Vec::new();
    if let Ok(entries) = fs::read_dir(&plugins_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(crate_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if CORE_PLUGIN_CRATES.contains(&crate_name) {
                continue;
            }
            let cargo_toml = path.join("Cargo.toml");
            let zpf_toml = path.join("zpf.toml");
            if !cargo_toml.is_file() || !zpf_toml.is_file() {
                continue;
            }
            println!("cargo:rerun-if-changed={}", cargo_toml.display());
            println!("cargo:rerun-if-changed={}", zpf_toml.display());
            let raw = fs::read_to_string(&zpf_toml)
                .unwrap_or_else(|e| panic!("读取 {} 失败: {e}", zpf_toml.display()));
            let plugin_name = parse_plugin_name_from_zpf_toml(&raw, &zpf_toml);
            items.push((crate_name.to_string(), plugin_name));
        }
    }
    items.sort_by(|a, b| a.0.cmp(&b.0));

    let mut code = String::from(
        "/// 编译期自动扫描 `plugins/` 下全部非核心自带动态插件的 `(crate_name, plugin_name)` 清单。\n",
    );
    code.push_str("pub const BUNDLED_NORMAL_PLUGINS: &[(&str, &str)] = &[\n");
    for (crate_name, plugin_name) in &items {
        code.push_str(&format!("    ({crate_name:?}, {plugin_name:?}),\n"));
    }
    code.push_str("];\n");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("bundled_plugins.rs"), code).expect("write bundled_plugins.rs");
}

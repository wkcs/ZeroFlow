//! ZeroFlow 领域契约、WIT 强类型绑定、DSL/Plan 解析器与协议模型。

pub mod agent;
pub mod bot;
pub mod command_safety;
pub mod dsl;
pub mod expr;
pub mod hook_rules;
pub mod ipc;
pub mod model;
pub mod model_catalog;
pub mod namespace;
pub mod plan;
pub mod prompts;
pub mod reasoning;
pub mod slash_policy;
pub mod verifier;
pub mod yaml;

pub use namespace::*;

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// ZeroPluginFW 内置元契约客户端绑定。
pub mod kernel_meta {
    include!(concat!(env!("OUT_DIR"), "/kernel_bindings.rs"));
}

/// 内嵌 `contracts/zeroflow.wit` 原文，确保独立部署（如远端 SSH/WSL `zf serve`）无需源码仓库即可加载契约。
pub const ZEROFLOW_WIT_SOURCE: &str = include_str!("../../../contracts/zeroflow.wit");

/// 返回 `contracts/` 契约目录路径，供宿主 `DirContractRegistry::open` 加载校验。
pub fn contracts_dir() -> std::path::PathBuf {
    if let Ok(override_dir) = std::env::var("ZEROFLOW_CONTRACTS_DIR") {
        let p = std::path::PathBuf::from(override_dir.trim());
        if p.join("zeroflow.wit").is_file() {
            return p;
        }
    }
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow 根目录")
        .join("contracts")
}

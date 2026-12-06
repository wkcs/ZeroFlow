//! ZeroFlow 领域契约、WIT 强类型绑定、DSL/Plan 解析器与协议模型。

pub mod agent;
pub mod dsl;
pub mod expr;
pub mod hook_rules;
pub mod ipc;
pub mod model;
pub mod plan;
pub mod yaml;

include!(concat!(env!("OUT_DIR"), "/bindings.rs"));

/// ZeroPluginFW 内置元契约客户端绑定。
pub mod kernel_meta {
    include!(concat!(env!("OUT_DIR"), "/kernel_bindings.rs"));
}

/// 返回 `contracts/` 契约目录路径，供宿主 `DirContractRegistry::open` 加载校验。
pub fn contracts_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("ZeroFlow 根目录")
        .join("contracts")
}

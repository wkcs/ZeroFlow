//! ZeroFlow 运行时插件零业务逻辑共享基础设施底座。
//! 严禁依赖 zf-engine / zf-orchestrator / zf-store / zf-workbench / zf-host。

pub mod acp;
pub mod acp_modes;
pub mod acp_subagent;
pub mod acp_v3;
pub mod acp_v3_native;
#[cfg(test)]
mod acp_v3_native_tests;
pub mod auth_probe;
pub mod command_scan;
pub mod contract_test;
pub mod diff_parser;
pub mod materialize;
pub mod overlay;
pub mod probe_cache;
pub mod proc;

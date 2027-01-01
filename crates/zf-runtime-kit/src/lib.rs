//! ZeroFlow 运行时插件零业务逻辑共享基础设施底座。
//! 严禁依赖 zf-engine / zf-orchestrator / zf-store / zf-workbench / zf-host。

pub mod acp;
pub mod contract_test;
pub mod materialize;
pub mod overlay;
pub mod proc;

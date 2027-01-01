//! ZeroFlow 跨平台远程主机管理共享库（SSH / WSL / 配对 WSS，零 Tauri 依赖）。
//!
//! 供桌面端 `apps/desktop/src-tauri` 与命令行 `crates/zf-cli` 共用统一的主机模型、
//! 配置迁移与加密存储、SSH/WSL 发现能力（后续任务继续扩展传输、部署、端口转发与连接池）。

pub mod discovery;
pub mod model;
pub mod store;

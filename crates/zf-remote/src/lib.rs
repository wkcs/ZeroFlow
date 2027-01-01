//! ZeroFlow 跨平台远程主机管理共享库（SSH / WSL / 配对 WSS，零 Tauri 依赖）。
//!
//! 供桌面端 `apps/desktop/src-tauri` 与命令行 `crates/zf-cli` 共用统一的主机模型、
//! 配置迁移与加密存储、SSH/WSL 发现、ControlMaster 传输、TLS SPKI Pinning WSS 客户端、
//! 双通道端口转发引擎、原子部署回滚能力以及多机连接池 `HostManager`。

pub mod deployer;
pub mod discovery;
pub mod manager;
pub mod model;
pub mod plugins_deployer;
pub mod ssh_wsl;
pub mod store;
pub mod tunnel;
pub mod wss_client;

pub use manager::{HostEventEnvelope, HostManager, HostStatusEvent};
pub use model::{
    HostConfigInput, HostConnectionPhase, HostInventoryDto, HostKind, HostRecord,
    HostStatusSnapshot, PairingUri, PortForwardRule, PortForwardStatus, RemoteProbeResult,
    LOCAL_HOST_ID,
};
pub use store::HostConfigStore;
pub use tunnel::{ActiveForwardDto, TunnelManager, TunnelVia};

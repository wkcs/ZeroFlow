//! ZeroFlow 宿主装配、作用域令牌与零端口本地 IPC 网关。

pub mod ipc;
pub mod token;
pub mod zpf_host;

pub use ipc::{
    default_socket_endpoint, send_ipc_request, start_ipc_server, IpcCommandHandler,
    IpcServerHandle, VaultIpcHandler,
};
pub use token::{RunTokenSigner, TokenError};
pub use zpf_host::{PluginDescriptor, ZeroFlowZpfHost, ZF_PUBLISHER};
pub use zpf_sdk::StaticPlugin;

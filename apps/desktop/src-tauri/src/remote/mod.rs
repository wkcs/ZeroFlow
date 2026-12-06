//! ZeroFlow SSH / WSL 远程开发支持模块（发现、配置持久化、传输部署与多路复用会话）。

pub mod installer;
pub mod session;
pub mod ssh_config;
pub mod store;
pub mod transport;
pub mod wsl;

use serde::{Deserialize, Serialize};
use zf_workbench::HostInfoDto;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteKind {
    Ssh,
    Wsl,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteTarget {
    /// 稳定目标标识（如 `ssh:prod-dev` 或 `wsl:Arch`）
    pub id: String,
    pub kind: RemoteKind,
    /// 窗口标题与状态栏展示名
    pub label: String,
    #[serde(default)]
    pub ssh_host: Option<String>,
    #[serde(default)]
    pub ssh_user: Option<String>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    #[serde(default)]
    pub ssh_identity_file: Option<String>,
    #[serde(default)]
    pub ssh_proxy_jump: Option<String>,
    #[serde(default)]
    pub ssh_extra_args: Vec<String>,
    #[serde(default)]
    pub wsl_distro: Option<String>,
    #[serde(default)]
    pub wsl_user: Option<String>,
    #[serde(default)]
    pub remote_binary_path: Option<String>,
    #[serde(default)]
    pub local_server_binary: Option<String>,
    #[serde(default)]
    pub remote_data_dir: Option<String>,
    #[serde(default)]
    pub default_workspace_path: Option<String>,
    #[serde(default)]
    pub bootstrap_command: Option<String>,
}

impl RemoteTarget {
    pub fn window_title(&self) -> String {
        match self.kind {
            RemoteKind::Ssh => format!("ZeroFlow [SSH: {}]", self.label),
            RemoteKind::Wsl => format!("ZeroFlow [WSL: {}]", self.label),
        }
    }

    pub fn display_address(&self) -> String {
        match self.kind {
            RemoteKind::Ssh => {
                let host = self.ssh_host.as_deref().unwrap_or(&self.label);
                let user_prefix = self
                    .ssh_user
                    .as_deref()
                    .filter(|u| !u.trim().is_empty())
                    .map(|u| format!("{u}@"))
                    .unwrap_or_default();
                let port_suffix = self
                    .ssh_port
                    .filter(|&p| p != 22)
                    .map(|p| format!(":{p}"))
                    .unwrap_or_default();
                format!("{user_prefix}{host}{port_suffix}")
            }
            RemoteKind::Wsl => {
                let distro = self.wsl_distro.as_deref().unwrap_or(&self.label);
                match self.wsl_user.as_deref().filter(|u| !u.trim().is_empty()) {
                    Some(u) => format!("{u}@{distro} (WSL)"),
                    None => format!("{distro} (WSL)"),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteProfile {
    pub id: String,
    pub kind: RemoteKind,
    pub name: String,
    #[serde(default)]
    pub ssh_host: Option<String>,
    #[serde(default)]
    pub ssh_user: Option<String>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    #[serde(default)]
    pub ssh_identity_file: Option<String>,
    #[serde(default)]
    pub ssh_proxy_jump: Option<String>,
    #[serde(default)]
    pub ssh_extra_args: Vec<String>,
    #[serde(default)]
    pub wsl_distro: Option<String>,
    #[serde(default)]
    pub wsl_user: Option<String>,
    #[serde(default)]
    pub remote_binary_path: Option<String>,
    #[serde(default)]
    pub local_server_binary: Option<String>,
    #[serde(default)]
    pub remote_data_dir: Option<String>,
    #[serde(default)]
    pub default_workspace_path: Option<String>,
    #[serde(default)]
    pub bootstrap_command: Option<String>,
    #[serde(default)]
    pub last_connected_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
}

impl RemoteProfile {
    pub fn to_target(&self) -> RemoteTarget {
        RemoteTarget {
            id: self.id.clone(),
            kind: self.kind,
            label: self.name.clone(),
            ssh_host: self.ssh_host.clone(),
            ssh_user: self.ssh_user.clone(),
            ssh_port: self.ssh_port,
            ssh_identity_file: self.ssh_identity_file.clone(),
            ssh_proxy_jump: self.ssh_proxy_jump.clone(),
            ssh_extra_args: self.ssh_extra_args.clone(),
            wsl_distro: self.wsl_distro.clone(),
            wsl_user: self.wsl_user.clone(),
            remote_binary_path: self.remote_binary_path.clone(),
            local_server_binary: self.local_server_binary.clone(),
            remote_data_dir: self.remote_data_dir.clone(),
            default_workspace_path: self.default_workspace_path.clone(),
            bootstrap_command: self.bootstrap_command.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteProfileInput {
    #[serde(default)]
    pub id: Option<String>,
    pub kind: RemoteKind,
    pub name: String,
    #[serde(default)]
    pub ssh_host: Option<String>,
    #[serde(default)]
    pub ssh_user: Option<String>,
    #[serde(default)]
    pub ssh_port: Option<u16>,
    #[serde(default)]
    pub ssh_identity_file: Option<String>,
    #[serde(default)]
    pub ssh_proxy_jump: Option<String>,
    #[serde(default)]
    pub ssh_extra_args: Vec<String>,
    #[serde(default)]
    pub wsl_distro: Option<String>,
    #[serde(default)]
    pub wsl_user: Option<String>,
    #[serde(default)]
    pub remote_binary_path: Option<String>,
    #[serde(default)]
    pub local_server_binary: Option<String>,
    #[serde(default)]
    pub remote_data_dir: Option<String>,
    #[serde(default)]
    pub default_workspace_path: Option<String>,
    #[serde(default)]
    pub bootstrap_command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SshConfigHost {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
    pub source_file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WslDistroInfo {
    pub name: String,
    pub state: String,
    pub version: u32,
    pub is_default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteConnectionPhase {
    Connecting,
    Probing,
    Deploying,
    Starting,
    Connected,
    Reconnecting,
    Disconnected,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteConnectionStatus {
    pub phase: RemoteConnectionPhase,
    pub message: String,
    #[serde(default)]
    pub error_code: Option<String>,
    #[serde(default)]
    pub detected_os: Option<String>,
    #[serde(default)]
    pub detected_arch: Option<String>,
    #[serde(default)]
    pub checked_paths: Vec<String>,
    #[serde(default)]
    pub expected_local_binary_path: Option<String>,
    #[serde(default)]
    pub remote_binary_used: Option<String>,
    #[serde(default)]
    pub remote_has_cargo: bool,
    #[serde(default)]
    pub remote_has_curl: bool,
    #[serde(default)]
    pub can_auto_install_rust: bool,
    #[serde(default)]
    pub host_info: Option<HostInfoDto>,
    #[serde(default)]
    pub logs: Vec<String>,
}

impl RemoteConnectionStatus {
    pub fn local_connected(host_info: HostInfoDto) -> Self {
        Self {
            phase: RemoteConnectionPhase::Connected,
            message: "本地工作台就绪".into(),
            error_code: None,
            detected_os: Some(host_info.os.clone()),
            detected_arch: Some(host_info.arch.clone()),
            checked_paths: Vec::new(),
            expected_local_binary_path: None,
            remote_binary_used: None,
            remote_has_cargo: false,
            remote_has_curl: false,
            can_auto_install_rust: false,
            host_info: Some(host_info),
            logs: Vec::new(),
        }
    }

    pub fn initial_connecting(target: &RemoteTarget) -> Self {
        Self {
            phase: RemoteConnectionPhase::Connecting,
            message: format!("正在连接 {}...", target.display_address()),
            error_code: None,
            detected_os: None,
            detected_arch: None,
            checked_paths: Vec::new(),
            expected_local_binary_path: None,
            remote_binary_used: None,
            remote_has_cargo: false,
            remote_has_curl: false,
            can_auto_install_rust: false,
            host_info: None,
            logs: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowContextDto {
    /// `"local"` 或 `"remote"`
    pub mode: String,
    pub window_label: String,
    pub target: Option<RemoteTarget>,
    pub status: RemoteConnectionStatus,
    pub host_info: Option<HostInfoDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenRemoteWindowDto {
    pub window_label: String,
    pub target: RemoteTarget,
    pub status: RemoteConnectionStatus,
    pub reused_existing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteInventoryDto {
    pub saved_profiles: Vec<RemoteProfile>,
    pub ssh_config_hosts: Vec<SshConfigHost>,
    pub wsl_distros: Vec<WslDistroInfo>,
    pub wsl_supported: bool,
    pub open_windows: Vec<OpenRemoteWindowDto>,
    pub local_remote_bins_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteOpenRequest {
    pub target: RemoteTarget,
    #[serde(default)]
    pub force_new_window: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteProbeResultDto {
    pub reachable: bool,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub hostname: Option<String>,
    pub username: Option<String>,
    pub home_dir: Option<String>,
    pub zf_binary: Option<String>,
    pub zf_version: Option<String>,
    pub zf_protocol: Option<u32>,
    pub local_deploy_candidate: Option<String>,
    pub message: String,
    pub logs: Vec<String>,
}

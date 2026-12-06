//! 本地远端连接配置持久化（`~/.zeroflow/remotes.json`）。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::{RemoteKind, RemoteProfile, RemoteProfileInput};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct RemotesFile {
    #[serde(default = "default_schema")]
    schema: u32,
    #[serde(default)]
    profiles: Vec<RemoteProfile>,
}

fn default_schema() -> u32 {
    1
}

pub struct RemoteProfileStore {
    path: PathBuf,
}

impl RemoteProfileStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("remotes.json"),
        }
    }

    pub fn list(&self) -> Vec<RemoteProfile> {
        self.read_file().profiles
    }

    pub fn get(&self, id: &str) -> Option<RemoteProfile> {
        self.read_file().profiles.into_iter().find(|p| p.id == id)
    }

    pub fn save(&self, input: RemoteProfileInput) -> Result<RemoteProfile> {
        let mut data = self.read_file();
        let now = Utc::now().to_rfc3339();

        let id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| match input.kind {
                RemoteKind::Ssh => {
                    let host = input
                        .ssh_host
                        .as_deref()
                        .unwrap_or(&input.name)
                        .trim()
                        .to_lowercase();
                    format!("ssh:{host}")
                }
                RemoteKind::Wsl => {
                    let distro = input
                        .wsl_distro
                        .as_deref()
                        .unwrap_or(&input.name)
                        .trim()
                        .to_string();
                    format!("wsl:{distro}")
                }
            });

        let name = if input.name.trim().is_empty() {
            match input.kind {
                RemoteKind::Ssh => input
                    .ssh_host
                    .as_deref()
                    .unwrap_or(&id)
                    .trim()
                    .to_string(),
                RemoteKind::Wsl => input
                    .wsl_distro
                    .as_deref()
                    .unwrap_or(&id)
                    .trim()
                    .to_string(),
            }
        } else {
            input.name.trim().to_string()
        };

        let existing = data.profiles.iter().find(|p| p.id == id).cloned();
        let profile = RemoteProfile {
            id: id.clone(),
            kind: input.kind,
            name,
            ssh_host: clean_opt(input.ssh_host),
            ssh_user: clean_opt(input.ssh_user),
            ssh_port: input.ssh_port.filter(|&p| p > 0),
            ssh_identity_file: clean_opt(input.ssh_identity_file),
            ssh_proxy_jump: clean_opt(input.ssh_proxy_jump),
            ssh_extra_args: input
                .ssh_extra_args
                .into_iter()
                .map(|a| a.trim().to_string())
                .filter(|a| !a.is_empty())
                .collect(),
            wsl_distro: clean_opt(input.wsl_distro),
            wsl_user: clean_opt(input.wsl_user),
            remote_binary_path: clean_opt(input.remote_binary_path),
            local_server_binary: clean_opt(input.local_server_binary),
            remote_data_dir: clean_opt(input.remote_data_dir),
            default_workspace_path: clean_opt(input.default_workspace_path),
            bootstrap_command: clean_opt(input.bootstrap_command),
            last_connected_at: existing.as_ref().and_then(|e| e.last_connected_at.clone()),
            created_at: existing
                .as_ref()
                .map(|e| e.created_at.clone())
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };

        data.profiles.retain(|p| p.id != id);
        data.profiles.insert(0, profile.clone());
        self.write_file(&data)?;
        Ok(profile)
    }

    pub fn delete(&self, id: &str) -> Result<()> {
        let mut data = self.read_file();
        data.profiles.retain(|p| p.id != id);
        self.write_file(&data)
    }

    pub fn mark_connected(&self, id: &str) {
        let mut data = self.read_file();
        if let Some(p) = data.profiles.iter_mut().find(|p| p.id == id) {
            p.last_connected_at = Some(Utc::now().to_rfc3339());
            let _ = self.write_file(&data);
        }
    }

    fn read_file(&self) -> RemotesFile {
        if !self.path.is_file() {
            return RemotesFile {
                schema: 1,
                profiles: Vec::new(),
            };
        }
        fs::read_to_string(&self.path)
            .ok()
            .and_then(|raw| serde_json::from_str::<RemotesFile>(&raw).ok())
            .unwrap_or_else(|| RemotesFile {
                schema: 1,
                profiles: Vec::new(),
            })
    }

    fn write_file(&self, data: &RemotesFile) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = serde_json::to_string_pretty(data)?;
        fs::write(&self.path, body)?;
        Ok(())
    }
}

fn clean_opt(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

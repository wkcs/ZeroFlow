//! 统一主机配置持久化（`~/.zeroflow/hosts.json`）、旧 `remotes.json` 幂等迁移与 `SecretVault` 凭据管理。
//!
//! 安全与可靠性约束：
//! - `hosts.json` 采用同目录随机临时文件 + `sync_all` + 原子 `rename` 写盘（Unix 权限 `0600`）；
//! - 已配对主机的 `device_token` 统一经 `SecretVault` AES-256-GCM 加密存放于 `<data_dir>/secrets/`，
//!   `hosts.json` 仅保存不透明引用 `vault:remote:pair:<host_id>:token`，严禁任何明文令牌落盘；
//! - 删除主机时同步清理其保险箱密钥；
//! - 首次加载若 `hosts.json` 不存在且旧 `remotes.json` 存在，自动幂等迁移并保留旧文件作为只读备份。

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zf_vault::{SecretVault, VAULT_SECRET_PREFIX};

use crate::model::{HostConfigInput, HostKind, HostRecord, LOCAL_HOST_ID};

const HOSTS_FILE_SCHEMA: u32 = 2;
const HOSTS_FILE_NAME: &str = "hosts.json";
const LEGACY_REMOTES_FILE_NAME: &str = "remotes.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct HostsFile {
    #[serde(default = "default_hosts_schema")]
    schema: u32,
    #[serde(default)]
    hosts: Vec<HostRecord>,
}

impl Default for HostsFile {
    fn default() -> Self {
        Self {
            schema: HOSTS_FILE_SCHEMA,
            hosts: Vec::new(),
        }
    }
}

fn default_hosts_schema() -> u32 {
    HOSTS_FILE_SCHEMA
}

/// 旧版 `apps/desktop/src-tauri/src/remote/store.rs` 中的 `remotes.json` 结构，仅用于平滑迁移。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LegacyRemoteKind {
    Ssh,
    Wsl,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LegacyRemoteProfile {
    id: String,
    kind: LegacyRemoteKind,
    name: String,
    #[serde(default)]
    ssh_host: Option<String>,
    #[serde(default)]
    ssh_user: Option<String>,
    #[serde(default)]
    ssh_port: Option<u16>,
    #[serde(default)]
    ssh_identity_file: Option<String>,
    #[serde(default)]
    ssh_proxy_jump: Option<String>,
    #[serde(default)]
    ssh_extra_args: Vec<String>,
    #[serde(default)]
    wsl_distro: Option<String>,
    #[serde(default)]
    wsl_user: Option<String>,
    #[serde(default)]
    remote_binary_path: Option<String>,
    #[serde(default)]
    local_server_binary: Option<String>,
    #[serde(default)]
    remote_data_dir: Option<String>,
    #[serde(default)]
    default_workspace_path: Option<String>,
    #[serde(default)]
    bootstrap_command: Option<String>,
    #[serde(default)]
    last_connected_at: Option<String>,
    created_at: String,
    updated_at: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct LegacyRemotesFile {
    #[serde(default)]
    schema: u32,
    #[serde(default)]
    profiles: Vec<LegacyRemoteProfile>,
}

impl From<LegacyRemoteProfile> for HostRecord {
    fn from(old: LegacyRemoteProfile) -> Self {
        let kind = match old.kind {
            LegacyRemoteKind::Ssh => HostKind::Ssh,
            LegacyRemoteKind::Wsl => HostKind::Wsl,
        };
        Self {
            id: old.id,
            kind,
            name: old.name,
            ssh_host: old.ssh_host,
            ssh_user: old.ssh_user,
            ssh_port: old.ssh_port,
            ssh_identity_file: old.ssh_identity_file,
            ssh_proxy_jump: old.ssh_proxy_jump,
            ssh_extra_args: old.ssh_extra_args,
            wsl_distro: old.wsl_distro,
            wsl_user: old.wsl_user,
            pair_instance_id: None,
            pair_spki_sha256: None,
            pair_device_id: None,
            pair_addrs: Vec::new(),
            pair_url: None,
            last_reachable_addr: None,
            credential_ref: None,
            remote_binary_path: old.remote_binary_path,
            local_server_binary: old.local_server_binary,
            remote_data_dir: old.remote_data_dir,
            default_workspace_path: old.default_workspace_path,
            bootstrap_command: old.bootstrap_command,
            port_forwards: Vec::new(),
            last_connected_at: old.last_connected_at,
            created_at: old.created_at,
            updated_at: old.updated_at,
        }
    }
}

/// 生成已配对主机设备令牌在 `SecretVault` 中的标准键名。
pub fn paired_token_vault_key(host_id: &str) -> String {
    format!("remote:pair:{host_id}:token")
}

/// 统一主机配置与加密凭据存储。
#[derive(Clone)]
pub struct HostConfigStore {
    hosts_path: PathBuf,
    legacy_path: PathBuf,
    vault: SecretVault,
    lock: Arc<Mutex<()>>,
}

impl HostConfigStore {
    /// 在指定 ZeroFlow 数据目录下创建配置存储实例（默认 `~/.zeroflow`）。
    pub fn new(data_dir: &Path) -> Self {
        Self {
            hosts_path: data_dir.join(HOSTS_FILE_NAME),
            legacy_path: data_dir.join(LEGACY_REMOTES_FILE_NAME),
            vault: SecretVault::new(data_dir.join("secrets")),
            lock: Arc::new(Mutex::new(())),
        }
    }

    /// 返回当前 `hosts.json` 文件路径。
    pub fn hosts_path(&self) -> &Path {
        &self.hosts_path
    }

    /// 返回旧版 `remotes.json` 备份文件路径。
    pub fn legacy_path(&self) -> &Path {
        &self.legacy_path
    }

    /// 列出全部已保存的远程主机记录（首次加载时自动幂等迁移旧 `remotes.json`）。
    pub fn list(&self) -> Vec<HostRecord> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.load_or_migrate_locked().hosts
    }

    /// 按主机 ID 查询单条记录。
    pub fn get(&self, id: &str) -> Option<HostRecord> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        self.load_or_migrate_locked()
            .hosts
            .into_iter()
            .find(|h| h.id == id)
    }

    /// 保存或更新 SSH / WSL 主机配置（拒绝 `local` 与 `paired` 类型覆盖）。
    pub fn save_ssh_or_wsl(&self, input: HostConfigInput) -> Result<HostRecord> {
        if !matches!(input.kind, HostKind::Ssh | HostKind::Wsl) {
            return Err(anyhow!("仅支持通过本接口保存 SSH 或 WSL 主机配置"));
        }

        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut data = self.load_or_migrate_locked();
        let now = Utc::now().to_rfc3339();

        let id = input
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| match input.kind {
                HostKind::Ssh => {
                    let host = input
                        .ssh_host
                        .as_deref()
                        .unwrap_or(&input.name)
                        .trim()
                        .to_lowercase();
                    format!("ssh:{host}")
                }
                HostKind::Wsl => {
                    let distro = input
                        .wsl_distro
                        .as_deref()
                        .unwrap_or(&input.name)
                        .trim()
                        .to_string();
                    format!("wsl:{distro}")
                }
                HostKind::Local | HostKind::Paired => unreachable!(),
            });

        if id == LOCAL_HOST_ID || id.ends_with(':') {
            return Err(anyhow!("主机地址或标识不能为空，且不能使用保留 ID `{LOCAL_HOST_ID}`"));
        }

        let existing = data.hosts.iter().find(|h| h.id == id).cloned();
        if let Some(ref prev) = existing {
            if prev.kind != input.kind {
                return Err(anyhow!(
                    "主机 `{id}` 已存在且类型不匹配，无法覆盖不同类型的记录"
                ));
            }
        }

        let name = if input.name.trim().is_empty() {
            match input.kind {
                HostKind::Ssh => input
                    .ssh_host
                    .as_deref()
                    .unwrap_or(&id)
                    .trim()
                    .to_string(),
                HostKind::Wsl => input
                    .wsl_distro
                    .as_deref()
                    .unwrap_or(&id)
                    .trim()
                    .to_string(),
                HostKind::Local | HostKind::Paired => unreachable!(),
            }
        } else {
            input.name.trim().to_string()
        };

        let port_forwards = input
            .port_forwards
            .or_else(|| existing.as_ref().map(|e| e.port_forwards.clone()))
            .unwrap_or_default();

        let record = HostRecord {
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
            pair_instance_id: None,
            pair_spki_sha256: None,
            pair_device_id: None,
            pair_addrs: Vec::new(),
            pair_url: None,
            last_reachable_addr: None,
            credential_ref: None,
            remote_binary_path: clean_opt(input.remote_binary_path),
            local_server_binary: clean_opt(input.local_server_binary),
            remote_data_dir: clean_opt(input.remote_data_dir),
            default_workspace_path: clean_opt(input.default_workspace_path),
            bootstrap_command: clean_opt(input.bootstrap_command),
            port_forwards,
            last_connected_at: existing.as_ref().and_then(|e| e.last_connected_at.clone()),
            created_at: existing
                .as_ref()
                .map(|e| e.created_at.clone())
                .unwrap_or_else(|| now.clone()),
            updated_at: now,
        };

        data.hosts.retain(|h| h.id != id);
        data.hosts.insert(0, record.clone());
        self.write_file_locked(&data)?;
        Ok(record)
    }

    /// 保存或更新已配对的 WSS 主机记录：明文 `device_token` 仅加密写入 `SecretVault`，`hosts.json` 仅存引用。
    pub fn save_paired(&self, mut record: HostRecord, device_token: &str) -> Result<HostRecord> {
        if record.kind != HostKind::Paired {
            return Err(anyhow!("save_paired 仅接受 HostKind::Paired 主机记录"));
        }
        let token = device_token.trim();
        if token.is_empty() {
            return Err(anyhow!("配对设备令牌不能为空"));
        }

        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut data = self.load_or_migrate_locked();
        let now = Utc::now().to_rfc3339();

        let id = if record.id.trim().is_empty() {
            let inst = record
                .pair_instance_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow!("已配对主机缺少主机 ID 或实例 ID"))?;
            format!("pair:{inst}")
        } else {
            record.id.trim().to_string()
        };
        if id == LOCAL_HOST_ID {
            return Err(anyhow!("主机 ID 不能使用保留值 `{LOCAL_HOST_ID}`"));
        }

        let existing = data.hosts.iter().find(|h| h.id == id).cloned();
        if let Some(ref prev) = existing {
            if prev.kind != HostKind::Paired {
                return Err(anyhow!(
                    "主机 `{id}` 已存在且不是配对主机，拒绝覆盖"
                ));
            }
        }

        let vault_key = paired_token_vault_key(&id);
        let had_existing_secret = !matches!(self.vault.get(&vault_key), Ok(None));
        let credential_ref = self
            .vault
            .set(&vault_key, token)
            .map_err(|e| anyhow!("写入设备令牌到密钥保险箱失败: {e}"))?;

        record.id = id.clone();
        record.name = if record.name.trim().is_empty() {
            record
                .pair_instance_id
                .clone()
                .unwrap_or_else(|| id.clone())
        } else {
            record.name.trim().to_string()
        };
        record.pair_instance_id = clean_opt(record.pair_instance_id);
        record.pair_spki_sha256 = clean_opt(record.pair_spki_sha256).map(|s| s.to_ascii_lowercase());
        record.pair_device_id = clean_opt(record.pair_device_id);
        record.pair_addrs = record
            .pair_addrs
            .into_iter()
            .map(|a| a.trim().to_string())
            .filter(|a| !a.is_empty())
            .collect();
        record.pair_url = clean_opt(record.pair_url);
        record.last_reachable_addr = clean_opt(record.last_reachable_addr);
        record.credential_ref = Some(credential_ref);
        record.remote_binary_path = clean_opt(record.remote_binary_path);
        record.local_server_binary = clean_opt(record.local_server_binary);
        record.remote_data_dir = clean_opt(record.remote_data_dir);
        record.default_workspace_path = clean_opt(record.default_workspace_path);
        record.bootstrap_command = clean_opt(record.bootstrap_command);

        if record.port_forwards.is_empty() {
            if let Some(ref prev) = existing {
                record.port_forwards = prev.port_forwards.clone();
            }
        }
        if record.last_connected_at.is_none() {
            record.last_connected_at = existing.as_ref().and_then(|e| e.last_connected_at.clone());
        }
        record.created_at = existing
            .as_ref()
            .map(|e| e.created_at.clone())
            .unwrap_or_else(|| now.clone());
        record.updated_at = now;

        data.hosts.retain(|h| h.id != id);
        data.hosts.insert(0, record.clone());
        if let Err(err) = self.write_file_locked(&data) {
            // 若本次为全新配对且写入 hosts.json 失败，尽力回滚新建的保险箱条目
            if !had_existing_secret {
                let _ = self.vault.delete(&vault_key);
            }
            return Err(err);
        }
        Ok(record)
    }

    /// 读取并解密指定配对主机的设备令牌；主机不存在或未绑定保险箱密钥时返回 `Ok(None)`。
    pub fn get_paired_token(&self, host_id: &str) -> Result<Option<String>> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let data = self.load_or_migrate_locked();
        let Some(host) = data.hosts.into_iter().find(|h| h.id == host_id) else {
            return Ok(None);
        };
        let Some(ref_str) = host.credential_ref else {
            return Ok(None);
        };
        let Some(vault_key) = ref_str.trim().strip_prefix(VAULT_SECRET_PREFIX) else {
            return Err(anyhow!(
                "主机 `{host_id}` 的凭据引用不是受支持的保险箱引用，已拒绝读取"
            ));
        };
        self.vault
            .get(vault_key)
            .map_err(|e| anyhow!("从密钥保险箱解密主机 `{host_id}` 令牌失败: {e}"))
    }

    /// 删除指定主机记录，并同步清理其在 `SecretVault` 中的设备令牌密钥。
    pub fn delete(&self, id: &str) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut data = self.load_or_migrate_locked();
        let removed_creds: Vec<String> = data
            .hosts
            .iter()
            .filter(|h| h.id == id)
            .filter_map(|h| h.credential_ref.clone())
            .collect();
        let had_record = !removed_creds.is_empty() || data.hosts.iter().any(|h| h.id == id);

        if had_record {
            data.hosts.retain(|h| h.id != id);
            // 先提交 hosts.json 移除记录，再删除保险箱密钥，避免半途失败产生悬空引用
            self.write_file_locked(&data)?;
        }

        let mut keys_to_delete: HashSet<String> = HashSet::new();
        for ref_str in removed_creds {
            if let Some(key) = ref_str.trim().strip_prefix(VAULT_SECRET_PREFIX) {
                if !key.trim().is_empty() {
                    keys_to_delete.insert(key.trim().to_string());
                }
            }
        }
        if self.vault.dir().exists() {
            keys_to_delete.insert(paired_token_vault_key(id));
        }

        for key in keys_to_delete {
            self.vault
                .delete(&key)
                .map_err(|e| anyhow!("清理主机 `{id}` 的保险箱密钥 `{key}` 失败: {e}"))?;
        }
        Ok(())
    }

    /// 更新主机最近一次成功连接时间戳。
    pub fn mark_connected(&self, id: &str) {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut data = self.load_or_migrate_locked();
        if let Some(host) = data.hosts.iter_mut().find(|h| h.id == id) {
            let now = Utc::now().to_rfc3339();
            host.last_connected_at = Some(now.clone());
            host.updated_at = now;
            let _ = self.write_file_locked(&data);
        }
    }

    /// 更新配对主机最近一次成功连通的地址，供后续重连优先尝试。
    pub fn update_last_reachable_addr(&self, id: &str, addr: &str) -> Result<()> {
        let trimmed = addr.trim();
        if trimmed.is_empty() {
            return Err(anyhow!("可达地址不能为空"));
        }
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        let mut data = self.load_or_migrate_locked();
        let Some(host) = data.hosts.iter_mut().find(|h| h.id == id) else {
            return Err(anyhow!("未找到主机 `{id}`"));
        };
        if host.last_reachable_addr.as_deref() == Some(trimmed) {
            return Ok(());
        }
        host.last_reachable_addr = Some(trimmed.to_string());
        host.updated_at = Utc::now().to_rfc3339();
        self.write_file_locked(&data)
    }

    fn load_or_migrate_locked(&self) -> HostsFile {
        if self.hosts_path.is_file() {
            return fs::read_to_string(&self.hosts_path)
                .ok()
                .and_then(|raw| serde_json::from_str::<HostsFile>(&raw).ok())
                .unwrap_or_default();
        }
        if self.legacy_path.is_file() {
            if let Ok(raw) = fs::read_to_string(&self.legacy_path) {
                if let Ok(legacy) = serde_json::from_str::<LegacyRemotesFile>(&raw) {
                    let mut seen = HashSet::new();
                    let mut hosts = Vec::with_capacity(legacy.profiles.len());
                    for profile in legacy.profiles {
                        if seen.insert(profile.id.clone()) {
                            hosts.push(HostRecord::from(profile));
                        }
                    }
                    let migrated = HostsFile {
                        schema: HOSTS_FILE_SCHEMA,
                        hosts,
                    };
                    // 原子写入 hosts.json 并保留原 remotes.json 作为只读降级备份
                    let _ = self.write_file_locked(&migrated);
                    return migrated;
                }
            }
        }
        HostsFile::default()
    }

    fn write_file_locked(&self, data: &HostsFile) -> Result<()> {
        let body = serde_json::to_vec_pretty(data)?;
        write_file_atomic(&self.hosts_path, &body)
    }
}

/// 原子写盘（Unix 创建临时文件时即限定 `0600` 权限，避免权限竞态窗口）。
fn write_file_atomic(path: &Path, content: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("hosts.json");
    let tmp_path = path.with_file_name(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        Uuid::new_v4().simple()
    ));

    let mut opts = fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path)?;

    let write_res = (|| -> std::io::Result<()> {
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();
    drop(file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        #[cfg(windows)]
        {
            if path.exists() {
                let _ = fs::remove_file(path);
                if fs::rename(&tmp_path, path).is_ok() {
                    return Ok(());
                }
            }
        }
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    #[cfg(unix)]
    {
        if let Some(parent) = path.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
    Ok(())
}

fn clean_opt(v: Option<String>) -> Option<String> {
    v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_remotes_json_idempotently_and_keeps_backup() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_path = dir.path().join("remotes.json");
        let legacy_json = r#"{
  "schema": 1,
  "profiles": [
    {
      "id": "ssh:prod-box",
      "kind": "ssh",
      "name": "生产机",
      "ssh_host": "10.0.0.9",
      "ssh_user": "deploy",
      "ssh_port": 2222,
      "ssh_identity_file": "~/.ssh/id_prod",
      "ssh_proxy_jump": "bastion",
      "ssh_extra_args": ["-o", "Compression=yes"],
      "remote_data_dir": "/data/zf",
      "last_connected_at": "2026-12-01T00:00:00Z",
      "created_at": "2026-11-01T00:00:00Z",
      "updated_at": "2026-12-01T00:00:00Z"
    },
    {
      "id": "wsl:Arch",
      "kind": "wsl",
      "name": "Arch WSL",
      "wsl_distro": "Arch",
      "wsl_user": "nick",
      "created_at": "2026-11-02T00:00:00Z",
      "updated_at": "2026-11-02T00:00:00Z"
    }
  ]
}"#;
        fs::write(&legacy_path, legacy_json).unwrap();

        let store = HostConfigStore::new(dir.path());
        let hosts = store.list();
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].id, "ssh:prod-box");
        assert_eq!(hosts[0].kind, HostKind::Ssh);
        assert_eq!(hosts[0].ssh_user.as_deref(), Some("deploy"));
        assert_eq!(hosts[0].ssh_port, Some(2222));
        assert_eq!(hosts[0].ssh_proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(hosts[0].remote_data_dir.as_deref(), Some("/data/zf"));
        assert_eq!(hosts[1].id, "wsl:Arch");
        assert_eq!(hosts[1].kind, HostKind::Wsl);
        assert_eq!(hosts[1].wsl_distro.as_deref(), Some("Arch"));
        assert_eq!(hosts[1].wsl_user.as_deref(), Some("nick"));

        // hosts.json 已写入 schema: 2，且原 remotes.json 完整保留
        let hosts_disk = fs::read_to_string(store.hosts_path()).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&hosts_disk).unwrap();
        assert_eq!(parsed["schema"], 2);
        assert_eq!(fs::read_to_string(&legacy_path).unwrap(), legacy_json);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.hosts_path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // 删除迁移后的主机并重新加载，不应从旧 remotes.json 复活（严格幂等）
        store.delete("wsl:Arch").unwrap();
        let store2 = HostConfigStore::new(dir.path());
        let remaining = store2.list();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "ssh:prod-box");
        assert!(legacy_path.is_file());
    }

    #[test]
    fn save_paired_encrypts_token_in_vault_never_plaintext_and_cleans_on_delete() {
        let dir = tempfile::tempdir().unwrap();
        let store = HostConfigStore::new(dir.path());
        let plain_token = "zf_dev_tok_SUPER_SECRET_9876543210";

        let now = Utc::now().to_rfc3339();
        let record = HostRecord {
            id: "pair:inst-alpha".to_string(),
            kind: HostKind::Paired,
            name: "远端工作室".to_string(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: None,
            wsl_user: None,
            pair_instance_id: Some("inst-alpha".to_string()),
            pair_spki_sha256: Some(
                "ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789ABCDEF0123456789".to_string(),
            ),
            pair_device_id: Some("dev-001".to_string()),
            pair_addrs: vec!["100.64.0.5:17860".to_string()],
            pair_url: Some("wss://studio.example.com".to_string()),
            last_reachable_addr: Some("wss://studio.example.com".to_string()),
            credential_ref: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
            port_forwards: Vec::new(),
            last_connected_at: None,
            created_at: now.clone(),
            updated_at: now,
        };

        let saved = store.save_paired(record, plain_token).unwrap();
        assert_eq!(
            saved.credential_ref.as_deref(),
            Some("vault:remote:pair:pair:inst-alpha:token")
        );
        assert_eq!(
            saved.pair_spki_sha256.as_deref(),
            Some("abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789")
        );

        // hosts.json 与 vault.json 磁盘内容绝不能出现明文令牌
        let hosts_disk = fs::read_to_string(store.hosts_path()).unwrap();
        assert!(!hosts_disk.contains(plain_token));
        let vault_disk = fs::read_to_string(dir.path().join("secrets").join("vault.json")).unwrap();
        assert!(!vault_disk.contains(plain_token));

        // 正常解密读出令牌
        assert_eq!(
            store.get_paired_token(&saved.id).unwrap().as_deref(),
            Some(plain_token)
        );

        // 更新最近可达地址与连接时间
        store
            .update_last_reachable_addr(&saved.id, "100.64.0.5:17860")
            .unwrap();
        store.mark_connected(&saved.id);
        let refreshed = store.get(&saved.id).unwrap();
        assert_eq!(
            refreshed.last_reachable_addr.as_deref(),
            Some("100.64.0.5:17860")
        );
        assert!(refreshed.last_connected_at.is_some());

        // 删除主机时同步清理保险箱密钥
        store.delete(&saved.id).unwrap();
        assert!(store.get(&saved.id).is_none());
        let vault = SecretVault::new(dir.path().join("secrets"));
        assert_eq!(
            vault.get(&paired_token_vault_key(&saved.id)).unwrap(),
            None
        );
    }

    #[test]
    fn save_ssh_or_wsl_validates_kind_and_preserves_port_forwards() {
        let dir = tempfile::tempdir().unwrap();
        let store = HostConfigStore::new(dir.path());

        let rejected_local = HostConfigInput {
            id: None,
            kind: HostKind::Local,
            name: "local".into(),
            ssh_host: None,
            ssh_user: None,
            ssh_port: None,
            ssh_identity_file: None,
            ssh_proxy_jump: None,
            ssh_extra_args: Vec::new(),
            wsl_distro: None,
            wsl_user: None,
            remote_binary_path: None,
            local_server_binary: None,
            remote_data_dir: None,
            default_workspace_path: None,
            bootstrap_command: None,
            port_forwards: None,
        };
        assert!(store.save_ssh_or_wsl(rejected_local).is_err());

        let first = store
            .save_ssh_or_wsl(HostConfigInput {
                id: None,
                kind: HostKind::Ssh,
                name: "GPU".into(),
                ssh_host: Some("gpu.internal".into()),
                ssh_user: Some("alice".into()),
                ssh_port: Some(22),
                ssh_identity_file: None,
                ssh_proxy_jump: None,
                ssh_extra_args: vec![" -o ".into(), "ForwardAgent=no".into(), "".into()],
                wsl_distro: None,
                wsl_user: None,
                remote_binary_path: None,
                local_server_binary: None,
                remote_data_dir: None,
                default_workspace_path: None,
                bootstrap_command: None,
                port_forwards: Some(vec![crate::model::PortForwardRule {
                    id: "fwd-1".into(),
                    remote_port: 3000,
                    local_port: 13000,
                    label: Some("Web".into()),
                    auto_restore: true,
                    created_at: None,
                }]),
            })
            .unwrap();
        assert_eq!(first.id, "ssh:gpu.internal");
        assert_eq!(first.ssh_extra_args, vec!["-o", "ForwardAgent=no"]);

        // 再次保存且 port_forwards 为 None 时应保留原有转发规则
        let updated = store
            .save_ssh_or_wsl(HostConfigInput {
                id: Some(first.id.clone()),
                kind: HostKind::Ssh,
                name: "GPU 主节点".into(),
                ssh_host: Some("gpu.internal".into()),
                ssh_user: Some("bob".into()),
                ssh_port: Some(2222),
                ssh_identity_file: None,
                ssh_proxy_jump: None,
                ssh_extra_args: Vec::new(),
                wsl_distro: None,
                wsl_user: None,
                remote_binary_path: None,
                local_server_binary: None,
                remote_data_dir: None,
                default_workspace_path: None,
                bootstrap_command: None,
                port_forwards: None,
            })
            .unwrap();
        assert_eq!(updated.name, "GPU 主节点");
        assert_eq!(updated.port_forwards.len(), 1);
        assert_eq!(updated.port_forwards[0].id, "fwd-1");
        assert_eq!(updated.created_at, first.created_at);
    }

    #[test]
    fn get_paired_token_rejects_non_vault_credential_ref() {
        let dir = tempfile::tempdir().unwrap();
        let store = HostConfigStore::new(dir.path());
        let forged = serde_json::json!({
            "schema": 2,
            "hosts": [{
                "id": "pair:bad",
                "kind": "paired",
                "name": "Bad",
                "credential_ref": "plaintext_token_smuggled",
                "created_at": "2027-01-01T00:00:00Z",
                "updated_at": "2027-01-01T00:00:00Z"
            }]
        });
        fs::write(store.hosts_path(), serde_json::to_string(&forged).unwrap()).unwrap();
        assert!(store.get_paired_token("pair:bad").is_err());
    }
}

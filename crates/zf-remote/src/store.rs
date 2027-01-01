//! 统一主机配置持久化（`~/.zeroflow/hosts.json`）、旧 `remotes.json` 幂等迁移与 `SecretVault` 凭据管理。
//!
//! 安全与可靠性约束：
//! - 进程内按规范化 `data_dir` 键控互斥锁 + 跨进程 `.hosts.lock` 文件锁保护读改写，避免多实例丢失更新；
//! - 严格区分 `hosts.json` 不存在（`ErrorKind::NotFound`）与损坏/符号链接/权限错误：写入路径 fail-closed，
//!   绝不用空列表静默覆盖损坏配置；仅在 `hosts.json` 确实不存在时触发旧 `remotes.json` 幂等迁移；
//! - `hosts.json` 采用同目录随机临时文件 + `sync_all` + 原子 `rename` 写盘（Unix 权限 `0600`），
//!   Windows 遇到临时共享冲突仅有限重试 `rename`，绝不预先删除原 `hosts.json`；
//! - 已配对主机的 `device_token` 统一经 `SecretVault` AES-256-GCM 加密存放于 `<data_dir>/secrets/`，
//!   `hosts.json` 仅保存 `vault:remote:pair:<host_id>:token` 引用，读写与删除均严格限定在 `remote:pair:` 命名空间。

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{anyhow, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zf_vault::{SecretVault, VAULT_SECRET_PREFIX};

use crate::model::{HostConfigInput, HostKind, HostRecord, PortForwardRule, LOCAL_HOST_ID};

const HOSTS_FILE_SCHEMA: u32 = 2;
const HOSTS_FILE_NAME: &str = "hosts.json";
const HOSTS_LOCK_FILE: &str = ".hosts.lock";
const LEGACY_REMOTES_FILE_NAME: &str = "remotes.json";
const PAIRED_TOKEN_VAULT_PREFIX: &str = "remote:pair:";

/// 进程内按规范化数据目录键控的互斥锁，防止多个 `HostConfigStore` 实例并发丢失更新。
static HOSTS_LOCKS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

/// 常驻锁文件句柄；始终先持有进程内目录锁，再持有跨进程文件锁。
struct HostsFileLock(fs::File);

impl Drop for HostsFileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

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
    format!("{PAIRED_TOKEN_VAULT_PREFIX}{host_id}:token")
}

/// 严格解析属于 `vault:remote:pair:` 命名空间的保险箱键名。
fn extract_paired_vault_key(credential_ref: &str) -> Option<&str> {
    let vault_key = credential_ref.trim().strip_prefix(VAULT_SECRET_PREFIX)?;
    if vault_key.starts_with(PAIRED_TOKEN_VAULT_PREFIX)
        && vault_key.len() > PAIRED_TOKEN_VAULT_PREFIX.len()
    {
        Some(vault_key)
    } else {
        None
    }
}

/// 统一主机配置与加密凭据存储。
#[derive(Clone)]
pub struct HostConfigStore {
    data_dir: PathBuf,
    hosts_path: PathBuf,
    legacy_path: PathBuf,
    lock_path: PathBuf,
    vault: SecretVault,
}

impl HostConfigStore {
    /// 在指定 ZeroFlow 数据目录下创建配置存储实例（默认 `~/.zeroflow`）。
    pub fn new(data_dir: &Path) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            hosts_path: data_dir.join(HOSTS_FILE_NAME),
            legacy_path: data_dir.join(LEGACY_REMOTES_FILE_NAME),
            lock_path: data_dir.join(HOSTS_LOCK_FILE),
            vault: SecretVault::new(data_dir.join("secrets")),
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

    fn dir_lock(&self) -> Arc<Mutex<()>> {
        let key = fs::canonicalize(&self.data_dir).unwrap_or_else(|_| self.data_dir.clone());
        let map = HOSTS_LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// 检查末级数据目录（不创建目录，仅拒绝末级为符号链接或非目录）。
    fn inspect_existing_data_dir(&self) -> Result<bool> {
        match fs::symlink_metadata(&self.data_dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(anyhow!(
                        "拒绝使用符号链接作为主机配置目录 `{}`",
                        self.data_dir.display()
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(anyhow!(
                        "主机配置路径 `{}` 不是目录",
                        self.data_dir.display()
                    ));
                }
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(anyhow!(
                "检查主机配置目录 `{}` 失败: {e}",
                self.data_dir.display()
            )),
        }
    }

    fn ensure_data_dir(&self) -> Result<()> {
        if !self.inspect_existing_data_dir()? {
            fs::create_dir_all(&self.data_dir)
                .map_err(|e| anyhow!("创建主机配置目录 `{}` 失败: {e}", self.data_dir.display()))?;
        }
        Ok(())
    }

    fn inspect_regular_file(path: &Path, label: &str) -> Result<bool> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(anyhow!("拒绝访问符号链接{label} `{}`", path.display()));
                }
                if !meta.file_type().is_file() {
                    return Err(anyhow!("拒绝访问非普通文件{label} `{}`", path.display()));
                }
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(anyhow!("检查{label} `{}` 失败: {e}", path.display())),
        }
    }

    fn lock_for_write(&self) -> Result<HostsFileLock> {
        self.ensure_data_dir()?;
        Self::inspect_regular_file(&self.lock_path, "主机配置锁文件")?;
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts
            .open(&self.lock_path)
            .map_err(|e| anyhow!("打开主机配置锁文件 `{}` 失败: {e}", self.lock_path.display()))?;
        file.lock()
            .map_err(|e| anyhow!("获取主机配置独占锁 `{}` 失败: {e}", self.lock_path.display()))?;
        Ok(HostsFileLock(file))
    }

    /// 读取路径不补建锁文件或数据目录，仅在锁文件已存在时加共享锁。
    fn lock_for_read(&self) -> Result<Option<HostsFileLock>> {
        if !self.inspect_existing_data_dir()? {
            return Ok(None);
        }
        if !Self::inspect_regular_file(&self.lock_path, "主机配置锁文件")? {
            return Ok(None);
        }
        let file = fs::File::open(&self.lock_path).map_err(|e| {
            anyhow!(
                "只读打开主机配置锁文件 `{}` 失败: {e}",
                self.lock_path.display()
            )
        })?;
        file.lock_shared().map_err(|e| {
            anyhow!(
                "获取主机配置共享锁 `{}` 失败: {e}",
                self.lock_path.display()
            )
        })?;
        Ok(Some(HostsFileLock(file)))
    }

    /// 列出全部已保存的远程主机记录（首次加载时自动幂等迁移旧 `remotes.json`）。
    pub fn list(&self) -> Vec<HostRecord> {
        self.read_for_query().map(|f| f.hosts).unwrap_or_default()
    }

    /// 按主机 ID 查询单条记录。
    pub fn get(&self, id: &str) -> Option<HostRecord> {
        self.read_for_query()
            .ok()
            .and_then(|f| f.hosts.into_iter().find(|h| h.id == id))
    }

    fn read_for_query(&self) -> Result<HostsFile> {
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if !self.inspect_existing_data_dir()? {
            return Ok(HostsFile::default());
        }

        // 先尝试共享锁读取已有 hosts.json；若缺失且存在旧 remotes.json，再切独占锁执行一次性迁移
        let file_lock = self.lock_for_read()?;
        if Self::inspect_regular_file(&self.hosts_path, "主机配置文件")? {
            return self.read_hosts_file_strict();
        }
        let has_legacy = Self::inspect_regular_file(&self.legacy_path, "旧版远程配置文件")?;
        if !has_legacy {
            return Ok(HostsFile::default());
        }
        drop(file_lock);

        let _write_lock = self.lock_for_write()?;
        self.load_or_migrate_locked(true)
    }

    /// 保存或更新 SSH / WSL 主机配置（拒绝 `local` 与 `paired` 类型覆盖）。
    pub fn save_ssh_or_wsl(&self, input: HostConfigInput) -> Result<HostRecord> {
        if !matches!(input.kind, HostKind::Ssh | HostKind::Wsl) {
            return Err(anyhow!("仅支持通过本接口保存 SSH 或 WSL 主机配置"));
        }

        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;
        let mut data = self.load_or_migrate_locked(true)?;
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
            return Err(anyhow!(
                "主机地址或标识不能为空，且不能使用保留 ID `{LOCAL_HOST_ID}`"
            ));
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

        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;
        let mut data = self.load_or_migrate_locked(true)?;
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
                return Err(anyhow!("主机 `{id}` 已存在且不是配对主机，拒绝覆盖"));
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
        record.pair_spki_sha256 =
            clean_opt(record.pair_spki_sha256).map(|s| s.to_ascii_lowercase());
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

    /// 读取并解密指定配对主机的设备令牌（仅允许 `vault:remote:pair:` 命名空间引用）。
    pub fn get_paired_token(&self, host_id: &str) -> Result<Option<String>> {
        let data = self.read_for_query()?;
        let Some(host) = data.hosts.into_iter().find(|h| h.id == host_id) else {
            return Ok(None);
        };
        let Some(ref_str) = host.credential_ref else {
            return Ok(None);
        };
        let Some(vault_key) = extract_paired_vault_key(&ref_str) else {
            return Err(anyhow!(
                "主机 `{host_id}` 的凭据引用不在受允许的 `vault:{PAIRED_TOKEN_VAULT_PREFIX}` 命名空间内，已拒绝读取"
            ));
        };
        self.vault
            .get(vault_key)
            .map_err(|e| anyhow!("从密钥保险箱解密主机 `{host_id}` 令牌失败: {e}"))
    }

    /// 删除指定主机记录；仅在删除配对主机或携带 `remote:pair:` 引用时清理对应保险箱密钥。
    pub fn delete(&self, id: &str) -> Result<()> {
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;
        let mut data = self.load_or_migrate_locked(true)?;

        let mut should_clean_vault = false;
        let mut keys_to_delete: HashSet<String> = HashSet::new();
        let mut had_record = false;

        for host in &data.hosts {
            if host.id == id {
                had_record = true;
                if host.kind == HostKind::Paired {
                    should_clean_vault = true;
                }
                if let Some(ref ref_str) = host.credential_ref {
                    if let Some(key) = extract_paired_vault_key(ref_str) {
                        should_clean_vault = true;
                        keys_to_delete.insert(key.to_string());
                    }
                }
            }
        }

        if had_record {
            data.hosts.retain(|h| h.id != id);
            // 先原子提交 hosts.json 移除记录，再删除保险箱密钥，避免半途失败产生悬空引用
            self.write_file_locked(&data)?;
        }

        if should_clean_vault && self.vault.dir().exists() {
            keys_to_delete.insert(paired_token_vault_key(id));
            for key in keys_to_delete {
                self.vault
                    .delete(&key)
                    .map_err(|e| anyhow!("清理主机 `{id}` 的保险箱密钥 `{key}` 失败: {e}"))?;
            }
        }
        Ok(())
    }

    /// 更新主机最近一次成功连接时间戳（配置文件损坏或异常时 fail-closed 返回错误）。
    pub fn mark_connected(&self, id: &str) -> Result<()> {
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;
        let mut data = self.load_or_migrate_locked(true)?;
        if let Some(host) = data.hosts.iter_mut().find(|h| h.id == id) {
            let now = Utc::now().to_rfc3339();
            host.last_connected_at = Some(now.clone());
            host.updated_at = now;
            self.write_file_locked(&data)?;
        }
        Ok(())
    }

    /// 更新配对主机最近一次成功连通的地址，供后续重连优先尝试。
    pub fn update_last_reachable_addr(&self, id: &str, addr: &str) -> Result<()> {
        let trimmed = addr.trim();
        if trimmed.is_empty() {
            return Err(anyhow!("可达地址不能为空"));
        }
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;
        let mut data = self.load_or_migrate_locked(true)?;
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

    /// 整体替换指定主机的端口转发规则列表（传空 Vec 可清空全部规则）。
    pub fn update_port_forwards(
        &self,
        host_id: &str,
        forwards: Vec<PortForwardRule>,
    ) -> Result<HostRecord, String> {
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write().map_err(|e| e.to_string())?;
        let mut data = self.load_or_migrate_locked(true).map_err(|e| e.to_string())?;
        let Some(host) = data.hosts.iter_mut().find(|h| h.id == host_id) else {
            return Err(format!("未找到主机 `{host_id}`"));
        };
        host.port_forwards = forwards;
        host.updated_at = Utc::now().to_rfc3339();
        let updated = host.clone();
        self.write_file_locked(&data).map_err(|e| e.to_string())?;
        Ok(updated)
    }

    fn read_hosts_file_strict(&self) -> Result<HostsFile> {
        let raw = fs::read_to_string(&self.hosts_path).map_err(|e| {
            anyhow!(
                "读取主机配置文件 `{}` 失败: {e}",
                self.hosts_path.display()
            )
        })?;
        serde_json::from_str::<HostsFile>(&raw).map_err(|e| {
            anyhow!(
                "解析主机配置文件 `{}` 失败（拒绝覆盖损坏文件）: {e}",
                self.hosts_path.display()
            )
        })
    }

    /// 严格加载 `hosts.json`；仅在其确实不存在（`NotFound`）时尝试幂等迁移旧 `remotes.json`。
    fn load_or_migrate_locked(&self, persist_migration: bool) -> Result<HostsFile> {
        if Self::inspect_regular_file(&self.hosts_path, "主机配置文件")? {
            return self.read_hosts_file_strict();
        }
        if !Self::inspect_regular_file(&self.legacy_path, "旧版远程配置文件")? {
            return Ok(HostsFile::default());
        }

        let raw = fs::read_to_string(&self.legacy_path).map_err(|e| {
            anyhow!(
                "读取旧版远程配置文件 `{}` 失败: {e}",
                self.legacy_path.display()
            )
        })?;
        let legacy = serde_json::from_str::<LegacyRemotesFile>(&raw).map_err(|e| {
            anyhow!(
                "解析旧版远程配置文件 `{}` 失败: {e}",
                self.legacy_path.display()
            )
        })?;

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
        if persist_migration {
            // 原子写入 hosts.json 并保留原 remotes.json 作为只读降级备份
            self.write_file_locked(&migrated)?;
        }
        Ok(migrated)
    }

    fn write_file_locked(&self, data: &HostsFile) -> Result<()> {
        let _ = Self::inspect_regular_file(&self.hosts_path, "主机配置文件")?;
        let body = serde_json::to_vec_pretty(data)?;
        write_file_atomic(&self.hosts_path, &body)
    }
}

/// 判断 Windows `fs::rename` 错误是否属于短暂共享/锁定冲突。
#[cfg(windows)]
fn is_transient_windows_rename_error(err: &std::io::Error) -> bool {
    err.kind() == ErrorKind::PermissionDenied || matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

/// 原子写盘（Unix 创建临时文件时即限定 `0600` 权限；Windows 有限重试 `rename`，绝不先删除原文件）。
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

    let mut opts = OpenOptions::new();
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

    #[cfg(windows)]
    {
        // Rust 在 Windows 上已使用 MoveFileExW(MOVEFILE_REPLACE_EXISTING) 原子替换；
        // 遇到杀软/索引短暂占用时最多重试 5 次，耗尽仅清理临时文件，严禁删除原 hosts.json。
        const RETRY_DELAYS_MS: [u64; 5] = [10, 15, 20, 25, 30];
        let mut rename_result = fs::rename(&tmp_path, path);
        if let Err(ref first_err) = rename_result {
            if is_transient_windows_rename_error(first_err) {
                for delay_ms in RETRY_DELAYS_MS {
                    std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                    rename_result = fs::rename(&tmp_path, path);
                    match &rename_result {
                        Ok(()) => break,
                        Err(e) if is_transient_windows_rename_error(e) => continue,
                        Err(_) => break,
                    }
                }
            }
        }
        if let Err(err) = rename_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
    }

    #[cfg(not(windows))]
    {
        if let Err(err) = fs::rename(&tmp_path, path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(err.into());
        }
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

    fn sample_ssh_input(host: &str) -> HostConfigInput {
        HostConfigInput {
            id: None,
            kind: HostKind::Ssh,
            name: host.to_string(),
            ssh_host: Some(host.to_string()),
            ssh_user: Some("nick".to_string()),
            ssh_port: Some(22),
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
        }
    }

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
        store.mark_connected(&saved.id).unwrap();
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
            kind: HostKind::Local,
            ..sample_ssh_input("local")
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
                port_forwards: Some(vec![PortForwardRule {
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

        // 通过 update_port_forwards 更新并清空全部规则
        let with_new = store
            .update_port_forwards(
                &first.id,
                vec![PortForwardRule {
                    id: "fwd-2".into(),
                    remote_port: 8080,
                    local_port: 0,
                    label: None,
                    auto_restore: false,
                    created_at: None,
                }],
            )
            .unwrap();
        assert_eq!(with_new.port_forwards.len(), 1);
        assert_eq!(with_new.port_forwards[0].id, "fwd-2");

        let cleared = store.update_port_forwards(&first.id, Vec::new()).unwrap();
        assert!(cleared.port_forwards.is_empty());
        assert!(store.get(&first.id).unwrap().port_forwards.is_empty());
        assert!(store.update_port_forwards("ssh:missing", Vec::new()).is_err());

        // 删除 SSH 主机不应创建 secrets/ 目录
        store.delete(&first.id).unwrap();
        assert!(!dir.path().join("secrets").exists());
    }

    #[test]
    fn corrupted_hosts_json_fails_closed_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let store = HostConfigStore::new(dir.path());
        let corrupted = "{ invalid json !!!";
        fs::write(store.hosts_path(), corrupted).unwrap();
        // 即使存在旧 remotes.json，也绝不能在 hosts.json 损坏时回退迁移覆盖
        fs::write(
            store.legacy_path(),
            r#"{"schema":1,"profiles":[]}"#,
        )
        .unwrap();

        assert!(store.save_ssh_or_wsl(sample_ssh_input("10.0.0.5")).is_err());
        assert!(store.delete("ssh:10.0.0.5").is_err());
        assert!(store.mark_connected("ssh:10.0.0.5").is_err());
        assert!(store
            .update_last_reachable_addr("ssh:10.0.0.5", "10.0.0.5:17860")
            .is_err());
        assert!(store.update_port_forwards("ssh:10.0.0.5", Vec::new()).is_err());

        // 原损坏文件必须原封不动保留
        assert_eq!(fs::read_to_string(store.hosts_path()).unwrap(), corrupted);
    }

    #[test]
    fn credential_ref_is_restricted_to_remote_pair_namespace() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));
        vault
            .set("channel:feishu:app_secret", "feishu_secret_must_survive")
            .unwrap();

        let store = HostConfigStore::new(dir.path());
        let forged = serde_json::json!({
            "schema": 2,
            "hosts": [
                {
                    "id": "pair:plain",
                    "kind": "paired",
                    "name": "Plain",
                    "credential_ref": "plaintext_token_smuggled",
                    "created_at": "2027-01-01T00:00:00Z",
                    "updated_at": "2027-01-01T00:00:00Z"
                },
                {
                    "id": "pair:cross-ns",
                    "kind": "paired",
                    "name": "CrossNs",
                    "credential_ref": "vault:channel:feishu:app_secret",
                    "created_at": "2027-01-01T00:00:00Z",
                    "updated_at": "2027-01-01T00:00:00Z"
                }
            ]
        });
        fs::write(store.hosts_path(), serde_json::to_string(&forged).unwrap()).unwrap();

        // 非 vault: 与越权命名空间引用都必须被拒绝读取
        assert!(store.get_paired_token("pair:plain").is_err());
        assert!(store.get_paired_token("pair:cross-ns").is_err());

        // 删除篡改的主机记录绝不能误删无关的飞书密钥
        store.delete("pair:cross-ns").unwrap();
        assert_eq!(
            vault.get("channel:feishu:app_secret").unwrap().as_deref(),
            Some("feishu_secret_must_survive")
        );
    }

    #[test]
    fn separate_store_instances_preserve_all_concurrent_updates() {
        use std::sync::Barrier;
        use std::thread;

        let dir = tempfile::tempdir().unwrap();
        let threads = 8usize;
        let barrier = Arc::new(Barrier::new(threads));

        let handles: Vec<_> = (0..threads)
            .map(|i| {
                let b = barrier.clone();
                let path = dir.path().to_path_buf();
                thread::spawn(move || {
                    // 每个线程独立构造 HostConfigStore 实例，验证按路径键控锁 + 文件锁生效
                    let store = HostConfigStore::new(&path);
                    b.wait();
                    let host = format!("node-{i}.internal");
                    store.save_ssh_or_wsl(sample_ssh_input(&host)).unwrap();
                    format!("ssh:{host}")
                })
            })
            .collect();

        let expected: HashSet<String> = handles
            .into_iter()
            .map(|h| h.join().expect("并发保存线程不应 panic"))
            .collect();

        let store = HostConfigStore::new(dir.path());
        let actual: HashSet<String> = store.list().into_iter().map(|h| h.id).collect();
        assert_eq!(actual, expected, "检测到并发写入丢失更新");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_hosts_file_and_lock_file() {
        use std::os::unix::fs::symlink;

        let dir1 = tempfile::tempdir().unwrap();
        let real = dir1.path().join("real.json");
        fs::write(&real, r#"{"schema":2,"hosts":[]}"#).unwrap();
        symlink(&real, dir1.path().join("hosts.json")).unwrap();
        let store1 = HostConfigStore::new(dir1.path());
        assert!(store1.save_ssh_or_wsl(sample_ssh_input("10.0.0.1")).is_err());

        let dir2 = tempfile::tempdir().unwrap();
        let lock_target = dir2.path().join("external.lock");
        fs::write(&lock_target, b"decoy").unwrap();
        symlink(&lock_target, dir2.path().join(".hosts.lock")).unwrap();
        let store2 = HostConfigStore::new(dir2.path());
        assert!(store2.save_ssh_or_wsl(sample_ssh_input("10.0.0.2")).is_err());
    }
}

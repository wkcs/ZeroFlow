//! ZeroFlow 内置加密密钥保险箱（`SecretVault`）。
//!
//! 设计目标：
//! - 让用户在桌面端/CLI 直接粘贴飞书 `App Secret`、插件凭据等敏感配置，**无需手动配置环境变量**；
//! - 采用 `AES-256-GCM`（`ring`）加密落盘至 `$ZEROFLOW_HOME/secrets/vault.json`，
//!   主密钥存放于 `$ZEROFLOW_HOME/secrets/master.key`（Unix 权限目录 `0700`、文件 `0600`）；
//! - SQLite、`bot.toml`、前端返回值与日志中**仅存储/传递不透明引用 `vault:<key>`**，绝不明文落库；
//! - 每次写入生成全新随机 12 字节 Nonce，并以 `key` 作为 AAD 防止密文跨键替换；
//! - 向下兼容 `env:<VAR_NAME>` 环境变量引用（无头服务器/CI 高级模式）。

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use chrono::Utc;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// 进程内按规范化目录键控的保险箱读写锁，避免多线程并发读-改-写丢失更新。
static VAULT_LOCKS: OnceLock<Mutex<BTreeMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();

/// 保险箱密钥引用前缀（例如 `vault:channel:bot-helper-feishu:app_secret`）。
pub const VAULT_SECRET_PREFIX: &str = "vault:";

const MASTER_KEY_LEN: usize = 32;
const MASTER_KEY_FILE: &str = "master.key";
const VAULT_DATA_FILE: &str = "vault.json";
const VAULT_LOCK_FILE: &str = ".vault.lock";

/// 始终先持有目录互斥锁，再持有文件锁。锁文件常驻，避免替换文件后锁住不同的文件对象。
struct VaultFileLock(fs::File);

impl Drop for VaultFileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EncryptedEntry {
    nonce_hex: String,
    ciphertext_hex: String,
    updated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultFile {
    version: u32,
    entries: BTreeMap<String, EncryptedEntry>,
}

impl Default for VaultFile {
    fn default() -> Self {
        Self {
            version: 1,
            entries: BTreeMap::new(),
        }
    }
}

/// 进程内零全局状态、按目录隔离的本地加密密钥保险箱。
#[derive(Debug, Clone)]
pub struct SecretVault {
    dir: PathBuf,
}

impl SecretVault {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn master_key_path(&self) -> PathBuf {
        self.dir.join(MASTER_KEY_FILE)
    }

    fn vault_file_path(&self) -> PathBuf {
        self.dir.join(VAULT_DATA_FILE)
    }

    fn dir_lock(&self) -> Arc<Mutex<()>> {
        let key = fs::canonicalize(&self.dir).unwrap_or_else(|_| self.dir.clone());
        let map = VAULT_LOCKS.get_or_init(|| Mutex::new(BTreeMap::new()));
        let mut guard = map.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// 检查末级密钥保险箱目录（不创建目录、不修改权限）。
    ///
    /// 返回 `Ok(true)` 表示目标路径存在且为普通目录，`Ok(false)` 表示目录尚未创建；
    /// 若末级路径为符号链接或非目录文件，fail-closed 返回错误。
    /// 仅检查末级目录本身，避免误拒 macOS `/var -> /private/var` 等父级系统符号链接。
    fn inspect_existing_dir(&self) -> Result<bool, String> {
        match fs::symlink_metadata(&self.dir) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "拒绝使用符号链接作为密钥保险箱目录 `{}`",
                        self.dir.display()
                    ));
                }
                if !meta.file_type().is_dir() {
                    return Err(format!(
                        "密钥保险箱路径 `{}` 不是目录",
                        self.dir.display()
                    ));
                }
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!(
                "检查密钥保险箱目录 `{}` 失败: {e}",
                self.dir.display()
            )),
        }
    }

    fn ensure_dir(&self) -> Result<(), String> {
        if !self.inspect_existing_dir()? {
            fs::create_dir_all(&self.dir)
                .map_err(|e| format!("创建密钥保险箱目录 `{}` 失败: {e}", self.dir.display()))?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("设置密钥保险箱目录 `{}` 权限 0700 失败: {e}", self.dir.display()))?;
        }
        Ok(())
    }

    fn inspect_regular_file(path: &Path, label: &str) -> Result<Option<fs::Metadata>, String> {
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(format!("拒绝访问符号链接{label} `{}`", path.display()));
                }
                if !meta.file_type().is_file() {
                    return Err(format!("拒绝访问非普通文件{label} `{}`", path.display()));
                }
                Ok(Some(meta))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("检查{label} `{}` 失败: {e}", path.display())),
        }
    }

    fn lock_for_write(&self) -> Result<VaultFileLock, String> {
        self.ensure_dir()?;
        let path = self.dir.join(VAULT_LOCK_FILE);
        Self::inspect_regular_file(&path, "保险箱锁文件")?;
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts
            .open(&path)
            .map_err(|e| format!("打开保险箱锁文件 `{}` 失败: {e}", path.display()))?;
        file.lock()
            .map_err(|e| format!("获取保险箱独占锁 `{}` 失败: {e}", path.display()))?;
        Ok(VaultFileLock(file))
    }

    /// 旧版保险箱可能已有数据但没有锁文件，读取时不补建任何文件。
    fn lock_for_read(&self) -> Result<Option<VaultFileLock>, String> {
        let path = self.dir.join(VAULT_LOCK_FILE);
        if Self::inspect_regular_file(&path, "保险箱锁文件")?.is_none() {
            return Ok(None);
        }
        let file = fs::File::open(&path)
            .map_err(|e| format!("只读打开保险箱锁文件 `{}` 失败: {e}", path.display()))?;
        file.lock_shared()
            .map_err(|e| format!("获取保险箱共享锁 `{}` 失败: {e}", path.display()))?;
        Ok(Some(VaultFileLock(file)))
    }

    fn sync_parent_dir(path: &Path) {
        #[cfg(unix)]
        {
            if let Some(parent) = path.parent() {
                if let Ok(dir) = fs::File::open(parent) {
                    let _ = dir.sync_all();
                }
            }
        }
        #[cfg(not(unix))]
        let _ = path;
    }

    fn write_private_temp(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "vault".to_string());
        // 使用进程 ID 与随机 UUID 生成唯一临时文件名，避免固定 `.tmp` 并发冲突
        let tmp = path.with_file_name(format!("{file_name}.tmp.{}.{}", std::process::id(), Uuid::new_v4()));

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // 创建时即限定 0600 权限，避免先以宽松默认权限落盘再 chmod 的竞态窗口
            opts.mode(0o600);
        }

        let mut file = opts
            .open(&tmp)
            .map_err(|e| format!("创建临时文件 `{}` 失败: {e}", tmp.display()))?;

        let write_result = (|| -> Result<(), String> {
            file.write_all(bytes)
                .map_err(|e| format!("写入临时文件 `{}` 失败: {e}", tmp.display()))?;
            file.sync_all()
                .map_err(|e| format!("刷盘临时文件 `{}` 失败: {e}", tmp.display()))?;
            Ok(())
        })();
        drop(file);
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(tmp)
    }

    fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
        let tmp = Self::write_private_temp(path, bytes)?;
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("原子替换 `{}` 失败: {e}", path.display()));
        }
        Self::sync_parent_dir(path);
        Ok(())
    }

    fn read_master_key_file(path: &Path) -> Result<[u8; MASTER_KEY_LEN], String> {
        let meta = Self::inspect_regular_file(path, "主密钥")?
            .ok_or_else(|| format!("主密钥 `{}` 不存在", path.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if (meta.permissions().mode() & 0o777) != 0o600 {
                fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                    .map_err(|e| format!("收紧主密钥 `{}` 权限至 0600 失败: {e}", path.display()))?;
            }
        }
        #[cfg(not(unix))]
        let _ = meta;

        let raw = fs::read(path)
            .map_err(|e| format!("读取主密钥 `{}` 失败: {e}", path.display()))?;
        if raw.len() != MASTER_KEY_LEN {
            return Err(format!(
                "主密钥长度异常（期望 {MASTER_KEY_LEN} 字节，实际 {} 字节）",
                raw.len()
            ));
        }
        let mut key = [0u8; MASTER_KEY_LEN];
        key.copy_from_slice(&raw);
        Ok(key)
    }

    /// 只读加载既有主密钥；若 `master.key` 缺失则明确报错，绝不自动新建主密钥。
    fn load_existing_master_key_locked(&self) -> Result<[u8; MASTER_KEY_LEN], String> {
        let path = self.master_key_path();
        if Self::inspect_regular_file(&path, "主密钥")?.is_none() {
            return Err(format!(
                "主密钥 `{}` 缺失或已被删除，无法解密密钥保险箱中已保存的凭据",
                path.display()
            ));
        }
        Self::read_master_key_file(&path)
    }

    fn load_or_create_master_key_locked(&self) -> Result<[u8; MASTER_KEY_LEN], String> {
        self.ensure_dir()?;
        let path = self.master_key_path();
        if Self::inspect_regular_file(&path, "主密钥")?.is_some() {
            return Self::read_master_key_file(&path);
        }

        let rng = SystemRandom::new();
        let mut key = [0u8; MASTER_KEY_LEN];
        rng.fill(&mut key)
            .map_err(|_| "生成加密主密钥随机数失败".to_string())?;
        // 首次创建采用临时文件 + hard_link 独占落盘，即使跨进程并发初始化也绝不覆盖既有 master.key
        let tmp = Self::write_private_temp(&path, &key)?;
        match fs::hard_link(&tmp, &path) {
            Ok(()) => {
                let _ = fs::remove_file(&tmp);
                Self::sync_parent_dir(&path);
                Ok(key)
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                let _ = fs::remove_file(&tmp);
                Self::read_master_key_file(&path)
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp);
                Err(format!("独占创建主密钥 `{}` 失败: {e}", path.display()))
            }
        }
    }

    fn load_vault_file_locked(&self) -> Result<VaultFile, String> {
        let path = self.vault_file_path();
        if Self::inspect_regular_file(&path, "密钥保险箱")?.is_none() {
            return Ok(VaultFile::default());
        }
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("读取密钥保险箱 `{}` 失败: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("解析密钥保险箱 `{}` 失败: {e}", path.display()))
    }

    fn save_vault_file_locked(&self, file: &VaultFile) -> Result<(), String> {
        self.ensure_dir()?;
        let path = self.vault_file_path();
        // 写入前同样拒绝目标路径为符号链接或非普通文件
        let _ = Self::inspect_regular_file(&path, "密钥保险箱")?;
        let text = serde_json::to_string_pretty(file)
            .map_err(|e| format!("序列化密钥保险箱失败: {e}"))?;
        Self::write_private_atomic(&path, text.as_bytes())
    }

    fn make_key(raw: &[u8; MASTER_KEY_LEN]) -> Result<LessSafeKey, String> {
        let unbound = UnboundKey::new(&AES_256_GCM, raw)
            .map_err(|_| "初始化 AES-256-GCM 密钥失败".to_string())?;
        Ok(LessSafeKey::new(unbound))
    }

    /// 加密并保存一条密钥，返回不透明引用 `vault:<key>`。
    pub fn set(&self, key: &str, plaintext: &str) -> Result<String, String> {
        let clean_key = key.trim();
        if clean_key.is_empty() {
            return Err("密钥键名不能为空".into());
        }
        if plaintext.is_empty() {
            return Err("密钥明文不能为空".into());
        }

        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;

        let master = self.load_or_create_master_key_locked()?;
        let cipher = Self::make_key(&master)?;
        let rng = SystemRandom::new();
        let mut nonce_bytes = [0u8; NONCE_LEN];
        rng.fill(&mut nonce_bytes)
            .map_err(|_| "生成随机 Nonce 失败".to_string())?;

        let mut in_out = plaintext.as_bytes().to_vec();
        cipher
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce_bytes),
                Aad::from(clean_key.as_bytes()),
                &mut in_out,
            )
            .map_err(|_| "加密密钥失败".to_string())?;

        let mut vault = self.load_vault_file_locked()?;
        vault.entries.insert(
            clean_key.to_string(),
            EncryptedEntry {
                nonce_hex: hex::encode(nonce_bytes),
                ciphertext_hex: hex::encode(&in_out),
                updated_at: Utc::now().to_rfc3339(),
            },
        );
        self.save_vault_file_locked(&vault)?;
        Ok(format!("{VAULT_SECRET_PREFIX}{clean_key}"))
    }

    /// 按键名解密读取一条密钥；不存在返回 `Ok(None)`。
    pub fn get(&self, key: &str) -> Result<Option<String>, String> {
        if !self.inspect_existing_dir()? {
            return Ok(None);
        }
        let clean_key = key.trim();
        if clean_key.is_empty() {
            return Ok(None);
        }
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if !self.inspect_existing_dir()? {
            return Ok(None);
        }

        let _file_lock = self.lock_for_read()?;
        let vault = self.load_vault_file_locked()?;
        if vault.entries.is_empty() {
            return Ok(None);
        }
        let master = self.load_existing_master_key_locked()?;
        let Some(entry) = vault.entries.get(clean_key) else {
            return Ok(None);
        };
        let cipher = Self::make_key(&master)?;

        let nonce_vec =
            hex::decode(&entry.nonce_hex).map_err(|e| format!("解码 Nonce 失败: {e}"))?;
        let nonce_arr: [u8; NONCE_LEN] = nonce_vec
            .try_into()
            .map_err(|_| "密钥 Nonce 长度非法".to_string())?;
        let mut in_out =
            hex::decode(&entry.ciphertext_hex).map_err(|e| format!("解码密文失败: {e}"))?;

        let plain = cipher
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::from(clean_key.as_bytes()),
                &mut in_out,
            )
            .map_err(|_| format!("解密密钥 `{clean_key}` 失败（数据可能已损坏或被篡改）"))?;
        String::from_utf8(plain.to_vec())
            .map(Some)
            .map_err(|e| format!("密钥明文不是合法 UTF-8: {e}"))
    }

    /// 删除指定密钥（不存在时幂等返回 `Ok(())`）。
    pub fn delete(&self, key: &str) -> Result<(), String> {
        let clean_key = key.trim();
        if clean_key.is_empty() {
            return Ok(());
        }
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;

        let mut vault = self.load_vault_file_locked()?;
        if vault.entries.remove(clean_key).is_some() {
            self.save_vault_file_locked(&vault)?;
        }
        Ok(())
    }

    /// 持有同一把独占锁批量删除匹配的密钥，返回实际删除条数。拒绝空前缀以防误清空保险箱。
    pub fn delete_with_prefix(&self, prefix: &str) -> Result<usize, String> {
        if prefix.trim().is_empty() {
            return Err("密钥前缀不能为空".into());
        }
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let _file_lock = self.lock_for_write()?;

        let mut vault = self.load_vault_file_locked()?;
        let before = vault.entries.len();
        vault.entries.retain(|key, _| !key.starts_with(prefix));
        let removed = before - vault.entries.len();
        if removed > 0 {
            self.save_vault_file_locked(&vault)?;
        }
        Ok(removed)
    }

    /// 列出所有以指定前缀开头的密钥名（按字典序返回，供插件命名空间清理等场景使用）。
    pub fn list_keys_with_prefix(&self, prefix: &str) -> Result<Vec<String>, String> {
        if !self.inspect_existing_dir()? {
            return Ok(Vec::new());
        }
        let lock = self.dir_lock();
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        if !self.inspect_existing_dir()? {
            return Ok(Vec::new());
        }

        let _file_lock = self.lock_for_read()?;
        let vault = self.load_vault_file_locked()?;
        Ok(vault
            .entries
            .keys()
            .filter(|k| k.starts_with(prefix))
            .cloned()
            .collect())
    }

    /// 解析 `secret_ref`：支持 `vault:<key>` 内置保险箱解密与 `env:<VAR>` 环境变量读取。
    pub fn resolve_ref(&self, secret_ref: &str) -> Result<String, String> {
        let trimmed = secret_ref.trim();
        if trimmed.is_empty() {
            return Err("密钥引用不能为空".into());
        }
        if let Some(vault_key) = trimmed.strip_prefix(VAULT_SECRET_PREFIX) {
            return self
                .get(vault_key)?
                .ok_or_else(|| format!("内置保险箱中未找到密钥 `{vault_key}`，请重新填写保存"));
        }
        if let Some(env_name) = trimmed.strip_prefix("env:") {
            return std::env::var(env_name.trim())
                .map_err(|_| format!("未找到密钥环境变量 `{}`", env_name.trim()));
        }
        Ok(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_vault_encrypts_decrypts_updates_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));

        let secret = "feishu_super_secret_value_12345";
        let key = "channel:bot-helper-feishu:app_secret";
        let ref_str = vault.set(key, secret).unwrap();
        assert_eq!(ref_str, format!("{VAULT_SECRET_PREFIX}{key}"));

        // 落盘 JSON 文件绝不能包含明文
        let disk_text = fs::read_to_string(vault.vault_file_path()).unwrap();
        assert!(!disk_text.contains(secret));

        // 正确解密读取
        assert_eq!(vault.get(key).unwrap().as_deref(), Some(secret));
        assert_eq!(vault.resolve_ref(&ref_str).unwrap(), secret);

        // 覆盖更新
        vault.set(key, "updated_secret_67890").unwrap();
        assert_eq!(
            vault.resolve_ref(&ref_str).unwrap(),
            "updated_secret_67890"
        );

        // 删除后应返回 None 且 resolve_ref 报错
        vault.delete(key).unwrap();
        assert_eq!(vault.get(key).unwrap(), None);
        assert!(vault.resolve_ref(&ref_str).is_err());
    }

    #[test]
    fn secret_vault_rejects_tampered_ciphertext_or_key_swap() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));

        vault.set("key-a", "secret-a").unwrap();

        // 把 key-a 的密文搬运到 key-b，AAD 必须拦截解密
        let mut file = vault.load_vault_file_locked().unwrap();
        let copied = file.entries.get("key-a").unwrap().clone();
        file.entries.insert("key-b".into(), copied);
        vault.save_vault_file_locked(&file).unwrap();
        assert!(vault.get("key-b").is_err());

        // 篡改密文末字节必须解密失败
        let entry = file.entries.get_mut("key-a").unwrap();
        let mut bytes = hex::decode(&entry.ciphertext_hex).unwrap();
        *bytes.last_mut().unwrap() ^= 0xff;
        entry.ciphertext_hex = hex::encode(bytes);
        vault.save_vault_file_locked(&file).unwrap();
        assert!(vault.get("key-a").is_err());
    }

    #[test]
    fn secret_vault_lists_keys_with_prefix_in_sorted_order() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));

        // 保险箱文件尚未创建时应返回空列表
        assert_eq!(vault.list_keys_with_prefix("plugin:a:").unwrap(), Vec::<String>::new());

        vault.set("plugin:ab:token", "v1").unwrap();
        vault.set("plugin:a:zeta", "v2").unwrap();
        vault.set("plugin:a:alpha", "v3").unwrap();
        vault.set("channel:feishu:secret", "v4").unwrap();

        assert_eq!(
            vault.list_keys_with_prefix("plugin:a:").unwrap(),
            vec!["plugin:a:alpha".to_string(), "plugin:a:zeta".to_string()]
        );
        assert_eq!(
            vault.list_keys_with_prefix("plugin:z:").unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn secret_vault_atomic_write_avoids_fixed_tmp_collision_and_sets_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let secrets_dir = dir.path().join("secrets");
        fs::create_dir_all(&secrets_dir).unwrap();
        // 预先放置固定 .tmp 文件模拟并发写入者或旧残留
        let decoy_tmp = secrets_dir.join("vault.tmp");
        fs::write(&decoy_tmp, b"decoy-content").unwrap();

        let vault = SecretVault::new(secrets_dir.clone());
        vault.set("plugin:demo:token", "secret-val").unwrap();

        // 加固后应使用随机唯一临时文件名，不会覆盖或误删固定 vault.tmp
        assert_eq!(fs::read(&decoy_tmp).unwrap(), b"decoy-content");
        // 不应遗留 *.tmp.* 临时文件
        let leftovers: Vec<String> = fs::read_dir(&secrets_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "检测到残留临时文件: {leftovers:?}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir_mode = fs::metadata(&secrets_dir).unwrap().permissions().mode() & 0o777;
            let key_mode = fs::metadata(vault.master_key_path()).unwrap().permissions().mode() & 0o777;
            let data_mode = fs::metadata(vault.vault_file_path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(key_mode, 0o600);
            assert_eq!(data_mode, 0o600);
        }
    }

    #[test]
    fn secret_vault_deletes_only_matching_prefix_under_lock() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));
        vault.set("plugin:a:first", "one").unwrap();
        vault.set("plugin:a:second", "two").unwrap();
        vault.set("plugin:ab:key", "other").unwrap();
        assert!(vault.delete_with_prefix("").is_err());
        assert_eq!(vault.delete_with_prefix("plugin:a:").unwrap(), 2);
        assert_eq!(vault.delete_with_prefix("plugin:a:").unwrap(), 0);
        assert_eq!(vault.list_keys_with_prefix("").unwrap(), ["plugin:ab:key"]);
        assert_eq!(
            vault.get("plugin:ab:key").unwrap().as_deref(),
            Some("other")
        );
    }

    #[test]
    fn secret_vault_reads_never_create_directory_or_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));
        assert_eq!(vault.get("key").unwrap(), None);
        assert!(vault.list_keys_with_prefix("").unwrap().is_empty());
        assert!(!vault.dir().exists());

        fs::create_dir(vault.dir()).unwrap();
        assert_eq!(vault.get("key").unwrap(), None);
        assert!(vault.list_keys_with_prefix("").unwrap().is_empty());
        assert_eq!(fs::read_dir(vault.dir()).unwrap().count(), 0);

        // 兼容旧版保险箱，读取已有数据也不补建锁文件。
        vault.set("key", "value").unwrap();
        let lock = vault.dir().join(".vault.lock");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        fs::remove_file(&lock).unwrap();
        assert_eq!(vault.get("key").unwrap().as_deref(), Some("value"));
        assert_eq!(vault.list_keys_with_prefix("").unwrap(), ["key"]);
        assert!(!lock.exists());
    }

    #[cfg(unix)]
    #[test]
    fn secret_vault_rejects_symlink_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));
        fs::create_dir(vault.dir()).unwrap();
        let target = dir.path().join("external");
        fs::write(&target, b"external").unwrap();
        std::os::unix::fs::symlink(&target, vault.dir().join(".vault.lock")).unwrap();

        assert!(vault.get("key").unwrap_err().contains("符号链接"));
        assert!(vault
            .list_keys_with_prefix("")
            .unwrap_err()
            .contains("符号链接"));
        assert!(vault.set("key", "value").unwrap_err().contains("符号链接"));
        assert!(vault.delete("key").unwrap_err().contains("符号链接"));
        assert!(vault
            .delete_with_prefix("key")
            .unwrap_err()
            .contains("符号链接"));
        assert!(!vault.master_key_path().exists());
        assert!(!vault.vault_file_path().exists());
    }

    #[test]
    fn secret_vault_mixed_operations_across_processes_preserve_keys() {
        const CHILD_DIR: &str = "ZF_VAULT_TEST_CHILD_DIR";
        const ROUNDS: usize = 6;
        // 子进程各自持有独立的进程内锁，只有文件锁能保护跨进程读改写。
        if let Some(dir) = std::env::var_os(CHILD_DIR) {
            let vault = SecretVault::new(dir.into());
            let pid = std::process::id();
            let temp = format!("temp:{pid}");
            for i in 0..ROUNDS {
                let key = format!("keep:{pid}:{i}");
                vault.set(&temp, "temporary").unwrap();
                vault.set(&key, &key).unwrap();
                assert_eq!(vault.get(&key).unwrap().as_deref(), Some(key.as_str()));
                vault.delete(&temp).unwrap();
                assert_eq!(vault.get(&temp).unwrap(), None);
            }
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let vault = SecretVault::new(dir.path().join("secrets"));
        let exe = std::env::current_exe().unwrap();
        let children: Vec<_> = (0..4)
            .map(|_| {
                crate::proc::hidden_command(exe.to_str().unwrap())
                    .args(["--exact", "secrets::tests::secret_vault_mixed_operations_across_processes_preserve_keys"])
                    .env(CHILD_DIR, vault.dir())
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                    .unwrap()
            })
            .collect();
        let outputs: Vec<_> = children
            .into_iter()
            .map(|c| c.wait_with_output().unwrap())
            .collect();
        for output in &outputs {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
        }
        let keys = vault.list_keys_with_prefix("").unwrap();
        assert_eq!(keys.len(), outputs.len() * ROUNDS);
        for key in keys {
            assert!(key.starts_with("keep:"));
            assert_eq!(vault.get(&key).unwrap(), Some(key));
        }
    }

    #[test]
    fn secret_vault_concurrent_init_and_set_preserves_all_keys() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let dir = tempfile::tempdir().unwrap();
        let secrets_dir = dir.path().join("secrets");
        let thread_count = 8usize;
        let barrier = Arc::new(Barrier::new(thread_count));

        let handles: Vec<_> = (0..thread_count)
            .map(|i| {
                let b = barrier.clone();
                let d = secrets_dir.clone();
                thread::spawn(move || {
                    let vault = SecretVault::new(d);
                    b.wait();
                    let key = format!("plugin:concurrent:k{i}");
                    let val = format!("secret-value-{i}");
                    vault.set(&key, &val).unwrap();
                    (key, val)
                })
            })
            .collect();

        let expected: Vec<(String, String)> = handles
            .into_iter()
            .map(|h| h.join().expect("并发写入线程不应 panic"))
            .collect();

        let vault = SecretVault::new(secrets_dir);
        let keys = vault.list_keys_with_prefix("plugin:concurrent:").unwrap();
        assert_eq!(keys.len(), thread_count, "存在并发覆盖丢失更新: {keys:?}");
        for (k, v) in expected {
            assert_eq!(vault.get(&k).unwrap().as_deref(), Some(v.as_str()));
        }
    }

    #[cfg(unix)]
    #[test]
    fn secret_vault_rejects_symlink_master_key_and_vault_file() {
        use std::os::unix::fs::symlink;

        // 1. master.key 为符号链接时必须拒绝读取与写入
        let dir1 = tempfile::tempdir().unwrap();
        let secrets_dir1 = dir1.path().join("secrets");
        fs::create_dir_all(&secrets_dir1).unwrap();
        let real_key = dir1.path().join("real.key");
        fs::write(&real_key, [42u8; MASTER_KEY_LEN]).unwrap();
        symlink(&real_key, secrets_dir1.join(MASTER_KEY_FILE)).unwrap();

        let vault1 = SecretVault::new(secrets_dir1);
        assert!(vault1.set("plugin:a:k", "v").is_err());

        // 2. vault.json 为符号链接时必须拒绝读取、列举、写入与删除
        let dir2 = tempfile::tempdir().unwrap();
        let secrets_dir2 = dir2.path().join("secrets");
        let vault2 = SecretVault::new(secrets_dir2.clone());
        vault2.set("plugin:a:init", "v0").unwrap();
        let moved_vault = dir2.path().join("external_vault.json");
        fs::rename(secrets_dir2.join(VAULT_DATA_FILE), &moved_vault).unwrap();
        symlink(&moved_vault, secrets_dir2.join(VAULT_DATA_FILE)).unwrap();

        assert!(vault2.get("plugin:a:init").is_err());
        assert!(vault2.list_keys_with_prefix("plugin:").is_err());
        assert!(vault2.set("plugin:a:new", "v1").is_err());
        assert!(vault2.delete("plugin:a:init").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn secret_vault_tightens_loose_master_key_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let secrets_dir = dir.path().join("secrets");
        let vault = SecretVault::new(secrets_dir);
        vault.set("plugin:perm:k", "v").unwrap();

        let key_path = vault.master_key_path();
        fs::set_permissions(&key_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
            0o644
        );

        assert_eq!(vault.get("plugin:perm:k").unwrap().as_deref(), Some("v"));
        assert_eq!(
            fs::metadata(&key_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn secret_vault_get_errors_without_recreating_missing_master_key() {
        let dir = tempfile::tempdir().unwrap();
        let secrets_dir = dir.path().join("secrets");
        let vault = SecretVault::new(secrets_dir.clone());

        // 目录与 vault.json 均不存在时，get() 返回 Ok(None) 且不得新建目录或 master.key
        assert_eq!(vault.get("plugin:demo:token").unwrap(), None);
        assert!(!vault.master_key_path().exists());

        // 目录存在但 vault.json 尚未创建时，get() 返回 Ok(None) 且不得新建 master.key
        fs::create_dir_all(&secrets_dir).unwrap();
        assert_eq!(vault.get("plugin:demo:token").unwrap(), None);
        assert!(!vault.master_key_path().exists());

        // 写入密钥后删除 master.key：vault.json 包含非空条目
        vault.set("plugin:demo:token", "top-secret").unwrap();
        assert!(vault.master_key_path().exists());
        fs::remove_file(vault.master_key_path()).unwrap();
        assert!(!vault.master_key_path().exists());

        // 读取已保存密钥必须明确返回错误，且绝不重新生成 master.key
        let err = vault
            .get("plugin:demo:token")
            .expect_err("主密钥缺失时读取已保存密钥必须报错");
        assert!(
            err.contains("主密钥") && (err.contains("缺失") || err.contains("删除")),
            "错误信息应明确提示主密钥缺失或被删除，实际: {err}"
        );
        assert!(
            !vault.master_key_path().exists(),
            "get() 读路径绝不能重新生成缺失的 master.key"
        );

        // vault.json 非空但查询其他键时同样不得重建 master.key，并应报错提示主密钥缺失
        let err_other = vault
            .get("plugin:demo:other")
            .expect_err("vault.json 非空且主密钥缺失时读取必须报错");
        assert!(
            err_other.contains("主密钥")
                && (err_other.contains("缺失") || err_other.contains("删除")),
            "错误信息应明确提示主密钥缺失或被删除，实际: {err_other}"
        );
        assert!(!vault.master_key_path().exists());

        // 清空全部条目后（vault.json 为空映射），get() 返回 Ok(None) 且仍不新建 master.key
        vault.delete("plugin:demo:token").unwrap();
        assert_eq!(vault.get("plugin:demo:token").unwrap(), None);
        assert!(!vault.master_key_path().exists());
    }

    #[cfg(unix)]
    #[test]
    fn secret_vault_rejects_symlink_vault_root_dir() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let external_dir = dir.path().join("external_secrets");
        let external_vault = SecretVault::new(external_dir.clone());
        external_vault
            .set("plugin:ext:token", "external-secret")
            .unwrap();

        // 1. 指向外部真实目录的符号链接作为 vault 根目录：get() 与 list_keys_with_prefix() 均须拒绝
        let symlink_dir = dir.path().join("secrets_link");
        symlink(&external_dir, &symlink_dir).unwrap();
        let linked_vault = SecretVault::new(symlink_dir);

        let get_err = linked_vault
            .get("plugin:ext:token")
            .expect_err("vault 根目录为符号链接时 get() 必须报错拒绝");
        assert!(
            get_err.contains("符号链接"),
            "错误信息应包含符号链接提示，实际: {get_err}"
        );
        let get_missing_err = linked_vault
            .get("plugin:ext:nonexistent")
            .expect_err("vault 根目录为符号链接时查询不存在的键也必须报错拒绝");
        assert!(
            get_missing_err.contains("符号链接"),
            "错误信息应包含符号链接提示，实际: {get_missing_err}"
        );
        let list_err = linked_vault
            .list_keys_with_prefix("plugin:")
            .expect_err("vault 根目录为符号链接时 list_keys_with_prefix() 必须报错拒绝");
        assert!(
            list_err.contains("符号链接"),
            "错误信息应包含符号链接提示，实际: {list_err}"
        );

        // 2. 悬空符号链接同样必须 fail-closed 拒绝
        let dangling_link = dir.path().join("dangling_secrets_link");
        symlink(dir.path().join("missing_target"), &dangling_link).unwrap();
        let dangling_vault = SecretVault::new(dangling_link);
        assert!(dangling_vault.get("plugin:ext:token").is_err());
        assert!(dangling_vault.list_keys_with_prefix("plugin:").is_err());

        // 3. 对照：不存在的普通路径仍正常返回 Ok(None) 与空列表
        let missing_vault = SecretVault::new(dir.path().join("nonexistent_secrets"));
        assert_eq!(missing_vault.get("plugin:ext:token").unwrap(), None);
        assert!(missing_vault
            .list_keys_with_prefix("plugin:")
            .unwrap()
            .is_empty());
    }
}

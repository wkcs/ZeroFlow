//! ZeroFlow 内置加密密钥保险箱（`SecretVault`）。
//!
//! 设计目标：
//! - 让用户在桌面端/CLI 直接粘贴飞书 `App Secret` 等凭据，**无需手动配置环境变量**；
//! - 采用 `AES-256-GCM`（`ring`）加密落盘至 `$ZEROFLOW_HOME/secrets/vault.json`，
//!   主密钥存放于 `$ZEROFLOW_HOME/secrets/master.key`（Unix 权限目录 `0700`、文件 `0600`）；
//! - SQLite、`bot.toml`、前端返回值与日志中**仅存储/传递不透明引用 `vault:<key>`**，绝不明文落库；
//! - 每次写入生成全新随机 12 字节 Nonce，并以 `key` 作为 AAD 防止密文跨键替换；
//! - 向下兼容 `env:<VAR_NAME>` 环境变量引用（无头服务器/CI 高级模式）。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM, NONCE_LEN};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};

/// 保险箱密钥引用前缀（例如 `vault:channel:bot-helper-feishu:app_secret`）。
pub const VAULT_SECRET_PREFIX: &str = "vault:";

const MASTER_KEY_LEN: usize = 32;
const MASTER_KEY_FILE: &str = "master.key";
const VAULT_DATA_FILE: &str = "vault.json";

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

    fn ensure_dir(&self) -> Result<(), String> {
        fs::create_dir_all(&self.dir)
            .map_err(|e| format!("创建密钥保险箱目录 `{}` 失败: {e}", self.dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }

    fn write_private_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, bytes)
            .map_err(|e| format!("写入临时文件 `{}` 失败: {e}", tmp.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, path)
            .map_err(|e| format!("原子替换 `{}` 失败: {e}", path.display()))?;
        Ok(())
    }

    fn load_or_create_master_key(&self) -> Result<[u8; MASTER_KEY_LEN], String> {
        self.ensure_dir()?;
        let path = self.master_key_path();
        if path.is_file() {
            let raw = fs::read(&path)
                .map_err(|e| format!("读取主密钥 `{}` 失败: {e}", path.display()))?;
            if raw.len() != MASTER_KEY_LEN {
                return Err(format!(
                    "主密钥长度异常（期望 {MASTER_KEY_LEN} 字节，实际 {} 字节）",
                    raw.len()
                ));
            }
            let mut key = [0u8; MASTER_KEY_LEN];
            key.copy_from_slice(&raw);
            return Ok(key);
        }
        let rng = SystemRandom::new();
        let mut key = [0u8; MASTER_KEY_LEN];
        rng.fill(&mut key)
            .map_err(|_| "生成加密主密钥随机数失败".to_string())?;
        Self::write_private_atomic(&path, &key)?;
        Ok(key)
    }

    fn load_vault_file(&self) -> Result<VaultFile, String> {
        let path = self.vault_file_path();
        if !path.is_file() {
            return Ok(VaultFile::default());
        }
        let text = fs::read_to_string(&path)
            .map_err(|e| format!("读取密钥保险箱 `{}` 失败: {e}", path.display()))?;
        serde_json::from_str(&text)
            .map_err(|e| format!("解析密钥保险箱 `{}` 失败: {e}", path.display()))
    }

    fn save_vault_file(&self, file: &VaultFile) -> Result<(), String> {
        self.ensure_dir()?;
        let text = serde_json::to_string_pretty(file)
            .map_err(|e| format!("序列化密钥保险箱失败: {e}"))?;
        Self::write_private_atomic(&self.vault_file_path(), text.as_bytes())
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

        let master = self.load_or_create_master_key()?;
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

        let mut vault = self.load_vault_file()?;
        vault.entries.insert(
            clean_key.to_string(),
            EncryptedEntry {
                nonce_hex: hex::encode(nonce_bytes),
                ciphertext_hex: hex::encode(&in_out),
                updated_at: Utc::now().to_rfc3339(),
            },
        );
        self.save_vault_file(&vault)?;
        Ok(format!("{VAULT_SECRET_PREFIX}{clean_key}"))
    }

    /// 按键名解密读取一条密钥；不存在返回 `Ok(None)`。
    pub fn get(&self, key: &str) -> Result<Option<String>, String> {
        let clean_key = key.trim();
        if clean_key.is_empty() {
            return Ok(None);
        }
        let vault = self.load_vault_file()?;
        let Some(entry) = vault.entries.get(clean_key) else {
            return Ok(None);
        };
        let master = self.load_or_create_master_key()?;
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
        if clean_key.is_empty() || !self.vault_file_path().is_file() {
            return Ok(());
        }
        let mut vault = self.load_vault_file()?;
        if vault.entries.remove(clean_key).is_some() {
            self.save_vault_file(&vault)?;
        }
        Ok(())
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
        let mut file = vault.load_vault_file().unwrap();
        let copied = file.entries.get("key-a").unwrap().clone();
        file.entries.insert("key-b".into(), copied);
        vault.save_vault_file(&file).unwrap();
        assert!(vault.get("key-b").is_err());

        // 篡改密文末字节必须解密失败
        let entry = file.entries.get_mut("key-a").unwrap();
        let mut bytes = hex::decode(&entry.ciphertext_hex).unwrap();
        *bytes.last_mut().unwrap() ^= 0xff;
        entry.ciphertext_hex = hex::encode(bytes);
        vault.save_vault_file(&file).unwrap();
        assert!(vault.get("key-a").is_err());
    }
}

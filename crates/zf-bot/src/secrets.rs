//! ZeroFlow 内置加密密钥保险箱 re-export（实际实现已提升至 `zf-vault` 供全局复用）。

pub use zf_vault::secrets::{SecretVault, VAULT_SECRET_PREFIX};

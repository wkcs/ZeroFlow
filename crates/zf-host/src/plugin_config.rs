//! 插件隔离配置存储：`x-secret` 字段加密落盘 `SecretVault`、掩码回显与卸载级联清理。
//!
//! 安全红线：
//! - 命名空间采用长度前缀 BLAKE3 hex 编码，彻底杜绝 `("a", "b:c")` 与 `("a:b", "c")` 拼接碰撞；
//! - `x-secret: true` 字段明文仅写入 `SecretVault`（AES-256-GCM），SQLite 与返回给插件的 JSON
//!   仅保存不透明引用 `vault:plugin:<ns>:<field>`；
//! - 面向 UI/调用方回显时，已设置的密钥字段统一返回 `SECRET_MASK`。

use std::collections::BTreeSet;
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zf_store::Store;
use zf_vault::{SecretVault, VAULT_SECRET_PREFIX};

/// 前端回显与“保持原密钥不变”哨兵掩码。
pub const SECRET_MASK: &str = "********";

/// 插件敏感配置字段名的最大字节长度。
pub const MAX_SECRET_FIELD_NAME_LEN: usize = 128;

/// 构造无碰撞的插件命名空间（长度前缀 BLAKE3 hex）。
///
/// 编码格式：`(origin.len() as u64).to_le_bytes() || origin.as_bytes() || (name.len() as u64).to_le_bytes() || name.as_bytes()`。
pub fn plugin_namespace(origin: &str, name: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&(origin.len() as u64).to_le_bytes());
    hasher.update(origin.as_bytes());
    hasher.update(&(name.len() as u64).to_le_bytes());
    hasher.update(name.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// 生成插件密钥在 `SecretVault` 中的键名前缀：`plugin:<ns>:`。
pub(crate) fn secret_vault_prefix(namespace: &str) -> String {
    format!("plugin:{namespace}:")
}

/// 生成插件指定字段在 `SecretVault` 中的键名：`plugin:<ns>:<field>`。
pub(crate) fn secret_vault_key(namespace: &str, field: &str) -> String {
    format!("plugin:{namespace}:{field}")
}

/// 从已核验的 JSON Schema 顶层 `properties` 中提取 `x-secret: true` 字段名。
pub fn extract_secret_fields(schema: &Value) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return out;
    };
    for (field, def) in props {
        if def.get("x-secret").and_then(Value::as_bool) == Some(true) {
            out.insert(field.clone());
        }
    }
    out
}

/// 当前密钥库以顶层字段名寻址，无法安全表示子路径和数组索引。对不支持的声明整份拒收。
pub(crate) fn checked_secret_fields(schema: &Value) -> Result<BTreeSet<String>> {
    use crate::extension_hub::MAX_SETTINGS_SCHEMA_BYTES;

    // 直接调用配置存储时也要校验，防止跳过扩展索引的原始文本检查。
    if !schema.is_object() {
        bail!("配置 Schema 必须是 JSON 对象");
    }
    if serde_json::to_vec(schema)?.len() > MAX_SETTINGS_SCHEMA_BYTES {
        bail!("配置 Schema 超过最大 {MAX_SETTINGS_SCHEMA_BYTES} 字节");
    }

    enum Position {
        Root,
        Field,
        Nested,
    }
    fn check(value: &Value, position: Position) -> Result<()> {
        match value {
            Value::Object(map) => {
                for (key, child) in map {
                    match key.as_str() {
                        "properties" if matches!(position, Position::Root) => {
                            let fields = child
                                .as_object()
                                .context("配置 Schema 的 properties 必须是对象")?;
                            for def in fields.values() {
                                check(def, Position::Field)?;
                            }
                        }
                        "x-secret" => match child.as_bool() {
                            Some(false) => (),
                            Some(true) if matches!(position, Position::Field) => (),
                            Some(true) => bail!("仅支持顶层 properties 字段声明 x-secret: true"),
                            None => bail!("x-secret 必须是布尔值"),
                        },
                        _ => check(child, Position::Nested)?,
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    check(item, Position::Nested)?;
                }
            }
            _ => (),
        }
        Ok(())
    }
    check(schema, Position::Root)?;
    let fields = extract_secret_fields(schema);
    for field in &fields {
        validate_secret_field_name(field)?;
    }
    Ok(fields)
}

/// 校验插件密钥字段名：禁止空串、空白首尾、`:`（防命名空间前缀逃逸）及控制字符。
fn validate_secret_field_name(field: &str) -> Result<()> {
    if field.len() > MAX_SECRET_FIELD_NAME_LEN {
        bail!("敏感配置字段名长度超过上限（最大 {MAX_SECRET_FIELD_NAME_LEN} 字节）");
    }
    if field.is_empty()
        || field.trim() != field
        || field.contains(':')
        || field.chars().any(char::is_control)
    {
        bail!("敏感配置字段名 `{field}` 非法（不能为空、包含冒号或控制字符）");
    }
    Ok(())
}

/// 面向 UI/外部查询的脱敏插件配置。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MaskedPluginConfig {
    pub values: Map<String, Value>,
    pub secret_fields_set: Vec<String>,
}

/// 保存插件配置后的返回值（区分脱敏回显与下发给插件的配置 JSON）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SavedPluginConfig {
    pub masked: MaskedPluginConfig,
    pub config_for_plugin_json: String,
}

/// 结合 SQLite `plugin_configs`/`plugin_kv` 与 `SecretVault` 的插件配置存储封装。
#[derive(Clone)]
pub struct PluginConfigStore {
    store: Arc<Store>,
    secrets: SecretVault,
}

impl PluginConfigStore {
    pub fn new(store: Arc<Store>, secrets: SecretVault) -> Self {
        Self { store, secrets }
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub fn secrets(&self) -> &SecretVault {
        &self.secrets
    }

    pub(crate) fn load_config_map(&self, origin: &str, name: &str) -> Result<Map<String, Value>> {
        let Some(raw) = self
            .store
            .plugin_config_get(origin, name)
            .with_context(|| format!("读取插件 `{name}` 配置失败"))?
        else {
            return Ok(Map::new());
        };
        let parsed: Value = serde_json::from_str(&raw)
            .with_context(|| format!("解析插件 `{name}` 配置 JSON 失败"))?;
        match parsed {
            Value::Object(map) => Ok(map),
            _ => bail!("插件 `{name}` 持久化配置不是 JSON 对象"),
        }
    }

    fn secret_exists(&self, vault_key: &str) -> Result<bool> {
        self.secrets
            .get(vault_key)
            .map(|opt| opt.is_some())
            .map_err(|e| anyhow::anyhow!("检查插件密钥状态失败: {e}"))
    }

    /// 保存插件配置时，非敏感字段按传入的 `input_values` 全量替换落盘。
    /// 敏感字段仅更新显式传入的新明文，未传、空串、掩码、`null` 或原占位引用均保持原值。
    /// `x-secret` 字段加密写入 `SecretVault`，SQLite 仅存 `vault:` 占位引用。
    pub fn save_config(
        &self,
        origin: &str,
        name: &str,
        schema_opt: Option<&Value>,
        input_values: &Map<String, Value>,
    ) -> Result<SavedPluginConfig> {
        if origin.trim().is_empty() || name.trim().is_empty() {
            bail!("插件 origin 与 name 不能为空");
        }
        let ns = plugin_namespace(origin, name);
        let vault_prefix = secret_vault_prefix(&ns);
        let vault_ref_prefix = format!("{VAULT_SECRET_PREFIX}{vault_prefix}");

        let existing_map = self.load_config_map(origin, name)?;
        let mut secret_fields = schema_opt
            .map(checked_secret_fields)
            .transpose()?
            .unwrap_or_default();

        // 若调用方暂未传入 schema，仍自动识别既有配置中已加密的 vault:plugin:<ns>: 字段，避免误将密文引用降级为明文
        for (k, v) in &existing_map {
            if let Some(s) = v.as_str() {
                if s.starts_with(&vault_ref_prefix) {
                    secret_fields.insert(k.clone());
                }
            }
        }

        let mut db_map = Map::new();
        let mut masked_map = Map::new();
        let mut plugin_map = Map::new();
        let mut secret_fields_set = Vec::new();

        for field in &secret_fields {
            validate_secret_field_name(field)?;
            let vault_key = secret_vault_key(&ns, field);
            let vault_ref = format!("{VAULT_SECRET_PREFIX}{vault_key}");

            let keep_existing = match input_values.get(field) {
                None | Some(Value::Null) => true,
                Some(Value::String(s)) if s.is_empty() || s == SECRET_MASK || s == &vault_ref => {
                    true
                }
                Some(Value::String(s)) => {
                    // 注意：严禁在任何错误信息中携带密钥明文 s
                    self.secrets
                        .set(&vault_key, s)
                        .map_err(|_| anyhow::anyhow!("加密写入插件敏感字段 `{field}` 失败"))?;
                    db_map.insert(field.clone(), Value::String(vault_ref.clone()));
                    plugin_map.insert(field.clone(), Value::String(vault_ref.clone()));
                    masked_map.insert(field.clone(), Value::String(SECRET_MASK.to_string()));
                    secret_fields_set.push(field.clone());
                    false
                }
                Some(_) => {
                    bail!("插件敏感字段 `{field}` 必须为字符串、null 或掩码");
                }
            };

            if keep_existing && self.secret_exists(&vault_key)? {
                db_map.insert(field.clone(), Value::String(vault_ref.clone()));
                plugin_map.insert(field.clone(), Value::String(vault_ref));
                masked_map.insert(field.clone(), Value::String(SECRET_MASK.to_string()));
                secret_fields_set.push(field.clone());
            }
        }

        for (k, v) in input_values {
            if secret_fields.contains(k) {
                continue;
            }
            db_map.insert(k.clone(), v.clone());
            masked_map.insert(k.clone(), v.clone());
            plugin_map.insert(k.clone(), v.clone());
        }

        let db_json = serde_json::to_string(&db_map)?;
        let plugin_json = serde_json::to_string(&plugin_map)?;
        self.store
            .plugin_config_set(origin, name, &db_json)
            .with_context(|| format!("持久化插件 `{name}` 配置失败"))?;

        Ok(SavedPluginConfig {
            masked: MaskedPluginConfig {
                values: masked_map,
                secret_fields_set,
            },
            config_for_plugin_json: plugin_json,
        })
    }

    /// 读取插件脱敏配置：所有已配置的 `x-secret` 字段仅返回 `SECRET_MASK` 并记入 `secret_fields_set`。
    pub fn get_masked_config(
        &self,
        origin: &str,
        name: &str,
        schema_opt: Option<&Value>,
    ) -> Result<MaskedPluginConfig> {
        if origin.trim().is_empty() || name.trim().is_empty() {
            bail!("插件 origin 与 name 不能为空");
        }
        let ns = plugin_namespace(origin, name);
        let vault_ref_prefix = format!("{VAULT_SECRET_PREFIX}{}", secret_vault_prefix(&ns));
        let db_map = self.load_config_map(origin, name)?;
        let secret_fields = schema_opt
            .map(checked_secret_fields)
            .transpose()?
            .unwrap_or_default();

        let mut values = Map::new();
        let mut secret_fields_set = Vec::new();

        // 对 schema 声明的 x-secret 字段严格以 SecretVault 存在性为准，绝不透出 DB 中任何残存原始值
        for field in &secret_fields {
            validate_secret_field_name(field)?;
            let vault_key = secret_vault_key(&ns, field);
            if self.secret_exists(&vault_key)? {
                values.insert(field.clone(), Value::String(SECRET_MASK.to_string()));
                secret_fields_set.push(field.clone());
            }
        }

        for (k, v) in db_map {
            if secret_fields.contains(&k) {
                continue;
            }
            if let Some(s) = v.as_str() {
                if let Some(vault_key) = s.strip_prefix(VAULT_SECRET_PREFIX) {
                    if s.starts_with(&vault_ref_prefix) {
                        if self.secret_exists(vault_key)? {
                            values.insert(k.clone(), Value::String(SECRET_MASK.to_string()));
                            secret_fields_set.push(k);
                        }
                        continue;
                    }
                }
            }
            values.insert(k, v);
        }

        secret_fields_set.sort();
        secret_fields_set.dedup();
        Ok(MaskedPluginConfig {
            values,
            secret_fields_set,
        })
    }

    /// 彻底清理指定插件的 KV 数据、配置记录与 `SecretVault` 中全部 `plugin:<ns>:` 前缀密钥。
    pub fn delete_plugin_data(&self, origin: &str, name: &str) -> Result<()> {
        if origin.trim().is_empty() || name.trim().is_empty() {
            bail!("插件 origin 与 name 不能为空");
        }
        let ns = plugin_namespace(origin, name);
        self.store
            .plugin_kv_delete_namespace(&ns)
            .with_context(|| format!("清理插件 `{name}` KV 命名空间失败"))?;
        self.store
            .plugin_config_delete(origin, name)
            .with_context(|| format!("删除插件 `{name}` 配置记录失败"))?;

        let prefix = secret_vault_prefix(&ns);
        self.secrets
            .delete_with_prefix(&prefix)
            .map_err(|e| anyhow::anyhow!("删除插件 `{name}` 密钥失败：{e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn test_schema() -> Value {
        json!({
            "type": "object",
            "properties": {
                "endpoint": { "type": "string" },
                "api_key": { "type": "string", "x-secret": true },
                "webhook_token": { "type": "string", "x-secret": true },
                "retries": { "type": "integer", "x-secret": false }
            }
        })
    }

    fn setup() -> (tempfile::TempDir, PluginConfigStore) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let secrets = SecretVault::new(tmp.path().join("secrets"));
        (tmp, PluginConfigStore::new(store, secrets))
    }

    #[test]
    fn plugin_namespace_prevents_delimiter_collision() {
        let ns1 = plugin_namespace("a", "b:c");
        let ns2 = plugin_namespace("a:b", "c");
        assert_ne!(ns1, ns2, "长度前缀编码必须避免 origin/name 拼接碰撞");
        assert_eq!(ns1.len(), 64, "BLAKE3 hex 长度应为 64 字符");
        assert_eq!(ns1, plugin_namespace("a", "b:c"));
    }

    #[test]
    fn secret_field_name_is_limited_to_128_bytes() {
        assert!(validate_secret_field_name(&"a".repeat(128)).is_ok());
        assert!(validate_secret_field_name(&"a".repeat(129)).is_err());
        assert!(validate_secret_field_name(&"字".repeat(43)).is_err());
    }

    #[test]
    fn extract_secret_fields_reads_only_true_flags() {
        let fields = extract_secret_fields(&test_schema());
        assert_eq!(
            fields,
            BTreeSet::from(["api_key".to_string(), "webhook_token".to_string()])
        );
        assert!(extract_secret_fields(&json!({})).is_empty());
    }

    #[test]
    fn ordinary_nested_settings_and_missing_schema_remain_writable() {
        let (_tmp, cfg) = setup();
        let schema = json!({"properties":{"profiles":{"type":"array","items":{
            "properties":{"name":{"type":"string","x-secret":false}}
        }}}});
        let input = json!({"profiles":[{"name":"demo"}]});
        for declaration in [Some(&schema), None] {
            let saved = cfg
                .save_config("local", "demo", declaration, input.as_object().unwrap())
                .unwrap();
            assert_eq!(saved.masked.values["profiles"], input["profiles"]);
        }
    }

    #[test]
    fn unsafe_settings_schema_blocks_reads_and_writes_before_mutation() {
        let (_tmp, cfg) = setup();
        let input = json!({"api_key":"new", "auth":{"token":"private"}, "keys":["private"]});
        let fields = input.as_object().unwrap();
        for schema in [
            json!({"properties":{"api_key":{"x-secret":true},"auth":{"properties":{"token":{"x-secret":true}}}}}),
            json!({"properties":{"keys":{"items":{"x-secret":true}}}}),
            json!({"allOf":[{"properties":{"api_key":{"x-secret":true}}}]}),
            json!({"$defs":{"key":{"x-secret":true}},"properties":{"api_key":{"$ref":"#/$defs/key"}}}),
            json!({"properties":{"api_key":{"x-secret":"true"}}}),
            json!({"x-secret":true}),
            json!({"description":"x".repeat(crate::extension_hub::MAX_SETTINGS_SCHEMA_BYTES)}),
        ] {
            assert!(cfg
                .save_config("local", "demo", Some(&schema), fields)
                .is_err());
            assert!(cfg
                .get_masked_config("local", "demo", Some(&schema))
                .is_err());
            assert!(cfg
                .store()
                .plugin_config_get("local", "demo")
                .unwrap()
                .is_none());
            assert!(cfg
                .secrets()
                .list_keys_with_prefix("plugin:")
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn save_config_encrypts_secrets_masks_output_and_keeps_existing_on_mask() {
        let (_tmp, cfg) = setup();
        let schema = test_schema();
        let origin = "npm:@acme/demo";
        let name = "@acme/demo";
        let ns = plugin_namespace(origin, name);
        let raw_secret = "sk-super-secret-value-98765";

        let mut input = Map::new();
        input.insert("endpoint".into(), json!("https://api.example.com"));
        input.insert("api_key".into(), json!(raw_secret));
        input.insert("retries".into(), json!(3));

        let saved = cfg
            .save_config(origin, name, Some(&schema), &input)
            .unwrap();

        // 回显与下发给插件的 JSON 绝不含明文
        assert_eq!(saved.masked.values["endpoint"], json!("https://api.example.com"));
        assert_eq!(saved.masked.values["retries"], json!(3));
        assert_eq!(saved.masked.values["api_key"], json!(SECRET_MASK));
        assert_eq!(saved.masked.secret_fields_set, vec!["api_key".to_string()]);
        assert!(!saved.config_for_plugin_json.contains(raw_secret));
        let expected_ref = format!("vault:plugin:{ns}:api_key");
        let plugin_val: Value = serde_json::from_str(&saved.config_for_plugin_json).unwrap();
        assert_eq!(plugin_val["api_key"], json!(expected_ref));

        // 直接检查 SQLite 原始记录，断言不含明文且仅含 vault 引用
        let db_raw = cfg
            .store()
            .plugin_config_get(origin, name)
            .unwrap()
            .expect("SQLite 应已持久化配置");
        assert!(!db_raw.contains(raw_secret), "SQLite 严禁存储 secret 明文");
        assert!(db_raw.contains(&expected_ref));

        // SecretVault 中可解密回原始明文
        assert_eq!(
            cfg.secrets().get(&format!("plugin:{ns}:api_key")).unwrap().as_deref(),
            Some(raw_secret)
        );

        // get_masked_config 仅返回 SECRET_MASK（即使不传 schema 也不泄出 vault 引用）
        let masked = cfg.get_masked_config(origin, name, Some(&schema)).unwrap();
        assert_eq!(masked.values["api_key"], json!(SECRET_MASK));
        assert_eq!(masked.secret_fields_set, vec!["api_key".to_string()]);
        let masked_no_schema = cfg.get_masked_config(origin, name, None).unwrap();
        assert_eq!(masked_no_schema.values["api_key"], json!(SECRET_MASK));
        assert_eq!(
            masked_no_schema.secret_fields_set,
            vec!["api_key".to_string()]
        );

        // 传入 SECRET_MASK / 空串 / null / vault 占位引用 / 缺省 均保留原密钥不变
        for keep_val in [
            Some(json!(SECRET_MASK)),
            Some(json!("")),
            Some(json!(null)),
            Some(json!(expected_ref)),
            None,
        ] {
            let mut next = Map::new();
            next.insert("endpoint".into(), json!("https://api2.example.com"));
            if let Some(v) = keep_val {
                next.insert("api_key".into(), v);
            }
            let updated = cfg.save_config(origin, name, Some(&schema), &next).unwrap();
            assert_eq!(updated.masked.values["endpoint"], json!("https://api2.example.com"));
            assert_eq!(updated.masked.values["api_key"], json!(SECRET_MASK));
            assert_eq!(
                cfg.secrets().get(&format!("plugin:{ns}:api_key")).unwrap().as_deref(),
                Some(raw_secret)
            );
        }

        // 未传 schema 保存时，也不得把既有已加密字段覆盖为明文或掩码
        let mut no_schema_update = Map::new();
        no_schema_update.insert("endpoint".into(), json!("https://api3.example.com"));
        no_schema_update.insert("api_key".into(), json!(SECRET_MASK));
        let updated_ns = cfg
            .save_config(origin, name, None, &no_schema_update)
            .unwrap();
        assert_eq!(updated_ns.masked.values["api_key"], json!(SECRET_MASK));
        assert_eq!(
            cfg.secrets().get(&format!("plugin:{ns}:api_key")).unwrap().as_deref(),
            Some(raw_secret)
        );

        // 传入新密钥会覆盖密文
        let mut rotate = Map::new();
        rotate.insert("api_key".into(), json!("sk-rotated-value-00001"));
        cfg.save_config(origin, name, Some(&schema), &rotate).unwrap();
        assert_eq!(
            cfg.secrets().get(&format!("plugin:{ns}:api_key")).unwrap().as_deref(),
            Some("sk-rotated-value-00001")
        );
    }

    #[test]
    fn delete_plugin_data_removes_kv_config_and_all_namespace_secrets() {
        let (_tmp, cfg) = setup();
        let schema = test_schema();
        let origin_a = "npm:@acme/a";
        let name_a = "@acme/a";
        let ns_a = plugin_namespace(origin_a, name_a);
        let origin_b = "npm:@acme/b";
        let name_b = "@acme/b";
        let ns_b = plugin_namespace(origin_b, name_b);

        cfg.store().plugin_kv_set(&ns_a, "state", r#"{"ok":true}"#).unwrap();
        cfg.store().plugin_kv_set(&ns_b, "state", r#"{"ok":true}"#).unwrap();
        cfg.secrets().set(&format!("plugin:{ns_a}:extra"), "extra-a").unwrap();
        cfg.secrets().set(&format!("plugin:{ns_b}:extra"), "extra-b").unwrap();

        let mut input = Map::new();
        input.insert("api_key".into(), json!("secret-a"));
        cfg.save_config(origin_a, name_a, Some(&schema), &input).unwrap();
        input.insert("api_key".into(), json!("secret-b"));
        cfg.save_config(origin_b, name_b, Some(&schema), &input).unwrap();

        cfg.delete_plugin_data(origin_a, name_a).unwrap();

        // A 的 KV、config、secrets 全部清空
        assert_eq!(cfg.store().plugin_kv_get(&ns_a, "state").unwrap(), None);
        assert_eq!(cfg.store().plugin_config_get(origin_a, name_a).unwrap(), None);
        assert!(cfg
            .secrets()
            .list_keys_with_prefix(&format!("plugin:{ns_a}:"))
            .unwrap()
            .is_empty());

        // B 的数据完全不受影响
        assert_eq!(
            cfg.store().plugin_kv_get(&ns_b, "state").unwrap().as_deref(),
            Some(r#"{"ok":true}"#)
        );
        assert!(cfg.store().plugin_config_get(origin_b, name_b).unwrap().is_some());
        assert_eq!(
            cfg.secrets().get(&format!("plugin:{ns_b}:api_key")).unwrap().as_deref(),
            Some("secret-b")
        );
        assert_eq!(
            cfg.secrets().get(&format!("plugin:{ns_b}:extra")).unwrap().as_deref(),
            Some("extra-b")
        );
    }

    #[test]
    fn save_config_rejects_non_string_secret_and_never_leaks_plaintext_in_error() {
        let (_tmp, cfg) = setup();
        let schema = test_schema();
        let mut input = Map::new();
        input.insert("api_key".into(), json!(12345));
        let err = cfg
            .save_config("npm:@acme/x", "@acme/x", Some(&schema), &input)
            .unwrap_err();
        assert!(!err.to_string().contains("12345"));
    }

    #[test]
    fn get_masked_config_never_exposes_stale_plaintext_in_db() {
        let (_tmp, cfg) = setup();
        let schema = test_schema();
        cfg.store()
            .plugin_config_set(
                "npm:@acme/legacy",
                "@acme/legacy",
                r#"{"api_key":"leaked-plaintext","endpoint":"https://ok.test"}"#,
            )
            .unwrap();
        let masked = cfg
            .get_masked_config("npm:@acme/legacy", "@acme/legacy", Some(&schema))
            .unwrap();
        assert!(!masked.values.contains_key("api_key"));
        assert!(masked.secret_fields_set.is_empty());
        assert_eq!(masked.values["endpoint"], json!("https://ok.test"));
    }
}

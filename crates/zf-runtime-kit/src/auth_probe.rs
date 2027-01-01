//! 共享环境变量覆写读取与基于白名单键的只读凭据 JSON 探测原语。
//!
//! 严格避免将 `type`、`provider`、`status`、`token_type`、`old`/`history` 等元数据误判为有效凭据，
//! 且绝不回传任何密钥明文值。

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde_json::Value;
use zf_contracts::zeroflow_runtime::types::EnvPair;

/// JSON 凭据文件的三态判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonCredentialPresence {
    /// 命中白名单凭据键且至少存在一个非空值。
    HasCredential,
    /// 根对象/数组为空，或出现的白名单凭据键全部为空/null。
    ExplicitlyEmpty,
    /// 仅包含无法确认的未知元数据字段（调用方应保守映射为 `AuthState::Unknown`）。
    UnknownStructure,
}

/// 规范化 JSON 键名（转 ASCII 小写并剥离 `_` 与 `-`）。
fn normalize_cred_key(raw: &str) -> String {
    raw.chars()
        .filter(|c| *c != '_' && *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 仅允许作为真实凭据判定的规范化键名白名单。
const ALLOWLISTED_CREDENTIAL_KEYS: &[&str] = &[
    "key",
    "apikey",
    "access",
    "accesstoken",
    "refresh",
    "refreshtoken",
    "token",
    "idtoken",
    "sessiontoken",
    "secret",
    "secretkey",
    "authtoken",
    "bearer",
    "cookie",
    "active",
    "activeaccount",
    "credential",
    "credentials",
];

/// 禁止递归下降的历史/归档键名，防止失效历史账号被误判为当前已认证。
const SKIP_RECURSION_KEYS: &[&str] = &["old", "history", "archived"];

/// 大小写无关读取环境变量（优先尊重显式传入的空串覆写，未传时才回退宿主进程环境）。
pub fn lookup_env_override(env: &[EnvPair], key: &str) -> Option<String> {
    match env.iter().rev().find(|kv| kv.key.eq_ignore_ascii_case(key)) {
        Some(kv) => Some(kv.value.trim().to_string()),
        None => std::env::var(key).ok().map(|v| v.trim().to_string()),
    }
}

/// 大小写无关解析主目录：显式传空 `HOME` 时仅允许同样显式传入的非空 `USERPROFILE` 覆盖，防止泄漏宿主目录。
pub fn resolve_env_home(env: &[EnvPair]) -> Option<PathBuf> {
    if let Some(h) = lookup_env_override(env, "HOME") {
        if !h.is_empty() {
            return Some(PathBuf::from(h));
        }
        return env
            .iter()
            .rev()
            .find(|kv| kv.key.eq_ignore_ascii_case("USERPROFILE"))
            .map(|kv| kv.value.trim())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
    }
    lookup_env_override(env, "USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// 检查白名单 `credential` / `credentials` 容器值内部是否含有真实凭据。
fn inspect_credential_container(val: &Value) -> JsonCredentialPresence {
    match val {
        Value::Null => JsonCredentialPresence::ExplicitlyEmpty,
        Value::String(s) => {
            if !s.trim().is_empty() {
                JsonCredentialPresence::HasCredential
            } else {
                JsonCredentialPresence::ExplicitlyEmpty
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                JsonCredentialPresence::ExplicitlyEmpty
            } else {
                inspect_json_credentials(val)
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                return JsonCredentialPresence::ExplicitlyEmpty;
            }
            let mut saw_empty = false;
            for item in arr {
                let res = match item {
                    Value::String(s) => {
                        if !s.trim().is_empty() {
                            JsonCredentialPresence::HasCredential
                        } else {
                            JsonCredentialPresence::ExplicitlyEmpty
                        }
                    }
                    Value::Null => JsonCredentialPresence::ExplicitlyEmpty,
                    _ => inspect_json_credentials(item),
                };
                match res {
                    JsonCredentialPresence::HasCredential => {
                        return JsonCredentialPresence::HasCredential;
                    }
                    JsonCredentialPresence::ExplicitlyEmpty => saw_empty = true,
                    JsonCredentialPresence::UnknownStructure => {}
                }
            }
            if saw_empty {
                JsonCredentialPresence::ExplicitlyEmpty
            } else {
                JsonCredentialPresence::UnknownStructure
            }
        }
        _ => JsonCredentialPresence::UnknownStructure,
    }
}

/// 基于严格键名白名单只读判定 JSON 值是否包含有效凭据（绝不把元数据字段误判为已认证）。
pub fn inspect_json_credentials(val: &Value) -> JsonCredentialPresence {
    match val {
        Value::Null => JsonCredentialPresence::ExplicitlyEmpty,
        Value::Object(map) => {
            if map.is_empty() {
                return JsonCredentialPresence::ExplicitlyEmpty;
            }
            let mut saw_empty_cred = false;
            for (k, v) in map {
                let norm = normalize_cred_key(k);
                if SKIP_RECURSION_KEYS.contains(&norm.as_str()) {
                    continue;
                }
                if ALLOWLISTED_CREDENTIAL_KEYS.contains(&norm.as_str()) {
                    let res = if matches!(norm.as_str(), "credential" | "credentials") {
                        inspect_credential_container(v)
                    } else {
                        match v {
                            Value::Null => JsonCredentialPresence::ExplicitlyEmpty,
                            Value::String(s) => {
                                if !s.trim().is_empty() {
                                    JsonCredentialPresence::HasCredential
                                } else {
                                    JsonCredentialPresence::ExplicitlyEmpty
                                }
                            }
                            Value::Object(_) | Value::Array(_) => inspect_json_credentials(v),
                            _ => JsonCredentialPresence::UnknownStructure,
                        }
                    };
                    match res {
                        JsonCredentialPresence::HasCredential => {
                            return JsonCredentialPresence::HasCredential;
                        }
                        JsonCredentialPresence::ExplicitlyEmpty => saw_empty_cred = true,
                        JsonCredentialPresence::UnknownStructure => {}
                    }
                } else if matches!(v, Value::Object(_) | Value::Array(_)) {
                    // 非白名单容器键（如 OpenCode 的供应商名 `"anthropic"`）允许下钻检查白名单键。
                    match inspect_json_credentials(v) {
                        JsonCredentialPresence::HasCredential => {
                            return JsonCredentialPresence::HasCredential;
                        }
                        JsonCredentialPresence::ExplicitlyEmpty => saw_empty_cred = true,
                        JsonCredentialPresence::UnknownStructure => {}
                    }
                }
            }
            if saw_empty_cred {
                JsonCredentialPresence::ExplicitlyEmpty
            } else {
                JsonCredentialPresence::UnknownStructure
            }
        }
        Value::Array(arr) => {
            if arr.is_empty() {
                return JsonCredentialPresence::ExplicitlyEmpty;
            }
            let mut saw_empty_cred = false;
            for item in arr {
                match inspect_json_credentials(item) {
                    JsonCredentialPresence::HasCredential => {
                        return JsonCredentialPresence::HasCredential;
                    }
                    JsonCredentialPresence::ExplicitlyEmpty => saw_empty_cred = true,
                    JsonCredentialPresence::UnknownStructure => {}
                }
            }
            if saw_empty_cred {
                JsonCredentialPresence::ExplicitlyEmpty
            } else {
                JsonCredentialPresence::UnknownStructure
            }
        }
        _ => JsonCredentialPresence::UnknownStructure,
    }
}

/// 面向供应商映射型 `auth.json`（如 OpenCode）：返回三态判定及真实持有凭据的供应商标签列表。
pub fn inspect_provider_auth_json(val: &Value) -> (JsonCredentialPresence, Vec<String>) {
    let Some(obj) = val.as_object() else {
        return (JsonCredentialPresence::UnknownStructure, Vec::new());
    };
    if obj.is_empty() {
        return (JsonCredentialPresence::ExplicitlyEmpty, Vec::new());
    }
    let mut providers = BTreeSet::new();
    let mut saw_empty_cred = false;
    for (provider, entry) in obj {
        let norm = normalize_cred_key(provider);
        if SKIP_RECURSION_KEYS.contains(&norm.as_str()) {
            continue;
        }
        let res = if ALLOWLISTED_CREDENTIAL_KEYS.contains(&norm.as_str()) {
            inspect_json_credentials(&serde_json::json!({ provider: entry }))
        } else {
            inspect_json_credentials(entry)
        };
        match res {
            JsonCredentialPresence::HasCredential => {
                let trimmed = provider.trim();
                if !trimmed.is_empty() {
                    providers.insert(trimmed.to_string());
                }
            }
            JsonCredentialPresence::ExplicitlyEmpty => saw_empty_cred = true,
            JsonCredentialPresence::UnknownStructure => {}
        }
    }
    if !providers.is_empty() {
        (
            JsonCredentialPresence::HasCredential,
            providers.into_iter().collect(),
        )
    } else if saw_empty_cred {
        (JsonCredentialPresence::ExplicitlyEmpty, Vec::new())
    } else {
        (JsonCredentialPresence::UnknownStructure, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn credential_inspector_rejects_metadata_and_empty_allowlisted_fields() {
        assert_eq!(
            inspect_json_credentials(&json!({})),
            JsonCredentialPresence::ExplicitlyEmpty
        );
        assert_eq!(
            inspect_json_credentials(&json!({"anthropic": {"type": "api", "key": ""}})),
            JsonCredentialPresence::ExplicitlyEmpty
        );
        assert_eq!(
            inspect_json_credentials(&json!({"token_type": "Bearer", "access_token": ""})),
            JsonCredentialPresence::ExplicitlyEmpty
        );
        assert_eq!(
            inspect_json_credentials(&json!({"active": "", "old": ["u@example.com"]})),
            JsonCredentialPresence::ExplicitlyEmpty
        );
        assert_eq!(
            inspect_json_credentials(&json!({"status": "logged_out"})),
            JsonCredentialPresence::UnknownStructure
        );
        assert_eq!(
            inspect_json_credentials(&json!({"old": [{"token": "stale-tok"}]})),
            JsonCredentialPresence::UnknownStructure
        );
        assert_eq!(
            inspect_json_credentials(&json!({"credentials": {"note": "none"}})),
            JsonCredentialPresence::UnknownStructure
        );
        assert_eq!(
            inspect_json_credentials(&json!({"anthropic": {"type": "api", "key": "sk-live"}})),
            JsonCredentialPresence::HasCredential
        );
        assert_eq!(
            inspect_json_credentials(&json!({"credentials": ["tok-1"]})),
            JsonCredentialPresence::HasCredential
        );
    }

    #[test]
    fn provider_auth_json_collects_only_valid_providers() {
        let val = json!({
            "anthropic": {"type": "api", "key": ""},
            "openai": {"type": "oauth", "access_token": "oa-live"},
            "status": "ok"
        });
        assert_eq!(
            inspect_provider_auth_json(&val),
            (JsonCredentialPresence::HasCredential, vec!["openai".into()])
        );

        let empty_val = json!({"anthropic": {"type": "api", "key": ""}});
        assert_eq!(
            inspect_provider_auth_json(&empty_val),
            (JsonCredentialPresence::ExplicitlyEmpty, vec![])
        );

        let unknown_val = json!({"status": "logged_out"});
        assert_eq!(
            inspect_provider_auth_json(&unknown_val),
            (JsonCredentialPresence::UnknownStructure, vec![])
        );
    }

    #[test]
    fn lookup_env_override_respects_case_insensitive_empty_override() {
        let env = vec![
            EnvPair {
                key: "XAI_API_KEY".into(),
                value: "first".into(),
            },
            EnvPair {
                key: "xai_api_key".into(),
                value: String::new(),
            },
        ];
        assert_eq!(lookup_env_override(&env, "XAI_API_KEY"), Some(String::new()));
        let home_env = vec![EnvPair {
            key: "HOME".into(),
            value: String::new(),
        }];
        assert_eq!(resolve_env_home(&home_env), None);
    }
}

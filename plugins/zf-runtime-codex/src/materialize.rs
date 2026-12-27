//! OpenAI Codex 运行时私有配置、Hook Trust Hash 与 TOML 合并序列化器。

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use ring::digest::{digest, SHA256};
use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{HookEventKind, HookSpec, McpServerSpec, McpTransport};
use zf_runtime_kit::materialize::{pascal_hook_event_name, shell_join_command};

fn codex_event_key_label(event: HookEventKind) -> &'static str {
    match event {
        HookEventKind::PreToolUse => "pre_tool_use",
        HookEventKind::PostToolUse => "post_tool_use",
        HookEventKind::SessionStart => "session_start",
        HookEventKind::PreCompact => "pre_compact",
    }
}

/// 渲染 Codex `-c mcp_servers.<name>.*` 参数与需注入子进程的 Bearer Token 临时环境变量。
/// 遵循同名避让：`priority == false` 且用户原 `config.toml` 已配置同名 MCP 时跳过不覆盖。
pub fn render_codex_mcp_cli_overrides(
    servers: &[McpServerSpec],
    existing_user_mcp_keys: &[String],
) -> (Vec<String>, Vec<(String, String)>) {
    let mut cli_args = Vec::new();
    let mut extra_env = Vec::new();

    for srv in servers {
        let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        if !srv.priority && existing_user_mcp_keys.iter().any(|u| u == &key) {
            continue;
        }
        let prefix = format!("mcp_servers.{key}");
        match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                cli_args.push("-c".into());
                cli_args.push(format!(
                    "{prefix}.command={}",
                    toml::Value::String(cmd.to_string())
                ));
                if !srv.args.is_empty() {
                    let arr = toml::Value::Array(
                        srv.args
                            .iter()
                            .map(|a| toml::Value::String(a.clone()))
                            .collect(),
                    );
                    cli_args.push("-c".into());
                    cli_args.push(format!("{prefix}.args={arr}"));
                }
                if !srv.env.is_empty() {
                    let mut tbl = toml::map::Map::new();
                    for kv in &srv.env {
                        tbl.insert(kv.key.clone(), toml::Value::String(kv.value.clone()));
                    }
                    cli_args.push("-c".into());
                    cli_args.push(format!("{prefix}.env={}", toml::Value::Table(tbl)));
                }
                cli_args.push("-c".into());
                // 不限制 MCP 工具调用时长（如人类审批/评审阻塞等待），避免长时等待被客户端提前中断
                cli_args.push(format!("{prefix}.tool_timeout_sec=31536000"));
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                cli_args.push("-c".into());
                cli_args.push(format!(
                    "{prefix}.url={}",
                    toml::Value::String(url.to_string())
                ));
                let mut normal_headers = toml::map::Map::new();
                for kv in &srv.headers {
                    if kv.key.eq_ignore_ascii_case("authorization") {
                        let trimmed_val = kv.value.trim();
                        let parts: Vec<&str> = trimmed_val
                            .splitn(2, |c: char| c.is_ascii_whitespace())
                            .collect();
                        if parts.len() == 2 && parts[0].eq_ignore_ascii_case("bearer") {
                            let token = parts[1].trim();
                            if !token.is_empty() {
                                let env_var = format!(
                                    "ZF_MCP_TOKEN_{}",
                                    key.to_ascii_uppercase().replace('-', "_")
                                );
                                extra_env.push((env_var.clone(), token.to_string()));
                                cli_args.push("-c".into());
                                cli_args.push(format!(
                                    "{prefix}.bearer_token_env_var={}",
                                    toml::Value::String(env_var)
                                ));
                                continue;
                            }
                        }
                    }
                    normal_headers.insert(kv.key.clone(), toml::Value::String(kv.value.clone()));
                }
                if !normal_headers.is_empty() {
                    cli_args.push("-c".into());
                    cli_args.push(format!(
                        "{prefix}.http_headers={}",
                        toml::Value::Table(normal_headers)
                    ));
                }
            }
        }
    }
    (cli_args, extra_env)
}

/// 构造单个 Codex Hook Group 对象（包含可选 matcher 与 hooks 数组）。
fn build_codex_hook_group(h: &HookSpec) -> Map<String, Value> {
    let cmd_line = shell_join_command(&h.command, &h.args);
    let timeout_sec = u64::from(h.timeout_secs.max(1));
    let mut group = Map::new();
    if let Some(m) = h.matcher.as_deref().filter(|s| !s.trim().is_empty()) {
        group.insert("matcher".into(), Value::String(m.to_string()));
    }
    group.insert(
        "hooks".into(),
        json!([{
            "type": "command",
            "command": cmd_line,
            "timeout": timeout_sec,
            "async": false,
        }]),
    );
    group
}

/// 渲染 Codex Overlay `hooks.json`。
pub fn render_codex_hooks_json(hooks: &[HookSpec]) -> Value {
    let mut events_map: Map<String, Value> = Map::new();
    for h in hooks {
        let ev_name = pascal_hook_event_name(h.event);
        let group = build_codex_hook_group(h);
        events_map
            .entry(ev_name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap()
            .push(Value::Object(group));
    }
    json!({ "hooks": events_map })
}

fn canonicalize_json_value(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> = map
                .iter()
                .map(|(k, val)| (k.clone(), canonicalize_json_value(val)))
                .collect();
            let mut out = Map::new();
            for (k, val) in sorted {
                out.insert(k, val);
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonicalize_json_value).collect()),
        other => other.clone(),
    }
}

/// 计算每条 Codex Hook 的 `(state_key, trusted_hash)` 对，供写入 Overlay `config.toml` 的 `[hooks.state."<key>"]`。
pub fn compute_codex_hook_trust_entries(
    hooks_json_canonical_path: &Path,
    hooks: &[HookSpec],
) -> Vec<(String, String)> {
    let mut group_counters: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut out = Vec::with_capacity(hooks.len());
    let key_source = hooks_json_canonical_path.display().to_string();

    for h in hooks {
        let label = codex_event_key_label(h.event);
        let group_idx = {
            let c = group_counters.entry(label).or_insert(0);
            let cur = *c;
            *c += 1;
            cur
        };
        let handler_idx = 0usize;

        let mut identity = build_codex_hook_group(h);
        identity.insert("event_name".into(), Value::String(label.to_string()));

        let canonical = canonicalize_json_value(&Value::Object(identity));
        let serialized = serde_json::to_vec(&canonical).unwrap_or_default();
        let hash = digest(&SHA256, &serialized);
        let trusted_hash = format!("sha256:{}", hex::encode(hash.as_ref()));
        let key = format!("{key_source}:{label}:{group_idx}:{handler_idx}");
        out.push((key, trusted_hash));
    }
    out
}

/// 在内存中合并用户原 `~/.codex/config.toml` 与 ZeroFlow 预授信 `[hooks.state.*]` 表，返回 TOML 文本。
pub fn merge_codex_config_toml(
    user_config_raw: Option<&str>,
    trust_entries: &[(String, String)],
) -> Result<String> {
    if trust_entries.is_empty() {
        return match user_config_raw {
            Some(raw) if !raw.trim().is_empty() => {
                let root: toml::Value = toml::from_str(raw)?;
                Ok(toml::to_string_pretty(&root)?)
            }
            _ => Ok(String::new()),
        };
    }

    let mut root: toml::map::Map<String, toml::Value> = match user_config_raw {
        Some(raw) if !raw.trim().is_empty() => toml::from_str::<toml::Value>(raw)?
            .as_table()
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("config.toml 根不是合法 TOML 表"))?,
        _ => toml::map::Map::new(),
    };

    let hooks_tbl = root
        .entry("hooks".to_string())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("config.toml 中 hooks 字段不是合法 TOML 表"))?;

    let state_tbl = hooks_tbl
        .entry("state".to_string())
        .or_insert_with(|| toml::Value::Table(toml::map::Map::new()))
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("config.toml 中 hooks.state 字段不是合法 TOML 表"))?;

    for (key, hash) in trust_entries {
        let mut entry = toml::map::Map::new();
        entry.insert("enabled".into(), toml::Value::Boolean(true));
        entry.insert("trusted_hash".into(), toml::Value::String(hash.clone()));
        state_tbl.insert(key.clone(), toml::Value::Table(entry));
    }

    Ok(toml::to_string_pretty(&toml::Value::Table(root))?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use zf_contracts::zeroflow_runtime::types::EnvPair;

    fn sample_hook(event: HookEventKind, matcher: Option<&str>, subcmd: &str) -> HookSpec {
        HookSpec {
            event,
            matcher: matcher.map(ToString::to_string),
            command: "/opt/Zero Flow/bin/zf".into(),
            args: vec!["hook".into(), subcmd.into()],
            timeout_secs: 5,
        }
    }

    #[test]
    fn codex_trust_hash_matches_codex_rs_canonical_fingerprint_byte_for_byte() {
        let hooks = vec![
            sample_hook(HookEventKind::PreToolUse, Some("*"), "pre-tool"),
            sample_hook(
                HookEventKind::SessionStart,
                Some("compact|resume|clear"),
                "session-start",
            ),
            sample_hook(HookEventKind::PreCompact, None, "pre-compact"),
            sample_hook(HookEventKind::PreCompact, None, "pre-compact-second"),
        ];
        let path = PathBuf::from(r#"/private/tmp/ov-"quoted"/hooks.json"#);
        let entries = compute_codex_hook_trust_entries(&path, &hooks);
        assert_eq!(entries.len(), 4);

        let compact_cmd = shell_join_command(&hooks[2].command, &hooks[2].args);
        let expected_canonical_compact = serde_json::json!({
            "event_name": "pre_compact",
            "hooks": [{
                "async": false,
                "command": compact_cmd,
                "timeout": 5u64,
                "type": "command"
            }]
        });
        let expected_bytes_compact = serde_json::to_vec(&expected_canonical_compact).unwrap();
        let expected_digest_compact = digest(&SHA256, &expected_bytes_compact);
        let expected_hash_compact = format!("sha256:{}", hex::encode(expected_digest_compact.as_ref()));

        assert_eq!(entries[2].0, format!("{}:pre_compact:0:0", path.display()));
        assert_eq!(entries[2].1, expected_hash_compact);
        assert_eq!(entries[3].0, format!("{}:pre_compact:1:0", path.display()));

        let merged = merge_codex_config_toml(
            Some("model = \"gpt-5\"\n[profiles.dev]\nmodel = \"o3\"\n"),
            &entries,
        )
        .unwrap();
        let parsed: toml::Value = toml::from_str(&merged).unwrap();
        assert_eq!(parsed["model"].as_str(), Some("gpt-5"));
        let state_tbl = parsed["hooks"]["state"].as_table().unwrap();
        let compact_entry = state_tbl.get(&entries[2].0).unwrap().as_table().unwrap();
        assert_eq!(compact_entry["enabled"].as_bool(), Some(true));
        assert_eq!(
            compact_entry["trusted_hash"].as_str(),
            Some(expected_hash_compact.as_str())
        );
    }

    #[test]
    fn codex_mcp_overrides_extract_bearer_token_and_avoid_user_non_priority_collision() {
        let servers = vec![
            McpServerSpec {
                id: "zeroflow-ui".into(),
                transport: McpTransport::Stdio,
                command: Some("/bin/zf".into()),
                args: vec!["ui-mcp".into(), "--debug".into()],
                url: None,
                headers: vec![],
                env: vec![EnvPair {
                    key: "ZF_FLOW_ID".into(),
                    value: "f1".into(),
                }],
                priority: true,
            },
            McpServerSpec {
                id: "my-http".into(),
                transport: McpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://mcp.example.com".into()),
                headers: vec![
                    EnvPair {
                        key: "Authorization".into(),
                        value: "  BEARER   super-secret-token  ".into(),
                    },
                    EnvPair {
                        key: "X-Custom".into(),
                        value: "CustomHeaderValue".into(),
                    },
                ],
                env: vec![],
                priority: false,
            },
            McpServerSpec {
                id: "user-existing".into(),
                transport: McpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://should-skip.example.com".into()),
                headers: vec![],
                env: vec![],
                priority: false,
            },
        ];

        let (args, extra_env) = render_codex_mcp_cli_overrides(
            &servers,
            &["zeroflow-ui".into(), "user-existing".into()],
        );
        let joined = args.join(" ");
        assert!(joined.contains("mcp_servers.zeroflow-ui.command=\"/bin/zf\""));
        assert!(!joined.contains("user-existing"));
        assert!(!joined.contains("super-secret-token"));
        assert!(joined.contains("bearer_token_env_var=\"ZF_MCP_TOKEN_MY_HTTP\""));
        assert_eq!(
            extra_env,
            vec![("ZF_MCP_TOKEN_MY_HTTP".to_string(), "super-secret-token".to_string())]
        );
    }

    #[test]
    fn render_codex_hooks_json_matcher_and_timeout() {
        let hooks = vec![
            HookSpec {
                event: HookEventKind::PreToolUse,
                matcher: Some("Bash".into()),
                command: "/bin/zf".into(),
                args: vec!["h1".into()],
                timeout_secs: 0,
            },
            HookSpec {
                event: HookEventKind::SessionStart,
                matcher: None,
                command: "/bin/zf".into(),
                args: vec!["h3".into()],
                timeout_secs: 3,
            },
        ];
        let json_val = render_codex_hooks_json(&hooks);
        let pre_groups = json_val["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(pre_groups[0]["matcher"], "Bash");
        assert_eq!(pre_groups[0]["hooks"][0]["timeout"], 1);
        assert_eq!(pre_groups[0]["hooks"][0]["async"], false);
    }
}

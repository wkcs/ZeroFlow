//! 运行时插件通用协议级配置序列化辅助函数（严格厂商无关）。
//!
//! 仅提供跨多个运行时插件复用的标准协议格式渲染能力（Shell 命令安全拼接、
//! 标准 `mcpServers` JSON、标准 `hooks` 命令表与只读合并）。
//! 任何具体运行时的私有配置文件格式、Trust Hash 或桥接脚本均归属对应运行时插件自身。

use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{HookEventKind, HookSpec, McpServerSpec, McpTransport};

/// 跨平台安全命令拼接，避免可执行路径或参数含空格/特殊字符导致 Hook 执行失败。
pub fn shell_join_command(command: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(1 + args.len());
    parts.push(shell_quote_token(command));
    for a in args {
        parts.push(shell_quote_token(a));
    }
    parts.join(" ")
}

fn shell_quote_token(tok: &str) -> String {
    #[cfg(unix)]
    {
        format!("'{}'", tok.replace('\'', r#"'\''"#))
    }
    #[cfg(windows)]
    {
        // 遵循 Windows CommandLineToArgvW 规则对反斜杠和双引号进行转义
        let needs_quotes = tok.is_empty()
            || tok
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '&' | '|' | '<' | '>' | '^'));
        if !needs_quotes {
            return tok.to_string();
        }

        let mut res = String::with_capacity(tok.len() + 2);
        res.push('"');
        let mut backslashes = 0;
        for c in tok.chars() {
            if c == '\\' {
                backslashes += 1;
            } else if c == '"' {
                // 每个反斜杠需要翻倍，外加转义双引号本身的一个反斜杠
                for _ in 0..(backslashes * 2 + 1) {
                    res.push('\\');
                }
                backslashes = 0;
                res.push('"');
            } else {
                for _ in 0..backslashes {
                    res.push('\\');
                }
                backslashes = 0;
                res.push(c);
            }
        }
        // 闭合引号前的反斜杠需要翻倍
        for _ in 0..(backslashes * 2) {
            res.push('\\');
        }
        res.push('"');
        res
    }
}

/// 将通用 Hook 事件类型映射为 PascalCase 事件名。
pub fn pascal_hook_event_name(event: HookEventKind) -> &'static str {
    match event {
        HookEventKind::PreToolUse => "PreToolUse",
        HookEventKind::PostToolUse => "PostToolUse",
        HookEventKind::SessionStart => "SessionStart",
        HookEventKind::PreCompact => "PreCompact",
    }
}

/// 渲染标准 `{"mcpServers": {...}}` JSON 载荷。
pub fn render_standard_mcp_servers_json(servers: &[McpServerSpec]) -> Value {
    let mut map = Map::new();
    for srv in servers {
        let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        let obj = match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                let env_map: Map<String, Value> = srv
                    .env
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "command": cmd,
                    "args": srv.args,
                    "env": env_map,
                })
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                let typ = match srv.transport {
                    McpTransport::Http => "http",
                    McpTransport::Sse => "sse",
                    McpTransport::Stdio => unreachable!(),
                };
                let headers_map: Map<String, Value> = srv
                    .headers
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "type": typ,
                    "url": url,
                    "headers": headers_map,
                })
            }
        };
        map.insert(key, obj);
    }
    json!({ "mcpServers": map })
}

/// 渲染标准命令 Hook JSON（`{"hooks": {"PreToolUse": [...], ...}}`）。
pub fn render_command_hooks_json(hooks: &[HookSpec]) -> Value {
    let mut hooks_map: Map<String, Value> = Map::new();
    for h in hooks {
        let ev_name = pascal_hook_event_name(h.event);
        let cmd_line = shell_join_command(&h.command, &h.args);
        let matcher = h
            .matcher
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("*");
        let entry = json!({
            "matcher": matcher,
            "hooks": [{
                "type": "command",
                "command": cmd_line,
                "timeout": h.timeout_secs.max(1),
            }]
        });
        hooks_map
            .entry(ev_name.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .unwrap()
            .push(entry);
    }
    json!({ "hooks": hooks_map })
}

/// 只读合并用户已有 `settings.json` 与受管标准命令 `hooks`（保留用户原配置与原 Hook，绝不回写用户目录）。
pub fn merge_settings_json_with_command_hooks(
    user_settings_raw: Option<&str>,
    hooks: &[HookSpec],
) -> Value {
    let mut root: Map<String, Value> = user_settings_raw
        .filter(|s| !s.trim().is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let rendered = render_command_hooks_json(hooks);
    if let Some(new_hooks) = rendered.get("hooks").and_then(Value::as_object) {
        if !new_hooks.is_empty() {
            let hooks_obj = root
                .entry("hooks".to_string())
                .or_insert_with(|| Value::Object(Map::new()));
            if !hooks_obj.is_object() {
                *hooks_obj = Value::Object(Map::new());
            }
            let target_map = hooks_obj.as_object_mut().unwrap();
            for (ev_name, entries) in new_hooks {
                if let Some(arr) = entries.as_array() {
                    let existing = target_map
                        .entry(ev_name.clone())
                        .or_insert_with(|| Value::Array(Vec::new()));
                    if !existing.is_array() {
                        *existing = Value::Array(Vec::new());
                    }
                    let target_arr = existing.as_array_mut().unwrap();
                    for item in arr {
                        target_arr.push(item.clone());
                    }
                }
            }
        }
    }

    Value::Object(root)
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn shell_join_quotes_paths_with_spaces() {
        let joined = shell_join_command(
            "/Users/a b/Application Support/zf",
            &["hook".into(), "pre-tool".into()],
        );
        #[cfg(unix)]
        assert_eq!(joined, "'/Users/a b/Application Support/zf' 'hook' 'pre-tool'");
        #[cfg(windows)]
        assert!(joined.contains("\"/Users/a b/Application Support/zf\""));
    }

    #[test]
    fn render_standard_mcp_servers_json_all_transports() {
        let servers = vec![
            McpServerSpec {
                id: "local_stdio".into(),
                transport: McpTransport::Stdio,
                command: Some("python3".into()),
                args: vec!["server.py".into()],
                url: None,
                headers: vec![],
                env: vec![EnvPair {
                    key: "ENV_A".into(),
                    value: "1".into(),
                }],
                priority: true,
            },
            McpServerSpec {
                id: "remote_sse".into(),
                transport: McpTransport::Sse,
                command: None,
                args: vec![],
                url: Some("https://sse.example.com/stream".into()),
                headers: vec![EnvPair {
                    key: "X-Key".into(),
                    value: "val".into(),
                }],
                env: vec![],
                priority: false,
            },
            McpServerSpec {
                id: "remote_http".into(),
                transport: McpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://http.example.com/mcp".into()),
                headers: vec![],
                env: vec![],
                priority: false,
            },
        ];

        let val = render_standard_mcp_servers_json(&servers);
        let mcp = &val["mcpServers"];

        assert_eq!(mcp["local_stdio"]["command"], "python3");
        assert_eq!(mcp["local_stdio"]["args"][0], "server.py");
        assert_eq!(mcp["local_stdio"]["env"]["ENV_A"], "1");

        assert_eq!(mcp["remote_sse"]["type"], "sse");
        assert_eq!(mcp["remote_sse"]["url"], "https://sse.example.com/stream");
        assert_eq!(mcp["remote_sse"]["headers"]["X-Key"], "val");

        assert_eq!(mcp["remote_http"]["type"], "http");
        assert_eq!(mcp["remote_http"]["url"], "https://http.example.com/mcp");
    }

    #[test]
    fn render_and_merge_command_hooks_preserves_user_entries() {
        let hooks = vec![
            sample_hook(HookEventKind::PreToolUse, Some("*"), "pre-tool"),
            sample_hook(
                HookEventKind::SessionStart,
                Some("compact|resume|clear"),
                "session-start",
            ),
        ];

        let generic_hooks = render_command_hooks_json(&hooks);
        assert_eq!(generic_hooks["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert_eq!(
            generic_hooks["hooks"]["SessionStart"][0]["matcher"],
            "compact|resume|clear"
        );

        let merged = merge_settings_json_with_command_hooks(
            Some(r#"{"model":{"name":"demo"},"hooks":{"PreToolUse":[{"matcher":"Read","hooks":[]}]}}"#),
            &hooks,
        );
        assert_eq!(merged["model"]["name"], "demo");
        assert_eq!(merged["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
    }
}

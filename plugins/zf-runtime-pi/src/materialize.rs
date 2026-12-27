//! Pi Coding Agent 运行时私有 Hook 扩展与 MCP 配置合并器。

use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{HookEventKind, HookSpec, McpServerSpec, McpTransport};

/// 生成写入 `<stage_dir>/zf-hook-ext.mjs` 的零依赖 Pi Coding Agent Hook 桥接扩展。
pub fn render_pi_hook_extension_mjs(hooks: &[HookSpec]) -> String {
    let has_pre_tool = hooks.iter().any(|h| h.event == HookEventKind::PreToolUse);
    let has_post_tool = hooks.iter().any(|h| h.event == HookEventKind::PostToolUse);
    let has_session_start = hooks.iter().any(|h| h.event == HookEventKind::SessionStart);
    let has_pre_compact = hooks.iter().any(|h| h.event == HookEventKind::PreCompact);

    format!(
        r#"// 由 ZeroFlow 自动生成：将 Pi 生命周期事件转发给本地 Rust `zf hook`
import {{ execFileSync }} from 'node:child_process';

function runZfHook(subcmd, payload, timeoutMs = 5000) {{
  const bin = process.env.ZF_BIN;
  if (!bin) return {{}};
  try {{
    const out = execFileSync(bin, ['hook', subcmd], {{
      input: JSON.stringify(payload ?? {{}}),
      encoding: 'utf8',
      timeout: timeoutMs,
      env: {{ ...process.env, ZF_RUNTIME: 'pi', ZF_HOOK_FORMAT: 'flat' }},
    }});
    const trimmed = (out || '').trim();
    return trimmed ? JSON.parse(trimmed) : {{}};
  }} catch {{
    return {{}};
  }}
}}

function extractResultText(content) {{
  if (typeof content === 'string') return content;
  if (Array.isArray(content)) {{
    return content
      .map((item) => (item && typeof item.text === 'string' ? item.text : ''))
      .filter(Boolean)
      .join('\n');
  }}
  return '';
}}

export default function ZeroFlowPiHookExtension(pi) {{
  {pre_tool}
  {post_tool}
  {session_start}
  {pre_compact}
}}
"#,
        pre_tool = if has_pre_tool {
            r#"pi.on('tool_call', async (event) => {
    const res = runZfHook('pre-tool', { tool: event?.toolName, args: event?.input ?? {} }, 5000);
    if (res?.decision === 'deny') {
      return { block: true, reason: res.reason || 'ZeroFlow 安全策略拦截了该工具调用' };
    }
    return undefined;
  });"#
        } else {
            ""
        },
        post_tool = if has_post_tool {
            r#"pi.on('tool_result', async (event) => {
    const res = runZfHook('post-tool', {
      tool: event?.toolName,
      args: event?.input ?? {},
      output: extractResultText(event?.content),
      is_error: Boolean(event?.isError),
    }, 2000);
    if (res?.additionalContext) {
      const prev = Array.isArray(event?.content) ? event.content : [];
      return { content: [...prev, { type: 'text', text: String(res.additionalContext) }] };
    }
    return undefined;
  });"#
        } else {
            ""
        },
        session_start = if has_session_start {
            r#"pi.on('session_start', async (event) => {
    runZfHook('session-start', { source: event?.reason || 'startup' }, 5000);
  });"#
        } else {
            ""
        },
        pre_compact = if has_pre_compact {
            r#"pi.on('session_before_compact', async (event) => {
    runZfHook('pre-compact', { trigger: event?.reason || 'auto' }, 5000);
  });"#
        } else {
            ""
        },
    )
}

/// 只读合并用户原有 Pi `mcp.json` 与 ZeroFlow 受管 `mcp_servers`（遵循 `priority` 同名避让，并设 `exposure: "direct"` 直接暴露工具）。
pub fn merge_pi_mcp_json(user_mcp_raw: Option<&str>, servers: &[McpServerSpec]) -> Value {
    let mut root: Map<String, Value> = user_mcp_raw
        .filter(|s| !s.trim().is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let mcp_entry = root
        .entry("mcpServers".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !mcp_entry.is_object() {
        *mcp_entry = Value::Object(Map::new());
    }
    let map = mcp_entry.as_object_mut().unwrap();

    for srv in servers {
        let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        if !srv.priority && map.contains_key(&key) {
            continue;
        }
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
                    "type": "stdio",
                    "command": cmd,
                    "args": srv.args,
                    "env": env_map,
                    "exposure": "direct",
                    "enabled": true,
                })
            }
            McpTransport::Http | McpTransport::Sse => {
                let Some(url) = srv.url.as_deref() else {
                    continue;
                };
                let headers_map: Map<String, Value> = srv
                    .headers
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "type": "http",
                    "url": url,
                    "headers": headers_map,
                    "exposure": "direct",
                    "enabled": true,
                })
            }
        };
        map.insert(key, obj);
    }

    Value::Object(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_extension_and_mcp_merge() {
        let hooks = vec![HookSpec {
            event: HookEventKind::PreToolUse,
            matcher: Some("*".into()),
            command: "/bin/zf".into(),
            args: vec!["hook".into(), "pre-tool".into()],
            timeout_secs: 5,
        }];
        let pi_ext = render_pi_hook_extension_mjs(&hooks);
        assert!(pi_ext.contains("pi.on('tool_call'"));
        assert!(pi_ext.contains("ZF_HOOK_FORMAT: 'flat'"));

        let pi_mcp = merge_pi_mcp_json(
            Some(r#"{"mcpServers":{"user-srv":{"command":"echo"}}}"#),
            &[McpServerSpec {
                id: "zeroflow-ui".into(),
                transport: McpTransport::Stdio,
                command: Some("/bin/zf".into()),
                args: vec!["ui-mcp".into()],
                url: None,
                headers: vec![],
                env: vec![],
                priority: true,
            }],
        );
        assert!(pi_mcp["mcpServers"].get("user-srv").is_some());
        assert_eq!(pi_mcp["mcpServers"]["zeroflow-ui"]["exposure"], "direct");
    }
}

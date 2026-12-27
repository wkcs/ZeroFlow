//! OpenCode 运行时私有配置与 JS Hook 桥接插件渲染器。

use std::path::Path;

use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{
    HookEventKind, HookSpec, McpServerSpec, McpTransport, SkillRootSpec,
};
use zf_runtime_kit::proc::SemVer;

/// 渲染 OpenCode `OPENCODE_CONFIG_CONTENT` JSON（兼容 1.x `mcp` / 2.x `mcp.servers` 与 `>=2.0.14` `skills.paths`）。
pub fn render_opencode_config_content(
    servers: &[McpServerSpec],
    skill_roots: &[SkillRootSpec],
    cli_version: Option<SemVer>,
    system_prompt_file: Option<&Path>,
) -> Value {
    let is_v2 = cli_version.is_some_and(|v| v.major >= 2);
    let supports_skill_paths = cli_version.is_some_and(|v| v.at_least(2, 0, 14));

    let mut mcp_entries = Map::new();
    for srv in servers {
        let key = zf_contracts::sanitize_mcp_runtime_key(&srv.id);
        let obj = match srv.transport {
            McpTransport::Stdio => {
                let Some(cmd) = srv.command.as_deref() else {
                    continue;
                };
                let mut command_vec = vec![Value::String(cmd.to_string())];
                for a in &srv.args {
                    command_vec.push(Value::String(a.clone()));
                }
                let env_map: Map<String, Value> = srv
                    .env
                    .iter()
                    .map(|kv| (kv.key.clone(), Value::String(kv.value.clone())))
                    .collect();
                json!({
                    "type": "local",
                    "command": command_vec,
                    "environment": env_map,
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
                    "type": "remote",
                    "url": url,
                    "headers": headers_map,
                    "enabled": true,
                })
            }
        };
        mcp_entries.insert(key, obj);
    }

    let mut cfg = Map::new();
    cfg.insert(
        "$schema".into(),
        Value::String("https://opencode.ai/config.json".into()),
    );
    cfg.insert("permission".into(), json!({ "question": "deny" }));
    if is_v2 {
        cfg.insert("mcp".into(), json!({ "servers": mcp_entries }));
    } else {
        cfg.insert("mcp".into(), Value::Object(mcp_entries));
    }

    if let Some(sp) = system_prompt_file {
        cfg.insert(
            "instructions".into(),
            json!([sp.display().to_string()]),
        );
    }

    if supports_skill_paths && !skill_roots.is_empty() {
        let mut paths = Vec::new();
        for r in skill_roots {
            if !r.root_dir.trim().is_empty() && !paths.iter().any(|p| p == &r.root_dir) {
                paths.push(r.root_dir.clone());
            }
        }
        if !paths.is_empty() {
            cfg.insert("skills".into(), json!({ "paths": paths }));
        }
    }

    Value::Object(cfg)
}

/// 生成写入 OpenCode Overlay `plugins/zeroflow-hook-plugin.js` 的轻量无依赖 JS Hook 桥接插件。
pub fn render_opencode_hook_plugin_js(hooks: &[HookSpec]) -> String {
    let has_pre_tool = hooks.iter().any(|h| h.event == HookEventKind::PreToolUse);
    let has_post_tool = hooks.iter().any(|h| h.event == HookEventKind::PostToolUse);
    let has_session_start = hooks.iter().any(|h| h.event == HookEventKind::SessionStart);

    format!(
        r#"// 由 ZeroFlow 自动生成：将 OpenCode 生命周期事件转发给本地 Rust `zf hook`
import {{ execFileSync }} from 'node:child_process';

function runZfHook(subcmd, payload, timeoutMs = 5000) {{
  const bin = process.env.ZF_BIN;
  if (!bin) return {{}};
  try {{
    const out = execFileSync(bin, ['hook', subcmd], {{
      input: JSON.stringify(payload ?? {{}}),
      encoding: 'utf8',
      timeout: timeoutMs,
      env: {{ ...process.env, ZF_RUNTIME: 'opencode', ZF_HOOK_FORMAT: 'flat' }},
    }});
    const trimmed = (out || '').trim();
    return trimmed ? JSON.parse(trimmed) : {{}};
  }} catch {{
    return {{}};
  }}
}}

export default async function ZeroFlowHookPlugin() {{
  return {{
    {pre_tool}
    {post_tool}
    {session_start}
  }};
}}
"#,
        pre_tool = if has_pre_tool {
            r#"'tool.execute.before': async (input, output) => {
      const res = runZfHook('pre-tool', { tool: input?.tool, args: output?.args ?? input?.args ?? {} }, 5000);
      if (res?.decision === 'deny') {
        throw new Error(res.reason || 'ZeroFlow 安全策略拦截了该工具调用');
      }
    },"#
        } else {
            ""
        },
        post_tool = if has_post_tool {
            r#"'tool.execute.after': async (input, output) => {
      runZfHook('post-tool', { tool: input?.tool, output: output?.output ?? '', is_error: Boolean(output?.error) }, 2000);
    },"#
        } else {
            ""
        },
        session_start = if has_session_start {
            r#"'session.compacted': async (input) => {
      return runZfHook('session-start', { source: 'compact', session_id: input?.sessionID }, 5000);
    },"#
        } else {
            ""
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opencode_config_switches_schema_and_skills_by_version() {
        let srv = McpServerSpec {
            id: "zeroflow-ui".into(),
            transport: McpTransport::Stdio,
            command: Some("/bin/zf".into()),
            args: vec!["ui-mcp".into()],
            url: None,
            headers: vec![],
            env: vec![],
            priority: true,
        };
        let roots = vec![SkillRootSpec {
            id: "zf-core".into(),
            root_dir: "/tmp/stage/flat".into(),
            plugin_dir: "/tmp/stage/plugin".into(),
        }];

        let v1 = render_opencode_config_content(
            std::slice::from_ref(&srv),
            &roots,
            Some(SemVer { major: 1, minor: 9, patch: 0 }),
            Some(Path::new("/tmp/stage/system-prompt.md")),
        );
        assert!(v1["mcp"]["zeroflow-ui"].is_object());
        assert!(v1.get("skills").is_none());

        let v2_skills = render_opencode_config_content(
            std::slice::from_ref(&srv),
            &roots,
            Some(SemVer { major: 2, minor: 0, patch: 14 }),
            None,
        );
        assert!(v2_skills["mcp"]["servers"]["zeroflow-ui"].is_object());
        assert_eq!(v2_skills["skills"]["paths"][0], "/tmp/stage/flat");
    }

    #[test]
    fn opencode_hook_plugin_js_sets_flat_format() {
        let hooks = vec![HookSpec {
            event: HookEventKind::PreToolUse,
            matcher: Some("*".into()),
            command: "/bin/zf".into(),
            args: vec!["hook".into(), "pre-tool".into()],
            timeout_secs: 5,
        }];
        let js = render_opencode_hook_plugin_js(&hooks);
        assert!(js.contains("ZF_HOOK_FORMAT: 'flat'"));
        assert!(js.contains("tool.execute.before"));
    }
}

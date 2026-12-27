//! 运行时配置与 Hook 方言纯函数翻译器，以及 Codex Hook Trust Hash 计算器。

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::Result;
use ring::digest::{digest, SHA256};
use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{
    EnvPair, HookEventKind, HookSpec, McpServerSpec, McpTransport, SkillRootSpec, ToolPolicySpec,
};

use crate::proc::SemVer;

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

/// 渲染 Claude Code `--mcp-config=<path>` 所需 JSON。
pub fn render_claude_mcp_json(servers: &[McpServerSpec]) -> Value {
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

fn claude_or_codex_event_name(event: HookEventKind) -> &'static str {
    match event {
        HookEventKind::PreToolUse => "PreToolUse",
        HookEventKind::PostToolUse => "PostToolUse",
        HookEventKind::SessionStart => "SessionStart",
        HookEventKind::PreCompact => "PreCompact",
    }
}

fn codex_event_key_label(event: HookEventKind) -> &'static str {
    match event {
        HookEventKind::PreToolUse => "pre_tool_use",
        HookEventKind::PostToolUse => "post_tool_use",
        HookEventKind::SessionStart => "session_start",
        HookEventKind::PreCompact => "pre_compact",
    }
}

/// 渲染 Claude Code `--settings` JSON（含 permissions、hooks 与默认 `ENABLE_TOOL_SEARCH=auto`）。
pub fn render_claude_settings_json(
    hooks: &[HookSpec],
    tool_policy: &ToolPolicySpec,
    req_env: &[EnvPair],
) -> Value {
    let mut hooks_map: Map<String, Value> = Map::new();
    for h in hooks {
        let ev_name = claude_or_codex_event_name(h.event);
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

    let tool_search = req_env
        .iter()
        .find(|kv| kv.key == "ENABLE_TOOL_SEARCH")
        .map(|kv| kv.value.as_str())
        .unwrap_or("auto");

    json!({
        "env": {
            "ENABLE_TOOL_SEARCH": tool_search,
        },
        "permissions": {
            "allow": tool_policy.allowed_tools,
            "deny": tool_policy.disallowed_tools,
        },
        "hooks": hooks_map,
    })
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
                        let parts: Vec<&str> = trimmed_val.splitn(2, |c: char| c.is_ascii_whitespace()).collect();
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
/// 用于保证 `render_codex_hooks_json` 与 `compute_codex_hook_trust_entries` 的对象构建完全一致。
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

/// 渲染 Codex Overlay `hooks.json`（匹配 `codex-rs/config/src/hook_config.rs` 的 `HooksFile`）。
pub fn render_codex_hooks_json(hooks: &[HookSpec]) -> Value {
    let mut events_map: Map<String, Value> = Map::new();
    for h in hooks {
        let ev_name = claude_or_codex_event_name(h.event);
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

/// 按 `codex-rs/hooks/src/engine/discovery.rs` 与 `fingerprint.rs` 算法计算每条 Hook 的
/// `(state_key, trusted_hash)` 对，供写入 Overlay `config.toml` 的 `[hooks.state."<key>"]`。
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
                // 校验原配置合法性并规整格式返回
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
      env: {{ ...process.env, ZF_RUNTIME: 'opencode' }},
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

/// 渲染标准 Claude 兼容 `hooks.json`（供 Grok Build / DeepSeek Harness / CodeBuddy / Qoder 共用）。
pub fn render_claude_hooks_json(hooks: &[HookSpec]) -> Value {
    let mut hooks_map: Map<String, Value> = Map::new();
    for h in hooks {
        let ev_name = claude_or_codex_event_name(h.event);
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

/// 只读合并用户已有 `settings.json` 与 ZeroFlow 受管 `hooks`（保留用户原配置与原 Hook，绝不回写用户目录）。
pub fn merge_claude_settings_with_hooks(
    user_settings_raw: Option<&str>,
    hooks: &[HookSpec],
) -> Value {
    let mut root: Map<String, Value> = user_settings_raw
        .filter(|s| !s.trim().is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let rendered = render_claude_hooks_json(hooks);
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
      env: {{ ...process.env, ZF_RUNTIME: 'pi' }},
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

/// 生成供 `dsh --profile acp --patch <path>` 使用的 `@deepseek-ai/dsh-hooks-claude-code` 补丁 YAML。
pub fn render_dsh_hooks_patch_yaml(hooks_json_path: &Path) -> String {
    let escaped = hooks_json_path
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        "- id: zeroflow-hooks\n  name: '@deepseek-ai/dsh-hooks-claude-code'\n  config:\n    configPath: \"{escaped}\"\n"
    )
}

/// 合并用户原有 Antigravity `config/hooks.json` 与 ZeroFlow 受管命名 Hook 组（`zeroflow-managed`）。
/// 按 Antigravity 规范：`PreToolUse` / `PostToolUse` 使用 `{matcher, hooks:[...]}` 分组结构，
/// `SessionStart` 使用扁平 handler 数组；绝不覆盖用户其他命名 Hook。
pub fn merge_agy_hooks_json(user_hooks_raw: Option<&str>, hooks: &[HookSpec]) -> Value {
    let mut root: Map<String, Value> = user_hooks_raw
        .filter(|s| !s.trim().is_empty())
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let mut pre_tool = Vec::new();
    let mut post_tool = Vec::new();
    let mut session_start = Vec::new();

    for h in hooks {
        let cmd_line = shell_join_command(&h.command, &h.args);
        let timeout = h.timeout_secs.max(1);
        let handler = json!({
            "type": "command",
            "command": cmd_line,
            "timeout": timeout,
        });
        let matcher = h
            .matcher
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("*");
        match h.event {
            HookEventKind::PreToolUse => {
                pre_tool.push(json!({ "matcher": matcher, "hooks": [handler] }));
            }
            HookEventKind::PostToolUse => {
                post_tool.push(json!({ "matcher": matcher, "hooks": [handler] }));
            }
            HookEventKind::SessionStart => {
                session_start.push(handler);
            }
            HookEventKind::PreCompact => {}
        }
    }

    let mut managed = Map::new();
    if !pre_tool.is_empty() {
        managed.insert("PreToolUse".into(), Value::Array(pre_tool));
    }
    if !post_tool.is_empty() {
        managed.insert("PostToolUse".into(), Value::Array(post_tool));
    }
    if !session_start.is_empty() {
        managed.insert("SessionStart".into(), Value::Array(session_start));
    }
    if !managed.is_empty() {
        root.insert("zeroflow-managed".into(), Value::Object(managed));
    }

    Value::Object(root)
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
    use std::path::PathBuf;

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
    fn codex_trust_hash_matches_codex_rs_canonical_fingerprint_byte_for_byte() {
        let hooks = vec![
            sample_hook(HookEventKind::PreToolUse, Some("*"), "pre-tool"),
            sample_hook(
                HookEventKind::SessionStart,
                Some("compact|resume|clear"),
                "session-start",
            ),
            sample_hook(HookEventKind::PreCompact, None, "pre-compact"),
            // 补充同事件多条 Hook，验证 group_idx 递增（:1:0）
            sample_hook(HookEventKind::PreCompact, None, "pre-compact-second"),
        ];
        let path = PathBuf::from(r#"/private/tmp/ov-"quoted"/hooks.json"#);
        let entries = compute_codex_hook_trust_entries(&path, &hooks);
        assert_eq!(entries.len(), 4);

        // 1. 验证 PreCompact 事件（无 matcher 字段）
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
        let expected_digest_compact = ring::digest::digest(&ring::digest::SHA256, &expected_bytes_compact);
        let expected_hash_compact = format!("sha256:{}", hex::encode(expected_digest_compact.as_ref()));

        assert_eq!(
            entries[2].0,
            format!("{}:pre_compact:0:0", path.display()),
            "key 不应含 file: 前缀且应为 canonical_path:event_label:group:handler"
        );
        assert_eq!(entries[2].1, expected_hash_compact);

        // 验证同事件第二条的 group_idx 递增
        assert_eq!(entries[3].0, format!("{}:pre_compact:1:0", path.display()));

        // 2. 验证带 matcher 时的 canonical JSON 键序与哈希手算对拍
        // 字典序应为: event_name, hooks, matcher
        let pre_cmd = shell_join_command(&hooks[0].command, &hooks[0].args);
        let expected_canonical_pre = serde_json::json!({
            "event_name": "pre_tool_use",
            "hooks": [{
                "async": false,
                "command": pre_cmd,
                "timeout": 5u64,
                "type": "command"
            }],
            "matcher": "*"
        });
        let expected_bytes_pre = serde_json::to_vec(&expected_canonical_pre).unwrap();
        let expected_digest_pre = ring::digest::digest(&ring::digest::SHA256, &expected_bytes_pre);
        let expected_hash_pre = format!("sha256:{}", hex::encode(expected_digest_pre.as_ref()));

        assert_eq!(entries[0].0, format!("{}:pre_tool_use:0:0", path.display()));
        assert_eq!(entries[0].1, expected_hash_pre);

        // 验证合并到用户 config.toml 时保留用户字段并正确转义引号键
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
        assert_eq!(compact_entry["trusted_hash"].as_str(), Some(expected_hash_compact.as_str()));
    }

    #[test]
    fn merge_codex_config_toml_edge_cases() {
        // 1. trust_entries 为空且原配置为 None 时返回空字符串
        let empty_res = merge_codex_config_toml(None, &[]).unwrap();
        assert_eq!(empty_res, "");

        // 2. trust_entries 为空但有原配置时，保留原配置格式并不写入空 hooks.state
        let raw_user = "model = \"gpt-4o\"\n";
        let res_no_change = merge_codex_config_toml(Some(raw_user), &[]).unwrap();
        let parsed_no_change: toml::Value = toml::from_str(&res_no_change).unwrap();
        assert_eq!(parsed_no_change["model"].as_str(), Some("gpt-4o"));
        assert!(parsed_no_change.get("hooks").is_none());

        // 3. user_config_raw 为 None 但有 trust_entries 时，正确创建 [hooks.state] 表
        let single_entry = vec![("p:pre_compact:0:0".to_string(), "sha256:abc".to_string())];
        let res_from_none = merge_codex_config_toml(None, &single_entry).unwrap();
        let parsed_from_none: toml::Value = toml::from_str(&res_from_none).unwrap();
        assert_eq!(
            parsed_from_none["hooks"]["state"]["p:pre_compact:0:0"]["trusted_hash"].as_str(),
            Some("sha256:abc")
        );

        // 4. 保留既有 [hooks.state] 其他条目
        let existing_state = "[hooks.state.\"p:old:0:0\"]\nenabled = false\ntrusted_hash = \"sha256:old\"\n";
        let merged_existing = merge_codex_config_toml(Some(existing_state), &single_entry).unwrap();
        let parsed_existing: toml::Value = toml::from_str(&merged_existing).unwrap();
        assert_eq!(
            parsed_existing["hooks"]["state"]["p:old:0:0"]["enabled"].as_bool(),
            Some(false)
        );
        assert_eq!(
            parsed_existing["hooks"]["state"]["p:pre_compact:0:0"]["enabled"].as_bool(),
            Some(true)
        );

        // 5. hooks 字段不是 Table 时报错
        let invalid_hooks = "hooks = \"not a table\"\n";
        assert!(merge_codex_config_toml(Some(invalid_hooks), &single_entry).is_err());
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
                        // 测试前置空白与混合大小写 BEARER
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

        // priority=true 即使重名也强制注入
        assert!(joined.contains("mcp_servers.zeroflow-ui.command=\"/bin/zf\""));
        assert!(joined.contains("mcp_servers.zeroflow-ui.args=[\"ui-mcp\", \"--debug\"]"));
        assert!(joined.contains("mcp_servers.zeroflow-ui.env={ ZF_FLOW_ID = \"f1\" }"));
        assert!(joined.contains("mcp_servers.zeroflow-ui.tool_timeout_sec=31536000"));

        // 非 priority 重名则避让跳过
        assert!(!joined.contains("user-existing"));

        // Bearer Token 严禁以明文出现在 CLI 参数中，必须转交 bearer_token_env_var
        assert!(!joined.contains("super-secret-token"));
        assert!(joined.contains("bearer_token_env_var=\"ZF_MCP_TOKEN_MY_HTTP\""));
        assert_eq!(
            extra_env,
            vec![("ZF_MCP_TOKEN_MY_HTTP".to_string(), "super-secret-token".to_string())]
        );

        // 其余普通 Header 正确进入 http_headers
        assert!(joined.contains("mcp_servers.my-http.http_headers={ X-Custom = \"CustomHeaderValue\" }"));
    }

    #[test]
    fn render_claude_mcp_json_full_dialects() {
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

        let val = render_claude_mcp_json(&servers);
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
    fn render_codex_hooks_json_matcher_and_timeout() {
        let hooks = vec![
            HookSpec {
                event: HookEventKind::PreToolUse,
                matcher: Some("Bash".into()),
                command: "/bin/zf".into(),
                args: vec!["h1".into()],
                timeout_secs: 0, // 应当自动提升到 max(1) = 1
            },
            HookSpec {
                event: HookEventKind::PreToolUse,
                matcher: Some("  ".into()), // 空白 matcher 应当等同于 None
                command: "/bin/zf".into(),
                args: vec!["h2".into()],
                timeout_secs: 10,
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
        assert_eq!(pre_groups.len(), 2);
        assert_eq!(pre_groups[0]["matcher"], "Bash");
        assert_eq!(pre_groups[0]["hooks"][0]["timeout"], 1);
        assert_eq!(pre_groups[0]["hooks"][0]["async"], false);

        // 第二条 matcher 为空白字符串，不应包含 matcher 键
        assert!(pre_groups[1].get("matcher").is_none());
        assert_eq!(pre_groups[1]["hooks"][0]["timeout"], 10);

        let start_groups = json_val["hooks"]["SessionStart"].as_array().unwrap();
        assert_eq!(start_groups.len(), 1);
        assert!(start_groups[0].get("matcher").is_none());
        assert_eq!(start_groups[0]["hooks"][0]["timeout"], 3);
    }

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

        // 1. cli_version = None 降级为 1.x 规范，且不注入 skills
        let v_none = render_opencode_config_content(
            std::slice::from_ref(&srv),
            &roots,
            None,
            None,
        );
        assert!(v_none["mcp"]["zeroflow-ui"].is_object());
        assert!(v_none.get("skills").is_none());

        // 2. cli_version = 1.9.0 规范
        let v1 = render_opencode_config_content(
            std::slice::from_ref(&srv),
            &roots,
            Some(SemVer { major: 1, minor: 9, patch: 0 }),
            Some(Path::new("/tmp/stage/system-prompt.md")),
        );
        assert!(v1["mcp"]["zeroflow-ui"].is_object());
        assert!(v1.get("skills").is_none());
        assert_eq!(v1["instructions"][0], "/tmp/stage/system-prompt.md");

        // 3. cli_version = 2.0.13 (支持 mcp.servers，但小于 2.0.14 不支持 skills.paths)
        let v2_pre_skills = render_opencode_config_content(
            std::slice::from_ref(&srv),
            &roots,
            Some(SemVer { major: 2, minor: 0, patch: 13 }),
            None,
        );
        assert!(v2_pre_skills["mcp"]["servers"]["zeroflow-ui"].is_object());
        assert!(v2_pre_skills.get("skills").is_none());

        // 4. cli_version = 2.0.14 (支持 skills.paths)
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
    fn claude_and_opencode_hook_renderers_produce_expected_dialects() {
        let hooks = vec![
            sample_hook(HookEventKind::PreToolUse, Some("*"), "pre-tool"),
            sample_hook(
                HookEventKind::SessionStart,
                Some("compact|resume|clear"),
                "session-start",
            ),
        ];
        let policy = ToolPolicySpec {
            allow_shell: false,
            allow_file_write: true,
            allowed_tools: vec!["Read".into(), "Bash(zf *)".into()],
            disallowed_tools: vec!["AskUserQuestion".into()],
            zf_bin_path: "/bin/zf".into(),
        };

        let claude = render_claude_settings_json(&hooks, &policy, &[]);
        assert_eq!(claude["env"]["ENABLE_TOOL_SEARCH"], "auto");
        assert_eq!(claude["hooks"]["SessionStart"][0]["matcher"], "compact|resume|clear");
        assert_eq!(claude["permissions"]["deny"][0], "AskUserQuestion");

        let js = render_opencode_hook_plugin_js(&hooks);
        assert!(js.contains("execFileSync"));
        assert!(js.contains("ZF_RUNTIME: 'opencode'"));
        assert!(js.contains("tool.execute.before"));
        assert!(!js.contains("session.idle"));

        let generic_hooks = render_claude_hooks_json(&hooks);
        assert_eq!(generic_hooks["hooks"]["PreToolUse"][0]["matcher"], "*");
        assert_eq!(
            generic_hooks["hooks"]["SessionStart"][0]["matcher"],
            "compact|resume|clear"
        );

        let merged = merge_claude_settings_with_hooks(
            Some(r#"{"model":{"name":"demo"},"hooks":{"PreToolUse":[{"matcher":"Read","hooks":[]}]}}"#),
            &hooks,
        );
        assert_eq!(merged["model"]["name"], "demo");
        assert_eq!(merged["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);

        let pi_ext = render_pi_hook_extension_mjs(&hooks);
        assert!(pi_ext.contains("pi.on('tool_call'"));
        assert!(pi_ext.contains("ZF_RUNTIME: 'pi'"));
        assert!(pi_ext.contains("pi.on('session_start'"));
        assert!(!pi_ext.contains("session_before_compact"));

        let dsh_patch = render_dsh_hooks_patch_yaml(Path::new("/tmp/stage/zf-hooks.json"));
        assert!(dsh_patch.contains("@deepseek-ai/dsh-hooks-claude-code"));
        assert!(dsh_patch.contains("/tmp/stage/zf-hooks.json"));

        let agy_hooks = merge_agy_hooks_json(
            Some(r#"{"user-lint":{"PostToolUse":[]}}"#),
            &hooks,
        );
        assert!(agy_hooks.get("user-lint").is_some());
        assert_eq!(
            agy_hooks["zeroflow-managed"]["PreToolUse"][0]["matcher"],
            "*"
        );
        assert_eq!(
            agy_hooks["zeroflow-managed"]["SessionStart"][0]["type"],
            "command"
        );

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

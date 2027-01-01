//! Pi Coding Agent 运行时私有 Hook 扩展（含符号链接逃逸与 `.git` 写物理锁）及 MCP 配置合并器。

use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{HookEventKind, HookSpec, McpServerSpec, McpTransport};

/// 生成写入 `<stage_dir>/zf-hook-ext.mjs` 的零依赖 Pi Coding Agent Hook 桥接与物理锁守护扩展。
/// 内置正向逐段符号链接规范化校验，阻断越界符号链接与 `.git` 目录篡改，并转发配置好的 `zf hook`。
pub fn render_pi_hook_extension_mjs(hooks: &[HookSpec]) -> String {
    let pre_tool_hook = hooks.iter().find(|h| h.event == HookEventKind::PreToolUse);
    let has_pre_tool = pre_tool_hook.is_some();
    let pre_tool_timeout_ms: u64 = pre_tool_hook
        .map(|h| u64::from(h.timeout_secs.max(5)) * 1000)
        .unwrap_or(5000);
    let has_post_tool = hooks.iter().any(|h| h.event == HookEventKind::PostToolUse);
    let has_session_start = hooks.iter().any(|h| h.event == HookEventKind::SessionStart);
    let has_pre_compact = hooks.iter().any(|h| h.event == HookEventKind::PreCompact);

    let pre_tool_hook_block = if has_pre_tool {
        format!(
            r#"const res = runZfHook('pre-tool', {{ tool: event?.toolName, args: event?.input ?? {{}}, permissionMode: readActivePermissionMode() }}, {pre_tool_timeout_ms});
    if (res?.decision === 'deny') {{
      return {{ block: true, reason: res.reason || 'ZeroFlow 安全策略拦截了该工具调用' }};
    }}
    if (res?.decision === 'require_approval' && ctx?.ui?.confirm) {{
      const ok = await ctx.ui.confirm(
        `ZeroFlow 审批: ${{event?.toolName || 'tool'}}`,
        res.reason || '该操作需要确认'
      );
      if (!ok) {{
        return {{ block: true, reason: res.reason || '用户拒绝了该工具调用' }};
      }}
    }}"#
        )
    } else {
        String::new()
    };

    let post_tool_block = if has_post_tool {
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
    };

    let session_start_block = if has_session_start {
        r#"pi.on('session_start', async (event) => {
    runZfHook('session-start', { source: event?.reason || 'startup' }, 5000);
  });"#
    } else {
        ""
    };

    let pre_compact_block = if has_pre_compact {
        r#"pi.on('session_before_compact', async (event) => {
    runZfHook('pre-compact', { trigger: event?.reason || 'auto' }, 5000);
  });"#
    } else {
        ""
    };

    format!(
        r#"// 由 ZeroFlow 自动生成：内置符号链接逃逸与 .git 写物理锁，并转发 Pi 生命周期事件给 `zf hook`
import {{ execFileSync }} from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const MAX_SYMLINK_HOPS = 16;
const FILE_WRITE_TOOLS = new Set([
  'write', 'edit', 'multiedit', 'multi_edit', 'write_file', 'edit_file',
  'apply_patch', 'create_file', 'delete_file', 'delete', 'notebookedit', 'notebook_edit',
]);
const SHELL_TOOLS = new Set([
  'bash', 'shell', 'sh', 'zsh', 'powershell', 'pwsh', 'cmd', 'execute', 'run_command',
]);
const SHELL_CONTROL_RE = /[;&|`<>]|[\r\n]|\$\(/;
const PATH_KEYS = [
  'path', 'file_path', 'filePath', 'target_path', 'targetPath',
  'target_file', 'targetFile', 'new_path', 'old_path', 'file', 'filename', 'notebook_path',
];

function canonicalWorkspaceRoot() {{
  const raw = process.env.ZF_WORKSPACE_ROOT || process.cwd();
  try {{
    return fs.realpathSync(raw);
  }} catch {{
    return path.resolve(raw);
  }}
}}

function splitToSegments(p) {{
  const parsed = path.parse(p);
  const rest = p.slice(parsed.root.length);
  const segs = [];
  if (parsed.root) segs.push({{ kind: 'root', value: parsed.root }});
  for (const part of rest.split(/[\\/]+/)) {{
    if (!part || part === '.') continue;
    if (part === '..') segs.push({{ kind: 'parent' }});
    else segs.push({{ kind: 'normal', value: part }});
  }}
  return segs;
}}

/**
 * 正向逐段解析目标路径并展开沿途所有符号链接（含悬空软链），防止 `new_dir/../symlink` 逃逸。
 */
function resolveCanonicalTargetPath(wsCanon, rawPath) {{
  const initial = path.isAbsolute(rawPath) ? rawPath : path.join(wsCanon, rawPath);
  const pending = splitToSegments(initial);
  let resolved = '';
  let hops = 0;

  while (pending.length > 0) {{
    const seg = pending.shift();
    if (seg.kind === 'root') {{
      resolved = seg.value;
    }} else if (seg.kind === 'parent') {{
      const parent = path.dirname(resolved || path.sep);
      resolved = parent;
    }} else {{
      const next = resolved ? path.join(resolved, seg.value) : seg.value;
      let isSym = false;
      try {{
        isSym = fs.lstatSync(next).isSymbolicLink();
      }} catch {{
        isSym = false;
      }}
      if (isSym) {{
        hops += 1;
        if (hops > MAX_SYMLINK_HOPS) {{
          return {{ ok: false, reason: '符号链接解析层级过深' }};
        }}
        let linkTarget;
        try {{
          linkTarget = fs.readlinkSync(next);
        }} catch {{
          return {{ ok: false, reason: '无法读取符号链接目标' }};
        }}
        if (path.isAbsolute(linkTarget)) {{
          resolved = '';
        }}
        const targetSegs = splitToSegments(linkTarget);
        for (let i = targetSegs.length - 1; i >= 0; i -= 1) {{
          pending.unshift(targetSegs[i]);
        }}
      }} else {{
        resolved = next;
      }}
    }}
  }}
  return {{ ok: true, resolved: path.resolve(resolved || wsCanon) }};
}}

function pathHasDotGitSegment(p) {{
  return String(p || '')
    .split(/[\\/]+/)
    .some((seg) => seg.toLowerCase() === '.git');
}}

function isWithinWorkspace(wsCanon, targetCanon) {{
  const norm = (s) => (process.platform === 'win32' ? s.toLowerCase() : s);
  const a = norm(wsCanon);
  const b = norm(targetCanon);
  if (b === a) return true;
  const prefix = a.endsWith(path.sep) ? a : a + path.sep;
  return b.startsWith(prefix);
}}

function extractCandidatePaths(input) {{
  if (!input || typeof input !== 'object') return [];
  const out = [];
  for (const key of PATH_KEYS) {{
    const val = input[key];
    if (typeof val === 'string' && val.trim()) {{
      out.push(val.trim());
    }}
  }}
  return out;
}}

function readActivePermissionMode() {{
  const modeFile = process.env.ZF_PI_MODE_FILE;
  if (modeFile) {{
    try {{
      const parsed = JSON.parse(fs.readFileSync(modeFile, 'utf8'));
      if (parsed && typeof parsed.mode === 'string' && parsed.mode.trim()) {{
        return parsed.mode.trim();
      }}
      // 文件存在但缺少合法 mode 字段时 fail-closed 到 default，绝不回落启动环境变量提权
      return 'default';
    }} catch (err) {{
      if (err && err.code !== 'ENOENT') {{
        return 'default';
      }}
    }}
  }}
  return (process.env.ZF_PI_PERMISSION_MODE || 'default').trim();
}}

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
  }} catch (err) {{
    // 若 Hook 进程返回非零退出码但仍在 stdout 输出了结构化 deny 响应，必须保留拦截决策
    const stdout = typeof err?.stdout === 'string' ? err.stdout.trim() : '';
    if (stdout) {{
      try {{
        return JSON.parse(stdout);
      }} catch {{}}
    }}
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
  pi.on('tool_call', async (event, ctx) => {{
    const toolName = String(event?.toolName || '').trim().toLowerCase();
    const input = event?.input ?? {{}};

    if (FILE_WRITE_TOOLS.has(toolName)) {{
      if (process.env.ZF_ALLOW_FILE_WRITE === '0') {{
        return {{ block: true, reason: 'ZeroFlow 安全策略拦截：当前策略禁止文件写入或修改' }};
      }}
      const wsCanon = canonicalWorkspaceRoot();
      for (const rawPath of extractCandidatePaths(input)) {{
        if (pathHasDotGitSegment(rawPath)) {{
          return {{ block: true, reason: 'ZeroFlow 安全策略拦截：禁止写入或篡改 .git 目录' }};
        }}
        const resPath = resolveCanonicalTargetPath(wsCanon, rawPath);
        if (!resPath.ok) {{
          return {{ block: true, reason: `ZeroFlow 安全策略拦截：${{resPath.reason}}` }};
        }}
        if (pathHasDotGitSegment(resPath.resolved)) {{
          return {{ block: true, reason: 'ZeroFlow 安全策略拦截：禁止通过符号链接写入 .git 目录' }};
        }}
        if (!isWithinWorkspace(wsCanon, resPath.resolved)) {{
          return {{ block: true, reason: 'ZeroFlow 安全策略拦截：目标路径越出工作区或存在符号链接逃逸' }};
        }}
      }}
    }}

    if (SHELL_TOOLS.has(toolName) && process.env.ZF_ALLOW_SHELL === '0') {{
      const rawCmd = String(input?.command || input?.cmd || input?.script || '').trim();
      const zfBin = String(process.env.ZF_BIN || '').trim();
      const hasShellControl = SHELL_CONTROL_RE.test(rawCmd);
      const looksZf =
        !hasShellControl &&
        (rawCmd === 'zf' ||
          rawCmd.startsWith('zf ') ||
          (zfBin && (rawCmd === zfBin || rawCmd.startsWith(zfBin + ' '))));
      if (!looksZf) {{
        return {{ block: true, reason: 'ZeroFlow 安全策略拦截：当前策略禁止执行非 zf Shell 命令' }};
      }}
    }}

    {pre_tool_hook_block}
    return undefined;
  }});
  {post_tool_block}
  {session_start_block}
  {pre_compact_block}
}}
"#,
        pre_tool_hook_block = pre_tool_hook_block,
        post_tool_block = post_tool_block,
        session_start_block = session_start_block,
        pre_compact_block = pre_compact_block,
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
        assert!(pi_ext.contains("resolveCanonicalTargetPath"));
        assert!(pi_ext.contains("pathHasDotGitSegment"));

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

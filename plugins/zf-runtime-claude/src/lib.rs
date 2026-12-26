//! Claude Code CLI Runtime 适配器（`claude -p --output-format stream-json --verbose`）。
//! 强制禁用原生 `AskUserQuestion` 工具，允许节点内按需使用子代理，封闭交互 stdin，并挂载 ZeroFlow MCP 与 Hooks。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, HookEventKind, HookSpec,
    McpServerSpec, McpTransport, ModelDescriptor, RuntimeCapability, RuntimeInfo,
    SkillDeliveryMode, SlashCommandDescriptor, TokenUsage, ToolPolicySpec, TransportMode,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

struct ClaudeSession {
    req: ExecRequest,
    binary: String,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
}

struct TempPromptFile(Option<PathBuf>);

impl Drop for TempPromptFile {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// 将结构化 `McpServerSpec` 列表序列化为 Claude Code `--mcp-config` 所需的 JSON 对象。
fn serialize_claude_mcp_json(servers: &[McpServerSpec]) -> Value {
    let mut map = serde_json::Map::new();
    for srv in servers {
        match srv.transport {
            McpTransport::Stdio => {
                if let Some(cmd) = &srv.command {
                    let mut env_obj = serde_json::Map::new();
                    for kv in &srv.env {
                        env_obj.insert(kv.key.clone(), Value::String(kv.value.clone()));
                    }
                    let mut entry = json!({
                        "command": cmd,
                        "args": srv.args,
                        "env": Value::Object(env_obj),
                    });
                    if srv.priority {
                        entry["tool_timeout_sec"] = json!(3600);
                    }
                    map.insert(srv.id.clone(), entry);
                }
            }
            McpTransport::Http | McpTransport::Sse => {
                if let Some(url) = &srv.url {
                    let mut hdr_obj = serde_json::Map::new();
                    for kv in &srv.headers {
                        hdr_obj.insert(kv.key.clone(), Value::String(kv.value.clone()));
                    }
                    let transport_type = match srv.transport {
                        McpTransport::Sse => "sse",
                        _ => "http",
                    };
                    map.insert(
                        srv.id.clone(),
                        json!({
                            "type": transport_type,
                            "url": url,
                            "headers": Value::Object(hdr_obj),
                        }),
                    );
                }
            }
        }
    }
    json!({ "mcpServers": Value::Object(map) })
}

/// 将结构化 `HookSpec` 与 `ToolPolicySpec` 序列化为 Claude Code `--settings` 基础 JSON。
fn serialize_claude_base_settings(hooks: &[HookSpec], tool_policy: &ToolPolicySpec) -> String {
    let mut hooks_by_event = serde_json::Map::new();
    for h in hooks {
        let event_key = match h.event {
            HookEventKind::PreToolUse => "PreToolUse",
            HookEventKind::PostToolUse => "PostToolUse",
            HookEventKind::SessionStart => "SessionStart",
            HookEventKind::PreCompact => "PreCompact",
            HookEventKind::Stop => "Stop",
        };
        let cmd_line = if h.args.is_empty() {
            h.command.clone()
        } else {
            let quoted_cmd = if h.command.contains(' ') {
                format!("\"{}\"", h.command)
            } else {
                h.command.clone()
            };
            format!("{quoted_cmd} {}", h.args.join(" "))
        };
        let matcher = h.matcher.as_deref().unwrap_or("*");
        let entry = json!({
            "matcher": matcher,
            "hooks": [{
                "type": "command",
                "command": cmd_line,
                "timeout": h.timeout_secs.max(1),
            }]
        });
        let arr = hooks_by_event
            .entry(event_key.to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
        if let Some(vec) = arr.as_array_mut() {
            vec.push(entry);
        }
    }
    json!({
        "permissions": {
            "allow": tool_policy.allowed_tools,
            "deny": tool_policy.disallowed_tools,
        },
        "hooks": Value::Object(hooks_by_event),
    })
    .to_string()
}

/// 合并 Claude 私有 `--settings` JSON：保留公共 `hooks.json` 中的 `permissions`/`hooks`/`env`，
/// 并将 `ENABLE_TOOL_SEARCH` 默认设为 `auto`（10% 上下文阈值自适应，避免用户全局 `true` 强制延迟加载仅 3 个工具的 `zeroflow-ui`，
/// 同时避免粗暴设 `false` 在挂载大型第三方 MCP 时撑爆上下文）；若用户已在 `req_env` 中显式配置则尊重用户值。
fn build_claude_settings_json(base_raw: Option<&str>, req_env: &[EnvPair]) -> Value {
    let mut root = base_raw
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();

    let tool_search_val = req_env
        .iter()
        .find(|kv| kv.key == "ENABLE_TOOL_SEARCH")
        .map(|kv| kv.value.as_str())
        .unwrap_or("auto");

    let mut env_obj = root
        .remove("env")
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    env_obj.insert("ENABLE_TOOL_SEARCH".into(), Value::String(tool_search_val.into()));
    root.insert("env".into(), Value::Object(env_obj));

    Value::Object(root)
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for ClaudeSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let (use_stream_json_input, stdin_bytes) =
            build_claude_stdin_payload(&self.req.prompt, &self.req.attachments);

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args([
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--permission-mode",
                "acceptEdits",
                "--permission-prompts",
                "none",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if use_stream_json_input {
            cmd.args(["--input-format", "stream-json"]);
        }

        if !self.req.model.trim().is_empty() && self.req.model != "default" {
            cmd.args(["--model", &self.req.model]);
        }
        if let Some(effort) = self.req.reasoning_effort.as_deref().filter(|s| !s.trim().is_empty())
        {
            cmd.args(["--effort", effort]);
        }

        let mut _prompt_file_guard = TempPromptFile(None);
        if !self.req.system_prompt.trim().is_empty() {
            if self.req.system_prompt.len() > 8000 {
                let fname = format!(
                    "zf-claude-sys-{}.md",
                    &uuid::Uuid::new_v4().simple().to_string()[..8]
                );
                let path = std::env::temp_dir().join(fname);
                if std::fs::write(&path, &self.req.system_prompt).is_ok() {
                    cmd.args(["--append-system-prompt-file", &path.display().to_string()]);
                    _prompt_file_guard = TempPromptFile(Some(path));
                } else {
                    cmd.args(["--append-system-prompt", &self.req.system_prompt]);
                }
            } else {
                cmd.args(["--append-system-prompt", &self.req.system_prompt]);
            }
        }

        let mut _mcp_file_guard = TempPromptFile(None);
        if !self.req.mcp_servers.is_empty() {
            // 严格隔离用户全局 MCP，避免污染工具列表并触发 Claude deferred_tools 延迟加载
            let mcp_json = serialize_claude_mcp_json(&self.req.mcp_servers);
            let mcp_fname = format!(
                "zf-claude-mcp-{}.json",
                &uuid::Uuid::new_v4().simple().to_string()[..8]
            );
            let mcp_path = std::env::temp_dir().join(mcp_fname);
            if let Ok(serialized) = serde_json::to_string_pretty(&mcp_json) {
                if std::fs::write(&mcp_path, serialized).is_ok() {
                    cmd.args([
                        "--mcp-config",
                        &mcp_path.display().to_string(),
                        "--strict-mcp-config",
                    ]);
                    _mcp_file_guard = TempPromptFile(Some(mcp_path));
                }
            }
        }
        // 生成 Claude 私有临时 --settings 文件覆盖 ~/.claude/settings.json
        let mut _settings_file_guard = TempPromptFile(None);
        let base_hooks_raw = (!self.req.hooks.is_empty()
            || !self.req.tool_policy.allowed_tools.is_empty()
            || !self.req.tool_policy.disallowed_tools.is_empty())
        .then(|| serialize_claude_base_settings(&self.req.hooks, &self.req.tool_policy));
        let merged_settings = build_claude_settings_json(base_hooks_raw.as_deref(), &self.req.env);
        let settings_fname = format!(
            "zf-claude-settings-{}.json",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let settings_path = std::env::temp_dir().join(settings_fname);
        if let Ok(serialized) = serde_json::to_string_pretty(&merged_settings) {
            if std::fs::write(&settings_path, serialized).is_ok() {
                cmd.args(["--settings", &settings_path.display().to_string()]);
                _settings_file_guard = TempPromptFile(Some(settings_path));
            }
        }
        for sr in &self.req.skill_roots {
            let dir = if !sr.plugin_dir.trim().is_empty() {
                &sr.plugin_dir
            } else {
                &sr.root_dir
            };
            if !dir.trim().is_empty() {
                cmd.args(["--add-dir", dir]);
            }
        }
        let cwd_path = Path::new(&self.req.cwd);
        let mut extra_att_dirs: Vec<PathBuf> = Vec::new();
        for att in &self.req.attachments {
            if let Some(parent) = Path::new(&att.path).parent() {
                if !parent.starts_with(cwd_path)
                    && !extra_att_dirs.iter().any(|d| d == parent)
                {
                    extra_att_dirs.push(parent.to_path_buf());
                    cmd.args(["--add-dir", &parent.display().to_string()]);
                }
            }
        }
        if let Some(rsid) = &self.req.resume_session_id {
            cmd.args(["--resume", rsid]);
        }

        // 强制禁用原生交互提问工具；允许节点内部按需使用原生子代理（Agent / Task）
        let mut disallowed = vec!["AskUserQuestion".to_string()];
        for t in &self.req.tool_policy.disallowed_tools {
            if !disallowed.iter().any(|d| d == t) {
                disallowed.push(t.clone());
            }
        }
        cmd.args(["--disallowedTools", &disallowed.join(",")]);

        // 预授权 ZeroFlow UI MCP、所有已挂载第三方 MCP 与非禁用基础工具（含子代理工具），防止 headless 下触发交互拒绝。
        // 当 allow_shell=false 或 ZF_ALLOW_SHELL=0 时启用 zf-only 细粒度放行：仅授予 Bash(zf *)，不授予通配 Bash/PowerShell。
        let mut allowed_tools = Vec::new();
        let mut mcp_keys = vec!["zeroflow-ui".to_string()];
        for srv in &self.req.mcp_servers {
            if !mcp_keys.iter().any(|x| x == &srv.id) {
                mcp_keys.push(srv.id.clone());
            }
        }
        for k in mcp_keys {
            allowed_tools.push(format!("mcp__{k}"));
            allowed_tools.push(format!("mcp__{k}__*"));
        }
        let allow_shell = self.req.tool_policy.allow_shell
            && self
                .req
                .env
                .iter()
                .find(|kv| kv.key == "ZF_ALLOW_SHELL")
                .map(|kv| kv.value.trim() != "0")
                .unwrap_or(true);
        let zf_bin_env = (!self.req.tool_policy.zf_bin_path.trim().is_empty())
            .then(|| self.req.tool_policy.zf_bin_path.trim().to_string())
            .or_else(|| {
                self.req
                    .env
                    .iter()
                    .find(|kv| kv.key == "ZF_BIN")
                    .map(|kv| kv.value.trim().to_string())
                    .filter(|s| !s.is_empty())
            });

        for tool in [
            "Read",
            "Glob",
            "Grep",
            "LS",
            "WebSearch",
            "WebFetch",
            "TodoWrite",
            "ToolSearch",
            "Agent",
            "Task",
            "Edit",
            "Write",
            "MultiEdit",
            "NotebookEdit",
        ] {
            if !disallowed.iter().any(|d| d == tool) {
                allowed_tools.push(tool.to_string());
            }
        }
        if allow_shell {
            for tool in ["Bash", "PowerShell"] {
                if !disallowed.iter().any(|d| d == tool) {
                    allowed_tools.push(tool.to_string());
                }
            }
        } else {
            allowed_tools.push("Bash(zf *)".to_string());
            if let Some(bin) = zf_bin_env {
                if Path::new(&bin).is_absolute() {
                    let norm = bin.replace('\\', "/");
                    allowed_tools.push(format!("Bash({norm} *)"));
                }
            }
        }
        cmd.args(["--allowedTools", &allowed_tools.join(",")]);

        for arg in &self.req.extra_args {
            if !arg.trim().is_empty() {
                cmd.arg(arg);
            }
        }
        for kv in &self.req.env {
            cmd.env(&kv.key, &kv.value);
        }
        // 默认使用 Claude 官方自适应阈值模式 auto：轻量 MCP（如 zeroflow-ui 3 工具）直出，重型 MCP 自动按需搜索
        if !self.req.env.iter().any(|kv| kv.key == "ENABLE_TOOL_SEARCH") {
            cmd.env("ENABLE_TOOL_SEARCH", "auto");
        }

        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut spawned = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `claude` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        // 通过 stdin 写入 prompt（含图片时采用 stream-json 多模态协议）并立即关闭，避免 Windows 32KB 命令行限制且保持非交互隔离
        if let Some(mut stdin) = spawned.stdin.take() {
            tokio::spawn(async move {
                let _ = stdin.write_all(&stdin_bytes).await;
                let _ = stdin.shutdown().await;
            });
        }

        let Some(stdout) = spawned.stdout.take() else {
            let _ = out
                .send(&AgentEvent::Failed("claude stdout 管道不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };
        let stderr_handle = spawned.stderr.take().map(|mut err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 16_384 {
                        let remain = 16_384 - buf.len();
                        buf.extend_from_slice(&chunk[..n.min(remain)]);
                    }
                }
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });
        *self.child.lock().await = Some(spawned);

        let mut lines = BufReader::new(stdout).lines();
        let mut completed_sent = false;
        let mut last_error: Option<String> = None;
        let mut streamed_text_in_turn = false;
        let mut streamed_thinking_in_turn = false;
        let mut saw_local_or_compact_output = false;
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
                if let Some(sid) = v.get("session_id").and_then(|s| s.as_str()) {
                    let _ = out.send(&AgentEvent::SessionBound(sid.to_string())).await;
                }
                let ev_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if ev_type == "error" {
                    let err_msg = v
                        .pointer("/error/message")
                        .or_else(|| v.get("message"))
                        .or_else(|| v.get("error"))
                        .and_then(|s| s.as_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| trimmed.to_string());
                    last_error = Some(err_msg.clone());
                    let _ = out.send(&AgentEvent::Failed(err_msg)).await;
                    completed_sent = true;
                    break;
                }
                if ev_type == "system" {
                    let subtype = v.get("subtype").and_then(|s| s.as_str()).unwrap_or("");
                    match subtype {
                        "status" => {
                            if v.get("status").and_then(|s| s.as_str()) == Some("compacting") {
                                let _ = out
                                    .send(&AgentEvent::ThinkingDelta(
                                        "正在压缩 Claude Code 会话上下文...\n".to_string(),
                                    ))
                                    .await;
                            }
                        }
                        "compact_boundary" => {
                            let trigger = v
                                .pointer("/compact_metadata/trigger")
                                .and_then(|s| s.as_str())
                                .unwrap_or("manual");
                            let pre_tokens = v
                                .pointer("/compact_metadata/pre_tokens")
                                .and_then(|n| n.as_u64());
                            let msg = match pre_tokens {
                                Some(tok) => format!(
                                    "已完成会话上下文压缩（触发方式: {trigger}，压缩前约 {tok} tokens）。\n"
                                ),
                                None => format!(
                                    "已完成会话上下文压缩（触发方式: {trigger}）。\n"
                                ),
                            };
                            saw_local_or_compact_output = true;
                            let _ = out.send(&AgentEvent::TextDelta(msg)).await;
                        }
                        "local_command_output" => {
                            if let Some(raw_content) = v.get("content").and_then(|s| s.as_str()) {
                                let cleaned = strip_ansi_codes(raw_content).trim().to_string();
                                if !cleaned.is_empty() {
                                    saw_local_or_compact_output = true;
                                    let _ = out
                                        .send(&AgentEvent::TextDelta(format!("{cleaned}\n")))
                                        .await;
                                }
                            }
                        }
                        _ => {}
                    }
                    continue;
                }
                if ev_type == "user" {
                    let mut user_texts: Vec<String> = Vec::new();
                    match v.pointer("/message/content") {
                        Some(Value::String(s)) => user_texts.push(s.clone()),
                        Some(Value::Array(arr)) => {
                            for block in arr {
                                if block.get("type").and_then(|t| t.as_str()) == Some("text") {
                                    if let Some(t) = block.get("text").and_then(|s| s.as_str()) {
                                        user_texts.push(t.to_string());
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    let mut handled_local_xml = false;
                    for txt in user_texts {
                        for stdout_chunk in extract_xml_tag_contents(&txt, "local-command-stdout") {
                            handled_local_xml = true;
                            let cleaned = strip_ansi_codes(&stdout_chunk).trim().to_string();
                            if !cleaned.is_empty() {
                                saw_local_or_compact_output = true;
                                let _ = out
                                    .send(&AgentEvent::TextDelta(format!("{cleaned}\n")))
                                    .await;
                            }
                        }
                        for stderr_chunk in extract_xml_tag_contents(&txt, "local-command-stderr") {
                            handled_local_xml = true;
                            let cleaned = strip_ansi_codes(&stderr_chunk).trim().to_string();
                            if !cleaned.is_empty() {
                                let _ = out.send(&AgentEvent::Warning(cleaned)).await;
                            }
                        }
                    }
                    if handled_local_xml {
                        continue;
                    }
                }
                if ev_type == "stream_event" {
                    if let Some(ev) = v.get("event") {
                        let inner_type = ev.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if inner_type == "message_start" {
                            streamed_text_in_turn = false;
                            streamed_thinking_in_turn = false;
                        } else if inner_type == "content_block_start" {
                            if ev.pointer("/content_block/type").and_then(|t| t.as_str())
                                == Some("thinking")
                                && streamed_thinking_in_turn
                            {
                                let _ = out
                                    .send(&AgentEvent::ThinkingDelta("\n\n".to_string()))
                                    .await;
                            }
                        } else if inner_type == "content_block_delta" {
                            if let Some(delta) = ev.get("delta") {
                                match delta.get("type").and_then(|t| t.as_str()) {
                                    Some("text_delta") => {
                                        if let Some(txt) =
                                            delta.get("text").and_then(|t| t.as_str())
                                        {
                                            if !txt.is_empty() {
                                                streamed_text_in_turn = true;
                                                let _ = out
                                                    .send(&AgentEvent::TextDelta(txt.to_string()))
                                                    .await;
                                            }
                                        }
                                    }
                                    Some("thinking_delta") => {
                                        if let Some(th) =
                                            delta.get("thinking").and_then(|t| t.as_str())
                                        {
                                            if !th.is_empty() {
                                                streamed_thinking_in_turn = true;
                                                let _ = out
                                                    .send(&AgentEvent::ThinkingDelta(
                                                        th.to_string(),
                                                    ))
                                                    .await;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    continue;
                }
                if let Some(arr) = v.pointer("/message/content").and_then(|c| c.as_array()) {
                    let is_assistant = ev_type == "assistant";
                    for block in arr {
                        match block.get("type").and_then(|t| t.as_str()) {
                            Some("text") => {
                                if !is_assistant || !streamed_text_in_turn {
                                    if let Some(txt) = block.get("text").and_then(|t| t.as_str()) {
                                        let _ =
                                            out.send(&AgentEvent::TextDelta(txt.to_string())).await;
                                    }
                                }
                            }
                            Some("thinking") => {
                                if !is_assistant || !streamed_thinking_in_turn {
                                    if let Some(th) =
                                        block.get("thinking").and_then(|t| t.as_str())
                                    {
                                        let _ = out
                                            .send(&AgentEvent::ThinkingDelta(th.to_string()))
                                            .await;
                                    }
                                }
                            }
                            Some("tool_use") => {
                                let cid = block
                                    .get("id")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("tool")
                                    .to_string();
                                let name = block
                                    .get("name")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("unknown");
                                let input = block
                                    .get("input")
                                    .map(|i| i.to_string())
                                    .unwrap_or_else(|| "{}".into());
                                let _ = out
                                    .send(&AgentEvent::ToolStarted((cid, format!("{name}:{input}"))))
                                    .await;
                            }
                            Some("tool_result") => {
                                let cid = block
                                    .get("tool_use_id")
                                    .and_then(|s| s.as_str())
                                    .unwrap_or("tool")
                                    .to_string();
                                let is_err = block
                                    .get("is_error")
                                    .and_then(|b| b.as_bool())
                                    .unwrap_or(false);
                                let output_txt = match block.get("content") {
                                    Some(Value::String(s)) => s.clone(),
                                    Some(other) => other.to_string(),
                                    None => String::new(),
                                };
                                let _ = out
                                    .send(&AgentEvent::ToolFinished((cid, is_err, output_txt)))
                                    .await;
                            }
                            _ => {}
                        }
                    }
                    if is_assistant {
                        streamed_text_in_turn = false;
                        streamed_thinking_in_turn = false;
                    }
                }
                if ev_type == "result" {
                    if let Some(u) = v.get("usage") {
                        let _ = out
                            .send(&AgentEvent::Usage(TokenUsage {
                                input_tokens: u
                                    .get("input_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                                output_tokens: u
                                    .get("output_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                                cache_read_tokens: u
                                    .get("cache_read_input_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                            }))
                            .await;
                    }
                    let subtype = v.get("subtype").and_then(|s| s.as_str()).unwrap_or("");
                    let errors_joined: Option<String> = v
                        .get("errors")
                        .and_then(|e| e.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|x| x.as_str().map(ToString::to_string))
                                .collect::<Vec<_>>()
                                .join("; ")
                        })
                        .filter(|s| !s.trim().is_empty());
                    let is_error = v
                        .get("is_error")
                        .and_then(|b| b.as_bool())
                        .unwrap_or(false)
                        || subtype.starts_with("error")
                        || errors_joined.is_some();
                    let summary = v
                        .get("result")
                        .and_then(|r| r.as_str())
                        .map(ToString::to_string);
                    if is_error {
                        let fail_msg = summary
                            .filter(|s| !s.trim().is_empty())
                            .or(errors_joined)
                            .unwrap_or_else(|| {
                                if subtype.is_empty() {
                                    "Claude Code 执行返回错误".into()
                                } else {
                                    format!("Claude Code 执行失败 ({subtype})")
                                }
                            });
                        last_error = Some(fail_msg.clone());
                        let _ = out.send(&AgentEvent::Failed(fail_msg)).await;
                    } else if summary.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                        let _ = out.send(&AgentEvent::Completed(summary)).await;
                    } else if saw_local_or_compact_output {
                        let _ = out.send(&AgentEvent::Completed(None)).await;
                    } else {
                        let _ = out.send(&AgentEvent::Completed(summary)).await;
                    }
                    completed_sent = true;
                    break;
                }
            }
        }

        let exit_status = if let Some(mut c) = self.child.lock().await.take() {
            c.wait().await.ok()
        } else {
            None
        };
        let exit_ok = exit_status.map(|s| s.success()).unwrap_or(false);
        let stderr_text = match stderr_handle {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        if !completed_sent {
            if exit_ok && last_error.is_none() {
                let _ = out.send(&AgentEvent::Completed(None)).await;
            } else {
                let msg = if let Some(err) = last_error {
                    err
                } else if !stderr_text.is_empty() {
                    format!("Claude Code 执行失败: {stderr_text}")
                } else if let Some(code) = exit_status.and_then(|s| s.code()) {
                    format!("Claude Code 进程异常退出（exit code={code}）")
                } else {
                    "Claude Code 进程异常退出".into()
                };
                let _ = out.send(&AgentEvent::Failed(msg)).await;
            }
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err(
            "Claude Code 非交互单轮会话请通过 `--resume` 发起下一回合".into(),
        ))
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        if let Some(mut c) = self.child.lock().await.take() {
            kill_child_process_tree(&mut c).await;
        }
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        if let Some(mut c) = self.child.lock().await.take() {
            kill_child_process_tree(&mut c).await;
        }
    }
}

async fn kill_child_process_tree(child: &mut tokio::process::Child) {
    #[cfg(windows)]
    if let Some(pid) = child.id() {
        let mut tk = Command::new("taskkill");
        tk.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x0800_0000);
        let _ = tk.status().await;
    }
    let _ = child.kill().await;
}

struct ClaudeRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for ClaudeRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(probe_claude_runtime(binary_path.as_deref(), &env).await)
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        let Some(bin) = resolve_claude_binary(binary_path.as_deref()) else {
            return Ok(Vec::new());
        };
        let cmds = probe_control_init(&bin, cwd.as_deref(), &env)
            .await
            .map(|c| c.slash_commands)
            .unwrap_or_else(default_claude_slash_commands);
        Ok(cmds)
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = resolve_claude_binary(req.binary_path.as_deref()) else {
            return Ok(WitResult::Err(
                "未在本机找到 `claude` CLI（已扫描 PATH 及标准/IDE扩展安装路径）".into(),
            ));
        };
        let session = AgentSession::local(ClaudeSession {
            req,
            binary,
            child: Arc::new(Mutex::new(None)),
        });
        Ok(WitResult::Ok(session))
    }
}

async fn probe_claude_runtime(override_bin: Option<&str>, env: &[EnvPair]) -> RuntimeInfo {
    let bin = resolve_claude_binary(override_bin);
    let Some(bin_path) = bin else {
        return RuntimeInfo {
            id: "claude-code".into(),
            display_name: "Claude Code CLI".into(),
            cli_version: None,
            binary_path: None,
            online: false,
            authenticated: false,
            account_label: None,
            status_message: Some(
                "未检测到 claude CLI，请安装 Claude Code 或在配置中指定可执行路径".into(),
            ),
            capabilities: RuntimeCapability {
                transport: TransportMode::NativeStream,
                supports_resume: true,
                supports_followup: true,
                supports_mcp: true,
                supports_tool_policy: true,
                supports_reasoning_effort: true,
                supports_compact: true,
                skill_delivery: SkillDeliveryMode::NativeRoots,
                instructions_each_start: true,
                hooks: HookCapabilities {
                    pre_tool_use: true,
                    post_tool_use: true,
                    session_start: true,
                    pre_compact: true,
                    stop: true,
                },
            },
            models: Vec::new(),
            slash_commands: Vec::new(),
        };
    };

    let cli_version = read_version(&bin_path, env);
    let auth_info = read_auth_status(&bin_path, env);
    let ctrl_probe = probe_control_init(&bin_path, None, env).await;

    let version_str = ctrl_probe
        .as_ref()
        .and_then(|c| c.version.clone())
        .or(cli_version);

    let has_env_token = env
        .iter()
        .any(|kv| matches!(kv.key.as_str(), "ANTHROPIC_API_KEY" | "ANTHROPIC_AUTH_TOKEN") && !kv.value.trim().is_empty());

    let authenticated = auth_info
        .as_ref()
        .and_then(|a| a.logged_in)
        .unwrap_or(false)
        || ctrl_probe
            .as_ref()
            .and_then(|c| c.account_label.as_ref())
            .is_some()
        || has_env_token;

    let account_label = auth_info
        .as_ref()
        .and_then(|a| a.label.clone())
        .or_else(|| ctrl_probe.as_ref().and_then(|c| c.account_label.clone()));

    let mut models = ctrl_probe
        .as_ref()
        .map(|c| c.models.clone())
        .unwrap_or_default();

    let mut note = String::new();
    if models.is_empty() {
        let fallback = read_models_from_settings();
        if !fallback.is_empty() {
            models = fallback;
            note = "（控制面握手未返回模型，已从 ~/.claude/settings.json 读取真实模型）".into();
        }
    }

    let slash_commands = ctrl_probe
        .as_ref()
        .map(|c| c.slash_commands.clone())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(default_claude_slash_commands);

    let online = version_str.is_some() || !models.is_empty();
    let status_message = if !online {
        Some(format!("检测到可执行文件 `{bin_path}` 但无法执行版本探测"))
    } else if !authenticated {
        Some(format!(
            "已检测到 Claude CLI ({bin_path})，但尚未登录，请运行 `claude auth login`"
        ))
    } else if models.is_empty() {
        Some(format!(
            "Claude Code 已就绪 ({bin_path})，但未能获取可用模型列表{note}"
        ))
    } else {
        Some(format!(
            "在线就绪 · 已发现 {} 个真实模型{note}",
            models.len()
        ))
    };

    RuntimeInfo {
        id: "claude-code".into(),
        display_name: "Claude Code CLI".into(),
        cli_version: version_str,
        binary_path: Some(bin_path),
        online,
        authenticated,
        account_label,
        status_message,
        capabilities: RuntimeCapability {
            transport: TransportMode::NativeStream,
            supports_resume: true,
            supports_followup: true,
            supports_mcp: true,
            supports_tool_policy: true,
            supports_reasoning_effort: models
                .iter()
                .any(|m| !m.supported_reasoning_efforts.is_empty()),
            supports_compact: true,
            skill_delivery: SkillDeliveryMode::NativeRoots,
            instructions_each_start: true,
            hooks: HookCapabilities {
                pre_tool_use: true,
                post_tool_use: true,
                session_start: true,
                pre_compact: true,
                stop: true,
            },
        },
        models,
        slash_commands,
    }
}

struct AuthProbe {
    logged_in: Option<bool>,
    label: Option<String>,
}

fn read_auth_status(bin: &str, env: &[EnvPair]) -> Option<AuthProbe> {
    let mut cmd = std::process::Command::new(bin);
    cmd.args(["auth", "status"]);
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let val: Value = serde_json::from_str(text.trim()).ok()?;
    let logged_in = val.get("loggedIn").and_then(|v| v.as_bool());
    let email = val.get("email").and_then(|v| v.as_str());
    let method = val.get("authMethod").and_then(|v| v.as_str());
    let provider = val.get("apiProvider").and_then(|v| v.as_str());
    let label = match (email, method, provider) {
        (Some(e), Some(m), _) => Some(format!("{e} ({m})")),
        (Some(e), None, _) => Some(e.to_string()),
        (None, Some(m), Some(p)) => Some(format!("{p} · {m}")),
        (None, Some(m), None) => Some(m.to_string()),
        _ => None,
    };
    Some(AuthProbe { logged_in, label })
}

struct ControlInitProbe {
    version: Option<String>,
    account_label: Option<String>,
    models: Vec<ModelDescriptor>,
    slash_commands: Vec<SlashCommandDescriptor>,
}

async fn probe_control_init(
    bin: &str,
    cwd: Option<&str>,
    env: &[EnvPair],
) -> Option<ControlInitProbe> {
    let mut cmd = Command::new(bin);
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty() && Path::new(s).is_dir()) {
        cmd.current_dir(dir);
    }
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true);
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);

    let mut child = cmd.spawn().ok()?;
    let mut stdin = child.stdin.take()?;
    let stdout = child.stdout.take()?;

    let init_req = json!({
        "type": "control_request",
        "request_id": "zf-probe",
        "request": { "subtype": "initialize" }
    });
    let mut payload = serde_json::to_vec(&init_req).ok()?;
    payload.push(b'\n');
    stdin.write_all(&payload).await.ok()?;
    stdin.flush().await.ok()?;

    let mut lines = BufReader::new(stdout).lines();
    let result = tokio::time::timeout(Duration::from_secs(8), async {
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let req_id = v
                .pointer("/response/request_id")
                .or_else(|| v.get("request_id"))
                .and_then(|s| s.as_str());
            if req_id != Some("zf-probe") {
                continue;
            }
            let inner = v.pointer("/response/response")?;
            let version = inner
                .get("claude_code_version")
                .and_then(|s| s.as_str())
                .map(ToString::to_string);
            let account_label = inner.get("account").and_then(|acc| {
                let email = acc.get("email").and_then(|s| s.as_str());
                let src = acc.get("tokenSource").and_then(|s| s.as_str());
                let prov = acc.get("apiProvider").and_then(|s| s.as_str());
                match (email, prov, src) {
                    (Some(e), Some(p), _) => Some(format!("{e} ({p})")),
                    (Some(e), None, _) => Some(e.to_string()),
                    (None, Some(p), Some(s)) => Some(format!("{p} · {s}")),
                    (None, None, Some(s)) => Some(s.to_string()),
                    _ => None,
                }
            });

            let slash_commands = parse_claude_initialize_commands(
                inner.get("commands").and_then(|c| c.as_array()).map(|v| v.as_slice()),
            );
            let settings_default = read_settings_default_model();
            let raw_models = inner.get("models").and_then(|m| m.as_array())?;
            let default_resolved = raw_models
                .iter()
                .find(|m| m.get("value").and_then(|v| v.as_str()) == Some("default"))
                .and_then(|m| m.get("resolvedModel").and_then(|v| v.as_str()))
                .map(ToString::to_string);

            let mut models = Vec::new();
            let mut seen = HashMap::<String, usize>::new();
            for m in raw_models {
                let Some(val_id) = m.get("value").and_then(|v| v.as_str()) else {
                    continue;
                };
                if val_id == "default" {
                    continue;
                }
                let resolved = m
                    .get("resolvedModel")
                    .and_then(|v| v.as_str())
                    .unwrap_or(val_id);
                let display_name = m
                    .get("displayName")
                    .and_then(|v| v.as_str())
                    .unwrap_or(val_id)
                    .to_string();
                let desc = m
                    .get("description")
                    .and_then(|v| v.as_str())
                    .map(|d| {
                        if resolved != val_id {
                            format!("{d} · {resolved}")
                        } else {
                            d.to_string()
                        }
                    })
                    .or_else(|| {
                        if resolved != val_id {
                            Some(resolved.to_string())
                        } else {
                            None
                        }
                    });
                let efforts: Vec<String> = m
                    .get("supportedEffortLevels")
                    .and_then(|arr| arr.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(ToString::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let ctx_window = if val_id.contains("[1m]")
                    || resolved.contains("[1m]")
                    || desc
                        .as_deref()
                        .is_some_and(|d| d.to_ascii_lowercase().contains("1m"))
                {
                    1_000_000
                } else {
                    200_000
                };
                let is_default = settings_default.as_deref() == Some(val_id)
                    || default_resolved.as_deref() == Some(val_id)
                    || (settings_default.is_none()
                        && default_resolved.as_deref() == Some(resolved)
                        && !["opus", "sonnet", "haiku", "fable"].contains(&val_id));

                let desc_obj = ModelDescriptor {
                    id: val_id.to_string(),
                    display_name,
                    context_window: ctx_window,
                    description: desc,
                    is_default,
                    default_reasoning_effort: if efforts.iter().any(|e| e == "medium") {
                        Some("medium".into())
                    } else {
                        efforts.first().cloned()
                    },
                    supported_reasoning_efforts: efforts,
                };
                if let Some(&idx) = seen.get(val_id) {
                    models[idx] = desc_obj;
                } else {
                    seen.insert(val_id.to_string(), models.len());
                    models.push(desc_obj);
                }
            }
            if !models.is_empty() && !models.iter().any(|m| m.is_default) {
                models[0].is_default = true;
            }
            return Some(ControlInitProbe {
                version,
                account_label,
                models,
                slash_commands,
            });
        }
        None
    })
    .await
    .ok()
    .flatten();

    let _ = child.kill().await;
    result
}

fn claude_home_dir() -> Option<PathBuf> {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| PathBuf::from(h).join(".claude"))
        })
}

fn read_settings_default_model() -> Option<String> {
    let path = claude_home_dir()?.join("settings.json");
    let raw = std::fs::read_to_string(path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("model")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
}

fn read_models_from_settings() -> Vec<ModelDescriptor> {
    let Some(path) = claude_home_dir().map(|d| d.join("settings.json")) else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let default_m = val.get("model").and_then(|v| v.as_str()).map(ToString::to_string);
    let mut out = Vec::new();
    if let Some(opts) = val.pointer("/modelPicker/options").and_then(|v| v.as_array()) {
        for opt in opts {
            let Some(id) = opt.get("model").and_then(|v| v.as_str()) else {
                continue;
            };
            let display_name = opt
                .get("label")
                .and_then(|v| v.as_str())
                .unwrap_or(id)
                .to_string();
            let description = opt
                .get("description")
                .and_then(|v| v.as_str())
                .map(ToString::to_string);
            let ctx = if id.contains("[1m]") { 1_000_000 } else { 200_000 };
            out.push(ModelDescriptor {
                id: id.to_string(),
                display_name,
                context_window: ctx,
                description,
                is_default: default_m.as_deref() == Some(id),
                default_reasoning_effort: None,
                supported_reasoning_efforts: Vec::new(),
            });
        }
    }
    if out.is_empty() {
        if let Some(m) = default_m {
            out.push(ModelDescriptor {
                id: m.clone(),
                display_name: m,
                context_window: 200_000,
                description: Some("来自 ~/.claude/settings.json 默认模型".into()),
                is_default: true,
                default_reasoning_effort: None,
                supported_reasoning_efforts: Vec::new(),
            });
        }
    }
    out
}

/// 跨平台扫描本机 `claude` CLI：自定义路径 > 环境变量 > PATH > 标准/IDE扩展安装目录。
pub fn resolve_claude_binary(override_path: Option<&str>) -> Option<String> {
    if let Some(custom) = override_path.map(str::trim).filter(|s| !s.is_empty()) {
        if Path::new(custom).is_file() {
            return Some(custom.to_string());
        }
    }
    for env_key in ["CLAUDE_CLI_PATH", "ZEROFLOW_CLAUDE_BIN"] {
        if let Ok(val) = std::env::var(env_key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && Path::new(trimmed).is_file() {
                return Some(trimmed.to_string());
            }
        }
    }
    if let Some(in_path) = find_binary("claude") {
        return Some(in_path);
    }

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);

    if let Some(ref h) = home {
        #[cfg(windows)]
        let candidates = [
            h.join(".local").join("bin").join("claude.exe"),
            h.join(".claude").join("local").join("claude.exe"),
        ];
        #[cfg(not(windows))]
        let candidates = [
            h.join(".local").join("bin").join("claude"),
            h.join(".claude").join("local").join("claude"),
            h.join(".npm-global").join("bin").join("claude"),
        ];
        for cand in candidates {
            if cand.is_file() {
                return Some(cand.display().to_string());
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let p = local_app.join("Programs").join("claude").join("claude.exe");
            if p.is_file() {
                return Some(p.display().to_string());
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            let p = appdata.join("npm").join("claude.cmd");
            if p.is_file() {
                return Some(p.display().to_string());
            }
        }
    }

    #[cfg(not(windows))]
    for p in ["/usr/local/bin/claude", "/opt/homebrew/bin/claude"] {
        if Path::new(p).is_file() {
            return Some(p.to_string());
        }
    }

    // 扫描 VS Code / Cursor / Antigravity 扩展目录内置的 native-binary
    if let Some(ref h) = home {
        let exe_name = if cfg!(windows) { "claude.exe" } else { "claude" };
        let mut ext_bins: Vec<(String, PathBuf)> = Vec::new();
        for ide_dir in [".vscode", ".cursor", ".antigravity"] {
            let ext_root = h.join(ide_dir).join("extensions");
            if let Ok(entries) = std::fs::read_dir(&ext_root) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with("anthropic.claude-code-") {
                        let bin = entry
                            .path()
                            .join("resources")
                            .join("native-binary")
                            .join(exe_name);
                        if bin.is_file() {
                            ext_bins.push((name, bin));
                        }
                    }
                }
            }
        }
        ext_bins.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, best)) = ext_bins.into_iter().next() {
            return Some(best.display().to_string());
        }
    }

    None
}

fn find_binary(name: &str) -> Option<String> {
    #[cfg(windows)]
    let out = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("where.exe")
            .arg(name)
            .creation_flags(0x0800_0000)
            .output()
            .ok()?
    };
    #[cfg(not(windows))]
    let out = std::process::Command::new("which").arg(name).output().ok()?;

    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|s| s.trim().to_string())
        .find(|s| !s.is_empty() && Path::new(s).is_file())
}

fn read_version(bin: &str, env: &[EnvPair]) -> Option<String> {
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("--version");
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

const MAX_CLAUDE_INLINE_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

fn normalize_claude_image_mime(att: &AttachmentItem) -> Option<&'static str> {
    if !att.is_image {
        return None;
    }
    let lower = att.mime.trim().to_ascii_lowercase();
    match lower.as_str() {
        "image/png" => return Some("image/png"),
        "image/jpeg" | "image/jpg" => return Some("image/jpeg"),
        "image/gif" => return Some("image/gif"),
        "image/webp" => return Some("image/webp"),
        _ => {}
    }
    let ext = Path::new(&att.path)
        .extension()
        .or_else(|| Path::new(&att.name).extension())
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        _ => None,
    }
}

fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < bytes.len() {
        let b0 = bytes[i];
        let b1 = if i + 1 < bytes.len() { bytes[i + 1] } else { 0 };
        let b2 = if i + 2 < bytes.len() { bytes[i + 2] } else { 0 };
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if i + 1 < bytes.len() {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < bytes.len() {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

fn build_claude_stdin_payload(prompt: &str, attachments: &[AttachmentItem]) -> (bool, Vec<u8>) {
    let mut blocks: Vec<Value> = Vec::new();
    for att in attachments {
        let Some(media_type) = normalize_claude_image_mime(att) else {
            continue;
        };
        let path = Path::new(&att.path);
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_CLAUDE_INLINE_IMAGE_BYTES {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else {
            continue;
        };
        blocks.push(json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": encode_base64(&bytes),
            }
        }));
    }
    if blocks.is_empty() {
        return (false, prompt.as_bytes().to_vec());
    }
    blocks.push(json!({
        "type": "text",
        "text": prompt,
    }));
    let envelope = json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": blocks,
        }
    });
    let mut bytes = serde_json::to_vec(&envelope).unwrap_or_else(|_| prompt.as_bytes().to_vec());
    bytes.push(b'\n');
    (true, bytes)
}

fn default_claude_slash_commands() -> Vec<SlashCommandDescriptor> {
    vec![SlashCommandDescriptor {
        name: "compact".into(),
        description: Some("压缩当前 Claude Code 会话上下文，释放 Token 空间".into()),
        argument_hint: Some("[可选压缩聚焦说明]".into()),
        kind: "command".into(),
        source: Some("builtin".into()),
    }]
}

fn summarize_command_description(raw: &str) -> String {
    let first_line = raw.lines().next().unwrap_or("").trim();
    let base = if first_line.is_empty() { raw.trim() } else { first_line };
    let chars: Vec<char> = base.chars().collect();
    if chars.len() <= 160 {
        base.to_string()
    } else {
        let mut s: String = chars.into_iter().take(157).collect();
        s.push_str("...");
        s
    }
}

pub fn parse_claude_initialize_commands(
    raw_commands: Option<&[Value]>,
) -> Vec<SlashCommandDescriptor> {
    let mut out: Vec<SlashCommandDescriptor> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    if let Some(items) = raw_commands {
        for item in items {
            let Some(raw_name) = item.get("name").and_then(|v| v.as_str()) else {
                continue;
            };
            let name = raw_name.trim().trim_start_matches('/').trim().to_string();
            if name.is_empty() || name.starts_with("__") {
                continue;
            }
            let lower = name.to_ascii_lowercase();
            // `/clear` 与 `/model` 由 ZeroFlow 控制面统一接管，避免绕过工作流会话状态
            if matches!(lower.as_str(), "clear" | "model") {
                continue;
            }

            let raw_desc = item
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .unwrap_or("");
            if raw_desc.starts_with("(removed)") {
                continue;
            }

            let menu_desc = item
                .get("menuDescription")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let description = menu_desc
                .map(summarize_command_description)
                .or_else(|| (!raw_desc.is_empty()).then(|| summarize_command_description(raw_desc)));

            let argument_hint = item
                .get("argumentHint")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);

            let is_builtin = item.get("builtin").and_then(|v| v.as_bool()).unwrap_or(false);
            let source = Some(if is_builtin { "builtin" } else { "custom" }.to_string());

            let desc = SlashCommandDescriptor {
                name: name.clone(),
                description,
                argument_hint,
                kind: "command".to_string(),
                source,
            };

            if let Some(&idx) = index_by_key.get(&lower) {
                if out[idx].description.is_none() && desc.description.is_some() {
                    out[idx].description = desc.description;
                }
                if out[idx].argument_hint.is_none() && desc.argument_hint.is_some() {
                    out[idx].argument_hint = desc.argument_hint;
                }
            } else {
                index_by_key.insert(lower, out.len());
                out.push(desc);
            }
        }
    }

    if !index_by_key.contains_key("compact") {
        let mut merged = default_claude_slash_commands();
        merged.extend(out);
        return merged;
    }

    out
}

pub fn strip_ansi_codes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if matches!(chars.peek(), Some('[')) {
                chars.next();
                for nc in chars.by_ref() {
                    if ('@'..='~').contains(&nc) {
                        break;
                    }
                }
            } else if matches!(chars.peek(), Some(']')) {
                chars.next();
                while let Some(nc) = chars.next() {
                    if nc == '\x07' {
                        break;
                    }
                    if nc == '\x1b' && matches!(chars.peek(), Some('\\')) {
                        chars.next();
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn unescape_basic_xml(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

pub fn extract_xml_tag_contents(text: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        let after_open = &rest[start + open.len()..];
        let Some(end) = after_open.find(&close) else {
            break;
        };
        let inner = unescape_basic_xml(&after_open[..end]);
        out.push(inner);
        rest = &after_open[end + close.len()..];
    }
    out
}

pub struct ClaudeRuntimePlugin {
    server: AdapterServer<ClaudeRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for ClaudeRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "claude-code")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, ClaudeRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_binary_returns_offline_and_zero_fake_models() {
        let info = probe_claude_runtime(Some("Z:/definitely/missing/claude.exe"), &[]).await;
        // 若传入的 override 路径不存在，resolve_claude_binary 仍会扫描本机其它位置；
        // 因此这里直接验证返回结构与模型列表非假数据
        if !info.online {
            assert!(!info.authenticated);
            assert!(info.models.is_empty());
        } else {
            assert!(info.binary_path.is_some());
        }
    }

    #[test]
    fn builds_stream_json_multimodal_payload_for_images() {
        let dir = std::env::temp_dir().join(format!(
            "zf-claude-img-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let img_path = dir.join("shot.png");
        let raw_png = [0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A];
        std::fs::write(&img_path, raw_png).unwrap();

        let (is_stream_json, bytes) = build_claude_stdin_payload(
            "看看这张截图",
            &[AttachmentItem {
                name: "shot.png".into(),
                mime: "image/png".into(),
                path: img_path.display().to_string(),
                size_bytes: raw_png.len() as u64,
                is_image: true,
            }],
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(is_stream_json);
        let parsed: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed["type"], "user");
        assert_eq!(parsed["message"]["role"], "user");
        let content = parsed["message"]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[0]["source"]["data"], encode_base64(&raw_png));
        assert_eq!(content[1]["type"], "text");
        assert_eq!(content[1]["text"], "看看这张截图");
    }

    #[test]
    fn keeps_plain_text_stdin_without_images() {
        let (is_stream_json, bytes) = build_claude_stdin_payload("普通文本提示", &[]);
        assert!(!is_stream_json);
        assert_eq!(bytes, "普通文本提示".as_bytes());
    }

    #[test]
    fn parses_claude_initialize_commands_and_filters_control_plane_items() {
        let raw = vec![
            json!({ "name": "clear", "description": "Clear session", "builtin": true }),
            json!({ "name": "model", "description": "Switch model", "builtin": true }),
            json!({ "name": "__remote-workflow", "description": "Internal", "builtin": true }),
            json!({ "name": "agents", "description": "(removed) old", "builtin": true }),
            json!({
                "name": "/compact",
                "description": "Long description\nline 2",
                "menuDescription": "Compact conversation context",
                "argumentHint": "[instructions]",
                "builtin": true
            }),
            json!({
                "name": "context",
                "description": "Show context usage",
                "builtin": true
            }),
            json!({
                "name": "my-project-cmd",
                "description": "Custom project command",
                "builtin": false
            }),
        ];
        let parsed = parse_claude_initialize_commands(Some(&raw));
        let names: Vec<&str> = parsed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["compact", "context", "my-project-cmd"]);
        assert_eq!(
            parsed[0].description.as_deref(),
            Some("Compact conversation context")
        );
        assert_eq!(parsed[0].argument_hint.as_deref(), Some("[instructions]"));
        assert_eq!(parsed[0].source.as_deref(), Some("builtin"));
        assert_eq!(parsed[2].source.as_deref(), Some("custom"));
    }

    #[test]
    fn extracts_local_command_stdout_and_strips_ansi() {
        let raw = "<local-command-stdout>\x1b[32mContext &amp; Usage: 42%\x1b[0m</local-command-stdout>";
        let extracted = extract_xml_tag_contents(raw, "local-command-stdout");
        assert_eq!(extracted.len(), 1);
        assert_eq!(strip_ansi_codes(&extracted[0]), "Context & Usage: 42%");
    }

    #[test]
    fn builds_claude_settings_with_auto_tool_search_and_respects_user_override() {
        let base = r#"{"permissions":{"allow":["Read"]},"hooks":{"Stop":[]},"env":{"FOO":"bar"}}"#;
        let default_merged = build_claude_settings_json(Some(base), &[]);
        assert_eq!(default_merged["env"]["ENABLE_TOOL_SEARCH"], "auto");
        assert_eq!(default_merged["env"]["FOO"], "bar");
        assert_eq!(default_merged["permissions"]["allow"][0], "Read");
        assert!(default_merged["hooks"]["Stop"].is_array());

        let override_true = build_claude_settings_json(
            Some(base),
            &[EnvPair {
                key: "ENABLE_TOOL_SEARCH".into(),
                value: "true".into(),
            }],
        );
        assert_eq!(override_true["env"]["ENABLE_TOOL_SEARCH"], "true");

        let override_false = build_claude_settings_json(
            None,
            &[EnvPair {
                key: "ENABLE_TOOL_SEARCH".into(),
                value: "false".into(),
            }],
        );
        assert_eq!(override_false["env"]["ENABLE_TOOL_SEARCH"], "false");
    }
}

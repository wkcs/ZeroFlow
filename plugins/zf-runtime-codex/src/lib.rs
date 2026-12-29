//! Codex App Server Runtime 适配器（`codex app-server` v2 JSON-RPC 2.0 over stdio）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SkillRootSpec, SlashCommandDescriptor,
    TokenUsage, TransportMode,
};
mod materialize;

use crate::materialize::{
    compute_codex_hook_trust_entries, merge_codex_config_toml, render_codex_hooks_json,
    render_codex_mcp_cli_overrides,
};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary, kill_process_tree, read_cli_version,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

/// 当调用方未提供 `stage_dir` 时创建的 `0o700` 兜底临时目录守卫，会话结束或装配失败时自动回收。
struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Codex 单次会话的可测启动装配结果：
/// 通过受管 `CODEX_HOME` Overlay 隔离 `hooks.json` 与预授信 `config.toml`，绝不修改用户真实目录。
pub struct PreparedCodexLaunch {
    /// 隔离后的受管 `CODEX_HOME` Overlay 守卫（声明在 `_fallback_stage` 之前，确保先无跟随清理 Overlay 再删父目录）
    pub overlay: OverlayGuard,
    /// 传给 `codex` CLI 位于 `app-server` 之前的全局参数（`-c mcp_servers.*` 与 `req.extra_args`）
    pub cli_args: Vec<String>,
    /// 注入到子进程的环境变量列表（大小写无关去重，强制包含 `CODEX_HOME`、`ZF_RUNTIME=codex` 与 `ZF_MCP_TOKEN_*`）
    pub env: Vec<(String, String)>,
    /// 仅当 `req.stage_dir` 为空时由内部创建的 `0o700` 兜底临时目录守卫
    _fallback_stage: FallbackStageGuard,
}

/// 跨运行时交接时由编排器写入 `<stage_dir>/handoff-inject-items.json` 的结构化注入载荷。
#[derive(Debug, Clone)]
struct CodexHandoffInjectFile {
    items: Vec<Value>,
    user_prompt: String,
    fallback_prompt: String,
}

/// 读取 `<stage_dir>/handoff-inject-items.json`（缺失、非法或条目为空时返回 `None`）。
fn load_codex_handoff_inject_file(stage_dir: &str) -> Option<CodexHandoffInjectFile> {
    let dir = stage_dir.trim();
    if dir.is_empty() {
        return None;
    }
    let path = Path::new(dir).join("handoff-inject-items.json");
    let raw = std::fs::read_to_string(&path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    let items = val.get("items")?.as_array()?.clone();
    if items.is_empty() {
        return None;
    }
    let user_prompt = val
        .get("user_prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let fallback_prompt = val
        .get("fallback_prompt")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    Some(CodexHandoffInjectFile {
        items,
        user_prompt,
        fallback_prompt,
    })
}

/// 生成诚实的 OpenAI Codex 运行时能力声明（已落地受管 Overlay + Trust Hash + `skills/extraRoots/set`）。
pub fn codex_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::AppServer,
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: true,
        skill_delivery: SkillDeliveryMode::NativeRoots,
        instructions_each_start: false,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: true,
        },
    }
}

/// 大小写无关地写入或覆盖环境变量键值对，防止跨平台大小写重复导致子进程读取旧值。
fn upsert_env_case_insensitive(env: &mut Vec<(String, String)>, key: String, value: String) {
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    env.push((key, value));
}

/// 解析用户真实 `CODEX_HOME` 源目录（只读继承认证与配置）：
/// 显式参数 > `req.env` 中的 `CODEX_HOME` > 进程 `CODEX_HOME` > `~/.codex`。
fn resolve_user_codex_home(req: &ExecRequest, explicit_home: Option<PathBuf>) -> Option<PathBuf> {
    explicit_home
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| codex_home_dir(&req.env))
}

/// 从用户原 `config.toml` 中只读提取已有 `[mcp_servers]` 的键名列表，用于非 priority MCP 同名避让。
fn extract_existing_codex_mcp_keys(
    user_config_raw: Option<&str>,
) -> std::result::Result<Vec<String>, String> {
    let Some(raw) = user_config_raw.filter(|s| !s.trim().is_empty()) else {
        return Ok(Vec::new());
    };
    let parsed: toml::Value =
        toml::from_str(raw).map_err(|e| format!("解析用户 Codex config.toml 失败: {e}"))?;
    let mut keys = Vec::new();
    if let Some(tbl) = parsed.get("mcp_servers").and_then(|v| v.as_table()) {
        for k in tbl.keys() {
            if !keys.iter().any(|existing| existing == k) {
                keys.push(k.clone());
            }
            let sanitized = zf_contracts::sanitize_mcp_runtime_key(k);
            if !keys.iter().any(|existing| existing == &sanitized) {
                keys.push(sanitized);
            }
        }
    }
    Ok(keys)
}

/// 准备受管 `CODEX_HOME` Overlay、自动预授信 Hook Trust Hash、`-c mcp_servers.*` 参数与隔离环境变量。
/// 任何步骤失败直接返回 `Err`，绝不降级修改用户真实 `CODEX_HOME` / `~/.codex`。
pub fn prepare_codex_overlay_and_args(
    req: &ExecRequest,
    user_codex_home: Option<PathBuf>,
) -> std::result::Result<PreparedCodexLaunch, String> {
    let source_dir = resolve_user_codex_home(req, user_codex_home);

    let raw_stage = req.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Codex stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-codex-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Codex 兜底临时目录 `{}` 失败: {e}", dir.display()))?;
        // 立即由 RAII 守卫托管，确保后续任一装配步骤报错提前返回时自动清理临时目录
        let guard = FallbackStageGuard(Some(dir.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("设置 Codex 兜底临时目录 `{}` 权限 0700 失败: {e}", dir.display()))?;
        }
        (dir, guard)
    };

    let overlay_dir = stage_dir.join("overlay-codex");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir: source_dir.clone(),
        overlay_dir,
        exclude_entries: vec!["hooks.json".into(), "config.toml".into()],
        windows_copy_allowlist: vec!["auth.json".into(), "credentials.json".into()],
    })
    .map_err(|e| format!("准备 Codex 受管 Overlay 目录失败: {e}"))?;

    // 只读读取用户真实 config.toml（绝不写回源目录）
    let user_config_raw = if let Some(src) = source_dir.as_ref() {
        let cfg_path = src.join("config.toml");
        match std::fs::read_to_string(&cfg_path) {
            Ok(content) => Some(content),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(format!(
                    "只读读取用户 Codex 配置 `{}` 失败: {e}",
                    cfg_path.display()
                ));
            }
        }
    } else {
        None
    };

    let existing_user_mcp_keys = extract_existing_codex_mcp_keys(user_config_raw.as_deref())?;
    let (mut cli_args, mcp_token_env) =
        render_codex_mcp_cli_overrides(&req.mcp_servers, &existing_user_mcp_keys);
    for arg in &req.extra_args {
        if !arg.trim().is_empty() {
            cli_args.push(arg.clone());
        }
    }

    // 渲染并原子写入 0600 Overlay hooks.json，随后基于规范化绝对路径计算 Trust Hash 写入 config.toml
    let hooks_json = render_codex_hooks_json(&req.hooks);
    let hooks_bytes = serde_json::to_string_pretty(&hooks_json)
        .map_err(|e| format!("序列化 Codex Overlay hooks.json 失败: {e}"))?;
    let written_hooks = overlay
        .write_atomic_0600("hooks.json", hooks_bytes.as_bytes())
        .map_err(|e| format!("写入 Codex Overlay hooks.json 失败: {e}"))?;
    let canonical_hooks_path = std::fs::canonicalize(&written_hooks).unwrap_or(written_hooks);

    let trust_entries = compute_codex_hook_trust_entries(&canonical_hooks_path, &req.hooks);
    let merged_config = merge_codex_config_toml(user_config_raw.as_deref(), &trust_entries)
        .map_err(|e| format!("合并 Codex Overlay config.toml 失败: {e}"))?;
    overlay
        .write_atomic_0600("config.toml", merged_config.as_bytes())
        .map_err(|e| format!("写入 Codex Overlay config.toml 失败: {e}"))?;

    // 环境变量大小写无关去重，并强制注入 CODEX_HOME、ZF_RUNTIME、ZF_ALLOW_SHELL 兜底与 MCP Bearer Token 变量
    let mut env: Vec<(String, String)> = Vec::with_capacity(req.env.len() + mcp_token_env.len() + 3);
    for kv in &req.env {
        upsert_env_case_insensitive(&mut env, kv.key.clone(), kv.value.clone());
    }
    upsert_env_case_insensitive(
        &mut env,
        "CODEX_HOME".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "codex".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "codex-nested".into());
    if !req.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !env.iter().any(|(k, _)| k.eq_ignore_ascii_case("ZF_ALLOW_SHELL")) {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
    }
    for (k, v) in mcp_token_env {
        upsert_env_case_insensitive(&mut env, k, v);
    }

    Ok(PreparedCodexLaunch {
        overlay,
        cli_args,
        env,
        _fallback_stage: fallback_guard,
    })
}

/// 提取去重且非空的平铺 Skill 根目录列表，供 `skills/extraRoots/set` RPC 使用。
fn collect_codex_skill_extra_roots(skill_roots: &[SkillRootSpec]) -> Vec<String> {
    let mut out = Vec::new();
    for sr in skill_roots {
        let dir = sr.root_dir.trim();
        if !dir.is_empty() && !out.iter().any(|existing: &String| existing == dir) {
            out.push(dir.to_string());
        }
    }
    out
}

/// 根据 `ExecRequest` 与 `tool_policy` 构造 `thread/start` 或 `thread/resume` 方法名与参数。
fn build_codex_thread_request(req: &ExecRequest) -> (&'static str, Value) {
    let sandbox = if req.tool_policy.allow_file_write {
        "workspace-write"
    } else {
        "read-only"
    };
    let (method_name, mut params) = if let Some(rsid) = &req.resume_session_id {
        let mut p = json!({
            "threadId": rsid,
            "cwd": req.cwd,
            "approvalPolicy": "never",
            "sandbox": sandbox
        });
        if !req.system_prompt.trim().is_empty() {
            p["developerInstructions"] = json!(req.system_prompt);
        }
        ("thread/resume", p)
    } else {
        (
            "thread/start",
            json!({
                "cwd": req.cwd,
                "approvalPolicy": "never",
                "sandbox": sandbox,
                "developerInstructions": req.system_prompt
            }),
        )
    };
    if !req.model.trim().is_empty() {
        params["model"] = json!(req.model);
    }
    (method_name, params)
}

/// 根据 `ExecRequest` 与 `tool_policy` 构造 `turn/start` 请求参数。
fn build_codex_turn_params(
    req: &ExecRequest,
    thread_id: &str,
    input_items: Vec<Value>,
) -> Value {
    let sandbox_policy = if req.tool_policy.allow_file_write {
        json!({
            "type": "workspaceWrite",
            "writableRoots": [req.cwd]
        })
    } else {
        json!({
            "type": "readOnly"
        })
    };
    let mut turn_params = json!({
        "threadId": thread_id,
        "cwd": req.cwd,
        "approvalPolicy": "never",
        "sandboxPolicy": sandbox_policy,
        "input": input_items
    });
    if !req.model.trim().is_empty() {
        turn_params["model"] = json!(req.model);
    }
    if let Some(eff) = req
        .reasoning_effort
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        turn_params["effort"] = json!(eff);
    }
    turn_params
}

struct CodexSession {
    req: ExecRequest,
    binary: String,
    next_id: AtomicU64,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    thread_id: Arc<Mutex<Option<String>>>,
    turn_id: Arc<Mutex<Option<String>>>,
    /// 等待 `turn/steer` RPC 回执的通道表，隔离 steer 失败而不误杀主会话
    pending_steers: Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<(), String>>>>>,
}

impl CodexSession {
    fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    async fn send_rpc(&self, payload: &Value) -> std::result::Result<(), String> {
        let mut guard = self.stdin.lock().await;
        let Some(stdin) = guard.as_mut() else {
            return Err("codex stdin 已关闭".into());
        };
        let mut bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        stdin.write_all(&bytes).await.map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CodexSlashAction {
    Compact,
    Review { instructions: Option<String> },
    NormalTurn,
}

fn parse_codex_slash_action(prompt: &str, has_attachments: bool) -> CodexSlashAction {
    if has_attachments {
        return CodexSlashAction::NormalTurn;
    }
    let trimmed = prompt.trim();
    if !trimmed.starts_with('/') {
        return CodexSlashAction::NormalTurn;
    }
    let mut parts = trimmed.splitn(2, char::is_whitespace);
    let head = parts.next().unwrap_or("").to_ascii_lowercase();
    let rest = parts.next().map(str::trim).filter(|s| !s.is_empty());
    match head.as_str() {
        "/compact" => CodexSlashAction::Compact,
        "/review" => CodexSlashAction::Review {
            instructions: rest.map(ToString::to_string),
        },
        _ => CodexSlashAction::NormalTurn,
    }
}

fn rewrite_codex_skill_tokens(prompt: &str) -> String {
    let mut out = String::with_capacity(prompt.len());
    let mut i = 0;
    let bytes = prompt.as_bytes();
    while i < bytes.len() {
        let at_word_start = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if at_word_start && prompt[i..].starts_with("/skill:") {
            let after_prefix = &prompt[i + "/skill:".len()..];
            let name_len = after_prefix
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
                .count();
            if name_len > 0 {
                out.push('$');
                out.push_str(&after_prefix[..name_len]);
                i += "/skill:".len() + name_len;
                continue;
            }
        }
        let ch = prompt[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn default_codex_slash_commands() -> Vec<SlashCommandDescriptor> {
    vec![
        SlashCommandDescriptor {
            name: "compact".into(),
            description: Some("压缩当前 Codex 会话上下文（thread/compact/start）".into()),
            argument_hint: None,
            kind: "command".into(),
            source: Some("builtin".into()),
        },
        SlashCommandDescriptor {
            name: "review".into(),
            description: Some("发起 Codex 原生代码审查（review/start）".into()),
            argument_hint: Some("[自定义审查要求，留空则审查未提交变更]".into()),
            kind: "command".into(),
            source: Some("builtin".into()),
        },
    ]
}

fn parse_codex_skills_list(val: &Value) -> Vec<SlashCommandDescriptor> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let Some(data) = val.pointer("/result/data").and_then(|d| d.as_array()) else {
        return out;
    };
    for entry in data {
        let Some(skills) = entry.get("skills").and_then(|s| s.as_array()) else {
            continue;
        };
        for sk in skills {
            if sk.get("enabled").and_then(|b| b.as_bool()) == Some(false) {
                continue;
            }
            let Some(name) = sk.get("name").and_then(|v| v.as_str()).map(str::trim) else {
                continue;
            };
            if name.is_empty() || !seen.insert(name.to_ascii_lowercase()) {
                continue;
            }
            let short_desc = sk
                .pointer("/interface/shortDescription")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let desc = short_desc
                .or_else(|| {
                    sk.get("description")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .map(ToString::to_string);
            let scope = sk
                .get("scope")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            out.push(SlashCommandDescriptor {
                name: name.to_string(),
                description: desc,
                argument_hint: None,
                kind: "skill".to_string(),
                source: scope,
            });
        }
    }
    out
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for CodexSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        let slash_action =
            parse_codex_slash_action(&self.req.prompt, !self.req.attachments.is_empty());
        if matches!(slash_action, CodexSlashAction::Compact)
            && self.req.resume_session_id.is_none()
        {
            let _ = out
                .send(&AgentEvent::Failed(
                    "当前 Codex 会话尚未建立历史线程，无需执行 /compact".into(),
                ))
                .await;
            let _ = out.end();
            return Ok(());
        }

        // 在本地构造受管 CODEX_HOME Overlay（持有守卫直至会话完全退出，绝不触碰用户真实 ~/.codex）
        let prepared = match prepare_codex_overlay_and_args(&self.req, None) {
            Ok(p) => p,
            Err(err) => {
                let _ = out.send(&AgentEvent::Failed(err)).await;
                let _ = out.end();
                return Ok(());
            }
        };

        let mut cmd = Command::new(&self.binary);
        cmd.args(&prepared.cli_args)
            .arg("app-server")
            .current_dir(&self.req.cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &prepared.env {
            cmd.env(k, v);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `codex app-server` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr_handle = child.stderr.take().map(|mut err| {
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
        *self.stdin.lock().await = stdin;
        *self.child.lock().await = Some(child);

        let Some(stdout) = stdout else {
            let _ = self.stdin.lock().await.take();
            if let Some(mut c) = self.child.lock().await.take() {
                kill_process_tree(&mut c).await;
            }
            let _ = out
                .send(&AgentEvent::Failed("codex app-server stdout 不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };

        // 1. 先发送 `initialize` 握手，等服务端响应后再发 `initialized` + 可选 `skills/extraRoots/set` + `thread/start|resume`
        let init_id = self.alloc_id();
        if let Err(e) = self
            .send_rpc(&json!({
                "jsonrpc": "2.0",
                "id": init_id,
                "method": "initialize",
                "params": {
                    "clientInfo": {
                        "name": "zeroflow",
                        "title": "ZeroFlow Desktop",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "capabilities": { "experimentalApi": true }
                }
            }))
            .await
        {
            let _ = self.stdin.lock().await.take();
            if let Some(mut c) = self.child.lock().await.take() {
                kill_process_tree(&mut c).await;
            }
            let _ = out.send(&AgentEvent::Failed(e)).await;
            let _ = out.end();
            return Ok(());
        }

        let extra_skill_roots = collect_codex_skill_extra_roots(&self.req.skill_roots);
        let handoff_inject = load_codex_handoff_inject_file(&self.req.stage_dir);
        let mut lines = BufReader::new(stdout).lines();
        let mut extra_roots_req_id: Option<u64> = None;
        let mut thread_req_id: Option<u64> = None;
        let mut inject_req_id: Option<u64> = None;
        let mut active_thread_id: Option<String> = None;
        let mut turn_req_id: Option<u64> = None;
        let mut turn_started = false;
        let mut terminal_sent = false;
        let mut last_error: Option<String> = None;
        let mut streamed_agent_text = false;

        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };

            // A) 处理 Client -> Server 请求的响应
            if msg.get("method").is_none() && msg.get("id").is_some() {
                let resp_id = msg.get("id").and_then(|v| v.as_u64());

                // 优先处理 `turn/steer` 响应：无论成功或失败均只回传给对应调用方，绝不中止主会话
                if let Some(rid) = resp_id {
                    if let Some(tx) = self.pending_steers.lock().await.remove(&rid) {
                        // 优先处理 `thread/inject_items` 响应：不支持时优雅降级为内联交接前导，绝不中断会话
                if inject_req_id.is_some() && resp_id == inject_req_id {
                    inject_req_id = None;
                    let inject_failed = msg.get("error").is_some_and(|e| !e.is_null());
                    if inject_failed {
                        let _ = out
                            .send(&AgentEvent::CapabilityDegraded(
                                "codex_thread_inject_items_unsupported".into(),
                            ))
                            .await;
                    }
                    if let (Some(tid), Some(hf)) =
                        (active_thread_id.as_deref(), handoff_inject.as_ref())
                    {
                        let chosen_prompt = if inject_failed {
                            if hf.fallback_prompt.is_empty() {
                                self.req.prompt.as_str()
                            } else {
                                hf.fallback_prompt.as_str()
                            }
                        } else {
                            hf.user_prompt.as_str()
                        };
                        let rewritten = rewrite_codex_skill_tokens(chosen_prompt);
                        let input_items =
                            build_codex_user_inputs(&rewritten, &self.req.attachments);
                        let turn_params = build_codex_turn_params(&self.req, tid, input_items);
                        let tid_req = self.alloc_id();
                        turn_req_id = Some(tid_req);
                        let _ = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": tid_req,
                                "method": "turn/start",
                                "params": turn_params
                            }))
                            .await;
                        turn_started = true;
                    }
                    continue;
                }

                if let Some(err) = msg.get("error").filter(|e| !e.is_null()) {
                            let err_msg = err
                                .get("message")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Codex 拒绝运行中追加消息")
                                .to_string();
                            let _ = tx.send(Err(err_msg));
                        } else {
                            let _ = tx.send(Ok(()));
                        }
                        continue;
                    }
                }

                // 优先处理 `skills/extraRoots/set` 响应：若旧版 Codex CLI 不支持，则显式降级并继续启动会话
                if extra_roots_req_id.is_some() && resp_id == extra_roots_req_id {
                    extra_roots_req_id = None;
                    if msg.get("error").is_some_and(|e| !e.is_null()) {
                        let _ = out
                            .send(&AgentEvent::CapabilityDegraded(
                                "codex_skills_extra_roots_unsupported".into(),
                            ))
                            .await;
                    }
                    let req_id = self.alloc_id();
                    thread_req_id = Some(req_id);
                    let (method_name, thread_params) = build_codex_thread_request(&self.req);
                    if let Err(e) = self
                        .send_rpc(&json!({
                            "jsonrpc": "2.0",
                            "id": req_id,
                            "method": method_name,
                            "params": thread_params
                        }))
                        .await
                    {
                        let _ = out.send(&AgentEvent::Failed(e)).await;
                        terminal_sent = true;
                        break;
                    }
                    continue;
                }

                // 优先处理 `thread/inject_items` 响应：不支持时优雅降级为内联交接前导，绝不中断会话
                if inject_req_id.is_some() && resp_id == inject_req_id {
                    inject_req_id = None;
                    let inject_failed = msg.get("error").is_some_and(|e| !e.is_null());
                    if inject_failed {
                        let _ = out
                            .send(&AgentEvent::CapabilityDegraded(
                                "codex_thread_inject_items_unsupported".into(),
                            ))
                            .await;
                    }
                    if let (Some(tid), Some(hf)) =
                        (active_thread_id.as_deref(), handoff_inject.as_ref())
                    {
                        let chosen_prompt = if inject_failed {
                            if hf.fallback_prompt.is_empty() {
                                self.req.prompt.as_str()
                            } else {
                                hf.fallback_prompt.as_str()
                            }
                        } else {
                            hf.user_prompt.as_str()
                        };
                        let rewritten = rewrite_codex_skill_tokens(chosen_prompt);
                        let input_items =
                            build_codex_user_inputs(&rewritten, &self.req.attachments);
                        let turn_params = build_codex_turn_params(&self.req, tid, input_items);
                        let tid_req = self.alloc_id();
                        turn_req_id = Some(tid_req);
                        let _ = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": tid_req,
                                "method": "turn/start",
                                "params": turn_params
                            }))
                            .await;
                        turn_started = true;
                    }
                    continue;
                }

                if let Some(err) = msg.get("error").filter(|e| !e.is_null()) {
                    let err_msg = err
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("codex RPC 错误");
                    let _ = out.send(&AgentEvent::Failed(err_msg.to_string())).await;
                    terminal_sent = true;
                    break;
                }

                if resp_id == Some(init_id) {
                    let _ = self
                        .send_rpc(&json!({
                            "jsonrpc": "2.0",
                            "method": "initialized",
                            "params": {}
                        }))
                        .await;

                    if !extra_skill_roots.is_empty() {
                        let er_id = self.alloc_id();
                        extra_roots_req_id = Some(er_id);
                        if let Err(e) = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": er_id,
                                "method": "skills/extraRoots/set",
                                "params": { "roots": extra_skill_roots }
                            }))
                            .await
                        {
                            let _ = out.send(&AgentEvent::Failed(e)).await;
                            terminal_sent = true;
                            break;
                        }
                    } else {
                        let req_id = self.alloc_id();
                        thread_req_id = Some(req_id);
                        let (method_name, thread_params) = build_codex_thread_request(&self.req);
                        if let Err(e) = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "method": method_name,
                                "params": thread_params
                            }))
                            .await
                        {
                            let _ = out.send(&AgentEvent::Failed(e)).await;
                            terminal_sent = true;
                            break;
                        }
                    }
                } else if resp_id == thread_req_id && !turn_started {
                    if let Some(tid) = msg
                        .pointer("/result/thread/id")
                        .or_else(|| msg.pointer("/result/threadId"))
                        .and_then(|v| v.as_str())
                    {
                        *self.thread_id.lock().await = Some(tid.to_string());
                        active_thread_id = Some(tid.to_string());
                        let _ = out.send(&AgentEvent::SessionBound(tid.to_string())).await;
                        match &slash_action {
                            CodexSlashAction::Compact => {
                                let tid_req = self.alloc_id();
                                turn_req_id = Some(tid_req);
                                let _ = self
                                    .send_rpc(&json!({
                                        "jsonrpc": "2.0",
                                        "id": tid_req,
                                        "method": "thread/compact/start",
                                        "params": { "threadId": tid }
                                    }))
                                    .await;
                                turn_started = true;
                            }
                            CodexSlashAction::Review { instructions } => {
                                let tid_req = self.alloc_id();
                                turn_req_id = Some(tid_req);
                                let target = match instructions {
                                    Some(inst) => json!({
                                        "type": "custom",
                                        "instructions": inst
                                    }),
                                    None => json!({
                                        "type": "uncommittedChanges"
                                    }),
                                };
                                let _ = self
                                    .send_rpc(&json!({
                                        "jsonrpc": "2.0",
                                        "id": tid_req,
                                        "method": "review/start",
                                        "params": {
                                            "threadId": tid,
                                            "target": target,
                                            "delivery": "inline"
                                        }
                                    }))
                                    .await;
                                turn_started = true;
                            }
                            CodexSlashAction::NormalTurn => {
                                if let Some(hf) = handoff_inject.as_ref() {
                                    let inj_id = self.alloc_id();
                                    inject_req_id = Some(inj_id);
                                    if let Err(e) = self
                                        .send_rpc(&json!({
                                            "jsonrpc": "2.0",
                                            "id": inj_id,
                                            "method": "thread/inject_items",
                                            "params": {
                                                "threadId": tid,
                                                "items": hf.items
                                            }
                                        }))
                                        .await
                                    {
                                        let _ = out.send(&AgentEvent::Failed(e)).await;
                                        terminal_sent = true;
                                        break;
                                    }
                                } else {
                                    let tid_req = self.alloc_id();
                                    turn_req_id = Some(tid_req);
                                    let rewritten = rewrite_codex_skill_tokens(&self.req.prompt);
                                    let input_items =
                                        build_codex_user_inputs(&rewritten, &self.req.attachments);
                                    let turn_params =
                                        build_codex_turn_params(&self.req, tid, input_items);
                                    let _ = self
                                        .send_rpc(&json!({
                                            "jsonrpc": "2.0",
                                            "id": tid_req,
                                            "method": "turn/start",
                                            "params": turn_params
                                        }))
                                        .await;
                                    turn_started = true;
                                }
                            }
                        }
                    }
                } else if resp_id == turn_req_id {
                    if let Some(turn_id) = msg
                        .pointer("/result/turn/id")
                        .or_else(|| msg.pointer("/result/turnId"))
                        .and_then(|v| v.as_str())
                    {
                        *self.turn_id.lock().await = Some(turn_id.to_string());
                    }
                }
                continue;
            }

            let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            match method {
                "turn/started" => {
                    if let Some(tid) = params.pointer("/turn/id").and_then(|v| v.as_str()) {
                        *self.turn_id.lock().await = Some(tid.to_string());
                    }
                }
                "item/agentMessage/delta" => {
                    if let Some(d) = params.get("delta").and_then(|v| v.as_str()) {
                        if !d.is_empty() {
                            streamed_agent_text = true;
                        }
                        let _ = out.send(&AgentEvent::TextDelta(d.to_string())).await;
                    }
                }
                "item/reasoning/summaryTextDelta" | "item/reasoning/textDelta" => {
                    if let Some(d) = params.get("delta").and_then(|v| v.as_str()) {
                        let _ = out.send(&AgentEvent::ThinkingDelta(d.to_string())).await;
                    }
                }
                "item/started" => {
                    let cid = params
                        .pointer("/item/id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("item")
                        .to_string();
                    let kind = params
                        .pointer("/item/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool");
                    if kind == "contextCompaction" {
                        let _ = out
                            .send(&AgentEvent::ToolStarted((
                                cid,
                                "context_compaction:正在压缩 Codex 会话上下文...".into(),
                            )))
                            .await;
                    } else if is_codex_file_change_kind(kind) {
                        if let Some(item) = params.get("item") {
                            let spec = extract_codex_file_change_spec(item)
                                .unwrap_or_else(|| "file_change".to_string());
                            let _ = out.send(&AgentEvent::ToolStarted((cid, spec))).await;
                        }
                    } else if kind != "agentMessage" && kind != "reasoning" && kind != "userMessage"
                    {
                        if let Some(item) = params.get("item") {
                            let detail = extract_codex_item_spec(kind, item);
                            let _ = out.send(&AgentEvent::ToolStarted((cid, detail))).await;
                        }
                    }
                }
                "item/completed" => {
                    let cid = params
                        .pointer("/item/id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("item")
                        .to_string();
                    let kind = params
                        .pointer("/item/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool");
                    if kind == "contextCompaction" {
                        let _ = out
                            .send(&AgentEvent::ToolFinished((
                                cid,
                                false,
                                "已完成上下文压缩".into(),
                            )))
                            .await;
                        if !streamed_agent_text {
                            streamed_agent_text = true;
                            let _ = out
                                .send(&AgentEvent::TextDelta(
                                    "Codex 会话上下文已压缩完成。\n".into(),
                                ))
                                .await;
                        }
                    } else if kind == "exitedReviewMode" {
                        if !streamed_agent_text {
                            if let Some(review_txt) = params
                                .pointer("/item/review")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.trim().is_empty())
                            {
                                streamed_agent_text = true;
                                let _ = out
                                    .send(&AgentEvent::TextDelta(review_txt.to_string()))
                                    .await;
                            }
                        }
                    } else if is_codex_file_change_kind(kind) {
                        let status_s = params
                            .pointer("/item/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("completed");
                        let is_err = status_s == "failed" || status_s == "declined";
                        let output = params
                            .get("item")
                            .and_then(extract_codex_file_change_output)
                            .unwrap_or_else(|| status_s.to_string());
                        let _ = out
                            .send(&AgentEvent::ToolFinished((cid, is_err, output)))
                            .await;
                    } else if kind != "agentMessage" && kind != "reasoning" && kind != "userMessage"
                    {
                        let status_s = params
                            .pointer("/item/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("completed");
                        let has_err_field = params
                            .pointer("/item/error")
                            .is_some_and(|v| !v.is_null());
                        let is_err = status_s == "failed" || status_s == "declined" || has_err_field;
                        let output = params
                            .get("item")
                            .map(|item| extract_codex_item_output(kind, item, status_s))
                            .unwrap_or_else(|| status_s.to_string());
                        let _ = out
                            .send(&AgentEvent::ToolFinished((cid, is_err, output)))
                            .await;
                    }
                }
                "thread/tokenUsage/updated" => {
                    let in_t = params
                        .pointer("/tokenUsage/last/inputTokens")
                        .or_else(|| params.pointer("/tokenUsage/total/inputTokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let out_t = params
                        .pointer("/tokenUsage/last/outputTokens")
                        .or_else(|| params.pointer("/tokenUsage/total/outputTokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let cached = params
                        .pointer("/tokenUsage/last/cachedInputTokens")
                        .or_else(|| params.pointer("/tokenUsage/total/cachedInputTokens"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let _ = out
                        .send(&AgentEvent::Usage(TokenUsage {
                            input_tokens: in_t,
                            output_tokens: out_t,
                            cache_read_tokens: cached,
                        }))
                        .await;
                }
                // 截获 Codex 原生 requestApproval：透出具体动作并拒绝绕过 ZeroFlow 审批中心的直接交互
                m if m.ends_with("requestApproval") => {
                    let detail = params
                        .get("command")
                        .or_else(|| params.get("reason"))
                        .or_else(|| params.get("action"))
                        .and_then(|v| v.as_str())
                        .unwrap_or(m);
                    let _ = out
                        .send(&AgentEvent::Warning(format!(
                            "拦截 Codex 原生审批请求（{detail}）；请通过 `zf_permission_request` 或 `zf_ask` 上报审批中心"
                        )))
                        .await;
                    if let Some(req_id) = msg.get("id").cloned() {
                        let _ = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": { "decision": "decline" }
                            }))
                            .await;
                    }
                }
                "turn/completed" => {
                    // 回合结束后立即清空 turn_id，避免后续 send_followup 向已结束回合发送无效 steer
                    *self.turn_id.lock().await = None;
                    let status_s = params
                        .pointer("/turn/status")
                        .and_then(|v| v.as_str())
                        .unwrap_or("completed");
                    if status_s != "completed" {
                        let err_txt = params
                            .pointer("/turn/error/message")
                            .or_else(|| params.pointer("/turn/error/codexErrorInfo"))
                            .and_then(|v| v.as_str())
                            .map(ToString::to_string)
                            .or_else(|| last_error.clone())
                            .unwrap_or_else(|| format!("Codex 回合未正常完成（status={status_s}）"));
                        let _ = out.send(&AgentEvent::Failed(err_txt)).await;
                    } else {
                        let _ = out.send(&AgentEvent::Completed(None)).await;
                    }
                    terminal_sent = true;
                    break;
                }
                "error" => {
                    let err_txt = params
                        .pointer("/error/message")
                        .or_else(|| params.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("Codex 报告运行错误");
                    last_error = Some(err_txt.to_string());
                    let _ = out.send(&AgentEvent::Warning(err_txt.to_string())).await;
                }
                other => {
                    // 任何未显式支持的 Server -> Client RPC 请求（如 requestUserInput / elicitation）
                    // 必须立即返回错误响应，防止 codex app-server 无限阻塞等待客户端交互。
                    if let Some(req_id) = msg.get("id").cloned() {
                        let _ = out
                            .send(&AgentEvent::Warning(format!(
                                "拦截 Codex 原生交互请求（{other}）；请通过 `zf_ask` 或 `zf_permission_request` 发起交互"
                            )))
                            .await;
                        let _ = self
                            .send_rpc(&json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "error": {
                                    "code": -32601,
                                    "message": "Native interactive requests are disabled in ZeroFlow headless mode; use zf_ask or zf_permission_request instead."
                                }
                            }))
                            .await;
                    }
                }
            }
        }

        // 关闭 stdin、唤醒所有挂起的 steer 等待者并给予短宽限等待常驻 app-server 收敛，超时则整树强杀防挂起与孤儿进程
        self.pending_steers.lock().await.clear();
        *self.turn_id.lock().await = None;
        let _ = self.stdin.lock().await.take();
        if let Some(mut c) = self.child.lock().await.take() {
            if tokio::time::timeout(Duration::from_millis(300), c.wait())
                .await
                .is_err()
            {
                kill_process_tree(&mut c).await;
            }
        }
        let stderr_text = match stderr_handle {
            Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or_default(),
            None => String::new(),
        };
        // 确保 Overlay 守卫存活至子进程彻底回收之后再释放
        drop(prepared);
        if !terminal_sent {
            let msg = if let Some(err) = last_error {
                format!("Codex app-server 失败: {err}")
            } else if stderr_text.is_empty() {
                "Codex app-server 会话提前结束（未收到 turn/completed）".into()
            } else {
                format!("Codex app-server 失败: {stderr_text}")
            };
            let _ = out.send(&AgentEvent::Failed(msg)).await;
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        let Some(tid) = self.thread_id.lock().await.clone() else {
            return Ok(WitResult::Err("Codex 尚未绑定 threadId".into()));
        };
        let Some(turn_id) = self.turn_id.lock().await.clone() else {
            return Ok(WitResult::Err("Codex 当前回合尚未就绪，暂无法实时插入".into()));
        };
        let input_items = build_codex_user_inputs(&message, &attachments);
        let params = json!({
            "threadId": tid,
            "expectedTurnId": turn_id,
            "input": input_items
        });
        let id = self.alloc_id();
        let (tx, rx) = oneshot::channel();
        self.pending_steers.lock().await.insert(id, tx);
        if let Err(e) = self
            .send_rpc(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "turn/steer",
                "params": params
            }))
            .await
        {
            self.pending_steers.lock().await.remove(&id);
            return Ok(WitResult::Err(e));
        }
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(Ok(()))) => Ok(WitResult::Ok(())),
            Ok(Ok(Err(err_msg))) => Ok(WitResult::Err(err_msg)),
            Ok(Err(_)) => Ok(WitResult::Err("Codex 回合已结束，未能实时插入".into())),
            Err(_) => {
                self.pending_steers.lock().await.remove(&id);
                Ok(WitResult::Err("Codex 实时插入等待回执超时".into()))
            }
        }
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.pending_steers.lock().await.clear();
        if let Some(tid) = self.thread_id.lock().await.clone() {
            let id = self.alloc_id();
            let mut params = json!({ "threadId": tid });
            if let Some(turn_id) = self.turn_id.lock().await.clone() {
                params["turnId"] = json!(turn_id);
            }
            let _ = tokio::time::timeout(
                Duration::from_millis(500),
                self.send_rpc(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "turn/interrupt",
                    "params": params
                })),
            )
            .await;
        }
        *self.turn_id.lock().await = None;
        let _ = self.stdin.lock().await.take();
        if let Some(mut c) = self.child.lock().await.take() {
            kill_process_tree(&mut c).await;
        }
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.pending_steers.lock().await.clear();
        *self.turn_id.lock().await = None;
        let _ = self.stdin.lock().await.take();
        if let Some(mut c) = self.child.lock().await.take() {
            kill_process_tree(&mut c).await;
        }
    }
}

struct CodexRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for CodexRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        Ok(probe_codex_runtime(binary_path.as_deref(), &env).await)
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        let Some(bin) = resolve_codex_binary_with_env(binary_path.as_deref(), &env) else {
            return Ok(Vec::new());
        };
        let mut commands = default_codex_slash_commands();
        if let Ok(skills) = probe_codex_skills_for_cwd(&bin, cwd.as_deref(), &env).await {
            commands.extend(skills);
        }
        Ok(commands)
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = resolve_codex_binary_with_env(req.binary_path.as_deref(), &req.env)
        else {
            return Ok(WitResult::Err(
                "未在本机找到 `codex` CLI（已扫描 PATH 及标准安装目录）".into(),
            ));
        };
        let session = AgentSession::local(CodexSession {
            req,
            binary,
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
            turn_id: Arc::new(Mutex::new(None)),
            pending_steers: Arc::new(Mutex::new(HashMap::new())),
        });
        Ok(WitResult::Ok(session))
    }
}

async fn probe_codex_runtime(override_bin: Option<&str>, env: &[EnvPair]) -> RuntimeInfo {
    let bin = resolve_codex_binary_with_env(override_bin, env);
    let Some(bin_path) = bin else {
        return RuntimeInfo {
            id: "codex".into(),
            display_name: "OpenAI Codex CLI".into(),
            cli_version: None,
            binary_path: None,
            online: false,
            authenticated: false,
            account_label: None,
            status_message: Some(
                "未检测到 codex CLI，请安装 OpenAI Codex CLI 或在配置中指定可执行路径".into(),
            ),
            capabilities: codex_capabilities(true),
            models: Vec::new(),
            slash_commands: Vec::new(),
        };
    };

    let cli_version = read_cli_version(Path::new(&bin_path), &["--version"], Duration::from_secs(5))
        .await
        .map(|v| format!("{}.{}.{}", v.major, v.minor, v.patch));
    let rpc_probe = probe_codex_app_server(&bin_path, env).await;

    let has_api_key_env = env
        .iter()
        .any(|kv| kv.key == "OPENAI_API_KEY" && !kv.value.trim().is_empty())
        || std::env::var("OPENAI_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty());

    let (authenticated, account_label, models, skills, rpc_err) = match rpc_probe {
        Ok(res) => (
            res.authenticated || has_api_key_env,
            res.account_label,
            res.models,
            res.skills,
            None,
        ),
        Err(e) => (has_api_key_env, None, Vec::new(), Vec::new(), Some(e)),
    };

    let mut slash_commands = default_codex_slash_commands();
    slash_commands.extend(skills);

    let online = cli_version.is_some() || !models.is_empty();
    let status_message = if !online {
        Some(format!(
            "检测到可执行文件 `{bin_path}` 但无法运行{}",
            rpc_err.map(|e| format!(": {e}")).unwrap_or_default()
        ))
    } else if !authenticated {
        Some(format!(
            "已检测到 Codex CLI ({bin_path})，但尚未登录，请运行 `codex login`"
        ))
    } else if models.is_empty() {
        Some(format!(
            "Codex 已连接 ({bin_path})，但 `model/list` 未返回模型{}",
            rpc_err.map(|e| format!(" ({e})")).unwrap_or_default()
        ))
    } else {
        Some(format!("在线就绪 · 已发现 {} 个真实模型", models.len()))
    };

    RuntimeInfo {
        id: "codex".into(),
        display_name: "OpenAI Codex CLI".into(),
        cli_version,
        binary_path: Some(bin_path),
        online,
        authenticated,
        account_label,
        status_message,
        capabilities: codex_capabilities(
            models
                .iter()
                .any(|m| !m.supported_reasoning_efforts.is_empty()),
        ),
        models,
        slash_commands,
    }
}

struct CodexProbeResult {
    authenticated: bool,
    account_label: Option<String>,
    models: Vec<ModelDescriptor>,
    skills: Vec<SlashCommandDescriptor>,
}

async fn probe_codex_app_server(
    bin: &str,
    env: &[EnvPair],
) -> std::result::Result<CodexProbeResult, String> {
    let mut cmd = Command::new(bin);
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_isolated_command(&mut cmd);
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 codex app-server 失败: {e}"))?;

    // 将 spawn 之后的全部探测步骤包入内部块，确保任意早退错误路径都能统一回收子进程树
    let outcome: std::result::Result<CodexProbeResult, String> = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "codex stdin 不可用".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "codex stdout 不可用".to_string())?;

        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "zeroflow-probe", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": true }
            }
        });
        let mut init_bytes = serde_json::to_vec(&init_req).map_err(|e| e.to_string())?;
        init_bytes.push(b'\n');
        stdin
            .write_all(&init_bytes)
            .await
            .map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())?;

        let ctx_map = read_codex_models_cache_context(env);
        let mut lines = BufReader::new(stdout).lines();

        let res = tokio::time::timeout(Duration::from_secs(8), async {
            let mut got_account = false;
            let mut got_models = false;
            let mut got_skills = false;
            let mut authenticated = false;
            let mut account_label = None;
            let mut models = Vec::new();
            let mut skills = Vec::new();

            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let id = v.get("id").and_then(|x| x.as_u64());
                if id == Some(1) {
                    for msg in [
                        json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
                        json!({ "jsonrpc": "2.0", "id": 2, "method": "account/read", "params": {} }),
                        json!({ "jsonrpc": "2.0", "id": 3, "method": "model/list", "params": { "includeHidden": false } }),
                        json!({ "jsonrpc": "2.0", "id": 4, "method": "skills/list", "params": {} }),
                    ] {
                        let mut b = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
                        b.push(b'\n');
                        stdin.write_all(&b).await.map_err(|e| e.to_string())?;
                    }
                    stdin.flush().await.map_err(|e| e.to_string())?;
                } else if id == Some(2) {
                    got_account = true;
                    if let Some(res) = v.get("result") {
                        let requires_auth = res
                            .get("requiresOpenaiAuth")
                            .and_then(|b| b.as_bool())
                            .unwrap_or(true);
                        let acc = res.get("account").filter(|a| !a.is_null());
                        authenticated = acc.is_some() || !requires_auth;
                        if let Some(a) = acc {
                            let email = a.get("email").and_then(|s| s.as_str());
                            let typ = a.get("type").and_then(|s| s.as_str());
                            let plan = a.get("planType").and_then(|s| s.as_str());
                            account_label = match (email, typ, plan) {
                                (Some(e), Some(t), Some(p)) => Some(format!("{e} ({t} · {p})")),
                                (Some(e), Some(t), None) => Some(format!("{e} ({t})")),
                                (Some(e), None, _) => Some(e.to_string()),
                                (None, Some(t), Some(p)) => Some(format!("{t} · {p}")),
                                (None, Some(t), None) => Some(t.to_string()),
                                _ => None,
                            };
                        }
                    }
                } else if id == Some(3) {
                    got_models = true;
                    if let Some(arr) = v.pointer("/result/data").and_then(|d| d.as_array()) {
                        for item in arr {
                            let Some(model_id) = item
                                .get("id")
                                .or_else(|| item.get("model"))
                                .and_then(|s| s.as_str())
                            else {
                                continue;
                            };
                            let display_name = item
                                .get("displayName")
                                .and_then(|s| s.as_str())
                                .unwrap_or(model_id)
                                .to_string();
                            let description = item
                                .get("description")
                                .and_then(|s| s.as_str())
                                .map(ToString::to_string);
                            let is_default = item
                                .get("isDefault")
                                .and_then(|b| b.as_bool())
                                .unwrap_or(false);
                            let default_effort = item
                                .get("defaultReasoningEffort")
                                .and_then(|s| s.as_str())
                                .map(ToString::to_string);
                            let supported_efforts = item
                                .get("supportedReasoningEfforts")
                                .and_then(|a| a.as_array())
                                .map(|a| {
                                    a.iter()
                                        .filter_map(|e| {
                                            e.get("reasoningEffort")
                                                .and_then(|s| s.as_str())
                                                .map(ToString::to_string)
                                        })
                                        .collect::<Vec<_>>()
                                })
                                .unwrap_or_default();
                            let context_window = ctx_map.get(model_id).copied().unwrap_or(0);
                            models.push(ModelDescriptor {
                                id: model_id.to_string(),
                                display_name,
                                context_window,
                                description,
                                is_default,
                                default_reasoning_effort: default_effort,
                                supported_reasoning_efforts: supported_efforts,
                            });
                        }
                    }
                } else if id == Some(4) {
                    got_skills = true;
                    if !v.get("error").is_some_and(|e| !e.is_null()) {
                        skills = parse_codex_skills_list(&v);
                    }
                }

                if got_account && got_models && got_skills {
                    break;
                }
            }

            Ok::<_, String>(CodexProbeResult {
                authenticated,
                account_label,
                models,
                skills,
            })
        })
        .await;

        match res {
            Ok(inner) => inner,
            Err(_) => Err("codex app-server 探测超时".into()),
        }
    }
    .await;

    kill_process_tree(&mut child).await;
    outcome
}

async fn probe_codex_skills_for_cwd(
    bin: &str,
    cwd: Option<&str>,
    env: &[EnvPair],
) -> std::result::Result<Vec<SlashCommandDescriptor>, String> {
    let mut cmd = Command::new(bin);
    cmd.arg("app-server")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_isolated_command(&mut cmd);
    for kv in env {
        cmd.env(&kv.key, &kv.value);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 codex app-server 失败: {e}"))?;

    // 将 spawn 之后的全部探测步骤包入内部块，确保任意早退错误路径都能统一回收子进程树
    let outcome: std::result::Result<Vec<SlashCommandDescriptor>, String> = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| "codex stdin 不可用".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "codex stdout 不可用".to_string())?;

        let init_req = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "clientInfo": { "name": "zeroflow-probe-cmds", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": true }
            }
        });
        let mut init_bytes = serde_json::to_vec(&init_req).map_err(|e| e.to_string())?;
        init_bytes.push(b'\n');
        stdin
            .write_all(&init_bytes)
            .await
            .map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())?;

        let skills_params = match cwd.map(str::trim).filter(|s| !s.is_empty()) {
            Some(dir) => json!({ "cwds": [dir] }),
            None => json!({}),
        };

        let mut lines = BufReader::new(stdout).lines();
        let res = tokio::time::timeout(Duration::from_secs(8), async {
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                let id = v.get("id").and_then(|x| x.as_u64());
                if id == Some(1) {
                    for msg in [
                        json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }),
                        json!({ "jsonrpc": "2.0", "id": 2, "method": "skills/list", "params": skills_params }),
                    ] {
                        let mut b = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
                        b.push(b'\n');
                        stdin.write_all(&b).await.map_err(|e| e.to_string())?;
                    }
                    stdin.flush().await.map_err(|e| e.to_string())?;
                } else if id == Some(2) {
                    if v.get("error").is_some_and(|e| !e.is_null()) {
                        return Ok::<_, String>(Vec::new());
                    }
                    return Ok(parse_codex_skills_list(&v));
                }
            }
            Ok(Vec::new())
        })
        .await;

        match res {
            Ok(inner) => inner,
            Err(_) => Err("codex skills/list 探测超时".into()),
        }
    }
    .await;

    kill_process_tree(&mut child).await;
    outcome
}

fn codex_home_dir(env: &[EnvPair]) -> Option<PathBuf> {
    env.iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("CODEX_HOME") && !kv.value.trim().is_empty())
        .map(|kv| PathBuf::from(kv.value.trim()))
        .or_else(|| {
            std::env::var_os("CODEX_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        })
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .map(|h| PathBuf::from(h).join(".codex"))
        })
}

fn read_codex_models_cache_context(env: &[EnvPair]) -> HashMap<String, u32> {
    let mut map = HashMap::new();
    let Some(path) = codex_home_dir(env).map(|d| d.join("models_cache.json")) else {
        return map;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return map;
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return map;
    };
    if let Some(arr) = val.get("models").and_then(|m| m.as_array()) {
        for m in arr {
            if let (Some(slug), Some(cw)) = (
                m.get("slug").and_then(|s| s.as_str()),
                m.get("context_window").and_then(|n| n.as_u64()),
            ) {
                map.insert(slug.to_string(), cw as u32);
            }
        }
    }
    map
}

/// 跨平台扫描本机 `codex` CLI：自定义路径 > 环境变量 > PATH > 标准/独立包安装目录。
pub fn resolve_codex_binary(override_path: Option<&str>) -> Option<String> {
    resolve_codex_binary_with_env(override_path, &[])
}

fn resolve_codex_binary_with_env(override_path: Option<&str>, env: &[EnvPair]) -> Option<String> {
    let env_pairs: Vec<(String, String)> = env
        .iter()
        .map(|kv| (kv.key.clone(), kv.value.clone()))
        .collect();

    if let Some(found) = find_binary(override_path, &[], &env_pairs) {
        return Some(found.display().to_string());
    }

    for env_key in ["CODEX_CLI_PATH", "ZEROFLOW_CODEX_BIN"] {
        let from_req = env
            .iter()
            .rev()
            .find(|kv| kv.key.eq_ignore_ascii_case(env_key))
            .map(|kv| kv.value.clone());
        let candidate = from_req.or_else(|| std::env::var(env_key).ok());
        if let Some(val) = candidate {
            if let Some(found) = find_binary(Some(&val), &[], &env_pairs) {
                return Some(found.display().to_string());
            }
        }
    }

    if let Some(found) = find_binary(None, &["codex"], &env_pairs) {
        return Some(found.display().to_string());
    }

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);

    #[cfg(windows)]
    {
        if let Some(local_app) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
            let p = local_app
                .join("Programs")
                .join("OpenAI")
                .join("Codex")
                .join("bin")
                .join("codex.exe");
            if p.is_file() {
                return Some(p.display().to_string());
            }
        }
        if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
            let p = appdata.join("npm").join("codex.cmd");
            if p.is_file() {
                return Some(p.display().to_string());
            }
        }
    }

    if let Some(ref h) = home {
        let exe_name = if cfg!(windows) { "codex.exe" } else { "codex" };
        let pkg_root = h
            .join(".codex")
            .join("packages")
            .join("standalone")
            .join("releases");
        if let Ok(entries) = std::fs::read_dir(&pkg_root) {
            let mut vers: Vec<(String, PathBuf)> = Vec::new();
            for entry in entries.flatten() {
                let p = entry.path().join("bin").join(exe_name);
                if p.is_file() {
                    vers.push((entry.file_name().to_string_lossy().to_string(), p));
                }
            }
            vers.sort_by(|a, b| b.0.cmp(&a.0));
            if let Some((_, best)) = vers.into_iter().next() {
                return Some(best.display().to_string());
            }
        }
    }

    None
}

pub struct CodexRuntimePlugin {
    server: AdapterServer<CodexRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for CodexRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "codex")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, CodexRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

fn build_codex_user_inputs(prompt: &str, attachments: &[AttachmentItem]) -> Vec<Value> {
    let mut items = vec![json!({ "type": "text", "text": prompt })];
    for att in attachments {
        if att.is_image && Path::new(&att.path).is_file() {
            items.push(json!({
                "type": "localImage",
                "path": att.path,
            }));
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        HookEventKind, HookSpec, McpServerSpec, McpTransport, ToolPolicySpec,
    };

    #[test]
    fn builds_local_image_inputs_for_codex_turns() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("ui.png");
        let doc = dir.path().join("config.json");
        std::fs::write(&img, [0x89u8, 0x50, 0x4E, 0x47]).unwrap();
        std::fs::write(&doc, b"{}").unwrap();

        let items = build_codex_user_inputs(
            "分析界面和配置",
            &[
                AttachmentItem {
                    name: "ui.png".into(),
                    mime: "image/png".into(),
                    path: img.display().to_string(),
                    size_bytes: 4,
                    is_image: true,
                },
                AttachmentItem {
                    name: "config.json".into(),
                    mime: "application/json".into(),
                    path: doc.display().to_string(),
                    size_bytes: 2,
                    is_image: false,
                },
            ],
        );
        assert_eq!(items.len(), 2);
        assert_eq!(items[0]["type"], "text");
        assert_eq!(items[1]["type"], "localImage");
        assert_eq!(items[1]["path"], img.display().to_string());
    }

    #[test]
    fn parses_codex_slash_actions_and_rewrites_skills() {
        assert_eq!(
            parse_codex_slash_action("/compact", false),
            CodexSlashAction::Compact
        );
        assert_eq!(
            parse_codex_slash_action("/review", false),
            CodexSlashAction::Review { instructions: None }
        );
        assert_eq!(
            parse_codex_slash_action("/review focus on error handling", false),
            CodexSlashAction::Review {
                instructions: Some("focus on error handling".into())
            }
        );
        assert_eq!(
            parse_codex_slash_action("/compact", true),
            CodexSlashAction::NormalTurn
        );
        assert_eq!(
            rewrite_codex_skill_tokens("请用 /skill:sp-tdd 和 /skill:documents:documents 检查 /src/a.rs"),
            "请用 $sp-tdd 和 $documents:documents 检查 /src/a.rs"
        );
    }

    #[test]
    fn parses_codex_skills_list_response() {
        let resp = json!({
            "id": 2,
            "result": {
                "data": [{
                    "cwd": "/repo",
                    "skills": [
                        {
                            "name": "documents:documents",
                            "description": "Full desc",
                            "scope": "user",
                            "enabled": true,
                            "interface": { "shortDescription": "Short desc" }
                        },
                        {
                            "name": "disabled-skill",
                            "description": "Hidden",
                            "enabled": false
                        }
                    ]
                }]
            }
        });
        let parsed = parse_codex_skills_list(&resp);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "documents:documents");
        assert_eq!(parsed[0].description.as_deref(), Some("Short desc"));
        assert_eq!(parsed[0].kind, "skill");
        assert_eq!(parsed[0].source.as_deref(), Some("user"));
    }

    #[test]
    fn codex_overlay_isolates_hooks_and_pretrusts_hash_without_touching_user_home() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("real-codex-home");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        std::fs::write(fake_user_home.join("auth.json"), r#"{"access_token":"ok"}"#).unwrap();
        std::fs::write(
            fake_user_home.join("config.toml"),
            "model = \"gpt-5\"\n[mcp_servers.user_own]\nurl = \"https://u.example.com\"\n",
        )
        .unwrap();
        std::fs::write(fake_user_home.join("hooks.json"), r#"{"hooks":{}}"#).unwrap();

        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();
        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: Some("medium".into()),
            binary_path: None,
            extra_args: vec![],
            system_prompt: "system".into(),
            prompt: "task".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![
                McpServerSpec {
                    id: "zeroflow-ui".into(),
                    transport: McpTransport::Stdio,
                    command: Some("/bin/zf".into()),
                    args: vec!["ui-mcp".into()],
                    url: None,
                    headers: vec![],
                    env: vec![],
                    priority: true,
                },
                McpServerSpec {
                    id: "user_own".into(),
                    transport: McpTransport::Http,
                    command: None,
                    args: vec![],
                    url: Some("https://should-be-skipped.example.com".into()),
                    headers: vec![],
                    env: vec![],
                    priority: false,
                },
            ],
            hooks: vec![
                HookSpec {
                    event: HookEventKind::PreToolUse,
                    matcher: Some("*".into()),
                    command: "/bin/zf".into(),
                    args: vec!["hook".into(), "pre-tool".into()],
                    timeout_secs: 5,
                },
                HookSpec {
                    event: HookEventKind::PreCompact,
                    matcher: None,
                    command: "/bin/zf".into(),
                    args: vec!["hook".into(), "pre-compact".into()],
                    timeout_secs: 5,
                },
            ],
            skill_roots: vec![SkillRootSpec {
                id: "s1".into(),
                root_dir: "/tmp/flat".into(),
                plugin_dir: "/tmp/plugin".into(),
            }],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };

        let user_cfg_before = std::fs::read_to_string(fake_user_home.join("config.toml")).unwrap();
        let user_hooks_before = std::fs::read_to_string(fake_user_home.join("hooks.json")).unwrap();
        {
            let prepared =
                prepare_codex_overlay_and_args(&req, Some(fake_user_home.clone())).unwrap();
            let ov_root = prepared.overlay.root();
            // Overlay 可见用户 auth.json，且拥有自己的 hooks.json 与预授信 config.toml
            assert!(ov_root.join("auth.json").exists());
            let ov_hooks = ov_root.join("hooks.json");
            let ov_cfg: toml::Value =
                toml::from_str(&std::fs::read_to_string(ov_root.join("config.toml")).unwrap())
                    .unwrap();
            let stop_key = format!("{}:pre_compact:0:0", ov_hooks.display());
            assert!(
                ov_cfg["hooks"]["state"][&stop_key]["trusted_hash"]
                    .as_str()
                    .unwrap()
                    .starts_with("sha256:")
            );
            // 验证同名避让生效：user_own 不被非 priority 覆盖，zeroflow-ui 强制注入
            let cli_joined = prepared.cli_args.join(" ");
            assert!(cli_joined.contains("mcp_servers.zeroflow-ui.command"));
            assert!(!cli_joined.contains("should-be-skipped"));
            assert!(prepared
                .env
                .iter()
                .any(|(k, v)| k == "CODEX_HOME" && v == &ov_root.display().to_string()));
            assert!(prepared
                .env
                .iter()
                .any(|(k, v)| k == "ZF_RUNTIME" && v == "codex"));
        }

        // Drop 后用户真实目录零字节变化
        assert_eq!(
            std::fs::read_to_string(fake_user_home.join("config.toml")).unwrap(),
            user_cfg_before
        );
        assert_eq!(
            std::fs::read_to_string(fake_user_home.join("hooks.json")).unwrap(),
            user_hooks_before
        );
        assert!(fake_user_home.join("auth.json").is_file());
    }

    #[test]
    fn codex_overlay_isolates_bearer_token_and_deduplicates_env_case_insensitively() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("real-codex-home");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: None,
            extra_args: vec!["--profile".into(), "ci".into()],
            system_prompt: "sys".into(),
            prompt: "hi".into(),
            attachments: vec![],
            env: vec![
                EnvPair {
                    key: "codex_home".into(),
                    value: "/should/be/overridden".into(),
                },
                EnvPair {
                    key: "zf_runtime".into(),
                    value: "claude".into(),
                },
                EnvPair {
                    key: "CUSTOM_VAR".into(),
                    value: "v1".into(),
                },
                EnvPair {
                    key: "custom_var".into(),
                    value: "v2".into(),
                },
            ],
            mcp_servers: vec![McpServerSpec {
                id: "remote-api".into(),
                transport: McpTransport::Http,
                command: None,
                args: vec![],
                url: Some("https://mcp.example.com/sse".into()),
                headers: vec![
                    EnvPair {
                        key: "Authorization".into(),
                        value: "Bearer top-secret-xyz".into(),
                    },
                    EnvPair {
                        key: "X-Trace".into(),
                        value: "t-1".into(),
                    },
                ],
                env: vec![],
                priority: true,
            }],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };

        let prepared = prepare_codex_overlay_and_args(&req, Some(fake_user_home)).unwrap();
        let cli_joined = prepared.cli_args.join(" ");
        // Bearer Token 绝不出现在 CLI 参数中，而是绑定到环境变量名
        assert!(!cli_joined.contains("top-secret-xyz"));
        assert!(cli_joined.contains("mcp_servers.remote-api.bearer_token_env_var=\"ZF_MCP_TOKEN_REMOTE_API\""));
        assert!(cli_joined.contains("--profile ci"));

        // 环境变量大小写无关去重且强制注入 CODEX_HOME、ZF_RUNTIME、ZF_MCP_TOKEN_*
        assert_eq!(
            prepared
                .env
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("CODEX_HOME"))
                .count(),
            1
        );
        assert_eq!(
            prepared
                .env
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("ZF_RUNTIME"))
                .count(),
            1
        );
        assert_eq!(
            prepared
                .env
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("CUSTOM_VAR"))
                .count(),
            1
        );
        assert!(prepared
            .env
            .iter()
            .any(|(k, v)| k == "ZF_MCP_TOKEN_REMOTE_API" && v == "top-secret-xyz"));
        assert!(prepared
            .env
            .iter()
            .any(|(k, v)| k == "ZF_RUNTIME" && v == "codex"));
        assert!(prepared
            .env
            .iter()
            .any(|(k, v)| k == "ZF_ALLOW_SHELL" && v == "1"));

        // 验证 allow_shell=false 时强制覆写 ZF_ALLOW_SHELL=0（即便 req.env 传入 ZF_ALLOW_SHELL=1）
        let mut restricted_req = req.clone();
        restricted_req.tool_policy.allow_shell = false;
        restricted_req.env.push(EnvPair {
            key: "zf_allow_shell".into(),
            value: "1".into(),
        });
        let restricted =
            prepare_codex_overlay_and_args(&restricted_req, Some(tmp.path().join("real-codex-home")))
                .unwrap();
        assert_eq!(
            restricted
                .env
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("ZF_ALLOW_SHELL"))
                .count(),
            1
        );
        assert!(restricted
            .env
            .iter()
            .any(|(k, v)| k == "ZF_ALLOW_SHELL" && v == "0"));
    }

    #[test]
    fn codex_overlay_creates_and_cleans_fallback_stage_dir_when_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("real-codex-home");
        std::fs::create_dir_all(&fake_user_home).unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: "   ".into(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: None,
            extra_args: vec![],
            system_prompt: String::new(),
            prompt: "hi".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
        };

        let parent_dir: PathBuf;
        {
            let prepared = prepare_codex_overlay_and_args(&req, Some(fake_user_home)).unwrap();
            let ov_root = prepared.overlay.root().to_path_buf();
            assert!(ov_root.is_dir());
            parent_dir = ov_root.parent().unwrap().to_path_buf();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = std::fs::metadata(&parent_dir).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode, 0o700, "兜底临时目录权限必须为 0700");
            }
        }
        assert!(!parent_dir.exists(), "Drop 后兜底临时目录应被完全清理");
    }

    #[test]
    fn codex_capabilities_and_sandbox_policy_reflect_v2_contract() {
        let caps = codex_capabilities(true);
        assert_eq!(caps.transport, TransportMode::AppServer);
        assert!(caps.supports_tool_policy);
        assert_eq!(caps.skill_delivery, SkillDeliveryMode::NativeRoots);
        assert!(!caps.instructions_each_start);
        assert!(caps.hooks.pre_tool_use);
        assert!(caps.hooks.post_tool_use);
        assert!(caps.hooks.session_start);
        assert!(caps.hooks.pre_compact);

        let base_req = ExecRequest {
            cwd: "/workspace".into(),
            stage_dir: String::new(),
            model: "gpt-5".into(),
            reasoning_effort: Some("high".into()),
            binary_path: None,
            extra_args: vec![],
            system_prompt: "sys".into(),
            prompt: "task".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: false,
                allow_file_write: false,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };

        let (method_ro, thread_ro) = build_codex_thread_request(&base_req);
        assert_eq!(method_ro, "thread/start");
        assert_eq!(thread_ro["sandbox"], "read-only");
        let turn_ro = build_codex_turn_params(&base_req, "t1", vec![json!({"type":"text","text":"x"})]);
        assert_eq!(turn_ro["sandboxPolicy"]["type"], "readOnly");

        let mut rw_req = base_req;
        rw_req.tool_policy.allow_file_write = true;
        rw_req.resume_session_id = Some("old-thread".into());
        let (method_rw, thread_rw) = build_codex_thread_request(&rw_req);
        assert_eq!(method_rw, "thread/resume");
        assert_eq!(thread_rw["sandbox"], "workspace-write");
        let turn_rw = build_codex_turn_params(&rw_req, "old-thread", vec![json!({"type":"text","text":"x"})]);
        assert_eq!(turn_rw["sandboxPolicy"]["type"], "workspaceWrite");
        assert_eq!(turn_rw["sandboxPolicy"]["writableRoots"], json!(["/workspace"]));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_session_degrades_gracefully_when_skills_extra_roots_unsupported() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("fake-codex-home");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        std::fs::write(fake_user_home.join("auth.json"), r#"{"ok":true}"#).unwrap();

        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();
        let rpc_log = tmp.path().join("rpc.log");
        let env_log = tmp.path().join("env.log");

        // 模拟不支持 skills/extraRoots/set（返回 -32601）的旧版 codex app-server
        let mock_bin = tmp.path().join("mock-codex");
        let script = format!(
            r#"#!/bin/sh
printf "CODEX_HOME=%s\nZF_RUNTIME=%s\n" "$CODEX_HOME" "$ZF_RUNTIME" > "{env_log}"
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{rpc_log}"
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock"}}}}}}\n' "$id"
      ;;
    *'"method":"skills/extraRoots/set"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"Method not found"}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_test_1"}}}}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_1"}}}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{{"delta":"hello from mock"}}}}\n'
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"status":"completed"}}}}}}\n'
      ;;
  esac
done
"#,
            env_log = env_log.display(),
            rpc_log = rpc_log.display(),
        );
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: Some(mock_bin.display().to_string()),
            extra_args: vec![],
            system_prompt: "sys".into(),
            prompt: "hello".into(),
            attachments: vec![],
            env: vec![EnvPair {
                key: "CODEX_HOME".into(),
                value: fake_user_home.display().to_string(),
            }],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![
                SkillRootSpec {
                    id: "s1".into(),
                    root_dir: "/tmp/skills-a".into(),
                    plugin_dir: "/tmp/plugin-a".into(),
                },
                SkillRootSpec {
                    id: "s2-dup".into(),
                    root_dir: "/tmp/skills-a".into(),
                    plugin_dir: "/tmp/plugin-b".into(),
                },
            ],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };

        let session = AgentSession::local(CodexSession {
            req,
            binary: mock_bin.display().to_string(),
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
            turn_id: Arc::new(Mutex::new(None)),
            pending_steers: Arc::new(Mutex::new(HashMap::new())),
        });

        let mut rx = session.events(InvokeOpts::default()).await.unwrap();
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev.unwrap());
        }

        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::CapabilityDegraded(code) if code == "codex_skills_extra_roots_unsupported"
            )),
            "不支持 skills/extraRoots/set 时必须发射 CapabilityDegraded，实际事件: {events:?}"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::SessionBound(id) if id == "thr_test_1")),
            "降级后应继续绑定会话"
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, AgentEvent::TextDelta(t) if t == "hello from mock")),
            "降级后应继续收到模型文本输出"
        );
        assert!(
            events.iter().any(|e| matches!(e, AgentEvent::Completed(_))),
            "降级后应正常完成会话"
        );

        let recorded_env = std::fs::read_to_string(&env_log).unwrap();
        assert!(recorded_env.contains("ZF_RUNTIME=codex"));
        assert!(recorded_env.contains("overlay-codex"));
        let recorded_rpc = std::fs::read_to_string(&rpc_log).unwrap();
        assert!(recorded_rpc.contains(r#""method":"skills/extraRoots/set""#));
        assert!(recorded_rpc.contains(r#""roots":["/tmp/skills-a"]"#));
        // 会话退出后 Overlay 应已自动回收，且用户假目录丝毫未受污染
        assert!(!stage_dir.join("overlay-codex").exists());
        assert_eq!(
            std::fs::read_to_string(fake_user_home.join("auth.json")).unwrap(),
            r#"{"ok":true}"#
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_session_succeeds_without_degrade_when_skills_extra_roots_supported() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("fake-codex-home");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let mock_bin = tmp.path().join("mock-codex-ok");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"serverInfo":{"name":"mock"}}}\n' "$id"
      ;;
    *'"method":"skills/extraRoots/set"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"thread":{"id":"thr_ok_1"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"turn":{"id":"trn_ok_1"}}}\n' "$id"
      printf '{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"status":"completed"}}}\n'
      ;;
  esac
done
"#;
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: Some(mock_bin.display().to_string()),
            extra_args: vec![],
            system_prompt: "sys".into(),
            prompt: "hello".into(),
            attachments: vec![],
            env: vec![EnvPair {
                key: "CODEX_HOME".into(),
                value: fake_user_home.display().to_string(),
            }],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![SkillRootSpec {
                id: "s1".into(),
                root_dir: "/tmp/skills-ok".into(),
                plugin_dir: "/tmp/plugin-ok".into(),
            }],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };

        let session = AgentSession::local(CodexSession {
            req,
            binary: mock_bin.display().to_string(),
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
            turn_id: Arc::new(Mutex::new(None)),
            pending_steers: Arc::new(Mutex::new(HashMap::new())),
        });

        let mut rx = session.events(InvokeOpts::default()).await.unwrap();
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev.unwrap());
        }

        assert!(
            !events
                .iter()
                .any(|e| matches!(e, AgentEvent::CapabilityDegraded(_))),
            "支持 skills/extraRoots/set 时不应发射 CapabilityDegraded"
        );
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Completed(_))));
    }

    #[test]
    fn codex_overlay_fails_hard_when_source_is_file_and_cleans_fallback_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let bad_source = tmp.path().join("not-a-dir");
        std::fs::write(&bad_source, "keep-me").unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: String::new(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: None,
            extra_args: vec![],
            system_prompt: String::new(),
            prompt: "hi".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
        };

        let err = prepare_codex_overlay_and_args(&req, Some(bad_source.clone()));
        assert!(err.is_err(), "源目录非法时必须硬失败");
        assert_eq!(std::fs::read_to_string(&bad_source).unwrap(), "keep-me");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codex_send_followup_awaits_rpc_reply_and_isolates_steer_error() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("fake-codex-home");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        let stage_dir = tmp.path().join("stage");
        std::fs::create_dir_all(&stage_dir).unwrap();

        let mock_bin = tmp.path().join("mock-codex-steer");
        let script = r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"serverInfo":{"name":"mock"}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"thread":{"id":"thr_steer_1"}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"turn":{"id":"trn_steer_1"}}}\n' "$id"
      printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"working"}}\n'
      ;;
    *'"method":"turn/steer"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      case "$line" in
        *bad-steer*)
          printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"steer rejected"}}\n' "$id"
          ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"turnId":"trn_steer_1"}}\n' "$id"
          printf '{"jsonrpc":"2.0","method":"item/agentMessage/delta","params":{"delta":"-steered-ok"}}\n'
          printf '{"jsonrpc":"2.0","method":"turn/completed","params":{"turn":{"status":"completed"}}}\n'
          ;;
      esac
      ;;
  esac
done
"#;
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: Some(mock_bin.display().to_string()),
            extra_args: vec![],
            system_prompt: "sys".into(),
            prompt: "hello".into(),
            attachments: vec![],
            env: vec![EnvPair {
                key: "CODEX_HOME".into(),
                value: fake_user_home.display().to_string(),
            }],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };

        let session = Arc::new(CodexSession {
            req,
            binary: mock_bin.display().to_string(),
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
            turn_id: Arc::new(Mutex::new(None)),
            pending_steers: Arc::new(Mutex::new(HashMap::new())),
        });

        let (tx, mut rx) = zpf_sdk::contract::in_process::<AgentEvent>("events");
        let events_session = Arc::clone(&session);
        let events_task = tokio::spawn(async move { events_session.events(tx).await });

        // 等待首轮进入运行态（收到 delta 即说明 thread_id 与 turn_id 均已就绪）
        let mut saw_working = false;
        while let Some(ev) = rx.recv().await {
            if matches!(ev.unwrap(), AgentEvent::TextDelta(ref t) if t == "working") {
                saw_working = true;
                break;
            }
        }
        assert!(saw_working);

        // 1. 服务端拒绝 steer 时，应返回 Err 且绝不中止主会话
        let rejected = session
            .send_followup("bad-steer".into(), vec![])
            .await
            .unwrap();
        assert!(matches!(rejected, WitResult::Err(ref m) if m.contains("steer rejected")));

        // 2. 再次发送有效 steer，应成功返回并驱动主会话输出并完成
        let accepted = session
            .send_followup("good-steer".into(), vec![])
            .await
            .unwrap();
        assert!(matches!(accepted, WitResult::Ok(())));

        let mut rest = Vec::new();
        while let Some(ev) = rx.recv().await {
            rest.push(ev.unwrap());
        }
        events_task.await.unwrap().unwrap();
        assert!(
            !rest.iter().any(|e| matches!(e, AgentEvent::Failed(_))),
            "steer 报错不得误杀主会话，实际事件: {rest:?}"
        );
        assert!(rest
            .iter()
            .any(|e| matches!(e, AgentEvent::TextDelta(t) if t == "-steered-ok")));
        assert!(rest.iter().any(|e| matches!(e, AgentEvent::Completed(_))));

        // 3. 回合已结束后再插入应返回明确错误，提示调用方降级到下一轮发送
        let late = session
            .send_followup("late-steer".into(), vec![])
            .await
            .unwrap();
        assert!(
            matches!(late, WitResult::Err(_)),
            "回合结束后 send_followup 应返回 Err，实际: {late:?}"
        );
    }

    #[tokio::test]
    async fn codex_handoff_inject_items_succeeds_and_sends_clean_user_prompt() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("fake-codex-home");
        let stage_dir = tmp.path().join("stage");
        let log_file = tmp.path().join("rpc.log");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        std::fs::create_dir_all(&stage_dir).unwrap();
        std::fs::write(
            stage_dir.join("handoff-inject-items.json"),
            json!({
                "items": [
                    { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "state summary" }] },
                    { "type": "message", "role": "user", "content": [{ "type": "input_text", "text": "[用户] old msg" }] }
                ],
                "user_prompt": "CLEAN_USER_MSG",
                "fallback_prompt": "FALLBACK_PRELUDE\n\nCLEAN_USER_MSG"
            })
            .to_string(),
        )
        .unwrap();

        let mock_bin = tmp.path().join("mock-codex-inject");
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{}"
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock"}}}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_inj_1"}}}}}}\n' "$id"
      ;;
    *'"method":"thread/inject_items"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{}}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_inj_1"}}}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"status":"completed"}}}}}}\n'
      ;;
  esac
done
"#,
            log_file.display()
        );
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: Some(mock_bin.display().to_string()),
            extra_args: vec![],
            system_prompt: "sys".into(),
            prompt: "FALLBACK_PRELUDE\n\nCLEAN_USER_MSG".into(),
            attachments: vec![],
            env: vec![EnvPair {
                key: "CODEX_HOME".into(),
                value: fake_user_home.display().to_string(),
            }],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };
        let session = Arc::new(CodexSession {
            req,
            binary: mock_bin.display().to_string(),
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
            turn_id: Arc::new(Mutex::new(None)),
            pending_steers: Arc::new(Mutex::new(HashMap::new())),
        });
        let (tx, mut rx) = zpf_sdk::contract::in_process::<AgentEvent>("events");
        let events_session = Arc::clone(&session);
        let task = tokio::spawn(async move { events_session.events(tx).await });
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev.unwrap());
        }
        task.await.unwrap().unwrap();
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Completed(_))));
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::CapabilityDegraded(_))));

        let log = std::fs::read_to_string(&log_file).unwrap();
        let inject_line = log
            .lines()
            .find(|l| l.contains(r#""method":"thread/inject_items""#))
            .expect("应发送 thread/inject_items RPC");
        assert!(inject_line.contains("state summary"));
        let turn_line = log
            .lines()
            .find(|l| l.contains(r#""method":"turn/start""#))
            .expect("应发送 turn/start RPC");
        assert!(turn_line.contains("CLEAN_USER_MSG"));
        assert!(!turn_line.contains("FALLBACK_PRELUDE"), "注入成功后应发送干净 user_prompt");
    }

    #[tokio::test]
    async fn codex_handoff_inject_items_unsupported_falls_back_to_prompt_prelude() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let fake_user_home = tmp.path().join("fake-codex-home");
        let stage_dir = tmp.path().join("stage");
        let log_file = tmp.path().join("rpc.log");
        std::fs::create_dir_all(&fake_user_home).unwrap();
        std::fs::create_dir_all(&stage_dir).unwrap();
        std::fs::write(
            stage_dir.join("handoff-inject-items.json"),
            json!({
                "items": [
                    { "type": "message", "role": "developer", "content": [{ "type": "input_text", "text": "state" }] }
                ],
                "user_prompt": "CLEAN_USER_MSG",
                "fallback_prompt": "FALLBACK_PRELUDE\n\nCLEAN_USER_MSG"
            })
            .to_string(),
        )
        .unwrap();

        let mock_bin = tmp.path().join("mock-codex-inject-err");
        let script = format!(
            r#"#!/bin/sh
while IFS= read -r line; do
  printf "%s\n" "$line" >> "{}"
  case "$line" in
    *'"method":"initialize"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"serverInfo":{{"name":"mock"}}}}}}\n' "$id"
      ;;
    *'"method":"thread/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"thread":{{"id":"thr_inj_2"}}}}}}\n' "$id"
      ;;
    *'"method":"thread/inject_items"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"method not found"}}}}\n' "$id"
      ;;
    *'"method":"turn/start"'*)
      id=$(printf "%s" "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"turn":{{"id":"trn_inj_2"}}}}}}\n' "$id"
      printf '{{"jsonrpc":"2.0","method":"turn/completed","params":{{"turn":{{"status":"completed"}}}}}}\n'
      ;;
  esac
done
"#,
            log_file.display()
        );
        std::fs::write(&mock_bin, script).unwrap();
        std::fs::set_permissions(&mock_bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "gpt-5".into(),
            reasoning_effort: None,
            binary_path: Some(mock_bin.display().to_string()),
            extra_args: vec![],
            system_prompt: "sys".into(),
            prompt: "FALLBACK_PRELUDE\n\nCLEAN_USER_MSG".into(),
            attachments: vec![],
            env: vec![EnvPair {
                key: "CODEX_HOME".into(),
                value: fake_user_home.display().to_string(),
            }],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: "/bin/zf".into(),
            },
            resume_session_id: None,
        };
        let session = Arc::new(CodexSession {
            req,
            binary: mock_bin.display().to_string(),
            next_id: AtomicU64::new(1),
            stdin: Arc::new(Mutex::new(None)),
            child: Arc::new(Mutex::new(None)),
            thread_id: Arc::new(Mutex::new(None)),
            turn_id: Arc::new(Mutex::new(None)),
            pending_steers: Arc::new(Mutex::new(HashMap::new())),
        });
        let (tx, mut rx) = zpf_sdk::contract::in_process::<AgentEvent>("events");
        let events_session = Arc::clone(&session);
        let task = tokio::spawn(async move { events_session.events(tx).await });
        let mut events = Vec::new();
        while let Some(ev) = rx.recv().await {
            events.push(ev.unwrap());
        }
        task.await.unwrap().unwrap();
        assert!(events.iter().any(|e| matches!(e, AgentEvent::Completed(_))));
        assert!(events.iter().any(|e| matches!(
            e,
            AgentEvent::CapabilityDegraded(r) if r == "codex_thread_inject_items_unsupported"
        )));

        let log = std::fs::read_to_string(&log_file).unwrap();
        let turn_line = log
            .lines()
            .find(|l| l.contains(r#""method":"turn/start""#))
            .expect("降级后应继续发送 turn/start RPC");
        assert!(turn_line.contains("FALLBACK_PRELUDE"), "注入失败时必须回退使用 fallback_prompt");
    }

    #[test]
    fn codex_file_change_helpers_extract_spec_and_full_diff_output() {
        let item = json!({
            "id": "fc_1",
            "type": "fileChange",
            "status": "completed",
            "changes": [
                {
                    "path": "src/main.rs",
                    "kind": "update",
                    "diff": "@@ -1,2 +1,2 @@\n-let a = 1;\n+let a = 2;\n"
                },
                {
                    "path": "src/extra.rs",
                    "kind": { "type": "add" },
                    "diff": "@@ -0,0 +1 @@\n+pub fn hi() {}\n"
                }
            ]
        });

        let spec = extract_codex_file_change_spec(&item).unwrap();
        let (title, rest) = spec.split_once(':').unwrap();
        assert_eq!(title, "file_change");
        let parsed: Value = serde_json::from_str(rest).unwrap();
        assert_eq!(parsed["file_path"], "src/main.rs");
        assert_eq!(parsed["changes"].as_array().unwrap().len(), 2);
        assert_eq!(parsed["changes"][1]["kind"], "add");

        let output = extract_codex_file_change_output(&item).unwrap();
        assert!(output.contains("diff --git a/src/main.rs b/src/main.rs"));
        assert!(output.contains("+let a = 2;"));
        assert!(output.contains("diff --git a/src/extra.rs b/src/extra.rs"));
        assert!(output.contains("+pub fn hi() {}"));
    }

    #[test]
    fn codex_non_edit_helpers_preserve_args_and_full_outputs() {
        // 1. commandExecution 保留超过 500 字符的输出及非零 exitCode，并兼容数组命令与 cwd
        let cmd_item = json!({
            "id": "cmd_1",
            "type": "commandExecution",
            "command": ["/bin/zsh", "-lc", "cargo test"],
            "cwd": "/repo",
            "status": "failed",
            "exitCode": 101,
            "aggregatedOutput": format!("{}TAIL_ERROR_LINE", "a".repeat(800)),
        });
        let cmd_spec = extract_codex_item_spec("commandExecution", &cmd_item);
        let (cmd_name, cmd_rest) = cmd_spec.split_once(':').unwrap();
        assert_eq!(cmd_name, "command");
        let cmd_json: Value = serde_json::from_str(cmd_rest).unwrap();
        assert_eq!(cmd_json["command"], "/bin/zsh -lc cargo test");
        assert_eq!(cmd_json["cwd"], "/repo");
        let cmd_out = extract_codex_item_output("commandExecution", &cmd_item, "failed");
        assert!(cmd_out.contains("TAIL_ERROR_LINE"));
        assert!(cmd_out.contains("[exit=101]"));

        // 2. mcpToolCall 保留 server/tool 命名与 arguments，并从 result.content[].text 解码输出
        let mcp_item = json!({
            "id": "mcp_1",
            "type": "mcpToolCall",
            "server": "zeroflow-core",
            "tool": "zf_flow_status",
            "arguments": { "flow_id": "f-1", "verbose": true },
            "result": {
                "content": [
                    { "type": "text", "text": "line 1\nline 2" },
                    { "type": "text", "text": "line 3" }
                ]
            }
        });
        let mcp_spec = extract_codex_item_spec("mcpToolCall", &mcp_item);
        let (mcp_name, mcp_rest) = mcp_spec.split_once(':').unwrap();
        assert_eq!(mcp_name, "mcp__zeroflow-core__zf_flow_status");
        let mcp_args: Value = serde_json::from_str(mcp_rest).unwrap();
        assert_eq!(mcp_args["flow_id"], "f-1");
        assert_eq!(mcp_args["verbose"], true);
        let mcp_out = extract_codex_item_output("mcpToolCall", &mcp_item, "completed");
        assert_eq!(mcp_out, "line 1\nline 2\nline 3");

        // 3. webSearch 保留 query 并格式化 results
        let ws_item = json!({
            "id": "ws_1",
            "type": "webSearch",
            "query": "rust utf8 boundary",
            "results": [
                { "title": "str::is_char_boundary", "url": "https://doc.rust-lang.org", "snippet": "Checks char boundary" }
            ]
        });
        assert_eq!(extract_codex_item_spec("webSearch", &ws_item), "web_search:rust utf8 boundary");
        let ws_out = extract_codex_item_output("webSearch", &ws_item, "completed");
        assert!(ws_out.contains("str::is_char_boundary — https://doc.rust-lang.org"));
        assert!(ws_out.contains("Checks char boundary"));

        // 4. 头尾截断按 UTF-8 字符边界安全保留头部与尾部报错
        let long_zh = format!("头部内容{}尾部报错信息", "中".repeat(500));
        let truncated = truncate_head_tail_utf8(&long_zh, 400);
        assert!(truncated.len() <= 400);
        assert!(truncated.contains("头部内容"));
        assert!(truncated.contains("尾部报错信息"));
        assert!(truncated.contains("已省略中间内容"));
    }
}

/// 按 UTF-8 字符边界安全保留头部（约 40%）与尾部（约 60%），避免命令日志丢失末尾报错
fn truncate_head_tail_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    const SEP: &str = "\n…（已省略中间内容）…\n";
    if max_bytes <= SEP.len() + 16 {
        return truncate_codex_utf8_bytes(s, max_bytes);
    }
    let avail = max_bytes - SEP.len();
    let head_budget = avail * 2 / 5;
    let tail_budget = avail - head_budget;

    let mut head_end = head_budget.min(s.len());
    while head_end > 0 && !s.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let mut tail_start = s.len().saturating_sub(tail_budget);
    while tail_start < s.len() && !s.is_char_boundary(tail_start) {
        tail_start += 1;
    }
    if tail_start <= head_end {
        return s.to_string();
    }
    let mut out = String::with_capacity(head_end + SEP.len() + (s.len() - tail_start));
    out.push_str(&s[..head_end]);
    out.push_str(SEP);
    out.push_str(&s[tail_start..]);
    out
}

fn extract_codex_command_text(item: &Value) -> Option<String> {
    match item.get("command") {
        Some(Value::String(s)) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        }
        Some(Value::Array(arr)) => {
            let parts: Vec<&str> = arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        _ => None,
    }
}

fn extract_codex_item_spec(kind: &str, item: &Value) -> String {
    match kind {
        "mcpToolCall" => {
            let raw_tool = item
                .get("tool")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let server = item
                .get("server")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let tool_name = match (server, raw_tool) {
                (Some(s), Some(t)) if !t.starts_with("mcp__") => format!("mcp__{s}__{t}"),
                (_, Some(t)) => t.to_string(),
                _ => kind.to_string(),
            };
            let args = item.get("arguments").or_else(|| item.get("input"));
            match args.filter(|v| !v.is_null()) {
                Some(Value::String(s)) if !s.trim().is_empty() => format!("{tool_name}:{}", s.trim()),
                Some(v) if v.is_object() || v.is_array() => format!("{tool_name}:{v}"),
                _ => tool_name,
            }
        }
        "commandExecution" => {
            let cmd = extract_codex_command_text(item);
            let cwd = item
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match (cmd, cwd) {
                (Some(c), Some(d)) => {
                    let payload = json!({ "command": c, "cwd": d });
                    format!("command:{payload}")
                }
                (Some(c), None) => format!("command:{c}"),
                _ => "command".to_string(),
            }
        }
        "webSearch" => {
            if let Some(q) = item
                .get("query")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                format!("web_search:{q}")
            } else {
                format!("web_search:{item}")
            }
        }
        _ => {
            let tool_name = item
                .get("tool")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(kind);
            let detail = item
                .get("arguments")
                .or_else(|| item.get("input"))
                .filter(|v| !v.is_null())
                .map(|v| match v {
                    Value::String(s) => s.to_string(),
                    other => other.to_string(),
                })
                .or_else(|| extract_codex_command_text(item))
                .or_else(|| {
                    item.get("path")
                        .or_else(|| item.get("file_path"))
                        .or_else(|| item.get("query"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                });
            match detail.filter(|d| !d.trim().is_empty() && d.trim() != tool_name) {
                Some(d) => format!("{tool_name}:{d}"),
                None => tool_name.to_string(),
            }
        }
    }
}

fn format_codex_value_text(val: &Value) -> Option<String> {
    if val.is_null() {
        return None;
    }
    if let Some(s) = val.as_str() {
        return (!s.trim().is_empty()).then(|| s.to_string());
    }
    if let Some(arr) = val.get("content").and_then(Value::as_array) {
        let mut parts: Vec<String> = Vec::new();
        for entry in arr {
            match entry.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = entry.get("text").and_then(Value::as_str) {
                        parts.push(t.to_string());
                    }
                }
                Some("image") => parts.push("[image]".to_string()),
                _ => {
                    if let Some(s) = entry.as_str() {
                        parts.push(s.to_string());
                    } else if !entry.is_null() {
                        parts.push(entry.to_string());
                    }
                }
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    if let Some(structured) = val.get("structuredContent").filter(|v| !v.is_null()) {
        return serde_json::to_string_pretty(structured).ok();
    }
    if let Some(msg) = val.get("message").and_then(Value::as_str) {
        if !msg.trim().is_empty() {
            return Some(msg.to_string());
        }
    }
    serde_json::to_string_pretty(val).ok()
}

fn extract_codex_item_output(kind: &str, item: &Value, status_s: &str) -> String {
    match kind {
        "commandExecution" => {
            let mut body = item
                .get("aggregatedOutput")
                .or_else(|| item.get("output"))
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_default();
            if body.trim().is_empty() {
                let stdout = item.get("stdout").and_then(Value::as_str).unwrap_or("");
                let stderr = item.get("stderr").and_then(Value::as_str).unwrap_or("");
                let mut joined = Vec::new();
                if !stdout.trim().is_empty() {
                    joined.push(stdout.trim_end());
                }
                if !stderr.trim().is_empty() {
                    joined.push(stderr.trim_end());
                }
                if !joined.is_empty() {
                    body = joined.join("\n");
                }
            }
            let exit_code = item
                .get("exitCode")
                .or_else(|| item.get("exit_code"))
                .and_then(Value::as_i64);
            let mut out = if body.trim().is_empty() {
                status_s.to_string()
            } else {
                truncate_head_tail_utf8(body.trim_end(), 32_768)
            };
            if let Some(code) = exit_code.filter(|&c| c != 0) {
                out.push_str(&format!("\n[exit={code}]"));
            }
            out
        }
        "mcpToolCall" => {
            if let Some(err) = item.get("error").filter(|v| !v.is_null()) {
                let text = format_codex_value_text(err).unwrap_or_else(|| err.to_string());
                return truncate_head_tail_utf8(&text, 32_768);
            }
            if let Some(res) = item.get("result").filter(|v| !v.is_null()) {
                let text = format_codex_value_text(res).unwrap_or_else(|| res.to_string());
                return truncate_head_tail_utf8(&text, 32_768);
            }
            if let Some(out) = item.get("aggregatedOutput").or_else(|| item.get("output")) {
                if let Some(text) = format_codex_value_text(out) {
                    return truncate_head_tail_utf8(&text, 32_768);
                }
            }
            status_s.to_string()
        }
        "webSearch" => {
            if let Some(results) = item.get("results").and_then(Value::as_array) {
                let mut lines: Vec<String> = Vec::new();
                for r in results {
                    let title = r.get("title").and_then(Value::as_str).unwrap_or("").trim();
                    let url = r.get("url").and_then(Value::as_str).unwrap_or("").trim();
                    let snippet = r.get("snippet").and_then(Value::as_str).unwrap_or("").trim();
                    if !title.is_empty() && !url.is_empty() {
                        lines.push(format!("{title} — {url}"));
                    } else if !title.is_empty() {
                        lines.push(title.to_string());
                    } else if !url.is_empty() {
                        lines.push(url.to_string());
                    } else {
                        lines.push(r.to_string());
                    }
                    if !snippet.is_empty() {
                        lines.push(snippet.to_string());
                    }
                    lines.push(String::new());
                }
                let joined = lines.join("\n").trim().to_string();
                if !joined.is_empty() {
                    return truncate_head_tail_utf8(&joined, 16_384);
                }
            }
            for key in ["result", "output", "aggregatedOutput"] {
                if let Some(v) = item.get(key) {
                    if let Some(text) = format_codex_value_text(v) {
                        return truncate_head_tail_utf8(&text, 16_384);
                    }
                }
            }
            status_s.to_string()
        }
        _ => {
            for key in ["aggregatedOutput", "output", "result", "error"] {
                if let Some(v) = item.get(key) {
                    if let Some(text) = format_codex_value_text(v) {
                        return truncate_head_tail_utf8(&text, 32_768);
                    }
                }
            }
            status_s.to_string()
        }
    }
}

fn is_codex_file_change_kind(kind: &str) -> bool {
    matches!(kind, "fileChange" | "file_change" | "patchApply")
}

fn extract_codex_file_change_spec(item: &Value) -> Option<String> {
    let changes = item.get("changes").and_then(Value::as_array)?;
    let normalized: Vec<Value> = changes
        .iter()
        .filter_map(|c| {
            let path = c
                .get("path")
                .or_else(|| c.get("file_path"))
                .and_then(Value::as_str)?
                .trim();
            if path.is_empty() {
                return None;
            }
            let kind = c
                .get("kind")
                .and_then(|k| {
                    k.as_str()
                        .or_else(|| k.get("type").and_then(Value::as_str))
                })
                .unwrap_or("update");
            let mut obj = serde_json::Map::new();
            obj.insert("path".into(), Value::String(path.to_string()));
            obj.insert("kind".into(), Value::String(kind.to_string()));
            if let Some(diff) = c.get("diff").and_then(Value::as_str) {
                if !diff.trim().is_empty() {
                    obj.insert("diff".into(), Value::String(diff.to_string()));
                }
            }
            Some(Value::Object(obj))
        })
        .collect();
    if normalized.is_empty() {
        return None;
    }
    let first_path = normalized[0]
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let payload = json!({
        "file_path": first_path,
        "changes": normalized,
    });
    Some(format!("file_change:{payload}"))
}

fn truncate_codex_utf8_bytes(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    const SUFFIX: &str = "\n…（已截断）";
    let budget = max_bytes.saturating_sub(SUFFIX.len());
    let mut end = budget.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = s[..end].to_string();
    out.push_str(SUFFIX);
    out
}

fn extract_codex_file_change_output(item: &Value) -> Option<String> {
    let changes = item.get("changes").and_then(Value::as_array)?;
    let mut sections: Vec<String> = Vec::new();
    for c in changes {
        let Some(path) = c
            .get("path")
            .or_else(|| c.get("file_path"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(diff) = c.get("diff").and_then(Value::as_str) else {
            continue;
        };
        if diff.trim().is_empty() {
            continue;
        }
        let trimmed = diff.trim_end();
        if trimmed.starts_with("diff --git ")
            || trimmed.starts_with("--- ")
            || trimmed.starts_with("*** Begin Patch")
        {
            sections.push(trimmed.to_string());
        } else {
            sections.push(format!("diff --git a/{path} b/{path}\n{trimmed}"));
        }
    }
    if sections.is_empty() {
        return None;
    }
    Some(truncate_codex_utf8_bytes(&sections.join("\n\n"), 65_536))
}

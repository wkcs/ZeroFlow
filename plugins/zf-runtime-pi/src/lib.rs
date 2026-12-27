//! Pi Coding Agent CLI Runtime 适配器（`pi --mode rpc` JSONL 长连接协议）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};
use tokio::sync::{Mutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TokenUsage,
    TransportMode,
};
mod materialize;

use crate::materialize::{merge_pi_mcp_json, render_pi_hook_extension_mjs};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary_with_extra_dirs, kill_process_tree,
    read_cli_version_raw, run_isolated_probe_command,
};

fn pi_extra_bin_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| vec![PathBuf::from(h).join(".pi/agent/bin")])
        .unwrap_or_default()
}
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

const PI_BIN_CANDIDATES: &[&str] = &["pi"];

/// 生成诚实的 Pi CLI 运行时能力声明（按本机实测决定是否开启内置 MCP，避免旧版/社区版 Pi 误报）。
pub fn pi_capabilities(supports_mcp: bool, supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::AppServer,
        supports_resume: true,
        supports_followup: true,
        supports_mcp,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: true,
        skill_delivery: SkillDeliveryMode::NativeRoots,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: true,
        },
    }
}

/// 根据 `pi --help` 文本判断当前 CLI 是否内置官方 MCP 支持（如 `@earendil-works/pi-coding-agent` 提供的 `pi mcp` / `--no-mcp`）。
pub fn help_indicates_builtin_mcp(help_text: &str) -> bool {
    let lower = help_text.to_ascii_lowercase();
    lower.contains("--no-mcp") || lower.contains("pi mcp ") || lower.contains("\n  pi mcp\t")
}

/// 带进程隔离与短超时实测本机 `pi --help` 是否包含内置 MCP 能力。
async fn probe_pi_builtin_mcp_support(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> bool {
    let Some((status, stdout, stderr)) =
        run_isolated_probe_command(bin, &["--help"], env, timeout).await
    else {
        return false;
    };
    if !status.success() {
        return false;
    }
    help_indicates_builtin_mcp(&format!("{stdout}\n{stderr}"))
}

fn resolve_user_pi_agent_dir(req_env: &[EnvPair]) -> Option<PathBuf> {
    if let Some(v) = req_env
        .iter()
        .rev()
        .find(|kv| {
            kv.key.eq_ignore_ascii_case("PI_CODING_AGENT_DIR") && !kv.value.trim().is_empty()
        })
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    if let Some(v) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(|h| PathBuf::from(h).join(".pi").join("agent"))
}

struct PreparedPiLaunch {
    _overlay: Option<OverlayGuard>,
    args: Vec<String>,
    env: Vec<(String, String)>,
    _fallback_stage: FallbackStageGuard,
}

struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn upsert_env_case_insensitive(env: &mut Vec<(String, String)>, key: String, value: String) {
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    env.push((key, value));
}

fn dedup_env_pairs(pairs: &[EnvPair]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(pairs.len());
    for kv in pairs {
        upsert_env_case_insensitive(&mut out, kv.key.clone(), kv.value.clone());
    }
    out
}

/// 轻量无外部依赖 Base64 编码器，用于向 Pi RPC `images` 载荷传递图片附件。
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 从附件中提取图片作为 Pi RPC `ImageContent` 数组，非图片附件以路径提示拼入正文。
fn prepare_pi_message_and_images(prompt: &str, attachments: &[AttachmentItem]) -> (String, Vec<Value>) {
    let mut msg = prompt.to_string();
    let mut images = Vec::new();
    let mut non_images = Vec::new();
    for att in attachments {
        let mime_lower = att.mime.trim().to_ascii_lowercase();
        let is_img = matches!(
            mime_lower.as_str(),
            "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif"
        );
        if is_img {
            if let Ok(bytes) = std::fs::read(&att.path) {
                if bytes.len() <= 10 * 1024 * 1024 {
                    images.push(json!({
                        "type": "image",
                        "data": encode_base64(&bytes),
                        "mimeType": if mime_lower == "image/jpg" { "image/jpeg" } else { mime_lower.as_str() },
                    }));
                    continue;
                }
            }
        }
        non_images.push(att);
    }
    if !non_images.is_empty() {
        msg.push_str("\n\n[Attached Files]");
        for att in non_images {
            msg.push_str(&format!("\n- {} ({})", att.name, att.path));
        }
    }
    (msg, images)
}

/// 解析 Pi RPC `get_available_models` 响应数据。
pub fn parse_pi_rpc_models(data: &Value) -> Vec<ModelDescriptor> {
    let Some(arr) = data.get("models").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for m in arr {
        let Some(raw_id) = m.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if raw_id.is_empty() {
            continue;
        }
        let provider = m
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let qualified_id = match provider {
            Some(p) => format!("{p}/{raw_id}"),
            None => raw_id.to_string(),
        };
        if !seen.insert(qualified_id.clone()) {
            continue;
        }
        let display_name = m
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&qualified_id)
            .to_string();
        let context_window = m
            .get("contextWindow")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .unwrap_or(0);

        let mut efforts = Vec::new();
        if let Some(map) = m.get("thinkingLevelMap").and_then(Value::as_object) {
            for level in ["off", "minimal", "low", "medium", "high", "xhigh", "max"] {
                if map.get(level).is_some_and(|v| !v.is_null()) {
                    efforts.push(level.to_string());
                }
            }
        } else if m.get("reasoning").and_then(Value::as_bool) == Some(true) {
            for level in ["low", "medium", "high"] {
                efforts.push(level.to_string());
            }
        }
        out.push(ModelDescriptor {
            id: qualified_id,
            display_name,
            context_window,
            description: provider.map(|p| format!("Provider: {p}")),
            is_default: false,
            default_reasoning_effort: None,
            supported_reasoning_efforts: efforts,
        });
    }
    out
}

/// 通过轻量 `pi --mode rpc --no-session` 探测可用模型与斜杠命令列表。
async fn probe_pi_rpc_catalog(
    bin: &Path,
    env: &[(String, String)],
    cwd: Option<&str>,
    timeout: Duration,
) -> (Vec<ModelDescriptor>, Vec<SlashCommandDescriptor>) {
    let mut cmd = Command::new(bin);
    cmd.args(["--mode", "rpc", "--no-session"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.current_dir(dir);
    }
    configure_isolated_command(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }

    let Ok(mut child) = cmd.spawn() else {
        return (Vec::new(), Vec::new());
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        kill_process_tree(&mut child).await;
        return (Vec::new(), Vec::new());
    };

    let reqs = b"{\"id\":\"m1\",\"type\":\"get_available_models\"}\n{\"id\":\"c1\",\"type\":\"get_commands\"}\n";
    let _ = stdin.write_all(reqs).await;
    let _ = stdin.flush().await;

    let mut lines = BufReader::new(stdout).lines();
    let probe_fut = async {
        let mut models = Vec::new();
        let mut commands = Vec::new();
        let mut got_models = false;
        let mut got_cmds = false;
        while let Ok(Some(line)) = lines.next_line().await {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if v.get("type").and_then(Value::as_str) != Some("response") {
                continue;
            }
            match v.get("id").and_then(Value::as_str) {
                Some("m1") => {
                    if v.get("success").and_then(Value::as_bool) == Some(true) {
                        if let Some(data) = v.get("data") {
                            models = parse_pi_rpc_models(data);
                        }
                    }
                    got_models = true;
                }
                Some("c1") => {
                    if v.get("success").and_then(Value::as_bool) == Some(true) {
                        if let Some(arr) = v.pointer("/data/commands").and_then(Value::as_array) {
                            for item in arr {
                                if let Some(name) = item.get("name").and_then(Value::as_str) {
                                    commands.push(SlashCommandDescriptor {
                                        name: name.to_string(),
                                        description: item
                                            .get("description")
                                            .and_then(Value::as_str)
                                            .map(ToString::to_string),
                                        argument_hint: None,
                                        kind: item
                                            .get("source")
                                            .and_then(Value::as_str)
                                            .unwrap_or("command")
                                            .to_string(),
                                        source: item
                                            .get("location")
                                            .and_then(Value::as_str)
                                            .map(ToString::to_string),
                                    });
                                }
                            }
                        }
                    }
                    got_cmds = true;
                }
                _ => {}
            }
            if got_models && got_cmds {
                break;
            }
        }
        (models, commands)
    };

    let result = tokio::time::timeout(timeout, probe_fut)
        .await
        .unwrap_or_default();
    drop(stdin);
    kill_process_tree(&mut child).await;
    result
}

/// 构造 `pi --mode rpc` 启动参数、受管 `PI_CODING_AGENT_DIR` MCP Overlay 与 Hook 扩展文件。
fn prepare_pi_launch(req: &ExecRequest) -> std::result::Result<PreparedPiLaunch, String> {
    let raw_stage = req.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Pi stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-pi-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Pi 临时目录 `{}` 失败: {e}", dir.display()))?;
        let guard = FallbackStageGuard(Some(dir.clone()));
        (dir, guard)
    };

    let mut args = vec!["--mode".to_string(), "rpc".to_string()];

    // 若指定恢复会话路径则使用 `--session <path>`；否则由 Pi 持久化到默认会话目录并通过 get_state 回传 sessionFile
    if let Some(rsid) = req
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--session".to_string());
        args.push(rsid.to_string());
    }

    if !req.model.trim().is_empty() && req.model != "default" {
        args.push("--model".to_string());
        args.push(req.model.trim().to_string());
    }
    if let Some(eff) = req
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        args.push("--thinking".to_string());
        args.push(eff.to_string());
    }

    if !req.system_prompt.trim().is_empty() {
        let sp_path = stage_dir.join("pi-system-prompt.md");
        std::fs::write(&sp_path, req.system_prompt.as_bytes())
            .map_err(|e| format!("写入 Pi 系统提示词文件失败: {e}"))?;
        args.push("--append-system-prompt".to_string());
        args.push(sp_path.display().to_string());
    }

    for sr in &req.skill_roots {
        let dir = sr.root_dir.trim();
        if !dir.is_empty() {
            args.push("--skill".to_string());
            args.push(dir.to_string());
        }
    }

    // 注入受管 Pi Hook 桥接扩展（落盘于 stage_dir，通过 `--extension` 临时加载，绝不污染 `~/.pi`）
    if !req.hooks.is_empty() {
        let ext_path = stage_dir.join("zf-hook-ext.mjs");
        let ext_src = render_pi_hook_extension_mjs(&req.hooks);
        std::fs::write(&ext_path, ext_src.as_bytes())
            .map_err(|e| format!("写入 Pi Hook 扩展文件失败: {e}"))?;
        args.push("--extension".to_string());
        args.push(ext_path.display().to_string());
    }

    // 根据 tool_policy 约束 Pi 内置工具集合
    let mut tools = vec!["read", "grep", "find", "ls"];
    if req.tool_policy.allow_file_write {
        tools.push("edit");
        tools.push("write");
    }
    if req.tool_policy.allow_shell {
        tools.push("bash");
    }
    args.push("--tools".to_string());
    args.push(tools.join(","));

    for arg in &req.extra_args {
        let trimmed = arg.trim();
        if !trimmed.is_empty() {
            args.push(trimmed.to_string());
        }
    }

    let mut env = dedup_env_pairs(&req.env);

    // 若需要注入受管 MCP Server，构造 PI_CODING_AGENT_DIR Overlay，只读继承 ~/.pi/agent/* 并合并写入 mcp.json（0600），绝不污染原目录
    let overlay_opt = if !req.mcp_servers.is_empty() {
        let source_dir = resolve_user_pi_agent_dir(&req.env);
        let overlay_dir = stage_dir.join("overlay-pi-agent");
        let overlay = OverlayGuard::prepare(&OverlayOptions {
            source_dir: source_dir.clone(),
            overlay_dir,
            exclude_entries: vec!["mcp.json".into()],
            windows_copy_allowlist: vec![
                "auth.json".into(),
                "models.json".into(),
                "models-store.json".into(),
                "settings.json".into(),
            ],
        })
        .map_err(|e| format!("准备 Pi 受管 MCP Overlay 目录失败: {e}"))?;

        let user_mcp_raw = source_dir
            .as_ref()
            .and_then(|src| std::fs::read_to_string(src.join("mcp.json")).ok());
        let merged_mcp = merge_pi_mcp_json(user_mcp_raw.as_deref(), &req.mcp_servers);
        let bytes = serde_json::to_vec_pretty(&merged_mcp)
            .map_err(|e| format!("序列化 Pi Overlay mcp.json 失败: {e}"))?;
        overlay
            .write_atomic_0600("mcp.json", &bytes)
            .map_err(|e| format!("写入 Pi Overlay mcp.json 失败: {e}"))?;

        upsert_env_case_insensitive(
            &mut env,
            "PI_CODING_AGENT_DIR".into(),
            overlay.root().display().to_string(),
        );
        Some(overlay)
    } else {
        None
    };

    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "pi".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "flat".into());
    let zf_bin = req.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty()
        && !env
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("ZF_BIN") && !v.trim().is_empty())
    {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !req.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !env
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("ZF_ALLOW_SHELL") && !v.trim().is_empty())
    {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
    }
    Ok(PreparedPiLaunch {
        _overlay: overlay_opt,
        args,
        env,
        _fallback_stage: fallback_guard,
    })
}

struct PiRpcState {
    stdin: Option<ChildStdin>,
    is_streaming: bool,
    closed: bool,
}

struct PiSession {
    req: ExecRequest,
    binary: PathBuf,
    next_id: AtomicU64,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    rpc_state: Arc<Mutex<PiRpcState>>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl PiSession {
    fn new(req: ExecRequest, binary: PathBuf) -> Self {
        Self {
            req,
            binary,
            next_id: AtomicU64::new(1),
            child: Arc::new(Mutex::new(None)),
            rpc_state: Arc::new(Mutex::new(PiRpcState {
                stdin: None,
                is_streaming: false,
                closed: false,
            })),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
        }
    }

    fn alloc_id(&self) -> String {
        format!("req-{}", self.next_id.fetch_add(1, Ordering::Relaxed))
    }

    async fn send_rpc_line(&self, payload: &Value) -> std::result::Result<(), String> {
        let mut st = self.rpc_state.lock().await;
        if st.closed {
            return Err("Pi RPC 会话已关闭".into());
        }
        let Some(stdin) = st.stdin.as_mut() else {
            return Err("Pi RPC stdin 不可用".into());
        };
        let mut bytes = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        bytes.push(b'\n');
        stdin.write_all(&bytes).await.map_err(|e| e.to_string())?;
        stdin.flush().await.map_err(|e| e.to_string())
    }

    async fn close_and_kill(&self) {
        let _ = self.send_rpc_line(&json!({ "type": "abort" })).await;
        {
            let mut st = self.rpc_state.lock().await;
            st.closed = true;
            st.stdin = None;
        }
        if let Some(mut c) = self.child.lock().await.take() {
            kill_process_tree(&mut c).await;
        }
    }
}

fn extract_pi_tool_result_text(result: &Value) -> String {
    if let Some(arr) = result.get("content").and_then(Value::as_array) {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                if item.get("type").and_then(Value::as_str) == Some("text") {
                    item.get("text").and_then(Value::as_str).map(ToString::to_string)
                } else {
                    None
                }
            })
            .collect();
        if !parts.is_empty() {
            return parts.join("\n");
        }
    }
    if result.is_null() {
        String::new()
    } else if let Some(s) = result.as_str() {
        s.to_string()
    } else {
        result.to_string()
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for PiSession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            let _ = out.end();
            return Ok(());
        }

        let launch = match prepare_pi_launch(&self.req) {
            Ok(v) => v,
            Err(err) => {
                let _ = out.send(&AgentEvent::Failed(err)).await;
                let _ = out.end();
                return Ok(());
            }
        };

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }

        let mut spawned = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `pi --mode rpc` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        let (Some(stdin), Some(stdout)) = (spawned.stdin.take(), spawned.stdout.take()) else {
            kill_process_tree(&mut spawned).await;
            let _ = out
                .send(&AgentEvent::Failed("pi stdio 管道不可用".into()))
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
        {
            let mut st = self.rpc_state.lock().await;
            st.stdin = Some(stdin);
            st.is_streaming = true;
            st.closed = false;
        }
        *self.child.lock().await = Some(spawned);

        // 1. 查询当前 sessionFile 用于持久化恢复绑定
        let state_id = self.alloc_id();
        let _ = self
            .send_rpc_line(&json!({ "id": state_id, "type": "get_state" }))
            .await;

        // 2. 处理原生 /compact 或普通 prompt
        let trimmed_prompt = self.req.prompt.trim();
        let is_compact = trimmed_prompt.eq_ignore_ascii_case("/compact")
            || trimmed_prompt
                .to_ascii_lowercase()
                .starts_with("/compact ");
        let primary_req_id = self.alloc_id();
        let send_res = if is_compact {
            let instructions = trimmed_prompt
                .strip_prefix("/compact")
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let mut cmd_obj = json!({ "id": primary_req_id, "type": "compact" });
            if let Some(inst) = instructions {
                cmd_obj["customInstructions"] = json!(inst);
            }
            self.send_rpc_line(&cmd_obj).await
        } else {
            let (msg, images) = prepare_pi_message_and_images(&self.req.prompt, &self.req.attachments);
            let mut cmd_obj = json!({
                "id": primary_req_id,
                "type": "prompt",
                "message": msg,
            });
            if !images.is_empty() {
                cmd_obj["images"] = Value::Array(images);
            }
            self.send_rpc_line(&cmd_obj).await
        };
        if let Err(err) = send_res {
            self.close_and_kill().await;
            let _ = out.send(&AgentEvent::Failed(err)).await;
            let _ = out.end();
            return Ok(());
        }

        let mut lines = BufReader::new(stdout).lines();
        let mut terminal_sent = false;
        let mut last_error: Option<String> = None;

        loop {
            let cancel_notified = self.cancel_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();
            if self.cancelled.load(Ordering::SeqCst) {
                break;
            }
            let line = tokio::select! {
                biased;
                _ = &mut cancel_notified => break,
                res = lines.next_line() => match res {
                    Ok(Some(l)) => l,
                    Ok(None) | Err(_) => break,
                },
            };

            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
            match ev_type {
                "response" => {
                    let rid = v.get("id").and_then(Value::as_str).unwrap_or("");
                    let success = v.get("success").and_then(Value::as_bool).unwrap_or(false);
                    if rid == state_id && success {
                        if let Some(sf) = v
                            .pointer("/data/sessionFile")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            let _ = out.send(&AgentEvent::SessionBound(sf.to_string())).await;
                        }
                    } else if rid == primary_req_id {
                        if !success {
                            let err_msg = v
                                .get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("Pi RPC 请求被拒绝")
                                .to_string();
                            last_error = Some(err_msg.clone());
                            let _ = out.send(&AgentEvent::Failed(err_msg)).await;
                            terminal_sent = true;
                            break;
                        } else if is_compact {
                            let _ = out
                                .send(&AgentEvent::TextDelta("已完成 Pi 会话上下文压缩。\n".into()))
                                .await;
                            let _ = out.send(&AgentEvent::Completed(None)).await;
                            terminal_sent = true;
                            break;
                        }
                    }
                }
                "agent_start" => {
                    self.rpc_state.lock().await.is_streaming = true;
                }
                "message_update" => {
                    if let Some(ame) = v.get("assistantMessageEvent") {
                        match ame.get("type").and_then(Value::as_str) {
                            Some("text_delta") => {
                                if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                    if !delta.is_empty() {
                                        let _ = out
                                            .send(&AgentEvent::TextDelta(delta.to_string()))
                                            .await;
                                    }
                                }
                            }
                            Some("thinking_delta") => {
                                if let Some(delta) = ame.get("delta").and_then(Value::as_str) {
                                    if !delta.is_empty() {
                                        let _ = out
                                            .send(&AgentEvent::ThinkingDelta(delta.to_string()))
                                            .await;
                                    }
                                }
                            }
                            Some("error") => {
                                if let Some(reason) = ame
                                    .pointer("/error/errorMessage")
                                    .or_else(|| ame.get("reason"))
                                    .and_then(Value::as_str)
                                {
                                    last_error = Some(reason.to_string());
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "tool_execution_start" => {
                    let cid = v
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let name = v.get("toolName").and_then(Value::as_str).unwrap_or("tool");
                    let args_str = v
                        .get("args")
                        .map(|a| a.to_string())
                        .unwrap_or_else(|| "{}".into());
                    let _ = out
                        .send(&AgentEvent::ToolStarted((cid, format!("{name}:{args_str}"))))
                        .await;
                }
                "tool_execution_end" => {
                    let cid = v
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let is_err = v.get("isError").and_then(Value::as_bool).unwrap_or(false);
                    let output_txt = v
                        .get("result")
                        .map(extract_pi_tool_result_text)
                        .unwrap_or_default();
                    let _ = out
                        .send(&AgentEvent::ToolFinished((cid, is_err, output_txt)))
                        .await;
                }
                "turn_end" => {
                    if let Some(u) = v.pointer("/message/usage") {
                        let input_tokens = u.get("input").and_then(Value::as_u64).unwrap_or(0);
                        let output_tokens = u.get("output").and_then(Value::as_u64).unwrap_or(0);
                        let cache_read_tokens =
                            u.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
                        if input_tokens > 0 || output_tokens > 0 || cache_read_tokens > 0 {
                            let _ = out
                                .send(&AgentEvent::Usage(TokenUsage {
                                    input_tokens,
                                    output_tokens,
                                    cache_read_tokens,
                                }))
                                .await;
                        }
                    }
                    if v.pointer("/message/stopReason").and_then(Value::as_str) == Some("error") {
                        if let Some(err) = v
                            .pointer("/message/errorMessage")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            last_error = Some(err.to_string());
                        }
                    }
                }
                "auto_retry_start" => {
                    last_error = None;
                }
                "auto_retry_end" => {
                    if v.get("success").and_then(Value::as_bool) == Some(false) {
                        if let Some(err) = v.get("finalError").and_then(Value::as_str) {
                            last_error = Some(err.to_string());
                        }
                    }
                }
                "agent_settled" => {
                    self.rpc_state.lock().await.is_streaming = false;
                    if let Some(err) = last_error.take() {
                        let _ = out.send(&AgentEvent::Failed(err)).await;
                    } else {
                        let _ = out.send(&AgentEvent::Completed(None)).await;
                    }
                    terminal_sent = true;
                    break;
                }
                "agent_end" => {
                    let will_retry = v.get("willRetry").and_then(Value::as_bool).unwrap_or(false);
                    if !will_retry {
                        // 兼容无 `agent_settled` 的旧版 Pi：在 `agent_end` 且无重试时若未出现报错则视作完成
                        self.rpc_state.lock().await.is_streaming = false;
                        if let Some(err) = last_error.take() {
                            let _ = out.send(&AgentEvent::Failed(err)).await;
                        } else {
                            let _ = out.send(&AgentEvent::Completed(None)).await;
                        }
                        terminal_sent = true;
                        break;
                    }
                }
                _ => {}
            }
        }

        self.close_and_kill().await;
        let stderr_text = match stderr_handle {
            Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or_default(),
            None => String::new(),
        };

        if !terminal_sent && !self.cancelled.load(Ordering::SeqCst) {
            let msg = last_error.unwrap_or_else(|| {
                if !stderr_text.is_empty() {
                    format!("Pi 执行失败: {stderr_text}")
                } else {
                    "Pi RPC 会话意外中断".into()
                }
            });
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
        let is_streaming = self.rpc_state.lock().await.is_streaming;
        let (msg, images) = prepare_pi_message_and_images(&message, &attachments);
        let cmd_type = if is_streaming { "steer" } else { "prompt" };
        let mut payload = json!({
            "id": self.alloc_id(),
            "type": cmd_type,
            "message": msg,
        });
        if !images.is_empty() {
            payload["images"] = Value::Array(images);
        }
        match self.send_rpc_line(&payload).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => Ok(WitResult::Err(e)),
        }
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.close_and_kill().await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.close_and_kill().await;
    }
}

struct PiRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for PiRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        let env_pairs = dedup_env_pairs(&env);
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            PI_BIN_CANDIDATES,
            &env_pairs,
            &pi_extra_bin_dirs(),
        );
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(3)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let (models, slash_commands, supports_mcp) = if online {
            let b = bin.as_deref().unwrap();
            let ((models, cmds), has_mcp) = tokio::join!(
                probe_pi_rpc_catalog(b, &env_pairs, None, Duration::from_secs(8)),
                probe_pi_builtin_mcp_support(b, &env_pairs, Duration::from_secs(3)),
            );
            (models, cmds, has_mcp)
        } else {
            (Vec::new(), Vec::new(), false)
        };
        let supports_effort = models
            .iter()
            .any(|m| !m.supported_reasoning_efforts.is_empty());

        Ok(RuntimeInfo {
            id: "pi".into(),
            display_name: "Pi CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                let mcp_note = if supports_mcp { "含内置 MCP" } else { "无内置 MCP" };
                format!(
                    "在线就绪（RPC · {mcp_note}）· 已发现 {} 个模型",
                    models.len()
                )
            } else {
                "未检测到 pi CLI".into()
            }),
            capabilities: pi_capabilities(supports_mcp, supports_effort),
            models,
            slash_commands,
        })
    }

    async fn probe_commands(
        &self,
        cwd: Option<String>,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        let env_pairs = dedup_env_pairs(&env);
        let Some(bin) = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            PI_BIN_CANDIDATES,
            &env_pairs,
            &pi_extra_bin_dirs(),
        ) else {
            return Ok(Vec::new());
        };
        let (_, cmds) =
            probe_pi_rpc_catalog(&bin, &env_pairs, cwd.as_deref(), Duration::from_secs(6)).await;
        Ok(cmds)
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&req.env);
        let Some(binary) = find_binary_with_extra_dirs(
            req.binary_path.as_deref(),
            PI_BIN_CANDIDATES,
            &env_pairs,
            &pi_extra_bin_dirs(),
        )
        else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `pi` CLI".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(PiSession::new(
            req, binary,
        ))))
    }
}

pub struct PiRuntimePlugin {
    server: AdapterServer<PiRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for PiRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "pi")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, PiRuntimeImpl),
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

    #[test]
    fn parses_pi_rpc_models_with_provider_prefix_and_thinking_map() {
        let data = json!({
            "models": [{
                "id": "auto/gemini-4-neon",
                "name": "Gemini 4 Neon · routing group",
                "provider": "magpie",
                "contextWindow": 1048576,
                "reasoning": true,
                "thinkingLevelMap": {
                    "low": "low",
                    "medium": "medium",
                    "high": "high",
                    "xhigh": "xhigh",
                    "max": null
                }
            }]
        });
        let models = parse_pi_rpc_models(&data);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "magpie/auto/gemini-4-neon");
        assert_eq!(models[0].display_name, "Gemini 4 Neon · routing group");
        assert_eq!(models[0].context_window, 1_048_576);
        assert_eq!(
            models[0].supported_reasoning_efforts,
            vec!["low", "medium", "high", "xhigh"]
        );
    }

    #[test]
    fn base64_encoder_matches_standard_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn detects_builtin_mcp_support_from_pi_help_output() {
        let modern_help = "Commands:\n  pi mcp <command>  Manage MCP servers\nOptions:\n  --no-mcp  Disable built-in MCP support\n";
        assert!(help_indicates_builtin_mcp(modern_help));

        let legacy_help = "Usage: pi [options] [messages...]\nOptions:\n  --mode <mode>  text, json, or rpc\n  --extension <path>  Load an extension\n";
        assert!(!help_indicates_builtin_mcp(legacy_help));
    }
}

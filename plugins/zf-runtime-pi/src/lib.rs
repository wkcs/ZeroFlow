//! Pi Coding Agent CLI Runtime v3 适配器（`zeroflow:runtime@3.0.0`，`pi --mode rpc` 长驻热会话）。
//! 支持跨轮复用 `pi --mode rpc` 进程、`set_model`/`set_thinking_level` 热更新、
//! 诚实的 HookEnforced 托管权限模式（`default` / `accept-edits` / `full-access`）、
//! 符号链接逃逸与 `.git` 写物理锁守护及 `pi-subagents` 结构化子代理事件解析。

pub mod materialize;
pub mod session_v3;
pub mod subagent;

#[cfg(test)]
mod tests_v3;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus,
    AttachmentItem, EnvPair, HookCapabilities, ModelDescriptor, RuntimeCapability, RuntimeInfo,
    SessionOpenSpec, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TransportMode,
};
use zf_runtime_kit::command_scan::{
    classify_slash_command_kind, scan_markdown_commands, CommandScanRoot,
};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary_with_extra_dirs, kill_process_tree,
    read_cli_version_raw, run_isolated_probe_command,
};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

use crate::materialize::{merge_pi_mcp_json, render_pi_hook_extension_mjs};
use crate::session_v3::{
    normalize_pi_permission_mode, pi_permission_modes, write_mode_file_atomic, PiWarmSession,
};

const PI_BIN_CANDIDATES: &[&str] = &["pi"];

fn pi_extra_bin_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| vec![PathBuf::from(h).join(".pi/agent/bin")])
        .unwrap_or_default()
}

/// 生成诚实的 Pi CLI v3 运行时能力声明（按本机实测决定是否开启内置 MCP，绝不虚标正交 Plan 或单子代理停止）。
pub fn pi_capabilities(supports_mcp: bool, supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::AppServer,
        supports_resume: true,
        supports_fork: false,
        supports_followup: true,
        steering: SteeringMode::InjectLive,
        supports_mcp,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: true,
        supports_compact_instructions: true,
        supports_context_usage: true,
        supports_orthogonal_plan: false,
        supports_native_subagents: true,
        supports_stop_subagent: false,
        supports_live_option_update: true,
        supports_live_permission_callback: true,
        supports_user_input_callback: true,
        skill_delivery: SkillDeliveryMode::NativeRoots,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: true,
        },
        rewind: zf_contracts::zeroflow_runtime::types::RewindSupport::None,
        supports_staged_rewind: false,
        side_question: zf_contracts::zeroflow_runtime::types::SideQuestionMode::None,
        supports_turn_diff: false,
        supports_auto_compaction_toggle: false,
        supports_native_followup_queue: false,
        supports_queue_mode: false,
    }
}

/// 根据 `pi --help` 文本判断当前 CLI 是否内置官方 MCP 支持（如 `--no-mcp` / `pi mcp`）。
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

/// 常见 Pi Provider API Key 环境变量列表（只判定非空存在性，绝不记录或返回明文值）。
const PI_PROVIDER_API_KEY_ENVS: &[&str] = &[
    "OPENAI_API_KEY",
    "ANTHROPIC_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "OPENROUTER_API_KEY",
    "DEEPSEEK_API_KEY",
    "MISTRAL_API_KEY",
    "GROQ_API_KEY",
    "XAI_API_KEY",
    "ZHIPU_API_KEY",
    "DASHSCOPE_API_KEY",
    "MOONSHOT_API_KEY",
    "AZURE_OPENAI_API_KEY",
    "AWS_ACCESS_KEY_ID",
    "TOGETHER_API_KEY",
    "FIREWORKS_API_KEY",
    "CEREBRAS_API_KEY",
    "MINIMAX_API_KEY",
    "VOLCENGINE_API_KEY",
    "ARK_API_KEY",
    "PI_API_KEY",
];

/// 大小写无关读取环境变量是否非空（优先尊重显式传入的空串覆写，未传时回退宿主环境）。
fn has_non_empty_env_key(env: &[EnvPair], key: &str) -> bool {
    match env.iter().rev().find(|kv| kv.key.eq_ignore_ascii_case(key)) {
        Some(kv) => !kv.value.trim().is_empty(),
        None => std::env::var(key)
            .ok()
            .is_some_and(|v| !v.trim().is_empty()),
    }
}

fn has_pi_provider_api_key(env: &[EnvPair]) -> bool {
    PI_PROVIDER_API_KEY_ENVS
        .iter()
        .any(|key| has_non_empty_env_key(env, key))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PiAuthFileState {
    HasCreds,
    Empty,
    Unreadable,
}

fn json_has_non_empty_credential(val: &Value) -> bool {
    const CRED_KEYS: &[&str] = &[
        "key",
        "apiKey",
        "api_key",
        "access",
        "accessToken",
        "access_token",
        "token",
        "authToken",
        "auth_token",
        "refresh",
        "refreshToken",
        "refresh_token",
    ];
    match val {
        Value::Object(map) => map.iter().any(|(k, v)| match v {
            Value::String(s) => {
                CRED_KEYS.iter().any(|ck| ck.eq_ignore_ascii_case(k)) && !s.trim().is_empty()
            }
            Value::Object(_) => json_has_non_empty_credential(v),
            _ => false,
        }),
        _ => false,
    }
}

/// 只读检查 `<pi_agent_dir>/auth.json` 是否存在非空凭据（绝不读取或暴露明文密钥）。
fn inspect_pi_auth_json(agent_dir: Option<&Path>) -> PiAuthFileState {
    let Some(dir) = agent_dir else {
        return PiAuthFileState::Empty;
    };
    let path = dir.join("auth.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return PiAuthFileState::Empty,
        Err(_) => return PiAuthFileState::Unreadable,
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return PiAuthFileState::Unreadable;
    };
    if json_has_non_empty_credential(&val) {
        PiAuthFileState::HasCreds
    } else {
        PiAuthFileState::Empty
    }
}

fn resolve_user_pi_agent_dir(req_env: &[EnvPair]) -> Option<PathBuf> {
    match req_env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("PI_CODING_AGENT_DIR"))
    {
        Some(kv) if !kv.value.trim().is_empty() => return Some(PathBuf::from(kv.value.trim())),
        Some(_) => {}
        None => {
            if let Some(v) = std::env::var_os("PI_CODING_AGENT_DIR").filter(|s| !s.is_empty()) {
                return Some(PathBuf::from(v));
            }
        }
    }
    for home_key in ["USERPROFILE", "HOME"] {
        match req_env
            .iter()
            .rev()
            .find(|kv| kv.key.eq_ignore_ascii_case(home_key))
        {
            Some(kv) if !kv.value.trim().is_empty() => {
                return Some(PathBuf::from(kv.value.trim()).join(".pi").join("agent"));
            }
            Some(_) => {}
            None => {
                if let Some(h) = std::env::var_os(home_key).filter(|v| !v.is_empty()) {
                    return Some(PathBuf::from(h).join(".pi").join("agent"));
                }
            }
        }
    }
    None
}

pub(crate) struct PreparedPiLaunch {
    /// 声明在 `_fallback_stage` 之前，确保先无跟随清理 Overlay 再删兜底临时目录
    _overlay: Option<OverlayGuard>,
    pub(crate) args: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) mode_file_path: PathBuf,
    _fallback_stage: FallbackStageGuard,
}

pub(crate) struct FallbackStageGuard(pub(crate) Option<PathBuf>);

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
pub fn encode_base64(input: &[u8]) -> String {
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
pub(crate) fn prepare_pi_message_and_images(
    prompt: &str,
    attachments: &[AttachmentItem],
) -> (String, Vec<Value>) {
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

pub(crate) fn extract_pi_tool_result_text(result: &Value) -> String {
    if let Some(arr) = result.get("content").and_then(Value::as_array) {
        let parts: Vec<String> = arr
            .iter()
            .filter_map(|item| {
                if item.get("type").and_then(Value::as_str) == Some("text") {
                    item.get("text")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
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
            options: Vec::new(),
        });
    }
    out
}

/// 解析 Pi RPC `get_commands` 响应数据，统一补齐 `mcp_prompt` 分类。
pub(crate) fn parse_pi_rpc_commands(data: &Value) -> Vec<SlashCommandDescriptor> {
    let Some(arr) = data.get("commands").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let description = item
            .get("description")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let argument_hint = item
            .get("argumentHint")
            .or_else(|| item.get("argument_hint"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let raw_kind = item
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("command");
        let source = item
            .get("location")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let kind = classify_slash_command_kind(name, source.as_deref(), Some(raw_kind));
        out.push(SlashCommandDescriptor {
            name: name.to_string(),
            description,
            argument_hint,
            kind,
            aliases: Vec::new(),
            insert_only: false,
            source,
        });
    }
    out
}

/// 扫描项目级 `<cwd>/.pi/prompts` 与用户级 `~/.pi/agent/prompts` 本地 Markdown Prompt。
pub(crate) fn scan_pi_local_prompts(
    cwd: Option<&str>,
    env: &[EnvPair],
) -> Vec<SlashCommandDescriptor> {
    let mut roots = Vec::new();
    if let Some(agent_dir) = resolve_user_pi_agent_dir(env) {
        roots.push(CommandScanRoot::user(agent_dir.join("prompts"), "user"));
    }
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        roots.push(CommandScanRoot::project(
            PathBuf::from(dir).join(".pi").join("prompts"),
            "project",
        ));
    }
    if roots.is_empty() {
        return Vec::new();
    }
    scan_markdown_commands(&roots)
}

/// 合并 Pi 运行期命令与本地 Markdown Prompt，按小写名称去重并统一补齐 `mcp_prompt` 分类。
pub(crate) fn merge_pi_slash_commands(
    primary: Vec<SlashCommandDescriptor>,
    local: Vec<SlashCommandDescriptor>,
) -> Vec<SlashCommandDescriptor> {
    let mut out: Vec<SlashCommandDescriptor> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();

    for mut cmd in primary.into_iter().chain(local.into_iter()) {
        let name = cmd.name.trim().trim_start_matches('/').trim().to_string();
        if name.is_empty() {
            continue;
        }
        cmd.name = name;
        cmd.kind = classify_slash_command_kind(
            &cmd.name,
            cmd.source.as_deref(),
            Some(&cmd.kind),
        );
        let key = cmd.name.to_ascii_lowercase();
        if let Some(&idx) = index_by_key.get(&key) {
            let existing = &mut out[idx];
            if existing.description.is_none() && cmd.description.is_some() {
                existing.description = cmd.description;
            }
            if existing.argument_hint.is_none()
                && cmd.argument_hint.is_some()
                && existing.source.as_deref() != Some("builtin")
            {
                existing.argument_hint = cmd.argument_hint;
            }
            if existing.source.is_none() && cmd.source.is_some() {
                existing.source = cmd.source;
            }
            if cmd.kind == "mcp_prompt" {
                existing.kind = "mcp_prompt".to_string();
            }
            for alias in cmd.aliases {
                if !alias.eq_ignore_ascii_case(&existing.name)
                    && !existing.aliases.iter().any(|a| a.eq_ignore_ascii_case(&alias))
                {
                    existing.aliases.push(alias);
                }
            }
        } else {
            index_by_key.insert(key, out.len());
            out.push(cmd);
        }
    }

    out
}

/// 诚实归约 Pi 三态认证状态：凭据文件/环境变量/非空 RPC 模型任一成立判 Authenticated；
/// 仅在 RPC 成功返回空模型且无凭据/空 `auth.json` 时判 Unauthenticated，其余判 Unknown。
fn resolve_pi_auth_status(
    online: bool,
    auth_file: PiAuthFileState,
    has_provider_key: bool,
    rpc_models_ok: bool,
    models_empty: bool,
) -> AuthStatus {
    if !online {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: None,
        };
    }
    if auth_file == PiAuthFileState::HasCreds || has_provider_key || !models_empty {
        let auth_method = if has_provider_key {
            Some("api_key".to_string())
        } else if auth_file == PiAuthFileState::HasCreds {
            Some("auth_json".to_string())
        } else {
            None
        };
        return AuthStatus {
            state: AuthState::Authenticated,
            account_label: None,
            auth_method,
            login_hint: None,
        };
    }
    if rpc_models_ok && auth_file == PiAuthFileState::Empty {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some("pi login".into()),
        };
    }
    AuthStatus {
        state: AuthState::Unknown,
        account_label: None,
        auth_method: None,
        login_hint: Some("pi login".into()),
    }
}

/// 通过轻量 `pi --mode rpc --no-session` 探测可用模型与/或斜杠命令列表（超时时保留已收到的部分结果）。
async fn probe_pi_rpc_catalog(
    bin: &Path,
    env: &[(String, String)],
    cwd: Option<&str>,
    include_models: bool,
    timeout: Duration,
) -> (Vec<ModelDescriptor>, Vec<SlashCommandDescriptor>, bool) {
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
        return (Vec::new(), Vec::new(), false);
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        kill_process_tree(&mut child).await;
        return (Vec::new(), Vec::new(), false);
    };

    let reqs: &[u8] = if include_models {
        b"{\"id\":\"m1\",\"type\":\"get_available_models\"}\n{\"id\":\"c1\",\"type\":\"get_commands\"}\n"
    } else {
        b"{\"id\":\"c1\",\"type\":\"get_commands\"}\n"
    };
    let _ = stdin.write_all(reqs).await;
    let _ = stdin.flush().await;

    let mut models = Vec::new();
    let mut commands = Vec::new();
    let mut rpc_models_ok = false;
    let mut lines = BufReader::new(stdout).lines();
    let probe_fut = async {
        let mut got_models = !include_models;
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
                Some("m1") if include_models => {
                    if v.get("success").and_then(Value::as_bool) == Some(true) {
                        rpc_models_ok = true;
                        if let Some(data) = v.get("data") {
                            models = parse_pi_rpc_models(data);
                        }
                    }
                    got_models = true;
                }
                Some("c1") => {
                    if v.get("success").and_then(Value::as_bool) == Some(true) {
                        if let Some(data) = v.get("data") {
                            commands = parse_pi_rpc_commands(data);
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
    };

    let _ = tokio::time::timeout(timeout, probe_fut).await;
    drop(stdin);
    kill_process_tree(&mut child).await;
    (models, commands, rpc_models_ok)
}

/// 构造 `pi --mode rpc` 启动参数、受管 `PI_CODING_AGENT_DIR` MCP Overlay 与始终启用的物理锁 Hook 扩展。
pub(crate) fn prepare_pi_launch(
    spec: &SessionOpenSpec,
) -> std::result::Result<PreparedPiLaunch, String> {
    let raw_stage = spec.stage_dir.trim();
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

    if let Some(rsid) = spec
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--session".to_string());
        args.push(rsid.to_string());
    }

    if !spec.model.trim().is_empty() && spec.model != "default" {
        args.push("--model".to_string());
        args.push(spec.model.trim().to_string());
    }
    if let Some(eff) = spec
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        args.push("--thinking".to_string());
        args.push(eff.to_string());
    }

    if !spec.system_prompt.trim().is_empty() {
        let sp_path = stage_dir.join("pi-system-prompt.md");
        std::fs::write(&sp_path, spec.system_prompt.as_bytes())
            .map_err(|e| format!("写入 Pi 系统提示词文件失败: {e}"))?;
        args.push("--append-system-prompt".to_string());
        args.push(sp_path.display().to_string());
    }

    for sr in &spec.skill_roots {
        let dir = sr.root_dir.trim();
        if !dir.is_empty() {
            args.push("--skill".to_string());
            args.push(dir.to_string());
        }
    }

    // 始终注入受管 Pi 物理锁 + Hook 桥接扩展（落盘于 stage_dir，绝不污染 `~/.pi`）
    let ext_path = stage_dir.join("zf-hook-ext.mjs");
    let ext_src = render_pi_hook_extension_mjs(&spec.hooks);
    std::fs::write(&ext_path, ext_src.as_bytes())
        .map_err(|e| format!("写入 Pi Hook 扩展文件失败: {e}"))?;
    args.push("--extension".to_string());
    args.push(ext_path.display().to_string());

    // 写入动态权限模式状态文件，供 update_options 热切换同步至扩展
    let effective_mode = normalize_pi_permission_mode(spec.permission_mode.as_deref());
    let mode_file_path = stage_dir.join("zf-pi-mode.json");
    write_mode_file_atomic(&mode_file_path, effective_mode)?;

    // 根据 tool_policy 约束 Pi 内置工具集合
    let mut tools = vec!["read", "grep", "find", "ls"];
    if spec.tool_policy.allow_file_write {
        tools.push("edit");
        tools.push("write");
    }
    if spec.tool_policy.allow_shell {
        tools.push("bash");
    }
    args.push("--tools".to_string());
    args.push(tools.join(","));

    for arg in &spec.extra_args {
        let trimmed = arg.trim();
        if !trimmed.is_empty() {
            args.push(trimmed.to_string());
        }
    }

    let mut env = dedup_env_pairs(&spec.env);

    // 若需要注入受管 MCP Server，构造 PI_CODING_AGENT_DIR Overlay，只读继承 ~/.pi/agent/* 并合并写入 mcp.json（0600）
    let overlay_opt = if !spec.mcp_servers.is_empty() {
        let source_dir = resolve_user_pi_agent_dir(&spec.env);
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
        let merged_mcp = merge_pi_mcp_json(user_mcp_raw.as_deref(), &spec.mcp_servers);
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
    upsert_env_case_insensitive(&mut env, "ZF_WORKSPACE_ROOT".into(), spec.cwd.clone());
    upsert_env_case_insensitive(
        &mut env,
        "ZF_PI_PERMISSION_MODE".into(),
        effective_mode.to_string(),
    );
    upsert_env_case_insensitive(
        &mut env,
        "ZF_PI_MODE_FILE".into(),
        mode_file_path.display().to_string(),
    );
    upsert_env_case_insensitive(
        &mut env,
        "ZF_ALLOW_FILE_WRITE".into(),
        if spec.tool_policy.allow_file_write {
            "1".into()
        } else {
            "0".into()
        },
    );
    let zf_bin = spec.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty()
        && !env
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("ZF_BIN") && !v.trim().is_empty())
    {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !spec.tool_policy.allow_shell {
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
        mode_file_path,
        _fallback_stage: fallback_guard,
    })
}

pub struct PiRuntimeImpl;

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
        // 三个只读探测并行执行，共享单一 6s 预算避免超过 WIT probe 超时。
        let probe_budget = Duration::from_secs(6);
        let (cli_version, models, rpc_cmds, rpc_models_ok, supports_mcp) = match bin.as_deref() {
            Some(b) => {
                let (ver, (models, cmds, models_ok), has_mcp) = tokio::join!(
                    read_cli_version_raw(b, &["--version"], &env_pairs, probe_budget),
                    probe_pi_rpc_catalog(b, &env_pairs, None, true, probe_budget),
                    probe_pi_builtin_mcp_support(b, &env_pairs, probe_budget),
                );
                if ver.is_some() {
                    (ver, models, cmds, models_ok, has_mcp)
                } else {
                    (None, Vec::new(), Vec::new(), false, false)
                }
            }
            None => (None, Vec::new(), Vec::new(), false, false),
        };
        let online = bin.is_some() && cli_version.is_some();

        let agent_dir = resolve_user_pi_agent_dir(&env);
        let auth_file = inspect_pi_auth_json(agent_dir.as_deref());
        let has_provider_key = has_pi_provider_api_key(&env);
        let auth = resolve_pi_auth_status(
            online,
            auth_file,
            has_provider_key,
            rpc_models_ok,
            models.is_empty(),
        );
        let slash_commands = if online {
            merge_pi_slash_commands(rpc_cmds, scan_pi_local_prompts(None, &env))
        } else {
            Vec::new()
        };
        let supports_effort = models
            .iter()
            .any(|m| !m.supported_reasoning_efforts.is_empty());
        let (permission_modes, default_permission_mode) = pi_permission_modes();
        let status_message = Some(if !online {
            "未检测到 pi CLI".into()
        } else if auth.state == AuthState::Unauthenticated {
            "已检测到 Pi CLI，但尚未登录，请运行 `pi login`".into()
        } else if auth.state == AuthState::Unknown {
            "已检测到 Pi CLI，暂时无法确认登录状态".into()
        } else {
            let mcp_note = if supports_mcp {
                "含内置 MCP"
            } else {
                "无内置 MCP"
            };
            format!(
                "在线就绪（RPC · {mcp_note}）· 已发现 {} 个模型",
                models.len()
            )
        });

        Ok(RuntimeInfo {
            id: "pi".into(),
            display_name: "Pi CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            auth,
            status_message,
            capabilities: pi_capabilities(supports_mcp, supports_effort),
            permission_modes,
            default_permission_mode,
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
        let (_, rpc_cmds, _) =
            probe_pi_rpc_catalog(&bin, &env_pairs, cwd.as_deref(), false, Duration::from_secs(6))
                .await;
        let local_prompts = scan_pi_local_prompts(cwd.as_deref(), &env);
        Ok(merge_pi_slash_commands(rpc_cmds, local_prompts))
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&spec.env);
        let Some(binary) = find_binary_with_extra_dirs(
            spec.binary_path.as_deref(),
            PI_BIN_CANDIDATES,
            &env_pairs,
            &pi_extra_bin_dirs(),
        ) else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `pi` CLI".into()));
        };
        match PiWarmSession::open(spec, binary).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(err)),
        }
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
mod base_tests {
    use super::*;

    #[test]
    fn base64_encoder_matches_standard_vectors() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
    }
}

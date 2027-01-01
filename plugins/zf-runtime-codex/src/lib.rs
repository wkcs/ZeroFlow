//! OpenAI Codex App Server Runtime v3 适配器（`zeroflow:runtime@3.0.0`）。
//! 支持 `SharedAppServer` 多会话复用池、受管 `CODEX_HOME` Overlay + Trust Hash、
//! 原生 4 档策略模式（细粒度 Full Access 保留 `mcp_elicitations: true`）+ 正交 Plan 开关、
//! 真实双向 `requestApproval` / `requestUserInput` 桥接与 `collabAgentToolCall` 嵌套 Subagent。

pub mod materialize;
pub mod permissions;
pub mod session_v3;
pub mod shared_server;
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
    SessionOpenSpec, SkillDeliveryMode, SkillRootSpec, SlashCommandDescriptor, SteeringMode,
    TransportMode,
};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary, kill_process_tree, read_cli_version,
};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

use crate::materialize::{
    compute_codex_hook_trust_entries, merge_codex_config_toml, render_codex_hooks_json,
    render_codex_mcp_cli_overrides,
};
use crate::permissions::resolve_codex_permission_modes;
use crate::session_v3::CodexWarmSession;

/// 当调用方未提供 `stage_dir` 时创建的 `0o700` 兜底临时目录守卫，会话结束或装配失败时自动回收。
pub(crate) struct FallbackStageGuard(pub(crate) Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// Codex 启动装配结果：
/// 通过受管 `CODEX_HOME` Overlay 隔离 `hooks.json` 与预授信 `config.toml`，绝不修改用户真实目录。
pub struct PreparedCodexLaunch {
    /// 隔离后的受管 `CODEX_HOME` Overlay 守卫（声明在 `_fallback_stage` 之前，确保先无跟随清理 Overlay 再删父目录）
    pub overlay: OverlayGuard,
    /// 传给 `codex` CLI 位于 `app-server` 之前的全局参数（`-c mcp_servers.*` 与 `spec.extra_args`）
    pub cli_args: Vec<String>,
    /// 注入到子进程的环境变量列表（大小写无关去重，强制包含 `CODEX_HOME`、`ZF_RUNTIME=codex` 与 `ZF_MCP_TOKEN_*`）
    pub env: Vec<(String, String)>,
    /// 仅当 `spec.stage_dir` 为空时由内部创建的 `0o700` 兜底临时目录守卫
    _fallback_stage: FallbackStageGuard,
}

/// 跨运行时交接时由编排器写入 `<stage_dir>/handoff-inject-items.json` 的结构化注入载荷。
#[derive(Debug, Clone)]
pub(crate) struct CodexHandoffInjectFile {
    pub(crate) items: Vec<Value>,
    pub(crate) user_prompt: String,
    pub(crate) fallback_prompt: String,
}

/// 读取 `<stage_dir>/handoff-inject-items.json`（缺失、非法或条目为空时返回 `None`）。
pub(crate) fn load_codex_handoff_inject_file(stage_dir: &str) -> Option<CodexHandoffInjectFile> {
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

/// 生成诚实的 OpenAI Codex v3 运行时能力声明。
pub fn codex_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::AppServer,
        supports_resume: true,
        supports_fork: false,
        supports_followup: true,
        steering: SteeringMode::InjectLive,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: true,
        supports_compact_instructions: false,
        supports_context_usage: true,
        supports_orthogonal_plan: true,
        supports_native_subagents: true,
        supports_stop_subagent: true,
        supports_live_option_update: true,
        supports_live_permission_callback: true,
        supports_user_input_callback: true,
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
pub(crate) fn upsert_env_case_insensitive(
    env: &mut Vec<(String, String)>,
    key: String,
    value: String,
) {
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    env.push((key, value));
}

/// 解析用户真实 `CODEX_HOME` 源目录（只读继承认证与配置）：
/// 显式参数 > `spec.env` 中的 `CODEX_HOME` > 进程 `CODEX_HOME` > `~/.codex`。
fn resolve_user_codex_home(
    spec: &SessionOpenSpec,
    explicit_home: Option<PathBuf>,
) -> Option<PathBuf> {
    explicit_home
        .filter(|p| !p.as_os_str().is_empty())
        .or_else(|| codex_home_dir(&spec.env))
}

/// 从用户原 `config.toml` 中只读提取已有 `[mcp_servers]` 的键名列表，用于非 priority MCP 同名避让。
pub(crate) fn extract_existing_codex_mcp_keys(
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
    spec: &SessionOpenSpec,
    user_codex_home: Option<PathBuf>,
) -> std::result::Result<PreparedCodexLaunch, String> {
    let source_dir = resolve_user_codex_home(spec, user_codex_home);

    let raw_stage = spec.stage_dir.trim();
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
        let guard = FallbackStageGuard(Some(dir.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(
                |e| {
                    format!(
                        "设置 Codex 兜底临时目录 `{}` 权限 0700 失败: {e}",
                        dir.display()
                    )
                },
            )?;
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
        render_codex_mcp_cli_overrides(&spec.mcp_servers, &existing_user_mcp_keys);
    for arg in &spec.extra_args {
        if !arg.trim().is_empty() {
            cli_args.push(arg.clone());
        }
    }

    let hooks_json = render_codex_hooks_json(&spec.hooks);
    let hooks_bytes = serde_json::to_string_pretty(&hooks_json)
        .map_err(|e| format!("序列化 Codex Overlay hooks.json 失败: {e}"))?;
    let written_hooks = overlay
        .write_atomic_0600("hooks.json", hooks_bytes.as_bytes())
        .map_err(|e| format!("写入 Codex Overlay hooks.json 失败: {e}"))?;
    let canonical_hooks_path = std::fs::canonicalize(&written_hooks).unwrap_or(written_hooks);

    let trust_entries = compute_codex_hook_trust_entries(&canonical_hooks_path, &spec.hooks);
    let merged_config = merge_codex_config_toml(user_config_raw.as_deref(), &trust_entries)
        .map_err(|e| format!("合并 Codex Overlay config.toml 失败: {e}"))?;
    overlay
        .write_atomic_0600("config.toml", merged_config.as_bytes())
        .map_err(|e| format!("写入 Codex Overlay config.toml 失败: {e}"))?;

    let mut env: Vec<(String, String)> =
        Vec::with_capacity(spec.env.len() + mcp_token_env.len() + 4);
    for kv in &spec.env {
        upsert_env_case_insensitive(&mut env, kv.key.clone(), kv.value.clone());
    }
    upsert_env_case_insensitive(
        &mut env,
        "CODEX_HOME".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "codex".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "codex-nested".into());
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
pub(crate) fn collect_codex_skill_extra_roots(skill_roots: &[SkillRootSpec]) -> Vec<String> {
    let mut out = Vec::new();
    for sr in skill_roots {
        let dir = sr.root_dir.trim();
        if !dir.is_empty() && !out.iter().any(|existing: &String| existing == dir) {
            out.push(dir.to_string());
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodexSlashAction {
    Compact,
    Review { instructions: Option<String> },
    NormalTurn,
}

pub fn parse_codex_slash_action(prompt: &str, has_attachments: bool) -> CodexSlashAction {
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

pub fn rewrite_codex_skill_tokens(prompt: &str) -> String {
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
            aliases: Vec::new(),
            insert_only: false,
            source: Some("builtin".into()),
        },
        SlashCommandDescriptor {
            name: "review".into(),
            description: Some("发起 Codex 原生代码审查（review/start）".into()),
            argument_hint: Some("[自定义审查要求，留空则审查未提交变更]".into()),
            kind: "command".into(),
            aliases: Vec::new(),
            insert_only: false,
            source: Some("builtin".into()),
        },
    ]
}

pub fn parse_codex_skills_list(val: &Value) -> Vec<SlashCommandDescriptor> {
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
                aliases: Vec::new(),
                insert_only: false,
                source: scope,
            });
        }
    }
    out
}

pub struct CodexRuntimeImpl;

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

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let Some(binary) = resolve_codex_binary_with_env(spec.binary_path.as_deref(), &spec.env)
        else {
            return Ok(WitResult::Err(
                "未在本机找到 `codex` CLI（已扫描 PATH 及标准安装目录）".into(),
            ));
        };
        match CodexWarmSession::open(spec, binary).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }
}

pub async fn probe_codex_runtime(override_bin: Option<&str>, env: &[EnvPair]) -> RuntimeInfo {
    let bin = resolve_codex_binary_with_env(override_bin, env);
    let Some(bin_path) = bin else {
        let (permission_modes, default_permission_mode) = resolve_codex_permission_modes(None);
        return RuntimeInfo {
            id: "codex".into(),
            display_name: "OpenAI Codex CLI".into(),
            cli_version: None,
            binary_path: None,
            online: false,
            auth: AuthStatus {
                state: AuthState::Unauthenticated,
                account_label: None,
                auth_method: None,
                login_hint: None,
            },
            status_message: Some(
                "未检测到 codex CLI，请安装 OpenAI Codex CLI 或在配置中指定可执行路径".into(),
            ),
            capabilities: codex_capabilities(true),
            permission_modes,
            default_permission_mode,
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

    let (authenticated, account_label, models, skills, config_reqs, rpc_err) = match rpc_probe {
        Ok(res) => (
            res.authenticated || has_api_key_env,
            res.account_label,
            res.models,
            res.skills,
            res.config_requirements,
            None,
        ),
        Err(e) => (has_api_key_env, None, Vec::new(), Vec::new(), None, Some(e)),
    };

    let (permission_modes, default_permission_mode) =
        resolve_codex_permission_modes(config_reqs.as_ref());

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
        auth: AuthStatus {
            state: if authenticated { AuthState::Authenticated } else { AuthState::Unauthenticated },
            account_label,
            auth_method: None,
            login_hint: None,
        },
        status_message,
        capabilities: codex_capabilities(
            models.is_empty()
                || models
                    .iter()
                    .any(|m| !m.supported_reasoning_efforts.is_empty()),
        ),
        permission_modes,
        default_permission_mode,
        models,
        slash_commands,
    }
}

struct CodexProbeResult {
    authenticated: bool,
    account_label: Option<String>,
    models: Vec<ModelDescriptor>,
    skills: Vec<SlashCommandDescriptor>,
    config_requirements: Option<Value>,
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
            let mut got_reqs = false;
            let mut authenticated = false;
            let mut account_label = None;
            let mut models = Vec::new();
            let mut skills = Vec::new();
            let mut config_requirements = None;

            let mut core_done_deadline: Option<tokio::time::Instant> = None;

            loop {
                let next_line = if let Some(deadline) = core_done_deadline {
                    match tokio::time::timeout_at(deadline, lines.next_line()).await {
                        Ok(Ok(Some(line))) => line,
                        _ => break,
                    }
                } else {
                    match lines.next_line().await {
                        Ok(Some(line)) => line,
                        _ => break,
                    }
                };
                let trimmed = next_line.trim();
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
                        json!({ "jsonrpc": "2.0", "id": 5, "method": "configRequirements/read", "params": {} }),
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
                                options: Vec::new(),
                            });
                        }
                    }
                } else if id == Some(4) {
                    got_skills = true;
                    if !v.get("error").is_some_and(|e| !e.is_null()) {
                        skills = parse_codex_skills_list(&v);
                    }
                } else if id == Some(5) {
                    got_reqs = true;
                    if !v.get("error").is_some_and(|e| !e.is_null()) {
                        config_requirements = v.get("result").cloned();
                    }
                }

                if got_account && got_models && got_skills {
                    if got_reqs {
                        break;
                    }
                    // 兼容不响应 configRequirements/read 的旧版 CLI：给短暂宽限，绝不拖死探测
                    if core_done_deadline.is_none() {
                        core_done_deadline =
                            Some(tokio::time::Instant::now() + Duration::from_millis(500));
                    }
                }
            }

            Ok::<_, String>(CodexProbeResult {
                authenticated,
                account_label,
                models,
                skills,
                config_requirements,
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

pub(crate) fn codex_home_dir(env: &[EnvPair]) -> Option<PathBuf> {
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

pub fn build_codex_user_inputs(prompt: &str, attachments: &[AttachmentItem]) -> Vec<Value> {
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

/// 按 UTF-8 字符边界安全保留头部（约 40%）与尾部（约 60%），避免命令日志丢失末尾报错。
pub fn truncate_head_tail_utf8(s: &str, max_bytes: usize) -> String {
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

pub fn extract_codex_item_spec(kind: &str, item: &Value) -> String {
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

pub fn extract_codex_item_output(kind: &str, item: &Value, status_s: &str) -> String {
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

pub(crate) fn is_codex_file_change_kind(kind: &str) -> bool {
    matches!(kind, "fileChange" | "file_change" | "patchApply")
}

pub fn extract_codex_file_change_spec(item: &Value) -> Option<String> {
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

pub fn extract_codex_file_change_output(item: &Value) -> Option<String> {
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

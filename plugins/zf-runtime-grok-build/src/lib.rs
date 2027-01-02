//! xAI Grok Build CLI Runtime 适配器（`grok --no-auto-update agent stdio` v3 长驻热会话 + 受管 `$GROK_HOME` Overlay）。

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus, EnvPair, HookCapabilities, ModelDescriptor, PermissionEnforcement,
    PermissionModeDescriptor, RewindSupport, RuntimeCapability, RuntimeInfo, SessionOpenSpec,
    SideQuestionMode, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog_with_cwd, probe_acp_commands};
use zf_runtime_kit::acp_modes::resolve_acp_permission_modes_with_fallback;
use zf_runtime_kit::acp_v3::{AcpWarmConfig, AcpWarmSession};
use zf_runtime_kit::acp_v3_native::{extract_grok_tool_diff, AcpCompactPolicy, AcpDialectHooks};
use zf_runtime_kit::auth_probe::{
    inspect_json_credentials, lookup_env_override, resolve_env_home, JsonCredentialPresence,
};
use zf_runtime_kit::command_scan::{merge_slash_commands, scan_markdown_commands, CommandScanRoot};
use zf_runtime_kit::materialize::render_command_hooks_json;
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    find_binary_with_extra_dirs, read_cli_version_raw, run_isolated_probe_command,
};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

/// Grok Build 候选可执行文件名。
const GROK_BIN_CANDIDATES: &[&str] = &["grok"];
const GROK_ALWAYS_APPROVE_MODE: &str = "always-approve";

fn grok_extra_bin_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| vec![PathBuf::from(h).join(".grok/bin")])
        .unwrap_or_default()
}

/// Grok Build 启动参数独占的 r4 全放行模式（严禁默认裸传 `--always-approve`）。
pub fn grok_launch_only_permission_modes() -> Vec<PermissionModeDescriptor> {
    vec![PermissionModeDescriptor {
        id: GROK_ALWAYS_APPROVE_MODE.into(),
        label: "Always Approve".into(),
        description: Some("始终自动批准工具调用（需重启会话生效）".into()),
        rank: 4,
        is_plan: false,
        enforcement: PermissionEnforcement::Hybrid,
        requires_restart: true,
    }]
}

/// 生成诚实的 Grok Build v3 运行时能力声明（已通过受管 `$GROK_HOME` Overlay 注入全 4 项原生 Hook）。
pub fn grok_capabilities(
    supports_reasoning_effort: bool,
    supports_steering: bool,
) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::Acp,
        supports_resume: true,
        supports_fork: true,
        supports_followup: true,
        steering: if supports_steering {
            SteeringMode::InjectLive
        } else {
            SteeringMode::None
        },
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: true,
        supports_compact_instructions: false,
        supports_context_usage: true,
        supports_orthogonal_plan: false,
        supports_native_subagents: true,
        supports_stop_subagent: false,
        supports_live_option_update: true,
        supports_live_permission_callback: true,
        supports_user_input_callback: false,
        skill_delivery: SkillDeliveryMode::PromptIndexOnly,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: true,
        },
        rewind: RewindSupport::None,
        supports_staged_rewind: false,
        side_question: SideQuestionMode::EphemeralFork,
        supports_turn_diff: true,
        supports_auto_compaction_toggle: false,
        supports_native_followup_queue: false,
        supports_queue_mode: false,
    }
}

struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

struct PreparedGrokOverlay {
    _overlay: OverlayGuard,
    env: Vec<(String, String)>,
    _fallback_stage: FallbackStageGuard,
}

fn resolve_user_grok_home(req_env: &[EnvPair]) -> Option<PathBuf> {
    if let Some(v) = req_env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("GROK_HOME") && !kv.value.trim().is_empty())
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    if let Some(v) = std::env::var_os("GROK_HOME").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(|h| PathBuf::from(h).join(".grok"))
}

/// 在隔离的 `overlay/hooks/` 目录中只读继承用户已有 Hook 文件（跳过同名受管文件），绝不修改 `~/.grok/hooks`。
fn link_user_grok_hooks(
    source_dir: Option<&Path>,
    overlay_root: &Path,
) -> std::result::Result<(), String> {
    let dst_hooks = overlay_root.join("hooks");
    std::fs::create_dir_all(&dst_hooks)
        .map_err(|e| format!("创建 Grok Overlay hooks 目录失败: {e}"))?;
    let Some(src_root) = source_dir else {
        return Ok(());
    };
    let src_hooks = src_root.join("hooks");
    let entries = match std::fs::read_dir(&src_hooks) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取用户 Grok hooks 目录失败: {e}")),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy() == "zeroflow-hooks.json" {
            continue;
        }
        let dst = dst_hooks.join(&name);
        if dst.symlink_metadata().is_ok() {
            continue;
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(entry.path(), &dst);
        }
        #[cfg(windows)]
        {
            let _ = std::fs::copy(entry.path(), &dst);
        }
    }
    Ok(())
}

/// 构造受管 `GROK_HOME` Overlay 并写入 `hooks/zeroflow-hooks.json`（0600），绝不污染用户 `~/.grok`。
fn prepare_grok_overlay(spec: &SessionOpenSpec) -> std::result::Result<PreparedGrokOverlay, String> {
    let source_dir = resolve_user_grok_home(&spec.env);
    let raw_stage = spec.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Grok stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-grok-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Grok 临时目录 `{}` 失败: {e}", dir.display()))?;
        let guard = FallbackStageGuard(Some(dir.clone()));
        (dir, guard)
    };

    let overlay_dir = stage_dir.join("overlay-grok");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir: source_dir.clone(),
        overlay_dir,
        exclude_entries: vec!["hooks".into()],
        windows_copy_allowlist: vec!["config.toml".into()],
    })
    .map_err(|e| format!("准备 Grok 受管 Overlay 目录失败: {e}"))?;

    link_user_grok_hooks(source_dir.as_deref(), overlay.root())?;
    if !spec.hooks.is_empty() {
        let hooks_json = render_command_hooks_json(&spec.hooks);
        let bytes = serde_json::to_vec_pretty(&hooks_json)
            .map_err(|e| format!("序列化 Grok hooks JSON 失败: {e}"))?;
        overlay
            .write_atomic_0600("hooks/zeroflow-hooks.json", &bytes)
            .map_err(|e| format!("写入 Grok Overlay hooks/zeroflow-hooks.json 失败: {e}"))?;
    }

    let mut env = dedup_env_pairs(&spec.env);
    upsert_env_case_insensitive(
        &mut env,
        "GROK_HOME".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "grok-build".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "nested".into());
    let zf_bin = spec.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty() && !has_non_empty_env_case_insensitive(&env, "ZF_BIN") {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !spec.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !has_non_empty_env_case_insensitive(&env, "ZF_ALLOW_SHELL") {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
    }

    Ok(PreparedGrokOverlay {
        _overlay: overlay,
        env,
        _fallback_stage: fallback_guard,
    })
}

fn upsert_env_case_insensitive(env: &mut Vec<(String, String)>, key: String, value: String) {
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    env.push((key, value));
}

fn has_non_empty_env_case_insensitive(env: &[(String, String)], key: &str) -> bool {
    env.iter()
        .any(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty())
}

fn dedup_env_pairs(pairs: &[EnvPair]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(pairs.len());
    for kv in pairs {
        upsert_env_case_insensitive(&mut out, kv.key.clone(), kv.value.clone());
    }
    out
}

fn resolve_grok_home_from_env(env: &[EnvPair]) -> Option<PathBuf> {
    if let Some(v) = lookup_env_override(env, "GROK_HOME") {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    resolve_env_home(env).map(|h| h.join(".grok"))
}

/// 只读探测 Grok Build 认证状态（基于共享白名单判定 `XAI_API_KEY` / `GROK_API_KEY` 与 `~/.grok` 凭据文件）。
fn resolve_grok_auth_status(online: bool, env: &[EnvPair]) -> AuthStatus {
    const LOGIN_HINT: &str = "grok login";
    if !online {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some(LOGIN_HINT.into()),
        };
    }
    for (env_key, label) in [
        ("XAI_API_KEY", "xai"),
        ("GROK_API_KEY", "grok"),
    ] {
        if lookup_env_override(env, env_key).is_some_and(|v| !v.is_empty()) {
            return AuthStatus {
                state: AuthState::Authenticated,
                account_label: Some(label.into()),
                auth_method: Some("env_api_key".into()),
                login_hint: None,
            };
        }
    }
    let mut saw_empty_json = false;
    if let Some(grok_home) = resolve_grok_home_from_env(env) {
        for file_name in ["auth.json", "credentials.json"] {
            let Ok(raw) = std::fs::read_to_string(grok_home.join(file_name)) else {
                continue;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                saw_empty_json = true;
                continue;
            }
            let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            match inspect_json_credentials(&val) {
                JsonCredentialPresence::HasCredential => {
                    return AuthStatus {
                        state: AuthState::Authenticated,
                        account_label: None,
                        auth_method: Some("auth_file".into()),
                        login_hint: None,
                    };
                }
                JsonCredentialPresence::ExplicitlyEmpty => saw_empty_json = true,
                JsonCredentialPresence::UnknownStructure => {}
            }
        }
    }
    if saw_empty_json {
        AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some(LOGIN_HINT.into()),
        }
    } else {
        AuthStatus {
            state: AuthState::Unknown,
            account_label: None,
            auth_method: None,
            login_hint: Some(LOGIN_HINT.into()),
        }
    }
}

fn scan_grok_local_commands(
    cwd: Option<&str>,
    env: &[EnvPair],
) -> Vec<SlashCommandDescriptor> {
    let mut roots = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        roots.push(CommandScanRoot::project(
            Path::new(dir).join(".grok").join("commands"),
            "project",
        ));
    }
    if let Some(grok_home) = resolve_grok_home_from_env(env) {
        roots.push(CommandScanRoot::user(grok_home.join("commands"), "user"));
    }
    scan_markdown_commands(&roots)
}

/// 构造 Grok Build ACP 启动参数：彻底删除默认 `--always-approve`，仅当用户显式选中 `always-approve` 模式时才附加。
/// `grok --no-auto-update agent [--always-approve] [--effort <level>] [extra_args...] stdio`
pub fn build_grok_acp_args(
    permission_mode: Option<&str>,
    reasoning_effort: Option<&str>,
    extra_args: &[String],
) -> Vec<String> {
    let mut args = vec!["--no-auto-update".to_string(), "agent".to_string()];
    if permission_mode.map(str::trim) == Some(GROK_ALWAYS_APPROVE_MODE) {
        args.push("--always-approve".to_string());
    }
    if let Some(eff) = reasoning_effort.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("--effort".to_string());
        args.push(eff.to_string());
    }
    let blocked = [
        "agent",
        "stdio",
        "headless",
        "serve",
        "leader",
        "--always-approve",
        "--no-auto-update",
    ];
    let blocked_eq_prefixes = ["--always-approve=", "--no-auto-update="];
    for arg in extra_args {
        let trimmed = arg.trim();
        if trimmed.is_empty()
            || blocked.contains(&trimmed)
            || blocked_eq_prefixes.iter().any(|p| trimmed.starts_with(p))
        {
            continue;
        }
        args.push(trimmed.to_string());
    }
    args.push("stdio".to_string());
    args
}

/// 解析 `grok models` 文本输出作为 ACP 模型探测失败时的回退列表。
pub fn parse_grok_models_text(output: &str) -> Vec<ModelDescriptor> {
    let mut out = Vec::new();
    let mut in_available = false;
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.to_ascii_lowercase().starts_with("available models") {
            in_available = true;
            continue;
        }
        if !in_available {
            continue;
        }
        let (is_default, rest) = if let Some(s) = line.strip_prefix('*') {
            (true, s.trim())
        } else if let Some(s) = line.strip_prefix('-') {
            (false, s.trim())
        } else {
            continue;
        };
        let id = rest
            .strip_suffix("(default)")
            .map(str::trim)
            .unwrap_or(rest);
        if id.is_empty() || out.iter().any(|m: &ModelDescriptor| m.id == id) {
            continue;
        }
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name: id.to_string(),
            context_window: 0,
            description: None,
            is_default: is_default || rest.ends_with("(default)"),
            default_reasoning_effort: None,
            supported_reasoning_efforts: Vec::new(),
            options: Vec::new(),
        });
    }
    out
}

pub struct GrokBuildRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for GrokBuildRuntimeImpl {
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
            GROK_BIN_CANDIDATES,
            &env_pairs,
            &grok_extra_bin_dirs(),
        );
        let probe_started = Instant::now();
        let total_budget = Duration::from_secs(6);
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(2)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();
        let launch_only = grok_launch_only_permission_modes();

        let (models, supports_effort, native_modes, native_default, supports_steering, slash_commands) =
            if online {
                let b = bin.as_deref().unwrap();
                let remain = total_budget
                    .saturating_sub(probe_started.elapsed())
                    .min(Duration::from_secs(4));
                // 并发执行 ACP 目录与 `grok models` 被动探测，共享 6s 预算且严禁附加 `--always-approve`。
                let (acp_cat, cli_models_res) = if remain >= Duration::from_millis(200) {
                    tokio::join!(
                        probe_acp_catalog_with_cwd(
                            b,
                            &["--no-auto-update", "agent", "stdio"],
                            &env_pairs,
                            remain,
                            None,
                            true,
                        ),
                        run_isolated_probe_command(b, &["models"], &env_pairs, remain),
                    )
                } else {
                    (None, None)
                };
                let (acp_models, acp_effort, modes, def_mode, steering, acp_cmds) = match acp_cat {
                    Some(cat) => (
                        cat.models,
                        cat.supports_reasoning_effort,
                        cat.permission_modes,
                        cat.default_permission_mode,
                        cat.supports_steering,
                        cat.slash_commands,
                    ),
                    None => (Vec::new(), false, Vec::new(), None, false, Vec::new()),
                };
                let final_models = if !acp_models.is_empty() {
                    acp_models
                } else if let Some((st, stdout, _)) = cli_models_res {
                    if st.success() {
                        parse_grok_models_text(&stdout)
                    } else {
                        Vec::new()
                    }
                } else {
                    Vec::new()
                };
                let local_cmds = scan_grok_local_commands(None, &env);
                (
                    final_models,
                    acp_effort,
                    modes,
                    def_mode,
                    steering,
                    merge_slash_commands(acp_cmds, local_cmds),
                )
            } else {
                (Vec::new(), false, Vec::new(), None, false, Vec::new())
            };

        let (permission_modes, default_permission_mode) =
            resolve_acp_permission_modes_with_fallback(native_modes, native_default, &launch_only);
        let auth = resolve_grok_auth_status(online, &env);

        Ok(RuntimeInfo {
            id: "grok-build".into(),
            display_name: "Grok Build CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            auth,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 grok CLI".into()
            }),
            capabilities: grok_capabilities(supports_effort, supports_steering),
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
        let local_cmds = scan_grok_local_commands(cwd.as_deref(), &env);
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            GROK_BIN_CANDIDATES,
            &env_pairs,
            &grok_extra_bin_dirs(),
        );
        let acp_cmds = match bin.as_deref() {
            Some(b) => {
                let cwd_path = cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(Path::new);
                probe_acp_commands(
                    b,
                    &["--no-auto-update", "agent", "stdio"],
                    cwd_path,
                    &env_pairs,
                    Duration::from_secs(6),
                )
                .await
            }
            None => Vec::new(),
        };
        Ok(merge_slash_commands(acp_cmds, local_cmds))
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&spec.env);
        let Some(binary) = find_binary_with_extra_dirs(
            spec.binary_path.as_deref(),
            GROK_BIN_CANDIDATES,
            &env_pairs,
            &grok_extra_bin_dirs(),
        ) else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `grok` CLI".into()));
        };

        let prepared = match prepare_grok_overlay(&spec) {
            Ok(p) => p,
            Err(err) => return Ok(WitResult::Err(err)),
        };

        let effort = spec
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let args = build_grok_acp_args(
            spec.permission_mode.as_deref(),
            effort.as_deref(),
            &spec.extra_args,
        );
        let env = prepared.env.clone();
        let launched_always = (spec.permission_mode.as_deref().map(str::trim)
            == Some(GROK_ALWAYS_APPROVE_MODE))
        .then(|| GROK_ALWAYS_APPROVE_MODE.to_string());
        let model = (!spec.model.trim().is_empty() && spec.model != "default")
            .then(|| spec.model.clone());
        let cfg = AcpWarmConfig {
            binary,
            args,
            cwd: PathBuf::from(&spec.cwd),
            env,
            runtime_name: "grok-build".into(),
            mcp_servers: spec.mcp_servers,
            tool_policy: spec.tool_policy,
            resume_session_id: spec
                .resume_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            model,
            // 记录启动时的 CLI `--effort`，运行期传相同值可 no-op，切换不同值且 ACP 不支持热切时返回 RequiresRestart
            reasoning_effort: effort,
            permission_mode: spec.permission_mode,
            interaction_mode: spec.interaction_mode,
            extra_options: spec.extra_options,
            system_prompt: Some(spec.system_prompt),
            prepend_system_prompt_on_first_turn: true,
            around_session_open: None,
            launch_only_modes: grok_launch_only_permission_modes(),
            launched_with_restart_only_mode: launched_always,
            effort_requires_restart_if_unsupported_live: true,
            resource_guard: Some(Box::new(prepared)),
            dialect: AcpDialectHooks {
                ignore_usage_during_compaction: false,
                prompt_steers: false,
                compact_via_slash: true,
                compact_policy: AcpCompactPolicy::Always,
                compact_supports_instructions: false,
                fork_rpc_method: Some("x.ai/session/fork"),
                rewind_via_agy_fork_meta: false,
                extract_tool_diff: Some(extract_grok_tool_diff),
                model_context_window_hint: None,
            },
        };

        match AcpWarmSession::open(cfg).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(format!("启动 Grok Build ACP 失败: {err}"))),
        }
    }
}

pub struct GrokBuildRuntimePlugin {
    server: AdapterServer<GrokBuildRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for GrokBuildRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "grok-build")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, GrokBuildRuntimeImpl),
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
    use zf_contracts::zeroflow_runtime::types::{
        InteractionMode, OptionPatch, OptionUpdateOutcome, PermissionReplyDecision, ToolPolicySpec,
        TurnRequest,
    };
    use zf_runtime_kit::contract_test::{run_adapter_contract_suite, ContractFixture};

    #[test]
    fn grok_args_omit_always_approve_by_default_and_place_effort_before_stdio() {
        let default_args = build_grok_acp_args(
            None,
            Some("high"),
            &[
                "--always-approve".into(),
                "--always-approve=true".into(),
                "--no-auto-update=false".into(),
                "--no-leader".into(),
                "stdio".into(),
            ],
        );
        assert_eq!(
            default_args,
            vec![
                "--no-auto-update",
                "agent",
                "--effort",
                "high",
                "--no-leader",
                "stdio"
            ]
        );

        let r4_args = build_grok_acp_args(Some("always-approve"), Some("high"), &[]);
        assert_eq!(
            r4_args,
            vec![
                "--no-auto-update",
                "agent",
                "--always-approve",
                "--effort",
                "high",
                "stdio"
            ]
        );
    }

    #[test]
    fn grok_models_text_parser_handles_default_marker() {
        let sample = "\nDefault model: magpie/auto/gemini-4-neon\n\nAvailable models:\n  - grok-4.6\n  * magpie/auto/gemini-4-neon (default)\n";
        let models = parse_grok_models_text(sample);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "grok-4.6");
        assert!(!models[0].is_default);
        assert_eq!(models[1].id, "magpie/auto/gemini-4-neon");
        assert!(models[1].is_default);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_passes_v3_contract_suite_without_default_always_approve() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let args_log = tmp.path().join("grok-args.log");
        let fake_grok = tmp.path().join("grok");
        std::fs::write(
            &fake_grok,
            format!(
                r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
with open({log:?}, "a") as f:
    f.write(" ".join(args) + "\n")
if args == ["--version"]:
    print("grok 0.8.0")
    sys.exit(0)
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {{}})
    if method == "initialize":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1,"_meta":{{"modelState":{{"availableModels":[{{"modelId":"grok-4.6","name":"Grok 4.6"}}]}}}}}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"grok-s1"}}}}), flush=True)
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "perm":
            print(json.dumps({{"jsonrpc":"2.0","id":801,"method":"session/request_permission","params":{{"sessionId":"grok-s1","toolCall":{{"toolCallId":"c1","name":"Bash","kind":"execute","rawInput":{{"command":"echo grok"}}}},"options":[{{"optionId":"always","kind":"allow_always"}},{{"optionId":"once","kind":"allow_once"}},{{"optionId":"deny","kind":"reject_once"}}]}}}}), flush=True)
            rep = json.loads(sys.stdin.readline())
            assert rep["result"]["outcome"]["optionId"] == "once"
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif text == "subagent":
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"grok-s1","update":{{"sessionUpdate":"subagent_update","subagentId":"grok-sub","title":"Sub","status":"completed"}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif text == "interrupt":
            for cl in sys.stdin:
                if json.loads(cl.strip()).get("method") == "session/cancel":
                    print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"cancelled"}}}}), flush=True)
                    break
        else:
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                log = args_log.display().to_string()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_grok, std::fs::Permissions::from_mode(0o755)).unwrap();

        struct GrokTestWrapper {
            bin: PathBuf,
        }
        #[zpf_sdk::async_trait]
        impl Adapter for GrokTestWrapper {
            async fn probe(&self) -> Result<RuntimeInfo> {
                GrokBuildRuntimeImpl
                    .probe_with_config(Some(self.bin.display().to_string()), vec![])
                    .await
            }
            async fn probe_with_config(
                &self,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<RuntimeInfo> {
                GrokBuildRuntimeImpl
                    .probe_with_config(binary_path, env)
                    .await
            }
            async fn probe_commands(
                &self,
                cwd: Option<String>,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<Vec<SlashCommandDescriptor>> {
                GrokBuildRuntimeImpl
                    .probe_commands(cwd, binary_path, env)
                    .await
            }
            async fn open_session(
                &self,
                mut spec: SessionOpenSpec,
            ) -> Result<WitResult<AgentSession, String>> {
                spec.binary_path = Some(self.bin.display().to_string());
                GrokBuildRuntimeImpl.open_session(spec).await
            }
        }

        let adapter = GrokTestWrapper { bin: fake_grok };
        let open_spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "grok-4.6".into(),
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: None,
            extra_args: vec![],
            system_prompt: String::new(),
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
        let mk = |p: &str| TurnRequest {
            prompt: p.into(),
            attachments: vec![],
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };
        let mut fixture = ContractFixture::new(
            open_spec,
            mk("t1"),
            mk("t2"),
            OptionPatch {
                model: None,
                reasoning_effort: None,
                clear_reasoning_effort: false,
                permission_mode: Some(GROK_ALWAYS_APPROVE_MODE.into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids = vec![
            "ask".into(),
            "accept-edits".into(),
            "full-access".into(),
            GROK_ALWAYS_APPROVE_MODE.into(),
        ];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::RequiresRestart);
        fixture.permission_turn = Some(mk("perm"));
        fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
        fixture.subagent_turn = Some(mk("subagent"));
        fixture.interrupt_turn = Some(mk("interrupt"));

        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("grok-build 插件必须通过全部 5 项标准契约测试");

        let logged = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            !logged.contains("--always-approve"),
            "探测与默认会话绝不得传递 --always-approve: {logged}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_same_effort_update_options_does_not_require_restart() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_grok = tmp.path().join("grok");
        std::fs::write(
            &fake_grok,
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"grok-eff-1"}}), flush=True)
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_grok, std::fs::Permissions::from_mode(0o755)).unwrap();

        let spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "grok-4.6".into(),
            reasoning_effort: Some("high".into()),
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: Some(fake_grok.display().to_string()),
            extra_args: vec![],
            system_prompt: String::new(),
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

        let sess = match GrokBuildRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("{e}"),
        };

        let same = sess
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: Some("high".into()),
                    clear_reasoning_effort: false,
                    permission_mode: None,
                    interaction_mode: None,
                    extra_options: vec![],
                },
                zpf_sdk::InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(same, WitResult::Ok(OptionUpdateOutcome::AppliedLive)));

        let changed = sess
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: Some("low".into()),
                    clear_reasoning_effort: false,
                    permission_mode: None,
                    interaction_mode: None,
                    extra_options: vec![],
                },
                zpf_sdk::InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(
            changed,
            WitResult::Ok(OptionUpdateOutcome::RequiresRestart)
        ));

        let _ = sess.close(zpf_sdk::InvokeOpts::default()).await.unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_probe_commands_uses_acp_and_local_markdown() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("proj");
        let grok_home = tmp.path().join("grok-home");
        std::fs::create_dir_all(cwd.join(".grok/commands")).unwrap();
        std::fs::create_dir_all(&grok_home).unwrap();
        std::fs::write(
            cwd.join(".grok/commands/local-g.md"),
            "---\ndescription: Local grok cmd\n---\nRun g\n",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".grok/commands/audit.md"),
            "---\ndescription: Local audit template\n---\nAudit $1\n",
        )
        .unwrap();

        let fake_grok = tmp.path().join("grok-cmds");
        std::fs::write(
            &fake_grok,
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({
            "jsonrpc":"2.0",
            "method":"session/update",
            "params":{
                "sessionId":"g-cmd-1",
                "update":{
                    "sessionUpdate":"available_commands_update",
                    "availableCommands":[
                        {"name":"audit","description":"Native audit"},
                        {"name":"mcp__xai__search","description":"xAI search prompt"}
                    ]
                }
            }
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"g-cmd-1"}}), flush=True)
    elif method in ("session/close", "session/delete"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_grok, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cmds = GrokBuildRuntimeImpl
            .probe_commands(
                Some(cwd.display().to_string()),
                Some(fake_grok.display().to_string()),
                vec![EnvPair { key: "GROK_HOME".into(), value: grok_home.display().to_string() }],
            )
            .await
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"audit"), "应包含 ACP audit 命令: {names:?}");
        assert!(names.contains(&"local-g"), "应包含本地 .grok/commands 命令: {names:?}");
        assert!(!cmds.iter().find(|c| c.name == "audit").unwrap().insert_only);
        assert_eq!(cmds.iter().find(|c| c.name == "mcp__xai__search").unwrap().kind, "mcp_prompt");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_auth_status_reports_xai_api_key_and_unknown_without_creds() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let grok_home = tmp.path().join("grok-home");
        std::fs::create_dir_all(&grok_home).unwrap();
        let fake_grok = tmp.path().join("grok-auth");
        std::fs::write(
            &fake_grok,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'grok 0.8.0'; exit 0; fi\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_grok, std::fs::Permissions::from_mode(0o755)).unwrap();

        let base_env = |xai_key: &str| {
            vec![
                EnvPair { key: "GROK_HOME".into(), value: grok_home.display().to_string() },
                EnvPair { key: "XAI_API_KEY".into(), value: xai_key.into() },
                EnvPair { key: "GROK_API_KEY".into(), value: String::new() },
            ]
        };

        let unknown = GrokBuildRuntimeImpl
            .probe_with_config(Some(fake_grok.display().to_string()), base_env(""))
            .await
            .unwrap();
        assert_eq!(unknown.auth.state, AuthState::Unknown);

        let authed = GrokBuildRuntimeImpl
            .probe_with_config(Some(fake_grok.display().to_string()), base_env("xai-test-key"))
            .await
            .unwrap();
        assert_eq!(authed.auth.state, AuthState::Authenticated);

        std::fs::write(grok_home.join("auth.json"), "{}").unwrap();
        let unauth = GrokBuildRuntimeImpl
            .probe_with_config(Some(fake_grok.display().to_string()), base_env(""))
            .await
            .unwrap();
        assert_eq!(unauth.auth.state, AuthState::Unauthenticated);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn grok_native_v3_2_xai_fork_tool_diff_and_reject_rewind() {
        use std::os::unix::fs::PermissionsExt;
        use zf_contracts::zeroflow_runtime::types::{
            AgentEvent, ForkRequest, RewindAction, RewindRequest,
        };
        use zpf_sdk::InvokeOpts;

        let cap = grok_capabilities(true, false);
        assert!(cap.supports_context_usage);
        assert!(cap.supports_compact);
        assert!(!cap.supports_compact_instructions);
        assert!(cap.supports_fork);
        assert!(cap.supports_turn_diff);
        assert_eq!(cap.rewind, RewindSupport::None);
        assert_eq!(cap.side_question, SideQuestionMode::EphemeralFork);

        let tmp = tempfile::tempdir().unwrap();
        let fake_grok = tmp.path().join("grok-native");
        std::fs::write(
            &fake_grok,
            r#"#!/usr/bin/env python3
import json, sys
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"grok-n1"}}), flush=True)
    elif method == "x.ai/session/fork":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"grok-fork-99"}}), flush=True)
    elif method == "session/prompt":
        print(json.dumps({
            "jsonrpc":"2.0","method":"session/update",
            "params":{
                "sessionId":"grok-n1",
                "update":{
                    "sessionUpdate":"tool_call_update",
                    "toolCallId":"tc-1",
                    "name":"Write",
                    "kind":"edit",
                    "status":"completed",
                    "content":[{"type":"diff","path":"hello.txt","oldText":None,"newText":"hi\n"}]
                }
            }
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_grok, std::fs::Permissions::from_mode(0o755)).unwrap();

        let spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage-n").display().to_string(),
            model: "default".into(),
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: Some(fake_grok.display().to_string()),
            extra_args: vec![],
            system_prompt: String::new(),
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
        let sess = match GrokBuildRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();
        let tid = match sess
            .start_turn(
                TurnRequest {
                    prompt: "create file".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: vec![],
                    system_note: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut saw_diff = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TurnDiff(td) => {
                    assert_eq!(td.files[0].status, "added");
                    assert_eq!(td.files[0].path, "hello.txt");
                    saw_diff = true;
                }
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("{:?}", f.error),
                _ => {}
            }
        }
        assert!(saw_diff, "Grok 必须发射 TurnDiff");
        let cached = sess.get_session_diff(InvokeOpts::default()).await.unwrap();
        assert!(matches!(cached, WitResult::Ok(Some(ref d)) if d.files.len() == 1));

        let forked = sess
            .fork(
                ForkRequest {
                    at_checkpoint: None,
                    ephemeral: false,
                    model_override: None,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(forked, WitResult::Ok(ref r) if r.session_id == "grok-fork-99"));

        let rew = sess
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: None,
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(rew, WitResult::Err(_)), "Grok rewind=None 必须返回 Err");

        let _ = sess.close(InvokeOpts::default()).await.unwrap();
    }
}

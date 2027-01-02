//! Google Antigravity (`agy`) CLI Runtime 适配器（`agy acp` v3 长驻热会话 + `--gemini-dir` 受管 Overlay Hooks + 原生 MCP / Skill 目录）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus, EnvPair, HookCapabilities, HookEventKind, HookSpec, ModelDescriptor,
    PermissionEnforcement, PermissionModeDescriptor, RewindSupport, RuntimeCapability, RuntimeInfo,
    SessionOpenSpec, SideQuestionMode, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode,
    TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog_with_cwd, probe_acp_commands};
use zf_runtime_kit::acp_modes::resolve_acp_permission_modes_with_fallback;
use zf_runtime_kit::acp_v3::{AcpWarmConfig, AcpWarmSession};
use zf_runtime_kit::acp_v3_native::{has_compact_slash_command, AcpCompactPolicy, AcpDialectHooks};
use zf_runtime_kit::auth_probe::{
    inspect_json_credentials, lookup_env_override, resolve_env_home, JsonCredentialPresence,
};
use zf_runtime_kit::command_scan::{merge_slash_commands, scan_markdown_commands, CommandScanRoot};
use zf_runtime_kit::materialize::shell_join_command;
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    find_binary_with_extra_dirs, read_cli_version_raw, run_isolated_probe_command,
};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

const AGY_BIN_CANDIDATES: &[&str] = &["agy"];
const AGY_SKIP_PERMISSIONS_MODE: &str = "dangerously-skip-permissions";

type BinaryMetaKey = (PathBuf, Option<(u64, Option<SystemTime>)>);

fn binary_meta_key(bin: &Path) -> BinaryMetaKey {
    let meta = std::fs::metadata(bin)
        .ok()
        .map(|m| (m.len(), m.modified().ok()));
    (bin.to_path_buf(), meta)
}

fn agy_probed_compact_cache() -> &'static Mutex<HashMap<BinaryMetaKey, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<BinaryMetaKey, bool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_agy_probed_compact(bin: &Path, enabled: bool) {
    if let Ok(mut map) = agy_probed_compact_cache().lock() {
        map.insert(binary_meta_key(bin), enabled);
    }
}

fn lookup_agy_probed_compact(bin: &Path) -> Option<bool> {
    agy_probed_compact_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(&binary_meta_key(bin)).copied())
}

fn agy_extra_bin_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
    {
        dirs.push(home.join(".antigravity/antigravity/bin"));
        #[cfg(target_os = "macos")]
        dirs.push(home.join("Library/Application Support/Antigravity/bin"));
    }
    dirs
}

/// Antigravity 启动参数独占的 r4 全放行模式（严禁默认开启，仅用户显式选中时传参并标 `requires_restart = true`）。
pub fn agy_launch_only_permission_modes() -> Vec<PermissionModeDescriptor> {
    vec![PermissionModeDescriptor {
        id: AGY_SKIP_PERMISSIONS_MODE.into(),
        label: "Dangerously Skip Permissions".into(),
        description: Some("跳过权限确认（需重启会话生效）".into()),
        rank: 4,
        is_plan: false,
        enforcement: PermissionEnforcement::Hybrid,
        requires_restart: true,
    }]
}

/// 生成诚实的 Antigravity (`agy acp`) v3 运行时能力声明。
pub fn agy_capabilities(
    supports_reasoning_effort: bool,
    supports_compact: bool,
) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::Acp,
        supports_resume: true,
        supports_fork: true,
        supports_followup: true,
        steering: SteeringMode::InjectLive,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact,
        supports_compact_instructions: supports_compact,
        supports_context_usage: true,
        supports_orthogonal_plan: false,
        supports_native_subagents: true,
        supports_stop_subagent: false,
        supports_live_option_update: true,
        supports_live_permission_callback: true,
        supports_user_input_callback: false,
        skill_delivery: SkillDeliveryMode::NativeRoots,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: false,
        },
        rewind: RewindSupport::HistoryOnly,
        supports_staged_rewind: false,
        side_question: SideQuestionMode::EphemeralFork,
        supports_turn_diff: false,
        supports_auto_compaction_toggle: false,
        supports_native_followup_queue: false,
        supports_queue_mode: false,
    }
}

/// 合并用户原有 Antigravity `config/hooks.json` 与 ZeroFlow 受管命名 Hook 组（`zeroflow-managed`）。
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

struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

struct PreparedAgyEnv {
    _overlay: OverlayGuard,
    gemini_dir: PathBuf,
    env: Vec<(String, String)>,
    _fallback_stage: FallbackStageGuard,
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

fn resolve_user_gemini_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(|h| PathBuf::from(h).join(".gemini"))
}

/// 只读探测 Antigravity 认证状态：基于共享白名单判定，不可离线确认时诚实返回 `Unknown`。
fn resolve_agy_auth_status(online: bool, env: &[EnvPair]) -> AuthStatus {
    const LOGIN_HINT: &str = "agy auth login";
    if !online {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some(LOGIN_HINT.into()),
        };
    }
    for (env_key, label) in [
        ("GEMINI_API_KEY", "gemini"),
        ("GOOGLE_API_KEY", "google"),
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
    if let Some(home) = resolve_env_home(env) {
        let candidates = [
            home.join(".gemini/oauth_creds.json"),
            home.join(".gemini/google_accounts.json"),
            home.join(".agy/auth.json"),
        ];
        for path in candidates {
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                saw_empty_json = true;
                continue;
            }
            let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            match inspect_json_credentials(&val) {
                JsonCredentialPresence::HasCredential => {
                    return AuthStatus {
                        state: AuthState::Authenticated,
                        account_label: None,
                        auth_method: Some("oauth_file".into()),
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

fn scan_agy_local_commands(cwd: Option<&str>, env: &[EnvPair]) -> Vec<SlashCommandDescriptor> {
    let mut roots = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        roots.push(CommandScanRoot::project(
            Path::new(dir).join(".agy").join("commands"),
            "project",
        ));
    }
    if let Some(home) = resolve_env_home(env) {
        roots.push(CommandScanRoot::user(home.join(".agy/commands"), "user"));
    }
    scan_markdown_commands(&roots)
}

/// 在隔离的 `overlay/config/` 目录中只读符号链接继承用户 `~/.gemini/config/*`（跳过 `hooks.json`），绝不触碰用户原目录。
fn link_user_gemini_config_entries(
    source_gemini_dir: Option<&Path>,
    overlay_root: &Path,
) -> std::result::Result<(), String> {
    let dst_cfg = overlay_root.join("config");
    std::fs::create_dir_all(&dst_cfg)
        .map_err(|e| format!("创建 Antigravity Overlay config 目录失败: {e}"))?;
    let Some(src_root) = source_gemini_dir else {
        return Ok(());
    };
    let src_cfg = src_root.join("config");
    let entries = match std::fs::read_dir(&src_cfg) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取用户 ~/.gemini/config 失败: {e}")),
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy() == "hooks.json" {
            continue;
        }
        let dst = dst_cfg.join(&name);
        if dst.symlink_metadata().is_ok() {
            continue;
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(entry.path(), &dst);
        }
        #[cfg(windows)]
        {
            let src_path = entry.path();
            if src_path.is_dir() {
                let _ = std::os::windows::fs::symlink_dir(&src_path, &dst);
            } else {
                let _ = std::fs::copy(&src_path, &dst);
            }
        }
    }
    Ok(())
}

/// 构造受管 `--gemini-dir` Overlay，合并写入 `config/hooks.json`（0600），绝不污染 `~/.gemini`。
fn prepare_agy_overlay(spec: &SessionOpenSpec) -> std::result::Result<PreparedAgyEnv, String> {
    let source_dir = resolve_user_gemini_dir();
    let raw_stage = spec.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Antigravity stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-agy-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Antigravity 临时目录 `{}` 失败: {e}", dir.display()))?;
        let guard = FallbackStageGuard(Some(dir.clone()));
        (dir, guard)
    };

    let overlay_dir = stage_dir.join("overlay-agy-gemini");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir: source_dir.clone(),
        overlay_dir,
        exclude_entries: vec!["config".into()],
        windows_copy_allowlist: vec!["oauth_creds.json".into(), "google_accounts.json".into()],
    })
    .map_err(|e| format!("准备 Antigravity 受管 Overlay 目录失败: {e}"))?;

    link_user_gemini_config_entries(source_dir.as_deref(), overlay.root())?;

    let user_hooks_raw = source_dir
        .as_ref()
        .and_then(|src| std::fs::read_to_string(src.join("config").join("hooks.json")).ok());
    let merged_hooks = merge_agy_hooks_json(user_hooks_raw.as_deref(), &spec.hooks);
    if !merged_hooks
        .as_object()
        .map(|m| m.is_empty())
        .unwrap_or(true)
    {
        let bytes = serde_json::to_vec_pretty(&merged_hooks)
            .map_err(|e| format!("序列化 Antigravity Overlay hooks.json 失败: {e}"))?;
        overlay
            .write_atomic_0600("config/hooks.json", &bytes)
            .map_err(|e| format!("写入 Antigravity Overlay config/hooks.json 失败: {e}"))?;
    }

    let mut env = dedup_env_pairs(&spec.env);
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "agy".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "flat".into());
    let zf_bin = spec.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty() && !has_non_empty_env_case_insensitive(&env, "ZF_BIN") {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !spec.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !has_non_empty_env_case_insensitive(&env, "ZF_ALLOW_SHELL") {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
    }

    let gemini_dir = overlay.root().to_path_buf();
    Ok(PreparedAgyEnv {
        _overlay: overlay,
        gemini_dir,
        env,
        _fallback_stage: fallback_guard,
    })
}

/// 构造 `agy acp` 启动参数（包含 `--gemini-dir` 受管 Overlay、`--add-dir` Skill 目录与按需策略标志）。
/// 严禁默认裸传 `--dangerously-skip-permissions`：仅当用户显式选中 `dangerously-skip-permissions` 模式时才附加。
pub fn build_agy_acp_args(spec: &SessionOpenSpec, gemini_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "acp".to_string(),
        "--gemini-dir".to_string(),
        gemini_dir.display().to_string(),
    ];

    if spec.permission_mode.as_deref().map(str::trim) == Some(AGY_SKIP_PERMISSIONS_MODE) {
        args.push("--dangerously-skip-permissions".to_string());
    }
    if !spec.tool_policy.allow_shell {
        args.push("--sandbox".to_string());
    }

    let mut added_dirs = Vec::new();
    for sr in &spec.skill_roots {
        let dir = if !sr.plugin_dir.trim().is_empty() {
            sr.plugin_dir.trim()
        } else {
            sr.root_dir.trim()
        };
        if !dir.is_empty() && !added_dirs.iter().any(|d| d == dir) {
            added_dirs.push(dir.to_string());
            args.push("--add-dir".to_string());
            args.push(dir.to_string());
        }
    }

    let blocked = [
        "acp",
        "-p",
        "--print",
        "--prompt",
        "-i",
        "--prompt-interactive",
        "--gemini-dir",
        "--gemini_dir",
        "--dangerously-skip-permissions",
    ];
    let blocked_eq_prefixes = [
        "-p=",
        "--print=",
        "--prompt=",
        "-i=",
        "--prompt-interactive=",
        "--gemini-dir=",
        "--gemini_dir=",
        "--dangerously-skip-permissions=",
    ];
    let mut skip_next = false;
    for arg in &spec.extra_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if blocked.contains(&trimmed) {
            if matches!(
                trimmed,
                "--gemini-dir" | "--gemini_dir" | "-p" | "--print" | "--prompt"
            ) {
                skip_next = true;
            }
            continue;
        }
        if blocked_eq_prefixes.iter().any(|p| trimmed.starts_with(p)) {
            continue;
        }
        args.push(trimmed.to_string());
    }

    args
}

/// 解析 `agy models` 输出（每行 `id\tdisplay_name` 或单列 `id`），跳过提示性横幅行。
pub fn parse_agy_models_output(output: &str) -> Vec<ModelDescriptor> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for raw in output.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Fetching ")
            || trimmed.starts_with("Available ")
            || trimmed.starts_with("Error:")
        {
            continue;
        }
        let (id, display_name) = match raw.split_once('\t') {
            Some((id_part, rest)) => {
                let id = id_part.trim();
                let label = rest.split('\t').next().map(str::trim).unwrap_or("");
                (id, if label.is_empty() { id } else { label })
            }
            None => (trimmed, trimmed),
        };
        if id.is_empty() || !seen.insert(id.to_string()) {
            continue;
        }
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name: display_name.to_string(),
            context_window: 0,
            description: None,
            is_default: false,
            default_reasoning_effort: None,
            // 留空交由第 1 节折叠引擎从真实变体后缀推导，严禁硬编码 5 档思考等级。
            supported_reasoning_efforts: Vec::new(),
            options: Vec::new(),
        });
    }
    out
}

pub struct AgyRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for AgyRuntimeImpl {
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
            AGY_BIN_CANDIDATES,
            &env_pairs,
            &agy_extra_bin_dirs(),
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
        let launch_only = agy_launch_only_permission_modes();

        let (
            models,
            acp_supports_effort,
            native_modes,
            native_default,
            supports_compact,
            slash_commands,
        ) = if online {
            let b = bin.as_deref().unwrap();
            let acp_timeout = total_budget
                .saturating_sub(probe_started.elapsed())
                .min(Duration::from_secs(4));
            let (cli_models_res, acp_cat) = if acp_timeout >= Duration::from_millis(200) {
                // 并行执行模型列表与 ACP 目录被动探测并共享 6s 预算；被动探测严禁附加 `--dangerously-skip-permissions`。
                tokio::join!(
                    run_isolated_probe_command(b, &["models"], &env_pairs, acp_timeout),
                    probe_acp_catalog_with_cwd(b, &["acp"], &env_pairs, acp_timeout, None, true),
                )
            } else {
                (None, None)
            };
            let cli_models = match cli_models_res {
                Some((st, stdout, _)) if st.success() || !stdout.trim().is_empty() => {
                    parse_agy_models_output(&stdout)
                }
                _ => Vec::new(),
            };
            let (acp_models, acp_effort, modes, def_mode, cmds) = match acp_cat {
                Some(c) => (
                    c.models,
                    c.supports_reasoning_effort,
                    c.permission_modes,
                    c.default_permission_mode,
                    c.slash_commands,
                ),
                None => (Vec::new(), false, Vec::new(), None, Vec::new()),
            };
            // 默认支持原生 /compact；仅当动态探测到非空 ACP 命令表且不包含 `compact` 时诚实降级
            let supports_compact = if cmds.is_empty() {
                true
            } else {
                has_compact_slash_command(&cmds)
            };
            record_agy_probed_compact(b, supports_compact);
            let final_models = if !cli_models.is_empty() {
                cli_models
            } else {
                acp_models
            };
            let local_cmds = scan_agy_local_commands(None, &env);
            let merged_cmds = merge_slash_commands(cmds, local_cmds);
            (
                final_models,
                acp_effort,
                modes,
                def_mode,
                supports_compact,
                merged_cmds,
            )
        } else {
            (Vec::new(), false, Vec::new(), None, true, Vec::new())
        };

        let supports_effort = acp_supports_effort
            || models
                .iter()
                .any(|m| !m.supported_reasoning_efforts.is_empty());
        let (permission_modes, default_permission_mode) =
            resolve_acp_permission_modes_with_fallback(native_modes, native_default, &launch_only);
        let auth = resolve_agy_auth_status(online, &env);

        Ok(RuntimeInfo {
            id: "agy".into(),
            display_name: "Antigravity CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            auth,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 agy CLI".into()
            }),
            capabilities: agy_capabilities(supports_effort, supports_compact),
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
        let local_cmds = scan_agy_local_commands(cwd.as_deref(), &env);
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            AGY_BIN_CANDIDATES,
            &env_pairs,
            &agy_extra_bin_dirs(),
        );
        let acp_cmds = match bin.as_deref() {
            Some(b) => {
                let cwd_path = cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(Path::new);
                probe_acp_commands(b, &["acp"], cwd_path, &env_pairs, Duration::from_secs(6)).await
            }
            None => Vec::new(),
        };
        Ok(merge_slash_commands(acp_cmds, local_cmds))
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&spec.env);
        let Some(binary) = find_binary_with_extra_dirs(
            spec.binary_path.as_deref(),
            AGY_BIN_CANDIDATES,
            &env_pairs,
            &agy_extra_bin_dirs(),
        ) else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `agy` CLI".into()));
        };

        let prepared = match prepare_agy_overlay(&spec) {
            Ok(p) => p,
            Err(err) => return Ok(WitResult::Err(err)),
        };

        let args = build_agy_acp_args(&spec, &prepared.gemini_dir);
        let env = prepared.env.clone();
        let launched_skip = (spec.permission_mode.as_deref().map(str::trim)
            == Some(AGY_SKIP_PERMISSIONS_MODE))
        .then(|| AGY_SKIP_PERMISSIONS_MODE.to_string());
        let model = (!spec.model.trim().is_empty() && spec.model != "default")
            .then(|| spec.model.clone());
        let initial_compact = lookup_agy_probed_compact(&binary).unwrap_or(true);
        let cfg = AcpWarmConfig {
            binary,
            args,
            cwd: PathBuf::from(&spec.cwd),
            env,
            runtime_name: "agy".into(),
            mcp_servers: spec.mcp_servers,
            tool_policy: spec.tool_policy,
            resume_session_id: spec
                .resume_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            model,
            reasoning_effort: spec
                .reasoning_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            permission_mode: spec.permission_mode,
            interaction_mode: spec.interaction_mode,
            extra_options: spec.extra_options,
            system_prompt: Some(spec.system_prompt),
            prepend_system_prompt_on_first_turn: true,
            around_session_open: None,
            launch_only_modes: agy_launch_only_permission_modes(),
            launched_with_restart_only_mode: launched_skip,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: Some(Box::new(prepared)),
            dialect: AcpDialectHooks {
                ignore_usage_during_compaction: true,
                prompt_steers: true,
                compact_via_slash: initial_compact,
                compact_policy: AcpCompactPolicy::DefaultEnabledUnlessOmitted {
                    initial_enabled: initial_compact,
                },
                compact_supports_instructions: true,
                fork_rpc_method: Some("session/fork"),
                rewind_via_agy_fork_meta: true,
                extract_tool_diff: None,
                model_context_window_hint: None,
            },
        };

        match AcpWarmSession::open(cfg).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(format!("启动 Antigravity ACP 失败: {err}"))),
        }
    }
}

pub struct AgyRuntimePlugin {
    server: AdapterServer<AgyRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for AgyRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "agy")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, AgyRuntimeImpl),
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
        InteractionMode, OptionPatch, OptionUpdateOutcome, PermissionReplyDecision, SkillRootSpec,
        ToolPolicySpec, TurnRequest,
    };
    use zf_runtime_kit::contract_test::{run_adapter_contract_suite, ContractFixture};

    fn sample_open_spec(cwd: &Path, stage_dir: &Path, permission_mode: Option<&str>) -> SessionOpenSpec {
        SessionOpenSpec {
            cwd: cwd.display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "auto/gemini-4-neon:high".into(),
            reasoning_effort: Some("high".into()),
            permission_mode: permission_mode.map(ToString::to_string),
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: None,
            extra_args: vec![
                "--gemini-dir".into(),
                "/bad".into(),
                "--gemini-dir=/bad-eq".into(),
                "--dangerously-skip-permissions".into(),
                "--dangerously-skip-permissions=true".into(),
                "--disable-telemetry".into(),
            ],
            system_prompt: String::new(),
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![SkillRootSpec {
                id: "s1".into(),
                root_dir: "/tmp/stage/flat".into(),
                plugin_dir: "/tmp/stage/plugin".into(),
            }],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec![],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
        }
    }

    #[test]
    fn parses_agy_models_tab_separated_output() {
        let sample = "Fetching available models...\nauto/gemini-4-neon:high\tGemini 4 Neon · routing group (High)\ncodex/gpt-6.2-sol:low\tGPT-6.2 Sol · ChatGPT (Low)\n";
        let models = parse_agy_models_output(sample);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "auto/gemini-4-neon:high");
        assert_eq!(
            models[0].display_name,
            "Gemini 4 Neon · routing group (High)"
        );
        assert_eq!(models[1].id, "codex/gpt-6.2-sol:low");
    }

    #[test]
    fn agy_acp_args_omit_skip_permissions_by_default_and_only_pass_when_explicitly_selected() {
        let default_spec = sample_open_spec(Path::new("/tmp/ws"), Path::new("/tmp/stage"), None);
        let default_args = build_agy_acp_args(&default_spec, Path::new("/tmp/stage/overlay-agy"));
        assert_eq!(default_args[0], "acp");
        assert!(default_args.contains(&"--gemini-dir".to_string()));
        assert!(default_args.contains(&"/tmp/stage/overlay-agy".to_string()));
        assert!(!default_args.contains(&"/bad".to_string()));
        assert!(!default_args.iter().any(|a| a.contains("/bad-eq")));
        assert!(
            !default_args
                .iter()
                .any(|a| a.starts_with("--dangerously-skip-permissions")),
            "默认启动严禁裸传 --dangerously-skip-permissions: {default_args:?}"
        );
        assert!(default_args.contains(&"/tmp/stage/plugin".to_string()));
        assert!(default_args.contains(&"--disable-telemetry".to_string()));

        let r4_spec = sample_open_spec(
            Path::new("/tmp/ws"),
            Path::new("/tmp/stage"),
            Some("dangerously-skip-permissions"),
        );
        let r4_args = build_agy_acp_args(&r4_spec, Path::new("/tmp/stage/overlay-agy"));
        assert_eq!(
            r4_args
                .iter()
                .filter(|a| a.as_str() == "--dangerously-skip-permissions")
                .count(),
            1,
            "仅当用户显式选中 r4 模式时传一次 --dangerously-skip-permissions"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_passes_v3_contract_suite_and_requires_restart_for_skip_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let args_log = tmp.path().join("agy-args.log");
        let fake_agy = tmp.path().join("fake-agy");
        std::fs::write(
            &fake_agy,
            format!(
                r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
with open({log:?}, "a") as f:
    f.write(" ".join(args) + "\n")
if args == ["--version"]:
    print("agy 1.2.0")
    sys.exit(0)
if args == ["models"]:
    print("auto/gemini-4-neon:high\tGemini 4 Neon")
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
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1,"_meta":{{"steering":{{"supported":True}}}}}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"agy-s1","modes":{{"currentModeId":"default","availableModes":[{{"id":"default","name":"Default"}},{{"id":"accept-edits","name":"Accept Edits"}},{{"id":"plan","name":"Plan"}},{{"id":"auto","name":"Auto"}}]}}}}}}), flush=True)
    elif method == "session/set_mode" or method == "session/set_model" or method == "session/set_config_option" or method == "session/close":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "perm":
            print(json.dumps({{"jsonrpc":"2.0","id":501,"method":"session/request_permission","params":{{"sessionId":"agy-s1","toolCall":{{"toolCallId":"c1","name":"Bash","kind":"execute","rawInput":{{"command":"echo ok"}}}},"options":[{{"optionId":"always","kind":"allow_always"}},{{"optionId":"once","kind":"allow_once"}},{{"optionId":"deny","kind":"reject_once"}}]}}}}), flush=True)
            rep = json.loads(sys.stdin.readline())
            assert rep["result"]["outcome"]["optionId"] == "once"
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif text == "subagent":
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"subagent_update","subagentId":"sub-1","title":"Planner","status":"running"}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"subagent_update","subagentId":"sub-2","parentSubagentId":"sub-1","title":"Leaf","status":"completed"}}}}}}), flush=True)
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"agy-s1","update":{{"sessionUpdate":"subagent_update","subagentId":"sub-1","status":"completed"}}}}}}), flush=True)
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
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        struct AgyTestWrapper {
            bin: PathBuf,
        }
        #[zpf_sdk::async_trait]
        impl Adapter for AgyTestWrapper {
            async fn probe(&self) -> Result<RuntimeInfo> {
                AgyRuntimeImpl
                    .probe_with_config(Some(self.bin.display().to_string()), vec![])
                    .await
            }
            async fn probe_with_config(
                &self,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<RuntimeInfo> {
                AgyRuntimeImpl.probe_with_config(binary_path, env).await
            }
            async fn probe_commands(
                &self,
                cwd: Option<String>,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<Vec<SlashCommandDescriptor>> {
                AgyRuntimeImpl.probe_commands(cwd, binary_path, env).await
            }
            async fn open_session(
                &self,
                mut spec: SessionOpenSpec,
            ) -> Result<WitResult<AgentSession, String>> {
                spec.binary_path = Some(self.bin.display().to_string());
                AgyRuntimeImpl.open_session(spec).await
            }
        }

        let adapter = AgyTestWrapper {
            bin: fake_agy.clone(),
        };
        let mut open_spec = sample_open_spec(tmp.path(), &tmp.path().join("stage"), None);
        open_spec.extra_args.clear();
        open_spec.skill_roots.clear();
        open_spec.model = "auto/gemini-4-neon:high".into();
        open_spec.reasoning_effort = None;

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
            open_spec.clone(),
            mk("turn-1"),
            mk("turn-2"),
            OptionPatch {
                model: None,
                reasoning_effort: None,
                clear_reasoning_effort: false,
                permission_mode: Some(AGY_SKIP_PERMISSIONS_MODE.into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids = vec![
            "default".into(),
            "accept-edits".into(),
            "plan".into(),
            AGY_SKIP_PERMISSIONS_MODE.into(),
        ];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::RequiresRestart);
        fixture.permission_turn = Some(mk("perm"));
        fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
        fixture.subagent_turn = Some(mk("subagent"));
        fixture.require_nested_subagent = true;
        fixture.interrupt_turn = Some(mk("interrupt"));

        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("agy 插件必须通过全部 5 项标准契约测试");

        let logged = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            !logged.contains("--dangerously-skip-permissions"),
            "探测与默认会话绝不得传递 --dangerously-skip-permissions: {logged}"
        );
    }

    #[test]
    fn agy_cli_fallback_does_not_hardcode_five_efforts() {
        let sample = "auto/gemini-4-neon:high\tGemini 4 Neon\ncodex/gpt-6.2-sol:low\tGPT-6.2 Sol\n";
        let models = parse_agy_models_output(sample);
        assert_eq!(models.len(), 2);
        for m in models {
            assert!(
                m.supported_reasoning_efforts.is_empty(),
                "agy models 文本回退严禁硬编码 5 档思考等级，应交由折叠引擎推导，实际: {:?}",
                m.supported_reasoning_efforts
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_probe_commands_uses_acp_instead_of_empty() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("proj");
        std::fs::create_dir_all(cwd.join(".agy/commands")).unwrap();
        std::fs::write(
            cwd.join(".agy/commands/local-check.md"),
            "---\ndescription: Local agy check\n---\nCheck repo\n",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".agy/commands/review.md"),
            "---\ndescription: Local review template\n---\nReview {{target}}\n",
        )
        .unwrap();

        let fake_agy = tmp.path().join("fake-agy-cmds");
        std::fs::write(
            &fake_agy,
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
                "sessionId":"agy-cmd-1",
                "update":{
                    "sessionUpdate":"available_commands_update",
                    "availableCommands":[
                        {"name":"review","description":"Native review"},
                        {"name":"mcp__docs__search","description":"Search docs"}
                    ]
                }
            }
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"agy-cmd-1"}}), flush=True)
    elif method in ("session/close", "session/delete"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cmds = AgyRuntimeImpl
            .probe_commands(
                Some(cwd.display().to_string()),
                Some(fake_agy.display().to_string()),
                vec![EnvPair { key: "HOME".into(), value: tmp.path().display().to_string() }],
            )
            .await
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"review"), "应包含 ACP review 命令: {names:?}");
        assert!(names.contains(&"local-check"), "应包含本地 .agy/commands 命令: {names:?}");
        let review = cmds.iter().find(|c| c.name == "review").unwrap();
        assert!(!review.insert_only, "次命令本地模板不得翻转 ACP 主命令 insert_only");
        let mcp_cmd = cmds.iter().find(|c| c.name == "mcp__docs__search").unwrap();
        assert_eq!(mcp_cmd.kind, "mcp_prompt");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_auth_status_reports_unknown_when_unverifiable() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let empty_home = tmp.path().join("home");
        std::fs::create_dir_all(&empty_home).unwrap();
        let fake_agy = tmp.path().join("fake-agy-auth");
        std::fs::write(
            &fake_agy,
            r#"#!/usr/bin/env python3
import sys
if sys.argv[1:] == ["--version"]:
    print("agy 1.2.0")
    sys.exit(0)
sys.exit(1)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let info_unknown = AgyRuntimeImpl
            .probe_with_config(
                Some(fake_agy.display().to_string()),
                vec![
                    EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
                    EnvPair { key: "GEMINI_API_KEY".into(), value: String::new() },
                    EnvPair { key: "GOOGLE_API_KEY".into(), value: String::new() },
                ],
            )
            .await
            .unwrap();
        assert_eq!(info_unknown.auth.state, AuthState::Unknown);
        assert!(info_unknown.auth.login_hint.is_some());

        let info_key = AgyRuntimeImpl
            .probe_with_config(
                Some(fake_agy.display().to_string()),
                vec![
                    EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
                    EnvPair { key: "GEMINI_API_KEY".into(), value: "gm-test".into() },
                    EnvPair { key: "GOOGLE_API_KEY".into(), value: String::new() },
                ],
            )
            .await
            .unwrap();
        assert_eq!(info_key.auth.state, AuthState::Authenticated);

        std::fs::create_dir_all(empty_home.join(".gemini")).unwrap();
        std::fs::write(empty_home.join(".gemini/oauth_creds.json"), "{}").unwrap();
        let info_empty_creds = AgyRuntimeImpl
            .probe_with_config(
                Some(fake_agy.display().to_string()),
                vec![
                    EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
                    EnvPair { key: "GEMINI_API_KEY".into(), value: String::new() },
                    EnvPair { key: "GOOGLE_API_KEY".into(), value: String::new() },
                ],
            )
            .await
            .unwrap();
        assert_eq!(info_empty_creds.auth.state, AuthState::Unauthenticated);

        // 验证元数据字段、空凭据字段与历史账号绝不得误判为 Authenticated
        for (payload, expected) in [
            (r#"{"anthropic":{"type":"api","key":""}}"#, AuthState::Unauthenticated),
            (r#"{"token_type":"Bearer","access_token":""}"#, AuthState::Unauthenticated),
            (r#"{"active":"","old":["u@example.com"]}"#, AuthState::Unauthenticated),
            (r#"{"status":"logged_out"}"#, AuthState::Unknown),
        ] {
            std::fs::write(empty_home.join(".gemini/oauth_creds.json"), payload).unwrap();
            let info = AgyRuntimeImpl
                .probe_with_config(
                    Some(fake_agy.display().to_string()),
                    vec![
                        EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
                        EnvPair { key: "GEMINI_API_KEY".into(), value: String::new() },
                        EnvPair { key: "GOOGLE_API_KEY".into(), value: String::new() },
                    ],
                )
                .await
                .unwrap();
            assert_ne!(info.auth.state, AuthState::Authenticated);
            assert_eq!(info.auth.state, expected, "载荷 {payload} 判定异常: {:?}", info.auth);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agy_native_v3_2_capabilities_prompt_steers_and_fork_point_rewind() {
        use std::os::unix::fs::PermissionsExt;
        use zf_contracts::zeroflow_runtime::types::{
            AgentEvent, CheckpointRef, RewindAction, RewindRequest,
        };
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_agy = tmp.path().join("fake-agy-native");
        std::fs::write(
            &fake_agy,
            r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("agy 1.4.0")
    sys.exit(0)
if args == ["models"]:
    print("auto/gemini-4-neon:high\tGemini 4 Neon")
    sys.exit(0)
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    mid = msg.get("id")
    method = msg.get("method")
    params = msg.get("params", {})
    if method == "initialize":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"protocolVersion":1}}), flush=True)
    elif method == "session/new":
        # 故意下发不含 compact 的动态命令列表，验证 probe 动态降级 supports_compact=false
        print(json.dumps({
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"agy-n1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"review","description":"Review"}]}}
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"agy-n1"}}), flush=True)
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
    elif method == "session/fork":
        air = params.get("_meta", {}).get("jetbrains.air.fork", {})
        assert air.get("version") == 1 and air.get("messageFingerprint"), f"missing air fork meta: {params}"
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"agy-rewound-2"}}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "wait-steer":
            print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"agy-n1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"go"}}}}), flush=True)
            steer_req = json.loads(sys.stdin.readline().strip())
            assert steer_req.get("method") == "session/prompt", f"expected prompt_steers, got {steer_req}"
            print(json.dumps({"jsonrpc":"2.0","id":steer_req["id"],"result":{"stopReason":"end_turn"}}), flush=True)
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
        else:
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_agy, std::fs::Permissions::from_mode(0o755)).unwrap();

        let info = AgyRuntimeImpl
            .probe_with_config(Some(fake_agy.display().to_string()), vec![])
            .await
            .unwrap();
        assert!(info.capabilities.supports_context_usage);
        assert!(info.capabilities.supports_fork);
        assert_eq!(info.capabilities.rewind, RewindSupport::HistoryOnly);
        assert_eq!(info.capabilities.side_question, SideQuestionMode::EphemeralFork);
        assert_eq!(info.capabilities.steering, SteeringMode::InjectLive);
        assert!(!info.capabilities.supports_compact, "命令表缺少 compact 时必须降级");
        assert!(!info.capabilities.supports_compact_instructions);

        let mut spec = sample_open_spec(tmp.path(), &tmp.path().join("stage-n"), None);
        spec.binary_path = Some(fake_agy.display().to_string());
        spec.extra_args.clear();
        spec.skill_roots.clear();
        spec.reasoning_effort = None;

        let sess = match AgyRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("{e}"),
        };
        let compact_rejected = sess.compact(None, InvokeOpts::default()).await.unwrap();
        assert!(
            matches!(compact_rejected, WitResult::Err(_)),
            "Agy 收到不含 compact 的非空命令表后 compact() 必返 Err: {compact_rejected:?}"
        );
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();
        let tid = match sess
            .start_turn(
                TurnRequest {
                    prompt: "wait-steer".into(),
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
        let mut cp_opt: Option<CheckpointRef> = None;
        let mut steered = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::CheckpointRecorded(cp) => cp_opt = Some(cp),
                AgentEvent::TextDelta(_) if !steered => {
                    let st = sess
                        .steer_turn(tid.clone(), "redirect".into(), vec![], InvokeOpts::default())
                        .await
                        .unwrap();
                    assert!(matches!(st, WitResult::Ok(())));
                    steered = true;
                }
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                AgentEvent::TurnFailed(f) => panic!("{:?}", f.error),
                _ => {}
            }
        }
        let cp = cp_opt.expect("Agy 必须记录 CheckpointRecorded");
        let deny_files = sess
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp.clone()),
                    revert_files: true,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(deny_files, WitResult::Err(_)));

        let ok_rew = sess
            .rewind(
                RewindRequest {
                    action: RewindAction::Apply,
                    checkpoint: Some(cp),
                    revert_files: false,
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        assert!(matches!(
            ok_rew,
            WitResult::Ok(ref r) if r.new_session_id.as_deref() == Some("agy-rewound-2") && !r.files_reverted
        ));
        let _ = sess.close(InvokeOpts::default()).await.unwrap();
    }
}

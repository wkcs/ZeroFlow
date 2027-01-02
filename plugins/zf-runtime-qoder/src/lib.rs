//! Qoder CLI Runtime 适配器（`qodercli --acp` v3 长驻热会话 + 受管 `QODER_CONFIG_DIR` Overlay）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus, EnvPair, HookCapabilities, PermissionEnforcement,
    PermissionModeDescriptor, RewindSupport, RuntimeCapability, RuntimeInfo, SessionOpenSpec,
    SideQuestionMode, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog_with_cwd, probe_acp_commands};
use zf_runtime_kit::acp_modes::resolve_acp_permission_modes_with_fallback;
use zf_runtime_kit::acp_v3::{AcpWarmConfig, AcpWarmSession};
use zf_runtime_kit::acp_v3_native::{has_compact_slash_command, AcpCompactPolicy, AcpDialectHooks};
use zf_runtime_kit::auth_probe::{
    inspect_json_credentials, lookup_env_override, resolve_env_home, JsonCredentialPresence,
};
use zf_runtime_kit::command_scan::{merge_slash_commands, scan_markdown_commands, CommandScanRoot};
use zf_runtime_kit::materialize::merge_settings_json_with_command_hooks;
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{find_binary_with_extra_dirs, read_cli_version_raw};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

/// Qoder CLI 候选可执行文件名（兼容国际版 `qodercli` 与国内版 `qoderclicn`）。
const QODER_BIN_CANDIDATES: &[&str] = &["qodercli", "qoderclicn"];
const QODER_YOLO_MODE: &str = "yolo";

type BinaryMetaKey = (PathBuf, Option<(u64, Option<SystemTime>)>);

fn binary_meta_key(bin: &Path) -> BinaryMetaKey {
    let meta = std::fs::metadata(bin)
        .ok()
        .map(|m| (m.len(), m.modified().ok()));
    (bin.to_path_buf(), meta)
}

fn qoder_probed_compact_cache() -> &'static Mutex<HashMap<BinaryMetaKey, bool>> {
    static CACHE: OnceLock<Mutex<HashMap<BinaryMetaKey, bool>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn record_qoder_probed_compact(bin: &Path, enabled: bool) {
    if let Ok(mut map) = qoder_probed_compact_cache().lock() {
        map.insert(binary_meta_key(bin), enabled);
    }
}

fn lookup_qoder_probed_compact(bin: &Path) -> Option<bool> {
    qoder_probed_compact_cache()
        .lock()
        .ok()
        .and_then(|map| map.get(&binary_meta_key(bin)).copied())
}

/// 基于用户主目录生成 Qoder CLI 的额外搜索目录。
/// Windows 官方安装器采用嵌套布局：`~/.qoder/bin/qodercli/qodercli.exe`（`qodercli` 是目录），
/// 因此除父目录外还需把 `qodercli` / `qoderclicn` 子目录一并纳入搜索。
fn qoder_extra_bin_dirs_from_home(home: &std::path::Path) -> Vec<PathBuf> {
    let base = home.to_path_buf();
    vec![
        base.join(".qoder/bin/qodercli"),
        base.join(".qoder-cn/bin/qoderclicn"),
        base.join(".qoder/bin"),
        base.join(".qoder-cn/bin"),
    ]
}

fn qoder_extra_bin_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| qoder_extra_bin_dirs_from_home(&PathBuf::from(h)))
        .unwrap_or_default()
}

/// Qoder 启动参数独占的 r4 全放行模式（严禁默认裸传 `--yolo`）。
pub fn qoder_launch_only_permission_modes() -> Vec<PermissionModeDescriptor> {
    vec![PermissionModeDescriptor {
        id: QODER_YOLO_MODE.into(),
        label: "YOLO".into(),
        description: Some("跳过全部权限确认（需重启会话生效）".into()),
        rank: 4,
        is_plan: false,
        enforcement: PermissionEnforcement::Hybrid,
        requires_restart: true,
    }]
}

/// 生成诚实的 Qoder CLI v3 运行时能力声明。
pub fn qoder_capabilities(
    supports_reasoning_effort: bool,
    supports_steering: bool,
    supports_compact: bool,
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
        supports_compact,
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
            pre_compact: false,
        },
        rewind: RewindSupport::None,
        supports_staged_rewind: false,
        side_question: SideQuestionMode::EphemeralFork,
        supports_turn_diff: false,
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

struct PreparedQoderOverlay {
    _overlay: OverlayGuard,
    env: Vec<(String, String)>,
    _fallback_stage: FallbackStageGuard,
}

fn is_qoder_cn_binary(binary: &Path) -> bool {
    binary
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|s| s.to_ascii_lowercase().contains("qoderclicn"))
}

fn resolve_qoder_config_dir_from_env(env: &[EnvPair], is_cn: bool) -> Option<PathBuf> {
    let config_var = if is_cn {
        "QODERCN_CONFIG_DIR"
    } else {
        "QODER_CONFIG_DIR"
    };
    let dir_name = if is_cn { ".qoder-cn" } else { ".qoder" };
    if let Some(v) = lookup_env_override(env, config_var) {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    resolve_env_home(env).map(|h| h.join(dir_name))
}

/// 只读探测 Qoder 认证状态：基于共享白名单判定，不可离线证实登录态时诚实返回 `Unknown`。
fn resolve_qoder_auth_status(online: bool, env: &[EnvPair], is_cn: bool) -> AuthStatus {
    let login_hint = if is_cn {
        "qoderclicn login"
    } else {
        "qodercli login"
    };
    if !online {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some(login_hint.into()),
        };
    }
    for (env_key, label) in [
        ("QODER_API_KEY", "qoder"),
        ("QODER_PERSONAL_ACCESS_TOKEN", "qoder"),
        ("QODERCN_API_KEY", "qoder-cn"),
        ("DASHSCOPE_API_KEY", "dashscope"),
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
    if let Some(cfg_dir) = resolve_qoder_config_dir_from_env(env, is_cn) {
        for file_name in ["auth.json", "credentials.json", ".credentials.json"] {
            let Ok(raw) = std::fs::read_to_string(cfg_dir.join(file_name)) else {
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
            login_hint: Some(login_hint.into()),
        }
    } else {
        AuthStatus {
            state: AuthState::Unknown,
            account_label: None,
            auth_method: None,
            login_hint: Some(login_hint.into()),
        }
    }
}

fn scan_qoder_local_commands(
    cwd: Option<&str>,
    env: &[EnvPair],
    is_cn: bool,
) -> Vec<SlashCommandDescriptor> {
    let mut roots = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        let proj_dir_name = if is_cn { ".qoder-cn" } else { ".qoder" };
        roots.push(CommandScanRoot::project(
            Path::new(dir).join(proj_dir_name).join("commands"),
            "project",
        ));
    }
    if let Some(cfg_dir) = resolve_qoder_config_dir_from_env(env, is_cn) {
        roots.push(CommandScanRoot::user(cfg_dir.join("commands"), "user"));
    }
    scan_markdown_commands(&roots)
}

fn resolve_user_qoder_dir(req_env: &[EnvPair], is_cn: bool) -> Option<PathBuf> {
    let config_var = if is_cn {
        "QODERCN_CONFIG_DIR"
    } else {
        "QODER_CONFIG_DIR"
    };
    let dir_name = if is_cn { ".qoder-cn" } else { ".qoder" };
    if let Some(v) = req_env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case(config_var) && !kv.value.trim().is_empty())
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    if let Some(v) = std::env::var_os(config_var).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(|h| PathBuf::from(h).join(dir_name))
}

/// 构造受管 `QODER_CONFIG_DIR` Overlay，只读合并用户 `settings.json` 与 ZeroFlow 受管 `hooks`。
fn prepare_qoder_overlay(
    spec: &SessionOpenSpec,
    binary: &PathBuf,
) -> std::result::Result<PreparedQoderOverlay, String> {
    let is_cn = is_qoder_cn_binary(binary);
    let config_var = if is_cn {
        "QODERCN_CONFIG_DIR"
    } else {
        "QODER_CONFIG_DIR"
    };
    let source_dir = resolve_user_qoder_dir(&spec.env, is_cn);
    let raw_stage = spec.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Qoder stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-qoder-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 Qoder 临时目录 `{}` 失败: {e}", dir.display()))?;
        let guard = FallbackStageGuard(Some(dir.clone()));
        (dir, guard)
    };

    let overlay_dir = stage_dir.join("overlay-qoder");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir: source_dir.clone(),
        overlay_dir,
        exclude_entries: vec!["settings.json".into()],
        windows_copy_allowlist: vec!["mcp.json".into()],
    })
    .map_err(|e| format!("准备 Qoder 受管 Overlay 目录失败: {e}"))?;

    let user_settings_raw = source_dir
        .as_ref()
        .and_then(|src| std::fs::read_to_string(src.join("settings.json")).ok());
    let merged_settings =
        merge_settings_json_with_command_hooks(user_settings_raw.as_deref(), &spec.hooks);
    let merged_bytes = serde_json::to_vec_pretty(&merged_settings)
        .map_err(|e| format!("序列化 Qoder Overlay settings.json 失败: {e}"))?;
    overlay
        .write_atomic_0600("settings.json", &merged_bytes)
        .map_err(|e| format!("写入 Qoder Overlay settings.json 失败: {e}"))?;

    let mut env = dedup_env_pairs(&spec.env);
    upsert_env_case_insensitive(
        &mut env,
        config_var.into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "qoder".into());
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

    Ok(PreparedQoderOverlay {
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

/// 构造 Qoder ACP 启动参数：彻底删除默认 `--yolo`，仅当用户显式选中 `yolo` 模式时才附加。
pub fn build_qoder_acp_args(permission_mode: Option<&str>, extra_args: &[String]) -> Vec<String> {
    let mut args = vec!["--acp".to_string()];
    if permission_mode.map(str::trim) == Some(QODER_YOLO_MODE) {
        args.push("--yolo".to_string());
    }
    let blocked_eq_prefixes = ["--acp=", "--yolo="];
    for arg in extra_args {
        let trimmed = arg.trim();
        if trimmed.is_empty()
            || trimmed == "--acp"
            || trimmed == "acp"
            || trimmed == "--yolo"
            || blocked_eq_prefixes.iter().any(|p| trimmed.starts_with(p))
        {
            continue;
        }
        args.push(trimmed.to_string());
    }
    args
}

pub struct QoderRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for QoderRuntimeImpl {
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
            QODER_BIN_CANDIDATES,
            &env_pairs,
            &qoder_extra_bin_dirs(),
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
        let is_cn = bin.as_deref().is_some_and(is_qoder_cn_binary);
        let launch_only = qoder_launch_only_permission_modes();

        let (
            models,
            supports_effort,
            native_modes,
            native_default,
            supports_steering,
            supports_compact,
            slash_commands,
        ) = if online {
            let b = bin.as_deref().unwrap();
            let acp_timeout = total_budget
                .saturating_sub(probe_started.elapsed())
                .min(Duration::from_secs(4));
            // 被动探测严禁附加 `--yolo`，且总预算严控在 6s 内。
            let acp_cat = if acp_timeout >= Duration::from_millis(200) {
                probe_acp_catalog_with_cwd(b, &["--acp"], &env_pairs, acp_timeout, None, true).await
            } else {
                None
            };
            let (models, eff, modes, def_mode, steering, acp_cmds) = match acp_cat {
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
            let supports_compact = has_compact_slash_command(&acp_cmds);
            record_qoder_probed_compact(b, supports_compact);
            let local_cmds = scan_qoder_local_commands(None, &env, is_cn);
            (
                models,
                eff,
                modes,
                def_mode,
                steering,
                supports_compact,
                merge_slash_commands(acp_cmds, local_cmds),
            )
        } else {
            (Vec::new(), false, Vec::new(), None, false, false, Vec::new())
        };

        let (permission_modes, default_permission_mode) =
            resolve_acp_permission_modes_with_fallback(native_modes, native_default, &launch_only);
        let auth = resolve_qoder_auth_status(online, &env, is_cn);

        Ok(RuntimeInfo {
            id: "qoder".into(),
            display_name: "Qoder CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            auth,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 qodercli / qoderclicn CLI".into()
            }),
            capabilities: qoder_capabilities(supports_effort, supports_steering, supports_compact),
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
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            QODER_BIN_CANDIDATES,
            &env_pairs,
            &qoder_extra_bin_dirs(),
        );
        let is_cn = bin.as_deref().is_some_and(is_qoder_cn_binary);
        let local_cmds = scan_qoder_local_commands(cwd.as_deref(), &env, is_cn);
        let acp_cmds = match bin.as_deref() {
            Some(b) => {
                let cwd_path = cwd
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(Path::new);
                probe_acp_commands(b, &["--acp"], cwd_path, &env_pairs, Duration::from_secs(6))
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
            QODER_BIN_CANDIDATES,
            &env_pairs,
            &qoder_extra_bin_dirs(),
        ) else {
            return Ok(WitResult::Err(
                "未在本机 PATH 中找到 `qodercli` / `qoderclicn` CLI".into(),
            ));
        };

        let prepared = match prepare_qoder_overlay(&spec, &binary) {
            Ok(p) => p,
            Err(err) => return Ok(WitResult::Err(err)),
        };

        let args = build_qoder_acp_args(spec.permission_mode.as_deref(), &spec.extra_args);
        let env = prepared.env.clone();
        let launched_yolo = (spec.permission_mode.as_deref().map(str::trim) == Some(QODER_YOLO_MODE))
            .then(|| QODER_YOLO_MODE.to_string());
        let model = (!spec.model.trim().is_empty() && spec.model != "default")
            .then(|| spec.model.clone());
        let initial_compact = lookup_qoder_probed_compact(&binary).unwrap_or(false);
        let cfg = AcpWarmConfig {
            binary,
            args,
            cwd: PathBuf::from(&spec.cwd),
            env,
            runtime_name: "qoder".into(),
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
            launch_only_modes: qoder_launch_only_permission_modes(),
            launched_with_restart_only_mode: launched_yolo,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: Some(Box::new(prepared)),
            dialect: AcpDialectHooks {
                compact_policy: AcpCompactPolicy::DynamicCommandOnly {
                    initial_enabled: initial_compact,
                },
                fork_rpc_method: Some("session/fork"),
                ..AcpDialectHooks::default()
            },
        };

        match AcpWarmSession::open(cfg).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(format!("启动 Qoder ACP 失败: {err}"))),
        }
    }
}

pub struct QoderRuntimePlugin {
    server: AdapterServer<QoderRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for QoderRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "qoder")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, QoderRuntimeImpl),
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
    fn qoder_args_omit_yolo_by_default_and_only_enable_when_selected() {
        let default_args = build_qoder_acp_args(
            None,
            &[
                "--acp".into(),
                "--acp=true".into(),
                "acp".into(),
                "--yolo".into(),
                "--yolo=true".into(),
                "--verbose".into(),
            ],
        );
        assert_eq!(default_args, vec!["--acp", "--verbose"]);

        let yolo_args = build_qoder_acp_args(Some("yolo"), &["--verbose".into()]);
        assert_eq!(yolo_args, vec!["--acp", "--yolo", "--verbose"]);
    }

    #[test]
    fn qoder_extra_bin_dirs_include_nested_install_layout() {
        let dirs = qoder_extra_bin_dirs_from_home(std::path::Path::new("/home/demo"));
        assert!(dirs.contains(&PathBuf::from("/home/demo/.qoder/bin/qodercli")));
        assert!(dirs.contains(&PathBuf::from("/home/demo/.qoder/bin")));
        assert!(dirs.contains(&PathBuf::from("/home/demo/.qoder-cn/bin/qoderclicn")));
    }

    #[test]
    fn qoder_capabilities_report_acp() {
        let cap = qoder_capabilities(true, false, false);
        assert_eq!(cap.transport, TransportMode::Acp);
        assert!(cap.supports_resume);
        assert!(cap.supports_fork);
        assert!(cap.supports_followup);
        assert!(cap.supports_mcp);
        assert!(cap.supports_reasoning_effort);
        assert!(cap.supports_context_usage);
        assert!(!cap.supports_compact);
        assert!(!cap.supports_compact_instructions);
        assert_eq!(cap.rewind, RewindSupport::None);
        assert_eq!(cap.side_question, SideQuestionMode::EphemeralFork);
        assert!(cap.supports_live_permission_callback);

        let cap_compact = qoder_capabilities(true, false, true);
        assert!(cap_compact.supports_compact);
        assert!(!cap_compact.supports_compact_instructions);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn qoder_passes_v3_contract_suite_without_default_yolo() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let args_log = tmp.path().join("qoder-args.log");
        let fake_qoder = tmp.path().join("qodercli");
        std::fs::write(
            &fake_qoder,
            format!(
                r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
with open({log:?}, "a") as f:
    f.write(" ".join(args) + "\n")
if args == ["--version"]:
    print("qodercli 0.9.0")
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
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"protocolVersion":1}}}}), flush=True)
    elif method == "session/new":
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"sessionId":"qoder-s1","models":{{"availableModels":[{{"modelId":"qwen3-coder","name":"Qwen3 Coder"}}]}}}}}}), flush=True)
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "perm":
            print(json.dumps({{"jsonrpc":"2.0","id":601,"method":"session/request_permission","params":{{"sessionId":"qoder-s1","toolCall":{{"toolCallId":"c1","name":"Bash","kind":"execute","rawInput":{{"command":"ls"}}}},"options":[{{"optionId":"always","kind":"allow_always"}},{{"optionId":"once","kind":"allow_once"}},{{"optionId":"deny","kind":"reject_once"}}]}}}}), flush=True)
            rep = json.loads(sys.stdin.readline())
            assert rep["result"]["outcome"]["optionId"] == "once"
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
        elif text == "subagent":
            print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"qoder-s1","update":{{"sessionUpdate":"subagent_update","subagentId":"q-sub","title":"Sub","status":"completed"}}}}}}), flush=True)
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
        std::fs::set_permissions(&fake_qoder, std::fs::Permissions::from_mode(0o755)).unwrap();

        struct QoderTestWrapper {
            bin: PathBuf,
        }
        #[zpf_sdk::async_trait]
        impl Adapter for QoderTestWrapper {
            async fn probe(&self) -> Result<RuntimeInfo> {
                QoderRuntimeImpl
                    .probe_with_config(Some(self.bin.display().to_string()), vec![])
                    .await
            }
            async fn probe_with_config(
                &self,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<RuntimeInfo> {
                QoderRuntimeImpl.probe_with_config(binary_path, env).await
            }
            async fn probe_commands(
                &self,
                cwd: Option<String>,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<Vec<SlashCommandDescriptor>> {
                QoderRuntimeImpl.probe_commands(cwd, binary_path, env).await
            }
            async fn open_session(
                &self,
                mut spec: SessionOpenSpec,
            ) -> Result<WitResult<AgentSession, String>> {
                spec.binary_path = Some(self.bin.display().to_string());
                QoderRuntimeImpl.open_session(spec).await
            }
        }

        let adapter = QoderTestWrapper {
            bin: fake_qoder.clone(),
        };
        let open_spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "qwen3-coder".into(),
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
                permission_mode: Some(QODER_YOLO_MODE.into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids =
            vec!["ask".into(), "accept-edits".into(), "full-access".into(), QODER_YOLO_MODE.into()];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::RequiresRestart);
        fixture.permission_turn = Some(mk("perm"));
        fixture.permission_reply_decision = PermissionReplyDecision::AllowOnce;
        fixture.subagent_turn = Some(mk("subagent"));
        fixture.interrupt_turn = Some(mk("interrupt"));

        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("qoder 插件必须通过全部 5 项标准契约测试");

        let logged = std::fs::read_to_string(&args_log).unwrap();
        assert!(
            !logged.contains("--yolo"),
            "探测与默认会话绝不得传递 --yolo: {logged}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn qoder_probe_commands_uses_acp_and_local_markdown() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("proj");
        let cfg = tmp.path().join("qoder-cfg");
        std::fs::create_dir_all(cwd.join(".qoder/commands")).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cwd.join(".qoder/commands/local-q.md"),
            "---\ndescription: Local qoder cmd\n---\nRun q\n",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".qoder/commands/explain.md"),
            "---\ndescription: Local explain template\n---\nExplain $ARGUMENTS\n",
        )
        .unwrap();

        let fake_qoder = tmp.path().join("qodercli-cmds");
        std::fs::write(
            &fake_qoder,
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
                "sessionId":"q-cmd-1",
                "update":{
                    "sessionUpdate":"available_commands_update",
                    "availableCommands":[
                        {"name":"explain","description":"Native explain"},
                        {"name":"mcp__repo__status","description":"Repo status"}
                    ]
                }
            }
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"q-cmd-1"}}), flush=True)
    elif method in ("session/close", "session/delete"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_qoder, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cmds = QoderRuntimeImpl
            .probe_commands(
                Some(cwd.display().to_string()),
                Some(fake_qoder.display().to_string()),
                vec![EnvPair { key: "QODER_CONFIG_DIR".into(), value: cfg.display().to_string() }],
            )
            .await
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"explain"), "应包含 ACP explain 命令: {names:?}");
        assert!(names.contains(&"local-q"), "应包含本地 .qoder/commands 命令: {names:?}");
        assert!(!cmds.iter().find(|c| c.name == "explain").unwrap().insert_only);
        assert_eq!(cmds.iter().find(|c| c.name == "mcp__repo__status").unwrap().kind, "mcp_prompt");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn qoder_auth_status_reports_honest_three_states() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let cfg = tmp.path().join("qoder-cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        let fake_qoder = tmp.path().join("qodercli-auth");
        std::fs::write(
            &fake_qoder,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'qodercli 0.9.0'; exit 0; fi\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_qoder, std::fs::Permissions::from_mode(0o755)).unwrap();

        let base_env = |api_key: &str| {
            vec![
                EnvPair { key: "QODER_CONFIG_DIR".into(), value: cfg.display().to_string() },
                EnvPair { key: "QODER_API_KEY".into(), value: api_key.into() },
                EnvPair { key: "QODER_PERSONAL_ACCESS_TOKEN".into(), value: String::new() },
                EnvPair { key: "QODERCN_API_KEY".into(), value: String::new() },
                EnvPair { key: "DASHSCOPE_API_KEY".into(), value: String::new() },
            ]
        };

        let unknown = QoderRuntimeImpl
            .probe_with_config(Some(fake_qoder.display().to_string()), base_env(""))
            .await
            .unwrap();
        assert_eq!(unknown.auth.state, AuthState::Unknown);

        let authed = QoderRuntimeImpl
            .probe_with_config(Some(fake_qoder.display().to_string()), base_env("qd-secret"))
            .await
            .unwrap();
        assert_eq!(authed.auth.state, AuthState::Authenticated);

        std::fs::write(cfg.join("auth.json"), "{}").unwrap();
        let unauth = QoderRuntimeImpl
            .probe_with_config(Some(fake_qoder.display().to_string()), base_env(""))
            .await
            .unwrap();
        assert_eq!(unauth.auth.state, AuthState::Unauthenticated);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn qoder_dynamic_compact_probe_and_fork_method_not_found_degradation() {
        use std::os::unix::fs::PermissionsExt;
        use zf_contracts::zeroflow_runtime::types::{AgentEvent, ForkRequest};
        use zpf_sdk::InvokeOpts;

        let tmp = tempfile::tempdir().unwrap();
        let fake_qoder = tmp.path().join("qodercli-native");
        std::fs::write(
            &fake_qoder,
            r#"#!/usr/bin/env python3
import json, sys
if sys.argv[1:] == ["--version"]:
    print("qodercli 0.9.5")
    sys.exit(0)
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
            "jsonrpc":"2.0","method":"session/update",
            "params":{"sessionId":"q-n1","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"compact","description":"Compact session"}]}}
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"q-n1"}}), flush=True)
    elif method == "session/fork":
        print(json.dumps({"jsonrpc":"2.0","id":mid,"error":{"code":-32601,"message":"Method not found"}}), flush=True)
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_qoder, std::fs::Permissions::from_mode(0o755)).unwrap();

        let info = QoderRuntimeImpl
            .probe_with_config(Some(fake_qoder.display().to_string()), vec![])
            .await
            .unwrap();
        assert!(info.capabilities.supports_compact, "探测到 compact 命令时应置 supports_compact=true");
        assert!(!info.capabilities.supports_compact_instructions);
        assert!(info.capabilities.supports_context_usage);
        assert!(info.capabilities.supports_fork);
        assert_eq!(info.capabilities.rewind, RewindSupport::None);

        let spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage-n").display().to_string(),
            model: "default".into(),
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: Some(fake_qoder.display().to_string()),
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
        let sess = match QoderRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();
        let res = sess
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
        assert!(matches!(res, WitResult::Err(_)));
        let _ = sess.close(InvokeOpts::default()).await.unwrap();

        let mut saw_degraded = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::CapabilityDegraded(r) if r.contains("session/fork") => {
                    saw_degraded = true;
                }
                AgentEvent::SessionEnded(_) => break,
                _ => {}
            }
        }
        assert!(saw_degraded, "旧版 qodercli 返回 MethodNotFound 必须发射 CapabilityDegraded");
    }
}

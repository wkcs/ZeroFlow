//! OpenCode CLI Runtime 适配器（ACP v3 长驻热会话优先 + `OPENCODE_CONFIG_DIR` 受管 Overlay + 二进制指纹缓存 + 旧版 CLI 透明多轮回退）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Notify;
use zf_contracts::model_catalog::SYNTHETIC_OPTION_PREFIX;
use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus, EnvPair, HookCapabilities, ModelDescriptor, OptionDescriptor,
    OptionKind, OptionRole, PermissionEnforcement, PermissionModeDescriptor, RuntimeCapability,
    RuntimeInfo, SessionOpenSpec, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode,
    TransportMode,
};
use zf_runtime_kit::acp::{extract_context_window, probe_acp_commands};
use zf_runtime_kit::acp_modes::{
    extract_acp_options_from_config, extract_acp_permission_modes,
    resolve_acp_permission_modes_with_fallback,
};
use zf_runtime_kit::acp_subagent::parse_available_commands_update;
use zf_runtime_kit::command_scan::{
    classify_slash_command_kind, scan_markdown_commands, CommandScanRoot,
};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary_with_extra_dirs, kill_process_tree, SemVer,
};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

mod materialize;
mod v3_session;

use crate::materialize::{render_opencode_config_content, render_opencode_hook_plugin_js};
use crate::v3_session::{get_or_probe_opencode_binary, open_opencode_session};

fn opencode_extra_bin_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| vec![PathBuf::from(h).join(".opencode/bin")])
        .unwrap_or_default()
}

/// 当调用方未提供 `stage_dir` 时创建的 `0o700` 兜底临时目录守卫，会话结束或装配失败时自动回收。
struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// OpenCode 单次会话的可测启动装配结果：
/// 通过受管 `OPENCODE_CONFIG_DIR` Overlay 隔离 `plugins/`、`AGENTS.md` 与 `opencode.json`，绝不污染用户真实配置目录。
pub struct PreparedOpenCodeEnv {
    /// 隔离后的受管 `OPENCODE_CONFIG_DIR` Overlay 守卫（声明在 `_fallback_stage` 之前，确保先无跟随清理 Overlay 再删父目录）
    pub overlay: OverlayGuard,
    /// 渲染好的 `OPENCODE_CONFIG_CONTENT` JSON 文本
    pub config_content_json: String,
    /// 1.x 版本落盘于 `<stage_dir>/system-prompt.md` 的路径（2.x 版本通过 Overlay `AGENTS.md` 注入，此处为 `None`）
    pub system_prompt_file: Option<PathBuf>,
    /// 注入到子进程的环境变量列表（大小写无关去重，含 `OPENCODE_CONFIG_DIR`、`OPENCODE_CONFIG_CONTENT`、`ZF_RUNTIME=opencode` 及按需补齐的 `ZF_BIN` / `ZF_ALLOW_SHELL`）
    pub env: Vec<(String, String)>,
    /// 仅当 `spec.stage_dir` 为空时由内部创建的 `0o700` 兜底临时目录守卫
    _fallback_stage: FallbackStageGuard,
}

/// 按实测 OpenCode 版本、ACP 探测结果与模型思考等级支持情况生成诚实的 v3 `RuntimeCapability` 声明。
pub fn opencode_capabilities(
    cli_version: Option<SemVer>,
    supports_acp: bool,
    supports_reasoning_effort: bool,
    supports_steering: bool,
) -> RuntimeCapability {
    let skill_delivery = if cli_version.is_some_and(|v| v.at_least(2, 0, 14)) {
        SkillDeliveryMode::NativeRoots
    } else {
        SkillDeliveryMode::PromptIndexOnly
    };
    RuntimeCapability {
        transport: if supports_acp {
            TransportMode::Acp
        } else {
            TransportMode::OneShotCli
        },
        supports_resume: true,
        supports_fork: false,
        supports_followup: supports_acp,
        steering: if supports_acp && supports_steering {
            SteeringMode::InjectLive
        } else {
            SteeringMode::None
        },
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: false,
        supports_compact_instructions: false,
        supports_context_usage: false,
        supports_orthogonal_plan: false,
        supports_native_subagents: supports_acp,
        supports_stop_subagent: false,
        supports_live_option_update: supports_acp,
        supports_live_permission_callback: supports_acp,
        supports_user_input_callback: false,
        skill_delivery,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: false,
        },
    }
}

/// 在隔离的真实 `overlay/plugins` 目录中以只读符号链接继承用户原有插件（跳过受管同名文件），
/// 确保如 `magpie-models.js` 等动态供应商/模型插件在受管会话中照常生效，同时绝不污染用户真实目录。
fn link_user_opencode_plugins(
    source_dir: Option<&Path>,
    overlay_root: &Path,
) -> std::result::Result<(), String> {
    let Some(src_root) = source_dir else {
        return Ok(());
    };
    let src_plugins = src_root.join("plugins");
    let entries = match std::fs::read_dir(&src_plugins) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!(
                "只读读取用户 OpenCode plugins 目录 `{}` 失败: {e}",
                src_plugins.display()
            ));
        }
    };

    let dst_plugins = overlay_root.join("plugins");
    if let Ok(meta) = std::fs::symlink_metadata(&dst_plugins) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "Overlay plugins 目标路径不是独立目录: {}",
                dst_plugins.display()
            ));
        }
    } else {
        std::fs::create_dir_all(&dst_plugins).map_err(|e| {
            format!(
                "创建 OpenCode Overlay plugins 目录 `{}` 失败: {e}",
                dst_plugins.display()
            )
        })?;
    }

    for entry in entries {
        let entry = entry.map_err(|e| format!("遍历用户 OpenCode plugins 失败: {e}"))?;
        let file_name = entry.file_name();
        if file_name.to_string_lossy() == "zeroflow-hook-plugin.js" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst_plugins.join(&file_name);
        if dst_path.symlink_metadata().is_ok() {
            continue;
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&src_path, &dst_path).map_err(|e| {
                format!(
                    "链接用户 OpenCode 插件 `{}` 到 Overlay 失败: {e}",
                    src_path.display()
                )
            })?;
        }
        #[cfg(windows)]
        {
            let is_dir = std::fs::metadata(&src_path)
                .map(|m| m.is_dir())
                .unwrap_or(false);
            let _ = if is_dir {
                std::os::windows::fs::symlink_dir(&src_path, &dst_path)
            } else {
                std::os::windows::fs::symlink_file(&src_path, &dst_path)
            };
        }
    }
    Ok(())
}

/// 大小写无关地写入或覆盖环境变量键值对，防止跨平台大小写重复导致子进程读取旧值。
fn upsert_env_case_insensitive(env: &mut Vec<(String, String)>, key: String, value: String) {
    env.retain(|(k, _)| !k.eq_ignore_ascii_case(&key));
    env.push((key, value));
}

/// 判断环境变量列表中是否已存在非空的指定键（大小写无关）。
fn has_non_empty_env_case_insensitive(env: &[(String, String)], key: &str) -> bool {
    env.iter()
        .any(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty())
}

/// 将 `EnvPair` 切片转换为大小写无关去重后的 `(String, String)` 列表。
fn dedup_env_pairs(pairs: &[EnvPair]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(pairs.len());
    for kv in pairs {
        upsert_env_case_insensitive(&mut out, kv.key.clone(), kv.value.clone());
    }
    out
}

/// 将运行期敏感文件以 `0o600` 权限安全写入目标路径（Unix 下消除 umask 影响）。
fn write_stage_file_0600(path: &Path, content: &[u8]) -> std::result::Result<(), String> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|e| format!("打开文件 `{}` 失败: {e}", path.display()))?;
        file.write_all(content)
            .map_err(|e| format!("写入文件 `{}` 失败: {e}", path.display()))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置文件 `{}` 权限 0600 失败: {e}", path.display()))?;
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, content)
            .map_err(|e| format!("写入文件 `{}` 失败: {e}", path.display()))?;
    }
    Ok(())
}

/// 解析用户真实 OpenCode 配置目录（仅作只读继承源，绝不写入）：
/// 显式参数 > `spec.env` 中的 `OPENCODE_CONFIG_DIR` > `spec.env` 中的 `XDG_CONFIG_HOME/opencode`
/// > 进程 `OPENCODE_CONFIG_DIR` > 进程 `XDG_CONFIG_HOME/opencode` > `~/.config/opencode`。
fn resolve_user_opencode_config_dir(
    req_env: &[EnvPair],
    explicit_dir: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(p) = explicit_dir.filter(|p| !p.as_os_str().is_empty()) {
        return Some(p);
    }
    if let Some(v) = req_env
        .iter()
        .rev()
        .find(|kv| {
            kv.key.eq_ignore_ascii_case("OPENCODE_CONFIG_DIR") && !kv.value.trim().is_empty()
        })
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    if let Some(xdg) = req_env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("XDG_CONFIG_HOME") && !kv.value.trim().is_empty())
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(xdg.join("opencode"));
    }
    default_opencode_config_dir()
}

/// 读取进程默认 OpenCode 配置目录（`OPENCODE_CONFIG_DIR` > `XDG_CONFIG_HOME/opencode` > `~/.config/opencode`）。
fn default_opencode_config_dir() -> Option<PathBuf> {
    if let Some(v) = std::env::var_os("OPENCODE_CONFIG_DIR") {
        let p = PathBuf::from(v);
        if !p.as_os_str().is_empty() {
            return Some(p);
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        let p = PathBuf::from(xdg);
        if !p.as_os_str().is_empty() {
            return Some(p.join("opencode"));
        }
    }
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(|h| PathBuf::from(h).join(".config").join("opencode"))
}

/// 大小写无关读取环境变量（优先尊重显式传入的空串覆写，未传时才回退宿主进程环境）。
fn lookup_env_override(env: &[(String, String)], key: &str) -> Option<String> {
    match env.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
        Some((_, v)) => Some(v.trim().to_string()),
        None => std::env::var(key).ok().map(|v| v.trim().to_string()),
    }
}

/// 大小写无关解析主目录：显式传空 `HOME` 时仅允许同样显式传入的非空 `USERPROFILE` 覆盖，防止泄漏宿主目录。
fn resolve_env_home(env: &[(String, String)]) -> Option<PathBuf> {
    if let Some(h) = lookup_env_override(env, "HOME") {
        if !h.is_empty() {
            return Some(PathBuf::from(h));
        }
        return env
            .iter()
            .rev()
            .find(|(k, _)| k.eq_ignore_ascii_case("USERPROFILE"))
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
    }
    lookup_env_override(env, "USERPROFILE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// 基于传入 `env` 解析 OpenCode 配置目录（严格隔离显式空串覆写）。
fn resolve_opencode_config_dir_from_env(env: &[(String, String)]) -> Option<PathBuf> {
    if let Some(v) = lookup_env_override(env, "OPENCODE_CONFIG_DIR") {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    if let Some(xdg) = lookup_env_override(env, "XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("opencode"));
        }
    }
    resolve_env_home(env).map(|h| h.join(".config").join("opencode"))
}

/// 收集 OpenCode 只读 `auth.json` 候选路径（`$OPENCODE_CONFIG_DIR/auth.json`、`$XDG_DATA_HOME/opencode/auth.json` 及默认 XDG 路径）。
fn opencode_auth_json_candidates(env: &[(String, String)]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !out.iter().any(|existing: &PathBuf| existing == &p) {
            out.push(p);
        }
    };
    if let Some(cfg) = lookup_env_override(env, "OPENCODE_CONFIG_DIR").filter(|s| !s.is_empty()) {
        push_unique(PathBuf::from(cfg).join("auth.json"));
    }
    if let Some(xdg_data) = lookup_env_override(env, "XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        push_unique(PathBuf::from(xdg_data).join("opencode").join("auth.json"));
    } else if let Some(home) = resolve_env_home(env) {
        push_unique(home.join(".local/share/opencode/auth.json"));
    }
    if let Some(xdg_cfg) = lookup_env_override(env, "XDG_CONFIG_HOME").filter(|s| !s.is_empty()) {
        push_unique(PathBuf::from(xdg_cfg).join("opencode").join("auth.json"));
    } else if let Some(home) = resolve_env_home(env) {
        push_unique(home.join(".config/opencode/auth.json"));
    }
    out
}

/// 判断 JSON 值是否含有真实非空凭据字段（绝不回传明文值）。
fn json_value_has_non_empty_credential(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::String(s) => !s.trim().is_empty(),
        serde_json::Value::Object(map) => map.values().any(json_value_has_non_empty_credential),
        serde_json::Value::Array(arr) => arr.iter().any(json_value_has_non_empty_credential),
        _ => false,
    }
}

/// 只读检查 OpenCode `auth.json` 与 Provider API Key 环境变量，诚实输出三态 `AuthStatus`。
fn resolve_opencode_auth_status(online: bool, env: &[(String, String)]) -> AuthStatus {
    const LOGIN_HINT: &str = "opencode auth login";
    if !online {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some(LOGIN_HINT.into()),
        };
    }

    let mut providers = BTreeSet::new();
    let mut saw_empty_json = false;
    for path in opencode_auth_json_candidates(env) {
        let Ok(raw) = std::fs::read_to_string(&path) else {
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
        let Some(obj) = val.as_object() else {
            continue;
        };
        let mut file_has_cred = false;
        for (provider, entry) in obj {
            if json_value_has_non_empty_credential(entry) {
                providers.insert(provider.trim().to_string());
                file_has_cred = true;
            }
        }
        if !file_has_cred {
            saw_empty_json = true;
        }
    }
    if !providers.is_empty() {
        let label = providers.into_iter().collect::<Vec<_>>().join(", ");
        return AuthStatus {
            state: AuthState::Authenticated,
            account_label: Some(label),
            auth_method: Some("auth_json".into()),
            login_hint: None,
        };
    }

    const PROVIDER_ENV_KEYS: &[(&str, &str)] = &[
        ("ANTHROPIC_API_KEY", "anthropic"),
        ("OPENAI_API_KEY", "openai"),
        ("GOOGLE_GENERATIVE_AI_API_KEY", "google"),
        ("GEMINI_API_KEY", "gemini"),
        ("OPENROUTER_API_KEY", "openrouter"),
        ("DEEPSEEK_API_KEY", "deepseek"),
        ("XAI_API_KEY", "xai"),
        ("ZHIPU_API_KEY", "zhipu"),
        ("GROQ_API_KEY", "groq"),
        ("MISTRAL_API_KEY", "mistral"),
        ("MOONSHOT_API_KEY", "moonshot"),
        ("DASHSCOPE_API_KEY", "dashscope"),
        ("SILICONFLOW_API_KEY", "siliconflow"),
    ];
    for (env_key, provider) in PROVIDER_ENV_KEYS {
        if lookup_env_override(env, env_key).is_some_and(|v| !v.is_empty()) {
            return AuthStatus {
                state: AuthState::Authenticated,
                account_label: Some((*provider).to_string()),
                auth_method: Some("env_api_key".into()),
                login_hint: None,
            };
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

/// 从单个 OpenCode 模型对象提取上下文窗口（兼容 `limit.context` 及 ACP 常用字段）。
fn extract_opencode_cached_context_window(obj: &serde_json::Value) -> u32 {
    obj.pointer("/limit/context")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| extract_context_window(obj))
}

/// 只读加载 OpenCode 本地模型缓存 / 配置文件中的 `context_window` 映射（单文件上限 16 MiB）。
fn load_opencode_local_model_context_windows(env: &[(String, String)]) -> HashMap<String, u32> {
    const MAX_CACHE_BYTES: u64 = 16 * 1024 * 1024;
    let mut candidates = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !candidates.iter().any(|existing: &PathBuf| existing == &p) {
            candidates.push(p);
        }
    };
    if let Some(cache_home) = lookup_env_override(env, "XDG_CACHE_HOME").filter(|s| !s.is_empty()) {
        push_unique(PathBuf::from(cache_home).join("opencode/models.json"));
    } else if let Some(home) = resolve_env_home(env) {
        push_unique(home.join(".cache/opencode/models.json"));
    }
    if let Some(data_home) = lookup_env_override(env, "XDG_DATA_HOME").filter(|s| !s.is_empty()) {
        push_unique(PathBuf::from(data_home).join("opencode/models.json"));
    } else if let Some(home) = resolve_env_home(env) {
        push_unique(home.join(".local/share/opencode/models.json"));
    }
    if let Some(cfg_dir) = resolve_opencode_config_dir_from_env(env) {
        push_unique(cfg_dir.join("opencode.json"));
    }

    let mut map = HashMap::new();
    for path in candidates {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if !meta.is_file() || meta.len() > MAX_CACHE_BYTES {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
            continue;
        };
        let Some(root) = val.as_object() else {
            continue;
        };
        // 1. 解析 opencode.json 的 `provider.<p>.models.<m>`
        if let Some(providers) = root.get("provider").and_then(serde_json::Value::as_object) {
            for (prov_id, prov_val) in providers {
                if let Some(models) = prov_val.get("models").and_then(serde_json::Value::as_object)
                {
                    for (model_id, m_val) in models {
                        let ctx = extract_opencode_cached_context_window(m_val);
                        if ctx > 0 {
                            map.entry(format!("{prov_id}/{model_id}")).or_insert(ctx);
                            map.entry(model_id.clone()).or_insert(ctx);
                        }
                    }
                }
            }
        }
        // 2. 解析 models.json 扁平 `{ "provider/model": {...} }` 或 `models.dev` 嵌套 `{ "provider": { "models": {...} } }`
        for (k, v) in root {
            if k == "provider" {
                continue;
            }
            if k.contains('/') {
                let ctx = extract_opencode_cached_context_window(v);
                if ctx > 0 {
                    map.entry(k.clone()).or_insert(ctx);
                }
            } else if let Some(models) = v.get("models").and_then(serde_json::Value::as_object) {
                for (model_id, m_val) in models {
                    let ctx = extract_opencode_cached_context_window(m_val);
                    if ctx > 0 {
                        map.entry(format!("{k}/{model_id}")).or_insert(ctx);
                    }
                }
            }
        }
    }
    map
}

/// 准备 OpenCode 受管 `OPENCODE_CONFIG_DIR` Overlay、JS Hook 插件、版本化系统提示词与环境变量。
/// 任何步骤失败直接返回 `Err`，绝不退化修改用户真实 `OPENCODE_CONFIG_DIR` / `~/.config/opencode`。
pub fn prepare_opencode_overlay(
    spec: &SessionOpenSpec,
    user_config_dir: Option<PathBuf>,
    cli_version: Option<SemVer>,
) -> std::result::Result<PreparedOpenCodeEnv, String> {
    let source_dir = resolve_user_opencode_config_dir(&spec.env, user_config_dir);

    let raw_stage = spec.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 OpenCode stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-opencode-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 OpenCode 兜底临时目录 `{}` 失败: {e}", dir.display()))?;
        let guard = FallbackStageGuard(Some(dir.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(
                |e| {
                    format!(
                        "设置 OpenCode 兜底临时目录 `{}` 权限 0700 失败: {e}",
                        dir.display()
                    )
                },
            )?;
        }
        (dir, guard)
    };

    let overlay_dir = stage_dir.join("overlay-opencode");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir: source_dir.clone(),
        overlay_dir,
        exclude_entries: vec![
            "plugins".into(),
            "AGENTS.md".into(),
            "opencode.json".into(),
        ],
        windows_copy_allowlist: vec!["auth.json".into()],
    })
    .map_err(|e| format!("准备 OpenCode 受管 Overlay 目录失败: {e}"))?;

    // 1. 在独立真实 `plugins/` 目录中继承用户原有非同名插件，再写入受管 JS Hook 桥接插件（0600 原子写入）。
    link_user_opencode_plugins(source_dir.as_deref(), overlay.root())?;
    let hook_plugin_js = render_opencode_hook_plugin_js(&spec.hooks);
    overlay
        .write_atomic_0600("plugins/zeroflow-hook-plugin.js", hook_plugin_js.as_bytes())
        .map_err(|e| format!("写入 OpenCode Overlay Hook 插件失败: {e}"))?;

    // 2. 按版本投放系统提示词：2.x 合并写入 Overlay AGENTS.md；1.x 落盘 <stage_dir>/system-prompt.md 并传入 instructions。
    let is_v2 = cli_version.is_some_and(|v| v.major >= 2);
    let mut system_prompt_file: Option<PathBuf> = None;

    if is_v2 {
        let user_agents_raw = if let Some(src) = source_dir.as_ref() {
            let agents_path = src.join("AGENTS.md");
            match std::fs::read_to_string(&agents_path) {
                Ok(content) => Some(content),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(format!(
                        "只读读取用户 OpenCode AGENTS.md `{}` 失败: {e}",
                        agents_path.display()
                    ));
                }
            }
        } else {
            None
        };

        let user_part = user_agents_raw
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let sys_part = (!spec.system_prompt.trim().is_empty()).then_some(spec.system_prompt.trim());
        let merged_agents = match (user_part, sys_part) {
            (Some(u), Some(s)) => Some(format!("{u}\n\n{s}\n")),
            (Some(u), None) => Some(format!("{u}\n")),
            (None, Some(s)) => Some(format!("{s}\n")),
            (None, None) => None,
        };
        if let Some(content) = merged_agents {
            overlay
                .write_atomic_0600("AGENTS.md", content.as_bytes())
                .map_err(|e| format!("写入 OpenCode Overlay AGENTS.md 失败: {e}"))?;
        }
    } else if !spec.system_prompt.trim().is_empty() {
        let prompt_path = stage_dir.join("system-prompt.md");
        write_stage_file_0600(&prompt_path, spec.system_prompt.as_bytes())
            .map_err(|e| format!("写入 OpenCode 1.x 系统提示词文件失败: {e}"))?;
        system_prompt_file = Some(prompt_path);
    }

    // 3. 渲染受管 OPENCODE_CONFIG_CONTENT JSON
    let cfg_val = render_opencode_config_content(
        &spec.mcp_servers,
        &spec.skill_roots,
        cli_version,
        system_prompt_file.as_deref(),
    );
    let config_content_json = serde_json::to_string(&cfg_val)
        .map_err(|e| format!("序列化 OpenCode OPENCODE_CONFIG_CONTENT 失败: {e}"))?;

    // 4. 环境变量大小写无关去重，并强制注入受管配置与 Hook 运行时对齐变量
    let mut env = Vec::with_capacity(spec.env.len() + 5);
    for kv in &spec.env {
        upsert_env_case_insensitive(&mut env, kv.key.clone(), kv.value.clone());
    }
    upsert_env_case_insensitive(
        &mut env,
        "OPENCODE_CONFIG_DIR".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(
        &mut env,
        "OPENCODE_CONFIG_CONTENT".into(),
        config_content_json.clone(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "opencode".into());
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

    Ok(PreparedOpenCodeEnv {
        overlay,
        config_content_json,
        system_prompt_file,
        env,
        _fallback_stage: fallback_guard,
    })
}

/// 有限读取异步流前 `limit` 字节，同时继续排空剩余字节以防子进程写满管道缓冲卡死。
pub(crate) async fn read_capped_and_drain<R: AsyncRead + Unpin>(
    mut reader: R,
    limit: usize,
) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        if buf.len() < limit {
            let remain = limit - buf.len();
            buf.extend_from_slice(&chunk[..n.min(remain)]);
        }
    }
    buf
}

/// 在隔离进程组下运行带短超时与可选取消信号的探测命令；超时或取消即整树回收子进程，避免残留孤儿。
async fn run_isolated_probe_command(
    bin: &Path,
    args: &[&str],
    env: &[(String, String)],
    timeout: Duration,
    cancel: Option<(&AtomicBool, &Notify)>,
) -> Option<(std::process::ExitStatus, String, String)> {
    if let Some((flag, _)) = cancel {
        if flag.load(Ordering::SeqCst) {
            return None;
        }
    }

    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_isolated_command(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }

    let mut child = cmd.spawn().ok()?;
    let stdout_task = child
        .stdout
        .take()
        .map(|s| tokio::spawn(read_capped_and_drain(s, 65_536)));
    let stderr_task = child
        .stderr
        .take()
        .map(|s| tokio::spawn(read_capped_and_drain(s, 16_384)));

    let wait_res = if let Some((flag, notify)) = cancel {
        let notified = notify.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if flag.load(Ordering::SeqCst) {
            kill_process_tree(&mut child).await;
            return None;
        }
        tokio::select! {
            biased;
            _ = &mut notified => {
                kill_process_tree(&mut child).await;
                return None;
            }
            res = tokio::time::timeout(timeout, child.wait()) => res,
        }
    } else {
        tokio::time::timeout(timeout, child.wait()).await
    };

    match wait_res {
        Ok(Ok(status)) => {
            let stdout_bytes = match stdout_task {
                Some(h) => tokio::time::timeout(Duration::from_millis(200), h)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            let stderr_bytes = match stderr_task {
                Some(h) => tokio::time::timeout(Duration::from_millis(200), h)
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            Some((
                status,
                String::from_utf8_lossy(&stdout_bytes).into_owned(),
                String::from_utf8_lossy(&stderr_bytes).into_owned(),
            ))
        }
        Ok(Err(_)) | Err(_) => {
            kill_process_tree(&mut child).await;
            None
        }
    }
}

/// 带进程隔离与短超时探测 `opencode acp --help`，判定本机 OpenCode CLI 是否支持 ACP 长连接。
pub async fn probe_acp_support(bin: &Path, env: &[(String, String)], timeout: Duration) -> bool {
    let Some((status, stdout, stderr)) =
        run_isolated_probe_command(bin, &["acp", "--help"], env, timeout, None).await
    else {
        return false;
    };
    if !status.success() {
        return false;
    }
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    let has_unsupported_err = combined.contains("unknown command")
        || combined.contains("unrecognized subcommand")
        || combined.contains("unexpected argument");
    !has_unsupported_err && combined.contains("acp")
}

/// 异步读取 `opencode --version` 原始输出并尝试解析 `SemVer`。
pub(crate) async fn read_opencode_version(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
    cancel: Option<(&AtomicBool, &Notify)>,
) -> Option<(String, Option<SemVer>)> {
    let (status, stdout, stderr) =
        run_isolated_probe_command(bin, &["--version"], env, timeout, cancel).await?;
    if !status.success() {
        return None;
    }
    let raw_out = stdout.trim();
    let raw = if !raw_out.is_empty() {
        raw_out.to_string()
    } else {
        stderr.trim().to_string()
    };
    if raw.is_empty() {
        return None;
    }
    let semver = SemVer::parse(&raw);
    Some((raw, semver))
}

/// 异步读取 `opencode models` 模型列表（带进程隔离与超时回收）。
async fn read_opencode_models(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> Vec<ModelDescriptor> {
    let Some((status, stdout, _)) =
        run_isolated_probe_command(bin, &["models"], env, timeout, None).await
    else {
        return Vec::new();
    };
    if !status.success() {
        return Vec::new();
    }
    stdout
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && l.contains('/'))
        .map(|id| ModelDescriptor {
            id: id.to_string(),
            display_name: id.to_string(),
            context_window: 0,
            description: None,
            is_default: false,
            default_reasoning_effort: None,
            supported_reasoning_efforts: Vec::new(),
            options: Vec::new(),
        })
        .collect()
}

/// 规范化 OpenCode ACP 返回的模型展示名：去除与模型 ID 供应商段重复的前缀。
fn normalize_opencode_model_display_name(model_id: &str, raw_name: Option<&str>) -> String {
    let Some(name) = raw_name.map(str::trim).filter(|s| !s.is_empty()) else {
        return model_id.to_string();
    };
    if let (Some((provider, _)), Some((prefix, rest))) =
        (model_id.split_once('/'), name.split_once(" / "))
    {
        let trimmed_rest = rest.trim();
        if !trimmed_rest.is_empty() && prefix.trim().eq_ignore_ascii_case(provider.trim()) {
            return trimmed_rest.to_string();
        }
    }
    name.to_string()
}

/// 递归展开 ACP `configOptions[].options`（兼容扁平选项与分组选项）。
fn collect_acp_model_options(
    items: &[serde_json::Value],
    current_value: Option<&str>,
    out: &mut Vec<ModelDescriptor>,
) {
    for item in items {
        if let Some(nested) = item.get("options").and_then(serde_json::Value::as_array) {
            collect_acp_model_options(nested, current_value, out);
            continue;
        }
        let Some(id) = item
            .get("value")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let raw_name = item.get("name").and_then(serde_json::Value::as_str);
        let display_name = normalize_opencode_model_display_name(id, raw_name);
        let description = item
            .get("description")
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(ModelDescriptor {
            id: id.to_string(),
            display_name,
            context_window: extract_context_window(item),
            description,
            is_default: current_value == Some(id),
            default_reasoning_effort: None,
            supported_reasoning_efforts: Vec::new(),
            options: Vec::new(),
        });
    }
}

/// 从 ACP `configOptions` 提取除 `model`/`mode`/`thought_level|effort|reasoning` 与合成键之外的真实选项。
fn extract_opencode_extra_options_from_config(result: &serde_json::Value) -> Vec<OptionDescriptor> {
    extract_acp_options_from_config(result)
        .into_iter()
        .filter(|opt| {
            let id = opt.id.trim();
            if id.is_empty()
                || id == "model"
                || id.starts_with(SYNTHETIC_OPTION_PREFIX)
                || matches!(opt.role, OptionRole::Mode | OptionRole::Reasoning)
            {
                return false;
            }
            match opt.kind {
                OptionKind::Boolean => true,
                OptionKind::Select => !opt.choices.is_empty(),
            }
        })
        .collect()
}

/// 从 ACP `configOptions` 中提取模型思考等级（`category == "thought_level"` 或 `id == "effort"`）的可选值与默认值。
fn parse_opencode_effort_from_config_options(
    result: &serde_json::Value,
) -> (Option<String>, Vec<String>) {
    let Some(cfg_opts) = result
        .get("configOptions")
        .and_then(serde_json::Value::as_array)
    else {
        return (None, Vec::new());
    };
    let Some(effort_opt) = cfg_opts
        .iter()
        .find(|o| o.get("category").and_then(serde_json::Value::as_str) == Some("thought_level"))
        .or_else(|| {
            cfg_opts
                .iter()
                .find(|o| o.get("id").and_then(serde_json::Value::as_str) == Some("effort"))
        })
    else {
        return (None, Vec::new());
    };
    let default_effort = effort_opt
        .get("currentValue")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let mut supported = Vec::new();
    if let Some(options) = effort_opt
        .get("options")
        .and_then(serde_json::Value::as_array)
    {
        for item in options {
            if let Some(val) = item
                .get("value")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                if !supported.iter().any(|existing: &String| existing == val) {
                    supported.push(val.to_string());
                }
            }
        }
    }
    (default_effort, supported)
}

/// 从 ACP `session/new` 响应的 `configOptions` 中解析模型配置项 ID、当前模型与模型列表。
fn parse_opencode_models_from_session_new(
    result: &serde_json::Value,
) -> (Option<String>, Option<String>, Vec<ModelDescriptor>) {
    let Some(cfg_opts) = result
        .get("configOptions")
        .and_then(serde_json::Value::as_array)
    else {
        return (None, None, Vec::new());
    };
    let Some(model_opt) = cfg_opts
        .iter()
        .find(|o| o.get("category").and_then(serde_json::Value::as_str) == Some("model"))
        .or_else(|| {
            cfg_opts
                .iter()
                .find(|o| o.get("id").and_then(serde_json::Value::as_str) == Some("model"))
        })
    else {
        return (None, None, Vec::new());
    };
    let model_config_id = model_opt
        .get("id")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let current_value = model_opt
        .get("currentValue")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let Some(options) = model_opt
        .get("options")
        .and_then(serde_json::Value::as_array)
    else {
        return (model_config_id, current_value, Vec::new());
    };
    let mut out = Vec::new();
    collect_acp_model_options(options, current_value.as_deref(), &mut out);
    (model_config_id, current_value, out)
}

/// 在轻量 ACP 模型探测连接上发送一条 JSON-RPC 请求并等待对应 `id` 的响应，顺带收集 `available_commands_update`。
async fn acp_probe_rpc_call(
    stdin: &mut tokio::process::ChildStdin,
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
    id: u64,
    method: &str,
    params: serde_json::Value,
    collected_commands: &mut Vec<SlashCommandDescriptor>,
) -> Option<serde_json::Value> {
    let payload = serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params,
    });
    let mut buf = serde_json::to_vec(&payload).ok()?;
    buf.push(b'\n');
    stdin.write_all(&buf).await.ok()?;
    stdin.flush().await.ok()?;
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if val.get("method").and_then(serde_json::Value::as_str) == Some("session/update") {
            if let Some(upd) = val.pointer("/params/update") {
                if upd.get("sessionUpdate").and_then(serde_json::Value::as_str)
                    == Some("available_commands_update")
                {
                    let cmds = parse_available_commands_update(upd);
                    if !cmds.is_empty() {
                        *collected_commands = cmds;
                    }
                }
            }
            continue;
        }
        if val.get("id").and_then(serde_json::Value::as_u64) == Some(id) {
            if val.get("error").is_some_and(|e| !e.is_null()) {
                return None;
            }
            return Some(
                val.get("result")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
            );
        }
    }
    None
}

#[derive(Default)]
struct OpenCodeAcpProbeResult {
    models: Vec<ModelDescriptor>,
    permission_modes: Vec<PermissionModeDescriptor>,
    default_permission_mode: Option<String>,
    supports_steering: bool,
    slash_commands: Vec<SlashCommandDescriptor>,
}

/// 通过轻量 ACP 握手（`initialize` -> `session/new` -> `session/delete`）读取模型列表、原生权限模式与可用命令。
async fn read_opencode_catalog_via_acp(
    bin: &Path,
    env: &[(String, String)],
    timeout: Duration,
) -> OpenCodeAcpProbeResult {
    const PROBE_DISABLE_HOOK_ENV: &[(&str, &str)] = &[
        ("ZEROFLOW_DISABLE_USER_HOOKS", "1"),
        ("CLAUDE_CODE_DISABLE_HOOKS", "1"),
        ("DISABLE_HOOKS", "1"),
        ("NO_HOOKS", "1"),
    ];
    let deadline = Instant::now() + timeout;
    let mut cmd = Command::new(bin);
    cmd.arg("acp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    configure_isolated_command(&mut cmd);
    for (k, v) in env {
        cmd.env(k, v);
    }
    // 禁用用户 Hooks 的环境变量必须最后注入，防止调用方覆写破坏被动探测隔离。
    for (k, v) in PROBE_DISABLE_HOOK_ENV {
        cmd.env(k, v);
    }

    let Ok(mut child) = cmd.spawn() else {
        return OpenCodeAcpProbeResult::default();
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        kill_process_tree(&mut child).await;
        return OpenCodeAcpProbeResult::default();
    };

    let mut lines = BufReader::new(stdout).lines();
    let cwd = std::env::temp_dir().display().to_string();

    let probe_fut = async {
        let mut slash_commands = Vec::new();
        let init_res = acp_probe_rpc_call(
            &mut stdin,
            &mut lines,
            1,
            "initialize",
            serde_json::json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false
                }
            }),
            &mut slash_commands,
        )
        .await?;
        let can_delete = init_res
            .pointer("/agentCapabilities/sessionCapabilities/delete")
            .is_some();
        let supports_steering = init_res
            .pointer("/_meta/steering/supported")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);

        let sess_res = acp_probe_rpc_call(
            &mut stdin,
            &mut lines,
            2,
            "session/new",
            serde_json::json!({
                "cwd": cwd,
                "mcpServers": [],
            }),
            &mut slash_commands,
        )
        .await?;
        let (model_cfg_id, current_model, mut models) =
            parse_opencode_models_from_session_new(&sess_res);
        let (permission_modes, default_permission_mode) =
            extract_acp_permission_modes(&sess_res, &[], PermissionEnforcement::Hybrid);
        let session_id = sess_res
            .get("sessionId")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty());

        let mut next_rpc_id = 3u64;
        let init_extra_options = extract_opencode_extra_options_from_config(&sess_res);
        if !init_extra_options.is_empty() {
            for m in &mut models {
                m.options = init_extra_options.clone();
            }
        }
        if let (Some(sid), Some(cfg_id)) = (session_id, model_cfg_id.as_deref()) {
            let (init_def, init_sup) = parse_opencode_effort_from_config_options(&sess_res);
            if !init_sup.is_empty() {
                if let Some(cur_id) = current_model.as_deref() {
                    if let Some(m) = models.iter_mut().find(|m| m.id == cur_id) {
                        m.default_reasoning_effort = init_def;
                        m.supported_reasoning_efforts = init_sup;
                    }
                }
            }
            if models.len() <= 128 {
                for m in &mut models {
                    if current_model.as_deref() == Some(m.id.as_str()) {
                        continue;
                    }
                    // 预留 400ms 给 session/delete 收尾，严防多模型探测突破总预算。
                    if deadline.saturating_duration_since(Instant::now())
                        < Duration::from_millis(400)
                    {
                        break;
                    }
                    let req_id = next_rpc_id;
                    next_rpc_id += 1;
                    if let Ok(Some(res)) = tokio::time::timeout(
                        Duration::from_millis(500),
                        acp_probe_rpc_call(
                            &mut stdin,
                            &mut lines,
                            req_id,
                            "session/set_config_option",
                            serde_json::json!({
                                "sessionId": sid,
                                "configId": cfg_id,
                                "value": m.id,
                            }),
                            &mut slash_commands,
                        ),
                    )
                    .await
                    {
                        let (def_eff, sup_eff) = parse_opencode_effort_from_config_options(&res);
                        if !sup_eff.is_empty() {
                            m.default_reasoning_effort = def_eff;
                            m.supported_reasoning_efforts = sup_eff;
                        }
                        let model_opts = extract_opencode_extra_options_from_config(&res);
                        if !model_opts.is_empty() {
                            m.options = model_opts;
                        }
                    }
                }
            }
        }

        if can_delete {
            if let Some(sid) = session_id {
                let _ = tokio::time::timeout(
                    Duration::from_secs(1),
                    acp_probe_rpc_call(
                        &mut stdin,
                        &mut lines,
                        next_rpc_id,
                        "session/delete",
                        serde_json::json!({ "sessionId": sid }),
                        &mut slash_commands,
                    ),
                )
                .await;
            }
        }
        Some(OpenCodeAcpProbeResult {
            models,
            permission_modes,
            default_permission_mode,
            supports_steering,
            slash_commands,
        })
    };

    let result = tokio::time::timeout(timeout, probe_fut)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();

    drop(stdin);
    kill_process_tree(&mut child).await;
    result
}

pub struct OpenCodeRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for OpenCodeRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        let probe_started = Instant::now();
        let total_budget = Duration::from_secs(6);
        let env_pairs = dedup_env_pairs(&env);
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            &["opencode"],
            &env_pairs,
            &opencode_extra_bin_dirs(),
        );
        let cached_bin = match bin.as_deref() {
            Some(b) => Some(get_or_probe_opencode_binary(b, &env_pairs).await),
            None => None,
        };
        let (cli_version_raw, semver, supports_acp) = match cached_bin {
            Some(c) => (c.cli_version_raw, c.semver, c.supports_acp),
            None => (None, None, false),
        };
        let online = bin.is_some() && cli_version_raw.is_some();

        let (mut models, native_modes, native_default, supports_steering, slash_commands) =
            if online {
                let b = bin.as_deref().unwrap();
                let remain = total_budget.saturating_sub(probe_started.elapsed());
                let acp_cat = if supports_acp && remain >= Duration::from_millis(200) {
                    read_opencode_catalog_via_acp(b, &env_pairs, remain).await
                } else {
                    OpenCodeAcpProbeResult::default()
                };
                let models = if !acp_cat.models.is_empty() {
                    acp_cat.models
                } else {
                    let remain_models = total_budget.saturating_sub(probe_started.elapsed());
                    if remain_models >= Duration::from_millis(200) {
                        read_opencode_models(b, &env_pairs, remain_models).await
                    } else {
                        Vec::new()
                    }
                };
                let local_cmds = scan_opencode_commands(None, &env_pairs);
                // ACP 主命令优先，本地 Markdown 命令补缺且不翻转主命令 insert_only。
                let cmds = merge_slash_commands(acp_cat.slash_commands, local_cmds);
                (
                    models,
                    acp_cat.permission_modes,
                    acp_cat.default_permission_mode,
                    acp_cat.supports_steering,
                    cmds,
                )
            } else {
                (Vec::new(), Vec::new(), None, false, Vec::new())
            };

        if online && models.iter().any(|m| m.context_window == 0) {
            let ctx_cache = load_opencode_local_model_context_windows(&env_pairs);
            for m in &mut models {
                if m.context_window == 0 {
                    if let Some(&ctx) = ctx_cache.get(&m.id) {
                        m.context_window = ctx;
                    }
                }
            }
        }

        let (permission_modes, default_permission_mode) = if supports_acp {
            resolve_acp_permission_modes_with_fallback(native_modes, native_default, &[])
        } else {
            (Vec::new(), None)
        };
        let supports_reasoning_effort = models
            .iter()
            .any(|m| !m.supported_reasoning_efforts.is_empty());
        let capabilities = opencode_capabilities(
            semver,
            supports_acp,
            supports_reasoning_effort,
            supports_steering,
        );
        let auth = resolve_opencode_auth_status(online, &env_pairs);
        let mode_label = if supports_acp { "ACP 长连接" } else { "CLI 回退" };

        Ok(RuntimeInfo {
            id: "opencode".into(),
            display_name: "OpenCode CLI".into(),
            cli_version: cli_version_raw,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            auth,
            status_message: Some(if online {
                format!("在线就绪（{mode_label}）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 opencode CLI".into()
            }),
            capabilities,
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
        let started = Instant::now();
        let total_budget = Duration::from_secs(6);
        let env_pairs = dedup_env_pairs(&env);
        let local_cmds = scan_opencode_commands(cwd.as_deref(), &env_pairs);
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            &["opencode"],
            &env_pairs,
            &opencode_extra_bin_dirs(),
        );
        let acp_cmds = match bin.as_deref() {
            Some(b) => {
                let probe = get_or_probe_opencode_binary(b, &env_pairs).await;
                let remain = total_budget.saturating_sub(started.elapsed());
                if probe.supports_acp && remain >= Duration::from_millis(200) {
                    let cwd_path = cwd
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(Path::new);
                    probe_acp_commands(b, &["acp"], cwd_path, &env_pairs, remain).await
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        };
        Ok(merge_slash_commands(acp_cmds, local_cmds))
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&spec.env);
        let Some(binary) = find_binary_with_extra_dirs(
            spec.binary_path.as_deref(),
            &["opencode"],
            &env_pairs,
            &opencode_extra_bin_dirs(),
        ) else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `opencode` CLI".into()));
        };

        match open_opencode_session(spec, binary).await {
            Ok(session) => Ok(WitResult::Ok(session)),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }
}

/// 合并主命令（ACP）与次命令（本地 Markdown），规范化 `kind` 且绝不从次命令翻转主命令的 `insert_only`。
fn merge_slash_commands(
    primary: Vec<SlashCommandDescriptor>,
    secondary: Vec<SlashCommandDescriptor>,
) -> Vec<SlashCommandDescriptor> {
    let mut merged: BTreeMap<String, SlashCommandDescriptor> = BTreeMap::new();
    for mut cmd in primary {
        let name = cmd.name.trim().trim_start_matches('/');
        if name.is_empty() {
            continue;
        }
        cmd.name = name.to_string();
        cmd.kind = classify_slash_command_kind(&cmd.name, cmd.source.as_deref(), Some(&cmd.kind));
        merged.entry(cmd.name.to_ascii_lowercase()).or_insert(cmd);
    }
    for mut cmd in secondary {
        let name = cmd.name.trim().trim_start_matches('/');
        if name.is_empty() {
            continue;
        }
        cmd.name = name.to_string();
        cmd.kind = classify_slash_command_kind(&cmd.name, cmd.source.as_deref(), Some(&cmd.kind));
        let key = cmd.name.to_ascii_lowercase();
        if let Some(existing) = merged.get_mut(&key) {
            if existing.description.is_none() && cmd.description.is_some() {
                existing.description = cmd.description;
            }
            if existing.argument_hint.is_none() && cmd.argument_hint.is_some() {
                existing.argument_hint = cmd.argument_hint;
            }
            if existing.source.is_none() && cmd.source.is_some() {
                existing.source = cmd.source;
            }
            for alias in cmd.aliases {
                if !alias.eq_ignore_ascii_case(&existing.name)
                    && !existing.aliases.iter().any(|a| a.eq_ignore_ascii_case(&alias))
                {
                    existing.aliases.push(alias);
                }
            }
        } else {
            merged.insert(key, cmd);
        }
    }
    let mut out: Vec<SlashCommandDescriptor> = merged.into_values().collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// 复用共享 `zf_runtime_kit::command_scan` 递归扫描项目与用户级 OpenCode 命令目录。
fn scan_opencode_commands(cwd: Option<&str>, env: &[(String, String)]) -> Vec<SlashCommandDescriptor> {
    let mut roots: Vec<CommandScanRoot> = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        roots.push(CommandScanRoot::project(
            Path::new(dir).join(".opencode").join("commands"),
            "project",
        ));
    }
    if let Some(cfg_dir) = resolve_opencode_config_dir_from_env(env) {
        roots.push(CommandScanRoot::user(cfg_dir.join("commands"), "user"));
    }
    scan_markdown_commands(&roots)
}

pub struct OpenCodeRuntimePlugin {
    server: AdapterServer<OpenCodeRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for OpenCodeRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "opencode")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, OpenCodeRuntimeImpl),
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
        AgentEvent, HookEventKind, HookSpec, InteractionMode, McpServerSpec, McpTransport,
        OptionPatch, OptionUpdateOutcome, PermissionReplyDecision, SkillRootSpec, ToolPolicySpec,
        TurnRequest,
    };
    use zf_runtime_kit::contract_test::{run_adapter_contract_suite, ContractFixture};
    use zpf_sdk::InvokeOpts;

    #[cfg(unix)]
    fn write_executable(path: &Path, content: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, content).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn base_open_spec(cwd: &Path, stage_dir: &str) -> SessionOpenSpec {
        SessionOpenSpec {
            cwd: cwd.display().to_string(),
            stage_dir: stage_dir.to_string(),
            model: "anthropic/claude-sonnet-4-5".into(),
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: None,
            extra_args: vec![],
            system_prompt: "# ZeroFlow Node Rules".into(),
            env: vec![],
            mcp_servers: vec![McpServerSpec {
                id: "zeroflow-ui".into(),
                transport: McpTransport::Stdio,
                command: Some("/bin/zf".into()),
                args: vec!["ui-mcp".into()],
                url: None,
                headers: vec![],
                env: vec![],
                priority: true,
            }],
            hooks: vec![HookSpec {
                event: HookEventKind::PreToolUse,
                matcher: Some("*".into()),
                command: "/bin/zf".into(),
                args: vec!["hook".into(), "pre-tool".into()],
                timeout_secs: 5,
            }],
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
        }
    }

    fn mk_turn(prompt: &str) -> TurnRequest {
        TurnRequest {
            prompt: prompt.into(),
            attachments: vec![],
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        }
    }

    #[test]
    fn opencode_overlay_writes_hook_plugin_and_merges_v2_agents_md_without_touching_user_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(&user_cfg).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "user-auth").unwrap();
        std::fs::write(user_cfg.join("AGENTS.md"), "# User Global Rules\n").unwrap();

        let stage = tmp.path().join("stage");
        std::fs::create_dir_all(&stage).unwrap();
        let mut spec = base_open_spec(tmp.path(), &stage.display().to_string());
        spec.mcp_servers.clear();

        {
            let prep = prepare_opencode_overlay(
                &spec,
                Some(user_cfg.clone()),
                Some(SemVer {
                    major: 2,
                    minor: 0,
                    patch: 14,
                }),
            )
            .unwrap();
            let ov = prep.overlay.root();
            assert!(ov.join("auth.json").exists());
            assert!(ov.join("plugins/zeroflow-hook-plugin.js").is_file());
            let merged_agents = std::fs::read_to_string(ov.join("AGENTS.md")).unwrap();
            assert!(merged_agents.contains("User Global Rules"));
            assert!(merged_agents.contains("ZeroFlow Node Rules"));
            assert!(prep.system_prompt_file.is_none());
            let cfg_val: serde_json::Value =
                serde_json::from_str(&prep.config_content_json).unwrap();
            assert_eq!(cfg_val["skills"]["paths"][0], "/tmp/flat");
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "OPENCODE_CONFIG_DIR" && v == &ov.display().to_string()));
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "ZF_RUNTIME" && v == "opencode"));
            assert!(prep
                .env
                .iter()
                .any(|(k, v)| k == "ZF_ALLOW_SHELL" && v == "1"));
        }

        assert_eq!(
            std::fs::read_to_string(user_cfg.join("AGENTS.md")).unwrap(),
            "# User Global Rules\n"
        );
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("auth.json")).unwrap(),
            "user-auth"
        );
    }

    #[test]
    fn opencode_overlay_v1_writes_0600_system_prompt_and_flat_mcp_without_skills_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(user_cfg.join("plugins")).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "token-v1").unwrap();
        std::fs::write(user_cfg.join("opencode.json"), r#"{"user":true}"#).unwrap();
        std::fs::write(user_cfg.join("plugins/user-plugin.js"), "// user").unwrap();
        std::fs::write(user_cfg.join("plugins/zeroflow-hook-plugin.js"), "// legacy-user").unwrap();
        std::fs::write(user_cfg.join("AGENTS.md"), "# User v1").unwrap();

        let stage = tmp.path().join("stage-v1");
        std::fs::create_dir_all(&stage).unwrap();
        let spec = base_open_spec(tmp.path(), &stage.display().to_string());

        let prep = prepare_opencode_overlay(
            &spec,
            Some(user_cfg.clone()),
            Some(SemVer {
                major: 1,
                minor: 9,
                patch: 2,
            }),
        )
        .unwrap();

        let ov = prep.overlay.root();
        assert!(!ov.join("AGENTS.md").exists());
        assert!(!ov.join("opencode.json").exists());
        assert!(ov.join("plugins/user-plugin.js").exists());
        assert!(ov.join("plugins/zeroflow-hook-plugin.js").is_file());
        assert!(ov.join("auth.json").exists());
        #[cfg(unix)]
        {
            assert!(!std::fs::symlink_metadata(ov.join("plugins"))
                .unwrap()
                .file_type()
                .is_symlink());
            assert!(std::fs::symlink_metadata(ov.join("plugins/user-plugin.js"))
                .unwrap()
                .file_type()
                .is_symlink());
            assert!(
                !std::fs::symlink_metadata(ov.join("plugins/zeroflow-hook-plugin.js"))
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
        assert_eq!(
            std::fs::read_to_string(user_cfg.join("plugins/zeroflow-hook-plugin.js")).unwrap(),
            "// legacy-user"
        );

        let sp_file = prep
            .system_prompt_file
            .as_ref()
            .expect("1.x 路径必须生成 system-prompt.md");
        assert_eq!(sp_file, &stage.join("system-prompt.md"));
        assert_eq!(
            std::fs::read_to_string(sp_file).unwrap(),
            "# ZeroFlow Node Rules"
        );

        let cfg: serde_json::Value = serde_json::from_str(&prep.config_content_json).unwrap();
        assert_eq!(cfg["instructions"][0], sp_file.display().to_string());
        assert!(cfg["mcp"]["zeroflow-ui"].is_object());
        assert!(cfg["mcp"].get("servers").is_none());
        assert!(cfg.get("skills").is_none());
    }

    #[test]
    fn opencode_overlay_dedups_env_enforces_allow_shell_and_cleans_fallback_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(&user_cfg).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "secret").unwrap();

        let mut spec = base_open_spec(tmp.path(), "");
        spec.tool_policy.allow_shell = false;
        spec.tool_policy.zf_bin_path = "/opt/zeroflow/bin/zf".into();
        spec.env = vec![
            EnvPair {
                key: "opencode_config_dir".into(),
                value: "/should/be/overridden".into(),
            },
            EnvPair {
                key: "zf_allow_shell".into(),
                value: "1".into(),
            },
            EnvPair {
                key: "CUSTOM_KEY".into(),
                value: "v1".into(),
            },
            EnvPair {
                key: "custom_key".into(),
                value: "v2".into(),
            },
        ];

        let fallback_parent: PathBuf;
        {
            let prep = prepare_opencode_overlay(
                &spec,
                Some(user_cfg.clone()),
                Some(SemVer {
                    major: 2,
                    minor: 0,
                    patch: 13,
                }),
            )
            .unwrap();
            let ov = prep.overlay.root().to_path_buf();
            fallback_parent = ov.parent().unwrap().to_path_buf();
            let get_val = |target: &str| {
                prep.env
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case(target))
                    .map(|(_, v)| v.clone())
            };
            assert_eq!(get_val("OPENCODE_CONFIG_DIR"), Some(ov.display().to_string()));
            assert_eq!(get_val("ZF_ALLOW_SHELL").as_deref(), Some("0"));
            assert_eq!(get_val("CUSTOM_KEY").as_deref(), Some("v2"));
        }
        assert!(!fallback_parent.exists());
    }

    #[test]
    fn opencode_capabilities_honestly_reflect_version_and_acp_support() {
        let v2_14_acp = opencode_capabilities(
            Some(SemVer {
                major: 2,
                minor: 0,
                patch: 14,
            }),
            true,
            true,
            true,
        );
        assert_eq!(v2_14_acp.transport, TransportMode::Acp);
        assert!(v2_14_acp.supports_followup);
        assert!(v2_14_acp.supports_live_permission_callback);
        assert!(v2_14_acp.supports_native_subagents);
        assert_eq!(v2_14_acp.steering, SteeringMode::InjectLive);
        assert_eq!(v2_14_acp.skill_delivery, SkillDeliveryMode::NativeRoots);

        let v1_cli = opencode_capabilities(
            Some(SemVer {
                major: 1,
                minor: 4,
                patch: 0,
            }),
            false,
            false,
            false,
        );
        assert_eq!(v1_cli.transport, TransportMode::OneShotCli);
        assert!(!v1_cli.supports_followup);
        assert!(!v1_cli.supports_live_permission_callback);
        assert_eq!(v1_cli.skill_delivery, SkillDeliveryMode::PromptIndexOnly);
    }

    #[test]
    fn normalize_opencode_model_display_name_strips_duplicate_provider_prefix() {
        assert_eq!(
            normalize_opencode_model_display_name(
                "magpie/qoder/dfmodel",
                Some("magpie / DeepSeek-Flash · Qoder"),
            ),
            "DeepSeek-Flash · Qoder"
        );
        assert_eq!(
            normalize_opencode_model_display_name("openai/gpt-5", Some("GPT-5")),
            "GPT-5"
        );
    }

    #[tokio::test]
    async fn probe_acp_support_rejects_root_help_fallback_and_kills_hanging_process() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let root_help = tmp.path().join("root-help-opencode");
            write_executable(
                &root_help,
                "#!/bin/sh\necho 'Usage: opencode run [options]'\nexit 0\n",
            );
            assert!(!probe_acp_support(&root_help, &[], Duration::from_secs(2)).await);

            let hanging = tmp.path().join("hanging-opencode");
            write_executable(&hanging, "#!/bin/sh\nsleep 30 & wait\n");
            let started = std::time::Instant::now();
            assert!(!probe_acp_support(&hanging, &[], Duration::from_millis(200)).await);
            assert!(started.elapsed() < Duration::from_secs(3));
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn opencode_binary_fingerprint_cache_avoids_repeat_cold_probes_and_passes_contract_suite() {
        let tmp = tempfile::tempdir().unwrap();
        let probe_log = tmp.path().join("cold-probe-calls.log");
        let deleted_flag = tmp.path().join("deleted-sid.txt");
        let user_cfg = tmp.path().join("user-opencode");
        std::fs::create_dir_all(&user_cfg).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "auth-v3").unwrap();
        std::fs::write(user_cfg.join("AGENTS.md"), "# User Rules\n").unwrap();

        let fake_opencode = tmp.path().join("fake-opencode-v3");
        write_executable(
            &fake_opencode,
            &format!(
                r#"#!/usr/bin/env python3
import json, sys

probe_log = {probe_log:?}
deleted_flag = {deleted_flag:?}
args = sys.argv[1:]
if args == ["--version"]:
    with open(probe_log, "a") as f:
        f.write("version\n")
    print("opencode v2.6.7")
    sys.exit(0)
if args == ["acp", "--help"]:
    with open(probe_log, "a") as f:
        f.write("acp-help\n")
    print("Usage: opencode acp")
    sys.exit(0)
if args == ["models"]:
    print("magpie/qoder/dfmodel")
    sys.exit(0)
if args and args[0] == "acp":
    mode = "build"
    model = "magpie/qoder/dfmodel"
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        params = msg.get("params", {{}})
        if method == "initialize":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "protocolVersion": 1,
                    "agentCapabilities": {{ "sessionCapabilities": {{ "delete": {{}} }} }},
                    "_meta": {{ "steering": {{ "supported": True }} }}
                }}
            }}), flush=True)
        elif method == "session/new":
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "sessionId": "oc-v3-sess",
                    "modes": {{
                        "currentModeId": mode,
                        "availableModes": [
                            {{ "id": "plan", "name": "Plan" }},
                            {{ "id": "build", "name": "Build" }}
                        ]
                    }},
                    "configOptions": [{{
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": model,
                        "options": [
                            {{ "value": "magpie/qoder/dfmodel", "name": "magpie / DeepSeek-Flash · Qoder" }},
                            {{ "value": "magpie/aws-quick/balanced", "name": "magpie / Auto Balanced · AWS Quick" }}
                        ]
                    }}]
                }}
            }}), flush=True)
        elif method == "session/set_mode":
            mode = params.get("modeId", mode)
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/set_config_option":
            val = params.get("value")
            if params.get("configId") == "model":
                model = val
            print(json.dumps({{
                "jsonrpc": "2.0",
                "id": mid,
                "result": {{
                    "configOptions": [
                        {{ "id": "model", "category": "model", "currentValue": model }},
                        {{
                            "id": "effort",
                            "category": "thought_level",
                            "currentValue": "default",
                            "options": [
                                {{ "value": "low", "name": "Low" }},
                                {{ "value": "high", "name": "High" }},
                                {{ "value": "default", "name": "Default" }}
                            ]
                        }}
                    ]
                }}
            }}), flush=True)
        elif method == "session/delete":
            with open(deleted_flag, "w") as f:
                f.write(params.get("sessionId", ""))
            print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{}}}}), flush=True)
        elif method == "session/prompt":
            text = params["prompt"][0]["text"]
            if text == "perm":
                print(json.dumps({{"jsonrpc":"2.0","id":901,"method":"session/request_permission","params":{{"sessionId":"oc-v3-sess","toolCall":{{"toolCallId":"c1","name":"Bash","kind":"execute","rawInput":{{"command":"cargo check"}}}},"options":[{{"optionId":"always","kind":"allow_always"}},{{"optionId":"once","kind":"allow_once"}},{{"optionId":"deny","kind":"reject_once"}}]}}}}), flush=True)
                rep = json.loads(sys.stdin.readline())
                assert rep["result"]["outcome"]["optionId"] == "once"
                print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
            elif text == "subagent":
                print(json.dumps({{"jsonrpc":"2.0","method":"session/update","params":{{"sessionId":"oc-v3-sess","update":{{"sessionUpdate":"subagent_update","subagentId":"oc-sub","title":"Sub","status":"completed"}}}}}}), flush=True)
                print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
            elif text == "interrupt":
                for cl in sys.stdin:
                    if json.loads(cl.strip()).get("method") == "session/cancel":
                        print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"cancelled"}}}}), flush=True)
                        break
            else:
                print(json.dumps({{"jsonrpc":"2.0","id":mid,"result":{{"stopReason":"end_turn"}}}}), flush=True)
"#,
                probe_log = probe_log.display().to_string(),
                deleted_flag = deleted_flag.display().to_string()
            ),
        );

        struct OpenCodeTestWrapper {
            bin: PathBuf,
        }
        #[zpf_sdk::async_trait]
        impl Adapter for OpenCodeTestWrapper {
            async fn probe(&self) -> Result<RuntimeInfo> {
                OpenCodeRuntimeImpl
                    .probe_with_config(Some(self.bin.display().to_string()), vec![])
                    .await
            }
            async fn probe_with_config(
                &self,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<RuntimeInfo> {
                OpenCodeRuntimeImpl.probe_with_config(binary_path, env).await
            }
            async fn probe_commands(
                &self,
                cwd: Option<String>,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<Vec<SlashCommandDescriptor>> {
                OpenCodeRuntimeImpl
                    .probe_commands(cwd, binary_path, env)
                    .await
            }
            async fn open_session(
                &self,
                mut spec: SessionOpenSpec,
            ) -> Result<WitResult<AgentSession, String>> {
                spec.binary_path = Some(self.bin.display().to_string());
                OpenCodeRuntimeImpl.open_session(spec).await
            }
        }

        let adapter = OpenCodeTestWrapper {
            bin: fake_opencode.clone(),
        };

        // 1. 探测并校验模型友好名、原生权限模式与临时会话清理
        let info = adapter.probe().await.unwrap();
        assert!(info.online);
        assert!(info.capabilities.supports_reasoning_effort);
        assert_eq!(info.models[0].display_name, "DeepSeek-Flash · Qoder");
        assert_eq!(
            std::fs::read_to_string(&deleted_flag).unwrap(),
            "oc-v3-sess"
        );

        // 2. 运行全部 5 项标准 Adapter 契约测试（内部会多次调用 probe + open_session）
        let mut open_spec = base_open_spec(tmp.path(), &tmp.path().join("stage").display().to_string());
        open_spec.model = "magpie/qoder/dfmodel".into();
        open_spec.env = vec![EnvPair {
            key: "OPENCODE_CONFIG_DIR".into(),
            value: user_cfg.display().to_string(),
        }];

        let mut fixture = ContractFixture::new(
            open_spec,
            mk_turn("t1"),
            mk_turn("t2"),
            OptionPatch {
                model: Some("magpie/aws-quick/balanced".into()),
                reasoning_effort: None,
                clear_reasoning_effort: false,
                permission_mode: Some("plan".into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids = vec!["plan".into(), "build".into()];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::AppliedLive);
        fixture.permission_turn = Some(mk_turn("perm"));
        fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
        fixture.subagent_turn = Some(mk_turn("subagent"));
        fixture.interrupt_turn = Some(mk_turn("interrupt"));

        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("opencode 插件必须通过全部 5 项标准契约测试");

        // 3. 验证二进制指纹缓存生效：多次 probe + 5 次 open_session 全程仅触发一次 `--version` 与 `acp --help`
        let log_lines: Vec<String> = std::fs::read_to_string(&probe_log)
            .unwrap()
            .lines()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            log_lines,
            vec!["version".to_string(), "acp-help".to_string()],
            "二进制指纹缓存生效后严禁每次 open_session 重复执行 --version / acp --help 探针，实际: {log_lines:?}"
        );

        // 4. 模拟二进制文件升级（文件大小变化导致指纹变化），缓存必须自动失效并重新探测一次
        let mut upgraded = std::fs::read_to_string(&fake_opencode).unwrap();
        upgraded.push_str("\n# upgraded binary fingerprint\n");
        write_executable(&fake_opencode, &upgraded);
        let _ = adapter.probe().await.unwrap();
        let log_after_upgrade: Vec<String> = std::fs::read_to_string(&probe_log)
            .unwrap()
            .lines()
            .map(ToString::to_string)
            .collect();
        assert_eq!(
            log_after_upgrade,
            vec![
                "version".to_string(),
                "acp-help".to_string(),
                "version".to_string(),
                "acp-help".to_string(),
            ],
            "二进制指纹变更后必须失效旧缓存并重新探测一次: {log_after_upgrade:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn opencode_legacy_cli_fallback_supports_multi_turn_and_clean_close() {
        let tmp = tempfile::tempdir().unwrap();
        let user_cfg = tmp.path().join("user-opencode-v1");
        std::fs::create_dir_all(&user_cfg).unwrap();
        std::fs::write(user_cfg.join("auth.json"), "auth-v1").unwrap();

        let stage = tmp.path().join("stage-cli");
        let fake_cli = tmp.path().join("fake-opencode-v1-cli");
        write_executable(
            &fake_cli,
            r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 1.8.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.stderr.write("error: unknown command 'acp'\n")
    sys.exit(1)
if args and args[0] == "run":
    has_session = "--session" in args
    prompt = args[-1]
    print(json.dumps({"sessionID":"oc-cli-99","type":"text","part":{"text":f"cli:{prompt}:resumed={has_session}"}}), flush=True)
    sys.exit(0)
sys.exit(2)
"#,
        );

        let mut spec = base_open_spec(tmp.path(), &stage.display().to_string());
        spec.binary_path = Some(fake_cli.display().to_string());
        spec.env = vec![EnvPair {
            key: "OPENCODE_CONFIG_DIR".into(),
            value: user_cfg.display().to_string(),
        }];

        let session = match OpenCodeRuntimeImpl.open_session(spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("open_session 失败: {e}"),
        };
        let mut rx = session.events(InvokeOpts::default()).await.unwrap();

        let t1 = match session
            .start_turn(mk_turn("first"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut saw_degraded = false;
        let mut out1 = String::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::CapabilityDegraded(r) if r == "opencode_acp_fallback_cli" => {
                    saw_degraded = true;
                }
                AgentEvent::TextDelta(c) if c.turn_id == t1 => out1.push_str(&c.delta),
                AgentEvent::TurnCompleted(d) if d.turn_id == t1 => break,
                AgentEvent::TurnFailed(f) => panic!("turn1 失败: {:?}", f.error),
                _ => {}
            }
        }
        assert!(saw_degraded);
        assert_eq!(out1, "cli:first:resumed=False");

        let t2 = match session
            .start_turn(mk_turn("second"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("{e}"),
        };
        let mut out2 = String::new();
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TextDelta(c) if c.turn_id == t2 => out2.push_str(&c.delta),
                AgentEvent::TurnCompleted(d) if d.turn_id == t2 => break,
                AgentEvent::TurnFailed(f) => panic!("turn2 失败: {:?}", f.error),
                _ => {}
            }
        }
        assert_eq!(out2, "cli:second:resumed=True");

        let _ = session.close(InvokeOpts::default()).await.unwrap();
        let h = session.health_check(InvokeOpts::default()).await.unwrap();
        assert!(!h.alive);
        assert!(!stage.join("overlay-opencode").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn opencode_auth_status_reads_auth_json_and_env_honestly() {
        let tmp = tempfile::tempdir().unwrap();
        let fake_oc = tmp.path().join("fake-opencode-auth");
        write_executable(
            &fake_oc,
            r#"#!/usr/bin/env python3
import sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode v2.6.7")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.exit(1)
sys.exit(0)
"#,
        );
        let cleared_provider_keys = || -> Vec<EnvPair> {
            [
                "ANTHROPIC_API_KEY",
                "OPENAI_API_KEY",
                "GOOGLE_GENERATIVE_AI_API_KEY",
                "GEMINI_API_KEY",
                "OPENROUTER_API_KEY",
                "DEEPSEEK_API_KEY",
                "XAI_API_KEY",
                "ZHIPU_API_KEY",
                "GROQ_API_KEY",
                "MISTRAL_API_KEY",
                "MOONSHOT_API_KEY",
                "DASHSCOPE_API_KEY",
                "SILICONFLOW_API_KEY",
            ]
            .into_iter()
            .map(|k| EnvPair {
                key: k.into(),
                value: String::new(),
            })
            .collect()
        };

        // 1. 缺失 auth.json 且显式清空所有 API Key -> Unknown
        let empty_home = tmp.path().join("empty-home");
        let empty_cfg = tmp.path().join("empty-cfg");
        let empty_data = tmp.path().join("empty-data");
        std::fs::create_dir_all(&empty_home).unwrap();
        std::fs::create_dir_all(&empty_cfg).unwrap();
        std::fs::create_dir_all(&empty_data).unwrap();
        let mut env_unknown = cleared_provider_keys();
        env_unknown.extend([
            EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
            EnvPair { key: "OPENCODE_CONFIG_DIR".into(), value: empty_cfg.display().to_string() },
            EnvPair { key: "XDG_DATA_HOME".into(), value: empty_data.display().to_string() },
            EnvPair { key: "XDG_CONFIG_HOME".into(), value: String::new() },
        ]);
        let info_unknown = OpenCodeRuntimeImpl
            .probe_with_config(Some(fake_oc.display().to_string()), env_unknown)
            .await
            .unwrap();
        assert_eq!(
            info_unknown.auth.state,
            AuthState::Unknown,
            "缺失 auth.json 且无 Key 时必须诚实报 Unknown，实际: {:?}",
            info_unknown.auth
        );
        assert_eq!(
            info_unknown.auth.login_hint.as_deref(),
            Some("opencode auth login")
        );

        // 2. 空 JSON `{}` 且无 Key -> Unauthenticated + login_hint
        std::fs::write(empty_cfg.join("auth.json"), "{}").unwrap();
        let mut env_empty_json = cleared_provider_keys();
        env_empty_json.extend([
            EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
            EnvPair { key: "OPENCODE_CONFIG_DIR".into(), value: empty_cfg.display().to_string() },
            EnvPair { key: "XDG_DATA_HOME".into(), value: empty_data.display().to_string() },
            EnvPair { key: "XDG_CONFIG_HOME".into(), value: String::new() },
        ]);
        let info_unauth = OpenCodeRuntimeImpl
            .probe_with_config(Some(fake_oc.display().to_string()), env_empty_json)
            .await
            .unwrap();
        assert_eq!(info_unauth.auth.state, AuthState::Unauthenticated);
        assert_eq!(
            info_unauth.auth.login_hint.as_deref(),
            Some("opencode auth login")
        );

        // 3. $XDG_DATA_HOME/opencode/auth.json 含有效凭据 -> Authenticated + provider 标签
        let data_oc = empty_data.join("opencode");
        std::fs::create_dir_all(&data_oc).unwrap();
        std::fs::write(
            data_oc.join("auth.json"),
            r#"{"anthropic":{"type":"api","key":"sk-ant-test"}}"#,
        )
        .unwrap();
        let mut env_data_auth = cleared_provider_keys();
        env_data_auth.extend([
            EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
            EnvPair { key: "OPENCODE_CONFIG_DIR".into(), value: empty_cfg.display().to_string() },
            EnvPair { key: "XDG_DATA_HOME".into(), value: empty_data.display().to_string() },
            EnvPair { key: "XDG_CONFIG_HOME".into(), value: String::new() },
        ]);
        let info_file_auth = OpenCodeRuntimeImpl
            .probe_with_config(Some(fake_oc.display().to_string()), env_data_auth)
            .await
            .unwrap();
        assert_eq!(info_file_auth.auth.state, AuthState::Authenticated);
        assert_eq!(info_file_auth.auth.auth_method.as_deref(), Some("auth_json"));
        assert!(info_file_auth
            .auth
            .account_label
            .as_deref()
            .is_some_and(|s| s.contains("anthropic")));

        // 4. 环境变量 OPENAI_API_KEY 非空 -> Authenticated
        let no_file_data = tmp.path().join("no-file-data");
        std::fs::create_dir_all(&no_file_data).unwrap();
        let mut env_api_key = cleared_provider_keys();
        env_api_key.push(EnvPair { key: "OPENAI_API_KEY".into(), value: "sk-openai-demo".into() });
        env_api_key.extend([
            EnvPair { key: "HOME".into(), value: empty_home.display().to_string() },
            EnvPair { key: "OPENCODE_CONFIG_DIR".into(), value: empty_cfg.display().to_string() },
            EnvPair { key: "XDG_DATA_HOME".into(), value: no_file_data.display().to_string() },
            EnvPair { key: "XDG_CONFIG_HOME".into(), value: String::new() },
        ]);
        let info_env_auth = OpenCodeRuntimeImpl
            .probe_with_config(Some(fake_oc.display().to_string()), env_api_key)
            .await
            .unwrap();
        assert_eq!(info_env_auth.auth.state, AuthState::Authenticated);
        assert_eq!(info_env_auth.auth.auth_method.as_deref(), Some("env_api_key"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn opencode_probe_commands_merges_local_and_acp_commands() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("proj");
        let cfg = tmp.path().join("oc-cfg");
        let cache = tmp.path().join("oc-cache");
        std::fs::create_dir_all(cwd.join(".opencode/commands")).unwrap();
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(cache.join("opencode")).unwrap();
        std::fs::write(
            cwd.join(".opencode/commands/local-deploy.md"),
            "---\ndescription: Local deploy command\n---\nDeploy $ARGUMENTS\n",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".opencode/commands/plan.md"),
            "---\ndescription: Local plan template\n---\nPlan {{topic}}\n",
        )
        .unwrap();
        std::fs::write(
            cache.join("opencode/models.json"),
            r#"{"acme/demo-model":{"limit":{"context":128000}}}"#,
        )
        .unwrap();

        let fake_oc = tmp.path().join("fake-opencode-cmds");
        write_executable(
            &fake_oc,
            r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode v2.6.7")
    sys.exit(0)
if args == ["acp", "--help"]:
    print("Usage: opencode acp")
    sys.exit(0)
if args and args[0] == "acp":
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        msg = json.loads(line)
        mid = msg.get("id")
        method = msg.get("method")
        if method == "initialize":
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": {"sessionCapabilities": {"delete": {}}}
                }
            }), flush=True)
        elif method == "session/new":
            print(json.dumps({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": "oc-cmd-s1",
                    "update": {
                        "sessionUpdate": "available_commands_update",
                        "availableCommands": [
                            {"name": "plan", "description": "Native ACP plan"},
                            {"name": "acp-review", "description": "ACP review"},
                            {"name": "mcp__gh__pr", "description": "GitHub PR prompt"}
                        ]
                    }
                }
            }), flush=True)
            print(json.dumps({
                "jsonrpc": "2.0",
                "id": mid,
                "result": {
                    "sessionId": "oc-cmd-s1",
                    "configOptions": [{
                        "id": "model",
                        "category": "model",
                        "type": "select",
                        "currentValue": "acme/demo-model",
                        "options": [{"value": "acme/demo-model", "name": "Demo Model"}]
                    }]
                }
            }), flush=True)
        elif method == "session/delete":
            print(json.dumps({"jsonrpc": "2.0", "id": mid, "result": {}}), flush=True)
"#,
        );

        let env = vec![
            EnvPair { key: "OPENCODE_CONFIG_DIR".into(), value: cfg.display().to_string() },
            EnvPair { key: "XDG_CACHE_HOME".into(), value: cache.display().to_string() },
        ];
        let cmds = OpenCodeRuntimeImpl
            .probe_commands(
                Some(cwd.display().to_string()),
                Some(fake_oc.display().to_string()),
                env.clone(),
            )
            .await
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"local-deploy"), "应包含本地命令: {names:?}");
        assert!(names.contains(&"acp-review"), "应包含 ACP 命令: {names:?}");
        assert!(names.contains(&"plan"), "应包含同名命令: {names:?}");
        let local_deploy = cmds.iter().find(|c| c.name == "local-deploy").unwrap();
        assert!(local_deploy.insert_only, "本地模板命令应标 insert_only");
        let plan = cmds.iter().find(|c| c.name == "plan").unwrap();
        assert!(
            !plan.insert_only,
            "次命令本地模板不得翻转 ACP 主命令的 insert_only: {plan:?}"
        );
        let mcp_cmd = cmds.iter().find(|c| c.name == "mcp__gh__pr").unwrap();
        assert_eq!(mcp_cmd.kind, "mcp_prompt");

        // 同时验证本地 models.json 为 ACP 未知 context_window 补齐上下文窗口
        let info = OpenCodeRuntimeImpl
            .probe_with_config(Some(fake_oc.display().to_string()), env)
            .await
            .unwrap();
        let demo = info.models.iter().find(|m| m.id == "acme/demo-model").unwrap();
        assert_eq!(demo.context_window, 128_000);
    }
}

//! Tencent CodeBuddy CLI Runtime v3 适配器（`zeroflow:runtime@3.2.0`）。
//! 支持长驻 `stream-json` 多轮热会话、真实原生 `--permission-mode` 透传（彻底清除硬编码 `bypassPermissions`
//! 与盲放 `control_request`）、PlainChat 放开 Plan 工具，以及基于 `parent_tool_use_id` 的嵌套 Subagent 归因。

pub mod permissions;
pub mod session_v3;
pub mod subagent;

#[cfg(test)]
mod tests_v3;

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};
use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus,
    AgentEvent, AttachmentItem, EnvPair, HookCapabilities, InteractionMode, RuntimeCapability,
    RuntimeInfo, SessionOpenSpec, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode,
    TextChunkEvent, ToolFinishedEvent, ToolStartedEvent, TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog, probe_acp_commands};
use zf_runtime_kit::command_scan::{
    classify_slash_command_kind, scan_markdown_commands, CommandScanRoot,
};
use zf_runtime_kit::materialize::{
    merge_settings_json_with_command_hooks, render_standard_mcp_servers_json,
};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{find_binary, read_cli_version_raw, run_isolated_probe_command};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

use crate::permissions::{
    default_codebuddy_permission_modes, parse_codebuddy_permission_modes_from_help,
    CODEBUDDY_MODE_DEFAULT, CODEBUDDY_MODE_PLAN,
};
use crate::session_v3::CodeBuddyWarmSession;

const CODEBUDDY_BIN_CANDIDATES: &[&str] = &["codebuddy"];

/// 生成诚实的 CodeBuddy v3 运行时能力声明（通过受管 `CODEBUDDY_CONFIG_DIR` Overlay 注入原生 Hook）。
pub fn codebuddy_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::NativeStream,
        supports_resume: true,
        supports_fork: false,
        supports_followup: true,
        steering: SteeringMode::BetweenSteps,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: false,
        supports_compact_instructions: false,
        supports_context_usage: false,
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
            pre_compact: false,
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

fn resolve_user_codebuddy_dir(req_env: &[EnvPair]) -> Option<PathBuf> {
    if let Some(v) = req_env
        .iter()
        .rev()
        .find(|kv| {
            kv.key.eq_ignore_ascii_case("CODEBUDDY_CONFIG_DIR") && !kv.value.trim().is_empty()
        })
        .map(|kv| PathBuf::from(kv.value.trim()))
    {
        return Some(v);
    }
    if let Some(v) = std::env::var_os("CODEBUDDY_CONFIG_DIR").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(v));
    }
    req_env
        .iter()
        .rev()
        .find(|kv| {
            (kv.key.eq_ignore_ascii_case("USERPROFILE") || kv.key.eq_ignore_ascii_case("HOME"))
                && !kv.value.trim().is_empty()
        })
        .map(|kv| PathBuf::from(kv.value.trim()).join(".codebuddy"))
        .or_else(|| {
            std::env::var_os("USERPROFILE")
                .filter(|v| !v.is_empty())
                .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
                .map(|h| PathBuf::from(h).join(".codebuddy"))
        })
}

/// 只读探测本地 CodeBuddy 凭据文件是否包含非空密钥/令牌字段（绝不记录或返回明文值）。
fn has_local_codebuddy_credentials(config_dir: &Path) -> bool {
    const CRED_FILES: &[&str] = &["auth.json", "credentials.json", ".credentials.json"];
    const CRED_KEYS: &[&str] = &[
        "apiKey",
        "api_key",
        "accessToken",
        "access_token",
        "token",
        "authToken",
        "auth_token",
        "refreshToken",
        "refresh_token",
    ];
    for file_name in CRED_FILES {
        let path = config_dir.join(file_name);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let Some(obj) = val.as_object() else {
            continue;
        };
        if CRED_KEYS
            .iter()
            .any(|k| obj.get(*k).and_then(Value::as_str).is_some_and(|s| !s.trim().is_empty()))
        {
            return true;
        }
    }
    false
}

/// 诚实解析 CodeBuddy 认证状态：离线无法证实登录态且无 API Key / 本地凭据时返回 `AuthState::Unknown`。
fn resolve_codebuddy_auth_status(
    online: bool,
    env: &[EnvPair],
    config_dir: Option<&Path>,
) -> AuthStatus {
    if !online {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some("codebuddy login".into()),
        };
    }

    let has_api_key = match env
        .iter()
        .rev()
        .find(|kv| kv.key.eq_ignore_ascii_case("CODEBUDDY_API_KEY"))
    {
        Some(kv) => !kv.value.trim().is_empty(),
        None => std::env::var("CODEBUDDY_API_KEY")
            .ok()
            .is_some_and(|v| !v.trim().is_empty()),
    };
    if has_api_key {
        return AuthStatus {
            state: AuthState::Authenticated,
            account_label: None,
            auth_method: Some("api_key".into()),
            login_hint: None,
        };
    }

    if config_dir.is_some_and(has_local_codebuddy_credentials) {
        return AuthStatus {
            state: AuthState::Authenticated,
            account_label: None,
            auth_method: Some("local_credentials".into()),
            login_hint: None,
        };
    }

    AuthStatus {
        state: AuthState::Unknown,
        account_label: None,
        auth_method: None,
        login_hint: Some("codebuddy login".into()),
    }
}

/// 规整并合并 ACP 与本地 Markdown 命令，按小写名称去重并统一执行 `mcp_prompt` 归类。
fn merge_codebuddy_slash_commands(
    primary: Vec<SlashCommandDescriptor>,
    local: Vec<SlashCommandDescriptor>,
) -> Vec<SlashCommandDescriptor> {
    let mut out: Vec<SlashCommandDescriptor> = Vec::new();
    let mut index_by_key = std::collections::HashMap::<String, usize>::new();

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
            if existing.argument_hint.is_none() && cmd.argument_hint.is_some() {
                existing.argument_hint = cmd.argument_hint;
                // 仅在真正回填参数提示时继承 insert_only，避免重复项把可执行主命令误翻为仅插入模板。
                existing.insert_only |= cmd.insert_only;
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

pub(crate) struct FallbackStageGuard(pub(crate) Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

/// CodeBuddy 受管 Overlay 与临时暂存目录守卫（必须严格在子进程彻底退出后释放）。
pub(crate) struct CodeBuddyResourcesGuard {
    _overlay: OverlayGuard,
    _fallback_stage: FallbackStageGuard,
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

/// 构造 CodeBuddy stream-json 用户消息行。
pub(crate) fn build_codebuddy_user_line(prompt: &str, attachments: &[AttachmentItem]) -> Vec<u8> {
    let mut text = prompt.to_string();
    if !attachments.is_empty() {
        text.push_str("\n\n[Attached Files]");
        for att in attachments {
            text.push_str(&format!("\n- {} ({})", att.name, att.path));
        }
    }
    let payload = json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": text,
        }
    });
    let mut bytes = serde_json::to_vec(&payload).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

pub struct PreparedCodeBuddyLaunch {
    pub(crate) resources: CodeBuddyResourcesGuard,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub effective_permission_mode: String,
}

/// 纯可测的 CodeBuddy v3 启动装配函数：
/// - 彻底清除硬编码 `--permission-mode bypassPermissions`，按选中原生模式传参（缺省收敛为安全 `default`）；
/// - PlainChat 下不再硬禁 `EnterPlanMode`/`ExitPlanMode`/`AskUserQuestion`，仅透传 `tool_policy.disallowed_tools` 显式列表。
pub fn prepare_codebuddy_launch(
    spec: &SessionOpenSpec,
) -> std::result::Result<PreparedCodeBuddyLaunch, String> {
    let raw_stage = spec.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 CodeBuddy stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-codebuddy-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 CodeBuddy 临时目录 `{}` 失败: {e}", dir.display()))?;
        let guard = FallbackStageGuard(Some(dir.clone()));
        (dir, guard)
    };

    let effective_permission_mode = spec
        .permission_mode
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            if spec.interaction_mode == InteractionMode::Plan {
                CODEBUDDY_MODE_PLAN.to_string()
            } else {
                CODEBUDDY_MODE_DEFAULT.to_string()
            }
        });

    let mut args = vec![
        "-p".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--permission-mode".to_string(),
        effective_permission_mode.clone(),
    ];

    // 仅透传 tool_policy 显式禁用的工具（variadic 逐项传递），PlainChat 不再硬禁 EnterPlanMode / ExitPlanMode
    let mut disallowed: Vec<String> = Vec::new();
    for t in &spec.tool_policy.disallowed_tools {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !disallowed.iter().any(|existing| existing == trimmed) {
            disallowed.push(trimmed.to_string());
        }
    }
    if !disallowed.is_empty() {
        args.push("--disallowedTools".to_string());
        args.extend(disallowed);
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
        args.push("--effort".to_string());
        args.push(eff.to_string());
    }
    if !spec.system_prompt.trim().is_empty() {
        args.push("--append-system-prompt".to_string());
        args.push(spec.system_prompt.clone());
    }
    if let Some(rsid) = spec
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--resume".to_string());
        args.push(rsid.to_string());
    }

    // 写入托管 MCP 配置（不传 --strict-mcp-config，保留用户级与项目级已有 MCP 配置）
    if !spec.mcp_servers.is_empty() {
        let mcp_json = render_standard_mcp_servers_json(&spec.mcp_servers);
        let mcp_path = stage_dir.join("codebuddy-mcp.json");
        let serialized = serde_json::to_string_pretty(&mcp_json)
            .map_err(|e| format!("序列化 CodeBuddy MCP 配置失败: {e}"))?;
        write_stage_file_0600(&mcp_path, serialized.as_bytes())?;
        args.push("--mcp-config".to_string());
        args.push(mcp_path.display().to_string());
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

    // 过滤 extra_args 中的越权提权参数，确保权限模式只由受控字段决定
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
        if matches!(
            trimmed,
            "-y" | "--dangerously-skip-permissions" | "--permission-mode"
        ) {
            if trimmed == "--permission-mode" {
                skip_next = true;
            }
            continue;
        }
        if trimmed.starts_with("--permission-mode=")
            || trimmed.starts_with("--dangerously-skip-permissions=")
        {
            continue;
        }
        args.push(trimmed.to_string());
    }

    // 准备受管 CODEBUDDY_CONFIG_DIR Overlay：只读继承用户认证/插件，合并写入受管 hooks 到 settings.json
    let source_dir = resolve_user_codebuddy_dir(&spec.env);
    let overlay_dir = stage_dir.join("overlay-codebuddy");
    let overlay = OverlayGuard::prepare(&OverlayOptions {
        source_dir: source_dir.clone(),
        overlay_dir,
        exclude_entries: vec!["settings.json".into()],
        windows_copy_allowlist: vec![".mcp.json".into()],
    })
    .map_err(|e| format!("准备 CodeBuddy 受管 Overlay 目录失败: {e}"))?;

    let user_settings_raw = source_dir
        .as_ref()
        .and_then(|src| std::fs::read_to_string(src.join("settings.json")).ok());
    let merged_settings =
        merge_settings_json_with_command_hooks(user_settings_raw.as_deref(), &spec.hooks);
    let merged_bytes = serde_json::to_vec_pretty(&merged_settings)
        .map_err(|e| format!("序列化 CodeBuddy Overlay settings.json 失败: {e}"))?;
    overlay
        .write_atomic_0600("settings.json", &merged_bytes)
        .map_err(|e| format!("写入 CodeBuddy Overlay settings.json 失败: {e}"))?;

    let mut env = dedup_env_pairs(&spec.env);
    upsert_env_case_insensitive(
        &mut env,
        "CODEBUDDY_CONFIG_DIR".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "codebuddy".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "nested".into());
    upsert_env_case_insensitive(
        &mut env,
        "CODEBUDDY_CODE_DISABLE_BACKGROUND_TASKS".into(),
        "1".into(),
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

    Ok(PreparedCodeBuddyLaunch {
        resources: CodeBuddyResourcesGuard {
            _overlay: overlay,
            _fallback_stage: fallback_guard,
        },
        args,
        env,
        effective_permission_mode,
    })
}

pub struct CodeBuddyRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for CodeBuddyRuntimeImpl {
    async fn probe(&self) -> Result<RuntimeInfo> {
        self.probe_with_config(None, Vec::new()).await
    }

    async fn probe_with_config(
        &self,
        binary_path: Option<String>,
        env: Vec<EnvPair>,
    ) -> Result<RuntimeInfo> {
        let env_pairs = dedup_env_pairs(&env);
        let bin = find_binary(binary_path.as_deref(), CODEBUDDY_BIN_CANDIDATES, &env_pairs);
        let probe_started = std::time::Instant::now();
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(2)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let ((permission_modes, default_permission_mode), (models, supports_effort, slash_commands)) =
            if online {
                let b = bin.as_deref().unwrap();
                let acp_timeout = Duration::from_secs(6)
                    .saturating_sub(probe_started.elapsed())
                    .max(Duration::from_secs(1))
                    .min(Duration::from_secs(4));
                // 并行执行 `--help` 权限模式探测与 `--acp` 模型/命令探测并控时，防止超出 WIT probe `@timeout(10s)`
                let (help_res, acp_res) = tokio::join!(
                    run_isolated_probe_command(
                        b,
                        &["--help"],
                        &env_pairs,
                        acp_timeout.min(Duration::from_secs(3)),
                    ),
                    probe_acp_catalog(b, &["--acp"], &env_pairs, acp_timeout),
                );
                let modes = match help_res {
                    Some((st, stdout, _)) if st.success() || !stdout.trim().is_empty() => {
                        parse_codebuddy_permission_modes_from_help(&stdout)
                    }
                    _ => default_codebuddy_permission_modes(),
                };
                let catalog_info = match acp_res {
                    Some(cat) => {
                        // 仅当真实模型目录声明了思考等级时才宣称支持，严禁 `|| true` 虚标。
                        let has_effort = cat
                            .models
                            .iter()
                            .any(|m| !m.supported_reasoning_efforts.is_empty());
                        let cmds = merge_codebuddy_slash_commands(cat.slash_commands, Vec::new());
                        (cat.models, has_effort, cmds)
                    }
                    None => (Vec::new(), false, Vec::new()),
                };
                (modes, catalog_info)
            } else {
                (
                    default_codebuddy_permission_modes(),
                    (Vec::new(), false, Vec::new()),
                )
            };

        let config_dir = resolve_user_codebuddy_dir(&env);
        let auth = resolve_codebuddy_auth_status(online, &env, config_dir.as_deref());

        Ok(RuntimeInfo {
            id: "codebuddy".into(),
            display_name: "CodeBuddy CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            auth,
            status_message: Some(if online {
                format!("在线就绪（stream-json）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 codebuddy CLI".into()
            }),
            capabilities: codebuddy_capabilities(supports_effort),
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
        let Some(bin) = find_binary(binary_path.as_deref(), CODEBUDDY_BIN_CANDIDATES, &env_pairs)
        else {
            return Ok(Vec::new());
        };
        let cwd_buf = cwd
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);
        let acp_cmds = probe_acp_commands(
            &bin,
            &["--acp"],
            cwd_buf.as_deref(),
            &env_pairs,
            Duration::from_secs(6),
        )
        .await;

        let mut roots = Vec::new();
        if let Some(ref dir) = cwd_buf {
            roots.push(CommandScanRoot::project(
                dir.join(".codebuddy").join("commands"),
                "project",
            ));
        }
        if let Some(user_dir) = resolve_user_codebuddy_dir(&env) {
            roots.push(CommandScanRoot::user(user_dir.join("commands"), "user"));
        }
        let local_cmds = scan_markdown_commands(&roots);
        Ok(merge_codebuddy_slash_commands(acp_cmds, local_cmds))
    }

    async fn open_session(&self, spec: SessionOpenSpec) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&spec.env);
        let Some(binary) =
            find_binary(spec.binary_path.as_deref(), CODEBUDDY_BIN_CANDIDATES, &env_pairs)
        else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `codebuddy` CLI".into()));
        };
        match CodeBuddyWarmSession::open(spec, binary).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(err)),
        }
    }
}

pub struct CodeBuddyRuntimePlugin {
    server: AdapterServer<CodeBuddyRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for CodeBuddyRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "codebuddy")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, CodeBuddyRuntimeImpl),
        })
    }

    async fn invoke(&self, call: Call) -> Result<Reply> {
        self.server.dispatch(call).await
    }

    async fn open_stream(&self, call: Call, end: StreamEnd) -> Result<()> {
        self.server.dispatch_stream(call, end).await
    }
}

/// 解析 CodeBuddy `user` 与 `assistant` stream-json 事件，透传 `turn_id` 与可选 `subagent_id`。
pub(crate) fn parse_codebuddy_message_events(
    ev_type: &str,
    v: &Value,
    turn_id: &str,
    subagent_id: Option<&str>,
    streamed_text_in_turn: &mut bool,
    streamed_thinking_in_turn: &mut bool,
) -> Vec<AgentEvent> {
    let mut events = Vec::new();
    let sid_owned = subagent_id.map(ToString::to_string);
    let Some(arr) = v.pointer("/message/content").and_then(Value::as_array) else {
        if ev_type == "assistant" {
            *streamed_text_in_turn = false;
            *streamed_thinking_in_turn = false;
        }
        return events;
    };

    if ev_type == "user" {
        for block in arr {
            if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                let cid = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let is_err = block
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let output_txt = extract_tool_result_text(block.get("content"));
                events.push(AgentEvent::ToolFinished(ToolFinishedEvent {
                    turn_id: turn_id.to_string(),
                    subagent_id: sid_owned.clone(),
                    call_id: cid,
                    is_error: is_err,
                    output: output_txt,
                }));
            }
        }
        return events;
    }

    if ev_type == "assistant" {
        for block in arr {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if !*streamed_text_in_turn {
                        if let Some(txt) = block.get("text").and_then(Value::as_str) {
                            events.push(AgentEvent::TextDelta(TextChunkEvent {
                                turn_id: turn_id.to_string(),
                                subagent_id: sid_owned.clone(),
                                delta: txt.to_string(),
                            }));
                        }
                    }
                }
                Some("thinking") => {
                    if !*streamed_thinking_in_turn {
                        if let Some(th) = block.get("thinking").and_then(Value::as_str) {
                            events.push(AgentEvent::ThinkingDelta(TextChunkEvent {
                                turn_id: turn_id.to_string(),
                                subagent_id: sid_owned.clone(),
                                delta: th.to_string(),
                            }));
                        }
                    }
                }
                Some("tool_use") => {
                    let cid = block
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("tool")
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown");
                    let input = block
                        .get("input")
                        .map(|i| i.to_string())
                        .unwrap_or_else(|| "{}".into());
                    events.push(AgentEvent::ToolStarted(ToolStartedEvent {
                        turn_id: turn_id.to_string(),
                        subagent_id: sid_owned.clone(),
                        call_id: cid,
                        spec_json: format!("{name}:{input}"),
                    }));
                }
                _ => {}
            }
        }
        *streamed_text_in_turn = false;
        *streamed_thinking_in_turn = false;
    }

    events
}

fn extract_tool_result_text(content: Option<&Value>) -> String {
    match content {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                if let Some(s) = item.as_str() {
                    return Some(s.to_string());
                }
                match item.get("type").and_then(Value::as_str) {
                    Some("text") => item
                        .get("text")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    Some("image") => Some("[image]".to_string()),
                    _ => (!item.is_null()).then(|| item.to_string()),
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(obj)) => obj
            .get("text")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| Value::Object(obj.clone()).to_string()),
        Some(other) => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{
        OptionPatch, OptionUpdateOutcome, PermissionReply, PermissionReplyDecision, ToolPolicySpec,
        TurnRequest,
    };
    use zf_runtime_kit::contract_test::{run_adapter_contract_suite, ContractFixture};
    use zpf_sdk::InvokeOpts;

    fn sample_open_spec(stage_dir: &Path) -> SessionOpenSpec {
        SessionOpenSpec {
            cwd: stage_dir.display().to_string(),
            stage_dir: stage_dir.display().to_string(),
            model: "claude-sonnet-4.6".into(),
            reasoning_effort: Some("high".into()),
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: None,
            extra_args: vec![],
            system_prompt: "Be helpful".into(),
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
        }
    }

    fn plain_turn(prompt: &str) -> TurnRequest {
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
    fn codebuddy_launch_defaults_to_safe_default_and_leaves_plan_tools_open_in_plain_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let mut spec = sample_open_spec(tmp.path());
        spec.extra_args = vec![
            "-y".into(),
            "--dangerously-skip-permissions".into(),
            "--permission-mode".into(),
            "bypassPermissions".into(),
        ];
        // PlainChat：disallowed_tools 为空，绝不可硬禁 EnterPlanMode / ExitPlanMode，也绝不可默认 bypassPermissions
        let launch = prepare_codebuddy_launch(&spec).unwrap();
        let pmode_pos = launch
            .args
            .iter()
            .position(|a| a == "--permission-mode")
            .unwrap();
        assert_eq!(launch.args[pmode_pos + 1], "default");
        assert!(!launch.args.contains(&"bypassPermissions".to_string()));
        assert!(!launch.args.contains(&"--disallowedTools".to_string()));
        assert!(!launch.args.contains(&"EnterPlanMode".to_string()));
        assert!(!launch.args.contains(&"ExitPlanMode".to_string()));
        assert!(!launch.args.contains(&"--strict-mcp-config".to_string()));
        assert!(launch
            .env
            .iter()
            .any(|(k, v)| k == "CODEBUDDY_CODE_DISABLE_BACKGROUND_TASKS" && v == "1"));

        // 显式指定原生模式与 disallowed_tools 时精确透传
        spec.permission_mode = Some("acceptEdits".into());
        spec.tool_policy.disallowed_tools = vec!["EnterPlanMode".into(), "WebFetch".into()];
        let launch_wf = prepare_codebuddy_launch(&spec).unwrap();
        let pos2 = launch_wf
            .args
            .iter()
            .position(|a| a == "--permission-mode")
            .unwrap();
        assert_eq!(launch_wf.args[pos2 + 1], "acceptEdits");
        assert!(launch_wf.args.contains(&"--disallowedTools".to_string()));
        assert!(launch_wf.args.contains(&"EnterPlanMode".to_string()));
        assert!(launch_wf.args.contains(&"WebFetch".to_string()));
        assert!(!launch_wf.args.contains(&"ExitPlanMode".to_string()));
    }

    #[test]
    fn codebuddy_parses_native_permission_modes_from_help_output() {
        let sample = "  --permission-mode <mode>  Default permission mode. Choices: acceptEdits, bypassPermissions, default, plan. Does not write settings.";
        let (modes, def) = parse_codebuddy_permission_modes_from_help(sample);
        let ids: Vec<&str> = modes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["default", "acceptEdits", "plan", "bypassPermissions"]);
        assert_eq!(def.as_deref(), Some("default"));
        assert!(modes.iter().find(|m| m.id == "plan").unwrap().is_plan);
    }

    #[test]
    fn extract_tool_result_text_and_user_event_isolation() {
        let blocks = json!([
            { "type": "text", "text": "a\nb" },
            { "type": "text", "text": "c" }
        ]);
        assert_eq!(extract_tool_result_text(Some(&blocks)), "a\nb\nc");

        let mut streamed_text = false;
        let mut streamed_thinking = false;
        let v = json!({
            "type": "user",
            "isMeta": true,
            "message": {
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "skill-1",
                        "is_error": false,
                        "content": "Launching skill: demo"
                    },
                    { "type": "text", "text": "Base directory for this skill: /tmp/SKILL.md" }
                ]
            }
        });
        let evs = parse_codebuddy_message_events(
            "user",
            &v,
            "t1",
            Some("sub-1"),
            &mut streamed_text,
            &mut streamed_thinking,
        );
        assert_eq!(evs.len(), 1);
        assert!(matches!(
            &evs[0],
            AgentEvent::ToolFinished(tf)
                if tf.call_id == "skill-1"
                    && tf.turn_id == "t1"
                    && tf.subagent_id.as_deref() == Some("sub-1")
                    && !tf.is_error
                    && tf.output == "Launching skill: demo"
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn codebuddy_passes_v3_contract_suite_and_never_blindly_allows_control_request() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let cfg_dir = tmp.path().join("cb-user-cfg");
        std::fs::create_dir_all(&cfg_dir).unwrap();
        let args_log = tmp.path().join("cb-args.log");
        let ctrl_log = tmp.path().join("cb-ctrl.log");
        let fake_cb = tmp.path().join("fake-codebuddy");

        let script = format!(
            r#"#!/usr/bin/env python3
import json, os, sys
args = sys.argv[1:]
with open({args_log:?}, "a") as f:
    f.write(" ".join(args) + "\n")
if args == ["--version"]:
    print("codebuddy 2.1.0")
    sys.exit(0)
if args == ["--help"]:
    print("  --permission-mode <mode>  Choices: acceptEdits, bypassPermissions, default, plan. Does not write settings.")
    sys.exit(0)
if args == ["--acp"]:
    sys.exit(1)

SESSION_ID = f"cb-warm-{{os.getpid()}}"

def emit(obj):
    print(json.dumps(obj), flush=True)

def log_ctrl(obj):
    with open({ctrl_log:?}, "a", encoding="utf-8") as f:
        f.write(json.dumps(obj, ensure_ascii=False) + "\n")

def handle_ctrl(msg):
    rid = msg.get("request_id", "")
    req = msg.get("request", {{}})
    sub = req.get("subtype", "")
    log_ctrl(msg)
    if sub in ("set_permission_mode", "set_model", "apply_flag_settings", "interrupt"):
        emit({{"type": "control_response", "response": {{"subtype": "success", "request_id": rid, "response": {{}}}}}})
    else:
        emit({{"type": "control_response", "response": {{"subtype": "error", "request_id": rid, "error": "unsupported"}}}})

for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    if msg.get("type") == "control_request":
        handle_ctrl(msg)
        continue
    if msg.get("type") != "user":
        continue
    prompt = msg.get("message", {{}}).get("content", "")
    emit({{"type": "system", "subtype": "init", "session_id": SESSION_ID}})

    if prompt == "perm":
        emit({{
            "type": "control_request",
            "request_id": "cb-req-1",
            "request": {{
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "input": {{"command": "cargo check"}},
                "permission_suggestions": [
                    {{"type": "addRules", "rules": [{{"toolName": "Bash"}}], "behavior": "allow", "destination": "projectSettings"}}
                ]
            }}
        }})
        for rep_raw in sys.stdin:
            rep = json.loads(rep_raw.strip())
            if rep.get("type") == "control_response":
                log_ctrl(rep)
                break
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "perm-done"}})
    elif prompt == "hard_deny_test":
        emit({{
            "type": "control_request",
            "request_id": "cb-req-hard",
            "request": {{
                "subtype": "can_use_tool",
                "tool_name": "Bash",
                "input": {{"command": "echo forbidden"}}
            }}
        }})
        for rep_raw in sys.stdin:
            rep = json.loads(rep_raw.strip())
            if rep.get("type") == "control_response":
                log_ctrl(rep)
                break
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "denied-ok"}})
    elif prompt == "subagent":
        emit({{
            "type": "assistant",
            "parent_tool_use_id": "cb_toolu_1",
            "message": {{"content": [{{"type": "tool_use", "id": "cb_read_1", "name": "Read", "input": {{"path": "README.md"}}}}]}}
        }})
        emit({{"type": "system", "subtype": "task_started", "task_id": "cb-sub-1", "tool_use_id": "cb_toolu_1", "description": "CB Parent"}})
        emit({{"type": "system", "subtype": "task_started", "task_id": "cb-sub-2", "tool_use_id": "cb_toolu_2", "parent_tool_use_id": "cb_toolu_1", "description": "CB Child"}})
        emit({{"type": "system", "subtype": "task_notification", "task_id": "cb-sub-2", "status": "completed"}})
        emit({{"type": "system", "subtype": "task_notification", "task_id": "cb-sub-1", "status": "completed"}})
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": "sub-done"}})
    elif prompt == "interrupt":
        for ctrl_raw in sys.stdin:
            cmsg = json.loads(ctrl_raw.strip())
            if cmsg.get("type") == "control_request":
                handle_ctrl(cmsg)
                if cmsg.get("request", {{}}).get("subtype") == "interrupt":
                    emit({{"type": "result", "subtype": "interrupted", "is_error": False, "interrupted": True}})
                    break
    else:
        emit({{"type": "stream_event", "event": {{"type": "content_block_delta", "delta": {{"type": "text_delta", "text": f"cb:{{prompt}}"}}}}}})
        emit({{"type": "result", "subtype": "success", "is_error": False, "result": f"cb:{{prompt}}"}})
"#,
            args_log = args_log.display().to_string(),
            ctrl_log = ctrl_log.display().to_string(),
        );
        std::fs::write(&fake_cb, script).unwrap();
        std::fs::set_permissions(&fake_cb, std::fs::Permissions::from_mode(0o755)).unwrap();

        struct CbFakeAdapter {
            bin: PathBuf,
            env: Vec<EnvPair>,
        }
        #[zpf_sdk::async_trait]
        impl Adapter for CbFakeAdapter {
            async fn probe(&self) -> Result<RuntimeInfo> {
                CodeBuddyRuntimeImpl
                    .probe_with_config(Some(self.bin.display().to_string()), self.env.clone())
                    .await
            }
            async fn probe_with_config(
                &self,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<RuntimeInfo> {
                CodeBuddyRuntimeImpl.probe_with_config(binary_path, env).await
            }
            async fn probe_commands(
                &self,
                cwd: Option<String>,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<Vec<SlashCommandDescriptor>> {
                CodeBuddyRuntimeImpl.probe_commands(cwd, binary_path, env).await
            }
            async fn open_session(
                &self,
                mut spec: SessionOpenSpec,
            ) -> Result<WitResult<AgentSession, String>> {
                spec.binary_path = Some(self.bin.display().to_string());
                CodeBuddyRuntimeImpl.open_session(spec).await
            }
        }

        let isolated_env = vec![EnvPair {
            key: "CODEBUDDY_CONFIG_DIR".into(),
            value: cfg_dir.display().to_string(),
        }];
        let adapter = CbFakeAdapter {
            bin: fake_cb.clone(),
            env: isolated_env.clone(),
        };

        let mut open_spec = sample_open_spec(&tmp.path().join("stage"));
        open_spec.cwd = tmp.path().display().to_string();
        open_spec.env = isolated_env.clone();

        let mut fixture = ContractFixture::new(
            open_spec,
            plain_turn("turn-1"),
            plain_turn("turn-2"),
            OptionPatch {
                model: Some("claude-sonnet-4.6".into()),
                reasoning_effort: None,
                clear_reasoning_effort: false,
                permission_mode: Some("acceptEdits".into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids = vec![
            "default".into(),
            "acceptEdits".into(),
            "plan".into(),
            "bypassPermissions".into(),
        ];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::AppliedLive);
        fixture.permission_turn = Some(plain_turn("perm"));
        fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
        fixture.subagent_turn = Some(plain_turn("subagent"));
        fixture.require_nested_subagent = true;
        fixture.require_provisional_merge = true;
        fixture.interrupt_turn = Some(plain_turn("interrupt"));

        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("CodeBuddy 适配器必须通过全部 5 项 v3 标准契约校验");

        // 验证从未默认传 bypassPermissions 且 AllowSession 强改 destination 为 "session"
        let logged_args = std::fs::read_to_string(&args_log).unwrap();
        assert!(!logged_args.contains("--permission-mode bypassPermissions"));

        let ctrl_lines = std::fs::read_to_string(&ctrl_log).unwrap();
        let perm_resp: Value = ctrl_lines
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v.get("type").and_then(Value::as_str) == Some("control_response"))
            .expect("应收到发往 CodeBuddy 的 control_response");
        assert_eq!(
            perm_resp["response"]["response"]["updatedPermissions"][0]["destination"],
            "session"
        );

        // 专项验证：拒绝带 feedback 与硬性 tool_policy 前置拒绝（绝不盲放 allow）
        let mut deny_spec = sample_open_spec(&tmp.path().join("stage-deny"));
        deny_spec.cwd = tmp.path().display().to_string();
        deny_spec.env = isolated_env;
        deny_spec.tool_policy.allow_shell = false;
        let deny_session = match adapter.open_session(deny_spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("open_session(deny) 失败: {e}"),
        };
        let mut drx = deny_session.events(InvokeOpts::default()).await.unwrap();
        let tid = match deny_session
            .start_turn(plain_turn("hard_deny_test"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn(hard_deny_test) 失败: {e}"),
        };
        let mut saw_perm_event = false;
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), drx.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                AgentEvent::PermissionRequested(_) => saw_perm_event = true,
                AgentEvent::TurnCompleted(done) if done.turn_id == tid => break,
                _ => {}
            }
        }
        assert!(
            !saw_perm_event,
            "allow_shell=false 命中硬性 tool_policy 拒绝时不得发射 PermissionRequested"
        );
        let _ = deny_session.close(InvokeOpts::default()).await.unwrap();

        let ctrl_after = std::fs::read_to_string(&ctrl_log).unwrap();
        let hard_resp: Value = ctrl_after
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| {
                v.pointer("/response/request_id").and_then(Value::as_str) == Some("cb-req-hard")
            })
            .expect("硬策略拒绝应立即向 CLI 回传 deny control_response");
        assert_eq!(hard_resp["response"]["response"]["behavior"], "deny");

        // 专项验证：Deny(feedback) 路径回传纠偏意见
        let mut fb_spec = sample_open_spec(&tmp.path().join("stage-fb"));
        fb_spec.cwd = tmp.path().display().to_string();
        fb_spec.env = vec![EnvPair {
            key: "CODEBUDDY_CONFIG_DIR".into(),
            value: cfg_dir.display().to_string(),
        }];
        let fb_session = match adapter.open_session(fb_spec).await.unwrap() {
            WitResult::Ok(s) => s,
            WitResult::Err(e) => panic!("open_session(fb) 失败: {e}"),
        };
        let mut frx = fb_session.events(InvokeOpts::default()).await.unwrap();
        let ftid = match fb_session
            .start_turn(plain_turn("perm"), InvokeOpts::default())
            .await
            .unwrap()
        {
            WitResult::Ok(id) => id,
            WitResult::Err(e) => panic!("start_turn(perm) 失败: {e}"),
        };
        loop {
            let ev = tokio::time::timeout(Duration::from_secs(5), frx.recv())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            match ev {
                AgentEvent::PermissionRequested(req) => {
                    let _ = fb_session
                        .respond_permission(
                            req.request_id,
                            PermissionReply {
                                decision: PermissionReplyDecision::Deny,
                                feedback: Some("请先只读检查代码".into()),
                                updated_input_json: None,
                            },
                            InvokeOpts::default(),
                        )
                        .await
                        .unwrap();
                }
                AgentEvent::TurnCompleted(done) if done.turn_id == ftid => break,
                _ => {}
            }
        }
        let _ = fb_session.close(InvokeOpts::default()).await.unwrap();
        let ctrl_final = std::fs::read_to_string(&ctrl_log).unwrap();
        assert!(ctrl_final.contains("用户拒绝执行 `Bash`：请先只读检查代码"));
    }

    #[test]
    fn codebuddy_task_progress_stays_running_and_terminal_subtypes_derive_default_status() {
        use crate::subagent::CodeBuddySubagentTracker;
        use zf_contracts::zeroflow_runtime::types::SubagentStatus;

        let mut tracker = CodeBuddySubagentTracker::new();
        let _ = tracker.handle_task_started(
            &json!({
                "type": "system",
                "subtype": "task_started",
                "task_id": "task-prog",
                "description": "Runner"
            }),
            "t1",
        );

        let prog_evs = tracker.handle_task_progress(
            &json!({
                "type": "system",
                "subtype": "task_progress",
                "task_id": "task-prog",
                "last_tool_name": "Read"
            }),
            "t1",
        );
        assert!(
            prog_evs.iter().any(|ev| matches!(
                ev,
                AgentEvent::SubagentUpdated(u)
                    if u.subagent_id == "task-prog"
                        && u.status == SubagentStatus::Running
                        && u.current_action.as_deref() == Some("Read")
            )),
            "task_progress 缺少 status 时必须保持 Running"
        );
        assert!(
            !prog_evs.iter().any(|ev| matches!(ev, AgentEvent::SubagentFinished(_))),
            "task_progress 严禁提前收口为终态"
        );

        let failed_evs = tracker.handle_task_notification(
            &json!({ "type": "system", "subtype": "task_failed", "task_id": "task-fail" }),
            "t1",
        );
        assert!(failed_evs.iter().any(|ev| matches!(
            ev,
            AgentEvent::SubagentFinished(f)
                if f.subagent_id == "task-fail" && f.status == SubagentStatus::Failed
        )));

        let stopped_evs = tracker.handle_task_notification(
            &json!({ "type": "system", "subtype": "task_stopped", "task_id": "task-stop" }),
            "t1",
        );
        assert!(stopped_evs.iter().any(|ev| matches!(
            ev,
            AgentEvent::SubagentFinished(f)
                if f.subagent_id == "task-stop" && f.status == SubagentStatus::Stopped
        )));

        let notif_evs = tracker.handle_task_notification(
            &json!({ "type": "system", "subtype": "task_notification", "task_id": "task-done" }),
            "t1",
        );
        assert!(notif_evs.iter().any(|ev| matches!(
            ev,
            AgentEvent::SubagentFinished(f)
                if f.subagent_id == "task-done" && f.status == SubagentStatus::Completed
        )));

        let completed_evs = tracker.handle_task_notification(
            &json!({ "type": "system", "subtype": "task_completed", "task_id": "task-comp" }),
            "t1",
        );
        assert!(completed_evs.iter().any(|ev| matches!(
            ev,
            AgentEvent::SubagentFinished(f)
                if f.subagent_id == "task-comp" && f.status == SubagentStatus::Completed
        )));
    }

    #[test]
    fn codebuddy_permission_control_response_fails_closed_and_formats_deny_feedback() {
        use crate::permissions::build_codebuddy_permission_control_response;

        let orig = json!({ "command": "cargo test" });
        let bad_allow = build_codebuddy_permission_control_response(
            "cb-1",
            "Bash",
            &orig,
            &[],
            &PermissionReply {
                decision: PermissionReplyDecision::AllowOnce,
                feedback: None,
                updated_input_json: Some("{bad".into()),
            },
        );
        assert_eq!(bad_allow["response"]["response"]["behavior"], "deny");

        let non_obj_allow = build_codebuddy_permission_control_response(
            "cb-2",
            "Bash",
            &orig,
            &[],
            &PermissionReply {
                decision: PermissionReplyDecision::AllowSession,
                feedback: None,
                updated_input_json: Some("[]".into()),
            },
        );
        assert_eq!(non_obj_allow["response"]["response"]["behavior"], "deny");

        let deny = build_codebuddy_permission_control_response(
            "cb-3",
            "Bash",
            &orig,
            &[],
            &PermissionReply {
                decision: PermissionReplyDecision::Deny,
                feedback: Some("先看测试".into()),
                updated_input_json: None,
            },
        );
        assert_eq!(
            deny["response"]["response"]["message"].as_str(),
            Some("用户拒绝执行 `Bash`：先看测试")
        );
    }
}

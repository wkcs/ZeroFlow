//! DeepSeek Harness (`dsh`) CLI Runtime 适配器（`dsh --profile acp` v3 长驻热会话 + 受管 Hook Patch）。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use zf_contracts::zeroflow_runtime::adapter::{self, Adapter, AdapterServer, AgentSession};
use zf_contracts::zeroflow_runtime::types::{
    AuthState, AuthStatus, EnvPair, HookCapabilities, RuntimeCapability, RuntimeInfo,
    SessionOpenSpec, SkillDeliveryMode, SlashCommandDescriptor, SteeringMode, TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog_with_cwd, probe_acp_commands};
use zf_runtime_kit::acp_modes::resolve_acp_permission_modes_with_fallback;
use zf_runtime_kit::acp_v3::{AcpWarmConfig, AcpWarmSession};
use zf_runtime_kit::command_scan::{
    classify_slash_command_kind, scan_markdown_commands, CommandScanRoot,
};
use zf_runtime_kit::materialize::render_command_hooks_json;
use zf_runtime_kit::proc::{find_binary_with_extra_dirs, read_cli_version_raw};
use zpf_codec::WitResult;
use zpf_sdk::prelude::*;

/// DeepSeek Harness 候选可执行文件名。
const DSH_BIN_CANDIDATES: &[&str] = &["dsh"];

fn dsh_extra_bin_dirs() -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        vec![PathBuf::from(
            "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin",
        )]
    }
    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

/// 生成诚实的 DeepSeek Harness (dsh) v3 运行时能力声明。
pub fn dsh_capabilities(
    supports_reasoning_effort: bool,
    supports_steering: bool,
) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::Acp,
        supports_resume: true,
        supports_fork: false,
        supports_followup: true,
        steering: if supports_steering {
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

/// 若 `spec.hooks` 非空，在 `stage_dir` 落盘受管 `zf-hooks.json` 与 `zf-hooks-patch.yml` 并返回 `--patch` 路径。
fn prepare_dsh_hooks_patch(
    spec: &SessionOpenSpec,
) -> std::result::Result<(Option<PathBuf>, FallbackStageGuard), String> {
    if spec.hooks.is_empty() {
        return Ok((None, FallbackStageGuard(None)));
    }
    let raw_stage = spec.stage_dir.trim();
    let (stage_dir, fallback_guard) = if !raw_stage.is_empty() {
        let dir = PathBuf::from(raw_stage);
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 dsh stage_dir `{}` 失败: {e}", dir.display()))?;
        (dir, FallbackStageGuard(None))
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zf-dsh-stage-{}",
            &uuid::Uuid::new_v4().simple().to_string()[..12]
        ));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("创建 dsh 临时目录 `{}` 失败: {e}", dir.display()))?;
        let guard = FallbackStageGuard(Some(dir.clone()));
        (dir, guard)
    };

    let hooks_path = stage_dir.join("zf-hooks.json");
    let hooks_json = render_command_hooks_json(&spec.hooks);
    let hooks_bytes = serde_json::to_vec_pretty(&hooks_json)
        .map_err(|e| format!("序列化 dsh hooks JSON 失败: {e}"))?;
    std::fs::write(&hooks_path, hooks_bytes)
        .map_err(|e| format!("写入 dsh hooks JSON 失败: {e}"))?;

    let patch_path = stage_dir.join("zf-hooks-patch.yml");
    let patch_yaml = render_dsh_hooks_patch_yaml(&hooks_path);
    std::fs::write(&patch_path, patch_yaml.as_bytes())
        .map_err(|e| format!("写入 dsh hooks patch YAML 失败: {e}"))?;

    Ok((Some(patch_path), fallback_guard))
}

/// 生成供 `dsh --profile acp --patch <path>` 使用的 `@deepseek-ai/dsh-hooks-claude-code` 补丁 YAML。
pub fn render_dsh_hooks_patch_yaml(hooks_json_path: &Path) -> String {
    let escaped = hooks_json_path
        .display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    format!(
        "- id: zeroflow-hooks\n  name: '@deepseek-ai/dsh-hooks-claude-code'\n  config:\n    configPath: \"{escaped}\"\n"
    )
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

/// 大小写无关读取环境变量（优先尊重显式空串覆写，未传时才回退宿主环境）。
fn lookup_env_override(env: &[(String, String)], key: &str) -> Option<String> {
    match env.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(key)) {
        Some((_, v)) => Some(v.trim().to_string()),
        None => std::env::var(key).ok().map(|v| v.trim().to_string()),
    }
}

/// 大小写无关解析主目录：显式传空 `HOME` 时仅允许同样显式传入的非空 `USERPROFILE` 覆盖。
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

fn resolve_dsh_home_from_pairs(env: &[(String, String)]) -> Option<PathBuf> {
    if let Some(v) = lookup_env_override(env, "DSH_HOME") {
        if !v.is_empty() {
            return Some(PathBuf::from(v));
        }
    }
    resolve_env_home(env).map(|h| h.join(".dsh"))
}

fn json_value_has_non_empty_credential(val: &serde_json::Value) -> bool {
    match val {
        serde_json::Value::String(s) => !s.trim().is_empty(),
        serde_json::Value::Object(map) => map.values().any(json_value_has_non_empty_credential),
        serde_json::Value::Array(arr) => arr.iter().any(json_value_has_non_empty_credential),
        _ => false,
    }
}

/// 只读探测 DeepSeek Harness 认证状态：无法离线确认时诚实返回 `Unknown`。
fn resolve_dsh_auth_status(online: bool, env: &[(String, String)]) -> AuthStatus {
    const LOGIN_HINT: &str = "dsh login";
    if !online {
        return AuthStatus {
            state: AuthState::Unauthenticated,
            account_label: None,
            auth_method: None,
            login_hint: Some(LOGIN_HINT.into()),
        };
    }
    for (env_key, label) in [
        ("DEEPSEEK_API_KEY", "deepseek"),
        ("DSH_API_KEY", "dsh"),
        ("OPENAI_API_KEY", "openai"),
        ("ANTHROPIC_API_KEY", "anthropic"),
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
    if let Some(dsh_home) = resolve_dsh_home_from_pairs(env) {
        for file_name in ["auth.json", "credentials.json"] {
            let Ok(raw) = std::fs::read_to_string(dsh_home.join(file_name)) else {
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
            if json_value_has_non_empty_credential(&val) {
                return AuthStatus {
                    state: AuthState::Authenticated,
                    account_label: None,
                    auth_method: Some("auth_file".into()),
                    login_hint: None,
                };
            }
            saw_empty_json = true;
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

/// 合并 ACP 主命令与本地 `.dsh/commands` 次命令，规范化 `kind` 且不从次命令翻转主命令 `insert_only`。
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

fn scan_dsh_local_commands(cwd: Option<&str>, env: &[(String, String)]) -> Vec<SlashCommandDescriptor> {
    let mut roots = Vec::new();
    if let Some(dir) = cwd.map(str::trim).filter(|s| !s.is_empty()) {
        roots.push(CommandScanRoot::project(
            Path::new(dir).join(".dsh").join("commands"),
            "project",
        ));
    }
    if let Some(dsh_home) = resolve_dsh_home_from_pairs(env) {
        roots.push(CommandScanRoot::user(dsh_home.join("commands"), "user"));
    }
    scan_markdown_commands(&roots)
}

/// 构造 `dsh --profile acp` 启动参数（忽略冲突的 `--profile` 覆盖）。
pub fn build_dsh_acp_args(extra_args: &[String]) -> Vec<String> {
    let mut args = vec!["--profile".to_string(), "acp".to_string()];
    let mut skip_next = false;
    for arg in extra_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let trimmed = arg.trim();
        if trimmed.is_empty() || trimmed == "acp" {
            continue;
        }
        if trimmed == "--profile" {
            skip_next = true;
            continue;
        }
        if trimmed.starts_with("--profile=") {
            continue;
        }
        args.push(trimmed.to_string());
    }
    args
}

pub struct DshRuntimeImpl;

#[zpf_sdk::async_trait]
impl Adapter for DshRuntimeImpl {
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
            DSH_BIN_CANDIDATES,
            &env_pairs,
            &dsh_extra_bin_dirs(),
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

        let (models, supports_effort, native_modes, native_default, supports_steering, slash_commands) =
            if online {
                let b = bin.as_deref().unwrap();
                let acp_timeout = total_budget
                    .saturating_sub(probe_started.elapsed())
                    .min(Duration::from_secs(4));
                let acp_cat = if acp_timeout >= Duration::from_millis(200) {
                    probe_acp_catalog_with_cwd(
                        b,
                        &["--profile", "acp"],
                        &env_pairs,
                        acp_timeout,
                        None,
                        true,
                    )
                    .await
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
                let local_cmds = scan_dsh_local_commands(None, &env_pairs);
                (
                    models,
                    eff,
                    modes,
                    def_mode,
                    steering,
                    merge_slash_commands(acp_cmds, local_cmds),
                )
            } else {
                (Vec::new(), false, Vec::new(), None, false, Vec::new())
            };

        let (permission_modes, default_permission_mode) =
            resolve_acp_permission_modes_with_fallback(native_modes, native_default, &[]);
        let auth = resolve_dsh_auth_status(online, &env_pairs);

        Ok(RuntimeInfo {
            id: "dsh".into(),
            display_name: "DeepSeek Harness (dsh)".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            auth,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 dsh CLI".into()
            }),
            capabilities: dsh_capabilities(supports_effort, supports_steering),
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
        let local_cmds = scan_dsh_local_commands(cwd.as_deref(), &env_pairs);
        let bin = find_binary_with_extra_dirs(
            binary_path.as_deref(),
            DSH_BIN_CANDIDATES,
            &env_pairs,
            &dsh_extra_bin_dirs(),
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
                    &["--profile", "acp"],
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
        let mut env = dedup_env_pairs(&spec.env);
        let Some(binary) = find_binary_with_extra_dirs(
            spec.binary_path.as_deref(),
            DSH_BIN_CANDIDATES,
            &env,
            &dsh_extra_bin_dirs(),
        ) else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `dsh` CLI".into()));
        };

        upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "dsh".into());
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

        let (hooks_patch_path, fallback_stage) = match prepare_dsh_hooks_patch(&spec) {
            Ok(v) => v,
            Err(err) => return Ok(WitResult::Err(err)),
        };

        let mut args = build_dsh_acp_args(&spec.extra_args);
        if let Some(patch) = hooks_patch_path {
            args.push("--patch".to_string());
            args.push(patch.display().to_string());
        }

        let model = (!spec.model.trim().is_empty() && spec.model != "default")
            .then(|| spec.model.clone());
        let cfg = AcpWarmConfig {
            binary,
            args,
            cwd: PathBuf::from(&spec.cwd),
            env,
            runtime_name: "dsh".into(),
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
            launch_only_modes: Vec::new(),
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: Some(Box::new(fallback_stage)),
        };

        match AcpWarmSession::open(cfg).await {
            Ok(session) => Ok(WitResult::Ok(AgentSession::local(session))),
            Err(err) => Ok(WitResult::Err(format!(
                "启动 DeepSeek Harness (dsh) ACP 失败: {err}"
            ))),
        }
    }
}

pub struct DshRuntimePlugin {
    server: AdapterServer<DshRuntimeImpl>,
}

#[zpf_plugin]
#[zpf_sdk::async_trait]
impl Plugin for DshRuntimePlugin {
    async fn init(ctx: &HostContext) -> Result<Self> {
        let base = adapter::register_attributes();
        let attrs = [base[0], base[1], ("runtime", "dsh")];
        ctx.register(adapter::INTERFACE, &attrs)?;
        Ok(Self {
            server: adapter::serve_adapter(ctx, DshRuntimeImpl),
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
    fn dsh_args_always_force_acp_profile() {
        let args = build_dsh_acp_args(&[
            "--profile".into(),
            "tui".into(),
            "--profile=headless".into(),
            "--patch".into(),
            "./extra.yml".into(),
        ]);
        assert_eq!(args, vec!["--profile", "acp", "--patch", "./extra.yml"]);
    }

    #[test]
    fn dsh_capabilities_report_acp() {
        let cap = dsh_capabilities(false, false);
        assert_eq!(cap.transport, TransportMode::Acp);
        assert!(cap.supports_resume);
        assert!(cap.supports_followup);
        assert!(cap.supports_mcp);
        assert!(cap.supports_live_permission_callback);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dsh_passes_v3_contract_suite() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let fake_dsh = tmp.path().join("dsh");
        std::fs::write(
            &fake_dsh,
            r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("dsh 1.0.0")
    sys.exit(0)
assert "--profile" in args and "acp" in args, f"unexpected args: {args}"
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
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"dsh-s1","modes":{"currentModeId":"default","availableModes":[{"id":"default","name":"Default"},{"id":"code","name":"Code"}]}}}), flush=True)
    elif method in ("session/set_mode", "session/set_model", "session/set_config_option", "session/close"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
    elif method == "session/prompt":
        text = params["prompt"][0]["text"]
        if text == "perm":
            print(json.dumps({"jsonrpc":"2.0","id":701,"method":"session/request_permission","params":{"sessionId":"dsh-s1","toolCall":{"toolCallId":"c1","name":"Bash","kind":"execute","rawInput":{"command":"echo dsh"}},"options":[{"optionId":"always","kind":"allow_always"},{"optionId":"once","kind":"allow_once"},{"optionId":"deny","kind":"reject_once"}]}}), flush=True)
            rep = json.loads(sys.stdin.readline())
            assert rep["result"]["outcome"]["optionId"] == "once"
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
        elif text == "subagent":
            print(json.dumps({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"dsh-s1","update":{"sessionUpdate":"subagent_update","subagentId":"dsh-sub","title":"Worker","status":"completed"}}}), flush=True)
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
        elif text == "interrupt":
            for cl in sys.stdin:
                if json.loads(cl.strip()).get("method") == "session/cancel":
                    print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"cancelled"}}), flush=True)
                    break
        else:
            print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"stopReason":"end_turn"}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_dsh, std::fs::Permissions::from_mode(0o755)).unwrap();

        struct DshTestWrapper {
            bin: PathBuf,
        }
        #[zpf_sdk::async_trait]
        impl Adapter for DshTestWrapper {
            async fn probe(&self) -> Result<RuntimeInfo> {
                DshRuntimeImpl
                    .probe_with_config(Some(self.bin.display().to_string()), vec![])
                    .await
            }
            async fn probe_with_config(
                &self,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<RuntimeInfo> {
                DshRuntimeImpl.probe_with_config(binary_path, env).await
            }
            async fn probe_commands(
                &self,
                cwd: Option<String>,
                binary_path: Option<String>,
                env: Vec<EnvPair>,
            ) -> Result<Vec<SlashCommandDescriptor>> {
                DshRuntimeImpl.probe_commands(cwd, binary_path, env).await
            }
            async fn open_session(
                &self,
                mut spec: SessionOpenSpec,
            ) -> Result<WitResult<AgentSession, String>> {
                spec.binary_path = Some(self.bin.display().to_string());
                DshRuntimeImpl.open_session(spec).await
            }
        }

        let adapter = DshTestWrapper { bin: fake_dsh };
        let open_spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "default".into(),
            reasoning_effort: None,
            permission_mode: Some("default".into()),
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
                permission_mode: Some("code".into()),
                interaction_mode: None,
                extra_options: vec![],
            },
        );
        fixture.expected_permission_mode_ids = vec!["default".into(), "code".into()];
        fixture.expected_option_outcome = Some(OptionUpdateOutcome::AppliedLive);
        fixture.permission_turn = Some(mk("perm"));
        fixture.permission_reply_decision = PermissionReplyDecision::AllowSession;
        fixture.subagent_turn = Some(mk("subagent"));
        fixture.interrupt_turn = Some(mk("interrupt"));

        run_adapter_contract_suite(&adapter, fixture)
            .await
            .expect("dsh 插件必须通过全部 5 项标准契约测试");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dsh_probe_commands_uses_acp_and_local_markdown() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("proj");
        let dsh_home = tmp.path().join("dsh-home");
        std::fs::create_dir_all(cwd.join(".dsh/commands")).unwrap();
        std::fs::create_dir_all(&dsh_home).unwrap();
        std::fs::write(
            cwd.join(".dsh/commands/local-d.md"),
            "---\ndescription: Local dsh cmd\n---\nRun d\n",
        )
        .unwrap();
        std::fs::write(
            cwd.join(".dsh/commands/fix.md"),
            "---\ndescription: Local fix template\n---\nFix {{issue}}\n",
        )
        .unwrap();

        let fake_dsh = tmp.path().join("dsh-cmds");
        std::fs::write(
            &fake_dsh,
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
                "sessionId":"d-cmd-1",
                "update":{
                    "sessionUpdate":"available_commands_update",
                    "availableCommands":[
                        {"name":"fix","description":"Native fix"},
                        {"name":"mcp:ds:ask","description":"DS MCP prompt"}
                    ]
                }
            }
        }), flush=True)
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{"sessionId":"d-cmd-1"}}), flush=True)
    elif method in ("session/close", "session/delete"):
        print(json.dumps({"jsonrpc":"2.0","id":mid,"result":{}}), flush=True)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_dsh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let cmds = DshRuntimeImpl
            .probe_commands(
                Some(cwd.display().to_string()),
                Some(fake_dsh.display().to_string()),
                vec![EnvPair { key: "DSH_HOME".into(), value: dsh_home.display().to_string() }],
            )
            .await
            .unwrap();
        let names: Vec<&str> = cmds.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"fix"), "应包含 ACP fix 命令: {names:?}");
        assert!(names.contains(&"local-d"), "应包含本地 .dsh/commands 命令: {names:?}");
        assert!(!cmds.iter().find(|c| c.name == "fix").unwrap().insert_only);
        assert_eq!(cmds.iter().find(|c| c.name == "mcp:ds:ask").unwrap().kind, "mcp_prompt");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dsh_auth_status_reports_honest_three_states() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dsh_home = tmp.path().join("dsh-home");
        std::fs::create_dir_all(&dsh_home).unwrap();
        let fake_dsh = tmp.path().join("dsh-auth");
        std::fs::write(
            &fake_dsh,
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo 'dsh 1.0.0'; exit 0; fi\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake_dsh, std::fs::Permissions::from_mode(0o755)).unwrap();

        let base_env = |ds_key: &str| {
            vec![
                EnvPair { key: "DSH_HOME".into(), value: dsh_home.display().to_string() },
                EnvPair { key: "DEEPSEEK_API_KEY".into(), value: ds_key.into() },
                EnvPair { key: "DSH_API_KEY".into(), value: String::new() },
                EnvPair { key: "OPENAI_API_KEY".into(), value: String::new() },
                EnvPair { key: "ANTHROPIC_API_KEY".into(), value: String::new() },
            ]
        };

        let unknown = DshRuntimeImpl
            .probe_with_config(Some(fake_dsh.display().to_string()), base_env(""))
            .await
            .unwrap();
        assert_eq!(unknown.auth.state, AuthState::Unknown);

        let authed = DshRuntimeImpl
            .probe_with_config(Some(fake_dsh.display().to_string()), base_env("ds-secret"))
            .await
            .unwrap();
        assert_eq!(authed.auth.state, AuthState::Authenticated);

        std::fs::write(dsh_home.join("auth.json"), "{}").unwrap();
        let unauth = DshRuntimeImpl
            .probe_with_config(Some(fake_dsh.display().to_string()), base_env(""))
            .await
            .unwrap();
        assert_eq!(unauth.auth.state, AuthState::Unauthenticated);
    }
}

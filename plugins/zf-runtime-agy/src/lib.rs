//! Google Antigravity (`agy`) CLI Runtime 适配器（`agy acp` 长连接协议 + `--gemini-dir` 受管 Overlay Hooks + 原生 MCP / Skill 目录）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use serde_json::{json, Map, Value};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, HookEventKind, HookSpec,
    ModelDescriptor, RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor,
    TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog, AcpLaunchConfig, AcpSessionHandle, AcpSteerOutcome};
use zf_runtime_kit::materialize::shell_join_command;
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    find_binary_with_extra_dirs, read_cli_version_raw, run_isolated_probe_command,
};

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
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

const AGY_BIN_CANDIDATES: &[&str] = &["agy"];

/// 生成诚实的 Antigravity (`agy acp`) 运行时能力声明：
/// 支持 ACP 长连接热续话、原生 MCP 注入、`--add-dir` 原生 Skill 目录与 `--gemini-dir` 隔离受管 Hooks。
pub fn agy_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::Acp,
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: false,
        skill_delivery: SkillDeliveryMode::NativeRoots,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: false,
        },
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
fn prepare_agy_overlay(req: &ExecRequest) -> std::result::Result<PreparedAgyEnv, String> {
    let source_dir = resolve_user_gemini_dir();
    let raw_stage = req.stage_dir.trim();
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
    let merged_hooks = merge_agy_hooks_json(user_hooks_raw.as_deref(), &req.hooks);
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

    let mut env = dedup_env_pairs(&req.env);
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "agy".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "flat".into());
    let zf_bin = req.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty() && !has_non_empty_env_case_insensitive(&env, "ZF_BIN") {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !req.tool_policy.allow_shell {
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

/// 构造 `agy acp` 启动参数（包含 `--gemini-dir` 受管 Overlay、`--add-dir` Skill/附件目录与策略标志）。
pub fn build_agy_acp_args(req: &ExecRequest, gemini_dir: &Path) -> Vec<String> {
    let mut args = vec![
        "acp".to_string(),
        "--gemini-dir".to_string(),
        gemini_dir.display().to_string(),
    ];

    if req.tool_policy.allow_shell && req.tool_policy.allow_file_write {
        args.push("--dangerously-skip-permissions".to_string());
    }
    if !req.tool_policy.allow_shell {
        args.push("--sandbox".to_string());
    }

    let mut added_dirs = Vec::new();
    for sr in &req.skill_roots {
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
    let cwd_path = Path::new(&req.cwd);
    for att in &req.attachments {
        if let Some(parent) = Path::new(&att.path).parent() {
            if !parent.as_os_str().is_empty() && !parent.starts_with(cwd_path) {
                let p = parent.display().to_string();
                if !added_dirs.iter().any(|d| d == &p) {
                    added_dirs.push(p.clone());
                    args.push("--add-dir".to_string());
                    args.push(p);
                }
            }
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
    ];
    let mut skip_next = false;
    for arg in &req.extra_args {
        if skip_next {
            skip_next = false;
            continue;
        }
        let trimmed = arg.trim();
        if trimmed.is_empty() {
            continue;
        }
        if blocked.contains(&trimmed) {
            if matches!(trimmed, "--gemini-dir" | "--gemini_dir" | "-p" | "--print" | "--prompt") {
                skip_next = true;
            }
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
            supported_reasoning_efforts: vec![
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
                "max".into(),
            ],
        });
    }
    out
}

fn compose_initial_prompt(system_prompt: &str, prompt: &str) -> String {
    let sys = system_prompt.trim();
    if sys.is_empty() {
        prompt.to_string()
    } else {
        format!("[System Instructions]\n{sys}\n\n[User Task]\n{prompt}")
    }
}

struct AcpTurnState {
    pending_turns: usize,
    closing: bool,
    deferred_completed: Option<AgentEvent>,
    handle: Option<Arc<AcpSessionHandle>>,
}

impl AcpTurnState {
    fn new() -> Self {
        Self {
            pending_turns: 0,
            closing: false,
            deferred_completed: None,
            handle: None,
        }
    }
}

struct AgySession {
    req: ExecRequest,
    binary: PathBuf,
    acp_state: Arc<std::sync::Mutex<AcpTurnState>>,
    state_notify: Arc<Notify>,
    acp_reap_gate: Arc<AsyncMutex<()>>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl AgySession {
    fn new(req: ExecRequest, binary: PathBuf) -> Self {
        Self {
            req,
            binary,
            acp_state: Arc::new(std::sync::Mutex::new(AcpTurnState::new())),
            state_notify: Arc::new(Notify::new()),
            acp_reap_gate: Arc::new(AsyncMutex::new(())),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
        }
    }

    async fn reap_acp_handle(&self, fallback_handle: Option<Arc<AcpSessionHandle>>) {
        let _gate = self.acp_reap_gate.lock().await;
        let handle = {
            let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
            st.closing = true;
            st.handle.take()
        }
        .or(fallback_handle);
        if let Some(h) = handle {
            h.shutdown().await;
        }
    }

    fn reserve_followup(&self) -> std::result::Result<Arc<AcpSessionHandle>, String> {
        let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
        if st.closing {
            return Err("Antigravity ACP 会话正在关闭，无法追加消息".into());
        }
        let Some(handle) = st.handle.clone() else {
            return Err("Antigravity ACP 会话尚未就绪或已结束".into());
        };
        st.pending_turns += 1;
        Ok(handle)
    }

    fn rollback_followup(&self) {
        let should_notify = {
            let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
            st.pending_turns = st.pending_turns.saturating_sub(1);
            if st.pending_turns == 0 && st.deferred_completed.is_some() {
                st.closing = true;
                st.handle = None;
                true
            } else {
                false
            }
        };
        if should_notify {
            self.state_notify.notify_waiters();
        }
    }

    async fn run(&self, out: TypedSender<AgentEvent>) {
        if self.cancelled.load(Ordering::SeqCst) {
            let _ = out.end();
            return;
        }

        let prepared = match prepare_agy_overlay(&self.req) {
            Ok(p) => p,
            Err(err) => {
                let _ = out.send(&AgentEvent::Failed(err)).await;
                let _ = out.end();
                return;
            }
        };

        let model = (!self.req.model.trim().is_empty() && self.req.model != "default")
            .then(|| self.req.model.clone());
        let cfg = AcpLaunchConfig {
            binary: self.binary.clone(),
            args: build_agy_acp_args(&self.req, &prepared.gemini_dir),
            cwd: PathBuf::from(&self.req.cwd),
            env: prepared.env.clone(),
            runtime_name: "agy".into(),
            mcp_servers: self.req.mcp_servers.clone(),
            tool_policy: self.req.tool_policy.clone(),
            resume_session_id: self
                .req
                .resume_session_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            model,
            reasoning_effort: self
                .req
                .reasoning_effort
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
        };

        let initial_prompt = compose_initial_prompt(&self.req.system_prompt, &self.req.prompt);
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<AgentEvent>();
        let spawn_fut = AcpSessionHandle::spawn(
            cfg,
            None,
            initial_prompt,
            self.req.attachments.clone(),
            ev_tx,
        );

        let handle = {
            let cancel_notified = self.cancel_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();
            if self.cancelled.load(Ordering::SeqCst) {
                let _ = out.end();
                return;
            }
            tokio::select! {
                biased;
                _ = &mut cancel_notified => {
                    let _ = out.end();
                    return;
                }
                res = spawn_fut => match res {
                    Ok(h) => Arc::new(h),
                    Err(err) => {
                        let _ = out.send(&AgentEvent::Failed(format!("启动 Antigravity ACP 失败: {err}"))).await;
                        let _ = out.end();
                        return;
                    }
                }
            }
        };

        let aborted = {
            let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
            if self.cancelled.load(Ordering::SeqCst) || st.closing {
                true
            } else {
                st.pending_turns = 1;
                st.handle = Some(Arc::clone(&handle));
                false
            }
        };
        if aborted {
            self.reap_acp_handle(Some(handle)).await;
            let _ = out.end();
            return;
        }

        loop {
            let ready_deferred = {
                let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
                if st.pending_turns == 0 && st.deferred_completed.is_some() {
                    st.closing = true;
                    st.handle = None;
                    st.deferred_completed.take()
                } else {
                    None
                }
            };
            if let Some(ev) = ready_deferred {
                let _ = out.send(&ev).await;
                break;
            }

            let cancel_notified = self.cancel_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();
            let state_notified = self.state_notify.notified();
            tokio::pin!(state_notified);
            state_notified.as_mut().enable();

            if self.cancelled.load(Ordering::SeqCst) {
                break;
            }

            let maybe_ev = tokio::select! {
                biased;
                _ = &mut cancel_notified => break,
                _ = &mut state_notified => continue,
                ev = ev_rx.recv() => ev,
            };

            let Some(ev) = maybe_ev else {
                break;
            };

            match ev {
                AgentEvent::Completed(_) => {
                    let final_ev = {
                        let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
                        st.pending_turns = st.pending_turns.saturating_sub(1);
                        if st.pending_turns == 0 {
                            st.closing = true;
                            st.handle = None;
                            st.deferred_completed = None;
                            Some(ev)
                        } else {
                            st.deferred_completed = Some(ev);
                            None
                        }
                    };
                    if let Some(done) = final_ev {
                        let _ = out.send(&done).await;
                        break;
                    }
                }
                AgentEvent::Failed(_) => {
                    {
                        let mut st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
                        st.closing = true;
                        st.handle = None;
                    }
                    let _ = out.send(&ev).await;
                    break;
                }
                other => {
                    if out.send(&other).await.is_err() {
                        break;
                    }
                }
            }
        }

        self.reap_acp_handle(Some(handle)).await;
        let _ = out.end();
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for AgySession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        self.run(out).await;
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        let steer_handle = {
            let st = self.acp_state.lock().unwrap_or_else(|e| e.into_inner());
            if !st.closing && st.pending_turns > 0 {
                st.handle.clone().filter(|h| h.supports_steering())
            } else {
                None
            }
        };
        if let Some(handle) = steer_handle {
            match handle
                .steer_prompt(message.clone(), attachments.clone())
                .await
            {
                Ok(AcpSteerOutcome::Injected) => return Ok(WitResult::Ok(())),
                Ok(AcpSteerOutcome::PromptRequired) => {}
                Err(e) => return Ok(WitResult::Err(e)),
            }
        }

        let handle = match self.reserve_followup() {
            Ok(h) => h,
            Err(err) => return Ok(WitResult::Err(err)),
        };
        match handle.send_prompt(message, attachments).await {
            Ok(()) => Ok(WitResult::Ok(())),
            Err(e) => {
                self.rollback_followup();
                Ok(WitResult::Err(e))
            }
        }
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.reap_acp_handle(None).await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.reap_acp_handle(None).await;
    }
}

struct AgyRuntimeImpl;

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
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(3)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let models = if online {
            let b = bin.as_deref().unwrap();
            let cli_models = match run_isolated_probe_command(
                b,
                &["models"],
                &env_pairs,
                Duration::from_secs(8),
            )
            .await
            {
                Some((st, stdout, _)) if st.success() || !stdout.trim().is_empty() => {
                    parse_agy_models_output(&stdout)
                }
                _ => Vec::new(),
            };
            if !cli_models.is_empty() {
                cli_models
            } else {
                probe_acp_catalog(
                    b,
                    &["acp", "--dangerously-skip-permissions"],
                    &env_pairs,
                    Duration::from_secs(12),
                )
                .await
                .map(|c| c.models)
                .unwrap_or_default()
            }
        } else {
            Vec::new()
        };

        Ok(RuntimeInfo {
            id: "agy".into(),
            display_name: "Antigravity CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 agy CLI".into()
            }),
            capabilities: agy_capabilities(true),
            models,
            slash_commands: Vec::new(),
        })
    }

    async fn probe_commands(
        &self,
        _cwd: Option<String>,
        _binary_path: Option<String>,
        _env: Vec<EnvPair>,
    ) -> Result<Vec<SlashCommandDescriptor>> {
        Ok(Vec::new())
    }

    async fn execute(&self, req: ExecRequest) -> Result<WitResult<AgentSession, String>> {
        let env_pairs = dedup_env_pairs(&req.env);
        let Some(binary) = find_binary_with_extra_dirs(
            req.binary_path.as_deref(),
            AGY_BIN_CANDIDATES,
            &env_pairs,
            &agy_extra_bin_dirs(),
        )
        else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `agy` CLI".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(AgySession::new(
            req, binary,
        ))))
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
    use zf_contracts::zeroflow_runtime::types::{SkillRootSpec, ToolPolicySpec};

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
    fn agy_acp_args_include_gemini_dir_and_skill_roots() {
        let req = ExecRequest {
            cwd: "/tmp/ws".into(),
            stage_dir: "/tmp/stage".into(),
            model: "auto/gemini-4-neon:high".into(),
            reasoning_effort: Some("high".into()),
            binary_path: None,
            extra_args: vec!["--gemini-dir".into(), "/bad".into(), "--disable-telemetry".into()],
            system_prompt: String::new(),
            prompt: "hi".into(),
            attachments: vec![],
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
        };
        let args = build_agy_acp_args(&req, Path::new("/tmp/stage/overlay-agy"));
        assert_eq!(args[0], "acp");
        assert!(args.contains(&"--gemini-dir".to_string()));
        assert!(args.contains(&"/tmp/stage/overlay-agy".to_string()));
        assert!(!args.contains(&"/bad".to_string()));
        assert!(args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(args.contains(&"/tmp/stage/plugin".to_string()));
        assert!(args.contains(&"--disable-telemetry".to_string()));
    }
}

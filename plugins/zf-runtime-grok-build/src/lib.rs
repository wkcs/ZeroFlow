//! xAI Grok Build CLI Runtime 适配器（`grok --no-auto-update agent --always-approve stdio`，基于标准 ACP JSON-RPC 2.0 over stdio）。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog, AcpLaunchConfig, AcpSessionHandle, AcpSteerOutcome};
use zf_runtime_kit::materialize::render_command_hooks_json;
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    find_binary_with_extra_dirs, read_cli_version_raw, run_isolated_probe_command,
};

fn grok_extra_bin_dirs() -> Vec<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| vec![PathBuf::from(h).join(".grok/bin")])
        .unwrap_or_default()
}
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

/// Grok Build 候选可执行文件名。
const GROK_BIN_CANDIDATES: &[&str] = &["grok"];

/// 生成诚实的 Grok Build 运行时能力声明（已通过受管 `$GROK_HOME` Overlay 注入全 4 项原生 Hook）。
pub fn grok_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::Acp,
        supports_resume: true,
        supports_followup: true,
        supports_mcp: true,
        supports_tool_policy: true,
        supports_reasoning_effort,
        supports_compact: false,
        skill_delivery: SkillDeliveryMode::PromptIndexOnly,
        instructions_each_start: true,
        hooks: HookCapabilities {
            pre_tool_use: true,
            post_tool_use: true,
            session_start: true,
            pre_compact: true,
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
fn prepare_grok_overlay(req: &ExecRequest) -> std::result::Result<PreparedGrokOverlay, String> {
    let source_dir = resolve_user_grok_home(&req.env);
    let raw_stage = req.stage_dir.trim();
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
    if !req.hooks.is_empty() {
        let hooks_json = render_command_hooks_json(&req.hooks);
        let bytes = serde_json::to_vec_pretty(&hooks_json)
            .map_err(|e| format!("序列化 Grok hooks JSON 失败: {e}"))?;
        overlay
            .write_atomic_0600("hooks/zeroflow-hooks.json", &bytes)
            .map_err(|e| format!("写入 Grok Overlay hooks/zeroflow-hooks.json 失败: {e}"))?;
    }

    let mut env = dedup_env_pairs(&req.env);
    upsert_env_case_insensitive(
        &mut env,
        "GROK_HOME".into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "grok-build".into());
    upsert_env_case_insensitive(&mut env, "ZF_HOOK_FORMAT".into(), "nested".into());
    let zf_bin = req.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty() && !has_non_empty_env_case_insensitive(&env, "ZF_BIN") {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !req.tool_policy.allow_shell {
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

/// 构造 Grok Build ACP 启动参数：
/// `grok --no-auto-update agent --always-approve [--effort <level>] [extra_args...] stdio`
pub fn build_grok_acp_args(
    reasoning_effort: Option<&str>,
    extra_args: &[String],
) -> Vec<String> {
    let mut args = vec![
        "--no-auto-update".to_string(),
        "agent".to_string(),
        "--always-approve".to_string(),
    ];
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
    for arg in extra_args {
        let trimmed = arg.trim();
        if trimmed.is_empty() || blocked.contains(&trimmed) {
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

struct GrokBuildSession {
    req: ExecRequest,
    binary: PathBuf,
    acp_state: Arc<std::sync::Mutex<AcpTurnState>>,
    state_notify: Arc<Notify>,
    acp_reap_gate: Arc<AsyncMutex<()>>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl GrokBuildSession {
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
            return Err("Grok Build ACP 会话正在关闭，无法追加消息".into());
        }
        let Some(handle) = st.handle.clone() else {
            return Err("Grok Build ACP 会话尚未就绪或已结束".into());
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

        let prepared = match prepare_grok_overlay(&self.req) {
            Ok(p) => p,
            Err(err) => {
                let _ = out.send(&AgentEvent::Failed(err)).await;
                let _ = out.end();
                return;
            }
        };
        let env = prepared.env.clone();

        let model = (!self.req.model.trim().is_empty() && self.req.model != "default")
            .then(|| self.req.model.clone());
        let effort = self
            .req
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let cfg = AcpLaunchConfig {
            binary: self.binary.clone(),
            args: build_grok_acp_args(effort.as_deref(), &self.req.extra_args),
            cwd: PathBuf::from(&self.req.cwd),
            env,
            runtime_name: "grok-build".into(),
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
            // 思考等级已通过 CLI `--effort` 传入进程级参数，避免重复触发不支持的 configOptions 降级警告
            reasoning_effort: None,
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
                        let _ = out.send(&AgentEvent::Failed(format!("启动 Grok Build ACP 失败: {err}"))).await;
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
impl AgentSessionResource for GrokBuildSession {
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

struct GrokBuildRuntimeImpl;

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
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(3)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let (models, supports_effort) = if online {
            let b = bin.as_deref().unwrap();
            let acp_cat = probe_acp_catalog(
                b,
                &["--no-auto-update", "agent", "--always-approve", "stdio"],
                &env_pairs,
                Duration::from_secs(10),
            )
            .await;
            if let Some(cat) = acp_cat.filter(|c| !c.models.is_empty()) {
                (cat.models, cat.supports_reasoning_effort)
            } else if let Some((st, stdout, _)) =
                run_isolated_probe_command(b, &["models"], &env_pairs, Duration::from_secs(5)).await
            {
                if st.success() {
                    (parse_grok_models_text(&stdout), true)
                } else {
                    (Vec::new(), true)
                }
            } else {
                (Vec::new(), true)
            }
        } else {
            (Vec::new(), true)
        };

        Ok(RuntimeInfo {
            id: "grok-build".into(),
            display_name: "Grok Build CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 grok CLI".into()
            }),
            capabilities: grok_capabilities(supports_effort),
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
        let Some(binary) =
            find_binary_with_extra_dirs(
                req.binary_path.as_deref(),
                GROK_BIN_CANDIDATES,
                &env_pairs,
                &grok_extra_bin_dirs(),
            )
        else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `grok` CLI".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(GrokBuildSession::new(
            req, binary,
        ))))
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

    #[test]
    fn grok_args_place_effort_before_stdio_subcommand() {
        let args = build_grok_acp_args(Some("high"), &["--no-leader".into(), "stdio".into()]);
        assert_eq!(
            args,
            vec![
                "--no-auto-update",
                "agent",
                "--always-approve",
                "--effort",
                "high",
                "--no-leader",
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
}

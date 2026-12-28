//! Qoder CLI Runtime 适配器（`qodercli --yolo --acp`，基于标准 ACP JSON-RPC 2.0 over stdio）。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, RuntimeCapability,
    RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TransportMode,
};
use zf_runtime_kit::acp::{probe_acp_catalog, AcpLaunchConfig, AcpSessionHandle, AcpSteerOutcome};
use zf_runtime_kit::materialize::merge_settings_json_with_command_hooks;
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{find_binary_with_extra_dirs, read_cli_version_raw};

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
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

/// Qoder CLI 候选可执行文件名（兼容国际版 `qodercli` 与国内版 `qoderclicn`）。
const QODER_BIN_CANDIDATES: &[&str] = &["qodercli", "qoderclicn"];

/// 生成诚实的 Qoder CLI 运行时能力声明（已通过受管 `QODER_CONFIG_DIR` Overlay 注入原生 Hook）。
pub fn qoder_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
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

struct PreparedQoderOverlay {
    _overlay: OverlayGuard,
    env: Vec<(String, String)>,
    _fallback_stage: FallbackStageGuard,
}

fn is_qoder_cn_binary(binary: &PathBuf) -> bool {
    binary
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|s| s.to_ascii_lowercase().contains("qoderclicn"))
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
    req: &ExecRequest,
    binary: &PathBuf,
) -> std::result::Result<PreparedQoderOverlay, String> {
    let is_cn = is_qoder_cn_binary(binary);
    let config_var = if is_cn {
        "QODERCN_CONFIG_DIR"
    } else {
        "QODER_CONFIG_DIR"
    };
    let source_dir = resolve_user_qoder_dir(&req.env, is_cn);
    let raw_stage = req.stage_dir.trim();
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
        merge_settings_json_with_command_hooks(user_settings_raw.as_deref(), &req.hooks);
    let merged_bytes = serde_json::to_vec_pretty(&merged_settings)
        .map_err(|e| format!("序列化 Qoder Overlay settings.json 失败: {e}"))?;
    overlay
        .write_atomic_0600("settings.json", &merged_bytes)
        .map_err(|e| format!("写入 Qoder Overlay settings.json 失败: {e}"))?;

    let mut env = dedup_env_pairs(&req.env);
    upsert_env_case_insensitive(
        &mut env,
        config_var.into(),
        overlay.root().display().to_string(),
    );
    upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "qoder".into());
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

/// 构造 Qoder ACP 启动参数（过滤冲突的 `--acp` / `acp` / `--yolo` 避免破坏协议契约）。
pub fn build_qoder_acp_args(extra_args: &[String]) -> Vec<String> {
    let mut args = vec!["--yolo".to_string(), "--acp".to_string()];
    for arg in extra_args {
        let trimmed = arg.trim();
        if trimmed.is_empty()
            || trimmed == "--acp"
            || trimmed == "acp"
            || trimmed == "--yolo"
        {
            continue;
        }
        args.push(trimmed.to_string());
    }
    args
}

/// 将系统提示词作为前置指令拼入首轮 prompt（ACP `session/new` 无独立 system prompt 参数）。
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

struct QoderSession {
    req: ExecRequest,
    binary: PathBuf,
    acp_state: Arc<std::sync::Mutex<AcpTurnState>>,
    state_notify: Arc<Notify>,
    acp_reap_gate: Arc<AsyncMutex<()>>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl QoderSession {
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
            return Err("Qoder ACP 会话正在关闭，无法追加消息".into());
        }
        let Some(handle) = st.handle.clone() else {
            return Err("Qoder ACP 会话尚未就绪或已结束".into());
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

        let prepared = match prepare_qoder_overlay(&self.req, &self.binary) {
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
        let cfg = AcpLaunchConfig {
            binary: self.binary.clone(),
            args: build_qoder_acp_args(&self.req.extra_args),
            cwd: PathBuf::from(&self.req.cwd),
            env,
            runtime_name: "qoder".into(),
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
                        let _ = out.send(&AgentEvent::Failed(format!("启动 Qoder ACP 失败: {err}"))).await;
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
impl AgentSessionResource for QoderSession {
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

struct QoderRuntimeImpl;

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
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(3)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let (models, supports_effort) = if online {
            let b = bin.as_deref().unwrap();
            match probe_acp_catalog(b, &["--yolo", "--acp"], &env_pairs, Duration::from_secs(10))
                .await
            {
                Some(cat) => (cat.models, cat.supports_reasoning_effort),
                None => (Vec::new(), false),
            }
        } else {
            (Vec::new(), false)
        };

        Ok(RuntimeInfo {
            id: "qoder".into(),
            display_name: "Qoder CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 qodercli / qoderclicn CLI".into()
            }),
            capabilities: qoder_capabilities(supports_effort),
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
                QODER_BIN_CANDIDATES,
                &env_pairs,
                &qoder_extra_bin_dirs(),
            )
        else {
            return Ok(WitResult::Err(
                "未在本机 PATH 中找到 `qodercli` / `qoderclicn` CLI".into(),
            ));
        };
        Ok(WitResult::Ok(AgentSession::local(QoderSession::new(
            req, binary,
        ))))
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

    #[test]
    fn qoder_args_strip_duplicate_acp_and_yolo() {
        let args = build_qoder_acp_args(&[
            "--acp".into(),
            "acp".into(),
            "--yolo".into(),
            "--verbose".into(),
        ]);
        assert_eq!(args, vec!["--yolo", "--acp", "--verbose"]);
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
        let cap = qoder_capabilities(true);
        assert_eq!(cap.transport, TransportMode::Acp);
        assert!(cap.supports_resume);
        assert!(cap.supports_followup);
        assert!(cap.supports_mcp);
        assert!(cap.supports_reasoning_effort);
    }
}

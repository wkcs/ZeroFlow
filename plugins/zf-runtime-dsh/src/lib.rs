//! DeepSeek Harness (`dsh`) CLI Runtime 适配器（`dsh --profile acp`，基于标准 ACP JSON-RPC 2.0 over stdio）。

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
use zf_runtime_kit::proc::{find_binary, read_cli_version_raw};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

/// DeepSeek Harness 候选可执行文件名。
const DSH_BIN_CANDIDATES: &[&str] = &["dsh"];

/// 生成诚实的 DeepSeek Harness (dsh) 运行时能力声明。
pub fn dsh_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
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
            pre_tool_use: false,
            post_tool_use: false,
            session_start: false,
            pre_compact: false,
        },
    }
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

struct DshSession {
    req: ExecRequest,
    binary: PathBuf,
    acp_state: Arc<std::sync::Mutex<AcpTurnState>>,
    state_notify: Arc<Notify>,
    acp_reap_gate: Arc<AsyncMutex<()>>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl DshSession {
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
            return Err("DeepSeek Harness (dsh) ACP 会话正在关闭，无法追加消息".into());
        }
        let Some(handle) = st.handle.clone() else {
            return Err("DeepSeek Harness (dsh) ACP 会话尚未就绪或已结束".into());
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

        let mut env = dedup_env_pairs(&self.req.env);
        upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "dsh".into());
        let zf_bin = self.req.tool_policy.zf_bin_path.trim();
        if !zf_bin.is_empty() && !has_non_empty_env_case_insensitive(&env, "ZF_BIN") {
            upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
        }
        if !self.req.tool_policy.allow_shell {
            upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
        } else if !has_non_empty_env_case_insensitive(&env, "ZF_ALLOW_SHELL") {
            upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
        }

        let model = (!self.req.model.trim().is_empty() && self.req.model != "default")
            .then(|| self.req.model.clone());
        let cfg = AcpLaunchConfig {
            binary: self.binary.clone(),
            args: build_dsh_acp_args(&self.req.extra_args),
            cwd: PathBuf::from(&self.req.cwd),
            env,
            runtime_name: "dsh".into(),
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
                        let _ = out.send(&AgentEvent::Failed(format!("启动 DeepSeek Harness (dsh) ACP 失败: {err}"))).await;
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
impl AgentSessionResource for DshSession {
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

struct DshRuntimeImpl;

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
        let bin = find_binary(binary_path.as_deref(), DSH_BIN_CANDIDATES, &env_pairs);
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(3)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let (models, supports_effort) = if online {
            let b = bin.as_deref().unwrap();
            match probe_acp_catalog(b, &["--profile", "acp"], &env_pairs, Duration::from_secs(10))
                .await
            {
                Some(cat) => (cat.models, cat.supports_reasoning_effort),
                None => (Vec::new(), false),
            }
        } else {
            (Vec::new(), false)
        };

        Ok(RuntimeInfo {
            id: "dsh".into(),
            display_name: "DeepSeek Harness (dsh)".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪（ACP）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 dsh CLI".into()
            }),
            capabilities: dsh_capabilities(supports_effort),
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
        let Some(binary) = find_binary(req.binary_path.as_deref(), DSH_BIN_CANDIDATES, &env_pairs)
        else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `dsh` CLI".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(DshSession::new(
            req, binary,
        ))))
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
        let cap = dsh_capabilities(false);
        assert_eq!(cap.transport, TransportMode::Acp);
        assert!(cap.supports_resume);
        assert!(cap.supports_followup);
        assert!(cap.supports_mcp);
    }
}

//! OpenCode v3 二进制指纹探测缓存、ACP 长驻热会话与旧版 `OneShotCli` 透明多轮包装器。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{AgentSession, AgentSessionResource};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, OptionPatch, OptionUpdateOutcome, PermissionReply, SessionHealth,
    SessionOpenSpec, TextChunkEvent, TokenUsage, TurnRequest, TurnTerminalEvent,
};
use zf_runtime_kit::acp_v3::{
    compose_turn_prompt, pump_event_receiver_to_typed_sender, AcpWarmConfig, AcpWarmSession,
    EventHub,
};
use zf_runtime_kit::proc::{configure_isolated_command, kill_process_tree, SemVer};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::Result;

use crate::{
    dedup_env_pairs, prepare_opencode_overlay, probe_acp_support, read_capped_and_drain,
    read_opencode_version, PreparedOpenCodeEnv,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BinaryFingerprint {
    path: PathBuf,
    file_len: u64,
    modified_nanos: u128,
}

/// 缓存在内存中的 OpenCode CLI 二进制探测结果（按路径 + 文件大小 + mtime 失效）。
#[derive(Debug, Clone)]
pub struct CachedBinaryProbe {
    pub cli_version_raw: Option<String>,
    pub semver: Option<SemVer>,
    pub supports_acp: bool,
}

static BINARY_PROBE_CACHE: OnceLock<std::sync::Mutex<HashMap<BinaryFingerprint, CachedBinaryProbe>>> =
    OnceLock::new();

fn compute_binary_fingerprint(bin: &Path) -> Option<BinaryFingerprint> {
    let meta = std::fs::metadata(bin).ok()?;
    let modified_nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let canonical = std::fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf());
    Some(BinaryFingerprint {
        path: canonical,
        file_len: meta.len(),
        modified_nanos,
    })
}

/// 按二进制路径 + 大小 + mtime 指纹缓存 `--version` 与 `acp --help` 探测结果，
/// 彻底消除每次 `open_session` 热路径重复冷启探针子进程的开销。
pub async fn get_or_probe_opencode_binary(
    bin: &Path,
    env: &[(String, String)],
) -> CachedBinaryProbe {
    let fp = compute_binary_fingerprint(bin);
    if let Some(ref key) = fp {
        let cache = BINARY_PROBE_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
        if let Some(hit) = cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
        {
            return hit;
        }
    }

    let ver_info = read_opencode_version(bin, env, Duration::from_secs(3), None).await;
    let (cli_version_raw, semver) = match ver_info {
        Some((raw, sv)) => (Some(raw), sv),
        None => (None, None),
    };
    let supports_acp = if cli_version_raw.is_some() {
        probe_acp_support(bin, env, Duration::from_secs(3)).await
    } else {
        false
    };

    let result = CachedBinaryProbe {
        cli_version_raw,
        semver,
        supports_acp,
    };

    if result.cli_version_raw.is_some() {
        if let Some(key) = fp {
            let cache = BINARY_PROBE_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= 32 {
                guard.clear();
            }
            guard.insert(key, result.clone());
        }
    }

    result
}

/// 旧版 OpenCode CLI (`opencode run --format json`) 的透明 v3 多轮会话包装器：
/// 对上层热会话池完全透明，持续持有隔离 Overlay 并在第 2 轮起自动透传 `--session <id>`。
struct OpenCodeCliWarmSession {
    binary: PathBuf,
    cwd: PathBuf,
    extra_args: Vec<String>,
    child_env: Vec<(String, String)>,
    model: Mutex<String>,
    reasoning_effort: Mutex<Option<String>>,
    bound_session_id: Mutex<Option<String>>,
    hub: Arc<EventHub>,
    event_rx: Mutex<Option<mpsc::UnboundedReceiver<AgentEvent>>>,
    alive: AtomicBool,
    busy: AtomicBool,
    closing: AtomicBool,
    degraded_emitted: AtomicBool,
    turn_seq: AtomicU64,
    active_turn_id: Mutex<Option<String>>,
    cancel_flag: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
    turn_gate: Arc<Mutex<()>>,
    close_gate: Mutex<()>,
    prepared: std::sync::Mutex<Option<PreparedOpenCodeEnv>>,
}

impl OpenCodeCliWarmSession {
    fn new(spec: SessionOpenSpec, binary: PathBuf, prepared: PreparedOpenCodeEnv) -> Self {
        let (hub, event_rx) = EventHub::new();
        let child_env = prepared.env.clone();
        let resume_sid = spec
            .resume_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        Self {
            binary,
            cwd: PathBuf::from(&spec.cwd),
            extra_args: spec.extra_args,
            child_env,
            model: Mutex::new(spec.model),
            reasoning_effort: Mutex::new(
                spec.reasoning_effort
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
                    .map(ToString::to_string),
            ),
            bound_session_id: Mutex::new(resume_sid),
            hub,
            event_rx: Mutex::new(Some(event_rx)),
            alive: AtomicBool::new(true),
            busy: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            degraded_emitted: AtomicBool::new(false),
            turn_seq: AtomicU64::new(1),
            active_turn_id: Mutex::new(None),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
            turn_gate: Arc::new(Mutex::new(())),
            close_gate: Mutex::new(()),
            prepared: std::sync::Mutex::new(Some(prepared)),
        }
    }

    async fn shutdown_cleanly(&self, reason: Option<String>) {
        let _close = self.close_gate.lock().await;
        self.closing.store(true, Ordering::SeqCst);
        self.cancel_flag.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();

        // 等待正在运行的单轮 CLI 子进程彻底被 kill_process_tree 回收后，才释放 Overlay
        let _turn_done = self.turn_gate.lock().await;
        self.alive.store(false, Ordering::SeqCst);
        self.busy.store(false, Ordering::SeqCst);
        *self.active_turn_id.lock().await = None;
        self.hub.end_session(reason);

        let guard = self
            .prepared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        drop(guard);
    }
}

/// 统一封装 OpenCode 的 ACP 长驻热会话与旧版 OneShotCli 回退包装。
pub struct OpenCodeV3Session {
    inner: OpenCodeTransport,
}

enum OpenCodeTransport {
    Acp(AcpWarmSession),
    OneShotCli(Arc<OpenCodeCliWarmSession>),
}

/// 打开 OpenCode v3 会话：基于二进制指纹缓存自动路由至 ACP 长驻热会话或旧版 CLI 多轮回退包装。
pub async fn open_opencode_session(
    spec: SessionOpenSpec,
    binary: PathBuf,
) -> std::result::Result<AgentSession, String> {
    let probe_env = dedup_env_pairs(&spec.env);
    let probe = get_or_probe_opencode_binary(&binary, &probe_env).await;
    let prepared = prepare_opencode_overlay(&spec, None, probe.semver)
        .map_err(|e| format!("准备 OpenCode 受管环境失败: {e}"))?;

    if probe.supports_acp {
        let mut args = vec!["acp".to_string()];
        for arg in &spec.extra_args {
            if !arg.trim().is_empty() {
                args.push(arg.clone());
            }
        }
        let model = {
            let m = spec.model.trim();
            (!m.is_empty() && m != "default").then(|| m.to_string())
        };
        let reasoning_effort = spec
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
            .map(ToString::to_string);
        let resume_session_id = spec
            .resume_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        let child_env = prepared.env.clone();

        let cfg = AcpWarmConfig {
            binary,
            args,
            cwd: PathBuf::from(&spec.cwd),
            env: child_env,
            runtime_name: "opencode".into(),
            mcp_servers: spec.mcp_servers,
            tool_policy: spec.tool_policy,
            resume_session_id,
            model,
            reasoning_effort,
            permission_mode: spec.permission_mode,
            interaction_mode: spec.interaction_mode,
            extra_options: spec.extra_options,
            // OpenCode 2.x 通过 Overlay AGENTS.md / 1.x 通过 instructions 注入系统提示词，不重复拼入用户消息
            system_prompt: None,
            prepend_system_prompt_on_first_turn: false,
            around_session_open: None,
            launch_only_modes: Vec::new(),
            launched_with_restart_only_mode: None,
            effort_requires_restart_if_unsupported_live: false,
            resource_guard: Some(Box::new(prepared)),
        };

        let warm = AcpWarmSession::open(cfg)
            .await
            .map_err(|e| format!("启动 OpenCode ACP 会话失败: {e}"))?;
        Ok(AgentSession::local(OpenCodeV3Session {
            inner: OpenCodeTransport::Acp(warm),
        }))
    } else {
        let cli_sess = Arc::new(OpenCodeCliWarmSession::new(spec, binary, prepared));
        Ok(AgentSession::local(OpenCodeV3Session {
            inner: OpenCodeTransport::OneShotCli(cli_sess),
        }))
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for OpenCodeV3Session {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.events(out).await,
            OpenCodeTransport::OneShotCli(s) => {
                let rx_opt = s.event_rx.lock().await.take();
                if let Some(rx) = rx_opt {
                    pump_event_receiver_to_typed_sender(rx, out).await;
                } else {
                    out.accept();
                    let _ = out.end();
                }
                Ok(())
            }
        }
    }

    async fn start_turn(&self, turn: TurnRequest) -> Result<WitResult<String, String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.start_turn(turn).await,
            OpenCodeTransport::OneShotCli(s) => {
                if !s.alive.load(Ordering::SeqCst) || s.closing.load(Ordering::SeqCst) {
                    return Ok(WitResult::Err("OpenCode CLI 回退会话已关闭".into()));
                }
                if s.busy
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    return Ok(WitResult::Err(
                        "OpenCode CLI 回退会话当前已有进行中的轮次".into(),
                    ));
                }

                let turn_num = s.turn_seq.fetch_add(1, Ordering::SeqCst);
                let turn_id = format!("oc-cli-turn-{turn_num}");
                *s.active_turn_id.lock().await = Some(turn_id.clone());
                s.cancel_flag.store(false, Ordering::SeqCst);

                if !s.degraded_emitted.swap(true, Ordering::SeqCst) {
                    s.hub.emit(AgentEvent::CapabilityDegraded(
                        "opencode_acp_fallback_cli".into(),
                    ));
                }
                s.hub.emit(AgentEvent::TurnStarted(turn_id.clone()));

                let sess = Arc::clone(s);
                let tid = turn_id.clone();
                tokio::spawn(async move {
                    let turn_lock = sess.turn_gate.lock().await;
                    let model = match turn
                        .model_override
                        .as_deref()
                        .map(str::trim)
                        .filter(|m| !m.is_empty() && *m != "default")
                    {
                        Some(m) => m.to_string(),
                        None => sess.model.lock().await.clone(),
                    };
                    let effort = match turn
                        .reasoning_effort_override
                        .as_deref()
                        .map(str::trim)
                        .filter(|e| !e.is_empty() && !e.eq_ignore_ascii_case("default"))
                    {
                        Some(e) => Some(e.to_string()),
                        None => sess.reasoning_effort.lock().await.clone(),
                    };
                    let resume_sid = sess.bound_session_id.lock().await.clone();

                    let mut cmd = Command::new(&sess.binary);
                    configure_isolated_command(&mut cmd);
                    cmd.current_dir(&sess.cwd).args(["run", "--format", "json"]);
                    let trimmed_model = model.trim();
                    if !trimmed_model.is_empty() && trimmed_model != "default" {
                        let model_arg = match effort.as_deref() {
                            Some(eff) if !trimmed_model.contains('#') => {
                                format!("{trimmed_model}#{eff}")
                            }
                            _ => trimmed_model.to_string(),
                        };
                        cmd.args(["--model", &model_arg]);
                    }
                    for att in &turn.attachments {
                        if Path::new(&att.path).is_file() {
                            cmd.args(["--file", &att.path]);
                        }
                    }
                    if let Some(rsid) = resume_sid.as_deref() {
                        cmd.args(["--session", rsid]);
                    }
                    for arg in &sess.extra_args {
                        if !arg.trim().is_empty() {
                            cmd.arg(arg);
                        }
                    }
                    let composed = compose_turn_prompt(
                        None,
                        turn.system_note.as_deref(),
                        &turn.prompt,
                        false,
                        false,
                    );
                    cmd.arg(&composed)
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::piped());
                    for (k, v) in &sess.child_env {
                        cmd.env(k, v);
                    }

                    let mut child = match cmd.spawn() {
                        Ok(c) => c,
                        Err(e) => {
                            *sess.active_turn_id.lock().await = None;
                            sess.busy.store(false, Ordering::SeqCst);
                            sess.hub.emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                                turn_id: tid,
                                summary: None,
                                error: Some(format!("启动 `opencode` 失败: {e}")),
                                interrupted: false,
                            }));
                            return;
                        }
                    };

                    if sess.cancel_flag.load(Ordering::SeqCst) {
                        kill_process_tree(&mut child).await;
                        *sess.active_turn_id.lock().await = None;
                        sess.busy.store(false, Ordering::SeqCst);
                        sess.hub.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                            turn_id: tid,
                            summary: None,
                            error: None,
                            interrupted: true,
                        }));
                        return;
                    }

                    let Some(stdout) = child.stdout.take() else {
                        kill_process_tree(&mut child).await;
                        *sess.active_turn_id.lock().await = None;
                        sess.busy.store(false, Ordering::SeqCst);
                        sess.hub.emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                            turn_id: tid,
                            summary: None,
                            error: Some("opencode stdout 不可用".into()),
                            interrupted: false,
                        }));
                        return;
                    };
                    let stderr_handle = child.stderr.take().map(|err| {
                        tokio::spawn(async move {
                            let bytes = read_capped_and_drain(err, 16_384).await;
                            String::from_utf8_lossy(&bytes).trim().to_string()
                        })
                    });

                    let mut lines = BufReader::new(stdout).lines();
                    let mut last_error: Option<String> = None;
                    let mut bound_session: Option<String> = resume_sid;

                    loop {
                        let cancel_notified = sess.cancel_notify.notified();
                        tokio::pin!(cancel_notified);
                        cancel_notified.as_mut().enable();
                        if sess.cancel_flag.load(Ordering::SeqCst) {
                            break;
                        }

                        let line = tokio::select! {
                            biased;
                            _ = &mut cancel_notified => break,
                            res = lines.next_line() => match res {
                                Ok(Some(l)) => l,
                                Ok(None) | Err(_) => break,
                            },
                        };

                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                            continue;
                        };
                        if let Some(sid) = v
                            .get("sessionID")
                            .or_else(|| v.get("sessionId"))
                            .and_then(|s| s.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            if bound_session.as_deref() != Some(sid) {
                                bound_session = Some(sid.to_string());
                                *sess.bound_session_id.lock().await = Some(sid.to_string());
                                sess.hub.emit(AgentEvent::SessionBound(sid.to_string()));
                            }
                        }
                        let ev_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if ev_type == "error" || v.get("error").is_some_and(|e| !e.is_null()) {
                            let err_msg = v
                                .pointer("/error/data/message")
                                .or_else(|| v.pointer("/error/message"))
                                .or_else(|| v.get("error"))
                                .or_else(|| v.get("message"))
                                .and_then(|s| s.as_str())
                                .map(ToString::to_string)
                                .unwrap_or_else(|| "OpenCode 执行返回错误".into());
                            last_error = Some(err_msg);
                            continue;
                        }
                        if let Some(txt) = v.pointer("/part/text").and_then(|s| s.as_str()) {
                            let part_type =
                                v.pointer("/part/type").and_then(|t| t.as_str()).unwrap_or("");
                            let chunk = TextChunkEvent {
                                turn_id: tid.clone(),
                                subagent_id: None,
                                delta: txt.to_string(),
                            };
                            if part_type == "reasoning" {
                                sess.hub.emit(AgentEvent::ThinkingDelta(chunk));
                            } else {
                                sess.hub.emit(AgentEvent::TextDelta(chunk));
                            }
                        }
                        if let Some(tokens) = v.pointer("/part/tokens").or_else(|| v.get("tokens")) {
                            let input_tokens =
                                tokens.get("input").and_then(|n| n.as_u64()).unwrap_or(0);
                            let output_tokens =
                                tokens.get("output").and_then(|n| n.as_u64()).unwrap_or(0);
                            let cache_read_tokens = tokens
                                .pointer("/cache/read")
                                .or_else(|| tokens.get("cache_read"))
                                .and_then(|n| n.as_u64())
                                .unwrap_or(0);
                            if input_tokens > 0 || output_tokens > 0 || cache_read_tokens > 0 {
                                sess.hub.emit(AgentEvent::Usage(TokenUsage {
                                    input_tokens,
                                    output_tokens,
                                    cache_read_tokens,
                                }));
                            }
                        }
                    }

                    let interrupted = sess.cancel_flag.load(Ordering::SeqCst);
                    let exit_status = if interrupted {
                        kill_process_tree(&mut child).await;
                        None
                    } else {
                        match tokio::time::timeout(Duration::from_secs(3), child.wait()).await {
                            Ok(Ok(status)) => Some(status),
                            _ => {
                                kill_process_tree(&mut child).await;
                                None
                            }
                        }
                    };
                    let stderr_text = match stderr_handle {
                        Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                            .await
                            .ok()
                            .and_then(std::result::Result::ok)
                            .unwrap_or_default(),
                        None => String::new(),
                    };

                    // 此时单轮 CLI 子进程树已完全退出，安全释放 turn_gate 并清 busy 标志后再发终态事件
                    drop(turn_lock);
                    *sess.active_turn_id.lock().await = None;
                    sess.busy.store(false, Ordering::SeqCst);

                    if interrupted {
                        sess.hub.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                            turn_id: tid,
                            summary: None,
                            error: None,
                            interrupted: true,
                        }));
                    } else if exit_status.is_some_and(|st| st.success()) && last_error.is_none() {
                        sess.hub.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                            turn_id: tid,
                            summary: None,
                            error: None,
                            interrupted: false,
                        }));
                    } else {
                        let msg = if let Some(err) = last_error {
                            err
                        } else if !stderr_text.is_empty() {
                            format!("OpenCode 执行失败: {stderr_text}")
                        } else if let Some(code) = exit_status.and_then(|st| st.code()) {
                            format!("OpenCode 进程异常退出（exit code={code}）")
                        } else {
                            "OpenCode 进程异常退出".into()
                        };
                        sess.hub.emit(AgentEvent::TurnFailed(TurnTerminalEvent {
                            turn_id: tid,
                            summary: None,
                            error: Some(msg),
                            interrupted: false,
                        }));
                    }
                });

                Ok(WitResult::Ok(turn_id))
            }
        }
    }

    async fn steer_turn(
        &self,
        turn_id: String,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.steer_turn(turn_id, message, attachments).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持回合内 steering".into(),
            )),
        }
    }

    async fn interrupt_turn(&self, turn_id: String, force: bool) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.interrupt_turn(turn_id, force).await,
            OpenCodeTransport::OneShotCli(s) => {
                s.cancel_flag.store(true, Ordering::SeqCst);
                s.cancel_notify.notify_waiters();
                if force {
                    s.shutdown_cleanly(Some("force_interrupted".into())).await;
                }
                Ok(WitResult::Ok(()))
            }
        }
    }

    async fn respond_permission(
        &self,
        request_id: String,
        reply: PermissionReply,
    ) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.respond_permission(request_id, reply).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式未启用实时权限回调".into(),
            )),
        }
    }

    async fn respond_user_input(
        &self,
        request_id: String,
        answers_json: String,
    ) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.respond_user_input(request_id, answers_json).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持用户输入回调".into(),
            )),
        }
    }

    async fn update_options(&self, patch: OptionPatch) -> Result<WitResult<OptionUpdateOutcome, String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.update_options(patch).await,
            OpenCodeTransport::OneShotCli(s) => {
                if let Some(m) = patch
                    .model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    *s.model.lock().await = m.to_string();
                }
                if let Some(e) = patch
                    .reasoning_effort
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    *s.reasoning_effort.lock().await = Some(e.to_string());
                }
                Ok(WitResult::Ok(OptionUpdateOutcome::ApplyOnNextTurn))
            }
        }
    }

    async fn compact(&self, instructions: Option<String>) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.compact(instructions).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 当前不支持原生会话压缩".into(),
            )),
        }
    }

    async fn stop_subagent(&self, subagent_id: String) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.stop_subagent(subagent_id).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持子代理控制".into(),
            )),
        }
    }

    async fn health_check(&self) -> Result<SessionHealth> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.health_check().await,
            OpenCodeTransport::OneShotCli(s) => Ok(SessionHealth {
                alive: s.alive.load(Ordering::SeqCst) && !s.closing.load(Ordering::SeqCst),
                busy: s.busy.load(Ordering::SeqCst),
                has_active_background_work: false,
                pending_permission_count: 0,
            }),
        }
    }

    async fn close(&self) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.close().await,
            OpenCodeTransport::OneShotCli(s) => {
                s.shutdown_cleanly(Some("closed".into())).await;
                Ok(WitResult::Ok(()))
            }
        }
    }

    async fn on_release(&self) {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.on_release().await,
            OpenCodeTransport::OneShotCli(s) => {
                s.shutdown_cleanly(Some("released".into())).await;
            }
        }
    }
}

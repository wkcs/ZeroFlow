//! OpenCode v3 二进制指纹探测缓存、ACP 长驻热会话与旧版 `OneShotCli` 透明多轮包装器。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, Mutex, Notify};
use zf_contracts::model_catalog::SYNTHETIC_OPTION_PREFIX;
use zf_contracts::zeroflow_runtime::adapter::{AgentSession, AgentSessionResource};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, ForkRequest, ForkResult, OptionPatch, OptionUpdateOutcome,
    OptionValue, PermissionReply, QueueDeliveryMode, RewindRequest, RewindResult, SessionHealth,
    SessionOpenSpec, SideQuestionRequest, SideQuestionResult, TextChunkEvent, TokenUsage,
    TurnDiffEvent, TurnRequest, TurnTerminalEvent,
};
use zf_runtime_kit::acp_v3::{
    compose_turn_prompt, pump_event_receiver_to_typed_sender, AcpWarmConfig, AcpWarmSession,
    EventHub,
};
use zf_runtime_kit::acp_v3_native::{AcpCompactPolicy, AcpDialectHooks};
use zf_runtime_kit::probe_cache::{fingerprint_binary, ProbeCacheStore};
use zf_runtime_kit::proc::{configure_isolated_command, kill_process_tree, SemVer};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::Result;

use crate::{
    dedup_env_pairs, prepare_opencode_overlay, probe_acp_support, read_capped_and_drain,
    read_opencode_version, PreparedOpenCodeEnv,
};

/// 缓存在磁盘指纹缓存中的 OpenCode CLI 二进制探测结果（按路径 + 文件大小 + mtime 失效）。
#[derive(Debug, Clone)]
pub struct CachedBinaryProbe {
    pub cli_version_raw: Option<String>,
    pub semver: Option<SemVer>,
    pub supports_acp: bool,
}

const BINARY_PROBE_SCHEMA_VER: &str = "opencode-binary-probe-v1";

fn encode_cached_binary_probe(probe: &CachedBinaryProbe) -> serde_json::Value {
    serde_json::json!({
        "cli_version_raw": probe.cli_version_raw,
        "semver": probe.semver.map(|v| serde_json::json!([v.major, v.minor, v.patch])),
        "supports_acp": probe.supports_acp,
    })
}

fn decode_cached_binary_probe(val: &serde_json::Value) -> Option<CachedBinaryProbe> {
    let cli_version_raw = val
        .get("cli_version_raw")
        .and_then(serde_json::Value::as_str)
        .map(ToString::to_string)?;
    let semver = val
        .get("semver")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| {
            let major = arr.first()?.as_u64()?;
            let minor = arr.get(1)?.as_u64()?;
            let patch = arr.get(2)?.as_u64()?;
            Some(SemVer {
                major,
                minor,
                patch,
            })
        });
    let supports_acp = val
        .get("supports_acp")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    Some(CachedBinaryProbe {
        cli_version_raw: Some(cli_version_raw),
        semver,
        supports_acp,
    })
}

/// 剥离空白键与 ZeroFlow 合成 `__zf_*` UI 键，保留真实插件扩展选项并按大小写无关键去重。
fn sanitize_extra_options(items: &[OptionValue]) -> Vec<OptionValue> {
    let mut out: Vec<OptionValue> = Vec::with_capacity(items.len());
    for item in items {
        let id = item.id.trim();
        if id.is_empty() || id.starts_with(SYNTHETIC_OPTION_PREFIX) {
            continue;
        }
        let val = item.value.trim();
        out.retain(|existing| !existing.id.eq_ignore_ascii_case(id));
        if !val.is_empty() {
            out.push(OptionValue {
                id: id.to_string(),
                value: val.to_string(),
            });
        }
    }
    out
}

/// 合并会话级扩展选项与单轮覆写项（先 `trim()` 剥离 `__zf_*` 合成键，后者覆写前者）。
fn merge_extra_options(base: &[OptionValue], overrides: &[OptionValue]) -> Vec<OptionValue> {
    let mut merged = sanitize_extra_options(base);
    for item in overrides {
        let id = item.id.trim();
        if id.is_empty() || id.starts_with(SYNTHETIC_OPTION_PREFIX) {
            continue;
        }
        let val = item.value.trim();
        merged.retain(|existing| !existing.id.eq_ignore_ascii_case(id));
        if !val.is_empty() {
            merged.push(OptionValue {
                id: id.to_string(),
                value: val.to_string(),
            });
        }
    }
    merged
}

/// 复用共享 `zf_runtime_kit::probe_cache` 磁盘指纹缓存 `--version` 与 `acp --help` 探测结果，
/// 彻底消除每次 `open_session` 热路径重复冷启探针子进程的开销，并严禁负缓存失败结果。
pub async fn get_or_probe_opencode_binary(
    bin: &Path,
    env: &[(String, String)],
) -> CachedBinaryProbe {
    let store = ProbeCacheStore::default_store();
    let fp = fingerprint_binary(bin);
    // `--version` 与 `acp --help` 属二进制自身静态能力，不随会话级 OPENCODE_CONFIG_DIR 等 env 失效；
    // 命令探测 `probe_acp_commands` 仍独立按 env 摘要与 cwd 分桶。
    const SCOPE_KEY: &str = "binary-caps-v1";
    if let Some(ref key) = fp {
        if let Some(hit) = store
            .get_json(key, BINARY_PROBE_SCHEMA_VER, SCOPE_KEY)
            .and_then(|v| decode_cached_binary_probe(&v))
        {
            return hit;
        }
    }

    let ver_info = read_opencode_version(bin, env, Duration::from_secs(2), None).await;
    let (cli_version_raw, semver) = match ver_info {
        Some((raw, sv)) => (Some(raw), sv),
        None => (None, None),
    };
    let supports_acp = if cli_version_raw.is_some() {
        probe_acp_support(bin, env, Duration::from_secs(2)).await
    } else {
        false
    };

    let result = CachedBinaryProbe {
        cli_version_raw,
        semver,
        supports_acp,
    };

    if result.cli_version_raw.is_some() {
        if let Some(ref key) = fp {
            let encoded = encode_cached_binary_probe(&result);
            let _ = store.put_json(key, BINARY_PROBE_SCHEMA_VER, SCOPE_KEY, &encoded);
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
    extra_options: Mutex<Vec<OptionValue>>,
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
            extra_options: Mutex::new(sanitize_extra_options(&spec.extra_options)),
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
        if let Some(tid) = self.active_turn_id.lock().await.take() {
            self.hub.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                turn_id: tid,
                summary: None,
                error: None,
                interrupted: true,
            }));
        }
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
            dialect: AcpDialectHooks {
                compact_policy: AcpCompactPolicy::Disabled,
                fork_rpc_method: Some("session/fork"),
                ..AcpDialectHooks::default()
            },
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
                    if sess.cancel_flag.load(Ordering::SeqCst) || sess.closing.load(Ordering::SeqCst)
                    {
                        let should_emit = {
                            let mut active = sess.active_turn_id.lock().await;
                            if active.as_deref() == Some(tid.as_str()) {
                                *active = None;
                                true
                            } else {
                                false
                            }
                        };
                        if should_emit {
                            sess.busy.store(false, Ordering::SeqCst);
                            sess.hub.emit(AgentEvent::TurnCompleted(TurnTerminalEvent {
                                turn_id: tid,
                                summary: None,
                                error: None,
                                interrupted: true,
                            }));
                        }
                        drop(turn_lock);
                        return;
                    }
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
                    let effective_extra_options = {
                        let base_opts = sess.extra_options.lock().await.clone();
                        merge_extra_options(&base_opts, &turn.extra_options_override)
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
                    // 仅透传 OpenCode run CLI 已知的扩展参数（variant），严禁透传 __zf_* 合成键。
                    if let Some(variant) = effective_extra_options
                        .iter()
                        .find(|o| o.id.eq_ignore_ascii_case("variant"))
                        .map(|o| o.value.trim())
                        .filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("default"))
                    {
                        cmd.args(["--variant", variant]);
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

                    // 必须在释放 turn_gate 之前清活跃轮次并发射终态事件，防止 force=true 的 shutdown_cleanly 提前关闭 EventHub 吞没终态事件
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
                    drop(turn_lock);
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
                if !turn_id.is_empty() {
                    let active = s.active_turn_id.lock().await;
                    if active.as_deref() != Some(turn_id.as_str()) {
                        return Ok(WitResult::Ok(()));
                    }
                }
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
                    *s.reasoning_effort.lock().await =
                        (!e.eq_ignore_ascii_case("default")).then(|| e.to_string());
                } else if patch.clear_reasoning_effort {
                    *s.reasoning_effort.lock().await = None;
                }
                if !patch.extra_options.is_empty() {
                    let mut opts = s.extra_options.lock().await;
                    *opts = merge_extra_options(&opts, &patch.extra_options);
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

    async fn fork(&self, req: ForkRequest) -> Result<WitResult<ForkResult, String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.fork(req).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持原生会话分叉".into(),
            )),
        }
    }

    async fn rewind(&self, req: RewindRequest) -> Result<WitResult<RewindResult, String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.rewind(req).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持原生会话回退".into(),
            )),
        }
    }

    async fn enqueue_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.enqueue_followup(message, attachments).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持原生跟进队列".into(),
            )),
        }
    }

    async fn configure_queue(
        &self,
        steering_mode: Option<QueueDeliveryMode>,
        followup_mode: Option<QueueDeliveryMode>,
        clear: bool,
    ) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.configure_queue(steering_mode, followup_mode, clear).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持原生队列策略配置".into(),
            )),
        }
    }

    async fn set_auto_compaction(&self, enabled: bool) -> Result<WitResult<(), String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.set_auto_compaction(enabled).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持自动压缩开关".into(),
            )),
        }
    }

    async fn ask_side_question(
        &self,
        req: SideQuestionRequest,
    ) -> Result<WitResult<SideQuestionResult, String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.ask_side_question(req).await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持原生支线问答".into(),
            )),
        }
    }

    async fn get_session_diff(&self) -> Result<WitResult<Option<TurnDiffEvent>, String>> {
        match &self.inner {
            OpenCodeTransport::Acp(s) => s.get_session_diff().await,
            OpenCodeTransport::OneShotCli(_) => Ok(WitResult::Err(
                "OpenCode 旧版 CLI 回退模式不支持原生会话 Diff 查询".into(),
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

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::{InteractionMode, ToolPolicySpec};
    use zpf_sdk::InvokeOpts;

    #[cfg(unix)]
    #[tokio::test]
    async fn oneshot_cli_force_interrupt_still_emits_interrupted_turn_completed() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let fake_oc = tmp.path().join("opencode");
        std::fs::write(
            &fake_oc,
            r#"#!/usr/bin/env python3
import json, sys, time
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 0.1.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.exit(1)
if args and args[0] == "run":
    print(json.dumps({"sessionID": "oc-cli-int-1", "type": "ready"}), flush=True)
    time.sleep(30)
"#,
        )
        .unwrap();
        std::fs::set_permissions(&fake_oc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "test-model".into(),
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: Some(fake_oc.display().to_string()),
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

        let sess = open_opencode_session(spec, fake_oc).await.unwrap();
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();
        let tid = match sess
            .start_turn(
                TurnRequest {
                    prompt: "hang".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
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

        // 等待子进程输出 ready 行并触发 SessionBound，确保进程已启动且无固定 sleep
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::SessionBound(ref s) if s == "oc-cli-int-1") {
                break;
            }
        }

        // 陈旧 turn_id 的 force 中断不得影响当前活跃轮次
        let _ = sess
            .interrupt_turn("stale-turn-999".into(), true, InvokeOpts::default())
            .await
            .unwrap();
        let health_mid = sess.health_check(InvokeOpts::default()).await.unwrap();
        assert!(
            health_mid.alive && health_mid.busy,
            "OneShotCli 陈旧 turn_id 的强制中断不得杀死当前活跃轮次"
        );

        let _ = sess
            .interrupt_turn(tid.clone(), true, InvokeOpts::default())
            .await
            .unwrap();

        let mut saw_interrupted = false;
        let mut saw_ended = false;
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            match ev {
                AgentEvent::TurnCompleted(done) if done.turn_id == tid && done.interrupted => {
                    assert!(!saw_ended, "TurnCompleted(interrupted=true) 必须先于 SessionEnded");
                    saw_interrupted = true;
                }
                AgentEvent::SessionEnded(_) => {
                    saw_ended = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(
            saw_interrupted,
            "OneShotCli interrupt_turn(force=true) 绝不得吞没 TurnCompleted(interrupted=true)"
        );
        assert!(
            saw_ended,
            "OneShotCli interrupt_turn(force=true) 必须发出 SessionEnded"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn oneshot_cli_update_options_filters_default_reasoning_effort() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let args_log = tmp.path().join("oc-args.log");
        let fake_oc = tmp.path().join("opencode");
        std::fs::write(
            &fake_oc,
            format!(
                r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 0.1.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.exit(1)
if args and args[0] == "run":
    with open({log:?}, "a") as f:
        f.write(json.dumps(args) + "\n")
    print(json.dumps({{"sessionID": "oc-cli-eff-1", "type": "ready"}}), flush=True)
"#,
                log = args_log.display().to_string()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_oc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "test-model".into(),
            reasoning_effort: None,
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![],
            binary_path: Some(fake_oc.display().to_string()),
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
        let sess = open_opencode_session(spec, fake_oc).await.unwrap();
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();

        let _ = sess
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: Some("high".into()),
                    clear_reasoning_effort: false,
                    permission_mode: None,
                    interaction_mode: None,
                    extra_options: vec![],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        let tid1 = match sess
            .start_turn(
                TurnRequest {
                    prompt: "t1".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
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
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid1) {
                break;
            }
        }

        let _ = sess
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: Some("default".into()),
                    clear_reasoning_effort: false,
                    permission_mode: None,
                    interaction_mode: None,
                    extra_options: vec![],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        let tid2 = match sess
            .start_turn(
                TurnRequest {
                    prompt: "t2".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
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
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid2) {
                break;
            }
        }
        let _ = sess.close(InvokeOpts::default()).await.unwrap();

        let lines: Vec<Vec<String>> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains(&"test-model#high".to_string()));
        assert!(
            lines[1].contains(&"test-model".to_string())
                && !lines[1].iter().any(|a| a.contains('#')),
            "update_options 传入 default 后不得拼接 #default 或残留旧 effort: {:?}",
            lines[1]
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn opencode_oneshot_handles_clear_reasoning_effort() {
        use std::os::unix::fs::PermissionsExt;
        use zf_contracts::zeroflow_runtime::types::OptionValue;

        let tmp = tempfile::tempdir().unwrap();
        let args_log = tmp.path().join("oc-clear-args.log");
        let fake_oc = tmp.path().join("opencode-clear");
        std::fs::write(
            &fake_oc,
            format!(
                r#"#!/usr/bin/env python3
import json, sys
args = sys.argv[1:]
if args == ["--version"]:
    print("opencode 0.1.0")
    sys.exit(0)
if args == ["acp", "--help"]:
    sys.exit(1)
if args and args[0] == "run":
    with open({log:?}, "a") as f:
        f.write(json.dumps(args) + "\n")
    print(json.dumps({{"sessionID": "oc-cli-clear-1", "type": "ready"}}), flush=True)
"#,
                log = args_log.display().to_string()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_oc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let spec = SessionOpenSpec {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().join("stage").display().to_string(),
            model: "test-model".into(),
            reasoning_effort: Some("high".into()),
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: vec![
                OptionValue { id: " __zf_speed ".into(), value: "fast".into() },
                OptionValue { id: "variant".into(), value: "deep".into() },
            ],
            binary_path: Some(fake_oc.display().to_string()),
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
        let sess = open_opencode_session(spec, fake_oc).await.unwrap();
        let mut rx = sess.events(InvokeOpts::default()).await.unwrap();

        let tid1 = match sess
            .start_turn(
                TurnRequest {
                    prompt: "first".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: Vec::new(),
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
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid1) {
                break;
            }
        }

        let _ = sess
            .update_options(
                OptionPatch {
                    model: None,
                    reasoning_effort: None,
                    clear_reasoning_effort: true,
                    permission_mode: None,
                    interaction_mode: None,
                    extra_options: vec![],
                },
                InvokeOpts::default(),
            )
            .await
            .unwrap();
        let tid2 = match sess
            .start_turn(
                TurnRequest {
                    prompt: "second".into(),
                    attachments: vec![],
                    model_override: None,
                    reasoning_effort_override: None,
                    permission_mode_override: None,
                    interaction_mode_override: None,
                    extra_options_override: vec![
                        OptionValue { id: "__zf_context_tier".into(), value: "1m".into() },
                        OptionValue { id: "variant".into(), value: "concise".into() },
                    ],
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
        while let Some(Ok(ev)) = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
        {
            if matches!(ev, AgentEvent::TurnCompleted(done) if done.turn_id == tid2) {
                break;
            }
        }
        let _ = sess.close(InvokeOpts::default()).await.unwrap();

        let lines: Vec<Vec<String>> = std::fs::read_to_string(&args_log)
            .unwrap()
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains(&"test-model#high".to_string()));
        assert!(lines[0].windows(2).any(|w| w == ["--variant", "deep"]), "首轮应透传 variant=deep: {:?}", lines[0]);
        assert!(!lines[0].iter().any(|a| a.contains("__zf_")), "合成选项绝不得透传: {:?}", lines[0]);
        assert!(
            lines[1].contains(&"test-model".to_string())
                && !lines[1].iter().any(|a| a.contains('#')),
            "clear_reasoning_effort=true 后不得残留旧 effort: {:?}",
            lines[1]
        );
        assert!(
            lines[1].windows(2).any(|w| w == ["--variant", "concise"]),
            "extra_options_override 应覆写 variant=concise: {:?}",
            lines[1]
        );
        assert!(!lines[1].iter().any(|a| a.contains("__zf_")), "合成选项绝不得透传: {:?}", lines[1]);
    }
}

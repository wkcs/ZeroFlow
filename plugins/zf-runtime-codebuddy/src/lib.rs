//! Tencent CodeBuddy CLI Runtime 适配器（`codebuddy -p --output-format stream-json --input-format stream-json`）。

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, RuntimeCapability,
    RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TokenUsage, TransportMode,
};
use zf_runtime_kit::acp::probe_acp_catalog;
use zf_runtime_kit::materialize::{
    merge_settings_json_with_command_hooks, render_standard_mcp_servers_json,
};
use zf_runtime_kit::overlay::{OverlayGuard, OverlayOptions};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary, kill_process_tree, read_cli_version_raw,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

const CODEBUDDY_BIN_CANDIDATES: &[&str] = &["codebuddy"];

/// 生成诚实的 CodeBuddy 运行时能力声明（已通过受管 `CODEBUDDY_CONFIG_DIR` Overlay 注入原生 Hook）。
pub fn codebuddy_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::NativeStream,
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
    std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
        .map(|h| PathBuf::from(h).join(".codebuddy"))
}

struct FallbackStageGuard(Option<PathBuf>);

impl Drop for FallbackStageGuard {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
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
fn build_codebuddy_user_line(prompt: &str, attachments: &[AttachmentItem]) -> Vec<u8> {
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

struct PreparedCodeBuddyLaunch {
    _overlay: OverlayGuard,
    args: Vec<String>,
    env: Vec<(String, String)>,
    stdin_bytes: Vec<u8>,
    _fallback_stage: FallbackStageGuard,
}

fn prepare_codebuddy_launch(
    req: &ExecRequest,
) -> std::result::Result<PreparedCodeBuddyLaunch, String> {
    let raw_stage = req.stage_dir.trim();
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

    let mut args = vec![
        "-p".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--input-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--permission-mode".to_string(),
        "bypassPermissions".to_string(),
        // CodeBuddy 的 --disallowedTools 为 variadic 参数，必须逐项传递；
        // 禁用交互阻塞工具避免无头会话永久挂起
        "--disallowedTools".to_string(),
        "AskUserQuestion".to_string(),
        "EnterPlanMode".to_string(),
        "ExitPlanMode".to_string(),
    ];

    for t in &req.tool_policy.disallowed_tools {
        let trimmed = t.trim();
        if !trimmed.is_empty() && !args.iter().any(|existing| existing == trimmed) {
            args.push(trimmed.to_string());
        }
    }

    if !req.model.trim().is_empty() && req.model != "default" {
        args.push("--model".to_string());
        args.push(req.model.trim().to_string());
    }
    if let Some(eff) = req
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
    {
        args.push("--effort".to_string());
        args.push(eff.to_string());
    }
    if !req.system_prompt.trim().is_empty() {
        args.push("--append-system-prompt".to_string());
        args.push(req.system_prompt.clone());
    }
    if let Some(rsid) = req
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--resume".to_string());
        args.push(rsid.to_string());
    }

    // 写入托管 MCP 配置（不传 --strict-mcp-config，保留用户级与项目级已有 MCP 配置）
    if !req.mcp_servers.is_empty() {
        let mcp_json = render_standard_mcp_servers_json(&req.mcp_servers);
        let mcp_path = stage_dir.join("codebuddy-mcp.json");
        let serialized = serde_json::to_string_pretty(&mcp_json)
            .map_err(|e| format!("序列化 CodeBuddy MCP 配置失败: {e}"))?;
        write_stage_file_0600(&mcp_path, serialized.as_bytes())?;
        args.push("--mcp-config".to_string());
        args.push(mcp_path.display().to_string());
    }

    // 挂载 Skill 根目录与工作区外附件父目录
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
    for arg in &req.extra_args {
        let trimmed = arg.trim();
        if !trimmed.is_empty() {
            args.push(trimmed.to_string());
        }
    }

    // 准备受管 CODEBUDDY_CONFIG_DIR Overlay：只读继承用户认证/插件，合并写入受管 hooks 到 settings.json
    let source_dir = resolve_user_codebuddy_dir(&req.env);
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
        merge_settings_json_with_command_hooks(user_settings_raw.as_deref(), &req.hooks);
    let merged_bytes = serde_json::to_vec_pretty(&merged_settings)
        .map_err(|e| format!("序列化 CodeBuddy Overlay settings.json 失败: {e}"))?;
    overlay
        .write_atomic_0600("settings.json", &merged_bytes)
        .map_err(|e| format!("写入 CodeBuddy Overlay settings.json 失败: {e}"))?;

    let mut env = dedup_env_pairs(&req.env);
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
    let zf_bin = req.tool_policy.zf_bin_path.trim();
    if !zf_bin.is_empty()
        && !env
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("ZF_BIN") && !v.trim().is_empty())
    {
        upsert_env_case_insensitive(&mut env, "ZF_BIN".into(), zf_bin.to_string());
    }
    if !req.tool_policy.allow_shell {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "0".into());
    } else if !env
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("ZF_ALLOW_SHELL") && !v.trim().is_empty())
    {
        upsert_env_case_insensitive(&mut env, "ZF_ALLOW_SHELL".into(), "1".into());
    }

    let stdin_bytes = build_codebuddy_user_line(&req.prompt, &req.attachments);
    Ok(PreparedCodeBuddyLaunch {
        _overlay: overlay,
        args,
        env,
        stdin_bytes,
        _fallback_stage: fallback_guard,
    })
}

struct CodeBuddyTurnState {
    stdin: Option<tokio::process::ChildStdin>,
    pending_turns: usize,
    closed: bool,
}

struct CodeBuddySession {
    req: ExecRequest,
    binary: PathBuf,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    turn_state: Arc<Mutex<CodeBuddyTurnState>>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl CodeBuddySession {
    fn new(req: ExecRequest, binary: PathBuf) -> Self {
        Self {
            req,
            binary,
            child: Arc::new(Mutex::new(None)),
            turn_state: Arc::new(Mutex::new(CodeBuddyTurnState {
                stdin: None,
                pending_turns: 0,
                closed: false,
            })),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
        }
    }

    async fn close_and_kill(&self) {
        {
            let mut st = self.turn_state.lock().await;
            st.closed = true;
            st.stdin = None;
        }
        if let Some(mut c) = self.child.lock().await.take() {
            kill_process_tree(&mut c).await;
        }
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for CodeBuddySession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            let _ = out.end();
            return Ok(());
        }

        let launch = match prepare_codebuddy_launch(&self.req) {
            Ok(l) => l,
            Err(err) => {
                let _ = out.send(&AgentEvent::Failed(err)).await;
                let _ = out.end();
                return Ok(());
            }
        };

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args(&launch.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &launch.env {
            cmd.env(k, v);
        }

        let mut spawned = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `codebuddy` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        let Some(mut stdin) = spawned.stdin.take() else {
            kill_process_tree(&mut spawned).await;
            let _ = out
                .send(&AgentEvent::Failed("codebuddy stdin 管道不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };
        if let Err(e) = stdin.write_all(&launch.stdin_bytes).await {
            kill_process_tree(&mut spawned).await;
            let _ = out
                .send(&AgentEvent::Failed(format!("写入 CodeBuddy stdin 失败: {e}")))
                .await;
            let _ = out.end();
            return Ok(());
        }
        let _ = stdin.flush().await;
        {
            let mut st = self.turn_state.lock().await;
            st.stdin = Some(stdin);
            st.pending_turns = 1;
            st.closed = false;
        }

        let Some(stdout) = spawned.stdout.take() else {
            self.close_and_kill().await;
            let _ = out
                .send(&AgentEvent::Failed("codebuddy stdout 管道不可用".into()))
                .await;
            let _ = out.end();
            return Ok(());
        };
        let stderr_handle = spawned.stderr.take().map(|mut err| {
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                while let Ok(n) = err.read(&mut chunk).await {
                    if n == 0 {
                        break;
                    }
                    if buf.len() < 16_384 {
                        let remain = 16_384 - buf.len();
                        buf.extend_from_slice(&chunk[..n.min(remain)]);
                    }
                }
                String::from_utf8_lossy(&buf).trim().to_string()
            })
        });
        *self.child.lock().await = Some(spawned);

        let mut lines = BufReader::new(stdout).lines();
        let mut completed_sent = false;
        let mut last_error: Option<String> = None;
        let mut streamed_text_in_turn = false;
        let mut streamed_thinking_in_turn = false;

        loop {
            let cancel_notified = self.cancel_notify.notified();
            tokio::pin!(cancel_notified);
            cancel_notified.as_mut().enable();
            if self.cancelled.load(Ordering::SeqCst) {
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
            let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
                continue;
            };
            if let Some(sid) = v.get("session_id").and_then(Value::as_str) {
                let _ = out.send(&AgentEvent::SessionBound(sid.to_string())).await;
            }

            let ev_type = v.get("type").and_then(Value::as_str).unwrap_or("");
            if ev_type == "control_request" {
                // 自动放行无头模式下的 control_request 权限询问，防止子进程阻塞
                if let Some(req_id) = v.get("request_id").and_then(Value::as_str) {
                    let reply = json!({
                        "type": "control_response",
                        "response": {
                            "subtype": "success",
                            "request_id": req_id,
                            "response": { "behavior": "allow" }
                        }
                    });
                    let mut st = self.turn_state.lock().await;
                    if let Some(w) = st.stdin.as_mut() {
                        if let Ok(mut buf) = serde_json::to_vec(&reply) {
                            buf.push(b'\n');
                            let _ = w.write_all(&buf).await;
                            let _ = w.flush().await;
                        }
                    }
                }
                continue;
            }

            if ev_type == "error" {
                let err_msg = v
                    .pointer("/error/message")
                    .or_else(|| v.get("message"))
                    .or_else(|| v.get("error"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| trimmed.to_string());
                last_error = Some(err_msg.clone());
                let _ = out.send(&AgentEvent::Failed(err_msg)).await;
                completed_sent = true;
                break;
            }

            if ev_type == "stream_event" {
                if let Some(ev) = v.get("event") {
                    let inner = ev.get("type").and_then(Value::as_str).unwrap_or("");
                    if inner == "message_start" {
                        streamed_text_in_turn = false;
                        streamed_thinking_in_turn = false;
                    } else if inner == "content_block_delta" {
                        if let Some(delta) = ev.get("delta") {
                            match delta.get("type").and_then(Value::as_str) {
                                Some("text_delta") => {
                                    if let Some(txt) = delta.get("text").and_then(Value::as_str) {
                                        if !txt.is_empty() {
                                            streamed_text_in_turn = true;
                                            let _ = out
                                                .send(&AgentEvent::TextDelta(txt.to_string()))
                                                .await;
                                        }
                                    }
                                }
                                Some("thinking_delta") => {
                                    if let Some(th) = delta.get("thinking").and_then(Value::as_str)
                                    {
                                        if !th.is_empty() {
                                            streamed_thinking_in_turn = true;
                                            let _ = out
                                                .send(&AgentEvent::ThinkingDelta(th.to_string()))
                                                .await;
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                continue;
            }

            if matches!(ev_type, "user" | "assistant") {
                for ev in parse_codebuddy_message_events(
                    ev_type,
                    &v,
                    &mut streamed_text_in_turn,
                    &mut streamed_thinking_in_turn,
                ) {
                    let _ = out.send(&ev).await;
                }
                continue;
            }

            if ev_type == "result" {
                if let Some(u) = v.get("usage") {
                    let _ = out
                        .send(&AgentEvent::Usage(TokenUsage {
                            input_tokens: u
                                .get("input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            output_tokens: u
                                .get("output_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                            cache_read_tokens: u
                                .get("cache_read_input_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                        }))
                        .await;
                }
                let is_err = v.get("is_error").and_then(Value::as_bool).unwrap_or(false)
                    || v.get("subtype")
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.starts_with("error"));
                let summary = v
                    .get("result")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                if is_err {
                    let msg = summary.unwrap_or_else(|| "CodeBuddy 执行返回错误".into());
                    last_error = Some(msg.clone());
                    let _ = out.send(&AgentEvent::Failed(msg)).await;
                    completed_sent = true;
                    break;
                } else {
                    let done = {
                        let mut st = self.turn_state.lock().await;
                        st.pending_turns = st.pending_turns.saturating_sub(1);
                        if st.pending_turns == 0 {
                            st.closed = true;
                            st.stdin = None;
                            true
                        } else {
                            false
                        }
                    };
                    if done {
                        let _ = out.send(&AgentEvent::Completed(summary)).await;
                        completed_sent = true;
                        break;
                    }
                }
            }
        }

        self.close_and_kill().await;
        let stderr_text = match stderr_handle {
            Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or_default(),
            None => String::new(),
        };

        if !completed_sent && !self.cancelled.load(Ordering::SeqCst) {
            let msg = last_error.unwrap_or_else(|| {
                if !stderr_text.is_empty() {
                    format!("CodeBuddy 执行失败: {stderr_text}")
                } else {
                    "CodeBuddy 会话提前结束".into()
                }
            });
            let _ = out.send(&AgentEvent::Failed(msg)).await;
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        message: String,
        attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        let mut st = self.turn_state.lock().await;
        if st.closed {
            return Ok(WitResult::Err("CodeBuddy 会话已关闭".into()));
        }
        let Some(stdin) = st.stdin.as_mut() else {
            return Ok(WitResult::Err("CodeBuddy stdin 不可用".into()));
        };
        let bytes = build_codebuddy_user_line(&message, &attachments);
        if let Err(e) = stdin.write_all(&bytes).await {
            return Ok(WitResult::Err(format!("写入 CodeBuddy 续话失败: {e}")));
        }
        let _ = stdin.flush().await;
        st.pending_turns += 1;
        Ok(WitResult::Ok(()))
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.close_and_kill().await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.close_and_kill().await;
    }
}

struct CodeBuddyRuntimeImpl;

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
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(3)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let (models, supports_effort) = if online {
            let b = bin.as_deref().unwrap();
            match probe_acp_catalog(b, &["--acp"], &env_pairs, Duration::from_secs(10)).await {
                Some(cat) => (cat.models, cat.supports_reasoning_effort || true),
                None => (Vec::new(), true),
            }
        } else {
            (Vec::new(), true)
        };

        Ok(RuntimeInfo {
            id: "codebuddy".into(),
            display_name: "CodeBuddy CLI".into(),
            cli_version,
            binary_path: bin.map(|p| p.display().to_string()),
            online,
            authenticated: online,
            account_label: None,
            status_message: Some(if online {
                format!("在线就绪（stream-json）· 已发现 {} 个模型", models.len())
            } else {
                "未检测到 codebuddy CLI".into()
            }),
            capabilities: codebuddy_capabilities(supports_effort),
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
            find_binary(req.binary_path.as_deref(), CODEBUDDY_BIN_CANDIDATES, &env_pairs)
        else {
            return Ok(WitResult::Err("未在本机 PATH 中找到 `codebuddy` CLI".into()));
        };
        Ok(WitResult::Ok(AgentSession::local(CodeBuddySession::new(
            req, binary,
        ))))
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

#[cfg(test)]
mod tests {
    use super::*;
    use zf_contracts::zeroflow_runtime::types::ToolPolicySpec;

    #[test]
    fn codebuddy_launch_uses_variadic_disallowed_tools_and_no_strict_mcp() {
        let tmp = tempfile::tempdir().unwrap();
        let req = ExecRequest {
            cwd: tmp.path().display().to_string(),
            stage_dir: tmp.path().display().to_string(),
            model: "claude-sonnet-4.6".into(),
            reasoning_effort: Some("high".into()),
            binary_path: None,
            extra_args: vec![],
            system_prompt: "Be helpful".into(),
            prompt: "hi".into(),
            attachments: vec![],
            env: vec![],
            mcp_servers: vec![],
            hooks: vec![],
            skill_roots: vec![],
            tool_policy: ToolPolicySpec {
                allow_shell: true,
                allow_file_write: true,
                allowed_tools: vec![],
                disallowed_tools: vec!["WebFetch".into()],
                zf_bin_path: String::new(),
            },
            resume_session_id: None,
        };
        let launch = prepare_codebuddy_launch(&req).unwrap();
        assert!(launch.args.contains(&"AskUserQuestion".to_string()));
        assert!(launch.args.contains(&"EnterPlanMode".to_string()));
        assert!(launch.args.contains(&"ExitPlanMode".to_string()));
        assert!(launch.args.contains(&"WebFetch".to_string()));
        assert!(!launch.args.contains(&"--strict-mcp-config".to_string()));
        assert!(launch
            .env
            .iter()
            .any(|(k, v)| k == "CODEBUDDY_CODE_DISABLE_BACKGROUND_TASKS" && v == "1"));
    }

    #[test]
    fn extract_tool_result_text_decodes_text_blocks_and_fallbacks() {
        let blocks = json!([
            { "type": "text", "text": "a\nb" },
            { "type": "text", "text": "c" }
        ]);
        assert_eq!(extract_tool_result_text(Some(&blocks)), "a\nb\nc");

        let mixed = json!([
            { "type": "text", "text": "header" },
            { "type": "image", "source": { "type": "base64" } }
        ]);
        assert_eq!(extract_tool_result_text(Some(&mixed)), "header\n[image]");

        let obj = json!({ "text": "single" });
        assert_eq!(extract_tool_result_text(Some(&obj)), "single");
        assert_eq!(extract_tool_result_text(Some(&json!("raw"))), "raw");
        assert_eq!(extract_tool_result_text(None), "");
    }

    #[test]
    fn user_event_text_is_not_emitted_as_agent_text() {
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
                    { "type": "text", "text": "Base directory for this skill: /tmp/SKILL.md" },
                    { "type": "thinking", "thinking": "不应泄露" }
                ]
            }
        });
        let evs = parse_codebuddy_message_events(
            "user",
            &v,
            &mut streamed_text,
            &mut streamed_thinking,
        );
        assert_eq!(evs.len(), 1);
        assert!(matches!(
            &evs[0],
            AgentEvent::ToolFinished((id, false, out)) if id == "skill-1" && out == "Launching skill: demo"
        ));
    }
}

/// 解析 CodeBuddy `user` 与 `assistant` stream-json 事件：
/// `user` 仅发射 `tool_result` 对应的 `ToolFinished`，防止 Skill meta 文本等注入内容误显示为 Agent 消息。
fn parse_codebuddy_message_events(
    ev_type: &str,
    v: &Value,
    streamed_text_in_turn: &mut bool,
    streamed_thinking_in_turn: &mut bool,
) -> Vec<AgentEvent> {
    let mut events = Vec::new();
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
                events.push(AgentEvent::ToolFinished((cid, is_err, output_txt)));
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
                            events.push(AgentEvent::TextDelta(txt.to_string()));
                        }
                    }
                }
                Some("thinking") => {
                    if !*streamed_thinking_in_turn {
                        if let Some(th) = block.get("thinking").and_then(Value::as_str) {
                            events.push(AgentEvent::ThinkingDelta(th.to_string()));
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
                    events.push(AgentEvent::ToolStarted((cid, format!("{name}:{input}"))));
                }
                _ => {}
            }
        }
        *streamed_text_in_turn = false;
        *streamed_thinking_in_turn = false;
    }

    events
}

/// 将 CodeBuddy tool_result 的 content 字段（字符串或内容块数组）解码为可读纯文本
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
                    Some("text") => item.get("text").and_then(Value::as_str).map(ToString::to_string),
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

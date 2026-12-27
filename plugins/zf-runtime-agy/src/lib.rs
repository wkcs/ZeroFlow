//! Google Antigravity (`agy`) CLI Runtime 适配器（`agy -p --output-format stream-json`）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{Mutex, Notify};
use zf_contracts::zeroflow_runtime::adapter::{
    self, Adapter, AdapterServer, AgentSession, AgentSessionResource,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, AttachmentItem, EnvPair, ExecRequest, HookCapabilities, ModelDescriptor,
    RuntimeCapability, RuntimeInfo, SkillDeliveryMode, SlashCommandDescriptor, TokenUsage,
    TransportMode,
};
use zf_runtime_kit::proc::{
    configure_isolated_command, find_binary, kill_process_tree, read_cli_version_raw,
    run_isolated_probe_command,
};
use zpf_codec::WitResult;
use zpf_sdk::contract::TypedSender;
use zpf_sdk::prelude::*;

const AGY_BIN_CANDIDATES: &[&str] = &["agy"];

/// 生成诚实的 Antigravity (`agy`) 运行时能力声明。
pub fn agy_capabilities(supports_reasoning_effort: bool) -> RuntimeCapability {
    RuntimeCapability {
        transport: TransportMode::NativeStream,
        supports_resume: true,
        supports_followup: false,
        supports_mcp: false,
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

fn dedup_env_pairs(pairs: &[EnvPair]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(pairs.len());
    for kv in pairs {
        upsert_env_case_insensitive(&mut out, kv.key.clone(), kv.value.clone());
    }
    out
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

/// 构造 `agy` 非交互流式执行参数。
pub fn build_agy_args(req: &ExecRequest) -> Vec<String> {
    let mut prompt = String::new();
    if !req.system_prompt.trim().is_empty() {
        prompt.push_str("[System Instructions]\n");
        prompt.push_str(req.system_prompt.trim());
        prompt.push_str("\n\n[User Task]\n");
    }
    prompt.push_str(&req.prompt);
    if !req.attachments.is_empty() {
        prompt.push_str("\n\n[Attached Files]");
        for att in &req.attachments {
            prompt.push_str(&format!("\n- {} ({})", att.name, att.path));
        }
    }

    let mut args = vec![
        "-p".to_string(),
        prompt,
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--print-timeout".to_string(),
        "24h".to_string(),
    ];

    if req.tool_policy.allow_shell && req.tool_policy.allow_file_write {
        args.push("--dangerously-skip-permissions".to_string());
    } else if req.tool_policy.allow_file_write {
        args.push("--mode".to_string());
        args.push("accept-edits".to_string());
    } else {
        args.push("--mode".to_string());
        args.push("plan".to_string());
    }
    if !req.tool_policy.allow_shell {
        args.push("--sandbox".to_string());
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
    if let Some(rsid) = req
        .resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--conversation".to_string());
        args.push(rsid.to_string());
    }

    // 挂载工作目录与额外 Skill/附件目录
    let mut added_dirs = Vec::new();
    let cwd_trimmed = req.cwd.trim();
    if !cwd_trimmed.is_empty() {
        added_dirs.push(cwd_trimmed.to_string());
        args.push("--add-dir".to_string());
        args.push(cwd_trimmed.to_string());
    }
    for sr in &req.skill_roots {
        let dir = sr.root_dir.trim();
        if !dir.is_empty() && !added_dirs.iter().any(|d| d == dir) {
            added_dirs.push(dir.to_string());
            args.push("--add-dir".to_string());
            args.push(dir.to_string());
        }
    }
    for att in &req.attachments {
        if let Some(parent) = Path::new(&att.path).parent() {
            let p = parent.display().to_string();
            if !p.is_empty() && !added_dirs.iter().any(|d| d == &p) {
                added_dirs.push(p.clone());
                args.push("--add-dir".to_string());
                args.push(p);
            }
        }
    }

    let blocked = [
        "-p",
        "--print",
        "--prompt",
        "-i",
        "--prompt-interactive",
        "--output-format",
        "--print-timeout",
        "--conversation",
        "--model",
        "--effort",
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
            if trimmed != "-i" && trimmed != "--prompt-interactive" {
                skip_next = true;
            }
            continue;
        }
        args.push(trimmed.to_string());
    }

    args
}

struct AgyToolState {
    name: String,
    done: bool,
}

struct AgySession {
    req: ExecRequest,
    binary: PathBuf,
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    cancelled: Arc<AtomicBool>,
    cancel_notify: Arc<Notify>,
}

impl AgySession {
    fn new(req: ExecRequest, binary: PathBuf) -> Self {
        Self {
            req,
            binary,
            child: Arc::new(Mutex::new(None)),
            cancelled: Arc::new(AtomicBool::new(false)),
            cancel_notify: Arc::new(Notify::new()),
        }
    }

    async fn kill_child(&self) {
        if let Some(mut c) = self.child.lock().await.take() {
            kill_process_tree(&mut c).await;
        }
    }
}

#[zpf_sdk::async_trait]
impl AgentSessionResource for AgySession {
    async fn events(&self, out: TypedSender<AgentEvent>) -> Result<()> {
        if self.cancelled.load(Ordering::SeqCst) {
            let _ = out.end();
            return Ok(());
        }

        let args = build_agy_args(&self.req);
        let mut env = dedup_env_pairs(&self.req.env);
        upsert_env_case_insensitive(&mut env, "ZF_RUNTIME".into(), "agy".into());

        let mut cmd = Command::new(&self.binary);
        cmd.current_dir(&self.req.cwd)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_isolated_command(&mut cmd);
        for (k, v) in &env {
            cmd.env(k, v);
        }

        let mut spawned = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = out
                    .send(&AgentEvent::Failed(format!("启动 `agy` 失败: {e}")))
                    .await;
                let _ = out.end();
                return Ok(());
            }
        };

        let Some(stdout) = spawned.stdout.take() else {
            kill_process_tree(&mut spawned).await;
            let _ = out
                .send(&AgentEvent::Failed("agy stdout 管道不可用".into()))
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
        let mut bound_session: Option<String> = None;
        let mut tool_states: HashMap<i64, AgyToolState> = HashMap::new();
        let mut streamed_any_text = false;
        let mut terminal_sent = false;
        let mut last_error: Option<String> = None;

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
                // 旧版或纯文本输出兜底
                streamed_any_text = true;
                let _ = out.send(&AgentEvent::TextDelta(format!("{line}\n"))).await;
                continue;
            };

            let ev_name = v.get("event").and_then(Value::as_str).unwrap_or("");
            if let Some(cid) = v
                .get("conversation_id")
                .or_else(|| v.pointer("/step_update/conversation_id"))
                .or_else(|| v.pointer("/result/conversation_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if bound_session.as_deref() != Some(cid) {
                    bound_session = Some(cid.to_string());
                    let _ = out.send(&AgentEvent::SessionBound(cid.to_string())).await;
                }
            }

            match ev_name {
                "step_update" => {
                    let Some(step) = v.get("step_update") else {
                        continue;
                    };
                    let step_type = step.get("step_type").and_then(Value::as_str).unwrap_or("");
                    let state = step.get("state").and_then(Value::as_str).unwrap_or("");

                    if step_type == "agent_response" {
                        if let Some(delta) = step.get("text_delta").and_then(Value::as_str) {
                            if !delta.is_empty() {
                                streamed_any_text = true;
                                let _ = out.send(&AgentEvent::TextDelta(delta.to_string())).await;
                            }
                        }
                    } else if step_type == "thinking" {
                        if let Some(delta) = step.get("text_delta").and_then(Value::as_str) {
                            if !delta.is_empty() {
                                let _ = out
                                    .send(&AgentEvent::ThinkingDelta(delta.to_string()))
                                    .await;
                            }
                        }
                    } else if step_type == "tool" {
                        if let Some(idx) = step.get("step_index").and_then(Value::as_i64) {
                            let call_id = format!("agy-step-{idx}");
                            let is_active = state.eq_ignore_ascii_case("active");
                            let is_done = state.eq_ignore_ascii_case("done");
                            let entry = tool_states.entry(idx).or_insert_with(|| AgyToolState {
                                name: String::new(),
                                done: false,
                            });
                            if !entry.done {
                                if entry.name.is_empty() && (is_active || is_done) {
                                    let name = step
                                        .get("tool_name")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .or_else(|| {
                                            step.pointer("/tool_info/name")
                                                .and_then(Value::as_str)
                                                .filter(|s| !s.is_empty())
                                        })
                                        .unwrap_or("");
                                    if !name.is_empty() {
                                        entry.name = name.to_string();
                                        let params = step
                                            .pointer("/tool_info/parameters")
                                            .map(|p| p.to_string())
                                            .unwrap_or_else(|| "{}".into());
                                        let _ = out
                                            .send(&AgentEvent::ToolStarted((
                                                call_id.clone(),
                                                format!("{name}:{params}"),
                                            )))
                                            .await;
                                    }
                                }
                                if is_done && !entry.name.is_empty() {
                                    let has_err = step
                                        .pointer("/tool_info/error")
                                        .is_some_and(|e| !e.is_null());
                                    let output_txt = match step.pointer("/tool_info/output") {
                                        Some(Value::String(s)) => s.clone(),
                                        Some(other) if !other.is_null() => other.to_string(),
                                        _ => String::new(),
                                    };
                                    let final_out = if has_err {
                                        let err_msg = step
                                            .pointer("/tool_info/error/message")
                                            .and_then(Value::as_str)
                                            .unwrap_or("tool error");
                                        if output_txt.is_empty() {
                                            err_msg.to_string()
                                        } else {
                                            format!("{err_msg}\n{output_txt}")
                                        }
                                    } else {
                                        output_txt
                                    };
                                    let _ = out
                                        .send(&AgentEvent::ToolFinished((
                                            call_id, has_err, final_out,
                                        )))
                                        .await;
                                    entry.done = true;
                                }
                            }
                        }
                    }

                    if state.eq_ignore_ascii_case("done") {
                        if let Some(u) = step.get("usage") {
                            let input_tokens =
                                u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                            let output_tokens =
                                u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                            let cache_read_tokens = u
                                .get("cache_read_tokens")
                                .and_then(Value::as_u64)
                                .unwrap_or(0);
                            if input_tokens > 0 || output_tokens > 0 || cache_read_tokens > 0 {
                                let _ = out
                                    .send(&AgentEvent::Usage(TokenUsage {
                                        input_tokens,
                                        output_tokens,
                                        cache_read_tokens,
                                    }))
                                    .await;
                            }
                        }
                    }
                }
                "result" => {
                    let Some(res) = v.get("result") else {
                        continue;
                    };
                    if let Some(u) = res.get("usage") {
                        let input_tokens =
                            u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                        let output_tokens =
                            u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                        let cache_read_tokens = u
                            .get("cache_read_tokens")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        if input_tokens > 0 || output_tokens > 0 || cache_read_tokens > 0 {
                            let _ = out
                                .send(&AgentEvent::Usage(TokenUsage {
                                    input_tokens,
                                    output_tokens,
                                    cache_read_tokens,
                                }))
                                .await;
                        }
                    }
                    let status = res
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim()
                        .to_ascii_uppercase();
                    let response = res
                        .get("response")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let error = res
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string);

                    let ok_status = status.is_empty() || status == "SUCCESS" || status == "COMPLETED";
                    if ok_status {
                        if !streamed_any_text && !response.is_empty() {
                            let _ = out.send(&AgentEvent::TextDelta(response.clone())).await;
                        }
                        let summary = (!response.is_empty()).then_some(response);
                        let _ = out.send(&AgentEvent::Completed(summary)).await;
                        terminal_sent = true;
                        break;
                    } else {
                        let msg = error.unwrap_or_else(|| format!("agy 执行返回状态: {status}"));
                        last_error = Some(msg.clone());
                        let _ = out.send(&AgentEvent::Failed(msg)).await;
                        terminal_sent = true;
                        break;
                    }
                }
                _ => {}
            }
        }

        let exit_status = if let Some(mut c) = self.child.lock().await.take() {
            if self.cancelled.load(Ordering::SeqCst) {
                kill_process_tree(&mut c).await;
                None
            } else {
                match tokio::time::timeout(Duration::from_secs(3), c.wait()).await {
                    Ok(Ok(st)) => Some(st),
                    _ => {
                        kill_process_tree(&mut c).await;
                        None
                    }
                }
            }
        } else {
            None
        };
        let stderr_text = match stderr_handle {
            Some(h) => tokio::time::timeout(Duration::from_secs(1), h)
                .await
                .ok()
                .and_then(std::result::Result::ok)
                .unwrap_or_default(),
            None => String::new(),
        };

        if !terminal_sent && !self.cancelled.load(Ordering::SeqCst) {
            if exit_status.is_some_and(|s| s.success()) && last_error.is_none() {
                let _ = out.send(&AgentEvent::Completed(None)).await;
            } else {
                let msg = last_error.unwrap_or_else(|| {
                    if !stderr_text.is_empty() {
                        format!("Antigravity (agy) 执行失败: {stderr_text}")
                    } else if let Some(code) = exit_status.and_then(|s| s.code()) {
                        format!("Antigravity (agy) 进程异常退出（exit code={code}）")
                    } else {
                        "Antigravity (agy) 进程异常退出".into()
                    }
                });
                let _ = out.send(&AgentEvent::Failed(msg)).await;
            }
        }
        let _ = out.end();
        Ok(())
    }

    async fn send_followup(
        &self,
        _message: String,
        _attachments: Vec<AttachmentItem>,
    ) -> Result<WitResult<(), String>> {
        Ok(WitResult::Err(
            "Antigravity (agy) print 流式模式暂不支持单进程热续话，请等待本轮结束后通过会话恢复继续".into(),
        ))
    }

    async fn interrupt(&self) -> Result<WitResult<(), String>> {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.kill_child().await;
        Ok(WitResult::Ok(()))
    }

    async fn on_release(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.cancel_notify.notify_waiters();
        self.kill_child().await;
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
        let bin = find_binary(binary_path.as_deref(), AGY_BIN_CANDIDATES, &env_pairs);
        let cli_version = match bin.as_deref() {
            Some(b) => {
                read_cli_version_raw(b, &["--version"], &env_pairs, Duration::from_secs(3)).await
            }
            None => None,
        };
        let online = bin.is_some() && cli_version.is_some();

        let models = if online {
            let b = bin.as_deref().unwrap();
            match run_isolated_probe_command(b, &["models"], &env_pairs, Duration::from_secs(8))
                .await
            {
                Some((st, stdout, _)) if st.success() || !stdout.trim().is_empty() => {
                    parse_agy_models_output(&stdout)
                }
                _ => Vec::new(),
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
                format!("在线就绪（stream-json）· 已发现 {} 个模型", models.len())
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
        let Some(binary) = find_binary(req.binary_path.as_deref(), AGY_BIN_CANDIDATES, &env_pairs)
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

    #[test]
    fn parses_agy_models_tab_separated_output() {
        let sample = "Fetching available models...\nauto/gemini-4-neon:high\tGemini 4 Neon · routing group (High)\ncodex/gpt-6.2-sol:low\tGPT-6.2 Sol · ChatGPT (Low)\n";
        let models = parse_agy_models_output(sample);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "auto/gemini-4-neon:high");
        assert_eq!(models[0].display_name, "Gemini 4 Neon · routing group (High)");
        assert_eq!(models[1].id, "codex/gpt-6.2-sol:low");
    }
}

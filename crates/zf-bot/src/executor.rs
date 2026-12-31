//! Bot 执行器：完全复用 `zeroflow:runtime@2.0.0` BYOS 插件，支持按场景 Profile 覆写与会话恢复。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use zf_contracts::bot::BotConfig;
use zf_contracts::prompts::{
    render_prompt_with_home, BotActionItemVm, BotHeartbeatVm, PromptTemplate,
};
use zf_contracts::zeroflow_runtime::types::{AgentEvent, EnvPair, ExecRequest, ToolPolicySpec};
use zf_host::ZeroFlowZpfHost;
use zf_store::{ActionItemFilter, NewBotMessage, RuntimeConfigRecord, Store};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::memory::{
    append_daily_log, assemble_system_prompt, read_memory_file, resolve_prompt_home,
};
use crate::registry::BotManager;

/// 发起一轮 Bot 对话的请求载荷。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotTurnRequest {
    pub bot_id: String,
    pub message: String,
    /// 会话隔离域（如 `desktop:main` / `dm:feishu:ou_xxx` / `room:<id>` / `heartbeat`）。
    #[serde(default = "default_session_scope")]
    pub session_scope: String,
    /// 可选执行 Profile 名称（如 `interactive` / `heartbeat` / `group_triage` / `background`）。
    #[serde(default)]
    pub profile: Option<String>,
    /// 可选落库展示文本：当发给模型的是带群聊上下文的完整提示词时，用更简洁的自然消息写入 `bot_messages`，
    /// 避免在成员会话线程中直接暴露大段系统模板。
    #[serde(default)]
    pub display_message: Option<String>,
}

fn default_session_scope() -> String {
    "cli:default".to_string()
}

/// 一轮 Bot 对话的结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotTurnResponse {
    pub bot_id: String,
    pub session_scope: String,
    pub runtime_id: String,
    pub model: String,
    pub reply: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_session_id: Option<String>,
}

/// 周期自检（Heartbeat）执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HeartbeatRunResult {
    pub bot_id: String,
    pub silent: bool,
    pub silence_token: String,
    pub output: String,
    pub runtime_id: String,
    pub model: String,
}

/// 根据 Profile 覆写与回退链解析候选 Runtime 配置（纯函数，便于单测）。
pub fn resolve_runtime_candidate<'a>(
    cfg: &BotConfig,
    profile: Option<&str>,
    available: &'a [RuntimeConfigRecord],
) -> Result<(&'a RuntimeConfigRecord, String, Option<String>), String> {
    let resolved = cfg.execution.resolve_profile(profile);

    let mut candidates: Vec<String> = Vec::new();
    if let Some(id) = resolved.runtime_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        candidates.push(id.to_string());
    }
    for fb in &resolved.fallback_runtimes {
        let f = fb.trim();
        if !f.is_empty() && !candidates.iter().any(|x| x == f) {
            candidates.push(f.to_string());
        }
    }

    for cand in &candidates {
        if let Some(rt) = available.iter().find(|r| r.enabled && &r.runtime_id == cand) {
            let model = resolved
                .model
                .clone()
                .or_else(|| rt.default_model.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "default".to_string());
            let effort = resolved
                .reasoning_effort
                .clone()
                .or_else(|| rt.default_reasoning_effort.clone());
            return Ok((rt, model, effort));
        }
    }

    if let Some(rt) = available.iter().find(|r| r.enabled) {
        let model = resolved
            .model
            .clone()
            .or_else(|| rt.default_model.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "default".to_string());
        let effort = resolved
            .reasoning_effort
            .clone()
            .or_else(|| rt.default_reasoning_effort.clone());
        return Ok((rt, model, effort));
    }

    Err("当前没有已启用的 Runtime 插件可供 Bot 使用，请先在设置或插件中启用至少一个运行时".into())
}

/// 解析 Bot 执行工作目录。
fn resolve_working_dir(bot_dir: &Path, cfg: &BotConfig, store: &Store) -> std::path::PathBuf {
    let mode = cfg.execution.working_dir_mode.trim();
    if let Some(ws_id) = mode.strip_prefix("workspace:") {
        if let Ok(list) = store.list_workspaces() {
            if let Some(ws) = list.into_iter().find(|w| w.id == ws_id.trim()) {
                return std::path::PathBuf::from(ws.root_path);
            }
        }
    } else if let Some(custom) = mode.strip_prefix("custom:") {
        let p = std::path::PathBuf::from(custom.trim());
        if p.is_dir() {
            return p;
        }
    }
    bot_dir.to_path_buf()
}

fn sessions_file(bot_dir: &Path) -> std::path::PathBuf {
    bot_dir.join("runtime").join("sessions.json")
}

fn load_session_map(bot_dir: &Path) -> BTreeMap<String, String> {
    let path = sessions_file(bot_dir);
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_session_id(bot_dir: &Path, scope: &str, session_id: &str) {
    let path = sessions_file(bot_dir);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut map = load_session_map(bot_dir);
    map.insert(scope.to_string(), session_id.to_string());
    if let Ok(text) = serde_json::to_string_pretty(&map) {
        let _ = fs::write(&path, text);
    }
}

/// 判断指定 Bot 在给定 `session_scope` 下是否已存在可复用的持久 Runtime 会话。
pub fn has_saved_session(bot_dir: &Path, scope: &str) -> bool {
    load_session_map(bot_dir)
        .get(scope)
        .is_some_and(|sid| !sid.trim().is_empty())
}

/// 提取对外最终答复：优先取最后一次工具调用之后的最终正文段，避免把工具调用前的过渡旁白黏成一条回复；
/// 若工具后未再输出新文本，则回退最后一段非空文本或完整缓冲。
pub fn extract_final_reply(final_segment: &str, last_nonempty: &str, full_buf: &str) -> String {
    let seg = final_segment.trim();
    if !seg.is_empty() {
        return seg.to_string();
    }
    let last = last_nonempty.trim();
    if !last.is_empty() {
        return last.to_string();
    }
    full_buf.trim().to_string()
}

/// 解析 Bot 单轮推理超时（默认 600s，可通过 `ZEROFLOW_BOT_TIMEOUT_SECS` 覆写，下限 60s）。
pub fn resolve_bot_turn_timeout() -> Duration {
    let secs = std::env::var("ZEROFLOW_BOT_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.max(60))
        .unwrap_or(600);
    Duration::from_secs(secs)
}

/// Bot 1v1 流式增量回调（载荷与桌面端 `zeroflow://agent-delta` 协议完全一致）。
pub type BotDeltaCallback = Arc<dyn Fn(serde_json::Value) + Send + Sync>;

/// 解析供 Bot 子进程直接调用的 `zf` CLI 路径（避免误用 `zeroflow-desktop` GUI 二进制）。
pub fn resolve_zf_cli_binary() -> Option<PathBuf> {
    let bin_name = if cfg!(windows) { "zf.exe" } else { "zf" };
    if let Ok(explicit) = std::env::var("ZF_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            let sibling = parent.join(bin_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
        if let Some(name) = exe.file_name().and_then(|n| n.to_str()) {
            if name.eq_ignore_ascii_case("zf") || name.eq_ignore_ascii_case("zf.exe") {
                return Some(exe);
            }
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 精简解析工具调用规格为 `(kind, title, target, input)`，供前端 `MessagesTimeline` 渲染一致卡片。
fn parse_bot_tool_spec(spec: &str) -> (String, String, Option<String>, Option<String>) {
    let trimmed = spec.trim();
    let (raw_title, raw_args) = match trimmed.split_once(' ') {
        Some((t, rest)) => (t.trim(), rest.trim()),
        None => (trimmed, ""),
    };
    let lower = raw_title.to_lowercase();
    let kind = if lower.contains("read") || lower.contains("view") || lower.contains("cat") {
        "read"
    } else if lower.contains("write") || lower.contains("edit") || lower.contains("patch") {
        "edit"
    } else if lower.contains("bash") || lower.contains("shell") || lower.contains("exec") || lower.contains("run") {
        "shell"
    } else if lower.contains("search") || lower.contains("grep") || lower.contains("find") || lower.contains("glob") {
        "search"
    } else {
        "tool"
    }
    .to_string();
    let input_opt = if raw_args.is_empty() {
        None
    } else {
        let capped: String = raw_args.chars().take(2000).collect();
        Some(capped)
    };
    let target_opt = if raw_args.is_empty() {
        None
    } else if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw_args) {
        v.get("command")
            .or_else(|| v.get("cmd"))
            .or_else(|| v.get("file_path"))
            .or_else(|| v.get("path"))
            .or_else(|| v.get("pattern"))
            .or_else(|| v.get("query"))
            .and_then(|x| x.as_str())
            .map(|s| s.chars().take(240).collect())
    } else {
        Some(raw_args.chars().take(240).collect())
    };
    (kind, raw_title.to_string(), target_opt, input_opt)
}

/// 为 Bot 运行时子进程构造环境变量：强制注入 `ZF_BOT_ID`（防覆写），
/// 并在未显式指定时从 `<data_dir>/bots/<bot_id>` 推导注入 `ZEROFLOW_HOME`，同时确保 `zf` 所在目录在 `PATH` 中。
pub fn build_bot_exec_env(
    runtime_env: &BTreeMap<String, String>,
    bot_id: &str,
    bot_dir: &Path,
) -> Vec<EnvPair> {
    let mut env: Vec<EnvPair> = runtime_env
        .iter()
        .filter(|(k, _)| k.as_str() != "ZF_BOT_ID")
        .map(|(k, v)| EnvPair {
            key: k.clone(),
            value: v.clone(),
        })
        .collect();
    // 强制覆盖为当前执行 Bot ID，确保子进程内调用 `zf ctl` / `zf channel` 自动过护栏与审计
    env.push(EnvPair {
        key: "ZF_BOT_ID".to_string(),
        value: bot_id.to_string(),
    });
    let has_home_in_env = env.iter().any(|p| p.key == "ZEROFLOW_HOME");
    if !has_home_in_env {
        let process_home = std::env::var("ZEROFLOW_HOME")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let derived_home = process_home.or_else(|| {
            bot_dir
                .parent()
                .and_then(|p| p.parent())
                .map(|p| p.display().to_string())
        });
        if let Some(home) = derived_home {
            env.push(EnvPair {
                key: "ZEROFLOW_HOME".to_string(),
                value: home,
            });
        }
    }
    // 将解析到的 `zf` 所在目录前置注入 PATH，保证桌面端 Bot 子进程直接执行 `zf` 命令可用
    if let Some(zf_bin) = resolve_zf_cli_binary() {
        if let Some(zf_dir) = zf_bin.parent() {
            let zf_dir_str = zf_dir.display().to_string();
            let sep = if cfg!(windows) { ";" } else { ":" };
            if let Some(pair) = env.iter_mut().find(|p| p.key == "PATH") {
                if !pair.value.split(sep).any(|seg| seg == zf_dir_str) {
                    pair.value = format!("{zf_dir_str}{sep}{}", pair.value);
                }
            } else {
                let base_path = std::env::var("PATH").unwrap_or_default();
                let next_path = if base_path.is_empty() {
                    zf_dir_str
                } else {
                    format!("{zf_dir_str}{sep}{base_path}")
                };
                env.push(EnvPair {
                    key: "PATH".to_string(),
                    value: next_path,
                });
            }
        }
    }
    env
}

/// 执行一轮 Bot 对话（无流式增量回调的便捷入口）。
pub async fn run_bot_turn(
    zpf_host: &ZeroFlowZpfHost,
    store: &Store,
    bots: &BotManager,
    req: BotTurnRequest,
) -> Result<BotTurnResponse, String> {
    run_bot_turn_with_delta(zpf_host, store, bots, req, None).await
}

/// 执行一轮 Bot 对话（完全复用 `zeroflow:runtime@2.0.0` 插件），可选实时发射思考与工具执行增量并落库 `metadata_json`。
pub async fn run_bot_turn_with_delta(
    zpf_host: &ZeroFlowZpfHost,
    store: &Store,
    bots: &BotManager,
    req: BotTurnRequest,
    delta_cb: Option<BotDeltaCallback>,
) -> Result<BotTurnResponse, String> {
    let cfg = bots.get_bot_config(&req.bot_id)?;
    if !cfg.enabled {
        return Err(format!("Bot `{}` 已被禁用", cfg.id));
    }
    let persist_turn = req.session_scope != "heartbeat";
    if persist_turn {
        let _ = store.append_bot_message(&NewBotMessage {
            bot_id: cfg.id.clone(),
            session_scope: req.session_scope.clone(),
            role: "human".to_string(),
            runtime_id: None,
            model_id: None,
            content: req
                .display_message
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .unwrap_or_else(|| req.message.clone()),
            metadata_json: "{}".to_string(),
        });
    }
    let bot_dir = bots.bot_dir(&cfg.id);
    let runtime_configs = store
        .list_runtime_configs()
        .map_err(|e| format!("读取运行时配置失败: {e}"))?;
    let (runtime_cfg, model, reasoning_effort) = match resolve_runtime_candidate(
        &cfg,
        req.profile.as_deref(),
        &runtime_configs,
    ) {
        Ok(v) => v,
        Err(err) => {
            if persist_turn {
                let _ = store.append_bot_message(&NewBotMessage {
                    bot_id: cfg.id.clone(),
                    session_scope: req.session_scope.clone(),
                    role: "system".to_string(),
                    runtime_id: None,
                    model_id: None,
                    content: format!("调用失败：{err}"),
                    metadata_json: r#"{"is_error":true}"#.to_string(),
                });
            }
            return Err(err);
        }
    };

    let adapter = match zpf_host.runtime_adapter(&runtime_cfg.adapter_id) {
        Ok(a) => a,
        Err(e) => {
            let err = format!("运行时插件 `{}` 未加载: {e}", runtime_cfg.adapter_id);
            if persist_turn {
                let _ = store.append_bot_message(&NewBotMessage {
                    bot_id: cfg.id.clone(),
                    session_scope: req.session_scope.clone(),
                    role: "system".to_string(),
                    runtime_id: Some(runtime_cfg.runtime_id.clone()),
                    model_id: Some(model.clone()),
                    content: format!("调用失败：{err}"),
                    metadata_json: r#"{"is_error":true}"#.to_string(),
                });
            }
            return Err(err);
        }
    };

    let cwd = resolve_working_dir(&bot_dir, &cfg, store);
    let stage_dir = bot_dir.join("runtime").join("stage");
    let _ = fs::create_dir_all(&stage_dir);

    let system_prompt = assemble_system_prompt(&bot_dir, &cfg, &req.session_scope);
    let existing_sessions = load_session_map(&bot_dir);
    let resume_session_id = existing_sessions.get(&req.session_scope).cloned();

    let exec_req = ExecRequest {
        cwd: cwd.display().to_string(),
        stage_dir: stage_dir.display().to_string(),
        model: model.clone(),
        reasoning_effort,
        binary_path: runtime_cfg.binary_path.clone(),
        extra_args: runtime_cfg.extra_args.clone(),
        system_prompt,
        prompt: req.message.clone(),
        attachments: Vec::new(),
        env: build_bot_exec_env(&runtime_cfg.env, &cfg.id, &bot_dir),
        mcp_servers: Vec::new(),
        hooks: Vec::new(),
        skill_roots: Vec::new(),
        tool_policy: ToolPolicySpec {
            allow_shell: cfg.scopes.allow_shell_in_bot_home,
            allow_file_write: false,
            allowed_tools: Vec::new(),
            disallowed_tools: zf_orchestrator::execenv::native_ask_disallowed_tools(),
            zf_bin_path: resolve_zf_cli_binary()
                .or_else(|| std::env::current_exe().ok())
                .map(|p| p.display().to_string())
                .unwrap_or_default(),
        },
        resume_session_id,
    };

    let record_err = |msg: &str| {
        if persist_turn {
            let _ = store.append_bot_message(&NewBotMessage {
                bot_id: cfg.id.clone(),
                session_scope: req.session_scope.clone(),
                role: "system".to_string(),
                runtime_id: Some(runtime_cfg.runtime_id.clone()),
                model_id: Some(model.clone()),
                content: format!("调用失败：{msg}"),
                metadata_json: r#"{"is_error":true}"#.to_string(),
            });
        }
    };

    let session = match tokio::time::timeout(
        Duration::from_secs(60),
        adapter.execute(exec_req, InvokeOpts::default()),
    )
    .await
    {
        Ok(Ok(WitResult::Ok(s))) => s,
        Ok(Ok(WitResult::Err(err))) => {
            let msg = format!("启动 Runtime 适配器失败: {err}");
            record_err(&msg);
            return Err(msg);
        }
        Ok(Err(err)) => {
            let msg = format!("调用 Runtime 插件失败: {err}");
            record_err(&msg);
            return Err(msg);
        }
        Err(_) => {
            let msg = "启动 Runtime 适配器超时（60s）";
            record_err(msg);
            return Err(msg.into());
        }
    };

    let mut stream = match session.events(InvokeOpts::default()).await {
        Ok(s) => s,
        Err(e) => {
            let msg = format!("打开 Runtime 事件流失败: {e}");
            record_err(&msg);
            return Err(msg);
        }
    };

    let flow_key = format!("bot:{}", cfg.id);
    let rt_id_for_delta = runtime_cfg.runtime_id.clone();
    let model_for_delta = model.clone();
    let emit_delta = |role: &str,
                      call_id: Option<String>,
                      tool_name: Option<String>,
                      tool_input: Option<String>,
                      is_error: Option<bool>,
                      content: String| {
        if persist_turn {
            if let Some(cb) = delta_cb.as_ref() {
                cb(serde_json::json!({
                    "flow_id": flow_key,
                    "session_scope": req.session_scope,
                    "channel": "plain",
                    "node_key": "",
                    "role": role,
                    "runtime_id": rt_id_for_delta,
                    "model_id": model_for_delta,
                    "call_id": call_id,
                    "tool_name": tool_name,
                    "tool_input": tool_input,
                    "is_error": is_error,
                    "content": content,
                }));
            }
        }
    };

    let turn_started = Instant::now();
    let mut bound_sid: Option<String> = None;
    let mut thinking_buf = String::new();
    let mut thinking_started_at: Option<Instant> = None;
    let mut thinking_ended_at: Option<Instant> = None;
    let mut active_work_thinking_started: Option<Instant> = None;
    let mut tool_start_times: BTreeMap<String, Instant> = BTreeMap::new();
    let mut recorded_tools: Vec<serde_json::Value> = Vec::new();
    let mut recorded_work: Vec<serde_json::Value> = Vec::new();

    let turn_timeout = resolve_bot_turn_timeout();
    let outcome = tokio::time::timeout(turn_timeout, async {
        let mut buf = String::new();
        let mut final_segment_buf = String::new();
        let mut last_nonempty_segment = String::new();
        while let Some(item) = stream.recv().await {
            match item {
                Ok(AgentEvent::SessionBound(sid)) => {
                    bound_sid = Some(sid);
                }
                Ok(AgentEvent::ThinkingDelta(t)) => {
                    if thinking_started_at.is_none() {
                        thinking_started_at = Some(Instant::now());
                    }
                    thinking_buf.push_str(&t);
                    if let Some(last) = recorded_work.last_mut() {
                        if last.get("entry_kind").and_then(|v| v.as_str()) == Some("thinking") {
                            if let Some(c) = last.get_mut("content").and_then(|v| v.as_str()).map(ToString::to_string) {
                                last["content"] = serde_json::Value::String(format!("{c}{t}"));
                            }
                        } else {
                            active_work_thinking_started = Some(Instant::now());
                            recorded_work.push(serde_json::json!({
                                "entry_kind": "thinking",
                                "id": format!("th-{}", recorded_work.len() + 1),
                                "content": t,
                            }));
                        }
                    } else {
                        active_work_thinking_started = Some(Instant::now());
                        recorded_work.push(serde_json::json!({
                            "entry_kind": "thinking",
                            "id": "th-1",
                            "content": t,
                        }));
                    }
                    emit_delta("thinking", None, None, None, None, t);
                }
                Ok(AgentEvent::ToolStarted((cid, spec))) => {
                    // 进入新一轮工具调用时，归档上一段文本并清空最终段缓冲，防止工具前旁白混入对外回复
                    if !final_segment_buf.trim().is_empty() {
                        last_nonempty_segment = final_segment_buf.trim().to_string();
                        final_segment_buf.clear();
                    }
                    if let Some(last) = recorded_work.last_mut() {
                        if last.get("entry_kind").and_then(|v| v.as_str()) == Some("thinking")
                            && last.get("duration_s").is_none()
                        {
                            if let Some(st) = active_work_thinking_started.take() {
                                last["duration_s"] = serde_json::json!(st.elapsed().as_secs_f64());
                            }
                        }
                    }
                    let (kind, title, target_str, input_str) = parse_bot_tool_spec(&spec);
                    tool_start_times.insert(cid.clone(), Instant::now());
                    let tc_json = serde_json::json!({
                        "id": cid,
                        "kind": kind,
                        "title": title,
                        "target": target_str,
                        "input": input_str,
                        "status": "running",
                    });
                    recorded_tools.push(tc_json.clone());
                    recorded_work.push(serde_json::json!({
                        "entry_kind": "tool",
                        "tool": tc_json,
                    }));
                    emit_delta(
                        "tool_call",
                        Some(cid),
                        Some(title),
                        input_str,
                        None,
                        target_str.unwrap_or(spec),
                    );
                }
                Ok(AgentEvent::ToolFinished((cid, is_err, out))) => {
                    let dur_ms = tool_start_times
                        .remove(cid.as_str())
                        .map(|t| t.elapsed().as_millis() as u64);
                    let status = if is_err { "error" } else { "done" };
                    if let Some(tc) = recorded_tools
                        .iter_mut()
                        .rev()
                        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(cid.as_str()))
                    {
                        tc["status"] = serde_json::json!(status);
                        if let Some(ms) = dur_ms {
                            tc["duration_ms"] = serde_json::json!(ms);
                        }
                        if !out.trim().is_empty() {
                            let capped: String = out.chars().take(4000).collect();
                            tc["output"] = serde_json::json!(capped);
                        }
                    }
                    if let Some(entry) = recorded_work.iter_mut().rev().find(|w| {
                        w.get("entry_kind").and_then(|v| v.as_str()) == Some("tool")
                            && w.get("tool")
                                .and_then(|t| t.get("id"))
                                .and_then(|v| v.as_str())
                                == Some(cid.as_str())
                    }) {
                        if let Some(tc) = entry.get_mut("tool") {
                            tc["status"] = serde_json::json!(status);
                            if let Some(ms) = dur_ms {
                                tc["duration_ms"] = serde_json::json!(ms);
                            }
                            if !out.trim().is_empty() {
                                let capped: String = out.chars().take(4000).collect();
                                tc["output"] = serde_json::json!(capped);
                            }
                        }
                    }
                    emit_delta(
                        "tool_result",
                        Some(cid),
                        None,
                        None,
                        Some(is_err),
                        out.chars().take(2000).collect(),
                    );
                }
                Ok(AgentEvent::TextDelta(t)) => {
                    if thinking_started_at.is_some() && thinking_ended_at.is_none() {
                        thinking_ended_at = Some(Instant::now());
                    }
                    if let Some(last) = recorded_work.last_mut() {
                        if last.get("entry_kind").and_then(|v| v.as_str()) == Some("thinking")
                            && last.get("duration_s").is_none()
                        {
                            if let Some(st) = active_work_thinking_started.take() {
                                last["duration_s"] = serde_json::json!(st.elapsed().as_secs_f64());
                            }
                        }
                    }
                    buf.push_str(&t);
                    final_segment_buf.push_str(&t);
                    if let Some(last) = recorded_work.last_mut() {
                        if last.get("entry_kind").and_then(|v| v.as_str()) == Some("text") {
                            if let Some(c) = last.get("content").and_then(|v| v.as_str()).map(ToString::to_string) {
                                last["content"] = serde_json::Value::String(format!("{c}{t}"));
                            }
                        } else {
                            recorded_work.push(serde_json::json!({
                                "entry_kind": "text",
                                "id": format!("txt-{}", recorded_work.len() + 1),
                                "content": t,
                            }));
                        }
                    } else {
                        recorded_work.push(serde_json::json!({
                            "entry_kind": "text",
                            "id": "txt-1",
                            "content": t,
                        }));
                    }
                    emit_delta("assistant", None, None, None, None, t);
                }
                Ok(AgentEvent::Completed(opt)) => {
                    if let Some(final_text) = opt {
                        if final_segment_buf.trim().is_empty() && !final_text.trim().is_empty() {
                            final_segment_buf.push_str(&final_text);
                            if buf.trim().is_empty() {
                                buf.push_str(&final_text);
                                emit_delta("assistant", None, None, None, None, final_text);
                            }
                        }
                    }
                    break;
                }
                Ok(AgentEvent::Failed(err)) => return Err(format!("Runtime 推理失败: {err}")),
                Ok(_) => {}
                Err(err) => return Err(format!("Runtime 事件流异常: {err}")),
            }
        }
        Ok(extract_final_reply(&final_segment_buf, &last_nonempty_segment, &buf))
    })
    .await;

    let reply = match outcome {
        Ok(Ok(text)) => text,
        Ok(Err(err)) => {
            emit_delta("turn_end", None, None, None, Some(true), String::new());
            record_err(&err);
            return Err(err);
        }
        Err(_) => {
            let msg = format!("Bot 推理超时（{}s）", turn_timeout.as_secs());
            emit_delta("turn_end", None, None, None, Some(true), String::new());
            record_err(&msg);
            return Err(msg);
        }
    };

    if persist_turn {
        let mut meta = serde_json::Map::new();
        meta.insert(
            "duration_ms".to_string(),
            serde_json::json!(turn_started.elapsed().as_millis() as u64),
        );
        if !thinking_buf.trim().is_empty() {
            let dur_s = thinking_started_at.map(|st| {
                thinking_ended_at
                    .unwrap_or_else(Instant::now)
                    .duration_since(st)
                    .as_secs_f64()
            });
            meta.insert(
                "thinking".to_string(),
                serde_json::json!({
                    "content": thinking_buf,
                    "duration_s": dur_s,
                }),
            );
        }
        if !recorded_tools.is_empty() {
            meta.insert("tool_calls".to_string(), serde_json::json!(recorded_tools));
        }
        if !recorded_work.is_empty() {
            meta.insert("work_entries".to_string(), serde_json::json!(recorded_work));
        }
        let metadata_json = serde_json::Value::Object(meta).to_string();
        let _ = store.append_bot_message(&NewBotMessage {
            bot_id: cfg.id.clone(),
            session_scope: req.session_scope.clone(),
            role: "assistant".to_string(),
            runtime_id: Some(runtime_cfg.runtime_id.clone()),
            model_id: Some(model.clone()),
            content: if reply.trim().is_empty() {
                "（无回复内容）".to_string()
            } else {
                reply.clone()
            },
            metadata_json,
        });
    }
    emit_delta("turn_end", None, None, None, Some(false), String::new());

    if let Some(sid) = bound_sid.as_deref() {
        save_session_id(&bot_dir, &req.session_scope, sid);
    }
    let _ = append_daily_log(
        &bot_dir,
        &format!(
            "[scope={}] 收到消息并完成回复（runtime={}, model={}）",
            req.session_scope, runtime_cfg.runtime_id, model
        ),
    );

    Ok(BotTurnResponse {
        bot_id: cfg.id,
        session_scope: req.session_scope,
        runtime_id: runtime_cfg.runtime_id.clone(),
        model,
        reply,
        runtime_session_id: bound_sid,
    })
}

/// 立即执行一次 Bot 的 Heartbeat 自检（使用 `heartbeat` Profile 与 `HEARTBEAT.md`）。
pub async fn run_heartbeat(
    zpf_host: &ZeroFlowZpfHost,
    store: &Store,
    bots: &BotManager,
    bot_id: &str,
) -> Result<HeartbeatRunResult, String> {
    let cfg = bots.get_bot_config(bot_id)?;
    let bot_dir = bots.bot_dir(bot_id);
    let checklist = read_memory_file(&bot_dir, &cfg.work_mode.heartbeat.checklist_file)
        .unwrap_or_default();
    let active_actions = store
        .list_action_items(&ActionItemFilter {
            active_only: true,
            ..Default::default()
        })
        .unwrap_or_default();

    let vm = BotHeartbeatVm {
        silence_token: cfg.work_mode.heartbeat.silence_token.clone(),
        checklist: Some(checklist.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        active_actions_total: active_actions.len(),
        active_actions: active_actions
            .iter()
            .take(15)
            .map(|item| BotActionItemVm {
                priority: item.priority.as_str().to_string(),
                status: item.status.as_str().to_string(),
                title: item.title.clone(),
                owner_kind: item.owner_kind.clone(),
                owner_ref: item.owner_ref.clone(),
            })
            .collect(),
    };
    let home = resolve_prompt_home(&bot_dir);
    let prompt = render_prompt_with_home(home.as_deref(), PromptTemplate::BotHeartbeat, &vm).text;

    let resp = run_bot_turn(
        zpf_host,
        store,
        bots,
        BotTurnRequest {
            bot_id: cfg.id.clone(),
            message: prompt,
            session_scope: "heartbeat".to_string(),
            profile: Some("heartbeat".to_string()),
            display_message: None,
        },
    )
    .await?;

    let token = cfg.work_mode.heartbeat.silence_token.clone();
    let silent = resp.reply.trim() == token.trim();
    let _ = store.append_bot_message(&NewBotMessage {
        bot_id: cfg.id.clone(),
        session_scope: "desktop:main".to_string(),
        role: if silent { "system" } else { "assistant" }.to_string(),
        runtime_id: Some(resp.runtime_id.clone()),
        model_id: Some(resp.model.clone()),
        content: if silent {
            format!("自检完成：无异常（{token}）")
        } else {
            resp.reply.clone()
        },
        metadata_json: "{}".to_string(),
    });

    Ok(HeartbeatRunResult {
        bot_id: cfg.id,
        silent,
        silence_token: token,
        output: resp.reply,
        runtime_id: resp.runtime_id,
        model: resp.model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use zf_contracts::bot::BotExecutionProfileOverride;

    fn mock_rt(id: &str, enabled: bool, default_model: &str) -> RuntimeConfigRecord {
        RuntimeConfigRecord {
            runtime_id: id.into(),
            display_name: id.into(),
            adapter_id: format!("zf.runtime.{id}"),
            enabled,
            binary_path: None,
            default_model: Some(default_model.into()),
            default_reasoning_effort: Some("medium".into()),
            env: BTreeMap::new(),
            extra_args: vec![],
            last_scanned_at: None,
            cached_scan_json: None,
            updated_at: String::new(),
        }
    }

    #[test]
    fn runtime_candidate_respects_profile_and_fallback_chain() {
        let mut cfg = BotConfig::new_blank("b1", "B1");
        cfg.execution.runtime_id = Some("codex".into());
        cfg.execution.fallback_runtimes = vec!["claude".into()];
        cfg.execution.profiles.insert(
            "heartbeat".into(),
            BotExecutionProfileOverride {
                runtime_id: Some("opencode".into()),
                model: Some("mini".into()),
                reasoning_effort: Some("low".into()),
            },
        );

        let rts = vec![
            mock_rt("codex", false, "gpt-5"),
            mock_rt("claude", true, "sonnet"),
            mock_rt("opencode", true, "fast"),
        ];

        // heartbeat 优先命中 profile 覆写的 opencode
        let (rt, model, eff) = resolve_runtime_candidate(&cfg, Some("heartbeat"), &rts).unwrap();
        assert_eq!(rt.runtime_id, "opencode");
        assert_eq!(model, "mini");
        assert_eq!(eff.as_deref(), Some("low"));

        // interactive 默认 codex 已禁用，应自动回退到 fallback_runtimes[0] = claude
        let (rt2, model2, _) = resolve_runtime_candidate(&cfg, Some("interactive"), &rts).unwrap();
        assert_eq!(rt2.runtime_id, "claude");
        assert_eq!(model2, "sonnet");

        // 全部禁用时返回清晰错误
        let disabled = vec![mock_rt("codex", false, "gpt-5")];
        assert!(resolve_runtime_candidate(&cfg, None, &disabled).is_err());
    }

    #[test]
    fn build_bot_exec_env_forces_zf_bot_id_and_preserves_zeroflow_home() {
        let mut rt_env = BTreeMap::new();
        rt_env.insert("ZF_BOT_ID".to_string(), "spoofed-bot".to_string());
        rt_env.insert("ZEROFLOW_HOME".to_string(), "/custom/zf_home".to_string());
        rt_env.insert("FOO".to_string(), "bar".to_string());

        let env = build_bot_exec_env(&rt_env, "ops-bot", Path::new("/tmp/data/bots/ops-bot"));
        let bot_ids: Vec<&str> = env
            .iter()
            .filter(|p| p.key == "ZF_BOT_ID")
            .map(|p| p.value.as_str())
            .collect();
        // 必须强制覆写且仅保留一条真实的 ZF_BOT_ID
        assert_eq!(bot_ids, vec!["ops-bot"]);
        let home = env
            .iter()
            .find(|p| p.key == "ZEROFLOW_HOME")
            .map(|p| p.value.as_str());
        assert_eq!(home, Some("/custom/zf_home"));
        assert!(env.iter().any(|p| p.key == "FOO" && p.value == "bar"));

        // 未显式配置 ZEROFLOW_HOME 时应自动推导或继承进程环境变量
        let empty_env = BTreeMap::new();
        let env2 = build_bot_exec_env(&empty_env, "helper", Path::new("/tmp/zfdata/bots/helper"));
        assert!(env2.iter().any(|p| p.key == "ZF_BOT_ID" && p.value == "helper"));
        assert!(env2.iter().any(|p| p.key == "ZEROFLOW_HOME" && !p.value.is_empty()));
    }

    #[test]
    fn extract_final_reply_strips_pre_tool_chatter_with_safe_fallback() {
        // 工具调用前有过渡旁白、工具完成后有最终答复 -> 仅返回最终答复
        assert_eq!(
            extract_final_reply(
                "已完成核查，结论如下。",
                "我先去查一下日志。",
                "我先去查一下日志。已完成核查，结论如下。"
            ),
            "已完成核查，结论如下。"
        );
        // 最后一步只调了工具、没有再输出新文本 -> 回退最后一段非空文本
        assert_eq!(
            extract_final_reply("   ", "已通过命令完成同步。", "已通过命令完成同步。"),
            "已通过命令完成同步。"
        );
        // 两者均为空时回退完整缓冲
        assert_eq!(extract_final_reply("", "", "  兜底回复  "), "兜底回复");
    }
}

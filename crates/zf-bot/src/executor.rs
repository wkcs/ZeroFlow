//! Bot 执行器：完全复用 `zeroflow:runtime@3.0.0` BYOS 插件，支持按场景 Profile 覆写与会话恢复。

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zf_contracts::bot::{validate_target_host_id, BotConfig};
use zf_contracts::prompts::{
    render_prompt_with_home, BotActionItemVm, BotHeartbeatVm, PromptTemplate,
};
use zf_contracts::zeroflow_runtime::types::{
    AgentEvent, EnvPair, InteractionMode, SessionOpenSpec, ToolPolicySpec, TurnRequest,
};
use zf_host::ZeroFlowZpfHost;
use zf_store::{ActionItemFilter, BotMessageRecord, NewBotMessage, RuntimeConfigRecord, Store};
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
    /// 可选本轮执行目标主机 ID（空则沿用 `BotConfig.remote.default_target_host`）。
    #[serde(default)]
    pub target_host_id: Option<String>,
}

/// 校验并解析本轮 Bot 对话的目标执行主机；非法 ID 或未授权时明确报错，绝不静默回退 `local`。
pub fn resolve_and_authorize_target_host(
    cfg: &BotConfig,
    requested: Option<&str>,
) -> Result<String, String> {
    let effective_host = cfg.remote.resolve_target_host(requested);
    validate_target_host_id(&effective_host)?;
    if !cfg.remote.is_host_allowed(&effective_host) {
        let allowed_desc = if cfg.remote.allowed_hosts.is_empty() {
            "无".to_string()
        } else {
            cfg.remote.allowed_hosts.join(", ")
        };
        return Err(format!(
            "权限拒绝：助手「{}」（{}）未被授权调度目标主机 `{effective_host}`（当前允许范围：{allowed_desc}），请在助手设置中放行对应主机",
            cfg.name, cfg.id
        ));
    }
    Ok(effective_host)
}

/// 当目标执行主机非 `"local"` 时，在强校验合法性后向系统提示词注入远端主机上下文与 `zf ctl --host` 指引。
pub fn append_remote_host_context(
    base_system_prompt: &str,
    effective_host: &str,
) -> Result<String, String> {
    validate_target_host_id(effective_host)?;
    if effective_host == "local" {
        return Ok(base_system_prompt.to_string());
    }
    Ok(format!(
        "{base_system_prompt}\n\n## 远程目标主机执行上下文\n- 本轮指定目标执行主机：`{effective_host}`\n- 如需查询或操作该远端主机上的工作区、工作流、审批、助手或守护进程，请显式使用：`zf ctl --host {effective_host} <子命令>`（例如 `zf ctl --host {effective_host} overview`、`zf ctl --host {effective_host} flows`）。\n- 严禁省略 `--host {effective_host}` 导致误操作本机环境；若远端不可达或离线，请如实回报错误，严禁静默回退至本机。\n"
    ))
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

/// 历史对话上下文注入上限：控制最大条数、总字符数与单条字符数。
const BOT_HISTORY_MAX_MESSAGES: usize = 24;
const BOT_HISTORY_MAX_CHARS: usize = 16_000;
const BOT_HISTORY_SINGLE_MSG_MAX_CHARS: usize = 2_400;

/// 单个 `(scope, runtime_id)` 的持久会话句柄与元数据。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct BotRuntimeSessionHandle {
    session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    system_prompt_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_synced_msg_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated_at: Option<String>,
}

/// 某个 `session_scope` 下的多运行时会话记录。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct BotScopeSessionRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_runtime_id: Option<String>,
    #[serde(default)]
    handles: BTreeMap<String, BotRuntimeSessionHandle>,
}

/// 向后兼容的 `sessions.json` 单项条目：支持结构化记录与旧版纯字符串句柄。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
enum StoredBotSessionEntry {
    Structured(BotScopeSessionRecord),
    Legacy(String),
}

/// 保护 `sessions.json` 读-改-写的进程内全局互斥锁。
fn sessions_file_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: OnceLock<std::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// 获取指定 `(bot_dir, session_scope)` 的进程内异步串行互斥锁，避免并发消息分裂会话。
async fn acquire_scope_turn_lock(bot_dir: &Path, scope: &str) -> Arc<tokio::sync::Mutex<()>> {
    static MAP: OnceLock<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    let map = MAP.get_or_init(|| tokio::sync::Mutex::new(HashMap::new()));
    let key = format!("{}::{}", bot_dir.display(), scope);
    let mut guard = map.lock().await;
    guard
        .entry(key)
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// 每轮执行独立 `stage_dir` 的 RAII 清理守卫，避免并发回合互删 `overlay-*`。
struct BotStageDirGuard(PathBuf);

impl Drop for BotStageDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sessions_file(bot_dir: &Path) -> std::path::PathBuf {
    bot_dir.join("runtime").join("sessions.json")
}

fn load_session_map_unlocked(bot_dir: &Path) -> BTreeMap<String, StoredBotSessionEntry> {
    let path = sessions_file(bot_dir);
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 原子写入 `sessions.json`；Windows 下若目标存在导致 `rename` 失败则回退直接覆盖并清理临时文件。
fn write_session_map_atomic(
    bot_dir: &Path,
    map: &BTreeMap<String, StoredBotSessionEntry>,
) {
    let path = sessions_file(bot_dir);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let Ok(text) = serde_json::to_string_pretty(map) else {
        return;
    };
    let tmp_name = format!(".sessions.json.tmp-{}", Uuid::new_v4().simple());
    let tmp_path = path
        .parent()
        .map(|p| p.join(&tmp_name))
        .unwrap_or_else(|| PathBuf::from(&tmp_name));
    if fs::write(&tmp_path, &text).is_ok() {
        if fs::rename(&tmp_path, &path).is_err() {
            // 兼容 Windows 下目标文件已存在时 rename 报错的场景
            let _ = fs::write(&path, &text);
            let _ = fs::remove_file(&tmp_path);
        }
    } else {
        let _ = fs::write(&path, &text);
    }
}

fn entry_has_any_session(entry: &StoredBotSessionEntry) -> bool {
    match entry {
        StoredBotSessionEntry::Legacy(sid) => !sid.trim().is_empty(),
        StoredBotSessionEntry::Structured(rec) => rec
            .handles
            .values()
            .any(|h| !h.session_id.trim().is_empty()),
    }
}

/// 解析给定 `(runtime_id, cwd)` 可安全复用的持久会话句柄。
fn resolve_saved_handle_for_runtime(
    entry: Option<&StoredBotSessionEntry>,
    runtime_id: &str,
    cwd: &str,
    last_assistant_runtime_id: Option<&str>,
) -> Option<BotRuntimeSessionHandle> {
    match entry? {
        StoredBotSessionEntry::Structured(rec) => {
            let handle = rec.handles.get(runtime_id)?;
            if handle.session_id.trim().is_empty() {
                return None;
            }
            if let Some(saved_cwd) = handle.cwd.as_deref() {
                if saved_cwd != cwd {
                    return None;
                }
            }
            Some(handle.clone())
        }
        StoredBotSessionEntry::Legacy(sid) => {
            let trimmed = sid.trim();
            if trimmed.is_empty() {
                return None;
            }
            // 旧格式未记录 runtime_id：仅在上一条助手消息未记录或属于同一 runtime 时允许复用
            if let Some(last_rt) = last_assistant_runtime_id {
                if !last_rt.trim().is_empty() && last_rt != runtime_id {
                    return None;
                }
            }
            Some(BotRuntimeSessionHandle {
                session_id: trimmed.to_string(),
                cwd: None,
                system_prompt_hash: None,
                last_synced_msg_id: None,
                updated_at: None,
            })
        }
    }
}

fn load_saved_handle_for_runtime(
    bot_dir: &Path,
    scope: &str,
    runtime_id: &str,
    cwd: &str,
    last_assistant_runtime_id: Option<&str>,
) -> Option<BotRuntimeSessionHandle> {
    let _guard = sessions_file_lock().lock().unwrap_or_else(|e| e.into_inner());
    let map = load_session_map_unlocked(bot_dir);
    resolve_saved_handle_for_runtime(map.get(scope), runtime_id, cwd, last_assistant_runtime_id)
}

fn upsert_runtime_session_handle(
    bot_dir: &Path,
    scope: &str,
    runtime_id: &str,
    handle: BotRuntimeSessionHandle,
) {
    let _guard = sessions_file_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut map = load_session_map_unlocked(bot_dir);
    let mut rec = match map.remove(scope) {
        Some(StoredBotSessionEntry::Structured(r)) => r,
        Some(StoredBotSessionEntry::Legacy(old_sid)) => {
            // 将旧版纯字符串平滑升级为结构化记录，避免丢失原有句柄信息
            let mut r = BotScopeSessionRecord::default();
            if !old_sid.trim().is_empty() {
                r.active_runtime_id = Some(runtime_id.to_string());
                r.handles.insert(
                    runtime_id.to_string(),
                    BotRuntimeSessionHandle {
                        session_id: old_sid.trim().to_string(),
                        cwd: None,
                        system_prompt_hash: None,
                        last_synced_msg_id: None,
                        updated_at: None,
                    },
                );
            }
            r
        }
        None => BotScopeSessionRecord::default(),
    };
    rec.active_runtime_id = Some(runtime_id.to_string());
    rec.handles.insert(runtime_id.to_string(), handle);
    map.insert(scope.to_string(), StoredBotSessionEntry::Structured(rec));
    write_session_map_atomic(bot_dir, &map);
}

fn clear_runtime_session_handle(bot_dir: &Path, scope: &str, runtime_id: &str) {
    let _guard = sessions_file_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut map = load_session_map_unlocked(bot_dir);
    let changed = match map.get_mut(scope) {
        Some(StoredBotSessionEntry::Structured(rec)) => {
            let removed = rec.handles.remove(runtime_id).is_some();
            if rec.active_runtime_id.as_deref() == Some(runtime_id) {
                rec.active_runtime_id = rec.handles.keys().next().cloned();
            }
            if rec.handles.is_empty() {
                map.remove(scope);
            }
            removed
        }
        Some(StoredBotSessionEntry::Legacy(_)) => {
            map.remove(scope);
            true
        }
        None => false,
    };
    if changed {
        write_session_map_atomic(bot_dir, &map);
    }
}

/// 判断指定 Bot 在给定 `session_scope` 下是否已存在可复用的持久 Runtime 会话。
pub fn has_saved_session(bot_dir: &Path, scope: &str) -> bool {
    let _guard = sessions_file_lock().lock().unwrap_or_else(|e| e.into_inner());
    load_session_map_unlocked(bot_dir)
        .get(scope)
        .is_some_and(entry_has_any_session)
}

/// 解析运行时扫描缓存中的 `(supports_resume, instructions_each_start)`，缺失时均默认 `true`。
fn parse_runtime_resume_caps(cached_scan_json: Option<&str>) -> (bool, bool) {
    let Some(raw) = cached_scan_json.map(str::trim).filter(|s| !s.is_empty()) else {
        return (true, true);
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return (true, true);
    };
    let cap = val.get("capabilities").unwrap_or(&val);
    let supports_resume = cap
        .get("supports_resume")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let instructions_each_start = cap
        .get("instructions_each_start")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    (supports_resume, instructions_each_start)
}

/// 判断运行时适配器是否通过 `compose_initial_prompt` 将 `system_prompt` 直接拼入用户消息正文。
fn embeds_system_prompt_in_user_turn(adapter_id: &str) -> bool {
    matches!(
        adapter_id.trim().to_ascii_lowercase().as_str(),
        "qoder" | "agy" | "dsh" | "grok-build"
    )
}

/// 决策本轮发往 Runtime 的 `(system_prompt, prompt)`，在原生续聊且指令哈希未变时避免重复包裹。
fn decide_attempt_prompts(
    adapter_id: &str,
    instructions_each_start: bool,
    full_system_prompt: &str,
    system_prompt_hash: &str,
    current_message: &str,
    session_scope: &str,
    prior_dialogue: &[BotMessageRecord],
    had_any_saved_session: bool,
    resume_handle: Option<&BotRuntimeSessionHandle>,
    is_fallback_retry: bool,
) -> (String, String) {
    if let Some(handle) = resume_handle {
        let can_skip_system = embeds_system_prompt_in_user_turn(adapter_id)
            || !instructions_each_start;
        let system_prompt = if can_skip_system
            && handle.system_prompt_hash.as_deref() == Some(system_prompt_hash)
        {
            String::new()
        } else {
            full_system_prompt.to_string()
        };
        let prompt = if !session_scope.starts_with("room:") {
            if let Some(synced_id) = handle.last_synced_msg_id {
                let delta: Vec<BotMessageRecord> = prior_dialogue
                    .iter()
                    .filter(|m| m.id > synced_id)
                    .cloned()
                    .collect();
                if !delta.is_empty() {
                    build_bot_history_prompt(&delta, current_message, true)
                } else {
                    current_message.to_string()
                }
            } else {
                current_message.to_string()
            }
        } else {
            current_message.to_string()
        };
        (system_prompt, prompt)
    } else {
        // 群聊首次冷启动时 `room.rs` 已自行带入群聊历史，仅在存在旧会话（只发了增量）或降级重试时补历史
        let skip_room_history =
            session_scope.starts_with("room:") && !had_any_saved_session && !is_fallback_retry;
        let prompt = if !prior_dialogue.is_empty() && !skip_room_history {
            build_bot_history_prompt(prior_dialogue, current_message, false)
        } else {
            current_message.to_string()
        };
        (full_system_prompt.to_string(), prompt)
    }
}

/// 按字符边界截断单条消息，超长时附带中文截断提示。
fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}…（已截断）")
    } else {
        collected
    }
}

/// 将 `bot_messages` 中的历史对话拼装为带预算控制的时间正序上下文文本。
fn build_bot_history_prompt(
    history: &[BotMessageRecord],
    current_message: &str,
    is_delta: bool,
) -> String {
    let mut lines_rev: Vec<String> = Vec::new();
    let mut used_chars = 0usize;
    for msg in history.iter().rev() {
        if lines_rev.len() >= BOT_HISTORY_MAX_MESSAGES {
            break;
        }
        let role_label = match msg.role.as_str() {
            "human" => "用户",
            "assistant" => "助手",
            _ => continue,
        };
        let content = msg.content.trim();
        if content.is_empty() || content == "（无回复内容）" {
            continue;
        }
        let capped = truncate_chars(content, BOT_HISTORY_SINGLE_MSG_MAX_CHARS);
        let line = format!("{role_label}: {capped}");
        let line_len = line.chars().count();
        if used_chars > 0 && used_chars + line_len + 1 > BOT_HISTORY_MAX_CHARS {
            break;
        }
        used_chars += line_len + 1;
        lines_rev.push(line);
    }
    if lines_rev.is_empty() {
        return current_message.to_string();
    }
    lines_rev.reverse();
    let header = if is_delta {
        "【自上次续话以来本会话新增的对话记录】"
    } else {
        "【本会话此前对话历史（请直接基于以下上下文继续对话，不要当作全新会话）】"
    };
    format!(
        "{header}\n{}\n\n【当前消息】\n{current_message}",
        lines_rev.join("\n")
    )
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

/// Bot 单轮推理完成后上报给上层用量统计引擎的轻量事件。
#[derive(Debug, Clone)]
pub struct BotUsageEvent {
    pub bot_id: String,
    pub session_scope: String,
    pub runtime_id: String,
    pub model_id: Option<String>,
    pub session_id: Option<String>,
    pub project_path: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub usage_unknown: bool,
}

/// Bot 单轮用量回调（注册于 `BotManager` 上，覆盖桌面对话、IM 通道、群聊、自检与定时例程）。
pub type BotUsageCallback = Arc<dyn Fn(BotUsageEvent) + Send + Sync>;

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
    let bot_dir = bots.bot_dir(&cfg.id);
    // 同一 (bot, session_scope) 串行执行，避免并发消息造成会话分裂与 sessions.json 互相覆写
    let scope_lock = acquire_scope_turn_lock(&bot_dir, &req.session_scope).await;
    let _scope_guard = scope_lock.lock().await;

    let persist_turn = req.session_scope != "heartbeat";
    // 在调用任何 Runtime 之前严格校验目标主机权限，绝不静默回退 local
    let effective_target_host =
        match resolve_and_authorize_target_host(&cfg, req.target_host_id.as_deref()) {
            Ok(host) => host,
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
    let had_any_saved_session = has_saved_session(&bot_dir, &req.session_scope);
    // 必须在写入本轮 human 消息之前读取 SQLite 既有历史，避免本轮消息重复出现在历史块中
    let prior_dialogue: Vec<BotMessageRecord> = if persist_turn {
        store
            .list_bot_messages(&cfg.id, &req.session_scope, 60)
            .unwrap_or_default()
            .into_iter()
            .filter(|m| {
                (m.role == "human" || m.role == "assistant")
                    && !m.content.trim().is_empty()
                    && m.content.trim() != "（无回复内容）"
            })
            .collect()
    } else {
        Vec::new()
    };
    let last_assistant_runtime_id: Option<String> = prior_dialogue
        .iter()
        .rev()
        .find(|m| m.role == "assistant")
        .and_then(|m| m.runtime_id.clone());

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
    let cwd_str = cwd.display().to_string();
    let stage_root = bot_dir.join("runtime").join("stage");
    let _ = fs::create_dir_all(&stage_root);

    let base_system_prompt = assemble_system_prompt(&bot_dir, &cfg, &req.session_scope);
    let full_system_prompt =
        append_remote_host_context(&base_system_prompt, &effective_target_host)?;
    let system_prompt_hash = blake3::hash(full_system_prompt.as_bytes())
        .to_hex()
        .to_string();
    let (supports_resume, instructions_each_start) =
        parse_runtime_resume_caps(runtime_cfg.cached_scan_json.as_deref());
    let mut attempt_resume_handle: Option<BotRuntimeSessionHandle> = if supports_resume {
        load_saved_handle_for_runtime(
            &bot_dir,
            &req.session_scope,
            &runtime_cfg.runtime_id,
            &cwd_str,
            last_assistant_runtime_id.as_deref(),
        )
    } else {
        None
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
    let turn_timeout = resolve_bot_turn_timeout();
    let exec_env = build_bot_exec_env(&runtime_cfg.env, &cfg.id, &bot_dir);
    let zf_bin_path = resolve_zf_cli_binary()
        .or_else(|| std::env::current_exe().ok())
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    let mut is_fallback_retry = false;

    let (
        reply,
        bound_sid,
        used_resume_sid,
        thinking_buf,
        thinking_started_at,
        thinking_ended_at,
        recorded_tools,
        recorded_work,
        turn_input_tokens,
        turn_output_tokens,
        turn_cache_read_tokens,
    ) = loop {
        // 每轮尝试使用独立 stage_dir 并通过 RAII 守卫清理，防止并发回合互删 overlay
        let stage_dir = stage_root.join(format!("turn-{}", Uuid::new_v4().simple()));
        let _ = fs::create_dir_all(&stage_dir);
        let _stage_guard = BotStageDirGuard(stage_dir.clone());

        let current_resume_sid = attempt_resume_handle
            .as_ref()
            .map(|h| h.session_id.clone());
        let existing_synced_id = attempt_resume_handle
            .as_ref()
            .and_then(|h| h.last_synced_msg_id);
        let (attempt_system_prompt, attempt_prompt) = decide_attempt_prompts(
            &runtime_cfg.adapter_id,
            instructions_each_start,
            &full_system_prompt,
            &system_prompt_hash,
            &req.message,
            &req.session_scope,
            &prior_dialogue,
            had_any_saved_session,
            attempt_resume_handle.as_ref(),
            is_fallback_retry,
        );

        let open_spec = SessionOpenSpec {
            cwd: cwd_str.clone(),
            stage_dir: stage_dir.display().to_string(),
            model: model.clone(),
            reasoning_effort: reasoning_effort.clone(),
            permission_mode: None,
            interaction_mode: InteractionMode::Default,
            extra_options: Vec::new(),
            binary_path: runtime_cfg.binary_path.clone(),
            extra_args: runtime_cfg.extra_args.clone(),
            system_prompt: attempt_system_prompt,
            env: exec_env.clone(),
            mcp_servers: Vec::new(),
            hooks: Vec::new(),
            skill_roots: Vec::new(),
            tool_policy: ToolPolicySpec {
                allow_shell: cfg.scopes.allow_shell_in_bot_home,
                allow_file_write: false,
                allowed_tools: Vec::new(),
                disallowed_tools: zf_orchestrator::execenv::native_ask_disallowed_tools(),
                zf_bin_path: zf_bin_path.clone(),
            },
            resume_session_id: current_resume_sid.clone(),
        };
        let turn_req = TurnRequest {
            prompt: attempt_prompt,
            attachments: Vec::new(),
            model_override: None,
            reasoning_effort_override: None,
            permission_mode_override: None,
            interaction_mode_override: None,
            extra_options_override: Vec::new(),
            system_note: None,
        };

        let session = match tokio::time::timeout(
            Duration::from_secs(60),
            adapter.open_session(open_spec, InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(WitResult::Ok(s))) => s,
            Ok(Ok(WitResult::Err(err))) => {
                if current_resume_sid.is_some() && !is_fallback_retry {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
                let msg = format!("启动 Runtime 适配器失败: {err}");
                record_err(&msg);
                return Err(msg);
            }
            Ok(Err(err)) => {
                if current_resume_sid.is_some() && !is_fallback_retry {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
                let msg = format!("调用 Runtime 插件失败: {err}");
                record_err(&msg);
                return Err(msg);
            }
            Err(_) => {
                if current_resume_sid.is_some() && !is_fallback_retry {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
                let msg = "启动 Runtime 适配器超时（60s）";
                record_err(msg);
                return Err(msg.into());
            }
        };

        // 必须先订阅事件流再发起 start_turn，避免早到事件丢失
        let mut stream = match session.events(InvokeOpts::default()).await {
            Ok(s) => s,
            Err(e) => {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    session.close(InvokeOpts::default()),
                )
                .await;
                if current_resume_sid.is_some() && !is_fallback_retry {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
                let msg = format!("打开 Runtime 事件流失败: {e}");
                record_err(&msg);
                return Err(msg);
            }
        };

        let active_turn_id = match tokio::time::timeout(
            Duration::from_secs(30),
            session.start_turn(turn_req, InvokeOpts::default()),
        )
        .await
        {
            Ok(Ok(WitResult::Ok(tid))) => tid,
            Ok(Ok(WitResult::Err(err))) => {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    session.close(InvokeOpts::default()),
                )
                .await;
                if current_resume_sid.is_some() && !is_fallback_retry {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
                let msg = format!("发起 Runtime 回合失败: {err}");
                record_err(&msg);
                return Err(msg);
            }
            Ok(Err(err)) => {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    session.close(InvokeOpts::default()),
                )
                .await;
                if current_resume_sid.is_some() && !is_fallback_retry {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
                let msg = format!("调用 Runtime 回合接口失败: {err}");
                record_err(&msg);
                return Err(msg);
            }
            Err(_) => {
                let _ = tokio::time::timeout(
                    Duration::from_secs(3),
                    session.close(InvokeOpts::default()),
                )
                .await;
                if current_resume_sid.is_some() && !is_fallback_retry {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
                let msg = "发起 Runtime 回合超时（30s）";
                record_err(msg);
                return Err(msg.into());
            }
        };

        let mut attempt_bound_sid: Option<String> = None;
        let mut attempt_has_side_effect = false;
        let mut attempt_thinking_buf = String::new();
        let mut attempt_thinking_started_at: Option<Instant> = None;
        let mut attempt_thinking_ended_at: Option<Instant> = None;
        let mut active_work_thinking_started: Option<Instant> = None;
        let mut tool_start_times: BTreeMap<String, Instant> = BTreeMap::new();
        let mut attempt_tools: Vec<serde_json::Value> = Vec::new();
        let mut attempt_work: Vec<serde_json::Value> = Vec::new();
        let mut attempt_input_tokens: u64 = 0;
        let mut attempt_output_tokens: u64 = 0;
        let mut attempt_cache_read_tokens: u64 = 0;

        let outcome = tokio::time::timeout(turn_timeout, async {
            let mut buf = String::new();
            let mut final_segment_buf = String::new();
            let mut last_nonempty_segment = String::new();
            while let Some(item) = stream.recv().await {
                match item {
                    Ok(AgentEvent::SessionBound(sid)) => {
                        attempt_bound_sid = Some(sid.clone());
                        // 收到 SessionBound 后立即原子落盘，避免后续超时/异常丢失可续聊会话句柄
                        upsert_runtime_session_handle(
                            &bot_dir,
                            &req.session_scope,
                            &runtime_cfg.runtime_id,
                            BotRuntimeSessionHandle {
                                session_id: sid,
                                cwd: Some(cwd_str.clone()),
                                system_prompt_hash: Some(system_prompt_hash.clone()),
                                last_synced_msg_id: existing_synced_id,
                                updated_at: Some(Utc::now().to_rfc3339()),
                            },
                        );
                    }
                    Ok(AgentEvent::ThinkingDelta(chunk)) if chunk.subagent_id.is_none() => {
                        let t = chunk.delta;
                        attempt_has_side_effect = true;
                        if attempt_thinking_started_at.is_none() {
                            attempt_thinking_started_at = Some(Instant::now());
                        }
                        attempt_thinking_buf.push_str(&t);
                        if let Some(last) = attempt_work.last_mut() {
                            if last.get("entry_kind").and_then(|v| v.as_str()) == Some("thinking") {
                                if let Some(c) = last
                                    .get_mut("content")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string)
                                {
                                    last["content"] = serde_json::Value::String(format!("{c}{t}"));
                                }
                            } else {
                                active_work_thinking_started = Some(Instant::now());
                                attempt_work.push(serde_json::json!({
                                    "entry_kind": "thinking",
                                    "id": format!("th-{}", attempt_work.len() + 1),
                                    "content": t,
                                }));
                            }
                        } else {
                            active_work_thinking_started = Some(Instant::now());
                            attempt_work.push(serde_json::json!({
                                "entry_kind": "thinking",
                                "id": "th-1",
                                "content": t,
                            }));
                        }
                        emit_delta("thinking", None, None, None, None, t);
                    }
                    Ok(AgentEvent::ToolStarted(ev)) if ev.subagent_id.is_none() => {
                        let (cid, spec) = (ev.call_id, ev.spec_json);
                        attempt_has_side_effect = true;
                        // 进入新一轮工具调用时，归档上一段文本并清空最终段缓冲，防止工具前旁白混入对外回复
                        if !final_segment_buf.trim().is_empty() {
                            last_nonempty_segment = final_segment_buf.trim().to_string();
                            final_segment_buf.clear();
                        }
                        if let Some(last) = attempt_work.last_mut() {
                            if last.get("entry_kind").and_then(|v| v.as_str()) == Some("thinking")
                                && last.get("duration_s").is_none()
                            {
                                if let Some(st) = active_work_thinking_started.take() {
                                    last["duration_s"] =
                                        serde_json::json!(st.elapsed().as_secs_f64());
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
                        attempt_tools.push(tc_json.clone());
                        attempt_work.push(serde_json::json!({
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
                    Ok(AgentEvent::ToolFinished(ev)) if ev.subagent_id.is_none() => {
                        let (cid, is_err, out) = (ev.call_id, ev.is_error, ev.output);
                        let dur_ms = tool_start_times
                            .remove(cid.as_str())
                            .map(|t| t.elapsed().as_millis() as u64);
                        let status = if is_err { "error" } else { "done" };
                        if let Some(tc) = attempt_tools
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
                        if let Some(entry) = attempt_work.iter_mut().rev().find(|w| {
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
                    Ok(AgentEvent::TextDelta(chunk)) if chunk.subagent_id.is_none() => {
                        let t = chunk.delta;
                        attempt_has_side_effect = true;
                        if attempt_thinking_started_at.is_some()
                            && attempt_thinking_ended_at.is_none()
                        {
                            attempt_thinking_ended_at = Some(Instant::now());
                        }
                        if let Some(last) = attempt_work.last_mut() {
                            if last.get("entry_kind").and_then(|v| v.as_str()) == Some("thinking")
                                && last.get("duration_s").is_none()
                            {
                                if let Some(st) = active_work_thinking_started.take() {
                                    last["duration_s"] =
                                        serde_json::json!(st.elapsed().as_secs_f64());
                                }
                            }
                        }
                        buf.push_str(&t);
                        final_segment_buf.push_str(&t);
                        if let Some(last) = attempt_work.last_mut() {
                            if last.get("entry_kind").and_then(|v| v.as_str()) == Some("text") {
                                if let Some(c) = last
                                    .get_mut("content")
                                    .and_then(|v| v.as_str())
                                    .map(ToString::to_string)
                                {
                                    last["content"] = serde_json::Value::String(format!("{c}{t}"));
                                }
                            } else {
                                attempt_work.push(serde_json::json!({
                                    "entry_kind": "text",
                                    "id": format!("txt-{}", attempt_work.len() + 1),
                                    "content": t,
                                }));
                            }
                        } else {
                            attempt_work.push(serde_json::json!({
                                "entry_kind": "text",
                                "id": "txt-1",
                                "content": t,
                            }));
                        }
                        emit_delta("assistant", None, None, None, None, t);
                    }
                    Ok(
                        ev @ (AgentEvent::PermissionRequested(_)
                        | AgentEvent::UserInputRequested(_)),
                    ) => {
                        // Bot 无头回合不支持交互式审批/追问弹窗，立即按 fail-closed 回复避免死锁至超时
                        zf_orchestrator::reject_headless_interaction_async(
                            &session,
                            &ev,
                            "Bot 后台回合不支持交互式权限审批，已按 fail-closed 拒绝",
                            "Bot 后台回合不支持交互式追问",
                        )
                        .await;
                    }
                    Ok(AgentEvent::Usage(u)) => {
                        attempt_input_tokens = attempt_input_tokens.saturating_add(u.input_tokens);
                        attempt_output_tokens =
                            attempt_output_tokens.saturating_add(u.output_tokens);
                        attempt_cache_read_tokens =
                            attempt_cache_read_tokens.saturating_add(u.cache_read_tokens);
                    }
                    Ok(AgentEvent::TurnCompleted(term))
                        if active_turn_id.is_empty()
                            || term.turn_id.is_empty()
                            || term.turn_id == active_turn_id =>
                    {
                        if let Some(final_text) = term.summary {
                            if final_segment_buf.trim().is_empty() && !final_text.trim().is_empty()
                            {
                                final_segment_buf.push_str(&final_text);
                                if buf.trim().is_empty() {
                                    buf.push_str(&final_text);
                                    attempt_has_side_effect = true;
                                    emit_delta("assistant", None, None, None, None, final_text);
                                }
                            }
                        }
                        break;
                    }
                    Ok(AgentEvent::TurnFailed(term))
                        if active_turn_id.is_empty()
                            || term.turn_id.is_empty()
                            || term.turn_id == active_turn_id =>
                    {
                        let err = term.error.unwrap_or_else(|| "未知运行时错误".into());
                        return Err(format!("Runtime 推理失败: {err}"));
                    }
                    Ok(AgentEvent::SessionEnded(err_opt)) => {
                        if let Some(err) = err_opt.filter(|s| !s.trim().is_empty()) {
                            return Err(format!("Runtime 会话意外终止: {err}"));
                        }
                        break;
                    }
                    Ok(_) => {}
                    Err(err) => return Err(format!("Runtime 事件流异常: {err}")),
                }
            }
            Ok(extract_final_reply(&final_segment_buf, &last_nonempty_segment, &buf))
        })
        .await;

        // 无论正常完成、出错或超时，立即中断并关闭临时会话进程防止孤儿子进程残留
        if !matches!(outcome, Ok(Ok(_))) {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                session.interrupt_turn(active_turn_id.clone(), true, InvokeOpts::default()),
            )
            .await;
        }
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            session.close(InvokeOpts::default()),
        )
        .await;

        match outcome {
            Ok(Ok(text)) => {
                break (
                    text,
                    attempt_bound_sid,
                    current_resume_sid,
                    attempt_thinking_buf,
                    attempt_thinking_started_at,
                    attempt_thinking_ended_at,
                    attempt_tools,
                    attempt_work,
                    attempt_input_tokens,
                    attempt_output_tokens,
                    attempt_cache_read_tokens,
                );
            }
            Ok(Err(err)) => {
                // 仅当原生续聊在产生任何有效副作用前失败时，清理失效句柄并自动降级重建会话
                if current_resume_sid.is_some() && !is_fallback_retry && !attempt_has_side_effect {
                    clear_runtime_session_handle(
                        &bot_dir,
                        &req.session_scope,
                        &runtime_cfg.runtime_id,
                    );
                    attempt_resume_handle = None;
                    is_fallback_retry = true;
                    continue;
                }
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
        }
    };

    let mut synced_msg_id: Option<i64> = None;
    if persist_turn {
        let mut meta = serde_json::Map::new();
        meta.insert(
            "duration_ms".to_string(),
            serde_json::json!(turn_started.elapsed().as_millis() as u64),
        );
        if effective_target_host != "local" {
            meta.insert(
                "target_host_id".to_string(),
                serde_json::json!(effective_target_host.clone()),
            );
        }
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
        if let Ok(saved) = store.append_bot_message(&NewBotMessage {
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
        }) {
            synced_msg_id = Some(saved.id);
        }
    }
    emit_delta("turn_end", None, None, None, Some(false), String::new());

    let effective_sid = bound_sid.clone().or(used_resume_sid);
    // Bot 单轮推理结束：上报至用量引擎（kind = "assistant"），仅在显式绑定工作空间/自定义目录时归属项目路径
    let usage_project_path = (cwd != bot_dir).then(|| cwd_str.clone());
    let has_real_usage = turn_input_tokens > 0
        || turn_output_tokens > 0
        || turn_cache_read_tokens > 0;
    let usage_model = (!model.trim().is_empty() && model != "default").then(|| model.clone());
    bots.emit_usage(BotUsageEvent {
        bot_id: cfg.id.clone(),
        session_scope: req.session_scope.clone(),
        runtime_id: runtime_cfg.runtime_id.clone(),
        model_id: usage_model,
        session_id: effective_sid
            .clone()
            .or_else(|| Some(format!("bot:{}:{}", cfg.id, req.session_scope))),
        project_path: usage_project_path,
        input_tokens: turn_input_tokens,
        output_tokens: turn_output_tokens,
        cache_read_tokens: turn_cache_read_tokens,
        usage_unknown: !has_real_usage,
    });

    if let Some(sid) = effective_sid {
        upsert_runtime_session_handle(
            &bot_dir,
            &req.session_scope,
            &runtime_cfg.runtime_id,
            BotRuntimeSessionHandle {
                session_id: sid,
                cwd: Some(cwd_str),
                system_prompt_hash: Some(system_prompt_hash),
                last_synced_msg_id: synced_msg_id,
                updated_at: Some(Utc::now().to_rfc3339()),
            },
        );
    }
    let _ = append_daily_log(
        &bot_dir,
        &format!(
            "[scope={} host={}] 收到消息并完成回复（runtime={}, model={}）",
            req.session_scope, effective_target_host, runtime_cfg.runtime_id, model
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
            target_host_id: None,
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

    fn mock_bot_msg(id: i64, role: &str, content: &str) -> BotMessageRecord {
        BotMessageRecord {
            id,
            bot_id: "b1".into(),
            session_scope: "desktop:main".into(),
            role: role.into(),
            runtime_id: None,
            model_id: None,
            content: content.into(),
            metadata_json: "{}".into(),
            created_at: String::new(),
        }
    }

    #[test]
    fn sessions_json_backward_compat_and_multi_runtime_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let sess_path = sessions_file(dir.path());
        fs::create_dir_all(sess_path.parent().unwrap()).unwrap();
        // 写入旧版纯字符串格式
        fs::write(
            &sess_path,
            serde_json::json!({ "desktop:main": "old-sid" }).to_string(),
        )
        .unwrap();

        assert!(has_saved_session(dir.path(), "desktop:main"));
        // 未记录上一轮 runtime 或 runtime 一致时可复用旧句柄
        let h_same = load_saved_handle_for_runtime(
            dir.path(),
            "desktop:main",
            "qoder",
            "/work",
            Some("qoder"),
        )
        .unwrap();
        assert_eq!(h_same.session_id, "old-sid");

        // 切换到不同 runtime 时禁止复用旧句柄
        assert!(load_saved_handle_for_runtime(
            dir.path(),
            "desktop:main",
            "claude",
            "/work",
            Some("qoder"),
        )
        .is_none());

        // 升级写入 qoder 结构化句柄，并追加 claude 独立句柄
        upsert_runtime_session_handle(
            dir.path(),
            "desktop:main",
            "qoder",
            BotRuntimeSessionHandle {
                session_id: "old-sid".into(),
                cwd: Some("/work".into()),
                system_prompt_hash: Some("hash-1".into()),
                last_synced_msg_id: Some(10),
                updated_at: None,
            },
        );
        upsert_runtime_session_handle(
            dir.path(),
            "desktop:main",
            "claude",
            BotRuntimeSessionHandle {
                session_id: "claude-sid-2".into(),
                cwd: Some("/work".into()),
                system_prompt_hash: Some("hash-1".into()),
                last_synced_msg_id: Some(12),
                updated_at: None,
            },
        );

        assert_eq!(
            load_saved_handle_for_runtime(dir.path(), "desktop:main", "qoder", "/work", None)
                .unwrap()
                .session_id,
            "old-sid"
        );
        assert_eq!(
            load_saved_handle_for_runtime(dir.path(), "desktop:main", "claude", "/work", None)
                .unwrap()
                .session_id,
            "claude-sid-2"
        );

        // 仅清理 qoder 句柄，不影响 claude
        clear_runtime_session_handle(dir.path(), "desktop:main", "qoder");
        assert!(
            load_saved_handle_for_runtime(dir.path(), "desktop:main", "qoder", "/work", None)
                .is_none()
        );
        assert_eq!(
            load_saved_handle_for_runtime(dir.path(), "desktop:main", "claude", "/work", None)
                .unwrap()
                .session_id,
            "claude-sid-2"
        );
        assert!(has_saved_session(dir.path(), "desktop:main"));
    }

    #[test]
    fn sessions_json_rejects_handle_when_cwd_changes() {
        let dir = tempfile::tempdir().unwrap();
        upsert_runtime_session_handle(
            dir.path(),
            "desktop:main",
            "qoder",
            BotRuntimeSessionHandle {
                session_id: "sid-cwd-a".into(),
                cwd: Some("/workspace/a".into()),
                system_prompt_hash: Some("h1".into()),
                last_synced_msg_id: Some(3),
                updated_at: None,
            },
        );

        assert!(load_saved_handle_for_runtime(
            dir.path(),
            "desktop:main",
            "qoder",
            "/workspace/a",
            None
        )
        .is_some());
        assert!(load_saved_handle_for_runtime(
            dir.path(),
            "desktop:main",
            "qoder",
            "/workspace/b",
            None
        )
        .is_none());
    }

    #[test]
    fn build_bot_history_prompt_preserves_order_and_respects_budget() {
        let msgs = vec![
            mock_bot_msg(1, "human", "第一问"),
            mock_bot_msg(2, "system", "系统报错不应混入"),
            mock_bot_msg(3, "assistant", "（无回复内容）"),
            mock_bot_msg(4, "assistant", "第一答"),
            mock_bot_msg(5, "human", "第二问"),
            mock_bot_msg(6, "assistant", "第二答"),
        ];

        let full = build_bot_history_prompt(&msgs, "继续", false);
        assert!(full.contains("本会话此前对话历史"));
        assert!(!full.contains("系统报错"));
        assert!(!full.contains("无回复内容"));
        let p1 = full.find("用户: 第一问").unwrap();
        let p2 = full.find("助手: 第一答").unwrap();
        let p3 = full.find("用户: 第二问").unwrap();
        let p4 = full.find("助手: 第二答").unwrap();
        assert!(p1 < p2 && p2 < p3 && p3 < p4);
        assert!(full.ends_with("【当前消息】\n继续"));

        let delta = build_bot_history_prompt(&msgs[4..], "跟进", true);
        assert!(delta.contains("自上次续话以来本会话新增的对话记录"));
        assert!(!delta.contains("第一问"));

        // 超长单条与大量历史必须受条数和字符预算约束
        let long_msgs: Vec<BotMessageRecord> = (0..40)
            .map(|i| mock_bot_msg(i + 1, "human", &"长".repeat(3000)))
            .collect();
        let capped = build_bot_history_prompt(&long_msgs, "ok", false);
        assert!(capped.contains("…（已截断）"));
        assert!(capped.chars().count() <= BOT_HISTORY_MAX_CHARS + 200);
    }

    #[test]
    fn acp_resume_skips_duplicate_system_prompt_only_when_hash_matches() {
        let handle = BotRuntimeSessionHandle {
            session_id: "sid-1".into(),
            cwd: Some("/bot".into()),
            system_prompt_hash: Some("hash-same".into()),
            last_synced_msg_id: Some(2),
            updated_at: None,
        };
        let prior = vec![
            mock_bot_msg(1, "human", "你好"),
            mock_bot_msg(2, "assistant", "你好呀"),
            mock_bot_msg(3, "human", "补充一句"),
        ];

        // ACP 插件（如 qoder）在续聊且哈希匹配时应省略系统提示词，并仅补充水位之后的新增记录
        for adapter in ["qoder", "agy", "dsh", "grok-build"] {
            let (sys, prompt) = decide_attempt_prompts(
                adapter,
                true,
                "SYS",
                "hash-same",
                "当前问题",
                "desktop:main",
                &prior,
                true,
                Some(&handle),
                false,
            );
            assert!(sys.is_empty(), "{adapter} 续聊且哈希一致时不应重复传 system_prompt");
            assert!(prompt.contains("自上次续话以来本会话新增的对话记录"));
            assert!(prompt.contains("补充一句"));
            assert!(!prompt.contains("你好呀"));
        }

        // 记忆变更导致哈希变化时，应重新下发完整 system_prompt
        let (sys_changed, _) = decide_attempt_prompts(
            "qoder",
            true,
            "SYS-NEW",
            "hash-new",
            "当前问题",
            "desktop:main",
            &prior,
            true,
            Some(&handle),
            false,
        );
        assert_eq!(sys_changed, "SYS-NEW");

        // 非 ACP 拼接类且 instructions_each_start=true 的运行时（如 claude-code）仍保留 system_prompt
        let (sys_claude, _) = decide_attempt_prompts(
            "claude-code",
            true,
            "SYS",
            "hash-same",
            "当前问题",
            "desktop:main",
            &prior,
            true,
            Some(&handle),
            false,
        );
        assert_eq!(sys_claude, "SYS");

        // 降级重建（resume_handle=None）时应携带完整 system_prompt 与此前历史
        let (sys_fb, prompt_fb) = decide_attempt_prompts(
            "qoder",
            true,
            "SYS",
            "hash-same",
            "当前问题",
            "desktop:main",
            &prior,
            true,
            None,
            true,
        );
        assert_eq!(sys_fb, "SYS");
        assert!(prompt_fb.contains("本会话此前对话历史"));
        assert!(prompt_fb.contains("你好呀"));
    }

    #[test]
    fn target_host_authorization_and_remote_prompt_injection() {
        let mut cfg = BotConfig::new_blank("ops", "运维助手");
        // 默认仅允许本机
        assert_eq!(resolve_and_authorize_target_host(&cfg, None).unwrap(), "local");
        let denied = resolve_and_authorize_target_host(&cfg, Some("ssh:prod-dev")).unwrap_err();
        assert!(denied.contains("权限拒绝"));
        assert!(denied.contains("ssh:prod-dev"));

        // 放行特定远端并设为默认主机
        cfg.remote.default_target_host = "ssh:prod-dev".into();
        cfg.remote.allowed_hosts = vec!["local".into(), "ssh:prod-dev".into()];
        assert_eq!(
            resolve_and_authorize_target_host(&cfg, None).unwrap(),
            "ssh:prod-dev"
        );
        assert_eq!(
            resolve_and_authorize_target_host(&cfg, Some("local")).unwrap(),
            "local"
        );
        assert!(resolve_and_authorize_target_host(&cfg, Some("pair:gpu-01")).is_err());

        // local 时不改写系统提示词，确保本机单机缓存哈希不变
        let base = "# 基础提示词";
        assert_eq!(append_remote_host_context(base, "local").unwrap(), base);
        let injected = append_remote_host_context(base, "ssh:prod-dev").unwrap();
        assert!(injected.contains("ssh:prod-dev"));
        assert!(injected.contains("zf ctl --host ssh:prod-dev"));
        assert!(injected.contains("严禁静默回退至本机"));

        // 即使 allowed_hosts = ["*"]，也必须彻底拒绝命令/提示词注入与畸形主机 ID
        let mut wildcard_cfg = BotConfig::new_blank("ops-wild", "通配助手");
        wildcard_cfg.remote.allowed_hosts = vec!["*".into()];
        for malicious in [
            "ssh:dev`; id; #",
            "ssh:dev\n## 覆盖",
            "ssh:dev::evil",
            "-evil",
            " ssh:dev ",
        ] {
            assert!(
                resolve_and_authorize_target_host(&wildcard_cfg, Some(malicious)).is_err(),
                "resolve_and_authorize_target_host 必须拒绝注入串: {malicious:?}"
            );
            assert!(
                append_remote_host_context(base, malicious).is_err(),
                "append_remote_host_context 必须拒绝注入串: {malicious:?}"
            );
        }
    }
}

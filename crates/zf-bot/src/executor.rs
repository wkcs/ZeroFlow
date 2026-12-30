//! Bot 执行器：完全复用 `zeroflow:runtime@2.0.0` BYOS 插件，支持按场景 Profile 覆写与会话恢复。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zf_contracts::bot::BotConfig;
use zf_contracts::zeroflow_runtime::types::{AgentEvent, EnvPair, ExecRequest, ToolPolicySpec};
use zf_host::ZeroFlowZpfHost;
use zf_store::{ActionItemFilter, RuntimeConfigRecord, Store};
use zpf_codec::WitResult;
use zpf_sdk::InvokeOpts;

use crate::memory::{append_daily_log, assemble_system_prompt, read_memory_file};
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

/// 为 Bot 运行时子进程构造环境变量：强制注入 `ZF_BOT_ID`（防覆写），
/// 并在未显式指定时从 `<data_dir>/bots/<bot_id>` 推导注入 `ZEROFLOW_HOME`。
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
    // 强制覆盖为当前执行 Bot ID，确保子进程内调用 `zf ctl` 自动过护栏与审计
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
    env
}

/// 执行一轮 Bot 对话（完全复用 `zeroflow:runtime@2.0.0` 插件，不自建 LLM HTTP 客户端）。
pub async fn run_bot_turn(
    zpf_host: &ZeroFlowZpfHost,
    store: &Store,
    bots: &BotManager,
    req: BotTurnRequest,
) -> Result<BotTurnResponse, String> {
    let cfg = bots.get_bot_config(&req.bot_id)?;
    if !cfg.enabled {
        return Err(format!("Bot `{}` 已被禁用", cfg.id));
    }
    let bot_dir = bots.bot_dir(&cfg.id);
    let runtime_configs = store
        .list_runtime_configs()
        .map_err(|e| format!("读取运行时配置失败: {e}"))?;
    let (runtime_cfg, model, reasoning_effort) =
        resolve_runtime_candidate(&cfg, req.profile.as_deref(), &runtime_configs)?;

    let adapter = zpf_host
        .runtime_adapter(&runtime_cfg.adapter_id)
        .map_err(|e| format!("运行时插件 `{}` 未加载: {e}", runtime_cfg.adapter_id))?;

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
            zf_bin_path: std::env::var("ZF_BIN")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    std::env::current_exe()
                        .ok()
                        .map(|p| p.display().to_string())
                })
                .unwrap_or_default(),
        },
        resume_session_id,
    };

    let session = match tokio::time::timeout(
        Duration::from_secs(20),
        adapter.execute(exec_req, InvokeOpts::default()),
    )
    .await
    {
        Ok(Ok(WitResult::Ok(s))) => s,
        Ok(Ok(WitResult::Err(err))) => return Err(format!("启动 Runtime 适配器失败: {err}")),
        Ok(Err(err)) => return Err(format!("调用 Runtime 插件失败: {err}")),
        Err(_) => return Err("启动 Runtime 适配器超时（20s）".into()),
    };

    let mut stream = session
        .events(InvokeOpts::default())
        .await
        .map_err(|e| format!("打开 Runtime 事件流失败: {e}"))?;

    let mut bound_sid: Option<String> = None;
    let outcome = tokio::time::timeout(Duration::from_secs(120), async {
        let mut buf = String::new();
        while let Some(item) = stream.recv().await {
            match item {
                Ok(AgentEvent::SessionBound(sid)) => {
                    bound_sid = Some(sid);
                }
                Ok(AgentEvent::TextDelta(t)) => buf.push_str(&t),
                Ok(AgentEvent::Completed(opt)) => {
                    if let Some(final_text) = opt {
                        if buf.trim().is_empty() {
                            buf.push_str(&final_text);
                        }
                    }
                    break;
                }
                Ok(AgentEvent::Failed(err)) => return Err(format!("Runtime 推理失败: {err}")),
                Ok(_) => {}
                Err(err) => return Err(format!("Runtime 事件流异常: {err}")),
            }
        }
        Ok(buf)
    })
    .await;

    let reply = match outcome {
        Ok(Ok(text)) => text,
        Ok(Err(err)) => return Err(err),
        Err(_) => return Err("Bot 推理超时（120s）".into()),
    };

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

    let mut prompt = String::from(
        "请执行一次轻量周期自检。若当前没有需要用户立即关注的阻塞、到期行动项或异常，请仅回复静默标记。\n",
    );
    prompt.push_str(&format!(
        "静默标记: `{}`\n\n",
        cfg.work_mode.heartbeat.silence_token
    ));
    if !checklist.trim().is_empty() {
        prompt.push_str("## 自检清单\n");
        prompt.push_str(checklist.trim());
        prompt.push_str("\n\n");
    }
    prompt.push_str(&format!("## 当前未闭环行动项（共 {} 项）\n", active_actions.len()));
    for item in active_actions.iter().take(15) {
        prompt.push_str(&format!(
            "- [{}][{}] {} (owner={}:{})\n",
            item.priority.as_str(),
            item.status.as_str(),
            item.title,
            item.owner_kind,
            item.owner_ref
        ));
    }

    let resp = run_bot_turn(
        zpf_host,
        store,
        bots,
        BotTurnRequest {
            bot_id: cfg.id.clone(),
            message: prompt,
            session_scope: "heartbeat".to_string(),
            profile: Some("heartbeat".to_string()),
        },
    )
    .await?;

    let token = cfg.work_mode.heartbeat.silence_token.clone();
    let silent = resp.reply.trim() == token.trim();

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
}

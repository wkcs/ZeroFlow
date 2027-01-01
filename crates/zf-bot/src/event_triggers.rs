//! `EventTriggerDispatcher`：订阅 `WorkbenchBackend` 事件广播总线，
//! 匹配各启用 Bot 的 `work_mode.event_triggers[]`（支持前缀/通配匹配、冷却防抖与静默时段尊重）。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{FixedOffset, Utc};
use tokio::sync::Mutex;
use zf_contracts::prompts::{render_prompt_with_home, BotEventTriggerVm, PromptTemplate};
use zf_host::ZeroFlowZpfHost;
use zf_store::Store;

use crate::executor::{run_bot_turn, BotTurnRequest};
use crate::memory::{append_daily_log, resolve_prompt_home};
use crate::registry::BotManager;
use crate::scheduler::is_in_quiet_hours;

/// 事件载荷附带到提示词时的最大字符数，避免大事件撑爆上下文。
const MAX_EVENT_PAYLOAD_CHARS: usize = 2000;

/// 判断事件名是否命中触发器模式（大小写不敏感，自动归一化 `zeroflow://` 前缀）。
///
/// - `"*"` 匹配全部事件；
/// - 以 `*` 结尾（如 `"flow*"` / `"approval-*"`）按前缀匹配；
/// - 其余情况按精确相等匹配。
pub fn event_name_matches(pattern: &str, event_name: &str) -> bool {
    let p_raw = pattern.trim().to_ascii_lowercase();
    let e_raw = event_name.trim().to_ascii_lowercase();
    if p_raw.is_empty() || e_raw.is_empty() {
        return false;
    }
    let p = p_raw.strip_prefix("zeroflow://").unwrap_or(&p_raw);
    let e = e_raw.strip_prefix("zeroflow://").unwrap_or(&e_raw);
    if p.is_empty() || e.is_empty() {
        return false;
    }
    if p == "*" {
        return true;
    }
    if let Some(prefix) = p.strip_suffix('*') {
        return e.starts_with(prefix);
    }
    e == p
}

/// 纯函数冷却判定：未曾触发或距上次触发已满 `cooldown` 时返回 `true`。
pub fn should_fire_with_cooldown(
    last_fired: Option<Instant>,
    now: Instant,
    cooldown: Duration,
) -> bool {
    match last_fired {
        None => true,
        Some(prev) => now.saturating_duration_since(prev) >= cooldown,
    }
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…（已截断）")
    } else {
        head
    }
}

/// 事件驱动触发器分发器（挂载在 `zf daemon` 后台循环中）。
pub struct EventTriggerDispatcher {
    store: Store,
    bots: Arc<BotManager>,
    zpf_host: Arc<ZeroFlowZpfHost>,
    /// `(bot_id, trigger_id)` -> 最近一次触发时刻，用于冷却防抖。
    last_fired_at: Mutex<HashMap<(String, String), Instant>>,
}

impl EventTriggerDispatcher {
    pub fn new(
        store: Store,
        bots: Arc<BotManager>,
        zpf_host: Arc<ZeroFlowZpfHost>,
    ) -> Self {
        Self {
            store,
            bots,
            zpf_host,
            last_fired_at: Mutex::new(HashMap::new()),
        }
    }

    /// 处理一条来自 `WorkbenchBackend` 广播总线的事件。
    ///
    /// 所有命中的触发器会先记录冷却时间戳再通过 `tokio::spawn` 异步派发，
    /// 避免推理耗时阻塞广播接收循环。
    pub async fn handle_event(&self, event_name: &str, payload: &serde_json::Value) {
        let bots = self.bots.list_bots(None, true).unwrap_or_default();
        if bots.is_empty() {
            return;
        }
        // 与 BotScheduler 保持一致，默认东八区（Asia/Shanghai）
        let tz = FixedOffset::east_opt(8 * 3600).unwrap();
        let local_now = Utc::now().with_timezone(&tz);
        let payload_text = truncate_chars(
            &serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string()),
            MAX_EVENT_PAYLOAD_CHARS,
        );

        for summary in bots {
            let Ok(cfg) = self.bots.get_bot_config(&summary.id) else {
                continue;
            };
            if is_in_quiet_hours(&cfg.work_mode.quiet_hours, local_now) {
                continue;
            }
            for trigger in &cfg.work_mode.event_triggers {
                if !trigger.enabled {
                    continue;
                }
                let src = trigger.source.trim();
                if !src.is_empty() && src != "zeroflow_event" {
                    continue;
                }
                if !trigger
                    .events
                    .iter()
                    .any(|p| event_name_matches(p, event_name))
                {
                    continue;
                }

                let key = (cfg.id.clone(), trigger.id.clone());
                let cooldown = Duration::from_secs(trigger.cooldown_secs);
                let allowed = {
                    let mut guard = self.last_fired_at.lock().await;
                    let now = Instant::now();
                    let ok = should_fire_with_cooldown(guard.get(&key).copied(), now, cooldown);
                    if ok {
                        guard.insert(key, now);
                    }
                    ok
                };
                if !allowed {
                    continue;
                }

                let bot_dir = self.bots.bot_dir(&cfg.id);
                let vm = BotEventTriggerVm {
                    action_prompt: Some(trigger.action_prompt.trim())
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string),
                    event_name: event_name.to_string(),
                    trigger_id: trigger.id.clone(),
                    payload_json: payload_text.clone(),
                };
                let home = resolve_prompt_home(&bot_dir);
                let message =
                    render_prompt_with_home(home.as_deref(), PromptTemplate::BotEventTrigger, &vm)
                        .text;

                let zpf_host = Arc::clone(&self.zpf_host);
                let store = self.store.clone();
                let bots_mgr = Arc::clone(&self.bots);
                let bot_id = cfg.id.clone();
                let trigger_id = trigger.id.clone();
                let ev_name = event_name.to_string();

                tokio::spawn(async move {
                    let bot_dir = bots_mgr.bot_dir(&bot_id);
                    let res = run_bot_turn(
                        &zpf_host,
                        &store,
                        &bots_mgr,
                        BotTurnRequest {
                            bot_id: bot_id.clone(),
                            message,
                            session_scope: format!("event:{trigger_id}"),
                            profile: Some("background".to_string()),
                            display_message: None,
                            target_host_id: None,
                        },
                    )
                    .await;
                    match res {
                        Ok(resp) => {
                            let _ = append_daily_log(
                                &bot_dir,
                                &format!(
                                    "[event={ev_name} trigger={trigger_id}] 触发完成（runtime={}, model={}）",
                                    resp.runtime_id, resp.model
                                ),
                            );
                        }
                        Err(err) => {
                            let _ = append_daily_log(
                                &bot_dir,
                                &format!("[event={ev_name} trigger={trigger_id}] 触发失败: {err}"),
                            );
                        }
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_name_matches_supports_exact_prefix_and_wildcard() {
        assert!(event_name_matches("*", "flow-updated"));
        assert!(event_name_matches("flow*", "flow-updated"));
        assert!(event_name_matches("approval-*", "Approval-Updated"));
        assert!(event_name_matches("notification", " notification "));
        // 兼容 `zeroflow://` 广播事件前缀归一化
        assert!(event_name_matches("flow-updated", "zeroflow://flow-updated"));
        assert!(event_name_matches("approval-*", "zeroflow://approval-updated"));
        assert!(event_name_matches("zeroflow://notification", "notification"));
        assert!(!event_name_matches("flow-updated", "flow-created"));
        assert!(!event_name_matches("approval-*", "flow-updated"));
        assert!(!event_name_matches("", "flow-updated"));
        assert!(!event_name_matches("zeroflow://", "flow-updated"));
    }

    #[test]
    fn event_trigger_cooldown_prevents_rapid_refire() {
        let base = Instant::now();
        let cooldown = Duration::from_secs(60);
        // 首次必然允许触发
        assert!(should_fire_with_cooldown(None, base, cooldown));
        // 冷却期内拒绝重复触发
        assert!(!should_fire_with_cooldown(
            Some(base),
            base + Duration::from_secs(59),
            cooldown
        ));
        // 到达或超过冷却期允许再次触发
        assert!(should_fire_with_cooldown(
            Some(base),
            base + Duration::from_secs(60),
            cooldown
        ));
    }
}

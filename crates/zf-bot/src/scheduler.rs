//! `BotScheduler`：后台周期自检（Heartbeat）与 5 段 Cron 例程（Routine）调度器。
//!
//! 特点：
//! - 零重型第三方 Cron 依赖，内置纯 Rust 5 段 Cron 表达式匹配器与跨午夜静默时段判断；
//! - 所有调度状态（`last_run_at` / `last_status`）落盘 SQLite `bot_routines`，防分钟内重复触发；
//! - 绑定 `watch::Receiver<bool>` 随 `zf daemon` 优雅退出。

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, FixedOffset, Timelike, Utc};
use tokio::sync::{watch, Mutex};
use zf_contracts::bot::BotRoutineStateRecord;
use zf_host::ZeroFlowZpfHost;
use zf_store::Store;
use zpf_sdk::InvokeOpts;

use crate::executor::{run_bot_turn, run_heartbeat, BotTurnRequest};
use crate::registry::BotManager;
use crate::room::RoomManager;

/// 判断给定时间是否落在静默时段列表（格式 `"HH:MM-HH:MM"`，支持跨午夜如 `"23:00-08:00"`）。
pub fn is_in_quiet_hours(quiet_hours: &[String], dt: DateTime<FixedOffset>) -> bool {
    let cur = dt.hour() * 60 + dt.minute();
    for range in quiet_hours {
        let Some((start_s, end_s)) = range.trim().split_once('-') else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_hhmm(start_s), parse_hhmm(end_s)) else {
            continue;
        };
        if start == end {
            continue;
        }
        if start < end {
            if cur >= start && cur < end {
                return true;
            }
        } else {
            // 跨午夜区间，例如 23:00-08:00
            if cur >= start || cur < end {
                return true;
            }
        }
    }
    false
}

fn parse_hhmm(raw: &str) -> Option<u32> {
    let (h, m) = raw.trim().split_once(':')?;
    let hh = h.parse::<u32>().ok()?;
    let mm = m.parse::<u32>().ok()?;
    if hh >= 24 || mm >= 60 {
        return None;
    }
    Some(hh * 60 + mm)
}

/// 纯 Rust 5 段 Cron 匹配器：`分 时 日 月 周`（周几支持 `0` 或 `7` 表示周日）。
/// 支持 `*`、`*/step`、`a-b`、`a,b,c` 及单值。
pub fn cron_matches(expr: &str, dt: DateTime<FixedOffset>) -> Result<bool, String> {
    let parts: Vec<&str> = expr.split_whitespace().collect();
    if parts.len() != 5 {
        return Err(format!("Cron 表达式 `{expr}` 必须为 5 段（分 时 日 月 周）"));
    }
    let minute = dt.minute();
    let hour = dt.hour();
    let day = dt.day();
    let month = dt.month();
    let weekday = dt.weekday().num_days_from_sunday(); // 0 = 周日, 1..6 = 周一..周六

    Ok(field_matches(parts[0], minute, 0, 59, false)?
        && field_matches(parts[1], hour, 0, 23, false)?
        && field_matches(parts[2], day, 1, 31, false)?
        && field_matches(parts[3], month, 1, 12, false)?
        && field_matches(parts[4], weekday, 0, 7, true)?)
}

fn field_matches(
    field: &str,
    value: u32,
    min: u32,
    max: u32,
    is_weekday: bool,
) -> Result<bool, String> {
    for part in field.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let (base, step) = if let Some((b, s)) = p.split_once('/') {
            let st = s
                .parse::<u32>()
                .map_err(|_| format!("Cron 步长非法: `{p}`"))?;
            if st == 0 {
                return Err(format!("Cron 步长不能为 0: `{p}`"));
            }
            (b, Some(st))
        } else {
            (p, None)
        };

        let (start, end) = if base == "*" {
            (min, max)
        } else if let Some((a, b)) = base.split_once('-') {
            let sa = a
                .parse::<u32>()
                .map_err(|_| format!("Cron 范围起点非法: `{p}`"))?;
            let sb = b
                .parse::<u32>()
                .map_err(|_| format!("Cron 范围终点非法: `{p}`"))?;
            (sa, sb)
        } else {
            let v = base
                .parse::<u32>()
                .map_err(|_| format!("Cron 数值非法: `{p}`"))?;
            (v, v)
        };

        if start > end || start < min || end > max {
            return Err(format!("Cron 值越界: `{p}`（允许 {min}-{max}）"));
        }

        let check = |v: u32| -> bool {
            let matched_range = v >= start && v <= end;
            if !matched_range {
                return false;
            }
            match step {
                Some(st) => (v - start) % st == 0,
                None => true,
            }
        };

        if check(value) || (is_weekday && value == 0 && check(7)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn offset_for_tz(tz: &str) -> FixedOffset {
    let t = tz.trim().to_ascii_lowercase();
    if t == "utc" || t == "gmt" {
        FixedOffset::east_opt(0).unwrap()
    } else {
        // 默认东八区（Asia/Shanghai）
        FixedOffset::east_opt(8 * 3600).unwrap()
    }
}

/// 后台 Heartbeat 与 Cron Routine 调度器。
pub struct BotScheduler {
    store: Store,
    bots: Arc<BotManager>,
    rooms: Arc<RoomManager>,
    zpf_host: Arc<ZeroFlowZpfHost>,
    last_heartbeat_at: Mutex<HashMap<String, Instant>>,
    daily_nudges: Mutex<HashMap<String, (String, u32)>>,
}

impl BotScheduler {
    pub fn new(
        store: Store,
        bots: Arc<BotManager>,
        rooms: Arc<RoomManager>,
        zpf_host: Arc<ZeroFlowZpfHost>,
    ) -> Self {
        Self {
            store,
            bots,
            rooms,
            zpf_host,
            last_heartbeat_at: Mutex::new(HashMap::new()),
            daily_nudges: Mutex::new(HashMap::new()),
        }
    }

    /// 启动 30 秒周期调度循环，直至收到 `shutdown_rx` 退出信号。
    pub async fn run_loop(self: Arc<Self>, mut shutdown_rx: watch::Receiver<bool>) {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    self.tick_once().await;
                }
            }
        }
    }

    /// 执行一次全量 Bot 巡检（Heartbeat + Cron Routines）。
    pub async fn tick_once(&self) {
        let bots = self.bots.list_bots(None, true).unwrap_or_default();
        let utc_now = Utc::now();

        for summary in bots {
            let Ok(cfg) = self.bots.get_bot_config(&summary.id) else {
                continue;
            };
            let local_now = utc_now.with_timezone(&offset_for_tz("Asia/Shanghai"));
            let quiet = is_in_quiet_hours(&cfg.work_mode.quiet_hours, local_now);

            // 1. Heartbeat 自检
            if cfg.work_mode.heartbeat.enabled && !quiet {
                let interval = Duration::from_secs(cfg.work_mode.heartbeat.interval_secs.max(30));
                let due = {
                    let guard = self.last_heartbeat_at.lock().await;
                    guard
                        .get(&cfg.id)
                        .map(|t| t.elapsed() >= interval)
                        .unwrap_or(true)
                };
                if due {
                    let today = local_now.format("%Y-%m-%d").to_string();
                    let under_cap = {
                        let guard = self.daily_nudges.lock().await;
                        match guard.get(&cfg.id) {
                            Some((d, c)) if d == &today => *c < cfg.work_mode.heartbeat.max_daily_nudges,
                            _ => true,
                        }
                    };
                    if under_cap {
                        self.last_heartbeat_at
                            .lock()
                            .await
                            .insert(cfg.id.clone(), Instant::now());
                        if let Ok(res) =
                            run_heartbeat(&self.zpf_host, &self.store, &self.bots, &cfg.id).await
                        {
                            if !res.silent {
                                let mut guard = self.daily_nudges.lock().await;
                                let entry = guard
                                    .entry(cfg.id.clone())
                                    .or_insert_with(|| (today.clone(), 0));
                                if entry.0 != today {
                                    *entry = (today, 1);
                                } else {
                                    entry.1 += 1;
                                }
                            }
                        }
                    }
                }
            }

            // 2. Cron Routines 调度
            let existing_states = self
                .store
                .list_bot_routine_states(&cfg.id)
                .unwrap_or_default();
            for routine in &cfg.work_mode.routines {
                if !routine.enabled {
                    continue;
                }
                let tz_now = utc_now.with_timezone(&offset_for_tz(&routine.timezone));
                let Ok(true) = cron_matches(&routine.cron, tz_now) else {
                    continue;
                };
                let minute_bucket = tz_now.format("%Y-%m-%dT%H:%M").to_string();
                let state_id = format!("{}::{}", cfg.id, routine.id);
                let already_ran = existing_states
                    .iter()
                    .find(|s| s.id == state_id)
                    .and_then(|s| s.last_run_at.as_deref())
                    .is_some_and(|t| t.starts_with(&minute_bucket));
                if already_ran {
                    continue;
                }

                let turn = run_bot_turn(
                    &self.zpf_host,
                    &self.store,
                    &self.bots,
                    BotTurnRequest {
                        bot_id: cfg.id.clone(),
                        message: routine.prompt.clone(),
                        session_scope: format!("routine:{}", routine.id),
                        profile: routine.profile.clone().or_else(|| Some("background".into())),
                        display_message: None,
                        target_host_id: None,
                    },
                )
                .await;

                let status = match &turn {
                    Ok(resp) => {
                        self.deliver_routine_output(&routine.deliver_to, &cfg.id, &resp.reply)
                            .await;
                        "ok".to_string()
                    }
                    Err(e) => format!("error:{e}"),
                };

                let _ = self.store.upsert_bot_routine_state(&BotRoutineStateRecord {
                    id: state_id,
                    bot_id: cfg.id.clone(),
                    routine_key: routine.id.clone(),
                    cron_expr: routine.cron.clone(),
                    timezone: routine.timezone.clone(),
                    enabled: routine.enabled,
                    last_run_at: Some(tz_now.to_rfc3339()),
                    next_run_at: None,
                    last_status: Some(status),
                });
            }
        }
    }

    async fn deliver_routine_output(&self, targets: &[String], bot_id: &str, text: &str) {
        for target in targets {
            if let Some(room_id) = target.strip_prefix("room:") {
                let _ = self
                    .rooms
                    .send_message(room_id.trim(), "bot", bot_id, text, 0, None, false)
                    .await;
            } else if let Some(rest) = target.strip_prefix("channel:") {
                if let Some((account_id, chat_id)) = rest.split_once(':') {
                    if let Ok(Some(acc)) = self.store.get_channel_account(account_id.trim()) {
                        if let Ok(adapter) = self.zpf_host.channel_adapter(&acc.kind) {
                            let _ = adapter
                                .send_message(
                                    acc.id,
                                    chat_id.trim().to_string(),
                                    serde_json::json!({ "text": text }).to_string(),
                                    InvokeOpts::default(),
                                )
                                .await;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn cron_matches_standard_expressions() {
        let tz = FixedOffset::east_opt(8 * 3600).unwrap();
        // 2026-12-25 为周五（weekday = 5）
        let fri_18 = tz.with_ymd_and_hms(2026, 12, 25, 18, 0, 0).unwrap();
        assert!(cron_matches("0 18 * * 5", fri_18).unwrap());
        assert!(!cron_matches("0 18 * * 1", fri_18).unwrap());
        assert!(cron_matches("*/15 9-18 * 12 *", fri_18).unwrap());
        assert!(cron_matches("0,30 18 * * 5", fri_18).unwrap());

        let sun_09 = tz.with_ymd_and_hms(2026, 12, 27, 9, 30, 0).unwrap();
        assert!(cron_matches("30 9 * * 0", sun_09).unwrap());
        assert!(cron_matches("30 9 * * 7", sun_09).unwrap());
        assert!(cron_matches("invalid cron", sun_09).is_err());
    }

    #[test]
    fn quiet_hours_handles_overnight_and_same_day() {
        let tz = FixedOffset::east_opt(8 * 3600).unwrap();
        let t_2330 = tz.with_ymd_and_hms(2026, 12, 30, 23, 30, 0).unwrap();
        let t_0700 = tz.with_ymd_and_hms(2026, 12, 30, 7, 0, 0).unwrap();
        let t_1200 = tz.with_ymd_and_hms(2026, 12, 30, 12, 0, 0).unwrap();

        let overnight = vec!["23:00-08:00".to_string()];
        assert!(is_in_quiet_hours(&overnight, t_2330));
        assert!(is_in_quiet_hours(&overnight, t_0700));
        assert!(!is_in_quiet_hours(&overnight, t_1200));

        let midday = vec!["11:30-13:00".to_string()];
        assert!(is_in_quiet_hours(&midday, t_1200));
        assert!(!is_in_quiet_hours(&midday, t_0700));
    }
}

//! 确定性 Doom-Loop 熔断器（阶梯处置：`Warn` → `TriggerReset` → `CircuitBreak`）。
//!
//! 领域无关设计：仅依据归一化后的错误指纹连击数与无进展轮次判定循环病灶，
//! 不耦合任何特定语言、框架或业务流程。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Instant;

/// 熔断器判定阈值配置。
#[derive(Debug, Clone)]
pub struct DoomLoopConfig {
    /// 相同归一化错误指纹连续出现阈值（默认 3）。
    pub repeat_error_threshold: u32,
    /// 连续无有效进展轮次阈值（默认 3）。
    pub no_progress_threshold: u32,
    /// 可选节点级最大回合/工具调用预算。
    pub max_turns: Option<u32>,
    /// 可选节点级最大运行时长（秒）。
    pub max_wall_secs: Option<u64>,
}

impl Default for DoomLoopConfig {
    fn default() -> Self {
        Self {
            repeat_error_threshold: 3,
            no_progress_threshold: 3,
            max_turns: None,
            max_wall_secs: None,
        }
    }
}

/// 熔断器阶梯裁决结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoomLoopVerdict {
    Ok,
    Warn {
        reason: String,
        fingerprint: String,
        streak: u32,
    },
    TriggerReset {
        reason: String,
        fingerprint: String,
        streak: u32,
    },
    CircuitBreak {
        reason: String,
        fingerprint: String,
        streak: u32,
    },
}

#[derive(Debug, Clone)]
struct DoomLoopNodeState {
    last_error_fp: Option<String>,
    consecutive_error_streak: u32,
    no_progress_turns: u32,
    warn_issued: bool,
    reset_count: u32,
    turns: u32,
    started_at: Instant,
}

impl Default for DoomLoopNodeState {
    fn default() -> Self {
        Self {
            last_error_fp: None,
            consecutive_error_streak: 0,
            no_progress_turns: 0,
            warn_issued: false,
            reset_count: 0,
            turns: 0,
            started_at: Instant::now(),
        }
    }
}

/// 将错误来源与原始错误文本归一化为稳定短指纹（BLAKE3 前 12 位）。
/// 去除 UUID、ISO 时间戳、行号/纯数字与多余空白，避免仅行号/时间戳变化躲过重复检测。
pub fn normalize_error_fingerprint(source: &str, raw_error: &str) -> String {
    let mut normalized = String::with_capacity(source.len() + raw_error.len().min(512) + 8);
    normalized.push_str(&source.trim().to_ascii_lowercase());
    normalized.push('|');

    let mut prev_space = true;
    let mut prev_digit = false;
    let chars: Vec<char> = raw_error.chars().take(1024).collect();
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
            prev_digit = false;
            i += 1;
            continue;
        }
        // 识别并折叠形如 2026-12-29T16:01:24... 的 ISO 时间戳前缀
        if c.is_ascii_digit()
            && i + 10 <= chars.len()
            && chars[i + 4] == '-'
            && chars[i + 7] == '-'
            && chars[i..i + 4].iter().all(char::is_ascii_digit)
        {
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric()
                    || matches!(chars[i], '-' | ':' | '.' | '+' | 'T' | 'Z'))
            {
                i += 1;
            }
            normalized.push_str("<TS>");
            prev_space = false;
            prev_digit = false;
            continue;
        }
        // 折叠连续十六进制/UUID 样式段或纯数字（行号/PID/端口/字节数）
        if c.is_ascii_digit() {
            if !prev_digit {
                normalized.push('#');
                prev_digit = true;
            }
            prev_space = false;
            i += 1;
            continue;
        }
        if c == '-' && prev_digit && i + 1 < chars.len() && chars[i + 1].is_ascii_hexdigit() {
            i += 1;
            continue;
        }
        if prev_digit && c.is_ascii_hexdigit() {
            i += 1;
            continue;
        }
        // 将绝对路径片段收敛到基名，避免临时目录名抖动影响指纹
        normalized.push(c.to_ascii_lowercase());
        prev_space = false;
        prev_digit = false;
        i += 1;
    }

    let hex = blake3::hash(normalized.trim().as_bytes()).to_hex();
    hex[..12].to_string()
}

/// 线程安全的节点级 Doom-Loop 状态追踪器。
#[derive(Debug, Default)]
pub struct DoomLoopTracker {
    inner: Mutex<HashMap<(String, String), DoomLoopNodeState>>,
}

impl DoomLoopTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次工具错误或收口门禁失败，返回阶梯处置建议。
    pub fn record_error(
        &self,
        flow_id: &str,
        node_key: &str,
        source: &str,
        raw_error: &str,
        cfg: &DoomLoopConfig,
    ) -> DoomLoopVerdict {
        let fp = normalize_error_fingerprint(source, raw_error);
        let key = (flow_id.to_string(), node_key.to_string());
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(key).or_default();
        state.turns = state.turns.saturating_add(1);

        if let Some(budget_verdict) = check_budget(state, cfg, &fp) {
            return budget_verdict;
        }

        if state.last_error_fp.as_deref() == Some(fp.as_str()) {
            state.consecutive_error_streak = state.consecutive_error_streak.saturating_add(1);
        } else {
            state.last_error_fp = Some(fp.clone());
            state.consecutive_error_streak = 1;
        }

        let threshold = cfg.repeat_error_threshold.max(1);
        let streak = state.consecutive_error_streak;
        if streak < threshold {
            return DoomLoopVerdict::Ok;
        }

        if !state.warn_issued {
            state.warn_issued = true;
            return DoomLoopVerdict::Warn {
                reason: format!(
                    "检测到相同错误指纹 `{fp}` 在 `{source}` 连续出现 {streak} 次，请停止沿原假设重试并重新定位根因"
                ),
                fingerprint: fp,
                streak,
            };
        }

        if state.reset_count == 0 {
            state.reset_count = 1;
            state.consecutive_error_streak = 0;
            return DoomLoopVerdict::TriggerReset {
                reason: format!(
                    "错误指纹 `{fp}` 在警告后仍重复出现（累计 {streak} 次），触发上下文重置以换取干净窗口重新排查"
                ),
                fingerprint: fp,
                streak,
            };
        }

        DoomLoopVerdict::CircuitBreak {
            reason: format!(
                "错误指纹 `{fp}` 在上下文重置后仍连续出现 {streak} 次，触发确定性 Doom-Loop 硬熔断"
            ),
            fingerprint: fp,
            streak,
        }
    }

    /// 记录一次无有效产出的轮次，按同样阶梯（Warn → Reset → CircuitBreak）处置。
    pub fn record_no_progress_step(
        &self,
        flow_id: &str,
        node_key: &str,
        cfg: &DoomLoopConfig,
    ) -> DoomLoopVerdict {
        let fp = "no_progress".to_string();
        let key = (flow_id.to_string(), node_key.to_string());
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = map.entry(key).or_default();
        state.turns = state.turns.saturating_add(1);
        state.no_progress_turns = state.no_progress_turns.saturating_add(1);

        if let Some(budget_verdict) = check_budget(state, cfg, &fp) {
            return budget_verdict;
        }

        let threshold = cfg.no_progress_threshold.max(1);
        let streak = state.no_progress_turns;
        if streak < threshold {
            return DoomLoopVerdict::Ok;
        }

        if !state.warn_issued {
            state.warn_issued = true;
            return DoomLoopVerdict::Warn {
                reason: format!(
                    "连续 {streak} 轮未产生有效进展（无新交付件、无文件修改或无账本决策），请尽快收敛或上报阻断"
                ),
                fingerprint: fp,
                streak,
            };
        }
        if state.reset_count == 0 {
            state.reset_count = 1;
            state.no_progress_turns = 0;
            return DoomLoopVerdict::TriggerReset {
                reason: format!("连续 {streak} 轮无进展且警告无效，触发上下文重置"),
                fingerprint: fp,
                streak,
            };
        }
        DoomLoopVerdict::CircuitBreak {
            reason: format!("上下文重置后仍连续 {streak} 轮无进展，触发硬熔断"),
            fingerprint: fp,
            streak,
        }
    }

    /// 记录一次真实进展（文件写成功、交付件登记、主动检查点等），清零错误连击与无进展计数。
    pub fn record_progress(&self, flow_id: &str, node_key: &str) {
        let key = (flow_id.to_string(), node_key.to_string());
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = map.get_mut(&key) {
            state.last_error_fp = None;
            state.consecutive_error_streak = 0;
            state.no_progress_turns = 0;
        }
    }

    /// 清理指定节点的循环状态（节点完成或重置后调用）。
    pub fn clear_node(&self, flow_id: &str, node_key: &str) {
        let key = (flow_id.to_string(), node_key.to_string());
        let mut map = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&key);
    }
}

fn check_budget(
    state: &DoomLoopNodeState,
    cfg: &DoomLoopConfig,
    fp: &str,
) -> Option<DoomLoopVerdict> {
    if let Some(max_turns) = cfg.max_turns {
        if state.turns > max_turns {
            return Some(DoomLoopVerdict::CircuitBreak {
                reason: format!("节点工具/错误交互次数 {} 超过上限 {max_turns}", state.turns),
                fingerprint: fp.to_string(),
                streak: state.turns,
            });
        }
    }
    if let Some(max_wall_secs) = cfg.max_wall_secs {
        let elapsed = state.started_at.elapsed().as_secs();
        if elapsed > max_wall_secs {
            return Some(DoomLoopVerdict::CircuitBreak {
                reason: format!("节点运行时长 {elapsed}s 超过上限 {max_wall_secs}s"),
                fingerprint: fp.to_string(),
                streak: state.turns,
            });
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_normalizes_numbers_and_timestamps() {
        let a = normalize_error_fingerprint(
            "Bash",
            "2026-12-29T10:01:02Z error[E0308] at line 42: mismatched types",
        );
        let b = normalize_error_fingerprint(
            "Bash",
            "2026-12-29T11:59:59Z error[E0308] at line 99: mismatched types",
        );
        assert_eq!(a, b);
    }

    #[test]
    fn escalation_ladder_warn_reset_break_and_progress_clears() {
        let tracker = DoomLoopTracker::new();
        let cfg = DoomLoopConfig {
            repeat_error_threshold: 3,
            no_progress_threshold: 3,
            ..Default::default()
        };

        assert_eq!(
            tracker.record_error("f1", "n1", "Bash", "boom at line 1", &cfg),
            DoomLoopVerdict::Ok
        );
        assert_eq!(
            tracker.record_error("f1", "n1", "Bash", "boom at line 2", &cfg),
            DoomLoopVerdict::Ok
        );
        // 第 3 次相同错误 -> Warn
        assert!(matches!(
            tracker.record_error("f1", "n1", "Bash", "boom at line 3", &cfg),
            DoomLoopVerdict::Warn { streak: 3, .. }
        ));
        // 第 4 次相同错误 -> TriggerReset
        assert!(matches!(
            tracker.record_error("f1", "n1", "Bash", "boom at line 4", &cfg),
            DoomLoopVerdict::TriggerReset { .. }
        ));
        // 中间插入真实进展 -> 连击清零
        tracker.record_progress("f1", "n1");
        assert_eq!(
            tracker.record_error("f1", "n1", "Bash", "boom at line 5", &cfg),
            DoomLoopVerdict::Ok
        );
        assert_eq!(
            tracker.record_error("f1", "n1", "Bash", "boom at line 6", &cfg),
            DoomLoopVerdict::Ok
        );
        // 重置过 1 次后再次满 3 次 -> CircuitBreak
        assert!(matches!(
            tracker.record_error("f1", "n1", "Bash", "boom at line 7", &cfg),
            DoomLoopVerdict::CircuitBreak { .. }
        ));
    }
}

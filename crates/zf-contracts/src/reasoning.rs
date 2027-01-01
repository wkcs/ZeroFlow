//! 10 级有序思考等级谱系、跨模型最近档向下偏向吸附与规范 `modelId` 记忆键归一。

use std::collections::HashSet;

/// 10 级思考谱系标准英文展示标签（下标即对应秩 `0..=9`）。
const CANONICAL_LABELS: [&str; 10] = [
    "Off",
    "Minimal",
    "Low",
    "Low-Medium",
    "Medium",
    "Medium-High",
    "High",
    "XHigh",
    "Max",
    "Ultra",
];

/// 规范化思考等级词元：去首尾空白、转 ASCII 小写，并将 `_` 与空白折叠为单个 `-`。
fn normalize_effort_token(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch == '_' || ch == '-' || ch.is_whitespace() {
            if !out.is_empty() && !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        }
    }
    if out.ends_with('-') {
        out.pop();
    }
    out
}

/// 返回思考等级的规范有序秩（0..=9）；`"default"` / `"auto"` 与未知字符串返回 `None`。
pub fn effort_rank(raw: &str) -> Option<u8> {
    let norm = normalize_effort_token(raw);
    match norm.as_str() {
        "off" | "none" | "disabled" | "0" => Some(0),
        "minimal" | "min" => Some(1),
        "low" => Some(2),
        "low-medium" | "medium-low" => Some(3),
        "medium" | "med" | "normal" | "standard" | "balanced" => Some(4),
        "medium-high" | "high-medium" => Some(5),
        "high" => Some(6),
        "xhigh" | "x-high" | "very-high" | "extra-high" | "veryhigh" | "extrahigh" => Some(7),
        "max" | "maximum" => Some(8),
        "ultra" | "ultrathink" => Some(9),
        _ => None,
    }
}

/// 返回统一英文展示标签（与 `v0.5.3` 术语规范一致）。
pub fn canonical_effort_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(rank) = effort_rank(trimmed) {
        return CANONICAL_LABELS[rank as usize].to_string();
    }
    if normalize_effort_token(trimmed) == "default" {
        return "Default".to_string();
    }
    trimmed.to_string()
}

/// 按 10 级谱系升序排列模型支持的思考档位，保留原厂字符串与未知项相对顺序。
pub fn sort_efforts_by_rank(efforts: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut indexed: Vec<(u8, u8, usize, String)> = Vec::new();
    for (idx, item) in efforts.iter().enumerate() {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let dedup_key = trimmed.to_ascii_lowercase();
        if !seen.insert(dedup_key) {
            continue;
        }
        let (group, rank) = match effort_rank(trimmed) {
            Some(r) => (0u8, r),
            None => (1u8, 0u8),
        };
        indexed.push((group, rank, idx, item.clone()));
    }
    indexed.sort_by_key(|(group, rank, idx, _)| (*group, *rank, *idx));
    indexed.into_iter().map(|(_, _, _, s)| s).collect()
}

/// 在 `supported` 中按原串大小写不敏感或规范词元查找匹配项。
fn find_supported_match<'a>(supported: &'a [String], target: &str) -> Option<&'a String> {
    let target_trim = target.trim();
    if target_trim.is_empty() {
        return None;
    }
    if let Some(exact) = supported
        .iter()
        .find(|cand| cand.trim().eq_ignore_ascii_case(target_trim))
    {
        return Some(exact);
    }
    let target_norm = normalize_effort_token(target_trim);
    supported
        .iter()
        .find(|cand| normalize_effort_token(cand) == target_norm)
}

/// 跨模型/跨运行时吸附思考等级：精确/同秩别名优先，否则按秩差最小吸附且平局偏向更低秩。
pub fn snap_reasoning_effort(
    desired: Option<&str>,
    supported: &[String],
    default_effort: Option<&str>,
) -> Option<String> {
    if supported.is_empty() {
        return None;
    }
    let desired_raw = desired.map(str::trim).filter(|s| !s.is_empty())?;
    let desired_norm = normalize_effort_token(desired_raw);
    if desired_norm == "default" || desired_norm == "auto" {
        return None;
    }

    if let Some(matched) = find_supported_match(supported, desired_raw) {
        return Some(matched.clone());
    }

    if let Some(target_rank) = effort_rank(desired_raw) {
        if let Some((_, _, _, best)) = supported
            .iter()
            .enumerate()
            .filter_map(|(idx, cand)| {
                effort_rank(cand).map(|r| (r.abs_diff(target_rank), r, idx, cand))
            })
            // 优先最小秩差；平局时 `r` 较小者胜出（偏向更低思考档位，避免意外拉高延迟与成本）。
            .min_by_key(|&(diff, r, idx, _)| (diff, r, idx))
        {
            return Some(best.clone());
        }
    }

    default_effort
        .and_then(|def| find_supported_match(supported, def))
        .cloned()
}

/// 大小写不敏感匹配尾部后缀并返回剥离后的前缀切片。
pub(crate) fn strip_suffix_ignore_ascii_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split_at = s.len() - suffix.len();
    if !s.is_char_boundary(split_at) {
        return None;
    }
    if s[split_at..].eq_ignore_ascii_case(suffix) {
        Some(&s[..split_at])
    } else {
        None
    }
}

/// 剥离尾部单次出现的思考变体后缀（仅当后缀属于已知 10 级思考谱系时触发），返回 `(前缀, 原始后缀)`。
pub(crate) fn strip_trailing_effort_suffix(s: &str) -> Option<(&str, &str)> {
    // 1. 匹配 `:<effort>`（例如 `openai/gpt-5.4:xhigh`），非思考标签如 `:8b` 不剥离。
    if let Some(colon_idx) = s.rfind(':') {
        let suffix = &s[colon_idx + 1..];
        if !suffix.is_empty()
            && !suffix.contains('/')
            && !suffix.contains('[')
            && effort_rank(suffix).is_some()
        {
            return Some((&s[..colon_idx], suffix));
        }
    }

    // 2. 匹配 `-thinking-<effort>`（支持如 `-thinking-low-medium` 复合档位）。
    let lower = s.to_ascii_lowercase();
    if let Some(thinking_idx) = lower.rfind("-thinking-") {
        let suffix = &s[thinking_idx + "-thinking-".len()..];
        if !suffix.is_empty()
            && !suffix.contains('/')
            && !suffix.contains(':')
            && effort_rank(suffix).is_some()
        {
            return Some((&s[..thinking_idx], suffix));
        }
    }

    // 3. 匹配 `-<effort>-thinking`（优先匹配双段复合档位，再匹配单段档位）。
    if let Some(before_thinking) = strip_suffix_ignore_ascii_case(s, "-thinking") {
        let mut dash_positions = before_thinking.rmatch_indices('-').map(|(i, _)| i);
        let last_dash = dash_positions.next();
        let second_last_dash = dash_positions.next();
        for candidate_dash in [second_last_dash, last_dash].into_iter().flatten() {
            let suffix = &before_thinking[candidate_dash + 1..];
            if !suffix.is_empty() && !suffix.contains('/') && effort_rank(suffix).is_some() {
                return Some((&before_thinking[..candidate_dash], suffix));
            }
        }
    }

    None
}

/// 计算用于持久化偏好记忆的规范 `modelId` 键；浮动别名（`default`/`auto`/`latest`）返回 `None`。
pub fn canonical_model_memory_key(raw_model_id: &str) -> Option<String> {
    let mut s = raw_model_id.trim().to_ascii_lowercase();
    loop {
        if let Some(stem) = s
            .strip_suffix("[1m]")
            .or_else(|| s.strip_suffix("[200k]"))
            .or_else(|| s.strip_suffix("-1m"))
            .or_else(|| s.strip_suffix(":1m"))
            .or_else(|| s.strip_suffix("-200k"))
            .or_else(|| s.strip_suffix(":200k"))
            .or_else(|| s.strip_suffix("-fast"))
            .or_else(|| s.strip_suffix(":fast"))
        {
            s = stem.to_string();
            continue;
        }
        if let Some((stem, _)) = strip_trailing_effort_suffix(&s) {
            s = stem.to_string();
            continue;
        }
        break;
    }

    let trimmed = s.trim();
    if matches!(trimmed, "" | "default" | "auto" | "latest" | "none") {
        return None;
    }
    Some(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_rank_covers_ten_ordered_tiers_and_aliases() {
        assert_eq!(effort_rank("off"), Some(0));
        assert_eq!(effort_rank("none"), Some(0));
        assert_eq!(effort_rank("disabled"), Some(0));
        assert_eq!(effort_rank("0"), Some(0));
        assert_eq!(effort_rank("minimal"), Some(1));
        assert_eq!(effort_rank("min"), Some(1));
        assert_eq!(effort_rank("low"), Some(2));
        assert_eq!(effort_rank("low-medium"), Some(3));
        assert_eq!(effort_rank("medium-low"), Some(3));
        assert_eq!(effort_rank("medium"), Some(4));
        assert_eq!(effort_rank("med"), Some(4));
        assert_eq!(effort_rank("normal"), Some(4));
        assert_eq!(effort_rank("standard"), Some(4));
        assert_eq!(effort_rank("balanced"), Some(4));
        assert_eq!(effort_rank("medium_high"), Some(5));
        assert_eq!(effort_rank("high-medium"), Some(5));
        assert_eq!(effort_rank("high"), Some(6));
        assert_eq!(effort_rank("xhigh"), Some(7));
        assert_eq!(effort_rank("x-high"), Some(7));
        assert_eq!(effort_rank("extra-high"), Some(7));
        assert_eq!(effort_rank("very-high"), Some(7));
        assert_eq!(effort_rank("veryhigh"), Some(7));
        assert_eq!(effort_rank("extrahigh"), Some(7));
        assert_eq!(effort_rank("max"), Some(8));
        assert_eq!(effort_rank("maximum"), Some(8));
        assert_eq!(effort_rank("ultra"), Some(9));
        assert_eq!(effort_rank("ultrathink"), Some(9));
        assert_eq!(effort_rank("default"), None);
        assert_eq!(effort_rank("auto"), None);
        assert_eq!(effort_rank("unknown-tier"), None);
    }

    #[test]
    fn canonical_effort_label_and_sort_preserve_order() {
        assert_eq!(canonical_effort_label("extra_high"), "XHigh");
        assert_eq!(canonical_effort_label("med"), "Medium");
        assert_eq!(canonical_effort_label("ultrathink"), "Ultra");
        assert_eq!(canonical_effort_label("default"), "Default");
        assert_eq!(canonical_effort_label("custom-tier"), "custom-tier");

        let sorted = sort_efforts_by_rank(&[
            "high".into(),
            "custom-b".into(),
            "low".into(),
            "High".into(),
            "custom-a".into(),
            "xhigh".into(),
            "off".into(),
        ]);
        assert_eq!(
            sorted,
            vec!["off", "low", "high", "xhigh", "custom-b", "custom-a"]
        );
    }

    #[test]
    fn snap_reasoning_effort_prefers_exact_then_downward_tie_break() {
        let supported = vec![
            "low".into(),
            "medium".into(),
            "high".into(),
            "max".into(),
        ];
        // xhigh(7) 距 high(6) 与 max(8) 等距，平局向下吸附至 high
        assert_eq!(
            snap_reasoning_effort(Some("xhigh"), &supported, Some("medium")),
            Some("high".into())
        );
        // 别名 extra_high(7) 同样向下吸附至 high
        assert_eq!(
            snap_reasoning_effort(Some("extra_high"), &supported, Some("medium")),
            Some("high".into())
        );
        // 精确/大小写匹配原样保留目标运行时原串
        let mixed = vec!["Low".into(), "High".into()];
        assert_eq!(
            snap_reasoning_effort(Some("high"), &mixed, None),
            Some("High".into())
        );
        // 目标无思考档位时必须清空
        assert_eq!(snap_reasoning_effort(Some("high"), &[], None), None);
        // default/None 保持 None
        assert_eq!(
            snap_reasoning_effort(Some("default"), &supported, Some("medium")),
            None
        );
        assert_eq!(
            snap_reasoning_effort(Some("auto"), &supported, Some("medium")),
            None
        );
        assert_eq!(
            snap_reasoning_effort(None, &supported, Some("medium")),
            None
        );
        // 未知字符串回退默认档
        assert_eq!(
            snap_reasoning_effort(Some("custom-weird"), &supported, Some("medium")),
            Some("medium".into())
        );
    }

    #[test]
    fn canonical_model_memory_key_strips_variants_and_rejects_floating_aliases() {
        assert_eq!(canonical_model_memory_key(""), None);
        assert_eq!(canonical_model_memory_key("default"), None);
        assert_eq!(canonical_model_memory_key("Auto"), None);
        assert_eq!(canonical_model_memory_key("latest"), None);
        assert_eq!(canonical_model_memory_key("none"), None);
        assert_eq!(
            canonical_model_memory_key("claude-sonnet-4-6[1m]"),
            Some("claude-sonnet-4-6".into())
        );
        assert_eq!(
            canonical_model_memory_key("gemini-3-pro-thinking-high-fast"),
            Some("gemini-3-pro".into())
        );
        assert_eq!(
            canonical_model_memory_key("openai/gpt-5.4:xhigh"),
            Some("openai/gpt-5.4".into())
        );
        assert_eq!(
            canonical_model_memory_key("claude-opus-4-6-1m:fast"),
            Some("claude-opus-4-6".into())
        );
        assert_eq!(
            canonical_model_memory_key("ollama/llama3:8b"),
            Some("ollama/llama3:8b".into())
        );
    }
}

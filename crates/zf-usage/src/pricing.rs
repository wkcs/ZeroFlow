//! 模型名称归一化、内置价目表与费用/缓存节省计算引擎。

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

/// 编译期内置的模型单价表（每 token USD）。
const EMBEDDED_PRICES_JSON: &str = include_str!("../data/prices.json");

static DEFAULT_PRICE_BOOK: OnceLock<PriceBook> = OnceLock::new();

/// 单个模型的每 Token 公开 API 单价（美元）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ModelPrice {
    pub input: f64,
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
    /// 1 小时 TTL 提示词缓存写入单价；缺失时回落为 `cache_write`。
    #[serde(default)]
    pub cache_write_1h: Option<f64>,
}

/// 单次费用与缓存节省估算结果。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CostEstimate {
    /// 估算美元费用；模型未命中价目表时为 `0.0`。
    pub cost_usd: f64,
    /// 是否命中了有效价格。
    pub priced: bool,
    /// 未命中价目表的 Token 总量；命中时为 `0`。
    pub unpriced_tokens: u64,
    /// 通过提示词缓存命中节省的美元金额：`cache_read * max(0, input_price - cache_read_price)`。
    pub cache_saved_usd: f64,
}

/// 模型价目表集合。
#[derive(Debug, Clone, Deserialize)]
pub struct PriceBook {
    pub as_of: String,
    pub models: HashMap<String, ModelPrice>,
}

/// 常见的思考等级 / 模式标签。
const EFFORT_TAGS: &[&str] = &[
    "extra-high",
    "x-high",
    "xhigh",
    "minimal",
    "medium",
    "persistent",
    "thinking",
    "tiered",
    "high",
    "low",
    "none",
    "off",
];

/// 可安全剥离的点分隔提供商/区域路由前缀（避免误伤 `gpt-4.1` 等版本号）。
const DOT_PROVIDER_PREFIXES: &[&str] = &[
    "us-gov.",
    "us.",
    "eu.",
    "apac.",
    "global.",
    "anthropic.",
    "openai.",
    "google.",
    "xai.",
    "qwen.",
    "minimax.",
    "deepseek.",
    "amazon.",
    "meta.",
    "mistral.",
];

/// 查价兜底时可按顺序剥离的尾部变体后缀。
const LOOKUP_VARIANT_SUFFIXES: &[&str] = &[
    "-extra-high",
    "-x-high",
    "-xhigh",
    "-minimal",
    "-medium",
    "-high",
    "-low",
    "-persistent",
    "-thinking",
    "-think",
    "-tiered",
    "-latest",
    "-preview",
    "-chat",
    "-instruct",
    "-beta",
    "-exp",
    "-maas",
    "-spot",
    "-fp8",
    "-non-reasoning",
    "-reasoning",
    "-fast",
    "-max",
];

impl PriceBook {
    /// 获取编译期内嵌的全局默认价目表。
    pub fn default_embedded() -> &'static PriceBook {
        DEFAULT_PRICE_BOOK.get_or_init(|| {
            serde_json::from_str(EMBEDDED_PRICES_JSON).expect("内置 prices.json 必须是合法 JSON")
        })
    }

    /// 解析自定义 JSON 格式价目表。
    pub fn from_json(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    /// 按精确键、归一化键、版本号点/连字符互换与尾部变体剥离查找模型单价。
    pub fn lookup(&self, model: &str) -> Option<&ModelPrice> {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(p) = self.models.get(trimmed) {
            return Some(p);
        }

        let normalized = normalize_model(trimmed);
        if normalized.is_empty() {
            return None;
        }
        if let Some(p) = self.lookup_direct_or_sep(&normalized) {
            return Some(p);
        }

        // 逐层剥离尾部变体后缀再查价（如 `-thinking`、`-latest`、`-fast`）。
        let mut base = normalized;
        for _ in 0..4 {
            let Some(stripped) = strip_lookup_variant(&base) else {
                break;
            };
            base = stripped;
            if let Some(p) = self.lookup_direct_or_sep(&base) {
                return Some(p);
            }
        }

        // 兜底尝试 `-preview` 键。
        let preview = format!("{base}-preview");
        self.lookup_direct_or_sep(&preview)
    }

    fn lookup_direct_or_sep(&self, candidate: &str) -> Option<&ModelPrice> {
        if let Some(p) = self.models.get(candidate) {
            return Some(p);
        }
        let dotted = replace_digit_sep(candidate, b'-', b'.');
        if dotted != candidate {
            if let Some(p) = self.models.get(&dotted) {
                return Some(p);
            }
        }
        let dashed = replace_digit_sep(candidate, b'.', b'-');
        if dashed != candidate {
            if let Some(p) = self.models.get(&dashed) {
                return Some(p);
            }
        }
        None
    }

    /// 根据模型单价计算给定 Token 分项的估算美元费用、未定价 Token 与缓存节省金额。
    #[allow(clippy::too_many_arguments)]
    pub fn compute_cost(
        &self,
        model: &str,
        input: u64,
        output: u64,
        reasoning: u64,
        cache_read: u64,
        cache_write: u64,
        cache_write_1h: u64,
    ) -> CostEstimate {
        let total = input
            .saturating_add(output)
            .saturating_add(reasoning)
            .saturating_add(cache_read)
            .saturating_add(cache_write);

        let Some(price) = self.lookup(model) else {
            return CostEstimate {
                cost_usd: 0.0,
                priced: false,
                unpriced_tokens: total,
                cache_saved_usd: 0.0,
            };
        };

        let write_1h = cache_write_1h.min(cache_write);
        let write_5m = cache_write.saturating_sub(write_1h);
        let hour_price = price.cache_write_1h.unwrap_or(price.cache_write);

        let cost_usd = (input as f64) * price.input
            + (output.saturating_add(reasoning) as f64) * price.output
            + (cache_read as f64) * price.cache_read
            + (write_5m as f64) * price.cache_write
            + (write_1h as f64) * hour_price;

        let saved_per_token = (price.input - price.cache_read).max(0.0);
        let cache_saved_usd = (cache_read as f64) * saved_per_token;

        if !cost_usd.is_finite() || cost_usd < 0.0 {
            return CostEstimate {
                cost_usd: 0.0,
                priced: false,
                unpriced_tokens: total,
                cache_saved_usd: 0.0,
            };
        }

        CostEstimate {
            cost_usd,
            priced: true,
            unpriced_tokens: 0,
            cache_saved_usd: if cache_saved_usd.is_finite() && cache_saved_usd > 0.0 {
                cache_saved_usd
            } else {
                0.0
            },
        }
    }

    /// 当日志已显式上报确认费用时，仍根据价目表估算缓存命中节省金额。
    pub fn estimate_cache_saved(&self, model: &str, cache_read: u64) -> f64 {
        if cache_read == 0 {
            return 0.0;
        }
        let Some(price) = self.lookup(model) else {
            return 0.0;
        };
        let saved = (cache_read as f64) * (price.input - price.cache_read).max(0.0);
        if saved.is_finite() && saved > 0.0 {
            saved
        } else {
            0.0
        }
    }
}

/// 将不同 CLI / 提供商上报的模型名归一化为统一规范键：
/// - 转小写并去除首尾空白；
/// - 剥离尾部 `[1m]`、`[200k]` 及 `(xhigh)` / `(medium)` 等上下文与思考等级标注；
/// - 剥离 `anthropic/`、`openai/` 等路由前缀与尾部 `/high` 强度段；
/// - 剥离 `custom-*:`、`us.`、`anthropic.` 等前缀及 `@20251001`、`-20250929`、`-2026-03-05` 日期后缀；
/// - 剥离尾部 `-high` / `-xhigh` / `-medium` / `-low` 等 reasoning effort 后缀；
/// - 合并常见别名（如 `claude-3.5-sonnet` → `claude-3-5-sonnet`、`gemini-4-helium` → `gemini-helium`）。
pub fn normalize_model(raw: &str) -> String {
    let mut s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return String::new();
    }

    // 1. 剥离尾部 `[...]` 与 `(...)` 标注（最多 3 轮）。
    for _ in 0..3 {
        let next = strip_trailing_bracket_or_paren(&s);
        if next.len() == s.len() {
            break;
        }
        s = next.trim().to_string();
    }

    // 2. 剥离自定义提供商前缀 `custom-xxx:`。
    if let Some((prefix, rest)) = s.split_once(':') {
        if prefix.starts_with("custom-") && !rest.trim().is_empty() {
            s = rest.trim().to_string();
        }
    }

    // 3. 按 `/` 拆段，剔除尾部 `/effort` 段并取最终模型名段。
    if s.contains('/') {
        let mut parts: Vec<&str> = s.split('/').filter(|seg| !seg.is_empty()).collect();
        if parts.len() > 1 && is_effort_word(parts[parts.len() - 1]) {
            parts.pop();
        }
        s = parts.last().copied().unwrap_or("").to_string();
    }

    // 4. 剥离 `@version` 后缀（如 `@20251001`、`@default`）。
    if let Some((head, _)) = s.split_once('@') {
        s = head.to_string();
    }

    // 5. 剥离点分隔路由/提供商前缀（最多 2 轮，如 `us.anthropic.claude-...`）。
    for _ in 0..2 {
        let mut changed = false;
        for prefix in DOT_PROVIDER_PREFIXES {
            if let Some(rest) = s.strip_prefix(prefix) {
                if !rest.is_empty() {
                    s = rest.to_string();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }

    // 6. 剥离 Bedrock `-v1:0` / `-v2:0` 版本尾缀。
    if let Some(idx) = s.rfind("-v") {
        let tail = &s[idx + 2..];
        if let Some((major, minor)) = tail.split_once(':') {
            if !major.is_empty()
                && !minor.is_empty()
                && major.bytes().all(|b| b.is_ascii_digit())
                && minor.bytes().all(|b| b.is_ascii_digit())
            {
                s.truncate(idx);
            }
        }
    }

    // 7. 剥离末尾 `:effort`（如 `:high`、`:xhigh`、`:thinking`）。
    if let Some((head, tail)) = s.rsplit_once(':') {
        if !head.is_empty() && (is_effort_word(tail) || tail == "max") {
            s = head.to_string();
        }
    }

    // 8. 剥离尾部日期后缀与 reasoning effort 后缀（交替剥离，兼容 `model-20250929-high` 与 `model-high-20250929`）。
    for _ in 0..3 {
        let before_len = s.len();
        s = strip_trailing_date(&s);
        s = strip_trailing_effort_suffix(&s);
        if s.len() == before_len {
            break;
        }
    }

    // 9. 应用规范别名映射。
    canonical_alias(&s)
}

fn is_effort_word(word: &str) -> bool {
    EFFORT_TAGS.contains(&word)
}

fn strip_trailing_bracket_or_paren(s: &str) -> &str {
    let trimmed = s.trim_end();
    if let Some(without_close) = trimmed.strip_suffix(']') {
        if let Some(open) = without_close.rfind('[') {
            return without_close[..open].trim_end();
        }
    }
    if let Some(without_close) = trimmed.strip_suffix(')') {
        if let Some(open) = without_close.rfind('(') {
            let inner = without_close[open + 1..].trim();
            if is_effort_word(inner) || inner == "max" || inner == "fast" {
                return without_close[..open].trim_end();
            }
        }
    }
    trimmed
}

fn strip_trailing_date(s: &str) -> String {
    let bytes = s.as_bytes();
    // 匹配 `-YYYY-MM-DD`（11 字节）。
    if bytes.len() > 11
        && bytes[bytes.len() - 11] == b'-'
        && bytes[bytes.len() - 6] == b'-'
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 10..bytes.len() - 6]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 5..bytes.len() - 3]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        return s[..bytes.len() - 11].to_string();
    }
    // 匹配 `-YYYYMMDD`（9 字节）。
    if bytes.len() > 9
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        return s[..bytes.len() - 9].to_string();
    }
    s.to_string()
}

fn strip_trailing_effort_suffix(s: &str) -> String {
    for tag in [
        "-extra-high",
        "-x-high",
        "-xhigh",
        "-minimal",
        "-medium",
        "-high",
        "-low",
        "-persistent",
        "-none",
        "-off",
    ] {
        if let Some(head) = s.strip_suffix(tag) {
            if !head.is_empty() {
                return head.to_string();
            }
        }
    }
    // 仅在不是 `qwen-max` / `*-codex-max` 时将 `-max` 视为 reasoning effort 剥离。
    if let Some(head) = s.strip_suffix("-max") {
        if !head.is_empty() && head != "qwen" && !head.ends_with("-codex") {
            return head.to_string();
        }
    }
    s.to_string()
}

fn strip_lookup_variant(s: &str) -> Option<String> {
    for suffix in LOOKUP_VARIANT_SUFFIXES {
        if let Some(head) = s.strip_suffix(suffix) {
            if !head.is_empty() {
                return Some(head.to_string());
            }
        }
    }
    None
}

/// 将数字之间的分隔符 `from` 替换为 `to`（例如 `4-5` ↔ `4.5`）。
fn replace_digit_sep(s: &str, from: u8, to: u8) -> String {
    let bytes = s.as_bytes();
    let mut out = bytes.to_vec();
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == from && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            out[i] = to;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

fn canonical_alias(s: &str) -> String {
    // 特殊前缀：`anthropic-claude-...` → `claude-...`。
    let s = s.strip_prefix("anthropic-").unwrap_or(s);

    match s {
        "gemini-4-helium" => "gemini-helium".to_string(),
        "claude-3.5-sonnet" => "claude-3-5-sonnet".to_string(),
        "claude-3.5-haiku" => "claude-3-5-haiku".to_string(),
        "claude-3.7-sonnet" => "claude-3-7-sonnet".to_string(),
        "claude-4-sonnet" => "claude-sonnet-4".to_string(),
        "claude-4-opus" => "claude-opus-4".to_string(),
        "claude-4.5-sonnet" | "claude-4-5-sonnet" | "claude-sonnet-4.5" => {
            "claude-sonnet-4-5".to_string()
        }
        "claude-4.5-haiku" | "claude-4-5-haiku" | "claude-haiku-4.5" => {
            "claude-haiku-4-5".to_string()
        }
        "claude-4.5-opus" | "claude-4-5-opus" | "claude-opus-4.5" => {
            "claude-opus-4-5".to_string()
        }
        "claude-4.6-sonnet" | "claude-4-6-sonnet" | "claude-sonnet-4.6" => {
            "claude-sonnet-4-6".to_string()
        }
        "claude-4.6-opus" | "claude-4-6-opus" | "claude-opus-4.6" => {
            "claude-opus-4-6".to_string()
        }
        "claude-opus-4.1" => "claude-opus-4-1".to_string(),
        "claude-opus-4.7" => "claude-opus-4-7".to_string(),
        "claude-opus-4.8" => "claude-opus-4-8".to_string(),
        "claude-sonnet-5.5" => "claude-sonnet-5-5".to_string(),
        "claude-opus-5.5" => "claude-opus-5-5".to_string(),
        "claude-haiku-5.5" => "claude-haiku-5-5".to_string(),
        "kimi-k2p5" => "kimi-k2.5".to_string(),
        "kimi-k2p6" => "kimi-k2.6".to_string(),
        "kimi-k2p7-code" => "kimi-k2.7-code".to_string(),
        "kimi-k3p1-pro" => "kimi-k3.1-pro".to_string(),
        "glm-4p5" => "glm-4.5".to_string(),
        "glm-4p6" => "glm-4.6".to_string(),
        "glm-4p7" => "glm-4.7".to_string(),
        "minimax-m2p1" => "minimax-m2.1".to_string(),
        "minimax-m3p1-flash" => "minimax-m3.1-flash".to_string(),
        _ => s.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_model_strips_effort_and_provider_prefixes() {
        assert_eq!(
            normalize_model("anthropic/claude-sonnet-4-5-high"),
            "claude-sonnet-4-5"
        );
        assert_eq!(normalize_model("gpt-5-codex (xhigh)"), "gpt-5-codex");
        assert_eq!(
            normalize_model("openrouter/anthropic/claude-sonnet-4-5-20250929 [1m]"),
            "claude-sonnet-4-5"
        );
        assert_eq!(normalize_model("openai/gpt-5.3-codex/high"), "gpt-5.3-codex");
        assert_eq!(
            normalize_model("us.anthropic.claude-opus-4-6-v1:0"),
            "claude-opus-4-6"
        );
        assert_eq!(normalize_model("gemini-4-helium-high"), "gemini-helium");
        assert_eq!(normalize_model("qwen-max"), "qwen-max");
        assert_eq!(normalize_model("gpt-5.1-codex-max"), "gpt-5.1-codex-max");
        assert_eq!(
            normalize_model("custom-mycorp:deepseek-v3.2"),
            "deepseek-v3.2"
        );
        assert_eq!(normalize_model("claude-3.5-sonnet"), "claude-3-5-sonnet");
    }

    #[test]
    fn compute_cost_calculates_cache_savings_and_unpriced_tokens() {
        let book = PriceBook::default_embedded();
        assert!(!book.as_of.is_empty());

        // claude-sonnet-4-5: input=3e-6, output=15e-6, cache_read=3e-7, cache_write=3.75e-6, 1h=6e-6
        let est = book.compute_cost(
            "anthropic/claude-sonnet-4-5-high",
            1_000_000,
            100_000,
            0,
            2_000_000,
            500_000,
            100_000,
        );
        assert!(est.priced);
        assert_eq!(est.unpriced_tokens, 0);
        // 1M*3 + 0.1M*15 + 2M*0.3 + 0.4M*3.75 + 0.1M*6 = 3.0 + 1.5 + 0.6 + 1.5 + 0.6 = 7.2 USD
        assert!((est.cost_usd - 7.2).abs() < 1e-9, "got {}", est.cost_usd);
        // 缓存节省: 2M * (3e-6 - 3e-7) = 2M * 2.7e-6 = 5.4 USD
        assert!(
            (est.cache_saved_usd - 5.4).abs() < 1e-9,
            "got {}",
            est.cache_saved_usd
        );

        // 未知模型不伪造 $0.00，标记 priced = false 且 unpriced_tokens = total
        let unknown = book.compute_cost("totally-unknown-local-model-xyz", 1200, 300, 50, 400, 50, 0);
        assert!(!unknown.priced);
        assert_eq!(unknown.cost_usd, 0.0);
        assert_eq!(unknown.unpriced_tokens, 2000);
        assert_eq!(unknown.cache_saved_usd, 0.0);
    }

    #[test]
    fn lookup_matches_major_families_and_variants() {
        let book = PriceBook::default_embedded();
        for name in [
            "claude-opus-4-6",
            "claude-sonnet-4-6-thinking",
            "gpt-5.3-codex",
            "gpt-5.4",
            "gemini-2.5-pro",
            "gemini-4-neon",
            "deepseek-r1",
            "deepseek-v3.2",
            "grok-4.7-latest",
            "qwen3-coder",
            "kimi-k2.5",
            "minimax-m2.5",
            "glm-4.7",
        ] {
            assert!(book.lookup(name).is_some(), "价目表应命中模型 {name}");
        }
    }
}

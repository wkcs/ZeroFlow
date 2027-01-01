//! 确定性模型族变体折叠引擎（单源规则，供后端选项解析与前端展示对齐）。

use serde::{Deserialize, Serialize};

use crate::reasoning::{
    effort_rank, sort_efforts_by_rank, strip_suffix_ignore_ascii_case, strip_trailing_effort_suffix,
};
use crate::zeroflow_runtime::types::{
    ModelDescriptor, OptionChoice, OptionDescriptor, OptionKind, OptionRole, OptionValue,
};

/// 仅用于折叠 UI 的合成选项前缀（严禁透传给底层运行时插件）。
pub const SYNTHETIC_OPTION_PREFIX: &str = "__zf_";
/// 合成上下文窗口档位选项 ID。
pub const SYNTHETIC_CONTEXT_OPTION_ID: &str = "__zf_context_tier";
/// 合成速度档位选项 ID。
pub const SYNTHETIC_SPEED_OPTION_ID: &str = "__zf_speed";

/// 折叠模型组内指向真实运行时模型的变体映射项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelVariantTarget {
    pub model_id: String,
    pub context_tier: Option<String>,
    pub effort: Option<String>,
    pub speed: Option<String>,
    pub context_window: u32,
}

/// 同运行时下按主干折叠后的模型分组。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoldedModelGroup {
    pub base_id: String,
    pub display_name: String,
    pub primary_model_id: String,
    pub is_default: bool,
    pub context_window: u32,
    pub description: Option<String>,
    pub default_reasoning_effort: Option<String>,
    pub supported_reasoning_efforts: Vec<String>,
    pub options: Vec<OptionDescriptor>,
    pub variants: Vec<ModelVariantTarget>,
    pub snapshots: Vec<ModelDescriptor>,
}

/// 单个原始模型 ID 拆解后的正交变体轴。
#[derive(Debug, Clone)]
struct ParsedVariantAxes {
    base_id: String,
    context_tier: Option<String>,
    effort: Option<String>,
    speed: Option<String>,
    snapshot_date: Option<String>,
}

/// 判断是否为 `20YYYYMMDD` 8 位日期快照后缀（`-20250514` 或 `@20250514`）。
fn strip_trailing_snapshot_date(s: &str) -> Option<(&str, String)> {
    if s.len() <= 9 {
        return None;
    }
    let split_at = s.len() - 9;
    if !s.is_char_boundary(split_at) {
        return None;
    }
    let tail = &s[split_at..];
    let mut chars = tail.chars();
    let sep = chars.next()?;
    if sep != '-' && sep != '@' {
        return None;
    }
    let digits = &tail[1..];
    if digits.len() == 8 && digits.starts_with("20") && digits.bytes().all(|b| b.is_ascii_digit()) {
        Some((&s[..split_at], digits.to_string()))
    } else {
        None
    }
}

/// 解析模型 ID 的主干与正交变体轴（上下文 / 思考 / 速度 / 日期快照）。
fn parse_model_variant_axes(raw_id: &str) -> ParsedVariantAxes {
    let mut current = raw_id.trim();
    let mut context_tier = None;
    let mut effort = None;
    let mut speed = None;
    let mut snapshot_date = None;

    loop {
        if let Some(stem) = strip_suffix_ignore_ascii_case(current, "[1m]")
            .or_else(|| strip_suffix_ignore_ascii_case(current, "-1m"))
            .or_else(|| strip_suffix_ignore_ascii_case(current, ":1m"))
        {
            if context_tier.is_none() {
                context_tier = Some("1m".to_string());
            }
            current = stem;
            continue;
        }
        if let Some(stem) = strip_suffix_ignore_ascii_case(current, "[200k]")
            .or_else(|| strip_suffix_ignore_ascii_case(current, "-200k"))
            .or_else(|| strip_suffix_ignore_ascii_case(current, ":200k"))
        {
            if context_tier.is_none() {
                context_tier = Some("200k".to_string());
            }
            current = stem;
            continue;
        }
        if let Some(stem) = strip_suffix_ignore_ascii_case(current, "-fast")
            .or_else(|| strip_suffix_ignore_ascii_case(current, ":fast"))
        {
            if speed.is_none() {
                speed = Some("fast".to_string());
            }
            current = stem;
            continue;
        }
        if let Some((stem, lvl)) = strip_trailing_effort_suffix(current) {
            if effort.is_none() {
                effort = Some(lvl.to_ascii_lowercase());
            }
            current = stem;
            continue;
        }
        if let Some((stem, date)) = strip_trailing_snapshot_date(current) {
            if snapshot_date.is_none() {
                snapshot_date = Some(date);
            }
            current = stem;
            continue;
        }
        break;
    }

    ParsedVariantAxes {
        base_id: current.to_string(),
        context_tier,
        effort,
        speed,
        snapshot_date,
    }
}

/// 构造未折叠的独立 `FoldedModelGroup`，完整保留原始名称与选项。
fn build_standalone_group(
    model: &ModelDescriptor,
    snapshots: Vec<ModelDescriptor>,
) -> FoldedModelGroup {
    FoldedModelGroup {
        base_id: model.id.clone(),
        display_name: model.display_name.clone(),
        primary_model_id: model.id.clone(),
        is_default: model.is_default,
        context_window: model.context_window,
        description: model.description.clone(),
        default_reasoning_effort: model.default_reasoning_effort.clone(),
        supported_reasoning_efforts: sort_efforts_by_rank(&model.supported_reasoning_efforts),
        options: model.options.clone(),
        variants: vec![ModelVariantTarget {
            model_id: model.id.clone(),
            context_tier: None,
            effort: None,
            speed: None,
            context_window: model.context_window,
        }],
        snapshots,
    }
}

/// 当组内不存在无后缀基准模型时，尝试清理展示名尾部的变体标签词。
fn clean_folded_display_name(raw_name: &str) -> String {
    let mut s = raw_name.trim().to_string();
    const DISPLAY_SUFFIXES: [&str; 15] = [
        " [1m]",
        " [200k]",
        " (1M)",
        " (200K)",
        " Fast",
        " Thinking",
        " Ultra",
        " Max",
        " XHigh",
        " High",
        " Medium-High",
        " Medium",
        " Low-Medium",
        " Low",
        " Minimal",
    ];
    loop {
        let mut stripped = false;
        for suffix in DISPLAY_SUFFIXES {
            if let Some(prefix) = strip_suffix_ignore_ascii_case(&s, suffix) {
                let next = prefix.trim_end();
                if !next.is_empty() {
                    s = next.to_string();
                    stripped = true;
                    break;
                }
            }
        }
        if !stripped {
            break;
        }
    }
    s
}

/// 合并多条变体的原生 `OptionDescriptor`，按 ID 去重并合并枚举选项。
fn merge_native_options(items: &[(&ModelDescriptor, &ParsedVariantAxes)]) -> Vec<OptionDescriptor> {
    let mut merged: Vec<OptionDescriptor> = Vec::new();
    for (model, _) in items {
        for opt in &model.options {
            if let Some(existing) = merged.iter_mut().find(|o| o.id == opt.id) {
                for choice in &opt.choices {
                    if !existing.choices.iter().any(|c| c.value == choice.value) {
                        existing.choices.push(choice.clone());
                    }
                }
            } else {
                merged.push(opt.clone());
            }
        }
    }
    merged
}

/// 格式化上下文档位选项的展示标签。
fn format_context_tier_label(tier: &str, context_window: u32) -> String {
    if tier != "default" {
        return tier.to_ascii_uppercase();
    }
    match context_window {
        1_000_000 => "1M".to_string(),
        w if w >= 1_000 && w % 1_000 == 0 => format!("{}K", w / 1_000),
        _ => "Standard".to_string(),
    }
}

/// 按同源规则折叠同一运行时下的模型族变体（`[1m]` / `-thinking-*` / `-fast` / 日期快照）。
pub fn fold_runtime_models(models: &[ModelDescriptor]) -> Vec<FoldedModelGroup> {
    struct Bucket<'a> {
        base_key: String,
        non_snapshots: Vec<(&'a ModelDescriptor, ParsedVariantAxes)>,
        snapshots: Vec<&'a ModelDescriptor>,
    }

    let mut buckets: Vec<Bucket<'_>> = Vec::new();
    for model in models {
        let parsed = parse_model_variant_axes(&model.id);
        let base_key = parsed.base_id.to_ascii_lowercase();
        let bucket = if let Some(pos) = buckets.iter().position(|b| b.base_key == base_key) {
            &mut buckets[pos]
        } else {
            buckets.push(Bucket {
                base_key,
                non_snapshots: Vec::new(),
                snapshots: Vec::new(),
            });
            buckets.last_mut().expect("刚插入的桶必然存在")
        };
        if parsed.snapshot_date.is_some() {
            bucket.snapshots.push(model);
        } else {
            bucket.non_snapshots.push((model, parsed));
        }
    }

    let mut groups = Vec::with_capacity(buckets.len());
    for bucket in buckets {
        // 无非日期主模型时，日期快照必须独立展示，绝不强行隐藏。
        if bucket.non_snapshots.is_empty() {
            for snap in bucket.snapshots {
                groups.push(build_standalone_group(snap, Vec::new()));
            }
            continue;
        }

        let snapshots: Vec<ModelDescriptor> =
            bucket.snapshots.into_iter().cloned().collect();

        // 仅 1 条非日期变体时严禁折叠或改名（仍可挂载同族日期快照）。
        if bucket.non_snapshots.len() == 1 {
            let (only, _) = bucket.non_snapshots[0];
            groups.push(build_standalone_group(only, snapshots));
            continue;
        }

        // 选择主模型：优先无任何变体后缀且为默认者，其次普通默认，再次非快速/标准上下文者。
        let primary_idx = bucket
            .non_snapshots
            .iter()
            .enumerate()
            .min_by_key(|(idx, (m, p))| {
                let is_pure_base =
                    p.context_tier.is_none() && p.effort.is_none() && p.speed.is_none();
                let no_speed_no_ctx = p.context_tier.is_none() && p.speed.is_none();
                let no_speed = p.speed.is_none();
                (
                    !is_pure_base,
                    !m.is_default,
                    !no_speed_no_ctx,
                    !no_speed,
                    *idx,
                )
            })
            .map(|(idx, _)| idx)
            .unwrap_or(0);

        let (primary_model, primary_axes) = &bucket.non_snapshots[primary_idx];
        let primary_has_no_axes = primary_axes.context_tier.is_none()
            && primary_axes.effort.is_none()
            && primary_axes.speed.is_none();
        let display_name = if primary_has_no_axes {
            primary_model.display_name.clone()
        } else {
            clean_folded_display_name(&primary_model.display_name)
        };

        let context_window = if primary_model.context_window > 0 {
            primary_model.context_window
        } else {
            bucket
                .non_snapshots
                .iter()
                .map(|(m, _)| m.context_window)
                .max()
                .unwrap_or(0)
        };

        let description = primary_model.description.clone().or_else(|| {
            bucket
                .non_snapshots
                .iter()
                .find_map(|(m, _)| m.description.clone())
        });

        let mut raw_efforts: Vec<String> = Vec::new();
        for (m, p) in &bucket.non_snapshots {
            raw_efforts.extend(m.supported_reasoning_efforts.iter().cloned());
            if let Some(eff) = &p.effort {
                raw_efforts.push(eff.clone());
            }
        }
        let supported_reasoning_efforts = sort_efforts_by_rank(&raw_efforts);

        let refs: Vec<(&ModelDescriptor, &ParsedVariantAxes)> = bucket
            .non_snapshots
            .iter()
            .map(|(m, p)| (*m, p))
            .collect();
        let mut options = merge_native_options(&refs);

        // 存在 >= 2 种上下文档位时生成合成 `__zf_context_tier` 选择项。
        let mut context_tiers: Vec<(String, u32)> = Vec::new();
        for (m, p) in &bucket.non_snapshots {
            let key = p
                .context_tier
                .clone()
                .unwrap_or_else(|| "default".to_string());
            if !context_tiers.iter().any(|(k, _)| k == &key) {
                context_tiers.push((key, m.context_window));
            }
        }
        if context_tiers.len() >= 2 {
            let primary_tier = primary_axes
                .context_tier
                .clone()
                .unwrap_or_else(|| "default".to_string());
            let choices = context_tiers
                .into_iter()
                .map(|(tier, ctx)| OptionChoice {
                    label: format_context_tier_label(&tier, ctx),
                    value: tier,
                    description: None,
                    conflicts_with: Vec::new(),
                })
                .collect();
            options.push(OptionDescriptor {
                id: SYNTHETIC_CONTEXT_OPTION_ID.to_string(),
                label: "Context".to_string(),
                kind: OptionKind::Select,
                role: OptionRole::Other,
                choices,
                current_value: Some(primary_tier),
                idle_only: false,
            });
        }

        // 存在 >= 2 种速度档且模型尚未声明原生 `OptionRole::Speed` 时生成合成 `__zf_speed`。
        let has_native_speed = options.iter().any(|o| o.role == OptionRole::Speed);
        let has_fast_variant = bucket
            .non_snapshots
            .iter()
            .any(|(_, p)| p.speed.is_some());
        let has_standard_variant = bucket
            .non_snapshots
            .iter()
            .any(|(_, p)| p.speed.is_none());
        if !has_native_speed && has_fast_variant && has_standard_variant {
            options.push(OptionDescriptor {
                id: SYNTHETIC_SPEED_OPTION_ID.to_string(),
                label: "Speed".to_string(),
                kind: OptionKind::Boolean,
                role: OptionRole::Speed,
                choices: vec![
                    OptionChoice {
                        value: "false".to_string(),
                        label: "Standard".to_string(),
                        description: None,
                        conflicts_with: Vec::new(),
                    },
                    OptionChoice {
                        value: "true".to_string(),
                        label: "Fast".to_string(),
                        description: None,
                        conflicts_with: Vec::new(),
                    },
                ],
                current_value: Some(
                    if primary_axes.speed.is_some() {
                        "true"
                    } else {
                        "false"
                    }
                    .to_string(),
                ),
                idle_only: false,
            });
        }

        let variants = bucket
            .non_snapshots
            .iter()
            .map(|(m, p)| ModelVariantTarget {
                model_id: m.id.clone(),
                context_tier: p.context_tier.clone(),
                effort: p.effort.clone(),
                speed: p.speed.clone(),
                context_window: m.context_window,
            })
            .collect();

        groups.push(FoldedModelGroup {
            base_id: primary_axes.base_id.clone(),
            display_name,
            primary_model_id: primary_model.id.clone(),
            is_default: bucket.non_snapshots.iter().any(|(m, _)| m.is_default),
            context_window,
            description,
            default_reasoning_effort: primary_model.default_reasoning_effort.clone(),
            supported_reasoning_efforts,
            options,
            variants,
            snapshots,
        });
    }

    groups
}

/// 根据折叠主模型 + 选择的思考等级与选项，还原真实下发给运行时的 `model_id` 与有效思考等级。
pub fn resolve_folded_model_selection(
    group: &FoldedModelGroup,
    selected_effort: Option<&str>,
    selected_options: &[OptionValue],
) -> (String, Option<String>) {
    let clean_effort = selected_effort
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if group.variants.len() <= 1 {
        let effort_out = if group
            .variants
            .first()
            .is_some_and(|v| v.effort.is_some())
        {
            None
        } else {
            clean_effort
        };
        return (group.primary_model_id.clone(), effort_out);
    }

    let want_ctx: Option<String> = selected_options
        .iter()
        .find(|o| o.id == SYNTHETIC_CONTEXT_OPTION_ID)
        .and_then(|o| {
            let v = o.value.trim().to_ascii_lowercase();
            if v.is_empty() || v == "default" {
                None
            } else {
                Some(v)
            }
        });

    let want_speed: Option<&str> = selected_options
        .iter()
        .find(|o| o.id == SYNTHETIC_SPEED_OPTION_ID)
        .and_then(|o| {
            let v = o.value.trim().to_ascii_lowercase();
            if matches!(v.as_str(), "true" | "fast" | "1") {
                Some("fast")
            } else {
                None
            }
        });

    let want_effort = clean_effort
        .as_deref()
        .filter(|s| !s.eq_ignore_ascii_case("default") && !s.eq_ignore_ascii_case("auto"));
    let want_effort_rank = want_effort.and_then(effort_rank);

    let best = group
        .variants
        .iter()
        .enumerate()
        .max_by_key(|(idx, v)| {
            let ctx_score: i32 = match (&want_ctx, &v.context_tier) {
                (Some(w), Some(vt)) if vt.eq_ignore_ascii_case(w) => 1_000,
                (None, None) => 1_000,
                _ => 0,
            };
            let speed_score: i32 = match (want_speed, v.speed.as_deref()) {
                (Some(w), Some(vs)) if vs.eq_ignore_ascii_case(w) => 1_000,
                (None, None) => 1_000,
                _ => 0,
            };
            let effort_score: i32 = match (want_effort, v.effort.as_deref()) {
                (Some(we), Some(ve)) => {
                    if ve.eq_ignore_ascii_case(we) {
                        1_000
                    } else if let (Some(wr), Some(vr)) = (want_effort_rank, effort_rank(ve)) {
                        if wr == vr {
                            1_000
                        } else {
                            // 不同思考档位时优先秩差更小；同秩差平局偏向更低秩。
                            150 - i32::from(wr.abs_diff(vr)) * 10 - i32::from(vr)
                        }
                    } else {
                        0
                    }
                }
                (None, None) => 500,
                (Some(_), None) => 200,
                (None, Some(_)) => 0,
            };
            let primary_bonus: i32 = if v.model_id == group.primary_model_id {
                1
            } else {
                0
            };
            let total = ctx_score + speed_score + effort_score + primary_bonus;
            // 同分时保持输入顺序最前项优先。
            (total, std::cmp::Reverse(*idx))
        })
        .map(|(_, v)| v);

    let Some(target) = best else {
        return (group.primary_model_id.clone(), clean_effort);
    };

    // 若变体 ID 本身已固化思考后缀（如 `-thinking-high`），不再重复下发 `reasoning_effort`。
    let effort_out = if target.effort.is_some() {
        None
    } else {
        clean_effort
    };
    (target.model_id.clone(), effort_out)
}

/// 剥离仅用于折叠 UI 的 `__zf_*` 合成选项与空 ID 项（先 trim 再校验），严禁透传给底层运行时插件。
pub fn strip_synthetic_extra_options(options: &[OptionValue]) -> Vec<OptionValue> {
    options
        .iter()
        .filter_map(|o| {
            let id = o.id.trim();
            if id.is_empty() || id.starts_with(SYNTHETIC_OPTION_PREFIX) {
                return None;
            }
            Some(OptionValue {
                id: id.to_string(),
                value: o.value.clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_model(id: &str, name: &str, ctx: u32, efforts: &[&str]) -> ModelDescriptor {
        ModelDescriptor {
            id: id.into(),
            display_name: name.into(),
            context_window: ctx,
            description: None,
            is_default: false,
            default_reasoning_effort: efforts.first().map(|s| s.to_string()),
            supported_reasoning_efforts: efforts.iter().map(|s| s.to_string()).collect(),
            options: Vec::new(),
        }
    }

    #[test]
    fn folds_1m_context_and_fast_and_thinking_variants_and_resolves_real_id() {
        let models = vec![
            mk_model(
                "claude-sonnet-4-6",
                "Claude Sonnet 4.6",
                200_000,
                &["low", "medium", "high"],
            ),
            mk_model(
                "claude-sonnet-4-6[1m]",
                "Claude Sonnet 4.6 [1m]",
                1_000_000,
                &["low", "medium", "high"],
            ),
            mk_model(
                "claude-sonnet-4-6-20250514",
                "Claude Sonnet 4.6 (20250514)",
                200_000,
                &["medium"],
            ),
            mk_model("agy-pro-thinking-low", "Agy Pro Low", 128_000, &[]),
            mk_model("agy-pro-thinking-high", "Agy Pro High", 128_000, &[]),
            mk_model(
                "agy-pro-thinking-high-fast",
                "Agy Pro High Fast",
                128_000,
                &[],
            ),
            mk_model("solo-model[1m]", "Solo 1M", 1_000_000, &[]),
        ];
        let groups = fold_runtime_models(&models);
        assert_eq!(groups.len(), 3);

        let sonnet = groups
            .iter()
            .find(|g| g.base_id == "claude-sonnet-4-6")
            .unwrap();
        assert_eq!(sonnet.snapshots.len(), 1);
        assert_eq!(sonnet.snapshots[0].id, "claude-sonnet-4-6-20250514");
        assert!(sonnet
            .options
            .iter()
            .any(|o| o.id == SYNTHETIC_CONTEXT_OPTION_ID));
        let (resolved_1m, effort_1m) = resolve_folded_model_selection(
            sonnet,
            Some("high"),
            &[OptionValue {
                id: SYNTHETIC_CONTEXT_OPTION_ID.into(),
                value: "1m".into(),
            }],
        );
        assert_eq!(resolved_1m, "claude-sonnet-4-6[1m]");
        assert_eq!(effort_1m.as_deref(), Some("high"));

        let agy = groups.iter().find(|g| g.base_id == "agy-pro").unwrap();
        assert_eq!(agy.supported_reasoning_efforts, vec!["low", "high"]);
        assert!(agy.options.iter().any(|o| o.id == SYNTHETIC_SPEED_OPTION_ID));
        let (resolved_fast, effort_out) = resolve_folded_model_selection(
            agy,
            Some("high"),
            &[OptionValue {
                id: SYNTHETIC_SPEED_OPTION_ID.into(),
                value: "true".into(),
            }],
        );
        assert_eq!(resolved_fast, "agy-pro-thinking-high-fast");
        assert_eq!(effort_out, None);

        // 孤立单条 [1m] 严禁折叠改名
        let solo = groups
            .iter()
            .find(|g| g.primary_model_id == "solo-model[1m]")
            .unwrap();
        assert_eq!(solo.display_name, "Solo 1M");
        assert!(solo.options.is_empty());
    }

    #[test]
    fn keeps_standalone_date_snapshot_when_no_non_snapshot_base_exists() {
        let models = vec![
            mk_model("orphan-model@20250514", "Orphan Snapshot", 128_000, &[]),
            mk_model("pair-model", "Pair Model", 128_000, &[]),
            mk_model("pair-model@20250514", "Pair Snapshot", 128_000, &[]),
        ];
        let groups = fold_runtime_models(&models);
        assert_eq!(groups.len(), 2);

        let orphan = groups
            .iter()
            .find(|g| g.primary_model_id == "orphan-model@20250514")
            .unwrap();
        assert!(orphan.snapshots.is_empty());

        let pair = groups
            .iter()
            .find(|g| g.primary_model_id == "pair-model")
            .unwrap();
        assert_eq!(pair.snapshots.len(), 1);
        assert_eq!(pair.snapshots[0].id, "pair-model@20250514");
    }

    #[test]
    fn skips_synthetic_speed_when_native_speed_option_exists() {
        let mut base = mk_model("gpt-5", "GPT-5", 200_000, &["medium", "high"]);
        base.options.push(OptionDescriptor {
            id: "service_tier".into(),
            label: "Speed".into(),
            kind: OptionKind::Select,
            role: OptionRole::Speed,
            choices: vec![OptionChoice {
                value: "fast".into(),
                label: "Fast".into(),
                description: None,
                conflicts_with: Vec::new(),
            }],
            current_value: None,
            idle_only: false,
        });
        let fast = mk_model("gpt-5-fast", "GPT-5 Fast", 200_000, &["medium", "high"]);
        let groups = fold_runtime_models(&[base, fast]);
        assert_eq!(groups.len(), 1);
        assert!(!groups[0]
            .options
            .iter()
            .any(|o| o.id == SYNTHETIC_SPEED_OPTION_ID));
        assert!(groups[0].options.iter().any(|o| o.id == "service_tier"));
    }

    #[test]
    fn strips_synthetic_options_only() {
        let out = strip_synthetic_extra_options(&[
            OptionValue {
                id: SYNTHETIC_CONTEXT_OPTION_ID.into(),
                value: "1m".into(),
            },
            OptionValue {
                id: " __zf_context_tier".into(),
                value: "1m".into(),
            },
            OptionValue {
                id: "   ".into(),
                value: "ignored".into(),
            },
            OptionValue {
                id: " fast_mode ".into(),
                value: "true".into(),
            },
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "fast_mode");
        assert_eq!(out[0].value, "true");
    }

    #[test]
    fn resolve_folded_selection_prefers_downward_tie_break_on_baked_efforts() {
        let models = vec![
            mk_model("m-thinking-high", "M High", 128_000, &[]),
            mk_model("m-thinking-max", "M Max", 128_000, &[]),
        ];
        let groups = fold_runtime_models(&models);
        assert_eq!(groups.len(), 1);
        let (resolved, effort_out) =
            resolve_folded_model_selection(&groups[0], Some("xhigh"), &[]);
        assert_eq!(resolved, "m-thinking-high");
        assert_eq!(effort_out, None);
    }
}

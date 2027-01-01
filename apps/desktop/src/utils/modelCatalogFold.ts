/**
 * 10 级有序思考谱系、跨模型最近档向下偏向吸附与确定性模型族变体折叠引擎。
 *
 * 与 Rust 端 `crates/zf-contracts/src/reasoning.rs` 及 `model_catalog.rs` 保持 1:1 严格同构。
 */

import type { ModelDescriptor, OptionChoice, OptionDescriptor, OptionValue } from "../types";

/** 仅用于折叠 UI 的合成选项前缀（严禁透传给底层运行时插件）。 */
export const SYNTHETIC_OPTION_PREFIX = "__zf_";
/** 合成上下文窗口档位选项 ID。 */
export const SYNTHETIC_CONTEXT_OPTION_ID = "__zf_context_tier";
/** 合成速度档位选项 ID。 */
export const SYNTHETIC_SPEED_OPTION_ID = "__zf_speed";

/** 10 级思考谱系标准英文展示标签（下标对应秩 0..9）。 */
const CANONICAL_EFFORT_LABELS = [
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
] as const;

/** 当组内无纯基准模型时，允许从展示名尾部清理的变体标签词。 */
const DISPLAY_SUFFIXES = [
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
] as const;

/** 折叠模型组内指向真实运行时模型的变体映射项。 */
export interface ModelVariantTarget {
  modelId: string;
  contextTier: string | null;
  effort: string | null;
  speed: string | null;
  contextWindow: number;
}

/** 同运行时下按主干折叠后的模型分组。 */
export interface FoldedModelGroup {
  baseId: string;
  displayName: string;
  primaryModelId: string;
  isDefault: boolean;
  contextWindow: number;
  description: string | null;
  defaultReasoningEffort: string | null;
  supportedReasoningEfforts: string[];
  options: OptionDescriptor[];
  variants: ModelVariantTarget[];
  snapshots: ModelDescriptor[];
}

/** 还原折叠模型选择后的真实下发参数。 */
export interface ResolvedFoldedModelSelection {
  modelId: string;
  reasoningEffort: string | null;
}

interface ParsedVariantAxes {
  baseId: string;
  contextTier: string | null;
  effort: string | null;
  speed: string | null;
  snapshotDate: string | null;
}

/** 规范化思考等级词元：去首尾空白、转小写，并将 `_` 与空白折叠为单个 `-`。 */
function normalizeEffortToken(raw: string): string {
  const trimmed = raw.trim();
  let out = "";
  let prevDash = false;
  for (let i = 0; i < trimmed.length; i += 1) {
    const ch = trimmed[i]!;
    if (ch === "_" || ch === "-" || /\s/.test(ch)) {
      if (out.length > 0 && !prevDash) {
        out += "-";
        prevDash = true;
      }
    } else {
      out += ch.toLowerCase();
      prevDash = false;
    }
  }
  return out.endsWith("-") ? out.slice(0, -1) : out;
}

/** 返回思考等级的规范有序秩（0..9）；`"default"` / `"auto"` 与未知字符串返回 `null`。 */
export function effortRank(raw: string): number | null {
  switch (normalizeEffortToken(raw)) {
    case "off":
    case "none":
    case "disabled":
    case "0":
      return 0;
    case "minimal":
    case "min":
      return 1;
    case "low":
      return 2;
    case "low-medium":
    case "medium-low":
      return 3;
    case "medium":
    case "med":
    case "normal":
    case "standard":
    case "balanced":
      return 4;
    case "medium-high":
    case "high-medium":
      return 5;
    case "high":
      return 6;
    case "xhigh":
    case "x-high":
    case "very-high":
    case "extra-high":
    case "veryhigh":
    case "extrahigh":
      return 7;
    case "max":
    case "maximum":
      return 8;
    case "ultra":
    case "ultrathink":
      return 9;
    default:
      return null;
  }
}

/** 返回统一英文展示标签（与 Rust `canonical_effort_label` 规则一致）。 */
export function canonicalEffortLabel(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  const rank = effortRank(trimmed);
  if (rank !== null) {
    return CANONICAL_EFFORT_LABELS[rank]!;
  }
  if (normalizeEffortToken(trimmed) === "default") {
    return "Default";
  }
  return trimmed;
}

/** 按 10 级谱系升序排列模型支持的思考档位，保留原厂字符串与未知项相对顺序。 */
export function sortEffortsByRank(efforts: readonly string[]): string[] {
  const seen = new Set<string>();
  const indexed: Array<{ group: number; rank: number; idx: number; raw: string }> = [];
  efforts.forEach((item, idx) => {
    const trimmed = item.trim();
    if (!trimmed) return;
    const dedupKey = trimmed.toLowerCase();
    if (seen.has(dedupKey)) return;
    seen.add(dedupKey);
    const rank = effortRank(trimmed);
    indexed.push({
      group: rank !== null ? 0 : 1,
      rank: rank ?? 0,
      idx,
      raw: item,
    });
  });
  indexed.sort((a, b) => a.group - b.group || a.rank - b.rank || a.idx - b.idx);
  return indexed.map((entry) => entry.raw);
}

function findSupportedMatch(supported: readonly string[], target: string): string | null {
  const targetTrim = target.trim();
  if (!targetTrim) return null;
  const targetLower = targetTrim.toLowerCase();
  const exact = supported.find((cand) => cand.trim().toLowerCase() === targetLower);
  if (exact !== undefined) return exact;
  const targetNorm = normalizeEffortToken(targetTrim);
  return supported.find((cand) => normalizeEffortToken(cand) === targetNorm) ?? null;
}

/** 跨模型/跨运行时吸附思考等级：精确/同秩别名优先，否则按秩差最小吸附且平局偏向更低秩。 */
export function snapReasoningEffort(
  desired: string | null | undefined,
  supported: readonly string[],
  defaultEffort?: string | null
): string | null {
  if (supported.length === 0) return null;
  const desiredRaw = desired?.trim() ?? "";
  if (!desiredRaw) return null;
  const desiredNorm = normalizeEffortToken(desiredRaw);
  if (desiredNorm === "default" || desiredNorm === "auto") return null;

  const direct = findSupportedMatch(supported, desiredRaw);
  if (direct !== null) return direct;

  const targetRank = effortRank(desiredRaw);
  if (targetRank !== null) {
    let best: { diff: number; rank: number; idx: number; raw: string } | null = null;
    supported.forEach((cand, idx) => {
      const r = effortRank(cand);
      if (r === null) return;
      const diff = Math.abs(r - targetRank);
      if (
        !best ||
        diff < best.diff ||
        (diff === best.diff && (r < best.rank || (r === best.rank && idx < best.idx)))
      ) {
        best = { diff, rank: r, idx, raw: cand };
      }
    });
    if (best) return (best as { raw: string }).raw;
  }

  return defaultEffort ? findSupportedMatch(supported, defaultEffort) : null;
}

/** 大小写不敏感剥离尾部后缀。 */
function stripSuffixIgnoreCase(s: string, suffix: string): string | null {
  if (s.length < suffix.length) return null;
  const splitAt = s.length - suffix.length;
  return s.slice(splitAt).toLowerCase() === suffix.toLowerCase() ? s.slice(0, splitAt) : null;
}

/** 剥离尾部单次出现的思考变体后缀（仅当后缀属于已知 10 级思考谱系时触发）。 */
function stripTrailingEffortSuffix(s: string): [string, string] | null {
  // 1. 匹配 `:<effort>`（如 `openai/gpt-5.4:xhigh`），非思考标签如 `:8b` 不剥离。
  const colonIdx = s.lastIndexOf(":");
  if (colonIdx >= 0) {
    const suffix = s.slice(colonIdx + 1);
    if (
      suffix.length > 0 &&
      !suffix.includes("/") &&
      !suffix.includes("[") &&
      effortRank(suffix) !== null
    ) {
      return [s.slice(0, colonIdx), suffix];
    }
  }

  // 2. 匹配 `-thinking-<effort>`（支持如 `-thinking-low-medium` 复合档位）。
  const lower = s.toLowerCase();
  const thinkingIdx = lower.lastIndexOf("-thinking-");
  if (thinkingIdx >= 0) {
    const suffix = s.slice(thinkingIdx + "-thinking-".length);
    if (
      suffix.length > 0 &&
      !suffix.includes("/") &&
      !suffix.includes(":") &&
      effortRank(suffix) !== null
    ) {
      return [s.slice(0, thinkingIdx), suffix];
    }
  }

  // 3. 匹配 `-<effort>-thinking`（优先匹配双段复合档位，再匹配单段档位）。
  const beforeThinking = stripSuffixIgnoreCase(s, "-thinking");
  if (beforeThinking !== null) {
    const lastDash = beforeThinking.lastIndexOf("-");
    const secondLastDash = lastDash > 0 ? beforeThinking.lastIndexOf("-", lastDash - 1) : -1;
    for (const candidateDash of [secondLastDash, lastDash]) {
      if (candidateDash < 0) continue;
      const suffix = beforeThinking.slice(candidateDash + 1);
      if (suffix.length > 0 && !suffix.includes("/") && effortRank(suffix) !== null) {
        return [beforeThinking.slice(0, candidateDash), suffix];
      }
    }
  }

  return null;
}

/** 计算用于持久化偏好记忆的规范 `modelId` 键；浮动别名（`default`/`auto`/`latest`/`none`）返回 `null`。 */
export function canonicalModelMemoryKey(rawModelId: string): string | null {
  let s = rawModelId.trim().toLowerCase();
  for (;;) {
    const stem =
      stripSuffixIgnoreCase(s, "[1m]") ??
      stripSuffixIgnoreCase(s, "[200k]") ??
      stripSuffixIgnoreCase(s, "-1m") ??
      stripSuffixIgnoreCase(s, ":1m") ??
      stripSuffixIgnoreCase(s, "-200k") ??
      stripSuffixIgnoreCase(s, ":200k") ??
      stripSuffixIgnoreCase(s, "-fast") ??
      stripSuffixIgnoreCase(s, ":fast");
    if (stem !== null) {
      s = stem;
      continue;
    }
    const strippedEffort = stripTrailingEffortSuffix(s);
    if (strippedEffort !== null) {
      s = strippedEffort[0];
      continue;
    }
    break;
  }

  const trimmed = s.trim();
  if (
    trimmed === "" ||
    trimmed === "default" ||
    trimmed === "auto" ||
    trimmed === "latest" ||
    trimmed === "none"
  ) {
    return null;
  }
  return trimmed;
}

/** 判断是否为 `20YYYYMMDD` 8 位日期快照后缀（`-20250514` 或 `@20250514`）。 */
function stripTrailingSnapshotDate(s: string): [string, string] | null {
  if (s.length <= 9) return null;
  const splitAt = s.length - 9;
  const sep = s[splitAt];
  if (sep !== "-" && sep !== "@") return null;
  const digits = s.slice(splitAt + 1);
  if (/^20\d{6}$/.test(digits)) {
    return [s.slice(0, splitAt), digits];
  }
  return null;
}

/** 解析模型 ID 的主干与正交变体轴（上下文 / 思考 / 速度 / 日期快照）。 */
function parseModelVariantAxes(rawId: string): ParsedVariantAxes {
  let current = rawId.trim();
  let contextTier: string | null = null;
  let effort: string | null = null;
  let speed: string | null = null;
  let snapshotDate: string | null = null;

  for (;;) {
    const ctx1m =
      stripSuffixIgnoreCase(current, "[1m]") ??
      stripSuffixIgnoreCase(current, "-1m") ??
      stripSuffixIgnoreCase(current, ":1m");
    if (ctx1m !== null) {
      if (contextTier === null) contextTier = "1m";
      current = ctx1m;
      continue;
    }
    const ctx200k =
      stripSuffixIgnoreCase(current, "[200k]") ??
      stripSuffixIgnoreCase(current, "-200k") ??
      stripSuffixIgnoreCase(current, ":200k");
    if (ctx200k !== null) {
      if (contextTier === null) contextTier = "200k";
      current = ctx200k;
      continue;
    }
    const fastStem =
      stripSuffixIgnoreCase(current, "-fast") ?? stripSuffixIgnoreCase(current, ":fast");
    if (fastStem !== null) {
      if (speed === null) speed = "fast";
      current = fastStem;
      continue;
    }
    const effortPair = stripTrailingEffortSuffix(current);
    if (effortPair !== null) {
      if (effort === null) effort = effortPair[1].toLowerCase();
      current = effortPair[0];
      continue;
    }
    const datePair = stripTrailingSnapshotDate(current);
    if (datePair !== null) {
      if (snapshotDate === null) snapshotDate = datePair[1];
      current = datePair[0];
      continue;
    }
    break;
  }

  return {
    baseId: current,
    contextTier,
    effort,
    speed,
    snapshotDate,
  };
}

function buildStandaloneGroup(
  model: ModelDescriptor,
  snapshots: ModelDescriptor[]
): FoldedModelGroup {
  return {
    baseId: model.id,
    displayName: model.display_name,
    primaryModelId: model.id,
    isDefault: model.is_default,
    contextWindow: model.context_window,
    description: model.description ?? null,
    defaultReasoningEffort: model.default_reasoning_effort ?? null,
    supportedReasoningEfforts: sortEffortsByRank(model.supported_reasoning_efforts ?? []),
    options: (model.options ?? []).map((opt) => ({
      ...opt,
      choices: opt.choices.map((c) => ({ ...c })),
    })),
    variants: [
      {
        modelId: model.id,
        contextTier: null,
        effort: null,
        speed: null,
        contextWindow: model.context_window,
      },
    ],
    snapshots,
  };
}

function cleanFoldedDisplayName(rawName: string): string {
  let s = rawName.trim();
  for (;;) {
    let stripped = false;
    for (const suffix of DISPLAY_SUFFIXES) {
      const prefix = stripSuffixIgnoreCase(s, suffix);
      if (prefix !== null) {
        const next = prefix.trimEnd();
        if (next.length > 0) {
          s = next;
          stripped = true;
          break;
        }
      }
    }
    if (!stripped) break;
  }
  return s;
}

function mergeNativeOptions(models: readonly ModelDescriptor[]): OptionDescriptor[] {
  const merged: OptionDescriptor[] = [];
  for (const model of models) {
    for (const opt of model.options ?? []) {
      const existing = merged.find((o) => o.id === opt.id);
      if (existing) {
        for (const choice of opt.choices) {
          if (!existing.choices.some((c) => c.value === choice.value)) {
            existing.choices.push({ ...choice });
          }
        }
      } else {
        merged.push({
          ...opt,
          choices: opt.choices.map((c) => ({ ...c })),
        });
      }
    }
  }
  return merged;
}

/** 格式化上下文窗口标签；非正数或非法数值返回 `null`。 */
export function formatContextWindowLabel(contextWindow: number): string | null {
  if (!Number.isFinite(contextWindow) || contextWindow <= 0) return null;
  if (contextWindow >= 1_000_000) {
    const m = contextWindow / 1_000_000;
    const formatted = Number.isInteger(m) ? `${m}` : `${Number(m.toFixed(1))}`;
    return `${formatted}M`;
  }
  if (contextWindow >= 1_000) {
    return `${Math.round(contextWindow / 1_000)}K`;
  }
  return `${Math.floor(contextWindow)}`;
}

function formatContextTierLabel(tier: string, contextWindow: number): string {
  if (tier !== "default") {
    return tier.toUpperCase();
  }
  return formatContextWindowLabel(contextWindow) ?? "Standard";
}

/** 按同源规则折叠同一运行时下的模型族变体（`[1m]` / `-thinking-*` / `-fast` / 日期快照）。 */
export function foldRuntimeModels(models: readonly ModelDescriptor[]): FoldedModelGroup[] {
  interface Bucket {
    baseKey: string;
    nonSnapshots: Array<{ model: ModelDescriptor; axes: ParsedVariantAxes }>;
    snapshots: ModelDescriptor[];
  }

  const buckets: Bucket[] = [];
  for (const model of models) {
    const axes = parseModelVariantAxes(model.id);
    const baseKey = axes.baseId.toLowerCase();
    let bucket = buckets.find((b) => b.baseKey === baseKey);
    if (!bucket) {
      bucket = { baseKey, nonSnapshots: [], snapshots: [] };
      buckets.push(bucket);
    }
    if (axes.snapshotDate !== null) {
      bucket.snapshots.push(model);
    } else {
      bucket.nonSnapshots.push({ model, axes });
    }
  }

  const groups: FoldedModelGroup[] = [];
  for (const bucket of buckets) {
    // 无非日期主模型时，日期快照必须独立展示，绝不强行隐藏。
    if (bucket.nonSnapshots.length === 0) {
      for (const snap of bucket.snapshots) {
        groups.push(buildStandaloneGroup(snap, []));
      }
      continue;
    }

    // 仅 1 条非日期变体时严禁折叠或改名（仍可挂载同族日期快照）。
    if (bucket.nonSnapshots.length === 1) {
      groups.push(buildStandaloneGroup(bucket.nonSnapshots[0]!.model, [...bucket.snapshots]));
      continue;
    }

    // 选择主模型：优先无任何变体后缀且为默认者，其次普通默认，再次非快速/标准上下文者。
    let primaryIdx = 0;
    let bestKey: [number, number, number, number, number] | null = null;
    bucket.nonSnapshots.forEach(({ model, axes }, idx) => {
      const isPureBase =
        axes.contextTier === null && axes.effort === null && axes.speed === null;
      const noSpeedNoCtx = axes.contextTier === null && axes.speed === null;
      const noSpeed = axes.speed === null;
      const key: [number, number, number, number, number] = [
        isPureBase ? 0 : 1,
        model.is_default ? 0 : 1,
        noSpeedNoCtx ? 0 : 1,
        noSpeed ? 0 : 1,
        idx,
      ];
      if (
        !bestKey ||
        key[0] < bestKey[0] ||
        (key[0] === bestKey[0] &&
          (key[1] < bestKey[1] ||
            (key[1] === bestKey[1] &&
              (key[2] < bestKey[2] ||
                (key[2] === bestKey[2] &&
                  (key[3] < bestKey[3] ||
                    (key[3] === bestKey[3] && key[4] < bestKey[4])))))))
      ) {
        bestKey = key;
        primaryIdx = idx;
      }
    });

    const { model: primaryModel, axes: primaryAxes } = bucket.nonSnapshots[primaryIdx]!;
    const primaryHasNoAxes =
      primaryAxes.contextTier === null &&
      primaryAxes.effort === null &&
      primaryAxes.speed === null;
    const displayName = primaryHasNoAxes
      ? primaryModel.display_name
      : cleanFoldedDisplayName(primaryModel.display_name);

    const contextWindow =
      primaryModel.context_window > 0
        ? primaryModel.context_window
        : Math.max(0, ...bucket.nonSnapshots.map(({ model }) => model.context_window));

    const description =
      primaryModel.description ??
      bucket.nonSnapshots.find(({ model }) => Boolean(model.description))?.model.description ??
      null;

    const rawEfforts: string[] = [];
    for (const { model, axes } of bucket.nonSnapshots) {
      rawEfforts.push(...(model.supported_reasoning_efforts ?? []));
      if (axes.effort !== null) rawEfforts.push(axes.effort);
    }
    const supportedReasoningEfforts = sortEffortsByRank(rawEfforts);

    const options = mergeNativeOptions(bucket.nonSnapshots.map(({ model }) => model));

    // 存在 >= 2 种上下文档位时生成合成 `__zf_context_tier` 选择项。
    const contextTiers: Array<{ tier: string; contextWindow: number }> = [];
    for (const { model, axes } of bucket.nonSnapshots) {
      const key = axes.contextTier ?? "default";
      if (!contextTiers.some((item) => item.tier === key)) {
        contextTiers.push({ tier: key, contextWindow: model.context_window });
      }
    }
    if (contextTiers.length >= 2) {
      const choices: OptionChoice[] = contextTiers.map(({ tier, contextWindow: ctx }) => ({
        value: tier,
        label: formatContextTierLabel(tier, ctx),
        description: null,
        conflicts_with: [],
      }));
      options.push({
        id: SYNTHETIC_CONTEXT_OPTION_ID,
        label: "Context",
        kind: "select",
        role: "other",
        choices,
        current_value: primaryAxes.contextTier ?? "default",
        idle_only: false,
      });
    }

    // 存在 >= 2 种速度档且模型尚未声明原生 `role === "speed"` 时生成合成 `__zf_speed`。
    const hasNativeSpeed = options.some((opt) => opt.role === "speed");
    const hasFastVariant = bucket.nonSnapshots.some(({ axes }) => axes.speed !== null);
    const hasStandardVariant = bucket.nonSnapshots.some(({ axes }) => axes.speed === null);
    if (!hasNativeSpeed && hasFastVariant && hasStandardVariant) {
      options.push({
        id: SYNTHETIC_SPEED_OPTION_ID,
        label: "Speed",
        kind: "boolean",
        role: "speed",
        choices: [
          { value: "false", label: "Standard", description: null, conflicts_with: [] },
          { value: "true", label: "Fast", description: null, conflicts_with: [] },
        ],
        current_value: primaryAxes.speed !== null ? "true" : "false",
        idle_only: false,
      });
    }

    const variants: ModelVariantTarget[] = bucket.nonSnapshots.map(({ model, axes }) => ({
      modelId: model.id,
      contextTier: axes.contextTier,
      effort: axes.effort,
      speed: axes.speed,
      contextWindow: model.context_window,
    }));

    groups.push({
      baseId: primaryAxes.baseId,
      displayName,
      primaryModelId: primaryModel.id,
      isDefault: bucket.nonSnapshots.some(({ model }) => model.is_default),
      contextWindow,
      description,
      defaultReasoningEffort: primaryModel.default_reasoning_effort ?? null,
      supportedReasoningEfforts,
      options,
      variants,
      snapshots: [...bucket.snapshots],
    });
  }

  return groups;
}

/** 根据折叠主模型 + 选择的思考等级与选项，还原真实下发给运行时的 `modelId` 与有效思考等级。 */
export function resolveFoldedModelSelection(
  group: FoldedModelGroup,
  selectedEffort: string | null | undefined,
  selectedOptions: readonly OptionValue[]
): ResolvedFoldedModelSelection {
  const cleanEffort = selectedEffort?.trim() || null;

  if (group.variants.length <= 1) {
    const effortOut = group.variants[0]?.effort !== null && group.variants[0]?.effort !== undefined
      ? null
      : cleanEffort;
    return { modelId: group.primaryModelId, reasoningEffort: effortOut };
  }

  const ctxOpt = selectedOptions.find((o) => o.id === SYNTHETIC_CONTEXT_OPTION_ID);
  const wantCtx = (() => {
    const v = ctxOpt?.value.trim().toLowerCase() ?? "";
    return v === "" || v === "default" ? null : v;
  })();

  const speedOpt = selectedOptions.find((o) => o.id === SYNTHETIC_SPEED_OPTION_ID);
  const wantSpeed = (() => {
    const v = speedOpt?.value.trim().toLowerCase() ?? "";
    return v === "true" || v === "fast" || v === "1" ? "fast" : null;
  })();

  const wantEffort =
    cleanEffort &&
    cleanEffort.toLowerCase() !== "default" &&
    cleanEffort.toLowerCase() !== "auto"
      ? cleanEffort
      : null;
  const wantEffortRank = wantEffort ? effortRank(wantEffort) : null;

  let bestTarget: ModelVariantTarget | null = null;
  let bestScore = -Infinity;
  let bestIdx = Infinity;

  group.variants.forEach((v, idx) => {
    const ctxScore =
      wantCtx !== null && v.contextTier !== null && v.contextTier.toLowerCase() === wantCtx
        ? 1_000
        : wantCtx === null && v.contextTier === null
          ? 1_000
          : 0;
    const speedScore =
      wantSpeed !== null && v.speed !== null && v.speed.toLowerCase() === wantSpeed
        ? 1_000
        : wantSpeed === null && v.speed === null
          ? 1_000
          : 0;

    let effortScore = 0;
    if (wantEffort !== null && v.effort !== null) {
      if (v.effort.toLowerCase() === wantEffort.toLowerCase()) {
        effortScore = 1_000;
      } else {
        const vr = effortRank(v.effort);
        if (wantEffortRank !== null && vr !== null) {
          // 不同思考档位时优先秩差更小；同秩差平局偏向更低秩。
          effortScore =
            wantEffortRank === vr ? 1_000 : 150 - Math.abs(wantEffortRank - vr) * 10 - vr;
        }
      }
    } else if (wantEffort === null && v.effort === null) {
      effortScore = 500;
    } else if (wantEffort !== null && v.effort === null) {
      effortScore = 200;
    }

    const primaryBonus = v.modelId === group.primaryModelId ? 1 : 0;
    const total = ctxScore + speedScore + effortScore + primaryBonus;

    if (total > bestScore || (total === bestScore && idx < bestIdx)) {
      bestScore = total;
      bestIdx = idx;
      bestTarget = v;
    }
  });

  if (!bestTarget) {
    return { modelId: group.primaryModelId, reasoningEffort: cleanEffort };
  }

  const chosen = bestTarget as ModelVariantTarget;
  // 若变体 ID 本身已固化思考后缀（如 `-thinking-high`），不再重复下发 `reasoningEffort`。
  return {
    modelId: chosen.modelId,
    reasoningEffort: chosen.effort !== null ? null : cleanEffort,
  };
}

/** 剥离仅用于折叠 UI 的 `__zf_*` 合成选项与空 ID 项（先 trim 再校验），严禁透传给底层运行时插件。 */
export function stripSyntheticExtraOptions(options: readonly OptionValue[]): OptionValue[] {
  const out: OptionValue[] = [];
  for (const o of options) {
    const id = o.id.trim();
    if (!id || id.startsWith(SYNTHETIC_OPTION_PREFIX)) continue;
    out.push({ ...o, id });
  }
  return out;
}

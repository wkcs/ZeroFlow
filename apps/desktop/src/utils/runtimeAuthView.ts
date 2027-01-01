/**
 * 多运行时适配 v3 二期 UI 纯函数工具集：
 * - 运行时三态认证视图解析（兼容顶层与 `scan` 嵌套形状）；
 * - 模型动态选项与 `conflicts_with` 互斥消解；
 * - 活会话实时命令与初始探测命令合并，以及 `builtin > provider/mcp_prompt/skill > plugin` 判定。
 */

import type {
  AuthState,
  OptionDescriptor,
  OptionValue,
  RuntimeView,
  SlashCommandDescriptor,
} from "../types";

export interface RuntimeAuthView {
  authState: AuthState;
  loginHint: string | null;
  accountLabel: string | null;
  dotColor: string;
  label: string;
  badgeVariant: "ok" | "warn" | "err" | "neutral";
  tooltip: string;
}

/** 兼容顶层与 `scan` 嵌套的运行时三态认证读取（`unknown` 保持柔和待验证，绝不误报红灯）。 */
export function resolveRuntimeAuthView(
  rt: RuntimeView,
  labels: {
    ready: string;
    needLogin: string;
    offline: string;
    disabled: string;
    authUnknown: string;
  }
): RuntimeAuthView {
  const extended = rt as RuntimeView & { account_label?: string | null };
  const rawAuthState = rt.auth_state ?? rt.scan?.auth_state;
  const loginHint = (rt.login_hint ?? rt.scan?.login_hint ?? null)?.trim() || null;
  const accountLabel = (extended.account_label ?? rt.scan?.account_label ?? null)?.trim() || null;

  let authState: AuthState;
  if (rawAuthState === "authenticated" || rawAuthState === "unauthenticated" || rawAuthState === "unknown") {
    authState = rawAuthState;
  } else if (rt.status === "need_login") {
    authState = "unauthenticated";
  } else if (rt.scan?.authenticated === true) {
    authState = "authenticated";
  } else if (rt.scan?.authenticated === false && rt.status === "ready") {
    authState = "unknown";
  } else {
    authState = "unknown";
  }

  let dotColor = "var(--zf-ok)";
  let label = labels.ready;
  let badgeVariant: RuntimeAuthView["badgeVariant"] = "ok";

  if (!rt.enabled || rt.status === "disabled") {
    dotColor = "var(--zf-text-faint)";
    label = labels.disabled;
    badgeVariant = "neutral";
  } else if (rt.status === "offline") {
    dotColor = "var(--zf-err)";
    label = labels.offline;
    badgeVariant = "err";
  } else if (authState === "unauthenticated" || rt.status === "need_login") {
    dotColor = "var(--zf-warn)";
    label = labels.needLogin;
    badgeVariant = "warn";
  } else if (authState === "unknown") {
    // 待验证态使用中性柔和色点，绝不使用报错红灯
    dotColor = "var(--zf-text-muted)";
    label = labels.authUnknown;
    badgeVariant = "neutral";
  }

  const tooltipParts = [`${rt.display_name} · ${label}`];
  if (accountLabel) tooltipParts.push(accountLabel);
  if (loginHint && authState !== "authenticated") tooltipParts.push(loginHint);

  return {
    authState,
    loginHint,
    accountLabel,
    dotColor,
    label,
    badgeVariant,
    tooltip: tooltipParts.join("\n"),
  };
}

function normalizeCmdToken(raw: string): string {
  return raw.trim().replace(/^\/+/, "").toLowerCase();
}

/** 合并活会话推送的实时斜杠命令与初始探测命令（同名时以实时推送为准）。 */
export function mergeLiveAndProbedCommands(
  probed: readonly SlashCommandDescriptor[],
  live: readonly SlashCommandDescriptor[]
): SlashCommandDescriptor[] {
  if (live.length === 0) return probed.length > 0 ? [...probed] : [];
  if (probed.length === 0) return [...live];

  const liveNames = new Set(live.map((c) => normalizeCmdToken(c.name)).filter(Boolean));
  const merged: SlashCommandDescriptor[] = [...live];
  for (const item of probed) {
    const key = normalizeCmdToken(item.name);
    if (!key || liveNames.has(key)) continue;
    merged.push(item);
  }
  return merged;
}

/** 判断命令是否由当前运行时原生声明（覆盖 `provider`、`mcp_prompt` 与 `skill` 三类，均优先于插件扩展命令）。 */
export function isProviderDeclaredSlashCommand(
  command: string,
  providerCommands: readonly SlashCommandDescriptor[]
): boolean {
  const norm = normalizeCmdToken(command);
  if (!norm) return false;
  if (norm.startsWith("skill:")) return true;
  return providerCommands.some((desc) => {
    const name = normalizeCmdToken(desc.name);
    if (name === norm) return true;
    return (desc.aliases ?? []).some((alias) => normalizeCmdToken(alias) === norm);
  });
}

/** 查找命令文本中首个模板占位符（`{{slot}}` 或 `$ARGUMENTS`）的起止偏移，供自动反选。 */
export function findFirstCommandPlaceholderRange(
  text: string
): { start: number; end: number; token: string } | null {
  let offset = 0;
  while (offset < text.length) {
    const open = text.indexOf("{{", offset);
    if (open === -1) break;
    const close = text.indexOf("}}", open + 2);
    if (close === -1) break;
    const inner = text.slice(open + 2, close);
    if (inner.trim().length > 0 && !inner.includes("\n")) {
      return { start: open, end: close + 2, token: text.slice(open, close + 2) };
    }
    offset = close + 2;
  }
  const argIdx = text.indexOf("$ARGUMENTS");
  if (argIdx >= 0) {
    return {
      start: argIdx,
      end: argIdx + "$ARGUMENTS".length,
      token: "$ARGUMENTS",
    };
  }
  return null;
}

/**
 * 合并模型目录声明的选项与热会话动态选项，按 `id` 去重（热会话当前值优先）。
 * 若已有独立思考等级列表，默认跳过 `role === "reasoning"` 避免重复渲染。
 */
export function mergeModelDisplayOptions(
  groupOptions: readonly OptionDescriptor[],
  liveDynamicOptions: readonly OptionDescriptor[],
  hasEffortList: boolean
): OptionDescriptor[] {
  const byId = new Map<string, OptionDescriptor>();
  for (const opt of groupOptions) {
    if (hasEffortList && opt.role === "reasoning") continue;
    byId.set(opt.id, { ...opt, choices: opt.choices.map((c) => ({ ...c })) });
  }
  for (const liveOpt of liveDynamicOptions) {
    if (hasEffortList && liveOpt.role === "reasoning") continue;
    const existing = byId.get(liveOpt.id);
    if (existing) {
      byId.set(liveOpt.id, {
        ...existing,
        ...liveOpt,
        choices: liveOpt.choices.length > 0
          ? liveOpt.choices.map((c) => ({ ...c }))
          : existing.choices,
      });
    } else {
      byId.set(liveOpt.id, {
        ...liveOpt,
        choices: liveOpt.choices.map((c) => ({ ...c })),
      });
    }
  }
  return Array.from(byId.values());
}

/**
 * 应用某个动态选项选择并按 `conflicts_with` 自动解除双向互斥项，返回新键值表与被清除的选项标签。
 */
export function applyOptionSelectionWithConflicts(
  options: readonly OptionDescriptor[],
  currentValues: Record<string, string>,
  optionId: string,
  nextValue: string
): { values: Record<string, string>; clearedLabels: string[] } {
  const next: Record<string, string> = { ...currentValues, [optionId]: nextValue };
  const clearedLabels: string[] = [];

  const targetOpt = options.find((o) => o.id === optionId);
  const chosenChoice = targetOpt?.choices.find((c) => c.value === nextValue);

  // 1. 当前选项声明的互斥目标
  for (const conflict of chosenChoice?.conflicts_with ?? []) {
    if (next[conflict.option_id] === conflict.value) {
      const otherOpt = options.find((o) => o.id === conflict.option_id);
      if (otherOpt) {
        const fallback = otherOpt.choices.find((c) => c.value !== conflict.value);
        if (fallback) {
          next[conflict.option_id] = fallback.value;
        } else {
          delete next[conflict.option_id];
        }
        clearedLabels.push(otherOpt.label);
      } else {
        delete next[conflict.option_id];
        clearedLabels.push(conflict.option_id);
      }
    }
  }

  // 2. 反向检查：其他当前激活项是否声明与 (optionId, nextValue) 互斥
  for (const otherOpt of options) {
    if (otherOpt.id === optionId) continue;
    const otherVal = next[otherOpt.id];
    if (otherVal === undefined) continue;
    const otherChoice = otherOpt.choices.find((c) => c.value === otherVal);
    const hitsConflict = (otherChoice?.conflicts_with ?? []).some(
      (c) => c.option_id === optionId && c.value === nextValue
    );
    if (hitsConflict) {
      const fallback = otherOpt.choices.find((c) => c.value !== otherVal);
      if (fallback) {
        next[otherOpt.id] = fallback.value;
      } else {
        delete next[otherOpt.id];
      }
      if (!clearedLabels.includes(otherOpt.label)) {
        clearedLabels.push(otherOpt.label);
      }
    }
  }

  return { values: next, clearedLabels };
}

/** 将键值字典转换为 `OptionValue[]` 数组。 */
export function recordToOptionValues(record: Record<string, string>): OptionValue[] {
  return Object.entries(record).map(([id, value]) => ({ id, value }));
}

const TRUE_BOOL_TOKENS = new Set(["true", "1", "yes", "on", "fast", "enabled"]);
const FALSE_BOOL_TOKENS = new Set(["false", "0", "no", "off", "standard", "default", "disabled"]);

/** 从 `boolean` 选项的 `choices` 中解析真实的开/关值（缺省回退 `"true"` / `"false"`）。 */
export function resolveBooleanOptionValues(
  opt: Pick<OptionDescriptor, "choices">
): { offValue: string; onValue: string } {
  const choices = opt.choices ?? [];
  const matchedOn = choices.find((c) => TRUE_BOOL_TOKENS.has(c.value.trim().toLowerCase()));
  const matchedOff = choices.find((c) => FALSE_BOOL_TOKENS.has(c.value.trim().toLowerCase()));
  if (matchedOn && matchedOff) {
    return { offValue: matchedOff.value, onValue: matchedOn.value };
  }
  if (choices.length >= 2) {
    return { offValue: choices[0]!.value, onValue: choices[1]!.value };
  }
  if (matchedOn) {
    return { offValue: "false", onValue: matchedOn.value };
  }
  if (matchedOff) {
    return { offValue: matchedOff.value, onValue: "true" };
  }
  return { offValue: "false", onValue: "true" };
}

/**
 * 合并既有非合成 `extra_options` 与本次选项变更结果，仅保留未出现在 `managedOptionIds` 中的外部既有键；
 * 若某个键属于当前选项组管理范围但本次已被互斥规则删除，则不得从 `existingExtra` 复活；
 * 同时剔除空白键与 `__zf_*` 合成键。
 */
export function mergePreservedExtraOptions(
  existingExtra: Record<string, string>,
  updatedValues: Record<string, string>,
  managedOptionIds?: Iterable<string>
): OptionValue[] {
  const managed = new Set<string>();
  if (managedOptionIds) {
    for (const rawId of managedOptionIds) {
      const id = rawId.trim();
      if (id) managed.add(id);
    }
  }
  const merged = new Map<string, string>();
  for (const [rawId, val] of Object.entries(existingExtra)) {
    const id = rawId.trim();
    if (!id || id.startsWith("__zf_") || managed.has(id)) continue;
    merged.set(id, val);
  }
  for (const [rawId, val] of Object.entries(updatedValues)) {
    const id = rawId.trim();
    if (!id || id.startsWith("__zf_")) continue;
    merged.set(id, val);
  }
  return Array.from(merged.entries()).map(([id, value]) => ({ id, value }));
}

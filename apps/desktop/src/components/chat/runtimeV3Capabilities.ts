/**
 * Phase 3A 运行时能力门控与上下文占用展示纯函数模块。
 *
 * 严格遵循「能力驱动、绝不伪造」原则：
 * - `rewind === "none"`（或能力未知）时彻底关闭回退按钮与历史消息编辑重发入口；
 * - `supports_fork === false` 时彻底关闭分叉入口；
 * - `side_question === "none"` 或缺少原生会话时彻底关闭 `/btw` 支线问答；
 * - `supports_context_usage === false` 时彻底隐藏上下文进度环。
 */

import type { RewindSupport, RuntimeCapability, SideQuestionMode } from "../../types";
import { extractSlashCommandName } from "./composerSlashSearch";

export type ContextRingLevel = "normal" | "warn" | "danger";

export interface ContextRingLevelInfo {
  level: ContextRingLevel;
  /** 已用占总窗口比例（0..1，供 SVG 圆环描边计算） */
  ratio: number;
  /** 整数百分比（0..100） */
  percent: number;
  /** 紧凑百分比文案（如 `"42%"`） */
  percentLabel: string;
  /** 若底层上报真实自动压缩阈值且小于总窗口，返回其在总窗口中的比例（0..1） */
  autoCompactRatio: number | null;
}

export interface ContextBreakdownEntry {
  key: string;
  label: string;
  tokens: number;
}

export interface ForkTranscriptCheckOptions {
  /** 是否为当前时间线最新一条持久化轮次（后端允许直接从会话末尾分叉，不依赖历史锚点） */
  isLatestTurn?: boolean;
  prevHumanId?: number | null;
  nextTurnId?: number | null;
}

export interface TimelineActionAvailability {
  rewindMode: RewindSupport;
  canRewind: boolean;
  canRevertFiles: boolean;
  canStageRewind: boolean;
  canEditHumanTurn: boolean;
  canFork: boolean;
  sideQuestionMode: SideQuestionMode;
  canAskSideQuestion: boolean;
  showContextRing: boolean;
  canCompact: boolean;
  canCompactWithInstructions: boolean;
  canToggleAutoCompaction: boolean;
  canViewTurnDiff: boolean;
  /** Phase 3A：运行时是否支持轮次中途插话（`steering !== "none"`） */
  canSteer: boolean;
  /** Phase 3A：运行时是否支持原生跟进队列直通（`supports_native_followup_queue`） */
  canNativeFollowup: boolean;
  /** Phase 3A：运行时是否支持配置队列投放模式与清空（`supports_queue_mode`） */
  canConfigureQueueMode: boolean;
  /** 校验指定对话记录（及同轮回退备选记录）是否具备可执行的原生回滚锚点 */
  canRewindTranscript: (transcriptId: number, fallbackTranscriptId?: number | null) => boolean;
  /** 校验指定对话记录是否具备可执行的原生分叉条件 */
  canForkTranscript: (transcriptId: number, options?: ForkTranscriptCheckOptions) => boolean;
}

function normalizeRewindMode(raw?: RewindSupport | null): RewindSupport {
  if (raw === "history-and-files" || raw === "history-only") return raw;
  return "none";
}

function normalizeSideQuestionMode(raw?: SideQuestionMode | null): SideQuestionMode {
  if (raw === "native" || raw === "ephemeral-fork") return raw;
  return "none";
}

/**
 * 解析当前活跃运行时与会话状态下的时间线/输入栏原生动作可用性。
 *
 * - 当 `capabilities?.rewind === "none"` 或 `capabilities` 缺失时，强制 `canRewind = false` 且 `canEditHumanTurn = false`；
 * - 当传入 `checkpointByTranscriptId` 时，额外按每轮原生检查点与 `hasNativeSession` 做逐条精确门控。
 */
export function resolveTimelineActionAvailability(
  capabilities: Partial<RuntimeCapability> | null | undefined,
  hasNativeSession: boolean,
  checkpointByTranscriptId?: Record<string, string> | null
): TimelineActionAvailability {
  const rewindMode = normalizeRewindMode(capabilities?.rewind);
  const canRewind = rewindMode !== "none";
  const canRevertFiles = rewindMode === "history-and-files";
  const canStageRewind =
    rewindMode === "history-and-files" && Boolean(capabilities?.supports_staged_rewind);
  // 历史消息编辑重发底层依赖原生回退，rewind=none 时同步彻底关闭
  const canEditHumanTurn = canRewind;
  const canFork = Boolean(capabilities?.supports_fork);
  const sideQuestionMode = normalizeSideQuestionMode(capabilities?.side_question);
  const canAskSideQuestion = Boolean(hasNativeSession) && sideQuestionMode !== "none";
  const showContextRing = Boolean(capabilities?.supports_context_usage);
  const canCompact = Boolean(capabilities?.supports_compact);
  const canCompactWithInstructions =
    canCompact && Boolean(capabilities?.supports_compact_instructions);
  const canToggleAutoCompaction = Boolean(capabilities?.supports_auto_compaction_toggle);
  const canViewTurnDiff = Boolean(capabilities?.supports_turn_diff);
  const canSteer = (capabilities?.steering ?? "none") !== "none";
  const canNativeFollowup = Boolean(capabilities?.supports_native_followup_queue);
  const canConfigureQueueMode = Boolean(capabilities?.supports_queue_mode);

  const hasCheckpointMap =
    checkpointByTranscriptId !== undefined && checkpointByTranscriptId !== null;
  const hasCheckpointFor = (id: number | null | undefined): boolean => {
    if (!hasCheckpointMap || id == null || id <= 0) return false;
    const cp = checkpointByTranscriptId[String(id)];
    return typeof cp === "string" && cp.trim().length > 0;
  };

  const canRewindTranscript = (
    transcriptId: number,
    fallbackTranscriptId?: number | null
  ): boolean => {
    if (!canRewind || transcriptId <= 0) return false;
    if (!hasCheckpointMap) return true;
    if (!hasNativeSession) return false;
    return hasCheckpointFor(transcriptId) || hasCheckpointFor(fallbackTranscriptId);
  };

  const canForkTranscript = (
    transcriptId: number,
    options?: ForkTranscriptCheckOptions
  ): boolean => {
    if (!canFork || transcriptId <= 0) return false;
    if (!hasCheckpointMap) return Boolean(hasNativeSession);
    if (!hasNativeSession) return false;
    if (options?.isLatestTurn) return true;
    return (
      hasCheckpointFor(transcriptId) ||
      hasCheckpointFor(options?.prevHumanId) ||
      hasCheckpointFor(options?.nextTurnId)
    );
  };

  return {
    rewindMode,
    canRewind,
    canRevertFiles,
    canStageRewind,
    canEditHumanTurn,
    canFork,
    sideQuestionMode,
    canAskSideQuestion,
    showContextRing,
    canCompact,
    canCompactWithInstructions,
    canToggleAutoCompaction,
    canViewTurnDiff,
    canSteer,
    canNativeFollowup,
    canConfigureQueueMode,
    canRewindTranscript,
    canForkTranscript,
  };
}

/**
 * 计算上下文占用进度环状态等级与紧凑百分比：
 * - `>= 95%`：`"danger"`（警示红）
 * - 接近底层真实自动压缩线（`used >= autoCompactWindow * 0.9`）或 `>= 80%`：`"warn"`（暖琥珀）
 * - 其余：`"normal"`（中性灰蓝）
 */
export function formatContextRingLevel(
  usedTokens: number,
  contextWindow: number,
  autoCompactWindow?: number | null
): ContextRingLevelInfo {
  if (!Number.isFinite(contextWindow) || contextWindow <= 0) {
    return {
      level: "normal",
      ratio: 0,
      percent: 0,
      percentLabel: "0%",
      autoCompactRatio: null,
    };
  }

  const safeUsed = Number.isFinite(usedTokens) && usedTokens > 0 ? usedTokens : 0;
  const rawRatio = safeUsed / contextWindow;
  const ratio = Math.max(0, Math.min(1, rawRatio));
  const percent = Math.max(0, Math.min(100, Math.round(rawRatio * 100)));

  const hasValidAutoCompact =
    autoCompactWindow != null &&
    Number.isFinite(autoCompactWindow) &&
    autoCompactWindow > 0 &&
    autoCompactWindow < contextWindow;
  const autoCompactRatio = hasValidAutoCompact ? autoCompactWindow / contextWindow : null;

  let level: ContextRingLevel = "normal";
  if (rawRatio >= 0.95) {
    level = "danger";
  } else if (
    (hasValidAutoCompact && safeUsed >= autoCompactWindow * 0.9) ||
    rawRatio >= 0.8
  ) {
    level = "warn";
  }

  return {
    level,
    ratio,
    percent,
    percentLabel: `${percent}%`,
    autoCompactRatio,
  };
}

/** 将 Token 数量格式化为简洁紧凑文案（如 `850`、`12.4K`、`200K`、`1.05M`）。 */
export function formatCompactTokenCount(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return "0";
  const rounded = Math.round(tokens);
  if (rounded >= 1_000_000) {
    const m = rounded / 1_000_000;
    const text = m >= 10 ? m.toFixed(1) : m.toFixed(2);
    return `${text.replace(/\.?0+$/, "")}M`;
  }
  if (rounded >= 1_000) {
    const k = rounded / 1_000;
    const text = k >= 100 ? Math.round(k).toString() : k.toFixed(1);
    return `${text.replace(/\.0$/, "")}K`;
  }
  return String(rounded);
}

const BREAKDOWN_LABELS: Record<string, string> = {
  system: "System",
  system_prompt: "System",
  tools: "Tools",
  tool_definitions: "Tools",
  mcp: "MCP",
  mcp_tools: "MCP",
  messages: "Messages",
  history: "History",
  conversation: "Messages",
  memory: "Memory",
  files: "Files",
  attachments: "Attachments",
  reasoning: "Reasoning",
  other: "Other",
};

const NON_TOKEN_BREAKDOWN_KEYS = new Set([
  "cost",
  "cost_usd",
  "costusd",
  "total_cost",
  "totalcost",
  "currency",
  "amount",
  "usd",
  "price",
]);

function normalizeBreakdownKey(rawKey: string): string {
  return rawKey
    .trim()
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .toLowerCase()
    .replace(/[\s-]+/g, "_");
}

function isNonTokenBreakdownKey(rawKey: string): boolean {
  const norm = normalizeBreakdownKey(rawKey);
  if (!norm) return true;
  return NON_TOKEN_BREAKDOWN_KEYS.has(norm) || NON_TOKEN_BREAKDOWN_KEYS.has(norm.replace(/_/g, ""));
}

function resolveBreakdownLabel(rawKey: string): string {
  const norm = normalizeBreakdownKey(rawKey);
  if (BREAKDOWN_LABELS[norm]) return BREAKDOWN_LABELS[norm];
  return rawKey.trim();
}

/**
 * 安全解析后端透传的 `breakdown_json`（兼容扁平键值对象、嵌套 `usageByCategory` 与数组形态），
 * 按 Token 降序返回非零条目；非法 JSON 返回空数组。
 */
export function parseContextBreakdown(breakdownJson?: string | null): ContextBreakdownEntry[] {
  if (!breakdownJson || typeof breakdownJson !== "string") return [];
  const trimmed = breakdownJson.trim();
  if (!trimmed) return [];

  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return [];
  }
  if (!parsed || typeof parsed !== "object") return [];

  const entries: ContextBreakdownEntry[] = [];
  const collectObject = (obj: Record<string, unknown>) => {
    for (const [key, val] of Object.entries(obj)) {
      if (isNonTokenBreakdownKey(key)) continue;
      if (typeof val === "number" && Number.isFinite(val)) {
        const tokens = Math.round(val);
        if (tokens > 0) {
          entries.push({ key, label: resolveBreakdownLabel(key), tokens });
        }
      }
    }
  };

  if (Array.isArray(parsed)) {
    for (const item of parsed) {
      if (!item || typeof item !== "object") continue;
      const rec = item as Record<string, unknown>;
      const rawKey =
        typeof rec.name === "string"
          ? rec.name
          : typeof rec.category === "string"
            ? rec.category
            : typeof rec.key === "string"
              ? rec.key
              : "";
      if (isNonTokenBreakdownKey(rawKey)) continue;
      const rawVal =
        typeof rec.tokens === "number"
          ? rec.tokens
          : typeof rec.used === "number"
            ? rec.used
            : typeof rec.value === "number"
              ? rec.value
              : 0;
      const tokens = Number.isFinite(rawVal) ? Math.round(rawVal) : 0;
      if (rawKey.trim() && tokens > 0) {
        entries.push({
          key: rawKey.trim(),
          label: resolveBreakdownLabel(rawKey),
          tokens,
        });
      }
    }
  } else {
    const rec = parsed as Record<string, unknown>;
    const nested =
      (rec.usageByCategory && typeof rec.usageByCategory === "object" && !Array.isArray(rec.usageByCategory)
        ? (rec.usageByCategory as Record<string, unknown>)
        : null) ??
      (rec.categories && typeof rec.categories === "object" && !Array.isArray(rec.categories)
        ? (rec.categories as Record<string, unknown>)
        : null);
    if (nested) {
      collectObject(nested);
    } else {
      collectObject(rec);
    }
  }

  return entries.sort((a, b) => b.tokens - a.tokens);
}

/** 参与相邻对话轮次定位的最小时间线条目切片（与 `TimelineTurn` 结构兼容）。 */
export interface DialogTurnLike {
  id: number;
  role: "human" | "assistant" | "tool";
  session_boundary?: boolean;
  runtime_switch?: unknown;
}

/** 判断条目是否为非对话分割线（新会话边界或运行时切换分割线）。 */
export function isNonDialogDividerTurn(turn: DialogTurnLike): boolean {
  return Boolean(turn.session_boundary) || Boolean(turn.runtime_switch);
}

/** 返回时间线中最后一条 `/clear` 新会话分割线（`session_boundary`）的索引；不存在时返回 `-1`。 */
export function findLatestSessionBoundaryIndex<T extends DialogTurnLike>(
  turns: readonly T[]
): number {
  for (let i = turns.length - 1; i >= 0; i -= 1) {
    if (turns[i].session_boundary) {
      return i;
    }
  }
  return -1;
}

/**
 * 定位指定时间线索引处同纪元的下一条持久化对话轮（`nextPersisted`）与最近前置用户轮（`prevHuman`）。
 *
 * - 跳过 `runtime_switch` 与非持久化项（`id <= 0`）或工具项；
 * - 遇到 `session_boundary`（`/clear` 新会话分割线）立即截止，绝不跨纪元指向不同会话的记录。
 */
export function findAdjacentDialogTurns<T extends DialogTurnLike>(
  turns: readonly T[],
  index: number
): { nextPersisted: T | null; prevHuman: T | null } {
  let nextPersisted: T | null = null;
  for (let i = index + 1; i < turns.length; i += 1) {
    const item = turns[i];
    if (item.session_boundary) break;
    if (item.runtime_switch) continue;
    if (item.id > 0 && (item.role === "human" || item.role === "assistant")) {
      nextPersisted = item;
      break;
    }
  }

  let prevHuman: T | null = null;
  for (let j = index - 1; j >= 0; j -= 1) {
    const item = turns[j];
    if (item.session_boundary) break;
    if (item.runtime_switch) continue;
    if (item.role === "human" && item.id > 0) {
      prevHuman = item;
      break;
    }
  }

  return { nextPersisted, prevHuman };
}

export interface TimelineTurnActionGateParams {
  role: "human" | "assistant";
  turnId: number;
  prevHumanId?: number | null;
  nextTurnId?: number | null;
  /** 当前消息是否位于最新 `/clear` 分割线之后的当前纪元（默认 `true`；旧纪元强制禁用一切回退/编辑/分叉） */
  isInCurrentEpoch?: boolean;
  hasEditHandler: boolean;
  hasUndoHandler: boolean;
  hasForkHandler: boolean;
  /** 未传（非 v3 兼容调用方）时按 true 处理；显式为 false 时立即隐藏所有依赖原生会话的动作，避免首帧闪烁 */
  hasNativeSession?: boolean;
  /** 传入后交由 `resolveTimelineActionAvailability` 按单条记录锚点精确校验 */
  checkpointByTranscriptId?: Record<string, string> | null;
}

/**
 * 时间线单条消息动作门控单一真相源（直接复用 `resolveTimelineActionAvailability`，杜绝重复逻辑）：
 * - 当 `hasNativeSession === false` 时无论快照是否就绪均立即关闭编辑/回退/分叉，防止首帧瞬时闪烁；
 * - 当存在 `checkpointByTranscriptId` 时按锚点校验每轮是否可执行原生回退、编辑与分叉。
 */
export function resolveTimelineTurnActions(params: TimelineTurnActionGateParams): {
  allowEdit: boolean;
  allowUndo: boolean;
  allowFork: boolean;
} {
  const {
    role,
    turnId,
    prevHumanId = null,
    nextTurnId = null,
    isInCurrentEpoch = true,
    hasEditHandler,
    hasUndoHandler,
    hasForkHandler,
    hasNativeSession,
    checkpointByTranscriptId,
  } = params;

  if (turnId <= 0 || !isInCurrentEpoch || hasNativeSession === false) {
    return { allowEdit: false, allowUndo: false, allowFork: false };
  }

  const availability = resolveTimelineActionAvailability(
    {
      rewind: hasUndoHandler || hasEditHandler ? "history-only" : "none",
      supports_fork: hasForkHandler,
    },
    true,
    checkpointByTranscriptId
  );

  if (role === "human") {
    return {
      allowEdit: hasEditHandler && availability.canRewindTranscript(turnId),
      allowUndo: false,
      allowFork: false,
    };
  }

  const rewindTargetId = nextTurnId ?? prevHumanId ?? turnId;
  const allowUndo =
    hasUndoHandler &&
    availability.canRewindTranscript(
      rewindTargetId,
      rewindTargetId === turnId ? prevHumanId : null
    );
  const allowFork =
    hasForkHandler &&
    availability.canForkTranscript(turnId, {
      isLatestTurn: nextTurnId == null,
      prevHumanId,
      nextTurnId,
    });

  return { allowEdit: false, allowUndo, allowFork };
}

/**
 * 粘性 `force` 水合序号协调器：
 * 保证 `/clear` 或回退后触发的 `force=true` 不会被并发到达的 `zeroflow://flow-updated`（`force=false`）
 * 覆盖序号而丢失强制重置语义；仅在最新序号成功落地消费时才复位。
 */
export interface StickyForceTracker {
  begin: (force: boolean) => { seq: number; effectiveForce: boolean };
  consumeIfLatest: (seq: number) => boolean | null;
  reset: () => void;
}

export function createStickyForceTracker(): StickyForceTracker {
  let latestSeq = 0;
  let pendingForce = false;

  return {
    begin(force: boolean) {
      if (force) {
        pendingForce = true;
      }
      latestSeq += 1;
      return { seq: latestSeq, effectiveForce: pendingForce };
    },
    consumeIfLatest(seq: number) {
      if (seq !== latestSeq) return null;
      const appliedForce = pendingForce;
      pendingForce = false;
      return appliedForce;
    },
    reset() {
      latestSeq += 1;
      pendingForce = false;
    },
  };
}

/**
 * 诚实判定是否应展示原生轮次变更（Turn Diff）入口：
 * 仅在活跃运行时原生支持 `supports_turn_diff`，或当前会话已存有运行时上报的历史 `turnDiffs` 时返回 `true`。
 */
export function shouldShowTurnDiffEntry(
  capabilities: Partial<RuntimeCapability> | null | undefined,
  turnDiffsCount: number
): boolean {
  return Boolean(capabilities?.supports_turn_diff) || turnDiffsCount > 0;
}

/**
 * 判定当前空闲轮次是否应自动消费本地待发队列中的下一条消息：
 * 只要会话处于 `queueHeld === true`（用户点击停止后挂起）或仍忙碌/发送中，一律禁止自动放行。
 */
export function shouldAutoDrainQueuedMessages(params: {
  isBusy: boolean;
  isSending: boolean;
  queueHeld: boolean;
  queuedCount: number;
}): boolean {
  return !params.isBusy && !params.isSending && !params.queueHeld && params.queuedCount > 0;
}

/**
 * 判定队列中某条草稿是否允许展示「立即插话（Steer）」按钮：
 * 必须同时满足当前运行中、活跃运行时 `steering !== "none"` 且内容不是斜杠命令。
 */
export function canPromoteQueuedItemToSteer(params: {
  isBusy: boolean;
  canSteer: boolean;
  text: string;
}): boolean {
  return params.isBusy && params.canSteer && extractSlashCommandName(params.text) === null;
}

/**
 * 判定忙碌态提交的普通消息是否应直通运行时原生 follow-up 队列（`enqueue_native_followup`）。
 */
export function shouldRouteSubmitToNativeFollowup(params: {
  isBusy: boolean;
  isSending: boolean;
  canNativeFollowup: boolean;
  isSlash: boolean;
}): boolean {
  return (params.isBusy || params.isSending) && params.canNativeFollowup && !params.isSlash;
}

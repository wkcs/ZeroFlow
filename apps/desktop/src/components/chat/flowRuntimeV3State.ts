/**
 * Phase 3A 运行时原生会话状态（ContextUsage / CompactionStatus / TurnDiff / Rewind / QueueModes）
 * 的流式增量解析与防陈旧快照对账合并纯函数模块。
 *
 * 独立拆出以保持 `flowSessionStore.ts` 精简可读，同时保证流式增量与异步后端快照按单调时间戳/版本号安全对账，
 * 绝不用更旧的异步快照覆盖正在进行的实时流状态。
 */

import type {
  CompactionPhase,
  CompactionStatusEvent,
  ContextUsageSnapshot,
  FileDiffEntry,
  FlowRuntimeV3State,
  QueueDeliveryMode,
  StagedRewindState,
  StoredNativeCheckpoint,
  TurnDiffRecord,
} from "../../types";
import type { AgentStreamDeltaPayload } from "./chatTypes";

/** 共享只读空数组/空映射常量，确保 `useSyncExternalStore` 快照引用稳定。 */
export const EMPTY_TURN_DIFFS: TurnDiffRecord[] = Object.freeze([]) as unknown as TurnDiffRecord[];
export const EMPTY_CHECKPOINT_IDS: Record<string, string> = Object.freeze({});
export const EMPTY_CHECKPOINTS_BY_TRANSCRIPT: Record<string, StoredNativeCheckpoint> =
  Object.freeze({});

/** 单字段对账水位：记录最新接纳的时间戳、实时流单调序号与来源。 */
export interface RuntimeV3FieldWatermark {
  updatedAtMs: number;
  streamSeq: number;
  fromStream: boolean;
}

/** 单会话的 Phase 3A 状态对账元数据。 */
export interface RuntimeV3ReconcileMeta {
  streamSeq: number;
  contextUsage: RuntimeV3FieldWatermark;
  compactionStatus: RuntimeV3FieldWatermark;
  turnDiffByTurnId: Record<string, RuntimeV3FieldWatermark>;
}

/** `FlowSessionSnapshot` 中归属 Phase 3A 原生状态的子切片。 */
export interface RuntimeV3SnapshotSlice {
  hasNativeSession: boolean;
  contextUsage: ContextUsageSnapshot | null;
  compactionStatus: CompactionStatusEvent | null;
  turnDiffs: TurnDiffRecord[];
  stagedRewind: StagedRewindState | null;
  autoCompactionEnabled: boolean | null;
  queueSteeringMode: QueueDeliveryMode | null;
  queueFollowupMode: QueueDeliveryMode | null;
  checkpointByTranscriptId: Record<string, string>;
  checkpointsByTranscript: Record<string, StoredNativeCheckpoint>;
}

export type ParsedRuntimeV3StreamDelta =
  | { kind: "context_usage"; payload: ContextUsageSnapshot }
  | { kind: "turn_diff"; payload: TurnDiffRecord }
  | { kind: "compaction_status"; payload: CompactionStatusEvent };

export interface MergeRuntimeV3Options {
  /** 为 true 时强制重置（例如 `/clear` 或回退成功后清理陈旧流式状态） */
  force?: boolean;
  /** 可选一并合入的轮次 Diff 快照（来自 `getSessionTurnDiffs`） */
  turnDiffs?: TurnDiffRecord[];
  /** 可选发起异步快照前的流式单调序号，拦截请求期间已被实时流推进的字段 */
  snapshotSeq?: number;
}

const VALID_COMPACTION_PHASES = new Set<CompactionPhase>([
  "started",
  "delta",
  "completed",
  "failed",
]);

function makeEmptyWatermark(): RuntimeV3FieldWatermark {
  return { updatedAtMs: 0, streamSeq: 0, fromStream: false };
}

/** 创建初始化的对账水位元信息。 */
export function createEmptyRuntimeV3Meta(): RuntimeV3ReconcileMeta {
  return {
    streamSeq: 0,
    contextUsage: makeEmptyWatermark(),
    compactionStatus: makeEmptyWatermark(),
    turnDiffByTurnId: {},
  };
}

/** 解析 ISO 8601 时间戳为毫秒数；缺失或非法字符串返回 0。 */
export function parseIsoTimestampMs(raw?: string | null): number {
  if (!raw || typeof raw !== "string") return 0;
  const trimmed = raw.trim();
  if (!trimmed) return 0;
  const ms = Date.parse(trimmed);
  return Number.isFinite(ms) ? ms : 0;
}

/** 归一化运行时队列投放模式，仅保留强类型枚举值。 */
export function normalizeQueueDeliveryMode(raw?: string | null): QueueDeliveryMode | null {
  if (raw === "one-at-a-time" || raw === "all") return raw;
  return null;
}

function toFiniteNonNegative(value: unknown, fallback = 0): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : fallback;
}

function toOptionalNonNegativeNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
}

/** 严格正数校验（如 `auto_compact_window` 将 0 归一为 `null`，避免下游进度环除零）。 */
function toOptionalStrictlyPositiveNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) && value > 0 ? value : null;
}

function sanitizeFileDiffEntry(raw: unknown): FileDiffEntry | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.path !== "string" || !obj.path.trim()) return null;
  return {
    path: obj.path,
    old_path: typeof obj.old_path === "string" ? obj.old_path : null,
    status: typeof obj.status === "string" && obj.status.trim() ? obj.status : "modified",
    unified_diff: typeof obj.unified_diff === "string" ? obj.unified_diff : "",
    additions: toFiniteNonNegative(obj.additions, 0),
    deletions: toFiniteNonNegative(obj.deletions, 0),
  };
}

/**
 * 解析来自 `zeroflow://agent-delta` 的 Phase 3A 原生状态增量载荷。
 * 支持 `context_usage`、`turn_diff`、`compaction_status`；畸形 JSON 或非目标角色安全返回 `null`。
 */
export function parseRuntimeV3StreamDelta(
  delta: AgentStreamDeltaPayload
): ParsedRuntimeV3StreamDelta | null {
  if (
    delta.role !== "context_usage" &&
    delta.role !== "turn_diff" &&
    delta.role !== "compaction_status"
  ) {
    return null;
  }
  if (!delta.content || typeof delta.content !== "string") return null;

  let parsed: unknown;
  try {
    parsed = JSON.parse(delta.content);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const obj = parsed as Record<string, unknown>;

  if (delta.role === "context_usage") {
    if (
      typeof obj.used_tokens !== "number" ||
      !Number.isFinite(obj.used_tokens) ||
      typeof obj.context_window !== "number" ||
      !Number.isFinite(obj.context_window)
    ) {
      return null;
    }
    return {
      kind: "context_usage",
      payload: {
        used_tokens: Math.max(0, obj.used_tokens),
        context_window: Math.max(0, obj.context_window),
        auto_compact_window: toOptionalStrictlyPositiveNumber(obj.auto_compact_window),
        cache_read_tokens: toFiniteNonNegative(obj.cache_read_tokens, 0),
        cache_write_tokens: toFiniteNonNegative(obj.cache_write_tokens, 0),
        breakdown_json: typeof obj.breakdown_json === "string" ? obj.breakdown_json : null,
        updated_at: typeof obj.updated_at === "string" ? obj.updated_at : "",
      },
    };
  }

  if (delta.role === "compaction_status") {
    const phase = typeof obj.phase === "string" ? (obj.phase as CompactionPhase) : null;
    if (!phase || !VALID_COMPACTION_PHASES.has(phase)) return null;
    return {
      kind: "compaction_status",
      payload: {
        phase,
        summary: typeof obj.summary === "string" ? obj.summary : null,
        error: typeof obj.error === "string" ? obj.error : null,
        pre_tokens: toOptionalNonNegativeNumber(obj.pre_tokens),
        post_tokens: toOptionalNonNegativeNumber(obj.post_tokens),
        updated_at: typeof obj.updated_at === "string" ? obj.updated_at : undefined,
      },
    };
  }

  // role === "turn_diff"
  const rawTurnId = typeof obj.turn_id === "string" ? obj.turn_id.trim() : "";
  const turnId = rawTurnId || "_turn";
  const rawFiles = Array.isArray(obj.files) ? obj.files : [];
  const files: FileDiffEntry[] = [];
  for (const item of rawFiles) {
    const clean = sanitizeFileDiffEntry(item);
    if (clean) files.push(clean);
  }
  return {
    kind: "turn_diff",
    payload: {
      flow_id: typeof obj.flow_id === "string" && obj.flow_id.trim() ? obj.flow_id : delta.flow_id,
      scope_key:
        typeof obj.scope_key === "string" && obj.scope_key.trim()
          ? obj.scope_key
          : delta.session_scope?.trim() || delta.node_key?.trim() || "_orchestrator",
      turn_id: turnId,
      runtime_id:
        typeof obj.runtime_id === "string" && obj.runtime_id.trim()
          ? obj.runtime_id
          : delta.runtime_id,
      unified_diff: typeof obj.unified_diff === "string" ? obj.unified_diff : null,
      files,
      is_cumulative: Boolean(obj.is_cumulative),
      updated_at: typeof obj.updated_at === "string" ? obj.updated_at : "",
    },
  };
}

function sortTurnDiffsChronologically(list: TurnDiffRecord[]): TurnDiffRecord[] {
  if (list.length <= 1) return list;
  return list
    .map((item, idx) => ({ item, idx, ms: parseIsoTimestampMs(item.updated_at) }))
    .sort((a, b) => {
      if (a.ms !== b.ms) return a.ms - b.ms;
      return a.idx - b.idx;
    })
    .map((x) => x.item);
}

function isSameContextUsage(
  a: ContextUsageSnapshot | null,
  b: ContextUsageSnapshot | null
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.used_tokens === b.used_tokens &&
    a.context_window === b.context_window &&
    (a.auto_compact_window ?? null) === (b.auto_compact_window ?? null) &&
    a.cache_read_tokens === b.cache_read_tokens &&
    a.cache_write_tokens === b.cache_write_tokens &&
    (a.breakdown_json ?? null) === (b.breakdown_json ?? null) &&
    a.updated_at === b.updated_at
  );
}

function isSameCompactionStatus(
  a: CompactionStatusEvent | null,
  b: CompactionStatusEvent | null
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.phase === b.phase &&
    (a.summary ?? null) === (b.summary ?? null) &&
    (a.error ?? null) === (b.error ?? null) &&
    (a.pre_tokens ?? null) === (b.pre_tokens ?? null) &&
    (a.post_tokens ?? null) === (b.post_tokens ?? null) &&
    (a.updated_at ?? "") === (b.updated_at ?? "")
  );
}

function isSameStagedRewind(a: StagedRewindState | null, b: StagedRewindState | null): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return (
    a.target_transcript_id === b.target_transcript_id &&
    a.checkpoint_id === b.checkpoint_id &&
    a.revert_files === b.revert_files &&
    a.staged_at === b.staged_at
  );
}

function isSameTurnDiffRecord(a: TurnDiffRecord, b: TurnDiffRecord): boolean {
  if (a === b) return true;
  if (
    a.flow_id !== b.flow_id ||
    a.scope_key !== b.scope_key ||
    a.turn_id !== b.turn_id ||
    a.runtime_id !== b.runtime_id ||
    (a.unified_diff ?? null) !== (b.unified_diff ?? null) ||
    a.is_cumulative !== b.is_cumulative ||
    a.updated_at !== b.updated_at ||
    a.files.length !== b.files.length
  ) {
    return false;
  }
  for (let i = 0; i < a.files.length; i += 1) {
    const fa = a.files[i];
    const fb = b.files[i];
    if (
      fa.path !== fb.path ||
      (fa.old_path ?? null) !== (fb.old_path ?? null) ||
      fa.status !== fb.status ||
      fa.unified_diff !== fb.unified_diff ||
      fa.additions !== fb.additions ||
      fa.deletions !== fb.deletions
    ) {
      return false;
    }
  }
  return true;
}

function isSameStringMap(a: Record<string, string>, b: Record<string, string>): boolean {
  if (a === b) return true;
  const keysA = Object.keys(a);
  const keysB = Object.keys(b);
  if (keysA.length !== keysB.length) return false;
  for (const k of keysA) {
    if (a[k] !== b[k]) return false;
  }
  return true;
}

function isSameCheckpointRecordMap(
  a: Record<string, StoredNativeCheckpoint>,
  b: Record<string, StoredNativeCheckpoint>
): boolean {
  if (a === b) return true;
  const keysA = Object.keys(a);
  const keysB = Object.keys(b);
  if (keysA.length !== keysB.length) return false;
  for (const k of keysA) {
    const ca = a[k];
    const cb = b[k];
    if (!ca || !cb) return false;
    if (
      ca.runtime_id !== cb.runtime_id ||
      ca.checkpoint_id !== cb.checkpoint_id ||
      ca.turn_id !== cb.turn_id ||
      (ca.user_message_id ?? null) !== (cb.user_message_id ?? null) ||
      (ca.fingerprint ?? null) !== (cb.fingerprint ?? null) ||
      (ca.occurrence ?? null) !== (cb.occurrence ?? null) ||
      ca.includes_files !== cb.includes_files
    ) {
      return false;
    }
  }
  return true;
}

/** 将单条已解析的实时流式原生状态增量应用到切片，并递增对应字段水位。 */
export function applyRuntimeV3DeltaToSlice(
  current: RuntimeV3SnapshotSlice,
  meta: RuntimeV3ReconcileMeta,
  parsed: ParsedRuntimeV3StreamDelta
): { slice: RuntimeV3SnapshotSlice; meta: RuntimeV3ReconcileMeta; changed: boolean } {
  if (parsed.kind === "context_usage") {
    const inMs = parseIsoTimestampMs(parsed.payload.updated_at);
    const curMs = Math.max(
      meta.contextUsage.updatedAtMs,
      parseIsoTimestampMs(current.contextUsage?.updated_at)
    );
    // 丢弃明显早于当前已接纳时间戳的乱序旧增量
    if (current.contextUsage !== null && inMs > 0 && curMs > 0 && inMs < curMs) {
      return { slice: current, meta, changed: false };
    }
    // 重复全等流式帧直接短路，避免多余 React 重绘（若此前仅来自快照，顺带升级流式水位）
    if (isSameContextUsage(current.contextUsage, parsed.payload)) {
      if (meta.contextUsage.fromStream) {
        return { slice: current, meta, changed: false };
      }
      const nextSeq = meta.streamSeq + 1;
      return {
        slice: current,
        meta: {
          ...meta,
          streamSeq: nextSeq,
          contextUsage: {
            updatedAtMs: inMs > 0 ? Math.max(curMs, inMs) : curMs,
            streamSeq: nextSeq,
            fromStream: true,
          },
        },
        changed: false,
      };
    }
    const nextSeq = meta.streamSeq + 1;
    const nextMeta: RuntimeV3ReconcileMeta = {
      ...meta,
      streamSeq: nextSeq,
      contextUsage: {
        updatedAtMs: inMs > 0 ? Math.max(curMs, inMs) : curMs,
        streamSeq: nextSeq,
        fromStream: true,
      },
    };
    return {
      slice: {
        ...current,
        contextUsage: parsed.payload,
      },
      meta: nextMeta,
      changed: true,
    };
  }

  if (parsed.kind === "compaction_status") {
    const inMs = parseIsoTimestampMs(parsed.payload.updated_at);
    const curMs = Math.max(
      meta.compactionStatus.updatedAtMs,
      parseIsoTimestampMs(current.compactionStatus?.updated_at)
    );
    if (current.compactionStatus !== null && inMs > 0 && curMs > 0 && inMs < curMs) {
      return { slice: current, meta, changed: false };
    }
    if (isSameCompactionStatus(current.compactionStatus, parsed.payload)) {
      if (meta.compactionStatus.fromStream) {
        return { slice: current, meta, changed: false };
      }
      const nextSeq = meta.streamSeq + 1;
      return {
        slice: current,
        meta: {
          ...meta,
          streamSeq: nextSeq,
          compactionStatus: {
            updatedAtMs: inMs > 0 ? Math.max(curMs, inMs) : curMs,
            streamSeq: nextSeq,
            fromStream: true,
          },
        },
        changed: false,
      };
    }
    const nextSeq = meta.streamSeq + 1;
    const nextMeta: RuntimeV3ReconcileMeta = {
      ...meta,
      streamSeq: nextSeq,
      compactionStatus: {
        updatedAtMs: inMs > 0 ? Math.max(curMs, inMs) : curMs,
        streamSeq: nextSeq,
        fromStream: true,
      },
    };
    return {
      slice: {
        ...current,
        compactionStatus: parsed.payload,
      },
      meta: nextMeta,
      changed: true,
    };
  }

  // kind === "turn_diff"
  const turnId = parsed.payload.turn_id;
  const existingIdx = current.turnDiffs.findIndex((item) => item.turn_id === turnId);
  const existingItem = existingIdx >= 0 ? current.turnDiffs[existingIdx] : undefined;
  const existingWm = meta.turnDiffByTurnId[turnId];
  const inMs = parseIsoTimestampMs(parsed.payload.updated_at);
  const curMs = Math.max(
    existingWm?.updatedAtMs ?? 0,
    parseIsoTimestampMs(existingItem?.updated_at)
  );
  if (existingItem && inMs > 0 && curMs > 0 && inMs < curMs) {
    return { slice: current, meta, changed: false };
  }
  if (existingItem && isSameTurnDiffRecord(existingItem, parsed.payload)) {
    if (existingWm?.fromStream) {
      return { slice: current, meta, changed: false };
    }
    const nextSeq = meta.streamSeq + 1;
    return {
      slice: current,
      meta: {
        ...meta,
        streamSeq: nextSeq,
        turnDiffByTurnId: {
          ...meta.turnDiffByTurnId,
          [turnId]: {
            updatedAtMs: inMs > 0 ? Math.max(curMs, inMs) : curMs,
            streamSeq: nextSeq,
            fromStream: true,
          },
        },
      },
      changed: false,
    };
  }

  const nextDiffs = [...current.turnDiffs];
  if (existingIdx >= 0) {
    nextDiffs[existingIdx] = parsed.payload;
  } else {
    nextDiffs.push(parsed.payload);
  }
  const sortedDiffs = sortTurnDiffsChronologically(nextDiffs);
  const nextSeq = meta.streamSeq + 1;
  const nextMeta: RuntimeV3ReconcileMeta = {
    ...meta,
    streamSeq: nextSeq,
    turnDiffByTurnId: {
      ...meta.turnDiffByTurnId,
      [turnId]: {
        updatedAtMs: inMs > 0 ? Math.max(curMs, inMs) : curMs,
        streamSeq: nextSeq,
        fromStream: true,
      },
    },
  };
  return {
    slice: {
      ...current,
      turnDiffs: sortedDiffs,
    },
    meta: nextMeta,
    changed: true,
  };
}

/**
 * 合并来自后端 `getSessionTurnDiffs` 的快照列表与现有实时流 `turnDiffs`。
 * 除非 `force === true`，否则绝不用更旧快照覆盖实时流中已推进的轮次 Diff，也不会抹除尚未落盘的流式条目。
 */
export function mergeTurnDiffsSnapshot(
  currentDiffs: TurnDiffRecord[],
  incomingDiffs: TurnDiffRecord[],
  meta: RuntimeV3ReconcileMeta,
  options?: { force?: boolean; snapshotSeq?: number }
): { turnDiffs: TurnDiffRecord[]; turnDiffByTurnId: Record<string, RuntimeV3FieldWatermark>; changed: boolean } {
  const force = Boolean(options?.force);
  const snapshotSeq = options?.snapshotSeq;

  if (force) {
    const nextWm: Record<string, RuntimeV3FieldWatermark> = {};
    for (const diff of incomingDiffs) {
      nextWm[diff.turn_id] = {
        updatedAtMs: parseIsoTimestampMs(diff.updated_at),
        streamSeq: 0,
        fromStream: false,
      };
    }
    const nextList =
      incomingDiffs.length === 0 ? EMPTY_TURN_DIFFS : sortTurnDiffsChronologically([...incomingDiffs]);
    const unchanged = currentDiffs.length === 0 && nextList.length === 0;
    return {
      turnDiffs: unchanged ? currentDiffs : nextList,
      turnDiffByTurnId: nextWm,
      changed: !unchanged,
    };
  }

  const nextWm: Record<string, RuntimeV3FieldWatermark> = { ...meta.turnDiffByTurnId };
  const mergedByTurnId = new Map<string, TurnDiffRecord>();
  const incomingTurnIds = new Set<string>();

  for (const item of currentDiffs) {
    mergedByTurnId.set(item.turn_id, item);
  }

  let changed = false;
  for (const inc of incomingDiffs) {
    incomingTurnIds.add(inc.turn_id);
    const existing = mergedByTurnId.get(inc.turn_id);
    const wm = nextWm[inc.turn_id];
    const inMs = parseIsoTimestampMs(inc.updated_at);

    if (!existing) {
      mergedByTurnId.set(inc.turn_id, inc);
      nextWm[inc.turn_id] = {
        updatedAtMs: inMs,
        streamSeq: wm?.streamSeq ?? 0,
        fromStream: false,
      };
      changed = true;
      continue;
    }

    const curMs = Math.max(wm?.updatedAtMs ?? 0, parseIsoTimestampMs(existing.updated_at));
    const blockedBySeq =
      snapshotSeq !== undefined &&
      Boolean(wm?.fromStream) &&
      (wm?.streamSeq ?? 0) > snapshotSeq &&
      (curMs === 0 || inMs === 0 || inMs <= curMs);
    const blockedByOlderTs = inMs > 0 && curMs > 0 && inMs < curMs;
    const blockedBySameTsStream =
      Boolean(wm?.fromStream) && (curMs === 0 || inMs === 0 || inMs <= curMs);

    if (blockedBySeq || blockedByOlderTs || blockedBySameTsStream) {
      continue;
    }

    nextWm[inc.turn_id] = {
      updatedAtMs: Math.max(curMs, inMs),
      streamSeq: wm?.streamSeq ?? 0,
      fromStream: false,
    };
    if (!isSameTurnDiffRecord(existing, inc)) {
      mergedByTurnId.set(inc.turn_id, inc);
      changed = true;
    }
  }

  // 非流式历史条目若已不在最新后端快照中则移除；流式刚到达的条目在非 force 模式下予以保留
  for (const existing of currentDiffs) {
    if (!incomingTurnIds.has(existing.turn_id)) {
      const wm = nextWm[existing.turn_id];
      if (!wm?.fromStream) {
        mergedByTurnId.delete(existing.turn_id);
        delete nextWm[existing.turn_id];
        changed = true;
      }
    }
  }

  if (!changed) {
    return { turnDiffs: currentDiffs, turnDiffByTurnId: meta.turnDiffByTurnId, changed: false };
  }
  const list = Array.from(mergedByTurnId.values());
  return {
    turnDiffs: list.length === 0 ? EMPTY_TURN_DIFFS : sortTurnDiffsChronologically(list),
    turnDiffByTurnId: nextWm,
    changed: true,
  };
}

/**
 * 将后端全量快照 `FlowRuntimeV3State` 安全合并入前端状态切片。
 *
 * 合并原则：
 * - 时间戳与实时流单调版本号双保险，陈旧异步快照绝不回滚活跃流式状态；
 * - 显式传入 `options.force === true` 时（如 `/clear` 或回退成功后）强制重置并清空瞬时压缩态。
 */
export function mergeRuntimeV3Snapshot(
  current: RuntimeV3SnapshotSlice,
  incoming: FlowRuntimeV3State,
  meta: RuntimeV3ReconcileMeta = createEmptyRuntimeV3Meta(),
  options?: MergeRuntimeV3Options
): { slice: RuntimeV3SnapshotSlice; meta: RuntimeV3ReconcileMeta; changed: boolean } {
  const force = Boolean(options?.force);
  const snapshotSeq = options?.snapshotSeq;

  let changed = false;
  let nextContextUsage = current.contextUsage;
  let nextContextWm = meta.contextUsage;
  const rawIncomingUsage = incoming.context_usage ?? null;
  const incomingUsage: ContextUsageSnapshot | null = rawIncomingUsage
    ? {
        ...rawIncomingUsage,
        auto_compact_window: toOptionalStrictlyPositiveNumber(rawIncomingUsage.auto_compact_window),
      }
    : null;

  if (force) {
    if (!isSameContextUsage(current.contextUsage, incomingUsage)) {
      nextContextUsage = incomingUsage;
      changed = true;
    }
    nextContextWm = {
      updatedAtMs: parseIsoTimestampMs(incomingUsage?.updated_at),
      streamSeq: meta.streamSeq,
      fromStream: false,
    };
  } else if (incomingUsage === null) {
    // 仅当当前上下文非来自实时流时才允许空快照清空
    if (current.contextUsage !== null && !meta.contextUsage.fromStream) {
      nextContextUsage = null;
      nextContextWm = makeEmptyWatermark();
      changed = true;
    }
  } else {
    const inMs = parseIsoTimestampMs(incomingUsage.updated_at);
    const curMs = Math.max(
      meta.contextUsage.updatedAtMs,
      parseIsoTimestampMs(current.contextUsage?.updated_at)
    );
    const blockedBySeq =
      snapshotSeq !== undefined &&
      meta.contextUsage.fromStream &&
      meta.contextUsage.streamSeq > snapshotSeq &&
      (curMs === 0 || inMs === 0 || inMs <= curMs);
    const blockedByOlderTs = current.contextUsage !== null && inMs > 0 && curMs > 0 && inMs < curMs;
    const blockedByActiveStream =
      current.contextUsage !== null &&
      meta.contextUsage.fromStream &&
      (curMs === 0 || inMs === 0 || inMs <= curMs);

    if (!blockedBySeq && !blockedByOlderTs && !blockedByActiveStream) {
      if (!isSameContextUsage(current.contextUsage, incomingUsage)) {
        nextContextUsage = incomingUsage;
        changed = true;
      }
      nextContextWm = {
        updatedAtMs: Math.max(curMs, inMs),
        streamSeq: meta.contextUsage.streamSeq,
        fromStream: false,
      };
    }
  }

  // 压缩状态：仅 force 时重置，常规快照拉取绝不擦除进行中或刚完成的压缩提示
  let nextCompactionStatus = current.compactionStatus;
  let nextCompactionWm = meta.compactionStatus;
  if (force) {
    if (current.compactionStatus !== null) {
      nextCompactionStatus = null;
      changed = true;
    }
    nextCompactionWm = makeEmptyWatermark();
  }

  // 可选一并合入轮次 Diff
  let nextTurnDiffs = current.turnDiffs;
  let nextTurnDiffWm = meta.turnDiffByTurnId;
  if (options?.turnDiffs !== undefined) {
    const mergedDiffs = mergeTurnDiffsSnapshot(current.turnDiffs, options.turnDiffs, meta, {
      force,
      snapshotSeq,
    });
    nextTurnDiffs = mergedDiffs.turnDiffs;
    nextTurnDiffWm = mergedDiffs.turnDiffByTurnId;
    if (mergedDiffs.changed) {
      changed = true;
    }
  }

  const nextHasNativeSession = Boolean(incoming.has_native_session);
  if (nextHasNativeSession !== current.hasNativeSession) changed = true;

  const incomingStaged = incoming.staged_rewind ?? null;
  const nextStagedRewind = isSameStagedRewind(current.stagedRewind, incomingStaged)
    ? current.stagedRewind
    : incomingStaged;
  if (nextStagedRewind !== current.stagedRewind) changed = true;

  const nextAutoCompaction =
    incoming.auto_compaction_enabled === undefined ? null : incoming.auto_compaction_enabled;
  if (nextAutoCompaction !== current.autoCompactionEnabled) changed = true;

  const nextSteeringMode = normalizeQueueDeliveryMode(incoming.queue_modes?.steering_mode);
  if (nextSteeringMode !== current.queueSteeringMode) changed = true;

  const nextFollowupMode = normalizeQueueDeliveryMode(incoming.queue_modes?.followup_mode);
  if (nextFollowupMode !== current.queueFollowupMode) changed = true;

  const rawCheckpointIds = incoming.checkpoint_ids_by_transcript ?? {};
  const normalizedCheckpointIds =
    Object.keys(rawCheckpointIds).length === 0 ? EMPTY_CHECKPOINT_IDS : { ...rawCheckpointIds };
  const nextCheckpointIds = isSameStringMap(current.checkpointByTranscriptId, normalizedCheckpointIds)
    ? current.checkpointByTranscriptId
    : normalizedCheckpointIds;
  if (nextCheckpointIds !== current.checkpointByTranscriptId) changed = true;

  const rawCheckpoints = incoming.checkpoints_by_transcript ?? {};
  const normalizedCheckpoints =
    Object.keys(rawCheckpoints).length === 0
      ? EMPTY_CHECKPOINTS_BY_TRANSCRIPT
      : { ...rawCheckpoints };
  const nextCheckpoints = isSameCheckpointRecordMap(
    current.checkpointsByTranscript,
    normalizedCheckpoints
  )
    ? current.checkpointsByTranscript
    : normalizedCheckpoints;
  if (nextCheckpoints !== current.checkpointsByTranscript) changed = true;

  const nextMeta: RuntimeV3ReconcileMeta = {
    streamSeq: meta.streamSeq,
    contextUsage: nextContextWm,
    compactionStatus: nextCompactionWm,
    turnDiffByTurnId: nextTurnDiffWm,
  };

  if (!changed) {
    return { slice: current, meta: nextMeta, changed: false };
  }

  return {
    slice: {
      hasNativeSession: nextHasNativeSession,
      contextUsage: nextContextUsage,
      compactionStatus: nextCompactionStatus,
      turnDiffs: nextTurnDiffs,
      stagedRewind: nextStagedRewind,
      autoCompactionEnabled: nextAutoCompaction,
      queueSteeringMode: nextSteeringMode,
      queueFollowupMode: nextFollowupMode,
      checkpointByTranscriptId: nextCheckpointIds,
      checkpointsByTranscript: nextCheckpoints,
    },
    meta: nextMeta,
    changed: true,
  };
}

/**
 * 全局会话实时态外部存储（按复合会话键 `${hostId}::${flowId}` 严格隔离）。
 *
 * 解决多机同时在线时不同主机出现相同 `flowId` 导致的流式内容、乐观消息、
 * 排队消息、已加载记录与输入草稿冲突问题；同时配合 React 19
 * `useSyncExternalStore` 提供稳定的快照引用，避免多余重渲染。
 *
 * 兼容说明：Task 11–12 尚未全面迁移的存量调用方若传入不含 `::` 的裸 `flowId`，
 * 会归一化为 `local::${flowId}`；已包含 `::` 的复合键则严格原样隔离，绝不跨机回退。
 */

import { useCallback, useEffect, useMemo, useSyncExternalStore } from "react";
import {
  LOCAL_HOST_ID,
  type CompactionStatusEvent,
  type ContextUsageSnapshot,
  type FlowRuntimeV3State,
  type InteractionMode,
  type OptionDescriptor,
  type QueueDeliveryMode,
  type RuntimeCommandsUpdatedPayload,
  type RuntimeOptionsUpdatedPayload,
  type RuntimePermissionEventPayload,
  type RuntimePermissionRequestPayload,
  type RuntimeView,
  type SlashCommandDescriptor,
  type StagedRewindState,
  type StoredNativeCheckpoint,
  type SubagentLifecyclePayload,
  type SubagentRunRecord,
  type TranscriptItemRecord,
  type TurnDiffRecord,
} from "../../types";
import type {
  AgentStreamDeltaPayload,
  ChatAttachment,
  LiveStreamingTurn,
  QueuedFollowupItem,
  ToolCallItem,
} from "./chatTypes";
import {
  clearPersistedQueue,
  loadPersistedQueue,
  savePersistedQueue,
} from "./flowQueuePersistence";
import {
  applyRuntimeV3DeltaToSlice,
  createEmptyRuntimeV3Meta,
  EMPTY_CHECKPOINT_IDS,
  EMPTY_CHECKPOINTS_BY_TRANSCRIPT,
  EMPTY_TURN_DIFFS,
  mergeRuntimeV3Snapshot,
  mergeTurnDiffsSnapshot,
  parseRuntimeV3StreamDelta,
  type MergeRuntimeV3Options,
  type RuntimeV3ReconcileMeta,
  type RuntimeV3SnapshotSlice,
} from "./flowRuntimeV3State";
import {
  applyDeltaBatchToLiveTurn,
  applyOrchestratorDeltaBatch,
  isNativeSubagentStreamDelta,
  isOrchestratorDelta,
  isRuntimeV3StateDelta,
  isSubagentLifecycleDelta,
} from "./liveTurnDelta";

export interface FlowDraftState {
  text: string;
  attachments: ChatAttachment[];
}

export interface OptimisticHumanEntry {
  item: TranscriptItemRecord;
  anchorId: number;
}

export interface FlowRuntimeSelection {
  runtimeId: string;
  modelId: string;
  effort: string;
}

export interface FlowSessionSnapshot {
  orchestratorLiveTurn: LiveStreamingTurn | null;
  subagentLiveTurns: Record<string, LiveStreamingTurn>;
  nativeSubagentRuns: Record<string, SubagentRunRecord>;
  permissionMode: string | null;
  interactionMode: InteractionMode;
  extraOptions: Record<string, string>;
  dynamicOptions: OptionDescriptor[];
  dynamicOptionsRuntimeId: string | null;
  pendingRestartNotice: string | null;
  pendingPermissions: Record<string, RuntimePermissionRequestPayload>;
  optimisticHuman: OptimisticHumanEntry | null;
  sending: boolean;
  busy: boolean;
  queuedMessages: QueuedFollowupItem[];
  /** 中断后显式暂停自动消费待发队列（按会话隔离，切换会话保留） */
  queueHeld: boolean;
  /** Phase 3A：当前会话是否已建立原生厂商会话 */
  hasNativeSession: boolean;
  /** Phase 3A：实时/快照原生上下文占用 */
  contextUsage: ContextUsageSnapshot | null;
  /** Phase 3A：实时上下文压缩生命周期状态 */
  compactionStatus: CompactionStatusEvent | null;
  /** Phase 3A：运行时原生轮次/会话 Diff 列表 */
  turnDiffs: TurnDiffRecord[];
  /** Phase 3A：两阶段原生回滚暂存态 */
  stagedRewind: StagedRewindState | null;
  /** Phase 3A：运行时原生自动压缩开关状态 */
  autoCompactionEnabled: boolean | null;
  /** Phase 3A：运行时原生插话队列投放模式 */
  queueSteeringMode: QueueDeliveryMode | null;
  /** Phase 3A：运行时原生跟进队列投放模式 */
  queueFollowupMode: QueueDeliveryMode | null;
  /** Phase 3A：对话记录 ID 到原生检查点主键映射 */
  checkpointByTranscriptId: Record<string, string>;
  /** Phase 3A：对话记录 ID 到完整原生检查点记录映射 */
  checkpointsByTranscript: Record<string, StoredNativeCheckpoint>;
  cachedMessages: TranscriptItemRecord[];
  messagesLoaded: boolean;
  runtimeSelection: FlowRuntimeSelection | null;
  draft: FlowDraftState;
}

const EMPTY_DRAFT: FlowDraftState = Object.freeze({
  text: "",
  attachments: [],
});

const EMPTY_SUBAGENT_TURNS: Record<string, LiveStreamingTurn> = Object.freeze({});
const EMPTY_NATIVE_SUBAGENT_RUNS: Record<string, SubagentRunRecord> = Object.freeze({});
const EMPTY_EXTRA_OPTIONS: Record<string, string> = Object.freeze({});
const EMPTY_DYNAMIC_OPTIONS: OptionDescriptor[] = Object.freeze(
  []
) as unknown as OptionDescriptor[];
const EMPTY_SLASH_COMMANDS: SlashCommandDescriptor[] = Object.freeze(
  []
) as unknown as SlashCommandDescriptor[];
const EMPTY_PENDING_PERMISSIONS: Record<string, RuntimePermissionRequestPayload> = Object.freeze(
  {}
);
const EMPTY_QUEUED: QueuedFollowupItem[] = Object.freeze([]) as unknown as QueuedFollowupItem[];
const EMPTY_MESSAGES: TranscriptItemRecord[] = Object.freeze(
  []
) as unknown as TranscriptItemRecord[];

/** 未初始化会话共享的只读空快照，确保 `useSyncExternalStore` 引用稳定。 */
export const EMPTY_FLOW_SESSION_SNAPSHOT: FlowSessionSnapshot = Object.freeze({
  orchestratorLiveTurn: null,
  subagentLiveTurns: EMPTY_SUBAGENT_TURNS,
  nativeSubagentRuns: EMPTY_NATIVE_SUBAGENT_RUNS,
  permissionMode: null,
  interactionMode: "default",
  extraOptions: EMPTY_EXTRA_OPTIONS,
  dynamicOptions: EMPTY_DYNAMIC_OPTIONS,
  dynamicOptionsRuntimeId: null,
  pendingRestartNotice: null,
  pendingPermissions: EMPTY_PENDING_PERMISSIONS,
  optimisticHuman: null,
  sending: false,
  busy: false,
  queuedMessages: EMPTY_QUEUED,
  queueHeld: false,
  hasNativeSession: false,
  contextUsage: null,
  compactionStatus: null,
  turnDiffs: EMPTY_TURN_DIFFS,
  stagedRewind: null,
  autoCompactionEnabled: null,
  queueSteeringMode: null,
  queueFollowupMode: null,
  checkpointByTranscriptId: EMPTY_CHECKPOINT_IDS,
  checkpointsByTranscript: EMPTY_CHECKPOINTS_BY_TRANSCRIPT,
  cachedMessages: EMPTY_MESSAGES,
  messagesLoaded: false,
  runtimeSelection: null,
  draft: EMPTY_DRAFT,
});

const sessions = new Map<string, FlowSessionSnapshot>();
const listenersByFlow = new Map<string, Set<() => void>>();
const draftsByKey = new Map<string, FlowDraftState>();
// Phase 3A 原生状态单调对账水位与队列 localStorage 懒加载标记（按复合会话键隔离）
const runtimeV3MetaByFlow = new Map<string, RuntimeV3ReconcileMeta>();
const hydratedQueueKeys = new Set<string>();
// 原生子代理明细流独立分片（键 `${hostId}::${flowId}::${subagentId}`），严禁与父会话共用通知通道
const nativeSubagentStreams = new Map<string, LiveStreamingTurn>();
const nativeSubagentListeners = new Map<string, Set<() => void>>();
// 暂存乱序先到、尚未匹配到对应 tool_call 的原生子代理 tool_result，合并临时 ID 后自动重放
const nativeSubagentOrphanResults = new Map<string, AgentStreamDeltaPayload[]>();
// 活会话实时斜杠命令独立分片（键 `${hostId}::${workspaceId}::${runtimeId}`），零父会话重绘
const liveRuntimeCommands = new Map<string, SlashCommandDescriptor[]>();
const liveRuntimeCommandsListeners = new Map<string, Set<() => void>>();

/** 复合会话键分隔符。 */
export const FLOW_SESSION_KEY_SEP = "::";

/**
 * 构造全局唯一的复合会话键（格式统一为 `${hostId}::${flowId}`，本机亦为 `"local::" + flowId`）。
 * 若 `flowId` 为空则返回空串；若 `hostId` 为空则抛错，防止未知主机被静默串台到 `"local"`。
 */
export function makeFlowSessionKey(hostId: string, flowId: string): string {
  if (!flowId) return "";
  const normalizedHost = hostId.trim();
  if (!normalizedHost) {
    throw new Error("makeFlowSessionKey: hostId 不能为空");
  }
  return `${normalizedHost}${FLOW_SESSION_KEY_SEP}${flowId}`;
}

/**
 * 解析复合会话键为 `{ hostId, flowId }`；若传入不含 `::` 的存量裸 `flowId`，则视为本机 `"local"`。
 * 注意：若包含 `::` 但 `hostId` 为空（畸形键），会保留空串以便上层显式报错，绝不静默回退 `"local"`。
 */
export function parseFlowSessionKey(sessionKey: string): { hostId: string; flowId: string } {
  if (!sessionKey) {
    return { hostId: LOCAL_HOST_ID, flowId: "" };
  }
  const sepIdx = sessionKey.indexOf(FLOW_SESSION_KEY_SEP);
  if (sepIdx === -1) {
    return { hostId: LOCAL_HOST_ID, flowId: sessionKey };
  }
  return {
    hostId: sessionKey.slice(0, sepIdx),
    flowId: sessionKey.slice(sepIdx + FLOW_SESSION_KEY_SEP.length),
  };
}

/**
 * 将会话键归一化为复合键：
 * - 显式传入 `hostId` 时强制按 `${hostId}::${keyOrFlowId}` 构造；
 * - 不含 `::` 的存量裸 `flowId` 映射为 `local::${flowId}`；
 * - 含 `::` 的复合键严格校验 `hostId.trim()` 与 `flowId.trim()` 均非空，拒绝畸形键。
 */
function normalizeSessionKey(keyOrFlowId: string, hostId?: string): string {
  if (!keyOrFlowId) return "";
  if (hostId !== undefined) {
    return makeFlowSessionKey(hostId, keyOrFlowId);
  }
  if (keyOrFlowId.includes(FLOW_SESSION_KEY_SEP)) {
    const parsed = parseFlowSessionKey(keyOrFlowId);
    if (!parsed.hostId.trim() || !parsed.flowId.trim()) {
      throw new Error(`normalizeSessionKey: 非法复合会话键 "${keyOrFlowId}"`);
    }
    return keyOrFlowId;
  }
  return makeFlowSessionKey(LOCAL_HOST_ID, keyOrFlowId);
}

function notifyFlow(sessionKey: string): void {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return;
  const set = listenersByFlow.get(key);
  if (!set || set.size === 0) return;
  for (const listener of set) {
    listener();
  }
}

function extractRuntimeV3Slice(snap: FlowSessionSnapshot): RuntimeV3SnapshotSlice {
  return {
    hasNativeSession: snap.hasNativeSession,
    contextUsage: snap.contextUsage,
    compactionStatus: snap.compactionStatus,
    turnDiffs: snap.turnDiffs,
    stagedRewind: snap.stagedRewind,
    autoCompactionEnabled: snap.autoCompactionEnabled,
    queueSteeringMode: snap.queueSteeringMode,
    queueFollowupMode: snap.queueFollowupMode,
    checkpointByTranscriptId: snap.checkpointByTranscriptId,
    checkpointsByTranscript: snap.checkpointsByTranscript,
  };
}

function getOrCreateRuntimeV3Meta(normalizedKey: string): RuntimeV3ReconcileMeta {
  let meta = runtimeV3MetaByFlow.get(normalizedKey);
  if (!meta) {
    meta = createEmptyRuntimeV3Meta();
    runtimeV3MetaByFlow.set(normalizedKey, meta);
  }
  return meta;
}

/** 懒加载持久化队列并返回引用稳定的会话快照（零通知副作用，安全供 `useSyncExternalStore` 调用）。 */
function ensureSessionSnapshot(normalizedKey: string): FlowSessionSnapshot {
  const existing = sessions.get(normalizedKey);
  if (existing) return existing;
  if (!hydratedQueueKeys.has(normalizedKey)) {
    hydratedQueueKeys.add(normalizedKey);
    const persisted = loadPersistedQueue(normalizedKey);
    if (persisted.length > 0) {
      const hydrated: FlowSessionSnapshot = {
        ...EMPTY_FLOW_SESSION_SNAPSHOT,
        queuedMessages: persisted,
      };
      sessions.set(normalizedKey, hydrated);
      return hydrated;
    }
  }
  return EMPTY_FLOW_SESSION_SNAPSHOT;
}

function getOrCreateSnapshot(sessionKey: string): FlowSessionSnapshot {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return EMPTY_FLOW_SESSION_SNAPSHOT;
  return ensureSessionSnapshot(key);
}

function updateSnapshot(
  sessionKey: string,
  updater: (cur: FlowSessionSnapshot) => FlowSessionSnapshot
): void {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return;
  const prev = getOrCreateSnapshot(key);
  const next = updater(prev);
  if (next === prev) return;
  sessions.set(key, next);
  notifyFlow(key);
}

function revokeDraftPreviewUrls(draft?: FlowDraftState): void {
  if (!draft || draft.attachments.length === 0) return;
  if (typeof URL === "undefined" || typeof URL.revokeObjectURL !== "function") return;
  for (const att of draft.attachments) {
    if (att.previewUrl) {
      try {
        URL.revokeObjectURL(att.previewUrl);
      } catch {
        // 忽略重复释放或非浏览器环境异常
      }
    }
  }
}

function applySubagentDeltaBatchToMap(
  prev: Record<string, LiveStreamingTurn>,
  batch: AgentStreamDeltaPayload[]
): Record<string, LiveStreamingTurn> {
  let changed = false;
  const next = { ...prev };
  for (const d of batch) {
    if (isRuntimeV3StateDelta(d)) {
      continue;
    }
    const nKey = `node:${d.node_key}`;
    if (d.role === "turn_end") {
      if (nKey in next) {
        delete next[nKey];
        changed = true;
      }
      continue;
    }
    next[nKey] = applyDeltaBatchToLiveTurn(next[nKey] ?? null, [d]);
    changed = true;
  }
  return changed ? next : prev;
}

/** 订阅指定会话（支持复合键 `${hostId}::${flowId}` 或存量裸 `flowId`）的实时态变更。 */
export function subscribeFlowSession(sessionKey: string, listener: () => void): () => void {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return () => {};
  let set = listenersByFlow.get(key);
  if (!set) {
    set = new Set();
    listenersByFlow.set(key, set);
  }
  set.add(listener);
  return () => {
    const cur = listenersByFlow.get(key);
    if (!cur) return;
    cur.delete(listener);
    if (cur.size === 0) {
      listenersByFlow.delete(key);
    }
  };
}

/** 获取指定会话（支持复合键 `${hostId}::${flowId}` 或存量裸 `flowId`）的稳定快照引用。 */
export function getFlowSessionSnapshot(sessionKey: string): FlowSessionSnapshot {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return EMPTY_FLOW_SESSION_SNAPSHOT;
  return ensureSessionSnapshot(key);
}

/** React Hook：订阅指定会话的实时态快照。 */
export function useFlowSession(sessionKey: string): FlowSessionSnapshot {
  const key = normalizeSessionKey(sessionKey);
  const subscribe = useCallback(
    (onStoreChange: () => void) => subscribeFlowSession(key, onStoreChange),
    [key]
  );
  const getSnapshot = useCallback(() => getFlowSessionSnapshot(key), [key]);
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

function notifyNativeSubagent(nativeKey: string): void {
  if (!nativeKey) return;
  const set = nativeSubagentListeners.get(nativeKey);
  if (!set || set.size === 0) return;
  for (const listener of set) {
    listener();
  }
}

/** 构造原生子代理流分片键（`${hostId}::${flowId}::${subagentId}`）。 */
export function makeNativeSubagentKey(sessionKey: string, subagentId: string): string {
  const normSession = normalizeSessionKey(sessionKey);
  const normSub = subagentId.trim();
  if (!normSession || !normSub) return "";
  return `${normSession}${FLOW_SESSION_KEY_SEP}${normSub}`;
}

function subscribeNativeSubagentKey(key: string, listener: () => void): () => void {
  if (!key) return () => {};
  let set = nativeSubagentListeners.get(key);
  if (!set) {
    set = new Set();
    nativeSubagentListeners.set(key, set);
  }
  set.add(listener);
  return () => {
    const cur = nativeSubagentListeners.get(key);
    if (!cur) return;
    cur.delete(listener);
    if (cur.size === 0) {
      nativeSubagentListeners.delete(key);
    }
  };
}

/** 订阅单个原生子代理的高频明细流（零父会话重绘）。 */
export function subscribeNativeSubagentStream(
  sessionKey: string,
  subagentId: string,
  listener: () => void
): () => void {
  return subscribeNativeSubagentKey(makeNativeSubagentKey(sessionKey, subagentId), listener);
}

/** 读取单个原生子代理的当前流式快照。 */
export function getNativeSubagentStream(
  sessionKey: string,
  subagentId: string
): LiveStreamingTurn | null {
  const key = makeNativeSubagentKey(sessionKey, subagentId);
  if (!key) return null;
  return nativeSubagentStreams.get(key) ?? null;
}

/** React Hook：独立订阅单个原生子代理的实时明细流，绝不触发父时间线重绘。 */
export function useNativeSubagentStream(
  sessionKey: string,
  subagentId: string
): LiveStreamingTurn | null {
  const key = makeNativeSubagentKey(sessionKey, subagentId);
  const subscribe = useCallback(
    (onStoreChange: () => void) => subscribeNativeSubagentKey(key, onStoreChange),
    [key]
  );
  const getSnapshot = useCallback(
    () => (key ? nativeSubagentStreams.get(key) ?? null : null),
    [key]
  );
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

/** 清理指定会话下全部原生子代理明细流分片（绝不波及其他会话或远端同名 flowId）。 */
export function clearNativeSubagentStreamsForFlow(sessionKey: string): void {
  const normSession = normalizeSessionKey(sessionKey);
  if (!normSession) return;
  const prefix = `${normSession}${FLOW_SESSION_KEY_SEP}`;
  const removedKeys: string[] = [];
  for (const key of nativeSubagentStreams.keys()) {
    if (key.startsWith(prefix)) {
      removedKeys.push(key);
    }
  }
  for (const key of nativeSubagentOrphanResults.keys()) {
    if (key.startsWith(prefix)) {
      nativeSubagentOrphanResults.delete(key);
    }
  }
  for (const key of removedKeys) {
    nativeSubagentStreams.delete(key);
    notifyNativeSubagent(key);
  }
}

/**
 * 归约原生子代理明细流批次，并暂存/重放因 `prov -> canon` 乱序合并而尚未匹配 `tool_call` 的 `tool_result`。
 */
function applyNativeChildDeltas(
  nsKey: string,
  deltas: AgentStreamDeltaPayload[]
): void {
  const prevStream = nativeSubagentStreams.get(nsKey) ?? null;
  // 仅以已入库工具调用初始化可见集合，严禁提前扫全批，避免同批先 tool_result 后 tool_call 被静默丢弃
  const seenCallIds = new Set<string>(prevStream?.tool_calls.map((t) => t.id) ?? []);
  const pendingOrphans = [...(nativeSubagentOrphanResults.get(nsKey) ?? [])];
  const deferredResults: AgentStreamDeltaPayload[] = [];
  const runnable: AgentStreamDeltaPayload[] = [];

  for (const d of deltas) {
    if (d.role === "tool_call") {
      const cid = d.call_id?.trim();
      if (cid) seenCallIds.add(cid);
      runnable.push(d);
      continue;
    }
    if (d.role === "tool_result") {
      const cid = d.call_id?.trim();
      if (cid && !seenCallIds.has(cid)) {
        deferredResults.push(d);
        continue;
      }
    }
    runnable.push(d);
  }

  const nextOrphans: AgentStreamDeltaPayload[] = [];
  const replayable: AgentStreamDeltaPayload[] = [];
  for (const item of [...pendingOrphans, ...deferredResults]) {
    const cid = item.call_id?.trim();
    if (cid && seenCallIds.has(cid)) {
      replayable.push(item);
    } else {
      nextOrphans.push(item);
    }
  }

  if (nextOrphans.length > 0) {
    nativeSubagentOrphanResults.set(nsKey, nextOrphans);
  } else {
    nativeSubagentOrphanResults.delete(nsKey);
  }

  const combined = [...runnable, ...replayable];
  if (combined.length > 0) {
    const nextStream = applyDeltaBatchToLiveTurn(prevStream, combined);
    nativeSubagentStreams.set(nsKey, nextStream);
    notifyNativeSubagent(nsKey);
  }
}

function isTerminalSubagentStatus(status: string): boolean {
  return status === "completed" || status === "failed" || status === "stopped";
}

function mergeToolCallItem(provTool: ToolCallItem, canonTool: ToolCallItem): ToolCallItem {
  // 工具终态单调保护：避免刚迁移到规范流时旧的 running 帧覆盖临时流已结算的 done/error 与输出
  const keepTerminal =
    (provTool.status === "done" || provTool.status === "error") &&
    canonTool.status === "running";
  return {
    ...provTool,
    ...canonTool,
    target: canonTool.target ?? provTool.target,
    input: canonTool.input ?? provTool.input,
    status: keepTerminal ? provTool.status : canonTool.status,
    output: keepTerminal
      ? provTool.output || canonTool.output
      : canonTool.output || provTool.output,
  };
}

export function mergeNativeSubagentStreams(
  prov: LiveStreamingTurn,
  canon: LiveStreamingTurn
): LiveStreamingTurn {
  // 合并工具调用（保留临时流顺序，同 call_id 由规范流合并并单调保护已结算终态与非空输出）
  const toolCalls = prov.tool_calls.map((t) => ({ ...t }));
  const toolIndexById = new Map<string, number>();
  toolCalls.forEach((t, idx) => toolIndexById.set(t.id, idx));
  for (const ct of canon.tool_calls) {
    const existingIdx = toolIndexById.get(ct.id);
    if (existingIdx !== undefined) {
      toolCalls[existingIdx] = mergeToolCallItem(toolCalls[existingIdx], ct);
    } else {
      toolIndexById.set(ct.id, toolCalls.length);
      toolCalls.push({ ...ct });
    }
  }

  // 合并 work_entries（同工具 id 原地更新，避免重复工具行）
  const workEntries = prov.work_entries.map((w) =>
    w.kind === "tool" ? { ...w, tool: { ...w.tool } } : { ...w }
  );
  for (const cw of canon.work_entries) {
    if (cw.kind === "tool") {
      const existing = workEntries.find((w) => w.kind === "tool" && w.id === cw.id);
      if (existing && existing.kind === "tool") {
        existing.tool = mergeToolCallItem(existing.tool, cw.tool);
        continue;
      }
    }
    workEntries.push(cw.kind === "tool" ? { ...cw, tool: { ...cw.tool } } : { ...cw });
  }

  const thinkingStartedAt =
    prov.thinkingStartedAt != null && canon.thinkingStartedAt != null
      ? Math.min(prov.thinkingStartedAt, canon.thinkingStartedAt)
      : prov.thinkingStartedAt ?? canon.thinkingStartedAt;

  return {
    runtime_id: canon.runtime_id || prov.runtime_id,
    model_id: canon.model_id ?? prov.model_id,
    startedAt: Math.min(prov.startedAt, canon.startedAt),
    thinking: prov.thinking + canon.thinking,
    thinkingStartedAt,
    thinkingDoneAt: canon.thinkingDoneAt ?? prov.thinkingDoneAt,
    tool_calls: toolCalls,
    child_nodes: [...prov.child_nodes, ...canon.child_nodes],
    work_entries: workEntries,
    content: prov.content + canon.content,
    statusText: canon.statusText ?? prov.statusText,
    warnings: [...prov.warnings, ...canon.warnings],
  };
}

function mergeSubagentRunRecord(
  existing: SubagentRunRecord | undefined,
  incoming: SubagentRunRecord
): SubagentRunRecord {
  if (!existing) return incoming;
  const keepTerminal =
    isTerminalSubagentStatus(existing.status) && !isTerminalSubagentStatus(incoming.status);
  const startedAt =
    existing.started_at && (!incoming.started_at || existing.started_at < incoming.started_at)
      ? existing.started_at
      : incoming.started_at;
  const incomingTitle = incoming.title.trim();
  const existingTitle = existing.title.trim();
  const keepExistingTitle =
    Boolean(existingTitle) &&
    existingTitle !== existing.subagent_id &&
    existingTitle !== incoming.subagent_id &&
    (!incomingTitle || incomingTitle === incoming.subagent_id);
  return {
    ...incoming,
    title: keepExistingTitle ? existing.title : incoming.title,
    runtime_id: incoming.runtime_id || existing.runtime_id,
    model_id: incoming.model_id ?? existing.model_id,
    reasoning_effort: incoming.reasoning_effort ?? existing.reasoning_effort,
    parent_subagent_id: incoming.parent_subagent_id ?? existing.parent_subagent_id,
    parent_call_id: incoming.parent_call_id ?? existing.parent_call_id,
    status: keepTerminal ? existing.status : incoming.status,
    current_action: keepTerminal
      ? existing.current_action
      : incoming.current_action ?? existing.current_action,
    summary: incoming.summary ?? existing.summary,
    error: incoming.error ?? existing.error,
    input_tokens: Math.max(existing.input_tokens, incoming.input_tokens),
    output_tokens: Math.max(existing.output_tokens, incoming.output_tokens),
    tool_calls_count: Math.max(existing.tool_calls_count, incoming.tool_calls_count),
    started_at: startedAt,
    finished_at: keepTerminal ? existing.finished_at : incoming.finished_at ?? existing.finished_at,
  };
}

function parseSubagentLifecyclePayload(
  delta: AgentStreamDeltaPayload
): SubagentLifecyclePayload | null {
  if (!delta.content) return null;
  try {
    const parsed = JSON.parse(delta.content) as Partial<SubagentLifecyclePayload>;
    const sid = parsed.subagent_id?.trim();
    if (!sid || !parsed.status) return null;
    return parsed as SubagentLifecyclePayload;
  } catch {
    return null;
  }
}

function lifecyclePayloadToRecord(
  flowId: string,
  fallbackRuntimeId: string,
  payload: SubagentLifecyclePayload
): SubagentRunRecord {
  return {
    subagent_id: payload.subagent_id.trim(),
    flow_id: flowId,
    parent_turn_id: payload.parent_turn_id ?? "",
    parent_subagent_id: payload.parent_subagent_id ?? null,
    parent_call_id: payload.parent_call_id ?? null,
    runtime_id: payload.runtime_id || fallbackRuntimeId,
    model_id: payload.model_id ?? null,
    reasoning_effort: payload.reasoning_effort ?? null,
    title: payload.title || payload.subagent_id,
    description: payload.description ?? null,
    role_label: payload.role_label ?? null,
    status: payload.status,
    current_action: payload.current_action ?? null,
    summary: payload.summary ?? null,
    error: payload.error ?? null,
    input_tokens: payload.input_tokens ?? 0,
    output_tokens: payload.output_tokens ?? 0,
    tool_calls_count: payload.tool_calls_count ?? 0,
    started_at: payload.started_at ?? "",
    updated_at: payload.updated_at ?? "",
    finished_at: payload.finished_at ?? null,
  };
}

function applyLifecycleBatchToRuns(
  sessionKey: string,
  flowId: string,
  curRuns: Record<string, SubagentRunRecord>,
  lifecycleBatch: AgentStreamDeltaPayload[],
  notifyStreamKeys: Set<string>
): Record<string, SubagentRunRecord> {
  let changed = false;
  const nextRuns: Record<string, SubagentRunRecord> = { ...curRuns };

  for (const delta of lifecycleBatch) {
    const payload = parseSubagentLifecyclePayload(delta);
    if (!payload) continue;
    const incoming = lifecyclePayloadToRecord(flowId, delta.runtime_id, payload);
    const canonId = incoming.subagent_id;
    const provId = payload.replaces_provisional_id?.trim() || "";

    let merged = mergeSubagentRunRecord(nextRuns[canonId], incoming);
    if (provId && provId !== canonId) {
      const provRec = nextRuns[provId];
      if (provRec) {
        merged = mergeSubagentRunRecord(provRec, merged);
        delete nextRuns[provId];
      }
      // 同步修正挂在临时父 ID 下的嵌套子代理引用
      for (const [id, child] of Object.entries(nextRuns)) {
        if (id !== canonId && child.parent_subagent_id === provId) {
          nextRuns[id] = { ...child, parent_subagent_id: canonId };
        }
      }
      // 原子迁移临时流式分片与乱序暂存的 tool_result 到规范 ID，确保已缓冲的思考/工具不丢失
      const provKey = makeNativeSubagentKey(sessionKey, provId);
      const canonKey = makeNativeSubagentKey(sessionKey, canonId);
      if (provKey && canonKey) {
        const provStream = nativeSubagentStreams.get(provKey);
        const provOrphans = nativeSubagentOrphanResults.get(provKey) ?? [];
        const canonOrphans = nativeSubagentOrphanResults.get(canonKey) ?? [];
        nativeSubagentOrphanResults.delete(provKey);

        let mergedStream = nativeSubagentStreams.get(canonKey) ?? null;
        if (provStream) {
          nativeSubagentStreams.delete(provKey);
          mergedStream = mergedStream
            ? mergeNativeSubagentStreams(provStream, mergedStream)
            : provStream;
        }
        const combinedOrphans = [...provOrphans, ...canonOrphans];
        if (mergedStream && combinedOrphans.length > 0) {
          const knownIds = new Set(mergedStream.tool_calls.map((t) => t.id));
          const toReplay: AgentStreamDeltaPayload[] = [];
          const remaining: AgentStreamDeltaPayload[] = [];
          for (const orphan of combinedOrphans) {
            const cid = orphan.call_id?.trim();
            if (cid && knownIds.has(cid)) {
              toReplay.push(orphan);
            } else {
              remaining.push(orphan);
            }
          }
          if (toReplay.length > 0) {
            mergedStream = applyDeltaBatchToLiveTurn(mergedStream, toReplay);
          }
          if (remaining.length > 0) {
            nativeSubagentOrphanResults.set(canonKey, remaining);
          } else {
            nativeSubagentOrphanResults.delete(canonKey);
          }
        } else if (combinedOrphans.length > 0) {
          nativeSubagentOrphanResults.set(canonKey, combinedOrphans);
        }

        if (provStream || combinedOrphans.length > 0) {
          if (mergedStream) {
            nativeSubagentStreams.set(canonKey, mergedStream);
          }
          notifyStreamKeys.add(provKey);
          notifyStreamKeys.add(canonKey);
        }
      }
    }

    nextRuns[canonId] = merged;
    changed = true;
  }

  return changed ? nextRuns : curRuns;
}

/** 批量覆盖指定会话的原生子代理运行记录（用于首次拉取或重连校准，单调合并已有终态与可读标题）。 */
export function setFlowNativeSubagentRuns(
  sessionKey: string,
  runs: SubagentRunRecord[]
): void {
  updateSnapshot(sessionKey, (cur) => {
    if (runs.length === 0 && Object.keys(cur.nativeSubagentRuns).length === 0) {
      return cur;
    }
    const next: Record<string, SubagentRunRecord> = {};
    for (const run of runs) {
      const sid = run.subagent_id.trim();
      if (!sid) continue;
      next[sid] = mergeSubagentRunRecord(cur.nativeSubagentRuns[sid], {
        ...run,
        subagent_id: sid,
      });
    }
    return {
      ...cur,
      nativeSubagentRuns: Object.keys(next).length === 0 ? EMPTY_NATIVE_SUBAGENT_RUNS : next,
    };
  });
}

/** 插入或合并单条原生子代理运行记录。 */
export function upsertFlowNativeSubagentRun(
  sessionKey: string,
  run: SubagentRunRecord
): void {
  const sid = run.subagent_id.trim();
  if (!sid) return;
  updateSnapshot(sessionKey, (cur) => ({
    ...cur,
    nativeSubagentRuns: {
      ...cur.nativeSubagentRuns,
      [sid]: mergeSubagentRunRecord(cur.nativeSubagentRuns[sid], { ...run, subagent_id: sid }),
    },
  }));
}

/** 同步会话级运行时权限模式、交互模式、扩展选项、动态选项与重启生效提示（绝不覆盖活跃流式回合）。 */
export function setFlowRuntimeOptionsState(
  sessionKey: string,
  state: {
    permissionMode?: string | null;
    interactionMode?: InteractionMode;
    extraOptions?: Record<string, string>;
    dynamicOptions?: OptionDescriptor[];
    dynamicOptionsRuntimeId?: string | null;
    pendingRestartNotice?: string | null;
  }
): void {
  updateSnapshot(sessionKey, (cur) => {
    const nextPermission =
      state.permissionMode !== undefined ? state.permissionMode : cur.permissionMode;
    const nextInteraction =
      state.interactionMode !== undefined ? state.interactionMode : cur.interactionMode;
    const nextExtraOptions =
      state.extraOptions !== undefined
        ? Object.keys(state.extraOptions).length === 0
          ? EMPTY_EXTRA_OPTIONS
          : { ...state.extraOptions }
        : cur.extraOptions;
    const nextDynamicOptions =
      state.dynamicOptions !== undefined
        ? state.dynamicOptions.length === 0
          ? EMPTY_DYNAMIC_OPTIONS
          : state.dynamicOptions
        : cur.dynamicOptions;
    const nextDynamicOptionsRuntimeId =
      state.dynamicOptionsRuntimeId !== undefined
        ? state.dynamicOptionsRuntimeId
        : state.dynamicOptions !== undefined && nextDynamicOptions.length === 0
          ? null
          : cur.dynamicOptionsRuntimeId;
    const rawNotice =
      state.pendingRestartNotice !== undefined
        ? state.pendingRestartNotice
        : cur.pendingRestartNotice;
    // 仅在会话忙碌态保留待重启生效提示，空闲态一律归一化为 null，防止陈旧提示串入下一轮
    const nextNotice =
      rawNotice === "requires_restart" && !cur.busy ? null : rawNotice;
    if (
      nextPermission === cur.permissionMode &&
      nextInteraction === cur.interactionMode &&
      nextExtraOptions === cur.extraOptions &&
      nextDynamicOptions === cur.dynamicOptions &&
      nextDynamicOptionsRuntimeId === cur.dynamicOptionsRuntimeId &&
      nextNotice === cur.pendingRestartNotice
    ) {
      return cur;
    }
    return {
      ...cur,
      permissionMode: nextPermission,
      interactionMode: nextInteraction,
      extraOptions: nextExtraOptions,
      dynamicOptions: nextDynamicOptions,
      dynamicOptionsRuntimeId: nextDynamicOptionsRuntimeId,
      pendingRestartNotice: nextNotice,
    };
  });
}

/** 仅更新指定会话的热会话动态选项描述符快照，不触碰权限、交互模式与扩展选项值。 */
export function applyFlowDynamicOptions(
  sessionKey: string,
  options: OptionDescriptor[],
  runtimeId?: string | null
): void {
  const cleanRt = runtimeId?.trim() || null;
  setFlowRuntimeOptionsState(sessionKey, {
    dynamicOptions: options,
    dynamicOptionsRuntimeId: options.length > 0 ? cleanRt : null,
  });
}

/** 消费全局 `zeroflow://runtime-options-updated` 双形态事件，按显式出现的字段增量合并。 */
export function handleRuntimeOptionsUpdatedEvent(
  payload: RuntimeOptionsUpdatedPayload,
  hostId: string = LOCAL_HOST_ID
): void {
  const flowId = payload.flow_id?.trim();
  if (!flowId) return;
  const sessionKey = makeFlowSessionKey(hostId, flowId);
  const patch: {
    permissionMode?: string | null;
    interactionMode?: InteractionMode;
    extraOptions?: Record<string, string>;
    dynamicOptions?: OptionDescriptor[];
    dynamicOptionsRuntimeId?: string | null;
    pendingRestartNotice?: string | null;
  } = {};
  if (payload.permission_mode !== undefined) {
    patch.permissionMode = payload.permission_mode;
  }
  if (payload.interaction_mode !== undefined) {
    patch.interactionMode = payload.interaction_mode === "plan" ? "plan" : "default";
  }
  if (payload.extra_options !== undefined) {
    patch.extraOptions = payload.extra_options;
  }
  if (payload.options !== undefined) {
    const eventRtId = payload.runtime_id?.trim() || null;
    const existing = getFlowSessionSnapshot(sessionKey);
    const knownRtId = existing.runtimeSelection?.runtimeId?.trim() || null;
    // 若会话已知当前选中运行时且晚到的 options-only 事件来自其他运行时，直接忽略以防串台
    if (!eventRtId || !knownRtId || eventRtId === knownRtId) {
      patch.dynamicOptions = payload.options;
      patch.dynamicOptionsRuntimeId = payload.options.length > 0 ? eventRtId : null;
    }
  }
  if (payload.outcome !== undefined) {
    patch.pendingRestartNotice =
      payload.outcome === "requires_restart" ? "requires_restart" : null;
  }
  if (Object.keys(patch).length > 0) {
    setFlowRuntimeOptionsState(sessionKey, patch);
  }
}

/** 构造活会话实时命令流分片键（`${hostId}::${workspaceId}::${runtimeId}`），任一为空返回空串。 */
export function makeRuntimeCommandsKey(
  hostId: string,
  workspaceId: string,
  runtimeId: string
): string {
  const h = hostId.trim();
  const w = workspaceId.trim();
  const r = runtimeId.trim();
  if (!h || !w || !r) return "";
  return `${h}${FLOW_SESSION_KEY_SEP}${w}${FLOW_SESSION_KEY_SEP}${r}`;
}

function notifyRuntimeCommands(key: string): void {
  const set = liveRuntimeCommandsListeners.get(key);
  if (!set || set.size === 0) return;
  for (const listener of set) {
    listener();
  }
}

/** 消费 `zeroflow://commands-updated` 并按 `${hostId}::${workspaceId}::${runtimeId}` 隔离存储。 */
export function applyRuntimeCommandsUpdated(
  payload: RuntimeCommandsUpdatedPayload,
  hostId: string = LOCAL_HOST_ID
): void {
  const key = makeRuntimeCommandsKey(hostId, payload.workspace_id, payload.runtime_id);
  if (!key) return;
  const next = Array.isArray(payload.commands) && payload.commands.length > 0
    ? payload.commands
    : EMPTY_SLASH_COMMANDS;
  liveRuntimeCommands.set(key, next);
  notifyRuntimeCommands(key);
}

/** 读取指定主机/工作区/运行时的最新活会话斜杠命令快照。 */
export function getLiveRuntimeCommands(
  hostId: string,
  workspaceId: string,
  runtimeId: string
): SlashCommandDescriptor[] {
  const key = makeRuntimeCommandsKey(hostId, workspaceId, runtimeId);
  if (!key) return EMPTY_SLASH_COMMANDS;
  return liveRuntimeCommands.get(key) ?? EMPTY_SLASH_COMMANDS;
}

/** 订阅指定主机/工作区/运行时的实时斜杠命令变更。 */
export function subscribeLiveRuntimeCommands(
  hostId: string,
  workspaceId: string,
  runtimeId: string,
  listener: () => void
): () => void {
  const key = makeRuntimeCommandsKey(hostId, workspaceId, runtimeId);
  if (!key) return () => {};
  let set = liveRuntimeCommandsListeners.get(key);
  if (!set) {
    set = new Set();
    liveRuntimeCommandsListeners.set(key, set);
  }
  set.add(listener);
  return () => {
    const cur = liveRuntimeCommandsListeners.get(key);
    if (!cur) return;
    cur.delete(listener);
    if (cur.size === 0) {
      liveRuntimeCommandsListeners.delete(key);
    }
  };
}

/** React Hook：稳定订阅指定 `${hostId}::${workspaceId}::${runtimeId}` 的实时命令列表。 */
export function useLiveRuntimeCommands(
  hostId: string,
  workspaceId: string,
  runtimeId: string
): SlashCommandDescriptor[] {
  const key = makeRuntimeCommandsKey(hostId, workspaceId, runtimeId);
  const subscribe = useCallback(
    (onStoreChange: () => void) => {
      if (!key) return () => {};
      let set = liveRuntimeCommandsListeners.get(key);
      if (!set) {
        set = new Set();
        liveRuntimeCommandsListeners.set(key, set);
      }
      set.add(onStoreChange);
      return () => {
        const cur = liveRuntimeCommandsListeners.get(key);
        if (!cur) return;
        cur.delete(onStoreChange);
        if (cur.size === 0) {
          liveRuntimeCommandsListeners.delete(key);
        }
      };
    },
    [key]
  );
  const getSnapshot = useCallback(
    () => (key ? liveRuntimeCommands.get(key) ?? EMPTY_SLASH_COMMANDS : EMPTY_SLASH_COMMANDS),
    [key]
  );
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

/** 统一绑定多运行时 v3 实时控制面事件（命令流、动态选项与权限回调），返回解绑函数列表。 */
export function bindRuntimeV3HostEvents(
  subscribeHostEvent: <TPayload>(
    event: string,
    handler: (envelope: { host_id?: string | null; payload?: TPayload | null }) => void
  ) => () => void,
  isActive: () => boolean
): Array<() => void> {
  return [
    subscribeHostEvent<RuntimeCommandsUpdatedPayload>(
      "zeroflow://commands-updated",
      (envelope) => {
        if (!isActive() || !envelope.payload) return;
        const hostId = envelope.host_id?.trim();
        if (hostId) applyRuntimeCommandsUpdated(envelope.payload, hostId);
      }
    ),
    subscribeHostEvent<RuntimeOptionsUpdatedPayload>(
      "zeroflow://runtime-options-updated",
      (envelope) => {
        if (!isActive() || !envelope.payload) return;
        const hostId = envelope.host_id?.trim();
        if (hostId) handleRuntimeOptionsUpdatedEvent(envelope.payload, hostId);
      }
    ),
    subscribeHostEvent<RuntimePermissionEventPayload>(
      "zeroflow://permission-event",
      (envelope) => {
        if (!isActive() || !envelope.payload) return;
        const hostId = envelope.host_id?.trim();
        if (hostId) handleRuntimePermissionEvent(envelope.payload, hostId);
      }
    ),
  ];
}

/** 移除指定会话下某条已裁决或撤回的实时权限审批元数据。 */
export function removeFlowPendingPermission(sessionKey: string, approvalId: string): void {
  const aid = approvalId.trim();
  if (!sessionKey || !aid) return;
  updateSnapshot(sessionKey, (cur) => {
    if (!(aid in cur.pendingPermissions)) return cur;
    const next = { ...cur.pendingPermissions };
    delete next[aid];
    return {
      ...cur,
      pendingPermissions: Object.keys(next).length === 0 ? EMPTY_PENDING_PERMISSIONS : next,
    };
  });
}

/** 消费全局 `zeroflow://permission-event` 事件并维护挂起中的实时权限元数据。 */
export function handleRuntimePermissionEvent(
  payload: RuntimePermissionEventPayload,
  hostId: string = LOCAL_HOST_ID
): void {
  const flowId = payload.flow_id?.trim();
  const approvalId = payload.approval_id?.trim();
  if (!flowId || !approvalId) return;
  const sessionKey = makeFlowSessionKey(hostId, flowId);
  if (payload.event === "opened") {
    const { event: _event, ...summary } = payload;
    updateSnapshot(sessionKey, (cur) => ({
      ...cur,
      pendingPermissions: {
        ...cur.pendingPermissions,
        [approvalId]: summary,
      },
    }));
    return;
  }
  removeFlowPendingPermission(sessionKey, approvalId);
}

/**
 * 批量合入来自全局 `zeroflow://agent-delta` 或 `zeroflow://host-event` 的流式事件，
 * 按复合键 `${hostId}::${flow_id}` 独立归约，彻底隔离多台主机同名 flowId；
 * 携带 `subagent_id` 的高频子流事件仅写入并通知 `nativeSubagentStreams` 分片，零父时间线重绘。
 */
export function ingestAgentDeltaBatch(
  batch: AgentStreamDeltaPayload[],
  hostId: string = LOCAL_HOST_ID
): void {
  if (batch.length === 0) return;
  const bySessionKey = new Map<string, { flowId: string; deltas: AgentStreamDeltaPayload[] }>();
  for (const d of batch) {
    if (!d.flow_id) continue;
    // 严格信任信封声明的 hostId，绝不解析或信任 d.flow_id 内部可能携带的 "::"
    const key = makeFlowSessionKey(hostId, d.flow_id);
    const entry = bySessionKey.get(key);
    if (entry) {
      entry.deltas.push(d);
    } else {
      bySessionKey.set(key, { flowId: d.flow_id, deltas: [d] });
    }
  }

  for (const [sessionKey, { flowId, deltas: flowBatch }] of bySessionKey.entries()) {
    const childStreamById = new Map<string, AgentStreamDeltaPayload[]>();
    const lifecycleBatch: AgentStreamDeltaPayload[] = [];
    const v3StateBatch: AgentStreamDeltaPayload[] = [];
    const parentBatch: AgentStreamDeltaPayload[] = [];

    for (const d of flowBatch) {
      if (isSubagentLifecycleDelta(d)) {
        lifecycleBatch.push(d);
        continue;
      }
      if (d.subagent_id?.trim()) {
        if (isNativeSubagentStreamDelta(d)) {
          const sid = d.subagent_id.trim();
          const list = childStreamById.get(sid);
          if (list) {
            list.push(d);
          } else {
            childStreamById.set(sid, [d]);
          }
        }
        // 携带非空 subagent_id 的非生命周期事件（如 turn_end/status）绝不落入父编排通道
        continue;
      }
      if (isRuntimeV3StateDelta(d)) {
        if (isOrchestratorDelta(d)) {
          v3StateBatch.push(d);
        }
        // 非主编排通道（例如 Workflow DAG 子节点）的 v3 状态增量直接丢弃，
        // 既不串台污染主编排会话状态，也绝不落入 subBatch 误建空白子代理流
        continue;
      }
      parentBatch.push(d);
    }

    // 1. 高频原生子代理流仅更新对应分片并定向通知，绝不触发父会话 listenersByFlow
    for (const [subId, childDeltas] of childStreamById.entries()) {
      const nsKey = makeNativeSubagentKey(sessionKey, subId);
      if (!nsKey) continue;
      applyNativeChildDeltas(nsKey, childDeltas);
    }

    // 2. 仅生命周期汇总事件、Phase 3A 原生状态增量或主通道/旧版节点事件才进入父会话快照更新
    if (lifecycleBatch.length === 0 && v3StateBatch.length === 0 && parentBatch.length === 0) {
      continue;
    }

    const orchBatch = parentBatch.filter(isOrchestratorDelta);
    const subBatch = parentBatch.filter((d) => !isOrchestratorDelta(d));
    const migratedStreamKeys = new Set<string>();

    updateSnapshot(sessionKey, (cur) => {
      let nextOrch = cur.orchestratorLiveTurn;
      let nextSub = cur.subagentLiveTurns;
      let nextNativeRuns = cur.nativeSubagentRuns;
      let nextV3Slice = extractRuntimeV3Slice(cur);
      let v3Changed = false;

      if (lifecycleBatch.length > 0) {
        nextNativeRuns = applyLifecycleBatchToRuns(
          sessionKey,
          flowId,
          cur.nativeSubagentRuns,
          lifecycleBatch,
          migratedStreamKeys
        );
      }
      if (v3StateBatch.length > 0) {
        let meta = getOrCreateRuntimeV3Meta(sessionKey);
        for (const v3Delta of v3StateBatch) {
          const parsed = parseRuntimeV3StreamDelta(v3Delta);
          if (!parsed) continue;
          const res = applyRuntimeV3DeltaToSlice(nextV3Slice, meta, parsed);
          meta = res.meta;
          if (res.changed) {
            nextV3Slice = res.slice;
            v3Changed = true;
          }
        }
        runtimeV3MetaByFlow.set(sessionKey, meta);
      }
      if (orchBatch.length > 0) {
        const allowCreate = cur.sending || cur.busy;
        nextOrch = applyOrchestratorDeltaBatch(cur.orchestratorLiveTurn, orchBatch, allowCreate);
      }
      if (subBatch.length > 0) {
        nextSub = applySubagentDeltaBatchToMap(cur.subagentLiveTurns, subBatch);
      }

      if (
        !v3Changed &&
        nextOrch === cur.orchestratorLiveTurn &&
        nextSub === cur.subagentLiveTurns &&
        nextNativeRuns === cur.nativeSubagentRuns
      ) {
        return cur;
      }
      return {
        ...cur,
        ...(v3Changed ? nextV3Slice : {}),
        orchestratorLiveTurn: nextOrch,
        subagentLiveTurns: nextSub,
        nativeSubagentRuns: nextNativeRuns,
      };
    });

    for (const nsKey of migratedStreamKeys) {
      notifyNativeSubagent(nsKey);
    }
  }
}

export function setFlowSending(flowId: string, sending: boolean): void {
  updateSnapshot(flowId, (cur) => (cur.sending === sending ? cur : { ...cur, sending }));
}

export function setFlowBusy(flowId: string, busy: boolean): void {
  updateSnapshot(flowId, (cur) => {
    if (cur.busy === busy) return cur;
    // 忙碌态切换（结束本轮或开启下一轮）时，一律清除遗留的待重启生效提示
    const nextNotice =
      cur.pendingRestartNotice === "requires_restart" ? null : cur.pendingRestartNotice;
    return {
      ...cur,
      busy,
      pendingRestartNotice: nextNotice,
    };
  });
}

export function setOrchestratorLiveTurn(flowId: string, turn: LiveStreamingTurn | null): void {
  updateSnapshot(flowId, (cur) =>
    cur.orchestratorLiveTurn === turn ? cur : { ...cur, orchestratorLiveTurn: turn }
  );
}

export function clearOrchestratorLiveTurn(flowId: string): void {
  setOrchestratorLiveTurn(flowId, null);
}

export function clearAllLiveTurns(flowId: string): void {
  updateSnapshot(flowId, (cur) => {
    const hasSub = Object.keys(cur.subagentLiveTurns).length > 0;
    if (cur.orchestratorLiveTurn === null && !hasSub) return cur;
    return {
      ...cur,
      orchestratorLiveTurn: null,
      subagentLiveTurns: EMPTY_SUBAGENT_TURNS,
    };
  });
}

export function pruneSubagentLiveTurns(
  flowId: string,
  keepPredicate: (key: string, turn: LiveStreamingTurn) => boolean
): void {
  updateSnapshot(flowId, (cur) => {
    let changed = false;
    const next: Record<string, LiveStreamingTurn> = {};
    for (const [k, v] of Object.entries(cur.subagentLiveTurns)) {
      if (keepPredicate(k, v)) {
        next[k] = v;
      } else {
        changed = true;
      }
    }
    if (!changed) return cur;
    return {
      ...cur,
      subagentLiveTurns: Object.keys(next).length === 0 ? EMPTY_SUBAGENT_TURNS : next,
    };
  });
}

export function setOptimisticHuman(
  flowId: string,
  item: TranscriptItemRecord,
  anchorId: number
): void {
  updateSnapshot(flowId, (cur) => ({
    ...cur,
    optimisticHuman: { item, anchorId },
  }));
}

export function clearOptimisticHuman(flowId: string): void {
  updateSnapshot(flowId, (cur) =>
    cur.optimisticHuman === null ? cur : { ...cur, optimisticHuman: null }
  );
}

/** 获取指定会话当前 Phase 3A 流式状态单调版本号（供异步快照请求记录基线）。 */
export function getFlowRuntimeV3StreamSeq(sessionKey: string): number {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return 0;
  return runtimeV3MetaByFlow.get(key)?.streamSeq ?? 0;
}

/**
 * 将后端全量快照 `FlowRuntimeV3State` 安全对账合入会话存储。
 * 默认按时间戳与实时流单调版本号防陈旧快照回滚；`/clear` 或回退后可传 `{ force: true }` 强制重置。
 */
export function storeHydrateRuntimeV3State(
  sessionKey: string,
  state: FlowRuntimeV3State,
  options?: MergeRuntimeV3Options
): void {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return;
  updateSnapshot(key, (cur) => {
    const meta = getOrCreateRuntimeV3Meta(key);
    const merged = mergeRuntimeV3Snapshot(extractRuntimeV3Slice(cur), state, meta, options);
    runtimeV3MetaByFlow.set(key, merged.meta);
    if (!merged.changed) return cur;
    return {
      ...cur,
      ...merged.slice,
    };
  });
}

/** 将后端 `getSessionTurnDiffs` 返回的轮次 Diff 列表安全对账合入会话存储。 */
export function storeHydrateTurnDiffs(
  sessionKey: string,
  diffs: TurnDiffRecord[],
  options?: { force?: boolean; snapshotSeq?: number }
): void {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return;
  updateSnapshot(key, (cur) => {
    const meta = getOrCreateRuntimeV3Meta(key);
    const merged = mergeTurnDiffsSnapshot(cur.turnDiffs, diffs, meta, options);
    runtimeV3MetaByFlow.set(key, {
      ...meta,
      turnDiffByTurnId: merged.turnDiffByTurnId,
    });
    if (!merged.changed) return cur;
    return {
      ...cur,
      turnDiffs: merged.turnDiffs,
    };
  });
}

/**
 * 直接消费单条 Phase 3A 原生状态流式增量（`context_usage` / `turn_diff` / `compaction_status`）。
 * 返回 `true` 表示已接纳并推进快照；非法载荷或被更旧时间戳拒绝时返回 `false`。
 */
export function storeApplyRuntimeV3Delta(
  sessionKey: string,
  delta: AgentStreamDeltaPayload
): boolean {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return false;
  const parsed = parseRuntimeV3StreamDelta(delta);
  if (!parsed) return false;
  let applied = false;
  updateSnapshot(key, (cur) => {
    const meta = getOrCreateRuntimeV3Meta(key);
    const res = applyRuntimeV3DeltaToSlice(extractRuntimeV3Slice(cur), meta, parsed);
    runtimeV3MetaByFlow.set(key, res.meta);
    if (!res.changed) return cur;
    applied = true;
    return {
      ...cur,
      ...res.slice,
    };
  });
  return applied;
}

export function setQueuedMessages(
  flowId: string,
  updater:
    | QueuedFollowupItem[]
    | ((prev: QueuedFollowupItem[]) => QueuedFollowupItem[])
): void {
  const key = normalizeSessionKey(flowId);
  if (!key) return;
  const isDirectReplace = typeof updater !== "function";
  // 仅直接数组覆盖时才提前标记已加载；函数式增量更新必须先完成持久化队列懒加载，防止丢失重启前的旧草稿
  if (isDirectReplace) {
    hydratedQueueKeys.add(key);
  }
  // 直接数组覆写（含冷启动传空数组清空）必须强制同步 localStorage，避免内存态本就为空时遗留旧持久化草稿
  let persistedNext: QueuedFollowupItem[] | null = isDirectReplace ? updater : null;
  updateSnapshot(key, (cur) => {
    const next = typeof updater === "function" ? updater(cur.queuedMessages) : updater;
    if (next === cur.queuedMessages) return cur;
    if (next.length === 0 && cur.queuedMessages.length === 0) return cur;
    const normalizedNext = next.length === 0 ? EMPTY_QUEUED : next;
    persistedNext = normalizedNext;
    return {
      ...cur,
      queuedMessages: normalizedNext,
    };
  });
  if (persistedNext !== null) {
    if (persistedNext.length === 0) {
      clearPersistedQueue(key);
    } else {
      savePersistedQueue(key, persistedNext);
    }
  }
}

/** 显式设置指定会话的待发队列暂停态（按会话隔离，切走会话后依然保留）。 */
export function storeSetQueueHeld(sessionKey: string, held: boolean): void {
  updateSnapshot(sessionKey, (cur) => (cur.queueHeld === held ? cur : { ...cur, queueHeld: held }));
}

/** 将队列中指定条目上移、下移或移至指定索引，并自动同步持久化存储。 */
export function storeReorderQueuedMessage(
  sessionKey: string,
  id: string,
  direction: "up" | "down" | number
): void {
  const targetId = id.trim();
  if (!targetId) return;
  setQueuedMessages(sessionKey, (prev) => {
    const fromIdx = prev.findIndex((item) => item.id === targetId);
    if (fromIdx === -1) return prev;
    let toIdx = fromIdx;
    if (direction === "up") {
      toIdx = fromIdx - 1;
    } else if (direction === "down") {
      toIdx = fromIdx + 1;
    } else if (typeof direction === "number" && Number.isFinite(direction)) {
      toIdx = Math.max(0, Math.min(prev.length - 1, Math.floor(direction)));
    }
    if (toIdx < 0 || toIdx >= prev.length || toIdx === fromIdx) {
      return prev;
    }
    const next = [...prev];
    const [moved] = next.splice(fromIdx, 1);
    next.splice(toIdx, 0, moved);
    return next;
  });
}

/** 行内编辑更新指定排队消息的文本或附件，并自动同步持久化存储；若更新后完全为空则自动移除。 */
export function storeUpdateQueuedMessage(
  sessionKey: string,
  id: string,
  patch: string | { text?: string; attachments?: ChatAttachment[] }
): void {
  const targetId = id.trim();
  if (!targetId) return;
  setQueuedMessages(sessionKey, (prev) => {
    const idx = prev.findIndex((item) => item.id === targetId);
    if (idx === -1) return prev;
    const cur = prev[idx];
    const nextText =
      typeof patch === "string" ? patch : patch.text !== undefined ? patch.text : cur.text;
    const nextAttachments =
      typeof patch === "string"
        ? cur.attachments
        : patch.attachments !== undefined
          ? patch.attachments
          : cur.attachments;
    if (nextText === cur.text && nextAttachments === cur.attachments) {
      return prev;
    }
    if (!nextText.trim() && nextAttachments.length === 0) {
      return prev.filter((item) => item.id !== targetId);
    }
    const next = [...prev];
    next[idx] = {
      ...cur,
      text: nextText,
      attachments: nextAttachments,
    };
    return next;
  });
}

/** 清空指定会话的全部待发队列、解除 `queueHeld` 暂停态并删除持久化存储记录。 */
export function storeClearQueuedMessages(sessionKey: string): void {
  const key = normalizeSessionKey(sessionKey);
  if (!key) return;
  hydratedQueueKeys.add(key);
  updateSnapshot(key, (cur) => {
    if (cur.queuedMessages.length === 0 && !cur.queueHeld) return cur;
    return {
      ...cur,
      queuedMessages: EMPTY_QUEUED,
      queueHeld: false,
    };
  });
  clearPersistedQueue(key);
}

/** 缓存最新已落盘消息；若乐观用户消息对应的真实记录已到达，则自动清除乐观消息。 */
export function setCachedMessages(flowId: string, messages: TranscriptItemRecord[]): void {
  updateSnapshot(flowId, (cur) => {
    let nextOptimistic = cur.optimisticHuman;
    if (nextOptimistic) {
      const arrived = messages.some(
        (m) => m.role === "human" && m.id > nextOptimistic!.anchorId
      );
      if (arrived) {
        nextOptimistic = null;
      }
    }
    if (
      cur.cachedMessages === messages &&
      cur.messagesLoaded &&
      nextOptimistic === cur.optimisticHuman
    ) {
      return cur;
    }
    return {
      ...cur,
      cachedMessages: messages,
      messagesLoaded: true,
      optimisticHuman: nextOptimistic,
    };
  });
}

function isSameRuntimeSelection(
  a: FlowRuntimeSelection | null,
  b: FlowRuntimeSelection | null
): boolean {
  if (a === b) return true;
  if (!a || !b) return false;
  return a.runtimeId === b.runtimeId && a.modelId === b.modelId && a.effort === b.effort;
}

/** 写入指定会话选择的运行时、模型与思考等级（按 `flowId` 隔离）。 */
export function setRuntimeSelection(
  flowId: string,
  selection: FlowRuntimeSelection | null
): void {
  updateSnapshot(flowId, (cur) =>
    isSameRuntimeSelection(cur.runtimeSelection, selection)
      ? cur
      : { ...cur, runtimeSelection: selection }
  );
}

function parseInputsRuntimePreference(inputsJson?: string | null): {
  runtimeId: string | null;
  modelId: string | null;
} {
  if (!inputsJson) return { runtimeId: null, modelId: null };
  try {
    const parsed = JSON.parse(inputsJson) as Record<string, unknown>;
    return {
      runtimeId:
        typeof parsed.runtime_id === "string" && parsed.runtime_id
          ? parsed.runtime_id
          : null,
      modelId:
        typeof parsed.model_id === "string" && parsed.model_id
          ? parsed.model_id
          : null,
    };
  } catch {
    return { runtimeId: null, modelId: null };
  }
}

/** 从历史消息恢复运行时与模型（优先最近一条带 runtime_id 的用户消息，其次助手消息）。 */
export function resolveRuntimeSelectionFromMessages(
  messages: TranscriptItemRecord[],
  runtimeConfigs: RuntimeView[]
): FlowRuntimeSelection | null {
  if (runtimeConfigs.length === 0 || messages.length === 0) return null;
  const lastHuman = [...messages].reverse().find((m) => m.role === "human" && m.runtime_id);
  const lastSource =
    lastHuman ?? [...messages].reverse().find((m) => m.role === "assistant" && m.runtime_id);
  if (!lastSource?.runtime_id) return null;
  const rt = runtimeConfigs.find((r) => r.runtime_id === lastSource.runtime_id);
  if (!rt || !rt.enabled) return null;
  const models = rt.scan?.models ?? [];
  const modelId =
    lastSource.model_id ??
    rt.default_model ??
    models.find((m) => m.is_default)?.id ??
    models[0]?.id ??
    "";
  const modelObj = models.find((m) => m.id === modelId);
  const effort = rt.default_reasoning_effort ?? modelObj?.default_reasoning_effort ?? "";
  return {
    runtimeId: rt.runtime_id,
    modelId,
    effort,
  };
}

/** 选择默认可用的运行时与模型，若创建会话时指定了偏好且仍启用则优先沿用。 */
export function pickDefaultRuntimeSelection(
  runtimeConfigs: RuntimeView[],
  options?: {
    preferredRuntimeId?: string | null;
    preferredModelId?: string | null;
    preferCodexOrClaude?: boolean;
  }
): FlowRuntimeSelection | null {
  const enabledConfigs = runtimeConfigs.filter((r) => r.enabled);
  if (enabledConfigs.length === 0) return null;

  const fallbackRt =
    (options?.preferCodexOrClaude
      ? enabledConfigs.find(
          (r) =>
            r.status === "ready" &&
            (r.runtime_id === "claude-code" || r.runtime_id === "codex") &&
            (r.scan?.models.length ?? 0) > 0
        )
      : undefined) ??
    enabledConfigs.find((r) => r.status === "ready" && (r.scan?.models.length ?? 0) > 0) ??
    enabledConfigs.find((r) => r.status === "ready") ??
    enabledConfigs.find((r) => (r.scan?.models.length ?? 0) > 0) ??
    enabledConfigs[0];

  const target = options?.preferredRuntimeId
    ? enabledConfigs.find((r) => r.runtime_id === options.preferredRuntimeId) ?? fallbackRt
    : fallbackRt;
  if (!target) return null;

  const models = target.scan?.models ?? [];
  const usedPreferredRt =
    Boolean(options?.preferredRuntimeId) && target.runtime_id === options?.preferredRuntimeId;
  const modelId =
    (usedPreferredRt ? options?.preferredModelId : null) ??
    target.default_model ??
    models.find((m) => m.is_default)?.id ??
    models[0]?.id ??
    "";
  const modelObj = models.find((m) => m.id === modelId);
  const effort = target.default_reasoning_effort ?? modelObj?.default_reasoning_effort ?? "";
  return {
    runtimeId: target.runtime_id,
    modelId,
    effort,
  };
}

/**
 * 纯函数解析当前会话应当展示和使用的运行时/模型/思考等级。
 * 优先级：已存储的会话选择（且仍启用） > 历史消息记录 > inputs_json 偏好 > 默认可用运行时。
 */
export function resolveEffectiveRuntimeSelection(params: {
  stored: FlowRuntimeSelection | null;
  messages: TranscriptItemRecord[];
  messagesLoaded: boolean;
  runtimeConfigs: RuntimeView[];
  inputsJson?: string | null;
  preferCodexOrClaude?: boolean;
}): { selection: FlowRuntimeSelection | null; shouldPersist: boolean } {
  const {
    stored,
    messages,
    messagesLoaded,
    runtimeConfigs,
    inputsJson,
    preferCodexOrClaude = false,
  } = params;

  if (runtimeConfigs.length === 0) {
    return { selection: stored, shouldPersist: false };
  }

  const enabledConfigs = runtimeConfigs.filter((r) => r.enabled);
  if (enabledConfigs.length === 0) {
    return { selection: null, shouldPersist: false };
  }

  if (stored && enabledConfigs.some((r) => r.runtime_id === stored.runtimeId)) {
    return { selection: stored, shouldPersist: false };
  }

  // 已存储的运行时被临时禁用时，仅回退展示与发送，不覆写原会话记录以便重新启用后恢复
  if (stored) {
    const fallback = pickDefaultRuntimeSelection(runtimeConfigs, { preferCodexOrClaude });
    return { selection: fallback, shouldPersist: false };
  }

  const fromHistory = resolveRuntimeSelectionFromMessages(messages, runtimeConfigs);
  if (fromHistory) {
    return { selection: fromHistory, shouldPersist: true };
  }

  // 历史消息尚未加载完成前不抢先锁定默认运行时，避免覆盖会话原本使用的运行时
  if (!messagesLoaded) {
    return { selection: null, shouldPersist: false };
  }

  const preferred = parseInputsRuntimePreference(inputsJson);
  const fromDefault = pickDefaultRuntimeSelection(runtimeConfigs, {
    preferredRuntimeId: preferred.runtimeId,
    preferredModelId: preferred.modelId,
    preferCodexOrClaude,
  });
  return { selection: fromDefault, shouldPersist: Boolean(fromDefault) };
}

/** React Hook：订阅并持久化指定会话的运行时、模型与思考等级选择。 */
export function useFlowRuntimeSelection(params: {
  flowId: string;
  runtimeConfigs: RuntimeView[];
  messages: TranscriptItemRecord[];
  messagesLoaded: boolean;
  inputsJson?: string | null;
  preferCodexOrClaude?: boolean;
}) {
  const {
    flowId,
    runtimeConfigs,
    messages,
    messagesLoaded,
    inputsJson,
    preferCodexOrClaude = false,
  } = params;
  const sessionSnap = useFlowSession(flowId);
  const stored = sessionSnap.runtimeSelection;

  const resolved = useMemo(
    () =>
      resolveEffectiveRuntimeSelection({
        stored,
        messages,
        messagesLoaded,
        runtimeConfigs,
        inputsJson,
        preferCodexOrClaude,
      }),
    [stored, messages, messagesLoaded, runtimeConfigs, inputsJson, preferCodexOrClaude]
  );

  useEffect(() => {
    if (resolved.shouldPersist && resolved.selection) {
      setRuntimeSelection(flowId, resolved.selection);
    }
  }, [flowId, resolved.shouldPersist, resolved.selection]);

  const effective = resolved.selection;
  const runtimeChoice = effective?.runtimeId ?? "";
  const modelChoice = effective?.modelId ?? "";
  const effortChoice = effective?.effort ?? "";

  const selectModel = useCallback(
    (rtId: string, mId: string, defEffort?: string) => {
      setRuntimeSelection(flowId, {
        runtimeId: rtId,
        modelId: mId,
        effort: defEffort ?? "",
      });
    },
    [flowId]
  );

  const selectEffort = useCallback(
    (effort: string) => {
      const cur = getFlowSessionSnapshot(flowId).runtimeSelection;
      const runtimeId = cur?.runtimeId || runtimeChoice;
      const modelId = cur?.modelId || modelChoice;
      if (!runtimeId) return;
      setRuntimeSelection(flowId, { runtimeId, modelId, effort });
    },
    [flowId, runtimeChoice, modelChoice]
  );

  return {
    runtimeChoice,
    modelChoice,
    effortChoice,
    selectModel,
    selectEffort,
  };
}

/** 拆分并归一化草稿键，使裸键与 `local::` 复合键（含 `plain:` / `flow:` / `bot:` 前缀）映射到同一键名。 */
function resolveDraftKey(draftKey: string): {
  normalized: string;
  legacyBare: string | null;
} {
  if (!draftKey) return { normalized: "", legacyBare: null };
  let prefix = "";
  let body = draftKey;
  if (draftKey.startsWith("plain:")) {
    prefix = "plain:";
    body = draftKey.slice("plain:".length);
  } else if (draftKey.startsWith("flow:")) {
    prefix = "flow:";
    body = draftKey.slice("flow:".length);
  } else if (draftKey.startsWith("bot:")) {
    prefix = "bot:";
    body = draftKey.slice("bot:".length);
  }
  if (!body) return { normalized: "", legacyBare: null };
  const normalizedBody = normalizeSessionKey(body);
  const parsed = parseFlowSessionKey(normalizedBody);
  const legacyBare =
    parsed.hostId === LOCAL_HOST_ID && parsed.flowId ? `${prefix}${parsed.flowId}` : null;
  return {
    normalized: `${prefix}${normalizedBody}`,
    legacyBare,
  };
}

/** 读取指定 draftKey 或复合会话键的草稿（兼容裸键与 `local::` 复合键互通）。 */
export function getDraft(draftKey: string): FlowDraftState {
  if (!draftKey) return EMPTY_DRAFT;
  const { normalized, legacyBare } = resolveDraftKey(draftKey);
  if (!normalized) return EMPTY_DRAFT;
  return (
    draftsByKey.get(normalized) ??
    draftsByKey.get(draftKey) ??
    (legacyBare ? draftsByKey.get(legacyBare) : undefined) ??
    sessions.get(normalized)?.draft ??
    sessions.get(draftKey)?.draft ??
    EMPTY_DRAFT
  );
}

/** 写入指定 draftKey 的草稿；若文本与附件均为空则自动清理，并同步消除历史裸键僵尸草稿。 */
export function setDraft(draftKey: string, draft: FlowDraftState): void {
  if (!draftKey) return;
  if (!draft.text && draft.attachments.length === 0) {
    clearDraft(draftKey);
    return;
  }
  const { normalized, legacyBare } = resolveDraftKey(draftKey);
  if (!normalized) return;
  draftsByKey.set(normalized, draft);
  if (draftKey !== normalized) {
    draftsByKey.delete(draftKey);
  }
  if (legacyBare && legacyBare !== normalized) {
    draftsByKey.delete(legacyBare);
  }
  if (sessions.has(normalized)) {
    updateSnapshot(normalized, (cur) => ({ ...cur, draft }));
  } else if (draftKey !== normalized && sessions.has(draftKey)) {
    updateSnapshot(draftKey, (cur) => ({ ...cur, draft }));
  }
}

/** 清空指定 draftKey 的草稿（同步清理归一化键与本机历史裸键，杜绝僵尸草稿）。 */
export function clearDraft(draftKey: string): void {
  if (!draftKey) return;
  const { normalized, legacyBare } = resolveDraftKey(draftKey);
  if (!normalized) return;
  draftsByKey.delete(normalized);
  draftsByKey.delete(draftKey);
  if (legacyBare) {
    draftsByKey.delete(legacyBare);
  }
  if (sessions.has(normalized)) {
    updateSnapshot(normalized, (cur) => (cur.draft === EMPTY_DRAFT ? cur : { ...cur, draft: EMPTY_DRAFT }));
  }
  if (draftKey !== normalized && sessions.has(draftKey)) {
    updateSnapshot(draftKey, (cur) => (cur.draft === EMPTY_DRAFT ? cur : { ...cur, draft: EMPTY_DRAFT }));
  }
}

/** 删除会话时彻底释放实时态缓存与草稿附件预览 URL（同时兼容复合键与存量裸键）。 */
export function clearFlowSession(sessionKey: string): void {
  if (!sessionKey) return;
  const resolved = normalizeSessionKey(sessionKey);
  const parsed = parseFlowSessionKey(resolved);
  const existing = sessions.get(resolved);
  if (existing) {
    revokeDraftPreviewUrls(existing.draft);
    sessions.delete(resolved);
  }
  const draftCandidates = new Set<string>([
    sessionKey,
    resolved,
    `plain:${sessionKey}`,
    `flow:${sessionKey}`,
    `plain:${resolved}`,
    `flow:${resolved}`,
  ]);
  // 仅本机复合键兼容清理旧版不带 hostId 前缀的草稿键，避免误删远端同名 flowId 草稿
  if (parsed.hostId === LOCAL_HOST_ID && parsed.flowId) {
    draftCandidates.add(parsed.flowId);
    draftCandidates.add(`plain:${parsed.flowId}`);
    draftCandidates.add(`flow:${parsed.flowId}`);
  }
  for (const key of draftCandidates) {
    const draft = draftsByKey.get(key);
    if (draft) {
      revokeDraftPreviewUrls(draft);
      draftsByKey.delete(key);
    }
  }
  clearNativeSubagentStreamsForFlow(resolved);
  runtimeV3MetaByFlow.delete(resolved);
  hydratedQueueKeys.delete(resolved);
  clearPersistedQueue(resolved);
  notifyFlow(resolved);
}

/** 仅用于单元测试：清空全部内存缓存状态与订阅者（保留外部 localStorage 以便验证持久化往返）。 */
export function resetFlowSessionStoreForTests(): void {
  sessions.clear();
  draftsByKey.clear();
  listenersByFlow.clear();
  runtimeV3MetaByFlow.clear();
  hydratedQueueKeys.clear();
  nativeSubagentStreams.clear();
  nativeSubagentListeners.clear();
  nativeSubagentOrphanResults.clear();
  liveRuntimeCommands.clear();
  liveRuntimeCommandsListeners.clear();
}

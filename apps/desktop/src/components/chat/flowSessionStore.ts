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
import { LOCAL_HOST_ID, type RuntimeView, type TranscriptItemRecord } from "../../types";
import type {
  AgentStreamDeltaPayload,
  ChatAttachment,
  LiveStreamingTurn,
  QueuedFollowupItem,
} from "./chatTypes";
import {
  applyDeltaBatchToLiveTurn,
  applyOrchestratorDeltaBatch,
  isOrchestratorDelta,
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
  optimisticHuman: OptimisticHumanEntry | null;
  sending: boolean;
  busy: boolean;
  queuedMessages: QueuedFollowupItem[];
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
const EMPTY_QUEUED: QueuedFollowupItem[] = Object.freeze([]) as unknown as QueuedFollowupItem[];
const EMPTY_MESSAGES: TranscriptItemRecord[] = Object.freeze(
  []
) as unknown as TranscriptItemRecord[];

/** 未初始化会话共享的只读空快照，确保 `useSyncExternalStore` 引用稳定。 */
export const EMPTY_FLOW_SESSION_SNAPSHOT: FlowSessionSnapshot = Object.freeze({
  orchestratorLiveTurn: null,
  subagentLiveTurns: EMPTY_SUBAGENT_TURNS,
  optimisticHuman: null,
  sending: false,
  busy: false,
  queuedMessages: EMPTY_QUEUED,
  cachedMessages: EMPTY_MESSAGES,
  messagesLoaded: false,
  runtimeSelection: null,
  draft: EMPTY_DRAFT,
});

const sessions = new Map<string, FlowSessionSnapshot>();
const listenersByFlow = new Map<string, Set<() => void>>();
const draftsByKey = new Map<string, FlowDraftState>();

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

function getOrCreateSnapshot(sessionKey: string): FlowSessionSnapshot {
  const key = normalizeSessionKey(sessionKey);
  return sessions.get(key) ?? EMPTY_FLOW_SESSION_SNAPSHOT;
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
  return sessions.get(key) ?? EMPTY_FLOW_SESSION_SNAPSHOT;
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

/**
 * 批量合入来自全局 `zeroflow://agent-delta` 或 `zeroflow://host-event` 的流式事件，
 * 按复合键 `${hostId}::${flow_id}` 独立归约，彻底隔离多台主机同名 flowId。
 */
export function ingestAgentDeltaBatch(
  batch: AgentStreamDeltaPayload[],
  hostId: string = LOCAL_HOST_ID
): void {
  if (batch.length === 0) return;
  const bySessionKey = new Map<string, AgentStreamDeltaPayload[]>();
  for (const d of batch) {
    if (!d.flow_id) continue;
    // 严格信任信封声明的 hostId，绝不解析或信任 d.flow_id 内部可能携带的 "::"
    const key = makeFlowSessionKey(hostId, d.flow_id);
    const list = bySessionKey.get(key);
    if (list) {
      list.push(d);
    } else {
      bySessionKey.set(key, [d]);
    }
  }

  for (const [sessionKey, flowBatch] of bySessionKey.entries()) {
    const orchBatch = flowBatch.filter(isOrchestratorDelta);
    const subBatch = flowBatch.filter((d) => !isOrchestratorDelta(d));

    updateSnapshot(sessionKey, (cur) => {
      let nextOrch = cur.orchestratorLiveTurn;
      let nextSub = cur.subagentLiveTurns;

      if (orchBatch.length > 0) {
        const allowCreate = cur.sending || cur.busy;
        nextOrch = applyOrchestratorDeltaBatch(cur.orchestratorLiveTurn, orchBatch, allowCreate);
      }
      if (subBatch.length > 0) {
        nextSub = applySubagentDeltaBatchToMap(cur.subagentLiveTurns, subBatch);
      }

      if (nextOrch === cur.orchestratorLiveTurn && nextSub === cur.subagentLiveTurns) {
        return cur;
      }
      return {
        ...cur,
        orchestratorLiveTurn: nextOrch,
        subagentLiveTurns: nextSub,
      };
    });
  }
}

export function setFlowSending(flowId: string, sending: boolean): void {
  updateSnapshot(flowId, (cur) => (cur.sending === sending ? cur : { ...cur, sending }));
}

export function setFlowBusy(flowId: string, busy: boolean): void {
  updateSnapshot(flowId, (cur) => (cur.busy === busy ? cur : { ...cur, busy }));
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

export function setQueuedMessages(
  flowId: string,
  updater:
    | QueuedFollowupItem[]
    | ((prev: QueuedFollowupItem[]) => QueuedFollowupItem[])
): void {
  updateSnapshot(flowId, (cur) => {
    const next = typeof updater === "function" ? updater(cur.queuedMessages) : updater;
    if (next === cur.queuedMessages) return cur;
    if (next.length === 0 && cur.queuedMessages.length === 0) return cur;
    return {
      ...cur,
      queuedMessages: next.length === 0 ? EMPTY_QUEUED : next,
    };
  });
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
  notifyFlow(resolved);
}

/** 仅用于单元测试：清空全部缓存状态与订阅者。 */
export function resetFlowSessionStoreForTests(): void {
  sessions.clear();
  draftsByKey.clear();
  listenersByFlow.clear();
}

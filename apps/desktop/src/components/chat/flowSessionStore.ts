/**
 * 全局会话实时态外部存储（按 `flowId` 严格隔离）。
 *
 * 解决切换普通对话 / 工作流会话时组件卸载导致进行中的流式内容、乐观消息、
 * 排队消息、已加载记录与输入草稿丢失的问题；同时配合 React 19
 * `useSyncExternalStore` 提供稳定的快照引用，避免多余重渲染。
 */

import { useCallback, useSyncExternalStore } from "react";
import type { TranscriptItemRecord } from "../../types";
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

export interface FlowSessionSnapshot {
  orchestratorLiveTurn: LiveStreamingTurn | null;
  subagentLiveTurns: Record<string, LiveStreamingTurn>;
  optimisticHuman: OptimisticHumanEntry | null;
  sending: boolean;
  busy: boolean;
  queuedMessages: QueuedFollowupItem[];
  cachedMessages: TranscriptItemRecord[];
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
  draft: EMPTY_DRAFT,
});

const sessions = new Map<string, FlowSessionSnapshot>();
const listenersByFlow = new Map<string, Set<() => void>>();
const draftsByKey = new Map<string, FlowDraftState>();

function notifyFlow(flowId: string): void {
  const set = listenersByFlow.get(flowId);
  if (!set || set.size === 0) return;
  for (const listener of set) {
    listener();
  }
}

function getOrCreateSnapshot(flowId: string): FlowSessionSnapshot {
  return sessions.get(flowId) ?? EMPTY_FLOW_SESSION_SNAPSHOT;
}

function updateSnapshot(
  flowId: string,
  updater: (cur: FlowSessionSnapshot) => FlowSessionSnapshot
): void {
  if (!flowId) return;
  const prev = getOrCreateSnapshot(flowId);
  const next = updater(prev);
  if (next === prev) return;
  sessions.set(flowId, next);
  notifyFlow(flowId);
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

/** 订阅指定会话的实时态变更。 */
export function subscribeFlowSession(flowId: string, listener: () => void): () => void {
  if (!flowId) return () => {};
  let set = listenersByFlow.get(flowId);
  if (!set) {
    set = new Set();
    listenersByFlow.set(flowId, set);
  }
  set.add(listener);
  return () => {
    const cur = listenersByFlow.get(flowId);
    if (!cur) return;
    cur.delete(listener);
    if (cur.size === 0) {
      listenersByFlow.delete(flowId);
    }
  };
}

/** 获取指定会话的稳定快照引用。 */
export function getFlowSessionSnapshot(flowId: string): FlowSessionSnapshot {
  if (!flowId) return EMPTY_FLOW_SESSION_SNAPSHOT;
  return sessions.get(flowId) ?? EMPTY_FLOW_SESSION_SNAPSHOT;
}

/** React Hook：订阅指定会话的实时态快照。 */
export function useFlowSession(flowId: string): FlowSessionSnapshot {
  const subscribe = useCallback(
    (onStoreChange: () => void) => subscribeFlowSession(flowId, onStoreChange),
    [flowId]
  );
  const getSnapshot = useCallback(() => getFlowSessionSnapshot(flowId), [flowId]);
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

/** 批量合入来自全局 `zeroflow://agent-delta` 的流式事件，按 `flow_id` 独立归约。 */
export function ingestAgentDeltaBatch(batch: AgentStreamDeltaPayload[]): void {
  if (batch.length === 0) return;
  const byFlow = new Map<string, AgentStreamDeltaPayload[]>();
  for (const d of batch) {
    if (!d.flow_id) continue;
    const list = byFlow.get(d.flow_id);
    if (list) {
      list.push(d);
    } else {
      byFlow.set(d.flow_id, [d]);
    }
  }

  for (const [flowId, flowBatch] of byFlow.entries()) {
    const orchBatch = flowBatch.filter(isOrchestratorDelta);
    const subBatch = flowBatch.filter((d) => !isOrchestratorDelta(d));

    updateSnapshot(flowId, (cur) => {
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
    if (cur.cachedMessages === messages && nextOptimistic === cur.optimisticHuman) {
      return cur;
    }
    return {
      ...cur,
      cachedMessages: messages,
      optimisticHuman: nextOptimistic,
    };
  });
}

/** 读取指定 draftKey 或 flowId 的草稿。 */
export function getDraft(draftKey: string): FlowDraftState {
  if (!draftKey) return EMPTY_DRAFT;
  return draftsByKey.get(draftKey) ?? sessions.get(draftKey)?.draft ?? EMPTY_DRAFT;
}

/** 写入指定 draftKey 的草稿；若文本与附件均为空则自动清理。 */
export function setDraft(draftKey: string, draft: FlowDraftState): void {
  if (!draftKey) return;
  if (!draft.text && draft.attachments.length === 0) {
    clearDraft(draftKey);
    return;
  }
  draftsByKey.set(draftKey, draft);
  if (sessions.has(draftKey)) {
    updateSnapshot(draftKey, (cur) => ({ ...cur, draft }));
  }
}

/** 清空指定 draftKey 的草稿。 */
export function clearDraft(draftKey: string): void {
  if (!draftKey) return;
  draftsByKey.delete(draftKey);
  if (sessions.has(draftKey)) {
    updateSnapshot(draftKey, (cur) => (cur.draft === EMPTY_DRAFT ? cur : { ...cur, draft: EMPTY_DRAFT }));
  }
}

/** 删除会话时彻底释放实时态缓存与草稿附件预览 URL。 */
export function clearFlowSession(flowId: string): void {
  if (!flowId) return;
  const existing = sessions.get(flowId);
  if (existing) {
    revokeDraftPreviewUrls(existing.draft);
    sessions.delete(flowId);
  }
  for (const key of [flowId, `plain:${flowId}`, `flow:${flowId}`]) {
    const draft = draftsByKey.get(key);
    if (draft) {
      revokeDraftPreviewUrls(draft);
      draftsByKey.delete(key);
    }
  }
  notifyFlow(flowId);
}

/** 仅用于单元测试：清空全部缓存状态与订阅者。 */
export function resetFlowSessionStoreForTests(): void {
  sessions.clear();
  draftsByKey.clear();
  listenersByFlow.clear();
}

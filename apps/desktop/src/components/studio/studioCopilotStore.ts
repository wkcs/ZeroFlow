/**
 * 编排工坊智能体助手（Studio Copilot）多会话全局状态存储。
 *
 * 设计原则：
 * 1. 物理工作目录保留在 `$ZEROFLOW_HOME/studio_workspace/sessions/<session_id>/` 隔离区；
 * 2. 逻辑上通过 `workflow_id`（不含 `@version`）与画布工作流绑定，切换画布自动切换会话；
 * 3. 多会话 bucket 严格隔离 `messages` / `liveTurn` / `queuedMessages` / `proposal` / `pendingApprovals`，
 *    A 在后台运行期间切到 B 继续对话或查看历史绝不串线；
 * 4. 配合 React 19 `useSyncExternalStore` 提供引用稳定的快照。
 */

import { useSyncExternalStore } from "react";
import { api } from "../../api";
import type {
  ApprovalRecord,
  ApprovalVerdict,
  RuntimeView,
  StudioCopilotActiveTurnSnapshot,
  StudioCopilotApprovalEventPayload,
  StudioCopilotAttachment,
  StudioCopilotDeltaPayload,
  StudioCopilotHistoryRecord,
  StudioCopilotSessionSnapshot,
  StudioCopilotSessionSummary,
  TranscriptItemRecord,
} from "../../types";
import {
  inferToolKind,
  type ChatAttachment,
  type LiveStreamingTurn,
  type QueuedFollowupItem,
  type ToolCallItem,
} from "../chat/chatTypes";
import { toast } from "../ui";

const SESSION_ID_STORAGE_KEY = "zeroflow.studioCopilot.sessionId.v1";
const LAST_BY_WORKFLOW_STORAGE_KEY = "zeroflow.studioCopilot.lastByWorkflow.v1";
const DEFAULT_WORKSPACE_DIR = "~/.zeroflow/studio_workspace";

export interface CopilotProposal {
  id: number;
  seq?: number;
  proposedYaml: string;
  baseYaml: string | null;
  valid: boolean;
  error: string | null;
  changes: string[];
  warnings: string[];
  engineUsed: string;
  applied: boolean;
}

export interface StudioWorkflowContext {
  workflowId: string | null;
  workflowName: string;
  entryKey: string | null;
  isDraft: boolean;
}

interface StudioCopilotSessionBucket {
  sessionId: string;
  messages: TranscriptItemRecord[];
  liveTurn: LiveStreamingTurn | null;
  isBusy: boolean;
  queuedMessages: QueuedFollowupItem[];
  workspaceDir: string;
  proposal: CopilotProposal | null;
  proposalExpanded: boolean;
  showYamlPreview: boolean;
  hasUnreadProposal: boolean;
  pendingApprovals: ApprovalRecord[];
  meta: StudioCopilotSessionSummary | null;
  hydrated: boolean;
}

export interface StudioCopilotSnapshot {
  sessionId: string;
  open: boolean;
  expanded: boolean;
  drawerView: "chat" | "history";
  historyScope: "workflow" | "all";
  historyLoading: boolean;
  summaries: StudioCopilotSessionSummary[];
  activeMeta: StudioCopilotSessionSummary | null;
  currentWorkflow: StudioWorkflowContext;
  messages: TranscriptItemRecord[];
  liveTurn: LiveStreamingTurn | null;
  isBusy: boolean;
  anyBusy: boolean;
  otherBusyCount: number;
  queuedMessages: QueuedFollowupItem[];
  workspaceDir: string;
  proposal: CopilotProposal | null;
  proposalExpanded: boolean;
  showYamlPreview: boolean;
  hasUnreadProposal: boolean;
  anyUnreadProposal: boolean;
  pendingApprovals: ApprovalRecord[];
  anyPendingApprovals: boolean;
  selectedRuntimeId: string;
  selectedModelId: string;
  selectedEffort: string;
  hydrated: boolean;
}

const EMPTY_WORKFLOW_CTX: StudioWorkflowContext = {
  workflowId: null,
  workflowName: "",
  entryKey: null,
  isDraft: false,
};

function readStorageItem(key: string): string | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    const raw = window.localStorage.getItem(key);
    return raw && raw.trim() ? raw.trim() : null;
  } catch {
    return null;
  }
}

function writeStorageItem(key: string, value: string): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.setItem(key, value);
  } catch {
    // 忽略本地存储配额或隐私模式异常
  }
}

function removeStorageItem(key: string): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.removeItem(key);
  } catch {
    // 忽略存储异常
  }
}

function readLastSessionByWorkflow(): Record<string, string> {
  const raw = readStorageItem(LAST_BY_WORKFLOW_STORAGE_KEY);
  if (!raw) return {};
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object") return {};
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
      if (k.trim() && typeof v === "string" && v.trim()) {
        out[k.trim()] = v.trim();
      }
    }
    return out;
  } catch {
    return {};
  }
}

function persistLastSessionByWorkflow(map: Record<string, string>): void {
  writeStorageItem(LAST_BY_WORKFLOW_STORAGE_KEY, JSON.stringify(map));
}

function persistSessionId(sessionId: string): void {
  writeStorageItem(SESSION_ID_STORAGE_KEY, sessionId);
}

function generateSessionId(prevSessionId?: string): string {
  const base = `studio-${Date.now().toString(36)}`;
  if (prevSessionId && base === prevSessionId) {
    return `${base}-${Math.random().toString(36).slice(2, 6)}`;
  }
  return base;
}

function notifyWarn(message: string): void {
  if (typeof window !== "undefined") {
    toast.warn(message);
  }
}

function notifyInfo(message: string): void {
  if (typeof window !== "undefined") {
    toast.info(message);
  }
}

function deriveLocalTitle(raw: string): string {
  const firstLine = raw
    .split(/\r?\n/)
    .map((s) => s.trim())
    .find(Boolean) ?? "";
  if (!firstLine) return "新对话";
  return firstLine.length <= 36 ? firstLine : `${firstLine.slice(0, 36)}…`;
}

function createEmptyBucket(sessionId: string): StudioCopilotSessionBucket {
  return {
    sessionId,
    messages: [],
    liveTurn: null,
    isBusy: false,
    queuedMessages: [],
    workspaceDir: DEFAULT_WORKSPACE_DIR,
    proposal: null,
    proposalExpanded: false,
    showYamlPreview: false,
    hasUnreadProposal: false,
    pendingApprovals: [],
    meta: null,
    hydrated: false,
  };
}

function sortSummaries(list: StudioCopilotSessionSummary[]): StudioCopilotSessionSummary[] {
  return [...list].sort((a, b) => {
    if (a.busy !== b.busy) return a.busy ? -1 : 1;
    const tCmp = b.updated_at.localeCompare(a.updated_at);
    if (tCmp !== 0) return tCmp;
    return a.session_id.localeCompare(b.session_id);
  });
}

// ===== 模块级状态 =====
let activeSessionId: string = readStorageItem(SESSION_ID_STORAGE_KEY) ?? generateSessionId();
const buckets = new Map<string, StudioCopilotSessionBucket>();
buckets.set(activeSessionId, createEmptyBucket(activeSessionId));

let openState = false;
let expandedState = false;
let drawerViewState: "chat" | "history" = "chat";
let historyScopeState: "workflow" | "all" = "workflow";
let historyLoadingState = false;
let summariesState: StudioCopilotSessionSummary[] = [];
let currentWorkflowState: StudioWorkflowContext = { ...EMPTY_WORKFLOW_CTX };
let lastSessionByWorkflow: Record<string, string> = readLastSessionByWorkflow();
let selectedRuntimeId = "";
let selectedModelId = "";
let selectedEffort = "";
let globalHydrated = false;
let hasInitializedWorkflow = false;

const listeners = new Set<() => void>();
let nextMsgId = 1;
let turnSeq = 0;
const inFlightBySession = new Map<string, number>();
const hydrateSeqBySession = new Map<string, number>();
const interruptedBySession = new Set<string>();
let globalHydrateSeq = 0;
let studioPageVisible = false;
let latestCurrentYaml = "";

function getOrCreateBucket(sessionId: string): StudioCopilotSessionBucket {
  let b = buckets.get(sessionId);
  if (!b) {
    b = createEmptyBucket(sessionId);
    buckets.set(sessionId, b);
  }
  return b;
}

function updateBucket(
  sessionId: string,
  updater: (cur: StudioCopilotSessionBucket) => StudioCopilotSessionBucket
): void {
  const cur = getOrCreateBucket(sessionId);
  const next = updater(cur);
  if (next === cur) return;
  buckets.set(sessionId, next);
}

function buildSnapshot(): StudioCopilotSnapshot {
  const active = getOrCreateBucket(activeSessionId);
  const busyIds = new Set<string>();
  let anyUnreadProposal = false;
  let anyPendingApprovals = false;

  for (const b of buckets.values()) {
    if (b.isBusy) busyIds.add(b.sessionId);
    if (b.hasUnreadProposal) anyUnreadProposal = true;
    if (b.pendingApprovals.length > 0) anyPendingApprovals = true;
  }
  for (const s of summariesState) {
    if (s.busy) busyIds.add(s.session_id);
  }
  const otherBusyCount = Array.from(busyIds).filter((id) => id !== activeSessionId).length;
  const activeSummary =
    active.meta ?? summariesState.find((s) => s.session_id === activeSessionId) ?? null;

  return {
    sessionId: activeSessionId,
    open: openState,
    expanded: expandedState,
    drawerView: drawerViewState,
    historyScope: historyScopeState,
    historyLoading: historyLoadingState,
    summaries: summariesState,
    activeMeta: activeSummary,
    currentWorkflow: currentWorkflowState,
    messages: active.messages,
    liveTurn: active.liveTurn,
    isBusy: active.isBusy,
    anyBusy: busyIds.size > 0,
    otherBusyCount,
    queuedMessages: active.queuedMessages,
    workspaceDir: active.workspaceDir,
    proposal: active.proposal,
    proposalExpanded: active.proposalExpanded,
    showYamlPreview: active.showYamlPreview,
    hasUnreadProposal: active.hasUnreadProposal,
    anyUnreadProposal,
    pendingApprovals: active.pendingApprovals,
    anyPendingApprovals,
    selectedRuntimeId,
    selectedModelId,
    selectedEffort,
    hydrated: globalHydrated && active.hydrated,
  };
}

let cachedSnapshot: StudioCopilotSnapshot = buildSnapshot();

function commit(): void {
  cachedSnapshot = buildSnapshot();
  for (const listener of listeners) {
    listener();
  }
}

function upsertSummary(summary: StudioCopilotSessionSummary): void {
  const idx = summariesState.findIndex((s) => s.session_id === summary.session_id);
  if (idx >= 0) {
    const next = [...summariesState];
    next[idx] = summary;
    summariesState = sortSummaries(next);
  } else {
    summariesState = sortSummaries([summary, ...summariesState]);
  }
}

function recordLastSession(workflowId: string | null | undefined, sessionId: string): void {
  const cleanWf = workflowId?.trim();
  if (!cleanWf || !sessionId) return;
  if (lastSessionByWorkflow[cleanWf] === sessionId) return;
  lastSessionByWorkflow = { ...lastSessionByWorkflow, [cleanWf]: sessionId };
  persistLastSessionByWorkflow(lastSessionByWorkflow);
}

function isBucketFreshAndEmpty(b: StudioCopilotSessionBucket): boolean {
  return (
    !b.isBusy &&
    b.messages.length === 0 &&
    !b.liveTurn &&
    b.queuedMessages.length === 0 &&
    !b.proposal &&
    !b.meta &&
    !summariesState.some((s) => s.session_id === b.sessionId)
  );
}

/** 订阅编排助手状态变化。 */
export function subscribeStudioCopilot(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

/** 读取当前编排助手稳定快照引用。 */
export function getStudioCopilotSnapshot(): StudioCopilotSnapshot {
  return cachedSnapshot;
}

/** React Hook：订阅编排助手全局状态。 */
export function useStudioCopilot(): StudioCopilotSnapshot {
  return useSyncExternalStore(
    subscribeStudioCopilot,
    getStudioCopilotSnapshot,
    getStudioCopilotSnapshot
  );
}

/** 同步编排工坊页面当前是否可见（用于在离开页面期间标记未读结果/提案）。 */
export function setStudioCopilotPageVisible(visible: boolean): void {
  studioPageVisible = visible;
  const active = getOrCreateBucket(activeSessionId);
  if (visible && openState && active.hasUnreadProposal) {
    updateBucket(activeSessionId, (cur) => ({ ...cur, hasUnreadProposal: false }));
    commit();
  }
}

/** 同步当前画布 YAML（用于排队消息自动出队发送时携带最新草稿）。 */
export function setStudioCopilotCurrentYaml(yamlText: string): void {
  latestCurrentYaml = yamlText;
}

function pickBestSessionForWorkflow(workflowId: string): string | null {
  // 1. 优先接管该工作流下正在运行的活跃会话
  const busyMatch = summariesState.find(
    (s) => s.workflow_id === workflowId && s.busy
  );
  if (busyMatch) return busyMatch.session_id;
  for (const b of buckets.values()) {
    if (b.isBusy && b.meta?.workflow_id === workflowId) {
      return b.sessionId;
    }
  }
  // 2. 其次恢复该工作流上次打开的会话（校验其归属未被改绑到其他工作流）
  const remembered = lastSessionByWorkflow[workflowId];
  if (remembered) {
    const remSummary = summariesState.find((s) => s.session_id === remembered);
    const remBucket = buckets.get(remembered);
    const remWfId = remSummary?.workflow_id ?? remBucket?.meta?.workflow_id ?? null;
    if ((remSummary || remBucket) && (!remWfId || remWfId === workflowId)) {
      return remembered;
    }
  }
  // 3. 否则取该工作流最近更新的一条历史会话
  const latest = summariesState.find((s) => s.workflow_id === workflowId);
  return latest?.session_id ?? null;
}

/**
 * 同步当前编排工坊画布工作流上下文。
 * 当画布从工作流 A 切换到 B 时，编排助手会话自动随画布切换：
 * - 保存 A 的上次会话（若 A 仍在运行则在后台继续跑）；
 * - 切到 B 的最近会话（无历史则进入 B 的空新对话）。
 */
export function setStudioCopilotCurrentWorkflow(ctx: StudioWorkflowContext): void {
  const normalized: StudioWorkflowContext = {
    workflowId: ctx.workflowId?.trim() || null,
    workflowName: ctx.workflowName?.trim() || ctx.workflowId?.trim() || "",
    entryKey: ctx.entryKey?.trim() || null,
    isDraft: Boolean(ctx.isDraft),
  };

  const prevWfId = currentWorkflowState.workflowId;
  const nextWfId = normalized.workflowId;
  const sameMeta =
    prevWfId === nextWfId &&
    currentWorkflowState.workflowName === normalized.workflowName &&
    currentWorkflowState.entryKey === normalized.entryKey &&
    currentWorkflowState.isDraft === normalized.isDraft;
  if (sameMeta) return;

  currentWorkflowState = normalized;

  // 若仅是同一工作流改名、版本变化或草稿状态变化，不切换当前会话
  if (prevWfId === nextWfId) {
    if (hasInitializedWorkflow) {
      commit();
    }
    return;
  }

  const isFirstInit = !hasInitializedWorkflow;
  hasInitializedWorkflow = true;

  // 首次同步画布工作流时：若当前恢复的会话正忙或已属于该工作流或未绑定任何工作流，直接保留
  const curBucket = getOrCreateBucket(activeSessionId);
  const curBoundWf =
    curBucket.meta?.workflow_id ??
    summariesState.find((s) => s.session_id === activeSessionId)?.workflow_id ??
    null;

  if (isFirstInit) {
    if (
      !nextWfId ||
      curBucket.isBusy ||
      !curBoundWf ||
      curBoundWf === nextWfId
    ) {
      if (nextWfId && !isBucketFreshAndEmpty(curBucket)) {
        recordLastSession(nextWfId, activeSessionId);
      }
      commit();
      return;
    }
  }

  // 仅当当前会话确实属于 prevWfId 或未绑定时，才将其记录为 prevWfId 的上次会话（防止查看跨流历史污染记忆）
  if (prevWfId && !isBucketFreshAndEmpty(curBucket) && (!curBoundWf || curBoundWf === prevWfId)) {
    recordLastSession(prevWfId, activeSessionId);
  }

  // 若切换到未指定工作流的新空画布
  if (!nextWfId) {
    if (isBucketFreshAndEmpty(curBucket)) {
      commit();
      return;
    }
    const freshSid = generateSessionId(activeSessionId);
    buckets.set(freshSid, { ...createEmptyBucket(freshSid), hydrated: true });
    activeSessionId = freshSid;
    persistSessionId(freshSid);
    commit();
    return;
  }

  // 寻找目标工作流 B 的最佳会话
  const targetSid = pickBestSessionForWorkflow(nextWfId);
  if (targetSid) {
    activeSessionId = targetSid;
    persistSessionId(targetSid);
    recordLastSession(nextWfId, targetSid);
    const targetBucket = getOrCreateBucket(targetSid);
    if (openState && studioPageVisible && targetBucket.hasUnreadProposal) {
      updateBucket(targetSid, (cur) => ({ ...cur, hasUnreadProposal: false }));
    }
    commit();
    if (!targetBucket.hydrated && !targetBucket.isBusy) {
      void hydrateSessionFromBackend(targetSid, { force: true });
    }
    return;
  }

  // B 暂无任何历史会话：若当前会话还是未使用的空会话则直接复用，否则新建空会话
  if (isBucketFreshAndEmpty(curBucket) && !curBoundWf) {
    commit();
    return;
  }
  const freshSid = generateSessionId(activeSessionId);
  buckets.set(freshSid, { ...createEmptyBucket(freshSid), hydrated: true });
  activeSessionId = freshSid;
  persistSessionId(freshSid);
  commit();
}

/** 将后端返回的 `work_entries` 归一化为 `MessagesTimeline` 支持的 `entry_kind` 结构。 */
export function normalizeRawWorkEntries(raw: unknown[]): unknown[] {
  return raw
    .map((item, idx) => {
      if (!item || typeof item !== "object") return null;
      const obj = item as Record<string, unknown>;
      const kind = String(obj.entry_kind ?? obj.type ?? "");
      if (kind === "thinking") {
        return {
          entry_kind: "thinking",
          id: obj.id ?? `th-${idx + 1}`,
          content: String(obj.content ?? ""),
          duration_s: typeof obj.duration_s === "number" ? obj.duration_s : undefined,
        };
      }
      if (kind === "tool" && obj.tool && typeof obj.tool === "object") {
        return { entry_kind: "tool", tool: obj.tool };
      }
      if (kind === "text") {
        return {
          entry_kind: "text",
          id: obj.id ?? `txt-${idx + 1}`,
          content: String(obj.content ?? ""),
        };
      }
      if (kind === "system") {
        return {
          entry_kind: "system",
          id: obj.id ?? `sys-${idx + 1}`,
          content: String(obj.content ?? ""),
          is_error: Boolean(obj.is_error),
        };
      }
      return null;
    })
    .filter(Boolean);
}

/** 将后端流式增量合并到与项目对话一致的 `LiveStreamingTurn` 状态中。 */
export function applyStudioDelta(
  prev: LiveStreamingTurn | null,
  d: StudioCopilotDeltaPayload
): LiveStreamingTurn {
  const next: LiveStreamingTurn = prev
    ? {
        ...prev,
        tool_calls: prev.tool_calls.map((t) => ({ ...t })),
        child_nodes: [...prev.child_nodes],
        work_entries: prev.work_entries.map((w) =>
          w.kind === "tool" ? { ...w, tool: { ...w.tool } } : { ...w }
        ),
        warnings: [...prev.warnings],
      }
    : {
        runtime_id: d.runtime_id,
        model_id: d.model_id ?? null,
        startedAt: Date.now(),
        thinking: "",
        thinkingStartedAt: null,
        thinkingDoneAt: null,
        tool_calls: [],
        child_nodes: [],
        work_entries: [],
        content: "",
        statusText: null,
        warnings: [],
      };

  if (d.model_id) next.model_id = d.model_id;

  if (d.role === "thinking") {
    if (next.thinkingStartedAt == null) next.thinkingStartedAt = Date.now();
    next.thinking += d.content;
    const last = next.work_entries[next.work_entries.length - 1];
    if (last && last.kind === "thinking") {
      last.content += d.content;
    } else {
      next.work_entries.push({
        kind: "thinking",
        id: `th-${next.work_entries.length + 1}`,
        content: d.content,
        startedAt: Date.now(),
      });
    }
  } else if (d.role === "assistant") {
    if (next.thinkingStartedAt != null && next.thinkingDoneAt == null) {
      next.thinkingDoneAt = Date.now();
    }
    const last = next.work_entries[next.work_entries.length - 1];
    if (last && last.kind === "thinking" && !last.duration_s && last.startedAt) {
      last.doneAt = Date.now();
      last.duration_s = Math.max(0.1, (last.doneAt - last.startedAt) / 1000);
    }
    next.content += d.content;
    const tail = next.work_entries[next.work_entries.length - 1];
    if (tail && tail.kind === "text") {
      tail.content += d.content;
    } else {
      next.work_entries.push({
        kind: "text",
        id: `txt-${next.work_entries.length + 1}`,
        content: d.content,
      });
    }
  } else if (d.role === "tool_call") {
    const last = next.work_entries[next.work_entries.length - 1];
    if (last && last.kind === "thinking" && !last.duration_s && last.startedAt) {
      last.doneAt = Date.now();
      last.duration_s = Math.max(0.1, (last.doneAt - last.startedAt) / 1000);
    }
    const callId = d.call_id || `tool-${next.tool_calls.length + 1}`;
    const title = d.tool_name || "Tool";
    const existingIdx = next.tool_calls.findIndex((t) => t.id === callId);
    const existingTool = existingIdx >= 0 ? next.tool_calls[existingIdx] : undefined;
    const tool: ToolCallItem = {
      id: callId,
      kind: inferToolKind(title),
      title,
      target: d.content || existingTool?.target || undefined,
      input: d.tool_input || existingTool?.input || undefined,
      status: "running",
      output: existingTool?.output,
    };
    if (existingIdx >= 0) {
      next.tool_calls[existingIdx] = tool;
    } else {
      next.tool_calls.push(tool);
    }
    const wIdx = next.work_entries.findIndex((w) => w.kind === "tool" && w.tool.id === callId);
    if (wIdx >= 0) {
      next.work_entries[wIdx] = { kind: "tool", id: callId, tool };
    } else {
      next.work_entries.push({ kind: "tool", id: callId, tool });
    }
  } else if (d.role === "tool_result") {
    const callId = d.call_id;
    const status = d.is_error ? "error" : "done";
    const found = [...next.tool_calls].reverse().find((t) => !callId || t.id === callId);
    if (found) {
      found.status = status;
      if (d.content) found.output = d.content;
    }
    const entry = [...next.work_entries]
      .reverse()
      .find((w) => w.kind === "tool" && (!callId || w.tool.id === callId));
    if (entry && entry.kind === "tool") {
      entry.tool.status = status;
      if (d.content) entry.tool.output = d.content;
    }
  } else if (d.role === "system") {
    const content = d.content.trim();
    if (content) {
      next.work_entries.push({
        kind: "system",
        id: `sys-${next.work_entries.length + 1}`,
        content,
        isError: Boolean(d.is_error),
      });
      if (d.tool_name === "warning" || d.is_error) {
        next.warnings.push(content);
      }
    }
  }

  return next;
}

function buildToolCallFromRaw(raw: unknown, idx: number): ToolCallItem | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const title = String(obj.title ?? obj.name ?? "Tool");
  const statusRaw = String(obj.status ?? "done");
  const status: ToolCallItem["status"] =
    statusRaw === "running" || statusRaw === "error" || statusRaw === "done"
      ? statusRaw
      : "done";
  return {
    id: String(obj.id ?? `tool-${idx + 1}`),
    kind: (typeof obj.kind === "string" ? obj.kind : inferToolKind(title)) as ToolCallItem["kind"],
    title,
    target: typeof obj.target === "string" ? obj.target : undefined,
    input: typeof obj.input === "string" ? obj.input : undefined,
    status,
    duration_ms: typeof obj.duration_ms === "number" ? obj.duration_ms : undefined,
    output: typeof obj.output === "string" ? obj.output : undefined,
  };
}

function activeTurnSnapshotToLiveTurn(snap: StudioCopilotActiveTurnSnapshot): LiveStreamingTurn {
  const toolCalls = (snap.tool_calls ?? [])
    .map((t, idx) => buildToolCallFromRaw(t, idx))
    .filter((t): t is ToolCallItem => t !== null);

  const workEntries: LiveStreamingTurn["work_entries"] = [];
  for (let i = 0; i < (snap.work_entries ?? []).length; i++) {
    const raw = snap.work_entries[i];
    if (!raw || typeof raw !== "object") continue;
    const obj = raw as Record<string, unknown>;
    const kind = String(obj.entry_kind ?? obj.type ?? "");
    if (kind === "thinking") {
      workEntries.push({
        kind: "thinking",
        id: String(obj.id ?? `th-${i + 1}`),
        content: String(obj.content ?? ""),
        duration_s: typeof obj.duration_s === "number" ? obj.duration_s : undefined,
      });
    } else if (kind === "tool") {
      const tool = buildToolCallFromRaw(obj.tool, i);
      if (tool) {
        workEntries.push({ kind: "tool", id: tool.id, tool });
      }
    } else if (kind === "text") {
      workEntries.push({
        kind: "text",
        id: String(obj.id ?? `txt-${i + 1}`),
        content: String(obj.content ?? ""),
      });
    } else if (kind === "system") {
      workEntries.push({
        kind: "system",
        id: String(obj.id ?? `sys-${i + 1}`),
        content: String(obj.content ?? ""),
        isError: Boolean(obj.is_error),
      });
    }
  }

  return {
    runtime_id: snap.runtime_id || "studio-copilot",
    model_id: snap.model_id ?? null,
    startedAt: snap.started_at_ms || Date.now(),
    thinking: snap.thinking || "",
    thinkingStartedAt: snap.thinking ? snap.started_at_ms || Date.now() : null,
    thinkingDoneAt: null,
    tool_calls: toolCalls,
    child_nodes: [],
    work_entries: workEntries,
    content: snap.content || "",
    statusText: null,
    warnings: [],
  };
}

function historyTurnsToTranscriptItems(
  sessionId: string,
  turns: StudioCopilotHistoryRecord[]
): TranscriptItemRecord[] {
  const out: TranscriptItemRecord[] = [];
  for (const turn of turns) {
    if (turn.runtime_switch) {
      out.push({
        id: nextMsgId++,
        flow_id: sessionId,
        channel: "studio_copilot",
        node_key: null,
        attempt: 1,
        role: "system",
        runtime_id: turn.runtime_id || null,
        model_id: turn.model_id ?? null,
        content: "",
        metadata_json: JSON.stringify({ runtime_switch: turn.runtime_switch }),
        created_at: turn.created_at,
      });
    }

    if (turn.user_message.trim()) {
      out.push({
        id: nextMsgId++,
        flow_id: sessionId,
        channel: "studio_copilot",
        node_key: null,
        attempt: 1,
        role: "human",
        runtime_id: turn.runtime_id || null,
        model_id: turn.model_id ?? null,
        content: turn.user_message,
        metadata_json: JSON.stringify({}),
        created_at: turn.created_at,
      });
    }

    const metadata: Record<string, unknown> = {
      model_id: turn.model_id ?? undefined,
      duration_ms: turn.duration_ms ?? undefined,
      tool_calls: turn.tool_calls ?? [],
      work_entries: normalizeRawWorkEntries(turn.work_entries ?? []),
      thinking: turn.thinking
        ? {
            content: turn.thinking,
            duration_s: turn.thinking_duration_s ?? undefined,
          }
        : undefined,
      prompt_trace: turn.prompt_trace ?? undefined,
      warnings: turn.warnings?.length ? turn.warnings : undefined,
    };

    out.push({
      id: nextMsgId++,
      flow_id: sessionId,
      channel: "studio_copilot",
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: turn.runtime_id || null,
      model_id: turn.model_id ?? null,
      content: turn.assistant_reply,
      metadata_json: JSON.stringify(metadata),
      created_at: turn.created_at,
    });
  }
  return out;
}

function applyBackendSnapshot(
  snap: StudioCopilotSessionSnapshot,
  options?: {
    activate?: boolean;
    markUnreadIfNewProposal?: boolean;
    preserveExistingOnEmpty?: boolean;
  }
): string {
  const resolvedSid = snap.session_id?.trim() || activeSessionId;
  const existing = getOrCreateBucket(resolvedSid);

  if (
    options?.preserveExistingOnEmpty &&
    existing.messages.length > 0 &&
    (snap.turns?.length ?? 0) === 0 &&
    !snap.busy
  ) {
    updateBucket(resolvedSid, (cur) => (cur.hydrated ? cur : { ...cur, hydrated: true }));
    return resolvedSid;
  }

  const rebuiltMessages = historyTurnsToTranscriptItems(resolvedSid, snap.turns ?? []);
  let liveTurn: LiveStreamingTurn | null = null;
  let busy = false;

  if (snap.busy && snap.active_turn) {
    busy = true;
    liveTurn = activeTurnSnapshotToLiveTurn(snap.active_turn);
    if (snap.active_turn.user_message.trim()) {
      rebuiltMessages.push({
        id: nextMsgId++,
        flow_id: resolvedSid,
        channel: "studio_copilot",
        node_key: null,
        attempt: 1,
        role: "human",
        runtime_id: snap.active_turn.runtime_id || null,
        model_id: snap.active_turn.model_id ?? null,
        content: snap.active_turn.user_message,
        metadata_json: JSON.stringify({}),
        created_at: new Date(snap.active_turn.started_at_ms || Date.now()).toISOString(),
      });
    }
  } else if (snap.busy) {
    busy = true;
  }

  let nextProposal = existing.proposal;
  let nextHasUnread = existing.hasUnreadProposal;
  let nextProposalExpanded = existing.proposalExpanded;

  if (snap.latest_proposal) {
    const lp = snap.latest_proposal;
    const isSame =
      existing.proposal &&
      existing.proposal.proposedYaml === lp.proposed_yaml &&
      (existing.proposal.seq === lp.seq || existing.proposal.applied);
    if (isSame && existing.proposal) {
      nextProposal =
        existing.proposal.seq === undefined
          ? { ...existing.proposal, seq: lp.seq }
          : existing.proposal;
    } else {
      nextProposal = {
        id: lp.seq > 0 ? lp.seq : Date.now(),
        seq: lp.seq,
        proposedYaml: lp.proposed_yaml,
        baseYaml: lp.base_yaml ?? null,
        valid: lp.valid,
        error: lp.error ?? null,
        changes: lp.changes ?? [],
        warnings: lp.warnings ?? [],
        engineUsed: lp.engine_used,
        applied: false,
      };
      nextProposalExpanded = Boolean(options?.markUnreadIfNewProposal);
      const isViewingThis =
        studioPageVisible && openState && activeSessionId === resolvedSid;
      if (options?.markUnreadIfNewProposal && !isViewingThis) {
        nextHasUnread = true;
      }
    }
  } else if (!existing.proposal) {
    nextProposal = null;
    nextProposalExpanded = false;
  }

  updateBucket(resolvedSid, (cur) => ({
    ...cur,
    workspaceDir: snap.workspace_dir || cur.workspaceDir,
    messages: rebuiltMessages,
    liveTurn,
    isBusy: busy,
    proposal: nextProposal,
    proposalExpanded: nextProposalExpanded,
    hasUnreadProposal: nextHasUnread,
    pendingApprovals: snap.pending_approvals ?? [],
    meta: snap.meta ?? cur.meta,
    hydrated: true,
  }));

  if (snap.meta) {
    upsertSummary(snap.meta);
    if (snap.meta.workflow_id) {
      recordLastSession(snap.meta.workflow_id, resolvedSid);
    }
  }

  if (options?.activate) {
    activeSessionId = resolvedSid;
    persistSessionId(resolvedSid);
  }
  if (!selectedRuntimeId && snap.runtime_id) selectedRuntimeId = snap.runtime_id;
  if (!selectedModelId && snap.model_id) selectedModelId = snap.model_id;

  return resolvedSid;
}

/** 刷新后端历史会话摘要列表。 */
export async function refreshStudioCopilotSessions(): Promise<StudioCopilotSessionSummary[]> {
  historyLoadingState = true;
  commit();
  try {
    const list = await api.studioCopilotListSessions(null);
    const merged = new Map<string, StudioCopilotSessionSummary>();
    for (const s of list) {
      merged.set(s.session_id, s);
    }
    // 保留本地尚在途、但后端快照可能尚未返回的活跃会话摘要，避免列表闪烁
    for (const sid of inFlightBySession.keys()) {
      if (!merged.has(sid)) {
        const b = buckets.get(sid);
        if (b?.meta) merged.set(sid, b.meta);
      }
    }
    summariesState = sortSummaries(Array.from(merged.values()));
    // 同步已缓存 bucket 的 meta（保留本地 busy 视图）
    for (const s of summariesState) {
      const b = buckets.get(s.session_id);
      if (b) {
        updateBucket(s.session_id, (cur) => ({ ...cur, meta: s }));
      }
    }
    return summariesState;
  } catch {
    return summariesState;
  } finally {
    historyLoadingState = false;
    commit();
  }
}

/** 从后端按指定 `sessionId` 恢复单个会话的历史、活跃流式缓冲与最新提案。 */
export async function hydrateSessionFromBackend(
  sessionId: string,
  options?: { force?: boolean; markUnreadIfNewProposal?: boolean }
): Promise<void> {
  if (inFlightBySession.has(sessionId)) return;
  const curBucket = getOrCreateBucket(sessionId);
  if (curBucket.hydrated && !options?.force) return;

  const seq = (hydrateSeqBySession.get(sessionId) ?? 0) + 1;
  hydrateSeqBySession.set(sessionId, seq);

  try {
    const snap = await api.studioCopilotGetState(sessionId);
    if (hydrateSeqBySession.get(sessionId) !== seq || inFlightBySession.has(sessionId)) return;
    applyBackendSnapshot(snap, {
      activate: false,
      markUnreadIfNewProposal: options?.markUnreadIfNewProposal,
      preserveExistingOnEmpty: !options?.force,
    });
    commit();
  } catch {
    if (hydrateSeqBySession.get(sessionId) === seq) {
      updateBucket(sessionId, (cur) => (cur.hydrated ? cur : { ...cur, hydrated: true }));
      commit();
    }
  }
}

/**
 * 应用启动（后端就绪）时恢复历史会话列表与上次激活（或正在运行中）的会话。
 */
export async function hydrateStudioCopilotFromBackend(
  options?: { force?: boolean; markUnreadIfNewProposal?: boolean }
): Promise<void> {
  if (inFlightBySession.has(activeSessionId)) return;
  if (globalHydrated && !options?.force) return;

  const seq = ++globalHydrateSeq;
  const reqSid = readStorageItem(SESSION_ID_STORAGE_KEY) ?? activeSessionId;
  try {
    const [listRes, stateRes] = await Promise.allSettled([
      api.studioCopilotListSessions(null),
      api.studioCopilotGetState(reqSid),
    ]);
    if (seq !== globalHydrateSeq) return;

    if (listRes.status === "fulfilled") {
      summariesState = sortSummaries(listRes.value);
    }

    if (stateRes.status === "fulfilled" && !inFlightBySession.has(activeSessionId)) {
      const snap = stateRes.value;
      const resolvedSid = snap.session_id?.trim() || activeSessionId;
      // 若画布已经打开了特定工作流，且刚恢复的旧会话空闲并绑定了别的工作流，则优先切回当前画布工作流
      const curWfId = currentWorkflowState.workflowId;
      const snapWfId = snap.meta?.workflow_id ?? null;
      const shouldKeepRecovered =
        !curWfId || snap.busy || !snapWfId || snapWfId === curWfId;

      applyBackendSnapshot(snap, {
        activate: shouldKeepRecovered,
        markUnreadIfNewProposal: options?.markUnreadIfNewProposal,
        preserveExistingOnEmpty: !options?.force,
      });

      if (!shouldKeepRecovered && curWfId) {
        const match = pickBestSessionForWorkflow(curWfId);
        if (match && match !== resolvedSid) {
          activeSessionId = match;
          persistSessionId(match);
          void hydrateSessionFromBackend(match, { force: true });
        }
      }
    }
    globalHydrated = true;
    commit();
  } catch {
    if (seq === globalHydrateSeq) {
      globalHydrated = true;
      commit();
    }
  }
}

/** 全局消费 `zeroflow://studio-copilot-approval` 事件，按 `session_id` 隔离待处理提问与权限审批。 */
export function ingestStudioCopilotApproval(payload: StudioCopilotApprovalEventPayload): void {
  if (!payload?.session_id) return;
  const nextApprovals = Array.isArray(payload.approvals) ? payload.approvals : [];
  updateBucket(payload.session_id, (cur) => ({
    ...cur,
    pendingApprovals: nextApprovals,
  }));
  commit();
}

/** 提交编排助手独立审批通道的提问回答或权限裁决，唤醒挂起的 `zf_ask` / `zf_permission_request`。 */
export async function submitStudioCopilotApproval(
  approvalId: string,
  verdict: ApprovalVerdict
): Promise<void> {
  const sid = activeSessionId;
  await api.studioCopilotSubmitApproval(sid, approvalId, verdict);
  updateBucket(sid, (cur) => ({
    ...cur,
    pendingApprovals: cur.pendingApprovals.filter((a) => a.approval_id !== approvalId),
  }));
  commit();
}

/** 全局消费 `zeroflow://studio-copilot-delta` 事件，按 `session_id` 路由到对应会话 bucket。 */
export function ingestStudioCopilotDelta(payload: StudioCopilotDeltaPayload): void {
  if (!payload?.session_id) return;
  const sid = payload.session_id;

  if (payload.role === "turn_end") {
    // 若本页面存在该会话在途 Promise，交由 `sendStudioCopilotMessage` 统一落盘收尾，避免重复插入消息
    if (inFlightBySession.has(sid)) return;
    updateBucket(sid, (cur) => ({
      ...cur,
      liveTurn: null,
      isBusy: false,
    }));
    const existingSum = summariesState.find((s) => s.session_id === sid);
    if (existingSum) {
      upsertSummary({ ...existingSum, busy: false });
    }
    commit();
    void hydrateSessionFromBackend(sid, {
      force: true,
      markUnreadIfNewProposal: true,
    }).then(() => refreshStudioCopilotSessions());
    return;
  }

  // 后台其他会话也独立累加流式增量，切回即可无缝看到最新进度
  updateBucket(sid, (cur) => ({
    ...cur,
    isBusy: true,
    liveTurn: applyStudioDelta(cur.liveTurn, payload),
  }));
  const existingSum = summariesState.find((s) => s.session_id === sid);
  if (existingSum && !existingSum.busy) {
    upsertSummary({ ...existingSum, busy: true });
  }
  commit();
}

/** 在运行时列表就绪且尚未选择运行时时，自动补齐默认运行时/模型/思考等级。 */
export function ensureStudioCopilotDefaultRuntime(runtimeConfigs: RuntimeView[]): void {
  if (selectedRuntimeId) return;
  const ready = runtimeConfigs.filter((r) => r.enabled && r.status === "ready");
  const first = ready[0];
  if (!first) return;
  selectedRuntimeId = first.runtime_id;
  selectedModelId = first.default_model ?? first.scan?.models?.[0]?.id ?? "";
  selectedEffort = first.default_reasoning_effort ?? "";
  commit();
}

export function setStudioCopilotRuntimeSelection(
  runtimeId: string,
  modelId: string,
  effort?: string
): void {
  selectedRuntimeId = runtimeId;
  selectedModelId = modelId;
  if (effort !== undefined) selectedEffort = effort;
  commit();
}

export function setStudioCopilotEffort(effort: string): void {
  if (selectedEffort === effort) return;
  selectedEffort = effort;
  commit();
}

export function setStudioCopilotOpen(open: boolean): void {
  const active = getOrCreateBucket(activeSessionId);
  const clearUnread = open && active.hasUnreadProposal;
  if (openState === open && !clearUnread) return;
  openState = open;
  if (clearUnread) {
    updateBucket(activeSessionId, (cur) => ({ ...cur, hasUnreadProposal: false }));
  }
  commit();
}

export function setStudioCopilotExpanded(expanded: boolean): void {
  if (expandedState === expanded) return;
  expandedState = expanded;
  commit();
}

export function setStudioCopilotDrawerView(view: "chat" | "history"): void {
  if (drawerViewState === view) return;
  drawerViewState = view;
  commit();
  if (view === "history") {
    void refreshStudioCopilotSessions();
  }
}

export function setStudioCopilotHistoryScope(scope: "workflow" | "all"): void {
  if (historyScopeState === scope) return;
  historyScopeState = scope;
  commit();
}

export function setStudioCopilotProposalExpanded(expanded: boolean): void {
  const active = getOrCreateBucket(activeSessionId);
  if (active.proposalExpanded === expanded) return;
  updateBucket(activeSessionId, (cur) => ({ ...cur, proposalExpanded: expanded }));
  commit();
}

export function setStudioCopilotShowYamlPreview(show: boolean): void {
  const active = getOrCreateBucket(activeSessionId);
  if (active.showYamlPreview === show) return;
  updateBucket(activeSessionId, (cur) => ({ ...cur, showYamlPreview: show }));
  commit();
}

export function markStudioCopilotProposalApplied(): void {
  const active = getOrCreateBucket(activeSessionId);
  if (!active.proposal) return;
  updateBucket(activeSessionId, (cur) => ({
    ...cur,
    proposal: cur.proposal ? { ...cur.proposal, applied: true } : null,
    proposalExpanded: false,
    hasUnreadProposal: false,
  }));
  commit();
}

export function dismissStudioCopilotProposal(): void {
  const active = getOrCreateBucket(activeSessionId);
  if (active.proposal === null) return;
  updateBucket(activeSessionId, (cur) => ({ ...cur, proposal: null }));
  commit();
}

export function clearStudioCopilotUnread(): void {
  const active = getOrCreateBucket(activeSessionId);
  if (!active.hasUnreadProposal) return;
  updateBucket(activeSessionId, (cur) => ({ ...cur, hasUnreadProposal: false }));
  commit();
}

export function queueStudioCopilotMessage(payload: {
  text: string;
  attachments: ChatAttachment[];
}): void {
  interruptedBySession.delete(activeSessionId);
  const item: QueuedFollowupItem = {
    id: `studio-q-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    text: payload.text,
    attachments: payload.attachments,
    createdAt: Date.now(),
  };
  updateBucket(activeSessionId, (cur) => ({
    ...cur,
    queuedMessages: [...cur.queuedMessages, item],
  }));
  commit();
}

export function removeStudioCopilotQueuedMessage(id: string): void {
  updateBucket(activeSessionId, (cur) => ({
    ...cur,
    queuedMessages: cur.queuedMessages.filter((q) => q.id !== id),
  }));
  commit();
}

function appendMessageRecord(
  sessionId: string,
  role: "human" | "assistant" | "system",
  content: string,
  metadata: Record<string, unknown>,
  runtimeId?: string,
  modelId?: string | null
): number {
  const id = nextMsgId++;
  const rec: TranscriptItemRecord = {
    id,
    flow_id: sessionId,
    channel: "studio_copilot",
    node_key: null,
    attempt: 1,
    role,
    runtime_id: runtimeId ?? null,
    model_id: modelId ?? null,
    content,
    metadata_json: JSON.stringify(metadata),
    created_at: new Date().toISOString(),
  };
  updateBucket(sessionId, (cur) => ({
    ...cur,
    messages: [...cur.messages, rec],
  }));
  return id;
}

/**
 * 发起一轮编排助手对话（绑定到触发时的会话 bucket，支持多会话并发后台运行不串线）。
 */
export async function sendStudioCopilotMessage(params: {
  text: string;
  attachments: ChatAttachment[];
  currentYaml?: string;
  targetSessionId?: string;
}): Promise<void> {
  const trimmed = params.text.trim();
  const reqSessionId = params.targetSessionId ?? activeSessionId;
  const bucket = getOrCreateBucket(reqSessionId);
  if (!trimmed || bucket.isBusy || inFlightBySession.has(reqSessionId)) return;

  // 防串线保护：已正式绑定工作流 A 的会话禁止直接改写画布工作流 B
  const boundWfId = bucket.meta && !bucket.meta.is_draft ? bucket.meta.workflow_id : null;
  const curWfId = currentWorkflowState.workflowId;
  if (boundWfId && curWfId && boundWfId !== curWfId) {
    notifyWarn(
      `当前会话已绑定工作流「${bucket.meta?.workflow_name || boundWfId}」，请先新建对话或切回原工作流`
    );
    return;
  }

  interruptedBySession.delete(reqSessionId);
  const reqRuntimeId = selectedRuntimeId;
  const reqModelId = selectedModelId;
  const reqEffort = selectedEffort;
  const reqYaml = params.currentYaml !== undefined ? params.currentYaml : latestCurrentYaml;
  const reqWfId = currentWorkflowState.workflowId;
  const reqWfName = currentWorkflowState.workflowName || reqWfId || null;
  const reqEntryKey = currentWorkflowState.entryKey;
  const reqIsDraft = currentWorkflowState.isDraft;
  latestCurrentYaml = reqYaml;
  if (reqSessionId === activeSessionId) {
    persistSessionId(reqSessionId);
  }
  if (reqWfId) {
    recordLastSession(reqWfId, reqSessionId);
  }

  const myToken = ++turnSeq;
  inFlightBySession.set(reqSessionId, myToken);

  const humanMsgId = appendMessageRecord(
    reqSessionId,
    "human",
    trimmed,
    { attachments: params.attachments },
    reqRuntimeId || undefined,
    reqModelId || null
  );

  const nowIso = new Date().toISOString();
  const existingSum =
    bucket.meta ?? summariesState.find((s) => s.session_id === reqSessionId) ?? null;
  const optimisticMeta: StudioCopilotSessionSummary = {
    session_id: reqSessionId,
    title:
      existingSum?.title_custom
        ? existingSum.title
        : existingSum?.title && existingSum.title !== "新对话"
        ? existingSum.title
        : deriveLocalTitle(trimmed),
    title_custom: Boolean(existingSum?.title_custom),
    workflow_id: existingSum?.workflow_id ?? reqWfId,
    workflow_name: existingSum?.workflow_name ?? reqWfName,
    entry_key: reqEntryKey ?? existingSum?.entry_key ?? null,
    is_draft: reqWfId ? reqIsDraft : Boolean(existingSum?.is_draft),
    created_at: existingSum?.created_at ?? nowIso,
    updated_at: nowIso,
    turn_count: existingSum?.turn_count ?? 0,
    last_runtime_id: reqRuntimeId || existingSum?.last_runtime_id || null,
    last_model_id: reqModelId || existingSum?.last_model_id || null,
    has_proposal: Boolean(existingSum?.has_proposal),
    busy: true,
  };

  updateBucket(reqSessionId, (cur) => ({
    ...cur,
    isBusy: true,
    hydrated: true,
    meta: optimisticMeta,
    liveTurn: {
      runtime_id: reqRuntimeId || "studio-copilot",
      model_id: reqModelId || null,
      startedAt: Date.now(),
      thinking: "",
      thinkingStartedAt: null,
      thinkingDoneAt: null,
      tool_calls: [],
      child_nodes: [],
      work_entries: [],
      content: "",
      statusText: null,
      warnings: [],
    },
  }));
  upsertSummary(optimisticMeta);
  commit();

  const wireAttachments: StudioCopilotAttachment[] = params.attachments.map((a) => ({
    name: a.name,
    mime_type: a.mime || "application/octet-stream",
    content_base64: a.dataBase64 ?? null,
    text_preview: a.textPreview ?? null,
    path: a.relative_path ?? null,
  }));

  let shouldDequeueNext = false;
  try {
    const res = await api.studioCopilotChat({
      session_id: reqSessionId,
      message: trimmed,
      current_yaml: reqYaml,
      runtime_id: reqRuntimeId || null,
      model_id: reqModelId || null,
      reasoning_effort: reqEffort || null,
      attachments: wireAttachments,
      workflow_id: reqWfId,
      workflow_name: reqWfName,
      entry_key: reqEntryKey,
      is_draft: reqIsDraft,
    });

    // 若本轮期间该会话被删除或重置，丢弃过期响应以免复活脏状态
    if (inFlightBySession.get(reqSessionId) !== myToken || !buckets.has(reqSessionId)) return;

    if (res.runtime_switch) {
      const switchRec: TranscriptItemRecord = {
        id: nextMsgId++,
        flow_id: reqSessionId,
        channel: "studio_copilot",
        node_key: null,
        attempt: 1,
        role: "system",
        runtime_id: res.runtime_id ?? null,
        model_id: res.model_id ?? null,
        content: "",
        metadata_json: JSON.stringify({ runtime_switch: res.runtime_switch }),
        created_at: new Date().toISOString(),
      };
      updateBucket(reqSessionId, (cur) => {
        const idx = cur.messages.findIndex((m) => m.id === humanMsgId);
        const messages =
          idx < 0
            ? [...cur.messages, switchRec]
            : [...cur.messages.slice(0, idx), switchRec, ...cur.messages.slice(idx)];
        return { ...cur, messages };
      });
    }

    const metadata: Record<string, unknown> = {
      model_id: res.model_id ?? undefined,
      duration_ms: res.duration_ms,
      interrupted: res.interrupted,
      tool_calls: res.tool_calls,
      work_entries: normalizeRawWorkEntries(res.work_entries),
      thinking: res.thinking
        ? {
            content: res.thinking,
            duration_s: res.thinking_duration_s ?? undefined,
          }
        : undefined,
      prompt_trace: res.prompt_trace ?? undefined,
    };

    const assistantRec: TranscriptItemRecord = {
      id: nextMsgId++,
      flow_id: reqSessionId,
      channel: "studio_copilot",
      node_key: null,
      attempt: 1,
      role: "assistant",
      runtime_id: res.runtime_id ?? null,
      model_id: res.model_id ?? null,
      content: res.reply_markdown || (res.interrupted ? "已中止本轮编排推理。" : ""),
      metadata_json: JSON.stringify(metadata),
      created_at: new Date().toISOString(),
    };

    const isViewingThis =
      studioPageVisible && openState && activeSessionId === reqSessionId && drawerViewState === "chat";
    const unread = Boolean(res.proposed_yaml) && !isViewingThis;

    const committedMeta: StudioCopilotSessionSummary = {
      ...optimisticMeta,
      updated_at: new Date().toISOString(),
      turn_count: optimisticMeta.turn_count + (res.interrupted ? 0 : 1),
      last_runtime_id: res.runtime_id ?? optimisticMeta.last_runtime_id,
      last_model_id: res.model_id ?? optimisticMeta.last_model_id,
      has_proposal: optimisticMeta.has_proposal || Boolean(res.proposed_yaml),
      busy: false,
    };

    updateBucket(reqSessionId, (cur) => ({
      ...cur,
      workspaceDir: res.workspace_dir || cur.workspaceDir,
      liveTurn: null,
      messages: [...cur.messages, assistantRec],
      meta: committedMeta,
      proposal: res.proposed_yaml
        ? {
            id: Date.now(),
            proposedYaml: res.proposed_yaml,
            baseYaml: reqYaml,
            valid: res.proposal_valid,
            error: res.proposal_error ?? null,
            changes: res.changes,
            warnings: res.warnings,
            engineUsed: res.engine_used,
            applied: false,
          }
        : cur.proposal,
      proposalExpanded: res.proposed_yaml ? true : cur.proposalExpanded,
      hasUnreadProposal: unread ? true : cur.hasUnreadProposal,
    }));
    upsertSummary(committedMeta);
    commit();

    if (!res.proposed_yaml && res.warnings.length > 0) {
      notifyWarn(res.warnings[0]);
    }
    shouldDequeueNext = !res.interrupted && !interruptedBySession.has(reqSessionId);
  } catch (err) {
    if (inFlightBySession.get(reqSessionId) !== myToken || !buckets.has(reqSessionId)) return;
    updateBucket(reqSessionId, (cur) => ({
      ...cur,
      liveTurn: null,
      meta: cur.meta ? { ...cur.meta, busy: false } : cur.meta,
    }));
    appendMessageRecord(
      reqSessionId,
      "system",
      `编排助手调用失败：${String(err)}`,
      { is_error: true },
      reqRuntimeId || undefined,
      reqModelId || null
    );
    upsertSummary({ ...optimisticMeta, busy: false });
    commit();
  } finally {
    if (inFlightBySession.get(reqSessionId) === myToken) {
      inFlightBySession.delete(reqSessionId);
      if (buckets.has(reqSessionId)) {
        updateBucket(reqSessionId, (cur) => ({
          ...cur,
          isBusy: false,
          meta: cur.meta ? { ...cur.meta, busy: false } : cur.meta,
        }));
        const curSum = summariesState.find((s) => s.session_id === reqSessionId);
        if (curSum && curSum.busy) {
          upsertSummary({ ...curSum, busy: false });
        }
        commit();
      }
      // 仅在真正有历史产出时静默同步后端摘要
      void refreshStudioCopilotSessions();
    }
  }

  // 在 store 层自动出队该会话的下一条追加消息，避免依赖组件挂载态
  const afterBucket = buckets.get(reqSessionId);
  if (
    shouldDequeueNext &&
    afterBucket &&
    !interruptedBySession.has(reqSessionId) &&
    afterBucket.queuedMessages.length > 0 &&
    !inFlightBySession.has(reqSessionId) &&
    !afterBucket.isBusy
  ) {
    const [nextItem, ...rest] = afterBucket.queuedMessages;
    updateBucket(reqSessionId, (cur) => ({ ...cur, queuedMessages: rest }));
    commit();
    void sendStudioCopilotMessage({
      text: nextItem.text,
      attachments: nextItem.attachments,
      currentYaml: latestCurrentYaml,
      targetSessionId: reqSessionId,
    });
  }
}

export function interruptStudioCopilot(sessionId?: string): void {
  const sid = sessionId ?? activeSessionId;
  interruptedBySession.add(sid);
  void api.studioCopilotInterrupt(sid).catch(() => {});
}

/**
 * 开启一条新的编排助手对话：**保留**旧会话到历史列表（若旧会话仍在运行则在后台继续跑）。
 */
export function startNewStudioCopilotSession(): void {
  const prevSid = activeSessionId;
  const prevBucket = getOrCreateBucket(prevSid);
  if (currentWorkflowState.workflowId && !isBucketFreshAndEmpty(prevBucket)) {
    recordLastSession(currentWorkflowState.workflowId, prevSid);
  }
  const nextSid = generateSessionId(prevSid);
  buckets.set(nextSid, { ...createEmptyBucket(nextSid), hydrated: true });
  activeSessionId = nextSid;
  drawerViewState = "chat";
  persistSessionId(nextSid);
  commit();
  notifyInfo("已开启新的编排助手对话（原会话已保留在历史中）");
}

/** 切换到指定的历史会话并按需从后端加载完整对话与提案。 */
export async function selectStudioCopilotSession(sessionId: string): Promise<void> {
  const sid = sessionId.trim();
  if (!sid) return;
  activeSessionId = sid;
  drawerViewState = "chat";
  persistSessionId(sid);

  const summary = summariesState.find((s) => s.session_id === sid) ?? null;
  const b = getOrCreateBucket(sid);
  if (summary && !b.meta) {
    updateBucket(sid, (cur) => ({ ...cur, meta: summary }));
  }
  if (openState && studioPageVisible && b.hasUnreadProposal) {
    updateBucket(sid, (cur) => ({ ...cur, hasUnreadProposal: false }));
  }
  const bindWf = summary?.workflow_id ?? b.meta?.workflow_id ?? null;
  if (bindWf) {
    recordLastSession(bindWf, sid);
  }
  commit();

  if (!b.hydrated && !b.isBusy) {
    await hydrateSessionFromBackend(sid, { force: true });
  }
}

/** 重命名指定历史会话。 */
export async function renameStudioCopilotSession(
  sessionId: string,
  title: string
): Promise<StudioCopilotSessionSummary> {
  const updated = await api.studioCopilotRenameSession(sessionId, title);
  upsertSummary(updated);
  if (buckets.has(sessionId)) {
    updateBucket(sessionId, (cur) => ({ ...cur, meta: updated }));
  }
  commit();
  return updated;
}

/** 将指定会话重绑到正式工作流（如草稿发布或应用提案后调用）。 */
export async function bindStudioCopilotSessionWorkflow(params: {
  sessionId?: string;
  workflowId: string;
  workflowName?: string | null;
  entryKey?: string | null;
  isDraft?: boolean;
}): Promise<void> {
  const sid = params.sessionId ?? activeSessionId;
  const cleanWf = params.workflowId.trim();
  if (!cleanWf) return;
  recordLastSession(cleanWf, sid);

  const hasPersisted =
    summariesState.some((s) => s.session_id === sid) ||
    (buckets.get(sid)?.messages.length ?? 0) > 0;
  if (!hasPersisted) return;

  try {
    const updated = await api.studioCopilotBindWorkflow({
      sessionId: sid,
      workflowId: cleanWf,
      workflowName: params.workflowName,
      entryKey: params.entryKey,
      isDraft: params.isDraft,
    });
    upsertSummary(updated);
    if (buckets.has(sid)) {
      updateBucket(sid, (cur) => ({ ...cur, meta: updated }));
    }
    commit();
  } catch {
    // 会话尚未落盘或瞬时失败时静默忽略，下次发送会自动携带工作流信息
  }
}

/** 删除指定历史会话（若正在运行则先中止任务并移除）。 */
export async function deleteStudioCopilotSession(sessionId: string): Promise<void> {
  interruptedBySession.add(sessionId);
  inFlightBySession.delete(sessionId);
  hydrateSeqBySession.delete(sessionId);
  await api.studioCopilotDeleteSession(sessionId);

  buckets.delete(sessionId);
  summariesState = summariesState.filter((s) => s.session_id !== sessionId);

  const nextLast: Record<string, string> = {};
  for (const [wfId, sid] of Object.entries(lastSessionByWorkflow)) {
    if (sid !== sessionId) nextLast[wfId] = sid;
  }
  lastSessionByWorkflow = nextLast;
  persistLastSessionByWorkflow(nextLast);

  if (activeSessionId === sessionId) {
    const fallbackSid = currentWorkflowState.workflowId
      ? pickBestSessionForWorkflow(currentWorkflowState.workflowId)
      : summariesState[0]?.session_id ?? null;
    if (fallbackSid && fallbackSid !== sessionId) {
      activeSessionId = fallbackSid;
      persistSessionId(fallbackSid);
      commit();
      if (!getOrCreateBucket(fallbackSid).hydrated) {
        void hydrateSessionFromBackend(fallbackSid, { force: true });
      }
    } else {
      const freshSid = generateSessionId(sessionId);
      buckets.set(freshSid, { ...createEmptyBucket(freshSid), hydrated: true });
      activeSessionId = freshSid;
      persistSessionId(freshSid);
      commit();
    }
  } else {
    commit();
  }
  notifyInfo("已删除编排助手历史会话");
}

/**
 * 清空并删除当前会话（兼容保留接口；前端「新对话」按钮已改为 `startNewStudioCopilotSession`）。
 */
export async function resetStudioCopilotSession(): Promise<void> {
  const prevSid = activeSessionId;
  interruptedBySession.add(prevSid);
  inFlightBySession.delete(prevSid);
  hydrateSeqBySession.delete(prevSid);
  const nextSid = generateSessionId(prevSid);
  buckets.delete(prevSid);
  buckets.set(nextSid, { ...createEmptyBucket(nextSid), hydrated: true });
  summariesState = summariesState.filter((s) => s.session_id !== prevSid);
  activeSessionId = nextSid;
  persistSessionId(nextSid);
  commit();

  await api.studioCopilotReset(prevSid).catch(() => {});
  notifyInfo("已开启新的编排助手会话");
}

/** 仅用于单元测试：彻底重置模块状态与持久化缓存。 */
export function resetStudioCopilotStoreForTests(sessionId?: string): void {
  listeners.clear();
  buckets.clear();
  inFlightBySession.clear();
  hydrateSeqBySession.clear();
  interruptedBySession.clear();
  nextMsgId = 1;
  turnSeq = 0;
  globalHydrateSeq = 0;
  studioPageVisible = false;
  latestCurrentYaml = "";
  openState = false;
  expandedState = false;
  drawerViewState = "chat";
  historyScopeState = "workflow";
  historyLoadingState = false;
  summariesState = [];
  currentWorkflowState = { ...EMPTY_WORKFLOW_CTX };
  lastSessionByWorkflow = {};
  selectedRuntimeId = "";
  selectedModelId = "";
  selectedEffort = "";
  globalHydrated = false;
  hasInitializedWorkflow = false;

  removeStorageItem(SESSION_ID_STORAGE_KEY);
  removeStorageItem(LAST_BY_WORKFLOW_STORAGE_KEY);

  activeSessionId = sessionId ?? "studio-test";
  buckets.set(activeSessionId, createEmptyBucket(activeSessionId));
  cachedSnapshot = buildSnapshot();
}

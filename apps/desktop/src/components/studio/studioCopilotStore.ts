/**
 * 编排工坊智能体助手（Studio Copilot）全局状态存储。
 *
 * 解决切换页面（卸载 `StudioCopilotDrawer` / `WorkflowStudioView`）、刷新 WebView
 * 或重启应用后，进行中的编排对话、流式输出、排队消息与变更提案丢失的问题。
 * 架构与 `flowSessionStore.ts` 保持一致：模块级单例状态 + React 19 `useSyncExternalStore`。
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

export interface StudioCopilotSnapshot {
  sessionId: string;
  open: boolean;
  expanded: boolean;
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
  selectedRuntimeId: string;
  selectedModelId: string;
  selectedEffort: string;
  hydrated: boolean;
}

function readPersistedSessionId(): string | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    const raw = window.localStorage.getItem(SESSION_ID_STORAGE_KEY);
    return raw && raw.trim() ? raw.trim() : null;
  } catch {
    return null;
  }
}

function persistSessionId(sessionId: string): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.setItem(SESSION_ID_STORAGE_KEY, sessionId);
  } catch {
    // 忽略本地存储配额或隐私模式异常
  }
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

function createInitialSnapshot(sessionId?: string): StudioCopilotSnapshot {
  return {
    sessionId: sessionId ?? readPersistedSessionId() ?? generateSessionId(),
    open: false,
    expanded: false,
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
    selectedRuntimeId: "",
    selectedModelId: "",
    selectedEffort: "",
    hydrated: false,
  };
}

let state: StudioCopilotSnapshot = createInitialSnapshot();
const listeners = new Set<() => void>();
let nextMsgId = 1;
let turnSeq = 0;
let inFlightTurnToken: number | null = null;
let hydrateSeq = 0;
let interruptedByUser = false;
let studioPageVisible = false;
let latestCurrentYaml = "";

function emitChange(): void {
  for (const listener of listeners) {
    listener();
  }
}

function setState(updater: (cur: StudioCopilotSnapshot) => StudioCopilotSnapshot): void {
  const next = updater(state);
  if (next === state) return;
  state = next;
  emitChange();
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
  return state;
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
  // 若回到编排工坊时对话窗本身处于展开状态，视为已查看新提案
  if (visible && state.open && state.hasUnreadProposal) {
    setState((cur) => (cur.hasUnreadProposal ? { ...cur, hasUnreadProposal: false } : cur));
  }
}

/** 同步当前画布 YAML（用于排队消息自动出队发送时携带最新草稿）。 */
export function setStudioCopilotCurrentYaml(yamlText: string): void {
  latestCurrentYaml = yamlText;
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

/** 将后端的活跃流式轮次快照重建为前端 `LiveStreamingTurn`。 */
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

/** 将后端历史轮次转换为 `MessagesTimeline` 可渲染的 `TranscriptItemRecord[]`。 */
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
  options?: { markUnreadIfNewProposal?: boolean }
): void {
  const resolvedSid = snap.session_id?.trim() || state.sessionId;
  persistSessionId(resolvedSid);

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

  let nextProposal = state.proposal;
  let nextHasUnread = state.hasUnreadProposal;
  let nextProposalExpanded = state.proposalExpanded;

  if (snap.latest_proposal) {
    const lp = snap.latest_proposal;
    const isSame =
      state.proposal &&
      state.proposal.proposedYaml === lp.proposed_yaml &&
      (state.proposal.seq === lp.seq || state.proposal.applied);
    if (isSame && state.proposal) {
      nextProposal =
        state.proposal.seq === undefined ? { ...state.proposal, seq: lp.seq } : state.proposal;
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
      if (options?.markUnreadIfNewProposal && (!studioPageVisible || !state.open)) {
        nextHasUnread = true;
      }
    }
  } else if (resolvedSid !== state.sessionId) {
    nextProposal = null;
    nextProposalExpanded = false;
  }

  setState((cur) => ({
    ...cur,
    sessionId: resolvedSid,
    workspaceDir: snap.workspace_dir || cur.workspaceDir,
    messages: rebuiltMessages,
    liveTurn,
    isBusy: busy,
    proposal: nextProposal,
    proposalExpanded: nextProposalExpanded,
    hasUnreadProposal: nextHasUnread,
    pendingApprovals: snap.pending_approvals ?? [],
    selectedRuntimeId: cur.selectedRuntimeId || snap.runtime_id || "",
    selectedModelId: cur.selectedModelId || snap.model_id || "",
    hydrated: true,
  }));
}

/**
 * 从后端恢复编排助手会话历史、活跃流式缓冲与最新变更提案。
 * 在应用启动（后端就绪）时调用一次，并在刷新重连后收到 `turn_end` 时自动同步。
 */
export async function hydrateStudioCopilotFromBackend(
  options?: { force?: boolean; markUnreadIfNewProposal?: boolean }
): Promise<void> {
  if (inFlightTurnToken !== null) return;
  if (state.hydrated && !options?.force) return;

  const seq = ++hydrateSeq;
  const reqSid = readPersistedSessionId() ?? state.sessionId;
  try {
    const snap = await api.studioCopilotGetState(reqSid);
    if (seq !== hydrateSeq || inFlightTurnToken !== null) return;
    // 若本地已有内存消息且非强制刷新、后端为空历史且空闲，保留本地状态
    if (
      !options?.force &&
      state.messages.length > 0 &&
      (snap.turns?.length ?? 0) === 0 &&
      !snap.busy
    ) {
      setState((cur) => (cur.hydrated ? cur : { ...cur, hydrated: true }));
      return;
    }
    applyBackendSnapshot(snap, {
      markUnreadIfNewProposal: options?.markUnreadIfNewProposal,
    });
  } catch {
    if (seq === hydrateSeq) {
      setState((cur) => (cur.hydrated ? cur : { ...cur, hydrated: true }));
    }
  }
}

/** 全局消费 `zeroflow://studio-copilot-approval` 事件，实时同步编排助手待处理提问与权限审批。 */
export function ingestStudioCopilotApproval(payload: StudioCopilotApprovalEventPayload): void {
  if (!payload || payload.session_id !== state.sessionId) return;
  const nextApprovals = Array.isArray(payload.approvals) ? payload.approvals : [];
  setState((cur) => ({
    ...cur,
    pendingApprovals: nextApprovals,
  }));
}

/** 提交编排助手独立审批通道的提问回答或权限裁决，唤醒挂起的 `zf_ask` / `zf_permission_request`。 */
export async function submitStudioCopilotApproval(
  approvalId: string,
  verdict: ApprovalVerdict
): Promise<void> {
  const sid = state.sessionId;
  await api.studioCopilotSubmitApproval(sid, approvalId, verdict);
  setState((cur) =>
    cur.sessionId === sid
      ? {
          ...cur,
          pendingApprovals: cur.pendingApprovals.filter((a) => a.approval_id !== approvalId),
        }
      : cur
  );
}

/** 全局消费 `zeroflow://studio-copilot-delta` 事件。 */
export function ingestStudioCopilotDelta(payload: StudioCopilotDeltaPayload): void {
  if (!payload || payload.session_id !== state.sessionId) return;

  if (payload.role === "turn_end") {
    // 若本页面存在在途 Promise，交由 `sendStudioCopilotMessage` 统一落盘更新，避免重复插入消息
    if (inFlightTurnToken !== null) return;
    setState((cur) => ({
      ...cur,
      liveTurn: null,
      isBusy: false,
    }));
    void hydrateStudioCopilotFromBackend({
      force: true,
      markUnreadIfNewProposal: true,
    });
    return;
  }

  // 若本地 Promise 已结束且尚未收到下一次发送，仍持续拼接以兼容刷新重连的活跃轮次
  setState((cur) => ({
    ...cur,
    isBusy: true,
    liveTurn: applyStudioDelta(cur.liveTurn, payload),
  }));
}

/** 在运行时列表就绪且尚未选择运行时时，自动补齐默认运行时/模型/思考等级。 */
export function ensureStudioCopilotDefaultRuntime(runtimeConfigs: RuntimeView[]): void {
  if (state.selectedRuntimeId) return;
  const ready = runtimeConfigs.filter((r) => r.enabled && r.status === "ready");
  const first = ready[0];
  if (!first) return;
  setState((cur) => {
    if (cur.selectedRuntimeId) return cur;
    return {
      ...cur,
      selectedRuntimeId: first.runtime_id,
      selectedModelId: first.default_model ?? first.scan?.models?.[0]?.id ?? "",
      selectedEffort: first.default_reasoning_effort ?? "",
    };
  });
}

export function setStudioCopilotRuntimeSelection(
  runtimeId: string,
  modelId: string,
  effort?: string
): void {
  setState((cur) => ({
    ...cur,
    selectedRuntimeId: runtimeId,
    selectedModelId: modelId,
    selectedEffort: effort !== undefined ? effort : cur.selectedEffort,
  }));
}

export function setStudioCopilotEffort(effort: string): void {
  setState((cur) => (cur.selectedEffort === effort ? cur : { ...cur, selectedEffort: effort }));
}

export function setStudioCopilotOpen(open: boolean): void {
  setState((cur) => {
    const nextUnread = open ? false : cur.hasUnreadProposal;
    if (cur.open === open && cur.hasUnreadProposal === nextUnread) return cur;
    return {
      ...cur,
      open,
      hasUnreadProposal: nextUnread,
    };
  });
}

export function setStudioCopilotExpanded(expanded: boolean): void {
  setState((cur) => (cur.expanded === expanded ? cur : { ...cur, expanded }));
}

export function setStudioCopilotProposalExpanded(expanded: boolean): void {
  setState((cur) =>
    cur.proposalExpanded === expanded ? cur : { ...cur, proposalExpanded: expanded }
  );
}

export function setStudioCopilotShowYamlPreview(show: boolean): void {
  setState((cur) => (cur.showYamlPreview === show ? cur : { ...cur, showYamlPreview: show }));
}

export function markStudioCopilotProposalApplied(): void {
  setState((cur) => {
    if (!cur.proposal) return cur;
    return {
      ...cur,
      proposal: { ...cur.proposal, applied: true },
      proposalExpanded: false,
      hasUnreadProposal: false,
    };
  });
}

export function dismissStudioCopilotProposal(): void {
  setState((cur) => (cur.proposal === null ? cur : { ...cur, proposal: null }));
}

export function clearStudioCopilotUnread(): void {
  setState((cur) => (cur.hasUnreadProposal ? { ...cur, hasUnreadProposal: false } : cur));
}

export function queueStudioCopilotMessage(payload: {
  text: string;
  attachments: ChatAttachment[];
}): void {
  interruptedByUser = false;
  const item: QueuedFollowupItem = {
    id: `studio-q-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    text: payload.text,
    attachments: payload.attachments,
    createdAt: Date.now(),
  };
  setState((cur) => ({
    ...cur,
    queuedMessages: [...cur.queuedMessages, item],
  }));
}

export function removeStudioCopilotQueuedMessage(id: string): void {
  setState((cur) => ({
    ...cur,
    queuedMessages: cur.queuedMessages.filter((q) => q.id !== id),
  }));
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
  setState((cur) => {
    if (cur.sessionId !== sessionId) return cur;
    return {
      ...cur,
      messages: [...cur.messages, rec],
    };
  });
  return id;
}

/**
 * 发起一轮编排助手对话。
 * 请求生命周期独立于组件挂载状态，切换页面后仍可正常接收流式增量、保存结果与提案并自动消费排队消息。
 */
export async function sendStudioCopilotMessage(params: {
  text: string;
  attachments: ChatAttachment[];
  currentYaml?: string;
}): Promise<void> {
  const trimmed = params.text.trim();
  if (!trimmed || state.isBusy || inFlightTurnToken !== null) return;

  interruptedByUser = false;
  const reqSessionId = state.sessionId;
  const reqRuntimeId = state.selectedRuntimeId;
  const reqModelId = state.selectedModelId;
  const reqEffort = state.selectedEffort;
  const reqYaml = params.currentYaml !== undefined ? params.currentYaml : latestCurrentYaml;
  latestCurrentYaml = reqYaml;
  persistSessionId(reqSessionId);

  const myToken = ++turnSeq;
  inFlightTurnToken = myToken;

  const humanMsgId = appendMessageRecord(
    reqSessionId,
    "human",
    trimmed,
    { attachments: params.attachments },
    reqRuntimeId || undefined,
    reqModelId || null
  );

  setState((cur) => ({
    ...cur,
    isBusy: true,
    hydrated: true,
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
    });

    // 若本轮期间用户已重置并开启新会话，丢弃过期响应以免污染新会话
    if (inFlightTurnToken !== myToken || state.sessionId !== reqSessionId) return;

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
      setState((cur) => {
        if (cur.sessionId !== reqSessionId) return cur;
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

    const unread = Boolean(res.proposed_yaml) && (!studioPageVisible || !state.open);

    setState((cur) => {
      if (cur.sessionId !== reqSessionId) return cur;
      return {
        ...cur,
        workspaceDir: res.workspace_dir || cur.workspaceDir,
        liveTurn: null,
        messages: [...cur.messages, assistantRec],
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
      };
    });

    if (!res.proposed_yaml && res.warnings.length > 0) {
      notifyWarn(res.warnings[0]);
    }
    shouldDequeueNext = !res.interrupted && !interruptedByUser;
  } catch (err) {
    if (inFlightTurnToken !== myToken || state.sessionId !== reqSessionId) return;
    setState((cur) => (cur.sessionId === reqSessionId ? { ...cur, liveTurn: null } : cur));
    appendMessageRecord(
      reqSessionId,
      "system",
      `编排助手调用失败：${String(err)}`,
      { is_error: true },
      reqRuntimeId || undefined,
      reqModelId || null
    );
  } finally {
    if (inFlightTurnToken === myToken) {
      inFlightTurnToken = null;
      setState((cur) => (cur.sessionId === reqSessionId ? { ...cur, isBusy: false } : cur));
    }
  }

  // 在 store 层自动出队下一条追加消息，避免依赖组件挂载态
  if (
    shouldDequeueNext &&
    !interruptedByUser &&
    state.sessionId === reqSessionId &&
    state.queuedMessages.length > 0 &&
    inFlightTurnToken === null &&
    !state.isBusy
  ) {
    const [nextItem, ...rest] = state.queuedMessages;
    setState((cur) => ({ ...cur, queuedMessages: rest }));
    void sendStudioCopilotMessage({
      text: nextItem.text,
      attachments: nextItem.attachments,
      currentYaml: latestCurrentYaml,
    });
  }
}

export function interruptStudioCopilot(): void {
  interruptedByUser = true;
  void api.studioCopilotInterrupt(state.sessionId).catch(() => {});
}

export async function resetStudioCopilotSession(): Promise<void> {
  const prevSid = state.sessionId;
  interruptedByUser = true;
  inFlightTurnToken = null;
  hydrateSeq += 1;
  const nextSid = generateSessionId(prevSid);
  persistSessionId(nextSid);

  setState((cur) => ({
    ...cur,
    sessionId: nextSid,
    messages: [],
    queuedMessages: [],
    liveTurn: null,
    isBusy: false,
    proposal: null,
    proposalExpanded: false,
    showYamlPreview: false,
    hasUnreadProposal: false,
    pendingApprovals: [],
    hydrated: true,
  }));

  await api.studioCopilotReset(prevSid).catch(() => {});
  notifyInfo("已开启新的编排助手会话");
}

/** 仅用于单元测试：彻底重置模块状态与持久化缓存。 */
export function resetStudioCopilotStoreForTests(sessionId?: string): void {
  listeners.clear();
  nextMsgId = 1;
  turnSeq = 0;
  inFlightTurnToken = null;
  hydrateSeq = 0;
  interruptedByUser = false;
  studioPageVisible = false;
  latestCurrentYaml = "";
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.removeItem(SESSION_ID_STORAGE_KEY);
    }
  } catch {
    // 忽略存储异常
  }
  state = createInitialSnapshot(sessionId ?? "studio-test");
}

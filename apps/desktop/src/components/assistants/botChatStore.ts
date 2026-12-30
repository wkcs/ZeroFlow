/**
 * 助手 1v1 与外部 IM 会话模块级状态 Store：
 * - 组件卸载（切换左侧导航页）后仍完整保留会话记录、在途请求与上次选中项；
 * - 严格按 `(botId, sessionScope)` 隔离消息缓存与流式思考/工具态，绝不混排、绝不串台；
 * - 默认选中 `desktop:main`，外部 IM 私聊与群 @ 线程按独立会话切换查看，平台名称动态源自通道插件。
 */
import { useSyncExternalStore } from "react";
import { api } from "../../api";
import type { AgentStreamDeltaPayload, LiveStreamingTurn } from "../chat/chatTypes";
import { applyDeltaBatchToLiveTurn } from "../chat/liveTurnDelta";
import type {
  BotMessageRecord,
  BotSessionScopeSummary,
  ChannelPluginInfo,
  TranscriptItemRecord,
} from "../../types";

export type AssistantSelectionKind = "bot" | "room";

export interface BotChatSelection {
  kind: AssistantSelectionKind;
  botId: string | null;
  roomId: string | null;
}

export interface BotChatStoreSnapshot {
  transcriptsByScope: Record<string, TranscriptItemRecord[]>;
  loadedScopes: Record<string, boolean>;
  activeScopeByBot: Record<string, string>;
  scopesByBot: Record<string, BotSessionScopeSummary[]>;
  liveTurnByScope: Record<string, LiveStreamingTurn | undefined>;
  sendingByTarget: Record<string, boolean>;
  lastSelection: BotChatSelection;
}

export const DESKTOP_SCOPE = "desktop:main";

export function makeBotScopeKey(botId: string, scope: string): string {
  return `${botId}::${scope || DESKTOP_SCOPE}`;
}

let state: BotChatStoreSnapshot = {
  transcriptsByScope: {},
  loadedScopes: {},
  activeScopeByBot: {},
  scopesByBot: {},
  liveTurnByScope: {},
  sendingByTarget: {},
  lastSelection: {
    kind: "bot",
    botId: null,
    roomId: null,
  },
};

let nextOptimisticId = -1;
const listeners = new Set<() => void>();

function emit() {
  for (const listener of listeners) {
    listener();
  }
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot(): BotChatStoreSnapshot {
  return state;
}

/** 通用解析通道插件简称（彻底不硬编码特定 IM 平台）。 */
function resolveChannelShortLabel(
  channelKind: string | null | undefined,
  channelPlugins: ChannelPluginInfo[]
): string {
  const kind = channelKind?.trim().toLowerCase() ?? "";
  if (!kind) return "IM";
  const matched = channelPlugins.find((p) => p.kind.toLowerCase() === kind);
  if (matched?.display_name) {
    // 取简洁平台名（如「飞书 / Lark 多机器人通道」→「飞书 / Lark」）
    return matched.display_name
      .replace(/多机器人通道|通道|机器人/g, "")
      .trim() || matched.display_name;
  }
  return kind;
}

/** 平台无关地将结构化 `BotSessionScopeSummary` 渲染为清晰的主标题（优先真实用户名/群名，避免被长平台前缀截断）。 */
export function formatBotScopeLabel(
  summary: BotSessionScopeSummary,
  channelPlugins: ChannelPluginInfo[]
): string {
  if (summary.scope_kind === "desktop" || summary.session_scope === DESKTOP_SCOPE) {
    return "桌面端";
  }
  const channelLabel = resolveChannelShortLabel(summary.channel_kind, channelPlugins);
  const displayName = summary.display_name?.trim() || "";
  const rawTail = summary.external_target_id?.trim() || "";
  const shortTail = rawTail.length > 12 ? rawTail.slice(0, 12) : rawTail;

  if (summary.scope_kind === "dm") {
    return displayName || shortTail || `${channelLabel}私聊`;
  }
  if (summary.scope_kind === "group") {
    return displayName || shortTail || `${channelLabel}群聊`;
  }
  if (summary.scope_kind === "thread") {
    if (displayName) return `${displayName} · 话题`;
    return shortTail ? `话题 ${shortTail}` : `${channelLabel}话题`;
  }
  if (summary.scope_kind === "routine") {
    return displayName || rawTail || "定时例程";
  }
  return displayName || shortTail || channelLabel;
}

/** 生成会话线程低调副标题（表达来源类型与平台）。 */
export function formatBotScopeSubtitle(
  summary: BotSessionScopeSummary,
  channelPlugins: ChannelPluginInfo[]
): string {
  if (summary.scope_kind === "desktop" || summary.session_scope === DESKTOP_SCOPE) {
    return "本地主会话";
  }
  const channelLabel = resolveChannelShortLabel(summary.channel_kind, channelPlugins);
  // 英文/数字结尾（如「飞书 / Lark」）与中文后缀之间留一个半角空格，排版更舒展
  const sep = /[A-Za-z0-9]$/.test(channelLabel) ? " " : "";
  switch (summary.scope_kind) {
    case "dm":
      return `${channelLabel}${sep}私聊`;
    case "group":
      return `${channelLabel}${sep}群聊`;
    case "thread":
      return `${channelLabel}${sep}话题`;
    case "routine":
      return "定时 / 事件例程";
    default:
      return channelLabel;
  }
}

/** 判断指定助手当前是否有任意会话线程处于流式思考中（供左栏指示）。 */
export function isBotWorking(snapshot: BotChatStoreSnapshot, botId: string): boolean {
  const prefix = `${botId}::`;
  for (const [k, turn] of Object.entries(snapshot.liveTurnByScope)) {
    if (k.startsWith(prefix) && turn) return true;
  }
  return false;
}

/** 判断指定助手的某一条独立会话线程是否正在流式思考中。 */
export function isBotScopeWorking(
  snapshot: BotChatStoreSnapshot,
  botId: string,
  scope: string
): boolean {
  return Boolean(snapshot.liveTurnByScope[makeBotScopeKey(botId, scope)]);
}

function toTranscriptItem(rec: BotMessageRecord): TranscriptItemRecord {
  return {
    id: rec.id,
    flow_id: `bot:${rec.bot_id}`,
    channel: "plain",
    node_key: null,
    attempt: 1,
    role: rec.role,
    runtime_id: rec.runtime_id ?? null,
    model_id: rec.model_id ?? null,
    content: rec.content,
    metadata_json: rec.metadata_json || "{}",
    created_at: rec.created_at,
  };
}

function appendOptimisticItem(
  scopeKey: string,
  item: Omit<TranscriptItemRecord, "id">
): TranscriptItemRecord {
  const full: TranscriptItemRecord = { id: nextOptimisticId--, ...item };
  state = {
    ...state,
    transcriptsByScope: {
      ...state.transcriptsByScope,
      [scopeKey]: [...(state.transcriptsByScope[scopeKey] ?? []), full],
    },
  };
  emit();
  return full;
}

export function setLastAssistantSelection(patch: Partial<BotChatSelection>) {
  const next: BotChatSelection = { ...state.lastSelection, ...patch };
  if (
    next.kind === state.lastSelection.kind &&
    next.botId === state.lastSelection.botId &&
    next.roomId === state.lastSelection.roomId
  ) {
    return;
  }
  state = { ...state, lastSelection: next };
  emit();
}

export function setTargetSending(targetKey: string, busy: boolean) {
  if (Boolean(state.sendingByTarget[targetKey]) === busy) return;
  const next = { ...state.sendingByTarget };
  if (busy) {
    next[targetKey] = true;
  } else {
    delete next[targetKey];
  }
  state = { ...state, sendingByTarget: next };
  emit();
}

/** 切换某个助手当前查看的独立会话线程并立即拉取该线程消息。 */
export function setBotActiveScope(botId: string, scope: string): void {
  if (!botId) return;
  const normalized = scope.trim() || DESKTOP_SCOPE;
  if ((state.activeScopeByBot[botId] ?? DESKTOP_SCOPE) === normalized) return;
  state = {
    ...state,
    activeScopeByBot: {
      ...state.activeScopeByBot,
      [botId]: normalized,
    },
  };
  emit();
  void hydrateBotMessages(botId, true, normalized);
}

/** 拉取指定助手的全部独立会话线程列表。 */
export async function hydrateBotScopes(botId: string): Promise<void> {
  if (!botId) return;
  try {
    const scopes = await api.listBotSessionScopes(botId);
    state = {
      ...state,
      scopesByBot: {
        ...state.scopesByBot,
        [botId]: scopes,
      },
    };
    emit();
  } catch {
    // 忽略瞬时读取异常
  }
}

/** 批量合入来自全局 `zeroflow://agent-delta` 的流式思考与工具调用增量，按 `(botId, session_scope)` 严格隔离。 */
export function ingestBotDeltaBatch(batch: AgentStreamDeltaPayload[]): void {
  if (batch.length === 0) return;
  const byScopeKey = new Map<string, AgentStreamDeltaPayload[]>();
  for (const d of batch) {
    if (!d.flow_id.startsWith("bot:")) continue;
    const botId = d.flow_id.slice(4);
    if (!botId) continue;
    const scope = d.session_scope?.trim() || DESKTOP_SCOPE;
    const scopeKey = makeBotScopeKey(botId, scope);
    const list = byScopeKey.get(scopeKey);
    if (list) {
      list.push(d);
    } else {
      byScopeKey.set(scopeKey, [d]);
    }
  }
  if (byScopeKey.size === 0) return;

  let nextLive = state.liveTurnByScope;
  let changed = false;
  for (const [scopeKey, scopeBatch] of byScopeKey.entries()) {
    const hasTurnEnd = scopeBatch.some((d) => d.role === "turn_end");
    const filtered = scopeBatch.filter((d) => d.role !== "turn_end");
    if (filtered.length > 0) {
      const updated = applyDeltaBatchToLiveTurn(nextLive[scopeKey] ?? null, filtered);
      if (!changed) {
        nextLive = { ...nextLive };
        changed = true;
      }
      nextLive[scopeKey] = updated;
    }
    if (hasTurnEnd && nextLive[scopeKey] !== undefined) {
      if (!changed) {
        nextLive = { ...nextLive };
        changed = true;
      }
      delete nextLive[scopeKey];
    }
  }
  if (changed) {
    state = { ...state, liveTurnByScope: nextLive };
    emit();
  }
}

/** 从后端 SQLite 严格拉取指定 `(botId, scope)` 的历史消息与该助手的独立会话线程清单。 */
export async function hydrateBotMessages(
  botId: string,
  force = false,
  explicitScope?: string
): Promise<void> {
  if (!botId) return;
  const scope = explicitScope?.trim() || state.activeScopeByBot[botId] || DESKTOP_SCOPE;
  const scopeKey = makeBotScopeKey(botId, scope);
  const targetKey = `bot:${scopeKey}`;
  if (!force && state.sendingByTarget[targetKey]) {
    return;
  }
  try {
    const [records, scopes] = await Promise.all([
      api.listBotMessages(botId, scope, 200),
      api.listBotSessionScopes(botId).catch(() => state.scopesByBot[botId] ?? []),
    ]);
    if (!force && state.sendingByTarget[targetKey]) return;
    state = {
      ...state,
      transcriptsByScope: {
        ...state.transcriptsByScope,
        [scopeKey]: records.map(toTranscriptItem),
      },
      scopesByBot: {
        ...state.scopesByBot,
        [botId]: scopes,
      },
      loadedScopes: {
        ...state.loadedScopes,
        [scopeKey]: true,
      },
    };
    emit();
  } catch {
    // 忽略瞬时读取失败，保留已有内存消息
  }
}

/** 在桌面端主会话（`desktop:main`）独立发送消息并维护专属流式状态。 */
export async function sendBotMessageInStore(params: {
  botId: string;
  text: string;
  runtimeId: string;
  modelId: string | null;
}): Promise<void> {
  const { botId, text, runtimeId, modelId } = params;
  const trimmed = text.trim();
  const sendScope = DESKTOP_SCOPE;
  const scopeKey = makeBotScopeKey(botId, sendScope);
  const targetKey = `bot:${scopeKey}`;
  if (!botId || !trimmed || state.sendingByTarget[targetKey]) return;

  appendOptimisticItem(scopeKey, {
    flow_id: `bot:${botId}`,
    channel: "plain",
    node_key: null,
    attempt: 1,
    role: "human",
    runtime_id: null,
    model_id: null,
    content: trimmed,
    metadata_json: "{}",
    created_at: new Date().toISOString(),
  });

  state = {
    ...state,
    sendingByTarget: { ...state.sendingByTarget, [targetKey]: true },
    liveTurnByScope: {
      ...state.liveTurnByScope,
      [scopeKey]: {
        runtime_id: runtimeId || "default",
        model_id: modelId || null,
        startedAt: Date.now(),
        thinking: "",
        thinkingStartedAt: null,
        thinkingDoneAt: null,
        tool_calls: [],
        child_nodes: [],
        work_entries: [],
        content: "",
        statusText: "正在思考…",
        warnings: [],
      },
    },
  };
  emit();

  try {
    await api.chatWithBot({
      bot_id: botId,
      message: trimmed,
      session_scope: sendScope,
      profile: "interactive",
    });
  } catch (e) {
    appendOptimisticItem(scopeKey, {
      flow_id: `bot:${botId}`,
      channel: "plain",
      node_key: null,
      attempt: 1,
      role: "system",
      runtime_id: null,
      model_id: null,
      content: `调用失败：${String(e)}`,
      metadata_json: "{}",
      created_at: new Date().toISOString(),
    });
  } finally {
    const nextSending = { ...state.sendingByTarget };
    delete nextSending[targetKey];
    const nextLive = { ...state.liveTurnByScope };
    delete nextLive[scopeKey];
    state = {
      ...state,
      sendingByTarget: nextSending,
      liveTurnByScope: nextLive,
    };
    emit();
    await hydrateBotMessages(botId, true, sendScope);
  }
}

/** 独立执行一次自检，结果落入 `desktop:main` 会话线程。 */
export async function runBotHeartbeatInStore(botId: string): Promise<void> {
  const scopeKey = makeBotScopeKey(botId, DESKTOP_SCOPE);
  const targetKey = `bot:${scopeKey}`;
  if (!botId || state.sendingByTarget[targetKey]) return;

  setTargetSending(targetKey, true);
  try {
    const res = await api.runBotHeartbeat(botId);
    await hydrateBotMessages(botId, true, DESKTOP_SCOPE);
    if (!state.transcriptsByScope[scopeKey]?.length) {
      appendOptimisticItem(scopeKey, {
        flow_id: `bot:${botId}`,
        channel: "plain",
        node_key: null,
        attempt: 1,
        role: res.silent ? "system" : "assistant",
        runtime_id: res.runtime_id,
        model_id: res.model,
        content: res.silent ? `自检完成：无异常（${res.silence_token}）` : res.output,
        metadata_json: "{}",
        created_at: new Date().toISOString(),
      });
    }
  } finally {
    setTargetSending(targetKey, false);
  }
}

export function useBotChatStore(): BotChatStoreSnapshot {
  return useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
}

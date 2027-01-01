/**
 * 助手 1v1、外部 IM 会话与协作群聊模块级状态 Store：
 * - 组件卸载（切换左侧导航页）后仍完整保留会话记录、在途请求、上次选中项与未读计数；
 * - 严格按 `(botId, sessionScope)` 隔离消息缓存与流式思考/工具态，绝不混排、绝不串台；
 * - 统一计算并持久化助手/群聊的已读水位线与未读消息数（含「是否有人 @ 我」与最新消息预览），
 *   驱动助手左栏头像右上角与主导航「助手」入口的红色圆形未读气泡。
 */
import { useSyncExternalStore } from "react";
import { api } from "../../api";
import type { AgentStreamDeltaPayload, LiveStreamingTurn } from "../chat/chatTypes";
import { applyDeltaBatchToLiveTurn } from "../chat/liveTurnDelta";
import {
  LOCAL_HOST_ID,
  type BotMessageRecord,
  type BotSessionScopeSummary,
  type BotSummaryRecord,
  type ChannelPluginInfo,
  type CollaborationRoomRecord,
  type HostTagged,
  type RoomMentionRef,
  type RoomMessageRecord,
  type RoomStreamDeltaPayload,
  type TranscriptItemRecord,
} from "../../types";
import {
  buildRoomMemberDirectory,
  formatMentionsAsPlainDisplay,
  isRoomMessageMentioningOwner,
  OWNER_MEMBER_ID,
} from "./roomMentions";

export type AssistantSelectionKind = "bot" | "room";

export interface BotChatSelection {
  kind: AssistantSelectionKind;
  botHostId: string | null;
  botId: string | null;
  roomId: string | null;
}

export interface ConversationUnreadSummary {
  count: number;
  hasMentionMe: boolean;
  latestText: string;
  latestAt: string;
}

export interface RoomUpdatedEventPayload {
  room_id?: string;
  message_id?: string;
  sender_kind?: string;
  sender_id?: string;
  mentions_owner?: boolean;
  mentions?: RoomMentionRef[];
  content_preview?: string;
  created_at?: string;
  /** 仅表情反应状态变更时为 true，不计为新未读消息。 */
  reaction_only?: boolean;
}

export interface RoomLiveStream {
  roomId: string;
  botId: string;
  botName: string;
  replyToId?: string | null;
  phase: "started" | "thinking" | "tool" | "delta" | "error";
  content: string;
  statusText: string;
  startedAt: string;
}

export interface BotChatStoreSnapshot {
  transcriptsByScope: Record<string, TranscriptItemRecord[]>;
  loadedScopes: Record<string, boolean>;
  activeScopeByBot: Record<string, string>;
  scopesByBot: Record<string, BotSessionScopeSummary[]>;
  liveTurnByScope: Record<string, LiveStreamingTurn | undefined>;
  /** 按 `roomId -> botId` 存储正在群聊舞台流式输出的助手消息。 */
  roomStreamsByRoom: Record<string, Record<string, RoomLiveStream>>;
  sendingByTarget: Record<string, boolean>;
  lastSelection: BotChatSelection;
  /** 助手页面当前是否处于可见前台（离开时新消息保留红泡且累计到左侧主导航）。 */
  viewVisible: boolean;
  /** 每个 `(botId, sessionScope)` 的未读消息数。 */
  botUnreadByScope: Record<string, number>;
  /** 每个助手汇总后的未读数与最新预览。 */
  botSummaryById: Record<string, ConversationUnreadSummary>;
  /** 每个协作群聊的未读数、是否有人 @ 我与最新预览。 */
  roomSummaryById: Record<string, ConversationUnreadSummary>;
  /** 全部助手与群聊的未读总数。 */
  totalUnread: number;
  /** 是否有任意未读群消息显式 @ 了人类自己。 */
  totalHasMentionMe: boolean;
}

interface ReadCursors {
  botScopes: Record<string, { lastId: number; lastAt: string }>;
  rooms: Record<string, { lastId: string; lastAt: string }>;
}

const READ_CURSORS_STORAGE_KEY = "zeroflow.assistants.read_cursors.v1";
export const DESKTOP_SCOPE = "desktop:main";
export const BOT_KEY_SEP = "::";

/** 构造全球唯一的 Bot 复合键 `${hostId}::${botId}`。 */
export function makeBotKey(hostId: string, botId: string): string {
  const h = hostId.trim();
  const b = botId.trim();
  if (!b) return "";
  if (!h) {
    throw new Error("makeBotKey: hostId 不能为空，禁止静默回退至 local");
  }
  return `${h}${BOT_KEY_SEP}${b}`;
}

/** 解析 Bot 复合键为 `{ hostId, botId }`；不含 `::` 的存量键默认视为 `"local"`。 */
export function parseBotKey(keyOrBotId: string): { hostId: string; botId: string } {
  const trimmed = keyOrBotId.trim();
  if (!trimmed) {
    return { hostId: LOCAL_HOST_ID, botId: "" };
  }
  const sepIdx = trimmed.indexOf(BOT_KEY_SEP);
  if (sepIdx === -1) {
    return { hostId: LOCAL_HOST_ID, botId: trimmed };
  }
  return {
    hostId: trimmed.slice(0, sepIdx),
    botId: trimmed.slice(sepIdx + BOT_KEY_SEP.length),
  };
}

/**
 * 归一化为复合 Bot 键：
 * - 若显式传入 `hostId`，强制构造 `${hostId}::${botKeyOrId}`；
 * - 若未传入且不含 `::`，归一化为 `local::${botKeyOrId}`；
 * - 若已含 `::`，保留原样（畸形空侧抛出错误防串台）。
 */
function normalizeBotKey(botKeyOrId: string, hostId?: string): string {
  const trimmed = botKeyOrId.trim();
  if (!trimmed) return "";
  if (hostId !== undefined) {
    // 若调用方同时传了 hostId 和已经带前缀的 botKey，避免双重拼接
    const parsed = parseBotKey(trimmed);
    const rawId = trimmed.includes(BOT_KEY_SEP) ? parsed.botId : trimmed;
    return makeBotKey(hostId, rawId);
  }
  if (trimmed.includes(BOT_KEY_SEP)) {
    const parsed = parseBotKey(trimmed);
    if (!parsed.hostId.trim() || !parsed.botId.trim()) {
      throw new Error(`normalizeBotKey: 非法复合键 "${botKeyOrId}"`);
    }
    return trimmed;
  }
  return makeBotKey(LOCAL_HOST_ID, trimmed);
}

/**
 * 构造会话隔离键 `${hostId}::${botId}::${scope}`。
 * 兼容旧两参数调用 `makeBotScopeKey(botId, scope)`（默认 `"local"`）与三参数调用。
 */
export function makeBotScopeKey(botKeyOrId: string, scope: string, hostId?: string): string {
  const botKey = normalizeBotKey(botKeyOrId, hostId);
  return `${botKey}${BOT_KEY_SEP}${scope || DESKTOP_SCOPE}`;
}

/** 从 `${hostId}::${botId}::${scope}` 解析出 `{ botKey, scope }`。 */
function splitBotScopeKey(scopeKey: string): { botKey: string; scope: string } | null {
  const lastSep = scopeKey.lastIndexOf(BOT_KEY_SEP);
  if (lastSep <= 0) return null;
  return {
    botKey: scopeKey.slice(0, lastSep),
    scope: scopeKey.slice(lastSep + BOT_KEY_SEP.length),
  };
}

function loadReadCursors(): ReadCursors {
  if (typeof window === "undefined") {
    return { botScopes: {}, rooms: {} };
  }
  try {
    const raw = window.localStorage.getItem(READ_CURSORS_STORAGE_KEY);
    if (!raw) return { botScopes: {}, rooms: {} };
    const parsed = JSON.parse(raw) as Partial<ReadCursors>;
    return {
      botScopes: parsed.botScopes && typeof parsed.botScopes === "object" ? parsed.botScopes : {},
      rooms: parsed.rooms && typeof parsed.rooms === "object" ? parsed.rooms : {},
    };
  } catch {
    return { botScopes: {}, rooms: {} };
  }
}

function persistReadCursors(cursors: ReadCursors): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(READ_CURSORS_STORAGE_KEY, JSON.stringify(cursors));
  } catch {
    // 忽略隐私模式或配额限制异常
  }
}

let readCursors: ReadCursors = loadReadCursors();
let cachedBots: Array<{ hostId: string; summary: BotSummaryRecord }> = [];
let cachedRooms: CollaborationRoomRecord[] = [];
const cachedRoomMessages = new Map<string, RoomMessageRecord[]>();
const cachedBotMessages = new Map<string, BotMessageRecord[]>();
let hydrateSummariesPromise: Promise<void> | null = null;

let state: BotChatStoreSnapshot = {
  transcriptsByScope: {},
  loadedScopes: {},
  activeScopeByBot: {},
  scopesByBot: {},
  liveTurnByScope: {},
  roomStreamsByRoom: {},
  sendingByTarget: {},
  lastSelection: {
    kind: "bot",
    botHostId: LOCAL_HOST_ID,
    botId: null,
    roomId: null,
  },
  viewVisible: false,
  botUnreadByScope: {},
  botSummaryById: {},
  roomSummaryById: {},
  totalUnread: 0,
  totalHasMentionMe: false,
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

/** 清理消息中的思考/工具标签，生成清爽的单行预览文案。 */
function cleanPreviewText(raw: string): string {
  const stripped = raw
    .replace(/<(thinking|thought|tool_call|tool_use|tool_result|function_calls|invoke)>[\s\S]*?<\/\1>/gi, "")
    .replace(/\s+/g, " ")
    .trim();
  return stripped.length > 64 ? `${stripped.slice(0, 64)}…` : stripped;
}

/** 判断一条 Bot 消息是否属于「需要人看」的未读消息。 */
function isBotMessageActionable(msg: BotMessageRecord, scope: string): boolean {
  if (msg.role === "system") {
    // 静默自检无异常留痕不打扰用户
    if (msg.content.trim().startsWith("自检完成：无异常")) return false;
    return true;
  }
  if (scope === DESKTOP_SCOPE) {
    return msg.role === "assistant";
  }
  // 外部 IM 会话线程中的 human 来自外部用户/同事，同样需要人关注
  return msg.role === "assistant" || msg.role === "human";
}

/** 判断一条群聊消息是否属于「需要人看」的未读消息。 */
function isRoomMessageActionable(
  msg: RoomMessageRecord,
  directory: ReturnType<typeof buildRoomMemberDirectory>
): boolean {
  if (msg.sender_kind === "tool") return false;
  if (msg.sender_kind === "human" && msg.sender_id === OWNER_MEMBER_ID) return false;
  if (msg.sender_kind === "system") {
    // 普通建群通知不产生未读红点；错误提醒、防循环交回人类或明确 @ 人的系统消息需要人看
    return (
      msg.sender_id === "error" ||
      msg.sender_id === "moderator" ||
      isRoomMessageMentioningOwner(msg, directory)
    );
  }
  return Boolean(cleanPreviewText(msg.content));
}

function computeBotScopeUnread(
  botKey: string,
  scope: string,
  records: BotMessageRecord[]
): { count: number; latestText: string; latestAt: string } {
  const visibleRecords = records.filter((r) => cleanPreviewText(r.content).length > 0);
  const latest = visibleRecords[visibleRecords.length - 1];
  const latestText = latest ? cleanPreviewText(latest.content) : "";
  const latestAt = latest?.created_at ?? "";

  const scopeKey = makeBotScopeKey(botKey, scope);
  const selectedKey =
    state.lastSelection.kind === "bot" && state.lastSelection.botId
      ? makeBotKey(state.lastSelection.botHostId || LOCAL_HOST_ID, state.lastSelection.botId)
      : "";
  const isCurrentlyViewing =
    state.viewVisible &&
    state.lastSelection.kind === "bot" &&
    selectedKey === botKey &&
    (state.activeScopeByBot[botKey] ?? DESKTOP_SCOPE) === scope;

  if (isCurrentlyViewing) {
    if (latest && latest.id > 0) {
      readCursors.botScopes[scopeKey] = { lastId: latest.id, lastAt: latest.created_at };
      persistReadCursors(readCursors);
    }
    return { count: 0, latestText, latestAt };
  }

  const cursor = readCursors.botScopes[scopeKey];
  let count = 0;
  if (cursor) {
    for (const msg of visibleRecords) {
      const isAfter = msg.id > 0 && cursor.lastId > 0
        ? msg.id > cursor.lastId
        : msg.created_at > cursor.lastAt;
      if (isAfter && isBotMessageActionable(msg, scope)) {
        count += 1;
      }
    }
  } else {
    // 首次无已读水位线时：桌面主会话统计自己最后一次发言之后的助手回复/提醒；外部线程统计最新他人/助手消息
    let startIdx = 0;
    if (scope === DESKTOP_SCOPE) {
      for (let i = visibleRecords.length - 1; i >= 0; i -= 1) {
        if (visibleRecords[i].role === "human") {
          startIdx = i + 1;
          break;
        }
      }
    }
    for (let i = startIdx; i < visibleRecords.length; i += 1) {
      if (isBotMessageActionable(visibleRecords[i], scope)) {
        count += 1;
      }
    }
  }

  return { count, latestText, latestAt };
}

function computeRoomUnread(
  roomId: string,
  records: RoomMessageRecord[]
): ConversationUnreadSummary {
  const directory = buildRoomMemberDirectory(
    [],
    cachedBots.map((entry) =>
      entry.hostId === LOCAL_HOST_ID
        ? entry.summary
        : { ...entry.summary, id: makeBotKey(entry.hostId, entry.summary.id) }
    )
  );
  const visibleRecords = records.filter(
    (m) => m.sender_kind !== "tool" && cleanPreviewText(m.content).length > 0
  );
  const latest = visibleRecords[visibleRecords.length - 1];
  const latestText = latest
    ? cleanPreviewText(formatMentionsAsPlainDisplay(latest.content, directory, latest.mentions))
    : "";
  const latestAt = latest?.created_at ?? "";

  const isCurrentlyViewing =
    state.viewVisible &&
    state.lastSelection.kind === "room" &&
    state.lastSelection.roomId === roomId;

  if (isCurrentlyViewing) {
    if (latest) {
      readCursors.rooms[roomId] = { lastId: latest.id, lastAt: latest.created_at };
      persistReadCursors(readCursors);
    }
    return { count: 0, hasMentionMe: false, latestText, latestAt };
  }

  const cursor = readCursors.rooms[roomId];
  let unreadSlice: RoomMessageRecord[] = [];
  if (cursor) {
    const idx = visibleRecords.findIndex((m) => m.id === cursor.lastId);
    if (idx >= 0) {
      unreadSlice = visibleRecords.slice(idx + 1);
    } else {
      unreadSlice = visibleRecords.filter((m) => m.created_at > cursor.lastAt);
    }
  } else {
    // 首次无水位线：统计自己最后一条发言之后的全部他人/助手消息（未发言则统计需关注消息）
    let startIdx = 0;
    for (let i = visibleRecords.length - 1; i >= 0; i -= 1) {
      const m = visibleRecords[i];
      if (m.sender_kind === "human" && m.sender_id === OWNER_MEMBER_ID) {
        startIdx = i + 1;
        break;
      }
    }
    unreadSlice = visibleRecords.slice(startIdx);
  }

  let count = 0;
  let hasMentionMe = false;
  for (const msg of unreadSlice) {
    if (!isRoomMessageActionable(msg, directory)) continue;
    count += 1;
    if (isRoomMessageMentioningOwner(msg, directory)) {
      hasMentionMe = true;
    }
  }

  return { count, hasMentionMe, latestText, latestAt };
}

/** 重新汇总全部助手与群聊的未读统计、最新预览与全局总红点数。 */
function recomputeAllUnreadSummaries(): void {
  const nextBotUnreadByScope: Record<string, number> = {};
  const nextBotSummaryById: Record<string, ConversationUnreadSummary> = {};
  const nextRoomSummaryById: Record<string, ConversationUnreadSummary> = {};

  const botKeys = new Set<string>(
    cachedBots.map((b) => makeBotKey(b.hostId, b.summary.id))
  );
  for (const key of Object.keys(state.scopesByBot)) {
    botKeys.add(normalizeBotKey(key));
  }
  for (const key of cachedBotMessages.keys()) {
    const parsed = splitBotScopeKey(key);
    if (parsed) botKeys.add(parsed.botKey);
  }

  let totalUnread = 0;
  let totalHasMentionMe = false;

  for (const botKey of botKeys) {
    const scopes = new Set<string>([DESKTOP_SCOPE]);
    for (const s of state.scopesByBot[botKey] ?? []) {
      scopes.add(s.session_scope);
    }
    const prefix = `${botKey}${BOT_KEY_SEP}`;
    for (const key of cachedBotMessages.keys()) {
      if (key.startsWith(prefix)) {
        scopes.add(key.slice(prefix.length));
      }
    }

    let botTotal = 0;
    let latestText = "";
    let latestAt = "";

    for (const scope of scopes) {
      const scopeKey = makeBotScopeKey(botKey, scope);
      const msgs = cachedBotMessages.get(scopeKey) ?? [];
      const info = computeBotScopeUnread(botKey, scope, msgs);
      if (info.count > 0) {
        nextBotUnreadByScope[scopeKey] = info.count;
      }
      botTotal += info.count;
      if (info.latestAt && info.latestAt >= latestAt) {
        latestAt = info.latestAt;
        latestText = info.latestText;
      }
    }

    nextBotSummaryById[botKey] = {
      count: botTotal,
      hasMentionMe: false,
      latestText,
      latestAt,
    };
    // 本机 Bot 同时镜像到裸 botId，兼容存量未迁移读取点
    const parsed = parseBotKey(botKey);
    if (parsed.hostId === LOCAL_HOST_ID && parsed.botId) {
      nextBotSummaryById[parsed.botId] = nextBotSummaryById[botKey];
    }
    totalUnread += botTotal;
  }

  const roomIds = new Set<string>(cachedRooms.map((r) => r.id));
  for (const rid of cachedRoomMessages.keys()) {
    roomIds.add(rid);
  }

  for (const roomId of roomIds) {
    const msgs = cachedRoomMessages.get(roomId) ?? [];
    const info = computeRoomUnread(roomId, msgs);
    nextRoomSummaryById[roomId] = info;
    totalUnread += info.count;
    if (info.hasMentionMe) {
      totalHasMentionMe = true;
    }
  }

  state = {
    ...state,
    botUnreadByScope: nextBotUnreadByScope,
    botSummaryById: nextBotSummaryById,
    roomSummaryById: nextRoomSummaryById,
    totalUnread,
    totalHasMentionMe,
  };
  emit();
}

/** 同步外部加载的本机助手与群聊清单，并确保内存缓存与红点计算对齐。 */
export function registerAssistantsDirectory(
  bots: BotSummaryRecord[],
  rooms: CollaborationRoomRecord[]
): void {
  cachedBots = bots.map((summary) => ({ hostId: LOCAL_HOST_ID, summary }));
  cachedRooms = rooms;
  recomputeAllUnreadSummaries();
}

/** 同步联邦聚合的跨主机助手与本机群聊清单。 */
export function registerFederatedAssistantsDirectory(
  bots: HostTagged<BotSummaryRecord>[],
  rooms: CollaborationRoomRecord[]
): void {
  cachedBots = bots.map((entry) => ({ hostId: entry.host_id, summary: entry.item }));
  cachedRooms = rooms;
  recomputeAllUnreadSummaries();
}

/** 更新「助手」页面可见性；进入且已选中某会话时自动清除该会话未读。 */
export function setAssistantsViewVisible(visible: boolean): void {
  if (state.viewVisible === visible) return;
  state = { ...state, viewVisible: visible };
  if (visible) {
    recomputeAllUnreadSummaries();
  } else {
    emit();
  }
}

/** 显式将某个 `(hostId, botId, scope)` 标记为已读。 */
export function markBotScopeRead(
  botId: string,
  scope?: string,
  hostId: string = LOCAL_HOST_ID
): void {
  if (!botId) return;
  const botKey = normalizeBotKey(botId, hostId);
  const normalized = scope?.trim() || state.activeScopeByBot[botKey] || DESKTOP_SCOPE;
  const scopeKey = makeBotScopeKey(botKey, normalized);
  const msgs = cachedBotMessages.get(scopeKey) ?? [];
  const latest = msgs[msgs.length - 1];
  if (latest && latest.id > 0) {
    readCursors.botScopes[scopeKey] = { lastId: latest.id, lastAt: latest.created_at };
    persistReadCursors(readCursors);
  }
  recomputeAllUnreadSummaries();
}

/** 显式将某个协作群聊标记为已读。 */
export function markRoomRead(roomId: string, explicitMessages?: RoomMessageRecord[]): void {
  if (!roomId) return;
  if (explicitMessages) {
    cachedRoomMessages.set(roomId, explicitMessages);
  }
  const msgs = cachedRoomMessages.get(roomId) ?? [];
  const latest = msgs[msgs.length - 1];
  if (latest) {
    readCursors.rooms[roomId] = { lastId: latest.id, lastAt: latest.created_at };
    persistReadCursors(readCursors);
  }
  recomputeAllUnreadSummaries();
}

/** 更新某个群聊的消息快照并重算未读状态（供 `AssistantsView` 在拉取详情后同步）。 */
export function syncRoomMessagesSnapshot(roomId: string, messages: RoomMessageRecord[]): void {
  if (!roomId) return;
  cachedRoomMessages.set(roomId, messages);
  recomputeAllUnreadSummaries();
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
  if (summary.scope_kind === "room") {
    return displayName || "协作群聊";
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
  if (summary.scope_kind === "room") {
    return "协作群聊";
  }
  const channelLabel = resolveChannelShortLabel(summary.channel_kind, channelPlugins);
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

/** 判断指定主机与助手当前是否有任意会话线程处于流式思考中（供左栏指示）。 */
export function isBotWorking(
  snapshot: BotChatStoreSnapshot,
  botId: string,
  hostId: string = LOCAL_HOST_ID
): boolean {
  const prefix = `${normalizeBotKey(botId, hostId)}${BOT_KEY_SEP}`;
  for (const [k, turn] of Object.entries(snapshot.liveTurnByScope)) {
    if (k.startsWith(prefix) && turn) return true;
  }
  return false;
}

/** 判断指定主机与助手的某一条独立会话线程是否正在流式思考中。 */
export function isBotScopeWorking(
  snapshot: BotChatStoreSnapshot,
  botId: string,
  scope: string,
  hostId: string = LOCAL_HOST_ID
): boolean {
  return Boolean(snapshot.liveTurnByScope[makeBotScopeKey(botId, scope, hostId)]);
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
    next.botHostId === state.lastSelection.botHostId &&
    next.botId === state.lastSelection.botId &&
    next.roomId === state.lastSelection.roomId
  ) {
    return;
  }
  state = { ...state, lastSelection: next };
  recomputeAllUnreadSummaries();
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
export function setBotActiveScope(
  botId: string,
  scope: string,
  hostId: string = LOCAL_HOST_ID
): void {
  if (!botId) return;
  const botKey = normalizeBotKey(botId, hostId);
  const parsed = parseBotKey(botKey);
  const normalized = scope.trim() || DESKTOP_SCOPE;
  if ((state.activeScopeByBot[botKey] ?? DESKTOP_SCOPE) === normalized) {
    markBotScopeRead(parsed.botId, normalized, parsed.hostId);
    return;
  }
  state = {
    ...state,
    activeScopeByBot: {
      ...state.activeScopeByBot,
      [botKey]: normalized,
    },
  };
  recomputeAllUnreadSummaries();
  void hydrateBotMessages(parsed.botId, true, normalized, parsed.hostId);
}

/** 拉取指定主机与助手的全部独立会话线程列表。 */
export async function hydrateBotScopes(
  botId: string,
  hostId: string = LOCAL_HOST_ID
): Promise<void> {
  if (!botId) return;
  const botKey = normalizeBotKey(botId, hostId);
  const parsed = parseBotKey(botKey);
  try {
    const scopes = await api.forHost(parsed.hostId).listBotSessionScopes(parsed.botId);
    state = {
      ...state,
      scopesByBot: {
        ...state.scopesByBot,
        [botKey]: scopes,
      },
    };
    recomputeAllUnreadSummaries();
  } catch {
    // 忽略瞬时读取异常
  }
}

/** 拉取指定单个群聊的最新消息并刷新未读状态。 */
export async function hydrateRoomSummary(roomId: string): Promise<void> {
  if (!roomId) return;
  try {
    const msgs = await api.listRoomMessages(roomId, 50);
    cachedRoomMessages.set(roomId, msgs);
    recomputeAllUnreadSummaries();
  } catch {
    // 忽略瞬时读取异常
  }
}

/** 响应全局 `zeroflow://room-stream-delta` 事件：维护群聊内各助手的实时流式气泡。 */
export function ingestRoomStreamDelta(payload: RoomStreamDeltaPayload): void {
  const roomId = payload?.room_id?.trim();
  const botId = payload?.bot_id?.trim();
  if (!roomId || !botId) return;

  const existingRoom = state.roomStreamsByRoom[roomId] ?? {};
  if (payload.phase === "done" || payload.phase === "error") {
    if (!(botId in existingRoom)) return;
    const nextRoom = { ...existingRoom };
    delete nextRoom[botId];
    const nextAll = { ...state.roomStreamsByRoom };
    if (Object.keys(nextRoom).length === 0) {
      delete nextAll[roomId];
    } else {
      nextAll[roomId] = nextRoom;
    }
    state = { ...state, roomStreamsByRoom: nextAll };
    emit();
    return;
  }

  const prev = existingRoom[botId];
  const shouldReset = Boolean(payload.reset_content);
  const nextContent = shouldReset
    ? ""
    : payload.phase === "delta" && payload.delta
      ? `${prev?.content ?? ""}${payload.delta}`
      : prev?.content ?? "";
  const nextPhase: RoomLiveStream["phase"] = shouldReset
    ? payload.phase
    : payload.phase === "delta" || nextContent.length > 0
      ? "delta"
      : payload.phase;
  const nextStatusText =
    payload.status_text && payload.status_text.trim().length > 0
      ? payload.status_text
      : prev?.statusText || "正在思考…";

  const nextStream: RoomLiveStream = {
    roomId,
    botId,
    botName: payload.bot_name?.trim() || prev?.botName || botId,
    replyToId: payload.reply_to_id ?? prev?.replyToId ?? null,
    phase: nextPhase,
    content: nextContent,
    statusText: nextStatusText,
    startedAt: prev?.startedAt || new Date().toISOString(),
  };

  state = {
    ...state,
    roomStreamsByRoom: {
      ...state.roomStreamsByRoom,
      [roomId]: {
        ...existingRoom,
        [botId]: nextStream,
      },
    },
  };
  emit();
}

/** 响应全局 `zeroflow://room-messages-updated` 事件：刷新目标群聊未读红泡、预览与清理已落库流式气泡。 */
export function ingestRoomUpdatedEvent(payload: RoomUpdatedEventPayload): void {
  const roomId = payload?.room_id?.trim();
  if (!roomId) {
    void hydrateAssistantSummaries();
    return;
  }

  // 当助手正式消息落库后，同步移除同 (roomId, botId) 的流式占位气泡，避免短暂重叠
  if (payload.sender_kind === "bot" && payload.sender_id) {
    const existingRoom = state.roomStreamsByRoom[roomId];
    if (existingRoom && payload.sender_id in existingRoom) {
      const nextRoom = { ...existingRoom };
      delete nextRoom[payload.sender_id];
      const nextAll = { ...state.roomStreamsByRoom };
      if (Object.keys(nextRoom).length === 0) {
        delete nextAll[roomId];
      } else {
        nextAll[roomId] = nextRoom;
      }
      state = { ...state, roomStreamsByRoom: nextAll };
      emit();
    }
  }

  // 仅表情状态更新不重新计未读，仅触发静默数据刷新
  if (payload.reaction_only) {
    return;
  }
  void hydrateRoomSummary(roomId);
}

/** 联邦批量拉取本机与所有在线远端机器的助手及本机群聊消息摘要，刷新未读红泡与最新消息预览。 */
export async function hydrateAssistantSummaries(): Promise<void> {
  if (hydrateSummariesPromise) {
    return hydrateSummariesPromise;
  }
  hydrateSummariesPromise = (async () => {
    try {
      const [federated, rooms] = await Promise.all([
        api.federated.listAssistants().catch(() => ({
          items: cachedBots.map((b) => ({ host_id: b.hostId, item: b.summary })),
          host_errors: [],
        })),
        api.listRooms(false).catch(() => cachedRooms),
      ]);
      cachedBots = federated.items.map((entry) => ({
        hostId: entry.host_id,
        summary: entry.item,
      }));
      cachedRooms = rooms;

      const nextScopesByBot: Record<string, BotSessionScopeSummary[]> = { ...state.scopesByBot };
      await Promise.all([
        ...cachedBots.map(async ({ hostId, summary }) => {
          const botKey = makeBotKey(hostId, summary.id);
          const hostClient = api.forHost(hostId);
          try {
            const scopes = await hostClient.listBotSessionScopes(summary.id);
            nextScopesByBot[botKey] = scopes;
            const scopeSet = new Set<string>([DESKTOP_SCOPE]);
            for (const s of scopes) {
              scopeSet.add(s.session_scope);
            }
            await Promise.all(
              Array.from(scopeSet).map(async (scope) => {
                try {
                  const recs = await hostClient.listBotMessages(summary.id, scope, 50);
                  cachedBotMessages.set(makeBotScopeKey(botKey, scope), recs);
                } catch {
                  // 忽略单个线程读取异常
                }
              })
            );
          } catch {
            // 忽略单个助手摘要异常
          }
        }),
        ...rooms.map(async (r) => {
          try {
            const msgs = await api.listRoomMessages(r.id, 50);
            cachedRoomMessages.set(r.id, msgs);
          } catch {
            // 忽略单个群聊读取异常
          }
        }),
      ]);

      state = { ...state, scopesByBot: nextScopesByBot };
      recomputeAllUnreadSummaries();
    } finally {
      hydrateSummariesPromise = null;
    }
  })();
  return hydrateSummariesPromise;
}

/** 批量合入来自全局 `zeroflow://host-event` 的流式思考与工具调用增量，按 `(hostId, botId, session_scope)` 严格隔离。 */
export function ingestBotDeltaBatch(
  batch: AgentStreamDeltaPayload[],
  hostId: string = LOCAL_HOST_ID
): void {
  if (batch.length === 0) return;
  const normalizedHost = hostId.trim();
  if (!normalizedHost) return;
  const byScopeKey = new Map<string, AgentStreamDeltaPayload[]>();
  for (const d of batch) {
    if (!d.flow_id.startsWith("bot:")) continue;
    const botId = d.flow_id.slice(4);
    if (!botId) continue;
    const scope = d.session_scope?.trim() || DESKTOP_SCOPE;
    const scopeKey = makeBotScopeKey(botId, scope, normalizedHost);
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

/** 从指定主机 SQLite 严格拉取 `(hostId, botId, scope)` 的历史消息与该助手的独立会话线程清单。 */
export async function hydrateBotMessages(
  botId: string,
  force = false,
  explicitScope?: string,
  hostId: string = LOCAL_HOST_ID
): Promise<void> {
  if (!botId) return;
  const botKey = normalizeBotKey(botId, hostId);
  const parsed = parseBotKey(botKey);
  const scope = explicitScope?.trim() || state.activeScopeByBot[botKey] || DESKTOP_SCOPE;
  const scopeKey = makeBotScopeKey(botKey, scope);
  const targetKey = `bot:${scopeKey}`;
  if (!force && state.sendingByTarget[targetKey]) {
    return;
  }
  try {
    const hostClient = api.forHost(parsed.hostId);
    const [records, scopes] = await Promise.all([
      hostClient.listBotMessages(parsed.botId, scope, 200),
      hostClient.listBotSessionScopes(parsed.botId).catch(() => state.scopesByBot[botKey] ?? []),
    ]);
    if (!force && state.sendingByTarget[targetKey]) return;
    cachedBotMessages.set(scopeKey, records);
    state = {
      ...state,
      transcriptsByScope: {
        ...state.transcriptsByScope,
        [scopeKey]: records.map(toTranscriptItem),
      },
      scopesByBot: {
        ...state.scopesByBot,
        [botKey]: scopes,
      },
      loadedScopes: {
        ...state.loadedScopes,
        [scopeKey]: true,
      },
    };
    recomputeAllUnreadSummaries();
  } catch {
    // 忽略瞬时读取失败，保留已有内存消息
  }
}

/** 在指定主机助手的桌面端主会话（`desktop:main`）独立发送消息并维护专属流式状态。 */
export async function sendBotMessageInStore(params: {
  botId: string;
  hostId?: string;
  text: string;
  runtimeId: string;
  modelId: string | null;
  targetHostId?: string | null;
}): Promise<void> {
  const { botId, hostId = LOCAL_HOST_ID, text, runtimeId, modelId, targetHostId } = params;
  const trimmed = text.trim();
  const botKey = normalizeBotKey(botId, hostId);
  const parsed = parseBotKey(botKey);
  const sendScope = DESKTOP_SCOPE;
  const scopeKey = makeBotScopeKey(botKey, sendScope);
  const targetKey = `bot:${scopeKey}`;
  if (!parsed.botId || !trimmed || state.sendingByTarget[targetKey]) return;

  appendOptimisticItem(scopeKey, {
    flow_id: `bot:${parsed.botId}`,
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
        statusText:
          targetHostId && targetHostId !== "local"
            ? `正在经由 ${targetHostId} 思考…`
            : "正在思考…",
        warnings: [],
      },
    },
  };
  emit();

  try {
    await api.forHost(parsed.hostId).sendBotMessage({
      bot_id: parsed.botId,
      message: trimmed,
      session_scope: sendScope,
      profile: "interactive",
      target_host_id: targetHostId?.trim() || null,
    });
  } catch (e) {
    appendOptimisticItem(scopeKey, {
      flow_id: `bot:${parsed.botId}`,
      channel: "plain",
      node_key: null,
      attempt: 1,
      role: "system",
      runtime_id: null,
      model_id: null,
      content: `调用失败：${String(e)}`,
      metadata_json: JSON.stringify({ is_error: true }),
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
    await hydrateBotMessages(parsed.botId, true, sendScope, parsed.hostId);
  }
}

/** 独立执行一次自检，结果落入目标主机对应助手的 `desktop:main` 会话线程。 */
export async function runBotHeartbeatInStore(
  botId: string,
  hostId: string = LOCAL_HOST_ID
): Promise<void> {
  const botKey = normalizeBotKey(botId, hostId);
  const parsed = parseBotKey(botKey);
  const scopeKey = makeBotScopeKey(botKey, DESKTOP_SCOPE);
  const targetKey = `bot:${scopeKey}`;
  if (!parsed.botId || state.sendingByTarget[targetKey]) return;

  setTargetSending(targetKey, true);
  try {
    const res = await api.forHost(parsed.hostId).runBotHeartbeat(parsed.botId);
    await hydrateBotMessages(parsed.botId, true, DESKTOP_SCOPE, parsed.hostId);
    if (!state.transcriptsByScope[scopeKey]?.length) {
      appendOptimisticItem(scopeKey, {
        flow_id: `bot:${parsed.botId}`,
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

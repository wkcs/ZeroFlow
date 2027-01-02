/**
 * 会话未发草稿队列的 `localStorage` 持久化辅助模块。
 *
 * 按 `${hostId}::${flowId}` 复合会话键独立隔离存储，避免切会话或重启桌面端后丢失待发消息；
 * 严格限制每会话最多 20 条、单条文本上限 16KB 与总序列化体积上限，
 * 且仅持久化草稿文本与轻量化附件元数据（严禁写入大体积 base64 / blob URL）。
 */

import type { ChatAttachment, QueuedFollowupItem } from "./chatTypes";

/** 队列持久化键前缀（版本化，便于未来格式演进）。 */
export const FLOW_QUEUE_STORAGE_PREFIX = "zf.chat.queue.v1::";

/** 单会话最多持久化的未发队列条数。 */
export const MAX_PERSISTED_QUEUE_ITEMS = 20;

/** 单条队列消息文本的 UTF-8 字节上限（16KB）。 */
export const MAX_PERSISTED_QUEUE_ITEM_TEXT_BYTES = 16 * 1024;

/** 单会话队列整体 JSON 序列化的 UTF-8 字节上限（256KB）。 */
export const MAX_PERSISTED_QUEUE_TOTAL_BYTES = 256 * 1024;

/** 最小存储接口抽象，兼容浏览器 `localStorage` 与无 DOM 单测环境注入。 */
export interface QueueStorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}

const utf8Encoder = typeof TextEncoder !== "undefined" ? new TextEncoder() : null;

/** 构造指定会话键对应的持久化键名；空会话键返回空串。 */
export function makeFlowQueueStorageKey(sessionKey: string): string {
  const clean = sessionKey.trim();
  if (!clean) return "";
  return `${FLOW_QUEUE_STORAGE_PREFIX}${clean}`;
}

function getDefaultStorage(): QueueStorageLike | null {
  try {
    const candidate = (globalThis as { localStorage?: unknown }).localStorage;
    if (
      candidate &&
      typeof candidate === "object" &&
      typeof (candidate as QueueStorageLike).getItem === "function" &&
      typeof (candidate as QueueStorageLike).setItem === "function" &&
      typeof (candidate as QueueStorageLike).removeItem === "function"
    ) {
      return candidate as QueueStorageLike;
    }
  } catch {
    // 隐私模式或受限沙箱下访问 localStorage 可能抛 SecurityError，静默降级
  }
  return null;
}

function utf8ByteLength(text: string): number {
  if (utf8Encoder) {
    return utf8Encoder.encode(text).length;
  }
  // 极少数无 TextEncoder 运行时兜底估算
  let bytes = 0;
  for (let i = 0; i < text.length; i += 1) {
    const code = text.charCodeAt(i);
    if (code < 0x80) bytes += 1;
    else if (code < 0x800) bytes += 2;
    else if (code >= 0xd800 && code <= 0xdbff) {
      bytes += 4;
      i += 1;
    } else bytes += 3;
  }
  return bytes;
}

/** 按 UTF-8 字节上限截断文本，确保不会把 UTF-16 代理对切裂为非法码元。 */
function truncateUtf8Text(text: string, maxBytes: number): string {
  if (maxBytes <= 0 || !text) return "";
  if (utf8ByteLength(text) <= maxBytes) return text;
  let low = 0;
  let high = text.length;
  while (low < high) {
    const mid = Math.ceil((low + high) / 2);
    if (utf8ByteLength(text.slice(0, mid)) <= maxBytes) {
      low = mid;
    } else {
      high = mid - 1;
    }
  }
  let end = low;
  if (end > 0) {
    const lastCode = text.charCodeAt(end - 1);
    if (lastCode >= 0xd800 && lastCode <= 0xdbff) {
      end -= 1;
    }
  }
  return text.slice(0, end);
}

/** 仅提取可安全落盘的轻量化附件元数据，彻底剔除 base64、缩略图与临时预览 URL。 */
function sanitizeAttachmentForPersistence(raw: unknown): ChatAttachment | null {
  if (!raw || typeof raw !== "object") return null;
  const att = raw as Partial<ChatAttachment>;
  if (typeof att.id !== "string" || !att.id.trim()) return null;
  if (typeof att.name !== "string" || !att.name.trim()) return null;
  if (typeof att.mime !== "string") return null;

  const size = typeof att.size === "number" && Number.isFinite(att.size) && att.size >= 0 ? att.size : 0;
  const cleaned: ChatAttachment = {
    id: att.id,
    name: att.name,
    size,
    mime: att.mime,
  };
  if (att.kind === "image" || att.kind === "text" || att.kind === "file") {
    cleaned.kind = att.kind;
  }
  if (typeof att.relative_path === "string" && att.relative_path.trim()) {
    cleaned.relative_path = att.relative_path;
  }
  if (typeof att.width === "number" && Number.isFinite(att.width) && att.width > 0) {
    cleaned.width = att.width;
  }
  if (typeof att.height === "number" && Number.isFinite(att.height) && att.height > 0) {
    cleaned.height = att.height;
  }
  return cleaned;
}

function sanitizeQueueItemForPersistence(raw: unknown): QueuedFollowupItem | null {
  if (!raw || typeof raw !== "object") return null;
  const item = raw as Partial<QueuedFollowupItem>;
  if (typeof item.id !== "string" || !item.id.trim()) return null;
  if (typeof item.text !== "string") return null;

  const text = truncateUtf8Text(item.text, MAX_PERSISTED_QUEUE_ITEM_TEXT_BYTES);
  const rawAtts = Array.isArray(item.attachments) ? item.attachments : [];
  const attachments: ChatAttachment[] = [];
  for (const att of rawAtts) {
    const cleanAtt = sanitizeAttachmentForPersistence(att);
    if (cleanAtt) attachments.push(cleanAtt);
  }
  if (!text.trim() && attachments.length === 0) return null;

  const createdAt =
    typeof item.createdAt === "number" && Number.isFinite(item.createdAt) ? item.createdAt : 0;
  return {
    id: item.id,
    text,
    attachments,
    createdAt,
  };
}

function sanitizeQueueList(items: readonly unknown[]): QueuedFollowupItem[] {
  const out: QueuedFollowupItem[] = [];
  const seenIds = new Set<string>();
  for (const raw of items) {
    if (out.length >= MAX_PERSISTED_QUEUE_ITEMS) break;
    const clean = sanitizeQueueItemForPersistence(raw);
    if (!clean || seenIds.has(clean.id)) continue;
    seenIds.add(clean.id);
    out.push(clean);
  }
  return out;
}

/**
 * 从 `localStorage` 加载指定会话的未发草稿队列。
 * 当存储不可用、读取异常或 JSON 损坏时静默回退为空数组，绝不抛错。
 */
export function loadPersistedQueue(
  sessionKey: string,
  storage?: QueueStorageLike | null
): QueuedFollowupItem[] {
  const key = makeFlowQueueStorageKey(sessionKey);
  if (!key) return [];
  const target = storage === undefined ? getDefaultStorage() : storage;
  if (!target) return [];
  try {
    const raw = target.getItem(key);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    const list = Array.isArray(parsed)
      ? parsed
      : parsed &&
          typeof parsed === "object" &&
          Array.isArray((parsed as { items?: unknown }).items)
        ? ((parsed as { items: unknown[] }).items)
        : null;
    if (!list) return [];
    return sanitizeQueueList(list);
  } catch {
    return [];
  }
}

/**
 * 将指定会话的未发草稿队列同步写入 `localStorage`。
 * 自动截断条数、单条文本体积与总序列化体积；空队列时自动清理对应存储键。
 */
export function savePersistedQueue(
  sessionKey: string,
  items: readonly QueuedFollowupItem[],
  storage?: QueueStorageLike | null
): void {
  const key = makeFlowQueueStorageKey(sessionKey);
  if (!key) return;
  const target = storage === undefined ? getDefaultStorage() : storage;
  if (!target) return;
  try {
    const sanitized = sanitizeQueueList(items);
    if (sanitized.length === 0) {
      target.removeItem(key);
      return;
    }
    const bounded = [...sanitized];
    let serialized = JSON.stringify(bounded);
    while (bounded.length > 0 && utf8ByteLength(serialized) > MAX_PERSISTED_QUEUE_TOTAL_BYTES) {
      bounded.pop();
      serialized = JSON.stringify(bounded);
    }
    if (bounded.length === 0) {
      target.removeItem(key);
      return;
    }
    target.setItem(key, serialized);
  } catch {
    // 忽略配额超限或隐私模式写异常，不中断内存队列交互
  }
}

/** 删除指定会话在 `localStorage` 中的队列持久化记录。 */
export function clearPersistedQueue(
  sessionKey: string,
  storage?: QueueStorageLike | null
): void {
  const key = makeFlowQueueStorageKey(sessionKey);
  if (!key) return;
  const target = storage === undefined ? getDefaultStorage() : storage;
  if (!target) return;
  try {
    target.removeItem(key);
  } catch {
    // 忽略存储删除异常
  }
}

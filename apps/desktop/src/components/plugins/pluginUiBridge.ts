import type { BadgeVariant, NoticeTone } from "../ui";

/** 宿主与插件 L2 iframe 之间约定的唯一 postMessage 通信频道。 */
export const PLUGIN_UI_CHANNEL = "zeroflow-plugin-ui" as const;

/** L1 声明式 UI 防御性限幅常量，避免恶意或异常插件构造超大文档卡死桌面端渲染。 */
export const MAX_DECLARATIVE_BLOCKS = 64;
export const MAX_DECLARATIVE_SCAN_BLOCKS = 512;
export const MAX_DECLARATIVE_ITEMS_PER_BLOCK = 64;
export const MAX_DECLARATIVE_TEXT_LEN = 2000;
export const MAX_DECLARATIVE_SHORT_TEXT_LEN = 240;

const MAX_PLUGIN_SLUG_LEN = 256;
const PLUGIN_SLUG_RE = /^[a-z0-9_-]{1,256}$/;
const CONTROL_CHAR_RE = /[\u0000-\u001f\u007f]/;
const MAX_RPC_ID_LEN = 128;
const MAX_TOAST_MESSAGE_LEN = 240;
const MAX_EXTERNAL_URL_LEN = 4096;

/** 向 L2 iframe 实时推送的核心 `--zf-*` 设计令牌白名单（全部取自计算样式，严禁硬编码回退色值）。 */
export const ZF_BRIDGE_CSS_TOKEN_NAMES: readonly string[] = [
  "--zf-bg-app",
  "--zf-bg-canvas",
  "--zf-bg-surface",
  "--zf-bg-elevated",
  "--zf-bg-subtle",
  "--zf-bg-inset",
  "--zf-bg-hover",
  "--zf-bg-active",
  "--zf-border-subtle",
  "--zf-border-default",
  "--zf-border-strong",
  "--zf-text-primary",
  "--zf-text-secondary",
  "--zf-text-muted",
  "--zf-text-faint",
  "--zf-accent",
  "--zf-accent-hover",
  "--zf-accent-fg",
  "--zf-accent-soft",
  "--zf-accent-border",
  "--zf-focus-ring",
  "--zf-ok",
  "--zf-ok-soft",
  "--zf-ok-border",
  "--zf-ok-fg",
  "--zf-warn",
  "--zf-warn-soft",
  "--zf-warn-border",
  "--zf-warn-fg",
  "--zf-err",
  "--zf-err-soft",
  "--zf-err-border",
  "--zf-err-fg",
  "--zf-info",
  "--zf-info-soft",
  "--zf-info-border",
  "--zf-info-fg",
  "--zf-dynamic",
  "--zf-dynamic-soft",
  "--zf-dynamic-border",
  "--zf-dynamic-fg",
  "--zf-font-sans",
  "--zf-font-mono",
  "--zf-text-2xs",
  "--zf-text-xs",
  "--zf-text-sm",
  "--zf-text-base",
  "--zf-text-md",
  "--zf-text-lg",
  "--zf-radius-xs",
  "--zf-radius-sm",
  "--zf-radius-md",
  "--zf-radius-lg",
  "--zf-radius-xl",
  "--zf-space-1",
  "--zf-space-2",
  "--zf-space-3",
  "--zf-space-4",
  "--zf-gap",
  "--zf-card-pad",
  "--zf-content-pad",
  "--zf-ease",
  "--zf-duration-fast",
  "--zf-duration-base",
];

export type PluginToastLevel = "ok" | "warn" | "err" | "info";

export type PluginIframeRpcMessage =
  | {
      channel: typeof PLUGIN_UI_CHANNEL;
      type: "zf:ready";
      nonce: string;
    }
  | {
      channel: typeof PLUGIN_UI_CHANNEL;
      type: "zf:action";
      nonce: string;
      requestId: string;
      actionId: string;
      payload?: unknown;
    }
  | {
      channel: typeof PLUGIN_UI_CHANNEL;
      type: "zf:get-config";
      nonce: string;
      requestId: string;
    }
  | {
      channel: typeof PLUGIN_UI_CHANNEL;
      type: "zf:open-external";
      nonce: string;
      requestId: string;
      url: string;
    }
  | {
      channel: typeof PLUGIN_UI_CHANNEL;
      type: "zf:toast";
      nonce: string;
      level: PluginToastLevel;
      message: string;
    };

export type DeclarativeActionVariant = "primary" | "secondary" | "ghost" | "danger";

export interface DeclarativeBadgeSpec {
  text: string;
  tone: BadgeVariant;
}

export interface DeclarativeStatusItem {
  label: string;
  value?: string;
  tone: BadgeVariant;
  tooltip?: string;
  action_id?: string;
  payload?: unknown;
}

export type DeclarativeBlock =
  | {
      type: "text";
      content: string;
      muted?: boolean;
    }
  | {
      type: "notice";
      tone: NoticeTone;
      content: string;
    }
  | {
      type: "badges";
      items: Array<{ label: string; tone: BadgeVariant; mono?: boolean }>;
    }
  | {
      type: "kv";
      title?: string;
      items: Array<{ label: string; value: string; mono?: boolean }>;
    }
  | {
      type: "metrics";
      items: Array<{ label: string; value: string; hint?: string; tone?: BadgeVariant }>;
    }
  | {
      type: "list";
      title?: string;
      items: Array<{
        id: string;
        title: string;
        subtitle?: string;
        badge?: string;
        badge_tone?: BadgeVariant;
        action_id?: string;
        action_label?: string;
        payload?: unknown;
      }>;
    }
  | {
      type: "actions";
      items: Array<{
        action_id: string;
        label: string;
        variant: DeclarativeActionVariant;
        payload?: unknown;
      }>;
    };

export interface NormalizedDeclarativeUiDoc {
  title?: string;
  subtitle?: string;
  badge?: DeclarativeBadgeSpec;
  summary?: string;
  blocks: DeclarativeBlock[];
  /** 状态栏极简形态（存在 `label` 字段时提取，供侧栏底部状态项直接渲染）。 */
  statusItem?: DeclarativeStatusItem;
}

const VALID_BADGE_TONES = new Set<BadgeVariant>([
  "neutral",
  "accent",
  "ok",
  "warn",
  "err",
  "info",
  "dynamic",
]);

const VALID_NOTICE_TONES = new Set<NoticeTone>(["neutral", "info", "ok", "warn", "err"]);

const VALID_ACTION_VARIANTS = new Set<DeclarativeActionVariant>([
  "primary",
  "secondary",
  "ghost",
  "danger",
]);

const VALID_TOAST_LEVELS = new Set<PluginToastLevel>(["ok", "warn", "err", "info"]);

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function truncateText(raw: string, maxLen: number): string {
  if (raw.length <= maxLen) return raw;
  if (maxLen <= 1) return "…";
  return `${raw.slice(0, maxLen - 1)}…`;
}

function readCleanString(value: unknown, maxLen: number): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  if (!trimmed) return undefined;
  return truncateText(trimmed, maxLen);
}

function readDisplayScalar(value: unknown, maxLen: number): string | undefined {
  if (typeof value === "string") {
    const trimmed = value.trim();
    return trimmed ? truncateText(trimmed, maxLen) : undefined;
  }
  if (typeof value === "number" && Number.isFinite(value)) {
    return truncateText(String(value), maxLen);
  }
  if (typeof value === "boolean") {
    return value ? "是" : "否";
  }
  return undefined;
}

function normalizeBadgeTone(raw: unknown): BadgeVariant {
  if (typeof raw === "string" && VALID_BADGE_TONES.has(raw as BadgeVariant)) {
    return raw as BadgeVariant;
  }
  return "neutral";
}

function normalizeNoticeTone(raw: unknown): NoticeTone {
  if (typeof raw === "string" && VALID_NOTICE_TONES.has(raw as NoticeTone)) {
    return raw as NoticeTone;
  }
  return "neutral";
}

function normalizeActionVariant(raw: unknown): DeclarativeActionVariant {
  if (typeof raw === "string" && VALID_ACTION_VARIANTS.has(raw as DeclarativeActionVariant)) {
    return raw as DeclarativeActionVariant;
  }
  return "secondary";
}

function parseHexNibble(code: number): number | null {
  if (code >= 0x30 && code <= 0x39) return code - 0x30;
  if (code >= 0x61 && code <= 0x66) return code - 0x61 + 10;
  if (code >= 0x41 && code <= 0x46) return code - 0x41 + 10;
  return null;
}

/**
 * 与 Rust 侧 `audit_double_encoded_traversal` 逐字节对齐：
 * 仅展开一次解码结果中合法的 `%[0-9a-fA-F]{2}` 序列（保留合法普通字面百分号，如 `100%-ok.png`），
 * 杜绝借助字面 `%25` 触发 `decodeURIComponent` 异常从而绕过后续 `%252e%252e` / `%252f` / `%255c` 校验。
 */
function hasDoubleEncodedTraversalAfterDecode(decodedOnce: string): boolean {
  if (!decodedOnce.includes("%")) return false;
  const utf8Bytes = new TextEncoder().encode(decodedOnce);
  const expanded: number[] = [];
  let i = 0;
  while (i < utf8Bytes.length) {
    if (utf8Bytes[i] === 0x25 && i + 2 < utf8Bytes.length) {
      const hi = parseHexNibble(utf8Bytes[i + 1]);
      const lo = parseHexNibble(utf8Bytes[i + 2]);
      if (hi !== null && lo !== null) {
        const b = (hi << 4) | lo;
        // 拒绝双重编码得到的 NUL、控制字符、DEL、反斜杠（\）或新增路径分隔符（/）
        if (b === 0 || b < 0x20 || b === 0x7f || b === 0x5c || b === 0x2f) {
          return true;
        }
        expanded.push(b);
        i += 3;
        continue;
      }
    }
    expanded.push(utf8Bytes[i]);
    i += 1;
  }

  const auditStr = new TextDecoder("utf-8", { fatal: false }).decode(
    new Uint8Array(expanded)
  );
  if (CONTROL_CHAR_RE.test(auditStr) || auditStr.includes("\\")) {
    return true;
  }
  for (const seg of auditStr.split("/")) {
    if (!seg || seg === "." || seg === "..") {
      return true;
    }
  }
  return false;
}

function hasUnsafeEncodedTraversal(pathStr: string): boolean {
  if (!pathStr.includes("%")) return false;
  // 校验所有 %XX 编码合法性，并拒绝编码斜杠、反斜杠、控制字符与单/双重编码穿越
  const matches = pathStr.match(/%[0-9a-fA-F]{0,2}/g) ?? [];
  for (const token of matches) {
    if (token.length !== 3) return true;
  }
  let once: string;
  try {
    once = decodeURIComponent(pathStr);
  } catch {
    return true;
  }
  if (once.includes("\\") || CONTROL_CHAR_RE.test(once)) return true;
  // 编码前后的斜杠数量不一致说明存在 %2f / %2F 注入
  if (once.split("/").length !== pathStr.split("/").length) return true;
  for (const seg of once.split("/")) {
    if (!seg || seg === "." || seg === "..") return true;
  }
  return hasDoubleEncodedTraversalAfterDecode(once);
}

/**
 * 构造跨平台 `zf-plugin://` 静态资产 URL，并与 Rust 侧 `parse_zf_plugin_uri` 安全边界对齐。
 * 非法 `pluginSlug`、路径穿越或越出 `ui/` 目录的路径统一返回 `null`。
 */
export function buildPluginAssetUrl(
  pluginSlug: string,
  entryRelPath: string,
  isWindows: boolean
): string | null {
  if (
    typeof pluginSlug !== "string" ||
    pluginSlug.length === 0 ||
    pluginSlug.length > MAX_PLUGIN_SLUG_LEN ||
    !PLUGIN_SLUG_RE.test(pluginSlug)
  ) {
    return null;
  }
  if (typeof entryRelPath !== "string" || entryRelPath.length === 0) {
    return null;
  }
  if (
    entryRelPath.includes("\\") ||
    entryRelPath.includes("?") ||
    entryRelPath.includes("#") ||
    CONTROL_CHAR_RE.test(entryRelPath)
  ) {
    return null;
  }

  const cleanPath = entryRelPath.replace(/^\/+/, "");
  if (!cleanPath.startsWith("ui/") || cleanPath.length <= 3) {
    return null;
  }

  const segments = cleanPath.split("/");
  for (const seg of segments) {
    if (!seg || seg === "." || seg === ".." || CONTROL_CHAR_RE.test(seg)) {
      return null;
    }
  }

  if (hasUnsafeEncodedTraversal(cleanPath)) {
    return null;
  }

  return isWindows
    ? `http://zf-plugin.localhost/${pluginSlug}/${cleanPath}`
    : `zf-plugin://localhost/${pluginSlug}/${cleanPath}`;
}

/**
 * 从当前文档根节点实时采集核心 `--zf-*` CSS 令牌快照（滤除空值，绝不硬编码任何颜色值）。
 */
export function collectZfCssTokensSnapshot(
  rootEl?: HTMLElement | null
): Record<string, string> {
  if (typeof window === "undefined" || typeof window.getComputedStyle !== "function") {
    return {};
  }
  const target = rootEl ?? (typeof document !== "undefined" ? document.documentElement : null);
  if (!target) {
    return {};
  }
  const computed = window.getComputedStyle(target);
  const snapshot: Record<string, string> = {};
  for (const name of ZF_BRIDGE_CSS_TOKEN_NAMES) {
    const val = computed.getPropertyValue(name).trim();
    if (val) {
      snapshot[name] = val;
    }
  }
  return snapshot;
}

/**
 * 校验外部链接是否严格为安全 HTTP(S) URL：拒绝 `javascript:`、`data:`、`file:`、`tauri:`、`zf-plugin:` 等协议及控制字符。
 */
export function isSafeExternalHttpUrl(raw: string): boolean {
  if (typeof raw !== "string") return false;
  if (raw.length === 0 || raw.length > MAX_EXTERNAL_URL_LEN) return false;
  if (CONTROL_CHAR_RE.test(raw)) return false;
  const trimmed = raw.trim();
  if (!trimmed) return false;
  try {
    const parsed = new URL(trimmed);
    return (
      (parsed.protocol === "https:" || parsed.protocol === "http:") &&
      Boolean(parsed.hostname)
    );
  } catch {
    return false;
  }
}

/**
 * 一个 iframe 挂载只允许绑定一个入口文档。WindowProxy 会跨导航复用，故只用于
 * 校验上行来源。所有下行消息（包括延迟的 RPC 回包）均走原文档交付的专属端口。
 */
export function createPluginIframeSession(
  frame: Window,
  proof: string,
  nonce: string,
  initialPayload: () => Record<string, unknown>
) {
  let port: MessagePort | null = null;
  let loaded = false;
  let closed = false;
  let canRetryInit = true;

  function close() {
    closed = true;
    if (port) {
      port.onmessage = null;
      port.close();
      port = null;
    }
  }

  function post(payload: Record<string, unknown>) {
    if (loaded && port) port.postMessage({ ...payload, channel: PLUGIN_UI_CHANNEL, nonce });
  }

  // 页面 load 和跨窗口消息入队的先后不确定，必须两者到齐才允许下发凭据。
  function initialize() {
    if (loaded && port) post({ ...initialPayload(), type: "zf:init" });
  }

  function load() {
    if (loaded) return close();
    loaded = true;
    initialize();
  }

  function receive(event: MessageEvent): PluginIframeRpcMessage | null {
    if (closed || event.source !== frame) return null;
    const data = event.data;
    if (!port) {
      if (
        !isPlainRecord(data) ||
        data.channel !== PLUGIN_UI_CHANNEL ||
        data.type !== "zf:connect" ||
        data.proof !== proof ||
        event.ports.length !== 1
      ) {
        return null;
      }
      port = event.ports[0];
      port.onmessage = (ev) => {
        if (ev.data?.type === "zf:disconnect") close();
      };
      initialize();
      return null;
    }
    if (!loaded) return null;
    const rpc = parsePluginIframeMessage(data, nonce);
    if (rpc) {
      // 首条有效的带凭据消息（含 ready）说明插件已收到初始化。
      canRetryInit = false;
    } else if (
      canRetryInit &&
      isPlainRecord(data) &&
      data.channel === PLUGIN_UI_CHANNEL &&
      data.type === "zf:ready" &&
      !("nonce" in data)
    ) {
      // 兼容异步注册监听器的旧插件。只沿原文档端口补发一次，不重新绑定窗口。
      canRetryInit = false;
      initialize();
    }
    return rpc;
  }

  return { load, receive, post, close };
}

/**
 * 校验并解析 L2 `iframe` 发往宿主的白名单 `postMessage` RPC。
 * 任何频道不符、`nonce` 不匹配、未知 `type` 或字段不合法的消息一律返回 `null`。
 */
export function parsePluginIframeMessage(
  raw: unknown,
  expectedNonce: string
): PluginIframeRpcMessage | null {
  if (typeof expectedNonce !== "string" || expectedNonce.length === 0) {
    return null;
  }
  if (!isPlainRecord(raw)) {
    return null;
  }
  if (raw.channel !== PLUGIN_UI_CHANNEL) {
    return null;
  }
  if (typeof raw.nonce !== "string" || raw.nonce !== expectedNonce) {
    return null;
  }

  switch (raw.type) {
    case "zf:ready":
      return {
        channel: PLUGIN_UI_CHANNEL,
        type: "zf:ready",
        nonce: expectedNonce,
      };

    case "zf:action": {
      const requestId =
        typeof raw.requestId === "string" ? raw.requestId.trim() : "";
      const actionId =
        typeof raw.actionId === "string" ? raw.actionId.trim() : "";
      if (
        !requestId ||
        requestId.length > MAX_RPC_ID_LEN ||
        !actionId ||
        actionId.length > MAX_RPC_ID_LEN
      ) {
        return null;
      }
      return {
        channel: PLUGIN_UI_CHANNEL,
        type: "zf:action",
        nonce: expectedNonce,
        requestId,
        actionId,
        ...(raw.payload !== undefined ? { payload: raw.payload } : {}),
      };
    }

    case "zf:get-config": {
      const requestId =
        typeof raw.requestId === "string" ? raw.requestId.trim() : "";
      if (!requestId || requestId.length > MAX_RPC_ID_LEN) {
        return null;
      }
      return {
        channel: PLUGIN_UI_CHANNEL,
        type: "zf:get-config",
        nonce: expectedNonce,
        requestId,
      };
    }

    case "zf:open-external": {
      const requestId =
        typeof raw.requestId === "string" ? raw.requestId.trim() : "";
      const url = typeof raw.url === "string" ? raw.url.trim() : "";
      if (
        !requestId ||
        requestId.length > MAX_RPC_ID_LEN ||
        !isSafeExternalHttpUrl(url)
      ) {
        return null;
      }
      return {
        channel: PLUGIN_UI_CHANNEL,
        type: "zf:open-external",
        nonce: expectedNonce,
        requestId,
        url,
      };
    }

    case "zf:toast": {
      if (
        typeof raw.level !== "string" ||
        !VALID_TOAST_LEVELS.has(raw.level as PluginToastLevel)
      ) {
        return null;
      }
      if (typeof raw.message !== "string") {
        return null;
      }
      if (raw.message.length > MAX_TOAST_MESSAGE_LEN) {
        return null;
      }
      const message = raw.message.trim();
      if (!message) {
        return null;
      }
      return {
        channel: PLUGIN_UI_CHANNEL,
        type: "zf:toast",
        nonce: expectedNonce,
        level: raw.level as PluginToastLevel,
        message,
      };
    }

    default:
      return null;
  }
}

/** 生成每次 L2 iframe 挂载专属的高熵随机 `sessionNonce`。 */
export function generatePluginSessionNonce(source: Crypto | null = globalThis.crypto): string | null {
  if (typeof source?.getRandomValues !== "function") return null;
  try {
    const bytes = source.getRandomValues(new Uint8Array(16));
    return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  } catch {
    return null;
  }
}

function normalizeBlock(raw: unknown): DeclarativeBlock | null {
  if (!isPlainRecord(raw) || typeof raw.type !== "string") {
    return null;
  }

  switch (raw.type) {
    case "text": {
      const content = readCleanString(raw.content, MAX_DECLARATIVE_TEXT_LEN);
      if (!content) return null;
      return {
        type: "text",
        content,
        ...(raw.muted === true ? { muted: true } : {}),
      };
    }

    case "notice": {
      const content = readCleanString(raw.content, MAX_DECLARATIVE_TEXT_LEN);
      if (!content) return null;
      return {
        type: "notice",
        tone: normalizeNoticeTone(raw.tone),
        content,
      };
    }

    case "badges": {
      if (!Array.isArray(raw.items)) return null;
      const items: Array<{ label: string; tone: BadgeVariant; mono?: boolean }> = [];
      for (const entry of raw.items.slice(0, MAX_DECLARATIVE_ITEMS_PER_BLOCK)) {
        if (!isPlainRecord(entry)) continue;
        const label = readCleanString(entry.label, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        if (!label) continue;
        items.push({
          label,
          tone: normalizeBadgeTone(entry.tone),
          ...(entry.mono === true ? { mono: true } : {}),
        });
      }
      if (items.length === 0) return null;
      return { type: "badges", items };
    }

    case "kv": {
      if (!Array.isArray(raw.items)) return null;
      const title = readCleanString(raw.title, MAX_DECLARATIVE_SHORT_TEXT_LEN);
      const items: Array<{ label: string; value: string; mono?: boolean }> = [];
      for (const entry of raw.items.slice(0, MAX_DECLARATIVE_ITEMS_PER_BLOCK)) {
        if (!isPlainRecord(entry)) continue;
        const label = readCleanString(entry.label, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        const value = readDisplayScalar(entry.value, MAX_DECLARATIVE_TEXT_LEN);
        if (!label || value === undefined) continue;
        items.push({
          label,
          value,
          ...(entry.mono === true ? { mono: true } : {}),
        });
      }
      if (items.length === 0) return null;
      return {
        type: "kv",
        ...(title ? { title } : {}),
        items,
      };
    }

    case "metrics": {
      if (!Array.isArray(raw.items)) return null;
      const items: Array<{
        label: string;
        value: string;
        hint?: string;
        tone?: BadgeVariant;
      }> = [];
      for (const entry of raw.items.slice(0, MAX_DECLARATIVE_ITEMS_PER_BLOCK)) {
        if (!isPlainRecord(entry)) continue;
        const label = readCleanString(entry.label, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        const value = readDisplayScalar(entry.value, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        if (!label || value === undefined) continue;
        const hint = readCleanString(entry.hint, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        const tone = entry.tone !== undefined ? normalizeBadgeTone(entry.tone) : undefined;
        items.push({
          label,
          value,
          ...(hint ? { hint } : {}),
          ...(tone ? { tone } : {}),
        });
      }
      if (items.length === 0) return null;
      return { type: "metrics", items };
    }

    case "list": {
      if (!Array.isArray(raw.items)) return null;
      const title = readCleanString(raw.title, MAX_DECLARATIVE_SHORT_TEXT_LEN);
      const items: Array<{
        id: string;
        title: string;
        subtitle?: string;
        badge?: string;
        badge_tone?: BadgeVariant;
        action_id?: string;
        action_label?: string;
        payload?: unknown;
      }> = [];
      for (const [idx, entry] of raw.items
        .slice(0, MAX_DECLARATIVE_ITEMS_PER_BLOCK)
        .entries()) {
        if (!isPlainRecord(entry)) continue;
        const itemTitle = readCleanString(entry.title, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        if (!itemTitle) continue;
        const id = readCleanString(entry.id, MAX_RPC_ID_LEN) ?? `item-${idx}`;
        const subtitle = readCleanString(entry.subtitle, MAX_DECLARATIVE_TEXT_LEN);
        const badge = readCleanString(entry.badge, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        const badgeTone =
          badge && entry.badge_tone !== undefined
            ? normalizeBadgeTone(entry.badge_tone)
            : badge
            ? "neutral"
            : undefined;
        const actionId = readCleanString(entry.action_id, MAX_RPC_ID_LEN);
        const actionLabel = readCleanString(
          entry.action_label,
          MAX_DECLARATIVE_SHORT_TEXT_LEN
        );
        items.push({
          id,
          title: itemTitle,
          ...(subtitle ? { subtitle } : {}),
          ...(badge ? { badge, badge_tone: badgeTone } : {}),
          ...(actionId
            ? {
                action_id: actionId,
                action_label: actionLabel ?? "执行",
                payload: entry.payload,
              }
            : {}),
        });
      }
      if (items.length === 0) return null;
      return {
        type: "list",
        ...(title ? { title } : {}),
        items,
      };
    }

    case "actions": {
      if (!Array.isArray(raw.items)) return null;
      const items: Array<{
        action_id: string;
        label: string;
        variant: DeclarativeActionVariant;
        payload?: unknown;
      }> = [];
      for (const entry of raw.items.slice(0, MAX_DECLARATIVE_ITEMS_PER_BLOCK)) {
        if (!isPlainRecord(entry)) continue;
        const actionId = readCleanString(entry.action_id, MAX_RPC_ID_LEN);
        const label = readCleanString(entry.label, MAX_DECLARATIVE_SHORT_TEXT_LEN);
        if (!actionId || !label) continue;
        items.push({
          action_id: actionId,
          label,
          variant: normalizeActionVariant(entry.variant),
          payload: entry.payload,
        });
      }
      if (items.length === 0) return null;
      return { type: "actions", items };
    }

    default:
      return null;
  }
}

/**
 * 校验并规范化插件返回的 L1 声明式 UI JSON 文档（兼容标准文档与状态栏极简形态）。
 * 严禁任何原始 HTML 透传；未知 block 类型静默跳过，并对数量与长度进行防御性截断。
 */
export function normalizeDeclarativeUiDocument(
  raw: unknown
): NormalizedDeclarativeUiDoc | null {
  if (!isPlainRecord(raw)) {
    return null;
  }

  const title = readCleanString(raw.title, MAX_DECLARATIVE_SHORT_TEXT_LEN);
  const subtitle = readCleanString(raw.subtitle, MAX_DECLARATIVE_SHORT_TEXT_LEN);
  const summary = readCleanString(raw.summary, MAX_DECLARATIVE_TEXT_LEN);

  let badge: DeclarativeBadgeSpec | undefined;
  if (isPlainRecord(raw.badge)) {
    const text = readCleanString(raw.badge.text, MAX_DECLARATIVE_SHORT_TEXT_LEN);
    if (text) {
      badge = { text, tone: normalizeBadgeTone(raw.badge.tone) };
    }
  }

  let statusItem: DeclarativeStatusItem | undefined;
  const statusLabel = readCleanString(raw.label, MAX_DECLARATIVE_SHORT_TEXT_LEN);
  if (statusLabel) {
    const value = readDisplayScalar(raw.value, MAX_DECLARATIVE_SHORT_TEXT_LEN);
    const tooltip = readCleanString(raw.tooltip, MAX_DECLARATIVE_SHORT_TEXT_LEN);
    const actionId = readCleanString(raw.action_id, MAX_RPC_ID_LEN);
    statusItem = {
      label: statusLabel,
      ...(value !== undefined ? { value } : {}),
      tone: normalizeBadgeTone(raw.tone),
      ...(tooltip ? { tooltip } : {}),
      ...(actionId ? { action_id: actionId } : {}),
      payload: raw.payload,
    };
  }

  const blocks: DeclarativeBlock[] = [];
  if (Array.isArray(raw.blocks)) {
    const scanLimit = Math.min(raw.blocks.length, MAX_DECLARATIVE_SCAN_BLOCKS);
    for (let i = 0; i < scanLimit && blocks.length < MAX_DECLARATIVE_BLOCKS; i++) {
      const normalized = normalizeBlock(raw.blocks[i]);
      if (normalized) {
        blocks.push(normalized);
      }
    }
  }

  return {
    ...(title ? { title } : {}),
    ...(subtitle ? { subtitle } : {}),
    ...(badge ? { badge } : {}),
    ...(summary ? { summary } : {}),
    blocks,
    ...(statusItem ? { statusItem } : {}),
  };
}

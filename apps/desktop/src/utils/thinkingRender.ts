/**
 * 超长思考有界渐进渲染与流式节流工具模块（`thinkingRender`）。
 *
 * 设计目标：
 * - 流式思考文本超过 `STREAM_THINKING_PLAIN_THRESHOLD`（8,000 字）后自动切换至
 *   `"plain-tail"` 纯文本尾部有界渲染，避免高频 delta 触发全量 Markdown 重解析卡死主线程；
 * - 静态（思考完成后）超过 `STATIC_THINKING_TRUNCATE_THRESHOLD`（20,000 字）默认按段截断，
 *   由用户显式点击「展开完整」切换至 `"markdown-full"`；
 * - 提供可注入时钟的节流调度器 `createThrottleScheduler` 与 React Hook `useThrottledValue`，
 *   合并高频流式帧并保证末帧必达，单测零 `sleep` 墙钟依赖。
 */

import { useEffect, useRef, useState } from "react";

/** 流式态超过该字符数后降级为纯文本尾部有界渲染（不走 Markdown 解析器）。 */
export const STREAM_THINKING_PLAIN_THRESHOLD = 8000;

/** 非流式态超过该字符数且未手动展开完整时，按首段截断渲染。 */
export const STATIC_THINKING_TRUNCATE_THRESHOLD = 20000;

/** 流式态默认节流间隔（毫秒）。 */
export const STREAM_THINKING_THROTTLE_MS = 120;

/** 自动跟随贴底判断容差（像素）。 */
export const THINKING_NEAR_BOTTOM_PX = 48;

/** 思考渲染模式。 */
export type ThinkingRenderMode =
  | "markdown"
  | "plain-tail"
  | "markdown-truncated"
  | "markdown-full";

/** `selectThinkingRenderMode` 返回的渲染计划。 */
export interface ThinkingRenderSelection {
  mode: ThinkingRenderMode;
  displayText: string;
  hasMore: boolean;
  hiddenChars: number;
}

/** 节流调度器可注入时钟抽象（便于无 `sleep` 确定性单元测试）。 */
export interface ThrottleClock {
  now: () => number;
  setTimeout: (fn: () => void, delayMs: number) => unknown;
  clearTimeout: (handle: unknown) => void;
}

/** 节流调度器句柄。 */
export interface ThrottleScheduler<T> {
  push: (value: T) => void;
  flush: () => void;
  cancel: () => void;
  getLastEmitted: () => T | undefined;
}

/** 判断码元是否为 UTF-16 低代理项（`0xDC00..0xDFFF`）。 */
function isLowSurrogate(code: number): boolean {
  return code >= 0xdc00 && code <= 0xdfff;
}

/** 判断码元是否为 UTF-16 高代理项（`0xD800..0xDBFF`）。 */
function isHighSurrogate(code: number): boolean {
  return code >= 0xd800 && code <= 0xdbff;
}

/**
 * 截取流式超长思考文本的尾部有界片段（长度严格 `<= maxChars`）：
 * - 避免切裂 UTF-16 代理对；
 * - 若截取窗口前缘附近存在换行符，自动顺延对齐到完整行首以提升可读性。
 */
export function sliceStreamingTail(
  content: string,
  maxChars: number = STREAM_THINKING_PLAIN_THRESHOLD
): string {
  const limit = Math.floor(maxChars);
  if (!Number.isFinite(limit) || limit <= 0 || !content) return "";
  if (content.length <= limit) return content;

  let start = content.length - limit;
  if (start > 0 && isLowSurrogate(content.charCodeAt(start))) {
    start += 1;
  }

  let tail = content.slice(start);
  const snapWindow = Math.min(160, Math.floor(tail.length * 0.2));
  if (snapWindow > 0) {
    const nlIdx = tail.indexOf("\n");
    if (nlIdx >= 0 && nlIdx <= snapWindow && nlIdx + 1 < tail.length) {
      tail = tail.slice(nlIdx + 1);
    }
  }
  return tail;
}

/** 截取非流式超长思考文本的前段（不切裂 UTF-16 代理对，尽量回退至完整行尾）。 */
function sliceStaticHead(content: string, maxChars: number): string {
  const limit = Math.floor(maxChars);
  if (!Number.isFinite(limit) || limit <= 0 || !content) return "";
  if (content.length <= limit) return content;

  let end = limit;
  if (end > 0 && isHighSurrogate(content.charCodeAt(end - 1))) {
    end -= 1;
  }

  let head = content.slice(0, end);
  const snapBack = Math.min(240, Math.floor(head.length * 0.1));
  if (snapBack > 0) {
    const lastNl = head.lastIndexOf("\n");
    if (lastNl >= head.length - snapBack && lastNl > 0) {
      head = head.slice(0, lastNl);
    }
  }
  return head;
}

/**
 * 按当前是否流式、字符长度与用户是否点击展开完整，决定最优思考渲染策略。
 */
export function selectThinkingRenderMode(
  content: string,
  isStreaming: boolean,
  expandedFull: boolean
): ThinkingRenderSelection {
  if (isStreaming) {
    if (content.length <= STREAM_THINKING_PLAIN_THRESHOLD) {
      return {
        mode: "markdown",
        displayText: content,
        hasMore: false,
        hiddenChars: 0,
      };
    }
    const tail = sliceStreamingTail(content, STREAM_THINKING_PLAIN_THRESHOLD);
    return {
      mode: "plain-tail",
      displayText: tail,
      hasMore: true,
      hiddenChars: Math.max(0, content.length - tail.length),
    };
  }

  if (content.length > STATIC_THINKING_TRUNCATE_THRESHOLD && !expandedFull) {
    const head = sliceStaticHead(content, STATIC_THINKING_TRUNCATE_THRESHOLD);
    return {
      mode: "markdown-truncated",
      displayText: head,
      hasMore: true,
      hiddenChars: Math.max(0, content.length - head.length),
    };
  }

  return {
    mode: "markdown-full",
    displayText: content,
    hasMore: false,
    hiddenChars: 0,
  };
}

/** 判断可滚动容器当前是否处于贴底跟随区间。 */
export function isElementNearBottom(
  scrollTop: number,
  clientHeight: number,
  scrollHeight: number,
  thresholdPx: number = THINKING_NEAR_BOTTOM_PX
): boolean {
  return scrollHeight - (scrollTop + clientHeight) <= thresholdPx;
}

function getDefaultClock(): ThrottleClock {
  return {
    now: () => Date.now(),
    setTimeout: (fn, delayMs) => globalThis.setTimeout(fn, delayMs),
    clearTimeout: (handle) => {
      globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>);
    },
  };
}

/**
 * 创建前缘立即发射 + 尾缘保底的节流调度器：
 * 高频输入在 `intervalMs` 窗口内自动合并，窗口结束必发射最新一帧（末帧必达）。
 */
export function createThrottleScheduler<T>(
  intervalMs: number,
  onEmit: (value: T) => void,
  clock?: Partial<ThrottleClock>
): ThrottleScheduler<T> {
  const defaults = getDefaultClock();
  const now = clock?.now ?? defaults.now;
  const setTimer = clock?.setTimeout ?? defaults.setTimeout;
  const clearTimer = clock?.clearTimeout ?? defaults.clearTimeout;

  let lastEmitAt: number | null = null;
  let lastEmitted: T | undefined;
  let hasPending = false;
  let pendingValue: T | undefined;
  let timerHandle: unknown = null;

  const emitNow = (value: T) => {
    lastEmitAt = now();
    lastEmitted = value;
    hasPending = false;
    pendingValue = undefined;
    onEmit(value);
  };

  const clearPendingTimer = () => {
    if (timerHandle !== null) {
      clearTimer(timerHandle);
      timerHandle = null;
    }
  };

  const push = (value: T) => {
    if (lastEmitAt !== null && !hasPending && timerHandle === null && Object.is(value, lastEmitted)) {
      return;
    }
    if (intervalMs <= 0) {
      clearPendingTimer();
      emitNow(value);
      return;
    }
    const current = now();
    const elapsed = lastEmitAt === null ? intervalMs : current - lastEmitAt;
    if (elapsed >= intervalMs && timerHandle === null) {
      emitNow(value);
      return;
    }
    pendingValue = value;
    hasPending = true;
    if (timerHandle === null) {
      const remaining = Math.max(0, intervalMs - Math.max(0, elapsed));
      timerHandle = setTimer(() => {
        timerHandle = null;
        if (hasPending) {
          emitNow(pendingValue as T);
        }
      }, remaining);
    }
  };

  const flush = () => {
    clearPendingTimer();
    if (hasPending) {
      emitNow(pendingValue as T);
    }
  };

  const cancel = () => {
    clearPendingTimer();
    hasPending = false;
    pendingValue = undefined;
  };

  return {
    push,
    flush,
    cancel,
    getLastEmitted: () => lastEmitted,
  };
}

/**
 * React Hook：在 `enabled === true`（流式阶段）按 `intervalMs` 节流状态更新并保证末帧必达；
 * `enabled === false`（流式结束）时立即透传最新值，零延迟切换完整渲染。
 */
export function useThrottledValue<T>(
  value: T,
  intervalMs: number = STREAM_THINKING_THROTTLE_MS,
  enabled: boolean = true
): T {
  const [throttled, setThrottled] = useState<T>(value);
  const schedulerRef = useRef<ThrottleScheduler<T> | null>(null);

  useEffect(() => {
    if (!enabled) {
      schedulerRef.current?.cancel();
      schedulerRef.current = null;
      return;
    }
    const scheduler = createThrottleScheduler<T>(intervalMs, (next) => {
      setThrottled(next);
    });
    schedulerRef.current = scheduler;
    return () => {
      scheduler.cancel();
      if (schedulerRef.current === scheduler) {
        schedulerRef.current = null;
      }
    };
  }, [enabled, intervalMs]);

  useEffect(() => {
    if (!enabled) {
      setThrottled(value);
      return;
    }
    schedulerRef.current?.push(value);
  }, [value, enabled, intervalMs]);

  return enabled ? throttled : value;
}

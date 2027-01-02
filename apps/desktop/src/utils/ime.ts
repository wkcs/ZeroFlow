import { useCallback, useMemo, useRef } from "react";
import type { KeyboardEvent } from "react";

/**
 * macOS WKWebView 中 `compositionend` 可能先于同一次选词回车的 `keydown` 触发，
 * 通过短暂时间窗拦截该残留 Enter，避免中文输入法选词误触发送或确认。
 */
const IME_COMPOSITION_END_GUARD_MS = 50;

/**
 * 判断原生 DOM 键盘事件是否处于输入法组合态（供 `window.addEventListener("keydown", ...)` 全局 Esc 捕获使用）。
 */
export function isNativeImeKeyEvent(e: globalThis.KeyboardEvent): boolean {
  return (
    Boolean(e.isComposing) ||
    e.key === "Process" ||
    e.keyCode === 229 ||
    e.which === 229
  );
}

/**
 * 判断 React 合成键盘事件是否处于输入法组合态（兼容 `isComposing`、`Process` 与 `keyCode === 229`）。
 */
export function isImeKeyEvent(e: KeyboardEvent<HTMLElement>): boolean {
  const native = e.nativeEvent;
  return (
    Boolean(native.isComposing) ||
    e.key === "Process" ||
    native.keyCode === 229 ||
    native.which === 229
  );
}

/**
 * 提供输入法组合态守卫 Hook，用于拦截中文/日文等输入法回车选词或 Esc 取消候选词导致的误触发。
 */
export function useImeCompositionGuard() {
  const composingRef = useRef(false);
  const lastCompositionEndAtRef = useRef(0);

  const onCompositionStart = useCallback(() => {
    composingRef.current = true;
  }, []);

  const onCompositionEnd = useCallback(() => {
    composingRef.current = false;
    lastCompositionEndAtRef.current = performance.now();
  }, []);

  const isComposing = useCallback((): boolean => {
    if (composingRef.current) return true;
    const elapsed = performance.now() - lastCompositionEndAtRef.current;
    return lastCompositionEndAtRef.current > 0 && elapsed < IME_COMPOSITION_END_GUARD_MS;
  }, []);

  const isImeEvent = useCallback((e: KeyboardEvent<HTMLElement>): boolean => {
    if (isImeKeyEvent(e) || composingRef.current) {
      return true;
    }
    if (e.key === "Enter" || e.key === "Escape") {
      const elapsed = performance.now() - lastCompositionEndAtRef.current;
      if (lastCompositionEndAtRef.current > 0 && elapsed < IME_COMPOSITION_END_GUARD_MS) {
        lastCompositionEndAtRef.current = 0;
        return true;
      }
    } else {
      lastCompositionEndAtRef.current = 0;
    }
    return false;
  }, []);

  return useMemo(
    () => ({
      onCompositionStart,
      onCompositionEnd,
      isComposing,
      isImeEvent,
    }),
    [onCompositionStart, onCompositionEnd, isComposing, isImeEvent]
  );
}

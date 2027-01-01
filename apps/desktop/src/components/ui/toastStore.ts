import type { BannerTone } from "./ToastBanner";

export interface ToastItem {
  id: string;
  tone: BannerTone;
  text: string;
  durationMs: number;
}

export interface ToastTimerScheduler {
  setTimeout: (callback: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimeout: (handle: ReturnType<typeof setTimeout>) => void;
}

export const DEFAULT_TOAST_DURATION_MS = 2000;
export const MAX_VISIBLE_TOASTS = 4;

type Listener = (items: ToastItem[]) => void;

interface ToastTimerState {
  timer: ReturnType<typeof setTimeout> | null;
  hovered: boolean;
  expired: boolean;
}

const defaultTimerScheduler: ToastTimerScheduler = {
  setTimeout: (callback, ms) => globalThis.setTimeout(callback, ms),
  clearTimeout: (handle) => globalThis.clearTimeout(handle),
};

let timerScheduler: ToastTimerScheduler = defaultTimerScheduler;
let items: ToastItem[] = [];
const listeners = new Set<Listener>();
const timerStates = new Map<string, ToastTimerState>();

function emit(): void {
  const snapshot = [...items];
  for (const fn of listeners) {
    fn(snapshot);
  }
}

function cleanupToastTimerState(id: string): void {
  const state = timerStates.get(id);
  if (!state) return;
  if (state.timer !== null) {
    timerScheduler.clearTimeout(state.timer);
    state.timer = null;
  }
  timerStates.delete(id);
}

function handleToastTimeout(id: string): void {
  const state = timerStates.get(id);
  if (!state) return;
  state.timer = null;
  state.expired = true;
  // 鼠标悬停期间保留弹窗，待鼠标移出后再立即关闭
  if (!state.hovered) {
    dismissToast(id);
  }
}

export function getToastItems(): ToastItem[] {
  return [...items];
}

export function subscribeToasts(listener: Listener): () => void {
  listeners.add(listener);
  listener([...items]);
  return () => {
    listeners.delete(listener);
  };
}

export function dismissToast(id: string): void {
  cleanupToastTimerState(id);
  const next = items.filter((t) => t.id !== id);
  if (next.length !== items.length) {
    items = next;
    emit();
  }
}

export function setToastHovered(id: string, hovered: boolean): void {
  const state = timerStates.get(id);
  if (!state || state.hovered === hovered) return;
  state.hovered = hovered;
  // 鼠标移出后若停留时间已到期，立即消失
  if (!hovered && state.expired) {
    dismissToast(id);
  }
}

export function showToast(
  tone: BannerTone,
  text: string,
  durationMs = DEFAULT_TOAST_DURATION_MS
): string {
  const trimmed = text.trim();
  if (!trimmed) return "";

  const id = `zf-toast-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`;
  const entry: ToastItem = { id, tone, text: trimmed, durationMs };

  // 移除超出上限的旧通知并清理计时器与悬停状态
  const combined = [entry, ...items];
  if (combined.length > MAX_VISIBLE_TOASTS) {
    for (const dropped of combined.slice(MAX_VISIBLE_TOASTS)) {
      cleanupToastTimerState(dropped.id);
    }
  }
  items = combined.slice(0, MAX_VISIBLE_TOASTS);

  const state: ToastTimerState = {
    timer: null,
    hovered: false,
    expired: false,
  };
  timerStates.set(id, state);
  emit();

  if (durationMs > 0 && timerStates.has(id)) {
    state.timer = timerScheduler.setTimeout(() => {
      handleToastTimeout(id);
    }, durationMs);
  }

  return id;
}

export const toast = {
  info: (text: string, durationMs = DEFAULT_TOAST_DURATION_MS) =>
    showToast("info", text, durationMs),
  ok: (text: string, durationMs = DEFAULT_TOAST_DURATION_MS) =>
    showToast("ok", text, durationMs),
  warn: (text: string, durationMs = DEFAULT_TOAST_DURATION_MS) =>
    showToast("warn", text, durationMs),
  err: (text: string, durationMs = DEFAULT_TOAST_DURATION_MS) =>
    showToast("err", text, durationMs),
};

/** 仅供单元测试注入可控定时器并重置队列状态。 */
export function resetToastStoreForTest(scheduler?: ToastTimerScheduler): void {
  for (const id of [...timerStates.keys()]) {
    cleanupToastTimerState(id);
  }
  items = [];
  listeners.clear();
  timerScheduler = scheduler ?? defaultTimerScheduler;
}

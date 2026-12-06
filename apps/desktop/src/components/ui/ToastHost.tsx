import { useEffect, useState } from "react";
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from "lucide-react";
import type { BannerTone } from "./ToastBanner";

export interface ToastItem {
  id: string;
  tone: BannerTone;
  text: string;
  durationMs: number;
}

const DEFAULT_TOAST_DURATION_MS = 1000;
const MAX_VISIBLE_TOASTS = 4;

type Listener = (items: ToastItem[]) => void;

let items: ToastItem[] = [];
const listeners = new Set<Listener>();
const timers = new Map<string, number>();

function emit() {
  const snapshot = [...items];
  for (const fn of listeners) {
    fn(snapshot);
  }
}

export function dismissToast(id: string): void {
  const timer = timers.get(id);
  if (timer !== undefined) {
    window.clearTimeout(timer);
    timers.delete(id);
  }
  const next = items.filter((t) => t.id !== id);
  if (next.length !== items.length) {
    items = next;
    emit();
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

  // 移除超出上限的旧通知并清理计时器
  const combined = [entry, ...items];
  if (combined.length > MAX_VISIBLE_TOASTS) {
    for (const dropped of combined.slice(MAX_VISIBLE_TOASTS)) {
      const oldTimer = timers.get(dropped.id);
      if (oldTimer !== undefined) {
        window.clearTimeout(oldTimer);
        timers.delete(dropped.id);
      }
    }
  }
  items = combined.slice(0, MAX_VISIBLE_TOASTS);
  emit();

  if (durationMs > 0) {
    const timer = window.setTimeout(() => {
      dismissToast(id);
    }, durationMs);
    timers.set(id, timer);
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

const TONE_ICONS: Record<BannerTone, typeof Info> = {
  info: Info,
  ok: CheckCircle2,
  warn: AlertTriangle,
  err: AlertCircle,
};

export function ToastHost() {
  const [list, setList] = useState<ToastItem[]>(() => [...items]);

  useEffect(() => {
    listeners.add(setList);
    setList([...items]);
    return () => {
      listeners.delete(setList);
    };
  }, []);

  if (list.length === 0) return null;

  return (
    <div className="zf-toast-host" aria-live="polite" aria-atomic="false">
      {list.map((item) => {
        const Icon = TONE_ICONS[item.tone] ?? Info;
        return (
          <div
            key={item.id}
            role="status"
            className={`zf-toast-popup zf-toast-popup-${item.tone}`}
          >
            <Icon size={15} className="zf-toast-popup-icon" aria-hidden="true" />
            <span className="zf-toast-popup-text">{item.text}</span>
            <button
              type="button"
              className="zf-toast-popup-close"
              aria-label="关闭通知"
              onClick={() => dismissToast(item.id)}
            >
              <X size={13} />
            </button>
          </div>
        );
      })}
    </div>
  );
}

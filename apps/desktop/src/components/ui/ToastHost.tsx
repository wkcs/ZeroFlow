import { useEffect, useState } from "react";
import { AlertCircle, AlertTriangle, CheckCircle2, Info, X } from "lucide-react";
import type { BannerTone } from "./ToastBanner";
import {
  DEFAULT_TOAST_DURATION_MS,
  dismissToast,
  getToastItems,
  setToastHovered,
  showToast,
  subscribeToasts,
  toast,
  type ToastItem,
} from "./toastStore";

export {
  DEFAULT_TOAST_DURATION_MS,
  dismissToast,
  setToastHovered,
  showToast,
  toast,
  type ToastItem,
};

const TONE_ICONS: Record<BannerTone, typeof Info> = {
  info: Info,
  ok: CheckCircle2,
  warn: AlertTriangle,
  err: AlertCircle,
};

export function ToastHost() {
  const [list, setList] = useState<ToastItem[]>(() => getToastItems());

  useEffect(() => subscribeToasts(setList), []);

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
            onMouseEnter={() => setToastHovered(item.id, true)}
            onMouseMove={() => setToastHovered(item.id, true)}
            onMouseLeave={() => setToastHovered(item.id, false)}
          >
            <Icon size={15} strokeWidth={1.5} className="zf-toast-popup-icon" aria-hidden="true" />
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

import { useCallback, useEffect, useState, type MouseEvent as ReactMouseEvent } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { isTauriEnv } from "../../api";
import { useI18n } from "../../i18n";
import { isMacOS } from "../../platform";

const INTERACTIVE_DRAG_SELECTOR =
  'button, a, input, textarea, select, option, [role="button"], [role="tab"], [role="combobox"], [role="listbox"], [role="menuitem"], [role="switch"], [role="checkbox"], [contenteditable="true"], .zf-select-trigger, .zf-seg-item, .zf-studio-switcher-trigger, .zf-browser-tab';

/**
 * 原生窗口拖拽与双击最大化双保险钩子：
 * - Tauri 的 data-tauri-drag-region 仅判断命中元素自身，不向上冒泡；
 * - 本钩子为侧栏顶部行与所有 SheetHeader 的非交互空白/文案区兜底，
 *   确保单击拖窗、双击最大化/还原始终灵敏。
 */
export function useWindowDragHandlers() {
  const inTauri = isTauriEnv();

  const onMouseDown = useCallback(
    (e: ReactMouseEvent<HTMLElement>) => {
      if (!inTauri || e.button !== 0) return;
      const rawTarget = e.target as Node | null;
      const el =
        rawTarget instanceof Element ? rawTarget : rawTarget?.parentElement ?? null;
      if (!el) return;
      if (el.hasAttribute("data-tauri-drag-region")) return;
      if (el.closest(INTERACTIVE_DRAG_SELECTOR)) return;

      const win = getCurrentWindow();
      if (e.detail === 2) {
        void win.toggleMaximize().catch(() => {});
      } else if (e.detail === 1) {
        void win.startDragging().catch(() => {});
      }
    },
    [inTauri]
  );

  return { onMouseDown };
}

interface WindowControlsProps {
  onMaximizedChange?: (maximized: boolean) => void;
}

/**
 * Windows / Linux 极简窗口控制按钮组：
 * - 独立悬置于窗口右上角（不新增顶部菜单栏行），macOS 由原生红绿灯接管不渲染；
 * - 最右侧 SheetHeader 通过 reserveWindowControls 自动预留右侧安全边距。
 */
export function WindowControls({ onMaximizedChange }: WindowControlsProps) {
  const inTauri = isTauriEnv();
  const isMac = isMacOS();
  const { t } = useI18n();
  const [maximized, setMaximized] = useState(false);
  const [focused, setFocused] = useState(true);

  useEffect(() => {
    if (!inTauri) return;
    let active = true;
    const win = getCurrentWindow();
    const unlisteners: Array<() => void> = [];

    const syncWindowState = async () => {
      try {
        const [nextMax, nextFs] = await Promise.all([
          win.isMaximized().catch(() => false),
          win.isFullscreen().catch(() => false),
        ]);
        if (active) {
          setMaximized(nextMax);
          onMaximizedChange?.(nextMax || nextFs);
        }
      } catch {
        // 浏览器预览环境忽略窗口查询失败
      }
    };

    void syncWindowState();

    void win
      .onResized(() => {
        void syncWindowState();
      })
      .then((unlisten) => {
        if (active) unlisteners.push(unlisten);
        else unlisten();
      })
      .catch(() => {});

    void win
      .onFocusChanged(({ payload }) => {
        if (active) setFocused(payload);
      })
      .then((unlisten) => {
        if (active) unlisteners.push(unlisten);
        else unlisten();
      })
      .catch(() => {});

    return () => {
      active = false;
      for (const fn of unlisteners) fn();
    };
  }, [inTauri, onMaximizedChange]);

  if (isMac) return null;

  const handleMinimize = () => {
    if (!inTauri) return;
    void getCurrentWindow().minimize().catch(() => {});
  };

  const handleToggleMaximize = () => {
    if (!inTauri) return;
    const win = getCurrentWindow();
    void win
      .toggleMaximize()
      .then(() => win.isMaximized())
      .then((next) => {
        setMaximized(next);
        onMaximizedChange?.(next);
      })
      .catch(() => {});
  };

  const handleClose = () => {
    if (!inTauri) return;
    const win = getCurrentWindow();
    void win.close().catch(() => {
      void win.destroy().catch(() => {});
    });
  };

  return (
    <div
      className={`zf-window-controls-overlay ${focused ? "" : "is-unfocused"}`.trim()}
      role="group"
      aria-label="窗口控制"
    >
      <button
        type="button"
        className="zf-win-ctrl-btn"
        title={t("menu.minimize")}
        aria-label={t("menu.minimize")}
        onClick={handleMinimize}
      >
        <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
          <line
            x1="1"
            y1="5"
            x2="9"
            y2="5"
            stroke="currentColor"
            strokeWidth="1.2"
            strokeLinecap="round"
          />
        </svg>
      </button>

      <button
        type="button"
        className="zf-win-ctrl-btn"
        title={maximized ? t("menu.restore") : t("menu.maximize")}
        aria-label={maximized ? t("menu.restore") : t("menu.maximize")}
        onClick={handleToggleMaximize}
      >
        {maximized ? (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
            <path d="M3 2.5V1.5h5.5V7H7.5" stroke="currentColor" strokeWidth="1.15" strokeLinecap="round" />
            <rect x="1.5" y="2.8" width="5.7" height="5.7" rx="1.1" stroke="currentColor" strokeWidth="1.15" />
          </svg>
        ) : (
          <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
            <rect x="1.5" y="1.5" width="7" height="7" rx="1.3" stroke="currentColor" strokeWidth="1.15" />
          </svg>
        )}
      </button>

      <button
        type="button"
        className="zf-win-ctrl-btn is-close"
        title={t("menu.closeWindow")}
        aria-label={t("menu.closeWindow")}
        onClick={handleClose}
      >
        <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
          <path
            d="M1.75 1.75L8.25 8.25M8.25 1.75L1.75 8.25"
            stroke="currentColor"
            strokeWidth="1.2"
            strokeLinecap="round"
          />
        </svg>
      </button>
    </div>
  );
}

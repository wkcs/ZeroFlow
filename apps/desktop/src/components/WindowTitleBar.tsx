import { useEffect, useState, type MouseEvent as ReactMouseEvent } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { isTauriEnv } from "../api";
import { useI18n } from "../i18n";
import { formatShortcut, isMacOS } from "../platform";
import { TitlebarMenuBar } from "./TitlebarMenuBar";
import { BrandMark, Button, useTitlebarSlot } from "./ui";

interface Props {
  sidebarCollapsed: boolean;
  onToggleSidebar: () => void;
  contextTitle?: string | null;
  contextSub?: string | null;
  onMaximizedChange?: (maximized: boolean) => void;
  /** Windows / Linux 顶栏菜单栏动作分发（与 macOS 原生菜单共用 actionId） */
  onMenuAction: (actionId: string) => void;
}

export function WindowTitleBar({
  sidebarCollapsed,
  onToggleSidebar,
  contextTitle,
  contextSub,
  onMaximizedChange,
  onMenuAction,
}: Props) {
  const inTauri = isTauriEnv();
  const isMac = isMacOS();
  const { t } = useI18n();
  const titlebarSlot = useTitlebarSlot();
  const [maximized, setMaximized] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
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
          setFullscreen(nextFs);
          onMaximizedChange?.(nextMax || nextFs);
        }
      } catch {
        // ignore outside native window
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

  // 统一兜底：顶栏内非交互区域（空白/纯文本/徽章）支持单击拖拽与双击最大化/还原
  const handleTitlebarMouseDown = (e: ReactMouseEvent<HTMLElement>) => {
    if (!inTauri || e.button !== 0) return;
    const rawTarget = e.target as Node | null;
    const el =
      rawTarget instanceof Element ? rawTarget : rawTarget?.parentElement ?? null;
    if (!el) return;
    if (el.hasAttribute("data-tauri-drag-region")) return;
    if (
      el.closest(
        'button, a, input, textarea, select, option, [role="button"], [role="tab"], [role="combobox"], [role="listbox"], [role="menuitem"], [role="switch"], [role="checkbox"], [contenteditable="true"], .zf-select-trigger, .zf-seg-item, .zf-studio-switcher-trigger, .zf-browser-tab'
      )
    ) {
      return;
    }
    const win = getCurrentWindow();
    if (e.detail === 2) {
      void win.toggleMaximize().catch(() => {});
    } else if (e.detail === 1) {
      void win.startDragging().catch(() => {});
    }
  };

  const toggleHint = `${
    sidebarCollapsed ? t("nav.expandSidebar") : t("nav.collapseSidebar")
  } (${formatShortcut("toggleSidebar")})`;

  // macOS 非全屏 Tauri 窗口预留左侧原生红绿灯安全区
  const reserveMacTrafficLights = inTauri && isMac && !fullscreen;
  const hasCustom = Boolean(titlebarSlot?.hasCustomContent);
  // Windows / Linux 桌面外壳：顶栏应用菜单栏 + 右上角自绘窗口控制按钮
  const showWinChrome = !isMac;

  return (
    <>
      {/* Windows / Linux 顶层菜单与窗口控制条：
          独立于下方融合顶栏，菜单与窗口控制按钮均不占用三栏分栏标题区的宽度，
          保证顶栏与主体分栏线逐像素对齐 */}
      {showWinChrome && (
        <div
          className={`zf-window-menubar-row ${focused ? "" : "is-unfocused"}`.trim()}
          onMouseDown={handleTitlebarMouseDown}
        >
          <TitlebarMenuBar onAction={onMenuAction} maximized={maximized} />
          <div className="zf-window-menubar-spacer" />
          <div className="zf-win-controls" role="group" aria-label="Window controls">
            <button
              type="button"
              className="zf-win-btn"
              title={t("menu.minimize")}
              aria-label={t("menu.minimize")}
              onClick={handleMinimize}
            >
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <line
                  x1="0.5"
                  y1="5"
                  x2="9.5"
                  y2="5"
                  stroke="currentColor"
                  strokeWidth="1.1"
                  strokeLinecap="round"
                />
              </svg>
            </button>

            <button
              type="button"
              className="zf-win-btn"
              title={maximized ? t("menu.restore") : t("menu.maximize")}
              aria-label={maximized ? t("menu.restore") : t("menu.maximize")}
              onClick={handleToggleMaximize}
            >
              {maximized ? (
                <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
                  <path
                    d="M3 2.5V1.25h5.75V7H7.5"
                    stroke="currentColor"
                    strokeWidth="1.1"
                  />
                  <rect
                    x="1.25"
                    y="2.75"
                    width="6"
                    height="6"
                    rx="0.6"
                    stroke="currentColor"
                    strokeWidth="1.1"
                  />
                </svg>
              ) : (
                <svg width="10" height="10" viewBox="0 0 10 10" fill="none" aria-hidden="true">
                  <rect
                    x="1.25"
                    y="1.25"
                    width="7.5"
                    height="7.5"
                    rx="0.7"
                    stroke="currentColor"
                    strokeWidth="1.1"
                  />
                </svg>
              )}
            </button>

            <button
              type="button"
              className="zf-win-btn is-close"
              title={t("menu.closeWindow")}
              aria-label={t("menu.closeWindow")}
              onClick={handleClose}
            >
              <svg width="10" height="10" viewBox="0 0 10 10" aria-hidden="true">
                <path
                  d="M1.25 1.25L8.75 8.75M8.75 1.25L1.25 8.75"
                  stroke="currentColor"
                  strokeWidth="1.15"
                  strokeLinecap="round"
                />
              </svg>
            </button>
          </div>
        </div>
      )}

      <header
        className={[
          "zf-titlebar",
          focused ? "" : "is-unfocused",
          reserveMacTrafficLights ? "is-mac-overlay" : "",
          fullscreen ? "is-fullscreen" : "",
          sidebarCollapsed ? "is-sidebar-collapsed" : "",
          hasCustom ? "has-custom-slot" : "",
        ]
          .filter(Boolean)
          .join(" ")}
        data-tauri-drag-region
        onMouseDown={handleTitlebarMouseDown}
      >
      {/* 与侧栏等宽的固定品牌与抽屉控制槽位（不随下方抽屉收起而变化） */}
      <div className="zf-titlebar-brand-slot" data-tauri-drag-region>
        <div className="zf-titlebar-brand">
          <BrandMark size={18} />
          <span className="zf-titlebar-brand-name">ZeroFlow</span>
        </div>

        <Button
          variant="ghost"
          size="icon"
          className="zf-titlebar-sidebar-toggle"
          title={toggleHint}
          aria-label={sidebarCollapsed ? t("nav.expandSidebar") : t("nav.collapseSidebar")}
          onClick={onToggleSidebar}
        >
          {sidebarCollapsed ? (
            <PanelLeftOpen size={16} strokeWidth={1.5} />
          ) : (
            <PanelLeftClose size={16} strokeWidth={1.5} />
          )}
        </Button>
      </div>

      {/* 右侧统一顶栏插槽：无页面接管时展示默认面包屑 + 弹性拖拽区 */}
      <div className="zf-titlebar-main" data-tauri-drag-region>
        <div
          ref={titlebarSlot?.setSlotEl}
          className={`zf-titlebar-slot ${hasCustom ? "is-active" : ""}`.trim()}
          data-tauri-drag-region
        />

        {!hasCustom && (
          <>
            {(contextTitle || contextSub) && (
              <div className="zf-titlebar-context">
                {contextSub && <span className="zf-titlebar-context-sub">{contextSub}</span>}
                {contextSub && contextTitle && (
                  <span className="zf-titlebar-context-sep">/</span>
                )}
                {contextTitle && (
                  <span className="zf-titlebar-context-title">{contextTitle}</span>
                )}
              </div>
            )}
            <div className="zf-titlebar-drag-spacer" data-tauri-drag-region />
          </>
        )}
      </div>

      </header>
    </>
  );
}

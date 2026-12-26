import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { isTauriEnv } from "../api";
import { BrandMark, Button } from "./ui";

interface Props {
  sidebarCollapsed: boolean;
  onToggleSidebar: () => void;
  contextTitle?: string | null;
  contextSub?: string | null;
  onMaximizedChange?: (maximized: boolean) => void;
}

export function WindowTitleBar({
  sidebarCollapsed,
  onToggleSidebar,
  contextTitle,
  contextSub,
  onMaximizedChange,
}: Props) {
  const inTauri = isTauriEnv();
  const [maximized, setMaximized] = useState(false);
  const [focused, setFocused] = useState(true);

  useEffect(() => {
    if (!inTauri) return;
    let active = true;
    const win = getCurrentWindow();
    const unlisteners: Array<() => void> = [];

    const syncMaximized = async () => {
      try {
        const next = await win.isMaximized();
        if (active) {
          setMaximized(next);
          onMaximizedChange?.(next);
        }
      } catch {
        // ignore outside native window
      }
    };

    void syncMaximized();

    void win
      .onResized(() => {
        void syncMaximized();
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

  return (
    <header
      className={`zf-titlebar ${sidebarCollapsed ? "is-collapsed" : ""} ${
        focused ? "" : "is-unfocused"
      }`.trim()}
    >
      {/* 左侧与侧边栏等宽无缝衔接的品牌与拖拽区 */}
      <div className="zf-titlebar-sidebar" data-tauri-drag-region>
        <div className="zf-titlebar-brand" data-tauri-drag-region>
          <BrandMark size={19} />
          {!sidebarCollapsed && <span className="zf-titlebar-brand-name">ZeroFlow</span>}
        </div>
        {!sidebarCollapsed && (
          <Button
            variant="ghost"
            size="icon"
            className="zf-titlebar-sidebar-toggle"
            title="收起侧边栏"
            aria-label="收起侧边栏"
            onClick={onToggleSidebar}
          >
            <PanelLeftClose size={16} strokeWidth={1.5} />
          </Button>
        )}
      </div>

      {/* 主区沉浸式拖拽栏 + 当前上下文轻提示 + Windows 原生风格窗口控制按钮 */}
      <div className="zf-titlebar-main">
        <div className="zf-titlebar-main-left" data-tauri-drag-region>
          {sidebarCollapsed && (
            <Button
              variant="ghost"
              size="icon"
              className="zf-titlebar-sidebar-toggle"
              title="展开侧边栏"
              aria-label="展开侧边栏"
              onClick={onToggleSidebar}
            >
              <PanelLeftOpen size={16} strokeWidth={1.5} />
            </Button>
          )}
          {(contextTitle || contextSub) && (
            <div className="zf-titlebar-context">
              {contextSub && <span className="zf-titlebar-context-sub">{contextSub}</span>}
              {contextSub && contextTitle && (
                <span className="zf-titlebar-context-sep">/</span>
              )}
              {contextTitle && <span className="zf-titlebar-context-title">{contextTitle}</span>}
            </div>
          )}
        </div>

        <div className="zf-titlebar-drag-spacer" data-tauri-drag-region />

        {inTauri && (
          <div className="zf-win-controls" role="group" aria-label="窗口控制">
            <button
              type="button"
              className="zf-win-btn"
              title="最小化"
              aria-label="最小化窗口"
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
              title={maximized ? "还原" : "最大化"}
              aria-label={maximized ? "还原窗口" : "最大化窗口"}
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
              title="关闭"
              aria-label="关闭窗口"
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
        )}
      </div>
    </header>
  );
}

import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  Activity,
  ChevronLeft,
  ChevronRight,
  FileCode2,
  FileDiff,
  FileText,
  FolderTree,
  Layers,
  Maximize2,
  Minimize2,
  PanelRightClose,
  Plus,
  Puzzle,
  Terminal,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import { attachContextMenu } from "../context-menu";
import { Button } from "../ui";
import type { ContentBrowserTab } from "./browserTypes";

interface TabBarProps {
  tabs: ContentBrowserTab[];
  activeTabId: string;
  maximized: boolean;
  onActivateTab: (tabId: string) => void;
  onCloseTab: (tabId: string) => void;
  onCloseOtherTabs?: (tabId: string) => void;
  onCloseRightTabs?: (tabId: string) => void;
  onAddNewTab: () => void;
  onToggleMaximize: () => void;
  onCollapse: () => void;
  /** 可选：展示在窗口操作按钮左侧的辅助操作插槽（如远端端口转发浮层入口） */
  actionsSlot?: ReactNode;
}

interface PaneProps {
  tabs: ContentBrowserTab[];
  activeTabId: string;
  maximized: boolean;
  onActivateTab: (tabId: string) => void;
  onCloseTab: (tabId: string) => void;
  onCloseOtherTabs?: (tabId: string) => void;
  onCloseRightTabs?: (tabId: string) => void;
  onAddNewTab: () => void;
  onToggleMaximize: () => void;
  onCollapse: () => void;
  /** 为 true 时隐藏内置标签栏（用于标签栏已上移融入窗口顶栏的场景） */
  hideTabBar?: boolean;
  actionsSlot?: ReactNode;
  renderTabContent: (tab: ContentBrowserTab, isActive: boolean) => ReactNode;
}

function TabIcon({ kind }: { kind: ContentBrowserTab["kind"] }) {
  switch (kind) {
    case "canvas":
      return <Layers size={13} strokeWidth={1.5} />;
    case "trace":
      return <Activity size={13} strokeWidth={1.5} />;
    case "artifacts":
    case "artifact":
      return <FileCode2 size={13} strokeWidth={1.5} />;
    case "diff":
      return <FileDiff size={13} strokeWidth={1.5} />;
    case "files":
      return <FolderTree size={13} strokeWidth={1.5} />;
    case "file":
      return <FileText size={13} strokeWidth={1.5} />;
    case "terminal":
      return <Terminal size={13} strokeWidth={1.5} />;
    case "plugin":
      return <Puzzle size={13} strokeWidth={1.5} />;
    default:
      return <Plus size={13} strokeWidth={1.5} />;
  }
}

/**
 * 独立的内容浏览器多标签栏（可放在窗口顶栏右半区，也可内嵌于面板顶部）：
 * - 非被动 wheel 监听把纵向滚轮转为横向滚动，同时兼容触控板横向滑动
 * - 溢出时按需展示左右滚动箭头按钮，且 `+` 新建标签按钮永久固定可见
 * - 激活标签变化时自动平滑滚入视口
 */
export function ContentBrowserTabBar({
  tabs,
  activeTabId,
  maximized,
  onActivateTab,
  onCloseTab,
  onCloseOtherTabs,
  onCloseRightTabs,
  onAddNewTab,
  onToggleMaximize,
  onCollapse,
  actionsSlot,
}: TabBarProps) {
  const { t } = useI18n();
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const [canScrollLeft, setCanScrollLeft] = useState(false);
  const [canScrollRight, setCanScrollRight] = useState(false);

  const syncScrollIndicators = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    setCanScrollLeft(el.scrollLeft > 2);
    setCanScrollRight(el.scrollLeft + el.clientWidth < el.scrollWidth - 2);
  }, []);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;

    syncScrollIndicators();

    // 将鼠标纵向滚轮转换为横向滚动，彻底解决多标签溢出后无法滑动的问题
    const onWheel = (e: WheelEvent) => {
      if (el.scrollWidth <= el.clientWidth) return;
      if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) {
        e.preventDefault();
        el.scrollLeft += e.deltaY;
      }
    };

    const onScroll = () => syncScrollIndicators();
    el.addEventListener("wheel", onWheel, { passive: false });
    el.addEventListener("scroll", onScroll, { passive: true });

    const ro = new ResizeObserver(syncScrollIndicators);
    ro.observe(el);

    return () => {
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("scroll", onScroll);
      ro.disconnect();
    };
  }, [syncScrollIndicators, tabs.length]);

  // 激活标签变化时自动滚入可视区域
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const activeEl = el.querySelector<HTMLElement>("[aria-selected='true']");
    activeEl?.scrollIntoView({ behavior: "smooth", block: "nearest", inline: "nearest" });
    const timer = window.setTimeout(syncScrollIndicators, 180);
    return () => window.clearTimeout(timer);
  }, [activeTabId, tabs.length, syncScrollIndicators]);

  const scrollBy = (delta: number) => {
    scrollRef.current?.scrollBy({ left: delta, behavior: "smooth" });
  };

  return (
    <div className="zf-browser-tabbar" data-tauri-drag-region>
      {canScrollLeft && (
        <button
          type="button"
          className="zf-browser-scroll-btn"
          aria-label="向左滚动标签栏"
          title="向左滚动"
          onClick={() => scrollBy(-180)}
        >
          <ChevronLeft size={13} strokeWidth={1.5} />
        </button>
      )}

      <div ref={scrollRef} className="zf-browser-tablist" role="tablist" data-tauri-drag-region>
        {tabs.map((tab, idx) => {
          const active = tab.id === activeTabId;
          const prevActive = idx > 0 && tabs[idx - 1]?.id === activeTabId;
          const displayTitle = tab.kind === "diff" ? t("runtimeV3.turnDiff.tabLabel") : tab.title;
          return (
            <div
              key={tab.id}
              role="tab"
              aria-selected={active}
              tabIndex={0}
              title={
                tab.relPath ||
                tab.artifactKey ||
                (tab.nodeKey && tab.nodeKey !== tab.title
                  ? `${tab.title} (${tab.nodeKey})`
                  : displayTitle)
              }
              className={`zf-browser-tab ${active ? "is-active" : ""} ${
                prevActive ? "is-after-active" : ""
              }`.trim()}
              onClick={() => onActivateTab(tab.id)}
              onContextMenu={(e) => {
                const hasOthers = tabs.length > 1;
                const hasRight = idx < tabs.length - 1;
                attachContextMenu(e, {
                  sections: [
                    {
                      id: "browser-tab:close",
                      items: [
                        {
                          id: "browser-tab:close-self",
                          label: t("ctx.closeTab"),
                          icon: <X size={13} strokeWidth={1.5} />,
                          disabled: tabs.length <= 1,
                          onSelect: () => onCloseTab(tab.id),
                        },
                        {
                          id: "browser-tab:close-others",
                          label: t("ctx.closeOtherTabs"),
                          disabled: !hasOthers || !onCloseOtherTabs,
                          onSelect: () => onCloseOtherTabs?.(tab.id),
                        },
                        {
                          id: "browser-tab:close-right",
                          label: t("ctx.closeRightTabs"),
                          disabled: !hasRight || !onCloseRightTabs,
                          onSelect: () => onCloseRightTabs?.(tab.id),
                        },
                      ],
                    },
                    {
                      id: "browser-tab:view",
                      items: [
                        {
                          id: "browser-tab:maximize",
                          label: maximized
                            ? t("ctx.restoreBrowser")
                            : t("ctx.maximizeBrowser"),
                          icon: maximized ? (
                            <Minimize2 size={13} strokeWidth={1.5} />
                          ) : (
                            <Maximize2 size={13} strokeWidth={1.5} />
                          ),
                          onSelect: onToggleMaximize,
                        },
                        {
                          id: "browser-tab:new",
                          label: t("ctx.newTab"),
                          icon: <Plus size={13} strokeWidth={1.5} />,
                          onSelect: onAddNewTab,
                        },
                      ],
                    },
                  ],
                });
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" || e.key === " ") {
                  e.preventDefault();
                  onActivateTab(tab.id);
                }
              }}
            >
              <span className="zf-browser-tab-icon">
                <TabIcon kind={tab.kind} />
              </span>
              <span className="zf-browser-tab-title">{displayTitle}</span>
              {typeof tab.count === "number" && tab.count > 0 && (
                <span className="zf-browser-tab-count zf-tabular">{tab.count}</span>
              )}
              <button
                type="button"
                className="zf-browser-tab-close"
                aria-label={`关闭 ${displayTitle}`}
                title="关闭标签页"
                onClick={(e) => {
                  e.stopPropagation();
                  onCloseTab(tab.id);
                }}
              >
                <X size={11} strokeWidth={1.5} />
              </button>
            </div>
          );
        })}
      </div>

      {canScrollRight && (
        <button
          type="button"
          className="zf-browser-scroll-btn"
          aria-label="向右滚动标签栏"
          title="向右滚动"
          onClick={() => scrollBy(180)}
        >
          <ChevronRight size={13} strokeWidth={1.5} />
        </button>
      )}

      <button
        type="button"
        className="zf-browser-add-btn"
        aria-label="新建标签页"
        title="新建标签页"
        onClick={onAddNewTab}
      >
        <Plus size={14} strokeWidth={1.5} />
      </button>

      <div className="zf-browser-window-actions" data-tauri-drag-region>
        {actionsSlot}
        <Button
          variant="ghost"
          size="icon"
          title={maximized ? "还原分屏" : "最大化内容浏览器"}
          aria-label={maximized ? "还原分屏" : "最大化内容浏览器"}
          onClick={onToggleMaximize}
        >
          {maximized ? (
            <Minimize2 size={13} strokeWidth={1.5} />
          ) : (
            <Maximize2 size={13} strokeWidth={1.5} />
          )}
        </Button>
        <Button
          variant="ghost"
          size="icon"
          title="收起右侧内容浏览器"
          aria-label="收起右侧内容浏览器"
          onClick={onCollapse}
        >
          <PanelRightClose size={14} strokeWidth={1.5} />
        </Button>
      </div>
    </div>
  );
}

/**
 * 右侧内容浏览器容器：
 * - 支持将标签栏上移融入窗口顶栏（`hideTabBar`）
 * - 对 terminal 与 files 标签页保活挂载，切换标签不丢失 PTY 会话、文件树展开状态与滚动位置
 */
export function ContentBrowserPane({
  tabs,
  activeTabId,
  maximized,
  onActivateTab,
  onCloseTab,
  onCloseOtherTabs,
  onCloseRightTabs,
  onAddNewTab,
  onToggleMaximize,
  onCollapse,
  hideTabBar = false,
  actionsSlot,
  renderTabContent,
}: PaneProps) {
  const activeTab = tabs.find((t) => t.id === activeTabId) ?? tabs[0] ?? null;
  const keepAliveTabs = tabs.filter((t) => t.kind === "terminal" || t.kind === "files");

  return (
    <section className="zf-browser-pane" aria-label="内容浏览器">
      {!hideTabBar && (
        <ContentBrowserTabBar
          tabs={tabs}
          activeTabId={activeTabId}
          maximized={maximized}
          onActivateTab={onActivateTab}
          onCloseTab={onCloseTab}
          onCloseOtherTabs={onCloseOtherTabs}
          onCloseRightTabs={onCloseRightTabs}
          onAddNewTab={onAddNewTab}
          onToggleMaximize={onToggleMaximize}
          onCollapse={onCollapse}
          actionsSlot={actionsSlot}
        />
      )}

      <div className="zf-browser-body">
        {/* 终端与文件树标签保活挂载，切换标签不丢失输出、展开状态与滚动位置 */}
        {keepAliveTabs.map((kTab) => {
          const isActive = activeTab?.id === kTab.id;
          return (
            <div
              key={kTab.id}
              className="zf-browser-content-slot"
              style={{ display: isActive ? "flex" : "none" }}
            >
              {renderTabContent(kTab, isActive)}
            </div>
          );
        })}

        {/* 其余标签按需渲染 */}
        {activeTab && activeTab.kind !== "terminal" && activeTab.kind !== "files" && (
          <div key={activeTab.id} className="zf-browser-content-slot">
            {renderTabContent(activeTab, true)}
          </div>
        )}

        {!activeTab && (
          <div className="zf-browser-empty-wrap">
            <Button variant="secondary" size="sm" onClick={onAddNewTab}>
              <Plus size={13} /> 打开新标签页
            </Button>
          </div>
        )}
      </div>
    </section>
  );
}

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from "react";
import { api } from "../../api";
import { LOCAL_HOST_ID, type HostId } from "../../types";
import type { ContentBrowserTab } from "./browserTypes";

export type BrowserCoreTabKind = "canvas" | "artifacts" | "diff" | "files" | "terminal";

const CORE_TAB_TITLES: Record<BrowserCoreTabKind, string> = {
  canvas: "画布",
  artifacts: "交付件",
  diff: "变更",
  files: "文件",
  terminal: "终端",
};

export interface ContentBrowserTabsOptions {
  /** 终端 PTY 所属主机 ID（默认 `"local"`，严禁跨机混用） */
  hostId?: HostId;
  /** 终端 PTY 会话 ID 的命名空间（按会话隔离） */
  namespace: string;
  initialTabs: ContentBrowserTab[];
  initialActiveId: string;
}

/** 新标签页可被原地替换为的目标 */
export type ReplaceNewTabTarget =
  | { mode: "core"; kind: BrowserCoreTabKind; count?: number }
  | { mode: "file"; filePath: string; relPath: string }
  | { mode: "plugin"; pluginName: string; slotId: string; title: string };

function fileBaseName(relPath: string, filePath: string): string {
  return (
    relPath.split(/[\\/]/).pop() ||
    filePath.split(/[\\/]/).pop() ||
    "文件"
  );
}

/**
 * 内容浏览器多标签状态与操作（标签增删切换、终端 PTY 回收、新标签页原地替换）。
 * 与具体标签种类无关：由调用方决定允许打开哪些面板（工作流会话含画布/交付件/轨迹，普通对话仅文件/终端）。
 */
export function useContentBrowserTabs({
  hostId = LOCAL_HOST_ID,
  namespace,
  initialTabs,
  initialActiveId,
}: ContentBrowserTabsOptions) {
  const [browserOpen, setBrowserOpen] = useState(true);
  const [browserMaximized, setBrowserMaximized] = useState(false);
  const [browserTabs, setBrowserTabs] = useState<ContentBrowserTab[]>(initialTabs);
  const [activeBrowserTabId, setActiveBrowserTabId] = useState(initialActiveId);
  const newTabSeqRef = useRef(1);
  const termSeqRef = useRef(2);

  const closeTerminalIfNeeded = useCallback(
    (tab: ContentBrowserTab) => {
      if (tab.kind === "terminal" && tab.sessionId) {
        void api.forHost(hostId).ptyClose(tab.sessionId).catch(() => {});
      }
    },
    [hostId]
  );

  const buildCoreTab = useCallback(
    (kind: BrowserCoreTabKind, count?: number): ContentBrowserTab => {
      if (kind === "terminal") {
        return {
          id: `core:${kind}`,
          kind,
          title: CORE_TAB_TITLES[kind],
          sessionId: `term:${hostId}:${namespace}:${termSeqRef.current++}`,
        };
      }
      return count !== undefined
        ? { id: `core:${kind}`, kind, title: CORE_TAB_TITLES[kind], count }
        : { id: `core:${kind}`, kind, title: CORE_TAB_TITLES[kind] };
    },
    [hostId, namespace]
  );

  /** 打开（或聚焦）核心面板标签：文件 / 终端等 */
  const openCoreTab = useCallback(
    (kind: BrowserCoreTabKind, count?: number) => {
      const id = `core:${kind}`;
      setBrowserOpen(true);
      setBrowserTabs((prev) =>
        prev.some((t) => t.id === id) ? prev : [...prev, buildCoreTab(kind, count)]
      );
      setActiveBrowserTabId(id);
    },
    [buildCoreTab]
  );

  /** 打开（或聚焦）工作区文件预览标签（同路径复用） */
  const openFileTab = useCallback((filePath: string, relPath: string) => {
    const id = `file:${filePath}`;
    setBrowserOpen(true);
    setBrowserTabs((prev) =>
      prev.some((t) => t.id === id)
        ? prev
        : [
            ...prev,
            {
              id,
              kind: "file",
              title: fileBaseName(relPath, filePath),
              filePath,
              relPath,
            },
          ]
    );
    setActiveBrowserTabId(id);
  }, []);

  const activateTab = useCallback((tabId: string) => {
    setActiveBrowserTabId(tabId);
  }, []);

  const closeTab = useCallback(
    (tabId: string) => {
      setBrowserTabs((prev) => {
        const target = prev.find((t) => t.id === tabId);
        if (target) closeTerminalIfNeeded(target);
        const idx = prev.findIndex((t) => t.id === tabId);
        const next = prev.filter((t) => t.id !== tabId);
        if (activeBrowserTabId === tabId) {
          const fallback = next[Math.min(idx, next.length - 1)] ?? null;
          setActiveBrowserTabId(fallback?.id ?? "");
        }
        return next;
      });
    },
    [activeBrowserTabId, closeTerminalIfNeeded]
  );

  const closeOtherTabs = useCallback(
    (keepTabId: string) => {
      setBrowserTabs((prev) => {
        const target = prev.find((t) => t.id === keepTabId);
        if (!target) return prev;
        for (const tab of prev) {
          if (tab.id !== keepTabId) closeTerminalIfNeeded(tab);
        }
        return [target];
      });
      setActiveBrowserTabId(keepTabId);
    },
    [closeTerminalIfNeeded]
  );

  const closeRightTabs = useCallback(
    (anchorTabId: string) => {
      setBrowserTabs((prev) => {
        const idx = prev.findIndex((t) => t.id === anchorTabId);
        if (idx < 0 || idx >= prev.length - 1) return prev;
        const removed = prev.slice(idx + 1);
        for (const tab of removed) closeTerminalIfNeeded(tab);
        if (removed.some((t) => t.id === activeBrowserTabId)) {
          setActiveBrowserTabId(anchorTabId);
        }
        return prev.slice(0, idx + 1);
      });
    },
    [activeBrowserTabId, closeTerminalIfNeeded]
  );

  const addNewTab = useCallback(() => {
    const id = `newtab:${newTabSeqRef.current++}`;
    setBrowserOpen(true);
    setBrowserTabs((prev) => [...prev, { id, kind: "newtab", title: "新标签页" }]);
    setActiveBrowserTabId(id);
  }, []);

  const addTerminalTab = useCallback(() => {
    const num = termSeqRef.current++;
    const id = `term:${namespace}:${num}`;
    setBrowserOpen(true);
    setBrowserTabs((prev) => [
      ...prev,
      { id, kind: "terminal", title: `终端 ${num}`, sessionId: id },
    ]);
    setActiveBrowserTabId(id);
  }, [namespace]);

  /** 将「新标签页」原地替换为所选面板、文件或插件扩展面板；若目标标签已存在则直接聚焦并移除新标签页 */
  const replaceNewTabOrOpen = useCallback(
    (newTabId: string, target: ReplaceNewTabTarget) => {
      const targetId =
        target.mode === "core"
          ? `core:${target.kind}`
          : target.mode === "plugin"
          ? `plugin:${target.pluginName}:${target.slotId}`
          : `file:${target.filePath}`;
      setBrowserTabs((prev) => {
        if (prev.some((t) => t.id === targetId && t.id !== newTabId)) {
          return prev.filter((t) => t.id !== newTabId);
        }
        const created: ContentBrowserTab =
          target.mode === "core"
            ? buildCoreTab(target.kind, target.count)
            : target.mode === "plugin"
            ? {
                id: targetId,
                kind: "plugin",
                title: target.title,
                pluginName: target.pluginName,
                pluginSlotId: target.slotId,
              }
            : {
                id: targetId,
                kind: "file",
                title: fileBaseName(target.relPath, target.filePath),
                filePath: target.filePath,
                relPath: target.relPath,
              };
        return prev.map((t) => (t.id === newTabId ? created : t));
      });
      setActiveBrowserTabId(targetId);
    },
    [buildCoreTab]
  );

  return {
    browserOpen,
    setBrowserOpen,
    browserMaximized,
    setBrowserMaximized,
    browserTabs,
    activeBrowserTabId,
    openCoreTab,
    openFileTab,
    activateTab,
    closeTab,
    closeOtherTabs,
    closeRightTabs,
    addNewTab,
    addTerminalTab,
    replaceNewTabOrOpen,
  };
}

const SPLIT_RESIZER_SIZE = 9;

function clamp(val: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(Math.max(val, min), max);
}

function loadStoredPaneWidth(storageKey: string, defaultWidth: number, minWidth: number): number {
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (!raw) return defaultWidth;
    const parsed = Number.parseInt(raw, 10);
    return Number.isFinite(parsed) ? Math.max(minWidth, parsed) : defaultWidth;
  } catch {
    return defaultWidth;
  }
}

/** 按容器实测宽度限幅，保证中栏最小可用宽度；所有 JS 计算的动态宽度均取整避免亚像素误差 */
export function computeEffectiveRightPaneWidth(
  prefRight: number,
  containerWidth: number,
  minCenterWidth: number,
  minRightWidth: number
): number {
  if (containerWidth <= 0) return prefRight;
  const avail = Math.max(0, containerWidth - SPLIT_RESIZER_SIZE);
  const maxRight = Math.max(minRightWidth, avail - minCenterWidth);
  return Math.round(clamp(prefRight, minRightWidth, maxRight));
}

export interface SplitPaneWidthOptions {
  storageKey: string;
  defaultWidth: number;
  minWidth: number;
  minCenterWidth: number;
}

/**
 * 右侧内容浏览器分栏宽度：localStorage 持久化、按容器实测宽度限幅、指针拖拽与键盘微调。
 * 调用方把 `splitContainerRef` 挂到分栏容器根节点，把 `startResize` / `handleResizerKeyDown`
 * 分别绑到 0px 净宽的发丝线分隔条上。
 */
export function useSplitPaneWidth({
  storageKey,
  defaultWidth,
  minWidth,
  minCenterWidth,
}: SplitPaneWidthOptions) {
  const [rightPaneWidth, setRightPaneWidth] = useState(() =>
    loadStoredPaneWidth(storageKey, defaultWidth, minWidth)
  );
  const [splitContainerWidth, setSplitContainerWidth] = useState(0);
  const [isResizing, setIsResizing] = useState(false);
  const splitContainerRef = useRef<HTMLDivElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    try {
      window.localStorage.setItem(storageKey, String(rightPaneWidth));
    } catch {
      // ignore storage quota errors
    }
  }, [rightPaneWidth, storageKey]);

  useEffect(() => {
    const el = splitContainerRef.current;
    if (!el) return;
    const updateWidth = () => {
      const w = el.getBoundingClientRect().width;
      if (w > 0) setSplitContainerWidth(w);
    };
    updateWidth();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.contentRect.width > 0) {
          setSplitContainerWidth(entry.contentRect.width);
        }
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
    };
  }, []);

  const effectiveRightPaneWidth = useMemo(
    () =>
      computeEffectiveRightPaneWidth(
        rightPaneWidth,
        splitContainerWidth,
        minCenterWidth,
        minWidth
      ),
    [rightPaneWidth, splitContainerWidth, minCenterWidth, minWidth]
  );

  const startResize = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || e.detail >= 2) return;
      e.preventDefault();
      dragCleanupRef.current?.();

      const containerEl = splitContainerRef.current;
      const measuredWidth =
        containerEl?.getBoundingClientRect().width || splitContainerWidth;
      if (measuredWidth <= 0) return;

      const startX = e.clientX;
      const startRight = effectiveRightPaneWidth;
      const avail = Math.max(0, measuredWidth - SPLIT_RESIZER_SIZE);

      setIsResizing(true);
      const prevCursor = document.body.style.cursor;
      const prevUserSelect = document.body.style.userSelect;
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";

      const onPointerMove = (ev: PointerEvent) => {
        const dx = ev.clientX - startX;
        const maxRight = Math.max(minWidth, avail - minCenterWidth);
        setRightPaneWidth(Math.round(clamp(startRight - dx, minWidth, maxRight)));
      };

      const finish = () => {
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        document.body.style.cursor = prevCursor;
        document.body.style.userSelect = prevUserSelect;
        setIsResizing(false);
        dragCleanupRef.current = null;
      };

      dragCleanupRef.current = finish;
      window.addEventListener("pointermove", onPointerMove);
      window.addEventListener("pointerup", finish);
      window.addEventListener("pointercancel", finish);
    },
    [effectiveRightPaneWidth, splitContainerWidth, minWidth, minCenterWidth]
  );

  const handleResizerKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "Enter") {
        e.preventDefault();
        setRightPaneWidth(defaultWidth);
        return;
      }
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
      e.preventDefault();
      const step = e.shiftKey ? 48 : 16;
      const delta = e.key === "ArrowRight" ? step : -step;
      const containerEl = splitContainerRef.current;
      const measuredWidth =
        containerEl?.getBoundingClientRect().width || splitContainerWidth;
      const avail = Math.max(0, measuredWidth - SPLIT_RESIZER_SIZE);
      const maxRight =
        avail > 0
          ? Math.max(minWidth, avail - minCenterWidth)
          : 900;
      setRightPaneWidth((prev) =>
        Math.round(clamp(prev - delta, minWidth, maxRight))
      );
    },
    [splitContainerWidth, minWidth, minCenterWidth, defaultWidth]
  );

  return {
    splitContainerRef,
    effectiveRightPaneWidth,
    isResizing,
    startResize,
    handleResizerKeyDown,
    /** 恢复默认宽度（分隔条双击 / Enter） */
    resetWidth: () => setRightPaneWidth(defaultWidth),
  };
}

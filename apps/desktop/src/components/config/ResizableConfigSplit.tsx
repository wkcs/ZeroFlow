import {
  Children,
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";

/** 拖拽分隔间隙宽度（与 --zf-gap 保持一致） */
const RESIZER_WIDTH = 8;
const DEFAULT_LEFT_WIDTH = 296;
const MIN_LEFT_WIDTH = 248;
const MAX_LEFT_WIDTH = 620;
/** 右栏最小可用宽度，避免拖拽时把详情/编辑区压扁 */
const MIN_RIGHT_WIDTH = 360;

function clamp(value: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(Math.max(value, min), max);
}

function loadStoredWidth(storageKey: string): number {
  try {
    const raw = window.localStorage.getItem(storageKey);
    if (raw != null) {
      const parsed = Number.parseInt(raw, 10);
      if (Number.isFinite(parsed) && parsed >= MIN_LEFT_WIDTH && parsed <= MAX_LEFT_WIDTH) {
        return parsed;
      }
    }
  } catch {
    // 忽略本地存储异常
  }
  return DEFAULT_LEFT_WIDTH;
}

interface ResizableConfigSplitProps {
  /** 左栏宽度持久化键（按资产页面区分） */
  storageKey: string;
  /** 分隔条无障碍名称 */
  ariaLabel?: string;
  /** 依次为左侧列表面板与右侧详情/编辑面板 */
  children: ReactNode;
}

/**
 * 资产中心可拖拽双栏容器（智能体 / 技能库 / MCP / 模板）：
 * 左栏宽度可拖拽调整并按页面持久化，交互与资产中心工作流页保持一致；
 * 窄窗口（≤1060px）由 CSS 自动回退为单列堆叠。
 */
export function ResizableConfigSplit({
  storageKey,
  ariaLabel = "拖拽调整左右栏宽度",
  children,
}: ResizableConfigSplitProps) {
  const [preferredWidth, setPreferredWidth] = useState<number>(() =>
    loadStoredWidth(storageKey)
  );
  const [containerWidth, setContainerWidth] = useState(0);
  const [resizing, setResizing] = useState(false);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);

  useEffect(() => {
    try {
      window.localStorage.setItem(storageKey, String(Math.round(preferredWidth)));
    } catch {
      // 忽略本地存储异常
    }
  }, [storageKey, preferredWidth]);

  // 监听容器宽度，随窗口缩放动态收紧左栏上限，避免把右栏挤出视口
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const update = () => {
      const width = el.getBoundingClientRect().width;
      if (width > 0) setContainerWidth(width);
    };
    update();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        if (entry.contentRect.width > 0) setContainerWidth(entry.contentRect.width);
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // 卸载时兜底清理进行中的拖拽监听
  useEffect(() => () => dragCleanupRef.current?.(), []);

  const computeWidth = useCallback((value: number, measured: number) => {
    const maxByContainer =
      measured > 0
        ? Math.max(MIN_LEFT_WIDTH, measured - RESIZER_WIDTH - MIN_RIGHT_WIDTH)
        : MAX_LEFT_WIDTH;
    return Math.round(clamp(value, MIN_LEFT_WIDTH, Math.min(MAX_LEFT_WIDTH, maxByContainer)));
  }, []);

  const effectiveWidth = computeWidth(preferredWidth, containerWidth);

  const handleResizeStart = useCallback(
    (e: ReactPointerEvent<HTMLDivElement>) => {
      if (e.button !== 0 || e.detail >= 2) return;
      e.preventDefault();
      dragCleanupRef.current?.();

      const measured =
        containerRef.current?.getBoundingClientRect().width || containerWidth;
      const startX = e.clientX;
      const startWidth = effectiveWidth;
      const prevCursor = document.body.style.cursor;
      const prevUserSelect = document.body.style.userSelect;

      setResizing(true);
      document.body.style.cursor = "col-resize";
      document.body.style.userSelect = "none";

      const onPointerMove = (ev: globalThis.PointerEvent) => {
        setPreferredWidth(computeWidth(startWidth + (ev.clientX - startX), measured));
      };
      const finish = () => {
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        document.body.style.cursor = prevCursor;
        document.body.style.userSelect = prevUserSelect;
        setResizing(false);
        dragCleanupRef.current = null;
      };
      dragCleanupRef.current = finish;
      window.addEventListener("pointermove", onPointerMove);
      window.addEventListener("pointerup", finish);
      window.addEventListener("pointercancel", finish);
    },
    [computeWidth, containerWidth, effectiveWidth]
  );

  const handleKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLDivElement>) => {
      if (e.key === "Enter") {
        e.preventDefault();
        setPreferredWidth(DEFAULT_LEFT_WIDTH);
        return;
      }
      if (e.key !== "ArrowLeft" && e.key !== "ArrowRight") return;
      e.preventDefault();
      const step = e.shiftKey ? 48 : 16;
      const delta = e.key === "ArrowRight" ? step : -step;
      setPreferredWidth((prev) => computeWidth(prev + delta, containerWidth));
    },
    [computeWidth, containerWidth]
  );

  const [leftPane, rightPane] = Children.toArray(children);

  return (
    <div
      ref={containerRef}
      className={`zf-asset-split ${resizing ? "is-resizing" : ""}`.trim()}
      style={{ "--zf-asset-split-left-w": `${effectiveWidth}px` } as CSSProperties}
    >
      <div className="zf-asset-split-left">{leftPane}</div>
      <div
        role="separator"
        aria-orientation="vertical"
        aria-label={ariaLabel}
        aria-valuenow={effectiveWidth}
        aria-valuemin={MIN_LEFT_WIDTH}
        aria-valuemax={MAX_LEFT_WIDTH}
        tabIndex={0}
        title="拖拽调整宽度（双击重置）"
        className={`zf-split-resizer ${resizing ? "is-dragging" : ""}`.trim()}
        onPointerDown={handleResizeStart}
        onDoubleClick={() => setPreferredWidth(DEFAULT_LEFT_WIDTH)}
        onKeyDown={handleKeyDown}
      />
      <div className="zf-asset-split-right">{rightPane}</div>
    </div>
  );
}

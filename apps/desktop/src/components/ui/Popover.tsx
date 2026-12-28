import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";

export interface PopoverProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  triggerRef: RefObject<HTMLElement | null>;
  children: ReactNode;
  /** 期望展开方向，默认向下；空间不足时在打开瞬间自动翻转 */
  placement?: "bottom" | "top";
  /** 水平对齐方式 */
  align?: "start" | "end";
  /** 浮层与触发器之间的间距（px） */
  sideOffset?: number;
  /** 是否与触发器等宽（下拉选择框场景） */
  matchTriggerWidth?: boolean;
  minWidth?: number;
  maxWidth?: number;
  maxHeight?: number;
  className?: string;
  style?: CSSProperties;
  role?: string;
  ariaLabel?: string;
  ariaMultiselectable?: boolean;
  closeOnEsc?: boolean;
  restoreFocusOnClose?: boolean;
  contentRef?: RefObject<HTMLDivElement | null>;
}

interface PopoverStackEntry {
  id: number;
  getElement: () => HTMLDivElement | null;
  getTrigger: () => HTMLElement | null;
  close: () => void;
}

// 模块级打开栈：用于 Esc 只关闭最顶层浮层，以及同级浮层互斥关闭
const openPopoverStack: PopoverStackEntry[] = [];
let nextPopoverId = 1;

/** 关闭所有已打开的 Portal Popover（如弹出全局右键菜单前做互斥清理） */
export function closeAllPopovers(): void {
  const snapshot = [...openPopoverStack];
  for (const entry of snapshot) {
    entry.close();
  }
}

interface ComputedPosition {
  placement: "bottom" | "top";
  top?: number;
  bottom?: number;
  left: number;
  width?: number;
  minWidth?: number;
  maxWidth: number;
  maxHeight: number;
}

/**
 * 统一 Portal 浮层定位引擎：
 * - 强制挂载到 document.body，避免被滚动容器或 overflow: hidden 裁剪
 * - 向上展开使用 bottom 锚定，内容高度变化时不遮挡触发框、不悬空、不跳动
 * - 内部滚动不触发位置重算；外部滚动使用 rAF 节流并在触发器离屏时自动收回
 * - 捕获阶段监听外部点击与 Esc，保证在 ReactFlow / Modal / 停止冒泡控件内也能可靠收回
 */
export function Popover({
  open,
  onOpenChange,
  triggerRef,
  children,
  placement = "bottom",
  align = "start",
  sideOffset = 4,
  matchTriggerWidth = false,
  minWidth,
  maxWidth = 420,
  maxHeight = 280,
  className = "",
  style,
  role,
  ariaLabel,
  ariaMultiselectable,
  closeOnEsc = true,
  restoreFocusOnClose = true,
  contentRef: externalContentRef,
}: PopoverProps) {
  const internalContentRef = useRef<HTMLDivElement | null>(null);
  const contentRef = externalContentRef ?? internalContentRef;
  const lockedPlacementRef = useRef<"bottom" | "top" | null>(null);
  const onOpenChangeRef = useRef(onOpenChange);
  onOpenChangeRef.current = onOpenChange;

  const [pos, setPos] = useState<ComputedPosition | null>(null);

  const computePosition = useCallback(
    (allowFlip: boolean): ComputedPosition | null => {
      const triggerEl = triggerRef.current;
      if (!triggerEl) return null;

      const rect = triggerEl.getBoundingClientRect();
      // 若触发器已完全滚出视口，返回 null 以便自动收起
      if (
        rect.bottom < 0 ||
        rect.top > window.innerHeight ||
        rect.right < 0 ||
        rect.left > window.innerWidth
      ) {
        return null;
      }

      const margin = 8;
      const spaceBelow = Math.max(0, window.innerHeight - rect.bottom - margin - sideOffset);
      const spaceAbove = Math.max(0, rect.top - margin - sideOffset);
      const flipThreshold = Math.min(maxHeight, 180);

      let resolvedPlacement: "bottom" | "top";
      if (!allowFlip && lockedPlacementRef.current) {
        resolvedPlacement = lockedPlacementRef.current;
      } else if (placement === "top") {
        resolvedPlacement = spaceAbove >= flipThreshold || spaceAbove >= spaceBelow ? "top" : "bottom";
      } else {
        resolvedPlacement = spaceBelow >= flipThreshold || spaceBelow >= spaceAbove ? "bottom" : "top";
      }
      lockedPlacementRef.current = resolvedPlacement;

      const effectiveMaxWidth = Math.min(maxWidth, window.innerWidth - margin * 2);
      const desiredMinWidth = matchTriggerWidth
        ? Math.max(rect.width, minWidth ?? 0)
        : minWidth ?? 0;

      // 优先使用实际测量宽度做水平防溢出钳制，避免首次渲染闪烁
      const measuredWidth = contentRef.current?.offsetWidth ?? 0;
      const estimatedWidth = matchTriggerWidth
        ? Math.min(Math.max(rect.width, desiredMinWidth), effectiveMaxWidth)
        : Math.min(
            Math.max(measuredWidth || desiredMinWidth || rect.width, desiredMinWidth),
            effectiveMaxWidth
          );

      let left = align === "end" ? rect.right - estimatedWidth : rect.left;
      left = Math.max(margin, Math.min(left, window.innerWidth - estimatedWidth - margin));

      const availableHeight = resolvedPlacement === "bottom" ? spaceBelow : spaceAbove;
      const resolvedMaxHeight = Math.max(120, Math.min(maxHeight, availableHeight));

      if (resolvedPlacement === "bottom") {
        return {
          placement: "bottom",
          top: Math.round(rect.bottom + sideOffset),
          bottom: undefined,
          left: Math.round(left),
          width: matchTriggerWidth ? Math.round(Math.min(rect.width, effectiveMaxWidth)) : undefined,
          minWidth: matchTriggerWidth
            ? undefined
            : desiredMinWidth > 0
            ? Math.round(Math.min(desiredMinWidth, effectiveMaxWidth))
            : undefined,
          maxWidth: Math.round(effectiveMaxWidth),
          maxHeight: Math.round(resolvedMaxHeight),
        };
      }

      return {
        placement: "top",
        top: undefined,
        bottom: Math.round(window.innerHeight - rect.top + sideOffset),
        left: Math.round(left),
        width: matchTriggerWidth ? Math.round(Math.min(rect.width, effectiveMaxWidth)) : undefined,
        minWidth: matchTriggerWidth
          ? undefined
          : desiredMinWidth > 0
          ? Math.round(Math.min(desiredMinWidth, effectiveMaxWidth))
          : undefined,
        maxWidth: Math.round(effectiveMaxWidth),
        maxHeight: Math.round(resolvedMaxHeight),
      };
    },
    [align, contentRef, matchTriggerWidth, maxHeight, maxWidth, minWidth, placement, sideOffset, triggerRef]
  );

  // 打开瞬间锁定方向并注册到全局打开栈（同级互斥）
  useLayoutEffect(() => {
    if (!open) {
      lockedPlacementRef.current = null;
      setPos(null);
      return;
    }

    const id = nextPopoverId++;
    const triggerEl = triggerRef.current;

    // 关闭其他已打开的非祖先浮层，避免出现多个菜单重叠
    const toClose: PopoverStackEntry[] = [];
    for (const existing of openPopoverStack) {
      const existingEl = existing.getElement();
      const isAncestor = Boolean(existingEl && triggerEl && existingEl.contains(triggerEl));
      if (!isAncestor) {
        toClose.push(existing);
      }
    }
    for (const target of toClose) {
      target.close();
    }

    const entry: PopoverStackEntry = {
      id,
      getElement: () => contentRef.current,
      getTrigger: () => triggerRef.current,
      close: () => onOpenChangeRef.current(false),
    };
    openPopoverStack.push(entry);

    const initial = computePosition(true);
    if (!initial) {
      onOpenChangeRef.current(false);
    } else {
      setPos(initial);
    }

    return () => {
      const idx = openPopoverStack.findIndex((item) => item.id === id);
      if (idx >= 0) openPopoverStack.splice(idx, 1);
    };
  }, [open, computePosition, contentRef, triggerRef]);

  // 内容尺寸变化后（例如首次挂载或异步内容撑开）重新校准水平位置，避免右侧溢出
  useLayoutEffect(() => {
    if (!open || !pos) return;
    const el = contentRef.current;
    if (!el) return;

    const adjust = () => {
      const next = computePosition(false);
      if (next) {
        setPos((prev) => {
          if (
            prev &&
            prev.placement === next.placement &&
            prev.top === next.top &&
            prev.bottom === next.bottom &&
            prev.left === next.left &&
            prev.width === next.width &&
            prev.maxHeight === next.maxHeight
          ) {
            return prev;
          }
          return next;
        });
      }
    };

    adjust();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(adjust);
    ro.observe(el);
    return () => ro.disconnect();
  }, [open, Boolean(pos), computePosition, contentRef]);

  // 监听外部滚动（rAF 节流）、窗口缩放、失焦、点击外部及 Esc
  useEffect(() => {
    if (!open) return;

    let rafId: number | null = null;
    const scheduleUpdate = (allowFlip: boolean) => {
      if (rafId !== null) return;
      rafId = window.requestAnimationFrame(() => {
        rafId = null;
        const next = computePosition(allowFlip);
        if (!next) {
          onOpenChangeRef.current(false);
          return;
        }
        setPos(next);
      });
    };

    const onScroll = (e: Event) => {
      const target = e.target as Node | null;
      // 浮层内部滚动绝对不触发位置重算，保障滚动流畅
      if (target && contentRef.current?.contains(target)) return;
      scheduleUpdate(false);
    };

    const onResize = () => scheduleUpdate(true);

    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      // 触发器自身的点击交给触发器 onClick 切换，防止关开闪烁
      if (triggerRef.current?.contains(target)) return;
      if (contentRef.current?.contains(target)) return;
      // 若点击落在子级嵌套浮层内，不关闭父级浮层
      const myEl = contentRef.current;
      const myIdx = openPopoverStack.findIndex((item) => item.getElement() === myEl);
      if (myIdx >= 0) {
        for (let i = myIdx + 1; i < openPopoverStack.length; i++) {
          const childEl = openPopoverStack[i].getElement();
          const childTrigger = openPopoverStack[i].getTrigger();
          if (childEl?.contains(target) || childTrigger?.contains(target)) return;
        }
      }
      onOpenChangeRef.current(false);
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (!closeOnEsc || e.key !== "Escape") return;
      const top = openPopoverStack[openPopoverStack.length - 1];
      if (!top || top.getElement() !== contentRef.current) return;
      e.preventDefault();
      e.stopPropagation();
      onOpenChangeRef.current(false);
      if (restoreFocusOnClose) {
        triggerRef.current?.focus();
      }
    };

    const onBlur = () => {
      onOpenChangeRef.current(false);
    };

    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    window.addEventListener("blur", onBlur);
    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);

    return () => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [open, closeOnEsc, restoreFocusOnClose, computePosition, contentRef, triggerRef]);

  if (!open || !pos) return null;

  const mergedStyle: CSSProperties = {
    top: pos.top,
    bottom: pos.bottom,
    left: pos.left,
    width: pos.width,
    minWidth: pos.minWidth,
    maxWidth: pos.maxWidth,
    maxHeight: pos.maxHeight,
    ...style,
  };

  return createPortal(
    <div
      ref={contentRef}
      className={`zf-popover-surface is-placement-${pos.placement} ${className}`.trim()}
      role={role}
      aria-label={ariaLabel}
      aria-multiselectable={ariaMultiselectable}
      style={mergedStyle}
    >
      {children}
    </div>,
    document.body
  );
}

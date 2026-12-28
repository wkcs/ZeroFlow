import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { computeMenuPosition, type ComputedMenuPosition } from "./resolveGlobalSections";
import type { ContextMenuSection } from "./types";

interface ContextMenuSurfaceProps {
  open: boolean;
  x: number;
  y: number;
  sections: ContextMenuSection[];
  ariaLabel: string;
  onClose: () => void;
}

/**
 * 全局右键菜单浮层渲染组件：
 * - Portal 挂载到 document.body，复用 .zf-popover-surface / .zf-dropdown-menu-item 令牌
 * - 基于实测尺寸做视口四向边界防溢出与自动翻转，所有坐标取整防亚像素模糊
 * - 支持键盘方向键 / Home / End / Esc 导航，并通过 onMouseDown preventDefault 保护当前选区与输入焦点
 */
export function ContextMenuSurface({
  open,
  x,
  y,
  sections,
  ariaLabel,
  onClose,
}: ContextMenuSurfaceProps) {
  const menuRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const [pos, setPos] = useState<ComputedMenuPosition>(() => ({
    left: Math.round(x),
    top: Math.round(y),
    maxHeight: typeof window !== "undefined" ? Math.max(120, window.innerHeight - 16) : 480,
  }));

  // 实测菜单尺寸并调整位置，防止靠近视口右侧或底部时溢出
  useLayoutEffect(() => {
    if (!open) return;
    const el = menuRef.current;
    if (!el) return;

    const recalc = () => {
      const rect = el.getBoundingClientRect();
      const menuWidth = rect.width || 220;
      const menuHeight = rect.height || 200;
      const next = computeMenuPosition({
        x,
        y,
        menuWidth,
        menuHeight,
        viewportWidth: window.innerWidth,
        viewportHeight: window.innerHeight,
      });
      setPos((prev) =>
        prev.left === next.left && prev.top === next.top && prev.maxHeight === next.maxHeight
          ? prev
          : next
      );
    };

    recalc();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(recalc);
    ro.observe(el);
    return () => ro.disconnect();
  }, [open, x, y, sections]);

  // 捕获外部点击、外部滚动、窗口失焦/缩放、以及键盘无障碍导航
  useEffect(() => {
    if (!open) return;

    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (target && menuRef.current?.contains(target)) return;
      onCloseRef.current();
    };

    const onScroll = (e: Event) => {
      const target = e.target as Node | null;
      // 菜单自身内部滚动不收起
      if (target && menuRef.current?.contains(target)) return;
      onCloseRef.current();
    };

    const onResizeOrBlur = () => {
      onCloseRef.current();
    };

    const onKeyDown = (e: KeyboardEvent) => {
      const container = menuRef.current;
      if (!container) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
        return;
      }

      const focusable = Array.from(
        container.querySelectorAll<HTMLButtonElement>("[role='menuitem']:not(:disabled)")
      );
      if (focusable.length === 0) return;

      const currentIdx = focusable.indexOf(document.activeElement as HTMLButtonElement);
      if (e.key === "ArrowDown") {
        e.preventDefault();
        e.stopPropagation();
        focusable[(currentIdx + 1) % focusable.length]?.focus();
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        e.stopPropagation();
        const nextIdx = currentIdx < 0 ? focusable.length - 1 : (currentIdx - 1 + focusable.length) % focusable.length;
        focusable[nextIdx]?.focus();
      } else if (e.key === "Home") {
        e.preventDefault();
        e.stopPropagation();
        focusable[0]?.focus();
      } else if (e.key === "End") {
        e.preventDefault();
        e.stopPropagation();
        focusable[focusable.length - 1]?.focus();
      }
    };

    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResizeOrBlur);
    window.addEventListener("blur", onResizeOrBlur);
    window.addEventListener("keydown", onKeyDown, true);

    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResizeOrBlur);
      window.removeEventListener("blur", onResizeOrBlur);
      window.removeEventListener("keydown", onKeyDown, true);
    };
  }, [open]);

  if (!open || sections.length === 0) return null;

  return createPortal(
    <div
      ref={menuRef}
      role="menu"
      aria-label={ariaLabel}
      className="zf-popover-surface zf-dropdown-panel zf-context-menu"
      style={{
        left: pos.left,
        top: pos.top,
        maxHeight: pos.maxHeight,
      }}
      onContextMenu={(e) => {
        if (!e.shiftKey) {
          e.preventDefault();
          e.stopPropagation();
        }
      }}
    >
      <div className="zf-dropdown-list">
        {sections.map((section, sectionIdx) => (
          <div key={section.id}>
            {sectionIdx > 0 && <div className="zf-dropdown-divider" role="separator" />}
            {section.items.map((item) => (
              <button
                key={item.id}
                type="button"
                role="menuitem"
                disabled={item.disabled}
                className={`zf-dropdown-menu-item ${item.danger ? "is-danger" : ""}`.trim()}
                onMouseDown={(e) => {
                  // 阻止点击菜单按钮时清掉页面选区或夺走输入框焦点
                  e.preventDefault();
                }}
                onClick={() => {
                  if (item.disabled) return;
                  onClose();
                  void item.onSelect();
                }}
              >
                <span className="zf-dropdown-menu-item-main">
                  {item.icon && <span className="zf-dropdown-menu-item-icon">{item.icon}</span>}
                  <span className="zf-dropdown-menu-item-label">{item.label}</span>
                </span>
                {item.shortcut && (
                  <span className="zf-dropdown-menu-item-meta zf-tabular">{item.shortcut}</span>
                )}
              </button>
            ))}
          </div>
        ))}
      </div>
    </div>,
    document.body
  );
}

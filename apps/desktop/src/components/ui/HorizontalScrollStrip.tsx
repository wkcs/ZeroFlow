import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";

export interface HorizontalScrollStripProps {
  children: ReactNode;
  className?: string;
  trackClassName?: string;
  /** 为 true 时外层按内容收缩（保留顶栏右侧可拖拽空白，如设置页 Tab 条） */
  fitContent?: boolean;
  /** 是否透传 Tauri 原生窗口拖拽区域属性 */
  dragRegion?: boolean;
  /** 每次点击左右箭头按钮滚动的像素距离 */
  scrollStep?: number;
  ariaLabel?: string;
}

/**
 * 通用横向滚动条容器（与内容浏览器标签栏体验一致）：
 * - 鼠标纵向滚轮自动转换为横向滚动；
 * - 仅在左侧或右侧存在溢出内容时显示紧凑 `<` / `>` 滚动按钮；
 * - 自动监听容器尺寸与子节点增删变化，实时同步箭头可用态。
 */
export function HorizontalScrollStrip({
  children,
  className = "",
  trackClassName = "",
  fitContent = false,
  dragRegion = true,
  scrollStep = 180,
  ariaLabel,
}: HorizontalScrollStripProps) {
  const trackRef = useRef<HTMLDivElement | null>(null);
  const [canScrollLeft, setCanScrollLeft] = useState(false);
  const [canScrollRight, setCanScrollRight] = useState(false);

  const syncScrollIndicators = useCallback(() => {
    const el = trackRef.current;
    if (!el) return;
    setCanScrollLeft(el.scrollLeft > 2);
    setCanScrollRight(el.scrollLeft + el.clientWidth < el.scrollWidth - 2);
  }, []);

  useEffect(() => {
    const el = trackRef.current;
    if (!el) return;

    syncScrollIndicators();

    // 将鼠标纵向滚轮转换为横向滚动，与右侧内容浏览器标签栏保持一致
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
    if (el.firstElementChild) {
      ro.observe(el.firstElementChild);
    }

    // 监听动态徽标/按钮增删（例如「返工」「待审」「恢复」出现或消失）
    const mo = new MutationObserver(() => {
      if (el.firstElementChild) {
        ro.observe(el.firstElementChild);
      }
      syncScrollIndicators();
    });
    mo.observe(el, { childList: true, subtree: true, characterData: true });

    return () => {
      el.removeEventListener("wheel", onWheel);
      el.removeEventListener("scroll", onScroll);
      ro.disconnect();
      mo.disconnect();
    };
  }, [syncScrollIndicators]);

  const scrollBy = (delta: number) => {
    trackRef.current?.scrollBy({ left: delta, behavior: "smooth" });
  };

  const dragProps = dragRegion ? { "data-tauri-drag-region": "" } : {};

  return (
    <div
      className={`zf-hscroll-strip ${fitContent ? "is-fit-content" : ""} ${className}`.trim()}
      aria-label={ariaLabel}
      {...dragProps}
    >
      {canScrollLeft && (
        <button
          type="button"
          className="zf-hscroll-btn"
          aria-label="向左滚动"
          title="向左滚动"
          onClick={() => scrollBy(-scrollStep)}
        >
          <ChevronLeft size={13} strokeWidth={1.5} />
        </button>
      )}

      <div
        ref={trackRef}
        className={`zf-hscroll-track ${trackClassName}`.trim()}
        {...dragProps}
      >
        {children}
      </div>

      {canScrollRight && (
        <button
          type="button"
          className="zf-hscroll-btn"
          aria-label="向右滚动"
          title="向右滚动"
          onClick={() => scrollBy(scrollStep)}
        >
          <ChevronRight size={13} strokeWidth={1.5} />
        </button>
      )}
    </div>
  );
}

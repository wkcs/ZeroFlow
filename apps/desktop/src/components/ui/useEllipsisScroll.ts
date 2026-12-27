import { useEffect } from "react";

/**
 * 统一超长文本横向滚动策略
 * ----------------------------------------------------------------------------
 * 在应用根节点挂载一次即可对全站生效，无需各业务组件单独接入：
 * - 指针悬停在任意「单行 + 省略号截断」且实际溢出的文本元素上时，临时切换为可横向
 *   滚动（隐藏滚动条、去掉省略号，见 base.css 的 `.zf-ellipsis-scrolling`）；
 * - 自动左右往返滚动（先稍作停留，滚到末尾停顿后回滚，循环往复），移出即复位；
 * - 同时保留原生横向滚动能力（触控板横滑 / Shift + 滚轮）；
 * - 若系统开启 prefers-reduced-motion，则只保留手动横向滚动，不自动播放动画；
 * - 多行截断（-webkit-line-clamp）不在此策略内，仍保持原有省略号行为。
 */

const ACTIVE_CLASS = "zf-ellipsis-scrolling";
/** 悬停后开始滚动的延迟，避免鼠标划过列表时误触发 */
const START_DELAY_MS = 380;
/** 滚动速度（像素/秒），保持缓慢可读、不抢注意力 */
const SCROLL_SPEED_PX_PER_S = 44;
/** 到达起点/终点后的停顿时间 */
const EDGE_PAUSE_MS = 900;
/** 从指针目标向上查找的最大层级，足够覆盖嵌套标签结构 */
const MAX_ANCESTOR_DEPTH = 8;

/** 判断元素是否是「被省略号截断且实际溢出」的单行文本容器 */
function isOverflowingEllipsis(el: HTMLElement, activeEl: HTMLElement | null): boolean {
  // 已激活元素在滚动期间 text-overflow 会被临时改为 clip，需单独放行
  if (el === activeEl) return true;
  if (el.scrollWidth <= el.clientWidth + 1) return false;
  const style = window.getComputedStyle(el);
  if (style.textOverflow !== "ellipsis") return false;
  if (style.whiteSpace !== "nowrap" && style.whiteSpace !== "pre") return false;
  if (style.overflowX !== "hidden" && style.overflowX !== "clip") return false;
  const lineClamp = style.getPropertyValue("-webkit-line-clamp");
  if (lineClamp && lineClamp !== "none") return false;
  return true;
}

function findEllipsisTarget(
  start: Element,
  activeEl: HTMLElement | null
): HTMLElement | null {
  let el: Element | null = start;
  for (let depth = 0; depth < MAX_ANCESTOR_DEPTH && el; depth += 1) {
    if (el === document.body || el === document.documentElement) break;
    if (el instanceof HTMLElement && isOverflowingEllipsis(el, activeEl)) {
      return el;
    }
    el = el.parentElement;
  }
  return null;
}

function prefersReducedMotion(): boolean {
  return (
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

/**
 * 挂载统一超长文本滚动增强器（只应在 App 根部调用一次）。
 */
export function useEllipsisScroll(): void {
  useEffect(() => {
    let activeEl: HTMLElement | null = null;
    let rafId: number | null = null;

    const deactivate = () => {
      if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
        rafId = null;
      }
      if (activeEl) {
        activeEl.classList.remove(ACTIVE_CLASS);
        activeEl.scrollLeft = 0;
        activeEl = null;
      }
    };

    const activate = (el: HTMLElement) => {
      activeEl = el;
      el.scrollLeft = 0;
      el.classList.add(ACTIVE_CLASS);
      // 关闭系统动效时仍保留手动横向滚动能力，只是不自动滚动
      if (prefersReducedMotion()) return;

      let direction: 1 | -1 = 1;
      let lastTime = performance.now();
      let holdUntil = lastTime + START_DELAY_MS;

      const step = (now: number) => {
        rafId = null;
        if (activeEl !== el) return;
        // 元素被卸载（如浮层关闭、列表刷新）时自动收尾，避免动画空转
        if (!el.isConnected) {
          deactivate();
          return;
        }
        const maxScroll = el.scrollWidth - el.clientWidth;
        if (maxScroll <= 1) return;

        const dt = Math.min(Math.max(now - lastTime, 0), 80);
        lastTime = now;
        if (now >= holdUntil) {
          const next = el.scrollLeft + (direction * SCROLL_SPEED_PX_PER_S * dt) / 1000;
          if (next >= maxScroll) {
            el.scrollLeft = maxScroll;
            direction = -1;
            holdUntil = now + EDGE_PAUSE_MS;
          } else if (next <= 0) {
            el.scrollLeft = 0;
            direction = 1;
            holdUntil = now + EDGE_PAUSE_MS;
          } else {
            el.scrollLeft = next;
          }
        }
        rafId = window.requestAnimationFrame(step);
      };
      rafId = window.requestAnimationFrame(step);
    };

    const handlePointerOver = (e: PointerEvent) => {
      if (e.pointerType === "touch" || !e.isPrimary) return;
      const raw = e.target;
      const target =
        raw instanceof Element ? raw : raw instanceof Node ? raw.parentElement : null;
      if (!target) return;
      const candidate = findEllipsisTarget(target, activeEl);
      if (candidate === activeEl) return;
      deactivate();
      if (candidate) activate(candidate);
    };

    const handlePointerOut = (e: PointerEvent) => {
      if (!activeEl) return;
      const raw = e.target;
      if (!(raw instanceof Node)) return;
      if (raw !== activeEl && !activeEl.contains(raw)) return;
      const related = e.relatedTarget;
      if (related instanceof Node && activeEl.contains(related)) return;
      deactivate();
    };

    document.addEventListener("pointerover", handlePointerOver, true);
    document.addEventListener("pointerout", handlePointerOut, true);
    window.addEventListener("blur", deactivate);

    return () => {
      document.removeEventListener("pointerover", handlePointerOver, true);
      document.removeEventListener("pointerout", handlePointerOut, true);
      window.removeEventListener("blur", deactivate);
      deactivate();
    };
  }, []);
}

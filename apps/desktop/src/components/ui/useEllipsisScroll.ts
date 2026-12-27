import { useEffect } from "react";

/**
 * 统一超长文本自动左右滚动策略
 * ----------------------------------------------------------------------------
 * 在应用根节点挂载一次即可对全站生效，无需各业务组件单独接入：
 * - 自动发现任意「单行 + 省略号截断」且实际溢出的文本元素，为其挂上
 *   `.zf-ellipsis-scrolling`（去掉省略号、隐藏滚动条，见 base.css），并持续
 *   自动左右往返滚动（开头停顿 → 滚到末尾 → 停顿 → 滚回开头，循环往复）；
 * - 文本未溢出时不会触发，保持普通静态文本；
 * - 仅当元素进入视口时才滚动（IntersectionObserver），窗口不可见或滚出视口自动暂停；
 * - 通过 MutationObserver / resize / 字体加载监听动态 DOM 与布局变化，自动增删；
 * - 保留原生横向滚动能力（触控板横滑 / Shift + 滚轮）；
 * - 若系统开启 prefers-reduced-motion，则不启用自动滚动，保持原有省略号外观；
 * - 多行截断（-webkit-line-clamp）不在本策略内，仍保持原有省略号行为。
 */

const ACTIVE_CLASS = "zf-ellipsis-scrolling";
/** 首次开始滚动前的停顿，让用户先看清开头 */
const START_HOLD_MS = 900;
/** 滚动速度（像素/秒），保持缓慢可读、不抢注意力 */
const SCROLL_SPEED_PX_PER_S = 28;
/** 到达起点/终点后的停顿时间 */
const EDGE_PAUSE_MS = 1500;
/** DOM 变更后的扫描节流间隔 */
const SCAN_DELAY_MS = 160;

interface TrackedText {
  el: HTMLElement;
  /** 当前滚动方向：1 向右，-1 向左 */
  dir: 1 | -1;
  /** 浮点滚动位置，避免部分 WebView 对 scrollLeft 取整导致低速滚动停滞 */
  pos: number;
  holdUntil: number;
  lastTime: number;
  visible: boolean;
}

/** 判断元素是否是「被省略号截断且实际溢出」的单行文本容器 */
function isOverflowingEllipsisText(el: HTMLElement): boolean {
  // 已激活元素在滚动期间 text-overflow 会被临时改为 clip，需按已激活分支判断
  if (el.classList.contains(ACTIVE_CLASS)) {
    return el.scrollWidth > el.clientWidth + 1;
  }
  if (el.scrollWidth <= el.clientWidth + 1) return false;
  const style = window.getComputedStyle(el);
  if (style.textOverflow !== "ellipsis") return false;
  if (style.whiteSpace !== "nowrap" && style.whiteSpace !== "pre") return false;
  if (style.overflowX !== "hidden" && style.overflowX !== "clip") return false;
  const lineClamp = style.getPropertyValue("-webkit-line-clamp");
  if (lineClamp && lineClamp !== "none") return false;
  return true;
}

function prefersReducedMotion(): boolean {
  return (
    typeof window.matchMedia === "function" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}

/**
 * 挂载统一超长文本自动滚动增强器（只应在 App 根部调用一次）。
 */
export function useEllipsisScroll(): void {
  useEffect(() => {
    if (typeof window === "undefined" || typeof document === "undefined") return;
    // 尊重系统「减少动态效果」偏好：关闭自动滚动，保持原有省略号静态外观
    if (prefersReducedMotion()) return;

    const tracked = new Map<HTMLElement, TrackedText>();
    let rafId: number | null = null;
    let scanTimer: number | null = null;
    let disposed = false;

    const hasVisibleText = (): boolean => {
      for (const item of tracked.values()) {
        if (item.visible && item.el.isConnected) return true;
      }
      return false;
    };

    const step = (now: number) => {
      rafId = null;
      if (disposed) return;
      let running = false;
      for (const item of tracked.values()) {
        if (!item.visible || !item.el.isConnected) continue;
        const maxScroll = item.el.scrollWidth - item.el.clientWidth;
        if (maxScroll <= 1) continue;
        running = true;

        const dt = Math.min(Math.max(now - item.lastTime, 0), 80);
        item.lastTime = now;
        if (item.pos > maxScroll) item.pos = maxScroll;
        if (now < item.holdUntil) continue;

        const next = item.pos + (item.dir * SCROLL_SPEED_PX_PER_S * dt) / 1000;
        if (next >= maxScroll) {
          item.pos = maxScroll;
          item.dir = -1;
          item.holdUntil = now + EDGE_PAUSE_MS;
        } else if (next <= 0) {
          item.pos = 0;
          item.dir = 1;
          item.holdUntil = now + EDGE_PAUSE_MS;
        } else {
          item.pos = next;
        }
        item.el.scrollLeft = item.pos;
      }
      if (running && !disposed) {
        rafId = window.requestAnimationFrame(step);
      }
    };

    const ensureLoop = () => {
      if (disposed || rafId !== null) return;
      if (!hasVisibleText()) return;
      rafId = window.requestAnimationFrame(step);
    };

    const intersection = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          const item = tracked.get(entry.target as HTMLElement);
          if (!item) continue;
          item.visible = entry.isIntersecting;
          if (entry.isIntersecting) item.lastTime = performance.now();
        }
        ensureLoop();
      },
      { threshold: 0 }
    );

    const activate = (el: HTMLElement) => {
      if (tracked.has(el)) return;
      el.scrollLeft = 0;
      el.classList.add(ACTIVE_CLASS);
      const now = performance.now();
      tracked.set(el, {
        el,
        dir: 1,
        pos: 0,
        holdUntil: now + START_HOLD_MS,
        lastTime: now,
        visible: false,
      });
      intersection.observe(el);
    };

    const deactivate = (el: HTMLElement) => {
      if (!tracked.has(el)) return;
      tracked.delete(el);
      intersection.unobserve(el);
      el.classList.remove(ACTIVE_CLASS);
      el.scrollLeft = 0;
    };

    const scan = () => {
      if (disposed) return;
      const found = new Set<HTMLElement>();
      const elements = document.body.querySelectorAll<HTMLElement>("*");
      for (const el of elements) {
        if (isOverflowingEllipsisText(el)) found.add(el);
      }
      for (const el of Array.from(tracked.keys())) {
        if (!found.has(el) || !el.isConnected) deactivate(el);
      }
      for (const el of found) {
        if (!tracked.has(el)) activate(el);
      }
      ensureLoop();
    };

    const scheduleScan = () => {
      if (disposed || scanTimer !== null) return;
      scanTimer = window.setTimeout(() => {
        scanTimer = null;
        scan();
      }, SCAN_DELAY_MS);
    };

    const observer = new MutationObserver((records) => {
      // 本策略给已激活元素挂/摘 ACTIVE_CLASS 自身引起的 class 变更无需触发重扫
      for (const record of records) {
        if (record.type === "attributes" && record.attributeName === "class") {
          const target = record.target;
          if (target instanceof HTMLElement && target.classList.contains(ACTIVE_CLASS)) {
            continue;
          }
        }
        scheduleScan();
        return;
      }
    });
    observer.observe(document.body, {
      childList: true,
      subtree: true,
      characterData: true,
      attributes: true,
      attributeFilter: ["class", "style"],
    });

    const handleVisibilityChange = () => {
      if (document.visibilityState !== "visible") return;
      const now = performance.now();
      for (const item of tracked.values()) item.lastTime = now;
      scheduleScan();
      ensureLoop();
    };

    const handleFontsReady = () => {
      if (!disposed) scheduleScan();
    };

    window.addEventListener("resize", scheduleScan);
    document.addEventListener("visibilitychange", handleVisibilityChange);
    document.fonts?.ready.then(handleFontsReady).catch(() => undefined);
    document.fonts?.addEventListener?.("loadingdone", handleFontsReady);

    scan();

    return () => {
      disposed = true;
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      if (scanTimer !== null) window.clearTimeout(scanTimer);
      observer.disconnect();
      intersection.disconnect();
      window.removeEventListener("resize", scheduleScan);
      document.removeEventListener("visibilitychange", handleVisibilityChange);
      document.fonts?.removeEventListener?.("loadingdone", handleFontsReady);
      for (const el of Array.from(tracked.keys())) {
        el.classList.remove(ACTIVE_CLASS);
        el.scrollLeft = 0;
      }
      tracked.clear();
    };
  }, []);
}

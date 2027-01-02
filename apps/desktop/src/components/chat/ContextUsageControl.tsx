/**
 * 原生上下文占用进度环与压缩浮层控件（`ContextUsageControl`）。
 *
 * - 工具栏内呈现极简 `16px` SVG 进度环与紧凑百分比；
 * - 仅当 `visible && contextUsage != null && contextUsage.context_window > 0` 时渲染，严禁伪造数字；
 * - 浮层通过 `createPortal(..., document.body)` 挂载并接入全局 `modalStack` 协调顶层 `Esc`；
 * - 压缩指令输入框严格接入 `useImeCompositionGuard`，避免中文输入法选词误提交。
 */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { createPortal } from "react-dom";
import { AlertCircle, Check, Loader2, Minimize2 } from "lucide-react";
import { useI18n } from "../../i18n";
import type { CompactionStatusEvent, ContextUsageSnapshot } from "../../types";
import { isNativeImeKeyEvent, useImeCompositionGuard } from "../../utils/ime";
import { Switch } from "../ui";
import { isTopModal, registerModal } from "../ui/modalStack";
import {
  formatCompactTokenCount,
  formatContextRingLevel,
  parseContextBreakdown,
} from "./runtimeV3Capabilities";

export { formatContextRingLevel };

export interface ContextUsageControlProps {
  /** 仅 `supports_context_usage === true` 时为真 */
  visible: boolean;
  contextUsage: ContextUsageSnapshot | null;
  compactionStatus?: CompactionStatusEvent | null;
  canCompact: boolean;
  canCompactWithInstructions: boolean;
  canToggleAutoCompaction: boolean;
  autoCompactionEnabled?: boolean | null;
  compacting?: boolean;
  togglingAutoCompaction?: boolean;
  disabled?: boolean;
  onCompact?: (instructions?: string | null) => Promise<boolean | void> | boolean | void;
  onToggleAutoCompaction?: (enabled: boolean) => Promise<void> | void;
}

interface PopoverCoords {
  top?: number;
  bottom?: number;
  left: number;
  maxHeight: number;
}

const RING_RADIUS = 6;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;
const SERIES_CLASSES = ["is-s1", "is-s2", "is-s3", "is-s4", "is-s5", "is-s6"] as const;

export function ContextUsageControl({
  visible,
  contextUsage,
  compactionStatus = null,
  canCompact,
  canCompactWithInstructions,
  canToggleAutoCompaction,
  autoCompactionEnabled = null,
  compacting = false,
  togglingAutoCompaction = false,
  disabled = false,
  onCompact,
  onToggleAutoCompaction,
}: ContextUsageControlProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<PopoverCoords | null>(null);
  const [instructions, setInstructions] = useState("");
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const modalIdRef = useRef<symbol>(Symbol("context-usage-popover"));
  const ime = useImeCompositionGuard();
  const isImeComposing = ime.isComposing;

  const canRender =
    Boolean(visible) && contextUsage !== null && contextUsage.context_window > 0;

  const ringInfo = useMemo(
    () =>
      contextUsage
        ? formatContextRingLevel(
            contextUsage.used_tokens,
            contextUsage.context_window,
            contextUsage.auto_compact_window
          )
        : formatContextRingLevel(0, 0, null),
    [contextUsage]
  );

  const breakdownEntries = useMemo(
    () => parseContextBreakdown(contextUsage?.breakdown_json),
    [contextUsage?.breakdown_json]
  );

  const breakdownTotal = useMemo(
    () => breakdownEntries.reduce((sum, item) => sum + item.tokens, 0),
    [breakdownEntries]
  );

  const isCompactionRunning =
    compacting || compactionStatus?.phase === "started" || compactionStatus?.phase === "delta";

  const computeCoords = useCallback((): PopoverCoords | null => {
    const triggerEl = triggerRef.current;
    if (!triggerEl) return null;
    const rect = triggerEl.getBoundingClientRect();
    if (
      rect.bottom < 0 ||
      rect.top > window.innerHeight ||
      rect.right < 0 ||
      rect.left > window.innerWidth
    ) {
      return null;
    }
    const margin = 8;
    const sideOffset = 8;
    const popWidth = Math.min(312, window.innerWidth - margin * 2);
    const spaceAbove = Math.max(0, rect.top - margin - sideOffset);
    const spaceBelow = Math.max(0, window.innerHeight - rect.bottom - margin - sideOffset);
    const openUp = spaceAbove >= 220 || spaceAbove >= spaceBelow;
    const rawLeft = rect.right - popWidth;
    const left = Math.max(margin, Math.min(Math.round(rawLeft), window.innerWidth - popWidth - margin));
    const maxHeight = Math.max(160, Math.min(440, Math.round(openUp ? spaceAbove : spaceBelow)));
    if (openUp) {
      return {
        bottom: Math.round(window.innerHeight - rect.top + sideOffset),
        left,
        maxHeight,
      };
    }
    return {
      top: Math.round(rect.bottom + sideOffset),
      left,
      maxHeight,
    };
  }, []);

  useEffect(() => {
    if (!canRender && open) {
      setOpen(false);
    }
  }, [canRender, open]);

  useLayoutEffect(() => {
    if (!open || !canRender) {
      setCoords(null);
      return;
    }
    const unregister = registerModal(modalIdRef.current);
    const initial = computeCoords();
    if (!initial) {
      setOpen(false);
    } else {
      setCoords(initial);
    }
    return unregister;
  }, [open, canRender, computeCoords]);

  useEffect(() => {
    if (!open) return;

    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target) || popoverRef.current?.contains(target)) return;
      setOpen(false);
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // 中文/日文输入法候选词组合态按 Esc 仅取消选词，严禁误关浮层
      if (isNativeImeKeyEvent(e) || isImeComposing()) return;
      if (!isTopModal(modalIdRef.current)) return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };

    const onViewportChange = (e: Event) => {
      const target = e.target as Node | null;
      if (target && popoverRef.current?.contains(target)) return;
      const next = computeCoords();
      if (!next) {
        setOpen(false);
        return;
      }
      setCoords(next);
    };

    document.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("scroll", onViewportChange, true);
    window.addEventListener("resize", onViewportChange);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("scroll", onViewportChange, true);
      window.removeEventListener("resize", onViewportChange);
    };
  }, [open, computeCoords, isImeComposing]);

  const handleTriggerCompact = useCallback(async () => {
    if (!onCompact || isCompactionRunning || disabled) return;
    const clean = canCompactWithInstructions ? instructions.trim() : "";
    try {
      const result = await onCompact(clean || null);
      // 仅压缩调用成功完成时清空侧重点输入框，失败时保留用户输入便于修改重试
      if (result !== false && clean) {
        setInstructions("");
      }
    } catch {
      // 失败保留输入内容，错误提示由上层统一处理
    }
  }, [onCompact, isCompactionRunning, disabled, canCompactWithInstructions, instructions]);

  const handleInstructionsKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLInputElement>) => {
      if (ime.isImeEvent(e)) return;
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        void handleTriggerCompact();
      }
    },
    [ime, handleTriggerCompact]
  );

  // 所有 Hooks 必须位于此处提前 return 之前
  if (!canRender || !contextUsage) {
    return null;
  }

  const strokeDashoffset = RING_CIRCUMFERENCE * (1 - ringInfo.ratio);
  const usedLabel = formatCompactTokenCount(contextUsage.used_tokens);
  const totalLabel = formatCompactTokenCount(contextUsage.context_window);
  const usedOfWindowText = t("runtimeV3.context.usedOfWindow", {
    used: usedLabel,
    total: totalLabel,
  });

  const popoverStyle: CSSProperties | undefined = coords
    ? {
        top: coords.top,
        bottom: coords.bottom,
        left: coords.left,
        maxHeight: coords.maxHeight,
      }
    : undefined;

  const levelClass = ringInfo.level === "normal" ? "" : `is-${ringInfo.level}`;
  const showCacheMeta =
    contextUsage.cache_read_tokens > 0 || contextUsage.cache_write_tokens > 0;
  const showAutoCompactThreshold =
    contextUsage.auto_compact_window != null && contextUsage.auto_compact_window > 0;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        disabled={disabled}
        className={`zf-ctx-ring-trigger ${levelClass} ${open ? "is-active" : ""}`.trim()}
        title={`${t("runtimeV3.context.title")} · ${usedOfWindowText} (${ringInfo.percentLabel})`}
        aria-label={t("runtimeV3.context.title")}
        aria-haspopup="dialog"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        {isCompactionRunning ? (
          <Loader2 size={14} strokeWidth={1.5} className="zf-spin-icon" aria-hidden="true" />
        ) : (
          <svg
            className="zf-ctx-ring-svg"
            viewBox="0 0 16 16"
            width="16"
            height="16"
            aria-hidden="true"
          >
            <circle
              className="zf-ctx-ring-track"
              cx="8"
              cy="8"
              r={RING_RADIUS}
              strokeWidth="1.75"
            />
            <circle
              className={`zf-ctx-ring-arc ${levelClass}`.trim()}
              cx="8"
              cy="8"
              r={RING_RADIUS}
              strokeWidth="1.75"
              strokeDasharray={RING_CIRCUMFERENCE}
              strokeDashoffset={strokeDashoffset}
              transform="rotate(-90 8 8)"
            />
          </svg>
        )}
        <span className="zf-ctx-ring-pct zf-tabular">{ringInfo.percentLabel}</span>
      </button>

      {open &&
        coords &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={popoverRef}
            role="dialog"
            aria-label={t("runtimeV3.context.title")}
            className="zf-ctx-popover"
            style={popoverStyle}
          >
            <div className="zf-ctx-pop-head">
              <span className="zf-ctx-pop-title">{t("runtimeV3.context.title")}</span>
              <span className="zf-ctx-pop-ratio zf-tabular">
                {usedOfWindowText} · {ringInfo.percentLabel}
              </span>
            </div>

            <div className="zf-ctx-bar-wrap">
              <div className="zf-ctx-bar-track">
                <div
                  className={`zf-ctx-bar-fill ${levelClass}`.trim()}
                  style={{ width: `${Math.round(ringInfo.ratio * 100)}%` }}
                />
                {ringInfo.autoCompactRatio !== null && (
                  <span
                    className="zf-ctx-bar-marker"
                    style={{ left: `${Math.round(ringInfo.autoCompactRatio * 100)}%` }}
                    title={`${t("runtimeV3.context.autoCompactAt")} · ${formatCompactTokenCount(
                      contextUsage.auto_compact_window!
                    )}`}
                  />
                )}
              </div>

              {(showAutoCompactThreshold || showCacheMeta) && (
                <div className="zf-ctx-meta-grid">
                  {showAutoCompactThreshold && (
                    <div className="zf-ctx-meta-row">
                      <span>{t("runtimeV3.context.autoCompactAt")}</span>
                      <span className="zf-ctx-meta-val zf-tabular">
                        {formatCompactTokenCount(contextUsage.auto_compact_window!)}
                      </span>
                    </div>
                  )}
                  {contextUsage.cache_read_tokens > 0 && (
                    <div className="zf-ctx-meta-row">
                      <span>{t("runtimeV3.context.cacheRead")}</span>
                      <span className="zf-ctx-meta-val zf-tabular">
                        {formatCompactTokenCount(contextUsage.cache_read_tokens)}
                      </span>
                    </div>
                  )}
                  {contextUsage.cache_write_tokens > 0 && (
                    <div className="zf-ctx-meta-row">
                      <span>{t("runtimeV3.context.cacheWrite")}</span>
                      <span className="zf-ctx-meta-val zf-tabular">
                        {formatCompactTokenCount(contextUsage.cache_write_tokens)}
                      </span>
                    </div>
                  )}
                </div>
              )}
            </div>

            {breakdownEntries.length > 0 && breakdownTotal > 0 && (
              <div className="zf-ctx-section">
                <span className="zf-ctx-section-label">{t("runtimeV3.context.breakdown")}</span>
                <div className="zf-ctx-breakdown-bar">
                  {breakdownEntries.slice(0, 6).map((item, idx) => (
                    <span
                      key={item.key}
                      className={`zf-ctx-breakdown-seg ${SERIES_CLASSES[idx % SERIES_CLASSES.length]}`}
                      style={{ flexGrow: item.tokens }}
                      title={`${item.label} · ${formatCompactTokenCount(item.tokens)}`}
                    />
                  ))}
                </div>
                <div className="zf-ctx-breakdown-list">
                  {breakdownEntries.slice(0, 6).map((item, idx) => (
                    <div key={item.key} className="zf-ctx-breakdown-item">
                      <span className="zf-ctx-breakdown-name">
                        <span
                          className={`zf-ctx-breakdown-dot ${SERIES_CLASSES[idx % SERIES_CLASSES.length]}`}
                          aria-hidden="true"
                        />
                        <span>{item.label}</span>
                      </span>
                      <span className="zf-tabular">{formatCompactTokenCount(item.tokens)}</span>
                    </div>
                  ))}
                </div>
              </div>
            )}

            {canCompact && onCompact && (
              <div className="zf-ctx-section">
                {canCompactWithInstructions ? (
                  <div className="zf-ctx-compact-row">
                    <input
                      type="text"
                      className="zf-ctx-compact-input"
                      value={instructions}
                      disabled={disabled || isCompactionRunning}
                      placeholder={t("runtimeV3.compaction.instructionsPlaceholder")}
                      onChange={(e) => setInstructions(e.target.value)}
                      onCompositionStart={ime.onCompositionStart}
                      onCompositionEnd={ime.onCompositionEnd}
                      onKeyDown={handleInstructionsKeyDown}
                    />
                    <button
                      type="button"
                      className="zf-ctx-compact-btn"
                      disabled={disabled || isCompactionRunning}
                      onClick={handleTriggerCompact}
                    >
                      {isCompactionRunning ? (
                        <Loader2 size={13} strokeWidth={1.5} className="zf-spin-icon" aria-hidden="true" />
                      ) : (
                        <Minimize2 size={13} strokeWidth={1.5} aria-hidden="true" />
                      )}
                      <span>
                        {isCompactionRunning
                          ? t("runtimeV3.compaction.running")
                          : t("runtimeV3.compaction.action")}
                      </span>
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    className="zf-ctx-compact-btn is-full"
                    disabled={disabled || isCompactionRunning}
                    onClick={handleTriggerCompact}
                  >
                    {isCompactionRunning ? (
                      <Loader2 size={13} strokeWidth={1.5} className="zf-spin-icon" aria-hidden="true" />
                    ) : (
                      <Minimize2 size={13} strokeWidth={1.5} aria-hidden="true" />
                    )}
                    <span>
                      {isCompactionRunning
                        ? t("runtimeV3.compaction.running")
                        : t("runtimeV3.compaction.action")}
                    </span>
                  </button>
                )}

                {compactionStatus && (
                  <div
                    role="status"
                    aria-live="polite"
                    className={`zf-ctx-compact-status ${
                      compactionStatus.phase === "completed"
                        ? "is-completed"
                        : compactionStatus.phase === "failed"
                          ? "is-failed"
                          : ""
                    }`.trim()}
                  >
                    <span className="zf-ctx-compact-status-icon" aria-hidden="true">
                      {compactionStatus.phase === "completed" ? (
                        <Check size={13} strokeWidth={1.5} />
                      ) : compactionStatus.phase === "failed" ? (
                        <AlertCircle size={13} strokeWidth={1.5} />
                      ) : (
                        <Loader2 size={13} strokeWidth={1.5} className="zf-spin-icon" />
                      )}
                    </span>
                    <span className="zf-tabular">
                      {compactionStatus.phase === "completed"
                        ? compactionStatus.pre_tokens != null &&
                          compactionStatus.post_tokens != null
                          ? t("runtimeV3.compaction.completedTokens", {
                              pre: formatCompactTokenCount(compactionStatus.pre_tokens),
                              post: formatCompactTokenCount(compactionStatus.post_tokens),
                            })
                          : compactionStatus.summary?.trim() || t("runtimeV3.compaction.completed")
                        : compactionStatus.phase === "failed"
                          ? compactionStatus.error?.trim() || t("runtimeV3.compaction.failed")
                          : compactionStatus.summary?.trim() || t("runtimeV3.compaction.running")}
                    </span>
                  </div>
                )}
              </div>
            )}

            {canToggleAutoCompaction && onToggleAutoCompaction && (
              <div className="zf-ctx-section">
                <div className="zf-ctx-auto-row">
                  <div className="zf-ctx-auto-text">
                    <span className="zf-ctx-auto-label">
                      {t("runtimeV3.compaction.autoToggle")}
                    </span>
                    <span className="zf-ctx-auto-hint">
                      {t("runtimeV3.compaction.autoToggleHint")}
                    </span>
                  </div>
                  <Switch
                    checked={Boolean(autoCompactionEnabled)}
                    disabled={disabled || togglingAutoCompaction}
                    ariaLabel={t("runtimeV3.compaction.autoToggle")}
                    onChange={(next) => void onToggleAutoCompaction(next)}
                  />
                </div>
              </div>
            )}
          </div>,
          document.body
        )}
    </>
  );
}

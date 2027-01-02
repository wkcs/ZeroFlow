/**
 * 增强待发送队列托盘与 Pi 原生队列模式菜单（`ComposerQueueTray`）。
 *
 * 从 `ChatComposer.tsx` 独立抽离以瘦身主组件并补齐 Phase 3A 能力：
 * - 显式 Hold 暂停条（`queueHeld && items.length > 0`）：「队列已暂停 · 继续发送 / 清空」，暂停期间绝不自动消费；
 * - 支持上移 / 下移重排（持久化至 `flowSessionStore` / `localStorage`）；
 * - 支持队列内原地行内编辑（严格接入 `useImeCompositionGuard`，保留原附件）；
 * - 按 `steering !== "none"` 且非斜杠命令诚实门控「立即插话（Steer）」按钮；
 * - 支持 Pi `supports_queue_mode` 自定义 Portal + `modalStack` 浮层菜单（零原生 `<select>`），
 *   切换 `steering_mode` / `followup_mode`（`逐条` / `全部合并`）及清空运行时队列。
 */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { createPortal } from "react-dom";
import {
  ArrowRight,
  Check,
  ChevronDown,
  ChevronUp,
  Image as ImageIcon,
  PauseCircle,
  Pencil,
  SlidersHorizontal,
  Trash2,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import type { QueueDeliveryMode } from "../../types";
import { isNativeImeKeyEvent, useImeCompositionGuard } from "../../utils/ime";
import { isTopModal, registerModal } from "../ui/modalStack";
import { AttachmentFileIcon } from "./ChatAttachmentChips";
import {
  isImageAttachment,
  type ChatAttachment,
  type QueuedFollowupItem,
} from "./chatTypes";
import { canPromoteQueuedItemToSteer } from "./runtimeV3Capabilities";

export interface ConfigureQueuePayload {
  steeringMode?: QueueDeliveryMode | null;
  followupMode?: QueueDeliveryMode | null;
  clear?: boolean;
}

export interface QueueModeMenuButtonProps {
  steeringMode: QueueDeliveryMode | null;
  followupMode: QueueDeliveryMode | null;
  busy?: boolean;
  disabled?: boolean;
  /** 紧凑图标模式（供输入栏空队列时展示，避免在空闲态占用整行托盘） */
  compact?: boolean;
  onConfigureQueue: (payload: ConfigureQueuePayload) => Promise<void> | void;
}

interface MenuCoords {
  top?: number;
  bottom?: number;
  left: number;
  maxHeight: number;
}

const DELIVERY_MODES: ReadonlyArray<QueueDeliveryMode> = ["one-at-a-time", "all"];

/**
 * Pi 原生队列投放策略与清空自定义 Portal 浮层菜单（接入 `modalStack`，零原生 `<select>`）。
 */
export function QueueModeMenuButton({
  steeringMode,
  followupMode,
  busy = false,
  disabled = false,
  compact = false,
  onConfigureQueue,
}: QueueModeMenuButtonProps) {
  const { t } = useI18n();
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<MenuCoords | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const modalIdRef = useRef<symbol | null>(null);
  if (modalIdRef.current === null) {
    modalIdRef.current = Symbol("queue-mode-menu");
  }

  const computeCoords = useCallback((): MenuCoords | null => {
    const el = triggerRef.current;
    if (!el || typeof window === "undefined") return null;
    const rect = el.getBoundingClientRect();
    if (
      rect.bottom < 0 ||
      rect.top > window.innerHeight ||
      rect.right < 0 ||
      rect.left > window.innerWidth
    ) {
      return null;
    }
    const margin = 8;
    const offset = 6;
    const width = Math.min(248, window.innerWidth - margin * 2);
    const spaceAbove = Math.max(0, rect.top - margin - offset);
    const spaceBelow = Math.max(0, window.innerHeight - rect.bottom - margin - offset);
    const openUp = spaceAbove >= 200 || spaceAbove >= spaceBelow;
    const left = Math.max(
      margin,
      Math.min(Math.round(rect.right - width), window.innerWidth - width - margin)
    );
    const maxHeight = Math.max(140, Math.min(340, Math.round(openUp ? spaceAbove : spaceBelow)));
    return openUp
      ? { bottom: Math.round(window.innerHeight - rect.top + offset), left, maxHeight }
      : { top: Math.round(rect.bottom + offset), left, maxHeight };
  }, []);

  useLayoutEffect(() => {
    if (!open) {
      setCoords(null);
      return;
    }
    const unregister = registerModal(modalIdRef.current!);
    const initial = computeCoords();
    if (!initial) {
      setOpen(false);
    } else {
      setCoords(initial);
    }
    return unregister;
  }, [open, computeCoords]);

  useEffect(() => {
    if (!open) return;
    const id = modalIdRef.current!;

    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null;
      if (!target) return;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };

    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      if (isNativeImeKeyEvent(e)) return;
      if (!isTopModal(id)) return;
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    };

    const onViewportChange = (e: Event) => {
      const target = e.target as Node | null;
      if (target && menuRef.current?.contains(target)) return;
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
  }, [open, computeCoords]);

  const effectiveSteering: QueueDeliveryMode = steeringMode ?? "one-at-a-time";
  const effectiveFollowup: QueueDeliveryMode = followupMode ?? "one-at-a-time";
  const modeLabel = (mode: QueueDeliveryMode) =>
    mode === "all" ? t("runtimeV3.queue.modeAll") : t("runtimeV3.queue.modeOneAtATime");

  const menuStyle: CSSProperties | undefined = coords
    ? {
        top: coords.top,
        bottom: coords.bottom,
        left: coords.left,
        maxHeight: coords.maxHeight,
      }
    : undefined;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        disabled={disabled || busy}
        className={`${compact ? "zf-btw-icon-trigger" : "zf-queue-mode-trigger"} ${
          open ? "is-active" : ""
        }`.trim()}
        title={compact ? t("runtimeV3.queue.modeLabel") : undefined}
        aria-label={t("runtimeV3.queue.modeLabel")}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={(e) => {
          e.stopPropagation();
          setOpen((prev) => !prev);
        }}
      >
        <SlidersHorizontal size={13} strokeWidth={1.5} aria-hidden="true" />
        {!compact && <span>{t("runtimeV3.queue.modeLabel")}</span>}
      </button>

      {open &&
        coords &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={menuRef}
            role="menu"
            aria-label={t("runtimeV3.queue.modeLabel")}
            className="zf-queue-mode-menu"
            style={menuStyle}
          >
            <div className="zf-queue-mode-section">
              <div className="zf-queue-mode-section-title">
                {t("runtimeV3.queue.steeringMode")}
              </div>
              {DELIVERY_MODES.map((mode) => {
                const active = effectiveSteering === mode;
                return (
                  <button
                    key={`steer-${mode}`}
                    type="button"
                    role="menuitemradio"
                    aria-checked={active}
                    disabled={disabled || busy}
                    className={`zf-queue-mode-option ${active ? "is-active" : ""}`.trim()}
                    onClick={() => {
                      if (!active) {
                        void onConfigureQueue({ steeringMode: mode });
                      }
                      setOpen(false);
                    }}
                  >
                    <span>{modeLabel(mode)}</span>
                    {active && <Check size={13} strokeWidth={1.5} aria-hidden="true" />}
                  </button>
                );
              })}
            </div>

            <div className="zf-queue-mode-section">
              <div className="zf-queue-mode-section-title">
                {t("runtimeV3.queue.followupMode")}
              </div>
              {DELIVERY_MODES.map((mode) => {
                const active = effectiveFollowup === mode;
                return (
                  <button
                    key={`followup-${mode}`}
                    type="button"
                    role="menuitemradio"
                    aria-checked={active}
                    disabled={disabled || busy}
                    className={`zf-queue-mode-option ${active ? "is-active" : ""}`.trim()}
                    onClick={() => {
                      if (!active) {
                        void onConfigureQueue({ followupMode: mode });
                      }
                      setOpen(false);
                    }}
                  >
                    <span>{modeLabel(mode)}</span>
                    {active && <Check size={13} strokeWidth={1.5} aria-hidden="true" />}
                  </button>
                );
              })}
            </div>

            <div className="zf-queue-mode-divider" role="separator" />
            <button
              type="button"
              role="menuitem"
              disabled={disabled || busy}
              className="zf-queue-mode-option is-danger"
              onClick={() => {
                void onConfigureQueue({ clear: true });
                setOpen(false);
              }}
            >
              <span className="zf-queue-mode-danger-label">
                <Trash2 size={13} strokeWidth={1.5} aria-hidden="true" />
                <span>{t("runtimeV3.queue.clearRuntimeQueue")}</span>
              </span>
            </button>
          </div>,
          document.body
        )}
    </>
  );
}

export interface ComposerQueueTrayProps {
  items: QueuedFollowupItem[];
  isBusy: boolean;
  /** Store 级显式队列暂停态（点击中断后置 true，绝不自动放行） */
  queueHeld: boolean;
  /** 活跃运行时是否允许提拔 Steer（`steering !== "none"`） */
  canSteer: boolean;
  /** 活跃运行时是否支持 Pi 原生队列模式切换与清空 */
  canConfigureQueueMode: boolean;
  queueSteeringMode?: QueueDeliveryMode | null;
  queueFollowupMode?: QueueDeliveryMode | null;
  configuringQueue?: boolean;
  /** 忙碌期间已直通提交到运行时原生跟进队列的条数（用于紧凑提示条） */
  nativeQueuedCount?: number;
  disabled?: boolean;
  onResumeQueue?: () => void;
  onClearQueue?: () => void;
  onReorderQueued?: (id: string, direction: "up" | "down") => void;
  onUpdateQueued?: (id: string, nextText: string) => void;
  onRemoveQueued?: (id: string) => void;
  onPromoteQueuedToSteer?: (item: QueuedFollowupItem) => void;
  onConfigureQueue?: (payload: ConfigureQueuePayload) => Promise<void> | void;
  onPreviewAttachment?: (att: ChatAttachment) => void;
  /** 无原地编辑回调时的兼容回退：放回输入框编辑 */
  onFallbackEditInComposer?: (item: QueuedFollowupItem) => void;
}

export function ComposerQueueTray({
  items,
  isBusy,
  queueHeld,
  canSteer,
  canConfigureQueueMode,
  queueSteeringMode = null,
  queueFollowupMode = null,
  configuringQueue = false,
  nativeQueuedCount = 0,
  disabled = false,
  onResumeQueue,
  onClearQueue,
  onReorderQueued,
  onUpdateQueued,
  onRemoveQueued,
  onPromoteQueuedToSteer,
  onConfigureQueue,
  onPreviewAttachment,
  onFallbackEditInComposer,
}: ComposerQueueTrayProps) {
  const { t } = useI18n();
  const [expanded, setExpanded] = useState(true);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editDraft, setEditDraft] = useState("");
  const editTextareaRef = useRef<HTMLTextAreaElement | null>(null);
  const ime = useImeCompositionGuard();

  // 目标条目被移除或已出队时自动退出编辑态
  useEffect(() => {
    if (editingId && !items.some((q) => q.id === editingId)) {
      setEditingId(null);
      setEditDraft("");
    }
  }, [items, editingId]);

  useEffect(() => {
    if (!editingId) return;
    window.requestAnimationFrame(() => {
      const el = editTextareaRef.current;
      if (el) {
        el.focus();
        el.selectionStart = el.value.length;
        el.selectionEnd = el.value.length;
      }
    });
  }, [editingId]);

  const startInlineEdit = useCallback(
    (item: QueuedFollowupItem) => {
      if (!onUpdateQueued) {
        onFallbackEditInComposer?.(item);
        return;
      }
      setExpanded(true);
      setEditingId(item.id);
      setEditDraft(item.text);
    },
    [onUpdateQueued, onFallbackEditInComposer]
  );

  const cancelInlineEdit = useCallback(() => {
    setEditingId(null);
    setEditDraft("");
  }, []);

  const commitInlineEdit = useCallback(
    (item: QueuedFollowupItem) => {
      if (!onUpdateQueued) return;
      const trimmed = editDraft.trim();
      onUpdateQueued(item.id, trimmed);
      setEditingId(null);
      setEditDraft("");
    },
    [editDraft, onUpdateQueued]
  );

  const handleEditKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLTextAreaElement>, item: QueuedFollowupItem) => {
      if (ime.isImeEvent(e)) return;
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        cancelInlineEdit();
        return;
      }
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        commitInlineEdit(item);
      }
    },
    [ime, cancelInlineEdit, commitInlineEdit]
  );

  const showNativeOnlyBar =
    items.length === 0 &&
    canConfigureQueueMode &&
    Boolean(onConfigureQueue) &&
    (isBusy || nativeQueuedCount > 0);

  // 所有 Hooks 必须位于提前 return 之前
  if (items.length === 0 && !showNativeOnlyBar) {
    return null;
  }

  if (showNativeOnlyBar && onConfigureQueue) {
    return (
      <div className="zf-tl-queue-tray is-native-compact">
        <div className="zf-queue-tray-header-row">
          <div className="zf-tl-queue-head-left">
            <span className="zf-tl-queue-title">{t("runtimeV3.queue.enqueueNative")}</span>
            {nativeQueuedCount > 0 && (
              <span className="zf-tl-queue-count zf-tabular">{nativeQueuedCount}</span>
            )}
          </div>
          <div className="zf-queue-header-tools">
            <QueueModeMenuButton
              steeringMode={queueSteeringMode}
              followupMode={queueFollowupMode}
              busy={configuringQueue}
              disabled={disabled}
              onConfigureQueue={onConfigureQueue}
            />
          </div>
        </div>
      </div>
    );
  }

  const showHoldBanner = queueHeld && items.length > 0;

  return (
    <div className="zf-tl-queue-tray">
      {showHoldBanner && (
        <div className="zf-queue-hold-banner" role="status" aria-live="polite">
          <div className="zf-queue-hold-left">
            <PauseCircle size={13} strokeWidth={1.5} aria-hidden="true" />
            <span>{t("runtimeV3.queue.heldNotice")}</span>
          </div>
          <div className="zf-queue-hold-actions">
            {onResumeQueue && (
              <button
                type="button"
                className="zf-staged-rewind-btn is-primary"
                disabled={disabled}
                onClick={onResumeQueue}
              >
                {t("runtimeV3.queue.resume")}
              </button>
            )}
            {onClearQueue && (
              <button
                type="button"
                className="zf-staged-rewind-btn"
                disabled={disabled}
                onClick={onClearQueue}
              >
                {t("runtimeV3.queue.clear")}
              </button>
            )}
          </div>
        </div>
      )}

      <div className="zf-queue-tray-header-row">
        <button
          type="button"
          className="zf-tl-queue-head"
          onClick={() => setExpanded((v) => !v)}
          aria-expanded={expanded}
        >
          <span className="zf-tl-queue-head-left">
            <span className="zf-tl-queue-title">待发送队列</span>
            <span className="zf-tl-queue-count zf-tabular">{items.length}</span>
            {!showHoldBanner && (
              <span className="zf-tl-queue-hint">当前轮次完成后自动发送</span>
            )}
          </span>
          <span className="zf-tl-queue-chevron">
            {expanded ? (
              <ChevronDown size={14} strokeWidth={1.5} aria-hidden="true" />
            ) : (
              <ChevronUp size={14} strokeWidth={1.5} aria-hidden="true" />
            )}
          </span>
        </button>

        {canConfigureQueueMode && onConfigureQueue && (
          <div className="zf-queue-header-tools">
            <QueueModeMenuButton
              steeringMode={queueSteeringMode}
              followupMode={queueFollowupMode}
              busy={configuringQueue}
              disabled={disabled}
              onConfigureQueue={onConfigureQueue}
            />
          </div>
        )}
      </div>

      {expanded && (
        <div className="zf-tl-queue-list">
          {items.map((q, idx) => {
            const qImages = q.attachments.filter((a) => isImageAttachment(a));
            const qFiles = q.attachments.filter((a) => !isImageAttachment(a));
            const isEditing = editingId === q.id;
            const allowSteer =
              Boolean(onPromoteQueuedToSteer) &&
              canPromoteQueuedItemToSteer({ isBusy, canSteer, text: q.text });

            return (
              <div
                key={q.id}
                className={`zf-tl-queue-item ${isEditing ? "is-editing" : ""}`.trim()}
              >
                {isEditing ? (
                  <div className="zf-queue-inline-editor">
                    {(qImages.length > 0 || qFiles.length > 0) && (
                      <div className="zf-queue-inline-attachments">
                        {qImages.slice(0, 2).map((img) => {
                          const src = img.previewUrl || img.thumbnail_data_url;
                          return (
                            <span key={img.id} className="zf-tl-queue-thumb-btn" title={img.name}>
                              {src ? (
                                <img src={src} alt={img.name} className="zf-tl-queue-thumb" />
                              ) : (
                                <ImageIcon size={13} strokeWidth={1.5} aria-hidden="true" />
                              )}
                            </span>
                          );
                        })}
                        {qFiles.length > 0 && (
                          <span className="zf-tl-queue-file-pill">
                            <AttachmentFileIcon att={qFiles[0]} size={11} />
                            <span>
                              {qFiles.length === 1 ? qFiles[0].name : `${qFiles.length} 个文件`}
                            </span>
                          </span>
                        )}
                      </div>
                    )}
                    <textarea
                      ref={editTextareaRef}
                      className="zf-queue-inline-textarea"
                      rows={Math.min(Math.max(editDraft.split("\n").length, 1), 4)}
                      value={editDraft}
                      onChange={(e) => setEditDraft(e.target.value)}
                      onCompositionStart={ime.onCompositionStart}
                      onCompositionEnd={ime.onCompositionEnd}
                      onKeyDown={(e) => handleEditKeyDown(e, q)}
                    />
                    <div className="zf-queue-inline-actions">
                      <button
                        type="button"
                        className="zf-queue-inline-btn"
                        onClick={cancelInlineEdit}
                      >
                        <X size={13} strokeWidth={1.5} aria-hidden="true" />
                        <span>{t("runtimeV3.queue.cancelEdit")}</span>
                      </button>
                      <button
                        type="button"
                        className="zf-queue-inline-btn is-primary"
                        onClick={() => commitInlineEdit(q)}
                      >
                        <Check size={13} strokeWidth={1.5} aria-hidden="true" />
                        <span>{t("runtimeV3.queue.saveEdit")}</span>
                      </button>
                    </div>
                  </div>
                ) : (
                  <>
                    <div
                      className="zf-tl-queue-main"
                      onDoubleClick={() => startInlineEdit(q)}
                    >
                      {qImages.length > 0 && (
                        <div className="zf-tl-queue-thumbs">
                          {qImages.slice(0, 2).map((img) => {
                            const src = img.previewUrl || img.thumbnail_data_url;
                            return (
                              <button
                                key={img.id}
                                type="button"
                                className="zf-tl-queue-thumb-btn"
                                title={img.name}
                                onClick={() => onPreviewAttachment?.(img)}
                              >
                                {src ? (
                                  <img src={src} alt={img.name} className="zf-tl-queue-thumb" />
                                ) : (
                                  <ImageIcon size={13} strokeWidth={1.5} aria-hidden="true" />
                                )}
                              </button>
                            );
                          })}
                          {qImages.length > 2 && (
                            <span className="zf-tl-queue-more zf-tabular">
                              +{qImages.length - 2}
                            </span>
                          )}
                        </div>
                      )}
                      {qFiles.length > 0 && (
                        <span
                          className="zf-tl-queue-file-pill"
                          title={qFiles.map((f) => f.name).join(", ")}
                        >
                          <AttachmentFileIcon att={qFiles[0]} size={11} />
                          <span>
                            {qFiles.length === 1 ? qFiles[0].name : `${qFiles.length} 个文件`}
                          </span>
                        </span>
                      )}
                      <span className="zf-tl-queue-text" title={q.text}>
                        {q.text ||
                          (q.attachments.length > 0 ? `附带 ${q.attachments.length} 个附件` : "")}
                      </span>
                    </div>

                    <div className="zf-tl-queue-actions">
                      {onReorderQueued && items.length > 1 && (
                        <>
                          <button
                            type="button"
                            className="zf-tl-queue-icon-btn"
                            disabled={idx === 0}
                            title={t("runtimeV3.queue.moveUp")}
                            aria-label={t("runtimeV3.queue.moveUp")}
                            onClick={() => onReorderQueued(q.id, "up")}
                          >
                            <ChevronUp size={13} strokeWidth={1.5} aria-hidden="true" />
                          </button>
                          <button
                            type="button"
                            className="zf-tl-queue-icon-btn"
                            disabled={idx === items.length - 1}
                            title={t("runtimeV3.queue.moveDown")}
                            aria-label={t("runtimeV3.queue.moveDown")}
                            onClick={() => onReorderQueued(q.id, "down")}
                          >
                            <ChevronDown size={13} strokeWidth={1.5} aria-hidden="true" />
                          </button>
                        </>
                      )}
                      {allowSteer && onPromoteQueuedToSteer && (
                        <button
                          type="button"
                          className="zf-tl-queue-icon-btn"
                          title={t("runtimeV3.queue.promoteSteer")}
                          aria-label={t("runtimeV3.queue.promoteSteer")}
                          onClick={() => onPromoteQueuedToSteer(q)}
                        >
                          <ArrowRight size={13} strokeWidth={1.5} aria-hidden="true" />
                        </button>
                      )}
                      <button
                        type="button"
                        className="zf-tl-queue-icon-btn"
                        title={t("runtimeV3.queue.edit")}
                        aria-label={t("runtimeV3.queue.edit")}
                        onClick={() => startInlineEdit(q)}
                      >
                        <Pencil size={13} strokeWidth={1.5} aria-hidden="true" />
                      </button>
                      {onRemoveQueued && (
                        <button
                          type="button"
                          className="zf-tl-queue-icon-btn is-danger"
                          title="移出队列"
                          aria-label="移出队列"
                          onClick={() => onRemoveQueued(q.id)}
                        >
                          <Trash2 size={13} strokeWidth={1.5} aria-hidden="true" />
                        </button>
                      )}
                    </div>
                  </>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

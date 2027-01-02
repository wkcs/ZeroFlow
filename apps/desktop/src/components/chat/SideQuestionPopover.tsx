/**
 * 原生 `/btw` 支线问答 Portal 独立浮层（`SideQuestionPopover`）。
 *
 * 设计约束：
 * - 独立于主会话执行，主轮次流式回复期间仍可随时并发提问与多轮追问；
 * - 顶部以单行静默标签诚实标注路线（「原生支线」vs「临时分叉 · 只读」）；
 * - 仅纯文本输入（无图片/文件附件），关闭或切换会话即彻底销毁，绝不写入主会话存储；
 * - 通过 `createPortal(..., document.body)` 挂载并接入全局 `modalStack` 协调顶层 `Esc`；
 * - Enter 提交严格接入 `useImeCompositionGuard`。
 */

import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";
import { ArrowUp, Loader2, X } from "lucide-react";
import { useI18n } from "../../i18n";
import type { SideQuestionMode, SideQuestionOutcome, SideQuestionTurn } from "../../types";
import { isNativeImeKeyEvent, useImeCompositionGuard } from "../../utils/ime";
import { toast } from "../ui";
import { isTopModal, registerModal } from "../ui/modalStack";
import { MarkdownContent } from "./MarkdownContent";

export interface SideQuestionInitialPrompt {
  id: number;
  question: string;
}

export interface SideQuestionPopoverProps {
  open: boolean;
  sideQuestionMode: SideQuestionMode;
  flowId: string;
  initialPrompt?: SideQuestionInitialPrompt | null;
  anchorRef?: RefObject<HTMLElement | null>;
  onAsk: (question: string, history: SideQuestionTurn[]) => Promise<SideQuestionOutcome>;
  onClose: () => void;
}

interface SideQuestionEntry {
  id: string;
  role: "user" | "assistant";
  content: string;
  isError?: boolean;
}

interface PopoverPosition {
  bottom: number;
  right?: number;
  left?: number;
  maxHeight: number;
}

export function SideQuestionPopover({
  open,
  sideQuestionMode,
  flowId,
  initialPrompt = null,
  anchorRef,
  onAsk,
  onClose,
}: SideQuestionPopoverProps) {
  const { t } = useI18n();
  const [entries, setEntries] = useState<SideQuestionEntry[]>([]);
  const [draft, setDraft] = useState("");
  const [asking, setAsking] = useState(false);
  const [resolvedRoute, setResolvedRoute] = useState<SideQuestionMode | null>(null);
  const [pos, setPos] = useState<PopoverPosition>({ bottom: 84, right: 24, maxHeight: 460 });

  const panelRef = useRef<HTMLDivElement | null>(null);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const entriesRef = useRef<SideQuestionEntry[]>([]);
  const askingRef = useRef(false);
  const reqSeqRef = useRef(0);
  const lastInitialIdRef = useRef<number>(0);
  const modalIdRef = useRef<symbol>(Symbol("side-question-popover"));
  const ime = useImeCompositionGuard();
  const isImeComposing = ime.isComposing;

  entriesRef.current = entries;

  const computePosition = useCallback((): PopoverPosition => {
    if (typeof window === "undefined") {
      return { bottom: 84, right: 24, maxHeight: 460 };
    }
    const margin = 12;
    const sideOffset = 8;
    const viewportMax = Math.max(180, Math.min(520, window.innerHeight - margin * 2));
    const width = Math.min(420, window.innerWidth - margin * 2);
    const anchorEl = anchorRef?.current;
    if (anchorEl) {
      const rect = anchorEl.getBoundingClientRect();
      if (rect.width > 0 && rect.height > 0) {
        const left = Math.max(
          margin,
          Math.min(Math.round(rect.right - width), window.innerWidth - width - margin)
        );
        const spaceAbove = Math.round(rect.top - margin - sideOffset);
        // 上方空间充足时紧贴输入栏顶部并按可用空间钳制高度；矮窗口/高输入栏时贴底防标题栏顶出视口顶部
        if (spaceAbove >= 220) {
          return {
            bottom: Math.round(window.innerHeight - rect.top + sideOffset),
            left,
            maxHeight: Math.min(viewportMax, spaceAbove),
          };
        }
        return {
          bottom: margin,
          left,
          maxHeight: viewportMax,
        };
      }
    }
    const fallbackBottom = Math.min(84, Math.max(margin, window.innerHeight - viewportMax - margin));
    return {
      bottom: fallbackBottom,
      right: 24,
      maxHeight: Math.max(180, Math.min(viewportMax, window.innerHeight - fallbackBottom - margin)),
    };
  }, [anchorRef]);

  // 关闭或切换会话时立即释放支线上下文，确保关闭即弃、零串台
  useEffect(() => {
    reqSeqRef.current += 1;
    askingRef.current = false;
    setEntries([]);
    setDraft("");
    setAsking(false);
    setResolvedRoute(null);
  }, [open, flowId]);

  useLayoutEffect(() => {
    if (!open) return;
    const unregister = registerModal(modalIdRef.current);
    setPos(computePosition());
    return unregister;
  }, [open, computePosition]);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== "Escape") return;
      // 中文/日文输入法选词期间按 Esc 仅取消候选框，绝不误关浮层销毁支线历史
      if (isNativeImeKeyEvent(e) || isImeComposing()) return;
      if (!isTopModal(modalIdRef.current)) return;
      e.preventDefault();
      e.stopPropagation();
      onClose();
    };
    const onResize = () => setPos(computePosition());
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("resize", onResize);
    window.requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
    return () => {
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("resize", onResize);
    };
  }, [open, onClose, computePosition, isImeComposing]);

  useEffect(() => {
    const el = bodyRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
  }, [entries, asking]);

  const submitQuestion = useCallback(
    async (rawQuestion: string) => {
      const clean = rawQuestion.trim();
      if (!clean) return;
      // 严禁在上一条支线回答返回前并发插入新问题，杜绝孤儿用户气泡与错乱 history
      if (askingRef.current) {
        toast.info(t("runtimeV3.sideQuestion.asking"));
        return;
      }
      const history: SideQuestionTurn[] = entriesRef.current
        .filter((item) => !item.isError)
        .map((item) => ({
          role: item.role,
          content: item.content,
        }));
      const seq = ++reqSeqRef.current;
      askingRef.current = true;
      const userEntry: SideQuestionEntry = {
        id: `btw-u-${Date.now()}-${seq}`,
        role: "user",
        content: clean,
      };
      setEntries((prev) => [...prev, userEntry]);
      setDraft("");
      setAsking(true);
      try {
        const res = await onAsk(clean, history);
        if (seq !== reqSeqRef.current) return;
        if (res.route === "native" || res.route === "ephemeral-fork") {
          setResolvedRoute(res.route);
        }
        setEntries((prev) => [
          ...prev,
          {
            id: `btw-a-${Date.now()}-${seq}`,
            role: "assistant",
            content: res.answer,
          },
        ]);
      } catch (err) {
        if (seq !== reqSeqRef.current) return;
        setEntries((prev) => [
          ...prev,
          {
            id: `btw-e-${Date.now()}-${seq}`,
            role: "assistant",
            content: err instanceof Error ? err.message : String(err),
            isError: true,
          },
        ]);
      } finally {
        if (seq === reqSeqRef.current) {
          askingRef.current = false;
          setAsking(false);
          window.requestAnimationFrame(() => {
            inputRef.current?.focus();
          });
        }
      }
    },
    [onAsk, t]
  );

  // 通过 `/btw <问题>` 打开时自动发起首轮支线提问
  useEffect(() => {
    if (!open || !initialPrompt) return;
    if (initialPrompt.id === lastInitialIdRef.current) return;
    lastInitialIdRef.current = initialPrompt.id;
    const q = initialPrompt.question.trim();
    if (q) {
      void submitQuestion(q);
    }
  }, [open, initialPrompt, submitQuestion]);

  const handleInputKeyDown = useCallback(
    (e: ReactKeyboardEvent<HTMLTextAreaElement>) => {
      if (ime.isImeEvent(e)) return;
      if (e.key === "Enter" && !e.shiftKey) {
        e.preventDefault();
        if (!asking && draft.trim()) {
          void submitQuestion(draft);
        }
      }
    },
    [ime, asking, draft, submitQuestion]
  );

  // 所有 Hooks 必须位于此处提前 return 之前
  if (!open || sideQuestionMode === "none" || typeof document === "undefined") {
    return null;
  }

  const effectiveRoute = resolvedRoute ?? sideQuestionMode;
  const routeLabel =
    effectiveRoute === "native"
      ? t("runtimeV3.sideQuestion.routeNative")
      : t("runtimeV3.sideQuestion.routeEphemeralFork");

  const panelStyle: CSSProperties = {
    bottom: pos.bottom,
    left: pos.left,
    right: pos.right,
    maxHeight: pos.maxHeight,
  };

  return createPortal(
    <div
      ref={panelRef}
      role="dialog"
      aria-label={t("runtimeV3.sideQuestion.title")}
      className="zf-btw-popover"
      style={panelStyle}
    >
      <div className="zf-btw-head">
        <div className="zf-btw-head-left">
          <span className="zf-btw-title">{t("runtimeV3.sideQuestion.title")}</span>
          <span className="zf-btw-route-tag">{routeLabel}</span>
        </div>
        <button
          type="button"
          className="zf-btw-close-btn"
          title={t("runtimeV3.sideQuestion.close")}
          aria-label={t("runtimeV3.sideQuestion.close")}
          onClick={onClose}
        >
          <X size={14} strokeWidth={1.5} aria-hidden="true" />
        </button>
      </div>

      <div ref={bodyRef} className="zf-btw-body">
        {entries.length === 0 && !asking ? (
          <div className="zf-btw-empty">{t("runtimeV3.sideQuestion.empty")}</div>
        ) : (
          entries.map((entry) => (
            <div
              key={entry.id}
              className={`zf-btw-turn ${entry.role === "user" ? "is-user" : "is-assistant"}`}
            >
              {entry.role === "user" ? (
                <div className="zf-btw-user-bubble">{entry.content}</div>
              ) : (
                <div className={`zf-btw-assistant-card ${entry.isError ? "is-error" : ""}`.trim()}>
                  {entry.isError ? (
                    entry.content
                  ) : (
                    <MarkdownContent content={entry.content} compact />
                  )}
                </div>
              )}
            </div>
          ))
        )}

        {asking && (
          <div className="zf-btw-asking-row" role="status" aria-live="polite">
            <Loader2 size={13} strokeWidth={1.5} className="zf-spin-icon" aria-hidden="true" />
            <span>{t("runtimeV3.sideQuestion.asking")}</span>
          </div>
        )}
      </div>

      <div className="zf-btw-footer">
        <textarea
          ref={inputRef}
          className="zf-btw-input"
          rows={1}
          disabled={asking}
          value={draft}
          placeholder={t("runtimeV3.sideQuestion.placeholder")}
          onChange={(e) => setDraft(e.target.value)}
          onCompositionStart={ime.onCompositionStart}
          onCompositionEnd={ime.onCompositionEnd}
          onKeyDown={handleInputKeyDown}
        />
        <button
          type="button"
          className="zf-btw-send-btn"
          disabled={asking || !draft.trim()}
          onClick={() => void submitQuestion(draft)}
        >
          {asking ? (
            <Loader2 size={13} strokeWidth={1.5} className="zf-spin-icon" aria-hidden="true" />
          ) : (
            <ArrowUp size={13} strokeWidth={1.5} aria-hidden="true" />
          )}
          <span>{t("runtimeV3.sideQuestion.send")}</span>
        </button>
      </div>
    </div>,
    document.body
  );
}

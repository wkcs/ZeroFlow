import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, CheckCircle2, ChevronLeft, ChevronRight, MessageSquarePlus, PenLine } from "lucide-react";
import { matchesModKey } from "../../platform";
import type { ApprovalPayload, AskOption, QuestionField } from "../../types";
import { Card } from "../ui";
import { useImeCompositionGuard } from "../../utils/ime";

export type QuestionPayload = Extract<ApprovalPayload, { kind: "question" }>;

export interface NormalizedAskQuestion {
  /** 用于提交 answers JSON 的键名：新版为问题文本（同 Claude Code），旧版为 field.key */
  answerKey: string;
  header: string;
  question: string;
  options: AskOption[];
  multiSelect: boolean;
  isConfirmLegacy?: boolean;
}

/**
 * 将新版 Claude Code 风格 `questions[]` 与历史旧版 `fields[]` 统一归一化为问题列表。
 */
export function normalizeAskQuestions(payload: QuestionPayload): NormalizedAskQuestion[] {
  if (payload.questions && payload.questions.length > 0) {
    return payload.questions.map((q) => ({
      answerKey: q.question,
      header: q.header || q.question.slice(0, 12),
      question: q.question,
      options: q.options ?? [],
      multiSelect: Boolean(q.multi_select ?? q.multiSelect),
    }));
  }

  const fields: QuestionField[] = payload.fields ?? [];
  if (fields.length > 0) {
    return fields.map((f) => {
      if (f.field_type === "confirm") {
        return {
          answerKey: f.key,
          header: f.key,
          question: f.label,
          options: [
            { label: "是 / 确认", description: "" },
            { label: "否 / 取消", description: "" },
          ],
          multiSelect: false,
          isConfirmLegacy: true,
        };
      }
      if (f.field_type === "single_select" || f.field_type === "multi_select") {
        return {
          answerKey: f.key,
          header: f.key,
          question: f.label,
          options: f.options.map((opt) => ({ label: opt, description: "" })),
          multiSelect: f.field_type === "multi_select",
        };
      }
      return {
        answerKey: f.key,
        header: f.key,
        question: f.label,
        options: [],
        multiSelect: false,
      };
    });
  }

  const fallbackQuestion = payload.prompt?.trim() || payload.title?.trim() || "请补充说明";
  return [
    {
      answerKey: fallbackQuestion,
      header: payload.title?.trim() || "确认",
      question: fallbackQuestion,
      options: [],
      multiSelect: false,
    },
  ];
}

/** 提取提问卡片的简短标题（兼容新旧格式）。 */
export function getQuestionDisplayTitle(payload: QuestionPayload): string {
  if (payload.title && payload.title.trim()) return payload.title.trim();
  const first = payload.questions?.[0];
  if (first) {
    return first.header?.trim() || first.question.slice(0, 28);
  }
  return "AI 提问";
}

interface AskQuestionPanelProps {
  /** 审批单 ID（变更时自动重置答题状态） */
  approvalId: string;
  payload: QuestionPayload;
  /** 是否处于紧凑嵌入模式（用于会话页底部 InlineApprovalDock） */
  compact?: boolean;
  /** 是否只读回放历史回答 */
  readOnly?: boolean;
  /** 已保存的回答对象（只读回放时展示） */
  savedAnswers?: Record<string, unknown> | null;
  /** 已保存的单题补充备注（只读回放时展示） */
  savedNotes?: Record<string, string> | null;
  /** 外部提交中状态 */
  submitting?: boolean;
  /** 当用户点击提交时触发，传入完整 answers 与可选 notes 对象 */
  onSubmit?: (
    answers: Record<string, unknown>,
    notes?: Record<string, string>
  ) => void | Promise<void>;
  /** 可选跳过/驳回按钮回调 */
  onDismiss?: () => void | Promise<void>;
  /** 若由外层 Footer 统一渲染提交按钮，可隐藏内置底部动作栏并通过 onAnswersChange 同步答案 */
  hideActions?: boolean;
  onAnswersChange?: (
    answers: Record<string, unknown>,
    isComplete: boolean,
    notes?: Record<string, string>
  ) => void;
}

interface QuestionDraft {
  selectedLabels: string[];
  customText: string;
  useCustom: boolean;
  /** 选中预设选项后附加的可选补充备注 */
  note: string;
}

function buildInitialDrafts(
  items: NormalizedAskQuestion[],
  saved?: Record<string, unknown> | null,
  savedNotes?: Record<string, string> | null
): Record<string, QuestionDraft> {
  const out: Record<string, QuestionDraft> = {};
  for (const item of items) {
    const raw = saved?.[item.answerKey];
    const note = savedNotes?.[item.answerKey] ?? savedNotes?.[item.header] ?? "";
    if (item.multiSelect) {
      const arr = Array.isArray(raw) ? raw.map(String) : [];
      const optLabels = new Set(item.options.map((o) => o.label));
      const matched = arr.filter((v) => optLabels.has(v));
      const extras = arr.filter((v) => !optLabels.has(v));
      out[item.answerKey] = {
        selectedLabels: matched,
        customText: extras.join(", "),
        useCustom: extras.length > 0,
        note,
      };
    } else if (item.isConfirmLegacy && typeof raw === "boolean") {
      out[item.answerKey] = {
        selectedLabels: [raw ? "是 / 确认" : "否 / 取消"],
        customText: "",
        useCustom: false,
        note,
      };
    } else if (typeof raw === "string" && raw.trim()) {
      const hasOpt = item.options.some((o) => o.label === raw);
      out[item.answerKey] = {
        selectedLabels: hasOpt ? [raw] : [],
        customText: hasOpt ? "" : raw,
        useCustom: !hasOpt,
        note,
      };
    } else {
      out[item.answerKey] = {
        selectedLabels: [],
        customText: "",
        useCustom: item.options.length === 0,
        note,
      };
    }
  }
  return out;
}

function serializeDrafts(
  items: NormalizedAskQuestion[],
  drafts: Record<string, QuestionDraft>
): { answers: Record<string, unknown>; notes: Record<string, string>; answeredCount: number } {
  const answers: Record<string, unknown> = {};
  const notes: Record<string, string> = {};
  let answeredCount = 0;

  for (const item of items) {
    const d = drafts[item.answerKey] ?? {
      selectedLabels: [],
      customText: "",
      useCustom: item.options.length === 0,
      note: "",
    };
    const trimmedNote = d.note.trim();
    if (trimmedNote) {
      notes[item.answerKey] = trimmedNote;
    }
    if (item.multiSelect) {
      const vals = [...d.selectedLabels];
      if (d.useCustom && d.customText.trim()) {
        vals.push(d.customText.trim());
      }
      answers[item.answerKey] = vals;
      if (vals.length > 0) answeredCount += 1;
    } else if (item.isConfirmLegacy) {
      const chosen = d.selectedLabels[0];
      if (chosen) {
        answers[item.answerKey] = chosen.startsWith("是");
        answeredCount += 1;
      } else if (d.useCustom && d.customText.trim()) {
        answers[item.answerKey] = d.customText.trim();
        answeredCount += 1;
      }
    } else if (d.useCustom && d.customText.trim()) {
      answers[item.answerKey] = d.customText.trim();
      answeredCount += 1;
    } else if (d.selectedLabels[0]) {
      answers[item.answerKey] = d.selectedLabels[0];
      answeredCount += 1;
    }
  }

  return { answers, notes, answeredCount };
}

/**
 * 结构化提问面板（共享于会话页 InlineApprovalDock 与收件箱 ApprovalCenterView）。
 * 支持 1-4 题横向切换、1..N 数字键快捷选择、选项说明与可选 ASCII/代码对比预览、以及自动内置“其他”自由输入。
 */
export function AskQuestionPanel({
  approvalId,
  payload,
  compact = false,
  readOnly = false,
  savedAnswers = null,
  savedNotes = null,
  submitting = false,
  onSubmit,
  onDismiss,
  hideActions = false,
  onAnswersChange,
}: AskQuestionPanelProps) {
  const items = useMemo(() => normalizeAskQuestions(payload), [payload]);
  const [activeIdx, setActiveIdx] = useState(0);
  const [drafts, setDrafts] = useState<Record<string, QuestionDraft>>(() =>
    buildInitialDrafts(items, savedAnswers, savedNotes)
  );
  const [hoveredOptIdx, setHoveredOptIdx] = useState<number | null>(null);
  const [expandedNotes, setExpandedNotes] = useState<Record<string, boolean>>({});
  const customInputRef = useRef<HTMLInputElement | null>(null);
  const noteInputRef = useRef<HTMLInputElement | null>(null);
  const ime = useImeCompositionGuard();

  useEffect(() => {
    setActiveIdx(0);
    setHoveredOptIdx(null);
    setExpandedNotes({});
    setDrafts(buildInitialDrafts(items, savedAnswers, savedNotes));
  }, [approvalId, items, savedAnswers, savedNotes]);

  const { answers, notes, answeredCount } = useMemo(
    () => serializeDrafts(items, drafts),
    [items, drafts]
  );
  const hasNotes = Object.keys(notes).length > 0;
  const allAnswered = items.length > 0 && answeredCount === items.length;

  useEffect(() => {
    onAnswersChange?.(answers, allAnswered, hasNotes ? notes : undefined);
  }, [answers, allAnswered, hasNotes, notes, onAnswersChange]);

  const safeIdx = Math.min(activeIdx, Math.max(0, items.length - 1));
  const current = items[safeIdx];
  const currentDraft: QuestionDraft = current
    ? drafts[current.answerKey] ?? {
        selectedLabels: [],
        customText: "",
        useCustom: current.options.length === 0,
        note: "",
      }
    : { selectedLabels: [], customText: "", useCustom: false, note: "" };

  const selectOption = useCallback(
    (item: NormalizedAskQuestion, label: string) => {
      if (readOnly) return;
      setDrafts((prev) => {
        const cur = prev[item.answerKey] ?? {
          selectedLabels: [],
          customText: "",
          useCustom: false,
          note: "",
        };
        if (item.multiSelect) {
          const exists = cur.selectedLabels.includes(label);
          const nextLabels = exists
            ? cur.selectedLabels.filter((x) => x !== label)
            : [...cur.selectedLabels, label];
          return {
            ...prev,
            [item.answerKey]: { ...cur, selectedLabels: nextLabels },
          };
        }
        return {
          ...prev,
          [item.answerKey]: {
            selectedLabels: [label],
            customText: cur.customText,
            useCustom: false,
            note: cur.note,
          },
        };
      });
      // 多题单选场景下选完自动推进到下一未答题，减少点击次数
      if (!item.multiSelect && items.length > 1 && safeIdx < items.length - 1) {
        setActiveIdx((i) => Math.min(items.length - 1, i + 1));
      }
    },
    [items.length, readOnly, safeIdx]
  );

  const activateCustom = useCallback(
    (item: NormalizedAskQuestion) => {
      if (readOnly) return;
      setDrafts((prev) => {
        const cur = prev[item.answerKey] ?? {
          selectedLabels: [],
          customText: "",
          useCustom: false,
          note: "",
        };
        return {
          ...prev,
          [item.answerKey]: {
            selectedLabels: item.multiSelect ? cur.selectedLabels : [],
            customText: cur.customText,
            useCustom: true,
            note: cur.note,
          },
        };
      });
      requestAnimationFrame(() => customInputRef.current?.focus());
    },
    [readOnly]
  );

  const updateCustomText = useCallback(
    (item: NormalizedAskQuestion, value: string) => {
      if (readOnly) return;
      setDrafts((prev) => {
        const cur = prev[item.answerKey] ?? {
          selectedLabels: [],
          customText: "",
          useCustom: true,
          note: "",
        };
        return {
          ...prev,
          [item.answerKey]: {
            selectedLabels: item.multiSelect ? cur.selectedLabels : [],
            customText: value,
            useCustom: true,
            note: cur.note,
          },
        };
      });
    },
    [readOnly]
  );

  const updateNoteText = useCallback(
    (item: NormalizedAskQuestion, value: string) => {
      if (readOnly) return;
      setDrafts((prev) => {
        const cur = prev[item.answerKey] ?? {
          selectedLabels: [],
          customText: "",
          useCustom: item.options.length === 0,
          note: "",
        };
        return {
          ...prev,
          [item.answerKey]: {
            ...cur,
            note: value,
          },
        };
      });
    },
    [readOnly]
  );

  const handleKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (ime.isImeEvent(e)) return;
    if (readOnly || !current) return;
    if (matchesModKey(e) && e.key === "Enter" && onSubmit && answeredCount > 0) {
      e.preventDefault();
      void onSubmit(answers, hasNotes ? notes : undefined);
      return;
    }
    const target = e.target as HTMLElement | null;
    if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA")) {
      return;
    }
    // 多题卡片：非输入焦点下支持左右方向键切换题目
    if (items.length > 1 && e.key === "ArrowLeft") {
      e.preventDefault();
      setActiveIdx((i) => Math.max(0, i - 1));
      setHoveredOptIdx(null);
      return;
    }
    if (items.length > 1 && e.key === "ArrowRight") {
      e.preventDefault();
      setActiveIdx((i) => Math.min(items.length - 1, i + 1));
      setHoveredOptIdx(null);
      return;
    }
    if (/^[1-9]$/.test(e.key)) {
      const idx = Number(e.key) - 1;
      if (idx < current.options.length) {
        e.preventDefault();
        selectOption(current, current.options[idx].label);
      } else if (idx === current.options.length) {
        e.preventDefault();
        activateCustom(current);
      }
    }
  };

  if (!current) return null;

  // 决定预览面板显示哪一个选项的 preview（悬停优先，其次当前选中项，其次第一个含 preview 的选项）
  const hasAnyPreview = current.options.some((o) => Boolean(o.preview?.trim()));
  const previewOption: AskOption | null = (() => {
    if (!hasAnyPreview) return null;
    if (hoveredOptIdx !== null && current.options[hoveredOptIdx]?.preview) {
      return current.options[hoveredOptIdx];
    }
    const selectedMatch = current.options.find(
      (o) => currentDraft.selectedLabels.includes(o.label) && o.preview
    );
    if (selectedMatch) return selectedMatch;
    return current.options.find((o) => Boolean(o.preview)) ?? null;
  })();

  const isQuestionAnswered = (q: NormalizedAskQuestion) => {
    const d = drafts[q.answerKey];
    if (!d) return false;
    return d.selectedLabels.length > 0 || (d.useCustom && d.customText.trim().length > 0);
  };

  const isNoteVisible =
    current.options.length > 0 &&
    (readOnly
      ? Boolean(currentDraft.note.trim())
      : !compact || Boolean(expandedNotes[current.answerKey]) || Boolean(currentDraft.note.trim()));

  return (
    <div
      className={`zf-ask-panel ${compact ? "is-compact" : ""} ${readOnly ? "is-readonly" : ""}`}
      tabIndex={-1}
      onCompositionStart={ime.onCompositionStart}
      onCompositionEnd={ime.onCompositionEnd}
      onKeyDown={handleKeyDown}
    >
      {/* 多题横向标签切换条 */}
      {items.length > 1 && (
        <div className="zf-ask-tabs" role="tablist" aria-label="问题列表">
          {items.map((q, idx) => {
            const done = isQuestionAnswered(q);
            const active = idx === safeIdx;
            return (
              <button
                key={`${q.header}-${idx}`}
                type="button"
                role="tab"
                aria-selected={active}
                className={`zf-ask-tab ${active ? "is-active" : ""} ${done ? "is-done" : ""}`}
                onClick={() => {
                  setActiveIdx(idx);
                  setHoveredOptIdx(null);
                }}
              >
                <span className="zf-ask-tab-idx zf-tabular">{idx + 1}</span>
                <span className="zf-ask-tab-label">{q.header}</span>
                {done && <Check size={12} strokeWidth={1.5} className="zf-ask-tab-check" />}
              </button>
            );
          })}
          <span className="zf-ask-progress zf-tabular">
            {answeredCount}/{items.length}
          </span>
        </div>
      )}

      {/* 可选补充背景（仅历史旧版或显式带 prompt 且与问句不同时显示） */}
      {payload.prompt &&
        payload.prompt.trim() &&
        payload.prompt.trim() !== current.question.trim() && (
          <div className="zf-ask-context-note">{payload.prompt}</div>
        )}

      {/* 当前问题标题 */}
      <div className="zf-ask-question-head">
        <span className="zf-ask-header-chip">{current.header}</span>
        <span className="zf-ask-mode-hint">
          {current.options.length === 0
            ? "自由输入"
            : current.multiSelect
              ? "可多选"
              : "单选"}
        </span>
      </div>
      <div className="zf-ask-question-text">{current.question}</div>

      {/* 主体：选项列表 + 可选预览对比栏 */}
      <div className={`zf-ask-main ${previewOption && !compact ? "has-preview-split" : ""}`}>
        <div className="zf-ask-options" role={current.multiSelect ? "group" : "radiogroup"}>
          {current.options.map((opt, idx) => {
            const selected = currentDraft.selectedLabels.includes(opt.label);
            return (
              <Card
                key={`${opt.label}-${idx}`}
                as="button"
                variant="default"
                padding="xs"
                radius="md"
                interactive
                selected={selected}
                disabled={readOnly}
                className="zf-ask-option"
                onClick={() => selectOption(current, opt.label)}
                onMouseEnter={() => setHoveredOptIdx(idx)}
                onMouseLeave={() => setHoveredOptIdx(null)}
              >
                <span className="zf-ask-option-key zf-tabular">{idx + 1}</span>
                <span className="zf-ask-option-body">
                  <span className="zf-ask-option-label">{opt.label}</span>
                  {opt.description && (
                    <span className="zf-ask-option-desc">{opt.description}</span>
                  )}
                </span>
                <span className={`zf-ask-option-indicator ${current.multiSelect ? "is-multi" : ""}`}>
                  {selected && <Check size={12} strokeWidth={1.5} />}
                </span>
              </Card>
            );
          })}

          {/* 始终内置“其他 / 自定义输入” */}
          <div
            className={`zf-ask-other ${currentDraft.useCustom ? "is-selected" : ""}`}
            onClick={() => {
              if (!readOnly && !currentDraft.useCustom) {
                activateCustom(current);
              }
            }}
          >
            {current.options.length > 0 && (
              <span className="zf-ask-option-key zf-tabular">
                {current.options.length + 1}
              </span>
            )}
            <PenLine size={13} strokeWidth={1.5} className="zf-ask-other-icon" />
            <input
              ref={customInputRef}
              type="text"
              className="zf-ask-other-input"
              disabled={readOnly}
              placeholder={
                current.options.length > 0
                  ? "其他（输入自定义回答）…"
                  : "输入你的回答…"
              }
              value={currentDraft.customText}
              onFocus={() => {
                if (!readOnly && !currentDraft.useCustom) {
                  activateCustom(current);
                }
              }}
              onCompositionStart={ime.onCompositionStart}
              onCompositionEnd={ime.onCompositionEnd}
              onChange={(e) => updateCustomText(current, e.target.value)}
            />
          </div>

          {/* 选中预设选项时的可选补充备注（compact 模式下按需展开，减少视觉占用） */}
          {isNoteVisible && (
            <div className="zf-ask-note-row">
              <span className="zf-ask-note-label">备注</span>
              <input
                ref={noteInputRef}
                type="text"
                className="zf-ask-note-input"
                disabled={readOnly}
                placeholder="补充说明（可选）"
                value={currentDraft.note}
                onCompositionStart={ime.onCompositionStart}
                onCompositionEnd={ime.onCompositionEnd}
                onChange={(e) => updateNoteText(current, e.target.value)}
              />
            </div>
          )}
        </div>

        {previewOption?.preview && (
          <div className="zf-ask-preview-pane">
            <div className="zf-ask-preview-head">
              <span>方案预览</span>
              <span className="zf-ask-preview-label">{previewOption.label}</span>
            </div>
            <pre className="zf-ask-preview-code">{previewOption.preview}</pre>
          </div>
        )}
      </div>

      {/* 底部操作栏（可选隐藏以复用外层 Footer） */}
      {!readOnly && !hideActions && (
        <div className="zf-ask-footer">
          <div className="zf-ask-footer-nav">
            {items.length > 1 && (
              <>
                <button
                  type="button"
                  className="zf-inline-act-btn is-ghost"
                  disabled={safeIdx === 0}
                  onClick={() => setActiveIdx((i) => Math.max(0, i - 1))}
                >
                  <ChevronLeft size={13} strokeWidth={1.5} /> 上一题
                </button>
                <button
                  type="button"
                  className="zf-inline-act-btn is-ghost"
                  disabled={safeIdx >= items.length - 1}
                  onClick={() => setActiveIdx((i) => Math.min(items.length - 1, i + 1))}
                >
                  下一题 <ChevronRight size={13} strokeWidth={1.5} />
                </button>
              </>
            )}
            {compact && current.options.length > 0 && (
              <button
                type="button"
                className="zf-inline-act-btn is-ghost"
                onClick={() => {
                  const key = current.answerKey;
                  const nextOpen = !isNoteVisible;
                  setExpandedNotes((prev) => ({ ...prev, [key]: nextOpen }));
                  if (nextOpen) {
                    requestAnimationFrame(() => noteInputRef.current?.focus());
                  }
                }}
              >
                <MessageSquarePlus size={12} strokeWidth={1.5} />
                {isNoteVisible ? "收起备注" : "备注"}
              </button>
            )}
            {!compact && (
              <span className="zf-ask-kbd-hint">按 1–{current.options.length + 1} 快捷选择 · ⌘ Enter 提交</span>
            )}
          </div>
          <div className="zf-ask-footer-actions">
            {onDismiss && (
              <button
                type="button"
                className="zf-inline-act-btn is-ghost"
                disabled={submitting}
                onClick={() => void onDismiss()}
              >
                跳过
              </button>
            )}
            {onSubmit && (
              <button
                type="button"
                className="zf-inline-act-btn is-primary"
                disabled={submitting || answeredCount === 0}
                onClick={() => void onSubmit(answers, hasNotes ? notes : undefined)}
              >
                <CheckCircle2 size={13} strokeWidth={1.5} />
                {submitting ? "提交中…" : "提交回答"}
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );
}

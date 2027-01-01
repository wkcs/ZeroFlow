import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Code2,
  Eye,
  EyeOff,
  GitCompare,
  MessageSquare,
  MessageSquarePlus,
  Pencil,
  Plus,
  Reply,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { formatModCombo, matchesModKey } from "../../platform";
import type { DraftInlineComment, InlineCommentThread } from "../../types";
import { highlightLineToHtml, inferHighlightLanguage } from "../../utils/highlight";
import { isImeKeyEvent } from "../../utils/ime";
import { MarkdownContent, type MarkdownBlockMeta } from "../chat/MarkdownContent";
import { Badge, Button, EmptyState, Input, SegmentedControl, Select, StatusBadge, Textarea } from "../ui";

export type ReviewerViewMode = "rendered" | "source" | "diff";

interface ParsedDiffRow {
  kind: "file" | "meta" | "hunk" | "add" | "del" | "ctx";
  raw: string;
  body: string;
  oldLine: number | null;
  newLine: number | null;
  side: "old" | "new";
  anchorLine: number | null;
  /** 所属文件相对路径（用于多文件 Patch 精确推断高亮语言与绑定批注路径） */
  filePath: string | null;
}

const HUNK_RE = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/;
const DIFF_GIT_RE = /^diff --git a\/.+ b\/(.+)$/;

function normalizeDiffPath(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed || trimmed === "/dev/null") return null;
  return trimmed.startsWith("b/") ? trimmed.slice(2) : trimmed.startsWith("a/") ? trimmed.slice(2) : trimmed;
}

function parseUnifiedDiff(diffText: string): ParsedDiffRow[] {
  if (!diffText) return [];
  const lines = diffText.replace(/\r\n/g, "\n").split("\n");
  const rows: ParsedDiffRow[] = [];
  let oldLine = 0;
  let newLine = 0;
  let currentFile: string | null = null;

  for (const raw of lines) {
    if (raw.startsWith("diff --git ") || raw.startsWith("Index: ")) {
      const gm = DIFF_GIT_RE.exec(raw);
      if (gm) {
        currentFile = normalizeDiffPath(gm[1]);
      } else if (raw.startsWith("Index: ")) {
        currentFile = normalizeDiffPath(raw.slice("Index: ".length));
      }
      rows.push({
        kind: "file",
        raw,
        body: raw,
        oldLine: null,
        newLine: null,
        side: "new",
        anchorLine: null,
        filePath: currentFile,
      });
      continue;
    }
    if (raw.startsWith("+++") || raw.startsWith("---")) {
      if (raw.startsWith("+++ ")) {
        const nextFile = normalizeDiffPath(raw.slice(4));
        if (nextFile) currentFile = nextFile;
      }
      rows.push({
        kind: "meta",
        raw,
        body: raw,
        oldLine: null,
        newLine: null,
        side: "new",
        anchorLine: null,
        filePath: currentFile,
      });
      continue;
    }
    const hm = HUNK_RE.exec(raw);
    if (hm) {
      oldLine = Number(hm[1]);
      newLine = Number(hm[2]);
      rows.push({
        kind: "hunk",
        raw,
        body: raw,
        oldLine: null,
        newLine: null,
        side: "new",
        anchorLine: null,
        filePath: currentFile,
      });
      continue;
    }
    if (raw.startsWith("+")) {
      const ln = newLine > 0 ? newLine : rows.length + 1;
      rows.push({
        kind: "add",
        raw,
        body: raw.slice(1),
        oldLine: null,
        newLine: ln,
        side: "new",
        anchorLine: ln,
        filePath: currentFile,
      });
      newLine = ln + 1;
      continue;
    }
    if (raw.startsWith("-")) {
      const ln = oldLine > 0 ? oldLine : rows.length + 1;
      rows.push({
        kind: "del",
        raw,
        body: raw.slice(1),
        oldLine: ln,
        newLine: null,
        side: "old",
        anchorLine: ln,
        filePath: currentFile,
      });
      oldLine = ln + 1;
      continue;
    }
    if (raw.startsWith(" ")) {
      const oln = oldLine > 0 ? oldLine : null;
      const nln = newLine > 0 ? newLine : rows.length + 1;
      rows.push({
        kind: "ctx",
        raw,
        body: raw.slice(1),
        oldLine: oln,
        newLine: nln,
        side: "new",
        anchorLine: nln,
        filePath: currentFile,
      });
      if (oldLine > 0) oldLine += 1;
      newLine = nln + 1;
      continue;
    }
    const fallbackLine = newLine > 0 ? newLine : rows.length + 1;
    rows.push({
      kind: "ctx",
      raw,
      body: raw,
      oldLine: null,
      newLine: fallbackLine,
      side: "new",
      anchorLine: fallbackLine,
      filePath: currentFile,
    });
    newLine = fallbackLine + 1;
  }

  return rows;
}

interface ComposerTarget {
  lineStart: number;
  lineEnd: number;
  side: "old" | "new";
  snippet: string;
  /** 多文件 Patch 批注时记录具体文件路径 */
  filePath?: string;
}

interface SelectionCtaState {
  lineStart: number;
  lineEnd: number;
  /** 批注归属的版本侧（Diff 划选时按选区终点所在行判定） */
  side: "old" | "new";
  text: string;
  /** 多文件 Patch 划选批注时记录具体文件路径 */
  filePath?: string;
  top: number;
  left: number;
}

export interface GerritArtifactReviewerProps {
  artifactKey: string;
  artifactType: "markdown" | "code" | "data" | "binary";
  filePath?: string;
  mime?: string;
  /** 当前版本原文（UTF-8） */
  content: string;
  /** 版本对比 Diff 文本 */
  diffText: string;
  /** 是否正在加载原文或 Diff */
  loading?: boolean;
  /** 版本号范围控制（仅审批中心需要版本切换时传入） */
  latestVersion?: number;
  fromVersion?: number;
  toVersion?: number;
  onChangeCompareVersions?: (fromVer: number, toVer: number) => void;
  /** 已有服务端批注线程 */
  threads: InlineCommentThread[];
  /** 本地暂存的草稿批注（随本次审批 verdict 一起提交） */
  drafts: DraftInlineComment[];
  /** 是否允许在原文位置直接新增/删除草稿批注 */
  annotatable?: boolean;
  onAddDraft?: (draft: DraftInlineComment) => void;
  onRemoveDraft?: (index: number) => void;
  onEditDraft?: (index: number, next: DraftInlineComment) => void;
  onResolveThread?: (threadId: string) => void | Promise<void>;
  onReopenThread?: (threadId: string) => void | Promise<void>;
  onReplyThread?: (threadId: string, body: string) => void | Promise<void>;
  /** 初始视图模式覆盖 */
  defaultViewMode?: ReviewerViewMode;
  /** 视图切换回调（供外层按需加载 Diff 或同步复制源） */
  onViewModeChange?: (mode: ReviewerViewMode) => void;
}

function severityVariant(sev: "blocker" | "suggestion" | "info"): "err" | "warn" | "info" {
  if (sev === "blocker") return "err";
  if (sev === "suggestion") return "warn";
  return "info";
}

function severityLabel(sev: "blocker" | "suggestion" | "info"): string {
  if (sev === "blocker") return "Blocker";
  if (sev === "suggestion") return "建议";
  return "备注";
}

/**
 * Gerrit 风格产物评审工作台：
 * - Markdown 产物支持「渲染 / 源码 / 版本 Diff」三视图，且在渲染态直接按块级原文行区间原位批注；
 * - 代码/Patch 产物支持 `highlight.js` 语法高亮、单栏/双栏 Diff、Shift 多行框选与原位批注；
 * - 三个视图均支持鼠标划选原文片段后一键添加批注，选区自动换算为行区间与引用片段；
 * - 已有线程与待提交草稿直接锚定渲染在原文下方，支持 N / P 快捷键在批注间跳转。
 */
export function GerritArtifactReviewer({
  artifactKey,
  artifactType,
  filePath,
  mime,
  content,
  diffText,
  loading = false,
  latestVersion,
  fromVersion,
  toVersion,
  onChangeCompareVersions,
  threads,
  drafts,
  annotatable = true,
  onAddDraft,
  onRemoveDraft,
  onEditDraft,
  onResolveThread,
  onReopenThread,
  onReplyThread,
  defaultViewMode,
  onViewModeChange,
}: GerritArtifactReviewerProps) {
  const isMarkdown =
    artifactType === "markdown" ||
    mime === "text/markdown" ||
    (filePath ?? artifactKey).toLowerCase().endsWith(".md");

  const resolvedDefaultMode: ReviewerViewMode =
    defaultViewMode ?? (isMarkdown ? "rendered" : diffText.trim() ? "diff" : "source");

  const [viewMode, setViewMode] = useState<ReviewerViewMode>(resolvedDefaultMode);
  const [diffLayout, setDiffLayout] = useState<"unified" | "split">("unified");
  const [composer, setComposer] = useState<ComposerTarget | null>(null);
  const [composerBody, setComposerBody] = useState("");
  const [composerSeverity, setComposerSeverity] = useState<"blocker" | "suggestion" | "info">(
    "suggestion"
  );
  const [activeAnchorIdx, setActiveAnchorIdx] = useState<number>(-1);
  const [flashAnchorId, setFlashAnchorId] = useState<string | null>(null);
  const [selectionCta, setSelectionCta] = useState<SelectionCtaState | null>(null);
  const [collapsedAnnotations, setCollapsedAnnotations] = useState(false);
  const [replyingThreadId, setReplyingThreadId] = useState<string | null>(null);
  const [replyBody, setReplyBody] = useState("");
  const [replySubmitting, setReplySubmitting] = useState(false);
  const [editingDraftIdx, setEditingDraftIdx] = useState<number | null>(null);
  const [editingDraftBody, setEditingDraftBody] = useState("");
  const [editingDraftSeverity, setEditingDraftSeverity] = useState<"blocker" | "suggestion" | "info">(
    "suggestion"
  );
  const lastClickedLineRef = useRef<{ line: number; side: "old" | "new" } | null>(null);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const next =
      defaultViewMode ?? (isMarkdown ? "rendered" : diffText.trim() ? "diff" : "source");
    setViewMode(next);
    setComposer(null);
    setComposerBody("");
    setActiveAnchorIdx(-1);
    setSelectionCta(null);
    setReplyingThreadId(null);
    setReplyBody("");
    setEditingDraftIdx(null);
    setEditingDraftBody("");
  }, [artifactKey, isMarkdown, defaultViewMode]);

  useEffect(() => {
    setSelectionCta(null);
    onViewModeChange?.(viewMode);
  }, [viewMode, onViewModeChange]);

  // 滚动或点击评审容器外部时自动隐藏划选批注浮标
  useEffect(() => {
    if (!selectionCta) return;
    const clear = () => setSelectionCta(null);
    const onMouseDown = (ev: MouseEvent) => {
      const target = ev.target as HTMLElement | null;
      if (target?.closest(".zf-gerrit-selection-cta")) return;
      clear();
    };
    window.addEventListener("scroll", clear, true);
    document.addEventListener("mousedown", onMouseDown);
    return () => {
      window.removeEventListener("scroll", clear, true);
      document.removeEventListener("mousedown", onMouseDown);
    };
  }, [selectionCta]);

  const lang = useMemo(
    () => inferHighlightLanguage(filePath ?? artifactKey, mime, artifactType),
    [filePath, artifactKey, mime, artifactType]
  );

  const sourceLines = useMemo(() => content.replace(/\r\n/g, "\n").split("\n"), [content]);
  const diffRows = useMemo(() => parseUnifiedDiff(diffText), [diffText]);

  const openBlockers = useMemo(
    () => threads.filter((t) => t.status === "open" && t.severity === "blocker").length,
    [threads]
  );
  const openThreadsCount = useMemo(
    () => threads.filter((t) => t.status === "open").length,
    [threads]
  );

  // 所有已存在的批注锚点（用于 N / P 快速跳转）
  const orderedAnchorIds = useMemo(() => {
    const entries: Array<{ line: number; id: string }> = [];
    for (const t of threads) {
      entries.push({ line: t.line_start, id: `thread-${t.thread_id}` });
    }
    drafts.forEach((d, idx) => {
      entries.push({ line: d.line_start, id: `draft-${idx}` });
    });
    entries.sort((a, b) => a.line - b.line);
    return entries.map((e) => e.id);
  }, [threads, drafts]);

  const jumpToAnchor = useCallback(
    (delta: 1 | -1) => {
      if (orderedAnchorIds.length === 0) return;
      const nextIdx =
        activeAnchorIdx < 0
          ? delta > 0
            ? 0
            : orderedAnchorIds.length - 1
          : (activeAnchorIdx + delta + orderedAnchorIds.length) % orderedAnchorIds.length;
      setActiveAnchorIdx(nextIdx);
      const id = orderedAnchorIds[nextIdx];
      setFlashAnchorId(id);
      const el = rootRef.current?.querySelector(`[data-gerrit-anchor="${id}"]`);
      if (el instanceof HTMLElement) {
        el.scrollIntoView({ behavior: "smooth", block: "center" });
      }
      window.setTimeout(() => {
        setFlashAnchorId((cur) => (cur === id ? null : cur));
      }, 1400);
    },
    [activeAnchorIdx, orderedAnchorIds]
  );

  const handleRootKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement | null;
    if (target && (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.tagName === "SELECT")) {
      return;
    }
    if (e.key === "n" || e.key === "N") {
      e.preventDefault();
      jumpToAnchor(1);
    } else if (e.key === "p" || e.key === "P") {
      e.preventDefault();
      jumpToAnchor(-1);
    }
  };

  const openComposer = useCallback(
    (
      lineStart: number,
      lineEnd: number,
      side: "old" | "new",
      snippet: string,
      targetFilePath?: string | null
    ) => {
      if (!annotatable) return;
      setSelectionCta(null);
      setComposer({
        lineStart: Math.min(lineStart, lineEnd),
        lineEnd: Math.max(lineStart, lineEnd),
        side,
        snippet: snippet.trim().slice(0, 140),
        filePath: targetFilePath ?? undefined,
      });
      setComposerBody("");
    },
    [annotatable]
  );

  const handleLineGutterClick = useCallback(
    (
      lineNo: number,
      side: "old" | "new",
      snippet: string,
      shiftKey: boolean,
      targetFilePath?: string | null
    ) => {
      if (!annotatable) return;
      const prev = lastClickedLineRef.current;
      if (shiftKey && prev && prev.side === side) {
        openComposer(prev.line, lineNo, side, snippet, targetFilePath);
      } else {
        openComposer(lineNo, lineNo, side, snippet, targetFilePath);
      }
      lastClickedLineRef.current = { line: lineNo, side };
    },
    [annotatable, openComposer]
  );

  // 计算划选批注浮标相对评审根容器的定位（顶部空间不足时落到选区下方）
  const computeSelectionCtaPosition = useCallback((range: Range) => {
    const rootRect = rootRef.current?.getBoundingClientRect();
    const rangeRect = range.getBoundingClientRect();
    if (!rootRect || (rangeRect.width === 0 && rangeRect.height === 0)) return null;
    const spaceAbove = rangeRect.top - rootRect.top;
    const top =
      spaceAbove >= 44
        ? Math.round(spaceAbove - 34)
        : Math.round(rangeRect.bottom - rootRect.top + 8);
    const rawLeft = Math.round(rangeRect.left - rootRect.left + rangeRect.width / 2 - 58);
    const left = Math.max(8, Math.min(Math.max(8, rootRect.width - 132), rawLeft));
    return { top, left };
  }, []);

  // 源码态与 Diff 态：鼠标划选原文片段后弹出批注浮标（选区按行换算，双侧 Diff 以选区终点行定侧）
  const handleCodeSurfaceMouseUp = useCallback(
    (e: React.MouseEvent<HTMLElement>) => {
      if (!annotatable) return;
      const target = e.target as HTMLElement | null;
      if (target?.closest(".zf-gerrit-line-attachments") || target?.closest("button")) return;
      const sel = window.getSelection();
      if (!sel || sel.isCollapsed || sel.rangeCount === 0) {
        setSelectionCta(null);
        return;
      }
      const text = sel.toString().trim();
      if (text.length < 2 || text.length > 300) {
        setSelectionCta(null);
        return;
      }
      const range = sel.getRangeAt(0);
      const surface = e.currentTarget;
      if (!surface.contains(range.commonAncestorContainer)) {
        setSelectionCta(null);
        return;
      }
      const hitRows: HTMLElement[] = [];
      for (const row of Array.from(surface.querySelectorAll<HTMLElement>("[data-line]"))) {
        if (range.intersectsNode(row)) hitRows.push(row);
      }
      const endRow = hitRows[hitRows.length - 1];
      if (!endRow) {
        setSelectionCta(null);
        return;
      }
      const side: "old" | "new" = endRow.dataset.side === "old" ? "old" : "new";
      let lineStart = Number.POSITIVE_INFINITY;
      let lineEnd = 0;
      for (const row of hitRows) {
        if ((row.dataset.side === "old" ? "old" : "new") !== side) continue;
        const ln = Number(row.dataset.line);
        if (!Number.isFinite(ln)) continue;
        lineStart = Math.min(lineStart, ln);
        lineEnd = Math.max(lineEnd, ln);
      }
      if (!Number.isFinite(lineStart) || lineEnd <= 0) {
        setSelectionCta(null);
        return;
      }
      const pos = computeSelectionCtaPosition(range);
      if (!pos) return;
      setSelectionCta({
        lineStart,
        lineEnd,
        side,
        text,
        filePath: endRow.dataset.filePath || undefined,
        top: pos.top,
        left: pos.left,
      });
    },
    [annotatable, computeSelectionCtaPosition]
  );

  const submitDraft = useCallback(() => {
    if (!composer || !composerBody.trim() || !onAddDraft) return;
    onAddDraft({
      file_path: composer.filePath ?? filePath ?? artifactKey,
      side: composer.side,
      line_start: composer.lineStart,
      line_end: composer.lineEnd,
      quoted_snippet: composer.snippet,
      body: composerBody.trim(),
      severity: composerSeverity,
    });
    setComposer(null);
    setComposerBody("");
  }, [artifactKey, composer, composerBody, composerSeverity, filePath, onAddDraft]);

  const renderInlineComposer = () => {
    if (!composer || !annotatable) return null;
    const rangeLabel =
      composer.lineStart === composer.lineEnd
        ? `L${composer.lineStart}`
        : `L${composer.lineStart}–L${composer.lineEnd}`;
    return (
      <div className="zf-gerrit-inline-box is-composer">
        <div className="zf-gerrit-inline-head">
          <span className="zf-gerrit-inline-loc zf-tabular">
            <MessageSquarePlus size={13} strokeWidth={1.5} />
            新增批注 · {rangeLabel}
            {composer.side === "old" ? "（旧版）" : ""}
          </span>
          {composer.snippet && (
            <code className="zf-gerrit-inline-snippet">{composer.snippet}</code>
          )}
        </div>
        <div className="zf-gerrit-composer-controls">
          <div style={{ width: 170 }}>
            <Select
              value={composerSeverity}
              onChange={(e) =>
                setComposerSeverity(e.target.value as "blocker" | "suggestion" | "info")
              }
            >
              <option value="blocker">阻塞</option>
              <option value="suggestion">建议</option>
              <option value="info">备注</option>
            </Select>
          </div>
          <span className="zf-gerrit-kbd-tip">{formatModCombo("Enter")} 暂存 · Esc 取消</span>
        </div>
        <Textarea
          autoFocus
          rows={3}
          placeholder="输入审阅批注…"
          value={composerBody}
          onChange={(e) => setComposerBody(e.target.value)}
          onKeyDown={(e) => {
            if (isImeKeyEvent(e)) return;
            if (matchesModKey(e) && e.key === "Enter") {
              e.preventDefault();
              submitDraft();
            } else if (e.key === "Escape") {
              e.preventDefault();
              setComposer(null);
            }
          }}
        />
        <div className="zf-gerrit-composer-actions">
          <Button
            variant="primary"
            size="sm"
            disabled={!composerBody.trim()}
            onClick={submitDraft}
          >
            暂存批注
          </Button>
          <Button variant="ghost" size="sm" onClick={() => setComposer(null)}>
            取消
          </Button>
        </div>
      </div>
    );
  };

  const submitReply = useCallback(
    async (threadId: string) => {
      if (!onReplyThread || !replyBody.trim() || replySubmitting) return;
      setReplySubmitting(true);
      try {
        await onReplyThread(threadId, replyBody.trim());
        setReplyingThreadId(null);
        setReplyBody("");
      } finally {
        setReplySubmitting(false);
      }
    },
    [onReplyThread, replyBody, replySubmitting]
  );

  const renderThreadCard = (t: InlineCommentThread) => {
    const anchorId = `thread-${t.thread_id}`;
    const lineRange =
      t.line_start === t.line_end ? `L${t.line_start}` : `L${t.line_start}–L${t.line_end}`;
    const isReplying = replyingThreadId === t.thread_id;
    return (
      <div
        key={t.thread_id}
        data-gerrit-anchor={anchorId}
        className={`zf-gerrit-inline-box is-thread ${t.status === "resolved" ? "is-resolved" : ""} ${flashAnchorId === anchorId ? "is-flash" : ""}`}
      >
        <div className="zf-gerrit-inline-head">
          <div className="zf-gerrit-inline-meta">
            <Badge variant={severityVariant(t.severity)}>{severityLabel(t.severity)}</Badge>
            <StatusBadge status={t.status} />
            <span className="zf-mono zf-tabular zf-gerrit-line-tag">
              {lineRange} · v{t.patchset_version}
            </span>
          </div>
          <div className="zf-gerrit-inline-actions">
            {onReplyThread && (
              <Button
                variant="ghost"
                size="xs"
                onClick={() => {
                  setReplyingThreadId((cur) => (cur === t.thread_id ? null : t.thread_id));
                  setReplyBody("");
                }}
              >
                <Reply size={12} strokeWidth={1.5} /> 回复
              </Button>
            )}
            {t.status === "open" && onResolveThread && (
              <Button
                variant="outline"
                size="xs"
                onClick={() => void onResolveThread(t.thread_id)}
              >
                <CheckCircle2 size={12} strokeWidth={1.5} /> 标记已解决
              </Button>
            )}
            {t.status === "resolved" && onReopenThread && (
              <Button
                variant="outline"
                size="xs"
                onClick={() => void onReopenThread(t.thread_id)}
              >
                <RotateCcw size={12} strokeWidth={1.5} /> 重新打开
              </Button>
            )}
          </div>
        </div>
        {t.quoted_snippet && (
          <div className="zf-gerrit-quoted">{t.quoted_snippet}</div>
        )}
        <div className="zf-gerrit-comments-list">
          {t.comments.map((c, cIdx) => (
            <div key={`${t.thread_id}-${cIdx}`} className="zf-gerrit-comment-entry">
              <div className="zf-gerrit-comment-author">
                <span>{c.author}</span>
                <span className="zf-tabular">{c.created_at.slice(0, 19).replace("T", " ")}</span>
              </div>
              <div className="zf-gerrit-comment-body">{c.body}</div>
            </div>
          ))}
        </div>
        {isReplying && onReplyThread && (
          <div className="zf-gerrit-reply-box">
            <Textarea
              autoFocus
              rows={2}
              placeholder={`输入回复（${formatModCombo("Enter")} 发送）`}
              value={replyBody}
              disabled={replySubmitting}
              onChange={(e) => setReplyBody(e.target.value)}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (matchesModKey(e) && e.key === "Enter") {
                  e.preventDefault();
                  void submitReply(t.thread_id);
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  setReplyingThreadId(null);
                  setReplyBody("");
                }
              }}
            />
            <div className="zf-gerrit-composer-actions">
              <Button
                variant="primary"
                size="xs"
                disabled={!replyBody.trim() || replySubmitting}
                onClick={() => void submitReply(t.thread_id)}
              >
                {replySubmitting ? "发送中…" : "发送回复"}
              </Button>
              <Button
                variant="ghost"
                size="xs"
                disabled={replySubmitting}
                onClick={() => {
                  setReplyingThreadId(null);
                  setReplyBody("");
                }}
              >
                取消
              </Button>
            </div>
          </div>
        )}
      </div>
    );
  };

  const renderDraftCard = (d: DraftInlineComment, draftIdx: number) => {
    const anchorId = `draft-${draftIdx}`;
    const lineRange =
      d.line_start === d.line_end ? `L${d.line_start}` : `L${d.line_start}–L${d.line_end}`;
    const isEditing = editingDraftIdx === draftIdx;
    return (
      <div
        key={anchorId}
        data-gerrit-anchor={anchorId}
        className={`zf-gerrit-inline-box is-draft ${flashAnchorId === anchorId ? "is-flash" : ""}`}
      >
        <div className="zf-gerrit-inline-head">
          <div className="zf-gerrit-inline-meta">
            <Badge variant={severityVariant(d.severity)}>{severityLabel(d.severity)}</Badge>
            <Badge variant="accent">待提交草稿</Badge>
            <span className="zf-mono zf-tabular zf-gerrit-line-tag">{lineRange}</span>
          </div>
          <div className="zf-gerrit-inline-actions">
            {onEditDraft && !isEditing && (
              <Button
                variant="ghost"
                size="xs"
                title="编辑此草稿批注"
                aria-label="编辑此草稿批注"
                onClick={() => {
                  setEditingDraftIdx(draftIdx);
                  setEditingDraftBody(d.body);
                  setEditingDraftSeverity(d.severity);
                }}
              >
                <Pencil size={12} strokeWidth={1.5} />
              </Button>
            )}
            {onRemoveDraft && (
              <Button
                variant="ghost"
                size="xs"
                title="删除此草稿批注"
                aria-label="删除此草稿批注"
                onClick={() => {
                  if (editingDraftIdx === draftIdx) setEditingDraftIdx(null);
                  onRemoveDraft(draftIdx);
                }}
              >
                <Trash2 size={12} strokeWidth={1.5} />
              </Button>
            )}
          </div>
        </div>
        {isEditing && onEditDraft ? (
          <div className="zf-gerrit-draft-edit">
            <div style={{ width: 170 }}>
              <Select
                value={editingDraftSeverity}
                onChange={(e) =>
                  setEditingDraftSeverity(e.target.value as "blocker" | "suggestion" | "info")
                }
              >
                <option value="blocker">Blocker（阻塞）</option>
                <option value="suggestion">Suggestion（建议）</option>
                <option value="info">Info（备注）</option>
              </Select>
            </div>
            <Textarea
              autoFocus
              rows={2}
              value={editingDraftBody}
              onChange={(e) => setEditingDraftBody(e.target.value)}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (matchesModKey(e) && e.key === "Enter" && editingDraftBody.trim()) {
                  e.preventDefault();
                  onEditDraft(draftIdx, {
                    ...d,
                    severity: editingDraftSeverity,
                    body: editingDraftBody.trim(),
                  });
                  setEditingDraftIdx(null);
                } else if (e.key === "Escape") {
                  e.preventDefault();
                  setEditingDraftIdx(null);
                }
              }}
            />
            <div className="zf-gerrit-composer-actions">
              <Button
                variant="primary"
                size="xs"
                disabled={!editingDraftBody.trim()}
                onClick={() => {
                  onEditDraft(draftIdx, {
                    ...d,
                    severity: editingDraftSeverity,
                    body: editingDraftBody.trim(),
                  });
                  setEditingDraftIdx(null);
                }}
              >
                保存修改
              </Button>
              <Button variant="ghost" size="xs" onClick={() => setEditingDraftIdx(null)}>
                取消
              </Button>
            </div>
          </div>
        ) : (
          <div className="zf-gerrit-comment-body">{d.body}</div>
        )}
      </div>
    );
  };

  const viewOptions = useMemo(() => {
    const opts: Array<{ value: ReviewerViewMode; label: string }> = [];
    if (isMarkdown) {
      opts.push({ value: "rendered", label: "渲染" });
    }
    opts.push({ value: "source", label: "高亮源码" });
    opts.push({ value: "diff", label: "版本 Diff" });
    return opts;
  }, [isMarkdown]);

  // 记录 Markdown 渲染态中被块认领的线程/草稿，未落入任何块的统一在顶部展示
  const markdownBlockRanges = useMemo(() => {
    // 粗略识别每个块所含的线程与草稿时，通过区间命中即可；frontmatter 或越界行归入 topOrphans
    return { totalLines: sourceLines.length };
  }, [sourceLines.length]);

  const frontmatterOrOrphanThreads = useMemo(() => {
    if (viewMode !== "rendered") return [] as InlineCommentThread[];
    // 仅展示行号 <= 0 或超出文档总行数的线程（frontmatter 行仍归入第 1 块前展示）
    return threads.filter((t) => t.line_start <= 0 || t.line_start > markdownBlockRanges.totalLines);
  }, [markdownBlockRanges.totalLines, threads, viewMode]);

  // 用于在 Markdown 渲染态追踪哪些线程已经挂载到某个块，避免 frontmatter 内行号丢失
  const renderMarkdownBlock = useCallback(
    (meta: MarkdownBlockMeta, children: React.ReactNode) => {
      const matchedThreads = threads.filter((t) => {
        if (meta.blockIndex === 0 && t.line_start >= 1 && t.line_start < meta.lineStart) {
          return true;
        }
        return t.line_start >= meta.lineStart && t.line_start <= meta.lineEnd;
      });
      const matchedDrafts = drafts
        .map((d, idx) => ({ d, idx }))
        .filter(({ d }) => {
          if (meta.blockIndex === 0 && d.line_start >= 1 && d.line_start < meta.lineStart) {
            return true;
          }
          return d.line_start >= meta.lineStart && d.line_start <= meta.lineEnd;
        });
      const isComposingHere =
        composer !== null &&
        composer.side === "new" &&
        composer.lineEnd >= meta.lineStart &&
        composer.lineEnd <= meta.lineEnd;
      const count = matchedThreads.length + matchedDrafts.length;
      const lineTitle =
        meta.lineStart === meta.lineEnd
          ? `L${meta.lineStart}`
          : `L${meta.lineStart}–${meta.lineEnd}`;

      return (
        <div
          className={`zf-gerrit-md-block ${count > 0 ? "has-annotations" : ""} ${isComposingHere ? "is-composing" : ""}`}
          onMouseUp={(e) => {
            if (!annotatable || viewMode !== "rendered") return;
            const target = e.target as HTMLElement | null;
            if (target?.closest(".zf-gerrit-md-attachments") || target?.closest("button")) return;
            const sel = window.getSelection();
            if (!sel || sel.isCollapsed || sel.rangeCount === 0) {
              setSelectionCta(null);
              return;
            }
            const text = sel.toString().trim();
            if (text.length < 2 || text.length > 300) {
              setSelectionCta(null);
              return;
            }
            const range = sel.getRangeAt(0);
            const blockEl = e.currentTarget;
            if (!blockEl.contains(range.commonAncestorContainer)) return;
            const pos = computeSelectionCtaPosition(range);
            if (!pos) return;
            setSelectionCta({
              lineStart: meta.lineStart,
              lineEnd: meta.lineEnd,
              side: "new",
              text,
              top: pos.top,
              left: pos.left,
            });
          }}
        >
          <div className="zf-gerrit-md-row">
            <div className="zf-gerrit-md-gutter">
              {annotatable && (
                <button
                  type="button"
                  className="zf-gerrit-add-btn"
                  title={`在 ${lineTitle} 添加批注`}
                  aria-label={`在 ${lineTitle} 添加批注`}
                  onClick={() => openComposer(meta.lineStart, meta.lineEnd, "new", meta.rawText)}
                >
                  <Plus size={12} strokeWidth={1.5} />
                </button>
              )}
              {count > 0 && (
                <span className="zf-gerrit-count-pill zf-tabular" title={`${count} 条批注`}>
                  {count}
                </span>
              )}
            </div>
            <div className="zf-gerrit-md-content">{children}</div>
          </div>

          {((!collapsedAnnotations && (matchedThreads.length > 0 || matchedDrafts.length > 0)) || isComposingHere) && (
            <div className="zf-gerrit-md-attachments">
              {!collapsedAnnotations && matchedThreads.map(renderThreadCard)}
              {!collapsedAnnotations && matchedDrafts.map(({ d, idx }) => renderDraftCard(d, idx))}
              {isComposingHere && renderInlineComposer()}
            </div>
          )}
        </div>
      );
    },
    [
      annotatable,
      composer,
      computeSelectionCtaPosition,
      drafts,
      openComposer,
      threads,
      flashAnchorId,
      composerBody,
      composerSeverity,
      viewMode,
      collapsedAnnotations,
      replyingThreadId,
      replyBody,
      replySubmitting,
      editingDraftIdx,
      editingDraftBody,
      editingDraftSeverity,
      onEditDraft,
      onReopenThread,
      onReplyThread,
      onResolveThread,
      onRemoveDraft,
      submitReply,
    ]
  );

  return (
    <div
      ref={rootRef}
      className="zf-gerrit-reviewer"
      tabIndex={-1}
      onKeyDown={handleRootKeyDown}
    >
      {/* 顶部评审工具栏：视图切换 + 版本对比 + 批注统计与 N/P 跳转 */}
      <div className="zf-gerrit-toolbar">
        <div className="zf-gerrit-toolbar-left">
          <SegmentedControl<ReviewerViewMode>
            value={viewMode}
            onChange={setViewMode}
            options={viewOptions}
          />
          {viewMode === "diff" && (
            <SegmentedControl<"unified" | "split">
              value={diffLayout}
              onChange={setDiffLayout}
              options={[
                { value: "unified", label: "单栏" },
                { value: "split", label: "双栏" },
              ]}
            />
          )}
          {onChangeCompareVersions &&
            fromVersion !== undefined &&
            toVersion !== undefined &&
            viewMode === "diff" && (
              <div className="zf-gerrit-ver-bar">
                <GitCompare size={13} strokeWidth={1.5} />
                <div style={{ width: 58 }}>
                  <Input
                    type="number"
                    min={0}
                    value={fromVersion}
                    onChange={(e) => onChangeCompareVersions(Number(e.target.value), toVersion)}
                  />
                </div>
                <span className="zf-gerrit-ver-arrow">→</span>
                <div style={{ width: 58 }}>
                  <Input
                    type="number"
                    min={1}
                    value={toVersion}
                    onChange={(e) => onChangeCompareVersions(fromVersion, Number(e.target.value))}
                  />
                </div>
                {latestVersion !== undefined && (
                  <>
                    <Button
                      variant="outline"
                      size="xs"
                      onClick={() =>
                        onChangeCompareVersions(Math.max(0, latestVersion - 1), latestVersion)
                      }
                    >
                      上版
                    </Button>
                    <Button
                      variant="outline"
                      size="xs"
                      onClick={() => onChangeCompareVersions(0, latestVersion)}
                    >
                      初版
                    </Button>
                  </>
                )}
              </div>
            )}
        </div>

        <div className="zf-gerrit-toolbar-right">
          <div className="zf-gerrit-stats">
            {openBlockers > 0 && (
              <Badge variant="err" mono>
                Blocker {openBlockers}
              </Badge>
            )}
            <span className="zf-gerrit-stat-item zf-tabular">
              <MessageSquare size={12} strokeWidth={1.5} />
              讨论 {openThreadsCount}/{threads.length}
            </span>
            {drafts.length > 0 && (
              <Badge variant="accent" mono>
                草稿 {drafts.length}
              </Badge>
            )}
          </div>
          {orderedAnchorIds.length > 0 && (
            <div className="zf-gerrit-nav">
              <Button
                variant="outline"
                size="xs"
                title={collapsedAnnotations ? "展开全部批注" : "收起全部批注"}
                aria-label={collapsedAnnotations ? "展开全部批注" : "收起全部批注"}
                onClick={() => setCollapsedAnnotations((prev) => !prev)}
              >
                {collapsedAnnotations ? (
                  <>
                    <Eye size={12} strokeWidth={1.5} /> 展开批注
                  </>
                ) : (
                  <>
                    <EyeOff size={12} strokeWidth={1.5} /> 收起批注
                  </>
                )}
              </Button>
              <Button
                variant="outline"
                size="xs"
                title="上一条批注 (P)"
                aria-label="上一条批注"
                onClick={() => {
                  setCollapsedAnnotations(false);
                  jumpToAnchor(-1);
                }}
              >
                <ChevronUp size={12} strokeWidth={1.5} />
              </Button>
              <Button
                variant="outline"
                size="xs"
                title="下一条批注 (N)"
                aria-label="下一条批注"
                onClick={() => {
                  setCollapsedAnnotations(false);
                  jumpToAnchor(1);
                }}
              >
                <ChevronDown size={12} strokeWidth={1.5} />
              </Button>
            </div>
          )}
        </div>
      </div>

      {/* 主体评审画布 */}
      {selectionCta && annotatable && (
        <button
          type="button"
          className="zf-gerrit-selection-cta"
          style={{ top: selectionCta.top, left: selectionCta.left }}
          onClick={() => {
            openComposer(
              selectionCta.lineStart,
              selectionCta.lineEnd,
              selectionCta.side,
              selectionCta.text,
              selectionCta.filePath
            );
            window.getSelection()?.removeAllRanges();
          }}
        >
          <MessageSquarePlus size={13} strokeWidth={1.5} />
          <span>批注选中内容</span>
        </button>
      )}
      {loading ? (
        <div className="zf-gerrit-empty">
          <EmptyState icon={<Eye size={18} strokeWidth={1.5} />} title="加载交付件内容中…" />
        </div>
      ) : viewMode === "rendered" && isMarkdown ? (
        <div className="zf-gerrit-md-surface">
          {!collapsedAnnotations && frontmatterOrOrphanThreads.length > 0 && (
            <div className="zf-gerrit-orphan-box">
              {frontmatterOrOrphanThreads.map(renderThreadCard)}
            </div>
          )}
          {content.trim() ? (
            <MarkdownContent
              content={content}
              variant="document"
              renderBlockWrapper={renderMarkdownBlock}
            />
          ) : (
            <EmptyState icon={<Eye size={18} strokeWidth={1.5} />} title="文档内容为空" />
          )}
        </div>
      ) : viewMode === "source" ? (
        <div className="zf-gerrit-code-surface" onMouseUp={handleCodeSurfaceMouseUp}>
          {sourceLines.map((line, idx) => {
            const lineNo = idx + 1;
            const matchedThreads = threads.filter((t) => t.line_end === lineNo && t.side !== "old");
            const matchedDrafts = drafts
              .map((d, di) => ({ d, idx: di }))
              .filter(({ d }) => d.line_end === lineNo && d.side !== "old");
            const isComposingHere =
              composer !== null && composer.side !== "old" && composer.lineEnd === lineNo;
            const inSelectedRange =
              composer !== null &&
              composer.side !== "old" &&
              lineNo >= composer.lineStart &&
              lineNo <= composer.lineEnd;
            const html = highlightLineToHtml(line, lang);

            return (
              <Fragment key={lineNo}>
                <div
                  data-line={lineNo}
                  data-side="new"
                  className={`zf-gerrit-code-line ${inSelectedRange ? "is-selected-range" : ""} ${matchedThreads.length + matchedDrafts.length > 0 ? "has-annotations" : ""}`}
                >
                  <button
                    type="button"
                    disabled={!annotatable}
                    className="zf-gerrit-line-gutter zf-tabular"
                    title={annotatable ? `点击在 L${lineNo} 添加批注（Shift+点击框选多行）` : `L${lineNo}`}
                    onClick={(e) => handleLineGutterClick(lineNo, "new", line, e.shiftKey)}
                  >
                    {annotatable && <Plus size={10} className="zf-gerrit-gutter-plus" />}
                    <span>{lineNo}</span>
                  </button>
                  <span
                    className="zf-gerrit-line-code hljs"
                    dangerouslySetInnerHTML={{ __html: html }}
                  />
                </div>
                {((!collapsedAnnotations && (matchedThreads.length > 0 || matchedDrafts.length > 0)) || isComposingHere) && (
                  <div className="zf-gerrit-line-attachments">
                    {!collapsedAnnotations && matchedThreads.map(renderThreadCard)}
                    {!collapsedAnnotations && matchedDrafts.map(({ d, idx: di }) => renderDraftCard(d, di))}
                    {isComposingHere && renderInlineComposer()}
                  </div>
                )}
              </Fragment>
            );
          })}
        </div>
      ) : !diffText.trim() ? (
        <div className="zf-gerrit-empty">
          <EmptyState icon={<Code2 size={18} strokeWidth={1.5} />} title="所选版本之间无文本差异" />
        </div>
      ) : (
        <div
          className={`zf-gerrit-code-surface is-diff ${diffLayout === "split" ? "is-split" : ""}`}
          onMouseUp={handleCodeSurfaceMouseUp}
        >
          {diffRows.map((row, idx) => {
            const canAnnotateRow = annotatable && row.anchorLine !== null;
            const matchedThreads =
              row.anchorLine !== null
                ? threads.filter((t) => t.line_end === row.anchorLine && t.side === row.side)
                : [];
            const matchedDrafts =
              row.anchorLine !== null
                ? drafts
                    .map((d, di) => ({ d, idx: di }))
                    .filter(({ d }) => d.line_end === row.anchorLine && d.side === row.side)
                : [];
            const isComposingHere =
              composer !== null &&
              row.anchorLine !== null &&
              composer.side === row.side &&
              composer.lineEnd === row.anchorLine;
            const inSelectedRange =
              composer !== null &&
              row.anchorLine !== null &&
              composer.side === row.side &&
              row.anchorLine >= composer.lineStart &&
              row.anchorLine <= composer.lineEnd;

            const isCodeRow = row.kind === "add" || row.kind === "del" || row.kind === "ctx";
            const rowLang = row.filePath
              ? inferHighlightLanguage(row.filePath, undefined, "code")
              : lang;
            const highlightedBody = isCodeRow ? highlightLineToHtml(row.body, rowLang) : null;
            const prefix = row.kind === "add" ? "+" : row.kind === "del" ? "-" : row.kind === "ctx" ? " " : "";

            return (
              <Fragment key={idx}>
                <div
                  data-line={row.anchorLine ?? undefined}
                  data-side={row.side}
                  data-file-path={row.filePath ?? undefined}
                  className={`zf-gerrit-code-line is-diff-${row.kind} ${inSelectedRange ? "is-selected-range" : ""}`}
                >
                  <button
                    type="button"
                    disabled={!canAnnotateRow}
                    className="zf-gerrit-diff-gutter zf-tabular"
                    title={
                      canAnnotateRow
                        ? `点击在 L${row.anchorLine} 添加批注（Shift+点击框选多行）`
                        : undefined
                    }
                    onClick={(e) => {
                      if (row.anchorLine !== null) {
                        handleLineGutterClick(
                          row.anchorLine,
                          row.side,
                          row.body || row.raw,
                          e.shiftKey,
                          row.filePath
                        );
                      }
                    }}
                  >
                    {canAnnotateRow && <Plus size={10} className="zf-gerrit-gutter-plus" />}
                    <span className="zf-gerrit-diff-ln">{row.oldLine ?? ""}</span>
                    <span className="zf-gerrit-diff-ln">{row.newLine ?? ""}</span>
                  </button>

                  {diffLayout === "split" && isCodeRow ? (
                    <span className="zf-gerrit-diff-split">
                      <span className={`zf-gerrit-split-cell ${row.kind === "del" ? "is-del" : ""}`}>
                        {row.kind !== "add" && highlightedBody !== null ? (
                          <span
                            className="hljs"
                            dangerouslySetInnerHTML={{ __html: highlightedBody }}
                          />
                        ) : (
                          ""
                        )}
                      </span>
                      <span className={`zf-gerrit-split-cell ${row.kind === "add" ? "is-add" : ""}`}>
                        {row.kind !== "del" && highlightedBody !== null ? (
                          <span
                            className="hljs"
                            dangerouslySetInnerHTML={{ __html: highlightedBody }}
                          />
                        ) : (
                          ""
                        )}
                      </span>
                    </span>
                  ) : highlightedBody !== null ? (
                    <span className="zf-gerrit-line-code">
                      <span className="zf-gerrit-diff-sign">{prefix}</span>
                      <span
                        className="hljs"
                        dangerouslySetInnerHTML={{ __html: highlightedBody }}
                      />
                    </span>
                  ) : (
                    <span className="zf-gerrit-line-code is-meta-row">{row.raw}</span>
                  )}
                </div>

                {((!collapsedAnnotations && (matchedThreads.length > 0 || matchedDrafts.length > 0)) || isComposingHere) && (
                  <div className="zf-gerrit-line-attachments">
                    {!collapsedAnnotations && matchedThreads.map(renderThreadCard)}
                    {!collapsedAnnotations && matchedDrafts.map(({ d, idx: di }) => renderDraftCard(d, di))}
                    {isComposingHere && renderInlineComposer()}
                  </div>
                )}
              </Fragment>
            );
          })}
        </div>
      )}
    </div>
  );
}

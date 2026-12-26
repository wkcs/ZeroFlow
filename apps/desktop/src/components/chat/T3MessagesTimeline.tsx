import { memo, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Bell,
  Bot,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  Eye,
  FilePenLine,
  GitBranch,
  GitFork,
  Hammer,
  Link2,
  Loader2,
  Pencil,
  Search,
  Terminal,
  Undo2,
  Wrench,
} from "lucide-react";
import { formatShortcut, matchesShortcut } from "../../platform";
import type { TranscriptItemRecord } from "../../types";
import { EmptyState } from "../ui";
import { HumanMessageAttachments } from "./ChatAttachmentChips";
import { ChatAttachmentPreviewModal } from "./ChatAttachmentPreviewModal";
import { MarkdownContent } from "./MarkdownContent";
import {
  buildT3TimelineTurns,
  extractThinkingPreview,
  formatT3ActionRow,
  formatWorkDurationZh,
  formatWorkSummaryZh,
  normalizeThinkingMarkdown,
  type T3ActionIconKind,
  type T3TimelineTurn,
} from "./t3TimelineLogic";
import type { ChatAttachment, LiveStreamingTurn, ToolCallItem, WorkEntryItem } from "./chatTypes";

export interface UndoAssistantPayload {
  assistantTurnId: number;
  nextTurnId: number | null;
  prevHumanTurn: {
    id: number;
    content: string;
    attachments: ChatAttachment[];
  } | null;
}

interface Props {
  items: TranscriptItemRecord[];
  liveTurn?: LiveStreamingTurn | null;
  emptyTitle?: string;
  readOnly?: boolean;
  workspaceId?: string;
  flowId?: string;
  onEditHumanTurn?: (
    transcriptItemId: number,
    newText: string,
    attachments: ChatAttachment[]
  ) => Promise<void> | void;
  onForkTurn?: (transcriptItemId: number) => Promise<void> | void;
  onUndoAssistantTurn?: (payload: UndoAssistantPayload) => Promise<void> | void;
  onMessageLinkCopied?: (link: string) => void;
}

function formatShortTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${hh}:${mm}`;
}

function formatFullDateTimeZh(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  return `${d.getFullYear()}年${d.getMonth() + 1}月${d.getDate()}日 ${hh}:${mm}`;
}

function MessageTimestamp({
  iso,
  align = "left",
}: {
  iso: string;
  align?: "left" | "right";
}) {
  const shortTime = formatShortTime(iso);
  const fullTime = formatFullDateTimeZh(iso);
  if (!shortTime) return null;
  return (
    <span className={`zf-msg-time-wrap is-${align}`} tabIndex={0}>
      <span className="zf-msg-time zf-tabular">{shortTime}</span>
      {fullTime && (
        <span className="zf-msg-time-tooltip" role="tooltip">
          {fullTime}
        </span>
      )}
    </span>
  );
}

function buildMessagePermalink(flowId: string | undefined, turnId: number): string {
  if (typeof window !== "undefined" && window.location.protocol.startsWith("http")) {
    const base = `${window.location.origin}${window.location.pathname}`;
    return flowId
      ? `${base}#flow=${encodeURIComponent(flowId)}&msg=${turnId}`
      : `${base}#msg=${turnId}`;
  }
  return flowId ? `zeroflow://flow/${flowId}#msg-${turnId}` : `zeroflow://msg/${turnId}`;
}

function ActionIcon({ kind, status }: { kind: T3ActionIconKind; status?: string }) {
  if (status === "running") {
    return <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />;
  }
  switch (kind) {
    case "search":
      return <Search size={13} />;
    case "read":
      return <Eye size={13} />;
    case "command":
      return <Terminal size={13} />;
    case "edit":
      return <FilePenLine size={13} />;
    case "dispatch":
      return <GitBranch size={13} />;
    case "tool":
    default:
      return <Wrench size={13} />;
  }
}

function ThinkingTimelineRow({
  content,
  isActiveStreaming = false,
}: {
  content: string;
  isActiveStreaming?: boolean;
}) {
  const [expanded, setExpanded] = useState(isActiveStreaming);
  const userToggledRef = useRef(false);

  useEffect(() => {
    if (!userToggledRef.current) {
      setExpanded(isActiveStreaming);
    }
  }, [isActiveStreaming]);

  const preview = useMemo(() => extractThinkingPreview(content), [content]);
  const normalizedMd = useMemo(() => normalizeThinkingMarkdown(content), [content]);

  return (
    <div className="zf-t3-entry">
      <button
        type="button"
        className="zf-t3-entry-row"
        onClick={() => {
          userToggledRef.current = true;
          setExpanded((prev) => !prev);
        }}
      >
        <span className="zf-t3-entry-icon">
          {isActiveStreaming ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : (
            <Brain size={13} />
          )}
        </span>
        <span className="zf-t3-entry-text">
          {isActiveStreaming
            ? "思考中..."
            : expanded
            ? "已思考"
            : preview || "已思考"}
        </span>
        <span className="zf-t3-entry-chevron">
          {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        </span>
      </button>

      {expanded && normalizedMd && (
        <div className="zf-t3-thinking-expanded">
          <MarkdownContent content={normalizedMd} compact />
        </div>
      )}
    </div>
  );
}

function ToolActionRow({
  tool,
  childStatus,
}: {
  tool: ToolCallItem;
  childStatus?: string;
}) {
  const [expanded, setExpanded] = useState(false);
  const fmt = useMemo(() => formatT3ActionRow(tool, childStatus), [tool, childStatus]);
  const hasDetail = Boolean(
    (fmt.detail && fmt.detail.trim()) || (tool.output && tool.output.trim())
  );

  return (
    <div className="zf-t3-entry">
      <button
        type="button"
        className={`zf-t3-entry-row ${tool.status === "error" ? "is-error" : ""}`.trim()}
        disabled={!hasDetail}
        onClick={() => hasDetail && setExpanded((prev) => !prev)}
      >
        <span className="zf-t3-entry-icon">
          <ActionIcon kind={fmt.iconKind} status={tool.status} />
        </span>
        <span className="zf-t3-entry-text" title={fmt.label}>
          {fmt.label}
        </span>
        {hasDetail && (
          <span className="zf-t3-entry-chevron">
            {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </span>
        )}
      </button>

      {expanded && hasDetail && (
        <pre className="zf-t3-entry-detail">
          {[fmt.detail?.trim(), tool.output?.trim()].filter(Boolean).join("\n\n")}
        </pre>
      )}
    </div>
  );
}

function ChildNodeTimelineRow({ entry }: { entry: Extract<WorkEntryItem, { kind: "child_node" }> }) {
  return (
    <div className="zf-t3-entry">
      <div className={`zf-t3-entry-row ${entry.status === "error" ? "is-error" : ""}`.trim()}>
        <span className="zf-t3-entry-icon">
          {entry.status === "running" ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : entry.status === "error" ? (
            <AlertTriangle size={13} style={{ color: "var(--zf-err)" }} />
          ) : (
            <GitBranch size={13} />
          )}
        </span>
        <span className="zf-t3-entry-text">
          {entry.node_key} · {entry.message}
        </span>
      </div>
    </div>
  );
}

function HumanMessageCard({
  turn,
  readOnly,
  workspaceId,
  flowId,
  highlighted,
  onEdit,
  onCopyLink,
  onPreviewAttachment,
}: {
  turn: T3TimelineTurn;
  readOnly: boolean;
  workspaceId?: string;
  flowId?: string;
  highlighted?: boolean;
  onEdit?: (id: number, newText: string, attachments: ChatAttachment[]) => Promise<void> | void;
  onCopyLink?: (turnId: number) => void;
  onPreviewAttachment?: (att: ChatAttachment) => void;
}) {
  const [copied, setCopied] = useState(false);
  const [linkCopied, setLinkCopied] = useState(false);
  const [editing, setEditing] = useState(false);
  const [editDraft, setEditDraft] = useState(turn.content);
  const [savingEdit, setSavingEdit] = useState(false);
  const editRef = useRef<HTMLTextAreaElement | null>(null);
  const hasText = turn.content.trim().length > 0;

  useEffect(() => {
    if (!editing) return;
    const el = editRef.current;
    if (el) {
      el.focus();
      el.selectionStart = el.value.length;
      el.selectionEnd = el.value.length;
    }
  }, [editing]);

  const handleCopy = () => {
    const copyPayload = hasText
      ? turn.content
      : turn.attachments.map((a) => a.name).join(", ");
    if (typeof navigator !== "undefined" && navigator.clipboard && copyPayload) {
      void navigator.clipboard.writeText(copyPayload).then(() => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1400);
      });
    }
  };

  const handleCopyLink = () => {
    if (turn.id <= 0) return;
    onCopyLink?.(turn.id);
    setLinkCopied(true);
    setTimeout(() => setLinkCopied(false), 1400);
  };

  const handleStartEdit = () => {
    setEditDraft(turn.content);
    setEditing(true);
  };

  const handleConfirmEdit = async () => {
    const trimmed = editDraft.trim();
    if (!trimmed && turn.attachments.length === 0) return;
    if (!onEdit) return;
    setSavingEdit(true);
    try {
      await onEdit(turn.id, trimmed, turn.attachments);
      setEditing(false);
    } finally {
      setSavingEdit(false);
    }
  };

  return (
    <div
      id={turn.id > 0 ? `msg-${turn.id}` : undefined}
      className={`zf-t3-user-row ${highlighted ? "is-highlighted" : ""}`.trim()}
    >
      <div className="zf-t3-user-stack">
        {turn.attachments.length > 0 && (
          <HumanMessageAttachments
            attachments={turn.attachments}
            workspaceId={workspaceId}
            flowId={flowId}
            onPreview={onPreviewAttachment}
          />
        )}

        {editing ? (
          <div className="zf-human-inline-editor">
            <textarea
              ref={editRef}
              className="zf-human-inline-textarea"
              rows={Math.min(Math.max(editDraft.split("\n").length, 2), 8)}
              value={editDraft}
              disabled={savingEdit}
              placeholder="编辑消息内容..."
              onChange={(e) => setEditDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.preventDefault();
                  setEditing(false);
                } else if (matchesShortcut(e, "inlineSave")) {
                  e.preventDefault();
                  void handleConfirmEdit();
                }
              }}
            />
            <div className="zf-human-inline-actions">
              <span className="zf-human-inline-hint">{formatShortcut("inlineSave")} 保存并重发 · Esc 取消</span>
              <div className="zf-human-inline-btns">
                <button
                  type="button"
                  className="zf-human-inline-btn"
                  disabled={savingEdit}
                  onClick={() => setEditing(false)}
                >
                  取消
                </button>
                <button
                  type="button"
                  className="zf-human-inline-btn is-primary"
                  disabled={savingEdit || (!editDraft.trim() && turn.attachments.length === 0)}
                  onClick={() => void handleConfirmEdit()}
                >
                  {savingEdit ? "重新发送中..." : "保存并重发"}
                </button>
              </div>
            </div>
          </div>
        ) : (
          (hasText || turn.steered) && (
            <div className="zf-t3-user-bubble">
              {hasText && <div className="zf-human-text">{turn.content}</div>}
              {turn.steered && <span className="zf-t3-steered-tag">已插入当前轮次</span>}
            </div>
          )
        )}

        {!editing && (
          <div className="zf-msg-footer is-human">
            <MessageTimestamp iso={turn.created_at} align="right" />
            {!readOnly && turn.id > 0 && onEdit && (
              <button
                type="button"
                className="zf-msg-footer-btn"
                title="编辑并重新发送"
                aria-label="编辑并重新发送"
                onClick={handleStartEdit}
              >
                <Pencil size={13} />
              </button>
            )}
            <button
              type="button"
              className="zf-msg-footer-btn"
              title="复制消息"
              aria-label="复制消息"
              onClick={handleCopy}
            >
              {copied ? <Check size={13} /> : <Copy size={13} />}
            </button>
            {turn.id > 0 && (
              <button
                type="button"
                className="zf-msg-footer-btn"
                title="复制消息链接"
                aria-label="复制消息链接"
                onClick={handleCopyLink}
              >
                {linkCopied ? <Check size={13} /> : <Link2 size={13} />}
              </button>
            )}
          </div>
        )}
      </div>
    </div>
  );
}

function SystemTimelineRow({
  content,
  isError = false,
}: {
  content: string;
  isError?: boolean;
}) {
  return (
    <div className={`zf-t3-system-entry ${isError ? "is-error" : ""}`.trim()}>
      <span className="zf-t3-system-icon">
        {isError ? <AlertTriangle size={13} /> : <Bell size={13} />}
      </span>
      <div className="zf-t3-system-body">
        <MarkdownContent content={content} compact />
      </div>
    </div>
  );
}

function ToolMessageCard({
  turn,
  highlighted,
}: {
  turn: T3TimelineTurn;
  highlighted?: boolean;
}) {
  const toolEntries = turn.work.entries.filter(
    (e): e is Extract<WorkEntryItem, { kind: "tool" }> => e.kind === "tool"
  );
  if (toolEntries.length === 0) return null;

  return (
    <div
      id={turn.id > 0 ? `msg-${turn.id}` : undefined}
      className={`zf-t3-assistant-turn zf-t3-tool-turn ${highlighted ? "is-highlighted" : ""}`.trim()}
    >
      <div className="zf-t3-step-block">
        <div className="zf-t3-step-group">
          {toolEntries.map((entry) => (
            <ToolActionRow key={entry.id} tool={entry.tool} childStatus={entry.childStatus} />
          ))}
        </div>
      </div>
      {turn.created_at && (
        <div className="zf-msg-footer is-assistant">
          <MessageTimestamp iso={turn.created_at} align="left" />
        </div>
      )}
    </div>
  );
}

type TimelineSegment =
  | {
      kind: "steps";
      key: string;
      items: Array<{
        entry: Extract<WorkEntryItem, { kind: "thinking" | "tool" | "child_node" }>;
        index: number;
      }>;
    }
  | {
      kind: "text";
      key: string;
      entry: Extract<WorkEntryItem, { kind: "text" }>;
    }
  | {
      kind: "system";
      key: string;
      entry: Extract<WorkEntryItem, { kind: "system" }>;
    };

function buildChronologicalSegments(entries: WorkEntryItem[]): TimelineSegment[] {
  const segments: TimelineSegment[] = [];
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    if (entry.kind === "text") {
      segments.push({ kind: "text", key: entry.id, entry });
    } else if (entry.kind === "system") {
      segments.push({ kind: "system", key: entry.id, entry });
    } else {
      const last = segments[segments.length - 1];
      if (last && last.kind === "steps") {
        last.items.push({ entry, index: i });
      } else {
        segments.push({
          kind: "steps",
          key: `steps-${entry.id}`,
          items: [{ entry, index: i }],
        });
      }
    }
  }
  return segments;
}

function computeSegmentDurationMs(
  items: Array<{
    entry: Extract<WorkEntryItem, { kind: "thinking" | "tool" | "child_node" }>;
    index: number;
  }>
): number | undefined {
  let total = 0;
  let hasAny = false;
  for (const { entry } of items) {
    if (entry.kind === "tool" && typeof entry.tool.duration_ms === "number") {
      total += entry.tool.duration_ms;
      hasAny = true;
    } else if (entry.kind === "thinking") {
      if (typeof entry.duration_s === "number") {
        total += Math.round(entry.duration_s * 1000);
        hasAny = true;
      } else if (typeof entry.startedAt === "number" && typeof entry.doneAt === "number") {
        total += Math.max(0, entry.doneAt - entry.startedAt);
        hasAny = true;
      }
    }
  }
  return hasAny && total > 0 ? total : undefined;
}

function StepGroupBlock({
  items,
  isStreamingSegment,
  turnStreaming,
  turnInterrupted,
  fallbackDurationMs,
  liveElapsedMs,
  lastEntryIdx,
}: {
  items: Array<{
    entry: Extract<WorkEntryItem, { kind: "thinking" | "tool" | "child_node" }>;
    index: number;
  }>;
  isStreamingSegment: boolean;
  turnStreaming: boolean;
  turnInterrupted: boolean;
  fallbackDurationMs?: number;
  liveElapsedMs?: number;
  lastEntryIdx: number;
}) {
  const [open, setOpen] = useState(true);
  const segEntries = useMemo(() => items.map((x) => x.entry), [items]);
  const summaryText = useMemo(() => formatWorkSummaryZh(segEntries), [segEntries]);
  const segDurMs = useMemo(() => computeSegmentDurationMs(items), [items]);

  const effectiveMs = isStreamingSegment
    ? liveElapsedMs
    : segDurMs ?? fallbackDurationMs;
  const durLabel = formatWorkDurationZh(effectiveMs);

  const primaryLabel = isStreamingSegment
    ? `正在工作${durLabel ? ` ${durLabel}` : ""}`
    : turnInterrupted && items.some((x) => x.index === lastEntryIdx)
    ? `已打断${durLabel ? ` · 工作了 ${durLabel}` : ""}`
    : durLabel
    ? `工作了 ${durLabel}`
    : "";

  return (
    <div className="zf-t3-step-block">
      <button
        type="button"
        className="zf-t3-step-header"
        onClick={() => setOpen((prev) => !prev)}
      >
        <span className="zf-t3-step-header-left">
          {isStreamingSegment ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : (
            <Hammer size={12} />
          )}
          {primaryLabel && <span className="zf-t3-turn-meta-label">{primaryLabel}</span>}
          {primaryLabel && summaryText && (
            <span className="zf-t3-turn-meta-summary">· {summaryText}</span>
          )}
          {!primaryLabel && <span className="zf-t3-turn-meta-summary">{summaryText}</span>}
        </span>
        <span className="zf-t3-step-header-toggle">
          <span>{open ? "隐藏过程" : "显示过程"}</span>
          {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        </span>
      </button>

      {open && (
        <div className="zf-t3-step-group">
          {items.map(({ entry, index }) => {
            if (entry.kind === "thinking") {
              const isActiveStreaming = turnStreaming && index === lastEntryIdx;
              return (
                <ThinkingTimelineRow
                  key={entry.id}
                  content={entry.content}
                  isActiveStreaming={isActiveStreaming}
                />
              );
            }
            if (entry.kind === "child_node") {
              return <ChildNodeTimelineRow key={entry.id} entry={entry} />;
            }
            return (
              <ToolActionRow
                key={entry.id}
                tool={entry.tool}
                childStatus={entry.childStatus}
              />
            );
          })}
        </div>
      )}
    </div>
  );
}

const AssistantMessageCard = memo(function AssistantMessageCard({
  turn,
  readOnly,
  highlighted,
  nextTurnId,
  prevHumanTurn,
  onFork,
  onUndo,
}: {
  turn: T3TimelineTurn;
  readOnly: boolean;
  highlighted?: boolean;
  nextTurnId: number | null;
  prevHumanTurn: UndoAssistantPayload["prevHumanTurn"];
  onFork?: (transcriptItemId: number) => Promise<void> | void;
  onUndo?: (payload: UndoAssistantPayload) => Promise<void> | void;
}) {
  const [copied, setCopied] = useState(false);
  const [forking, setForking] = useState(false);
  const [undoing, setUndoing] = useState(false);
  const [nowTick, setNowTick] = useState<number>(() => Date.now());

  useEffect(() => {
    if (!turn.streaming) return;
    const timer = window.setInterval(() => setNowTick(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [turn.streaming]);

  const liveElapsedMs =
    turn.streaming && turn.startedAt ? Math.max(0, nowTick - turn.startedAt) : undefined;
  const liveDurLabel = formatWorkDurationZh(liveElapsedMs);
  const segments = useMemo(
    () => buildChronologicalSegments(turn.work.entries),
    [turn.work.entries]
  );
  const stepSegmentCount = useMemo(
    () => segments.filter((s) => s.kind === "steps").length,
    [segments]
  );

  const handleCopy = () => {
    if (typeof navigator !== "undefined" && navigator.clipboard && turn.content) {
      void navigator.clipboard.writeText(turn.content).then(() => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1400);
      });
    }
  };

  const handleFork = async () => {
    if (!onFork || turn.id <= 0 || forking) return;
    setForking(true);
    try {
      await onFork(turn.id);
    } finally {
      setForking(false);
    }
  };

  const handleUndo = async () => {
    if (!onUndo || turn.id <= 0 || undoing) return;
    setUndoing(true);
    try {
      await onUndo({
        assistantTurnId: turn.id,
        nextTurnId,
        prevHumanTurn,
      });
    } finally {
      setUndoing(false);
    }
  };

  const lastEntryIdx = turn.work.entries.length - 1;
  const lastSegIdx = segments.length - 1;

  return (
    <div
      id={turn.id > 0 ? `msg-${turn.id}` : undefined}
      className={`zf-t3-assistant-turn ${highlighted ? "is-highlighted" : ""}`.trim()}
    >
      <div className="zf-t3-timeline-flow">
        {turn.streaming && segments.length === 0 && (
          <div className="zf-t3-step-block">
            <div className="zf-t3-step-header is-static">
              <span className="zf-t3-step-header-left">
                <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
                <span className="zf-t3-turn-meta-label">
                  正在工作{liveDurLabel ? ` ${liveDurLabel}` : ""}
                </span>
                <span className="zf-t3-turn-meta-summary">
                  · {turn.statusText || "正在准备执行上下文..."}
                </span>
              </span>
            </div>
          </div>
        )}

        {segments.map((seg, segIdx) => {
          if (seg.kind === "text") {
            return (
              <div key={seg.key} className="zf-assistant-body zf-t3-prose zf-t3-inline-prose">
                <MarkdownContent content={seg.entry.content} />
              </div>
            );
          }
          if (seg.kind === "system") {
            return (
              <SystemTimelineRow
                key={seg.key}
                content={seg.entry.content}
                isError={seg.entry.isError}
              />
            );
          }
          const isStreamingSegment = turn.streaming && segIdx === lastSegIdx;
          return (
            <StepGroupBlock
              key={seg.key}
              items={seg.items}
              isStreamingSegment={isStreamingSegment}
              turnStreaming={turn.streaming}
              turnInterrupted={turn.interrupted}
              fallbackDurationMs={stepSegmentCount === 1 ? turn.duration_ms : undefined}
              liveElapsedMs={liveElapsedMs}
              lastEntryIdx={lastEntryIdx}
            />
          );
        })}

        {turn.work.warnings.length > 0 && (
          <div className="zf-t3-warnings">
            {turn.work.warnings.map((w, i) => (
              <div key={i} className="zf-t3-warning-item">
                {w}
              </div>
            ))}
          </div>
        )}
      </div>

      {!turn.streaming && (turn.content.trim().length > 0 || turn.interrupted || turn.work.hasWork) && (
        <div className="zf-msg-footer is-assistant">
          {turn.content.trim().length > 0 && (
            <button
              type="button"
              className="zf-msg-footer-btn"
              title="复制回复"
              aria-label="复制回复"
              onClick={handleCopy}
            >
              {copied ? <Check size={13} /> : <Copy size={13} />}
            </button>
          )}
          {!readOnly && turn.id > 0 && onFork && (
            <button
              type="button"
              className="zf-msg-footer-btn"
              title="从此处创建新对话分支"
              aria-label="创建对话分支"
              disabled={forking}
              onClick={() => void handleFork()}
            >
              {forking ? <Loader2 size={13} className="zf-spin-icon" /> : <GitFork size={13} />}
            </button>
          )}
          {!readOnly && turn.id > 0 && onUndo && (
            <button
              type="button"
              className="zf-msg-footer-btn"
              title={
                nextTurnId !== null
                  ? "回退到此回复状态（移除后续对话）"
                  : "撤回本轮对话并放回输入框"
              }
              aria-label="回退对话"
              disabled={undoing}
              onClick={() => void handleUndo()}
            >
              {undoing ? <Loader2 size={13} className="zf-spin-icon" /> : <Undo2 size={13} />}
            </button>
          )}
          <MessageTimestamp iso={turn.created_at} align="left" />
          {turn.interrupted && <span className="zf-t3-interrupted-pill">已打断</span>}
        </div>
      )}
    </div>
  );
});

export const T3MessagesTimeline = memo(function T3MessagesTimeline({
  items,
  liveTurn = null,
  emptyTitle = "开始工作流编排对话",
  readOnly = false,
  workspaceId,
  flowId,
  onEditHumanTurn,
  onForkTurn,
  onUndoAssistantTurn,
  onMessageLinkCopied,
}: Props) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const stickBottomRef = useRef(true);
  const [showScrollBottom, setShowScrollBottom] = useState(false);
  const [previewAtt, setPreviewAtt] = useState<ChatAttachment | null>(null);
  const [highlightedId, setHighlightedId] = useState<number | null>(null);

  const turns = useMemo(() => buildT3TimelineTurns(items, liveTurn), [items, liveTurn]);

  useEffect(() => {
    const focusFromHash = () => {
      if (typeof window === "undefined") return;
      const hash = window.location.hash || "";
      const match = /(?:^#|&)msg=(\d+)(?:&|$)/.exec(hash) || /^#msg-(\d+)$/.exec(hash);
      if (!match) return;
      const targetId = Number(match[1]);
      if (!Number.isFinite(targetId)) return;
      const flowMatch = /(?:^#|&)flow=([^&]+)/.exec(hash);
      if (flowMatch && flowId && decodeURIComponent(flowMatch[1]) !== flowId) return;
      const el = document.getElementById(`msg-${targetId}`);
      if (el) {
        stickBottomRef.current = false;
        el.scrollIntoView({ behavior: "smooth", block: "center" });
        setHighlightedId(targetId);
        window.setTimeout(() => {
          setHighlightedId((cur) => (cur === targetId ? null : cur));
        }, 2200);
      }
    };
    focusFromHash();
    window.addEventListener("hashchange", focusFromHash);
    return () => window.removeEventListener("hashchange", focusFromHash);
  }, [flowId, turns.length]);

  const handleCopyMessageLink = (turnId: number) => {
    const link = buildMessagePermalink(flowId, turnId);
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(link);
    }
    if (typeof window !== "undefined" && window.location.protocol.startsWith("http")) {
      const nextHash = flowId
        ? `#flow=${encodeURIComponent(flowId)}&msg=${turnId}`
        : `#msg=${turnId}`;
      try {
        window.history.replaceState(null, "", nextHash);
      } catch {
        // ignore history error in restricted contexts
      }
    }
    setHighlightedId(turnId);
    window.setTimeout(() => {
      setHighlightedId((cur) => (cur === turnId ? null : cur));
    }, 1800);
    onMessageLinkCopied?.(link);
  };

  const liveTailSig = useMemo(() => {
    if (!liveTurn) return "";
    const last = liveTurn.work_entries[liveTurn.work_entries.length - 1];
    const tailLen =
      last && "content" in last ? last.content.length : liveTurn.content.length;
    return `${liveTurn.work_entries.length}:${tailLen}:${liveTurn.thinking.length}:${liveTurn.content.length}`;
  }, [liveTurn]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el || !stickBottomRef.current) return;
    el.scrollTop = el.scrollHeight;
    setShowScrollBottom(false);
  }, [turns.length, liveTailSig]);

  // 监听滚动视口高度变化（例如下方审批框挂载/展开/收起），若原本贴底则自动滚回底部留出呼吸留白
  useEffect(() => {
    const el = scrollRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      if (stickBottomRef.current) {
        el.scrollTop = el.scrollHeight;
        setShowScrollBottom(false);
      } else {
        const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
        setShowScrollBottom(dist >= 48);
      }
    });
    ro.observe(el);
    return () => {
      ro.disconnect();
    };
  }, [turns.length > 0]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const atBottom = dist < 48;
    stickBottomRef.current = atBottom;
    setShowScrollBottom(!atBottom);
  };

  const scrollToBottom = () => {
    const el = scrollRef.current;
    if (!el) return;
    stickBottomRef.current = true;
    setShowScrollBottom(false);
    el.scrollTop = el.scrollHeight;
  };

  if (turns.length === 0) {
    return (
      <div ref={scrollRef} className="zf-t3-viewport">
        <div className="zf-t3-column">
          <EmptyState icon={<Bot size={18} />} title={emptyTitle} />
        </div>
      </div>
    );
  }

  return (
    <div className="zf-t3-viewport-shell">
      <div ref={scrollRef} className="zf-t3-viewport" onScroll={handleScroll}>
        <div className="zf-t3-column">
          {turns.map((t, idx) => {
            if (t.session_boundary) {
              return (
                <div key={t.key} className="zf-t3-session-divider" role="separator">
                  <span>{t.content || "新会话"}</span>
                </div>
              );
            }
            if (t.role === "human") {
              return (
                <HumanMessageCard
                  key={t.key}
                  turn={t}
                  readOnly={readOnly}
                  workspaceId={workspaceId}
                  flowId={flowId}
                  highlighted={highlightedId === t.id}
                  onEdit={onEditHumanTurn}
                  onCopyLink={handleCopyMessageLink}
                  onPreviewAttachment={setPreviewAtt}
                />
              );
            }
            if (t.role === "tool") {
              return (
                <ToolMessageCard
                  key={t.key}
                  turn={t}
                  highlighted={highlightedId === t.id}
                />
              );
            }
            const nextPersisted = turns.slice(idx + 1).find((x) => x.id > 0);
            let prevHuman: UndoAssistantPayload["prevHumanTurn"] = null;
            for (let j = idx - 1; j >= 0; j--) {
              if (turns[j].role === "human" && turns[j].id > 0) {
                prevHuman = {
                  id: turns[j].id,
                  content: turns[j].content,
                  attachments: turns[j].attachments,
                };
                break;
              }
            }
            return (
              <AssistantMessageCard
                key={t.key}
                turn={t}
                readOnly={readOnly}
                highlighted={highlightedId === t.id}
                nextTurnId={nextPersisted ? nextPersisted.id : null}
                prevHumanTurn={prevHuman}
                onFork={onForkTurn}
                onUndo={onUndoAssistantTurn}
              />
            );
          })}
        </div>
      </div>

      {showScrollBottom && (
        <button
          type="button"
          className="zf-t3-scroll-bottom"
          onClick={scrollToBottom}
        >
          <ChevronDown size={13} />
          <span>滚动到底部</span>
        </button>
      )}

      <ChatAttachmentPreviewModal
        attachment={previewAtt}
        workspaceId={workspaceId}
        flowId={flowId}
        onClose={() => setPreviewAtt(null)}
      />
    </div>
  );
});

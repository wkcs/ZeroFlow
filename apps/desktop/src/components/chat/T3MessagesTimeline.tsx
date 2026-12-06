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
  FileText,
  GitBranch,
  Hammer,
  RotateCcw,
  Search,
  Terminal,
  Wrench,
} from "lucide-react";
import type { TranscriptItemRecord } from "../../types";
import { EmptyState } from "../ui";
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
import type { LiveStreamingTurn, ToolCallItem, WorkEntryItem } from "./chatTypes";

interface Props {
  items: TranscriptItemRecord[];
  liveTurn?: LiveStreamingTurn | null;
  emptyTitle?: string;
  readOnly?: boolean;
  onRevertTurn?: (transcriptItemId: number) => void;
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
  onRevert,
}: {
  turn: T3TimelineTurn;
  readOnly: boolean;
  onRevert?: (id: number) => void;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = () => {
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(turn.content).then(() => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1400);
      });
    }
  };

  return (
    <div className="zf-t3-user-row">
      <div className="zf-t3-user-actions">
        {!readOnly && turn.id > 0 && onRevert && (
          <button
            type="button"
            className="zf-t3-hover-btn"
            title="退回到此消息之前"
            onClick={() => onRevert(turn.id)}
          >
            <RotateCcw size={12} />
            <span>退回</span>
          </button>
        )}
        <button
          type="button"
          className="zf-t3-hover-btn"
          title="复制消息"
          onClick={handleCopy}
        >
          {copied ? <Check size={12} /> : <Copy size={12} />}
        </button>
      </div>

      <div className="zf-t3-user-bubble">
        {turn.attachments.length > 0 && (
          <div className="zf-human-atts">
            {turn.attachments.map((att) => (
              <span key={att.id} className="zf-human-att-chip">
                <FileText size={11} />
                <span>{att.name}</span>
              </span>
            ))}
          </div>
        )}
        <div className="zf-human-text">{turn.content}</div>
        {turn.steered && <span className="zf-t3-steered-tag">已插入当前轮次</span>}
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
}: {
  turn: T3TimelineTurn;
}) {
  const [copied, setCopied] = useState(false);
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

  const lastEntryIdx = turn.work.entries.length - 1;
  const lastSegIdx = segments.length - 1;

  return (
    <div className="zf-t3-assistant-turn">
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

      {!turn.streaming && (turn.content.trim().length > 0 || turn.interrupted) && (
        <div className="zf-t3-prose-wrap">
          <div className="zf-t3-prose-actions">
            {turn.interrupted && <span className="zf-t3-interrupted-pill">已打断</span>}
            {turn.content.trim().length > 0 && (
              <button
                type="button"
                className="zf-t3-hover-btn"
                title="复制回复"
                onClick={handleCopy}
              >
                {copied ? <Check size={12} /> : <Copy size={12} />}
              </button>
            )}
          </div>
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
  onRevertTurn,
}: Props) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const stickBottomRef = useRef(true);
  const [showScrollBottom, setShowScrollBottom] = useState(false);

  const turns = useMemo(() => buildT3TimelineTurns(items, liveTurn), [items, liveTurn]);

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
          {turns.map((t) =>
            t.role === "human" ? (
              <HumanMessageCard
                key={t.key}
                turn={t}
                readOnly={readOnly}
                onRevert={onRevertTurn}
              />
            ) : (
              <AssistantMessageCard key={t.key} turn={t} />
            )
          )}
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
    </div>
  );
});

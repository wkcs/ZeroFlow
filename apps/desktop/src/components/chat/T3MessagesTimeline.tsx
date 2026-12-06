import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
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
  deriveDefaultWorkOpen,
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
  defaultExpanded = false,
}: {
  content: string;
  defaultExpanded?: boolean;
}) {
  const [expanded, setExpanded] = useState(defaultExpanded);
  const preview = useMemo(() => extractThinkingPreview(content), [content]);
  const normalizedMd = useMemo(() => normalizeThinkingMarkdown(content), [content]);

  return (
    <div className="zf-t3-entry">
      <button
        type="button"
        className="zf-t3-entry-row"
        onClick={() => setExpanded((prev) => !prev)}
      >
        <span className="zf-t3-entry-icon">
          <Brain size={13} />
        </span>
        <span className="zf-t3-entry-text">
          {expanded ? "已思考" : preview || "已思考"}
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

function AssistantMessageCard({
  turn,
  isLatestAssistant,
}: {
  turn: T3TimelineTurn;
  isLatestAssistant: boolean;
}) {
  const defaultOpen = deriveDefaultWorkOpen(turn, isLatestAssistant);
  const [workOpen, setWorkOpen] = useState<boolean>(defaultOpen);
  const [copied, setCopied] = useState(false);
  const [nowTick, setNowTick] = useState<number>(() => Date.now());
  const prevStreamingRef = useRef<boolean>(turn.streaming);
  const workListRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (prevStreamingRef.current && !turn.streaming) {
      setWorkOpen(turn.interrupted && isLatestAssistant);
    }
    prevStreamingRef.current = turn.streaming;
  }, [turn.streaming, turn.interrupted, isLatestAssistant]);

  useEffect(() => {
    if (!turn.streaming) return;
    const timer = window.setInterval(() => setNowTick(Date.now()), 500);
    return () => window.clearInterval(timer);
  }, [turn.streaming]);

  // Keep latest streaming tool/thinking visible inside internal work scroll pane
  useEffect(() => {
    if (turn.streaming && workOpen && workListRef.current) {
      workListRef.current.scrollTop = workListRef.current.scrollHeight;
    }
  }, [turn.streaming, workOpen, turn.work.entries.length]);

  const elapsedMs =
    turn.streaming && turn.startedAt ? Math.max(0, nowTick - turn.startedAt) : turn.duration_ms;
  const durLabel = formatWorkDurationZh(elapsedMs);
  const headerLabel = turn.streaming
    ? `正在工作${durLabel ? ` ${durLabel}` : ""}`
    : turn.interrupted
    ? `已打断${durLabel ? ` · 工作了 ${durLabel}` : ""}`
    : durLabel
    ? `工作了 ${durLabel}`
    : "已思考过程";

  const summaryText = useMemo(() => formatWorkSummaryZh(turn.work.entries), [turn.work.entries]);

  const handleCopy = () => {
    if (typeof navigator !== "undefined" && navigator.clipboard && turn.content) {
      void navigator.clipboard.writeText(turn.content).then(() => {
        setCopied(true);
        setTimeout(() => setCopied(false), 1400);
      });
    }
  };

  return (
    <div className="zf-t3-assistant-turn">
      {(turn.work.hasWork || turn.streaming) && (
        <div className="zf-t3-work-section">
          <button
            type="button"
            className="zf-t3-work-toggle"
            onClick={() => setWorkOpen((prev) => !prev)}
          >
            {turn.streaming && (
              <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
            )}
            <span>{headerLabel}</span>
            {workOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>

          {workOpen && (
            <>
              <div className="zf-t3-work-divider" />
              <div ref={workListRef} className="zf-t3-work-stream">
                {turn.streaming && !turn.work.hasWork ? (
                  <div className="zf-t3-entry-row">
                    <span className="zf-t3-entry-icon">
                      <Hammer size={13} />
                    </span>
                    <span className="zf-t3-entry-text">
                      {turn.statusText || "正在准备执行上下文..."}
                    </span>
                  </div>
                ) : (
                  <div className="zf-t3-entry-summary">
                    <span className="zf-t3-entry-icon">
                      <Hammer size={13} />
                    </span>
                    <span>{summaryText}</span>
                  </div>
                )}

                {turn.work.entries.map((entry, idx) => {
                  if (entry.kind === "thinking") {
                    const isLastThinkingInLive =
                      turn.streaming && idx === turn.work.entries.length - 1;
                    return (
                      <ThinkingTimelineRow
                        key={entry.id}
                        content={entry.content}
                        defaultExpanded={isLastThinkingInLive}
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
              {turn.content.trim().length > 0 && <div className="zf-t3-work-divider" />}
            </>
          )}
        </div>
      )}

      {turn.content.trim().length > 0 && (
        <div className="zf-t3-prose-wrap">
          <div className="zf-assistant-body zf-t3-prose">
            <MarkdownContent content={turn.content} />
          </div>
          {!turn.streaming && (
            <div className="zf-t3-prose-actions">
              {turn.interrupted && <span className="zf-t3-interrupted-pill">已打断</span>}
              <button
                type="button"
                className="zf-t3-hover-btn"
                title="复制回复"
                onClick={handleCopy}
              >
                {copied ? <Check size={12} /> : <Copy size={12} />}
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function T3MessagesTimeline({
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

  const lastAssistantIdx = useMemo(() => {
    for (let i = turns.length - 1; i >= 0; i--) {
      if (turns[i].role === "assistant") return i;
    }
    return -1;
  }, [turns]);

  useEffect(() => {
    const el = scrollRef.current;
    if (!el || !stickBottomRef.current) return;
    el.scrollTop = el.scrollHeight;
    setShowScrollBottom(false);
  }, [
    turns.length,
    liveTurn?.content,
    liveTurn?.thinking,
    liveTurn?.work_entries.length,
  ]);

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
    el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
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
          {turns.map((t, idx) =>
            t.role === "human" ? (
              <HumanMessageCard
                key={t.key}
                turn={t}
                readOnly={readOnly}
                onRevert={onRevertTurn}
              />
            ) : (
              <AssistantMessageCard
                key={t.key}
                turn={t}
                isLatestAssistant={idx === lastAssistantIdx}
              />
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
}

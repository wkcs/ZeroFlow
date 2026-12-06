import { useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Brain,
  Check,
  ChevronRight,
  Copy,
  FileCode2,
  FilePenLine,
  GitBranch,
  Search,
  Terminal,
} from "lucide-react";
import type { TranscriptItemRecord } from "../../types";
import { Badge, EmptyState } from "../ui";
import { HumanMessageAttachments } from "./ChatAttachmentChips";
import { ChatAttachmentPreviewModal } from "./ChatAttachmentPreviewModal";
import { MarkdownContent } from "./MarkdownContent";
import {
  groupTranscriptItems,
  type ChatAttachment,
  type LiveStreamingTurn,
  type ToolCallItem,
  type ToolKind,
} from "./chatTypes";

function ToolIcon({ kind }: { kind: ToolKind }) {
  switch (kind) {
    case "read":
      return <FileCode2 size={13} />;
    case "edit":
      return <FilePenLine size={13} />;
    case "search":
      return <Search size={13} />;
    case "dispatch":
      return <GitBranch size={13} />;
    case "command":
    default:
      return <Terminal size={13} />;
  }
}

export function ToolCallRow({ tool }: { tool: ToolCallItem }) {
  const [expanded, setExpanded] = useState(false);
  const hasOutput = Boolean(tool.output && tool.output.trim());

  return (
    <div className={`zf-tool-row is-${tool.status}`}>
      <button
        type="button"
        className="zf-tool-row-head"
        disabled={!hasOutput}
        onClick={() => hasOutput && setExpanded((prev) => !prev)}
      >
        <span className="zf-tool-row-left">
          <span className="zf-tool-status-icon">
            {tool.status === "running" ? (
              <span className="zf-spinner" aria-hidden="true" />
            ) : tool.status === "error" ? (
              <AlertCircle size={12} style={{ color: "var(--zf-err)" }} />
            ) : (
              <Check size={12} style={{ color: "var(--zf-ok)" }} />
            )}
          </span>
          <span className="zf-tool-kind-icon">
            <ToolIcon kind={tool.kind} />
          </span>
          <span className="zf-tool-title">{tool.title}</span>
          {tool.target && <code className="zf-tool-target">{tool.target}</code>}
          {tool.diff_stat && <span className="zf-tool-diff-stat">{tool.diff_stat}</span>}
        </span>

        <span className="zf-tool-row-right">
          {typeof tool.duration_ms === "number" && (
            <span className="zf-tool-dur zf-tabular">
              {tool.duration_ms >= 1000
                ? `${(tool.duration_ms / 1000).toFixed(1)}s`
                : `${tool.duration_ms}ms`}
            </span>
          )}
          {hasOutput && (
            <ChevronRight
              size={13}
              className={`zf-chevron ${expanded ? "is-open" : ""}`}
            />
          )}
        </span>
      </button>

      {expanded && tool.output && (
        <pre className="zf-tool-output">{tool.output}</pre>
      )}
    </div>
  );
}

function ThinkingRow({
  duration_s,
  content,
  streaming = false,
}: {
  duration_s?: number;
  content: string;
  streaming?: boolean;
}) {
  const [open, setOpen] = useState(streaming);

  useEffect(() => {
    if (streaming) setOpen(true);
  }, [streaming]);

  return (
    <div className="zf-thinking-block">
      <button
        type="button"
        className="zf-thinking-toggle"
        onClick={() => setOpen((prev) => !prev)}
      >
        {streaming ? (
          <span className="zf-spinner" aria-hidden="true" />
        ) : (
          <Brain size={13} />
        )}
        <span>
          {streaming
            ? "思考中..."
            : duration_s
              ? `已思考 ${duration_s.toFixed(1)}s`
              : "思考过程"}
        </span>
        <ChevronRight size={13} className={`zf-chevron ${open ? "is-open" : ""}`} />
      </button>
      {open && (
        <div className="zf-thinking-body">
          <MarkdownContent content={content} compact />
        </div>
      )}
    </div>
  );
}

function CopyTurnButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      className="zf-turn-action"
      title="复制回复"
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(text);
          setCopied(true);
          window.setTimeout(() => setCopied(false), 1400);
        } catch {
          // ignore
        }
      }}
    >
      {copied ? <Check size={12} /> : <Copy size={12} />}
      <span>{copied ? "已复制" : "复制"}</span>
    </button>
  );
}

export function CodexChatTimeline({
  items,
  liveTurn = null,
  emptyTitle = "输入指令或 / 命令开始对话",
  workspaceId,
  flowId,
}: {
  items: TranscriptItemRecord[];
  liveTurn?: LiveStreamingTurn | null;
  emptyTitle?: string;
  workspaceId?: string;
  flowId?: string;
}) {
  const streamRef = useRef<HTMLDivElement | null>(null);
  const bottomRef = useRef<HTMLDivElement | null>(null);
  const [previewAtt, setPreviewAtt] = useState<ChatAttachment | null>(null);

  useEffect(() => {
    const el = streamRef.current;
    if (!el) return;
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
    if (distance < 120 || liveTurn) {
      bottomRef.current?.scrollIntoView({ behavior: "auto", block: "end" });
    }
  }, [
    items.length,
    liveTurn?.startedAt,
    liveTurn?.content.length,
    liveTurn?.thinking.length,
    liveTurn?.tool_calls.length,
    liveTurn?.statusText,
    liveTurn?.warnings.length,
  ]);

  const turns = useMemo(() => groupTranscriptItems(items), [items]);

  if (turns.length === 0 && !liveTurn) {
    return (
      <div className="zf-codex-stream" style={{ justifyContent: "center" }}>
        <EmptyState title={emptyTitle} />
      </div>
    );
  }

  const thinkingDuration =
    liveTurn?.thinkingStartedAt != null
      ? Math.max(
          0.1,
          ((liveTurn.thinkingDoneAt ?? Date.now()) - liveTurn.thinkingStartedAt) / 1000
        )
      : undefined;

  const hasLiveBody = Boolean(
    liveTurn &&
      (liveTurn.thinking || liveTurn.tool_calls.length > 0 || liveTurn.content)
  );

  return (
    <div ref={streamRef} className="zf-codex-stream">
      {turns.map((turn) => {

        if (turn.role === "human") {
          return (
            <div key={turn.id} className="zf-turn-human">
              <div className="zf-t3-user-stack">
                {turn.attachments.length > 0 && (
                  <HumanMessageAttachments
                    attachments={turn.attachments}
                    workspaceId={workspaceId}
                    flowId={flowId}
                    onPreview={setPreviewAtt}
                  />
                )}
                {(turn.slash_command || turn.content.trim().length > 0) && (
                  <div className="zf-turn-human-bubble">
                    {turn.slash_command && (
                      <div className="zf-turn-attachments">
                        <Badge variant="accent" mono>
                          {turn.slash_command}
                        </Badge>
                      </div>
                    )}
                    {turn.content.trim().length > 0 && (
                      <div className="zf-turn-human-text">{turn.content}</div>
                    )}
                  </div>
                )}
              </div>
            </div>
          );
        }

        return (
          <div key={turn.id} className="zf-turn-assistant">
            {turn.thinking && (
              <ThinkingRow
                duration_s={turn.thinking.duration_s}
                content={turn.thinking.content}
              />
            )}

            {turn.tool_calls.length > 0 && (
              <div className="zf-tool-rail">
                {turn.tool_calls.map((tc) => (
                  <ToolCallRow key={tc.id} tool={tc} />
                ))}
              </div>
            )}

            {turn.content && <MarkdownContent content={turn.content} />}

            {turn.content && (
              <div className="zf-turn-footer" style={{ justifyContent: "flex-end" }}>
                <CopyTurnButton text={turn.content} />
              </div>
            )}
          </div>
        );
      })}

      {liveTurn && (
        <div className="zf-turn-assistant">
          {liveTurn.thinking && (
            <ThinkingRow
              streaming={!liveTurn.thinkingDoneAt && !liveTurn.content}
              duration_s={thinkingDuration}
              content={liveTurn.thinking}
            />
          )}

          {liveTurn.tool_calls.length > 0 && (
            <div className="zf-tool-rail">
              {liveTurn.tool_calls.map((tc) => (
                <ToolCallRow key={tc.id} tool={tc} />
              ))}
            </div>
          )}

          {liveTurn.content && <MarkdownContent content={liveTurn.content} />}

          {!hasLiveBody ? (
            <div
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: 8,
                fontSize: "var(--zf-text-xs)",
                color: "var(--zf-text-muted)",
              }}
            >
              <span className="zf-spinner" aria-hidden="true" />
              <span>{liveTurn.statusText || "思考中..."}</span>
            </div>
          ) : (
            <>
              {liveTurn.warnings.length > 0 && (
                <div
                  style={{
                    fontSize: "var(--zf-text-2xs)",
                    color: "var(--zf-warn)",
                  }}
                >
                  {liveTurn.warnings[liveTurn.warnings.length - 1]}
                </div>
              )}
              <div
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 6,
                  fontSize: "var(--zf-text-2xs)",
                  color: "var(--zf-text-faint)",
                }}
              >
                <span className="zf-spinner" aria-hidden="true" />
                <span>生成中...</span>
              </div>
            </>
          )}
        </div>
      )}

      <div ref={bottomRef} />
      <ChatAttachmentPreviewModal
        attachment={previewAtt}
        workspaceId={workspaceId}
        flowId={flowId}
        onClose={() => setPreviewAtt(null)}
      />
    </div>
  );
}

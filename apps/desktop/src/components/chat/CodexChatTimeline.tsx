import { useEffect, useRef, useState } from "react";
import {
  AlertCircle,
  Brain,
  Check,
  ChevronRight,
  Copy,
  FileCode2,
  FilePenLine,
  FileText,
  GitBranch,
  Loader2,
  Search,
  Terminal,
} from "lucide-react";
import type { TranscriptItemRecord } from "../../types";
import { Badge, EmptyState } from "../ui";
import { MarkdownContent } from "./MarkdownContent";
import { parseTranscriptItem, type ToolCallItem, type ToolKind } from "./chatTypes";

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
              <Loader2 size={12} className="zf-spin" />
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
}: {
  duration_s?: number;
  content: string;
}) {
  const [open, setOpen] = useState(false);

  return (
    <div className="zf-thinking-block">
      <button
        type="button"
        className="zf-thinking-toggle"
        onClick={() => setOpen((prev) => !prev)}
      >
        <Brain size={13} />
        <span>{duration_s ? `已思考 ${duration_s.toFixed(1)}s` : "思考过程"}</span>
        <ChevronRight size={13} className={`zf-chevron ${open ? "is-open" : ""}`} />
      </button>
      {open && <div className="zf-thinking-body">{content}</div>}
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
  emptyTitle = "输入指令或 / 命令开始对话",
}: {
  items: TranscriptItemRecord[];
  emptyTitle?: string;
}) {
  const bottomRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    bottomRef.current?.scrollIntoView({ behavior: "smooth", block: "end" });
  }, [items.length]);

  if (items.length === 0) {
    return (
      <div className="zf-codex-stream" style={{ justifyContent: "center" }}>
        <EmptyState title={emptyTitle} />
      </div>
    );
  }

  return (
    <div className="zf-codex-stream">
      {items.map((raw) => {
        const turn = parseTranscriptItem(raw);

        if (turn.role === "human") {
          return (
            <div key={turn.id} className="zf-turn-human">
              <div className="zf-turn-human-bubble">
                {(turn.slash_command || turn.attachments.length > 0) && (
                  <div className="zf-turn-attachments">
                    {turn.slash_command && (
                      <Badge variant="accent" mono>
                        {turn.slash_command}
                      </Badge>
                    )}
                    {turn.attachments.map((att) => (
                      <span key={att.id} className="zf-att-pill">
                        <FileText size={11} />
                        <span>{att.name}</span>
                      </span>
                    ))}
                  </div>
                )}
                <div className="zf-turn-human-text">{turn.content}</div>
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

            <div className="zf-turn-footer">
              <span className="zf-mono" style={{ color: "var(--zf-text-faint)" }}>
                {turn.model_id ?? turn.runtime_id ?? "orchestrator"}
              </span>
              {turn.content && <CopyTurnButton text={turn.content} />}
            </div>
          </div>
        );
      })}
      <div ref={bottomRef} />
    </div>
  );
}

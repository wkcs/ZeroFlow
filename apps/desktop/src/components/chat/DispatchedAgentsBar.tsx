import { useState } from "react";
import {
  AlertTriangle,
  Bot,
  CheckCircle2,
  ChevronDown,
  ChevronUp,
  Clock,
  GitBranch,
  PauseCircle,
  Send,
  Square,
  XCircle,
} from "lucide-react";
import type { AgentSessionRecord } from "../../types";
import { useImeCompositionGuard } from "../../utils/ime";
import { resolveRuntimeDisplayName } from "../../utils/runtimeDisplay";
import { RuntimeBrandIcon } from "../ui";

interface Props {
  sessions: AgentSessionRecord[];
  selectedNodeKey: string | null;
  onSelectSession: (session: AgentSessionRecord) => void;
  onInterruptNode?: (nodeKey: string) => Promise<void> | void;
  onSendMessage?: (runId: string, message: string) => Promise<void> | void;
}

function isRunningStatus(status: string): boolean {
  return status === "running" || status === "dispatched";
}

function isStoppableStatus(status: string): boolean {
  return status === "running" || status === "dispatched" || status === "waiting_children";
}

function sessionStatusLabel(status: string): string {
  switch (status) {
    case "running":
    case "dispatched":
      return "运行中";
    case "waiting_children":
      return "等待子节点完成";
    case "waiting_approval":
      return "等待审批";
    case "stalled":
      return "停滞待处理";
    case "completed":
      return "已完成";
    case "failed":
      return "错误中止";
    case "interrupted":
      return "已停止";
    case "cancelled":
      return "已取消";
    case "idle":
      return "空闲";
    default:
      return status;
  }
}

function shortId(id: string | null | undefined, max = 12): string {
  if (!id) return "-";
  return id.length > max ? `${id.slice(0, max)}…` : id;
}

function dispatcherLabel(s: AgentSessionRecord): string {
  const by = s.dispatched_by_node_key;
  if (!by || by === "_orchestrator") return "总编排";
  if (by === "human") return "人工";
  return by;
}

export function DispatchedAgentsBar({
  sessions,
  selectedNodeKey,
  onSelectSession,
  onInterruptNode,
  onSendMessage,
}: Props) {
  const [collapsed, setCollapsed] = useState(false);
  const [replyRunId, setReplyRunId] = useState<string | null>(null);
  const [replyText, setReplyText] = useState("");
  const [sending, setSending] = useState(false);
  const ime = useImeCompositionGuard();

  const dispatched = sessions.filter((s) => s.node_key !== "_orchestrator");
  if (dispatched.length === 0) return null;

  const runningCount = dispatched.filter((s) => isRunningStatus(s.status)).length;
  const waitingChildrenCount = dispatched.filter((s) => s.status === "waiting_children").length;
  const waitingCount = dispatched.filter((s) => s.status === "waiting_approval").length;
  const stalledCount = dispatched.filter((s) => s.status === "stalled").length;

  const handleSendQuick = async () => {
    const trimmed = replyText.trim();
    if (!replyRunId || !trimmed || !onSendMessage || sending) return;
    setSending(true);
    try {
      await onSendMessage(replyRunId, trimmed);
      setReplyText("");
      setReplyRunId(null);
    } finally {
      setSending(false);
    }
  };

  return (
    <div className="zf-dispatched-tray" aria-label="已派发 Agent 列表">
      <div className="zf-dispatched-tray-head">
        <button
          type="button"
          className="zf-dispatched-tray-toggle"
          onClick={() => setCollapsed((c) => !c)}
        >
          <Bot size={13} />
          <span className="zf-dispatched-tray-title">已派发 Agent</span>
          <span className="zf-dispatched-count zf-tabular">{dispatched.length}</span>
          {runningCount > 0 && (
            <span className="zf-dispatched-pill-stat is-running">
              <span className="zf-spinner zf-spinner-sm" />
              运行中 {runningCount}
            </span>
          )}
          {waitingChildrenCount > 0 && (
            <span className="zf-dispatched-pill-stat is-waiting-children">
              <GitBranch size={11} />
              等子节点 {waitingChildrenCount}
            </span>
          )}
          {waitingCount > 0 && (
            <span className="zf-dispatched-pill-stat is-waiting">
              <Clock size={11} />
              待审批 {waitingCount}
            </span>
          )}
          {stalledCount > 0 && (
            <span className="zf-dispatched-pill-stat is-waiting">
              <AlertTriangle size={11} />
              停滞 {stalledCount}
            </span>
          )}
          <span className="zf-dispatched-chevron">
            {collapsed ? <ChevronUp size={13} /> : <ChevronDown size={13} />}
          </span>
        </button>
      </div>

      {!collapsed && (
        <div className="zf-dispatched-list">
          {dispatched.map((s) => {
            const running = isRunningStatus(s.status);
            const stoppable = isStoppableStatus(s.status);
            const selected = selectedNodeKey === s.node_key;
            const tooltip = [
              `节点: ${s.node_key} (${s.title})`,
              `ZeroFlow Run ID: ${s.run_id}`,
              `Runtime 会话 ID: ${s.vendor_session_id ?? "绑定中"}`,
              `派发者: ${dispatcherLabel(s)}${s.dispatched_by_run_id ? ` (${s.dispatched_by_run_id})` : ""}`,
              `状态: ${sessionStatusLabel(s.status)} (${s.status})`,
            ].join("\n");

            return (
              <div
                key={s.run_id}
                className={`zf-dispatched-chip ${selected ? "is-selected" : ""} is-status-${s.status}`}
                title={tooltip}
              >
                <button
                  type="button"
                  className="zf-dispatched-chip-main"
                  onClick={() => onSelectSession(s)}
                >
                  <span className="zf-dispatched-chip-icon">
                    {running ? (
                      <span className="zf-spinner zf-spinner-sm" />
                    ) : s.status === "waiting_children" ? (
                      <Clock size={12} className="zf-icon-info" />
                    ) : s.status === "completed" ? (
                      <CheckCircle2 size={12} className="zf-icon-ok" />
                    ) : s.status === "failed" ? (
                      <XCircle size={12} className="zf-icon-err" />
                    ) : s.status === "stalled" ? (
                      <AlertTriangle size={12} className="zf-icon-warn" />
                    ) : s.status === "waiting_approval" ? (
                      <Clock size={12} className="zf-icon-warn" />
                    ) : (
                      <PauseCircle size={12} className="zf-icon-muted" />
                    )}
                  </span>

                  <span className="zf-dispatched-chip-name">
                    {s.role === "sub_orchestrator" && (
                      <GitBranch size={11} style={{ marginRight: 3, opacity: 0.75 }} />
                    )}
                    {s.title || s.node_key}
                  </span>

                  <code className="zf-dispatched-chip-id">{shortId(s.run_id, 12)}</code>

                  <span
                    className="zf-dispatched-chip-meta"
                    title={s.runtime_id}
                    style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
                  >
                    <RuntimeBrandIcon runtimeId={s.runtime_id} size={11} />
                    <span>
                      {resolveRuntimeDisplayName(undefined, s.runtime_id)} · {dispatcherLabel(s)}
                    </span>
                  </span>
                </button>

                <div className="zf-dispatched-chip-actions">
                  {onSendMessage && (
                    <button
                      type="button"
                      className="zf-dispatched-chip-act"
                      title={`向会话 ${s.run_id} 发送消息`}
                      onClick={(e) => {
                        e.stopPropagation();
                        setReplyRunId((cur) => (cur === s.run_id ? null : s.run_id));
                      }}
                    >
                      <Send size={11} />
                    </button>
                  )}
                  {stoppable && onInterruptNode && (
                    <button
                      type="button"
                      className="zf-dispatched-chip-act is-danger"
                      title={`中止 ${s.node_key}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        void onInterruptNode(s.node_key);
                      }}
                    >
                      <Square size={10} />
                    </button>
                  )}
                </div>
              </div>
            );
          })}
        </div>
      )}

      {!collapsed && replyRunId && onSendMessage && (
        <div className="zf-dispatched-quick-send">
          <code className="zf-dispatched-quick-target">→ {replyRunId}</code>
          <input
            type="text"
            className="zf-dispatched-quick-input"
            placeholder="输入消息，回车发送"
            value={replyText}
            onChange={(e) => setReplyText(e.target.value)}
            onCompositionStart={ime.onCompositionStart}
            onCompositionEnd={ime.onCompositionEnd}
            onKeyDown={(e) => {
              if (ime.isImeEvent(e)) return;
              if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void handleSendQuick();
              } else if (e.key === "Escape") {
                setReplyRunId(null);
              }
            }}
            disabled={sending}
            autoFocus
          />
          <button
            type="button"
            className="zf-dispatched-quick-btn"
            disabled={sending || !replyText.trim()}
            onClick={() => void handleSendQuick()}
          >
            发送
          </button>
        </div>
      )}
    </div>
  );
}

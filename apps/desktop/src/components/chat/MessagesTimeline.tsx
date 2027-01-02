import {
  createContext,
  memo,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertTriangle,
  ArrowRight,
  Bell,
  Bot,
  Brain,
  Check,
  ChevronDown,
  ChevronRight,
  ChevronUp,
  Copy,
  Eye,
  FilePenLine,
  GitBranch,
  GitFork,
  Hammer,
  Link2,
  Loader2,
  Pencil,
  ScrollText,
  Search,
  Terminal,
  Undo2,
  Wrench,
} from "lucide-react";
import { useI18n } from "../../i18n";
import { formatShortcut, matchesShortcut } from "../../platform";
import {
  isElementNearBottom,
  selectThinkingRenderMode,
  STREAM_THINKING_THROTTLE_MS,
  useThrottledValue,
} from "../../utils/thinkingRender";
import {
  LOCAL_HOST_ID,
  type HostId,
  type RuntimeSwitchMeta,
  type RuntimeView,
  type SubagentRunRecord,
  type TranscriptItemRecord,
} from "../../types";
import { resolveRuntimeDisplayName } from "../../utils/runtimeDisplay";
import { Card, EmptyState, RuntimeBrandIcon } from "../ui";
import { HumanMessageAttachments } from "./ChatAttachmentChips";
import { ChatAttachmentPreviewModal } from "./ChatAttachmentPreviewModal";
import { parseEditToolContent } from "./editToolDiff";
import { DiffStatBadge, EditToolDiffPanel } from "./EditToolDiffView";
import { MarkdownContent } from "./MarkdownContent";
import {
  mergeSubagentWorkEntry,
  SubagentRunGroup,
  subagentRecordToDisplay,
} from "./SubagentRunGroup";
import { ToolDetailView } from "./ToolDetailView";
import { DispatchPromptCardBody, PromptTracePanel } from "./PromptTracePanel";
import {
  findAdjacentDialogTurns,
  findLatestSessionBoundaryIndex,
  resolveTimelineTurnActions,
} from "./runtimeV3Capabilities";
import {
  buildTimelineTurns,
  extractThinkingPreview,
  formatActionRow,
  formatWorkDurationZh,
  formatWorkSummaryZh,
  normalizeThinkingMarkdown,
  type ActionIconKind,
  type TimelineTurn,
} from "./timelineLogic";
import type {
  ChatAttachment,
  LiveStreamingTurn,
  PromptTrace,
  ToolCallItem,
  WorkEntryItem,
} from "./chatTypes";

const RUNTIME_SWITCH_REASON_LABEL: Record<string, string> = {
  manual_switch: "手动切换运行时",
  node_config_changed: "节点配置变更",
  fallback_retry: "容错链路自动降级",
  native_resume_failed: "原生会话已失效，自动降级重建",
  legacy_session_migrated: "历史会话安全迁移",
};

function formatRuntimeSwitchReason(reason: string): string {
  return RUNTIME_SWITCH_REASON_LABEL[reason] ?? "切换运行时";
}

/** 生成跨运行时切换分割线的精炼语义标签（保持克制、数字等宽） */
function formatRuntimeSwitchSummary(sw: RuntimeSwitchMeta): string | null {
  const mode = sw.handoff_mode;
  const carried = typeof sw.turns_carried === "number" ? sw.turns_carried : 0;
  const tools = typeof sw.tool_evidence_count === "number" ? sw.tool_evidence_count : 0;
  const stale = typeof sw.stale_files_count === "number" ? sw.stale_files_count : 0;

  if (mode === "delta_resume") {
    const parts = [`已恢复原会话 · 同步缺席 ${carried} 轮`];
    if (stale > 0) parts.push(`${stale} 处文件变更`);
    return parts.join(" · ");
  }
  if (mode === "briefing") {
    const parts = ["简报交接"];
    if (carried > 0) parts.push(`提炼自 ${carried} 轮`);
    if (tools > 0) parts.push(`${tools} 项工具`);
    if (sw.snapshot_path) parts.push("含快照");
    return parts.join(" · ");
  }
  if (mode === "fresh_empty") {
    return "全新上下文";
  }
  if (mode === "native_resume_fallback") {
    if (carried > 0) return `原会话已失效，已重建并承接 ${carried} 轮`;
    return "原会话已失效，已重建";
  }
  if (mode === "fresh_full" && sw.carried_context) {
    const parts = carried > 0 ? [`已承接 ${carried} 轮`] : ["已承接历史上下文"];
    if (tools > 0) parts.push(`${tools} 项工具`);
    if (sw.snapshot_path) parts.push("含快照");
    return parts.join(" · ");
  }
  return null;
}

/** 渲染跨运行时切换或原生会话降级重建的时间线分割线（支持点击展开查看交接摘要） */
function RuntimeSwitchDivider({
  sw,
  runtimeConfigs,
}: {
  sw: RuntimeSwitchMeta;
  runtimeConfigs?: RuntimeView[];
}) {
  // Hooks 必须始终声明在组件顶层
  const [expanded, setExpanded] = useState(false);
  const [copied, setCopied] = useState(false);

  const reasonLabel = formatRuntimeSwitchReason(sw.reason);
  const isSameRuntimeRebuild =
    sw.from_runtime === sw.to_runtime && sw.reason === "native_resume_failed";

  const fromRuntimeLabel = resolveRuntimeDisplayName(runtimeConfigs, sw.from_runtime);
  const toRuntimeLabel = resolveRuntimeDisplayName(runtimeConfigs, sw.to_runtime);
  const summaryText = formatRuntimeSwitchSummary(sw);
  const previewText = sw.handoff_preview?.trim() || "";
  const canExpand = Boolean(previewText || sw.snapshot_path);

  const handleCopyPreview = useCallback(() => {
    const textToCopy = [
      previewText,
      sw.snapshot_path ? `\n快照路径：${sw.snapshot_path}` : "",
    ]
      .filter(Boolean)
      .join("\n");
    if (!textToCopy) return;
    navigator.clipboard?.writeText(textToCopy).then(
      () => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      },
      () => {},
    );
  }, [previewText, sw.snapshot_path]);

  return (
    <div className="zf-tl-runtime-switch-wrap">
      <div
        className="zf-tl-runtime-switch-divider"
        role="separator"
        title={reasonLabel}
      >
        <div className="zf-tl-runtime-switch-pill">
          {isSameRuntimeRebuild ? (
            <>
              <span
                className="zf-tl-runtime-switch-ep"
                title={
                  toRuntimeLabel !== sw.to_runtime
                    ? `${toRuntimeLabel} (${sw.to_runtime})`
                    : sw.to_runtime
                }
              >
                <RuntimeBrandIcon runtimeId={sw.to_runtime} size={12} />
                <span className="zf-tl-runtime-switch-rt">{toRuntimeLabel}</span>
              </span>
              <span className="zf-tl-runtime-switch-sep" aria-hidden="true">·</span>
              <span className="zf-tl-runtime-switch-note zf-tabular">
                {summaryText ?? "原会话已失效，已自动携带历史上下文重建"}
              </span>
            </>
          ) : (
            <>
              <span className="zf-tl-runtime-switch-ep">
                <RuntimeBrandIcon runtimeId={sw.from_runtime} size={12} />
                <span
                  className="zf-tl-runtime-switch-rt"
                  title={
                    fromRuntimeLabel !== sw.from_runtime
                      ? `${fromRuntimeLabel} (${sw.from_runtime})`
                      : sw.from_runtime
                  }
                >
                  {fromRuntimeLabel}
                </span>
              </span>
              <ArrowRight
                size={11}
                strokeWidth={1.5}
                className="zf-tl-runtime-switch-arrow"
                aria-hidden="true"
              />
              <span className="zf-tl-runtime-switch-ep">
                <RuntimeBrandIcon runtimeId={sw.to_runtime} size={12} />
                <span
                  className="zf-tl-runtime-switch-rt"
                  title={
                    toRuntimeLabel !== sw.to_runtime
                      ? `${toRuntimeLabel} (${sw.to_runtime})`
                      : sw.to_runtime
                  }
                >
                  {toRuntimeLabel}
                </span>
              </span>
              {summaryText && (
                <>
                  <span className="zf-tl-runtime-switch-sep" aria-hidden="true">·</span>
                  <span className="zf-tl-runtime-switch-meta zf-tabular">
                    {summaryText}
                  </span>
                </>
              )}
            </>
          )}
          {canExpand && (
            <button
              type="button"
              className="zf-tl-runtime-switch-toggle"
              onClick={() => setExpanded((prev) => !prev)}
              title={expanded ? "收起交接摘要" : "查看交接摘要"}
              aria-label={expanded ? "收起交接摘要" : "查看交接摘要"}
              aria-expanded={expanded}
            >
              {expanded ? (
                <ChevronUp size={12} strokeWidth={1.5} />
              ) : (
                <ChevronDown size={12} strokeWidth={1.5} />
              )}
            </button>
          )}
        </div>
      </div>

      {expanded && canExpand && (
        <div className="zf-tl-runtime-switch-preview">
          <div className="zf-tl-runtime-switch-preview-head">
            <span className="zf-tl-runtime-switch-preview-title">
              本次交接摘要（{reasonLabel}）
            </span>
            <button
              type="button"
              className="zf-tl-runtime-switch-copy"
              onClick={handleCopyPreview}
              title={copied ? "已复制交接摘要" : "复制交接摘要"}
              aria-label={copied ? "已复制交接摘要" : "复制交接摘要"}
            >
              {copied ? (
                <Check size={12} strokeWidth={1.5} />
              ) : (
                <Copy size={12} strokeWidth={1.5} />
              )}
              <span>{copied ? "已复制" : "复制"}</span>
            </button>
          </div>
          {sw.snapshot_path && (
            <div className="zf-tl-runtime-switch-snapshot" title={sw.snapshot_path}>
              完整快照：{sw.snapshot_path}
            </div>
          )}
          {previewText && (
            <pre className="zf-tl-runtime-switch-body">{previewText}</pre>
          )}
        </div>
      )}
    </div>
  );
}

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
  /** 所属主机 ID（默认 `"local"`，用于附件预览隔离跨机请求） */
  hostId?: HostId;
  workspaceId?: string;
  flowId?: string;
  /** 运行时配置列表，用于将时间线中的 runtime_id / model_id 映射为友好展示名称 */
  runtimeConfigs?: RuntimeView[];
  /** 会话级原生子代理运行记录（按 `subagent_id` 索引，用于实时状态融合与未落盘分组展示） */
  nativeSubagentRuns?: Record<string, SubagentRunRecord>;
  onInspectSubagent?: (subagentId: string) => void;
  onStopSubagent?: (subagentId: string) => Promise<void> | void;
  onEditHumanTurn?: (
    transcriptItemId: number,
    newText: string,
    attachments: ChatAttachment[]
  ) => Promise<boolean | void> | boolean | void;
  onForkTurn?: (transcriptItemId: number) => Promise<void> | void;
  onUndoAssistantTurn?: (payload: UndoAssistantPayload) => Promise<void> | void;
  /** Phase 3A：原生检查点映射（传入后对每轮回退/编辑/分叉做逐条锚点门控） */
  checkpointByTranscriptId?: Record<string, string> | null;
  /** Phase 3A：当前会话是否已建立原生厂商会话 */
  hasNativeSession?: boolean;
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

function ActionIcon({ kind, status }: { kind: ActionIconKind; status?: string }) {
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

/** 在工具/思考/步骤块展开或折叠前通知时间线解除贴底并锚定触发按钮位置，避免内容向上顶飞 */
const TimelineDisclosureContext = createContext<((triggerEl: HTMLElement | null) => void) | null>(
  null
);

function ThinkingTimelineRow({
  content,
  isActiveStreaming = false,
}: {
  content: string;
  isActiveStreaming?: boolean;
}) {
  const { t } = useI18n();
  const onBeforeToggle = useContext(TimelineDisclosureContext);
  const [expanded, setExpanded] = useState(isActiveStreaming);
  const [unbounded, setUnbounded] = useState(false);
  const [isOverflowing, setIsOverflowing] = useState(false);
  const userToggledRef = useRef(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const nearBottomRef = useRef(true);

  useEffect(() => {
    if (!userToggledRef.current) {
      setExpanded(isActiveStreaming);
    }
  }, [isActiveStreaming]);

  const throttledContent = useThrottledValue(
    content,
    STREAM_THINKING_THROTTLE_MS,
    isActiveStreaming
  );
  const effectiveContent = isActiveStreaming ? throttledContent : content;
  const renderPlan = useMemo(
    () => selectThinkingRenderMode(effectiveContent, isActiveStreaming, unbounded),
    [effectiveContent, isActiveStreaming, unbounded]
  );

  // 展开态与流式态不展示单行摘要，跳过正则扫描；收起态仅截取前 512 字符保证 O(1) 渲染成本
  const preview = useMemo(
    () => (expanded || isActiveStreaming ? "" : extractThinkingPreview(effectiveContent.slice(0, 512))),
    [expanded, isActiveStreaming, effectiveContent]
  );
  const normalizedMd = useMemo(
    () =>
      renderPlan.mode === "plain-tail" ? "" : normalizeThinkingMarkdown(renderPlan.displayText),
    [renderPlan.mode, renderPlan.displayText]
  );

  useEffect(() => {
    if (!expanded) return;
    const el = scrollRef.current;
    if (!el) return;
    if (!unbounded) {
      setIsOverflowing(el.scrollHeight > el.clientHeight + 2);
      if (isActiveStreaming && nearBottomRef.current) {
        el.scrollTop = el.scrollHeight;
      }
    }
  }, [expanded, isActiveStreaming, renderPlan.displayText, unbounded]);

  const hasRenderableBody =
    renderPlan.mode === "plain-tail"
      ? Boolean(renderPlan.displayText.trim())
      : Boolean(normalizedMd);
  const showExpandToggle =
    !isActiveStreaming && (unbounded || isOverflowing || renderPlan.mode === "markdown-truncated");

  return (
    <div className="zf-tl-entry">
      <button
        type="button"
        className="zf-tl-entry-row"
        onClick={(e) => {
          onBeforeToggle?.(e.currentTarget);
          userToggledRef.current = true;
          setExpanded((prev) => {
            const next = !prev;
            if (next && isActiveStreaming) {
              nearBottomRef.current = true;
            }
            return next;
          });
        }}
      >
        <span className="zf-tl-entry-icon">
          {isActiveStreaming ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : (
            <Brain size={13} />
          )}
        </span>
        <span className="zf-tl-entry-text">
          {isActiveStreaming
            ? "思考中..."
            : expanded
            ? "已思考"
            : preview || "已思考"}
        </span>
        <span className="zf-tl-entry-chevron">
          {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
        </span>
      </button>

      {expanded && hasRenderableBody && (
        <div className="zf-tl-thinking-wrap">
          {renderPlan.mode === "plain-tail" && (
            <div className="zf-tl-thinking-tail-note" role="status">
              {t("runtimeV3.thinking.streamingTailNotice")}
            </div>
          )}
          <div
            ref={scrollRef}
            className={`zf-tl-thinking-expanded ${unbounded ? "is-unbounded" : ""}`.trim()}
            onScroll={(e) => {
              const el = e.currentTarget;
              nearBottomRef.current = isElementNearBottom(
                el.scrollTop,
                el.clientHeight,
                el.scrollHeight
              );
            }}
          >
            {renderPlan.mode === "plain-tail" ? (
              <div className="zf-tl-thinking-plain">{renderPlan.displayText}</div>
            ) : (
              <MarkdownContent content={normalizedMd} compact />
            )}
          </div>
          {showExpandToggle && (
            <div className="zf-tl-thinking-footer">
              <button
                type="button"
                className="zf-tl-thinking-toggle-btn"
                onClick={(e) => {
                  onBeforeToggle?.(e.currentTarget);
                  setUnbounded((prev) => !prev);
                }}
              >
                {unbounded
                  ? t("runtimeV3.thinking.collapse")
                  : t("runtimeV3.thinking.expandFull")}
              </button>
            </div>
          )}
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
  const onBeforeToggle = useContext(TimelineDisclosureContext);
  const [expanded, setExpanded] = useState(false);
  const fmt = useMemo(() => formatActionRow(tool, childStatus), [tool, childStatus]);
  const editContent = useMemo(
    () => (fmt.iconKind === "edit" ? parseEditToolContent(tool) : null),
    [fmt.iconKind, tool]
  );
  const hasEditDiff = Boolean(editContent && editContent.files.length > 0);
  const hasDetail =
    hasEditDiff ||
    Boolean(
      (fmt.detail && fmt.detail.trim()) ||
        (tool.input && tool.input.trim()) ||
        (tool.output && tool.output.trim())
    );

  return (
    <div className="zf-tl-entry">
      <button
        type="button"
        className={`zf-tl-entry-row ${tool.status === "error" ? "is-error" : ""}`.trim()}
        disabled={!hasDetail}
        onClick={(e) => {
          if (!hasDetail) return;
          onBeforeToggle?.(e.currentTarget);
          setExpanded((prev) => !prev);
        }}
      >
        <span className="zf-tl-entry-icon">
          <ActionIcon kind={fmt.iconKind} status={tool.status} />
        </span>
        <span className="zf-tl-entry-text" title={fmt.label}>
          {fmt.label}
        </span>
        {editContent && (
          <DiffStatBadge
            additions={editContent.totalAdditions}
            deletions={editContent.totalDeletions}
          />
        )}
        {hasDetail && (
          <span className="zf-tl-entry-chevron">
            {expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </span>
        )}
      </button>

      {expanded && hasDetail && (
        hasEditDiff && editContent ? (
          <EditToolDiffPanel content={editContent} isError={tool.status === "error"} />
        ) : (
          <ToolDetailView tool={tool} fmt={fmt} />
        )
      )}
    </div>
  );
}

function ChildNodeTimelineRow({ entry }: { entry: Extract<WorkEntryItem, { kind: "child_node" }> }) {
  return (
    <div className="zf-tl-entry">
      <div className={`zf-tl-entry-row ${entry.status === "error" ? "is-error" : ""}`.trim()}>
        <span className="zf-tl-entry-icon">
          {entry.status === "running" ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : entry.status === "error" ? (
            <AlertTriangle size={13} style={{ color: "var(--zf-err)" }} />
          ) : (
            <GitBranch size={13} />
          )}
        </span>
        <span className="zf-tl-entry-text">
          {entry.node_key} · {entry.message}
        </span>
      </div>
    </div>
  );
}

function HumanMessageCard({
  turn,
  readOnly,
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  highlighted,
  onEdit,
  onCopyLink,
  onPreviewAttachment,
}: {
  turn: TimelineTurn;
  readOnly: boolean;
  hostId?: HostId;
  workspaceId?: string;
  flowId?: string;
  highlighted?: boolean;
  onEdit?: (
    id: number,
    newText: string,
    attachments: ChatAttachment[]
  ) => Promise<boolean | void> | boolean | void;
  onCopyLink?: (turnId: number) => void;
  onPreviewAttachment?: (att: ChatAttachment) => void;
}) {
  const [copied, setCopied] = useState(false);
  const [linkCopied, setLinkCopied] = useState(false);
  const [editing, setEditing] = useState(false);
  const [editDraft, setEditDraft] = useState(turn.content);
  const [savingEdit, setSavingEdit] = useState(false);
  const onBeforeToggle = useContext(TimelineDisclosureContext);
  const [promptOpen, setPromptOpen] = useState(false);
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
    setPromptOpen(false);
    setEditDraft(turn.content);
    setEditing(true);
  };

  const handleConfirmEdit = async () => {
    const trimmed = editDraft.trim();
    if (!trimmed && turn.attachments.length === 0) return;
    if (!onEdit) return;
    setSavingEdit(true);
    try {
      const confirmed = await onEdit(turn.id, trimmed, turn.attachments);
      // 仅在确认回退生效（或旧签名无返回值）时收起行内编辑器；取消确认时保留草稿
      if (confirmed !== false) {
        setEditing(false);
      }
    } finally {
      setSavingEdit(false);
    }
  };

  return (
    <div
      id={turn.id > 0 ? `msg-${turn.id}` : undefined}
      className={`zf-tl-user-row ${highlighted ? "is-highlighted" : ""}`.trim()}
    >
      <div className="zf-tl-user-stack">
        {turn.attachments.length > 0 && (
          <HumanMessageAttachments
            attachments={turn.attachments}
            hostId={hostId}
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
        ) : promptOpen && turn.prompt_trace ? (
          <PromptTracePanel trace={turn.prompt_trace} />
        ) : (
          (hasText || turn.steered) && (
            <div className="zf-tl-user-bubble">
              {hasText && <div className="zf-human-text">{turn.content}</div>}
              {turn.steered && <span className="zf-tl-steered-tag">已插入当前轮次</span>}
            </div>
          )
        )}

        {!editing && (
          <div className="zf-msg-footer is-human">
            <MessageTimestamp iso={turn.created_at} align="right" />
            {turn.prompt_trace && (
              <button
                type="button"
                className={`zf-msg-footer-btn zf-msg-prompt-toggle ${promptOpen ? "is-active" : ""}`.trim()}
                title={promptOpen ? "切回原始消息" : "查看实际发送给 AI 的消息"}
                aria-label={promptOpen ? "切回原始消息" : "查看实际发送给 AI 的消息"}
                aria-pressed={promptOpen}
                onClick={(e) => {
                  onBeforeToggle?.(e.currentTarget);
                  setPromptOpen((v) => !v);
                }}
              >
                <ScrollText size={13} strokeWidth={1.5} />
              </button>
            )}
            {!readOnly && turn.id > 0 && onEdit && (
              <button
                type="button"
                className="zf-msg-footer-btn"
                title="编辑并重新发送"
                aria-label="编辑并重新发送"
                onClick={handleStartEdit}
              >
                <Pencil size={13} strokeWidth={1.5} />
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
  isDispatchBrief = false,
  dispatchHeader,
  promptTrace,
}: {
  content: string;
  isError?: boolean;
  isDispatchBrief?: boolean;
  dispatchHeader?: string;
  promptTrace?: PromptTrace;
}) {
  const showDispatchCard = !isError && (isDispatchBrief || Boolean(promptTrace));
  return (
    <Card
      variant="subtle"
      tone={isError ? "err" : "neutral"}
      padding="xs"
      radius="md"
      className={`zf-tl-system-entry ${isError ? "is-error" : ""} ${showDispatchCard ? "is-dispatch" : ""}`.trim()}
    >
      <span className="zf-tl-system-icon">
        {isError ? (
          <AlertTriangle size={13} strokeWidth={1.5} />
        ) : (
          <Bell size={13} strokeWidth={1.5} />
        )}
      </span>
      <div className="zf-tl-system-body">
        {showDispatchCard ? (
          <DispatchPromptCardBody
            content={content}
            dispatchHeader={dispatchHeader}
            promptTrace={promptTrace}
          />
        ) : (
          <MarkdownContent content={content} compact />
        )}
      </div>
    </Card>
  );
}

function ToolMessageCard({
  turn,
  highlighted,
}: {
  turn: TimelineTurn;
  highlighted?: boolean;
}) {
  const onBeforeToggle = useContext(TimelineDisclosureContext);
  const [promptOpen, setPromptOpen] = useState(false);
  const toolEntries = turn.work.entries.filter(
    (e): e is Extract<WorkEntryItem, { kind: "tool" }> => e.kind === "tool"
  );
  if (toolEntries.length === 0) return null;

  return (
    <div
      id={turn.id > 0 ? `msg-${turn.id}` : undefined}
      className={`zf-tl-assistant-turn zf-tl-tool-turn ${highlighted ? "is-highlighted" : ""}`.trim()}
    >
      {promptOpen && turn.prompt_trace ? (
        <PromptTracePanel trace={turn.prompt_trace} />
      ) : (
        <div className="zf-tl-step-block">
          <div className="zf-tl-step-group">
            {toolEntries.map((entry) => (
              <ToolActionRow key={entry.id} tool={entry.tool} childStatus={entry.childStatus} />
            ))}
          </div>
        </div>
      )}
      {(turn.created_at || turn.prompt_trace) && (
        <div className="zf-msg-footer is-assistant">
          {turn.prompt_trace && (
            <button
              type="button"
              className={`zf-msg-footer-btn zf-msg-prompt-toggle ${promptOpen ? "is-active" : ""}`.trim()}
              title={promptOpen ? "切回工具调用详情" : "查看实际发送给 AI 的唤醒消息"}
              aria-label={promptOpen ? "切回工具调用详情" : "查看实际发送给 AI 的唤醒消息"}
              aria-pressed={promptOpen}
              onClick={(e) => {
                onBeforeToggle?.(e.currentTarget);
                setPromptOpen((v) => !v);
              }}
            >
              <ScrollText size={13} strokeWidth={1.5} />
            </button>
          )}
          {turn.created_at && <MessageTimestamp iso={turn.created_at} align="left" />}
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
    }
  | {
      kind: "subagents";
      key: string;
      entries: Array<Extract<WorkEntryItem, { kind: "subagent" }>>;
    };

function buildChronologicalSegments(entries: WorkEntryItem[]): TimelineSegment[] {
  const segments: TimelineSegment[] = [];
  for (let i = 0; i < entries.length; i++) {
    const entry = entries[i];
    if (entry.kind === "text") {
      segments.push({ kind: "text", key: entry.id, entry });
    } else if (entry.kind === "system") {
      segments.push({ kind: "system", key: entry.id, entry });
    } else if (entry.kind === "subagent") {
      const last = segments[segments.length - 1];
      if (last && last.kind === "subagents") {
        last.entries.push(entry);
      } else {
        segments.push({
          kind: "subagents",
          key: `subagents-${entry.id}`,
          entries: [entry],
        });
      }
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
  const onBeforeToggle = useContext(TimelineDisclosureContext);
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
    <div className="zf-tl-step-block">
      <button
        type="button"
        className="zf-tl-step-header"
        onClick={(e) => {
          onBeforeToggle?.(e.currentTarget);
          setOpen((prev) => !prev);
        }}
      >
        <span className="zf-tl-step-header-left">
          {isStreamingSegment ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : (
            <Hammer size={12} />
          )}
          {primaryLabel && <span className="zf-tl-turn-meta-label">{primaryLabel}</span>}
          {primaryLabel && summaryText && (
            <span className="zf-tl-turn-meta-summary">· {summaryText}</span>
          )}
          {!primaryLabel && <span className="zf-tl-turn-meta-summary">{summaryText}</span>}
        </span>
        <span className="zf-tl-step-header-toggle">
          <span>{open ? "隐藏过程" : "显示过程"}</span>
          {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        </span>
      </button>

      {open && (
        <div className="zf-tl-step-group">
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
  runtimeConfigs,
  nativeSubagentRuns,
  onInspectSubagent,
  onStopSubagent,
  onFork,
  onUndo,
}: {
  turn: TimelineTurn;
  readOnly: boolean;
  highlighted?: boolean;
  nextTurnId: number | null;
  prevHumanTurn: UndoAssistantPayload["prevHumanTurn"];
  runtimeConfigs?: RuntimeView[];
  nativeSubagentRuns?: Record<string, SubagentRunRecord>;
  onInspectSubagent?: (subagentId: string) => void;
  onStopSubagent?: (subagentId: string) => Promise<void> | void;
  onFork?: (transcriptItemId: number) => Promise<void> | void;
  onUndo?: (payload: UndoAssistantPayload) => Promise<void> | void;
}) {
  const onBeforeToggle = useContext(TimelineDisclosureContext);
  const [copied, setCopied] = useState(false);
  const [forking, setForking] = useState(false);
  const [undoing, setUndoing] = useState(false);
  const [promptOpen, setPromptOpen] = useState(false);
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
      className={`zf-tl-assistant-turn ${highlighted ? "is-highlighted" : ""}`.trim()}
    >
      {!turn.streaming && promptOpen && turn.prompt_trace ? (
        <PromptTracePanel trace={turn.prompt_trace} />
      ) : (
        <div className="zf-tl-timeline-flow">
          {turn.streaming && segments.length === 0 && (
            <div className="zf-tl-step-block">
              <div className="zf-tl-step-header is-static">
                <span className="zf-tl-step-header-left">
                  <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
                  <span className="zf-tl-turn-meta-label">
                    正在工作{liveDurLabel ? ` ${liveDurLabel}` : ""}
                  </span>
                  <span className="zf-tl-turn-meta-summary">
                    · {turn.statusText || "正在准备执行上下文..."}
                  </span>
                </span>
              </div>
            </div>
          )}

          {segments.map((seg, segIdx) => {
            if (seg.kind === "text") {
              return (
                <div key={seg.key} className="zf-assistant-body zf-tl-prose zf-tl-inline-prose">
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
                  isDispatchBrief={seg.entry.isDispatchBrief}
                  dispatchHeader={seg.entry.dispatchHeader}
                  promptTrace={seg.entry.promptTrace}
                />
              );
            }
            if (seg.kind === "subagents") {
              const displayRuns = seg.entries.map((entry) =>
                mergeSubagentWorkEntry(entry, nativeSubagentRuns)
              );
              return (
                <SubagentRunGroup
                  key={seg.key}
                  runs={displayRuns}
                  runtimeConfigs={runtimeConfigs}
                  onInspect={onInspectSubagent}
                  onStop={onStopSubagent}
                  onBeforeToggle={onBeforeToggle ?? undefined}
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
            <div className="zf-tl-warnings">
              {turn.work.warnings.map((w, i) => (
                <div key={i} className="zf-tl-warning-item">
                  {w}
                </div>
              ))}
            </div>
          )}
        </div>
      )}

      {!turn.streaming && (turn.content.trim().length > 0 || turn.interrupted || turn.work.hasWork || turn.prompt_trace) && (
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
          {turn.prompt_trace && (
            <button
              type="button"
              className={`zf-msg-footer-btn zf-msg-prompt-toggle ${promptOpen ? "is-active" : ""}`.trim()}
              title={promptOpen ? "切回回复内容" : "查看本轮实际发送给 AI 的消息"}
              aria-label={promptOpen ? "切回回复内容" : "查看本轮实际发送给 AI 的消息"}
              aria-pressed={promptOpen}
              onClick={(e) => {
                onBeforeToggle?.(e.currentTarget);
                setPromptOpen((v) => !v);
              }}
            >
              <ScrollText size={13} strokeWidth={1.5} />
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
              {forking ? (
                <Loader2 size={13} strokeWidth={1.5} className="zf-spin-icon" />
              ) : (
                <GitFork size={13} strokeWidth={1.5} />
              )}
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
              {undoing ? (
                <Loader2 size={13} strokeWidth={1.5} className="zf-spin-icon" />
              ) : (
                <Undo2 size={13} strokeWidth={1.5} />
              )}
            </button>
          )}
          <MessageTimestamp iso={turn.created_at} align="left" />
          {turn.interrupted && <span className="zf-tl-interrupted-pill">已打断</span>}
        </div>
      )}
    </div>
  );
});

const BOTTOM_THRESHOLD_PX = 24;

export const MessagesTimeline = memo(function MessagesTimeline({
  items,
  liveTurn = null,
  emptyTitle = "开始工作流编排对话",
  readOnly = false,
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  runtimeConfigs,
  nativeSubagentRuns,
  onInspectSubagent,
  onStopSubagent,
  onEditHumanTurn,
  onForkTurn,
  onUndoAssistantTurn,
  checkpointByTranscriptId,
  hasNativeSession,
  onMessageLinkCopied,
}: Props) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  const stickBottomRef = useRef(true);
  const lastScrollTopRef = useRef(0);
  const lastClientHeightRef = useRef(0);
  const lastScrollHeightRef = useRef(0);
  const touchStartYRef = useRef<number | null>(null);
  const rafScrollIdRef = useRef<number | null>(null);
  const anchorRef = useRef<{ el: HTMLElement; top: number } | null>(null);
  const anchorRafRef = useRef<number | null>(null);
  const prevFlowIdRef = useRef<string | undefined>(flowId);
  const prevLastHumanIdRef = useRef<number | null>(null);
  const [showScrollBottom, setShowScrollBottom] = useState(false);
  const [previewAtt, setPreviewAtt] = useState<ChatAttachment | null>(null);
  const [highlightedId, setHighlightedId] = useState<number | null>(null);

  const turns = useMemo(() => buildTimelineTurns(items, liveTurn), [items, liveTurn]);
  const latestSessionBoundaryIdx = useMemo(() => findLatestSessionBoundaryIndex(turns), [turns]);
  // 收集已在历史 work_entries 中渲染的 subagent_id，避免实时记录重复挂载
  const orphanSubagentGroups = useMemo(() => {
    if (!nativeSubagentRuns) return [];
    const allRuns = Object.values(nativeSubagentRuns);
    if (allRuns.length === 0) return [];
    const embeddedIds = new Set<string>();
    for (const turn of turns) {
      for (const entry of turn.work.entries) {
        if (entry.kind === "subagent") {
          embeddedIds.add(entry.subagent_id);
        }
      }
    }
    const groups = new Map<string, SubagentRunRecord[]>();
    for (const run of allRuns) {
      if (embeddedIds.has(run.subagent_id)) continue;
      const gKey = run.parent_turn_id?.trim() || "__live__";
      const list = groups.get(gKey);
      if (list) {
        list.push(run);
      } else {
        groups.set(gKey, [run]);
      }
    }
    return Array.from(groups.entries())
      .map(([key, list]) => ({
        key,
        runs: [...list]
          .sort((a, b) => a.started_at.localeCompare(b.started_at))
          .map(subagentRecordToDisplay),
      }))
      .sort((a, b) =>
        (a.runs[0]?.started_at ?? "").localeCompare(b.runs[0]?.started_at ?? "")
      );
  }, [nativeSubagentRuns, turns]);
  const hasTurns = turns.length > 0 || orphanSubagentGroups.length > 0;

  // 立即将滚动容器贴至最底部并同步最新几何快照
  const snapToBottom = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    lastScrollTopRef.current = el.scrollTop;
    lastClientHeightRef.current = el.clientHeight;
    lastScrollHeightRef.current = el.scrollHeight;
    setShowScrollBottom(false);
  }, []);

  // 立即贴底并在下一帧补一次，兜底 Markdown/代码高亮等异步排版后的最终高度
  const scheduleSnapToBottom = useCallback(() => {
    snapToBottom();
    if (typeof window === "undefined") return;
    if (rafScrollIdRef.current !== null) {
      window.cancelAnimationFrame(rafScrollIdRef.current);
    }
    rafScrollIdRef.current = window.requestAnimationFrame(() => {
      rafScrollIdRef.current = null;
      if (stickBottomRef.current) {
        snapToBottom();
      }
    });
  }, [snapToBottom]);

  // 展开或折叠内部面板后，立即将触发按钮复位到点击前的视口 Y 坐标，确保内容严格向下展开
  const restoreDisclosureAnchor = useCallback(() => {
    const scrollEl = scrollRef.current;
    const anchor = anchorRef.current;
    if (!scrollEl || !anchor || !anchor.el.isConnected) return false;
    const afterTop = anchor.el.getBoundingClientRect().top;
    const delta = afterTop - anchor.top;
    if (Math.abs(delta) > 0.5) {
      scrollEl.scrollTop += delta;
    }
    lastScrollTopRef.current = scrollEl.scrollTop;
    lastClientHeightRef.current = scrollEl.clientHeight;
    lastScrollHeightRef.current = scrollEl.scrollHeight;
    const dist = scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight;
    setShowScrollBottom(dist > BOTTOM_THRESHOLD_PX);
    return true;
  }, []);

  const handleBeforeDisclosureToggle = useCallback(
    (triggerEl: HTMLElement | null) => {
      stickBottomRef.current = false;
      if (rafScrollIdRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(rafScrollIdRef.current);
        rafScrollIdRef.current = null;
      }
      if (!triggerEl || typeof window === "undefined") {
        anchorRef.current = null;
        return;
      }
      anchorRef.current = {
        el: triggerEl,
        top: triggerEl.getBoundingClientRect().top,
      };
      if (anchorRafRef.current !== null) {
        window.cancelAnimationFrame(anchorRafRef.current);
      }
      anchorRafRef.current = window.requestAnimationFrame(() => {
        restoreDisclosureAnchor();
        anchorRafRef.current = window.requestAnimationFrame(() => {
          anchorRafRef.current = null;
          restoreDisclosureAnchor();
          anchorRef.current = null;
        });
      });
    },
    [restoreDisclosureAnchor]
  );

  useEffect(() => {
    return () => {
      if (rafScrollIdRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(rafScrollIdRef.current);
        rafScrollIdRef.current = null;
      }
      if (anchorRafRef.current !== null && typeof window !== "undefined") {
        window.cancelAnimationFrame(anchorRafRef.current);
        anchorRafRef.current = null;
      }
    };
  }, []);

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

  const lastHumanId = useMemo(() => {
    for (let i = turns.length - 1; i >= 0; i--) {
      const t = turns[i];
      if (t.role === "human" && t.id > 0) return t.id;
    }
    return null;
  }, [turns]);

  // 切换工作流会话时重置自动贴底状态（若 URL hash 正在定位某条消息则跳过）
  useEffect(() => {
    if (prevFlowIdRef.current === flowId) return;
    prevFlowIdRef.current = flowId;
    prevLastHumanIdRef.current = null;
    if (typeof window !== "undefined") {
      const hash = window.location.hash || "";
      const match = /(?:^#|&)msg=(\d+)(?:&|$)/.exec(hash) || /^#msg-(\d+)$/.exec(hash);
      const flowMatch = /(?:^#|&)flow=([^&]+)/.exec(hash);
      const targetedHere =
        Boolean(match) &&
        !(flowMatch && flowId && decodeURIComponent(flowMatch[1]) !== flowId);
      if (targetedHere) return;
    }
    stickBottomRef.current = true;
    scheduleSnapToBottom();
  }, [flowId, scheduleSnapToBottom]);

  // 用户发送新消息时主动恢复自动贴底；其余内容更新严格尊重用户上滚意图
  useEffect(() => {
    const prevId = prevLastHumanIdRef.current;
    prevLastHumanIdRef.current = lastHumanId;
    const isNewHumanTurn =
      lastHumanId !== null && prevId !== null && lastHumanId > prevId;
    if (isNewHumanTurn) {
      stickBottomRef.current = true;
      scheduleSnapToBottom();
      return;
    }

    const el = scrollRef.current;
    if (!el) return;
    if (stickBottomRef.current) {
      scheduleSnapToBottom();
    } else {
      const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
      setShowScrollBottom(dist > BOTTOM_THRESHOLD_PX);
    }
  }, [turns, liveTailSig, lastHumanId, scheduleSnapToBottom]);

  // 双目标 ResizeObserver：同时监听视口高度变化（如输入框撑高/收起）与内容列高度变化
  useEffect(() => {
    const el = scrollRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const contentEl = contentRef.current;
    const ro = new ResizeObserver(() => {
      if (anchorRef.current) {
        restoreDisclosureAnchor();
        return;
      }
      if (stickBottomRef.current) {
        snapToBottom();
      } else {
        lastClientHeightRef.current = el.clientHeight;
        lastScrollHeightRef.current = el.scrollHeight;
        const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
        setShowScrollBottom(dist > BOTTOM_THRESHOLD_PX);
      }
    });
    ro.observe(el);
    if (contentEl) {
      ro.observe(contentEl);
    }
    return () => {
      ro.disconnect();
    };
  }, [hasTurns, snapToBottom, restoreDisclosureAnchor]);

  const handleWheel = (e: React.WheelEvent<HTMLDivElement>) => {
    const el = scrollRef.current;
    if (!el) return;
    // 用户主动向上滚轮/触控板时立刻解除贴底，避免流式输出时抢滚动条
    if (e.deltaY < 0 && el.scrollHeight > el.clientHeight + 1) {
      stickBottomRef.current = false;
    }
  };

  const handleTouchStart = (e: React.TouchEvent<HTMLDivElement>) => {
    touchStartYRef.current = e.touches[0]?.clientY ?? null;
  };

  const handleTouchMove = (e: React.TouchEvent<HTMLDivElement>) => {
    const el = scrollRef.current;
    const startY = touchStartYRef.current;
    const curY = e.touches[0]?.clientY;
    if (!el || startY === null || curY === undefined) return;
    // 手指下滑即内容向上回看，立刻解除贴底
    if (curY - startY > 4 && el.scrollHeight > el.clientHeight + 1) {
      stickBottomRef.current = false;
    }
  };

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
    const atBottom = dist <= BOTTOM_THRESHOLD_PX;
    const scrolledUp = el.scrollTop < lastScrollTopRef.current - 1;

    if (scrolledUp && !atBottom) {
      stickBottomRef.current = false;
      setShowScrollBottom(true);
    } else if (atBottom) {
      stickBottomRef.current = true;
      setShowScrollBottom(false);
    } else if (stickBottomRef.current) {
      // 未向上滚但距底部变大（典型场景：输入框撑高压缩 clientHeight 且 scroll 先于 ResizeObserver 触发）
      snapToBottom();
      return;
    } else {
      setShowScrollBottom(true);
    }

    lastScrollTopRef.current = el.scrollTop;
    lastClientHeightRef.current = el.clientHeight;
    lastScrollHeightRef.current = el.scrollHeight;
  };

  const scrollToBottom = () => {
    stickBottomRef.current = true;
    snapToBottom();
  };

  if (!hasTurns) {
    return (
      <div ref={scrollRef} className="zf-tl-viewport">
        <div ref={contentRef} className="zf-tl-column">
          <EmptyState icon={<Bot size={18} />} title={emptyTitle} />
        </div>
      </div>
    );
  }

  return (
    <TimelineDisclosureContext.Provider value={handleBeforeDisclosureToggle}>
      <div className="zf-tl-viewport-shell">
      <div
        ref={scrollRef}
        className="zf-tl-viewport"
        onWheel={handleWheel}
        onTouchStart={handleTouchStart}
        onTouchMove={handleTouchMove}
        onScroll={handleScroll}
      >
        <div ref={contentRef} className="zf-tl-column">
          {turns.map((t, idx) => {
            if (t.session_boundary) {
              return (
                <div key={t.key} className="zf-tl-session-divider" role="separator">
                  <span>{t.content || "新会话"}</span>
                </div>
              );
            }
            if (t.runtime_switch) {
              return (
                <RuntimeSwitchDivider
                  key={t.key}
                  sw={t.runtime_switch}
                  runtimeConfigs={runtimeConfigs}
                />
              );
            }
            const isInCurrentEpoch = idx > latestSessionBoundaryIdx;
            if (t.role === "human") {
              const { allowEdit } = resolveTimelineTurnActions({
                role: "human",
                turnId: t.id,
                isInCurrentEpoch,
                hasEditHandler: Boolean(onEditHumanTurn),
                hasUndoHandler: false,
                hasForkHandler: false,
                hasNativeSession,
                checkpointByTranscriptId,
              });
              return (
                <HumanMessageCard
                  key={t.key}
                  turn={t}
                  readOnly={readOnly}
                  hostId={hostId}
                  workspaceId={workspaceId}
                  flowId={flowId}
                  highlighted={highlightedId === t.id}
                  onEdit={allowEdit ? onEditHumanTurn : undefined}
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
            const { nextPersisted, prevHuman: prevHumanTurnRaw } = findAdjacentDialogTurns(
              turns,
              idx
            );
            const prevHuman: UndoAssistantPayload["prevHumanTurn"] = prevHumanTurnRaw
              ? {
                  id: prevHumanTurnRaw.id,
                  content: prevHumanTurnRaw.content,
                  attachments: prevHumanTurnRaw.attachments,
                }
              : null;
            const { allowUndo, allowFork } = resolveTimelineTurnActions({
              role: "assistant",
              turnId: t.id,
              prevHumanId: prevHuman?.id ?? null,
              nextTurnId: nextPersisted?.id ?? null,
              isInCurrentEpoch,
              hasEditHandler: false,
              hasUndoHandler: Boolean(onUndoAssistantTurn),
              hasForkHandler: Boolean(onForkTurn),
              hasNativeSession,
              checkpointByTranscriptId,
            });
            return (
              <AssistantMessageCard
                key={t.key}
                turn={t}
                readOnly={readOnly}
                highlighted={highlightedId === t.id}
                nextTurnId={nextPersisted ? nextPersisted.id : null}
                prevHumanTurn={prevHuman}
                runtimeConfigs={runtimeConfigs}
                nativeSubagentRuns={nativeSubagentRuns}
                onInspectSubagent={onInspectSubagent}
                onStopSubagent={onStopSubagent}
                onFork={allowFork ? onForkTurn : undefined}
                onUndo={allowUndo ? onUndoAssistantTurn : undefined}
              />
            );
          })}
          {orphanSubagentGroups.length > 0 && (
            <div className="zf-tl-native-subagents">
              {orphanSubagentGroups.map((group) => (
                <SubagentRunGroup
                  key={`orphan-sub-${group.key}`}
                  runs={group.runs}
                  runtimeConfigs={runtimeConfigs}
                  onInspect={onInspectSubagent}
                  onStop={onStopSubagent}
                  onBeforeToggle={handleBeforeDisclosureToggle}
                />
              ))}
            </div>
          )}
        </div>
      </div>

      {showScrollBottom && (
        <button
          type="button"
          className="zf-tl-scroll-bottom"
          onClick={scrollToBottom}
        >
          <ChevronDown size={13} />
          <span>滚动到底部</span>
        </button>
      )}

      <ChatAttachmentPreviewModal
        attachment={previewAtt}
        hostId={hostId}
        workspaceId={workspaceId}
        flowId={flowId}
        onClose={() => setPreviewAtt(null)}
      />
      </div>
    </TimelineDisclosureContext.Provider>
  );
});

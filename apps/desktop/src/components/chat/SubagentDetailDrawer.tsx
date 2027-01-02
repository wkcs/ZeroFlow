/**
 * 窗格内原生 Subagent 详情抽屉（Portal + `modalStack`）。
 *
 * 设计约束：
 * - 经 `createPortal` 挂载至当前聊天窗格容器（底层主对话保持挂载零重载）；
 * - 接入 `modalStack`，`Esc` 仅关闭栈顶浮层，点击背景遮罩关闭；
 * - 立即订阅 `useNativeSubagentStream` 实现零延迟实时子流，同时按需拉取
 *   `api.forHost(hostId).getSubagentTranscript` 落盘记录并干净合并（绝不覆盖实时增量）；
 * - 底部如存在归属于当前子代理的挂起审批，直接挂载 `InlineApprovalDock` 就地裁决。
 */

import { memo, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  Brain,
  ChevronDown,
  ChevronRight,
  Eye,
  FilePenLine,
  GitBranch,
  Search,
  Square,
  Terminal,
  Wrench,
  X,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import {
  LOCAL_HOST_ID,
  type ApprovalRecord,
  type HostId,
  type RuntimeView,
  type SubagentRunRecord,
  type TranscriptItemRecord,
} from "../../types";
import { resolveRuntimeDisplayName } from "../../utils/runtimeDisplay";
import {
  isElementNearBottom,
  selectThinkingRenderMode,
  STREAM_THINKING_THROTTLE_MS,
  useThrottledValue,
} from "../../utils/thinkingRender";
import { isTopModal, registerModal } from "../ui/modalStack";
import type { LiveStreamingTurn, ToolCallItem, WorkEntryItem } from "./chatTypes";
import { parseEditToolContent } from "./editToolDiff";
import { DiffStatBadge, EditToolDiffPanel } from "./EditToolDiffView";
import { useFlowSession, useNativeSubagentStream } from "./flowSessionStore";
import { InlineApprovalDock } from "./InlineApprovalDock";
import { MarkdownContent } from "./MarkdownContent";
import {
  isSubagentActive,
  normalizeSubagentStatus,
  SubagentElapsed,
} from "./SubagentRunGroup";
import {
  buildTimelineTurns,
  extractThinkingPreview,
  formatActionRow,
  normalizeThinkingMarkdown,
  type ActionIconKind,
} from "./timelineLogic";
import { ToolDetailView } from "./ToolDetailView";

export interface SubagentDetailDrawerProps {
  hostId?: HostId;
  workspaceId: string;
  flowId: string;
  sessionKey: string;
  subagentId: string;
  /** 优先挂载至当前聊天窗格容器，使主对话不重载且不遮挡右侧面板；缺省回退至 `document.body`。 */
  portalContainer?: HTMLElement | null;
  runs: SubagentRunRecord[];
  approvals: ApprovalRecord[];
  runtimeConfigs?: RuntimeView[];
  permissionScopeMode?: "workflow" | "session";
  onSelectSubagent: (subagentId: string) => void;
  onStopSubagent?: (subagentId: string) => Promise<void> | void;
  onApprovalResolved: () => Promise<void>;
  onClose: () => void;
}

/** 合并已落盘子代理记录与内存实时子流，保留顺序且绝不丢失或覆盖实时增量。 */
export function mergeSubagentEntries(
  persistedItems: TranscriptItemRecord[],
  liveStream: LiveStreamingTurn | null
): WorkEntryItem[] {
  const turns = buildTimelineTurns(persistedItems, null);
  const merged: WorkEntryItem[] = [];
  const toolIndexById = new Map<string, number>();

  for (const turn of turns) {
    for (const entry of turn.work.entries) {
      if (entry.kind === "tool") {
        toolIndexById.set(entry.tool.id, merged.length);
      }
      merged.push(entry);
    }
  }

  if (!liveStream) return merged;

  const liveEntries: WorkEntryItem[] =
    liveStream.work_entries.length > 0
      ? liveStream.work_entries
      : [
          ...(liveStream.thinking.trim()
            ? [{ kind: "thinking" as const, id: "live-th", content: liveStream.thinking }]
            : []),
          ...liveStream.tool_calls.map((tool) => ({
            kind: "tool" as const,
            id: tool.id,
            tool,
          })),
          ...(liveStream.content.trim()
            ? [{ kind: "text" as const, id: "live-txt", content: liveStream.content }]
            : []),
        ];

  const existingThinkingTexts = new Set(
    merged
      .filter((e): e is Extract<WorkEntryItem, { kind: "thinking" }> => e.kind === "thinking")
      .map((e) => e.content.trim())
  );
  const existingAssistantTexts = new Set(
    merged
      .filter((e): e is Extract<WorkEntryItem, { kind: "text" }> => e.kind === "text")
      .map((e) => e.content.trim())
  );

  for (const entry of liveEntries) {
    if (entry.kind === "tool") {
      const existingIdx = toolIndexById.get(entry.tool.id);
      if (existingIdx !== undefined) {
        const cur = merged[existingIdx];
        if (cur && cur.kind === "tool") {
          // 工具终态单调保护：已落盘或已完成的工具不被陈旧 running 帧倒灌
          const keepPersistedTerminal =
            (cur.tool.status === "done" || cur.tool.status === "error") &&
            entry.tool.status === "running";
          merged[existingIdx] = {
            ...cur,
            tool: keepPersistedTerminal
              ? {
                  ...entry.tool,
                  ...cur.tool,
                  status: cur.tool.status,
                  input: cur.tool.input ?? entry.tool.input,
                  output: cur.tool.output || entry.tool.output,
                  duration_ms: cur.tool.duration_ms ?? entry.tool.duration_ms,
                }
              : {
                  ...cur.tool,
                  ...entry.tool,
                  status: entry.tool.status,
                  input: entry.tool.input ?? cur.tool.input,
                  output: entry.tool.output || cur.tool.output,
                },
          };
        }
        continue;
      }
      toolIndexById.set(entry.tool.id, merged.length);
      merged.push(entry);
      continue;
    }
    if (entry.kind === "thinking") {
      const norm = entry.content.trim();
      if (!norm || existingThinkingTexts.has(norm)) continue;
      existingThinkingTexts.add(norm);
      merged.push(entry);
      continue;
    }
    if (entry.kind === "text") {
      const norm = entry.content.trim();
      if (!norm || existingAssistantTexts.has(norm)) continue;
      existingAssistantTexts.add(norm);
      merged.push(entry);
      continue;
    }
    if (entry.kind === "subagent") {
      continue;
    }
    merged.push(entry);
  }

  return merged;
}

function DrawerActionIcon({ kind, status }: { kind: ActionIconKind; status?: string }) {
  if (status === "running") {
    return <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />;
  }
  switch (kind) {
    case "search":
      return <Search size={13} strokeWidth={1.5} />;
    case "read":
      return <Eye size={13} strokeWidth={1.5} />;
    case "command":
      return <Terminal size={13} strokeWidth={1.5} />;
    case "edit":
      return <FilePenLine size={13} strokeWidth={1.5} />;
    case "dispatch":
      return <GitBranch size={13} strokeWidth={1.5} />;
    default:
      return <Wrench size={13} strokeWidth={1.5} />;
  }
}

const DrawerThinkingRow = memo(function DrawerThinkingRow({
  content,
  streaming,
}: {
  content: string;
  streaming?: boolean;
}) {
  const { t } = useI18n();
  const isActiveStreaming = Boolean(streaming);
  const [expanded, setExpanded] = useState(isActiveStreaming);
  const [unbounded, setUnbounded] = useState(false);
  const [isOverflowing, setIsOverflowing] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const nearBottomRef = useRef(true);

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
        onClick={() =>
          setExpanded((v) => {
            const next = !v;
            if (next && isActiveStreaming) {
              nearBottomRef.current = true;
            }
            return next;
          })
        }
      >
        <span className="zf-tl-entry-icon">
          {isActiveStreaming ? (
            <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
          ) : (
            <Brain size={13} strokeWidth={1.5} />
          )}
        </span>
        <span className="zf-tl-entry-text">
          {expanded ? t("subagent.thinking") : preview || t("subagent.thinking")}
        </span>
        <span className="zf-tl-entry-chevron">
          {expanded ? (
            <ChevronDown size={13} strokeWidth={1.5} />
          ) : (
            <ChevronRight size={13} strokeWidth={1.5} />
          )}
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
                onClick={() => setUnbounded((prev) => !prev)}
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
});

const DrawerToolRow = memo(function DrawerToolRow({ tool }: { tool: ToolCallItem }) {
  const [expanded, setExpanded] = useState(false);
  const fmt = useMemo(() => formatActionRow(tool), [tool]);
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
        onClick={() => hasDetail && setExpanded((v) => !v)}
      >
        <span className="zf-tl-entry-icon">
          <DrawerActionIcon kind={fmt.iconKind} status={tool.status} />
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
            {expanded ? (
              <ChevronDown size={13} strokeWidth={1.5} />
            ) : (
              <ChevronRight size={13} strokeWidth={1.5} />
            )}
          </span>
        )}
      </button>
      {expanded && hasDetail &&
        (hasEditDiff && editContent ? (
          <EditToolDiffPanel content={editContent} isError={tool.status === "error"} />
        ) : (
          <ToolDetailView tool={tool} fmt={fmt} />
        ))}
    </div>
  );
});

function formatTokenTotal(input: number, output: number): string {
  const total = input + output;
  if (total <= 0) return "";
  if (total >= 1000) return `${(total / 1000).toFixed(1)}k tokens`;
  return `${total} tokens`;
}

export function SubagentDetailDrawer({
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  sessionKey,
  subagentId,
  portalContainer = null,
  runs,
  approvals,
  runtimeConfigs,
  permissionScopeMode = "session",
  onSelectSubagent,
  onStopSubagent,
  onApprovalResolved,
  onClose,
}: SubagentDetailDrawerProps) {
  const { t } = useI18n();
  const modalIdRef = useRef<symbol | null>(null);
  if (modalIdRef.current === null) {
    modalIdRef.current = Symbol("subagent-detail-drawer");
  }
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const sessionSnap = useFlowSession(sessionKey);
  const liveStream = useNativeSubagentStream(sessionKey, subagentId);

  const currentKey = `${hostId}::${flowId}::${subagentId ?? ""}`;
  const [persistedState, setPersistedState] = useState<{
    key: string;
    items: TranscriptItemRecord[];
    loading: boolean;
    error: string | null;
  }>({
    key: currentKey,
    items: [],
    loading: true,
    error: null,
  });
  const isCurrentKey = persistedState.key === currentKey;
  const persistedItems = isCurrentKey ? persistedState.items : [];
  const loading = isCurrentKey ? persistedState.loading : true;
  const loadError = isCurrentKey ? persistedState.error : null;
  const [stopping, setStopping] = useState(false);

  const activeRun = useMemo(
    () =>
      runs.find((r) => r.subagent_id === subagentId) ??
      sessionSnap.nativeSubagentRuns[subagentId] ??
      null,
    [runs, sessionSnap.nativeSubagentRuns, subagentId]
  );

  // 同轮并发子代理切换条：优先匹配同 parent_turn_id，缺省展示当前会话全部并发项
  const siblingRuns = useMemo(() => {
    const base = runs.length > 0 ? runs : Object.values(sessionSnap.nativeSubagentRuns);
    const turnId = activeRun?.parent_turn_id?.trim();
    const list = turnId
      ? base.filter((r) => r.parent_turn_id === turnId)
      : base;
    return [...list].sort((a, b) => a.started_at.localeCompare(b.started_at));
  }, [runs, sessionSnap.nativeSubagentRuns, activeRun?.parent_turn_id]);

  // 过滤归属于当前子代理的待审批卡片
  const subagentApprovals = useMemo(
    () =>
      approvals.filter((a) => {
        if (a.status !== "pending") return false;
        const permMeta = sessionSnap.pendingPermissions[a.approval_id];
        if (permMeta?.subagent_id?.trim() === subagentId) return true;
        return a.payload.kind === "permission" && a.payload.subagent_id?.trim() === subagentId;
      }),
    [approvals, sessionSnap.pendingPermissions, subagentId]
  );

  // 注册 modalStack，协调 Esc 仅关闭顶层浮层
  useEffect(() => {
    const id = modalIdRef.current!;
    const unregister = registerModal(id);
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopModal(id)) {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      unregister();
    };
  }, []);

  // 按需拉取当前子代理落盘明细（按复合键隔离避免切换首帧串读；状态流转时静默刷新不闪骨架）
  useEffect(() => {
    let cancelled = false;
    setPersistedState((prev) =>
      prev.key === currentKey
        ? { ...prev, error: null }
        : { key: currentKey, items: [], loading: true, error: null }
    );
    void api
      .forHost(hostId)
      .getSubagentTranscript(flowId, subagentId)
      .then((items) => {
        if (!cancelled) {
          setPersistedState({
            key: currentKey,
            items,
            loading: false,
            error: null,
          });
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setPersistedState((prev) => ({
            key: currentKey,
            items: prev.key === currentKey ? prev.items : [],
            loading: false,
            error: String(err),
          }));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [hostId, flowId, subagentId, currentKey, activeRun?.status]);

  // 切换子代理时重置滚动位置
  useEffect(() => {
    if (bodyRef.current) {
      bodyRef.current.scrollTop = 0;
    }
  }, [subagentId]);

  const entries = useMemo(
    () => mergeSubagentEntries(persistedItems, liveStream),
    [persistedItems, liveStream]
  );

  const status = normalizeSubagentStatus(activeRun?.status ?? (liveStream ? "running" : "stopped"));
  const statusLabel = t(`subagent.status.${status}`);
  const canStop = isSubagentActive(status) && Boolean(onStopSubagent);

  const modelLabel = useMemo(() => {
    if (!activeRun?.model_id && !activeRun?.runtime_id) return "";
    const rt = activeRun.runtime_id
      ? runtimeConfigs?.find((r) => r.runtime_id === activeRun.runtime_id)
      : undefined;
    const mName = activeRun.model_id
      ? rt?.scan?.models.find((m) => m.id === activeRun.model_id)?.display_name ??
        activeRun.model_id
      : "";
    const rtName = activeRun.runtime_id
      ? resolveRuntimeDisplayName(runtimeConfigs, activeRun.runtime_id)
      : "";
    const parts = [rtName, mName, activeRun.reasoning_effort ?? ""].filter(Boolean);
    return parts.join(" · ");
  }, [activeRun, runtimeConfigs]);

  const tokenText = activeRun
    ? formatTokenTotal(activeRun.input_tokens, activeRun.output_tokens)
    : "";

  const handleStop = async () => {
    if (!onStopSubagent || stopping) return;
    setStopping(true);
    try {
      await onStopSubagent(subagentId);
    } finally {
      setStopping(false);
    }
  };

  const targetContainer =
    portalContainer ?? (typeof document !== "undefined" ? document.body : null);
  if (!targetContainer) return null;

  const isPaneScoped = Boolean(portalContainer);

  return createPortal(
    <div
      className={`zf-subagent-drawer-layer ${isPaneScoped ? "is-pane" : "is-viewport"}`}
      role="dialog"
      aria-modal="true"
      aria-label={activeRun?.title || t("subagent.drawerTitle")}
    >
      <div className="zf-subagent-drawer-backdrop" onClick={onClose} />
      <aside className="zf-subagent-drawer-panel">
        <header className="zf-subagent-drawer-head">
          <div className="zf-subagent-drawer-head-main">
            <div className="zf-subagent-drawer-title-row">
              <span className={`zf-subagent-dot is-${status}`} aria-hidden="true" />
              <strong
                className="zf-subagent-drawer-title zf-truncate"
                title={activeRun?.title || subagentId}
              >
                {activeRun?.title || subagentId}
              </strong>
              <span className={`zf-subagent-status-pill is-${status}`}>
                {statusLabel}
              </span>
              <SubagentElapsed
                startedAt={activeRun?.started_at}
                finishedAt={activeRun?.finished_at}
                status={status}
              />
            </div>

            {(modelLabel || (activeRun?.tool_calls_count ?? 0) > 0 || tokenText) && (
              <div className="zf-subagent-drawer-meta zf-tabular">
                {modelLabel && <span>{modelLabel}</span>}
                {(activeRun?.tool_calls_count ?? 0) > 0 && (
                  <span>
                    {t("subagent.toolCallsCount", {
                      count: activeRun!.tool_calls_count,
                    })}
                  </span>
                )}
                {tokenText && <span>{tokenText}</span>}
              </div>
            )}
          </div>

          <div className="zf-subagent-drawer-head-actions">
            {canStop && (
              <button
                type="button"
                className="zf-subagent-drawer-stop"
                disabled={stopping}
                onClick={() => void handleStop()}
              >
                <Square size={10} strokeWidth={1.5} fill="currentColor" aria-hidden="true" />
                <span>{stopping ? t("subagent.stopping") : t("subagent.stop")}</span>
              </button>
            )}
            <button
              type="button"
              className="zf-subagent-drawer-close"
              onClick={onClose}
              aria-label={t("subagent.closeDrawer")}
              title={t("subagent.closeDrawer")}
            >
              <X size={15} strokeWidth={1.5} />
            </button>
          </div>
        </header>

        {siblingRuns.length > 1 && (
          <nav
            className="zf-subagent-drawer-siblings"
            aria-label={t("subagent.switchSibling")}
          >
            {siblingRuns.map((sib) => {
              const sibStatus = normalizeSubagentStatus(sib.status);
              const isSelected = sib.subagent_id === subagentId;
              return (
                <button
                  key={sib.subagent_id}
                  type="button"
                  className={`zf-subagent-sibling-pill ${isSelected ? "is-active" : ""}`.trim()}
                  onClick={() => onSelectSubagent(sib.subagent_id)}
                  aria-current={isSelected ? "true" : undefined}
                >
                  <span className={`zf-subagent-dot is-${sibStatus}`} aria-hidden="true" />
                  <span className="zf-subagent-sibling-label">{sib.title}</span>
                </button>
              );
            })}
          </nav>
        )}

        <div ref={bodyRef} className="zf-subagent-drawer-body">
          {activeRun?.error && (
            <div className="zf-subagent-drawer-error">{activeRun.error}</div>
          )}
          {loadError && (
            <div className="zf-subagent-drawer-error">{loadError}</div>
          )}

          {entries.length === 0 && loading ? (
            <div className="zf-subagent-drawer-empty">
              <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
              <span>{t("subagent.loadingTranscript")}</span>
            </div>
          ) : entries.length === 0 ? (
            <div className="zf-subagent-drawer-empty">
              {activeRun?.summary || t("subagent.emptyTranscript")}
            </div>
          ) : (
            <div className="zf-subagent-drawer-stream">
              {entries.map((entry, idx) => {
                if (entry.kind === "thinking") {
                  return (
                    <DrawerThinkingRow
                      key={entry.id}
                      content={entry.content}
                      streaming={
                        Boolean(liveStream) &&
                        isSubagentActive(status) &&
                        idx === entries.length - 1
                      }
                    />
                  );
                }
                if (entry.kind === "tool") {
                  return <DrawerToolRow key={entry.id} tool={entry.tool} />;
                }
                if (entry.kind === "text") {
                  return (
                    <div
                      key={entry.id}
                      className="zf-assistant-body zf-tl-prose zf-subagent-drawer-prose"
                    >
                      <MarkdownContent content={entry.content} compact />
                    </div>
                  );
                }
                if (entry.kind === "system") {
                  return (
                    <div
                      key={entry.id}
                      className={`zf-subagent-drawer-system ${entry.isError ? "is-error" : ""}`.trim()}
                    >
                      <MarkdownContent content={entry.content} compact />
                    </div>
                  );
                }
                return null;
              })}
            </div>
          )}
        </div>

        {subagentApprovals.length > 0 && (
          <div className="zf-subagent-drawer-footer">
            <InlineApprovalDock
              hostId={hostId}
              workspaceId={workspaceId}
              approvals={subagentApprovals}
              onResolved={onApprovalResolved}
              permissionScopeMode={permissionScopeMode}
              hideNodeBadge
            />
          </div>
        )}
      </aside>
    </div>,
    targetContainer
  );
}

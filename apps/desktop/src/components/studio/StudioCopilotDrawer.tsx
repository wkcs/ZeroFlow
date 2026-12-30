import { useCallback, useEffect, useMemo, useState } from "react";
import yaml from "js-yaml";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowRight,
  Bot,
  Check,
  ChevronDown,
  ChevronUp,
  Code2,
  FolderGit2,
  GitCompare,
  History,
  Loader2,
  Maximize2,
  MessageSquare,
  Minimize2,
  Minus,
  Pencil,
  Plus,
  Sparkles,
  Trash2,
  Wrench,
  X,
} from "lucide-react";
import { useI18n } from "../../i18n";
import type {
  RuntimeView,
  SharedSkill,
  StudioCopilotSessionSummary,
} from "../../types";
import { ChatComposer } from "../chat/ChatComposer";
import { InlineApprovalDock } from "../chat/InlineApprovalDock";
import { MessagesTimeline } from "../chat/MessagesTimeline";
import type { ChatAttachment } from "../chat/chatTypes";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  ListItem,
  Modal,
  NoticeBanner,
  SegmentedControl,
  toast,
} from "../ui";
import {
  bindStudioCopilotSessionWorkflow,
  deleteStudioCopilotSession,
  dismissStudioCopilotProposal,
  ensureStudioCopilotDefaultRuntime,
  interruptStudioCopilot,
  markStudioCopilotProposalApplied,
  queueStudioCopilotMessage,
  removeStudioCopilotQueuedMessage,
  renameStudioCopilotSession,
  selectStudioCopilotSession,
  sendStudioCopilotMessage,
  setStudioCopilotCurrentYaml,
  setStudioCopilotDrawerView,
  setStudioCopilotEffort,
  setStudioCopilotExpanded,
  setStudioCopilotHistoryScope,
  setStudioCopilotProposalExpanded,
  setStudioCopilotRuntimeSelection,
  setStudioCopilotShowYamlPreview,
  startNewStudioCopilotSession,
  submitStudioCopilotApproval,
  useStudioCopilot,
} from "./studioCopilotStore";
import type { StudioEdgeData, StudioNodeData, StudioWorkflowDoc } from "./studioModel";

interface Props {
  open: boolean;
  currentYaml: string;
  runtimeConfigs: RuntimeView[];
  sharedSkills?: SharedSkill[];
  readOnly?: boolean;
  onToggleOpen: (open: boolean) => void;
  onClose: () => void;
  onApplyYaml: (nextYaml: string, mode: "mutate" | "replace") => void;
}

interface NodeDiffItem {
  id: string;
  name: string;
  kind: "added" | "removed" | "modified";
  details: string[];
}

interface EdgeDiffItem {
  key: string;
  source: string;
  target: string;
  output: string;
  kind: "added" | "removed";
}

interface GraphDiffSummary {
  nodes: NodeDiffItem[];
  edges: EdgeDiffItem[];
  metaChanges: string[];
  addedCount: number;
  modifiedCount: number;
  removedCount: number;
}

const QUICK_PROMPTS: { label: string; prompt: string }[] = [
  {
    label: "安全边界审计 + 门禁",
    prompt: "在交付前新增安全边界审计与合规门禁节点，要求强制人工评审通过后才可结束",
  },
  {
    label: "开发节点升级动态并行",
    prompt: "将核心开发实现节点升级为动态并行裂化，开启 Worktree 隔离与 PlanGate 审批",
  },
  {
    label: "开启过夜无人值守自愈",
    prompt: "开启无人值守过夜自愈策略，支持自动退避重试、备用模型降级与阻塞外部告警",
  },
  {
    label: "从零生成微服务交付流",
    prompt: "从零生成微服务工程交付流，包含技术方案设计、并发实现、安全边界审计、自动化测试与灰度发布",
  },
];

function safeParseDoc(raw: string): StudioWorkflowDoc | null {
  try {
    const parsed = yaml.load(raw) as StudioWorkflowDoc | null;
    if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

function computeVisualGraphDiff(
  beforeYaml: string | null,
  afterYaml: string
): GraphDiffSummary | null {
  const afterDoc = safeParseDoc(afterYaml);
  if (!afterDoc) return null;
  const beforeDoc = beforeYaml ? safeParseDoc(beforeYaml) : null;

  const beforeNodes = new Map<string, StudioNodeData>(
    (beforeDoc?.nodes ?? []).map((n) => [n.id, n])
  );
  const afterNodes = new Map<string, StudioNodeData>(
    (afterDoc.nodes ?? []).map((n) => [n.id, n])
  );

  const nodeDiffs: NodeDiffItem[] = [];
  for (const [id, n] of afterNodes.entries()) {
    const prev = beforeNodes.get(id);
    if (!prev) {
      const details: string[] = [];
      if (n.dynamic) details.push("dynamic: true");
      if (n.review_gate) details.push("含人工评审门禁");
      if (n.worktree && n.worktree !== "none" && n.worktree !== "inherit") {
        details.push(`worktree: ${n.worktree}`);
      }
      if (n.artifacts?.length) {
        details.push(`${n.artifacts.length} 个交付件`);
      }
      nodeDiffs.push({ id, name: n.name || id, kind: "added", details });
    } else {
      const details: string[] = [];
      if ((prev.name || "") !== (n.name || "")) details.push(`名称: ${prev.name} → ${n.name}`);
      if (Boolean(prev.dynamic) !== Boolean(n.dynamic)) {
        details.push(`动态裂化: ${prev.dynamic ? "开" : "关"} → ${n.dynamic ? "开" : "关"}`);
      }
      if (Boolean(prev.review_gate) !== Boolean(n.review_gate)) {
        details.push(`人工门禁: ${prev.review_gate ? "开" : "关"} → ${n.review_gate ? "开" : "关"}`);
      }
      if ((prev.agent || "") !== (n.agent || "")) {
        details.push(`Agent: ${prev.agent || "跟随会话"} → ${n.agent || "跟随会话"}`);
      }
      if ((prev.runtime || "") !== (n.runtime || "")) {
        details.push(`Runtime: ${prev.runtime || "跟随会话"} → ${n.runtime || "跟随会话"}`);
      }
      if ((prev.model || "") !== (n.model || "")) {
        details.push(`Model: ${prev.model || "跟随会话"} → ${n.model || "跟随会话"}`);
      }
      if ((prev.worktree || "inherit") !== (n.worktree || "inherit")) {
        details.push(`Worktree: ${prev.worktree || "inherit"} → ${n.worktree || "inherit"}`);
      }
      if (details.length > 0) {
        nodeDiffs.push({ id, name: n.name || id, kind: "modified", details });
      }
    }
  }

  for (const [id, prev] of beforeNodes.entries()) {
    if (!afterNodes.has(id)) {
      nodeDiffs.push({
        id,
        name: prev.name || id,
        kind: "removed",
        details: ["从当前工作流拓扑中移除并自动桥接上下游"],
      });
    }
  }

  const edgeKey = (e: StudioEdgeData) => `${e.source}:${e.source_output || "next"}->${e.target}`;
  const beforeEdges = new Map<string, StudioEdgeData>(
    (beforeDoc?.edges ?? []).map((e) => [edgeKey(e), e])
  );
  const afterEdges = new Map<string, StudioEdgeData>(
    (afterDoc.edges ?? []).map((e) => [edgeKey(e), e])
  );

  const edgeDiffs: EdgeDiffItem[] = [];
  for (const [k, e] of afterEdges.entries()) {
    if (!beforeEdges.has(k)) {
      edgeDiffs.push({
        key: k,
        source: e.source,
        target: e.target,
        output: e.source_output || "next",
        kind: "added",
      });
    }
  }
  for (const [k, e] of beforeEdges.entries()) {
    if (!afterEdges.has(k)) {
      edgeDiffs.push({
        key: k,
        source: e.source,
        target: e.target,
        output: e.source_output || "next",
        kind: "removed",
      });
    }
  }

  const metaChanges: string[] = [];
  const beforeObj = beforeDoc as unknown as Record<string, unknown> | null;
  const afterObj = afterDoc as unknown as Record<string, unknown>;
  const beforeProfile = String(beforeObj?.autonomy_profile ?? "standard");
  const afterProfile = String(afterObj?.autonomy_profile ?? "standard");
  if (beforeDoc && beforeProfile !== afterProfile) {
    metaChanges.push(`介入档位：${beforeProfile} → ${afterProfile}`);
  } else if (!beforeDoc && afterProfile !== "standard") {
    metaChanges.push(`介入档位：${afterProfile}`);
  }

  const afterRes = afterObj?.resilience as Record<string, unknown> | undefined;
  const beforeRes = beforeObj?.resilience as Record<string, unknown> | undefined;
  if (afterRes && JSON.stringify(beforeRes ?? {}) !== JSON.stringify(afterRes ?? {})) {
    metaChanges.push(`容错自愈：重试 ${String(afterRes.max_auto_retries ?? 0)} 次`);
  }

  return {
    nodes: nodeDiffs,
    edges: edgeDiffs,
    metaChanges,
    addedCount: nodeDiffs.filter((n) => n.kind === "added").length,
    modifiedCount: nodeDiffs.filter((n) => n.kind === "modified").length,
    removedCount: nodeDiffs.filter((n) => n.kind === "removed").length,
  };
}

/**
 * 编排工坊右下角悬浮智能体气泡 + 类项目对话悬浮窗口。
 * 后端在 ZeroFlow 内置工作区（`$ZEROFLOW_HOME/studio_workspace/`）中携带内置 `zf-workflow-studio` 技能运行。
 * 对话状态、流式进度与提案托管于 `studioCopilotStore`，切页/刷新/重启后均可无损接续。
 */
export function StudioCopilotDrawer({
  open,
  currentYaml,
  runtimeConfigs,
  sharedSkills = [],
  readOnly = false,
  onToggleOpen,
  onClose,
  onApplyYaml,
}: Props) {
  const { formatRelativeTime } = useI18n();
  const {
    sessionId,
    expanded,
    drawerView,
    historyScope,
    historyLoading,
    summaries,
    activeMeta,
    currentWorkflow,
    messages,
    liveTurn,
    isBusy,
    anyBusy,
    otherBusyCount,
    queuedMessages,
    workspaceDir,
    proposal,
    proposalExpanded,
    showYamlPreview,
    anyUnreadProposal,
    pendingApprovals,
    anyPendingApprovals,
    selectedRuntimeId,
    selectedModelId,
    selectedEffort,
  } = useStudioCopilot();

  const [renamingSessionId, setRenamingSessionId] = useState<string | null>(null);
  const [renamingTitle, setRenamingTitle] = useState("");
  const [savingRename, setSavingRename] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<StudioCopilotSessionSummary | null>(null);
  const [deletingSession, setDeletingSession] = useState(false);

  // 同步当前画布 YAML 给全局 store，确保排队消息在组件卸载期间出队仍携带最新草稿
  useEffect(() => {
    setStudioCopilotCurrentYaml(currentYaml);
  }, [currentYaml]);

  // 当运行时列表首次就绪且尚未选择时自动补默认
  useEffect(() => {
    ensureStudioCopilotDefaultRuntime(runtimeConfigs);
  }, [runtimeConfigs]);

  const graphDiff = useMemo(() => {
    if (!proposal || !proposal.valid) return null;
    return computeVisualGraphDiff(proposal.baseYaml, proposal.proposedYaml);
  }, [proposal]);

  const visibleHistoryItems = useMemo(() => {
    if (historyScope === "all" || !currentWorkflow.workflowId) {
      return summaries;
    }
    return summaries.filter((s) => s.workflow_id === currentWorkflow.workflowId);
  }, [summaries, historyScope, currentWorkflow.workflowId]);

  const effectiveScope: "workflow" | "all" =
    currentWorkflow.workflowId ? historyScope : "all";

  // 判断当前展示会话是否正式绑定了与画布不同的另一工作流（用于展示安静的跨流提示条）
  const boundOtherWorkflow = useMemo(() => {
    if (!activeMeta || activeMeta.is_draft || !activeMeta.workflow_id) return null;
    if (!currentWorkflow.workflowId) return null;
    if (activeMeta.workflow_id === currentWorkflow.workflowId) return null;
    return {
      id: activeMeta.workflow_id,
      name: activeMeta.workflow_name || activeMeta.workflow_id,
    };
  }, [activeMeta, currentWorkflow.workflowId]);

  const headerWorkflowLabel =
    activeMeta?.workflow_name ||
    activeMeta?.workflow_id ||
    currentWorkflow.workflowName ||
    currentWorkflow.workflowId ||
    "未绑定";

  const handleSend = useCallback(
    async ({ text, attachments }: { text: string; attachments: ChatAttachment[] }) => {
      await sendStudioCopilotMessage({
        text,
        attachments,
        currentYaml,
      });
    },
    [currentYaml]
  );

  const handleQueueMessage = useCallback(
    (payload: { text: string; attachments: ChatAttachment[] }) => {
      queueStudioCopilotMessage(payload);
    },
    []
  );

  const handleInterrupt = useCallback(() => {
    interruptStudioCopilot();
  }, []);

  const handleNewSession = useCallback(() => {
    startNewStudioCopilotSession();
  }, []);

  const handleOpenHistoryToggle = useCallback(() => {
    setStudioCopilotDrawerView(drawerView === "history" ? "chat" : "history");
  }, [drawerView]);

  const handleStartRename = useCallback((item: StudioCopilotSessionSummary) => {
    setRenamingSessionId(item.session_id);
    setRenamingTitle(item.title);
  }, []);

  const handleCommitRename = useCallback(async () => {
    if (!renamingSessionId) return;
    const cleaned = renamingTitle.trim();
    if (!cleaned) {
      toast.warn("会话标题不能为空");
      return;
    }
    setSavingRename(true);
    try {
      await renameStudioCopilotSession(renamingSessionId, cleaned);
      setRenamingSessionId(null);
      setRenamingTitle("");
    } catch (err) {
      toast.err(`重命名失败：${String(err)}`);
    } finally {
      setSavingRename(false);
    }
  }, [renamingSessionId, renamingTitle]);

  const handleConfirmDelete = useCallback(async () => {
    if (!deleteTarget) return;
    setDeletingSession(true);
    try {
      await deleteStudioCopilotSession(deleteTarget.session_id);
      setDeleteTarget(null);
    } catch (err) {
      toast.err(`删除会话失败：${String(err)}`);
    } finally {
      setDeletingSession(false);
    }
  }, [deleteTarget]);

  const handleApplyProposal = useCallback(() => {
    if (!proposal || !proposal.valid) return;
    if (readOnly) {
      toast.warn("当前为只读内置模板，请先在顶栏点击「派生副本」后再应用修改");
      return;
    }
    onApplyYaml(proposal.proposedYaml, "mutate");
    markStudioCopilotProposalApplied();
    // 若当前会话尚未绑定正式工作流且提案 YAML 含有效 id，自动绑定
    if (currentWorkflow.workflowId && !activeMeta?.workflow_id) {
      void bindStudioCopilotSessionWorkflow({
        workflowId: currentWorkflow.workflowId,
        workflowName: currentWorkflow.workflowName,
        entryKey: currentWorkflow.entryKey,
        isDraft: currentWorkflow.isDraft,
      });
    }
    toast.ok("已将提案应用到画布（支持撤销）");
  }, [activeMeta?.workflow_id, currentWorkflow, onApplyYaml, proposal, readOnly]);

  const handleToggleBubble = () => {
    onToggleOpen(!open);
  };

  return (
    <>
      {/* 悬浮智能体对话窗口 */}
      {open && (
        <div
          className={`zf-studio-copilot-popover zf-popover-in ${expanded ? "is-expanded" : ""}`.trim()}
          role="dialog"
          aria-label="编排工坊智能体助手"
        >
          <div className="zf-studio-copilot-header">
            <div className="zf-studio-copilot-header-left">
              <span className="zf-studio-copilot-avatar">
                <Bot size={14} strokeWidth={1.7} />
              </span>
              <strong>编排助手</strong>
              <Badge
                variant={activeMeta?.workflow_id || currentWorkflow.workflowId ? "accent" : "neutral"}
                title={
                  activeMeta?.workflow_id
                    ? `会话归属工作流：${activeMeta.workflow_id}`
                    : currentWorkflow.workflowId
                    ? `当前画布工作流：${currentWorkflow.workflowId}`
                    : "未绑定工作流"
                }
              >
                {headerWorkflowLabel}
              </Badge>
              <span
                className="zf-studio-copilot-ws-pill zf-mono"
                title={`内置隔离工作区：${workspaceDir}`}
              >
                <FolderGit2 size={11} />
                隔离区
              </span>
            </div>
            <div className="zf-studio-copilot-header-actions">
              <Button
                variant={drawerView === "history" ? "secondary" : "ghost"}
                size="icon"
                title={
                  otherBusyCount > 0
                    ? `历史会话（另有 ${otherBusyCount} 个会话正在后台运行）`
                    : "历史会话"
                }
                aria-label="历史会话"
                onClick={handleOpenHistoryToggle}
              >
                <span className="zf-studio-copilot-icon-wrap">
                  <History size={13} strokeWidth={1.6} />
                  {otherBusyCount > 0 && (
                    <span className="zf-studio-copilot-mini-dot" aria-hidden="true" />
                  )}
                </span>
              </Button>
              <Button
                variant="ghost"
                size="icon"
                title="新对话（保留当前会话到历史）"
                aria-label="新对话"
                onClick={handleNewSession}
              >
                <Plus size={14} strokeWidth={1.6} />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                title={expanded ? "还原尺寸" : "放大窗口"}
                aria-label={expanded ? "还原尺寸" : "放大窗口"}
                onClick={() => setStudioCopilotExpanded(!expanded)}
              >
                {expanded ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
              </Button>
              <Button
                variant="ghost"
                size="icon"
                title="收起到气泡"
                aria-label="收起"
                onClick={onClose}
              >
                <X size={14} />
              </Button>
            </div>
          </div>

          {drawerView === "history" ? (
            <div className="zf-studio-copilot-history">
              <div className="zf-studio-copilot-history-toolbar">
                <SegmentedControl
                  size="sm"
                  value={effectiveScope}
                  onChange={(v) => setStudioCopilotHistoryScope(v as "workflow" | "all")}
                  options={
                    currentWorkflow.workflowId
                      ? [
                          { value: "workflow", label: "当前工作流" },
                          { value: "all", label: "全部会话" },
                        ]
                      : [{ value: "all", label: "全部会话" }]
                  }
                />
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => setStudioCopilotDrawerView("chat")}
                >
                  <ArrowLeft size={12} /> 返回对话
                </Button>
              </div>

              <div className="zf-studio-copilot-history-list">
                {historyLoading && visibleHistoryItems.length === 0 ? (
                  <div className="zf-studio-copilot-history-loading">
                    <Loader2 size={14} className="zf-spin" />
                    <span>加载历史会话中…</span>
                  </div>
                ) : visibleHistoryItems.length === 0 ? (
                  <EmptyState
                    icon={<MessageSquare size={18} strokeWidth={1.5} />}
                    title={
                      effectiveScope === "workflow"
                        ? "当前工作流暂无历史对话"
                        : "暂无历史对话"
                    }
                    description="发起的新对话会自动保留在这里，按工作流归类且可随时恢复或删除。"
                    action={
                      <Button variant="primary" size="sm" onClick={handleNewSession}>
                        <Plus size={13} /> 开始新对话
                      </Button>
                    }
                  />
                ) : (
                  visibleHistoryItems.map((item) => {
                    const isCurrent = item.session_id === sessionId;
                    const isRenaming = renamingSessionId === item.session_id;
                    const relTime = formatRelativeTime(item.updated_at);
                    const wfLabel =
                      item.workflow_name || item.workflow_id || "未绑定";
                    return (
                      <ListItem
                        key={item.session_id}
                        bordered
                        selected={isCurrent}
                        className="zf-studio-copilot-history-item"
                        onClick={() => {
                          if (!isRenaming) {
                            void selectStudioCopilotSession(item.session_id);
                          }
                        }}
                        leading={
                          item.busy ? (
                            <span
                              className="zf-studio-nav-busy-dot"
                              title="运行中"
                              aria-label="运行中"
                            />
                          ) : item.has_proposal ? (
                            <span
                              className="zf-studio-nav-unread-dot"
                              title="包含变更提案"
                              aria-label="包含变更提案"
                            />
                          ) : undefined
                        }
                        title={
                          isRenaming ? (
                            <div
                              className="zf-studio-copilot-rename-row"
                              onClick={(e) => e.stopPropagation()}
                            >
                              <Input
                                autoFocus
                                value={renamingTitle}
                                maxLength={80}
                                disabled={savingRename}
                                onChange={(e) => setRenamingTitle(e.target.value)}
                                onKeyDown={(e) => {
                                  if (e.key === "Enter") {
                                    e.preventDefault();
                                    void handleCommitRename();
                                  } else if (e.key === "Escape") {
                                    setRenamingSessionId(null);
                                    setRenamingTitle("");
                                  }
                                }}
                              />
                              <Button
                                variant="primary"
                                size="icon"
                                title="保存标题"
                                aria-label="保存标题"
                                disabled={savingRename}
                                onClick={() => void handleCommitRename()}
                              >
                                <Check size={12} />
                              </Button>
                              <Button
                                variant="ghost"
                                size="icon"
                                title="取消重命名"
                                aria-label="取消重命名"
                                disabled={savingRename}
                                onClick={() => {
                                  setRenamingSessionId(null);
                                  setRenamingTitle("");
                                }}
                              >
                                <X size={12} />
                              </Button>
                            </div>
                          ) : (
                            <span
                              className="zf-studio-copilot-history-title"
                              title={item.title}
                            >
                              {item.title}
                            </span>
                          )
                        }
                        subtitle={
                          <span className="zf-studio-copilot-history-meta">
                            {effectiveScope === "all" && (
                              <Badge
                                variant={item.workflow_id ? "neutral" : "accent"}
                              >
                                {wfLabel}
                              </Badge>
                            )}
                            <span className="zf-tabular">{relTime}</span>
                            <span className="zf-tabular">
                              {item.turn_count} 轮
                            </span>
                            {item.is_draft && <span>草稿</span>}
                          </span>
                        }
                        trailing={
                          !isRenaming ? (
                            <div
                              className="zf-studio-copilot-history-actions"
                              onClick={(e) => e.stopPropagation()}
                            >
                              <Button
                                variant="ghost"
                                size="icon"
                                title="重命名会话"
                                aria-label="重命名会话"
                                onClick={() => handleStartRename(item)}
                              >
                                <Pencil size={12} strokeWidth={1.6} />
                              </Button>
                              <Button
                                variant="ghost"
                                size="icon"
                                title="删除会话"
                                aria-label="删除会话"
                                onClick={() => setDeleteTarget(item)}
                              >
                                <Trash2 size={12} strokeWidth={1.6} />
                              </Button>
                            </div>
                          ) : undefined
                        }
                      />
                    );
                  })
                )}
              </div>
            </div>
          ) : (
            <>
              {/* 跨工作流提示条：当用户主动打开了绑定其他工作流的历史会话时防止误改 */}
              {boundOtherWorkflow && (
                <div className="zf-studio-copilot-notice-wrap">
                  <NoticeBanner
                    tone="info"
                    icon={<GitCompare size={13} strokeWidth={1.6} />}
                    action={
                      <Button
                        variant="secondary"
                        size="xs"
                        onClick={handleNewSession}
                      >
                        为当前工作流新建
                      </Button>
                    }
                  >
                    此对话关联「{boundOtherWorkflow.name}」，当前画布为「
                    {currentWorkflow.workflowName || currentWorkflow.workflowId}」。
                  </NoticeBanner>
                </div>
              )}

              {/* 对话时间线（与项目会话共用 MessagesTimeline） */}
              <div className="zf-studio-copilot-timeline">
            {messages.length === 0 && !liveTurn ? (
              <div className="zf-studio-copilot-empty">
                <div className="zf-studio-copilot-empty-icon">
                  <Sparkles size={18} strokeWidth={1.6} />
                </div>
                <div className="zf-studio-copilot-empty-title">在内置编排工作区中编辑画布</div>
                <div className="zf-studio-copilot-empty-desc">
                  助手持有 <code>zf-workflow-studio</code> 技能与当前环境资产清单，可直接读取并修改{" "}
                  <code>draft.workflow.yaml</code>。
                </div>
                <div className="zf-studio-copilot-quick-grid">
                  {QUICK_PROMPTS.map((q) => (
                    <button
                      key={q.label}
                      type="button"
                      className="zf-copilot-chip"
                      disabled={isBusy}
                      onClick={() => void handleSend({ text: q.prompt, attachments: [] })}
                    >
                      {q.label}
                    </button>
                  ))}
                </div>
              </div>
            ) : (
              <MessagesTimeline
                items={messages}
                liveTurn={liveTurn}
                emptyTitle="开始编排对话"
                runtimeConfigs={runtimeConfigs}
                readOnly
              />
            )}
          </div>

          {/* 可视化画布变更提案停靠卡片 */}
          {proposal && (
            <Card
              variant="subtle"
              padding="none"
              radius="md"
              className={`zf-studio-copilot-proposal ${!proposal.valid ? "is-invalid" : ""} ${
                proposal.applied ? "is-applied" : ""
              }`.trim()}
            >
              <button
                type="button"
                className="zf-studio-copilot-proposal-bar"
                onClick={() => setStudioCopilotProposalExpanded(!proposalExpanded)}
              >
                <span className="zf-copilot-diff-title">
                  {!proposal.valid ? (
                    <AlertTriangle size={13} style={{ color: "var(--zf-err)" }} />
                  ) : proposal.applied ? (
                    <Check size={13} style={{ color: "var(--zf-ok)" }} />
                  ) : (
                    <GitCompare size={13} style={{ color: "var(--zf-accent)" }} />
                  )}
                  <span>
                    {!proposal.valid
                      ? "草稿校验未通过"
                      : proposal.applied
                      ? "提案已应用到画布"
                      : "工作流变更提案"}
                  </span>
                </span>
                <span className="zf-copilot-diff-badges">
                  {proposal.valid && graphDiff && (
                    <>
                      {graphDiff.addedCount > 0 && <Badge variant="ok">+{graphDiff.addedCount}</Badge>}
                      {graphDiff.modifiedCount > 0 && <Badge variant="warn">~{graphDiff.modifiedCount}</Badge>}
                      {graphDiff.removedCount > 0 && <Badge variant="err">-{graphDiff.removedCount}</Badge>}
                    </>
                  )}
                  {proposalExpanded ? <ChevronDown size={13} /> : <ChevronUp size={13} />}
                </span>
              </button>

              {proposalExpanded && (
                <div className="zf-studio-copilot-proposal-body">
                  {!proposal.valid && proposal.error && (
                    <div className="zf-copilot-warning-item">
                      <AlertTriangle size={12} />
                      <span>{proposal.error}</span>
                    </div>
                  )}
                  {proposal.warnings.length > 0 && (
                    <div className="zf-copilot-warnings">
                      {proposal.warnings.map((w, i) => (
                        <div key={i} className="zf-copilot-warning-item">
                          <AlertTriangle size={12} />
                          <span>{w}</span>
                        </div>
                      ))}
                    </div>
                  )}
                  {graphDiff && graphDiff.nodes.length > 0 && (
                    <div className="zf-copilot-diff-list">
                      {graphDiff.nodes.map((nd) => (
                        <div key={`${nd.kind}-${nd.id}`} className={`zf-copilot-diff-node is-${nd.kind}`}>
                          <div className="zf-copilot-diff-node-head">
                            <span className="zf-copilot-diff-op">
                              {nd.kind === "added" ? <Plus size={12} /> : nd.kind === "removed" ? <Minus size={12} /> : "~"}
                            </span>
                            <strong>{nd.name}</strong>
                            <code className="zf-mono zf-studio-id-chip">{nd.id}</code>
                          </div>
                          {nd.details.length > 0 && (
                            <div className="zf-copilot-diff-node-details">
                              {nd.details.map((d, idx) => (
                                <span key={idx} className="zf-copilot-detail-tag">
                                  {d}
                                </span>
                              ))}
                            </div>
                          )}
                        </div>
                      ))}
                    </div>
                  )}
                  {graphDiff && graphDiff.edges.length > 0 && (
                    <div className="zf-copilot-edge-diffs">
                      {graphDiff.edges.slice(0, 8).map((ed) => (
                        <div key={`${ed.kind}-${ed.key}`} className={`zf-copilot-edge-item is-${ed.kind}`}>
                          <span className="zf-copilot-edge-sign">{ed.kind === "added" ? "+" : "-"}</span>
                          <code className="zf-mono">{ed.source}</code>
                          <ArrowRight size={11} />
                          <code className="zf-mono">{ed.target}</code>
                        </div>
                      ))}
                    </div>
                  )}

                  <div className="zf-copilot-yaml-toggle-row">
                    <Button
                      variant="ghost"
                      size="xs"
                      onClick={() => setStudioCopilotShowYamlPreview(!showYamlPreview)}
                    >
                      <Code2 size={12} />
                      {showYamlPreview ? "收起 YAML" : "查看 YAML"}
                    </Button>
                    <Badge variant="neutral" mono>
                      {proposal.engineUsed}
                    </Badge>
                  </div>
                  {showYamlPreview && (
                    <pre className="zf-copilot-yaml-pre zf-mono">{proposal.proposedYaml}</pre>
                  )}

                  <div className="zf-copilot-diff-footer">
                    <Button variant="ghost" size="xs" onClick={() => dismissStudioCopilotProposal()}>
                      关闭提案
                    </Button>
                    {proposal.valid ? (
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={proposal.applied}
                        onClick={handleApplyProposal}
                      >
                        <Check size={13} /> {proposal.applied ? "已应用" : "应用到画布"}
                      </Button>
                    ) : (
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={isBusy}
                        onClick={() =>
                          void handleSend({
                            text: `刚才的 draft.workflow.yaml 静态校验失败，错误信息如下，请修正使其通过 zeroflow/v1 校验：\n${proposal.error ?? "未知错误"}`,
                            attachments: [],
                          })
                        }
                      >
                        <Wrench size={13} /> 让助手修复
                      </Button>
                    )}
                  </div>
                </div>
              )}
            </Card>
          )}

          {/* 独立轻量提问与权限审批卡片（不写入业务工作区决策收件箱） */}
          {pendingApprovals.length > 0 && (
            <InlineApprovalDock
              workspaceId="_studio_workspace"
              approvals={pendingApprovals}
              onResolved={async () => {}}
              onSubmitVerdict={submitStudioCopilotApproval}
              permissionScopeMode="session"
              hideNodeBadge
            />
          )}

          {/* 底部输入区（与项目会话共用 ChatComposer） */}
          <div className="zf-studio-copilot-composer">
            <ChatComposer
              runtimeConfigs={runtimeConfigs}
              selectedRuntimeId={selectedRuntimeId}
              selectedModelId={selectedModelId}
              selectedEffort={selectedEffort}
              sharedSkills={sharedSkills}
              onSelectModel={(rt, model, eff) => {
                setStudioCopilotRuntimeSelection(rt, model, eff);
              }}
              onSelectEffort={setStudioCopilotEffort}
              onSend={handleSend}
              onClearSession={handleNewSession}
              onInterrupt={handleInterrupt}
              isBusy={isBusy}
              queuedMessages={queuedMessages}
              onQueueMessage={handleQueueMessage}
              onRemoveQueued={removeStudioCopilotQueuedMessage}
            />
          </div>
            </>
          )}
        </div>
      )}

      {/* 删除历史会话确认弹窗 */}
      <Modal
        open={deleteTarget !== null}
        onClose={() => {
          if (!deletingSession) setDeleteTarget(null);
        }}
        title="删除历史会话"
        footer={
          <>
            <Button
              variant="ghost"
              disabled={deletingSession}
              onClick={() => setDeleteTarget(null)}
            >
              取消
            </Button>
            <Button
              variant="danger"
              disabled={deletingSession}
              onClick={() => void handleConfirmDelete()}
            >
              <Trash2 size={13} /> {deletingSession ? "删除中…" : "删除"}
            </Button>
          </>
        }
      >
        <p style={{ margin: 0, lineHeight: 1.6 }}>
          {deleteTarget?.busy
            ? `会话「${deleteTarget.title}」正在运行中。删除将立即中止当前推理并永久移除其对话记录与草稿快照。`
            : `确认永久删除会话「${deleteTarget?.title ?? ""}」？删除后无法恢复。`}
        </p>
      </Modal>

      {/* 画布右下角悬浮智能体气泡 */}
      <button
        type="button"
        className={`zf-studio-copilot-fab ${open ? "is-open" : ""} ${anyBusy ? "is-busy" : ""}`.trim()}
        title={
          open
            ? "收起编排助手"
            : anyBusy
            ? "打开编排助手（有会话正在运行中）"
            : "打开编排助手（在内置工作区中编辑画布）"
        }
        aria-label="编排助手"
        onClick={handleToggleBubble}
      >
        {isBusy ? (
          <Loader2 size={20} strokeWidth={1.8} className="zf-spin" />
        ) : open ? (
          <ChevronDown size={20} strokeWidth={1.8} />
        ) : (
          <Bot size={20} strokeWidth={1.8} />
        )}
        {(anyUnreadProposal || anyPendingApprovals || otherBusyCount > 0) && !open && (
          <span className="zf-studio-copilot-fab-dot" aria-hidden="true" />
        )}
      </button>
    </>
  );
}

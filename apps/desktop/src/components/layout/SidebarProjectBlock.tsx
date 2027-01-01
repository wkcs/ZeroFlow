import type { MouseEvent as ReactMouseEvent } from "react";
import {
  Archive,
  ArchiveRestore,
  Folder,
  FolderOpen,
  GitBranch,
  MessageSquare,
  Plus,
  Settings2,
  Trash2,
} from "lucide-react";
import { useI18n } from "../../i18n";
import { getSessionDisplayTitle } from "../../utils/sessionTitle";
import { resolveFlowDisplayStatus } from "../ui";
import {
  LOCAL_HOST_ID,
  type FlowOverview,
  type FlowRecord,
  type HostId,
  type HostRecord,
  type WorkspaceRecord,
} from "../../types";

export interface SidebarProjectBlockProps {
  hostId: HostId;
  workspace: WorkspaceRecord;
  hosts: HostRecord[];
  activeHostId: HostId;
  activeWsId: string | null;
  activeFlowId: string | null;
  tab: string;
  sidebarCollapsed: boolean;
  collapsedProjects: Record<string, boolean>;
  expandedMoreProjects: Record<string, boolean>;
  flowsByWsKey: Record<string, FlowRecord[]>;
  overviewByFlowId: Map<string, FlowOverview>;
  showArchived: boolean;
  filterNeedle: string;
  defaultVisibleSessions: number;
  makeWsKey: (hostId: HostId, wsId: string) => string;
  isPlainChatFlow: (flow: FlowRecord) => boolean;
  statusDotClass: (status: string) => string | null;
  formatRelativeTime: (iso: string) => string;
  shortenWorktreeBranch: (branch: string, maxLen?: number) => string;
  runWithStudioGuard: (fn: () => void) => void;
  setActiveHostId: (hostId: HostId) => void;
  setActiveWsId: (wsId: string) => void;
  setActiveFlowId: (flowId: string | null) => void;
  setTab: (tab: "flow") => void;
  setCollapsedProjects: (updater: (prev: Record<string, boolean>) => Record<string, boolean>) => void;
  setExpandedMoreProjects: (updater: (prev: Record<string, boolean>) => Record<string, boolean>) => void;
  openNewSessionModal: (hostId: HostId, wsId: string) => void;
  openWorkspaceConfig: (hostId: HostId, ws: WorkspaceRecord, tab?: "general" | "worktree") => void;
  onRequestDeleteWorkspace: (hostId: HostId, ws: WorkspaceRecord) => void;
  onToggleArchiveSession: (hostId: HostId, wsId: string, flow: FlowRecord) => void;
  onRequestDeleteSession: (hostId: HostId, wsId: string, flow: FlowRecord) => void;
  attachProjectContextMenu: (
    e: ReactMouseEvent,
    hostId: HostId,
    ws: WorkspaceRecord,
    isCollapsed: boolean,
    collapsedSidebar: boolean
  ) => void;
  attachSessionContextMenu: (
    e: ReactMouseEvent,
    hostId: HostId,
    ws: WorkspaceRecord,
    flow: FlowRecord,
    title: string,
    isSelected: boolean,
    isArchived: boolean
  ) => void;
}

/** 侧边栏单项目折叠块（支持多机分组、Worktree 分支微标、归档筛选与上下文菜单）。 */
export function SidebarProjectBlock(props: SidebarProjectBlockProps) {
  const { t } = useI18n();
  const {
    hostId,
    workspace: ws,
    hosts,
    activeHostId,
    activeWsId,
    activeFlowId,
    tab,
    sidebarCollapsed,
    collapsedProjects,
    expandedMoreProjects,
    flowsByWsKey,
    overviewByFlowId,
    showArchived,
    filterNeedle,
    defaultVisibleSessions,
    makeWsKey,
    isPlainChatFlow,
    statusDotClass,
    formatRelativeTime,
    shortenWorktreeBranch,
    runWithStudioGuard,
    setActiveHostId,
    setActiveWsId,
    setActiveFlowId,
    setTab,
    setCollapsedProjects,
    setExpandedMoreProjects,
    openNewSessionModal,
    openWorkspaceConfig,
    onRequestDeleteWorkspace,
    onToggleArchiveSession,
    onRequestDeleteSession,
    attachProjectContextMenu,
    attachSessionContextMenu,
  } = props;

  const wsKey = makeWsKey(hostId, ws.id);
  const isProjectActive = activeHostId === hostId && activeWsId === ws.id;
  const isCollapsed = Boolean(collapsedProjects[wsKey]);
  const allFlows = flowsByWsKey[wsKey] ?? [];
  const visibleCandidates = allFlows.filter((f) => {
    if (!showArchived && f.status === "archived") return false;
    if (!filterNeedle) return true;
    const title = getSessionDisplayTitle(f).toLowerCase();
    return (
      title.includes(filterNeedle) ||
      f.workflow_name.toLowerCase().includes(filterNeedle) ||
      f.flow_id.toLowerCase().includes(filterNeedle) ||
      (f.worktree_branch ?? "").toLowerCase().includes(filterNeedle)
    );
  });

  const showAll = Boolean(expandedMoreProjects[wsKey]) || Boolean(filterNeedle);
  const shownFlows = showAll
    ? visibleCandidates
    : visibleCandidates.slice(0, defaultVisibleSessions);
  const remainingCount = Math.max(0, visibleCandidates.length - shownFlows.length);
  const hostLabel =
    hostId === LOCAL_HOST_ID
      ? ""
      : `[${hosts.find((h) => h.id === hostId)?.name ?? hostId}] `;

  if (sidebarCollapsed) {
    return (
      <button
        key={wsKey}
        type="button"
        title={`${hostLabel}${ws.name}\n${ws.root_path}`}
        className={`zf-nav-item ${isProjectActive ? "is-active" : ""}`.trim()}
        onContextMenu={(e) => attachProjectContextMenu(e, hostId, ws, isCollapsed, true)}
        onClick={() => {
          runWithStudioGuard(() => {
            setActiveHostId(hostId);
            setActiveWsId(ws.id);
            const firstFlow =
              allFlows.find((f) => f.status !== "archived") ?? allFlows[0] ?? null;
            if (firstFlow) {
              setActiveFlowId(firstFlow.flow_id);
              setTab("flow");
            }
          });
        }}
      >
        <span className="zf-nav-item-main">
          <Folder size={15} style={{ flexShrink: 0 }} />
        </span>
      </button>
    );
  }

  return (
    <div key={wsKey} className="zf-project-block">
      <div
        className={`zf-project-row ${isProjectActive ? "is-active" : ""}`.trim()}
        onContextMenu={(e) => attachProjectContextMenu(e, hostId, ws, isCollapsed, false)}
      >
        <button
          type="button"
          className="zf-project-row-main"
          title={`${hostLabel}${ws.name}\n${ws.root_path}`}
          onClick={() => {
            if (!activeFlowId) {
              setActiveHostId(hostId);
              setActiveWsId(ws.id);
            }
            setCollapsedProjects((prev) => ({
              ...prev,
              [wsKey]: !prev[wsKey],
            }));
          }}
        >
          {isCollapsed ? (
            <Folder size={14} className="zf-project-folder-icon" />
          ) : (
            <FolderOpen size={14} className="zf-project-folder-icon" />
          )}
          <span className="zf-project-name">{ws.name}</span>
        </button>

        <div className="zf-project-row-actions">
          <button
            type="button"
            className="zf-sidebar-icon-btn"
            title={`在「${ws.name}」中新建会话`}
            aria-label={`在 ${ws.name} 中新建会话`}
            onClick={(e) => {
              e.stopPropagation();
              setActiveHostId(hostId);
              setActiveWsId(ws.id);
              openNewSessionModal(hostId, ws.id);
            }}
          >
            <Plus size={13} />
          </button>
          <button
            type="button"
            className="zf-sidebar-icon-btn"
            title={`配置项目「${ws.name}」`}
            aria-label={`配置项目 ${ws.name}`}
            onClick={(e) => {
              e.stopPropagation();
              openWorkspaceConfig(hostId, ws, "general");
            }}
          >
            <Settings2 size={12} />
          </button>
          <button
            type="button"
            className="zf-sidebar-icon-btn is-danger"
            title={`${t("nav.deleteProject")}「${ws.name}」`}
            aria-label={`${t("nav.deleteProject")} ${ws.name}`}
            onClick={(e) => {
              e.stopPropagation();
              onRequestDeleteWorkspace(hostId, ws);
            }}
          >
            <Trash2 size={12} />
          </button>
        </div>
      </div>

      {!isCollapsed && (
        <div className="zf-project-sessions">
          {shownFlows.length === 0 ? (
            <button
              type="button"
              className="zf-session-empty-action"
              onClick={() => {
                setActiveHostId(hostId);
                setActiveWsId(ws.id);
                openNewSessionModal(hostId, ws.id);
              }}
            >
              {filterNeedle ? t("nav.noMatchingSessions") : t("nav.newSession")}
            </button>
          ) : (
            <>
              {shownFlows.map((flow) => {
                const isSelected =
                  tab === "flow" &&
                  activeHostId === hostId &&
                  activeFlowId === flow.flow_id;
                const title = getSessionDisplayTitle(flow);
                const ov =
                  hostId === LOCAL_HOST_ID
                    ? overviewByFlowId.get(flow.flow_id)
                    : undefined;
                const displayStatus = ov
                  ? resolveFlowDisplayStatus({
                      flowStatus: flow.status,
                      orchestratorBusy: ov.orchestrator_busy,
                      activeNodeCount: ov.active_nodes.length,
                      runningNodeCount: ov.running_nodes,
                      interruptedNodeCount: ov.interrupted_nodes,
                      pendingApprovalCount: ov.pending_approvals,
                    })
                  : flow.status;
                const dotCls = statusDotClass(displayStatus);
                const relTime = formatRelativeTime(flow.updated_at || flow.created_at);
                const isArchived = flow.status === "archived";
                const plainChatIdle =
                  isPlainChatFlow(flow) && displayStatus !== "running";
                const hasActiveWorktree = Boolean(
                  flow.worktree_branch && flow.worktree_state !== "removed"
                );
                const wtState = flow.worktree_state ?? null;
                const wtTooltip = hasActiveWorktree
                  ? `\nWorktree：${flow.worktree_branch}${
                      flow.worktree_path ? ` (${flow.worktree_path})` : ""
                    }${
                      wtState === "missing"
                        ? " · 目录缺失"
                        : wtState === "setup_failed"
                        ? " · Setup 失败"
                        : wtState === "preparing"
                        ? " · 初始化中"
                        : ""
                    }`
                  : "";

                return (
                  <div
                    key={`${wsKey}::${flow.flow_id}`}
                    className={`zf-session-row ${isSelected ? "is-active" : ""} ${isArchived ? "is-archived" : ""} ${hasActiveWorktree ? "has-worktree" : ""}`.trim()}
                    onContextMenu={(e) =>
                      attachSessionContextMenu(
                        e,
                        hostId,
                        ws,
                        flow,
                        title,
                        isSelected,
                        isArchived
                      )
                    }
                  >
                    <button
                      type="button"
                      className="zf-session-row-main"
                      title={
                        isPlainChatFlow(flow)
                          ? `${title} · 普通对话 (${flow.flow_id})${plainChatIdle ? "" : ` · ${displayStatus}`}${wtTooltip}`
                          : `${title}\n${flow.workflow_name} (${flow.flow_id}) · ${displayStatus}${wtTooltip}`
                      }
                      onClick={() => {
                        runWithStudioGuard(() => {
                          setActiveHostId(hostId);
                          setActiveWsId(ws.id);
                          setActiveFlowId(flow.flow_id);
                          setTab("flow");
                        });
                      }}
                    >
                      {plainChatIdle ? (
                        <MessageSquare
                          size={12}
                          strokeWidth={1.5}
                          className="zf-session-kind-icon"
                          aria-hidden="true"
                        />
                      ) : (
                        dotCls && (
                          <span
                            className={`zf-session-dot ${dotCls}`}
                            aria-hidden="true"
                          />
                        )
                      )}
                      <span className="zf-session-main-text">
                        <span className="zf-session-title">{title}</span>
                        {hasActiveWorktree && flow.worktree_branch && (
                          <span
                            className={`zf-wt-sidebar-tag ${
                              wtState === "missing"
                                ? "is-missing"
                                : wtState === "setup_failed"
                                ? "is-warn"
                                : ""
                            }`.trim()}
                            title={`分支：${flow.worktree_branch}${
                              flow.worktree_path ? `\n路径：${flow.worktree_path}` : ""
                            }`}
                          >
                            <GitBranch
                              size={11}
                              strokeWidth={1.5}
                              className="zf-wt-sidebar-icon"
                              aria-hidden="true"
                            />
                            <span className="zf-wt-sidebar-branch">
                              {shortenWorktreeBranch(flow.worktree_branch)}
                            </span>
                            {(wtState === "missing" ||
                              wtState === "setup_failed") && (
                              <span
                                className={`zf-wt-sidebar-state-dot ${
                                  wtState === "missing" ? "is-err" : "is-warn"
                                }`}
                                aria-hidden="true"
                              />
                            )}
                          </span>
                        )}
                      </span>
                    </button>

                    <span className="zf-session-time zf-tabular">{relTime}</span>

                    <div className="zf-session-row-actions">
                      <button
                        type="button"
                        className="zf-sidebar-icon-btn"
                        title={
                          isArchived
                            ? t("nav.unarchiveSession")
                            : t("nav.archiveSession")
                        }
                        aria-label={
                          isArchived
                            ? t("nav.unarchiveSession")
                            : t("nav.archiveSession")
                        }
                        onClick={(e) => {
                          e.stopPropagation();
                          onToggleArchiveSession(hostId, ws.id, flow);
                        }}
                      >
                        {isArchived ? (
                          <ArchiveRestore size={12} />
                        ) : (
                          <Archive size={12} />
                        )}
                      </button>
                      <button
                        type="button"
                        className="zf-sidebar-icon-btn is-danger"
                        title={t("nav.deleteSession")}
                        aria-label={t("nav.deleteSession")}
                        onClick={(e) => {
                          e.stopPropagation();
                          onRequestDeleteSession(hostId, ws.id, flow);
                        }}
                      >
                        <Trash2 size={12} />
                      </button>
                    </div>
                  </div>
                );
              })}

              {remainingCount > 0 && (
                <button
                  type="button"
                  className="zf-session-more-btn"
                  onClick={() =>
                    setExpandedMoreProjects((prev) => ({
                      ...prev,
                      [wsKey]: true,
                    }))
                  }
                >
                  {t("nav.expandMore", { count: remainingCount })}
                </button>
              )}

              {showAll &&
                !filterNeedle &&
                visibleCandidates.length > defaultVisibleSessions && (
                  <button
                    type="button"
                    className="zf-session-more-btn"
                    onClick={() =>
                      setExpandedMoreProjects((prev) => ({
                        ...prev,
                        [wsKey]: false,
                      }))
                    }
                  >
                    {t("nav.collapse")}
                  </button>
                )}
            </>
          )}
        </div>
      )}
    </div>
  );
}

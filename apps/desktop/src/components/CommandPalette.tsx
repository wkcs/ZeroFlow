import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Activity,
  AppWindow,
  BarChart3,
  Bell,
  Blocks,
  CheckSquare,
  FolderPlus,
  GitBranch,
  HeartPulse,
  Info,
  Play,
  Plug,
  Search,
  Settings,
  SunMoon,
  Workflow,
} from "lucide-react";
import type { FlowOverview, WorkspaceRecord } from "../types";
import type { OpsSection } from "../views/OpsConsoleView";
import type { SettingsSection } from "../views/SettingsView";
import { useI18n } from "../i18n";
import { useImeCompositionGuard } from "../utils/ime";
import { getSessionDisplayTitle } from "../utils/sessionTitle";
import { Badge, Kbd, StatusBadge, resolveFlowDisplayStatus } from "./ui";

export interface CommandPaletteAction {
  id: string;
  group: string;
  title: string;
  subtitle?: string;
  badge?: ReactNode;
  icon: ReactNode;
  keywords?: string;
  onSelect: () => void;
}

interface Props {
  open: boolean;
  onClose: () => void;
  overviews: FlowOverview[];
  workspaces: WorkspaceRecord[];
  pendingApprovals: number;
  onNavigateTab: (tab: "tower" | "approvals" | "ops" | "studio" | "market") => void;
  onOpenOpsSection?: (section: OpsSection) => void;
  onOpenSettings: () => void;
  onOpenSettingsSection?: (section: SettingsSection) => void;
  onOpenFlow: (workspaceId: string, flowId: string) => void;
  onNewSession: (workspaceId: string) => void;
  onAddWorkspace: () => void;
  onNewLocalWindow?: () => void;
  onOpenRemoteConnect?: () => void;
  onToggleTheme?: () => void;
  onOpenAbout?: () => void;
}

function getTitle(o: FlowOverview): string {
  return getSessionDisplayTitle(o.flow);
}

export function CommandPalette({
  open,
  onClose,
  overviews,
  workspaces,
  pendingApprovals,
  onNavigateTab,
  onOpenOpsSection,
  onOpenSettings,
  onOpenSettingsSection,
  onOpenFlow,
  onNewSession,
  onAddWorkspace,
  onNewLocalWindow,
  onOpenRemoteConnect,
  onToggleTheme,
  onOpenAbout,
}: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const ime = useImeCompositionGuard();

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIdx(0);
    window.setTimeout(() => inputRef.current?.focus(), 20);
  }, [open]);

  const actions = useMemo<CommandPaletteAction[]>(() => {
    const list: CommandPaletteAction[] = [
      {
        id: "nav-tower",
        group: t("cmdk.groupViews"),
        title: t("nav.tower"),
        subtitle: t("cmdk.towerSub"),
        icon: <Activity size={14} strokeWidth={1.5} />,
        keywords: "home dashboard tower overview 总览 看板",
        onSelect: () => onNavigateTab("tower"),
      },
      {
        id: "nav-approvals",
        group: t("cmdk.groupViews"),
        title: t("nav.approvals"),
        subtitle: t("cmdk.approvalsSub"),
        badge:
          pendingApprovals > 0 ? (
            <Badge variant="warn">{t("cmdk.pendingBadge", { count: pendingApprovals })}</Badge>
          ) : undefined,
        icon: <CheckSquare size={14} strokeWidth={1.5} />,
        keywords: "approval inbox review gerrit plan gate 收件箱 审批 待处理",
        onSelect: () => onNavigateTab("approvals"),
      },
      {
        id: "nav-ops",
        group: t("cmdk.groupViews"),
        title: t("nav.ops"),
        subtitle: t("cmdk.opsSub"),
        icon: <HeartPulse size={14} strokeWidth={1.5} />,
        keywords: "ops health watchdog worktree usage audit evolution 运维 度量 健康 审计 演化",
        onSelect: () => onNavigateTab("ops"),
      },
      {
        id: "nav-usage",
        group: t("cmdk.groupViews"),
        title: t("ops.tabMetrics"),
        subtitle: t("cmdk.usageSub"),
        icon: <BarChart3 size={14} strokeWidth={1.5} />,
        keywords: "usage token cost cache metrics stats 用量 统计 费用 缓存 模型 成本",
        onSelect: () => (onOpenOpsSection ? onOpenOpsSection("usage") : onNavigateTab("ops")),
      },
      {
        id: "nav-worktrees",
        group: t("cmdk.groupViews"),
        title: t("cmdk.worktreePoolTitle"),
        subtitle: t("cmdk.worktreePoolSub"),
        icon: <GitBranch size={14} strokeWidth={1.5} />,
        keywords: "worktree git branch pool merge cleanup 工作树 分支 总池 清理 合入",
        onSelect: () => (onOpenOpsSection ? onOpenOpsSection("worktrees") : onNavigateTab("ops")),
      },
      {
        id: "nav-studio",
        group: t("cmdk.groupViews"),
        title: t("nav.studio"),
        subtitle: t("cmdk.studioSub"),
        icon: <Workflow size={14} strokeWidth={1.5} />,
        keywords: "studio editor yaml dag 编排",
        onSelect: () => onNavigateTab("studio"),
      },
      {
        id: "nav-market",
        group: t("cmdk.groupViews"),
        title: t("nav.market"),
        subtitle: t("cmdk.marketSub"),
        icon: <Blocks size={14} strokeWidth={1.5} />,
        keywords: "assets market plugin package workflow agent skill mcp template 资产中心 资产集市 工作流 智能体 技能库 模板 资产包",
        onSelect: () => onNavigateTab("market"),
      },
      {
        id: "nav-settings",
        group: t("cmdk.groupViews"),
        title: t("nav.settings"),
        subtitle: t("cmdk.settingsSub"),
        icon: <Settings size={14} strokeWidth={1.5} />,
        keywords: "settings runtime extension language theme appearance 设置 外观 语言 运行时 系统扩展",
        onSelect: onOpenSettings,
      },
      {
        id: "settings-usage",
        group: t("cmdk.groupViews"),
        title: t("cmdk.settingsUsageTitle"),
        subtitle: t("cmdk.settingsUsageSub"),
        icon: <BarChart3 size={14} strokeWidth={1.5} />,
        keywords: "usage token cost log scan settings 用量 统计 日志 扫描 设置",
        onSelect: () =>
          onOpenSettingsSection ? onOpenSettingsSection("usage") : onOpenSettings(),
      },
      {
        id: "settings-worktree",
        group: t("cmdk.groupViews"),
        title: t("cmdk.settingsWorktreeTitle"),
        subtitle: t("cmdk.settingsWorktreeSub"),
        icon: <GitBranch size={14} strokeWidth={1.5} />,
        keywords: "worktree git branch root external settings 工作树 分支 根目录 外部 设置",
        onSelect: () =>
          onOpenSettingsSection ? onOpenSettingsSection("worktree") : onOpenSettings(),
      },
      {
        id: "settings-notifications",
        group: t("cmdk.groupViews"),
        title: t("settings.tabNotifications"),
        subtitle: t("cmdk.settingsNotificationsSub"),
        icon: <Bell size={14} strokeWidth={1.5} />,
        keywords: "alert notification webhook im push feishu dingtalk slack 告警 通知 推送 飞书 钉钉 设置",
        onSelect: () =>
          onOpenSettingsSection ? onOpenSettingsSection("notifications") : onOpenSettings(),
      },
      {
        id: "act-add-ws",
        group: t("cmdk.groupActions"),
        title: t("nav.addProject"),
        subtitle: t("cmdk.addProjectSub"),
        icon: <FolderPlus size={14} strokeWidth={1.5} />,
        keywords: "add workspace project 添加 项目",
        onSelect: onAddWorkspace,
      },
    ];

    if (onOpenRemoteConnect) {
      list.push({
        id: "act-remote",
        group: t("cmdk.groupActions"),
        title: t("menu.remoteConnect"),
        subtitle: "SSH / WSL 远端工作台连接",
        icon: <Plug size={14} strokeWidth={1.5} />,
        keywords: "remote ssh wsl 远程 连接",
        onSelect: onOpenRemoteConnect,
      });
    }

    if (onToggleTheme) {
      list.push({
        id: "act-toggle-theme",
        group: t("cmdk.groupActions"),
        title: t("menu.toggleTheme"),
        subtitle: "在暗色与亮色模式之间切换",
        icon: <SunMoon size={14} strokeWidth={1.5} />,
        keywords: "theme dark light appearance 主题 暗色 亮色 明暗",
        onSelect: onToggleTheme,
      });
    }

    if (onNewLocalWindow) {
      list.push({
        id: "act-new-window",
        group: t("cmdk.groupActions"),
        title: t("menu.newWindow"),
        subtitle: "打开新的本地 ZeroFlow 工作台窗口",
        icon: <AppWindow size={14} strokeWidth={1.5} />,
        keywords: "window new 新建 窗口",
        onSelect: onNewLocalWindow,
      });
    }

    if (onOpenAbout) {
      list.push({
        id: "act-about",
        group: t("cmdk.groupActions"),
        title: t("menu.about"),
        subtitle: "版本信息与开源仓库",
        icon: <Info size={14} strokeWidth={1.5} />,
        keywords: "about version 关于 版本",
        onSelect: onOpenAbout,
      });
    }

    for (const ws of workspaces) {
      list.push({
        id: `new-session-${ws.id}`,
        group: t("cmdk.groupStart"),
        title: `${ws.name} · ${t("nav.newSession")}`,
        subtitle: ws.root_path,
        icon: <Play size={14} />,
        keywords: `start new flow ${ws.name}`,
        onSelect: () => onNewSession(ws.id),
      });
    }

    for (const o of overviews.filter((item) => item.flow.status !== "archived").slice(0, 20)) {
      const title = getTitle(o);
      list.push({
        id: `flow-${o.flow.flow_id}`,
        group: t("cmdk.groupFlows"),
        title,
        subtitle: `${o.workspace_name} · ${o.flow.workflow_name} (${o.flow.flow_id})`,
        badge: (
          <StatusBadge
            status={resolveFlowDisplayStatus({
              flowStatus: o.flow.status,
              orchestratorBusy: o.orchestrator_busy,
              activeNodeCount: o.active_nodes.length,
              runningNodeCount: o.running_nodes,
              interruptedNodeCount: o.interrupted_nodes,
              pendingApprovalCount: o.pending_approvals,
            })}
          />
        ),
        icon: <Workflow size={14} />,
        keywords: `${o.workspace_name} ${o.flow.flow_id} ${o.flow.workflow_name} ${title}`,
        onSelect: () => onOpenFlow(o.workspace_id, o.flow.flow_id),
      });
    }

    return list;
  }, [
    overviews,
    workspaces,
    pendingApprovals,
    onNavigateTab,
    onOpenOpsSection,
    onOpenSettings,
    onOpenSettingsSection,
    onOpenFlow,
    onNewSession,
    onAddWorkspace,
    onNewLocalWindow,
    onOpenRemoteConnect,
    onToggleTheme,
    onOpenAbout,
    t,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return actions;
    return actions.filter(
      (a) =>
        a.title.toLowerCase().includes(q) ||
        (a.subtitle ?? "").toLowerCase().includes(q) ||
        (a.keywords ?? "").toLowerCase().includes(q)
    );
  }, [actions, query]);

  useEffect(() => {
    setActiveIdx(0);
  }, [query]);

  if (!open) return null;

  const safeIdx = Math.min(activeIdx, Math.max(0, filtered.length - 1));

  const runItem = (item: CommandPaletteAction | undefined) => {
    if (!item) return;
    onClose();
    item.onSelect();
  };

  return (
    <div className="zf-cmdk-backdrop" onClick={onClose}>
      <div
        className="zf-cmdk-modal"
        role="dialog"
        aria-modal="true"
        aria-label="全局命令面板"
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (ime.isImeEvent(e)) return;
          if (e.key === "Escape") {
            e.preventDefault();
            onClose();
          } else if (e.key === "ArrowDown") {
            e.preventDefault();
            setActiveIdx((prev) => Math.min(filtered.length - 1, prev + 1));
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            setActiveIdx((prev) => Math.max(0, prev - 1));
          } else if (e.key === "Enter") {
            e.preventDefault();
            runItem(filtered[safeIdx]);
          }
        }}
      >
        <div className="zf-cmdk-input-row">
          <Search size={15} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
          <input
            ref={inputRef}
            type="text"
            className="zf-cmdk-input"
            placeholder={t("cmdk.placeholder")}
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onCompositionStart={ime.onCompositionStart}
            onCompositionEnd={ime.onCompositionEnd}
          />
          <kbd className="zf-kbd">ESC</kbd>
        </div>

        <div className="zf-cmdk-list">
          {filtered.length === 0 ? (
            <div className="zf-cmdk-empty">{t("cmdk.empty")}</div>
          ) : (
            filtered.map((item, idx) => (
              <button
                key={item.id}
                type="button"
                className={`zf-cmdk-item ${idx === safeIdx ? "is-active" : ""}`.trim()}
                onMouseEnter={() => setActiveIdx(idx)}
                onClick={() => runItem(item)}
              >
                <span className="zf-cmdk-item-icon">{item.icon}</span>
                <span className="zf-cmdk-item-text">
                  <span className="zf-cmdk-item-title">{item.title}</span>
                  {item.subtitle && (
                    <span className="zf-cmdk-item-sub zf-truncate">{item.subtitle}</span>
                  )}
                </span>
                <span className="zf-cmdk-item-right">
                  {item.badge}
                  <span className="zf-cmdk-item-group">{item.group}</span>
                </span>
              </button>
            ))
          )}
        </div>

        <div className="zf-cmdk-footer">
          <span>
            <kbd className="zf-kbd">↑</kbd> <kbd className="zf-kbd">↓</kbd> {t("cmdk.select")}
          </span>
          <span>
            <kbd className="zf-kbd">Enter</kbd> {t("cmdk.run")}
          </span>
          <span>
            <Kbd shortcut="commandPalette" /> {t("cmdk.toggleHint")}
          </span>
        </div>
      </div>
    </div>
  );
}

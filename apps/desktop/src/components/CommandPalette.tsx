import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Activity,
  CheckSquare,
  FolderPlus,
  HeartPulse,
  Play,
  Search,
  Settings,
  Store,
  Workflow,
} from "lucide-react";
import type { FlowOverview, WorkspaceRecord } from "../types";
import { Badge, StatusBadge } from "./ui";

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
  onNavigateTab: (tab: "tower" | "approvals" | "ops" | "studio" | "market" | "settings") => void;
  onOpenFlow: (workspaceId: string, flowId: string) => void;
  onNewSession: (workspaceId: string) => void;
  onAddWorkspace: () => void;
}

function getTitle(o: FlowOverview): string {
  try {
    const parsed = JSON.parse(o.flow.inputs_json) as Record<string, unknown>;
    for (const k of ["user_request", "requirement", "bug_report"]) {
      const v = parsed?.[k];
      if (typeof v === "string" && v.trim()) {
        return v.split(/\r?\n/)[0].trim();
      }
    }
  } catch {
    // fallback
  }
  return o.flow.workflow_name || o.flow.flow_id;
}

export function CommandPalette({
  open,
  onClose,
  overviews,
  workspaces,
  pendingApprovals,
  onNavigateTab,
  onOpenFlow,
  onNewSession,
  onAddWorkspace,
}: Props) {
  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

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
        group: "工作台视图",
        title: "运行态势总览 (Control Tower)",
        subtitle: "查看跨项目所有在跑工作流、卡点与断点恢复",
        icon: <Activity size={14} />,
        keywords: "home dashboard tower overview 总览 看板",
        onSelect: () => onNavigateTab("tower"),
      },
      {
        id: "nav-approvals",
        group: "工作台视图",
        title: "决策收件箱 (Decision Inbox)",
        subtitle: "跨项目处理 Plan Gate、Gerrit 评审与权限审批",
        badge:
          pendingApprovals > 0 ? <Badge variant="warn">{pendingApprovals} 待处理</Badge> : undefined,
        icon: <CheckSquare size={14} />,
        keywords: "approval review gerrit plan gate 审批",
        onSelect: () => onNavigateTab("approvals"),
      },
      {
        id: "nav-ops",
        group: "工作台视图",
        title: "长时运维与度量 (Watchdog / Worktree / 告警)",
        subtitle: "查看 Watchdog 心跳、管理隔离 Worktree、分析成本与配置飞书/钉钉告警",
        icon: <HeartPulse size={14} />,
        keywords: "ops health watchdog worktree metrics cost webhook feishu dingtalk slack 运维 度量 告警",
        onSelect: () => onNavigateTab("ops"),
      },
      {
        id: "nav-studio",
        group: "工作台视图",
        title: "动态工作流编排工坊 (Studio)",
        subtitle: "可视化编排递归动态 DAG 并直接试跑",
        icon: <Workflow size={14} />,
        keywords: "studio editor yaml dag 编排",
        onSelect: () => onNavigateTab("studio"),
      },
      {
        id: "nav-market",
        group: "工作台视图",
        title: "资产集市 (Assets)",
        subtitle: "浏览工作流与智能体资产，导入或导出自包含 .zfw 资产插件",
        icon: <Store size={14} />,
        keywords: "market assets plugin workflow agent 资产集市 市场 插件",
        onSelect: () => onNavigateTab("market"),
      },
      {
        id: "nav-settings",
        group: "工作台视图",
        title: "全局设置（运行时 / Agents / Skills / MCP）",
        subtitle: "快捷键 Ctrl + ,",
        icon: <Settings size={14} />,
        keywords: "settings runtime agent skill mcp 设置",
        onSelect: () => onNavigateTab("settings"),
      },
      {
        id: "act-add-ws",
        group: "快捷操作",
        title: "添加新工程项目",
        subtitle: "绑定本地或远端代码仓库目录",
        icon: <FolderPlus size={14} />,
        keywords: "add workspace project 添加 项目",
        onSelect: onAddWorkspace,
      },
    ];

    for (const ws of workspaces) {
      list.push({
        id: `new-session-${ws.id}`,
        group: "快捷发起工作流",
        title: `在「${ws.name}」中发起新工作流`,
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
        group: "活跃与历史工作流",
        title,
        subtitle: `${o.workspace_name} · ${o.flow.workflow_name} (${o.flow.flow_id})`,
        badge: <StatusBadge status={o.flow.status} />,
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
    onOpenFlow,
    onNewSession,
    onAddWorkspace,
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
            placeholder="搜索工作流、项目、审批或快捷命令..."
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <kbd className="zf-kbd">ESC</kbd>
        </div>

        <div className="zf-cmdk-list">
          {filtered.length === 0 ? (
            <div className="zf-cmdk-empty">未找到匹配项</div>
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
            <kbd className="zf-kbd">↑</kbd> <kbd className="zf-kbd">↓</kbd> 选择
          </span>
          <span>
            <kbd className="zf-kbd">Enter</kbd> 执行
          </span>
          <span>
            <kbd className="zf-kbd">Ctrl+K</kbd> 随时唤起
          </span>
        </div>
      </div>
    </div>
  );
}

import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { OpsAuditEvolutionPane } from "../components/ops/OpsAuditEvolutionPane";
import { UsageDashboardPane } from "../components/ops/UsageDashboardPane";
import { WorktreePoolPane } from "../components/ops/WorktreePoolPane";
import { resolveRuntimeDisplayName } from "../utils/runtimeDisplay";
import {
  Activity,
  ArrowUpRight,
  BarChart3,
  CheckCircle2,
  GitBranch,
  HeartPulse,
  RefreshCw,
  RotateCcw,
  Shield,
  ShieldAlert,
  Square,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Sheet,
  SheetHeader,
  StatusBadge,
  Tabs,
  toast,
} from "../components/ui";
import type {
  FlowOverview,
  RuntimeView,
  WatchdogHealthItem,
  WorkspaceRecord,
} from "../types";

export type OpsSection = "health" | "usage" | "worktrees" | "audit";

interface Props {
  initialSection?: OpsSection;
  /** 外部定向切换分区时的递增令牌，保证已在运维页内时也能可靠跳转 */
  initialSectionNonce?: number;
  leadingSlot?: ReactNode;
  workspaces: WorkspaceRecord[];
  activeWorkspaceId: string | null;
  flowOverviews: FlowOverview[];
  runtimeConfigs?: RuntimeView[];
  onJumpToFlowNode: (workspaceId: string, flowId: string, nodeKey?: string) => void;
  /** 打开设置弹窗并直达「用量统计」分区 */
  onOpenUsageSettings?: () => void;
  /** 在指定 Worktree 中直接发起新会话（预选复用该工作树） */
  onStartSessionInWorktree?: (workspaceId: string, worktreePath: string, branch: string) => void;
  /** 打开指定项目的 Worktree 配置分页 */
  onOpenProjectWorktreeConfig?: (workspace: WorkspaceRecord) => void;
}

const AUTONOMY_LABELS: Record<string, { label: string; variant: "neutral" | "info" | "dynamic" }> = {
  strict: { label: "严控模式", variant: "neutral" },
  standard: { label: "标准模式", variant: "info" },
  unattended_overnight: { label: "无人值守过夜", variant: "dynamic" },
};

function formatDurationSec(sec: number): string {
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m ${sec % 60}s`;
  return `${Math.floor(min / 60)}h ${min % 60}m`;
}

export function OpsConsoleView({
  initialSection = "health",
  initialSectionNonce = 0,
  leadingSlot,
  workspaces,
  activeWorkspaceId,
  flowOverviews,
  runtimeConfigs,
  onJumpToFlowNode,
  onOpenUsageSettings,
  onStartSessionInWorktree,
  onOpenProjectWorktreeConfig,
}: Props) {
  const [section, setSection] = useState<OpsSection>(initialSection);

  // 1. 运行健康状态
  const [healthItems, setHealthItems] = useState<WatchdogHealthItem[]>([]);
  const [loadingHealth, setLoadingHealth] = useState(false);

  useEffect(() => {
    setSection(initialSection);
  }, [initialSection, initialSectionNonce]);

  const loadHealth = useCallback(async () => {
    setLoadingHealth(true);
    try {
      const list = await api.listWatchdogHealth();
      setHealthItems(list);
    } catch (e) {
      toast.err(`刷新健康状态失败：${String(e)}`);
    } finally {
      setLoadingHealth(false);
    }
  }, []);

  useEffect(() => {
    if (section !== "health") return;
    void loadHealth();
    const timer = window.setInterval(() => void loadHealth(), 5000);
    let unlisten: (() => void) | null = null;
    void subscribeTauriEvent("zeroflow://flow-updated", () => {
      void loadHealth();
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      window.clearInterval(timer);
      unlisten?.();
    };
  }, [section, loadHealth]);

  // 将 runtime_id + model_id 映射到探测缓存中的友好展示名（如 DeepSeek-Flash · Qoder）
  const modelDisplayNameMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const rt of runtimeConfigs ?? []) {
      for (const m of rt.scan?.models ?? []) {
        const display = m.display_name?.trim();
        if (m.id && display) {
          map.set(`${rt.runtime_id}::${m.id}`, display);
        }
      }
    }
    return map;
  }, [runtimeConfigs]);

  const resolveModelLabel = useCallback(
    (runtimeId: string, modelId: string) =>
      modelDisplayNameMap.get(`${runtimeId}::${modelId}`) ?? modelId,
    [modelDisplayNameMap]
  );

  const resolveRuntimeLabel = useCallback(
    (runtimeId: string) => resolveRuntimeDisplayName(runtimeConfigs ?? [], runtimeId),
    [runtimeConfigs]
  );

  const opsNavItems = [
    {
      value: "health" as const,
      label: "运行健康",
      icon: <Activity size={14} strokeWidth={1.5} />,
      count: healthItems.length > 0 ? String(healthItems.length) : undefined,
    },
    {
      value: "usage" as const,
      label: "用量",
      icon: <BarChart3 size={14} strokeWidth={1.5} />,
    },
    {
      value: "worktrees" as const,
      label: "Worktree",
      icon: <GitBranch size={14} strokeWidth={1.5} />,
    },
    {
      value: "audit" as const,
      label: "审计与演化",
      icon: <ShieldAlert size={14} strokeWidth={1.5} />,
    },
  ];

  const headerRightActions = (
    <>
      {section === "health" && (
        <Button
          variant="ghost"
          size="icon"
          disabled={loadingHealth}
          title="刷新（每 5 秒自动同步）"
          aria-label="刷新"
          onClick={() => void loadHealth()}
        >
          <RefreshCw size={14} strokeWidth={1.5} className={loadingHealth ? "zf-spin" : ""} />
        </Button>
      )}
    </>
  );

  return (
    <Sheet className="zf-ops-sheet" ariaLabel="运维与度量">
      <SheetHeader
        leadingSlot={leadingSlot}
        reserveWindowControls
        left={
          <div className="zf-head-identity" data-tauri-drag-region>
            <HeartPulse size={15} strokeWidth={1.5} className="zf-head-identity-icon" />
            <span className="zf-sheet-header-title">运维与度量</span>
          </div>
        }
        right={headerRightActions}
      />

      {/* 纸页顶部的无边框分段导航条：彻底消灭纸内竖轨十字交叉线 */}
      <div className="zf-subnav-bar">
        <div className="zf-subnav-inner">
          <Tabs<OpsSection>
            variant="quiet"
            ariaLabel="运维与度量分类"
            value={section}
            onChange={setSection}
            items={opsNavItems}
          />
        </div>
      </div>

      <div className="zf-ops-root is-centered">
        <div
          className={`zf-page-container zf-ops-container ${
            section === "usage" ? "zf-usage-container" : ""
          }`.trim()}
        >

      {/* Tab 1: 运行健康 */}
      {section === "health" && (
        <div className="zf-ops-list-stream">
          {healthItems.length === 0 ? (
            <Card variant="well" padding="lg" className="zf-tower-empty-well">
              <EmptyState
                icon={<CheckCircle2 size={20} strokeWidth={1.5} />}
                title="暂无异常节点"
                description="所有运行中的工作流状态正常。"
              />
            </Card>
          ) : (
            healthItems.map((item) => {
              const prof = AUTONOMY_LABELS[item.autonomy_profile] ?? AUTONOMY_LABELS.standard;
              return (
                <Card key={`${item.flow_id}::${item.node_key}`} padding="none" className="zf-ops-health-card">
                  <div className="zf-ops-health-head">
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                      <StatusBadge status={item.status} />
                      <strong>{item.node_title}</strong>
                      <code className="zf-inline-code">{item.node_key}</code>
                      <Badge variant={prof.variant}>
                        <Shield size={10} /> {prof.label}
                      </Badge>
                      <Badge
                        variant="neutral"
                        title={
                          item.model_id
                            ? `${resolveRuntimeLabel(item.runtime_id)} (${item.runtime_id}) · ${resolveModelLabel(item.runtime_id, item.model_id)} (${item.model_id})`
                            : `${resolveRuntimeLabel(item.runtime_id)} (${item.runtime_id})`
                        }
                      >
                        <span>{resolveRuntimeLabel(item.runtime_id)}</span>
                        {item.model_id
                          ? ` · ${resolveModelLabel(item.runtime_id, item.model_id)}`
                          : ""}
                      </Badge>
                    </div>

                    <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() => onJumpToFlowNode(item.workspace_id, item.flow_id, item.node_key)}
                      >
                        <ArrowUpRight size={12} strokeWidth={1.5} /> 定位节点
                      </Button>
                      {["running", "expanding", "verifying"].includes(item.status) && (
                        <Button
                          variant="danger"
                          size="sm"
                          onClick={async () => {
                            await api.interruptNode(item.workspace_id, item.flow_id, item.node_key);
                            toast.info(`已中止节点 ${item.node_title}`);
                            await loadHealth();
                          }}
                        >
                          <Square size={10} fill="currentColor" /> 中止
                        </Button>
                      )}
                      {["interrupted", "failed", "blocked"].includes(item.status) && (
                        <Button
                          variant="primary"
                          size="sm"
                          onClick={async () => {
                            await api.recoverFlow(item.workspace_id, item.flow_id);
                            toast.ok(`已对 ${item.flow_id} 执行断点恢复`);
                            await loadHealth();
                          }}
                        >
                          <RotateCcw size={12} strokeWidth={1.5} /> 恢复
                        </Button>
                      )}
                    </div>
                  </div>

                  <div className="zf-ops-health-meta">
                    <span>
                      {item.workspace_name} · {item.workflow_name}
                    </span>
                    <span className="zf-mono zf-tabular">
                      第 {item.attempts} 次 · 返工 {item.rework_count} ·{" "}
                      {["running", "expanding", "verifying", "waiting_children"].includes(
                        item.status
                      )
                        ? "已运行"
                        : "耗时"}{" "}
                      {formatDurationSec(item.elapsed_secs)}
                    </span>
                  </div>
                </Card>
              );
            })
          )}
        </div>
      )}

      {/* Tab 2: 跨项目 Worktree 总池 */}
      {section === "worktrees" && (
        <WorktreePoolPane
          workspaces={workspaces}
          activeWorkspaceId={activeWorkspaceId}
          onJumpToFlow={(wsId, fid) => onJumpToFlowNode(wsId, fid)}
          onStartSessionInWorktree={onStartSessionInWorktree}
          onOpenProjectWorktreeConfig={onOpenProjectWorktreeConfig}
        />
      )}

      {/* Tab 2: 用量 */}
      {section === "usage" && (
        <UsageDashboardPane
          flowOverviews={flowOverviews}
          runtimeConfigs={runtimeConfigs ?? []}
          onOpenUsageSettings={onOpenUsageSettings}
        />
      )}

      {/* Tab 4: 审计与演化（v7.0） */}
      {section === "audit" && (
        <OpsAuditEvolutionPane
          workspaces={workspaces}
          activeWorkspaceId={activeWorkspaceId}
          flowOverviews={flowOverviews}
          runtimeConfigs={runtimeConfigs}
        />
      )}
        </div>
      </div>
    </Sheet>
  );
}

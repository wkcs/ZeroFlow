import { useCallback, useEffect, useMemo, useState, type ReactNode } from "react";
import { OpsAuditEvolutionPane } from "../components/ops/OpsAuditEvolutionPane";
import { UsageDashboardPane } from "../components/ops/UsageDashboardPane";
import { resolveRuntimeDisplayName } from "../utils/runtimeDisplay";
import {
  Activity,
  AlertTriangle,
  ArrowUpRight,
  BarChart3,
  CheckCircle2,
  GitBranch,
  GitMerge,
  HeartPulse,
  RefreshCw,
  RotateCcw,
  Shield,
  ShieldAlert,
  Square,
  Trash2,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  Select,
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
  WorktreeInfo,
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
}: Props) {
  const [section, setSection] = useState<OpsSection>(initialSection);

  // 1. 运行健康状态
  const [healthItems, setHealthItems] = useState<WatchdogHealthItem[]>([]);
  const [loadingHealth, setLoadingHealth] = useState(false);

  // 2. Worktree 状态
  const [wtWsId, setWtWsId] = useState<string>(activeWorkspaceId ?? workspaces[0]?.id ?? "");
  const [worktrees, setWorktrees] = useState<WorktreeInfo[]>([]);
  const [loadingWt, setLoadingWt] = useState(false);
  const [mergeTargetBranch, setMergeTargetBranch] = useState<string>("main");
  const [busyWtPath, setBusyWtPath] = useState<string | null>(null);

  useEffect(() => {
    setSection(initialSection);
  }, [initialSection, initialSectionNonce]);

  useEffect(() => {
    // 项目被删除后自动切换到剩余的首个项目，避免继续查询已失效的 workspace
    if (wtWsId && workspaces.some((w) => w.id === wtWsId)) return;
    if (workspaces[0]) setWtWsId(workspaces[0].id);
    else if (wtWsId) setWtWsId("");
  }, [workspaces, wtWsId]);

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

  const loadWorktrees = useCallback(async (wsId: string) => {
    if (!wsId) {
      setWorktrees([]);
      return;
    }
    setLoadingWt(true);
    try {
      const list = await api.listWorkspaceWorktrees(wsId);
      setWorktrees(list);
      const mainWt = list.find((w) => w.is_main);
      if (mainWt?.branch && mainWt.branch !== "(detached)") {
        setMergeTargetBranch(mainWt.branch);
      }
    } catch (e) {
      toast.err(`扫描 Git Worktree 失败：${String(e)}`);
    } finally {
      setLoadingWt(false);
    }
  }, []);

  useEffect(() => {
    if (section === "health") {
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
    }
    if (section === "worktrees" && wtWsId) {
      void loadWorktrees(wtWsId);
    }
  }, [section, wtWsId, loadHealth, loadWorktrees]);

  const handleMergeWorktree = async (wt: WorktreeInfo) => {
    if (!wtWsId) return;
    setBusyWtPath(wt.path);
    try {
      const res = await api.mergeWorktree(wtWsId, wt.path, mergeTargetBranch || "main");
      if (res.merged) {
        toast.ok(res.message);
      } else {
        toast.warn(
          `${res.message}${res.conflict_files.length > 0 ? `（冲突文件: ${res.conflict_files.join(", ")}）` : ""}`
        );
      }
      await loadWorktrees(wtWsId);
    } catch (e) {
      toast.err(`合入分支失败：${String(e)}`);
    } finally {
      setBusyWtPath(null);
    }
  };

  const handleRemoveWorktree = async (wt: WorktreeInfo, force = false) => {
    if (!wtWsId) return;
    setBusyWtPath(wt.path);
    try {
      await api.removeWorktree(wtWsId, wt.path, force);
      toast.ok(`已清理 Worktree：${wt.branch || wt.path}`);
      await loadWorktrees(wtWsId);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusyWtPath(null);
    }
  };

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

      {section === "worktrees" && (
        <>
          <Select
            size="sm"
            variant="quiet"
            value={wtWsId}
            aria-label="选择项目"
            onChange={(e) => setWtWsId(e.target.value)}
          >
            {workspaces.map((w) => (
              <option key={w.id} value={w.id}>
                {w.name}
              </option>
            ))}
          </Select>
          <div style={{ width: 112 }}>
            <Input
              value={mergeTargetBranch}
              onChange={(e) => setMergeTargetBranch(e.target.value)}
              placeholder="目标分支"
              style={{ height: 28, fontSize: "var(--zf-text-xs)" }}
            />
          </div>
          <Button
            variant="ghost"
            size="icon"
            disabled={loadingWt || !wtWsId}
            title="扫描 Worktree"
            aria-label="扫描"
            onClick={() => void loadWorktrees(wtWsId)}
          >
            <RefreshCw size={14} strokeWidth={1.5} className={loadingWt ? "zf-spin" : ""} />
          </Button>
        </>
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

      {/* Tab 2: Worktree 池 */}
      {section === "worktrees" && (
        <div className="zf-ops-list-stream">
          {worktrees.length === 0 ? (
            <Card padding="md" style={{ maxWidth: 420, margin: "24px auto" }}>
              <EmptyState
                icon={<GitBranch size={20} strokeWidth={1.5} />}
                title="暂无隔离 Worktree"
                description="并行任务开启隔离模式后会在此列出。"
              />
            </Card>
          ) : (
            worktrees.map((wt) => (
              <Card key={wt.path} padding="none" className="zf-ops-wt-card">
                <div className="zf-ops-health-head">
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                    <Badge variant={wt.is_main ? "accent" : wt.is_zeroflow ? "dynamic" : "neutral"}>
                      {wt.is_main ? "主工作区" : wt.is_zeroflow ? "隔离区" : "外部"}
                    </Badge>
                    <strong className="zf-mono">{wt.branch || "(detached)"}</strong>
                    <code className="zf-inline-code">{wt.head_oid}</code>
                    {wt.ahead_commits > 0 && (
                      <Badge variant="ok" mono>
                        +{wt.ahead_commits}
                      </Badge>
                    )}
                    {wt.dirty_files_count > 0 && (
                      <Badge variant="warn" mono>
                        {wt.dirty_files_count} 未提交
                      </Badge>
                    )}
                    {wt.has_conflict && (
                      <Badge variant="err">
                        <AlertTriangle size={10} /> 冲突
                      </Badge>
                    )}
                  </div>

                  {!wt.is_main && (
                    <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                      {wt.flow_id && (
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => onJumpToFlowNode(wt.workspace_id, wt.flow_id!)}
                        >
                          <ArrowUpRight size={12} strokeWidth={1.5} /> 查看
                        </Button>
                      )}
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={busyWtPath === wt.path}
                        onClick={() => void handleMergeWorktree(wt)}
                      >
                        <GitMerge size={12} strokeWidth={1.5} /> 合入 {mergeTargetBranch || "main"}
                      </Button>
                      <Button
                        variant="danger"
                        size="sm"
                        disabled={busyWtPath === wt.path}
                        onClick={() => void handleRemoveWorktree(wt, wt.dirty_files_count > 0)}
                      >
                        <Trash2 size={12} strokeWidth={1.5} /> {wt.dirty_files_count > 0 ? "强制清理" : "释放"}
                      </Button>
                    </div>
                  )}
                </div>

                <div className="zf-mono zf-text-2xs zf-text-muted">{wt.path}</div>

                {wt.dirty_preview.length > 0 && (
                  <pre className="zf-ops-dirty-pre">{wt.dirty_preview.join("\n")}</pre>
                )}
              </Card>
            ))
          )}
        </div>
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

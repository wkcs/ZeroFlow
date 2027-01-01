import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { OpsAuditEvolutionPane } from "../components/ops/OpsAuditEvolutionPane";
import { UsageDashboardPane } from "../components/ops/UsageDashboardPane";
import { WorktreePoolPane } from "../components/ops/WorktreePoolPane";
import { RemoteHostOfflineState } from "../components/remote/HostScopeBar";
import {
  FederatedErrorsBanner,
  HostSourceBadge,
} from "../components/remote/HostSourceBadge";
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
import { api } from "../api";
import { useI18n } from "../i18n";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ModelBrandIcon,
  RuntimeBrandIcon,
  Select,
  Sheet,
  SheetHeader,
  StatusBadge,
  Tabs,
  toast,
} from "../components/ui";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  refreshHostRuntimes,
  subscribeHostEvent,
  useHostStore,
} from "../stores/hostStore";
import {
  isSameBrandAsRuntime,
  resolveModelDisplayInfo,
  resolveRuntimeDisplayName,
} from "../utils/runtimeDisplay";
import type {
  FlowOverview,
  HostErrorItem,
  HostId,
  HostTagged,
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
  onJumpToFlowNode: (
    workspaceId: string,
    flowId: string,
    nodeKey?: string,
    hostId?: HostId
  ) => void;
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
  runtimeConfigs = [],
  onJumpToFlowNode,
  onOpenUsageSettings,
  onStartSessionInWorktree,
  onOpenProjectWorktreeConfig,
}: Props) {
  const { t } = useI18n();
  const { hosts, statuses, runtimeConfigsByHost, loaded: hostsLoaded } = useHostStore();
  const hasRemoteHosts = hosts.length > 0;

  const [section, setSection] = useState<OpsSection>(initialSection);

  // 联邦筛选（health）与单主机作用域（audit）
  const [fedHostFilter, setFedHostFilter] = useState<string>("all");
  const [scopeHostId, setScopeHostId] = useState<HostId>(LOCAL_HOST_ID);

  // 联邦工作区与流程列表（用于审计面板按主机切换数据源）
  const [fedWorkspaces, setFedWorkspaces] = useState<HostTagged<WorkspaceRecord>[]>(() =>
    workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );
  const [fedFlows, setFedFlows] = useState<HostTagged<FlowOverview>[]>(() =>
    flowOverviews.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );

  // 1. 运行健康状态（跨机联邦聚合）
  const [healthEntries, setHealthEntries] = useState<HostTagged<WatchdogHealthItem>[]>([]);
  const [healthErrors, setHealthErrors] = useState<HostErrorItem[]>([]);
  const [loadingHealth, setLoadingHealth] = useState(false);

  const healthReqSeqRef = useRef(0);
  const scopeHostIdRef = useRef<HostId>(scopeHostId);
  const hasLoadedFedMetaRef = useRef(false);
  const attemptedRuntimeRefreshRef = useRef<Set<HostId>>(new Set());
  scopeHostIdRef.current = scopeHostId;

  useEffect(() => {
    setSection(initialSection);
  }, [initialSection, initialSectionNonce]);

  // 主机列表变化时清理失效筛选/作用域
  useEffect(() => {
    if (!hostsLoaded) return;
    if (
      fedHostFilter !== "all" &&
      fedHostFilter !== LOCAL_HOST_ID &&
      !hosts.some((h) => h.id === fedHostFilter)
    ) {
      setFedHostFilter("all");
    }
    if (scopeHostId !== LOCAL_HOST_ID && !hosts.some((h) => h.id === scopeHostId)) {
      setScopeHostId(LOCAL_HOST_ID);
    }
  }, [hostsLoaded, hosts, fedHostFilter, scopeHostId]);

  const isScopeHostOnline = useMemo(() => {
    if (scopeHostId === LOCAL_HOST_ID) return true;
    const st = statuses[scopeHostId] ?? makeDisconnectedHostStatus(scopeHostId);
    return st.phase === "connected";
  }, [scopeHostId, statuses]);

  // 选中远端主机在线时静默刷新其运行时列表，供健康/审计友好名称映射
  useEffect(() => {
    if (scopeHostId === LOCAL_HOST_ID) return;
    if (!isScopeHostOnline) {
      attemptedRuntimeRefreshRef.current.delete(scopeHostId);
      return;
    }
    if (!attemptedRuntimeRefreshRef.current.has(scopeHostId)) {
      attemptedRuntimeRefreshRef.current.add(scopeHostId);
      void refreshHostRuntimes(scopeHostId).catch(() => {});
    }
  }, [scopeHostId, isScopeHostOnline]);

  const getHostRuntimesSafe = useCallback(
    (hostId: HostId): RuntimeView[] => {
      if (hostId === LOCAL_HOST_ID) return runtimeConfigs;
      return runtimeConfigsByHost[hostId] ?? [];
    },
    [runtimeConfigs, runtimeConfigsByHost]
  );

  const loadFederatedMeta = useCallback(async () => {
    try {
      const [wsRes, flowRes] = await Promise.all([
        api.federated.listWorkspaces(),
        api.federated.listFlows(),
      ]);
      hasLoadedFedMetaRef.current = true;
      setFedWorkspaces(wsRes.items);
      setFedFlows(flowRes.items);
    } catch {
      // 辅助元信息加载失败不阻断主视图
    }
  }, []);

  useEffect(() => {
    void loadFederatedMeta();
  }, [loadFederatedMeta]);

  useEffect(() => {
    if (hasLoadedFedMetaRef.current) return;
    setFedWorkspaces(workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [workspaces]);

  useEffect(() => {
    if (hasLoadedFedMetaRef.current) return;
    setFedFlows(flowOverviews.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [flowOverviews]);

  const loadHealth = useCallback(async () => {
    const seq = ++healthReqSeqRef.current;
    setLoadingHealth(true);
    try {
      const res = await api.federated.watchdogHealth();
      if (seq !== healthReqSeqRef.current) return;
      setHealthEntries(res.items);
      setHealthErrors(res.host_errors);
    } catch (e) {
      if (seq !== healthReqSeqRef.current) return;
      toast.err(`刷新跨机健康状态失败：${String(e)}`);
    } finally {
      if (seq === healthReqSeqRef.current) {
        setLoadingHealth(false);
      }
    }
  }, []);

  useEffect(() => {
    if (section !== "health") return;
    void loadHealth();
    const timer = window.setInterval(() => void loadHealth(), 5000);
    const unlisten = subscribeHostEvent("zeroflow://flow-updated", () => {
      void loadHealth();
    });
    return () => {
      window.clearInterval(timer);
      unlisten();
    };
  }, [section, loadHealth]);

  const fedHostFilterOptions = useMemo(
    () => [
      { value: "all", label: t("host.allHosts") },
      { value: LOCAL_HOST_ID, label: t("host.local") },
      ...hosts.map((h) => {
        const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
        return {
          value: h.id,
          label: st.phase === "connected" ? h.name : `${h.name} (${t("host.offline")})`,
        };
      }),
    ],
    [hosts, statuses, t]
  );

  const scopeHostOptions = useMemo(
    () => [
      { value: LOCAL_HOST_ID, label: t("host.local") },
      ...hosts.map((h) => {
        const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
        return {
          value: h.id,
          label: st.phase === "connected" ? h.name : `${h.name} (${t("host.offline")})`,
        };
      }),
    ],
    [hosts, statuses, t]
  );

  const filteredHealthEntries = useMemo(() => {
    if (fedHostFilter === "all") return healthEntries;
    return healthEntries.filter((entry) => entry.host_id === fedHostFilter);
  }, [healthEntries, fedHostFilter]);

  const visibleHealthErrors = useMemo(() => {
    if (fedHostFilter === "all") return healthErrors;
    return healthErrors.filter((err) => err.host_id === fedHostFilter);
  }, [healthErrors, fedHostFilter]);

  const scopedHostWorkspaces = useMemo(() => {
    if (scopeHostId === LOCAL_HOST_ID) return workspaces;
    return fedWorkspaces.filter((e) => e.host_id === scopeHostId).map((e) => e.item);
  }, [scopeHostId, workspaces, fedWorkspaces]);

  const scopedHostFlows = useMemo(() => {
    if (scopeHostId === LOCAL_HOST_ID) return flowOverviews;
    return fedFlows.filter((e) => e.host_id === scopeHostId).map((e) => e.item);
  }, [scopeHostId, flowOverviews, fedFlows]);

  const scopeRuntimeConfigs = useMemo(
    () => getHostRuntimesSafe(scopeHostId),
    [getHostRuntimesSafe, scopeHostId]
  );

  const scopeActiveWorkspaceId = useMemo(() => {
    if (scopeHostId !== LOCAL_HOST_ID) {
      return scopedHostWorkspaces[0]?.id ?? null;
    }
    return activeWorkspaceId;
  }, [scopeHostId, activeWorkspaceId, scopedHostWorkspaces]);

  const opsNavItems = [
    {
      value: "health" as const,
      label: t("ops.tabHealth"),
      icon: <Activity size={14} strokeWidth={1.5} />,
      count:
        filteredHealthEntries.length > 0 ? String(filteredHealthEntries.length) : undefined,
    },
    {
      value: "usage" as const,
      label: t("ops.tabMetrics"),
      icon: <BarChart3 size={14} strokeWidth={1.5} />,
    },
    {
      value: "worktrees" as const,
      label: t("ops.tabWorktrees"),
      icon: <GitBranch size={14} strokeWidth={1.5} />,
    },
    {
      value: "audit" as const,
      label: t("ops.tabAudit"),
      icon: <ShieldAlert size={14} strokeWidth={1.5} />,
    },
  ];

  const headerRightActions = (
    <>
      {hasRemoteHosts && section === "health" && (
        <div style={{ width: 156 }}>
          <Select
            size="sm"
            variant="quiet"
            aria-label="筛选主机"
            value={fedHostFilter}
            onValueChange={setFedHostFilter}
            options={fedHostFilterOptions}
          />
        </div>
      )}

      {hasRemoteHosts && section === "audit" && (
        <div style={{ width: 156 }}>
          <Select
            size="sm"
            variant="quiet"
            aria-label="选择目标主机"
            value={scopeHostId}
            onValueChange={(next) => setScopeHostId(next)}
            options={scopeHostOptions}
          />
        </div>
      )}

      {section === "health" && (
        <Button
          variant="ghost"
          size="icon"
          disabled={loadingHealth}
          title={t("ops.refreshAutoHint")}
          aria-label={t("common.refresh")}
          onClick={() => void loadHealth()}
        >
          <RefreshCw size={14} strokeWidth={1.5} className={loadingHealth ? "zf-spin" : ""} />
        </Button>
      )}
    </>
  );

  return (
    <Sheet className="zf-ops-sheet" ariaLabel={t("nav.ops")}>
      <SheetHeader
        leadingSlot={leadingSlot}
        reserveWindowControls
        left={
          <div className="zf-head-identity" data-tauri-drag-region>
            <HeartPulse size={15} strokeWidth={1.5} className="zf-head-identity-icon" />
            <span className="zf-sheet-header-title">{t("nav.ops")}</span>
          </div>
        }
        right={headerRightActions}
      />

      {/* 纸页顶部的无边框分段导航条：彻底消灭纸内竖轨十字交叉线 */}
      <div className="zf-subnav-bar">
        <div className="zf-subnav-inner">
          <Tabs<OpsSection>
            variant="quiet"
            ariaLabel={t("nav.ops")}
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
          {/* Tab 1: 运行健康（跨机联邦） */}
          {section === "health" && (
            <div className="zf-ops-list-stream">
              <FederatedErrorsBanner
                hostErrors={visibleHealthErrors}
                retrying={loadingHealth}
                onRetry={() => void loadHealth()}
              />
              {filteredHealthEntries.length === 0 ? (
                <Card variant="well" padding="lg" className="zf-tower-empty-well">
                  <EmptyState
                    icon={<CheckCircle2 size={20} strokeWidth={1.5} />}
                    title={t("ops.emptyHealth")}
                    description={t("ops.emptyHealthDesc")}
                  />
                </Card>
              ) : (
                filteredHealthEntries.map((entry) => {
                  const item = entry.item;
                  const prof = AUTONOMY_LABELS[item.autonomy_profile] ?? AUTONOMY_LABELS.standard;
                  const itemRuntimes = getHostRuntimesSafe(entry.host_id);
                  const rtName = resolveRuntimeDisplayName(itemRuntimes, item.runtime_id);
                  const modelInfo = item.model_id
                    ? resolveModelDisplayInfo(itemRuntimes, item.runtime_id, item.model_id)
                    : null;
                  const rtTooltip =
                    rtName !== item.runtime_id
                      ? `${rtName} (${item.runtime_id})`
                      : item.runtime_id;
                  const fullTooltip = modelInfo
                    ? `${rtTooltip} · ${modelInfo.tooltip}`
                    : rtTooltip;
                  return (
                    <Card
                      key={`${entry.host_id}::${item.flow_id}::${item.node_key}`}
                      padding="none"
                      className="zf-ops-health-card"
                    >
                      <div className="zf-ops-health-head">
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                            flexWrap: "wrap",
                            minWidth: 0,
                          }}
                        >
                          <StatusBadge status={item.status} />
                          <HostSourceBadge hostId={entry.host_id} />
                          <strong>{item.node_title}</strong>
                          <code className="zf-inline-code">{item.node_key}</code>
                          <Badge variant={prof.variant}>
                            <Shield size={10} /> {prof.label}
                          </Badge>
                          <Badge variant="neutral" title={fullTooltip}>
                            <RuntimeBrandIcon runtimeId={item.runtime_id} size={11} />
                            <span>{rtName}</span>
                            {modelInfo && (
                              <>
                                <span>·</span>
                                {!isSameBrandAsRuntime(
                                  item.runtime_id,
                                  item.model_id,
                                  modelInfo.label
                                ) && (
                                  <ModelBrandIcon
                                    modelId={item.model_id}
                                    modelName={modelInfo.label}
                                    size={11}
                                  />
                                )}
                                <span>{modelInfo.label}</span>
                              </>
                            )}
                          </Badge>
                        </div>

                        <div style={{ display: "inline-flex", gap: 6, flexShrink: 0 }}>
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() =>
                              onJumpToFlowNode(
                                item.workspace_id,
                                item.flow_id,
                                item.node_key,
                                entry.host_id
                              )
                            }
                          >
                            <ArrowUpRight size={12} strokeWidth={1.5} /> 定位节点
                          </Button>
                          {["running", "expanding", "verifying"].includes(item.status) && (
                            <Button
                              variant="danger"
                              size="sm"
                              onClick={async () => {
                                try {
                                  await api
                                    .forHost(entry.host_id)
                                    .interruptNode(item.workspace_id, item.flow_id, item.node_key);
                                  toast.info(`已中止节点 ${item.node_title}`);
                                  await loadHealth();
                                } catch (e) {
                                  toast.err(`中止节点失败：${String(e)}`);
                                }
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
                                try {
                                  await api
                                    .forHost(entry.host_id)
                                    .recoverFlow(item.workspace_id, item.flow_id);
                                  toast.ok(`已对 ${item.flow_id} 执行断点恢复`);
                                  await loadHealth();
                                } catch (e) {
                                  toast.err(`恢复断点失败：${String(e)}`);
                                }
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

          {/* Tab 2: 用量 */}
          {section === "usage" && (
            <UsageDashboardPane
              flowOverviews={flowOverviews}
              runtimeConfigs={runtimeConfigs}
              onOpenUsageSettings={onOpenUsageSettings}
            />
          )}

          {/* Tab 3: 跨项目 Worktree 总池 */}
          {section === "worktrees" && (
            <WorktreePoolPane
              workspaces={workspaces}
              activeWorkspaceId={activeWorkspaceId}
              onJumpToFlow={(wsId, fid) => onJumpToFlowNode(wsId, fid)}
              onStartSessionInWorktree={onStartSessionInWorktree}
              onOpenProjectWorktreeConfig={onOpenProjectWorktreeConfig}
            />
          )}

          {/* Tab 4: 审计与演化（v7.0，支持单主机切换） */}
          {section === "audit" &&
            (!isScopeHostOnline ? (
              <RemoteHostOfflineState
                hostId={scopeHostId}
                resourceLabel="审计与演化"
              />
            ) : (
              <OpsAuditEvolutionPane
                key={scopeHostId}
                hostId={scopeHostId}
                workspaces={scopedHostWorkspaces}
                activeWorkspaceId={scopeActiveWorkspaceId}
                flowOverviews={scopedHostFlows}
                runtimeConfigs={scopeRuntimeConfigs}
              />
            ))}
        </div>
      </div>
    </Sheet>
  );
}

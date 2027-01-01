import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  ChevronDown,
  Clock,
  Folder,
  FolderPlus,
  Layers,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
} from "lucide-react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { getSessionDisplayTitle } from "../utils/sessionTitle";
import {
  FederatedErrorsBanner,
  HostSourceBadge,
  resolveHostDisplayName,
} from "../components/remote/HostSourceBadge";
import {
  FlowLaunchForm,
  buildDefaultInputValues,
  extractWorkflowInputs,
  findMissingRequiredInputs,
  formatMissingRequiredInputs,
  serializeLaunchInputs,
} from "../components/flow/FlowLaunchForm";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  SegmentedControl,
  Select,
  Sheet,
  SheetHeader,
  resolveFlowDisplayStatus,
  toast,
} from "../components/ui";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  subscribeHostEvent,
  useHostStore,
} from "../stores/hostStore";
import type {
  ApprovalRecord,
  FlowOverview,
  HostErrorItem,
  HostId,
  HostTagged,
  MarketEntry,
  RuntimeView,
  WorkspaceRecord,
} from "../types";

interface Props {
  leadingSlot?: ReactNode;
  overviews: FlowOverview[];
  workspaces: WorkspaceRecord[];
  marketEntries: MarketEntry[];
  runtimeConfigs: RuntimeView[];
  loading: boolean;
  onRefresh: () => Promise<void>;
  onOpenFlow: (workspaceId: string, flowId: string, nodeKey?: string, hostId?: HostId) => void;
  onOpenApprovals: () => void;
  onOpenStudio: () => void;
  onAddWorkspace: () => void;
  onStartFlow: (
    workspaceId: string,
    marketId: string,
    version: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    orchestrationModeOverride?: string,
    targetHostId?: HostId
  ) => Promise<void>;
}

function getFlowTitle(item: FlowOverview): string {
  return getSessionDisplayTitle(item.flow);
}

function formatDuration(isoStart: string): string {
  const ts = Date.parse(isoStart);
  if (Number.isNaN(ts)) return "";
  const sec = Math.max(0, Math.floor((Date.now() - ts) / 1000));
  if (sec < 60) return `${sec}s`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min}m`;
  const hr = Math.floor(min / 60);
  if (hr < 24) return `${hr}h ${min % 60}m`;
  return `${Math.floor(hr / 24)}d`;
}

function stageTone(status: string): string {
  if (status === "completed") return "is-ok";
  if (status === "running" || status === "expanding" || status === "verifying") return "is-running";
  if (status.includes("waiting")) return "is-warn";
  if (status === "failed" || status === "interrupted") return "is-err";
  if (status === "reworking") return "is-dynamic";
  return "is-idle";
}

function makeWsFilterKey(hostId: HostId, wsId: string): string {
  return `${hostId}::${wsId}`;
}

function statusMeta(status: string): { label: string; dotClass: string } {
  switch (status) {
    case "running":
      return { label: "运行中", dotClass: "is-running" };
    case "waiting_approval":
      return { label: "待审批", dotClass: "is-warn" };
    case "failed":
      return { label: "失败", dotClass: "is-err" };
    case "interrupted":
      return { label: "已中断", dotClass: "is-err" };
    case "reworking":
      return { label: "返工中", dotClass: "is-dynamic" };
    case "completed":
      return { label: "已完成", dotClass: "is-ok" };
    case "paused":
      return { label: "已暂停", dotClass: "is-idle" };
    case "idle":
      return { label: "待推进", dotClass: "is-idle" };
    default:
      return { label: "待推进", dotClass: "is-idle" };
  }
}

export function ControlTowerView({
  leadingSlot,
  overviews,
  workspaces,
  marketEntries,
  runtimeConfigs,
  loading,
  onRefresh,
  onOpenFlow,
  onOpenApprovals,
  onAddWorkspace,
  onStartFlow,
}: Props) {
  const { t } = useI18n();
  const { hosts, statuses, runtimeConfigsByHost, loaded: hostsLoaded } = useHostStore();
  const hasRemoteHosts = hosts.length > 0;

  // 联邦聚合状态（以本机 props 作为首屏初值，避免首次渲染闪空）
  const [fedFlows, setFedFlows] = useState<HostTagged<FlowOverview>[]>(() =>
    overviews.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );
  const [fedWorkspaces, setFedWorkspaces] = useState<HostTagged<WorkspaceRecord>[]>(() =>
    workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );
  const [fedApprovals, setFedApprovals] = useState<HostTagged<ApprovalRecord>[]>([]);
  const [aprErrorHostIds, setAprErrorHostIds] = useState<Set<HostId>>(() => new Set());
  const [hostErrors, setHostErrors] = useState<HostErrorItem[]>([]);
  const [fedLoading, setFedLoading] = useState(false);
  const fedReqSeqRef = useRef(0);
  const hasLoadedFedRef = useRef(false);

  const [filter, setFilter] = useState<"all" | "active" | "attention" | "completed">("all");
  const [hostFilter, setHostFilter] = useState<string>("all");
  const [wsFilter, setWsFilter] = useState<string>("all");
  const [recoveringKey, setRecoveringKey] = useState<string | null>(null);
  const [foldedGroups, setFoldedGroups] = useState<Record<string, boolean>>({});

  // 快捷启动面板状态
  const [launchOpen, setLaunchOpen] = useState(false);
  const [launchHostId, setLaunchHostId] = useState<HostId>(LOCAL_HOST_ID);
  const [launchWsId, setLaunchWsId] = useState<string>(workspaces[0]?.id ?? "");
  const [launchMarketKey, setLaunchMarketKey] = useState<string>(
    marketEntries[0] ? `${marketEntries[0].id}@${marketEntries[0].version}` : ""
  );
  const [launchYaml, setLaunchYaml] = useState<string | null>(null);
  const [launchInputs, setLaunchInputs] = useState<Record<string, unknown>>({});
  const [launchInvalidKeys, setLaunchInvalidKeys] = useState<string[]>([]);
  const [launchCustomId, setLaunchCustomId] = useState("");
  const [launchOrchMode, setLaunchOrchMode] = useState("");
  const [launching, setLaunching] = useState(false);

  const loadFederated = useCallback(async () => {
    const seq = ++fedReqSeqRef.current;
    setFedLoading(true);
    try {
      const [flowRes, wsRes, aprRes] = await Promise.all([
        api.federated.listFlows(),
        api.federated.listWorkspaces(),
        api.federated.listApprovals(),
      ]);
      if (seq !== fedReqSeqRef.current) return;
      hasLoadedFedRef.current = true;
      setFedFlows(flowRes.items);
      setFedWorkspaces(wsRes.items);
      setFedApprovals(aprRes.items);
      setAprErrorHostIds(new Set(aprRes.host_errors.map((e) => e.host_id)));
      // 合并各接口单机失败信息（按 host_id 去重保留最新错误）
      const errMap = new Map<HostId, string>();
      for (const e of [...flowRes.host_errors, ...wsRes.host_errors, ...aprRes.host_errors]) {
        if (!errMap.has(e.host_id)) {
          errMap.set(e.host_id, e.error);
        }
      }
      setHostErrors(Array.from(errMap.entries()).map(([host_id, error]) => ({ host_id, error })));
    } catch (e) {
      if (seq !== fedReqSeqRef.current) return;
      toast.err(`刷新跨机运行态势失败：${String(e)}`);
    } finally {
      if (seq === fedReqSeqRef.current) {
        setFedLoading(false);
      }
    }
  }, []);

  // 挂载时拉取联邦视图，并监听跨机状态变化与流程更新事件
  useEffect(() => {
    void loadFederated();
    const unlistenFlow = subscribeHostEvent("zeroflow://flow-updated", () => {
      void loadFederated();
    });
    const unlistenStatus = subscribeHostEvent("zeroflow://host-status", () => {
      void loadFederated();
    });
    return () => {
      fedReqSeqRef.current += 1;
      unlistenFlow();
      unlistenStatus();
    };
  }, [loadFederated]);

  // 尚未完成首次联邦加载前，允许同步本机 props 避免首帧为空
  useEffect(() => {
    if (hasLoadedFedRef.current) return;
    setFedFlows(overviews.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [overviews]);

  useEffect(() => {
    if (hasLoadedFedRef.current) return;
    setFedWorkspaces(workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [workspaces]);

  // 主机清单变更后，清理指向已删除主机的筛选状态与快捷启动目标主机
  useEffect(() => {
    if (!hostsLoaded) return;
    if (
      hostFilter !== "all" &&
      hostFilter !== LOCAL_HOST_ID &&
      !hosts.some((h) => h.id === hostFilter)
    ) {
      setHostFilter("all");
    }
    if (launchHostId !== LOCAL_HOST_ID && !hosts.some((h) => h.id === launchHostId)) {
      setLaunchHostId(LOCAL_HOST_ID);
    }
  }, [hostsLoaded, hosts, hostFilter, launchHostId]);

  const hostFilterOptions = useMemo(() => {
    return [
      { value: "all", label: `全部主机 (${hosts.length + 1})` },
      { value: LOCAL_HOST_ID, label: "本机" },
      ...hosts.map((h) => {
        const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
        return {
          value: h.id,
          label: `${h.name}${st.phase === "connected" ? "" : "（离线）"}`,
        };
      }),
    ];
  }, [hosts, statuses]);

  const scopedWorkspaces = useMemo(() => {
    if (hostFilter === "all") return fedWorkspaces;
    return fedWorkspaces.filter((entry) => entry.host_id === hostFilter);
  }, [fedWorkspaces, hostFilter]);

  const launchHostWorkspaces = useMemo(
    () => fedWorkspaces.filter((entry) => entry.host_id === launchHostId).map((e) => e.item),
    [fedWorkspaces, launchHostId]
  );

  const launchHostOnline = useMemo(() => {
    if (launchHostId === LOCAL_HOST_ID) return true;
    const st = statuses[launchHostId] ?? makeDisconnectedHostStatus(launchHostId);
    return st.phase === "connected";
  }, [launchHostId, statuses]);

  useEffect(() => {
    // 项目被删除或切换主机后，回退失效的项目筛选
    if (
      wsFilter !== "all" &&
      !scopedWorkspaces.some((e) => makeWsFilterKey(e.host_id, e.item.id) === wsFilter)
    ) {
      setWsFilter("all");
    }
  }, [scopedWorkspaces, wsFilter]);

  useEffect(() => {
    if (launchWsId && launchHostWorkspaces.some((w) => w.id === launchWsId)) return;
    if (launchHostWorkspaces[0]) setLaunchWsId(launchHostWorkspaces[0].id);
    else if (launchWsId) setLaunchWsId("");
  }, [launchHostWorkspaces, launchWsId]);

  useEffect(() => {
    if (!launchMarketKey && marketEntries[0]) {
      setLaunchMarketKey(`${marketEntries[0].id}@${marketEntries[0].version}`);
    }
  }, [marketEntries, launchMarketKey]);

  useEffect(() => {
    if (!launchOpen || !launchMarketKey) return;
    const [id, ver] = launchMarketKey.split("@");
    let active = true;
    // 切换工作流模板时立即清空旧 YAML 与输入，避免加载期间用旧输入误启动
    setLaunchYaml(null);
    setLaunchInputs({});
    setLaunchInvalidKeys([]);
    void api
      .marketGetYaml(id, ver)
      .then((raw) => {
        if (!active) return;
        setLaunchYaml(raw);
        const fields = extractWorkflowInputs(raw);
        setLaunchInputs(buildDefaultInputValues(fields));
      })
      .catch(() => {
        if (!active) return;
        setLaunchYaml(null);
        toast.err("加载工作流配置失败，请重新选择工作流模板");
      });
    return () => {
      active = false;
    };
  }, [launchOpen, launchMarketKey]);

  const nonArchived = useMemo(
    () =>
      fedFlows.filter((entry) => {
        if (entry.item.flow.status === "archived") return false;
        if (hostFilter !== "all" && entry.host_id !== hostFilter) return false;
        return true;
      }),
    [fedFlows, hostFilter]
  );

  const visibleHostErrors = useMemo(() => {
    if (hostFilter === "all") return hostErrors;
    return hostErrors.filter((e) => e.host_id === hostFilter);
  }, [hostErrors, hostFilter]);

  const getOverviewDisplayStatus = (o: FlowOverview) =>
    resolveFlowDisplayStatus({
      flowStatus: o.flow.status,
      orchestratorBusy: o.orchestrator_busy,
      activeNodeCount: o.active_nodes.length,
      runningNodeCount: o.running_nodes,
      interruptedNodeCount: o.interrupted_nodes,
      pendingApprovalCount: o.pending_approvals,
    });

  const stats = useMemo(() => {
    let runningFlows = 0;
    let activeAgents = 0;
    let pendingApprovals = 0;
    let interruptedFlows = 0;
    for (const entry of nonArchived) {
      const o = entry.item;
      if (getOverviewDisplayStatus(o) === "running") {
        runningFlows += 1;
      }
      activeAgents += o.active_nodes.length + (o.orchestrator_busy ? 1 : 0);
      pendingApprovals += o.pending_approvals;
      if (o.interrupted_nodes > 0 || o.failed_nodes > 0 || o.flow.status === "failed") {
        interruptedFlows += 1;
      }
    }
    // 按主机维度精确统计待审批数：联邦审批成功的主机采用精确值，查询失败的主机回退流程总览计数避免抹零
    if (hasLoadedFedRef.current) {
      const pendingByHost = new Map<HostId, number>();
      for (const entry of fedApprovals) {
        if (entry.item.status !== "pending") continue;
        if (aprErrorHostIds.has(entry.host_id)) continue;
        if (hostFilter !== "all" && entry.host_id !== hostFilter) continue;
        pendingByHost.set(entry.host_id, (pendingByHost.get(entry.host_id) ?? 0) + 1);
      }
      const fallbackByHost = new Map<HostId, number>();
      for (const entry of nonArchived) {
        if (aprErrorHostIds.has(entry.host_id)) {
          fallbackByHost.set(
            entry.host_id,
            (fallbackByHost.get(entry.host_id) ?? 0) + entry.item.pending_approvals
          );
        }
      }
      pendingApprovals = 0;
      for (const count of pendingByHost.values()) pendingApprovals += count;
      for (const count of fallbackByHost.values()) pendingApprovals += count;
    }
    let readyRuntimes = 0;
    if (hostFilter === "all") {
      readyRuntimes += runtimeConfigs.filter((r) => r.status === "ready").length;
      for (const h of hosts) {
        const list = runtimeConfigsByHost[h.id] ?? [];
        readyRuntimes += list.filter((r) => r.status === "ready").length;
      }
    } else if (hostFilter === LOCAL_HOST_ID) {
      readyRuntimes = runtimeConfigs.filter((r) => r.status === "ready").length;
    } else {
      readyRuntimes = (runtimeConfigsByHost[hostFilter] ?? []).filter(
        (r) => r.status === "ready"
      ).length;
    }
    return { runningFlows, activeAgents, pendingApprovals, interruptedFlows, readyRuntimes };
  }, [nonArchived, fedApprovals, aprErrorHostIds, hostFilter, runtimeConfigs, hosts, runtimeConfigsByHost]);

  const isAttentionFlow = (o: FlowOverview) =>
    o.pending_approvals > 0 ||
    o.interrupted_nodes > 0 ||
    o.failed_nodes > 0 ||
    o.flow.status === "waiting_approval" ||
    o.flow.status === "failed";

  const attentionItems = useMemo(
    () => nonArchived.filter((entry) => isAttentionFlow(entry.item)),
    [nonArchived]
  );

  // 将待审批与异常中断工作流置顶显示，替代独立的重复告警大框
  const filteredFlows = useMemo(() => {
    const list = nonArchived.filter((entry) => {
      const o = entry.item;
      if (wsFilter !== "all" && makeWsFilterKey(entry.host_id, o.workspace_id) !== wsFilter) {
        return false;
      }
      if (filter === "active") {
        return !isAttentionFlow(o) && o.flow.status !== "completed";
      }
      if (filter === "attention") {
        return isAttentionFlow(o);
      }
      if (filter === "completed") {
        return o.flow.status === "completed";
      }
      return true;
    });
    return [...list].sort((a, b) => {
      const attDiff = Number(isAttentionFlow(b.item)) - Number(isAttentionFlow(a.item));
      if (attDiff !== 0) return attDiff;
      const runDiff =
        Number(getOverviewDisplayStatus(b.item) === "running") -
        Number(getOverviewDisplayStatus(a.item) === "running");
      if (runDiff !== 0) return runDiff;
      return (
        (Date.parse(b.item.flow.updated_at || b.item.flow.created_at) || 0) -
        (Date.parse(a.item.flow.updated_at || a.item.flow.created_at) || 0)
      );
    });
  }, [nonArchived, wsFilter, filter]);

  // 按「主机 + 项目」分组，有待处理/运行中任务的分组排在前面
  const groupedFlows = useMemo(() => {
    const groups = new Map<
      string,
      {
        groupKey: string;
        hostId: HostId;
        workspaceId: string;
        workspaceName: string;
        items: HostTagged<FlowOverview>[];
        attentionCount: number;
        runningCount: number;
      }
    >();
    for (const entry of filteredFlows) {
      const o = entry.item;
      const gKey = makeWsFilterKey(entry.host_id, o.workspace_id);
      let g = groups.get(gKey);
      if (!g) {
        g = {
          groupKey: gKey,
          hostId: entry.host_id,
          workspaceId: o.workspace_id,
          workspaceName: o.workspace_name || "未命名项目",
          items: [],
          attentionCount: 0,
          runningCount: 0,
        };
        groups.set(gKey, g);
      }
      g.items.push(entry);
      if (isAttentionFlow(o)) g.attentionCount += 1;
      if (getOverviewDisplayStatus(o) === "running") g.runningCount += 1;
    }
    return Array.from(groups.values()).sort((a, b) => {
      if (b.attentionCount !== a.attentionCount) return b.attentionCount - a.attentionCount;
      if (b.runningCount !== a.runningCount) return b.runningCount - a.runningCount;
      return a.workspaceName.localeCompare(b.workspaceName);
    });
  }, [filteredFlows]);

  const handleRefreshAll = async () => {
    await Promise.all([onRefresh(), loadFederated()]);
  };

  const handleRecover = async (entry: HostTagged<FlowOverview>) => {
    const o = entry.item;
    const key = `${entry.host_id}::${o.flow.flow_id}`;
    setRecoveringKey(key);
    try {
      const plan = await api.forHost(entry.host_id).recoverFlow(o.workspace_id, o.flow.flow_id);
      toast.ok(
        `已恢复断点：${plan.interrupted_nodes.length} 个中断节点、${plan.pending_approvals.length} 个待审批`
      );
      await handleRefreshAll();
      onOpenFlow(o.workspace_id, o.flow.flow_id, undefined, entry.host_id);
    } catch (e) {
      toast.err(`恢复断点失败：${String(e)}`);
    } finally {
      setRecoveringKey(null);
    }
  };

  const handleQuickLaunch = async () => {
    if (!launchWsId || !launchMarketKey || !launchHostOnline) return;
    const [mid, ver] = launchMarketKey.split("@");
    if (launchYaml === null) {
      toast.warn("工作流配置加载中，请稍候再试");
      return;
    }
    const fields = extractWorkflowInputs(launchYaml);
    const missing = findMissingRequiredInputs(fields, launchInputs);
    if (missing.length > 0) {
      setLaunchInvalidKeys(missing.map((m) => m.key));
      toast.err(formatMissingRequiredInputs(missing));
      return;
    }
    setLaunching(true);
    try {
      const inputs = serializeLaunchInputs(fields, launchInputs);
      await onStartFlow(
        launchWsId,
        mid,
        ver,
        inputs,
        launchCustomId.trim() || undefined,
        launchOrchMode || undefined,
        launchHostId
      );
      setLaunchOpen(false);
      setLaunchCustomId("");
      setLaunchOrchMode("");
      setLaunchInvalidKeys([]);
      toast.ok(
        launchHostId === LOCAL_HOST_ID
          ? "工作流已启动，正在打开运行画布"
          : `已在「${resolveHostDisplayName(launchHostId, hosts)}」启动工作流`
      );
    } catch (e) {
      toast.err(`启动失败：${String(e)}`);
    } finally {
      setLaunching(false);
    }
  };

  const activeCount = useMemo(
    () =>
      nonArchived.filter(
        (entry) => !isAttentionFlow(entry.item) && entry.item.flow.status !== "completed"
      ).length,
    [nonArchived]
  );

  const isRefreshing = loading || fedLoading;
  const completedCount = useMemo(
    () => nonArchived.filter((entry) => entry.item.flow.status === "completed").length,
    [nonArchived]
  );

  return (
    <Sheet className="zf-tower-sheet" ariaLabel={t("nav.tower")}>
      {/* 外置底座标题行：仅呈现页面身份、安静就绪提示与主操作，彻底清空杂乱控件 */}
      <SheetHeader
        leadingSlot={leadingSlot}
        reserveWindowControls
        left={
          <div className="zf-head-identity" data-tauri-drag-region>
            <Activity size={15} strokeWidth={1.5} className="zf-head-identity-icon" />
            <span className="zf-sheet-header-title">{t("nav.tower")}</span>
            <span
              className="zf-head-status-quiet zf-tabular"
              title={`${stats.readyRuntimes} 个运行时处于就绪状态`}
            >
              <span
                className={`zf-head-status-dot ${stats.readyRuntimes > 0 ? "is-ok" : "is-warn"}`}
                aria-hidden="true"
              />
              <span>{stats.readyRuntimes} 运行时就绪</span>
            </span>
          </div>
        }
        right={
          <>
            <Button
              variant="ghost"
              size="icon"
              disabled={isRefreshing}
              title="刷新"
              aria-label="刷新"
              onClick={() => void handleRefreshAll()}
            >
              <RefreshCw size={14} strokeWidth={1.5} className={isRefreshing ? "zf-spin" : ""} />
            </Button>
            {fedWorkspaces.length > 0 ? (
              <Button
                variant="primary"
                size="sm"
                onClick={() => setLaunchOpen((prev) => !prev)}
              >
                <Play size={13} strokeWidth={1.5} /> 启动工作流
              </Button>
            ) : (
              <Button variant="primary" size="sm" onClick={onAddWorkspace}>
                <FolderPlus size={13} strokeWidth={1.5} /> 添加项目
              </Button>
            )}
          </>
        }
      />

      <div className="zf-tower-root zf-sheet-body">
        <div className="zf-page-container zf-tower-container">
          <FederatedErrorsBanner
            hostErrors={visibleHostErrors}
            retrying={isRefreshing}
            onRetry={() => void handleRefreshAll()}
          />

          {/* 四张三段式发丝线摘要砖（极细 6% 内发丝线，选中切无框柔底） */}
          <div className="zf-telemetry-grid">
            <button
              type="button"
              className={`zf-telemetry-card${filter === "active" ? " is-active" : ""}`}
              aria-pressed={filter === "active"}
              title={filter === "active" ? "再次点击显示全部工作流" : "筛选进行中的工作流"}
              onClick={() => setFilter((prev) => (prev === "active" ? "all" : "active"))}
            >
              <span className="zf-tower-kpi-head">
                <Activity size={13} strokeWidth={1.5} />
                <span>运行中</span>
              </span>
              <strong className="zf-tower-kpi-val zf-tabular">{stats.runningFlows}</strong>
              <span className="zf-tower-kpi-sub zf-tabular">
                {filter === "active" ? "已筛选进行中 · 点击重置" : `${stats.activeAgents} 个活跃节点`}
              </span>
            </button>

            <button
              type="button"
              className="zf-telemetry-card"
              title="打开收件箱查看待审批事项"
              onClick={onOpenApprovals}
            >
              <span className="zf-tower-kpi-head">
                <AlertTriangle size={13} strokeWidth={1.5} />
                <span>待审批</span>
              </span>
              <strong
                className="zf-tower-kpi-val zf-tabular"
                style={{ color: stats.pendingApprovals > 0 ? "var(--zf-warn-fg)" : undefined }}
              >
                {stats.pendingApprovals}
              </strong>
              <span className="zf-tower-kpi-sub">
                {stats.pendingApprovals > 0 ? "点击前往收件箱处理" : "暂无待审批决策"}
              </span>
            </button>

            <button
              type="button"
              className={`zf-telemetry-card${filter === "attention" ? " is-active" : ""}`}
              aria-pressed={filter === "attention"}
              title={filter === "attention" ? "再次点击显示全部工作流" : "筛选待处理与异常中断的工作流"}
              onClick={() => setFilter((prev) => (prev === "attention" ? "all" : "attention"))}
            >
              <span className="zf-tower-kpi-head">
                <ShieldAlert size={13} strokeWidth={1.5} />
                <span>异常中断</span>
              </span>
              <strong
                className="zf-tower-kpi-val zf-tabular"
                style={{ color: stats.interruptedFlows > 0 ? "var(--zf-err-fg)" : undefined }}
              >
                {stats.interruptedFlows}
              </strong>
              <span className="zf-tower-kpi-sub">
                {filter === "attention"
                  ? "已筛选异常 · 点击重置"
                  : stats.interruptedFlows > 0
                    ? "点击筛选异常流程"
                    : "全部运行链路健康"}
              </span>
            </button>

            <button
              type="button"
              className="zf-telemetry-card"
              title="重置筛选并显示全部项目的活跃流程"
              onClick={() => {
                setFilter("all");
                setHostFilter("all");
                setWsFilter("all");
              }}
            >
              <span className="zf-tower-kpi-head">
                <Folder size={13} strokeWidth={1.5} />
                <span>托管项目</span>
              </span>
              <strong className="zf-tower-kpi-val zf-tabular">{scopedWorkspaces.length}</strong>
              <span className="zf-tower-kpi-sub zf-tabular">
                {filter !== "all" || wsFilter !== "all" || hostFilter !== "all"
                  ? "点击重置全部筛选"
                  : `${nonArchived.length} 条活跃流程`}
              </span>
            </button>
          </div>

          {/* 静默筛选工具栏：居中对齐于摘要砖与列表之间，零多余硬框 */}
          <div className="zf-tower-toolbar">
            <SegmentedControl<"all" | "active" | "attention" | "completed">
              size="sm"
              value={filter}
              onChange={setFilter}
              options={[
                { value: "all", label: "全部", count: nonArchived.length },
                { value: "active", label: "进行中", count: activeCount },
                { value: "attention", label: "待处理", count: attentionItems.length },
                { value: "completed", label: "已完成", count: completedCount },
              ]}
            />

            <div className="zf-tower-toolbar-end">
              {hasRemoteHosts && (
                <Select
                  size="sm"
                  variant="quiet"
                  aria-label="筛选主机"
                  value={hostFilter}
                  onValueChange={setHostFilter}
                  options={hostFilterOptions}
                />
              )}
              {scopedWorkspaces.length > 1 && (
                <Select
                  size="sm"
                  variant="quiet"
                  value={wsFilter}
                  aria-label="按项目筛选"
                  onChange={(e) => setWsFilter(e.target.value)}
                >
                  <option value="all">全部项目 ({scopedWorkspaces.length})</option>
                  {scopedWorkspaces.map((entry) => {
                    const key = makeWsFilterKey(entry.host_id, entry.item.id);
                    const hostLabel =
                      hasRemoteHosts && hostFilter === "all"
                        ? ` · ${resolveHostDisplayName(entry.host_id, hosts)}`
                        : "";
                    return (
                      <option key={key} value={key}>
                        {entry.item.name}
                        {hostLabel}
                      </option>
                    );
                  })}
                </Select>
              )}
              <span className="zf-tower-toolbar-meta zf-tabular">
                共 {filteredFlows.length} 项
              </span>
            </div>
          </div>

          {/* 快捷发起面板（按需展开，轻浮纸感卡片） */}
          {launchOpen && fedWorkspaces.length > 0 && (
            <Card variant="elevated" padding="lg" className="zf-tower-launch-panel">
              <div className="zf-tower-launch-head">
                <div className="zf-tower-launch-title">
                  <Play size={14} strokeWidth={1.5} />
                  <span>启动工作流</span>
                </div>
                <Button variant="ghost" size="sm" onClick={() => setLaunchOpen(false)}>
                  收起
                </Button>
              </div>

              {hasRemoteHosts && (
                <Field
                  label="目标主机"
                  hint={!launchHostOnline ? "该主机当前离线，连接后方可启动" : undefined}
                >
                  <Select
                    value={launchHostId}
                    onValueChange={(next) => {
                      setLaunchHostId(next);
                      setLaunchWsId("");
                    }}
                    options={[
                      { value: LOCAL_HOST_ID, label: "本机" },
                      ...hosts.map((h) => {
                        const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
                        return {
                          value: h.id,
                          label: `${h.name}${st.phase === "connected" ? "" : "（离线）"}`,
                          disabled: st.phase !== "connected",
                        };
                      }),
                    ]}
                  />
                </Field>
              )}

              <div className="zf-form-grid-2">
                <Field label="目标项目">
                  <Select
                    value={launchWsId}
                    disabled={launchHostWorkspaces.length === 0}
                    onChange={(e) => setLaunchWsId(e.target.value)}
                  >
                    {launchHostWorkspaces.length === 0 ? (
                      <option value="">该主机暂无项目</option>
                    ) : (
                      launchHostWorkspaces.map((ws) => (
                        <option key={ws.id} value={ws.id}>
                          {ws.name} ({ws.root_path})
                        </option>
                      ))
                    )}
                  </Select>
                </Field>
                <Field label="工作流模板">
                  <Select
                    value={launchMarketKey}
                    onChange={(e) => setLaunchMarketKey(e.target.value)}
                  >
                    {marketEntries.map((m) => (
                      <option key={`${m.id}@${m.version}`} value={`${m.id}@${m.version}`}>
                        {m.name} ({m.id}@{m.version})
                      </option>
                    ))}
                  </Select>
                </Field>
              </div>

              <FlowLaunchForm
                compact
                workflowYaml={launchYaml}
                values={launchInputs}
                onChangeValues={(next) => {
                  setLaunchInputs(next);
                  if (launchInvalidKeys.length > 0) setLaunchInvalidKeys([]);
                }}
                invalidKeys={launchInvalidKeys}
                customFlowId={launchCustomId}
                onChangeCustomFlowId={setLaunchCustomId}
                orchestrationMode={launchOrchMode}
                onChangeOrchestrationMode={setLaunchOrchMode}
              />

              <div className="zf-tower-launch-actions">
                <Button variant="ghost" size="sm" onClick={() => setLaunchOpen(false)}>
                  取消
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={launching || !launchHostOnline || !launchWsId || !launchMarketKey}
                  onClick={() => void handleQuickLaunch()}
                >
                  <Play size={13} strokeWidth={1.5} /> {launching ? "启动中…" : "启动"}
                </Button>
              </div>
            </Card>
          )}

          {/* 按主机与项目分组的无框滑行列表与降噪阶段轨 */}
          {fedWorkspaces.length === 0 ? (
            <Card variant="well" padding="lg" className="zf-tower-empty-well">
              <EmptyState
                icon={<FolderPlus size={20} strokeWidth={1.5} />}
                title="暂无项目"
                description="绑定代码仓库目录后即可发起工作流会话。"
                action={
                  <Button variant="primary" size="md" onClick={onAddWorkspace}>
                    <FolderPlus size={14} strokeWidth={1.5} /> 添加项目
                  </Button>
                }
              />
            </Card>
          ) : filteredFlows.length === 0 ? (
            <Card variant="well" padding="lg" className="zf-tower-empty-well">
              <EmptyState
                icon={<CheckCircle2 size={20} strokeWidth={1.5} />}
                title="暂无匹配工作流"
                description="切换筛选条件或启动新工作流。"
                action={
                  <Button variant="primary" size="md" onClick={() => setLaunchOpen(true)}>
                    <Play size={14} strokeWidth={1.5} /> 启动工作流
                  </Button>
                }
              />
            </Card>
          ) : (
            <div className="zf-ov-groups">
              {groupedFlows.map((group) => {
                const isFolded = Boolean(foldedGroups[group.groupKey]);
                return (
                  <section
                    key={group.groupKey}
                    className={`zf-ov-group ${isFolded ? "is-folded" : ""}`.trim()}
                  >
                    <button
                      type="button"
                      className="zf-ov-group-head"
                      aria-expanded={!isFolded}
                      onClick={() =>
                        setFoldedGroups((prev) => ({
                          ...prev,
                          [group.groupKey]: !prev[group.groupKey],
                        }))
                      }
                    >
                      <ChevronDown
                        size={14}
                        strokeWidth={1.5}
                        className="zf-ov-group-chevron"
                      />
                      <Folder size={14} strokeWidth={1.5} className="zf-ov-group-folder" />
                      <span className="zf-ov-group-name">{group.workspaceName}</span>
                      <HostSourceBadge hostId={group.hostId} />
                      <span className="zf-ov-group-count zf-tabular">{group.items.length}</span>
                      {group.attentionCount > 0 && (
                        <span className="zf-ov-group-attention zf-tabular">
                          {group.attentionCount} 待处理
                        </span>
                      )}
                    </button>

                    {!isFolded && (
                      <div className="zf-ov-rows">
                        {group.items.map((entry) => {
                          const o = entry.item;
                          const itemKey = `${entry.host_id}::${o.flow.flow_id}`;
                          const title = getFlowTitle(o);
                          const displayStatus = getOverviewDisplayStatus(o);
                          const stMeta = statusMeta(displayStatus);
                          const pct =
                            o.total_nodes > 0
                              ? Math.round((o.completed_nodes / o.total_nodes) * 100)
                              : 0;
                          const needsAttention = isAttentionFlow(o);
                          return (
                            <div
                              key={itemKey}
                              role="button"
                              tabIndex={0}
                              className={`zf-ov-row ${needsAttention ? "is-attention" : ""}`.trim()}
                              onClick={() =>
                                onOpenFlow(o.workspace_id, o.flow.flow_id, undefined, entry.host_id)
                              }
                              onKeyDown={(e) => {
                                if (e.key === "Enter" || e.key === " ") {
                                  e.preventDefault();
                                  onOpenFlow(
                                    o.workspace_id,
                                    o.flow.flow_id,
                                    undefined,
                                    entry.host_id
                                  );
                                }
                              }}
                            >
                              <div className="zf-ov-row-top">
                                <span
                                  className={`zf-ov-status-dot ${stMeta.dotClass}`}
                                  title={stMeta.label}
                                  aria-hidden="true"
                                />
                                <strong className="zf-ov-row-title" title={title}>
                                  {title}
                                </strong>
                                <span className={`zf-ov-row-status ${stMeta.dotClass}`}>
                                  {stMeta.label}
                                </span>
                                {o.pending_approvals > 0 && (
                                  <Badge variant="warn" className="zf-tabular">
                                    {o.pending_approvals} 待审
                                  </Badge>
                                )}
                                <span className="zf-ov-row-workflow">
                                  {o.flow.workflow_name}
                                </span>

                                <div
                                  className="zf-ov-row-right"
                                  onClick={(e) => e.stopPropagation()}
                                >
                                  {o.interrupted_nodes > 0 && (
                                    <Button
                                      variant="secondary"
                                      size="xs"
                                      disabled={recoveringKey === itemKey}
                                      onClick={() => void handleRecover(entry)}
                                    >
                                      <RotateCcw size={11} strokeWidth={1.5} /> 恢复断点
                                    </Button>
                                  )}
                                  {o.flow.total_reworks > 0 && (
                                    <span className="zf-ov-row-rework zf-tabular">
                                      返工 {o.flow.total_reworks}
                                    </span>
                                  )}
                                  {o.total_nodes > 0 && (
                                    <span
                                      className="zf-ov-row-progress zf-tabular"
                                      title={`已完成 ${o.completed_nodes}/${o.total_nodes} 个节点 (${pct}%)`}
                                    >
                                      {o.completed_nodes}/{o.total_nodes}
                                    </span>
                                  )}
                                  <span className="zf-ov-row-time zf-tabular">
                                    <Clock size={12} strokeWidth={1.5} />
                                    {formatDuration(o.flow.created_at)}
                                  </span>
                                </div>
                              </div>

                              {/* 降噪阶段进度轨：仅运行中/待审批/异常点亮语义色，已完成退回静谧微灰 */}
                              {o.stages.length > 0 && (
                                <div className="zf-ov-row-stages" aria-label="阶段进度">
                                  {o.stages.map((st, idx) => (
                                    <div key={st.node_key} className="zf-ov-stage-wrap">
                                      {idx > 0 && <span className="zf-ov-stage-link" />}
                                      <span
                                        className={`zf-ov-stage-chip ${stageTone(st.status)} ${
                                          st.is_dynamic ? "is-dynamic-node" : ""
                                        }`.trim()}
                                        title={`${st.title} (${st.status})`}
                                      >
                                        <span className="zf-ov-stage-dot" aria-hidden="true" />
                                        {st.is_dynamic && <Layers size={10} />}
                                        <span className="zf-truncate">{st.title}</span>
                                        {st.child_total > 0 && (
                                          <span className="zf-tabular zf-ov-stage-count">
                                            {st.child_done}/{st.child_total}
                                          </span>
                                        )}
                                      </span>
                                    </div>
                                  ))}
                                </div>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </section>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </Sheet>
  );
}

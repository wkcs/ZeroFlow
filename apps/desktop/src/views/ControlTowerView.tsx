import { useEffect, useMemo, useState, type ReactNode } from "react";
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
import type {
  FlowOverview,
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
  onOpenFlow: (workspaceId: string, flowId: string, nodeKey?: string) => void;
  onOpenApprovals: () => void;
  onOpenStudio: () => void;
  onAddWorkspace: () => void;
  onStartFlow: (
    workspaceId: string,
    marketId: string,
    version: string,
    inputs: Record<string, unknown>,
    flowId?: string,
    orchestrationModeOverride?: string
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
  const [filter, setFilter] = useState<"all" | "active" | "attention" | "completed">("all");
  const [wsFilter, setWsFilter] = useState<string>("all");
  const [recoveringFlowId, setRecoveringFlowId] = useState<string | null>(null);
  const [foldedGroups, setFoldedGroups] = useState<Record<string, boolean>>({});

  // Quick Launch state
  const [launchOpen, setLaunchOpen] = useState(false);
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

  useEffect(() => {
    // 项目被删除后，回退失效的项目筛选与快速启动默认项目
    if (wsFilter !== "all" && !workspaces.some((w) => w.id === wsFilter)) {
      setWsFilter("all");
    }
    if (launchWsId && workspaces.some((w) => w.id === launchWsId)) return;
    if (workspaces[0]) setLaunchWsId(workspaces[0].id);
    else if (launchWsId) setLaunchWsId("");
  }, [workspaces, launchWsId, wsFilter]);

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
    () => overviews.filter((o) => o.flow.status !== "archived"),
    [overviews]
  );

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
    for (const o of nonArchived) {
      if (getOverviewDisplayStatus(o) === "running") {
        runningFlows += 1;
      }
      activeAgents += o.active_nodes.length + (o.orchestrator_busy ? 1 : 0);
      pendingApprovals += o.pending_approvals;
      if (o.interrupted_nodes > 0 || o.failed_nodes > 0 || o.flow.status === "failed") {
        interruptedFlows += 1;
      }
    }
    const readyRuntimes = runtimeConfigs.filter((r) => r.status === "ready").length;
    return { runningFlows, activeAgents, pendingApprovals, interruptedFlows, readyRuntimes };
  }, [nonArchived, runtimeConfigs]);

  const isAttentionFlow = (o: FlowOverview) =>
    o.pending_approvals > 0 ||
    o.interrupted_nodes > 0 ||
    o.failed_nodes > 0 ||
    o.flow.status === "waiting_approval" ||
    o.flow.status === "failed";

  const attentionItems = useMemo(
    () => nonArchived.filter(isAttentionFlow),
    [nonArchived]
  );

  // 将待审批与异常中断工作流置顶显示，替代独立的重复告警大框
  const filteredFlows = useMemo(() => {
    const list = nonArchived.filter((o) => {
      if (wsFilter !== "all" && o.workspace_id !== wsFilter) return false;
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
      const attDiff = Number(isAttentionFlow(b)) - Number(isAttentionFlow(a));
      if (attDiff !== 0) return attDiff;
      const runDiff =
        Number(getOverviewDisplayStatus(b) === "running") -
        Number(getOverviewDisplayStatus(a) === "running");
      if (runDiff !== 0) return runDiff;
      return (
        (Date.parse(b.flow.updated_at || b.flow.created_at) || 0) -
        (Date.parse(a.flow.updated_at || a.flow.created_at) || 0)
      );
    });
  }, [nonArchived, wsFilter, filter]);

  // 按项目分组，有待处理/运行中任务的分组排在前面
  const groupedFlows = useMemo(() => {
    const groups = new Map<
      string,
      {
        workspaceId: string;
        workspaceName: string;
        items: FlowOverview[];
        attentionCount: number;
        runningCount: number;
      }
    >();
    for (const o of filteredFlows) {
      let g = groups.get(o.workspace_id);
      if (!g) {
        g = {
          workspaceId: o.workspace_id,
          workspaceName: o.workspace_name || "未命名项目",
          items: [],
          attentionCount: 0,
          runningCount: 0,
        };
        groups.set(o.workspace_id, g);
      }
      g.items.push(o);
      if (isAttentionFlow(o)) g.attentionCount += 1;
      if (getOverviewDisplayStatus(o) === "running") g.runningCount += 1;
    }
    return Array.from(groups.values()).sort((a, b) => {
      if (b.attentionCount !== a.attentionCount) return b.attentionCount - a.attentionCount;
      if (b.runningCount !== a.runningCount) return b.runningCount - a.runningCount;
      return a.workspaceName.localeCompare(b.workspaceName);
    });
  }, [filteredFlows]);

  const handleRecover = async (o: FlowOverview) => {
    setRecoveringFlowId(o.flow.flow_id);
    try {
      const plan = await api.recoverFlow(o.workspace_id, o.flow.flow_id);
      toast.ok(
        `已恢复断点：${plan.interrupted_nodes.length} 个中断节点、${plan.pending_approvals.length} 个待审批`
      );
      await onRefresh();
      onOpenFlow(o.workspace_id, o.flow.flow_id);
    } catch (e) {
      toast.err(`恢复断点失败：${String(e)}`);
    } finally {
      setRecoveringFlowId(null);
    }
  };

  const handleQuickLaunch = async () => {
    if (!launchWsId || !launchMarketKey) return;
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
        launchOrchMode || undefined
      );
      setLaunchOpen(false);
      setLaunchCustomId("");
      setLaunchOrchMode("");
      setLaunchInvalidKeys([]);
      toast.ok("工作流已启动，正在打开运行画布");
    } catch (e) {
      toast.err(`启动失败：${String(e)}`);
    } finally {
      setLaunching(false);
    }
  };

  const activeCount = useMemo(
    () => nonArchived.filter((o) => !isAttentionFlow(o) && o.flow.status !== "completed").length,
    [nonArchived]
  );

  const completedCount = useMemo(
    () => nonArchived.filter((o) => o.flow.status === "completed").length,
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
              disabled={loading}
              title="刷新"
              aria-label="刷新"
              onClick={() => void onRefresh()}
            >
              <RefreshCw size={14} strokeWidth={1.5} className={loading ? "zf-spin" : ""} />
            </Button>
            {workspaces.length > 0 ? (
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
                setWsFilter("all");
              }}
            >
              <span className="zf-tower-kpi-head">
                <Folder size={13} strokeWidth={1.5} />
                <span>托管项目</span>
              </span>
              <strong className="zf-tower-kpi-val zf-tabular">{workspaces.length}</strong>
              <span className="zf-tower-kpi-sub zf-tabular">
                {filter !== "all" || wsFilter !== "all"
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
              {workspaces.length > 1 && (
                <Select
                  size="sm"
                  variant="quiet"
                  value={wsFilter}
                  aria-label="按项目筛选"
                  onChange={(e) => setWsFilter(e.target.value)}
                >
                  <option value="all">全部项目 ({workspaces.length})</option>
                  {workspaces.map((ws) => (
                    <option key={ws.id} value={ws.id}>
                      {ws.name}
                    </option>
                  ))}
                </Select>
              )}
              <span className="zf-tower-toolbar-meta zf-tabular">
                共 {filteredFlows.length} 项
              </span>
            </div>
          </div>

          {/* 快捷发起面板（按需展开，轻浮纸感卡片） */}
          {launchOpen && workspaces.length > 0 && (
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

              <div className="zf-form-grid-2">
                <Field label="目标项目">
                  <Select value={launchWsId} onChange={(e) => setLaunchWsId(e.target.value)}>
                    {workspaces.map((ws) => (
                      <option key={ws.id} value={ws.id}>
                        {ws.name} ({ws.root_path})
                      </option>
                    ))}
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
                  disabled={launching || !launchWsId || !launchMarketKey}
                  onClick={() => void handleQuickLaunch()}
                >
                  <Play size={13} strokeWidth={1.5} /> {launching ? "启动中…" : "启动"}
                </Button>
              </div>
            </Card>
          )}

          {/* 按项目分组的无框滑行列表与降噪阶段轨 */}
          {workspaces.length === 0 ? (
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
                const isFolded = Boolean(foldedGroups[group.workspaceId]);
                return (
                  <section
                    key={group.workspaceId}
                    className={`zf-ov-group ${isFolded ? "is-folded" : ""}`.trim()}
                  >
                    <button
                      type="button"
                      className="zf-ov-group-head"
                      aria-expanded={!isFolded}
                      onClick={() =>
                        setFoldedGroups((prev) => ({
                          ...prev,
                          [group.workspaceId]: !prev[group.workspaceId],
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
                      <span className="zf-ov-group-count zf-tabular">{group.items.length}</span>
                      {group.attentionCount > 0 && (
                        <span className="zf-ov-group-attention zf-tabular">
                          {group.attentionCount} 待处理
                        </span>
                      )}
                    </button>

                    {!isFolded && (
                      <div className="zf-ov-rows">
                        {group.items.map((o) => {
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
                              key={o.flow.flow_id}
                              role="button"
                              tabIndex={0}
                              className={`zf-ov-row ${needsAttention ? "is-attention" : ""}`.trim()}
                              onClick={() => onOpenFlow(o.workspace_id, o.flow.flow_id)}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" || e.key === " ") {
                                  e.preventDefault();
                                  onOpenFlow(o.workspace_id, o.flow.flow_id);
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
                                      disabled={recoveringFlowId === o.flow.flow_id}
                                      onClick={() => void handleRecover(o)}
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

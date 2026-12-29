import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  Clock,
  FolderPlus,
  Layers,
  Play,
  RefreshCw,
  RotateCcw,
} from "lucide-react";
import { api } from "../api";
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
  PageHeader,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  Select,
  StatusBadge,
  resolveFlowDisplayStatus,
  TitlebarPortal,
  toast,
} from "../components/ui";
import type {
  FlowOverview,
  MarketEntry,
  RuntimeView,
  WorkspaceRecord,
} from "../types";

interface Props {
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

export function ControlTowerView({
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
  const [filter, setFilter] = useState<"all" | "active" | "attention" | "completed">("all");
  const [wsFilter, setWsFilter] = useState<string>("all");
  const [recoveringFlowId, setRecoveringFlowId] = useState<string | null>(null);

  // Quick Launch Bar state
  const [launchOpen, setLaunchOpen] = useState(false);
  const [launchWsId, setLaunchWsId] = useState<string>(workspaces[0]?.id ?? "");
  const [launchMarketKey, setLaunchMarketKey] = useState<string>(
    marketEntries[0] ? `${marketEntries[0].id}@${marketEntries[0].version}` : ""
  );
  const [launchYaml, setLaunchYaml] = useState<string | null>(null);
  const [launchInputs, setLaunchInputs] = useState<Record<string, unknown>>({});
  // 必填项校验未通过时高亮展示的字段 key 列表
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
      return (Date.parse(b.flow.updated_at || b.flow.created_at) || 0) -
        (Date.parse(a.flow.updated_at || a.flow.created_at) || 0);
    });
  }, [nonArchived, wsFilter, filter]);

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

  return (
    <div className="zf-tower-root">
      {/* 单行工具栏上移融入窗口顶栏 */}
      <TitlebarPortal>
        <div className="zf-titlebar-page-bar" data-tauri-drag-region>
          <PageHeader
            left={
              <>
                <SegmentedControl<"all" | "active" | "attention" | "completed">
                  size="sm"
                  value={filter}
                  onChange={setFilter}
                  options={[
                    { value: "all", label: "全部", count: nonArchived.length },
                    { value: "active", label: "进行中", count: activeCount },
                    { value: "attention", label: "待处理", count: attentionItems.length },
                    {
                      value: "completed",
                      label: "已完成",
                      count: nonArchived.filter((o) => o.flow.status === "completed").length,
                    },
                  ]}
                />
                <Badge variant={stats.readyRuntimes > 0 ? "ok" : "warn"} dot>
                  {stats.readyRuntimes} 运行时就绪
                </Badge>
              </>
            }
            right={
              <>
                {workspaces.length > 1 && (
                  <div style={{ width: 168 }}>
                    <Select size="sm" value={wsFilter} onChange={(e) => setWsFilter(e.target.value)}>
                      <option value="all">全部项目 ({workspaces.length})</option>
                      {workspaces.map((ws) => (
                        <option key={ws.id} value={ws.id}>
                          {ws.name}
                        </option>
                      ))}
                    </Select>
                  </div>
                )}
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
        </div>
      </TitlebarPortal>

      {/* 一体式遥测指标带：四张卡片均可点击，筛选类支持再次点击恢复全部 */}
      <Card padding="none" radius="lg" className="zf-telemetry-strip">
        <button
          type="button"
          className={`zf-telemetry-cell${filter === "active" ? " is-active" : ""}`}
          aria-pressed={filter === "active"}
          title={filter === "active" ? "再次点击显示全部工作流" : "筛选进行中的工作流"}
          onClick={() => setFilter((prev) => (prev === "active" ? "all" : "active"))}
        >
          <span className="zf-tower-kpi-label">运行中</span>
          <div className="zf-tower-kpi-row">
            <strong className="zf-tower-kpi-val zf-tabular">{stats.runningFlows}</strong>
            <span className="zf-tower-kpi-sub zf-tabular">
              {filter === "active" ? "点击显示全部" : `${stats.activeAgents} 个活跃节点`}
            </span>
          </div>
        </button>
        <button
          type="button"
          className="zf-telemetry-cell"
          title="打开决策收件箱查看待审批事项"
          onClick={onOpenApprovals}
        >
          <span className="zf-tower-kpi-label">待审批</span>
          <div className="zf-tower-kpi-row">
            <strong
              className="zf-tower-kpi-val zf-tabular"
              style={{ color: stats.pendingApprovals > 0 ? "var(--zf-warn-fg)" : undefined }}
            >
              {stats.pendingApprovals}
            </strong>
            <span className="zf-tower-kpi-sub">前往收件箱</span>
          </div>
        </button>
        <button
          type="button"
          className={`zf-telemetry-cell${filter === "attention" ? " is-active" : ""}`}
          aria-pressed={filter === "attention"}
          title={filter === "attention" ? "再次点击显示全部工作流" : "筛选待处理与异常中断的工作流"}
          onClick={() => setFilter((prev) => (prev === "attention" ? "all" : "attention"))}
        >
          <span className="zf-tower-kpi-label">异常中断</span>
          <div className="zf-tower-kpi-row">
            <strong
              className="zf-tower-kpi-val zf-tabular"
              style={{ color: stats.interruptedFlows > 0 ? "var(--zf-err-fg)" : undefined }}
            >
              {stats.interruptedFlows}
            </strong>
            <span className="zf-tower-kpi-sub">
              {filter === "attention" ? "点击显示全部" : "点击筛选"}
            </span>
          </div>
        </button>
        <button
          type="button"
          className="zf-telemetry-cell"
          title="重置筛选并显示全部项目的活跃流程"
          onClick={() => {
            setFilter("all");
            setWsFilter("all");
          }}
        >
          <span className="zf-tower-kpi-label">托管项目</span>
          <div className="zf-tower-kpi-row">
            <strong className="zf-tower-kpi-val zf-tabular">{workspaces.length}</strong>
            <span className="zf-tower-kpi-sub zf-tabular">
              {filter !== "all" || wsFilter !== "all"
                ? "点击重置筛选"
                : `${nonArchived.length} 条活跃流程`}
            </span>
          </div>
        </button>
      </Card>

      {/* 快捷发起面板 */}
      {launchOpen && workspaces.length > 0 && (
        <Panel className="zf-tower-launch-panel">
          <PanelHeader
            title="启动工作流"
            icon={<Play size={14} strokeWidth={1.5} />}
            actions={
              <Button variant="ghost" size="sm" onClick={() => setLaunchOpen(false)}>
                收起
              </Button>
            }
          />
          <PanelBody style={{ gap: 12 }}>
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

            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <Button variant="ghost" size="md" onClick={() => setLaunchOpen(false)}>
                取消
              </Button>
              <Button
                variant="primary"
                size="md"
                disabled={launching || !launchWsId || !launchMarketKey}
                onClick={() => void handleQuickLaunch()}
              >
                <Play size={14} strokeWidth={1.5} /> {launching ? "启动中..." : "启动"}
              </Button>
            </div>
          </PanelBody>
        </Panel>
      )}

      {/* 工作流列表（待审批/异常已自动置顶） */}
      <div className="zf-tower-list">
        {workspaces.length === 0 ? (
          <Card padding="md" style={{ maxWidth: 420, margin: "24px auto" }}>
            <EmptyState
              icon={<FolderPlus size={20} strokeWidth={1.5} />}
              title="暂无项目"
              description="绑定代码仓库目录后即可发起工作流。"
              action={
                <Button variant="primary" size="md" onClick={onAddWorkspace}>
                  <FolderPlus size={14} strokeWidth={1.5} /> 添加项目
                </Button>
              }
            />
          </Card>
        ) : filteredFlows.length === 0 ? (
          <Card padding="md" style={{ maxWidth: 420, margin: "24px auto" }}>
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
          filteredFlows.map((o) => {
            const title = getFlowTitle(o);
            const pct =
              o.total_nodes > 0 ? Math.round((o.completed_nodes / o.total_nodes) * 100) : 0;
            const needsAttention = isAttentionFlow(o);
            return (
              <Card
                key={o.flow.flow_id}
                variant="interactive"
                padding="none"
                className={`zf-tower-flow-card${needsAttention ? " is-attention" : ""}`}
                onClick={() => onOpenFlow(o.workspace_id, o.flow.flow_id)}
              >
                <div className="zf-tower-flow-head">
                  <div className="zf-tower-flow-title-wrap">
                    <strong className="zf-tower-flow-title" title={title}>
                      {title}
                    </strong>
                    <StatusBadge status={getOverviewDisplayStatus(o)} />
                    {o.pending_approvals > 0 && (
                      <Badge variant="warn" className="zf-tabular">
                        <AlertTriangle size={11} /> {o.pending_approvals} 待审
                      </Badge>
                    )}
                    <div className="zf-tower-flow-meta">
                      <span>{o.workspace_name}</span>
                      <span>·</span>
                      <span className="zf-mono">{o.flow.workflow_name}</span>
                    </div>
                  </div>
                  <div
                    className="zf-tower-flow-head-right"
                    onClick={(e) => e.stopPropagation()}
                  >
                    <span
                      className="zf-tabular zf-text-2xs zf-text-faint"
                      style={{ flexShrink: 0, display: "inline-flex", alignItems: "center", gap: 4 }}
                    >
                      <Clock size={12} strokeWidth={1.5} />
                      {formatDuration(o.flow.created_at)}
                    </span>
                    {o.interrupted_nodes > 0 && (
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={recoveringFlowId === o.flow.flow_id}
                        onClick={() => void handleRecover(o)}
                      >
                        <RotateCcw size={12} strokeWidth={1.5} /> 恢复断点
                      </Button>
                    )}
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => onOpenFlow(o.workspace_id, o.flow.flow_id)}
                    >
                      进入 <ArrowRight size={13} strokeWidth={1.5} />
                    </Button>
                  </div>
                </div>

                {/* 阶段进度条与精简统计同行展示 */}
                <div className="zf-tower-flow-foot">
                  {o.stages.length > 0 ? (
                    <div className="zf-tower-stepper" aria-label="阶段进度">
                      {o.stages.map((st, idx) => (
                        <div key={st.node_key} className="zf-tower-stage-wrap">
                          {idx > 0 && <span className="zf-tower-stage-link" />}
                          <span
                            className={`zf-tower-stage-pill ${stageTone(st.status)} ${
                              st.is_dynamic ? "is-dynamic-node" : ""
                            }`.trim()}
                            title={`${st.title} (${st.status})`}
                          >
                            {st.is_dynamic && <Layers size={10} />}
                            <span className="zf-truncate">{st.title}</span>
                            {st.child_total > 0 && (
                              <span className="zf-tabular zf-tower-stage-count">
                                {st.child_done}/{st.child_total}
                              </span>
                            )}
                          </span>
                        </div>
                      ))}
                    </div>
                  ) : (
                    <div />
                  )}

                  <div className="zf-tower-flow-stats">
                    <span className="zf-tabular zf-mono">
                      进度 {o.completed_nodes}/{o.total_nodes} ({pct}%)
                    </span>
                    {o.flow.total_reworks > 0 && (
                      <span className="zf-tabular" style={{ color: "var(--zf-warn-fg)" }}>
                        返工 {o.flow.total_reworks}
                      </span>
                    )}
                    {o.active_nodes.length > 0 && (
                      <span className="zf-tabular" style={{ color: "var(--zf-info-fg)" }}>
                        {o.active_nodes.length} 运行中
                      </span>
                    )}
                  </div>
                </div>
              </Card>
            );
          })
        )}
      </div>
    </div>
  );
}

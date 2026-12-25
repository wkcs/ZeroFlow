import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowRight,
  CheckCircle2,
  Clock,
  FolderPlus,
  Layers,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  Workflow,
} from "lucide-react";
import { api } from "../api";
import {
  FlowLaunchForm,
  buildDefaultInputValues,
  extractWorkflowInputs,
  serializeLaunchInputs,
} from "../components/flow/FlowLaunchForm";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  Select,
  StatusBadge,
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
    flowId?: string
  ) => Promise<void>;
}

function getFlowTitle(item: FlowOverview): string {
  try {
    const parsed = JSON.parse(item.flow.inputs_json) as Record<string, unknown>;
    for (const k of ["user_request", "requirement", "bug_report"]) {
      const v = parsed?.[k];
      if (typeof v === "string") {
        const line = v
          .split(/\r?\n/)
          .map((s) => s.trim())
          .find(Boolean);
        if (line) return line;
      }
    }
  } catch {
    // fallback
  }
  return item.flow.workflow_name || item.flow.flow_id;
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
  onOpenStudio,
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
  const [launchCustomId, setLaunchCustomId] = useState("");
  const [launching, setLaunching] = useState(false);

  useEffect(() => {
    if (!launchWsId && workspaces[0]) setLaunchWsId(workspaces[0].id);
  }, [workspaces, launchWsId]);

  useEffect(() => {
    if (!launchMarketKey && marketEntries[0]) {
      setLaunchMarketKey(`${marketEntries[0].id}@${marketEntries[0].version}`);
    }
  }, [marketEntries, launchMarketKey]);

  useEffect(() => {
    if (!launchOpen || !launchMarketKey) return;
    const [id, ver] = launchMarketKey.split("@");
    let active = true;
    void api
      .marketGetYaml(id, ver)
      .then((raw) => {
        if (!active) return;
        setLaunchYaml(raw);
        const fields = extractWorkflowInputs(raw);
        setLaunchInputs(buildDefaultInputValues(fields));
      })
      .catch(() => {
        if (active) setLaunchYaml(null);
      });
    return () => {
      active = false;
    };
  }, [launchOpen, launchMarketKey]);

  const nonArchived = useMemo(
    () => overviews.filter((o) => o.flow.status !== "archived"),
    [overviews]
  );

  const stats = useMemo(() => {
    let runningFlows = 0;
    let activeAgents = 0;
    let pendingApprovals = 0;
    let interruptedFlows = 0;
    for (const o of nonArchived) {
      if (o.orchestrator_busy || o.running_nodes > 0 || o.flow.status === "running") {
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

  const attentionItems = useMemo(
    () =>
      nonArchived.filter(
        (o) =>
          o.pending_approvals > 0 ||
          o.interrupted_nodes > 0 ||
          o.failed_nodes > 0 ||
          o.flow.status === "waiting_approval" ||
          o.flow.status === "failed"
      ),
    [nonArchived]
  );

  const filteredFlows = useMemo(() => {
    return nonArchived.filter((o) => {
      if (wsFilter !== "all" && o.workspace_id !== wsFilter) return false;
      if (filter === "active") {
        return o.orchestrator_busy || o.running_nodes > 0 || o.flow.status === "running";
      }
      if (filter === "attention") {
        return (
          o.pending_approvals > 0 ||
          o.interrupted_nodes > 0 ||
          o.failed_nodes > 0 ||
          o.flow.status === "waiting_approval" ||
          o.flow.status === "failed"
        );
      }
      if (filter === "completed") {
        return o.flow.status === "completed";
      }
      return true;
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
    setLaunching(true);
    try {
      const fields = extractWorkflowInputs(launchYaml);
      const inputs = serializeLaunchInputs(fields, launchInputs);
      await onStartFlow(launchWsId, mid, ver, inputs, launchCustomId.trim() || undefined);
      setLaunchOpen(false);
      setLaunchCustomId("");
      toast.ok("工作流已启动，正在打开运行画布");
    } catch (e) {
      toast.err(`启动失败：${String(e)}`);
    } finally {
      setLaunching(false);
    }
  };

  return (
    <div className="zf-tower-root">
      {/* 顶部标题与全局动作 */}
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Activity size={16} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">运行态势总览</h2>
          <Badge variant={stats.readyRuntimes > 0 ? "ok" : "warn"} dot>
            {stats.readyRuntimes} Runtime 就绪
          </Badge>
          {stats.activeAgents > 0 && (
            <span className="zf-text-xs zf-text-muted zf-tabular">
              {stats.activeAgents} 活跃 Agent
            </span>
          )}
        </div>

        <div className="zf-view-actions">
          <Button variant="ghost" size="sm" disabled={loading} onClick={() => void onRefresh()}>
            <RefreshCw size={13} className={loading ? "zf-spin" : ""} /> 刷新
          </Button>
          <Button variant="secondary" size="sm" onClick={onOpenStudio}>
            <Workflow size={13} /> 编排工坊
          </Button>
          {workspaces.length > 0 ? (
            <Button
              variant="primary"
              size="sm"
              onClick={() => setLaunchOpen((prev) => !prev)}
            >
              <Play size={13} /> 发起工程工作流
            </Button>
          ) : (
            <Button variant="primary" size="sm" onClick={onAddWorkspace}>
              <FolderPlus size={13} /> 添加首个项目
            </Button>
          )}
        </div>
      </div>

      {/* 一体式精密遥测指标带 */}
      <div className="zf-telemetry-strip">
        <div className="zf-telemetry-cell">
          <span className="zf-tower-kpi-label">运行中工作流</span>
          <strong className="zf-tower-kpi-val zf-tabular">{stats.runningFlows}</strong>
          <span className="zf-tower-kpi-sub zf-tabular">{stats.activeAgents} 个并发执行单元</span>
        </div>
        <button type="button" className="zf-telemetry-cell" onClick={onOpenApprovals}>
          <span className="zf-tower-kpi-label">待人工决策</span>
          <strong
            className="zf-tower-kpi-val zf-tabular"
            style={{ color: stats.pendingApprovals > 0 ? "var(--zf-warn-fg)" : undefined }}
          >
            {stats.pendingApprovals}
          </strong>
          <span className="zf-tower-kpi-sub">展开计划、评审与权限</span>
        </button>
        <button type="button" className="zf-telemetry-cell" onClick={() => setFilter("attention")}>
          <span className="zf-tower-kpi-label">需恢复或异常</span>
          <strong
            className="zf-tower-kpi-val zf-tabular"
            style={{ color: stats.interruptedFlows > 0 ? "var(--zf-err-fg)" : undefined }}
          >
            {stats.interruptedFlows}
          </strong>
          <span className="zf-tower-kpi-sub">中断断点支持恢复运行</span>
        </button>
        <div className="zf-telemetry-cell">
          <span className="zf-tower-kpi-label">托管工程项目</span>
          <strong className="zf-tower-kpi-val zf-tabular">{workspaces.length}</strong>
          <span className="zf-tower-kpi-sub zf-tabular">共 {nonArchived.length} 条活跃工作流</span>
        </div>
      </div>

      {/* 快捷发起面板（动态解析 inputs Schema） */}
      {launchOpen && workspaces.length > 0 && (
        <Panel className="zf-tower-launch-panel">
          <PanelHeader
            title="发起动态工程工作流"
            icon={<Play size={14} />}
            actions={
              <Button variant="ghost" size="xs" onClick={() => setLaunchOpen(false)}>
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
              onChangeValues={setLaunchInputs}
              customFlowId={launchCustomId}
              onChangeCustomFlowId={setLaunchCustomId}
            />

            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <Button variant="ghost" size="sm" onClick={() => setLaunchOpen(false)}>
                取消
              </Button>
              <Button
                variant="primary"
                size="sm"
                disabled={launching || !launchWsId || !launchMarketKey}
                onClick={() => void handleQuickLaunch()}
              >
                <Play size={13} /> {launching ? "正在启动..." : "启动并打开画布"}
              </Button>
            </div>
          </PanelBody>
        </Panel>
      )}

      {/* 优先关注告警条 */}
      {attentionItems.length > 0 && (
        <div className="zf-tower-alert-strip">
          <div className="zf-tower-alert-head">
            <ShieldAlert size={14} style={{ color: "var(--zf-warn)" }} />
            <strong>优先关注（{attentionItems.length} 条工作流等待介入或恢复）</strong>
          </div>
          <div className="zf-tower-alert-items">
            {attentionItems.slice(0, 4).map((o) => (
              <div key={o.flow.flow_id} className="zf-tower-alert-chip">
                <span className="zf-tower-alert-ws">{o.workspace_name}</span>
                <span className="zf-truncate" style={{ maxWidth: 220, fontWeight: 500 }}>
                  {getFlowTitle(o)}
                </span>
                {o.pending_approvals > 0 && (
                  <Badge variant="warn">{o.pending_approvals} 待审批</Badge>
                )}
                {o.interrupted_nodes > 0 && (
                  <Button
                    variant="secondary"
                    size="xs"
                    disabled={recoveringFlowId === o.flow.flow_id}
                    onClick={() => void handleRecover(o)}
                  >
                    <RotateCcw size={11} /> 恢复断点
                  </Button>
                )}
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => onOpenFlow(o.workspace_id, o.flow.flow_id)}
                >
                  进入 <ArrowRight size={11} />
                </Button>
              </div>
            ))}
          </div>
        </div>
      )}

      {/* 工作流筛选条 */}
      <div className="zf-tower-filter-bar">
        <SegmentedControl<"all" | "active" | "attention" | "completed">
          value={filter}
          onChange={setFilter}
          options={[
            { value: "all", label: "全部", count: nonArchived.length },
            { value: "active", label: "运行中", count: stats.runningFlows },
            { value: "attention", label: "待处理/异常", count: attentionItems.length },
            {
              value: "completed",
              label: "已完成",
              count: nonArchived.filter((o) => o.flow.status === "completed").length,
            },
          ]}
        />

        {workspaces.length > 1 && (
          <div style={{ width: 200 }}>
            <Select value={wsFilter} onChange={(e) => setWsFilter(e.target.value)}>
              <option value="all">全部项目 ({workspaces.length})</option>
              {workspaces.map((ws) => (
                <option key={ws.id} value={ws.id}>
                  {ws.name}
                </option>
              ))}
            </Select>
          </div>
        )}
      </div>

      {/* 工作流运行矩阵 */}
      <div className="zf-tower-list">
        {workspaces.length === 0 ? (
          <Card padding="lg" style={{ maxWidth: 460, margin: "32px auto" }}>
            <EmptyState
              icon={<FolderPlus size={22} />}
              title="添加你的第一个工程项目"
              description="绑定本地或远端代码仓库后，即可使用可长时稳定运行的动态多 Agent 工程工作流。"
              action={
                <Button variant="primary" size="sm" onClick={onAddWorkspace}>
                  <FolderPlus size={14} /> 添加项目
                </Button>
              }
            />
          </Card>
        ) : filteredFlows.length === 0 ? (
          <Card padding="lg" style={{ maxWidth: 440, margin: "24px auto" }}>
            <EmptyState
              icon={<CheckCircle2 size={20} />}
              title="当前筛选下暂无工作流"
              description="点击右上角「发起工程工作流」，或按 Cmd/Ctrl + K 快速启动新流程。"
              action={
                <Button variant="primary" size="sm" onClick={() => setLaunchOpen(true)}>
                  <Play size={13} /> 发起工程工作流
                </Button>
              }
            />
          </Card>
        ) : (
          filteredFlows.map((o) => {
            const title = getFlowTitle(o);
            const pct =
              o.total_nodes > 0 ? Math.round((o.completed_nodes / o.total_nodes) * 100) : 0;
            return (
              <Card
                key={o.flow.flow_id}
                variant="interactive"
                padding="md"
                className="zf-tower-flow-card"
                onClick={() => onOpenFlow(o.workspace_id, o.flow.flow_id)}
              >
                <div className="zf-tower-flow-head">
                  <div className="zf-tower-flow-title-wrap">
                    <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                      <strong className="zf-tower-flow-title" title={title}>
                        {title}
                      </strong>
                      <StatusBadge status={o.flow.status} />
                      {o.pending_approvals > 0 && (
                        <Badge variant="warn" className="zf-tabular">
                          <AlertTriangle size={11} /> {o.pending_approvals} 待审
                        </Badge>
                      )}
                    </div>
                    <div className="zf-tower-flow-meta">
                      <span>{o.workspace_name}</span>
                      <span>·</span>
                      <span className="zf-mono">{o.flow.workflow_name}</span>
                      <span>·</span>
                      <span className="zf-tabular">
                        <Clock size={11} style={{ verticalAlign: "-1px", marginRight: 4 }} />
                        {formatDuration(o.flow.created_at)}
                      </span>
                    </div>
                  </div>
                </div>

                {/* 横向迷你管线进度条 */}
                {o.stages.length > 0 && (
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
                )}

                <div className="zf-tower-flow-foot" onClick={(e) => e.stopPropagation()}>
                  <div className="zf-tower-flow-stats">
                    <span className="zf-tabular zf-mono">
                      进度 {o.completed_nodes}/{o.total_nodes} ({pct}%)
                    </span>
                    {o.flow.total_reworks > 0 && (
                      <span className="zf-tabular" style={{ color: "var(--zf-warn-fg)" }}>
                        返工 {o.flow.total_reworks}
                      </span>
                    )}
                    {o.dynamic_nodes > 0 && (
                      <span>动态编排</span>
                    )}
                    {o.active_nodes.length > 0 && (
                      <span className="zf-tabular" style={{ color: "var(--zf-info-fg)" }}>
                        {o.active_nodes.length} 节点运行中
                      </span>
                    )}
                  </div>

                  <div style={{ display: "inline-flex", gap: 8 }}>
                    {o.interrupted_nodes > 0 && (
                      <Button
                        variant="secondary"
                        size="xs"
                        disabled={recoveringFlowId === o.flow.flow_id}
                        onClick={() => void handleRecover(o)}
                      >
                        <RotateCcw size={12} /> 恢复运行
                      </Button>
                    )}
                    <Button
                      variant="primary"
                      size="xs"
                      onClick={() => onOpenFlow(o.workspace_id, o.flow.flow_id)}
                    >
                      打开画布 <ArrowRight size={12} />
                    </Button>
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

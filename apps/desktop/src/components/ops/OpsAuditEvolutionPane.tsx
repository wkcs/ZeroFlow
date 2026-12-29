import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  FlaskConical,
  History,
  Layers,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  Sparkles,
} from "lucide-react";
import { api } from "../../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ListItem,
  Panel,
  PanelBody,
  PanelHeader,
  Select,
  toast,
} from "../ui";
import { resolveModelDisplayInfo } from "../../utils/runtimeDisplay";
import type {
  EvalCaseRecord,
  EvalSuiteReport,
  FleetAuditBundle,
  FlowOverview,
  FlowReplayReport,
  IncidentCategory,
  OverlayStatus,
  RsiProposalRecord,
  RuntimeView,
  WorkspaceRecord,
} from "../../types";

interface Props {
  workspaces: WorkspaceRecord[];
  activeWorkspaceId: string | null;
  flowOverviews?: FlowOverview[];
  runtimeConfigs?: RuntimeView[];
}

const CATEGORY_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "", label: "全部问题类别" },
  { value: "human_correction", label: "人工纠偏 (human_correction)" },
  { value: "harness_violation", label: "物理锁拦截 (harness_violation)" },
  { value: "protocol_mistake", label: "协议失误 (protocol_mistake)" },
  { value: "loop_pathology", label: "循环病灶 (loop_pathology)" },
  { value: "env_or_runtime", label: "环境/运行时 (env_or_runtime)" },
];

const CATEGORY_META: Record<
  IncidentCategory,
  { label: string; variant: "err" | "warn" | "info" | "dynamic" | "neutral" }
> = {
  human_correction: { label: "人工纠偏", variant: "err" },
  harness_violation: { label: "护栏拦截", variant: "warn" },
  protocol_mistake: { label: "协议失误", variant: "info" },
  loop_pathology: { label: "循环病灶", variant: "dynamic" },
  env_or_runtime: { label: "环境故障", variant: "neutral" },
};

const OVERLAY_STATUS_META: Record<
  OverlayStatus,
  { label: string; variant: "ok" | "warn" | "info" | "err" | "neutral" }
> = {
  active: { label: "生效中", variant: "ok" },
  shadow: { label: "影子观察", variant: "info" },
  canary: { label: "灰度发布", variant: "info" },
  ineffective: { label: "待淘汰", variant: "warn" },
  rolled_back: { label: "已回滚", variant: "neutral" },
};

const PROPOSAL_STATUS_META: Record<
  string,
  { label: string; variant: "ok" | "warn" | "info" | "err" | "neutral" }
> = {
  proposed: { label: "待校验", variant: "neutral" },
  verified: { label: "已过门禁", variant: "info" },
  approved: { label: "已批准", variant: "info" },
  applied: { label: "已应用", variant: "ok" },
  rejected: { label: "已拒绝", variant: "err" },
  rolled_back: { label: "已回滚", variant: "warn" },
};

function fmtPct(ratio: number): string {
  return `${(ratio * 100).toFixed(1)}%`;
}

export function OpsAuditEvolutionPane({
  workspaces,
  activeWorkspaceId,
  flowOverviews = [],
  runtimeConfigs = [],
}: Props) {
  const [wsId, setWsId] = useState<string>(activeWorkspaceId ?? workspaces[0]?.id ?? "");
  const [category, setCategory] = useState<string>("");
  const [bundle, setBundle] = useState<FleetAuditBundle | null>(null);
  const [evalCases, setEvalCases] = useState<EvalCaseRecord[]>([]);
  const [proposals, setProposals] = useState<RsiProposalRecord[]>([]);
  const [selectedOverlayId, setSelectedOverlayId] = useState<string>("");
  const [evalReport, setEvalReport] = useState<EvalSuiteReport | null>(null);
  const [replayFlowId, setReplayFlowId] = useState<string>(flowOverviews[0]?.flow.flow_id ?? "");
  const [replayReport, setReplayReport] = useState<FlowReplayReport | null>(null);
  const [loading, setLoading] = useState(false);
  const [runningEval, setRunningEval] = useState(false);
  const [runningReplay, setRunningReplay] = useState(false);
  const [busyProposalId, setBusyProposalId] = useState<string | null>(null);
  const [exportingIncidentId, setExportingIncidentId] = useState<string | null>(null);

  useEffect(() => {
    if (!wsId && (activeWorkspaceId || workspaces[0]?.id)) {
      setWsId(activeWorkspaceId ?? workspaces[0]?.id ?? "");
    }
  }, [activeWorkspaceId, workspaces, wsId]);

  useEffect(() => {
    if (!replayFlowId && flowOverviews[0]?.flow.flow_id) {
      setReplayFlowId(flowOverviews[0].flow.flow_id);
    }
  }, [flowOverviews, replayFlowId]);

  const loadAll = useCallback(async () => {
    setLoading(true);
    try {
      const [auditRes, casesRes, propRes] = await Promise.all([
        api.getFleetAudit({
          workspaceId: wsId || null,
          category: category || null,
        }),
        api.listEvalCases(null),
        api.listRsiProposals({ limit: 50 }),
      ]);
      setBundle(auditRes);
      setEvalCases(casesRes);
      setProposals(propRes);
    } catch (e) {
      toast.err(`加载审计与演化数据失败：${String(e)}`);
    } finally {
      setLoading(false);
    }
  }, [wsId, category]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const handleRunEval = useCallback(async () => {
    setRunningEval(true);
    try {
      const rep = await api.runEvalSuite({
        workspaceId: wsId || null,
        candidateOverlayId: selectedOverlayId || null,
      });
      setEvalReport(rep);
      toast.ok(
        `评测完成：基线 ${rep.baseline_passed}/${rep.total_cases} → 候选 ${rep.candidate_passed}/${rep.total_cases}`
      );
    } catch (e) {
      toast.err(`运行评测套件失败：${String(e)}`);
    } finally {
      setRunningEval(false);
    }
  }, [wsId, selectedOverlayId]);

  const handleReplay = useCallback(async () => {
    if (!replayFlowId) return;
    setRunningReplay(true);
    try {
      const rep = await api.replayFlow({ workspaceId: wsId || null, flowId: replayFlowId });
      setReplayReport(rep);
      if (rep.passed) {
        toast.ok(`离线重放通过：${rep.events_replayed} 条事件 · ${rep.verified_blobs} 个 Blob 完整`);
      } else {
        toast.warn(`离线重放发现 ${rep.divergences.length} 项偏差`);
      }
    } catch (e) {
      toast.err(`离线重放失败：${String(e)}`);
    } finally {
      setRunningReplay(false);
    }
  }, [wsId, replayFlowId]);

  const handleExportIncident = useCallback(
    async (incidentId: string) => {
      setExportingIncidentId(incidentId);
      try {
        const ec = await api.exportEvalFromIncident({
          workspaceId: wsId || null,
          incidentId,
        });
        toast.ok(`已导出评测用例：${ec.case_id}`);
        const nextCases = await api.listEvalCases(null);
        setEvalCases(nextCases);
      } catch (e) {
        toast.err(`导出评测用例失败：${String(e)}`);
      } finally {
        setExportingIncidentId(null);
      }
    },
    [wsId]
  );

  const handleTransitionProposal = useCallback(
    async (
      proposalId: string,
      action: "approve" | "reject" | "apply" | "rollback"
    ) => {
      setBusyProposalId(proposalId);
      try {
        await api.transitionRsiProposal({
          workspaceId: wsId || null,
          proposalId,
          action,
        });
        toast.ok(`提案 ${proposalId} 已执行 ${action}`);
        await loadAll();
      } catch (e) {
        toast.err(`提案流转失败：${String(e)}`);
      } finally {
        setBusyProposalId(null);
      }
    },
    [wsId, loadAll]
  );

  const workspaceOptions = useMemo(
    () => [
      { value: "", label: "默认工作空间" },
      ...workspaces.map((w) => ({ value: w.id, label: w.name })),
    ],
    [workspaces]
  );

  const flowOptions = useMemo(
    () => [
      { value: "", label: "选择工作流以离线重放…" },
      ...flowOverviews.map((item) => ({
        value: item.flow.flow_id,
        label: `${item.flow.workflow_name} (${item.flow.flow_id})`,
      })),
    ],
    [flowOverviews]
  );

  const overlayOptions = useMemo(() => {
    const items = bundle?.overlays ?? [];
    return [
      { value: "", label: "不叠加候选覆写（仅基线）" },
      ...items.map((ov) => ({
        value: ov.overlay_id,
        label: `${ov.target_kind} · ${ov.target_ref} (v${ov.version})`,
      })),
    ];
  }, [bundle?.overlays]);

  const report = bundle?.report;
  const incidents = bundle?.recent_incidents ?? [];
  const overlays = bundle?.overlays ?? [];

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)" }}>
      {/* 顶部筛选、离线重放与刷新栏 */}
      <Panel>
        <PanelBody
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 12,
            padding: "12px 16px",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <div style={{ width: 180 }}>
              <Select
                aria-label="筛选工作空间"
                value={wsId}
                onValueChange={setWsId}
                options={workspaceOptions}
              />
            </div>
            <div style={{ width: 220 }}>
              <Select
                aria-label="筛选问题类别"
                value={category}
                onValueChange={setCategory}
                options={CATEGORY_OPTIONS}
              />
            </div>
            <div style={{ width: 220 }}>
              <Select
                aria-label="选择离线重放工作流"
                value={replayFlowId}
                onValueChange={setReplayFlowId}
                options={flowOptions}
              />
            </div>
            <Button
              variant="secondary"
              size="sm"
              disabled={!replayFlowId || runningReplay}
              onClick={() => void handleReplay()}
            >
              <History size={13} strokeWidth={1.5} />
              {runningReplay ? "重放中…" : "零 Token 重放"}
            </Button>
          </div>
          <Button
            variant="ghost"
            size="sm"
            onClick={() => void loadAll()}
            disabled={loading}
          >
            <RefreshCw size={14} strokeWidth={1.5} />
            {loading ? "刷新中…" : "刷新审计数据"}
          </Button>
        </PanelBody>
      </Panel>

      {replayReport && (
        <Panel>
          <PanelBody
            style={{
              display: "flex",
              flexWrap: "wrap",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 10,
              padding: "10px 16px",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <Badge variant={replayReport.passed ? "ok" : "err"}>
                {replayReport.passed ? "重放一致" : "发现偏差"}
              </Badge>
              <span className="zf-tabular" style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-primary)" }}>
                {replayReport.flow_id} · 事件 {replayReport.events_replayed} · Blob 完整 {replayReport.verified_blobs} · 缺失 {replayReport.missing_blobs.length} · Incidents {replayReport.incidents_count}
              </span>
              {replayReport.divergences.length > 0 && (
                <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-err-fg)" }}>
                  {replayReport.divergences.join("；")}
                </span>
              )}
            </div>
            <Button variant="ghost" size="xs" onClick={() => setReplayReport(null)}>
              收起
            </Button>
          </PanelBody>
        </Panel>
      )}

      {/* 4 项核心 KPI */}
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fit, minmax(180px, 1fr))",
          gap: "var(--zf-gap)",
        }}
      >
        <Card>
          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
            <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              审计工作流数
            </span>
            <span
              className="zf-tabular"
              style={{
                fontSize: "var(--zf-text-xl)",
                fontWeight: 600,
                color: "var(--zf-text-primary)",
              }}
            >
              {report?.flows_count ?? 0}
            </span>
            <span
              className="zf-tabular"
              style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
            >
              已完成节点 {report?.nodes_total ?? 0}
            </span>
          </div>
        </Card>
        <Card>
          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
            <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              交付件首次通过率
            </span>
            <span
              className="zf-tabular"
              style={{
                fontSize: "var(--zf-text-xl)",
                fontWeight: 600,
                color: "var(--zf-text-primary)",
              }}
            >
              {fmtPct(report?.artifact_first_pass_rate ?? 1)}
            </span>
            <span
              className="zf-tabular"
              style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
            >
              节点直过率 {fmtPct(report?.node_first_pass_rate ?? 1)}
            </span>
          </div>
        </Card>
        <Card>
          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
            <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              平均修订版本数
            </span>
            <span
              className="zf-tabular"
              style={{
                fontSize: "var(--zf-text-xl)",
                fontWeight: 600,
                color: "var(--zf-text-primary)",
              }}
            >
              {(report?.avg_artifact_versions ?? 0).toFixed(2)}
            </span>
            <span
              className="zf-tabular"
              style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
            >
              交付件键总数 {report?.artifacts_total ?? 0}
            </span>
          </div>
        </Card>
        <Card>
          <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
            <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
              累计 Incidents
            </span>
            <span
              className="zf-tabular"
              style={{
                fontSize: "var(--zf-text-xl)",
                fontWeight: 600,
                color: "var(--zf-text-primary)",
              }}
            >
              {report?.total_incidents ?? 0}
            </span>
            <span
              className="zf-tabular"
              style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
            >
              生效覆写 {report?.active_overlays_count ?? 0} · 待淘汰{" "}
              {report?.ineffective_overlays_count ?? 0}
            </span>
          </div>
        </Card>
      </div>

      {/* 主体双栏 */}
      <div
        style={{
          display: "grid",
          gridTemplateColumns: "repeat(auto-fit, minmax(380px, 1fr))",
          gap: "var(--zf-gap)",
        }}
      >
        <Panel>
          <PanelHeader
            title="统一错因账本（Incidents）"
            icon={<ShieldAlert size={14} strokeWidth={1.5} />}
            actions={
              <Badge variant="neutral">
                <span className="zf-tabular">{incidents.length} 条</span>
              </Badge>
            }
          />
          <PanelBody style={{ gap: 12 }}>
            {(report?.top_incidents?.length ?? 0) > 0 && (
              <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                {report!.top_incidents.map((item) => (
                  <Badge key={`${item.category}:${item.code}`} variant="warn">
                    <span>{item.code}</span>
                    <span className="zf-tabular" style={{ marginLeft: 4 }}>
                      {item.count}
                    </span>
                  </Badge>
                ))}
              </div>
            )}
            {incidents.length === 0 ? (
              <EmptyState
                icon={<CheckCircle2 size={20} strokeWidth={1.5} />}
                title="暂无问题记录"
                description="运行中的人工 Blocker、物理锁拦截、协议失误与循环熔断会自动沉淀于此"
              />
            ) : (
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  maxHeight: 460,
                  overflowY: "auto",
                  overscrollBehavior: "contain",
                }}
              >
                {incidents.map((inc) => {
                  const meta = CATEGORY_META[inc.category] ?? {
                    label: inc.category,
                    variant: "neutral" as const,
                  };
                  const modelInfo = inc.model_id
                    ? resolveModelDisplayInfo(runtimeConfigs, null, inc.model_id)
                    : null;
                  return (
                    <ListItem
                      key={inc.incident_id}
                      bordered
                      leading={<Badge variant={meta.variant}>{meta.label}</Badge>}
                      title={
                        <span style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-xs)" }}>
                          {inc.code}
                        </span>
                      }
                      subtitle={inc.summary}
                      meta={
                        <span style={{ display: "flex", flexWrap: "wrap", gap: 10 }}>
                          <span>流程：{inc.workflow_id}</span>
                          {modelInfo && (
                            <span
                              title={modelInfo.tooltip}
                              style={{
                                fontFamily: modelInfo.isFriendly
                                  ? "var(--zf-font-sans)"
                                  : "var(--zf-font-mono)",
                              }}
                            >
                              模型：{modelInfo.label}
                            </span>
                          )}
                          {inc.template_version && (
                            <span className="zf-tabular" style={{ fontFamily: "var(--zf-font-mono)" }}>
                              模板：{inc.template_version}
                            </span>
                          )}
                        </span>
                      }
                      trailing={
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          <span
                            className="zf-tabular"
                            style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                          >
                            {inc.node_key ?? "_orchestrator"}
                          </span>
                          <Button
                            variant="ghost"
                            size="xs"
                            disabled={exportingIncidentId === inc.incident_id}
                            onClick={() => void handleExportIncident(inc.incident_id)}
                            title="将此 Incident 导出为回归 Eval 用例"
                          >
                            {exportingIncidentId === inc.incident_id ? "导出中…" : "转 Eval"}
                          </Button>
                        </div>
                      }
                    />
                  );
                })}
              </div>
            )}
          </PanelBody>
        </Panel>

        <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)" }}>
          <Panel>
            <PanelHeader
              title="Eval 回归对比评测"
              icon={<FlaskConical size={14} strokeWidth={1.5} />}
              actions={
                <Badge variant="neutral">
                  <span className="zf-tabular">{evalCases.length} 用例</span>
                </Badge>
              }
            />
            <PanelBody style={{ gap: 12 }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <div style={{ flex: 1, minWidth: 200 }}>
                  <Select
                    aria-label="选择候选演化覆写"
                    value={selectedOverlayId}
                    onValueChange={setSelectedOverlayId}
                    options={overlayOptions}
                  />
                </div>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() => void handleRunEval()}
                  disabled={runningEval || evalCases.length === 0}
                >
                  <Play size={13} strokeWidth={1.5} />
                  {runningEval ? "评测中…" : "运行对比评测"}
                </Button>
              </div>

              {evalReport ? (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 8, alignItems: "center" }}>
                    <Badge variant="neutral">
                      <span className="zf-tabular">
                        基线 {evalReport.baseline_passed}/{evalReport.total_cases}
                      </span>
                    </Badge>
                    <Badge variant={evalReport.regressed_cases.length > 0 ? "err" : "ok"}>
                      <span className="zf-tabular">
                        候选 {evalReport.candidate_passed}/{evalReport.total_cases}
                      </span>
                    </Badge>
                    {evalReport.fixed_cases.length > 0 && (
                      <Badge variant="ok">
                        <span className="zf-tabular">修复 +{evalReport.fixed_cases.length}</span>
                      </Badge>
                    )}
                    {evalReport.regressed_cases.length > 0 && (
                      <Badge variant="err">
                        <span className="zf-tabular">回归 -{evalReport.regressed_cases.length}</span>
                      </Badge>
                    )}
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {evalReport.cases.map((c) => (
                      <ListItem
                        key={c.case_id}
                        bordered
                        title={c.title}
                        trailing={
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <Badge variant={c.baseline_passed ? "ok" : "err"}>
                              {c.baseline_passed ? "基线通过" : "基线失败"}
                            </Badge>
                            <Badge variant={c.candidate_passed ? "ok" : "err"}>
                              {c.candidate_passed ? "候选通过" : "候选失败"}
                            </Badge>
                          </div>
                        }
                      />
                    ))}
                  </div>
                </div>
              ) : evalCases.length === 0 ? (
                <EmptyState
                  icon={<Activity size={20} strokeWidth={1.5} />}
                  title="暂无评测用例"
                  description="可在左侧 Incidents 点击「转 Eval」，或执行 zf eval export 沉淀用例"
                />
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  {evalCases.slice(0, 6).map((ec) => (
                    <ListItem
                      key={ec.case_id}
                      bordered
                      title={ec.title}
                      trailing={<Badge variant="neutral">{ec.node_id}</Badge>}
                    />
                  ))}
                </div>
              )}
            </PanelBody>
          </Panel>

          <Panel>
            <PanelHeader
              title="演化覆写状态（Evolution Overlays）"
              icon={<Layers size={14} strokeWidth={1.5} />}
              actions={
                <Badge variant="neutral">
                  <span className="zf-tabular">{overlays.length} 项</span>
                </Badge>
              }
            />
            <PanelBody style={{ gap: 6 }}>
              {overlays.length === 0 ? (
                <EmptyState
                  icon={<AlertTriangle size={20} strokeWidth={1.5} />}
                  title="暂无已应用覆写"
                  description="经人工批准并应用的 RSI 提案会在此展示生效靶点、版本与自然选择注入计数"
                />
              ) : (
                overlays.map((ov) => {
                  const st = OVERLAY_STATUS_META[ov.status] ?? {
                    label: ov.status,
                    variant: "neutral" as const,
                  };
                  return (
                    <ListItem
                      key={ov.overlay_id}
                      bordered
                      leading={<Badge variant={st.variant}>{st.label}</Badge>}
                      title={`${ov.target_kind} · v${ov.version}`}
                      subtitle={
                        <span style={{ fontFamily: "var(--zf-font-mono)", fontSize: "var(--zf-text-2xs)" }}>
                          {ov.target_ref}
                        </span>
                      }
                      trailing={
                        <span
                          className="zf-tabular"
                          style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                        >
                          注入 {ov.injected_count} 次
                        </span>
                      }
                    />
                  );
                })
              )}
            </PanelBody>
          </Panel>
        </div>
      </div>

      {/* RSI 改进提案审阅闭环 */}
      <Panel>
        <PanelHeader
          title="RSI 改进提案审阅（Human-Gated）"
          icon={<Sparkles size={14} strokeWidth={1.5} />}
          actions={
            <Badge variant="neutral">
              <span className="zf-tabular">{proposals.length} 条</span>
            </Badge>
          }
        />
        <PanelBody style={{ gap: 6 }}>
          {proposals.length === 0 ? (
            <EmptyState
              icon={<Sparkles size={20} strokeWidth={1.5} />}
              title="暂无改进提案"
              description="运行复盘节点或 CLI `zf rsi propose` 生成的提案会在此等待人类批准、应用或一键回滚"
            />
          ) : (
            proposals.map((prop) => {
              const st = PROPOSAL_STATUS_META[prop.status] ?? {
                label: prop.status,
                variant: "neutral" as const,
              };
              const busy = busyProposalId === prop.proposal_id;
              return (
                <ListItem
                  key={prop.proposal_id}
                  bordered
                  leading={<Badge variant={st.variant}>{st.label}</Badge>}
                  title={prop.title}
                  subtitle={`${prop.patch_target} · ${prop.target_ref} · 证据 ${prop.evidence_citations.length} 条`}
                  trailing={
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                      {(prop.status === "proposed" || prop.status === "verified") && (
                        <>
                          <Button
                            variant="primary"
                            size="xs"
                            disabled={busy}
                            onClick={() => void handleTransitionProposal(prop.proposal_id, "approve")}
                          >
                            批准
                          </Button>
                          <Button
                            variant="ghost"
                            size="xs"
                            disabled={busy}
                            onClick={() => void handleTransitionProposal(prop.proposal_id, "reject")}
                          >
                            拒绝
                          </Button>
                        </>
                      )}
                      {prop.status === "approved" && (
                        <Button
                          variant="primary"
                          size="xs"
                          disabled={busy}
                          onClick={() => void handleTransitionProposal(prop.proposal_id, "apply")}
                        >
                          应用生效
                        </Button>
                      )}
                      {prop.status === "applied" && (
                        <Button
                          variant="secondary"
                          size="xs"
                          disabled={busy}
                          onClick={() => void handleTransitionProposal(prop.proposal_id, "rollback")}
                        >
                          <RotateCcw size={12} strokeWidth={1.5} />
                          回滚
                        </Button>
                      )}
                    </div>
                  }
                />
              );
            })
          )}
        </PanelBody>
      </Panel>
    </div>
  );
}

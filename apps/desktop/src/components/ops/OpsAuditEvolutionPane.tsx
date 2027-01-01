import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Activity,
  CheckCircle2,
  FlaskConical,
  GitPullRequest,
  History,
  Layers,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldAlert,
  X,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { LOCAL_HOST_ID } from "../../stores/hostStore";
import {
  Badge,
  Button,
  EmptyState,
  ListItem,
  ModelBrandIcon,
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
  HostId,
  IncidentCategory,
  OverlayStatus,
  RsiProposalRecord,
  RuntimeView,
  WorkspaceRecord,
} from "../../types";

interface Props {
  hostId?: HostId;
  workspaces: WorkspaceRecord[];
  activeWorkspaceId: string | null;
  flowOverviews?: FlowOverview[];
  runtimeConfigs?: RuntimeView[];
}

const CATEGORY_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "", label: "全部问题" },
  { value: "human_correction", label: "人工纠偏" },
  { value: "harness_violation", label: "护栏拦截" },
  { value: "protocol_mistake", label: "协议失误" },
  { value: "loop_pathology", label: "循环病灶" },
  { value: "env_or_runtime", label: "环境故障" },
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

const INCIDENT_CODE_LABELS: Record<string, string> = {
  finish_gate_failed: "完成门禁未通过",
  review_blocker: "评审阻塞",
  shell_mode_denied: "命令权限受限",
  write_scope_denied: "写入作用域受限",
  tool_timeout: "工具执行超时",
  loop_detected: "循环停滞",
};

function formatIncidentCode(code: string): string {
  return INCIDENT_CODE_LABELS[code] ?? code;
}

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
  hostId = LOCAL_HOST_ID,
  workspaces,
  activeWorkspaceId,
  flowOverviews = [],
  runtimeConfigs = [],
}: Props) {
  const { t } = useI18n();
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

  // 严格分离主机切换代际与列表加载序号，杜绝跨机串写或按钮锁死
  const activeHostIdRef = useRef<HostId>(hostId);
  const hostScopeGenRef = useRef(0);
  const loadReqSeqRef = useRef(0);
  const prevHostIdRef = useRef<HostId>(hostId);

  activeHostIdRef.current = hostId;

  useEffect(() => {
    if (prevHostIdRef.current === hostId) return;
    prevHostIdRef.current = hostId;
    hostScopeGenRef.current += 1;
    setBundle(null);
    setEvalCases([]);
    setProposals([]);
    setSelectedOverlayId("");
    setEvalReport(null);
    setReplayReport(null);
    setWsId(activeWorkspaceId ?? workspaces[0]?.id ?? "");
    setReplayFlowId(flowOverviews[0]?.flow.flow_id ?? "");
    setRunningEval(false);
    setRunningReplay(false);
    setBusyProposalId(null);
    setExportingIncidentId(null);
  }, [hostId, activeWorkspaceId, workspaces, flowOverviews]);

  useEffect(() => {
    if (wsId && workspaces.some((w) => w.id === wsId)) return;
    if (activeWorkspaceId && workspaces.some((w) => w.id === activeWorkspaceId)) {
      setWsId(activeWorkspaceId);
    } else if (workspaces[0]?.id) {
      setWsId(workspaces[0].id);
    } else if (wsId) {
      setWsId("");
    }
  }, [activeWorkspaceId, workspaces, wsId]);

  useEffect(() => {
    if (replayFlowId && flowOverviews.some((f) => f.flow.flow_id === replayFlowId)) return;
    if (flowOverviews[0]?.flow.flow_id) {
      setReplayFlowId(flowOverviews[0].flow.flow_id);
    } else if (replayFlowId) {
      setReplayFlowId("");
    }
  }, [flowOverviews, replayFlowId]);

  const isHostTransitioning = prevHostIdRef.current !== hostId;
  const effectiveWsId = isHostTransitioning
    ? ""
    : workspaces.some((w) => w.id === wsId)
      ? wsId
      : "";

  const loadAll = useCallback(async () => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    const seq = ++loadReqSeqRef.current;
    setLoading(true);
    try {
      const hostApi = api.forHost(targetHostId);
      const [auditRes, casesRes, propRes] = await Promise.all([
        hostApi.getFleetAudit({
          workspaceId: effectiveWsId || null,
          category: category || null,
        }),
        hostApi.listEvalCases(null),
        hostApi.listRsiProposals({ limit: 50 }),
      ]);
      if (
        activeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        loadReqSeqRef.current !== seq
      ) {
        return;
      }
      setBundle(auditRes);
      setEvalCases(casesRes);
      setProposals(propRes);
    } catch (e) {
      if (
        activeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        loadReqSeqRef.current !== seq
      ) {
        return;
      }
      toast.err(`加载审计数据失败：${String(e)}`);
    } finally {
      if (
        activeHostIdRef.current === targetHostId &&
        hostScopeGenRef.current === scopeGen &&
        loadReqSeqRef.current === seq
      ) {
        setLoading(false);
      }
    }
  }, [hostId, effectiveWsId, category]);

  useEffect(() => {
    void loadAll();
  }, [loadAll]);

  const handleRunEval = useCallback(async () => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setRunningEval(true);
    try {
      const rep = await api.forHost(targetHostId).runEvalSuite({
        workspaceId: effectiveWsId || null,
        candidateOverlayId: selectedOverlayId || null,
      });
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) {
        return;
      }
      setEvalReport(rep);
      toast.ok(
        `评测完成：基线 ${rep.baseline_passed}/${rep.total_cases} → 候选 ${rep.candidate_passed}/${rep.total_cases}`
      );
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(`运行评测失败：${String(e)}`);
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setRunningEval(false);
      }
    }
  }, [effectiveWsId, selectedOverlayId]);

  const handleReplay = useCallback(async () => {
    if (!replayFlowId) return;
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setRunningReplay(true);
    try {
      const rep = await api
        .forHost(targetHostId)
        .replayFlow({ workspaceId: effectiveWsId || null, flowId: replayFlowId });
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) {
        return;
      }
      setReplayReport(rep);
      if (rep.passed) {
        toast.ok(`重放一致：${rep.events_replayed} 条事件 · ${rep.verified_blobs} 个 Blob 完整`);
      } else {
        toast.warn(`离线重放发现 ${rep.divergences.length} 项偏差`);
      }
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(`离线重放失败：${String(e)}`);
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setRunningReplay(false);
      }
    }
  }, [effectiveWsId, replayFlowId]);

  const handleExportIncident = useCallback(
    async (incidentId: string) => {
      const targetHostId = activeHostIdRef.current;
      const scopeGen = hostScopeGenRef.current;
      setExportingIncidentId(incidentId);
      try {
        const hostApi = api.forHost(targetHostId);
        const ec = await hostApi.exportEvalFromIncident({
          workspaceId: effectiveWsId || null,
          incidentId,
        });
        if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) {
          return;
        }
        toast.ok(`已导出评测用例：${ec.case_id}`);
        const nextCases = await hostApi.listEvalCases(null);
        if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
          setEvalCases(nextCases);
        }
      } catch (e) {
        if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
          toast.err(`导出评测用例失败：${String(e)}`);
        }
      } finally {
        if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
          setExportingIncidentId(null);
        }
      }
    },
    [effectiveWsId]
  );

  const handleTransitionProposal = useCallback(
    async (
      proposalId: string,
      action: "approve" | "reject" | "apply" | "rollback"
    ) => {
      const targetHostId = activeHostIdRef.current;
      const scopeGen = hostScopeGenRef.current;
      setBusyProposalId(proposalId);
      try {
        await api.forHost(targetHostId).transitionRsiProposal({
          workspaceId: effectiveWsId || null,
          proposalId,
          action,
        });
        if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) {
          return;
        }
        toast.ok(`提案 ${proposalId} 已更新`);
        await loadAll();
      } catch (e) {
        if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
          toast.err(`提案操作失败：${String(e)}`);
        }
      } finally {
        if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
          setBusyProposalId(null);
        }
      }
    },
    [effectiveWsId, loadAll]
  );

  const workspaceOptions = useMemo(
    () => [
      { value: "", label: "全部项目" },
      ...workspaces.map((w) => ({ value: w.id, label: w.name })),
    ],
    [workspaces]
  );

  const flowOptions = useMemo(
    () => [
      { value: "", label: "选择重放会话" },
      ...flowOverviews.map((item) => ({
        value: item.flow.flow_id,
        label: item.flow.workflow_name,
        textLabel: `${item.flow.workflow_name} ${item.flow.flow_id}`,
        meta: item.flow.flow_id,
      })),
    ],
    [flowOverviews]
  );

  const overlayOptions = useMemo(() => {
    const items = bundle?.overlays ?? [];
    return [
      { value: "", label: "仅基线（无候选覆写）" },
      ...items.map((ov) => ({
        value: ov.overlay_id,
        label: `${ov.target_kind} · ${ov.target_ref}`,
        textLabel: `${ov.target_kind} ${ov.target_ref} v${ov.version}`,
        meta: `v${ov.version}`,
      })),
    ];
  }, [bundle?.overlays]);

  const report = bundle?.report;
  const incidents = bundle?.recent_incidents ?? [];
  const overlays = bundle?.overlays ?? [];

  return (
    <div className="zf-audit-root">
      {/* 顶部无框静默筛选与离线重放工具条 */}
      <div className="zf-audit-toolbar">
        <div className="zf-audit-toolbar-filters">
          <Select
            size="sm"
            variant="quiet"
            aria-label="筛选项目"
            value={wsId}
            onValueChange={setWsId}
            options={workspaceOptions}
          />
          <Select
            size="sm"
            variant="quiet"
            aria-label="筛选问题类别"
            value={category}
            onValueChange={setCategory}
            options={CATEGORY_OPTIONS}
          />
        </div>

        <div className="zf-audit-toolbar-actions">
          <Select
            size="sm"
            variant="quiet"
            align="end"
            className="zf-audit-replay-select"
            aria-label="选择离线重放工作流"
            value={replayFlowId}
            onValueChange={setReplayFlowId}
            options={flowOptions}
          />
          <Button
            variant="secondary"
            size="sm"
            disabled={!replayFlowId || runningReplay}
            onClick={() => void handleReplay()}
          >
            <History size={13} strokeWidth={1.5} />
            {runningReplay ? "重放中…" : "离线重放"}
          </Button>
          <span className="zf-audit-toolbar-sep" aria-hidden="true" />
          <Button
            variant="ghost"
            size="icon"
            title="刷新审计数据"
            aria-label="刷新审计数据"
            onClick={() => void loadAll()}
            disabled={loading}
          >
            <RefreshCw size={14} strokeWidth={1.5} className={loading ? "zf-spin" : ""} />
          </Button>
        </div>
      </div>

      {/* 离线重放结果回执 */}
      {replayReport && (
        <div className="zf-audit-replay-bar">
          <div className="zf-audit-replay-main">
            <Badge variant={replayReport.passed ? "ok" : "err"}>
              {replayReport.passed ? "重放一致" : "发现偏差"}
            </Badge>
            <span className="zf-tabular">
              {replayReport.flow_id} · 事件 {replayReport.events_replayed} · Blob{" "}
              {replayReport.verified_blobs} · 缺失 {replayReport.missing_blobs.length} · 错因{" "}
              {replayReport.incidents_count}
            </span>
            {replayReport.divergences.length > 0 && (
              <span style={{ color: "var(--zf-err-fg)" }}>
                {replayReport.divergences.join("；")}
              </span>
            )}
          </div>
          <Button
            variant="ghost"
            size="icon"
            title="关闭重放结果"
            aria-label="关闭重放结果"
            onClick={() => setReplayReport(null)}
          >
            <X size={13} strokeWidth={1.5} />
          </Button>
        </div>
      )}

      {/* 4 项核心 KPI 发丝线摘要砖 */}
      <div className="zf-telemetry-grid">
        <div className="zf-telemetry-card is-static">
          <span className="zf-tower-kpi-head">
            <span>{t("ops.audit.kpiFlows")}</span>
          </span>
          <strong className="zf-tower-kpi-val zf-tabular">
            {report?.flows_count ?? 0}
          </strong>
          <span className="zf-tower-kpi-sub zf-tabular">
            已完成节点 {report?.nodes_total ?? 0}
          </span>
        </div>
        <div className="zf-telemetry-card is-static">
          <span className="zf-tower-kpi-head">
            <span>交付首次通过率</span>
          </span>
          <strong className="zf-tower-kpi-val zf-tabular">
            {fmtPct(report?.artifact_first_pass_rate ?? 1)}
          </strong>
          <span className="zf-tower-kpi-sub zf-tabular">
            节点直过率 {fmtPct(report?.node_first_pass_rate ?? 1)}
          </span>
        </div>
        <div className="zf-telemetry-card is-static">
          <span className="zf-tower-kpi-head">
            <span>平均修订版次</span>
          </span>
          <strong className="zf-tower-kpi-val zf-tabular">
            {(report?.avg_artifact_versions ?? 0).toFixed(2)}
          </strong>
          <span className="zf-tower-kpi-sub zf-tabular">
            交付件 {report?.artifacts_total ?? 0}
          </span>
        </div>
        <div className="zf-telemetry-card is-static">
          <span className="zf-tower-kpi-head">
            <span>错因记录</span>
          </span>
          <strong className="zf-tower-kpi-val zf-tabular">
            {report?.total_incidents ?? 0}
          </strong>
          <span className="zf-tower-kpi-sub zf-tabular">
            生效覆写 {report?.active_overlays_count ?? 0} · 待淘汰{" "}
            {report?.ineffective_overlays_count ?? 0}
          </span>
        </div>
      </div>

      {/* 第一行：错因账本（左主） ↔ 回归评测（右辅） */}
      <div className="zf-audit-grid">
        <Panel>
          <PanelHeader
            title={t("ops.audit.panelIncidents")}
            icon={<ShieldAlert size={14} strokeWidth={1.5} />}
            actions={<span className="zf-audit-count zf-tabular">{incidents.length}</span>}
          />
          <PanelBody>
            {(report?.top_incidents?.length ?? 0) > 0 && (
              <div className="zf-audit-tags-row">
                {report!.top_incidents.map((item) => (
                  <Badge key={`${item.category}:${item.code}`} variant="warn" title={item.code}>
                    <span>{formatIncidentCode(item.code)}</span>
                    <span className="zf-tabular" style={{ marginLeft: 4 }}>
                      {item.count}
                    </span>
                  </Badge>
                ))}
              </div>
            )}

            {incidents.length === 0 ? (
              <EmptyState
                className="zf-audit-empty"
                icon={<CheckCircle2 size={18} strokeWidth={1.5} />}
                title={t("ops.audit.emptyIncidents")}
              />
            ) : (
              <div className="zf-audit-list">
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
                      title={<span title={inc.code}>{formatIncidentCode(inc.code)}</span>}
                      subtitle={inc.summary}
                      tags={
                        <span className="zf-audit-meta-row">
                          <span>{inc.workflow_id}</span>
                          {modelInfo && (
                            <span
                              title={modelInfo.tooltip}
                              className={modelInfo.isFriendly ? undefined : "zf-mono"}
                              style={{ display: "inline-flex", alignItems: "center", gap: 4 }}
                            >
                              <span>·</span>
                              <ModelBrandIcon
                                modelId={inc.model_id}
                                modelName={modelInfo.label}
                                size={11}
                              />
                              <span>{modelInfo.label}</span>
                            </span>
                          )}
                          {inc.template_version && (
                            <span className="zf-mono zf-tabular">· {inc.template_version}</span>
                          )}
                        </span>
                      }
                      trailing={
                        <div className="zf-audit-trailing">
                          <span className="zf-audit-node-label zf-tabular">
                            {inc.node_key ?? "_orchestrator"}
                          </span>
                          <Button
                            variant="ghost"
                            size="xs"
                            disabled={exportingIncidentId === inc.incident_id}
                            onClick={() => void handleExportIncident(inc.incident_id)}
                            title="导出为回归评测用例"
                          >
                            {exportingIncidentId === inc.incident_id ? "导出中…" : "转评测"}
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

        <Panel>
          <PanelHeader
            title="回归评测"
            icon={<FlaskConical size={14} strokeWidth={1.5} />}
            actions={<span className="zf-audit-count zf-tabular">{evalCases.length}</span>}
          />
          <PanelBody>
            <div className="zf-audit-eval-controls">
              <div className="zf-audit-eval-select">
                <Select
                  size="sm"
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
                {runningEval ? "评测中…" : "运行评测"}
              </Button>
            </div>

            {evalReport ? (
              <>
                <div className="zf-audit-eval-summary">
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
                <div className="zf-audit-list">
                  {evalReport.cases.map((c) => (
                    <ListItem
                      key={c.case_id}
                      bordered
                      title={c.title}
                      trailing={
                        <div className="zf-audit-trailing">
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
              </>
            ) : evalCases.length === 0 ? (
              <EmptyState
                className="zf-audit-empty"
                icon={<Activity size={18} strokeWidth={1.5} />}
                title="暂无评测用例"
                description="从左侧错因账本点击「转评测」添加"
              />
            ) : (
              <div className="zf-audit-list">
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
      </div>

      {/* 第二行：改进提案（左主） ↔ 生效覆写（右辅） */}
      <div className="zf-audit-grid">
        <Panel>
          <PanelHeader
            title="改进提案"
            icon={<GitPullRequest size={14} strokeWidth={1.5} />}
            actions={<span className="zf-audit-count zf-tabular">{proposals.length}</span>}
          />
          <PanelBody>
            {proposals.length === 0 ? (
              <EmptyState
                className="zf-audit-empty"
                icon={<GitPullRequest size={18} strokeWidth={1.5} />}
                title="暂无改进提案"
              />
            ) : (
              <div className="zf-audit-list">
                {proposals.map((prop) => {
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
                      subtitle={
                        <span className="zf-mono zf-tabular">
                          {prop.patch_target} · {prop.target_ref} · 证据{" "}
                          {prop.evidence_citations.length}
                        </span>
                      }
                      trailing={
                        <div className="zf-audit-trailing">
                          {(prop.status === "proposed" || prop.status === "verified") && (
                            <>
                              <Button
                                variant="primary"
                                size="xs"
                                disabled={busy}
                                onClick={() =>
                                  void handleTransitionProposal(prop.proposal_id, "approve")
                                }
                              >
                                批准
                              </Button>
                              <Button
                                variant="ghost"
                                size="xs"
                                disabled={busy}
                                onClick={() =>
                                  void handleTransitionProposal(prop.proposal_id, "reject")
                                }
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
                              onClick={() =>
                                void handleTransitionProposal(prop.proposal_id, "apply")
                              }
                            >
                              应用
                            </Button>
                          )}
                          {prop.status === "applied" && (
                            <Button
                              variant="secondary"
                              size="xs"
                              disabled={busy}
                              onClick={() =>
                                void handleTransitionProposal(prop.proposal_id, "rollback")
                              }
                            >
                              <RotateCcw size={12} strokeWidth={1.5} />
                              回滚
                            </Button>
                          )}
                        </div>
                      }
                    />
                  );
                })}
              </div>
            )}
          </PanelBody>
        </Panel>

        <Panel>
          <PanelHeader
            title="生效覆写"
            icon={<Layers size={14} strokeWidth={1.5} />}
            actions={<span className="zf-audit-count zf-tabular">{overlays.length}</span>}
          />
          <PanelBody>
            {overlays.length === 0 ? (
              <EmptyState
                className="zf-audit-empty"
                icon={<Layers size={18} strokeWidth={1.5} />}
                title="暂无生效覆写"
              />
            ) : (
              <div className="zf-audit-list">
                {overlays.map((ov) => {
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
                      subtitle={<span className="zf-mono">{ov.target_ref}</span>}
                      trailing={
                        <span className="zf-audit-node-label zf-tabular">
                          注入 {ov.injected_count} 次
                        </span>
                      }
                    />
                  );
                })}
              </div>
            )}
          </PanelBody>
        </Panel>
      </div>
    </div>
  );
}

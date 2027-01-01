import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  ArrowLeft,
  ArrowUpRight,
  CheckCircle2,
  CheckSquare,
  FastForward,
  GitBranch,
  MessageSquare,
  Plus,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  XCircle,
} from "lucide-react";
import { api } from "../api";
import { useI18n } from "../i18n";
import { GhostPlanGateEditor } from "../components/flow/GhostPlanGateEditor";
import {
  AskQuestionPanel,
  getQuestionDisplayTitle,
} from "../components/approvals/AskQuestionPanel";
import {
  FederatedErrorsBanner,
  HostSourceBadge,
  resolveHostDisplayName,
} from "../components/remote/HostSourceBadge";
import { GerritArtifactReviewer } from "../components/review/GerritArtifactReviewer";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  ListItem,
  ModelBrandIcon,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Select,
  Sheet,
  SheetHeader,
  StatusBadge,
  toast,
} from "../components/ui";
import { resolveModelDisplayInfo } from "../utils/runtimeDisplay";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  subscribeHostEvent,
  useHostStore,
} from "../stores/hostStore";
import type {
  AgentProfile,
  ApprovalKind,
  ApprovalRecord,
  DraftInlineComment,
  FlowOverview,
  FlowRecord,
  HostErrorItem,
  HostId,
  HostTagged,
  InlineCommentThread,
  RuntimeView,
  WorkspaceRecord,
} from "../types";

interface Props {
  leadingSlot?: ReactNode;
  workspaceId: string | null;
  workspaces?: WorkspaceRecord[];
  flowsByWorkspace?: Record<string, FlowRecord[]>;
  agents?: AgentProfile[];
  runtimeConfigs?: RuntimeView[];
  approvals: ApprovalRecord[];
  onRefresh: () => Promise<void>;
  onJumpToFlowNode?: (
    workspaceId: string,
    flowId: string,
    nodeKey: string,
    hostId?: HostId
  ) => void;
  /** 从其他页面（如总览）跳转进入时显示返回按钮 */
  onBack?: () => void;
  backLabel?: string;
}

const KIND_LABELS: Record<ApprovalKind, string> = {
  question: "AI 提问",
  permission: "权限审批",
  plan_gate: "展开计划",
  artifact_review: "产物评审",
  graph_patch: "热改图",
};

function makeApprovalKey(hostId: HostId, approvalId: string): string {
  return `${hostId}::${approvalId}`;
}

function makeWsKey(hostId: HostId, wsId: string): string {
  return `${hostId}::${wsId}`;
}

// 审批记录独立状态文案，结合 status 与 verdict 准确展示已处理与已取消状态
function ApprovalStatusBadge({
  status,
  verdict,
}: {
  status: string;
  verdict?: ApprovalRecord["verdict"];
}) {
  if (status === "pending") {
    return (
      <Badge variant="warn" dot>
        待审批
      </Badge>
    );
  }
  if (status === "cancelled") {
    return (
      <Badge variant="neutral" dot>
        已取消
      </Badge>
    );
  }
  if (status === "resolved") {
    const v = verdict?.verdict;
    if (v === "deny" || v === "request_changes") {
      return (
        <Badge variant="err" dot>
          {v === "deny" ? "已拒绝" : "已退回"}
        </Badge>
      );
    }
    if (v === "dismissed") {
      return (
        <Badge variant="neutral" dot>
          已跳过
        </Badge>
      );
    }
    if (v === "answered") {
      return (
        <Badge variant="ok" dot>
          已回答
        </Badge>
      );
    }
    if (v === "comment") {
      return (
        <Badge variant="info" dot>
          已评论
        </Badge>
      );
    }
    return (
      <Badge variant="ok" dot>
        已通过
      </Badge>
    );
  }
  if (status === "approved") {
    return (
      <Badge variant="ok" dot>
        已通过
      </Badge>
    );
  }
  if (status === "rejected" || status === "request_changes") {
    return (
      <Badge variant="err" dot>
        已退回
      </Badge>
    );
  }
  return <StatusBadge status={status} />;
}

export function ApprovalCenterView({
  leadingSlot,
  workspaceId: _workspaceId,
  workspaces = [],
  flowsByWorkspace = {},
  agents = [],
  runtimeConfigs = [],
  approvals,
  onRefresh,
  onJumpToFlowNode,
  onBack,
  backLabel = "返回总览",
}: Props) {
  const { t } = useI18n();
  const { hosts, statuses, runtimeConfigsByHost, loaded: hostsLoaded } = useHostStore();
  const hasRemoteHosts = hosts.length > 0;

  // 联邦聚合审批、流程与工作区（以本机 props 作为初值防止首帧闪烁）
  const [fedApprovals, setFedApprovals] = useState<HostTagged<ApprovalRecord>[]>(() =>
    approvals.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );
  const [fedFlows, setFedFlows] = useState<HostTagged<FlowOverview>[]>([]);
  const [fedWorkspaces, setFedWorkspaces] = useState<HostTagged<WorkspaceRecord>[]>(() =>
    workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item }))
  );
  const [hostErrors, setHostErrors] = useState<HostErrorItem[]>([]);
  const [fedLoading, setFedLoading] = useState(false);
  const fedReqSeqRef = useRef(0);
  const hasLoadedFedRef = useRef(false);
  const [filter, setFilter] = useState<"all" | "pending" | "resolved">("pending");
  const [kindFilter, setKindFilter] = useState<string>("all");
  const [hostFilter, setHostFilter] = useState<string>("all");
  const [wsFilter, setWsFilter] = useState<string>("all");
  const [selectedKey, setSelectedKey] = useState<string | null>(
    approvals[0] ? makeApprovalKey(LOCAL_HOST_ID, approvals[0].approval_id) : null
  );
  const [answers, setAnswers] = useState<Record<string, unknown>>({});
  const [questionNotes, setQuestionNotes] = useState<Record<string, string> | undefined>(undefined);
  const [questionCanSubmit, setQuestionCanSubmit] = useState(false);
  const [summary, setSummary] = useState("");
  const [fromVer, setFromVer] = useState<number>(0);
  const [toVer, setToVer] = useState<number>(1);
  const [diffText, setDiffText] = useState<string>("");
  const [artifactContent, setArtifactContent] = useState<string>("");
  const [artifactFilePath, setArtifactFilePath] = useState<string>("");
  const [artifactMime, setArtifactMime] = useState<string>("");
  const [artifactLoading, setArtifactLoading] = useState<boolean>(false);
  const [threads, setThreads] = useState<InlineCommentThread[]>([]);
  const [drafts, setDrafts] = useState<DraftInlineComment[]>([]);

  const artifactReqSeqRef = useRef(0);
  const selectedKeyRef = useRef<string | null>(selectedKey);
  selectedKeyRef.current = selectedKey;

  const loadFederated = useCallback(async () => {
    const seq = ++fedReqSeqRef.current;
    setFedLoading(true);
    try {
      const [aprRes, flowRes, wsRes] = await Promise.all([
        api.federated.listApprovals(),
        api.federated.listFlows(),
        api.federated.listWorkspaces(),
      ]);
      if (seq !== fedReqSeqRef.current) return;
      hasLoadedFedRef.current = true;
      setFedApprovals(aprRes.items);
      setFedFlows(flowRes.items);
      setFedWorkspaces(wsRes.items);
      const errMap = new Map<HostId, string>();
      for (const e of [...aprRes.host_errors, ...flowRes.host_errors, ...wsRes.host_errors]) {
        if (!errMap.has(e.host_id)) errMap.set(e.host_id, e.error);
      }
      setHostErrors(Array.from(errMap.entries()).map(([host_id, error]) => ({ host_id, error })));
    } catch (e) {
      if (seq !== fedReqSeqRef.current) return;
      toast.err(`刷新跨机审批列表失败：${String(e)}`);
    } finally {
      if (seq === fedReqSeqRef.current) {
        setFedLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    void loadFederated();
    const unlistenFlow = subscribeHostEvent("zeroflow://flow-updated", () => {
      void loadFederated();
    });
    const unlistenApproval = subscribeHostEvent("zeroflow://approval-updated", () => {
      void loadFederated();
    });
    const unlistenStatus = subscribeHostEvent("zeroflow://host-status", () => {
      void loadFederated();
    });
    return () => {
      fedReqSeqRef.current += 1;
      unlistenFlow();
      unlistenApproval();
      unlistenStatus();
    };
  }, [loadFederated]);

  useEffect(() => {
    if (hasLoadedFedRef.current) return;
    setFedApprovals(approvals.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [approvals]);

  useEffect(() => {
    if (hasLoadedFedRef.current) return;
    setFedWorkspaces(workspaces.map((item) => ({ host_id: LOCAL_HOST_ID, item })));
  }, [workspaces]);

  useEffect(() => {
    if (!hostsLoaded) return;
    if (
      hostFilter !== "all" &&
      hostFilter !== LOCAL_HOST_ID &&
      !hosts.some((h) => h.id === hostFilter)
    ) {
      setHostFilter("all");
    }
  }, [hostsLoaded, hosts, hostFilter]);

  const refreshAll = useCallback(async () => {
    await Promise.all([onRefresh(), loadFederated()]);
  }, [onRefresh, loadFederated]);

  // 跨主机映射每条审批所属的 Workspace（键为 `${hostId}::${flowId}`，防跨机同名流程串数据）
  const flowOwnerMap = useMemo(() => {
    const map = new Map<string, { workspaceId: string; workspaceName: string }>();
    const localWsById = new Map(workspaces.map((w) => [w.id, w]));
    for (const [wsId, flows] of Object.entries(flowsByWorkspace)) {
      const ws = localWsById.get(wsId);
      if (!ws) continue;
      for (const fl of flows) {
        map.set(makeApprovalKey(LOCAL_HOST_ID, fl.flow_id), {
          workspaceId: ws.id,
          workspaceName: ws.name,
        });
      }
    }
    for (const entry of fedFlows) {
      map.set(makeApprovalKey(entry.host_id, entry.item.flow.flow_id), {
        workspaceId: entry.item.workspace_id,
        workspaceName: entry.item.workspace_name,
      });
    }
    return map;
  }, [workspaces, flowsByWorkspace, fedFlows]);

  const scopedWorkspaces = useMemo(() => {
    if (hostFilter === "all") return fedWorkspaces;
    return fedWorkspaces.filter((e) => e.host_id === hostFilter);
  }, [fedWorkspaces, hostFilter]);

  const visibleHostErrors = useMemo(() => {
    if (hostFilter === "all") return hostErrors;
    return hostErrors.filter((e) => e.host_id === hostFilter);
  }, [hostErrors, hostFilter]);

  const filteredApprovals = useMemo(() => {
    return fedApprovals.filter((entry) => {
      const a = entry.item;
      if (hostFilter !== "all" && entry.host_id !== hostFilter) return false;
      if (filter === "pending" && a.status !== "pending") return false;
      if (filter === "resolved" && a.status === "pending") return false;
      if (kindFilter !== "all" && a.kind !== kindFilter) return false;
      if (wsFilter !== "all") {
        const owner = flowOwnerMap.get(makeApprovalKey(entry.host_id, a.flow_id));
        if (!owner || makeWsKey(entry.host_id, owner.workspaceId) !== wsFilter) return false;
      }
      return true;
    });
  }, [fedApprovals, hostFilter, filter, kindFilter, wsFilter, flowOwnerMap]);

  useEffect(() => {
    if (
      wsFilter !== "all" &&
      !scopedWorkspaces.some((e) => makeWsKey(e.host_id, e.item.id) === wsFilter)
    ) {
      setWsFilter("all");
    }
  }, [scopedWorkspaces, wsFilter]);

  const selectedEntry =
    filteredApprovals.find((e) => makeApprovalKey(e.host_id, e.item.approval_id) === selectedKey) ??
    filteredApprovals[0] ??
    null;
  const selected = selectedEntry?.item ?? null;
  const selectedHostId = selectedEntry?.host_id ?? null;
  // 同步基于实际 selectedEntry 派生的选中键，避免回退至 filteredApprovals[0] 时 selectedKeyRef 失步
  selectedKeyRef.current = selectedEntry
    ? makeApprovalKey(selectedEntry.host_id, selectedEntry.item.approval_id)
    : null;

  // 严格按 flowOwnerMap 解析审批所属 workspaceId；未命中时返回 null，绝不猜测同主机无关工作区
  const activeWsId = selectedEntry
    ? flowOwnerMap.get(makeApprovalKey(selectedEntry.host_id, selectedEntry.item.flow_id))
        ?.workspaceId ?? null
    : null;

  // 供展开计划门禁编辑器使用的目标主机运行时列表
  const selectedHostRuntimeConfigs = useMemo(() => {
    if (!selectedHostId || selectedHostId === LOCAL_HOST_ID) return runtimeConfigs;
    return runtimeConfigsByHost[selectedHostId] ?? [];
  }, [selectedHostId, runtimeConfigs, runtimeConfigsByHost]);

  const hostFilterOptions = useMemo(
    () => [
      { value: "all", label: t("host.allHostsCount", { count: hosts.length + 1 }) },
      { value: LOCAL_HOST_ID, label: t("host.local") },
      ...hosts.map((h) => {
        const st = statuses[h.id] ?? makeDisconnectedHostStatus(h.id);
        return {
          value: h.id,
          label: `${h.name}${st.phase === "connected" ? "" : ` (${t("host.offline")})`}`,
        };
      }),
    ],
    [hosts, statuses, t]
  );

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
      if (filteredApprovals.length === 0) return;
      const idx = filteredApprovals.findIndex(
        (entry) => makeApprovalKey(entry.host_id, entry.item.approval_id) === selectedKey
      );
      if (e.key === "j") {
        const next = filteredApprovals[Math.min(filteredApprovals.length - 1, Math.max(0, idx + 1))];
        if (next) setSelectedKey(makeApprovalKey(next.host_id, next.item.approval_id));
      } else if (e.key === "k") {
        const prev = filteredApprovals[Math.max(0, idx - 1)];
        if (prev) setSelectedKey(makeApprovalKey(prev.host_id, prev.item.approval_id));
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [filteredApprovals, selectedKey]);

  useEffect(() => {
    if (!selectedEntry && filteredApprovals[0]) {
      setSelectedKey(makeApprovalKey(filteredApprovals[0].host_id, filteredApprovals[0].item.approval_id));
    }
  }, [filteredApprovals, selectedEntry]);

  // 切换审批项时清空提问草稿与评审草稿，避免跨项/跨机残留
  useEffect(() => {
    setAnswers({});
    setQuestionNotes(undefined);
    setQuestionCanSubmit(false);
    setSummary("");
    setDrafts([]);
  }, [selectedHostId, selected?.approval_id]);

  useEffect(() => {
    const seq = ++artifactReqSeqRef.current;
    if (!selected || !selectedHostId || !activeWsId) {
      setArtifactContent("");
      setArtifactFilePath("");
      setArtifactMime("");
      setDiffText("");
      setThreads([]);
      setArtifactLoading(false);
      return;
    }
    const targetKey = makeApprovalKey(selectedHostId, selected.approval_id);
    if (selected.payload.kind === "artifact_review") {
      const p = selected.payload;
      const fromV = p.compare_from_version ?? 0;
      const toV = p.patchset_version;
      setFromVer(fromV);
      setToVer(toV);
      setArtifactLoading(true);
      const hostApi = api.forHost(selectedHostId);
      void Promise.all([
        hostApi
          .getArtifactPreview(activeWsId, selected.flow_id, p.artifact_key, toV)
          .catch(() => null),
        hostApi
          .getArtifactDiff(activeWsId, selected.flow_id, p.artifact_key, fromV, toV)
          .catch(() => ""),
        hostApi
          .listReviewThreads(selected.flow_id, p.artifact_key)
          .catch(() => [] as InlineCommentThread[]),
      ])
        .then(([preview, diff, threadList]) => {
          if (seq !== artifactReqSeqRef.current || selectedKeyRef.current !== targetKey) return;
          setArtifactContent(preview && preview.encoding === "utf8" ? preview.content : "");
          setArtifactFilePath(preview?.relative_path ?? p.artifact_key);
          setArtifactMime(preview?.mime ?? "");
          setDiffText(diff);
          setThreads(threadList);
        })
        .finally(() => {
          if (seq === artifactReqSeqRef.current) {
            setArtifactLoading(false);
          }
        });
    } else {
      setArtifactContent("");
      setArtifactFilePath("");
      setArtifactMime("");
      setDiffText("");
      setThreads([]);
      setArtifactLoading(false);
    }
  }, [selected?.approval_id, selectedHostId, activeWsId]);

  const reloadCustomDiff = async (fv: number, tv: number) => {
    if (!selected || !selectedHostId || !activeWsId || selected.payload.kind !== "artifact_review") {
      return;
    }
    const seq = ++artifactReqSeqRef.current;
    const targetKey = makeApprovalKey(selectedHostId, selected.approval_id);
    const key = selected.payload.artifact_key;
    const prevTo = toVer;
    setFromVer(fv);
    setToVer(tv);
    setArtifactLoading(true);
    try {
      const hostApi = api.forHost(selectedHostId);
      const [d, preview] = await Promise.all([
        hostApi.getArtifactDiff(activeWsId, selected.flow_id, key, fv, tv).catch(() => ""),
        tv !== prevTo
          ? hostApi.getArtifactPreview(activeWsId, selected.flow_id, key, tv).catch(() => null)
          : Promise.resolve(null),
      ]);
      if (seq !== artifactReqSeqRef.current || selectedKeyRef.current !== targetKey) return;
      setDiffText(d);
      if (preview) {
        setArtifactContent(preview.encoding === "utf8" ? preview.content : "");
        setArtifactFilePath(preview.relative_path);
        setArtifactMime(preview.mime);
      }
    } finally {
      if (seq === artifactReqSeqRef.current) {
        setArtifactLoading(false);
      }
    }
  };

  // 当前产物下尚未核销的 Blocker 批注数量
  const openBlockerCount = threads.filter(
    (t) => t.status === "open" && t.severity === "blocker"
  ).length;

  const submitVerdictForSelected = async (
    verdict: Parameters<ReturnType<typeof api.forHost>["submitApproval"]>[2],
    successMsg?: string
  ): Promise<{ ok: boolean; stillSelected: boolean }> => {
    if (!selected || !selectedHostId) {
      return { ok: false, stillSelected: false };
    }
    if (!activeWsId) {
      toast.warn("无法确认该审批所属项目，请刷新后重试");
      return { ok: false, stillSelected: true };
    }
    const submittedKey = makeApprovalKey(selectedHostId, selected.approval_id);
    try {
      await api.forHost(selectedHostId).submitApproval(activeWsId, selected.approval_id, verdict);
      if (successMsg) toast.ok(successMsg);
      await refreshAll();
      // 在异步刷新完成后再计算 stillSelected，防止刷新期间切项误清当前审批草稿
      return { ok: true, stillSelected: selectedKeyRef.current === submittedKey };
    } catch (e) {
      if (selectedKeyRef.current === submittedKey) {
        toast.err(`提交审批失败：${String(e)}`);
      }
      return { ok: false, stillSelected: selectedKeyRef.current === submittedKey };
    }
  };

  const handleSubmitReview = async (kind: "approve" | "request_changes" | "comment") => {
    if (!selected || !selectedHostId) return;
    if (!activeWsId) {
      toast.warn("无法确认该审批所属项目，请刷新后重试");
      return;
    }
    let res: { ok: boolean; stillSelected: boolean };
    if (kind === "approve") {
      res = await submitVerdictForSelected({
        verdict: "approve",
        summary: summary || undefined,
        resolve_open_blockers: openBlockerCount > 0,
      });
    } else if (kind === "request_changes") {
      res = await submitVerdictForSelected({
        verdict: "request_changes",
        summary: summary || "请按行级批注修改",
        comments: drafts,
      });
    } else {
      res = await submitVerdictForSelected({
        verdict: "comment",
        summary: summary || "评审备注",
        comments: drafts,
      });
    }
    // 仅在仍选中同一条审批时清空草稿，防切项/切机误清其他审批项草稿
    if (res.ok && res.stillSelected) {
      setSummary("");
      setDrafts([]);
    }
  };

  const runThreadAction = async (
    action: (
      hostApi: ReturnType<typeof api.forHost>,
      wsId: string,
      flowId: string,
      artifactKey: string
    ) => Promise<void>
  ) => {
    if (!selected || !selectedHostId || selected.payload.kind !== "artifact_review") return;
    if (!activeWsId) {
      toast.warn("无法确认该审批所属项目，请刷新后重试");
      return;
    }
    const targetKey = makeApprovalKey(selectedHostId, selected.approval_id);
    const seq = ++artifactReqSeqRef.current;
    const hostApi = api.forHost(selectedHostId);
    const flowId = selected.flow_id;
    const artifactKey = selected.payload.artifact_key;
    try {
      await action(hostApi, activeWsId, flowId, artifactKey);
      const updated = await hostApi.listReviewThreads(flowId, artifactKey);
      if (artifactReqSeqRef.current !== seq || selectedKeyRef.current !== targetKey) return;
      setThreads(updated);
    } catch (e) {
      if (selectedKeyRef.current === targetKey) {
        toast.err(`批注操作失败：${String(e)}`);
      }
    }
  };

  const scopedApprovals = useMemo(
    () =>
      hostFilter === "all"
        ? fedApprovals
        : fedApprovals.filter((entry) => entry.host_id === hostFilter),
    [fedApprovals, hostFilter]
  );

  const pendingTotal = scopedApprovals.filter((e) => e.item.status === "pending").length;

  return (
    <Sheet className="zf-approval-sheet" ariaLabel={t("nav.approvals")}>
      <SheetHeader
        leadingSlot={leadingSlot}
        reserveWindowControls
        left={
          <div className="zf-head-identity" data-tauri-drag-region>
            {onBack && (
              <Button variant="ghost" size="sm" onClick={onBack}>
                <ArrowLeft size={14} strokeWidth={1.5} /> {backLabel}
              </Button>
            )}
            <CheckSquare size={15} strokeWidth={1.5} className="zf-head-identity-icon" />
            <span className="zf-sheet-header-title">{t("nav.approvals")}</span>
            {pendingTotal > 0 && (
              <Badge variant="warn" className="zf-tabular">
                {pendingTotal} 待处理
              </Badge>
            )}
          </div>
        }
        right={
          <>
            {hasRemoteHosts && (
              <div style={{ width: 156 }}>
                <Select
                  size="sm"
                  aria-label="筛选主机"
                  value={hostFilter}
                  onValueChange={setHostFilter}
                  options={hostFilterOptions}
                />
              </div>
            )}
            <Button
              variant="ghost"
              size="icon"
              disabled={fedLoading}
              title="刷新审批列表"
              aria-label="刷新"
              onClick={() => void refreshAll()}
            >
              <RefreshCw size={14} strokeWidth={1.5} className={fedLoading ? "zf-spin" : ""} />
            </Button>
          </>
        }
      />

      {visibleHostErrors.length > 0 && (
        <div style={{ padding: "8px 16px 0", flexShrink: 0 }}>
          <FederatedErrorsBanner
            hostErrors={visibleHostErrors}
            retrying={fedLoading}
            onRetry={() => void refreshAll()}
          />
        </div>
      )}

      <div className="zf-approval-grid zf-approval-sheet-body">
        <Panel>
          <div
            style={{
              padding: "12px 16px 8px",
              display: "flex",
              flexDirection: "column",
              gap: 8,
              flexShrink: 0,
            }}
          >
            <SegmentedControl<"all" | "pending" | "resolved">
              fullWidth
              value={filter}
              onChange={setFilter}
              options={[
                { value: "pending", label: t("approvals.pending"), count: pendingTotal },
                { value: "all", label: t("approvals.all"), count: scopedApprovals.length },
                {
                  value: "resolved",
                  label: t("approvals.resolved"),
                  count: scopedApprovals.length - pendingTotal,
                },
              ]}
            />
            <div className="zf-form-grid-2">
              <Select value={kindFilter} onChange={(e) => setKindFilter(e.target.value)}>
                <option value="all">{t("approvals.allTypes")}</option>
                <option value="plan_gate">{t("approvals.kindPlanGate")}</option>
                <option value="graph_patch">{t("approvals.kindGraphPatch")}</option>
                <option value="artifact_review">{t("approvals.kindArtifactReview")}</option>
                <option value="permission">{t("approvals.kindPermission")}</option>
                <option value="question">{t("approvals.kindQuestion")}</option>
              </Select>
              {scopedWorkspaces.length > 1 ? (
                <Select value={wsFilter} onChange={(e) => setWsFilter(e.target.value)}>
                  <option value="all">{t("approvals.allProjects")}</option>
                  {scopedWorkspaces.map((entry) => {
                    const key = makeWsKey(entry.host_id, entry.item.id);
                    const suffix =
                      hasRemoteHosts && hostFilter === "all"
                        ? ` · ${resolveHostDisplayName(entry.host_id, hosts)}`
                        : "";
                    return (
                      <option key={key} value={key}>
                        {entry.item.name}
                        {suffix}
                      </option>
                    );
                  })}
                </Select>
              ) : (
                <span
                  style={{
                    fontSize: "var(--zf-text-2xs)",
                    color: "var(--zf-text-faint)",
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "flex-end",
                    gap: 4,
                  }}
                >
                  <kbd className="zf-kbd">J</kbd>
                  <kbd className="zf-kbd">K</kbd>
                  <span>{t("approvals.switchHint")}</span>
                </span>
              )}
            </div>
          </div>

          <PanelBody>
            {filteredApprovals.length === 0 ? (
              <EmptyState icon={<CheckCircle2 size={18} strokeWidth={1.5} />} title={t("approvals.empty")} />
            ) : (
              filteredApprovals.map((entry) => {
                const a = entry.item;
                const key = makeApprovalKey(entry.host_id, a.approval_id);
                const wsName = flowOwnerMap.get(makeApprovalKey(entry.host_id, a.flow_id))?.workspaceName;
                return (
                  <ListItem
                    key={key}
                    bordered
                    selected={selectedEntry ? key === makeApprovalKey(selectedEntry.host_id, selectedEntry.item.approval_id) : false}
                    onClick={() => setSelectedKey(key)}
                    title={
                      a.payload.kind === "question"
                        ? getQuestionDisplayTitle(a.payload)
                        : a.payload.title
                    }
                    subtitle={
                      <span className="zf-mono">
                        {wsName ? `${wsName} · ` : ""}
                        {a.node_key}
                      </span>
                    }
                    tags={
                      <>
                        <HostSourceBadge hostId={entry.host_id} />
                        <Badge variant="accent">{KIND_LABELS[a.kind] ?? a.kind}</Badge>
                        {filter !== "pending" && (
                          <ApprovalStatusBadge status={a.status} verdict={a.verdict} />
                        )}
                      </>
                    }
                  />
                );
              })
            )}
          </PanelBody>
        </Panel>

        <Panel>
          {!selected || !selectedHostId ? (
            <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
              <EmptyState icon={<ShieldCheck size={20} strokeWidth={1.5} />} title={t("approvals.selectHint")} />
            </div>
          ) : (
            <>
              <PanelHeader
                title={
                  <span
                    style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0 }}
                    title={selected.approval_id}
                  >
                    <span className="zf-truncate">
                      {selected.payload.kind === "question"
                        ? getQuestionDisplayTitle(selected.payload)
                        : selected.payload.title}
                    </span>
                    <HostSourceBadge hostId={selectedHostId} />
                  </span>
                }
                actions={
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
                    {onJumpToFlowNode && activeWsId && (
                      <Button
                        variant="secondary"
                        size="sm"
                        onClick={() =>
                          onJumpToFlowNode(
                            activeWsId,
                            selected.flow_id,
                            selected.node_key,
                            selectedHostId
                          )
                        }
                      >
                        <ArrowUpRight size={13} strokeWidth={1.5} /> {t("approvals.locateNode")}
                      </Button>
                    )}
                    <ApprovalStatusBadge status={selected.status} verdict={selected.verdict} />
                  </div>
                }
              />

              <PanelBody style={{ gap: 12 }}>
                {!activeWsId && (
                  <NoticeBanner tone="warn">
                    <span>无法确认该审批所属项目，请刷新后重试（已暂停定位跳转与提交操作以避免误操作其他项目）。</span>
                  </NoticeBanner>
                )}
                {selected.status === "cancelled" && (
                  <Card variant="subtle" padding="sm">
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      该交互请求因所属会话或节点被主动暂停而自动取消，无需继续处理
                    </span>
                  </Card>
                )}
                {selected.payload.kind === "question" && (
                  <Card variant="subtle" padding="md">
                    <AskQuestionPanel
                      approvalId={selected.approval_id}
                      payload={selected.payload}
                      readOnly={selected.status !== "pending"}
                      savedAnswers={
                        selected.verdict &&
                        selected.verdict.verdict === "answered" &&
                        typeof selected.verdict.answers === "object" &&
                        selected.verdict.answers !== null
                          ? (selected.verdict.answers as Record<string, unknown>)
                          : null
                      }
                      savedNotes={
                        selected.verdict &&
                        selected.verdict.verdict === "answered" &&
                        selected.verdict.notes &&
                        typeof selected.verdict.notes === "object"
                          ? selected.verdict.notes
                          : null
                      }
                      hideActions
                      onAnswersChange={(nextAns, _isComplete, nextNotes) => {
                        setAnswers(nextAns);
                        setQuestionNotes(nextNotes);
                        setQuestionCanSubmit(
                          Object.keys(nextAns).some((k) => {
                            const v = nextAns[k];
                            if (Array.isArray(v)) return v.length > 0;
                            if (typeof v === "string") return v.trim().length > 0;
                            return v !== undefined && v !== null;
                          })
                        );
                      }}
                      onSubmit={async (ans, nextNotes) => {
                        await submitVerdictForSelected({
                          verdict: "answered",
                          answers: ans,
                          ...(nextNotes && Object.keys(nextNotes).length > 0
                            ? { notes: nextNotes }
                            : {}),
                        });
                      }}
                    />
                  </Card>
                )}

                {selected.payload.kind === "permission" && (
                  <Card
                    variant="subtle"
                    padding="md"
                    style={{ display: "flex", flexDirection: "column", gap: 12 }}
                  >
                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: "90px 1fr",
                        gap: "8px 12px",
                        fontSize: "var(--zf-text-sm)",
                      }}
                    >
                      <span style={{ color: "var(--zf-text-muted)" }}>请求动作</span>
                      <span>
                        <code className="zf-inline-code">{selected.payload.action}</code>
                      </span>
                      <span style={{ color: "var(--zf-text-muted)" }}>目标资源</span>
                      <span>
                        <code className="zf-inline-code">{selected.payload.resource}</code>
                      </span>
                      <span style={{ color: "var(--zf-text-muted)" }}>申请原因</span>
                      <span style={{ color: "var(--zf-text-primary)" }}>
                        {selected.payload.reason}
                      </span>
                    </div>
                  </Card>
                )}

                {selected.payload.kind === "plan_gate" && (
                  <GhostPlanGateEditor
                    approval={selected}
                    agents={agents}
                    runtimeConfigs={selectedHostRuntimeConfigs}
                    onApprovePlan={async (tasks, maxConcurrency, note) => {
                      await submitVerdictForSelected(
                        {
                          verdict: "approve_plan",
                          summary: note,
                          tasks,
                          max_concurrency: maxConcurrency,
                        },
                        `已批准并点燃子图（${tasks.length} 个子任务）`
                      );
                    }}
                    onRejectPlan={async (reason) => {
                      const res = await submitVerdictForSelected({
                        verdict: "request_changes",
                        summary: reason,
                        comments: [],
                      });
                      if (res.ok) toast.info("已打回给编排 Agent 重新拆分");
                    }}
                  />
                )}

                {selected.payload.kind === "graph_patch" && (
                  <Card
                    variant="subtle"
                    padding="md"
                    style={{ display: "flex", flexDirection: "column", gap: 12 }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        flexWrap: "wrap",
                      }}
                    >
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                        <Badge variant="dynamic">
                          <GitBranch size={11} /> AI 提议热改图
                        </Badge>
                        <span className="zf-text-xs zf-text-muted">
                          发起方：{selected.payload.proposed_by}
                          {selected.payload.patch.scope_node_key
                            ? ` · 作用域：${selected.payload.patch.scope_node_key}`
                            : " · 主流程顶层"}
                        </span>
                      </div>
                      <Badge variant="neutral" mono>
                        {selected.payload.patch.ops.length} 项事务变更
                      </Badge>
                    </div>

                    {selected.payload.reason && (
                      <div
                        className="zf-text-sm"
                        style={{ color: "var(--zf-text-primary)", lineHeight: 1.55 }}
                      >
                        <strong>变更理由：</strong>
                        {selected.payload.reason}
                      </div>
                    )}

                    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      {selected.payload.patch.ops.map((op, idx) => (
                        <Card
                          key={idx}
                          variant="default"
                          padding="xs"
                          radius="md"
                          className="zf-patch-op-row"
                        >
                          <Badge
                            variant={
                              op.op === "insert_node" || op.op === "add_edge"
                                ? "ok"
                                : op.op === "skip_node" || op.op === "remove_edge"
                                ? "warn"
                                : "info"
                            }
                          >
                            {op.op === "insert_node" && (
                              <>
                                <Plus size={11} /> 插入节点
                              </>
                            )}
                            {op.op === "skip_node" && (
                              <>
                                <FastForward size={11} /> 跳过节点
                              </>
                            )}
                            {op.op === "rerun_node" && (
                              <>
                                <RotateCcw size={11} /> 局部重跑
                              </>
                            )}
                            {op.op === "add_edge" && "+ 新增依赖边"}
                            {op.op === "remove_edge" && "- 移除依赖边"}
                          </Badge>
                          <div className="zf-patch-op-desc">
                            {op.op === "insert_node" && (
                              <>
                                <strong>{op.title}</strong>{" "}
                                <code className="zf-inline-code">{op.id}</code>
                                {op.insert_before && (
                                  <span className="zf-text-muted">
                                    {" "}
                                    · 切入 <code>{op.insert_before}</code> 之前
                                  </span>
                                )}
                                {op.depends_on && op.depends_on.length > 0 && (
                                  <span className="zf-text-muted">
                                    {" "}
                                    · 依赖: {op.depends_on.join(", ")}
                                  </span>
                                )}
                                {op.agent && (
                                  <span className="zf-text-muted"> · Agent: {op.agent}</span>
                                )}
                                {op.model &&
                                  (() => {
                                    const modelInfo = resolveModelDisplayInfo(
                                      selectedHostRuntimeConfigs,
                                      null,
                                      op.model
                                    );
                                    return (
                                      <span
                                        className="zf-text-muted"
                                        title={modelInfo.tooltip}
                                        style={{
                                          display: "inline-flex",
                                          alignItems: "center",
                                          gap: 4,
                                          fontFamily: modelInfo.isFriendly
                                            ? "var(--zf-font-sans)"
                                            : "var(--zf-font-mono)",
                                        }}
                                      >
                                        <span>·</span>
                                        <ModelBrandIcon
                                          modelId={op.model}
                                          modelName={modelInfo.label}
                                          size={11}
                                        />
                                        <span>模型: {modelInfo.label}</span>
                                      </span>
                                    );
                                  })()}
                              </>
                            )}
                            {op.op === "skip_node" && (
                              <>
                                跳过 <code className="zf-inline-code">{op.node_key}</code>
                                {op.reason && <span className="zf-text-muted"> · {op.reason}</span>}
                              </>
                            )}
                            {op.op === "rerun_node" && (
                              <>
                                重跑 <code className="zf-inline-code">{op.node_key}</code>
                                {op.reason && <span className="zf-text-muted"> · {op.reason}</span>}
                              </>
                            )}
                            {op.op === "add_edge" && (
                              <>
                                <code className="zf-inline-code">{op.source_key}</code> →{" "}
                                <code className="zf-inline-code">{op.target_key}</code>
                              </>
                            )}
                            {op.op === "remove_edge" && (
                              <>
                                断开 <code className="zf-inline-code">{op.source_key}</code> →{" "}
                                <code className="zf-inline-code">{op.target_key}</code>
                              </>
                            )}
                          </div>
                        </Card>
                      ))}
                    </div>
                  </Card>
                )}

                {selected.payload.kind === "artifact_review" && (
                  <GerritArtifactReviewer
                    artifactKey={selected.payload.artifact_key}
                    artifactType={selected.payload.artifact_type}
                    filePath={artifactFilePath || selected.payload.artifact_key}
                    mime={artifactMime || undefined}
                    content={artifactContent}
                    diffText={diffText}
                    loading={artifactLoading}
                    latestVersion={selected.payload.patchset_version}
                    fromVersion={fromVer}
                    toVersion={toVer}
                    onChangeCompareVersions={(fv, tv) => void reloadCustomDiff(fv, tv)}
                    threads={threads}
                    drafts={drafts}
                    annotatable={selected.status === "pending"}
                    onAddDraft={(draft) => setDrafts((prev) => [...prev, draft])}
                    onRemoveDraft={(idx) =>
                      setDrafts((prev) => prev.filter((_, i) => i !== idx))
                    }
                    onEditDraft={(idx, next) =>
                      setDrafts((prev) => prev.map((d, i) => (i === idx ? next : d)))
                    }
                    onResolveThread={async (threadId) => {
                      await runThreadAction(async (hostApi, wsId, flowId) => {
                        await hostApi.resolveReviewThread(wsId, flowId, threadId);
                      });
                    }}
                    onReopenThread={async (threadId) => {
                      await runThreadAction(async (hostApi, wsId, flowId) => {
                        await hostApi.reopenReviewThread(wsId, flowId, threadId);
                      });
                    }}
                    onReplyThread={async (threadId, body) => {
                      await runThreadAction(async (hostApi, wsId, flowId) => {
                        await hostApi.replyReviewThread(wsId, flowId, threadId, body);
                      });
                    }}
                  />
                )}
              </PanelBody>

              {/* 所有待审批项的操作按钮固定吸底，避免长 Diff 将按钮顶出视口 */}
              {selected.status === "pending" && selected.payload.kind !== "plan_gate" && (
                <PanelFooter style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
                  {selected.payload.kind === "question" && (
                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                      <Button
                        variant="ghost"
                        size="md"
                        onClick={() =>
                          void submitVerdictForSelected({
                            verdict: "dismissed",
                            reason: "用户跳过",
                          })
                        }
                      >
                        跳过
                      </Button>
                      <Button
                        variant="primary"
                        size="md"
                        disabled={!questionCanSubmit}
                        onClick={() =>
                          void submitVerdictForSelected({
                            verdict: "answered",
                            answers,
                            ...(questionNotes && Object.keys(questionNotes).length > 0
                              ? { notes: questionNotes }
                              : {}),
                          })
                        }
                      >
                        <CheckCircle2 size={14} strokeWidth={1.5} /> 提交回答
                      </Button>
                    </div>
                  )}

                  {selected.payload.kind === "permission" && (
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "flex-end",
                        gap: 8,
                        flexWrap: "wrap",
                      }}
                    >
                      <Button
                        variant="danger"
                        size="md"
                        onClick={() =>
                          void submitVerdictForSelected({
                            verdict: "deny",
                            reason: "人工拒绝授权",
                          })
                        }
                      >
                        拒绝
                      </Button>
                      <Button
                        variant="secondary"
                        size="md"
                        onClick={() =>
                          void submitVerdictForSelected({
                            verdict: "allow_once",
                          })
                        }
                      >
                        允许本次
                      </Button>
                      <Button
                        variant="primary"
                        size="md"
                        onClick={() =>
                          void submitVerdictForSelected({
                            verdict: "allow_for_flow",
                          })
                        }
                      >
                        本流程允许
                      </Button>
                    </div>
                  )}

                  {selected.payload.kind === "graph_patch" && (
                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                      <Button
                        variant="danger"
                        size="md"
                        onClick={async () => {
                          const res = await submitVerdictForSelected({
                            verdict: "deny",
                            reason: "拒绝此次改图补丁",
                          });
                          if (res.ok) toast.info("已拒绝改图提案");
                        }}
                      >
                        <XCircle size={14} strokeWidth={1.5} /> 拒绝
                      </Button>
                      <Button
                        variant="success"
                        size="md"
                        onClick={() =>
                          void submitVerdictForSelected(
                            {
                              verdict: "approve",
                              summary: "批准改图补丁",
                            },
                            "已应用改图补丁"
                          )
                        }
                      >
                        <CheckCircle2 size={14} strokeWidth={1.5} /> 批准并应用
                      </Button>
                    </div>
                  )}

                  {selected.payload.kind === "artifact_review" && (
                    <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                      <Input
                        placeholder={t("approvals.reviewCommentPlaceholder")}
                        value={summary}
                        onChange={(e) => setSummary(e.target.value)}
                      />
                      <div
                        style={{
                          display: "flex",
                          justifyContent: "space-between",
                          alignItems: "center",
                          gap: 8,
                          flexWrap: "wrap",
                        }}
                      >
                        <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                          {drafts.length > 0 && (
                            <span>
                              草稿批注 <strong className="zf-tabular">{drafts.length}</strong> 条
                            </span>
                          )}
                          {openBlockerCount > 0 && (
                            <span
                              className="zf-tabular"
                              style={{ color: "var(--zf-warn)", marginLeft: drafts.length > 0 ? 8 : 0 }}
                            >
                              {drafts.length > 0 ? "· " : ""}未解决阻塞 {openBlockerCount} 条
                            </span>
                          )}
                        </div>
                        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                          <Button
                            variant="secondary"
                            size="md"
                            onClick={() => void handleSubmitReview("comment")}
                          >
                            <MessageSquare size={14} strokeWidth={1.5} /> 仅评论
                            {drafts.length > 0 ? ` (${drafts.length})` : ""}
                          </Button>
                          <Button
                            variant="danger"
                            size="md"
                            onClick={() => void handleSubmitReview("request_changes")}
                          >
                            <XCircle size={14} strokeWidth={1.5} /> 要求修改
                            {drafts.length > 0 ? ` (${drafts.length})` : ""}
                          </Button>
                          <Button
                            variant="success"
                            size="md"
                            onClick={() => void handleSubmitReview("approve")}
                          >
                            <CheckCircle2 size={14} strokeWidth={1.5} />{" "}
                            {openBlockerCount > 0
                              ? `通过并核销 ${openBlockerCount} 条 Blocker`
                              : "通过"}
                          </Button>
                        </div>
                      </div>
                    </div>
                  )}
                </PanelFooter>
              )}
            </>
          )}
        </Panel>
      </div>
    </Sheet>
  );
}

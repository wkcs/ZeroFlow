import { useEffect, useMemo, useState, type ReactNode } from "react";
import {
  ArrowLeft,
  ArrowUpRight,
  CheckCircle2,
  CheckSquare,
  FastForward,
  GitBranch,
  MessageSquare,
  Plus,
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
import { GerritArtifactReviewer } from "../components/review/GerritArtifactReviewer";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Input,
  ListItem,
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
import type {
  AgentProfile,
  ApprovalKind,
  ApprovalRecord,
  DraftInlineComment,
  FlowRecord,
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
  onJumpToFlowNode?: (workspaceId: string, flowId: string, nodeKey: string) => void;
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
  workspaceId,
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
  const [filter, setFilter] = useState<"all" | "pending" | "resolved">("pending");
  const [kindFilter, setKindFilter] = useState<string>("all");
  const [wsFilter, setWsFilter] = useState<string>("all");
  const [selectedId, setSelectedId] = useState<string | null>(approvals[0]?.approval_id ?? null);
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

  // 跨项目自动映射每条审批所属 Workspace
  const flowToWorkspace = useMemo(() => {
    const map = new Map<string, WorkspaceRecord>();
    const wsById = new Map(workspaces.map((w) => [w.id, w]));
    for (const [wsId, flows] of Object.entries(flowsByWorkspace)) {
      const ws = wsById.get(wsId);
      if (!ws) continue;
      for (const fl of flows) {
        map.set(fl.flow_id, ws);
      }
    }
    return map;
  }, [workspaces, flowsByWorkspace]);

  const filteredApprovals = useMemo(() => {
    return approvals.filter((a) => {
      if (filter === "pending" && a.status !== "pending") return false;
      if (filter === "resolved" && a.status === "pending") return false;
      if (kindFilter !== "all" && a.kind !== kindFilter) return false;
      if (wsFilter !== "all") {
        const ownerWsId = flowToWorkspace.get(a.flow_id)?.id;
        if (ownerWsId !== wsFilter) return false;
      }
      return true;
    });
  }, [approvals, filter, kindFilter, wsFilter, flowToWorkspace]);

  useEffect(() => {
    // 项目被删除后清空指向已失效项目的筛选条件
    if (wsFilter !== "all" && !workspaces.some((w) => w.id === wsFilter)) {
      setWsFilter("all");
    }
  }, [workspaces, wsFilter]);

  const selected =
    filteredApprovals.find((a) => a.approval_id === selectedId) ??
    filteredApprovals[0] ??
    null;

  const activeWsId = selected
    ? flowToWorkspace.get(selected.flow_id)?.id ?? workspaceId ?? workspaces[0]?.id ?? null
    : workspaceId ?? workspaces[0]?.id ?? null;

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
      if (filteredApprovals.length === 0) return;
      const idx = filteredApprovals.findIndex((a) => a.approval_id === selected?.approval_id);
      if (e.key === "j") {
        const next = filteredApprovals[Math.min(filteredApprovals.length - 1, Math.max(0, idx + 1))];
        if (next) setSelectedId(next.approval_id);
      } else if (e.key === "k") {
        const prev = filteredApprovals[Math.max(0, idx - 1)];
        if (prev) setSelectedId(prev.approval_id);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [filteredApprovals, selected?.approval_id]);

  useEffect(() => {
    if (!selected && filteredApprovals[0]) {
      setSelectedId(filteredApprovals[0].approval_id);
    }
  }, [filteredApprovals, selected]);

  useEffect(() => {
    if (!selected || !activeWsId) return;
    let cancelled = false;
    if (selected.payload.kind === "artifact_review") {
      const p = selected.payload;
      const fromV = p.compare_from_version ?? 0;
      const toV = p.patchset_version;
      setFromVer(fromV);
      setToVer(toV);
      setArtifactLoading(true);
      void Promise.all([
        api
          .getArtifactPreview(activeWsId, selected.flow_id, p.artifact_key, toV)
          .catch(() => null),
        api
          .getArtifactDiff(activeWsId, selected.flow_id, p.artifact_key, fromV, toV)
          .catch(() => ""),
        api
          .listReviewThreads(selected.flow_id, p.artifact_key)
          .catch(() => [] as InlineCommentThread[]),
      ]).then(([preview, diff, threadList]) => {
        if (cancelled) return;
        setArtifactContent(preview && preview.encoding === "utf8" ? preview.content : "");
        setArtifactFilePath(preview?.relative_path ?? p.artifact_key);
        setArtifactMime(preview?.mime ?? "");
        setDiffText(diff);
        setThreads(threadList);
        setArtifactLoading(false);
      });
    } else {
      setArtifactContent("");
      setArtifactFilePath("");
      setArtifactMime("");
      setDiffText("");
      setThreads([]);
      setArtifactLoading(false);
    }
    setDrafts([]);
    return () => {
      cancelled = true;
    };
  }, [selected?.approval_id, activeWsId]);

  const reloadCustomDiff = async (fv: number, tv: number) => {
    if (!selected || !activeWsId || selected.payload.kind !== "artifact_review") return;
    const key = selected.payload.artifact_key;
    const prevTo = toVer;
    setFromVer(fv);
    setToVer(tv);
    setArtifactLoading(true);
    try {
      const [d, preview] = await Promise.all([
        api.getArtifactDiff(activeWsId, selected.flow_id, key, fv, tv).catch(() => ""),
        tv !== prevTo
          ? api.getArtifactPreview(activeWsId, selected.flow_id, key, tv).catch(() => null)
          : Promise.resolve(null),
      ]);
      setDiffText(d);
      if (preview) {
        setArtifactContent(preview.encoding === "utf8" ? preview.content : "");
        setArtifactFilePath(preview.relative_path);
        setArtifactMime(preview.mime);
      }
    } finally {
      setArtifactLoading(false);
    }
  };

  // 当前产物下尚未核销的 Blocker 批注数量
  const openBlockerCount = threads.filter(
    (t) => t.status === "open" && t.severity === "blocker"
  ).length;

  const handleSubmitReview = async (kind: "approve" | "request_changes" | "comment") => {
    if (!selected || !activeWsId) return;
    try {
      if (kind === "approve") {
        await api.submitApproval(activeWsId, selected.approval_id, {
          verdict: "approve",
          summary: summary || undefined,
          resolve_open_blockers: openBlockerCount > 0,
        });
      } else if (kind === "request_changes") {
        await api.submitApproval(activeWsId, selected.approval_id, {
          verdict: "request_changes",
          summary: summary || "请按行级批注修改",
          comments: drafts,
        });
      } else {
        await api.submitApproval(activeWsId, selected.approval_id, {
          verdict: "comment",
          summary: summary || "评审备注",
          comments: drafts,
        });
      }
      setSummary("");
      setDrafts([]);
      await onRefresh();
    } catch (e) {
      toast.err(`提交评审失败：${String(e)}`);
    }
  };

  const pendingTotal = approvals.filter((a) => a.status === "pending").length;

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
      />
      <div className="zf-approval-grid zf-approval-sheet-body">
      <Panel>
        <div
          style={{
            padding: "14px 16px 10px",
            display: "flex",
            flexDirection: "column",
            gap: 10,
            flexShrink: 0,
          }}
        >
          <SegmentedControl<"all" | "pending" | "resolved">
            fullWidth
            value={filter}
            onChange={setFilter}
            options={[
              { value: "pending", label: "待处理", count: pendingTotal },
              { value: "all", label: "全部", count: approvals.length },
              { value: "resolved", label: "已处理", count: approvals.length - pendingTotal },
            ]}
          />
          <div className="zf-form-grid-2">
            <Select value={kindFilter} onChange={(e) => setKindFilter(e.target.value)}>
              <option value="all">全部类型</option>
              <option value="plan_gate">展开计划</option>
              <option value="graph_patch">热改图</option>
              <option value="artifact_review">产物评审</option>
              <option value="permission">权限审批</option>
              <option value="question">AI 提问</option>
            </Select>
            {workspaces.length > 1 ? (
              <Select value={wsFilter} onChange={(e) => setWsFilter(e.target.value)}>
                <option value="all">全部项目</option>
                {workspaces.map((w) => (
                  <option key={w.id} value={w.id}>
                    {w.name}
                  </option>
                ))}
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
                <span>切换</span>
              </span>
            )}
          </div>
        </div>

        <PanelBody>
          {filteredApprovals.length === 0 ? (
            <EmptyState icon={<CheckCircle2 size={18} strokeWidth={1.5} />} title="暂无审批" />
          ) : (
            filteredApprovals.map((a) => {
              const wsName = flowToWorkspace.get(a.flow_id)?.name;
              return (
                <ListItem
                  key={a.approval_id}
                  bordered
                  selected={selected?.approval_id === a.approval_id}
                  onClick={() => setSelectedId(a.approval_id)}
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
        {!selected ? (
          <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
            <EmptyState icon={<ShieldCheck size={20} strokeWidth={1.5} />} title="选择左侧审批项" />
          </div>
        ) : (
          <>
            <PanelHeader
              title={
                <span style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                  <span className="zf-truncate">
                    {selected.payload.kind === "question"
                      ? getQuestionDisplayTitle(selected.payload)
                      : selected.payload.title}
                  </span>
                  <Badge variant="neutral" mono>
                    {selected.approval_id}
                  </Badge>
                </span>
              }
              actions={
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
                  {onJumpToFlowNode && activeWsId && (
                    <Button
                      variant="secondary"
                      size="sm"
                      onClick={() =>
                        onJumpToFlowNode(activeWsId, selected.flow_id, selected.node_key)
                      }
                    >
                      <ArrowUpRight size={13} strokeWidth={1.5} /> 定位节点
                    </Button>
                  )}
                  <ApprovalStatusBadge status={selected.status} verdict={selected.verdict} />
                </div>
              }
            />

            <PanelBody style={{ gap: 12 }}>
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
                      setQuestionCanSubmit(Object.keys(nextAns).some((k) => {
                        const v = nextAns[k];
                        if (Array.isArray(v)) return v.length > 0;
                        if (typeof v === "string") return v.trim().length > 0;
                        return v !== undefined && v !== null;
                      }));
                    }}
                    onSubmit={async (ans, nextNotes) => {
                      if (!activeWsId) return;
                      await api.submitApproval(activeWsId, selected.approval_id, {
                        verdict: "answered",
                        answers: ans,
                        ...(nextNotes && Object.keys(nextNotes).length > 0
                          ? { notes: nextNotes }
                          : {}),
                      });
                      await onRefresh();
                    }}
                  />
                </Card>
              )}

              {selected.payload.kind === "permission" && (
                <Card variant="subtle" padding="md" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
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
                    <span style={{ color: "var(--zf-text-primary)" }}>{selected.payload.reason}</span>
                  </div>
                </Card>
              )}

              {selected.payload.kind === "plan_gate" && (
                <GhostPlanGateEditor
                  approval={selected}
                  agents={agents}
                  runtimeConfigs={runtimeConfigs}
                  onApprovePlan={async (tasks, maxConcurrency, note) => {
                    if (!activeWsId) return;
                    try {
                      await api.submitApproval(activeWsId, selected.approval_id, {
                        verdict: "approve_plan",
                        summary: note,
                        tasks,
                        max_concurrency: maxConcurrency,
                      });
                      toast.ok(`已批准并点燃子图（${tasks.length} 个子任务）`);
                      await onRefresh();
                    } catch (e) {
                      toast.err(`点燃子图失败：${String(e)}`);
                    }
                  }}
                  onRejectPlan={async (reason) => {
                    if (!activeWsId) return;
                    try {
                      await api.submitApproval(activeWsId, selected.approval_id, {
                        verdict: "request_changes",
                        summary: reason,
                        comments: [],
                      });
                      toast.info("已打回给编排 Agent 重新拆分");
                      await onRefresh();
                    } catch (e) {
                      toast.err(`打回失败：${String(e)}`);
                    }
                  }}
                />
              )}

              {selected.payload.kind === "graph_patch" && (
                <Card variant="subtle" padding="md" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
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
                    <div className="zf-text-sm" style={{ color: "var(--zf-text-primary)", lineHeight: 1.55 }}>
                      <strong>变更理由：</strong>
                      {selected.payload.reason}
                    </div>
                  )}

                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {selected.payload.patch.ops.map((op, idx) => (
                      <Card key={idx} variant="default" padding="xs" radius="md" className="zf-patch-op-row">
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
                              <Plus size={10} /> 插入节点
                            </>
                          )}
                          {op.op === "skip_node" && (
                            <>
                              <FastForward size={10} /> 跳过节点
                            </>
                          )}
                          {op.op === "rerun_node" && (
                            <>
                              <RotateCcw size={10} /> 局部重跑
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
                              {op.model && (
                                <span className="zf-text-muted"> · Model: {op.model}</span>
                              )}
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
                    if (!activeWsId || selected.payload.kind !== "artifact_review") return;
                    await api.resolveReviewThread(activeWsId, selected.flow_id, threadId);
                    const updated = await api.listReviewThreads(
                      selected.flow_id,
                      selected.payload.artifact_key
                    );
                    setThreads(updated);
                  }}
                  onReopenThread={async (threadId) => {
                    if (!activeWsId || selected.payload.kind !== "artifact_review") return;
                    await api.reopenReviewThread(activeWsId, selected.flow_id, threadId);
                    const updated = await api.listReviewThreads(
                      selected.flow_id,
                      selected.payload.artifact_key
                    );
                    setThreads(updated);
                  }}
                  onReplyThread={async (threadId, body) => {
                    if (!activeWsId || selected.payload.kind !== "artifact_review") return;
                    await api.replyReviewThread(activeWsId, selected.flow_id, threadId, body);
                    const updated = await api.listReviewThreads(
                      selected.flow_id,
                      selected.payload.artifact_key
                    );
                    setThreads(updated);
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
                      onClick={async () => {
                        if (!activeWsId) return;
                        await api.submitApproval(activeWsId, selected.approval_id, {
                          verdict: "dismissed",
                          reason: "用户跳过",
                        });
                        await onRefresh();
                      }}
                    >
                      跳过
                    </Button>
                    <Button
                      variant="primary"
                      size="md"
                      disabled={!questionCanSubmit}
                      onClick={async () => {
                        if (!activeWsId) return;
                        await api.submitApproval(activeWsId, selected.approval_id, {
                          verdict: "answered",
                          answers,
                          ...(questionNotes && Object.keys(questionNotes).length > 0
                            ? { notes: questionNotes }
                            : {}),
                        });
                        await onRefresh();
                      }}
                    >
                      <CheckCircle2 size={14} strokeWidth={1.5} /> 提交回答
                    </Button>
                  </div>
                )}

                {selected.payload.kind === "permission" && (
                  <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, flexWrap: "wrap" }}>
                    <Button
                      variant="danger"
                      size="md"
                      onClick={async () => {
                        if (!activeWsId) return;
                        await api.submitApproval(activeWsId, selected.approval_id, {
                          verdict: "deny",
                          reason: "人工拒绝授权",
                        });
                        await onRefresh();
                      }}
                    >
                      拒绝
                    </Button>
                    <Button
                      variant="secondary"
                      size="md"
                      onClick={async () => {
                        if (!activeWsId) return;
                        await api.submitApproval(activeWsId, selected.approval_id, {
                          verdict: "allow_once",
                        });
                        await onRefresh();
                      }}
                    >
                      允许本次
                    </Button>
                    <Button
                      variant="primary"
                      size="md"
                      onClick={async () => {
                        if (!activeWsId) return;
                        await api.submitApproval(activeWsId, selected.approval_id, {
                          verdict: "allow_for_flow",
                        });
                        await onRefresh();
                      }}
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
                        if (!activeWsId) return;
                        await api.submitApproval(activeWsId, selected.approval_id, {
                          verdict: "deny",
                          reason: "拒绝此次改图补丁",
                        });
                        toast.info("已拒绝改图提案");
                        await onRefresh();
                      }}
                    >
                      <XCircle size={14} strokeWidth={1.5} /> 拒绝
                    </Button>
                    <Button
                      variant="success"
                      size="md"
                      onClick={async () => {
                        if (!activeWsId) return;
                        try {
                          await api.submitApproval(activeWsId, selected.approval_id, {
                            verdict: "approve",
                            summary: "批准改图补丁",
                          });
                          toast.ok("已应用改图补丁");
                          await onRefresh();
                        } catch (e) {
                          toast.err(`应用补丁失败：${String(e)}`);
                        }
                      }}
                    >
                      <CheckCircle2 size={14} strokeWidth={1.5} /> 批准并应用
                    </Button>
                  </div>
                )}

                {selected.payload.kind === "artifact_review" && (
                  <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                    <Input
                      placeholder="评审总结意见（可选，将与行级批注一同写入评审交付件）"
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
                        {drafts.length > 0 ? (
                          <span>
                            待提交草稿批注 <strong className="zf-tabular">{drafts.length}</strong> 条
                          </span>
                        ) : (
                          <span>点击行号或段落右上角「+」可在原文位置添加批注</span>
                        )}
                        {openBlockerCount > 0 && (
                          <span
                            className="zf-tabular"
                            style={{ color: "var(--zf-warn)", marginLeft: 8 }}
                          >
                            · 尚有 {openBlockerCount} 条未核销 Blocker 批注
                          </span>
                        )}
                      </div>
                      <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                        <Button variant="secondary" size="md" onClick={() => void handleSubmitReview("comment")}>
                          <MessageSquare size={14} strokeWidth={1.5} /> 仅评论
                          {drafts.length > 0 ? ` (${drafts.length})` : ""}
                        </Button>
                        <Button variant="danger" size="md" onClick={() => void handleSubmitReview("request_changes")}>
                          <XCircle size={14} strokeWidth={1.5} /> 要求修改
                          {drafts.length > 0 ? ` (${drafts.length})` : ""}
                        </Button>
                        <Button variant="success" size="md" onClick={() => void handleSubmitReview("approve")}>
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

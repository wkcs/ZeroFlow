import { useEffect, useMemo, useState } from "react";
import {
  ArrowUpRight,
  CheckCircle2,
  FastForward,
  GitBranch,
  GitCompare,
  MessageSquare,
  MessageSquarePlus,
  Plus,
  RotateCcw,
  ShieldCheck,
  Trash2,
  XCircle,
} from "lucide-react";
import { api } from "../api";
import { GhostPlanGateEditor } from "../components/flow/GhostPlanGateEditor";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Select,
  StatusBadge,
  Textarea,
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
  workspaceId: string | null;
  workspaces?: WorkspaceRecord[];
  flowsByWorkspace?: Record<string, FlowRecord[]>;
  agents?: AgentProfile[];
  runtimeConfigs?: RuntimeView[];
  approvals: ApprovalRecord[];
  onRefresh: () => Promise<void>;
  onJumpToFlowNode?: (workspaceId: string, flowId: string, nodeKey: string) => void;
}

const KIND_LABELS: Record<ApprovalKind, string> = {
  question: "AI 提问",
  permission: "权限审批",
  plan_gate: "展开计划",
  artifact_review: "产物评审",
  graph_patch: "热改图",
};

// 审批记录独立状态文案，避免复用节点状态将 pending 误显示为「待启动」
function ApprovalStatusBadge({ status }: { status: string }) {
  if (status === "pending") {
    return (
      <Badge variant="warn" dot>
        待审批
      </Badge>
    );
  }
  if (status === "approved" || status === "resolved") {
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
  workspaceId,
  workspaces = [],
  flowsByWorkspace = {},
  agents = [],
  runtimeConfigs = [],
  approvals,
  onRefresh,
  onJumpToFlowNode,
}: Props) {
  const [filter, setFilter] = useState<"all" | "pending" | "resolved">("pending");
  const [kindFilter, setKindFilter] = useState<string>("all");
  const [wsFilter, setWsFilter] = useState<string>("all");
  const [selectedId, setSelectedId] = useState<string | null>(approvals[0]?.approval_id ?? null);
  const [answers, setAnswers] = useState<Record<string, unknown>>({});
  const [summary, setSummary] = useState("");
  const [diffMode, setDiffMode] = useState<"unified" | "split">("unified");
  const [fromVer, setFromVer] = useState<number>(0);
  const [toVer, setToVer] = useState<number>(1);
  const [diffText, setDiffText] = useState<string>("");
  const [threads, setThreads] = useState<InlineCommentThread[]>([]);
  const [drafts, setDrafts] = useState<DraftInlineComment[]>([]);
  const [commentLine, setCommentLine] = useState<number | null>(null);
  const [commentSnippet, setCommentSnippet] = useState("");
  const [commentBody, setCommentBody] = useState("");
  const [commentSeverity, setCommentSeverity] = useState<"blocker" | "suggestion" | "info">(
    "suggestion"
  );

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
    if (selected.payload.kind === "artifact_review") {
      const p = selected.payload;
      const fromV = p.compare_from_version ?? 0;
      const toV = p.patchset_version;
      setFromVer(fromV);
      setToVer(toV);
      void api
        .getArtifactDiff(activeWsId, selected.flow_id, p.artifact_key, fromV, toV)
        .then(setDiffText)
        .catch(() => setDiffText(""));
      void api
        .listReviewThreads(selected.flow_id, p.artifact_key)
        .then(setThreads)
        .catch(() => setThreads([]));
    }
    setDrafts([]);
    setCommentLine(null);
  }, [selected?.approval_id, activeWsId]);

  const reloadCustomDiff = async (fv: number, tv: number) => {
    if (!selected || !activeWsId || selected.payload.kind !== "artifact_review") return;
    setFromVer(fv);
    setToVer(tv);
    const d = await api.getArtifactDiff(
      activeWsId,
      selected.flow_id,
      selected.payload.artifact_key,
      fv,
      tv
    );
    setDiffText(d);
  };

  const addDraft = () => {
    if (!selected || selected.payload.kind !== "artifact_review" || commentLine === null) return;
    if (!commentBody.trim()) return;
    setDrafts((prev) => [
      ...prev,
      {
        file_path: selected.payload.kind === "artifact_review" ? selected.payload.artifact_key : "",
        side: "new",
        line_start: commentLine,
        line_end: commentLine,
        quoted_snippet: commentSnippet,
        body: commentBody.trim(),
        severity: commentSeverity,
      },
    ]);
    setCommentBody("");
    setCommentLine(null);
  };

  const handleSubmitReview = async (kind: "approve" | "request_changes" | "comment") => {
    if (!selected || !activeWsId) return;
    if (kind === "approve") {
      await api.submitApproval(activeWsId, selected.approval_id, {
        verdict: "approve",
        summary: summary || undefined,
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
  };

  const pendingTotal = approvals.filter((a) => a.status === "pending").length;

  return (
    <div className="zf-approval-grid">
      <Panel>
        <div
          style={{
            padding: "12px 16px",
            borderBottom: "1px solid var(--zf-border-subtle)",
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
            filteredApprovals.map((a) => (
              <Card
                key={a.approval_id}
                variant="interactive"
                padding="sm"
                selected={selected?.approval_id === a.approval_id}
                style={{ display: "flex", flexDirection: "column", gap: 6 }}
                onClick={() => setSelectedId(a.approval_id)}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                  <Badge variant="accent">{KIND_LABELS[a.kind] ?? a.kind}</Badge>
                  {filter !== "pending" && <ApprovalStatusBadge status={a.status} />}
                </div>
                <div
                  style={{
                    fontSize: "var(--zf-text-sm)",
                    fontWeight: 600,
                    color: "var(--zf-text-primary)",
                    lineHeight: 1.35,
                  }}
                >
                  {a.payload.title}
                </div>
                <div
                  className="zf-mono"
                  style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                >
                  {flowToWorkspace.get(a.flow_id)?.name ? `${flowToWorkspace.get(a.flow_id)?.name} · ` : ""}
                  {a.node_key}
                </div>
              </Card>
            ))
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
                  <span className="zf-truncate">{selected.payload.title}</span>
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
                  <ApprovalStatusBadge status={selected.status} />
                </div>
              }
            />

            <PanelBody style={{ gap: 12 }}>
              {selected.payload.kind === "question" && (
                <Card variant="subtle" padding="md" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <div style={{ fontSize: "var(--zf-text-base)", color: "var(--zf-text-primary)" }}>
                    {selected.payload.prompt}
                  </div>
                  {selected.payload.fields.map((f) => (
                    <Field key={f.key} label={f.label} hint={f.required ? "必填" : "可选"}>
                      {f.field_type === "single_select" ? (
                        <Select
                          value={String(answers[f.key] ?? f.default_value ?? f.options[0] ?? "")}
                          onChange={(e) => setAnswers({ ...answers, [f.key]: e.target.value })}
                        >
                          {f.options.map((opt) => (
                            <option key={opt} value={opt}>
                              {opt}
                            </option>
                          ))}
                        </Select>
                      ) : f.field_type === "confirm" ? (
                        <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: "var(--zf-text-sm)" }}>
                          <input
                            type="checkbox"
                            checked={Boolean(answers[f.key] ?? f.default_value ?? false)}
                            onChange={(e) => setAnswers({ ...answers, [f.key]: e.target.checked })}
                          />
                          确认执行
                        </label>
                      ) : (
                        <Input
                          value={String(answers[f.key] ?? f.default_value ?? "")}
                          onChange={(e) => setAnswers({ ...answers, [f.key]: e.target.value })}
                        />
                      )}
                    </Field>
                  ))}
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
                      <div key={idx} className="zf-patch-op-row">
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
                      </div>
                    ))}
                  </div>
                </Card>
              )}

              {selected.payload.kind === "artifact_review" && (
                <>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 10,
                      flexWrap: "wrap",
                    }}
                  >
                    <div style={{ display: "flex", gap: 8, alignItems: "center", flexWrap: "wrap" }}>
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 5,
                          fontSize: "var(--zf-text-xs)",
                          color: "var(--zf-text-muted)",
                        }}
                      >
                        <GitCompare size={13} strokeWidth={1.5} /> 版本对比
                      </span>
                      <div style={{ width: 64 }}>
                        <Input
                          type="number"
                          min={0}
                          value={fromVer}
                          onChange={(e) => void reloadCustomDiff(Number(e.target.value), toVer)}
                        />
                      </div>
                      <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                        →
                      </span>
                      <div style={{ width: 64 }}>
                        <Input
                          type="number"
                          min={1}
                          value={toVer}
                          onChange={(e) => void reloadCustomDiff(fromVer, Number(e.target.value))}
                        />
                      </div>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => {
                          const latest =
                            selected.payload.kind === "artifact_review"
                              ? selected.payload.patchset_version
                              : toVer;
                          void reloadCustomDiff(Math.max(0, latest - 1), latest);
                        }}
                      >
                        上版对比
                      </Button>
                      <Button
                        variant="outline"
                        size="sm"
                        onClick={() => {
                          const latest =
                            selected.payload.kind === "artifact_review"
                              ? selected.payload.patchset_version
                              : toVer;
                          void reloadCustomDiff(0, latest);
                        }}
                      >
                        初版对比
                      </Button>
                    </div>

                    <SegmentedControl<"unified" | "split">
                      value={diffMode}
                      onChange={setDiffMode}
                      options={[
                        { value: "unified", label: "单栏" },
                        { value: "split", label: "双栏" },
                      ]}
                    />
                  </div>

                  {/* Gerrit Diff 表格 */}
                  <div className="zf-diff-table">
                    {diffText.split("\n").map((line, idx) => {
                      const cls = line.startsWith("@@")
                        ? "is-hunk"
                        : line.startsWith("+")
                        ? "is-add"
                        : line.startsWith("-")
                        ? "is-del"
                        : "";
                      return (
                        <div key={idx} className={`zf-diff-line ${cls}`.trim()}>
                          <span
                            className="zf-diff-gutter zf-tabular"
                            title="点击添加行级批注"
                            onClick={() => {
                              setCommentLine(idx + 1);
                              setCommentSnippet(line);
                            }}
                          >
                            <Plus size={10} />
                            {idx + 1}
                          </span>
                          {diffMode === "split" ? (
                            <span className="zf-diff-split">
                              <span>{line.startsWith("+") ? "" : line}</span>
                              <span>{line.startsWith("-") ? "" : line}</span>
                            </span>
                          ) : (
                            <span className="zf-diff-code">{line}</span>
                          )}
                        </div>
                      );
                    })}
                  </div>

                  {commentLine !== null && (
                    <Card
                      variant="elevated"
                      padding="md"
                      style={{
                        borderColor: "var(--zf-accent-border)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 10,
                      }}
                    >
                      <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                        添加第 {commentLine} 行批注：
                        <code className="zf-inline-code" style={{ marginLeft: 6 }}>
                          {commentSnippet}
                        </code>
                      </div>
                      <Field label="严重级别">
                        <Select
                          value={commentSeverity}
                          onChange={(e) =>
                            setCommentSeverity(e.target.value as "blocker" | "suggestion" | "info")
                          }
                        >
                          <option value="blocker">BLOCKER（阻塞问题）</option>
                          <option value="suggestion">SUGGESTION（修改建议）</option>
                          <option value="info">INFO（提示信息）</option>
                        </Select>
                      </Field>
                      <Field label="批注内容">
                        <Textarea
                          placeholder="输入行级修改意见或审阅备注..."
                          value={commentBody}
                          onChange={(e) => setCommentBody(e.target.value)}
                        />
                      </Field>
                      <div style={{ display: "flex", gap: 8 }}>
                        <Button variant="primary" size="sm" onClick={addDraft}>
                          <MessageSquarePlus size={14} /> 暂存草稿批注
                        </Button>
                        <Button variant="ghost" size="sm" onClick={() => setCommentLine(null)}>
                          取消
                        </Button>
                      </div>
                    </Card>
                  )}

                  {drafts.length > 0 && (
                    <Card variant="subtle" padding="sm" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      <div style={{ fontSize: "var(--zf-text-xs)", fontWeight: 600 }}>
                        待随审阅提交的草稿批注 ({drafts.length})
                      </div>
                      {drafts.map((d, i) => (
                        <div
                          key={i}
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            padding: "6px 8px",
                            borderRadius: "var(--zf-radius-sm)",
                            background: "var(--zf-bg-inset)",
                            fontSize: "var(--zf-text-xs)",
                          }}
                        >
                          <div>
                            <Badge
                              variant={
                                d.severity === "blocker"
                                  ? "err"
                                  : d.severity === "suggestion"
                                  ? "warn"
                                  : "info"
                              }
                            >
                              {d.severity.toUpperCase()} · L{d.line_start}
                            </Badge>
                            <span style={{ marginLeft: 8 }}>{d.body}</span>
                          </div>
                          <Button
                            variant="ghost"
                            size="xs"
                            aria-label="移除草稿"
                            onClick={() =>
                              setDrafts((prev) => prev.filter((_, idx) => idx !== i))
                            }
                          >
                            <Trash2 size={12} />
                          </Button>
                        </div>
                      ))}
                    </Card>
                  )}

                  {threads.length > 0 && (
                    <Card variant="subtle" padding="sm" style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      <div style={{ fontSize: "var(--zf-text-xs)", fontWeight: 600 }}>
                        讨论 ({threads.length})
                      </div>
                      {threads.map((t) => (
                        <div
                          key={t.thread_id}
                          style={{
                            padding: "8px 10px",
                            borderRadius: "var(--zf-radius-sm)",
                            background: "var(--zf-bg-inset)",
                            border: "1px solid var(--zf-border-subtle)",
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "center",
                            gap: 8,
                            fontSize: "var(--zf-text-xs)",
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                            <StatusBadge status={t.status} />
                            <strong className="zf-mono">L{t.line_start}</strong>
                            <span>{t.comments[0]?.body}</span>
                          </div>
                          {t.status === "open" && (
                            <Button
                              variant="outline"
                              size="sm"
                              onClick={async () => {
                                if (!activeWsId) return;
                                await api.resolveReviewThread(
                                  activeWsId,
                                  selected.flow_id,
                                  t.thread_id
                                );
                                const updated = await api.listReviewThreads(
                                  selected.flow_id,
                                  t.artifact_key
                                );
                                setThreads(updated);
                              }}
                            >
                              标记已解决
                            </Button>
                          )}
                        </div>
                      ))}
                    </Card>
                  )}
                </>
              )}
            </PanelBody>

            {/* 所有待审批项的操作按钮固定吸底，避免长 Diff 将按钮顶出视口 */}
            {selected.status === "pending" && selected.payload.kind !== "plan_gate" && (
              <PanelFooter style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
                {selected.payload.kind === "question" && (
                  <div style={{ display: "flex", justifyContent: "flex-end" }}>
                    <Button
                      variant="primary"
                      size="md"
                      onClick={async () => {
                        if (!activeWsId) return;
                        await api.submitApproval(activeWsId, selected.approval_id, {
                          verdict: "answered",
                          answers,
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
                      placeholder="评审意见（可选）"
                      value={summary}
                      onChange={(e) => setSummary(e.target.value)}
                    />
                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 8, flexWrap: "wrap" }}>
                      <Button variant="secondary" size="md" onClick={() => void handleSubmitReview("comment")}>
                        <MessageSquare size={14} strokeWidth={1.5} /> 仅评论
                      </Button>
                      <Button variant="danger" size="md" onClick={() => void handleSubmitReview("request_changes")}>
                        <XCircle size={14} strokeWidth={1.5} /> 要求修改
                      </Button>
                      <Button variant="success" size="md" onClick={() => void handleSubmitReview("approve")}>
                        <CheckCircle2 size={14} strokeWidth={1.5} /> 通过
                      </Button>
                    </div>
                  </div>
                )}
              </PanelFooter>
            )}
          </>
        )}
      </Panel>
    </div>
  );
}

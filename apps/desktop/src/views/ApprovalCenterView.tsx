import { useEffect, useMemo, useState } from "react";
import {
  CheckCircle2,
  GitCompare,
  Inbox,
  MessageSquare,
  MessageSquarePlus,
  Plus,
  ShieldCheck,
  Trash2,
  XCircle,
} from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  Select,
  StatusBadge,
  Textarea,
} from "../components/ui";
import type {
  ApprovalKind,
  ApprovalRecord,
  DraftInlineComment,
  InlineCommentThread,
} from "../types";

interface Props {
  workspaceId: string | null;
  approvals: ApprovalRecord[];
  onRefresh: () => Promise<void>;
}

const KIND_LABELS: Record<ApprovalKind, string> = {
  question: "AI 提问",
  permission: "权限审批",
  plan_gate: "Plan 门禁",
  artifact_review: "Gerrit 评审",
};

export function ApprovalCenterView({ workspaceId, approvals, onRefresh }: Props) {
  const [filter, setFilter] = useState<"all" | "pending" | "resolved">("all");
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

  const filteredApprovals = useMemo(() => {
    if (filter === "pending") return approvals.filter((a) => a.status === "pending");
    if (filter === "resolved") return approvals.filter((a) => a.status !== "pending");
    return approvals;
  }, [approvals, filter]);

  const selected =
    filteredApprovals.find((a) => a.approval_id === selectedId) ??
    filteredApprovals[0] ??
    null;

  useEffect(() => {
    if (!selected && filteredApprovals[0]) {
      setSelectedId(filteredApprovals[0].approval_id);
    }
  }, [filteredApprovals, selected]);

  useEffect(() => {
    if (!selected || !workspaceId) return;
    if (selected.payload.kind === "artifact_review") {
      const p = selected.payload;
      const fromV = p.compare_from_version ?? 0;
      const toV = p.patchset_version;
      setFromVer(fromV);
      setToVer(toV);
      void api
        .getArtifactDiff(workspaceId, selected.flow_id, p.artifact_key, fromV, toV)
        .then(setDiffText)
        .catch(() => setDiffText(""));
      void api
        .listReviewThreads(selected.flow_id, p.artifact_key)
        .then(setThreads)
        .catch(() => setThreads([]));
    }
    setDrafts([]);
    setCommentLine(null);
  }, [selected?.approval_id, workspaceId]);

  const reloadCustomDiff = async (fv: number, tv: number) => {
    if (!selected || !workspaceId || selected.payload.kind !== "artifact_review") return;
    setFromVer(fv);
    setToVer(tv);
    const d = await api.getArtifactDiff(
      workspaceId,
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
    if (!selected || !workspaceId) return;
    if (kind === "approve") {
      await api.submitApproval(workspaceId, selected.approval_id, {
        verdict: "approve",
        summary: summary || undefined,
      });
    } else if (kind === "request_changes") {
      await api.submitApproval(workspaceId, selected.approval_id, {
        verdict: "request_changes",
        summary: summary || "请按行级批注修改",
        comments: drafts,
      });
    } else {
      await api.submitApproval(workspaceId, selected.approval_id, {
        verdict: "comment",
        summary: summary || "评审备注",
        comments: drafts,
      });
    }
    setSummary("");
    setDrafts([]);
    await onRefresh();
  };

  if (!workspaceId) {
    return (
      <Card padding="lg" style={{ maxWidth: 440, margin: "48px auto" }}>
        <EmptyState icon={<ShieldCheck size={20} />} title="未选择工作空间" />
      </Card>
    );
  }

  const pendingTotal = approvals.filter((a) => a.status === "pending").length;

  return (
    <div className="zf-approval-grid">
      <Panel>
        <PanelHeader
          title="审批队列"
          icon={<Inbox size={14} />}
          actions={
            <Badge variant={pendingTotal > 0 ? "warn" : "neutral"} className="zf-tabular">
              {pendingTotal}
            </Badge>
          }
        />
        <div
          style={{
            padding: "8px var(--zf-panel-pad-x)",
            borderBottom: "1px solid var(--zf-border-subtle)",
          }}
        >
          <SegmentedControl<"all" | "pending" | "resolved">
            fullWidth
            value={filter}
            onChange={setFilter}
            options={[
              { value: "all", label: "全部", count: approvals.length },
              { value: "pending", label: "待处理", count: pendingTotal },
              { value: "resolved", label: "已处理", count: approvals.length - pendingTotal },
            ]}
          />
        </div>

        <PanelBody>
          {filteredApprovals.length === 0 ? (
            <EmptyState icon={<CheckCircle2 size={18} />} title="暂无审批" />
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
                  <StatusBadge status={a.status} />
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
                  {a.flow_id} · {a.node_key}
                </div>
              </Card>
            ))
          )}
        </PanelBody>
      </Panel>

      <Panel>
        {!selected ? (
          <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center" }}>
            <EmptyState icon={<ShieldCheck size={20} />} title="选择左侧审批项" />
          </div>
        ) : (
          <>
            <PanelHeader
              title={
                <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  <span>{selected.payload.title}</span>
                  <Badge variant="neutral" mono>
                    {selected.approval_id}
                  </Badge>
                </span>
              }
              actions={<StatusBadge status={selected.status} />}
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

                  {selected.status === "pending" && (
                    <div style={{ display: "flex", justifyContent: "flex-end" }}>
                      <Button
                        variant="primary"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "answered",
                            answers,
                          });
                          await onRefresh();
                        }}
                      >
                        <CheckCircle2 size={14} /> 提交回答并唤醒 AI
                      </Button>
                    </div>
                  )}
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

                  {selected.status === "pending" && (
                    <div style={{ display: "flex", gap: 8, flexWrap: "wrap", paddingTop: 4 }}>
                      <Button
                        variant="success"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "allow_once",
                          });
                          await onRefresh();
                        }}
                      >
                        允许本次
                      </Button>
                      <Button
                        variant="primary"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "allow_for_flow",
                          });
                          await onRefresh();
                        }}
                      >
                        本工作流允许
                      </Button>
                      <Button
                        variant="danger"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "deny",
                            reason: "人工拒绝授权",
                          });
                          await onRefresh();
                        }}
                      >
                        拒绝授权
                      </Button>
                    </div>
                  )}
                </Card>
              )}

              {selected.payload.kind === "plan_gate" && (
                <Card variant="subtle" padding="md" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <div style={{ fontSize: "var(--zf-text-base)", color: "var(--zf-text-primary)" }}>
                    {selected.payload.summary}
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    {selected.payload.tasks.map((t, index) => (
                      <Card
                        key={t.id}
                        variant="default"
                        padding="sm"
                        style={{
                          display: "flex",
                          justifyContent: "space-between",
                          alignItems: "center",
                          gap: 10,
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <Badge variant="neutral" mono>
                            #{index + 1}
                          </Badge>
                          <strong className="zf-mono" style={{ fontSize: "var(--zf-text-xs)" }}>
                            {t.id}
                          </strong>
                          <span style={{ fontSize: "var(--zf-text-sm)" }}>{t.title}</span>
                        </div>
                        <span
                          className="zf-mono"
                          style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                        >
                          依赖: {t.depends_on.length > 0 ? t.depends_on.join(", ") : "无"}
                        </span>
                      </Card>
                    ))}
                  </div>
                  {selected.status === "pending" && (
                    <div style={{ display: "flex", gap: 8 }}>
                      <Button
                        variant="success"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "approve",
                            summary: "同意按此子 DAG 展开派发",
                          });
                          await onRefresh();
                        }}
                      >
                        <CheckCircle2 size={14} /> 批准展开子 DAG
                      </Button>
                      <Button
                        variant="danger"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "request_changes",
                            summary: "拆分粒度需调整",
                            comments: [],
                          });
                          await onRefresh();
                        }}
                      >
                        <XCircle size={14} /> 打回重新拆分
                      </Button>
                    </div>
                  )}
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
                        <GitCompare size={13} /> PatchSet 对比
                      </span>
                      <div style={{ width: 68 }}>
                        <Input
                          type="number"
                          min={0}
                          value={fromVer}
                          onChange={(e) => void reloadCustomDiff(Number(e.target.value), toVer)}
                        />
                      </div>
                      <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                        vs
                      </span>
                      <div style={{ width: 68 }}>
                        <Input
                          type="number"
                          min={1}
                          value={toVer}
                          onChange={(e) => void reloadCustomDiff(fromVer, Number(e.target.value))}
                        />
                      </div>
                      <Button
                        variant="outline"
                        size="xs"
                        onClick={() => {
                          const latest =
                            selected.payload.kind === "artifact_review"
                              ? selected.payload.patchset_version
                              : toVer;
                          void reloadCustomDiff(Math.max(0, latest - 1), latest);
                        }}
                      >
                        上次 vs 最新
                      </Button>
                      <Button
                        variant="outline"
                        size="xs"
                        onClick={() => {
                          const latest =
                            selected.payload.kind === "artifact_review"
                              ? selected.payload.patchset_version
                              : toVer;
                          void reloadCustomDiff(0, latest);
                        }}
                      >
                        Base vs 最新
                      </Button>
                    </div>

                    <SegmentedControl<"unified" | "split">
                      value={diffMode}
                      onChange={setDiffMode}
                      options={[
                        { value: "unified", label: "Unified" },
                        { value: "split", label: "Split" },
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
                        已有讨论线程 ({threads.length})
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
                              size="xs"
                              onClick={async () => {
                                await api.resolveReviewThread(
                                  workspaceId,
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
                              Resolve
                            </Button>
                          )}
                        </div>
                      ))}
                    </Card>
                  )}

                  {selected.status === "pending" && (
                    <Card variant="subtle" padding="md" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                      <Field label="Gerrit Submit Review 总评语">
                        <Textarea
                          placeholder="填写本次产物评审结论与补充要求..."
                          value={summary}
                          onChange={(e) => setSummary(e.target.value)}
                        />
                      </Field>
                      <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                        <Button variant="success" onClick={() => void handleSubmitReview("approve")}>
                          <CheckCircle2 size={14} /> Approve
                        </Button>
                        <Button
                          variant="danger"
                          onClick={() => void handleSubmitReview("request_changes")}
                        >
                          <XCircle size={14} /> Request Changes
                        </Button>
                        <Button variant="secondary" onClick={() => void handleSubmitReview("comment")}>
                          <MessageSquare size={14} /> Comment
                        </Button>
                      </div>
                    </Card>
                  )}
                </>
              )}
            </PanelBody>
          </>
        )}
      </Panel>
    </div>
  );
}

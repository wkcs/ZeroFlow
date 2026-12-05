import { useEffect, useState } from "react";
import { CheckCircle2, MessageSquarePlus, XCircle } from "lucide-react";
import { api } from "../api";
import type {
  ApprovalRecord,
  DraftInlineComment,
  InlineCommentThread,
} from "../types";

interface Props {
  workspaceId: string | null;
  approvals: ApprovalRecord[];
  onRefresh: () => Promise<void>;
}

export function ApprovalCenterView({ workspaceId, approvals, onRefresh }: Props) {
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

  const selected = approvals.find((a) => a.approval_id === selectedId) ?? approvals[0] ?? null;

  useEffect(() => {
    if (!selected && approvals[0]) {
      setSelectedId(approvals[0].approval_id);
    }
  }, [approvals]);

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
    return <div style={{ color: "var(--text-muted)" }}>请先选择或绑定工作空间。</div>;
  }

  return (
    <div style={{ display: "grid", gridTemplateColumns: "300px 1fr", gap: 12, height: "100%" }}>
      <div className="panel-col">
        <div className="panel-header">
          <span>待处理审批队列</span>
          <span className="badge badge-warn">{approvals.filter((a) => a.status === "pending").length}</span>
        </div>
        <div className="panel-body">
          {approvals.length === 0 ? (
            <div style={{ fontSize: 12.5, color: "var(--text-muted)" }}>当前没有审批记录。</div>
          ) : (
            approvals.map((a) => (
              <div
                key={a.approval_id}
                className="card"
                style={{
                  cursor: "pointer",
                  borderColor: selected?.approval_id === a.approval_id ? "var(--accent)" : "var(--border)",
                }}
                onClick={() => setSelectedId(a.approval_id)}
              >
                <div style={{ display: "flex", justifyContent: "space-between", fontSize: 12 }}>
                  <span className="badge">{a.kind}</span>
                  <span className={`badge ${a.status === "pending" ? "badge-warn" : "badge-ok"}`}>
                    {a.status}
                  </span>
                </div>
                <div style={{ fontSize: 13, fontWeight: 600, marginTop: 6 }}>{a.payload.title}</div>
                <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 4 }}>
                  {a.flow_id} · {a.node_key}
                </div>
              </div>
            ))
          )}
        </div>
      </div>

      <div className="panel-col">
        {!selected ? (
          <div style={{ padding: 24, color: "var(--text-muted)" }}>请选择左侧审批项。</div>
        ) : (
          <>
            <div className="panel-header">
              <span>
                {selected.payload.title} ({selected.approval_id})
              </span>
              <span className="badge">{selected.status}</span>
            </div>
            <div className="panel-body">
              {selected.payload.kind === "question" && (
                <div className="card" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                  <div style={{ fontSize: 13 }}>{selected.payload.prompt}</div>
                  {selected.payload.fields.map((f) => (
                    <div key={f.key}>
                      <div className="nav-section-title">{f.label}</div>
                      {f.field_type === "single_select" ? (
                        <select
                          className="select"
                          value={String(answers[f.key] ?? f.default_value ?? f.options[0] ?? "")}
                          onChange={(e) => setAnswers({ ...answers, [f.key]: e.target.value })}
                        >
                          {f.options.map((opt) => (
                            <option key={opt} value={opt}>
                              {opt}
                            </option>
                          ))}
                        </select>
                      ) : (
                        <input
                          className="input"
                          value={String(answers[f.key] ?? "")}
                          onChange={(e) => setAnswers({ ...answers, [f.key]: e.target.value })}
                        />
                      )}
                    </div>
                  ))}
                  {selected.status === "pending" && (
                    <button
                      className="btn btn-primary"
                      onClick={async () => {
                        await api.submitApproval(workspaceId, selected.approval_id, {
                          verdict: "answered",
                          answers,
                        });
                        await onRefresh();
                      }}
                    >
                      提交回答并唤醒 AI
                    </button>
                  )}
                </div>
              )}

              {selected.payload.kind === "permission" && (
                <div className="card" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                  <div>动作：<code>{selected.payload.action}</code></div>
                  <div>资源：<code>{selected.payload.resource}</code></div>
                  <div>说明：{selected.payload.reason}</div>
                  {selected.status === "pending" && (
                    <div style={{ display: "flex", gap: 8 }}>
                      <button
                        className="btn btn-ok"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "allow_once",
                          });
                          await onRefresh();
                        }}
                      >
                        允许本次
                      </button>
                      <button
                        className="btn btn-primary"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "allow_for_flow",
                          });
                          await onRefresh();
                        }}
                      >
                        本工作流允许
                      </button>
                      <button
                        className="btn btn-danger"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "deny",
                            reason: "人工拒绝授权",
                          });
                          await onRefresh();
                        }}
                      >
                        拒绝
                      </button>
                    </div>
                  )}
                </div>
              )}

              {selected.payload.kind === "plan_gate" && (
                <div className="card" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                  <div>规划摘要：{selected.payload.summary}</div>
                  {selected.payload.tasks.map((t) => (
                    <div
                      key={t.id}
                      style={{
                        padding: 8,
                        borderRadius: 6,
                        background: "var(--bg)",
                        display: "flex",
                        justifyContent: "space-between",
                        fontSize: 12.5,
                      }}
                    >
                      <span>
                        <strong>{t.id}</strong> — {t.title}
                      </span>
                      <span style={{ color: "var(--text-muted)" }}>
                        依赖: {t.depends_on.length > 0 ? t.depends_on.join(", ") : "无"}
                      </span>
                    </div>
                  ))}
                  {selected.status === "pending" && (
                    <div style={{ display: "flex", gap: 8 }}>
                      <button
                        className="btn btn-ok"
                        onClick={async () => {
                          await api.submitApproval(workspaceId, selected.approval_id, {
                            verdict: "approve",
                            summary: "同意按此子 DAG 展开派发",
                          });
                          await onRefresh();
                        }}
                      >
                        <CheckCircle2 size={14} /> 批准展开子 DAG
                      </button>
                      <button
                        className="btn btn-danger"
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
                      </button>
                    </div>
                  )}
                </div>
              )}

              {selected.payload.kind === "artifact_review" && (
                <>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                    <div style={{ display: "flex", gap: 8, alignItems: "center", fontSize: 12 }}>
                      <span>PatchSet 对比:</span>
                      <input
                        className="input"
                        style={{ width: 64 }}
                        type="number"
                        min={0}
                        value={fromVer}
                        onChange={(e) => void reloadCustomDiff(Number(e.target.value), toVer)}
                      />
                      <span>vs</span>
                      <input
                        className="input"
                        style={{ width: 64 }}
                        type="number"
                        min={1}
                        value={toVer}
                        onChange={(e) => void reloadCustomDiff(fromVer, Number(e.target.value))}
                      />
                    </div>
                    <div style={{ display: "flex", gap: 6 }}>
                      <button
                        className={`btn ${diffMode === "unified" ? "btn-primary" : ""}`}
                        onClick={() => setDiffMode("unified")}
                      >
                        Unified
                      </button>
                      <button
                        className={`btn ${diffMode === "split" ? "btn-primary" : ""}`}
                        onClick={() => setDiffMode("split")}
                      >
                        Split
                      </button>
                    </div>
                  </div>

                  {/* Gerrit Diff 表格（点击行号添加行级批注） */}
                  <div className="diff-table">
                    {diffText.split("\n").map((line, idx) => {
                      const cls = line.startsWith("@@")
                        ? "hunk"
                        : line.startsWith("+")
                        ? "add"
                        : line.startsWith("-")
                        ? "del"
                        : "";
                      return (
                        <div key={idx} className={`diff-line ${cls}`}>
                          <span
                            className="diff-line-no"
                            title="点击添加行级批注"
                            onClick={() => {
                              setCommentLine(idx + 1);
                              setCommentSnippet(line);
                            }}
                          >
                            +{idx + 1}
                          </span>
                          {diffMode === "split" ? (
                            <span style={{ display: "grid", gridTemplateColumns: "1fr 1fr", width: "100%" }}>
                              <span>{line.startsWith("+") ? "" : line}</span>
                              <span>{line.startsWith("-") ? "" : line}</span>
                            </span>
                          ) : (
                            <span>{line}</span>
                          )}
                        </div>
                      );
                    })}
                  </div>

                  {commentLine !== null && (
                    <div className="card" style={{ borderColor: "var(--accent)", display: "flex", flexDirection: "column", gap: 8 }}>
                      <div style={{ fontSize: 12 }}>
                        添加行级批注（第 {commentLine} 行）：<code>{commentSnippet}</code>
                      </div>
                      <select
                        className="select"
                        value={commentSeverity}
                        onChange={(e) =>
                          setCommentSeverity(e.target.value as "blocker" | "suggestion" | "info")
                        }
                      >
                        <option value="blocker">BLOCKER（阻塞问题）</option>
                        <option value="suggestion">SUGGESTION（修改建议）</option>
                        <option value="info">INFO（提示信息）</option>
                      </select>
                      <textarea
                        className="textarea"
                        placeholder="输入批注内容..."
                        value={commentBody}
                        onChange={(e) => setCommentBody(e.target.value)}
                      />
                      <div style={{ display: "flex", gap: 8 }}>
                        <button className="btn btn-primary" onClick={addDraft}>
                          <MessageSquarePlus size={14} /> 暂存草稿批注
                        </button>
                        <button className="btn" onClick={() => setCommentLine(null)}>
                          取消
                        </button>
                      </div>
                    </div>
                  )}

                  {drafts.length > 0 && (
                    <div className="card">
                      <div className="nav-section-title">待随审阅提交的草稿批注 ({drafts.length})</div>
                      {drafts.map((d, i) => (
                        <div key={i} style={{ fontSize: 12, padding: "4px 0" }}>
                          <strong>[{d.severity.toUpperCase()}] 行 {d.line_start}:</strong> {d.body}
                        </div>
                      ))}
                    </div>
                  )}

                  {threads.length > 0 && (
                    <div className="card">
                      <div className="nav-section-title">已有讨论线程 ({threads.length})</div>
                      {threads.map((t) => (
                        <div
                          key={t.thread_id}
                          style={{
                            padding: 8,
                            marginTop: 6,
                            background: "var(--bg)",
                            borderRadius: 6,
                            display: "flex",
                            justifyContent: "space-between",
                            alignItems: "center",
                            fontSize: 12,
                          }}
                        >
                          <div>
                            <span className="badge">{t.status}</span>{" "}
                            <strong>L{t.line_start}:</strong> {t.comments[0]?.body}
                          </div>
                          {t.status === "open" && (
                            <button
                              className="btn"
                              onClick={async () => {
                                await api.resolveReviewThread(workspaceId, selected.flow_id, t.thread_id);
                                const updated = await api.listReviewThreads(
                                  selected.flow_id,
                                  t.artifact_key
                                );
                                setThreads(updated);
                              }}
                            >
                              Resolve
                            </button>
                          )}
                        </div>
                      ))}
                    </div>
                  )}

                  {selected.status === "pending" && (
                    <div className="card" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                      <textarea
                        className="textarea"
                        placeholder="填写本次 Gerrit Submit Review 总评语..."
                        value={summary}
                        onChange={(e) => setSummary(e.target.value)}
                      />
                      <div style={{ display: "flex", gap: 8 }}>
                        <button className="btn btn-ok" onClick={() => void handleSubmitReview("approve")}>
                          <CheckCircle2 size={14} /> Approve (通过)
                        </button>
                        <button
                          className="btn btn-danger"
                          onClick={() => void handleSubmitReview("request_changes")}
                        >
                          <XCircle size={14} /> Request Changes (打回修改)
                        </button>
                        <button className="btn" onClick={() => void handleSubmitReview("comment")}>
                          Comment (仅评论)
                        </button>
                      </div>
                    </div>
                  )}
                </>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
}

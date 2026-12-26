import { useEffect, useState } from "react";
import {
  Check,
  CheckCircle2,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  ExternalLink,
  FileCode2,
  GitBranch,
  HelpCircle,
  ShieldAlert,
  XCircle,
} from "lucide-react";
import { api } from "../../api";
import type {
  ApprovalKind,
  ApprovalRecord,
  ApprovalVerdict,
  QuestionField,
} from "../../types";

interface Props {
  workspaceId: string;
  approvals: ApprovalRecord[];
  onResolved: () => Promise<void>;
  onOpenApprovalCenter: () => void;
}

const KIND_META: Record<ApprovalKind, { label: string; tone: "accent" | "warn" | "info" }> = {
  question: { label: "AI 提问", tone: "info" },
  permission: { label: "权限审批", tone: "warn" },
  plan_gate: { label: "展开计划审批", tone: "accent" },
  artifact_review: { label: "交付件评审", tone: "accent" },
  graph_patch: { label: "运行期热改图", tone: "warn" },
};

export function InlineApprovalDock({
  workspaceId,
  approvals,
  onResolved,
  onOpenApprovalCenter,
}: Props) {
  const pending = approvals.filter((a) => a.status === "pending");
  const [index, setIndex] = useState(0);
  const [answers, setAnswers] = useState<Record<string, unknown>>({});
  const [otherInputs, setOtherInputs] = useState<Record<string, string>>({});
  const [reviewComment, setReviewComment] = useState("");
  const [showDiff, setShowDiff] = useState(false);
  const [diffText, setDiffText] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState(false);

  const safeIndex = pending.length > 0 ? Math.min(index, pending.length - 1) : 0;
  const active = pending[safeIndex] ?? null;

  useEffect(() => {
    if (!active) return;
    setErrorMsg(null);
    setReviewComment("");
    setShowDiff(false);
    setDiffText(null);
    if (active.payload.kind === "question") {
      const defaults: Record<string, unknown> = {};
      for (const f of active.payload.fields) {
        if (f.default_value !== undefined && f.default_value !== null) {
          defaults[f.key] = f.default_value;
        } else if (f.field_type === "multi_select") {
          defaults[f.key] = [];
        } else if (f.field_type === "confirm") {
          defaults[f.key] = true;
        } else {
          defaults[f.key] = "";
        }
      }
      setAnswers(defaults);
      setOtherInputs({});
    }
  }, [active?.approval_id]);

  if (!active) return null;

  const meta = KIND_META[active.kind] ?? { label: active.kind, tone: "info" };

  const submit = async (verdict: ApprovalVerdict) => {
    setSubmitting(true);
    setErrorMsg(null);
    try {
      await api.submitApproval(workspaceId, active.approval_id, verdict);
      await onResolved();
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setSubmitting(false);
    }
  };

  const handleToggleDiff = async () => {
    if (active.payload.kind !== "artifact_review") return;
    if (showDiff) {
      setShowDiff(false);
      return;
    }
    setShowDiff(true);
    if (diffText === null) {
      const p = active.payload;
      try {
        const txt = await api.getArtifactDiff(
          workspaceId,
          active.flow_id,
          p.artifact_key,
          p.compare_from_version ?? 0,
          p.patchset_version
        );
        setDiffText(txt || "(无文本差异)");
      } catch (e) {
        setDiffText(`加载差异失败: ${String(e)}`);
      }
    }
  };

  const renderQuestionField = (field: QuestionField) => {
    const val = answers[field.key];

    if (field.field_type === "single_select") {
      const chosen = typeof val === "string" ? val : "";
      const customVal = otherInputs[field.key] ?? "";
      return (
        <div key={field.key} className="zf-inline-q-field">
          <div className="zf-inline-q-label">
            <span>{field.label}</span>
            {field.required && <span className="zf-inline-q-req">*</span>}
          </div>
          <div className="zf-inline-options">
            {field.options.map((opt, idx) => {
              const selected = chosen === opt;
              return (
                <button
                  key={opt}
                  type="button"
                  className={`zf-inline-option-btn ${selected ? "is-selected" : ""}`}
                  onClick={() =>
                    setAnswers((prev) => ({
                      ...prev,
                      [field.key]: opt,
                    }))
                  }
                >
                  <span className="zf-inline-option-num">{idx + 1}</span>
                  <span className="zf-inline-option-text">{opt}</span>
                  {selected && <Check size={13} className="zf-inline-option-check" />}
                </button>
              );
            })}
            <div className="zf-inline-option-custom">
              <input
                type="text"
                className="zf-inline-input"
                placeholder="或输入自定义选项..."
                value={customVal}
                onChange={(e) => {
                  const v = e.target.value;
                  setOtherInputs((prev) => ({ ...prev, [field.key]: v }));
                  if (v.trim()) {
                    setAnswers((prev) => ({ ...prev, [field.key]: v }));
                  }
                }}
              />
            </div>
          </div>
        </div>
      );
    }

    if (field.field_type === "multi_select") {
      const selectedArr = Array.isArray(val) ? (val as string[]) : [];
      return (
        <div key={field.key} className="zf-inline-q-field">
          <div className="zf-inline-q-label">
            <span>{field.label}（可多选）</span>
            {field.required && <span className="zf-inline-q-req">*</span>}
          </div>
          <div className="zf-inline-options">
            {field.options.map((opt, idx) => {
              const selected = selectedArr.includes(opt);
              return (
                <button
                  key={opt}
                  type="button"
                  className={`zf-inline-option-btn ${selected ? "is-selected" : ""}`}
                  onClick={() => {
                    const next = selected
                      ? selectedArr.filter((x) => x !== opt)
                      : [...selectedArr, opt];
                    setAnswers((prev) => ({ ...prev, [field.key]: next }));
                  }}
                >
                  <span className="zf-inline-option-num">{idx + 1}</span>
                  <span className="zf-inline-option-text">{opt}</span>
                  {selected && <Check size={13} className="zf-inline-option-check" />}
                </button>
              );
            })}
          </div>
        </div>
      );
    }

    if (field.field_type === "confirm") {
      const yes = Boolean(val);
      return (
        <div key={field.key} className="zf-inline-q-field">
          <div className="zf-inline-q-label">
            <span>{field.label}</span>
          </div>
          <div className="zf-inline-confirm-row">
            <button
              type="button"
              className={`zf-inline-option-btn ${yes ? "is-selected" : ""}`}
              onClick={() => setAnswers((prev) => ({ ...prev, [field.key]: true }))}
            >
              <span className="zf-inline-option-num">1</span>
              <span className="zf-inline-option-text">是 / 确认</span>
              {yes && <Check size={13} className="zf-inline-option-check" />}
            </button>
            <button
              type="button"
              className={`zf-inline-option-btn ${!yes ? "is-selected" : ""}`}
              onClick={() => setAnswers((prev) => ({ ...prev, [field.key]: false }))}
            >
              <span className="zf-inline-option-num">2</span>
              <span className="zf-inline-option-text">否 / 取消</span>
              {!yes && <Check size={13} className="zf-inline-option-check" />}
            </button>
          </div>
        </div>
      );
    }

    return (
      <div key={field.key} className="zf-inline-q-field">
        <div className="zf-inline-q-label">
          <span>{field.label}</span>
          {field.required && <span className="zf-inline-q-req">*</span>}
        </div>
        <input
          type="text"
          className="zf-inline-input"
          placeholder="输入回答"
          value={typeof val === "string" ? val : ""}
          onChange={(e) => setAnswers((prev) => ({ ...prev, [field.key]: e.target.value }))}
        />
      </div>
    );
  };

  return (
    <div className={`zf-inline-approval-dock is-tone-${meta.tone}`} role="region" aria-label="快捷审批">
      <div
        className="zf-inline-approval-head"
        style={{ cursor: "pointer", borderBottom: collapsed ? "none" : undefined }}
        onClick={() => setCollapsed((prev) => !prev)}
      >
        <div className="zf-inline-approval-head-left">
          {active.kind === "question" ? (
            <HelpCircle size={14} strokeWidth={1.5} />
          ) : active.kind === "permission" ? (
            <ShieldAlert size={14} strokeWidth={1.5} />
          ) : active.kind === "plan_gate" ? (
            <GitBranch size={14} strokeWidth={1.5} />
          ) : (
            <FileCode2 size={14} strokeWidth={1.5} />
          )}
          <span className="zf-inline-approval-kind">{meta.label}</span>
          <code className="zf-inline-approval-node">{active.node_key}</code>
          {collapsed && (
            <span className="zf-text-xs zf-text-muted zf-truncate" style={{ maxWidth: 160 }}>
              {active.payload.title}
            </span>
          )}
        </div>

        <div className="zf-inline-approval-head-right" onClick={(e) => e.stopPropagation()}>
          {pending.length > 1 && (
            <div className="zf-inline-approval-pager">
              <button
                type="button"
                className="zf-inline-pager-btn"
                disabled={safeIndex === 0}
                onClick={() => setIndex((i) => Math.max(0, i - 1))}
                aria-label="上一项审批"
              >
                <ChevronLeft size={12} />
              </button>
              <span className="zf-tabular">
                {safeIndex + 1} / {pending.length}
              </span>
              <button
                type="button"
                className="zf-inline-pager-btn"
                disabled={safeIndex >= pending.length - 1}
                onClick={() => setIndex((i) => Math.min(pending.length - 1, i + 1))}
                aria-label="下一项审批"
              >
                <ChevronRight size={12} />
              </button>
            </div>
          )}
          <button
            type="button"
            className="zf-inline-open-center"
            onClick={onOpenApprovalCenter}
            title="打开决策收件箱"
          >
            收件箱 <ExternalLink size={11} />
          </button>
          <button
            type="button"
            className="zf-inline-pager-btn"
            aria-label={collapsed ? "展开审批面板" : "收起审批面板"}
            title={collapsed ? "展开" : "收起"}
            onClick={() => setCollapsed((prev) => !prev)}
          >
            {collapsed ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
          </button>
        </div>
      </div>

      {!collapsed && <div className="zf-inline-approval-body">
        {active.payload.kind === "question" && (
          <>
            <div className="zf-inline-approval-title">{active.payload.title}</div>
            {active.payload.prompt && (
              <div className="zf-inline-approval-desc">{active.payload.prompt}</div>
            )}
            <div className="zf-inline-q-list">
              {active.payload.fields.map(renderQuestionField)}
            </div>
            <div className="zf-inline-approval-actions">
              <button
                type="button"
                className="zf-inline-act-btn is-primary"
                disabled={submitting}
                onClick={() => void submit({ verdict: "answered", answers })}
              >
                <CheckCircle2 size={13} /> 提交回答
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-ghost"
                disabled={submitting}
                onClick={() => void submit({ verdict: "dismissed", reason: "用户跳过" })}
              >
                跳过
              </button>
            </div>
          </>
        )}

        {active.payload.kind === "permission" && (
          <>
            <div className="zf-inline-approval-title">{active.payload.title}</div>
            <div className="zf-inline-perm-meta">
              <span>操作：<code>{active.payload.action}</code></span>
              <span>资源：<code>{active.payload.resource}</code></span>
            </div>
            {active.payload.reason && (
              <div className="zf-inline-approval-desc">{active.payload.reason}</div>
            )}
            <div className="zf-inline-approval-actions">
              <button
                type="button"
                className="zf-inline-act-btn is-success"
                disabled={submitting}
                onClick={() => void submit({ verdict: "allow_once" })}
              >
                <CheckCircle2 size={13} /> 允许本次
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-secondary"
                disabled={submitting}
                onClick={() => void submit({ verdict: "allow_for_node" })}
              >
                本节点允许
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-secondary"
                disabled={submitting}
                onClick={() => void submit({ verdict: "allow_for_flow" })}
              >
                本工作流允许
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-danger"
                disabled={submitting}
                onClick={() => void submit({ verdict: "deny", reason: "人工拒绝授权" })}
              >
                <XCircle size={13} /> 拒绝
              </button>
            </div>
          </>
        )}

        {active.payload.kind === "plan_gate" && (
          <>
            <div className="zf-inline-approval-title">{active.payload.title}</div>
            {active.payload.summary && (
              <div className="zf-inline-approval-desc">{active.payload.summary}</div>
            )}
            <div className="zf-inline-plan-tasks">
              {active.payload.tasks.map((t, idx) => (
                <div key={t.id} className="zf-inline-plan-task">
                  <span className="zf-inline-option-num">{idx + 1}</span>
                  <code>{t.id}</code>
                  <span>{t.title}</span>
                  {t.depends_on.length > 0 && (
                    <span className="zf-inline-plan-deps">← {t.depends_on.join(", ")}</span>
                  )}
                </div>
              ))}
            </div>
            <input
              type="text"
              className="zf-inline-input"
              placeholder="备注（可选）"
              value={reviewComment}
              onChange={(e) => setReviewComment(e.target.value)}
            />
            <div className="zf-inline-approval-actions">
              <button
                type="button"
                className="zf-inline-act-btn is-success"
                disabled={submitting}
                onClick={() =>
                  void submit({
                    verdict: "approve",
                    summary: reviewComment.trim() || "批准展开子 DAG",
                  })
                }
              >
                <CheckCircle2 size={13} /> 批准展开
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-danger"
                disabled={submitting}
                onClick={() =>
                  void submit({
                    verdict: "request_changes",
                    summary: reviewComment.trim() || "拆分粒度需调整",
                    comments: [],
                  })
                }
              >
                <XCircle size={13} /> 打回调整
              </button>
            </div>
          </>
        )}

        {active.payload.kind === "artifact_review" && (
          <>
            <div className="zf-inline-approval-title">{active.payload.title}</div>
            <div className="zf-inline-perm-meta">
              <span>
                交付件：<code>{active.payload.artifact_key}</code> (v{active.payload.patchset_version})
              </span>
              <button
                type="button"
                className="zf-inline-diff-toggle"
                onClick={() => void handleToggleDiff()}
              >
                {showDiff ? "收起差异" : "快速预览 Diff"}
              </button>
            </div>
            {showDiff && (
              <pre className="zf-inline-diff-box">{diffText ?? "加载中..."}</pre>
            )}
            <input
              type="text"
              className="zf-inline-input"
              placeholder="评审意见（可选）"
              value={reviewComment}
              onChange={(e) => setReviewComment(e.target.value)}
            />
            <div className="zf-inline-approval-actions">
              <button
                type="button"
                className="zf-inline-act-btn is-success"
                disabled={submitting}
                onClick={() =>
                  void submit({
                    verdict: "approve",
                    summary: reviewComment.trim() || undefined,
                  })
                }
              >
                <CheckCircle2 size={13} /> 通过评审
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-danger"
                disabled={submitting}
                onClick={() =>
                  void submit({
                    verdict: "request_changes",
                    summary: reviewComment.trim() || "请根据评审意见修改后重新提交",
                    comments: [],
                  })
                }
              >
                <XCircle size={13} /> 打回修改
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-ghost"
                onClick={onOpenApprovalCenter}
              >
                行级 Gerrit 评审
              </button>
            </div>
          </>
        )}

        {active.payload.kind === "graph_patch" && (
          <>
            <div className="zf-inline-approval-title">{active.payload.title}</div>
            <div className="zf-inline-perm-meta">
              <span>
                理由：{active.payload.reason || "运行期图补丁提案"}（{active.payload.patch.ops.length} 项变更）
              </span>
            </div>
            <div className="zf-inline-approval-actions">
              <button
                type="button"
                className="zf-inline-act-btn is-success"
                disabled={submitting}
                onClick={() =>
                  void submit({
                    verdict: "approve",
                    summary: "批准并事务应用运行期图补丁",
                  })
                }
              >
                <CheckCircle2 size={13} /> 批准应用
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-danger"
                disabled={submitting}
                onClick={() =>
                  void submit({
                    verdict: "deny",
                    reason: "拒绝此运行期改图补丁",
                  })
                }
              >
                <XCircle size={13} /> 拒绝
              </button>
              <button
                type="button"
                className="zf-inline-act-btn is-ghost"
                onClick={onOpenApprovalCenter}
              >
                查看补丁详情
              </button>
            </div>
          </>
        )}

        {errorMsg && <div className="zf-inline-approval-err">{errorMsg}</div>}
      </div>}
    </div>
  );
}

import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import {
  CheckCircle2,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  ExternalLink,
  FileCode2,
  GitBranch,
  HelpCircle,
  Maximize2,
  MessageSquare,
  ShieldAlert,
  XCircle,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { useImeCompositionGuard } from "../../utils/ime";
import {
  LOCAL_HOST_ID,
  type ApprovalKind,
  type ApprovalRecord,
  type ApprovalVerdict,
  type DraftInlineComment,
  type HostId,
  type InlineCommentThread,
  type PermissionReplyDecision,
  type RuntimePermissionRequestPayload,
} from "../../types";
import {
  AskQuestionPanel,
  getQuestionDisplayTitle,
} from "../approvals/AskQuestionPanel";
import { GerritArtifactReviewer } from "../review/GerritArtifactReviewer";
import { Button, Card, Input, Modal } from "../ui";
import { MarkdownContent } from "./MarkdownContent";
import {
  makeFlowSessionKey,
  removeFlowPendingPermission,
  useFlowSession,
} from "./flowSessionStore";

interface Props {
  /** 所属主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
  workspaceId: string;
  approvals: ApprovalRecord[];
  onResolved: () => Promise<void>;
  onOpenApprovalCenter?: () => void;
  /** 可选自定义审批提交处理（用于编排助手独立审批通道等非业务工作区场景） */
  onSubmitVerdict?: (approvalId: string, verdict: ApprovalVerdict) => Promise<void>;
  /** 权限审批按钮文案范围：workflow 显示「本节点/本工作流允许」，session 仅显示「本会话允许」 */
  permissionScopeMode?: "workflow" | "session";
  /** 非工作流会话可隐藏 `_orchestrator` / `studio-copilot` 内部节点标识 */
  hideNodeBadge?: boolean;
  /** 点击子代理上浮审批卡片的「查看明细」回调 */
  onInspectSubagent?: (subagentId: string) => void;
}

const KIND_META: Record<ApprovalKind, { label: string; tone: "accent" | "warn" | "info" }> = {
  question: { label: "AI 提问", tone: "info" },
  permission: { label: "权限审批", tone: "warn" },
  plan_gate: { label: "展开计划审批", tone: "accent" },
  artifact_review: { label: "交付件评审", tone: "accent" },
  graph_patch: { label: "运行期热改图", tone: "warn" },
};

export function InlineApprovalDock({
  hostId = LOCAL_HOST_ID,
  workspaceId,
  approvals,
  onResolved,
  onOpenApprovalCenter,
  onSubmitVerdict,
  permissionScopeMode = "workflow",
  hideNodeBadge = false,
  onInspectSubagent,
}: Props) {
  const { t } = useI18n();
  const feedbackIme = useImeCompositionGuard();
  const pending = approvals.filter((a) => a.status === "pending");
  const [index, setIndex] = useState(0);
  const [reviewComment, setReviewComment] = useState("");
  const [permFeedback, setPermFeedback] = useState("");
  const [showDiff, setShowDiff] = useState(false);
  const [diffText, setDiffText] = useState<string | null>(null);
  const [submitting, setSubmitting] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState(false);
  const [reviewModalOpen, setReviewModalOpen] = useState(false);
  const [modalLoading, setModalLoading] = useState(false);
  const [modalContent, setModalContent] = useState("");
  const [modalFilePath, setModalFilePath] = useState("");
  const [modalMime, setModalMime] = useState("");
  const [modalDiff, setModalDiff] = useState("");
  const [modalFromVer, setModalFromVer] = useState(0);
  const [modalToVer, setModalToVer] = useState(1);
  const [modalThreads, setModalThreads] = useState<InlineCommentThread[]>([]);
  const [modalDrafts, setModalDrafts] = useState<DraftInlineComment[]>([]);

  const safeIndex = pending.length > 0 ? Math.min(index, pending.length - 1) : 0;
  const active = pending[safeIndex] ?? null;
  const activeSessionKey = active ? makeFlowSessionKey(hostId, active.flow_id) : "";
  const sessionSnap = useFlowSession(activeSessionKey);
  const runtimePerm: RuntimePermissionRequestPayload | null =
    active && active.kind === "permission"
      ? sessionSnap.pendingPermissions[active.approval_id] ?? null
      : null;

  useEffect(() => {
    if (!active) return;
    setErrorMsg(null);
    setReviewComment("");
    setPermFeedback("");
    setShowDiff(false);
    setDiffText(null);
    setReviewModalOpen(false);
    setModalDrafts([]);
  }, [active?.approval_id]);

  // 打开增强评审弹窗时并行加载原文、Diff 与评审线程
  const activeArtifactKey =
    active?.payload.kind === "artifact_review" ? active.payload.artifact_key : "";
  useEffect(() => {
    if (!reviewModalOpen || !active || active.payload.kind !== "artifact_review") return;
    let cancelled = false;
    const p = active.payload;
    const fv = p.compare_from_version ?? 0;
    const tv = p.patchset_version;
    setModalFromVer(fv);
    setModalToVer(tv);
    setModalLoading(true);
    const hostApi = api.forHost(hostId);
    void Promise.all([
      hostApi.getArtifactPreview(workspaceId, active.flow_id, p.artifact_key, tv).catch(() => null),
      hostApi.getArtifactDiff(workspaceId, active.flow_id, p.artifact_key, fv, tv).catch(() => ""),
      hostApi.listReviewThreads(active.flow_id, p.artifact_key).catch(() => [] as InlineCommentThread[]),
    ]).then(([preview, diff, threadList]) => {
      if (cancelled) return;
      setModalContent(preview && preview.encoding === "utf8" ? preview.content : "");
      setModalFilePath(preview?.relative_path ?? p.artifact_key);
      setModalMime(preview?.mime ?? "");
      setModalDiff(diff);
      setModalThreads(threadList);
      setModalLoading(false);
    });
    return () => {
      cancelled = true;
    };
  }, [hostId, reviewModalOpen, active?.approval_id, active?.flow_id, active?.payload.kind, workspaceId]);

  // 快捷审批条与增强评审弹窗共享同一份批注线程，提前加载未核销 Blocker 状态
  useEffect(() => {
    if (!active || active.payload.kind !== "artifact_review" || !activeArtifactKey) {
      setModalThreads([]);
      return;
    }
    let cancelled = false;
    void api
      .forHost(hostId)
      .listReviewThreads(active.flow_id, activeArtifactKey)
      .then((threadList) => {
        if (!cancelled) setModalThreads(threadList);
      })
      .catch(() => {
        if (!cancelled) setModalThreads([]);
      });
    return () => {
      cancelled = true;
    };
  }, [hostId, active?.approval_id, active?.flow_id, active?.payload.kind, activeArtifactKey]);

  const openBlockerCount = modalThreads.filter(
    (t) => t.status === "open" && t.severity === "blocker"
  ).length;

  if (!active) return null;

  const reloadModalDiff = async (fv: number, tv: number) => {
    if (!active || active.payload.kind !== "artifact_review") return;
    const key = active.payload.artifact_key;
    const prevTo = modalToVer;
    setModalFromVer(fv);
    setModalToVer(tv);
    setModalLoading(true);
    try {
      const hostApi = api.forHost(hostId);
      const [d, preview] = await Promise.all([
        hostApi.getArtifactDiff(workspaceId, active.flow_id, key, fv, tv).catch(() => ""),
        tv !== prevTo
          ? hostApi.getArtifactPreview(workspaceId, active.flow_id, key, tv).catch(() => null)
          : Promise.resolve(null),
      ]);
      setModalDiff(d);
      if (preview) {
        setModalContent(preview.encoding === "utf8" ? preview.content : "");
        setModalFilePath(preview.relative_path);
        setModalMime(preview.mime);
      }
    } finally {
      setModalLoading(false);
    }
  };

  const activeTitle =
    active.payload.kind === "question"
      ? getQuestionDisplayTitle(active.payload)
      : active.payload.title;

  const meta = KIND_META[active.kind] ?? { label: active.kind, tone: "info" };

  const submit = async (verdict: ApprovalVerdict): Promise<boolean> => {
    setSubmitting(true);
    setErrorMsg(null);
    try {
      if (onSubmitVerdict) {
        await onSubmitVerdict(active.approval_id, verdict);
      } else {
        await api.forHost(hostId).submitApproval(workspaceId, active.approval_id, verdict);
      }
      await onResolved();
      return true;
    } catch (e) {
      setErrorMsg(String(e));
      return false;
    } finally {
      setSubmitting(false);
    }
  };

  const submitRuntimePermission = async (
    decision: PermissionReplyDecision,
    feedback?: string
  ): Promise<boolean> => {
    setSubmitting(true);
    setErrorMsg(null);
    try {
      await api
        .forHost(hostId)
        .respondRuntimePermission(active.flow_id, active.approval_id, decision, feedback);
      removeFlowPendingPermission(activeSessionKey, active.approval_id);
      await onResolved();
      return true;
    } catch (e) {
      setErrorMsg(String(e));
      return false;
    } finally {
      setSubmitting(false);
    }
  };

  const permPayload = active.payload.kind === "permission" ? active.payload : null;
  const effectiveSource = permPayload?.source ?? null;
  const hasDestructiveReasonPrefix = Boolean(
    permPayload?.reason?.startsWith("[高危红线]")
  );
  const isDestructivePerm =
    active.kind === "permission" &&
    Boolean(
      runtimePerm?.is_destructive ||
        permPayload?.is_destructive ||
        hasDestructiveReasonPrefix
    );
  const allowSessionGrant = isDestructivePerm
    ? false
    : runtimePerm
      ? runtimePerm.allow_session_grant
      : permPayload?.allow_session_grant !== false;
  const permSubagentId =
    runtimePerm?.subagent_id?.trim() || permPayload?.subagent_id?.trim() || null;
  const permSubagentTitle =
    runtimePerm?.subagent_title?.trim() ||
    permPayload?.subagent_title?.trim() ||
    permSubagentId;
  const permPlanMarkdown =
    runtimePerm?.plan_markdown?.trim() || permPayload?.plan_markdown?.trim() || null;
  const useRuntimePermissionRpc =
    Boolean(runtimePerm) ||
    effectiveSource === "runtime_native" ||
    effectiveSource === "hook_pre_tool";
  const trimmedPermFeedback = permFeedback.trim();
  const hasPermFeedback = trimmedPermFeedback.length > 0;
  const dockToneClass = isDestructivePerm ? "is-tone-err" : `is-tone-${meta.tone}`;

  const submitPermDeny = () => {
    if (useRuntimePermissionRpc) {
      void submitRuntimePermission("deny", hasPermFeedback ? trimmedPermFeedback : undefined);
      return;
    }
    void submit({
      verdict: "deny",
      reason: hasPermFeedback ? trimmedPermFeedback : "人工拒绝授权",
    });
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
        const txt = await api.forHost(hostId).getArtifactDiff(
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

  return (
    <div className="zf-inline-approval-shell">
      <Card
        variant="elevated"
        padding="none"
        radius="lg"
        className={`zf-inline-approval-dock ${dockToneClass}${
          collapsed ? " is-collapsed" : ""
        }`}
        role="region"
        aria-label="快捷审批"
      >
        <div
          className="zf-inline-approval-head"
          style={{ cursor: "pointer", borderBottom: collapsed ? "none" : undefined }}
          onClick={() => setCollapsed((prev) => !prev)}
        >
          <div className="zf-inline-approval-head-left">
            {active.kind === "question" ? (
              <HelpCircle size={13} strokeWidth={1.5} />
            ) : active.kind === "permission" ? (
              <ShieldAlert size={13} strokeWidth={1.5} />
            ) : active.kind === "plan_gate" ? (
              <GitBranch size={13} strokeWidth={1.5} />
            ) : (
              <FileCode2 size={13} strokeWidth={1.5} />
            )}
            <span className="zf-inline-approval-kind">{meta.label}</span>
            {isDestructivePerm && (
              <span className="zf-inline-perm-tag is-danger">
                {t("permission.destructiveTag")}
              </span>
            )}
            {!hideNodeBadge && (
              <code className="zf-inline-approval-node">{active.node_key}</code>
            )}
            {collapsed && (
              <span className="zf-inline-approval-collapsed-title zf-truncate">
                {activeTitle}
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
                  title="上一项审批"
                >
                  <ChevronLeft size={12} />
                </button>
                <span className="zf-tabular">
                  {safeIndex + 1}/{pending.length}
                </span>
                <button
                  type="button"
                  className="zf-inline-pager-btn"
                  disabled={safeIndex >= pending.length - 1}
                  onClick={() => setIndex((i) => Math.min(pending.length - 1, i + 1))}
                  aria-label="下一项审批"
                  title="下一项审批"
                >
                  <ChevronRight size={12} />
                </button>
              </div>
            )}
            {onOpenApprovalCenter && (
              <button
                type="button"
                className="zf-inline-pager-btn"
                onClick={onOpenApprovalCenter}
                title="打开收件箱"
                aria-label="打开收件箱"
              >
                <ExternalLink size={12} />
              </button>
            )}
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
          <AskQuestionPanel
            approvalId={active.approval_id}
            payload={active.payload}
            compact
            submitting={submitting}
            onSubmit={async (ans, notes) => {
              await submit({
                verdict: "answered",
                answers: ans,
                ...(notes && Object.keys(notes).length > 0 ? { notes } : {}),
              });
            }}
            onDismiss={async () => {
              await submit({ verdict: "dismissed", reason: "用户跳过" });
            }}
          />
        )}

        {active.payload.kind === "permission" && (
          <>
            {permSubagentId && (
              <div className="zf-inline-perm-subagent-row">
                <span
                  className="zf-inline-perm-subagent-label"
                  title={permSubagentTitle ?? permSubagentId}
                >
                  {t("permission.fromSubagent", { title: permSubagentTitle ?? permSubagentId })}
                </span>
                {onInspectSubagent && (
                  <button
                    type="button"
                    className="zf-inline-subagent-btn"
                    onClick={() => onInspectSubagent(permSubagentId)}
                  >
                    {t("subagent.openDetails")}
                  </button>
                )}
              </div>
            )}
            <div className="zf-inline-approval-title">{active.payload.title}</div>
            <div className="zf-inline-perm-meta">
              <span>操作：<code>{active.payload.action}</code></span>
              <span>资源：<code>{active.payload.resource}</code></span>
            </div>
            {permPlanMarkdown && (
              <div className="zf-inline-perm-plan">
                <MarkdownContent content={permPlanMarkdown} compact variant="document" />
              </div>
            )}
            {active.payload.reason && (
              <div className="zf-inline-approval-desc">{active.payload.reason}</div>
            )}
            <input
              type="text"
              className="zf-inline-input"
              placeholder={t("permission.feedbackPlaceholder")}
              value={permFeedback}
              onChange={(e) => setPermFeedback(e.target.value)}
              onCompositionStart={feedbackIme.onCompositionStart}
              onCompositionEnd={feedbackIme.onCompositionEnd}
              onKeyDown={(e) => {
                if (feedbackIme.isImeEvent(e)) return;
                if (e.key === "Enter" && !e.shiftKey && hasPermFeedback && !submitting) {
                  e.preventDefault();
                  submitPermDeny();
                }
              }}
            />
            <div className="zf-inline-approval-actions">
              <button
                type="button"
                className="zf-inline-act-btn is-success"
                disabled={submitting}
                onClick={() => {
                  if (useRuntimePermissionRpc) {
                    void submitRuntimePermission("allow_once");
                  } else {
                    void submit({ verdict: "allow_once" });
                  }
                }}
              >
                <CheckCircle2 size={13} strokeWidth={1.5} aria-hidden="true" />{" "}
                {t("permission.allowOnce")}
              </button>
              {allowSessionGrant &&
                (useRuntimePermissionRpc ? (
                  <button
                    type="button"
                    className="zf-inline-act-btn is-secondary"
                    disabled={submitting}
                    onClick={() => void submitRuntimePermission("allow_session")}
                  >
                    {t("permission.allowSession")}
                  </button>
                ) : permissionScopeMode === "workflow" ? (
                  <>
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
                  </>
                ) : (
                  <button
                    type="button"
                    className="zf-inline-act-btn is-secondary"
                    disabled={submitting}
                    onClick={() => void submit({ verdict: "allow_for_flow" })}
                  >
                    {t("permission.allowSession")}
                  </button>
                ))}
              <button
                type="button"
                className={`zf-inline-act-btn ${hasPermFeedback ? "is-feedback" : "is-danger"}`}
                disabled={submitting}
                onClick={submitPermDeny}
              >
                <XCircle size={13} strokeWidth={1.5} aria-hidden="true" />{" "}
                {hasPermFeedback ? t("permission.sendFeedback") : t("permission.deny")}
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
            {openBlockerCount > 0 && (
              <div
                className="zf-tabular"
                style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-warn)" }}
              >
                尚有 {openBlockerCount} 条未核销 Blocker 批注
              </div>
            )}
            <div className="zf-inline-approval-actions">
              <button
                type="button"
                className="zf-inline-act-btn is-success"
                disabled={submitting}
                onClick={() =>
                  void submit({
                    verdict: "approve",
                    summary: reviewComment.trim() || undefined,
                    resolve_open_blockers: openBlockerCount > 0,
                  })
                }
              >
                <CheckCircle2 size={13} />{" "}
                {openBlockerCount > 0
                  ? `通过并核销 ${openBlockerCount} 条 Blocker`
                  : "通过评审"}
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
                className="zf-inline-act-btn is-secondary"
                onClick={() => setReviewModalOpen(true)}
              >
                <Maximize2 size={13} /> 增强评审弹窗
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
              {onOpenApprovalCenter && (
                <button
                  type="button"
                  className="zf-inline-act-btn is-ghost"
                  onClick={onOpenApprovalCenter}
                >
                  查看补丁详情
                </button>
              )}
            </div>
          </>
        )}

        {errorMsg && <div className="zf-inline-approval-err">{errorMsg}</div>}
      </div>}

      {reviewModalOpen &&
        active.payload.kind === "artifact_review" &&
        createPortal(
          <Modal
            open
            size="xl"
            onClose={() => setReviewModalOpen(false)}
            title={active.payload.title}
            subtitle={`交付件 ${active.payload.artifact_key} · v${active.payload.patchset_version}`}
            footer={
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                  width: "100%",
                }}
              >
                <Input
                  placeholder="评审总结意见（可选，提交后将固化至人工审核交付件）"
                  value={reviewComment}
                  onChange={(e) => setReviewComment(e.target.value)}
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
                  <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                    {modalDrafts.length > 0
                      ? `待随本次提交的草稿批注 ${modalDrafts.length} 条`
                      : "可在原文块/行号处直接添加批注或回复已有线程"}
                    {openBlockerCount > 0 && (
                      <span
                        className="zf-tabular"
                        style={{ color: "var(--zf-warn)", marginLeft: 8 }}
                      >
                        · 尚有 {openBlockerCount} 条未核销 Blocker 批注
                      </span>
                    )}
                  </span>
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                    <Button
                      variant="secondary"
                      size="sm"
                      disabled={submitting}
                      onClick={async () => {
                        const ok = await submit({
                          verdict: "comment",
                          summary: reviewComment.trim() || "评审备注",
                          comments: modalDrafts,
                        });
                        if (ok) setReviewModalOpen(false);
                      }}
                    >
                      <MessageSquare size={13} strokeWidth={1.5} /> 仅评论
                      {modalDrafts.length > 0 ? ` (${modalDrafts.length})` : ""}
                    </Button>
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={submitting}
                      onClick={async () => {
                        const ok = await submit({
                          verdict: "request_changes",
                          summary: reviewComment.trim() || "请按行级批注修改后重提交",
                          comments: modalDrafts,
                        });
                        if (ok) setReviewModalOpen(false);
                      }}
                    >
                      <XCircle size={13} strokeWidth={1.5} /> 要求修改
                      {modalDrafts.length > 0 ? ` (${modalDrafts.length})` : ""}
                    </Button>
                    <Button
                      variant="success"
                      size="sm"
                      disabled={submitting}
                      onClick={async () => {
                        const ok = await submit({
                          verdict: "approve",
                          summary: reviewComment.trim() || undefined,
                          resolve_open_blockers: openBlockerCount > 0,
                        });
                        if (ok) setReviewModalOpen(false);
                      }}
                    >
                      <CheckCircle2 size={13} strokeWidth={1.5} />{" "}
                      {openBlockerCount > 0
                        ? `通过并核销 ${openBlockerCount} 条 Blocker`
                        : "通过评审"}
                    </Button>
                  </div>
                </div>
              </div>
            }
          >
            <GerritArtifactReviewer
              artifactKey={active.payload.artifact_key}
              artifactType={active.payload.artifact_type}
              filePath={modalFilePath || active.payload.artifact_key}
              mime={modalMime || undefined}
              content={modalContent}
              diffText={modalDiff}
              loading={modalLoading}
              latestVersion={active.payload.patchset_version}
              fromVersion={modalFromVer}
              toVersion={modalToVer}
              onChangeCompareVersions={(fv, tv) => void reloadModalDiff(fv, tv)}
              threads={modalThreads}
              drafts={modalDrafts}
              annotatable
              onAddDraft={(draft) => setModalDrafts((prev) => [...prev, draft])}
              onRemoveDraft={(idx) =>
                setModalDrafts((prev) => prev.filter((_, i) => i !== idx))
              }
              onEditDraft={(idx, next) =>
                setModalDrafts((prev) => prev.map((d, i) => (i === idx ? next : d)))
              }
              onResolveThread={async (threadId) => {
                if (active.payload.kind !== "artifact_review") return;
                const hostApi = api.forHost(hostId);
                await hostApi.resolveReviewThread(workspaceId, active.flow_id, threadId);
                const updated = await hostApi.listReviewThreads(
                  active.flow_id,
                  active.payload.artifact_key
                );
                setModalThreads(updated);
              }}
              onReopenThread={async (threadId) => {
                if (active.payload.kind !== "artifact_review") return;
                const hostApi = api.forHost(hostId);
                await hostApi.reopenReviewThread(workspaceId, active.flow_id, threadId);
                const updated = await hostApi.listReviewThreads(
                  active.flow_id,
                  active.payload.artifact_key
                );
                setModalThreads(updated);
              }}
              onReplyThread={async (threadId, body) => {
                if (active.payload.kind !== "artifact_review") return;
                const hostApi = api.forHost(hostId);
                await hostApi.replyReviewThread(workspaceId, active.flow_id, threadId, body);
                const updated = await hostApi.listReviewThreads(
                  active.flow_id,
                  active.payload.artifact_key
                );
                setModalThreads(updated);
              }}
            />
          </Modal>,
          document.body
        )}
      </Card>
    </div>
  );
}

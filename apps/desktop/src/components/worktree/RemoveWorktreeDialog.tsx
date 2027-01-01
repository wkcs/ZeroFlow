import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  Check,
  CheckCircle2,
  Copy,
  GitBranch,
  GitMerge,
  RefreshCw,
  ShieldAlert,
  Terminal,
  Trash2,
} from "lucide-react";
import { api } from "../../api";
import type {
  WorktreeBranchAction,
  WorktreeInspection,
  WorktreeRemoveResult,
} from "../../types";
import {
  Badge,
  Button,
  Card,
  Checkbox,
  Modal,
  NoticeBanner,
  toast,
} from "../ui";

export interface RemoveWorktreeTarget {
  workspaceId: string;
  worktreePath: string;
  branch?: string;
  title?: string;
  description?: string;
  /** 若由某个会话触发移除，可传入该会话 ID，以便区分“其他仍在占用该目录的会话” */
  excludeFlowId?: string;
}

export interface RemoveWorktreeDialogProps {
  open: boolean;
  target: RemoveWorktreeTarget | null;
  onClose: () => void;
  onRemoved?: (result: WorktreeRemoveResult) => void;
}

async function copyTextToClipboard(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/**
 * Worktree 删除前安全体检弹窗（全站共享）：
 * - 打开时自动拉取 `inspect_worktree` 体检结果（未提交文件、未合并/未推送提交、活跃终端、其他绑定会话）
 * - 按风险分级展示明确操作按钮，绝不静默丢弃改动或未合并分支
 * - 强删未合并分支返回 `recover_command` 时，提供恢复快照回执视图与一键复制
 */
export function RemoveWorktreeDialog({
  open,
  target,
  onClose,
  onRemoved,
}: RemoveWorktreeDialogProps) {
  const [loading, setLoading] = useState(false);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [inspection, setInspection] = useState<WorktreeInspection | null>(null);
  const [confirmUnbindOthers, setConfirmUnbindOthers] = useState(false);
  const [submittingAction, setSubmittingAction] = useState<WorktreeBranchAction | null>(null);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [removedReceipt, setRemovedReceipt] = useState<WorktreeRemoveResult | null>(null);
  const [copiedPath, setCopiedPath] = useState(false);
  const [copiedRecover, setCopiedRecover] = useState(false);

  const loadInspection = useCallback(async () => {
    if (!target) return;
    setLoading(true);
    setLoadError(null);
    setSubmitError(null);
    try {
      const result = await api.inspectWorktree(target.workspaceId, target.worktreePath);
      setInspection(result);
    } catch (e) {
      setInspection(null);
      setLoadError(e instanceof Error ? e.message : String(e));
    } finally {
      setLoading(false);
    }
  }, [target]);

  useEffect(() => {
    if (!open || !target) {
      setInspection(null);
      setLoadError(null);
      setSubmitError(null);
      setConfirmUnbindOthers(false);
      setSubmittingAction(null);
      setRemovedReceipt(null);
      setCopiedPath(false);
      setCopiedRecover(false);
      return;
    }
    setConfirmUnbindOthers(false);
    setRemovedReceipt(null);
    setSubmitError(null);
    void loadInspection();
  }, [open, target, loadInspection]);

  const otherBoundSessions = useMemo(() => {
    if (!inspection) return [];
    const exclude = target?.excludeFlowId;
    return inspection.bound_sessions.filter((s) => !exclude || s.flow_id !== exclude);
  }, [inspection, target?.excludeFlowId]);

  const hasRisk = useMemo(() => {
    if (!inspection) return false;
    return (
      inspection.at_stake ||
      inspection.uncommitted_count > 0 ||
      (inspection.ahead_commits > 0 && !inspection.merged_into_base) ||
      inspection.has_conflict
    );
  }, [inspection]);

  const needsForceDir = Boolean(
    inspection && (inspection.uncommitted_count > 0 || inspection.has_conflict)
  );
  const needsUnbindAck = otherBoundSessions.length > 0 && !confirmUnbindOthers;
  const busy = submittingAction !== null;

  const handleCopyPath = useCallback(async () => {
    const pathText = inspection?.path ?? target?.worktreePath ?? "";
    if (!pathText) return;
    const ok = await copyTextToClipboard(pathText);
    if (ok) {
      setCopiedPath(true);
      toast.ok("已复制工作树路径", 2000);
      window.setTimeout(() => setCopiedPath(false), 1600);
    } else {
      toast.err("复制失败，请手动选中复制", 2500);
    }
  }, [inspection?.path, target?.worktreePath]);

  const handleCopyRecover = useCallback(async () => {
    const cmd = removedReceipt?.recover_command;
    if (!cmd) return;
    const ok = await copyTextToClipboard(cmd);
    if (ok) {
      setCopiedRecover(true);
      toast.ok("已复制分支恢复命令", 2500);
      window.setTimeout(() => setCopiedRecover(false), 1800);
    } else {
      toast.err("复制失败，请手动复制恢复命令", 2500);
    }
  }, [removedReceipt?.recover_command]);

  const handleExecuteRemove = useCallback(
    async (branchAction: WorktreeBranchAction, forceRemoveDir: boolean) => {
      if (!target || busy || needsUnbindAck) return;
      setSubmittingAction(branchAction);
      setSubmitError(null);
      try {
        const res = await api.removeWorktreeSafe(
          target.workspaceId,
          target.worktreePath,
          branchAction,
          forceRemoveDir
        );
        onRemoved?.(res);
        if (res.recover_command) {
          // 存在未合并强删恢复快照时：同时弹出长时提示与回执页，便于一键复制恢复命令
          toast.info(`已保存恢复快照，可执行恢复命令：${res.recover_command}`, 6000);
          setRemovedReceipt(res);
        } else {
          toast.ok(res.message || "已安全移除工作树", 2600);
          onClose();
        }
      } catch (e) {
        const msg = e instanceof Error ? e.message : String(e);
        setSubmitError(msg);
        toast.err(`移除工作树失败：${msg}`, 3500);
      } finally {
        setSubmittingAction(null);
      }
    },
    [target, busy, needsUnbindAck, onRemoved, onClose]
  );

  const modalTitle = removedReceipt
    ? "工作树已移除（已保留恢复快照）"
    : target?.title || "安全移除 Worktree";

  const modalSubtitle = removedReceipt
    ? "未合并分支已在删除前写入 30 天保护引用，可随时一键找回"
    : target?.description || "移除前已自动检测本地改动、未合并提交与占用会话";

  const renderFooter = () => {
    if (removedReceipt) {
      return (
        <div
          className="zf-wt-dialog-footer"
          style={{ display: "flex", alignItems: "center", justifyContent: "flex-end", gap: 8, width: "100%" }}
        >
          {removedReceipt.recover_command && (
            <Button variant="secondary" size="sm" onClick={() => void handleCopyRecover()}>
              {copiedRecover ? <Check size={13} strokeWidth={1.75} /> : <Copy size={13} strokeWidth={1.5} />}
              {copiedRecover ? "已复制恢复命令" : "一键复制恢复命令"}
            </Button>
          )}
          <Button variant="primary" size="sm" onClick={onClose}>
            完成
          </Button>
        </div>
      );
    }

    if (loading || !inspection || inspection.is_main) {
      return (
        <div
          className="zf-wt-dialog-footer"
          style={{ display: "flex", alignItems: "center", justifyContent: "flex-end", gap: 8, width: "100%" }}
        >
          {loadError && (
            <Button variant="secondary" size="sm" onClick={() => void loadInspection()}>
              <RefreshCw size={13} strokeWidth={1.5} /> 重新体检
            </Button>
          )}
          <Button variant="secondary" size="sm" onClick={onClose}>
            关闭
          </Button>
        </div>
      );
    }

    // 分支已不存在时仅需清理目录/登记记录
    if (!inspection.branch_exists) {
      return (
        <div
          className="zf-wt-dialog-footer"
          style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap", width: "100%" }}
        >
          <Button variant="secondary" size="sm" disabled={busy} autoFocus={hasRisk} onClick={onClose}>
            {hasRisk ? "保留工作树" : "取消"}
          </Button>
          <Button
            variant={hasRisk ? "danger" : "primary"}
            size="sm"
            loading={submittingAction === "keep"}
            disabled={busy || needsUnbindAck}
            onClick={() => void handleExecuteRemove("keep", needsForceDir)}
          >
            <Trash2 size={13} strokeWidth={1.5} />
            {needsForceDir ? "强制移除目录" : "移除工作树目录"}
          </Button>
        </div>
      );
    }

    // 有风险情形：默认焦点落在「保留工作树」，避免误删未提交改动或未合并提交
    if (hasRisk) {
      return (
        <div
          className="zf-wt-dialog-footer"
          style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap", width: "100%" }}
        >
          <Button variant="secondary" size="sm" disabled={busy} autoFocus onClick={onClose}>
            保留工作树
          </Button>
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <Button
              variant="outline"
              size="sm"
              loading={submittingAction === "keep"}
              disabled={busy || needsUnbindAck}
              onClick={() => void handleExecuteRemove("keep", needsForceDir)}
            >
              仅移除目录（保留分支）
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={submittingAction === "force_delete"}
              disabled={busy || needsUnbindAck}
              onClick={() => void handleExecuteRemove("force_delete", true)}
            >
              <Trash2 size={13} strokeWidth={1.5} />
              强制移除并删除分支（保留恢复快照）
            </Button>
          </div>
        </div>
      );
    }

    // 无风险且已合并：主推「移除目录并删除分支」+ 次选「仅移除目录（保留分支）」
    if (inspection.merged_into_base) {
      return (
        <div
          className="zf-wt-dialog-footer"
          style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap", width: "100%" }}
        >
          <Button variant="ghost" size="sm" disabled={busy} onClick={onClose}>
            取消
          </Button>
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <Button
              variant="secondary"
              size="sm"
              loading={submittingAction === "keep"}
              disabled={busy || needsUnbindAck}
              onClick={() => void handleExecuteRemove("keep", false)}
            >
              仅移除目录（保留分支）
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={submittingAction === "delete_if_merged"}
              disabled={busy || needsUnbindAck}
              onClick={() => void handleExecuteRemove("delete_if_merged", false)}
            >
              <Trash2 size={13} strokeWidth={1.5} />
              移除目录并删除分支
            </Button>
          </div>
        </div>
      );
    }

    // 干净工作区但尚未合入基线：默认推荐保留分支，提供显式强制删分支（含快照保护）
    return (
      <div
        className="zf-wt-dialog-footer"
        style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap", width: "100%" }}
      >
        <Button variant="ghost" size="sm" disabled={busy} onClick={onClose}>
          取消
        </Button>
        <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          <Button
            variant="danger"
            size="sm"
            loading={submittingAction === "force_delete"}
            disabled={busy || needsUnbindAck}
            onClick={() => void handleExecuteRemove("force_delete", false)}
          >
            强制移除并删除分支（保留恢复快照）
          </Button>
          <Button
            variant="primary"
            size="sm"
            loading={submittingAction === "keep"}
            disabled={busy || needsUnbindAck}
            onClick={() => void handleExecuteRemove("keep", false)}
          >
            仅移除目录（保留分支）
          </Button>
        </div>
      </div>
    );
  };

  return (
    <Modal
      open={open && Boolean(target)}
      onClose={busy ? () => {} : onClose}
      title={modalTitle}
      subtitle={modalSubtitle}
      size="md"
      footer={renderFooter()}
    >
      <div
        className="zf-wt-remove-dialog"
        style={{ display: "flex", flexDirection: "column", gap: 12 }}
      >
        {/* 阶段 A：删除后恢复快照回执视图 */}
        {removedReceipt && (
          <>
            <NoticeBanner
              tone="ok"
              icon={<CheckCircle2 size={15} strokeWidth={1.5} />}
            >
              {removedReceipt.message}
            </NoticeBanner>
            <Card variant="well" padding="sm" className="zf-wt-recover-box">
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                {removedReceipt.saved_ref && (
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      fontSize: "var(--zf-text-xs)",
                    }}
                  >
                    <span className="zf-text-muted">保护引用</span>
                    <code className="zf-inline-code">{removedReceipt.saved_ref}</code>
                  </div>
                )}
                {removedReceipt.recover_command && (
                  <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                      }}
                    >
                      <span className="zf-text-xs zf-text-muted">分支恢复命令</span>
                      <Button
                        variant="ghost"
                        size="xs"
                        onClick={() => void handleCopyRecover()}
                      >
                        {copiedRecover ? (
                          <Check size={12} strokeWidth={1.75} />
                        ) : (
                          <Copy size={12} strokeWidth={1.5} />
                        )}
                        {copiedRecover ? "已复制" : "复制"}
                      </Button>
                    </div>
                    <pre className="zf-ops-dirty-pre" style={{ margin: 0 }}>
                      {removedReceipt.recover_command}
                    </pre>
                  </div>
                )}
              </div>
            </Card>
          </>
        )}

        {/* 阶段 B：加载骨架态 */}
        {!removedReceipt && loading && (
          <div
            className="zf-wt-skeleton-stack"
            style={{ display: "flex", flexDirection: "column", gap: 10, padding: "4px 0" }}
            aria-busy="true"
          >
            <div
              className="zf-wt-skeleton"
              style={{
                height: 52,
                borderRadius: "var(--zf-radius-md)",
                backgroundColor: "var(--zf-bg-well)",
              }}
            />
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
                gap: 8,
              }}
            >
              {[0, 1, 2].map((idx) => (
                <div
                  key={idx}
                  className="zf-wt-skeleton"
                  style={{
                    height: 56,
                    borderRadius: "var(--zf-radius-md)",
                    backgroundColor: "var(--zf-bg-well)",
                  }}
                />
              ))}
            </div>
            <div className="zf-text-xs zf-text-muted">正在检测工作树改动、提交与关联会话…</div>
          </div>
        )}

        {/* 阶段 C：体检失败 */}
        {!removedReceipt && !loading && loadError && (
          <NoticeBanner
            tone="err"
            icon={<AlertTriangle size={15} strokeWidth={1.5} />}
          >
            无法完成工作树体检：{loadError}
          </NoticeBanner>
        )}

        {/* 阶段 D：完整体检报告 */}
        {!removedReceipt && !loading && inspection && (
          <>
            {/* 主工作区保护拦截 */}
            {inspection.is_main && (
              <NoticeBanner
                tone="warn"
                icon={<ShieldAlert size={15} strokeWidth={1.5} />}
              >
                当前目标为项目主工作区，不可通过工作树移除流程删除。
              </NoticeBanner>
            )}

            {/* 身份信息卡片 */}
            <Card variant="well" padding="sm" className="zf-wt-inspect-summary">
              <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    flexWrap: "wrap",
                  }}
                >
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0, flexWrap: "wrap" }}>
                    <GitBranch size={14} strokeWidth={1.5} className="zf-text-muted" />
                    <strong className="zf-mono" style={{ fontSize: "var(--zf-text-sm)" }}>
                      {inspection.branch || target?.branch || "(detached HEAD)"}
                    </strong>
                    <Badge variant={inspection.is_zeroflow ? "accent" : "neutral"}>
                      {inspection.is_main
                        ? "主工作区"
                        : inspection.is_zeroflow
                        ? "ZeroFlow 托管"
                        : "外部工作树"}
                    </Badge>
                    {!inspection.exists && <Badge variant="warn">目录已缺失</Badge>}
                  </div>
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span className="zf-text-2xs zf-text-muted">基准</span>
                    <code className="zf-inline-code">{inspection.base_branch || "main"}</code>
                    {inspection.head_oid && (
                      <code className="zf-inline-code zf-tabular">
                        {inspection.head_oid.slice(0, 8)}
                      </code>
                    )}
                  </div>
                </div>

                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                  }}
                >
                  <span
                    className="zf-mono zf-text-2xs zf-text-muted"
                    style={{ wordBreak: "break-all", minWidth: 0 }}
                    title={inspection.path}
                  >
                    {inspection.path}
                  </span>
                  <Button
                    variant="ghost"
                    size="icon"
                    title="复制工作树路径"
                    aria-label="复制工作树路径"
                    onClick={() => void handleCopyPath()}
                  >
                    {copiedPath ? (
                      <Check size={13} strokeWidth={1.75} />
                    ) : (
                      <Copy size={13} strokeWidth={1.5} />
                    )}
                  </Button>
                </div>
              </div>
            </Card>

            {/* 关键健康指标 3 列静谧槽 */}
            <div
              className="zf-wt-inspect-metrics"
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
                gap: 8,
              }}
            >
              <Card
                variant="well"
                padding="xs"
                tone={inspection.uncommitted_count > 0 || inspection.has_conflict ? "warn" : "neutral"}
              >
                <div className="zf-text-2xs zf-text-muted">本地未提交</div>
                <div
                  className="zf-tabular"
                  style={{
                    fontSize: "var(--zf-text-md)",
                    fontWeight: 600,
                    marginTop: 2,
                    color:
                      inspection.uncommitted_count > 0 || inspection.has_conflict
                        ? "var(--zf-warn-fg)"
                        : "var(--zf-text-primary)",
                  }}
                >
                  {inspection.uncommitted_count} 项
                </div>
                <div className="zf-text-2xs zf-text-muted">
                  {inspection.has_conflict
                    ? "存在未解决合并冲突"
                    : inspection.uncommitted_count > 0
                    ? "强制移除将丢弃改动"
                    : "工作区干净"}
                </div>
              </Card>

              <Card
                variant="well"
                padding="xs"
                tone={
                  !inspection.merged_into_base && inspection.ahead_commits > 0 ? "warn" : "neutral"
                }
              >
                <div className="zf-text-2xs zf-text-muted">相对基准分支</div>
                <div
                  className="zf-tabular"
                  style={{
                    fontSize: "var(--zf-text-md)",
                    fontWeight: 600,
                    marginTop: 2,
                    color:
                      !inspection.merged_into_base && inspection.ahead_commits > 0
                        ? "var(--zf-warn-fg)"
                        : "var(--zf-text-primary)",
                  }}
                >
                  {inspection.merged_into_base
                    ? "已合并"
                    : `+${inspection.ahead_commits} 提交`}
                </div>
                <div className="zf-text-2xs zf-text-muted zf-tabular">
                  {inspection.unpushed_commits > 0
                    ? `未推送 ${inspection.unpushed_commits} 个提交`
                    : inspection.merged_into_base
                    ? `已并入 ${inspection.base_branch}`
                    : "尚未合并到基线"}
                </div>
              </Card>

              <Card variant="well" padding="xs">
                <div className="zf-text-2xs zf-text-muted">活跃终端</div>
                <div
                  className="zf-tabular"
                  style={{
                    fontSize: "var(--zf-text-md)",
                    fontWeight: 600,
                    marginTop: 2,
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 4,
                  }}
                >
                  <Terminal size={13} strokeWidth={1.5} className="zf-text-muted" />
                  {inspection.open_terminals_count}
                </div>
                <div className="zf-text-2xs zf-text-muted">
                  {inspection.open_terminals_count > 0
                    ? "移除前将自动关闭"
                    : "无终端占用"}
                </div>
              </Card>
            </div>

            {/* 未提交文件状态预览 */}
            {inspection.uncommitted_preview.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                <div className="zf-text-2xs zf-text-muted">
                  未提交改动预览（显示前 {inspection.uncommitted_preview.length} 条）
                </div>
                <pre className="zf-ops-dirty-pre zf-wt-dirty-preview" style={{ margin: 0 }}>
                  {inspection.uncommitted_preview.join("\n")}
                </pre>
              </div>
            )}

            {/* 风险提示条 */}
            {hasRisk && !inspection.is_main && (
              <NoticeBanner
                tone="warn"
                icon={<AlertTriangle size={15} strokeWidth={1.5} />}
              >
                该工作树包含
                {inspection.uncommitted_count > 0 ? ` ${inspection.uncommitted_count} 处未提交改动` : ""}
                {inspection.uncommitted_count > 0 && !inspection.merged_into_base && inspection.ahead_commits > 0
                  ? "及"
                  : ""}
                {!inspection.merged_into_base && inspection.ahead_commits > 0
                  ? ` ${inspection.ahead_commits} 个未合并提交`
                  : ""}
                {inspection.has_conflict ? "与合并冲突" : ""}
                。选择「仅移除目录」会完整保留本地分支；若选择「强制移除并删除分支」，系统会先写入 30 天保护引用并返回恢复命令。
              </NoticeBanner>
            )}

            {/* 干净可清理提示 */}
            {!hasRisk && inspection.merged_into_base && !inspection.is_main && (
              <NoticeBanner
                tone="neutral"
                icon={<GitMerge size={15} strokeWidth={1.5} />}
              >
                该分支已合并至 {inspection.base_branch} 且工作区干净，可安全移除目录并清理本地分支。
              </NoticeBanner>
            )}

            {/* 其他仍在共用此工作树的会话警示 */}
            {otherBoundSessions.length > 0 && !inspection.is_main && (
              <Card variant="outline" tone="warn" padding="sm" className="zf-wt-bound-warning">
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 6,
                      fontSize: "var(--zf-text-xs)",
                      fontWeight: 500,
                      color: "var(--zf-warn-fg)",
                    }}
                  >
                    <AlertTriangle size={14} strokeWidth={1.5} />
                    <span>
                      另有 <span className="zf-tabular">{otherBoundSessions.length}</span> 个会话正在绑定此工作树
                    </span>
                  </div>

                  <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                    {otherBoundSessions.map((sess) => (
                      <div
                        key={sess.flow_id}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          fontSize: "var(--zf-text-xs)",
                          padding: "4px 8px",
                          borderRadius: "var(--zf-radius-xs)",
                          backgroundColor: "var(--zf-bg-well)",
                        }}
                      >
                        <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {sess.title}
                        </span>
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                          {sess.is_running && <Badge variant="info" dot>运行中</Badge>}
                          <code className="zf-inline-code">{sess.flow_id}</code>
                        </div>
                      </div>
                    ))}
                  </div>

                  <Checkbox
                    checked={confirmUnbindOthers}
                    onChange={setConfirmUnbindOthers}
                    label="我已知晓移除后会解除上述会话的工作树绑定（对话与流记录会保留）"
                  />
                </div>
              </Card>
            )}

            {/* 提交错误回显 */}
            {submitError && (
              <NoticeBanner tone="err" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
                {submitError}
              </NoticeBanner>
            )}
          </>
        )}
      </div>
    </Modal>
  );
}

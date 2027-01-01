import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  Check,
  ChevronDown,
  ChevronUp,
  Copy,
  FolderOpen,
  GitBranch,
  GitMerge,
  Loader2,
  RefreshCw,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../../api";
import type {
  FlowRecord,
  WorktreeInspection,
  WorktreeSetupState,
} from "../../types";
import { Badge, Button, NoticeBanner, Popover, toast } from "../ui";
import { RemoveWorktreeDialog } from "./RemoveWorktreeDialog";

export interface WorktreeSessionBadgeProps {
  workspaceId: string;
  flow: FlowRecord;
  /** 合入或移除工作树后触发，便于外层刷新会话详情 */
  onWorktreeChanged?: () => void;
  /** 若外层接管删除确认弹窗可传入；留空则组件内置托管 RemoveWorktreeDialog */
  onRequestRemove?: () => void;
}

export interface WorktreeSessionBannerProps {
  workspaceId: string;
  flow: FlowRecord;
  /** 重建、切回主目录或 Setup 完成后回调 */
  onFlowUpdated?: (updated: FlowRecord) => void;
}

/** 缩短分支显示名（完整分支通过 title 查看） */
function shortenBranchLabel(branch: string, maxLen = 28): string {
  if (branch.length <= maxLen) return branch;
  return `${branch.slice(0, maxLen - 1)}…`;
}

/**
 * 会话头部 Worktree 芯片（放置于 <SheetHeader> 标题旁）：
 * - 沉静低对比展示当前绑定的独立 Worktree 分支
 * - 点击打开 Popover，展示基准对比、路径（复制 / 在系统文件管理器打开）、未提交数、合入基准与安全移除
 */
export function WorktreeSessionBadge({
  workspaceId,
  flow,
  onWorktreeChanged,
  onRequestRemove,
}: WorktreeSessionBadgeProps) {
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const [open, setOpen] = useState(false);
  const [inspecting, setInspecting] = useState(false);
  const [inspection, setInspection] = useState<WorktreeInspection | null>(null);
  const [merging, setMerging] = useState(false);
  const [copied, setCopied] = useState(false);
  const [removeDialogOpen, setRemoveDialogOpen] = useState(false);

  const worktreePath = flow.worktree_path ?? null;
  const worktreeState = flow.worktree_state ?? null;
  const visible = Boolean(worktreePath && worktreeState !== "removed");

  const loadInspection = useCallback(async () => {
    if (!worktreePath) return;
    setInspecting(true);
    try {
      const res = await api.inspectWorktree(workspaceId, worktreePath);
      setInspection(res);
    } catch {
      setInspection(null);
    } finally {
      setInspecting(false);
    }
  }, [workspaceId, worktreePath]);

  useEffect(() => {
    if (!open || !worktreePath) return;
    void loadInspection();
  }, [open, worktreePath, loadInspection]);

  const branchLabel = flow.worktree_branch || inspection?.branch || "worktree";
  const baseLabel = inspection?.base_branch || flow.worktree_base || "main";

  const handleCopyPath = useCallback(async () => {
    if (!worktreePath) return;
    try {
      await navigator.clipboard.writeText(worktreePath);
      setCopied(true);
      toast.ok("已复制工作树路径", 2000);
      window.setTimeout(() => setCopied(false), 1600);
    } catch {
      toast.err("复制路径失败", 2500);
    }
  }, [worktreePath]);

  const handleOpenInFileManager = useCallback(async () => {
    if (!worktreePath) return;
    try {
      await api.openPathInFileManager(worktreePath);
    } catch (e) {
      toast.err(`无法打开目录：${e instanceof Error ? e.message : String(e)}`, 3000);
    }
  }, [worktreePath]);

  const handleMergeToBase = useCallback(async () => {
    if (!worktreePath || merging) return;
    setMerging(true);
    try {
      const res = await api.mergeWorktree(workspaceId, worktreePath, baseLabel);
      if (res.merged) {
        toast.ok(res.message || `已合入 ${baseLabel}`, 2600);
      } else {
        const conflictHint =
          res.conflict_files.length > 0 ? `（冲突：${res.conflict_files.join(", ")}）` : "";
        toast.warn(`${res.message}${conflictHint}`, 4500);
      }
      await loadInspection();
      onWorktreeChanged?.();
    } catch (e) {
      toast.err(`合入基准分支失败：${e instanceof Error ? e.message : String(e)}`, 3500);
    } finally {
      setMerging(false);
    }
  }, [worktreePath, merging, workspaceId, baseLabel, loadInspection, onWorktreeChanged]);

  const handleTriggerRemove = useCallback(() => {
    setOpen(false);
    if (onRequestRemove) {
      onRequestRemove();
      return;
    }
    setRemoveDialogOpen(true);
  }, [onRequestRemove]);

  if (!visible || !worktreePath) {
    return null;
  }

  const stateDotColor =
    worktreeState === "missing"
      ? "var(--zf-err)"
      : worktreeState === "setup_failed"
      ? "var(--zf-warn)"
      : null;

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={`zf-wt-header-chip ${open ? "is-open" : ""}`.trim()}
        aria-haspopup="dialog"
        aria-expanded={open}
        title={`Worktree 分支：${branchLabel}\n路径：${worktreePath}`}
        onClick={() => setOpen((prev) => !prev)}
        style={{
          display: "inline-flex",
          alignItems: "center",
          gap: 5,
          height: 24,
          padding: "0 8px",
          borderRadius: "var(--zf-radius-xs)",
          border: "1px solid var(--zf-border-subtle)",
          backgroundColor: open ? "var(--zf-bg-active)" : "var(--zf-bg-well)",
          color: "var(--zf-text-secondary)",
          fontSize: "var(--zf-text-2xs)",
          fontFamily: "var(--zf-font-mono)",
          cursor: "pointer",
          maxWidth: 220,
          touchAction: "manipulation",
        }}
      >
        {worktreeState === "preparing" ? (
          <Loader2 size={12} strokeWidth={1.75} className="zf-spin" aria-hidden="true" />
        ) : (
          <GitBranch size={12} strokeWidth={1.5} aria-hidden="true" />
        )}
        <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
          {shortenBranchLabel(branchLabel)}
        </span>
        {stateDotColor && (
          <span
            aria-hidden="true"
            style={{
              width: 6,
              height: 6,
              borderRadius: "var(--zf-radius-pill)",
              backgroundColor: stateDotColor,
              flexShrink: 0,
            }}
          />
        )}
      </button>

      <Popover
        open={open}
        onOpenChange={setOpen}
        triggerRef={triggerRef}
        align="start"
        minWidth={310}
        maxWidth={380}
        maxHeight={360}
        className="zf-wt-header-popover"
        role="dialog"
        ariaLabel="会话 Worktree 详情"
      >
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: 10,
            padding: 12,
          }}
        >
          {/* 分支与基线信息 */}
          <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 8 }}>
            <div style={{ display: "flex", flexDirection: "column", gap: 3, minWidth: 0 }}>
              <div style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                <GitBranch size={13} strokeWidth={1.5} className="zf-text-muted" />
                <strong
                  className="zf-mono"
                  style={{
                    fontSize: "var(--zf-text-xs)",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                  title={branchLabel}
                >
                  {branchLabel}
                </strong>
              </div>
              <div className="zf-text-2xs zf-text-muted">
                基准分支 <code className="zf-inline-code">{baseLabel}</code>
                {inspection?.head_oid ? (
                  <>
                    {" · "}
                    <code className="zf-inline-code zf-tabular">{inspection.head_oid.slice(0, 7)}</code>
                  </>
                ) : null}
              </div>
            </div>

            <Button
              variant="ghost"
              size="icon"
              disabled={inspecting}
              title="刷新工作树状态"
              aria-label="刷新工作树状态"
              onClick={() => void loadInspection()}
            >
              <RefreshCw size={12} strokeWidth={1.5} className={inspecting ? "zf-spin" : ""} />
            </Button>
          </div>

          {/* 实时状态徽标 */}
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            {worktreeState === "preparing" && (
              <Badge variant="info" spin>
                初始化中
              </Badge>
            )}
            {worktreeState === "setup_failed" && <Badge variant="warn">Setup 失败</Badge>}
            {(worktreeState === "missing" || (inspection && !inspection.exists)) && (
              <Badge variant="err">目录已缺失</Badge>
            )}
            {inspection && inspection.exists && (
              <>
                {inspection.merged_into_base ? (
                  <Badge variant="neutral">已合并至 {baseLabel}</Badge>
                ) : (
                  <Badge variant="info" mono className="zf-tabular">
                    +{inspection.ahead_commits} 提交
                  </Badge>
                )}
                {inspection.uncommitted_count > 0 ? (
                  <Badge variant="warn" mono className="zf-tabular">
                    {inspection.uncommitted_count} 未提交
                  </Badge>
                ) : (
                  <Badge variant="neutral">工作区干净</Badge>
                )}
                {inspection.has_conflict && <Badge variant="err">冲突</Badge>}
              </>
            )}
          </div>

          {/* 路径与快捷打开 */}
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 6,
              padding: "6px 8px",
              borderRadius: "var(--zf-radius-sm)",
              backgroundColor: "var(--zf-bg-well)",
            }}
          >
            <span
              className="zf-mono zf-text-2xs zf-text-muted"
              style={{
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
                minWidth: 0,
              }}
              title={worktreePath}
            >
              {worktreePath}
            </span>
            <div style={{ display: "inline-flex", alignItems: "center", gap: 2, flexShrink: 0 }}>
              <Button
                variant="ghost"
                size="icon"
                title="复制路径"
                aria-label="复制路径"
                onClick={() => void handleCopyPath()}
              >
                {copied ? <Check size={12} strokeWidth={1.75} /> : <Copy size={12} strokeWidth={1.5} />}
              </Button>
              <Button
                variant="ghost"
                size="icon"
                disabled={worktreeState === "missing" || (inspection ? !inspection.exists : false)}
                title="在系统文件管理器中打开"
                aria-label="在系统文件管理器中打开"
                onClick={() => void handleOpenInFileManager()}
              >
                <FolderOpen size={12} strokeWidth={1.5} />
              </Button>
            </div>
          </div>

          {/* 操作按钮 */}
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: 8,
              paddingTop: 2,
            }}
          >
            <Button
              variant="secondary"
              size="sm"
              loading={merging}
              disabled={
                merging ||
                worktreeState === "missing" ||
                worktreeState === "preparing" ||
                (inspection ? !inspection.exists : false)
              }
              onClick={() => void handleMergeToBase()}
            >
              <GitMerge size={13} strokeWidth={1.5} />
              合入 {baseLabel}
            </Button>

            <Button variant="danger" size="sm" onClick={handleTriggerRemove}>
              <Trash2 size={13} strokeWidth={1.5} />
              安全移除
            </Button>
          </div>
        </div>
      </Popover>

      {/* 未由外部接管时，内置挂载安全删除体检弹窗 */}
      {!onRequestRemove && (
        <RemoveWorktreeDialog
          open={removeDialogOpen}
          target={
            removeDialogOpen
              ? {
                  workspaceId,
                  worktreePath,
                  branch: branchLabel,
                  excludeFlowId: flow.flow_id,
                }
              : null
          }
          onClose={() => setRemoveDialogOpen(false)}
          onRemoved={() => {
            onWorktreeChanged?.();
          }}
        />
      )}
    </>
  );
}

/**
 * 会话顶部 Worktree 状态横条（放置于对话流上方）：
 * - 仅在 `worktree_state` 为 `preparing` / `setup_failed` / `missing` 时渲染
 * - `preparing`：实时订阅 `zeroflow://worktree-setup-updated` 展示进度与可折叠终端日志
 * - `setup_failed`：展示错误尾行并提供「重试 Setup」「忽略继续」
 * - `missing`：目录被外部移除时提供「基于最新基线重建」「切回主目录」
 */
export function WorktreeSessionBanner({
  workspaceId,
  flow,
  onFlowUpdated,
}: WorktreeSessionBannerProps) {
  const [setupState, setSetupState] = useState<WorktreeSetupState | null>(null);
  const [logExpanded, setLogExpanded] = useState(false);
  const [dismissedFailed, setDismissedFailed] = useState(false);
  const [busyAction, setBusyAction] = useState<"retry" | "recreate" | "fallback" | null>(null);

  const worktreePath = flow.worktree_path ?? null;
  const flowWorktreeState = flow.worktree_state ?? null;

  // 切换会话或路径时重置本地折叠与忽略状态
  useEffect(() => {
    setSetupState(null);
    setLogExpanded(false);
    setDismissedFailed(false);
  }, [flow.flow_id, worktreePath]);

  // 初始拉取当前 Setup 日志状态（仅在 preparing / setup_failed 时）
  useEffect(() => {
    if (!worktreePath) return;
    if (flowWorktreeState !== "preparing" && flowWorktreeState !== "setup_failed") return;
    let cancelled = false;
    void api
      .getWorktreeSetupLog(worktreePath)
      .then((res) => {
        if (!cancelled) setSetupState(res);
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [worktreePath, flowWorktreeState]);

  // 实时订阅 Setup 流式更新事件
  useEffect(() => {
    if (!worktreePath) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;
    void subscribeTauriEvent<WorktreeSetupState>("zeroflow://worktree-setup-updated", (payload) => {
      if (disposed || payload.worktree_path !== worktreePath) return;
      setSetupState(payload);
      if (payload.state === "preparing") {
        setDismissedFailed(false);
      }
      if (payload.state === "ready" && flowWorktreeState !== "ready") {
        onFlowUpdated?.({ ...flow, worktree_state: "ready" });
      } else if (payload.state === "setup_failed" && flowWorktreeState !== "setup_failed") {
        onFlowUpdated?.({ ...flow, worktree_state: "setup_failed" });
      }
    }).then((fn) => {
      if (disposed) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [worktreePath, flow, flowWorktreeState, onFlowUpdated]);

  const effectiveState = useMemo(() => {
    if (flowWorktreeState === "missing") return "missing";
    if (setupState?.state === "preparing") return "preparing";
    if (setupState?.state === "setup_failed") return "setup_failed";
    if (setupState?.state === "ready" && flowWorktreeState === "preparing") return "ready";
    return flowWorktreeState;
  }, [flowWorktreeState, setupState?.state]);

  const handleRetrySetup = useCallback(async () => {
    if (!worktreePath || busyAction) return;
    setBusyAction("retry");
    setDismissedFailed(false);
    try {
      const next = await api.retryWorktreeSetup(workspaceId, worktreePath);
      setSetupState(next);
      toast.info("已重新启动 Worktree 初始化脚本", 2200);
    } catch (e) {
      toast.err(`重试 Setup 失败：${e instanceof Error ? e.message : String(e)}`, 3200);
    } finally {
      setBusyAction(null);
    }
  }, [workspaceId, worktreePath, busyAction]);

  const handleRecreate = useCallback(
    async (mode: "recreate" | "fallback_main") => {
      if (busyAction) return;
      setBusyAction(mode === "recreate" ? "recreate" : "fallback");
      try {
        const updated = await api.recreateSessionWorktree(workspaceId, flow.flow_id, mode);
        toast.ok(
          mode === "recreate"
            ? `已重建工作树：${updated.worktree_branch ?? ""}`
            : "已切回项目主目录继续工作",
          2600
        );
        onFlowUpdated?.(updated);
      } catch (e) {
        toast.err(e instanceof Error ? e.message : String(e), 3500);
      } finally {
        setBusyAction(null);
      }
    },
    [workspaceId, flow.flow_id, busyAction, onFlowUpdated]
  );

  if (!worktreePath) return null;
  if (
    effectiveState !== "preparing" &&
    effectiveState !== "setup_failed" &&
    effectiveState !== "missing"
  ) {
    return null;
  }
  if (effectiveState === "setup_failed" && dismissedFailed) {
    return null;
  }

  const logTail = setupState?.log_tail?.trim() || "";
  const errorLastLine =
    setupState?.error ||
    logTail
      .split("\n")
      .map((l) => l.trim())
      .filter(Boolean)
      .slice(-1)[0] ||
    "初始化脚本返回非零退出码";

  if (effectiveState === "preparing") {
    return (
      <div
        className="zf-wt-session-banner is-preparing"
        style={{ display: "flex", flexDirection: "column", gap: 6 }}
      >
        <NoticeBanner
          tone="info"
          icon={<Loader2 size={14} strokeWidth={1.75} className="zf-spin" />}
          action={
            <Button
              variant="ghost"
              size="xs"
              onClick={() => setLogExpanded((prev) => !prev)}
            >
              {logExpanded ? (
                <>
                  <ChevronUp size={12} strokeWidth={1.5} /> 收起日志
                </>
              ) : (
                <>
                  <ChevronDown size={12} strokeWidth={1.5} /> 查看日志
                </>
              )}
            </Button>
          }
        >
          正在准备 Worktree 与初始化环境…
          {setupState?.command ? (
            <code className="zf-inline-code" style={{ marginLeft: 6 }}>
              {setupState.command}
            </code>
          ) : null}
        </NoticeBanner>

        {logExpanded && (
          <pre
            className="zf-ops-dirty-pre zf-wt-setup-log"
            style={{ margin: 0, maxHeight: 160, overflowY: "auto" }}
          >
            {logTail || "正在等待初始化输出…"}
          </pre>
        )}
      </div>
    );
  }

  if (effectiveState === "setup_failed") {
    return (
      <div
        className="zf-wt-session-banner is-failed"
        style={{ display: "flex", flexDirection: "column", gap: 6 }}
      >
        <NoticeBanner
          tone="warn"
          icon={<AlertTriangle size={14} strokeWidth={1.5} />}
          action={
            <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
              {logTail && (
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={() => setLogExpanded((prev) => !prev)}
                >
                  {logExpanded ? "收起日志" : "查看日志"}
                </Button>
              )}
              <Button
                variant="secondary"
                size="xs"
                loading={busyAction === "retry"}
                disabled={busyAction !== null}
                onClick={() => void handleRetrySetup()}
              >
                <RefreshCw size={12} strokeWidth={1.5} />
                重试 Setup
              </Button>
              <Button
                variant="ghost"
                size="xs"
                disabled={busyAction !== null}
                onClick={() => setDismissedFailed(true)}
              >
                忽略继续
              </Button>
            </div>
          }
        >
          Worktree 初始化脚本执行失败：{errorLastLine}
        </NoticeBanner>

        {logExpanded && logTail && (
          <pre
            className="zf-ops-dirty-pre zf-wt-setup-log"
            style={{ margin: 0, maxHeight: 160, overflowY: "auto" }}
          >
            {logTail}
          </pre>
        )}
      </div>
    );
  }

  // missing：工作树目录已被外部移除
  return (
    <div className="zf-wt-session-banner is-missing">
      <NoticeBanner
        tone="err"
        icon={<AlertTriangle size={14} strokeWidth={1.5} />}
        action={
          <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <Button
              variant="primary"
              size="xs"
              loading={busyAction === "recreate"}
              disabled={busyAction !== null}
              onClick={() => void handleRecreate("recreate")}
            >
              <RotateCcw size={12} strokeWidth={1.5} />
              基于最新基线重建
            </Button>
            <Button
              variant="secondary"
              size="xs"
              loading={busyAction === "fallback"}
              disabled={busyAction !== null}
              onClick={() => void handleRecreate("fallback_main")}
            >
              切回主目录
            </Button>
          </div>
        }
      >
        绑定的 Worktree 目录已被外部移除（
        <span className="zf-mono">{flow.worktree_branch || worktreePath}</span>
        ），请重建隔离目录或切回项目主目录继续。
      </NoticeBanner>
    </div>
  );
}

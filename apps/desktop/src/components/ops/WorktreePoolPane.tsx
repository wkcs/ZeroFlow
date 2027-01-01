import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowUpRight,
  Check,
  CheckCircle2,
  Copy,
  FolderOpen,
  GitBranch,
  GitMerge,
  MessageSquarePlus,
  Plus,
  RefreshCw,
  Settings2,
  Sparkles,
  Trash2,
} from "lucide-react";
import { api, subscribeTauriEvent } from "../../api";
import type {
  BatchWorktreeRemoveItem,
  BatchWorktreeRemoveResult,
  WorkspaceBranchSnapshot,
  WorkspaceRecord,
  WorkspaceWorktreeConfig,
  WorktreeBranchAction,
  WorktreeInfo,
} from "../../types";
import {
  Badge,
  Button,
  Card,
  Checkbox,
  EmptyState,
  Field,
  Input,
  Modal,
  NoticeBanner,
  SegmentedControl,
  Select,
  toast,
  type SelectOptionOrGroup,
} from "../ui";
import {
  RemoveWorktreeDialog,
  type RemoveWorktreeTarget,
} from "../worktree/RemoveWorktreeDialog";

export interface WorktreePoolPaneProps {
  workspaces: WorkspaceRecord[];
  activeWorkspaceId: string | null;
  onJumpToFlow: (workspaceId: string, flowId: string) => void;
  onStartSessionInWorktree?: (workspaceId: string, worktreePath: string, branch: string) => void;
  onOpenProjectWorktreeConfig?: (workspace: WorkspaceRecord) => void;
}

type SourceFilter = "all" | "zeroflow" | "external";
type StatusFilter = "all" | "dirty" | "merged_clean";

const ALL_WORKSPACES_KEY = "__all__";

function isCleanMergedCandidate(wt: WorktreeInfo): boolean {
  if (wt.is_main) return false;
  if (wt.setup_state === "missing" || wt.setup_state === "removed") return false;
  const hasRunning = (wt.bound_sessions ?? []).some((s) => s.is_running);
  return Boolean(
    wt.merged_into_base &&
      wt.dirty_files_count === 0 &&
      wt.ahead_commits === 0 &&
      !wt.has_conflict &&
      !hasRunning
  );
}

function previewNewBranchName(template: string): string {
  const tpl = (template || "zf/{slug}").trim() || "zf/{slug}";
  return tpl
    .replace(/\{slug\}/g, "task-0101")
    .replace(/\{type\}/g, "feat")
    .replace(/\{issue\}/g, "0101");
}

/**
 * 跨项目 Worktree 总池管理台（嵌入「运维与度量 → Worktree」）：
 * - 支持按项目、托管来源与状态筛选
 * - 实时订阅 `zeroflow://worktree-updated` 自动刷新
 * - 内置「新建 Worktree」「合入目标分支」「批量清理已合并」及共享安全删除体检弹窗
 */
export function WorktreePoolPane({
  workspaces,
  activeWorkspaceId,
  onJumpToFlow,
  onStartSessionInWorktree,
  onOpenProjectWorktreeConfig,
}: WorktreePoolPaneProps) {
  const [selectedWsId, setSelectedWsId] = useState<string>(ALL_WORKSPACES_KEY);
  const [sourceFilter, setSourceFilter] = useState<SourceFilter>("all");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [worktrees, setWorktrees] = useState<WorktreeInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [copiedPath, setCopiedPath] = useState<string | null>(null);

  // 安全删除弹窗目标
  const [removeTarget, setRemoveTarget] = useState<RemoveWorktreeTarget | null>(null);

  // 合入分支弹窗状态
  const [mergeTargetWt, setMergeTargetWt] = useState<WorktreeInfo | null>(null);
  const [mergeTargetBranch, setMergeTargetBranch] = useState("main");
  const [mergeBranchOptions, setMergeBranchOptions] = useState<SelectOptionOrGroup[]>([]);
  const [merging, setMerging] = useState(false);

  // 新建 Worktree 弹窗状态
  const [createOpen, setCreateOpen] = useState(false);
  const [createWsId, setCreateWsId] = useState<string>(
    activeWorkspaceId ?? workspaces[0]?.id ?? ""
  );
  const [createBranchSnap, setCreateBranchSnap] = useState<WorkspaceBranchSnapshot | null>(null);
  const [createWsConfig, setCreateWsConfig] = useState<WorkspaceWorktreeConfig | null>(null);
  const [createBaseRef, setCreateBaseRef] = useState("main");
  const [createBranchName, setCreateBranchName] = useState("");
  const [createRunSetup, setCreateRunSetup] = useState(true);
  const [creating, setCreating] = useState(false);

  // 批量清理已合并弹窗状态
  const [batchOpen, setBatchOpen] = useState(false);
  const [batchSelectedPaths, setBatchSelectedPaths] = useState<Set<string>>(new Set());
  const [batchBranchAction, setBatchBranchAction] =
    useState<WorktreeBranchAction>("delete_if_merged");
  const [batchRunning, setBatchRunning] = useState(false);
  const [batchResult, setBatchResult] = useState<BatchWorktreeRemoveResult | null>(null);

  const workspaceMap = useMemo(() => {
    const map = new Map<string, WorkspaceRecord>();
    for (const w of workspaces) map.set(w.id, w);
    return map;
  }, [workspaces]);

  // 当项目列表变动时确保新建弹窗默认项目有效
  useEffect(() => {
    if (createWsId && workspaceMap.has(createWsId)) return;
    setCreateWsId(activeWorkspaceId ?? workspaces[0]?.id ?? "");
  }, [activeWorkspaceId, workspaces, createWsId, workspaceMap]);

  const loadWorktrees = useCallback(async () => {
    setLoading(true);
    try {
      const wsFilter = selectedWsId === ALL_WORKSPACES_KEY ? null : selectedWsId;
      const list = await api.listAllWorktrees(wsFilter, true);
      setWorktrees(list);
    } catch (e) {
      toast.err(`扫描 Worktree 列表失败：${e instanceof Error ? e.message : String(e)}`, 3200);
    } finally {
      setLoading(false);
    }
  }, [selectedWsId]);

  useEffect(() => {
    void loadWorktrees();
  }, [loadWorktrees]);

  // 订阅后端 Worktree 变更与 Setup 更新事件自动刷新
  useEffect(() => {
    let disposed = false;
    const unlisteners: Array<() => void> = [];

    const bind = async () => {
      const u1 = await subscribeTauriEvent("zeroflow://worktree-updated", () => {
        if (!disposed) void loadWorktrees();
      });
      const u2 = await subscribeTauriEvent("zeroflow://worktree-setup-updated", () => {
        if (!disposed) void loadWorktrees();
      });
      if (disposed) {
        u1();
        u2();
      } else {
        unlisteners.push(u1, u2);
      }
    };
    void bind();

    return () => {
      disposed = true;
      for (const fn of unlisteners) fn();
    };
  }, [loadWorktrees]);

  // 打开新建弹窗或切换新建项目时加载对应项目的分支和配置
  useEffect(() => {
    if (!createOpen || !createWsId) return;
    let cancelled = false;
    void Promise.all([
      api.listWorkspaceBranches(createWsId),
      api.getWorkspaceWorktreeConfig(createWsId),
    ])
      .then(([snap, cfg]) => {
        if (cancelled) return;
        setCreateBranchSnap(snap);
        setCreateWsConfig(cfg);
        setCreateBaseRef(cfg.default_base_branch || snap.default_base || snap.current_branch || "main");
        setCreateRunSetup(Boolean(cfg.setup_command?.trim()));
      })
      .catch((e) => {
        if (!cancelled) {
          toast.err(`加载项目分支失败：${e instanceof Error ? e.message : String(e)}`, 3000);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [createOpen, createWsId]);

  // 打开合入弹窗时加载该项目的本地分支作为目标选项
  useEffect(() => {
    if (!mergeTargetWt) {
      setMergeBranchOptions([]);
      return;
    }
    setMergeTargetBranch(mergeTargetWt.base_branch || "main");
    let cancelled = false;
    void api
      .listWorkspaceBranches(mergeTargetWt.workspace_id)
      .then((snap) => {
        if (cancelled) return;
        const opts: SelectOptionOrGroup[] = snap.local_branches
          .filter((b) => b.name !== mergeTargetWt.branch)
          .map((b) => ({
            value: b.name,
            label: b.name,
            textLabel: b.name,
            meta: b.is_current ? "当前" : b.oid.slice(0, 7),
          }));
        setMergeBranchOptions(opts);
      })
      .catch(() => {
        if (!cancelled) setMergeBranchOptions([]);
      });
    return () => {
      cancelled = true;
    };
  }, [mergeTargetWt]);

  const filteredWorktrees = useMemo(() => {
    return worktrees.filter((wt) => {
      if (sourceFilter === "zeroflow" && !wt.is_zeroflow) return false;
      if (sourceFilter === "external" && (wt.is_main || wt.is_zeroflow)) return false;

      if (statusFilter === "dirty" && wt.dirty_files_count === 0 && !wt.has_conflict) {
        return false;
      }
      if (statusFilter === "merged_clean" && !isCleanMergedCandidate(wt)) {
        return false;
      }
      return true;
    });
  }, [worktrees, sourceFilter, statusFilter]);

  const cleanMergedCandidates = useMemo(
    () => worktrees.filter((wt) => isCleanMergedCandidate(wt) && wt.is_zeroflow),
    [worktrees]
  );

  const allRemovableWorktrees = useMemo(
    () => worktrees.filter((wt) => !wt.is_main),
    [worktrees]
  );

  const managedCount = useMemo(
    () => worktrees.filter((w) => w.is_zeroflow).length,
    [worktrees]
  );
  const externalCount = useMemo(
    () => worktrees.filter((w) => !w.is_main && !w.is_zeroflow).length,
    [worktrees]
  );

  const createBaseOptions = useMemo<SelectOptionOrGroup[]>(() => {
    if (!createBranchSnap) return [];
    const groups: SelectOptionOrGroup[] = [];
    if (createBranchSnap.local_branches.length > 0) {
      groups.push({
        label: "本地分支",
        options: createBranchSnap.local_branches.map((b) => ({
          value: b.name,
          label: b.name,
          textLabel: b.name,
          meta: b.is_current ? "当前" : b.oid.slice(0, 7),
        })),
      });
    }
    if (createBranchSnap.remote_branches.length > 0) {
      groups.push({
        label: "远端分支",
        options: createBranchSnap.remote_branches.map((b) => ({
          value: b.name,
          label: b.name,
          textLabel: b.name,
          meta: b.oid.slice(0, 7),
        })),
      });
    }
    return groups;
  }, [createBranchSnap]);

  const handleCopyPath = useCallback(async (path: string) => {
    try {
      await navigator.clipboard.writeText(path);
      setCopiedPath(path);
      toast.ok("已复制工作树路径", 1800);
      window.setTimeout(() => {
        setCopiedPath((cur) => (cur === path ? null : cur));
      }, 1500);
    } catch {
      toast.err("复制路径失败", 2200);
    }
  }, []);

  const handleOpenPath = useCallback(async (path: string) => {
    try {
      await api.openPathInFileManager(path);
    } catch (e) {
      toast.err(`打开目录失败：${e instanceof Error ? e.message : String(e)}`, 3000);
    }
  }, []);

  const handleSubmitCreate = useCallback(async () => {
    if (!createWsId || creating) return;
    setCreating(true);
    try {
      const res = await api.createWorktree(createWsId, {
        base_ref: createBaseRef.trim() || null,
        branch_name: createBranchName.trim() || null,
        hint_text: null,
        run_setup: createRunSetup,
      });
      const extras: string[] = [];
      if (res.shared_dirs.length > 0) extras.push(`共享 ${res.shared_dirs.length} 目录`);
      if (res.copied_files.length > 0) extras.push(`拷贝 ${res.copied_files.length} 文件`);
      if (res.setup_started) extras.push("后台 Setup 已启动");
      toast.ok(
        `已创建 Worktree：${res.worktree.branch}${extras.length > 0 ? `（${extras.join(" · ")}）` : ""}`,
        3200
      );
      if (res.warnings.length > 0) {
        toast.warn(`注意：${res.warnings[0]}`, 4200);
      }
      setCreateOpen(false);
      setCreateBranchName("");
      await loadWorktrees();
    } catch (e) {
      toast.err(`创建 Worktree 失败：${e instanceof Error ? e.message : String(e)}`, 3800);
    } finally {
      setCreating(false);
    }
  }, [createWsId, creating, createBaseRef, createBranchName, createRunSetup, loadWorktrees]);

  const handleConfirmMerge = useCallback(async () => {
    if (!mergeTargetWt || merging) return;
    const target = mergeTargetBranch.trim() || "main";
    setMerging(true);
    try {
      const res = await api.mergeWorktree(mergeTargetWt.workspace_id, mergeTargetWt.path, target);
      if (res.merged) {
        toast.ok(res.message || `已将 ${mergeTargetWt.branch} 合入 ${target}`, 2800);
        setMergeTargetWt(null);
      } else {
        const conflictDetail =
          res.conflict_files.length > 0 ? `（冲突文件：${res.conflict_files.join(", ")}）` : "";
        toast.warn(`${res.message}${conflictDetail}`, 4500);
      }
      await loadWorktrees();
    } catch (e) {
      toast.err(`合入失败：${e instanceof Error ? e.message : String(e)}`, 3500);
    } finally {
      setMerging(false);
    }
  }, [mergeTargetWt, merging, mergeTargetBranch, loadWorktrees]);

  const handleOpenBatchModal = useCallback(() => {
    setBatchResult(null);
    setBatchBranchAction("delete_if_merged");
    // 默认仅勾选「干净且已合并」的 ZeroFlow 托管工作树
    setBatchSelectedPaths(new Set(cleanMergedCandidates.map((w) => w.path)));
    setBatchOpen(true);
  }, [cleanMergedCandidates]);

  const handleToggleBatchItem = useCallback((path: string, checked: boolean) => {
    setBatchSelectedPaths((prev) => {
      const next = new Set(prev);
      if (checked) next.add(path);
      else next.delete(path);
      return next;
    });
  }, []);

  const handleRunBatchClean = useCallback(async () => {
    if (batchRunning || batchSelectedPaths.size === 0) return;
    const items: BatchWorktreeRemoveItem[] = [];
    for (const wt of allRemovableWorktrees) {
      if (!batchSelectedPaths.has(wt.path)) continue;
      items.push({
        workspace_id: wt.workspace_id,
        worktree_path: wt.path,
        branch_action: batchBranchAction,
        force_remove_dir: wt.dirty_files_count > 0 || wt.has_conflict,
      });
    }
    if (items.length === 0) return;

    setBatchRunning(true);
    try {
      const res = await api.batchRemoveWorktrees(items);
      setBatchResult(res);
      if (res.failed.length === 0) {
        toast.ok(`批量清理完成：已释放 ${res.succeeded} 个工作树`, 3000);
      } else {
        toast.warn(
          `批量清理完成：成功 ${res.succeeded}，失败 ${res.failed.length}`,
          4000
        );
      }
      await loadWorktrees();
    } catch (e) {
      toast.err(`批量清理失败：${e instanceof Error ? e.message : String(e)}`, 3500);
    } finally {
      setBatchRunning(false);
    }
  }, [batchRunning, batchSelectedPaths, allRemovableWorktrees, batchBranchAction, loadWorktrees]);

  return (
    <div
      className="zf-wt-pool-pane"
      style={{ display: "flex", flexDirection: "column", gap: 14 }}
    >
      {/* 顶部跨项目治理工具栏 */}
      <div
        className="zf-wt-pool-toolbar"
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 10,
          flexWrap: "wrap",
        }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            flexWrap: "wrap",
            minWidth: 0,
          }}
        >
          <Select
            size="sm"
            variant="quiet"
            value={selectedWsId}
            aria-label="按项目筛选 Worktree"
            onValueChange={setSelectedWsId}
            options={[
              { value: ALL_WORKSPACES_KEY, label: "全部项目", textLabel: "全部项目" },
              ...workspaces.map((w) => ({
                value: w.id,
                label: w.name,
                textLabel: w.name,
              })),
            ]}
          />

          <SegmentedControl<SourceFilter>
            size="sm"
            value={sourceFilter}
            onChange={setSourceFilter}
            options={[
              { value: "all", label: "全部", count: worktrees.length },
              { value: "zeroflow", label: "ZeroFlow 托管", count: managedCount },
              { value: "external", label: "外部", count: externalCount },
            ]}
          />

          <Select
            size="sm"
            variant="quiet"
            value={statusFilter}
            aria-label="按状态筛选 Worktree"
            onValueChange={(v) => setStatusFilter(v as StatusFilter)}
            options={[
              { value: "all", label: "全部状态", textLabel: "全部状态" },
              { value: "dirty", label: "有未提交", textLabel: "有未提交" },
              { value: "merged_clean", label: "已合并可清理", textLabel: "已合并可清理" },
            ]}
          />
        </div>

        <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
          <Button
            variant="secondary"
            size="sm"
            disabled={allRemovableWorktrees.length === 0}
            onClick={handleOpenBatchModal}
          >
            <Sparkles size={13} strokeWidth={1.5} />
            批量清理已合并
            {cleanMergedCandidates.length > 0 && (
              <span className="zf-tabular">（{cleanMergedCandidates.length}）</span>
            )}
          </Button>

          <Button
            variant="primary"
            size="sm"
            disabled={workspaces.length === 0}
            onClick={() => {
              setCreateBranchName("");
              setCreateOpen(true);
            }}
          >
            <Plus size={13} strokeWidth={1.5} />
            新建 Worktree
          </Button>

          <Button
            variant="ghost"
            size="icon"
            disabled={loading}
            title="刷新 Worktree 列表"
            aria-label="刷新 Worktree 列表"
            onClick={() => void loadWorktrees()}
          >
            <RefreshCw size={14} strokeWidth={1.5} className={loading ? "zf-spin" : ""} />
          </Button>
        </div>
      </div>

      {/* 列表主体 */}
      {filteredWorktrees.length === 0 ? (
        <Card variant="well" padding="lg" className="zf-wt-pool-empty">
          <EmptyState
            icon={<GitBranch size={20} strokeWidth={1.5} />}
            title={worktrees.length === 0 ? "暂无 Worktree" : "当前筛选条件下无匹配 Worktree"}
            description={
              worktrees.length === 0
                ? "新建会话时选择「新建 Worktree」，或点击右上角「新建 Worktree」创建隔离工作树。"
                : "可切换项目、来源或状态筛选条件查看全部工作树。"
            }
            action={
              worktrees.length === 0 && workspaces.length > 0 ? (
                <Button variant="secondary" size="sm" onClick={() => setCreateOpen(true)}>
                  <Plus size={13} strokeWidth={1.5} />
                  新建 Worktree
                </Button>
              ) : undefined
            }
          />
        </Card>
      ) : (
        <div
          className="zf-ops-list-stream zf-wt-pool-list"
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          {filteredWorktrees.map((wt) => {
            const ws = workspaceMap.get(wt.workspace_id);
            const wsName = wt.workspace_name || ws?.name || wt.workspace_id;
            const boundSessions = wt.bound_sessions ?? [];
            const isMissing = wt.setup_state === "missing";

            return (
              <Card
                key={`${wt.workspace_id}::${wt.path}`}
                padding="none"
                className="zf-ops-wt-card zf-wt-pool-card"
              >
                {/* 第一行：身份、分支基线、状态与右侧动作 */}
                <div
                  className="zf-ops-health-head zf-wt-pool-card-head"
                  style={{ flexWrap: "nowrap", alignItems: "flex-start" }}
                >
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      gap: 8,
                      flexWrap: "wrap",
                      flex: "1 1 auto",
                      minWidth: 0,
                    }}
                  >
                    {selectedWsId === ALL_WORKSPACES_KEY && (
                      <Badge variant="neutral">{wsName}</Badge>
                    )}
                    <Badge
                      variant={wt.is_main ? "accent" : wt.is_zeroflow ? "info" : "neutral"}
                    >
                      {wt.is_main ? "主工作区" : wt.is_zeroflow ? "ZeroFlow 托管" : "外部"}
                    </Badge>
                    <strong className="zf-mono" style={{ fontSize: "var(--zf-text-sm)" }}>
                      {wt.branch || "(detached)"}
                    </strong>
                    {!wt.is_main && wt.base_branch && (
                      <span className="zf-text-2xs zf-text-muted">
                        ← <span className="zf-mono">{wt.base_branch}</span>
                      </span>
                    )}
                    {wt.head_oid && (
                      <code className="zf-inline-code zf-tabular">
                        {wt.head_oid.slice(0, 8)}
                      </code>
                    )}

                    {/* 状态徽标组（克制语义色） */}
                    {wt.setup_state === "preparing" && (
                      <Badge variant="info" spin>
                        初始化中
                      </Badge>
                    )}
                    {wt.setup_state === "setup_failed" && (
                      <Badge variant="warn">Setup 失败</Badge>
                    )}
                    {isMissing && <Badge variant="err">目录缺失</Badge>}
                    {!wt.is_main &&
                      !isMissing &&
                      wt.merged_into_base &&
                      wt.ahead_commits === 0 &&
                      !boundSessions.some((s) => s.is_running) && (
                        <Badge variant="neutral">已合并</Badge>
                      )}
                    {wt.ahead_commits > 0 && (
                      <Badge variant="info" mono className="zf-tabular">
                        +{wt.ahead_commits}
                      </Badge>
                    )}
                    {(wt.unpushed_commits ?? 0) > 0 && (
                      <Badge variant="neutral" mono className="zf-tabular">
                        未推送 {wt.unpushed_commits}
                      </Badge>
                    )}
                    {wt.dirty_files_count > 0 && (
                      <Badge variant="warn" mono className="zf-tabular">
                        {wt.dirty_files_count} 未提交
                      </Badge>
                    )}
                    {wt.has_conflict && (
                      <Badge variant="err">
                        <AlertTriangle size={10} /> 冲突
                      </Badge>
                    )}
                  </div>

                  {/* 右侧操作组：固定靠右上对齐，不因左侧徽标较多而掉行 */}
                  <div
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 6,
                      flexShrink: 0,
                      whiteSpace: "nowrap",
                    }}
                  >
                    {wt.is_main ? (
                      ws && onOpenProjectWorktreeConfig ? (
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => onOpenProjectWorktreeConfig(ws)}
                        >
                          <Settings2 size={13} strokeWidth={1.5} />
                          Worktree 配置
                        </Button>
                      ) : null
                    ) : (
                      <>
                        {onStartSessionInWorktree && !isMissing && (
                          <Button
                            variant="ghost"
                            size="sm"
                            onClick={() =>
                              onStartSessionInWorktree(wt.workspace_id, wt.path, wt.branch)
                            }
                          >
                            <MessageSquarePlus size={13} strokeWidth={1.5} />
                            新建会话
                          </Button>
                        )}
                        {!isMissing && (
                          <Button
                            variant="secondary"
                            size="sm"
                            onClick={() => setMergeTargetWt(wt)}
                          >
                            <GitMerge size={13} strokeWidth={1.5} />
                            合入
                          </Button>
                        )}
                        <Button
                          variant="danger"
                          size="sm"
                          onClick={() =>
                            setRemoveTarget({
                              workspaceId: wt.workspace_id,
                              worktreePath: wt.path,
                              branch: wt.branch,
                            })
                          }
                        >
                          <Trash2 size={13} strokeWidth={1.5} />
                          安全删除
                        </Button>
                      </>
                    )}
                  </div>
                </div>

                {/* 第二行：完整路径 + 复制 & 文件管理器打开 */}
                <div
                  className="zf-wt-pool-path-row"
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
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
                    title={wt.path}
                  >
                    {wt.path}
                  </span>
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 2, flexShrink: 0 }}>
                    <Button
                      variant="ghost"
                      size="icon"
                      title="复制路径"
                      aria-label="复制路径"
                      onClick={() => void handleCopyPath(wt.path)}
                    >
                      {copiedPath === wt.path ? (
                        <Check size={12} strokeWidth={1.75} />
                      ) : (
                        <Copy size={12} strokeWidth={1.5} />
                      )}
                    </Button>
                    <Button
                      variant="ghost"
                      size="icon"
                      disabled={isMissing}
                      title="在系统文件管理器中打开"
                      aria-label="在系统文件管理器中打开"
                      onClick={() => void handleOpenPath(wt.path)}
                    >
                      <FolderOpen size={12} strokeWidth={1.5} />
                    </Button>
                  </div>
                </div>

                {/* 第三行：关联会话快捷跳转 */}
                {(boundSessions.length > 0 || wt.flow_id) && (
                  <div
                    className="zf-wt-pool-sessions"
                    style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}
                  >
                    <span className="zf-text-2xs zf-text-muted">关联会话</span>
                    {boundSessions.length > 0 ? (
                      boundSessions.map((sess) => (
                        <Button
                          key={sess.flow_id}
                          variant="ghost"
                          size="xs"
                          onClick={() => onJumpToFlow(sess.workspace_id, sess.flow_id)}
                        >
                          {sess.is_running && (
                            <span
                              aria-hidden="true"
                              style={{
                                width: 6,
                                height: 6,
                                borderRadius: "var(--zf-radius-pill)",
                                backgroundColor: "var(--zf-info)",
                              }}
                            />
                          )}
                          <span>{sess.title}</span>
                          <ArrowUpRight size={11} strokeWidth={1.5} />
                        </Button>
                      ))
                    ) : wt.flow_id ? (
                      <Button
                        variant="ghost"
                        size="xs"
                        onClick={() => onJumpToFlow(wt.workspace_id, wt.flow_id!)}
                      >
                        <span className="zf-mono">{wt.flow_id}</span>
                        <ArrowUpRight size={11} strokeWidth={1.5} />
                      </Button>
                    ) : null}
                  </div>
                )}

                {/* 第四行：未提交改动预览 */}
                {wt.dirty_preview.length > 0 && (
                  <pre className="zf-ops-dirty-pre" style={{ margin: 0 }}>
                    {wt.dirty_preview.slice(0, 6).join("\n")}
                  </pre>
                )}
              </Card>
            );
          })}
        </div>
      )}

      {/* 共享安全删除体检弹窗 */}
      <RemoveWorktreeDialog
        open={Boolean(removeTarget)}
        target={removeTarget}
        onClose={() => setRemoveTarget(null)}
        onRemoved={() => {
          void loadWorktrees();
        }}
      />

      {/* 新建 Worktree 弹窗 */}
      <Modal
        open={createOpen}
        onClose={creating ? () => {} : () => setCreateOpen(false)}
        title="新建 Worktree"
        subtitle="在统一托管目录中检出隔离分支，自动执行项目配置的共享目录与拷贝规则"
        size="md"
        footer={
          <div style={{ display: "flex", alignItems: "center", justifyContent: "flex-end", gap: 8, width: "100%" }}>
            <Button
              variant="ghost"
              size="sm"
              disabled={creating}
              onClick={() => setCreateOpen(false)}
            >
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={creating}
              disabled={!createWsId || creating || (createBranchSnap !== null && !createBranchSnap.is_git_repo)}
              onClick={() => void handleSubmitCreate()}
            >
              <Plus size={13} strokeWidth={1.5} />
              创建 Worktree
            </Button>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <Field label="所属项目">
            <Select
              value={createWsId}
              aria-label="选择所属项目"
              onValueChange={setCreateWsId}
              options={workspaces.map((w) => ({
                value: w.id,
                label: w.name,
                textLabel: w.name,
              }))}
            />
          </Field>

          {createBranchSnap && !createBranchSnap.is_git_repo ? (
            <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
              所选项目目录不是 Git 仓库，无法创建 Worktree。
            </NoticeBanner>
          ) : (
            <>
              <Field label="基准分支">
                <Select
                  searchable
                  searchPlaceholder="搜索本地或远端分支…"
                  value={createBaseRef}
                  aria-label="选择基准分支"
                  options={createBaseOptions}
                  placeholder="选择基准分支"
                  onValueChange={setCreateBaseRef}
                />
              </Field>

              <Field
                label="新分支名（留空按项目模板生成）"
                hint={
                  !createBranchName.trim() ? (
                    <span className="zf-mono">
                      示例：{previewNewBranchName(createWsConfig?.branch_template ?? "zf/{slug}")}
                    </span>
                  ) : undefined
                }
              >
                <Input
                  value={createBranchName}
                  onChange={(e) => setCreateBranchName(e.target.value)}
                  placeholder={previewNewBranchName(createWsConfig?.branch_template ?? "zf/{slug}")}
                />
              </Field>

              {createWsConfig?.setup_command?.trim() && (
                <Checkbox
                  checked={createRunSetup}
                  onChange={setCreateRunSetup}
                  label="创建后自动后台运行项目 Setup 脚本"
                  description={createWsConfig.setup_command}
                />
              )}
            </>
          )}
        </div>
      </Modal>

      {/* 合入目标分支弹窗 */}
      <Modal
        open={Boolean(mergeTargetWt)}
        onClose={merging ? () => {} : () => setMergeTargetWt(null)}
        title="合入 Worktree 分支"
        subtitle={
          mergeTargetWt
            ? `将 ${mergeTargetWt.branch} 合入目标分支；若遇冲突将自动安全回滚`
            : undefined
        }
        size="md"
        footer={
          <div style={{ display: "flex", alignItems: "center", justifyContent: "flex-end", gap: 8, width: "100%" }}>
            <Button
              variant="ghost"
              size="sm"
              disabled={merging}
              onClick={() => setMergeTargetWt(null)}
            >
              取消
            </Button>
            <Button
              variant="primary"
              size="sm"
              loading={merging}
              disabled={!mergeTargetBranch.trim() || merging}
              onClick={() => void handleConfirmMerge()}
            >
              <GitMerge size={13} strokeWidth={1.5} />
              确认合入 {mergeTargetBranch.trim() || "main"}
            </Button>
          </div>
        }
      >
        {mergeTargetWt && (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            {mergeTargetWt.dirty_files_count > 0 && (
              <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
                该工作树仍有 <span className="zf-tabular">{mergeTargetWt.dirty_files_count}</span> 处未提交改动，合入仅包含已提交内容。
              </NoticeBanner>
            )}

            <Field label="目标分支">
              {mergeBranchOptions.length > 0 ? (
                <Select
                  searchable
                  searchPlaceholder="搜索目标分支…"
                  value={mergeTargetBranch}
                  aria-label="选择合入目标分支"
                  options={mergeBranchOptions}
                  onValueChange={setMergeTargetBranch}
                />
              ) : (
                <Input
                  value={mergeTargetBranch}
                  onChange={(e) => setMergeTargetBranch(e.target.value)}
                  placeholder="例如 main"
                />
              )}
            </Field>
          </div>
        )}
      </Modal>

      {/* 批量清理已合并弹窗 */}
      <Modal
        open={batchOpen}
        onClose={batchRunning ? () => {} : () => setBatchOpen(false)}
        title={batchResult ? "批量清理结果汇总" : "批量清理已合并 Worktree"}
        subtitle={
          batchResult
            ? "已完成批量处理，未合并分支已按策略自动保护"
            : "默认勾选工作区干净且已合并至基准分支的 ZeroFlow 托管工作树"
        }
        size="lg"
        footer={
          batchResult ? (
            <div style={{ display: "flex", justifyContent: "flex-end", width: "100%" }}>
              <Button variant="primary" size="sm" onClick={() => setBatchOpen(false)}>
                完成
              </Button>
            </div>
          ) : (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                width: "100%",
              }}
            >
              <span className="zf-text-xs zf-text-muted zf-tabular">
                已选择 {batchSelectedPaths.size} / {allRemovableWorktrees.length} 个工作树
              </span>
              <div style={{ display: "inline-flex", gap: 8 }}>
                <Button
                  variant="ghost"
                  size="sm"
                  disabled={batchRunning}
                  onClick={() => setBatchOpen(false)}
                >
                  取消
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  loading={batchRunning}
                  disabled={batchSelectedPaths.size === 0 || batchRunning}
                  onClick={() => void handleRunBatchClean()}
                >
                  <Trash2 size={13} strokeWidth={1.5} />
                  清理选中（{batchSelectedPaths.size}）
                </Button>
              </div>
            </div>
          )
        }
      >
        {batchResult ? (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <NoticeBanner
              tone={batchResult.failed.length > 0 ? "warn" : "ok"}
              icon={<CheckCircle2 size={15} strokeWidth={1.5} />}
            >
              已成功释放 <span className="zf-tabular">{batchResult.succeeded}</span> 个工作树
              {batchResult.failed.length > 0 ? `，${batchResult.failed.length} 个失败` : ""}
              {batchResult.preserved_branches.length > 0
                ? `，自动保留 ${batchResult.preserved_branches.length} 个分支`
                : ""}
              。
            </NoticeBanner>

            {batchResult.preserved_branches.length > 0 && (
              <Card variant="well" padding="sm">
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div className="zf-text-xs" style={{ fontWeight: 500 }}>
                    已自动保护保留的分支（<span className="zf-tabular">{batchResult.preserved_branches.length}</span>）
                  </div>
                  {batchResult.preserved_branches.map((item) => (
                    <div
                      key={`${item.workspace_id}::${item.worktree_path}`}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        fontSize: "var(--zf-text-xs)",
                      }}
                    >
                      <code className="zf-inline-code">{item.branch}</code>
                      <span className="zf-text-2xs zf-text-muted">
                        {workspaceMap.get(item.workspace_id)?.name ?? item.workspace_id}
                      </span>
                    </div>
                  ))}
                </div>
              </Card>
            )}

            {batchResult.failed.length > 0 && (
              <Card variant="outline" tone="err" padding="sm">
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div className="zf-text-xs" style={{ fontWeight: 500, color: "var(--zf-err-fg)" }}>
                    清理失败条目（<span className="zf-tabular">{batchResult.failed.length}</span>）
                  </div>
                  {batchResult.failed.map((f) => (
                    <div
                      key={`${f.workspace_id}::${f.worktree_path}`}
                      style={{ fontSize: "var(--zf-text-2xs)" }}
                    >
                      <span className="zf-mono">{f.worktree_path}</span>：{f.error}
                    </div>
                  ))}
                </div>
              </Card>
            )}
          </div>
        ) : (
          <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                flexWrap: "wrap",
              }}
            >
              <span className="zf-text-xs zf-text-muted">分支处理策略</span>
              <SegmentedControl<WorktreeBranchAction>
                size="sm"
                value={batchBranchAction}
                onChange={setBatchBranchAction}
                options={[
                  { value: "delete_if_merged", label: "仅删已合并分支（推荐）" },
                  { value: "keep", label: "仅删目录（保留全部分支）" },
                ]}
              />
            </div>

            {allRemovableWorktrees.length === 0 ? (
              <NoticeBanner tone="neutral">暂无可清理的非主工作区 Worktree。</NoticeBanner>
            ) : (
              <div
                style={{
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  maxHeight: 300,
                  overflowY: "auto",
                }}
              >
                {allRemovableWorktrees.map((wt) => {
                  const checked = batchSelectedPaths.has(wt.path);
                  const safeClean = isCleanMergedCandidate(wt);
                  const wsName = wt.workspace_name || workspaceMap.get(wt.workspace_id)?.name || wt.workspace_id;
                  return (
                    <Card
                      key={`${wt.workspace_id}::${wt.path}`}
                      variant="well"
                      padding="xs"
                      radius="md"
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
                        <Checkbox
                          checked={checked}
                          onChange={(next) => handleToggleBatchItem(wt.path, next)}
                          label={
                            <span style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                              <span className="zf-mono" style={{ fontWeight: 500 }}>
                                {wt.branch || "(detached)"}
                              </span>
                              <span className="zf-text-2xs zf-text-muted">{wsName}</span>
                            </span>
                          }
                        />
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                          {safeClean && <Badge variant="neutral">已合并可清理</Badge>}
                          {wt.dirty_files_count > 0 && (
                            <Badge variant="warn" mono className="zf-tabular">
                              {wt.dirty_files_count} 未提交
                            </Badge>
                          )}
                          {wt.ahead_commits > 0 && !wt.merged_into_base && (
                            <Badge variant="info" mono className="zf-tabular">
                              +{wt.ahead_commits} 未合并
                            </Badge>
                          )}
                        </div>
                      </div>
                    </Card>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </Modal>
    </div>
  );
}

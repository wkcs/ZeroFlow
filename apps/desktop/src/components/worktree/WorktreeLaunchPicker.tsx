import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertTriangle,
  FolderGit2,
  GitBranch,
  Plus,
  RefreshCw,
  Settings2,
} from "lucide-react";
import { api } from "../../api";
import { isImeKeyEvent } from "../../utils/ime";
import {
  LOCAL_HOST_ID,
  type HostId,
  type SessionWorktreeLaunchMode,
  type SessionWorktreeLaunchOption,
  type WorkspaceBranchSnapshot,
  type WorkspaceWorktreeConfig,
  type WorktreeInfo,
} from "../../types";
import {
  Badge,
  Button,
  Card,
  Field,
  Input,
  NoticeBanner,
  SegmentedControl,
  Select,
  toast,
  type SelectOptionOrGroup,
} from "../ui";

export interface WorktreeLaunchPickerProps {
  /** 所属主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
  workspaceId: string;
  value: SessionWorktreeLaunchOption;
  onChange: (next: SessionWorktreeLaunchOption) => void;
  /** 新建会话输入框中的任务描述，用于实时渲染分支模板预览 */
  hintText?: string;
  /** 打开当前项目 Worktree 配置面板的回调 */
  onOpenProjectWorktreeConfig?: () => void;
}

const STORAGE_PREFIX = "zf:wt:launch-mode:";

function preferenceStorageKey(hostId: HostId, workspaceId: string): string {
  return hostId === LOCAL_HOST_ID
    ? `${STORAGE_PREFIX}${workspaceId}`
    : `${STORAGE_PREFIX}${hostId}::${workspaceId}`;
}

function loadSavedMode(hostId: HostId, workspaceId: string): SessionWorktreeLaunchMode | null {
  try {
    const raw = window.localStorage.getItem(preferenceStorageKey(hostId, workspaceId));
    if (raw === "main" || raw === "new" || raw === "existing") {
      return raw;
    }
  } catch {
    // 忽略隐私模式等存储异常
  }
  return null;
}

function saveModePreference(
  hostId: HostId,
  workspaceId: string,
  mode: SessionWorktreeLaunchMode
): void {
  try {
    window.localStorage.setItem(preferenceStorageKey(hostId, workspaceId), mode);
  } catch {
    // 忽略存储异常
  }
}

/** 预览按项目分支模板自动生成的分支名 */
function buildBranchTemplatePreview(template: string, hintText?: string): string {
  const tpl = (template || "zf/{slug}").trim() || "zf/{slug}";
  const raw = (hintText || "").trim();
  const ascii = raw
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 32);
  const slug = ascii || "task-0101";
  const inferredType = /\b(fix|bug|hotfix)\b|修复|崩溃|异常/i.test(raw) ? "fix" : "feat";
  const issueMatch = raw.match(/#?([A-Za-z]{2,8}-\d+|\d{2,6})/);
  const issue = issueMatch ? issueMatch[1].toLowerCase() : "0101";
  return tpl
    .replace(/\{slug\}/g, slug)
    .replace(/\{type\}/g, inferredType)
    .replace(/\{issue\}/g, issue);
}

/** 缩短长目录路径，仅保留末两级目录供卡片简洁展示 */
function compactPath(fullPath: string): string {
  const parts = fullPath.split(/[\\/]/).filter(Boolean);
  if (parts.length <= 2) return fullPath;
  return `…/${parts.slice(-2).join("/")}`;
}

/**
 * 新建会话工作树选择器（工作流会话 & 普通对话共用）：
 * - 三态切换：主目录 | 新建 Worktree | 复用已有
 * - 主目录模式支持快速切换/创建本地分支
 * - 新建模式支持分组选择本地/远端基准分支、实时模板预览与项目 Worktree 配置摘要
 * - 按 workspaceId 记忆上次用户偏好（不覆盖调用方预选的 existing_path）
 */
export function WorktreeLaunchPicker({
  hostId = LOCAL_HOST_ID,
  workspaceId,
  value,
  onChange,
  hintText,
  onOpenProjectWorktreeConfig,
}: WorktreeLaunchPickerProps) {
  const hostApi = useMemo(() => api.forHost(hostId), [hostId]);
  const [loading, setLoading] = useState(false);
  const [snapshot, setSnapshot] = useState<WorkspaceBranchSnapshot | null>(null);
  const [worktrees, setWorktrees] = useState<WorktreeInfo[]>([]);
  const [config, setConfig] = useState<WorkspaceWorktreeConfig | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);

  // 主目录快捷切换/新建本地分支状态
  const [switchingBranch, setSwitchingBranch] = useState(false);
  const [showNewBranchInput, setShowNewBranchInput] = useState(false);
  const [newMainBranchName, setNewMainBranchName] = useState("");

  // 使用 ref 跟踪最新回调与按 hostId::workspaceId 仅初始化一次偏好，避免渲染循环
  const onChangeRef = useRef(onChange);
  onChangeRef.current = onChange;
  const valueRef = useRef(value);
  valueRef.current = value;
  const initializedWorkspaceRef = useRef<string | null>(null);
  const loadSeqRef = useRef(0);

  const loadWorkspaceData = useCallback(
    async (wsId: string) => {
      if (!wsId) return;
      const seq = ++loadSeqRef.current;
      const scopeKey = `${hostId}::${wsId}`;
      setLoading(true);
      setLoadError(null);
      try {
        const [branchRes, wtRes, cfgRes] = await Promise.all([
          hostApi.listWorkspaceBranches(wsId),
          hostApi.listAllWorktrees(wsId, true),
          hostApi.getWorkspaceWorktreeConfig(wsId),
        ]);
        if (seq !== loadSeqRef.current) return;
        setSnapshot(branchRes);
        setWorktrees(wtRes);
        setConfig(cfgRes);

        const reusable = wtRes.filter(
          (w) => !w.is_main && w.setup_state !== "missing" && w.setup_state !== "removed"
        );
        const defaultBase =
          cfgRes.default_base_branch || branchRes.default_base || branchRes.current_branch || "main";
        const cur = valueRef.current;

        // 非 Git 仓库时自动回落主目录
        if (!branchRes.is_git_repo) {
          if (cur.mode !== "main") {
            onChangeRef.current({ mode: "main" });
          }
          return;
        }

        // 首次进入该主机下 workspace 时按记忆恢复偏好（若外部强制预选了 existing_path 则尊重外部）
        if (initializedWorkspaceRef.current !== scopeKey) {
          initializedWorkspaceRef.current = scopeKey;
          const hasPinnedExisting = cur.mode === "existing" && Boolean(cur.existing_path);
          if (!hasPinnedExisting) {
            const saved = loadSavedMode(hostId, wsId);
            if (saved && saved !== cur.mode) {
              if (saved === "existing") {
                onChangeRef.current({
                  mode: "existing",
                  existing_path: reusable[0]?.path ?? null,
                  branch_name: reusable[0]?.branch ?? null,
                  base_ref: reusable[0]?.base_branch ?? defaultBase,
                });
                return;
              }
              if (saved === "new") {
                onChangeRef.current({
                  mode: "new",
                  base_ref: cur.base_ref || defaultBase,
                  branch_name: cur.branch_name ?? null,
                  hint_text: cur.hint_text ?? null,
                });
                return;
              }
              onChangeRef.current({ mode: "main" });
              return;
            }
          }
        }

        // 若当前是 new 模式且尚未填 base_ref，自动填充推荐基线
        if (cur.mode === "new" && !cur.base_ref) {
          onChangeRef.current({ ...cur, base_ref: defaultBase });
        }
        // 若当前是 existing 模式且尚未选定路径，默认选中首个可用 Worktree
        if (cur.mode === "existing" && !cur.existing_path && reusable.length > 0) {
          onChangeRef.current({
            ...cur,
            existing_path: reusable[0].path,
            branch_name: reusable[0].branch,
            base_ref: reusable[0].base_branch ?? defaultBase,
          });
        }
      } catch (e) {
        if (seq !== loadSeqRef.current) return;
        setLoadError(e instanceof Error ? e.message : String(e));
      } finally {
        if (seq === loadSeqRef.current) {
          setLoading(false);
        }
      }
    },
    [hostId, hostApi]
  );

  useEffect(() => {
    setShowNewBranchInput(false);
    setNewMainBranchName("");
    void loadWorkspaceData(workspaceId);
  }, [workspaceId, loadWorkspaceData]);

  const reusableWorktrees = useMemo(
    () =>
      worktrees.filter(
        (w) => !w.is_main && w.setup_state !== "missing" && w.setup_state !== "removed"
      ),
    [worktrees]
  );

  const mainWorktree = useMemo(
    () => worktrees.find((w) => w.is_main) ?? null,
    [worktrees]
  );

  const mainRunningSessionsCount = useMemo(
    () => (mainWorktree?.bound_sessions ?? []).filter((s) => s.is_running).length,
    [mainWorktree]
  );

  const effectiveDefaultBase = useMemo(
    () =>
      config?.default_base_branch ||
      snapshot?.default_base ||
      snapshot?.current_branch ||
      "main",
    [config?.default_base_branch, snapshot?.default_base, snapshot?.current_branch]
  );

  const localBranchOptions = useMemo<SelectOptionOrGroup[]>(() => {
    if (!snapshot) return [];
    return snapshot.local_branches.map((b) => {
      const occupiedElsewhere =
        Boolean(b.checked_out_in_worktree) &&
        (!mainWorktree || b.checked_out_in_worktree !== mainWorktree.path);
      return {
        value: b.name,
        label: b.name,
        textLabel: b.name,
        disabled: occupiedElsewhere,
        meta: b.is_current
          ? "当前"
          : occupiedElsewhere
          ? "已被 Worktree 检出"
          : b.oid.slice(0, 7),
      };
    });
  }, [snapshot, mainWorktree]);

  const baseRefGroupedOptions = useMemo<SelectOptionOrGroup[]>(() => {
    if (!snapshot) return [];
    const groups: SelectOptionOrGroup[] = [];
    if (snapshot.local_branches.length > 0) {
      groups.push({
        label: "本地分支",
        options: snapshot.local_branches.map((b) => ({
          value: b.name,
          label: b.name,
          textLabel: b.name,
          meta: b.is_current ? "当前" : b.oid.slice(0, 7),
        })),
      });
    }
    if (snapshot.remote_branches.length > 0) {
      groups.push({
        label: "远端分支",
        options: snapshot.remote_branches.map((b) => ({
          value: b.name,
          label: b.name,
          textLabel: b.name,
          meta: b.oid.slice(0, 7),
        })),
      });
    }
    return groups;
  }, [snapshot]);

  const branchPreview = useMemo(
    () =>
      buildBranchTemplatePreview(
        config?.branch_template ?? "zf/{slug}",
        hintText ?? value.hint_text ?? undefined
      ),
    [config?.branch_template, hintText, value.hint_text]
  );

  const handleModeChange = useCallback(
    (nextMode: SessionWorktreeLaunchMode) => {
      saveModePreference(hostId, workspaceId, nextMode);
      if (nextMode === "main") {
        onChange({ mode: "main" });
        return;
      }
      if (nextMode === "new") {
        // 从「复用已有」切回「新建」时清空先前选中的复用分支名，避免误填为新分支名
        const preservedNewBranch = value.mode === "new" ? (value.branch_name ?? null) : null;
        onChange({
          mode: "new",
          base_ref: value.base_ref || effectiveDefaultBase,
          branch_name: preservedNewBranch,
          hint_text: hintText ?? value.hint_text ?? null,
        });
        return;
      }
      const fallback = reusableWorktrees[0] ?? null;
      const keepCurrent = reusableWorktrees.find((w) => w.path === value.existing_path) ?? fallback;
      onChange({
        mode: "existing",
        existing_path: keepCurrent?.path ?? null,
        branch_name: keepCurrent?.branch ?? null,
        base_ref: keepCurrent?.base_branch ?? effectiveDefaultBase,
      });
    },
    [hostId, workspaceId, value, effectiveDefaultBase, hintText, reusableWorktrees, onChange]
  );

  const handleSwitchMainBranch = useCallback(
    async (branchName: string, createNew: boolean) => {
      const clean = branchName.trim();
      if (!clean || switchingBranch) return;
      setSwitchingBranch(true);
      try {
        const res = await hostApi.switchWorkspaceBranch(workspaceId, clean, createNew);
        toast.ok(`主目录已切换至分支 ${res.branch}`, 2200);
        setShowNewBranchInput(false);
        setNewMainBranchName("");
        await loadWorkspaceData(workspaceId);
      } catch (e) {
        toast.err(e instanceof Error ? e.message : String(e), 3200);
      } finally {
        setSwitchingBranch(false);
      }
    },
    [hostApi, workspaceId, switchingBranch, loadWorkspaceData]
  );

  if (!workspaceId) {
    return null;
  }

  // 非 Git 仓库温和说明
  if (snapshot && !snapshot.is_git_repo) {
    return (
      <div className="zf-wt-launch-picker">
        <NoticeBanner tone="neutral" icon={<FolderGit2 size={14} strokeWidth={1.5} />}>
          当前项目目录不是 Git 仓库，会话将自动在项目主目录运行。
        </NoticeBanner>
      </div>
    );
  }

  const sharedCount = config?.shared_directories.length ?? 0;
  const copyCount = config?.copy_paths.length ?? 0;
  const hasSetup = Boolean(config?.setup_command?.trim());

  return (
    <div
      className="zf-wt-launch-picker"
      style={{ display: "flex", flexDirection: "column", gap: 10 }}
    >
      {/* 顶行：标题 + 三态分段控件 + 刷新按钮 */}
      <div
        className="zf-wt-launch-header"
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 8,
          flexWrap: "wrap",
        }}
      >
        <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          <span
            style={{
              fontSize: "var(--zf-text-xs)",
              fontWeight: 500,
              color: "var(--zf-text-secondary)",
              display: "inline-flex",
              alignItems: "center",
              gap: 5,
            }}
          >
            <GitBranch size={13} strokeWidth={1.5} />
            工作目录与分支
          </span>
          <SegmentedControl<SessionWorktreeLaunchMode>
            size="sm"
            value={value.mode}
            onChange={handleModeChange}
            options={[
              { value: "main", label: "主目录" },
              { value: "new", label: "新建 Worktree" },
              {
                value: "existing",
                label: "复用已有",
                count: reusableWorktrees.length > 0 ? reusableWorktrees.length : undefined,
              },
            ]}
          />
        </div>

        <Button
          variant="ghost"
          size="icon"
          disabled={loading}
          title="刷新分支与工作树状态"
          aria-label="刷新分支与工作树状态"
          onClick={() => void loadWorkspaceData(workspaceId)}
        >
          <RefreshCw size={13} strokeWidth={1.5} className={loading ? "zf-spin" : ""} />
        </Button>
      </div>

      {loadError && (
        <NoticeBanner tone="warn" icon={<AlertTriangle size={14} strokeWidth={1.5} />}>
          读取仓库分支信息失败：{loadError}
        </NoticeBanner>
      )}

      {/* 模式一：项目主目录 */}
      {value.mode === "main" && (
        <Card variant="well" padding="sm" className="zf-wt-launch-pane">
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
              <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap", minWidth: 0 }}>
                <span className="zf-text-xs zf-text-muted">当前分支</span>
                <div style={{ minWidth: 180 }}>
                  <Select
                    size="sm"
                    searchable
                    searchPlaceholder="搜索本地分支…"
                    disabled={loading || switchingBranch || !snapshot}
                    value={snapshot?.current_branch ?? ""}
                    placeholder={snapshot?.is_detached ? `HEAD (${snapshot.head_oid.slice(0, 7)})` : "选择本地分支"}
                    options={localBranchOptions}
                    aria-label="切换主目录本地分支"
                    onValueChange={(nextBranch) => {
                      if (nextBranch && nextBranch !== snapshot?.current_branch) {
                        void handleSwitchMainBranch(nextBranch, false);
                      }
                    }}
                  />
                </div>
              </div>

              <Button
                variant="ghost"
                size="xs"
                disabled={loading || switchingBranch}
                onClick={() => setShowNewBranchInput((prev) => !prev)}
              >
                <Plus size={12} strokeWidth={1.5} />
                {showNewBranchInput ? "收起新建" : "新建分支"}
              </Button>
            </div>

            {showNewBranchInput && (
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <div style={{ flex: 1, minWidth: 0 }}>
                  <Input
                    value={newMainBranchName}
                    onChange={(e) => setNewMainBranchName(e.target.value)}
                    placeholder="新分支名"
                    disabled={switchingBranch}
                    onKeyDown={(e) => {
                      if (isImeKeyEvent(e)) return;
                      if (e.key === "Enter" && newMainBranchName.trim()) {
                        e.preventDefault();
                        void handleSwitchMainBranch(newMainBranchName, true);
                      }
                    }}
                  />
                </div>
                <Button
                  variant="secondary"
                  size="sm"
                  loading={switchingBranch}
                  disabled={!newMainBranchName.trim()}
                  onClick={() => void handleSwitchMainBranch(newMainBranchName, true)}
                >
                  创建并切换
                </Button>
              </div>
            )}

            {mainRunningSessionsCount > 0 && (
              <div className="zf-text-2xs zf-text-muted">
                主目录当前有 <span className="zf-tabular">{mainRunningSessionsCount}</span> 个活跃会话；如需并行隔离改代码，建议切换至「新建 Worktree」。
              </div>
            )}
          </div>
        </Card>
      )}

      {/* 模式二：新建独立 Worktree */}
      {value.mode === "new" && (
        <Card variant="well" padding="sm" className="zf-wt-launch-pane">
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1.25fr)",
                gap: 10,
              }}
            >
              <Field label="基准分支">
                <Select
                  size="sm"
                  searchable
                  searchPlaceholder="搜索本地或远端分支…"
                  disabled={loading || !snapshot}
                  value={value.base_ref || effectiveDefaultBase}
                  options={baseRefGroupedOptions}
                  placeholder="选择基准分支"
                  aria-label="选择新建 Worktree 的基准分支"
                  onValueChange={(nextBase) =>
                    onChange({
                      ...value,
                      mode: "new",
                      base_ref: nextBase,
                    })
                  }
                />
              </Field>

              <Field
                label="新分支名（留空自动生成）"
                hint={
                  !value.branch_name?.trim() ? (
                    <span className="zf-mono" title={`按模板 ${config?.branch_template ?? "zf/{slug}"} 预览`}>
                      预览：{branchPreview}
                    </span>
                  ) : undefined
                }
              >
                <Input
                  value={value.branch_name ?? ""}
                  placeholder={branchPreview}
                  onChange={(e) =>
                    onChange({
                      ...value,
                      mode: "new",
                      base_ref: value.base_ref || effectiveDefaultBase,
                      branch_name: e.target.value || null,
                    })
                  }
                />
              </Field>
            </div>

            {/* 项目配置摘要条 */}
            <div
              className="zf-wt-config-summary"
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 8,
                flexWrap: "wrap",
                fontSize: "var(--zf-text-2xs)",
                color: "var(--zf-text-muted)",
              }}
            >
              <span className="zf-tabular">
                共享目录 {sharedCount} 项 · 额外拷贝 {copyCount} 项（自动叠加 .worktreeinclude）· Setup{" "}
                {hasSetup ? "已配置" : "未配置"}
              </span>
              {onOpenProjectWorktreeConfig && (
                <Button
                  variant="ghost"
                  size="xs"
                  onClick={onOpenProjectWorktreeConfig}
                >
                  <Settings2 size={12} strokeWidth={1.5} />
                  项目 Worktree 配置
                </Button>
              )}
            </div>
          </div>
        </Card>
      )}

      {/* 模式三：复用已有 Worktree */}
      {value.mode === "existing" && (
        <Card variant="well" padding="sm" className="zf-wt-launch-pane">
          {reusableWorktrees.length === 0 ? (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: 10,
                flexWrap: "wrap",
                padding: "4px 2px",
              }}
            >
              <span className="zf-text-xs zf-text-muted">
                当前项目暂无可复用的独立 Worktree。
              </span>
              <Button
                variant="secondary"
                size="xs"
                onClick={() => handleModeChange("new")}
              >
                <Plus size={12} strokeWidth={1.5} />
                切换为新建 Worktree
              </Button>
            </div>
          ) : (
            <div
              className="zf-wt-existing-list"
              role="radiogroup"
              aria-label="选择要复用的已有 Worktree"
              style={{ display: "flex", flexDirection: "column", gap: 6, maxHeight: 200, overflowY: "auto" }}
            >
              {reusableWorktrees.map((wt) => {
                const selected = value.existing_path === wt.path;
                const boundCount = wt.bound_sessions?.length ?? (wt.flow_id ? 1 : 0);
                return (
                  <Card
                    key={wt.path}
                    as="button"
                    variant="tile"
                    padding="xs"
                    radius="md"
                    interactive
                    selected={selected}
                    role="radio"
                    aria-checked={selected}
                    className="zf-wt-existing-item"
                    style={{ textAlign: "left", width: "100%" }}
                    onClick={() =>
                      onChange({
                        mode: "existing",
                        existing_path: wt.path,
                        branch_name: wt.branch,
                        base_ref: wt.base_branch ?? effectiveDefaultBase,
                      })
                    }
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
                      <div style={{ display: "inline-flex", alignItems: "center", gap: 6, minWidth: 0 }}>
                        <GitBranch size={13} strokeWidth={1.5} className="zf-text-muted" />
                        <span
                          className="zf-mono"
                          style={{
                            fontSize: "var(--zf-text-xs)",
                            fontWeight: 500,
                            color: "var(--zf-text-primary)",
                          }}
                        >
                          {wt.branch || "(detached)"}
                        </span>
                        <Badge variant="neutral">
                          {wt.is_zeroflow ? "托管" : "外部"}
                        </Badge>
                      </div>

                      <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                        {wt.dirty_files_count > 0 && (
                          <Badge variant="warn" mono className="zf-tabular">
                            {wt.dirty_files_count} 未提交
                          </Badge>
                        )}
                        {boundCount > 0 && (
                          <Badge variant="neutral" className="zf-tabular">
                            {boundCount} 会话
                          </Badge>
                        )}
                      </div>
                    </div>

                    <div
                      className="zf-mono zf-text-2xs zf-text-muted"
                      style={{ marginTop: 4 }}
                      title={wt.path}
                    >
                      {compactPath(wt.path)}
                      {wt.base_branch ? ` · 基于 ${wt.base_branch}` : ""}
                    </div>
                  </Card>
                );
              })}
            </div>
          )}
        </Card>
      )}
    </div>
  );
}

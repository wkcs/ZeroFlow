import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Copy,
  FolderOpen,
  GitBranch,
  Info,
  RotateCcw,
  Save,
} from "lucide-react";
import { api, isTauriEnv } from "../../api";
import type { WorktreeGlobalSettings } from "../../types";
import {
  Button,
  Card,
  Checkbox,
  Field,
  Input,
  NoticeBanner,
  toast,
} from "../ui";

export interface WorktreeSettingsPaneProps {
  isRemote?: boolean;
}

/**
 * 全局设置「常规 → Worktree」配置面板：
 * - 配置全局 Worktree 存放根目录（留空回落 `$ZEROFLOW_HOME/worktrees`）
 * - 清晰展示当前生效路径，支持原生目录选择与恢复默认
 * - 控制是否在「运维与度量 → Worktree」总池中默认展示外部手动创建的工作树
 */
export function WorktreeSettingsPane({ isRemote = false }: WorktreeSettingsPaneProps) {
  const [settings, setSettings] = useState<WorktreeGlobalSettings | null>(null);
  const [rootDirDraft, setRootDirDraft] = useState("");
  const [showExternal, setShowExternal] = useState(true);
  const [loading, setLoading] = useState(true);
  const [saving, setSaving] = useState(false);
  const [copiedEffective, setCopiedEffective] = useState(false);

  const loadSettings = useCallback(async () => {
    setLoading(true);
    try {
      const data = await api.getWorktreeGlobalSettings();
      setSettings(data);
      setRootDirDraft(data.root_dir ?? "");
      setShowExternal(data.show_external_worktrees);
    } catch (e) {
      toast.err(`加载全局 Worktree 设置失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void loadSettings();
  }, [loadSettings]);

  const persist = useCallback(
    async (nextRootDir: string | null, nextShowExternal: boolean, successMsg: string) => {
      if (saving) return;
      setSaving(true);
      try {
        const saved = await api.saveWorktreeGlobalSettings({
          root_dir: nextRootDir,
          effective_root_dir: settings?.effective_root_dir ?? "",
          show_external_worktrees: nextShowExternal,
        });
        setSettings(saved);
        setRootDirDraft(saved.root_dir ?? "");
        setShowExternal(saved.show_external_worktrees);
        toast.ok(successMsg);
      } catch (e) {
        toast.err(`保存 Worktree 设置失败：${e instanceof Error ? e.message : String(e)}`);
      } finally {
        setSaving(false);
      }
    },
    [saving, settings?.effective_root_dir]
  );

  const handleBrowseRootDir = useCallback(async () => {
    if (isRemote || !isTauriEnv()) return;
    try {
      const picked = await open({ directory: true, multiple: false });
      if (typeof picked === "string" && picked.trim()) {
        setRootDirDraft(picked.trim());
      }
    } catch (e) {
      toast.err(`选择目录失败：${e instanceof Error ? e.message : String(e)}`);
    }
  }, [isRemote]);

  const handleSaveRootDir = useCallback(() => {
    const clean = rootDirDraft.trim();
    void persist(
      clean.length > 0 ? clean : null,
      showExternal,
      clean.length > 0
        ? "已更新全局 Worktree 存放根目录"
        : "已恢复默认 Worktree 存放根目录"
    );
  }, [rootDirDraft, showExternal, persist]);

  const handleResetDefaultRoot = useCallback(() => {
    setRootDirDraft("");
    void persist(null, showExternal, "已恢复默认 Worktree 存放根目录");
  }, [showExternal, persist]);

  const handleToggleExternal = useCallback(
    (checked: boolean) => {
      setShowExternal(checked);
      const savedRoot = settings?.root_dir ?? null;
      void persist(
        savedRoot,
        checked,
        checked
          ? "已开启在 Worktree 总池默认显示外部工作树"
          : "已关闭在 Worktree 总池默认显示外部工作树"
      );
    },
    [persist, settings?.root_dir]
  );

  const handleCopyEffectiveDir = useCallback(async () => {
    const target = settings?.effective_root_dir;
    if (!target) return;
    try {
      await navigator.clipboard.writeText(target);
      setCopiedEffective(true);
      toast.ok("已复制生效目录路径", 1800);
      window.setTimeout(() => setCopiedEffective(false), 1600);
    } catch {
      toast.err("复制路径失败", 2200);
    }
  }, [settings?.effective_root_dir]);

  const normalizedDraft = rootDirDraft.trim();
  const normalizedSaved = (settings?.root_dir ?? "").trim();
  const rootDirty = normalizedDraft !== normalizedSaved;
  const hasCustomRoot = Boolean(normalizedDraft || normalizedSaved);
  const canBrowseLocal = isTauriEnv() && !isRemote;

  if (loading && !settings) {
    return (
      <Card variant="well" padding="lg">
        <div className="zf-wt-settings-loading">正在加载 Worktree 全局设置…</div>
      </Card>
    );
  }

  return (
    <div className="zf-wt-settings-pane">
      <Card padding="md" className="zf-wt-settings-card">
        <Field
          label="全局 Worktree 存放根目录"
          hint="留空则默认使用 $ZEROFLOW_HOME/worktrees，新建的托管工作树将按 <项目名>/<工作树名> 集中存放。"
        >
          <div className="zf-wt-settings-root-row">
            <Input
              className="zf-mono"
              value={rootDirDraft}
              disabled={saving}
              placeholder="$ZEROFLOW_HOME/worktrees（默认）"
              aria-label="全局 Worktree 存放根目录"
              onChange={(e) => setRootDirDraft(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && rootDirty && !saving) {
                  e.preventDefault();
                  handleSaveRootDir();
                }
              }}
            />
            <Button
              variant="secondary"
              size="sm"
              disabled={saving || !canBrowseLocal}
              title={
                isRemote
                  ? "远端模式下请直接输入远端主机绝对路径"
                  : !isTauriEnv()
                  ? "浏览器预览模式暂不支持系统目录选择器，可直接输入路径"
                  : "选择本地根目录"
              }
              onClick={() => void handleBrowseRootDir()}
            >
              <FolderOpen size={13} strokeWidth={1.5} />
              <span>浏览选择</span>
            </Button>
            <Button
              variant="ghost"
              size="sm"
              disabled={saving || !hasCustomRoot}
              title="恢复为默认的 $ZEROFLOW_HOME/worktrees"
              onClick={handleResetDefaultRoot}
            >
              <RotateCcw size={13} strokeWidth={1.5} />
              <span>恢复默认</span>
            </Button>
            <Button
              variant={rootDirty ? "primary" : "secondary"}
              size="sm"
              disabled={saving || !rootDirty}
              onClick={handleSaveRootDir}
            >
              <Save size={13} strokeWidth={1.5} />
              <span>{saving ? "保存中…" : "保存"}</span>
            </Button>
          </div>
        </Field>

        <div className="zf-wt-settings-effective">
          <div className="zf-wt-settings-effective-label">
            <GitBranch size={13} strokeWidth={1.5} aria-hidden="true" />
            <span>当前生效根目录</span>
          </div>
          <div className="zf-wt-settings-effective-value">
            <code
              className="zf-mono zf-wt-settings-effective-path"
              title={settings?.effective_root_dir || "$ZEROFLOW_HOME/worktrees"}
            >
              {settings?.effective_root_dir || "$ZEROFLOW_HOME/worktrees"}
            </code>
            <Button
              variant="ghost"
              size="icon"
              disabled={!settings?.effective_root_dir}
              title="复制生效目录路径"
              aria-label="复制生效目录路径"
              onClick={() => void handleCopyEffectiveDir()}
            >
              {copiedEffective ? (
                <Check size={12} strokeWidth={1.75} />
              ) : (
                <Copy size={12} strokeWidth={1.5} />
              )}
            </Button>
          </div>
        </div>
      </Card>

      <Card padding="md" className="zf-wt-settings-card">
        <Checkbox
          checked={showExternal}
          disabled={saving}
          onChange={handleToggleExternal}
          label="在 Worktree 总池中默认显示外部手动创建的工作树"
          description="开启后，「运维与度量 → Worktree」将自动纳入任意路径下通过命令行或 IDE 手动创建的 git worktree，方便统一查看状态、复用会话与安全清理。"
        />
      </Card>

      <NoticeBanner tone="neutral" icon={<Info size={14} strokeWidth={1.5} />}>
        ZeroFlow 会自动兼容识别历史嵌套目录（<code className="zf-inline-code">.zeroflow/worktrees</code>）与外部任意路径下的{" "}
        <code className="zf-inline-code">git worktree</code>；修改全局存放根目录仅作用于后续新建的托管工作树，不会移动或删除已有目录。
      </NoticeBanner>
    </div>
  );
}

import { useCallback, useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Copy,
  FolderOpen,
  GitBranch,
  RotateCcw,
  Save,
} from "lucide-react";
import { api, isTauriEnv } from "../../api";
import { isImeKeyEvent } from "../../utils/ime";
import type { WorktreeGlobalSettings } from "../../types";
import {
  Button,
  Card,
  Field,
  Input,
  SwitchRow,
  toast,
} from "../ui";

export interface WorktreeSettingsPaneProps {
  isRemote?: boolean;
}

/**
 * 全局设置「常规 → Worktree」配置面板：
 * - 配置全局 Worktree 存放根目录（留空回落 `$ZEROFLOW_HOME/worktrees`）
 * - 控制是否在 Worktree 总池中默认展示外部手动创建的工作树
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
      toast.err(`加载 Worktree 设置失败：${e instanceof Error ? e.message : String(e)}`);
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
        toast.err(`保存失败：${e instanceof Error ? e.message : String(e)}`);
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
      clean.length > 0 ? "已保存存放根目录" : "已恢复默认根目录"
    );
  }, [rootDirDraft, showExternal, persist]);

  const handleResetDefaultRoot = useCallback(() => {
    setRootDirDraft("");
    void persist(null, showExternal, "已恢复默认根目录");
  }, [showExternal, persist]);

  const handleToggleExternal = useCallback(
    (checked: boolean) => {
      setShowExternal(checked);
      const savedRoot = settings?.root_dir ?? null;
      void persist(
        savedRoot,
        checked,
        checked ? "已开启显示外部工作树" : "已隐藏外部工作树"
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
      toast.ok("已复制路径", 1800);
      window.setTimeout(() => setCopiedEffective(false), 1600);
    } catch {
      toast.err("复制失败", 2200);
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
        <div className="zf-wt-settings-loading">正在加载设置…</div>
      </Card>
    );
  }

  return (
    <div className="zf-wt-settings-pane">
      <Card padding="md" className="zf-settings-group-card">
        <Field label="存放根目录" hint="仅作用于新建工作树，不迁移已有目录">
          <div className="zf-wt-settings-root-row">
            <Input
              className="zf-mono"
              value={rootDirDraft}
              disabled={saving}
              placeholder="$ZEROFLOW_HOME/worktrees"
              aria-label="全局 Worktree 存放根目录"
              onChange={(e) => setRootDirDraft(e.target.value)}
              onKeyDown={(e) => {
                if (isImeKeyEvent(e)) return;
                if (e.key === "Enter" && rootDirty && !saving) {
                  e.preventDefault();
                  handleSaveRootDir();
                }
              }}
            />
            {canBrowseLocal && (
              <Button
                variant="secondary"
                size="sm"
                disabled={saving}
                onClick={() => void handleBrowseRootDir()}
              >
                <FolderOpen size={13} strokeWidth={1.5} />
                <span>浏览</span>
              </Button>
            )}
            {hasCustomRoot && (
              <Button
                variant="ghost"
                size="sm"
                disabled={saving}
                onClick={handleResetDefaultRoot}
              >
                <RotateCcw size={13} strokeWidth={1.5} />
                <span>恢复默认</span>
              </Button>
            )}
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
            <span>生效路径</span>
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
              title="复制生效路径"
              aria-label="复制生效路径"
              onClick={() => void handleCopyEffectiveDir()}
            >
              {copiedEffective ? (
                <Check size={12} strokeWidth={1.5} />
              ) : (
                <Copy size={12} strokeWidth={1.5} />
              )}
            </Button>
          </div>
        </div>

        <div className="zf-settings-divider" />

        <SwitchRow
          label="显示外部 Worktree"
          description="纳入命令行或 IDE 手动创建的工作树"
          checked={showExternal}
          disabled={saving}
          onChange={handleToggleExternal}
        />
      </Card>
    </div>
  );
}

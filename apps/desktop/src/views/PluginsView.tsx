import { useState } from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  Download,
  FolderInput,
  Lock,
  Power,
  Puzzle,
  RefreshCw,
  Trash2,
  Upload,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import { Badge, Button, Card, EmptyState, Modal, SegmentedControl, toast } from "../components/ui";
import type { PluginDescriptor } from "../types";

interface Props {
  plugins: PluginDescriptor[];
  onUpdated: (next: PluginDescriptor[]) => void;
  onAssetsChanged?: () => Promise<void>;
  isRemote?: boolean;
  remoteLabel?: string | null;
}

const CATEGORY_LABELS: Record<string, string> = {
  all: "全部",
  asset: "资产插件",
  runtime_adapter: "运行时",
  hook: "Hook",
  vcs: "VCS",
  checker: "检查",
  market: "市场",
  notifier: "通知",
};

export function PluginsView({
  plugins,
  onUpdated,
  onAssetsChanged,
  isRemote = false,
  remoteLabel,
}: Props) {
  const [category, setCategory] = useState("all");
  const [loading, setLoading] = useState(false);
  const [importModalOpen, setImportModalOpen] = useState(false);
  const [remotePickerMode, setRemotePickerMode] = useState<"file" | "directory" | null>(null);
  const [overwriteConfirm, setOverwriteConfirm] = useState<{
    sourcePath: string;
    message: string;
  } | null>(null);
  const [uninstallTarget, setUninstallTarget] = useState<PluginDescriptor | null>(null);

  const filtered =
    category === "all" ? plugins : plugins.filter((p) => p.category === category);

  const handleRefresh = async () => {
    setLoading(true);
    try {
      const list = await api.listPlugins();
      onUpdated(list);
      if (onAssetsChanged) await onAssetsChanged();
    } finally {
      setLoading(false);
    }
  };

  const doImport = async (sourcePath: string, overwrite = false) => {
    setLoading(true);
    try {
      const imported = await api.importAssetPlugin(sourcePath, overwrite);
      await handleRefresh();
      setImportModalOpen(false);
      setOverwriteConfirm(null);
      toast.ok(
        `已导入资产插件「${imported.name}」(${imported.plugin_id}@${imported.version})：${imported.workflow_count} 工作流 / ${imported.agent_count} 智能体 / ${imported.skill_count} Skill / ${imported.mcp_count} MCP`
      );
    } catch (e) {
      const msg = String(e);
      if (msg.includes("PLUGIN_EXISTS:")) {
        setOverwriteConfirm({
          sourcePath,
          message: msg.replace(/^.*PLUGIN_EXISTS:/, "").trim(),
        });
      } else {
        toast.err(msg);
      }
    } finally {
      setLoading(false);
    }
  };

  const handlePickImport = async (mode: "file" | "directory") => {
    if (isRemote) {
      setRemotePickerMode(mode);
      return;
    }
    if (!isTauriEnv()) {
      toast.warn("请在桌面端中选择本地资产插件包或目录");
      return;
    }
    const picked = await open(
      mode === "directory"
        ? { directory: true, multiple: false, title: "选择包含 zfw.toml 的资产插件目录" }
        : {
            directory: false,
            multiple: false,
            title: "选择资产插件包 (.zfw)",
            filters: [{ name: "ZeroFlow 资产插件", extensions: ["zfw", "zfa"] }],
          }
    );
    if (typeof picked === "string" && picked.trim()) {
      await doImport(picked);
    }
  };

  const handleToggleAsset = async (plugin: PluginDescriptor) => {
    const nextEnabled = plugin.state !== "Active";
    setLoading(true);
    try {
      await api.toggleAssetPlugin(plugin.name, nextEnabled);
      await handleRefresh();
      toast.ok(`${nextEnabled ? "已启用" : "已停用"}资产插件 ${plugin.name}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setLoading(false);
    }
  };

  const handleExportAsset = async (plugin: PluginDescriptor) => {
    if (isRemote) {
      const path = window.prompt(
        `输入远端导出路径（.zfw）：`,
        `~/${plugin.name}-${plugin.version}.zfw`
      );
      if (!path?.trim()) return;
      setLoading(true);
      try {
        const res = await api.exportAssetPlugin(plugin.name, path.trim());
        toast.ok(`已导出至远端：${res.output_path}`);
      } catch (e) {
        toast.err(String(e));
      } finally {
        setLoading(false);
      }
      return;
    }
    if (!isTauriEnv()) {
      toast.warn("请在桌面端中执行导出");
      return;
    }
    const outPath = await save({
      title: `导出资产插件 ${plugin.name}`,
      defaultPath: `${plugin.name}-${plugin.version}.zfw`,
      filters: [{ name: "ZeroFlow 资产插件", extensions: ["zfw"] }],
    });
    if (!outPath) return;
    setLoading(true);
    try {
      const res = await api.exportAssetPlugin(plugin.name, outPath);
      toast.ok(
        `已导出 ${res.plugin_id}@${res.version} -> ${res.output_path}（${res.workflow_count} 工作流 / ${res.agent_count} 智能体）`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setLoading(false);
    }
  };

  const handleConfirmUninstall = async () => {
    if (!uninstallTarget) return;
    setLoading(true);
    try {
      await api.uninstallAssetPlugin(uninstallTarget.name);
      setUninstallTarget(null);
      await handleRefresh();
      toast.ok(`已卸载资产插件 ${uninstallTarget.name}`);
    } catch (e) {
      toast.err(String(e));
      setUninstallTarget(null);
    } finally {
      setLoading(false);
    }
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <Puzzle size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">插件</h2>
          <Badge variant="neutral" className="zf-tabular">
            {plugins.length}
          </Badge>
        </div>

        <div className="zf-view-actions">
          <Button
            variant="primary"
            size="sm"
            disabled={loading}
            onClick={() => setImportModalOpen(true)}
          >
            <Download size={14} /> 导入资产插件
          </Button>
          <Button
            variant="secondary"
            size="sm"
            disabled={loading}
            onClick={() => void handleRefresh()}
          >
            <RefreshCw size={14} className={loading ? "zf-spin" : ""} /> 刷新
          </Button>
        </div>
      </div>

      <div>
        <SegmentedControl<string>
          value={category}
          onChange={setCategory}
          options={Object.entries(CATEGORY_LABELS).map(([value, label]) => ({
            value,
            label,
            count:
              value === "all"
                ? plugins.length
                : plugins.filter((p) => p.category === value).length,
          }))}
        />
      </div>

      {filtered.length === 0 ? (
        <EmptyState icon={<Puzzle size={18} />} title="暂无插件" />
      ) : (
        <div className="zf-card-grid">
          {filtered.map((p) => {
            const isAsset = p.category === "asset";
            const isOfficial = p.attributes?.origin === "official";
            const isActive = p.state === "Active";
            const displayName = p.attributes?.display_name || p.name;
            return (
              <Card
                key={`${p.category}:${p.name}`}
                variant="subtle"
                padding="md"
                style={{ display: "flex", flexDirection: "column", gap: 8 }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                  <div style={{ display: "flex", flexDirection: "column", minWidth: 0 }}>
                    <strong style={{ fontSize: "var(--zf-text-sm)" }}>{displayName}</strong>
                    {displayName !== p.name && (
                      <code className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
                        {p.name}
                      </code>
                    )}
                  </div>
                  <Badge variant={isActive ? "ok" : "warn"} dot>
                    {p.state}
                  </Badge>
                </div>

                <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                  <Badge variant="accent">
                    {CATEGORY_LABELS[p.category] ?? p.category}
                  </Badge>
                  <Badge variant="neutral" mono>
                    v{p.version}
                  </Badge>
                  {isAsset && (
                    <Badge variant="info">
                      <Lock size={9} /> {isOfficial ? "官方" : "导入"} · {p.name}:
                    </Badge>
                  )}
                </div>

                <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)", lineHeight: 1.55 }}>
                  {p.description}
                </div>

                <div style={{ display: "flex", gap: 5, flexWrap: "wrap", paddingTop: 6, borderTop: "1px solid var(--zf-border-subtle)" }}>
                  {p.interfaces.map((iface) => (
                    <Badge key={iface} variant="neutral" mono>
                      {iface}
                    </Badge>
                  ))}
                </div>

                {isAsset && (
                  <div className="zf-plugin-card-actions">
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={loading}
                      onClick={() => void handleToggleAsset(p)}
                    >
                      <Power size={12} /> {isActive ? "停用" : "启用"}
                    </Button>
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={loading}
                      onClick={() => void handleExportAsset(p)}
                    >
                      <Upload size={12} /> 导出 .zfw
                    </Button>
                    {!isOfficial && (
                      <Button
                        variant="danger"
                        size="xs"
                        disabled={loading}
                        onClick={() => setUninstallTarget(p)}
                      >
                        <Trash2 size={12} /> 卸载
                      </Button>
                    )}
                  </div>
                )}
              </Card>
            );
          })}
        </div>
      )}

      <Modal
        open={importModalOpen}
        onClose={() => setImportModalOpen(false)}
        title="导入资产插件"
        subtitle="支持自包含 .zfw 归档包或包含 zfw.toml 的插件目录（自动以插件名建立命名空间隔离）"
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <Button
            variant="primary"
            disabled={loading}
            onClick={() => void handlePickImport("file")}
          >
            <Download size={14} /> 导入 .zfw 插件包文件
          </Button>
          <Button
            variant="secondary"
            disabled={loading}
            onClick={() => void handlePickImport("directory")}
          >
            <FolderInput size={14} /> 导入未打包资产插件目录
          </Button>
        </div>
      </Modal>

      <Modal
        open={overwriteConfirm !== null}
        onClose={() => setOverwriteConfirm(null)}
        title="确认覆盖已安装插件"
        footer={
          <>
            <Button variant="ghost" onClick={() => setOverwriteConfirm(null)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={loading}
              onClick={() =>
                overwriteConfirm && void doImport(overwriteConfirm.sourcePath, true)
              }
            >
              覆盖升级
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          {overwriteConfirm?.message}
        </div>
      </Modal>

      <Modal
        open={uninstallTarget !== null}
        onClose={() => setUninstallTarget(null)}
        title="卸载资产插件"
        footer={
          <>
            <Button variant="ghost" onClick={() => setUninstallTarget(null)}>
              取消
            </Button>
            <Button
              variant="danger"
              disabled={loading}
              onClick={() => void handleConfirmUninstall()}
            >
              确认卸载
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定卸载资产插件{" "}
          <strong className="zf-mono">
            {uninstallTarget?.name}@{uninstallTarget?.version}
          </strong>
          ？卸载将同时移除其命名空间下的全部工作流、智能体、Skill 与 MCP（不会影响已创建的运行实例快照）。
        </div>
      </Modal>

      {isRemote && remotePickerMode && (
        <RemotePathPickerModal
          open={true}
          onClose={() => setRemotePickerMode(null)}
          mode={remotePickerMode}
          title={
            remotePickerMode === "directory"
              ? "选择远端资产插件目录（含 zfw.toml）"
              : "选择远端 .zfw 资产插件包"
          }
          hostLabel={remoteLabel ?? undefined}
          onSelect={(picked) => {
            setRemotePickerMode(null);
            void doImport(picked);
          }}
        />
      )}
    </div>
  );
}

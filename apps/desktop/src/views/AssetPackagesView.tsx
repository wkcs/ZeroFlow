import { useEffect, useMemo, useState } from "react";
import { open, save } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  Bot,
  Compass,
  Download,
  FileText,
  FolderInput,
  Globe,
  Lock,
  Package,
  Plug,
  Power,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
  Upload,
  Workflow,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import { isValidSlug } from "../components/studio/studioModel";
import {
  Badge,
  Button,
  Card,
  CardDescription,
  CardFooter,
  CardHeader,
  Checkbox,
  EmptyState,
  Field,
  Input,
  Modal,
  PageHeader,
  Panel,
  PanelBody,
  Section,
  SegmentedControl,
  Select,
  Textarea,
  toast,
} from "../components/ui";
import { useI18n } from "../i18n";
import type {
  AssetMarketCatalog,
  AssetPluginSummary,
  SharedMcpServer,
  SharedSkill,
} from "../types";

export type AssetJumpTargetTab = "workflows" | "agents" | "skills" | "mcps" | "templates";

interface Props {
  catalog: AssetMarketCatalog;
  sharedSkills: SharedSkill[];
  sharedMcps: SharedMcpServer[];
  isRemote?: boolean;
  remoteLabel?: string | null;
  highlightPluginId?: string | null;
  onRefreshAssets: () => Promise<void>;
  onJumpToAssetTab?: (tab: AssetJumpTargetTab, pluginId: string) => void;
}

type PackageSubTab = "installed" | "discover";
type OriginFilter = "all" | "official" | "imported";
type ExportModeTab = "plugin" | "custom";

interface ExportCheckItem {
  id: string;
  name: string;
  meta?: string;
}

/** 导出弹窗内的单个资产分组：标题行 + 已选/总数元信息 */
function ExportPicker({
  label,
  selected,
  total,
  hint,
  children,
}: {
  label: string;
  selected: number;
  total: number;
  hint?: string;
  children: React.ReactNode;
}) {
  return (
    <div className="zf-export-picker">
      <div className="zf-export-picker-head">
        <span className="zf-export-picker-label">{label}</span>
        {total > 0 && (
          <span className="zf-export-picker-count zf-tabular">
            {selected}/{total}
          </span>
        )}
      </div>
      {children}
      {hint && <span className="zf-export-hint">{hint}</span>}
    </div>
  );
}

/** 导出弹窗资产勾选列表：空态只留安静文案，非空时为带发丝线的紧凑滚动列表 */
function ExportCheckList({
  items,
  selectedIds,
  onToggle,
  emptyText,
}: {
  items: ExportCheckItem[];
  selectedIds: string[];
  onToggle: (id: string) => void;
  emptyText: string;
}) {
  if (items.length === 0) {
    return <div className="zf-export-empty">{emptyText}</div>;
  }
  return (
    <div className="zf-export-check-list">
      {items.map((item) => (
        <div key={item.id} className="zf-export-check-row">
          <Checkbox
            checked={selectedIds.includes(item.id)}
            onChange={() => onToggle(item.id)}
            label={item.name}
          />
          {item.meta && (
            <code className="zf-export-check-meta zf-mono zf-truncate" title={item.meta}>
              {item.meta}
            </code>
          )}
        </div>
      ))}
    </div>
  );
}

/**
 * 资产包管理与在线市场承接页：
 * -「已安装」：统一管理全部 .zfw 资产包（导入 / 导出 / 自定义打包 / 启停 / 卸载 / 资产清单跳转）
 * -「探索发现」：预留在线市场架构，承接后续远程 Registry 发现与一键安装
 */
export function AssetPackagesView({
  catalog,
  sharedSkills,
  sharedMcps,
  isRemote = false,
  remoteLabel,
  highlightPluginId,
  onRefreshAssets,
  onJumpToAssetTab,
}: Props) {
  const { t } = useI18n();
  const [subTab, setSubTab] = useState<PackageSubTab>("installed");
  const [originFilter, setOriginFilter] = useState<OriginFilter>("all");
  const [query, setQuery] = useState("");
  const [discoverQuery, setDiscoverQuery] = useState("");
  const [discoverCategory, setDiscoverCategory] = useState("all");
  const [busy, setBusy] = useState(false);

  // 导入 / 覆盖确认 / 卸载弹窗
  const [importModalOpen, setImportModalOpen] = useState(false);
  const [remotePickerMode, setRemotePickerMode] = useState<"file" | "directory" | null>(null);
  const [overwriteConfirm, setOverwriteConfirm] = useState<{
    sourcePath: string;
    message: string;
  } | null>(null);
  const [uninstallTarget, setUninstallTarget] = useState<AssetPluginSummary | null>(null);

  // 导出 / 自定义打包弹窗
  const [exportModalOpen, setExportModalOpen] = useState(false);
  const [exportMode, setExportMode] = useState<ExportModeTab>("plugin");
  const [exportPluginId, setExportPluginId] = useState("");
  const [expId, setExpId] = useState("");
  const [expName, setExpName] = useState("");
  const [expVersion, setExpVersion] = useState("1.0.0");
  const [expDesc, setExpDesc] = useState("");
  const [expWfIds, setExpWfIds] = useState<string[]>([]);
  const [expAgentIds, setExpAgentIds] = useState<string[]>([]);
  const [expSkillIds, setExpSkillIds] = useState<string[]>([]);
  const [expMcpIds, setExpMcpIds] = useState<string[]>([]);
  const [expTemplateIds, setExpTemplateIds] = useState<string[]>([]);

  useEffect(() => {
    if (highlightPluginId) {
      setSubTab("installed");
      setOriginFilter("all");
      setQuery(highlightPluginId);
    }
  }, [highlightPluginId]);

  const pluginMap = useMemo(() => {
    const map = new Map<string, AssetPluginSummary>();
    for (const p of catalog.plugins) map.set(p.plugin_id, p);
    return map;
  }, [catalog.plugins]);

  const filteredPlugins = useMemo(() => {
    const q = query.trim().toLowerCase();
    return catalog.plugins.filter((p) => {
      if (originFilter === "official" && p.origin !== "official") return false;
      if (originFilter === "imported" && p.origin === "official") return false;
      if (!q) return true;
      return (
        p.plugin_id.toLowerCase().includes(q) ||
        p.name.toLowerCase().includes(q) ||
        p.description.toLowerCase().includes(q) ||
        p.publisher.toLowerCase().includes(q) ||
        p.tags.some((tag) => tag.toLowerCase().includes(q))
      );
    });
  }, [catalog.plugins, originFilter, query]);

  const customWorkflowsForExport = useMemo(
    () => catalog.workflows.filter((w) => !w.readonly && !w.plugin_id),
    [catalog.workflows]
  );
  const customAgentsForExport = useMemo(
    () => catalog.agents.filter((a) => a.source_kind === "custom"),
    [catalog.agents]
  );
  const customSkillsForExport = useMemo(
    () => sharedSkills.filter((s) => s.source !== "builtin" && s.source !== "plugin" && !s.plugin_id),
    [sharedSkills]
  );
  const customMcpsForExport = useMemo(
    () =>
      sharedMcps.filter(
        (m) =>
          m.id !== "zeroflow-ui" &&
          m.id !== "zeroflow-core" &&
          m.source !== "builtin" &&
          m.source !== "plugin" &&
          !m.plugin_id
      ),
    [sharedMcps]
  );
  const templatesForExport = useMemo(() => {
    const custom = catalog.templates.filter((tpl) => !tpl.readonly && !tpl.plugin_id);
    const others = catalog.templates.filter((tpl) => tpl.readonly || Boolean(tpl.plugin_id));
    return [...custom, ...others];
  }, [catalog.templates]);

  const handleRefresh = async () => {
    setBusy(true);
    try {
      await onRefreshAssets();
    } finally {
      setBusy(false);
    }
  };

  const doImport = async (sourcePath: string, overwrite = false) => {
    setBusy(true);
    try {
      const imported = await api.importAssetPlugin(sourcePath, overwrite);
      await onRefreshAssets();
      setImportModalOpen(false);
      setOverwriteConfirm(null);
      toast.ok(
        `已导入资产包「${imported.name}」(${imported.plugin_id}@${imported.version})：${imported.workflow_count} 工作流 / ${imported.agent_count} 智能体 / ${imported.skill_count} 技能 / ${imported.mcp_count} MCP / ${imported.template_count} 模板`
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
      setBusy(false);
    }
  };

  const handlePickImport = async (mode: "file" | "directory") => {
    if (isRemote) {
      setRemotePickerMode(mode);
      return;
    }
    if (!isTauriEnv()) {
      toast.warn("请在桌面端中选择本地资产包或目录");
      return;
    }
    const picked = await open(
      mode === "directory"
        ? { directory: true, multiple: false, title: "选择包含 zfw.toml 的资产包目录" }
        : {
            directory: false,
            multiple: false,
            title: "选择资产包 (.zfw)",
            filters: [{ name: "ZeroFlow 资产包", extensions: ["zfw", "zfa"] }],
          }
    );
    if (typeof picked === "string" && picked.trim()) {
      await doImport(picked);
    }
  };

  const handleToggle = async (pkg: AssetPluginSummary) => {
    const nextEnabled = !pkg.enabled;
    setBusy(true);
    try {
      await api.toggleAssetPlugin(pkg.plugin_id, nextEnabled);
      await onRefreshAssets();
      toast.ok(`${nextEnabled ? "已启用" : "已停用"}资产包 ${pkg.name}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleExportSingle = async (pkg: AssetPluginSummary) => {
    let outPath: string | null = null;
    if (isRemote) {
      outPath =
        window.prompt(
          "请输入远端导出路径（.zfw）：",
          `~/${pkg.plugin_id}-${pkg.version}.zfw`
        ) ?? null;
    } else if (isTauriEnv()) {
      outPath = await save({
        title: `导出资产包 ${pkg.name}`,
        defaultPath: `${pkg.plugin_id}-${pkg.version}.zfw`,
        filters: [{ name: "ZeroFlow 资产包", extensions: ["zfw"] }],
      });
    } else {
      toast.warn("请在桌面端中执行导出");
      return;
    }
    if (!outPath?.trim()) return;
    setBusy(true);
    try {
      const res = await api.exportAssetPlugin(pkg.plugin_id, outPath.trim());
      toast.ok(
        `已导出 ${res.plugin_id}@${res.version} -> ${res.output_path}（${res.workflow_count} 工作流 / ${res.agent_count} 智能体 / ${res.skill_count} 技能 / ${res.mcp_count} MCP / ${res.template_count} 模板）`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const openExportModal = (mode: ExportModeTab = "custom", pluginId?: string) => {
    const fallbackId = pluginId || catalog.plugins[0]?.plugin_id || "";
    setExportPluginId(fallbackId);
    setExportMode(mode === "plugin" && !fallbackId ? "custom" : mode);
    setExportModalOpen(true);
  };

  const handleExecuteExportPlugin = async () => {
    const target = pluginMap.get(exportPluginId);
    if (!target) {
      toast.err("请选择要导出的资产包");
      return;
    }
    await handleExportSingle(target);
    setExportModalOpen(false);
  };

  const handleExecuteExportCustom = async () => {
    const cleanId = expId.trim();
    if (!isValidSlug(cleanId)) {
      toast.err("资产包 ID 需以小写字母开头，仅含小写字母、数字、- 或 _");
      return;
    }
    if (expWfIds.length === 0 && expAgentIds.length === 0) {
      toast.err("请至少勾选 1 个工作流或 1 个智能体");
      return;
    }
    let outPath: string | null = null;
    if (isRemote) {
      outPath =
        window.prompt(
          "请输入远端导出路径（.zfw）：",
          `~/${cleanId}-${expVersion.trim() || "1.0.0"}.zfw`
        ) ?? null;
    } else if (isTauriEnv()) {
      outPath = await save({
        title: `导出自定义资产包 ${cleanId}`,
        defaultPath: `${cleanId}-${expVersion.trim() || "1.0.0"}.zfw`,
        filters: [{ name: "ZeroFlow 资产包", extensions: ["zfw"] }],
      });
    } else {
      toast.warn("请在桌面端中执行导出");
      return;
    }
    if (!outPath?.trim()) return;
    setBusy(true);
    try {
      const res = await api.exportCustomAssetPlugin({
        plugin_id: cleanId,
        name: expName.trim() || cleanId,
        version: expVersion.trim() || "1.0.0",
        description: expDesc.trim(),
        tags: ["custom"],
        workflow_ids: expWfIds,
        agent_ids: expAgentIds,
        extra_skill_ids: expSkillIds,
        extra_mcp_ids: expMcpIds,
        extra_template_ids: expTemplateIds,
        output_path: outPath.trim(),
      });
      setExportModalOpen(false);
      toast.ok(
        `已打包导出自包含资产包 ${res.plugin_id}@${res.version} -> ${res.output_path}（${res.workflow_count} 工作流 / ${res.agent_count} 智能体 / ${res.skill_count} 技能 / ${res.mcp_count} MCP / ${res.hook_count} Hook / ${res.template_count} 模板）`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleConfirmUninstall = async () => {
    if (!uninstallTarget) return;
    setBusy(true);
    try {
      await api.uninstallAssetPlugin(uninstallTarget.plugin_id);
      setUninstallTarget(null);
      await onRefreshAssets();
      toast.ok(`已卸载资产包 ${uninstallTarget.name}`);
    } catch (e) {
      toast.err(String(e));
      setUninstallTarget(null);
    } finally {
      setBusy(false);
    }
  };

  const toggleId = (setter: React.Dispatch<React.SetStateAction<string[]>>, id: string) => {
    setter((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]));
  };

  const officialCount = catalog.plugins.filter((p) => p.origin === "official").length;
  const importedCount = catalog.plugins.length - officialCount;
  const exportPluginSummary = pluginMap.get(exportPluginId);
  const exportSelectedTotal =
    expWfIds.length +
    expAgentIds.length +
    expSkillIds.length +
    expMcpIds.length +
    expTemplateIds.length;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0, overflowY: "auto" }}>
      <PageHeader
        left={
          <div style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <SegmentedControl<PackageSubTab>
              value={subTab}
              onChange={setSubTab}
              options={[
                {
                  value: "installed",
                  label: t("assets.packagesTabInstalled"),
                  icon: <Package size={13} strokeWidth={1.5} />,
                  count: catalog.plugins.length,
                },
                {
                  value: "discover",
                  label: t("assets.packagesTabDiscover"),
                  icon: <Compass size={13} strokeWidth={1.5} />,
                },
              ]}
            />
            {subTab === "installed" && catalog.plugins.length > 0 && (
              <SegmentedControl<OriginFilter>
                size="sm"
                value={originFilter}
                onChange={setOriginFilter}
                options={[
                  { value: "all", label: t("assets.originAll"), count: catalog.plugins.length },
                  ...(officialCount > 0
                    ? [{ value: "official" as const, label: "官方", count: officialCount }]
                    : []),
                  ...(importedCount > 0
                    ? [{ value: "imported" as const, label: "本地导入", count: importedCount }]
                    : []),
                ]}
              />
            )}
          </div>
        }
        right={
          <>
            {subTab === "installed" && (
              <div style={{ width: 190 }}>
                <Input
                  leftIcon={<Search size={13} strokeWidth={1.5} />}
                  placeholder="筛选已安装资产包…"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
              </div>
            )}
            <Button
              variant="ghost"
              size="icon-md"
              disabled={busy}
              title={t("common.refresh")}
              aria-label={t("common.refresh")}
              onClick={() => void handleRefresh()}
            >
              <RefreshCw size={14} strokeWidth={1.5} className={busy ? "zf-spin" : ""} />
            </Button>
            <Button
              variant="secondary"
              size="md"
              disabled={busy}
              onClick={() => openExportModal("custom")}
            >
              <Upload size={14} strokeWidth={1.5} /> {t("assets.packagesExport")}
            </Button>
            <Button
              variant="primary"
              size="md"
              disabled={busy}
              onClick={() => setImportModalOpen(true)}
            >
              <Download size={14} strokeWidth={1.5} /> {t("assets.packagesImport")}
            </Button>
          </>
        }
      />

      {subTab === "installed" ? (
        filteredPlugins.length === 0 ? (
          <Panel style={{ flex: 1 }}>
            <PanelBody>
              <EmptyState
                icon={<Package size={20} strokeWidth={1.5} />}
                title={t("assets.packagesEmpty")}
                description={t("assets.packagesEmptyDesc")}
                action={
                  <Button variant="primary" size="md" onClick={() => setImportModalOpen(true)}>
                    <Download size={14} strokeWidth={1.5} /> {t("assets.packagesImport")}
                  </Button>
                }
              />
            </PanelBody>
          </Panel>
        ) : (
          <div className="zf-card-grid">
            {filteredPlugins.map((pkg) => {
              const isOfficial = pkg.origin === "official";
              const isHighlighted = highlightPluginId === pkg.plugin_id;
              return (
                <Card
                  key={pkg.plugin_id}
                  variant="subtle"
                  padding="md"
                  selected={isHighlighted}
                  className="zf-plugin-card"
                >
                  <CardHeader
                    title={pkg.name}
                    subtitle={<code className="zf-mono">{pkg.plugin_id}</code>}
                    actions={
                      <Badge variant={pkg.enabled ? "ok" : "neutral"} dot>
                        {pkg.enabled ? t("common.enabled") : t("common.disabled")}
                      </Badge>
                    }
                  />

                  <div className="zf-plugin-card-tags">
                    <Badge variant="neutral" mono>
                      v{pkg.version}
                    </Badge>
                    <Badge variant={isOfficial ? "info" : "accent"}>
                      <Lock size={10} strokeWidth={1.5} /> {isOfficial ? "官方" : "导入"} · {pkg.plugin_id}:
                    </Badge>
                    {pkg.signed && (
                      <Badge variant="ok">
                        <ShieldCheck size={10} strokeWidth={1.5} /> 已签名
                      </Badge>
                    )}
                  </div>

                  <CardDescription className="zf-plugin-card-desc">
                    {pkg.description || "自包含工作流资产包"}
                  </CardDescription>

                  {/* 资产包内含原子清单：点击任意非零分类可直接跳转到对应资产页签 */}
                  <div className="zf-asset-counts-row">
                    {pkg.workflow_count > 0 && (
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={!pkg.enabled || !onJumpToAssetTab}
                        onClick={() => onJumpToAssetTab?.("workflows", pkg.plugin_id)}
                      >
                        <Workflow size={11} strokeWidth={1.5} /> 工作流 {pkg.workflow_count}
                      </Button>
                    )}
                    {pkg.agent_count > 0 && (
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={!pkg.enabled || !onJumpToAssetTab}
                        onClick={() => onJumpToAssetTab?.("agents", pkg.plugin_id)}
                      >
                        <Bot size={11} strokeWidth={1.5} /> 智能体 {pkg.agent_count}
                      </Button>
                    )}
                    {pkg.skill_count > 0 && (
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={!pkg.enabled || !onJumpToAssetTab}
                        onClick={() => onJumpToAssetTab?.("skills", pkg.plugin_id)}
                      >
                        <BookOpen size={11} strokeWidth={1.5} /> 技能 {pkg.skill_count}
                      </Button>
                    )}
                    {pkg.mcp_count > 0 && (
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={!pkg.enabled || !onJumpToAssetTab}
                        onClick={() => onJumpToAssetTab?.("mcps", pkg.plugin_id)}
                      >
                        <Plug size={11} strokeWidth={1.5} /> MCP {pkg.mcp_count}
                      </Button>
                    )}
                    {pkg.template_count > 0 && (
                      <Button
                        variant="ghost"
                        size="xs"
                        disabled={!pkg.enabled || !onJumpToAssetTab}
                        onClick={() => onJumpToAssetTab?.("templates", pkg.plugin_id)}
                      >
                        <FileText size={11} strokeWidth={1.5} /> 模板 {pkg.template_count}
                      </Button>
                    )}
                    {pkg.hook_count > 0 && (
                      <Badge variant="neutral">Hook {pkg.hook_count}</Badge>
                    )}
                  </div>

                  <CardFooter className="zf-plugin-card-actions">
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={busy}
                      onClick={() => void handleToggle(pkg)}
                    >
                      <Power size={12} strokeWidth={1.5} /> {pkg.enabled ? t("plugins.disable") : t("plugins.enable")}
                    </Button>
                    <Button
                      variant="secondary"
                      size="xs"
                      disabled={busy}
                      onClick={() => void handleExportSingle(pkg)}
                    >
                      <Upload size={12} strokeWidth={1.5} /> {t("plugins.export")}
                    </Button>
                    {!isOfficial && (
                      <Button
                        variant="danger"
                        size="xs"
                        disabled={busy}
                        onClick={() => setUninstallTarget(pkg)}
                      >
                        <Trash2 size={12} strokeWidth={1.5} /> {t("plugins.uninstall")}
                      </Button>
                    )}
                  </CardFooter>
                </Card>
              );
            })}
          </div>
        )
      ) : (
        /* 探索发现：为在线市场预留的结构化检索框架与克制承接态 */
        <Panel style={{ flex: 1 }}>
          <PanelBody style={{ gap: 16, padding: 20 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
              <div style={{ flex: "1 1 280px", maxWidth: 420 }}>
                <Input
                  leftIcon={<Search size={14} strokeWidth={1.5} />}
                  placeholder={t("assets.discoverSearchPlaceholder")}
                  value={discoverQuery}
                  onChange={(e) => setDiscoverQuery(e.target.value)}
                  disabled
                />
              </div>
              <SegmentedControl<string>
                size="sm"
                value={discoverCategory}
                onChange={setDiscoverCategory}
                options={[
                  { value: "all", label: "全部领域" },
                  { value: "delivery", label: "研发交付" },
                  { value: "review", label: "审查与验收" },
                  { value: "ops", label: "运维排障" },
                  { value: "tools", label: "工具集成" },
                ]}
              />
            </div>

            <div style={{ flex: 1, display: "flex", alignItems: "center", justifyContent: "center", minHeight: 280 }}>
              <EmptyState
                icon={<Globe size={22} strokeWidth={1.5} />}
                title={t("assets.discoverTitle")}
                description={t("assets.discoverDesc")}
                action={
                  <div style={{ display: "inline-flex", gap: 8, flexWrap: "wrap" }}>
                    <Button variant="primary" size="md" onClick={() => setImportModalOpen(true)}>
                      <Download size={14} strokeWidth={1.5} /> {t("assets.packagesImport")}
                    </Button>
                    <Button variant="secondary" size="md" onClick={() => openExportModal("custom")}>
                      <Upload size={14} strokeWidth={1.5} /> {t("assets.packagesExport")}
                    </Button>
                  </div>
                }
              />
            </div>
          </PanelBody>
        </Panel>
      )}

      {/* 导入资产包 Modal */}
      <Modal
        open={importModalOpen}
        onClose={() => setImportModalOpen(false)}
        title={t("assets.packagesImport")}
        subtitle="支持 .zfw 资产包文件或包含 zfw.toml 的本地目录"
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <Button
            variant="primary"
            size="md"
            disabled={busy}
            onClick={() => void handlePickImport("file")}
          >
            <Download size={14} strokeWidth={1.5} /> 导入 .zfw 资产包
          </Button>
          <Button
            variant="secondary"
            size="md"
            disabled={busy}
            onClick={() => void handlePickImport("directory")}
          >
            <FolderInput size={14} strokeWidth={1.5} /> 导入资产包目录
          </Button>
        </div>
      </Modal>

      {/* 覆盖确认 Modal */}
      <Modal
        open={overwriteConfirm !== null}
        onClose={() => setOverwriteConfirm(null)}
        title="确认覆盖已安装资产包"
        footer={
          <>
            <Button variant="ghost" onClick={() => setOverwriteConfirm(null)}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              disabled={busy}
              onClick={() => overwriteConfirm && void doImport(overwriteConfirm.sourcePath, true)}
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

      {/* 卸载确认 Modal */}
      <Modal
        open={uninstallTarget !== null}
        onClose={() => setUninstallTarget(null)}
        title="卸载资产包"
        footer={
          <>
            <Button variant="ghost" onClick={() => setUninstallTarget(null)}>
              {t("common.cancel")}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void handleConfirmUninstall()}>
              确认卸载
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定卸载资产包{" "}
          <strong className="zf-mono">
            {uninstallTarget?.plugin_id}@{uninstallTarget?.version}
          </strong>
          ？卸载将同时移除其命名空间下的全部工作流、智能体、Skill 与 MCP（不会影响已创建的运行实例快照）。
        </div>
      </Modal>

      {/* 打包导出 / 自定义打包 Modal */}
      <Modal
        open={exportModalOpen}
        onClose={() => !busy && setExportModalOpen(false)}
        title="打包导出"
        subtitle="导出为自包含的 .zfw 文件，可在任意 ZeroFlow 实例离线导入"
        size="lg"
        footer={
          <>
            <Button variant="ghost" disabled={busy} onClick={() => setExportModalOpen(false)}>
              {t("common.cancel")}
            </Button>
            <Button
              variant="primary"
              disabled={
                busy ||
                (exportMode === "plugin"
                  ? !exportPluginId
                  : expWfIds.length + expAgentIds.length === 0)
              }
              onClick={() =>
                void (exportMode === "plugin"
                  ? handleExecuteExportPlugin()
                  : handleExecuteExportCustom())
              }
            >
              <Upload size={14} strokeWidth={1.5} /> {busy ? "导出中…" : "选择保存路径并导出"}
            </Button>
          </>
        }
      >
        <SegmentedControl<ExportModeTab>
          fullWidth
          value={exportMode}
          onChange={setExportMode}
          options={[
            { value: "custom", label: "自定义打包" },
            { value: "plugin", label: "已安装资产包" },
          ]}
        />

        {exportMode === "plugin" ? (
          <div className="zf-export-form">
            <Field label="资产包">
              <Select value={exportPluginId} onChange={(e) => setExportPluginId(e.target.value)}>
                {catalog.plugins.map((p) => (
                  <option key={p.plugin_id} value={p.plugin_id}>
                    {p.name} ({p.plugin_id}@{p.version}) · {p.origin === "official" ? "官方" : "导入"}
                  </option>
                ))}
              </Select>
            </Field>
            {exportPluginSummary && (
              <Card variant="subtle" padding="sm" className="zf-export-summary">
                {exportPluginSummary.description && (
                  <p className="zf-export-summary-desc">{exportPluginSummary.description}</p>
                )}
                <div className="zf-export-counts">
                  {[
                    { label: "工作流", value: exportPluginSummary.workflow_count },
                    { label: "智能体", value: exportPluginSummary.agent_count },
                    { label: "技能", value: exportPluginSummary.skill_count },
                    { label: "MCP", value: exportPluginSummary.mcp_count },
                    { label: "Hook", value: exportPluginSummary.hook_count },
                    { label: "模板", value: exportPluginSummary.template_count },
                  ].map((item) => (
                    <div key={item.label} className="zf-export-count">
                      <span className="zf-export-count-label">{item.label}</span>
                      <span
                        className={`zf-export-count-value zf-mono zf-tabular ${
                          item.value === 0 ? "is-zero" : ""
                        }`.trim()}
                      >
                        {item.value}
                      </span>
                    </div>
                  ))}
                </div>
              </Card>
            )}
          </div>
        ) : (
          <div className="zf-export-form">
            <div className="zf-form-grid-2">
              <Field
                label="资产包 ID"
                hint="小写字母开头，仅含小写字母、数字、- 或 _"
                hintPlacement="below"
              >
                <Input
                  className="zf-mono"
                  value={expId}
                  onChange={(e) => setExpId(e.target.value)}
                  placeholder="my-team-pack"
                />
              </Field>
              <Field label="版本">
                <Input
                  className="zf-mono"
                  value={expVersion}
                  onChange={(e) => setExpVersion(e.target.value)}
                  placeholder="1.0.0"
                />
              </Field>
            </div>
            <Field label="显示名称">
              <Input
                value={expName}
                onChange={(e) => setExpName(e.target.value)}
                placeholder="团队研发工作流套装"
              />
            </Field>
            <Field label="简介">
              <Textarea
                rows={2}
                value={expDesc}
                onChange={(e) => setExpDesc(e.target.value)}
                placeholder="一句话说明这个资产包的用途"
              />
            </Field>

            <Section
              title="打包内容"
              collapsible={false}
              action={
                <span className="zf-export-total zf-tabular">{exportSelectedTotal} 项已选</span>
              }
            >
              <p className="zf-export-note">
                导出时自动收集所选工作流与智能体依赖的智能体 / Skill / MCP / Hook / 模板，确保包自包含。
              </p>
              <div className="zf-export-grid">
                <ExportPicker
                  label="工作流"
                  selected={expWfIds.length}
                  total={customWorkflowsForExport.length}
                >
                  <ExportCheckList
                    items={customWorkflowsForExport.map((w) => ({
                      id: w.id,
                      name: w.name,
                      meta: `${w.id}@${w.version}`,
                    }))}
                    selectedIds={expWfIds}
                    onToggle={(id) => toggleId(setExpWfIds, id)}
                    emptyText="暂无本地自定义工作流"
                  />
                </ExportPicker>
                <ExportPicker
                  label="智能体"
                  selected={expAgentIds.length}
                  total={customAgentsForExport.length}
                >
                  <ExportCheckList
                    items={customAgentsForExport.map((a) => ({
                      id: a.id,
                      name: a.name,
                      meta: a.id,
                    }))}
                    selectedIds={expAgentIds}
                    onToggle={(id) => toggleId(setExpAgentIds, id)}
                    emptyText="暂无本地自定义智能体"
                  />
                </ExportPicker>
                <ExportPicker
                  label="技能"
                  selected={expSkillIds.length}
                  total={customSkillsForExport.length}
                >
                  <ExportCheckList
                    items={customSkillsForExport.map((s) => ({ id: s.id, name: s.name }))}
                    selectedIds={expSkillIds}
                    onToggle={(id) => toggleId(setExpSkillIds, id)}
                    emptyText="暂无本地自定义技能"
                  />
                </ExportPicker>
                <ExportPicker
                  label="MCP"
                  selected={expMcpIds.length}
                  total={customMcpsForExport.length}
                >
                  <ExportCheckList
                    items={customMcpsForExport.map((m) => ({ id: m.id, name: m.name }))}
                    selectedIds={expMcpIds}
                    onToggle={(id) => toggleId(setExpMcpIds, id)}
                    emptyText="暂无本地自定义 MCP"
                  />
                </ExportPicker>
              </div>
              <ExportPicker
                label="附加交付模板"
                selected={expTemplateIds.length}
                total={templatesForExport.length}
                hint="所选工作流引用的模板会自动打包，此处可额外附带独立模板"
              >
                <ExportCheckList
                  items={templatesForExport.map((tpl) => ({
                    id: tpl.id,
                    name: tpl.name,
                    meta: tpl.id,
                  }))}
                  selectedIds={expTemplateIds}
                  onToggle={(id) => toggleId(setExpTemplateIds, id)}
                  emptyText="暂无可选交付模板，可在「资产中心 → 模板」中创建"
                />
              </ExportPicker>
            </Section>
          </div>
        )}
      </Modal>

      {isRemote && remotePickerMode && (
        <RemotePathPickerModal
          open={true}
          onClose={() => setRemotePickerMode(null)}
          mode={remotePickerMode}
          title={
            remotePickerMode === "directory"
              ? "选择远端资产包目录（含 zfw.toml）"
              : "选择远端 .zfw 资产包"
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

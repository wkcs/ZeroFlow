import { useCallback, useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  Check,
  Copy,
  FileText,
  FolderInput,
  Lock,
  Package,
  Pencil,
  Plus,
  RefreshCw,
  Save,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import { MarkdownContent } from "../components/chat/MarkdownContent";
import { AssetListPane } from "../components/config/AssetListPane";
import {
  getOriginBadgeVariant,
  getTemplateOrigin,
  isReadonlyOrigin,
  renderNamespacedId,
  resolveAssetPluginId,
  type AssetOrigin,
  type AssetOriginFilter,
  type AssetOriginLabels,
} from "../components/config/assetOrigin";
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import { splitNamespacedId } from "../components/studio/studioModel";
import {
  Badge,
  Button,
  Card,
  Chip,
  ChipGroup,
  EmptyState,
  Field,
  Input,
  ListItem,
  Modal,
  NoticeBanner,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Select,
  Textarea,
  toast,
} from "../components/ui";
import { useI18n } from "../i18n";
import { formatShortcut, matchesShortcut } from "../platform";
import type { AssetTemplate, TemplateCategory } from "../types";

interface Props {
  templates: AssetTemplate[];
  onRefreshAssets: () => Promise<void>;
  isRemote?: boolean;
  remoteLabel?: string | null;
  initialQuery?: string;
  initialOriginFilter?: AssetOriginFilter;
  onInspectPlugin?: (pluginId: string) => void;
}

type TemplateCategoryFilter = "all" | TemplateCategory;
type TemplateGroupMode = "category" | "origin";

const TEMPLATE_CATEGORY_ORDER: readonly TemplateCategory[] = [
  "planning",
  "design",
  "verification",
  "retrospect",
  "general",
];

const TEMPLATE_CATEGORY_META: Record<
  TemplateCategory,
  { label: string; badgeVariant: "info" | "accent" | "ok" | "warn" | "neutral" }
> = {
  planning: { label: "需求规划", badgeVariant: "info" },
  design: { label: "架构设计", badgeVariant: "accent" },
  verification: { label: "审查验收", badgeVariant: "ok" },
  retrospect: { label: "排障复盘", badgeVariant: "warn" },
  general: { label: "通用模板", badgeVariant: "neutral" },
};

const TEMPLATE_ALWAYS_SHOWN_ORIGINS: readonly AssetOrigin[] = ["custom", "plugin", "builtin"];

function normalizeTemplateCategory(raw?: string | null): TemplateCategory {
  switch ((raw ?? "").trim().toLowerCase()) {
    case "planning":
      return "planning";
    case "design":
      return "design";
    case "verification":
      return "verification";
    case "retrospect":
      return "retrospect";
    default:
      return "general";
  }
}

/** 将所选模板分类写回 Markdown Frontmatter 的 `category:` 字段，便于持久化与重新加载。 */
function applyCategoryToFrontmatter(markdown: string, nextCategory: TemplateCategory): string {
  const normalized = markdown.replace(/\r\n/g, "\n");
  if (normalized.startsWith("---\n")) {
    const endIdx = normalized.indexOf("\n---\n", 4);
    const eofEndIdx = endIdx === -1 && normalized.endsWith("\n---") ? normalized.length - 4 : endIdx;
    if (eofEndIdx !== -1) {
      const fm = normalized.slice(4, eofEndIdx);
      const rest = normalized.slice(eofEndIdx);
      const nextFm = /^category:\s*.+$/m.test(fm)
        ? fm.replace(/^category:\s*.+$/m, `category: ${nextCategory}`)
        : `${fm}\ncategory: ${nextCategory}`;
      return `---\n${nextFm}${rest}`;
    }
  }
  return `---\ncategory: ${nextCategory}\n---\n\n${normalized}`;
}

const TEMPLATE_STARTERS: Array<{
  key: string;
  label: string;
  id: string;
  category: TemplateCategory;
  body: string;
}> = [
  {
    key: "blank",
    label: "空白",
    id: "",
    category: "general",
    body: `---\ntitle: 交付文档模板\ncategory: general\ndescription: 描述该模板适用的交付阶段与校验目标\n---\n\n# 交付文档标题\n\n## 1. 背景与目标\n\n## 2. 核心内容\n`,
  },
  {
    key: "prd",
    label: "需求规格 PRD",
    id: "prd",
    category: "planning",
    body: `---\ntitle: 产品需求规格说明书 (PRD)\ncategory: planning\ndescription: 规范需求背景、用户故事、范围边界与验收标准\nzf_template:\n  required_frontmatter: [title, status]\n  required_sections:\n    - "## 1. 背景与目标"\n    - "## 2. 需求范围"\n    - "## 3. 验收标准"\n---\n\n# 产品需求规格说明书\n\n## 1. 背景与目标\n\n## 2. 需求范围\n- 纳入范围：\n- 明确不做：\n\n## 3. 验收标准\n- [ ] 核心路径通过验收\n`,
  },
  {
    key: "design-spec",
    label: "技术设计方案",
    id: "design-spec",
    category: "design",
    body: `---\ntitle: 技术设计方案\ncategory: design\ndescription: 方案选型对比、接口契约、数据模型与风险缓解\nzf_template:\n  required_frontmatter: [title, status]\n  required_sections:\n    - "## 1. 架构与接口设计"\n    - "## 2. 风险与回滚策略"\n---\n\n# 技术设计方案\n\n## 1. 架构与接口设计\n\n## 2. 风险与回滚策略\n`,
  },
  {
    key: "verify-report",
    label: "交付验收报告",
    id: "verify-report",
    category: "verification",
    body: `---\ntitle: 交付验收报告\ncategory: verification\ndescription: 汇总测试命令、验收证据、回归结果与残留风险\nzf_template:\n  required_frontmatter: [title, verdict]\n  required_sections:\n    - "## 1. 验证命令与输出"\n    - "## 2. 验收结论"\n---\n\n# 交付验收报告\n\n## 1. 验证命令与输出\n\n## 2. 验收结论\n`,
  },
  {
    key: "root-cause",
    label: "根因排障报告",
    id: "root-cause",
    category: "retrospect",
    body: `---\ntitle: 故障根因分析报告\ncategory: retrospect\ndescription: 记录故障复现步骤、根因证据链、最小修复方案与防回归措施\nzf_template:\n  required_frontmatter: [title, severity]\n  required_sections:\n    - "## 1. 现象与复现"\n    - "## 2. 根因定位"\n    - "## 3. 修复与防回归"\n---\n\n# 故障根因分析报告\n\n## 1. 现象与复现\n\n## 2. 根因定位\n\n## 3. 修复与防回归\n`,
  },
];

/**
 * 资产中心 · 交付模板库：
 * 统一来源筛选（全部 / 自定义 / 插件 / 内置）+ 按业务类型分类与分组 + 本地/远端导入（单文件/目录）+ Markdown 预览/分屏编辑 + 只读派生副本。
 */
export function TemplatesView({
  templates,
  onRefreshAssets,
  isRemote = false,
  remoteLabel,
  initialQuery = "",
  initialOriginFilter = "all",
  onInspectPlugin,
}: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState(initialQuery);
  const [originFilter, setOriginFilter] = useState<AssetOriginFilter>(initialOriginFilter);
  const [categoryFilter, setCategoryFilter] = useState<TemplateCategoryFilter>("all");
  const [groupMode, setGroupMode] = useState<TemplateGroupMode>("category");
  const [selectedId, setSelectedId] = useState<string>(templates[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [viewMode, setViewMode] = useState<"rendered" | "split" | "source">("rendered");
  const [busy, setBusy] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<AssetTemplate | null>(null);
  const [importModalOpen, setImportModalOpen] = useState(false);
  const [remotePickerMode, setRemotePickerMode] = useState<"file" | "directory" | null>(null);
  const [copiedKey, setCopiedKey] = useState<"rel" | "path" | null>(null);

  const [draftId, setDraftId] = useState("");
  const [draftCategory, setDraftCategory] = useState<TemplateCategory>("general");
  const [draftContent, setDraftContent] = useState("");

  useEffect(() => {
    if (initialQuery) setQuery(initialQuery);
  }, [initialQuery]);

  useEffect(() => {
    if (initialOriginFilter !== "all") setOriginFilter(initialOriginFilter);
  }, [initialOriginFilter]);

  const selected = !isNew
    ? templates.find((item) => item.id === selectedId) ?? templates[0] ?? null
    : null;

  useEffect(() => {
    if (isNew || !selected) return;
    setDraftId(selected.id);
    setDraftCategory(normalizeTemplateCategory(selected.category));
    setDraftContent(selected.content_md);
  }, [selected?.id, selected?.updated_at, selected?.content_md, selected?.category, isNew]);

  const selectedOrigin = !isNew && selected ? getTemplateOrigin(selected) : "custom";
  const selectedPluginId = selected ? resolveAssetPluginId(selected.id, selected.plugin_id) : null;
  const isReadonlyTemplate =
    !isNew && selected !== null && (selected.readonly || isReadonlyOrigin(selectedOrigin));
  const canEdit = isNew || (selected !== null && !isReadonlyTemplate);

  const originLabels = useMemo<AssetOriginLabels>(
    () => ({
      all: t("assets.originAll"),
      custom: t("assets.originCustom"),
      local: t("assets.originLocal"),
      plugin: t("assets.originPlugin"),
      builtin: t("assets.originBuiltin"),
    }),
    [t]
  );

  const matchesTemplateQuery = useCallback(
    (tpl: AssetTemplate, q: string) => {
      const cat = normalizeTemplateCategory(tpl.category);
      const catLabel = TEMPLATE_CATEGORY_META[cat].label.toLowerCase();
      return (
        tpl.id.toLowerCase().includes(q) ||
        tpl.name.toLowerCase().includes(q) ||
        tpl.description.toLowerCase().includes(q) ||
        tpl.rel_path.toLowerCase().includes(q) ||
        cat.includes(q) ||
        catLabel.includes(q) ||
        (tpl.plugin_id ?? "").toLowerCase().includes(q)
      );
    },
    []
  );

  // 先按来源与关键词收敛，再统计各业务类型数量，便于类型 Chip 准确反馈当前命中数
  const originAndQueryFiltered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return templates.filter((tpl) => {
      if (originFilter !== "all" && getTemplateOrigin(tpl) !== originFilter) return false;
      if (q && !matchesTemplateQuery(tpl, q)) return false;
      return true;
    });
  }, [templates, originFilter, query, matchesTemplateQuery]);

  const categoryCounts = useMemo(() => {
    const map: Record<TemplateCategory, number> = {
      planning: 0,
      design: 0,
      verification: 0,
      retrospect: 0,
      general: 0,
    };
    for (const tpl of originAndQueryFiltered) {
      map[normalizeTemplateCategory(tpl.category)] += 1;
    }
    return map;
  }, [originAndQueryFiltered]);

  const fullyFilteredTemplates = useMemo(() => {
    if (categoryFilter === "all") return originAndQueryFiltered;
    return originAndQueryFiltered.filter(
      (tpl) => normalizeTemplateCategory(tpl.category) === categoryFilter
    );
  }, [originAndQueryFiltered, categoryFilter]);

  const categorySections = useMemo(() => {
    if (groupMode !== "category") return undefined;
    const result: Array<{ key: string; title: string; items: AssetTemplate[] }> = [];
    for (const cat of TEMPLATE_CATEGORY_ORDER) {
      const list = fullyFilteredTemplates.filter(
        (tpl) => normalizeTemplateCategory(tpl.category) === cat
      );
      if (list.length > 0) {
        result.push({
          key: `cat:${cat}`,
          title: TEMPLATE_CATEGORY_META[cat].label,
          items: list,
        });
      }
    }
    return result;
  }, [groupMode, fullyFilteredTemplates]);

  const listItemsForPane = useMemo(() => {
    if (categoryFilter === "all") return templates;
    return templates.filter((tpl) => normalizeTemplateCategory(tpl.category) === categoryFilter);
  }, [templates, categoryFilter]);

  const applyStarter = (starter: (typeof TEMPLATE_STARTERS)[number]) => {
    setDraftId(starter.id);
    setDraftCategory(starter.category);
    setDraftContent(starter.body);
  };

  const handleStartNew = () => {
    setIsNew(true);
    applyStarter(TEMPLATE_STARTERS[0]);
    setViewMode("split");
  };

  const handleForkTemplate = () => {
    if (!selected) return;
    const { localId } = splitNamespacedId(selected.id);
    const baseSlug = (localId || selected.local_id || selected.id)
      .replace(/[^a-z0-9_/-]/gi, "-")
      .toLowerCase();
    const cat = normalizeTemplateCategory(selected.category);
    setIsNew(true);
    setDraftId(`${baseSlug}-custom`);
    setDraftCategory(cat);
    setDraftContent(selected.content_md);
    setViewMode("split");
    toast.info(`已基于「${selected.id}」创建自定义模板草稿，请确认 ID 后保存`);
  };

  const handleDraftCategoryChange = (nextCategory: TemplateCategory) => {
    setDraftCategory(nextCategory);
    setDraftContent((prev) => applyCategoryToFrontmatter(prev, nextCategory));
  };

  const hasUnsaved = isNew || (selected !== null && draftContent !== selected.content_md);

  const handleSaveTemplate = useCallback(async () => {
    const cleanId = draftId.trim();
    if (!cleanId) {
      toast.err("请填写模板 ID（如 prd 或 design-spec）");
      return;
    }
    setBusy(true);
    try {
      const saved = await api.upsertSharedTemplate({
        id: cleanId,
        content_md: draftContent,
      });
      await onRefreshAssets();
      setIsNew(false);
      setSelectedId(saved.id);
      toast.ok(`已保存交付模板「${saved.name}」（${saved.rel_path}）`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  }, [draftId, draftContent, onRefreshAssets]);

  // 支持 ⌘S / Ctrl+S 快捷保存
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!canEdit || !hasUnsaved || !draftId.trim()) return;
      if (matchesShortcut(e, "skillSave")) {
        e.preventDefault();
        void handleSaveTemplate();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [canEdit, hasUnsaved, draftId, handleSaveTemplate]);

  const handleRefresh = async () => {
    setBusy(true);
    try {
      await onRefreshAssets();
    } finally {
      setBusy(false);
    }
  };

  const doImportTemplatePath = async (sourcePath: string) => {
    setBusy(true);
    try {
      const imported = await api.importTemplateFromPath(sourcePath);
      await onRefreshAssets();
      setImportModalOpen(false);
      if (imported.length > 0) {
        setIsNew(false);
        setSelectedId(imported[0].id);
        setOriginFilter("all");
        setCategoryFilter("all");
      }
      toast.ok(
        imported.length === 1
          ? `已导入交付模板「${imported[0].name}」（${imported[0].rel_path}）`
          : `已批量导入 ${imported.length} 个交付模板`
      );
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handlePickImport = async (mode: "file" | "directory") => {
    if (isRemote) {
      setImportModalOpen(false);
      setRemotePickerMode(mode);
      return;
    }
    if (!isTauriEnv()) {
      toast.warn("请在桌面端中选择本地 Markdown 模板文件或目录");
      return;
    }
    try {
      const picked = await open(
        mode === "directory"
          ? { directory: true, multiple: false, title: "选择包含 .md 模板的目录" }
          : {
              directory: false,
              multiple: false,
              title: "选择 Markdown 交付模板文件 (.md)",
              filters: [{ name: "Markdown 交付模板", extensions: ["md", "markdown"] }],
            }
      );
      if (typeof picked === "string" && picked.trim()) {
        await doImportTemplatePath(picked);
      }
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    setBusy(true);
    try {
      await api.deleteSharedTemplate(deleteTarget.id);
      await onRefreshAssets();
      if (selected?.id === deleteTarget.id) {
        setSelectedId("");
      }
      toast.ok(`已删除自定义模板：${deleteTarget.id}`);
      setDeleteTarget(null);
    } catch (e) {
      toast.err(String(e));
      setDeleteTarget(null);
    } finally {
      setBusy(false);
    }
  };

  const handleCopyText = async (text: string, key: "rel" | "path") => {
    try {
      await navigator.clipboard.writeText(text);
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey(null), 1400);
    } catch {
      // 忽略剪贴板异常
    }
  };

  const previewRefPath = draftId.trim()
    ? `templates/${draftId.trim().replace(/^templates\//, "").replace(/\.md$/, "")}.md`
    : "templates/<id>.md";

  const selectedCategory = selected ? normalizeTemplateCategory(selected.category) : draftCategory;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-config-split">
        <AssetListPane
          title="交付模板"
          icon={<FileText size={14} strokeWidth={1.5} />}
          headerActions={
            <div style={{ display: "inline-flex", gap: 4 }}>
              <Button
                variant="ghost"
                size="icon"
                disabled={busy}
                title={t("common.refresh")}
                aria-label={t("common.refresh")}
                onClick={() => void handleRefresh()}
              >
                <RefreshCw size={13} strokeWidth={1.5} className={busy ? "zf-spin" : ""} />
              </Button>
              <Button
                variant="ghost"
                size="icon"
                disabled={busy}
                title="导入本地模板 (.md / 目录)"
                aria-label="导入本地模板"
                onClick={() => setImportModalOpen(true)}
              >
                <FolderInput size={13} strokeWidth={1.5} />
              </Button>
              <Button variant="primary" size="sm" disabled={busy} onClick={handleStartNew}>
                <Plus size={13} strokeWidth={1.5} /> 新建模板
              </Button>
            </div>
          }
          items={listItemsForPane}
          query={query}
          onQueryChange={setQuery}
          searchPlaceholder="搜索模板名称、ID、类型或路径…"
          matchesQuery={matchesTemplateQuery}
          originFilter={originFilter}
          onOriginFilterChange={setOriginFilter}
          alwaysShowOrigins={TEMPLATE_ALWAYS_SHOWN_ORIGINS}
          customSections={categorySections}
          extraFilterSlot={
            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 6,
                }}
              >
                <span className="zf-text-2xs zf-text-muted">按类型筛选</span>
                <SegmentedControl<TemplateGroupMode>
                  size="sm"
                  value={groupMode}
                  onChange={setGroupMode}
                  options={[
                    { value: "category", label: "按类型" },
                    { value: "origin", label: "按来源" },
                  ]}
                />
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                <Chip
                  active={categoryFilter === "all"}
                  onClick={() => setCategoryFilter("all")}
                >
                  全部 {originAndQueryFiltered.length}
                </Chip>
                {TEMPLATE_CATEGORY_ORDER.map((cat) => {
                  const cnt = categoryCounts[cat];
                  if (cnt === 0 && categoryFilter !== cat) return null;
                  return (
                    <Chip
                      key={cat}
                      active={categoryFilter === cat}
                      onClick={() => setCategoryFilter(cat)}
                    >
                      {TEMPLATE_CATEGORY_META[cat].label} {cnt}
                    </Chip>
                  );
                })}
              </div>
            </div>
          }
          getOrigin={getTemplateOrigin}
          getPluginId={(tpl) => resolveAssetPluginId(tpl.id, tpl.plugin_id)}
          originLabels={originLabels}
          emptyIcon={<FileText size={18} strokeWidth={1.5} />}
          emptyTitle="暂无匹配交付模板"
          emptyDescription="可点击右上角导入本地 .md 模板或新建模板，用于规范工作流节点交付文档结构。"
          renderItem={(tpl, origin) => {
            const active = !isNew && selected?.id === tpl.id;
            const readonly = tpl.readonly || isReadonlyOrigin(origin);
            const cat = normalizeTemplateCategory(tpl.category);
            return (
              <ListItem
                key={tpl.id}
                bordered
                selected={active}
                onClick={() => {
                  setIsNew(false);
                  setSelectedId(tpl.id);
                }}
                title={tpl.name}
                subtitle={
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}>
                    {renderNamespacedId(tpl.id)}
                    {groupMode === "origin" && (
                      <span>· {TEMPLATE_CATEGORY_META[cat].label}</span>
                    )}
                  </span>
                }
                trailing={
                  readonly ? (
                    <Lock size={12} strokeWidth={1.6} style={{ color: "var(--zf-text-faint)" }} />
                  ) : undefined
                }
              />
            );
          }}
        />

        <Panel>
          {!isNew && !selected ? (
            <PanelBody>
              <EmptyState
                icon={<FileText size={18} strokeWidth={1.5} />}
                title="选择、导入或新建交付模板"
                description="支持在 YAML Frontmatter 中声明 category 与 zf_template 校验规则，并在节点产物登记时自动结构校验。"
                action={
                  <div style={{ display: "inline-flex", gap: 8 }}>
                    <Button variant="secondary" size="md" onClick={() => setImportModalOpen(true)}>
                      <FolderInput size={14} strokeWidth={1.5} /> 导入模板
                    </Button>
                    <Button variant="primary" size="md" onClick={handleStartNew}>
                      <Plus size={14} strokeWidth={1.5} /> 新建模板
                    </Button>
                  </div>
                }
              />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                    <span className="zf-truncate">
                      {isNew ? "新建交付模板" : selected?.name ?? draftId}
                    </span>
                    <Badge variant={TEMPLATE_CATEGORY_META[selectedCategory].badgeVariant}>
                      {TEMPLATE_CATEGORY_META[selectedCategory].label}
                    </Badge>
                    {!isNew && hasUnsaved && <Badge variant="warn">{t("common.unsaved")}</Badge>}
                  </span>
                }
                actions={
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    {isNew ? (
                      <Badge variant="accent">草稿</Badge>
                    ) : (
                      <Badge variant={getOriginBadgeVariant(selectedOrigin)}>
                        {isReadonlyTemplate && <Lock size={10} strokeWidth={1.5} />}{" "}
                        {selectedOrigin === "plugin" && selectedPluginId
                          ? `${originLabels.plugin} · ${selectedPluginId}`
                          : originLabels[selectedOrigin]}
                      </Badge>
                    )}
                    <SegmentedControl<"rendered" | "split" | "source">
                      value={isReadonlyTemplate && viewMode === "split" ? "rendered" : viewMode}
                      onChange={setViewMode}
                      options={[
                        { value: "rendered", label: t("skills.viewRendered") },
                        ...(!isReadonlyTemplate
                          ? [{ value: "split" as const, label: t("skills.viewSplit"), icon: <Pencil size={11} /> }]
                          : []),
                        { value: "source", label: t("skills.viewSource") },
                      ]}
                    />
                  </div>
                }
              />

              <PanelBody style={{ gap: 12 }}>
                {isReadonlyTemplate && selected && (
                  <NoticeBanner
                    tone="neutral"
                    icon={<Lock size={14} strokeWidth={1.5} />}
                    action={
                      selectedOrigin === "plugin" && selectedPluginId && onInspectPlugin ? (
                        <Button
                          variant="ghost"
                          size="xs"
                          onClick={() => onInspectPlugin(selectedPluginId)}
                        >
                          <Package size={12} strokeWidth={1.5} /> {t("assets.viewPackage")}
                        </Button>
                      ) : undefined
                    }
                  >
                    {selectedOrigin === "plugin"
                      ? t("assets.readonlyPluginHint", { plugin: selectedPluginId ?? "plugin" })
                      : t("assets.readonlyBuiltinHint")}
                  </NoticeBanner>
                )}

                {isNew && (
                  <ChipGroup label="快速骨架">
                    {TEMPLATE_STARTERS.map((starter) => (
                      <Chip key={starter.key} onClick={() => applyStarter(starter)}>
                        {starter.label}
                      </Chip>
                    ))}
                  </ChipGroup>
                )}

                {canEdit && (viewMode !== "rendered" || isNew) ? (
                  <div className="zf-form-grid-2">
                    <Field label="模板 ID（slug）" hint={`工作流节点引用路径：${previewRefPath}`}>
                      <Input
                        className="zf-mono"
                        disabled={!isNew}
                        placeholder="prd / tech-spec / verify-report"
                        value={draftId}
                        onChange={(e) => setDraftId(e.target.value)}
                      />
                    </Field>
                    <Field
                      label="模板类型"
                      hint="自动同步至 YAML Frontmatter 的 category 字段用于分类筛选"
                    >
                      <Select
                        value={draftCategory}
                        onChange={(e) =>
                          handleDraftCategoryChange(normalizeTemplateCategory(e.target.value))
                        }
                      >
                        {TEMPLATE_CATEGORY_ORDER.map((cat) => (
                          <option key={cat} value={cat}>
                            {TEMPLATE_CATEGORY_META[cat].label} ({cat})
                          </option>
                        ))}
                      </Select>
                    </Field>
                  </div>
                ) : (
                  selected && (
                    <Card variant="subtle" padding="sm" radius="md" className="zf-skill-meta-strip">
                      <div className="zf-skill-meta-top">
                        <code className="zf-inline-code">{selected.rel_path}</code>
                        <button
                          type="button"
                          className="zf-sidebar-icon-btn"
                          title="复制工作流引用路径"
                          aria-label="复制工作流引用路径"
                          onClick={() => void handleCopyText(selected.rel_path, "rel")}
                        >
                          {copiedKey === "rel" ? <Check size={12} /> : <Copy size={12} />}
                        </button>
                        {selected.description && (
                          <span className="zf-skill-meta-desc">{selected.description}</span>
                        )}
                      </div>

                      {(selected.required_frontmatter.length > 0 ||
                        selected.required_sections.length > 0) && (
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          <Badge variant="ok">
                            <ShieldCheck size={10} strokeWidth={1.5} /> 自动结构校验
                          </Badge>
                          {selected.required_frontmatter.map((fm) => (
                            <Badge key={`fm-${fm}`} variant="neutral" mono>
                              frontmatter: {fm}
                            </Badge>
                          ))}
                          {selected.required_sections.map((sec) => (
                            <Badge key={`sec-${sec}`} variant="neutral">
                              章节: {sec}
                            </Badge>
                          ))}
                        </div>
                      )}

                      {selected.source_path && (
                        <div className="zf-skill-meta-path">
                          <span className="zf-mono zf-truncate" title={selected.source_path}>
                            {selected.source_path}
                          </span>
                          <button
                            type="button"
                            className="zf-sidebar-icon-btn"
                            title="复制文件路径"
                            aria-label="复制文件路径"
                            onClick={() => void handleCopyText(selected.source_path!, "path")}
                          >
                            {copiedKey === "path" ? <Check size={12} /> : <Copy size={12} />}
                          </button>
                        </div>
                      )}
                    </Card>
                  )
                )}

                <div style={{ flex: 1, minHeight: 0, display: "flex", flexDirection: "column" }}>
                  {viewMode === "rendered" ? (
                    <div className="zf-doc-surface" style={{ flex: 1, overflow: "auto" }}>
                      <MarkdownContent content={draftContent} variant="document" />
                    </div>
                  ) : viewMode === "split" && canEdit ? (
                    <div className="zf-skill-split-editor">
                      <Textarea
                        className="zf-mono zf-skill-editor-textarea"
                        value={draftContent}
                        onChange={(e) => setDraftContent(e.target.value)}
                        placeholder="# 交付模板 Markdown"
                      />
                      <div className="zf-doc-surface zf-skill-split-preview">
                        <MarkdownContent content={draftContent} variant="document" />
                      </div>
                    </div>
                  ) : canEdit ? (
                    <Textarea
                      className="zf-mono zf-skill-editor-textarea"
                      style={{ flex: 1, minHeight: 280 }}
                      value={draftContent}
                      onChange={(e) => setDraftContent(e.target.value)}
                      placeholder="# 交付模板 Markdown"
                    />
                  ) : (
                    <div className="zf-doc-surface" style={{ flex: 1, overflow: "auto" }}>
                      <pre className="zf-codeblock-pre" style={{ padding: 0 }}>
                        {draftContent || ""}
                      </pre>
                    </div>
                  )}
                </div>
              </PanelBody>

              <PanelFooter>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  {!isNew && selected && !isReadonlyTemplate && (
                    <Button
                      variant="danger"
                      size="md"
                      disabled={busy}
                      onClick={() => setDeleteTarget(selected)}
                    >
                      <Trash2 size={14} strokeWidth={1.5} /> {t("common.delete")}
                    </Button>
                  )}
                  {isReadonlyTemplate ? (
                    <span className="zf-text-xs zf-text-muted">
                      {selectedOrigin === "plugin"
                        ? "来自只读资产包，可派生副本自定义"
                        : "核心内置模板只读，可派生副本自定义"}
                    </span>
                  ) : (
                    <span className="zf-text-2xs zf-text-faint">{formatShortcut("skillSave")}</span>
                  )}
                </div>

                {isReadonlyTemplate ? (
                  <Button variant="primary" size="md" onClick={handleForkTemplate}>
                    <Copy size={14} strokeWidth={1.5} /> {t("assets.forkCopy")}
                  </Button>
                ) : (
                  <div style={{ display: "inline-flex", gap: 8 }}>
                    {isNew && (
                      <Button
                        variant="ghost"
                        size="md"
                        disabled={busy}
                        onClick={() => {
                          setIsNew(false);
                          if (templates[0]) setSelectedId(templates[0].id);
                        }}
                      >
                        {t("common.cancel")}
                      </Button>
                    )}
                    <Button
                      variant="primary"
                      size="md"
                      disabled={busy || !hasUnsaved || !draftId.trim()}
                      onClick={() => void handleSaveTemplate()}
                    >
                      <Save size={14} strokeWidth={1.5} /> {busy ? "保存中…" : t("common.save")}
                    </Button>
                  </div>
                )}
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>

      {/* 导入本地模板 Modal */}
      <Modal
        open={importModalOpen}
        onClose={() => !busy && setImportModalOpen(false)}
        title="导入交付模板"
        subtitle="支持导入单个 Markdown 模板文件 (.md) 或整个模板目录（递归导入全部 .md 文件到自定义模板库）"
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <Button
            variant="primary"
            size="md"
            disabled={busy}
            onClick={() => void handlePickImport("file")}
          >
            <FileText size={14} strokeWidth={1.5} /> 导入单个模板文件 (.md)
          </Button>
          <Button
            variant="secondary"
            size="md"
            disabled={busy}
            onClick={() => void handlePickImport("directory")}
          >
            <FolderInput size={14} strokeWidth={1.5} /> 导入模板目录（批量导入）
          </Button>
        </div>
      </Modal>

      {/* 删除自定义模板确认 Modal */}
      <Modal
        open={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        title="删除自定义交付模板"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteTarget(null)}>
              {t("common.cancel")}
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void handleConfirmDelete()}>
              {t("common.delete")}
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定删除自定义交付模板 <strong className="zf-mono">{deleteTarget?.rel_path}</strong>？
        </div>
      </Modal>

      {isRemote && remotePickerMode && (
        <RemotePathPickerModal
          open={true}
          onClose={() => setRemotePickerMode(null)}
          mode={remotePickerMode}
          title={
            remotePickerMode === "directory"
              ? "选择远端模板目录（包含 .md 文件）"
              : "选择远端 Markdown 模板文件 (.md)"
          }
          hostLabel={remoteLabel ?? undefined}
          onSelect={(picked) => {
            setRemotePickerMode(null);
            void doImportTemplatePath(picked);
          }}
        />
      )}
    </div>
  );
}

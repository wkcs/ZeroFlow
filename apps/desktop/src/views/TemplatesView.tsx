import { useCallback, useEffect, useMemo, useState } from "react";
import {
  Check,
  Copy,
  FileText,
  Lock,
  Package,
  Pencil,
  Plus,
  RefreshCw,
  Save,
  ShieldCheck,
  Trash2,
} from "lucide-react";
import { api } from "../api";
import { MarkdownContent } from "../components/chat/MarkdownContent";
import { AssetListPane } from "../components/config/AssetListPane";
import {
  getOriginBadgeVariant,
  getTemplateOrigin,
  isReadonlyOrigin,
  renderNamespacedId,
  resolveAssetPluginId,
  type AssetOriginFilter,
  type AssetOriginLabels,
} from "../components/config/assetOrigin";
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
  Textarea,
  toast,
} from "../components/ui";
import { useI18n } from "../i18n";
import { formatShortcut, matchesShortcut } from "../platform";
import type { AssetTemplate } from "../types";

interface Props {
  templates: AssetTemplate[];
  onRefreshAssets: () => Promise<void>;
  initialQuery?: string;
  initialOriginFilter?: AssetOriginFilter;
  onInspectPlugin?: (pluginId: string) => void;
}

const TEMPLATE_STARTERS: Array<{
  key: string;
  label: string;
  id: string;
  body: string;
}> = [
  {
    key: "blank",
    label: "空白",
    id: "",
    body: `---\ntitle: 交付文档模板\ndescription: 描述该模板适用的交付阶段与校验目标\n---\n\n# 交付文档标题\n\n## 1. 背景与目标\n\n## 2. 核心内容\n`,
  },
  {
    key: "prd",
    label: "需求规格 PRD",
    id: "prd",
    body: `---\ntitle: 产品需求规格说明书 (PRD)\ndescription: 规范需求背景、用户故事、范围边界与验收标准\nzf_template:\n  required_frontmatter: [title, status]\n  required_sections:\n    - "## 1. 背景与目标"\n    - "## 2. 需求范围"\n    - "## 3. 验收标准"\n---\n\n# 产品需求规格说明书\n\n## 1. 背景与目标\n\n## 2. 需求范围\n- 纳入范围：\n- 明确不做：\n\n## 3. 验收标准\n- [ ] 核心路径通过验收\n`,
  },
  {
    key: "design-spec",
    label: "技术设计方案",
    id: "design-spec",
    body: `---\ntitle: 技术设计方案\ndescription: 方案选型对比、接口契约、数据模型与风险缓解\nzf_template:\n  required_frontmatter: [title, status]\n  required_sections:\n    - "## 1. 架构与接口设计"\n    - "## 2. 风险与回滚策略"\n---\n\n# 技术设计方案\n\n## 1. 架构与接口设计\n\n## 2. 风险与回滚策略\n`,
  },
  {
    key: "verify-report",
    label: "交付验收报告",
    id: "verify-report",
    body: `---\ntitle: 交付验收报告\ndescription: 汇总测试命令、验收证据、回归结果与残留风险\nzf_template:\n  required_frontmatter: [title, verdict]\n  required_sections:\n    - "## 1. 验证命令与输出"\n    - "## 2. 验收结论"\n---\n\n# 交付验收报告\n\n## 1. 验证命令与输出\n\n## 2. 验收结论\n`,
  },
];

/**
 * 资产中心 · 交付模板库：
 * 统一四层来源分组 + Markdown 预览/分屏编辑 + `zf_template` 结构校验规则展示 + 只读模板一键派生副本。
 */
export function TemplatesView({
  templates,
  onRefreshAssets,
  initialQuery = "",
  initialOriginFilter = "all",
  onInspectPlugin,
}: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState(initialQuery);
  const [originFilter, setOriginFilter] = useState<AssetOriginFilter>(initialOriginFilter);
  const [selectedId, setSelectedId] = useState<string>(templates[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [viewMode, setViewMode] = useState<"rendered" | "split" | "source">("rendered");
  const [busy, setBusy] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<AssetTemplate | null>(null);
  const [copiedKey, setCopiedKey] = useState<"rel" | "path" | null>(null);

  const [draftId, setDraftId] = useState("");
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
    setDraftContent(selected.content_md);
  }, [selected?.id, selected?.updated_at, selected?.content_md, isNew]);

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

  const applyStarter = (starter: (typeof TEMPLATE_STARTERS)[number]) => {
    setDraftId(starter.id);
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
    setIsNew(true);
    setDraftId(`${baseSlug}-custom`);
    setDraftContent(selected.content_md);
    setViewMode("split");
    toast.info(`已基于「${selected.id}」创建自定义模板草稿，请确认 ID 后保存`);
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

  const matchesTemplateQuery = useCallback(
    (tpl: AssetTemplate, q: string) =>
      tpl.id.toLowerCase().includes(q) ||
      tpl.name.toLowerCase().includes(q) ||
      tpl.description.toLowerCase().includes(q) ||
      tpl.rel_path.toLowerCase().includes(q) ||
      (tpl.plugin_id ?? "").toLowerCase().includes(q),
    []
  );

  const previewRefPath = draftId.trim()
    ? `templates/${draftId.trim().replace(/^templates\//, "").replace(/\.md$/, "")}.md`
    : "templates/<id>.md";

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
              <Button variant="primary" size="sm" disabled={busy} onClick={handleStartNew}>
                <Plus size={13} strokeWidth={1.5} /> 新建模板
              </Button>
            </div>
          }
          items={templates}
          query={query}
          onQueryChange={setQuery}
          searchPlaceholder="搜索模板名称、ID 或路径…"
          matchesQuery={matchesTemplateQuery}
          originFilter={originFilter}
          onOriginFilterChange={setOriginFilter}
          getOrigin={getTemplateOrigin}
          getPluginId={(tpl) => resolveAssetPluginId(tpl.id, tpl.plugin_id)}
          originLabels={originLabels}
          emptyIcon={<FileText size={18} strokeWidth={1.5} />}
          emptyTitle="暂无交付模板"
          emptyDescription="交付模板用于约束工作流节点的 Markdown 交付产物结构，并支持随资产包一并导出分发。"
          renderItem={(tpl, origin) => {
            const active = !isNew && selected?.id === tpl.id;
            const readonly = tpl.readonly || isReadonlyOrigin(origin);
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
                subtitle={renderNamespacedId(tpl.id)}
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
                title="选择或新建交付模板"
                description="支持在 YAML Frontmatter 中声明 zf_template.required_frontmatter 与 required_sections，自动校验节点交付文档。"
                action={
                  <Button variant="primary" size="md" onClick={handleStartNew}>
                    <Plus size={14} strokeWidth={1.5} /> 新建模板
                  </Button>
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
                      label="结构校验提示"
                      hint="在顶部 Frontmatter 配置 zf_template 可在产物登记时自动校验必填字段与章节"
                    >
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          gap: 6,
                          height: 32,
                          padding: "0 10px",
                          borderRadius: "var(--zf-radius-md)",
                          border: "1px solid var(--zf-border-subtle)",
                          background: "var(--zf-bg-subtle)",
                          fontSize: "var(--zf-text-xs)",
                          color: "var(--zf-text-secondary)",
                        }}
                      >
                        <code className="zf-mono zf-truncate" style={{ flex: 1 }}>
                          {previewRefPath}
                        </code>
                        <button
                          type="button"
                          className="zf-sidebar-icon-btn"
                          title="复制引用路径"
                          aria-label="复制引用路径"
                          onClick={() => void handleCopyText(previewRefPath, "rel")}
                        >
                          {copiedKey === "rel" ? <Check size={12} /> : <Copy size={12} />}
                        </button>
                      </div>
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
    </div>
  );
}

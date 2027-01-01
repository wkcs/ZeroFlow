import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  Check,
  Copy,
  FolderInput,
  Lock,
  Package,
  Pencil,
  Plus,
  RefreshCw,
  Save,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import { MarkdownContent } from "../components/chat/MarkdownContent";
import { AssetListPane } from "../components/config/AssetListPane";
import { ResizableConfigSplit } from "../components/config/ResizableConfigSplit";
import {
  getLocalSourceShortLabel,
  getOriginBadgeVariant,
  getSkillOrigin,
  isReadonlyOrigin,
  renderNamespacedId,
  resolveAssetPluginId,
  type AssetOriginFilter,
  type AssetOriginLabels,
} from "../components/config/assetOrigin";
import {
  HostScopeBar,
  RemoteHostOfflineState,
} from "../components/remote/HostScopeBar";
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import {
  LOCAL_HOST_ID,
  makeDisconnectedHostStatus,
  useHostStore,
} from "../stores/hostStore";
import { splitNamespacedId } from "../components/studio/studioModel";
import { useI18n } from "../i18n";
import { matchesShortcut } from "../platform";
import {
  Badge,
  Button,
  Card,
  Chip,
  ChipGroup,
  EmptyState,
  Field,
  Input,
  Kbd,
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
import type { HostId, SharedSkill } from "../types";

interface Props {
  skills: SharedSkill[];
  onUpdated: (next: SharedSkill[]) => void;
  isRemote?: boolean;
  remoteLabel?: string | null;
  initialQuery?: string;
  initialOriginFilter?: AssetOriginFilter;
  onInspectPlugin?: (pluginId: string) => void;
}

const SKILL_TEMPLATES: Array<{
  key: string;
  label: string;
  id: string;
  name: string;
  desc: string;
  body: string;
}> = [
  {
    key: "blank",
    label: "空白",
    id: "",
    name: "",
    desc: "",
    body: "",
  },
  {
    key: "review",
    label: "代码审查",
    id: "code-review-guide",
    name: "代码审查准则",
    desc: "审查 PR 或核心代码变更时启用",
    body: `---\nname: code-review-guide\ndescription: "审查 PR 或核心代码变更时启用"\n---\n\n# 代码审查准则\n\n## 必查项\n- 边界条件、错误处理与资源释放\n- 并发安全与锁顺序\n- 是否引入冗余抽象或破坏既有契约\n\n## 输出格式\n按严重级别（阻塞 / 建议 / 提示）列出文件行号与最小修复建议。\n`,
  },
  {
    key: "testing",
    label: "测试规范",
    id: "unit-test-spec",
    name: "单元测试规范",
    desc: "编写或补全自动化测试时启用",
    body: `---\nname: unit-test-spec\ndescription: "编写或补全自动化测试时启用"\n---\n\n# 单元测试规范\n\n## 原则\n- 覆盖主路径、空值/边界值与错误分支\n- 用例彼此独立、可重复、无外部网络依赖\n- 断言行为契约而非内部实现细节\n`,
  },
  {
    key: "security",
    label: "安全审计",
    id: "security-audit",
    name: "安全边界审计",
    desc: "涉及鉴权、命令执行或外部输入时启用",
    body: `---\nname: security-audit\ndescription: "涉及鉴权、命令执行或外部输入时启用"\n---\n\n# 安全边界审计\n\n## 检查清单\n- 输入校验与路径穿越防护\n- 命令拼接与 SQL 注入风险\n- 凭据与密钥避免硬编码或写入日志\n`,
  },
];

/** 技能库：统一四层来源分组 + 模板骨架新建 + 纯净阅读器/分屏编辑 + 只读派生副本。 */
export function SkillsView({
  skills,
  onUpdated,
  isRemote = false,
  remoteLabel,
  initialQuery = "",
  initialOriginFilter = "all",
  onInspectPlugin,
}: Props) {
  const { t } = useI18n();
  const { hosts, statuses } = useHostStore();
  const [scopedHostId, setScopedHostId] = useState<HostId>(LOCAL_HOST_ID);
  const [remoteSkills, setRemoteSkills] = useState<SharedSkill[]>([]);
  const [loadingRemote, setLoadingRemote] = useState(false);
  const activeHostIdRef = useRef<HostId>(scopedHostId);
  const hostScopeGenRef = useRef(0);
  const loadReqSeqRef = useRef(0);
  activeHostIdRef.current = scopedHostId;

  const isRemoteScope = scopedHostId !== LOCAL_HOST_ID;
  const scopedHost = isRemoteScope
    ? hosts.find((h) => h.id === scopedHostId) ?? null
    : null;
  const isScopedOnline = useMemo(() => {
    if (!isRemoteScope) return true;
    const st = statuses[scopedHostId] ?? makeDisconnectedHostStatus(scopedHostId);
    return st.phase === "connected";
  }, [isRemoteScope, scopedHostId, statuses]);
  const effectiveIsRemote = isRemote || isRemoteScope;
  const effectiveRemoteLabel = isRemoteScope
    ? scopedHost?.name ?? scopedHostId
    : remoteLabel;
  const visibleSkills = isRemoteScope ? remoteSkills : skills;

  const [query, setQuery] = useState(initialQuery);
  const [originFilter, setOriginFilter] = useState<AssetOriginFilter>(initialOriginFilter);
  const [selectedId, setSelectedId] = useState<string>(skills[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [viewMode, setViewMode] = useState<"rendered" | "split" | "source">("rendered");
  const [busy, setBusy] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<SharedSkill | null>(null);
  const [remoteSkillPickerOpen, setRemoteSkillPickerOpen] = useState(false);
  const [pathCopied, setPathCopied] = useState(false);

  const [draftId, setDraftId] = useState("");
  const [draftName, setDraftName] = useState("");
  const [draftDesc, setDraftDesc] = useState("");
  const [draftContent, setDraftContent] = useState("");

  // 切换主机时递增代际并清空远端缓存与草稿，防止跨机串数据或 busy 锁死
  const handleSelectScopeHost = useCallback((nextHostId: HostId) => {
    if (nextHostId === activeHostIdRef.current) return;
    hostScopeGenRef.current += 1;
    activeHostIdRef.current = nextHostId;
    setScopedHostId(nextHostId);
    setRemoteSkills([]);
    setLoadingRemote(false);
    setIsNew(false);
    setSelectedId("");
    setDeleteTarget(null);
    setRemoteSkillPickerOpen(false);
    setBusy(false);
    setDraftId("");
    setDraftName("");
    setDraftDesc("");
    setDraftContent("");
  }, []);

  const loadScopedSkills = useCallback(async (targetHostId: HostId) => {
    const scopeGen = hostScopeGenRef.current;
    const seq = ++loadReqSeqRef.current;
    if (targetHostId !== LOCAL_HOST_ID) {
      setLoadingRemote(true);
    }
    try {
      const list = await api.forHost(targetHostId).listSharedSkills();
      if (
        activeHostIdRef.current !== targetHostId ||
        hostScopeGenRef.current !== scopeGen ||
        loadReqSeqRef.current !== seq
      ) {
        return;
      }
      if (targetHostId === LOCAL_HOST_ID) {
        onUpdated(list);
      } else {
        setRemoteSkills(list);
      }
    } catch (e) {
      if (
        activeHostIdRef.current === targetHostId &&
        hostScopeGenRef.current === scopeGen &&
        loadReqSeqRef.current === seq
      ) {
        toast.err(`加载技能库失败：${String(e)}`);
      }
    } finally {
      if (
        activeHostIdRef.current === targetHostId &&
        hostScopeGenRef.current === scopeGen &&
        loadReqSeqRef.current === seq
      ) {
        setLoadingRemote(false);
      }
    }
  }, [onUpdated]);

  // 远端主机在线时自动拉取其技能库；掉线时立即清空远端视图状态防旧数据误改
  useEffect(() => {
    if (!isRemoteScope) return;
    if (!isScopedOnline) {
      hostScopeGenRef.current += 1;
      setRemoteSkills([]);
      setLoadingRemote(false);
      setDeleteTarget(null);
      setRemoteSkillPickerOpen(false);
      setBusy(false);
      return;
    }
    void loadScopedSkills(scopedHostId);
  }, [isRemoteScope, isScopedOnline, scopedHostId, loadScopedSkills]);

  useEffect(() => {
    if (initialQuery) setQuery(initialQuery);
  }, [initialQuery]);

  useEffect(() => {
    if (initialOriginFilter !== "all") setOriginFilter(initialOriginFilter);
  }, [initialOriginFilter]);

  const selected = !isNew
    ? visibleSkills.find((s) => s.id === selectedId) ?? visibleSkills[0] ?? null
    : null;

  useEffect(() => {
    if (isNew || !selected) return;
    setDraftId(selected.id);
    setDraftName(selected.name);
    setDraftDesc(selected.description);
    setDraftContent(selected.content_md);
  }, [selected?.id, selected?.updated_at, isNew]);

  const applyTemplate = (tpl: (typeof SKILL_TEMPLATES)[number]) => {
    setDraftId(tpl.id);
    setDraftName(tpl.name);
    setDraftDesc(tpl.desc);
    setDraftContent(tpl.body);
  };

  const handleStartNew = () => {
    setIsNew(true);
    applyTemplate(SKILL_TEMPLATES[0]);
    setViewMode("split");
  };

  const selectedOrigin = !isNew && selected ? getSkillOrigin(selected) : "custom";
  const selectedPluginId = selected ? resolveAssetPluginId(selected.id, selected.plugin_id) : null;
  const isReadonlySkill = !isNew && selected !== null && isReadonlyOrigin(selectedOrigin);
  const canEdit = isNew || (selected !== null && !isReadonlySkill);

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

  const handleForkSkill = () => {
    if (!selected) return;
    const { localId } = splitNamespacedId(selected.id);
    const baseSlug = (localId || selected.id).replace(/[^a-z0-9_-]/gi, "-").toLowerCase();
    setIsNew(true);
    setDraftId(`${baseSlug}-custom`);
    setDraftName(`${selected.name} (自定义)`);
    setDraftDesc(selected.description);
    setDraftContent(selected.content_md);
    setViewMode("split");
    toast.info(`已基于「${selected.id}」创建自定义 Skill 草稿，请确认 ID 后保存`);
  };
  const hasUnsaved =
    isNew ||
    (selected !== null &&
      (draftName !== selected.name ||
        draftDesc !== selected.description ||
        draftContent !== selected.content_md));

  const applyScopedList = useCallback(
    (targetHostId: HostId, next: SharedSkill[]) => {
      if (targetHostId === LOCAL_HOST_ID) {
        onUpdated(next);
      } else {
        setRemoteSkills(next);
      }
    },
    [onUpdated]
  );

  const handleSaveSkill = useCallback(async () => {
    const cleanId = draftId.trim();
    if (!cleanId) {
      toast.err("请填写 Skill ID");
      return;
    }
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setBusy(true);
    try {
      const hostApi = api.forHost(targetHostId);
      const saved = await hostApi.saveSharedSkill({
        id: cleanId,
        name: draftName.trim() || cleanId,
        description: draftDesc.trim(),
        content_md: draftContent,
        tags: ["zeroflow"],
      });
      const next = await hostApi.listSharedSkills();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      setIsNew(false);
      setSelectedId(saved.id);
      toast.ok(`已保存 Skill「${saved.name}」`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setBusy(false);
      }
    }
  }, [draftId, draftName, draftDesc, draftContent, applyScopedList]);

  // 支持 ⌘S / Ctrl+S 快捷保存
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!isScopedOnline || !canEdit || !hasUnsaved || !draftId.trim()) return;
      if (matchesShortcut(e, "skillSave")) {
        e.preventDefault();
        void handleSaveSkill();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isScopedOnline, canEdit, hasUnsaved, draftId, handleSaveSkill]);

  const importSkillPath = async (picked: string) => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setBusy(true);
    try {
      const hostApi = api.forHost(targetHostId);
      const imported = await hostApi.importSkillFromPath(picked);
      const next = await hostApi.listSharedSkills();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      setIsNew(false);
      setSelectedId(imported.id);
      toast.ok(`已导入 Skill：${imported.id}`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setBusy(false);
      }
    }
  };

  const handleImportSkillDir = async () => {
    if (effectiveIsRemote) {
      setRemoteSkillPickerOpen(true);
      return;
    }
    if (!isTauriEnv()) {
      toast.warn("请在桌面端中选择本地 Skill 目录导入");
      return;
    }
    try {
      const picked = await open({
        directory: true,
        multiple: false,
        title: "选择包含 SKILL.md 的 Skill 目录",
      });
      if (typeof picked !== "string" || !picked.trim()) return;
      await importSkillPath(picked);
    } catch (e) {
      toast.err(String(e));
    }
  };

  const handleScanLocal = async () => {
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setBusy(true);
    try {
      const next = await api.forHost(targetHostId).scanLocalSkills();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      toast.ok(`已同步 Skills，共 ${next.length} 个`);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setBusy(false);
      }
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    const targetHostId = activeHostIdRef.current;
    const scopeGen = hostScopeGenRef.current;
    setBusy(true);
    try {
      const hostApi = api.forHost(targetHostId);
      await hostApi.deleteSharedSkill(deleteTarget.id);
      const next = await hostApi.listSharedSkills();
      if (activeHostIdRef.current !== targetHostId || hostScopeGenRef.current !== scopeGen) return;
      applyScopedList(targetHostId, next);
      if (selected?.id === deleteTarget.id) {
        setSelectedId(next[0]?.id ?? "");
      }
      toast.ok(`已删除 Skill：${deleteTarget.id}`);
      setDeleteTarget(null);
    } catch (e) {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        toast.err(String(e));
      }
    } finally {
      if (activeHostIdRef.current === targetHostId && hostScopeGenRef.current === scopeGen) {
        setBusy(false);
      }
    }
  };

  const handleCopyPath = async (p: string) => {
    try {
      await navigator.clipboard.writeText(p);
      setPathCopied(true);
      window.setTimeout(() => setPathCopied(false), 1400);
    } catch {
      // ignore
    }
  };

  const matchesSkillQuery = useCallback(
    (s: SharedSkill, q: string) =>
      s.id.toLowerCase().includes(q) ||
      s.name.toLowerCase().includes(q) ||
      s.description.toLowerCase().includes(q) ||
      (s.plugin_id ?? "").toLowerCase().includes(q) ||
      (s.source_path ?? "").toLowerCase().includes(q),
    []
  );

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <HostScopeBar
        selectedHostId={scopedHostId}
        onSelectHost={handleSelectScopeHost}
        copyConfigKind="skills"
        onCopied={() => void loadScopedSkills(scopedHostId)}
      />

      {isRemoteScope && !isScopedOnline ? (
        <RemoteHostOfflineState hostId={scopedHostId} resourceLabel="共享技能库" />
      ) : (
        <ResizableConfigSplit
          storageKey="zf.assets.skills.leftPaneWidth"
          ariaLabel="调整技能库列表与编辑区宽度"
        >
          <AssetListPane
            title={t("skills.listTitle")}
            icon={<BookOpen size={14} strokeWidth={1.5} />}
            headerActions={
              <div style={{ display: "inline-flex", gap: 4 }}>
                <Button
                  variant="ghost"
                  size="icon"
                  disabled={busy || loadingRemote}
                  title={t("skills.sync")}
                  aria-label={t("skills.sync")}
                  onClick={() => void handleScanLocal()}
                >
                  <RefreshCw
                    size={13}
                    strokeWidth={1.5}
                    className={busy || loadingRemote ? "zf-spin" : ""}
                  />
                </Button>
                <Button
                  variant="ghost"
                  size="icon"
                  disabled={busy}
                  title={t("skills.importDir")}
                  aria-label={t("skills.importDir")}
                  onClick={() => void handleImportSkillDir()}
                >
                  <FolderInput size={13} strokeWidth={1.5} />
                </Button>
                <Button variant="primary" size="sm" disabled={busy} onClick={handleStartNew}>
                  <Plus size={13} strokeWidth={1.5} /> {t("skills.new")}
                </Button>
              </div>
            }
            items={visibleSkills}
          query={query}
          onQueryChange={setQuery}
          searchPlaceholder={t("skills.searchPlaceholder")}
          matchesQuery={matchesSkillQuery}
          originFilter={originFilter}
          onOriginFilterChange={setOriginFilter}
          getOrigin={getSkillOrigin}
          getPluginId={(s) => resolveAssetPluginId(s.id, s.plugin_id)}
          originLabels={originLabels}
          emptyIcon={<BookOpen size={18} strokeWidth={1.5} />}
          emptyTitle={t("skills.empty")}
          emptyDescription={t("skills.emptyDesc")}
          renderItem={(s, origin) => {
            const active = !isNew && selected?.id === s.id;
            const localShort = origin === "local" ? getLocalSourceShortLabel(s.source) : null;
            return (
              <ListItem
                key={s.id}
                bordered
                selected={active}
                onClick={() => {
                  setIsNew(false);
                  setSelectedId(s.id);
                }}
                title={s.name}
                subtitle={
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}>
                    {renderNamespacedId(s.id)}
                    {localShort && <span>· {localShort}</span>}
                  </span>
                }
                trailing={
                  isReadonlyOrigin(origin) ? (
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
              <EmptyState icon={<BookOpen size={18} strokeWidth={1.5} />} title={t("skills.newTitle")} />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                    <span className="zf-truncate">{isNew ? t("skills.newTitle") : selected?.name ?? draftId}</span>
                    {!isNew && hasUnsaved && (
                      <Badge variant="warn">{t("common.unsaved")}</Badge>
                    )}
                  </span>
                }
                actions={
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    {isNew ? (
                      <Badge variant="accent">{t("skills.draftBadge")}</Badge>
                    ) : (
                      <Badge variant={getOriginBadgeVariant(selectedOrigin)}>
                        {isReadonlySkill && <Lock size={10} strokeWidth={1.5} />}{" "}
                        {selectedOrigin === "plugin" && selectedPluginId
                          ? `${originLabels.plugin} · ${selectedPluginId}`
                          : originLabels[selectedOrigin]}
                      </Badge>
                    )}
                    <SegmentedControl<"rendered" | "split" | "source">
                      value={isReadonlySkill && viewMode === "split" ? "rendered" : viewMode}
                      onChange={setViewMode}
                      options={[
                        { value: "rendered", label: t("skills.viewRendered") },
                        ...(!isReadonlySkill
                          ? [{ value: "split" as const, label: t("skills.viewSplit"), icon: <Pencil size={11} /> }]
                          : []),
                        { value: "source", label: t("skills.viewSource") },
                      ]}
                    />
                  </div>
                }
              />

              <PanelBody style={{ gap: 12 }}>
                {isReadonlySkill && selected && (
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
                  <ChipGroup label={t("skills.templateLabel")}>
                    {SKILL_TEMPLATES.map((tpl) => (
                      <Chip key={tpl.key} onClick={() => applyTemplate(tpl)}>
                        {tpl.label}
                      </Chip>
                    ))}
                  </ChipGroup>
                )}

                {canEdit && (viewMode !== "rendered" || isNew) ? (
                  <>
                    <div className="zf-form-grid-2">
                      <Field label={t("skills.id")}>
                        <Input
                          className="zf-mono"
                          disabled={!isNew}
                          placeholder="rust-code-review"
                          value={draftId}
                          onChange={(e) => setDraftId(e.target.value)}
                        />
                      </Field>
                      <Field label={t("skills.name")}>
                        <Input
                          placeholder="Rust 代码审查准则"
                          value={draftName}
                          onChange={(e) => setDraftName(e.target.value)}
                        />
                      </Field>
                    </div>
                    <Field label={t("skills.triggerDesc")}>
                      <Input
                        placeholder="当需要审查 Rust 并发安全与错误处理时启用"
                        value={draftDesc}
                        onChange={(e) => setDraftDesc(e.target.value)}
                      />
                    </Field>
                  </>
                ) : (
                  <Card variant="subtle" padding="sm" radius="md" className="zf-skill-meta-strip">
                    <div className="zf-skill-meta-top">
                      <code className="zf-inline-code">{selected?.id}</code>
                      {selected?.description && (
                        <span className="zf-skill-meta-desc">{selected.description}</span>
                      )}
                    </div>
                    {selected?.source_path && (
                      <div className="zf-skill-meta-path">
                        <span className="zf-mono zf-truncate" title={selected.source_path}>
                          {selected.source_path}
                        </span>
                        <button
                          type="button"
                          className="zf-sidebar-icon-btn"
                          title={t("skills.copyPath")}
                          aria-label={t("skills.copyPath")}
                          onClick={() => void handleCopyPath(selected.source_path!)}
                        >
                          {pathCopied ? <Check size={12} /> : <Copy size={12} />}
                        </button>
                      </div>
                    )}
                  </Card>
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
                        placeholder="# Skill Markdown"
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
                      placeholder="# Skill Markdown"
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
                  {!isNew && selected && !isReadonlySkill && (
                    <Button
                      variant="danger"
                      size="md"
                      disabled={busy}
                      onClick={() => setDeleteTarget(selected)}
                    >
                      <Trash2 size={14} strokeWidth={1.5} /> {t("common.delete")}
                    </Button>
                  )}
                  {isReadonlySkill ? (
                    <span className="zf-text-xs zf-text-muted">
                      {selectedOrigin === "plugin"
                        ? t("skills.readonlyPlugin")
                        : t("skills.readonlyBuiltin")}
                    </span>
                  ) : null}
                </div>

                {isReadonlySkill ? (
                  <Button variant="primary" size="md" onClick={handleForkSkill}>
                    <Copy size={14} strokeWidth={1.5} /> {t("assets.forkCopy")}
                  </Button>
                ) : (
                  <div style={{ display: "inline-flex", gap: 8 }}>
                    {isNew && (
                      <Button
                        variant="ghost"
                        size="md"
                        onClick={() => {
                          setIsNew(false);
                          setViewMode("rendered");
                        }}
                      >
                        {t("common.cancel")}
                      </Button>
                    )}
                    <Button
                      variant="primary"
                      size="md"
                      disabled={busy || !draftId.trim() || (!hasUnsaved && !isNew)}
                      onClick={() => void handleSaveSkill()}
                    >
                      <Save size={14} strokeWidth={1.5} /> {busy ? t("common.saving") : t("common.save")}
                      <Kbd shortcut="skillSave" />
                    </Button>
                  </div>
                )}
              </PanelFooter>
            </>
          )}
        </Panel>
      </ResizableConfigSplit>
      )}

      <Modal
        open={deleteTarget !== null}
        onClose={() => setDeleteTarget(null)}
        title={t("common.delete")}
        footer={
          <>
            <Button variant="ghost" size="md" onClick={() => setDeleteTarget(null)}>
              {t("common.cancel")}
            </Button>
            <Button variant="danger" size="md" disabled={busy} onClick={() => void handleConfirmDelete()}>
              {t("common.delete")}
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          {deleteTarget?.name} (<code className="zf-inline-code">{deleteTarget?.id}</code>)
        </div>
      </Modal>

      {effectiveIsRemote && isScopedOnline && (
        <RemotePathPickerModal
          open={remoteSkillPickerOpen}
          onClose={() => setRemoteSkillPickerOpen(false)}
          mode="directory"
          title="选择远端 Skill 目录"
          hostId={isRemoteScope ? scopedHostId : undefined}
          hostLabel={effectiveRemoteLabel ?? undefined}
          onSelect={(picked) => {
            void importSkillPath(picked);
          }}
        />
      )}
    </div>
  );
}

import { useCallback, useEffect, useMemo, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  Check,
  Copy,
  FolderInput,
  Lock,
  Pencil,
  Plus,
  RefreshCw,
  Save,
  Search,
  Trash2,
} from "lucide-react";
import { api, isTauriEnv } from "../api";
import { MarkdownContent } from "../components/chat/MarkdownContent";
import { RemotePathPickerModal } from "../components/remote/RemotePathPickerModal";
import { useI18n } from "../i18n";
import { formatShortcut, matchesShortcut } from "../platform";
import {
  Badge,
  Button,
  EmptyState,
  Field,
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  Textarea,
  toast,
} from "../components/ui";
import type { SharedSkill } from "../types";

interface Props {
  skills: SharedSkill[];
  onUpdated: (next: SharedSkill[]) => void;
  isRemote?: boolean;
  remoteLabel?: string | null;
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
    body: `---\nname: my-skill\ndescription: "描述何时启用该工程技能"\n---\n\n# 技能指南\n\n## 步骤\n1. 读取上下文\n2. 执行并验证结果\n`,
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

function sourceBadgeMeta(source: string, pluginId?: string | null): {
  label: string;
  variant: "info" | "ok" | "accent" | "neutral";
} {
  switch (source) {
    case "builtin":
      return { label: "内置", variant: "info" };
    case "plugin":
      return { label: pluginId ? `插件 · ${pluginId}` : "插件", variant: "info" };
    case "agents_home":
      return { label: ".agents", variant: "accent" };
    case "zeroflow":
      return { label: ".zeroflow", variant: "ok" };
    default:
      return { label: source, variant: "neutral" };
  }
}

/** 借鉴 Qoder / Codex 的 Skills 库：分组浏览 + 模板骨架新建 + 纯净阅读器优先视图。 */
export function SkillsView({ skills, onUpdated, isRemote = false, remoteLabel }: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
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

  const selected = !isNew
    ? skills.find((s) => s.id === selectedId) ?? skills[0] ?? null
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

  const isBuiltin = !isNew && selected?.source === "builtin";
  const isPlugin = !isNew && Boolean(selected?.source === "plugin" || selected?.plugin_id);
  const isReadonlySkill = isBuiltin || isPlugin;
  const canEdit = isNew || (selected !== null && !isReadonlySkill);
  const hasUnsaved =
    isNew ||
    (selected !== null &&
      (draftName !== selected.name ||
        draftDesc !== selected.description ||
        draftContent !== selected.content_md));

  const handleSaveSkill = useCallback(async () => {
    const cleanId = draftId.trim();
    if (!cleanId) {
      toast.err("请填写 Skill ID");
      return;
    }
    setBusy(true);
    try {
      const saved = await api.saveSharedSkill({
        id: cleanId,
        name: draftName.trim() || cleanId,
        description: draftDesc.trim(),
        content_md: draftContent,
        tags: ["zeroflow"],
      });
      const next = await api.listSharedSkills();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(saved.id);
      toast.ok(`已保存 Skill「${saved.name}」`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  }, [draftId, draftName, draftDesc, draftContent, onUpdated]);

  // 支持 ⌘S / Ctrl+S 快捷保存
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (!canEdit || !hasUnsaved || !draftId.trim()) return;
      if (matchesShortcut(e, "skillSave")) {
        e.preventDefault();
        void handleSaveSkill();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [canEdit, hasUnsaved, draftId, handleSaveSkill]);

  const importSkillPath = async (picked: string) => {
    setBusy(true);
    try {
      const imported = await api.importSkillFromPath(picked);
      const next = await api.listSharedSkills();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(imported.id);
      toast.ok(`已导入 Skill：${imported.id}`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleImportSkillDir = async () => {
    if (isRemote) {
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
    setBusy(true);
    try {
      const next = await api.scanLocalSkills();
      onUpdated(next);
      toast.ok(`已同步 Skills，共 ${next.length} 个`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    setBusy(true);
    try {
      await api.deleteSharedSkill(deleteTarget.id);
      const next = await api.listSharedSkills();
      onUpdated(next);
      if (selected?.id === deleteTarget.id) {
        setSelectedId(next[0]?.id ?? "");
      }
      toast.ok(`已删除 Skill：${deleteTarget.id}`);
      setDeleteTarget(null);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setBusy(false);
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

  const { customSkills, builtinSkills } = useMemo(() => {
    const q = query.trim().toLowerCase();
    const match = (s: SharedSkill) =>
      !q ||
      s.id.toLowerCase().includes(q) ||
      s.name.toLowerCase().includes(q) ||
      s.description.toLowerCase().includes(q) ||
      (s.source_path ?? "").toLowerCase().includes(q);
    const custom: SharedSkill[] = [];
    const builtin: SharedSkill[] = [];
    for (const s of skills) {
      if (!match(s)) continue;
      if (s.source === "builtin" || s.source === "plugin" || Boolean(s.plugin_id)) {
        builtin.push(s);
      } else {
        custom.push(s);
      }
    }
    return { customSkills: custom, builtinSkills: builtin };
  }, [skills, query]);

  const selectedSourceMeta = selected ? sourceBadgeMeta(selected.source, selected.plugin_id) : null;

  const renderSkillRow = (s: SharedSkill) => {
    const active = !isNew && selected?.id === s.id;
    const meta = sourceBadgeMeta(s.source, s.plugin_id);
    return (
      <button
        key={s.id}
        type="button"
        className={`zf-agent-list-row ${active ? "is-selected" : ""}`.trim()}
        onClick={() => {
          setIsNew(false);
          setSelectedId(s.id);
        }}
      >
        <div className="zf-agent-list-row-top">
          <span className="zf-agent-list-row-name">{s.name}</span>
          <span className="zf-asset-picker-badge">{meta.label}</span>
        </div>
        <div className="zf-agent-list-row-bottom">
          <span className="zf-agent-list-row-id zf-mono">{s.id}</span>
        </div>
      </button>
    );
  };

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-config-split">
        <Panel>
          <PanelHeader
            title={t("skills.listTitle")}
            icon={<BookOpen size={14} strokeWidth={1.5} />}
            actions={
              <div style={{ display: "inline-flex", gap: 4 }}>
                <Button
                  variant="ghost"
                  size="icon"
                  disabled={busy}
                  title={t("skills.sync")}
                  aria-label={t("skills.sync")}
                  onClick={() => void handleScanLocal()}
                >
                  <RefreshCw size={13} strokeWidth={1.5} className={busy ? "zf-spin" : ""} />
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
          />
          <PanelBody style={{ gap: 10 }}>
            <Input
              leftIcon={<Search size={14} strokeWidth={1.5} />}
              placeholder={t("skills.searchPlaceholder")}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />

            {customSkills.length === 0 && builtinSkills.length === 0 ? (
              <EmptyState
                icon={<BookOpen size={18} strokeWidth={1.5} />}
                title={t("skills.empty")}
                description={t("skills.emptyDesc")}
              />
            ) : (
              <div className="zf-skill-groups">
                {customSkills.length > 0 && (
                  <div className="zf-skill-group">
                    <div className="zf-skill-group-label">{t("skills.groupCustom")}</div>
                    <div className="zf-agent-list">{customSkills.map(renderSkillRow)}</div>
                  </div>
                )}
                {builtinSkills.length > 0 && (
                  <div className="zf-skill-group">
                    <div className="zf-skill-group-label">{t("skills.groupBuiltin")}</div>
                    <div className="zf-agent-list">{builtinSkills.map(renderSkillRow)}</div>
                  </div>
                )}
              </div>
            )}
          </PanelBody>
        </Panel>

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
                    {isReadonlySkill ? (
                      <Badge variant="info">
                        <Lock size={10} strokeWidth={1.5} />{" "}
                        {isPlugin ? t("skills.readonlyPlugin") : t("skills.readonlyBuiltin")}
                      </Badge>
                    ) : selectedSourceMeta ? (
                      <Badge variant={selectedSourceMeta.variant}>{selectedSourceMeta.label}</Badge>
                    ) : (
                      <Badge variant="accent">{t("skills.draftBadge")}</Badge>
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
                {isNew && (
                  <div className="zf-template-strip">
                    <span className="zf-template-strip-label">{t("skills.templateLabel")}</span>
                    <div className="zf-mcp-quick-chips">
                      {SKILL_TEMPLATES.map((tpl) => (
                        <button
                          key={tpl.key}
                          type="button"
                          className="zf-mcp-quick-chip"
                          onClick={() => applyTemplate(tpl)}
                        >
                          {tpl.label}
                        </button>
                      ))}
                    </div>
                  </div>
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
                  <div className="zf-skill-meta-strip">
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
                  </div>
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
                      {isPlugin ? t("skills.readonlyPlugin") : t("skills.readonlyBuiltin")}
                    </span>
                  ) : (
                    <span className="zf-text-2xs zf-text-faint">{formatShortcut("skillSave")}</span>
                  )}
                </div>

                {canEdit && (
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
                    </Button>
                  </div>
                )}
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>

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

      {isRemote && (
        <RemotePathPickerModal
          open={remoteSkillPickerOpen}
          onClose={() => setRemoteSkillPickerOpen(false)}
          mode="directory"
          title="Select remote Skill folder"
          hostLabel={remoteLabel ?? undefined}
          onSelect={(picked) => {
            void importSkillPath(picked);
          }}
        />
      )}
    </div>
  );
}

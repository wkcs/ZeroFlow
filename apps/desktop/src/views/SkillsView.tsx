import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  Download,
  FolderInput,
  FolderOpen,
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
import {
  Badge,
  Button,
  Card,
  CodeBlock,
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

export function SkillsView({ skills, onUpdated, isRemote = false, remoteLabel }: Props) {
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string>(skills[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [viewMode, setViewMode] = useState<"rendered" | "split" | "source">("rendered");
  const [busy, setBusy] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<SharedSkill | null>(null);
  const [remoteSkillPickerOpen, setRemoteSkillPickerOpen] = useState(false);

  // Editable draft state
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

  const handleStartNew = () => {
    setIsNew(true);
    setDraftId("");
    setDraftName("");
    setDraftDesc("");
    setDraftContent(
      `---\nname: my-skill\ndescription: "描述何时触发该工程技能"\n---\n\n# 工程技能指南\n\n## 执行步骤\n1. 先读取相关上下文\n2. 严格验证修改结果\n`
    );
    setViewMode("split");
  };

  const handleSaveSkill = async () => {
    const cleanId = draftId.trim();
    if (!cleanId) {
      toast.err("请填写 Skill ID（如 rust-perf-audit）");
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
  };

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
      toast.ok(`已同步${isRemote ? "远端" : "本机"} Skills，共 ${next.length} 个`);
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

  const filtered = skills.filter((s) => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      s.id.toLowerCase().includes(q) ||
      s.name.toLowerCase().includes(q) ||
      s.description.toLowerCase().includes(q) ||
      (s.source_path ?? "").toLowerCase().includes(q)
    );
  });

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
  const selectedSourceMeta = selected ? sourceBadgeMeta(selected.source, selected.plugin_id) : null;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <BookOpen size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">Skills 工程技能库</h2>
          <Badge variant="neutral" className="zf-tabular">
            {skills.length}
          </Badge>
        </div>

        <div className="zf-view-actions">
          <div style={{ width: 190 }}>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="搜索 Skill..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <Button variant="secondary" size="sm" disabled={busy} onClick={() => void handleScanLocal()}>
            {busy ? <RefreshCw size={14} className="zf-spin" /> : <Download size={14} />}
            {isRemote ? "同步远端" : "同步本机"}
          </Button>
          <Button variant="secondary" size="sm" disabled={busy} onClick={() => void handleImportSkillDir()}>
            <FolderInput size={14} /> 导入目录
          </Button>
          <Button variant="primary" size="sm" disabled={busy} onClick={handleStartNew}>
            <Plus size={14} /> 新建 Skill
          </Button>
        </div>
      </div>

      <div className="zf-config-split">
        <Panel>
          <PanelHeader title="已安装 Skills" icon={<BookOpen size={14} />} />
          <PanelBody>
            <div
              className="zf-mono"
              style={{
                fontSize: "var(--zf-text-2xs)",
                color: "var(--zf-text-muted)",
                padding: "6px 8px",
                borderRadius: "var(--zf-radius-md)",
                background: "var(--zf-bg-subtle)",
                border: "1px solid var(--zf-border-subtle)",
                display: "flex",
                alignItems: "center",
                gap: 6,
              }}
              title="ZeroFlow 会自动加载这两个目录下的 Skills"
            >
              <FolderOpen size={12} style={{ flexShrink: 0 }} />
              <span className="zf-truncate">~/.zeroflow/skills · ~/.agents/skills</span>
            </div>

            {filtered.length === 0 ? (
              <EmptyState
                icon={<BookOpen size={18} />}
                title="暂无 Skill"
                description="可直接点击「新建 Skill」在工作台内编写，或点击「导入目录」导入已有 SKILL.md。"
              />
            ) : (
              filtered.map((s) => {
                const active = !isNew && selected?.id === s.id;
                const meta = sourceBadgeMeta(s.source, s.plugin_id);
                return (
                  <Card
                    key={s.id}
                    variant="interactive"
                    selected={active}
                    padding="sm"
                    onClick={() => {
                      setIsNew(false);
                      setSelectedId(s.id);
                    }}
                    style={{ display: "flex", flexDirection: "column", gap: 4 }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 6 }}>
                      <strong style={{ fontSize: "var(--zf-text-sm)" }}>{s.name}</strong>
                      <Badge variant={meta.variant}>{meta.label}</Badge>
                    </div>
                    <code className="zf-model-id">{s.id}</code>
                    {s.description && (
                      <span
                        style={{
                          fontSize: "var(--zf-text-2xs)",
                          color: "var(--zf-text-muted)",
                          display: "-webkit-box",
                          WebkitLineClamp: 2,
                          WebkitBoxOrient: "vertical",
                          overflow: "hidden",
                        }}
                      >
                        {s.description}
                      </span>
                    )}
                  </Card>
                );
              })
            )}
          </PanelBody>
        </Panel>

        <Panel>
          {!isNew && !selected ? (
            <PanelBody>
              <EmptyState icon={<BookOpen size={18} />} title="选择或新建 Skill" />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={isNew ? "新建工程 Skill" : selected?.name ?? draftId}
                actions={
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    {isReadonlySkill ? (
                      <Badge variant="info">
                        <Lock size={10} /> {isPlugin ? `插件只读 · ${selected?.plugin_id ?? ""}` : "内置只读"}
                      </Badge>
                    ) : selectedSourceMeta ? (
                      <Badge variant={selectedSourceMeta.variant}>{selectedSourceMeta.label}</Badge>
                    ) : (
                      <Badge variant="accent">新建草稿</Badge>
                    )}
                    <SegmentedControl<"rendered" | "split" | "source">
                      value={isReadonlySkill && viewMode === "split" ? "rendered" : viewMode}
                      onChange={setViewMode}
                      options={[
                        { value: "rendered", label: "预览" },
                        ...(!isReadonlySkill ? [{ value: "split" as const, label: "分屏编辑", icon: <Pencil size={11} /> }] : []),
                        { value: "source", label: isReadonlySkill ? "源码" : "编辑源码" },
                      ]}
                    />
                  </div>
                }
              />

              <PanelBody style={{ gap: 12 }}>
                {canEdit && (viewMode !== "rendered" || isNew) ? (
                  <div className="zf-form-grid-2">
                    <Field label="Skill ID" hint={isNew ? "小写字母开头，将保存至 ~/.zeroflow/skills/<id>/" : undefined}>
                      <Input
                        className="zf-mono"
                        disabled={!isNew}
                        placeholder="rust-code-review"
                        value={draftId}
                        onChange={(e) => setDraftId(e.target.value)}
                      />
                    </Field>
                    <Field label="显示名称">
                      <Input
                        placeholder="Rust 代码审查准则"
                        value={draftName}
                        onChange={(e) => setDraftName(e.target.value)}
                      />
                    </Field>
                  </div>
                ) : (
                  <Card variant="subtle" padding="sm" style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <code className="zf-inline-code">{selected?.id}</code>
                      {(selected?.tags ?? []).map((tag) => (
                        <Badge key={tag} variant="neutral">
                          {tag}
                        </Badge>
                      ))}
                    </div>
                    {selected?.description && (
                      <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                        {selected.description}
                      </div>
                    )}
                    {selected?.source_path && (
                      <div
                        className="zf-mono zf-truncate"
                        style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                        title={selected.source_path}
                      >
                        路径：{selected.source_path}
                      </div>
                    )}
                  </Card>
                )}

                {canEdit && (viewMode !== "rendered" || isNew) && (
                  <Field label="触发描述（用于 Agent 渐进披露自动识别何时加载）">
                    <Input
                      placeholder="例如：当需要审查 Rust 并发安全与错误处理时启用"
                      value={draftDesc}
                      onChange={(e) => setDraftDesc(e.target.value)}
                    />
                  </Field>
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
                        placeholder="# Skill Markdown 内容..."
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
                      placeholder="# Skill Markdown 内容..."
                    />
                  ) : (
                    <CodeBlock title="SKILL.md" language="markdown" code={draftContent || "(空)"} />
                  )}
                </div>
              </PanelBody>

              <PanelFooter>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                  {!isNew && selected && !isReadonlySkill && (
                    <Button
                      variant="danger"
                      size="sm"
                      disabled={busy}
                      onClick={() => setDeleteTarget(selected)}
                    >
                      <Trash2 size={14} /> 删除
                    </Button>
                  )}
                  {isReadonlySkill && (
                    <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                      {isPlugin
                        ? "此 Skill 随所属资产插件提供，不可单独编辑或删除；请前往「设置 → 插件」管理所属插件"
                        : "内置协议 Skill 受保护不可修改；可点击右上角「新建 Skill」创建自定义技能"}
                    </span>
                  )}
                </div>

                {canEdit && (
                  <div style={{ display: "inline-flex", gap: 8 }}>
                    {isNew && (
                      <Button
                        variant="ghost"
                        size="sm"
                        onClick={() => {
                          setIsNew(false);
                          setViewMode("rendered");
                        }}
                      >
                        取消
                      </Button>
                    )}
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={busy || !draftId.trim() || (!hasUnsaved && !isNew)}
                      onClick={() => void handleSaveSkill()}
                    >
                      <Save size={14} /> {busy ? "保存中..." : "保存到本地 Skill 库"}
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
        title="删除 Skill"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteTarget(null)}>
              取消
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void handleConfirmDelete()}>
              确认删除
            </Button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 8, fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          <div>
            确定要删除 Skill <strong>{deleteTarget?.name}</strong>（
            <code className="zf-inline-code">{deleteTarget?.id}</code>）？
          </div>
          {deleteTarget?.source_path && (
            <div className="zf-mono" style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
              将移除本地目录：{deleteTarget.source_path}
            </div>
          )}
        </div>
      </Modal>

      {isRemote && (
        <RemotePathPickerModal
          open={remoteSkillPickerOpen}
          onClose={() => setRemoteSkillPickerOpen(false)}
          mode="directory"
          title="选择远端 Skill 目录（含 SKILL.md）"
          hostLabel={remoteLabel ?? undefined}
          onSelect={(picked) => {
            void importSkillPath(picked);
          }}
        />
      )}
    </div>
  );
}

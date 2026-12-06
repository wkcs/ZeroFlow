import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import {
  BookOpen,
  Download,
  FolderInput,
  FolderOpen,
  RefreshCw,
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
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  SegmentedControl,
  toast,
} from "../components/ui";
import type { SharedSkill } from "../types";

interface Props {
  skills: SharedSkill[];
  onUpdated: (next: SharedSkill[]) => void;
  isRemote?: boolean;
  remoteLabel?: string | null;
}

function sourceBadgeMeta(source: string): {
  label: string;
  variant: "info" | "ok" | "accent" | "neutral";
} {
  switch (source) {
    case "builtin":
      return { label: "内置", variant: "info" };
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
  const [viewMode, setViewMode] = useState<"rendered" | "source">("rendered");
  const [busy, setBusy] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<SharedSkill | null>(null);
  const [remoteSkillPickerOpen, setRemoteSkillPickerOpen] = useState(false);

  const selected = skills.find((s) => s.id === selectedId) ?? skills[0] ?? null;

  const importSkillPath = async (picked: string) => {
    setBusy(true);
    try {
      const imported = await api.importSkillFromPath(picked);
      const next = await api.listSharedSkills();
      onUpdated(next);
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

  const selectedSourceMeta = selected ? sourceBadgeMeta(selected.source) : null;

  return (
    <div
      style={{
        display: "flex",
        flexDirection: "column",
        gap: "var(--zf-gap)",
        flex: 1,
        minHeight: 0,
      }}
    >
      <div className="zf-view-header">
        <div className="zf-view-title-group">
          <BookOpen size={17} style={{ color: "var(--zf-text-secondary)" }} />
          <h2 className="zf-view-title">Skills</h2>
          <Badge variant="neutral" className="zf-tabular">
            {skills.length}
          </Badge>
        </div>

        <div className="zf-view-actions">
          <div style={{ width: 200 }}>
            <Input
              leftIcon={<Search size={13} />}
              placeholder="搜索 Skill..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <Button
            variant="secondary"
            size="sm"
            disabled={busy}
            onClick={() => void handleScanLocal()}
          >
            {busy ? <RefreshCw size={14} className="zf-spin" /> : <Download size={14} />}
            {isRemote ? "同步远端" : "同步本机"}
          </Button>
          <Button
            variant="primary"
            size="sm"
            disabled={busy}
            onClick={() => void handleImportSkillDir()}
          >
            <FolderInput size={14} /> 导入 Skill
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
                description="可点击右上角「导入 Skill」将本地 Skill 目录导入 ~/.zeroflow/skills，或直接放入 ~/.agents/skills。"
              />
            ) : (
              filtered.map((s) => {
                const active = selected?.id === s.id;
                const meta = sourceBadgeMeta(s.source);
                return (
                  <Card
                    key={s.id}
                    variant="interactive"
                    selected={active}
                    padding="sm"
                    onClick={() => setSelectedId(s.id)}
                    style={{ display: "flex", flexDirection: "column", gap: 4 }}
                  >
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        gap: 6,
                      }}
                    >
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
          {!selected ? (
            <PanelBody>
              <EmptyState icon={<BookOpen size={18} />} title="选择 Skill 查看详情" />
            </PanelBody>
          ) : (
            <>
              <PanelHeader
                title={selected.name}
                actions={
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                    {selectedSourceMeta && (
                      <Badge variant={selectedSourceMeta.variant}>
                        {selectedSourceMeta.label}
                      </Badge>
                    )}
                    <SegmentedControl<"rendered" | "source">
                      value={viewMode}
                      onChange={setViewMode}
                      options={[
                        { value: "rendered", label: "预览" },
                        { value: "source", label: "源码" },
                      ]}
                    />
                  </div>
                }
              />

              <PanelBody style={{ gap: 12 }}>
                <Card
                  variant="subtle"
                  padding="sm"
                  style={{ display: "flex", flexDirection: "column", gap: 5 }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <code className="zf-inline-code">{selected.id}</code>
                    {selected.tags.map((tag) => (
                      <Badge key={tag} variant="neutral">
                        {tag}
                      </Badge>
                    ))}
                  </div>
                  {selected.description && (
                    <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-secondary)" }}>
                      {selected.description}
                    </div>
                  )}
                  {selected.source_path && (
                    <div
                      className="zf-mono zf-truncate"
                      style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}
                      title={selected.source_path}
                    >
                      路径：{selected.source_path}
                    </div>
                  )}
                </Card>

                <div style={{ flex: 1, minHeight: 0 }}>
                  {viewMode === "rendered" ? (
                    <div className="zf-doc-surface">
                      <MarkdownContent content={selected.content_md} variant="document" />
                    </div>
                  ) : (
                    <CodeBlock
                      title="SKILL.md"
                      language="markdown"
                      code={selected.content_md || "(空)"}
                    />
                  )}
                </div>
              </PanelBody>

              <PanelFooter>
                <span style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)" }}>
                  仅支持只读预览、导入与删除（请在外部编辑器中修改 Skill 文件）
                </span>
                {selected.source !== "builtin" && (
                  <Button
                    variant="danger"
                    size="sm"
                    disabled={busy}
                    onClick={() => setDeleteTarget(selected)}
                  >
                    <Trash2 size={14} /> 删除
                  </Button>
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
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            gap: 8,
            fontSize: "var(--zf-text-sm)",
            color: "var(--zf-text-secondary)",
          }}
        >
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
          onSelect={(picked) => void importSkillPath(picked)}
        />
      )}
    </div>
  );
}

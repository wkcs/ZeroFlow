import { useEffect, useState } from "react";
import { BookOpen, Download, Plus, Save, Search, Trash2 } from "lucide-react";
import { api } from "../api";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  Field,
  Input,
  Panel,
  PanelBody,
  PanelFooter,
  PanelHeader,
  Textarea,
  ToastBanner,
} from "../components/ui";
import type { SharedSkill } from "../types";

interface Props {
  skills: SharedSkill[];
  onUpdated: (next: SharedSkill[]) => void;
}

export function SkillsView({ skills, onUpdated }: Props) {
  const [query, setQuery] = useState("");
  const [selectedId, setSelectedId] = useState<string>(skills[0]?.id ?? "");
  const [isNew, setIsNew] = useState(false);
  const [skId, setSkId] = useState("");
  const [skName, setSkName] = useState("");
  const [skDesc, setSkDesc] = useState("");
  const [skTags, setSkTags] = useState("");
  const [skContent, setSkContent] = useState("");
  const [skEnabled, setSkEnabled] = useState(true);
  const [notice, setNotice] = useState<{ tone: "ok" | "err" | "info"; text: string } | null>(null);

  const selected = skills.find((s) => s.id === selectedId) ?? skills[0] ?? null;

  useEffect(() => {
    if (isNew || !selected) return;
    setSkId(selected.id);
    setSkName(selected.name);
    setSkDesc(selected.description);
    setSkTags(selected.tags.join(", "));
    setSkContent(selected.content_md);
    setSkEnabled(selected.enabled);
  }, [selected?.id, selected?.updated_at, isNew]);

  const handleNew = () => {
    setIsNew(true);
    setSkId("");
    setSkName("");
    setSkDesc("");
    setSkTags("");
    setSkContent("# Skill\n\n");
    setSkEnabled(true);
  };

  const handleSave = async () => {
    try {
      const saved = await api.saveSharedSkill({
        id: skId.trim(),
        name: skName.trim() || skId.trim(),
        description: skDesc.trim(),
        content_md: skContent,
        tags: skTags
          .split(",")
          .map((t) => t.trim())
          .filter(Boolean),
        enabled: skEnabled,
      });
      const next = await api.listSharedSkills();
      onUpdated(next);
      setIsNew(false);
      setSelectedId(saved.id);
      setNotice({ tone: "ok", text: `已保存 ${saved.id}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    }
  };

  const handleDelete = async () => {
    if (!selected) return;
    try {
      await api.deleteSharedSkill(selected.id);
      const next = await api.listSharedSkills();
      onUpdated(next);
      setSelectedId(next[0]?.id ?? "");
      setNotice({ tone: "ok", text: `已删除 ${selected.id}` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    }
  };

  const handleScanLocal = async () => {
    try {
      const next = await api.scanLocalSkills();
      onUpdated(next);
      setNotice({ tone: "info", text: `共 ${next.length} 个 Skill` });
    } catch (e) {
      setNotice({ tone: "err", text: String(e) });
    }
  };

  const filtered = skills.filter((s) => {
    const q = query.trim().toLowerCase();
    if (!q) return true;
    return (
      s.id.toLowerCase().includes(q) ||
      s.name.toLowerCase().includes(q) ||
      s.description.toLowerCase().includes(q)
    );
  });

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--zf-gap)", flex: 1, minHeight: 0 }}>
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
              placeholder="搜索..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <Button variant="secondary" size="sm" onClick={() => void handleScanLocal()}>
            <Download size={14} /> 导入本机
          </Button>
          <Button variant="primary" size="sm" onClick={handleNew}>
            <Plus size={14} /> 新建
          </Button>
        </div>
      </div>

      {notice && (
        <ToastBanner tone={notice.tone} onClose={() => setNotice(null)}>
          {notice.text}
        </ToastBanner>
      )}

      <div className="zf-config-split">
        <Panel>
          <PanelHeader title="Skills" icon={<BookOpen size={14} />} />
          <PanelBody>
            {filtered.length === 0 ? (
              <EmptyState title="暂无 Skill" />
            ) : (
              filtered.map((s) => {
                const active = !isNew && selected?.id === s.id;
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
                      <Badge variant={s.enabled ? "ok" : "neutral"}>{s.source}</Badge>
                    </div>
                    <code className="zf-model-id">{s.id}</code>
                    {s.description && (
                      <span style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-muted)" }}>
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
              <PanelHeader title={isNew ? "新建 Skill" : selected?.name ?? skId} />
              <PanelBody style={{ gap: 12 }}>
                <div className="zf-form-grid-2">
                  <Field label="ID">
                    <Input
                      className="zf-mono"
                      disabled={!isNew && !!selected}
                      placeholder="rust-testing"
                      value={skId}
                      onChange={(e) => setSkId(e.target.value)}
                    />
                  </Field>
                  <Field label="名称">
                    <Input
                      placeholder="Rust 单测规范"
                      value={skName}
                      onChange={(e) => setSkName(e.target.value)}
                    />
                  </Field>
                </div>

                <div className="zf-form-grid-2">
                  <Field label="描述">
                    <Input value={skDesc} onChange={(e) => setSkDesc(e.target.value)} />
                  </Field>
                  <Field label="标签">
                    <Input
                      placeholder="逗号分隔"
                      value={skTags}
                      onChange={(e) => setSkTags(e.target.value)}
                    />
                  </Field>
                </div>

                <label style={{ display: "flex", alignItems: "center", gap: 8, fontSize: "var(--zf-text-xs)" }}>
                  <input
                    type="checkbox"
                    checked={skEnabled}
                    onChange={(e) => setSkEnabled(e.target.checked)}
                  />
                  启用
                </label>

                <Field label="SKILL.md">
                  <Textarea
                    className="zf-mono"
                    style={{ minHeight: 300, fontSize: 12 }}
                    value={skContent}
                    onChange={(e) => setSkContent(e.target.value)}
                  />
                </Field>
              </PanelBody>
              <PanelFooter>
                <div>
                  {!isNew && selected && selected.source !== "builtin" && (
                    <Button variant="danger" size="sm" onClick={() => void handleDelete()}>
                      <Trash2 size={14} /> 删除
                    </Button>
                  )}
                </div>
                <Button
                  variant="primary"
                  size="sm"
                  disabled={!skId.trim()}
                  onClick={() => void handleSave()}
                >
                  <Save size={14} /> 保存
                </Button>
              </PanelFooter>
            </>
          )}
        </Panel>
      </div>
    </div>
  );
}

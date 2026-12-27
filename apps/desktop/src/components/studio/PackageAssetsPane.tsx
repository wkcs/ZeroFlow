import { useCallback, useEffect, useMemo, useState } from "react";
import {
  BookOpen,
  Bot,
  FileCode2,
  FileText,
  FolderOpen,
  Lock,
  Package,
  Plus,
  RefreshCw,
  Save,
  Settings2,
  Trash2,
} from "lucide-react";
import { api } from "../../api";
import { Badge, Button, EmptyState, Field, Input, Modal, Textarea, toast } from "../ui";
import type { PackageFileContent, PackageFileEntry } from "../../types";

interface Props {
  activeEntryKey: string | null;
  isBuiltinCurrent: boolean;
  onRequestForkBuiltin: () => void;
  onWorkflowYamlUpdated?: (nextYaml: string) => void;
  onPackageRepacked?: () => Promise<void>;
}

type AssetTemplateKind = "agent" | "skill" | "template";

function categoryLabel(cat: string): string {
  switch (cat) {
    case "workflow":
      return "核心流程";
    case "manifest":
      return "包清单";
    case "agent":
      return "配套 Agent";
    case "skill":
      return "配套 Skill";
    case "template":
      return "交付模板";
    case "config":
      return "配置";
    default:
      return "其他资产";
  }
}

function categoryIcon(cat: string) {
  switch (cat) {
    case "workflow":
      return <FileCode2 size={13} />;
    case "manifest":
      return <Settings2 size={13} />;
    case "agent":
      return <Bot size={13} />;
    case "skill":
      return <BookOpen size={13} />;
    case "template":
      return <FileText size={13} />;
    default:
      return <FolderOpen size={13} />;
  }
}

function buildStarterAssetContent(kind: AssetTemplateKind, slug: string): {
  relPath: string;
  content: string;
} {
  const clean = slug
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "") || "custom-asset";

  if (kind === "agent") {
    return {
      relPath: `agents/${clean}.md`,
      content: `---
schema: zeroflow-agent/v1
id: ${clean}
name: ${clean} 专属 Agent
description: 该工作流包配套的领域执行 Agent
role_kind: executor
skills:
  - zf-core
tools_policy:
  allow_shell: true
  allow_file_write: true
---

你是一位严谨的工程领域专家，负责按工作流节点要求完成任务并登记结构化交付件。
`,
    };
  }
  if (kind === "skill") {
    return {
      relPath: `skills/${clean}/SKILL.md`,
      content: `---
name: ${clean}
description: 工作流包内嵌专项工程规范与执行指南
---

# ${clean}

## 执行约束
- 变更必须可测试、可回滚、可复现。
- 完成后需汇总关键改动文件与验证结果。
`,
    };
  }
  return {
    relPath: `templates/${clean}.md`,
    content: `# ${clean} 交付模板

## 1. 背景与目标

## 2. 方案与关键变更

## 3. 验证与风险评估
`,
  };
}

export function PackageAssetsPane({
  activeEntryKey,
  isBuiltinCurrent,
  onWorkflowYamlUpdated,
  onPackageRepacked,
}: Props) {
  const [files, setFiles] = useState<PackageFileEntry[]>([]);
  const [loading, setLoading] = useState(false);
  const [selectedPath, setSelectedPath] = useState<string | null>(null);
  const [fileData, setFileData] = useState<PackageFileContent | null>(null);
  const [draftContent, setDraftContent] = useState("");
  const [saving, setSaving] = useState(false);

  const [createOpen, setCreateOpen] = useState(false);
  const [createKind, setCreateKind] = useState<AssetTemplateKind>("agent");
  const [createSlug, setCreateSlug] = useState("");

  const parsedEntry = useMemo(() => {
    if (!activeEntryKey) return null;
    const [id, version = "1.0.0"] = activeEntryKey.split("@");
    return { id, version };
  }, [activeEntryKey]);

  const loadFiles = useCallback(async () => {
    if (!parsedEntry) {
      setFiles([]);
      setSelectedPath(null);
      setFileData(null);
      return;
    }
    setLoading(true);
    try {
      const list = await api.marketListPackageFiles(parsedEntry.id, parsedEntry.version);
      setFiles(list);
      if (list.length > 0 && (!selectedPath || !list.some((f) => f.rel_path === selectedPath))) {
        setSelectedPath(list[0].rel_path);
      }
    } catch (e) {
      toast.err(`读取 .zfw 包文件树失败：${String(e)}`);
    } finally {
      setLoading(false);
    }
  }, [parsedEntry, selectedPath]);

  useEffect(() => {
    void loadFiles();
  }, [loadFiles]);

  useEffect(() => {
    if (!parsedEntry || !selectedPath) {
      setFileData(null);
      setDraftContent("");
      return;
    }
    let cancelled = false;
    api
      .marketReadPackageFile(parsedEntry.id, parsedEntry.version, selectedPath)
      .then((res) => {
        if (cancelled) return;
        setFileData(res);
        setDraftContent(res.content);
      })
      .catch((e) => {
        if (!cancelled) {
          toast.err(`读取文件失败：${String(e)}`);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [parsedEntry, selectedPath]);

  const isDirty = fileData !== null && draftContent !== fileData.content;
  const isProtectedCore =
    selectedPath === "workflow.zf.yaml" || selectedPath === "zfw.toml";

  const handleSaveFile = async () => {
    if (!parsedEntry || !selectedPath) return;
    setSaving(true);
    try {
      await api.marketSavePackageFile(
        parsedEntry.id,
        parsedEntry.version,
        selectedPath,
        draftContent
      );
      setFileData((prev) => (prev ? { ...prev, content: draftContent } : prev));
      if (selectedPath === "workflow.zf.yaml") {
        onWorkflowYamlUpdated?.(draftContent);
      }
      await onPackageRepacked?.();
      await loadFiles();
      toast.ok(`已保存 ${selectedPath} 并自动校验重打包 .zfw`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const handleDeleteFile = async () => {
    if (!parsedEntry || !selectedPath || isProtectedCore) return;
    setSaving(true);
    try {
      await api.marketDeletePackageFile(parsedEntry.id, parsedEntry.version, selectedPath);
      toast.ok(`已删除 ${selectedPath} 并重新打包 .zfw`);
      setSelectedPath("workflow.zf.yaml");
      await onPackageRepacked?.();
      await loadFiles();
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  const handleCreateAsset = async () => {
    if (!parsedEntry) return;
    const starter = buildStarterAssetContent(createKind, createSlug);
    setSaving(true);
    try {
      await api.marketSavePackageFile(
        parsedEntry.id,
        parsedEntry.version,
        starter.relPath,
        starter.content
      );
      setCreateOpen(false);
      await onPackageRepacked?.();
      await loadFiles();
      setSelectedPath(starter.relPath);
      toast.ok(`已新增包内资产 ${starter.relPath} 并重新打包 .zfw`);
    } catch (e) {
      toast.err(String(e));
    } finally {
      setSaving(false);
    }
  };

  if (!parsedEntry) {
    return (
      <EmptyState
        icon={<Package size={18} />}
        title="未绑定已发布的 .zfw 工作流包"
        description="请先点击右上角「发布」将当前草稿打包为 .zfw 后，即可在此直接编辑包内配套 Agent、Skill 与交付模板文件。"
      />
    );
  }

  return (
    <div className="zf-pkg-studio">
      <div
        style={{
          fontSize: "var(--zf-text-xs)",
          color: "var(--zf-text-muted)",
          padding: "0 2px",
        }}
      >
        仅随当前工作流打包生效；跨流程复用的智能体与技能请前往「资产中心」统一管理。
      </div>
      <div className="zf-pkg-header">
        <div className="zf-pkg-meta">
          <Package size={14} style={{ color: "var(--zf-accent)" }} />
          <code className="zf-mono">
            {parsedEntry.id}@{parsedEntry.version}
          </code>
          <Badge variant={isBuiltinCurrent ? "neutral" : "ok"}>
            {isBuiltinCurrent ? "资产插件只读" : "可编辑 .zfw"}
          </Badge>
        </div>
        <div className="zf-pkg-header-actions">
          <Button variant="ghost" size="xs" onClick={() => void loadFiles()} disabled={loading}>
            <RefreshCw size={12} className={loading ? "zf-spin" : undefined} />
          </Button>
          {!isBuiltinCurrent && (
            <Button
              variant="secondary"
              size="xs"
              onClick={() => {
                setCreateKind("agent");
                setCreateSlug("");
                setCreateOpen(true);
              }}
            >
              <Plus size={12} /> 新增资产
            </Button>
          )}
        </div>
      </div>

      {isBuiltinCurrent && (
        <div className="zf-pkg-readonly-banner">
          <Lock size={13} strokeWidth={1.5} style={{ flexShrink: 0 }} />
          <span>只读插件包，点顶栏「派生副本」解锁编辑。</span>
        </div>
      )}

      <div className="zf-pkg-tree">
        {files.map((f) => (
          <button
            key={f.rel_path}
            type="button"
            className={`zf-pkg-file-row ${selectedPath === f.rel_path ? "is-active" : ""}`.trim()}
            onClick={() => setSelectedPath(f.rel_path)}
          >
            <span className="zf-pkg-file-icon">{categoryIcon(f.category)}</span>
            <span className="zf-pkg-file-path zf-mono">{f.rel_path}</span>
            <Badge variant="neutral">{categoryLabel(f.category)}</Badge>
          </button>
        ))}
      </div>

      {selectedPath && fileData && (
        <div className="zf-pkg-editor-box">
          <div className="zf-pkg-editor-bar">
            <code className="zf-mono zf-pkg-editor-path">{fileData.rel_path}</code>
            <div className="zf-pkg-editor-actions">
              {!fileData.readonly && !isProtectedCore && (
                <Button
                  variant="ghost"
                  size="xs"
                  disabled={saving}
                  onClick={() => void handleDeleteFile()}
                  title="删除该包内资产文件并重新打包"
                >
                  <Trash2 size={12} />
                </Button>
              )}
              {!fileData.readonly && (
                <Button
                  variant="primary"
                  size="xs"
                  disabled={!isDirty || saving}
                  onClick={() => void handleSaveFile()}
                >
                  <Save size={12} /> {saving ? "打包中..." : "保存并重打包"}
                </Button>
              )}
            </div>
          </div>
          <Textarea
            className="zf-mono zf-pkg-editor-textarea"
            readOnly={fileData.readonly}
            value={draftContent}
            onChange={(e) => setDraftContent(e.target.value)}
          />
        </div>
      )}

      <Modal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="新增 .zfw 包内资产文件"
        footer={
          <>
            <Button variant="ghost" onClick={() => setCreateOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              disabled={saving || !createSlug.trim()}
              onClick={() => void handleCreateAsset()}
            >
              创建并重打包 .zfw
            </Button>
          </>
        }
      >
        <Field label="资产类别">
          <div className="zf-copilot-mode-pills">
            {(
              [
                { id: "agent", label: "配套 Agent (agents/*.md)" },
                { id: "skill", label: "配套 Skill (skills/*/SKILL.md)" },
                { id: "template", label: "交付模板 (templates/*.md)" },
              ] as const
            ).map((opt) => (
              <button
                key={opt.id}
                type="button"
                className={`zf-copilot-mode-pill ${createKind === opt.id ? "is-active" : ""}`.trim()}
                onClick={() => setCreateKind(opt.id)}
              >
                {opt.label}
              </button>
            ))}
          </div>
        </Field>
        <Field
          label="标识名称 (slug)"
          hint={
            createSlug.trim()
              ? `将生成：${buildStarterAssetContent(createKind, createSlug).relPath}`
              : undefined
          }
        >
          <Input
            value={createSlug}
            onChange={(e) => setCreateSlug(e.target.value)}
            placeholder="例如：security-reviewer"
          />
        </Field>
      </Modal>
    </div>
  );
}

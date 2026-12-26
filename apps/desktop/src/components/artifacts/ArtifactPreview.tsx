import { useEffect, useMemo, useState } from "react";
import {
  ArrowLeft,
  Check,
  Copy,
  Eye,
  File,
  FileCode2,
  FileText,
  GitBranch,
  GitCompare,
  Image as ImageIcon,
  Maximize2,
  RefreshCw,
} from "lucide-react";
import { api } from "../../api";
import type { ArtifactPreview as ArtifactPreviewData, ArtifactVersionRecord } from "../../types";
import { MarkdownContent } from "../chat/MarkdownContent";
import { Badge, Button, CodeBlock, EmptyState, SegmentedControl, Select } from "../ui";

export type ArtifactPreviewMode = "preview" | "source" | "diff";

interface Props {
  workspaceId: string;
  flowId: string;
  artifact: ArtifactVersionRecord;
  allVersions?: ArtifactVersionRecord[];
  onSelectVersion?: (rec: ArtifactVersionRecord) => void;
  initialMode?: ArtifactPreviewMode;
  expanded?: boolean;
  onExpand?: () => void;
  onBack?: () => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

function inferLanguage(relPath: string, mime: string, artifactType: string): string {
  const lower = relPath.toLowerCase();
  const ext = lower.includes(".") ? lower.split(".").pop() ?? "" : "";
  const map: Record<string, string> = {
    md: "markdown",
    markdown: "markdown",
    diff: "diff",
    patch: "diff",
    ts: "typescript",
    tsx: "tsx",
    js: "javascript",
    jsx: "jsx",
    rs: "rust",
    py: "python",
    go: "go",
    json: "json",
    yaml: "yaml",
    yml: "yaml",
    toml: "toml",
    css: "css",
    html: "html",
    htm: "html",
    xml: "xml",
    svg: "xml",
    sh: "bash",
    bash: "bash",
    sql: "sql",
    csv: "csv",
    txt: "text",
  };
  if (ext && map[ext]) return map[ext];
  if (mime === "text/markdown" || artifactType === "markdown") return "markdown";
  if (mime === "text/x-diff") return "diff";
  if (mime === "application/json") return "json";
  return artifactType === "code" ? "diff" : "text";
}

function looksLikeUnifiedDiff(content: string, mime: string): boolean {
  if (mime === "text/x-diff") return true;
  return /^diff --git /m.test(content) || /^@@ -\d+(?:,\d+)? \+\d+(?:,\d+)? @@/m.test(content);
}

function ColoredDiffView({ diffText, maxHeight }: { diffText: string; maxHeight?: number | string }) {
  const lines = useMemo(() => diffText.replace(/\r\n/g, "\n").split("\n"), [diffText]);

  if (!diffText.trim()) {
    return <EmptyState icon={<GitCompare size={16} />} title="无文本差异" />;
  }

  return (
    <div
      className="zf-diff-table zf-preview-diff-table"
      style={maxHeight ? { maxHeight } : undefined}
    >
      {lines.map((line, idx) => {
        let cls = "";
        if (line.startsWith("diff --git ") || line.startsWith("Index: ")) {
          cls = "is-file";
        } else if (line.startsWith("@@")) {
          cls = "is-hunk";
        } else if (line.startsWith("+++") || line.startsWith("---")) {
          cls = "is-meta";
        } else if (line.startsWith("+")) {
          cls = "is-add";
        } else if (line.startsWith("-")) {
          cls = "is-del";
        }
        return (
          <div key={idx} className={`zf-diff-line ${cls}`.trim()}>
            <span className="zf-diff-gutter zf-preview-diff-gutter zf-tabular">{idx + 1}</span>
            <span className="zf-diff-code">{line || " "}</span>
          </div>
        );
      })}
    </div>
  );
}

export function ArtifactTypeIcon({
  artifactType,
  mime,
  size = 13,
}: {
  artifactType: string;
  mime?: string;
  size?: number;
}) {
  if (artifactType === "markdown" || mime === "text/markdown") {
    return <FileText size={size} />;
  }
  if (artifactType === "code") {
    return <FileCode2 size={size} />;
  }
  if (mime?.startsWith("image/")) {
    return <ImageIcon size={size} />;
  }
  return <File size={size} />;
}

export function ArtifactPreview({
  workspaceId,
  flowId,
  artifact,
  allVersions,
  onSelectVersion,
  initialMode = "preview",
  expanded = false,
  onExpand,
  onBack,
}: Props) {
  const [mode, setMode] = useState<ArtifactPreviewMode>(initialMode);
  const [preview, setPreview] = useState<ArtifactPreviewData | null>(null);
  const [loading, setLoading] = useState(true);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [diffText, setDiffText] = useState<string | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [diffError, setDiffError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [reloadTick, setReloadTick] = useState(0);

  useEffect(() => {
    setMode(initialMode);
  }, [initialMode, artifact.artifact_key, artifact.version]);

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    setErrorMsg(null);
    setDiffText(null);
    setDiffError(null);

    void api
      .getArtifactPreview(workspaceId, flowId, artifact.artifact_key, artifact.version)
      .then((res) => {
        if (!cancelled) {
          setPreview(res);
          setLoading(false);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setPreview(null);
          setErrorMsg(String(err));
          setLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [workspaceId, flowId, artifact.artifact_key, artifact.version, reloadTick]);

  useEffect(() => {
    if (mode !== "diff" || artifact.artifact_type === "binary") return;
    if (diffText !== null) return;
    let cancelled = false;
    setDiffLoading(true);
    setDiffError(null);

    const fromVer = artifact.version > 1 ? artifact.version - 1 : 0;
    void api
      .getArtifactDiff(workspaceId, flowId, artifact.artifact_key, fromVer, artifact.version)
      .then((txt) => {
        if (!cancelled) {
          setDiffText(txt);
          setDiffLoading(false);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setDiffError(String(err));
          setDiffLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
  }, [mode, workspaceId, flowId, artifact.artifact_key, artifact.version, artifact.artifact_type, diffText]);

  const effectiveMime = preview?.mime || artifact.mime;
  const isMarkdown =
    artifact.artifact_type === "markdown" ||
    effectiveMime === "text/markdown" ||
    artifact.relative_path.toLowerCase().endsWith(".md");
  const isUtf8 = preview?.encoding === "utf8";
  const isUnifiedDiff = Boolean(
    isUtf8 && preview && !isMarkdown && looksLikeUnifiedDiff(preview.content, effectiveMime)
  );
  const isImage = Boolean(preview?.encoding === "base64" && effectiveMime.startsWith("image/"));
  const isPdf = Boolean(preview?.encoding === "base64" && effectiveMime === "application/pdf");
  const lang = inferLanguage(artifact.relative_path, effectiveMime, artifact.artifact_type);

  const canShowDiff = artifact.artifact_type !== "binary";
  const showSourceToggle = isMarkdown || isUnifiedDiff;

  const modeOptions = useMemo(() => {
    const opts: Array<{ value: ArtifactPreviewMode; label: string }> = [];
    if (isMarkdown) {
      opts.push({ value: "preview", label: "渲染" });
      opts.push({ value: "source", label: "源码" });
    } else if (isUnifiedDiff) {
      opts.push({ value: "preview", label: "差异" });
      opts.push({ value: "source", label: "原文" });
    } else {
      opts.push({ value: "preview", label: "预览" });
    }
    if (canShowDiff) {
      opts.push({
        value: "diff",
        label: artifact.version > 1 ? `v${artifact.version - 1}→v${artifact.version}` : "Diff",
      });
    }
    return opts;
  }, [isMarkdown, isUnifiedDiff, canShowDiff, artifact.version]);

  const copyPayload =
    mode === "diff"
      ? diffText ?? ""
      : isUtf8 && preview
      ? preview.content
      : "";

  const handleCopy = async () => {
    if (!copyPayload) return;
    try {
      await navigator.clipboard.writeText(copyPayload);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    } catch {
      // ignore clipboard errors
    }
  };

  const sortedVersions = useMemo(
    () =>
      allVersions
        ? [...allVersions].sort((a, b) => b.version - a.version)
        : [artifact],
    [allVersions, artifact]
  );

  return (
    <div className={`zf-artifact-preview ${expanded ? "is-expanded" : ""}`.trim()}>
      <div className="zf-artifact-preview-bar">
        <div className="zf-artifact-preview-title-group">
          {onBack && (
            <Button variant="ghost" size="xs" onClick={onBack} title="返回交付件列表">
              <ArrowLeft size={12} /> 列表
            </Button>
          )}
          <span className="zf-artifact-preview-name zf-mono" title={artifact.artifact_key}>
            <ArtifactTypeIcon artifactType={artifact.artifact_type} mime={effectiveMime} size={13} />
            <span className="zf-truncate">{artifact.artifact_key}</span>
          </span>
          {sortedVersions.length > 1 && onSelectVersion ? (
            <div style={{ width: 76, flexShrink: 0 }}>
              <Select
                size="sm"
                className="zf-mono"
                aria-label="选择交付件版本"
                value={String(artifact.version)}
                onChange={(e) => {
                  const targetVer = Number(e.target.value);
                  const found = sortedVersions.find((v) => v.version === targetVer);
                  if (found) onSelectVersion(found);
                }}
              >
                {sortedVersions.map((v) => (
                  <option key={v.version} value={v.version}>
                    v{v.version}
                  </option>
                ))}
              </Select>
            </div>
          ) : (
            <Badge variant="neutral" mono>
              v{artifact.version}
            </Badge>
          )}
        </div>

        <div className="zf-artifact-preview-actions">
          {copyPayload && (
            <Button variant="ghost" size="xs" onClick={() => void handleCopy()} title="复制内容">
              {copied ? <Check size={12} /> : <Copy size={12} />}
              {copied ? "已复制" : "复制"}
            </Button>
          )}
          <Button
            variant="ghost"
            size="xs"
            onClick={() => setReloadTick((t) => t + 1)}
            title="刷新预览"
            aria-label="刷新预览"
          >
            <RefreshCw size={12} />
          </Button>
          {!expanded && onExpand && (
            <Button variant="ghost" size="xs" onClick={onExpand} title="放大弹窗预览">
              <Maximize2 size={12} />
            </Button>
          )}
        </div>
      </div>

      <div className="zf-artifact-preview-subbar">
        <span className="zf-artifact-preview-meta zf-mono" title={artifact.relative_path}>
          {artifact.relative_path} · {formatBytes(artifact.size_bytes)} · {effectiveMime}
        </span>
        {modeOptions.length > 1 && (
          <SegmentedControl<ArtifactPreviewMode>
            value={modeOptions.some((o) => o.value === mode) ? mode : "preview"}
            onChange={setMode}
            options={modeOptions}
          />
        )}
      </div>

      {artifact.changed_files.length > 0 && mode !== "diff" && (
        <div className="zf-artifact-changed-files">
          <span className="zf-artifact-changed-label">
            <GitBranch size={11} /> 变更文件 ({artifact.changed_files.length})
          </span>
          <div className="zf-artifact-changed-chips">
            {artifact.changed_files.map((fp) => (
              <code key={fp} className="zf-inline-code">
                {fp}
              </code>
            ))}
          </div>
        </div>
      )}

      {preview?.truncated && mode !== "diff" && (
        <div className="zf-artifact-trunc-note">
          文件体积较大，已截断展示前 2 MB 文本内容。
        </div>
      )}

      <div className="zf-artifact-preview-body">
        {mode === "diff" ? (
          diffLoading ? (
            <div className="zf-preview-loading">
              <span className="zf-spinner" />
              <span>加载版本差异中...</span>
            </div>
          ) : diffError ? (
            <EmptyState
              icon={<GitCompare size={16} />}
              title="加载差异失败"
              description={diffError}
            />
          ) : (
            <ColoredDiffView diffText={diffText ?? ""} />
          )
        ) : loading ? (
          <div className="zf-preview-loading">
            <span className="zf-spinner" />
            <span>加载交付件预览中...</span>
          </div>
        ) : errorMsg ? (
          <EmptyState
            icon={<Eye size={16} />}
            title="无法加载预览"
            description={errorMsg}
            action={
              <Button variant="secondary" size="xs" onClick={() => setReloadTick((t) => t + 1)}>
                <RefreshCw size={12} /> 重试
              </Button>
            }
          />
        ) : !preview ? (
          <EmptyState icon={<Eye size={16} />} title="暂无预览内容" />
        ) : isMarkdown && mode === "preview" ? (
          preview.content.trim() ? (
            <div className="zf-doc-surface">
              <MarkdownContent content={preview.content} variant="document" />
            </div>
          ) : (
            <EmptyState icon={<FileText size={16} />} title="空 Markdown 文件" />
          )
        ) : isUnifiedDiff && mode === "preview" ? (
          <ColoredDiffView diffText={preview.content} />
        ) : isUtf8 && (!showSourceToggle || mode === "source" || mode === "preview") ? (
          <CodeBlock
            title={artifact.relative_path}
            language={lang}
            code={preview.content || "(空文件)"}
          />
        ) : isImage ? (
          <div className="zf-preview-image-stage">
            <img
              className="zf-preview-image"
              src={`data:${effectiveMime};base64,${preview.content}`}
              alt={artifact.artifact_key}
            />
          </div>
        ) : isPdf ? (
          <iframe
            className="zf-preview-pdf"
            title={artifact.artifact_key}
            src={`data:application/pdf;base64,${preview.content}`}
          />
        ) : (
          <div className="zf-binary-meta-card">
            <div className="zf-binary-meta-head">
              <File size={16} />
              <span>该二进制文件暂不支持内联预览</span>
            </div>
            <dl className="zf-binary-meta-grid">
              <dt>路径</dt>
              <dd className="zf-mono">{artifact.relative_path}</dd>
              <dt>MIME 类型</dt>
              <dd className="zf-mono">{effectiveMime}</dd>
              <dt>文件大小</dt>
              <dd className="zf-mono">{formatBytes(artifact.size_bytes)}</dd>
              <dt>BLAKE3</dt>
              <dd className="zf-mono">{artifact.blake3}</dd>
              <dt>所属节点</dt>
              <dd className="zf-mono">{artifact.node_key}</dd>
              <dt>登记者</dt>
              <dd className="zf-mono">{artifact.registered_by}</dd>
            </dl>
          </div>
        )}
      </div>
    </div>
  );
}

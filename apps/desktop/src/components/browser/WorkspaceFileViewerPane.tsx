import { useCallback, useEffect, useRef, useState } from "react";
import { Check, Copy, FileWarning, RefreshCw } from "lucide-react";
import { api } from "../../api";
import { LOCAL_HOST_ID, type FsFileContent, type HostId } from "../../types";
import { MarkdownContent } from "../chat/MarkdownContent";
import { Badge, Button, CodeBlock, EmptyState, SegmentedControl } from "../ui";

interface Props {
  /** 目标主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
  filePath: string;
  relPath: string;
  workspaceName: string;
}

function detectLanguage(name: string): string {
  const lower = name.toLowerCase();
  const ext = lower.includes(".") ? lower.split(".").pop() ?? "" : "";
  const map: Record<string, string> = {
    ts: "typescript",
    tsx: "tsx",
    js: "javascript",
    jsx: "jsx",
    rs: "rust",
    py: "python",
    go: "go",
    md: "markdown",
    mdx: "markdown",
    json: "json",
    yaml: "yaml",
    yml: "yaml",
    toml: "toml",
    css: "css",
    scss: "scss",
    html: "html",
    sql: "sql",
    sh: "bash",
    zsh: "bash",
  };
  return map[ext] ?? "text";
}

function isMarkdownFile(name: string, mime: string): boolean {
  const lower = name.toLowerCase();
  return lower.endsWith(".md") || lower.endsWith(".mdx") || mime === "text/markdown";
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

/** 工作区文件内容阅读器：支持 Markdown 渲染/源码切换、代码预览与图片预览 */
export function WorkspaceFileViewerPane({
  hostId = LOCAL_HOST_ID,
  filePath,
  relPath,
  workspaceName,
}: Props) {
  const [data, setData] = useState<FsFileContent | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [viewMode, setViewMode] = useState<"rendered" | "source">("rendered");
  const [copied, setCopied] = useState(false);
  const reqSeqRef = useRef(0);

  const loadFile = useCallback(async () => {
    const seq = ++reqSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const res = await api.forHost(hostId).fsReadFile(filePath);
      if (seq !== reqSeqRef.current) return;
      setData(res);
    } catch (e) {
      if (seq !== reqSeqRef.current) return;
      setError(String(e));
      setData(null);
    } finally {
      if (seq === reqSeqRef.current) {
        setLoading(false);
      }
    }
  }, [hostId, filePath]);

  useEffect(() => {
    void loadFile();
  }, [loadFile]);

  const handleCopy = async () => {
    const text = data?.encoding === "utf8" ? data.content : filePath;
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1400);
    } catch {
      // ignore
    }
  };

  const isMd = data ? isMarkdownFile(data.name, data.mime) : /\.(md|mdx)$/i.test(filePath);
  const displayRel = relPath || data?.name || filePath;

  return (
    <div className="zf-fv-root">
      <div className="zf-fv-bar">
        <div className="zf-fv-breadcrumb zf-mono" title={filePath}>
          <span className="zf-fv-ws">{workspaceName}</span>
          <span className="zf-fv-sep">/</span>
          <span className="zf-fv-path">{displayRel}</span>
        </div>

        <div className="zf-fv-actions">
          {data?.truncated && <Badge variant="warn">已截断</Badge>}
          {isMd && data?.encoding === "utf8" && (
            <SegmentedControl<"rendered" | "source">
              size="sm"
              value={viewMode}
              onChange={setViewMode}
              options={[
                { value: "rendered", label: "渲染" },
                { value: "source", label: "源码" },
              ]}
            />
          )}
          <Button
            variant="ghost"
            size="xs"
            title={data?.encoding === "utf8" ? "复制文件内容" : "复制文件路径"}
            onClick={() => void handleCopy()}
          >
            {copied ? <Check size={12} /> : <Copy size={12} />}
            {copied ? "已复制" : "复制"}
          </Button>
          <Button
            variant="ghost"
            size="icon"
            title="刷新文件"
            aria-label="刷新文件"
            onClick={() => void loadFile()}
          >
            <RefreshCw size={12} className={loading ? "zf-spin" : ""} />
          </Button>
        </div>
      </div>

      <div className="zf-fv-body">
        {loading ? (
          <div className="zf-browser-empty-wrap">
            <EmptyState title="读取文件中..." />
          </div>
        ) : error ? (
          <div className="zf-browser-empty-wrap">
            <EmptyState
              icon={<FileWarning size={18} strokeWidth={1.5} />}
              title="无法读取文件"
              description={error}
            />
          </div>
        ) : !data ? null : data.encoding === "base64" && data.mime.startsWith("image/") ? (
          <div className="zf-fv-image-wrap">
            <img
              src={`data:${data.mime};base64,${data.content}`}
              alt={data.name}
              className="zf-fv-image"
            />
            <div className="zf-fv-image-meta zf-mono">
              {data.mime} · {formatBytes(data.size_bytes)}
            </div>
          </div>
        ) : data.encoding !== "utf8" ? (
          <div className="zf-browser-empty-wrap">
            <EmptyState
              icon={<FileWarning size={18} strokeWidth={1.5} />}
              title="二进制文件不支持直接预览"
              description={`${data.name} · ${data.mime} · ${formatBytes(data.size_bytes)}`}
            />
          </div>
        ) : isMd && viewMode === "rendered" ? (
          <div className="zf-fv-doc-scroll">
            <div className="zf-fv-doc-surface">
              <MarkdownContent content={data.content} variant="document" />
            </div>
          </div>
        ) : (
          <div className="zf-fv-code-wrap">
            <CodeBlock
              fill
              title={`${data.name} · ${formatBytes(data.size_bytes)}`}
              language={detectLanguage(data.name)}
              code={data.content}
            />
          </div>
        )}
      </div>
    </div>
  );
}

import { useEffect, useState } from "react";
import {
  Check,
  Copy,
  Download,
  File,
  FileCode2,
  FileText,
  Image as ImageIcon,
  Loader2,
  X,
} from "lucide-react";
import { api } from "../../api";
import { LOCAL_HOST_ID, type ChatAttachmentPreview, type HostId } from "../../types";
import { CodeBlock, Modal } from "../ui";
import {
  formatAttachmentSize,
  getAttachmentExtLabel,
  isImageAttachment,
  type ChatAttachment,
} from "./chatTypes";

const attachmentPreviewCache = new Map<string, ChatAttachmentPreview>();

export async function fetchCachedChatAttachment(
  workspaceId: string,
  flowId: string,
  relativePath: string,
  hostId: HostId = LOCAL_HOST_ID
): Promise<ChatAttachmentPreview> {
  // 缓存键纳入 hostId，避免不同主机同名路径命中错误缓存
  const key = `${hostId}::${workspaceId}:${flowId}:${relativePath}`;
  const hit = attachmentPreviewCache.get(key);
  if (hit) return hit;
  const loaded = await api.forHost(hostId).getChatAttachment(workspaceId, flowId, relativePath);
  if (attachmentPreviewCache.size > 60) {
    const firstKey = attachmentPreviewCache.keys().next().value;
    if (firstKey) attachmentPreviewCache.delete(firstKey);
  }
  attachmentPreviewCache.set(key, loaded);
  return loaded;
}

function inferCodeLanguage(name: string, mime: string): string {
  const lower = name.toLowerCase();
  const ext = lower.includes(".") ? lower.split(".").pop() ?? "" : "";
  const map: Record<string, string> = {
    json: "json",
    jsonc: "json",
    ts: "typescript",
    tsx: "tsx",
    js: "javascript",
    jsx: "jsx",
    rs: "rust",
    py: "python",
    go: "go",
    md: "markdown",
    markdown: "markdown",
    yaml: "yaml",
    yml: "yaml",
    toml: "toml",
    xml: "xml",
    html: "html",
    css: "css",
    sql: "sql",
    sh: "bash",
    ps1: "powershell",
    diff: "diff",
    patch: "diff",
    csv: "csv",
    txt: "text",
    log: "text",
  };
  if (ext && map[ext]) return map[ext];
  if (mime === "application/json") return "json";
  if (mime === "text/markdown") return "markdown";
  return "text";
}

function triggerDownload(name: string, dataUrl: string) {
  const a = document.createElement("a");
  a.href = dataUrl;
  a.download = name || "attachment";
  document.body.appendChild(a);
  a.click();
  a.remove();
}

export function ChatAttachmentPreviewModal({
  attachment,
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  onClose,
}: {
  attachment: ChatAttachment | null;
  hostId?: HostId;
  workspaceId?: string;
  flowId?: string;
  onClose: () => void;
}) {
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [remote, setRemote] = useState<ChatAttachmentPreview | null>(null);
  const [copied, setCopied] = useState(false);

  const isImg = attachment ? isImageAttachment(attachment) : false;

  useEffect(() => {
    if (!attachment) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [attachment, onClose]);

  useEffect(() => {
    setRemote(null);
    setError(null);
    setCopied(false);
    if (!attachment) return;

    // If local full preview is already available, no need to fetch
    const hasLocalFull = isImg
      ? Boolean(attachment.previewUrl || attachment.dataBase64)
      : attachment.textPreview !== undefined;
    if (hasLocalFull || !attachment.relative_path || !workspaceId || !flowId) {
      setLoading(false);
      return;
    }

    let cancelled = false;
    setLoading(true);
    fetchCachedChatAttachment(workspaceId, flowId, attachment.relative_path, hostId)
      .then((res) => {
        if (!cancelled) setRemote(res);
      })
      .catch((e) => {
        if (!cancelled) setError(String(e));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });

    return () => {
      cancelled = true;
    };
  }, [attachment, isImg, hostId, workspaceId, flowId]);

  if (!attachment) return null;

  const sizeLabel = formatAttachmentSize(remote?.size_bytes ?? attachment.size);
  const extLabel = getAttachmentExtLabel(attachment);

  if (isImg) {
    const fullSrc =
      attachment.previewUrl ||
      (attachment.dataBase64
        ? `data:${attachment.mime || "image/png"};base64,${attachment.dataBase64}`
        : null) ||
      (remote?.encoding === "base64" && remote.content
        ? `data:${remote.mime || attachment.mime || "image/png"};base64,${remote.content}`
        : null) ||
      attachment.thumbnail_data_url ||
      "";

    const dimLabel =
      attachment.width && attachment.height
        ? `${attachment.width} × ${attachment.height}`
        : "";

    return (
      <div
        className="zf-img-lightbox-backdrop"
        role="dialog"
        aria-modal="true"
        aria-label={`预览图片 ${attachment.name}`}
        onMouseDown={(e) => {
          if (e.target === e.currentTarget) onClose();
        }}
      >
        <div className="zf-img-lightbox-bar">
          <div className="zf-img-lightbox-meta">
            <ImageIcon size={15} />
            <span className="zf-img-lightbox-name" title={attachment.name}>
              {attachment.name}
            </span>
            {dimLabel && <span className="zf-img-lightbox-pill">{dimLabel}</span>}
            {sizeLabel && <span className="zf-img-lightbox-pill">{sizeLabel}</span>}
          </div>
          <div className="zf-img-lightbox-actions">
            {fullSrc && (
              <button
                type="button"
                className="zf-img-lightbox-btn"
                title="下载图片"
                aria-label="下载图片"
                onClick={() => triggerDownload(attachment.name, fullSrc)}
              >
                <Download size={15} />
              </button>
            )}
            <button
              type="button"
              className="zf-img-lightbox-btn"
              title="关闭 (Esc)"
              aria-label="关闭预览"
              onClick={onClose}
            >
              <X size={16} />
            </button>
          </div>
        </div>

        <div className="zf-img-lightbox-stage" onMouseDown={(e) => {
          if (e.target === e.currentTarget) onClose();
        }}>
          {fullSrc ? (
            <img
              src={fullSrc}
              alt={attachment.name}
              className="zf-img-lightbox-img"
            />
          ) : loading ? (
            <div className="zf-img-lightbox-empty">
              <Loader2 size={22} className="zf-spin-icon" />
              <span>正在加载原图...</span>
            </div>
          ) : (
            <div className="zf-img-lightbox-empty">
              <ImageIcon size={24} />
              <span>{error || "无法加载图片内容"}</span>
            </div>
          )}
          {loading && fullSrc && (
            <div className="zf-img-lightbox-loading-pill">
              <Loader2 size={12} className="zf-spin-icon" />
              <span>正在加载原图...</span>
            </div>
          )}
        </div>
      </div>
    );
  }

  const textContent =
    attachment.textPreview !== undefined
      ? attachment.textPreview
      : remote?.encoding === "utf8"
      ? remote.content
      : null;

  const isPdf =
    (remote?.mime || attachment.mime) === "application/pdf" &&
    remote?.encoding === "base64" &&
    Boolean(remote.content);

  const handleCopyText = () => {
    if (textContent === null || !navigator.clipboard) return;
    void navigator.clipboard.writeText(textContent).then(() => {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <Modal
      open={Boolean(attachment)}
      onClose={onClose}
      size="lg"
      title={
        <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
          {extLabel === "JSON" || extLabel === "TS" || extLabel === "RS" ? (
            <FileCode2 size={15} style={{ color: "var(--zf-accent)" }} />
          ) : (
            <FileText size={15} style={{ color: "var(--zf-text-muted)" }} />
          )}
          <span>{attachment.name}</span>
        </span>
      }
      subtitle={
        <span style={{ display: "inline-flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          <span>{extLabel}</span>
          {sizeLabel && <span>· {sizeLabel}</span>}
          {attachment.relative_path && (
            <code style={{ fontSize: 11, opacity: 0.85 }}>{attachment.relative_path}</code>
          )}
        </span>
      }
      footer={
        textContent !== null ? (
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", width: "100%" }}>
            <span style={{ fontSize: 11.5, color: "var(--zf-text-muted)" }}>
              {remote?.truncated ? "文件较大，仅展示前 2 MB 预览" : `${textContent.split("\n").length} 行`}
            </span>
            <button
              type="button"
              className="zf-att-modal-copy-btn"
              onClick={handleCopyText}
            >
              {copied ? <Check size={13} /> : <Copy size={13} />}
              <span>{copied ? "已复制" : "复制内容"}</span>
            </button>
          </div>
        ) : undefined
      }
    >
      {loading ? (
        <div className="zf-att-preview-placeholder">
          <Loader2 size={18} className="zf-spin-icon" />
          <span>正在读取附件内容...</span>
        </div>
      ) : error ? (
        <div className="zf-att-preview-placeholder is-error">
          <File size={20} />
          <span>{error}</span>
        </div>
      ) : textContent !== null ? (
        <div className="zf-att-preview-code-wrap">
          <CodeBlock
            code={textContent}
            language={inferCodeLanguage(attachment.name, remote?.mime || attachment.mime)}
          />
        </div>
      ) : isPdf && remote ? (
        <iframe
          title={attachment.name}
          src={`data:application/pdf;base64,${remote.content}`}
          className="zf-att-preview-pdf"
        />
      ) : (
        <div className="zf-att-preview-placeholder">
          <File size={22} />
          <span>该二进制文件暂不支持文本预览（已保存在工作流附件目录，可供 Agent 读取）</span>
        </div>
      )}
    </Modal>
  );
}

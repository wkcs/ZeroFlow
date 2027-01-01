import { useEffect, useState } from "react";
import {
  File,
  FileArchive,
  FileCode2,
  FileSpreadsheet,
  FileText,
  Image as ImageIcon,
  ZoomIn,
} from "lucide-react";
import { LOCAL_HOST_ID, type HostId } from "../../types";
import { fetchCachedChatAttachment } from "./ChatAttachmentPreviewModal";
import { Card } from "../ui";
import {
  formatAttachmentSize,
  getAttachmentExtLabel,
  isImageAttachment,
  type ChatAttachment,
} from "./chatTypes";

type FileCategory = "image" | "code" | "json" | "doc" | "sheet" | "archive" | "generic";

export function classifyAttachment(att: Pick<ChatAttachment, "name" | "mime" | "kind">): FileCategory {
  if (isImageAttachment(att)) return "image";
  const ext = (att.name.toLowerCase().split(".").pop() ?? "").trim();
  if (["json", "jsonc", "yaml", "yml", "toml", "xml"].includes(ext) || att.mime === "application/json") {
    return "json";
  }
  if (
    ["ts", "tsx", "js", "jsx", "mjs", "rs", "py", "go", "java", "c", "cpp", "h", "css", "html", "sql", "sh", "ps1"].includes(ext)
  ) {
    return "code";
  }
  if (["csv", "tsv", "xls", "xlsx"].includes(ext)) return "sheet";
  if (["zip", "tar", "gz", "zst", "7z", "rar"].includes(ext)) return "archive";
  if (["md", "markdown", "txt", "log", "pdf", "doc", "docx"].includes(ext) || att.mime.startsWith("text/")) {
    return "doc";
  }
  return "generic";
}

export function AttachmentFileIcon({
  att,
  size = 15,
}: {
  att: Pick<ChatAttachment, "name" | "mime" | "kind">;
  size?: number;
}) {
  const cat = classifyAttachment(att);
  switch (cat) {
    case "image":
      return <ImageIcon size={size} />;
    case "code":
    case "json":
      return <FileCode2 size={size} />;
    case "sheet":
      return <FileSpreadsheet size={size} />;
    case "archive":
      return <FileArchive size={size} />;
    case "doc":
      return <FileText size={size} />;
    default:
      return <File size={size} />;
  }
}

function ImageAttachmentTile({
  att,
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  onClick,
}: {
  att: ChatAttachment;
  hostId?: HostId;
  workspaceId?: string;
  flowId?: string;
  onClick?: (att: ChatAttachment) => void;
}) {
  const [lazySrc, setLazySrc] = useState<string | null>(null);
  const directSrc =
    att.previewUrl ||
    att.thumbnail_data_url ||
    (att.dataBase64 ? `data:${att.mime || "image/png"};base64,${att.dataBase64}` : null);

  useEffect(() => {
    if (directSrc || !att.relative_path || !workspaceId || !flowId) return;
    let cancelled = false;
    fetchCachedChatAttachment(workspaceId, flowId, att.relative_path, hostId)
      .then((res) => {
        if (!cancelled && res.encoding === "base64" && res.content) {
          setLazySrc(`data:${res.mime || att.mime || "image/png"};base64,${res.content}`);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [directSrc, att.relative_path, att.mime, hostId, workspaceId, flowId]);

  const src = directSrc || lazySrc;

  return (
    <Card
      as="button"
      variant="elevated"
      padding="none"
      radius="lg"
      interactive
      className="zf-human-img-tile"
      title={`查看图片：${att.name}`}
      aria-label={`查看图片 ${att.name}`}
      onClick={() => onClick?.(att)}
    >
      {src ? (
        <img src={src} alt={att.name} className="zf-human-img-thumb" loading="lazy" />
      ) : (
        <span className="zf-human-img-fallback">
          <ImageIcon size={18} />
        </span>
      )}
      <span className="zf-human-img-zoom" aria-hidden="true">
        <ZoomIn size={13} />
      </span>
    </Card>
  );
}

export function HumanMessageAttachments({
  attachments,
  hostId = LOCAL_HOST_ID,
  workspaceId,
  flowId,
  onPreview,
}: {
  attachments: ChatAttachment[];
  hostId?: HostId;
  workspaceId?: string;
  flowId?: string;
  onPreview?: (att: ChatAttachment) => void;
}) {
  if (attachments.length === 0) return null;

  const images = attachments.filter((a) => isImageAttachment(a));
  const files = attachments.filter((a) => !isImageAttachment(a));

  return (
    <div className="zf-human-att-stack">
      {images.length > 0 && (
        <div className="zf-human-img-grid">
          {images.map((att) => (
            <ImageAttachmentTile
              key={att.id}
              att={att}
              hostId={hostId}
              workspaceId={workspaceId}
              flowId={flowId}
              onClick={onPreview}
            />
          ))}
        </div>
      )}

      {files.length > 0 && (
        <div className="zf-human-file-row">
          {files.map((att) => {
            const cat = classifyAttachment(att);
            const ext = getAttachmentExtLabel(att);
            const sz = formatAttachmentSize(att.size);
            return (
              <Card
                key={att.id}
                as="button"
                variant="default"
                padding="none"
                radius="lg"
                interactive
                className="zf-human-file-card"
                title={`预览附件：${att.name}${sz ? ` (${sz})` : ""}`}
                onClick={() => onPreview?.(att)}
              >
                <span className={`zf-att-icon-badge is-${cat}`}>
                  <AttachmentFileIcon att={att} size={14} />
                </span>
                <span className="zf-human-file-info">
                  <span className="zf-human-file-name">{att.name}</span>
                  <span className="zf-human-file-meta">
                    {ext}
                    {sz ? ` · ${sz}` : ""}
                  </span>
                </span>
              </Card>
            );
          })}
        </div>
      )}
    </div>
  );
}

import { useCallback, useEffect, useRef, useState } from "react";
import {
  ArrowUp,
  BookOpen,
  Eye,
  EyeOff,
  File,
  Folder,
  GitBranch,
  Home,
  RefreshCw,
} from "lucide-react";
import { api } from "../../api";
import { isImeKeyEvent } from "../../utils/ime";
import type { FsDirListing, FsEntry, HostId } from "../../types";
import { Badge, Button, EmptyState, Input, Modal } from "../ui";

interface Props {
  open: boolean;
  onClose: () => void;
  onSelect: (path: string) => void;
  title?: string;
  subtitle?: string;
  initialPath?: string;
  /** "directory" 仅选择目录；"file" 仅选择文件 */
  mode: "directory" | "file";
  hostLabel?: string;
  /** 指定目标主机 ID（传入时通过 `api.forHost(hostId)` 浏览远端文件系统）。 */
  hostId?: HostId;
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export function RemotePathPickerModal({
  open,
  onClose,
  onSelect,
  title,
  subtitle,
  initialPath,
  mode,
  hostLabel,
  hostId,
}: Props) {
  const [listing, setListing] = useState<FsDirListing | null>(null);
  const [pathInput, setPathInput] = useState(initialPath ?? "");
  const [selectedEntry, setSelectedEntry] = useState<FsEntry | null>(null);
  const [showHidden, setShowHidden] = useState(false);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const reqSeqRef = useRef(0);

  const loadDir = useCallback(
    async (targetPath?: string, hiddenOverride?: boolean) => {
      const seq = ++reqSeqRef.current;
      setLoading(true);
      setError(null);
      try {
        const res = hostId
          ? await api.forHost(hostId).fsListDir(
              targetPath?.trim() || undefined,
              mode === "file",
              hiddenOverride ?? showHidden
            )
          : await api.fsListDir(
              targetPath?.trim() || undefined,
              mode === "file",
              hiddenOverride ?? showHidden
            );
        if (seq !== reqSeqRef.current) return;
        setListing(res);
        setPathInput(res.path);
        setSelectedEntry(null);
      } catch (e) {
        if (seq !== reqSeqRef.current) return;
        setError(String(e));
      } finally {
        if (seq === reqSeqRef.current) {
          setLoading(false);
        }
      }
    },
    [hostId, mode, showHidden]
  );

  // 切换主机或打开弹窗时立即清空旧主机目录缓存并递增代际，防止串机展示
  useEffect(() => {
    if (!open) {
      reqSeqRef.current += 1;
      return;
    }
    setListing(null);
    setSelectedEntry(null);
    setError(null);
    void loadDir(initialPath, showHidden);
  }, [open, hostId, initialPath, showHidden, loadDir]);

  const handleConfirm = () => {
    if (mode === "file") {
      if (selectedEntry && !selectedEntry.is_dir) {
        onSelect(selectedEntry.path);
        onClose();
      }
      return;
    }
    if (selectedEntry && selectedEntry.is_dir) {
      onSelect(selectedEntry.path);
      onClose();
      return;
    }
    if (listing?.path) {
      onSelect(listing.path);
      onClose();
    }
  };

  const canConfirm =
    mode === "file"
      ? Boolean(selectedEntry && !selectedEntry.is_dir)
      : Boolean(selectedEntry?.is_dir || listing?.path);

  return (
    <Modal
      open={open}
      onClose={onClose}
      size="lg"
      title={title ?? (mode === "file" ? "浏览远端文件" : "浏览远端目录")}
      subtitle={
        subtitle ??
        (hostLabel
          ? `当前正在浏览远端主机「${hostLabel}」的文件系统`
          : "正在浏览远端主机文件系统")
      }
      footer={
        <>
          <div
            className="zf-mono zf-truncate"
            style={{
              flex: 1,
              fontSize: "var(--zf-text-2xs)",
              color: "var(--zf-text-muted)",
              textAlign: "left",
            }}
            title={selectedEntry?.path ?? listing?.path ?? ""}
          >
            已选：{selectedEntry?.path ?? (mode === "directory" ? listing?.path : "请选择文件")}
          </div>
          <Button variant="ghost" onClick={onClose}>
            取消
          </Button>
          <Button variant="primary" disabled={!canConfirm} onClick={handleConfirm}>
            {mode === "directory"
              ? selectedEntry?.is_dir
                ? `选择「${selectedEntry.name}」`
                : "选择当前目录"
              : "确认选择"}
          </Button>
        </>
      }
    >
      <div className="zf-path-picker">
        <div className="zf-path-picker-toolbar">
          <Button
            variant="secondary"
            size="icon"
            title="主目录 (~)"
            disabled={loading}
            onClick={() => void loadDir("~")}
          >
            <Home size={14} />
          </Button>
          <Button
            variant="secondary"
            size="icon"
            title="返回上级目录"
            disabled={loading || !listing?.parent}
            onClick={() => listing?.parent && void loadDir(listing.parent)}
          >
            <ArrowUp size={14} />
          </Button>
          <Input
            className="zf-mono"
            value={pathInput}
            placeholder="输入远端路径"
            onChange={(e) => setPathInput(e.target.value)}
            onKeyDown={(e) => {
              if (isImeKeyEvent(e)) return;
              if (e.key === "Enter") {
                e.preventDefault();
                void loadDir(pathInput);
              }
            }}
          />
          <Button
            variant={showHidden ? "primary" : "secondary"}
            size="icon"
            title={showHidden ? "隐藏点文件" : "显示隐藏文件 (.*)"}
            onClick={() => setShowHidden((prev) => !prev)}
          >
            {showHidden ? <Eye size={14} /> : <EyeOff size={14} />}
          </Button>
          <Button
            variant="secondary"
            size="icon"
            title="刷新"
            disabled={loading}
            onClick={() => void loadDir(listing?.path ?? pathInput)}
          >
            <RefreshCw size={14} className={loading ? "zf-spin" : ""} />
          </Button>
        </div>

        {error && (
          <div className="zf-remote-inline-error">
            <span>{error}</span>
          </div>
        )}

        <div className="zf-path-picker-list">
          {loading && !listing ? (
            <EmptyState
              icon={<RefreshCw size={16} className="zf-spin" />}
              title="正在读取远端目录..."
            />
          ) : !listing || listing.entries.length === 0 ? (
            <EmptyState
              icon={<Folder size={16} />}
              title="当前目录为空"
              description={
                mode === "directory"
                  ? "可直接点击右下角「选择当前目录」"
                  : "此目录下无可选文件"
              }
            />
          ) : (
            listing.entries.map((entry) => {
              const isSelected = selectedEntry?.path === entry.path;
              return (
                <button
                  key={entry.path}
                  type="button"
                  className={`zf-path-picker-row ${isSelected ? "is-selected" : ""}`.trim()}
                  onClick={() => setSelectedEntry(entry)}
                  onDoubleClick={() => {
                    if (entry.is_dir) {
                      void loadDir(entry.path);
                    } else if (mode === "file") {
                      onSelect(entry.path);
                      onClose();
                    }
                  }}
                >
                  <span className="zf-path-picker-row-main">
                    {entry.is_dir ? (
                      <Folder size={14} className="zf-path-picker-icon is-dir" />
                    ) : (
                      <File size={14} className="zf-path-picker-icon" />
                    )}
                    <span className="zf-truncate">{entry.name}</span>
                    {entry.is_git_repo && (
                      <Badge variant="info" mono>
                        <GitBranch size={10} /> git
                      </Badge>
                    )}
                    {entry.has_skill_md && (
                      <Badge variant="ok" mono>
                        <BookOpen size={10} /> SKILL.md
                      </Badge>
                    )}
                  </span>
                  <span className="zf-path-picker-meta zf-mono">
                    {entry.is_dir ? "目录" : formatSize(entry.size_bytes)}
                  </span>
                </button>
              );
            })
          )}
        </div>
      </div>
    </Modal>
  );
}

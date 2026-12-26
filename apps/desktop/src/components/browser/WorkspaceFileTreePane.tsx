import { useCallback, useEffect, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Eye,
  EyeOff,
  File,
  FileCode2,
  FileImage,
  FileJson,
  FileText,
  Folder,
  FolderOpen,
  RefreshCw,
  Search,
} from "lucide-react";
import { api } from "../../api";
import type { FsEntry, FsSearchHit } from "../../types";
import { Button, EmptyState, Input } from "../ui";

interface Props {
  rootPath: string;
  workspaceName: string;
  activeFilePath?: string | null;
  onOpenFile: (filePath: string, relPath: string) => void;
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes}B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)}K`;
  return `${(bytes / (1024 * 1024)).toFixed(1)}M`;
}

function toRelPath(fullPath: string, rootPath: string): string {
  const normFull = fullPath.replace(/\\/g, "/");
  const normRoot = rootPath.replace(/\\/g, "/").replace(/\/+$/, "");
  if (normFull.startsWith(normRoot + "/")) {
    return normFull.slice(normRoot.length + 1);
  }
  return fullPath.split(/[\\/]/).pop() || fullPath;
}

function FileTypeIcon({ name }: { name: string }) {
  const lower = name.toLowerCase();
  if (lower.endsWith(".md") || lower.endsWith(".txt") || lower.endsWith(".mdx")) {
    return <FileText size={13} strokeWidth={1.6} style={{ color: "var(--zf-info-fg)", flexShrink: 0 }} />;
  }
  if (lower.endsWith(".json") || lower.endsWith(".yaml") || lower.endsWith(".yml") || lower.endsWith(".toml")) {
    return <FileJson size={13} strokeWidth={1.6} style={{ color: "var(--zf-warn-fg)", flexShrink: 0 }} />;
  }
  if (/\.(png|jpg|jpeg|gif|webp|svg|ico)$/.test(lower)) {
    return <FileImage size={13} strokeWidth={1.6} style={{ color: "var(--zf-dynamic-fg)", flexShrink: 0 }} />;
  }
  if (/\.(ts|tsx|js|jsx|rs|py|go|java|c|cpp|h|css|scss|html|sql|sh)$/.test(lower)) {
    return <FileCode2 size={13} strokeWidth={1.6} style={{ color: "var(--zf-ok-fg)", flexShrink: 0 }} />;
  }
  return <File size={13} strokeWidth={1.6} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />;
}

/**
 * 工作区文件树浏览面板：
 * - 懒加载目录展开，避免大型仓库卡顿
 * - 支持显示/隐藏点文件、一键刷新以及防抖快速文件搜索
 */
export function WorkspaceFileTreePane({
  rootPath,
  workspaceName,
  activeFilePath,
  onOpenFile,
}: Props) {
  const [showHidden, setShowHidden] = useState(false);
  const [childrenByDir, setChildrenByDir] = useState<Record<string, FsEntry[]>>({});
  const [expandedDirs, setExpandedDirs] = useState<Record<string, boolean>>({});
  const [loadingDirs, setLoadingDirs] = useState<Record<string, boolean>>({});
  const [rootError, setRootError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [searchHits, setSearchHits] = useState<FsSearchHit[]>([]);
  const [searching, setSearching] = useState(false);

  const loadDir = useCallback(
    async (dirPath: string) => {
      if (!dirPath) return;
      setLoadingDirs((prev) => ({ ...prev, [dirPath]: true }));
      try {
        const res = await api.fsListDir(dirPath, true, showHidden);
        setChildrenByDir((prev) => ({ ...prev, [dirPath]: res.entries }));
        if (dirPath === rootPath) setRootError(null);
      } catch (e) {
        if (dirPath === rootPath) setRootError(String(e));
      } finally {
        setLoadingDirs((prev) => ({ ...prev, [dirPath]: false }));
      }
    },
    [rootPath, showHidden]
  );

  // 工作区或隐藏文件开关变化时重置树缓存并加载根目录
  useEffect(() => {
    setChildrenByDir({});
    setExpandedDirs({ [rootPath]: true });
    if (rootPath) {
      void loadDir(rootPath);
    }
  }, [rootPath, showHidden, loadDir]);

  // 搜索框输入防抖调用后端有界文件搜索
  useEffect(() => {
    const q = query.trim();
    if (!q || !rootPath) {
      setSearchHits([]);
      setSearching(false);
      return;
    }
    let cancelled = false;
    setSearching(true);
    const timer = window.setTimeout(() => {
      void api
        .fsSearchFiles(rootPath, q, 60)
        .then((hits) => {
          if (!cancelled) setSearchHits(hits);
        })
        .catch(() => {
          if (!cancelled) setSearchHits([]);
        })
        .finally(() => {
          if (!cancelled) setSearching(false);
        });
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [query, rootPath]);

  const toggleDir = (dirPath: string) => {
    const nextOpen = !expandedDirs[dirPath];
    setExpandedDirs((prev) => ({ ...prev, [dirPath]: nextOpen }));
    if (nextOpen && !childrenByDir[dirPath]) {
      void loadDir(dirPath);
    }
  };

  const renderTreeNodes = (dirPath: string, depth: number) => {
    const entries = childrenByDir[dirPath] ?? [];
    if (loadingDirs[dirPath] && entries.length === 0) {
      return (
        <div className="zf-ft-hint" style={{ paddingLeft: 12 + depth * 14 }}>
          加载中...
        </div>
      );
    }
    if (entries.length === 0) {
      return (
        <div className="zf-ft-hint" style={{ paddingLeft: 12 + depth * 14 }}>
          （空目录）
        </div>
      );
    }
    return entries.map((entry) => {
      if (entry.is_dir) {
        const isOpen = Boolean(expandedDirs[entry.path]);
        return (
          <div key={entry.path}>
            <button
              type="button"
              className="zf-ft-row"
              style={{ paddingLeft: 8 + depth * 14 }}
              title={entry.path}
              onClick={() => toggleDir(entry.path)}
            >
              <span className="zf-ft-chevron">
                {isOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
              </span>
              {isOpen ? (
                <FolderOpen size={13} strokeWidth={1.6} style={{ color: "var(--zf-text-secondary)", flexShrink: 0 }} />
              ) : (
                <Folder size={13} strokeWidth={1.6} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
              )}
              <span className="zf-ft-name">{entry.name}</span>
            </button>
            {isOpen && renderTreeNodes(entry.path, depth + 1)}
          </div>
        );
      }

      const isActive = activeFilePath === entry.path;
      return (
        <button
          key={entry.path}
          type="button"
          className={`zf-ft-row is-file ${isActive ? "is-active" : ""}`.trim()}
          style={{ paddingLeft: 24 + depth * 14 }}
          title={entry.path}
          onClick={() => onOpenFile(entry.path, toRelPath(entry.path, rootPath))}
        >
          <FileTypeIcon name={entry.name} />
          <span className="zf-ft-name">{entry.name}</span>
          <span className="zf-ft-size zf-mono zf-tabular">{formatSize(entry.size_bytes)}</span>
        </button>
      );
    });
  };

  if (!rootPath) {
    return (
      <div className="zf-browser-empty-wrap">
        <EmptyState icon={<Folder size={18} strokeWidth={1.5} />} title="未绑定工作区目录" />
      </div>
    );
  }

  const trimmedQuery = query.trim();

  return (
    <div className="zf-ft-root">
      <div className="zf-ft-toolbar">
        <div className="zf-ft-ws-row">
          <span className="zf-ft-ws-name" title={rootPath}>
            <Folder size={13} strokeWidth={1.6} />
            <span className="zf-truncate">{workspaceName || rootPath}</span>
          </span>
          <div style={{ display: "inline-flex", alignItems: "center", gap: 2 }}>
            <Button
              variant="ghost"
              size="icon"
              title={showHidden ? "隐藏点文件" : "显示隐藏文件"}
              aria-label="切换隐藏文件"
              onClick={() => setShowHidden((prev) => !prev)}
            >
              {showHidden ? <Eye size={13} /> : <EyeOff size={13} />}
            </Button>
            <Button
              variant="ghost"
              size="icon"
              title="刷新文件树"
              aria-label="刷新文件树"
              onClick={() => {
                setChildrenByDir({});
                setExpandedDirs({ [rootPath]: true });
                void loadDir(rootPath);
              }}
            >
              <RefreshCw size={13} className={loadingDirs[rootPath] ? "zf-spin" : ""} />
            </Button>
          </div>
        </div>

        <Input
          leftIcon={<Search size={13} strokeWidth={1.6} />}
          placeholder="搜索文件..."
          value={query}
          onChange={(e) => setQuery(e.target.value)}
        />
      </div>

      <div className="zf-ft-scroll">
        {rootError ? (
          <EmptyState icon={<Folder size={18} />} title="读取目录失败" description={rootError} />
        ) : trimmedQuery ? (
          searching ? (
            <div className="zf-ft-hint" style={{ padding: 12 }}>搜索中...</div>
          ) : searchHits.length === 0 ? (
            <div className="zf-ft-hint" style={{ padding: 12 }}>未找到匹配文件</div>
          ) : (
            searchHits.map((hit) => {
              const isActive = activeFilePath === hit.path;
              return (
                <button
                  key={hit.path}
                  type="button"
                  className={`zf-ft-hit ${isActive ? "is-active" : ""}`.trim()}
                  title={hit.path}
                  onClick={() => onOpenFile(hit.path, hit.rel_path)}
                >
                  <FileTypeIcon name={hit.name} />
                  <span className="zf-ft-hit-main">
                    <span className="zf-ft-name">{hit.name}</span>
                    <span className="zf-ft-hit-rel zf-mono">{hit.rel_path}</span>
                  </span>
                  <span className="zf-ft-size zf-mono zf-tabular">{formatSize(hit.size_bytes)}</span>
                </button>
              );
            })
          )
        ) : (
          renderTreeNodes(rootPath, 0)
        )}
      </div>
    </div>
  );
}

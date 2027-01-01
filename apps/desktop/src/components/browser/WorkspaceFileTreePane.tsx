import { useCallback, useEffect, useRef, useState } from "react";
import {
  ChevronDown,
  ChevronRight,
  Copy,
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
  X,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { LOCAL_HOST_ID, type FsEntry, type FsSearchHit, type HostId } from "../../types";
import { attachContextMenu, copyTextWithFeedback } from "../context-menu";
import { Button, EmptyState } from "../ui";

interface Props {
  /** 目标主机 ID（默认 `"local"`，远端严格走 `api.forHost(hostId)`） */
  hostId?: HostId;
  rootPath: string;
  workspaceName: string;
  activeFilePath?: string | null;
  onOpenFile: (filePath: string, relPath: string) => void;
}

interface PersistedFileTreeState {
  expandedDirs: Record<string, boolean>;
  showHidden: boolean;
  scrollTop: number;
}

const FILE_TREE_STATE_STORAGE_PREFIX = "zeroflow.fileTreeState.v1:";
const memoryTreeStateByRoot = new Map<string, PersistedFileTreeState>();

function loadPersistedTreeState(rootPath: string): PersistedFileTreeState {
  if (!rootPath) {
    return { expandedDirs: {}, showHidden: false, scrollTop: 0 };
  }
  const inMemory = memoryTreeStateByRoot.get(rootPath);
  if (inMemory) {
    return {
      expandedDirs: { [rootPath]: true, ...inMemory.expandedDirs },
      showHidden: inMemory.showHidden,
      scrollTop: inMemory.scrollTop,
    };
  }
  try {
    const raw = window.sessionStorage.getItem(`${FILE_TREE_STATE_STORAGE_PREFIX}${rootPath}`);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<PersistedFileTreeState>;
      const restored: PersistedFileTreeState = {
        expandedDirs: {
          [rootPath]: true,
          ...(parsed.expandedDirs && typeof parsed.expandedDirs === "object"
            ? parsed.expandedDirs
            : {}),
        },
        showHidden: Boolean(parsed.showHidden),
        scrollTop: typeof parsed.scrollTop === "number" ? parsed.scrollTop : 0,
      };
      memoryTreeStateByRoot.set(rootPath, restored);
      return restored;
    }
  } catch {
    // 忽略存储读取异常
  }
  return { expandedDirs: { [rootPath]: true }, showHidden: false, scrollTop: 0 };
}

function savePersistedTreeState(rootPath: string, state: PersistedFileTreeState): void {
  if (!rootPath) return;
  memoryTreeStateByRoot.set(rootPath, state);
  try {
    window.sessionStorage.setItem(
      `${FILE_TREE_STATE_STORAGE_PREFIX}${rootPath}`,
      JSON.stringify(state)
    );
  } catch {
    // 忽略存储配额异常
  }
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
    return <FileText size={13} strokeWidth={1.5} style={{ color: "var(--zf-info-fg)", flexShrink: 0 }} />;
  }
  if (lower.endsWith(".json") || lower.endsWith(".yaml") || lower.endsWith(".yml") || lower.endsWith(".toml")) {
    return <FileJson size={13} strokeWidth={1.5} style={{ color: "var(--zf-warn-fg)", flexShrink: 0 }} />;
  }
  if (/\.(png|jpg|jpeg|gif|webp|svg|ico)$/.test(lower)) {
    return <FileImage size={13} strokeWidth={1.5} style={{ color: "var(--zf-dynamic-fg)", flexShrink: 0 }} />;
  }
  if (/\.(ts|tsx|js|jsx|rs|py|go|java|c|cpp|h|css|scss|html|sql|sh)$/.test(lower)) {
    return <FileCode2 size={13} strokeWidth={1.5} style={{ color: "var(--zf-ok-fg)", flexShrink: 0 }} />;
  }
  return <File size={13} strokeWidth={1.5} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />;
}

/**
 * 工作区文件树浏览面板：
 * - 懒加载目录展开，并记忆各工作区的目录展开状态与滚动位置，方便来回跳转
 * - 支持按需展开/收起搜索框（默认隐藏）、显示/隐藏点文件以及一键刷新
 */
export function WorkspaceFileTreePane({
  hostId = LOCAL_HOST_ID,
  rootPath,
  workspaceName,
  activeFilePath,
  onOpenFile,
}: Props) {
  const { t } = useI18n();
  // 按主机 ID + 根目录拼接持久化键，防止不同主机同名路径串状态
  const stateKey = rootPath ? `${hostId}::${rootPath}` : "";
  const initialPersisted = loadPersistedTreeState(stateKey);
  const [showHidden, setShowHidden] = useState<boolean>(initialPersisted.showHidden);
  const [childrenByDir, setChildrenByDir] = useState<Record<string, FsEntry[]>>({});
  const [expandedDirs, setExpandedDirs] = useState<Record<string, boolean>>(
    initialPersisted.expandedDirs
  );
  const [loadingDirs, setLoadingDirs] = useState<Record<string, boolean>>({});
  const [rootError, setRootError] = useState<string | null>(null);
  const [searchOpen, setSearchOpen] = useState<boolean>(false);
  const [query, setQuery] = useState("");
  const [searchHits, setSearchHits] = useState<FsSearchHit[]>([]);
  const [searching, setSearching] = useState(false);

  const scrollRef = useRef<HTMLDivElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const scrollTopRef = useRef<number>(initialPersisted.scrollTop);
  const expandedDirsRef = useRef<Record<string, boolean>>(expandedDirs);
  expandedDirsRef.current = expandedDirs;
  const loadedKeyRef = useRef<string>(stateKey);
  const reqSeqRef = useRef<number>(0);

  const loadDir = useCallback(
    async (dirPath: string, includeHidden: boolean, gen?: number) => {
      if (!dirPath) return;
      const activeGen = gen ?? reqSeqRef.current;
      setLoadingDirs((prev) => ({ ...prev, [dirPath]: true }));
      try {
        const res = await api.forHost(hostId).fsListDir(dirPath, true, includeHidden);
        if (activeGen !== reqSeqRef.current) return;
        setChildrenByDir((prev) => ({ ...prev, [dirPath]: res.entries }));
        if (dirPath === rootPath) setRootError(null);
      } catch (e) {
        if (activeGen !== reqSeqRef.current) return;
        if (dirPath === rootPath) setRootError(String(e));
      } finally {
        if (activeGen === reqSeqRef.current) {
          setLoadingDirs((prev) => ({ ...prev, [dirPath]: false }));
        }
      }
    },
    [hostId, rootPath]
  );

  // 加载当前所有处于展开状态的目录（支持恢复记忆的展开层级）
  const loadExpandedDirs = useCallback(
    async (dirsMap: Record<string, boolean>, includeHidden: boolean) => {
      if (!rootPath) return;
      const gen = ++reqSeqRef.current;
      const targets = new Set<string>([rootPath]);
      for (const [dir, isOpen] of Object.entries(dirsMap)) {
        if (isOpen && dir) targets.add(dir);
      }
      await Promise.all(Array.from(targets).map((dir) => loadDir(dir, includeHidden, gen)));
    },
    [rootPath, loadDir]
  );

  // 切换主机或工作区根目录时恢复对应记忆状态，并递增代际拦截旧异步响应
  useEffect(() => {
    if (loadedKeyRef.current !== stateKey) {
      reqSeqRef.current += 1;
      loadedKeyRef.current = stateKey;
      const restored = loadPersistedTreeState(stateKey);
      const normalizedExpanded = rootPath
        ? { [rootPath]: true, ...restored.expandedDirs }
        : restored.expandedDirs;
      expandedDirsRef.current = normalizedExpanded;
      scrollTopRef.current = restored.scrollTop;
      setExpandedDirs(normalizedExpanded);
      setShowHidden(restored.showHidden);
      setChildrenByDir({});
      setRootError(null);
    }
  }, [stateKey, rootPath]);

  // 持久化当前工作区的展开目录、隐藏文件开关与滚动位置
  useEffect(() => {
    if (!stateKey || loadedKeyRef.current !== stateKey) return;
    savePersistedTreeState(stateKey, {
      expandedDirs,
      showHidden,
      scrollTop: scrollTopRef.current,
    });
  }, [stateKey, expandedDirs, showHidden]);

  // 主机、根目录或隐藏文件开关变化时重新加载所有已展开目录，保留展开层级
  useEffect(() => {
    if (!rootPath) return;
    setChildrenByDir({});
    const currentExpanded = { [rootPath]: true, ...expandedDirsRef.current };
    void loadExpandedDirs(currentExpanded, showHidden).then(() => {
      if (scrollRef.current && scrollTopRef.current > 0) {
        scrollRef.current.scrollTop = scrollTopRef.current;
      }
    });
  }, [hostId, rootPath, showHidden, loadExpandedDirs]);

  // 搜索框输入防抖调用目标主机有界文件搜索
  useEffect(() => {
    const q = query.trim();
    if (!searchOpen || !q || !rootPath) {
      setSearchHits([]);
      setSearching(false);
      return;
    }
    let cancelled = false;
    setSearching(true);
    const timer = window.setTimeout(() => {
      void api
        .forHost(hostId)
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
  }, [hostId, searchOpen, query, rootPath]);

  const handleToggleSearch = () => {
    setSearchOpen((prev) => {
      const next = !prev;
      if (next) {
        window.requestAnimationFrame(() => {
          searchInputRef.current?.focus();
        });
      } else {
        setQuery("");
        setSearchHits([]);
      }
      return next;
    });
  };

  const toggleDir = (dirPath: string) => {
    const nextOpen = !expandedDirs[dirPath];
    setExpandedDirs((prev) => ({ ...prev, [dirPath]: nextOpen }));
    if (nextOpen && !childrenByDir[dirPath]) {
      void loadDir(dirPath, showHidden);
    }
  };

  const renderTreeNodes = (dirPath: string, depth: number) => {
    const entries = childrenByDir[dirPath] ?? [];
    if (loadingDirs[dirPath] && entries.length === 0) {
      return (
        <div className="zf-ft-hint" style={{ paddingLeft: 12 + depth * 14 }}>
          加载中…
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
              onContextMenu={(e) => {
                const rel = toRelPath(entry.path, rootPath);
                attachContextMenu(e, {
                  priority: 1,
                  sections: [
                    {
                      id: "filetree:dir-primary",
                      items: [
                        {
                          id: "filetree:toggle-dir",
                          label: isOpen ? t("ctx.collapseDir") : t("ctx.expandDir"),
                          icon: isOpen ? (
                            <ChevronDown size={13} strokeWidth={1.5} />
                          ) : (
                            <ChevronRight size={13} strokeWidth={1.5} />
                          ),
                          onSelect: () => toggleDir(entry.path),
                        },
                        {
                          id: "filetree:refresh-dir",
                          label: t("ctx.refreshDir"),
                          icon: <RefreshCw size={13} strokeWidth={1.5} />,
                          onSelect: () => {
                            void loadDir(entry.path, showHidden);
                          },
                        },
                      ],
                    },
                    {
                      id: "filetree:dir-copy",
                      items: [
                        {
                          id: "filetree:copy-rel",
                          label: t("ctx.copyRelPath"),
                          icon: <Copy size={13} strokeWidth={1.5} />,
                          onSelect: () => {
                            void copyTextWithFeedback(
                              rel,
                              t("ctx.copiedRelPath"),
                              t("ctx.copyFailed")
                            );
                          },
                        },
                        {
                          id: "filetree:copy-abs",
                          label: t("ctx.copyAbsPath"),
                          icon: <Copy size={13} strokeWidth={1.5} />,
                          onSelect: () => {
                            void copyTextWithFeedback(
                              entry.path,
                              t("ctx.copiedPath"),
                              t("ctx.copyFailed")
                            );
                          },
                        },
                      ],
                    },
                  ],
                });
              }}
            >
              <span className="zf-ft-chevron">
                {isOpen ? <ChevronDown size={12} strokeWidth={1.5} /> : <ChevronRight size={12} strokeWidth={1.5} />}
              </span>
              {isOpen ? (
                <FolderOpen size={13} strokeWidth={1.5} style={{ color: "var(--zf-text-secondary)", flexShrink: 0 }} />
              ) : (
                <Folder size={13} strokeWidth={1.5} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
              )}
              <span className="zf-ft-name">{entry.name}</span>
            </button>
            {isOpen && renderTreeNodes(entry.path, depth + 1)}
          </div>
        );
      }

      const isActive = activeFilePath === entry.path;
      const rel = toRelPath(entry.path, rootPath);
      return (
        <button
          key={entry.path}
          type="button"
          className={`zf-ft-row is-file ${isActive ? "is-active" : ""}`.trim()}
          style={{ paddingLeft: 24 + depth * 14 }}
          title={entry.path}
          onClick={() => onOpenFile(entry.path, rel)}
          onContextMenu={(e) => {
            attachContextMenu(e, {
              priority: 1,
              sections: [
                {
                  id: "filetree:file-primary",
                  items: [
                    {
                      id: "filetree:open-file",
                      label: t("ctx.openFile"),
                      icon: <FileText size={13} strokeWidth={1.5} />,
                      onSelect: () => onOpenFile(entry.path, rel),
                    },
                  ],
                },
                {
                  id: "filetree:file-copy",
                  items: [
                    {
                      id: "filetree:copy-rel",
                      label: t("ctx.copyRelPath"),
                      icon: <Copy size={13} strokeWidth={1.5} />,
                      onSelect: () => {
                        void copyTextWithFeedback(
                          rel,
                          t("ctx.copiedRelPath"),
                          t("ctx.copyFailed")
                        );
                      },
                    },
                    {
                      id: "filetree:copy-abs",
                      label: t("ctx.copyAbsPath"),
                      icon: <Copy size={13} strokeWidth={1.5} />,
                      onSelect: () => {
                        void copyTextWithFeedback(
                          entry.path,
                          t("ctx.copiedPath"),
                          t("ctx.copyFailed")
                        );
                      },
                    },
                  ],
                },
              ],
            });
          }}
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

  const trimmedQuery = searchOpen ? query.trim() : "";

  return (
    <div
      className="zf-ft-root"
      onContextMenu={(e) => {
        attachContextMenu(e, {
          priority: -1,
          sections: [
            {
              id: "filetree:panel",
              items: [
                {
                  id: "filetree:toggle-hidden",
                  label: showHidden ? t("ctx.hideHiddenFiles") : t("ctx.showHiddenFiles"),
                  icon: showHidden ? (
                    <EyeOff size={13} strokeWidth={1.5} />
                  ) : (
                    <Eye size={13} strokeWidth={1.5} />
                  ),
                  onSelect: () => setShowHidden((prev) => !prev),
                },
                {
                  id: "filetree:refresh-tree",
                  label: t("ctx.refreshFileTree"),
                  icon: <RefreshCw size={13} strokeWidth={1.5} />,
                  onSelect: () => {
                    setChildrenByDir({});
                    void loadExpandedDirs(expandedDirsRef.current, showHidden);
                  },
                },
              ],
            },
          ],
        });
      }}
    >
      <div className="zf-ft-toolbar">
        <div className="zf-ft-ws-row">
          <span className="zf-ft-ws-name" title={rootPath}>
            <Folder size={13} strokeWidth={1.5} />
            <span className="zf-truncate">{workspaceName || rootPath}</span>
          </span>
          <div className="zf-ft-ws-actions">
            <Button
              variant="ghost"
              size="icon"
              active={searchOpen}
              title={searchOpen ? "收起文件搜索" : "搜索文件"}
              aria-label={searchOpen ? "收起文件搜索" : "搜索文件"}
              aria-pressed={searchOpen}
              onClick={handleToggleSearch}
            >
              <Search size={13} strokeWidth={1.5} />
            </Button>
            <Button
              variant="ghost"
              size="icon"
              active={showHidden}
              title={showHidden ? "隐藏点文件" : "显示隐藏文件"}
              aria-label={showHidden ? "隐藏点文件" : "显示隐藏文件"}
              aria-pressed={showHidden}
              onClick={() => setShowHidden((prev) => !prev)}
            >
              {showHidden ? <Eye size={13} strokeWidth={1.5} /> : <EyeOff size={13} strokeWidth={1.5} />}
            </Button>
            <Button
              variant="ghost"
              size="icon"
              title="刷新文件树"
              aria-label="刷新文件树"
              onClick={() => {
                setChildrenByDir({});
                void loadExpandedDirs(expandedDirsRef.current, showHidden);
              }}
            >
              <RefreshCw size={13} strokeWidth={1.5} className={loadingDirs[rootPath] ? "zf-spin" : ""} />
            </Button>
          </div>
        </div>

        {searchOpen && (
          <div className="zf-ft-search-wrap">
            <Search size={13} strokeWidth={1.5} className="zf-ft-search-icon" aria-hidden="true" />
            <input
              ref={searchInputRef}
              type="text"
              className="zf-ft-search-input"
              placeholder="搜索文件…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Escape") {
                  e.preventDefault();
                  setQuery("");
                  setSearchHits([]);
                  setSearchOpen(false);
                }
              }}
            />
            {query && (
              <button
                type="button"
                className="zf-ft-search-clear"
                title="清空搜索"
                aria-label="清空搜索"
                onClick={() => {
                  setQuery("");
                  searchInputRef.current?.focus();
                }}
              >
                <X size={12} strokeWidth={1.5} />
              </button>
            )}
          </div>
        )}
      </div>

      <div
        ref={scrollRef}
        className="zf-ft-scroll"
        onScroll={(e) => {
          const top = e.currentTarget.scrollTop;
          scrollTopRef.current = top;
          if (stateKey) {
            savePersistedTreeState(stateKey, {
              expandedDirs: expandedDirsRef.current,
              showHidden,
              scrollTop: top,
            });
          }
        }}
      >
        {rootError ? (
          <EmptyState icon={<Folder size={18} strokeWidth={1.5} />} title="读取目录失败" description={rootError} />
        ) : trimmedQuery ? (
          searching ? (
            <div className="zf-ft-hint" style={{ padding: 12 }}>搜索中…</div>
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
                  onContextMenu={(e) => {
                    attachContextMenu(e, {
                      priority: 1,
                      sections: [
                        {
                          id: "filetree:hit-primary",
                          items: [
                            {
                              id: "filetree:open-file",
                              label: t("ctx.openFile"),
                              icon: <FileText size={13} strokeWidth={1.5} />,
                              onSelect: () => onOpenFile(hit.path, hit.rel_path),
                            },
                          ],
                        },
                        {
                          id: "filetree:hit-copy",
                          items: [
                            {
                              id: "filetree:copy-rel",
                              label: t("ctx.copyRelPath"),
                              icon: <Copy size={13} strokeWidth={1.5} />,
                              onSelect: () => {
                                void copyTextWithFeedback(
                                  hit.rel_path,
                                  t("ctx.copiedRelPath"),
                                  t("ctx.copyFailed")
                                );
                              },
                            },
                            {
                              id: "filetree:copy-abs",
                              label: t("ctx.copyAbsPath"),
                              icon: <Copy size={13} strokeWidth={1.5} />,
                              onSelect: () => {
                                void copyTextWithFeedback(
                                  hit.path,
                                  t("ctx.copiedPath"),
                                  t("ctx.copyFailed")
                                );
                              },
                            },
                          ],
                        },
                      ],
                    });
                  }}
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

import { useEffect, useState } from "react";
import {
  Activity,
  Bot,
  FileCode2,
  FileDiff,
  FileText,
  FolderTree,
  Layers,
  Puzzle,
  Search,
  Terminal,
} from "lucide-react";
import { api } from "../../api";
import { useI18n } from "../../i18n";
import { LOCAL_HOST_ID, type FsSearchHit, type HostId, type IndexedUiSlot } from "../../types";
import { Badge, Card, StatusBadge } from "../ui";

export interface BrowserNewTabTraceNode {
  nodeKey: string;
  title: string;
  kind: string;
  status: string;
  isLive?: boolean;
}

interface Props {
  /** 目标主机 ID（默认 `"local"`） */
  hostId?: HostId;
  rootPath: string;
  artifactCount: number;
  /** 可选：原生轮次 Diff 变更文件计数（仅当 `"diff"` 在 `coreTabKinds` 中时展示） */
  turnDiffCount?: number;
  traceNodes?: BrowserNewTabTraceNode[];
  /** 允许打开的核心面板（默认不含 diff，仅当运行时支持原生 diff 或存在历史记录时开放 `"diff"`） */
  coreTabKinds?: ReadonlyArray<"canvas" | "artifacts" | "diff" | "files" | "terminal">;
  /** 已加载插件注册的抽屉扩展插槽列表（drawer-tab） */
  pluginDrawerSlots?: IndexedUiSlot[];
  onOpenCoreTab: (kind: "canvas" | "artifacts" | "diff" | "files" | "terminal") => void;
  onOpenTraceNode: (nodeKey: string) => void;
  onOpenFile: (filePath: string, relPath: string) => void;
  onOpenPluginSlot?: (slot: IndexedUiSlot) => void;
}

const ALL_CORE_TAB_KINDS: NonNullable<Props["coreTabKinds"]> = ["canvas", "artifacts", "files", "terminal"];

/** 内容浏览器新标签页启动器：居中文件搜索 + 快捷入口卡片 + 节点轨迹入口 */
export function BrowserNewTabPane({
  hostId = LOCAL_HOST_ID,
  rootPath,
  artifactCount,
  turnDiffCount = 0,
  traceNodes = [],
  coreTabKinds = ALL_CORE_TAB_KINDS,
  pluginDrawerSlots = [],
  onOpenCoreTab,
  onOpenTraceNode,
  onOpenFile,
  onOpenPluginSlot,
}: Props) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");
  const [hits, setHits] = useState<FsSearchHit[]>([]);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    const q = query.trim();
    if (!q || !rootPath) {
      setHits([]);
      setLoading(false);
      return;
    }
    let cancelled = false;
    setLoading(true);
    const timer = window.setTimeout(() => {
      void api
        .forHost(hostId)
        .fsSearchFiles(rootPath, q, 16)
        .then((res) => {
          if (!cancelled) setHits(res);
        })
        .catch(() => {
          if (!cancelled) setHits([]);
        })
        .finally(() => {
          if (!cancelled) setLoading(false);
        });
    }, 160);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [hostId, query, rootPath]);

  const trimmed = query.trim();

  return (
    <div className="zf-nt-root">
      <div className="zf-nt-inner">
        <div className="zf-nt-search-box">
          <Search size={15} strokeWidth={1.5} className="zf-nt-search-icon" />
          <input
            type="text"
            autoFocus
            className="zf-nt-search-input"
            placeholder="搜索工作区文件…"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
        </div>

        {trimmed ? (
          <div className="zf-nt-results">
            {loading ? (
              <div className="zf-nt-empty">搜索中…</div>
            ) : hits.length === 0 ? (
              <div className="zf-nt-empty">未找到匹配文件</div>
            ) : (
              hits.map((hit) => (
                <button
                  key={hit.path}
                  type="button"
                  className="zf-nt-hit"
                  onClick={() => onOpenFile(hit.path, hit.rel_path)}
                >
                  <FileText size={14} strokeWidth={1.5} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
                  <span className="zf-nt-hit-name">{hit.name}</span>
                  <span className="zf-nt-hit-path zf-mono">{hit.rel_path}</span>
                </button>
              ))
            )}
          </div>
        ) : (
          <>
            <div className="zf-nt-section">
              <div className="zf-nt-section-title">打开面板</div>
              <div className="zf-nt-grid">
                {coreTabKinds.includes("canvas") && (
                  <Card as="button" variant="subtle" padding="sm" interactive className="zf-nt-card" onClick={() => onOpenCoreTab("canvas")}>
                    <Layers size={16} strokeWidth={1.5} />
                    <span>运行画布</span>
                  </Card>
                )}
                {coreTabKinds.includes("artifacts") && (
                  <Card as="button" variant="subtle" padding="sm" interactive className="zf-nt-card" onClick={() => onOpenCoreTab("artifacts")}>
                    <div className="zf-nt-card-top">
                      <FileCode2 size={16} strokeWidth={1.5} />
                      {artifactCount > 0 && (
                        <Badge variant="neutral" mono>
                          {artifactCount}
                        </Badge>
                      )}
                    </div>
                    <span>交付件</span>
                  </Card>
                )}
                {coreTabKinds.includes("diff") && (
                  <Card as="button" variant="subtle" padding="sm" interactive className="zf-nt-card" onClick={() => onOpenCoreTab("diff")}>
                    <div className="zf-nt-card-top">
                      <FileDiff size={16} strokeWidth={1.5} />
                      {turnDiffCount > 0 && (
                        <Badge variant="neutral" mono>
                          {turnDiffCount}
                        </Badge>
                      )}
                    </div>
                    <span>{t("runtimeV3.turnDiff.title")}</span>
                  </Card>
                )}
                {coreTabKinds.includes("files") && (
                  <Card as="button" variant="subtle" padding="sm" interactive className="zf-nt-card" onClick={() => onOpenCoreTab("files")}>
                    <FolderTree size={16} strokeWidth={1.5} />
                    <span>工作区文件</span>
                  </Card>
                )}
                {coreTabKinds.includes("terminal") && (
                  <Card as="button" variant="subtle" padding="sm" interactive className="zf-nt-card" onClick={() => onOpenCoreTab("terminal")}>
                    <Terminal size={16} strokeWidth={1.5} />
                    <span>终端</span>
                  </Card>
                )}
              </div>
            </div>

            {pluginDrawerSlots.length > 0 && onOpenPluginSlot && (
              <div className="zf-nt-section">
                <div className="zf-nt-section-title">扩展面板</div>
                <div className="zf-nt-grid">
                  {pluginDrawerSlots.map((slot) => (
                    <Card
                      key={`${slot.plugin_name}:${slot.slot_id}`}
                      as="button"
                      variant="subtle"
                      padding="sm"
                      interactive
                      className="zf-nt-card"
                      title={`${slot.title} (${slot.plugin_name})`}
                      onClick={() => onOpenPluginSlot(slot)}
                    >
                      <div className="zf-nt-card-top">
                        <Puzzle size={16} strokeWidth={1.5} />
                        <Badge variant={slot.layer === "iframe" ? "info" : "neutral"}>
                          {slot.layer === "iframe" ? "L2" : "L1"}
                        </Badge>
                      </div>
                      <span className="zf-truncate">{slot.title}</span>
                    </Card>
                  ))}
                </div>
              </div>
            )}

            {traceNodes.length > 0 && (
              <div className="zf-nt-section">
                <div className="zf-nt-section-title">打开节点轨迹</div>
                <div className="zf-nt-trace-list">
                  {traceNodes.map((node) => (
                    <button
                      key={node.nodeKey}
                      type="button"
                      className="zf-nt-hit"
                      title={`${node.title} (${node.nodeKey})`}
                      onClick={() => onOpenTraceNode(node.nodeKey)}
                    >
                      {node.kind === "workflow" ? (
                        <Bot size={14} strokeWidth={1.5} style={{ color: "var(--zf-info-fg)", flexShrink: 0 }} />
                      ) : (
                        <Activity size={14} strokeWidth={1.5} style={{ color: "var(--zf-text-muted)", flexShrink: 0 }} />
                      )}
                      <span className="zf-nt-hit-name">{node.title || node.nodeKey}</span>
                      <span className="zf-nt-hit-path zf-mono">{node.nodeKey}</span>
                      <StatusBadge status={node.status} />
                    </button>
                  ))}
                </div>
              </div>
            )}
          </>
        )}
      </div>
    </div>
  );
}

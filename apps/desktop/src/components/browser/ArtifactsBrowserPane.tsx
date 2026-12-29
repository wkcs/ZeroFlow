import { useMemo, useState } from "react";
import {
  Bot,
  ChevronDown,
  ChevronRight,
  Eye,
  FileCode2,
  GitCompare,
  Layers,
  Search,
  Workflow,
} from "lucide-react";
import type { ArtifactVersionRecord, NodeRecord } from "../../types";
import { ArtifactTypeIcon, type ArtifactPreviewMode } from "../artifacts/ArtifactPreview";
import {
  Badge,
  Button,
  EmptyState,
  Input,
  SegmentedControl,
  Select,
  StatusBadge,
} from "../ui";

export interface GroupedArtifactEntry {
  artifactKey: string;
  latest: ArtifactVersionRecord;
  versions: ArtifactVersionRecord[];
}

interface NodeArtifactGroup {
  nodeKey: string;
  title: string;
  parentTitle: string | null;
  status: string | null;
  kind: string | null;
  items: GroupedArtifactEntry[];
}

interface Props {
  nodes: NodeRecord[];
  /** 经实时活跃态与会话状态解析后的节点展示状态映射，与画布/轨迹保持一致 */
  nodeDisplayStatuses?: Record<string, string>;
  groupedArtifacts: GroupedArtifactEntry[];
  onOpenArtifact: (artifact: ArtifactVersionRecord, mode: ArtifactPreviewMode) => void;
  onJumpToNodeTrace: (nodeKey: string) => void;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

/**
 * 按工作流节点分类展示交付件浏览器：
 * - 支持关键词搜索、按节点下拉筛选、按交付件类型筛选
 * - 按节点拓扑顺序分组，支持折叠/展开与一键跳转对应节点轨迹
 */
export function ArtifactsBrowserPane({
  nodes,
  nodeDisplayStatuses,
  groupedArtifacts,
  onOpenArtifact,
  onJumpToNodeTrace,
}: Props) {
  const [query, setQuery] = useState("");
  const [nodeFilter, setNodeFilter] = useState<string>("all");
  const [typeFilter, setTypeFilter] = useState<"all" | "markdown" | "code" | "binary">("all");
  const [collapsedNodes, setCollapsedNodes] = useState<Record<string, boolean>>({});

  const nodeMap = useMemo(() => {
    const map = new Map<string, NodeRecord>();
    for (const n of nodes) map.set(n.node_key, n);
    return map;
  }, [nodes]);

  const nodeOrderMap = useMemo(() => {
    const map = new Map<string, number>();
    nodes.forEach((n, idx) => map.set(n.node_key, idx));
    return map;
  }, [nodes]);

  // 先汇总各节点交付件数量，用于节点筛选下拉
  const nodeCounts = useMemo(() => {
    const counts = new Map<string, number>();
    for (const g of groupedArtifacts) {
      const key = g.latest.node_key || "_orchestrator";
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    return Array.from(counts.entries())
      .map(([nodeKey, count]) => {
        const rec = nodeMap.get(nodeKey);
        const title =
          rec?.title ||
          (nodeKey === "_orchestrator" || nodeKey === "orchestrator" ? "总编排" : nodeKey);
        return { nodeKey, title, count, order: nodeOrderMap.get(nodeKey) ?? 9999 };
      })
      .sort((a, b) => a.order - b.order || a.nodeKey.localeCompare(b.nodeKey));
  }, [groupedArtifacts, nodeMap, nodeOrderMap]);

  const groups = useMemo<NodeArtifactGroup[]>(() => {
    const q = query.trim().toLowerCase();
    const bucket = new Map<string, GroupedArtifactEntry[]>();

    for (const entry of groupedArtifacts) {
      const a = entry.latest;
      const nKey = a.node_key || "_orchestrator";
      if (nodeFilter !== "all" && nKey !== nodeFilter) continue;
      if (typeFilter !== "all" && a.artifact_type !== typeFilter) continue;
      if (q) {
        const rec = nodeMap.get(nKey);
        const haystack = [
          a.artifact_key,
          a.name,
          a.relative_path,
          nKey,
          rec?.title ?? "",
        ]
          .join(" ")
          .toLowerCase();
        if (!haystack.includes(q)) continue;
      }
      const list = bucket.get(nKey) ?? [];
      list.push(entry);
      bucket.set(nKey, list);
    }

    return Array.from(bucket.entries())
      .map(([nodeKey, items]) => {
        const rec = nodeMap.get(nodeKey);
        const parentRec = rec?.parent_node_key ? nodeMap.get(rec.parent_node_key) : null;
        const isOrch = nodeKey === "_orchestrator" || nodeKey === "orchestrator";
        return {
          nodeKey,
          title: rec?.title || (isOrch ? "总编排" : nodeKey),
          parentTitle: parentRec?.title ?? null,
          status: rec ? nodeDisplayStatuses?.[nodeKey] ?? rec.status : null,
          kind: rec?.kind ?? (isOrch ? "orchestrator" : null),
          items: [...items].sort((a, b) =>
            a.artifactKey.localeCompare(b.artifactKey)
          ),
        };
      })
      .sort((a, b) => {
        const oa = nodeOrderMap.get(a.nodeKey) ?? 9999;
        const ob = nodeOrderMap.get(b.nodeKey) ?? 9999;
        if (oa !== ob) return oa - ob;
        return a.nodeKey.localeCompare(b.nodeKey);
      });
  }, [groupedArtifacts, nodeFilter, typeFilter, query, nodeMap, nodeOrderMap, nodeDisplayStatuses]);

  const toggleGroup = (nodeKey: string) => {
    setCollapsedNodes((prev) => ({ ...prev, [nodeKey]: !prev[nodeKey] }));
  };

  if (groupedArtifacts.length === 0) {
    return (
      <div className="zf-browser-empty-wrap">
        <EmptyState
          icon={<FileCode2 size={18} strokeWidth={1.5} />}
          title="暂无交付件"
          description="工作流节点产出并登记交付件后，会按所属节点自动分类显示在这里。"
        />
      </div>
    );
  }

  return (
    <div className="zf-ab-root">
      {/* 顶部筛选栏：搜索 + 节点筛选 + 类型切换 */}
      <div className="zf-ab-toolbar">
        <div className="zf-ab-toolbar-row">
          <div className="zf-ab-search-wrap">
            <Input
              leftIcon={<Search size={13} strokeWidth={1.6} />}
              placeholder="搜索交付件、路径或节点..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
          </div>
          <div className="zf-ab-node-select">
            <Select
              size="sm"
              aria-label="按节点筛选交付件"
              value={nodeFilter}
              onChange={(e) => setNodeFilter(e.target.value)}
            >
              <option value="all">全部节点 ({groupedArtifacts.length})</option>
              {nodeCounts.map((nc) => (
                <option key={nc.nodeKey} value={nc.nodeKey}>
                  {nc.title} ({nc.count})
                </option>
              ))}
            </Select>
          </div>
        </div>

        <SegmentedControl<"all" | "markdown" | "code" | "binary">
          size="sm"
          fullWidth
          value={typeFilter}
          onChange={setTypeFilter}
          options={[
            { value: "all", label: "全部" },
            { value: "markdown", label: "Markdown" },
            { value: "code", label: "代码" },
            { value: "binary", label: "二进制" },
          ]}
        />
      </div>

      {/* 按节点分组的交付件列表 */}
      <div className="zf-ab-scroll">
        {groups.length === 0 ? (
          <EmptyState
            icon={<Search size={16} strokeWidth={1.5} />}
            title="无匹配交付件"
            description="请调整搜索关键词、节点或类型筛选条件。"
          />
        ) : (
          groups.map((group) => {
            const collapsed = Boolean(collapsedNodes[group.nodeKey]);
            const canJumpTrace = nodeMap.has(group.nodeKey);
            return (
              <section key={group.nodeKey} className="zf-ab-group">
                <div className="zf-ab-group-head">
                  <button
                    type="button"
                    className="zf-ab-group-toggle"
                    aria-expanded={!collapsed}
                    onClick={() => toggleGroup(group.nodeKey)}
                  >
                    <span className="zf-ab-group-chevron">
                      {collapsed ? (
                        <ChevronRight size={13} strokeWidth={1.7} />
                      ) : (
                        <ChevronDown size={13} strokeWidth={1.7} />
                      )}
                    </span>
                    <span className="zf-ab-group-icon">
                      {group.kind === "workflow" ? (
                        <Workflow size={13} strokeWidth={1.6} />
                      ) : group.kind === "orchestrator" ? (
                        <Bot size={13} strokeWidth={1.6} />
                      ) : (
                        <Layers size={13} strokeWidth={1.6} />
                      )}
                    </span>
                    <span className="zf-ab-group-title-wrap">
                      <span className="zf-ab-group-title">{group.title}</span>
                      <code className="zf-ab-group-key zf-mono">{group.nodeKey}</code>
                      {group.parentTitle && (
                        <span className="zf-ab-group-parent">· {group.parentTitle}</span>
                      )}
                    </span>
                  </button>

                  <div className="zf-ab-group-right">
                    {group.status && <StatusBadge status={group.status} />}
                    <Badge variant="neutral" mono>
                      {group.items.length}
                    </Badge>
                    {canJumpTrace && (
                      <Button
                        variant="ghost"
                        size="xs"
                        title={`查看节点「${group.title}」轨迹`}
                        onClick={() => onJumpToNodeTrace(group.nodeKey)}
                      >
                        轨迹
                      </Button>
                    )}
                  </div>
                </div>

                {!collapsed && (
                  <div className="zf-ab-group-body">
                    {group.items.map(({ latest: a, versions }) => (
                      <div
                        key={`${a.artifact_key}@${a.version}`}
                        role="button"
                        tabIndex={0}
                        className="zf-ab-item"
                        onClick={() => onOpenArtifact(a, "preview")}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" || e.key === " ") {
                            e.preventDefault();
                            onOpenArtifact(a, "preview");
                          }
                        }}
                      >
                        <div className="zf-ab-item-top">
                          <span className="zf-ab-item-name-wrap" title={a.artifact_key}>
                            <ArtifactTypeIcon
                              artifactType={a.artifact_type}
                              mime={a.mime}
                              size={14}
                            />
                            <span className="zf-ab-item-name zf-mono">{a.name || a.artifact_key}</span>
                            <span className="zf-ab-item-ver zf-mono">v{a.version}</span>
                          </span>
                          <div className="zf-ab-item-badges">
                            {a.stale && (
                              <Badge
                                variant="warn"
                                title="上游依赖交付件已更新，当前版本可能已过期"
                              >
                                已过期
                              </Badge>
                            )}
                            {a.derived_from && a.derived_from.length > 0 && (
                              <Badge
                                variant="info"
                                mono
                                title={`上游血缘：${a.derived_from
                                  .map((d) => `${d.artifact_key}@v${d.version}`)
                                  .join(", ")}`}
                              >
                                源自 {a.derived_from.length} 项
                              </Badge>
                            )}
                            {versions.length > 1 && (
                              <Badge variant="neutral" mono>
                                {versions.length} 版
                              </Badge>
                            )}
                            <Badge variant={a.artifact_type === "code" ? "accent" : a.artifact_type === "data" ? "info" : "neutral"}>
                              {a.artifact_type}
                            </Badge>
                          </div>
                        </div>

                        <div className="zf-ab-item-bottom">
                          <span className="zf-ab-item-path zf-mono" title={a.relative_path}>
                            {a.relative_path} · {formatBytes(a.size_bytes)}
                          </span>
                          <div
                            className="zf-ab-item-actions"
                            onClick={(e) => e.stopPropagation()}
                          >
                            <Button
                              variant="ghost"
                              size="xs"
                              onClick={() => onOpenArtifact(a, "preview")}
                            >
                              <Eye size={12} /> 预览
                            </Button>
                            {a.artifact_type !== "binary" && (
                              <Button
                                variant="ghost"
                                size="xs"
                                onClick={() => onOpenArtifact(a, "diff")}
                              >
                                <GitCompare size={12} /> Diff
                              </Button>
                            )}
                          </div>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </section>
            );
          })
        )}
      </div>
    </div>
  );
}

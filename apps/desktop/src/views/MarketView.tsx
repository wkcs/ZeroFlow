import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import yaml from "js-yaml";
import {
  Bot,
  FileCode2,
  FileInput,
  FileText,
  FolderTree,
  GitBranch,
  Layers,
  Lock,
  Play,
  Search,
  ShieldCheck,
  Store,
  Trash2,
  Workflow,
} from "lucide-react";
import { api } from "../api";
import { WorkflowPreviewCanvas } from "../components/studio/WorkflowPreviewCanvas";
import {
  DEFAULT_ORCHESTRATOR_AGENT,
  inferNodeKind,
  isBuiltinWorkflowEntry,
  normalizeAgentId,
  resolveAgentProfile,
  type StudioNodeData,
  type StudioWorkflowDoc,
} from "../components/studio/studioModel";
import {
  Badge,
  Button,
  Card,
  CodeBlock,
  EmptyState,
  Input,
  Modal,
  Panel,
  PanelBody,
  PanelHeader,
  SegmentedControl,
  toast,
} from "../components/ui";
import type { AgentProfile, MarketEntry } from "../types";

interface Props {
  entries: MarketEntry[];
  agents: AgentProfile[];
  hasWorkspace: boolean;
  onSearch: (query: string) => Promise<MarketEntry[]>;
  onInstantiate: (marketId: string, version: string) => Promise<void>;
  onOpenInStudio?: (entry: MarketEntry) => void;
  onDeleted?: () => Promise<void>;
}

type PreviewTab = "graph" | "detail" | "yaml";

interface WorkflowSummaryStats {
  taskCount: number;
  subflowCount: number;
  reviewGateCount: number;
  inputCount: number;
}

function entryKeyOf(entry: MarketEntry): string {
  return `${entry.id}@${entry.version}`;
}

function collectWorkflowStats(doc: StudioWorkflowDoc | null): WorkflowSummaryStats {
  const stats: WorkflowSummaryStats = {
    taskCount: 0,
    subflowCount: 0,
    reviewGateCount: 0,
    inputCount: doc?.inputs ? Object.keys(doc.inputs).length : 0,
  };
  if (!doc) return stats;

  const walk = (nodes: StudioNodeData[]) => {
    for (const n of nodes) {
      const kind = inferNodeKind(n);
      if (kind === "task") {
        stats.taskCount += 1;
      } else if (kind === "workflow") {
        stats.subflowCount += 1;
      }
      if (n.review_gate) {
        stats.reviewGateCount += 1;
      }
      if (n.workflow?.nodes) {
        walk(n.workflow.nodes);
      }
    }
  };
  walk(doc.nodes ?? []);
  return stats;
}

function NodeDetailList({
  nodes,
  agents,
  depth = 0,
}: {
  nodes: StudioNodeData[];
  agents: AgentProfile[];
  depth?: number;
}) {
  const workNodes = nodes.filter((n) => {
    const k = inferNodeKind(n);
    return k !== "start" && k !== "end";
  });

  if (workNodes.length === 0) {
    return (
      <div className="zf-studio-empty-hint">
        {depth === 0 ? "暂无任务节点" : "子工作流暂无内部任务节点"}
      </div>
    );
  }

  return (
    <div className={`zf-market-node-list ${depth > 0 ? "is-nested" : ""}`.trim()}>
      {workNodes.map((n, idx) => {
        const kind = inferNodeKind(n);
        const isWf = kind === "workflow";
        const agentRef = isWf
          ? n.workflow?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT
          : n.agent;
        const resolvedAgent = resolveAgentProfile(agents, agentRef);
        const agentNorm = normalizeAgentId(agentRef);
        const agentLabel = resolvedAgent
          ? `${resolvedAgent.name} (${resolvedAgent.id})`
          : agentNorm || "未指定";

        return (
          <div key={`${depth}-${n.id}`} className="zf-market-node-item">
            <div className="zf-market-node-item-head">
              <div className="zf-market-node-item-title">
                <span className="zf-flow-node-order">
                  #{String(n.order ?? idx + 1).padStart(2, "0")}
                </span>
                <strong>{n.name}</strong>
                <code className="zf-mono zf-studio-id-chip">{n.id}</code>
                {isWf && (
                  <Badge variant="info">
                    <FolderTree size={10} /> 子工作流
                  </Badge>
                )}
                {n.dynamic && (
                  <Badge variant="dynamic">
                    <Layers size={10} /> 动态
                  </Badge>
                )}
                {n.review_gate && (
                  <Badge variant={n.review_gate.required ? "warn" : "info"}>
                    <ShieldCheck size={10} />
                    {n.review_gate.required ? "必审门禁" : "可选评审"}
                  </Badge>
                )}
              </div>
              <span className="zf-market-node-item-agent">
                <Bot size={11} /> {agentLabel}
              </span>
            </div>

            {n.when?.trim() && (
              <div className="zf-market-node-item-line">
                <GitBranch size={11} />
                <span>条件：</span>
                <code className="zf-inline-code">{n.when}</code>
              </div>
            )}

            {n.artifacts && n.artifacts.length > 0 && (
              <div className="zf-market-node-item-chips">
                <span className="zf-market-node-item-sublabel">
                  <FileText size={11} /> 产物
                </span>
                {n.artifacts.map((art) => (
                  <Badge key={art.name} variant="neutral" mono>
                    {art.name}: {art.path}
                  </Badge>
                ))}
              </div>
            )}

            {isWf && n.workflow?.nodes && (
              <NodeDetailList nodes={n.workflow.nodes} agents={agents} depth={depth + 1} />
            )}
          </div>
        );
      })}
    </div>
  );
}

export function MarketView({
  entries,
  agents,
  hasWorkspace,
  onSearch,
  onInstantiate,
  onOpenInStudio,
  onDeleted,
}: Props) {
  const [query, setQuery] = useState("");
  const [searchResults, setSearchResults] = useState<MarketEntry[] | null>(null);
  const [previewKey, setPreviewKey] = useState<string>("");
  const [previewYaml, setPreviewYaml] = useState<string | null>(null);
  const [previewLayout, setPreviewLayout] = useState<
    Record<string, { x: number; y: number }> | undefined
  >(undefined);
  const [previewLoading, setPreviewLoading] = useState(false);
  const [previewTab, setPreviewTab] = useState<PreviewTab>("graph");
  const [deleteTarget, setDeleteTarget] = useState<MarketEntry | null>(null);

  const previewReqIdRef = useRef(0);
  const visibleEntries = searchResults ?? entries;

  const handleRunSearch = useCallback(
    async (rawQuery: string) => {
      const trimmed = rawQuery.trim();
      if (!trimmed) {
        setSearchResults(null);
        return;
      }
      try {
        const matched = await onSearch(trimmed);
        setSearchResults(matched);
      } catch (e) {
        toast.err(`检索失败：${String(e)}`);
      }
    },
    [onSearch]
  );

  const previewEntry = useMemo(
    () => visibleEntries.find((m) => entryKeyOf(m) === previewKey) ?? null,
    [visibleEntries, previewKey]
  );

  const loadPreview = useCallback(async (entry: MarketEntry) => {
    const key = entryKeyOf(entry);
    const reqId = ++previewReqIdRef.current;
    setPreviewKey(key);
    setPreviewLoading(true);
    try {
      const [raw, layoutJson] = await Promise.all([
        api.marketGetYaml(entry.id, entry.version),
        api.marketGetLayout(entry.id, entry.version).catch(() => null),
      ]);
      if (previewReqIdRef.current !== reqId) return;

      let parsedLayout: Record<string, { x: number; y: number }> | undefined;
      if (layoutJson) {
        try {
          const parsed = JSON.parse(layoutJson) as {
            nodes?: Record<string, { x: number; y: number }>;
          };
          if (parsed.nodes && Object.keys(parsed.nodes).length > 0) {
            parsedLayout = parsed.nodes;
          }
        } catch {
          // ignore malformed layout json
        }
      }
      setPreviewYaml(raw);
      setPreviewLayout(parsedLayout);
    } catch (e) {
      if (previewReqIdRef.current !== reqId) return;
      setPreviewYaml(null);
      setPreviewLayout(undefined);
      toast.err(`预览加载失败：${String(e)}`);
    } finally {
      if (previewReqIdRef.current === reqId) {
        setPreviewLoading(false);
      }
    }
  }, []);

  // Auto-select the first entry when entries arrive or the currently previewed entry disappears
  useEffect(() => {
    if (visibleEntries.length === 0) {
      if (previewKey) {
        setPreviewKey("");
        setPreviewYaml(null);
        setPreviewLayout(undefined);
      }
      return;
    }
    const exists = visibleEntries.some((m) => entryKeyOf(m) === previewKey);
    if (!exists) {
      void loadPreview(visibleEntries[0]);
    }
  }, [visibleEntries, previewKey, loadPreview]);

  const previewDoc = useMemo<StudioWorkflowDoc | null>(() => {
    if (!previewYaml) return null;
    try {
      const parsed = yaml.load(previewYaml) as StudioWorkflowDoc | null;
      if (!parsed || typeof parsed !== "object" || !Array.isArray(parsed.nodes)) {
        return null;
      }
      return parsed;
    } catch {
      return null;
    }
  }, [previewYaml]);

  const previewStats = useMemo(() => collectWorkflowStats(previewDoc), [previewDoc]);
  const previewIsBuiltin = previewEntry ? isBuiltinWorkflowEntry(previewEntry) : false;

  const orchAgentRef = previewDoc?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT;
  const resolvedOrchAgent = resolveAgentProfile(agents, orchAgentRef);
  const orchAgentNorm = normalizeAgentId(orchAgentRef);

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    try {
      await api.marketDeleteWorkflow(deleteTarget.id, deleteTarget.version);
      if (previewKey === entryKeyOf(deleteTarget)) {
        setPreviewKey("");
        setPreviewYaml(null);
        setPreviewLayout(undefined);
      }
      setDeleteTarget(null);
      toast.ok(`已删除工作流 ${deleteTarget.id}@${deleteTarget.version}`);
      if (onDeleted) {
        await onDeleted();
      }
      if (query.trim()) {
        await handleRunSearch(query);
      } else {
        setSearchResults(null);
      }
    } catch (e) {
      toast.err(`删除失败：${String(e)}`);
      setDeleteTarget(null);
    }
  };

  return (
    <div className="zf-market-grid">
      <Panel>
        <PanelHeader
          title="工作流市场"
          icon={<Store size={14} />}
          actions={
            <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
              <div style={{ width: 180, maxWidth: "100%" }}>
                <Input
                  leftIcon={<Search size={13} />}
                  placeholder="搜索工作流或标签..."
                  value={query}
                  onChange={(e) => {
                    const next = e.target.value;
                    setQuery(next);
                    if (!next.trim()) {
                      setSearchResults(null);
                    }
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") void handleRunSearch(query);
                  }}
                />
              </div>
              <Button variant="secondary" size="sm" onClick={() => void handleRunSearch(query)}>
                检索
              </Button>
            </div>
          }
        />

        <PanelBody>
          {visibleEntries.length === 0 ? (
            <EmptyState icon={<Store size={18} />} title="无匹配工作流" />
          ) : (
            visibleEntries.map((m) => {
              const key = entryKeyOf(m);
              const isBuiltin = isBuiltinWorkflowEntry(m);
              const isSelected = previewKey === key;
              return (
                <Card
                  key={key}
                  variant="interactive"
                  padding="md"
                  selected={isSelected}
                  role="button"
                  tabIndex={0}
                  className="zf-market-card"
                  onClick={() => void loadPreview(m)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      void loadPreview(m);
                    }
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "flex-start",
                      gap: 10,
                      flexWrap: "wrap",
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                        minWidth: 0,
                        flex: "1 1 200px",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                        <strong style={{ fontSize: "var(--zf-text-md)" }}>{m.name}</strong>
                        <Badge variant="neutral" mono>
                          {key}
                        </Badge>
                        {isBuiltin && (
                          <Badge variant="info">
                            <Lock size={10} /> 内置
                          </Badge>
                        )}
                      </div>
                      <div style={{ fontSize: "var(--zf-text-xs)", color: "var(--zf-text-muted)", lineHeight: 1.45 }}>
                        {m.description || "无描述"}
                      </div>
                    </div>

                    <div
                      style={{ display: "flex", gap: 6, flexShrink: 0, flexWrap: "wrap" }}
                      onClick={(e) => e.stopPropagation()}
                    >
                      <Button
                        variant="primary"
                        size="sm"
                        disabled={!hasWorkspace}
                        title={hasWorkspace ? "在当前项目中启动此工作流" : "请先在左侧添加并选择项目"}
                        onClick={(e) => {
                          e.stopPropagation();
                          void onInstantiate(m.id, m.version);
                        }}
                      >
                        <Play size={13} /> 启动
                      </Button>
                      {!isBuiltin && (
                        <Button
                          variant="danger"
                          size="sm"
                          title="删除模板"
                          onClick={(e) => {
                            e.stopPropagation();
                            setDeleteTarget(m);
                          }}
                        >
                          <Trash2 size={13} />
                        </Button>
                      )}
                    </div>
                  </div>

                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      {m.tags.map((t) => (
                        <Badge key={t} variant="accent">
                          #{t}
                        </Badge>
                      ))}
                    </div>
                    <span
                      className="zf-mono"
                      style={{ fontSize: "var(--zf-text-2xs)", color: "var(--zf-text-faint)" }}
                    >
                      {m.blake3.slice(0, 12)}
                    </span>
                  </div>
                </Card>
              );
            })
          )}
        </PanelBody>
      </Panel>

      <Panel>
        <PanelHeader
          title={previewEntry ? previewEntry.name : "工作流预览"}
          icon={<Workflow size={14} />}
          actions={
            previewEntry ? (
              <SegmentedControl<PreviewTab>
                value={previewTab}
                onChange={setPreviewTab}
                options={[
                  { value: "graph", label: "流程图", icon: <Workflow size={12} /> },
                  { value: "detail", label: "详情", icon: <Layers size={12} /> },
                  { value: "yaml", label: "YAML", icon: <FileCode2 size={12} /> },
                ]}
              />
            ) : undefined
          }
        />

        {previewEntry ? (
          <>
            <div className="zf-market-preview-meta">
              <div className="zf-market-preview-meta-main">
                <div className="zf-market-preview-meta-badges">
                  <Badge variant="neutral" mono>
                    {previewKey}
                  </Badge>
                  {previewIsBuiltin ? (
                    <Badge variant="info">
                      <Lock size={10} /> 内置模板
                    </Badge>
                  ) : (
                    <Badge variant="ok">自定义</Badge>
                  )}
                  {previewDoc && (
                    <>
                      <Badge variant="neutral" className="zf-tabular">
                        {previewStats.taskCount} 任务
                      </Badge>
                      {previewStats.subflowCount > 0 && (
                        <Badge variant="info" className="zf-tabular">
                          {previewStats.subflowCount} 子工作流
                        </Badge>
                      )}
                      {previewStats.reviewGateCount > 0 && (
                        <Badge variant="warn" className="zf-tabular">
                          {previewStats.reviewGateCount} 门禁
                        </Badge>
                      )}
                    </>
                  )}
                </div>
                {previewEntry.description && (
                  <div className="zf-market-preview-meta-desc">
                    {previewEntry.description}
                  </div>
                )}
              </div>

              {onOpenInStudio && (
                <Button
                  variant="secondary"
                  size="sm"
                  style={{ flexShrink: 0 }}
                  title={
                    previewIsBuiltin
                      ? "在编排器中查看此内置工作流（可基于其重命名另存为自定义工作流）"
                      : "在编排器中打开并编辑此工作流"
                  }
                  onClick={() => onOpenInStudio(previewEntry)}
                >
                  <Workflow size={13} />
                  {previewIsBuiltin ? "在编排器查看" : "在编排器编辑"}
                </Button>
              )}
            </div>

            <div className="zf-market-preview-body">
              {previewLoading && !previewYaml ? (
                <EmptyState icon={<Workflow size={18} />} title="正在加载工作流预览..." />
              ) : previewTab === "graph" ? (
                previewDoc ? (
                  <WorkflowPreviewCanvas
                    doc={previewDoc}
                    layoutPositions={previewLayout}
                    agents={agents}
                    entryKey={previewKey}
                  />
                ) : (
                  <EmptyState
                    icon={<Workflow size={18} />}
                    title="无法解析流程图结构"
                    description="请切换到 YAML 页签查看原始定义。"
                    action={
                      <Button variant="secondary" size="xs" onClick={() => setPreviewTab("yaml")}>
                        <FileCode2 size={12} /> 查看 YAML
                      </Button>
                    }
                  />
                )
              ) : previewTab === "detail" ? (
                <div className="zf-market-preview-detail">
                  <div className="zf-market-detail-section">
                    <div className="zf-market-detail-section-title">
                      <Layers size={12} /> 基本信息
                    </div>
                    <div className="zf-market-detail-kv-grid">
                      <div className="zf-market-detail-kv">
                        <span className="zf-market-detail-k">工作流 ID</span>
                        <code className="zf-mono zf-market-detail-v">{previewEntry.id}</code>
                      </div>
                      <div className="zf-market-detail-kv">
                        <span className="zf-market-detail-k">版本</span>
                        <code className="zf-mono zf-market-detail-v">{previewEntry.version}</code>
                      </div>
                      <div className="zf-market-detail-kv">
                        <span className="zf-market-detail-k">总编排 Agent</span>
                        <span className="zf-market-detail-v">
                          {resolvedOrchAgent
                            ? `${resolvedOrchAgent.name} (${resolvedOrchAgent.id})`
                            : orchAgentNorm}
                        </span>
                      </div>
                      <div className="zf-market-detail-kv">
                        <span className="zf-market-detail-k">来源类型</span>
                        <span className="zf-market-detail-v">
                          {previewIsBuiltin ? "官方内置（不可直接覆盖）" : "本地自定义发布"}
                        </span>
                      </div>
                      <div className="zf-market-detail-kv">
                        <span className="zf-market-detail-k">发布者</span>
                        <code className="zf-mono zf-market-detail-v" title={previewEntry.publisher}>
                          {previewEntry.publisher}
                        </code>
                      </div>
                      <div className="zf-market-detail-kv">
                        <span className="zf-market-detail-k">BLAKE3 摘要</span>
                        <code className="zf-mono zf-market-detail-v" title={previewEntry.blake3}>
                          {previewEntry.blake3.slice(0, 20)}
                        </code>
                      </div>
                    </div>
                  </div>

                  {previewDoc && previewDoc.inputs && Object.keys(previewDoc.inputs).length > 0 && (
                    <div className="zf-market-detail-section">
                      <div className="zf-market-detail-section-title">
                        <FileInput size={12} /> 输入参数 ({Object.keys(previewDoc.inputs).length})
                      </div>
                      <div className="zf-market-inputs-list">
                        {Object.entries(previewDoc.inputs).map(([k, spec]) => (
                          <div key={k} className="zf-market-input-row">
                            <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                              <code className="zf-mono" style={{ fontWeight: 600 }}>
                                {k}
                              </code>
                              <Badge variant="neutral" mono>
                                {spec.type || "string"}
                              </Badge>
                              {spec.required && <Badge variant="warn">必填</Badge>}
                            </div>
                            {(spec.label || spec.default !== undefined) && (
                              <div className="zf-market-input-sub">
                                {spec.label && <span>{spec.label}</span>}
                                {spec.default !== undefined && (
                                  <span className="zf-mono">默认：{String(spec.default)}</span>
                                )}
                              </div>
                            )}
                          </div>
                        ))}
                      </div>
                    </div>
                  )}

                  {previewDoc && (
                    <div className="zf-market-detail-section">
                      <div className="zf-market-detail-section-title">
                        <Workflow size={12} /> 阶段与节点结构
                      </div>
                      <NodeDetailList nodes={previewDoc.nodes ?? []} agents={agents} />
                    </div>
                  )}
                </div>
              ) : previewYaml ? (
                <div className="zf-market-preview-yaml">
                  <CodeBlock
                    fill
                    title={`${previewKey}.zf.yaml`}
                    language="yaml"
                    code={previewYaml}
                  />
                </div>
              ) : (
                <EmptyState icon={<FileCode2 size={18} />} title="暂无 YAML 内容" />
              )}
            </div>
          </>
        ) : (
          <PanelBody>
            <EmptyState
              icon={<Workflow size={18} />}
              title="点击左侧工作流卡片即可预览"
              description="支持可视化流程图预览（可钻取子工作流）、结构详情与完整 YAML 源码查看。"
            />
          </PanelBody>
        )}
      </Panel>

      <Modal
        open={Boolean(deleteTarget)}
        onClose={() => setDeleteTarget(null)}
        title="删除工作流模板"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteTarget(null)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void handleConfirmDelete()}>
              删除
            </Button>
          </>
        }
      >
        <div style={{ fontSize: "var(--zf-text-sm)", color: "var(--zf-text-secondary)" }}>
          确定从工作流市场删除{" "}
          <strong className="zf-mono">
            {deleteTarget?.id}@{deleteTarget?.version}
          </strong>
          ？
        </div>
      </Modal>
    </div>
  );
}

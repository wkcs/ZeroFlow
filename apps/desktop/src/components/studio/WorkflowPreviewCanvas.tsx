import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  Controls,
  MarkerType,
  ReactFlow,
  type Edge,
  type Node,
  type ReactFlowInstance,
} from "@xyflow/react";
import {
  Bot,
  ChevronRight,
  CornerUpLeft,
  FileText,
  FolderTree,
  GitBranch,
  Layers,
  Maximize2,
  RotateCcw,
  ShieldCheck,
  X,
} from "lucide-react";
import { useTheme } from "../../theme/ThemeProvider";
import type { AgentProfile } from "../../types";
import { Badge, Button } from "../ui";
import { StudioFlowEdge, type StudioFlowEdgeData } from "./StudioFlowEdge";
import { computeStudioLayout, type LayoutNodeInput } from "./studioLayout";
import {
  DEFAULT_ORCHESTRATOR_AGENT,
  defaultOutputsForKind,
  ensureScopeControlNodes,
  getScopeContainer,
  inferNodeKind,
  normalizeAgentId,
  posKey,
  resolveAgentProfile,
  type StudioNodeData,
  type StudioWorkflowDoc,
} from "./studioModel";
import { StudioFlowNode, type StudioFlowNodeData } from "./StudioFlowNode";

const NODE_TYPES = {
  studioNode: StudioFlowNode,
};

const EDGE_TYPES = {
  studioEdge: StudioFlowEdge,
};

function edgeToneClass(kind?: string): string {
  switch (kind) {
    case "error":
      return "zf-edge-error";
    case "end":
      return "zf-edge-end";
    case "branch":
      return "zf-edge-branch";
    default:
      return "";
  }
}

function toLayoutInputs(scopeNodes: StudioNodeData[]): LayoutNodeInput[] {
  return scopeNodes.map((n, idx) => {
    const kind = inferNodeKind(n);
    const outputs =
      kind === "end"
        ? []
        : n.outputs && n.outputs.length > 0
        ? n.outputs
        : defaultOutputsForKind(kind);
    return {
      id: n.id,
      order: n.order ?? idx + 1,
      kind,
      outputs,
      dynamic: Boolean(n.dynamic),
    };
  });
}

interface Props {
  doc: StudioWorkflowDoc;
  layoutPositions?: Record<string, { x: number; y: number }>;
  agents: AgentProfile[];
  entryKey: string;
}

export function WorkflowPreviewCanvas({
  doc,
  layoutPositions,
  agents,
  entryKey,
}: Props) {
  const { resolvedMode } = useTheme();
  const [scopePath, setScopePath] = useState<string[]>([]);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const rfRef = useRef<ReactFlowInstance<
    Node<StudioFlowNodeData>,
    Edge<StudioFlowEdgeData>
  > | null>(null);
  const rafRef = useRef<number | null>(null);
  const timerRef = useRef<number | null>(null);

  const scheduleFitView = useCallback((duration = 0) => {
    if (rafRef.current != null) {
      window.cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    if (timerRef.current != null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
    rafRef.current = window.requestAnimationFrame(() => {
      rafRef.current = null;
      void rfRef.current?.fitView({ padding: 0.2, duration });
      timerRef.current = window.setTimeout(() => {
        timerRef.current = null;
        void rfRef.current?.fitView({ padding: 0.2, duration: 0 });
      }, 80);
    });
  }, []);

  useEffect(() => {
    return () => {
      if (rafRef.current != null) {
        window.cancelAnimationFrame(rafRef.current);
      }
      if (timerRef.current != null) {
        window.clearTimeout(timerRef.current);
      }
    };
  }, []);

  useEffect(() => {
    setScopePath([]);
    setSelectedNodeId(null);
  }, [entryKey]);

  const enterSubworkflow = useCallback(
    (nodeId: string) => {
      setScopePath((prev) => [...prev, nodeId]);
      setSelectedNodeId(null);
      scheduleFitView(0);
    },
    [scheduleFitView]
  );

  const scopeContainer = useMemo(
    () => getScopeContainer(doc, scopePath),
    [doc, scopePath]
  );

  const { scopeNodes, scopeEdges } = useMemo(() => {
    if (!scopeContainer) {
      return { scopeNodes: [] as StudioNodeData[], scopeEdges: [] };
    }
    const ensured = ensureScopeControlNodes(
      scopeContainer.nodes,
      scopeContainer.edges
    );
    return { scopeNodes: ensured.nodes, scopeEdges: ensured.edges };
  }, [scopeContainer]);

  const { rfNodes, rfEdges } = useMemo(() => {
    const byId = new Map(scopeNodes.map((n) => [n.id, n]));
    const needsFallback = scopeNodes.some((n) => {
      const pk = posKey(scopePath, n.id);
      return !(layoutPositions?.[pk] ?? layoutPositions?.[n.id]);
    });
    const fallbackPos = needsFallback
      ? computeStudioLayout(toLayoutInputs(scopeNodes), scopeEdges)
      : {};

    const nextNodes: Node<StudioFlowNodeData>[] = scopeNodes.map((n, idx) => {
      const pk = posKey(scopePath, n.id);
      const pos =
        layoutPositions?.[pk] ??
        layoutPositions?.[n.id] ??
        fallbackPos[n.id] ?? { x: 260, y: 40 + idx * 160 };

      const kind = inferNodeKind(n);
      const outputs =
        kind === "end"
          ? []
          : n.outputs && n.outputs.length > 0
          ? n.outputs
          : defaultOutputsForKind(kind);

      const agentRef =
        kind === "workflow"
          ? n.workflow?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT
          : n.agent;
      const resolvedAgent = resolveAgentProfile(agents, agentRef);
      const normAgentId = normalizeAgentId(agentRef);
      const agentLabel = resolvedAgent
        ? resolvedAgent.name
        : normAgentId || undefined;
      const agentRuntime = resolvedAgent?.runtime_id ?? undefined;

      return {
        id: n.id,
        type: "studioNode",
        position: pos,
        selected: n.id === selectedNodeId,
        draggable: false,
        connectable: false,
        data: {
          nodeId: n.id,
          order: n.order ?? idx + 1,
          title: n.name,
          kind,
          dynamic: Boolean(n.dynamic),
          outputs,
          agentLabel,
          agentRuntime,
          subNodeCount: n.workflow?.nodes?.length ?? 0,
          artifactCount: n.artifacts?.length ?? 0,
          hasReviewGate: Boolean(n.review_gate),
          reviewRequired: Boolean(n.review_gate?.required),
          hasWhen: Boolean(n.when?.trim()),
          worktreeMode: n.worktree,
          hasFailurePolicy: Boolean(n.on_failure),
          onSelectNode: setSelectedNodeId,
          onEnterSubworkflow: kind === "workflow" ? enterSubworkflow : undefined,
        },
      };
    });

    const nextEdges: Edge<StudioFlowEdgeData>[] = scopeEdges
      .filter((e) => byId.has(e.source) && byId.has(e.target))
      .map((e) => {
        const srcNode = byId.get(e.source)!;
        const outPort = (
          srcNode.outputs ?? defaultOutputsForKind(inferNodeKind(srcNode))
        ).find((p) => p.id === (e.source_output || "next"));
        const tone =
          outPort?.kind ?? (e.source_output === "error" ? "error" : "next");
        const markerColor =
          tone === "error"
            ? "var(--zf-err)"
            : tone === "end"
            ? "var(--zf-ok)"
            : tone === "branch"
            ? "var(--zf-warn)"
            : "var(--zf-border-strong)";

        return {
          id: e.id,
          type: "studioEdge",
          source: e.source,
          sourceHandle: e.source_output || "next",
          target: e.target,
          targetHandle: "in",
          className: edgeToneClass(tone),
          data: {
            tone,
            label: e.label?.trim() ? e.label : undefined,
          },
          markerEnd: {
            type: MarkerType.ArrowClosed,
            color: markerColor,
            width: 16,
            height: 16,
          },
        };
      });

    return { rfNodes: nextNodes, rfEdges: nextEdges };
  }, [agents, enterSubworkflow, layoutPositions, scopeEdges, scopeNodes, scopePath, selectedNodeId]);

  const scopeSig = `${entryKey}::${scopePath.join("/")}`;
  useEffect(() => {
    scheduleFitView(0);
  }, [scopeSig, scheduleFitView]);

  const selectedNode = useMemo(
    () => scopeNodes.find((n) => n.id === selectedNodeId) ?? null,
    [scopeNodes, selectedNodeId]
  );
  const selectedKind = selectedNode ? inferNodeKind(selectedNode) : null;
  const selectedAgentRef = selectedNode
    ? selectedKind === "workflow"
      ? selectedNode.workflow?.orchestrator?.agent ?? DEFAULT_ORCHESTRATOR_AGENT
      : selectedNode.agent
    : undefined;
  const selectedResolvedAgent = resolveAgentProfile(agents, selectedAgentRef);
  const selectedAgentNorm = normalizeAgentId(selectedAgentRef);

  const parentScopeLabel =
    scopePath.length <= 1
      ? doc.name || doc.id || "主流程"
      : scopeContainer?.breadcrumbs[scopeContainer.breadcrumbs.length - 2]?.name ??
        scopePath[scopePath.length - 2];

  return (
    <div className="zf-studio-canvas zf-market-preview-canvas">
      {scopePath.length > 0 && scopeContainer && (
        <>
          <div className="zf-studio-canvas-scope-bar">
            <button
              type="button"
              className="zf-studio-scope-crumb"
              onClick={() => {
                setScopePath([]);
                setSelectedNodeId(null);
                scheduleFitView();
              }}
            >
              {doc.name || doc.id || "主流程"}
            </button>
            {scopeContainer.breadcrumbs.map((bc, idx) => {
              const isLast = idx === scopeContainer.breadcrumbs.length - 1;
              return (
                <span key={bc.id} className="zf-studio-scope-crumb-wrap">
                  <ChevronRight size={12} style={{ color: "var(--zf-text-faint)" }} />
                  <button
                    type="button"
                    className={`zf-studio-scope-crumb ${isLast ? "is-current" : ""}`.trim()}
                    onClick={() => {
                      if (isLast) return;
                      setScopePath(scopePath.slice(0, idx + 1));
                      setSelectedNodeId(null);
                      scheduleFitView();
                    }}
                  >
                    <FolderTree size={11} />
                    <span>{bc.name}</span>
                  </button>
                </span>
              );
            })}
          </div>

          <button
            type="button"
            className="zf-topo-back-parent-btn"
            title={`返回上一级（${parentScopeLabel}）`}
            onClick={() => {
              setScopePath((prev) => prev.slice(0, -1));
              setSelectedNodeId(null);
              scheduleFitView();
            }}
          >
            <CornerUpLeft size={13} />
            <span>返回上一级</span>
          </button>
        </>
      )}

      <ReactFlow
        colorMode={resolvedMode}
        nodes={rfNodes}
        edges={rfEdges}
        nodeTypes={NODE_TYPES}
        edgeTypes={EDGE_TYPES}
        nodesDraggable={false}
        nodesConnectable={false}
        elementsSelectable
        deleteKeyCode={null}
        onNodeClick={(_, n) => setSelectedNodeId(n.id)}
        onNodeDoubleClick={(_, n) => {
          if (n.data.kind === "workflow") {
            enterSubworkflow(n.id);
          }
        }}
        onPaneClick={() => setSelectedNodeId(null)}
        onInit={(inst) => {
          rfRef.current = inst;
          scheduleFitView(0);
        }}
        fitView
        fitViewOptions={{ padding: 0.2 }}
        minZoom={0.22}
        maxZoom={1.5}
      >
        <Background
          variant={BackgroundVariant.Dots}
          gap={18}
          size={1.2}
          color="var(--zf-border-default)"
        />
        <Controls showInteractive={false} />
      </ReactFlow>

      {selectedNode && selectedKind && (
        <div className="zf-market-node-drawer">
          <div className="zf-market-node-drawer-head">
            <div className="zf-market-node-drawer-title">
              <Badge
                variant={
                  selectedKind === "workflow"
                    ? "info"
                    : selectedKind === "start"
                    ? "info"
                    : selectedKind === "end"
                    ? "ok"
                    : "neutral"
                }
              >
                {selectedKind === "workflow"
                  ? "子工作流"
                  : selectedKind === "start"
                  ? "开始"
                  : selectedKind === "end"
                  ? "结束"
                  : "任务节点"}
              </Badge>
              {selectedNode.dynamic && (
                <Badge variant="dynamic">
                  <Layers size={10} /> 动态
                </Badge>
              )}
              <strong>{selectedNode.name}</strong>
              <code className="zf-mono zf-studio-id-chip">{selectedNode.id}</code>
            </div>
            <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
              {selectedKind === "workflow" && (
                <Button
                  variant="outline"
                  size="xs"
                  onClick={() => enterSubworkflow(selectedNode.id)}
                >
                  <Maximize2 size={11} /> 展开子工作流
                </Button>
              )}
              <Button
                variant="ghost"
                size="icon"
                title="关闭节点详情"
                aria-label="关闭节点详情"
                onClick={() => setSelectedNodeId(null)}
                style={{ width: 22, height: 22 }}
              >
                <X size={13} />
              </Button>
            </div>
          </div>

          <div className="zf-market-node-drawer-meta">
            {selectedKind !== "start" && selectedKind !== "end" && (
              <span className="zf-market-node-drawer-pill">
                <Bot size={11} />
                <span>
                  {selectedResolvedAgent
                    ? `${selectedResolvedAgent.name} (${selectedResolvedAgent.id})`
                    : selectedAgentNorm || "未指定 Agent"}
                </span>
              </span>
            )}
            {selectedNode.review_gate && (
              <span className="zf-market-node-drawer-pill is-warn">
                <ShieldCheck size={11} />
                <span>
                  {selectedNode.review_gate.required ? "必经人工评审" : "可选人工评审"}
                  {selectedNode.review_gate.title ? ` · ${selectedNode.review_gate.title}` : ""}
                </span>
              </span>
            )}
            {selectedNode.when?.trim() && (
              <span className="zf-market-node-drawer-pill">
                <GitBranch size={11} />
                <code className="zf-mono">{selectedNode.when}</code>
              </span>
            )}
            {selectedNode.on_failure?.rework_to && (
              <span className="zf-market-node-drawer-pill is-err">
                <RotateCcw size={11} />
                <span>
                  失败返工 → {selectedNode.on_failure.rework_to}
                  {typeof selectedNode.on_failure.max_reworks === "number"
                    ? ` (最多 ${selectedNode.on_failure.max_reworks} 次)`
                    : ""}
                </span>
              </span>
            )}
          </div>

          {selectedNode.artifacts && selectedNode.artifacts.length > 0 && (
            <div className="zf-market-node-drawer-artifacts">
              <span className="zf-market-node-drawer-label">
                <FileText size={11} /> 交付产物：
              </span>
              {selectedNode.artifacts.map((art) => (
                <Badge key={art.name} variant="neutral" mono>
                  {art.name} ({art.path})
                </Badge>
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
}

import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  Controls,
  MarkerType,
  ReactFlow,
  useEdgesState,
  useNodesState,
  type Edge,
  type Node,
  type ReactFlowInstance,
} from "@xyflow/react";
import { Bot, ChevronRight, FolderTree } from "lucide-react";
import { useTheme } from "../../theme/ThemeProvider";
import type { EdgeRecord, NodeKind, NodeRecord, OutputPortSpec } from "../../types";
import {
  StudioFlowEdge,
  type StudioFlowEdgeData,
} from "../studio/StudioFlowEdge";
import {
  computeStudioLayout,
  type LayoutEdgeInput,
  type LayoutNodeInput,
} from "../studio/studioLayout";
import { FlowTopologyNode, type FlowTopologyNodeData } from "./FlowTopologyNode";

const NODE_TYPES = {
  flowNode: FlowTopologyNode,
};

const EDGE_TYPES = {
  studioEdge: StudioFlowEdge,
};

interface Props {
  flowId: string;
  flowStatus: string;
  nodes: NodeRecord[];
  edges: EdgeRecord[];
  selectedNodeKey: string | null;
  activeNodeKeys?: string[];
  scopeKey?: string | null;
  onScopeChange?: (scopeKey: string | null) => void;
  onSelectNode: (nodeKey: string) => void;
  onViewOrchestratorTrace?: (nodeKey: string) => void;
  onInterruptNode?: (nodeKey: string) => void;
}

const TERMINAL_FLOW_STATUSES = new Set([
  "completed",
  "archived",
  "failed",
  "cancelled",
]);

const ACTIVE_NODE_STATUSES = new Set([
  "running",
  "expanding",
  "verifying",
  "reworking",
  "waiting_approval",
  "waiting_for_approval",
  "waiting_review",
  "waiting_plan_approval",
]);

function inferOrder(node: NodeRecord, fallbackIdx: number): number {
  if (node.kind === "start") return 0;
  if (node.kind === "end") return 999;
  const seg = node.dir_rel_path.split("/").pop() ?? "";
  const m = seg.match(/^(\d+)-/);
  if (m) {
    const parsed = Number.parseInt(m[1], 10);
    if (!Number.isNaN(parsed)) return parsed;
  }
  return fallbackIdx + 1;
}

function normalizeKind(kind: string): NodeKind {
  if (kind === "start" || kind === "end" || kind === "workflow") return kind;
  return "task";
}

function resolveOutputs(node: NodeRecord): OutputPortSpec[] {
  if (node.kind === "end") return [];
  if (node.outputs && node.outputs.length > 0) return node.outputs;
  return [{ id: "next", kind: "next", label: "下一步" }];
}

function resolveEdgePresentation(
  edge: EdgeRecord,
  src: NodeRecord | undefined,
  tgt: NodeRecord | undefined,
  isFlowTerminal: boolean,
  isFlowPending: boolean
): { cls: string; markerColor: string; tone: string } {
  const outPort = src?.outputs?.find((p) => p.id === (edge.source_output || "next"));
  const portKind =
    outPort?.kind ??
    (edge.source_output === "error"
      ? "error"
      : edge.source_output === "end"
      ? "end"
      : edge.source_output === "branch"
      ? "branch"
      : "next");

  const traversed =
    edge.active || (src?.status === "completed" && tgt?.status === "completed");

  // 1. 已结束/已归档/失败/取消的工作流：严禁任何流动动画
  if (isFlowTerminal) {
    if (portKind === "error") {
      return { cls: "zf-edge-error", markerColor: "var(--zf-err)", tone: "error" };
    }
    if (portKind === "end" || traversed) {
      return { cls: "zf-edge-done", markerColor: "var(--zf-ok)", tone: portKind };
    }
    if (portKind === "branch") {
      return { cls: "zf-edge-branch", markerColor: "var(--zf-warn)", tone: "branch" };
    }
    if (src?.is_dynamic || tgt?.is_dynamic) {
      return { cls: "zf-edge-dynamic", markerColor: "var(--zf-dynamic)", tone: "next" };
    }
    return { cls: "zf-edge-idle", markerColor: "var(--zf-border-strong)", tone: "next" };
  }

  // 2. 尚未启动（Pending）的工作流：全部静态，无流动动画
  if (isFlowPending) {
    if (portKind === "error") {
      return { cls: "zf-edge-error", markerColor: "var(--zf-err)", tone: "error" };
    }
    if (portKind === "end") {
      return { cls: "zf-edge-end", markerColor: "var(--zf-ok)", tone: "end" };
    }
    if (portKind === "branch") {
      return { cls: "zf-edge-branch", markerColor: "var(--zf-warn)", tone: "branch" };
    }
    if (src?.is_dynamic || tgt?.is_dynamic) {
      return { cls: "zf-edge-dynamic", markerColor: "var(--zf-dynamic)", tone: "next" };
    }
    return { cls: "zf-edge-idle", markerColor: "var(--zf-border-strong)", tone: "next" };
  }

  // 3. 运行中的工作流：仅在当前活跃推进前沿展示流动动效，已走完的段保持静态绿色
  const tgtInFlight = Boolean(
    tgt && (ACTIVE_NODE_STATUSES.has(tgt.status) || tgt.status === "ready")
  );
  const srcRunning = Boolean(src && ACTIVE_NODE_STATUSES.has(src.status));

  if (portKind === "error") {
    const errorFlowing = edge.active && tgtInFlight;
    return {
      cls: errorFlowing ? "zf-edge-error is-active" : "zf-edge-error",
      markerColor: "var(--zf-err)",
      tone: "error",
    };
  }

  if (src?.status === "completed" && tgt?.status === "completed") {
    return { cls: "zf-edge-done", markerColor: "var(--zf-ok)", tone: portKind };
  }

  const normalFlowing =
    (src?.kind === "start" && src.status === "running") ||
    (edge.active && tgtInFlight) ||
    (srcRunning && tgtInFlight);

  if (normalFlowing) {
    if (src?.is_dynamic || tgt?.is_dynamic) {
      return {
        cls: "zf-edge-dynamic is-active",
        markerColor: "var(--zf-dynamic)",
        tone: portKind,
      };
    }
    return { cls: "zf-edge-active", markerColor: "var(--zf-info)", tone: portKind };
  }

  if (portKind === "end") {
    return { cls: "zf-edge-end", markerColor: "var(--zf-ok)", tone: "end" };
  }
  if (portKind === "branch") {
    return { cls: "zf-edge-branch", markerColor: "var(--zf-warn)", tone: "branch" };
  }
  if (src?.is_dynamic || tgt?.is_dynamic) {
    return { cls: "zf-edge-dynamic", markerColor: "var(--zf-dynamic)", tone: "next" };
  }
  return { cls: "zf-edge-idle", markerColor: "var(--zf-border-strong)", tone: "next" };
}

export function FlowTopologyGraph({
  flowId,
  flowStatus,
  nodes,
  edges,
  selectedNodeKey,
  activeNodeKeys = [],
  scopeKey: controlledScopeKey,
  onScopeChange,
  onSelectNode,
  onViewOrchestratorTrace,
  onInterruptNode,
}: Props) {
  const { resolvedMode } = useTheme();
  const rfRef = useRef<ReactFlowInstance<Node<FlowTopologyNodeData>, Edge<StudioFlowEdgeData>> | null>(
    null
  );
  const [internalScopeKey, setInternalScopeKey] = useState<string | null>(null);
  const isControlledScope = controlledScopeKey !== undefined;
  const scopeKey = isControlledScope ? controlledScopeKey : internalScopeKey;
  const setScopeKey = useCallback(
    (next: string | null) => {
      if (!isControlledScope) {
        setInternalScopeKey(next);
      }
      onScopeChange?.(next);
    },
    [isControlledScope, onScopeChange]
  );
  const [rfNodes, setRfNodes, onNodesChange] = useNodesState<Node<FlowTopologyNodeData>>([]);
  const [rfEdges, setRfEdges, onEdgesChange] = useEdgesState<Edge<StudioFlowEdgeData>>([]);

  // 缓存每个作用域的布局坐标，避免实时对话刷新节点状态时抖动或丢失位置
  const layoutCacheRef = useRef<Map<string, Record<string, { x: number; y: number }>>>(new Map());
  const lastFitSigRef = useRef<string>("");
  const fitTimerRef = useRef<number | null>(null);

  const scheduleFitView = useCallback((duration = 180) => {
    if (fitTimerRef.current != null) {
      window.clearTimeout(fitTimerRef.current);
      fitTimerRef.current = null;
    }
    requestAnimationFrame(() => {
      requestAnimationFrame(() => {
        fitTimerRef.current = window.setTimeout(() => {
          void rfRef.current?.fitView({ padding: 0.18, duration });
        }, 20);
      });
    });
  }, []);

  useEffect(() => {
    return () => {
      if (fitTimerRef.current != null) {
        window.clearTimeout(fitTimerRef.current);
      }
    };
  }, []);

  // 切换工作流时回到顶层作用域并清空旧布局缓存
  useEffect(() => {
    setScopeKey(null);
    layoutCacheRef.current.clear();
    lastFitSigRef.current = "";
  }, [flowId, setScopeKey]);

  const byKey = useMemo(() => new Map(nodes.map((n) => [n.node_key, n])), [nodes]);
  const activeKeySet = useMemo(() => new Set(activeNodeKeys), [activeNodeKeys]);

  const childrenByParent = useMemo(() => {
    const map = new Map<string, NodeRecord[]>();
    for (const n of nodes) {
      if (n.parent_node_key) {
        const arr = map.get(n.parent_node_key) ?? [];
        arr.push(n);
        map.set(n.parent_node_key, arr);
      }
    }
    return map;
  }, [nodes]);

  // 若当前钻取的子作用域节点已不存在，安全回退到顶层
  useEffect(() => {
    if (scopeKey && !byKey.has(scopeKey)) {
      setScopeKey(null);
    }
  }, [scopeKey, byKey, setScopeKey]);

  const enterSubworkflow = useCallback(
    (nodeKey: string) => {
      const kids = childrenByParent.get(nodeKey) ?? [];
      if (kids.length === 0) return;
      setScopeKey(nodeKey);
      onSelectNode(nodeKey);
    },
    [childrenByParent, setScopeKey, onSelectNode]
  );

  // 计算面包屑路径（主流程 > 子工作流 > ...）
  const breadcrumbs = useMemo(() => {
    const trail: NodeRecord[] = [];
    let cur = scopeKey ? byKey.get(scopeKey) ?? null : null;
    const seen = new Set<string>();
    while (cur && !seen.has(cur.node_key)) {
      seen.add(cur.node_key);
      trail.unshift(cur);
      cur = cur.parent_node_key ? byKey.get(cur.parent_node_key) ?? null : null;
    }
    return trail;
  }, [scopeKey, byKey]);

  // 统计每个容器节点的后代运行态（用于在顶层卡片直观感知内部执行进度）
  const runningContainerSet = useMemo(() => {
    const running = new Set<string>();
    const hasRunning = (key: string): boolean => {
      const kids = childrenByParent.get(key) ?? [];
      for (const k of kids) {
        if (ACTIVE_NODE_STATUSES.has(k.status) || hasRunning(k.node_key)) {
          return true;
        }
      }
      return false;
    };
    for (const key of childrenByParent.keys()) {
      if (hasRunning(key)) running.add(key);
    }
    return running;
  }, [childrenByParent]);

  const rootEndCompleted = useMemo(
    () => nodes.some((n) => !n.parent_node_key && n.kind === "end" && n.status === "completed"),
    [nodes]
  );
  const isFlowTerminal = TERMINAL_FLOW_STATUSES.has(flowStatus) || rootEndCompleted;
  const isFlowPending = flowStatus === "pending";

  const scopeNodes = useMemo(
    () => nodes.filter((n) => (n.parent_node_key ?? null) === scopeKey),
    [nodes, scopeKey]
  );

  const scopeEdges = useMemo(() => {
    const keySet = new Set(scopeNodes.map((n) => n.node_key));
    return edges.filter(
      (e) =>
        (e.scope_node_key ?? null) === scopeKey &&
        keySet.has(e.source_key) &&
        keySet.has(e.target_key)
    );
  }, [edges, scopeNodes, scopeKey]);

  const structureSig = useMemo(() => {
    const nSig = scopeNodes
      .map((n) => `${n.node_key}:${n.kind}:${n.outputs.map((o) => o.id).join(",")}`)
      .sort()
      .join("|");
    const eSig = scopeEdges
      .map((e) => `${e.source_key}:${e.source_output}->${e.target_key}`)
      .sort()
      .join("|");
    return `${flowId}::${scopeKey ?? "root"}::${nSig}::${eSig}`;
  }, [flowId, scopeKey, scopeNodes, scopeEdges]);

  // 同步当前作用域的 React Flow 节点与边（保留已测量的尺寸，避免刷新时消失或跳动）
  useEffect(() => {
    let positions = layoutCacheRef.current.get(structureSig);
    if (!positions) {
      const layoutNodes: LayoutNodeInput[] = scopeNodes.map((n, idx) => ({
        id: n.node_key,
        order: inferOrder(n, idx),
        kind: normalizeKind(n.kind),
        outputs: resolveOutputs(n),
        dynamic: n.is_dynamic,
      }));
      const layoutEdges: LayoutEdgeInput[] = scopeEdges.map((e) => ({
        id: e.edge_id,
        source: e.source_key,
        source_output: e.source_output || "next",
        target: e.target_key,
      }));
      positions = computeStudioLayout(layoutNodes, layoutEdges, {
        centerX: 240,
        topY: 28,
        hGap: 56,
        vGap: 58,
      });
      layoutCacheRef.current.set(structureSig, positions);
    }

    const posMap = positions;
    setRfNodes((prev) => {
      const prevMap = new Map(prev.map((n) => [n.id, n]));
      return scopeNodes.map((n, idx) => {
        const kids = childrenByParent.get(n.node_key) ?? [];
        const isContainer = n.kind === "workflow" || (n.is_dynamic && kids.length > 0);
        const doneChildCount = kids.filter((c) => c.status === "completed").length;
        const pos = posMap[n.node_key] ?? { x: 160, y: 28 + idx * 140 };
        const existing = prevMap.get(n.node_key);

        const nextData: FlowTopologyNodeData = {
          node: n,
          order: inferOrder(n, idx),
          selected: selectedNodeKey === n.node_key,
          isContainer,
          childCount: kids.length,
          doneChildCount,
          hasRunningDescendant: runningContainerSet.has(n.node_key),
          isLiveActive: activeKeySet.has(n.node_key),
          onEnterSubworkflow: isContainer && kids.length > 0 ? enterSubworkflow : undefined,
          onViewOrchestratorTrace:
            n.kind === "workflow" ? onViewOrchestratorTrace ?? onSelectNode : undefined,
          onInterruptNode,
        };

        if (existing) {
          return {
            ...existing,
            position: pos,
            selected: selectedNodeKey === n.node_key,
            data: nextData,
          };
        }

        return {
          id: n.node_key,
          type: "flowNode",
          position: pos,
          selected: selectedNodeKey === n.node_key,
          data: nextData,
        };
      });
    });

    const nextEdges: Edge<StudioFlowEdgeData>[] = scopeEdges.map((e) => {
      const src = byKey.get(e.source_key);
      const tgt = byKey.get(e.target_key);
      const { cls, markerColor, tone } = resolveEdgePresentation(
        e,
        src,
        tgt,
        isFlowTerminal,
        isFlowPending
      );
      const outPort = src?.outputs?.find((p) => p.id === (e.source_output || "next"));
      const edgeLabel =
        e.label?.trim() ||
        (e.source_output && e.source_output !== "next"
          ? outPort?.label || e.source_output
          : undefined);

      return {
        id: e.edge_id,
        type: "studioEdge",
        source: e.source_key,
        sourceHandle: e.source_output || "next",
        target: e.target_key,
        targetHandle: "in",
        className: cls,
        data: {
          tone,
          label: edgeLabel,
        },
        markerEnd: {
          type: MarkerType.ArrowClosed,
          color: markerColor,
          width: 16,
          height: 16,
        },
      };
    });

    setRfEdges(nextEdges);

    if (lastFitSigRef.current !== structureSig && scopeNodes.length > 0) {
      const isInitial = lastFitSigRef.current === "";
      lastFitSigRef.current = structureSig;
      scheduleFitView(isInitial ? 0 : 200);
    }
  }, [
    structureSig,
    scopeNodes,
    scopeEdges,
    byKey,
    childrenByParent,
    runningContainerSet,
    activeKeySet,
    selectedNodeKey,
    isFlowTerminal,
    isFlowPending,
    enterSubworkflow,
    onViewOrchestratorTrace,
    onSelectNode,
    onInterruptNode,
    setRfNodes,
    setRfEdges,
    scheduleFitView,
  ]);

  const currentScopeNode = scopeKey ? byKey.get(scopeKey) ?? null : null;
  const currentScopeLive = Boolean(scopeKey && activeKeySet.has(scopeKey));

  return (
    <div className="zf-topo-shell">
      {breadcrumbs.length > 0 && (
        <div className="zf-studio-breadcrumb zf-topo-breadcrumb">
          <div className="zf-topo-breadcrumb-trail">
            <button
              type="button"
              className="zf-studio-breadcrumb-btn"
              onClick={() => setScopeKey(null)}
            >
              主流程
            </button>
            {breadcrumbs.map((bc, idx) => {
              const isLast = idx === breadcrumbs.length - 1;
              return (
                <span
                  key={bc.node_key}
                  style={{ display: "inline-flex", alignItems: "center", gap: 4, minWidth: 0 }}
                >
                  <ChevronRight size={12} style={{ color: "var(--zf-text-faint)", flexShrink: 0 }} />
                  <button
                    type="button"
                    className={`zf-studio-breadcrumb-btn ${isLast ? "is-current" : ""}`.trim()}
                    title={`切换到「${bc.title}」并查看其编排 Agent 轨迹`}
                    onClick={() => {
                      setScopeKey(bc.node_key);
                      onSelectNode(bc.node_key);
                    }}
                  >
                    <FolderTree size={11} />
                    <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                      {bc.title}
                    </span>
                  </button>
                </span>
              );
            })}
          </div>

          {currentScopeNode && (
            <button
              type="button"
              className={`zf-topo-scope-orch-btn ${
                selectedNodeKey === currentScopeNode.node_key ? "is-active" : ""
              }`.trim()}
              title={`查看工作流节点「${currentScopeNode.title}」的编排 Agent 会话轨迹`}
              onClick={() => {
                (onViewOrchestratorTrace ?? onSelectNode)(currentScopeNode.node_key);
              }}
            >
              {currentScopeLive ? (
                <span className="zf-spinner zf-spinner-sm zf-spinner-info" aria-hidden="true" />
              ) : (
                <Bot size={11} />
              )}
              <span>编排轨迹</span>
            </button>
          )}
        </div>
      )}

      <div className="zf-topo-canvas-host">
        <div className="zf-topo-canvas">
          <ReactFlow
            colorMode={resolvedMode}
            nodes={rfNodes}
            edges={rfEdges}
            nodeTypes={NODE_TYPES}
            edgeTypes={EDGE_TYPES}
            onNodesChange={onNodesChange}
            onEdgesChange={onEdgesChange}
            nodesDraggable={false}
            nodesConnectable={false}
            elementsSelectable
            onNodeClick={(_, n) => onSelectNode(n.id)}
            onNodeDoubleClick={(_, n) => {
              if (n.data.isContainer && n.data.childCount > 0) {
                enterSubworkflow(n.id);
              }
            }}
            onInit={(inst) => {
              rfRef.current = inst;
              scheduleFitView(0);
            }}
            fitView
            fitViewOptions={{ padding: 0.18 }}
            minZoom={0.22}
            maxZoom={1.5}
          >
            <Background
              variant={BackgroundVariant.Dots}
              gap={18}
              size={1.1}
              color="var(--zf-border-default)"
            />
            <Controls showInteractive={false} />
          </ReactFlow>
        </div>
      </div>
    </div>
  );
}

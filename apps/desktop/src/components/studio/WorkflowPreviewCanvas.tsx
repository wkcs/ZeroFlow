import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Background,
  BackgroundVariant,
  ControlButton,
  Controls,
  ReactFlow,
  ReactFlowProvider,
  useEdgesState,
  useNodesInitialized,
  useNodesState,
  useReactFlow,
  type Edge,
  type Node,
} from "@xyflow/react";
import {
  Bot,
  ChevronRight,
  CornerUpLeft,
  FileText,
  FolderTree,
  GitBranch,
  ImageDown,
  Layers,
  Loader2,
  Maximize2,
  RotateCcw,
  ShieldCheck,
  X,
} from "lucide-react";
import { useTheme } from "../../theme/ThemeProvider";
import { exportFlowCanvasImage } from "../../utils/canvasImageExport";
import {
  resolveModelDisplayInfo,
  resolveNodeEffectiveRuntime,
} from "../../utils/runtimeDisplay";
import type { AgentProfile, RuntimeView } from "../../types";
import { Badge, Button, toast } from "../ui";
import {
  resolveFlowEdgeMarkerId,
  resolveFlowEdgeMarkerToneFromColor,
} from "./FlowEdgeMarkerDefs";
import { StudioFlowEdge, type StudioFlowEdgeData } from "./StudioFlowEdge";
import { CanvasFloatingControls } from "./canvas/CanvasFloatingControls";
import {
  assignBackEdgeLanes,
  buildFallbackEdgeRoute,
  computeFocusSets,
  midpointOfPolyline,
  resolveEdgeLabelPositions,
} from "./canvas/edgeRouter";
import { computeElkLayout } from "./canvas/elkLayout";
import type { EdgeRoute, LayoutDirection, NodeRect, Point } from "./canvas/types";
import {
  computeStudioLayout,
  estimateStudioNodeSize,
  type LayoutNodeInput,
  type NodeDimensions,
} from "./studioLayout";
import {
  DEFAULT_ORCHESTRATOR_AGENT,
  defaultOutputsForKind,
  ensureScopeControlNodes,
  getScopeContainer,
  inferNodeKind,
  normalizeAgentId,
  normalizeOutputKind,
  posKey,
  resolveAgentProfile,
  type StudioEdgeData,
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
  return normalizeOutputKind(kind) === "error" ? "zf-edge-error" : "";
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

function computePreviewEdgeEndpoints(
  edge: StudioEdgeData,
  srcNode: StudioNodeData,
  rectMap: Map<string, NodeRect>,
  direction: LayoutDirection
): { sourcePos: Point; targetPos: Point } | null {
  const srcRect = rectMap.get(edge.source);
  const tgtRect = rectMap.get(edge.target);
  if (!srcRect || !tgtRect) return null;
  const kind = inferNodeKind(srcNode);
  const outputs =
    kind === "end"
      ? []
      : srcNode.outputs && srcNode.outputs.length > 0
      ? srcNode.outputs
      : defaultOutputsForKind(kind);
  const outIdx = Math.max(
    0,
    outputs.findIndex((p) => p.id === (edge.source_output || "next"))
  );
  const ratio = outputs.length > 1 ? (outIdx + 0.5) / outputs.length : 0.5;
  if (direction === "LR") {
    return {
      sourcePos: { x: srcRect.x + srcRect.width, y: srcRect.y + srcRect.height * ratio },
      targetPos: { x: tgtRect.x, y: tgtRect.y + tgtRect.height / 2 },
    };
  }
  return {
    sourcePos: { x: srcRect.x + srcRect.width * ratio, y: srcRect.y + srcRect.height },
    targetPos: { x: tgtRect.x + tgtRect.width / 2, y: tgtRect.y },
  };
}

interface Props {
  doc: StudioWorkflowDoc;
  layoutPositions?: Record<string, { x: number; y: number }>;
  layoutDirection?: LayoutDirection;
  layoutEdgeRoutes?: Record<string, EdgeRoute>;
  agents: AgentProfile[];
  runtimeConfigs?: RuntimeView[];
  entryKey: string;
}

export function WorkflowPreviewCanvas(props: Props) {
  return (
    <ReactFlowProvider>
      <WorkflowPreviewCanvasInner {...props} />
    </ReactFlowProvider>
  );
}

function WorkflowPreviewCanvasInner({
  doc,
  layoutPositions,
  layoutDirection,
  layoutEdgeRoutes,
  agents,
  runtimeConfigs = [],
  entryKey,
}: Props) {
  const { resolvedMode } = useTheme();
  const [scopePath, setScopePath] = useState<string[]>([]);
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [exportingImage, setExportingImage] = useState(false);
  const [direction, setDirection] = useState<LayoutDirection>(layoutDirection ?? "TB");
  const [zoomPercent, setZoomPercent] = useState<number>(100);
  const [hoveredNodeId, setHoveredNodeId] = useState<string | null>(null);
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);
  const [elkVersion, setElkVersion] = useState<number>(0);
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [containerReady, setContainerReady] = useState(false);
  const { fitView, zoomTo } = useReactFlow<Node<StudioFlowNodeData>, Edge<StudioFlowEdgeData>>();
  const nodesInitialized = useNodesInitialized({ includeHiddenNodes: false });
  const rafRef = useRef<number | null>(null);
  const fittedSigRef = useRef<string>("");
  const layoutReqIdRef = useRef<number>(0);
  const elkCacheRef = useRef<
    Map<string, { positions: Record<string, Point>; edgeRoutes: Record<string, EdgeRoute> }>
  >(new Map());
  const hoveredNodeIdRef = useRef<string | null>(null);
  const hoveredEdgeIdRef = useRef<string | null>(null);
  hoveredNodeIdRef.current = hoveredNodeId;
  hoveredEdgeIdRef.current = hoveredEdgeId;

  const scheduleFitView = useCallback(
    (duration = 0) => {
      if (rafRef.current != null) {
        window.cancelAnimationFrame(rafRef.current);
        rafRef.current = null;
      }
      rafRef.current = window.requestAnimationFrame(() => {
        rafRef.current = null;
        const el = containerRef.current;
        if (!el || el.clientWidth <= 0 || el.clientHeight <= 0) return;
        void fitView({ padding: 0.12, maxZoom: 1.05, duration });
      });
    },
    [fitView]
  );

  useEffect(() => {
    return () => {
      if (rafRef.current != null) {
        window.cancelAnimationFrame(rafRef.current);
      }
    };
  }, []);

  // 监听画布容器尺寸：从 0×0 变为可见或拖拽分隔条后自动重新适配视口
  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    let prevW = el.clientWidth;
    let prevH = el.clientHeight;
    if (prevW > 0 && prevH > 0) {
      setContainerReady(true);
    }
    if (typeof ResizeObserver === "undefined") {
      setContainerReady(true);
      return;
    }
    const ro = new ResizeObserver((entries) => {
      for (const entry of entries) {
        const w = Math.round(entry.contentRect.width);
        const h = Math.round(entry.contentRect.height);
        if (w > 0 && h > 0) {
          setContainerReady(true);
          if (Math.abs(w - prevW) > 16 || Math.abs(h - prevH) > 16 || prevW === 0 || prevH === 0) {
            prevW = w;
            prevH = h;
            scheduleFitView(0);
          }
        }
      }
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [scheduleFitView]);

  useEffect(() => {
    setScopePath([]);
    setSelectedNodeId(null);
    setHoveredNodeId(null);
    setHoveredEdgeId(null);
    elkCacheRef.current.clear();
    layoutReqIdRef.current += 1;
    fittedSigRef.current = "";
  }, [entryKey]);

  useEffect(() => {
    setDirection(layoutDirection ?? "TB");
  }, [layoutDirection]);

  const enterSubworkflow = useCallback((nodeId: string) => {
    setScopePath((prev) => [...prev, nodeId]);
    setSelectedNodeId(null);
    setHoveredNodeId(null);
    setHoveredEdgeId(null);
    fittedSigRef.current = "";
  }, []);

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

  const savedDirection: LayoutDirection = layoutDirection ?? "TB";
  const hasAllSavedPositions = useMemo(
    () =>
      scopeNodes.length > 0 &&
      scopeNodes.every((n) => {
        const pk = posKey(scopePath, n.id);
        return Boolean(layoutPositions?.[pk] ?? layoutPositions?.[n.id]);
      }),
    [layoutPositions, scopeNodes, scopePath]
  );
  const useSavedLayout = hasAllSavedPositions && direction === savedDirection;

  const elkSig = useMemo(() => {
    const nSig = scopeNodes
      .map((n) => `${n.id}:${inferNodeKind(n)}:${(n.outputs ?? []).map((o) => o.id).join(",")}`)
      .sort()
      .join("|");
    const eSig = scopeEdges
      .map((e) => `${e.id}:${e.source}:${e.source_output || "next"}->${e.target}`)
      .sort()
      .join("|");
    return `${entryKey}::${scopePath.join("/")}::dir=${direction}::${nSig}::${eSig}`;
  }, [entryKey, scopePath, direction, scopeNodes, scopeEdges]);

  // 缺少已保存坐标或用户切换 TB/LR 方向时，异步运行 ELK 正交布局（带请求号防竞态与卸载取消）
  useEffect(() => {
    const reqId = (layoutReqIdRef.current += 1);
    const cleanup = () => {
      layoutReqIdRef.current += 1;
    };
    if (useSavedLayout || scopeNodes.length === 0) return cleanup;
    if (elkCacheRef.current.has(elkSig)) return cleanup;
    void computeElkLayout(toLayoutInputs(scopeNodes), scopeEdges, {
      direction,
    })
      .then((res) => {
        if (layoutReqIdRef.current !== reqId) return;
        elkCacheRef.current.set(elkSig, {
          positions: res.positions,
          edgeRoutes: res.edgeRoutes,
        });
        fittedSigRef.current = "";
        setElkVersion((v) => v + 1);
      })
      .catch(() => {
        // ELK 失败时保留同步占位布局
      });
    return cleanup;
  }, [useSavedLayout, scopeNodes, scopeEdges, direction, elkSig]);

  const { computedNodes, computedEdges, graphSig } = useMemo(() => {
    const byId = new Map(scopeNodes.map((n) => [n.id, n]));
    const layoutInputs = toLayoutInputs(scopeNodes);
    const inputById = new Map(layoutInputs.map((li) => [li.id, li]));
    const elkRes = !useSavedLayout ? elkCacheRef.current.get(elkSig) : undefined;

    let fallbackPos: Record<string, Point> = {};
    if (!useSavedLayout && !elkRes && scopeNodes.length > 0) {
      const dirMeasuredSizes: Record<string, NodeDimensions> = {};
      for (const li of layoutInputs) {
        dirMeasuredSizes[li.id] = estimateStudioNodeSize(li, { direction });
      }
      fallbackPos = computeStudioLayout(layoutInputs, scopeEdges, {
        measuredSizes: dirMeasuredSizes,
      });
    }

    const posById = new Map<string, Point>();
    const nextNodes: Node<StudioFlowNodeData>[] = scopeNodes.map((n, idx) => {
      const pk = posKey(scopePath, n.id);
      const pos = useSavedLayout
        ? layoutPositions?.[pk] ??
          layoutPositions?.[n.id] ?? { x: 260, y: 40 + idx * 160 }
        : elkRes?.positions[n.id] ??
          fallbackPos[n.id] ?? { x: 260, y: 40 + idx * 160 };
      posById.set(n.id, pos);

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
      const effectiveRt = resolveNodeEffectiveRuntime({
        nodeRuntime: kind === "workflow" ? n.workflow?.orchestrator?.runtime : n.runtime,
        agentRuntime: resolvedAgent?.runtime_id,
        sharedRuntime: doc.shared?.runtime,
        runtimeConfigs,
      });
      const explicitModelId =
        (kind === "workflow" ? n.workflow?.orchestrator?.model : n.model) ??
        resolvedAgent?.model_id ??
        doc.shared?.model ??
        null;
      const modelInfo = explicitModelId
        ? resolveModelDisplayInfo(runtimeConfigs, effectiveRt.runtimeId, explicitModelId)
        : null;

      return {
        id: n.id,
        type: "studioNode",
        position: pos,
        selected: false,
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
          agentRuntime: effectiveRt.runtimeId ?? undefined,
          runtimeId: effectiveRt.runtimeId,
          runtimeDisplay: effectiveRt.displayName,
          isFollowRuntime: effectiveRt.isFollow,
          modelId: explicitModelId,
          modelDisplay: modelInfo?.label,
          subNodeCount: n.workflow?.nodes?.length ?? 0,
          artifactCount: n.artifacts?.length ?? 0,
          hasReviewGate: Boolean(n.review_gate),
          reviewRequired: Boolean(n.review_gate?.required),
          hasWhen: Boolean(n.when?.trim()),
          worktreeMode: n.worktree,
          hasFailurePolicy: Boolean(n.on_failure),
          layoutDirection: direction,
          onSelectNode: setSelectedNodeId,
          onEnterSubworkflow: kind === "workflow" ? enterSubworkflow : undefined,
        },
      };
    });

    const obstacles: NodeRect[] = scopeNodes.map((n) => {
      const pos = posById.get(n.id) ?? { x: 0, y: 0 };
      const size = estimateStudioNodeSize(inputById.get(n.id)!, { direction });
      return { id: n.id, x: pos.x, y: pos.y, width: size.width, height: size.height };
    });
    const rectMap = new Map(obstacles.map((o) => [o.id, o]));
    const validScopeEdges = scopeEdges.filter((e) => byId.has(e.source) && byId.has(e.target));

    const focusSets = computeFocusSets(
      scopeNodes.map((n) => n.id),
      validScopeEdges,
      { nodeId: hoveredNodeIdRef.current, edgeId: hoveredEdgeIdRef.current }
    );

    // 应用当前悬停焦点弱化状态
    for (const n of nextNodes) {
      if (focusSets.hasFocus && !focusSets.activeNodes.has(n.id)) {
        n.className = "is-dimmed";
      }
    }

    const routableEdges = validScopeEdges
      .map((e) => {
        const ep = computePreviewEdgeEndpoints(e, byId.get(e.source)!, rectMap, direction);
        if (!ep) return null;
        return {
          id: e.id,
          source: e.source,
          target: e.target,
          sx: ep.sourcePos.x,
          sy: ep.sourcePos.y,
          tx: ep.targetPos.x,
          ty: ep.targetPos.y,
        };
      })
      .filter((item): item is NonNullable<typeof item> => Boolean(item));
    const backEdgeLanes = assignBackEdgeLanes(routableEdges, direction);

    const selfLoopCounter = new Map<string, number>();
    const selfLoopIndices: Record<string, number> = {};
    const routeByEdgeId: Record<string, EdgeRoute | undefined> = {};
    const labelBoxes: Array<{ id: string; x: number; y: number; text: string }> = [];

    for (const e of validScopeEdges) {
      if (e.source === e.target) {
        const idx = selfLoopCounter.get(e.source) ?? 0;
        selfLoopIndices[e.id] = idx;
        selfLoopCounter.set(e.source, idx + 1);
      }
      const pk = posKey(scopePath, e.id);
      const savedRoute = useSavedLayout
        ? layoutEdgeRoutes?.[pk] ??
          (scopePath.length === 0 ? layoutEdgeRoutes?.[e.id] : undefined)
        : elkRes?.edgeRoutes[e.id];
      routeByEdgeId[e.id] = savedRoute;

      if (e.label?.trim()) {
        let baseLabelPos = savedRoute?.labelPos;
        if (!baseLabelPos && savedRoute?.points?.length) {
          baseLabelPos = midpointOfPolyline(savedRoute.points);
        }
        if (!baseLabelPos) {
          const ep = computePreviewEdgeEndpoints(e, byId.get(e.source)!, rectMap, direction);
          if (ep) {
            const fb = buildFallbackEdgeRoute({
              edgeId: e.id,
              source: e.source,
              target: e.target,
              sourcePos: ep.sourcePos,
              targetPos: ep.targetPos,
              direction,
              obstacles,
              laneIndex: backEdgeLanes[e.id] ?? 0,
              selfLoopIndex: selfLoopIndices[e.id] ?? 0,
            });
            baseLabelPos = fb.labelPos ?? midpointOfPolyline(fb.points);
          }
        }
        if (baseLabelPos) {
          labelBoxes.push({
            id: e.id,
            x: baseLabelPos.x,
            y: baseLabelPos.y,
            text: e.label.trim(),
          });
        }
      }
    }

    const resolvedLabelPos = resolveEdgeLabelPositions(labelBoxes, obstacles);

    const nextEdges: Edge<StudioFlowEdgeData>[] = validScopeEdges.map((e) => {
      const srcNode = byId.get(e.source)!;
      const outPort = (
        srcNode.outputs ?? defaultOutputsForKind(inferNodeKind(srcNode))
      ).find((p) => p.id === (e.source_output || "next"));
      const tone = outPort
        ? normalizeOutputKind(outPort.kind)
        : e.source_output === "error"
        ? "error"
        : "next";
      const markerColor =
        tone === "error" ? "var(--zf-edge-error)" : "var(--zf-edge-next-idle)";
      const isFocused = focusSets.hasFocus && focusSets.activeEdges.has(e.id);
      const isDimmed = focusSets.hasFocus && !focusSets.activeEdges.has(e.id);
      const route = routeByEdgeId[e.id];

      return {
        id: e.id,
        type: "studioEdge",
        source: e.source,
        sourceHandle: e.source_output || "next",
        target: e.target,
        targetHandle: "in",
        className: [
          edgeToneClass(tone),
          isFocused ? "is-focused" : "",
          isDimmed ? "is-dimmed" : "",
        ]
          .filter(Boolean)
          .join(" "),
        data: {
          tone,
          label: e.label?.trim() ? e.label : undefined,
          direction,
          routePoints: route?.points,
          labelPos: resolvedLabelPos[e.id] ?? route?.labelPos,
          laneIndex: backEdgeLanes[e.id] ?? 0,
          selfLoopIndex: selfLoopIndices[e.id] ?? 0,
          dimmed: isDimmed,
          focused: isFocused,
          obstacles,
        },
        markerEnd: resolveFlowEdgeMarkerId(
          resolveFlowEdgeMarkerToneFromColor(markerColor)
        ),
      };
    });

    const sig = `${entryKey}::${scopePath.join("/")}::dir=${direction}::elk=${elkRes ? 1 : 0}::${nextNodes
      .map((n) => `${n.id}@${Math.round(n.position.x)},${Math.round(n.position.y)}`)
      .join("|")}`;

    return { computedNodes: nextNodes, computedEdges: nextEdges, graphSig: sig };
  }, [
    agents,
    runtimeConfigs,
    doc.shared?.runtime,
    doc.shared?.model,
    enterSubworkflow,
    layoutPositions,
    layoutEdgeRoutes,
    useSavedLayout,
    direction,
    elkSig,
    elkVersion,
    scopeEdges,
    scopeNodes,
    scopePath,
    entryKey,
  ]);

  const [rfNodes, setRfNodes, onNodesChange] =
    useNodesState<Node<StudioFlowNodeData>>(computedNodes);
  const [rfEdges, setRfEdges, onEdgesChange] =
    useEdgesState<Edge<StudioFlowEdgeData>>(computedEdges);
  const syncedGraphSigRef = useRef<string>(graphSig);
  const mountedSyncRef = useRef(false);
  const selectedNodeIdRef = useRef<string | null>(selectedNodeId);
  selectedNodeIdRef.current = selectedNodeId;

  // 图结构或元数据变化时同步到 ReactFlow 状态，同时保留同 ID 节点已测量的 measured 尺寸，
  // 防止 DOM 尺寸未变导致 ResizeObserver 不复发、节点在 v12 中永久停留在 visibility: hidden
  useEffect(() => {
    if (!mountedSyncRef.current) {
      mountedSyncRef.current = true;
      return;
    }
    const isSameGraph = syncedGraphSigRef.current === graphSig;
    syncedGraphSigRef.current = graphSig;
    const currentSelectedId = selectedNodeIdRef.current;
    setRfNodes((prev) => {
      const prevById = new Map(prev.map((n) => [n.id, n]));
      return computedNodes.map((n) => {
        const old = prevById.get(n.id);
        return {
          ...n,
          selected: old ? old.selected : n.id === currentSelectedId,
          ...(old?.measured ? { measured: old.measured } : {}),
        };
      });
    });
    setRfEdges(computedEdges);
    if (!isSameGraph) {
      fittedSigRef.current = "";
    }
  }, [computedNodes, computedEdges, graphSig, setRfNodes, setRfEdges]);

  // 选中态变化仅原位更新 selected，避免重建节点数组丢失 measured 尺寸
  useEffect(() => {
    setRfNodes((prev) =>
      prev.map((n) => {
        const nextSel = n.id === selectedNodeId;
        return n.selected === nextSel ? n : { ...n, selected: nextSel };
      })
    );
  }, [selectedNodeId, setRfNodes]);

  // 悬停 1 跳链路高亮：原位更新 className 与 dimmed/focused，避免重建节点丢失 measured
  const rfNodesRef = useRef(rfNodes);
  const rfEdgesRef = useRef(rfEdges);
  rfNodesRef.current = rfNodes;
  rfEdgesRef.current = rfEdges;

  useEffect(() => {
    const hasHover = hoveredNodeId !== null || hoveredEdgeId !== null;
    if (!hasHover) {
      setRfNodes((prev) =>
        prev.some((n) => n.className?.includes("is-dimmed"))
          ? prev.map((n) => (n.className ? { ...n, className: undefined } : n))
          : prev
      );
      setRfEdges((prev) =>
        prev.some(
          (e) =>
            e.data?.dimmed ||
            e.data?.focused ||
            e.className?.includes("is-dimmed") ||
            e.className?.includes("is-focused")
        )
          ? prev.map((e) => ({
              ...e,
              className: edgeToneClass(e.data?.tone),
              data: { ...e.data, dimmed: false, focused: false },
            }))
          : prev
      );
      return;
    }

    const focusSets = computeFocusSets(
      rfNodesRef.current.map((n) => n.id),
      rfEdgesRef.current.map((e) => ({ id: e.id, source: e.source, target: e.target })),
      { nodeId: hoveredNodeId, edgeId: hoveredEdgeId }
    );
    setRfNodes((prev) =>
      prev.map((n) => {
        const dimmed = focusSets.hasFocus && !focusSets.activeNodes.has(n.id);
        const nextCls = dimmed ? "is-dimmed" : undefined;
        return n.className === nextCls ? n : { ...n, className: nextCls };
      })
    );
    setRfEdges((prev) =>
      prev.map((e) => {
        const isFocused = focusSets.hasFocus && focusSets.activeEdges.has(e.id);
        const isDimmed = focusSets.hasFocus && !focusSets.activeEdges.has(e.id);
        const nextCls = [
          edgeToneClass(e.data?.tone),
          isFocused ? "is-focused" : "",
          isDimmed ? "is-dimmed" : "",
        ]
          .filter(Boolean)
          .join(" ");
        if (
          e.className === nextCls &&
          Boolean(e.data?.dimmed) === isDimmed &&
          Boolean(e.data?.focused) === isFocused
        ) {
          return e;
        }
        return {
          ...e,
          className: nextCls,
          data: { ...e.data, dimmed: isDimmed, focused: isFocused },
        };
      })
    );
  }, [hoveredNodeId, hoveredEdgeId, setRfNodes, setRfEdges]);

  // 等待所有节点完成 DOM 尺寸测量且容器尺寸有效后再精确 fitView，彻底杜绝空白画布
  useEffect(() => {
    if (!containerReady || !nodesInitialized || rfNodes.length === 0) return;
    if (fittedSigRef.current === graphSig) return;
    fittedSigRef.current = graphSig;
    scheduleFitView(0);
  }, [containerReady, nodesInitialized, rfNodes.length, graphSig, scheduleFitView]);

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

  /** 导出当前作用域画布为 PNG 图片（覆盖全部节点、连线与连线标签） */
  const handleExportCanvasImage = async () => {
    if (exportingImage) return;
    setExportingImage(true);
    try {
      const res = await exportFlowCanvasImage({
        container: containerRef.current,
        fileName: `${doc.id || "workflow"}-preview`,
      });
      if (res.saved) {
        toast.ok(res.path ? `已导出画布图片：${res.path}` : "已导出画布图片");
      }
    } catch (e) {
      toast.err(`导出画布图片失败：${e instanceof Error ? e.message : String(e)}`);
    } finally {
      setExportingImage(false);
    }
  };

  return (
    <div ref={containerRef} className="zf-studio-canvas zf-market-preview-canvas">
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
        id="zf-market-preview-flow"
        colorMode={resolvedMode}
        nodes={rfNodes}
        edges={rfEdges}
        onNodesChange={onNodesChange}
        onEdgesChange={onEdgesChange}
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
        onPaneClick={() => {
          setSelectedNodeId(null);
          setHoveredNodeId(null);
          setHoveredEdgeId(null);
        }}
        onNodeMouseEnter={(_, n) => setHoveredNodeId(n.id)}
        onNodeMouseLeave={() => setHoveredNodeId(null)}
        onEdgeMouseEnter={(_, e) => setHoveredEdgeId(e.id)}
        onEdgeMouseLeave={() => setHoveredEdgeId(null)}
        onInit={(inst) => {
          setZoomPercent(Math.round(inst.getZoom() * 100));
        }}
        onMove={(_, viewport) => {
          setZoomPercent(Math.round(viewport.zoom * 100));
        }}
        onMoveEnd={(_, viewport) => {
          setZoomPercent(Math.round(viewport.zoom * 100));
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
        <Controls showInteractive={false}>
          <ControlButton
            className="zf-controls-export-btn"
            title="导出当前画布为 PNG 图片"
            aria-label="导出当前画布为 PNG 图片"
            disabled={exportingImage}
            onClick={() => void handleExportCanvasImage()}
          >
            {exportingImage ? (
              <Loader2 size={12} className="zf-spin" />
            ) : (
              <ImageDown size={12} />
            )}
          </ControlButton>
        </Controls>
      </ReactFlow>

      <CanvasFloatingControls
        showEditTools={false}
        direction={direction}
        onChangeDirection={(nextDir) => {
          setDirection(nextDir);
          setHoveredNodeId(null);
          setHoveredEdgeId(null);
          fittedSigRef.current = "";
        }}
        zoomPercent={zoomPercent}
        onResetZoom={() => {
          void zoomTo(1, { duration: 180 });
        }}
        onFitView={() => {
          void fitView({ padding: 0.24, maxZoom: 1.05, duration: 220 });
        }}
      />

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
